package fsx

import (
	"bytes"
	"context"
	"encoding/binary"
	"encoding/gob"
	"errors"
	"fmt"
	"hash/crc32"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
	"unsafe"

	"github.com/ludwig-pro/lu-cleaner/internal/diagnostics"
	"github.com/ludwig-pro/lu-cleaner/internal/fsevents"
	"github.com/ludwig-pro/lu-cleaner/internal/scanctl"
	"golang.org/x/sys/unix"
)

// ---------------------------------------------------------------- persistent size cache
//
// A scan measures millions of files, most of which did not change since the
// previous scan. SizeStore keeps, per measured root, the Stats of the last
// complete walk with the identity of the root and the FSEvents event id taken
// before the walk, in ~/Library/Caches/lu-cleaner/sizes.v1. The next run
// replays the FSEvents history since then (fsevents.Changes: file-level
// events, up to the moment of the call) and drops every entry that may have
// changed; the others answer Size(ctx, path, nil) without walking. Items are
// still discovered live by the providers: only sizes come from the cache.
//
// An event on path P invalidates the cached root R when:
//   - P equals R or lies below it (R's content changed);
//   - P is an ancestor of R and that directory itself was created, removed or
//     renamed: R may have been moved away, modified there (events under
//     another path) and moved back. An event that only says the attributes
//     of the directory changed (mode, owner, times, flags, Finder info,
//     extended attributes: attrOnlyDir) leaves it where it is with what it
//     holds, so it invalidates nothing below: the home directory gets such
//     events all the time, and every root lies below it;
//   - P carries FlagMustScanSubDirs and contains R or lies below it.
//
// Writes to a file that stays open report nothing until it is closed (only
// the close, or an ftruncate, is an event): a VM disk, a database and its
// -wal file, a log. Every run lists the files open for writing by the
// processes it may inspect (openForWriting, like lsof) and drops the entries
// holding one. Still unseen: files written by root daemons (not listed), a
// file of the tree written through a hard link outside it while open (listed
// by that other path), writes through a shared memory mapping whose file was
// closed, and holes punched in a file (F_PUNCHHOLE reports nothing, even on
// close).
//
// What deleting a tree frees (Stats.Reclaim) also depends on the other hard
// links and clones of its data, outside it. Creating a clone or a hard link
// reports an event inside the tree (on the source, or on its directory), and
// so does a write through a hard link made outside; but removing a hard link
// or a clone outside, or modifying a clone outside, reports nothing inside
// it. So a change that may take shared data away, inside a tree sharing data
// with others (Reclaim < Bytes: a node_modules installed from the bun cache
// or the pnpm store, the store itself), invalidates every such "shared" tree
// (after deleting a node_modules, the store frees more), and shared trees
// expire after sharedMaxAge. Not seen until the tree changes or its entry
// expires: copies and links removed or modified outside the cached trees,
// which make Reclaim look smaller than what deleting would free. (Hard link
// events cannot be used: git and Spotlight create some all the time.)
//
// A change inside a shared tree cannot take shared data away, and so only
// invalidates that tree, when (sharingMayChange):
//   - it lies in a zone of the tree (an entry directly below its root) where
//     the walk met no file sharing data: the index database of the pnpm
//     store, the .vite or .cache folder of a node_modules. Such a zone only
//     gets a sharing file through an event there, which invalidates the
//     entry and its list of zones with it;
//   - or the event only says its path was created or cloned (addsOnly):
//     event flags accumulate, so that path was never removed, renamed,
//     modified nor had its metadata changed since. Every install from a
//     store reports its files as cloned, and a new copy takes nothing from
//     the others (when it was cloned from a tree holding the whole family,
//     the event on that source invalidates that tree).
//
// Shared entries keep the run's starting event id. Other walks capture their
// own id before identifying the root, so a long scan does not age them all
// out together. Every known shared root must stay covered by the replay: its
// events may be needed to invalidate another tree's reclaimable size. One
// that could not be saved this run (changed and not measured again: a scan
// of other categories, a scan stopped early) is kept as a sentinel, a root
// that is only watched and answers nothing, for as long as its folder
// exists; once the folder is gone, nothing is left there to change. When the
// sentinels cannot be kept, the shared entries are dropped.
//
// Nothing is trusted when the history cannot be: events dropped, ids wrapped
// or going backwards, another FSEvents database (volume UUID), a replay that
// times out or would be too long (the replay time grows with the activity of
// the whole machine since the oldest entry, see replayMaxWindow), files open
// for writing that cannot be listed, a damaged cache file (checksum). The
// history only knows what happened while this system was running: entries
// measured before the current boot are dropped (changes made from Recovery,
// another system or target disk mode; the last events before a crash, which
// fseventsd may not have written yet), and the store is disabled when the home
// directory is not on the data volume of the running system (an external
// disk comes back with the same FSEvents UUID after changes made elsewhere,
// or here while it was mounted with its ownership ignored: fseventsd does
// not record anything then). A hit also re-checks the root itself: same
// inode on the home volume, same mtime and ctime (a rename updates the
// ctime), same resolved path.
//
// A burst of events below a few directories (a node_modules removed or
// installed by another tool: hundreds of thousands of events) would make the
// home-wide replay time out for every entry. A second replay then reads the
// history again without those directories, and decides when it is the first
// to end (store_narrow.go). It reads less and trusts less: the roots it does
// not read are invalid, with every shared entry when one of them shares
// data; and since it gets no event for the directories above the ones it
// watches, a root is only trusted below directories that provably did not
// move since the previous run (their inode and ctime, saved by every run).
// Events dropped still fail the whole replay, whichever stream reports them.
//
// Only complete walks are stored: not cancelled, no unreadable entry (they
// depend on permissions that change without events), root on the home
// volume. Roots outside the home directory are replayed from their parent
// directory only: a rename of a directory above it is not seen (moving
// /opt/homebrew away, changing it and moving it back).
//
// LU_NO_CACHE=1 disables the store (the per-run memo of WithCache stays).
// Test binaries never use the real cache directory: the store is disabled in
// tests unless SizeCacheDir is set.

var (
	listWriters    = openForWriting
	replayChanges  = fsevents.Changes
	currentEventID = fsevents.CurrentEventID
)

// maxSentinels bounds the shared roots that are only watched (a variable for
// tests).
var maxSentinels = 4096

// SizeCacheDir overrides the directory of the persistent size cache (tests).
// Empty means $XDG_CACHE_HOME/lu-cleaner when XDG_CACHE_HOME is set, else
// ~/Library/Caches/lu-cleaner.
var SizeCacheDir string

const (
	storeFileName   = "sizes.v1"
	storeVersion    = 3 // 2: checksum, boot session; 3: zones, sentinels
	storeMagic      = "lu-sizes"
	storeMaxAge     = 7 * 24 * time.Hour
	sharedMaxAge    = 24 * time.Hour
	storeMaxEntries = 50_000
	storeMaxBytes   = 64 << 20
	// Trees smaller than storeMinEntries whose walk took less than
	// storeMinWalk are cheaper to walk again than to validate and store.
	storeMinEntries = 32
	storeMinWalk    = 10 * time.Millisecond
	// replayMaxWindow bounds the replay: fseventsd reads its whole log since
	// the oldest entry (about 1-2 million ids per second), so a busy machine
	// days after the last scan would spend longer replaying than walking.
	replayMaxWindow = 16_000_000
	replayTimeout   = 8 * time.Second
	syncTimeout     = time.Second
)

// lookupPatience: how long after the store was opened Size calls wait for
// the replay; past it they walk (the replay goes on for the later calls). A
// variable for tests.
var lookupPatience = 3 * time.Second

// storedSize is one entry of the cache file.
type storedSize struct {
	Path   string // as requested (lookup key)
	Dir    string // canonical parent directory (symlinks resolved, on-disk case)
	Real   string // FoldPath(Dir/on-disk name): matched against events
	Stats  Stats
	Shared bool // shares data with files outside it (Reclaim < Bytes)
	// Zones (a shared entry) are the entries directly below the root holding
	// files that share data with others (folded names, sorted): a child
	// directory with everything under it, or a file of the root. ZonesOK is
	// false when they are unknown (too many, an older walk): every zone then
	// counts.
	Zones    []string
	ZonesOK  bool
	Ino      uint64
	Mtime    int64 // root mtime, ns
	Ctime    int64 // root ctime, ns
	EventID  uint64
	Measured int64 // unix ns
}

type storeFile struct {
	Version   int
	Volume    string // FSEvents UUID of the home volume
	Boot      string // boot session (kern.bootsessionuuid) of the run that saved it
	Entries   []storedSize
	Sentinels []sentinel
	// Dirs is what the directories above the roots looked like (canonical
	// path): what proves, without their events, that they did not move.
	Dirs map[string]dirID
}

// sentinel is a tree known to share data whose size is not cached any more:
// a change there still invalidates the shared entries (see the top comment).
type sentinel struct {
	Path    string // as it was requested
	Dir     string // canonical parent directory
	Real    string // FoldPath(Dir/on-disk name): matched against events
	EventID uint64 // watched since
}

func (w *sentinel) root() sharedRoot { return sharedRoot{w.Path, w.Dir, w.Real} }

// location is where the tree lies on disk (Real is folded: not a path to open).
func (r sharedRoot) location() string {
	return filepath.Join(r.dir, filepath.Base(filepath.Clean(r.path)))
}

type sharedRoot struct{ path, dir, real string }

func (e *storedSize) sharedRoot() sharedRoot {
	return sharedRoot{e.Path, e.Dir, e.Real}
}

type replayState int

const (
	replayPending   replayState = iota
	replayOK                    // every loaded entry still valid is trusted
	replayCancelled             // run cancelled: loaded entries kept untouched
	replayFailed                // history unusable: loaded entries dropped
)

// SizeStore is the persistent size cache of one engine run. A nil
// *SizeStore is valid and disabled.
type SizeStore struct {
	file   string
	home   string // canonical home directory
	dev    int32  // device of the home volume
	volume string
	boot   string             // boot session
	runID  uint64             // FSEvents id taken when the store was opened, before any walk
	cancel context.CancelFunc // stops the replay (Close)

	dirsMu   sync.Mutex
	dirsNow  map[string]dirID // the directories above the roots, as first seen by this run
	dirsWere map[string]dirID // … as the previous runs saved them (immutable after open)

	loaded   map[string]*storedSize // from disk (immutable after open)
	entries  []*storedSize          // same, in file order
	watched  []sentinel             // shared roots only watched, from disk
	ready    chan struct{}          // closed once the replay decided
	since    uint64                 // oldest event id of the entries
	newest   uint64                 // newest one
	patience time.Time              // lookups stop waiting for the replay then

	replaying    sync.Mutex // held while the replay runs (it may go on after it decided)
	mu           sync.Mutex
	valid        map[*storedSize]bool
	fresh        map[string]*storedSize // measured during this run
	state        replayState
	events       int
	replay       time.Duration
	reason       string
	sharedRoots  map[sharedRoot]bool // loaded or freshly measured shared roots that must remain covered
	sharedLost   bool
	sharedPoison bool                  // a shared tree can be neither replayed nor watched
	knownSince   map[sharedRoot]uint64 // event id the state of each shared root is known from
	lostWhy      string                // why shared entries were dropped (tracing)
	// what the replay invalidated (tracing)
	invalidations string
	narrowed      string // how the replay was narrowed, if it was (tracing)

	hits, hitFiles, misses, impatient atomic.Int64
	walks0, files0                    int64
	skipOtherVolume                   skipCount // walks not stored, by reason (tracing)
	skipErrors, skipSmall             skipCount
}

type skipCount struct{ trees, files atomic.Int64 }

// walk counters (every walk, cached or not: tracing and tests)
var walkCount, walkFiles atomic.Int64

// Walked returns how many trees Size walked in this process and how many
// entries they held (cache hits are not walks).
func Walked() (trees, files int64) { return walkCount.Load(), walkFiles.Load() }

// Tracing reports whether LU_TRACE is set.
func Tracing() bool { return traceOn }

// SizeCachePath returns the file of the persistent size cache.
func SizeCachePath() string {
	dir := SizeCacheDir
	if dir == "" {
		if x := os.Getenv("XDG_CACHE_HOME"); x != "" && filepath.IsAbs(x) {
			dir = filepath.Join(x, "lu-cleaner")
		} else if home, err := os.UserHomeDir(); err == nil && home != "" {
			dir = filepath.Join(home, "Library", "Caches", "lu-cleaner")
		}
	}
	if dir == "" {
		return ""
	}
	return filepath.Join(dir, storeFileName)
}

func storeDisabled() bool {
	if v := os.Getenv("LU_NO_CACHE"); v != "" && v != "0" {
		return true
	}
	// never read or write the user's cache from a test binary
	return testing.Testing() && SizeCacheDir == ""
}

// OpenSizeStore loads the persistent size cache and starts replaying the
// FSEvents history since its entries were measured (in the background: Size
// calls for cached paths wait for it). It returns nil when the cache is
// disabled (LU_NO_CACHE=1, FSEvents unavailable, no home directory, or a
// home directory that is not on the data volume of the running system). ctx
// bounds the replay. Call Close at the end of the run.
func OpenSizeStore(ctx context.Context) *SizeStore {
	ctx = scanctl.Ensure(ctx)
	if ctx.Err() != nil || storeDisabled() || !fsevents.Supported() {
		return nil
	}
	file := SizeCachePath()
	homeEnv, err := os.UserHomeDir()
	if file == "" || err != nil || homeEnv == "" {
		return nil
	}
	home, ok := canonicalDirContext(ctx, homeEnv)
	if !ok || !onBootDataVolumeContext(ctx, home) {
		// The history of another volume misses what changed while it was
		// mounted elsewhere, or here with its ownership ignored (fseventsd
		// does not log then): an external disk can come back with the same
		// FSEvents UUID and changes the history never saw.
		return nil
	}
	boot := bootSessionContext(ctx)
	var hst unix.Stat_t
	if boot == "" || scanctl.DoIO(ctx, func() error { return unix.Stat(home, &hst) }) != nil {
		return nil
	}
	var volume string
	if err := scanctl.DoIO(ctx, func() error {
		volume = fsevents.VolumeUUID(home)
		return nil
	}); err != nil || ctx.Err() != nil || volume == "" {
		return nil
	}
	s := &SizeStore{
		file: file, home: home, dev: hst.Dev,
		boot:   boot,
		volume: volume,
		loaded: map[string]*storedSize{},
		valid:  map[*storedSize]bool{},
		fresh:  map[string]*storedSize{},
		ready:  make(chan struct{}),
		// lookups wait for the replay until then
		patience: time.Now().Add(lookupPatience),
	}
	// The directories above the cached roots are looked at before the id is
	// taken: what they look like then is known from an event no later than
	// the one the entries validated by this run are known from.
	f, loaded := s.restore(ctx)
	// The id comes before any walk: every change after it is replayed next
	// time. Sync makes it include the changes made just before the run
	// (fseventsd records them with a small delay), which would otherwise
	// invalidate the trees measured now at the next run.
	s.runID, _ = fsevents.Sync(ctx, syncTimeout)
	if s.runID == 0 || ctx.Err() != nil {
		return nil
	}
	s.walks0, s.files0 = Walked()
	if loaded {
		s.load(ctx, f, time.Now())
	}
	if ctx.Err() != nil {
		return nil
	}
	if len(s.entries) == 0 && s.newest <= s.runID {
		s.state = replayOK
		s.cancel = func() {}
		close(s.ready)
		return s
	}
	vctx, cancel := context.WithCancel(ctx)
	s.cancel = cancel
	go s.validate(vctx)
	return s
}

// onBootDataVolume reports whether p lies on the data volume of the running
// system, which only this system mounts (and always while it runs).
func onBootDataVolume(p string) bool {
	return onBootDataVolumeContext(context.Background(), p)
}

func onBootDataVolumeContext(ctx context.Context, p string) bool {
	var fs unix.Statfs_t
	return scanctl.DoIO(ctx, func() error { return unix.Statfs(p, &fs) }) == nil && ctx.Err() == nil && unix.ByteSliceToString(fs.Mntonname[:]) == "/System/Volumes/Data"
}

// bootSession identifies the current boot. Entries measured before it are
// not trusted: changes made while this system was not running (from
// Recovery, another system, target disk mode) are not in its history, nor
// the events a crash may have lost (fseventsd writes its log lazily).
func bootSession() string {
	return bootSessionContext(context.Background())
}

func bootSessionContext(ctx context.Context) string {
	var b string
	err := scanctl.DoIO(ctx, func() error {
		var err error
		b, err = unix.Sysctl("kern.bootsessionuuid")
		return err
	})
	if err != nil || ctx.Err() != nil {
		return ""
	}
	return b
}

// expired reports whether an entry is too old to be trusted at now.
func (e *storedSize) expired(now time.Time) bool {
	age := storeMaxAge
	if e.Shared {
		age = sharedMaxAge
	}
	return e.Measured < now.Add(-age).UnixNano()
}

// read reads the cache file; anything unexpected starts from scratch.
func (s *SizeStore) read(ctx context.Context) (storeFile, bool) {
	var fi os.FileInfo
	err := scanctl.DoIO(ctx, func() error {
		var err error
		fi, err = os.Stat(s.file)
		return err
	})
	if err != nil || fi.Size() > storeMaxBytes {
		return storeFile{}, false
	}
	var data []byte
	err = scanctl.DoIO(ctx, func() error {
		var err error
		data, err = os.ReadFile(s.file)
		return err
	})
	if err != nil || ctx.Err() != nil {
		return storeFile{}, false
	}
	f, ok := decodeStore(data)
	if !ok || f.Version != storeVersion || f.Volume != s.volume || f.Boot != s.boot {
		return storeFile{}, false
	}
	return f, true
}

// restore reads the cache file and looks at the directories above its
// roots. Call it before taking the run's event id, and load afterwards.
func (s *SizeStore) restore(ctx context.Context) (storeFile, bool) {
	f, ok := s.read(ctx)
	if !ok {
		return f, false
	}
	s.dirsWere = f.Dirs
	for i := range f.Entries {
		s.noteDirs(ctx, f.Entries[i].Dir)
	}
	for i := range f.Sentinels {
		s.noteDirs(ctx, f.Sentinels[i].Dir)
	}
	return f, ctx.Err() == nil
}

// load keeps the entries of the cache file that can still be replayed.
func (s *SizeStore) load(ctx context.Context, f storeFile, now time.Time) {
	for i := range f.Entries {
		if ctx.Err() != nil {
			return
		}
		e := &f.Entries[i]
		if e.EventID == 0 || e.Path == "" || e.Real == "" || e.Dir == "" || s.loaded[e.Path] != nil {
			// Not something this program writes: a shared tree behind it
			// cannot even be watched.
			if e.Shared {
				s.loseShared("a damaged shared entry", true)
			}
			continue
		}
		tooOld := e.EventID < s.runID && s.runID-e.EventID > replayMaxWindow
		if e.expired(now) || tooOld {
			// (too old to replay, see replayMaxWindow: it would fail the
			// others.) The tree may still share data with the ones measured
			// this run: its root stays known, see Close.
			if e.Shared {
				s.loseShared("a shared entry expired", false)
				s.rememberRoot(e.sharedRoot(), e.EventID)
			}
			continue
		}
		s.loaded[e.Path] = e
		s.entries = append(s.entries, e)
		s.rememberShared(e)
		s.newest = max(s.newest, e.EventID)
	}
	for _, w := range f.Sentinels {
		if ctx.Err() != nil {
			return
		}
		if w.EventID == 0 || w.Path == "" || w.Real == "" || w.Dir == "" {
			s.loseShared("a damaged sentinel", true)
			continue
		}
		s.newest = max(s.newest, w.EventID)
		s.rememberRoot(w.root(), w.EventID)
		if w.EventID < s.runID && s.runID-w.EventID > replayMaxWindow {
			s.loseShared("a sentinel too old to replay", false)
			continue
		}
		s.watched = append(s.watched, w)
	}
	kept := s.entries[:0]
	shared := false
	for _, e := range s.entries {
		if s.sharedLost && e.Shared {
			delete(s.loaded, e.Path)
			continue
		}
		kept = append(kept, e)
		shared = shared || e.Shared
		if s.since == 0 || e.EventID < s.since {
			s.since = e.EventID
		}
	}
	s.entries = kept
	if !shared {
		s.watched = nil // nothing loaded for them to invalidate
	}
	for _, w := range s.watched {
		s.since = min(s.since, w.EventID)
	}
}

// loseShared drops the shared entries loaded from disk: a tree that may
// share data with them was not replayed. When that tree cannot be watched
// either (unwatchable), the shared entries measured this run are not saved.
func (s *SizeStore) loseShared(why string, unwatchable bool) {
	s.sharedLost = true
	s.sharedPoison = s.sharedPoison || unwatchable
	if s.lostWhy == "" {
		s.lostWhy = why
	}
}

// rememberRoot records a tree known to share data, with the event id its
// state is known from.
func (s *SizeStore) rememberRoot(root sharedRoot, since uint64) {
	if s.sharedRoots == nil {
		s.sharedRoots = map[sharedRoot]bool{}
	}
	s.sharedRoots[root] = true
	if s.knownSince == nil {
		s.knownSince = map[sharedRoot]uint64{}
	}
	if old, ok := s.knownSince[root]; !ok || since < old {
		s.knownSince[root] = since
	}
}

// validate replays the history since the oldest entry and keeps the entries
// no event touched.
func (s *SizeStore) validate(ctx context.Context) {
	s.replaying.Lock()
	defer s.replaying.Unlock()
	var once sync.Once
	decided := func() { once.Do(func() { close(s.ready) }) }
	defer decided()
	defer func() {
		if recover() != nil {
			diagnostics.Capture(ctx, diagnostics.NewFault("fsx"))
			s.mu.Lock()
			s.state, s.reason, s.valid = replayFailed, "internal failure during cache validation", nil
			s.mu.Unlock()
		}
	}()
	start := time.Now()
	state, reason := replayOK, ""
	ix, _ := newStoreIndexContext(ctx, s.entries)
	for i := range s.watched {
		ix.watch(&s.watched[i])
	}
	// Files open for writing change without events until they are closed
	// (the close is reported): listed after runID, they cover every write
	// the replay cannot see.
	var writers []string
	writersOK := false
	var writerErr error
	if ctx.Err() == nil {
		writers, writersOK, writerErr = listWriters(ctx)
	}
	// settle applies what a replay does not see and returns the entries
	// still valid (nil when the run was cancelled on the way).
	settle := func(ix *storeIndex) map[*storedSize]bool {
		for _, w := range writers {
			if ctx.Err() != nil {
				return nil
			}
			ix.applyWriter(w)
		}
		ix.finish()
		valid := map[*storedSize]bool{}
		for _, e := range s.entries {
			if ctx.Err() != nil {
				return nil
			}
			if !ix.invalid[e] {
				valid[e] = true
			}
		}
		return valid
	}
	publish := func(ix *storeIndex, state replayState, reason, narrowed string, valid map[*storedSize]bool) {
		invalidations := ix.summary()
		s.mu.Lock()
		s.state, s.reason, s.replay, s.events = state, reason, time.Since(start), ix.events
		s.invalidations, s.narrowed = invalidations, narrowed
		if state == replayOK {
			s.valid = valid
		}
		n := len(s.valid)
		s.mu.Unlock()
		if traceOn {
			fmt.Fprintf(os.Stderr, "[trace] cache validation %s: entries=%d valid=%d events=%d took=%s%s%s\n",
				stateName(state), len(s.entries), n, ix.events, time.Since(start).Round(time.Millisecond), reasonSuffix(reason), reasonSuffix(narrowed))
		}
	}
	served := false // a narrowed replay already decided
	narrowed := ""
	switch {
	case ctx.Err() != nil:
		state, reason = replayCancelled, "cancelled"
	case !writersOK || writerErr != nil:
		state, reason = replayFailed, "cannot list the files open for writing"
	case s.newest > s.runID: // any of them: the ids are not comparable
		state, reason = replayFailed, "event ids went backwards"
	case s.runID-s.since > replayMaxWindow:
		state, reason = replayFailed, fmt.Sprintf("history too long to replay (%d event ids)", s.runID-s.since)
	default:
		var ok bool
		var rescan string
		wide := ix
		ix, ok, rescan, narrowed = s.replayHistory(ctx, ix, func(nx *storeIndex, narrowed string) {
			if valid := settle(nx); valid != nil {
				publish(nx, replayOK, "", narrowed+", the home-wide replay still reading", valid)
				served = true
				decided()
			}
		})
		switch {
		case rescan != "":
			state, reason = replayFailed, rescan
		case served && ix != wide:
			// The home-wide replay learned nothing more (timeout, run over):
			// what the narrowed one found stands.
			s.mu.Lock()
			s.narrowed = narrowed
			s.mu.Unlock()
			return
		case ctx.Err() != nil && ix == wide:
			state, reason = replayCancelled, "cancelled"
		case !ok:
			state, reason = replayFailed, "history unavailable or replay timed out"
		}
	}
	var valid map[*storedSize]bool
	if state == replayOK {
		if valid = settle(ix); valid == nil {
			if served {
				return // cancelled while settling: the narrowed verdict stands
			}
			state, reason = replayCancelled, "cancelled"
		}
	}
	publish(ix, state, reason, narrowed, valid)
}

// watchRoots returns the roots to replay: the home directory, plus the
// parent of every entry outside it.
func (s *SizeStore) watchRoots() []string {
	roots := []string{s.home}
	seen := map[string]bool{s.home: true}
	add := func(dir string) {
		if !Within(dir, s.home) && !seen[dir] {
			seen[dir] = true
			roots = append(roots, dir)
		}
	}
	for _, e := range s.entries {
		add(e.Dir)
	}
	for _, w := range s.watched {
		add(w.Dir)
	}
	return roots
}

// lookup answers from the cache when the entry for path is still valid.
func (s *SizeStore) lookup(ctx context.Context, path string) (Stats, bool) {
	if s == nil || ctx.Err() != nil {
		return Stats{}, false
	}
	e := s.loaded[path]
	if e == nil {
		s.misses.Add(1)
		return Stats{}, false
	}
	select {
	case <-s.ready:
	default:
		t := time.NewTimer(time.Until(s.patience))
		select {
		case <-s.ready:
			t.Stop()
		case <-t.C:
			s.impatient.Add(1)
			s.misses.Add(1)
			return Stats{}, false
		case <-ctx.Done():
			t.Stop()
			return Stats{}, false
		}
	}
	if ctx.Err() != nil {
		return Stats{}, false
	}
	s.mu.Lock()
	ok := s.valid[e]
	s.mu.Unlock()
	if ok {
		id, idOK := identifyContext(ctx, path)
		if ctx.Err() != nil {
			return Stats{}, false
		}
		ok = idOK && id.dev == s.dev && id.ino == e.Ino && id.mtime == e.Mtime && id.ctime == e.Ctime && id.real == e.Real
		if !ok {
			s.mu.Lock()
			delete(s.valid, e)
			s.mu.Unlock()
		}
	}
	if !ok {
		s.misses.Add(1)
		return Stats{}, false
	}
	if ctx.Err() != nil {
		return Stats{}, false
	}
	s.hits.Add(1)
	s.hitFiles.Add(e.Stats.Files)
	return e.Stats, true
}

type walkStart struct {
	root  rootID
	since uint64
}

func (s *SizeStore) beginWalk(ctx context.Context, path string) (walkStart, bool) {
	if s == nil || ctx.Err() != nil {
		return walkStart{}, false
	}
	// (before the id: see noteDirs)
	s.noteDirsAbove(ctx, path)
	since := currentEventID()
	if since == 0 || since < s.runID || ctx.Err() != nil {
		return walkStart{}, false
	}
	id, ok := identifyContext(ctx, path)
	return walkStart{root: id, since: since}, ok
}

// record stores a complete walk whose zones were not tracked (every change
// in the tree then counts as touching shared data).
func (s *SizeStore) record(path string, start walkStart, st Stats, took time.Duration) {
	s.recordZones(path, start, st, zoneInfo{}, took)
}

// recordZones stores a complete walk with the zones of the root holding
// shared data.
func (s *SizeStore) recordZones(path string, start walkStart, st Stats, zones zoneInfo, took time.Duration) {
	if s == nil || start.since == 0 || start.since < s.runID {
		return
	}
	id := start.root
	var skip *skipCount
	switch {
	case id.dev != s.dev:
		skip = &s.skipOtherVolume
	case !id.isDir:
		// a single file: a stat is cheaper than validating an entry
		skip = &s.skipSmall
	case st.Errors != 0:
		skip = &s.skipErrors
	case st.Files+st.Dirs < storeMinEntries && took < storeMinWalk:
		skip = &s.skipSmall
	}
	if skip != nil {
		skip.trees.Add(1)
		skip.files.Add(st.Files)
		return
	}
	e := &storedSize{
		Path: path, Dir: id.dir, Real: id.real, Stats: st,
		Shared: st.Reclaim < st.Bytes,
		Ino:    id.ino, Mtime: id.mtime, Ctime: id.ctime,
		EventID: start.since, Measured: time.Now().UnixNano(),
	}
	if e.Shared {
		e.EventID = s.runID
		e.Zones, e.ZonesOK = zones.shared, zones.ok
	}
	s.mu.Lock()
	s.fresh[path] = e
	s.rememberShared(e)
	s.mu.Unlock()
}

func (s *SizeStore) rememberShared(e *storedSize) {
	if e.Shared {
		s.rememberRoot(e.sharedRoot(), e.EventID)
	}
}

// Close saves the cache (valid entries and this run's walks) and prints a
// summary when LU_TRACE is set. Nothing may use the store afterwards.
func (s *SizeStore) Close() {
	if s == nil {
		return
	}
	// A replay still running is not needed any more (this run is over):
	// stop it, the loaded entries are then kept as they were (or as a
	// narrowed replay that ended found them).
	s.cancel()
	<-s.ready
	s.replaying.Lock() // (taken before the replay decides)
	s.replaying.Unlock()
	s.mu.Lock()
	defer s.mu.Unlock()
	now := time.Now()
	out := make([]storedSize, 0, len(s.entries)+len(s.fresh))
	for _, e := range s.fresh {
		if !e.expired(now) {
			out = append(out, *e)
		}
	}
	for _, e := range s.entries {
		if s.fresh[e.Path] != nil || e.expired(now) {
			continue
		}
		switch s.state {
		case replayOK:
			if !s.valid[e] {
				continue
			}
			c := *e
			c.EventID = s.runID // validated up to now
			out = append(out, c)
		case replayCancelled:
			out = append(out, *e) // nothing learned: keep as it was
		default:
			continue
		}
	}
	if len(out) > storeMaxEntries {
		sort.Slice(out, func(i, j int) bool { return out[i].Measured > out[j].Measured })
		out = out[:storeMaxEntries]
	}
	// Every known shared root stays covered by the next replay: by its entry
	// (shared or not any more: the walk then found nothing shared in it), or
	// by a sentinel while its folder exists. A root that is gone cannot
	// change again, and what its removal freed elsewhere was either replayed
	// (it invalidated the shared entries, measured again since) or is not
	// known to this run at all (replay failed: the loaded entries are
	// dropped).
	covered := make(map[sharedRoot]bool, len(out))
	for i := range out {
		covered[out[i].sharedRoot()] = true
	}
	var sentinels []sentinel
	for root := range s.sharedRoots {
		if covered[root] || s.sharedPoison {
			continue
		}
		if loc := root.location(); !AppDataProtected(loc) {
			if _, err := os.Lstat(loc); errors.Is(err, os.ErrNotExist) {
				continue
			}
		}
		since := s.runID // replayed up to there, or not trusted before
		if s.state == replayCancelled {
			if id, ok := s.knownSince[root]; ok {
				since = id // nothing learned this run
			}
		}
		sentinels = append(sentinels, sentinel{Path: root.path, Dir: root.dir, Real: root.real, EventID: since})
	}
	if len(sentinels) > maxSentinels {
		s.sharedPoison = true
		if s.lostWhy == "" {
			s.lostWhy = "too many shared trees to watch"
		}
	}
	if s.sharedPoison {
		sentinels = nil
		kept := out[:0]
		for _, e := range out {
			if !e.Shared {
				kept = append(kept, e)
			}
		}
		out = kept
	}
	sort.Slice(sentinels, func(i, j int) bool { return sentinels[i].Path < sentinels[j].Path })
	sort.Slice(out, func(i, j int) bool { return out[i].Path < out[j].Path })
	dirs := map[string]dirID{}
	for i := range out {
		s.saveDirs(dirs, out[i].Dir)
	}
	for i := range sentinels {
		s.saveDirs(dirs, sentinels[i].Dir)
	}
	err := writeStore(s.file, storeFile{Version: storeVersion, Volume: s.volume, Boot: s.boot, Entries: out, Sentinels: sentinels, Dirs: dirs})
	if traceOn {
		kept := 0
		for _, e := range out {
			if s.fresh[e.Path] == nil {
				kept++
			}
		}
		trees, files := Walked()
		msg := fmt.Sprintf("hits %d (%d files not walked), misses %d (%d before the replay ended); walked %d trees, %d files; replay %s: %d events in %v%s%s; saved %d entries (%d kept, %d new)",
			s.hits.Load(), s.hitFiles.Load(), s.misses.Load(), s.impatient.Load(), trees-s.walks0, files-s.files0,
			stateName(s.state), s.events, s.replay.Round(time.Millisecond), reasonSuffix(s.reason), reasonSuffix(s.narrowed), len(out), kept, len(out)-kept)
		if s.invalidations != "" {
			msg += "; " + s.invalidations
		}
		shared, sharedFiles := 0, int64(0)
		for _, e := range out {
			if e.Shared {
				shared++
				sharedFiles += e.Stats.Files
			}
		}
		msg += fmt.Sprintf("; shared: %d entries (%d files), %d sentinels", shared, sharedFiles, len(sentinels))
		if s.lostWhy != "" {
			msg += " (" + s.lostWhy + ")"
		}
		for _, c := range []struct {
			name string
			n    *skipCount
		}{{"unreadable entries", &s.skipErrors}, {"other volume", &s.skipOtherVolume}, {"small", &s.skipSmall}} {
			if n := c.n.trees.Load(); n > 0 {
				msg += fmt.Sprintf("; not stored (%s): %d trees, %d files", c.name, n, c.n.files.Load())
			}
		}
		if err != nil {
			msg += "; save failed: " + err.Error()
		}
		fmt.Fprintf(os.Stderr, "[trace] cache %s\n", msg)
	}
}

func stateName(st replayState) string {
	switch st {
	case replayOK:
		return "ok"
	case replayCancelled:
		return "cancelled"
	case replayFailed:
		return "failed"
	}
	return "pending"
}

func reasonSuffix(r string) string {
	if r == "" {
		return ""
	}
	return " (" + r + ")"
}

// The cache file is storeMagic, the CRC-32 (Castagnoli) of the rest, then
// the gob encoding of a storeFile: a damaged file (a flipped bit in an event
// id would skip changes) is ignored as a whole.
var storeCRC = crc32.MakeTable(crc32.Castagnoli)

func decodeStore(data []byte) (storeFile, bool) {
	var f storeFile
	n := len(storeMagic)
	if len(data) < n+4 || string(data[:n]) != storeMagic {
		return f, false
	}
	payload := data[n+4:]
	if crc32.Checksum(payload, storeCRC) != binary.LittleEndian.Uint32(data[n:]) {
		return f, false
	}
	if gob.NewDecoder(bytes.NewReader(payload)).Decode(&f) != nil {
		return storeFile{}, false
	}
	return f, true
}

// writeStore writes the cache file atomically (private to the user, at most
// storeMaxBytes). Close still saves after cancellation so unchanged entries
// keep their history. This maintenance has no scan context and is confined
// to the cache directory and its own .sizes-* temporary files.
func writeStore(file string, f storeFile) error {
	var buf bytes.Buffer
	buf.WriteString(storeMagic)
	buf.Write(make([]byte, 4)) // checksum, below
	if err := gob.NewEncoder(&buf).Encode(f); err != nil {
		return err
	}
	b := buf.Bytes()
	binary.LittleEndian.PutUint32(b[len(storeMagic):], crc32.Checksum(b[len(storeMagic)+4:], storeCRC))
	if buf.Len() > storeMaxBytes {
		return fmt.Errorf("cache too big (%d bytes)", buf.Len())
	}
	dir := filepath.Dir(file)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return err
	}
	// temporary files of runs killed while saving
	if old, _ := filepath.Glob(filepath.Join(dir, ".sizes-*")); len(old) > 0 {
		for _, p := range old {
			if fi, err := os.Lstat(p); err == nil && fi.Mode().IsRegular() && time.Since(fi.ModTime()) > time.Hour {
				os.Remove(p)
			}
		}
	}
	tmp, err := os.CreateTemp(dir, ".sizes-*")
	if err != nil {
		return err
	}
	_, err = tmp.Write(buf.Bytes())
	if cerr := tmp.Close(); err == nil {
		err = cerr
	}
	if err == nil {
		err = os.Rename(tmp.Name(), file)
	}
	if err != nil {
		os.Remove(tmp.Name())
	}
	return err
}

// ---------------------------------------------------------------- root identity

// rootID identifies a measured root: its inode and times, and its resolved
// path (canonical parent directory + name).
type rootID struct {
	dev          int32
	ino          uint64
	mtime, ctime int64
	isDir        bool
	dir, real    string
}

func identify(path string) (rootID, bool) {
	return identifyContext(context.Background(), path)
}

func identifyContext(ctx context.Context, path string) (rootID, bool) {
	var st unix.Stat_t
	if scanctl.DoIO(ctx, func() error { return unix.Lstat(path, &st) }) != nil || ctx.Err() != nil {
		return rootID{}, false
	}
	clean := filepath.Clean(path)
	if !filepath.IsAbs(clean) || clean == "/" {
		return rootID{}, false
	}
	dir, ok := canonicalDirContext(ctx, filepath.Dir(clean))
	if !ok || Within(dir, "/System/Volumes") {
		// (the data volume is reported through its firmlinks, /Users…:
		// FSEvents would not match events spelled any other way)
		return rootID{}, false
	}
	id := rootID{
		dev: st.Dev, ino: st.Ino, mtime: st.Mtim.Nano(), ctime: st.Ctim.Nano(),
		isDir: st.Mode&unix.S_IFMT == unix.S_IFDIR, dir: dir,
	}
	name := filepath.Base(clean)
	if id.isDir {
		// The on-disk spelling of the root's own name, which events carry:
		// APFS folds names more than FoldPath does ("STRASSE" opens
		// "straße", "λογοσ" opens "λογος").
		if p, ok := canonicalPathContext(ctx, clean, unix.O_NOFOLLOW); ok && filepath.Dir(p) == dir {
			name = filepath.Base(p)
		}
	}
	id.real = FoldPath(filepath.Join(dir, name))
	return id, ctx.Err() == nil
}

// canonicalDir returns the path of directory p as the kernel knows it:
// symlinks resolved and the on-disk case of every component (FSEvents only
// reports events below a root spelled that way).
func canonicalDir(p string) (string, bool) { return canonicalPath(p, 0) }

func canonicalDirContext(ctx context.Context, p string) (string, bool) {
	return canonicalPathContext(ctx, p, 0)
}

// canonicalPath is canonicalDir with extra open flags (O_NOFOLLOW).
func canonicalPath(p string, flags int) (string, bool) {
	return canonicalPathContext(context.Background(), p, flags)
}

func canonicalPathContext(ctx context.Context, p string, flags int) (string, bool) {
	var buf [unix.PathMax]byte
	err := scanctl.DoIO(ctx, func() error {
		fd, err := unix.Open(p, unix.O_RDONLY|unix.O_DIRECTORY|unix.O_CLOEXEC|flags, 0)
		if err != nil {
			return err
		}
		defer unix.Close(fd)
		if _, _, errno := unix.Syscall(unix.SYS_FCNTL, uintptr(fd), unix.F_GETPATH, uintptr(unsafe.Pointer(&buf[0]))); errno != 0 {
			return errno
		}
		return nil
	})
	if err != nil || ctx.Err() != nil {
		return "", false
	}
	n := bytes.IndexByte(buf[:], 0)
	if n <= 0 {
		return "", false
	}
	return string(buf[:n]), true
}

// ---------------------------------------------------------------- invalidation

// storeIndex matches events against the cached roots (folded paths).
type storeIndex struct {
	byReal    map[string][]*storedSize
	ancestors map[string]bool // strict ancestors of some root
	sorted    []*storedSize   // by Real
	invalid   map[*storedSize]bool
	watching  map[*storedSize]bool // sentinels: roots only watched, never answered
	events    int

	sharedChanged string // a tree sharing data with others that changed (first one)
	byContent     int    // entries invalidated by events on or above them
	byShared      int    // … because sharedChanged
	byWriters     int    // … because they hold a file open for writing
	unread        int    // … because a narrowed replay did not read their history
	lost          bool   // a narrowed replay gave up entries that events had not invalidated
}

// summary describes the invalidations (tracing).
func (ix *storeIndex) summary() string {
	s := fmt.Sprintf("%d invalidated by changes", ix.byContent)
	if ix.byWriters > 0 {
		s += fmt.Sprintf(", %d holding files open for writing", ix.byWriters)
	}
	if ix.unread > 0 {
		s += fmt.Sprintf(", %d not read by the narrowed replay", ix.unread)
	}
	if ix.byShared > 0 {
		s += fmt.Sprintf(", %d sharing data with %s", ix.byShared, ix.sharedChanged)
	}
	return s
}

func newStoreIndex(entries []*storedSize) *storeIndex {
	ix, _ := newStoreIndexContext(context.Background(), entries)
	return ix
}

func newStoreIndexContext(ctx context.Context, entries []*storedSize) (*storeIndex, error) {
	ix := &storeIndex{byReal: map[string][]*storedSize{}, ancestors: map[string]bool{}, invalid: map[*storedSize]bool{}}
	for _, e := range entries {
		if err := ctx.Err(); err != nil {
			return ix, err
		}
		ix.byReal[e.Real] = append(ix.byReal[e.Real], e)
		for q := parentOf(e.Real); q != ""; q = parentOf(q) {
			if ix.ancestors[q] {
				break // and all of its ancestors
			}
			ix.ancestors[q] = true
		}
		ix.sorted = append(ix.sorted, e)
	}
	sort.Slice(ix.sorted, func(i, j int) bool { return ix.sorted[i].Real < ix.sorted[j].Real })
	return ix, ctx.Err()
}

// watch adds a sentinel: a root sharing data whose size is not cached, where
// a change still invalidates the shared entries. Call it before any event.
func (ix *storeIndex) watch(w *sentinel) {
	r := &storedSize{Path: w.Path, Dir: w.Dir, Real: w.Real, Shared: true, EventID: w.EventID}
	if ix.watching == nil {
		ix.watching = map[*storedSize]bool{}
	}
	ix.watching[r] = true
	ix.byReal[r.Real] = append(ix.byReal[r.Real], r)
	for q := parentOf(r.Real); q != "" && !ix.ancestors[q]; q = parentOf(q) {
		ix.ancestors[q] = true
	}
	i := sort.Search(len(ix.sorted), func(i int) bool { return ix.sorted[i].Real >= r.Real })
	ix.sorted = append(ix.sorted, nil)
	copy(ix.sorted[i+1:], ix.sorted[i:])
	ix.sorted[i] = r
}

// parentOf returns the parent of a clean absolute path ("" for "/").
func parentOf(p string) string {
	if p == "/" || p == "" {
		return ""
	}
	i := strings.LastIndexByte(p, '/')
	if i <= 0 {
		return "/"
	}
	return p[:i]
}

// apply invalidates the roots an event may have changed. It returns the
// folded path of the event and the deepest root holding it ("" outside
// every root).
func (ix *storeIndex) apply(e fsevents.Event) (p, root string) {
	if e.Path == "" || e.Path[0] != '/' {
		return "", ""
	}
	ix.events++
	p = FoldPath(filepath.Clean(e.Path))
	// p is a root or below one: that root's content changed
	for q := p; q != ""; q = parentOf(q) {
		for _, r := range ix.byReal[q] {
			ix.invalidate(r, &ix.byContent, sharingMayChange(r, p, e.Flags))
			if root == "" {
				root = q
			}
		}
	}
	// p is above some roots: the directory itself was created, removed or
	// renamed (the roots may have travelled with it), or everything below it
	// must be rescanned
	if e.Flags&fsevents.FlagMustScanSubDirs != 0 || ix.ancestors[p] && !attrOnlyDir(e.Flags) {
		ix.invalidateBelow(p)
	}
	return p, root
}

// dirAttrFlags are the changes that leave a directory where it is, holding
// what it held: its inode metadata (mode, owner, times, BSD flags), its
// Finder info and its extended attributes.
const dirAttrFlags = fsevents.FlagItemInodeMetaMod | fsevents.FlagItemFinderInfoMod |
	fsevents.FlagItemChangeOwner | fsevents.FlagItemXattrMod

// attrOnlyDir reports an event that only says the attributes of a directory
// changed. Anything else — created, removed, renamed, a mount, another kind
// of item at that path, no reason at all, a flag this build does not know —
// is not: the directory may be another one, or have been elsewhere.
func attrOnlyDir(flags uint32) bool {
	return flags&dirAttrFlags != 0 && flags&^(dirAttrFlags|fsevents.FlagItemIsDir) == 0
}

// applyWriter invalidates the roots holding path, a file open for writing
// (its content may be changing right now).
func (ix *storeIndex) applyWriter(path string) {
	if path == "" || path[0] != '/' {
		return
	}
	p := FoldPath(filepath.Clean(path))
	for q := p; q != ""; q = parentOf(q) {
		for _, r := range ix.byReal[q] {
			ix.invalidate(r, &ix.byWriters, sharingMayChange(r, p, fsevents.FlagItemModified))
		}
	}
}

// invalidate marks r invalid, counting it in *count the first time. cohort
// says the change may take data shared with other trees away: every shared
// entry is then invalid (finish).
func (ix *storeIndex) invalidate(r *storedSize, count *int, cohort bool) {
	if !ix.invalid[r] {
		ix.invalid[r] = true
		if !ix.watching[r] {
			*count++
		}
	}
	if cohort && r.Shared && ix.sharedChanged == "" {
		ix.sharedChanged = r.Path
	}
}

// Event flags that say what an item is, not what happened to it.
const kindFlags = fsevents.FlagItemIsFile | fsevents.FlagItemIsDir | fsevents.FlagItemIsSymlink | fsevents.FlagItemIsHardlink

// addsOnly reports an event that only says its path was created or cloned,
// possibly with its owner, mode, Finder info or extended attributes set.
// Flags accumulate over the events of a path: it was then never removed,
// renamed, modified, nor had its inode metadata changed (a truncation may be
// reported that way) since. Such a path took no data away from another file.
func addsOnly(flags uint32) bool {
	const adds = fsevents.FlagItemCreated | fsevents.FlagItemCloned
	const noise = fsevents.FlagItemXattrMod | fsevents.FlagItemChangeOwner | fsevents.FlagItemFinderInfoMod
	return flags&adds != 0 && flags&^(adds|noise|kindFlags) == 0
}

// sharingMayChange reports whether an event on p, the root r or a path below
// it, may take away data that r shares with other trees: what deleting those
// trees frees would change without any event inside them. Only a shared
// root can; see the top comment for the rules.
func sharingMayChange(r *storedSize, p string, flags uint32) bool {
	switch {
	case !r.Shared:
		return false
	case flags&fsevents.FlagMustScanSubDirs != 0:
		return true // anything may have happened below
	case p == r.Real:
		return !attrOnlyDir(flags) // the folder itself: removed, renamed, replaced…
	case addsOnly(flags):
		return false
	case !r.ZonesOK:
		return true
	}
	zone, _, _ := strings.Cut(p[len(r.Real)+1:], "/")
	i := sort.SearchStrings(r.Zones, zone)
	return i < len(r.Zones) && r.Zones[i] == zone
}

// invalidateBelow invalidates every root strictly below p.
func (ix *storeIndex) invalidateBelow(p string) {
	prefix := p + "/"
	if p == "/" {
		prefix = "/"
	}
	i := sort.Search(len(ix.sorted), func(i int) bool { return ix.sorted[i].Real >= prefix })
	for ; i < len(ix.sorted) && strings.HasPrefix(ix.sorted[i].Real, prefix); i++ {
		ix.invalidate(ix.sorted[i], &ix.byContent, true) // they may have travelled with p
	}
}

// finish applies the rules that need the whole replay: what deleting a tree
// sharing data frees depends on the other copies.
func (ix *storeIndex) finish() {
	if ix.sharedChanged == "" {
		return
	}
	for _, r := range ix.sorted {
		if r.Shared && !ix.invalid[r] {
			ix.invalid[r] = true
			if !ix.watching[r] {
				ix.byShared++
			}
		}
	}
}
