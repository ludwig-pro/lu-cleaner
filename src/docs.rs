use crate::{catalog, cli::Cli, config::CATEGORIES};
use anyhow::{Context, Result};
use clap::{Command, CommandFactory};
use serde_json::Value;
use std::{fmt::Write, fs, path::Path};

fn command(cmd: &Command, name: &str, order: &mut usize, data: &Value, dir: &Path) -> Result<()> {
    let key = if name.is_empty() {
        "lu-cleaner".into()
    } else {
        name.replace(' ', "-")
    };
    let label = if name.is_empty() { "lu-cleaner" } else { name };
    let title = if name.is_empty() {
        "lu-cleaner".into()
    } else {
        format!("lu-cleaner {name}")
    };
    let entry = &data[&key];
    let desc = entry["description"]
        .as_str()
        .context("missing command description")?;
    let body = entry["body"].as_str().context("missing command help")?;
    *order += 1;
    let mut page=format!("---\ntitle: {title:?}\ndescription: {desc:?}\nsidebar:\n  order: {order}\n  label: {label:?}\n---\n\n:::note[Generated]\nThis page is generated from the CLI itself (`make docs`). Do not edit it by hand.\n:::\n\n{body}\n");
    for global in [false, true] {
        let mut flags: Vec<_> = cmd
            .get_arguments()
            .filter(|a| {
                a.get_long().is_some()
                    && !a.is_hide_set()
                    && !matches!(a.get_long(), Some("version" | "help"))
                    && a.is_global_set() == global
            })
            .collect();
        if flags.is_empty() {
            continue;
        }
        flags.sort_by_key(|a| a.get_long());
        let heading = if global && !name.is_empty() {
            "Global options"
        } else {
            "Options"
        };
        write!(
            page,
            "\n## {heading}\n\n| Flag | Type | Default | Description |\n|---|---|---|---|\n"
        )?;
        for arg in flags {
            let flag = arg.get_long().unwrap();
            let short = arg
                .get_short()
                .map(|x| format!("`-{x}`, "))
                .unwrap_or_default();
            let typ = if !arg.get_action().takes_values() || flag == "trash" {
                ""
            } else if matches!(arg.get_action(), clap::ArgAction::Append) {
                "repeatable"
            } else if matches!(flag, "top" | "limit") {
                "integer"
            } else {
                "string"
            };
            let def = if flag == "scan-mode" {
                "`fast`".into()
            } else if typ.is_empty() {
                String::new()
            } else {
                arg.get_default_values()
                    .first()
                    .map(|x| format!("`{}`", x.to_string_lossy()))
                    .unwrap_or_default()
            };
            let help = arg
                .get_help()
                .map(|h| h.to_string())
                .unwrap_or_default()
                .replace('|', "\\|");
            writeln!(page, "| {short}`--{flag}` | {typ} | {def} | {help} |")?;
        }
    }
    fs::write(dir.join(format!("{key}.md")), page)?;
    let mut subs: Vec<_> = cmd
        .get_subcommands()
        .filter(|x| !x.is_hide_set() && x.get_name() != "help")
        .collect();
    subs.sort_by_key(|x| x.get_name());
    for x in subs {
        command(
            x,
            format!("{name} {}", x.get_name()).trim(),
            order,
            data,
            dir,
        )?
    }
    Ok(())
}
const DESCRIPTIONS: [(&str, &str); 11] = [
    ("🌳", "git worktrees"),
    ("📦", "project artifacts"),
    ("📱", "simulator devices, runtimes and caches"),
    (
        "🔨",
        "DerivedData, Archives, DeviceSupport, CocoaPods, SwiftPM",
    ),
    (
        "🤖",
        "Gradle, emulators (AVD), SDK images, NDK, Android Studio",
    ),
    (
        "🧠",
        "Claude, Codex, Cursor, ChatGPT, Conductor data & caches",
    ),
    ("🟨", "npm, yarn, pnpm, bun, node versions, Metro, Expo"),
    ("🧩", "VS Code, Cursor (editor part), Zed, JetBrains caches"),
    ("🐳", "Docker, colima, OrbStack"),
    ("🧰", "Homebrew, Go, Rust, Python, Ruby"),
    ("💻", "Library caches & logs, Trash, browsers, downloads"),
];
pub fn generate(dir: &Path) -> Result<()> {
    let mut cli = Cli::command();
    cli.build();
    let pages = dir.join("commands");
    fs::create_dir_all(&pages)?;
    let data: Value = serde_json::from_str(include_str!("../data/commands.json"))?;
    let mut count = 0;
    command(&cli, "", &mut count, &data, &pages)?;
    let mut page = format!(
        r#"---
title: "Catalog of known locations"
description: "Every well-known cache, log and tool-data path lu-cleaner checks, with its risk and cleaning method."
sidebar:
  order: 1
---

:::note[Generated]
This page is generated from the catalog in the source code (`make docs`). Run `lu-cleaner catalog` to print it on your machine. `~` is your home folder and `$TMPDIR` your per-user temporary folder.
:::

These are the **static** locations. Things that need logic — git worktrees, project artifacts, simulators, emulators, node versions, AI sessions by age… — are found by dedicated scanners, described in [What gets scanned](/lu-cleaner/reference/scanners/).

**{} entries.** Risk: <span class="risk safe">safe</span> pure cache · <span class="risk moderate">moderate</span> regenerable at some cost · <span class="risk caution">caution</span> may hold data you care about · <span class="risk never">never</span> report only.

"#,
        catalog::ENTRIES.len()
    );
    for ((id, name), (icon, desc)) in CATEGORIES.into_iter().zip(DESCRIPTIONS) {
        let rows: Vec<_> = catalog::ENTRIES
            .iter()
            .filter(|x| x.category == id)
            .collect();
        if rows.is_empty() {
            continue;
        }
        write!(
            page,
            "## {icon} {name}\n\n{desc} — {} entries.\n\n",
            rows.len()
        )?;
        for e in rows {
            let risk = format!("{:?}", e.risk).to_lowercase();
            let how = if e.command.is_empty() {
                e.method.clone()
            } else {
                format!("runs `{}`", e.command.join(" "))
            };
            write!(page,"#### {}\n\n<span class=\"risk {risk}\">{risk}</span> · {how} · <code>{}</code>\n\n",e.name,e.id)?;
            for p in &e.paths {
                writeln!(page, "- `{p}`")?
            }
            write!(page, "\n{}", e.note)?;
            let mut extras = Vec::new();
            if !e.process_guard.is_empty() {
                extras.push(format!("refused while {} runs", e.process_guard.join(", ")))
            }
            if let Some(hours) = e
                .older_than
                .split('h')
                .next()
                .and_then(|v| v.parse::<usize>().ok())
            {
                extras.push(format!("only items older than {} days", hours / 24))
            }
            if e.keep_latest > 0 {
                extras.push(format!(
                    "keeps at least the {} newest (raised by keep_latest)",
                    e.keep_latest
                ))
            }
            if !extras.is_empty() {
                write!(page, " _({})_", extras.join("; "))?
            }
            page.push_str("\n\n");
        }
    }
    fs::write(dir.join("catalog.md"), page)?;
    println!(
        "Wrote {count} command pages and the catalog to {}",
        dir.display()
    );
    Ok(())
}
