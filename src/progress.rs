//! One scan, shared by Rayon workers and the terminal. Sample one path per
//! refresh so large directory walks never queue up work for the renderer.
use std::{
    collections::{BTreeMap, VecDeque},
    io::IsTerminal,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        Mutex,
    },
};

#[derive(Default)]
pub struct Progress {
    state: Option<Mutex<Snapshot>>,
    diagnostics: Mutex<Vec<String>>,
    sampled: AtomicBool,
    directories: AtomicUsize,
    completed: AtomicUsize,
}

#[derive(Default, Clone)]
pub struct Snapshot {
    pub tasks: BTreeMap<&'static str, Option<usize>>,
    pub recent: VecDeque<PathBuf>,
    pub directories: usize,
    pub total: Option<usize>,
    pub completed: usize,
    pub checking: bool,
}

impl Progress {
    pub fn new(enabled: bool) -> Self {
        Self {
            state: enabled.then(Mutex::default),
            ..Self::default()
        }
    }

    // stderr often shares the alternate screen with stdout. Preserve the
    // verbose summary for the shell, while redirected logs stay immediate.
    pub fn diagnostic(&self, message: String) {
        if self.state.is_some() && std::io::stderr().is_terminal() {
            self.diagnostics.lock().unwrap().push(message);
        } else {
            eprintln!("{message}");
        }
    }

    pub fn flush_diagnostics(&self) {
        for message in self.diagnostics.lock().unwrap().drain(..) {
            eprintln!("{message}");
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut frame = self.state.as_ref().unwrap().lock().unwrap().clone();
        frame.directories = self.directories.load(Relaxed);
        frame.completed = self.completed.load(Relaxed);
        self.sampled.store(false, Relaxed);
        frame
    }

    pub fn start(&self, task: &'static str) {
        if let Some(state) = &self.state {
            state.lock().unwrap().tasks.insert(task, None);
        }
    }

    pub fn finish(&self, task: &'static str, found: usize) {
        if let Some(state) = &self.state {
            if let Some(count) = state.lock().unwrap().tasks.get_mut(task) {
                *count = Some(found);
            }
        }
    }

    pub fn directory(&self, path: &Path) {
        if self.state.is_some() {
            self.directories.fetch_add(1, Relaxed);
            self.path(path);
        }
    }

    pub fn path(&self, path: &Path) {
        if let Some(state) = &self.state {
            if !self.sampled.load(Relaxed) && !self.sampled.swap(true, Relaxed) {
                let mut state = state.lock().unwrap();
                if state.recent.front().is_none_or(|last| last != path) {
                    state.recent.push_front(path.to_owned());
                    state.recent.truncate(3);
                }
            }
        }
    }

    pub fn measuring(&self, total: usize) {
        if let Some(state) = &self.state {
            state.lock().unwrap().total = Some(total);
            self.sampled.store(false, Relaxed);
        }
    }

    pub fn complete(&self) {
        if self.state.is_some() {
            self.completed.fetch_add(1, Relaxed);
        }
    }

    pub fn checking(&self) {
        if let Some(state) = &self.state {
            state.lock().unwrap().checking = true;
        }
    }
}
