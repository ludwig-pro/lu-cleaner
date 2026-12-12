---
title: "lu-cleaner analyze"
description: "Explore a directory tree by size (ncdu-like, default: home)"
sidebar:
  order: 2
  label: "analyze"
---

:::note[Generated]
This page is generated from the CLI itself (`make docs`). Do not edit it by hand.
:::

Navigate any directory tree sorted by size and delete what you do not need.
Without a terminal (or with --json), prints the size of the direct children.

## Usage

```bash
lu-cleaner analyze [path] [flags]
```

## Examples

```bash
lu-cleaner analyze
lu-cleaner analyze ~/Library
lu-cleaner analyze . --json
```

## Options

| Flag | Type | Default | Description |
|---|---|---|---|
| `--all` |  |  | Show every result |
| `--top` | integer | `25` | Maximum results |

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
