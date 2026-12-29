//! Batch read-only Git evidence within one checkout. Cleanup always asks Git
//! again for its individual target, including current worktree registration.
use crate::system::{git, git_ignored, git_is_ignored};
use anyhow::{ensure, Context, Result};
use rayon::prelude::*;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Status {
    Tracked,
    Ignored,
    Untracked,
    Unknown,
}

pub(super) fn single(repo: &Path, path: &Path) -> Result<Status> {
    let rel = path
        .strip_prefix(repo)?
        .to_str()
        .context("non-UTF8 git path")?;
    if !git(repo, &["ls-files", "-z", "--cached", "--", rel])?.is_empty() {
        return Ok(Status::Tracked);
    }
    Ok(if git_is_ignored(repo, rel) {
        Status::Ignored
    } else {
        Status::Untracked
    })
}

fn batch(repo: &Path, paths: &[&Path]) -> Result<Vec<Status>> {
    let names = paths
        .iter()
        .map(|p| p.strip_prefix(repo)?.to_str().context("non-UTF8 git path"))
        .collect::<Result<Vec<_>>>()?;
    let mut args = vec!["ls-files", "-z", "--cached", "--"];
    args.extend_from_slice(&names);
    let tracked = git(repo, &args)?;
    let positions: HashMap<_, _> = names
        .iter()
        .enumerate()
        .map(|(i, name)| (Path::new(name), i))
        .collect();
    let mut states = vec![Status::Untracked; paths.len()];
    for file in tracked.split_terminator('\0') {
        // Match whole components, including a tracked entry at the candidate
        // itself. Tracked content wins even if a .gitignore rule also matches.
        let mut matched = false;
        for parent in Path::new(file).ancestors() {
            if let Some(&i) = positions.get(parent) {
                matched = true;
                states[i] = Status::Tracked;
            }
        }
        ensure!(matched, "unexpected Git index path");
    }
    if states.iter().all(|s| *s == Status::Tracked) {
        return Ok(states);
    }
    let ignored = git_ignored(repo, &names)?;
    for path in ignored.split_terminator('\0') {
        let i = positions
            .get(Path::new(path))
            .context("unexpected git ignore path")?;
        if states[*i] != Status::Tracked {
            states[*i] = Status::Ignored;
        }
    }
    Ok(states)
}

pub(super) type Index = HashMap<PathBuf, HashMap<PathBuf, Status>>;

pub(super) fn check<'a>(candidates: impl Iterator<Item = (&'a Path, &'a Path, bool)>) -> Index {
    let mut repos = HashMap::<_, (Vec<_>, bool)>::new();
    for (repo, path, needed) in candidates {
        let (paths, probe) = repos.entry(repo).or_default();
        paths.push(path);
        *probe |= needed;
    }
    // Preserve the original batches (including fallback behavior) whenever
    // even one candidate needs Git evidence in this repository.
    repos
        .into_par_iter()
        .filter(|(_, (_, probe))| *probe)
        .map(|(repo, (mut paths, _))| {
            paths.sort_unstable();
            paths.dedup();
            let mut out = HashMap::with_capacity(paths.len());
            let mut remaining = paths.as_slice();
            while !remaining.is_empty() && !crate::cancelled() {
                // Bound argv as well as the number of literal Git pathspecs.
                let mut bytes = 0;
                let count = remaining
                    .iter()
                    .take(512)
                    .take_while(|p| {
                        bytes += p.as_os_str().len() + 1;
                        bytes <= 64 * 1024
                    })
                    .count()
                    .max(1);
                let (chunk, rest) = remaining.split_at(count);
                remaining = rest;
                if chunk.len() > 1 {
                    if let Ok(states) = batch(repo, chunk) {
                        out.extend(
                            chunk
                                .iter()
                                .zip(states)
                                .map(|(&p, state)| (p.to_owned(), state)),
                        );
                        continue;
                    }
                }
                // Use the direct probe for a single candidate or when Git
                // rejects the batch (e.g. a pathspec or output limit).
                for &p in chunk {
                    if crate::cancelled() {
                        break;
                    }
                    let state = single(repo, p).unwrap_or(Status::Unknown);
                    out.insert(p.to_owned(), state);
                }
            }
            (repo.to_owned(), out)
        })
        .collect()
}
