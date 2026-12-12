---
title: "lu-cleaner artifacts"
description: "npkill-like: node_modules, Pods, iOS/Android builds, .expo… per project"
sidebar:
  order: 3
  label: "artifacts"
---

:::note[Generated]
This page is generated from the CLI itself (`make docs`). Do not edit it by hand.
:::

Find project artifacts (node_modules, ios/Pods, ios/build, android/build,
android/.gradle, .expo, dist…) below the project roots and pick what to delete.
Roots default to the config "roots" or auto-detected folders (~/dev, ~/Projects…)
plus the AI worktree folders. Roots given as arguments (or with --root) are the
only folders scanned.
With --yes, cleans without the picker (same rules as 'clean --yes').

Kinds for --target: node_modules, ios-pods (or pods), ios-build, android-build,
android-gradle, android-kotlin, android-cxx, expo, next, turbo, js-build, dist…
(see the "kind" of items in 'lu-cleaner scan --json'); an unknown kind is an
error. Outside an Android or iOS project, android-build is reported as
gradle-build, ios-build as xcode-build, android-gradle as gradle-cache and
android-kotlin as gradle-kotlin: either name matches both.

## Usage

```bash
lu-cleaner artifacts [roots...] [flags]
```

## Examples

```bash
lu-cleaner artifacts
lu-cleaner artifacts ~/local_sources ~/conductor/repos
lu-cleaner artifacts -t node_modules -t ios-pods --older-than 30d
lu-cleaner artifacts --list --min-size 0
lu-cleaner artifacts -y -t node_modules --older-than 60d -n
```

## Options

| Flag | Type | Default | Description |
|---|---|---|---|
| `-l`, `--list` |  |  | Print a report instead of opening the picker |
| `-t`, `--target` | repeatable |  | Filter by artifact type |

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
