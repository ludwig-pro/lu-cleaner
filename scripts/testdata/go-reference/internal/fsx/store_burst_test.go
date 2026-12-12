package fsx

import (
	"context"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"
	"unsafe"

	"github.com/ludwig-pro/lu-cleaner/internal/fsevents"
	"golang.org/x/sys/unix"
)

// A burst of events below one directory (a node_modules removed or installed
// by another tool) must not cost the other entries their place in the
// cache: the history is read again without that directory.

// burstReplay fakes fseventsd after a burst below noisy: the replay of the
// home directory delivers the events of the burst for as long as it is
// allowed to run; a replay of other directories delivers what happened
// below them (others), as fseventsd filters by watched directory.
type burstReplay struct {
	home, noisy string
	flags       uint32 // of the burst events
	others      []fsevents.Event
	// apart, when set, is the replay of noisy alone (a shared tree read by
	// a stream of its own); by default it ends at once, with others.
	apart func(ctx context.Context, cb func(fsevents.Event) bool) bool

	mu      sync.Mutex
	watched [][]string // the directories of each narrowed replay
	alone   int        // replays of noisy alone
}

func (b *burstReplay) replay(ctx context.Context, roots []string, since uint64, timeout time.Duration, cb func(fsevents.Event) bool) bool {
	if slices.Contains(roots, b.home) {
		for i := range 5 * burstEvents {
			if ctx.Err() != nil {
				return false
			}
			e := fsevents.Event{Path: fmt.Sprintf("%s/pkg%d/f%d", b.noisy, i%500, i), Flags: b.flags, ID: since + uint64(i) + 1}
			if !cb(e) {
				return true
			}
		}
		select { // the burst is not over when the budget is
		case <-ctx.Done():
		case <-time.After(timeout):
		}
		return false
	}
	b.mu.Lock()
	if alone := len(roots) == 1 && roots[0] == b.noisy; alone {
		b.alone++
		if b.apart != nil {
			b.mu.Unlock()
			return b.apart(ctx, cb)
		}
	} else {
		b.watched = append(b.watched, slices.Clone(roots))
	}
	b.mu.Unlock()
	for _, e := range b.others {
		for _, r := range roots {
			if Within(e.Path, r) {
				if !cb(e) {
					return true
				}
				break
			}
		}
	}
	return true
}

func (b *burstReplay) dirs() []string {
	b.mu.Lock()
	defer b.mu.Unlock()
	var all []string
	for _, w := range b.watched {
		all = append(all, w...)
	}
	slices.Sort(all)
	return all
}

type burstResult struct {
	hit      map[string]bool
	narrowed string
	state    replayState
	reason   string
}

// burstRun is one engine run that waits for the replay to decide, then
// measures paths.
func burstRun(t *testing.T, paths ...string) burstResult {
	t.Helper()
	s := OpenSizeStore(context.Background())
	if s == nil {
		t.Fatal("store disabled")
	}
	<-s.ready
	ctx := WithSizeStore(context.Background(), s)
	res := burstResult{hit: map[string]bool{}}
	for _, p := range paths {
		before := s.hits.Load()
		if _, err := Size(ctx, p, nil); err != nil {
			t.Fatalf("Size(%s): %v", p, err)
		}
		res.hit[p] = s.hits.Load() > before
	}
	s.Close()
	res.narrowed, res.state, res.reason = s.narrowed, s.state, s.reason
	return res
}

func noWriters(t *testing.T) {
	t.Helper()
	old := listWriters
	listWriters = func(context.Context) ([]string, bool, error) { return nil, true, nil }
	t.Cleanup(func() { listWriters = old })
}

// burstHome is a home directory with four cached trees: one that gets the
// burst, a sibling project, a cache under Library and a tree elsewhere.
func burstHome(t *testing.T) (home, noisy, quiet, cache, other string) {
	t.Helper()
	home = storeHome(t)
	noWriters(t)
	noisy = filepath.Join(home, "work", "noisy", "node_modules")
	quiet = filepath.Join(home, "work", "quiet", "node_modules")
	cache = filepath.Join(home, "Library", "Caches", "tool")
	other = filepath.Join(home, "other", "tree")
	for _, r := range []string{noisy, quiet, cache, other} {
		tree(t, r, 40, 2000)
	}
	if first := storeRun(t, noisy, quiet, cache, other); first.walked != 4 {
		t.Fatalf("first run walked %d trees", first.walked)
	}
	return home, noisy, quiet, cache, other
}

const burstFile = fsevents.FlagItemCreated | fsevents.FlagItemIsFile

func TestStoreBurstBelowOneRootKeepsTheOthers(t *testing.T) {
	home, noisy, quiet, cache, other := burstHome(t)
	fake := &burstReplay{home: home, noisy: noisy, flags: burstFile}
	fakeReplay(t, fake.replay)
	start := time.Now()
	res := burstRun(t, noisy, quiet, cache, other)
	if res.state != replayOK || res.narrowed == "" {
		t.Fatalf("replay %s (%s), narrowed %q: want a narrowed replay that ends", stateName(res.state), res.reason, res.narrowed)
	}
	if took := time.Since(start); took > replayTimeout/2 {
		t.Errorf("run took %v: the narrowed replay must decide long before the timeout", took)
	}
	if res.hit[noisy] {
		t.Error("the tree that changed was answered from the cache")
	}
	for _, p := range []string{quiet, cache, other} {
		if !res.hit[p] {
			t.Errorf("%s was walked again although nothing changed there", p)
		}
	}
	// Watched instead of the home directory: the sibling project, and the
	// other children of the home directory holding roots.
	want := []string{filepath.Join(home, "Library"), filepath.Join(home, "other"), filepath.Join(home, "work", "quiet")}
	if got := fake.dirs(); !slices.Equal(got, want) {
		t.Errorf("narrowed replay watched %v, want %v", got, want)
	}

	// The next run trusts what this one saved (and replays from its id).
	fakeReplay(t, events())
	if again := burstRun(t, noisy, quiet, cache, other); !again.hit[noisy] || !again.hit[quiet] || !again.hit[cache] || !again.hit[other] {
		t.Errorf("run after the burst: hits %v", again.hit)
	}
}

func TestStoreBurstStillSeesChangesElsewhere(t *testing.T) {
	home, noisy, quiet, cache, other := burstHome(t)
	fake := &burstReplay{home: home, noisy: noisy, flags: burstFile, others: []fsevents.Event{
		{Path: filepath.Join(quiet, "a", "b", "f1"), Flags: fsevents.FlagItemModified | fsevents.FlagItemIsFile},
		// a directory above a root, renamed: the root may have travelled
		{Path: filepath.Join(home, "Library", "Caches"), Flags: fsevents.FlagItemRenamed | fsevents.FlagItemIsDir},
		// attributes of a directory above a root: nothing moved
		{Path: filepath.Join(home, "other"), Flags: fsevents.FlagItemXattrMod | fsevents.FlagItemIsDir},
	}}
	fakeReplay(t, fake.replay)
	res := burstRun(t, noisy, quiet, cache, other)
	if res.state != replayOK || res.narrowed == "" {
		t.Fatalf("replay %s (%s), narrowed %q", stateName(res.state), res.reason, res.narrowed)
	}
	if res.hit[noisy] || res.hit[quiet] || res.hit[cache] || !res.hit[other] {
		t.Errorf("hits %v: want only %s answered from the cache", res.hit, other)
	}
}

// Events dropped on the way still fail the whole replay, whichever stream
// reports them.
func TestStoreBurstDroppedEventsFailClosed(t *testing.T) {
	home, noisy, quiet, cache, other := burstHome(t)
	for name, e := range map[string]fsevents.Event{
		"dropped": {Path: filepath.Join(home, "other"), Flags: fsevents.FlagMustScanSubDirs | fsevents.FlagUserDropped},
		"wrapped": {Path: filepath.Join(home, "other"), Flags: fsevents.FlagEventIdsWrapped},
	} {
		t.Run(name, func(t *testing.T) {
			fake := &burstReplay{home: home, noisy: noisy, flags: burstFile, others: []fsevents.Event{e}}
			fakeReplay(t, fake.replay)
			res := burstRun(t, quiet, cache, other)
			if res.state != replayFailed || !strings.Contains(res.reason, "dropped") {
				t.Fatalf("replay %s (%s): want a failed replay", stateName(res.state), res.reason)
			}
			if res.hit[quiet] || res.hit[cache] || res.hit[other] {
				t.Errorf("entries answered after dropped events: %v", res.hit)
			}
		})
	}
	// A rescan of a watched directory invalidates what lies below it.
	fake := &burstReplay{home: home, noisy: noisy, flags: burstFile, others: []fsevents.Event{
		{Path: filepath.Join(home, "Library"), Flags: fsevents.FlagMustScanSubDirs},
	}}
	fakeReplay(t, fake.replay)
	storeRun(t, noisy, quiet, cache, other) // (the failed runs dropped the entries)
	res := burstRun(t, quiet, cache, other)
	if res.state != replayOK || res.hit[cache] || !res.hit[quiet] || !res.hit[other] {
		t.Errorf("MustScanSubDirs above a root: replay %s, hits %v", stateName(res.state), res.hit)
	}
}

// A directory above the watched ones gets no event in a narrowed replay: when
// it was renamed since the previous run, nothing proves that the roots below
// stayed where they were.
func TestStoreBurstDoesNotTrustBelowAMovedDirectory(t *testing.T) {
	home, noisy, quiet, cache, other := burstHome(t)
	old := lookupPatience
	lookupPatience = 300 * time.Millisecond // (a partial verdict waits for it)
	t.Cleanup(func() { lookupPatience = old })
	work := filepath.Join(home, "work")
	if err := os.Rename(work, work+"-away"); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(work+"-away", work); err != nil {
		t.Fatal(err)
	}
	fake := &burstReplay{home: home, noisy: noisy, flags: burstFile}
	fakeReplay(t, fake.replay)
	res := burstRun(t, noisy, quiet, cache, other)
	if res.state != replayOK || res.narrowed == "" {
		t.Fatalf("replay %s (%s), narrowed %q", stateName(res.state), res.reason, res.narrowed)
	}
	if res.hit[quiet] {
		t.Errorf("%s answered from the cache although %s was renamed and its events were not read", quiet, work)
	}
	// (the home directory changed too, but not the directory holding it:
	// none of its entries was renamed)
	if !res.hit[cache] || !res.hit[other] {
		t.Errorf("hits %v: the trees outside %s did not move", res.hit, work)
	}
	if got := fake.dirs(); slices.Contains(got, filepath.Join(work, "quiet")) {
		t.Errorf("watched %v: a root that cannot be trusted needs no stream", got)
	}
}

// sharedBurstHome is a home directory with a store, two trees made of hard
// links to it (one gets the burst) and a tree sharing nothing.
func sharedBurstHome(t *testing.T) (home, store, noisy, quiet, plain string) {
	t.Helper()
	home = storeHome(t)
	noWriters(t)
	store = filepath.Join(home, "Library", "pnpm", "store")
	noisy = filepath.Join(home, "work", "noisy", "node_modules")
	quiet = filepath.Join(home, "work", "quiet", "node_modules")
	plain = filepath.Join(home, "other", "tree")
	tree(t, plain, 40, 2000)
	for i := range 40 {
		name := fmt.Sprintf("f%d", i)
		write(t, filepath.Join(store, "files", name), 3000)
		for _, nm := range []string{noisy, quiet} {
			if err := os.MkdirAll(filepath.Join(nm, "pkg"), 0o755); err != nil {
				t.Fatal(err)
			}
			if err := os.Link(filepath.Join(store, "files", name), filepath.Join(nm, "pkg", name)); err != nil {
				t.Fatal(err)
			}
		}
	}
	if first := storeRun(t, store, noisy, quiet, plain); first.walked != 4 {
		t.Fatalf("first run walked %d trees", first.walked)
	}
	// A shared entry is known from the event id its run started with, and
	// that first run only saw the directories above it later, when it
	// walked: they prove nothing for it yet. The next run validates it from
	// an id taken after it looked at them.
	if second := storeRun(t, store, noisy, quiet, plain); second.hits != 4 {
		t.Fatalf("second run: %d hits", second.hits)
	}
	old := lookupPatience
	lookupPatience = 300 * time.Millisecond // (a partial verdict waits for it)
	t.Cleanup(func() { lookupPatience = old })
	return home, store, noisy, quiet, plain
}

// The burst of a shared tree is all created or cloned files, which take
// nothing from the other copies. The home-wide replay cannot read it in
// time; a stream of its own does, and the usual rules decide.
const burstClone = fsevents.FlagItemCreated | fsevents.FlagItemCloned | fsevents.FlagItemIsFile

func TestStoreBurstInASharedTreeIsReadApart(t *testing.T) {
	t.Run("only additions", func(t *testing.T) {
		home, store, noisy, quiet, plain := sharedBurstHome(t)
		fake := &burstReplay{home: home, noisy: noisy, flags: burstClone}
		fakeReplay(t, fake.replay)
		res := burstRun(t, store, noisy, quiet, plain)
		if res.state != replayOK || !strings.Contains(res.narrowed, "read apart") || fake.alone == 0 {
			t.Fatalf("replay %s (%s), narrowed %q, %d replays of the tree alone", stateName(res.state), res.reason, res.narrowed, fake.alone)
		}
		if res.hit[noisy] {
			t.Error("the tree that changed was answered from the cache")
		}
		if !res.hit[store] || !res.hit[quiet] || !res.hit[plain] {
			t.Errorf("hits %v: nothing took shared data away, the other trees are unchanged", res.hit)
		}
		if got := fake.dirs(); slices.Contains(got, noisy) || slices.Contains(got, home) {
			t.Errorf("the burst is read by the other streams too: %v", got)
		}
	})
	t.Run("shared data removed", func(t *testing.T) {
		home, store, noisy, quiet, plain := sharedBurstHome(t)
		fake := &burstReplay{home: home, noisy: noisy, flags: burstClone, others: []fsevents.Event{
			{Path: filepath.Join(noisy, "pkg", "f1"), Flags: fsevents.FlagItemRemoved | fsevents.FlagItemIsFile},
		}}
		fakeReplay(t, fake.replay)
		res := burstRun(t, store, noisy, quiet, plain)
		if res.state != replayOK || res.hit[store] || res.hit[noisy] || res.hit[quiet] || !res.hit[plain] {
			t.Errorf("replay %s, hits %v: a removed hard link frees data elsewhere, no shared entry may be trusted", stateName(res.state), res.hit)
		}
	})
	for name, apart := range map[string]func(context.Context, func(fsevents.Event) bool) bool{
		"burst still read when the run ends": func(ctx context.Context, _ func(fsevents.Event) bool) bool {
			<-ctx.Done()
			return false
		},
		"burst not read in time": func(context.Context, func(fsevents.Event) bool) bool { return false },
	} {
		t.Run(name, func(t *testing.T) {
			home, store, noisy, quiet, plain := sharedBurstHome(t)
			fake := &burstReplay{home: home, noisy: noisy, flags: burstClone, apart: apart}
			fakeReplay(t, fake.replay)
			res := burstRun(t, store, noisy, quiet, plain)
			if res.hit[store] || res.hit[noisy] || res.hit[quiet] {
				t.Errorf("hits %v: the shared tree was not read, no shared entry may be trusted", res.hit)
			}
			if !res.hit[plain] {
				t.Errorf("%s shares nothing and must not wait for the burst", plain)
			}
		})
	}
	t.Run("too many shared trees to read apart", func(t *testing.T) {
		home, store, noisy, quiet, plain := sharedBurstHome(t)
		old := burstEvents
		burstEvents = 3000
		t.Cleanup(func() { burstEvents = old })
		// three shared trees get a burst: none is read apart
		fakeReplay(t, func(ctx context.Context, roots []string, since uint64, timeout time.Duration, cb func(fsevents.Event) bool) bool {
			if !slices.Contains(roots, home) {
				for _, r := range roots {
					if r == store || r == noisy || r == quiet {
						t.Errorf("a shared tree is read apart: %v", roots)
					}
				}
				return true
			}
			for i := range 5 * burstEvents {
				dir := []string{store, noisy, quiet}[i%3]
				if !cb(fsevents.Event{Path: fmt.Sprintf("%s/new%d/f%d", dir, i%50, i), Flags: burstClone}) {
					return true
				}
			}
			<-ctx.Done()
			return false
		})
		res := burstRun(t, store, noisy, quiet, plain)
		if res.hit[store] || res.hit[noisy] || res.hit[quiet] || !res.hit[plain] {
			t.Errorf("hits %v: want only %s answered", res.hit, plain)
		}
	})
}

// The other entries are served while the shared tree is still being read;
// the shared ones follow when it was.
func TestStoreBurstSharedEntriesFollowOnceTheirTreeWasRead(t *testing.T) {
	home, store, noisy, quiet, plain := sharedBurstHome(t)
	release := make(chan struct{})
	fake := &burstReplay{home: home, noisy: noisy, flags: burstClone, apart: func(ctx context.Context, _ func(fsevents.Event) bool) bool {
		select {
		case <-release:
			return true
		case <-ctx.Done():
			return false
		}
	}}
	fakeReplay(t, fake.replay)
	s := OpenSizeStore(context.Background())
	if s == nil {
		t.Fatal("store disabled")
	}
	defer s.Close()
	<-s.ready
	if _, ok := s.lookup(context.Background(), plain); !ok {
		t.Errorf("%s must be answered while the shared tree is read", plain)
	}
	if _, ok := s.lookup(context.Background(), store); ok {
		t.Errorf("%s answered before the burst of a tree sharing its data was read", store)
	}
	close(release)
	waitFor(t, "the verdict of the whole narrowed replay", func() bool {
		s.mu.Lock()
		defer s.mu.Unlock()
		return s.state == replayOK && !strings.Contains(s.narrowed, "still read")
	})
	if _, ok := s.lookup(context.Background(), store); !ok {
		t.Errorf("%s not answered although the burst only added files", store)
	}
	if _, ok := s.lookup(context.Background(), quiet); !ok {
		t.Errorf("%s not answered", quiet)
	}
	if _, ok := s.lookup(context.Background(), noisy); ok {
		t.Errorf("%s changed", noisy)
	}
}

func waitFor(t *testing.T, what string, cond func() bool) {
	t.Helper()
	for deadline := time.Now().Add(5 * time.Second); !cond(); time.Sleep(5 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for %s", what)
		}
	}
}

// A narrowed verdict already served is withdrawn when the home-wide replay
// then reports dropped events: nothing may be trusted.
func TestStoreBurstServedVerdictIsWithdrawnWhenEventsWereDropped(t *testing.T) {
	home, noisy, quiet, cache, other := burstHome(t)
	old := lookupPatience
	lookupPatience = 200 * time.Millisecond
	t.Cleanup(func() { lookupPatience = old })
	work := filepath.Join(home, "work")
	os.Rename(work, work+"-away") // (the narrowed replay gives a root up: it does not decide alone)
	os.Rename(work+"-away", work)
	release := make(chan struct{})
	fake := &burstReplay{home: home, noisy: noisy, flags: burstFile}
	fakeReplay(t, func(ctx context.Context, roots []string, since uint64, timeout time.Duration, cb func(fsevents.Event) bool) bool {
		if !slices.Contains(roots, home) {
			return fake.replay(ctx, roots, since, timeout, cb)
		}
		for i := range 2 * burstEvents {
			if !cb(fsevents.Event{Path: fmt.Sprintf("%s/pkg/f%d", noisy, i), Flags: burstFile}) {
				return true
			}
		}
		select {
		case <-release:
		case <-ctx.Done():
			return false
		}
		cb(fsevents.Event{Path: home, Flags: fsevents.FlagMustScanSubDirs | fsevents.FlagKernelDropped})
		return true
	})
	s := OpenSizeStore(context.Background())
	if s == nil {
		t.Fatal("store disabled")
	}
	defer s.Close()
	<-s.ready
	if _, ok := s.lookup(context.Background(), cache); !ok {
		t.Fatalf("%s not answered by the narrowed replay", cache)
	}
	close(release)
	waitFor(t, "the failed replay", func() bool {
		s.mu.Lock()
		defer s.mu.Unlock()
		return s.state == replayFailed
	})
	for _, p := range []string{quiet, cache, other} {
		if _, ok := s.lookup(context.Background(), p); ok {
			t.Errorf("%s answered after events were dropped", p)
		}
	}
}

// A stream of the narrowed replay that does not read its history to the end
// (flooded by another burst, timed out) proves nothing about its roots.
func TestStoreBurstUnfinishedStreamIsNotTrusted(t *testing.T) {
	home, noisy, quiet, cache, other := burstHome(t)
	old := lookupPatience
	lookupPatience = 300 * time.Millisecond
	t.Cleanup(func() { lookupPatience = old })
	for name, stream := range map[string]func(cb func(fsevents.Event) bool) bool{
		"flooded": func(cb func(fsevents.Event) bool) bool {
			// a second burst, in a directory of ~/other holding no root
			for i := 0; ; i++ {
				if !cb(fsevents.Event{Path: fmt.Sprintf("%s/other/noise/f%d", home, i), Flags: burstFile}) {
					return true
				}
			}
		},
		"timed out": func(func(fsevents.Event) bool) bool { return false },
	} {
		t.Run(name, func(t *testing.T) {
			fake := &burstReplay{home: home, noisy: noisy, flags: burstFile}
			fakeReplay(t, func(ctx context.Context, roots []string, since uint64, timeout time.Duration, cb func(fsevents.Event) bool) bool {
				if slices.Contains(roots, filepath.Join(home, "other")) {
					return stream(cb)
				}
				return fake.replay(ctx, roots, since, timeout, cb)
			})
			res := burstRun(t, noisy, quiet, cache, other)
			if res.state != replayOK || res.narrowed == "" {
				t.Fatalf("replay %s (%s), narrowed %q", stateName(res.state), res.reason, res.narrowed)
			}
			if res.hit[other] {
				t.Errorf("%s answered from the cache although its history was not read to the end", other)
			}
			if !res.hit[quiet] || !res.hit[cache] {
				t.Errorf("hits %v: the streams that ended decide for their roots", res.hit)
			}
			storeRun(t, other) // (measured again for the next case)
		})
	}
}

// With real FSEvents: the narrowed replay reads the history of the
// directories it watches, and misses nothing there.
func TestStoreBurstWithRealEvents(t *testing.T) {
	if testing.Short() {
		t.Skip("creates thousands of files")
	}
	home, noisy, quiet, cache, other := burstHome(t)
	oldBurst := burstEvents
	burstEvents = 1000
	t.Cleanup(func() { burstEvents = oldBurst })
	for i := range 4 * burstEvents {
		write(t, filepath.Join(noisy, fmt.Sprintf("pkg%d", i%50), fmt.Sprintf("f%d", i)), 10)
	}
	grow(t, filepath.Join(cache, "a", "b", "f1"), 5000)
	// The real history, but the home-wide replay is held back: the narrowed
	// one decides.
	narrowed := 0
	var mu sync.Mutex
	fakeReplay(t, func(ctx context.Context, roots []string, since uint64, timeout time.Duration, cb func(fsevents.Event) bool) bool {
		wide := slices.Contains(roots, home)
		if !wide {
			mu.Lock()
			narrowed++
			mu.Unlock()
		}
		ok := fsevents.Changes(ctx, roots, since, timeout, cb)
		if wide {
			<-ctx.Done()
			return false
		}
		return ok
	})
	res := burstRun(t, noisy, quiet, cache, other)
	if res.state != replayOK || res.narrowed == "" || narrowed == 0 {
		t.Fatalf("replay %s (%s), narrowed %q by %d streams", stateName(res.state), res.reason, res.narrowed, narrowed)
	}
	if res.hit[noisy] || res.hit[cache] || !res.hit[quiet] || !res.hit[other] {
		t.Errorf("hits %v: want %s and %s answered, the two changed trees walked", res.hit, quiet, other)
	}
}

// With real FSEvents: the stream of a shared tree read apart reports what
// happened below it, and the sharing rules decide.
func TestStoreBurstInASharedTreeWithRealEvents(t *testing.T) {
	if testing.Short() {
		t.Skip("creates thousands of files")
	}
	for name, removeLink := range map[string]bool{"only additions": false, "a hard link removed": true} {
		t.Run(name, func(t *testing.T) {
			home, store, noisy, quiet, plain := sharedBurstHome(t)
			oldBurst := burstEvents
			burstEvents = 1000
			// (lookups wait: the run must not end on a partial verdict)
			lookupPatience = 10 * time.Second
			t.Cleanup(func() { burstEvents = oldBurst })
			for i := range 4 * burstEvents {
				write(t, filepath.Join(noisy, fmt.Sprintf("new%d", i%50), fmt.Sprintf("f%d", i)), 10)
			}
			if removeLink {
				if err := os.Remove(filepath.Join(noisy, "pkg", "f3")); err != nil {
					t.Fatal(err)
				}
			}
			var mu sync.Mutex
			alone := 0
			fakeReplay(t, func(ctx context.Context, roots []string, since uint64, timeout time.Duration, cb func(fsevents.Event) bool) bool {
				if slices.Equal(roots, []string{noisy}) {
					mu.Lock()
					alone++
					mu.Unlock()
				}
				ok := fsevents.Changes(ctx, roots, since, timeout, cb)
				if slices.Contains(roots, home) {
					<-ctx.Done() // held back: the narrowed replay decides
					return false
				}
				return ok
			})
			res := burstRun(t, store, noisy, quiet, plain)
			if res.state != replayOK || !strings.Contains(res.narrowed, "read apart") || alone == 0 {
				t.Fatalf("replay %s (%s), narrowed %q, %d replays of the tree alone", stateName(res.state), res.reason, res.narrowed, alone)
			}
			if res.hit[noisy] || !res.hit[plain] {
				t.Errorf("hits %v", res.hit)
			}
			if kept := res.hit[store] && res.hit[quiet]; kept == removeLink || res.hit[store] != res.hit[quiet] {
				t.Errorf("hits %v: the other shared trees are trusted unless shared data was taken away", res.hit)
			}
		})
	}
}

// The home-wide replay decides when it ends first: nothing is left out, and
// no proof is needed.
func TestStoreBurstHomeWideReplayStillDecides(t *testing.T) {
	home, noisy, quiet, cache, other := burstHome(t)
	work := filepath.Join(home, "work")
	os.Rename(work, work+"-away") // (no proof for what lies below)
	os.Rename(work+"-away", work)
	release := make(chan struct{})
	fakeReplay(t, func(ctx context.Context, roots []string, since uint64, _ time.Duration, cb func(fsevents.Event) bool) bool {
		if !slices.Contains(roots, home) {
			<-release // the narrowed streams are slower this time
			return true
		}
		defer close(release)
		for i := range 3 * burstEvents {
			if !cb(fsevents.Event{Path: fmt.Sprintf("%s/pkg/f%d", noisy, i), Flags: burstFile, ID: since + uint64(i) + 1}) {
				return true
			}
		}
		return true
	})
	res := burstRun(t, noisy, quiet, cache, other)
	if res.state != replayOK || res.narrowed != "" {
		t.Fatalf("replay %s (%s), narrowed %q: want the home-wide verdict", stateName(res.state), res.reason, res.narrowed)
	}
	if res.hit[noisy] || !res.hit[quiet] || !res.hit[cache] || !res.hit[other] {
		t.Errorf("hits %v", res.hit)
	}
}

// ---------------------------------------------------------------- the plan

// planFixture builds a store over real directories below home, with their
// looks saved by a previous run at event id 100, and entries known from id
// 200.
func planFixture(t *testing.T, roots ...string) (*SizeStore, *storeIndex, map[string]*storedSize) {
	t.Helper()
	home, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	initAppData()
	s := &SizeStore{home: home, dirsWere: map[string]dirID{}}
	byName := map[string]*storedSize{}
	var entries []*storedSize
	for _, rel := range roots {
		p := filepath.Join(home, rel)
		if err := os.MkdirAll(p, 0o755); err != nil {
			t.Fatal(err)
		}
		e := &storedSize{Path: p, Dir: filepath.Dir(p), Real: FoldPath(p), EventID: 200, Stats: Stats{Files: 10}}
		byName[rel] = e
		entries = append(entries, e)
	}
	for _, e := range entries {
		s.noteDirs(context.Background(), e.Dir)
	}
	for d, id := range s.dirsNow {
		id.EventID = 100
		s.dirsWere[d] = id
	}
	return s, newStoreIndex(entries), byName
}

func meterFor(ix *storeIndex, s *SizeStore, counts map[string]int) *burstMeter {
	m := newBurstMeter(ix, s.home)
	for rel, n := range counts {
		m.dirs[FoldPath(filepath.Join(s.home, rel))] = n
		m.events += n
	}
	return m
}

func relDirs(s *SizeStore, plan *narrowPlan) []string {
	var out []string
	for _, st := range plan.streams {
		for _, d := range st {
			rel, _ := filepath.Rel(s.home, d)
			out = append(out, rel)
		}
	}
	slices.Sort(out)
	return out
}

func TestNarrowPlanWatchesAroundTheNoisyDirectories(t *testing.T) {
	s, ix, e := planFixture(t, "work/a/node_modules", "work/b/node_modules", "work/b/dist", "Library/Caches/x", "Library/Caches/y", "Library/Developer/z", "deep/one/two/three")
	// one root and one directory holding no root get the events
	if err := os.MkdirAll(filepath.Join(s.home, "Library", "Caches", "noise"), 0o755); err != nil {
		t.Fatal(err)
	}
	m := meterFor(ix, s, map[string]int{"work/a/node_modules": 60_000, "Library/Caches/noise": 30_000, "deep": 500, "Library/Developer": 20})
	ix.invalid[e["work/a/node_modules"]] = true // (its events did that)
	plan := s.planNarrow(context.Background(), ix, m)
	if plan == nil {
		t.Fatal("no plan")
	}
	want := []string{"Library/Caches/x", "Library/Caches/y", "Library/Developer", "deep", "work/b"}
	if got := relDirs(s, plan); !slices.Equal(got, want) {
		t.Errorf("watched %v, want %v", got, want)
	}
	if ix.lost || ix.unread != 0 {
		t.Errorf("entries given up (%d) although every other root can be read", ix.unread)
	}
	// the busiest watched directory is alone in its stream
	for _, st := range plan.streams {
		if slices.Contains(st, filepath.Join(s.home, "deep")) && len(st) != 1 && len(plan.streams) >= 2 {
			t.Errorf("streams %v: the busiest directory shares its stream", plan.streams)
		}
	}
}

// Roots inside one another, both noisy ("b-x" sorts between "b" and "b/c"):
// the outer one is left out, with everything it holds.
func TestNarrowPlanNestedNoisyRoots(t *testing.T) {
	s, ix, e := planFixture(t, "a/b", "a/b-x", "a/b/c", "a/b/d", "z/quiet")
	for _, r := range []string{"a/b", "a/b-x", "a/b/c"} {
		ix.invalid[e[r]] = true
	}
	plan := s.planNarrow(context.Background(), ix, meterFor(ix, s, map[string]int{"a/b": 30_000, "a/b-x": 20_000, "a/b/c": 20_000}))
	if plan == nil {
		t.Fatal("no plan")
	}
	if got := relDirs(s, plan); !slices.Equal(got, []string{"z"}) {
		t.Errorf("watched %v, want only z", got)
	}
	if !ix.invalid[e["a/b/d"]] || ix.invalid[e["z/quiet"]] {
		t.Errorf("invalid %v: a root inside a left-out one is not read", ix.invalid)
	}
}

func TestNarrowPlanNeedsEventsInFewDirectories(t *testing.T) {
	s, ix, _ := planFixture(t, "a/r", "b/r", "c/r")
	counts := map[string]int{}
	for i := range 100 {
		counts[fmt.Sprintf("noise%d", i)] = 300 // 1% each: nothing worth leaving out
	}
	if plan := s.planNarrow(context.Background(), ix, meterFor(ix, s, counts)); plan != nil {
		t.Errorf("scattered events: plan %+v", plan)
	}
}

func TestNarrowPlanProofs(t *testing.T) {
	type fixture struct {
		s  *SizeStore
		ix *storeIndex
		e  map[string]*storedSize
	}
	build := func(t *testing.T) fixture {
		s, ix, e := planFixture(t, "work/noisy/nm", "work/quiet/nm", "lib/cache")
		ix.invalid[e["work/noisy/nm"]] = true
		return fixture{s, ix, e}
	}
	plan := func(f fixture) *narrowPlan {
		return f.s.planNarrow(context.Background(), f.ix, meterFor(f.ix, f.s, map[string]int{"work/noisy/nm": 50_000}))
	}
	t.Run("unchanged directories", func(t *testing.T) {
		f := build(t)
		if p := plan(f); p == nil || f.ix.invalid[f.e["work/quiet/nm"]] || f.ix.invalid[f.e["lib/cache"]] {
			t.Errorf("plan %+v, invalid %v", p, f.ix.invalid)
		}
	})
	t.Run("no look saved", func(t *testing.T) {
		f := build(t)
		f.s.dirsWere = nil // a cache saved by an older version
		plan(f)
		if !f.ix.invalid[f.e["work/quiet/nm"]] || !f.ix.invalid[f.e["lib/cache"]] || !f.ix.lost {
			t.Errorf("no proof that the directories above did not move: invalid %v", f.ix.invalid)
		}
	})
	t.Run("look younger than the entry", func(t *testing.T) {
		f := build(t)
		work := filepath.Join(f.s.home, "work")
		for _, d := range []string{work, f.s.home, filepath.Dir(f.s.home)} {
			id := f.s.dirsWere[d]
			id.EventID = 300 // taken after the event the entries are known from
			f.s.dirsWere[d] = id
		}
		plan(f)
		if !f.ix.invalid[f.e["work/quiet/nm"]] || !f.ix.invalid[f.e["lib/cache"]] {
			t.Errorf("a look taken after the entry was measured proves nothing before it: invalid %v", f.ix.invalid)
		}
	})
	t.Run("directory changed, its parent did not", func(t *testing.T) {
		f := build(t)
		work := filepath.Join(f.s.home, "work")
		id := f.s.dirsWere[work]
		id.Ctime-- // e.g. an entry was added to it since
		f.s.dirsWere[work] = id
		plan(f)
		if f.ix.invalid[f.e["work/quiet/nm"]] {
			t.Error("no entry of the directory above was renamed: the directory did not move")
		}
	})
	t.Run("directory and parent changed", func(t *testing.T) {
		f := build(t)
		for _, d := range []string{filepath.Join(f.s.home, "work"), f.s.home} {
			id := f.s.dirsWere[d]
			id.Ctime--
			f.s.dirsWere[d] = id
		}
		plan(f)
		if !f.ix.invalid[f.e["work/quiet/nm"]] {
			t.Error("work may have been renamed and back: its roots cannot be trusted")
		}
		if f.ix.invalid[f.e["lib/cache"]] {
			t.Error("the home directory did not move: the directory holding it is unchanged")
		}
	})
	t.Run("root holding the noisy directory", func(t *testing.T) {
		s, ix, e := planFixture(t, "work", "work/quiet/nm", "lib/cache")
		if err := os.MkdirAll(filepath.Join(s.home, "work", "noise"), 0o755); err != nil {
			t.Fatal(err)
		}
		s.planNarrow(context.Background(), ix, meterFor(ix, s, map[string]int{"work/noise": 50_000}))
		if !ix.invalid[e["work"]] || ix.invalid[e["work/quiet/nm"]] || ix.invalid[e["lib/cache"]] {
			t.Errorf("only the root holding the left-out directory is unread: invalid %v", ix.invalid)
		}
	})
}

func TestNarrowPlanReadsHiddenSharedTreesApart(t *testing.T) {
	rel := func(s *SizeStore, paths []string) []string {
		var out []string
		for _, p := range paths {
			r, _ := filepath.Rel(s.home, p)
			out = append(out, r)
		}
		return out
	}
	t.Run("a shared root that got the burst", func(t *testing.T) {
		s, ix, e := planFixture(t, "work/noisy/nm", "work/quiet/nm", "lib/store")
		for _, r := range []string{"work/noisy/nm", "work/quiet/nm", "lib/store"} {
			e[r].Shared = true
		}
		ix.invalid[e["work/noisy/nm"]] = true
		plan := s.planNarrow(context.Background(), ix, meterFor(ix, s, map[string]int{"work/noisy/nm": 50_000}))
		if plan == nil || !slices.Equal(rel(s, plan.own), []string{"work/noisy/nm"}) {
			t.Fatalf("plan %+v: want the noisy shared root read apart", plan)
		}
		if ix.sharedChanged != "" || ix.lost {
			t.Errorf("shared entries dropped (%q) although every shared root is read", ix.sharedChanged)
		}
		if got := relDirs(s, plan); !slices.Equal(got, []string{"lib", "work/quiet"}) {
			t.Errorf("watched %v", got)
		}
	})
	t.Run("roots inside it are read with it", func(t *testing.T) {
		s, ix, e := planFixture(t, "store", "store/v1/index", "lib/cache")
		e["store"].Shared = true
		ix.invalid[e["store"]] = true
		plan := s.planNarrow(context.Background(), ix, meterFor(ix, s, map[string]int{"store": 50_000}))
		if plan == nil || !slices.Equal(rel(s, plan.own), []string{"store"}) || len(plan.ownRoots[0]) != 2 {
			t.Fatalf("plan %+v: want the store read apart, with the root it holds", plan)
		}
		if ix.invalid[e["store/v1/index"]] || ix.lost {
			t.Error("the root inside the tree read apart was given up")
		}
	})
	t.Run("too many", func(t *testing.T) {
		names := []string{"a/nm", "b/nm", "c/nm"}
		s, ix, e := planFixture(t, append(names, "lib/store")...)
		counts := map[string]int{}
		for _, r := range append(names, "lib/store") {
			e[r].Shared = true
		}
		for _, r := range names {
			ix.invalid[e[r]] = true
			counts[r] = 20_000
		}
		plan := s.planNarrow(context.Background(), ix, meterFor(ix, s, counts))
		if plan == nil || len(plan.own) != 0 || ix.sharedChanged == "" {
			t.Errorf("plan %+v, shared entries dropped by %q: want none read apart and the shared entries dropped", plan, ix.sharedChanged)
		}
	})
	t.Run("a directory above it may have moved", func(t *testing.T) {
		s, ix, e := planFixture(t, "work/noisy/nm", "lib/store")
		e["work/noisy/nm"].Shared, e["lib/store"].Shared = true, true
		ix.invalid[e["work/noisy/nm"]] = true
		for _, d := range []string{filepath.Join(s.home, "work", "noisy"), filepath.Join(s.home, "work")} {
			id := s.dirsWere[d]
			id.Ctime--
			s.dirsWere[d] = id
		}
		plan := s.planNarrow(context.Background(), ix, meterFor(ix, s, map[string]int{"work/noisy/nm": 50_000}))
		if plan == nil || len(plan.own) != 0 || ix.sharedChanged == "" {
			t.Errorf("plan %+v: a tree that may have travelled cannot be read by its path", plan)
		}
	})
}

func TestNarrowPlanKeepsTheBiggestTrees(t *testing.T) {
	var roots []string
	n := narrowStreams*narrowPaths + 10
	for i := range n {
		roots = append(roots, fmt.Sprintf("p%03d/nm", i))
	}
	s, ix, e := planFixture(t, append(roots, "noisy/nm")...)
	ix.invalid[e["noisy/nm"]] = true
	for i, r := range roots {
		e[r].Stats.Files = int64(1000 - i)
	}
	plan := s.planNarrow(context.Background(), ix, meterFor(ix, s, map[string]int{"noisy/nm": 50_000}))
	if plan == nil {
		t.Fatal("no plan")
	}
	watched := 0
	for _, st := range plan.streams {
		if len(st) > narrowPaths {
			t.Errorf("a stream watches %d directories", len(st))
		}
		watched += len(st)
	}
	if watched != narrowStreams*narrowPaths || ix.unread != 10 {
		t.Errorf("%d directories watched, %d entries given up; want %d and 10", watched, ix.unread, narrowStreams*narrowPaths)
	}
	if ix.invalid[e[roots[0]]] || !ix.invalid[e[roots[n-1]]] {
		t.Error("the smallest trees are the ones given up")
	}
}

// What the proofs rely on: a directory that was renamed, or removed and
// created again, does not look the same, and neither does the directory
// holding it; changes below leave both alone; a ctime cannot be set back.
func TestDirectoryLooksChangeWhenItMoves(t *testing.T) {
	base, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	initAppData()
	parent := filepath.Join(base, "P")
	dir := filepath.Join(parent, "A")
	sibling := filepath.Join(parent, "B")
	elsewhere := filepath.Join(base, "Q")
	for _, d := range []string{filepath.Join(dir, "sub"), sibling, elsewhere} {
		if err := os.MkdirAll(d, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	look := func(d string) dirID {
		id := lookAt(context.Background(), d)
		if id.Ino == 0 {
			t.Fatalf("cannot look at %s", d)
		}
		return id
	}
	check := func(what string, wantDir, wantParent bool, change func() error) {
		t.Helper()
		time.Sleep(2 * time.Millisecond)
		d0, p0 := look(dir), look(parent)
		if err := change(); err != nil {
			t.Fatalf("%s: %v", what, err)
		}
		if got := !d0.same(look(dir)); got != wantDir {
			t.Errorf("%s: the directory changed = %v, want %v", what, got, wantDir)
		}
		if got := !p0.same(look(parent)); got != wantParent {
			t.Errorf("%s: its parent changed = %v, want %v", what, got, wantParent)
		}
	}
	check("renamed away and back", true, true, func() error {
		if err := os.Rename(dir, filepath.Join(elsewhere, "A")); err != nil {
			return err
		}
		return os.Rename(filepath.Join(elsewhere, "A"), dir)
	})
	check("renamed in place and back", true, true, func() error {
		if err := os.Rename(dir, dir+"2"); err != nil {
			return err
		}
		return os.Rename(dir+"2", dir)
	})
	check("swapped with its sibling, twice", true, true, func() error {
		if err := unix.RenamexNp(dir, sibling, unix.RENAME_SWAP); err != nil {
			return err
		}
		return unix.RenamexNp(dir, sibling, unix.RENAME_SWAP)
	})
	check("renamed to another case and back", true, true, func() error {
		if err := os.Rename(dir, filepath.Join(parent, "a")); err != nil {
			return err
		}
		return os.Rename(filepath.Join(parent, "a"), dir)
	})
	check("a file created deep below", false, false, func() error {
		return os.WriteFile(filepath.Join(dir, "sub", "f"), nil, 0o644)
	})
	check("an entry added to it", true, false, func() error {
		return os.WriteFile(filepath.Join(dir, "f"), nil, 0o644)
	})
	check("setting its ctime back", false, false, func() error {
		// accepted and ignored by APFS; an error would be as good
		ts := unix.Timespec{Sec: 1_000_000_000}
		buf := (*[unsafe.Sizeof(ts)]byte)(unsafe.Pointer(&ts))[:]
		unix.Setattrlist(dir, &unix.Attrlist{Bitmapcount: unix.ATTR_BIT_MAP_COUNT, Commonattr: unix.ATTR_CMN_CHGTIME}, buf, 0)
		return nil
	})
	check("removed and created again", true, true, func() error {
		if err := os.RemoveAll(dir); err != nil {
			return err
		}
		return os.MkdirAll(filepath.Join(dir, "sub"), 0o755)
	})
}

// The looks a run saves are the ones the next run compares, and one that
// did not change keeps the event id it was first known from.
func TestStoreSavesTheLooksOfTheDirectoriesAbove(t *testing.T) {
	home := storeHome(t)
	noWriters(t)
	root := filepath.Join(home, "work", "proj", "node_modules")
	tree(t, root, 40, 2000)
	storeRun(t, root)
	read := func() storeFile {
		f, ok := decodeStore(mustRead(t, SizeCachePath()))
		if !ok {
			t.Fatal("invalid saved cache")
		}
		return f
	}
	first := read()
	dirs := []string{filepath.Join(home, "work", "proj"), filepath.Join(home, "work"), home, filepath.Dir(home)}
	for _, d := range dirs {
		id := first.Dirs[d]
		if id.Ino == 0 || id.EventID == 0 || id.EventID > first.Entries[0].EventID {
			t.Errorf("look of %s = %+v: want one taken no later than the entry's event id %d", d, id, first.Entries[0].EventID)
		}
	}
	if len(first.Dirs) != len(dirs) {
		t.Errorf("%d looks saved, want %d: %v", len(first.Dirs), len(dirs), first.Dirs)
	}
	// work/proj gets a new entry; the others keep their first look
	write(t, filepath.Join(home, "work", "proj", "package.json"), 10)
	fakeReplay(t, events())
	storeRun(t, root)
	second := read()
	for _, d := range dirs {
		a, b := first.Dirs[d], second.Dirs[d]
		changed := d == dirs[0]
		if a.same(b) == changed || (!changed && a.EventID != b.EventID) || b.EventID > second.Entries[0].EventID {
			t.Errorf("look of %s: %+v then %+v (entry known from %d)", d, a, b, second.Entries[0].EventID)
		}
	}
	if (&SizeStore{home: home}).unmovedSince(home) != math.MaxUint64 {
		t.Error("no saved look: no proof")
	}
}
