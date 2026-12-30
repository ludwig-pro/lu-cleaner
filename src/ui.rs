mod terminal;
mod view;

use crate::{
    cli::{Cli, Risk},
    config::{Settings, CATEGORIES},
    model::{total, Item},
    scan::Report,
};
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};
use terminal::Screen;

fn key() -> Result<KeyCode> {
    loop {
        if let Some(k) = poll_key()? {
            return Ok(k);
        }
    }
}

fn poll_key() -> Result<Option<KeyCode>> {
    loop {
        if crate::cancelled() {
            return Ok(Some(KeyCode::Esc));
        }
        // The use-dev-tty backend returns on timeout even at EOF. Check
        // for disconnect before acting on any buffered key, including Enter.
        // The backend truncates its remaining timeout to milliseconds.
        // Leave 10 µs for setup so an idle wait sleeps for 100 ms
        // without spinning through the last millisecond.
        let ready = event::poll(Duration::from_micros(100_010));
        input_ready()?;
        if crate::cancelled() {
            return Ok(Some(KeyCode::Esc));
        }
        if !ready? {
            return Ok(None);
        }
        match event::read()? {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
                    crate::SIGNAL
                        .store(libc::SIGINT as usize, std::sync::atomic::Ordering::Relaxed);
                    return Ok(Some(KeyCode::Esc));
                }
                return Ok(Some(k.code));
            }
            Event::Resize(..) => return Ok(Some(KeyCode::Null)),
            _ => {}
        }
    }
}

fn input_ready() -> Result<bool> {
    use std::io;

    let mut fd = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    while !crate::cancelled() {
        // SAFETY: fd is a valid, writable array of one pollfd.
        if unsafe { libc::poll(&mut fd, 1, 0) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        if fd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            crate::SIGNAL.store(libc::SIGHUP as usize, std::sync::atomic::Ordering::Relaxed);
            return Ok(false);
        }
        return Ok(fd.revents & libc::POLLIN != 0);
    }
    Ok(false)
}

// Discovery runs in raw mode before crossterm starts reading events. Read
// whole chunks here so a paste larger than its event buffer cannot spill
// into the picker. Ctrl-C (ETX) is the only input we act on during a scan.
fn discard_scan_input() -> Result<()> {
    use std::io::{self, Read};

    let mut input = io::stdin().lock();
    let mut bytes = [0; 8192];
    while input_ready()? {
        let signal = match input.read(&mut bytes) {
            Ok(0) => libc::SIGHUP,
            Ok(n) if bytes[..n].contains(&3) => libc::SIGINT,
            Ok(_) => {
                std::thread::yield_now();
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        crate::SIGNAL.store(signal as usize, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(())
}

fn movement(k: KeyCode, pos: &mut usize, len: usize, page: usize) {
    let end = len.saturating_sub(1);
    *pos = match k {
        KeyCode::Up | KeyCode::Char('k') => pos.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => (*pos + 1).min(end),
        KeyCode::PageUp => pos.saturating_sub(page),
        KeyCode::PageDown => (*pos + page).min(end),
        KeyCode::Home | KeyCode::Char('g') => 0,
        KeyCode::End | KeyCode::Char('G') => end,
        _ => *pos,
    }
}
pub fn explore(
    dir: &Path,
    entries: &[crate::scan::AnalysisEntry],
    no_color: bool,
) -> Result<Option<PathBuf>> {
    let mut screen = Screen::begin(no_color)?;
    let mut pos = 0;
    loop {
        let (w, h) = screen.size()?;
        let (lines, page) = view::explorer(w, h, dir, entries, pos);
        screen.paint(lines)?;
        match key()? {
            KeyCode::Esc | KeyCode::Char('q') => return Ok(None),
            KeyCode::Enter | KeyCode::Right if entries.get(pos).is_some_and(|x| x.dir) => {
                return Ok(Some(entries[pos].path.clone()))
            }
            KeyCode::Left | KeyCode::Backspace => return Ok(dir.parent().map(Path::to_owned)),
            k => movement(k, &mut pos, entries.len(), page),
        }
    }
}

struct Group<'a> {
    id: &'static str,
    title: &'static str,
    items: Vec<&'a Item>,
    size: u64,
    view_only: bool,
    selected: usize,
    selected_size: u64,
}

#[derive(Default)]
struct Selection<'a> {
    ids: HashSet<String>,
    items: Vec<&'a Item>,
    estimate: u64,
}

#[derive(Default)]
enum Input {
    #[default]
    Browse,
    Filter,
    Help,
    Review {
        answer: String,
        caution: bool,
        pos: usize,
    },
}

struct Search {
    text: Vec<Option<String>>,
    hits: Vec<usize>,
    category: Option<usize>,
    prefix: String,
}

struct Picker<'a> {
    items: &'a [Item],
    groups: Vec<Group<'a>>,
    selection: Selection<'a>,
    reclaimable: u64,
    overlaps: HashSet<&'a Path>,
    unique_ids: bool,
    recommended: u64,
    disk: serde_json::Value,
    issues: Vec<String>,
    mode: &'static str,
    eco: bool,
    ms: u64,
    home: &'a Path,
    dashboard: bool,
    category: Option<usize>,
    pos: usize,
    input: Input,
    details: bool,
    query: String,
    search: Option<Search>,
    matches: Vec<&'a Item>,
}

enum Action {
    Continue,
    Confirm,
    Quit,
}

// A duplicate ID can select rows outside the cleanable set whose paths
// were checked. Fall back to the full overlap calculation for those rows.
fn subset_totals<'a>(
    items: impl Iterator<Item = &'a Item> + Clone,
    cleanable_disjoint: bool,
) -> (usize, u64) {
    if cleanable_disjoint {
        let totals = items.clone().try_fold((0, 0), |(count, bytes), item| {
            item.cleanable
                .then(|| (count + 1, bytes + item.disjoint_freed()))
        });
        if let Some(totals) = totals {
            return totals;
        }
    }
    (items.clone().count(), total(items))
}

impl<'a> Picker<'a> {
    fn new(c: &Cli, s: &'a Settings, report: &'a Report) -> Self {
        let items = report.items.as_slice();
        let mut groups = vec![];
        for (id, title) in CATEGORIES {
            let group: Vec<_> = items.iter().filter(|x| x.category == id).collect();
            if !group.is_empty() {
                let mut cleanable = group.iter().copied().filter(|x| x.cleanable).peekable();
                groups.push(Group {
                    id,
                    title,
                    view_only: cleanable.peek().is_none(),
                    size: total(cleanable),
                    items: group,
                    selected: 0,
                    selected_size: 0,
                });
            }
        }
        let (reclaimable, overlaps) =
            crate::model::total_and_overlaps(items.iter().filter(|x| x.cleanable));
        let disjoint = overlaps.is_empty();
        let unique_ids = {
            let mut ids = HashSet::with_capacity(items.len());
            items.iter().all(|x| ids.insert(&x.id))
        };
        let mut picker = Self {
            items,
            groups,
            selection: Selection::default(),
            reclaimable,
            overlaps,
            unique_ids,
            recommended: subset_totals(items.iter().filter(|x| x.recommended), disjoint).1,
            disk: crate::system::disk(&s.home),
            issues: report
                .errors
                .iter()
                .map(|(provider, error)| format!("{provider}  ·  {error}"))
                .collect(),
            mode: if c.dry_run {
                "Dry run"
            } else if s.trash {
                "Trash"
            } else {
                "Delete"
            },
            eco: s.eco,
            ms: report.ms,
            home: &s.home,
            dashboard: c.cmd.is_none(),
            category: None,
            pos: 0,
            query: String::new(),
            input: Input::Browse,
            details: false,
            search: None,
            matches: items.iter().collect(),
        };
        if s.smart {
            picker.select_recommended()
        }
        picker
    }

    fn grouped(&self) -> bool {
        self.dashboard
            && self.category.is_none()
            && self.query.is_empty()
            && !matches!(self.input, Input::Filter | Input::Review { .. })
    }

    fn visible(&self) -> &[&'a Item] {
        if self.query.is_empty() {
            if let Some(i) = self.category {
                return &self.groups[i].items;
            }
        }
        &self.matches
    }

    fn filter(&mut self) {
        self.pos = 0;
        self.matches.clear();
        if self.query.is_empty() {
            self.matches.extend(self.items);
            return;
        }
        let needle = self.query.to_lowercase();
        let search = self.search.get_or_insert_with(|| Search {
            text: vec![None; self.items.len()],
            hits: Vec::new(),
            category: None,
            prefix: String::new(),
        });

        // A lowercase prefix remains useful when the user types more or
        // backspaces to that prefix. Compare after lowercasing because adding
        // a letter can change a previous character (e.g. Greek final sigma).
        if search.category == self.category
            && !search.prefix.is_empty()
            && needle.starts_with(&search.prefix)
        {
            self.matches.extend(search.hits.iter().filter_map(|&i| {
                let text = search.text[i].as_ref()?;
                text.contains(&needle).then_some(&self.items[i])
            }));
            return;
        }

        // Retain one selective prefix, capped at 8 KiB of indices on 64-bit.
        const MAX_HITS: usize = 1024;
        search.category = self.category;
        search.hits.clear();
        search.prefix.clear();
        let category = self.category.map(|i| self.groups[i].id);
        for (i, item) in self.items.iter().enumerate() {
            if category.is_some_and(|id| id != item.category) {
                continue;
            }
            // A category search only needs text for that group's rows.
            let text = search.text[i].get_or_insert_with(|| {
                format!(
                    "{} {} {} {}",
                    item.name,
                    item.kind,
                    item.category,
                    item.first().display()
                )
                .to_lowercase()
            });
            if text.contains(&needle) {
                self.matches.push(item);
                if search.hits.len() < MAX_HITS {
                    search.hits.push(i);
                }
            }
        }
        if self.matches.len() == search.hits.len() {
            search.prefix = needle;
        }
    }

    fn select_recommended(&mut self) {
        if self.selection.items.len() == self.items.len() {
            return;
        }
        let additions: Vec<_> = self
            .visible()
            .iter()
            .copied()
            .filter(|x| x.recommended && !self.selection.ids.contains(&x.id))
            .collect();
        if additions.is_empty() {
            return;
        }

        // Every view preserves report order. With unique IDs these rows
        // are the entire selection when starting from empty.
        let fresh = self.unique_ids && self.selection.ids.is_empty();
        self.selection
            .ids
            .extend(additions.iter().map(|x| x.id.clone()));
        if fresh {
            self.selection.items = additions;
            self.refresh_totals()
        } else {
            self.refresh_selection()
        }
    }

    // Only recalculate de-duplicated estimates when the user changes a
    // selection, never on a cursor move, a resize or a search keystroke.
    fn refresh_selection(&mut self) {
        let selection = &mut self.selection;
        selection.items = self
            .items
            .iter()
            .filter(|x| selection.ids.contains(&x.id))
            .collect();
        self.refresh_totals()
    }

    fn refresh_totals(&mut self) {
        let selection = &mut self.selection;
        selection.estimate =
            subset_totals(selection.items.iter().copied(), self.overlaps.is_empty()).1;
        for group in &mut self.groups {
            let selected = selection
                .items
                .iter()
                .copied()
                .filter(|x| x.category == group.id);
            (group.selected, group.selected_size) =
                subset_totals(selected, self.overlaps.is_empty());
        }
    }

    fn toggle(&mut self, item: &'a Item) {
        let selection = &mut self.selection;
        let remove = selection.ids.remove(&item.id);
        if !remove {
            selection.ids.insert(item.id.clone());
        }
        // A single ID can represent several rows. Keep cleanup and review in sync.
        if !self.unique_ids {
            return self.refresh_selection();
        }
        // References always point into the same report slice, in report order.
        let pos = selection
            .items
            .partition_point(|&x| std::ptr::from_ref(x) < std::ptr::from_ref(item));
        if remove {
            selection.items.remove(pos);
        } else {
            selection.items.insert(pos, item);
        }

        let group = self.groups.iter_mut().find(|g| g.id == item.category);
        // Even when other rows overlap, an independent row is additive in
        // every subset. A single conflicting target requires the full total.
        if self.overlaps.is_empty() || item.targets().all(|p| !self.overlaps.contains(p.as_path()))
        {
            let bytes = item.disjoint_freed();
            if remove {
                selection.estimate -= bytes;
                if let Some(g) = group {
                    g.selected -= 1;
                    g.selected_size -= bytes;
                }
            } else {
                selection.estimate += bytes;
                if let Some(g) = group {
                    g.selected += 1;
                    g.selected_size += bytes;
                }
            }
        } else {
            selection.estimate = total(selection.items.iter().copied());
            if let Some(g) = group {
                let rows = selection
                    .items
                    .iter()
                    .copied()
                    .filter(|x| x.category == g.id);
                g.selected = rows.clone().count();
                g.selected_size = total(rows);
            }
        }
    }

    fn handle(&mut self, k: KeyCode, page: usize) -> Action {
        use KeyCode::*;
        match &mut self.input {
            Input::Review {
                answer,
                pos,
                caution,
            } => {
                match k {
                    Enter if answer == "yes" || (!*caution && answer == "y") => {
                        return Action::Confirm
                    }
                    Esc | Enter => self.input = Input::Browse,
                    Backspace => {
                        answer.pop();
                    }
                    Char(ch) => answer.push(ch),
                    _ => movement(k, pos, self.selection.items.len(), page),
                }
                return Action::Continue;
            }
            Input::Filter => {
                match k {
                    Esc => {
                        self.query.clear();
                        self.input = Input::Browse
                    }
                    Enter => self.input = Input::Browse,
                    Char(ch) => self.query.push(ch),
                    Backspace => {
                        self.query.pop();
                    }
                    _ => return Action::Continue,
                }
                self.filter();
                return Action::Continue;
            }
            Input::Help => {
                if k == Char('q') {
                    return Action::Quit;
                }
                if matches!(k, Char('?') | Esc | Enter) {
                    self.input = Input::Browse
                }
                return Action::Continue;
            }
            Input::Browse => {}
        }
        let grouped = self.grouped();
        match k {
            Char('q') => return Action::Quit,
            Esc | Left | Backspace => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.filter()
                } else if let Some(i) = self.category.take() {
                    self.pos = i;
                } else {
                    return Action::Quit;
                }
            }
            Char('/') => {
                self.input = Input::Filter;
                self.pos = 0;
            }
            Char('?') => self.input = Input::Help,
            Char('u') => {
                self.selection.ids.clear();
                self.refresh_selection()
            }
            Char('a') => self.select_recommended(),
            Char('d') if !self.selection.ids.is_empty() => {
                // Check the preview against exactly the IDs that cleanup receives.
                // Confirmation strength is derived only when entering review.
                let selected = self
                    .items
                    .iter()
                    .filter(|x| self.selection.ids.contains(&x.id));
                if !selected.map(std::ptr::from_ref).eq(self
                    .selection
                    .items
                    .iter()
                    .copied()
                    .map(std::ptr::from_ref))
                {
                    self.refresh_selection();
                }
                self.input =
                    Input::Review {
                        answer: String::new(),
                        pos: 0,
                        caution: self.selection.items.iter().any(|x| {
                            x.risk >= Risk::Caution || !x.warn.is_empty() || x.require_force
                        }),
                    }
            }
            Enter | Right if grouped && self.pos < self.groups.len() => {
                self.category = Some(self.pos);
                self.pos = 0
            }
            Enter | Char('i') if !grouped => self.details = !self.details,
            Char(' ') if !grouped => {
                if let Some(&x) = self.visible().get(self.pos) {
                    if x.cleanable {
                        self.toggle(x)
                    }
                }
            }
            _ => {
                let len = if grouped {
                    self.groups.len()
                } else {
                    self.visible().len()
                };
                movement(k, &mut self.pos, len, page)
            }
        }
        Action::Continue
    }
}

pub fn run(c: &Cli, s: &Settings, reporter: Option<&crate::state::Reporter>) -> Result<()> {
    let mut screen = Screen::begin(c.no_color)?;
    let start = std::time::Instant::now();
    let report = std::thread::scope(|scope| -> Result<Report> {
        // Wake the renderer on completion, even between progress frames.
        let (notify, finished) = std::sync::mpsc::channel();
        let worker = scope.spawn(move || {
            let report = crate::scan::collect(c, s);
            let _ = notify.send(());
            report
        });
        loop {
            let frame = screen.size().and_then(|(w, h)| {
                screen.paint(view::scanning(
                    w,
                    h,
                    s,
                    &s.progress.snapshot(),
                    start.elapsed(),
                ))
            });
            if let Err(error) = frame {
                // A disconnect may first surface while painting. Detect the
                // hangup before the scoped thread waits on a slow scan.
                discard_scan_input()?;
                return Err(error);
            }
            let wake = finished.recv_timeout(Duration::from_millis(100));
            // Discard queued input even on the final frame. Ctrl-C still cancels.
            discard_scan_input()?;
            if crate::cancelled()
                || !matches!(wake, Err(std::sync::mpsc::RecvTimeoutError::Timeout))
            {
                break;
            }
        }
        worker.join().unwrap()
    })?;
    if crate::cancelled() {
        return Ok(());
    }
    let mut picker = Picker::new(c, s, &report);
    loop {
        let (w, h) = screen.size()?;
        let (lines, page) = picker.render(w, h, screen.color);
        screen.paint(lines)?;
        let k = key()?;
        if crate::cancelled() {
            return Ok(());
        }
        match picker.handle(k, page) {
            Action::Continue => {}
            Action::Confirm => {
                return cleanup(&mut screen, &picker, c, s, reporter);
            }
            Action::Quit => return Ok(()),
        }
    }
}

#[derive(Default)]
struct Cleanup<'a> {
    total: usize,
    active: Option<(&'a Item, &'static str)>,
    rows: Vec<(&'a Item, &'static str, String)>,
    estimated: u64,
    trashed: u64,
    skipped: usize,
    failed: usize,
    covered: usize,
    pos: usize,
    finished: bool,
    error: Option<String>,
    elapsed: Duration,
}

impl<'a> Cleanup<'a> {
    fn update(&mut self, update: crate::clean::Update<'a>) {
        use crate::clean::Update;
        match update {
            Update::Plan(n) => self.total = n,
            Update::Active(item, phase) => self.active = Some((item, phase)),
            Update::Result {
                item,
                status,
                message,
                estimated,
                trashed,
            } => {
                self.active = None;
                self.estimated = estimated;
                self.trashed = trashed;
                match status {
                    "skipped" => self.skipped += 1,
                    "failed" => self.failed += 1,
                    "covered" => self.covered += 1,
                    _ => {}
                }
                self.pos = self.rows.len();
                self.rows.push((item, status, message));
            }
        }
    }
}

fn cleanup(
    screen: &mut Screen,
    picker: &Picker<'_>,
    c: &Cli,
    s: &Settings,
    reporter: Option<&crate::state::Reporter>,
) -> Result<()> {
    let start = std::time::Instant::now();
    let mut state = Cleanup {
        total: picker.selection.ids.len(),
        ..Default::default()
    };
    let result = std::thread::scope(|scope| -> Result<_> {
        // Drop the receiver on terminal failure so the worker stops before
        // starting another operation.
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = scope.spawn(move || {
            crate::clean::clean(
                c,
                s,
                picker.items,
                Some(&picker.selection.ids),
                reporter,
                Some(tx),
            )
        });
        while !worker.is_finished() && !crate::cancelled() {
            for event in rx.try_iter() {
                state.update(event);
            }
            state.elapsed = start.elapsed();
            let (w, h) = screen.size()?;
            screen.paint(picker.cleanup_view(w, h, &state).0)?;
            poll_key()?;
        }
        let outcome = worker.join().unwrap();
        for event in rx {
            state.update(event);
        }
        Ok(outcome)
    })?;
    state.elapsed = start.elapsed();
    state.finished = true;
    state.error = result.as_ref().err().map(|e| format!("{e:#}"));
    if let Some(index) = state
        .rows
        .iter()
        .position(|(_, status, _)| matches!(*status, "failed" | "skipped"))
    {
        state.pos = index;
    }
    while !crate::cancelled() {
        let (w, h) = screen.size()?;
        let (lines, page) = picker.cleanup_view(w, h, &state);
        screen.paint(lines)?;
        match key()? {
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => break,
            k => movement(k, &mut state.pos, state.rows.len(), page),
        }
    }
    result
}

#[cfg(test)]
mod tests;
