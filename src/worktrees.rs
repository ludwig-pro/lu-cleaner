use crate::{
    cli::Risk,
    config::Settings,
    guard::{real_dir, Guard},
    model::{label, modified, Item},
    system::git,
};
use anyhow::{bail, ensure, Context, Result};
use rayon::prelude::*;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

fn repos(s: &Settings, g: &Guard) -> Vec<PathBuf> {
    let mut stack: Vec<_> = s
        .configured
        .iter()
        .chain(&s.wt)
        .map(|p| (p.clone(), 0))
        .collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    while let Some((p, d)) = stack.pop() {
        if crate::cancelled() || seen.len() >= 250_000 {
            break;
        }
        if g.skipped(&p) || !real_dir(&p) || !seen.insert(p.clone()) {
            continue;
        }
        let git_dir = p.join(".git");
        if let Ok(meta) = git_dir.symlink_metadata() {
            // Ordinary repositories with no linked checkout need no Git calls.
            if meta.is_file() || (meta.is_dir() && real_dir(&git_dir.join("worktrees"))) {
                out.push(p);
            }
            continue;
        }
        if d >= s.cfg.max_depth {
            continue;
        }
        if let Ok(entries) = fs::read_dir(&p) {
            for e in entries.flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    let name = e.file_name();
                    let n = name.to_string_lossy();
                    if !n.starts_with('.')
                        && !matches!(&*n, "node_modules" | "build" | "Pods" | "target" | "vendor")
                    {
                        stack.push((e.path(), d + 1))
                    }
                }
            }
        }
    }
    out
}
pub fn main_dir(wt: &Path) -> Result<PathBuf> {
    let p = git(
        wt,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let dir = Path::new(&p).canonicalize()?;
    ensure!(dir.ends_with(".git"), "unexpected repository layout");
    Ok(dir.parent().context("missing main repository")?.to_owned())
}
fn inspect(p: &Path, main: &Path) -> Result<Item> {
    ensure!(
        p.join(".git").symlink_metadata()?.is_file() && main_dir(p)? == main,
        "worktree identity mismatch"
    );
    let branch = git(p, &["branch", "--show-current"])?;
    let head = git(p, &["rev-parse", "HEAD"])?;
    let dirty = !git(
        p,
        &["status", "--porcelain=v1", "-z", "--untracked-files=normal"],
    )?
    .is_empty();
    let locked = Path::new(&git(p, &["rev-parse", "--absolute-git-dir"])?)
        .join("locked")
        .exists();
    let orphan = branch.is_empty()
        && git(
            p,
            &[
                "for-each-ref",
                "--contains=HEAD",
                "--format=%(refname)",
                "refs/heads",
            ],
        )?
        .is_empty();
    let merged = git(main, &["merge-base", "--is-ancestor", &head, "HEAD"]).is_ok();
    let unpushed = git(p, &["rev-list", "--count", "@{upstream}..HEAD"])
        .ok()
        .and_then(|n| n.parse::<u64>().ok());
    let mut tool = "git";
    for (needle, x) in [
        (".codex", "codex"),
        (".claude", "claude"),
        (".cursor", "cursor"),
        ("conductor", "conductor"),
        (".superset", "superset"),
    ] {
        if p.components().any(|c| c.as_os_str() == needle) {
            tool = x;
            break;
        }
    }
    let display = if branch.is_empty() {
        &head[..head.len().min(12)]
    } else {
        &branch
    };
    let mut it = Item::new(
        "worktrees",
        "worktrees",
        &format!("{tool}-worktree"),
        &format!("{} › {display}", label(main)),
        p.to_owned(),
        Risk::Moderate,
    );
    it.method = "worktree".into();
    it.git = Some(main.to_owned());
    it.project = Some(p.to_owned());
    it.meta = BTreeMap::from([
        ("branch".into(), branch),
        ("head".into(), head),
        ("tool".into(), tool.into()),
        ("dirty".into(), dirty.to_string()),
        ("merged".into(), merged.to_string()),
        ("locked".into(), locked.to_string()),
        ("main".into(), main.display().to_string()),
    ]);
    if let Some(n) = unpushed {
        it.meta.insert("unpushed".into(), n.to_string());
    }
    it.activity = modified(p).max(modified(&p.join(".git")));
    it.veto = !merged || unpushed.unwrap_or(1) > 0;
    if dirty || locked || orphan {
        it.risk = Risk::Caution;
        it.require_force = true;
        it.warn = if locked {
            "locked worktree"
        } else if dirty {
            "uncommitted changes"
        } else {
            "commits on no branch"
        }
        .into();
    }
    if [
        ".env",
        ".env.local",
        ".env.production",
        ".env.development",
        "credentials.json",
    ]
    .iter()
    .any(|n| p.join(n).exists())
    {
        it.risk = Risk::Caution;
        it.warn = "local secrets could be lost".into();
    }
    if orphan {
        it.report("detached commit is not on any branch")
    }
    Ok(it)
}
pub fn scan(s: &Settings, g: &Guard) -> Vec<Item> {
    if !s.category("worktrees")
        || (!s.kinds.is_empty()
            && !s
                .kinds
                .iter()
                .any(|k| k == "worktrees" || k.ends_with("-worktree")))
    {
        return Vec::new();
    }
    let mut mains: Vec<_> = repos(s, g)
        .par_iter()
        .filter_map(|p| main_dir(p).ok())
        .collect();
    mains.sort();
    mains.dedup();
    mains
        .par_iter()
        .flat_map_iter(|main| {
            crate::artifacts::registered(main)
                .unwrap_or_default()
                .into_iter()
                .filter(move |p| p != main && !g.protected(p) && real_dir(p))
                .filter_map(move |p| inspect(&p, main).ok())
        })
        .collect()
}
pub fn remove(it: &Item, force: bool, dry: bool) -> Result<()> {
    let main = it.git.as_deref().context("missing repository")?;
    let p = it.first();
    ensure!(
        crate::artifacts::registered(main)?.iter().any(|w| w == p),
        "worktree registration changed"
    );
    let current = inspect(p, main)?;
    ensure!(
        it.meta == current.meta && it.warn == current.warn,
        "worktree changed since scan"
    );
    ensure!(force || !current.require_force, "worktree needs --force");
    if current.meta["branch"].is_empty()
        && git(
            p,
            &[
                "for-each-ref",
                "--contains=HEAD",
                "--format=%(refname)",
                "refs/heads",
            ],
        )?
        .is_empty()
    {
        bail!("detached commit is not on any branch")
    }
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
        if current.meta["locked"] == "true" {
            args.push("--force")
        }
    }
    args.push("--");
    args.push(p.to_str().context("non-UTF8 worktree")?);
    if !dry {
        git(main, &args)?;
    }
    Ok(())
}
