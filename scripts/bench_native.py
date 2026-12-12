#!/usr/bin/env python3
"""Compare two complete release binaries. No build, FFI or scanner injection."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
from statistics import median
import shutil
import subprocess
import tempfile
from bench_scan import fixture
from bench_common import CASES, FLAGS, measure, reference


def build_reference(tmp):
    source = Path(__file__).resolve().parent / "testdata/go-reference"
    work = tmp / "go"
    shutil.copytree(source, work, ignore=shutil.ignore_patterns("*_test.go"))
    if platform.system() == "Linux":
        from testdata.bench_rust.linux import adapt
        (work / ".benchmark-copy").touch()
        adapt(work / "internal")
    binary = tmp / "lu-reference"
    subprocess.run(["go", "build", "-ldflags=-s -w", "-o", binary,
                    "./cmd/lu-cleaner"], cwd=work, check=True)
    return binary


def contracted(report, expected):
    if report["errors"] or len(report["items"]) != len(expected):
        raise ValueError(f"Unexpected items or scan errors: {report['errors']}")
    rows = {}
    for item in report["items"]:
        key = item["path"]
        for field in ("files", "size", "freed"):
            if expected[key][field] != item[field]:
                raise ValueError(f"Invalid {field} for {key}")
        rows[key] = {k: item[k] for k in (
            "kind", "category", "method", "risk", "size", "freed", "files",
            "cleanable", "recommended", "require_sibling", "project")}
    if rows.keys() != expected.keys():
        raise ValueError("Missing or repeated targets")
    return rows, report["totals"]


def run_case(args, binaries, base, projects, packages, git=False):
    roots, _ = fixture(base, packages, projects=projects, try_clone=False)
    first = Path(roots[0]) / "node_modules"
    os.link(first / "pkg0000/file1.js", base / "outside")
    (first / "cycle").symlink_to(".")
    with (first / "sparse").open("wb") as file:
        file.truncate(8 << 20)
    expected = {str(Path(r) / "node_modules"): reference(Path(r) / "node_modules") for r in roots}
    home = base / "home"
    home.mkdir()
    env = dict(PATH=os.environ["PATH"], HOME=str(home), LC_ALL="C", LU_NO_UPDATE="1",
               LU_NO_CACHE="1", LU_CLEANER_CONFIG=str(home / "config.toml"))
    if args.fallback or platform.system() != "Darwin":
        env["LU_NO_BULK"] = "1"
    if git:
        for project in roots:
            subprocess.run(["git", "init", "-q", project], env=env, check=True)
            (Path(project) / ".gitignore").write_text("node_modules/\n")
            subprocess.run(["git", "-C", project, "add", ".gitignore", "package.json"], env=env, check=True)
        roots = [base / "roots"]
    trials = []
    baseline = None
    for i in range(-2, args.samples):
        trial = {}
        for name in (("go", "rust") if i % 2 == 0 else ("rust", "go")):
            report, _, metrics = measure([binaries[name], "artifacts", *roots, *FLAGS], env)
            verified = contracted(report, expected)
            if baseline is None:
                baseline = verified
            if baseline != verified:
                raise ValueError(f"{name} returned a different result")
            trial[name] = metrics
        if i >= 0:
            trials.append(trial)
    files = sum(x["files"] for x in expected.values())
    med = {name: median(t[name]["wall_ms"] for t in trials) for name in binaries}
    label = "git" if git else "plain"
    print(f"{label} | {projects} projects, {files} files | Go {med['go']:.2f} ms | Rust {med['rust']:.2f} ms | "
          f"{100 * (med['rust'] / med['go'] - 1):+.1f}% elapsed", flush=True)
    return dict(git=git, projects=projects, packages=packages, files=files, median_ms=med, trials=trials)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--go", type=Path, help="existing reference binary (default: build benchmark snapshot)")
    parser.add_argument("--rust", default="target/release/lu-cleaner", type=Path)
    parser.add_argument("--samples", default=30, type=int)
    parser.add_argument("--fallback", action="store_true", help="disable getattrlistbulk on macOS")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    with tempfile.TemporaryDirectory(prefix="lu-reference-") as tmp:
        if not args.go:
            args.go = build_reference(Path(tmp))
        compare(args)


def compare(args):
    binaries = {"go": args.go.resolve(), "rust": args.rust.resolve()}
    result = dict(platform=platform.platform(), samples=args.samples, warmups=2, flags=FLAGS, persistent_cache=False,
                  bulk=platform.system() == "Darwin" and not args.fallback,
                  binary_bytes={k: v.stat().st_size for k, v in binaries.items()},
                  sha256={k: hashlib.sha256(v.read_bytes()).hexdigest() for k, v in binaries.items()}, cases=[])
    for projects, packages in CASES:
        with tempfile.TemporaryDirectory(prefix="lu-native-") as tmp:
            result["cases"].append(run_case(args, binaries, Path(tmp).resolve(), projects, packages))
    with tempfile.TemporaryDirectory(prefix="lu-native-git-") as tmp:
        result["cases"].append(run_case(args, binaries, Path(tmp).resolve(), 12, 128, git=True))
    args.output.write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
