---
title: "lu-cleaner config"
description: "Show, create or edit the configuration file"
sidebar:
  order: 6
  label: "config"
---

:::note[Generated]
This page is generated from the CLI itself (`make docs`). Do not edit it by hand.
:::

The configuration lives in ~/.config/lu-cleaner/config.toml ($XDG_CONFIG_HOME,
or $LU_CLEANER_CONFIG). Every key is optional: run 'lu-cleaner config init'
for a commented sample.

## Usage

```bash
lu-cleaner config
```

## Subcommands

| Command | Description |
|---|---|
| `lu-cleaner config edit` | Open the config in $VISUAL / $EDITOR (default: open -t) |
| `lu-cleaner config init` | Write a commented sample config (if none exists) |
| `lu-cleaner config path` | Print the config file path |
| `lu-cleaner config show` | Print the effective configuration, with resolved roots |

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
