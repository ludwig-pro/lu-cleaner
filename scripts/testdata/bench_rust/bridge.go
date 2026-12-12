//go:build bench_rust

// Copied into fsx in a temporary build, never linked to the published CLI.
package fsx

/*
#cgo LDFLAGS: -L${SRCDIR} -lmeasure
#cgo darwin LDFLAGS: -lSystem -lc -lm
#cgo linux LDFLAGS: -ldl -lpthread -lm
#include <stdlib.h>
#include <stdint.h>
typedef struct { int64_t size, apparent, freed, files, dirs, newest_ns; } BenchStats;
int32_t rust_measure(const char *path, BenchStats *out);
*/
import "C"

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"time"
	"unsafe"

	"github.com/ludwig-pro/lu-cleaner/internal/scanctl"
)

// Never use this experimental binary for cleaning or outside the fixture.
func init() {
	root := os.Getenv("LU_BENCH_ROOT")
	flags := []string{"--json", "--min-size", "0", "--scan-mode", "fast"}
	end := len(os.Args) - len(flags)
	if end < 3 || root == "" || os.Args[1] != "artifacts" || !slices.Equal(os.Args[end:], flags) {
		panic("read-only artifacts benchmark only")
	}
	for i, arg := range os.Args[2:end] {
		if arg != filepath.Join(root, fmt.Sprintf("r%02d", i)) {
			panic("unexpected benchmark argument")
		}
	}
}

// Use one of the existing eight I/O slots per tree for the two controls.
// They run only on small immutable fixtures without clouds, clones or mounts.
func benchmarkSize(ctx context.Context, path string) (Stats, error) {
	if !Within(path, os.Getenv("LU_BENCH_ROOT")) || filepath.Base(path) != "node_modules" {
		return Stats{}, fmt.Errorf("outside benchmark: %s", path)
	}
	var s Stats
	err := scanctl.DoIO(ctx, func() error {
		switch os.Getenv("LU_BENCH_ENGINE") {
		case "go":
			got, err := measureTree(path)
			if err != nil {
				return err
			}
			s = Stats{Bytes: got.Size, Apparent: got.Apparent, Reclaim: got.Freed, Files: got.Files, Dirs: got.Dirs, Newest: time.Unix(0, got.NewestNS)}
		case "rust":
			p := C.CString(path)
			defer C.free(unsafe.Pointer(p))
			var got C.BenchStats
			if errno := C.rust_measure(p, &got); errno != 0 {
				return fmt.Errorf("rust_measure: %d", errno)
			}
			s = Stats{Bytes: int64(got.size), Apparent: int64(got.apparent), Reclaim: int64(got.freed), Files: int64(got.files), Dirs: int64(got.dirs), Newest: time.Unix(0, int64(got.newest_ns))}
		default:
			return fmt.Errorf("unknown benchmark engine")
		}
		return nil
	})
	if os.Getenv("LU_BENCH_VERIFY") != "" {
		fmt.Fprintln(os.Stderr, "measured", os.Getenv("LU_BENCH_ENGINE"), path)
	}
	scanctl.From(ctx).MarkEntries(s.Files, s.Dirs)
	return s, err
}
