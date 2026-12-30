use crate::{
    cli::Risk,
    config::Settings,
    guard::{no_links, Guard},
    model::{label, Item},
    system::executable,
};
use rayon::prelude::*;
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};

pub const JSON: &str = include_str!("../data/catalog.json");
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub id: String,
    pub category: String,
    pub name: String,
    pub paths: Vec<String>,
    pub exclude: Vec<String>,
    pub risk: Risk,
    pub method: String,
    pub command: Vec<String>,
    pub requires: String,
    pub process_guard: Vec<String>,
    pub note: String,
    pub mode: String,
    pub older_than: String,
    pub keep_latest: usize,
    pub recommended: bool,
    pub min_bytes: u64,
    pub files: bool,
}
pub static ENTRIES: LazyLock<Vec<Entry>> = LazyLock::new(|| serde_json::from_str(JSON).unwrap());
pub fn audit(s: &Settings, json: bool) -> anyhow::Result<()> {
    let mut rows = Vec::new();
    let data: Vec<serde_json::Value> = serde_json::from_str(JSON)?;
    for (e, v) in ENTRIES.iter().zip(data) {
        if !s.cats.is_empty() && !s.cats.contains(&e.category)
            || !s.kinds.is_empty() && !s.kinds.iter().any(|k| e.id.contains(k))
        {
            continue;
        }
        if json {
            rows.push(v)
        } else {
            println!(
                "{:36} {:12} {:10} {}",
                e.id,
                e.category,
                v["risk"].as_str().unwrap_or_default(),
                e.paths.join(", ")
            )
        }
    }
    if json {
        crate::output(&rows)?
    }
    Ok(())
}
// Expand a component at a time. Never use a symlink as the prefix for a glob.
pub fn expand(root: &Path, pattern: &str) -> Vec<PathBuf> {
    expand_if(root, pattern, |_| true)
}

// Apply file-specific filters to the final component while its metadata
// is already in hand. Intermediate directories still pass every link and
// placeholder check, regardless of their own size or age.
pub fn expand_if(
    root: &Path,
    pattern: &str,
    accept: impl Fn(&fs::Metadata) -> bool,
) -> Vec<PathBuf> {
    let mut level = vec![root.to_owned()];
    let mut parts = pattern.split('/').peekable();
    while let Some(part) = parts.next() {
        if crate::cancelled() || part.is_empty() || part == ".." || part == "." {
            return Vec::new();
        }
        let last = parts.peek().is_none();
        let valid = |m: fs::Metadata| {
            !m.is_symlink() && !crate::walk::dataless(&m) && (!last || accept(&m))
        };
        let pattern = if part.contains(['*', '?', '[']) {
            let Ok(pat) = glob::Pattern::new(part) else {
                return Vec::new();
            };
            Some(pat)
        } else {
            None
        };
        let mut next = Vec::new();
        for dir in level {
            if let Some(pat) = &pattern {
                if let Ok(entries) = fs::read_dir(&dir) {
                    for e in entries.flatten() {
                        if pat.matches(&e.file_name().to_string_lossy())
                            && e.metadata().is_ok_and(valid)
                        {
                            next.push(e.path())
                        }
                    }
                }
            } else {
                let p = dir.join(part);
                if p.symlink_metadata().is_ok_and(valid) {
                    next.push(p)
                }
            }
        }
        level = next;
        if level.is_empty() {
            break;
        }
    }
    level
}
fn candidates(e: &Entry, s: &Settings, g: &Guard, now: i64) -> Vec<Item> {
    // Catalog risk is fixed before expansion. Reports and external commands
    // are always read-only, but the smart picker still shows manual choices.
    if e.risk > s.risk
        || (s.recommended_only
            && (!Item::can_recommend(e.risk, false)
                || matches!(e.method.as_str(), "report" | "command")))
        || !s.category(&e.category)
        || !s.kind(&e.id, "catalog")
        || (!e.requires.is_empty() && !executable(&e.requires))
    {
        return vec![];
    }
    let mut paths = Vec::new();
    let mut selected = HashSet::new();
    let age = e
        .older_than
        .split('h')
        .next()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0)
        * 3_600_000_000_000;
    let eligible = |m: &fs::Metadata| {
        (if e.files { m.is_file() } else { m.is_dir() })
            && (age <= 0 || now.saturating_sub(crate::walk::nanos(m)) >= age)
    };
    // Reject obvious misses during expansion. Retention rules still need
    // the full set of matches for ranking. Recheck survivors on fresh metadata.
    let accept = |m: &fs::Metadata| e.keep_latest > 0 || eligible(m);
    for pat in &e.paths {
        let found = if let Some(rel) = pat.strip_prefix("~/") {
            if rel.starts_with("Library/Containers/")
                || rel.starts_with("Library/Group Containers/")
            {
                continue;
            }
            expand_if(&s.home, rel, accept)
        } else if let Some(rel) = pat.strip_prefix("$TMPDIR/") {
            let Some(t) = crate::guard::temp_root(&s.home) else {
                continue;
            };
            expand_if(&t, rel, accept)
        } else {
            continue;
        };
        for p in found {
            if g.protected(&p)
                || e.exclude
                    .iter()
                    .any(|x| glob::Pattern::new(x).is_ok_and(|v| v.matches(&label(&p))))
            {
                continue;
            }
            s.progress.path(&p);
            let Ok(m) = p.symlink_metadata() else {
                continue;
            };
            if !eligible(&m) || !no_links(&p) {
                continue;
            }
            if selected.insert(p.clone()) {
                paths.push((p, crate::walk::nanos(&m)))
            }
        }
    }
    paths.sort_by_key(|(_, mt)| std::cmp::Reverse(*mt));
    let keep = if e.keep_latest > 0 {
        e.keep_latest.max(s.cfg.keep_latest)
    } else {
        0
    };
    for (kept, _) in paths.drain(..keep.min(paths.len())) {
        selected.remove(&kept);
    }
    if e.mode == "group" && !e.files {
        // Chrome's */GPUCache can be inside GPUPersistentCache. Measuring or
        // removing both counts bytes twice and invalidates the second stamp.
        paths.retain(|(p, _)| !p.ancestors().skip(1).any(|a| selected.contains(a)));
    }
    // Measurement includes each target's own mtime. Keep mixed groups
    // intact, even if a newer member might fail during measurement.
    // Apply this only after retention and nested-target selection.
    // Without strong evidence, a moderate recommendation requires a
    // positive age at least as large as stale_after (see Item::finish).
    let minimum = if s.recommended_only && e.risk == Risk::Moderate && !e.recommended {
        s.age.max(s.stale).max(1)
    } else {
        s.age
    };
    if minimum > 0 {
        let recent = |mt| now.saturating_sub(mt).max(0) as u64 / 1_000_000_000 < minimum;
        if e.mode == "group" {
            if paths.iter().all(|&(_, mt)| recent(mt)) {
                return Vec::new();
            }
        } else {
            paths.retain(|&(_, mt)| !recent(mt));
        }
    }
    let mut items: Vec<Item> = Vec::new();
    for (p, _) in paths {
        if e.mode == "group" && !items.is_empty() {
            let it = &mut items[0];
            if let Some(first) = it.path.take() {
                it.paths.push(first)
            }
            it.paths.push(p);
            continue;
        }
        let mut it = Item::new("catalog", &e.category, &e.id, &e.name, p, e.risk);
        it.note = e.note.clone();
        it.process_guard = e.process_guard.clone();
        it.strong = e.recommended;
        it.method = e.method.clone();
        it.command = e.command.clone();
        it.cleanable &= it.method != "report";
        if e.mode == "each" {
            it.name = format!("{} › {}", it.name, label(it.first()))
        }
        if e.mode == "group" {
            it.id = format!("catalog:{}", e.id)
        }
        if e.method == "command" {
            it.report("external cleanup command needs manual review")
        }
        items.push(it)
    }
    items
}

#[test]
fn catalog_filters_fixed_risk_and_preserves_manual_choices() {
    use crate::cli::Cli;
    use clap::Parser;

    let home = tempfile::tempdir().unwrap();
    let cli = Cli::parse_from(["lu-cleaner", "scan", "--smart"]);
    let mut settings = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
    fs::create_dir_all(settings.home.join("data/item")).unwrap();
    let guard = Guard::new(&settings).unwrap();
    let discovered = |s: &Settings, risk, method: &str| {
        let rule = Entry {
            id: "example".into(),
            category: "ai".into(),
            paths: vec!["~/data/*".into()],
            risk,
            method: method.into(),
            ..Default::default()
        };
        !candidates(&rule, s, &guard, crate::now() + 15 * 86_400_000_000_000).is_empty()
    };
    assert!(discovered(&settings, Risk::Moderate, "delete"));
    assert!(!discovered(&settings, Risk::Caution, "delete"));
    assert!(!discovered(&settings, Risk::Moderate, "command"));
    assert!(!discovered(&settings, Risk::Moderate, "report"));

    // An interactive smart picker can still select caution items.
    settings.recommended_only = false;
    assert!(discovered(&settings, Risk::Caution, "delete"));
    assert!(discovered(&settings, Risk::Moderate, "command"));
    assert!(discovered(&settings, Risk::Moderate, "report"));

    settings.risk = Risk::Safe;
    assert!(!discovered(&settings, Risk::Moderate, "delete"));
    assert!(discovered(&settings, Risk::Safe, "delete"));
}

pub fn scan(s: &Settings, g: &Guard, now: i64) -> Vec<Item> {
    s.progress.start("catalog");
    ENTRIES
        .par_iter()
        .flat_map_iter(|e| candidates(e, s, g, now))
        .collect()
}

#[test]
fn age_filter_preserves_groups_and_version_retention() {
    use clap::Parser;
    use std::time::{Duration, UNIX_EPOCH};

    let home = tempfile::tempdir().unwrap();
    let cli = crate::cli::Cli::parse_from(["lu-cleaner", "scan", "--older-than", "1d"]);
    let mut s = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
    s.cfg.keep_latest = 1;
    let guard = Guard::new(&s).unwrap();
    let now = 1_600_000_000_u64;
    let mut rule = Entry {
        id: "example".into(),
        category: "ai".into(),
        mode: "group".into(),
        paths: vec!["~/data/*".into()],
        ..Default::default()
    };
    let add = |name, age: u64| {
        let path = s.home.join("data").join(name);
        fs::create_dir_all(&path).unwrap();
        fs::File::open(&path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(now - age))
            .unwrap();
        path
    };
    let find = |rule: &Entry| candidates(rule, &s, &guard, now as i64 * 1_000_000_000);
    let recent = add("recent", 86399);
    assert!(find(&rule).is_empty());
    let boundary = add("boundary", 86400);
    let mixed = find(&rule);
    assert_eq!(mixed.len(), 1);
    assert_eq!(mixed[0].targets().collect::<Vec<_>>(), [&recent, &boundary]);
    rule.mode = "each".into();
    assert_eq!(find(&rule)[0].first(), boundary);
    rule.keep_latest = 1;
    assert_eq!(find(&rule)[0].first(), boundary);
}

#[test]
fn smart_age_respects_catalog_evidence_and_manual_selection() {
    use clap::Parser;
    use std::time::{Duration, UNIX_EPOCH};

    let home = tempfile::tempdir().unwrap();
    let cli = crate::cli::Cli::parse_from(["lu-cleaner", "scan", "--smart"]);
    let mut s = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
    let guard = Guard::new(&s).unwrap();
    let now = 1_600_000_000_u64;
    let path = s.home.join("data");
    fs::create_dir(&path).unwrap();
    fs::File::open(&path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(now))
        .unwrap();
    let mut rule = Entry {
        id: "example".into(),
        category: "langs".into(),
        mode: "group".into(),
        paths: vec!["~/data".into()],
        risk: Risk::Moderate,
        ..Default::default()
    };
    let count = |rule: &Entry, s: &Settings, age: u64| {
        candidates(rule, s, &guard, (now + age) as i64 * 1_000_000_000).len()
    };
    s.stale = 60;
    assert_eq!(count(&rule, &s, 59), 0);
    assert_eq!(count(&rule, &s, 60), 1);
    s.age = 90;
    assert_eq!(count(&rule, &s, 60), 0);
    s.age = 0;
    s.stale = 0;
    assert_eq!(count(&rule, &s, 0), 0);
    assert_eq!(count(&rule, &s, 1), 1);
    rule.recommended = true;
    assert_eq!(count(&rule, &s, 0), 1);
    rule.recommended = false;
    s.recommended_only = false;
    assert_eq!(count(&rule, &s, 0), 1);
}

pub fn minimum(kind: &str) -> u64 {
    ENTRIES
        .iter()
        .find(|e| e.id == kind)
        .map_or(0, |e| e.min_bytes.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use clap::Parser;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn snapshot_cutoff_applies_only_to_final_files_and_includes_exact_boundary() {
        let home = tempfile::tempdir().unwrap();
        let cli = Cli::parse_from(["lu-cleaner", "scan", "-k", "ai-codex-shell-snapshots"]);
        let s = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
        let dir = s.home.join(".codex/shell_snapshots");
        fs::create_dir_all(&dir).unwrap();
        let cutoff = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        let boundary = dir.join("boundary.sh");
        fs::File::create(&boundary)
            .unwrap()
            .set_modified(cutoff)
            .unwrap();
        fs::File::create(dir.join("recent.sh"))
            .unwrap()
            .set_modified(cutoff + Duration::from_secs(1))
            .unwrap();
        let wrong_type = dir.join("folder");
        fs::create_dir(&wrong_type).unwrap();
        fs::File::open(&wrong_type)
            .unwrap()
            .set_modified(cutoff)
            .unwrap();
        let now = (1_600_000_000 + 168 * 3600) * 1_000_000_000_i64;
        let items = scan(&s, &Guard::new(&s).unwrap(), now);
        assert_eq!(
            items.iter().flat_map(Item::targets).collect::<Vec<_>>(),
            [&boundary]
        );
    }
}
