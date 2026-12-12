//! Optional stable-release updates. Only interactive macOS sessions can
//! offer an installation. No network request is made by development builds.
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
const ARCHIVE: &str = "lu-cleaner_macOS_universal.tar.gz";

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
#[cfg(target_os = "macos")]
pub mod apple {
    use super::*;
    use crate::{
        cli::{Cli, Cmd, VERSION},
        config,
        guard::no_links,
        model, state,
        system::run,
    };
    use serde_json::{json, Value};
    use std::{
        env, fs,
        io::{Read, Write},
        os::unix::fs::{MetadataExt, PermissionsExt},
        path::{Path, PathBuf},
        process::Command,
    };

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
                if metadata { "1.5" } else { "60" },
                "--max-filesize",
                &limit.to_string(),
                url,
            ]),
            if metadata { 2 } else { 61 },
        )?;
        ensure!(out.len() <= limit, "response too large");
        Ok(out)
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
                    Some("Cellar" | "Caskroom" | "Homebrew" | "nix" | "MacPorts" | "target")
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
    fn install(exe: &Path, original: &model::Stamp, tag: &str) -> Result<()> {
        let base = format!("https://github.com/ludwig-pro/lu-cleaner/releases/download/{tag}");
        let sums = download(&format!("{base}/checksums.txt"), 64 * 1024, false)?;
        let data = download(&format!("{base}/{ARCHIVE}"), 32 << 20, false)?;
        verify(&sums, &data)?;
        let dir = exe.parent().context("missing install directory")?;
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
        run(
            Command::new("/usr/bin/lipo").arg(staged.path()).args([
                "-verify_arch",
                "arm64",
                "x86_64",
            ]),
            5,
        )?;
        run(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict", "--all-architectures"])
                .arg(staged.path()),
            5,
        )?;
        ensure!(
            !crate::cancelled()
                && executable().as_deref() == Some(exe)
                && model::stamp(exe).as_ref() == Some(original),
            "installation changed during update"
        );
        let backup = dir.join(format!(
            ".lu-cleaner-backup-{}-{}",
            std::process::id(),
            crate::now()
        ));
        fs::hard_link(exe, &backup)?;
        let saved = backup.metadata()?;
        ensure!(
            saved.ino() == original.ino && saved.dev() == original.dev,
            "backup verification failed"
        );
        eprintln!("Previous version saved to {:?}", backup);
        staged.persist(exe)?;
        if fs::File::open(dir).and_then(|f| f.sync_all()).is_err() {
            eprintln!("Update installed, directory sync failed")
        }
        eprintln!("Installed {tag} for the next run.");
        Ok(())
    }
    pub fn check(c: &Cli, home: &Path) -> Result<()> {
        let Some(current) = version(VERSION) else {
            return Ok(());
        };
        if c.dry_run
            || c.yes
            || c.json
            || !crate::interactive()
            || !(c.picker() || matches!(c.cmd, Some(Cmd::Analyze { .. })))
            || unsafe { libc::geteuid() } == 0
            || ["CI", "LU_NO_UPDATE"]
                .iter()
                .any(|k| env::var_os(k).is_some_and(|s| !s.is_empty()))
        {
            return Ok(());
        }
        let Some(exe) = executable() else {
            return Ok(());
        };
        let stamp = model::stamp(&exe).context("unknown installation")?;
        let dir = config::state(home).join("update");
        state::private(&dir)?;
        let lock = state::open(&dir.join("rust.lock"), true)?;
        if lock.try_lock().is_err() {
            return Ok(());
        }
        let record = dir.join("rust-check.json");
        let now = chrono::Utc::now().timestamp();
        if record.try_exists()? {
            let old: Value = serde_json::from_reader(state::open(&record, false)?.take(1024))?;
            if now.saturating_sub(old["time"].as_i64().unwrap_or_default()) < 86400 {
                return Ok(());
            }
        }
        state::store(&record, &json!({"time":now}))?;
        let data = download(
            "https://api.github.com/repos/ludwig-pro/lu-cleaner/releases/latest",
            1 << 20,
            true,
        )?;
        let release: Value = serde_json::from_slice(&data)?;
        let tag = release["tag_name"]
            .as_str()
            .context("missing release tag")?;
        if release["draft"] != false
            || release["prerelease"] != false
            || !tag.starts_with('v')
            || version(tag) <= Some(current)
        {
            return Ok(());
        }
        for name in [ARCHIVE, "checksums.txt"] {
            let url =
                format!("https://github.com/ludwig-pro/lu-cleaner/releases/download/{tag}/{name}");
            let mut matching = release["assets"]
                .as_array()
                .context("no assets")?
                .iter()
                .filter(|a| a["name"] == name);
            ensure!(
                matching
                    .next()
                    .is_some_and(|x| x["browser_download_url"] == url)
                    && matching.next().is_none(),
                "unexpected release asset"
            );
        }
        eprint!(
            "Install official release {tag} over {:?} and keep a backup? [y/N] ",
            exe
        );
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            if let Err(e) = install(&exe, &stamp, tag) {
                eprintln!("Update failed: {e}")
            }
        }
        Ok(())
    }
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
}
