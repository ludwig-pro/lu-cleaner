//! Optional, read-only discovery. Findings have no cleaning method and never
//! enter the normal item list, the recommendation engine or cleanup totals.
mod duplicates;
mod mac;

use crate::{
    cli::Cli,
    config::Settings,
    guard::{key, no_links, Guard},
    model::human,
    walk,
};
use anyhow::{ensure, Context, Result};
use rayon::prelude::*;
use serde::Serialize;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap, HashMap, HashSet},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Serialize)]
pub struct Finding {
    pub kind: String,
    pub path: PathBuf,
    pub size: u64,
    pub note: String,
}

#[derive(Serialize)]
pub struct Inventory {
    pub roots: Vec<PathBuf>,
    pub file_threshold: u64,
    pub duplicate_threshold: u64,
    pub files: u64,
    pub unreadable: u64,
    pub findings: Vec<Finding>,
    #[serde(skip)]
    large_file_totals: Option<(u64, usize)>,
}

const LARGE_FILE_NOTE: &str = "Check the contents and backups before removing this file.";

// Only for bounded text reports. A file outside its subtree's top N cannot
// enter the global top N. The heap root is the smallest, last path on ties.
struct FilePreview {
    limit: usize,
    // Keep an oversized total detectable even when the rows are discarded.
    bytes: u128,
    count: usize,
    rows: BinaryHeap<(Reverse<u64>, PathBuf)>,
}

impl FilePreview {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            bytes: 0,
            count: 0,
            rows: BinaryHeap::new(),
        }
    }

    fn keep(&mut self, size: u64, path: &Path) {
        if self.rows.len() < self.limit {
            self.rows.push((Reverse(size), path.to_owned()));
        } else if let Some(mut worst) = self.rows.peek_mut() {
            if (Reverse(size), path) < (worst.0, worst.1.as_path()) {
                *worst = (Reverse(size), path.to_owned());
            }
        }
    }

    fn merge(&mut self, other: Self) {
        self.bytes += other.bytes;
        self.count += other.count;
        for (Reverse(size), path) in other.rows {
            self.keep(size, &path);
        }
    }
}

#[derive(Default)]
struct Tree {
    size: u64,
    newest: i64,
    files: u64,
    errors: u64,
    findings: Vec<Finding>,
    preview: Option<Box<FilePreview>>,
    candidates: Vec<(duplicates::Pending, u64)>,
    links: HashMap<(u64, u64), u64>,
}

impl Tree {
    fn merge(&mut self, mut other: Self) {
        self.size = self.size.saturating_add(other.size);
        // Hard links are common in package stores. Keep both paths visible
        // locally, but charge each inode once to their common parent.
        if self.links.len() < other.links.len() {
            std::mem::swap(&mut self.links, &mut other.links);
        }
        for (id, bytes) in other.links {
            if self.links.insert(id, bytes).is_some() {
                self.size = self.size.saturating_sub(bytes);
            }
        }
        self.newest = self.newest.max(other.newest);
        self.files += other.files;
        self.errors += other.errors;
        if let Some(preview) = other.preview {
            match &mut self.preview {
                Some(ours) => ours.merge(*preview),
                None => self.preview = Some(preview),
            }
        }
        self.findings.extend(other.findings);
        // The root and single-child branches can reuse the whole buffer.
        if self.candidates.is_empty() {
            self.candidates = other.candidates;
        } else {
            self.candidates.extend(other.candidates);
        }
    }

    fn add(&mut self, kind: &str, path: &Path, size: u64, note: &str) {
        self.findings.push(Finding {
            kind: kind.into(),
            path: path.into(),
            size,
            note: note.into(),
        });
    }
}

struct Search<'a> {
    settings: &'a Settings,
    blocked: HashSet<PathBuf>,
    parents: HashSet<PathBuf>,
    file_limit: Option<usize>,
    file_min: u64,
    duplicate_min: u64,
    inactive_before: i64,
    leftover_before: i64,
}

fn manifest(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | "package.json"
            | "Cargo.toml"
            | "pyproject.toml"
            | "go.mod"
            | "Package.swift"
            | "pubspec.yaml"
            | "pom.xml"
            | "settings.gradle"
            | "settings.gradle.kts"
    )
}

fn package(name: &str) -> bool {
    [
        ".app",
        ".framework",
        ".photoslibrary",
        ".photolibrary",
        ".bundle",
        ".xcarchive",
        ".simruntime",
        ".pvm",
        ".utm",
        ".vmwarevm",
        ".macvm",
    ]
    .iter()
    .any(|suffix| name.ends_with(suffix))
}

impl Search<'_> {
    // Limit stack depth even for a deliberately pathological directory tree.
    // Keep small subtrees on one worker, but also split wide levels under
    // paths such as ~/dev/client/node_modules and simulator data folders.
    fn visit(&self, dir: &Path, dev: u64, depth: usize, opaque: bool, generated: bool) -> Tree {
        let mut tree = Tree::default();
        if crate::cancelled() || depth >= 160 || !crate::guard::real_dir(dir) {
            tree.errors = 1;
            return tree;
        }
        let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let kind = (!opaque)
            .then(|| mac::classify(dir, &self.settings.home))
            .flatten();
        let bundle_root = !opaque && package(name);
        let opaque =
            opaque || bundle_root || matches!(kind, Some(("virtual-machine" | "ai-model", _)));
        let generated = generated
            || matches!(
                name,
                "node_modules"
                    | "Pods"
                    | "vendor"
                    | "target"
                    | ".venv"
                    | ".git"
                    | ".yarn"
                    | ".gradle"
                    | ".cargo"
                    | ".npm"
                    | "__pycache__"
            );
        let mut candidate_dir = None;
        let mut project = false;
        // The Darwin bulk reader owns thread-local scratch space until the
        // directory is exhausted. Queue just the UTF-8 names, separated by
        // NUL (impossible in a filename), then recurse after entries returns.
        let mut children = String::new();
        let mut child_count = 0;
        // Normalize file names only in directories containing protected
        // entries. Roots are checked independently, including all ancestors.
        let check_children = self.parents.contains(&key(dir));
        let result = walk::entries(dir, |os, entry| {
            if entry.cloud || entry.dev != dev || (!entry.regular && !entry.dir) {
                return;
            }
            let Some(name) = os.to_str() else {
                tree.errors += 1;
                return;
            };
            if name.ends_with(".icloud")
                || (check_children && self.blocked.contains(&key(&dir.join(os))))
            {
                return;
            }
            project |= !generated && !opaque && manifest(name);
            if entry.dir {
                children.push_str(name);
                children.push('\0');
                child_count += 1;
                return;
            }
            if entry.nlink <= 1
                || tree
                    .links
                    .insert((entry.dev, entry.ino), entry.alloc)
                    .is_none()
            {
                tree.size = tree.size.saturating_add(entry.alloc);
            }
            tree.files += 1;
            tree.newest = tree.newest.max(entry.modified);
            if opaque
                || entry.alloc == 0
                || entry.alloc < self.settings.min.min(self.duplicate_min).min(self.file_min)
            {
                return;
            }
            let path = dir.join(os);
            let specific = mac::classify(&path, &self.settings.home);
            if let Some((kind, note)) = specific {
                if entry.alloc >= self.settings.min {
                    tree.add(kind, &path, entry.alloc, note);
                }
            } else if entry.alloc >= self.file_min {
                if let Some(limit) = self.file_limit {
                    let preview = tree
                        .preview
                        .get_or_insert_with(|| Box::new(FilePreview::new(limit)));
                    preview.bytes += u128::from(entry.alloc);
                    preview.count += 1;
                    preview.keep(entry.alloc, &path);
                } else {
                    tree.add("large-file", &path, entry.alloc, LARGE_FILE_NOTE);
                }
            }
            if entry.alloc >= self.duplicate_min
                && entry.logical >= self.duplicate_min
                && !matches!(specific, Some(("virtual-machine" | "simulator-runtime", _)))
                && !name.starts_with(".env")
                && !name.ends_with(".key")
                && !name.ends_with(".pem")
            {
                // Single candidates can keep the path we already built.
                let pending = if tree.candidates.is_empty() {
                    duplicates::Pending::Full(path)
                } else {
                    let parent =
                        candidate_dir.get_or_insert_with(|| std::sync::Arc::new(dir.to_owned()));
                    duplicates::Pending::Shared(parent.clone(), name.into())
                };
                tree.candidates.push((pending, entry.logical));
            }
        });
        tree.errors += result.unwrap_or(1);
        let child = |name: &str| self.visit(&dir.join(name), dev, depth + 1, opaque, generated);
        let mut has_large_child = false;
        if (depth < 3 && child_count > 1) || (depth < 12 && child_count >= 64) {
            // Merge worker-local results as each branch completes. Compare
            // each immediate child with the threshold before adding siblings.
            let (descendants, large) = children
                .par_split_terminator('\0')
                .map(child)
                .fold(
                    || (Tree::default(), false),
                    |(mut acc, mut large), sub| {
                        large |= sub.size >= self.file_min;
                        acc.merge(sub);
                        (acc, large)
                    },
                )
                .reduce(
                    || (Tree::default(), false),
                    |(mut left, a), (right, b)| {
                        left.merge(right);
                        (left, a || b)
                    },
                );
            has_large_child = large;
            tree.merge(descendants);
        } else {
            for name in children.split_terminator('\0') {
                if crate::cancelled() {
                    break;
                }
                let sub = child(name);
                has_large_child |= sub.size >= self.file_min;
                tree.merge(sub);
            }
        }
        if tree.size > 0 && tree.size >= self.settings.min {
            if let Some((kind, note)) = kind {
                if kind != "app-leftover"
                    || (tree.errors == 0 && tree.newest > 0 && tree.newest < self.leftover_before)
                {
                    tree.add(kind, dir, tree.size, note);
                }
            }
            if project && tree.errors == 0 && tree.newest > 0 && tree.newest < self.inactive_before
            {
                tree.add("inactive-project", dir, tree.size, "No recent file edits. Check Git status and inspect generated artifacts before cleanup.");
            }
        }
        // Show the deepest qualifying folders, not the same bytes at each
        // ancestor from a large cache all the way up to the home directory.
        if tree.size > 0
            && tree.size >= self.file_min
            && depth > 0
            && ((!has_large_child && !opaque) || (bundle_root && kind.is_none()))
        {
            tree.add(
                "large-folder",
                dir,
                tree.size,
                "Inspect with lu-cleaner analyze. Folder sizes can overlap other findings.",
            );
        }
        tree
    }
}

pub fn inspect(cli: &Cli, s: &Settings, guard: &Guard, now: i64) -> Result<Inventory> {
    let mut blocked: HashSet<_> = guard.inventory_boundaries().map(key).collect();
    if let Some(crate::cli::Cmd::Scan {
        compare: Some(path),
        ..
    }) = &cli.cmd
    {
        // A snapshot stored inside the tree must not appear as new data.
        if let Ok(p) = path.canonicalize() {
            blocked.insert(key(&p));
        }
    }
    let parents = blocked
        .iter()
        .filter_map(|p| p.parent().map(Path::to_owned))
        .collect();
    let age = if s.age != 0 { s.age } else { 90 * 86400 };
    let threshold = cli.min_size.as_ref().map(|_| s.min);
    let search = Search {
        settings: s,
        blocked,
        parents,
        // JSON needs every finding. Snapshots only need the totals by kind.
        file_limit: match cli.cmd {
            Some(crate::cli::Cmd::Scan {
                summary, top, all, ..
            }) if !cli.json => {
                if summary {
                    Some(0)
                } else {
                    (!all && top != 0).then_some(top)
                }
            }
            _ => None,
        },
        file_min: threshold.unwrap_or(1_000_000_000),
        duplicate_min: threshold.unwrap_or(100_000_000),
        leftover_before: now.saturating_sub(90 * 86400 * 1_000_000_000),
        inactive_before: now
            .saturating_sub((age.min(i64::MAX as u64) as i64).saturating_mul(1_000_000_000)),
    };
    let mut roots = if s.explicit {
        for p in &cli.root {
            let path = crate::config::expand(p, &s.home);
            ensure!(
                no_links(&path),
                "deep scan requires an unlinked, local directory"
            );
        }
        s.roots.clone()
    } else {
        vec![s.home.clone()]
    };
    #[cfg(target_os = "macos")]
    if !s.explicit {
        for dir in ["/Applications", "/Library/Developer/CoreSimulator/Images"] {
            if Path::new(dir).is_dir() {
                roots.push(PathBuf::from(dir));
            }
        }
    }
    roots.sort();
    let mut included = Vec::new();
    for root in roots {
        // Paths sort by component, so descendants form a contiguous run
        // after their parent. Only the last accepted root can cover this one.
        if included
            .last()
            .is_some_and(|p: &PathBuf| root.starts_with(p))
        {
            continue;
        }
        let allowed = !key(&root).ancestors().any(|p| search.blocked.contains(p))
            && no_links(&root)
            && root.to_str().is_some();
        if !allowed && !s.explicit {
            continue;
        }
        ensure!(allowed, "protected deep scan root");
        included.push(root);
    }
    let mut tree = Tree::default();
    let roots: Result<Vec<_>> = included
        .par_iter()
        .map(|root| {
            let dev = root.symlink_metadata()?.dev();
            Ok(search.visit(root, dev, 0, false, false))
        })
        .collect();
    for sub in roots? {
        tree.merge(sub);
    }
    ensure!(!crate::cancelled(), "interrupted");
    let large_file_totals = if let Some(preview) = tree.preview.take() {
        let bytes = u64::try_from(preview.bytes).context("deep size overflow")?;
        for (Reverse(size), path) in preview.rows {
            tree.add("large-file", &path, size, LARGE_FILE_NOTE);
        }
        Some((bytes, preview.count))
    } else {
        None
    };
    mac::retain_leftovers(s, &included, &mut tree.findings);
    tree.findings.extend(
        mac::extra(s, &included)
            .into_iter()
            .filter(|f| f.size >= s.min),
    );
    tree.findings
        .extend(duplicates::find(tree.candidates, &mut tree.errors));
    ensure!(!crate::cancelled(), "interrupted");
    tree.findings.sort_unstable_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.kind.cmp(&b.kind))
    });
    Ok(Inventory {
        roots: included,
        file_threshold: search.file_min,
        duplicate_threshold: search.duplicate_min,
        files: tree.files,
        unreadable: tree.errors,
        findings: tree.findings,
        large_file_totals,
    })
}

impl Inventory {
    pub fn bytes_by_kind(&self) -> Result<BTreeMap<String, u64>> {
        let mut kinds = BTreeMap::<String, u64>::new();
        for f in &self.findings {
            let bytes = kinds.entry(f.kind.clone()).or_default();
            *bytes = bytes.checked_add(f.size).context("deep size overflow")?;
        }
        // The aggregate already includes the preview rows, even for --top 1.
        if let Some((bytes, _)) = self.large_file_totals {
            kinds.insert("large-file".into(), bytes);
        }
        Ok(kinds)
    }

    pub fn display(&self, summary: bool, top: usize) {
        println!(
            "\nDeep scan · {} {} · review only · sizes may overlap",
            self.files,
            if self.files == 1 { "file" } else { "files" }
        );
        let mut groups = BTreeMap::<&str, Vec<_>>::new();
        if self.large_file_totals.is_some() {
            groups.entry("large-file").or_default();
        }
        for f in &self.findings {
            groups.entry(&f.kind).or_default().push(f);
        }
        if groups.is_empty() {
            println!("No matching findings.");
        }
        let mut ranked: Vec<_> = groups
            .into_iter()
            .map(|(kind, group)| {
                let (bytes, count) = self
                    .large_file_totals
                    .filter(|_| kind == "large-file")
                    .unwrap_or_else(|| (group.iter().map(|f| f.size).sum(), group.len()));
                (bytes, kind, count, group)
            })
            .collect();
        ranked.sort_by_key(|(bytes, ..)| std::cmp::Reverse(*bytes));
        for (size, kind, count, group) in ranked {
            let unit = if count == 1 { "finding" } else { "findings" };
            println!("{kind:<24} {:>12}   {} {unit}", human(size), count);
            if !summary {
                for f in group.iter().take(if top == 0 { usize::MAX } else { top }) {
                    println!(
                        "  {:>10}  {}  {}",
                        human(f.size),
                        crate::safe(&f.path.to_string_lossy()),
                        crate::safe(&f.note)
                    );
                }
                if top > 0 && count > top {
                    println!("  … {} more (--all)", count - top);
                }
            }
        }
        if self.unreadable > 0 {
            eprintln!(
                "warning: {} entries could not be inspected",
                self.unreadable
            );
        }
    }
}
