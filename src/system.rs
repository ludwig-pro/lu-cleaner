use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
#[cfg(target_os = "linux")]
use std::fs;
use std::{
    ffi::CString,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Condvar, Mutex, OnceLock},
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
    use std::io::Read;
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
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let out = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut b = Vec::new();
        out.take(32 * 1024 * 1024 + 1)
            .read_to_end(&mut b)
            .map(|_| b)
    });
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if crate::cancelled() || Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("command interrupted or timed out")
        }
        std::thread::sleep(Duration::from_millis(1))
    };
    let bytes = reader.join().ok().context("output reader failed")??;
    if !status.success() || bytes.len() > 32 * 1024 * 1024 {
        bail!("command failed or exceeded output limit")
    }
    Ok(bytes)
}
pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = run(
        Command::new("git")
            .current_dir(dir)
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
            ])
            .args(args),
        30,
    )?;
    Ok(String::from_utf8(out)?.trim_end_matches('\n').to_owned())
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
        #[cfg(target_os = "linux")]
        if let Ok(entries) = fs::read_dir("/proc") {
            s.valid = true;
            for e in entries.flatten() {
                let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
                    continue;
                };
                if pid == std::process::id() {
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
                if pid <= 0 || pid as u32 == std::process::id() {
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
    pub fn busy_reason(&self, it: &crate::model::Item) -> Option<String> {
        if !self.valid {
            return Some("process list unavailable".into());
        }
        if let Some(app) = it.process_guard.iter().find(|guard| {
            self.names
                .iter()
                .any(|name| name.eq_ignore_ascii_case(guard))
        }) {
            return Some(format!("{app} is running"));
        }
        self.cwd
            .iter()
            .chain(&self.exe)
            .any(|path| {
                it.targets().any(|p| path.starts_with(p))
                    || it.project.as_ref().is_some_and(|p| path.starts_with(p))
            })
            .then(|| "a process is using this directory or project".into())
    }
}
