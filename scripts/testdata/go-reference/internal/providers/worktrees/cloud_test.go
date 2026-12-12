package worktrees

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"

	"github.com/ludwig-pro/lu-cleaner/internal/core"
)

// fakeCloud makes the given paths look like cloud-only placeholders (only a
// File Provider can create real ones) and restores the probes afterwards.
func fakeCloud(t *testing.T, trees, files []string) {
	t.Helper()
	oldTree, oldFile := cloudOnlyTree, cloudOnlyFile
	t.Cleanup(func() { cloudOnlyTree, cloudOnlyFile = oldTree, oldFile })
	has := func(list []string, p string) bool {
		for _, x := range list {
			if x == p {
				return true
			}
		}
		return false
	}
	cloudOnlyTree = func(_ context.Context, p string) bool { return has(trees, p) }
	cloudOnlyFile = func(_ context.Context, p string) bool { return has(files, p) }
}

// gitCalls records the git commands a scan runs.
type gitCalls struct {
	fakeRunner
	mu    sync.Mutex
	calls []string
}

func (g *gitCalls) Output(ctx context.Context, dir, name string, args ...string) ([]byte, error) {
	if filepath.Base(name) == "git" {
		g.mu.Lock()
		g.calls = append(g.calls, strings.Join(args, " "))
		g.mu.Unlock()
	}
	return g.fakeRunner.Output(ctx, dir, name, args...)
}

// A checkout evicted to the cloud: git must not be asked for its state (it
// would download every placeholder, or report them all as modified), and the
// item says why the state is unknown.
func TestCloudOnlyWorktreeHasUnknownStateWithoutGitStatus(t *testing.T) {
	gitEnv(t)
	home := newHome(t)
	main := newMain(t, home, "app")
	evicted := addWT(t, main, filepath.Join(home, "Documents", "Codex", "chat", "work", "pr1"), "-b", "pr1")
	local := addWT(t, main, filepath.Join(home, "src", "app-local"), "-b", "local")
	idle(t, evicted, 30*24*time.Hour)
	idle(t, local, 30*24*time.Hour)
	fakeCloud(t, []string{evicted}, nil)

	r := &gitCalls{}
	c := scanWith(t, newEnv(home, r), fixedCwd("/"))

	it := c.byPath(evicted)
	if it == nil {
		t.Fatalf("evicted worktree not listed: %v", keys(c.final))
	}
	if it.Meta["status"] != statusUnknown || it.Risk != core.RiskCaution || !strings.Contains(it.Warn, "not downloaded from the cloud") {
		t.Errorf("evicted worktree: status=%s risk=%s warn=%q", it.Meta["status"], it.Risk, it.Warn)
	}
	if core.Recommend(it, time.Now(), 0) {
		t.Error("a worktree whose state is unknown is never recommended")
	}
	if it.Method != core.MethodWorktree || !it.Selectable {
		t.Errorf("it stays removable through git, which verifies it itself: method=%s selectable=%v", it.Method, it.Selectable)
	}
	if ok := c.byPath(local); ok == nil || ok.Meta["status"] == statusUnknown {
		t.Errorf("the local worktree keeps its real state: %+v", ok)
	}
	for _, call := range r.calls {
		if strings.Contains(call, "-C "+evicted+" ") && (strings.Contains(call, " status ") || strings.Contains(call, "ls-files")) {
			t.Errorf("git read the evicted checkout: %s", call)
		}
	}
	sawLocal := false
	for _, call := range r.calls {
		sawLocal = sawLocal || strings.Contains(call, "-C "+local+" status")
	}
	if !sawLocal {
		t.Errorf("the local worktree must still be inspected: %v", r.calls)
	}
}

// The .git file of an evicted checkout is itself a placeholder a scan cannot
// read: the worktree is still listed, through the registry of its main
// repository, instead of silently disappearing.
func TestWorktreeWithCloudOnlyGitFileIsStillListed(t *testing.T) {
	gitEnv(t)
	home := newHome(t)
	main := newMain(t, home, "app")
	evicted := addWT(t, main, filepath.Join(home, "Documents", "Codex", "chat", "work", "pr2"), "-b", "pr2")
	dotgit := filepath.Join(evicted, ".git")
	if err := os.Chmod(dotgit, 0); err != nil { // reading fails, like EDEADLK on a placeholder
		t.Fatal(err)
	}
	t.Cleanup(func() { os.Chmod(dotgit, 0o644) })
	if os.Geteuid() == 0 {
		t.Skip("root reads the file anyway")
	}
	fakeCloud(t, []string{evicted}, []string{dotgit})

	c := scanWith(t, newEnv(home, &fakeRunner{}), fixedCwd("/"))
	it := c.byPath(evicted)
	if it == nil {
		t.Fatalf("worktree with an unreadable placeholder .git file not listed: %v", keys(c.final))
	}
	if it.Meta["status"] != statusUnknown || !strings.Contains(it.Warn, "not downloaded from the cloud") {
		t.Errorf("status=%s warn=%q", it.Meta["status"], it.Warn)
	}
	if it.Project != main {
		t.Errorf("main repository = %q, want %q", it.Project, main)
	}

	// An unreadable .git file that is NOT a placeholder keeps the old rule:
	// nothing proves this folder is a worktree of that repository.
	fakeCloud(t, nil, nil)
	c = scanWith(t, newEnv(home, &fakeRunner{}), fixedCwd("/"))
	if it := c.byPath(evicted); it != nil {
		t.Errorf("a plain unreadable .git file must not be resolved through the registry: %+v", it)
	}
}

func TestAdminDirOf(t *testing.T) {
	gitEnv(t)
	home := newHome(t)
	main := newMain(t, home, "app")
	a := addWT(t, main, filepath.Join(home, "wt", "a"), "-b", "a")
	b := addWT(t, main, filepath.Join(home, "wt", "b"), "-b", "b")
	ctx := context.Background()
	common := filepath.Join(main, ".git")
	for _, wt := range []string{a, b} {
		got, ok := adminDirOf(ctx, common, wt)
		if !ok || got != adminOf(t, wt) {
			t.Errorf("adminDirOf(%s) = %q, %v; want %q", wt, got, ok, adminOf(t, wt))
		}
	}
	if got, ok := adminDirOf(ctx, common, filepath.Join(home, "wt", "missing")); ok {
		t.Errorf("unknown checkout resolved to %q", got)
	}
	if _, ok := adminDirOf(ctx, filepath.Join(home, "nowhere", ".git"), a); ok {
		t.Error("missing registry")
	}
}

func TestErrTextNamesCloudOnlyFiles(t *testing.T) {
	err := &os.PathError{Op: "open", Path: "/x/.git", Err: syscall.EDEADLK}
	if got := errText(err); got != "not downloaded from the cloud" {
		t.Errorf("errText(EDEADLK) = %q", got)
	}
}
