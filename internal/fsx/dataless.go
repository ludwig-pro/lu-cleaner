package fsx

import (
	"context"
	"errors"
	"os"
	"syscall"

	"github.com/ludwig-pro/lu-cleaner/internal/scanctl"
	"golang.org/x/sys/unix"
)

// Cloud-only ("dataless") files and folders: iCloud Drive (Desktop &
// Documents, ~/Library/Mobile Documents) and the other File Providers
// (Dropbox, Google Drive, OneDrive under ~/Library/CloudStorage) evict the
// content of what was not used for a while and keep a placeholder carrying
// SF_DATALESS. Reading a placeholder, or listing a dataless folder, makes
// the system download it: a scan never does (scanctl keeps materialization
// off while scanning, such reads fail with EDEADLK), so sizes count what a
// placeholder really holds on this disk (nothing) and a dataless folder is
// not entered.

// ErrCloudOnly is what reading a cloud-only placeholder comes down to while
// scanning (see IsCloudOnlyError).
var ErrCloudOnly = errors.New("not downloaded from the cloud (only a placeholder is on this disk)")

// IsCloudOnlyError reports the error the kernel returns for a read that
// would have to download a dataless file or folder while scanning (EDEADLK,
// "resource deadlock avoided"): the content is not on this disk.
func IsCloudOnlyError(err error) bool { return errors.Is(err, unix.EDEADLK) }

func isDataless(st *unix.Stat_t) bool { return st.Flags&unix.SF_DATALESS != 0 }

// IsDataless reports whether fi (from Lstat or a directory read) describes a
// cloud-only placeholder.
func IsDataless(fi os.FileInfo) bool {
	if fi == nil {
		return false
	}
	st, ok := fi.Sys().(*syscall.Stat_t)
	return ok && st.Flags&unix.SF_DATALESS != 0
}

// Dataless reports whether path itself (not following a final symlink) is a
// cloud-only placeholder. A path that cannot be inspected is not.
func Dataless(ctx context.Context, path string) bool {
	var st unix.Stat_t
	if scanctl.DoIO(ctx, func() error { return unix.Lstat(path, &st) }) != nil {
		return false
	}
	return isDataless(&st)
}

// HasDataless reports whether dir is a cloud-only folder or directly holds
// cloud-only entries: a checkout evicted to the cloud, whose files tools
// like git cannot compare without downloading them. Only the first level is
// looked at (an evicted tree shows there); deeper placeholders still fail
// fast while scanning, they are just not announced by this probe.
func HasDataless(ctx context.Context, dir string) bool {
	if Dataless(ctx, dir) {
		return true
	}
	entries, err := ReadDir(ctx, dir)
	if err != nil {
		return false
	}
	found := false
	for first := 0; first < len(entries) && !found; first += scanBatch {
		if scanctl.DoIO(ctx, func() error {
			for _, e := range entries[first:min(first+scanBatch, len(entries))] {
				if err := ctx.Err(); err != nil {
					return err
				}
				if fi, err := e.Info(); err == nil && IsDataless(fi) {
					found = true
					return nil
				}
			}
			return nil
		}) != nil {
			return false
		}
	}
	return found
}
