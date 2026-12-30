//! Read-only duplicate detection. Only equal-length files with matching
//! samples need a full pass. Never infer reclaimable space from logical size.
use super::Finding;
use crate::{guard::no_links, walk::dataless};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs::{File, Metadata},
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const SAMPLE: u64 = 8192;
const SMALL: u64 = 3 * SAMPLE;
// The extra 16 KiB is at most 0.2% of the file at this threshold.
const REFINE_MIN: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Pass {
    Sample,
    Interior,
    Full,
}

// A worker can hash many small groups. Reuse one buffer across jobs.
thread_local! { static BUF: RefCell<Vec<u8>> = RefCell::new(vec![0; 256 * 1024]); }

struct Candidate<'a> {
    path: &'a Path,
    meta: Metadata,
}

impl Candidate<'_> {
    fn matches(&self, m: &Metadata) -> bool {
        let old = &self.meta;
        m.is_file()
            && !dataless(m)
            && m.dev() == old.dev()
            && m.ino() == old.ino()
            && m.len() == old.len()
            && m.mtime() == old.mtime()
            && m.mtime_nsec() == old.mtime_nsec()
            && m.ctime() == old.ctime()
            && m.ctime_nsec() == old.ctime_nsec()
    }

    fn unchanged(&self) -> bool {
        self.path.symlink_metadata().is_ok_and(|m| self.matches(&m))
    }

    fn digest(&self, pass: Pass) -> Option<[u8; 32]> {
        BUF.with_borrow_mut(|buf| self.digest_into(pass, buf))
    }

    fn digest_into(&self, pass: Pass, buf: &mut [u8]) -> Option<[u8; 32]> {
        if crate::cancelled()
            || (!matches!(pass, Pass::Sample) && !no_links(self.path))
            || !self.unchanged()
        {
            return None;
        }
        #[cfg(target_os = "macos")]
        let flags = libc::O_NOFOLLOW_ANY;
        #[cfg(not(target_os = "macos"))]
        let flags = libc::O_NOFOLLOW;
        let file = File::options()
            .read(true)
            .custom_flags(flags | libc::O_NONBLOCK)
            .open(self.path)
            .ok()?;
        if !self.matches(&file.metadata().ok()?) {
            return None;
        }
        let mut hash = Sha256::new();
        let len = self.meta.len();
        let offsets: &[u64] = match pass {
            Pass::Sample if len > SMALL => &[0, (len - SAMPLE) / 2, len - SAMPLE],
            Pass::Interior if len >= REFINE_MIN => &[len / 4, len - len / 4 - SAMPLE],
            _ => &[],
        };
        if !offsets.is_empty() {
            for &offset in offsets {
                let part = &mut buf[..SAMPLE as usize];
                file.read_exact_at(part, offset).ok()?;
                hash.update(part);
            }
        } else {
            let mut offset = 0;
            while offset < len {
                if crate::cancelled() {
                    return None;
                }
                let n = (len - offset).min(buf.len() as u64) as usize;
                file.read_exact_at(&mut buf[..n], offset).ok()?;
                hash.update(&buf[..n]);
                offset += n as u64;
            }
        }
        (self.matches(&file.metadata().ok()?) && self.unchanged()).then(|| hash.finalize().into())
    }
}

// Many files never need a second visit. Share their directory until we
// know which logical lengths repeat, then expand only the matching groups.
pub(super) enum Pending {
    Full(PathBuf),
    Shared(std::sync::Arc<PathBuf>, Box<str>),
}

impl Pending {
    fn expand(&mut self) {
        if let Self::Shared(parent, name) = self {
            let mut path = PathBuf::with_capacity(parent.as_os_str().len() + name.len() + 1);
            path.push(parent.as_path());
            path.push(name.as_ref());
            *self = Self::Full(path);
        }
    }

    fn path(&self) -> &Path {
        match self {
            Self::Full(path) => path,
            Self::Shared(..) => unreachable!("expanded before comparing paths"),
        }
    }
}

pub(super) fn find(mut candidates: Vec<(Pending, u64)>, unreadable: &mut u64) -> Vec<Finding> {
    if candidates.len() < 2 || crate::cancelled() {
        return Vec::new();
    }
    candidates.sort_unstable_by_key(|c| c.1);
    let groups: Vec<_> = candidates
        .par_chunk_by_mut(|a, b| a.1 == b.1)
        .filter(|g| g.len() > 1 && g[0].1 != 0)
        .map(|group| {
            let mut errors = 0;
            for (pending, _) in group.iter_mut() {
                if crate::cancelled() {
                    return (Vec::new(), 0);
                }
                pending.expand();
            }
            group.sort_unstable_by(|a, b| a.0.path().cmp(b.0.path()));
            let hits = find_group(group, &mut errors);
            (hits, errors)
        })
        .collect();
    let mut out = Vec::new();
    for (hits, errors) in groups {
        *unreadable += errors;
        out.extend(hits);
    }
    out
}

fn find_group(group: &[(Pending, u64)], unreadable: &mut u64) -> Vec<Finding> {
    let mut out = Vec::new();
    let len = group[0].1;
    // Alias paths are in lexical order. Probe only the first readable
    // alias for each inode, even when other inodes are sampled in parallel.
    let mut inodes = HashMap::<_, Vec<_>>::new();
    for (pending, _) in group {
        let path = pending.path();
        if crate::cancelled() {
            return out;
        }
        let Ok(meta) = path.symlink_metadata() else {
            *unreadable += 1;
            continue;
        };
        if meta.is_file() && !dataless(&meta) && !path.extension().is_some_and(|s| s == "icloud") {
            inodes
                .entry((meta.dev(), meta.ino()))
                .or_insert_with(|| Vec::with_capacity(1))
                .push(Candidate { path, meta });
        }
    }
    let sampled: Vec<_> = inodes
        .into_par_iter()
        .map(|(_, aliases)| {
            let mut errors = 0;
            for file in aliases {
                if crate::cancelled() {
                    break;
                }
                if !no_links(file.path) {
                    continue;
                }
                if file.meta.len() == len {
                    if let Some(hash) = file.digest(Pass::Sample) {
                        return (Some((hash, file)), errors);
                    }
                }
                errors += 1;
            }
            (None, errors)
        })
        .collect();
    let mut samples = HashMap::<_, Vec<_>>::new();
    for (result, errors) in sampled {
        *unreadable += errors;
        if let Some((key, file)) = result {
            samples
                .entry(key)
                .or_insert_with(|| Vec::with_capacity(1))
                .push(file);
        }
    }
    for (sample, mut files) in samples {
        if files.len() < 2 {
            continue;
        }
        if len >= REFINE_MIN {
            files = refine(files, unreadable);
        }
        // Preserve the first unchanged original independently of hash order.
        files.sort_unstable_by_key(|f| f.path);
        let verified: Vec<_> = files
            .into_par_iter()
            .map(|file| {
                let hash = if len <= SMALL {
                    Some(sample)
                } else {
                    file.digest(Pass::Full)
                };
                (file, hash)
            })
            .collect();
        let mut originals: HashMap<_, Candidate<'_>> = HashMap::new();
        for (file, hash) in verified {
            if crate::cancelled() {
                return out;
            }
            let Some(key) = hash else {
                *unreadable += 1;
                continue;
            };
            if !file.unchanged() {
                *unreadable += 1;
                continue;
            }
            if let Some(reference) = originals.get(&key) {
                if !reference.unchanged() {
                    *unreadable += 1;
                    originals.insert(key, file);
                    continue;
                }
                out.push(Finding {
                    kind: "duplicate".into(),
                    path: file.path.to_owned(),
                    size: file.meta.blocks().saturating_mul(512),
                    note: format!(
                        "Same SHA-256 as {}. APFS blocks may be shared.",
                        crate::safe(&reference.path.to_string_lossy())
                    ),
                });
            } else {
                originals.insert(key, file);
            }
        }
    }
    out
}

// Shared headers and padding can hide differences from the initial sample.
// Keep only files with a possible peer. Every survivor still needs a full hash.
fn refine<'a>(files: Vec<Candidate<'a>>, unreadable: &mut u64) -> Vec<Candidate<'a>> {
    let checked: Vec<_> = files
        .into_par_iter()
        .map(|file| (file.digest(Pass::Interior), file))
        .collect();
    let mut groups = HashMap::<_, Vec<_>>::new();
    for (sample, file) in checked {
        if let Some(key) = sample {
            groups.entry(key).or_default().push(file);
        } else {
            *unreadable += 1;
        }
    }
    groups
        .into_values()
        .filter(|g| g.len() > 1)
        .flatten()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    fn find(paths: Vec<(PathBuf, u64)>, errors: &mut u64) -> Vec<Finding> {
        super::find(
            paths
                .into_iter()
                .map(|(p, n)| (Pending::Full(p), n))
                .collect(),
            errors,
        )
    }

    #[test]
    fn restores_shared_paths_before_selecting_the_original() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let parent = std::sync::Arc::new(dir.join("nested"));
        fs::create_dir(parent.as_path()).unwrap();
        let first = parent.join("a");
        let copy = dir.join("z");
        fs::write(&first, b"abc").unwrap();
        fs::hard_link(&first, parent.join("b")).unwrap();
        fs::write(&copy, b"abc").unwrap();
        let mut errors = 0;
        let hits = super::find(
            vec![
                (Pending::Full(copy.clone()), 3),
                (Pending::Shared(parent.clone(), "b".into()), 3),
                (Pending::Shared(parent.clone(), "missing".into()), 6),
                (Pending::Shared(parent, "a".into()), 3),
            ],
            &mut errors,
        );
        assert_eq!(errors, 0);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, copy);
        assert!(hits[0].note.contains(first.to_str().unwrap()));
    }

    #[test]
    fn reports_distinct_copies_only_and_ignores_links() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let a = dir.join("a");
        let b = dir.join("b");
        let c = dir.join("c");
        let hard = dir.join("hard");
        let sym = dir.join("sym");
        let alias = dir.join("alias");
        let placeholder = dir.join(".copy.icloud");
        for path in [&a, &b, &c, &placeholder] {
            fs::write(path, b"abc").unwrap();
        }
        fs::hard_link(&a, &hard).unwrap();
        symlink(&a, &sym).unwrap();
        symlink(&dir, &alias).unwrap();
        let mut errors = 0;
        let hits = find(
            vec![
                (c.clone(), 3),
                (sym, 3),
                (placeholder, 3),
                (hard, 3),
                (a.clone(), 3),
                (b.clone(), 3),
                (b.clone(), 3),
            ],
            &mut errors,
        );
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].kind, "duplicate");
        assert_eq!(hits[0].path, b);
        assert_eq!(hits[1].path, c);
        assert_eq!(hits[0].size, b.metadata().unwrap().blocks() * 512);
        assert!(hits[0].note.contains(a.to_str().unwrap()));
        assert!(find(vec![(a, 3), (alias.join("b"), 3)], &mut errors).is_empty());
        assert_eq!(errors, 0);
    }

    #[test]
    fn confirms_sample_matches_by_reading_the_unsampled_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let a = dir.join("a");
        let b = dir.join("b");
        let c = dir.join("c");
        let mut bytes = vec![7; 600_001];
        let len = bytes.len() as u64;
        fs::write(&a, &bytes).unwrap();
        fs::write(&b, &bytes).unwrap();
        bytes[400_000] = 8;
        fs::write(&c, &bytes).unwrap();
        let mut errors = 0;
        let hits = find(vec![(c, len), (b.clone(), len), (a, len)], &mut errors);
        assert_eq!(errors, 0);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, b);
    }

    #[test]
    fn refines_large_matches_and_still_verifies_unsampled_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let len = REFINE_MIN + 1;
        let paths = ["a", "b", "c", "d", "e"].map(|name| dir.join(name));
        let offsets = [
            None,
            None,
            Some(len / 4),
            Some(len - len / 4 - 1),
            Some(len / 8),
        ];
        let mut files = Vec::new();
        for (path, offset) in paths.iter().zip(offsets) {
            let file = File::create(path).unwrap();
            file.set_len(len).unwrap();
            if let Some(offset) = offset {
                file.write_all_at(&[1], offset).unwrap();
            }
            files.push(Candidate {
                path,
                meta: file.metadata().unwrap(),
            });
        }

        let mut errors = 0;
        let mut retained: Vec<_> = refine(files, &mut errors)
            .into_iter()
            .map(|f| f.path)
            .collect();
        retained.sort_unstable();
        assert_eq!(retained, [&paths[0], &paths[1], &paths[4]]);
        let hits = find(
            paths.iter().map(|p| (p.clone(), len)).collect(),
            &mut errors,
        );
        assert_eq!(errors, 0);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, paths[1]);
        assert!(hits[0].note.contains(paths[0].to_str().unwrap()));
    }

    #[test]
    fn rejects_replacement_between_sample_and_full_read() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let a = dir.join("a");
        let b = dir.join("b");
        fs::write(&a, b"abc").unwrap();
        let old = Candidate {
            path: &a,
            meta: a.metadata().unwrap(),
        };
        fs::write(&b, b"def").unwrap();
        fs::rename(&b, &a).unwrap();
        assert!(old.digest(Pass::Interior).is_none());
        assert!(old.digest(Pass::Full).is_none());
        fs::write(&b, b"def").unwrap();
        let mut errors = 1;
        assert!(find(vec![(a, 9), (b, 9), (dir.join("missing"), 9)], &mut errors).is_empty());
        assert_eq!(errors, 4);
    }
}
