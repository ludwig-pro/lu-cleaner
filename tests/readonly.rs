use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
    process::Command,
};

fn clean(home: &Path, kind: &str, extra: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_lu-cleaner"))
        .env_clear()
        .env("HOME", home)
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("LU_NO_UPDATE", "1")
        .env("LU_NO_CACHE", "1")
        .current_dir(home)
        .args(["clean", "--yes", "--json", "--kind", kind])
        .args(extra)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["results"].as_array().unwrap().len(), 1, "{report}");
    report["results"][0].clone()
}

fn mode(path: &Path) -> u32 {
    path.metadata().unwrap().permissions().mode() & 0o777
}

#[test]
fn dotslash_deletes_readonly_directories_without_changing_link_targets() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("Library/Caches/dotslash");
    let child = root.join("devtools");
    let outside = home.path().join("outside");
    fs::create_dir_all(&child).unwrap();
    fs::create_dir(&outside).unwrap();
    let file = outside.join("data");
    fs::write(&file, b"preserve").unwrap();
    fs::hard_link(&file, child.join("link")).unwrap();
    symlink(&outside, child.join("symlink")).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    for path in [&root, &child, &outside] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o555)).unwrap();
    }

    let dry = clean(home.path(), "js-dotslash-cache", &["--dry-run"]);
    assert_eq!(dry["status"], "dry-run", "{dry}");
    assert_eq!((mode(&root), mode(&child)), (0o555, 0o555));
    let result = clean(home.path(), "js-dotslash-cache", &[]);
    assert_eq!(result["status"], "done", "{result}");
    assert!(!root.exists());
    assert_eq!((mode(&outside), mode(&file)), (0o555, 0o444));
    assert_eq!(fs::read(&file).unwrap(), b"preserve");
    fs::set_permissions(outside, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn trash_preserves_dotslash_permissions() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("Library/Caches/dotslash");
    let child = root.join("devtools");
    fs::create_dir_all(&child).unwrap();
    fs::write(child.join("tool"), b"binary").unwrap();
    fs::set_permissions(&child, fs::Permissions::from_mode(0o555)).unwrap();
    #[cfg(target_os = "linux")]
    if unsafe { libc::geteuid() } != 0 {
        fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();
        let result = clean(home.path(), "js-dotslash-cache", &["--trash"]);
        assert_eq!(result["status"], "skipped", "{result}");
        assert_eq!((mode(&root), mode(&child)), (0o555, 0o555));
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let result = clean(home.path(), "js-dotslash-cache", &["--trash"]);
    assert_eq!(result["status"], "done", "{result}");
    let moved = home.path().join(".Trash/dotslash/devtools");
    assert_eq!(mode(&moved), 0o555);
    fs::set_permissions(moved, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn readonly_parent_skips_every_target_before_group_deletion() {
    if unsafe { libc::geteuid() } == 0 {
        return; // root bypasses the permission check
    }
    let home = tempfile::tempdir().unwrap();
    let locked = home.path().join(".cache");
    let first = home.path().join("Library/Caches/esbuild");
    let second = locked.join("esbuild");
    for path in [&second, &first] {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join("tool"), b"binary").unwrap();
    }
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    for extra in [&["--dry-run"][..], &[], &["--trash"]] {
        let result = clean(home.path(), "js-esbuild-cache", extra);
        assert_eq!(result["status"], "skipped", "{result}");
        assert!(result["message"].as_str().unwrap().contains("read-only"));
        assert_eq!(mode(&locked), 0o555);
        assert!(first.join("tool").exists() && second.join("tool").exists());
    }
    fs::set_permissions(locked, fs::Permissions::from_mode(0o700)).unwrap();
}
