# Rust backend benchmarks

On 17 December 2026 we compared two Rust release builds of `lu-cleaner`. The baseline was [`ce034e1`](https://github.com/ludwig-pro/lu-cleaner/commit/ce034e1e0b26eddfaabbff4e28b081c2da45219e). Both binaries scanned the same temporary developer home. We measured the optimized code before bumping the package version from 0.7.2 to 0.7.3.

The default home scan fell from **1,254 ms to 114 ms** in fast mode, a **10.97×** speedup. Returning every item with `--min-size 0` was **7.93×** faster. Results varied with how much time the workload spent on repeated Git queries, filtering and filesystem reads.

## End-to-end measurements

Times are milliseconds from process launch through JSON output and exit. The fast columns show medians and 95th percentiles from 30 paired runs. The last column gives the median speedup over the same baseline in eco mode, from 10 pairs. A larger multiplier means a shorter wait.

| Workload | Before | After | Fast speedup | p95 before | p95 after | Eco speedup |
|---|---:|---:|---:|---:|---:|---:|
| Default home scan | 1,254.44 | 114.37 | 10.97× | 1,394.35 | 147.66 | 9.06× |
| Home scan, all 3,916 items | 1,329.47 | 167.58 | 7.93× | 1,531.24 | 213.23 | 7.75× |
| One repository, 64 packages | 389.92 | 23.45 | 16.63× | 407.97 | 26.59 | 45.60× |
| Same packages, 64 explicit roots | 363.61 | 20.07 | 18.12× | 413.30 | 27.01 | 58.14× |
| 12 linked worktrees | 254.52 | 36.15 | 7.04× | 327.86 | 48.29 | 3.37× |
| 24 uneven dependency trees | 141.90 | 46.36 | 3.06× | 152.33 | 55.18 | 1.84× |
| 60,000 files in one directory | 105.89 | 53.79 | 1.97× | 129.91 | 78.55 | 1.50× |
| 3,100 old sessions | 772.72 | 52.98 | 14.58× | 891.83 | 63.08 | 14.31× |
| 48 files, 44 duplicates | 302.63 | 57.10 | 5.30× | 336.22 | 68.55 | 3.10× |
| 512 cleanup simulations | 1,070.01 | 109.56 | 9.77× | 1,176.27 | 122.95 | 10.01× |

Median CPU time for the default scan fell from 2,556 ms to 411 ms. On the flat directory it rose from 108 ms to 143 ms as several workers read file metadata in parallel. The uneven tree also used more CPU time, 174 ms versus 148 ms. CPU time adds user and system time across workers and can exceed elapsed time.

The new binary finished first in all 300 fast-mode pairs and all 100 eco-mode pairs. The p95 column is the 29th value after sorting 30 durations. The samples include filesystem and scheduling variation on this host.

The [fast measurements](benchmarks/2026-12-17-backend-fast.json) and [eco measurements](benchmarks/2026-12-17-backend-eco.json) include command flags, binary hashes and every timed invocation.

## Where the time went

- **Git discovery.** A separate command count on the 64-package repository went from 513 Git processes to 3. Passing the packages as individual roots went from 512 to 2. The scanner groups literal paths by checkout, checks tracked files and ignore rules in bounded batches, and falls back to individual probes on errors. Tracked files take precedence over ignore rules.
- **Worktrees.** The 12 linked checkouts went from 98 Git processes to 26. Porcelain v2 supplies branch, HEAD, upstream and working-tree state together. When the checkout and main repository have the same HEAD, the scan can skip the ancestry query. Different commits still require an ancestry check.
- **File measurement.** Workers can split the largest tree even if many small targets are queued. A parent walk can supply a nested directory's totals and stamp. Combining inode counts before computing the parent's reclaimable bytes preserves hard links across the boundary. The portable reader also divides metadata reads within large flat directories.
- **Filtering and output.** The scanner indexes protected paths and process locations, uses the metadata already available to filter small individual files, and serializes reports directly to buffered output. Cleanup refreshes protection rules that could overlap a target and checks current filesystem and tool state before acting.
- **Duplicates.** Equal-length groups, samples and full hashes share the scan's worker pool. Large files with matching samples require full SHA-256 verification and a final identity check.

## Workload and checks

The [benchmark script](../scripts/bench_backend.py) creates one Git repository with 256 generated directories, 12 linked checkouts, 24 standalone projects, 3,100 old sessions, 200 protected memory directories, 48 files in four duplicate groups and 512 download archives. A separate project holds 60,000 files in one directory. The uneven dependency tree has one project with 4,096 packages and 23 with four each.

The harness starts each binary twice to warm up, then alternates which binary goes first in each pair. Fixture creation and result validation are outside the timer. Every run must have the same parsed JSON as the reference, apart from the version string, generation time, timing fields and live disk-space readings. Checks include item identities, ordering, warnings, recommendations, file counts, totals and duplicate references. All 512 cleanup results must reach `dry-run`. A skip fails the benchmark.

## Cleanup in temporary homes

The reproducible benchmark above uses only dry runs. A separate check exercised deletion and Trash moves, including history writes. Each invocation had a fresh temporary home with 512 dummy ZIP files, one unrelated text file and 200 protected memory directories. An untimed dry run verified the exact plan first. After execution, all 512 history records had to match the targets and method. The text file had to survive and each Trash entry had to retain its original contents.

These are elapsed milliseconds for five alternating pairs in fast mode after one warmup per binary. The small sample measures many small files on a warm filesystem.

| Operation | Before, all five runs | After, all five runs | Median speedup |
|---|---|---|---:|
| Delete | 1086.97, 1051.99, 1031.38, 1116.47, 1110.57 | 132.89, 143.12, 130.21, 141.39, 144.94 | 7.69× |
| Move to Trash | 1037.94, 1106.99, 1114.05, 1143.06, 1049.33 | 151.96, 163.87, 152.90, 184.44, 182.57 | 6.76× |

## Independent accounting check

The existing [native benchmark](../scripts/bench_native.py) also ran 30 pairs per case. Its independent `lstat` calculation checks allocated and reclaimable bytes, file counts, hard links, a sparse file and a symlink loop. These smaller workloads expose the cost of ordinary filesystem access when there are few opportunities to share Git queries.

| Workload | Files | Before (ms) | After (ms) | Speedup |
|---|---:|---:|---:|---:|
| 12 projects | 2,458 | 7.11 | 6.10 | 1.17× |
| 12 projects | 8,218 | 12.68 | 11.32 | 1.12× |
| 12 projects | 51,226 | 58.57 | 49.55 | 1.18× |
| 1 project | 18,436 | 25.97 | 22.89 | 1.13× |
| 12 Git repositories | 8,218 | 39.54 | 32.09 | 1.23× |

The [individual accounting trials](benchmarks/2026-12-17-backend-accounting.json) use the legacy labels `go` for the baseline and `rust` for the current build.

## Scope

The host ran Linux x86-64 on overlayfs with a four-core CPU quota, Rust 1.100.1 and Git 2.56.1. The OS page cache was warm. The release profiles used thin LTO and one code generation unit. Both builds had the persistent size cache and update checks disabled. Git was the only external tool on the main fixture's search path. Fast used eight I/O workers and at most four commands. Eco used two workers and one command.

These numbers describe synthetic data on this host. The timing tables exclude cold disks, Docker, Xcode, APFS bulk metadata and FSEvents replay. Both Apple targets were checked from Linux. Native macOS timing remains unverified. The scanner can start measuring uncached paths during FSEvents replay. The tests simulate incomplete history, a changed descendant and a replaced root. The Linux measurements exclude this cache.

## Reproduce

Use a temporary directory outside any Git checkout for `TMPDIR`. The script needs Python 3.9 or later, Git and about 1 GiB of temporary space. The binaries are built from the locked dependency graph.

```sh
mkdir -p target/backend-before
git archive ce034e1 Cargo.toml Cargo.lock src data | tar -x -C target/backend-before
cargo build --release --locked --manifest-path target/backend-before/Cargo.toml
make build
before=target/backend-before/target/release/lu-cleaner
python3 scripts/bench_backend.py --baseline "$before" --current bin/lu-cleaner \
  --samples 30 --mode fast --output target/backend-fast.json
python3 scripts/bench_backend.py --baseline "$before" --current bin/lu-cleaner \
  --samples 10 --mode eco --output target/backend-eco.json
```

For a focused comparison, pass `--case monorepo` or repeat `--case` for several workloads.

Run the independent check with the same two binaries. The older script uses the `--go` argument for the baseline slot. Both executables in this comparison are Rust builds.

```sh
python3 scripts/bench_native.py --go "$before" --rust bin/lu-cleaner \
  --samples 30 --output target/backend-accounting.json
```
