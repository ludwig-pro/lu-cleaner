//! Read-only acceleration for expensive home directories. Cleanup bypasses
//! this cache and remeasures the current targets before acting.
use crate::{
    guard::{key, overlaps},
    model::{stamp, Stamp},
    walk::Stats,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, LazyLock,
    },
};

enum Changes {
    Events(BTreeSet<PathBuf>),
    Roots(Vec<PathBuf>),
}

impl Changes {
    fn new(events: BTreeSet<PathBuf>, rows: usize) -> Self {
        // Avoid walking a large replay for just a handful of candidate rows.
        if events.len() > rows.saturating_mul(32) {
            return Self::Events(events);
        }
        // Replay already sorted the folded paths by component. A changed parent
        // invalidates its entire subtree, so keep only disjoint roots for overlaps.
        let mut roots: Vec<_> = events.into_iter().collect();
        roots.dedup_by(|path, prev| path.starts_with(prev));
        Self::Roots(roots)
    }
}

fn changed(changes: &Changes, p: &Path) -> bool {
    let path = key(p);
    match changes {
        Changes::Roots(roots) => overlaps(roots, &path),
        Changes::Events(events) => {
            path.ancestors().any(|a| events.contains(a))
                || events
                    .range::<PathBuf, _>(&path..)
                    .next()
                    .is_some_and(|x| x.starts_with(&path))
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Cache {
    measurement_version: u8,
    since: u64,
    uuid: [u8; 16],
    rows: HashMap<PathBuf, (Stats, Stamp)>,
}

type Wait = Box<dyn FnOnce() -> Option<Changes> + Send + Sync>;

pub struct Lookup {
    cache: Cache,
    stop: Arc<AtomicBool>,
    changes: LazyLock<Option<Changes>, Wait>,
}

// Publish the candidate rows as soon as they are read. Only a matching
// candidate waits for the (potentially much longer) history replay. The same
// worker reads the file and validates the history, starting during discovery.
fn prefetch(
    load: impl FnOnce(mpsc::Sender<Cache>, &AtomicBool) -> Option<BTreeSet<PathBuf>> + Send + 'static,
) -> impl FnOnce() -> Option<Lookup> {
    let (send, ready) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let worker = std::thread::spawn(move || load(send, &flag));
    move || {
        let cache = ready.recv().ok()?;
        let rows = cache.rows.len();
        Some(Lookup {
            cache,
            stop: stop.clone(),
            changes: LazyLock::new(Box::new(move || {
                let events = worker.join().ok()??;
                (!stop.load(Ordering::Relaxed)).then(|| Changes::new(events, rows))
            })),
        })
    }
}

impl Lookup {
    pub fn get(&self, path: &Path, before: &Stamp) -> Option<Stats> {
        let (st, old) = self.cache.rows.get(path)?;
        if old != before || changed(self.changes.as_ref()?, path) {
            return None;
        }
        // History may have blocked since the caller read the root identity.
        (stamp(path).as_ref() == Some(before)).then_some(*st)
    }

    fn finish(self) -> Cache {
        // An unrelated scan never needs the history. Stop and join its
        // worker so the marker and native stream are released before exit.
        self.stop.store(true, Ordering::Relaxed);
        LazyLock::force(&self.changes);
        self.cache
    }
}

#[cfg(target_os = "macos")]
pub mod apple {
    use super::*;
    use crate::{config, events, state};
    use std::io::Read;
    // Older measurements only recognized .git entries, missing bare repositories.
    const MEASUREMENT_VERSION: u8 = 2;

    pub fn start(home: &Path) -> impl FnOnce() -> Option<Lookup> {
        let home = home.to_owned();
        prefetch(move |send, stop| {
            let (since, uuid) = events::snapshot(&home)?;
            let dir = config::state(&home);
            if !dir.starts_with(&home) {
                return None;
            }
            let previous = || -> Option<Cache> {
                state::private(&dir).ok()?;
                let file = state::open(&dir.join("sizes-rust-v1.json"), false).ok()?;
                let mut data = Vec::new();
                file.take(16 << 20).read_to_end(&mut data).ok()?;
                let mut old: Cache = serde_json::from_slice(&data).ok()?;
                if old.measurement_version != MEASUREMENT_VERSION
                    || old.since == 0
                    || since < old.since
                    || old.uuid != uuid
                {
                    return None;
                }
                old.rows.retain(|p, _| p.starts_with(&home));
                (!old.rows.is_empty()).then_some(old)
            };
            let old = previous();
            let from = old.as_ref().map(|v| v.since);
            send.send(Cache {
                measurement_version: MEASUREMENT_VERSION,
                since,
                uuid,
                rows: old.map(|v| v.rows).unwrap_or_default(),
            })
            .ok()?;
            let changes = events::changes(&dir, from?, stop)?;
            (events::snapshot(&home)?.1 == uuid).then_some(changes)
        })
    }

    impl Lookup {
        pub fn save(self, home: &Path, stats: &HashMap<PathBuf, Result<(Stats, Stamp), String>>) {
            let mut cache = self.finish();
            let Ok(m) = home.metadata() else { return };
            use std::os::unix::fs::MetadataExt;
            cache.rows.clear();
            for (p, r) in stats {
                let Ok((st, stamp)) = r else { continue };
                if st.files + st.dirs >= 512
                    && st.errors == 0
                    && !st.cloud
                    && !st.shared
                    && p.starts_with(home)
                    && stamp.dev == m.dev()
                    && p.to_str().is_some()
                {
                    cache.rows.insert(p.clone(), (*st, stamp.clone()));
                }
            }
            if cache.rows.is_empty() || crate::cancelled() {
                return;
            }
            let _ = state::store(&config::state(home).join("sizes-rust-v1.json"), &cache);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(path: &Path, id: Stamp) -> Cache {
        Cache {
            measurement_version: 2,
            since: 42,
            uuid: [1; 16],
            rows: HashMap::from([(path.to_owned(), (Stats::default(), id))]),
        }
    }

    #[test]
    fn unrelated_paths_and_mismatched_stamps_do_not_wait_for_history() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let id = stamp(dir).unwrap();
        let cache = snapshot(dir, id.clone());
        let (done, finished) = mpsc::channel();
        let ready = prefetch(move |send, stop| {
            send.send(cache).ok()?;
            // A timeout fails the test even if a lookup mistakenly blocks.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !stop.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
                std::thread::park_timeout(std::time::Duration::from_millis(1));
            }
            done.send(stop.load(Ordering::Relaxed)).ok()?;
            None
        });
        let lookup = ready().unwrap();
        assert!(lookup.get(&dir.join("unrelated"), &id).is_none());
        let other = Stamp {
            ino: id.ino + 1,
            ..id
        };
        assert!(lookup.get(dir, &other).is_none());
        lookup.finish();
        assert!(finished.try_recv().unwrap());
    }

    #[test]
    fn cache_hits_require_complete_history_and_the_live_root_stamp() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tree");
        std::fs::create_dir(&dir).unwrap();
        let id = stamp(&dir).unwrap();
        for (changes, hit) in [
            (None, false),
            (Some(BTreeSet::from([key(&dir.join("child/file"))])), false),
            (
                Some(BTreeSet::from([key(&tmp.path().join("sibling"))])),
                true,
            ),
        ] {
            let cache = snapshot(&dir, id.clone());
            let ready = prefetch(move |send, _| {
                send.send(cache).ok()?;
                changes
            });
            let lookup = ready().unwrap();
            rayon::scope(|s| {
                for _ in 0..8 {
                    s.spawn(|_| assert_eq!(lookup.get(&dir, &id).is_some(), hit));
                }
            });
            lookup.finish();
        }
        let cache = snapshot(&dir, id.clone());
        let ready = prefetch(move |send, _| {
            send.send(cache).ok()?;
            Some(BTreeSet::new())
        });
        let lookup = ready().unwrap();
        std::fs::rename(&dir, tmp.path().join("old")).unwrap();
        std::fs::create_dir(&dir).unwrap();
        assert!(lookup.get(&dir, &id).is_none());
        lookup.finish();
    }

    #[test]
    fn change_roots_match_all_related_events() {
        // A nested event could otherwise hide a changed ancestor from the
        // predecessor check. Exercise every subset, including empty history.
        let paths = [
            "/Users/É",
            "/users/e\u{301}/a",
            "/Users/É/a/file",
            "/Users/É/B",
            "/Users/É-2",
            "/Users/B/src",
            "/Users/Ben",
            "/",
        ];
        for mask in 0..1 << paths.len() {
            let events: BTreeSet<_> = paths
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, p)| key(Path::new(p)))
                .collect();
            let roots = Changes::new(events.clone(), 1);
            let sparse = Changes::Events(events.clone());
            for p in paths
                .into_iter()
                .chain(["/users", "/USERS/E\u{301}/z", "/Users/B", "/tmp"])
            {
                let path = Path::new(p);
                let folded = key(path);
                let expected = events
                    .iter()
                    .any(|e| folded.starts_with(e) || e.starts_with(&folded));
                assert_eq!(changed(&roots, path), expected, "{p} with {events:?}");
                assert_eq!(changed(&sparse, path), expected, "{p} with {events:?}");
            }
        }
    }

    #[test]
    fn invalidates_ancestors_and_descendants() {
        let events = Changes::new(
            BTreeSet::from([
                key(Path::new("/Users/É/src/lib/new")),
                key(Path::new("/Users/B")),
            ]),
            1,
        );
        assert!(changed(&events, Path::new("/users/E\u{301}/src")));
        assert!(changed(&events, Path::new("/Users/B/dir")));
        assert!(!changed(&events, Path::new("/Users/É/src/library")));
        assert!(!changed(&events, Path::new("/Users/Ben")));
    }
}
