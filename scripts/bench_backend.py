#!/usr/bin/env python3
"""Compare two Rust release binaries on the same isolated developer home."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import shutil
from statistics import median
import subprocess
import tempfile
import time

from bench_common import measure


# All commands produce JSON. Explicit roots keep deep scans inside the fixture.
CASES = {
    "default": ["scan"],
    "all": ["scan", "--min-size", "0"],
    "monorepo": ["artifacts", "~/dev/app", "--min-size", "0"],
    "multi-root": ["artifacts", *(f"~/dev/app/lib-{i:03}" for i in range(64)), "--min-size", "0"],
    "worktrees": ["worktrees", "--min-size", "0"],
    "skew": ["artifacts", "~/dev/standalone", "--min-size", "0"],
    "flat": ["artifacts", "~/flat", "--min-size", "0"],
    "sessions": ["scan", "-c", "ai", "--min-size", "0"],
    "duplicates": ["scan", "--deep", "--root", "~/Downloads", "-c", "system", "--min-size", "1MB"],
    "dry-run": ["clean", "--yes", "--dry-run", "-k", "downloads-archives", "--risk", "caution"],
}


def fixture(base, cases=CASES):
    home = base / "home"
    home.mkdir()
    if any((p / ".git").exists() for p in home.parents):
        raise ValueError("Set TMPDIR outside any Git checkout")
    # Keep host Docker, Xcode, user configuration and caches out of the run.
    git_path = shutil.which("git")
    if not git_path:
        raise ValueError("Git is required to build the fixture")
    (base / "git").symlink_to(Path(git_path).absolute())
    (home / "tmp").mkdir()
    env = dict(PATH=str(base), HOME=str(home), TMPDIR=str(home / "tmp"), LC_ALL="C", LU_NO_CACHE="1",
               LU_NO_UPDATE="1", LU_CLEANER_CONFIG=str(home / "config.toml"))

    def write(path, content=b"example"):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)

    repo = home / "dev/app"

    def git(*args):
        subprocess.run(["git", "-c", "user.name=Benchmark", "-c", "user.email=bench@example.invalid",
                        "-c", "gc.auto=0", "-C", repo, *args], env=env, check=True)

    write(repo / ".gitignore", b"node_modules/\ndist/\n.next/\n.turbo/\n")
    git("init", "-q", "-b", "main")
    for i in range(64):
        package = repo / f"lib-{i:03}"
        write(package / "package.json", b"{}")
        write(package / "src/index.js")
        for directory in ["node_modules", "dist", ".next", ".turbo"]:
            for n in range(8):
                write(package / directory / f"file{n}.js")
    git("add", ".")
    git("commit", "-qm", "Fixture")
    for i in range(12):
        linked = home / ".codex/worktrees" / f"w{i:02}"
        git("worktree", "add", "-qb", f"side-{i}", linked)
        write(linked / "lib-000/node_modules/pkg/data")
        if i % 4 == 0:
            write(linked / "lib-000/src/index.js", b"local edits")

    for i in range(24):
        project = home / "dev/standalone" / f"r{i:02}"
        write(project / "package.json", b"{}")
        for j in range(4096 if i == 12 else 4):
            package = project / "node_modules" / f"pkg{j:04}"
            package.mkdir(parents=True)
            for k in range(16):
                (package / f"file{k}.js").write_bytes(b"example")

    stale = time.time() - 30.5 * 86400
    for i in range(2500):
        session = home / f".codex/sessions/2025/03/{i%28+1:02}/session-{i}.jsonl"
        write(session, b"x" * (1 << 20) if i % 100 == 0 else b"{}")
        os.utime(session, (stale, stale))
    for i in range(200):
        project = home / f".claude/projects/project-{i}"
        write(project / "memory/README.md")
        for n in range(3):
            session = project / f"session-{n}.jsonl"
            write(session, b"{}")
            os.utime(session, (stale, stale))
    for i in range(48):
        write(home / "Downloads" / f"copy-{i:02}.bin", bytes([i % 4]) * (4 << 20))
    for i in range(512):
        write(home / "Downloads" / f"archive-{i:03}.zip")
    if "flat" in cases:
        write(home / "flat/package.json", b"{}")
        directory = home / "flat/node_modules"
        directory.mkdir()
        for i in range(60000):
            (directory / f"file-{i:05}").write_bytes(b"x")
    return env


def checked(case, report):
    # Versions can differ across releases. Compare the actual scan results.
    if case != "dry-run" and not report.pop("version", None):
        raise ValueError(f"{case} omitted its version")
    for field in ("generated_at", "disk", "timing_ms", "took_ms", "disk_before", "disk_after", "took"):
        report.pop(field, None)
    if report.get("errors"):
        raise ValueError(f"{case} reported scan errors")
    if case == "dry-run":
        if not report["dry_run"] or len(report["results"]) != 512:
            raise ValueError("Incomplete simulation")
        for row in report["results"]:
            row.pop("took")
            if row["status"] != "dry-run":
                raise ValueError(f"Unexpected cleanup status {row['status']}: {row['message']}")
    elif case == "duplicates":
        deep = report["deep"]
        if deep["unreadable"] or sum(f["kind"] == "duplicate" for f in deep["findings"]) != 44:
            raise ValueError("Missing or unreadable duplicate files")
    else:
        counts = {"all": 3916, "monorepo": 256, "multi-root": 256, "worktrees": 12,
                  "skew": 24, "flat": 1, "sessions": 3100}
        if not report["items"] or (case in counts and len(report["items"]) != counts[case]):
            raise ValueError(f"{case} returned {len(report['items'])} items")
        if case == "flat" and report["items"][0]["files"] != 60000:
            raise ValueError("Incomplete directory walk")
        if case == "skew" and sum(i["files"] for i in report["items"]) != (4096 + 23 * 4) * 16:
            raise ValueError("Incomplete dependency walk")
        if case in ("monorepo", "multi-root") and any(i["files"] != 8 for i in report["items"]):
            raise ValueError("Incomplete project artifacts")
    return report


def run(case, binaries, env, args):
    flags = [*CASES[case], "--scan-mode", args.mode, "--json"]
    samples = {name: [] for name in binaries}
    reference = None
    for i in range(-2, args.samples):
        for name in (binaries if i % 2 == 0 else reversed(binaries)):
            report, _, metrics = measure([binaries[name], *flags], env)
            result = checked(case, report)
            if reference is None:
                reference = result
            elif reference != result:
                raise ValueError(f"{case} differed on {name} run {i}")
            if i >= 0:
                samples[name].append(metrics)
    summaries = {}
    for name, runs in samples.items():
        times = sorted(r["wall_ms"] for r in runs)
        summaries[name] = dict(median_ms=median(times), p95_ms=times[math.ceil(0.95 * len(times))-1],
                               cpu_ms=median(r["cpu_ms"] for r in runs))
    before, after = (summaries[k]["median_ms"] for k in binaries)
    print(f"{case:12} {before:9.2f} ms -> {after:8.2f} ms   {before / after:5.2f}x", flush=True)
    return dict(flags=flags, summary=summaries, samples=samples)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--current", type=Path, default=Path("target/release/lu-cleaner"))
    parser.add_argument("--samples", type=int, default=10)
    parser.add_argument("--mode", choices=["fast", "eco"], default="fast")
    parser.add_argument("--case", action="append", choices=CASES)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    binaries = {"baseline": args.baseline.resolve(), "current": args.current.resolve()}
    result = dict(platform=platform.platform(), mode=args.mode, warmups=2, persistent_cache=False,
                  git=subprocess.check_output(["git", "--version"], text=True).strip(),
                  sha256={k: hashlib.sha256(v.read_bytes()).hexdigest() for k, v in binaries.items()})
    with tempfile.TemporaryDirectory(prefix="lu-backend-") as tmp:
        cases = args.case or CASES
        env = fixture(Path(tmp).resolve(), cases)
        result["cases"] = {k: run(k, binaries, env, args) for k in cases}
    if args.output:
        args.output.write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
