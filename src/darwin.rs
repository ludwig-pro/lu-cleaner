//! Darwin ATTR_CMN_RETURNED_ATTRS records are packed on 4-byte boundaries.
//! Decode slices, never cast a variable-length kernel record to a Rust struct.
use crate::walk::Entry;
use std::{
    cell::RefCell,
    ffi::{CString, OsStr},
    fs::OpenOptions,
    io,
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawFd},
    path::Path,
    sync::LazyLock,
};

extern "C" {
    fn setiopolicy_np(kind: i32, scope: i32, policy: i32) -> i32;
}
pub fn activate(eco: bool) -> io::Result<()> {
    // Process scope. Child tools inherit the no-materialization policy.
    if unsafe { setiopolicy_np(3, 0, 1) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if eco {
        unsafe {
            libc::setpriority(libc::PRIO_DARWIN_PROCESS, 0, libc::PRIO_DARWIN_BG);
        }
    }
    Ok(())
}
const RETURNED: u32 = 0x80000000;
const COMMON: u32 = RETURNED | 0x20000000 | 0x02000000 | 0x40000 | 0x400 | 8 | 2 | 1;
const EXT: u32 = 0x1300;
const EXTENDED: u64 = 0x20;
static ENABLED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("LU_NO_BULK").is_none());
static CLONES: LazyLock<bool> = LazyLock::new(|| std::env::var_os("LU_NO_CLONES").is_none());
thread_local! {static BUF:RefCell<Vec<u8>>=RefCell::new(vec![0;128*1024]);}
fn bad() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn num<const N: usize>(r: &[u8], pos: &mut usize) -> io::Result<[u8; N]> {
    let b = r.get(*pos..*pos + N).ok_or_else(bad)?;
    *pos += N;
    Ok(b.try_into().unwrap())
}
fn word(r: &[u8], p: &mut usize) -> io::Result<u32> {
    Ok(u32::from_le_bytes(num(r, p)?))
}
fn wide(r: &[u8], p: &mut usize) -> io::Result<u64> {
    Ok(u64::from_le_bytes(num(r, p)?))
}
fn private(fd: i32, name: &OsStr) -> Option<u64> {
    let s = CString::new(name.as_bytes()).ok()?;
    let mut attrs = [5u32, RETURNED, 0, 0, 0, 8];
    let mut buf = [0u8; 64];
    // Both buffers and the nul-terminated name live through the synchronous syscall.
    let ret = unsafe {
        libc::getattrlistat(
            fd,
            s.as_ptr(),
            attrs.as_mut_ptr().cast(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            EXTENDED | 1,
        )
    };
    if ret != 0 || word(&buf, &mut 20).ok()? & 8 == 0 {
        return None;
    }
    wide(&buf, &mut 24).ok()
}
fn decode(r: &[u8], fd: i32) -> io::Result<(&OsStr, Entry)> {
    let common = word(r, &mut 4)?;
    let file = word(r, &mut 16)?;
    let ext = word(r, &mut 20)?;
    let mut p = 24;
    if common & 0x20000000 != 0 && word(r, &mut p)? != 0 {
        return Err(bad());
    }
    if common & 0x0204040b != 0x0204040b {
        return Err(bad());
    }
    let start = p + word(r, &mut p)? as usize;
    let len = word(r, &mut p)? as usize;
    let name = r
        .get(start..start + len)
        .and_then(|b| b.strip_suffix(&[0]))
        .ok_or_else(bad)?;
    if name.is_empty() || name.contains(&b'/') || name == b".." || name == b"." {
        return Err(bad());
    }
    let name = OsStr::from_bytes(name);
    let dev = word(r, &mut p)? as i32 as u64;
    let ty = word(r, &mut p)?;
    let sec = wide(r, &mut p)? as i64;
    let modified = sec
        .saturating_mul(1_000_000_000)
        .saturating_add(wide(r, &mut p)? as i64);
    let cloud = word(r, &mut p)? & 0x40000000 != 0;
    let ino = wide(r, &mut p)?;
    let nlink = if file & 1 != 0 {
        word(r, &mut p)? as u64
    } else {
        1
    };
    let logical = if file & 2 != 0 { wide(r, &mut p)? } else { 0 };
    let alloc = if file & 4 != 0 { wide(r, &mut p)? } else { 0 };
    let mut e = Entry {
        dev,
        ino,
        modified,
        cloud,
        nlink,
        logical,
        alloc,
        private: alloc,
        dir: ty == 2,
        regular: ty == 1,
        ..Entry::default()
    };
    if ext & EXT == EXT && e.regular {
        e.stream = wide(r, &mut p)?;
        let flags = wide(r, &mut p)?;
        e.refs = word(r, &mut p)?;
        if e.refs > 1 || (e.refs == 1 && flags & 0x40 != 0) {
            e.private = 0
        } else if e.refs == 1 && flags & 1 != 0 && alloc >= 128 * 1024 {
            e.private = private(fd, name).unwrap_or(0).min(alloc)
        }
    }
    Ok((name, e))
}
pub fn bulk(dir: &Path, mut emit: impl FnMut(&OsStr, Entry)) -> io::Result<bool> {
    if !*ENABLED {
        return Ok(false);
    }
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)?;
    let fd = f.as_raw_fd();
    let mut attrs = [5u32, COMMON, 0, 0, 7, if *CLONES { EXT } else { 0 }];
    let mut started = false;
    BUF.with_borrow_mut(|buf| loop {
        if crate::cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let opts = if attrs[5] != 0 { EXTENDED } else { 0 };
        // attrlist starts with bitmapcount=5 and a reserved zero u16 on little-endian Macs.
        let n = unsafe {
            libc::getattrlistbulk(
                fd,
                attrs.as_mut_ptr().cast(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                opts,
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if !started
                && matches!(
                    err.raw_os_error(),
                    Some(libc::EINVAL | libc::ENOTSUP | libc::ENOSYS)
                )
            {
                if opts != 0 {
                    attrs[5] = 0;
                    continue;
                }
                return Ok(false);
            }
            return Err(err);
        }
        if n == 0 {
            return Ok(true);
        }
        started = true;
        let mut data = &buf[..];
        for _ in 0..n {
            let len = word(data, &mut 0)? as usize;
            let (name, e) = decode(data.get(..len).ok_or_else(bad)?, fd)?;
            emit(name, e);
            data = &data[len..];
        }
    })
}
