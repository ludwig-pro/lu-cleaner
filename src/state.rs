use crate::{
    cli::{Cli, DiagCmd, VERSION},
    config::state,
    model::human,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
pub fn private(dir: &Path) -> Result<()> {
    if !dir.try_exists()? {
        let existing = dir
            .ancestors()
            .find(|p| p.symlink_metadata().is_ok())
            .context("no state parent")?;
        ensure!(crate::guard::no_links(existing), "unsafe state parent");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?
    }
    let m = dir.symlink_metadata()?;
    ensure!(
        m.is_dir()
            && m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o022 == 0
            && crate::guard::no_links(dir),
        "unsafe state directory"
    );
    Ok(())
}
pub(crate) fn open(p: &Path, append: bool) -> Result<fs::File> {
    let f = fs::OpenOptions::new()
        .read(true)
        .append(append)
        .create(append)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(p)?;
    let st = f.metadata()?;
    ensure!(
        st.is_file()
            && st.uid() == unsafe { libc::geteuid() }
            && st.nlink() == 1
            && st.mode() & 0o077 == 0,
        "unsafe state file"
    );
    Ok(f)
}
pub fn store(file: &Path, v: &impl serde::Serialize) -> Result<()> {
    let dir = file.parent().context("state parent")?;
    private(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    // Buffer JSON to avoid a write syscall per key in large scan snapshots.
    {
        let mut writer = std::io::BufWriter::new(&mut tmp);
        serde_json::to_writer(&mut writer, v)?;
        writer.flush()?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(file)?;
    Ok(())
}
const MAX_HISTORY: u64 = 5 * 1024 * 1024;
pub fn append(home: &Path, entry: &Value) -> Result<()> {
    let dir = state(home);
    private(&dir)?;
    let mut line = serde_json::to_vec(entry)?;
    line.push(b'\n');
    ensure!(line.len() as u64 <= MAX_HISTORY, "history entry too large");
    let lock = open(&dir.join("history.lock"), true)?;
    lock.lock()?;
    let path = dir.join("history.jsonl");
    let mut f = open(&path, true)?;
    if f.metadata()?.len().saturating_add(line.len() as u64) > MAX_HISTORY {
        let prev = dir.join("history.previous.jsonl");
        if prev.symlink_metadata().is_ok() {
            open(&prev, false)?;
        }
        fs::rename(&path, prev)?;
        f = open(&path, true)?;
    }
    f.write_all(&line)?;
    Ok(())
}
// Keep the original validated lines for newest-first output. A full export
// otherwise holds every parsed object and another copy in the JSON envelope.
struct HistoryRow(Box<str>);

impl serde::Serialize for HistoryRow {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Reparse one row at a time to preserve pretty printing, key order
        // and unknown fields without reopening a possibly rotated file.
        let row: Value = serde_json::from_str(&self.0).map_err(serde::ser::Error::custom)?;
        row.serialize(serializer)
    }
}

#[derive(serde::Serialize)]
struct History {
    entries: std::collections::VecDeque<HistoryRow>,
    freed: u64,
    path: PathBuf,
    total: usize,
    trashed: u64,
}

pub fn history(home: &Path, c: &Cli, limit: usize) -> Result<()> {
    let dir = state(home);
    let p = dir.join("history.jsonl");
    let mut rows = std::collections::VecDeque::new();
    let (mut total, mut freed, mut trashed) = (0, 0, 0);
    for path in [dir.join("history.previous.jsonl"), p.clone()] {
        if !path.try_exists()? {
            continue;
        }
        private(&dir)?;
        for l in BufReader::new(open(&path, false)?.take(MAX_HISTORY)).lines() {
            let line = l?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v["method"] == "trash" && v["status"] == "done" {
                trashed += v["size"].as_u64().unwrap_or(0)
            } else {
                freed += v["freed"].as_u64().unwrap_or(0)
            }
            total += 1;
            rows.push_front(HistoryRow(line.into_boxed_str()));
            if limit != 0 && rows.len() > limit {
                rows.pop_back();
            }
        }
    }
    if c.json {
        return crate::output(&History {
            entries: rows,
            freed,
            path: p,
            total,
            trashed,
        });
    }
    for row in rows {
        let v: Value = serde_json::from_str(&row.0)?;
        let reason = v["message"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| format!("  {}", crate::safe(s)))
            .unwrap_or_default();
        println!(
            "{}  {}  {:>10}  {}{reason}",
            v["time"],
            v["status"],
            human(v["size"].as_u64().unwrap_or(0)),
            crate::safe(v["name"].as_str().unwrap_or_default())
        )
    }
    println!(
        "{total} entries · {} freed · {} trashed",
        human(freed),
        human(trashed)
    );
    Ok(())
}
const NOTICE: &str = "2026-10-03.2";
#[derive(Clone)]
struct Recipient {
    key: String,
    host: String,
    project: String,
    digest: String,
}
fn recipient() -> Option<Recipient> {
    let dsn = std::env::var("LU_DIAGNOSTICS_DSN")
        .ok()
        .or_else(|| option_env!("LU_DIAGNOSTICS_DSN").map(str::to_owned))?;
    let (key, rest) = dsn.strip_prefix("https://")?.split_once('@')?;
    let (host, project) = rest.split_once('/')?;
    if key.is_empty()
        || host.is_empty()
        || project.is_empty()
        || !key.bytes().all(|b| b.is_ascii_alphanumeric())
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        || !project.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(Recipient {
        key: key.into(),
        host: host.into(),
        project: project.into(),
        digest: format!("{:x}", Sha256::digest(&dsn)),
    })
}
fn consent(dir: &Path) -> Result<Value> {
    let p = dir.join("consent.json");
    if !p.try_exists()? {
        return Ok(Value::Null);
    }
    private(dir)?;
    Ok(serde_json::from_reader(open(&p, false)?.take(4096))?)
}
fn authorized(v: &Value, r: &Recipient) -> bool {
    v["decision"] == "granted" && v["notice"] == NOTICE && v["target"] == r.digest
}
fn consent_lock(dir: &Path) -> Result<fs::File> {
    private(dir)?;
    open(&dir.join("consent.lock"), true)
}
fn expire(dir: &Path) -> Result<()> {
    let p = dir.join("last-report.json");
    if p.try_exists()? {
        private(dir)?;
        if open(&p, false)?
            .metadata()?
            .modified()?
            .elapsed()
            .unwrap_or_default()
            > Duration::from_secs(604800)
        {
            fs::remove_file(p)?
        }
    }
    Ok(())
}
pub fn diagnostics(home: &Path, c: &Cli, cmd: &DiagCmd) -> Result<()> {
    let dir = state(home).join("diagnostics");
    let r = recipient();
    let host = r.as_ref().map_or("not configured", |r| r.host.as_str());
    expire(&dir)?;
    match cmd {
        DiagCmd::Status => {
            let v = consent(&dir)?;
            let decision = v["decision"].as_str().unwrap_or("undecided");
            let enabled = r.as_ref().is_some_and(|r| authorized(&v, r));
            if c.json {
                return crate::output(
                    &json!({"enabled":enabled,"decision":decision,"notice":NOTICE,"destination":host}),
                );
            }
            println!("Technical reports enabled: {enabled}\nConsent: {decision}\nRecipient: {host}\nNotice: {NOTICE}")
        }
        DiagCmd::Export => {
            let file = open(&dir.join("last-report.json"), false)
                .context("no recent local error report")?;
            crate::output(&serde_json::from_reader::<_, Value>(file.take(65536))?)?;
        }
        DiagCmd::Enable { .. } | DiagCmd::Disable => {
            let mut yes = false;
            if let DiagCmd::Enable { accept_notice } = cmd {
                eprintln!(
                    "{}\nDestination: {host}",
                    include_str!("../data/notice.txt")
                );
                ensure!(r.is_some(), "configure a public HTTPS Sentry DSN first");
                if let Some(notice) = accept_notice {
                    ensure!(notice == NOTICE, "notice must be {NOTICE}");
                    yes = true
                } else if crate::interactive() && !c.json {
                    eprint!("Enable technical reports? [y/N] ");
                    let mut answer = String::new();
                    ensure!(
                        std::io::stdin().read_line(&mut answer)? > 0 && !crate::cancelled(),
                        "no answer received"
                    );
                    yes = matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
                } else {
                    bail!("explicit consent required with --accept-notice {NOTICE}")
                }
            }
            let lock = consent_lock(&dir)?;
            lock.lock()?;
            store(
                &dir.join("consent.json"),
                &json!({"decision":if yes{"granted"}else{"declined"},"notice":NOTICE,"target":r.as_ref().map_or("",|r|r.digest.as_str()),"updated":chrono::Utc::now()}),
            )?;
            if !yes && dir.join("last-report.json").try_exists()? {
                fs::remove_file(dir.join("last-report.json"))?
            }
            drop(lock);
            if c.json {
                return crate::output(&json!({"enabled":yes}));
            }
            println!("Technical reports enabled: {yes}");
        }
    }
    Ok(())
}
#[derive(Clone)]
pub struct Reporter {
    dir: PathBuf,
    recipient: Recipient,
    command: &'static str,
    mode: &'static str,
}

pub fn start(home: &Path, c: &Cli, s: &crate::config::Settings) -> Result<Option<Reporter>> {
    let Some(r) = recipient() else {
        return Ok(None);
    };
    let dir = state(home).join("diagnostics");
    expire(&dir)?;
    let old = consent(&dir)?;
    if c.picker()
        && std::io::IsTerminal::is_terminal(&std::io::stderr())
        && !c.dry_run
        && old["decision"] != "declined"
        && !authorized(&old, &r)
    {
        diagnostics(
            home,
            c,
            &DiagCmd::Enable {
                accept_notice: None,
            },
        )?;
    }
    if !authorized(&consent(&dir)?, &r) {
        return Ok(None);
    }
    let command = match c.cmd {
        Some(crate::cli::Cmd::Artifacts { .. }) => "artifacts",
        Some(crate::cli::Cmd::Worktrees(_)) => "worktrees",
        Some(crate::cli::Cmd::Devices(_)) => "devices",
        Some(crate::cli::Cmd::Clean { .. }) => "clean",
        Some(crate::cli::Cmd::Analyze { .. }) => "analyze",
        Some(crate::cli::Cmd::Doctor { .. }) => "doctor",
        None if c.picker() || c.cleaning() => "clean",
        _ => "scan",
    };
    let reporter = Reporter {
        dir,
        recipient: r,
        command,
        mode: if s.eco { "eco" } else { "fast" },
    };
    let hook = reporter.clone();
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        original(info);
        hook.report(Fault::Panic);
    }));
    Ok(Some(reporter))
}

// Only fixed codes cross the diagnostics boundary. Never pass an item, its
// paths, the underlying error or a panic payload to the reporter.
pub enum Fault {
    Panic,
    CleanupFailed,
}

impl Reporter {
    fn enabled(&self) -> bool {
        !crate::cancelled() && consent(&self.dir).is_ok_and(|v| authorized(&v, &self.recipient))
    }

    fn save(&self, fault: Fault) -> Option<Value> {
        // Never recreate a report cleared by a concurrent disable, or block
        // a panic hook waiting for a consent change to finish.
        let lock = consent_lock(&self.dir).ok()?;
        lock.try_lock().ok()?;
        if !self.enabled() {
            return None;
        }
        let (component, code) = match fault {
            Fault::Panic => ("cli", "internal_panic"),
            Fault::CleanupFailed => ("clean", "cleanup_failed"),
        };
        let mut id = [0; 16];
        getrandom::fill(&mut id).ok()?;
        let report = json!({
            "event_id": format!("{:032x}", u128::from_be_bytes(id)),
            "level": "error",
            "platform": "native",
            "release": VERSION,
            "message": code,
            "tags": {
                "command": self.command, "mode": self.mode,
                "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
                "component": component, "error_code": code, "notice": NOTICE
            }
        });
        store(&self.dir.join("last-report.json"), &report).ok()?;
        Some(report)
    }

    pub fn report(&self, fault: Fault) {
        let Some(report) = self.save(fault) else {
            return;
        };
        if !self.enabled() {
            return;
        }
        let r = &self.recipient;
        let url = format!(
            "https://{}/api/{}/store/?sentry_version=7&sentry_key={}",
            r.host, r.project, r.key
        );
        let _ = crate::system::run(
            std::process::Command::new("/usr/bin/curl").args([
                "-q",
                "--silent",
                "--max-time",
                "2",
                "--header",
                "Content-Type: application/json",
                "--data-binary",
                &report.to_string(),
                &url,
            ]),
            3,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_report_is_sanitized_and_rechecks_consent() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().canonicalize().unwrap().join("diagnostics");
        let reporter = Reporter {
            dir: dir.clone(),
            recipient: Recipient {
                key: "privatekey".into(),
                host: "example.invalid".into(),
                project: "123".into(),
                digest: "recipient".into(),
            },
            command: "clean",
            mode: "eco",
        };
        let path = dir.join("last-report.json");
        let grant = |decision: &str, notice: &str, target: &str| {
            store(
                &dir.join("consent.json"),
                &json!({"decision": decision, "notice": notice, "target": target}),
            )
            .unwrap();
        };
        assert!(reporter.save(Fault::CleanupFailed).is_none());
        grant("granted", NOTICE, "different");
        assert!(reporter.save(Fault::CleanupFailed).is_none());
        grant("granted", "expired", "recipient");
        assert!(reporter.save(Fault::CleanupFailed).is_none());
        assert!(!path.exists());

        grant("granted", NOTICE, "recipient");
        let changing = consent_lock(&dir).unwrap();
        changing.lock().unwrap();
        assert!(reporter.save(Fault::CleanupFailed).is_none());
        drop(changing);
        // A parallel test can spawn a child that inherits a locked descriptor
        // until exec. Wait out that previous lock before expecting a save to
        // succeed. The contended case above must still return immediately.
        let save_uncontended = |fault| {
            let previous = consent_lock(&dir).unwrap();
            previous.lock().unwrap();
            previous.unlock().unwrap();
            reporter.save(fault).unwrap()
        };
        let panic = save_uncontended(Fault::Panic);
        assert_eq!(panic["message"], "internal_panic");
        let report = save_uncontended(Fault::CleanupFailed);
        let id = report["event_id"].as_str().unwrap();
        assert_eq!(id.len(), 32);
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(panic["event_id"], id);
        let stored: Value = serde_json::from_reader(open(&path, false).unwrap()).unwrap();
        assert_eq!(stored, report);
        assert_eq!(
            report,
            json!({
                "event_id": id, "level": "error", "platform": "native", "release": VERSION,
                "message": "cleanup_failed",
                "tags": {
                    "command": "clean", "mode": "eco", "component": "clean",
                    "error_code": "cleanup_failed", "notice": NOTICE,
                    "os": std::env::consts::OS, "arch": std::env::consts::ARCH
                }
            })
        );
        grant("declined", NOTICE, "recipient");
        assert!(reporter.save(Fault::CleanupFailed).is_none());
    }
}
