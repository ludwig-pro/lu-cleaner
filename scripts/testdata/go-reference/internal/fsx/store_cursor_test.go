package fsx

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"sync/atomic"
	"testing"
	"time"

	"github.com/ludwig-pro/lu-cleaner/internal/fsevents"
	"github.com/ludwig-pro/lu-cleaner/internal/scanctl"
)

func cursorFixture(t *testing.T) (string, string, *atomic.Uint64) {
	t.Helper()
	home, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	oldID, oldWriters := currentEventID, listWriters
	t.Cleanup(func() { currentEventID, listWriters = oldID, oldWriters })
	id := &atomic.Uint64{}
	currentEventID = id.Load
	listWriters = func(context.Context) ([]string, bool, error) { return nil, true, nil }
	fakeReplay(t, events())
	return home, filepath.Join(t.TempDir(), storeFileName), id
}

func cursorStore(t *testing.T, home, file string, runID uint64) *SizeStore {
	t.Helper()
	id, ok := identify(home)
	if !ok {
		t.Fatal("cannot identify fixture root")
	}
	s := &SizeStore{
		file: file, home: home, dev: id.dev, volume: "test-volume", boot: "test-boot", runID: runID,
		loaded: map[string]*storedSize{}, valid: map[*storedSize]bool{}, fresh: map[string]*storedSize{},
		ready: make(chan struct{}), cancel: func() {}, patience: time.Now().Add(lookupPatience),
	}
	if f, ok := s.restore(context.Background()); ok {
		s.load(context.Background(), f, time.Now())
	}
	if len(s.entries) == 0 && s.newest <= s.runID {
		s.state = replayOK
		close(s.ready)
	} else {
		s.validate(context.Background())
	}
	return s
}

func savedCursors(t *testing.T, file string) map[string]storedSize {
	t.Helper()
	f, ok := decodeStore(mustRead(t, file))
	if !ok {
		t.Fatal("invalid saved cache")
	}
	entries := make(map[string]storedSize, len(f.Entries))
	for _, e := range f.Entries {
		entries[e.Path] = e
	}
	return entries
}

func TestStoreLongScanKeepsRecentWalks(t *testing.T) {
	for _, gap := range []uint64{replayMaxWindow, replayMaxWindow + 1} {
		t.Run(fmt.Sprint(gap), func(t *testing.T) {
			home, file, id := cursorFixture(t)
			early, late := filepath.Join(home, "early"), filepath.Join(home, "late")
			tree(t, early, 40, 5000)
			tree(t, late, 40, 5000)
			s := cursorStore(t, home, file, 100)
			ctx := WithSizeStore(context.Background(), s)
			id.Store(100)
			if _, err := Size(ctx, early, nil); err != nil {
				t.Fatal(err)
			}
			id.Store(100 + gap)
			want, err := Size(ctx, late, nil)
			if err != nil {
				t.Fatal(err)
			}
			WaitCache(ctx)
			s.Close()
			if got := savedCursors(t, file)[late].EventID; got != 100+gap {
				t.Fatalf("late walk cursor = %d, want %d", got, 100+gap)
			}
			var replayed uint64
			fakeReplay(t, func(_ context.Context, _ []string, since uint64, _ time.Duration, _ func(fsevents.Event) bool) bool {
				replayed = since
				return true
			})
			s = cursorStore(t, home, file, 100+gap)
			ctx = WithSizeStore(context.Background(), s)
			before, _ := Walked()
			if _, err := Size(ctx, early, nil); err != nil {
				t.Fatal(err)
			}
			got, err := Size(ctx, late, nil)
			if err != nil || got != want {
				t.Fatalf("late result = %+v, %v; want %+v", got, err, want)
			}
			WaitCache(ctx)
			s.Close()
			after, _ := Walked()
			wantHits, wantWalks, wantSince := int64(2), int64(0), uint64(100)
			if gap > replayMaxWindow {
				wantHits, wantWalks, wantSince = 1, 1, 100+gap
			}
			if s.hits.Load() != wantHits || after-before != wantWalks || replayed != wantSince {
				t.Fatalf("hits=%d walks=%d since=%d; want %d, %d, %d", s.hits.Load(), after-before, replayed, wantHits, wantWalks, wantSince)
			}
		})
	}
}

func TestStoreWalkCursorPrecedesRootIdentity(t *testing.T) {
	home, file, _ := cursorFixture(t)
	root := filepath.Join(home, "root")
	tree(t, root, 40, 1000)
	s := cursorStore(t, home, file, 100)
	currentEventID = func() uint64 {
		if err := os.Rename(root, root+"-old"); err != nil {
			t.Fatal(err)
		}
		tree(t, root, 40, 5000)
		return 200
	}
	c := &sizeCache{store: s}
	want, err := c.measure(scanctl.Ensure(context.Background()), root)
	if err != nil {
		t.Fatal(err)
	}
	s.Close()
	s = cursorStore(t, home, file, 300)
	defer s.Close()
	if got, ok := s.lookup(context.Background(), root); !ok || got != want {
		t.Fatalf("root identified before cursor capture: hit=%v stats=%+v", ok, got)
	}
}

func TestStoreMutationDuringWalkIsReplayed(t *testing.T) {
	home, file, id := cursorFixture(t)
	root := filepath.Join(home, "root")
	tree(t, root, 40, 5000)
	id.Store(200)
	s := cursorStore(t, home, file, 100)
	start, ok := s.beginWalk(context.Background(), root)
	if !ok {
		t.Fatal("walk could not start")
	}
	entered, resume := make(chan struct{}), make(chan struct{})
	done := make(chan struct{})
	var st Stats
	var err error
	go func() {
		defer close(done)
		st, err = Size(context.Background(), root, &Options{Skip: func(path, _ string) bool {
			if path == filepath.Join(root, "a") {
				close(entered)
				<-resume
			}
			return false
		}})
	}()
	<-entered
	changed := filepath.Join(root, "a", "b", "f0")
	grow(t, changed, 20_000)
	id.Store(300)
	close(resume)
	<-done
	if err != nil {
		t.Fatal(err)
	}
	s.record(root, start, st, time.Second)
	s.Close()
	if got := savedCursors(t, file)[root].EventID; got != 200 {
		t.Fatalf("walk cursor = %d, want the pre-mutation cursor 200", got)
	}
	fakeReplay(t, func(_ context.Context, _ []string, since uint64, _ time.Duration, cb func(fsevents.Event) bool) bool {
		if since < 300 {
			cb(fsevents.Event{Path: changed, ID: 300, Flags: fsevents.FlagItemModified})
		}
		return true
	})
	s = cursorStore(t, home, file, 400)
	defer s.Close()
	if _, ok := s.lookup(context.Background(), root); ok {
		t.Fatal("mutation during the walk was skipped by replay")
	}
}

func TestStoreUnavailableWalkCursorStillMeasures(t *testing.T) {
	for _, cursor := range []uint64{0, 99, 100} {
		t.Run(fmt.Sprint(cursor), func(t *testing.T) {
			home, file, id := cursorFixture(t)
			root := filepath.Join(home, "root")
			tree(t, root, 40, 1000)
			id.Store(cursor)
			s := cursorStore(t, home, file, 100)
			ctx := WithSizeStore(context.Background(), s)
			st, err := Size(ctx, root, nil)
			WaitCache(ctx)
			s.Close()
			if err != nil || st.Files != 40 {
				t.Fatalf("walk skipped: stats=%+v err=%v", st, err)
			}
			_, saved := savedCursors(t, file)[root]
			if saved != (cursor == 100) {
				t.Fatalf("cursor %d: saved=%v", cursor, saved)
			}
		})
	}
}

func TestStoreCancelledCursorCaptureDoesNotPersist(t *testing.T) {
	home, file, _ := cursorFixture(t)
	root := filepath.Join(home, "root")
	tree(t, root, 40, 1000)
	s := cursorStore(t, home, file, 100)
	ctx, cancel := context.WithCancel(context.Background())
	currentEventID = func() uint64 { cancel(); return 200 }
	ctx = WithSizeStore(ctx, s)
	_, err := Size(ctx, root, nil)
	WaitCache(ctx)
	s.Close()
	if err == nil || len(savedCursors(t, file)) != 0 {
		t.Fatalf("cancelled walk persisted: err=%v", err)
	}
}

func sharedEntry(path string, shared bool, cursor uint64) storedSize {
	return storedSize{Path: path, Dir: filepath.Dir(path), Real: path, Shared: shared, EventID: cursor, Measured: time.Now().UnixNano()}
}

func TestStoreLoadingIncompleteSharedCohort(t *testing.T) {
	for _, loss := range []string{"window", "expired", "identity", "zero cursor", "duplicate"} {
		t.Run(loss, func(t *testing.T) {
			home, file, _ := cursorFixture(t)
			runID := uint64(replayMaxWindow + 100)
			a, b, plain := sharedEntry(home+"/a", true, runID), sharedEntry(home+"/b", true, runID), sharedEntry(home+"/plain", false, runID)
			entries := []storedSize{a, b, plain}
			switch loss {
			case "window":
				entries[0].EventID = 1
			case "expired":
				entries[0].Measured = time.Now().Add(-25 * time.Hour).UnixNano()
			case "identity":
				entries[0].Real = ""
			case "zero cursor":
				entries[0].EventID = 0
			case "duplicate":
				entries = append(entries, a)
			}
			if err := writeStore(file, storeFile{Version: storeVersion, Volume: "test-volume", Boot: "test-boot", Entries: entries}); err != nil {
				t.Fatal(err)
			}
			s := cursorStore(t, home, file, runID)
			if s.loaded[a.Path] != nil || s.loaded[b.Path] != nil || s.loaded[plain.Path] == nil || s.state != replayOK {
				t.Fatalf("lost shared member left candidates: %+v, state=%s", s.loaded, stateName(s.state))
			}
			s.Close()
			if out := savedCursors(t, file); len(out) != 1 || out[plain.Path].Path != plain.Path {
				t.Fatalf("saved incomplete shared cohort: %+v", out)
			}
		})
	}
}

// savedSentinels returns the watched roots of the saved cache, by path.
func savedSentinels(t *testing.T, file string) map[string]sentinel {
	t.Helper()
	f, ok := decodeStore(mustRead(t, file))
	if !ok {
		t.Fatal("invalid saved cache")
	}
	out := make(map[string]sentinel, len(f.Sentinels))
	for _, w := range f.Sentinels {
		out[w.Path] = w
	}
	return out
}

// Every known shared root stays covered by the next replay: by its entry,
// or, when it could not be saved this run, by a sentinel while its folder
// exists (its changes may still free data in the other shared trees). A root
// whose folder is gone has nothing left to change and is forgotten. The
// other shared entries are kept either way.
func TestStoreCloseKeepsSharedRootsCovered(t *testing.T) {
	cases := []struct {
		loss     string
		shared   int    // shared entries saved
		sentinel string // root watched when its folder exists ("" = none)
	}{
		{"none", 2, ""},
		{"shared replacement", 2, ""},
		{"invalidated", 1, "a"},
		{"expired", 1, "a"},
		{"nonshared replacement", 1, ""}, // measured again: nothing shared in it any more
		{"canonical real", 2, "a"},       // the tree at the old location is another one now
		{"canonical dir", 2, "a"},
		{"fresh expired", 2, "fresh-shared"},
		{"fresh eviction", 2, "fresh-shared"},
	}
	for _, c := range cases {
		for _, exists := range []bool{true, false} {
			name := c.loss + "/folder gone"
			if exists {
				name = c.loss + "/folder exists"
			}
			t.Run(name, func(t *testing.T) {
				home, file, _ := cursorFixture(t)
				a, b, plain := sharedEntry(home+"/a", true, 100), sharedEntry(home+"/b", true, 100), sharedEntry(home+"/plain", false, 100)
				if err := writeStore(file, storeFile{Version: storeVersion, Volume: "test-volume", Boot: "test-boot", Entries: []storedSize{a, b, plain}}); err != nil {
					t.Fatal(err)
				}
				if exists {
					for _, dir := range []string{"a", "b", "fresh-shared"} {
						if err := os.Mkdir(filepath.Join(home, dir), 0o755); err != nil {
							t.Fatal(err)
						}
					}
				}
				s := cursorStore(t, home, file, 200)
				switch c.loss {
				case "invalidated":
					delete(s.valid, s.loaded[a.Path])
				case "expired":
					s.loaded[a.Path].Measured = time.Now().Add(-25 * time.Hour).UnixNano()
				case "shared replacement", "nonshared replacement", "canonical real", "canonical dir":
					id := rootID{dev: s.dev, isDir: true, dir: a.Dir, real: a.Real}
					st := Stats{Bytes: 100, Reclaim: 50, Files: 40}
					if c.loss == "nonshared replacement" {
						st.Reclaim = st.Bytes
					} else if c.loss == "canonical real" {
						id.real += "-new"
					} else if c.loss == "canonical dir" {
						id.dir += "-new"
					}
					s.record(a.Path, walkStart{root: id, since: 250}, st, time.Second)
				case "fresh expired", "fresh eviction":
					path := home + "/fresh-shared"
					id := rootID{dev: s.dev, isDir: true, dir: home, real: path}
					s.record(path, walkStart{root: id, since: 250}, Stats{Bytes: 100, Reclaim: 50, Files: 40}, time.Second)
					if s.fresh[path].EventID != 200 {
						t.Fatal("shared walk did not keep the run cursor")
					}
					if c.loss == "fresh expired" {
						s.fresh[path].Measured = time.Now().Add(-25 * time.Hour).UnixNano()
						break
					}
					s.fresh[path].Measured = time.Now().Add(-time.Hour).UnixNano()
					for i := range storeMaxEntries - 3 {
						p := fmt.Sprintf("%s/filler-%d", home, i)
						e := sharedEntry(p, false, 250)
						s.fresh[p] = &e
					}
				}
				s.Close()
				out := savedCursors(t, file)
				shared := 0
				for _, e := range out {
					if e.Shared {
						shared++
					}
				}
				if shared != c.shared || out[plain.Path].Path != plain.Path || !out[b.Path].Shared {
					t.Fatalf("shared=%d want=%d; plain retained=%v; b shared=%v", shared, c.shared, out[plain.Path].Path == plain.Path, out[b.Path].Shared)
				}
				if c.loss == "fresh eviction" && len(out) != storeMaxEntries {
					t.Fatalf("saved %d entries, want the capacity %d", len(out), storeMaxEntries)
				}
				watched := savedSentinels(t, file)
				wantWatched := 0
				if exists && c.sentinel != "" {
					wantWatched = 1
					w, ok := watched[filepath.Join(home, c.sentinel)]
					if !ok || w.EventID != 200 || w.Dir != home || w.Real != filepath.Join(home, c.sentinel) {
						t.Fatalf("sentinel of %s = %+v (%v), want it watched from the run cursor 200", c.sentinel, w, ok)
					}
				}
				if len(watched) != wantWatched {
					t.Fatalf("sentinels = %+v, want %d", watched, wantWatched)
				}
			})
		}
	}
}

// A sentinel does what the entry it replaces did for the other shared trees:
// a change there that may take shared data away invalidates them. It answers
// no size itself, and goes away once its tree is measured again.
func TestStoreSentinelInvalidatesSharedEntries(t *testing.T) {
	setup := func(t *testing.T) (home, file string, b, plain storedSize) {
		home, file, _ = cursorFixture(t)
		b, plain = sharedEntry(home+"/b", true, 100), sharedEntry(home+"/plain", false, 100)
		// (Real is the folded path, as identify writes it: events are matched against it)
		w := sentinel{Path: home + "/a", Dir: home, Real: FoldPath(home + "/a"), EventID: 100}
		if err := os.Mkdir(home+"/a", 0o755); err != nil {
			t.Fatal(err)
		}
		if err := writeStore(file, storeFile{Version: storeVersion, Volume: "test-volume", Boot: "test-boot", Entries: []storedSize{b, plain}, Sentinels: []sentinel{w}}); err != nil {
			t.Fatal(err)
		}
		return
	}
	for _, c := range []struct {
		name   string
		ev     fsevents.Event
		keepsB bool
	}{
		{"removal below", fsevents.Event{Path: "/a/x/f", Flags: fsevents.FlagItemRemoved | fsevents.FlagItemIsFile}, false},
		{"modification below", fsevents.Event{Path: "/a/f", Flags: fsevents.FlagItemModified | fsevents.FlagItemIsFile}, false},
		{"the folder renamed", fsevents.Event{Path: "/a", Flags: fsevents.FlagItemRenamed | fsevents.FlagItemIsDir}, false},
		{"a file cloned from it", fsevents.Event{Path: "/a/x/f", Flags: fsevents.FlagItemCloned | fsevents.FlagItemIsFile}, true},
		{"a new file", fsevents.Event{Path: "/a/x/new", Flags: fsevents.FlagItemCreated | fsevents.FlagItemXattrMod | fsevents.FlagItemIsFile}, true},
		{"the folder's attributes", fsevents.Event{Path: "/a", Flags: fsevents.FlagItemInodeMetaMod | fsevents.FlagItemIsDir}, true},
		{"elsewhere", fsevents.Event{Path: "/other/f", Flags: fsevents.FlagItemRemoved | fsevents.FlagItemIsFile}, true},
	} {
		t.Run(c.name, func(t *testing.T) {
			home, file, b, plain := setup(t)
			var since uint64
			ev := c.ev
			ev.Path = home + ev.Path
			fakeReplay(t, func(_ context.Context, _ []string, from uint64, _ time.Duration, cb func(fsevents.Event) bool) bool {
				since = from
				cb(ev)
				return true
			})
			s := cursorStore(t, home, file, 300)
			if s.state != replayOK || since != 100 {
				t.Fatalf("state=%s, replayed since %d, want the sentinel's cursor 100", stateName(s.state), since)
			}
			if got := s.valid[s.loaded[b.Path]]; got != c.keepsB {
				t.Errorf("shared entry valid=%v, want %v", got, c.keepsB)
			}
			if !s.valid[s.loaded[plain.Path]] {
				t.Error("an entry sharing nothing does not depend on the sentinel")
			}
			if s.loaded[home+"/a"] != nil {
				t.Fatal("a sentinel must never answer a size")
			}
			s.Close()
			if w, ok := savedSentinels(t, file)[home+"/a"]; !ok || w.EventID != 300 {
				t.Errorf("the sentinel stays, validated up to this run: %+v (%v)", w, ok)
			}
		})
	}

	t.Run("measured again", func(t *testing.T) {
		home, file, _, _ := setup(t)
		s := cursorStore(t, home, file, 300)
		id := rootID{dev: s.dev, isDir: true, dir: home, real: FoldPath(home + "/a")}
		s.record(home+"/a", walkStart{root: id, since: 350}, Stats{Bytes: 100, Reclaim: 50, Files: 40}, time.Second)
		s.Close()
		if w := savedSentinels(t, file); len(w) != 0 {
			t.Errorf("an entry covers the root again: %+v", w)
		}
		if e := savedCursors(t, file)[home+"/a"]; !e.Shared {
			t.Errorf("entry not saved: %+v", e)
		}
	})

	t.Run("folder removed", func(t *testing.T) {
		home, file, b, _ := setup(t)
		if err := os.Remove(home + "/a"); err != nil {
			t.Fatal(err)
		}
		fakeReplay(t, events(fsevents.Event{Path: home + "/a", Flags: fsevents.FlagItemRemoved | fsevents.FlagItemIsDir}))
		s := cursorStore(t, home, file, 300)
		if s.valid[s.loaded[b.Path]] {
			t.Fatal("removing the watched tree may free data in the shared entries")
		}
		s.Close()
		if w := savedSentinels(t, file); len(w) != 0 {
			t.Errorf("nothing left to watch: %+v", w)
		}
	})

	t.Run("replay cancelled", func(t *testing.T) {
		home, file, b, _ := setup(t)
		s := cursorStore(t, home, file, 300)
		s.state = replayCancelled // (what Close finds after an interrupted replay)
		s.Close()
		if w := savedSentinels(t, file)[home+"/a"]; w.EventID != 100 {
			t.Errorf("nothing was learned: the sentinel keeps its cursor, got %d", w.EventID)
		}
		if e := savedCursors(t, file)[b.Path]; e.EventID != 100 || !e.Shared {
			t.Errorf("shared entry = %+v, want it kept as it was", e)
		}
	})

	t.Run("no shared entry loaded", func(t *testing.T) {
		home, file, _, plain := setup(t)
		w := sentinel{Path: home + "/a", Dir: home, Real: FoldPath(home + "/a"), EventID: 100}
		if err := writeStore(file, storeFile{Version: storeVersion, Volume: "test-volume", Boot: "test-boot", Entries: []storedSize{plain}, Sentinels: []sentinel{w}}); err != nil {
			t.Fatal(err)
		}
		s := cursorStore(t, home, file, 300)
		if len(s.watched) != 0 {
			t.Error("nothing loaded depends on the sentinel: it need not be replayed")
		}
		s.Close()
		if w := savedSentinels(t, file)[home+"/a"]; w.EventID != 300 {
			t.Errorf("the tree still exists and may share with what the next runs measure: %+v", w)
		}
	})
}

// What cannot be watched is not trusted: a sentinel this program would not
// write, one whose history is too long to replay, or more trees than the
// cache watches. The shared entries go (the loaded ones, and for a root that
// cannot be watched at all, the ones measured this run too).
func TestStoreSentinelsThatCannotBeKept(t *testing.T) {
	record := func(s *SizeStore, path string) {
		id := rootID{dev: s.dev, isDir: true, dir: filepath.Dir(path), real: path}
		s.record(path, walkStart{root: id, since: s.runID + 50}, Stats{Bytes: 100, Reclaim: 50, Files: 40}, time.Second)
	}
	sharedSaved := func(t *testing.T, file string) (n int) {
		for _, e := range savedCursors(t, file) {
			if e.Shared {
				n++
			}
		}
		return n
	}

	t.Run("damaged", func(t *testing.T) {
		home, file, _ := cursorFixture(t)
		b, plain := sharedEntry(home+"/b", true, 100), sharedEntry(home+"/plain", false, 100)
		bad := sentinel{Path: home + "/a", Dir: home, Real: "", EventID: 100}
		if err := writeStore(file, storeFile{Version: storeVersion, Volume: "test-volume", Boot: "test-boot", Entries: []storedSize{b, plain}, Sentinels: []sentinel{bad}}); err != nil {
			t.Fatal(err)
		}
		s := cursorStore(t, home, file, 200)
		if s.loaded[b.Path] != nil || s.loaded[plain.Path] == nil {
			t.Fatalf("loaded: %+v", s.loaded)
		}
		record(s, home+"/fresh")
		s.Close()
		if n := sharedSaved(t, file); n != 0 || len(savedSentinels(t, file)) != 0 {
			t.Errorf("shared entries saved next to a root that cannot be watched: %d", n)
		}
	})

	t.Run("too old to replay", func(t *testing.T) {
		home, file, _ := cursorFixture(t)
		runID := uint64(replayMaxWindow + 100)
		b, plain := sharedEntry(home+"/b", true, runID), sharedEntry(home+"/plain", false, runID)
		old := sentinel{Path: home + "/a", Dir: home, Real: home + "/a", EventID: 1}
		if err := os.Mkdir(home+"/a", 0o755); err != nil {
			t.Fatal(err)
		}
		if err := writeStore(file, storeFile{Version: storeVersion, Volume: "test-volume", Boot: "test-boot", Entries: []storedSize{b, plain}, Sentinels: []sentinel{old}}); err != nil {
			t.Fatal(err)
		}
		s := cursorStore(t, home, file, runID)
		if s.loaded[b.Path] != nil || s.loaded[plain.Path] == nil || s.state != replayOK {
			t.Fatalf("what happened in the watched tree is unknown: loaded %+v, state %s", s.loaded, stateName(s.state))
		}
		record(s, home+"/fresh")
		s.Close()
		// The walks of this run are sound, and the tree is watched from now on.
		if n := sharedSaved(t, file); n != 1 {
			t.Errorf("shared entries saved: %d, want the fresh one", n)
		}
		if w := savedSentinels(t, file)[home+"/a"]; w.EventID != runID {
			t.Errorf("sentinel = %+v, want it watched from this run", w)
		}
	})

	t.Run("too many", func(t *testing.T) {
		old := maxSentinels
		maxSentinels = 1
		t.Cleanup(func() { maxSentinels = old })
		home, file, _ := cursorFixture(t)
		a, b, c := sharedEntry(home+"/a", true, 100), sharedEntry(home+"/b", true, 100), sharedEntry(home+"/c", true, 100)
		for _, dir := range []string{"a", "b", "c"} {
			if err := os.Mkdir(filepath.Join(home, dir), 0o755); err != nil {
				t.Fatal(err)
			}
		}
		if err := writeStore(file, storeFile{Version: storeVersion, Volume: "test-volume", Boot: "test-boot", Entries: []storedSize{a, b, c}}); err != nil {
			t.Fatal(err)
		}
		s := cursorStore(t, home, file, 200)
		delete(s.valid, s.loaded[a.Path])
		delete(s.valid, s.loaded[b.Path])
		s.Close()
		if n := sharedSaved(t, file); n != 0 || len(savedSentinels(t, file)) != 0 {
			t.Errorf("two roots to watch, one allowed: shared %d, sentinels %d", n, len(savedSentinels(t, file)))
		}
	})
}

func TestStoreDiscardedSharedFutureStillFails(t *testing.T) {
	home := storeHome(t)
	oldWriters := listWriters
	t.Cleanup(func() { listWriters = oldWriters })
	listWriters = func(context.Context) ([]string, bool, error) { return nil, true, nil }
	fakeReplay(t, events())
	s := openRun(t)
	a, b := sharedEntry(home+"/future", true, s.runID+1_000_000), sharedEntry(home+"/expired", true, s.runID)
	b.Measured = time.Now().Add(-25 * time.Hour).UnixNano()
	f := storeFile{Version: storeVersion, Volume: s.volume, Boot: s.boot, Entries: []storedSize{a, b}}
	s.Close()
	if err := writeStore(SizeCachePath(), f); err != nil {
		t.Fatal(err)
	}
	s = openRun(t)
	defer s.Close()
	if s.state != replayFailed || len(s.valid) != 0 {
		t.Fatalf("discarding the cohort hid the future cursor: state=%s valid=%d", stateName(s.state), len(s.valid))
	}
}
