//! Read-only hints for data managed by other applications. Classification is
//! pure: the shared walker supplies the allocated bytes for files and trees.
use super::Finding;
use crate::{config::Settings, guard::Guard, system::run};
use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
    process::Command,
    time::Duration,
};

const XCODE: &str =
    "Check xcode-select -p and the Xcode versions your projects require before removing a copy.";
const RUNTIME: &str = "Review in Xcode > Settings > Components. Removing a runtime disables simulators that depend on it.";
const VM: &str =
    "Review disks and snapshots in the VM manager. Back up guest data before removing a machine.";
const MODEL: &str =
    "Review model weights in the owning tool. Keep private checkpoints and models needed offline.";
const LEFTOVER: &str = "Possible leftover. Both support and cache folders have old timestamps. Spotlight found no exact bundle ID. Verify the app and back up data before removal.";
const ASSETS: &str = "/System/Library/AssetsV2";

fn bundle_id(name: &str) -> bool {
    // Limit Spotlight queries to unambiguous third-party reverse-DNS IDs.
    if name.len() > 150 || name.contains('/') {
        return false;
    }
    let mut parts = name.split('.');
    let (Some(tld), Some(vendor), Some(product), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    matches!(tld, "com" | "org" | "io" | "net" | "app" | "dev" | "ai")
        && !vendor.eq_ignore_ascii_case("apple")
        && [vendor, product].iter().all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphabetic())
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

fn xcode(name: &str) -> bool {
    let Some(suffix) = name
        .strip_prefix("Xcode")
        .and_then(|s| s.strip_suffix(".app"))
    else {
        return false;
    };
    let version = suffix.trim_start_matches(['-', '_', ' ']);
    suffix.is_empty()
        || version.starts_with(|c: char| c.is_ascii_digit())
        || matches!(version, "Preview" | "Beta")
        || version.starts_with("beta")
        || version.starts_with("RC")
}

pub(super) fn classify(path: &Path, home: &Path) -> Option<(&'static str, &'static str)> {
    let name = path.file_name()?.to_str()?;
    if xcode(name) {
        return Some(("xcode-app", XCODE));
    }
    if name.ends_with(".simruntime")
        && (path.parent()? == Path::new("/Library/Developer/CoreSimulator/Profiles/Runtimes")
            || path.parent()?.strip_prefix(home).ok()
                == Some(Path::new(
                    "Library/Developer/CoreSimulator/Profiles/Runtimes",
                )))
        || name.ends_with(".dmg")
            && path.parent()? == Path::new("/Library/Developer/CoreSimulator/Images")
    {
        return Some(("simulator-runtime", RUNTIME));
    }
    let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
    if matches!(
        ext,
        "pvm" | "macvm" | "utm" | "vmwarevm" | "vdi" | "vmdk" | "vhd" | "vhdx" | "qcow2"
    ) || name == "Docker.raw"
    {
        return Some(("virtual-machine", VM));
    }

    let rel = path
        .strip_prefix(home)
        .ok()
        .and_then(Path::to_str)
        .unwrap_or_default();
    match rel {
        ".ollama/models/blobs" => {
            return Some((
                "ai-model",
                "Use ollama list to review models. Blobs may be shared across models.",
            ))
        }
        ".cache/torch/hub/checkpoints"
        | ".cache/torch/sentence_transformers"
        | ".cache/huggingface/transformers" => return Some(("ai-model", MODEL)),
        ".orbstack/data" => return Some(("virtual-machine", VM)),
        _ => {}
    }
    if rel
        .strip_prefix(".cache/huggingface/hub/models--")
        .is_some_and(|id| !id.contains('/') && !id.is_empty())
    {
        return Some((
            "ai-model",
            "Use hf cache ls to review model revisions. Files may be shared by several revisions.",
        ));
    }
    if rel.starts_with(".lmstudio/models/") || rel.starts_with(".cache/lm-studio/models/") {
        return (path.parent()?.parent()?.file_name()? == "models").then_some((
            "ai-model",
            "Review installed models in LM Studio > My Models.",
        ));
    }
    if (name == "diffdisk" && (rel.starts_with(".colima/") || rel.starts_with(".lima/")))
        || (name == "disk.img" && rel.starts_with(".tart/vms/"))
    {
        return Some(("virtual-machine", VM));
    }
    if matches!(ext, "gguf" | "safetensors")
        && !rel.starts_with(".cache/huggingface/hub/")
        && !rel.starts_with(".cache/torch/hub/checkpoints/")
    {
        return Some(("ai-model", MODEL));
    }
    if rel
        .strip_prefix("Library/Application Support/")
        .or_else(|| rel.strip_prefix("Library/Caches/"))
        .is_some_and(bundle_id)
    {
        return Some(("app-leftover", LEFTOVER));
    }
    None
}

// Refresh the inventory boundaries for each validation pass. Only a
// boundary at the path itself or one of its ancestors blocks inspection.
fn boundaries(s: &Settings) -> Option<HashSet<PathBuf>> {
    let guard = Guard::new(s).ok()?;
    Some(
        guard
            .inventory_boundaries()
            .map(crate::guard::key)
            .collect(),
    )
}

// A simulator scan often checks only the asset root. Use the guard
// directly there, without allocating an index for a single lookup.
fn local(path: &Path, guard: &Guard) -> bool {
    let normalized = crate::guard::key(path);
    if !path.is_absolute()
        || guard
            .inventory_boundaries()
            .any(|blocked| normalized.starts_with(crate::guard::key(blocked)))
    {
        return false;
    }
    local_components(path)
}

fn local_leftover(path: &Path, blocked: &HashSet<PathBuf>) -> bool {
    path.is_absolute()
        && !crate::guard::key(path)
            .ancestors()
            .any(|p| blocked.contains(p))
        && local_components(path)
}

// Check each component in order, never looking through a link or cloud stub.
fn local_components(path: &Path) -> bool {
    let mut p = PathBuf::new();
    path.components().all(|part| {
        if !matches!(part, Component::RootDir | Component::Normal(_)) {
            return false;
        }
        p.push(part);
        p.symlink_metadata()
            .is_ok_and(|m| !m.is_symlink() && !crate::walk::dataless(&m))
    })
}

fn matches_in_spotlight(id: &str) -> Option<u64> {
    let out = run(
        Command::new("/usr/bin/mdfind")
            .arg("-count")
            .arg(format!("kMDItemCFBundleIdentifier == '{id}'c")),
        2,
    )
    .ok()?;
    std::str::from_utf8(&out).ok()?.trim().parse().ok()
}

fn in_scope(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| path.starts_with(root))
}

fn old_folder(path: &Path) -> bool {
    path.symlink_metadata()
        .ok()
        .filter(|m| m.is_dir())
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age >= Duration::from_secs(90 * 86400))
}

pub(super) fn retain_leftovers(s: &Settings, roots: &[PathBuf], findings: &mut Vec<Finding>) {
    if !findings.iter().any(|f| f.kind == "app-leftover") {
        return;
    }
    let blocked = if cfg!(target_os = "macos") {
        boundaries(s)
    } else {
        None
    };
    let mut checked = HashMap::new();
    let mut healthy = None;
    findings.retain(|f| {
        if f.kind != "app-leftover" {
            return true;
        }
        let Some(id) = f
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| bundle_id(n))
        else {
            return false;
        };
        let Some(blocked) = &blocked else {
            return false;
        };
        if crate::cancelled() || !in_scope(&f.path, roots) {
            return false;
        }
        *checked.entry(id.to_owned()).or_insert_with(|| {
            ["Library/Application Support", "Library/Caches"]
                .iter()
                .all(|dir| {
                    let p = s.home.join(dir).join(id);
                    in_scope(&p, roots) && local_leftover(&p, blocked) && old_folder(&p)
                })
                && *healthy.get_or_insert_with(|| {
                    matches_in_spotlight("com.apple.finder").is_some_and(|n| n > 0)
                })
                && matches_in_spotlight(id) == Some(0)
        })
    });
}

// Modern images can live in MobileAsset storage outside CoreSimulator/Images.
// Trust simctl for size and never descend into mountPath or runtimeBundlePath.
fn runtime_image(image: &serde_json::Value) -> Option<Finding> {
    let path = PathBuf::from(image["path"].as_str()?);
    let mut parts = path.strip_prefix(ASSETS).ok()?.components();
    let platform = parts
        .next()?
        .as_os_str()
        .to_str()?
        .strip_prefix("com_apple_MobileAsset_")?
        .strip_suffix("SimulatorRuntime")?;
    if !parts.next()?.as_os_str().to_str()?.ends_with(".asset")
        || parts.next()?.as_os_str() != "AssetData"
        || !parts.all(|p| matches!(p, Component::Normal(_)))
        || path.extension()? != "dmg"
    {
        return None;
    }
    let size = image["sizeBytes"].as_u64().filter(|n| *n > 0)?;
    let note = match (platform, image["version"].as_str()) {
        ("iOS" | "watchOS" | "tvOS" | "xrOS" | "visionOS", Some(v))
            if v.len() <= 15 && v.split('.').all(|n| n.parse::<u16>().is_ok()) =>
        {
            format!("{platform} {v}. {RUNTIME}")
        }
        _ => RUNTIME.into(),
    };
    Some(Finding {
        kind: "simulator-runtime".into(),
        path,
        size,
        note,
    })
}

pub(super) fn extra(s: &Settings, roots: &[PathBuf]) -> Vec<Finding> {
    let assets = Path::new(ASSETS);
    if !cfg!(target_os = "macos")
        || crate::cancelled()
        || s.explicit
            && !roots
                .iter()
                .any(|p| assets.starts_with(p) || p.starts_with(assets))
    {
        return vec![];
    }
    let Ok(guard) = Guard::new(s) else {
        return vec![];
    };
    if !local(assets, &guard) {
        return vec![];
    }
    let Ok(data) = run(
        Command::new("/usr/bin/xcrun").args(["simctl", "runtime", "list", "-j"]),
        8,
    ) else {
        return vec![];
    };
    let Ok(images) = serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&data)
    else {
        return vec![];
    };
    let mut seen = HashSet::new();
    images
        .values()
        .filter_map(runtime_image)
        .filter(|f| {
            (!s.explicit || in_scope(&f.path, roots))
                && local(&f.path, &guard)
                && seen.insert(f.path.clone())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kind(path: &str) -> Option<&'static str> {
        let home = Path::new("/Users/test");
        classify(&home.join(path), home).map(|(k, _)| k)
    }

    #[test]
    fn recognize_managed_models_and_irreplaceable_standalone_weights() {
        for p in [
            ".cache/huggingface/hub/models--test--example",
            ".cache/torch/hub/checkpoints",
            ".lmstudio/models/test/model",
            ".cache/lm-studio/models/test/model",
            ".ollama/models/blobs",
            "/Volumes/Fast/checkpoint.safetensors",
            "Downloads/model.gguf",
        ] {
            assert_eq!(kind(p), Some("ai-model"), "{p}");
        }
        for p in [
            ".cache/huggingface/hub/models--test--example/blobs/weights.safetensors",
            ".lmstudio/models/test/model/shard-1.gguf",
            ".ollama/id_ed25519",
            "Downloads/archive.bin",
        ] {
            assert_eq!(kind(p), None, "{p}");
        }
    }

    #[test]
    fn recognize_vm_storage_and_xcode_only_in_expected_locations() {
        for p in [
            "Parallels/Mac.pvm",
            "Documents/Guest.utm",
            "VMs/Guest.vmwarevm",
            ".colima/_lima/colima/diffdisk",
            ".lima/default/diffdisk",
            ".orbstack/data",
            "VMs/Ubuntu.qcow2",
        ] {
            assert_eq!(kind(p), Some("virtual-machine"), "{p}");
        }
        for p in [
            "/Applications/Xcode.app",
            "Applications/Xcode-Preview.app",
            "Applications/Xcode_16.3.app",
        ] {
            assert_eq!(kind(p), Some("xcode-app"), "{p}");
        }
        for p in [
            "/Library/Developer/CoreSimulator/Images/image.dmg",
            "Library/Developer/CoreSimulator/Profiles/Runtimes/iOS.simruntime",
        ] {
            assert_eq!(kind(p), Some("simulator-runtime"), "{p}");
        }
        for p in [
            "Xcodes.app",
            "Photos/picture.raw",
            "Downloads/old.dmg",
            "diffdisk",
            "/Library/Developer/CoreSimulator/Volumes/os/Library/Developer/CoreSimulator/Profiles/Runtimes/os.simruntime",
        ] {
            assert_eq!(kind(p), None, "{p}");
        }
    }

    #[test]
    fn runtime_metadata_requires_a_backing_asset_not_a_mount() {
        let path = "/System/Library/AssetsV2/com_apple_MobileAsset_iOSSimulatorRuntime/abc.asset/AssetData/Restore/os.dmg";
        let mount = "/Library/Developer/CoreSimulator/Volumes/iOS_22C150";
        let mut data =
            json!({"sizeBytes": 8000000000u64, "mountPath":mount, "runtimeBundlePath":mount});
        assert!(runtime_image(&data).is_none());
        for p in [mount, "/tmp/image.dmg", &path.replace("Restore", "../..")] {
            data["path"] = json!(p);
            assert!(runtime_image(&data).is_none());
        }
        data["path"] = json!(path);
        data["version"] = json!("18.2");
        let hit = runtime_image(&data).unwrap();
        assert!(hit.note.starts_with("iOS 18.2"));
        assert_eq!(hit.path, Path::new(path));
        assert_eq!(hit.size, 8_000_000_000);
        data["sizeBytes"] = json!(-1);
        assert!(runtime_image(&data).is_none());
    }

    #[test]
    fn inventory_boundaries_preserve_ancestor_checks_and_local_validation() {
        use clap::Parser;
        use std::{
            ffi::OsStr,
            fs,
            os::unix::{ffi::OsStrExt, fs::symlink},
        };

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let cli = crate::cli::Cli::parse_from(["lu-cleaner", "scan", "--deep"]);
        let mut s = Settings::new(&cli, home.clone()).unwrap();
        let caches = home.join("Library/Caches");
        let blocked = caches.join("Example");
        let allowed = caches.join("Example-2");
        fs::create_dir_all(blocked.join("sub")).unwrap();
        fs::create_dir_all(&allowed).unwrap();
        symlink(&allowed, caches.join("alias")).unwrap();
        s.exclude.push(caches.join("EXAMPLE"));
        s.protect.push(caches.join("Café"));
        s.protect.push(caches.join(OsStr::from_bytes(b"bad-\xff")));
        let paths = boundaries(&s).unwrap();
        let guard = Guard::new(&s).unwrap();
        for path in [
            &caches,
            &allowed,
            &blocked,
            &blocked.join("sub"),
            &caches.join("alias"),
            &caches.join("missing"),
        ] {
            assert_eq!(local(path, &guard), local_leftover(path, &paths));
        }
        assert!(local_leftover(&caches, &paths));
        assert!(local_leftover(&allowed, &paths));
        assert!(!local_leftover(&blocked, &paths));
        assert!(!local_leftover(&blocked.join("sub"), &paths));
        assert!(!local_leftover(&caches.join("alias"), &paths));
        assert!(!local_leftover(&caches.join("missing"), &paths));
        assert!(!local_leftover(Path::new("Library/Caches"), &paths));
        assert!(paths.contains(&crate::guard::key(&caches.join("CAFE\u{301}"))));
        assert!(paths.contains(&crate::guard::key(&caches.join("bad-\u{fffd}"))));
    }

    #[test]
    fn app_residue_requires_an_exact_non_apple_id_and_stale_directories() {
        assert_eq!(
            kind("Library/Caches/com.example.Editor"),
            Some("app-leftover")
        );
        for id in [
            "com.apple.Media",
            "com.Apple.Media",
            "com.example",
            "com.example.Editor.ShipIt",
            "com.example.Bad'*",
            "com.example.Editor/child",
        ] {
            assert!(!bundle_id(id), "{id}");
        }
        let d = tempfile::tempdir().unwrap();
        assert!(!old_folder(d.path()));
        let old = std::time::SystemTime::now() - Duration::from_secs(120 * 86400);
        std::fs::File::open(d.path())
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(old_folder(d.path()));
        assert!(!in_scope(d.path(), &[d.path().join("child")]));
    }
}
