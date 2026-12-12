//! Aggregate scan snapshots. A baseline is never an input to cleanup.
use crate::{
    config::{Settings, CATEGORIES},
    model::human,
    scan::Report,
};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

const SCHEMA: u32 = 1;
const MAX_BYTES: u64 = 1 << 20;
type Totals = BTreeMap<String, u64>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    schema: u32,
    generated_at: DateTime<Utc>,
    scope: String,
    size: u64,
    by_category: Totals,
    deep: Option<Totals>,
    partial: bool,
}

fn paths(v: &[PathBuf]) -> BTreeSet<&[u8]> {
    v.iter().map(|p| p.as_os_str().as_bytes()).collect()
}

fn open(path: &Path, write: bool) -> Result<File> {
    for parent in path
        .ancestors()
        .skip(1)
        .filter(|p| !p.as_os_str().is_empty())
    {
        ensure!(
            crate::guard::real_dir(parent),
            "invalid snapshot directory or symlink"
        );
    }
    if !write {
        ensure!(
            path.symlink_metadata()?.is_file(),
            "expected a regular snapshot file"
        );
    }
    #[cfg(target_os = "macos")]
    let flags = libc::O_NOFOLLOW_ANY;
    #[cfg(not(target_os = "macos"))]
    let flags = libc::O_NOFOLLOW;
    Ok(OpenOptions::new()
        .read(!write)
        .write(write)
        .create_new(write)
        .mode(0o600)
        .custom_flags(flags | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?)
}

// Hash the requested scope, not the set of projects that happened to exist.
// Sorting filters makes equivalent command lines comparable across runs.
fn scope(s: &Settings, thresholds: Option<(u64, u64)>) -> Result<String> {
    let cfg = &s.cfg;
    let configured = |roots: &[PathBuf]| {
        roots
            .iter()
            .map(|p| {
                crate::config::resolve(p, &s.home)
                    .into_os_string()
                    .into_encoded_bytes()
            })
            .collect::<BTreeSet<_>>()
    };
    let inputs = (
        s.home.as_os_str().as_bytes(),
        s.explicit.then(|| paths(&s.roots)),
        configured(&cfg.roots),
        configured(&cfg.worktree_roots),
        paths(&s.exclude),
        paths(&s.protect),
        s.cats.iter().collect::<BTreeSet<_>>(),
        s.disabled.iter().collect::<BTreeSet<_>>(),
        s.kinds.iter().collect::<BTreeSet<_>>(),
        cfg.extra_artifacts.iter().collect::<BTreeSet<_>>(),
        (
            s.age,
            s.min,
            s.risk,
            s.smart,
            s.stale,
            cfg.max_depth,
            cfg.keep_latest,
        ),
        thresholds,
    );
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&inputs)?)
    ))
}

impl Snapshot {
    fn capture(report: &Report, settings: &Settings, totals: &Value) -> Result<Self> {
        let inventory = report.deep.as_ref();
        let mut kinds = Totals::new();
        if let Some(inv) = inventory {
            for f in &inv.findings {
                let bytes = kinds.entry(f.kind.clone()).or_default();
                *bytes = bytes.checked_add(f.size).context("deep size overflow")?;
            }
        }
        let current = Self {
            schema: SCHEMA,
            generated_at: Utc::now(),
            scope: scope(
                settings,
                inventory.map(|i| (i.file_threshold, i.duplicate_threshold)),
            )?,
            size: totals["size"].as_u64().context("missing scan total")?,
            by_category: Totals::deserialize(&totals["by_category"])?,
            deep: inventory.map(|_| kinds),
            partial: !report.errors.is_empty() || inventory.is_some_and(|i| i.unreadable > 0),
        };
        current.validate()?;
        Ok(current)
    }

    fn validate(&self) -> Result<()> {
        ensure!(self.schema == SCHEMA, "unsupported snapshot schema");
        ensure!(
            self.by_category
                .keys()
                .all(|k| CATEGORIES.iter().any(|(id, _)| *id == k))
                && self
                    .deep
                    .iter()
                    .flat_map(|m| m.keys())
                    .all(|k| (1..=80).contains(&k.len())
                        && k.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))),
            "invalid snapshot category or finding kind"
        );
        // All changes must fit in the signed byte count exposed by --json.
        ensure!(
            std::iter::once(&self.size)
                .chain(self.by_category.values())
                .chain(self.deep.iter().flat_map(|m| m.values()))
                .all(|&n| n <= i64::MAX as u64),
            "snapshot size out of range"
        );
        Ok(())
    }

    fn load(path: &Path) -> Result<Self> {
        let file = open(path, false)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= MAX_BYTES,
            "invalid or oversized snapshot"
        );
        let mut data = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut data)?;
        let stamp = |m: &std::fs::Metadata| (m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec());
        ensure!(
            data.len() as u64 == meta.len() && stamp(&meta) == stamp(&path.symlink_metadata()?),
            "snapshot changed during read"
        );
        let old: Self = serde_json::from_slice(&data)?;
        old.validate()?;
        Ok(old)
    }

    fn save(&self, path: &Path) -> Result<()> {
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        ensure!(bytes.len() as u64 <= MAX_BYTES, "oversized snapshot");
        let mut file = open(path, true)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    }

    fn compare(&self, old: &Self) -> Result<Value> {
        ensure!(
            self.scope == old.scope && self.deep.is_some() == old.deep.is_some(),
            "snapshot scope differs: use the same roots, filters and deep scan settings"
        );
        let deep = match (&old.deep, &self.deep) {
            (Some(before), Some(after)) => rows("kind", before, after),
            _ => Vec::new(),
        };
        Ok(json!({
            "before": old.size, "after": self.size, "delta": self.size as i64 - old.size as i64,
            "categories": rows("category", &old.by_category, &self.by_category),
            "deep": deep, "partial": self.partial || old.partial,
        }))
    }
}

fn rows(key: &str, old: &Totals, new: &Totals) -> Vec<Value> {
    let names: BTreeSet<_> = old.keys().chain(new.keys()).collect();
    names.into_iter().map(|name| {
        let before = old.get(name).copied().unwrap_or_default();
        let after = new.get(name).copied().unwrap_or_default();
        json!({key: name, "before": before, "after": after, "delta": after as i64 - before as i64})
    }).collect()
}

pub fn run(
    report: &Report,
    settings: &Settings,
    totals: &Value,
    save: Option<&Path>,
    compare: Option<&Path>,
) -> Result<Option<Value>> {
    if save.is_none() && compare.is_none() {
        return Ok(None);
    }
    let current = Snapshot::capture(report, settings, totals)?;
    let diff = compare
        .map(|path| {
            let old = Snapshot::load(path)
                .with_context(|| format!("read snapshot {}", path.display()))?;
            current.compare(&old)
        })
        .transpose()?;
    if let Some(path) = save {
        current
            .save(path)
            .with_context(|| format!("create snapshot {}", path.display()))?;
    }
    Ok(diff)
}

pub fn display(diff: &Value) {
    fn line(label: &str, change: &Value) {
        let delta = change["delta"].as_i64().unwrap();
        let sign = match delta.signum() {
            -1 => "-",
            1 => "+",
            _ => "",
        };
        println!(
            "{label:<26} {:>12} → {:>12}   {sign}{}",
            human(change["before"].as_u64().unwrap()),
            human(change["after"].as_u64().unwrap()),
            human(delta.unsigned_abs())
        );
    }
    println!("Snapshot comparison");
    if diff["partial"] == true {
        println!("Warning: at least one scan was incomplete.");
    }
    line("Reclaimable", diff);
    for row in diff["categories"].as_array().unwrap() {
        line(crate::config::title(row["category"].as_str().unwrap()), row);
    }
    let kinds = diff["deep"].as_array().unwrap();
    if !kinds.is_empty() {
        println!("Deep findings (read-only, may overlap)");
        for row in kinds {
            line(row["kind"].as_str().unwrap(), row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        ffi::CString,
        fs,
        os::unix::fs::{symlink, PermissionsExt},
    };

    fn sample() -> Snapshot {
        Snapshot {
            schema: SCHEMA,
            generated_at: Utc::now(),
            scope: "a".repeat(64),
            size: 15,
            by_category: Totals::from([("android".into(), 15)]),
            deep: Some(Totals::from([("duplicate".into(), 1024)])),
            partial: false,
        }
    }

    #[test]
    fn additions_and_removals_keep_deep_bytes_separate() {
        let mut current = sample();
        current.size = 10;
        current.by_category = Totals::from([("artifacts".into(), 10)]);
        current.deep = Some(Totals::new());
        current.partial = true;
        let diff = current.compare(&sample()).unwrap();
        assert_eq!(diff["delta"], -5);
        assert_eq!(
            diff["categories"][0],
            json!({"category":"android","before":15,"after":0,"delta":-15})
        );
        assert_eq!(diff["categories"][1]["delta"], 10);
        assert_eq!(diff["deep"][0]["kind"], "duplicate");
        assert_eq!(diff["deep"][0]["delta"], -1024);
        assert_eq!(diff["partial"], true);
        current.scope = "b".repeat(64);
        assert!(current.compare(&sample()).is_err());
    }

    #[test]
    fn private_file_rejects_replacement_links_fifo_and_oversize() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("baseline");
        sample().save(&file).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert!(sample().save(&file).is_err());
        assert_eq!(Snapshot::load(&file).unwrap().size, 15);
        let link = root.join("link");
        symlink(&file, &link).unwrap();
        assert!(Snapshot::load(&link).is_err());
        assert!(sample().save(&link).is_err());
        let fifo = root.join("fifo");
        let name = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(Snapshot::load(&fifo).is_err());
        fs::write(&file, vec![b' '; MAX_BYTES as usize + 1]).unwrap();
        assert!(Snapshot::load(&file).is_err());
        let mut old = sample();
        old.schema += 1;
        fs::write(&file, serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(Snapshot::load(&file).is_err());
    }
}
