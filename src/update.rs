//! Automatic checks run in a short-lived child, never in the scan worker pool.
//! Only official builds may replace themselves. Cargo and local builds opt out
//! at compile time. Homebrew exclusively owns its Cellar.
use crate::{
    cli::{Cli, UpdateArgs, VERSION},
    config,
    guard::no_links,
    model, state,
    system::run,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};

const ARCHIVE: &str = "lu-cleaner_macOS_universal.tar.gz";
const REPO: &str = "https://api.github.com/repos/ludwig-pro/lu-cleaner";
const TAP: &str = "ludwig-pro/tap";
const DAY: i64 = 86_400;
fn version(s: &str) -> Option<[u32; 3]> {
    let v = s.strip_prefix('v').unwrap_or(s);
    let mut parts = v.split('.');
    let mut nums = [0; 3];
    for n in &mut nums {
        let p = parts.next()?;
        *n = p.parse().ok()?;
        if n.to_string() != p {
            return None;
        }
    }
    parts.next().is_none().then_some(nums)
}
fn verify(sums: &[u8], data: &[u8]) -> Result<()> {
    let mut matches = std::str::from_utf8(sums)?
        .lines()
        .filter_map(|line| line.strip_suffix(&format!("  {ARCHIVE}")));
    let checksum = matches.next().context("missing archive checksum")?;
    ensure!(
        matches.next().is_none()
            && checksum.eq_ignore_ascii_case(&format!("{:x}", Sha256::digest(data))),
        "invalid release checksum"
    );
    Ok(())
}
fn download(url: &str, limit: usize, metadata: bool) -> Result<Vec<u8>> {
    let out = run(
        Command::new("/usr/bin/curl").args([
            "-q",
            "--fail",
            "--silent",
            "--location",
            "--max-redirs",
            "3",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-time",
            if metadata { "8" } else { "60" },
            "--max-filesize",
            &limit.to_string(),
            url,
        ]),
        if metadata { 9 } else { 61 },
    )?;
    ensure!(out.len() <= limit, "response too large");
    Ok(out)
}

fn read_json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_reader(
        state::open(path, false)?.take(8192),
    )?)
}

fn mode(dir: &Path) -> Result<String> {
    let path = dir.join("mode.json");
    if !path.try_exists()? {
        return Ok("auto".into());
    }
    let record = read_json(&path)?;
    let value = record["mode"].as_str().context("missing update mode")?;
    ensure!(
        matches!(value, "auto" | "off" | "prompt"),
        "invalid update mode"
    );
    Ok(value.into())
}

fn set_mode(dir: &Path, value: &str) -> Result<()> {
    state::store(&dir.join("mode.json"), &json!({"mode": value}))
}

fn enabled() -> bool {
    (unsafe { libc::geteuid() != 0 })
        && !["LU_NO_UPDATE", "CI"]
            .iter()
            .any(|k| env::var_os(k).is_some_and(|s| !s.is_empty()))
}

fn due(dir: &Path) -> Result<bool> {
    let path = dir.join("rust-check.json");
    if !path.try_exists()? {
        return Ok(true);
    }
    let old = read_json(&path)?["time"].as_i64().unwrap_or_default();
    let age = chrono::Utc::now().timestamp().saturating_sub(old);
    Ok(!(0..DAY).contains(&age))
}

#[derive(Debug)]
enum Install {
    Direct(PathBuf),
    Brew(PathBuf),
    Source,
    Other,
}
impl Install {
    fn current() -> Result<Self> {
        if option_env!("LU_VERSION").is_none() {
            return Ok(Self::Source);
        }
        let exe = env::current_exe()?.canonicalize()?;
        // Never use PATH to choose a package manager in a background process.
        for (cellar, prefix) in [
            ("/opt/homebrew/Cellar", "/opt/homebrew"),
            ("/usr/local/Cellar", "/usr/local"),
        ] {
            let Ok(tail) = exe.strip_prefix(Path::new(cellar).join("lu-cleaner")) else {
                continue;
            };
            if tail.components().count() == 3 && tail.ends_with("bin/lu-cleaner") {
                let keg = exe.parent().unwrap().parent().unwrap();
                let receipt: Value =
                    serde_json::from_reader(fs::File::open(keg.join("INSTALL_RECEIPT.json"))?)?;
                if receipt["source"]["tap"] == TAP {
                    return Ok(Self::Brew(PathBuf::from(prefix)));
                }
            }
            return Ok(Self::Other);
        }
        Ok(executable().map(Self::Direct).unwrap_or(Self::Other))
    }
    fn name(&self) -> &'static str {
        match self {
            Self::Direct(_) => "direct",
            Self::Brew(_) => "homebrew",
            Self::Source => "cargo/source",
            Self::Other => "unmanaged or protected",
        }
    }
}
fn executable() -> Option<PathBuf> {
    let arg = PathBuf::from(env::args_os().next()?);
    let invoked = if arg.components().count() == 1 {
        env::split_paths(&env::var_os("PATH")?)
            .map(|p| p.join(&arg))
            .find(|x| x.is_file())?
    } else {
        env::current_dir().ok()?.join(arg)
    };
    let exe = env::current_exe().ok()?.canonicalize().ok()?;
    if !no_links(&invoked)
        || invoked.canonicalize().ok()? != exe
        || !exe.ends_with("lu-cleaner")
        || exe.components().any(|x| {
            matches!(
                x.as_os_str().to_str(),
                Some(".cargo" | "Cellar" | "Caskroom" | "Homebrew" | "nix" | "MacPorts" | "target")
            )
        })
    {
        return None;
    }
    let uid = unsafe { libc::geteuid() };
    for p in [&exe, exe.parent()?] {
        let m = p.symlink_metadata().ok()?;
        if m.uid() != uid || m.mode() & 0o022 != 0 {
            return None;
        }
    }
    let m = exe.metadata().ok()?;
    (m.is_file() && m.nlink() == 1 && m.mode() & 0o6000 == 0).then_some(exe)
}

fn api(path: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&download(
        &format!("{REPO}/{path}"),
        4 << 20,
        true,
    )?)?)
}

fn latest() -> Result<Option<String>> {
    let release = api("releases/latest")?;
    let tag = release["tag_name"]
        .as_str()
        .context("missing release tag")?;
    let current = version(VERSION).context("not a stable version")?;
    if release["draft"] != false
        || release["prerelease"] != false
        || !tag.starts_with('v')
        || version(tag) <= Some(current)
    {
        return Ok(None);
    }
    for name in [ARCHIVE, "checksums.txt"] {
        let url =
            format!("https://github.com/ludwig-pro/lu-cleaner/releases/download/{tag}/{name}");
        let mut assets = release["assets"]
            .as_array()
            .context("missing assets")?
            .iter()
            .filter(|a| a["name"] == name);
        ensure!(
            assets
                .next()
                .is_some_and(|a| a["browser_download_url"] == url)
                && assets.next().is_none(),
            "unexpected release assets"
        );
    }
    Ok(Some(tag.into()))
}

// The Contents API attributes the formula to Actions and signs the commit
// as GitHub (web-flow). Both identities and the signature must match.
fn signed_digest(commits: &Value, tag: &str) -> Result<String> {
    let entry = &commits[0];
    let commit = &entry["commit"];
    ensure!(
        entry["author"]["login"] == "github-actions[bot]"
            && entry["author"]["id"] == 41898282
            && entry["committer"]["login"] == "web-flow"
            && entry["committer"]["id"] == 19864447
            && commit["verification"]["verified"] == true,
        "unverified release commit"
    );
    let prefix = format!("brew: lu-cleaner {tag} sha256 ");
    let digest = commit["message"]
        .as_str()
        .and_then(|s| s.strip_prefix(&prefix))
        .context("release not yet published to the official tap")?;
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid signed digest"
    );
    Ok(digest.into())
}

fn validate_binary(path: &Path) -> Result<()> {
    run(
        Command::new("/usr/bin/lipo")
            .arg(path)
            .args(["-verify_arch", "arm64", "x86_64"]),
        5,
    )?;
    run(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--all-architectures"])
            .arg(path),
        5,
    )?;
    Ok(())
}

fn file_hash(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn replace(
    state_dir: &Path,
    exe: &Path,
    original: &model::Stamp,
    staged: tempfile::NamedTempFile,
) -> Result<()> {
    ensure!(
        !crate::cancelled()
            && executable().as_deref() == Some(exe)
            && model::stamp(exe).as_ref() == Some(original),
        "installation changed during update"
    );
    let parent = exe.parent().context("missing executable directory")?;
    let backup = parent.join(format!(
        ".lu-cleaner-backup-{}-{}",
        std::process::id(),
        crate::now()
    ));
    fs::hard_link(exe, &backup)?;
    let result: Result<()> = (|| {
        let saved = backup.metadata()?;
        ensure!(
            saved.ino() == original.ino && saved.dev() == original.dev,
            "backup verification failed"
        );
        state::store(
            &state_dir.join("rollback.json"),
            &json!({
                "path": exe, "backup": backup, "saved": file_hash(&backup)?,
                "installed": file_hash(staged.path())?,
            }),
        )?;
        staged.persist(exe)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&backup);
    }
    result?;
    fs::File::open(parent)?.sync_all()?;
    eprintln!("Previous version saved to {backup:?}");
    Ok(())
}

fn install(state_dir: &Path, exe: &Path, tag: &str, digest: &str) -> Result<()> {
    let original = model::stamp(exe).context("missing executable")?;
    let base = format!("https://github.com/ludwig-pro/lu-cleaner/releases/download/{tag}");
    let sums = download(&format!("{base}/checksums.txt"), 64 * 1024, false)?;
    let data = download(&format!("{base}/{ARCHIVE}"), 32 << 20, false)?;
    verify(&sums, &data)?;
    ensure!(
        digest == format!("{:x}", Sha256::digest(&data)),
        "archive differs from signed tap commit"
    );
    let dir = exe.parent().context("missing executable directory")?;
    let mut archive = tempfile::NamedTempFile::new_in(dir)?;
    archive.write_all(&data)?;
    let binary = run(
        Command::new("/usr/bin/tar")
            .arg("-xOzf")
            .arg(archive.path())
            .arg("lu-cleaner"),
        15,
    )?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged.write_all(&binary)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    staged.as_file().sync_all()?;
    validate_binary(staged.path())?;
    replace(state_dir, exe, &original, staged)
}

fn rollback(dir: &Path, exe: &Path) -> Result<()> {
    let original = model::stamp(exe).context("missing executable")?;
    let record = read_json(&dir.join("rollback.json")).context("no saved update to restore")?;
    let backup = Path::new(record["backup"].as_str().context("missing backup")?);
    ensure!(
        record["path"] == json!(exe)
            && backup.parent() == exe.parent()
            && no_links(backup)
            && backup
                .file_name()
                .is_some_and(|s| s.to_string_lossy().starts_with(".lu-cleaner-backup-"))
            && record["installed"] == file_hash(exe)?,
        "backup does not belong to this installation"
    );
    let mut staged = tempfile::NamedTempFile::new_in(exe.parent().unwrap())?;
    std::io::copy(&mut fs::File::open(backup)?, &mut staged)?;
    ensure!(
        record["saved"] == file_hash(staged.path())?,
        "backup checksum mismatch"
    );
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    staged.as_file().sync_all()?;
    validate_binary(staged.path())?;
    set_mode(dir, "prompt")?;
    replace(dir, exe, &original, staged)?;
    println!(
        "Backup restored. Automatic installation paused. Run lu-cleaner update --auto to resume."
    );
    Ok(())
}

fn brew_upgrade(prefix: &Path) -> Result<()> {
    ensure!(
        !prefix.join("var/homebrew/pinned/lu-cleaner").is_symlink(),
        "Homebrew formula is pinned"
    );
    let status = Command::new(prefix.join("bin/brew"))
        .args(["upgrade", "--formula", "ludwig-pro/tap/lu-cleaner"])
        .env("HOMEBREW_NO_INSTALL_CLEANUP", "1")
        .env("HOMEBREW_NO_AUTOREMOVE", "1")
        .env("HOMEBREW_NO_INSTALLED_DEPENDENTS_CHECK", "1")
        .status()?;
    ensure!(status.success(), "Homebrew upgrade failed");
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Check,
    Manual,
    Auto,
    Prompt,
    Rollback,
}

fn apply(dir: &Path, action: Action, install_type: Install, json_output: bool) -> Result<()> {
    state::private(dir)?;
    let lock = state::open(&dir.join("rust.lock"), true)?;
    lock.try_lock().context("another update is in progress")?;
    if matches!(action, Action::Auto | Action::Prompt) {
        let expected = if action == Action::Auto {
            "auto"
        } else {
            "prompt"
        };
        if !enabled() || mode(dir)? != expected || !due(dir)? {
            return Ok(());
        }
        state::store(
            &dir.join("rust-check.json"),
            &json!({"time":chrono::Utc::now().timestamp()}),
        )?;
    }
    if action == Action::Rollback {
        let Install::Direct(exe) = install_type else {
            bail!("rollback requires a direct installation");
        };
        return rollback(dir, &exe);
    }
    if action != Action::Check {
        match install_type {
            Install::Source => bail!("source build: reinstall with cargo install --locked --git https://github.com/ludwig-pro/lu-cleaner.git lu-cleaner"),
            Install::Other => bail!("this installation cannot update itself safely"),
            _ => {}
        }
    }
    let next = latest()?;
    if json_output {
        return crate::output(&json!({"current":VERSION, "update":next}));
    }
    let Some(tag) = next else {
        if matches!(action, Action::Check | Action::Manual) {
            println!("lu-cleaner {VERSION} is up to date.");
        }
        return Ok(());
    };
    if action == Action::Check {
        println!("lu-cleaner {tag} available (installed {VERSION})");
        return Ok(());
    }
    let digest = signed_digest(
        &api("commits?sha=main&path=Formula%2Flu-cleaner.rb&per_page=1")?,
        &tag,
    )?;
    if action == Action::Prompt {
        eprint!("Install lu-cleaner {tag} ({})? [y/N] ", install_type.name());
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            return Ok(());
        }
    }
    match install_type {
        Install::Direct(exe) => {
            install(dir, &exe, &tag, &digest)?;
            eprintln!("Installed {tag} for the next run.");
        }
        Install::Brew(prefix) => brew_upgrade(&prefix)?,
        _ => unreachable!(),
    }
    Ok(())
}

pub fn manage(c: &Cli, args: &UpdateArgs, home: &Path) -> Result<()> {
    ensure!(
        !c.yes && !c.dry_run && (!c.json || args.check || args.status),
        "update does not accept cleanup flags; use update --check or update --status for JSON"
    );
    let dir = config::state(home).join("update");
    let set = if args.auto {
        Some("auto")
    } else if args.off {
        Some("off")
    } else if args.prompt {
        Some("prompt")
    } else {
        None
    };
    if let Some(value) = set {
        state::private(&dir)?;
        let lock = state::open(&dir.join("rust.lock"), true)?;
        lock.try_lock().context("another update is in progress")?;
        set_mode(&dir, value)?;
        println!("Update mode: {value}");
        return Ok(());
    }
    let kind = Install::current()?;
    if args.status {
        let mode = mode(&dir)?;
        let eligible = cfg!(target_os = "macos")
            && version(VERSION).is_some()
            && matches!(kind, Install::Direct(_) | Install::Brew(_));
        if c.json {
            return crate::output(
                &json!({"version":VERSION,"mode":mode,"installation":kind.name(),"eligible":eligible}),
            );
        }
        println!(
            "Update mode: {mode} · {} · eligible: {eligible}",
            kind.name()
        );
        return Ok(());
    }
    ensure!(cfg!(target_os = "macos"), "release updates require macOS");
    ensure!(
        args.check || unsafe { libc::geteuid() } != 0,
        "do not run updates as root"
    );
    let action = if args.background {
        Action::Auto
    } else if args.check {
        Action::Check
    } else if args.rollback {
        Action::Rollback
    } else {
        Action::Manual
    };
    apply(&dir, action, kind, c.json)
}

#[cfg(target_os = "macos")]
pub fn schedule(c: &Cli, home: &Path) -> Result<()> {
    use crate::cli::Cmd;
    use std::{os::unix::process::CommandExt, process::Stdio};
    if option_env!("LU_VERSION").is_none()
        || version(VERSION).is_none()
        || !enabled()
        || c.dry_run
        || c.yes
        || c.json
        || !crate::interactive()
        || !(c.picker() || matches!(c.cmd, Some(Cmd::Analyze { .. })))
    {
        return Ok(());
    }
    let dir = config::state(home).join("update");
    let policy = mode(&dir)?;
    if policy == "off" || !due(&dir)? {
        return Ok(());
    }
    let kind = Install::current()?;
    if !matches!(kind, Install::Direct(_) | Install::Brew(_)) {
        return Ok(());
    }
    if policy == "prompt" {
        return apply(&dir, Action::Prompt, kind, false);
    }
    // A detached check survives a short interactive session without blocking
    // startup or drawing over the terminal. The child rechecks policy under lock.
    let mut child = Command::new(env::current_exe()?)
        .args(["update", "--background"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_tags_only() {
        assert!(version("v1.10.0") > version("1.2.0"));
        for s in ["1.0", "v1.0.0-beta", "01.2.3", "v1.2.3/other", "1.2.3.4"] {
            assert!(version(s).is_none())
        }
    }
    #[test]
    fn unique_verified_archive() {
        let line = format!("{:x}  {ARCHIVE}\n", Sha256::digest(b"release"));
        assert!(verify(line.as_bytes(), b"release").is_ok());
        assert!(verify(line.as_bytes(), b"changed").is_err());
        assert!(verify(line.repeat(2).as_bytes(), b"release").is_err());
    }

    #[test]
    fn release_digest_requires_the_signed_bot_commit_for_this_version() {
        let hash = "a".repeat(64);
        let mut commits = json!([{
            "author": {"login": "github-actions[bot]", "id": 41898282},
            "committer": {"login": "web-flow", "id": 19864447},
            "commit": {
                "message": format!("brew: lu-cleaner v0.6.1 sha256 {hash}"),
                "verification": {"verified": true}
            }
        }]);
        assert_eq!(signed_digest(&commits, "v0.6.1").unwrap(), hash);
        assert!(signed_digest(&commits, "v0.6.2").is_err());
        commits[0]["commit"]["verification"]["verified"] = json!(false);
        assert!(signed_digest(&commits, "v0.6.1").is_err());
        commits[0]["commit"]["verification"]["verified"] = json!(true);
        for field in ["author", "committer"] {
            let mut forged = commits.clone();
            forged[0][field]["login"] = json!("somebody");
            assert!(signed_digest(&forged, "v0.6.1").is_err());
            forged[0][field] = commits[0][field].clone();
            forged[0][field]["id"] = json!(1);
            assert!(signed_digest(&forged, "v0.6.1").is_err());
        }
    }

    #[test]
    fn automatic_checks_honor_the_daily_interval_and_refuse_corrupt_policy() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().canonicalize().unwrap().join("update");
        assert!(due(&dir).unwrap());
        assert_eq!(mode(&dir).unwrap(), "auto");
        let timestamp = chrono::Utc::now().timestamp();
        let path = dir.join("rust-check.json");
        state::store(&path, &json!({"time":timestamp})).unwrap();
        assert!(!due(&dir).unwrap());
        state::store(&path, &json!({"time":timestamp-DAY})).unwrap();
        assert!(due(&dir).unwrap());
        state::store(&dir.join("mode.json"), &json!({"mode": "bad"})).unwrap();
        assert!(mode(&dir).is_err());
    }
}
