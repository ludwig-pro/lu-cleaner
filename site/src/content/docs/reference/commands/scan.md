---
title: "lu-cleaner scan"
description: "Report what takes space, grouped by category (non-interactive)"
sidebar:
  order: 19
  label: "scan"
---

:::note[Generated]
This page is generated from the CLI itself (`make docs`). Do not edit it by hand.
:::

Scan every provider and print what can be cleaned, grouped by category.
★ marks the items "smart select" recommends (safe caches, stale regenerable data).

## Usage

```bash
lu-cleaner scan [flags]
```

## Examples

```bash
lu-cleaner scan
lu-cleaner scan --summary
lu-cleaner scan -c artifacts,worktrees --older-than 30d --all
lu-cleaner scan --json | jq '.totals'
```

## Options

| Flag | Type | Default | Description |
|---|---|---|---|
| `--all` |  |  | Show every result |
| `--sort` | string | `size` | Sort by size, age, name or path |
| `--summary` |  |  | Only show totals by category |
| `--top` | integer | `15` | Maximum results per category |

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
