//go:build darwin

package sysx

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"

	"github.com/ludwig-pro/lu-cleaner/internal/scanctl"
	"golang.org/x/sys/unix"
)

// The kernel answers for this very process: its pid, its name and the
// directory it works in, like `lsof -d cwd` would.
func TestProcessCwdsListsThisProcess(t *testing.T) {
	wd, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	wd, _ = filepath.EvalSymlinks(wd)
	list, ok, err := ProcessCwds(context.Background())
	if err != nil || !ok {
		t.Skipf("the process table cannot be read here: ok=%v err=%v", ok, err)
	}
	for _, p := range list {
		if p.PID != os.Getpid() {
			continue
		}
		dir, _ := filepath.EvalSymlinks(p.Dir)
		if dir != wd || p.Command == "" {
			t.Fatalf("this process: %+v, want directory %s and a command name", p, wd)
		}
		return
	}
	t.Fatalf("this process (pid %d) is missing from %d entries", os.Getpid(), len(list))
}

func TestProcessCwdsNamesAndSkipsUninspectable(t *testing.T) {
	oldTable, oldInfo := readPidTable, callProcInfo
	t.Cleanup(func() { readPidTable, callProcInfo = oldTable, oldInfo })
	readPidTable = func() ([]unix.KinfoProc, error) {
		procs := make([]unix.KinfoProc, 4)
		for i, name := range []string{"node", "launchd", "Code Helper (Ren", ""} {
			procs[i].Proc.P_pid = int32(i + 1)
			copy(procs[i].Proc.P_comm[:], name)
		}
		procs[3].Proc.P_pid = 0 // the kernel task
		return procs, nil
	}
	callProcInfo = func(pid int, flavor int, _ uint64, buf []byte) (int, bool) {
		if pid == 2 {
			return 0, false // another user's process: not allowed
		}
		clear(buf)
		switch flavor {
		case procPidVnodePathInfo:
			copy(buf[vnodeInfoSize:], "/Users/u/app-"+string(rune('0'+pid)))
			return procVnodePathInfoSize, true
		case procPidTBSDInfo:
			if pid == 3 { // registered a name longer than the 16 bytes of p_comm
				copy(buf[bsdInfoCommOff:], "Code Helper (Ren")
				copy(buf[bsdInfoNameOff:], "Code Helper (Renderer)")
			} else {
				copy(buf[bsdInfoCommOff:], "node")
			}
			return procBSDInfoSize, true
		}
		t.Errorf("unexpected flavor %d", flavor)
		return 0, false
	}
	list, ok, err := ProcessCwds(context.Background())
	if err != nil || !ok {
		t.Fatalf("ok=%v err=%v", ok, err)
	}
	want := []ProcessCwd{{1, "node", "/Users/u/app-1"}, {3, "Code Helper (Renderer)", "/Users/u/app-3"}}
	if len(list) != len(want) {
		t.Fatalf("got %+v, want %+v", list, want)
	}
	for i := range want {
		if list[i] != want[i] {
			t.Errorf("entry %d = %+v, want %+v", i, list[i], want[i])
		}
	}
}

func TestProcessCwdsUnavailableOrCancelled(t *testing.T) {
	oldTable, oldInfo := readPidTable, callProcInfo
	t.Cleanup(func() { readPidTable, callProcInfo = oldTable, oldInfo })
	readPidTable = func() ([]unix.KinfoProc, error) { return nil, errors.New("sysctl denied") }
	if list, ok, err := ProcessCwds(context.Background()); ok || err != nil || list != nil {
		t.Fatalf("unreadable table: list=%v ok=%v err=%v, want the caller to fall back", list, ok, err)
	}

	fakePidTable(t, 3)
	c := scanctl.New(scanctl.Limits{IO: 1, Commands: 1, BatchSize: 256})
	defer c.Close()
	ctx, cancel := context.WithCancel(scanctl.With(context.Background(), c))
	defer cancel()
	callProcInfo = func(_ int, flavor int, _ uint64, buf []byte) (int, bool) {
		if c.Snapshot().IOActive != 1 {
			t.Error("process metadata read outside the I/O quota")
		}
		if flavor != procPidVnodePathInfo {
			return 0, false
		}
		copy(buf[vnodeInfoSize:], "/partial\x00")
		cancel()
		return procVnodePathInfoSize, true
	}
	list, ok, err := ProcessCwds(ctx)
	if len(list) != 0 || ok || !errors.Is(err, context.Canceled) {
		t.Fatalf("a cancelled listing is not a complete one: list=%v ok=%v err=%v", list, ok, err)
	}
}
