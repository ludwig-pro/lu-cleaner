<p align="center">
  <img src="site/src/assets/logo.svg" width="96" alt="lu-cleaner logo">
</p>

<h1 align="center">lu-cleaner</h1>

<p align="center">
  <b>Free disk space on a macOS developer machine.</b><br>
  AI agent worktrees · node_modules · Pods · iOS/Android builds · simulators · emulators · package-manager caches · AI tools data
</p>

<p align="center">
  <a href="https://ludwig-pro.github.io/lu-cleaner/fr/">Documentation FR</a> ·
  <a href="https://ludwig-pro.github.io/lu-cleaner/">Documentation EN</a> ·
  <a href="https://ludwig-pro.github.io/lu-cleaner/getting-started/installation/">Install</a> ·
  <a href="https://ludwig-pro.github.io/lu-cleaner/llms.txt">llms.txt</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="site/public/demos/dashboard-rust-dark.png">
    <img src="site/public/demos/dashboard-rust.png" width="900" alt="Rust dashboard in dry-run mode, showing reclaimable space per category and the largest worktrees with their paths and warnings">
  </picture>
  <br>
  <sub>Sample data. Run <code>lu-cleaner --dry-run</code> to explore your Mac without removing files.</sub>
</p>

---

AI coding agents changed what fills a developer's disk. Every Codex, Cursor, Conductor or Claude Code task can spawn a **git worktree** with its own `node_modules`, `ios/Pods` and Android build; simulators silently collect gigabytes of UI-test recordings; package managers keep several global caches and node versions. General-purpose cleaners (CleanMyMac, mole, npkill…) either don't know these places or deliberately stay away from them.

**lu-cleaner** knows them — and knows which ones are safe to remove.

Use the arrow keys to preview the largest items in each category. Press `Enter` to open a list and `Space` to select an item. Press `a` to add recommendations and `d` to review the selection before confirming. The bars compare estimated savings, with the selected portion in green. See the [keyboard shortcuts](https://ludwig-pro.github.io/lu-cleaner/reference/keyboard-shortcuts/).

## Native Rust CLI

The application builds as one Rust executable. The default `fast` profile uses eight shared I/O workers. `--scan-mode eco` uses two workers and lowers process priority. The scanner distributes independent projects across workers and can split a single large directory across several workers.

- Inspect Git worktrees, project artifacts, simulators, Android devices, developer tools, caches and logs. See the [catalog](data/catalog.json) and [artifact rules](data/artifacts.json).
- Browse the interactive dashboard, request JSON or run a dry run. The cleaner checks target identity, protected paths, project markers, active processes and Git status before removal.
- On macOS the scanner uses bulk metadata reads, APFS clone information and FSEvents history. A missing or incomplete history triggers a fresh measurement. Cleanup always remeasures on disk.
- See the [Rust backend benchmarks](docs/SCAN_BACKEND.md) for full scans, Git projects, duplicate detection and cleanup simulations. The [earlier CLI comparison](docs/SCAN_NATIVE_RUST.md) and [older recordings](demo/) cover the previous implementation.

Some tools offer fewer cleanup actions than earlier versions. For example, Conda package caches and unidentified simulators require manual review.

## Install on macOS

Use Homebrew on macOS 12 or later, on Apple silicon or Intel.

```bash
brew tap ludwig-pro/tap https://github.com/ludwig-pro/lu-cleaner.git
brew install ludwig-pro/tap/lu-cleaner
lu-cleaner scan --summary
```

Alternatively, download the [universal .pkg](https://github.com/ludwig-pro/lu-cleaner/releases/latest/download/lu-cleaner_macOS_universal.pkg) or [install script](https://github.com/ludwig-pro/lu-cleaner/releases/latest/download/install.sh) for `~/.local/bin`. See [installation and updates](https://ludwig-pro.github.io/lu-cleaner/getting-started/installation/) for PATH setup and Gatekeeper notes.

Build the tagged release with Cargo using the following command.

```bash
cargo install --locked --git https://github.com/ludwig-pro/lu-cleaner.git --tag v0.7.4 lu-cleaner
```

Official binaries **update automatically by default** during interactive sessions, at most once per 24 hours. Homebrew upgrades go through Homebrew. Direct updates verify the release digest against the signed tap commit, check the executable and keep a backup. Run `lu-cleaner update --status`, choose `--prompt`, `--off` or `--auto`, or use `--rollback` after a direct upgrade. Reports and simulations skip automatic checks. Cargo and local builds stay under your control.

## Install from source

Use current stable Rust, Cargo and Xcode Command Line Tools on macOS 12 or later.

```bash
git clone https://github.com/ludwig-pro/lu-cleaner.git
cd lu-cleaner
make build
./bin/lu-cleaner version
./bin/lu-cleaner scan --summary
make install
```

The default destination for `make install` is `~/.cargo/bin`.

## Quick start

```bash
lu-cleaner                                  # interactive dashboard: you pick what to remove, nothing is preselected
lu-cleaner clean                            # same picker, straight from the command
lu-cleaner clean --smart                    # picker that starts with the recommended items selected
lu-cleaner worktrees                        # only git worktrees
lu-cleaner artifacts                        # npkill-like: node_modules, Pods, builds…
lu-cleaner devices                          # simulators, runtimes, emulators
lu-cleaner scan                             # report, no deletion
lu-cleaner scan -c js --smart --all         # list every JavaScript toolchain recommendation
lu-cleaner scan --scan-mode eco             # reduce CPU and disk pressure
lu-cleaner clean --yes --smart --dry-run    # what the recommended items add up to, nothing deleted
lu-cleaner doctor                           # why is my disk still full?
lu-cleaner analyze ~                        # ncdu-like explorer
```

Landing page and full documentation: [Français](https://ludwig-pro.github.io/lu-cleaner/fr/) · [English](https://ludwig-pro.github.io/lu-cleaner/).

### Find large files and compare scans

Start with `lu-cleaner scan --summary` to see estimated savings and recommendations by category. Shared bytes, such as a build folder inside a worktree, count once in the total.

```bash
lu-cleaner scan --deep
lu-cleaner scan --deep --root ~/Downloads --min-size 500MB
```

`--deep` adds a **read-only** search of your home folder, `/Applications` and `/Library/Developer/CoreSimulator/Images`. It reports large folders and files (1 GB or more), verified duplicates (100 MB or more), dormant projects, possible app leftovers, AI models, virtual machines and Xcode installations. These findings never become cleanup targets. `--root` limits the extra search and project artifacts. Other targeted scanners keep their usual scope. `--min-size` overrides both thresholds.

To see what changed during a build, save a baseline to a new file, run the build, then compare.

```bash
lu-cleaner scan --save before.json
# Run your build here.
lu-cleaner scan --compare before.json
```

Keep the same roots and filters. Add `--deep` to both commands to compare observed sizes separately from estimated savings. A drop in either figure doesn't guarantee more free disk space. See [Find large files and compare scans](https://ludwig-pro.github.io/lu-cleaner/guides/deep-scan/).

### Scan settings and diagnostics

If your `config.toml` already contains `scan_mode = "eco"`, that setting still applies. Remove the line to use the `fast` default, or use `--scan-mode fast` for a single run. `lu-cleaner config show` displays the effective limits. `LU_WALKERS=<positive integer>` overrides the shared I/O limit (2 in eco, 8 in fast); invalid values fall back to the profile and are reported with `--verbose`.

`eco` uses macOS background priority and bounded concurrency to prioritise other applications, without fixed pauses after reads. Large scans can still take several minutes, especially when the size cache cannot be validated. `--dry-run` still performs the full scan and safety checks. For resource and cache diagnostics, use `LU_TRACE=1 lu-cleaner scan --dry-run --verbose`; see [resource profiles and cancellation](https://ludwig-pro.github.io/lu-cleaner/reference/configuration/#scan_mode).

Optional technical bug reports are off until explicit consent. With a configured destination, the first interactive picker asks before starting; Enter means no, and your choice is saved. Scripts, redirected streams, `--json` and `--yes` never trigger this startup question. Use `lu-cleaner diagnostics status`, `enable`, `disable` or `export` to manage your choice. Reports exclude personal paths, file contents, raw logs and permanent user/device identifiers. The cleaning `--yes` flag never grants consent. A public Sentry DSN must be configured before enabling remote reports; see [technical reports and privacy](https://ludwig-pro.github.io/lu-cleaner/guides/diagnostics/).

## Safety in one paragraph

The cleaner refuses system paths, scan roots, protected credentials, symlink targets and nested Git repositories. Risky items (user data, dirty worktrees, sessions) are marked *caution*: they are never picked by smart select (the `a` key, `--smart`), never cleaned by `clean --yes` unless you pass `--risk caution`, and need a typed `yes` in the UI. Read the [safety model](https://ludwig-pro.github.io/lu-cleaner/concepts/safety/).

## Development

```bash
make build      # bin/lu-cleaner
make test       # cargo test --locked
make lint       # Clippy and rustfmt
make docs       # regenerate the CLI reference pages of the site
make site-dev   # documentation site on http://localhost:4321/lu-cleaner/
```

See [contributing](https://ludwig-pro.github.io/lu-cleaner/about/contributing/) and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## License

[MIT](LICENSE)
