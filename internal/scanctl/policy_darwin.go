//go:build darwin

package scanctl

import (
	"fmt"
	"syscall"
	"unsafe"

	"golang.org/x/sys/unix"
)

// Public Darwin SDK sys/resource.h; the getter on self reports its internal
// request, independently of an externally imposed background policy.
const prioDarwinProcess = 4
const prioDarwinBG = 0x1000

func background() (func() error, bool, error) {
	noop := func() error { return nil }
	previous, err := unix.Getpriority(prioDarwinProcess, 0)
	if err != nil {
		return noop, false, err
	}
	if previous != 0 {
		return noop, false, nil
	}
	if err := unix.Setpriority(prioDarwinProcess, 0, prioDarwinBG); err != nil {
		return noop, false, err
	}
	restore := func() error { return unix.Setpriority(prioDarwinProcess, 0, 0) }
	current, err := unix.Getpriority(prioDarwinProcess, 0)
	if err != nil {
		return restore, false, err
	}
	if current != 1 {
		return restore, false, fmt.Errorf("cannot verify the process background request")
	}
	return restore, true, nil
}

// Public Darwin SDK sys/resource.h: getiopolicy_np(3) / setiopolicy_np(3) are
// thin wrappers around this system call.
const (
	iopolCmdGet       = 1
	iopolCmdSet       = 2
	iopolScopeProcess = 0
	iopolTypeDataless = 3 // IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES
)

// struct _iopol_param_t
type iopolParam struct{ scope, iotype, policy int32 }

func datalessPolicy() (int, error) {
	p := iopolParam{scope: iopolScopeProcess, iotype: iopolTypeDataless}
	if _, _, errno := syscall.Syscall(unix.SYS_IOPOLICYSYS, iopolCmdGet, uintptr(unsafe.Pointer(&p)), 0); errno != 0 {
		return 0, errno
	}
	return int(p.policy), nil
}

func setDatalessPolicy(policy int) error {
	p := iopolParam{scope: iopolScopeProcess, iotype: iopolTypeDataless, policy: int32(policy)}
	if _, _, errno := syscall.Syscall(unix.SYS_IOPOLICYSYS, iopolCmdSet, uintptr(unsafe.Pointer(&p)), 0); errno != 0 {
		return errno
	}
	return nil
}
