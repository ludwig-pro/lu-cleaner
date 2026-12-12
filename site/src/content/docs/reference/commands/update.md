---
title: "lu-cleaner update"
description: "Check for updates, install a release or restore the previous executable"
sidebar:
  order: 20
  label: "update"
---

:::note[Generated]
This page is generated from the CLI itself (`make docs`). Do not edit it by hand.
:::

Official macOS binaries check for stable releases during interactive sessions at most once per 24 hours. Auto is the default. Changes take effect on the next launch. Homebrew upgrades go through the official tap. Cargo installations stay managed by Cargo.

## Usage

```bash
lu-cleaner update [options]
```

## Examples

```bash
lu-cleaner update --status
lu-cleaner update --check
lu-cleaner update
lu-cleaner update --prompt
lu-cleaner update --off
lu-cleaner update --auto
lu-cleaner update --rollback
```

A rollback requires a backup from a direct update and switches to prompt mode. Set `LU_NO_UPDATE=1` to skip automatic checks for one invocation. Cleanup flags do not authorize an update.

## Options

| Flag | Type | Default | Description |
|---|---|---|---|
| `--auto` |  |  | Install verified releases automatically (default) |
| `--check` |  |  | Check for a newer stable release without installing it |
| `--off` |  |  | Disable automatic checks |
| `--prompt` |  |  | Ask before installing a newer release |
| `--rollback` |  |  | Restore the previous direct installation and switch to prompt mode |
| `--status` |  |  | Show the update mode and installation type |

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
