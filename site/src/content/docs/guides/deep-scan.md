---
title: Find large files and compare scans
description: Look beyond known developer caches, verify duplicates and compare disk usage before and after a build.
sidebar:
  order: 9
---

If [your first scan](/lu-cleaner/getting-started/quick-start/#read-your-first-scan) leaves much of your disk usage unexplained, add a read-only search for large files and folders.

```bash
lu-cleaner scan --deep
```

The usual scanners still run. **Deep findings are for inspection only.** They never become cleanup targets or increase the estimated savings.

## What to look for

- **Large folders and files.** Both lists start at 1 GB of allocated space by default. Inspect a folder with `lu-cleaner analyze ~/Downloads`, replacing the path with one from the report. Local AI models, virtual machine images, Xcode installations and simulator runtimes have separate entries.
- **Duplicates.** By default, lu-cleaner checks files of at least 100 MB and verifies matches with a full SHA-256 hash. Identical files can share disk blocks on APFS, so their sizes can overstate the space a deletion would free.
- **Dormant projects.** The scan can find projects even outside your [configured roots](/lu-cleaner/reference/configuration/#roots). It looks for 90 days without file edits. Use `--older-than 180d` to raise that threshold.
- **Possible app leftovers.** Old support and cache folders with no matching app in Spotlight are clues. Verify the app is gone and back up any data you need.

Add `--summary` for totals by type. The detailed text report shows up to 15 results per category or deep finding type. Set `--top 5` for a shorter list or use `--all` or `--top 0` for the full list. [JSON output](/lu-cleaner/reference/json-output/) always includes every match.

## Limit the search

By default lu-cleaner searches your home folder, `/Applications` and `/Library/Developer/CoreSimulator/Images`. It can also list simulator images reported by `simctl` in Apple’s system asset storage. To investigate downloads first, try this command.

```bash
lu-cleaner scan --deep --root ~/Downloads --min-size 500MB
```

`--root` replaces the default deep search locations. Repeat it to include more folders. It also narrows the regular project artifact scan. Other targeted scanners keep their usual scope, so their results can include paths elsewhere.

`--min-size 500MB` lowers the large file and folder threshold to 500 MB and raises the duplicate threshold to 500 MB. Other types use the configured `min_size` unless you override it. The regular scan also applies this filter.

`--category`, `--kind`, `--risk` and `--smart` filter only the regular scan. For example, `--smart` leaves deep findings visible alongside regular recommendations.

The extra search skips protected credential locations, symbolic links, app containers, known cloud folders and online-only files. Duplicate checks skip package contents, virtual machine disks and simulator images. Unreadable locations can leave gaps in the report.

## Compare two scans

Save a baseline before a build, dependency install or simulator download. Choose a new filename. `--save` refuses to overwrite an existing file.

```bash
lu-cleaner scan --save before.json
```

After the operation, run a second scan with the same roots and filters.

```bash
lu-cleaner scan --compare before.json
```

To include the deep search, add `--deep` to **both** commands. lu-cleaner rejects comparisons across different scopes. The snapshot contains totals without individual filenames or paths.

The main change tracks estimated reclaimable bytes. A positive value means the estimate grew. Deep changes track observed sizes separately. Avoid adding them together, since a model file can also be a duplicate inside a large folder.

Use the comparison to see where usage changed. To check how much free space the volume actually gained, see [estimated and measured space](/lu-cleaner/guides/disk-space-not-freed/).
