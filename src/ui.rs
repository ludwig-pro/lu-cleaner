use crate::{
    cli::{Cli, Risk},
    config::{Settings, CATEGORIES},
    model::{human, total, Item},
    safe,
};
use anyhow::Result;
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute, queue,
    style::{Attribute, Print, SetAttribute},
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::{
    collections::HashSet,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use unicode_width::UnicodeWidthChar;

struct Screen;
impl Screen {
    fn begin() -> Result<Self> {
        terminal::enable_raw_mode()?;
        let screen = Self;
        execute!(io::stdout(), EnterAlternateScreen, Hide)?;
        Ok(screen)
    }
    fn paint(
        &self,
        title: &str,
        rows: &[String],
        pos: usize,
        detail: &str,
        footer: &str,
    ) -> Result<()> {
        let (w, h) = terminal::size()?;
        let limit = h.saturating_sub(6).max(1) as usize;
        let start = pos
            .saturating_sub(limit / 2)
            .min(rows.len().saturating_sub(limit));
        let mut out = io::BufWriter::new(io::stdout().lock());
        queue!(out, Clear(ClearType::All))?;
        let mut line = |y: u16, s: &str, style: Attribute| -> io::Result<()> {
            let mut used = 0;
            let text: String = safe(s)
                .chars()
                .take_while(|c| {
                    used += c.width().unwrap_or(0);
                    used < w as usize
                })
                .collect();
            queue!(
                out,
                MoveTo(0, y),
                SetAttribute(style),
                Print(text),
                SetAttribute(Attribute::Reset)
            )
        };
        line(0, title, Attribute::Bold)?;
        if rows.is_empty() {
            line(2, "No matching items", Attribute::Dim)?
        }
        for (i, row) in rows.iter().enumerate().skip(start).take(limit) {
            line(
                (i - start + 2) as u16,
                row,
                if i == pos {
                    Attribute::Reverse
                } else {
                    Attribute::Reset
                },
            )?
        }
        line(h.saturating_sub(3), detail, Attribute::Dim)?;
        line(h.saturating_sub(1), footer, Attribute::Bold)?;
        out.flush()?;
        Ok(())
    }
}
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}
fn key() -> Result<KeyCode> {
    loop {
        if crate::cancelled() {
            return Ok(KeyCode::Esc);
        }
        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        match event::read()? {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
                    crate::SIGNAL
                        .store(libc::SIGINT as usize, std::sync::atomic::Ordering::Relaxed);
                    return Ok(KeyCode::Esc);
                }
                return Ok(k.code);
            }
            Event::Resize(..) => return Ok(KeyCode::Null),
            _ => {}
        }
    }
}
fn movement(k: KeyCode, pos: &mut usize, len: usize) {
    let end = len.saturating_sub(1);
    let page = terminal::size().map_or(10, |(_, h)| h.saturating_sub(6) as usize);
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
pub fn explore(dir: &Path, entries: &[serde_json::Value]) -> Result<Option<PathBuf>> {
    let screen = Screen::begin()?;
    let rows: Vec<_> = entries
        .iter()
        .map(|x| {
            format!(
                "{:>11}   {} {}",
                human(x["size"].as_u64().unwrap_or_default()),
                if x["dir"] == true { "▸" } else { " " },
                x["name"].as_str().unwrap_or_default()
            )
        })
        .collect();
    let mut pos = 0;
    loop {
        screen.paint(
            &format!("lu-cleaner   {}", dir.display()),
            &rows,
            pos,
            "Read-only disk explorer",
            "↑ ↓ move   enter open   ← parent   q exit",
        )?;
        match key()? {
            KeyCode::Esc | KeyCode::Char('q') => return Ok(None),
            KeyCode::Enter | KeyCode::Right
                if entries.get(pos).is_some_and(|x| x["dir"] == true) =>
            {
                return Ok(entries[pos]["path"].as_str().map(PathBuf::from))
            }
            KeyCode::Left | KeyCode::Backspace => return Ok(dir.parent().map(Path::to_owned)),
            k => movement(k, &mut pos, rows.len()),
        }
    }
}
pub fn pick(c: &Cli, s: &Settings, items: &[Item]) -> Result<Option<HashSet<String>>> {
    let screen = Screen::begin()?;
    let mut selected: HashSet<_> = items
        .iter()
        .filter(|x| s.smart && x.recommended)
        .map(|x| x.id.clone())
        .collect();
    let dashboard = c.cmd.is_none();
    let mut category = None;
    let mut pos = 0usize;
    let mut query = String::new();
    let mut typing = false;
    let mut help = false;
    let mut details = false;
    let mut confirm: Option<String> = None;
    let search: Vec<_> = items
        .iter()
        .map(|x| {
            format!(
                "{} {} {} {}",
                x.name,
                x.kind,
                x.category,
                x.first().display()
            )
            .to_lowercase()
        })
        .collect();
    loop {
        let needle = query.to_lowercase();
        let grouped = dashboard && category.is_none() && needle.is_empty() && !typing;
        let visible: Vec<_> = items
            .iter()
            .zip(&search)
            .filter(|(x, q)| category.is_none_or(|id| x.category == id) && q.contains(&needle))
            .map(|(x, _)| x)
            .collect();
        let mut cats = vec![];
        let mut rows = Vec::new();
        if grouped {
            for (id, title) in CATEGORIES {
                let subset: Vec<_> = visible
                    .iter()
                    .copied()
                    .filter(|x| x.category == id)
                    .collect();
                if subset.is_empty() {
                    continue;
                }
                let size = total(subset.iter().copied().filter(|x| x.cleanable));
                let count = subset.iter().filter(|x| selected.contains(&x.id)).count();
                cats.push(id);
                rows.push(format!(
                    " ▸  {title:<26} {:>12}   {:>5} items   {:>4} selected",
                    human(size),
                    subset.len(),
                    count
                ))
            }
        } else {
            for x in &visible {
                let mark = if !x.cleanable {
                    " – "
                } else if selected.contains(&x.id) {
                    "[x]"
                } else {
                    "[ ]"
                };
                rows.push(format!(
                    " {mark} {} {:>10}   {:<9} {}  {}",
                    if x.recommended { "★" } else { " " },
                    human(x.size),
                    format!("{:?}", x.risk),
                    x.name,
                    x.warn
                ))
            }
        }
        pos = pos.min(rows.len().saturating_sub(1));
        let chosen: Vec<_> = items.iter().filter(|x| selected.contains(&x.id)).collect();
        let chosen_size = total(chosen.iter().copied());
        let caution = chosen
            .iter()
            .any(|x| x.risk >= Risk::Caution || !x.warn.is_empty() || x.require_force);
        let mode = if c.dry_run {
            "dry run"
        } else if s.trash {
            "Trash"
        } else {
            "delete"
        };
        let heading = format!(
            "  lu-cleaner   {}   ·   {} items   ·   {} selected   ·   {}   ·   {mode}",
            category.unwrap_or("Dashboard"),
            visible.len(),
            chosen.len(),
            human(chosen_size)
        );
        let detail = if help {
            "Space toggles an item. a selects recommendations. u clears all. / filters. d reviews the selection.".to_string()
        } else if grouped {
            "  CATEGORY                         SIZE      ITEMS         SELECTED".into()
        } else {
            visible.get(pos).map_or(String::new(), |x| {
                if details {
                    x.note.clone()
                } else {
                    x.first().display().to_string()
                }
            })
        };
        let footer = if let Some(answer) = &confirm {
            rows = chosen
                .iter()
                .map(|x| format!("{}   {}   {}", human(x.freed), x.first().display(), x.warn))
                .collect();
            format!(
                "Confirm {mode} of {} items · type {} then enter, Esc cancels  › {answer}",
                chosen.len(),
                if caution { "yes" } else { "y" }
            )
        } else if typing {
            format!("Filter › {query}▏")
        } else {
            "↑ ↓ move   enter open   space select   a smart   / filter   d clean   ? help   q quit"
                .into()
        };
        screen.paint(&heading, &rows, pos, &detail, &footer)?;
        let k = key()?;
        if let Some(ref mut answer) = confirm {
            match k {
                KeyCode::Enter if answer == "yes" || (!caution && answer == "y") => {
                    return Ok(Some(selected))
                }
                KeyCode::Esc | KeyCode::Enter => confirm = None,
                KeyCode::Backspace => {
                    answer.pop();
                }
                KeyCode::Char(ch) => answer.push(ch),
                _ => movement(k, &mut pos, rows.len()),
            }
            continue;
        }
        if typing {
            match k {
                KeyCode::Esc => {
                    query.clear();
                    typing = false
                }
                KeyCode::Enter => typing = false,
                KeyCode::Char(ch) => query.push(ch),
                KeyCode::Backspace => {
                    query.pop();
                }
                _ => {}
            }
            pos = 0;
            continue;
        }
        match k {
            KeyCode::Char('q') => return Ok(None),
            KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => {
                if !query.is_empty() {
                    query.clear()
                } else if category.is_some() {
                    category = None
                } else {
                    return Ok(None);
                }
                pos = 0;
            }
            KeyCode::Char('/') => typing = true,
            KeyCode::Char('?') => help = !help,
            KeyCode::Char('u') => selected.clear(),
            KeyCode::Char('a') => {
                for x in &visible {
                    if x.recommended {
                        selected.insert(x.id.clone());
                    }
                }
            }
            KeyCode::Char('d') if !selected.is_empty() => {
                confirm = Some(String::new());
                pos = 0
            }
            KeyCode::Enter | KeyCode::Right if grouped => {
                category = cats.get(pos).copied();
                pos = 0
            }
            KeyCode::Enter | KeyCode::Char('i') => details = !details,
            KeyCode::Char(' ') if !grouped => {
                if let Some(x) = visible.get(pos) {
                    if x.cleanable && !selected.remove(&x.id) {
                        selected.insert(x.id.clone());
                    }
                }
            }
            _ => movement(k, &mut pos, rows.len()),
        }
    }
}
