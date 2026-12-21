use crate::{
    cli::{Cli, Risk},
    config::Settings,
    guard::{checkout, no_links, Guard},
    model::{human, stamp, Item, Stamp},
    system::{disk, run, Processes},
    walk,
};
use anyhow::{bail, ensure, Context, Result};
use rayon::prelude::*;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    ffi::CString,
    fs,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

struct ReadOnlyDir {
    path: PathBuf,
    original: fs::Metadata,
}

impl ReadOnlyDir {
    // Chmod the verified directory by descriptor. Never change a file (which
    // might be hard-linked outside the cache), a symlink, or a replacement.
    fn set_writable(&self, writable: bool) -> Result<()> {
        ensure!(no_links(&self.path), "target changed");
        #[cfg(target_os = "macos")]
        let flags = libc::O_NOFOLLOW_ANY;
        #[cfg(not(target_os = "macos"))]
        let flags = libc::O_NOFOLLOW;
        let dir = fs::File::options()
            .read(true)
            .custom_flags(flags | libc::O_DIRECTORY)
            .open(&self.path)?;
        let m = dir.metadata()?;
        let old = &self.original;
        ensure!(
            m.dev() == old.dev()
                && m.ino() == old.ino()
                && m.uid() == unsafe { libc::geteuid() }
                && !walk::dataless(&m)
                && m.mode()
                    == if writable {
                        old.mode()
                    } else {
                        old.mode() | 0o200
                    },
            "target changed"
        );
        let mut permissions = old.permissions();
        if writable {
            ensure!(
                m.ctime() == old.ctime() && m.ctime_nsec() == old.ctime_nsec(),
                "target changed"
            );
            permissions.set_mode(old.mode() | 0o200);
        }
        dir.set_permissions(permissions)?;
        Ok(())
    }
}

fn remove_directory(root: &Path, expected: &Stamp, readonly: &[ReadOnlyDir]) -> Result<()> {
    let mut changed = Vec::new();
    let result = (|| {
        // Prepare descendants first so an intentional root ctime change
        // happens immediately before removal.
        for dir in readonly.iter().rev().filter(|d| d.path.starts_with(root)) {
            ensure!(!crate::cancelled(), "interrupted");
            dir.set_writable(true)?;
            changed.push(dir);
        }
        if let Some(last) = changed.last() {
            let current = stamp(root).context("target changed")?;
            ensure!(
                no_links(root)
                    && current.dev == expected.dev
                    && current.ino == expected.ino
                    && (last.path == root || current.ctime == expected.ctime),
                "target changed"
            );
        }
        fs::remove_dir_all(root)?;
        Ok(())
    })();
    if result.is_err() {
        for dir in changed.into_iter().rev() {
            let _ = dir.set_writable(false);
        }
    }
    result
}

#[test]
fn replaced_cache_directory_aborts_and_restores_earlier_permissions() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let cache = home.join("dotslash");
    for path in [cache.join("a"), cache.join("b")] {
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("tool"), b"binary").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o555)).unwrap();
    }
    let mut readonly = Vec::new();
    verify_tree(&cache, false, Some(&mut readonly)).unwrap();
    assert_eq!(readonly.len(), 2);
    let outside = home.join("outside");
    let expected = stamp(&cache).unwrap();
    fs::set_permissions(&readonly[0].path, fs::Permissions::from_mode(0o700)).unwrap();
    fs::rename(&readonly[0].path, &outside).unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o555)).unwrap();
    std::os::unix::fs::symlink(&outside, &readonly[0].path).unwrap();
    assert!(remove_directory(&cache, &expected, &readonly).is_err());
    for path in [&readonly[1].path, &outside] {
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o555);
        assert!(path.join("tool").exists());
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

fn verify_tree(root: &Path, worktree: bool, readonly: Option<&mut Vec<ReadOnlyDir>>) -> Result<()> {
    let first = root.symlink_metadata()?;
    if !first.is_dir() {
        return Ok(());
    }
    verify_dirs(root, root, first.dev(), worktree, readonly, true)
}

fn verify_dirs(
    root: &Path,
    start: &Path,
    dev: u64,
    worktree: bool,
    mut readonly: Option<&mut Vec<ReadOnlyDir>>,
    split: bool,
) -> Result<()> {
    let mut stack = vec![start.to_owned()];
    while let Some(dir) = stack.pop() {
        ensure!(!crate::cancelled(), "interrupted");
        ensure!(no_links(&dir), "changed directory or cloud placeholder");
        ensure!(
            dir == root && worktree || !checkout(&dir),
            "contains a nested repository"
        );
        let mut children = fs::read_dir(&dir)?.peekable();
        if let Some(dirs) = readonly
            .as_deref_mut()
            .filter(|_| children.peek().is_some())
        {
            let m = dir.symlink_metadata()?;
            ensure!(m.is_dir() && m.dev() == dev, "directory changed");
            ensure!(
                m.uid() == unsafe { libc::geteuid() },
                "cache directory owned by another user"
            );
            if m.mode() & 0o200 == 0 {
                dirs.push(ReadOnlyDir {
                    path: dir.clone(),
                    original: m,
                });
            } else {
                ensure!(writable_dir(&dir)?, "cache directory is not writable");
            }
        }
        for child in children {
            let child = child?;
            let m = child.metadata()?;
            ensure!(
                m.dev() == dev && !walk::dataless(&m),
                "mount point or cloud placeholder"
            );
            let name = child.file_name();
            if name.eq_ignore_ascii_case(".git") {
                ensure!(
                    worktree && dir == root && m.is_file(),
                    "contains git metadata"
                );
            }
            if m.is_dir() {
                stack.push(child.path())
            }
        }
        // Only parallelize independent reads. Keep the DotSlash permission
        // plan in traversal order, and all mutations after full verification.
        if split && readonly.is_none() && stack.len() > 1 && rayon::current_num_threads() > 1 {
            return stack
                .par_iter()
                .try_for_each(|dir| verify_dirs(root, dir, dev, worktree, None, false));
        }
    }
    Ok(())
}
fn exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    let a = CString::new(from.as_os_str().as_bytes())?;
    let b = CString::new(to.as_os_str().as_bytes())?;
    // The exclusive rename is atomic. Never overwrite another Trash entry.
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let status = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) };
    if status == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}
fn writable_dir(path: &Path) -> Result<bool> {
    let name = CString::new(path.as_os_str().as_bytes())?;
    Ok(unsafe { libc::access(name.as_ptr(), libc::W_OK | libc::X_OK) } == 0)
}
fn trash(p: &Path, h: &Path, dry: bool) -> Result<()> {
    let dest = h.join(".Trash");
    ensure!(!p.starts_with(&dest), "already in Trash");
    // Moving a directory to a different parent requires updating its '..'.
    #[cfg(target_os = "linux")]
    ensure!(
        !p.is_dir() || writable_dir(p)?,
        "read-only directory cannot be moved to Trash"
    );
    if !dest.try_exists()? {
        if dry {
            return Ok(());
        }
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&dest)?;
    }
    ensure!(
        no_links(&dest)
            && dest.metadata()?.is_dir()
            && dest.metadata()?.uid() == unsafe { libc::geteuid() }
            && dest.metadata()?.dev() == p.metadata()?.dev(),
        "unsafe Trash directory"
    );
    if dry {
        return Ok(());
    }
    for i in 0..10000 {
        let mut name = p.file_name().context("missing filename")?.to_owned();
        if i > 0 {
            name.push(format!(" {i}"))
        }
        match exclusive(p, &dest.join(name)) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    bail!("Trash name collision")
}
fn verify_simulator(root: &Path, id: &str) -> Result<()> {
    let result: Value = serde_json::from_slice(&run(
        Command::new("xcrun").args(["simctl", "list", "devices", "--json"]),
        12,
    )?)?;
    let valid = result["devices"]
        .as_object()
        .into_iter()
        .flat_map(|x| x.values())
        .filter_map(Value::as_array)
        .flatten()
        .any(|d| {
            d["udid"].as_str() == Some(id)
                && d["state"] == "Shutdown"
                && d["dataPath"]
                    .as_str()
                    .is_some_and(|x| Path::new(x) == root.join("data"))
        });
    ensure!(valid, "simulator state or location changed");
    Ok(())
}
fn verify(it: &Item, c: &Cli, s: &Settings, guard: &Guard) -> Result<Vec<ReadOnlyDir>> {
    let mut readonly = Vec::new();
    if it.method == "command" && it.kind.starts_with("docker-") {
        ensure!(!s.trash && it.cleanable, "cannot move engine data to Trash");
        crate::docker::verify(it)?;
        return Ok(readonly);
    }
    guard.check(s, it)?;
    if let Some(id) = it.meta.get("udid") {
        let root = s
            .home
            .join("Library/Developer/CoreSimulator/Devices")
            .join(id);
        ensure!(it.first().starts_with(&root), "simulator path changed");
        verify_simulator(&root, id)?;
    }
    if matches!(it.kind.as_str(), "android-avd" | "android-avd-snapshots") {
        crate::android::verify(it)?
    }
    if it.kind == "android-system-image" {
        let mut devices = vec![it.clone()];
        crate::android::devices(s, guard, &mut devices);
        ensure!(devices[0].cleanable, "system image in use")
    }
    ensure!(
        !s.trash || it.method == "delete",
        "cannot move commands or worktrees to Trash"
    );
    ensure!(!it.require_force || c.force, "requires --force");
    if !c.force {
        if let Some(reason) = Processes::read().busy_reason(it) {
            bail!(reason)
        }
    }
    for (i, p) in it.targets().enumerate() {
        if it.provider == "artifacts" {
            crate::artifacts::recheck(it, p)?
        }
        if it.method == "delete" && it.provider != "artifacts" {
            ensure!(!p.ancestors().skip(1).any(checkout), "inside a repository");
        }
        if it.kind.starts_with("codex-") && p.extension().is_some_and(|x| x == "sqlite") {
            ensure!(
                !p.with_extension("sqlite-wal").exists()
                    && !p.with_extension("sqlite-shm").exists(),
                "database is in use"
            );
        }
        if it.method == "delete" {
            // Check every parent in the group before deleting any children.
            let parent = p.parent().context("missing target parent")?;
            ensure!(
                writable_dir(parent)?,
                "parent directory is read-only or inaccessible"
            );
        }
        let dotslash = !s.trash && it.method == "delete" && it.kind == "js-dotslash-cache";
        verify_tree(
            p,
            it.method == "worktree",
            dotslash.then_some(&mut readonly),
        )?;
        let current = walk::measure(p)?;
        ensure!(current.errors == 0, "could not recheck every entry");
        ensure!(Some(&current) == it.stats.get(i), "tree changed since scan");
    }
    match it.method.as_str() {
        "worktree" => crate::worktrees::remove(it, c.force, true)?,
        "command" if it.kind == "ios-simulator" => {
            let arg = it.command.last().context("missing simulator id")?;
            verify_simulator(it.first(), arg)?
        }
        "delete" => {
            // Walking a large group can take time. Recheck all roots before
            // changing the first one, then each again at the actual operation.
            for (p, expected) in it.targets().zip(&it.stamps) {
                ensure!(
                    no_links(p) && stamp(p).as_ref() == Some(expected),
                    "target changed since scan"
                );
                if s.trash {
                    trash(p, &s.home, true)?
                }
            }
        }
        _ => bail!("unsupported cleanup operation"),
    }
    Ok(readonly)
}
fn execute(c: &Cli, s: &Settings, it: &Item, readonly: &[ReadOnlyDir]) -> Result<()> {
    if c.dry_run {
        return Ok(());
    }
    match it.method.as_str() {
        "worktree" => crate::worktrees::remove(it, c.force, false)?,
        "command" if it.kind.starts_with("docker-") => {
            run(Command::new("docker").args(&it.command[1..]), 120)?;
        }
        "command" if it.kind == "ios-simulator" => {
            run(Command::new("xcrun").args(&it.command[1..]), 90)?;
        }
        "delete" => {
            for (i, p) in it.targets().enumerate() {
                ensure!(!crate::cancelled(), "interrupted");
                let expected = it.stamps.get(i).context("missing target stamp")?;
                ensure!(
                    no_links(p) && stamp(p).as_ref() == Some(expected),
                    "target changed"
                );
                if s.trash {
                    trash(p, &s.home, false)?
                } else if p.is_dir() {
                    remove_directory(p, expected, readonly)?
                } else {
                    fs::remove_file(p)?
                }
            }
        }
        _ => bail!("unsupported cleanup operation"),
    }
    Ok(())
}
pub enum Update<'a> {
    Plan(usize),
    Active(&'a Item, &'static str),
    Result {
        item: &'a Item,
        status: &'static str,
        message: String,
        estimated: u64,
        trashed: u64,
    },
}

pub fn clean<'a>(
    c: &Cli,
    s: &Settings,
    items: &'a [Item],
    picked: Option<&HashSet<String>>,
    reporter: Option<&crate::state::Reporter>,
    updates: Option<std::sync::mpsc::Sender<Update<'a>>>,
) -> Result<()> {
    let notify = |event| -> Result<()> {
        if let Some(tx) = &updates {
            tx.send(event)
                .map_err(|_| anyhow::anyhow!("terminal closed"))?;
        }
        Ok(())
    };
    #[derive(Serialize)]
    struct Row<'a> {
        item: &'a Item,
        status: &'static str,
        method: &'a str,
        freed: u64,
        trashed: u64,
        message: String,
        took: u64,
    }
    let start = Instant::now();
    let before = disk(&s.home);
    let mut results = Vec::new();
    let mut failed = 0;
    let mut skipped = 0;
    let mut estimate = 0;
    let mut trashed = 0;
    let mut plan: Vec<_> = items
        .iter()
        .filter(|x| {
            x.cleanable
                && if let Some(selected) = picked {
                    selected.contains(&x.id)
                } else {
                    (x.warn.is_empty() || s.risk >= Risk::Caution) && (!s.smart || x.recommended)
                }
        })
        .collect();
    plan.sort_by_key(|x| x.first().components().count());
    notify(Update::Plan(plan.len()))?;
    let mut covered = HashSet::<PathBuf>::new();
    let mut guard = Guard::new(s)?;
    for it in plan {
        ensure!(!crate::cancelled(), "interrupted");
        if it
            .targets()
            .any(|p| p.ancestors().any(|a| covered.contains(a)))
        {
            notify(Update::Result {
                item: it,
                status: "covered",
                message: "Included in a parent item".into(),
                estimated: estimate,
                trashed,
            })?;
            continue;
        }
        notify(Update::Active(it, "Checking"))?;
        let began = Instant::now();
        let method = if s.trash && it.method == "delete" {
            "trash"
        } else {
            &it.method
        };
        let mut freed = 0;
        let mut moved = 0;
        guard.refresh(s, it)?;
        let (status, message) = match verify(it, c, s, &guard) {
            Err(e) => {
                skipped += 1;
                ("skipped", e.to_string())
            }
            Ok(readonly) => {
                if !c.dry_run {
                    notify(Update::Active(
                        it,
                        if s.trash {
                            "Moving to Trash"
                        } else {
                            "Cleaning"
                        },
                    ))?;
                }
                ensure!(!crate::cancelled(), "interrupted");
                match execute(c, s, it, &readonly) {
                    Err(e) => {
                        failed += 1;
                        ("failed", e.to_string())
                    }
                    Ok(()) => {
                        covered.extend(it.targets().cloned());
                        if s.trash {
                            moved = it.size;
                            trashed += moved
                        } else {
                            freed = it.freed;
                            estimate += freed
                        }
                        (if c.dry_run { "dry-run" } else { "done" }, String::new())
                    }
                }
            }
        };
        if !c.dry_run && matches!(status, "done" | "failed") {
            let entry = json!({"time":chrono::Utc::now(),"kind":it.kind,"category":it.category,"name":it.name,"path":it.path,"paths":it.paths,"count":it.targets().count(),"size":it.size,"freed":freed,"status":status,"method":method,"message":message});
            if let Err(e) = crate::state::append(&s.home, &entry) {
                s.progress
                    .diagnostic(format!("warning: history unavailable: {e}"))
            }
        }
        if updates.is_some() {
            notify(Update::Result {
                item: it,
                status,
                message: message.clone(),
                estimated: estimate,
                trashed,
            })?;
        } else if !c.json {
            println!(
                "{status:<9} {:>10}  {}  {}",
                human(it.size),
                crate::safe(&it.name),
                crate::safe(&message)
            )
        }
        results.push(Row {
            item: it,
            status,
            method,
            freed,
            trashed: moved,
            message,
            took: began.elapsed().as_nanos() as u64,
        });
    }
    let after = disk(&s.home);
    let delta = after["free"].as_i64().unwrap_or(0) - before["free"].as_i64().unwrap_or(0);
    if c.json {
        #[derive(Serialize)]
        struct Summary<'a> {
            results: &'a [Row<'a>],
            estimated_freed: u64,
            trashed: u64,
            disk_before: serde_json::Value,
            disk_after: serde_json::Value,
            measured_freed: i64,
            trash: bool,
            dry_run: bool,
            took: u64,
        }
        crate::output(&Summary {
            results: &results,
            estimated_freed: estimate,
            trashed,
            disk_before: before,
            disk_after: after,
            measured_freed: if c.dry_run { 0 } else { delta },
            trash: s.trash,
            dry_run: c.dry_run,
            took: start.elapsed().as_nanos() as u64,
        })?
    } else if updates.is_none() {
        println!(
            "{} {} · {skipped} skipped · {failed} failed · {} estimated freed · {} to Trash",
            results.len() - skipped - failed,
            if c.dry_run { "dry-run" } else { "done" },
            human(estimate),
            human(trashed)
        )
    }
    if failed > 0 {
        if let Some(reporter) = reporter {
            reporter.report(crate::state::Fault::CleanupFailed);
        }
        bail!("cleanup failed for {failed} of {} items", results.len());
    }
    Ok(())
}
