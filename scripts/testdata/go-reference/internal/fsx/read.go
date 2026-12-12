package fsx

import (
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/ludwig-pro/lu-cleaner/internal/scanctl"
)

const scanBatch = 256

// ReadDir preserves os.ReadDir's sorted, complete name set while admitting
// only bounded reads. The permit is never held while a caller classifies
// entries, recurses or computes sizes.
func ReadDir(ctx context.Context, path string) ([]os.DirEntry, error) {
	entries, err := readBatches(ctx, path, (*os.File).ReadDir)
	if err != nil {
		return nil, err
	}
	slices.SortFunc(entries, func(a, b os.DirEntry) int { return strings.Compare(a.Name(), b.Name()) })
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	return entries, nil
}

// ReadNames needs no file type or stat information. Readdirnames also avoids
// allocating a DirEntry for each name when listing large caches.
func ReadNames(ctx context.Context, path string) ([]string, error) {
	names, err := readBatches(ctx, path, (*os.File).Readdirnames)
	if err != nil {
		return nil, err
	}
	slices.Sort(names)
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if names == nil {
		return []string{}, nil
	}
	return names, nil
}

func readBatches[T any](ctx context.Context, path string, read func(*os.File, int) ([]T, error)) ([]T, error) {
	f, err := openDir(ctx, path)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	var entries []T
	for {
		var batch []T
		err := scanctl.DoIO(ctx, func() error {
			var err error
			batch, err = read(f, scanBatch)
			return err
		})
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		if entries == nil && len(batch) > 0 {
			entries = batch
		} else {
			entries = append(entries, batch...)
		}
		if errors.Is(err, io.EOF) {
			return entries, nil
		}
		if err != nil {
			return nil, err
		}
	}
}

func openDir(ctx context.Context, path string) (f *os.File, err error) {
	if AppDataProtected(path) {
		return nil, &os.PathError{Op: "open", Path: path, Err: ErrNeedsFullDiskAccess}
	}
	err = scanctl.DoIO(ctx, func() error { f, err = os.Open(path); return err })
	return f, err
}

// Lstat is an admitted metadata probe; symlinks are never followed.
func Lstat(ctx context.Context, path string) (info os.FileInfo, err error) {
	err = scanctl.DoIO(ctx, func() error { info, err = os.Lstat(path); return err })
	return info, err
}

// ReadFile preserves the complete-file result without admitting an unbounded
// read. Parsing occurs after all permits have been released. As with os.ReadFile
// the final allocation depends on the file size; this is not a format size cap.
func ReadFile(ctx context.Context, path string) ([]byte, error) {
	f, err := openDir(ctx, path) // os.Open also accepts regular files
	if err != nil {
		return nil, err
	}
	defer f.Close()
	buf := make([]byte, 64<<10)
	var out []byte
	for {
		var n int
		err := scanctl.DoIO(ctx, func() error {
			var err error
			n, err = f.Read(buf)
			return err
		})
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		out = append(out, buf[:n]...)
		if errors.Is(err, io.EOF) {
			return out, nil
		}
		if err != nil {
			return out, err
		}
	}
}

// Glob matches filepath.Glob's sorted results and ignored filesystem errors,
// with bounded, cancellable discovery rather than its internal ReadDir(-1).
func Glob(ctx context.Context, pattern string) ([]string, error) {
	return globDepth(ctx, pattern, 0)
}

func globDepth(ctx context.Context, pattern string, depth int) ([]string, error) {
	if depth > 10000 {
		return nil, filepath.ErrBadPattern
	}
	if _, err := filepath.Match(pattern, ""); err != nil {
		return nil, err
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if !strings.ContainsAny(pattern, "*?[\\") {
		if _, err := Lstat(ctx, pattern); err == nil {
			return []string{pattern}, nil
		}
		return nil, ctx.Err()
	}
	dir, file := filepath.Split(pattern)
	if dir == "" {
		dir = "."
	} else {
		// As in filepath.cleanGlobPath, only remove the final separator.
		// Cleaning would erase unresolved wildcard/.. components.
		if dir != string(filepath.Separator) {
			dir = dir[:len(dir)-1]
		}
	}
	var dirs []string
	if strings.ContainsAny(dir, "*?[\\") {
		var err error
		if dir == pattern {
			return nil, filepath.ErrBadPattern
		}
		dirs, err = globDepth(ctx, dir, depth+1)
		if err != nil {
			return nil, err
		}
	} else {
		dirs = []string{dir}
	}
	var matches []string
	for _, d := range dirs {
		// Only the matching paths need sorting, once at the end.
		names, err := readBatches(ctx, d, (*os.File).Readdirnames)
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		if err != nil {
			continue
		}
		for _, name := range names {
			if err := ctx.Err(); err != nil {
				return nil, err
			}
			if ok, _ := filepath.Match(file, name); ok {
				matches = append(matches, filepath.Join(d, name))
			}
		}
	}
	slices.Sort(matches)
	return matches, nil
}
