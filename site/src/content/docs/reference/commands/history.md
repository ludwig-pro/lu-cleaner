---
title: "lu-cleaner history"
description: "What was cleaned, when, and how much it freed"
sidebar:
  order: 18
  label: "history"
---

:::note[Generated]
This page is generated from the CLI itself (`make docs`). Do not edit it by hand.
:::

List what was cleaned, newest first, from the history file.
FREED and "Total freed" are the space really freed by permanent removals:
less than SIZE for data shared with other files (hardlinks or APFS clones),
what a failed deletion freed before failing. What was moved to the Trash
still uses its space until the Trash is emptied (it is totalled apart).

## Usage

```bash
lu-cleaner history [flags]
```

## Options

| Flag | Type | Default | Description |
|---|---|---|---|
| `--limit` | integer | `30` | Maximum number of entries, 0 for all |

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
