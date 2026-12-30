use crate::{
    cli::Risk,
    config::{title, Settings},
    walk::Stats,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Stamp {
    pub dev: u64,
    pub ino: u64,
    pub ctime: (i64, i64),
}
pub fn stamp(p: &Path) -> Option<Stamp> {
    stamp_from(&p.symlink_metadata().ok()?)
}
pub fn stamp_from(m: &fs::Metadata) -> Option<Stamp> {
    if m.is_symlink() || !(m.is_dir() || m.is_file()) {
        return None;
    }
    Some(Stamp {
        dev: m.dev(),
        ino: m.ino(),
        ctime: (m.ctime(), m.ctime_nsec()),
    })
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct Item {
    pub id: String,
    pub provider: String,
    pub category: String,
    pub category_title: String,
    pub kind: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<PathBuf>,
    pub risk: Risk,
    pub method: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub process_guard: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub require_sibling: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub warn: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, String>,
    pub size: u64,
    pub files: u64,
    pub freed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used: Option<chrono::DateTime<chrono::Utc>>,
    pub age_days: u64,
    pub recommended: bool,
    pub cleanable: bool,
    #[serde(skip)]
    pub stamps: Vec<Stamp>,
    #[serde(skip)]
    pub stats: Vec<Stats>,
    #[serde(skip)]
    pub veto: bool,
    #[serde(skip)]
    pub strong: bool,
    #[serde(skip)]
    pub activity: i64,
    #[serde(skip)]
    pub markers: Option<PathBuf>,
    #[serde(skip)]
    pub git: Option<PathBuf>,
    #[serde(skip)]
    pub ignored: bool,
    #[serde(skip)]
    pub require_force: bool,
}
impl Item {
    pub const MIN_RECOMMENDED_ARTIFACT_AGE: u64 = 86_400;

    pub fn new(provider: &str, cat: &str, kind: &str, name: &str, p: PathBuf, risk: Risk) -> Self {
        Self {
            id: format!("{provider}:{kind}:{}", p.display()),
            provider: provider.into(),
            category: cat.into(),
            category_title: title(cat).into(),
            kind: kind.into(),
            name: name.into(),
            path: Some(p),
            risk,
            method: "delete".into(),
            cleanable: risk != Risk::Never,
            ..Self::default()
        }
    }
    pub fn targets(&self) -> impl Iterator<Item = &PathBuf> {
        self.path.iter().chain(&self.paths)
    }
    fn target_freed(&self, index: usize) -> u64 {
        self.stats.get(index).map_or(self.freed, |s| s.freed)
    }
    // Only additive when the caller has ruled out overlapping targets.
    pub fn disjoint_freed(&self) -> u64 {
        if self.targets().next().is_none() {
            return self.freed;
        }
        self.targets()
            .enumerate()
            .map(|(i, _)| self.target_freed(i))
            .sum()
    }
    pub fn first(&self) -> &Path {
        self.targets().next().map_or(Path::new(""), |p| p.as_path())
    }
    pub fn report(&mut self, why: &str) {
        self.cleanable = false;
        self.method = "report".into();
        self.warn = why.into()
    }
    pub fn can_recommend(risk: Risk, veto: bool) -> bool {
        risk <= Risk::Moderate && !veto
    }
    pub fn eligible_for_recommendation(&self) -> bool {
        self.cleanable && Self::can_recommend(self.risk, self.veto) && !self.require_force
    }
    pub fn finish(&mut self, s: &Settings, now: i64) {
        if self.activity <= 0 && self.category != "artifacts" {
            self.activity = self.stats.iter().map(|x| x.newest).max().unwrap_or(0)
        }
        let age = if self.activity > 0 {
            self.last_used = Some(chrono::DateTime::from_timestamp_nanos(self.activity));
            (now - self.activity).max(0) as u64 / 1_000_000_000
        } else {
            0
        };
        self.age_days = age / 86400;
        self.recommended = self.eligible_for_recommendation()
            && self.warn.is_empty()
            && (self.category != "artifacts" || age >= Self::MIN_RECOMMENDED_ARTIFACT_AGE)
            && (self.strong
                || (self.risk == Risk::Safe && self.size >= 1 << 20)
                || (self.risk == Risk::Moderate && age >= s.stale && age > 0));
    }
    pub fn matches(&self, s: &Settings, now: i64) -> bool {
        s.category(&self.category)
            && s.kind(&self.kind, &self.provider)
            && self.risk <= s.risk
            && (self.size >= s.min || self.method == "command")
            && self.matches_age(s.age, now)
    }

    pub fn artifact_minimum_age(&self, minimum: u64, stale: u64, recommended_only: bool) -> u64 {
        if !recommended_only {
            return minimum;
        }
        // All recommended artifacts must be at least one day old. Without
        // strong evidence, moderate items must also be stale (see finish).
        let age = minimum.max(Self::MIN_RECOMMENDED_ARTIFACT_AGE);
        if self.risk == Risk::Moderate && !self.strong {
            age.max(stale)
        } else {
            age
        }
    }

    pub fn matches_age(&self, minimum: u64, now: i64) -> bool {
        minimum == 0
            || (self.activity > 0 && (now - self.activity).max(0) as u64 / 1_000_000_000 >= minimum)
    }
}
pub fn label(p: &Path) -> String {
    p.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
pub fn modified(p: &Path) -> i64 {
    fs::symlink_metadata(p).map_or(0, |m| crate::walk::nanos(&m))
}
pub fn human(n: u64) -> String {
    let mut x = n as f64;
    for u in ["B", "KB", "MB", "GB", "TB"] {
        if x < 1000. || u == "TB" {
            return if u == "B" {
                format!("{n} B")
            } else {
                format!("{x:.1} {u}")
            };
        }
        x /= 1000.
    }
    unreachable!()
}
pub fn total<'a>(items: impl Iterator<Item = &'a Item>) -> u64 {
    without_overlap(items, false, |_| {})
}

pub fn observed<'a>(items: impl Iterator<Item = &'a Item>) -> u64 {
    without_overlap(items, true, |_| {})
}

pub fn total_and_overlaps<'a>(items: impl Iterator<Item = &'a Item>) -> (u64, HashSet<&'a Path>) {
    let mut overlaps = HashSet::new();
    let sum = without_overlap(items, false, |path| {
        overlaps.insert(path);
    });
    (sum, overlaps)
}

fn without_overlap<'a>(
    items: impl Iterator<Item = &'a Item>,
    allocated: bool,
    mut overlap: impl FnMut(&'a Path),
) -> u64 {
    let mut paths = Vec::new();
    let mut sum = 0;
    for it in items {
        let bytes = if allocated { it.size } else { it.freed };
        if it.targets().next().is_none() {
            sum += bytes;
            continue;
        }
        for (i, p) in it.targets().enumerate() {
            let size = if allocated {
                it.stats.get(i).map_or(it.size, |s| s.size)
            } else {
                it.target_freed(i)
            };
            paths.push((p.as_path(), size));
        }
    }
    // At the same component depth only equal paths can overlap. Keep
    // the first measurement of each path, just as the stable sort does.
    // Keep sorting short lists and deep trees, where hashing every
    // component can cost more than comparing the first few.
    if paths.len() >= 8 {
        let depth = paths[paths.len() - 1].0.components().count();
        if depth <= 24
            && paths
                .iter()
                .all(|(path, _)| path.components().count() == depth)
        {
            let mut seen = HashSet::with_capacity(paths.len());
            for &(path, size) in &paths {
                if seen.insert(path) {
                    sum += size;
                } else {
                    overlap(path);
                }
            }
            return sum;
        }
    }
    // Path sorts by component. Descendants immediately follow their parent,
    // and a stable sort keeps the first measurement of each identical path.
    paths.sort_by_key(|&(path, _)| path);
    let mut previous: Option<&Path> = None;
    for (path, size) in paths {
        if let Some(parent) = previous.filter(|p| path.starts_with(p)) {
            // Toggling either side can change the contribution of the other.
            overlap(parent);
            overlap(path);
        } else {
            sum += size;
            previous = Some(path);
        }
    }
    sum
}

#[test]
fn same_depth_totals_respect_path_equality_and_target_stats() {
    let group = Item {
        paths: (0..8)
            .map(|i| PathBuf::from(format!("/dev/{i}/cache")))
            .collect(),
        stats: (1..=8)
            .map(|n| Stats {
                size: n + 1,
                freed: n,
                ..Stats::default()
            })
            .collect(),
        ..Item::default()
    };
    let command = Item {
        size: 11,
        freed: 3,
        ..Item::default()
    };
    let flat = [&group, &command];
    assert_eq!(total_and_overlaps(flat.into_iter()), (39, HashSet::new()));
    assert_eq!(observed(flat.into_iter()), 55);

    let alias = Item {
        path: Some("/dev//0/./cache/".into()),
        size: 30,
        freed: 21,
        ..Item::default()
    };
    let repeated = Path::new("/dev/0/cache");
    let first = [&alias, &group, &command];
    let last = [&group, &command, &alias];
    assert_eq!(
        total_and_overlaps(first.into_iter()),
        (59, HashSet::from([repeated]))
    );
    assert_eq!(
        total_and_overlaps(last.into_iter()),
        (39, HashSet::from([repeated]))
    );
    assert_eq!(observed(first.into_iter()), 83);
    assert_eq!(observed(last.into_iter()), 55);

    let parent = Item {
        path: Some("/dev/0".into()),
        ..alias
    };
    assert_eq!(
        total_and_overlaps([&group, &command, &parent].into_iter()),
        (59, HashSet::from([repeated, Path::new("/dev/0")]))
    );
}

#[test]
fn overlap_totals_include_commands_and_disjoint_parts_of_groups() {
    let group = Item {
        paths: vec!["/tree/cache".into(), "/tree-extra".into()],
        stats: vec![
            Stats {
                size: 30,
                freed: 20,
                ..Stats::default()
            },
            Stats {
                size: 7,
                freed: 4,
                ..Stats::default()
            },
        ],
        ..Item::default()
    };
    let parent = Item {
        path: Some("/tree".into()),
        size: 100,
        freed: 80,
        ..Item::default()
    };
    let command = Item {
        size: 10,
        freed: 10,
        ..Item::default()
    };
    for items in [
        [&group, &parent, &group, &command],
        [&parent, &command, &group, &group],
    ] {
        assert_eq!(total(items.into_iter()), 94);
        assert_eq!(observed(items.into_iter()), 117);
    }
}

#[test]
fn artifact_age_cutoff_is_inclusive() {
    let now = 1_700_000_000_000_000_000;
    let cutoff = now - 86_400_000_000_000;
    for (activity, old_enough) in [
        (0, false),
        (i64::MAX, false),
        (now + 1, false),
        (cutoff + 1, false),
        (cutoff, true),
        (cutoff - 1, true),
    ] {
        let it = Item {
            activity,
            ..Item::default()
        };
        assert_eq!(
            it.matches_age(Item::MIN_RECOMMENDED_ARTIFACT_AGE, now),
            old_enough
        );
        assert!(it.matches_age(0, now));
    }
}

#[test]
fn moderate_artifacts_need_stale_activity_only_for_recommendations_without_strong_evidence() {
    let day = Item::MIN_RECOMMENDED_ARTIFACT_AGE;
    let mut it = Item {
        risk: Risk::Moderate,
        ..Item::default()
    };
    assert_eq!(it.artifact_minimum_age(0, 14 * day, true), 14 * day);
    assert_eq!(it.artifact_minimum_age(0, 14 * day, false), 0);
    assert_eq!(it.artifact_minimum_age(2 * day, 14 * day, false), 2 * day);
    assert_eq!(it.artifact_minimum_age(0, 0, true), day);
    assert_eq!(it.artifact_minimum_age(30 * day, 14 * day, true), 30 * day);
    it.strong = true;
    assert_eq!(it.artifact_minimum_age(0, 14 * day, true), day);
    it.strong = false;
    it.risk = Risk::Safe;
    assert_eq!(it.artifact_minimum_age(0, 14 * day, true), day);
}
