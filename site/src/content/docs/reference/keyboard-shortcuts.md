---
title: Keyboard shortcuts
description: Navigate the Rust dashboard, filter items, review a cleanup and explore disk usage in read-only mode.
sidebar:
  order: 4
---

Run `lu-cleaner --dry-run` to try the controls without deleting anything. The dashboard opens with no items selected unless you pass `--smart`. The interactive commands `clean`, `devices`, `worktrees` and `artifacts` start directly in the item list.

## Picker

### Navigation

| Key | Action |
| --- | --- |
| `↑` or `k`, `↓` or `j` | Move up or down. The preview follows the highlighted row. |
| `Page Up`, `Page Down` | Move one visible page at a time. |
| `Home` or `g`, `End` or `G` | Jump to the first or last row. |
| `Enter` or `→` on a category | Open its items. |
| `Enter` or `i` on an item | Switch the bottom line between the path and item details. |
| `Esc`, `←` or `Backspace` | Clear the filter, go back to categories or exit the outermost list. |
| `?` | Show the keyboard guide. Press `?`, `Esc` or `Enter` to return. |
| `q` | Quit while browsing. |

### Selection

The highlighted row is where the cursor is. A check mark identifies a selected item. A star marks a recommendation. A dash in place of a checkbox means the item is view only.

| Key | Action |
| --- | --- |
| `Space` | Select or deselect one item in a list. |
| `a` | Add the recommendations in the current view. At the category overview this covers all categories. |
| `u` | Clear the selection in **all** categories, including items hidden by a filter. |
| `d` | Review the entire selection before confirming. |

### Text filter

Press `/` and type part of a name, kind, category ID or path. The filter ignores case. Use `Backspace` to edit, `Enter` to keep the filter or `Esc` to clear it. Filtering keeps your selection.

### Confirmation dialog

Check the mode and the paths. Use the arrow keys to inspect the list. Press `Esc` to return without cleaning, or `Ctrl+C` to quit before confirmation.

| Selection | Required input |
| --- | --- |
| Ordinary items | Type `y`, then press `Enter`. |
| Any item marked caution, carrying a warning or requiring `--force` | Type `yes`, then press `Enter`. |

`Enter` alone cancels. In **Dry run** mode, confirming only simulates the cleanup. Choose `--trash` at launch to move eligible files to the Trash. The default action permanently deletes files after confirmation and safety checks.

## Analyzer

`lu-cleaner analyze [path]` opens a **read-only** disk explorer. It starts in your home folder when you omit the path. Use the same movement and paging keys as above.

| Key | Action |
| --- | --- |
| `Enter` or `→` | Open the highlighted directory. |
| `←` or `Backspace` | Go to the parent directory. |
| `q`, `Esc` or `Ctrl+C` | Leave the explorer. |

## See also

- [Your first cleanup](/lu-cleaner/getting-started/first-cleanup/)
- [Risk levels and smart select](/lu-cleaner/concepts/risk-and-smart-select/)
- [Analyze a directory](/lu-cleaner/reference/commands/analyze/)
