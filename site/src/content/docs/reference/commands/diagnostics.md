---
title: "lu-cleaner diagnostics"
description: "Manage optional technical error reports (off until explicit consent)"
sidebar:
  order: 12
  label: "diagnostics"
---

:::note[Generated]
This page is generated from the CLI itself (`make docs`). Do not edit it by hand.
:::

Manage optional technical error reports (off until explicit consent).

## Usage

```bash
lu-cleaner diagnostics
```

## Subcommands

| Command | Description |
|---|---|
| `lu-cleaner diagnostics disable` | Revoke consent and remove the local report |
| `lu-cleaner diagnostics enable` | Read the notice and explicitly consent to technical reports |
| `lu-cleaner diagnostics export` | Print the last sanitized local report as JSON (no upload) |
| `lu-cleaner diagnostics status` | Show consent and the configured recipient |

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
