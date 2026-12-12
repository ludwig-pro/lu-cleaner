package scanctl

import (
	"fmt"
	"sync"
)

// A scan never downloads cloud-only files. Files and folders evicted by
// iCloud Drive (Desktop & Documents) or another File Provider stay on disk as
// "dataless" placeholders: reading one, or listing a dataless folder, makes
// the system fetch it. That blocks on the network and fills the very disk a
// cleaner is asked to free; a `git status` in an evicted checkout downloads
// every file it has to compare and runs into its timeout.
//
// While a scan activation is alive the process asks the kernel not to
// materialize dataless files (IOPOL_MATERIALIZE_DATALESS_FILES_OFF): such
// reads fail at once with EDEADLK, here and in the commands the scan starts
// (new processes inherit the policy). Placeholders are then measured for
// what they hold on this disk, and their state is reported as unknown.
//
// Cleaning suspends the policy (AllowMaterialization): removing a dataless
// folder, or letting git verify a worktree before removing it, legitimately
// needs the system to fetch what is deleted or checked. A policy inherited
// from the parent process is never changed.

// Values of IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES (sys/resource.h).
const (
	materializeDefault = 0
	materializeOff     = 1
)

var materialization = &datalessGate{get: datalessPolicy, set: setDatalessPolicy}

type datalessGate struct {
	mu       sync.Mutex
	get      func() (int, error)
	set      func(int) error
	scans    int // live scan activations
	allows   int // live AllowMaterialization scopes
	original int // policy found before this gate changed it
	off      bool
}

// apply brings the process policy in line with the counters. g.mu is held.
func (g *datalessGate) apply() error {
	want := g.scans > 0 && g.allows == 0
	switch {
	case want && !g.off:
		previous, err := g.get()
		if err != nil {
			return fmt.Errorf("cannot read the cloud download policy: %w", err)
		}
		if previous == materializeOff {
			return nil // inherited: already what a scan needs, and not ours to restore
		}
		if err := g.set(materializeOff); err != nil {
			return fmt.Errorf("cannot keep cloud-only files from downloading: %w", err)
		}
		g.original, g.off = previous, true
	case !want && g.off:
		if err := g.set(g.original); err != nil {
			return fmt.Errorf("cannot restore the cloud download policy: %w", err)
		}
		g.off = false
	}
	return nil
}

// scan keeps materialization off until the returned function is called.
func (g *datalessGate) scan() (func() error, error) {
	g.mu.Lock()
	g.scans++
	err := g.apply()
	g.mu.Unlock()
	var once sync.Once
	var restoreErr error
	return func() error {
		once.Do(func() {
			g.mu.Lock()
			g.scans--
			restoreErr = g.apply()
			g.mu.Unlock()
		})
		return restoreErr
	}, err
}

// allow lets cloud-only files download until the returned function is called.
func (g *datalessGate) allow() func() {
	g.mu.Lock()
	g.allows++
	_ = g.apply()
	g.mu.Unlock()
	var once sync.Once
	return func() {
		once.Do(func() {
			g.mu.Lock()
			g.allows--
			_ = g.apply()
			g.mu.Unlock()
		})
	}
}

// AllowMaterialization suspends the scan's "never download cloud-only files"
// policy until the returned function is called. Cleaning uses it: what is
// removed or verified may have to be fetched first. Scopes nest; without an
// active scan it changes nothing.
func AllowMaterialization() func() { return materialization.allow() }
