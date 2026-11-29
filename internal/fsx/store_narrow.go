package fsx

import (
	"context"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/ludwig-pro/lu-cleaner/internal/diagnostics"
	"github.com/ludwig-pro/lu-cleaner/internal/fsevents"
	"github.com/ludwig-pro/lu-cleaner/internal/scanctl"
	"golang.org/x/sys/unix"
)

// ---------------------------------------------------------------- replay under a burst
//
// fseventsd delivers 20 000 to 50 000 events per second, whatever the client
// does, and the replay covers the whole home directory: when another tool
// removed or installed a node_modules since the previous run (hundreds of
// thousands of events below one or two directories), the history cannot be
// read within replayTimeout. Only the list of watched directories filters
// early (see package fsevents): exclusion paths take the same time.
//
// So once the home-wide replay has delivered burstEvents events, the
// directories holding most of them are left out: the history is read again
// from the start, by a few streams running side by side, over the
// directories that hold the other roots — the children of every directory
// above a left-out one. Both replays then race; the first to read its
// history to the end decides, and it alone: what the other one saw proves
// nothing about the roots it had not reached (events do not come in the
// order of their ids).
//
// The narrowed replay knows less, and trusts less:
//   - a root in a left-out directory, a root holding one, and a root whose
//     stream did not end (another burst, the timeout) are not read: invalid,
//     and when one of them shares data, so are all the shared entries (a
//     change that takes shared data away may be among the events not read);
//   - so a shared root in a left-out directory, or holding one, gets a stream
//     of its own (narrowOwn at most, or none at all), which reads the burst
//     and nothing else. When it ends, the usual rules decided (only an event
//     that may take shared data away drops the shared entries). Until then
//     the shared entries are not trusted, and the other entries do not wait
//     for it;
//   - the directories above the left-out ones are not watched any more (a
//     stream reports its own directory and what lies below, nothing above),
//     so the rule "created, removed or renamed: the roots below may have
//     travelled with it" needs another proof for them. Renaming a directory,
//     or removing it and creating it again, changes its inode or its ctime,
//     and the ctime of the directory holding it; a ctime cannot be set back.
//     Every run saves what the directories above the roots look like (dirID,
//     taken before the walks and before the run's event id). A directory
//     that looks the same now, or whose parent does, did not move since
//     then: its roots are trusted when that look is no younger than the
//     event their state is known from. Without that proof they are invalid
//     (so is a shared tree just measured below a directory no entry was
//     known in: it is known from the id its run started with, before that
//     run looked at the directory; the next run validates it from a later
//     id);
//   - a MustScanSubDirs recorded on a directory that is not watched any more
//     is not seen. fseventsd records one when a path is too long to be
//     reported, on the deepest directory whose path fits: what changed then
//     lies below no watched directory, whose paths all fit. Events dropped
//     for a slow client are reported to the stream that was slow, and fail
//     the replay as before. Not verified: that events dropped by the kernel
//     reach a stream watching below the directory they are recorded on (the
//     home-wide replay has the same blind spot above the home directory).
//
// Everything the home-wide replay saw before the other one started still
// counts: an event that invalidates is true whenever it is read.

var (
	// burstEvents: events of the home-wide replay after which a narrowed one
	// starts (about a second of history at the rate fseventsd delivers it).
	// A variable for tests.
	burstEvents = 20_000
	// narrowFlood: a stream of the narrowed replay that delivers that many
	// events is flooded too, and given up.
	narrowFlood = 40_000
)

const (
	// burstDirs bounds the directories whose events are counted.
	burstDirs = 4096
	// narrowExcluded: directories left out at most. One holding less than
	// 1/narrowShare of the events is not worth it, and leaving directories
	// out is not worth it when they hold less than half of the events.
	narrowExcluded = 8
	narrowShare    = 20
	// fseventsd tries the watched directories one by one for every record
	// of its log: a long list costs more than it saves.
	narrowStreams = 4
	narrowPaths   = 24
	// narrowOwn: shared roots of left-out directories read by a stream of
	// their own. Each one reads a whole burst: more than that and none is
	// read (the shared entries are dropped, as when one does not end).
	narrowOwn = 2
)

// dirID is what a directory above cached roots looked like at one moment:
// renaming it, or removing it and creating it again, changes Ino or Ctime,
// and adding, removing or renaming one of its entries changes Ctime.
// EventID is an FSEvents id read after the look: the look is not younger
// than that event.
type dirID struct {
	Dev     int32
	Ino     uint64
	Ctime   int64 // ns
	EventID uint64
}

func (d dirID) same(o dirID) bool {
	return d.Ino != 0 && d.Dev == o.Dev && d.Ino == o.Ino && d.Ctime == o.Ctime
}

// lookAt identifies directory d (zero when it cannot be: missing, not a
// directory, or inside another app's container, which is never touched).
func lookAt(ctx context.Context, d string) dirID {
	if AppDataProtected(d) {
		return dirID{}
	}
	var st unix.Stat_t
	if scanctl.DoIO(ctx, func() error { return unix.Lstat(d, &st) }) != nil || ctx.Err() != nil || st.Mode&unix.S_IFMT != unix.S_IFDIR {
		return dirID{}
	}
	id := fsevents.CurrentEventID()
	if id == 0 {
		return dirID{}
	}
	return dirID{Dev: st.Dev, Ino: st.Ino, Ctime: st.Ctim.Nano(), EventID: id}
}

// noteDirs looks at dir (a canonical path) and at the directories above it,
// up to the parent of the home directory, once per run each. Call it before
// reading the event id the state of a root below dir will be known from: the
// proof that dir did not move then covers everything after that id.
func (s *SizeStore) noteDirs(ctx context.Context, dir string) {
	if !Within(dir, s.home) {
		return // replayed from its parent directory, never narrowed
	}
	for d := dir; ctx.Err() == nil; d = filepath.Dir(d) {
		s.dirsMu.Lock()
		_, seen := s.dirsNow[d]
		s.dirsMu.Unlock()
		if seen {
			return // and the directories above, looked at with it
		}
		id := lookAt(ctx, d)
		s.dirsMu.Lock()
		if s.dirsNow == nil {
			s.dirsNow = map[string]dirID{}
		}
		if _, seen := s.dirsNow[d]; !seen {
			s.dirsNow[d] = id
		}
		s.dirsMu.Unlock()
		if !Within(d, s.home) || d == "/" {
			return // the parent of the home directory: the last one needed
		}
	}
}

// noteDirsAbove is noteDirs for the directories above path, a root about to
// be walked.
func (s *SizeStore) noteDirsAbove(ctx context.Context, path string) {
	clean := filepath.Clean(path)
	if !filepath.IsAbs(clean) || clean == "/" {
		return
	}
	dir := filepath.Dir(clean)
	s.dirsMu.Lock()
	_, seen := s.dirsNow[dir]
	s.dirsMu.Unlock()
	if seen {
		return // already canonical, and looked at
	}
	if dir, ok := canonicalDirContext(ctx, dir); ok {
		s.noteDirs(ctx, dir)
	}
}

// saveDirs adds dir and the directories above it to the looks to save. One
// that looks as it did when a previous run saved it keeps that older look.
// Call it with s.mu held, once the walks are over.
func (s *SizeStore) saveDirs(out map[string]dirID, dir string) {
	if !Within(dir, s.home) {
		return
	}
	s.dirsMu.Lock()
	defer s.dirsMu.Unlock()
	for d := dir; ; d = filepath.Dir(d) {
		if _, done := out[d]; done {
			return
		}
		now := s.dirsNow[d]
		if was, ok := s.dirsWere[d]; ok && was.same(now) && was.EventID < now.EventID {
			now = was
		}
		out[d] = now
		if !Within(d, s.home) || d == "/" {
			return
		}
	}
}

// unmovedSince returns the event id from which directory d (a canonical
// path, the home directory or below) provably stayed where it is: it looks
// as it did when a previous run saved it, or its parent does (none of the
// parent's entries was renamed). math.MaxUint64 without proof.
func (s *SizeStore) unmovedSince(d string) uint64 {
	since := uint64(math.MaxUint64)
	s.dirsMu.Lock()
	defer s.dirsMu.Unlock()
	for _, p := range []string{d, filepath.Dir(d)} {
		if was, ok := s.dirsWere[p]; ok && was.same(s.dirsNow[p]) && was.EventID != 0 {
			since = min(since, was.EventID)
		}
	}
	return since
}

// ---------------------------------------------------------------- counting

// burstMeter counts the events of the home-wide replay by the directory
// that could be left out: the deepest root holding the event, or the highest
// directory holding it that is above no root.
type burstMeter struct {
	ix     *storeIndex
	home   string // folded
	events int
	next   int            // events at which to consider narrowing
	dirs   map[string]int // folded directory → events at or below it
}

func newBurstMeter(ix *storeIndex, home string) *burstMeter {
	return &burstMeter{ix: ix, home: FoldPath(home), next: burstEvents, dirs: map[string]int{}}
}

// add counts one event (p folded, root the deepest root holding it) and
// reports whether it is time to consider narrowing.
func (m *burstMeter) add(p, root string) bool {
	m.events++
	if d := m.dir(p, root); d != "" {
		if _, ok := m.dirs[d]; ok || len(m.dirs) < burstDirs {
			m.dirs[d]++
		}
	}
	if m.events < m.next {
		return false
	}
	m.next *= 2
	return true
}

func (m *burstMeter) dir(p, root string) string {
	if p == "" || !Within(p, m.home) || p == m.home {
		return ""
	}
	if root != "" {
		if root == m.home || !Within(root, m.home) {
			return "" // holds the home directory
		}
		return root
	}
	if m.ix.ancestors[p] {
		return "" // a directory above roots: cannot be left out
	}
	for q := parentOf(p); q != ""; p, q = q, parentOf(q) {
		if m.ix.ancestors[q] {
			return p
		}
	}
	return ""
}

// ---------------------------------------------------------------- the narrowed replay

// narrowPlan is a replay over the directories holding the roots, without
// the noisiest ones.
type narrowPlan struct {
	excluded []string        // folded, none inside another
	streams  [][]string      // the directories each stream watches
	roots    [][]*storedSize // the roots each stream reads
	own      []string        // shared roots of left-out directories, one stream each
	ownRoots [][]*storedSize // the roots each of those reads
	summary  string          // tracing
}

// planNarrow chooses the directories to leave out and the ones to watch
// instead, in ix (a copy: the roots that cannot be read are marked there).
// nil when leaving directories out would not help.
func (s *SizeStore) planNarrow(ctx context.Context, ix *storeIndex, m *burstMeter) *narrowPlan {
	type dirCount struct {
		dir string
		n   int
	}
	counted := make([]dirCount, 0, len(m.dirs))
	for d, n := range m.dirs {
		counted = append(counted, dirCount{d, n})
	}
	sort.Slice(counted, func(i, j int) bool {
		if counted[i].n != counted[j].n {
			return counted[i].n > counted[j].n
		}
		return counted[i].dir < counted[j].dir
	})
	plan := &narrowPlan{}
	left := 0
	for _, c := range counted {
		if len(plan.excluded) == narrowExcluded || c.n*narrowShare < m.events {
			break
		}
		plan.excluded = append(plan.excluded, c.dir)
		left += c.n
	}
	if left*2 < m.events {
		return nil
	}
	// (a root left out inside another one: the outer one is enough)
	sort.Strings(plan.excluded)
	kept := plan.excluded[:0]
	for _, d := range plan.excluded {
		if !slices.ContainsFunc(kept, func(k string) bool { return Within(d, k) }) {
			kept = append(kept, d)
		}
	}
	plan.excluded = kept
	excluded := map[string]bool{}
	spine := map[string]bool{} // the directories above the left-out ones
	for _, d := range plan.excluded {
		excluded[d] = true
		for q := parentOf(d); q != "" && Within(q, m.home) && !spine[q]; q = parentOf(q) {
			spine[q] = true
		}
	}

	// Where each root is read from: the highest directory holding it that
	// is not above a left-out one.
	type cover struct {
		path   string // on disk
		roots  []*storedSize
		files  int64
		events int
	}
	covers := map[string]*cover{}
	since := map[string]uint64{} // canonical directory → what it and those above prove
	var proven func(d string) uint64
	proven = func(d string) uint64 {
		if v, ok := since[d]; ok {
			return v
		}
		v := uint64(math.MaxUint64)
		switch {
		case d == s.home:
			v = s.unmovedSince(d)
		case Within(d, s.home):
			v = max(s.unmovedSince(d), proven(filepath.Dir(d)))
		}
		since[d] = v
		return v
	}
	var outside []string
	seenOutside := map[string]bool{}
	wanted := func(r *storedSize) bool {
		if r.Shared {
			return ix.sharedChanged == "" // (already invalid: its events still tell)
		}
		return !ix.invalid[r]
	}
	const (
		placed  = iota
		leftOut // holds a left-out directory, or lies in one
		unknown // its path cannot be told, or a directory above may have moved
	)
	// rootPath is where the root itself lies, as events spell it, when the
	// directories above it provably did not move.
	rootPath := func(r *storedSize) (string, bool) {
		loc := r.sharedRoot().location()
		if AppDataProtected(loc) {
			return "", false
		}
		p, ok := canonicalPathContext(ctx, loc, unix.O_NOFOLLOW)
		if !ok || FoldPath(p) != r.Real || proven(filepath.Dir(p)) > r.EventID {
			return "", false
		}
		return p, true
	}
	place := func(r *storedSize) (string, string, int) {
		c, up := r.Real, 0
		for a := parentOf(c); a != "" && !spine[a]; a = parentOf(c) {
			c, up = a, up+1
		}
		if spine[c] || excluded[c] {
			return "", "", leftOut
		}
		if up == 0 {
			real, ok := rootPath(r)
			if !ok {
				return "", "", unknown
			}
			return c, real, placed
		}
		real := r.Dir
		for i := 1; i < up; i++ {
			real = filepath.Dir(real)
		}
		if parentOf(c) == "" || FoldPath(real) != c || proven(filepath.Dir(real)) > r.EventID {
			return "", "", unknown
		}
		return c, real, placed
	}
	inHome := func(r *storedSize) bool { return Within(r.Real, m.home) }
	// Shared roots first: one that cannot be read drops every shared entry,
	// and the others then need no stream. Those the left-out directories
	// hide are read apart, when they are few and nothing above them moved.
	var apart, hidden []*storedSize
	for _, r := range ix.sorted {
		if ctx.Err() != nil {
			return nil
		}
		if !r.Shared || !wanted(r) || !inHome(r) {
			continue
		}
		switch _, _, why := place(r); why {
		case leftOut:
			hidden = append(hidden, r)
			if !slices.ContainsFunc(apart, func(o *storedSize) bool { return Within(r.Real, o.Real) }) {
				apart = append(apart, r) // (sorted: the outer roots come first)
			}
		case unknown:
			ix.lose(r)
		}
	}
	if ix.sharedChanged != "" || len(apart) > narrowOwn {
		apart = nil
	}
	for _, r := range apart {
		p, ok := rootPath(r)
		if !ok {
			plan.own = nil
			break
		}
		plan.own = append(plan.own, p)
	}
	if len(plan.own) == 0 {
		apart = nil
		for _, r := range hidden {
			ix.lose(r)
		}
	}
	plan.ownRoots = make([][]*storedSize, len(plan.own))
	for _, r := range ix.sorted {
		if ctx.Err() != nil {
			return nil
		}
		if !wanted(r) {
			continue
		}
		if !inHome(r) {
			if !seenOutside[r.Dir] {
				seenOutside[r.Dir] = true
				outside = append(outside, r.Dir)
			}
			continue
		}
		c, real, why := place(r)
		if why != placed {
			// in a tree read apart: that stream reports it too, and the
			// directories between them
			i := slices.IndexFunc(apart, func(o *storedSize) bool { return Within(r.Real, o.Real) })
			if i >= 0 && proven(filepath.Dir(plan.own[i])) <= r.EventID {
				plan.ownRoots[i] = append(plan.ownRoots[i], r)
			} else {
				ix.lose(r)
			}
			continue
		}
		cv := covers[c]
		if cv == nil {
			cv = &cover{path: real}
			covers[c] = cv
		}
		cv.roots = append(cv.roots, r)
		cv.files += r.Stats.Files
	}
	for d, n := range m.dirs {
		for q := d; q != "" && Within(q, m.home); q = parentOf(q) {
			if cv := covers[q]; cv != nil {
				cv.events += n
				break
			}
		}
	}
	list := make([]*cover, 0, len(covers))
	for _, cv := range covers {
		list = append(list, cv)
	}
	// More directories than a few streams can watch: the ones holding the
	// most cached files are kept.
	sort.Slice(list, func(i, j int) bool {
		if list[i].files != list[j].files {
			return list[i].files > list[j].files
		}
		return list[i].path < list[j].path
	})
	dropped := 0
	if limit := narrowStreams * narrowPaths; len(list) > limit {
		for _, cv := range list[limit:] {
			for _, r := range cv.roots {
				ix.lose(r)
			}
		}
		dropped = len(list) - limit
		list = list[:limit]
	}
	// The busiest directories go to different streams.
	sort.SliceStable(list, func(i, j int) bool { return list[i].events > list[j].events })
	n := min(narrowStreams, len(list))
	if n == 0 && len(outside) > 0 {
		n = 1
	}
	plan.streams = make([][]string, n)
	plan.roots = make([][]*storedSize, n)
	load := make([]int, n)
	for _, cv := range list {
		best := -1
		for i := range plan.streams {
			if len(plan.streams[i]) < narrowPaths && (best < 0 || load[i] < load[best]) {
				best = i
			}
		}
		plan.streams[best] = append(plan.streams[best], cv.path)
		plan.roots[best] = append(plan.roots[best], cv.roots...)
		load[best] += cv.events + 1
	}
	if len(outside) > 0 {
		// roots outside the home directory: from their parent, as always
		plan.streams[n-1] = append(plan.streams[n-1], outside...)
		for _, r := range ix.sorted {
			if !Within(r.Real, m.home) && wanted(r) {
				plan.roots[n-1] = append(plan.roots[n-1], r)
			}
		}
	}
	plan.summary = fmt.Sprintf("narrowed after %d events, %d of them below %s", m.events, left, strings.Join(plan.excluded, ", "))
	plan.summary += fmt.Sprintf(": %d directories watched by %d streams", len(list)+len(outside), n)
	if dropped > 0 {
		plan.summary += fmt.Sprintf(", %d more not watched", dropped)
	}
	if len(plan.own) > 0 {
		plan.summary += fmt.Sprintf(", %d shared trees read apart", len(plan.own))
	}
	return plan
}

// replayHistory feeds the history since the oldest entry to ix and returns
// the index holding the verdict: ix itself, or the one of the narrowed
// replay when the home-wide one did not read its history to the end
// (narrowed then says how it was narrowed). ok is false when no replay did;
// rescan is set when events were dropped. A narrowed replay that ends first
// without having read every root is handed to early once the lookups stop
// waiting (s.patience), to serve while the home-wide one, which may still
// trust more, goes on reading; so is one whose shared trees read apart are
// still being read (early is then called again when they are).
func (s *SizeStore) replayHistory(ctx context.Context, ix *storeIndex, early func(nx *storeIndex, narrowed string)) (verdict *storeIndex, ok bool, rescan, narrowed string) {
	deadline := time.Now().Add(replayTimeout)
	wide, stopWide := context.WithCancel(ctx)
	defer stopWide()
	meter := newBurstMeter(ix, s.home)
	var (
		mu           sync.Mutex // what the narrowed replay found
		narrow       *storeIndex
		narrowOK     bool
		narrowRescan string
		summary      string
		wg           sync.WaitGroup
	)
	stopNarrow := func() {}
	wideEnded := make(chan struct{})
	defer func() {
		stopNarrow()
		wg.Wait()
	}()
	started, before := false, 0
	ok = replayChanges(wide, s.watchRoots(), s.since, replayTimeout, func(e fsevents.Event) bool {
		if wide.Err() != nil {
			return false
		}
		if e.Flags&fsevents.FlagsRescanAll != 0 {
			rescan = fmt.Sprintf("events were dropped: %s flags %#x", e.Path, e.Flags)
			return false
		}
		p, root := ix.apply(e)
		if !meter.add(p, root) || started {
			return true
		}
		nx := ix.clone()
		plan := s.planNarrow(ctx, nx, meter)
		if plan == nil {
			return true // too scattered: considered again later
		}
		started, before = true, ix.events
		if traceOn {
			fmt.Fprintf(os.Stderr, "[trace] cache replay %s\n", plan.summary)
		}
		nctx, cancel := context.WithCancel(ctx)
		stopNarrow = cancel
		wg.Add(1)
		go func() {
			defer wg.Done()
			// offer serves a verdict that gave entries up, once the lookups
			// stop waiting, unless something better came first.
			offer := func(x *storeIndex, text string, better <-chan struct{}) {
				t := time.NewTimer(time.Until(s.patience))
				defer t.Stop()
				select {
				case <-t.C:
					early(x, text)
				case <-better:
				case <-wideEnded:
				}
			}
			done, why := s.replayNarrow(nctx, nx, plan, deadline, func(px *storeIndex, read <-chan struct{}) {
				offer(px, plan.summary+", a shared tree still read", read)
			})
			mu.Lock()
			narrow, narrowOK, narrowRescan, summary = nx, done, why, plan.summary
			mu.Unlock()
			switch {
			case why != "", done && !nx.lost:
				stopWide() // decided: the home-wide replay would add nothing
			case done:
				offer(nx, plan.summary, nil)
			}
		}()
		return true
	})
	close(wideEnded)
	wideDone := ok && wide.Err() == nil && rescan == ""
	if wideDone || rescan != "" || ctx.Err() != nil {
		stopNarrow()
	}
	wg.Wait()
	switch {
	case ctx.Err() != nil && !narrowOK:
		return ix, false, "", ""
	case rescan != "":
		return ix, true, rescan, ""
	case narrowRescan != "":
		return ix, true, narrowRescan, ""
	case wideDone:
		return ix, true, "", ""
	case narrowOK:
		narrow.events += ix.events - before
		return narrow, true, "", summary
	}
	return ix, false, "", ""
}

// replayNarrow reads the history of every stream of plan into ix. The roots
// of a stream that did not end are not read. It reports whether the replay
// can be trusted, and why not when events were dropped. When the streams of
// the watched directories ended while a shared tree is still read apart,
// partial gets a copy of ix without that tree (read is closed once it was
// read): the other entries need not wait.
func (s *SizeStore) replayNarrow(ctx context.Context, ix *storeIndex, plan *narrowPlan, deadline time.Time, partial func(px *storeIndex, read <-chan struct{})) (ok bool, rescan string) {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	var (
		mu       sync.Mutex // ix, rescan, failed, ended, ownEnded
		watched  sync.WaitGroup
		all      sync.WaitGroup
		failed   bool
		ended    = make([]bool, len(plan.streams))
		ownEnded = make([]bool, len(plan.own))
	)
	// run reads one stream; flood bounds its events (0: none), and a tree
	// read apart is given up as soon as the shared entries are dropped
	// anyway.
	run := func(dirs []string, flood int, apart bool, ended *bool, wgs ...*sync.WaitGroup) {
		for _, wg := range wgs {
			wg.Add(1)
		}
		go func() {
			defer func() {
				for _, wg := range wgs {
					wg.Done()
				}
			}()
			defer func() {
				if recover() != nil {
					diagnostics.Capture(ctx, diagnostics.NewFault("fsx"))
					mu.Lock()
					failed = true
					mu.Unlock()
					cancel()
				}
			}()
			rem := time.Until(deadline)
			if rem <= 0 {
				return
			}
			events, stopped := 0, false
			done := replayChanges(ctx, dirs, s.since, rem, func(e fsevents.Event) bool {
				mu.Lock()
				defer mu.Unlock()
				if ctx.Err() != nil {
					return false
				}
				if e.Flags&fsevents.FlagsRescanAll != 0 {
					if rescan == "" {
						rescan = fmt.Sprintf("events were dropped: %s flags %#x", e.Path, e.Flags)
					}
					cancel()
					return false
				}
				ix.apply(e)
				events++
				if flood > 0 && events >= flood || apart && ix.sharedChanged != "" {
					stopped = true
					return false
				}
				return true
			})
			mu.Lock()
			*ended = done && !stopped && ctx.Err() == nil
			mu.Unlock()
		}()
	}
	for i, dirs := range plan.streams {
		if len(dirs) == 0 {
			ended[i] = true
			continue
		}
		run(dirs, narrowFlood, false, &ended[i], &watched, &all)
	}
	for i, dir := range plan.own {
		run([]string{dir}, 0, true, &ownEnded[i], &all)
	}
	watched.Wait()
	mu.Lock()
	sound := !failed && rescan == "" && ctx.Err() == nil
	var px *storeIndex
	if sound {
		for i, done := range ended {
			if !done {
				for _, r := range plan.roots[i] {
					ix.lose(r)
				}
			}
		}
		if slices.Contains(ownEnded, false) && partial != nil {
			px = ix.clone()
			for i, done := range ownEnded {
				if !done {
					for _, r := range plan.ownRoots[i] {
						px.lose(r)
					}
				}
			}
		}
	}
	mu.Unlock()
	if px != nil {
		read := make(chan struct{})
		go func() {
			all.Wait()
			close(read)
		}()
		partial(px, read)
	}
	all.Wait()
	if failed || rescan != "" || ctx.Err() != nil {
		return false, rescan
	}
	for i, done := range ownEnded {
		if !done {
			for _, r := range plan.ownRoots[i] {
				ix.lose(r)
			}
		}
	}
	return true, ""
}

// clone copies what the index learned so far (the roots themselves are
// shared: they do not change).
func (ix *storeIndex) clone() *storeIndex {
	c := *ix
	c.invalid = make(map[*storedSize]bool, len(ix.invalid))
	for r, v := range ix.invalid {
		c.invalid[r] = v
	}
	return &c
}

// lose marks r as not read by the replay: invalid, and when it shares data
// every shared entry with it (the events not read may take shared data
// away, or say that the tree moved).
func (ix *storeIndex) lose(r *storedSize) {
	if !ix.invalid[r] && !ix.watching[r] || r.Shared && ix.sharedChanged == "" {
		ix.lost = true
	}
	ix.invalidate(r, &ix.unread, true)
}
