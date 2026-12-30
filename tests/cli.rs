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
fn analyze_keeps_the_json_shape_and_text_limit() {
    let h = Home::new();
    h.write("docs/資料\nfile", "hello");
    h.write("docs/nested/data", "content");
    symlink("missing", h.path("docs/dangling")).unwrap();
    let output = h.run(&["analyze", "docs", "--top", "1", "--json"]);
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(report["root"], h.path("docs").to_str().unwrap());
    assert_eq!(
        report["total"],
        entries
            .iter()
            .map(|x| x["size"].as_u64().unwrap())
            .sum::<u64>()
    );
    assert!(entries
        .windows(2)
        .all(|pair| pair[0]["size"].as_u64() >= pair[1]["size"].as_u64()));
    for e in entries {
        let path = Path::new(e["path"].as_str().unwrap());
        assert_eq!(path.parent(), Some(h.path("docs").as_path()));
        assert_eq!(e["name"], path.file_name().unwrap().to_str().unwrap());
        assert_eq!(e["dir"], path.ends_with("nested"));
        assert_eq!(e["files"], 1);
        assert_eq!(e["unreadable"], 0);
    }
    assert_eq!(
        output.stdout,
        format!("{}\n", serde_json::to_string_pretty(&report).unwrap()).into_bytes()
    );
    let text = h.run(&["analyze", "docs", "--top", "1"]);
    assert_eq!(String::from_utf8(text.stdout).unwrap().lines().count(), 2);
    let all = h.run(&["analyze", "docs", "--all"]);
    assert!(String::from_utf8(all.stdout)
        .unwrap()
        .contains(" 1  資料 file\n"));
}

#[test]
fn limited_analysis_keeps_the_total_and_stable_order_across_batches() {
    let h = Home::new();
    // More than two batches, with ties on both sides of the cutoff.
    for i in 0..2100 {
        h.write(&format!("docs/file-{i}"), "x");
    }
    let last = fs::read_dir(h.path("docs"))
        .unwrap()
        .last()
        .unwrap()
        .unwrap();
    fs::write(last.path(), vec![0u8; 64 * 1024]).unwrap();
    let all = h.run(&["analyze", "docs", "--all"]);
    assert!(all.status.success());
    let full = String::from_utf8(all.stdout).unwrap();
    assert_eq!(full.lines().count(), 2101);
    for top in [1, 25, 256, 257, 1024, 2100, usize::MAX, 0] {
        let out = h.run(&["analyze", "docs", "--top", &top.to_string()]);
        assert!(out.status.success());
        let n = if top == 0 { 2100 } else { top.min(2100) };
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            full.split_inclusive('\n').take(n + 1).collect::<String>()
        );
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
fn artifact_age_uses_source_activity_before_sizing() {
    let h = Home::new();
    h.project();
    let manifest = h.write("dev/stale/package.json", "{}");
    h.write("dev/stale/node_modules/pkg/rebuilt.js", "new output");
    fs::File::open(manifest)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000))
        .unwrap();
    for (filter, count) in [
        (&["--older-than", "1d"][..], 1),
        (&["--smart"], 1),
        (&["--older-than", "0"], 2),
    ] {
        let mut args = vec!["artifacts", "--min-size", "0", "--verbose", "--json"];
        args.extend_from_slice(filter);
        let out = h.run(&args);
        assert!(out.status.success());
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        let items = report["items"].as_array().unwrap();
        assert_eq!(items.len(), count);
        assert!(items
            .iter()
            .any(|it| it["path"] == h.path("dev/stale/node_modules").to_str().unwrap()));
        let log = String::from_utf8(out.stderr).unwrap();
        assert!(log.contains(&format!("trees={count} ")), "{log}");
    }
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
fn ignored_directory_probe_requires_a_possible_visible_directory() {
    use std::os::unix::fs::PermissionsExt;

    let h = Home::new();
    h.write("dev/flat/.gitignore", ".hidden/\nsource/generated/\n");
    h.write("dev/flat/.hidden/data", "private");
    h.write("dev/flat/main.rs", "fn main() {}");
    h.git(&h.path("dev/flat"), &["init", "-q"]);
    let wrapper = h.write(
        "bin/git",
        "#!/bin/sh\necho \"$*\" >> \"$HOME/calls\"\nPATH=\"$REAL_PATH\" exec git \"$@\"\n",
    );
    fs::set_permissions(wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let scan = || {
        let out = h
            .command()
            .env("REAL_PATH", std::env::var_os("PATH").unwrap())
            .env("PATH", h.path("bin"))
            .args(["scan", "-k", "ignored-dir", "--min-size", "0", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    assert_eq!(scan()["items"], serde_json::json!([]));
    assert!(!h.path("calls").exists());

    h.write("dev/flat/source/generated/data", "build");
    scan();
    let calls = fs::read_to_string(h.path("calls")).unwrap();
    assert_eq!(calls.lines().count(), 1);
    assert!(calls.contains("ls-files --others --ignored"));
}

#[test]
fn filtered_ignored_probes_keep_projects_on_either_side_of_a_repo() {
    use std::os::unix::fs::PermissionsExt;

    let h = Home::new();
    for dir in ["empty", "ancestor", "project/nested"] {
        h.write(&format!("dev/{dir}/src/main.py"), "pass");
        h.git(&h.path(&format!("dev/{dir}")), &["init", "-q"]);
    }
    h.project();
    h.write("dev/ancestor/app/package.json", "{}");
    h.write("dev/ancestor/app/node_modules/pkg/file.js", "hello");
    let wrapper = h.write(
        "bin/git",
        r#"#!/bin/sh
case "$*" in *--others*--ignored*) echo "$PWD" >> "$HOME/calls";; esac
PATH="$REAL_PATH" exec git "$@"
"#,
    );
    fs::set_permissions(wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    for flags in [&["--risk", "safe"][..], &["--smart"][..], &[]] {
        fs::write(h.path("calls"), "").unwrap();
        let out = h
            .command()
            .env("REAL_PATH", std::env::var_os("PATH").unwrap())
            .env("PATH", h.path("bin"))
            .args(["scan", "--min-size", "0", "--json"])
            .args(flags)
            .output()
            .unwrap();
        assert!(out.status.success());
        let calls = fs::read_to_string(h.path("calls")).unwrap();
        assert!(calls.lines().any(|d| d.ends_with("/ancestor")), "{calls}");
        assert!(
            calls.lines().any(|d| d.ends_with("/project/nested")),
            "{calls}"
        );
        assert_eq!(
            calls.lines().any(|d| d.ends_with("/empty")),
            flags.is_empty()
        );
    }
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
fn simulator_queries_require_a_local_device_and_keep_live_devices_report_only() {
    use std::os::unix::fs::PermissionsExt;

    let h = Home::new();
    let wrapper = h.write(
        "bin/xcrun",
        r#"#!/bin/sh
printf x >> "$HOME/calls"
printf '%s\n' "$DEVICES"
"#,
    );
    fs::set_permissions(wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let id = "00000000-0000-0000-0000-000000000001";
    let root = h.path("Library/Developer/CoreSimulator/Devices");
    let device = root.join(id);
    fs::create_dir_all(root.join("other")).unwrap();
    let scan = |state: &str, kinds: &[&str]| {
        let info = serde_json::json!({"devices": {"runtime": [{
            "name": "test phone", "udid": id, "state": state, "dataPath": device.join("data")
        }]}});
        let out = h
            .command()
            .env("PATH", h.path("bin"))
            .env("DEVICES", info.to_string())
            .args(["scan", "--json", "--min-size", "0", "-c", "simulators"])
            .args(kinds)
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["items"].take()
    };
    assert_eq!(scan("Shutdown", &[]), serde_json::json!([]));
    assert!(!h.path("calls").exists());
    fs::create_dir_all(device.join("data/Library")).unwrap();
    let files = ["-k", "ios-simulator-logs,ios-simulator-caches"];
    assert_eq!(scan("Shutdown", &files), serde_json::json!([]));
    let moderate = ["--risk", "moderate"];
    assert_eq!(scan("Shutdown", &moderate), serde_json::json!([]));
    assert_eq!(scan("Shutdown", &["--smart"]), serde_json::json!([]));
    assert!(!h.path("calls").exists());

    fs::create_dir_all(device.join("data/Library/Logs")).unwrap();
    let live = scan("Booted", &[]);
    let stopped = scan("Shutdown", &[]);
    for items in [&live, &stopped] {
        assert_eq!(items.as_array().unwrap().len(), 2);
    }
    assert!(live
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["cleanable"] == false));
    assert!(stopped
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["cleanable"] == true));
    assert_eq!(fs::read(h.path("calls")).unwrap(), b"xx");

    fs::create_dir_all(device.join("data/Library/Caches")).unwrap();
    for state in ["Shutdown", "Booted"] {
        let items = scan(state, &files);
        let rows = items.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row["cleanable"], state == "Shutdown");
            if state == "Shutdown" {
                assert_eq!(row["meta"]["udid"], id);
            }
        }
    }
    // Both paths share a single lookup per scan, with fresh state each time.
    assert_eq!(fs::read(h.path("calls")).unwrap(), b"xxxx");

    // Excluding the devices themselves must still verify both kinds of files.
    let restricted = scan("Booted", &moderate);
    let rows = restricted.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|i| i["cleanable"] == false));
    assert_eq!(scan("Booted", &["--smart"]), serde_json::json!([]));
    assert_eq!(fs::read(h.path("calls")).unwrap(), b"xxxxxx");

    // A verified sibling must not authorize logs for another device.
    let other = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
    fs::create_dir_all(root.join(other).join("data/Library/Logs")).unwrap();
    let items = scan("Shutdown", &files);
    let rows = items.as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for row in rows {
        if row["path"].as_str().unwrap().contains(other) {
            assert_eq!(row["cleanable"], false);
            assert!(row["meta"]["udid"].is_null());
        } else {
            assert_eq!(row["meta"]["udid"], id);
        }
    }
}
#[test]
fn git_probes_are_batched_and_keep_literal_paths_distinct() {
    use std::os::unix::fs::PermissionsExt;

    let h = Home::new();
    let repo = h.path("dev/mono");
    h.write(
        "dev/mono/.gitignore",
        "packages/*/node_modules/\nother/node_modules/\n",
    );
    h.git(&repo, &["init", "-q"]);
    for package in ["pkg", "pkg-2", "spaces [abc]", "new\nline", "a*b"] {
        h.write(&format!("dev/mono/packages/{package}/package.json"), "{}");
        h.write(
            &format!("dev/mono/packages/{package}/node_modules/pkg/data"),
            "data",
        );
    }
    h.git(&repo, &["add", "-f", "packages/pkg/node_modules/pkg/data"]);
    h.write("dev/mono/packages/live/package.json", "{}");
    h.write("dev/mono/packages/live/.next/output", "untracked");
    h.write("dev/mono/other/package.json", "{}");
    h.write(
        "dev/mono/other/node_modules/data",
        "ignored in a second root",
    );
    // Count processes rather than asserting a machine-dependent time limit.
    let wrapper = h.write(
        "bin/git",
        "#!/bin/sh\nprintf x >> \"$HOME/calls\"\nPATH=\"$REAL_PATH\" exec git \"$@\"\n",
    );
    fs::set_permissions(wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let out = h
        .command()
        .env("REAL_PATH", std::env::var_os("PATH").unwrap())
        .env("PATH", h.path("bin"))
        .args([
            "artifacts",
            "dev/mono/packages",
            "dev/mono/other",
            "--json",
            "--min-size",
            "0",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(h.path("calls")).unwrap(), b"xx");
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    let items = r["items"].as_array().unwrap();
    assert_eq!(items.len(), 7);
    for it in items {
        let project = Path::new(it["project"].as_str().unwrap());
        if project.ends_with("pkg") {
            assert_eq!(it["meta"]["git"], "tracked");
            assert_eq!(it["risk"], "never");
            assert_eq!(it["cleanable"], false);
        } else if project.ends_with("live") {
            assert_eq!(it["meta"]["git"], "untracked");
        } else {
            assert_eq!(it["meta"]["git"], "ignored");
        }
    }
}

#[test]
fn filtered_artifacts_skip_only_repositories_with_no_git_dependent_choices() {
    use std::os::unix::fs::PermissionsExt;

    let h = Home::new();
    h.project();
    h.git(&h.path("dev/project"), &["init", "-q"]);
    h.write("dev/project/.gitignore", "node_modules/\n");
    h.write("dev/app/Podfile", "");
    h.write("dev/app/Pods/A", "data");
    h.write("dev/app/package.json", "{}");
    h.write("dev/app/node_modules/B", "data");
    h.write("dev/app/.gitignore", "Pods/\nnode_modules/\n");
    h.git(&h.path("dev/app"), &["init", "-q"]);
    // The unrequested generic build rule still needs Git evidence to
    // decide whether to descend into this nested project.
    h.write("dev/other/Podfile", "");
    h.write("dev/other/build/nested/Podfile", "");
    h.write("dev/other/build/nested/Pods/C", "nested");
    h.write("dev/other/.gitignore", "build/\n");
    h.git(&h.path("dev/other"), &["init", "-q"]);

    let wrapper = h.write(
        "bin/git",
        "#!/bin/sh\necho \"$PWD\" >> \"$HOME/calls\"\nPATH=\"$REAL_PATH\" exec git \"$@\"\n",
    );
    fs::set_permissions(wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let out = h
        .command()
        .env("REAL_PATH", std::env::var_os("PATH").unwrap())
        .env("PATH", h.path("bin"))
        .args(["artifacts", "-t", "pods", "--min-size", "0", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let items = report["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["path"], h.path("dev/app/Pods").to_str().unwrap());
    assert_eq!(items[0]["meta"]["git"], "ignored");
    let calls = fs::read_to_string(h.path("calls")).unwrap();
    assert!(!calls.lines().any(|p| p.ends_with("/project")));
    assert!(calls.lines().any(|p| p.ends_with("/app")));
    assert!(calls.lines().any(|p| p.ends_with("/other")));
}

#[test]
fn git_failure_cannot_authorize_an_artifact_or_a_later_cleanup() {
    use std::os::unix::fs::PermissionsExt;

    let h = Home::new();
    let target = h.project();
    h.git(target.parent().unwrap(), &["init", "-q"]);
    h.write("dev/project/.gitignore", "node_modules/\n");
    let run = |args: &[&str]| {
        let output = h
            .command()
            .env("REAL_PATH", std::env::var_os("PATH").unwrap())
            .env("PATH", h.path("bin"))
            .args(args)
            .args(["-k", "node_modules", "--min-size", "0", "--json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    // Neither the batch nor the single-path fallback can read the index.
    let report = run(&["scan"]);
    assert_eq!(report["items"][0]["meta"]["git"], "unknown");
    assert_eq!(report["items"][0]["cleanable"], false);

    // Add a second project to exercise the batched discovery path.
    h.write("dev/project/other/package.json", "{}");
    h.write("dev/project/other/node_modules/file", "test");
    // Simulate a file being added to the index after discovery. The target
    // itself is unchanged, so a stamp alone would miss the new tracked file.
    let wrapper = h.write(
        "bin/git",
        r#"#!/bin/sh
export PATH="$REAL_PATH"
case "$*" in
    *"check-ignore --stdin"*)
        git "$@" && git add -f -- node_modules/pkg/file.js ;;
    *) exec git "$@" ;;
esac
"#,
    );
    fs::set_permissions(wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let dry = run(&[
        "clean",
        "--yes",
        "--dry-run",
        "--force",
        "--risk",
        "caution",
    ]);
    assert_eq!(dry["results"].as_array().unwrap().len(), 2);
    assert_eq!(dry["results"][0]["status"], "skipped", "{dry}");
    assert_eq!(dry["results"][0]["message"], "git status changed");
    assert_eq!(dry["results"][1]["status"], "dry-run");
    assert!(target.join("pkg/file.js").exists());
}

#[test]
fn smart_sizes_only_artifacts_still_eligible_for_recommendation() {
    let h = Home::new();
    h.project();
    h.write("dev/python/.venv/pyvenv.cfg", "home = /usr/bin");
    h.write("dev/python/script.py", "");
    for path in ["dev/project/package.json", "dev/python/script.py"] {
        fs::File::open(h.path(path))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000))
            .unwrap();
    }
    let args = [
        "scan",
        "-c",
        "artifacts",
        "--min-size",
        "0",
        "--verbose",
        "--json",
    ];
    for (flags, trees) in [(&["--smart"][..], 1), (&[][..], 2)] {
        let out = h.command().args(args).args(flags).output().unwrap();
        let log = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{log}");
        assert!(log.contains(&format!(" trees={trees} ")), "{log}");
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        let rows = report["items"].as_array().unwrap();
        assert_eq!(rows.len(), trees);
        assert!(rows
            .iter()
            .any(|it| it["kind"] == "node_modules" && it["recommended"] == true));
    }
}

#[test]
fn rejected_generic_directory_is_searched_for_nested_projects() {
    let h = Home::new();
    h.write("dev/app/package.json", "{}");
    h.write("dev/app/.gitignore", "node_modules/\n");
    h.write("dev/app/build/nested/package.json", "{}");
    h.write("dev/app/build/nested/node_modules/pkg/data", "data");
    h.write("dev/app/dist/sub/package.json", "{}");
    h.write("dev/app/dist/sub/node_modules/pkg/data", "data");
    h.write("dev/app/.netlify/cache/index", "data");
    h.write("dev/app/.netlify/functions-serve/index", "data");
    h.git(&h.path("dev/app"), &["init", "-q"]);
    let report = h.json(&["artifacts", "--min-size", "0"]);
    let mut kinds: Vec<_> = report["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect();
    kinds.sort_unstable();
    assert_eq!(
        kinds,
        [
            "netlify-cache",
            "netlify-functions-serve",
            "node_modules",
            "node_modules"
        ]
    );
}

#[test]
fn artifact_sizing_respects_risk_after_content_checks() {
    let h = Home::new();
    h.project();
    h.write("dev/project/Cargo.toml", "[package]");
    h.write("dev/project/target/debug/binary", "data");
    // Weak evidence promotes the generic dist folder to caution.
    h.write("dev/project/dist/index.html", "hand-written");
    for (risk, expected) in [
        ("safe", vec!["rust-target"]),
        ("moderate", vec!["node_modules", "rust-target"]),
        ("caution", vec!["dist", "node_modules", "rust-target"]),
    ] {
        let out = h.run(&[
            "scan",
            "-c",
            "artifacts",
            "--min-size",
            "0",
            "--risk",
            risk,
            "--verbose",
            "--json",
        ]);
        assert!(out.status.success());
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        let mut kinds: Vec<_> = report["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|it| it["kind"].as_str().unwrap())
            .collect();
        kinds.sort_unstable();
        assert_eq!(kinds, expected);
        let log = String::from_utf8(out.stderr).unwrap();
        assert!(log.contains(&format!("trees={} ", expected.len())), "{log}");
    }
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
fn worktree_kind_filter_skips_unrelated_registered_checkouts() {
    use std::os::unix::fs::PermissionsExt;

    let h = Home::new();
    h.write("dev/main/readme", "first");
    let main = h.path("dev/main");
    h.git(&main, &["init", "-q"]);
    h.git(&main, &["add", "readme"]);
    h.git(&main, &["commit", "-qm", "initial"]);
    // Only the registration leads to these checkouts outside discovery roots.
    for (branch, path) in [
        ("other", "../../external/other"),
        ("cursor", "../../external/.cursor/side"),
        ("codex", "../../external/.cursor/.codex/side"),
    ] {
        h.git(&main, &["worktree", "add", "-qb", branch, path]);
    }
    let scan = ["scan", "-c", "worktrees", "--min-size", "0"];
    let all = h.json(&scan);
    let rows = all["items"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        all["items"],
        h.json(&[&scan[..], &["-k", "worktrees"]].concat())["items"]
    );
    let wrapper = h.write(
        "bin/git",
        r#"#!/bin/sh
if [ "$PWD" = "$HOME/external/other" ]; then
    printf x >> "$HOME/unrelated"
fi
PATH="$REAL_PATH" exec git "$@"
"#,
    );
    fs::set_permissions(wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let output = h
        .command()
        .env("REAL_PATH", std::env::var_os("PATH").unwrap())
        .env("PATH", h.path("bin"))
        .args(scan)
        .args(["--json", "-k", "cursor-worktree,codex-worktree"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(!h.path("unrelated").exists());
    let filtered: Value = serde_json::from_slice(&output.stdout).unwrap();
    let selected = filtered["items"].as_array().unwrap();
    assert_eq!(selected.len(), 2);
    for row in selected {
        assert!(rows.contains(row));
        assert_eq!(row["meta"]["tool"], row["meta"]["branch"]);
    }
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
fn worktree_age_checks_the_directory_and_git_file_before_inspection() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, UNIX_EPOCH},
    };

    let h = Home::new();
    h.write("dev/main/readme", "first");
    let main = h.path("dev/main");
    h.git(&main, &["init", "-q", "-b", "main"]);
    h.git(&main, &["add", "readme"]);
    h.git(&main, &["commit", "-qm", "initial"]);
    let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    for branch in ["stale", "new-git", "new-dir"] {
        let path = h.path(&format!("outside/{branch}"));
        h.git(
            &main,
            &["worktree", "add", "-qb", branch, path.to_str().unwrap()],
        );
        h.git(&path, &["branch", "--set-upstream-to", "main"]);
        if branch != "new-dir" {
            fs::File::open(&path).unwrap().set_modified(old).unwrap();
        }
        if branch != "new-git" {
            fs::File::open(path.join(".git"))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
    }
    let wrapper = h.write(
        "bin/git",
        r#"#!/bin/sh
case "$PWD" in
    "$HOME/outside/new-"*) echo "$PWD" >> "$HOME/inspected" ;;
esac
PATH="$REAL_PATH" exec git "$@"
"#,
    );
    fs::set_permissions(wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let out = h
        .command()
        .env("REAL_PATH", std::env::var_os("PATH").unwrap())
        .env("PATH", h.path("bin"))
        .args([
            "scan",
            "-c",
            "worktrees",
            "--min-size",
            "0",
            "--older-than",
            "1d",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(!h.path("inspected").exists());
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["items"].as_array().unwrap().len(), 1);
    assert_eq!(r["items"][0]["meta"]["branch"], "stale");
    let smart = h.json(&["scan", "-c", "worktrees", "--min-size", "0", "--smart"]);
    assert_eq!(smart["items"], r["items"]);
    let all = h.json(&["scan", "-c", "worktrees", "--min-size", "0"]);
    assert_eq!(all["items"].as_array().unwrap().len(), 3);
}
#[test]
fn linked_checkouts_keep_independent_branch_upstream_and_lock_state() {
    let h = Home::new();
    h.write("dev/main/readme", "first");
    let main = h.path("dev/main");
    h.git(&main, &["init", "-q", "-b", "main"]);
    h.git(&main, &["add", "readme"]);
    h.git(&main, &["commit", "-qm", "initial"]);
    h.git(&main, &["worktree", "add", "-qb", "side", "../side"]);
    h.git(&main, &["worktree", "add", "-q", "--detach", "../detached"]);
    h.git(&main, &["worktree", "lock", "../detached"]);
    let side = h.path("dev/side");
    h.git(&side, &["branch", "--set-upstream-to", "main"]);
    h.git(&side, &["commit", "--allow-empty", "-qm", "ahead"]);
    h.write("dev/side/edit", "untracked");
    for mode in ["eco", "fast"] {
        let r = h.json(&["worktrees", "--min-size", "0", "--scan-mode", mode]);
        let items = r["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        let find = |name| {
            items
                .iter()
                .find(|it| it["meta"]["branch"] == name)
                .unwrap()
        };
        let locked = find("");
        assert_eq!(locked["warn"], "locked worktree");
        assert_eq!(locked["meta"]["locked"], "true");
        assert_eq!(locked["meta"]["merged"], "true");
        assert_eq!(locked["meta"]["dirty"], "false");
        let side = find("side");
        assert_eq!(side["meta"]["dirty"], "true");
        assert_eq!(side["meta"]["merged"], "false");
        assert_eq!(side["meta"]["unpushed"], "1");
        assert_eq!(side["recommended"], false);
        assert_eq!(side["warn"], "uncommitted changes");
    }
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
fn filtered_scans_skip_unusable_probes_and_keep_device_checks() {
    use std::os::unix::fs::PermissionsExt;
    let h = Home::new();
    h.write("dev/linked/.git", "gitdir: ../main/.git/worktrees/linked");
    h.write(
        "Library/Developer/CoreSimulator/Profiles/Runtimes/test.simruntime/file",
        "data",
    );
    h.write("Library/Developer/CoreSimulator/Devices/12345678-1234-1234-1234-123456789012/data/Library/Logs/log", "data");
    for name in ["git", "docker", "xcrun"] {
        let path = h.write(
            &format!("bin/{name}"),
            "#!/bin/sh\necho \"${0##*/}\" >> \"$HOME/probes\"\nexit 1\n",
        );
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let scan = |args: &[&str]| {
        let out = h
            .command()
            .env("PATH", h.path("bin"))
            .args(["scan", "--min-size", "0", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    for args in [
        &["-c", "containers", "--smart"][..],
        &["-c", "containers", "--older-than", "1d"],
        &["-c", "worktrees", "--risk", "safe"],
    ] {
        assert_eq!(scan(args)["totals"]["items"], 0);
    }
    let runtime = scan(&["-k", "ios-simulator-runtime"]);
    assert_eq!(runtime["items"][0]["kind"], "ios-simulator-runtime");
    assert!(!h.path("probes").exists());

    let logs = scan(&["-k", "ios-simulator-logs"]);
    assert_eq!(logs["items"][0]["cleanable"], false);
    scan(&["-c", "containers", "--older-than", "0"]);
    scan(&["-c", "worktrees", "--risk", "moderate"]);
    assert_eq!(
        fs::read_to_string(h.path("probes")).unwrap(),
        "xcrun\ndocker\ngit\n"
    );
}

#[test]
fn docker_context_must_remain_local_and_unchanged() {
    use std::os::unix::fs::PermissionsExt;
    let h = Home::new();
    let docker = h.write(
        "bin/docker",
        r#"#!/bin/sh
case "$*" in
    "context inspect --format "*)
        if [ -f "$HOME/queried" ] || [ -n "$REMOTE" ]; then
            echo '["local","ssh://example.invalid"]'
        else
            echo '["local","unix:///private/socket"]'
        fi ;;
    "--context local system df --format json")
        printf x >> "$HOME/queried"
        echo '{"Type":"Build Cache","Reclaimable":"1GB"}' ;;
    *) exit 1 ;;
esac
"#,
    );
    fs::set_permissions(docker, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |remote: &str| {
        let out = h
            .command()
            .env("PATH", h.path("bin"))
            .env("REMOTE", remote)
            .args([
                "clean",
                "--yes",
                "--dry-run",
                "-k",
                "docker-build-cache",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    assert_eq!(run("true")["results"], serde_json::json!([]));
    assert!(!h.path("queried").exists());
    let changed = run("");
    assert_eq!(changed["results"][0]["status"], "skipped");
    assert_eq!(changed["results"][0]["message"], "nonlocal Docker context");
    assert_eq!(fs::read(h.path("queried")).unwrap(), b"x");
}

#[test]
fn docker_probe_requires_a_kind_within_the_risk_limit() {
    use std::os::unix::fs::PermissionsExt;
    let h = Home::new();
    let docker = h.write(
        "bin/docker",
        "#!/bin/sh\nprintf x >> \"$HOME/calls\"\nexit 1\n",
    );
    fs::set_permissions(docker, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |args: &[&str]| {
        let out = h
            .command()
            .env("PATH", h.path("bin"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
    };
    run(&[
        "clean",
        "--yes",
        "--dry-run",
        "-k",
        "docker-stopped-containers",
    ]);
    run(&["scan", "--risk", "safe", "-k", "docker-unused-images"]);
    run(&["scan", "-k", "docker-unknown"]);
    assert!(!h.path("calls").exists());

    run(&[
        "scan",
        "--risk",
        "safe",
        "-k",
        "docker-unused-images,docker-build-cache",
    ]);
    run(&["scan", "--risk", "moderate", "-k", "docker-unused-images"]);
    run(&["scan", "--risk", "caution", "-k", "docker-unused-volumes"]);
    run(&["scan", "--risk", "safe", "-k", "system"]);
    assert_eq!(fs::read(h.path("calls")).unwrap(), b"xxxx");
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
    "context inspect --format "*) echo '["private-context","unix:///private/socket"]' ;;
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
fn risk_filtered_dependencies_are_not_project_sources() {
    let h = Home::new();
    h.project();
    h.write("dev/project/Cargo.toml", "[package]");
    h.write("dev/project/target/debug/app", "binary");
    for name in ["dev/project/package.json", "dev/project/Cargo.toml"] {
        fs::File::open(h.path(name))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000))
            .unwrap();
    }
    let scan = || {
        h.json(&[
            "scan",
            "-c",
            "artifacts",
            "--risk",
            "safe",
            "--older-than",
            "1d",
            "--min-size",
            "0",
        ])
    };
    // Recent node_modules files must stay excluded from the Rust source walk.
    let old = scan();
    assert_eq!(old["items"].as_array().unwrap().len(), 1);
    assert_eq!(old["items"][0]["kind"], "rust-target");
    h.write("dev/project/src/main.rs", "fn main() {}");
    assert!(scan()["items"].as_array().unwrap().is_empty());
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
    // A protected descendant must also block its parent in the cleanup
    // plan, without hiding a sibling whose name shares the same prefix.
    h.write(
        "settings.toml",
        "exclude=['~/dev/project']\nprotect=['~/dev/EXTRA-1/node_modules/pkg/data']",
    );
    let plan = h.json(&["artifacts", "--yes", "--force", "--dry-run"]);
    let rows = plan["results"].as_array().unwrap();
    assert_eq!(rows.len(), 14);
    assert!(rows.iter().all(|row| row["status"] == "dry-run"));
    let planned = |project: &str| {
        rows.iter().any(|row| {
            Path::new(row["item"]["path"].as_str().unwrap())
                .ends_with(format!("{project}/node_modules"))
        })
    };
    assert!(!planned("project") && !planned("extra-1") && planned("extra-10"));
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
fn history_preserves_newest_first_output_and_counts_all_valid_rows() {
    use std::os::unix::fs::PermissionsExt;
    let h = Home::new();
    let older = serde_json::json!({"name":"旧","freed":17,"extra":[true,null]});
    let recent =
        serde_json::json!({"name":"new","method":"trash","status":"done","size":9,"freed":99});
    let prev = h.write(
        ".local/state/lu-cleaner/history.previous.jsonl",
        &format!("{older}\r\ninvalid\n"),
    );
    let path = h.write(
        ".local/state/lu-cleaner/history.jsonl",
        &format!("\n{recent}\n{{"),
    );
    for file in [&path, &prev] {
        fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    for (limit, entries) in [("0", vec![&recent, &older]), ("1", vec![&recent])] {
        let expected =
            serde_json::json!({"entries": entries,"freed":17, "trashed":9,"total":2,"path":path});
        let out = h.run(&["history", "--limit", limit, "--json"]);
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("{expected:#}\n")
        );
    }
    let out = h.run(&["history", "--limit", "0"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert!(lines[0].ends_with("new"));
    assert!(lines[1].ends_with("旧"));
    assert_eq!(lines[2], "2 entries · 17 B freed · 9 B trashed");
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

#[test]
fn root_exclusions_match_components_and_preserve_config_order() {
    let h = Home::new();
    h.write("dev/app/private/nested/file", "");
    h.write("dev/app-sibling/file", "");
    h.write(
        "settings.toml",
        "roots=['~/dev/app', '~/dev/app/private', '~/dev/app-sibling']\n\
         worktree_roots=['~/dev/app/private', '~/dev/app-sibling']\n\
         exclude=['~/dev/app/private', '~/dev/app', '~/dev/app']",
    );
    let cfg = h.json(&["config", "show"]);
    let expected = serde_json::json!([h.path("dev/app-sibling")]);
    assert_eq!(cfg["roots"], expected);
    assert_eq!(cfg["worktree_roots"], expected);
    assert_eq!(
        cfg["exclude"],
        serde_json::json!([
            h.path("dev/app/private"),
            h.path("dev/app"),
            h.path("dev/app")
        ])
    );
    for root in ["dev/app", "dev/app/private/nested"] {
        let o = h.run(&["scan", "--root", root]);
        assert_eq!(o.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&o.stderr).contains("invalid or excluded root"));
    }
    assert!(h
        .run(&["scan", "--root", "dev/app-sibling", "-c", "artifacts"])
        .status
        .success());
}
