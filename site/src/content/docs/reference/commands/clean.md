---
title: "lu-cleaner clean"
description: "Select and clean (interactive picker, or --yes for scripts)"
sidebar:
  order: 5
  label: "clean"
---

:::note[Generated]
This page is generated from the CLI itself (`make docs`). Do not edit it by hand.
:::

Select what to clean, then clean it.

Without --yes, opens the interactive picker, pre-filtered by --category,
--kind, --min-size, --older-than and --risk. Nothing is preselected: you
choose what to remove (space; "a" selects the recommended items). Pass
--smart to start with the recommended items preselected.

With --yes, runs non-interactively: scan, filter, print the plan, clean.
A narrowing filter is mandatory (--smart, --category or --kind). Items of
risk "caution" (user data, dirty worktrees, sessions…) and items the scan
flagged with a warning (in use by a running process, ignored .env files that
would be lost, runtime used by booted simulators…) are only included with an
explicit --risk caution. Use --dry-run first.

With --trash (or use_trash), files and folders go to the Trash; worktrees and
commands (simctl, docker, brew…) cannot be undone, so they are skipped.

## Usage

```bash
lu-cleaner clean
```

## Examples

```bash
lu-cleaner clean                                   # interactive picker, nothing preselected
lu-cleaner clean --smart                           # picker with the recommended items preselected
lu-cleaner clean --yes --smart --dry-run           # what smart select would do
lu-cleaner clean --yes --smart                     # clean the recommended items
lu-cleaner clean -y -c artifacts --older-than 30d  # stale node_modules, Pods, builds
lu-cleaner clean -y -k node_modules --min-size 200MB
```

## Global options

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
