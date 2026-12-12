package worktrees

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/ludwig-pro/lu-cleaner/internal/sysx"
)

// The fixtures of this package describe the running processes through a fake
// lsof: the real process table of the machine running the tests is never
// used unless a test asks for it.
func TestMain(m *testing.M) {
	processCwds = func(context.Context) ([]sysx.ProcessCwd, bool, error) { return nil, false, nil }
	os.Exit(m.Run())
}

func fakeProcessCwds(t *testing.T, fn func(context.Context) ([]sysx.ProcessCwd, bool, error)) {
	t.Helper()
	old := processCwds
	processCwds = fn
	t.Cleanup(func() { processCwds = old })
}

// The current directories come from the kernel: no lsof is started (on a
// busy machine it ran into its timeout and nothing was reported in use).
func TestInUseFromTheKernelWithoutLsof(t *testing.T) {
	gitEnv(t)
	home := newHome(t)
	main := newMain(t, home, "app")
	busy := addWT(t, main, filepath.Join(home, "src", "app-busy"), "-b", "busy")
	free := addWT(t, main, filepath.Join(home, "src", "app-free"), "-b", "free")
	idle(t, busy, 10*24*time.Hour)
	idle(t, free, 10*24*time.Hour)
	fakeProcessCwds(t, func(context.Context) ([]sysx.ProcessCwd, bool, error) {
		return []sysx.ProcessCwd{
			{PID: 4242, Command: "node", Dir: filepath.Join(busy, "src")},
			{PID: os.Getpid(), Command: "lu-cleaner", Dir: free}, // this scan itself never counts
			{PID: 1, Command: "launchd", Dir: "/"},
		}, true, nil
	})
	r := &gitCalls{fakeRunner: fakeRunner{lsof: fmt.Sprintf("p9\ncruby\nfcwd\nn%s\n", free)}}
	c := scanWith(t, newEnv(home, r), fixedCwd("/"))

	if it := c.byPath(busy); it == nil || it.Meta["in_use"] != "node" || !strings.Contains(it.Warn, "in use by node") {
		t.Errorf("busy worktree: %+v", it)
	}
	if it := c.byPath(free); it == nil || it.Meta["in_use"] != "" {
		t.Errorf("free worktree: lsof must not be consulted when the kernel answered: %+v", it)
	}
}

// A cancelled inspection reports nothing rather than a partial list, and
// does not fall back to lsof.
func TestInUseCancelledInspection(t *testing.T) {
	ts := newToolState()
	fakeProcessCwds(t, func(context.Context) ([]sysx.ProcessCwd, bool, error) {
		return []sysx.ProcessCwd{{PID: 7, Command: "node", Dir: "/partial"}}, false, context.Canceled
	})
	r := &fakeRunner{lsof: "p9\ncruby\nfcwd\nn/from/lsof\n"}
	ts.loadProcs(context.Background(), newEnv(t.TempDir(), r), "")
	if len(ts.procs) != 0 {
		t.Errorf("procs = %+v", ts.procs)
	}
}
