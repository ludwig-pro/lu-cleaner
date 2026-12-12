// Go control for walk.rs. Both use a stack per project and eight workers
// across projects. Neither is the production fsx.Size implementation.
package main

import (
	"fmt"
	"io"
	"os"
	"path/filepath"

	"golang.org/x/sys/unix"
)

type result struct {
	Size     int64 `json:"size"`
	Apparent int64 `json:"apparent"`
	Freed    int64 `json:"freed"`
	Files    int64 `json:"files"`
	Dirs     int64 `json:"dirs"`
	NewestNS int64 `json:"newest_ns"`
}

func measureTree(root string) (result, error) {
	var first unix.Stat_t
	if err := unix.Lstat(root, &first); err != nil {
		return result{}, err
	}
	if first.Mode&unix.S_IFMT != unix.S_IFDIR {
		return result{}, fmt.Errorf("expected a directory")
	}
	dev := first.Dev
	var s result
	links := make(map[[2]uint64]uint64)
	account := func(st *unix.Stat_t) {
		bytes := st.Blocks * 512
		s.Apparent += st.Size
		s.NewestNS = max(s.NewestNS, st.Mtim.Nano())
		if st.Mode&unix.S_IFMT == unix.S_IFDIR {
			s.Dirs++
		} else {
			s.Files++
		}
		if st.Mode&unix.S_IFMT == unix.S_IFREG && st.Nlink > 1 {
			key := [2]uint64{uint64(st.Dev), st.Ino}
			links[key]++
			if links[key] == 1 {
				s.Size += bytes
			}
			if links[key] == uint64(st.Nlink) {
				s.Freed += bytes
			}
		} else {
			s.Size += bytes
			s.Freed += bytes
		}
	}
	account(&first)
	stack := []string{root}
	for len(stack) > 0 {
		dir := stack[len(stack)-1]
		stack = stack[:len(stack)-1]
		f, err := os.Open(dir)
		if err != nil {
			return result{}, err
		}
		fd := int(f.Fd())
		for {
			entries, readErr := f.Readdirnames(256)
			for _, name := range entries {
				var st unix.Stat_t
				if err := unix.Fstatat(fd, name, &st, unix.AT_SYMLINK_NOFOLLOW); err != nil {
					f.Close()
					return result{}, err
				}
				if st.Mode&unix.S_IFMT == unix.S_IFDIR {
					if st.Dev != dev {
						continue
					}
					stack = append(stack, filepath.Join(dir, name))
				}
				account(&st)
			}
			if readErr != nil {
				f.Close()
				if readErr != io.EOF {
					return result{}, readErr
				}
				break
			}
		}
	}
	return s, nil
}
