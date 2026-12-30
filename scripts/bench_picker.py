#!/usr/bin/env python3
"""Compare picker startup with real terminal input and an isolated HOME."""
import fcntl
import os
from pathlib import Path
import pty
import select
import statistics
import struct
import subprocess
import sys
import tempfile
import termios
import time


def measure(binary, home, args, mode="fast"):
    # Override any compiled-in diagnostics destination so a fresh HOME
    # reaches the picker without an unrelated first-run consent prompt.
    env = dict(PATH=f"{home}:/usr/bin:/bin", HOME=str(home), TERM="xterm",
               LU_NO_UPDATE="1", LU_NO_CACHE="1", LU_DIAGNOSTICS_DSN="", DOCKER_TEST=mode)
    master, slave = pty.openpty()
    child = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 42, 180, 0, 0))
        original = termios.tcgetattr(slave)
        start = time.monotonic()
        child = subprocess.Popen([binary, "--min-size", "0", "--no-color", *args],
                                 stdin=slave, stdout=slave, stderr=slave, cwd=home,
                                 env=env, start_new_session=True)
        data = bytearray()
        first = ready = None
        sent = False
        pending = b""
        # Watchdog only. Drive each transition from a PTY or stub event.
        while time.monotonic() - start < 30:
            readable, writable, _ = select.select([master], [master] if pending else [], [], 0.1)
            if writable:
                # PTY buffer capacity varies across operating systems.
                pending = pending[os.write(master, pending[:256]):]
                if not pending and mode != "cancel":
                    (home / (mode + ".resume")).touch()
            if readable:
                data.extend(os.read(master, 32768))
                first = first or time.monotonic()
            elif child.poll() is not None:
                break
            if mode == "review":
                if not sent and b"ON DISK" in data:
                    os.write(master, b" dyes")  # Select, review, type yes without Enter.
                    sent = True
                # Wait until the last frame drains and the picker is polling.
                if not readable and "yes▏".encode() in data:
                    os.close(master)
                    master = None
                    status = child.wait(timeout=5)
                    assert status == 129, status
                    return
                continue
            if not sent and b"Scanning" in data and (home / mode).is_file():
                if mode == "hangup":
                    os.close(master)
                    master = None
                    status = child.wait(timeout=30)
                    assert status == 129, status
                    return
                # A paste during discovery must never reach the picker.
                pending = b"q" * 4000 + b"\x03" if mode == "cancel" else b"q" * 8000
                sent = True
            if ready is None and b"CATEGORY" in data:
                ready = time.monotonic()
                # Exercise a key after handoff before quitting.
                os.write(master, b"?")
            if b"Quit without cleaning" in data:
                os.write(master, b"q")
                break
            if mode == "cancel" and child.poll() is not None:
                break
        else:
            raise TimeoutError(f"{mode} never completed: {data[-300:]!r}")
        status = child.wait(timeout=30)
        assert status == (130 if mode == "cancel" else 0), data[-300:]
        assert mode == "fast" or sent
        if mode == "cancel":
            assert sent and not pending and not ready
        # Darwin can set PENDIN on normal exit as well as Ctrl-C. Exercise
        # the next line without flushing input or masking any terminal flags.
        restored = termios.tcgetattr(slave)
        if restored != original:
            print(f"{mode} after exit {status}: lflag delta {original[3] ^ restored[3]:#x}")
        context = f"{mode} {child.args!r} exited {status}, attrs {restored!r}"
        os.write(master, b"fresh")
        assert not select.select([slave], [], [], 0)[0], f"early input: {context}"
        os.write(master, b"\n")
        assert select.select([slave], [], [], 10)[0], f"no canonical line: {context}"
        line = os.read(slave, 8192)
        assert line == b"fresh\n", f"unexpected input {line!r}: {context}"
        restored = termios.tcgetattr(slave)
        assert restored == original, (
            f"{mode} {child.args!r} exited {status}, expected {original!r}, got {restored!r}"
        )
        if mode == "cancel":
            return
        if mode != "fast":
            assert (home / (mode + ".finished")).is_file(), "Docker stub did not resume"
        assert ready and b"Quit without cleaning" in data, data[-300:]
        return (ready - start) * 1000, (ready - first) * 1000
    finally:
        if child is not None and child.poll() is None:
            child.kill()
            child.wait()
        if master is not None:
            os.close(master)
        os.close(slave)


def main():
    check_only = sys.argv[1:2] == ["--check"]
    paths = sys.argv[2:] if check_only else sys.argv[1:]
    binaries = [Path(arg).resolve() for arg in paths]
    if not binaries:
        sys.exit("Usage: bench_picker.py [--check | baseline] candidate")
    with tempfile.TemporaryDirectory() as h:
        home = Path(h).resolve()
        project = home / "dev/project"
        (project / "node_modules").mkdir(parents=True)
        (project / "package.json").write_text("{}")
        (project / "node_modules/demo").write_text("hello")
        cases = [] if check_only else [[], ["-c", "artifacts"]]
        for args in cases:
            runs = {b: [] for b in binaries}
            for i in range(13):
                for binary in (binaries if i % 2 else reversed(binaries)):
                    runs[binary].append(measure(binary, home, args))
            for binary, samples in runs.items():
                total, wait = map(statistics.median, zip(*samples))
                print(binary, args, f"startup {total:.2f} ms, first output to dashboard {wait:.2f} ms")

        measure(binaries[-1], home, ["clean", "--dry-run", "-c", "artifacts"], "review")

        docker = home / "docker"
        docker.write_text("""#!/bin/sh
if [ "$1" = context ]; then
    echo '["bench","unix:///tmp/bench.sock"]'
    exit 0
fi
: > "$HOME/$DOCKER_TEST"
while [ ! -f "$HOME/$DOCKER_TEST.resume" ]; do
    [ -d "$HOME" ] || exit 1
    sleep 0.05
done
: > "$HOME/$DOCKER_TEST.finished"
[ "$DOCKER_TEST" = failure ] && exit 1
echo '[{"Type":"Build Cache","Reclaimable":"17.6MB (30%)"}]'
""")
        docker.chmod(0o700)
        for mode in ("slow", "failure", "cancel", "hangup"):
            measure(binaries[-1], home, ["-c", "containers,artifacts"], mode)
            print(mode, "ok")


if __name__ == "__main__":
    main()
