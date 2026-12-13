//! Read-only acceleration for expensive home directories. Cleanup bypasses
//! this cache and remeasures the current targets before acting.
use std::{collections::BTreeSet, path::Path};
use unicode_normalization::UnicodeNormalization;
pub fn key(p: &Path) -> String {
    p.to_string_lossy().to_lowercase().nfc().collect()
}
fn changed(changes: &BTreeSet<String>, p: &Path) -> bool {
    if p.ancestors().any(|a| changes.contains(&key(a))) {
        return true;
    }
    let prefix = format!("{}/", key(p));
    changes
        .range(prefix.clone()..)
        .next()
        .is_some_and(|x| x.starts_with(&prefix))
}

#[cfg(target_os = "macos")]
pub mod apple {
    use super::*;
    use crate::{config, events, model::Stamp, state, walk::Stats};
    use serde::{Deserialize, Serialize};
    use std::{collections::HashMap, io::Read, path::PathBuf};
    // Older measurements only recognized .git entries, missing bare repositories.
    const MEASUREMENT_VERSION: u8 = 2;
    #[derive(Serialize, Deserialize)]
    pub struct Cache {
        measurement_version: u8,
        since: u64,
        uuid: [u8; 16],
        rows: HashMap<PathBuf, (Stats, Stamp)>,
    }
    impl Cache {
        pub fn load(home: &Path) -> Option<Self> {
            let (since, uuid) = events::snapshot(home)?;
            let dir = config::state(home);
            if !dir.starts_with(home) {
                return None;
            }
            let mut fresh = Self {
                measurement_version: MEASUREMENT_VERSION,
                since,
                uuid,
                rows: HashMap::new(),
            };
            let previous = || -> Option<HashMap<PathBuf, (Stats, Stamp)>> {
                state::private(&dir).ok()?;
                let file = state::open(&dir.join("sizes-rust-v1.json"), false).ok()?;
                let mut data = Vec::new();
                file.take(16 << 20).read_to_end(&mut data).ok()?;
                let mut old: Self = serde_json::from_slice(&data).ok()?;
                if old.measurement_version != MEASUREMENT_VERSION
                    || old.since == 0
                    || since < old.since
                    || old.uuid != uuid
                    || old.rows.is_empty()
                {
                    return None;
                }
                let changes = events::changes(&dir, old.since)?;
                if events::snapshot(home)?.1 != uuid {
                    return None;
                }
                old.rows
                    .retain(|p, _| p.starts_with(home) && !changed(&changes, p));
                Some(old.rows)
            };
            fresh.rows = previous().unwrap_or_default();
            Some(fresh)
        }
        pub fn get(&self, path: &Path, stamp: &Stamp) -> Option<Stats> {
            let (st, old) = self.rows.get(path)?;
            (old == stamp).then_some(*st)
        }
        pub fn save(
            mut self,
            home: &Path,
            stats: &HashMap<PathBuf, Result<(Stats, Stamp), String>>,
        ) {
            let Ok(m) = home.metadata() else { return };
            use std::os::unix::fs::MetadataExt;
            self.rows.clear();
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
                    self.rows.insert(p.clone(), (*st, stamp.clone()));
                }
            }
            if self.rows.is_empty() || crate::cancelled() {
                return;
            }
            if let Ok(v) = serde_json::to_value(self) {
                let _ = state::store(&config::state(home).join("sizes-rust-v1.json"), &v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalidates_ancestors_and_descendants() {
        let events = BTreeSet::from([
            key(Path::new("/Users/É/src/lib/new")),
            key(Path::new("/Users/B")),
        ]);
        assert!(changed(&events, Path::new("/users/E\u{301}/src")));
        assert!(changed(&events, Path::new("/Users/B/dir")));
        assert!(!changed(&events, Path::new("/Users/É/src/library")));
        assert!(!changed(&events, Path::new("/Users/Ben")));
    }
}
