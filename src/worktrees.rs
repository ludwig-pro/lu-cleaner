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
    collections::{BTreeMap, HashMap, HashSet},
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
        s.progress.directory(&p);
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
struct Layout {
    main: PathBuf,
    admin: PathBuf,
}

#[derive(Default)]
pub struct Registration {
    pub paths: Vec<PathBuf>,
    main_head: Option<String>,
}

pub fn registered(repo: &Path) -> Result<Registration> {
    let list = git(repo, &["worktree", "list", "--porcelain", "-z"])?;
    let mut result = Registration::default();
    for record in list.split("\0\0") {
        let mut fields = record.split('\0');
        if let Some(path) = fields.next().and_then(|s| s.strip_prefix("worktree ")) {
            let path = PathBuf::from(path);
            if path == repo {
                result.main_head = fields.find_map(|s| s.strip_prefix("HEAD ").map(str::to_owned));
            }
            result.paths.push(path);
        }
    }
    ensure!(!result.paths.is_empty(), "missing worktree list");
    Ok(result)
}

fn layout(wt: &Path) -> Result<Layout> {
    let paths = git(
        wt,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
            "--absolute-git-dir",
        ],
    )?;
    let (common, admin) = paths.split_once('\n').context("missing Git directory")?;
    // rev-parse separates paths with newlines, unlike worktree list -z.
    let (common, admin) = if admin.contains('\n') {
        (
            PathBuf::from(git(
                wt,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )?),
            PathBuf::from(git(wt, &["rev-parse", "--absolute-git-dir"])?),
        )
    } else {
        (PathBuf::from(common), PathBuf::from(admin))
    };
    let dir = common.canonicalize()?;
    ensure!(
        dir.ends_with(".git") && admin.is_absolute(),
        "unexpected repository layout"
    );
    Ok(Layout {
        main: dir.parent().context("missing main repository")?.to_owned(),
        admin,
    })
}

fn activity(p: &Path) -> i64 {
    modified(p).max(modified(&p.join(".git")))
}

fn recent(used: i64, now: i64, minimum: u64) -> bool {
    used > 0 && (now - used).max(0) as u64 / 1_000_000_000 < minimum
}

#[test]
fn worktree_age_keeps_older_and_unknown_activity() {
    let now = 1_700_000_000_000_000_000;
    let cutoff = now - 86_400_000_000_000;
    assert!(!recent(0, now, 86400));
    assert!(!recent(cutoff - 1, now, 86400));
    assert!(!recent(cutoff, now, 86400));
    assert!(recent(cutoff + 1, now, 86400));
    assert!(recent(now + 1, now, 86400));
    assert!(!recent(now, now, 0));
}

struct Status {
    branch: String,
    head: String,
    dirty: bool,
    unpushed: Option<u64>,
}

fn status(p: &Path) -> Result<Status> {
    // One coherent snapshot of HEAD, the branch, its upstream and the
    // working tree. Only parse headers before the first change record:
    // renamed files can include arbitrary text in the second NUL field.
    let output = git(
        p,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--ahead-behind",
            "-z",
            "--untracked-files=normal",
        ],
    )?;
    let (mut branch, mut head, mut unpushed) = (None, None, None);
    let mut dirty = false;
    for field in output.split_terminator('\0') {
        if let Some(value) = field.strip_prefix("# branch.oid ") {
            head = Some(value);
        } else if let Some(value) = field.strip_prefix("# branch.head ") {
            branch = Some(value);
        } else if let Some(value) = field.strip_prefix("# branch.ab +") {
            unpushed = value
                .split_once(' ')
                .and_then(|(ahead, _)| ahead.parse().ok());
        } else if !field.starts_with("# ") {
            dirty = true;
            break;
        }
    }
    let head = head.context("missing worktree HEAD")?;
    ensure!(
        matches!(head.len(), 40 | 64) && head.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid worktree HEAD"
    );
    let branch = match branch.context("missing worktree branch")? {
        // A branch can literally be named "(detached)".
        "(detached)" => git(p, &["branch", "--show-current"])?,
        value => value.to_owned(),
    };
    Ok(Status {
        branch,
        head: head.to_owned(),
        dirty,
        unpushed,
    })
}

fn tool(p: &Path) -> &'static str {
    for (needle, x) in [
        (".codex", "codex"),
        (".claude", "claude"),
        (".cursor", "cursor"),
        ("conductor", "conductor"),
        (".superset", "superset"),
    ] {
        if p.components().any(|c| c.as_os_str() == needle) {
            return x;
        }
    }
    "git"
}

fn inspect(p: &Path, main: &Path, known: Option<&Layout>, main_head: Option<&str>) -> Result<Item> {
    let fresh;
    let dirs = match known {
        Some(dirs) => dirs,
        None => {
            fresh = layout(p)?;
            &fresh
        }
    };
    ensure!(
        p.join(".git").symlink_metadata()?.is_file() && dirs.main == main,
        "worktree identity mismatch"
    );
    let Status {
        branch,
        head,
        dirty,
        unpushed,
    } = status(p)?;
    let locked = dirs.admin.join("locked").exists();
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
    // A new checkout often points at the same commit as the main worktree.
    // Removal still runs the ancestry check again against the live HEAD.
    let merged = main_head == Some(&head)
        || git(main, &["merge-base", "--is-ancestor", &head, "HEAD"]).is_ok();
    let tool = tool(p);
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
    it.activity = activity(p);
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
    // Even a clean, merged worktree starts at moderate risk.
    if s.risk < Risk::Moderate
        || !s.category("worktrees")
        || (!s.kinds.is_empty()
            && !s
                .kinds
                .iter()
                .any(|k| k == "worktrees" || k.ends_with("-worktree")))
    {
        return Vec::new();
    }
    s.progress.start("worktrees");
    let layouts: HashMap<_, _> = repos(s, g)
        .into_par_iter()
        .filter_map(|p| layout(&p).ok().map(|dirs| (p, dirs)))
        .collect();
    let mut mains: Vec<_> = layouts.values().map(|dirs| &dirs.main).collect();
    mains.sort();
    mains.dedup();
    let layouts = &layouts;
    // A later cutoff is conservative. The report still applies the exact
    // filter at scan start after inspecting any borderline checkouts.
    let now = crate::now();
    // Worktrees start at moderate risk and never carry a strong
    // recommendation. They must be stale and at least one second old.
    let minimum = if s.recommended_only {
        s.age.max(s.stale).max(1)
    } else {
        s.age
    };
    mains
        .into_par_iter()
        .flat_map(|main| {
            let registration = registered(main).unwrap_or_default();
            registration
                .paths
                .into_par_iter()
                .filter(move |p| p != main && !g.protected(p) && real_dir(p))
                // Registration can lead to checkouts of any kind. Once we
                // have their paths, classification needs no Git status probe.
                .filter(|p| {
                    s.kinds.is_empty() || s.kind(&format!("{}-worktree", tool(p)), "worktrees")
                })
                .filter_map(move |p| {
                    // Missing activity falls back to tree sizing in Item::finish.
                    if minimum != 0 && recent(activity(&p), now, minimum) {
                        return None;
                    }
                    inspect(&p, main, layouts.get(&p), registration.main_head.as_deref()).ok()
                })
        })
        .collect()
}
pub fn remove(it: &Item, force: bool, dry: bool) -> Result<()> {
    let main = it.git.as_deref().context("missing repository")?;
    let p = it.first();
    ensure!(
        registered(main)?.paths.iter().any(|w| w == p),
        "worktree registration changed"
    );
    let current = inspect(p, main, None, None)?;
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
