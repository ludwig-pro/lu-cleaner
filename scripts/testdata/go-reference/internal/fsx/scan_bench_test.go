package fsx

import (
	"fmt"
	"os"
	"path/filepath"
	"testing"

	"github.com/ludwig-pro/lu-cleaner/internal/scanctl"
)

// Exercise the decoder separately from disk latency and the OS page cache.
func BenchmarkConsumeBulk(b *testing.B) {
	for _, n := range []int{8, 512} {
		b.Run(fmt.Sprint(n), func(b *testing.B) {
			var buf []byte
			for i := range n {
				buf = append(buf, bulkRecord(fmt.Sprintf("module-%04d.js", i), vREG, 0, 4096)...)
			}
			ctx := b.Context()
			b.ReportAllocs()
			for b.Loop() {
				var total int64
				err := consumeBulk(ctx, -1, buf, n, func(e *bulkEntry) { total += e.alloc })
				if err != nil || total != int64(n)*4096 {
					b.Fatalf("incomplete batch: %d bytes, %v", total, err)
				}
			}
		})
	}
}

func BenchmarkCloneStats(b *testing.B) {
	const n = 20_000
	w := &walker{clones: make(map[volKey]*cloneFamily, n)}
	for i := range n {
		share := fileShare{known: true, cloneID: uint64(i + 1), refs: 2}
		w.accountFile(4096, true, 1, 1, uint64(i+1), share)
	}
	b.ReportAllocs()
	for b.Loop() {
		if got := w.stats(); got.Bytes != 4096*n || got.Reclaim != 0 {
			b.Fatal(got)
		}
	}
}

// Many small package directories stress the per-directory cost of sizing.
// No run cache: each iteration must actually walk the tree.
func BenchmarkSizePackages(b *testing.B) {
	root := b.TempDir()
	for i := range 256 {
		dir := filepath.Join(root, fmt.Sprintf("package-%03d", i))
		if err := os.Mkdir(dir, 0700); err != nil {
			b.Fatal(err)
		}
		for j := range 8 {
			if err := os.WriteFile(filepath.Join(dir, fmt.Sprintf("module-%d.js", j)), nil, 0600); err != nil {
				b.Fatal(err)
			}
		}
	}
	limits, _, _ := scanctl.Resolve("eco", "")
	ctl := scanctl.New(limits)
	defer ctl.Close()
	ctx := scanctl.With(b.Context(), ctl)
	b.ReportAllocs()
	for b.Loop() {
		st, err := Size(ctx, root, nil)
		if err != nil || st.Errors != 0 || st.Files != 2048 || st.Dirs != 257 {
			b.Fatalf("incomplete walk: %+v %v", st, err)
		}
	}
}

func BenchmarkDirectoryNames(b *testing.B) {
	root := b.TempDir()
	for i := range 2048 {
		if err := os.WriteFile(filepath.Join(root, fmt.Sprintf("file-%04d", i)), nil, 0600); err != nil {
			b.Fatal(err)
		}
	}
	ctx := scanctl.Ensure(b.Context())
	b.Run("list", func(b *testing.B) {
		b.ReportAllocs()
		for b.Loop() {
			names, err := ReadNames(ctx, root)
			if err != nil || len(names) != 2048 {
				b.Fatalf("got %d names: %v", len(names), err)
			}
		}
	})
	b.Run("glob", func(b *testing.B) {
		pattern := filepath.Join(root, "file-10*")
		b.ReportAllocs()
		for b.Loop() {
			names, err := Glob(ctx, pattern)
			if err != nil || len(names) != 100 {
				b.Fatalf("got %d names: %v", len(names), err)
			}
		}
	})
}
