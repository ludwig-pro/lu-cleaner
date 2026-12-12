package fsx

import (
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"testing"

	"golang.org/x/sys/unix"
)

// bulkRecord builds a getattrlistbulk record carrying the attributes the
// size walk requests, in the order the kernel packs them.
func bulkRecord(name string, objType, flags uint32, alloc int64) []byte {
	le := binary.LittleEndian
	var b []byte
	u32 := func(v uint32) { b = le.AppendUint32(b, v) }
	u64 := func(v uint64) { b = le.AppendUint64(b, v) }
	u32(0) // length, patched below
	u32(bulkAttrs.commonAttr)
	u32(0) // volattr
	u32(0) // dirattr
	fileAttr := uint32(0)
	if objType != vDIR {
		fileAttr = bulkAttrs.fileAttr
	}
	u32(fileAttr)
	u32(0) // forkattr
	u32(0) // ATTR_CMN_ERROR
	nameRef := len(b)
	u32(0) // name offset, patched below
	u32(uint32(len(name) + 1))
	u32(7)          // ATTR_CMN_DEVID
	u32(objType)    // ATTR_CMN_OBJTYPE
	u64(1700000000) // ATTR_CMN_MODTIME (timespec)
	u64(0)
	u32(flags) // ATTR_CMN_FLAGS
	u64(42)    // ATTR_CMN_FILEID
	if objType != vDIR {
		u32(1)             // ATTR_FILE_LINKCOUNT
		u64(uint64(alloc)) // ATTR_FILE_TOTALSIZE
		u64(uint64(alloc)) // ATTR_FILE_ALLOCSIZE
	}
	le.PutUint32(b[nameRef:], uint32(len(b)-nameRef))
	b = append(b, name...)
	b = append(b, 0)
	le.PutUint32(b, uint32(len(b)))
	return b
}

func TestDecodeBulkReadsBSDFlags(t *testing.T) {
	var e bulkEntry
	decodeBulk(bulkRecord("Documents", vDIR, unix.SF_DATALESS|unix.UF_COMPRESSED, 0), &e)
	if e.hasError || string(e.name) != "Documents" || e.objType != vDIR || e.ino != 42 || e.dev != 7 {
		t.Fatalf("directory record misread: %+v", e)
	}
	if !e.dataless() {
		t.Fatalf("SF_DATALESS lost: flags %#x", e.flags)
	}
	decodeBulk(bulkRecord("notes.txt", vREG, 0, 8192), &e)
	if e.hasError || string(e.name) != "notes.txt" || e.alloc != 8192 || e.nlink != 1 || e.ino != 42 {
		t.Fatalf("file record misread (the flags shift every later field): %+v", e)
	}
	if e.dataless() {
		t.Fatal("a local file is not dataless")
	}
}

func TestConsumeBulkStreamsRecords(t *testing.T) {
	const n = scanBatch + 3
	var buf []byte
	for i := range n {
		buf = append(buf, bulkRecord(fmt.Sprint(i), vREG, 0, int64(i))...)
	}
	ctx, c := controlled(t, t.Context(), "1")
	defer c.Close()
	zones := &zoneTracker{}
	seen := 0
	err := consumeBulk(ctx, -1, buf, n, func(e *bulkEntry) {
		if string(e.name) != fmt.Sprint(seen) || e.alloc != int64(seen) || e.hasError {
			t.Fatalf("record %d: %+v", seen, e)
		}
		if seen == 0 {
			zones.mark(zoneRoot, e.name)
		}
		seen++
	})
	if err != nil || seen != n {
		t.Fatalf("read %d of %d: %v", seen, n, err)
	}
	if err := consumeBulk(ctx, -1, buf[:len(buf)-1], n, func(*bulkEntry) {}); err == nil {
		t.Fatal("truncated buffer accepted as complete")
	}
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	seen = 0
	err = consumeBulk(ctx, -1, buf, n, func(*bulkEntry) { seen++; cancel() })
	if !errors.Is(err, context.Canceled) || seen != 1 {
		t.Fatalf("cancellation after %d records: %v", seen, err)
	}
	clear(buf) // the kernel buffer is reused on the next read
	if got := zones.info().shared; len(got) != 1 || got[0] != "0" {
		t.Fatalf("zone name was not preserved: %q", got)
	}
}

// The kernel really returns the flags where decodeBulk expects them: a
// user-settable flag (hidden) set on one entry must come back on that entry
// only, with every other field intact.
func TestBulkWalkReturnsFlagsOfRealEntries(t *testing.T) {
	dir := t.TempDir()
	plain, hidden := filepath.Join(dir, "plain"), filepath.Join(dir, "hidden")
	for _, p := range []string{plain, hidden} {
		if err := os.Mkdir(p, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(filepath.Join(dir, "file"), []byte("data"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := unix.Chflags(hidden, unix.UF_HIDDEN); err != nil {
		t.Skipf("chflags unsupported here: %v", err)
	}
	got := map[string]bulkEntry{}
	ok, err := readDirBulk(dir, func(e *bulkEntry) {
		entry := *e
		entry.name = nil
		got[string(e.name)] = entry
	})
	if !ok || err != nil {
		t.Skipf("getattrlistbulk unavailable here: ok=%v err=%v", ok, err)
	}
	if len(got) != 3 {
		t.Fatalf("entries: %v", got)
	}
	if got["hidden"].flags&unix.UF_HIDDEN == 0 || got["plain"].flags&unix.UF_HIDDEN != 0 {
		t.Fatalf("flags: hidden %#x, plain %#x", got["hidden"].flags, got["plain"].flags)
	}
	if got["file"].objType != vREG || got["file"].size != 4 || got["hidden"].objType != vDIR {
		t.Fatalf("fields shifted by the flags attribute: %+v", got)
	}
	for name, e := range got {
		if e.dataless() {
			t.Fatalf("%s is local", name)
		}
	}
}

func TestDatalessProbesOnLocalFiles(t *testing.T) {
	ctx := context.Background()
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "a"), nil, 0o644); err != nil {
		t.Fatal(err)
	}
	if Dataless(ctx, dir) || HasDataless(ctx, dir) || Dataless(ctx, filepath.Join(dir, "missing")) || HasDataless(ctx, filepath.Join(dir, "missing")) {
		t.Fatal("local or missing paths are never dataless")
	}
	if IsDataless(nil) {
		t.Fatal("nil info")
	}
	var st unix.Stat_t
	st.Flags = unix.SF_DATALESS
	if !isDataless(&st) {
		t.Fatal("SF_DATALESS not recognized")
	}
}

func TestIsCloudOnlyError(t *testing.T) {
	err := &os.PathError{Op: "open", Path: "/Users/u/Documents/evicted", Err: unix.EDEADLK}
	if !IsCloudOnlyError(err) || !IsCloudOnlyError(fmt.Errorf("listing: %w", err)) {
		t.Error("EDEADLK is what a read of a placeholder returns while scanning")
	}
	if IsCloudOnlyError(nil) || IsCloudOnlyError(os.ErrPermission) || IsCloudOnlyError(os.ErrNotExist) {
		t.Error("other errors are not cloud-only placeholders")
	}
}
