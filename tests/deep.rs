use serde_json::Value;
use std::{
    fs::{self, File, FileTimes},
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, SystemTime},
};
use tempfile::{tempdir, TempDir};

struct Home {
    _temp: TempDir,
    dir: PathBuf,
}

impl Home {
    fn new() -> Self {
        let temp = tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        fs::create_dir(dir.join("tmp")).unwrap();
        Self { _temp: temp, dir }
    }

    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        path
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_lu-cleaner"))
            .env_clear()
            .env("HOME", &self.dir)
            .env("PATH", self.dir.join("no-tools"))
            .env("TMPDIR", self.dir.join("tmp"))
            .env("LU_CLEANER_CONFIG", self.dir.join("settings.toml"))
            .env("LU_NO_UPDATE", "1")
            .env("LU_NO_CACHE", "1")
            .current_dir(&self.dir)
            .args(args)
            .args(["--min-size", "1KB"])
            .output()
            .unwrap()
    }

    fn scan(&self, args: &[&str]) -> Value {
        let args = [&["scan", "--json"][..], args].concat();
        let out = self.run(&args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

fn findings(report: &Value) -> &[Value] {
    report["deep"]["findings"]
        .as_array()
        .expect("deep findings")
}

fn path(row: &Value) -> &Path {
    Path::new(row["path"].as_str().expect("finding path"))
}

#[test]
fn deep_is_opt_in_and_does_not_inflate_cleanup_totals() {
    let h = Home::new();
    h.file("dev/client/package.json", b"{}");
    let artifact = h.file("dev/client/node_modules/pkg/data", &[1; 8192]);
    let archive = h.file("dev/media/raw.bin", &[2; 65536]);
    let plain = h.scan(&["--root", "dev"]);
    assert!(plain.get("deep").is_none());
    assert!(plain["totals"]["size"].as_u64().unwrap() > 0);

    let deep = h.scan(&["--root", "dev", "--deep"]);
    assert_eq!(plain["items"], deep["items"]);
    assert_eq!(plain["totals"], deep["totals"]);
    let large = findings(&deep)
        .iter()
        .find(|f| f["kind"] == "large-file" && path(f) == archive)
        .expect("large ordinary file");
    assert!(large["size"].as_u64().unwrap() >= 1024);
    assert!(!large["note"].as_str().unwrap().is_empty());
    assert!(findings(&deep)
        .iter()
        .any(|f| f["kind"] == "large-folder" && path(f) == h.dir.join("dev/media")));

    let rejected = h.run(&[
        "clean",
        "--deep",
        "--root",
        "dev",
        "--yes",
        "-c",
        "artifacts",
    ]);
    assert_eq!(rejected.status.code(), Some(2));
    assert!(archive.is_file() && artifact.is_file());
}

#[test]
fn overlapping_roots_are_visited_once() {
    let h = Home::new();
    h.file("dev/first.bin", &[3; 8192]);
    h.file("dev/nested/second.bin", &[3; 8192]);
    let single = h.scan(&["--deep", "--root", "dev"]);
    let multiple = h.scan(&[
        "--deep",
        "--root",
        "dev/nested",
        "--root",
        "dev",
        "--root",
        "dev/nested",
    ]);
    assert_eq!(single["deep"]["files"], 2);
    assert_eq!(multiple["deep"], single["deep"]);

    // Skipped descendants must not hide their parent from later siblings.
    // A name sharing only a text prefix is still an independent root.
    h.file("dev/other/third.bin", &[4; 8192]);
    h.file("dev-extra/child/fourth.bin", &[5; 8192]);
    let expected = h.scan(&["--deep", "--root", "dev", "--root", "dev-extra"]);
    let mixed = h.scan(&[
        "--deep",
        "--root",
        "dev-extra/child",
        "--root",
        "dev/other",
        "--root",
        "dev-extra",
        "--root",
        "dev/nested",
        "--root",
        "dev",
    ]);
    assert_eq!(mixed["deep"]["files"], 4);
    assert_eq!(mixed["deep"], expected["deep"]);
}

#[test]
fn summary_separates_shared_and_review_only_bytes() {
    let h = Home::new();
    // Both the Go cache and project artifacts contain this node_modules.
    h.file("go/pkg/mod/client/package.json", b"{}");
    h.file("go/pkg/mod/client/node_modules/pkg/data", &[1; 8192]);
    h.file(
        "Applications/Xcode-16.2.app/Contents/MacOS/Xcode",
        &[3; 16384],
    );
    let report = h.scan(&["--deep", "--root", "go", "--summary"]);
    let totals = &report["totals"];
    let artifacts = &totals["by_category"]["artifacts"];
    assert!(artifacts.as_u64().unwrap() > 0);
    assert_eq!(&totals["shared_by_category"]["langs"], artifacts);
    assert!(totals["review_by_category"]["xcode"].as_u64().unwrap() > 0);
    assert_eq!(totals["size"], totals["by_category"]["langs"]);

    let out = h.run(&["scan", "--deep", "--root", "go", "--summary"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let header = text.lines().find(|line| line.contains("CATEGORY")).unwrap();
    assert!(
        header.contains("SHARED") && header.contains("REVIEW ONLY"),
        "{text}"
    );
}

#[test]
fn duplicate_detection_compares_contents_and_ignores_aliases() {
    let h = Home::new();
    let mut bytes = vec![3; 65536];
    h.file("dev/first.bin", &bytes);
    let b = h.file("dev/second.bin", &bytes);
    // Keep the head, middle and tail samples identical.
    bytes[16383] = 4;
    let c = h.file("dev/different.bin", &bytes);
    fs::hard_link(&c, h.dir.join("dev/hard-link")).unwrap();
    symlink(&c, h.dir.join("dev/soft-link")).unwrap();
    symlink(".", h.dir.join("dev/cycle")).unwrap();

    let report = h.scan(&["--deep", "--root", "dev"]);
    let duplicates: Vec<_> = findings(&report)
        .iter()
        .filter(|f| f["kind"] == "duplicate")
        .map(path)
        .collect();
    assert_eq!(duplicates, [b], "{report}");
    assert!(findings(&report)
        .iter()
        .all(|f| !path(f).ends_with("soft-link")));
}

#[test]
fn wide_bundle_merges_hard_links_across_child_directories() {
    use std::os::unix::fs::MetadataExt;

    let h = Home::new();
    let bundle = h.dir.join("dev/Demo.app");
    let source = h.file("dev/Demo.app/first/asset", &[42; 8192]);
    for i in 1..513 {
        let dir = bundle.join(format!("资源-{i}\n"));
        fs::create_dir(&dir).unwrap();
        fs::hard_link(&source, dir.join("asset")).unwrap();
    }
    let report = h.scan(&["--deep", "--root", "dev"]);
    assert_eq!(report["deep"]["files"], 513);
    let rows = findings(&report);
    assert_eq!(rows.len(), 1);
    assert_eq!(path(&rows[0]), bundle);
    assert_eq!(rows[0]["size"], source.metadata().unwrap().blocks() * 512);
}

#[test]
fn deep_respects_roots_exclusions_and_credentials() {
    let h = Home::new();
    h.file(
        "settings.toml",
        b"exclude = ['~/dev/private']\nprotect = ['~/dev/keep-safe']\n",
    );
    let keep = h.file("dev/allowed/sample.bin", &[5; 8192]);
    h.file("dev/private/do-not-read.bin", &[5; 8192]);
    h.file("dev/keep-safe/secret.bin", &[5; 8192]);
    h.file("dev/allowed/.stub.icloud", &[5; 8192]);
    h.file("Library/CloudStorage/Cloud/copy.bin", &[5; 8192]);
    h.file("Library/Mobile Documents/cloud.bin", &[5; 8192]);
    h.file(".ssh/id_ed25519", &[5; 8192]);
    h.file("Downloads/unrelated.bin", &[6; 8192]);
    symlink(h.dir.join(".ssh"), h.dir.join("dev/linked-keys")).unwrap();

    let scoped = h.scan(&["--deep", "--root", "dev"]);
    assert_eq!(scoped["deep"]["files"], 1);
    assert!(findings(&scoped).iter().any(|f| path(f) == keep));
    for row in findings(&scoped) {
        assert!(path(row).starts_with(h.dir.join("dev")), "{row}");
        assert!(!path(row).starts_with(h.dir.join("dev/private")), "{row}");
        assert!(
            !path(row).starts_with(h.dir.join("dev/linked-keys")),
            "{row}"
        );
        assert_ne!(row["kind"], "duplicate");
    }
    let all = h.scan(&["--deep", "--root", "."]);
    assert_eq!(all["deep"]["files"], 2);
    for row in findings(&all) {
        assert_ne!(row["kind"], "duplicate");
        assert!(
            path(row).starts_with(h.dir.join("dev/allowed"))
                || path(row).starts_with(h.dir.join("Downloads")),
            "{row}"
        );
    }

    for root in ["dev/keep-safe", "Library/CloudStorage/Cloud", ".ssh"] {
        let blocked = h.run(&["scan", "--deep", "--root", root]);
        assert!(!blocked.status.success(), "{root}");
    }
}

#[test]
fn deep_identifies_local_models_virtual_machines_and_xcode() {
    let h = Home::new();
    h.file(
        ".cache/huggingface/hub/models--test--model/blobs/weights",
        &[1; 16384],
    );
    h.file("Parallels/Test.pvm/disk.hdd", &[2; 16384]);
    h.file(
        "Applications/Xcode-16.2.app/Contents/MacOS/Xcode",
        &[3; 16384],
    );
    let report = h.scan(&["--deep", "--root", "."]);
    for (kind, location) in [
        ("ai-model", ".cache/huggingface/hub"),
        ("virtual-machine", "Parallels/Test.pvm"),
        ("xcode-app", "Applications/Xcode-16.2.app"),
    ] {
        assert!(
            findings(&report)
                .iter()
                .any(|f| f["kind"] == kind && path(f).starts_with(h.dir.join(location))),
            "{kind}: {report}"
        );
    }
}

#[test]
fn inactive_project_requires_old_source_files() {
    let h = Home::new();
    let old = SystemTime::now() - Duration::from_secs(120 * 86400);
    for name in ["dev/archived", "dev/active"] {
        let manifest = h.file(&format!("{name}/package.json"), b"{}");
        let source = h.file(&format!("{name}/index.js"), &[7; 8192]);
        for path in [manifest, source, h.dir.join(name)] {
            File::open(path)
                .unwrap()
                .set_times(FileTimes::new().set_modified(old))
                .unwrap();
        }
    }
    h.file("dev/active/index.js", &[8; 8192]);
    let report = h.scan(&["--deep", "--root", "dev"]);
    let inactive: Vec<_> = findings(&report)
        .iter()
        .filter(|f| f["kind"] == "inactive-project")
        .map(path)
        .collect();
    assert_eq!(inactive, [h.dir.join("dev/archived")]);
}

#[test]
fn snapshots_are_anonymous_immutable_and_report_signed_changes() {
    let h = Home::new();
    h.file("dev/private-project/package.json", b"{}");
    let data = h.file("dev/private-project/node_modules/pkg/data", &[3; 32768]);
    let saved = h.scan(&["--root", "dev", "--deep", "--save", "baseline.json"]);
    let baseline = saved["totals"]["size"].as_i64().unwrap();
    assert!(baseline > 0);
    let snapshot = h.dir.join("baseline.json");
    let original = fs::read_to_string(&snapshot).unwrap();
    assert!(!original.contains(h.dir.to_str().unwrap()));
    assert!(!original.contains("private-project"));
    assert_eq!(snapshot.metadata().unwrap().permissions().mode() & 0o077, 0);

    for n in [65536, 4096] {
        fs::write(&data, vec![5; n]).unwrap();
        let next = h.scan(&["--root", "dev", "--deep", "--compare", "baseline.json"]);
        let delta = next["totals"]["size"].as_i64().unwrap() - baseline;
        assert_eq!(delta.signum(), if n == 65536 { 1 } else { -1 });
        assert_eq!(next["comparison"]["delta"], delta);
        let categories = next["comparison"]["categories"].as_array().unwrap();
        let artifacts = categories
            .iter()
            .find(|row| row["category"] == "artifacts")
            .unwrap();
        assert_eq!(artifacts["delta"], delta);
    }
    assert!(!h
        .run(&["scan", "--deep", "--root", "dev", "--save", "baseline.json"])
        .status
        .success());
    assert_eq!(fs::read_to_string(snapshot).unwrap(), original);
}

#[test]
fn snapshots_reject_different_roots_and_dangling_links() {
    let h = Home::new();
    h.file("dev/data", &[9; 8192]);
    h.scan(&["--root", "dev", "--deep", "--save", "snapshot.json"]);
    let mismatch = h.run(&[
        "scan",
        "--root",
        "tmp",
        "--deep",
        "--compare",
        "snapshot.json",
    ]);
    assert!(!mismatch.status.success());
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("scope"));

    let absent = h.dir.join("never-created");
    symlink(&absent, h.dir.join("alias.json")).unwrap();
    assert!(!h
        .run(&["scan", "--deep", "--root", "dev", "--save", "alias.json"])
        .status
        .success());
    assert!(!absent.exists());
}

#[test]
fn shared_package_links_are_only_charged_once_to_the_parent() {
    use std::os::unix::fs::MetadataExt;
    let h = Home::new();
    let data = h.file("dev/client/first/shared.bin", &[3; 8192]);
    for name in ["dev/client/first/second.bin", "dev/client/second/third.bin"] {
        let path = h.dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::hard_link(&data, path).unwrap();
    }
    let source = h.file("dev/client/package.json", b"{}");
    let old = SystemTime::now() - Duration::from_secs(120 * 86400);
    for f in [&source, &data] {
        File::open(f).unwrap().set_modified(old).unwrap();
    }
    let report = h.scan(&["--deep", "--root", "dev"]);
    let project = findings(&report)
        .iter()
        .find(|f| f["kind"] == "inactive-project")
        .unwrap();
    let expected = (source.metadata().unwrap().blocks() + data.metadata().unwrap().blocks()) * 512;
    assert_eq!(project["size"], expected);
    assert!(!findings(&report).iter().any(|f| f["kind"] == "duplicate"));
}

#[test]
fn bounded_text_preserves_file_totals_and_path_ties_across_subtrees() {
    let h = Home::new();
    for dir in ["z", "a", "m"] {
        for name in ["last", "first"] {
            h.file(&format!("dev/{dir}/{name}"), b"small");
        }
    }
    h.file("dev/z/bigger", &[4; 65536]);
    let text = |flags: &[&str]| {
        let args = [&["scan", "--deep", "--root", "dev"][..], flags].concat();
        let output = h.run(&args);
        assert!(output.status.success());
        let stdout = String::from_utf8(output.stdout).unwrap();
        stdout.split_once("Deep scan").unwrap().1.to_owned()
    };
    let full = text(&["--all"]);
    assert_eq!(full, text(&["--top", "0"]));
    let limited = text(&["--top", "2"]);
    let summary = text(&["--summary"]);
    let total = full
        .lines()
        .find(|line| line.starts_with("large-file "))
        .unwrap();
    assert!(total.ends_with("7 findings"));
    assert!(limited.contains(total));
    assert!(summary.contains(total));
    assert!(!summary.contains("dev/"));
    assert!(limited.contains("… 5 more (--all)"));
    assert!(limited.find("dev/z/bigger").unwrap() < limited.find("dev/a/first").unwrap());
    assert!(!limited.contains("dev/a/last"));
    let json = h.scan(&["--deep", "--root", "dev", "--summary", "--top", "2"]);
    assert_eq!(
        findings(&json)
            .iter()
            .filter(|row| row["kind"] == "large-file")
            .count(),
        7
    );
}

#[test]
fn text_snapshots_count_every_file_even_when_no_rows_are_shown() {
    let h = Home::new();
    for i in 0..8 {
        h.file(&format!("dev/{}/part-{i}", i % 2), &[i; 8192]);
    }
    let save = |name: &str, flags: &[&str]| {
        let args = ["scan", "--deep", "--root", "dev", "--save", name];
        let out = h.run(&[args.as_slice(), flags].concat());
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let snapshot: Value = serde_json::from_slice(&fs::read(h.dir.join(name)).unwrap()).unwrap();
        snapshot["deep"].clone()
    };

    let full = save("all.json", &["--all"]);
    let summary = save("summary.json", &["--summary", "--compare", "all.json"]);
    assert!(full["large-file"].as_u64().unwrap() > 0);
    assert_eq!(summary, full);
    assert_eq!(save("one.json", &["--top", "1"]), full);

    h.file("dev/0/added", &[9; 16384]);
    let changed = save("changed.json", &["--top", "1", "--compare", "summary.json"]);
    assert!(changed["large-file"].as_u64().unwrap() > full["large-file"].as_u64().unwrap());
    let check = ["--summary", "--compare", "changed.json"];
    let report = h.scan(&[&["--deep", "--root", "dev"][..], &check].concat());
    assert_eq!(
        findings(&report)
            .iter()
            .filter(|f| f["kind"] == "large-file")
            .count(),
        9
    );
    let rows = report["comparison"]["deep"].as_array().unwrap();
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|row| row["delta"] == 0));
}
