//! What every screen is laid out with: the sections along the top, the
//! water's surface below them, glasses on the water, and the keys at the
//! bottom.

use std::ops::Range;

use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use super::paint::{self, BAD, DARK, GOOD, Ground, INK, LIGHT, PAUSED, PILL, SHEET, SOFT, Terminal, WATER, WHITE, Wave};

pub const SECTIONS: [&str; 4] = ["Downloads", "Servers", "Share", "Settings"];

/// A key, and what it does.
pub type Key = (&'static str, &'static str);

/// What's the same on every screen.
#[derive(Clone)]
pub struct Sea {
    pub terminal: Terminal,
    pub wave: Wave,
    /// Of [`SECTIONS`].
    pub section: usize,
    pub sharing: bool,
    /// How fast it's going, if it is.
    pub speed: String,
}

/// How a screen begins, below the sections.
#[derive(Default)]
pub struct Head {
    pub name: Vec<Span<'static>>,
    /// In large digits where there's room, and its unit.
    pub number: Option<(String, String)>,
    pub line: String,
    /// The water stands this high behind the number, whatever the speed.
    pub level: Option<f64>,
}

/// What a glass holds.
#[derive(Clone, Default)]
pub struct Glass {
    /// Which part of it is full, both from 0 to 1.
    pub water: Range<f64>,
    pub paused: bool,
    pub failed: bool,
    /// Three lines high.
    pub tall: bool,
    /// How far the water leans over, in cells.
    pub lean: isize,
}

/// A line of a screen, or three.
#[derive(Default)]
pub struct Row {
    /// In front of the rest, which then lines up behind it.
    pub mark: Option<Span<'static>>,
    /// The first of these is cut where there isn't room.
    pub left: Vec<Span<'static>>,
    pub right: Vec<Span<'static>>,
    pub glass: Option<Glass>,
    /// The one that keys apply to.
    pub here: bool,
}

impl Row {
    pub fn new(mark: Span<'static>, left: Vec<Span<'static>>, right: impl Into<Span<'static>>) -> Self {
        Self { mark: Some(mark), left, right: vec![right.into()], ..Default::default() }
    }

    pub fn on(self, glass: Glass) -> Self {
        Self { glass: Some(glass), ..self }
    }

    pub fn here(self, here: bool) -> Self {
        Self { here, ..self }
    }

    fn height(&self) -> usize {
        if self.glass.as_ref().is_some_and(|g| g.tall) { 3 } else { 1 }
    }
}

impl From<Line<'static>> for Row {
    fn from(l: Line<'static>) -> Self {
        Self { left: l.spans, ..Default::default() }
    }
}

/// On top of a screen, until it's been answered.
pub struct Sheet {
    pub title: String,
    pub lines: Vec<Line<'static>>,
    pub keys: Vec<Key>,
}

pub struct Page {
    pub width: usize,
    pub height: usize,
    sea: Sea,
    head: Head,
    rows: Vec<Row>,
    /// The row to keep on screen.
    focus: usize,
    /// The part of a list that's shown, if it isn't all of it: how many
    /// rows come before it, where it starts, and how long it is.
    bar: Option<(usize, usize, usize)>,
    /// Beside the rows.
    code: Vec<String>,
    notes: Vec<Line<'static>>,
    keys: Vec<Key>,
    sheet: Option<Sheet>,
}

/// Where the parts of a screen are, counted in lines.
struct Layout {
    sections: usize,
    name: usize,
    digits: Option<usize>,
    line: usize,
    wave: Range<usize>,
    /// Where the sea starts, and the rows.
    surface: usize,
    top: usize,
    bottom: usize,
}

impl Page {
    pub fn new(area: Rect, sea: Sea) -> Self {
        Self {
            width: area.width.into(),
            height: area.height.into(),
            sea,
            head: Head::default(),
            rows: vec![],
            focus: 0,
            bar: None,
            code: vec![],
            notes: vec![],
            keys: vec![],
            sheet: None,
        }
    }

    pub fn head(&mut self, head: Head) {
        self.head = head;
    }

    /// Something for a camera to read, if there's room for it beside what's
    /// written. Call it before the rest.
    pub fn code(&mut self, lines: Vec<String>) -> bool {
        let fits = !lines.is_empty() && self.width >= 72 && self.height >= lines.len() + 4;
        if fits {
            self.code = lines;
        }
        fits
    }

    /// A paragraph, wrapped to the screen.
    pub fn text(&mut self, spans: impl Into<Line<'static>>) {
        let room = self.width.saturating_sub(2 * self.margin() + self.beside());
        self.rows.extend(wrap(&spans.into(), room).into_iter().map(Row::from));
    }

    pub fn heading(&mut self, s: impl Into<String>) {
        self.gap();
        self.row(Line::from(bold(s.into())));
    }

    /// An empty line, except at the top.
    pub fn gap(&mut self) {
        if !self.rows.is_empty() {
            self.row(Row::default());
        }
    }

    pub fn row(&mut self, row: impl Into<Row>) {
        let row = row.into();
        if row.here {
            self.focus = self.rows.len();
        }
        self.rows.push(row);
    }

    /// Something to tell, right above the keys.
    pub fn note(&mut self, color: Color, s: &str) {
        let lines = s
            .lines()
            .flat_map(|l| wrap(&Line::styled(l.to_string(), Style::new().fg(color)), self.width.saturating_sub(2 * self.margin())));
        self.notes.extend(lines.collect::<Vec<_>>());
        // An error can go on and on. There's more room for it elsewhere.
        self.notes.truncate(4);
    }

    /// The most useful first. "?" shows the rest.
    pub fn keys(&mut self, keys: &[Key]) {
        self.keys = keys.to_vec();
    }

    pub fn sheet(&mut self, sheet: Sheet) {
        self.sheet = Some(sheet);
    }

    /// Between the edges and what's written on the water.
    fn margin(&self) -> usize {
        match self.width {
            90.. => 5,
            60.. => 3,
            _ => 2,
        }
    }

    /// What the code takes up, at the right.
    fn beside(&self) -> usize {
        self.code.first().map_or(0, |l| l.width() + 3)
    }

    /// How wide a glass is inside, from where its text starts.
    pub fn inner(&self) -> usize {
        self.width.saturating_sub(2 * self.margin() + 6 + self.beside())
    }

    /// Whether there's hardly room for a word and what's beside it.
    pub fn narrow(&self) -> bool {
        self.inner() < 40
    }

    /// The lines there are for rows.
    pub fn room(&self) -> usize {
        let l = self.layout();
        (l.bottom - l.top).saturating_sub(self.rows.iter().map(Row::height).sum())
    }

    fn layout(&self) -> Layout {
        let (h, head) = (self.height, &self.head);
        let tall = h >= 30;
        let large = head.number.is_some() && h >= 24 && self.width >= 58;
        let sections = usize::from(tall);
        let mut y = sections + 1;
        // As much air as there is room for.
        let airy = tall || large || h >= 24;
        if airy {
            y += 1;
        }
        let name = y;
        if !head.name.is_empty() {
            y += if tall && large { 2 } else { 1 };
        }
        let line = y;
        let mut digits = None;
        if large {
            digits = Some(y);
            y += if tall { 6 } else { 5 };
        } else if !head.line.is_empty() {
            y += 1;
        }
        let waves = match h {
            _ if !self.code.is_empty() && h < self.code.len() + 8 => 0,
            30.. if large => 4,
            18.. => 2,
            _ => 0,
        };
        let behind = head.level.filter(|_| large).map(|_| sections + 1);
        let wave = behind.unwrap_or(y)..y + waves;
        let surface = wave.end;
        let top = if airy || (y == 1 && h >= 12) { surface + 1 } else { surface };
        // A line is kept for notes, so that nothing moves when there's one.
        let bottom = h.saturating_sub(1 + self.notes.len().max(usize::from(h >= 12))).max(top);
        Layout { sections, name, digits, line, wave, surface, top, bottom }
    }

    /// Adds the part of a long list that fits, around the cursor. `tall`
    /// says how many lines an item takes and `rows` makes them. Call it last.
    pub fn list(&mut self, len: usize, cursor: usize, tall: impl Fn(usize) -> usize, mut rows: impl FnMut(usize) -> Vec<Row>) {
        let room = self.room().max(1);
        let (mut before, mut all) = (0, 0);
        for i in 0..len {
            if i < cursor {
                before += tall(i);
            }
            all += tall(i);
        }
        if len == 0 {
            return;
        }
        // The cursor is in the middle, where the list's ends allow it.
        let from = (before + tall(cursor) / 2).saturating_sub(room / 2).min(all.saturating_sub(room)).min(before);
        let (mut y, mut first) = (0, None);
        let above = self.rows.len();
        for i in 0..len {
            if y >= from && first.is_none_or(|f| y < f + room) {
                first = first.or(Some(y));
                for r in rows(i) {
                    self.row(r);
                }
            }
            y += tall(i);
        }
        if all > room {
            self.bar = Some((above, from, all));
        }
    }

    pub fn draw(mut self, buf: &mut Buffer) {
        let l = self.layout();
        let ground = Ground { surface: l.surface, height: self.height };
        for y in 0..self.height {
            let row = Rect::new(0, y as u16, self.width as u16, 1);
            buf.set_style(row, Style::new().fg(WHITE).bg(ground.at(y)));
        }
        if l.surface < self.height {
            let mut wave = self.sea.wave;
            if let Some(level) = self.head.level.filter(|_| l.digits.is_some()) {
                // Calmer, for that to be seen.
                (wave.level, wave.swell) = (level, wave.swell * 0.3);
            }
            wave.draw(buf, l.wave.clone());
        }
        self.draw_sections(buf, l.sections);
        self.draw_head(buf, &l);
        self.draw_rows(buf, &l, ground);
        let x = self.width.saturating_sub(self.margin() + self.beside()) + 3;
        for (y, line) in (l.top..l.bottom).zip(&self.code) {
            self.put(buf, x, y, &[Span::styled(line.clone(), Style::new().fg(LIGHT).bg(DARK))], self.width);
        }
        let y = self.height.saturating_sub(1 + self.notes.len());
        for (y, note) in (y..).zip(std::mem::take(&mut self.notes)) {
            self.put(buf, self.margin(), y, &note.spans, self.width);
        }
        self.draw_keys(buf);
        if let Some(sheet) = &self.sheet {
            self.draw_sheet(buf, sheet);
        }
        self.sea.terminal.fit(buf, ground);
    }

    /// Writes in at most `room` cells, and returns where it ends.
    fn put(&self, buf: &mut Buffer, x: usize, y: usize, spans: &[Span], room: usize) -> usize {
        if y >= self.height || x >= self.width {
            return x;
        }
        let end = (x + room).min(self.width);
        spans.iter().fold(x, |x, s| {
            for x in x..end.min(x + s.width()) {
                paint::clear(&mut buf[(x as u16, y as u16)]);
            }
            // Not in the color of whatever was there before.
            let style = Style::new().fg(WHITE).patch(s.style);
            if x >= end { x } else { buf.set_stringn(x as u16, y as u16, &s.content, end - x, style).0.into() }
        })
    }

    fn draw_sections(&self, buf: &mut Buffer, y: usize) {
        let names = SECTIONS.map(|s| if s == "Share" && self.sea.sharing { "Share ●" } else { s });
        let all: usize = names.iter().map(|n| n.width() + 2).sum();
        // First the name goes, then the room between them.
        let (mut x, gap) = match self.width {
            w if w > all + 20 => (11, 3),
            w if w > all + 9 => (2, 3),
            _ => (1, 0),
        };
        if x == 11 {
            self.put(buf, 3, y, &[bold("godl")], 8);
        }
        for (i, name) in names.into_iter().enumerate() {
            let on = i == self.sea.section;
            let style = if on { Style::new().fg(WHITE).bg(PILL).add_modifier(Modifier::BOLD) } else { Style::new().fg(SOFT) };
            let end = self.put(buf, x, y, &[Span::styled(format!(" {name} "), style)], self.width);
            if on {
                let edge = |c| [Span::styled(c, Style::new().fg(PILL))];
                self.put(buf, x - 1, y, &edge("▐"), 1);
                self.put(buf, end, y, &edge("▌"), 1);
            }
            x = end + gap;
        }
        // Where it isn't said in large.
        let speed = &self.sea.speed;
        if self.head.number.is_none() && x + speed.width() + 4 < self.width {
            self.put(buf, self.width - 3 - speed.width(), y, &[bold(speed.clone())], self.width);
        }
    }

    fn draw_head(&self, buf: &mut Buffer, l: &Layout) {
        let Head { name, number, line, .. } = &self.head;
        let left = if self.width >= 60 { 3 } else { 2 };
        let room = self.width.saturating_sub(2 * left);
        let mut name = name.clone();
        shorten(&mut name, room);
        self.put(buf, left, l.name, &name, room);
        let Some((digits, unit)) = number.as_ref().filter(|_| l.digits.is_some()) else {
            let mut spans = vec![Span::from(line.clone())];
            if let Some((n, unit)) = number {
                spans = vec![bold(format!("{n}{unit}")), soft(if line.is_empty() { String::new() } else { format!(" · {line}") })];
            }
            self.put(buf, left, l.line, &spans, room);
            return;
        };
        let y = l.digits.unwrap_or_default();
        let x = paint::digits(buf, left, y, digits) + 1;
        let room = self.width.saturating_sub(x + 2);
        // In one line, or one for each thing it says.
        let said = if line.width() <= room { vec![line.clone()] } else { line.split(" · ").map(String::from).collect() };
        let from = (y + 5).saturating_sub(said.len().min(4));
        self.put(buf, x, from - 1, &[bold(unit.trim_start().to_string())], room);
        for (y, s) in (from..y + 5).zip(said) {
            // Water behind it is too light for a soft color.
            let dry = buf.cell((x as u16, y as u16)).is_none_or(|c| c.bg == Ground { surface: l.surface, height: self.height }.at(y));
            self.put(buf, x, y, &[if dry { soft(s) } else { bold(s) }], room);
        }
    }

    fn draw_rows(&self, buf: &mut Buffer, l: &Layout, ground: Ground) {
        let room = l.bottom - l.top;
        // From the top, unless the row it's about would be out of sight.
        let until: usize = self.rows.iter().take(self.focus + 1).map(Row::height).sum();
        let (mut above, mut skip) = (0, 0);
        while until.saturating_sub(above) > room && skip < self.focus {
            above += self.rows[skip].height();
            skip += 1;
        }
        let mut y = l.top;
        for (i, row) in self.rows.iter().enumerate().skip(skip) {
            if self.bar.is_some_and(|(at, ..)| at == i) {
                self.draw_bar(buf, y..l.bottom);
            }
            if y >= l.bottom {
                break;
            }
            self.draw_row(buf, row, y, l.bottom, ground);
            y += row.height();
        }
    }

    fn draw_bar(&self, buf: &mut Buffer, lines: Range<usize>) {
        let Some((_, from, all)) = self.bar else { return };
        let room = lines.len();
        let long = (room * room / all.max(1)).max(1);
        let at = lines.start + (from * (room - long.min(room))).checked_div(all.saturating_sub(room)).unwrap_or(0);
        for y in at..at + long {
            self.put(buf, self.width - 1, y, &[Span::styled("▐", Style::new().fg(SOFT))], 1);
        }
    }

    fn draw_row(&self, buf: &mut Buffer, row: &Row, y: usize, bottom: usize, ground: Ground) {
        let margin = self.margin();
        let edge = self.width.saturating_sub(margin + self.beside()).max(margin + 1);
        let (mut a, mut b) = (margin, edge - 1);
        // The current one is always on a glass.
        let glass = row.glass.clone().or(row.here.then(Glass::default));
        let tall = row.height() == 3;
        let middle = if tall { y + 1 } else { y };
        let mut wet = a..a;
        if let Some(g) = &glass {
            if !tall {
                (a, b) = (a - 1, b + 1);
            }
            let full = if g.paused { PAUSED } else { WATER };
            let empty = self.sea.terminal.glass(ground, middle, row.here, g.failed);
            let cells = (b + 1 - a) as f64;
            let edge = |part: f64| a + (part.clamp(0.0, 1.0) * cells).round() as usize;
            wet = edge(g.water.start)..edge(g.water.end);
            for (i, y) in (y..bottom.min(y + row.height())).enumerate() {
                // The water leans over along its edges, not past the glass.
                let lean = if wet.is_empty() || wet.end > b { 0 } else { g.lean * (1 - i as isize) };
                let wet = wet.start..wet.end.saturating_add_signed(if tall { lean } else { 0 }).clamp(a, b + 1);
                for x in a..=b {
                    let Some(cell) = buf.cell_mut((x as u16, y as u16)) else { continue };
                    let color = if wet.contains(&x) { full } else { empty };
                    match (tall, i) {
                        (true, 0) => cell.set_char(edge_at(x, a, b, TOP)).set_fg(color),
                        (true, 2) => cell.set_char(edge_at(x, a, b, BOTTOM)).set_fg(color),
                        _ => cell.set_bg(color),
                    };
                }
            }
        }
        if middle >= bottom {
            return;
        }
        if row.here {
            self.put(buf, if margin == 5 { 2 } else { margin - 2 }, middle, &["▶".into()], 1);
        }
        let start = margin + if row.mark.is_some() || tall { 3 } else { 0 };
        let end = if tall { edge - 2 } else { edge };
        if let Some(mark) = &row.mark {
            self.put(buf, margin, middle, std::slice::from_ref(mark), 2);
        }
        let right: usize = row.right.iter().map(Span::width).sum();
        let mut left = row.left.clone();
        shorten(&mut left, end.saturating_sub(start + if right > 0 { right + 2 } else { 0 }));
        self.put(buf, start, middle, &left, end.saturating_sub(start));
        self.put(buf, end.saturating_sub(right).max(start), middle, &row.right, end.saturating_sub(start));
        if glass.is_some() {
            for x in a..=b {
                let Some(cell) = buf.cell_mut((x as u16, middle as u16)) else { continue };
                if wet.contains(&x) && matches!(cell.bg, WATER | PAUSED) {
                    cell.fg = INK;
                } else if cell.fg == SOFT {
                    cell.fg = WHITE;
                }
            }
        }
    }

    fn draw_keys(&self, buf: &mut Buffer) {
        let mut keys = self.keys.clone();
        let wide = |keys: &[Key], gap: usize| keys.iter().map(|(k, does)| k.width() + 1 + does.width() + gap).sum::<usize>();
        let x = self.margin();
        let room = self.width.saturating_sub(2 * x);
        // The least useful go first, and the last two stay: help and quit.
        while keys.len() > 2 && wide(&keys, 2) > room + 2 {
            keys.remove(keys.len() - 3);
        }
        let gap = if wide(&keys, 3) <= room + 3 { 3 } else { 2 };
        let y = self.height.saturating_sub(1);
        keys.into_iter().fold(x, |x, (key, does)| self.put(buf, x, y, &[bold(key), " ".into(), soft(does)], self.width) + gap);
    }

    fn draw_sheet(&self, buf: &mut Buffer, sheet: &Sheet) {
        let room = self.width.saturating_sub(8).max(1);
        let ink = Style::new().fg(INK).bg(SHEET);
        let strong = ink.add_modifier(Modifier::BOLD);
        let mut lines = wrap(&Line::styled(sheet.title.clone(), strong), room.min(64));
        for l in &sheet.lines {
            lines.extend(wrap(&l.clone().style(ink), room.min(64)));
        }
        if !sheet.keys.is_empty() {
            lines.push(Line::default());
            let widest = sheet.keys.iter().map(|(key, _)| key.width()).max().unwrap_or(0);
            for (key, does) in &sheet.keys {
                lines.push(vec![Span::styled(format!("{key:w$}", w = widest + 2), strong), Span::styled(*does, ink)].into());
            }
        }
        lines.truncate(self.height.saturating_sub(2));
        let wide = (lines.iter().map(Line::width).max().unwrap_or(0) + 6).min(self.width);
        let (a, top) = ((self.width - wide) / 2, self.height.saturating_sub(lines.len() + 2) / 2);
        let (b, bottom) = ((a + wide).saturating_sub(1), top + lines.len() + 1);
        for y in top..=bottom {
            for x in a..=b {
                let Some(cell) = buf.cell_mut((x as u16, y as u16)) else { continue };
                paint::clear(cell);
                let behind = cell.bg;
                cell.reset();
                cell.set_style(ink);
                if y == top || y == bottom {
                    let edge = edge_at(x, a, b, if y == top { TOP } else { BOTTOM });
                    cell.set_char(edge).set_fg(SHEET).set_bg(behind);
                }
            }
        }
        for (y, line) in (top + 1..).zip(&lines) {
            self.put(buf, a + 3, y, &line.spans, wide.saturating_sub(4));
        }
    }
}

/// The first and last lines of something three lines high or more, with
/// round corners.
const TOP: [char; 3] = ['▗', '▄', '▖'];
const BOTTOM: [char; 3] = ['▝', '▀', '▘'];

fn edge_at(x: usize, a: usize, b: usize, [first, middle, last]: [char; 3]) -> char {
    match x {
        _ if x == a => first,
        _ if x == b => last,
        _ => middle,
    }
}

pub fn bold(s: impl Into<std::borrow::Cow<'static, str>>) -> Span<'static> {
    Span::styled(s, Style::new().add_modifier(Modifier::BOLD))
}

pub fn soft(s: impl Into<std::borrow::Cow<'static, str>>) -> Span<'static> {
    Span::styled(s, Style::new().fg(SOFT))
}

pub fn bad(s: impl Into<std::borrow::Cow<'static, str>>) -> Span<'static> {
    Span::styled(s, Style::new().fg(BAD))
}

/// In front of what can be chosen, and what's done.
pub fn tick(on: bool) -> Span<'static> {
    if on { Span::styled("✓", Style::new().fg(GOOD).add_modifier(Modifier::BOLD)) } else { "·".into() }
}

/// What's switched on or picked, among what isn't.
pub fn pill(s: &str, on: bool) -> Span<'static> {
    let style = Style::new().fg(INK).bg(SHEET).add_modifier(Modifier::BOLD);
    Span::styled(format!(" {s} "), if on { style } else { Style::new() })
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

fn wrap(text: &Line, width: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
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
        let mut line = Line::default();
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

/// Cuts the first of `spans` so that all of them fit in `room` cells.
fn shorten(spans: &mut [Span<'static>], room: usize) {
    if let Some((first, rest)) = spans.split_first_mut() {
        let rest: usize = rest.iter().map(Span::width).sum();
        first.content = cut(&first.content, room.saturating_sub(rest)).into();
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
