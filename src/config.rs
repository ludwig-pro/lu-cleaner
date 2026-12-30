use crate::cli::*;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashSet,
    env, fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
};

pub const CATEGORIES: [(&str, &str); 11] = [
    ("worktrees", "Worktrees"),
    ("artifacts", "Project artifacts"),
    ("simulators", "iOS Simulators"),
    ("xcode", "Xcode"),
    ("android", "Android"),
    ("ai", "AI tools"),
    ("js", "JS toolchain"),
    ("ide", "IDEs"),
    ("containers", "Containers"),
    ("langs", "Other toolchains"),
    ("system", "System"),
];
pub fn title(cat: &str) -> &str {
    CATEGORIES.iter().find(|x| x.0 == cat).map_or(cat, |x| x.1)
}
fn category(s: &str) -> Result<String> {
    let s = s.trim().to_ascii_lowercase();
    let cat = match s.as_str() {
        "wt" | "worktree" => "worktrees",
        "artifact" => "artifacts",
        "sim" | "simulator" => "simulators",
        "container" => "containers",
        "lang" => "langs",
        s => s,
    };
    ensure!(
        CATEGORIES.iter().any(|(id, _)| *id == cat),
        "unknown category {cat:?}. Use --kind for individual items"
    );
    Ok(cat.to_owned())
}
pub fn expand_kind(s: &str) -> Vec<String> {
    let k = s.trim().to_lowercase();
    let names = match k.as_str() {
        "pods" | "pod" | "cocoapods" => "ios-pods",
        "node-modules" => "node_modules",
        "ios-build" | "xcode-build" => "ios-build,xcode-build",
        "android-build" | "gradle-build" => "android-build,gradle-build",
        "android-gradle" | "gradle-cache" => "android-gradle,gradle-cache",
        "android-kotlin" | "gradle-kotlin" => "android-kotlin,gradle-kotlin",
        _ => &k,
    };
    names.split(',').map(str::to_owned).collect()
}
pub fn amount(raw: &str, time: bool) -> Result<u64> {
    let s = raw.trim().to_ascii_lowercase();
    let p = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let n: f64 = s[..p].parse().context("expected a positive quantity")?;
    let scale: u64 = match (time, s[p..].trim()) {
        (_, "") if n == 0. => 1,
        (true, "s") => 1,
        (true, "h") => 3600,
        (true, "d") => 86400,
        (true, "w") => 604800,
        (true, "m") => 2592000,
        (true, "y") => 31536000,
        (false, "" | "b") => 1,
        (false, "k" | "kb") => 1000,
        (false, "m" | "mb") => 1_000_000,
        (false, "g" | "gb") => 1_000_000_000,
        (false, "t" | "tb") => 1_000_000_000_000,
        (false, "kib") => 1 << 10,
        (false, "mib") => 1 << 20,
        (false, "gib") => 1 << 30,
        (false, "tib") => 1 << 40,
        _ => bail!("invalid unit in {raw:?}"),
    };
    ensure!(
        n.is_finite() && n * (scale as f64) < u64::MAX as f64,
        "invalid quantity"
    );
    Ok((n * scale as f64) as u64)
}
pub fn home() -> Result<PathBuf> {
    let h = PathBuf::from(env::var_os("HOME").context("HOME is unset")?);
    ensure!(h.is_absolute() && h.parent().is_some(), "invalid HOME");
    let real = h.canonicalize()?;
    ensure!(real.parent().is_some() && real.is_dir(), "invalid HOME");
    Ok(real)
}
fn setting(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}
pub fn path(home: &Path) -> PathBuf {
    setting("LU_CLEANER_CONFIG").unwrap_or_else(|| {
        setting("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("lu-cleaner/config.toml")
    })
}
pub fn state(home: &Path) -> PathBuf {
    setting("XDG_STATE_HOME")
        .unwrap_or_else(|| home.join(".local/state"))
        .join("lu-cleaner")
}
pub fn expand(p: &Path, h: &Path) -> PathBuf {
    if let Ok(rel) = p.strip_prefix("~") {
        h.join(rel)
    } else if p.is_absolute() {
        p.to_owned()
    } else {
        env::current_dir().unwrap_or_else(|_| h.to_owned()).join(p)
    }
}
pub fn resolve(p: &Path, h: &Path) -> PathBuf {
    let x = expand(p, h);
    x.canonicalize().unwrap_or(x)
}
#[derive(Default, Serialize, Deserialize, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub roots: Vec<PathBuf>,
    pub worktree_roots: Vec<PathBuf>,
    pub exclude: Vec<PathBuf>,
    pub protect: Vec<PathBuf>,
    pub max_depth: usize,
    pub scan_mode: String,
    pub min_size: String,
    pub stale_after: String,
    pub disabled_categories: Vec<String>,
    pub use_trash: bool,
    pub extra_artifacts: Vec<String>,
    pub keep_latest: usize,
}
impl Config {
    fn load(h: &Path) -> Result<Self> {
        let p = path(h);
        let mut c: Config = match fs::read_to_string(&p) {
            Ok(s) => toml::from_str(&s).with_context(|| p.display().to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(e.into()),
        };
        if c.scan_mode.is_empty() {
            c.scan_mode = "fast".into()
        }
        if c.min_size.is_empty() {
            c.min_size = "1MB".into()
        }
        if c.stale_after.is_empty() {
            c.stale_after = "14d".into()
        }
        if c.max_depth == 0 {
            c.max_depth = 8
        }
        c.keep_latest = c.keep_latest.max(1);
        Ok(c)
    }
}
const DEFAULTS: &[&str] = &[
    "local_sources",
    "dev",
    "Dev",
    "Developer",
    "Projects",
    "projects",
    "code",
    "Code",
    "src",
    "workspace",
    "Workspace",
    "repos",
    "git",
    "github",
    "GitHub",
    "Documents/GitHub",
    "Documents/Projects",
    "Documents/dev",
    "Sites",
    "conductor/repos",
];
const WT: &[&str] = &[
    ".codex/worktrees",
    ".cursor/worktrees",
    "conductor/workspaces",
    ".claude/worktrees",
    ".claude-worktrees",
    ".claude-squad/worktrees",
    ".superset/worktrees",
    ".worktrees",
    "Library/Application Support/Claude/worktrees",
];

pub struct Settings {
    pub progress: crate::progress::Progress,
    pub home: PathBuf,
    pub cfg: Config,
    pub roots: Vec<PathBuf>,
    pub wt: Vec<PathBuf>,
    pub configured: Vec<PathBuf>,
    pub exclude: Vec<PathBuf>,
    pub protect: Vec<PathBuf>,
    pub source: &'static str,
    pub explicit: bool,
    pub cats: Vec<String>,
    pub kinds: Vec<String>,
    pub disabled: Vec<String>,
    pub risk: Risk,
    pub min: u64,
    pub age: u64,
    pub stale: u64,
    pub trash: bool,
    pub smart: bool,
    pub recommended_only: bool,
    pub eco: bool,
    pub workers: usize,
}
impl Settings {
    pub fn new(cli: &Cli, home: PathBuf) -> Result<Self> {
        let cfg = Config::load(&home)?;
        let eco = match cli.scan_mode.as_deref().unwrap_or(&cfg.scan_mode) {
            "fast" => false,
            "eco" => true,
            _ => bail!("scan_mode must be fast or eco"),
        };
        let override_workers = env::var("LU_WALKERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|n| (1..=256).contains(n));
        if cli.verbose && env::var_os("LU_WALKERS").is_some() && override_workers.is_none() {
            eprintln!("invalid LU_WALKERS, using profile limit")
        }
        let workers = override_workers.unwrap_or(if eco { 2 } else { 8 });
        let resolve_all =
            |v: &Vec<PathBuf>| v.iter().map(|p| resolve(p, &home)).collect::<Vec<_>>();
        let exclude = resolve_all(&cfg.exclude);
        let protect = resolve_all(&cfg.protect);
        // Keep the resolved list intact for reporting and snapshot scope. Match
        // whole path components without scanning every exclusion for each root.
        let excluded: HashSet<_> = exclude.iter().map(PathBuf::as_path).collect();
        let is_excluded =
            |p: &Path| !excluded.is_empty() && p.ancestors().any(|a| excluded.contains(a));
        let dirs = |mut v: Vec<PathBuf>| {
            v.retain(|p| p.parent().is_some() && p.is_dir() && !is_excluded(p));
            v.sort();
            v.dedup();
            v
        };
        let (configured, mut source) = if cfg.roots.is_empty() {
            (
                dirs(
                    DEFAULTS
                        .iter()
                        .map(|x| resolve(&home.join(x), &home))
                        .collect(),
                ),
                "auto-detected",
            )
        } else {
            (dirs(resolve_all(&cfg.roots)), "config")
        };
        let wt = dirs(
            WT.iter()
                .map(|p| resolve(&home.join(p), &home))
                .chain(resolve_all(&cfg.worktree_roots))
                .collect(),
        );
        let mut requested = &cli.root;
        if !requested.is_empty() {
            source = "--root"
        }
        if let Some(Cmd::Artifacts { roots, .. }) = &cli.cmd {
            if !roots.is_empty() {
                requested = roots;
                source = "arguments"
            }
        }
        let explicit = !requested.is_empty();
        let roots = if explicit {
            let r = resolve_all(requested);
            for p in &r {
                ensure!(
                    p.is_dir() && p.parent().is_some() && !is_excluded(p),
                    "invalid or excluded root {}",
                    p.display()
                );
            }
            dirs(r)
        } else {
            configured.clone()
        };
        let mut cats = cli
            .category
            .iter()
            .map(|s| category(s))
            .collect::<Result<Vec<_>>>()?;
        let mut kinds = cli
            .kind
            .iter()
            .flat_map(|x| expand_kind(x))
            .collect::<Vec<_>>();
        let forced: &[&str] = match &cli.cmd {
            Some(Cmd::Artifacts { target, .. }) => {
                for t in target {
                    let ks = expand_kind(t);
                    ensure!(
                        ks.iter().any(|k| crate::artifacts::known(k, &cfg)),
                        "unknown artifact kind {t:?}"
                    );
                    kinds.extend(ks)
                }
                &["artifacts"]
            }
            Some(Cmd::Worktrees(_)) => &["worktrees"],
            Some(Cmd::Devices(_)) => &["simulators", "android"],
            _ => &[],
        };
        if !forced.is_empty() {
            if cats.is_empty() {
                cats = forced.iter().map(|x| x.to_string()).collect()
            } else {
                cats.retain(|c| forced.contains(&c.as_str()));
                ensure!(!cats.is_empty(), "category outside command scope")
            }
        }
        let disabled = cfg
            .disabled_categories
            .iter()
            .map(|s| category(s))
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            cats.is_empty() || cats.iter().any(|x| !disabled.contains(x)),
            "all selected categories are disabled"
        );
        let smart = cli.smart && !matches!(cli.cmd, Some(Cmd::Clean { no_smart: true }));
        if cli.cleaning() && !smart && cats.is_empty() {
            ensure!(
                !kinds.is_empty()
                    && !kinds.iter().any(|k| matches!(
                        k.as_str(),
                        "" | "catalog"
                            | "apple"
                            | "system"
                            | "ai"
                            | "jsdev"
                            | "js"
                            | "android"
                            | "worktrees"
                            | "artifacts"
                    )),
                "--yes needs --smart, --category or a specific --kind"
            );
        }
        let risk = cli.risk.unwrap_or(if cli.cleaning() {
            Risk::Moderate
        } else {
            Risk::Never
        });
        ensure!(
            cli.risk != Some(Risk::Never),
            "--risk must be safe, moderate or caution"
        );
        let min = amount(
            cli.min_size
                .as_deref()
                .unwrap_or(if cli.cleaning() { "0" } else { &cfg.min_size }),
            false,
        )?;
        let age = amount(cli.older_than.as_deref().unwrap_or("0"), true)?;
        let stale = amount(&cfg.stale_after, true)?;
        let trash = cli.trash.unwrap_or(cfg.use_trash);
        let picker = cli.picker();
        Ok(Self {
            progress: crate::progress::Progress::new(picker),
            home,
            cfg,
            roots,
            wt,
            configured,
            exclude,
            protect,
            source,
            explicit,
            cats,
            kinds,
            disabled,
            risk,
            min,
            age,
            stale,
            trash,
            smart,
            recommended_only: smart && !picker,
            eco,
            workers,
        })
    }
    pub fn category(&self, cat: &str) -> bool {
        (self.cats.is_empty() || self.cats.iter().any(|x| x == cat))
            && !self.disabled.iter().any(|x| x == cat)
    }
    pub fn kind(&self, k: &str, p: &str) -> bool {
        self.kinds.is_empty() || self.kinds.iter().any(|x| x == k || x == p)
    }
    pub fn limits(&self) -> serde_json::Value {
        let commands = if self.eco { 1 } else { 4 };
        json!({"mode":if self.eco{"eco"}else{"fast"},"io":self.workers,"commands":commands,"prefetch":commands,"batch_size":256,"pause_ms":0,"priority":if self.eco{"background"}else{"inherited"},"threads":self.workers})
    }
}
pub fn manage(h: &Path, cmd: &ConfigCmd, cli: &Cli) -> Result<()> {
    let p = path(h);
    match cmd {
        ConfigCmd::Path => println!("{}", p.display()),
        ConfigCmd::Init | ConfigCmd::Edit => {
            if matches!(cmd, ConfigCmd::Init) || !p.exists() {
                if let Some(dir) = p.parent() {
                    fs::create_dir_all(dir)?
                }
                fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(&p)?
                    .write_all(include_bytes!("../data/config.toml"))?;
                println!("Wrote {}", p.display());
            }
            if matches!(cmd, ConfigCmd::Edit) {
                let editor = env::var("VISUAL")
                    .or_else(|_| env::var("EDITOR"))
                    .unwrap_or_else(|_| {
                        if cfg!(target_os = "macos") {
                            "open -t".into()
                        } else {
                            "vi".into()
                        }
                    });
                let mut parts = editor.split_whitespace();
                ensure!(
                    Command::new(parts.next().context("empty editor")?)
                        .args(parts)
                        .arg(p)
                        .status()?
                        .success(),
                    "editor failed"
                )
            }
        }
        ConfigCmd::Show => {
            let s = Settings::new(cli, h.to_owned())?;
            if cli.json {
                crate::output(
                    &json!({"config":s.cfg,"path":p,"exists":p.exists(),"roots":s.roots,"roots_source":s.source,"worktree_roots":s.wt,"exclude":s.exclude,"protect":s.protect,"state_dir":state(h),"history_file":state(h).join("history.jsonl"),"disabled_categories":s.disabled,"min_size":s.min,"stale_after":s.cfg.stale_after,"clean":{"trash":s.trash,"force":cli.force},"scan":s.limits()}),
                )?
            } else {
                println!(
                    "# {}\n{}\n# Effective scan limits {}\n# Roots {:?}",
                    p.display(),
                    toml::to_string_pretty(&s.cfg)?,
                    s.limits(),
                    s.roots
                )
            }
        }
    }
    Ok(())
}
