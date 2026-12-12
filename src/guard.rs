use crate::{
    config::Settings,
    model::{stamp, Item},
    walk::dataless,
};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::LazyLock,
};
use unicode_normalization::UnicodeNormalization;

#[derive(Deserialize)]
struct Rules {
    system: Vec<String>,
    deny: Vec<String>,
    protect: Vec<String>,
}
static RULES: LazyLock<Rules> =
    LazyLock::new(|| serde_json::from_str(include_str!("../data/guard.json")).unwrap());
pub(crate) fn key(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase().nfc().collect::<String>())
}
// Only accept Darwin's private per-user temp directory, never an arbitrary
// TMPDIR outside the user's home.
pub fn temp_root(home: &Path) -> Option<PathBuf> {
    let path = std::env::temp_dir().canonicalize().ok()?;
    let meta = path.metadata().ok()?;
    let private = cfg!(target_os = "macos")
        && path
            .strip_prefix("/private/var/folders")
            .is_ok_and(|x| x.components().count() == 3 && x.ends_with("T"))
        && meta.mode() & 0o077 == 0;
    (meta.is_dir()
        && meta.uid() == unsafe { libc::geteuid() }
        && (private || path.starts_with(home)))
    .then_some(path)
}
pub fn real_dir(p: &Path) -> bool {
    p.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && !dataless(&m))
}
pub fn checkout(p: &Path) -> bool {
    p.join(".git").symlink_metadata().is_ok()
        || (p.join("HEAD").is_file() && p.join("objects").is_dir() && p.join("refs").is_dir())
}
pub fn no_links(path: &Path) -> bool {
    path.is_absolute()
        && path.components().all(|c| {
            matches!(
                c,
                std::path::Component::RootDir | std::path::Component::Normal(_)
            )
        })
        && path.ancestors().all(|p| {
            p.symlink_metadata()
                .is_ok_and(|m| !m.is_symlink() && !dataless(&m))
        })
}
pub struct Guard {
    roots: Vec<PathBuf>,
    protected: Vec<PathBuf>,
    deny: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
    home: PathBuf,
    dev: u64,
    cloud: Vec<PathBuf>,
}
impl Guard {
    // Inspection can enter ancestors of protected data (e.g. ~/Library).
    // Prune at these boundaries and never relax deletion guards.
    pub(crate) fn inventory_boundaries(&self) -> impl Iterator<Item = &Path> {
        self.protected
            .iter()
            .chain(&self.excluded)
            .chain(&self.cloud)
            .map(PathBuf::as_path)
    }
    pub fn new(s: &Settings) -> Result<Self> {
        let home = &s.home;
        let dev = home.metadata()?.dev();
        let mut protected: Vec<_> = s.protect.iter().chain(&s.exclude).map(|p| key(p)).collect();
        protected.push(key(&crate::config::path(home)));
        protected.push(key(&crate::config::state(home)));
        for rule in &RULES.protect {
            if rule.contains('*') {
                let pattern = format!(
                    "{}/{}",
                    glob::Pattern::escape(&home.to_string_lossy()),
                    rule
                );
                if let Ok(paths) = glob::glob(&pattern) {
                    protected.extend(paths.flatten().map(|p| key(&p)))
                }
            } else {
                protected.push(key(&home.join(rule)))
            }
        }
        let roots = s
            .roots
            .iter()
            .chain(&s.wt)
            .chain(&s.configured)
            .map(|p| key(p))
            .collect();
        let deny = RULES
            .deny
            .iter()
            .map(|p| key(&home.join(p)))
            .chain(RULES.system.iter().map(|p| key(Path::new(p))))
            .collect();
        let excluded = s.exclude.iter().map(|p| key(p)).collect();
        let cloud = [
            "Library/Containers",
            "Library/Group Containers",
            "Library/Mobile Documents",
            "Library/CloudStorage",
        ]
        .iter()
        .map(|p| home.join(p))
        .collect();
        Ok(Self {
            roots,
            protected,
            deny,
            excluded,
            home: home.clone(),
            dev,
            cloud,
        })
    }
    pub fn skipped(&self, p: &Path) -> bool {
        self.cloud.iter().any(|d| p.starts_with(d))
            || (!self.excluded.is_empty() && self.excluded.iter().any(|x| key(p).starts_with(x)))
    }
    pub fn protected(&self, p: &Path) -> bool {
        let k = key(p);
        self.deny.contains(&k)
            || self.roots.iter().any(|x| x.starts_with(&k))
            || self
                .protected
                .iter()
                .any(|x| k.starts_with(x) || x.starts_with(&k))
            || self.skipped(p)
    }
    pub fn external(&self, p: &Path) -> bool {
        p.symlink_metadata().map_or(true, |m| m.dev() != self.dev)
    }
    pub fn validate(&self, p: &Path, s: &Settings) -> Result<()> {
        ensure!(
            p.to_str().is_some() && no_links(p) && p.canonicalize()? == p,
            "symlink, cloud placeholder or unresolved path"
        );
        ensure!(
            !self.protected(p) && !self.external(p),
            "protected path or different volume"
        );
        let temp = temp_root(&self.home);
        let allowed = std::iter::once(&self.home)
            .chain(&temp)
            .chain(&s.roots)
            .chain(&s.wt)
            .any(|root| {
                root.components().count() >= 3
                    && !RULES.system.iter().any(|x| key(root) == key(Path::new(x)))
                    && p != root
                    && p.starts_with(root)
                    && root
                        .metadata()
                        .is_ok_and(|m| m.uid() == unsafe { libc::geteuid() })
            });
        ensure!(allowed, "outside owned home and project roots");
        for bad in [
            "/System",
            "/Library",
            "/Applications",
            "/usr",
            "/bin",
            "/sbin",
            "/etc",
            "/dev",
            "/private/etc",
            "/private/var/db",
        ] {
            ensure!(!p.starts_with(bad), "system path");
        }
        ensure!(
            p.symlink_metadata()?.uid() == unsafe { libc::geteuid() },
            "target owned by another user"
        );
        ensure!(
            !p.components()
                .any(|x| x.as_os_str().eq_ignore_ascii_case(".git")),
            "git metadata"
        );
        Ok(())
    }
    pub fn check(&self, s: &Settings, it: &Item) -> Result<()> {
        ensure!(it.cleanable && it.method != "report", "report only");
        ensure!(
            it.targets().count() == it.stamps.len() && !it.stamps.is_empty(),
            "no verified targets"
        );
        for (i, p) in it.targets().enumerate() {
            self.validate(p, s)?;
            ensure!(
                stamp(p).as_ref() == it.stamps.get(i),
                "target changed since scan"
            );
            if it.method != "worktree" {
                ensure!(!checkout(p), "git repository")
            }
            if !it.require_sibling.is_empty() {
                let parent = it
                    .markers
                    .as_deref()
                    .or_else(|| p.parent())
                    .context("no parent")?;
                ensure!(
                    crate::artifacts::has_marker(parent, &it.require_sibling),
                    "missing project marker"
                );
            }
        }
        Ok(())
    }
}
