//! Bounded sizing. Keep the hot counters local and only allocate a table for
//! inodes with more than one link or a shared APFS data stream.
use rayon::prelude::*;
use std::{
    collections::HashMap,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stats {
    pub size: u64,
    pub freed: u64,
    pub apparent: u64,
    pub files: u64,
    pub dirs: u64,
    pub newest: i64,
    pub errors: u64,
    pub checkout: bool,
    pub shared: bool,
    pub cloud: bool,
}
impl Stats {
    pub fn merge(&mut self, o: Self) {
        self.size += o.size;
        self.freed += o.freed;
        self.apparent += o.apparent;
        self.files += o.files;
        self.dirs += o.dirs;
        self.newest = self.newest.max(o.newest);
        self.errors += o.errors;
        self.checkout |= o.checkout;
        self.cloud |= o.cloud;
        self.shared |= o.shared;
    }
}
pub fn dataless(_m: &fs::Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        _m.st_flags() & 0x40000000 != 0
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}
pub fn nanos(m: &fs::Metadata) -> i64 {
    m.mtime()
        .saturating_mul(1_000_000_000)
        .saturating_add(m.mtime_nsec())
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Entry {
    pub dev: u64,
    pub ino: u64,
    pub nlink: u64,
    pub alloc: u64,
    pub logical: u64,
    pub modified: i64,
    pub dir: bool,
    pub regular: bool,
    pub cloud: bool,
    pub stream: u64,
    pub refs: u32,
    pub private: u64,
}
impl From<&fs::Metadata> for Entry {
    fn from(m: &fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            nlink: m.nlink(),
            alloc: m.blocks() * 512,
            logical: m.len(),
            modified: nanos(m),
            dir: m.is_dir(),
            regular: m.is_file(),
            cloud: dataless(m),
            private: m.blocks() * 512,
            ..Self::default()
        }
    }
}
#[derive(Default)]
struct Acc {
    stat: Stats,
    links: HashMap<(u64, u64), (u64, Entry)>,
    streams: HashMap<(u64, u64), (u32, u32, u64, u64)>,
}
impl Acc {
    #[inline]
    fn push(&mut self, e: Entry) {
        self.stat.newest = self.stat.newest.max(e.modified);
        self.stat.apparent += e.logical;
        self.stat.cloud |= e.cloud;
        self.stat.shared |= e.regular && (e.nlink > 1 || e.refs > 1 || e.private < e.alloc);
        if e.dir {
            self.stat.dirs += 1
        } else {
            self.stat.files += 1
        }
        if e.regular && (e.nlink > 1 || e.refs > 1) {
            self.links.entry((e.dev, e.ino)).or_insert((0, e)).0 += 1;
        } else {
            self.stat.size += e.alloc;
            self.stat.freed += e.private;
        }
    }
    fn join(mut self, mut other: Self) -> Self {
        self.stat.merge(other.stat);
        if self.links.len() < other.links.len() {
            std::mem::swap(&mut self.links, &mut other.links)
        }
        for (k, (n, e)) in other.links {
            self.links.entry(k).or_insert((0, e)).0 += n
        }
        self
    }
    fn finish(mut self) -> Stats {
        for (_, (n, e)) in self.links {
            self.stat.size += e.alloc;
            if n < e.nlink {
                continue;
            }
            if e.refs > 1 {
                let f = self.streams.entry((e.dev, e.stream)).or_default();
                f.0 += 1;
                f.1 = f.1.max(e.refs);
                f.2 = f.2.max(e.alloc);
                f.3 += e.private;
            } else {
                self.stat.freed += e.private
            }
        }
        for (_, (seen, refs, alloc, private)) in self.streams {
            self.stat.freed += if seen >= refs {
                alloc.max(private)
            } else {
                private
            };
        }
        self.stat
    }
}

// Keep the fast Darwin bulk reader and the portable fallback identical for
// normal sizing and the optional inventory. Recurse only after the callback
// returns: Darwin reuses one scratch buffer per worker.
pub(crate) fn entries(
    dir: &Path,
    mut emit: impl FnMut(&std::ffi::OsStr, Entry),
) -> io::Result<u64> {
    #[cfg(target_os = "macos")]
    if crate::darwin::bulk(dir, &mut emit)? {
        return Ok(0);
    }
    let mut errors = 0;
    for child in fs::read_dir(dir)? {
        if crate::cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let Ok(child) = child else {
            errors += 1;
            continue;
        };
        let Ok(meta) = child.metadata() else {
            errors += 1;
            continue;
        };
        emit(&child.file_name(), Entry::from(&meta));
    }
    Ok(errors)
}

fn read_dir(dir: &Path, dev: u64, acc: &mut Acc, stack: &mut Vec<PathBuf>) -> io::Result<()> {
    // Detect bare repositories like SwiftPM's mirrors using the entries already
    // read for this directory. The cleanup guard checks again before removal.
    let (mut head, mut objects, mut refs) = (false, false, false);
    let errors = entries(dir, |name, e| {
        if e.dir && e.dev != dev {
            return;
        }
        if name == ".git" {
            acc.stat.checkout = true
        } else if e.dir {
            objects |= name == "objects";
            refs |= name == "refs";
        } else if e.regular && name == "HEAD" {
            head = true
        }
        if e.dir && !e.cloud {
            stack.push(dir.join(name))
        }
        acc.push(e);
    })?;
    acc.stat.checkout |= head && objects && refs;
    acc.stat.errors += errors;
    Ok(())
}
fn serial(root: PathBuf, dev: u64, acc: &mut Acc) {
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        if crate::cancelled() {
            return;
        }
        if read_dir(&dir, dev, acc, &mut stack).is_err() {
            acc.stat.errors += 1
        }
    }
}
// Split at a wide level when there are fewer trees than available workers.
// Rayon steals batches of subdirectories. No thread is spawned per folder.
fn split(root: PathBuf, dev: u64, depth: u8) -> Acc {
    let mut acc = Acc::default();
    let mut subdirs = Vec::new();
    if read_dir(&root, dev, &mut acc, &mut subdirs).is_err() {
        acc.stat.errors += 1
    }
    if subdirs.is_empty() || crate::cancelled() {
        return acc;
    }
    if subdirs.len() >= rayon::current_num_threads() || depth >= 4 {
        let children = subdirs
            .into_par_iter()
            .fold(Acc::default, |mut local, d| {
                serial(d, dev, &mut local);
                local
            })
            .reduce(Acc::default, Acc::join);
        acc.join(children)
    } else {
        acc.join(
            subdirs
                .into_par_iter()
                .map(|d| split(d, dev, depth + 1))
                .reduce(Acc::default, Acc::join),
        )
    }
}
pub fn measure(path: &Path, parallel: bool) -> io::Result<Stats> {
    if crate::cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let start = Instant::now();
    let m = path.symlink_metadata()?;
    let mut a = Acc::default();
    a.push(Entry::from(&m));
    if m.is_dir() && !dataless(&m) {
        if parallel && rayon::current_num_threads() > 1 {
            a = a.join(split(path.to_owned(), m.dev(), 0))
        } else {
            serial(path.to_owned(), m.dev(), &mut a)
        }
    }
    if crate::cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let s = a.finish();
    if std::env::var_os("LU_TRACE").is_some() {
        let limit = std::env::var("LU_TRACE_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(300);
        if start.elapsed().as_millis() >= limit {
            eprintln!(
                "[trace] walk {:?} {:?} {} files",
                start.elapsed(),
                path,
                s.files
            )
        }
    }
    Ok(s)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recognizes_bare_repositories_only_within_one_directory() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repositories/package");
        fs::create_dir_all(repo.join("objects")).unwrap();
        fs::create_dir_all(repo.join("refs")).unwrap();
        fs::write(root.path().join("HEAD"), "unrelated").unwrap();
        for parallel in [false, true] {
            assert!(!measure(root.path(), parallel).unwrap().checkout);
        }
        fs::write(repo.join("HEAD"), "ref: refs/heads/main").unwrap();
        for parallel in [false, true] {
            assert!(measure(root.path(), parallel).unwrap().checkout);
        }
    }

    #[test]
    fn links_and_shared_streams() {
        let mut a = Acc::default();
        let mut b = Acc::default();
        let e = Entry {
            regular: true,
            ino: 1,
            nlink: 2,
            alloc: 4096,
            private: 0,
            refs: 2,
            stream: 45,
            ..Default::default()
        };
        a.push(e);
        b.push(e);
        b.push(Entry {
            ino: 2,
            nlink: 1,
            ..e
        });
        let s = a.join(b).finish();
        assert_eq!((s.files, s.size, s.freed), (3, 8192, 4096));
        let mut partial = Acc::default();
        partial.push(e);
        assert_eq!(partial.finish().freed, 0);
    }
}
