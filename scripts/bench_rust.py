#!/usr/bin/env python3
"""Compare read-only Go and Rust artifact scans on the same local trees.

Also build one temporary copy of lu-cleaner with three selectable
sizing engines. Only generated trees are scanned. No persistent cache.
"""
import argparse
import json
import math
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import tempfile

from bench_common import CASES, FLAGS, measure, reference
from bench_scan import fixture, normalized

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "scripts/testdata/bench_rust"
GO_REFERENCE = ROOT / "scripts/testdata/go-reference"


def build(base, standalone):
    rust = ["rustc", "--edition=2021", "-O"]
    go = ["go", "build", "-ldflags=-s -w"]
    subprocess.run(go + ["-o", base / "go", "main.go", "walk.go"], cwd=SRC, check=True)
    subprocess.run(rust + ["main.rs", "-o", base / "rust"], cwd=SRC, check=True)
    binaries = {"go": (base / "go", ""), "rust": (base / "rust", "")}
    if standalone:
        return binaries

    # Keep the CLI, detection, safety checks, run memo and output identical.
    # Only intercept uncached tree measurements on this generated fixture.
    work = base / "cli"
    for name in ("cmd", "internal"):
        shutil.copytree(GO_REFERENCE / name, work / name, ignore=shutil.ignore_patterns("*_test.go"))
    for name in ("go.mod", "go.sum"):
        shutil.copyfile(GO_REFERENCE / name, work / name)
    fsx = work / "internal/fsx"
    path = fsx / "size.go"
    source = path.read_text()
    hook = "func size(ctx context.Context, path string, opt *Options) (Stats, error) {"
    if source.count(hook) != 1:
        raise RuntimeError("fsx.size signature changed, review benchmark hook")
    path.write_text(source.replace(hook, hook + '''
    if opt == nil && os.Getenv("LU_BENCH_ENGINE") != "" {
        return benchmarkSize(ctx, path)
    }'''))
    shutil.copyfile(SRC / "bridge.go", fsx / "bench_bridge.go")
    (fsx / "bench_walk.go").write_text((SRC / "walk.go").read_text().replace("package main", "package fsx", 1))
    if platform.system() == "Linux":
        from testdata.bench_rust.linux import adapt
        adapt(work / "internal")
    archive = fsx / "libmeasure.a"
    subprocess.run(rust + ["--crate-type=staticlib", "bridge.rs", "-o", archive], cwd=SRC, check=True)
    env = dict(os.environ, CGO_ENABLED="1")
    cmd = base / "lu-cleaner"
    subprocess.run(go + ["-tags=bench_rust", "-o", cmd, "./cmd/lu-cleaner"], cwd=work, env=env, check=True)
    binaries.update({"cli_current": (cmd, ""), "cli_go": (cmd, "go"), "cli_rust": (cmd, "rust")})
    if platform.system() == "Darwin":
        binaries["cli_native"] = (cmd, "")
    return binaries


def benchmark(base, binaries, projects, packages, samples):
    roots, _ = fixture(base, packages, projects=projects, try_clone=False)
    # A link out of the measured tree changes freed but not size. A symlink
    # cycle must be counted as one name. The sparse file has few disk blocks.
    tree = Path(roots[0]) / "node_modules"
    os.link(tree / "pkg0000/file1.js", base / "outside")
    (tree / "cycle").symlink_to(".")
    with (tree / "sparse").open("wb") as file:
        file.truncate(8 << 20)
    expected = {str(Path(root) / "node_modules"): reference(Path(root) / "node_modules") for root in roots}
    home = base / "home"
    home.mkdir()
    config = home / "config.toml"
    config.write_text('roots = []\nworktree_roots = []\nmin_size = "0"\n')
    env = dict(PATH=os.environ["PATH"], HOME=str(home), LU_CLEANER_CONFIG=str(config), LU_NO_CACHE="1",
               LU_NO_BULK="1", LU_NO_UPDATE="1", LU_BENCH_ROOT=str(base / "roots"), LC_ALL="C")
    baseline = None
    data = {"projects": projects, "packages_per_project": packages,
            "files": sum(x["files"] for x in expected.values()),
            "dirs": sum(x["dirs"] for x in expected.values()), "trials": []}
    names = list(binaries)
    # Two warmups, then balanced order (rotate and reverse).
    for i in range(-2, samples):
        offset = (i // 2) % len(names)
        order = names[offset:] + names[:offset]
        trial = {}
        for name in (order[::-1] if i % 2 else order):
            binary, engine = binaries[name]
            run_env = dict(env, LU_BENCH_ENGINE=engine, LU_BENCH_VERIFY="1" if i < 0 else "")
            if name == "cli_native":
                run_env.pop("LU_NO_BULK")
            report, log, record = measure([binary, "artifacts", *roots, *FLAGS], run_env)
            if name.startswith("cli_"):
                if i < 0 and engine:
                    seen = sorted(line for line in log.splitlines() if line.startswith("measured "))
                    if seen != sorted(f"measured {engine} {path}" for path in expected):
                        raise RuntimeError(f"{name} did not measure each tree once: {log}")
                items = report["items"]
                if report["errors"] or len(items) != projects or {x["path"] for x in items} != set(expected):
                    raise RuntimeError(f"{name}: unexpected artifacts or scan errors")
                for item in items:
                    for key in ("files", "size", "freed"):
                        if item[key] != expected[item["path"]][key]:
                            raise RuntimeError(f"{name}: {key} mismatch in {item['path']}")
                clean = normalized(report)
                if baseline is None:
                    baseline = clean
                if clean != baseline:
                    raise RuntimeError(f"{name}: changed items, decisions, totals or errors")
            elif report["items"] != list(expected.values()):
                raise RuntimeError(f"{name}: size, mtime or count mismatch against lstat")
            trial[name] = record
        if i >= 0:
            data["trials"].append(trial)

    for name in names:
        rows = [r[name] for r in data["trials"]]
        wall = sorted(r["wall_ms"] for r in rows)
        print(f"{projects} x {packages:4} {name:12}  median {statistics.median(wall):7.2f} ms  "
              f"p95 {wall[math.ceil(samples * .95)-1]:7.2f} ms  "
              f"CPU {statistics.median(r['cpu_ms'] for r in rows):7.2f} ms", flush=True)
    return data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--samples", type=int, default=20)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--standalone", action="store_true", help="only run paired standalone commands")
    opts = parser.parse_args()
    if opts.samples < 1:
        parser.error("--samples must be positive")
    result = {"platform": platform.platform(), "go": subprocess.check_output(["go", "version"], text=True).strip(),
              "rust": subprocess.check_output(["rustc", "-V"], text=True).strip(), "samples": opts.samples,
              "warmups": 2, "flags": FLAGS, "persistent_cache": False, "bulk": "cli_native only",
              "linux_shim": platform.system() == "Linux" and not opts.standalone, "cases": []}
    quota = Path("/sys/fs/cgroup/cpu.max")
    if quota.exists():
        result["cpu_max"] = quota.read_text().strip()
    with tempfile.TemporaryDirectory(prefix="lu-rust-") as tmp:
        base = Path(tmp).resolve()
        binaries = build(base, opts.standalone)
        for projects, packages in CASES:
            with tempfile.TemporaryDirectory(dir=base) as case:
                result["cases"].append(benchmark(Path(case), binaries, projects, packages, opts.samples))
    opts.output.write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
