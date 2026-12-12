// Read-only benchmark on immutable local fixtures. No APFS clone accounting.
use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[repr(C)]
#[derive(Default)]
pub struct Stats {
    pub size: i64,
    pub apparent: i64,
    pub freed: i64,
    pub files: i64,
    pub dirs: i64,
    pub newest_ns: i64,
}

pub fn measure(root: &Path) -> io::Result<Stats> {
    let first = root.symlink_metadata()?;
    if !first.is_dir() {
        return Err(io::Error::other("expected a directory"));
    }
    let mut stats = Stats::default();
    let mut links = HashMap::new();
    let mut pending = vec![root.to_owned()];
    let mut account = |m: &fs::Metadata| {
        let bytes = m.blocks() as i64 * 512;
        stats.apparent += m.size() as i64;
        stats.newest_ns = stats
            .newest_ns
            .max(m.mtime() * 1_000_000_000 + m.mtime_nsec());
        if m.is_dir() {
            stats.dirs += 1;
        } else {
            stats.files += 1;
        }
        // Count every name, allocate once, reclaim only with the last link.
        if m.is_file() && m.nlink() > 1 {
            let count = links.entry((m.dev(), m.ino())).or_insert(0_u64);
            *count += 1;
            if *count == 1 {
                stats.size += bytes;
            }
            if *count == m.nlink() {
                stats.freed += bytes;
            }
        } else {
            stats.size += bytes;
            stats.freed += bytes;
        }
    };
    account(&first);
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            // DirEntry::metadata does not follow symlinks.
            let m = entry.metadata()?;
            if m.is_dir() {
                if m.dev() != first.dev() {
                    continue;
                }
                pending.push(entry.path());
            }
            account(&m);
        }
    }
    Ok(stats)
}
