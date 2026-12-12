//! Read-only duplicate detection. Only equal-length files with matching
//! samples need a full pass. Never infer reclaimable space from logical size.
use super::Finding;
use crate::{guard::no_links, walk::dataless};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{File, Metadata},
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const SAMPLE: u64 = 8192;
const SMALL: u64 = 3 * SAMPLE;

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

    fn digest(&self, sample: bool, buf: &mut [u8]) -> Option<[u8; 32]> {
        if crate::cancelled() || (!sample && !no_links(self.path)) || !self.unchanged() {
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
        if sample && len > SMALL {
            for offset in [0, (len - SAMPLE) / 2, len - SAMPLE] {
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

pub(super) fn find(mut candidates: Vec<(PathBuf, u64)>, unreadable: &mut u64) -> Vec<Finding> {
    if candidates.len() < 2 || crate::cancelled() {
        return Vec::new();
    }
    candidates.sort_unstable_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let mut out = Vec::new();
    let mut buf = vec![0; 256 * 1024];
    for group in candidates.chunk_by(|a, b| a.1 == b.1) {
        if crate::cancelled() {
            break;
        }
        if group.len() < 2 || group[0].1 == 0 {
            continue;
        }
        let mut seen = HashSet::new();
        let mut samples: HashMap<_, Vec<_>> = HashMap::new();
        for (path, len) in group {
            if crate::cancelled() {
                return out;
            }
            let Ok(meta) = path.symlink_metadata() else {
                *unreadable += 1;
                continue;
            };
            if !meta.is_file() || dataless(&meta) || path.extension().is_some_and(|s| s == "icloud")
            {
                continue;
            }
            let id = (meta.dev(), meta.ino());
            if seen.contains(&id) || !no_links(path) {
                continue;
            }
            if meta.len() != *len {
                *unreadable += 1;
                continue;
            }
            let file = Candidate { path, meta };
            if let Some(key) = file.digest(true, &mut buf) {
                seen.insert(id);
                samples.entry(key).or_default().push(file);
            } else if !crate::cancelled() {
                *unreadable += 1;
            }
        }
        for (sample, files) in samples {
            if files.len() < 2 {
                continue;
            }
            let mut originals: HashMap<_, Candidate<'_>> = HashMap::new();
            for file in files {
                if crate::cancelled() {
                    return out;
                }
                let key = if file.meta.len() <= SMALL {
                    sample // The sample already covered the entire file.
                } else if let Some(key) = file.digest(false, &mut buf) {
                    key
                } else {
                    if !crate::cancelled() {
                        *unreadable += 1;
                    }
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
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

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
        assert!(old.digest(false, &mut [0; 3]).is_none());
        fs::write(&b, b"def").unwrap();
        let mut errors = 1;
        assert!(find(vec![(a, 9), (b, 9), (dir.join("missing"), 9)], &mut errors).is_empty());
        assert_eq!(errors, 4);
    }
}
