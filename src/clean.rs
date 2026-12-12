use crate::{
    cli::{Cli, Risk},
    config::Settings,
    guard::{checkout, no_links, Guard},
    model::{human, stamp, Item},
    system::{disk, run, Processes},
    walk,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    ffi::CString,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

fn verify_tree(root: &Path, worktree: bool) -> Result<()> {
    let first = root.symlink_metadata()?;
    if !first.is_dir() {
        return Ok(());
    }
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        ensure!(!crate::cancelled(), "interrupted");
        ensure!(no_links(&dir), "changed directory or cloud placeholder");
        ensure!(
            dir == root && worktree || !checkout(&dir),
            "contains a nested repository"
        );
        for child in fs::read_dir(&dir)? {
            let child = child?;
            let m = child.metadata()?;
            ensure!(
                m.dev() == first.dev() && !walk::dataless(&m),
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
fn trash(p: &Path, h: &Path, dry: bool) -> Result<()> {
    let dest = h.join(".Trash");
    ensure!(!p.starts_with(&dest), "already in Trash");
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
fn verify(it: &Item, c: &Cli, s: &Settings, guard: &Guard) -> Result<()> {
    if it.method == "command" && it.kind.starts_with("docker-") {
        ensure!(!s.trash && it.cleanable, "cannot move engine data to Trash");
        return crate::docker::verify(it);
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
    ensure!(
        c.force || !Processes::read().busy(it),
        "process in use or unavailable"
    );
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
        verify_tree(p, it.method == "worktree")?;
        let current = walk::measure(p, true)?;
        ensure!(
            current.errors == 0 && Some(&current) == it.stats.get(i),
            "tree changed or incomplete since scan"
        );
    }
    match it.method.as_str() {
        "worktree" => crate::worktrees::remove(it, c.force, true)?,
        "command" if it.kind == "ios-simulator" => {
            let arg = it.command.last().context("missing simulator id")?;
            verify_simulator(it.first(), arg)?
        }
        "delete" => {
            if s.trash {
                for p in it.targets() {
                    trash(p, &s.home, true)?
                }
            }
        }
        _ => bail!("unsupported cleanup operation"),
    }
    Ok(())
}
fn execute(c: &Cli, s: &Settings, it: &Item) -> Result<()> {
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
                ensure!(
                    no_links(p) && stamp(p).as_ref() == it.stamps.get(i),
                    "target changed"
                );
                if s.trash {
                    trash(p, &s.home, false)?
                } else if p.is_dir() {
                    fs::remove_dir_all(p)?
                } else {
                    fs::remove_file(p)?
                }
            }
        }
        _ => bail!("unsupported cleanup operation"),
    }
    Ok(())
}
pub fn clean(
    c: &Cli,
    s: &Settings,
    items: &[Item],
    picked: Option<&HashSet<String>>,
) -> Result<()> {
    let start = Instant::now();
    let before = disk(&s.home);
    let mut results = Vec::new();
    let mut failed = false;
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
    let mut covered = HashSet::<PathBuf>::new();
    for it in plan {
        ensure!(!crate::cancelled(), "interrupted");
        if it
            .targets()
            .any(|p| p.ancestors().any(|a| covered.contains(a)))
        {
            continue;
        }
        let began = Instant::now();
        let method = if s.trash && it.method == "delete" {
            "trash"
        } else {
            &it.method
        };
        let check = verify(it, c, s, &Guard::new(s)?);
        let mut freed = 0;
        let mut moved = 0;
        let mut message = String::new();
        let status = if let Err(e) = check {
            message = e.to_string();
            "skipped"
        } else if let Err(e) = execute(c, s, it) {
            message = e.to_string();
            failed = true;
            "failed"
        } else {
            covered.extend(it.targets().cloned());
            if s.trash {
                moved = it.size;
                trashed += moved
            } else {
                freed = it.freed;
                estimate += freed
            }
            if c.dry_run {
                "dry-run"
            } else {
                "done"
            }
        };
        if !c.json {
            println!(
                "{status:<9} {:>10}  {}  {}",
                human(it.size),
                crate::safe(&it.name),
                crate::safe(&message)
            )
        }
        if !c.dry_run && matches!(status, "done" | "failed") {
            let entry = json!({"time":chrono::Utc::now(),"kind":it.kind,"category":it.category,"name":it.name,"path":it.path,"paths":it.paths,"count":it.targets().count(),"size":it.size,"freed":freed,"status":status,"method":method,"message":message});
            if let Err(e) = crate::state::append(&s.home, &entry) {
                eprintln!("warning: history unavailable: {e}")
            }
        }
        results.push(json!({"item":it,"status":status,"method":method,"freed":freed,"trashed":moved,"message":message,"took":began.elapsed().as_nanos() as u64}));
    }
    let after = disk(&s.home);
    let delta = after["free"].as_i64().unwrap_or(0) - before["free"].as_i64().unwrap_or(0);
    if c.json {
        crate::output(
            &json!({"results":results,"estimated_freed":estimate,"trashed":trashed,"disk_before":before,"disk_after":after,"measured_freed":if c.dry_run{0}else{delta},"trash":s.trash,"dry_run":c.dry_run,"took":start.elapsed().as_nanos() as u64}),
        )?
    } else {
        println!(
            "{} items · {} estimated freed · {} to Trash",
            results.len(),
            human(estimate),
            human(trashed)
        )
    }
    ensure!(!failed, "cleanup failed");
    Ok(())
}
