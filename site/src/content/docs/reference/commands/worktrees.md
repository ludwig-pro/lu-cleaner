---
title: "lu-cleaner worktrees"
description: "Git worktrees left by Codex, Cursor, Conductor, Claude Code…"
sidebar:
  order: 21
  label: "worktrees"
---

:::note[Generated]
This page is generated from the CLI itself (`make docs`). Do not edit it by hand.
:::

List the git worktrees created by AI agents and by hand, with their tool,
branch and status (clean, dirty, unpushed, orphan, merged), and pick what to
remove. Removal uses 'git worktree remove' and keeps the branch, so commits on
a branch (pushed or not) stay in the main repository. Without --force it
refuses a worktree that is locked, has uncommitted or untracked changes, has
commits on no branch (detached HEAD), or contains another worktree or
repository; --dry-run runs the same checks.

With --yes (no picker), worktrees of risk "caution" and worktrees with a
warning (ignored .env files that would be lost…) also need --risk caution.
Worktrees are never moved to the Trash: with --trash they are skipped.

## Usage

```bash
lu-cleaner worktrees [flags]
```

**Aliases:** `wt`

## Options

| Flag | Type | Default | Description |
|---|---|---|---|
| `-l`, `--list` |  |  | Print a report instead of opening the picker |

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
