---
title: "lu-cleaner"
description: "Free disk space on a macOS dev machine (React Native, iOS, Android, AI worktrees)"
sidebar:
  order: 1
  label: "lu-cleaner"
---

:::note[Generated]
This page is generated from the CLI itself (`make docs`). Do not edit it by hand.
:::

lu-cleaner frees disk space on a macOS developer machine: git worktrees left
by AI agents (Codex, Cursor, Conductor, Claude Code), node_modules, Pods,
iOS/Android builds, simulators, emulators, package-manager caches, Xcode data
and AI tools data.

Without a command it opens the interactive dashboard (or prints the scan
report when the output is not a terminal). Nothing is ever deleted without an
explicit selection (picker) or --yes, and every path is re-checked by a safety
guard right before removal.

## Usage

```bash
lu-cleaner [flags]
```

## Examples

```bash
lu-cleaner                          # interactive dashboard
lu-cleaner scan                     # what takes space, grouped by category
lu-cleaner clean -n --yes --smart   # dry-run of the recommended cleanup
lu-cleaner --yes --smart            # same as clean --yes --smart
lu-cleaner artifacts ~/dev          # npkill-like: node_modules, Pods, builds…
lu-cleaner worktrees                # stale AI worktrees
lu-cleaner doctor                   # why is my disk still full?
```

## Options

| Flag | Type | Default | Description |
|---|---|---|---|
| `-c`, `--category` | repeatable |  | Categories to include, separated by commas |
| `-n`, `--dry-run` |  |  | Simulate cleaning without removing anything |
| `--force` |  |  | Override running-process guards |
| `--json` |  |  | Machine-readable JSON |
| `-k`, `--kind` | repeatable |  | Item kinds or provider IDs |
| `--min-size` | string |  | Minimum allocated size, e.g. 100MB |
| `--no-color` |  |  | Disable colors |
| `--older-than` | string |  | Only items unused for this long, e.g. 30d or 2w |
| `--risk` | string |  | Highest risk to include (safe, moderate, caution) |
| `--root` | repeatable |  | Project root to scan for artifacts, repeatable |
| `--scan-mode` | string | `fast` | Scan profile (fast by default, eco for reduced load) |
| `--smart` |  |  | Select only recommended items |
| `--trash` |  |  | Move to Trash. Use --trash=false to override use_trash |
| `-v`, `--verbose` |  |  | Print scan diagnostics on stderr |
| `-y`, `--yes` |  |  | Clean without the picker, with a specific scope |
