package fsx

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strconv"
	"testing"

	"github.com/ludwig-pro/lu-cleaner/internal/fsevents"
	"github.com/ludwig-pro/lu-cleaner/internal/scanctl"
)

// The walk notes which entries directly below the root hold files sharing
// data with others (hard links, clones): only a change there can alter what
// deleting another tree frees.
func TestWalkNotesTheZonesHoldingSharedData(t *testing.T) {
	base := t.TempDir()
	outside := filepath.Join(base, "outside")
	root := filepath.Join(base, "Store")
	write(t, filepath.Join(outside, "blob"), 20_000)
	// links/: hard links to files outside, deep below the zone.
	if err := os.MkdirAll(filepath.Join(root, "Links", "a", "b"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Link(filepath.Join(outside, "blob"), filepath.Join(root, "Links", "a", "b", "blob")); err != nil {
		t.Fatal(err)
	}
	// private/: plain files only, however deep.
	write(t, filepath.Join(root, "private", "x", "y", "plain"), 5000)
	// files of the root itself: one linked outside, one plain.
	if err := os.Link(filepath.Join(outside, "blob"), filepath.Join(root, "linked.bin")); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(root, "index.db"), 5000)
	// an empty folder and a symlink share nothing.
	if err := os.Mkdir(filepath.Join(root, "empty"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("private", filepath.Join(root, "alias")); err != nil {
		t.Fatal(err)
	}
	want := []string{"linked.bin", "links"} // folded names, sorted

	for _, bulk := range []bool{true, false} {
		t.Run(fmt.Sprintf("bulk=%v", bulk), func(t *testing.T) {
			old := useBulk
			useBulk = bulk && old
			t.Cleanup(func() { useBulk = old })
			_, zones, err := sizeZones(scanctl.Ensure(context.Background()), root, nil, true)
			if err != nil {
				t.Fatal(err)
			}
			if !zones.ok || !reflect.DeepEqual(zones.shared, want) {
				t.Errorf("zones = %v (ok %v), want %v", zones.shared, zones.ok, want)
			}
		})
	}

	// Not asked: nothing is tracked. A cancelled walk did not see every file.
	if _, zones, _ := sizeZones(scanctl.Ensure(context.Background()), root, nil, false); zones.ok || zones.shared != nil {
		t.Errorf("untracked walk returned zones: %+v", zones)
	}
	ctx, cancel := context.WithCancel(scanctl.Ensure(context.Background()))
	cancel()
	if _, zones, _ := sizeZones(ctx, root, nil, true); zones.ok {
		t.Error("a cancelled walk must not claim to know the zones")
	}
}

// APFS clones mark their zone too, the origin as well as the copy.
func TestWalkNotesClonedZones(t *testing.T) {
	if !useBulk || !useCloneAttrs {
		t.Skip("bulk attributes disabled")
	}
	base := t.TempDir()
	store, nm := filepath.Join(base, "store"), filepath.Join(base, "proj", "node_modules")
	writeRandom(t, filepath.Join(store, "files", "pkg.bin"), 1*mb)
	writeRandom(t, filepath.Join(store, "index.db"), 64<<10)
	clone(t, filepath.Join(store, "files", "pkg.bin"), filepath.Join(nm, ".pnpm", "pkg", "pkg.bin"))
	writeRandom(t, filepath.Join(nm, ".cache", "own.bin"), 64<<10)
	for root, want := range map[string][]string{store: {"files"}, nm: {".pnpm"}} {
		st, zones, err := sizeZones(scanctl.Ensure(context.Background()), root, nil, true)
		if err != nil {
			t.Fatal(err)
		}
		if st.Reclaim >= st.Bytes {
			t.Skipf("this volume reports no clone sharing: %+v", st)
		}
		if !zones.ok || !reflect.DeepEqual(zones.shared, want) {
			t.Errorf("%s: zones = %v (ok %v), want %v", filepath.Base(root), zones.shared, zones.ok, want)
		}
	}
}

// Past maxZones names the zones are unknown: every change counts.
func TestWalkGivesUpOnTooManyZones(t *testing.T) {
	z := &zoneTracker{}
	for i := range maxZones + 1 {
		z.files = append(z.files, "f"+strconv.Itoa(i))
	}
	if info := z.info(); info.ok || info.shared != nil {
		t.Errorf("%d zones kept", len(info.shared))
	}
	z.files = z.files[:maxZones]
	if info := z.info(); !info.ok || len(info.shared) != maxZones {
		t.Errorf("exactly maxZones zones must be kept: ok=%v n=%d", info.ok, len(info.shared))
	}
}

func TestStoreIndexSharedZones(t *testing.T) {
	const (
		file     = fsevents.FlagItemIsFile
		dir      = fsevents.FlagItemIsDir
		created  = fsevents.FlagItemCreated
		removed  = fsevents.FlagItemRemoved
		renamed  = fsevents.FlagItemRenamed
		modified = fsevents.FlagItemModified
		meta     = fsevents.FlagItemInodeMetaMod
		cloned   = fsevents.FlagItemCloned
		xattr    = fsevents.FlagItemXattrMod
	)
	mk := func(p string, shared bool, zones ...string) *storedSize {
		return &storedSize{Path: p, Real: FoldPath(p), Shared: shared, Zones: zones, ZonesOK: zones != nil}
	}
	const storePath, nmPath = "/Users/u/Library/pnpm/store", "/Users/u/Code/app/node_modules"
	cases := []struct {
		name   string
		path   string
		flags  uint32
		cohort bool // every shared entry is invalid, not only the tree that changed
	}{
		// Zones holding nothing shared: the tree alone.
		{"index database rewritten", storePath + "/index.db", modified | file, false},
		{"index journal removed", storePath + "/index.db-wal", removed | file, false},
		{"a private folder emptied", nmPath + "/.vite/deps/chunk.js", removed | file, false},
		{"a new zone", nmPath + "/.cache/new/file", created | modified | file, false},
		// Zones holding shared data: anything that may take data away.
		{"a store file removed", storePath + "/files/1c/7f2b", removed | file, true},
		{"a store file modified", storePath + "/files/1c/7f2b", modified | file, true},
		{"a store file renamed", storePath + "/files/1c/7f2b", renamed | file, true},
		{"a store file's metadata (a truncation?)", storePath + "/files/1c/7f2b", meta | file, true},
		{"a package folder removed", nmPath + "/.pnpm/react@19/node_modules/react/index.js", removed | file, true},
		{"created then removed (flags accumulate)", storePath + "/links/.probe", created | removed | cloned | xattr | dir, true},
		{"created then modified", storePath + "/files/new", created | modified | file, true},
		{"no reason given", storePath + "/files/1c/7f2b", file, true},
		{"an unknown flag", storePath + "/files/1c/7f2b", created | file | 0x40000000, true},
		{"the zone name in another case", "/users/U/library/PNPM/store/FILES/1c/7f2b", removed | file, true},
		// …but not what only adds a copy: what every install from a store reports.
		{"a store file cloned", storePath + "/files/1c/7f2b", cloned | file, false},
		{"a store folder cloned", storePath + "/links/@/ansi/4.3.2", cloned | dir, false},
		{"a new store file", storePath + "/files/9a/new", created | xattr | file, false},
		{"a new clone in a package folder", nmPath + "/.pnpm/pkg/index.js", created | cloned | file, false},
		// The root itself.
		{"the root's attributes", storePath, meta | dir, false},
		{"the root renamed", storePath, renamed | dir, true},
		{"the root removed", storePath, removed | dir, true},
		// Coalesced events hide what happened.
		{"must scan inside a private zone", nmPath + "/.cache", fsevents.FlagMustScanSubDirs | dir, true},
		{"must scan the root", storePath, fsevents.FlagMustScanSubDirs, true},
	}
	for _, c := range cases {
		store := mk(storePath, true, "files", "links")
		nm := mk(nmPath, true, ".pnpm")
		other := mk("/Users/u/Code/other/node_modules", true, ".pnpm")
		legacy := mk("/Users/u/.bun/install/cache", true) // zones unknown
		plain := mk("/Users/u/Library/Caches/x", false)
		all := []*storedSize{store, nm, other, legacy, plain}
		ix := newStoreIndex(all)
		ix.apply(fsevents.Event{Path: c.path, Flags: c.flags})
		ix.finish()
		changed := store
		if FoldPath(c.path) == nm.Real || len(c.path) > len(nmPath) && FoldPath(c.path[:len(nmPath)]) == nm.Real {
			changed = nm
		}
		for _, e := range all {
			want := e == changed || c.cohort && e.Shared
			if ix.invalid[e] != want {
				t.Errorf("%s: %s invalid=%v, want %v", c.name, e.Path, ix.invalid[e], want)
			}
		}
	}

	// Without known zones every change in the tree counts, as before.
	legacy := mk("/Users/u/.bun/install/cache", true)
	nm := mk(nmPath, true, ".pnpm")
	ix := newStoreIndex([]*storedSize{legacy, nm})
	ix.apply(fsevents.Event{Path: legacy.Path + "/tmp/x", Flags: modified | file})
	ix.finish()
	if !ix.invalid[nm] {
		t.Error("a change in a tree whose zones are unknown must invalidate the shared entries")
	}

	// A file open for writing is being modified right now: same zones.
	store := mk(storePath, true, "files", "links")
	nm = mk(nmPath, true, ".pnpm")
	ix = newStoreIndex([]*storedSize{store, nm})
	ix.applyWriter(storePath + "/index.db-wal")
	ix.finish()
	if !ix.invalid[store] || ix.invalid[nm] {
		t.Errorf("writer in a private zone: store invalid=%v nm invalid=%v, want true and false", ix.invalid[store], ix.invalid[nm])
	}
	ix = newStoreIndex([]*storedSize{store, nm})
	ix.applyWriter(storePath + "/files/1c/7f2b")
	ix.finish()
	if !ix.invalid[store] || !ix.invalid[nm] {
		t.Errorf("writer in a shared zone: store invalid=%v nm invalid=%v, want both", ix.invalid[store], ix.invalid[nm])
	}
}

func TestAddsOnly(t *testing.T) {
	for flags, want := range map[uint32]bool{
		fsevents.FlagItemCloned | fsevents.FlagItemIsFile:                                                               true,
		fsevents.FlagItemCloned | fsevents.FlagItemIsDir:                                                                true,
		fsevents.FlagItemCreated | fsevents.FlagItemIsSymlink | fsevents.FlagItemXattrMod:                               true,
		fsevents.FlagItemCreated | fsevents.FlagItemIsHardlink | fsevents.FlagItemIsFile | fsevents.FlagItemChangeOwner: true,
		fsevents.FlagItemCreated | fsevents.FlagItemFinderInfoMod:                                                       true,
		fsevents.FlagItemXattrMod | fsevents.FlagItemIsFile:                                                             false, // no creation: says nothing about the data
		fsevents.FlagItemIsFile: false,
		0:                       false,
		fsevents.FlagItemCreated | fsevents.FlagItemModified:       false,
		fsevents.FlagItemCreated | fsevents.FlagItemInodeMetaMod:   false,
		fsevents.FlagItemCreated | fsevents.FlagItemRemoved:        false,
		fsevents.FlagItemCloned | fsevents.FlagItemRenamed:         false,
		fsevents.FlagItemCreated | fsevents.FlagItemIsLastHardlink: false,
		fsevents.FlagItemCreated | fsevents.FlagMustScanSubDirs:    false,
		fsevents.FlagItemCreated | fsevents.FlagMount:              false,
	} {
		if got := addsOnly(flags); got != want {
			t.Errorf("addsOnly(%#x) = %v, want %v", flags, got, want)
		}
	}
}

// End to end, with the real history: a store and a node_modules sharing its
// files. The store's own bookkeeping (a database next to the shared files)
// changes on every install: the store is measured again, the node_modules is
// still answered from the cache. Taking a shared file away still invalidates
// both.
func TestStoreSharedTreeChangedInAPrivateZone(t *testing.T) {
	home := storeHome(t)
	store := filepath.Join(home, "Library", "pnpm", "store")
	nm := filepath.Join(home, "proj", "node_modules")
	for i := range 40 {
		name := "f" + strconv.Itoa(i)
		write(t, filepath.Join(store, "files", name), 20_000)
		if err := os.MkdirAll(filepath.Join(nm, ".pnpm"), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.Link(filepath.Join(store, "files", name), filepath.Join(nm, ".pnpm", name)); err != nil {
			t.Fatal(err)
		}
	}
	write(t, filepath.Join(store, "index.db"), 4096)
	first := storeRun(t, store, nm)
	if st := first.stats[store]; st.Reclaim >= st.Bytes {
		t.Fatalf("the store should share its files: %+v", st)
	}
	if r := storeRun(t, store, nm); r.hits != 2 {
		t.Fatalf("hits %d, want 2", r.hits)
	}

	grow(t, filepath.Join(store, "index.db"), 8192)
	write(t, filepath.Join(store, "index.db-wal"), 100)
	after := storeRun(t, store, nm)
	if after.hits != 1 || after.walked != 1 {
		t.Errorf("after the store's database changed: hits %d walked %d, want the node_modules answered (1) and the store walked (1)", after.hits, after.walked)
	}
	if got, want := after.stats[nm], first.stats[nm]; got != want {
		t.Errorf("node_modules stats changed: %+v, want %+v", got, want)
	}
	if after.stats[store].Bytes <= first.stats[store].Bytes {
		t.Errorf("the store was not measured again: %+v", after.stats[store])
	}
	if r := storeRun(t, store, nm); r.hits != 2 {
		t.Fatalf("hits %d after the re-measure, want 2", r.hits)
	}

	// A shared file leaves the node_modules: the store now frees it.
	if err := os.Remove(filepath.Join(nm, ".pnpm", "f0")); err != nil {
		t.Fatal(err)
	}
	last := storeRun(t, store, nm)
	if last.hits != 0 || last.walked != 2 {
		t.Errorf("after a shared file was removed: hits %d walked %d, want 0 and 2", last.hits, last.walked)
	}
	if last.stats[store].Reclaim <= after.stats[store].Reclaim {
		t.Errorf("store reclaim %d, want more than %d", last.stats[store].Reclaim, after.stats[store].Reclaim)
	}
}

// A scan of other categories, or one stopped early, does not measure every
// shared tree again: the ones it measured are kept, and the one left out is
// watched until a later run measures it.
func TestStorePartialRunKeepsSharedEntries(t *testing.T) {
	home := storeHome(t)
	store := filepath.Join(home, "Library", "pnpm", "store")
	nm := filepath.Join(home, "proj", "node_modules")
	for i := range 40 {
		name := "f" + strconv.Itoa(i)
		write(t, filepath.Join(store, "files", name), 20_000)
		if err := os.MkdirAll(filepath.Join(nm, ".pnpm"), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.Link(filepath.Join(store, "files", name), filepath.Join(nm, ".pnpm", name)); err != nil {
			t.Fatal(err)
		}
	}
	write(t, filepath.Join(store, "index.db"), 4096)
	storeRun(t, store, nm)
	grow(t, filepath.Join(store, "index.db"), 8192) // the store changed…
	if r := storeRun(t, nm); r.hits != 1 {          // …and this run does not measure it
		t.Fatalf("hits %d, want the node_modules answered", r.hits)
	}
	f, ok := decodeStore(mustRead(t, SizeCachePath()))
	if !ok || len(f.Sentinels) != 1 || f.Sentinels[0].Path != store {
		t.Fatalf("the store must be watched: %+v", f.Sentinels)
	}
	// A shared file removed from the watched store: the node_modules frees more.
	if err := os.Remove(filepath.Join(store, "files", "f0")); err != nil {
		t.Fatal(err)
	}
	r := storeRun(t, store, nm)
	if r.hits != 0 || r.walked != 2 {
		t.Errorf("hits %d walked %d after the watched tree lost a shared file, want 0 and 2", r.hits, r.walked)
	}
	if f, ok := decodeStore(mustRead(t, SizeCachePath())); !ok || len(f.Sentinels) != 0 {
		t.Errorf("both trees have entries again: %+v", f.Sentinels)
	}
}
