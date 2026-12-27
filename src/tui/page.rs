//! What every screen is laid out with: wrapped text above, the list or
//! form in the middle, and the key help at the bottom.

use std::{ops::Range, sync::LazyLock};

use crossterm::event::KeyCode;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use crate::store::JobStatus;

pub const NOTE: Style = Style::new().fg(Color::Indexed(11));
pub const ERROR: Style = Style::new().fg(Color::Indexed(9));
pub const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
pub const DIM: Style = Style::new().add_modifier(Modifier::DIM);

/// Accent colors are exact rather than from the 16-color palette: a
/// terminal theme can put two palette entries close enough together to
/// make the selected row unreadable.
pub static ACCENT: LazyLock<Color> = LazyLock::new(|| rgb(0x5F, 0xD6, 0xC9));
pub static HIGHLIGHT: LazyLock<Style> = LazyLock::new(|| BOLD.fg(rgb(0x0B, 0x0B, 0x0B)).bg(*ACCENT));

/// The nearest of the 256 indexed colors, unless the terminal says it
/// has more: one that doesn't misreads a 24-bit color as other codes.
pub fn rgb(r: u8, g: u8, b: u8) -> Color {
    static TRUECOLOR: LazyLock<bool> =
        LazyLock::new(|| cfg!(windows) || std::env::var("COLORTERM").is_ok_and(|v| v == "truecolor" || v == "24bit"));
    if *TRUECOLOR {
        return Color::Rgb(r, g, b);
    }
    // The cube's steps are 0, 95, 135, 175, 215 and 255.
    let step = |v: u8| {
        if v < 48 {
            0
        } else if v < 115 {
            1
        } else {
            (v - 35) / 40
        }
    };
    Color::Indexed(16 + 36 * step(r) + 6 * step(g) + step(b))
}

pub fn status_style(s: JobStatus) -> Style {
    Style::new().fg(Color::Indexed(match s {
        JobStatus::Queued | JobStatus::Canceled => 8,
        JobStatus::Active => 11,
        JobStatus::Paused => 3,
        JobStatus::Completed => 10,
        JobStatus::Seeding => 14,
        JobStatus::Failed => 9,
    }))
}

pub struct Page {
    pub width: usize,
    pub height: usize,
    pub body: Vec<Line<'static>>,
    foot: Vec<Line<'static>>,
    focus: usize,
}

impl Page {
    pub fn new(area: Rect) -> Self {
        Self { width: area.width.into(), height: area.height.into(), body: vec![], foot: vec![], focus: 0 }
    }

    /// A paragraph, wrapped to the screen.
    pub fn text(&mut self, style: Style, s: impl AsRef<str>) {
        for l in s.as_ref().lines() {
            self.spans(1, vec![Span::styled(l.to_string(), style)]);
        }
    }

    pub fn spans(&mut self, indent: usize, spans: Vec<Span<'static>>) {
        self.body.extend(wrap(&spans.into(), indent, self.width));
    }

    /// One line exactly as given, cut off at the screen's edge.
    pub fn line(&mut self, l: impl Into<Line<'static>>) {
        self.body.push(l.into());
    }

    /// Keeps the last line added on screen when they don't all fit.
    pub fn focus(&mut self) {
        self.focus = self.body.len().saturating_sub(1);
    }

    pub fn foot(&mut self, style: Style, s: &str) {
        for l in s.lines() {
            self.foot.extend(wrap(&Line::styled(l.to_string(), style), 1, self.width));
        }
    }

    pub fn help(&mut self, s: &str) {
        self.foot.push(Line::default());
        self.foot(DIM, s);
    }

    pub fn foot_height(&self) -> usize {
        self.foot.len()
    }

    /// The lines left between what's been added so far.
    pub fn room(&self) -> usize {
        self.height.saturating_sub(self.body.len() + self.foot.len())
    }

    /// Adds the part of a list that fits, `row` drawing one item, around
    /// the cursor. Call it last.
    pub fn list(&mut self, len: usize, cursor: usize, mut row: impl FnMut(usize) -> Line<'static>) {
        // Two lines go to the position, needed or not, so a list doesn't
        // change size when it outgrows the screen.
        let shown = window(cursor, self.room().saturating_sub(2).max(3), len);
        for i in shown.clone() {
            let l = row(i);
            self.line(l);
            if i == cursor {
                self.focus();
            }
        }
        if shown.len() < len {
            self.line("");
            self.text(DIM, format!("({}-{} of {len})", shown.start + 1, shown.end));
        }
    }

    pub fn draw(self, frame: &mut Frame) {
        let min = self.height.min(4);
        let room = self.height.saturating_sub(self.foot.len()).max(min);
        let skip = if self.body.len() > room { (self.focus + 1).saturating_sub(room) } else { 0 };
        let lines = self.body.into_iter().skip(skip).take(room).chain(self.foot);
        for (line, row) in lines.zip(frame.area().rows()) {
            frame.render_widget(line, row);
        }
    }
}

/// The `rows` items to show of `len`, with the cursor in the middle
/// where the list's ends allow it.
pub fn window(cursor: usize, rows: usize, len: usize) -> Range<usize> {
    let start = cursor.saturating_sub(rows / 2).min(len.saturating_sub(rows));
    start..(start + rows).min(len)
}

/// Where a movement key takes a list's cursor; `None` for other keys.
pub fn moved(code: KeyCode, cursor: usize, len: usize, page: usize) -> Option<usize> {
    let to = match code {
        KeyCode::Up | KeyCode::Char('k') => cursor.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => cursor + 1,
        KeyCode::PageUp | KeyCode::Char('b') => cursor.saturating_sub(page),
        KeyCode::PageDown | KeyCode::Char('f') => cursor + page,
        KeyCode::Home | KeyCode::Char('g') => 0,
        KeyCode::End | KeyCode::Char('G') => len,
        _ => return None,
    };
    Some(to.min(len.saturating_sub(1)))
}

pub fn mark(current: bool) -> &'static str {
    if current { "> " } else { "  " }
}

pub fn check(on: bool) -> &'static str {
    if on { "[x]" } else { "[ ]" }
}

pub fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

fn wrap(text: &Line, indent: usize, width: usize) -> Vec<Line<'static>> {
    let width = width.saturating_sub(indent + 1).max(1);
    let cells: Vec<(&str, Style)> = text.styled_graphemes(Style::new()).map(|g| (g.symbol, g.style)).collect();
    let mut rest = &cells[..];
    let mut lines = vec![];
    loop {
        let mut used = 0;
        let mut end = rest
            .iter()
            .take_while(|c| {
                used += c.0.width();
                used <= width
            })
            .count();
        if end < rest.len() {
            end = (1..=end).rev().find(|&i| rest[i].0 == " ").unwrap_or(end.max(1));
        }
        let mut line = Line::from(" ".repeat(indent));
        for run in rest[..end].chunk_by(|a, b| a.1 == b.1) {
            line.push_span(Span::styled(run.iter().map(|c| c.0).collect::<String>(), run[0].1));
        }
        lines.push(line);
        rest = &rest[end..];
        rest = &rest[rest.iter().take_while(|c| c.0 == " ").count()..];
        if rest.is_empty() {
            return lines;
        }
    }
}

/// `s` cut to `w` terminal cells, marking the cut. Cells, not
/// characters: a CJK character or emoji takes two.
pub fn cut(s: &str, w: usize) -> String {
    let span = Span::raw(s);
    let clean: String = span.styled_graphemes(Style::new()).map(|g| g.symbol).collect();
    if clean.width() <= w {
        return clean;
    }
    let mut used = 1;
    let fits = |g: &ratatui::text::StyledGrapheme| {
        used += g.symbol.width();
        used <= w
    };
    let kept: String = span.styled_graphemes(Style::new()).take_while(fits).map(|g| g.symbol).collect();
    kept + if w > 0 { "…" } else { "" }
}

/// [`cut`], then padded to exactly `w`.
pub fn fit(s: &str, w: usize) -> String {
    let mut s = cut(s, w);
    s.extend(std::iter::repeat_n(' ', w - s.width()));
    s
}
