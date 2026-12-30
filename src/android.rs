//! An AVD consists of a private data directory and an adjacent registration.
//! Paths declared by an untrusted .ini are never used as deletion targets.
use crate::{
    catalog::expand,
    config::Settings,
    guard::{no_links, Guard},
    model::Item,
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};
fn field(path: &Path, name: &str) -> Option<String> {
    let m = path.symlink_metadata().ok()?;
    if !m.is_file() || m.len() > 256 * 1024 || !no_links(path) {
        return None;
    }
    let data = fs::read_to_string(path).ok()?;
    let mut values = data
        .lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| k.trim() == name);
    let value = values.next()?.1.trim();
    (!value.is_empty() && values.next().is_none()).then(|| value.to_owned())
}
fn home_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![home.join(".android/avd")];
    for (var, rel) in [
        ("ANDROID_AVD_HOME", ""),
        ("ANDROID_EMULATOR_HOME", "avd"),
        ("ANDROID_USER_HOME", "avd"),
        ("ANDROID_PREFS_ROOT", ".android/avd"),
    ] {
        if let Some(root) = std::env::var_os(var).filter(|x| !x.is_empty()) {
            let dir = PathBuf::from(root).join(rel);
            if dir.is_absolute() && !dirs.contains(&dir) {
                dirs.push(dir)
            }
        }
    }
    dirs
}
fn validate(p: &Path) -> Result<PathBuf> {
    let ini = p.with_extension("ini");
    ensure!(
        p.extension().is_some_and(|x| x == "avd") && no_links(p) && p.is_dir(),
        "invalid device"
    );
    let target = field(&ini, "path").context("missing AVD registration")?;
    ensure!(
        Path::new(&target) == p
            && no_links(&p.join("config.ini"))
            && p.join("config.ini").is_file(),
        "AVD registration mismatch"
    );
    for entry in fs::read_dir(p)? {
        ensure!(
            !entry?.file_name().to_string_lossy().ends_with(".lock"),
            "emulator is locked"
        )
    }
    Ok(ini)
}
pub fn verify(it: &Item) -> Result<()> {
    let p = it.first();
    if it.kind == "android-avd-snapshots" {
        validate(p.parent().context("missing AVD parent")?)?;
    } else {
        ensure!(
            it.paths.len() == 2 && it.paths[1] == validate(p)?,
            "AVD definition changed"
        )
    }
    Ok(())
}
fn needs_inventory(s: &Settings, items: &[Item]) -> bool {
    // Devices and snapshots are caution items with a recommendation veto.
    // The smart picker still allows manual selection within its risk limit.
    let devices = s.category("android")
        && s.risk >= crate::cli::Risk::Caution
        && !s.recommended_only
        && (s.kind("android-avd", "android") || s.kind("android-avd-snapshots", "android"));
    // Always check image references, including during cleanup revalidation.
    devices || items.iter().any(|it| it.kind == "android-system-image")
}
pub fn devices(s: &Settings, g: &Guard, items: &mut Vec<Item>) {
    if !needs_inventory(s, items) {
        return;
    }
    let mut used = HashSet::new();
    let mut unknown = false;
    for home in home_dirs(&s.home) {
        if !matches!(home.try_exists(), Ok(false)) {
            if g.skipped(&home) || !no_links(&home) || fs::read_dir(&home).is_err() {
                unknown = true;
                continue;
            }
            let mut registered = HashSet::new();
            for p in expand(&home, "*.avd") {
                let config = p.join("config.ini");
                let image = field(&config, "image.sysdir.1");
                if let Some(i) = &image {
                    used.insert(i.trim_end_matches('/').to_owned());
                } else {
                    unknown = true
                }
                let definition = validate(&p);
                if let Ok(ini) = &definition {
                    registered.insert(ini.clone());
                }
                for (kind, path) in [
                    ("android-avd", p.clone()),
                    ("android-avd-snapshots", p.join("snapshots")),
                ] {
                    if !s.kind(kind, "android")
                        || !path.is_dir()
                        || !no_links(&path)
                        || g.protected(&path)
                    {
                        continue;
                    }
                    let mut it = Item::new(
                        "android",
                        "android",
                        kind,
                        &format!("{} · {}", crate::model::label(&p), kind),
                        path,
                        crate::cli::Risk::Caution,
                    );
                    it.process_guard = [
                        "emulator",
                        "qemu-system-aarch64",
                        "qemu-system-x86_64",
                        "qemu-system-i386",
                        "qemu-system-armel",
                    ]
                    .map(String::from)
                    .to_vec();
                    it.veto = true;
                    if let Some(i) = &image {
                        it.meta.insert("image".into(), i.to_owned());
                    }
                    match &definition {
                        Ok(ini) if p.starts_with(&s.home) && !g.protected(ini) => {
                            if kind == "android-avd" {
                                it.path = None;
                                it.paths = vec![p.clone(), ini.clone()];
                            }
                        }
                        _ => it.report("unknown, locked or external emulator"),
                    }
                    items.push(it)
                }
            }
            unknown |= expand(&home, "*.ini")
                .iter()
                .any(|p| !registered.contains(p));
        }
    }
    for it in items
        .iter_mut()
        .filter(|x| x.kind == "android-system-image")
    {
        let path = it
            .first()
            .strip_prefix(s.home.join("Library/Android/sdk"))
            .ok()
            .and_then(Path::to_str);
        if unknown || path.is_none_or(|p| used.contains(p)) {
            it.report("referenced by an emulator or device inventory incomplete")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use clap::Parser;

    #[test]
    fn device_filters_never_disable_image_rechecks() {
        let home = tempfile::tempdir().unwrap();
        let cli = Cli::parse_from(["lu-cleaner", "scan", "--smart", "--risk", "caution"]);
        let mut s = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
        let images = [Item {
            kind: "android-system-image".into(),
            ..Item::default()
        }];
        assert!(!needs_inventory(&s, &[]));
        assert!(needs_inventory(&s, &images));

        // The interactive smart picker can include manual choices.
        s.recommended_only = false;
        assert!(needs_inventory(&s, &[]));
        s.risk = crate::cli::Risk::Moderate;
        assert!(!needs_inventory(&s, &[]));
        assert!(needs_inventory(&s, &images));
        s.cats = vec!["system".into()];
        assert!(needs_inventory(&s, &images));
    }

    #[test]
    fn inventory_requires_a_device_kind_or_an_image_to_check() {
        let home = tempfile::tempdir().unwrap();
        let cli = Cli::parse_from(["lu-cleaner", "scan", "-k", "android-gradle-tmp"]);
        let mut s = Settings::new(&cli, home.path().canonicalize().unwrap()).unwrap();
        assert!(!needs_inventory(&s, &[]));
        s.kinds.push("android-system-image".into());
        assert!(!needs_inventory(&s, &[]));
        let image = Item {
            kind: "android-system-image".into(),
            ..Item::default()
        };
        assert!(needs_inventory(&s, &[image]));
        for kind in ["android", "android-avd", "android-avd-snapshots"] {
            s.kinds = vec![kind.into()];
            assert!(needs_inventory(&s, &[]));
        }
        s.kinds.clear();
        assert!(needs_inventory(&s, &[]));
    }
}
