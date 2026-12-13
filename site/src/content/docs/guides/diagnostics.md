---
title: Technical error reports
description: Optional, consent-based bug reports with a strictly limited technical payload.
sidebar:
  order: 10
---

Technical reports are **off by default**. They help the maintainer diagnose internal errors and Rust panics. There is no usage analytics, session replay, continuous profiling or permanent user/device identifier. Every feature works without consent.

When the interactive picker first opens with a recipient configured, the CLI asks for consent. **Enter means no.** A new notice or recipient requires fresh consent.

Automatic questions require stdin, stdout and stderr to be terminals. There is no startup dialogue with redirected streams, `--json` or `--yes`, or for help, version, configuration, history and diagnostics commands. Without a configured public DSN, there is nothing to enable and no question is asked. Ctrl-C cancels the question and command; a missing answer stays undecided. If the preference cannot be read or saved, the command continues with reporting disabled for that run.

```sh
lu-cleaner diagnostics status
lu-cleaner diagnostics enable
lu-cleaner diagnostics disable
lu-cleaner diagnostics export > lu-cleaner-report.json
```

`enable` displays the notice and recipient, then asks for an explicit affirmative answer. Enter means no. Refusal is saved. Scripts and `--json` never prompt. The cleaning `--yes` flag never gives consent to reporting. For automation, read the notice and explicitly accept its current version:

```sh
lu-cleaner diagnostics enable --accept-notice 2026-10-03.2 --json
```

A changed recipient or notice requires new consent. `disable` stops pending reports and removes the local report. It cannot recall a request already in flight or a report already received. For deletion requests, contact [contact@ludwigvantours.dev](mailto:contact@ludwigvantours.dev), including the event ID from `diagnostics export` if available. Do not post personal logs publicly.

## Official recipient

The maintainer uses the dedicated **lu-cleaner** project in the **ludwig-developer** Sentry organization. Error events are stored in its **European Union (Germany)** region. This describes event storage, not a guarantee that every kind of Sentry account or service data stays in Europe.

The project uses Error Monitoring only, with IP scrubbing and additional rules to remove derived geographic information and unsolicited user, request, extra, breadcrumb and context fields. There is no tracing, session replay, log collection or continuous profiling from lu-cleaner.

Sentry can add its own technical processing metadata, including a trace context for an individual error. The CLI sends no performance transactions or session data.

The free Developer plan provides a [30-day lookback for event details](https://sentry.io/pricing/). Aggregated issue and release metadata can remain longer: this is not a guarantee that all server data is deleted after 30 days. The latest local sanitized report expires after seven days. For a custom DSN, verify that recipient's region, retention, privacy rules and contact before consenting.

## What is included

| Included | Excluded |
| --- | --- |
| Release, OS family, architecture | Username, hostname, permanent machine ID |
| Command name, eco/fast mode, fixed component and error code | Arguments, project names, roots, Git URLs, personal paths |
| Fixed internal error code | Panic message, environment, local variables, logs |
| ID for this individual error event | File contents, SQLite data, AI conversations, cleanup history |

The HTTPS recipient sees the connection IP address. With consent, a Rust panic produces an `internal_panic` report. A cleanup with one or more failed operations produces one `cleanup_failed` report. Safety skips, dry runs and cancellations do not trigger cleanup reports. The CLI saves each report locally and attempts one upload with a two-second timeout. There is no offline queue. The local report expires after seven days on the next diagnostics access.

## Limits and failures

A sudden termination or system failure can prevent report creation. Rescan before resuming cleanup after an internal error.

Use `lu-cleaner history` to see which operations succeeded or failed and why. The history stays on your machine, even when reporting is enabled. Its JSON output includes local paths, so avoid sharing it publicly. The CLI keeps one current and one previous file of up to 5 MiB each. A failed history write produces a warning.

## Configuring the receiver

Release builds use the `LU_DIAGNOSTICS_DSN` GitHub Actions variable. Use a public Sentry key for a custom destination. Building and checking local status requires no administration token.

```sh
LU_DIAGNOSTICS_DSN='https://PUBLIC_KEY@SENTRY_HOST/PROJECT_ID' make build
./bin/lu-cleaner diagnostics status --json
```
