// One call per tree from a temporary build of the real artifacts command.
mod walk;

use std::ffi::{c_char, CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// # Safety
/// Caller provides a NUL-terminated path and writable space for one Stats.
/// Neither pointer is retained after this call.
#[no_mangle]
pub unsafe extern "C" fn rust_measure(path: *const c_char, out: *mut walk::Stats) -> i32 {
    let path = OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes());
    match walk::measure(Path::new(path)) {
        Ok(stats) => {
            unsafe { out.write(stats) };
            0
        }
        Err(e) => e.raw_os_error().unwrap_or(-1),
    }
}
