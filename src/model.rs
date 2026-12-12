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
    let m = p.symlink_metadata().ok()?;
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
    pub fn first(&self) -> &Path {
        self.targets().next().map_or(Path::new(""), |p| p.as_path())
    }
    pub fn report(&mut self, why: &str) {
        self.cleanable = false;
        self.method = "report".into();
        self.warn = why.into()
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
        self.recommended = self.cleanable
            && self.risk <= Risk::Moderate
            && !self.veto
            && !self.require_force
            && self.warn.is_empty()
            && (self.category != "artifacts" || age >= 86400)
            && (self.strong
                || (self.risk == Risk::Safe && self.size >= 1 << 20)
                || (self.risk == Risk::Moderate && age >= s.stale && age > 0));
    }
    pub fn matches(&self, s: &Settings, now: i64) -> bool {
        s.category(&self.category)
            && s.kind(&self.kind, &self.provider)
            && self.risk <= s.risk
            && (self.size >= s.min || self.method == "command")
            && (s.age == 0
                || (self.activity > 0
                    && (now - self.activity).max(0) as u64 / 1_000_000_000 >= s.age))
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
    without_overlap(items, false)
}

pub fn observed<'a>(items: impl Iterator<Item = &'a Item>) -> u64 {
    without_overlap(items, true)
}

fn without_overlap<'a>(items: impl Iterator<Item = &'a Item>, allocated: bool) -> u64 {
    let all: Vec<_> = items.collect();
    let paths: HashSet<&Path> = all
        .iter()
        .flat_map(|it| it.targets().map(PathBuf::as_path))
        .collect();
    let mut seen = HashSet::new();
    let mut sum = 0;
    for it in all {
        let bytes = if allocated { it.size } else { it.freed };
        if it.targets().next().is_none() {
            sum += bytes;
            continue;
        }
        for (i, p) in it.targets().enumerate() {
            if seen.insert(p) && !p.ancestors().skip(1).any(|x| paths.contains(x)) {
                sum += it
                    .stats
                    .get(i)
                    .map_or(bytes, |x| if allocated { x.size } else { x.freed });
            }
        }
    }
    sum
}
