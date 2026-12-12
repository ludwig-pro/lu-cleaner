"""Independent file accounting and end-to-end CLI timings for scan benchmarks."""
import collections
import json
import os
import stat
import subprocess
import tempfile
import time

FLAGS = ["--json", "--min-size", "0", "--scan-mode", "fast"]
CASES = [(12, 8), (12, 128), (12, 1024), (1, 4096)]


def reference(root):
    """Independent lstat oracle, including symlinks, sparse files and hardlinks."""
    paths = [root]
    seen = collections.Counter()
    size = apparent = freed = files = dirs = newest = 0
    while paths:
        path = paths.pop()
        st = path.lstat()
        newest = max(newest, st.st_mtime_ns)
        apparent += st.st_size
        if stat.S_ISDIR(st.st_mode):
            dirs += 1
            paths.extend(path.iterdir())
        else:
            files += 1
        blocks = st.st_blocks * 512
        if stat.S_ISREG(st.st_mode) and st.st_nlink > 1:
            key = st.st_dev, st.st_ino
            seen[key] += 1
            if seen[key] == 1:
                size += blocks
            if seen[key] == st.st_nlink:
                freed += blocks
        else:
            freed += blocks
            size += blocks
    return dict(size=size, apparent=apparent, freed=freed, files=files, dirs=dirs, newest_ns=newest)


def measure(command, env):
    # Use wait4 for per-process CPU and files so full pipes cannot block.
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.perf_counter_ns()
        with subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=err) as proc:
            _, status, usage = os.wait4(proc.pid, 0)
            wall = time.perf_counter_ns() - start
            proc.returncode = os.waitstatus_to_exitcode(status)
        err.seek(0)
        log = err.read().decode()
        if proc.returncode:
            raise RuntimeError(f"{command[0]} exited {proc.returncode}: {log}")
        out.seek(0)
        report = json.load(out)
    return report, log, dict(wall_ms=wall / 1e6, cpu_ms=round((usage.ru_utime + usage.ru_stime) * 1000, 3))
