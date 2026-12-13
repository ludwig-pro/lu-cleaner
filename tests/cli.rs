use serde_json::Value;
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::{tempdir, TempDir};

struct Home(TempDir, PathBuf);
impl Home {
    fn new() -> Self {
        let d = tempdir().unwrap();
        let p = d.path().canonicalize().unwrap();
        Self(d, p)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.1.join(name)
    }
    fn write(&self, name: &str, content: &str) -> PathBuf {
        let p = self.path(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, content).unwrap();
        p
    }
    fn project(&self) -> PathBuf {
        self.write("dev/project/package.json", "{}");
        self.write("dev/project/node_modules/pkg/file.js", "hello");
        self.path("dev/project/node_modules")
    }
    fn command(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_lu-cleaner"));
        c.env_clear()
            .env("HOME", &self.1)
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("LU_NO_UPDATE", "1")
            .env("LU_NO_CACHE", "1")
            .env("LU_CLEANER_CONFIG", self.path("settings.toml"))
            .current_dir(self.0.path());
        c
    }
    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }
    fn json(&self, args: &[&str]) -> Value {
        let o = self.command().args(args).arg("--json").output().unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        serde_json::from_slice(&o.stdout).unwrap()
    }
    fn git(&self, dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .env("HOME", &self.1)
            .args([
                "-c",
                "user.name=Tester",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .current_dir(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success())
    }
}
#[test]
fn profiles_and_config_precedence() {
    let h = Home::new();
    let cfg = h.json(&["config", "show"]);
    assert_eq!(cfg["scan"]["mode"], "fast");
    assert_eq!(cfg["scan"]["io"], 8);
    assert!(h.run(&["config", "init"]).status.success());
    assert!(!h.run(&["config", "init"]).status.success());
    assert_eq!(h.json(&["config"])["config"]["scan_mode"], "fast");
    h.write("settings.toml", "scan_mode='eco'\nuse_trash=true");
    let eco = h.json(&["config"]);
    assert_eq!(eco["scan"]["commands"], 1);
    assert_eq!(eco["scan"]["io"], 2);
    let fast = h.json(&["--scan-mode", "fast", "config", "show", "--trash=false"]);
    assert_eq!(fast["scan"]["mode"], "fast");
    assert_eq!(fast["clean"]["trash"], false);
    assert_eq!(h.json(&["config"])["scan"]["mode"], "eco");
}
#[test]
fn bad_input_fails_without_cleaning() {
    let h = Home::new();
    let tree = h.project();
    for args in [
        &["clean", "-y"][..],
        &["clean", "-y", "--kind", "catalog"],
        &["artifacts", "--target", "typo", "--yes"],
        &["--scan-mode", "typo"],
        &["--category", "cursor"],
        &["clean", "-y", "--risk", "never", "-k", "node_modules"],
        &["scan", "--min-size", "-1"],
        &["scan", "--older-than", "abc"],
        &["clean", "--json"],
    ] {
        assert_eq!(h.run(args).status.code(), Some(2), "{args:?}");
        assert!(tree.exists());
    }
    h.write("settings.toml", "dangerous=true");
    assert!(!h
        .run(&["clean", "--yes", "-c", "artifacts"])
        .status
        .success());
    assert!(tree.exists())
}
#[test]
fn catalog_matches_original_inventory() {
    let h = Home::new();
    let full = h.json(&["catalog"]);
    let expected: Value = serde_json::from_str(include_str!("../data/catalog.json")).unwrap();
    assert_eq!(full, expected);
    assert_eq!(full.as_array().unwrap().len(), 204);
    let subset = h.json(&["catalog", "-c", "js", "-k", "npm-cache"]);
    assert_eq!(subset[0]["id"], "js-npm-cache");
}
#[test]
fn links_count_allocated_blocks_once_and_do_not_escape() {
    let h = Home::new();
    let p = h.project();
    let f = p.join("pkg/file.js");
    fs::hard_link(&f, p.join("also")).unwrap();
    fs::hard_link(&f, h.path("outside")).unwrap();
    symlink(".", p.join("cycle")).unwrap();
    let a = h.json(&["artifacts", "--min-size", "0"]);
    let b = h.json(&["artifacts", "--min-size", "0", "--scan-mode", "eco"]);
    assert_eq!(a["totals"], b["totals"]);
    let item = &a["items"][0];
    assert_eq!(item["files"], 3);
    assert!(!item["recommended"].as_bool().unwrap());
    assert!(item["size"].as_u64().unwrap() >= item["freed"].as_u64().unwrap());
    let sim = h.json(&["clean", "-yn", "-c", "artifacts"]);
    assert_eq!(sim["results"][0]["status"], "dry-run");
    assert!(p.exists());
    assert_eq!(h.json(&["history"])["total"], 0)
}
#[test]
fn cleanup_and_history_only_touch_the_named_artifact() {
    let h = Home::new();
    let p = h.project();
    let outside = h.write("valuable.txt", "keep me");
    symlink(&outside, p.join("link")).unwrap();
    let r = h.json(&["artifacts", "-y", "--target", "node_modules"]);
    assert_eq!(r["results"][0]["status"], "done", "{r}");
    assert!(!p.exists());
    assert_eq!(fs::read_to_string(outside).unwrap(), "keep me");
    assert!(h.path("dev/project/package.json").is_file());
    assert_eq!(h.json(&["history"])["total"], 1);
}
#[test]
fn trash_is_exclusive_and_never_freed() {
    let h = Home::new();
    let p = h.project();
    h.write(".Trash/node_modules/a", "saved");
    let report = h.json(&["clean", "--yes", "-k", "node_modules", "--trash"]);
    assert_eq!(report["results"][0]["status"], "done", "{report}");
    assert_eq!(report["estimated_freed"], 0);
    assert!(!p.exists());
    assert!(h.path(".Trash/node_modules/a").exists());
    assert!(h.path(".Trash/node_modules 1/pkg/file.js").exists());
    assert_eq!(h.json(&["history"])["freed"], 0);
}
#[test]
fn symlink_trash_is_refused() {
    let h = Home::new();
    let p = h.project();
    let elsewhere = h.path("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, h.path(".Trash")).unwrap();
    let report = h.json(&["artifacts", "-y", "--trash"]);
    assert_eq!(report["results"][0]["status"], "skipped");
    assert!(p.exists());
    assert_eq!(fs::read_dir(elsewhere).unwrap().count(), 0)
}
#[test]
fn markers_protected_ancestors_and_nested_checkouts() {
    let h = Home::new();
    let p = h.project();
    h.write(
        "settings.toml",
        "protect=['~/dev/project/node_modules/pkg/file.js']",
    );
    let clean = ["artifacts", "--yes", "--force", "--risk", "caution"];
    assert_eq!(h.json(&clean)["results"], serde_json::json!([]));
    assert!(p.exists());
    h.write("settings.toml", "exclude=['~/dev/project']");
    assert_eq!(h.json(&clean)["results"], serde_json::json!([]));
    h.write("settings.toml", "");
    h.write("dev/project/node_modules/pkg/.git", "gitdir: broken");
    assert_eq!(h.json(&clean)["results"], serde_json::json!([]));
    assert!(p.exists());
    h.write("dev/other/node_modules/valuable.txt", "keep");
    h.write("dev/other/build/code.rs", "keep");
    symlink(&p, h.path("dev/linked")).unwrap();
    let result = h.json(&["artifacts", "--min-size", "0"]);
    assert_eq!(result["items"].as_array().unwrap().len(), 1);
    assert_eq!(result["items"][0]["cleanable"], false);
}
#[test]
fn git_tracked_content_is_never_removed() {
    let h = Home::new();
    let p = h.project();
    let repo = p.parent().unwrap();
    h.git(repo, &["init", "-q"]);
    h.git(repo, &["add", "-f", "node_modules/pkg/file.js"]);
    h.json(&["artifacts", "--yes", "--force", "--risk", "caution"]);
    assert!(p.exists());
}
#[test]
fn artifacts_and_generic_build_rules() {
    let h = Home::new();
    h.project();
    h.write("dev/project/ios/Podfile", "");
    h.write("dev/project/ios/Pods/pod", "data");
    h.write("dev/project/dist/index.html", "hand-written");
    h.write("dev/project/build/README.md", "source");
    let a = h.json(&["artifacts", "--min-size", "0", "-t", "pods"]);
    assert_eq!(a["items"].as_array().unwrap().len(), 1);
    assert_eq!(a["items"][0]["kind"], "ios-pods");
    let all = h.json(&["artifacts", "--min-size", "0"]);
    assert_eq!(all["items"].as_array().unwrap().len(), 3);
    assert!(all["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["kind"] == "dist" && i["risk"] == "caution" && i["recommended"] == false));
}
#[test]
fn worktree_recheck_preserves_branch() {
    let h = Home::new();
    h.write("dev/main/readme", "first");
    let main = h.path("dev/main");
    h.git(&main, &["init", "-q"]);
    h.git(&main, &["add", "readme"]);
    h.git(&main, &["commit", "-qm", "init"]);
    h.git(&main, &["worktree", "add", "-qb", "side", "../side"]);
    let report = h.json(&["wt", "-l", "--min-size", "0"]);
    assert_eq!(report["items"][0]["meta"]["branch"], "side", "{report}");
    let out = h.json(&["worktrees", "--yes", "--dry-run"]);
    assert_eq!(out["results"][0]["status"], "dry-run", "{out}");
    h.write("dev/side/readme", "local edits");
    h.json(&["wt", "--yes", "--risk", "caution"]);
    assert!(h.path("dev/side/readme").exists());
    h.git(&main, &["rev-parse", "--verify", "refs/heads/side"]);
}
#[test]
fn inspection_and_diagnostics_are_read_only() {
    let h = Home::new();
    h.project();
    assert_eq!(h.json(&["diagnostics"])["enabled"], false);
    assert!(!h.run(&["diagnostics", "enable", "-y"]).status.success());
    assert_eq!(h.json(&["diagnostics", "disable"])["enabled"], false);
    assert_eq!(h.json(&["diagnostics", "status"])["decision"], "declined");
    assert_eq!(h.json(&["doctor", "--no-scan"])["scanned"], false);
    assert_eq!(h.json(&["devices", "--list"])["totals"]["items"], 0);
    assert_eq!(
        h.json(&["analyze", "dev", "--all"])["entries"][0]["name"],
        "project"
    );
    assert_eq!(h.json(&["version"])["runtime"], "rust");
    assert!(h.run(&["completion", "zsh"]).status.success())
}

#[test]
fn cleanup_distinguishes_failures_from_skips_and_keeps_details_local() {
    use std::os::unix::fs::PermissionsExt;

    let h = Home::new();
    // Only the fixture executable is on PATH. Verification succeeds, the
    // actual operation fails, and a separate file cleanup can still finish.
    let docker = h.write(
        "bin/docker",
        r#"#!/bin/sh
case "$*" in
    "context show") echo private-context ;;
    "context inspect "*) echo unix:///private/socket ;;
    *"system df "*) echo '{"Type":"Build Cache","Reclaimable":"1GB"}' ;;
    *) exit 1 ;;
esac
"#,
    );
    fs::set_permissions(docker, fs::Permissions::from_mode(0o700)).unwrap();
    let dsn = "https://public@example.invalid/42";
    let run = |args: &[&str]| {
        h.command()
            .env("PATH", h.path("bin"))
            .env("LU_DIAGNOSTICS_DSN", dsn)
            // An unsupported proxy scheme makes curl fail without sending data.
            .env("https_proxy", "disabled://127.0.0.1")
            .args(["--yes", "-k", "docker-build-cache,js-dotslash-cache"])
            .args(args)
            .output()
            .unwrap()
    };
    let skipped = run(&["--trash"]);
    assert!(skipped.status.success());
    assert!(String::from_utf8_lossy(&skipped.stdout).contains("0 done · 1 skipped · 0 failed"));
    let cache = h.write("Library/Caches/dotslash/file", "test");
    let dry = run(&["--dry-run"]);
    assert!(dry.status.success());
    assert!(cache.exists());
    assert_eq!(h.json(&["history"])["total"], 0);

    let failed = run(&[]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&failed.stdout).contains("1 done · 0 skipped · 1 failed"));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("cleanup failed for 1 of 2 items"));
    assert!(!cache.exists());
    assert_eq!(h.json(&["history"])["total"], 2);
    let history = h.run(&["history"]);
    assert!(String::from_utf8_lossy(&history.stdout).contains("command failed"));
    let report = h.path(".local/state/lu-cleaner/diagnostics/last-report.json");
    assert!(!report.exists());

    let enabled = h
        .command()
        .env("LU_DIAGNOSTICS_DSN", dsn)
        .args(["diagnostics", "enable", "--accept-notice", "2026-10-03.2"])
        .output()
        .unwrap();
    assert!(enabled.status.success());
    assert!(run(&["--trash"]).status.success());
    assert!(run(&["--dry-run"]).status.success());
    assert!(!report.exists());
    let failed = run(&["--json"]);
    assert_eq!(failed.status.code(), Some(1));
    let result: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(result["results"][0]["status"], "failed");
    let exported = h.json(&["diagnostics", "export"]);
    assert_eq!(exported["message"], "cleanup_failed");
    assert_eq!(exported["tags"]["command"], "clean");
    assert!(!exported.to_string().contains("private-context"));
    assert!(!exported.to_string().contains("command failed"));
    assert_eq!(h.json(&["diagnostics", "disable"])["enabled"], false);
    assert!(!report.exists());
}

#[test]
fn avd_requires_matching_registration_and_preserves_active_image() {
    let h = Home::new();
    let dir = h.path(".android/avd/test.avd");
    let ini = h.write(
        ".android/avd/test.ini",
        &format!("path={}\n", dir.display()),
    );
    h.write(
        ".android/avd/test.avd/config.ini",
        "image.sysdir.1=system-images/android-35/google/arm64/\n",
    );
    h.write(
        "Library/Android/sdk/system-images/android-35/google/arm64/image.bin",
        "sdk",
    );
    let report = h.json(&["devices", "--list", "--min-size", "0"]);
    let find = |kind: &str| {
        report["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["kind"] == kind)
            .unwrap()
    };
    assert_eq!(find("android-system-image")["cleanable"], false);
    assert_eq!(find("android-avd")["paths"].as_array().unwrap().len(), 2);
    let args = [
        "devices",
        "--yes",
        "--dry-run",
        "--risk",
        "caution",
        "-k",
        "android-avd",
    ];
    assert_eq!(h.json(&args)["results"][0]["status"], "dry-run");
    fs::write(ini, "path=/Users/other").unwrap();
    assert!(h.json(&args)["results"].as_array().unwrap().is_empty());
    assert!(dir.is_dir());
}

#[test]
fn scoped_plan_and_excluded_projects() {
    let h = Home::new();
    h.project();
    for n in 0..15 {
        h.write(&format!("dev/extra-{n}/package.json"), "{}");
        h.write(&format!("dev/extra-{n}/node_modules/pkg/data"), "fixture");
    }
    h.write(
        "settings.toml",
        "exclude=['~/dev/project']\nprotect=['~/dev/extra-0/node_modules/pkg/data']",
    );
    for mode in ["eco", "fast"] {
        let v = h.json(&["artifacts", "--min-size", "0", "--scan-mode", mode]);
        assert_eq!(v["items"].as_array().unwrap().len(), 14);
    }
    h.write("settings.toml", "disabled_categories=['artifacts']");
    assert_eq!(h.run(&["artifacts", "-y"]).status.code(), Some(2));
    assert!(h.path("dev/project/node_modules").is_dir());
}
#[test]
fn invalid_workers_and_stable_version_contract() {
    let h = Home::new();
    let r = h
        .command()
        .env("LU_WALKERS", "0")
        .args(["config", "show", "--verbose", "--json"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&r.stderr).contains("LU_WALKERS"));
    assert_eq!(
        serde_json::from_slice::<Value>(&r.stdout).unwrap()["scan"]["io"],
        8
    );
    assert_eq!(h.json(&["version"])["runtime"], "rust");
}
#[test]
fn isolated_temp_cache_and_protected_state() {
    let h = Home::new();
    h.write("temporary/metro-cache/data", "payload");
    let r = h
        .command()
        .env("TMPDIR", h.path("temporary"))
        .args(["scan", "--min-size", "0", "-k", "js-metro-cache", "--json"])
        .output()
        .unwrap();
    let r: Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(r["items"][0]["kind"], "js-metro-cache", "{r}");
    let other = tempdir().unwrap();
    symlink(other.path(), h.path(".local")).unwrap();
    h.project();
    let r = h.run(&["artifacts", "-y"]);
    assert!(r.status.success());
    assert!(!other.path().join("state").exists());
    assert!(String::from_utf8_lossy(&r.stderr).contains("history unavailable"));
}

#[cfg(target_os = "macos")]
#[test]
fn mac_cache_rejects_deep_changes() {
    let h = Home::new();
    let dir = h.project();
    for n in 0..520 {
        fs::write(dir.join(format!("pkg/{n}")), b"file").unwrap()
    }
    let scan = || {
        let r = h
            .command()
            .env_remove("LU_NO_CACHE")
            .args(["artifacts", "--min-size", "0", "--json"])
            .output()
            .unwrap();
        assert!(r.status.success());
        serde_json::from_slice::<Value>(&r.stdout).unwrap()["items"][0]["files"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(scan(), 521);
    assert_eq!(scan(), 521);
    h.write("dev/project/node_modules/pkg/added", "a");
    assert_eq!(scan(), 522);
}

#[test]
fn history_keeps_one_previous_file_and_ignores_invalid_lines() {
    let h = Home::new();
    h.project();
    let history = h.path(".local/state/lu-cleaner/history.jsonl");
    fs::create_dir_all(history.parent().unwrap()).unwrap();
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let mut f = fs::OpenOptions::new()
        .mode(0o600)
        .create_new(true)
        .write(true)
        .open(&history)
        .unwrap();
    writeln!(f, "{{\"name\":\"older\",\"freed\":17}}").unwrap();
    f.set_len(5 * 1024 * 1024).unwrap();
    drop(f);
    let response = h.json(&["artifacts", "--yes"]);
    assert_eq!(response["results"][0]["status"], "done");
    assert!(history.with_file_name("history.previous.jsonl").is_file());
    let latest = h.json(&["history", "--limit", "1"]);
    assert_eq!(latest["total"], 2);
    assert_eq!(latest["entries"].as_array().unwrap().len(), 1);
    assert_eq!(latest["entries"][0]["status"], "done");
}

#[test]
fn update_modes_persist_and_never_grant_cleanup() {
    let h = Home::new();
    let project = h.project();
    let status = h.json(&["update", "--status"]);
    assert_eq!(status["mode"], "auto");
    assert_eq!(status["eligible"], false);
    for mode in ["off", "prompt", "auto"] {
        assert!(h.run(&["update", &format!("--{mode}")]).status.success());
        assert_eq!(h.json(&["update", "--status"])["mode"], mode);
    }
    for flags in [
        &["update", "--check", "--rollback"][..],
        &["update", "--auto", "--off"],
        &["update", "--dry-run", "--off"],
        &["update", "--yes", "--smart", "--off"],
        &["update", "--rollback"],
        &["update"],
    ] {
        assert!(!h.run(flags).status.success(), "{flags:?}");
    }
    assert_eq!(h.json(&["update", "--status"])["mode"], "auto");
    assert!(project.join("pkg/file.js").is_file());
}
