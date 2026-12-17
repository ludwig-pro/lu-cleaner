//! Synchronous FSEvents replay on this thread's run loop. No dispatch thread
//! can outlive the context. A missed event, timeout or lost history is a miss.
use std::{
    cell::RefCell,
    collections::BTreeSet,
    ffi::{c_void, CStr},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    ptr::null,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

type Ref = *const c_void;
#[repr(C)]
struct Context {
    version: isize,
    info: *mut c_void,
    retain: Ref,
    release: Ref,
    description: Ref,
}
type Callback =
    unsafe extern "C" fn(Ref, *mut c_void, usize, *const *const i8, *const u32, *const u64);
#[repr(C)]
struct Uuid([u8; 16]);

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn FSEventsGetCurrentEventId() -> u64;
    fn FSEventsCopyUUIDForDevice(dev: libc::dev_t) -> Ref;
    fn FSEventStreamCreate(
        allocator: Ref,
        cb: Callback,
        ctx: *mut Context,
        paths: Ref,
        since: u64,
        latency: f64,
        flags: u32,
    ) -> Ref;
    fn FSEventStreamScheduleWithRunLoop(stream: Ref, run_loop: Ref, mode: Ref);
    fn FSEventStreamStart(stream: Ref) -> u8;
    fn FSEventStreamStop(stream: Ref);
    fn FSEventStreamInvalidate(stream: Ref);
    fn FSEventStreamRelease(stream: Ref);
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopDefaultMode: Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopRunInMode(mode: Ref, seconds: f64, once: u8) -> i32;
    fn CFUUIDGetUUIDBytes(uuid: Ref) -> Uuid;
    fn CFStringCreateWithFileSystemRepresentation(allocator: Ref, path: *const i8) -> Ref;
    fn CFArrayCreate(allocator: Ref, values: *const Ref, count: isize, callbacks: Ref) -> Ref;
    fn CFRelease(obj: Ref);
}
pub fn snapshot(home: &Path) -> Option<(u64, [u8; 16])> {
    let dev = home.metadata().ok()?.dev();
    // Copy returns a retained object, released immediately after reading the bytes.
    unsafe {
        let id = FSEventsGetCurrentEventId();
        let uuid = FSEventsCopyUUIDForDevice(dev as libc::dev_t);
        if uuid.is_null() {
            return None;
        }
        let bytes = CFUUIDGetUUIDBytes(uuid).0;
        CFRelease(uuid);
        (id > 0).then_some((id, bytes))
    }
}
#[derive(Default)]
struct Replay {
    done: bool,
    failed: bool,
    paths: BTreeSet<PathBuf>,
    bytes: usize,
}
unsafe extern "C" fn callback(
    _: Ref,
    info: *mut c_void,
    n: usize,
    paths: *const *const i8,
    flags: *const u32,
    _: *const u64,
) {
    // CoreServices delivers n entries to the scheduled run loop. Without
    // UseCFTypes the first array contains NUL-terminated file system paths.
    let mut r = (&*info.cast::<RefCell<Replay>>()).borrow_mut();
    for i in 0..n {
        if r.done || r.failed {
            break;
        }
        let flag = *flags.add(i);
        // MustScanSubDirs, dropped events, wrapped IDs, mount or root changes.
        if flag & 0xef != 0 {
            r.failed = true;
            break;
        }
        if flag & 0x10 != 0 {
            r.done = true;
            break;
        }
        let p = *paths.add(i);
        if p.is_null() {
            r.failed = true;
            break;
        }
        let path = Path::new(std::ffi::OsStr::from_bytes(CStr::from_ptr(p).to_bytes()));
        if !path.is_absolute() || path.to_str().is_none() {
            r.failed = true;
            break;
        }
        let path = path
            .strip_prefix("/System/Volumes/Data")
            .map(|x| Path::new("/").join(x))
            .unwrap_or_else(|_| path.to_owned());
        r.bytes += path.as_os_str().len();
        if r.bytes > 4 << 20 || r.paths.len() >= 32768 {
            r.failed = true;
            break;
        }
        r.paths.insert(crate::guard::key(&path));
    }
}
fn replay(since: u64, deadline: Instant, stop: &AtomicBool) -> Option<BTreeSet<PathBuf>> {
    let result = RefCell::new(Replay::default());
    let mut context = Context {
        version: 0,
        info: std::ptr::from_ref(&result).cast_mut().cast(),
        retain: null(),
        release: null(),
        description: null(),
    };
    // Watch ancestors too. A rename above a measured directory invalidates it.
    // Keep the path and array alive until the synchronous stream is released.
    unsafe {
        let root = CFStringCreateWithFileSystemRepresentation(null(), c"/".as_ptr());
        if root.is_null() {
            return None;
        }
        let paths = CFArrayCreate(null(), &root, 1, null());
        if paths.is_null() {
            CFRelease(root);
            return None;
        }
        let stream = FSEventStreamCreate(null(), callback, &mut context, paths, since, 0., 0x12);
        if !stream.is_null() {
            FSEventStreamScheduleWithRunLoop(stream, CFRunLoopGetCurrent(), kCFRunLoopDefaultMode);
            if FSEventStreamStart(stream) != 0 {
                while Instant::now() < deadline
                    && !stop.load(Ordering::Relaxed)
                    && !crate::cancelled()
                    && !result.borrow().done
                    && !result.borrow().failed
                {
                    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.01, 1);
                }
                FSEventStreamStop(stream);
            }
            FSEventStreamInvalidate(stream);
            FSEventStreamRelease(stream);
        }
        CFRelease(paths);
        CFRelease(root);
    }
    let r = result.into_inner();
    (r.done && !r.failed).then_some(r.paths)
}
pub fn changes(dir: &Path, since: u64, stop: &AtomicBool) -> Option<BTreeSet<PathBuf>> {
    let deadline = Instant::now() + Duration::from_millis(450);
    // FSEvents persists events asynchronously. Require a unique marker in
    // historical events, even when the file system appears to be idle.
    let marker = tempfile::Builder::new()
        .prefix("checkpoint-")
        .tempfile_in(dir)
        .ok()?;
    let name = crate::guard::key(&marker.path().canonicalize().ok()?);
    while Instant::now() < deadline && !stop.load(Ordering::Relaxed) && !crate::cancelled() {
        let paths = replay(since, deadline, stop)?;
        if paths.contains(&name) {
            return Some(paths);
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    None
}
