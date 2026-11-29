---
title: Configuration
description: Every key of config.toml with its default and examples, how project and worktree roots are found, and the environment variables lu-cleaner reads.
sidebar:
  order: 3
---

lu-cleaner works without any configuration. The configuration file is optional, and so is every key in it: a missing key keeps its default.

## The configuration file

The file is TOML. lu-cleaner looks for it at the first of these locations:

| Condition | Path |
| --- | --- |
| `LU_CLEANER_CONFIG` is set | Its value, used as the full path of the file. |
| `XDG_CONFIG_HOME` is set | `$XDG_CONFIG_HOME/lu-cleaner/config.toml` |
| Otherwise | `~/.config/lu-cleaner/config.toml` |

Four commands manage it:

```bash
lu-cleaner config init   # write a commented sample (never overwrites an existing file)
lu-cleaner config edit   # open it in $VISUAL or $EDITOR (default: open -t), creating it if needed
lu-cleaner config show   # effective values, resolved roots and the history file
lu-cleaner config path   # print the path of the file
```

`lu-cleaner config` alone is the same as `config show`, and `config show --json` prints the same information as JSON. See the [`config` command reference](/lu-cleaner/reference/commands/config/).

### Validation

The file is validated every time it is loaded. lu-cleaner refuses to scan or clean until the file is fixed if it contains:

- an unknown key, such as a typo like `stale_afer`;
- a size or age that cannot be parsed;
- a `scan_mode` other than `eco` or `fast`, unless a valid `--scan-mode` overrides it;
- an undefined `$VARIABLE` in `exclude` or `protect`.

This strictness is deliberate: a misspelled `protect` or `exclude` that was silently ignored, or that expanded to another path, would leave unprotected the very paths you meant to protect. `config edit` checks the file when the editor exits and reports TOML syntax errors and unknown keys; the other errors are reported by the next command that loads it. An unknown name in `disabled_categories` is only a warning, since that key can only hide things.

Paths in every key accept `~` for your home folder. Relative paths are relative to your home folder. `exclude` and `protect` also expand environment variables (`$HOME`, `${TMPDIR}`, any other variable; `$$` is a literal `$`).

## Example

```toml
# ~/.config/lu-cleaner/config.toml

# Scan only these folders for projects (instead of auto-detecting them).
roots = ["~/dev", "~/work/clients"]

# An in-house agent creates worktrees here.
worktree_roots = ["~/agents/worktrees"]

# Never look inside, never clean.
exclude = ["~/dev/legacy-monorepo"]

# Never clean these, nor anything that contains them.
protect = ["~/.android/avd/Pixel_8_API_35.avd", "~/Library/Developer/Xcode/Archives"]

# Keep scan CPU and disk pressure low.
scan_mode = "eco"

# Hide the small stuff, and only call "stale" what is a month old.
min_size = "50MB"
stale_after = "30d"

# Keep two versions of versioned AI tool CLIs.
keep_latest = 2

# Not interested in these categories.
disabled_categories = ["containers", "langs"]

# A build output folder specific to your projects.
extra_artifacts = ["tmp-build"]
```

## Keys

| Key | Type | Default | Summary |
| --- | --- | --- | --- |
| [`roots`](#roots) | list of paths | auto-detected | Folders scanned for projects. |
| [`worktree_roots`](#worktree_roots) | list of paths | `[]` | Extra folders where tools create git worktrees. |
| [`exclude`](#exclude) | list of paths | `[]` | Never scanned, never cleaned. |
| [`protect`](#protect) | list of paths | `[]` | Never cleaned, in addition to the built-in list. |
| [`max_depth`](#max_depth) | integer | `8` | Depth of the project scan below each root. |
| [`scan_mode`](#scan_mode) | `eco` or `fast` | `"eco"` | Resource profile shared by scanners and the analyzer. |
| [`min_size`](#min_size) | size | `"1MB"` | Hide smaller items in lists. |
| [`stale_after`](#stale_after) | age | `"14d"` | When an unused item becomes stale. |
| [`keep_latest`](#keep_latest) | integer | `1` | Newest versions of versioned installs kept out of smart select. |
| [`disabled_categories`](#disabled_categories) | list of categories | `[]` | Categories skipped entirely. |
| [`use_trash`](#use_trash) | boolean | `false` | Move to the Trash instead of deleting. |
| [`extra_artifacts`](#extra_artifacts) | list of names | `[]` | More project artifact folder names. |

Command-line flags take precedence over the file: `--scan-mode` replaces `scan_mode`, `--root` replaces `roots` for the project artifacts scan, `--min-size` replaces `min_size`, `--trash` turns Trash mode on even when `use_trash = false`, and `--trash=false` turns it off when `use_trash = true`.

### `scan_mode`

The scan resource profile. `eco` is the default; `fast` favours throughput. It applies to the dashboard, `scan`, scans before cleaning, `analyze` and `doctor` (including `--no-scan`, which still measures the Trash).

`eco` gives other applications more room and can take substantially longer, especially on the first scan. These are concurrency and scheduling limits, not a guaranteed CPU percentage. Command slots count tools launched directly by lu-cleaner, not every descendant those tools may create. `--dry-run` prevents deletion; it still performs the same discovery and safety checks. Use `--scan-mode` to choose the resource profile independently.

```toml
scan_mode = "eco"
```

```bash
lu-cleaner scan --scan-mode fast       # override the file for this invocation
lu-cleaner config show --scan-mode eco # inspect effective limits without starting a scan
```

| Limit | `eco` | `fast` |
| --- | --- | --- |
| Shared concurrent I/O operations | 2 | 8 |
| Concurrent inspection commands | 1 | 4 |
| Prefetch jobs per sizing pool | 1 | 4 |
| Entries per read batch | 256 | 256 |
| Artificial delay after I/O | None | None |
| Go CPU parallelism | Current value, capped at 2 | Inherited |
| macOS scheduling priority | Background for parent and scans; eligible Git cleanup child described below | Inherited |

Worktrees are still removed one at a time. On supported macOS builds, `eco` can remove
lu-cleaner's own CPU background request from the `git worktree remove` child while keeping
the parent, scan and safety checks in background. Git uses utility disk I/O or retains
an identifiable stricter throttle policy. Externally imposed restrictions remain active.
Fast mode, an already-background process, unsupported builds and unverified policy states
keep inherited priorities. macOS does not expose every explicit policy choice, so this
preserves the restrictive constraints that can be identified rather than promising a
complete restoration of hidden policy state. A failed policy change stops before Git;
an already-started cleanup is never retried automatically.

The shared limits and macOS background scheduling reduce the impact on other applications. Eco does not add fixed sleeps after reads: time spent waiting on the disk is not CPU work, and macOS already delays background work when needed. `config show --json` reports zero for `scan.pause_ms`. These controls do not guarantee a CPU percentage, a maximum slowdown for other jobs or a deadline on kernel calls.

The previous CPU setting and process priority are restored when the invocation ends. If macOS cannot change the priority, a warning is printed and the quotas still apply. Help, configuration, history, version and catalog commands do not change process priorities. `--verbose` prints the resolved limits and resource counters on stderr; scan and analyzer progress displays the active profile.

`config show` also displays the resolved `GOMAXPROCS` value and requested priority (`background` or `inherited`) without applying them. In verbose counters, `files` and `dirs` count entries walked for sizing; `cache_hits` and `cache_misses` describe memoized size requests within this invocation. Use `LU_TRACE=1` for the persistent cache's diagnostics, including its validation result as soon as it is available and native replay failures.

Wait and pause durations ending in `_cumulative` sum time across workers and can exceed the invocation's wall time. Provider durations are also printed with `--verbose`. Keep JSON and diagnostics separate:

```bash
LU_TRACE=1 lu-cleaner scan --dry-run --scan-mode eco --verbose --json >scan.json 2>scan.log
LU_WALKERS=1 lu-cleaner config show --json
```

The first scan must measure trees that are not cached. On supported macOS builds, the persistent size cache reuses complete measurements only when its filesystem history and root checks remain valid. An unavailable history, changed tree or incomplete measurement requires another walk; `LU_NO_CACHE=1` disables this cache for diagnosis. Trees that share data with others (APFS clones, hard links: a `node_modules` installed from the pnpm store or the bun cache, the store itself) are also measured again when a change in one of them may have taken shared data away, and at least once a day: what deleting them frees depends on the other copies. The cache does not make discovery or process safety checks unnecessary.

Cancellation is cooperative: Ctrl+C or SIGTERM stops quota waits, pauses and traversal loops, and joins scan workers. Process signals retain exit codes 130 and 143; a second signal exits immediately. Closing the TUI also cancels its scan work and waits for it to finish. A kernel call that is already blocked cannot be interrupted instantly by these software checks.

`LU_WALKERS=<positive integer>` overrides the shared I/O limit in either profile. It does not change command limits, prefetch, batch size, pauses or CPU settings. Invalid values are ignored, with a diagnostic only under `--verbose`. These settings control resource use; the same items and sizes are reported in both profiles.

### `roots`

Folders scanned for project artifacts (`node_modules`, `ios/Pods`, `ios/build`, `android/app/build`, `.expo`…). lu-cleaner also looks there for git repositories, to list their worktrees, and for the project files that pin a Node.js version.

```toml
roots = ["~/dev", "~/work/clients"]
```

- Folders that do not exist are ignored.
- A folder nested in another root is dropped: the outer one already covers it.
- Every root is protected as a whole: lu-cleaner cleans inside it, never the root itself nor a folder containing it.
- `lu-cleaner --root <dir>` (repeatable) and the positional arguments of `lu-cleaner artifacts <dir>…` replace `roots` for one run, **for the project artifacts scan only**: exactly those folders are scanned, without the worktree roots and the built-in extra folders. The other scanners keep your configured roots, since they read them to learn what your projects use (Node, Ruby and Android SDK versions, main repositories of worktrees). Those folders must exist, relative paths are resolved from the current directory, and `/` is refused.

#### Auto-detection

When `roots` is empty (the default), lu-cleaner uses every folder of this list that exists:

`~/local_sources`, `~/dev`, `~/Dev`, `~/Developer`, `~/Projects`, `~/projects`, `~/code`, `~/Code`, `~/src`, `~/workspace`, `~/Workspace`, `~/repos`, `~/git`, `~/github`, `~/GitHub`, `~/Documents/GitHub`, `~/Documents/Projects`, `~/Documents/dev`, `~/Sites`, `~/conductor/repos`.

A candidate is used only if its name matches exactly, including case. On a case-insensitive APFS volume, `~/Dev` and `~/dev` are the same folder, and matching the exact name prevents scanning it twice. Excluded folders are skipped.

Run `lu-cleaner config show` to see the result: the roots are listed under **Project roots**, with where they came from (`auto-detected`, `config`, `--root` or `arguments`).

:::tip
If your projects live somewhere else, such as `~/work`, set `roots` explicitly. Auto-detection only knows the folder names above.
:::

### `worktree_roots`

Extra folders where tools create git worktrees. They are added to the built-in list, never replace it:

| Built-in worktree root | Created by |
| --- | --- |
| `~/.codex/worktrees` | Codex |
| `~/.cursor/worktrees` | Cursor |
| `~/conductor/workspaces` | Conductor |
| `~/.claude/worktrees`, `~/.claude-worktrees` | Claude Code |
| `~/Library/Application Support/Claude/worktrees` | Claude desktop app |
| `~/.superset/worktrees` | Superset |
| `~/.worktrees` | Manual or other tools |

Only folders that exist are used. Each one is searched, up to four levels deep, for linked worktrees (directories whose `.git` is a file), and scanned for project artifacts like a root, unless you pass roots on the command line.

You rarely need this key. Worktrees are also found through `git worktree list` on every repository found under your roots, and in the `.claude/worktrees`, `.worktrees` and `worktrees` folders of each repository (and a `<repo>-worktrees` folder next to it). Add a folder here when a tool creates worktrees in a custom location **and** the main repositories are outside your roots.

```toml
worktree_roots = ["~/agents/worktrees"]
```

See [Clean up AI agent worktrees](/lu-cleaner/guides/ai-worktrees/).

### `exclude`

Paths lu-cleaner never looks inside and never cleans. Use it for folders that are slow to scan and hold nothing to clean (a huge archive, a mounted dataset), or that you want out of the picture entirely.

```toml
exclude = ["~/dev/legacy-monorepo", "~/datasets"]
```

Matching is by whole path components: `~/dev/legacy` excludes `~/dev/legacy/app` but not `~/dev/legacy-app`. Like APFS, it ignores case and Unicode normalization. Entries are literal paths, never patterns (`~/dev/[wip] shop` is that folder), and an entry that goes through a symlink also covers its real location. Excluded paths are also handed to the safety guard, so nothing inside them, and nothing containing them, can be deleted, and every scanner's output is filtered against them.

`lu-cleaner config show` lists the `exclude` and `protect` entries that do not exist: harmless, but often a typo.

### `protect`

Paths that are never cleaned, nor anything inside them, nor anything that contains them. They add to the built-in list of protected paths: SSH and GPG keys, cloud credentials, shell profiles, the Keychain, Mail, Messages, iCloud Drive, AI tool settings, memories and session indexes, the Android debug keystore, Finder device backups, and more. See [Safety](/lu-cleaner/concepts/safety/).

```toml
# Keep this emulator and every Xcode archive, whatever the scan says.
protect = ["~/.android/avd/Pixel_8_API_35.avd", "~/Library/Developer/Xcode/Archives"]
```

Entries follow the same rules as `exclude`: literal paths, case- and Unicode-insensitive, `~` and `$VARS` expanded, symlinks resolved. Scanners do not propose protected paths, and the safety guard refuses them at deletion time if they show up anyway.

**`exclude` or `protect`?** Both prevent deletion. `exclude` also stops lu-cleaner from reading the path at all, which speeds up scans. Use `protect` for one specific thing inside a folder that should otherwise be scanned normally, such as one emulator among many.

### `max_depth`

How many levels below each root the project scan descends. The default, `8`, covers layouts like `~/dev/clients/acme/apps/mobile/node_modules`. The worktree scanner uses the same limit when it looks for repositories under your roots.

```toml
max_depth = 10
```

A value of `0` or less means the default. A deeper scan finds more nested projects but takes longer.

### `min_size`

Items smaller than this are hidden from the dashboard, the pickers, `scan` and `doctor`.

```toml
min_size = "50MB"
```

Sizes accept decimal units by default (`500MB`, `1.5GB`, `1.5G`) and binary units with an `i` (`2GiB`). A bare number is in bytes; `"0"` shows everything. Items still being measured, and items that run a command, are never hidden.

`--min-size` overrides it for one command. `clean --yes` ignores `min_size` and cleans items of every size, unless you pass `--min-size` explicitly. This keeps a scripted cleanup like `lu-cleaner clean --yes -k node_modules` from silently leaving the small ones behind.

### `stale_after`

An item not used for longer than this is **stale**. The picker shows its age in yellow with a `stale` tag, and <span class="risk moderate">moderate</span> items become eligible for smart select once they are stale. A few moderate items are recommended by their scanner whatever their age, such as superseded versions of a tool. [Risk levels and smart select](/lu-cleaner/concepts/risk-and-smart-select/) explains the rules.

```toml
stale_after = "30d"
```

Ages accept `h` (hours), `d` (days), `w` (weeks), `m` (months of 30 days) and `y` (years); a bare number means days. Examples: `"12h"`, `"14d"`, `"2w"`, `"6m"`, `"1y"`. The same format is used by `--older-than`.

### `keep_latest`

How many of the most recent versions to keep for versioned installs, besides the ones that are active, pinned or running. The kept versions are never recommended by smart select (some are not listed at all). Default `1`, minimum `1`.

```toml
keep_latest = 2
```

`keep_latest` applies to:

- AI tool versions: Claude Code (standalone, and the copies bundled by the Claude desktop app and by Conductor), cursor-agent, the Cursor `origin` CLI, Conductor's bundled agents, GitHub Copilot CLI, vibe-kanban;
- Android SDK packages (NDK, build-tools, platforms, CMake, sources), JetBrains IDEs and Android Studio;
- catalog entries that keep their newest copies (Puppeteer and Cypress browsers, Kotlin/Native, Skiko): it raises their own count;
- Node.js versions, per version manager;
- iOS simulator runtimes, per platform.

Gradle is not versioned this way. Other rules still apply on top: for example, a Node.js version is never recommended while it is a default, pinned by a project, on your `PATH` or running. See [Scanners](/lu-cleaner/reference/scanners/).

### `disabled_categories`

Categories skipped entirely: their scanners do not run unless another enabled category needs them, and their items are never listed or cleaned.

```toml
disabled_categories = ["containers", "langs", "system"]
```

Valid names are `worktrees`, `artifacts`, `simulators`, `xcode`, `android`, `ai`, `js`, `ide`, `containers`, `langs` and `system`. A tool name (such as `docker`, `cursor` or `node_modules`) disables the whole category it belongs to. An unknown name prints a warning and is ignored. See [Categories](/lu-cleaner/concepts/categories/).

A disabled category passed to `-c` is ignored. When every category you pass is disabled, for example `-c containers` with the configuration above, the command fails with an error that points back to this key.

### `use_trash`

Move items to `~/.Trash` instead of deleting them:

```toml
use_trash = true
```

It is the same as passing `--trash` to every command, and the picker starts in Trash mode (press `t` to switch back to delete mode for the session); `--trash=false` turns it off for one command. Only files and folders are moved to the Trash: worktree removals and commands such as `xcrun simctl delete <UDID>` would delete permanently, so they are skipped, and so are items already in the Trash.

:::caution
Moving to the Trash frees **nothing** until you empty it, and the default is `false` for that reason. Summaries and the history count what was moved to the Trash apart from what was freed. The safety of lu-cleaner does not rely on the Trash: use `--dry-run` and the confirmation dialog to check what will be removed.
:::

### `extra_artifacts`

More directory names to treat as project artifacts, in addition to the built-in ones (`node_modules`, `Pods`, `build`, `.gradle`, `.expo`, `.next`…).

```toml
extra_artifacts = ["tmp-build", ".cache-loader"]
```

- Names only: a value containing `/` is ignored, and so are names that are too generic to be safe: `src`, `source`, `app`, `apps`, `lib`, `packages`, `ios`, `android`, `.git`.
- Matches are listed in **Project artifacts** with the kind `extra-artifact` and the risk <span class="risk moderate">moderate</span>.
- Inside a git repository, a folder only matches if git ignores it, so a tracked folder that happens to have the same name is never proposed. Outside git, any folder with that name matches.

To clean only these: `lu-cleaner clean --yes -k extra-artifact --dry-run`.

## Environment variables

### lu-cleaner

| Variable | Effect |
| --- | --- |
| `LU_CLEANER_CONFIG` | Full path of the configuration file. Takes precedence over `XDG_CONFIG_HOME`. |
| `XDG_CONFIG_HOME` | The configuration file is `$XDG_CONFIG_HOME/lu-cleaner/config.toml`. Default: `~/.config`. |
| `XDG_STATE_HOME` | The history is `$XDG_STATE_HOME/lu-cleaner/history.jsonl`. Default: `~/.local/state`. |
| `NO_COLOR` | Any non-empty value disables colors, in command output and in the interactive screens (same as `--no-color`). `TERM=dumb` also disables them in command output. |
| `VISUAL`, `EDITOR` | Editor used by `lu-cleaner config edit`, `VISUAL` first. Without either, the file opens with `open -t`. |
| `TMPDIR` | Your per-user temporary folder. Caches in it (Metro, Jest, Xcode tools…) are scanned, and the safety guard allows deletions inside your per-user temporary area only when `TMPDIR` is private to you: a shared folder such as `/tmp` never. |
| `LU_WALKERS` | Positive integer overriding the shared concurrent I/O limit for discovery and sizing. Default: 2 in `eco`, 8 in `fast`. Invalid values keep the profile default, with a diagnostic under `--verbose`. |
| `LU_NO_BULK` | Any non-empty value measures sizes with one `lstat` call per entry instead of the macOS `getattrlistbulk` bulk call. Slower: only useful to troubleshoot a size difference. |

### Tool locations

Scanners follow the standard variables of the tools they inspect, so relocated installs are found:

| Ecosystem | Variables |
| --- | --- |
| Android | `ANDROID_HOME`, `ANDROID_SDK_ROOT`, `ANDROID_AVD_HOME`, `ANDROID_USER_HOME`, `ANDROID_EMULATOR_HOME`, `ANDROID_PREFS_ROOT`, `GRADLE_USER_HOME`, `JAVA_HOME` |
| Node.js versions | `NVM_DIR`, `FNM_DIR`, `FNM_MULTISHELL_PATH`, `VOLTA_HOME`, `ASDF_DATA_DIR`, `MISE_DATA_DIR`, `MISE_CONFIG_DIR`, `MISE_GLOBAL_CONFIG_FILE` |
| Package managers | `NPM_CONFIG_CACHE`, `NPM_CONFIG_PREFIX` (and their lowercase `npm_config_*` forms), `PNPM_HOME`, `YARN_GLOBAL_FOLDER`, `PLAYWRIGHT_BROWSERS_PATH` |
| AI models | `OLLAMA_MODELS`, `HF_HOME`, `HF_HUB_CACHE` |
| Other toolchains | `RUSTUP_HOME`, `RBENV_ROOT` |
| XDG | `XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_RUNTIME_DIR`, `XDG_CONFIG_HOME` |

GUI apps and AI agents often run without your shell environment. For the Android variables, lu-cleaner therefore also reads simple `export` lines from `~/.zshenv`, `~/.zprofile`, `~/.zshrc`, `~/.bash_profile`, `~/.bashrc` and `~/.profile`.

## See also

- [`lu-cleaner config`](/lu-cleaner/reference/commands/config/) and its subcommands.
- [How it works](/lu-cleaner/concepts/how-it-works/): how roots feed the scanners.
- [Safety](/lu-cleaner/concepts/safety/): the built-in protected paths.
