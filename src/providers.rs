//! Locations that require runtime discovery, version retention or tool state.
use crate::{
    catalog::expand_if,
    cli::Risk,
    config::Settings,
    guard::Guard,
    model::{label, modified, Item},
    system::{executable, run},
};
use rayon::prelude::*;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
};

struct Source {
    provider: &'static str,
    cat: &'static str,
    kind: &'static str,
    path: &'static str,
    risk: Risk,
    keep: bool,
    process: &'static str,
}
impl Source {
    fn veto(&self) -> bool {
        self.keep || matches!(self.kind, "android-gradle-dist" | "android-system-image")
    }
}

macro_rules! sources {
    ($($provider:literal $cat:literal $process:literal { $($kind:literal $risk:ident $keep:literal $path:literal;)* })*)=>{
        &[$($(Source{provider:$provider,cat:$cat,kind:$kind,risk:Risk::$risk,keep:$keep,process:$process,path:$path},)*)*]
    }
}
mod downloads;

const SOURCES: &[Source] = sources! {
    "apple" "xcode" "Xcode,xcodebuild" {
        "xcode-derived-data" Moderate false "Library/Developer/Xcode/DerivedData/*";
        "xcode-archive" Caution false "Library/Developer/Xcode/Archives/*/*.xcarchive";
        "xcode-device-support" Moderate false "Library/Developer/Xcode/*DeviceSupport/*";
        "xcode-module-cache" Safe false "Library/Developer/Xcode/DerivedData/ModuleCache.noindex";
        "xcode-app" Never false "Applications/Xcode*.app";
    }
    "apple" "simulators" "Simulator,SimulatorTrampoline" {
        "coresimulator-caches" Moderate false "Library/Developer/CoreSimulator/Caches";
        "ios-simulator-attachments" Caution false "Library/Developer/CoreSimulator/Devices/*/data/Library/Caches/com.apple.dt.XCTest";
        "ios-simulator-logs" Safe false "Library/Developer/CoreSimulator/Devices/*/data/Library/Logs";
        "ios-simulator-caches" Moderate false "Library/Developer/CoreSimulator/Devices/*/data/Library/Caches";
        "ios-simulator-runtime" Never false "Library/Developer/CoreSimulator/Profiles/Runtimes/*.simruntime";
    }
    "android" "android" "emulator,qemu-system-aarch64,qemu-system-x86_64" {
        "android-system-image" Caution false "Library/Android/sdk/system-images/*/*/*";
    }
    "android" "android" "studio,java,gradle" {
        "android-ndk" Moderate true "Library/Android/sdk/ndk/*";
        "android-ndk-bundle" Caution false "Library/Android/sdk/ndk-bundle";
        "android-platform" Moderate true "Library/Android/sdk/platforms/android-*";
        "android-build-tools" Moderate true "Library/Android/sdk/build-tools/*";
        "android-sources" Moderate true "Library/Android/sdk/sources/*";
        "android-cmake" Moderate true "Library/Android/sdk/cmake/*";
        "android-cmdline-tools-old" Moderate true "Library/Android/sdk/cmdline-tools/*";
        "android-sdk-temp" Safe false "Library/Android/sdk/.temp";
        "android-gradle-dist" Moderate false ".gradle/wrapper/dists/*";
        "android-gradle-modules" Moderate false ".gradle/caches/modules-*";
        "android-gradle-transforms" Moderate false ".gradle/caches/transforms-*";
        "android-gradle-version-cache" Moderate false ".gradle/caches/[0-9]*";
        "android-gradle-daemon-logs" Safe false ".gradle/daemon/*/*.log";
        "android-gradle-tmp" Safe false ".gradle/.tmp";
        "android-gradle-jdk" Caution false ".gradle/jdks/*";
        "android-studio-cache" Moderate true "Library/Caches/Google/AndroidStudio*";
        "android-studio-config" Caution true "Library/Application Support/Google/AndroidStudio*";
        "android-studio-logs" Safe false "Library/Logs/Google/AndroidStudio*";
    }
    "js" "js" "node,bun" {
        "node-version" Moderate true ".nvm/versions/node/*";
        "node-version" Moderate true ".fnm/node-versions/*";
        "node-version" Moderate true "Library/Application Support/fnm/node-versions/*";
        "node-version" Moderate true ".local/share/fnm/node-versions/*";
        "node-version" Moderate true ".local/share/mise/installs/node/*";
        "node-version" Moderate true ".volta/tools/image/node/*";
        "node-version" Moderate true ".asdf/installs/nodejs/*";
        "yarn-berry-cache" Moderate false ".yarn/berry/cache";
        "yarn-berry-metadata" Safe false ".yarn/berry/metadata";
        "yarn-berry-store" Moderate false ".yarn/berry/store";
        "pnpm-store" Moderate false "Library/pnpm/store";
        "pnpm-store" Moderate false ".local/share/pnpm/store";
        "npx-package" Moderate false ".npm/_npx/*";
        "playwright-browser" Moderate false "Library/Caches/ms-playwright/*";
    }
    "ai" "ai" "claude,Claude,cursor-agent,Cursor,Conductor,codex" {
        "claude-code-old-version" Moderate true ".local/share/claude/versions/*";
        "claude-desktop-old-claude-code" Safe true "Library/Application Support/Claude/claude-code/*";
        "claude-desktop-old-claude-code-vm" Safe true "Library/Application Support/Claude/claude-code-vm/*";
        "cursor-agent-old-version" Safe true ".local/share/cursor-agent/versions/*";
        "cursor-origin-old-version" Safe true ".local/share/cursor/origin/*";
        "conductor-old-agent-binary" Safe true "Library/Application Support/Conductor/agent-binaries/claude/*";
        "conductor-old-agent-binary" Safe true "Library/Application Support/Conductor/agent-binaries/codex/*";
        "copilot-cli-old-version" Safe true ".copilot/pkg/universal/*";
        "vibe-kanban-old-version" Safe true ".vibe-kanban/bin/v*";
        "claude-code-config-backups" Caution false ".claude/backups/*";
        "claude-code-old-sessions" Caution false ".claude/projects/*/*.jsonl";
        "codex-archived-sessions" Caution false ".codex/archived_sessions";
        "codex-old-sessions" Caution false ".codex/sessions/*/*/*/*.jsonl";
        "codex-logs-db" Caution false ".codex/logs_*.sqlite";
        "conductor-archived-contexts" Caution false "conductor/archived-contexts/*";
        "cursor-agent-old-transcripts" Caution false ".cursor/projects/*/agent-transcripts";
        "cursor-agent-mcp-caches" Moderate false ".cursor/projects/*/mcps";
        "lmstudio-model" Caution false ".lmstudio/models/*/*";
        "ollama-model" Never false ".ollama/models/blobs";
        "antigravity-browser-recordings" Caution false ".gemini/antigravity/browser_recordings";
        "antigravity-brain" Caution false ".gemini/antigravity/brain";
        "antigravity-conversations" Caution false ".gemini/antigravity/conversations";
    }
    "system" "ide" "Code,Cursor,idea,zed" {
        "jetbrains-old-caches" Safe true "Library/Caches/JetBrains/*";
        "jetbrains-old-settings" Caution true "Library/Application Support/JetBrains/*";
        "jetbrains-logs" Safe false "Library/Logs/JetBrains/*";
        "zed-caches" Safe false "Library/Caches/Zed";
        "zed-language-servers" Moderate false "Library/Application Support/Zed/languages";
        "vscode-cached-data" Safe true "Library/Application Support/Code/CachedData/*";
        "cursor-cached-data-old-builds" Safe true "Library/Application Support/Cursor/CachedData/*";
    }
    "system" "langs" "brew,go,cargo" {
        "homebrew-cache" Moderate false "Library/Caches/Homebrew";
        "rustup-toolchain" Caution true ".rustup/toolchains/*";
        "rbenv-ruby" Caution true ".rbenv/versions/*";
    }
    "system" "langs" "go" {
        "go-build-cache" Safe false "Library/Caches/go-build";
        "go-module-cache" Moderate false "go/pkg/mod";
    }
    "system" "containers" "Docker,colima,limactl" {
        "colima-vm" Never false ".colima/*/diffdisk";
        "lima-vm" Never false ".lima/*/diffdisk";
        "orbstack-data" Never false ".orbstack/data";
    }
    "system" "system" "" {
        "ios-device-backup" Never false "Library/Application Support/MobileSync/Backup/*";
        "trash-finder" Caution false ".Trash/*";
    }
};
fn version(p: &Path) -> Vec<u64> {
    label(p)
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|s| s.parse().ok())
        .collect()
}
#[test]
fn smart_tool_age_keeps_safe_and_manual_choices() {
    use clap::Parser;
    let home = tempfile::tempdir().unwrap();
    let cli = crate::cli::Cli::parse_from(["lu-cleaner", "scan", "-c", "js", "--smart"]);
    let mut s = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
    let store = s.home.join("Library/pnpm/store");
    fs::create_dir_all(&store).unwrap();
    fs::create_dir_all(s.home.join(".yarn/berry/metadata")).unwrap();
    let guard = Guard::new(&s).unwrap();
    let root_time = modified(&store);
    let threshold = root_time + 10_000_000_000;
    s.stale = 10;
    let items = scan(&s, &guard, threshold - 1);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, "yarn-berry-metadata");
    assert_eq!(scan(&s, &guard, threshold).len(), 2);
    s.stale = 0;
    assert_eq!(scan(&s, &guard, root_time + 999_999_999).len(), 1);
    assert_eq!(scan(&s, &guard, root_time + 1_000_000_000).len(), 2);
    s.recommended_only = false;
    assert_eq!(scan(&s, &guard, root_time).len(), 2);
}

#[test]
fn tool_age_filter_skips_recent_roots_but_keeps_all_versions_for_retention() {
    use clap::Parser;
    let home = tempfile::tempdir().unwrap();
    let cli = crate::cli::Cli::parse_from([
        "lu-cleaner",
        "scan",
        "-k",
        "xcode-derived-data,node-version",
        "--older-than",
        "1d",
    ]);
    let mut s = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
    s.cfg.keep_latest = 1;
    let app = s.home.join("Library/Developer/Xcode/DerivedData/App");
    let versions = s.home.join(".nvm/versions/node");
    let old = versions.join("v20");
    let latest = versions.join("v22");
    for dir in [&app, &old, &latest] {
        fs::create_dir_all(dir).unwrap();
    }
    let old_time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    fs::File::open(&old)
        .unwrap()
        .set_modified(old_time)
        .unwrap();
    let guard = Guard::new(&s).unwrap();
    let threshold = modified(&app) + 86_400_000_000_000;
    let items = scan(&s, &guard, threshold - 1);
    // v22 is too recent to appear but still occupies the retention slot.
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].first(), old);
    let items = scan(&s, &guard, threshold);
    assert!(items.iter().any(|it| it.first() == app));
}

#[test]
fn version_age_uses_the_retained_set_and_includes_exact_cutoff() {
    use clap::Parser;
    use std::time::{Duration, UNIX_EPOCH};

    let home = tempfile::tempdir().unwrap();
    let cli = crate::cli::Cli::parse_from([
        "lu-cleaner",
        "scan",
        "-k",
        "node-version",
        "--older-than",
        "1d",
    ]);
    let mut s = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
    s.cfg.keep_latest = 1;
    let root = s.home.join(".nvm/versions/node");
    // The highest version and most recent installation are different.
    let now = 1_600_000_000_u64;
    for (name, age) in [
        ("v24", 100000),
        ("v22", 0),
        ("v21", 86399),
        ("v20", 86400),
        ("v18", 90000),
    ] {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::File::open(&dir)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(now - age))
            .unwrap();
    }
    fs::create_dir_all(s.home.join(".nvm/alias")).unwrap();
    fs::write(s.home.join(".nvm/alias/default"), "v18").unwrap();
    let guard = Guard::new(&s).unwrap();
    let items = scan(&s, &guard, now as i64 * 1_000_000_000);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].first(), root.join("v20"));
    s.age = 0;
    let all = scan(&s, &guard, now as i64 * 1_000_000_000);
    assert_eq!(
        all.iter().map(|it| it.first()).collect::<Vec<_>>(),
        [root.join("v21"), root.join("v20")]
    );
}

fn pins(s: &Settings) -> HashSet<String> {
    let mut pins = HashSet::new();
    for p in [
        ".local/bin/claude",
        ".local/bin/cursor-agent",
        ".local/bin/origin",
        ".local/bin/copilot",
        ".local/bin/agent",
        ".fnm/aliases/default",
        ".volta/bin/node",
        "Library/Application Support/Conductor/bin/claude",
        "Library/Application Support/Conductor/bin/codex",
    ] {
        if let Ok(dest) = s.home.join(p).canonicalize() {
            pins.extend(dest.ancestors().map(label));
        }
    }
    for p in [
        ".nvm/alias/default",
        "Library/Application Support/Claude/claude-code-vm/.sdk-version",
    ] {
        if let Ok(t) = fs::read_to_string(s.home.join(p)) {
            pins.insert(t.trim().to_owned());
        }
    }
    pins
}
fn candidates(
    rule: &Source,
    s: &Settings,
    pins: &LazyLock<HashSet<String>, impl FnOnce() -> HashSet<String>>,
    now: i64,
) -> Vec<Item> {
    // A static source's risk never changes during discovery or measurement.
    // Avoid expanding its globs when every resulting item would be filtered out.
    if rule.risk > s.risk || !s.category(rule.cat) || !s.kind(rule.kind, rule.provider) {
        return vec![];
    }
    let sessions = rule.kind.ends_with("old-sessions");
    // A single target's newest timestamp includes the root itself. An old
    // root still needs a walk for newer children. Keep every version for
    // retention and leave device discovery and its state checks unchanged.
    // Static tools have no strong evidence override. Moderate items
    // require a positive age of at least stale_after in Item::finish.
    let minimum = if s.recommended_only && rule.risk == Risk::Moderate {
        s.age.max(s.stale).max(1)
    } else {
        s.age
    };
    let check_age = minimum > 0 && !rule.keep && !matches!(rule.cat, "simulators" | "android");
    let mut paths = expand_if(&s.home, rule.path, |m| {
        // A regular file is a complete, ungrouped target here. Retention
        // rules still need the full set of versions before filtering.
        (rule.keep || !m.is_file() || m.blocks() * 512 >= s.min)
            && (!check_age
                || now.saturating_sub(crate::walk::nanos(m)).max(0) as u64 / 1_000_000_000
                    >= minimum)
            && (!sessions
                || now.saturating_sub(crate::walk::nanos(m)) / 1_000_000_000 >= s.stale as i64)
    });
    if rule.keep {
        paths.retain(|p| !label(p).starts_with('.') && !version(p).is_empty());
        if paths.len() <= s.cfg.keep_latest {
            return vec![];
        }
        paths.sort_by_cached_key(|p| std::cmp::Reverse((version(p), modified(p))));
        let keep: HashSet<PathBuf> = paths.iter().take(s.cfg.keep_latest).cloned().collect();
        // Keep the timestamps used to rank installations. Every version
        // still participates in both stable sorts before age can exclude it.
        let mut dated: Vec<_> = paths.into_iter().map(|p| (modified(&p), p)).collect();
        dated.sort_by_key(|(mt, _)| std::cmp::Reverse(*mt));
        paths = dated
            .into_iter()
            .skip(s.cfg.keep_latest)
            .filter(|(_, p)| !keep.contains(p) && !pins.contains(&label(p)))
            // A recent root is sufficient to reject the whole tree. A missing
            // timestamp (zero) or an older root still needs measurement.
            .filter(|(mt, _)| {
                s.age == 0
                    || *mt == 0
                    || now.saturating_sub(*mt).max(0) as u64 / 1_000_000_000 >= s.age
            })
            .map(|(_, p)| p)
            .collect();
    }
    items(rule, s, paths)
}
fn items(rule: &Source, s: &Settings, paths: Vec<PathBuf>) -> Vec<Item> {
    paths
        .into_iter()
        .filter_map(|p| {
            s.progress.path(&p);
            if rule.kind == "xcode-derived-data"
                && matches!(
                    label(&p).as_str(),
                    "ModuleCache.noindex" | "SDKStatCaches.noindex" | "Logs"
                )
            {
                return None;
            }
            let mut it = Item::new(
                rule.provider,
                rule.cat,
                rule.kind,
                &format!("{} › {}", rule.kind.replace('-', " "), label(&p)),
                p,
                rule.risk,
            );
            it.process_guard = rule
                .process
                .split(',')
                .filter(|x| !x.is_empty())
                .map(str::to_owned)
                .collect();
            if rule.risk == Risk::Never {
                it.report("inspect in the owning application")
            }
            if rule.veto() {
                it.veto = true;
                it.warn =
                    "verify installed versions and project dependencies before removing".into();
            }
            if rule.kind == "trash-finder" {
                it.require_force = true;
                it.warn = "already in Trash".into()
            }
            Some(it)
        })
        .collect()
}
const DEVICE_FILES: &[&str] = &[
    "ios-simulator-attachments",
    "ios-simulator-logs",
    "ios-simulator-caches",
];

fn simulators(s: &Settings, g: &Guard) -> Vec<Item> {
    // Runtime bundles are independent of device state. Per-device files
    // still require a live status check even if devices aren't requested.
    if !s.category("simulators")
        || !(s.kind("ios-simulator", "apple")
            || s.kind("ios-simulator-orphan", "apple")
            || DEVICE_FILES.iter().any(|kind| s.kind(kind, "apple")))
    {
        return vec![];
    }
    let mut paths = expand_if(
        &s.home,
        "Library/Developer/CoreSimulator/Devices/*",
        fs::Metadata::is_dir,
    );
    paths.retain(|p| {
        let id = label(p);
        id.len() == 36 && id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') && !g.protected(p)
    });
    // Starting CoreSimulator can take seconds even on a Mac without devices.
    if paths.is_empty() {
        return vec![];
    }
    let mut devices = HashMap::new();
    if executable("xcrun") {
        if let Some(data) = run(
            Command::new("xcrun").args(["simctl", "list", "devices", "--json"]),
            12,
        )
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        {
            for v in data["devices"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values())
                .filter_map(Value::as_array)
                .flatten()
            {
                if let Some(id) = v["udid"].as_str() {
                    devices.insert(id.to_owned(), v.clone());
                }
            }
        }
    }
    let mut items = Vec::new();
    for p in paths {
        let id = label(&p);
        let device = devices.get(&id);
        let kind = if device.is_some() {
            "ios-simulator"
        } else {
            "ios-simulator-orphan"
        };
        let mut it = Item::new(
            "apple",
            "simulators",
            kind,
            device.and_then(|v| v["name"].as_str()).unwrap_or(&id),
            p,
            DEVICE_RISK,
        );
        if let Some(d) = device {
            let state = d["state"].as_str().unwrap_or("unknown");
            it.meta.insert("state".into(), state.into());
            it.method = "command".into();
            it.command = vec!["xcrun".into(), "simctl".into(), "delete".into(), id];
            if d["dataPath"]
                .as_str()
                .is_none_or(|x| Path::new(x) != it.first().join("data"))
            {
                it.report("simulator data path unavailable or unexpected")
            } else if state != "Shutdown" {
                it.report("simulator is running or its state is unknown")
            }
        } else {
            it.report("unverified simulator device")
        }
        items.push(it)
    }
    items
}

const DEVICE_RISK: Risk = Risk::Caution;

struct VerifiedDevices(HashSet<PathBuf>);

impl VerifiedDevices {
    fn new(devices: &[Item]) -> Self {
        Self(
            devices
                .iter()
                .filter(|d| d.cleanable)
                .map(|d| d.first().to_owned())
                .collect(),
        )
    }

    fn containing<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        // Device roots are siblings, so at most one ancestor can match.
        path.ancestors().find(|p| self.0.contains(*p))
    }
}

pub fn scan(s: &Settings, g: &Guard, now: i64) -> Vec<Item> {
    if !s.kinds.is_empty() && s.kinds.iter().all(|k| crate::artifacts::known(k, &s.cfg)) {
        return vec![];
    }
    s.progress.start("tools");
    // Device rows are caution-only and never recommended. If the report
    // excludes them, defer the live check until a device file needs it.
    let inventory = s.risk >= DEVICE_RISK
        && !s.recommended_only
        && (s.kind("ios-simulator", "apple") || s.kind("ios-simulator-orphan", "apple"));
    let (mut items, mut rows) = rayon::join(
        || {
            // Load all pins once, only when a version survives both retention rules.
            let pins = LazyLock::new(|| pins(s));
            // collect checks every target against the guard before measurement.
            let mut items: Vec<_> = SOURCES
                .par_iter()
                // In the smart picker, manual choices still need to be visible.
                // For recommendation-only scans, reject ineligible sources before globbing.
                .filter(|r| !s.recommended_only || Item::can_recommend(r.risk, r.veto()))
                .flat_map_iter(|r| candidates(r, s, &pins, now))
                .chain(rayon::iter::once(s).flat_map_iter(downloads::scan))
                .collect();
            crate::android::devices(s, g, &mut items);
            items
        },
        || inventory.then(|| simulators(s, g)),
    );
    let mut devices = None;
    for item in &mut items {
        if DEVICE_FILES.contains(&item.kind.as_str()) {
            if let Some(device) = devices
                .get_or_insert_with(|| {
                    VerifiedDevices::new(rows.get_or_insert_with(|| simulators(s, g)))
                })
                .containing(item.first())
            {
                item.meta.insert("udid".into(), label(device));
            } else {
                item.report("simulator state unavailable or device running")
            }
        }
    }
    items.extend(rows.unwrap_or_default());
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cli::Cli, system::Processes};
    use clap::Parser;

    #[test]
    fn static_sources_respect_risk_before_measurement() {
        let home = tempfile::tempdir().unwrap();
        let cli = Cli::parse_from([
            "lu-cleaner",
            "scan",
            "--min-size",
            "0",
            "-k",
            "go-build-cache,go-module-cache,downloads-archives,xcode-app",
        ]);
        let mut s = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
        for dir in [
            "Library/Caches/go-build",
            "go/pkg/mod",
            "Downloads",
            "Applications/Xcode.app",
        ] {
            fs::create_dir_all(s.home.join(dir)).unwrap();
        }
        fs::write(s.home.join("Downloads/archive.zip"), "data").unwrap();
        let guard = Guard::new(&s).unwrap();
        for (limit, expected) in [
            (Risk::Safe, 1),
            (Risk::Moderate, 2),
            (Risk::Caution, 3),
            (Risk::Never, 4),
        ] {
            s.risk = limit;
            // Check discovery directly, before Item::matches can mask extra work.
            let items = scan(&s, &guard, crate::now());
            assert_eq!(items.len(), expected, "{limit:?}");
            assert!(items.iter().all(|item| item.risk <= limit));
        }
    }

    #[test]
    fn version_pins_are_only_loaded_for_unretained_versions() {
        let home = tempfile::tempdir().unwrap();
        let cli = Cli::parse_from(["lu-cleaner", "scan", "-k", "node-version"]);
        let s = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
        let rule = SOURCES
            .iter()
            .find(|r| r.path == ".nvm/versions/node/*")
            .unwrap();
        let versions = s.home.join(".nvm/versions/node");
        let loaded = std::cell::Cell::new(false);
        let lazy = LazyLock::new(|| {
            loaded.set(true);
            pins(&s)
        });
        fs::create_dir_all(versions.join("v20")).unwrap();
        assert!(candidates(rule, &s, &lazy, 0).is_empty());
        assert!(!loaded.get());

        fs::create_dir_all(s.home.join(".nvm/alias")).unwrap();
        fs::write(s.home.join(".nvm/alias/default"), "v20\n").unwrap();
        fs::create_dir(versions.join("v21")).unwrap();
        fs::create_dir(versions.join("v22")).unwrap();
        let items = candidates(rule, &s, &lazy, 0);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].first(), versions.join("v21"));
    }

    #[test]
    fn go_caches_ignore_unrelated_package_managers() {
        let home = tempfile::tempdir().unwrap();
        let cli = Cli::parse_from(["lu-cleaner", "scan", "-k", "go-build-cache,go-module-cache"]);
        let s = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
        for dir in ["Library/Caches/go-build", "go/pkg/mod"] {
            fs::create_dir_all(s.home.join(dir)).unwrap();
        }
        let items = scan(&s, &Guard::new(&s).unwrap(), crate::now());
        assert_eq!(items.len(), 2);
        let mut procs = Processes {
            valid: true,
            names: vec!["cargo".into(), "brew".into()],
            ..Default::default()
        };
        assert!(items.iter().all(|it| procs.busy_reason(it).is_none()));
        procs.names.push("go".into());
        for item in &items {
            assert_eq!(procs.busy_reason(item).as_deref(), Some("go is running"));
        }
    }

    #[test]
    fn smart_discovery_keeps_manual_choices_only_in_the_picker() {
        let home = tempfile::tempdir().unwrap();
        let cli = Cli::parse_from(["lu-cleaner", "scan", "--smart", "--min-size", "0"]);
        let mut settings = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
        for dir in [
            "Library/Caches/go-build",
            "go/pkg/mod",
            "Downloads",
            ".gradle/wrapper/dists/gradle-8",
        ] {
            fs::create_dir_all(settings.home.join(dir)).unwrap();
        }
        fs::write(settings.home.join("Downloads/archive.zip"), "data").unwrap();
        let guard = Guard::new(&settings).unwrap();
        let kinds = |s: &Settings| {
            let mut kinds: Vec<_> = scan(s, &guard, crate::now() + 15 * 86_400_000_000_000)
                .into_iter()
                .map(|item| item.kind)
                .collect();
            kinds.sort();
            kinds
        };
        // Inspect the discovery output directly, before final recommendation checks.
        assert_eq!(kinds(&settings), ["go-build-cache", "go-module-cache"]);
        settings.recommended_only = false;
        assert_eq!(
            kinds(&settings),
            [
                "android-gradle-dist",
                "downloads-archives",
                "go-build-cache",
                "go-module-cache",
            ]
        );
    }
}
