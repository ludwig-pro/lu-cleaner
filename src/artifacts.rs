mod status;

use crate::{
    cli::Risk,
    config::{Config, Settings},
    guard::{checkout, real_dir, Guard},
    model::{label, modified, Item},
    system::git,
    walk::dataless,
};
use anyhow::{ensure, Result};
use rayon::prelude::*;
use serde::Deserialize;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        LazyLock,
    },
};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Rule {
    kind: String,
    alt_kind: String,
    label: String,
    names: Vec<String>,
    sub: String,
    markers: Vec<String>,
    content: Vec<String>,
    need_content: bool,
    generic: bool,
    content_beats_ignore: bool,
    strong: Vec<String>,
    group: bool,
    extra_roots: bool,
    risk: Risk,
    process_guard: Vec<String>,
    note: String,
}
static RULES: LazyLock<Vec<Rule>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../data/artifacts.json")).unwrap());
// Most rules have literal names. Only two have wildcard patterns.
static INDEX: LazyLock<HashMap<&'static str, Vec<usize>>> = LazyLock::new(|| {
    let mut index = HashMap::<_, Vec<_>>::new();
    for (i, r) in RULES.iter().enumerate() {
        for n in &r.names {
            if !n.contains(['*', '?', '[']) {
                index.entry(n.as_str()).or_default().push(i)
            }
        }
    }
    index
});
static WILDCARDS: LazyLock<Vec<(glob::Pattern, usize)>> = LazyLock::new(|| {
    RULES
        .iter()
        .enumerate()
        .flat_map(|(i, r)| {
            r.names
                .iter()
                .filter(|n| n.contains(['*', '?', '[']))
                .map(move |n| (glob::Pattern::new(n).expect("built-in pattern"), i))
        })
        .collect()
});
fn matching(n: &str) -> impl Iterator<Item = &'static Rule> {
    let mut ids = INDEX.get(n).cloned().unwrap_or_default();
    for (pat, i) in WILDCARDS.iter() {
        if pat.matches(n) {
            ids.push(*i)
        }
    }
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter().map(|i| &RULES[i])
}
pub fn known(k: &str, _cfg: &Config) -> bool {
    matches!(
        k,
        "cachedir-tag" | "extra-artifact" | "ignored-dir" | "python-venv"
    ) || RULES
        .iter()
        .any(|r| k == r.kind || (!r.alt_kind.is_empty() && k == r.alt_kind))
}
#[cfg(test)]
fn any(pats: &[String], names: &HashSet<String>) -> bool {
    pats.iter().any(|pat| {
        names.contains(pat)
            || (pat.contains(['*', '?', '['])
                && glob::Pattern::new(pat).is_ok_and(|p| names.iter().any(|n| p.matches(n))))
    })
}
pub fn has_marker(p: &Path, markers: &[String]) -> bool {
    let patterns: Vec<_> = markers
        .iter()
        .filter_map(|m| glob::Pattern::new(m).ok())
        .collect();
    fs::read_dir(p).is_ok_and(|mut es| {
        es.any(|e| {
            e.is_ok_and(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                patterns.iter().any(|m| m.matches(&name))
                    && e.file_type().is_ok_and(|t| !t.is_symlink())
            })
        })
    })
}
fn content_matcher(patterns: &[String]) -> impl Fn(&str) -> bool + '_ {
    let globs: Vec<_> = patterns
        .iter()
        .filter(|p| p.contains(['*', '?', '[']))
        .filter_map(|p| MarkerPattern::new(p))
        .collect();
    move |name| patterns.iter().any(|p| p == name) || globs.iter().any(|pat| pat.matches(name))
}

#[derive(Debug, PartialEq)]
enum Evidence {
    Missing,
    Weak,
    Sufficient,
}

fn evidence(dir: &Path, rule: &Rule, in_repo: bool) -> Evidence {
    let Ok(entries) = fs::read_dir(dir) else {
        return Evidence::Missing;
    };
    let content = content_matcher(&rule.content);
    let strong = (!in_repo && !rule.strong.is_empty()).then(|| content_matcher(&rule.strong));
    let mut found = false;
    let mut sufficient = strong.is_none();
    // A strong marker can precede the required content or satisfy both checks.
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let required = !found && content(&name);
        let confirms = !sufficient && strong.as_ref().is_some_and(|matches| matches(&name));
        if (required || confirms) && entry.file_type().is_ok_and(|t| !t.is_symlink()) {
            found |= required;
            sufficient |= confirms;
            if found && sufficient {
                return Evidence::Sufficient;
            }
        }
    }
    if found {
        Evidence::Weak
    } else {
        Evidence::Missing
    }
}

#[test]
fn content_patterns_match_the_original_set_lookup() {
    for patterns in RULES.iter().flat_map(|rule| [&rule.content, &rule.strong]) {
        let matches = content_matcher(patterns);
        for pat in patterns {
            for name in [
                pat.clone(),
                pat.replace('*', ""),
                pat.replace('*', "試験"),
                format!("{pat}.bak"),
            ] {
                assert_eq!(
                    matches(&name),
                    any(patterns, &HashSet::from([name.clone()])),
                    "{name:?} against {patterns:?}"
                );
            }
        }
    }
}

#[test]
fn content_and_strong_evidence_are_independent() {
    use std::os::unix::fs::symlink;
    let rule = RULES.iter().find(|r| r.kind == "dist").unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    assert_eq!(
        evidence(&dir.join("absent"), rule, false),
        Evidence::Missing
    );
    fs::write(dir.join("notes"), "").unwrap();
    symlink("notes", dir.join("link.map")).unwrap();
    #[cfg(target_os = "linux")]
    {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        fs::write(dir.join(OsStr::from_bytes(b"\xff.map")), "").unwrap();
    }
    assert_eq!(evidence(dir, rule, false), Evidence::Missing);
    fs::create_dir(dir.join(".vite")).unwrap();
    assert_eq!(evidence(dir, rule, false), Evidence::Missing);
    fs::write(dir.join("bundle.js"), "").unwrap();
    assert_eq!(evidence(dir, rule, false), Evidence::Sufficient);
    fs::remove_dir(dir.join(".vite")).unwrap();
    assert_eq!(evidence(dir, rule, false), Evidence::Weak);
    assert_eq!(evidence(dir, rule, true), Evidence::Sufficient);
    fs::remove_file(dir.join("bundle.js")).unwrap();
    fs::write(dir.join("bundle.map"), "").unwrap();
    assert_eq!(evidence(dir, rule, false), Evidence::Sufficient);
}

fn valid_tag(p: &Path) -> bool {
    let mut tag = [0u8; 43];
    let f = p.join("CACHEDIR.TAG");
    f.symlink_metadata()
        .is_ok_and(|m| m.is_file() && !dataless(&m))
        && fs::File::open(f)
            .and_then(|mut file| file.read_exact(&mut tag))
            .is_ok()
        && &tag == b"Signature: 8a477f597d28d172789f06886806bc55"
}
pub fn recheck(it: &Item, p: &Path) -> Result<()> {
    if it.kind == "python-venv" {
        ensure!(
            p.join("pyvenv.cfg")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file()),
            "virtual environment marker changed"
        );
    }
    if it.kind == "cachedir-tag" {
        ensure!(valid_tag(p), "cache tag changed")
    }
    let current = p.parent().and_then(find_git);
    ensure!(current == it.git, "repository changed");
    if let Some(g) = current {
        let current = status::single(&g, p)?;
        ensure!(
            current == status::Status::Ignored
                || (!it.ignored && current == status::Status::Untracked),
            "git status changed"
        );
        ensure!(
            !crate::worktrees::registered(&g)?
                .paths
                .iter()
                .any(|wt| wt.starts_with(p)),
            "contains a registered worktree"
        );
    }
    Ok(())
}
fn find_git(p: &Path) -> Option<PathBuf> {
    p.ancestors()
        .find(|a| a.join(".git").symlink_metadata().is_ok())
        .map(Path::to_owned)
}
fn valid_extra(s: &str) -> bool {
    !matches!(
        s,
        "" | "."
            | ".."
            | ".git"
            | "src"
            | "source"
            | "app"
            | "apps"
            | "lib"
            | "packages"
            | "ios"
            | "android"
    ) && !s.contains(['/', '\0'])
}

// Keep one entry per matching marker, regardless of the number of files.
// Some markers are consulted directly for repository and package metadata.
static MARKERS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    RULES
        .iter()
        .flat_map(|r| r.markers.iter().map(String::as_str))
        .chain([
            ".git",
            "pyvenv.cfg",
            "CACHEDIR.TAG",
            "pnpm-lock.yaml",
            "yarn.lock",
            "bun.lockb",
            "bun.lock",
            "package-lock.json",
        ])
        .collect()
});
struct MarkerPattern<'a> {
    prefix: &'a str,
    suffix: &'a str,
    pattern: glob::Pattern,
}

impl<'a> MarkerPattern<'a> {
    fn new(m: &'a str) -> Option<Self> {
        // Avoid walking every character of a long filename for e.g. *.xcodeproj.
        // More complex patterns still go through the full matcher.
        let (prefix, suffix) = m
            .split_once('*')
            .filter(|(p, s)| !p.contains(['?', '[']) && !s.contains(['*', '?', '[']))
            .unwrap_or(("", ""));
        Some(Self {
            prefix,
            suffix,
            pattern: glob::Pattern::new(m).ok()?,
        })
    }

    fn matches(&self, name: &str) -> bool {
        name.starts_with(self.prefix) && name.ends_with(self.suffix) && self.pattern.matches(name)
    }
}

static MARKER_PATTERNS: LazyLock<Vec<MarkerPattern<'static>>> = LazyLock::new(|| {
    MARKERS
        .iter()
        .filter(|m| m.contains(['*', '?', '[']))
        .map(|m| MarkerPattern::new(m).expect("built-in marker"))
        .collect()
});

fn record_markers(found: &mut HashSet<&'static str>, name: &str) {
    if let Some(&key) = MARKERS.get(name) {
        found.insert(key);
    }
    for pat in MARKER_PATTERNS.iter() {
        if pat.matches(name) {
            found.insert(pat.pattern.as_str());
        }
    }
}

#[test]
fn project_marker_index_matches_directory_name_checks() {
    for name in MARKERS.iter().flat_map(|m| {
        [
            m.to_string(),
            m.replace('*', ""),
            m.replace('*', "試験"),
            format!("{m}.bak"),
        ]
    }) {
        let names = HashSet::from([name.clone()]);
        let mut matched = HashSet::new();
        record_markers(&mut matched, &name);
        for &marker in MARKERS.iter() {
            assert_eq!(
                matched.contains(marker),
                any(&[marker.to_owned()], &names),
                "{name:?} against {marker:?}"
            );
        }
    }

    let mut matched = HashSet::new();
    for i in 0..10000 {
        record_markers(&mut matched, &format!("project-{i}.xcodeproj"));
        record_markers(&mut matched, &format!("other-{i}.txt"));
    }
    assert_eq!(matched, HashSet::from(["*.xcodeproj"]));
}

struct Project<'a> {
    dir: &'a Path,
    markers: HashSet<&'static str>,
    repo: Option<PathBuf>,
    activity: i64,
    extra: bool,
}
impl Project<'_> {
    fn candidate(&self, p: &Path, rule: &Rule) -> Option<Item> {
        if self.extra && !rule.extra_roots || !real_dir(p) || checkout(p) {
            return None;
        }
        let mut kind = rule.kind.as_str();
        if !rule.alt_kind.is_empty() {
            let platform = if kind == "ios-build" {
                matches!(label(self.dir).as_str(), "ios" | "macos")
            } else {
                self.dir.ancestors().any(|p| p.ends_with("android"))
            };
            if !platform {
                kind = &rule.alt_kind
            }
        }
        let mut it = Item::new(
            "artifacts",
            "artifacts",
            kind,
            &format!("{} › {}", label(self.dir), rule.label),
            p.to_owned(),
            rule.risk,
        );
        it.note = rule.note.clone();
        it.process_guard = rule.process_guard.clone();
        it.require_sibling = rule.markers.clone();
        it.markers = Some(self.dir.to_owned());
        it.git = self.repo.clone();
        it.project = Some(self.dir.to_owned());
        it.activity = self.activity;
        it.strong = rule.risk == Risk::Safe;
        if kind == "node_modules" {
            let pm = if self.markers.contains("pnpm-lock.yaml") {
                "pnpm"
            } else if self.markers.contains("yarn.lock") {
                "yarn"
            } else if self.markers.contains("bun.lockb") || self.markers.contains("bun.lock") {
                "bun"
            } else {
                "npm"
            };
            it.note=format!("Installed JS dependencies; reinstall with `{pm} install` when you need the project again (minutes, network).");
            if pm != "npm" || self.markers.contains("package-lock.json") {
                it.meta.insert("package_manager".into(), pm.into());
            }
            it.meta.insert("project_type".into(), "node".into());
        }
        if rule.group {
            it.meta.insert("group".into(), "true".into());
        }
        Some(it)
    }
}
type Pending = (PathBuf, usize, Option<PathBuf>);
// A directory can match more than one rule (e.g. build), or contain
// multiple sub-targets. Preserve rule order and defer descent until we know
// whether Git and content evidence accept any of the candidates.
struct Candidates {
    choices: Vec<(Item, Option<&'static Rule>)>,
    descend: Option<Pending>,
}
impl Candidates {
    fn single(item: Item) -> Self {
        Self {
            choices: vec![(item, None)],
            descend: None,
        }
    }

    fn resolve(self, states: &status::Index) -> (Vec<Item>, Option<Pending>) {
        use status::Status;
        let mut accepted = Vec::new();
        for (mut it, rule) in self.choices {
            let state = it.git.as_ref().map(|repo| {
                states
                    .get(repo)
                    .and_then(|paths| paths.get(it.first()))
                    .copied()
                    .unwrap_or(Status::Unknown)
            });
            let name = match state {
                Some(Status::Tracked) => {
                    it.report("contains tracked files");
                    it.risk = Risk::Never;
                    "tracked"
                }
                Some(Status::Unknown) => {
                    it.report("git status unavailable");
                    "unknown"
                }
                Some(Status::Ignored) => {
                    it.ignored = true;
                    "ignored"
                }
                Some(Status::Untracked) => "untracked",
                None => "none",
            };
            it.meta.insert("git".into(), name.into());
            if it.kind == "extra-artifact"
                && (!accepted.is_empty() || (it.git.is_some() && !it.ignored))
            {
                continue;
            }
            if let Some(rule) = rule {
                if rule.need_content || rule.generic && !it.ignored {
                    if rule.generic && it.git.is_some() && !it.ignored && !rule.content_beats_ignore
                    {
                        continue;
                    }
                    match evidence(it.first(), rule, it.git.is_some()) {
                        Evidence::Missing => continue,
                        Evidence::Sufficient => (),
                        Evidence::Weak => {
                            it.risk = Risk::Caution;
                            it.warn = "weak evidence of generated output".into();
                            it.veto = true;
                        }
                    }
                }
            }
            accepted.push(it);
            if rule.is_none_or(|r| r.sub.is_empty()) {
                break;
            }
        }
        let next = if accepted.is_empty() {
            self.descend
        } else {
            None
        };
        (accepted, next)
    }
}

// For filtered scans, reserve a fallback slot while walking all roots. Ordering
// matters if Git returns a path that also matches a more specific rule.
enum Group {
    Rules(Candidates),
    Ignored(PathBuf),
    Ready(Vec<Item>),
}

impl Group {
    fn choices(&self) -> &[(Item, Option<&'static Rule>)] {
        match self {
            Self::Rules(candidates) => &candidates.choices,
            Self::Ignored(_) | Self::Ready(_) => &[],
        }
    }
}

fn ignored_dirs(dir: &Path, guard: &Guard) -> Vec<Item> {
    let mut items = Vec::new();
    if let Ok(ignored) = git(
        dir,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    ) {
        for rel in ignored.split('\0').filter_map(|v| v.strip_suffix('/')) {
            let p = dir.join(rel);
            if rel.starts_with('.')
                || !p.starts_with(dir)
                || !real_dir(&p)
                || checkout(&p)
                || guard.protected(&p)
            {
                continue;
            }
            let mut it = Item::new(
                "artifacts",
                "artifacts",
                "ignored-dir",
                &format!("{} › {rel}", label(dir)),
                p,
                Risk::Caution,
            );
            it.ignored = true;
            it.git = Some(dir.to_owned());
            it.project = Some(dir.to_owned());
            it.warn = "unrecognized ignored directory".into();
            items.push(it);
        }
    }
    items
}

#[derive(Default)]
struct Discovery {
    groups: Vec<Group>,
    // Direct candidates precede Git's generic ignored directories. In the
    // parallel walk, completed child searches also precede those fallbacks.
    // Count deferred searches when reconstructing this order after batching.
    children: HashMap<PathBuf, usize>,
}
impl Discovery {
    fn extend(&mut self, other: Self) {
        self.groups.extend(other.groups);
        self.children.extend(other.children);
    }
}

fn discover(
    s: &Settings,
    guard: &Guard,
    first: Pending,
    extra: bool,
    visited: &AtomicUsize,
) -> Discovery {
    let mut out = Discovery::default();
    let mut stack = vec![first];
    while let Some((dir, d, mut repo)) = stack.pop() {
        if crate::cancelled() || visited.fetch_add(1, Ordering::Relaxed) >= 250000 {
            break;
        }
        if d >= s.cfg.max_depth
            || guard.skipped(&dir)
            || !(if d == 0 {
                real_dir(&dir)
            } else {
                guard.local_dir(&dir)
            })
        {
            continue;
        }
        s.progress.directory(&dir);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut markers = HashSet::new();
        let mut dirs = Vec::new();
        let mut activity = 0;
        // The ignored-directory fallback only accepts paths whose first
        // component is visible. An incomplete listing must still ask Git.
        let mut may_have_ignored_dirs = false;
        for entry in entries {
            if crate::cancelled() {
                return out;
            }
            let Ok((e, t)) = entry.and_then(|e| e.file_type().map(|t| (e, t))) else {
                may_have_ignored_dirs = true;
                continue;
            };
            let Ok(n) = e.file_name().into_string() else {
                may_have_ignored_dirs = true;
                continue;
            };
            if !t.is_file() && !n.starts_with('.') {
                may_have_ignored_dirs = true;
            }
            if t.is_symlink() {
                continue;
            }
            if n == ".git" {
                repo = Some(dir.clone());
                activity = activity.max(modified(&e.path().join("index")))
            }
            record_markers(&mut markers, &n);
            if t.is_dir() {
                dirs.push(n)
            }
        }
        let project = Project {
            dir: &dir,
            repo: repo.clone(),
            markers,
            activity,
            extra,
        };
        if d > 0
            && !project.markers.contains(".git")
            && (project.markers.contains("pyvenv.cfg")
                || (project.markers.contains("CACHEDIR.TAG") && valid_tag(&dir)))
        {
            let py = project.markers.contains("pyvenv.cfg");
            let rule = Rule {
                kind: if py { "python-venv" } else { "cachedir-tag" }.into(),
                risk: if py { Risk::Caution } else { Risk::Safe },
                label: label(&dir),
                extra_roots: true,
                ..Default::default()
            };
            if let Some(it) = project.candidate(&dir, &rule) {
                out.groups.push(Group::Rules(Candidates::single(it)));
                continue;
            }
        }
        for n in dirs {
            if matches!(
                n.as_str(),
                ".git" | ".svn" | ".hg" | "Library" | ".Trash" | ".ssh"
            ) {
                continue;
            }
            let p = dir.join(&n);
            if guard.skipped(&p) {
                continue;
            }
            let mut choices = Vec::new();
            for r in matching(&n) {
                if !r.markers.is_empty()
                    && !r
                        .markers
                        .iter()
                        .any(|m| project.markers.contains(m.as_str()))
                {
                    continue;
                }
                let path = if r.sub.is_empty() {
                    p.clone()
                } else {
                    p.join(&r.sub)
                };
                if let Some(it) = project.candidate(&path, r) {
                    choices.push((it, Some(r)));
                }
            }
            if s.cfg.extra_artifacts.contains(&n) && valid_extra(&n) {
                let r = Rule {
                    kind: "extra-artifact".into(),
                    label: n.clone(),
                    risk: Risk::Moderate,
                    ..Default::default()
                };
                if let Some(mut item) = project.candidate(&p, &r) {
                    item.veto = true;
                    choices.push((item, None));
                }
            }
            let descend = (!n.starts_with('.')
                && !matches!(n.as_str(), "node_modules" | "Pods" | "target" | "vendor"))
            .then(|| (p, d + 1, repo.clone()));
            if choices.is_empty() {
                stack.extend(descend);
            } else {
                out.groups
                    .push(Group::Rules(Candidates { choices, descend }));
            }
        }
        // Divide a single projects root among the same bounded pool as sizing.
        let parallel = d < 2 && rayon::current_num_threads() > 1;
        let children = stack.len();
        if parallel && children > 1 {
            let searches: Vec<_> = std::mem::take(&mut stack)
                .into_par_iter()
                .map(|job| discover(s, guard, job, extra, visited))
                .collect();
            for search in searches {
                out.extend(search);
            }
        }
        if may_have_ignored_dirs
            && repo.as_ref() == Some(&dir)
            && !extra
            && s.kind("ignored-dir", "artifacts")
        {
            if parallel {
                out.children.insert(dir.clone(), children);
            }
            if s.recommended_only || s.risk < Risk::Caution {
                out.groups.push(Group::Ignored(dir));
            } else {
                // All fallbacks may be visible. Keep overlapping Git with
                // discovery in other roots, as in the original walk.
                let items = ignored_dirs(&dir, guard);
                if !items.is_empty() {
                    out.groups.push(Group::Ready(items));
                }
            }
        }
    }
    out
}
// Keep each root's traversal budget and precedence independent, while sharing
// Git probes across roots that point into the same checkout.
#[derive(Default)]
struct Search {
    extra: bool,
    visited: AtomicUsize,
    pending: Vec<Pending>,
    items: Vec<Item>,
    fallback: Vec<Item>,
}
impl Search {
    fn discover(&mut self, s: &Settings, guard: &Guard) -> Discovery {
        std::mem::take(&mut self.pending)
            .into_par_iter()
            .map(|job| discover(s, guard, job, self.extra, &self.visited))
            .reduce(Discovery::default, |mut left, right| {
                left.extend(right);
                left
            })
    }

    fn resolve(
        &mut self,
        found: Discovery,
        states: &status::Index,
        guard: &Guard,
        projects: Option<&BTreeSet<PathBuf>>,
    ) {
        let Discovery {
            groups,
            mut children,
        } = found;
        let resolved: Vec<_> = groups
            .into_par_iter()
            .map(|g| match g {
                Group::Rules(c) => c.resolve(states),
                Group::Ready(items) => (items, None),
                Group::Ignored(dir) => {
                    if projects.is_some_and(|paths| {
                        !dir.ancestors().any(|p| paths.contains(p))
                            && !paths
                                .range::<PathBuf, _>(&dir..)
                                .next()
                                .is_some_and(|p| p.starts_with(&dir))
                    }) {
                        (Vec::new(), None)
                    } else {
                        (ignored_dirs(&dir, guard), None)
                    }
                }
            })
            .collect();
        for (accepted, descend) in resolved {
            if let Some((p, _, _)) = &descend {
                if let Some(count) = p.parent().and_then(|dir| children.get_mut(dir)) {
                    *count += 1;
                }
            }
            for it in accepted {
                if it.kind == "ignored-dir"
                    && it
                        .git
                        .as_ref()
                        .and_then(|g| children.get(g))
                        .is_some_and(|n| *n > 1)
                {
                    self.fallback.push(it);
                } else {
                    self.items.push(it);
                }
            }
            self.pending.extend(descend);
        }
    }
}

pub fn scan(s: &Settings, guard: &Guard, now: i64) -> Vec<Item> {
    if !s.kinds.is_empty() && !s.kinds.iter().any(|k| k == "artifacts" || known(k, &s.cfg)) {
        return vec![];
    }
    s.progress.start("artifacts");
    let mut roots: Vec<_> = s.roots.iter().map(|p| (p.clone(), false)).collect();
    if !s.explicit {
        roots.extend(s.wt.iter().map(|p| (p.clone(), false)));
        for rel in [
            "conductor/archived-contexts",
            "Documents/Codex",
            ".gemini/antigravity/scratch",
        ] {
            let p = s.home.join(rel);
            if real_dir(&p) && !roots.iter().any(|(r, _)| p.starts_with(r)) {
                roots.push((p, true))
            }
        }
    }
    let mut searches: Vec<_> = roots
        .into_par_iter()
        .map(|(root, extra)| {
            let repo = find_git(&root);
            Search {
                extra,
                pending: vec![(root, 0, repo)],
                ..Search::default()
            }
        })
        .collect();
    let mut filtered = s.recommended_only || s.risk < Risk::Caution;
    while searches.iter().any(|q| !q.pending.is_empty()) && !crate::cancelled() {
        let found: Vec<_> = searches
            .par_iter_mut()
            .map(|q| q.discover(s, guard))
            .collect();
        // A filtered-out ignored directory can still win a duplicate path
        // or exclude recent files from a project's source activity. Keep
        // probes for both ancestor and descendant projects across all roots.
        // Later passes only descend into candidates from this first walk.
        let groups = || found.iter().flat_map(|d| &d.groups);
        let projects = (filtered && groups().any(|g| matches!(g, Group::Ignored(_)))).then(|| {
            groups()
                .flat_map(Group::choices)
                .filter_map(|(it, _)| it.project.clone())
                .collect()
        });
        filtered = false;
        let states = status::check(
            found
                .iter()
                .flat_map(|d| &d.groups)
                .flat_map(Group::choices)
                .filter(|(it, _)| it.kind != "ignored-dir")
                .filter_map(|(it, rule)| {
                    let repo = it.git.as_deref()?;
                    // Simple built-in rules always accept the path, even if Git
                    // is unavailable. Keep those paths in discovery and source
                    // activity exclusions, but only probe when their status can
                    // affect the report, rule precedence or further descent.
                    let needed = s.kind(&it.kind, &it.provider)
                        || rule.is_none_or(|r| r.generic || r.need_content);
                    Some((repo, it.first(), needed))
                }),
        );
        searches
            .par_iter_mut()
            .zip(found)
            .for_each(|(q, d)| q.resolve(d, &states, guard, projects.as_ref()));
    }
    let mut items: Vec<_> = searches
        .into_iter()
        .flat_map(|q| q.items.into_iter().chain(q.fallback))
        .collect();
    items.sort_by(|a, b| a.first().cmp(b.first()));
    let mut seen = HashSet::new();
    items.retain(|it| seen.insert(it.first().to_owned()));
    if s.recommended_only {
        items.retain(Item::eligible_for_recommendation);
    }
    // Keep all discovered artifacts out of source activity, even when
    // only a subset of projects needs an activity timestamp.
    items.retain(|it| it.risk <= s.risk && s.kind(&it.kind, &it.provider));
    // A project can contain both a safe build and moderate dependencies.
    // Only stop once the source is too recent for every artifact in it.
    let mut projects = HashMap::new();
    for it in &items {
        if let Some(p) = &it.project {
            let age = it.artifact_minimum_age(s.age, s.stale, s.recommended_only);
            let minimum = projects.entry(p.clone()).or_insert(age);
            *minimum = (*minimum).min(age);
        }
    }
    let activity: HashMap<_, _> = projects
        .into_par_iter()
        .map(|(p, minimum)| {
            let newest = source_time(&p, &seen, guard, source_cutoff(now, minimum));
            (p, newest)
        })
        .collect();
    for it in &mut items {
        if let Some(p) = &it.project {
            it.activity = it.activity.max(activity[p]);
        }
    }
    items
}

fn source_cutoff(now: i64, minimum_seconds: u64) -> i64 {
    if minimum_seconds == 0 {
        return i64::MAX;
    }
    // A very large requested duration may not fit in i64 nanoseconds.
    (i128::from(now) - i128::from(minimum_seconds) * 1_000_000_000).max(0) as i64
}

fn source_time(p: &Path, skip: &HashSet<PathBuf>, guard: &Guard, cutoff: i64) -> i64 {
    let mut stack = vec![p.to_owned()];
    let mut newest = 0;
    let mut remaining = 10000;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for e in entries.flatten() {
            if remaining == 0 || crate::cancelled() {
                return i64::MAX;
            }
            remaining -= 1;
            let Ok(t) = e.file_type() else { continue };
            if t.is_file() {
                newest = newest.max(e.metadata().map_or(0, |m| crate::walk::nanos(&m)));
                // A later file can only make the project even more recent.
                // Keep walking at equality: the age filter is inclusive.
                if newest > cutoff {
                    return newest;
                }
            } else if t.is_dir() && !e.file_name().to_string_lossy().starts_with('.') {
                let path = e.path();
                if !skip.contains(&path) && !guard.skipped(&path) && guard.local_dir(&path) {
                    stack.push(path);
                }
            }
        }
    }
    newest
}

#[cfg(test)]
mod activity_tests {
    use super::*;
    use crate::cli::Cli;
    use clap::Parser;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn mixed_project_keeps_the_latest_source_for_safe_builds() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let project = root.join("dev/app");
        for dir in ["node_modules", "target/debug", "src"] {
            fs::create_dir_all(project.join(dir)).unwrap();
        }
        let day = 86_400;
        for (name, days) in [("package.json", 10), ("Cargo.toml", 10), ("src/lib.rs", 12)] {
            fs::File::create(project.join(name))
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(days * day))
                .unwrap();
        }
        let cli = Cli::parse_from(["lu-cleaner", "scan", "--smart"]);
        let s = Settings::new(&cli, root).unwrap();
        let guard = Guard::new(&s).unwrap();
        let now = 15 * day as i64 * 1_000_000_000;
        let items = scan(&s, &guard, now);
        assert!(items.iter().any(|it| it.kind == "node_modules"));
        let build = items.iter().find(|it| it.kind == "rust-target").unwrap();
        assert_eq!(build.activity, 12 * day as i64 * 1_000_000_000);
    }

    #[test]
    fn only_a_strictly_recent_source_can_end_the_walk() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let project = root.join("dev");
        fs::create_dir_all(project.join("src")).unwrap();
        for (name, seconds) in [("package.json", 100), ("src/newer.js", 200)] {
            fs::File::create(project.join(name))
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
                .unwrap();
        }
        let cli = Cli::parse_from(["lu-cleaner", "scan"]);
        let s = Settings::new(&cli, root).unwrap();
        let guard = Guard::new(&s).unwrap();
        let skip = HashSet::new();
        let second = 1_000_000_000;
        let latest = |now, age| source_time(&project, &skip, &guard, source_cutoff(now, age));
        // At the exact cutoff, keep looking for a newer file in a child.
        assert_eq!(latest(101 * second, 1), 200 * second);
        assert_eq!(latest(101 * second - 1, 1), 100 * second);
        assert_eq!(latest(101 * second, 0), 200 * second);
        assert_eq!(latest(101 * second, u64::MAX), 100 * second);
        assert_eq!(latest(201 * second, 1), 200 * second);
    }

    #[test]
    fn ineligible_venv_still_excluded_from_sibling_activity() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let project = root.join("dev/app");
        // Use a visible name so the source walk would enter it without seen.
        fs::create_dir_all(project.join("venv")).unwrap();
        fs::File::create(project.join("venv/pyvenv.cfg")).unwrap();
        fs::create_dir(project.join("node_modules")).unwrap();
        fs::File::create(project.join("package.json"))
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(100))
            .unwrap();
        let cli = Cli::parse_from(["lu-cleaner", "scan", "--smart", "--risk", "caution"]);
        let mut s = Settings::new(&cli, root).unwrap();
        let guard = Guard::new(&s).unwrap();
        let items = scan(&s, &guard, crate::now());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, "node_modules");
        assert_eq!(items[0].activity, 100_000_000_000);

        s.recommended_only = false;
        let manual = scan(&s, &guard, crate::now());
        assert!(manual.iter().any(|it| it.kind == "python-venv"));
    }
}
