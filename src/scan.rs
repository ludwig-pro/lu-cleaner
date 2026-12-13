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
use serde_json::{json, Value};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    time::Instant,
};

pub struct Report {
    pub deep: Option<crate::deep::Inventory>,
    pub items: Vec<Item>,
    pub errors: BTreeMap<String, String>,
    pub ms: u64,
    pub timing: BTreeMap<&'static str, u64>,
}
pub fn collect(c: &Cli, s: &Settings) -> Result<Report> {
    let start = Instant::now();
    let now = crate::now();
    let g = Guard::new(s)?;
    let mut timing = BTreeMap::new();
    #[cfg(target_os = "macos")]
    let replay = (!c.dry_run
        && !c.cleaning()
        && ["LU_NO_CACHE", "LU_NO_CLONES", "LU_NO_BULK"]
            .iter()
            .all(|n| std::env::var_os(n).is_none()))
    .then(|| {
        let home = s.home.clone();
        std::thread::spawn(move || crate::cache::apple::Cache::load(&home))
    });
    let tasks = ["artifacts", "catalog", "worktrees", "tools", "docker"];
    let mut items = Vec::new();
    let batches: Vec<_> = tasks
        .into_par_iter()
        .map(|name| {
            let t = Instant::now();
            let data = match name {
                "artifacts" if s.category("artifacts") => artifacts::scan(s, &g),
                "catalog"
                    if s.cats.is_empty()
                        || s.cats
                            .iter()
                            .any(|x| !matches!(x.as_str(), "artifacts" | "worktrees")) =>
                {
                    catalog::scan(s, &g, now)
                }
                "docker" => crate::docker::scan(s),
                "worktrees" => worktrees::scan(s, &g),
                "tools"
                    if s.cats.is_empty()
                        || s.cats
                            .iter()
                            .any(|x| !matches!(x.as_str(), "artifacts" | "worktrees")) =>
                {
                    providers::scan(s, &g, now)
                }
                _ => vec![],
            };
            (name, data, t.elapsed().as_millis() as u64)
        })
        .collect();
    for (name, data, t) in batches {
        if !data.is_empty() {
            timing.insert(name, t);
            items.extend(data)
        }
    }
    items.retain(|it| {
        s.category(&it.category)
            && s.kind(&it.kind, &it.provider)
            && it.targets().all(|p| !g.protected(p))
    });
    let mut paths: Vec<_> = items.iter().flat_map(|it| it.targets().cloned()).collect();
    paths.sort_unstable();
    paths.dedup();
    #[cfg(target_os = "macos")]
    let cache = replay.and_then(|t| t.join().ok().flatten());
    #[cfg(target_os = "macos")]
    let hits = std::sync::atomic::AtomicUsize::new(0);
    let parallel = paths.len() < s.workers;
    let size_start = Instant::now();
    let (stats, procs) = rayon::join(
        || {
            paths
                .into_par_iter()
                .map(|path| {
                    let before = model::stamp(&path);
                    #[cfg(target_os = "macos")]
                    if let Some((stamp, st)) = before
                        .as_ref()
                        .and_then(|b| cache.as_ref()?.get(&path, b).map(|v| (b, v)))
                    {
                        hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        return (path, Ok((st, stamp.clone())));
                    }
                    let result = walk::measure(&path, parallel)
                        .map_err(|e| e.to_string())
                        .and_then(|v| {
                            if before.is_none() || model::stamp(&path) != before {
                                return Err("target changed during scan".into());
                            }
                            Ok((v, before.unwrap()))
                        });
                    (path, result)
                })
                .collect::<HashMap<PathBuf, _>>()
        },
        Processes::read,
    );
    timing.insert("measurement", size_start.elapsed().as_millis() as u64);
    ensure!(!crate::cancelled(), "interrupted");
    #[cfg(target_os = "macos")]
    if let Some(cache) = cache {
        if c.verbose {
            eprintln!("size cache: {} hit(s)", hits.into_inner())
        }
        cache.save(&s.home, &stats);
    }
    let mut errors = BTreeMap::new();
    for it in &mut items {
        let mut warning = None;
        let targets: Vec<_> = it.targets().cloned().collect();
        for p in targets {
            match &stats[&p] {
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
                    if g.external(&p) {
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
        if it.cleanable && it.warn.is_empty() {
            if let Some(reason) = procs.busy_reason(it) {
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
        it.matches(s, now) && (!s.smart || c.picker() || it.recommended)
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
        eprintln!(
            "scan resources: files={files} dirs={dirs} trees={} workers={} elapsed={ms}ms",
            stats.len(),
            s.workers
        );
    }
    Ok(Report {
        deep,
        items,
        errors,
        ms,
        timing,
    })
}
impl Report {
    pub fn totals(&self) -> Value {
        let mut cats = BTreeMap::new();
        let mut shared = BTreeMap::new();
        let mut recommended = BTreeMap::new();
        let mut review = BTreeMap::new();
        let mut all = Vec::new();
        for (cat, _) in CATEGORIES {
            let v: Vec<_> = self
                .items
                .iter()
                .filter(|x| x.cleanable && x.category == cat)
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
            let bytes = total(v.iter().copied());
            recommended.insert(cat, total(v.iter().copied().filter(|it| it.recommended)));
            let prior = total(all.iter().copied());
            all.extend(v);
            let overlap = (bytes + prior)
                .saturating_sub(total(all.iter().copied()))
                .min(bytes);
            cats.insert(cat, bytes);
            if overlap > 0 {
                shared.insert(cat, overlap);
            }
        }
        json!({"size":total(self.items.iter().filter(|x|x.cleanable)),"recommended":total(self.items.iter().filter(|x|x.recommended)),"items":self.items.len(),"by_category":cats,"shared_by_category":shared,"recommended_by_category":recommended,"review_by_category":review})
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
            let mut out = json!({"version":VERSION,"generated_at":chrono::Utc::now(),"disk":disk,"items":self.items,"totals":totals,"errors":self.errors,"timing_ms":self.timing,"took_ms":self.ms});
            if let Some(deep) = &self.deep {
                out["deep"] = serde_json::to_value(deep)?;
            }
            if let Some(diff) = comparison {
                out["comparison"] = diff;
            }
            return crate::output(&out);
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
pub fn analyze(c: &Cli, s: &Settings, root: &std::path::Path, top: usize) -> Result<()> {
    let g = Guard::new(s)?;
    let mut dir = root.canonicalize()?;
    loop {
        ensure!(
            !g.skipped(&dir) && crate::guard::real_dir(&dir),
            "excluded or unreadable directory"
        );
        let files: Vec<_> = std::fs::read_dir(&dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| !g.skipped(p))
            .collect();
        let parallel = files.len() < s.workers;
        let mut entries:Vec<_>=files.par_iter().map(|p|{
            let st=walk::measure(p,parallel).unwrap_or(walk::Stats{errors:1,..Default::default()});
            json!({"name":model::label(p),"path":p,"size":st.size,"files":st.files,"dir":st.dirs>0,"unreadable":st.errors})
        }).collect();
        entries.sort_by_key(|x| Reverse(x["size"].as_u64()));
        let sum: u64 = entries.iter().filter_map(|x| x["size"].as_u64()).sum();
        if c.json {
            return crate::output(&json!({"root":dir,"entries":entries,"total":sum}));
        }
        if crate::interactive() {
            if let Some(next) = crate::ui::explore(&dir, &entries, c.no_color)? {
                dir = next;
                continue;
            }
            return Ok(());
        }
        println!("{}  {}", dir.display(), human(sum));
        for x in entries.iter().take(if top == 0 { usize::MAX } else { top }) {
            println!(
                "{:>10} {:>8}  {}",
                human(x["size"].as_u64().unwrap()),
                x["files"],
                crate::safe(x["name"].as_str().unwrap_or_default())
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
    let trash = walk::measure(&p, true).unwrap_or_default();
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
            categories.push(json!({"id":id,"title":title,"items":rows.len(),"size":total(rows.iter().copied().filter(|x|x.cleanable)),"recommended":total(rows.iter().copied().filter(|x|x.recommended))}))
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
