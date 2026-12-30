use super::{
    terminal::{
        Ink::{self, *},
        Line,
    },
    Group, Input, Picker,
};
use crate::{
    cli::{Risk, VERSION},
    model::{human, Item},
};
use std::path::Path;
use unicode_width::UnicodeWidthStr;

const SPLIT_WIDTH: usize = 109;
const GUTTER: usize = 5;

fn table_width(width: usize) -> usize {
    width * 62 / 100
}

fn blank(width: usize, height: usize) -> Vec<Line> {
    (0..height).map(|_| Line::new(width)).collect()
}

fn rule(line: &mut Line) {
    line.add(Rule, &"─".repeat(line.remaining()));
}

fn window(len: usize, pos: usize, limit: usize) -> usize {
    pos.saturating_sub(limit / 2).min(len.saturating_sub(limit))
}

fn count(n: usize) -> String {
    format!("{n} item{}", if n == 1 { "" } else { "s" })
}

fn meter(line: &mut Line, width: usize, value: u64, max: u64, selected: u64, ink: Ink) {
    if width == 0 {
        return;
    }
    let cells = |n: u64| {
        if n == 0 {
            return 0;
        }
        ((n as f64 / max.max(1) as f64 * width as f64).round() as usize).clamp(1, width)
    };
    let filled = cells(value);
    let picked = cells(selected.min(value)).min(filled);
    line.add(Selected, &"▄".repeat(picked));
    line.add(ink, &"▄".repeat(filled - picked));
    line.add(Track, &"▄".repeat(width - filled));
}

// The same smiling Mac as the docs, drawn two pixel rows per terminal cell.
// No font-specific icons or image protocol required.
fn mac(lines: &mut [Line]) {
    const PIXELS: [&[u8; 13]; 12] = [
        b"  #########  ",
        b" #wwwwwwwwwv#",
        b" #wbbbbbbbwV#",
        b" #wbwbbbwbwV#",
        b" #wbwbbbwbwV#",
        b" #wbbbbbbbwV#",
        b" #wbwbbbwbwV#",
        b" #wbbwwwbbwV#",
        b" #wbbbbbbbwV#",
        b" #wwwwwwwwwV#",
        b" #wbwww###wv#",
        b"  #########  ",
    ];
    let pixel = |p| match p {
        b'#' => 17,
        b'w' => 231,
        b'b' => 63,
        b'v' => 111,
        b'V' => 105,
        _ => 0,
    };
    for (line, pair) in lines.iter_mut().zip(PIXELS.as_chunks::<2>().0) {
        for (&a, &b) in pair[0].iter().zip(pair[1]) {
            match (pixel(a), pixel(b)) {
                (0, 0) => line.spaces(1),
                (0, n) => line.add(Pixels(n, 0), "▄"),
                (m, n) => line.add(Pixels(m, n), "▀"),
            }
        }
        line.spaces(3)
    }
}

fn action(line: &mut Line, key: &str, description: &str, gap: usize) {
    if key.width() + description.width() < line.remaining() {
        line.add(Accent, key);
        line.add(Plain, " ");
        line.add(Plain, description);
        line.spaces(gap);
    }
}

impl Picker<'_> {
    fn path(&self, x: &Item) -> String {
        if x.first().as_os_str().is_empty() {
            return if x.command.is_empty() {
                x.name.clone()
            } else {
                x.command.join(" ")
            };
        }
        match x.first().strip_prefix(self.home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => x.first().display().to_string(),
        }
    }

    fn header(&self, lines: &mut [Line], color: bool) {
        let w = lines[0].width;
        let n = self.selection.items.len();
        let size = human(self.selection.estimate);
        let mode = if self.mode == "Delete" {
            Warning
        } else {
            Accent
        };
        let name = if self.eco { "Eco" } else { "Fast" };
        let time = if self.ms < 1000 {
            format!("{} ms", self.ms)
        } else {
            format!("{:.1} s", self.ms as f64 / 1000.)
        };
        let total = self.disk["total"].as_u64().unwrap_or_default();
        let free = self.disk["free"].as_u64().unwrap_or_default();
        let used = self.disk["used"].as_u64().unwrap_or_default();
        let percent = (used as f64 * 100. / total.max(1) as f64).round() as u64;
        let usage = if percent >= 90 { Warning } else { Bar };
        if lines.len() == 6 {
            if color {
                mac(lines)
            }
            let middle = w * 37 / 100;
            let right = table_width(w) + GUTTER;
            let bar_width = right - middle - GUTTER;
            let l = &mut lines[0];
            l.add(Accent, "lu-cleaner");
            l.add(Muted, &format!("  v{VERSION}"));
            l.pad_to(middle);
            if total > 0 {
                l.add(Strong, "Disk usage");
                l.right(usage, &format!("{percent}% used"), bar_width - 10);
            }
            l.pad_to(right);
            l.add(Strong, "Selection");
            l.right(mode, &format!("{} mode", self.mode), l.remaining());

            let l = &mut lines[2];
            l.add(Strong, &count(self.items.len()));
            let estimate = format!("{} reclaimable", human(self.reclaimable));
            if l.remaining().saturating_sub(w - middle) >= estimate.width() + 7 {
                l.add(Muted, "  ·  ");
                l.add(Plain, &estimate);
            }
            l.pad_to(middle);
            if total > 0 {
                meter(l, bar_width, used, total, 0, usage)
            }
            l.pad_to(right);
            l.add(if n > 0 { Good } else { Plain }, &format!("{n} selected"));
            l.add(Muted, "  ·  ");
            l.add(Strong, &format!("{size} estimated"));

            let l = &mut lines[4];
            if self.issues.is_empty() {
                l.add(Good, "✓ ");
                l.add(Plain, &format!("{name} scan in {time}"));
            } else {
                l.add(Warning, "! Partial scan  ? Help");
            }
            l.pad_to(middle);
            if total > 0 {
                l.add(Strong, &format!("{} free", human(free)));
                l.add(Plain, &format!(" of {}", human(total)));
            } else {
                l.add(Muted, "Disk capacity unavailable")
            }
            l.pad_to(right);
            l.add(Good, "★ ");
            l.add(Plain, &format!("{} recommended", human(self.recommended)));
        } else {
            let l = &mut lines[0];
            if w >= 48 {
                l.add(Brand, " lu-cleaner ");
                l.spaces(2);
            }
            if w >= 72 && !self.issues.is_empty() {
                l.add(Warning, "! Partial scan  ? Help")
            } else if w >= 72 {
                l.add(Plain, &format!("{name}  ·  {}", count(self.items.len())))
            }
            let summary = format!("{n} selected · {size}  ");
            if w >= 36 {
                l.right(Strong, &summary, l.remaining() - self.mode.len());
            } else {
                l.add(Strong, &format!("{n} ✓  {size}  "));
            }
            l.add(mode, self.mode);
            if lines.len() >= 2 {
                let l = &mut lines[1];
                if total > 0 {
                    l.add(Strong, "Disk  ");
                    let stats = format!(
                        "  {percent}% used  ·  {} free of {}",
                        human(free),
                        human(total)
                    );
                    meter(
                        l,
                        l.remaining().saturating_sub(stats.width()),
                        used,
                        total,
                        0,
                        usage,
                    );
                    l.add(Plain, &stats);
                } else {
                    l.add(Muted, "Disk capacity unavailable")
                }
            }
        }
    }

    fn categories(&self, lines: &mut [Line], split: bool) -> usize {
        let width = lines[0].width;
        let heading = usize::from(lines.len() >= 2);
        let step = if lines.len() > 2 * self.groups.len() {
            2
        } else {
            1
        };
        let limit = (lines.len() - heading) / step;
        let first = window(self.groups.len(), self.pos, limit);
        let largest = self.groups.iter().map(|g| g.size).max().unwrap_or(0);
        let counts = if width >= 51 { 9 } else { 0 };
        let picks = if width >= 39 { 11 } else { 0 };
        let bytes = if width >= 54 { 14 } else { 10 };
        let title = width
            .saturating_sub(counts + picks + bytes)
            .min(if width >= 64 { 24 } else { 30 });
        let bar = width.saturating_sub(counts + picks + bytes + title);
        let row = |line: &mut Line, group: Option<&Group>, active: bool| {
            let Some(group) = group else {
                line.field(Muted, "   CATEGORY", title + bar);
                line.right(
                    Muted,
                    if bytes == 14 {
                        "RECLAIMABLE"
                    } else {
                        "ESTIMATE"
                    },
                    bytes,
                );
                line.right(Muted, "ITEMS", counts);
                line.right(Muted, "SELECTED ", picks);
                return;
            };
            line.add(Plain, if active { " › " } else { "   " });
            line.field(Strong, group.title, title.saturating_sub(3));
            if bar > 0 {
                meter(line, bar, group.size, largest, group.selected_size, Bar)
            }
            line.right(
                if group.size == 0 { Muted } else { Strong },
                &human(group.size),
                bytes,
            );
            line.right(Plain, &group.items.len().to_string(), counts);
            if group.selected == 0 {
                line.right(Muted, "— ", picks)
            } else {
                line.right(Good, &format!("✓ {} ", group.selected), picks)
            }
            if active {
                line.focus()
            }
        };
        if heading > 0 {
            row(&mut lines[0], None, false)
        }
        for (i, g) in self.groups.iter().enumerate().skip(first).take(limit) {
            row(
                &mut lines[heading + (i - first) * step + step - 1],
                Some(g),
                i == self.pos,
            )
        }
        // When the preview moves below the table it should still follow
        // the cursor, without ever pushing a category out of view.
        let after = heading + step * self.groups.len();
        if !split && width >= 46 && lines.len() >= after + 5 {
            self.preview(&self.groups[self.pos], &mut lines[after + 1..]);
        }
        limit
    }

    fn preview(&self, group: &Group, lines: &mut [Line]) {
        if lines.len() < 9 {
            let l = &mut lines[0];
            l.add(Accent, &format!("Largest in {}", group.title));
            l.right(Muted, "ON DISK", l.remaining());
            for (l, x) in lines[1..].iter_mut().zip(&group.items) {
                l.spaces(2);
                l.field(Plain, &x.name, l.remaining().saturating_sub(12));
                l.right(Strong, &human(x.size), 12);
            }
            return;
        }
        let l = &mut lines[0];
        l.add(Strong, group.title);
        l.right(Muted, &count(group.items.len()), l.remaining());

        let l = &mut lines[1];
        if group.selected > 0 {
            l.add(Good, &format!("{} selected", group.selected));
            l.add(Muted, "  ·  ");
            l.add(Plain, &format!("{} estimated", human(group.selected_size)));
        } else if group.items.iter().all(|x| !x.cleanable) {
            l.add(Warning, "View only");
        } else {
            l.add(Muted, "Nothing selected here");
        }
        let head = if lines.len() >= 12 { 3 } else { 2 };
        let l = &mut lines[head];
        l.add(Muted, "LARGEST ITEMS");
        l.right(Muted, "ON DISK", l.remaining());
        let step = if lines.len() >= 17 {
            3
        } else if lines.len() >= 10 {
            2
        } else {
            1
        };
        let start = head + if step == 3 { 2 } else { 1 };
        let limit = (lines.len() - start - usize::from(step == 3)) / step;
        for (i, &x) in group.items.iter().take(limit).enumerate() {
            let idx = start + i * step;
            let l = &mut lines[idx];
            if self.selection.ids.contains(&x.id) {
                l.add(Good, "✓ ")
            } else if !x.cleanable || !x.warn.is_empty() || x.risk >= Risk::Caution {
                l.add(Warning, "! ")
            } else if x.recommended {
                l.add(Good, "★ ")
            } else {
                l.spaces(2)
            }
            l.field(Strong, &x.name, l.remaining().saturating_sub(11));
            l.right(Plain, &human(x.size), 11);
            if step > 1 {
                let l = &mut lines[idx + 1];
                l.spaces(2);
                if !x.warn.is_empty() {
                    l.add(Warning, &x.warn)
                } else {
                    l.tail(Muted, &self.path(x))
                }
            }
        }
        if limit > 0 && group.items.len() > limit && step == 3 {
            let l = lines.last_mut().unwrap();
            l.add(Accent, "↵ ");
            l.add(Plain, &format!("Open all {}", count(group.items.len())));
        }
    }

    fn list(&self, lines: &mut [Line], rows: &[&Item], pos: usize, review: bool) -> usize {
        let w = lines[0].width;
        let heading = usize::from(lines.len() >= 2);
        let limit = lines.len() - heading;
        let first = window(rows.len(), pos, limit);
        let risk = if w >= 48 { 12 } else { 0 };
        let age = if w >= 75 && !review { 9 } else { 0 };
        let size = 11;
        if heading > 0 {
            let l = &mut lines[0];
            let title = if review {
                "Review selection"
            } else if !self.query.is_empty() {
                "Filter"
            } else if let Some(i) = self.category {
                self.groups[i].title
            } else {
                "Items"
            };
            let mut display = format!("  {title}  ");
            if !review && !self.query.is_empty() {
                display += &format!("{}  ", self.query)
            }
            display += &format!("{} / {}", pos + 1, rows.len());
            l.field(Accent, &display, w.saturating_sub(risk + size + age));
            l.right(Muted, "AGE", age);
            l.right(Muted, "RISK", risk);
            l.right(Muted, if review { "ESTIMATE " } else { "ON DISK " }, size);
        }
        for (i, &x) in rows.iter().enumerate().skip(first).take(limit) {
            let l = &mut lines[heading + i - first];
            l.add(Plain, if i == pos { "› " } else { "  " });
            if !review {
                if !x.cleanable {
                    l.add(Muted, " –  ")
                } else if self.selection.ids.contains(&x.id) {
                    l.add(Good, "[✓] ")
                } else {
                    l.add(Plain, "[ ] ")
                }
            }
            if !x.warn.is_empty() || x.risk >= Risk::Caution {
                l.add(Warning, "! ")
            } else if x.recommended {
                l.add(Good, "★ ")
            } else {
                l.spaces(2)
            }
            let name = l.remaining().saturating_sub(risk + size + age);
            if review {
                // Keep the reason beside a risky target even if the cursor is
                // on another row, leaving room for the identifying path tail.
                let warning = if x.warn.is_empty() || name < 36 {
                    0
                } else {
                    (x.warn.width() + 2).min(name / 2)
                };
                l.path_field(&self.path(x), name - warning);
                if warning > 0 {
                    l.field(Warning, &format!("  {}", x.warn), warning);
                }
            } else {
                l.field(if x.cleanable { Plain } else { Muted }, &x.name, name)
            }
            if age > 0 {
                let text = if x.last_used.is_none() {
                    "—".into()
                } else if x.age_days == 0 {
                    "<1d".into()
                } else {
                    format!("{}d", x.age_days)
                };
                l.right(Muted, &text, age)
            }
            let (ink, text) = match x.risk {
                _ if !x.cleanable => (Muted, "View only"),
                Risk::Safe => (Good, "Safe"),
                Risk::Moderate => (Plain, "Moderate"),
                Risk::Caution => (Warning, "Caution"),
                Risk::Never => (Muted, "Never"),
            };
            l.right(ink, text, risk);
            l.right(
                Strong,
                &format!("{} ", human(if review { x.freed } else { x.size })),
                size,
            );
            if i == pos {
                l.focus()
            }
        }
        limit
    }

    fn inspector(&self, x: &Item, lines: &mut [Line]) {
        let mut lines = lines.iter_mut();
        let Some(title) = lines.next() else { return };
        title.add(Strong, &x.name);
        let mut show = |ink, text: &str| {
            if let Some(l) = lines.next() {
                l.add(ink, text)
            }
        };
        if !x.cleanable {
            show(Warning, "View only")
        } else if self.selection.ids.contains(&x.id) {
            show(
                Good,
                if x.recommended {
                    "✓ Selected  ·  ★ Recommended"
                } else {
                    "✓ Selected"
                },
            )
        } else if x.recommended {
            show(Good, "★ Recommended")
        } else {
            show(Muted, "Not selected")
        }
        if !x.warn.is_empty() {
            show(Warning, &format!("! {}", x.warn))
        }
        if x.require_force {
            show(Warning, "Requires --force")
        }
        show(Plain, "");
        show(Muted, "LOCATION");
        let width = title.width;
        let mut wrap = |text: &str, ink| {
            let mut start = 0;
            let mut used = 0;
            let mut last_space = None;
            for (i, c) in text.char_indices() {
                let n = unicode_width::UnicodeWidthChar::width(c).unwrap_or(1);
                if used + n > width {
                    let end = last_space.take().unwrap_or(i);
                    show(ink, text[start..end].trim_end());
                    start = end;
                    used = text[start..i].width();
                }
                if c == ' ' {
                    last_space = Some(i + 1);
                }
                used += n
            }
            show(ink, &text[start..]);
        };
        wrap(&self.path(x), Plain);
        if x.targets().count() > 1 {
            wrap(&format!("+ {} other paths", x.targets().count() - 1), Muted)
        }
        wrap("", Plain);
        if x.cleanable {
            wrap(&format!("{} estimated", human(x.freed)), Strong)
        }
        if x.files > 0 {
            wrap(&format!("{} files", x.files), Plain)
        }
        if !x.note.is_empty() {
            wrap("", Plain);
            wrap("NOTES", Muted);
            wrap(&x.note, Plain)
        }
    }

    fn footer(&self, lines: &mut [Line], current: Option<&Item>, grouped: bool) {
        let w = lines[0].width;
        let lines_are_compact = lines.len() < 5;
        let lines = if lines.len() == 5 {
            &mut lines[1..4]
        } else {
            lines
        };
        let (status, keys) = lines.split_at_mut(lines.len() - 1);
        let keys = &mut keys[0];
        let gap = if w >= 110 { 4 } else { 2 };
        if status.len() >= 2 {
            rule(&mut status[1]);
        }
        if let Some(l) = status.first_mut() {
            match &self.input {
                Input::Review { .. } => {
                    let meaning = match self.mode {
                        "Dry run" => "Dry run only. No files will be removed.",
                        "Trash" => "Move to Trash. Space is freed when you empty it.",
                        _ => "Permanently delete the selected items.",
                    };
                    l.add(Warning, meaning);
                    if let Some(x) = current.filter(|x| !x.warn.is_empty()) {
                        l.add(Warning, &format!("  ! {}", x.warn))
                    }
                }
                Input::Help => {}
                _ if grouped => {
                    if w >= 64 {
                        l.add(Bar, "▄ ");
                        l.add(Plain, "Reclaimable    ");
                        l.add(Selected, "▄ ");
                        l.add(Plain, "Selected");
                        if w >= 90 {
                            l.add(Muted, "    Shared paths count once in totals.")
                        }
                    } else {
                        l.add(Strong, &format!("{} reclaimable", human(self.reclaimable)))
                    }
                    if w >= 64 && (w < 145 || lines_are_compact) {
                        l.right(
                            Strong,
                            &format!("{} total", human(self.reclaimable)),
                            l.remaining(),
                        );
                    }
                }
                _ => {
                    if let Some(x) = current {
                        if !x.cleanable && w < 48 {
                            l.add(Warning, "View only  ");
                        }
                        if !x.warn.is_empty() {
                            l.add(Warning, &format!("! {}  ", x.warn))
                        }
                        if self.details {
                            if x.note.is_empty() {
                                l.add(
                                    Plain,
                                    &format!("{}  ·  {} files  ·  {:?}", x.kind, x.files, x.risk),
                                );
                            } else {
                                l.add(Plain, &x.note)
                            }
                        } else {
                            l.tail(Plain, &self.path(x))
                        }
                    }
                }
            }
        }
        match &self.input {
            Input::Review {
                answer, caution, ..
            } => {
                let required = if *caution { "yes" } else { "y" };
                keys.add(Warning, &format!("{}  ", self.mode));
                keys.add(Strong, &format!("Type {required}"));
                if w >= 47 {
                    keys.add(Plain, " then Enter  ·  Esc cancel")
                }
                keys.add(Accent, "  › ");
                keys.tail(Strong, &format!("{answer}▏"));
            }
            Input::Filter => {
                keys.add(Accent, "Filter  › ");
                let value = format!("{}▏", self.query);
                let hint = "Enter apply  ·  Esc clear";
                if value.width() + hint.width() + 3 <= keys.remaining() {
                    keys.add(Strong, &value);
                    keys.right(Muted, hint, keys.remaining());
                } else {
                    keys.tail(Strong, &value);
                }
            }
            Input::Help => action(keys, "Esc", "Back", gap),
            Input::Browse => {
                if w >= 72 {
                    action(keys, "↑↓", "Move", gap)
                }
                if grouped {
                    action(keys, "↵", "Open", gap)
                } else {
                    action(keys, "Space", "Select", gap);
                    if w >= 100 {
                        action(keys, "i", "Details", gap)
                    }
                    if self.category.is_some() || !self.query.is_empty() {
                        action(keys, "Esc", "Back", gap)
                    }
                }
                if w >= 46 {
                    action(keys, "a", "Smart", gap)
                }
                if w >= 92 {
                    action(keys, "u", "Clear", gap)
                }
                if w >= 60 {
                    action(keys, "/", "Filter", gap)
                }
                action(keys, "d", "Review", gap);
                action(keys, "?", "Help", gap);
                if w >= 105 {
                    keys.spaces(keys.remaining().saturating_sub(6))
                }
                action(keys, "q", "Quit", 0);
            }
        }
    }

    pub(super) fn render(&self, width: usize, height: usize, color: bool) -> (Vec<Line>, usize) {
        let margin = if width >= 120 {
            3
        } else {
            usize::from(width >= 54)
        };
        let w = width - 2 * margin;
        let roomy = w >= SPLIT_WIDTH && height >= 29;
        let top = if roomy {
            9
        } else if height >= 17 && w >= 54 {
            3
        } else {
            usize::from(height >= 4)
        };
        let bottom = if height >= 28 {
            5
        } else if height >= 16 {
            3
        } else if height >= 7 {
            2
        } else {
            1
        };
        let mut frame = blank(w, height);
        let (header, rest) = frame.split_at_mut(top);
        let (body, footer) = rest.split_at_mut(rest.len() - bottom);
        if roomy {
            self.header(&mut header[1..7], color);
            rule(&mut header[7]);
        } else if top > 0 {
            self.header(header, color);
            if top > 1 {
                rule(&mut header[2]);
            }
        }
        let grouped = self.grouped();
        let (rows, pos, review) = match &self.input {
            Input::Review { pos, .. } => (self.selection.items.as_slice(), *pos, true),
            _ => (self.visible(), self.pos, false),
        };
        let current = rows.get(pos).copied();
        let mut page = 1;
        if body.is_empty() {
            // Reserve the only available line for the prompt.
        } else if matches!(self.input, Input::Help) {
            let mut help = body.iter_mut();
            if !self.issues.is_empty() {
                if let Some(l) = help.next() {
                    l.add(Warning, "Partial scan")
                }
                for (issue, line) in self.issues.iter().zip(help.by_ref()) {
                    line.add(Plain, issue);
                }
            }
            for (l, (k, v)) in help.zip([
                ("↑ ↓  /  k j", "Move up or down"),
                ("PgUp PgDn", "Move one page"),
                ("g / G", "First or last row"),
                ("Enter", "Open category or toggle item notes"),
                ("Space", "Toggle one item"),
                ("a", "Select recommended items in this view"),
                ("u", "Clear the entire selection"),
                ("/", "Filter by name, type, category or path"),
                ("d", "Review all selected items before cleaning"),
                ("Esc", "Cancel, clear filter or go back"),
                ("q", "Quit without cleaning"),
            ]) {
                l.field(Accent, k, 14);
                l.add(Plain, v)
            }
        } else if rows.is_empty() || (grouped && self.groups.is_empty()) {
            body[0].add(Strong, "No matching items");
            if let Some(l) = body.get_mut(1) {
                l.add(
                    Plain,
                    if !self.query.is_empty() {
                        "Esc clears your filter."
                    } else {
                        "Try a different scan scope or minimum size."
                    },
                )
            }
        } else {
            let split = w >= SPLIT_WIDTH && body.len() >= 9;
            let left = if split { table_width(w) } else { w };
            for line in body.iter_mut() {
                line.width = left;
            }
            page = if grouped {
                self.categories(body, split)
            } else {
                self.list(body, rows, pos, review)
            };
            if split {
                let mut side = blank(w - left - GUTTER, body.len());
                if grouped {
                    self.preview(&self.groups[self.pos], &mut side)
                } else if let Some(x) = current {
                    self.inspector(x, &mut side)
                }
                for (line, info) in body.iter_mut().zip(side) {
                    let mut sep = Line::new(GUTTER);
                    sep.add(Rule, "  │  ");
                    line.join(sep);
                    line.join(info)
                }
            }
        }
        self.footer(footer, current, grouped);
        if margin != 0 {
            for l in &mut frame {
                let mut padded = Line::new(margin);
                std::mem::swap(l, &mut padded);
                l.join(padded)
            }
        }
        (frame, page)
    }
}

pub(super) fn explorer(
    w: usize,
    h: usize,
    dir: &Path,
    entries: &[serde_json::Value],
    pos: usize,
) -> (Vec<Line>, usize) {
    let mut lines = blank(w, h);
    let top = if h >= 6 { 3 } else { usize::from(h >= 3) };
    let page = h.saturating_sub(top + 1).max(1);
    let start = window(entries.len(), pos, page);
    if top > 0 {
        lines[0].add(Brand, " lu-cleaner ");
        lines[0].add(Strong, "  Read only  ");
        lines[0].tail(Plain, &dir.display().to_string());
    }
    if top > 1 {
        rule(&mut lines[1]);
        lines[2].add(Muted, "    NAME");
        lines[2].right(Muted, "ON DISK ", w.saturating_sub(8))
    }
    let largest = entries
        .first()
        .and_then(|x| x["size"].as_u64())
        .unwrap_or_default();
    if entries.is_empty() {
        lines[top].add(Muted, "No entries in this directory")
    }
    for (i, x) in entries.iter().enumerate().skip(start).take(page) {
        let line = &mut lines[top + i - start];
        let size = x["size"].as_u64().unwrap_or_default();
        let bar = if w >= 60 { w / 3 } else { 0 };
        line.add(Accent, if x["dir"] == true { "  ▸ " } else { "    " });
        line.field(
            Plain,
            x["name"].as_str().unwrap_or_default(),
            w.saturating_sub(17 + bar),
        );
        if bar > 0 {
            meter(line, bar, size, largest, 0, Bar)
        }
        line.right(Strong, &format!("{} ", human(size)), 13);
        if i == pos {
            line.focus()
        }
    }
    if h >= 2 {
        let keys = &mut lines[h - 1];
        action(keys, "↑↓", "Move", 3);
        action(keys, "↵", "Open", 3);
        action(keys, "←", "Parent", 3);
        action(keys, "q", "Quit", 0);
    }
    (lines, page)
}

pub(super) fn scanning(
    w: usize,
    h: usize,
    s: &crate::config::Settings,
    scan: &crate::progress::Snapshot,
    elapsed: std::time::Duration,
) -> Vec<Line> {
    let mut lines = blank(w, h);
    let head = &mut lines[0];
    head.add(Brand, " lu-cleaner ");
    head.add(Strong, "  Scanning");
    head.add(
        Accent,
        &".".repeat(1 + (elapsed.as_millis() / 350 % 3) as usize),
    );
    head.pad_to(28);
    head.add(Muted, if s.eco { "eco" } else { "fast" });
    head.add(Plain, &format!("  ·  {:.1}s", elapsed.as_secs_f32()));
    if h < 2 {
        return lines;
    }
    let (body, footer) = lines[1..].split_at_mut(h - 2);
    footer[0].add(Accent, "Ctrl+C");
    footer[0].add(Plain, " cancel");
    footer[0].add(Muted, "    Read-only scan  ·  Review before cleaning");
    let mut rows = body.iter_mut();
    if h >= 13 {
        rule(rows.next().unwrap());
    }
    let Some(status) = rows.next() else {
        return lines;
    };
    if crate::cancelled() {
        status.add(Warning, "Stopping scan…");
    } else if scan.checking {
        status.add(Strong, "Checking running processes and safety rules");
    } else if let Some(total) = scan.total {
        if scan.completed == total {
            status.add(
                Strong,
                if scan.tasks.get("docker") == Some(&None) {
                    "Waiting for Docker"
                } else {
                    "Preparing results"
                },
            );
        } else {
            status.add(
                Strong,
                &format!("Measuring disk usage  {}/{}", scan.completed, total),
            );
            status.spaces(3);
            meter(
                status,
                status.remaining().min(36),
                scan.completed as u64,
                total as u64,
                0,
                Bar,
            );
        }
    } else {
        status.add(Strong, "Looking for cleanup candidates");
    }
    if let Some(line) = rows.next() {
        line.add(Accent, &scan.directories.to_string());
        line.add(
            Plain,
            if scan.directories == 1 {
                " directory visit"
            } else {
                " directory visits"
            },
        );
        if scan.total == Some(scan.completed) {
            line.add(
                Muted,
                &format!(
                    "  ·  {} {} processed",
                    scan.completed,
                    if scan.completed == 1 { "path" } else { "paths" }
                ),
            );
        }
    }
    let history = if h >= 16 { 3 } else { 1 };
    for (index, line) in rows.by_ref().take(history).enumerate() {
        if let Some(path) = scan.recent.get(index) {
            if index == 0 {
                line.add(Muted, "Recent  ");
            } else {
                line.spaces(8);
            }
            let ink = if index == 0 { Plain } else { Muted };
            if let Ok(rel) = path.strip_prefix(&s.home) {
                line.tail(ink, &format!("~/{}", rel.display()));
            } else {
                line.tail(ink, &path.to_string_lossy());
            }
        }
    }
    if h >= 13 {
        rows.next();
        let title = rows.next().unwrap();
        title.add(Muted, "SOURCE");
        title.pad_to(22);
        title.add(Muted, "BEFORE FILTERS");
    }
    for (line, (name, found)) in rows.zip(&scan.tasks) {
        line.add(
            if found.is_some() { Good } else { Accent },
            if found.is_some() { "✓  " } else { "›  " },
        );
        let label = match *name {
            "artifacts" => "Build artifacts",
            "catalog" => "App catalog",
            "worktrees" => "Git worktrees",
            "tools" => "Tools & devices",
            "docker" => "Docker",
            other => other,
        };
        line.field(Plain, label, 19);
        match found {
            None => line.add(Accent, "Scanning…"),
            Some(n) => line.add(Muted, &count(*n)),
        }
    }
    lines
}

impl Picker<'_> {
    pub(super) fn cleanup_view(
        &self,
        w: usize,
        h: usize,
        state: &super::Cleanup<'_>,
    ) -> (Vec<Line>, usize) {
        let mut lines = blank(w, h);
        let done = state.rows.len();
        let dry = self.mode == "Dry run";
        let issue = state.failed > 0 || state.skipped > 0 || state.error.is_some();
        let header = &mut lines[0];
        header.add(Brand, " lu-cleaner ");
        header.add(Strong, &format!("  {}  ·  ", self.mode));
        if state.finished {
            if state.error.is_some() && done < state.total {
                header.add(Warning, "Stopped");
            } else if issue {
                header.add(Warning, "Finished with issues");
            } else {
                header.add(Good, "Finished");
            }
        } else {
            header.add(Accent, if dry { "Simulating…" } else { "Cleaning…" });
        }
        header.add(Muted, &format!("  ·  {:.1}s", state.elapsed.as_secs_f32()));
        if h < 2 {
            return (lines, 1);
        }
        let (body, footer) = lines[1..].split_at_mut(h - 2);
        if state.finished {
            action(&mut footer[0], "q", "close", 3);
            action(&mut footer[0], "↑↓", "browse results", 3);
            action(&mut footer[0], "Enter", "close", 3);
        } else {
            action(&mut footer[0], "Ctrl+C", "stop", 3);
            footer[0].add(
                Muted,
                if dry {
                    "No files will be removed"
                } else {
                    "Completed operations stay in effect"
                },
            );
        }
        let mut rows = body.iter_mut();
        if h >= 12 {
            rule(rows.next().unwrap());
        }
        if let Some(line) = rows.next() {
            line.add(Strong, &format!("{done}/{} items  ", state.total));
            meter(
                line,
                line.remaining().min(48),
                done as u64,
                state.total as u64,
                0,
                if state.finished && !issue { Good } else { Bar },
            );
        }
        if let Some(line) = rows.next() {
            let successful = done - state.failed - state.skipped - state.covered;
            line.add(
                Good,
                &format!("{successful} {}", if dry { "simulated" } else { "done" }),
            );
            for (num, label) in [
                (state.skipped, "skipped"),
                (state.failed, "failed"),
                (state.covered, "covered"),
            ] {
                if num > 0 {
                    line.add(
                        if label == "covered" { Muted } else { Warning },
                        &format!("  ·  {num} {label}"),
                    );
                }
            }
        }
        if let Some(line) = rows.next() {
            if dry {
                line.add(Accent, "Dry run  ·  ");
            }
            line.add(Strong, &human(state.estimated));
            line.add(Plain, " estimated freed  ·  ");
            line.add(Strong, &human(state.trashed));
            line.add(Plain, " to Trash");
        }
        if h >= 12 {
            rows.next();
        }
        let focus = state.active.or_else(|| {
            state
                .rows
                .get(state.pos)
                .map(|(item, status, _)| (*item, *status))
        });
        if let Some(line) = rows.next() {
            if let Some((item, phase)) = focus {
                line.add(Accent, phase);
                line.add(Muted, &format!("  {}  ", human(item.size)));
                line.add(Strong, &item.name);
            } else if !state.finished {
                line.add(Muted, "Preparing selection…");
            }
        }
        if let Some(line) = rows.next() {
            if let Some((item, _)) = focus {
                line.tail(Plain, &self.path(item));
            }
        }
        if let Some(line) = rows.next() {
            if let Some(message) = state
                .error
                .as_ref()
                .filter(|_| done < state.total || state.failed == 0)
            {
                line.add(Warning, message);
            } else if state.active.is_none() {
                if let Some((_, _, message)) = state.rows.get(state.pos) {
                    line.add(Warning, message);
                }
            }
        }
        if let Some(title) = rows.next() {
            title.field(Muted, "RESULT", 11);
            title.right(Muted, "SIZE", 10);
            title.add(Muted, "  ITEM");
        }
        let page = rows.len().max(1);
        let first = window(done, state.pos, page);
        for (i, line) in rows.enumerate() {
            let Some((item, status, message)) = state.rows.get(first + i) else {
                break;
            };
            let ink = match *status {
                "done" | "dry-run" => Good,
                "covered" => Muted,
                _ => Warning,
            };
            line.field(ink, status, 11);
            line.right(Plain, &human(item.size), 10);
            line.spaces(2);
            if w >= 75 {
                line.field(Plain, &item.name, (w - 23) / 2);
                line.spaces(2);
                if message.is_empty() {
                    line.tail(Muted, &self.path(item));
                } else {
                    line.add(ink, message);
                }
            } else {
                line.add(Plain, &item.name);
            }
            if state.finished && first + i == state.pos {
                line.focus();
            }
        }
        (lines, page)
    }
}
