use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
#[cfg(target_os = "linux")]
use std::fs;
use std::{
    collections::HashSet,
    ffi::CString,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::{mpsc, Condvar, Mutex, OnceLock},
    time::{Duration, Instant},
};

#[allow(clippy::unnecessary_cast)]
pub fn disk(p: &Path) -> Value {
    let Ok(c) = CString::new(p.as_os_str().as_bytes()) else {
        return json!({});
    };
    let mut buf = std::mem::MaybeUninit::uninit();
    // statvfs initializes the whole structure on success.
    if unsafe { libc::statvfs(c.as_ptr(), buf.as_mut_ptr()) } != 0 {
        return json!({});
    }
    let st = unsafe { buf.assume_init() };
    let total = (st.f_blocks as u64) * st.f_frsize;
    let free = (st.f_bavail as u64) * st.f_frsize;
    json!({"total":total,"free":free,"used":total.saturating_sub((st.f_bfree as u64)*st.f_frsize)})
}
static MAX_COMMANDS: OnceLock<usize> = OnceLock::new();
static ACTIVE: Mutex<usize> = Mutex::new(0);
static READY: Condvar = Condvar::new();
pub fn limit(eco: bool) {
    let _ = MAX_COMMANDS.set(if eco { 1 } else { 4 });
}
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        *ACTIVE.lock().unwrap() -= 1;
        READY.notify_one()
    }
}
pub fn run(cmd: &mut Command, seconds: u64) -> Result<Vec<u8>> {
    let (status, bytes) = run_with_input(cmd, seconds, None)?;
    if !status.success() {
        bail!("command failed or exceeded output limit")
    }
    Ok(bytes)
}

fn run_with_input(
    cmd: &mut Command,
    seconds: u64,
    input: Option<Vec<u8>>,
) -> Result<(ExitStatus, Vec<u8>)> {
    use std::io::{Read, Write};
    const LIMIT: usize = 32 * 1024 * 1024;
    let mut n = ACTIVE.lock().unwrap();
    while *n >= *MAX_COMMANDS.get_or_init(|| 4) {
        n = READY.wait(n).unwrap()
    }
    *n += 1;
    drop(n);
    let _slot = Slot;
    if crate::cancelled() {
        bail!("interrupted")
    }
    let mut child = cmd
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let out = child.stdout.take().unwrap();
    // Drain stdout while writing any input. A full pipe in either direction
    // must not prevent the parent from enforcing cancellation and timeouts.
    let writer = input.map(|bytes| {
        let mut stdin = child.stdin.take().unwrap();
        std::thread::spawn(move || stdin.write_all(&bytes))
    });
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let read = || -> Result<Vec<u8>> {
            let mut b = Vec::new();
            out.take(LIMIT as u64 + 1).read_to_end(&mut b)?;
            if b.len() > LIMIT {
                bail!("command failed or exceeded output limit")
            }
            // Also bound the wait for stdin if another process inherited it.
            if let Some(writer) = writer {
                writer.join().ok().context("input writer failed")??;
            }
            Ok(b)
        };
        let _ = tx.send(read());
    });
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let result = (|| {
        let active = || -> Result<()> {
            if crate::cancelled() || Instant::now() > deadline {
                bail!("command interrupted or timed out")
            }
            Ok(())
        };
        // EOF wakes us immediately for short Git probes, without rounding
        // every command up to a millisecond polling interval.
        let output = loop {
            active()?;
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(bytes) => break bytes?,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("output reader failed"),
            }
        };
        // A command can close stdout long before it actually exits.
        let mut spins = 0;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok((status, output));
            }
            active()?;
            if spins < 8 {
                spins += 1;
                std::thread::yield_now();
            } else {
                std::thread::sleep(Duration::from_millis(1))
            }
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[test]
fn command_can_stream_more_than_a_pipe_in_both_directions() {
    let input = vec![7; 256 * 1024];
    let (status, output) =
        run_with_input(&mut Command::new("/bin/cat"), 5, Some(input.clone())).unwrap();
    assert!(status.success());
    assert_eq!(output, input);
}

fn git_command(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.untrackedCache=false",
        ]);
    cmd
}
pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = run(git_command(dir).args(args), 30)?;
    let mut out = String::from_utf8(out)?;
    out.truncate(out.trim_end_matches('\n').len());
    Ok(out)
}
fn ignore_command(dir: &Path) -> Command {
    let mut cmd = git_command(dir);
    // Some Git versions reject literal pathspec mode for check-ignore.
    cmd.env_remove("GIT_LITERAL_PATHSPECS").arg("check-ignore");
    cmd
}
pub fn git_is_ignored(dir: &Path, path: &str) -> bool {
    run(ignore_command(dir).args(["-q", "--", path]), 15).is_ok()
}
pub fn git_ignored(dir: &Path, paths: &[&str]) -> Result<String> {
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    let (status, bytes) =
        run_with_input(ignore_command(dir).args(["--stdin", "-z"]), 15, Some(input))?;
    // 1 means that no supplied path is ignored.
    if !status.success() && status.code() != Some(1) {
        bail!("git check-ignore failed")
    }
    Ok(String::from_utf8(bytes)?)
}
pub fn executable(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}
#[derive(Default)]
pub struct Processes {
    pub names: Vec<String>,
    pub cwd: Vec<PathBuf>,
    pub exe: Vec<PathBuf>,
    pub valid: bool,
}
impl Processes {
    pub fn read() -> Self {
        let mut s = Self::default();
        let current = std::process::id();
        #[cfg(target_os = "linux")]
        if let Ok(entries) = fs::read_dir("/proc") {
            s.valid = true;
            for e in entries.flatten() {
                let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
                    continue;
                };
                if pid == current {
                    continue;
                }
                if let Ok(p) = fs::read_link(e.path().join("cwd")) {
                    s.cwd.push(p)
                }
                if let Ok(p) = fs::read_link(e.path().join("exe")) {
                    s.names.push(crate::model::label(&p));
                    s.exe.push(p)
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            use std::ffi::OsStr;
            #[link(name = "proc")]
            extern "C" {
                fn proc_listallpids(buf: *mut libc::c_void, len: i32) -> i32;
                fn proc_pidinfo(
                    pid: i32,
                    flavor: i32,
                    arg: u64,
                    buf: *mut libc::c_void,
                    len: i32,
                ) -> i32;
                fn proc_pidpath(pid: i32, buf: *mut libc::c_void, len: u32) -> i32;
            }
            let mut ids = vec![0i32; 32768];
            // libproc takes buffer lengths in bytes and returns the PID count.
            let n = unsafe { proc_listallpids(ids.as_mut_ptr().cast(), (ids.len() * 4) as i32) };
            s.valid = n > 0 && (n as usize) < ids.len();
            for pid in ids.into_iter().take(n.max(0) as usize) {
                if pid <= 0 || pid as u32 == current {
                    continue;
                }
                let mut buf = [0u8; 4096];
                let path = |b: &[u8]| {
                    PathBuf::from(OsStr::from_bytes(
                        b.split(|x| *x == 0).next().unwrap_or_default(),
                    ))
                };
                if unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), 4096) } > 0 {
                    let p = path(&buf);
                    s.names.push(crate::model::label(&p));
                    s.exe.push(p)
                }
                // PROC_PIDVNODEPATHINFO, two vnode_info_path records.
                if unsafe { proc_pidinfo(pid, 9, 0, buf.as_mut_ptr().cast(), 2352) } == 2352 {
                    s.cwd.push(path(&buf[152..1176]));
                }
            }
        }
        s
    }
    fn check(
        &self,
        it: &crate::model::Item,
        running: impl Fn(&str) -> bool,
        mut used: impl FnMut(&Path) -> bool,
    ) -> Option<String> {
        if !self.valid {
            return Some("process list unavailable".into());
        }
        if let Some(app) = it.process_guard.iter().find(|guard| running(guard)) {
            return Some(format!("{app} is running"));
        }
        it.targets()
            .chain(&it.project)
            .any(|p| used(p))
            .then(|| "a process is using this directory or project".into())
    }

    // Reuse the snapshot only inside a scan. For each cleanup operation
    // read the live process list again, including for grouped targets.
    pub fn index(&self) -> impl Fn(&crate::model::Item) -> Option<String> + '_ {
        let running: HashSet<_> = self.names.iter().map(|n| n.to_ascii_lowercase()).collect();
        let mut used = HashSet::new();
        for path in self.cwd.iter().chain(&self.exe) {
            for dir in path.ancestors() {
                // A previous walk inserted this directory and all its parents.
                if !used.insert(dir) {
                    break;
                }
            }
        }
        move |it| {
            self.check(
                it,
                |n| running.contains(&n.to_ascii_lowercase()),
                |p| used.contains(p),
            )
        }
    }

    pub fn busy_reason(&self, it: &crate::model::Item) -> Option<String> {
        let paths = || self.cwd.iter().chain(&self.exe);
        let mut first = true;
        let mut sorted = None;
        self.check(
            it,
            |n| self.names.iter().any(|name| name.eq_ignore_ascii_case(n)),
            |p| {
                // Check the first target directly. Only index a large group
                // if we still need to check the remaining paths.
                if it.paths.len() < 64
                    || it.project.is_some()
                    || !p.is_absolute()
                    || std::mem::take(&mut first)
                {
                    return paths().any(|path| path.starts_with(p));
                }
                let index = sorted.get_or_insert_with(|| {
                    let mut index: Vec<_> = paths().map(PathBuf::as_path).collect();
                    index.sort_unstable();
                    index
                });
                // Path order groups descendants immediately after their parent.
                let i = index.partition_point(|path| *path < p);
                index.get(i).is_some_and(|path| path.starts_with(p))
            },
        )
    }
}

#[test]
fn scan_process_index_matches_fresh_lookups() {
    use crate::model::Item;
    let running = Processes {
        valid: true,
        names: vec!["Xcode".into(), "Go".into()],
        cwd: vec![
            "/dev/project/src".into(),
            "/dev/project/./src".into(),
            "/dev/project/tests/unit".into(),
        ],
        exe: vec!["/tools/bin/go".into(), "/dev/project/bin/tool".into()],
    };
    let index = running.index();
    for target in [
        "/",
        "/dev",
        "/dev/project",
        "/dev/project/src",
        "/dev/project/tests",
        "/dev/project/bin",
        "/dev/project/bin/tool",
        "/dev/project/bin/tool/child",
        "/dev/pro",
        "/tools/bin",
        "/other",
    ] {
        let mut it = Item {
            paths: vec!["/elsewhere".into(), target.into()],
            ..Item::default()
        };
        assert_eq!(index(&it), running.busy_reason(&it));
        it.project = Some("/dev/project".into());
        assert_eq!(index(&it), running.busy_reason(&it));
        it.process_guard = vec!["cargo".into(), "go".into(), "XCODE".into()];
        assert_eq!(index(&it), running.busy_reason(&it));
        assert_eq!(index(&it).as_deref(), Some("go is running"));
    }
    let unavailable = Processes::default();
    assert_eq!(
        unavailable.index()(&Item::default()).as_deref(),
        Some("process list unavailable")
    );
}

#[test]
fn fresh_process_checks_cover_large_groups_at_the_threshold() {
    use crate::model::Item;
    let processes = Processes {
        valid: true,
        names: vec!["Editor".into()],
        cwd: vec!["/dev/project/./src".into(), "/dev/project-old".into()],
        exe: vec!["/tools/editor".into()],
    };
    for count in [63, 64, 65] {
        let mut item = Item {
            paths: vec!["/dev/pro".into(); count],
            ..Default::default()
        };
        assert_eq!(processes.busy_reason(&item), None);
        for target in ["/dev/project", "/dev/project/src", "/tools/editor"] {
            item.paths[count - 1] = target.into();
            assert_eq!(
                processes.busy_reason(&item).as_deref(),
                Some("a process is using this directory or project")
            );
        }
        item.process_guard = vec!["editor".into()];
        assert_eq!(
            processes.busy_reason(&item).as_deref(),
            Some("editor is running")
        );
        assert_eq!(
            Processes::default().busy_reason(&item).as_deref(),
            Some("process list unavailable")
        );
    }
}
