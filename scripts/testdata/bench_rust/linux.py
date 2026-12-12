"""Compile only the benchmark copy on Linux. No macOS emulation or cleaner."""
from pathlib import Path


def adapt(internal):
    if (internal.resolve() == Path(__file__).resolve().parents[1] / "go-reference/internal"
            or not ((internal / "fsx/bench_bridge.go").exists() or (internal.parent / ".benchmark-copy").exists())):
        raise RuntimeError("expected isolated fixture-only CLI copy")

    def change(file, *changes):
        path = internal / file
        text = path.read_text()
        for old, new in changes:
            if isinstance(old, tuple):
                start, stop = old
                i = text.index(start)
                text = text[:i] + new + text[text.index(stop, i):]
            else:
                if old not in text:
                    raise RuntimeError(f"review Linux benchmark shim for {file}: {old}")
                text = text.replace(old, new)
        path.write_text(text)

    # Keep the actual fallback walk, with the Linux stat device field width.
    change("fsx/size.go", ("st.Dev", "int32(st.Dev)"),
           (("// sharesData reports", "// ErrNotExist"), ""),
           (("if st.Mode&unix.S_IFMT == unix.S_IFREG && useBulk", "w.account(&st, sh)"), ""),
           (("// walkBulk lists", "// recurse walks"), ""),
           (("if useBulk && w.walkBulk", "f, err := openDir"), ""))
    change("fsx/dataless.go", ('"syscall"', ''),
           (("func isDataless(", "// Dataless reports"), '''
func isDataless(*unix.Stat_t) bool { return false }
func IsDataless(os.FileInfo) bool { return false }
'''))
    change("fsx/store.go", ('"unsafe"', ''), ("dev: hst.Dev", "dev: int32(hst.Dev)"),
           ("dev: st.Dev", "dev: int32(st.Dev)"),
           (("var fs unix.Statfs_t", "\n}"), "return false"),
           ('unix.Sysctl("kern.bootsessionuuid")', '"", unix.ENOSYS'),
           (("var buf [unix.PathMax]byte", "\n}"), 'return "", false'))
    change("fsx/store_narrow.go", ("Dev: st.Dev", "Dev: int32(st.Dev)"))
    (internal / "fsx/writers_linux.go").write_text('''package fsx
import "context"
func openForWriting(context.Context) ([]string, bool, error) { return nil, false, nil }
''')
    (internal / "sysx/proc_linux.go").write_text('''package sysx
import "context"
func nativeCwds(context.Context) ([]procPath, bool, error) { return nil, false, nil }
func nativeExecs(context.Context) ([]procPath, bool, error) { return nil, false, nil }
type ProcessCwd struct { PID int; Command, Dir string }
func ProcessCwds(context.Context) ([]ProcessCwd, bool, error) { return nil, false, nil }
''')
    # Other providers and deletion are outside this command. Fail closed.
    change("clean/clean.go", (("n, err := unix.Getfsstat", "\n}"), "return nil, unix.ENOSYS"))
    change("clean/remove.go", ('"runtime"', ''), ('"unsafe"', ''), ('"syscall"', ''), ('"sync"', ''),
           (("// blockingFlags", "// orphanedCommits"), '''
func RemoveAll(string) error { return unix.ENOSYS }
func MoveToTrash(string, string) (string, error) { return "", unix.ENOSYS }
'''), (("// pathMax sizes", "// toolMarkers"), 'func onDiskPath(string) string { return "" }\n'))
    change("providers/android/provider.go", ('unix.SysctlUint32("hw.optional.arm64")', "uint32(0), error(unix.ENOSYS)"))
    change("providers/jsdev/provider.go", ('unix.SysctlTimeval("kern.boottime")', "(*unix.Timeval)(nil), error(unix.ENOSYS)"))
    change("providers/system/macos.go", ('unix.SysctlRaw("vm.swapusage")', "[]byte(nil), error(unix.ENOSYS)"))
    change("providers/system/trash.go", ("st.Ctimespec", "st.Ctim"))
