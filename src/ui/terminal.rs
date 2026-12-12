//! Terminal cells and a small line diff. Only changed lines cross the TTY.
use crate::safe;
use anyhow::Result;
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    execute, queue,
    style::{Attribute, Color, Print, SetAttribute, SetBackgroundColor, SetForegroundColor},
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::{
    io::{self, Write},
    sync::LazyLock,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(super) enum Ink {
    Plain,
    Strong,
    Accent,
    Good,
    Warning,
    Muted,
    Rule,
    Track,
    Bar,
    Selected,
    Brand,
    Focus,
    FocusBar,
    FocusSelected,
    FocusTrack,
    Pixels(u8, u8),
}

// Many terminals advertise a background via COLORFGBG. Never issue an OSC
// query that could delay startup or consume a user's first keystroke.
static DARK: LazyLock<bool> = LazyLock::new(|| {
    std::env::var("COLORFGBG")
        .ok()
        .and_then(|v| v.rsplit(';').next()?.parse::<u8>().ok())
        .is_some_and(|bg| matches!(bg, 0..=6 | 8 | 16..=21 | 232..=243))
});

impl Ink {
    fn apply(self, out: &mut impl Write, color: bool) -> io::Result<()> {
        use Ink::*;
        if !color {
            return match self {
                Focus | FocusBar | FocusSelected | FocusTrack | Brand => {
                    queue!(out, SetAttribute(Attribute::Reverse))
                }
                Strong | Accent | Good | Warning => queue!(out, SetAttribute(Attribute::Bold)),
                _ => Ok(()),
            };
        }
        // Use the terminal's own paper and foreground. The blue highlight has
        // an explicit foreground too, so it works on both white and dark themes.
        let (fg, bg, bold) = match self {
            Plain => return Ok(()),
            Strong => (0, 0, true),
            Accent => (if *DARK { 111 } else { 63 }, 0, true),
            Good => (if *DARK { 79 } else { 29 }, 0, true),
            Warning => (if *DARK { 215 } else { 130 }, 0, true),
            Muted => (if *DARK { 247 } else { 243 }, 0, false),
            Rule | Track => (246, 0, false),
            Bar => (if *DARK { 105 } else { 63 }, 0, false),
            Selected => (36, 0, false),
            Brand | Focus => (231, 26, true),
            FocusBar => (153, 26, false),
            FocusSelected => (122, 26, false),
            FocusTrack => (33, 26, false),
            Pixels(top, bottom) => (top, bottom, false),
        };
        if bg != 0 {
            queue!(out, SetBackgroundColor(Color::AnsiValue(bg)))?
        }
        if fg != 0 {
            queue!(out, SetForegroundColor(Color::AnsiValue(fg)))?
        }
        if matches!(self, Rule | Track) {
            queue!(out, SetAttribute(Attribute::Dim))?
        }
        if bold {
            queue!(out, SetAttribute(Attribute::Bold))?
        }
        Ok(())
    }
}

pub(super) fn colors(disabled: bool) -> bool {
    !disabled
        && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
        && std::env::var_os("TERM").is_none_or(|v| v != "dumb")
}

// Measure terminal cells rather than bytes. Truncate paths at the *start*
// to keep the identifying project and file name in view.
fn fit(value: &str, width: usize, tail: bool) -> String {
    if width == 0 {
        return String::new();
    }
    let text = safe(value);
    if text.width() <= width {
        return text;
    }
    let mut budget = width - 1;
    let fits = |c: &char| {
        let w = c.width().unwrap_or(0);
        if w > budget {
            return false;
        }
        budget -= w;
        true
    };
    // Variation selectors can change a preceding character's display width.
    // Recheck the bounded substring before adding the ellipsis.
    if tail {
        let len: usize = text
            .chars()
            .rev()
            .take_while(fits)
            .map(char::len_utf8)
            .sum();
        let mut suffix = &text[text.len() - len..];
        while suffix.width() >= width {
            suffix = &suffix[suffix.chars().next().unwrap().len_utf8()..];
        }
        format!("…{suffix}")
    } else {
        let mut head: String = text.chars().take_while(fits).collect();
        while head.width() >= width {
            head.pop();
        }
        head.push('…');
        head
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Line {
    pub width: usize,
    used: usize,
    spans: Vec<(Ink, String)>,
}
impl Line {
    pub fn new(width: usize) -> Self {
        Self {
            width,
            used: 0,
            spans: Vec::new(),
        }
    }
    pub fn remaining(&self) -> usize {
        self.width.saturating_sub(self.used)
    }
    fn append(&mut self, ink: Ink, s: String) {
        if s.is_empty() {
            return;
        }
        self.used += s.width();
        if let Some((last, text)) = self.spans.last_mut() {
            if *last == ink {
                text.push_str(&s);
                return;
            }
        }
        self.spans.push((ink, s));
    }
    pub fn add(&mut self, ink: Ink, text: &str) {
        self.append(ink, fit(text, self.remaining(), false));
    }
    pub fn tail(&mut self, ink: Ink, text: &str) {
        self.append(ink, fit(text, self.remaining(), true));
    }
    pub fn spaces(&mut self, n: usize) {
        self.append(Ink::Plain, " ".repeat(n.min(self.remaining())));
    }
    pub fn pad_to(&mut self, col: usize) {
        self.spaces(col.saturating_sub(self.used))
    }
    pub fn field(&mut self, ink: Ink, text: &str, width: usize) {
        let end = self.used + width;
        self.append(ink, fit(text, width.min(self.remaining()), false));
        self.spaces(end.saturating_sub(self.used));
    }
    pub fn path_field(&mut self, text: &str, width: usize) {
        let end = self.used + width;
        self.append(Ink::Plain, fit(text, width.min(self.remaining()), true));
        self.pad_to(end);
    }
    pub fn right(&mut self, ink: Ink, text: &str, width: usize) {
        let w = width.min(self.remaining());
        let s = fit(text, w, false);
        self.spaces(w.saturating_sub(s.width()));
        self.append(ink, s);
    }
    pub fn focus(&mut self) {
        use Ink::*;
        self.spaces(self.remaining());
        for (ink, _) in &mut self.spans {
            *ink = match ink {
                Bar => FocusBar,
                Selected => FocusSelected,
                Track => FocusTrack,
                _ => Focus,
            }
        }
    }
    pub fn join(&mut self, other: Self) {
        self.spaces(self.remaining());
        self.width += other.width;
        self.used += other.used;
        self.spans.extend(other.spans);
    }
    // Skip unchanged runs on both sides of the edit, including the opposite
    // pane. A suffix can stay put only if it still starts at the same column.
    fn draw(
        &self,
        out: &mut impl Write,
        color: bool,
        at: MoveTo,
        previous: Option<&Self>,
    ) -> io::Result<()> {
        let mut spans = self.spans.as_slice();
        let mut x = at.0;
        if let Some(old) = previous {
            let prefix = spans
                .iter()
                .zip(&old.spans)
                .take_while(|(a, b)| a == b)
                .count();
            if prefix == spans.len() && prefix == old.spans.len() {
                return Ok(());
            }
            x += spans[..prefix]
                .iter()
                .map(|(_, text)| text.width() as u16)
                .sum::<u16>();
            spans = &spans[prefix..];
            if old.used == self.used {
                let suffix = spans
                    .iter()
                    .rev()
                    .zip(old.spans[prefix..].iter().rev())
                    .take_while(|(a, b)| a == b)
                    .count();
                spans = &spans[..spans.len() - suffix];
            }
        } else if spans.is_empty() {
            return Ok(());
        }
        queue!(out, MoveTo(x, at.1))?;
        let mut active = Ink::Plain;
        for (ink, s) in spans {
            if *ink != active {
                if active != Ink::Plain {
                    queue!(out, SetAttribute(Attribute::Reset))?
                }
                ink.apply(out, color)?;
                active = *ink;
            }
            // The monochrome bar uses texture instead of hue for the portion selected.
            match (color, ink) {
                (false, Ink::Selected | Ink::FocusSelected) => {
                    queue!(out, Print(s.replace('▄', "▓")))?
                }
                (false, Ink::Track | Ink::FocusTrack) => queue!(out, Print(s.replace('▄', "─")))?,
                (false, Ink::Bar | Ink::FocusBar | Ink::Warning) => {
                    queue!(out, Print(s.replace('▄', "█")))?
                }
                _ => queue!(out, Print(s))?,
            }
        }
        if active != Ink::Plain {
            queue!(out, SetAttribute(Attribute::Reset))?
        }
        if previous.is_some_and(|old| old.used > self.used) {
            queue!(out, Clear(ClearType::UntilNewLine))?;
        }
        Ok(())
    }
    #[cfg(test)]
    pub fn text(&self) -> String {
        self.spans.iter().map(|(_, s)| s.as_str()).collect()
    }
}

pub(super) struct Screen {
    pub color: bool,
    last: Vec<Line>,
    size: (u16, u16),
}

impl Screen {
    pub fn begin(no_color: bool) -> Result<Self> {
        terminal::enable_raw_mode()?;
        let screen = Self {
            color: colors(no_color),
            last: vec![],
            size: (0, 0),
        };
        execute!(
            io::stdout(),
            EnterAlternateScreen,
            Hide,
            SetAttribute(Attribute::Reset)
        )?;
        Ok(screen)
    }
    pub fn size(&mut self) -> Result<(usize, usize)> {
        let size = terminal::size()?;
        if self.size != size {
            self.size = size;
            self.last.clear();
        }
        // Leave the final cell alone even on terminals with immediate wrap.
        Ok((
            usize::from(size.0.saturating_sub(1)).clamp(1, 180),
            usize::from(size.1).max(1),
        ))
    }
    pub fn paint(&mut self, lines: Vec<Line>) -> Result<()> {
        let mut buf = Vec::new();
        if self.last.is_empty() {
            queue!(buf, Clear(ClearType::All))?;
        }
        let x = self.size.0.saturating_sub(181) / 2;
        for (y, line) in lines.iter().enumerate() {
            line.draw(&mut buf, self.color, MoveTo(x, y as u16), self.last.get(y))?;
        }
        let mut out = io::stdout().lock();
        out.write_all(&buf)?;
        out.flush()?;
        self.last = lines;
        Ok(())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            SetAttribute(Attribute::Reset),
            Show,
            LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_unicode_and_control_characters_to_the_available_cells() {
        for s in [
            "abcde",
            "🧹🧹🧹",
            "工房/さくら",
            "e\u{301}té",
            "❤️❤️❤️",
            "a\x1b[2J\nb\t",
        ] {
            for w in 0..10 {
                for tail in [true, false] {
                    let result = fit(s, w, tail);
                    assert!(result.width() <= w, "{s:?} became {result:?} at {w}");
                    assert!(!result.chars().any(char::is_control))
                }
            }
        }
        assert_eq!(fit("project/target", 7, true), "…target");
    }

    #[test]
    fn incremental_draw_keeps_unchanged_columns_and_erases_stale_text() {
        let line = |value: &str| {
            let mut l = Line::new(50);
            l.add(Ink::Plain, "文 ");
            l.add(Ink::Strong, value);
            l.add(Ink::Muted, " unchanged");
            l
        };
        let mut bytes = Vec::new();
        let at = MoveTo(0, 0);
        let first = line("old");
        first.draw(&mut bytes, false, at, Some(&first)).unwrap();
        assert!(bytes.is_empty());
        line("new")
            .draw(&mut bytes, false, at, Some(&first))
            .unwrap();
        let output = std::str::from_utf8(&bytes).unwrap();
        assert!(output.starts_with("\x1b[1;4H"));
        assert!(output.contains("new") && !output.contains("unchanged"));
        bytes.clear();
        Line::new(50)
            .draw(&mut bytes, false, at, Some(&first))
            .unwrap();
        assert!(bytes.ends_with(b"\x1b[K"));
    }

    #[test]
    fn monochrome_keeps_the_cursor_and_distinct_bar_textures() {
        let mut l = Line::new(3);
        l.add(Ink::Selected, "▄");
        l.add(Ink::Bar, "▄");
        l.add(Ink::Track, "▄");
        l.focus();
        let mut bytes = Vec::new();
        l.draw(&mut bytes, false, MoveTo(0, 0), None).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains("[38;") && !text.contains("[48;"));
        assert!(
            text.contains("[7m") && text.contains('▓') && text.contains('█') && text.contains('─')
        );
    }
}
