use crate::{
    cli::Risk,
    config::{Config, Settings},
    guard::{checkout, real_dir, Guard},
    model::{label, modified, Item},
    system::git,
    walk::dataless,
};
use anyhow::{ensure, Context, Result};
use rayon::prelude::*;
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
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
fn matches(pat: &str, name: &str) -> bool {
    if pat.contains(['*', '?', '[']) {
        glob::Pattern::new(pat).is_ok_and(|p| p.matches(name))
    } else {
        pat == name
    }
}
fn any(pats: &[String], names: &HashSet<String>) -> bool {
    pats.iter().any(|pat| {
        names.contains(pat)
            || (pat.contains(['*', '?', '[']) && names.iter().any(|n| matches(pat, n)))
    })
}
pub fn has_marker(p: &Path, markers: &[String]) -> bool {
    fs::read_dir(p).is_ok_and(|mut es| {
        es.any(|e| {
            e.is_ok_and(|e| {
                markers
                    .iter()
                    .any(|m| matches(m, &e.file_name().to_string_lossy()))
                    && e.file_type().is_ok_and(|t| !t.is_symlink())
            })
        })
    })
}
fn names(dir: &Path) -> HashSet<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| !t.is_symlink()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect()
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
fn tokens(gitroot: &Path, path: &Path) -> Result<(bool, bool)> {
    let rel = path
        .strip_prefix(gitroot)?
        .to_str()
        .context("non-UTF8 git path")?;
    let tracked = !git(gitroot, &["ls-files", "-z", "--cached", "--", rel])?.is_empty();
    // check-ignore cannot use the literal pathspec environment on some Git builds.
    let ignored = crate::system::run(
        std::process::Command::new("git")
            .current_dir(gitroot)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_LITERAL_PATHSPECS")
            .args([
                "-c",
                "core.fsmonitor=false",
                "check-ignore",
                "-q",
                "--",
                rel,
            ]),
        15,
    )
    .is_ok();
    Ok((tracked, ignored))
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
        let (tracked, ignored) = tokens(&g, p)?;
        ensure!(!tracked && (!it.ignored || ignored), "git status changed");
        ensure!(
            !registered(&g)?.iter().any(|wt| wt.starts_with(p)),
            "contains a registered worktree"
        );
    }
    Ok(())
}
pub fn registered(g: &Path) -> Result<Vec<PathBuf>> {
    Ok(git(g, &["worktree", "list", "--porcelain", "-z"])?
        .split('\0')
        .filter_map(|s| s.strip_prefix("worktree ").map(PathBuf::from))
        .collect())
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
struct Project<'a> {
    dir: &'a Path,
    markers: HashSet<String>,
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
        let mut status = "none";
        if let Some(g) = &self.repo {
            match tokens(g, p) {
                Ok((true, _)) => {
                    it.report("contains tracked files");
                    it.risk = Risk::Never;
                    status = "tracked"
                }
                Err(_) => {
                    it.report("git status unavailable");
                    status = "unknown"
                }
                Ok((false, ignored)) => {
                    it.ignored = ignored;
                    status = if ignored { "ignored" } else { "untracked" }
                }
            }
        }
        it.meta.insert("git".into(), status.into());
        if rule.need_content || rule.generic && !it.ignored {
            let content = names(p);
            if !any(&rule.content, &content)
                || (rule.generic
                    && self.repo.is_some()
                    && !it.ignored
                    && !rule.content_beats_ignore)
            {
                return None;
            }
            if self.repo.is_none() && !rule.strong.is_empty() && !any(&rule.strong, &content) {
                it.risk = Risk::Caution;
                it.warn = "weak evidence of generated output".into();
                it.veto = true;
            }
        }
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
fn discover(
    s: &Settings,
    guard: &Guard,
    first: Pending,
    extra: bool,
    visited: &AtomicUsize,
) -> Vec<Item> {
    let mut out = Vec::new();
    let mut stack = vec![first];
    while let Some((dir, d, mut repo)) = stack.pop() {
        if crate::cancelled() || visited.fetch_add(1, Ordering::Relaxed) >= 250000 {
            break;
        }
        if guard.skipped(&dir) || !real_dir(&dir) || d >= s.cfg.max_depth {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut markers = HashSet::new();
        let mut dirs = Vec::new();
        let mut activity = 0;
        for e in entries.flatten() {
            if crate::cancelled() {
                return out;
            }
            let Ok(t) = e.file_type() else { continue };
            let Ok(n) = e.file_name().into_string() else {
                continue;
            };
            if t.is_symlink() {
                continue;
            }
            if n == ".git" {
                repo = Some(dir.clone());
                activity = activity.max(modified(&e.path().join("index")))
            }
            if t.is_dir() {
                dirs.push(n.clone())
            }
            markers.insert(n);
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
                out.push(it);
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
            let mut matched = false;
            for r in matching(&n) {
                if !r.markers.is_empty() && !any(&r.markers, &project.markers) {
                    continue;
                }
                let path = if r.sub.is_empty() {
                    p.clone()
                } else {
                    p.join(&r.sub)
                };
                if let Some(it) = project.candidate(&path, r) {
                    out.push(it);
                    matched = true;
                    if r.sub.is_empty() {
                        break;
                    }
                }
            }
            if matched {
                continue;
            }
            if s.cfg.extra_artifacts.contains(&n) && valid_extra(&n) {
                let r = Rule {
                    kind: "extra-artifact".into(),
                    label: n.clone(),
                    risk: Risk::Moderate,
                    ..Default::default()
                };
                if let Some(mut item) = project.candidate(&p, &r) {
                    if repo.is_none() || item.ignored {
                        item.veto = true;
                        out.push(item);
                        continue;
                    }
                }
            }
            if !n.starts_with('.')
                && !matches!(n.as_str(), "node_modules" | "Pods" | "target" | "vendor")
                && !guard.external(&p)
            {
                stack.push((p, d + 1, repo.clone()));
            }
        }
        // Divide a single projects root among the same bounded pool as sizing.
        if d < 2 && stack.len() > 1 && rayon::current_num_threads() > 1 {
            out.extend(
                std::mem::take(&mut stack)
                    .into_par_iter()
                    .flat_map_iter(|job| discover(s, guard, job, extra, visited))
                    .collect::<Vec<_>>(),
            );
        }
        if repo.as_ref() == Some(&dir) && !extra && s.kind("ignored-dir", "artifacts") {
            if let Ok(ignored) = git(
                &dir,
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
                        || !p.starts_with(&dir)
                        || !real_dir(&p)
                        || checkout(&p)
                        || guard.protected(&p)
                        || out.iter().any(|x| x.first() == p)
                    {
                        continue;
                    }
                    let mut it = Item::new(
                        "artifacts",
                        "artifacts",
                        "ignored-dir",
                        &format!("{} › {rel}", label(&dir)),
                        p,
                        Risk::Caution,
                    );
                    it.ignored = true;
                    it.git = repo.clone();
                    it.project = repo.clone();
                    it.warn = "unrecognized ignored directory".into();
                    out.push(it)
                }
            }
        }
    }
    out
}
pub fn scan(s: &Settings, guard: &Guard) -> Vec<Item> {
    if !s.kinds.is_empty() && !s.kinds.iter().any(|k| k == "artifacts" || known(k, &s.cfg)) {
        return vec![];
    }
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
    let mut items: Vec<_> = roots
        .par_iter()
        .flat_map_iter(|(r, x)| {
            discover(
                s,
                guard,
                (r.clone(), 0, find_git(r)),
                *x,
                &AtomicUsize::new(0),
            )
        })
        .collect();
    items.sort_by(|a, b| a.first().cmp(b.first()));
    let mut seen = HashSet::new();
    items.retain(|it| seen.insert(it.first().to_owned()));
    let projects: HashSet<_> = items.iter().filter_map(|it| it.project.clone()).collect();
    let activity: HashMap<_, _> = projects
        .into_par_iter()
        .map(|p| {
            let newest = source_time(&p, &seen, guard);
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
fn source_time(p: &Path, skip: &HashSet<PathBuf>, guard: &Guard) -> i64 {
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
                newest = newest.max(e.metadata().map_or(0, |m| crate::walk::nanos(&m)))
            } else if t.is_dir()
                && !e.file_name().to_string_lossy().starts_with('.')
                && !skip.contains(&e.path())
                && !guard.skipped(&e.path())
                && !guard.external(&e.path())
                && real_dir(&e.path())
            {
                stack.push(e.path())
            }
        }
    }
    newest
}
