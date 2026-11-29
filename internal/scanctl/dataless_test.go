package scanctl

import (
	"errors"
	"os"
	"os/exec"
	"runtime"
	"strconv"
	"strings"
	"testing"
)

// fakePolicy records the process policy a datalessGate would set.
type fakePolicy struct {
	value  int
	sets   []int
	getErr error
	setErr error
}

func (f *fakePolicy) gate() *datalessGate {
	return &datalessGate{
		get: func() (int, error) { return f.value, f.getErr },
		set: func(v int) error {
			if f.setErr != nil {
				return f.setErr
			}
			f.value = v
			f.sets = append(f.sets, v)
			return nil
		},
	}
}

func TestDatalessGateNestsScansAndCleaning(t *testing.T) {
	f := &fakePolicy{value: 2} // an explicit "on" must come back, not the default
	g := f.gate()
	release := g.allow() // no scan yet: nothing to suspend
	if len(f.sets) != 0 {
		t.Fatalf("policy changed without a scan: %v", f.sets)
	}
	release()

	restore1, err := g.scan()
	if err != nil || f.value != materializeOff {
		t.Fatalf("first scan: policy %d, err %v", f.value, err)
	}
	restore2, err := g.scan()
	if err != nil || len(f.sets) != 1 {
		t.Fatalf("second scan must not set again: %v, err %v", f.sets, err)
	}

	clean1, clean2 := g.allow(), g.allow()
	if f.value != 2 {
		t.Fatalf("cleaning must restore the original policy, got %d", f.value)
	}
	clean1()
	clean1() // idempotent
	if f.value != 2 {
		t.Fatalf("a nested cleaning scope is still open, got %d", f.value)
	}
	clean2()
	if f.value != materializeOff {
		t.Fatalf("scans are still running, got %d", f.value)
	}

	if err := restore1(); err != nil || f.value != materializeOff {
		t.Fatalf("one scan left: policy %d, err %v", f.value, err)
	}
	if err := restore1(); err != nil { // idempotent
		t.Fatal(err)
	}
	if err := restore2(); err != nil || f.value != 2 {
		t.Fatalf("last scan must restore the original policy: %d, err %v", f.value, err)
	}
}

func TestDatalessGateKeepsInheritedPolicy(t *testing.T) {
	f := &fakePolicy{value: materializeOff}
	g := f.gate()
	restore, err := g.scan()
	if err != nil {
		t.Fatal(err)
	}
	release := g.allow()
	release()
	if err := restore(); err != nil {
		t.Fatal(err)
	}
	if len(f.sets) != 0 || f.value != materializeOff {
		t.Fatalf("an inherited policy is not ours to change: sets %v, value %d", f.sets, f.value)
	}
}

func TestDatalessGateReportsFailures(t *testing.T) {
	f := &fakePolicy{setErr: errors.New("denied")}
	g := f.gate()
	restore, err := g.scan()
	if err == nil || !strings.Contains(err.Error(), "denied") {
		t.Fatalf("missing set error: %v", err)
	}
	if err := restore(); err != nil {
		t.Fatalf("nothing was changed, nothing to restore: %v", err)
	}
	f = &fakePolicy{getErr: errors.New("unsupported")}
	if _, err := f.gate().scan(); err == nil {
		t.Fatal("missing get error")
	}
}

// The real system call, in a subprocess: activation turns materialization
// off for both profiles, started commands inherit it, cleaning suspends it
// and the end of the scan restores what was there.
func TestDatalessPolicyLifecycleInSubprocess(t *testing.T) {
	if runtime.GOOS != "darwin" {
		t.Skip("dataless files are a macOS concept")
	}
	switch os.Getenv("LU_DATALESS_POLICY_TEST") {
	case "child":
		v, err := datalessPolicy()
		if err != nil {
			t.Fatal(err)
		}
		os.Stdout.WriteString("policy=" + strconv.Itoa(v) + "\n")
		return
	case "parent":
		before, err := datalessPolicy()
		if err != nil {
			t.Fatal(err)
		}
		if before == materializeOff {
			t.Skip("this environment already disables materialization")
		}
		for _, mode := range []string{"fast", "eco"} {
			l, _, _ := Resolve(mode, "")
			restore, _, err := Activate(l)
			if err != nil {
				t.Fatalf("%s: %v", mode, err)
			}
			if v, _ := datalessPolicy(); v != materializeOff {
				t.Fatalf("%s: policy %d during the scan", mode, v)
			}
			cmd := exec.Command(os.Args[0], "-test.run=^TestDatalessPolicyLifecycleInSubprocess$")
			cmd.Env = append(os.Environ(), "LU_DATALESS_POLICY_TEST=child")
			out, err := cmd.CombinedOutput()
			if err != nil || !strings.Contains(string(out), "policy="+strconv.Itoa(materializeOff)+"\n") {
				t.Fatalf("%s: a started command must inherit the policy: %v %s", mode, err, out)
			}
			release := AllowMaterialization()
			if v, _ := datalessPolicy(); v != before {
				t.Fatalf("%s: policy %d while cleaning, want %d", mode, v, before)
			}
			release()
			if v, _ := datalessPolicy(); v != materializeOff {
				t.Fatalf("%s: policy %d after cleaning", mode, v)
			}
			if err := restore(); err != nil {
				t.Fatalf("%s: %v", mode, err)
			}
			if v, _ := datalessPolicy(); v != before {
				t.Fatalf("%s: policy %d after the scan, want %d", mode, v, before)
			}
		}
		return
	}
	cmd := exec.Command(os.Args[0], "-test.run=^TestDatalessPolicyLifecycleInSubprocess$", "-test.v")
	cmd.Env = append(os.Environ(), "LU_DATALESS_POLICY_TEST=parent")
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("subprocess %v: %s", err, out)
	}
}
