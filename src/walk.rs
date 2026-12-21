//! Bounded sizing. Keep the hot counters local and only allocate a table for
//! inodes with more than one link or a shared APFS data stream.
use crate::model::{stamp, stamp_from, Stamp};
use rayon::prelude::*;
use std::{
    collections::HashMap,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::OnceLock,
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
    fn finish(&self) -> Stats {
        let mut stat = self.stat;
        let mut streams = HashMap::<_, (u32, u32, u64, u64)>::new();
        for &(n, e) in self.links.values() {
            stat.size += e.alloc;
            if n < e.nlink {
                continue;
            }
            if e.refs > 1 {
                let f = streams.entry((e.dev, e.stream)).or_default();
                f.0 += 1;
                f.1 = f.1.max(e.refs);
                f.2 = f.2.max(e.alloc);
                f.3 += e.private;
            } else {
                stat.freed += e.private
            }
        }
        for (seen, refs, alloc, private) in streams.into_values() {
            stat.freed += if seen >= refs {
                alloc.max(private)
            } else {
                private
            };
        }
        stat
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
    let inspect = |child: io::Result<fs::DirEntry>| {
        let child = child.ok()?;
        let meta = child.metadata().ok()?;
        Some((child.file_name(), Entry::from(&meta)))
    };
    let mut accept = |result: Option<(std::ffi::OsString, Entry)>| {
        if let Some((name, entry)) = result {
            emit(&name, entry);
        } else {
            errors += 1
        }
    };
    let mut children = fs::read_dir(dir)?;
    // Small directories need no batch buffers. For a flat directory the
    // portable reader has no subtrees to divide, so stat bounded batches
    // in parallel and feed the same callback in directory order.
    let serial = if rayon::current_num_threads() == 1 {
        usize::MAX
    } else {
        512
    };
    for child in children.by_ref().take(serial) {
        if crate::cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        accept(inspect(child));
    }
    let mut batch = Vec::new();
    let mut stats = Vec::new();
    while let Some(first) = children.next() {
        if crate::cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        batch.push(first);
        batch.extend(
            children
                .by_ref()
                .take(4095)
                .take_while(|_| !crate::cancelled()),
        );
        batch
            .par_drain(..)
            .map(|entry| {
                if crate::cancelled() {
                    None
                } else {
                    inspect(entry)
                }
            })
            .collect_into_vec(&mut stats);
        if crate::cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        for result in stats.drain(..) {
            accept(result);
        }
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

type Measurement = Result<(Stats, Stamp), String>;
type Nested = HashMap<PathBuf, OnceLock<Measurement>>;

fn split_budget() -> usize {
    match rayon::current_num_threads() {
        1 => 1,
        n => 4 * n.next_power_of_two(),
    }
}

fn verified(path: &Path, before: Option<Stamp>, stats: Stats) -> Measurement {
    match before {
        Some(id) if stamp(path).as_ref() == Some(&id) => Ok((stats, id)),
        _ => Err("target changed during scan".into()),
    }
}

// A single long tail (often node_modules or a package store) can dominate
// even when there are many targets. Divide pending directories, not depth:
// a single-child chain costs no tasks or recursion. Bound the number of
// splits per tree and keep a local accumulator for each batch.
fn visit(
    progress: &crate::progress::Progress,
    mut stack: Vec<PathBuf>,
    dev: u64,
    budget: usize,
    nested: Option<&Nested>,
) -> Acc {
    let mut acc = Acc::default();
    while !stack.is_empty() && !crate::cancelled() {
        if budget > 1 && stack.len() > 1 {
            let other = stack.split_off(stack.len() / 2);
            let (left, right) = rayon::join(
                || visit(progress, stack, dev, budget / 2, nested),
                || visit(progress, other, dev, budget / 2, nested),
            );
            return acc.join(left).join(right);
        }
        let dir = stack.pop().unwrap();
        progress.directory(&dir);
        if let Some(slot) = nested.and_then(|targets| targets.get(&dir)) {
            // The parent already charged the directory entry. For the child,
            // use its own root stat, just like an independent measurement.
            let Ok(m) = dir.symlink_metadata() else {
                acc.stat.errors += 1;
                continue;
            };
            if !m.is_dir() || dataless(&m) || m.dev() != dev {
                acc.stat.errors += 1;
                continue;
            }
            let subtree = visit(progress, vec![dir.clone()], dev, split_budget(), None);
            let mut root = Acc::default();
            root.push(Entry::from(&m));
            root.stat.merge(subtree.finish());
            let _ = slot.set(verified(&dir, stamp_from(&m), root.stat));
            // Join raw inode counts, not the child's finalized totals: a
            // hardlink or an APFS stream may also occur outside this child.
            acc = acc.join(subtree);
        } else if read_dir(&dir, dev, &mut acc, &mut stack).is_err() {
            acc.stat.errors += 1
        }
    }
    acc
}
pub fn measure(path: &Path) -> io::Result<Stats> {
    let m = path.symlink_metadata()?;
    measure_from(path, &m, None, &Default::default())
}

fn measure_from(
    path: &Path,
    m: &fs::Metadata,
    nested: Option<&Nested>,
    progress: &crate::progress::Progress,
) -> io::Result<Stats> {
    if crate::cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let start = Instant::now();
    let mut a = Acc::default();
    a.push(Entry::from(m));
    if m.is_dir() && !dataless(m) {
        a = a.join(visit(
            progress,
            vec![path.to_owned()],
            m.dev(),
            split_budget(),
            nested,
        ));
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

// Only the scan shares walks. Verification measures each target afresh.
pub fn measure_all(
    mut paths: Vec<PathBuf>,
    progress: &crate::progress::Progress,
    cached: impl Fn(&Path, &Stamp) -> Option<Stats> + Sync,
) -> HashMap<PathBuf, Measurement> {
    paths.sort_unstable();
    paths.dedup();
    progress.measuring(paths.len());
    let mut roots: Vec<(PathBuf, bool)> = Vec::new();
    let mut nested = Nested::new();
    for path in paths {
        match roots.last_mut() {
            Some((parent, has_children)) if path.starts_with(parent.as_path()) => {
                *has_children = true;
                nested.insert(path, OnceLock::new());
            }
            _ => roots.push((path, false)),
        }
    }
    let measure = |path: &Path, children: Option<&Nested>| {
        if crate::cancelled() {
            return Err("interrupted".into());
        }
        progress.path(path);
        let m = path.symlink_metadata().map_err(|e| e.to_string())?;
        let before = stamp_from(&m);
        if let Some(id) = &before {
            if let Some(stats) = cached(path, id) {
                return Ok((stats, id.clone()));
            }
        }
        let stats = measure_from(path, &m, children, progress).map_err(|e| e.to_string())?;
        verified(path, before, stats)
    };
    let mut results: HashMap<_, _> = roots
        .into_par_iter()
        .map(|(p, has_children)| {
            let result = measure(&p, has_children.then_some(&nested));
            progress.complete();
            (p, result)
        })
        .collect();
    // Cached parents, deeper nesting, file targets and unvisited branches
    // still require an independent measurement (or a validated cache hit).
    results.par_extend(nested.into_par_iter().map(|(p, slot)| {
        let result = slot.into_inner().unwrap_or_else(|| measure(&p, None));
        progress.complete();
        (p, result)
    }));
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_targets_keep_separate_link_counts_and_fall_back_on_parent_cache_hits() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("worktree");
        let child = parent.join("node_modules");
        let inner = child.join("pkg");
        fs::create_dir_all(&inner).unwrap();
        let f = inner.join("file");
        fs::write(&f, [1; 8192]).unwrap();
        fs::hard_link(&f, parent.join("another-link")).unwrap();
        fs::write(parent.join(".git"), b"gitdir: elsewhere").unwrap();
        let paths = vec![child.clone(), inner, parent.clone(), f, child.clone()];
        let independent = measure(&parent).unwrap();
        for hit in [false, true] {
            let progress = crate::progress::Progress::new(true);
            let results = measure_all(paths.clone(), &progress, |p, _| {
                (hit && p == parent).then_some(independent)
            });
            assert_eq!(results.len(), 4);
            let frame = progress.snapshot();
            assert_eq!(frame.total, Some(4));
            assert_eq!(frame.completed, 4);
            for path in &paths {
                let expected = (measure(path).unwrap(), stamp(path).unwrap());
                assert_eq!(results[path].as_ref().unwrap(), &expected);
            }
        }
    }

    #[test]
    fn split_walk_matches_one_worker_across_directory_boundaries() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = tmp.path().join("tree");
        let base = tree.join("a/b/c/d/e/f/wide");
        for i in 0..64 {
            let p = base.join(i.to_string());
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("file"), b"content").unwrap();
        }
        fs::hard_link(base.join("0/file"), base.join("63/alias")).unwrap();
        fs::hard_link(base.join("1/file"), tmp.path().join("outside")).unwrap();
        std::os::unix::fs::symlink(".", base.join("3/cycle")).unwrap();
        fs::write(base.join("4/.git"), b"gitdir: elsewhere").unwrap();
        // Cross the portable reader's threshold within one directory.
        for i in 0..600 {
            fs::write(base.join(format!("flat-{i}")), b"flat").unwrap();
        }
        let run = |n| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(n)
                .build()
                .unwrap()
                .install(|| measure(&tree).unwrap())
        };
        let expected = run(1);
        assert_eq!(expected.files, 667);
        assert!(expected.checkout && expected.shared);
        for n in [2, 4, 8] {
            assert_eq!(run(n), expected);
        }
    }

    #[test]
    fn recognizes_bare_repositories_only_within_one_directory() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repositories/package");
        fs::create_dir_all(repo.join("objects")).unwrap();
        fs::create_dir_all(repo.join("refs")).unwrap();
        fs::write(root.path().join("HEAD"), "unrelated").unwrap();
        assert!(!measure(root.path()).unwrap().checkout);
        fs::write(repo.join("HEAD"), "ref: refs/heads/main").unwrap();
        assert!(measure(root.path()).unwrap().checkout);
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
