use crate::{
    config::Settings,
    model::{stamp, Item},
    walk::dataless,
};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::{
    collections::HashSet,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{LazyLock, OnceLock},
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
    if p.as_os_str().is_ascii() {
        return p.as_os_str().to_ascii_lowercase().into();
    }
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
// Before the first possible match, screen candidates against a single
// compact index of literal protections and fixed wildcard prefixes.
// Afterwards, reuse the exact same boundary lookup as an eager guard.
#[derive(Default)]
struct ScanGlobs {
    screen: Vec<PathBuf>,
    patterns: Vec<String>,
    expanded: OnceLock<Vec<PathBuf>>,
}

fn expand_glob(pattern: &str, paths: &mut Vec<PathBuf>) {
    if let Ok(matches) = glob::glob(pattern) {
        paths.extend(matches.flatten().map(|p| key(&p)))
    }
}

pub struct Guard {
    scan_globs: Option<ScanGlobs>,
    roots: Vec<PathBuf>,
    protected: Vec<PathBuf>,
    globs: Vec<Vec<glob::Pattern>>,
    home_key: PathBuf,
    deny: HashSet<PathBuf>,
    excluded: Vec<PathBuf>,
    home: PathBuf,
    dev: u64,
    cloud: Vec<PathBuf>,
}
// Path ordering compares components, so a directory and all its descendants
// are contiguous. Keep only the outer boundary of each protected subtree.
fn compact(paths: &mut Vec<PathBuf>) {
    paths.sort_unstable();
    paths.dedup_by(|path, prev| path.starts_with(prev));
}
/// Requires sorted, disjoint subtree roots.
pub(crate) fn overlaps(boundaries: &[PathBuf], path: &Path) -> bool {
    let i = boundaries.partition_point(|p| p.as_path() < path);
    // The only possible ancestor is the previous boundary. The first
    // boundary at or after path covers equality and descendants.
    (i > 0 && path.starts_with(&boundaries[i - 1]))
        || boundaries.get(i).is_some_and(|p| p.starts_with(path))
}
impl Guard {
    // Inspection can enter ancestors of protected data (e.g. ~/Library).
    // Prune at these boundaries and never relax deletion guards.
    pub(crate) fn inventory_boundaries(&self) -> impl Iterator<Item = &Path> {
        self.boundaries()
            .iter()
            .chain(&self.cloud)
            .map(PathBuf::as_path)
    }
    fn boundaries(&self) -> &[PathBuf] {
        let Some(scan) = &self.scan_globs else {
            return &self.protected;
        };
        scan.expanded.get_or_init(|| {
            let mut paths = self.protected.clone();
            for pattern in &scan.patterns {
                expand_glob(pattern, &mut paths);
            }
            compact(&mut paths);
            paths
        })
    }

    fn overlaps_protection(&self, path: &Path) -> bool {
        if let Some(scan) = &self.scan_globs {
            if let Some(paths) = scan.expanded.get() {
                return overlaps(paths, path);
            }
            if !overlaps(&scan.screen, path) {
                return false;
            }
            // A literal protection already settles the query, even under
            // a wildcard prefix. No filesystem expansion is needed.
            if overlaps(&self.protected, path) {
                return true;
            }
        }
        overlaps(self.boundaries(), path)
    }

    pub fn new(s: &Settings) -> Result<Self> {
        Self::build(s, false)
    }

    pub fn for_scan(s: &Settings) -> Result<Self> {
        Self::build(s, true)
    }

    fn build(s: &Settings, defer_globs: bool) -> Result<Self> {
        let mut scan_globs = defer_globs.then(ScanGlobs::default);
        let home = &s.home;
        let dev = home.metadata()?.dev();
        let mut protected: Vec<_> = s.protect.iter().chain(&s.exclude).map(|p| key(p)).collect();
        protected.push(key(&crate::config::path(home)));
        protected.push(key(&crate::config::state(home)));
        let mut globs = Vec::new();
        for rule in &RULES.protect {
            if rule.contains('*') {
                let components = key(Path::new(rule));
                globs.push(
                    components
                        .iter()
                        .take_while(|part| *part != "**")
                        .map(|part| glob::Pattern::new(&part.to_string_lossy()))
                        .collect::<Result<Vec<_>, _>>()?,
                );
                let pattern = format!(
                    "{}/{}",
                    glob::Pattern::escape(&home.to_string_lossy()),
                    rule
                );
                if let Some(scan) = &mut scan_globs {
                    // Only a literal directory prefix can rule out overlap.
                    // Leave all wildcard matching to the same filesystem glob.
                    let literal: PathBuf = Path::new(rule)
                        .iter()
                        .take_while(|part| !part.to_string_lossy().contains(['*', '?', '[']))
                        .collect();
                    scan.screen.push(key(
                        &Path::new(home.to_string_lossy().as_ref()).join(literal)
                    ));
                    scan.patterns.push(pattern);
                } else {
                    expand_glob(&pattern, &mut protected);
                }
            } else {
                protected.push(key(&home.join(rule)))
            }
        }
        compact(&mut protected);
        if let Some(scan) = &mut scan_globs {
            scan.screen.extend_from_slice(&protected);
            compact(&mut scan.screen);
        }
        let mut roots: Vec<_> = s
            .roots
            .iter()
            .chain(&s.wt)
            .chain(&s.configured)
            .map(|p| key(p))
            .collect();
        roots.sort_unstable();
        roots.dedup();
        let deny = RULES
            .deny
            .iter()
            .map(|p| key(&home.join(p)))
            .chain(RULES.system.iter().map(|p| key(Path::new(p))))
            .collect();
        let mut excluded = s.exclude.iter().map(|p| key(p)).collect();
        compact(&mut excluded);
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
            scan_globs,
            globs,
            home_key: key(home),
            deny,
            excluded,
            home: home.clone(),
            dev,
            cloud,
        })
    }
    // Match the shared prefix only. Either the target or the protected
    // path can be the ancestor. For a recursive ** we conservatively stop
    // at the last fixed-depth component.
    fn touches_glob(&self, path: &Path) -> bool {
        let k = key(path);
        let Ok(rel) = k.strip_prefix(&self.home_key) else {
            return self.home_key.starts_with(&k);
        };
        self.globs.iter().any(|parts| {
            parts
                .iter()
                .zip(rel.iter())
                .all(|(pat, name)| pat.matches(&name.to_string_lossy()))
        })
    }
    // Only filesystem state can change within a cleanup plan. Re-expand
    // globs for every potential overlap, including newly created matches.
    pub fn refresh(&mut self, s: &Settings, it: &Item) -> Result<()> {
        if it.targets().any(|p| self.touches_glob(p)) || self.home.metadata()?.dev() != self.dev {
            *self = Self::new(s)?;
        }
        Ok(())
    }
    pub fn skipped(&self, p: &Path) -> bool {
        self.cloud.iter().any(|d| p.starts_with(d))
            || (!self.excluded.is_empty() && {
                let k = key(p);
                let i = self.excluded.partition_point(|x| x <= &k);
                i > 0 && k.starts_with(&self.excluded[i - 1])
            })
    }
    pub fn protected(&self, p: &Path) -> bool {
        let k = key(p);
        self.deny.contains(&k)
            || self
                .roots
                .get(self.roots.partition_point(|x| x < &k))
                .is_some_and(|x| x.starts_with(&k))
            || self.overlaps_protection(&k)
            || self.cloud.iter().any(|d| p.starts_with(d))
    }
    pub fn external(&self, p: &Path) -> bool {
        p.symlink_metadata()
            .map_or(true, |m| self.external_device(m.dev()))
    }
    pub fn external_device(&self, dev: u64) -> bool {
        dev != self.dev
    }
    pub fn local_dir(&self, p: &Path) -> bool {
        p.symlink_metadata()
            .is_ok_and(|m| m.is_dir() && !dataless(&m) && m.dev() == self.dev)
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
                    && p != root
                    && p.starts_with(root)
                    && {
                        let k = key(root);
                        !RULES.system.iter().any(|x| k == key(Path::new(x)))
                    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn indexed_boundaries_match_both_directions_of_the_component_check() {
        let paths = [
            "/a/b",
            "/a/b/c",
            "/a/b/d",
            "/a/b",
            "/a/b-2",
            "/É/private",
            "/é/private/z",
            "/f/g",
        ]
        .map(|p| key(Path::new(p)));
        let mut compacted = paths.to_vec();
        compact(&mut compacted);
        assert_eq!(compacted.len(), 4);
        for p in [
            "/",
            "/a",
            "/a/b",
            "/a/b/c",
            "/a/b/other",
            "/a/b-2/sub",
            "/a/b-3",
            "/A/B/Z",
            "/a/bb",
            "/E\u{301}",
            "/é/PRIVATE",
            "/é/private/a",
            "/é/public",
            "/z",
        ] {
            let k = key(Path::new(p));
            let expected = paths.iter().any(|d| d.starts_with(&k) || k.starts_with(d));
            assert_eq!(overlaps(&compacted, &k), expected, "{p}");
        }
    }

    #[test]
    fn deferred_matches_agree_with_eager_boundaries() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap().join("Café[*?]");
        let cli = crate::cli::Cli::parse_from(["lu-cleaner", "scan"]);
        let paths = [
            ".claude/projects/Café/memory",
            ".codex/state_10.sqlite-wal",
            ".codex/goals_2.sqlite",
            ".codex/memories_3.sqlite",
        ];
        for name in paths {
            std::fs::create_dir_all(home.join(name)).unwrap();
        }
        let mut s = Settings::new(&cli, home.clone()).unwrap();
        s.protect.push(home.join("literal/child"));
        let eager = Guard::new(&s).unwrap();
        let scan = Guard::for_scan(&s).unwrap();
        for path in [
            "literal",
            "literal/child/note",
            ".claude/projects-other",
            ".codex-other",
            "Developer/app/node_modules",
        ] {
            let p = home.join(path);
            assert_eq!(scan.protected(&p), eager.protected(&p), "{path}");
        }
        assert!(scan.scan_globs.as_ref().unwrap().expanded.get().is_none());
        for path in [
            ".CLAUDE/PROJECTS/CAFE\u{301}",
            ".claude/projects/Café/memory/note",
            ".CODEX/GOALS_2.SQLITE",
            ".codex/state_10.sqlite-wal/db",
            ".codex/memories_3.sqlite",
        ] {
            let p = home.join(path);
            assert!(eager.protected(&p) && scan.protected(&p), "{path}");
        }
        for path in [".claude/projects/Café/log", ".codex/goals_absent.sqlite"] {
            let p = home.join(path);
            assert!(!eager.protected(&p) && !scan.protected(&p), "{path}");
        }
        let inventory = Guard::for_scan(&s).unwrap();
        let blocked: HashSet<_> = inventory.inventory_boundaries().collect();
        assert_eq!(blocked, eager.inventory_boundaries().collect());
    }

    #[test]
    fn first_overlap_expands_all_patterns_without_losing_nested_literals() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let cli = crate::cli::Cli::parse_from(["lu-cleaner", "scan"]);
        let mut s = Settings::new(&cli, home.clone()).unwrap();
        s.protect.push(home.join(".codex/work/private"));
        let project = home.join(".claude/projects/Example");
        std::fs::create_dir_all(project.join("memory")).unwrap();
        let scan = Guard::for_scan(&s).unwrap();
        assert!(scan.protected(&home.join(".codex/work/private/note")));
        assert!(scan.scan_globs.as_ref().unwrap().expanded.get().is_none());
        assert!(!scan.protected(&home.join(".CODEX/sessions/archive")));
        assert!(scan.scan_globs.as_ref().unwrap().expanded.get().is_some());
        assert!(scan.protected(&project));
        assert!(scan.protected(&home.join(".codex/work")));
        assert!(scan.protected(&home.join(".codex/work/private/note")));
        assert!(!scan.protected(&home.join(".codex/work/public")));
        assert_eq!(scan.boundaries(), Guard::new(&s).unwrap().boundaries());
    }

    #[test]
    fn scan_expands_on_first_overlap_and_reuses_that_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let cli = crate::cli::Cli::parse_from(["lu-cleaner", "scan"]);
        let s = Settings::new(&cli, home.clone()).unwrap();
        let scan = Guard::for_scan(&s).unwrap();
        let project = home.join(".claude/projects/example");
        assert!(!scan.protected(&home.join("unrelated")));
        std::fs::create_dir_all(project.join("memory")).unwrap();
        assert!(scan.protected(&project));
        let next = home.join(".claude/projects/second");
        std::fs::create_dir_all(next.join("memory")).unwrap();
        assert!(!scan.protected(&next));
        assert!(Guard::new(&s).unwrap().protected(&next));
    }

    #[test]
    fn cleanup_refreshes_new_wildcard_matches_including_grouped_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let cli = crate::cli::Cli::parse_from(["lu-cleaner", "scan"]);
        let s = Settings::new(&cli, home.clone()).unwrap();
        let mut guard = Guard::new(&s).unwrap();
        let state = home.join(".codex/state_10.sqlite-wal");
        let project = home.join(".claude/projects/example");
        assert!(guard.touches_glob(&project.join("MEMORY/note.md")));
        assert!(guard.touches_glob(&home.join(".CODEX/GOALS_2.sqlite")));
        assert!(!guard.touches_glob(&project.join("session.jsonl")));
        assert!(!guard.touches_glob(&home.join(".codex/sessions/archive.jsonl")));
        for (target, new_path) in [(&state, state.clone()), (&project, project.join("memory"))] {
            assert!(!guard.protected(target));
            std::fs::create_dir_all(new_path.parent().unwrap()).unwrap();
            std::fs::write(&new_path, "keep").unwrap();
            let it = Item {
                paths: vec![home.join("unrelated"), target.clone()],
                ..Item::default()
            };
            guard.refresh(&s, &it).unwrap();
            assert!(guard.protected(target));
            assert!(guard.protected(&new_path));
        }
    }
}
