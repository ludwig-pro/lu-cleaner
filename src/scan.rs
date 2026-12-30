use crate::{
    artifacts, catalog,
    cli::{Cli, Cmd, VERSION},
    config::{Settings, CATEGORIES},
    guard::Guard,
    model::{self, human, total, Item},
    providers,
    system::{disk, Processes},
    walk, worktrees,
};
use anyhow::{ensure, Result};
use rayon::prelude::*;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    cmp::Reverse,
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Serialize)]
pub struct Report {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep: Option<crate::deep::Inventory>,
    pub items: Vec<Item>,
    pub errors: BTreeMap<String, String>,
    #[serde(rename = "took_ms")]
    pub ms: u64,
    #[serde(rename = "timing_ms")]
    pub timing: BTreeMap<&'static str, u64>,
}
fn discover(
    s: &Settings,
    g: &Guard,
    now: i64,
    recommended_only: bool,
    timing: &mut BTreeMap<&'static str, u64>,
) -> Vec<Item> {
    let tools = s.cats.is_empty()
        || s.cats
            .iter()
            .any(|x| !matches!(x.as_str(), "artifacts" | "worktrees"));
    let tasks = ["artifacts", "catalog", "worktrees", "tools"];
    let mut items = Vec::new();
    let batches: Vec<_> = tasks
        .into_par_iter()
        .map(|name| {
            let t = Instant::now();
            let data = match name {
                "artifacts" if s.category("artifacts") => artifacts::scan(s, g, now),
                "catalog" if tools => catalog::scan(s, g, now),
                "worktrees" => worktrees::scan(s, g),
                "tools" if tools => providers::scan(s, g, now),
                _ => vec![],
            };
            s.progress.finish(name, data.len());
            (name, data, t.elapsed().as_millis() as u64)
        })
        .collect();
    for (name, data, t) in batches {
        if !data.is_empty() {
            timing.insert(name, t);
            items.extend(data)
        }
    }
    // Discovery has resolved risk, including Git and content evidence.
    // Sizing can change warnings and eligibility, but never lowers risk.
    items.retain(|it| {
        it.risk <= s.risk
            && s.category(&it.category)
            && s.kind(&it.kind, &it.provider)
            // Artifact activity comes from project sources. Other categories
            // may still need the newest timestamp from the measured tree.
            && (it.category != "artifacts" || it.matches_age(it.artifact_minimum_age(s.age, s.stale, recommended_only), now))
            && it.targets().all(|p| !g.protected(p))
            // Measurement and process checks can only disqualify an item.
            // Keep manual choices available in the smart picker.
            && (!s.recommended_only || it.eligible_for_recommendation())
    });
    items
}

pub fn collect(c: &Cli, s: &Settings) -> Result<Report> {
    let start = Instant::now();
    let now = crate::now();
    let g = if matches!(c.cmd, Some(Cmd::Scan { deep: true, .. })) || c.cleaning() || c.picker() {
        Guard::new(s)?
    } else {
        Guard::for_scan(s)?
    };
    let mut timing = BTreeMap::new();
    // Start replay before discovery. The initial handoff only waits for
    // the on-disk index. Each possible cache hit waits for validation
    // inside the measurement pool, so unrelated paths can run alongside.
    #[cfg(target_os = "macos")]
    let replay = (!c.dry_run
        && !c.cleaning()
        && ["LU_NO_CACHE", "LU_NO_CLONES", "LU_NO_BULK"]
            .iter()
            .all(|n| std::env::var_os(n).is_none()))
    .then(|| crate::cache::apple::start(&s.home));
    // Docker reports engine usage directly. Do not hold up local sizing
    // while an independent CLI waits for the daemon.
    let local = || {
        // The smart picker still shows recent artifacts for manual selection.
        let items = discover(s, &g, now, s.smart && !c.picker(), &mut timing);
        let paths = items.iter().flat_map(|it| it.targets().cloned()).collect();
        #[cfg(target_os = "macos")]
        let cache = replay.and_then(|ready| ready());
        #[cfg(target_os = "macos")]
        let hits = std::sync::atomic::AtomicUsize::new(0);
        let size_start = Instant::now();
        #[cfg(target_os = "macos")]
        let cached = |path: &std::path::Path, stamp: &model::Stamp| {
            let st = cache.as_ref()?.get(path, stamp)?;
            hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Some(st)
        };
        #[cfg(not(target_os = "macos"))]
        let cached = |_: &std::path::Path, _: &model::Stamp| None;
        let stats = walk::measure_all(paths, &s.progress, cached);
        timing.insert("measurement", size_start.elapsed().as_millis() as u64);
        #[cfg(target_os = "macos")]
        if let Some(cache) = cache {
            if c.verbose {
                s.progress
                    .diagnostic(format!("size cache: {} hit(s)", hits.into_inner()))
            }
            cache.save(&s.home, &stats);
        }
        (items, stats)
    };
    let recommended_only = s.smart && !c.picker();
    let ((mut items, stats), (docker, elapsed)) = rayon::join(local, || {
        let start = Instant::now();
        (
            crate::docker::scan(s, recommended_only),
            start.elapsed().as_millis() as u64,
        )
    });
    ensure!(!crate::cancelled(), "interrupted");
    if !docker.is_empty() {
        timing.insert("docker", elapsed);
        items.extend(
            docker
                .into_iter()
                .filter(|it| s.kind(&it.kind, &it.provider)),
        );
    }
    s.progress.checking();
    // Take the snapshot after our own subprocesses have exited.
    let procs = Processes::read();
    let mut errors = BTreeMap::new();
    let busy_reason = procs.index();
    for it in &mut items {
        let mut warning = None;
        for p in it.path.iter().chain(&it.paths) {
            match &stats[p] {
                Ok((st, stamp)) => {
                    it.size += st.size;
                    it.freed += st.freed;
                    it.files += st.files;
                    it.stamps.push(stamp.clone());
                    it.stats.push(*st);
                    if st.errors > 0 {
                        warning = Some("partial measurement");
                        errors.insert(
                            it.provider.clone(),
                            "some entries could not be inspected".into(),
                        );
                    }
                    if st.cloud {
                        warning = Some("contains cloud placeholders")
                    }
                    if g.external_device(stamp.dev) {
                        warning = Some("on external volume")
                    }
                    if st.checkout && it.method != "worktree" {
                        warning = Some("contains a repository")
                    }
                }
                Err(e) => {
                    warning = Some("measurement failed");
                    errors.insert(it.provider.clone(), e.clone());
                }
            }
        }
        if let Some(reason) = warning {
            it.report(reason)
        }
        if it.cleanable && it.warn.is_empty() && (it.size >= s.min || it.method == "command") {
            if let Some(reason) = busy_reason(it) {
                it.warn = reason
            }
        }
        it.finish(s, now);
    }
    items.retain(|it| {
        if it.kind == "ignored-dir" && it.size < 200_000_000 {
            return false;
        }
        if it.provider == "catalog" && it.size < catalog::minimum(&it.kind) {
            return false;
        }
        it.matches(s, now) && (!recommended_only || it.recommended)
    });
    let order = match &c.cmd {
        Some(Cmd::Scan { sort, .. }) => sort.as_str(),
        _ => "size",
    };
    items.sort_by(|a, b| {
        match order {
            "age" => a.activity.cmp(&b.activity),
            "name" => a.name.cmp(&b.name),
            "path" => a.first().cmp(b.first()),
            _ => b.size.cmp(&a.size),
        }
        .then_with(|| a.id.cmp(&b.id))
    });
    let deep = if matches!(c.cmd, Some(Cmd::Scan { deep: true, .. })) {
        let started = Instant::now();
        let data = crate::deep::inspect(c, s, &g, now)?;
        timing.insert("deep", started.elapsed().as_millis() as u64);
        Some(data)
    } else {
        None
    };
    let ms = start.elapsed().as_millis() as u64;
    if c.verbose {
        let (files, dirs) = stats
            .values()
            .filter_map(|x| x.as_ref().ok())
            .fold((0, 0), |(f, d), (v, _)| (f + v.files, d + v.dirs));
        s.progress.diagnostic(format!(
            "scan resources: files={files} dirs={dirs} trees={} workers={} elapsed={ms}ms",
            stats.len(),
            s.workers
        ));
    }
    Ok(Report {
        deep,
        items,
        errors,
        ms,
        timing,
    })
}

// Each independent item contributes the same bytes to every subset containing
// it. Leave equal and nested paths to model::total in their original order,
// even when only one target in a multi-path item overlaps.
fn independent_bytes(items: &[Item]) -> Vec<Option<u64>> {
    let mut bytes = Vec::with_capacity(items.len());
    let mut paths = std::collections::HashMap::with_capacity(items.len());
    let mut shallowest = usize::MAX;
    let mut depths = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if !item.cleanable && !item.recommended {
            bytes.push(None);
            continue;
        }
        bytes.push(Some(total(std::iter::once(item))));
        for path in item.targets() {
            let depth = path.components().count();
            if depth == 0 {
                // An empty path prefixes even absolute paths.
                return vec![None; items.len()];
            }
            shallowest = shallowest.min(depth);
            if depth >= depths.len() {
                depths.resize(depth + 1, false);
            }
            depths[depth] = true;
            if let Some((other, _)) = paths.insert(path.as_path(), (i, depth)) {
                bytes[i] = None;
                bytes[other] = None;
            }
        }
    }
    // Stop at the nearest matching ancestor. Its own lookup covers the
    // rest of the chain. Only hash ancestors at depths with actual targets,
    // so one shallow outlier doesn't force hashing every deep prefix.
    for (path, &(i, depth)) in &paths {
        let mut ancestor = path.components();
        for &present in depths[shallowest..depth].iter().rev() {
            ancestor.next_back();
            if !present {
                continue;
            }
            if let Some(&(parent, _)) = paths.get(ancestor.as_path()) {
                bytes[i] = None;
                bytes[parent] = None;
                break;
            }
        }
    }
    bytes
}

fn subtotal<'a>(rows: impl Iterator<Item = (&'a Item, Option<u64>)>) -> u64 {
    let mut independent = 0;
    let shared = total(rows.filter_map(|(item, bytes)| {
        if let Some(n) = bytes {
            independent += n;
            None
        } else {
            Some(item)
        }
    }));
    independent + shared
}

#[test]
fn report_totals_keep_shared_targets_in_order() {
    let row = |category: &str, path: &str, freed| Item {
        category: category.into(),
        path: Some(path.into()),
        freed,
        cleanable: true,
        recommended: true,
        ..Item::default()
    };
    let mut parent = row("worktrees", "/repo", 100);
    parent.recommended = false;
    let mut group = row("js", "/repo/lib", 24);
    group.paths.push("/separate".into());
    group.stats = [20, 4]
        .map(|freed| walk::Stats {
            freed,
            ..Default::default()
        })
        .into();
    let mut command = row("containers", "", 6);
    command.path = None;
    let review = Item {
        category: "system".into(),
        path: Some("/repo/seen".into()),
        size: 9,
        ..Item::default()
    };
    let report = Report {
        items: vec![
            parent,
            row("artifacts", "/repo/build", 40),
            row("artifacts", "/repo/build/intermediate/dirs/sub", 7),
            row("artifacts", "/repo/./build", 999),
            group,
            command,
            review,
            row("android", "/repo-extra", 5),
        ],
        ms: 0,
        errors: BTreeMap::new(),
        timing: BTreeMap::new(),
        deep: None,
    };
    assert_eq!(
        report.totals(),
        json!({
            "size": 115, "recommended": 75, "items": 8,
            "by_category": {"worktrees":100,"artifacts":40,"js":24,"containers":6,"android":5},
            "recommended_by_category": {"worktrees":0,"artifacts":40,"js":24,"containers":6,"android":5},
            "shared_by_category": {"artifacts":40,"js":20},
            "review_by_category": {"system":9}
        })
    );
}

impl Report {
    pub fn totals(&self) -> Value {
        let independent = independent_bytes(&self.items);
        let rows = self.items.iter().zip(independent.iter().copied());
        let mut cats = BTreeMap::new();
        let mut shared = BTreeMap::new();
        let mut recommended = BTreeMap::new();
        let mut review = BTreeMap::new();
        let mut all = Vec::new();
        let mut size = 0;
        for (cat, _) in CATEGORIES {
            let v: Vec<_> = rows
                .clone()
                .filter(|(x, _)| x.cleanable && x.category == cat)
                .collect();
            let observed = model::observed(
                self.items
                    .iter()
                    .filter(|x| !x.cleanable && x.category == cat),
            );
            if observed > 0 {
                review.insert(cat, observed);
            }
            if v.is_empty() {
                continue;
            }
            let bytes = subtotal(v.iter().copied());
            recommended.insert(
                cat,
                subtotal(v.iter().copied().filter(|(it, _)| it.recommended)),
            );
            let prior = size;
            all.extend(v);
            size = if cats.is_empty() {
                bytes
            } else {
                subtotal(all.iter().copied())
            };
            let overlap = (bytes + prior).saturating_sub(size).min(bytes);
            cats.insert(cat, bytes);
            if overlap > 0 {
                shared.insert(cat, overlap);
            }
        }
        let recommended_total = subtotal(rows.filter(|(it, _)| it.recommended));
        json!({
            "size": size,
            "recommended": recommended_total,
            "items": self.items.len(),
            "by_category": cats,
            "shared_by_category": shared,
            "recommended_by_category": recommended,
            "review_by_category": review,
        })
    }
    pub fn display(&self, c: &Cli, s: &Settings) -> Result<()> {
        let totals = self.totals();
        let comparison = if let Some(Cmd::Scan { save, compare, .. }) = &c.cmd {
            crate::snapshot::run(self, s, &totals, save.as_deref(), compare.as_deref())?
        } else {
            None
        };
        let disk = disk(&s.home);
        if c.json {
            // Write items and deep findings directly to the buffered writer.
            #[derive(Serialize)]
            struct Output<'a> {
                version: &'static str,
                generated_at: chrono::DateTime<chrono::Utc>,
                disk: Value,
                totals: Value,
                #[serde(skip_serializing_if = "Option::is_none")]
                comparison: Option<Value>,
                #[serde(flatten)]
                report: &'a Report,
            }
            return crate::output(&Output {
                version: VERSION,
                generated_at: chrono::Utc::now(),
                disk,
                totals,
                comparison,
                report: self,
            });
        }
        let (summary, top) = match c.cmd {
            Some(Cmd::Scan {
                summary, top, all, ..
            }) => (summary, if all { 0 } else { top }),
            _ => (false, 0),
        };
        if summary {
            println!(
                "{:<19} {:>12} {:>6} {:>13} {:>11} {:>12}",
                "CATEGORY", "RECLAIMABLE", "ITEMS", "RECOMMENDED", "SHARED", "REVIEW ONLY"
            );
        }
        for (cat, title) in CATEGORIES {
            let rows: Vec<_> = self.items.iter().filter(|i| i.category == cat).collect();
            if rows.is_empty() {
                continue;
            }
            let bytes = |key: &str| human(totals[key][cat].as_u64().unwrap_or_default());
            if summary {
                println!(
                    "{title:<19} {:>12} {:>6} {:>13} {:>11} {:>12}",
                    bytes("by_category"),
                    rows.len(),
                    bytes("recommended_by_category"),
                    bytes("shared_by_category"),
                    bytes("review_by_category")
                );
                continue;
            }
            println!(
                "{title:<26} {:>12} reclaimable   {} items",
                bytes("by_category"),
                rows.len()
            );
            for it in rows.iter().take(if top == 0 { usize::MAX } else { top }) {
                println!(
                    " {} {:>10}  {:<9} {}  {}  {}",
                    if it.recommended { "★" } else { " " },
                    human(it.size),
                    format!("{:?}", it.risk),
                    crate::safe(&it.name),
                    crate::safe(&it.first().to_string_lossy()),
                    crate::safe(&it.warn)
                )
            }
            if top > 0 && rows.len() > top {
                println!("   … {} more (--all)", rows.len() - top)
            }
        }
        println!(
            "{} items · {} reclaimable · {} recommended · {} ms",
            self.items.len(),
            human(totals["size"].as_u64().unwrap_or_default()),
            human(totals["recommended"].as_u64().unwrap_or_default()),
            self.ms
        );
        if summary {
            println!("Shared bytes count once in the total. Review-only items are excluded.");
        }
        if let (Some(free), Some(cap)) = (disk["free"].as_u64(), disk["total"].as_u64()) {
            let used_pct = (cap.saturating_sub(free) as f64 / cap.max(1) as f64) * 100.;
            println!(
                "Disk: {} free of {} ({used_pct:.0}% used)",
                human(free),
                human(cap)
            );
        }
        if let Some(inv) = &self.deep {
            inv.display(summary, top);
        }
        if let Some(diff) = comparison {
            crate::snapshot::display(&diff);
        }
        if let Some(Cmd::Scan {
            save: Some(path), ..
        }) = &c.cmd
        {
            println!("Snapshot saved to {}", crate::safe(&path.to_string_lossy()));
        }
        for (provider, error) in &self.errors {
            eprintln!("warning: {provider}: {error}")
        }
        Ok(())
    }
}
// A full listing can retain every child until sorting finishes. Share the
// canonical parent and keep the original OS name, including non-UTF-8 bytes.
pub struct AnalysisEntry<'a> {
    pub parent: &'a Path,
    pub name: Box<std::ffi::OsStr>,
    pub size: u64,
    pub files: u64,
    pub dir: bool,
    pub unreadable: u64,
}

impl<'a> AnalysisEntry<'a> {
    fn child(
        parent: &'a Path,
        entry: std::fs::DirEntry,
        guard: &Guard,
        path: &mut PathBuf,
    ) -> Option<Self> {
        let row = Self {
            parent,
            name: entry.file_name().into_boxed_os_str(),
            size: 0,
            files: 0,
            dir: false,
            unreadable: 0,
        };
        row.fill_path(path);
        (!guard.skipped(path)).then_some(row)
    }

    // Reuse a buffer during discovery and on each measurement worker.
    fn fill_path(&self, path: &mut PathBuf) {
        path.clear();
        path.push(self.parent);
        path.push(self.name.as_ref());
    }

    pub fn path(&self) -> PathBuf {
        let mut path = PathBuf::with_capacity(self.parent.as_os_str().len() + self.name.len() + 1);
        self.fill_path(&mut path);
        path
    }

    fn measure(&mut self, path: &Path) {
        match walk::measure(path) {
            Ok(st) => {
                self.size = st.size;
                self.files = st.files;
                self.dir = st.dirs > 0;
                self.unreadable = st.errors;
            }
            Err(_) => self.unreadable = 1,
        }
    }

    pub fn name(&self) -> std::borrow::Cow<'_, str> {
        self.name.to_string_lossy()
    }
}

// Only materialize a full path for the row currently being written.
// Keep the field order of the previous JSON map.
impl Serialize for AnalysisEntry<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut row = serializer.serialize_struct("AnalysisEntry", 6)?;
        row.serialize_field("dir", &self.dir)?;
        row.serialize_field("files", &self.files)?;
        row.serialize_field("name", &self.name())?;
        row.serialize_field("path", &self.path())?;
        row.serialize_field("size", &self.size)?;
        row.serialize_field("unreadable", &self.unreadable)?;
        row.end()
    }
}

// A short text report only needs the largest rows, but its total includes
// every child. Number them before dispatch to preserve read_dir order on ties.
fn largest_children<'a>(
    parent: &'a std::path::Path,
    children: impl Iterator<Item = std::fs::DirEntry> + Send,
    guard: &Guard,
    top: usize,
) -> (Vec<AnalysisEntry<'a>>, u64) {
    // Share the directory iterator in small groups. Other workers can
    // continue reading while one is busy measuring a slow subtree.
    let mut numbered = children.enumerate();
    let groups = std::iter::from_fn(move || {
        let group: Vec<_> = numbered.by_ref().take(32).collect();
        (!group.is_empty()).then_some(group)
    });
    let order = |(i, e): &(usize, AnalysisEntry)| (Reverse(e.size), *i);
    let (mut rows, total) = groups
        .par_bridge()
        .map(|group| {
            let mut path = PathBuf::new();
            let mut rows = Vec::with_capacity(group.len());
            let mut sum = 0;
            for (i, child) in group {
                if let Some(mut entry) = AnalysisEntry::child(parent, child, guard, &mut path) {
                    entry.measure(&path);
                    sum += entry.size;
                    rows.push((i, entry));
                }
            }
            (rows, sum)
        })
        .reduce(
            || (Vec::new(), 0),
            |(mut rows, sum), (more, other)| {
                rows.extend(more);
                // A row outside a partial top cannot enter the global top.
                if rows.len() >= 2 * top {
                    rows.select_nth_unstable_by_key(top, order);
                    rows.truncate(top);
                }
                (rows, sum + other)
            },
        );
    rows.sort_unstable_by_key(order);
    rows.truncate(top);
    (rows.into_iter().map(|(_, e)| e).collect(), total)
}

pub fn analyze(c: &Cli, s: &Settings, root: &std::path::Path, top: usize) -> Result<()> {
    let g = Guard::for_scan(s)?;
    let mut dir = root.canonicalize()?;
    loop {
        ensure!(
            !g.skipped(&dir) && crate::guard::real_dir(&dir),
            "excluded or unreadable directory"
        );
        const SHORT_REPORT: usize = 256;
        const SAMPLE: usize = 1024;
        let interactive = !c.json && crate::interactive();
        let mut children = std::fs::read_dir(&dir)?.flatten();
        // A large prefix per worker can cost more than the in-place pass.
        // Keep the in-place pass for long reports, the explorer and small directories.
        let mut prefix = Vec::new();
        if !interactive && !c.json && (1..=SHORT_REPORT).contains(&top) {
            prefix.extend(children.by_ref().take(SAMPLE));
        }
        let wide = prefix.len() == SAMPLE;
        let children = prefix.into_iter().chain(children);
        let (entries, sum) = if wide {
            largest_children(&dir, children, &g, top)
        } else {
            let mut path = PathBuf::new();
            let mut entries: Vec<_> = children
                .filter_map(|e| AnalysisEntry::child(&dir, e, &g, &mut path))
                .collect();
            entries
                .par_iter_mut()
                .for_each_init(PathBuf::new, |path, entry| {
                    entry.fill_path(path);
                    entry.measure(path);
                });
            entries.sort_by_key(|x| Reverse(x.size));
            let sum = entries.iter().map(|x| x.size).sum();
            (entries, sum)
        };
        if c.json {
            #[derive(Serialize)]
            struct Analysis<'a> {
                entries: &'a [AnalysisEntry<'a>],
                root: &'a std::path::Path,
                total: u64,
            }
            ensure!(
                dir.to_str().is_some() && entries.iter().all(|e| e.name.to_str().is_some()),
                "non-UTF-8 path in analysis"
            );
            return crate::output(&Analysis {
                entries: &entries,
                root: &dir,
                total: sum,
            });
        }
        if interactive {
            if let Some(next) = crate::ui::explore(&dir, &entries, c.no_color)? {
                dir = next;
                continue;
            }
            return Ok(());
        }
        println!("{}  {}", dir.display(), human(sum));
        for x in entries.iter().take(if top == 0 { usize::MAX } else { top }) {
            println!(
                "{:>10} {}  {}",
                human(x.size),
                x.files,
                crate::safe(&x.name())
            )
        }
        return Ok(());
    }
}
pub fn doctor(c: &Cli, s: &Settings, scan: bool) -> Result<()> {
    let report = if scan {
        collect(c, s)?
    } else {
        Report {
            deep: None,
            items: vec![],
            ms: 0,
            errors: BTreeMap::new(),
            timing: BTreeMap::new(),
        }
    };
    let d = disk(&s.home);
    let pct = 100.0 * d["used"].as_f64().unwrap_or(0.) / d["total"].as_f64().unwrap_or(1.).max(1.);
    let p = s.home.join(".Trash");
    let trash = walk::measure(&p).unwrap_or_default();
    let snapshots: Vec<_> = crate::system::run(
        std::process::Command::new("tmutil").args(["listlocalsnapshots", "/"]),
        5,
    )
    .ok()
    .map(|b| {
        String::from_utf8_lossy(&b)
            .lines()
            .filter(|l| l.starts_with("com.apple."))
            .map(str::to_owned)
            .collect()
    })
    .unwrap_or_default();
    let mut tips = vec![];
    if trash.size > 0 {
        tips.push("Empty the Trash in Finder to reclaim moved files.")
    }
    if !snapshots.is_empty() {
        tips.push("Local Time Machine snapshots may retain deleted blocks.")
    }
    if pct > 90. {
        tips.push("Review large artifacts with lu-cleaner artifacts.")
    }
    let totals = report.totals();
    let mut categories = Vec::new();
    for (id, title) in CATEGORIES {
        let rows: Vec<_> = report.items.iter().filter(|i| i.category == id).collect();
        if !rows.is_empty() {
            categories.push(json!({"id":id,"title":title,"items":rows.len(),"size":totals["by_category"][id].as_u64().unwrap_or_default(),"recommended":totals["recommended_by_category"][id].as_u64().unwrap_or_default()}))
        }
    }
    let processes = Processes::read();
    let running: Vec<_> = ["Simulator", "Xcode", "Docker", "emulator", "Cursor"]
        .iter()
        .filter(|n| processes.names.iter().any(|p| p.as_str() == **n))
        .map(|n| json!({"app":n,"processes":[n],"impact":"May keep files open"}))
        .collect();
    if c.json {
        return crate::output(
            &json!({"version":VERSION,"generated_at":chrono::Utc::now(),"disk":d,"used_pct":pct,"snapshots":snapshots,"trash":{"path":p,"size":trash.size,"files":trash.files,"readable":trash.errors==0&&p.is_dir()},"running":running,"scanned":scan,"categories":categories,"total":totals["size"],"recommended":totals["recommended"],"errors":report.errors,"use_trash":s.trash,"tips":tips}),
        );
    }
    println!(
        "Disk {pct:.1}% used · {} free · Trash {} · {} local snapshots",
        human(d["free"].as_u64().unwrap_or_default()),
        human(trash.size),
        snapshots.len()
    );
    for x in categories {
        println!(
            "{:24} {}",
            x["title"].as_str().unwrap_or_default(),
            human(x["size"].as_u64().unwrap_or_default())
        )
    }
    for t in tips {
        println!("• {t}")
    }
    Ok(())
}
