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
    env = dict(PATH=f"{home}:/usr/bin:/bin", HOME=str(home), TERM="xterm",
               LU_NO_UPDATE="1", LU_NO_CACHE="1", DOCKER_TEST=mode)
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
        while time.monotonic() - start < 5:
            if select.select([master], [], [], 0.1)[0]:
                data.extend(os.read(master, 32768))
                first = first or time.monotonic()
            elif child.poll() is not None:
                break
            if not sent and b"Scanning" in data and (home / mode).is_file():
                if mode == "hangup":
                    os.close(master)
                    master = None
                    status = child.wait(timeout=2)
                    assert status == 129, status
                    return
                # A paste during discovery must never reach the picker.
                paste = b"q" * 4000 + b"\x03" if mode == "cancel" else b"q" * 8000
                written = os.write(master, paste)
                assert written == len(paste)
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
        status = child.wait(timeout=2)
        assert status == (130 if mode == "cancel" else 0), data[-300:]
        assert mode == "fast" or sent
        assert termios.tcgetattr(slave) == original
        if mode == "cancel":
            assert sent and not ready and time.monotonic() - start < 2
            return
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
    binaries = [Path(arg).resolve() for arg in sys.argv[1:]]
    if not binaries:
        sys.exit("Usage: bench_picker.py [baseline] candidate")
    with tempfile.TemporaryDirectory() as h:
        home = Path(h)
        project = home / "dev/project"
        (project / "node_modules").mkdir(parents=True)
        (project / "package.json").write_text("{}")
        (project / "node_modules/demo").write_text("hello")
        for args in ([], ["-c", "artifacts"]):
            runs = {b: [] for b in binaries}
            for i in range(13):
                for binary in (binaries if i % 2 else reversed(binaries)):
                    runs[binary].append(measure(binary, home, args))
            for binary, samples in runs.items():
                total, wait = map(statistics.median, zip(*samples))
                print(binary, args, f"startup {total:.2f} ms, first output to dashboard {wait:.2f} ms")

        docker = home / "docker"
        docker.write_text("""#!/bin/sh
if [ "$1" = context ]; then
    echo '["bench","unix:///tmp/bench.sock"]'
    exit 0
fi
: > "$HOME/$DOCKER_TEST"
case "$DOCKER_TEST" in cancel|hangup) exec sleep 4 ;; esac
sleep 0.25
[ "$DOCKER_TEST" = failure ] && exit 1
echo '[{"Type":"Build Cache","Reclaimable":"17.6MB (30%)"}]'
""")
        docker.chmod(0o700)
        for mode in ("slow", "failure", "cancel", "hangup"):
            result = measure(binaries[-1], home, [], mode)
            if result:
                assert result[0] >= 250
            print(mode, "ok")


if __name__ == "__main__":
    main()
