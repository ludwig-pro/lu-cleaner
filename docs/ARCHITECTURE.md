# Rust CLI architecture

Cargo builds `src/main.rs` as one executable. The previous implementation is a [benchmark fixture](../scripts/testdata/go-reference/) with its [original design notes](../scripts/testdata/go-reference/ARCHITECTURE.md). Neither the executable nor the release workflow needs Go.

## Request lifecycle

1. Clap parses global flags and subcommands in `cli.rs`. `config.rs` combines defaults, TOML and command-line overrides. The default is `fast`. Completion, version and reference generation return before scan initialization.
2. `scan.rs` schedules discovery in one bounded Rayon pool. `artifacts.rs` indexes 63 rules by directory name. `catalog.rs` expands 204 static rules one directory component at a time. `providers.rs`, `android.rs`, `docker.rs` and `worktrees.rs` inspect tool state. External command concurrency is bounded separately in `system.rs`.
3. Unique target paths are measured once. `walk.rs` folds local counters, physical links and shared data streams. On macOS `darwin.rs` reads packed kernel metadata with `getattrlistbulk`. Set `LU_NO_BULK=1` for the portable path. `model.rs` removes overlapping paths when computing totals.
4. `ui.rs` renders the dashboard, picker and directory explorer with Crossterm. The picker opens after collection. Scripts can request a JSON report. Health checks and history are separate commands.
5. `clean.rs` rechecks guards, target identities, process state and current tree measurements. Dry runs skip execution. Local trash moves use an exclusive rename. Git and simulator operations revalidate registration before delegating to the owning tool. Docker commands require a matching local endpoint and context.
6. `state.rs` handles local history and optional diagnostics. `update.rs` checks official stable releases on eligible interactive macOS runs, verifies the archive digest and universal executable, then installs only after explicit approval.

## macOS cache

`cache.rs` stores a versioned snapshot in the private state directory. Only home trees with at least 512 entries, without errors, placeholder files or detected sharing, are eligible. `events.rs` replays FSEvents concurrently with discovery. Validation requires the same volume UUID, a completed history with a fresh marker, no related events, and the same device, inode and change time. Dropped events, time or memory limits and invalid state discard the result. A cache miss triggers ordinary measurement. `LU_NO_CACHE=1` disables the cache.

## Validation

Run `make lint test build docs`. macOS CI also builds both Apple architectures and verifies the ad hoc signature of the universal executable. [End-to-end benchmarks](SCAN_NATIVE_RUST.md) include all measured runs and describe the limits of Linux results.
