//! What every screen is laid out with: how it's going along the top, the
//! sections below that, panels with lists and forms in them, and the keys
//! at the bottom.

use std::ops::Range;

use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use super::paint::{self, BAD, BG, DARK, DIM, EDGE, GOOD, INK, LIGHT, PANE, PICK, POPUP, SOFT, TRACK, Terminal, WATER, WHITE, mix};

pub const SECTIONS: [&str; 6] = ["Downloads", "Watch", "Following", "TV", "Devices", "Settings"];

/// A key, and what it does.
pub type Key = (&'static str, &'static str);

/// What's the same on every screen.
#[derive(Clone, Default)]
pub struct Frame {
    pub terminal: Terminal,
    /// Of [`SECTIONS`].
    pub section: usize,
    /// How fast it's going, and its unit.
    pub speed: (String, String),
    /// How it's been going, the latest last. Empty while nothing is.
    pub graph: Vec<f64>,
    /// What there's only so much of: its name, how much of it is used, and
    /// that in words.
    pub meters: Vec<(&'static str, f64, String)>,
    pub facts: Vec<(&'static str, String)>,
    /// The facts in a line, for a small window.
    pub line: String,
    /// The sections with a dot behind them.
    pub dots: [bool; SECTIONS.len()],
    /// What's on its way, and how much of it is here.
    pub coming: Vec<(String, f64)>,
    /// How many that are in all.
    pub on_the_way: usize,
    /// The song that plays, how much of it has, and that in words.
    pub playing: Option<(String, f64, String)>,
}

/// A thin line that fills up.
#[derive(Clone)]
pub struct Bar {
    pub part: Range<f64>,
    pub color: Color,
}

impl Bar {
    pub fn to(part: f64) -> Self {
        Self { part: 0.0..part, color: WATER }
    }

    pub fn color(self, color: Color) -> Self {
        Self { color, ..self }
    }
}

/// Something in a column of its own, which starts or ends there.
#[derive(Clone)]
pub struct Cell {
    pub at: usize,
    pub ends: bool,
    pub text: Span<'static>,
}

impl Cell {
    pub fn from(at: usize, text: impl Into<Span<'static>>) -> Self {
        Self { at, ends: false, text: text.into() }
    }

    pub fn to(at: usize, text: impl Into<Span<'static>>) -> Self {
        Self { at, ends: true, text: text.into() }
    }
}

/// A line of a panel.
#[derive(Clone, Default)]
pub struct Row {
    /// In front of the rest, which then lines up behind it.
    pub mark: Option<Span<'static>>,
    /// The first of these is cut where there isn't room.
    pub left: Vec<Span<'static>>,
    pub right: Vec<Span<'static>>,
    /// These stand below one another in every row that has any.
    pub columns: Vec<Span<'static>>,
    /// Where exactly things are, in a table.
    pub cells: Vec<Cell>,
    /// Where it starts and how wide it is; in the middle if that's 0.
    pub bar: Option<(Bar, usize, usize)>,
    /// Something to press, and whether that's the main one.
    pub button: Option<bool>,
    /// The one that keys apply to.
    pub here: bool,
}

impl Row {
    pub fn new(mark: Span<'static>, left: Vec<Span<'static>>, right: impl Into<Span<'static>>) -> Self {
        Self { mark: Some(mark), left, right: vec![right.into()], ..Default::default() }
    }

    pub fn here(self, here: bool) -> Self {
        Self { here, ..self }
    }

    pub fn bar(self, bar: Bar) -> Self {
        Self { bar: Some((bar, 0, 0)), ..self }
    }
}

impl From<Line<'static>> for Row {
    fn from(l: Line<'static>) -> Self {
        Self { left: l.spans, ..Default::default() }
    }
}

/// One of the lines of a sheet that can be gone through.
#[derive(Clone, Default)]
pub struct Choice {
    pub text: String,
    /// Whether it's ticked, if it can be.
    pub tick: Option<bool>,
    pub beside: String,
    pub key: String,
}

/// On top of a screen, until it's been answered.
#[derive(Clone, Default)]
pub struct Sheet {
    pub title: String,
    pub lines: Vec<Line<'static>>,
    pub choices: Vec<Choice>,
    pub at: Option<usize>,
    /// What's being typed in it.
    pub field: Vec<Span<'static>>,
    /// A list of them, one to a line.
    pub help: Vec<(String, String)>,
    pub keys: Vec<Key>,
}

/// What's in a panel.
#[derive(Default)]
struct Body {
    title: String,
    count: String,
    /// At the other end of its edge.
    line: String,
    rows: Vec<Row>,
    /// The row to keep on screen.
    focus: usize,
    /// The part of a list that's shown, if it isn't all of it: how many
    /// rows come before it, where it starts, and how long it is.
    scroll: Option<(usize, usize, usize)>,
    /// The lines of a list that aren't among the rows.
    more: usize,
}

pub struct Page {
    pub width: usize,
    pub height: usize,
    frame: Frame,
    body: Body,
    /// What's behind a form, which is then in `body`.
    under: Option<Body>,
    /// About the current row, below the list.
    aside: Option<(String, Vec<Line<'static>>)>,
    /// Beside that, in place of what's on its way: what it's the speed of,
    /// how much that is, and how it's been.
    speed: Option<(String, String, Vec<f64>)>,
    /// Beside the rows.
    code: Vec<String>,
    notes: Vec<Line<'static>>,
    keys: Vec<Key>,
    sheet: Option<Sheet>,
}

/// How much of the screen goes to what.
#[derive(Clone, Copy, PartialEq)]
enum Fit {
    /// Everything.
    Wide,
    /// The top in a line.
    Usual,
    /// Only the list.
    Small,
}

/// Where the parts of a screen are, counted in lines.
struct Layout {
    main: Rect,
    /// Below it, if there's room.
    low: Option<Rect>,
    /// The line after all of that.
    end: usize,
}

/// A form's width.
const FORM: usize = 78;

impl Page {
    pub fn new(area: Rect, frame: Frame) -> Self {
        Self {
            width: area.width.into(),
            height: area.height.into(),
            body: Body { title: SECTIONS[frame.section].into(), ..Default::default() },
            frame,
            under: None,
            aside: None,
            speed: None,
            code: vec![],
            notes: vec![],
            keys: vec![],
            sheet: None,
        }
    }

    fn fit(&self) -> Fit {
        match (self.width, self.height) {
            (100.., 26..) => Fit::Wide,
            (71.., 20..) => Fit::Usual,
            _ => Fit::Small,
        }
    }

    pub fn small(&self) -> bool {
        self.fit() == Fit::Small
    }

    pub fn wide(&self) -> bool {
        self.fit() == Fit::Wide
    }

    pub fn title(&mut self, title: impl Into<String>, line: impl Into<String>) {
        (self.body.title, self.body.line) = (title.into(), line.into());
    }

    pub fn count(&mut self, n: usize) {
        self.body.count = n.to_string();
    }

    /// What's added from now on is in a form on top of the rest.
    pub fn popup(&mut self, title: impl Into<String>, line: impl Into<String>) {
        let body = Body { title: title.into(), line: line.into(), ..Default::default() };
        let below = std::mem::replace(&mut self.body, body);
        // Another form takes the place of the first.
        self.under.get_or_insert(below);
    }

    /// What there's to say of the current row, in a panel of its own where
    /// there's room for one.
    pub fn aside(&mut self, title: impl Into<String>, lines: Vec<Line<'static>>) {
        self.aside = Some((title.into(), lines));
    }

    pub fn speed(&mut self, of: impl Into<String>, speed: String, graph: Vec<f64>) {
        self.speed = Some((of.into(), speed, graph));
    }

    /// Something for a camera to read, if there's room for it beside what's
    /// written. Call it before the rest.
    pub fn code(&mut self, lines: Vec<String>) -> bool {
        let fits = !lines.is_empty() && self.width >= 72 && self.space() >= lines.len();
        if fits {
            self.code = lines;
        }
        fits
    }

    /// A paragraph, wrapped to the panel.
    pub fn text(&mut self, spans: impl Into<Line<'static>>) {
        let room = self.inner();
        self.body.rows.extend(wrap(&spans.into(), room).into_iter().map(Row::from));
    }

    pub fn heading(&mut self, s: impl Into<String>) {
        self.gap();
        self.row(Line::from(dim(s.into())));
    }

    /// An empty line, except at the top.
    pub fn gap(&mut self) {
        if !self.body.rows.is_empty() {
            self.row(Row::default());
        }
    }

    pub fn row(&mut self, row: impl Into<Row>) {
        let row = row.into();
        if row.here {
            self.body.focus = self.body.rows.len();
        }
        self.body.rows.push(row);
    }

    /// Something that's said below the current row, and seen with it.
    pub fn below(&mut self, color: Color, s: &str) {
        for line in wrap(&Line::styled(s.to_string(), Style::new().fg(color)), self.inner().saturating_sub(2)) {
            self.row(Row { mark: Some(Span::default()), left: line.spans, ..Default::default() });
        }
        self.body.focus = self.body.rows.len() - 1;
    }

    /// Says what the current row is for where that moves nothing about, if
    /// there's such a place and nothing else is said there.
    pub fn explain(&mut self, title: &str, s: &str) -> bool {
        let room = self.under.is_none() && matches!((self.fit(), self.height), (Fit::Wide, 30..) | (Fit::Usual, 24..));
        if room && self.aside.is_none() {
            self.aside(title, vec![soft(s.to_string()).into()]);
            return true;
        }
        false
    }

    /// Something to tell, in the last edge above the keys.
    pub fn note(&mut self, color: Color, s: &str) {
        let style = Style::new().fg(color);
        let lines = s.lines().flat_map(|l| wrap(&Line::styled(l.to_string(), style), self.width.saturating_sub(6)));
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

    /// What the code takes up, at the right.
    fn beside(&self) -> usize {
        self.code.first().map_or(0, |l| l.width() + 3)
    }

    fn form_width(&self) -> usize {
        FORM.min(self.width.saturating_sub(4))
    }

    /// How wide the panel is inside.
    pub fn inner(&self) -> usize {
        if self.under.is_some() { self.form_width().saturating_sub(8) } else { self.width.saturating_sub(6 + self.beside()) }
    }

    /// Whether there's hardly room for a word and what's beside it.
    pub fn narrow(&self) -> bool {
        self.inner() < 46
    }

    /// The lines there are for rows, at the most.
    fn space(&self) -> usize {
        if self.under.is_some() {
            return self.height.saturating_sub(2 + 2 * self.edge());
        }
        let (top, end) = self.span();
        (end.saturating_sub(top + self.kept())).saturating_sub(2 * self.edge())
    }

    /// Those that aren't taken yet.
    pub fn room(&self) -> usize {
        self.space().saturating_sub(self.body.rows.len())
    }

    /// Between the outside of a panel and its rows.
    fn edge(&self) -> usize {
        if self.wide() { 2 } else { 1 }
    }

    /// From below the sections down to the keys.
    fn span(&self) -> (usize, usize) {
        let top = match self.fit() {
            Fit::Wide => 5,
            Fit::Usual => 2,
            Fit::Small => 1,
        };
        let notes = if self.notes.len() > 1 { self.notes.len() } else { 0 };
        let end = self.height.saturating_sub(1 + notes + usize::from(self.frame.playing.is_some()));
        (top.min(end), end)
    }

    /// Kept for the lower panels, however long the list is.
    fn kept(&self) -> usize {
        match self.fit() {
            _ if self.aside.is_none() => 0,
            Fit::Wide if self.height >= 30 => 7,
            Fit::Usual if self.height >= 24 => 5,
            _ => 0,
        }
    }

    fn layout(&self) -> Layout {
        let (top, end) = self.span();
        let all = end - top;
        let body = self.under.as_ref().unwrap_or(&self.body);
        let need = body.rows.len() + body.more + 2 * self.edge();
        let most = all.saturating_sub(self.kept());
        let high = if self.fit() == Fit::Wide { need.clamp(4.min(most), most) } else { most };
        let low = all - high;
        let (high, low) = if low >= 5 && self.aside.is_some() && !self.small() { (high, low) } else { (all, 0) };
        let rect = |y: usize, h: usize| Rect::new(0, y as u16, self.width as u16, h as u16);
        Layout { main: rect(top, high), low: (low > 0).then(|| rect(top + high, low)), end }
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
        let above = self.body.rows.len();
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
            self.body.scroll = Some((above, from, all));
            self.body.more = all.saturating_sub(self.body.rows.len() - above);
        }
    }

    pub fn draw(mut self, buf: &mut Buffer) {
        let l = self.layout();
        let area = Rect::new(0, 0, self.width as u16, self.height as u16);
        buf.set_style(area, Style::new().fg(WHITE).bg(BG));
        match self.fit() {
            Fit::Wide => self.draw_top(buf),
            Fit::Usual => self.draw_line(buf),
            Fit::Small => {}
        }
        self.draw_sections(buf);
        let form = self.under.take().map(|under| std::mem::replace(&mut self.body, under));
        self.draw_body(buf, l.main, PANE, 3);
        if let Some(low) = l.low {
            self.draw_low(buf, low);
        }
        if let Some((title, part, line)) = &self.frame.playing {
            let y = self.height.saturating_sub(2);
            let room = self.width.saturating_sub(line.width() + 12);
            let x = self.put(buf, 1, y, &[bold(format!("♪ {}", cut(title, room * 2 / 3)))], room) + 2;
            let end = self.width.saturating_sub(line.width() + 3);
            self.draw_bar(buf, x, y, end.saturating_sub(x), &Bar::to(*part));
            self.ends(buf, self.width.saturating_sub(1), y, &soft(line.clone()));
        }
        if let Some(body) = form {
            self.frame.terminal.dim(buf);
            self.body = body;
            self.code.clear();
            let (wide, most) = (self.form_width(), self.height.saturating_sub(2));
            let high = (self.body.rows.len() + self.body.more + 2 * self.edge()).min(most);
            let y = ((self.height - high) / 2).max(1);
            let area = Rect::new(((self.width - wide) / 2) as u16, y as u16, wide as u16, high as u16);
            buf.set_style(Rect::new(0, self.height as u16 - 1, self.width as u16, 1), Style::new().bg(BG));
            self.draw_body(buf, area, POPUP, 4);
        }
        self.wipe(buf, self.height.saturating_sub(1));
        self.draw_notes(buf, l.end);
        self.draw_keys(buf, 1, self.height.saturating_sub(1), self.width, &self.keys);
        if let Some(sheet) = &self.sheet {
            self.frame.terminal.dim(buf);
            self.draw_sheet(buf, sheet);
        }
        self.frame.terminal.fit(buf);
    }

    fn wipe(&self, buf: &mut Buffer, y: usize) {
        for x in 0..self.width {
            if let Some(cell) = buf.cell_mut((x as u16, y as u16)) {
                cell.reset();
                cell.set_style(Style::new().fg(WHITE).bg(BG));
            }
        }
    }

    /// A single note stands in the lowest edge, so that nothing moves for
    /// it. More have lines of their own.
    fn draw_notes(&self, buf: &mut Buffer, end: usize) {
        match &self.notes[..] {
            [] => {}
            [one] => {
                let mut spans = vec![" ".into()];
                spans.extend(one.spans.iter().cloned());
                spans.push(" ".into());
                self.put(buf, 2, end.saturating_sub(1), &spans, self.width.saturating_sub(4));
            }
            all => {
                for (y, note) in (end + usize::from(self.frame.playing.is_some())..).zip(all) {
                    self.wipe(buf, y);
                    self.put(buf, 1, y, &note.spans, self.width);
                }
            }
        }
    }

    /// Writes in at most `room` cells, and returns where it ends.
    fn put(&self, buf: &mut Buffer, x: usize, y: usize, spans: &[Span], room: usize) -> usize {
        if y >= self.height || x >= self.width {
            return x;
        }
        let end = (x + room).min(self.width);
        spans.iter().fold(x, |x, s| {
            // Not in the color of whatever was there before.
            let style = Style::new().fg(WHITE).remove_modifier(Modifier::all()).patch(s.style);
            if x >= end { x } else { buf.set_stringn(x as u16, y as u16, &s.content, end - x, style).0.into() }
        })
    }

    /// The same, so that it ends there.
    fn ends(&self, buf: &mut Buffer, x: usize, y: usize, span: &Span) {
        let w = span.width();
        self.put(buf, x.saturating_sub(w), y, std::slice::from_ref(span), w.min(x));
    }

    fn draw_bar(&self, buf: &mut Buffer, x: usize, y: usize, wide: usize, bar: &Bar) {
        let edge = |part: f64| (part.clamp(0.0, 1.0) * wide as f64).round() as usize;
        let (from, mut to) = (edge(bar.part.start), edge(bar.part.end));
        // Anything at all can be seen, and only all of it is full.
        if bar.part.end > 0.0 && to == from {
            to = (from + 1).min(wide);
        }
        if bar.part.end < 1.0 && to == wide && wide > 1 {
            to -= 1;
        }
        for i in 0..wide {
            if let Some(cell) = buf.cell_mut(((x + i) as u16, y as u16)) {
                let (c, color) = if (from..to).contains(&i) { ('━', bar.color) } else { ('─', TRACK) };
                paint::put(cell, c, if c == '─' && cell.bg == PICK { EDGE } else { color });
            }
        }
    }

    fn draw_top(&self, buf: &mut Buffer) {
        let f = &self.frame;
        let more = self.width - 100;
        self.put(buf, 2, 1, &[bold(f.speed.0.clone())], 8);
        self.put(buf, 7.max(3 + f.speed.0.width()), 1, &[soft(f.speed.1.clone())], 6);
        let wide = 25 + more / 2;
        paint::graph(buf, Rect::new(14, 0, wide as u16, 3), &f.graph);
        let x = 42 + more / 2;
        for (y, (name, part, said)) in f.meters.iter().enumerate() {
            self.put(buf, x, y, &[dim(*name)], 8);
            self.draw_bar(buf, x + 8, y, 11, &Bar::to(*part));
            self.put(buf, x + 21, y, &[said.clone().into()], 14);
        }
        for (y, (name, said)) in f.facts.iter().enumerate() {
            self.put(buf, self.width - 22, y, &[dim(*name)], 11);
            self.ends(buf, self.width - 2, y, &if y == 2 { bold(said.clone()) } else { said.clone().into() });
        }
    }

    fn draw_line(&self, buf: &mut Buffer) {
        let f = &self.frame;
        self.put(buf, 1, 0, &[bold(f.speed.0.clone())], 8);
        self.put(buf, 6.max(2 + f.speed.0.width()), 0, &[soft(f.speed.1.clone())], 6);
        let wide = 20 + self.width.saturating_sub(80);
        paint::graph(buf, Rect::new(13, 0, wide as u16, 1), &f.graph);
        let x = if f.graph.is_empty() { 14 } else { 13 + wide + 3 };
        self.put(buf, x, 0, &[soft(f.line.clone())], self.width);
    }

    fn draw_sections(&self, buf: &mut Buffer) {
        let (y, gap) = match self.fit() {
            Fit::Wide => (4, 2),
            Fit::Usual => (1, 0),
            Fit::Small => (0, 0),
        };
        let small = self.small();
        let mut x = 1;
        for (i, name) in SECTIONS.iter().enumerate() {
            let on = i == self.frame.section;
            let new = self.frame.dots[i] && !on;
            let mark = if on { INK } else { WATER };
            let number = Span::styled(format!(" {}", i + 1), Style::new().fg(mark).add_modifier(Modifier::BOLD));
            let mut all = vec![number];
            if on || !small {
                let style = Style::new().fg(if on { INK } else { SOFT });
                all.push(Span::styled(format!(" {name}"), if on { style.add_modifier(Modifier::BOLD) } else { style }));
            }
            if new {
                all.push(Span::styled(if small { "●" } else { " ●" }, Style::new().fg(WATER)));
            }
            all.push(" ".into());
            if on {
                all.iter_mut().for_each(|s| s.style = s.style.bg(WATER));
            }
            x = self.put(buf, x, y, &all, self.width) + gap;
        }
        if small {
            let speed = format!("{} {}", self.frame.speed.0, self.frame.speed.1);
            if x + speed.width() + 2 < self.width {
                self.ends(buf, self.width - 1, 0, &bold(speed));
            }
        }
    }

    /// A panel's edges, which are lit for the one that keys go to.
    fn panel(&self, buf: &mut Buffer, area: Rect, body: &Body, ground: Color, lit: bool) {
        let (x, y) = (usize::from(area.x), usize::from(area.y));
        let (w, h) = (usize::from(area.width), usize::from(area.height));
        if w < 2 || h < 2 {
            return;
        }
        for dy in 0..h {
            for dx in 0..w {
                let Some(cell) = buf.cell_mut(((x + dx) as u16, (y + dy) as u16)) else { continue };
                cell.reset();
                cell.set_bg(ground);
                let (top, left) = (dy == 0, dx == 0);
                let c = match (top || dy == h - 1, left || dx == w - 1) {
                    (true, true) => [['╯', '╰'], ['╮', '╭']][usize::from(top)][usize::from(left)],
                    (true, false) => '─',
                    (false, true) => '│',
                    _ => ' ',
                };
                // The light comes from the left.
                let away = dx as f64 / w as f64 * 0.8;
                paint::put(cell, c, if lit { mix(WATER, EDGE, away) } else { EDGE });
            }
        }
        let room = w.saturating_sub(4);
        let count = if body.count.is_empty() { String::new() } else { format!(" {}", body.count) };
        let title = cut(&body.title, room.saturating_sub(count.width() + 2));
        let style = Style::new().fg(if lit { WHITE } else { SOFT }).add_modifier(Modifier::BOLD);
        let end = self.put(buf, x + 2, y, &[" ".into(), Span::styled(title, style), dim(count), " ".into()], room);
        let left = (x + w).saturating_sub(end + 5);
        if !body.line.is_empty() && left > 8 {
            self.ends(buf, x + w - 2, y, &soft(format!(" {} ", cut(&body.line, left - 2))));
        }
    }

    fn draw_body(&self, buf: &mut Buffer, area: Rect, ground: Color, margin: usize) {
        self.panel(buf, area, &self.body, ground, true);
        let (x, w) = (usize::from(area.x) + margin, usize::from(area.width).saturating_sub(2 * margin));
        let (top, bottom) = (usize::from(area.y) + self.edge(), usize::from(area.bottom()).saturating_sub(1));
        for (y, line) in (top..bottom).zip(&self.code) {
            let x = self.width.saturating_sub(self.beside()) - 1;
            self.put(buf, x, y, &[Span::styled(line.clone(), Style::new().fg(LIGHT).bg(DARK))], self.width);
        }
        self.draw_rows(buf, x..x + w.saturating_sub(self.beside()), top..bottom);
    }

    fn draw_rows(&self, buf: &mut Buffer, across: Range<usize>, lines: Range<usize>) {
        let body = &self.body;
        // From the top, unless there's more than fits. Then the row it's
        // about is in the middle.
        let skip = body.focus.saturating_sub(lines.len() / 2).min(body.rows.len().saturating_sub(lines.len()));
        // What's said below it can be longer than that.
        let skip = body.rows.iter().position(|r| r.here).map_or(skip, |here| skip.min(here));
        let columns = body.rows.iter().map(|r| r.columns.len()).max().unwrap_or(0);
        let wide = |i: usize| body.rows.iter().filter_map(|r| r.columns.get(i)).map(Span::width).max().unwrap_or(0);
        let wide: Vec<usize> = (0..columns).map(wide).collect();
        for (i, row) in body.rows.iter().enumerate().skip(skip).take(lines.len()) {
            let y = lines.start + i - skip;
            if let Some((_, from, all)) = body.scroll.filter(|(at, ..)| *at == i) {
                self.draw_scroll(buf, across.end + 1, y..lines.end, from, all);
            }
            self.draw_row(buf, row, across.clone(), y, &wide);
        }
    }

    fn draw_scroll(&self, buf: &mut Buffer, x: usize, lines: Range<usize>, from: usize, all: usize) {
        let room = lines.len();
        let long = (room * room / all.max(1)).max(1);
        let at = lines.start + (from * (room - long.min(room))).checked_div(all.saturating_sub(room)).unwrap_or(0);
        for y in at..at + long {
            self.put(buf, x, y, &[colored(EDGE, "▐")], 1);
        }
    }

    fn draw_row(&self, buf: &mut Buffer, row: &Row, across: Range<usize>, y: usize, wide: &[usize]) {
        let Range { start, end } = across;
        if row.here {
            for x in start.saturating_sub(1)..end + 1 {
                if let Some(cell) = buf.cell_mut((x as u16, y as u16)) {
                    cell.set_bg(PICK);
                }
            }
        }
        let mut x = start;
        if let Some(mark) = &row.mark {
            self.put(buf, x, y, std::slice::from_ref(mark), 2);
            x += 2;
        }
        if let Some(main) = row.button {
            let style = if main { Style::new().fg(INK).bg(WATER) } else { Style::new() };
            let text = row.left.iter().map(|s| &s.content[..]).collect::<String>();
            let strong = if main || row.here { style.add_modifier(Modifier::BOLD) } else { style };
            self.put(buf, x, y, &[Span::styled(format!(" {text} "), strong)], end - x);
            return;
        }
        let gap = |n: usize| if n > 0 { n + 2 } else { 0 };
        let right: usize = row.right.iter().map(Span::width).sum();
        let mut edge = end.saturating_sub(gap(right));
        // Side by side, and the last one ends where everything does.
        let mut columns = vec![];
        if !row.columns.is_empty() {
            let mut at = end;
            for w in wide.iter().rev() {
                at = at.saturating_sub(*w);
                columns.push(at);
                at = at.saturating_sub(3);
            }
            columns.reverse();
            edge = (at + 1).max(start + (end - start) / 3);
        }
        if let Some(cell) = row.cells.first() {
            let from = start + if cell.ends { cell.at.saturating_sub(cell.text.width()) } else { cell.at };
            edge = edge.min(from.saturating_sub(1));
        }
        let mut left = row.left.clone();
        if let Some((bar, at, w)) = &row.bar {
            let (at, w) = if *w > 0 { (start + at, *w) } else { (start + (end - start) * 44 / 100, (end - start) / 5) };
            self.draw_bar(buf, at, y, w, bar);
            edge = edge.min(at.saturating_sub(1));
        }
        shorten(&mut left, edge.saturating_sub(x));
        self.put(buf, x, y, &left, edge.saturating_sub(x));
        self.put(buf, end.saturating_sub(right).max(x), y, &row.right, end.saturating_sub(x));
        for ((at, text), w) in columns.iter().zip(&row.columns).zip(wide) {
            // Numbers end below one another.
            let number = text.content.trim_start().starts_with(|c: char| c.is_ascii_digit());
            let at = if number { at + w - text.width().min(*w) } else { *at };
            if at > x {
                self.put(buf, at, y, std::slice::from_ref(text), end.saturating_sub(at));
            }
        }
        for c in &row.cells {
            if c.ends {
                self.ends(buf, start + c.at, y, &c.text);
            } else {
                self.put(buf, start + c.at, y, std::slice::from_ref(&c.text), end.saturating_sub(start + c.at));
            }
        }
        if row.here {
            for x in start..end {
                if let Some(cell) = buf.cell_mut((x as u16, y as u16)).filter(|c| c.fg == DIM) {
                    cell.fg = SOFT;
                }
            }
        }
    }

    fn draw_low(&self, buf: &mut Buffer, area: Rect) {
        let Some((title, lines)) = &self.aside else { return };
        let two = self.wide();
        let half = if two { area.width / 2 } else { area.width };
        let left = Rect { width: half, ..area };
        self.panel(buf, left, &Body { title: title.clone(), ..Default::default() }, PANE, false);
        let (y, room) = (usize::from(area.y) + if area.height > 6 && two { 2 } else { 1 }, usize::from(half).saturating_sub(6));
        let bottom = usize::from(area.bottom()).saturating_sub(1);
        let wrapped = lines.iter().flat_map(|l| wrap(l, room));
        for (y, line) in (y..bottom).zip(wrapped) {
            self.put(buf, 3, y, &line.spans, room);
        }
        if !two {
            return;
        }
        let right = Rect { x: half, width: area.width - half, ..area };
        let (x, w) = (usize::from(right.x), usize::from(right.width));
        if let Some((of, speed, graph)) = &self.speed {
            self.panel(buf, right, &Body { title: of.clone(), line: speed.clone(), ..Default::default() }, PANE, false);
            let inside = Rect::new(right.x + 2, right.y + 1, right.width - 4, right.height - 2);
            return paint::graph(buf, inside, graph);
        }
        let count = self.frame.on_the_way.to_string();
        self.panel(buf, right, &Body { title: "On the way".into(), count, ..Default::default() }, PANE, false);
        if self.frame.coming.is_empty() {
            self.put(buf, x + 3, y, &[dim("Nothing now.")], w - 6);
        }
        for (y, (name, part)) in (y..bottom).zip(&self.frame.coming) {
            self.put(buf, x + 3, y, &[cut(name, w.saturating_sub(24)).into()], w);
            self.draw_bar(buf, x + w - 19, y, 10, &Bar::to(*part));
            self.ends(buf, x + w - 3, y, &format!("{}%", (part * 100.0).floor()).into());
        }
    }

    fn draw_keys(&self, buf: &mut Buffer, x: usize, y: usize, end: usize, keys: &[Key]) {
        let mut keys = keys.to_vec();
        let wide = |keys: &[Key]| keys.iter().map(|(k, does)| k.width() + does.width() + 3).sum::<usize>();
        // The least useful go first, and the last two stay: help and quit.
        while keys.len() > 2 && x + wide(&keys) > end + 2 {
            keys.remove(keys.len() - 3);
        }
        let blue = Style::new().fg(WATER).add_modifier(Modifier::BOLD);
        keys.into_iter()
            .fold(x, |x, (key, does)| self.put(buf, x, y, &[Span::styled(key, blue), " ".into(), soft(does)], end.saturating_sub(x)) + 2);
    }

    fn draw_sheet(&self, buf: &mut Buffer, sheet: &Sheet) {
        let most = self.width.saturating_sub(10).clamp(1, 74);
        let keys: usize = sheet.keys.iter().map(|(k, d)| k.width() + d.width() + 3).sum::<usize>().saturating_sub(2);
        let widest = sheet.help.iter().map(|(key, _)| key.width()).max().unwrap_or(0) + 2;
        let choice = |c: &Choice| {
            let gap = |s: &str| if s.is_empty() { 0 } else { s.width() + 3 };
            c.text.width() + gap(&c.beside) + gap(&c.key) + if c.tick.is_some() { 2 } else { 0 }
        };
        let wide = [sheet.title.width() + 4, keys, 24].into_iter().chain(sheet.choices.iter().map(choice));
        let wide = wide.chain(sheet.lines.iter().map(|l| l.width().min(56))).chain(sheet.help.iter().map(|(_, d)| widest + d.width()));
        let field = if sheet.field.is_empty() { 0 } else { 44 };
        let inner = wide.chain([field]).max().unwrap_or(0).min(most);
        let mut rows: Vec<Row> = vec![];
        let part = |rows: &mut Vec<Row>| {
            if !rows.is_empty() {
                rows.push(Row::default());
            }
        };
        let plain = |l: &Line<'static>| Line {
            spans: l.spans.iter().cloned().map(|s| Span { style: Style::new().fg(SOFT).patch(s.style), ..s }).collect(),
            ..l.clone()
        };
        rows.extend(sheet.lines.iter().flat_map(|l| wrap(&plain(l), inner)).map(Row::from));
        if !sheet.choices.is_empty() {
            part(&mut rows);
        }
        let mut focus = 0;
        for (i, c) in sheet.choices.iter().enumerate() {
            let here = sheet.at == Some(i);
            if here {
                focus = rows.len();
            }
            let right =
                [soft(c.beside.clone()), "   ".into(), Span::styled(c.key.clone(), Style::new().fg(WATER).add_modifier(Modifier::BOLD))];
            let right = match (c.beside.is_empty(), c.key.is_empty()) {
                (_, true) => right[..1].to_vec(),
                (true, _) => right[2..].to_vec(),
                _ => right.to_vec(),
            };
            let text = if here { bold(c.text.clone()) } else { c.text.clone().into() };
            rows.push(Row { mark: c.tick.map(tick), left: vec![text], right, here, ..Default::default() });
        }
        if !sheet.field.is_empty() {
            part(&mut rows);
            rows.push(Row { left: sheet.field.clone(), here: true, ..Default::default() });
            focus = rows.len() - 1;
        }
        if !sheet.help.is_empty() {
            part(&mut rows);
        }
        for (key, does) in &sheet.help {
            // Without one it's what those below it have in common.
            rows.push(Row::from(if does.is_empty() {
                Line::from(dim(key.clone()))
            } else {
                vec![Span::styled(format!("{key:widest$}"), Style::new().fg(WATER).add_modifier(Modifier::BOLD)), does.clone().into()]
                    .into()
            }));
        }
        let under = if sheet.keys.is_empty() { 0 } else { 2 };
        let edge = if self.height >= 20 { 2 } else { 1 };
        let high = (rows.len() + under + 2 * edge).min(self.height);
        let room = high.saturating_sub(under + 2 * edge);
        let skip = (focus + 1).saturating_sub(room);
        let w = (inner + 6).min(self.width);
        let (x, y) = ((self.width - w) / 2, (self.height - high) / 2);
        let area = Rect::new(x as u16, y as u16, w as u16, high as u16);
        self.panel(buf, area, &Body { title: sheet.title.clone(), ..Default::default() }, POPUP, true);
        for (i, row) in rows.iter().enumerate().skip(skip).take(room) {
            self.draw_row(buf, row, x + 3..(x + w).saturating_sub(3), y + edge + i - skip, &[]);
        }
        if under > 0 {
            self.draw_keys(buf, x + 3, (y + high).saturating_sub(1 + edge.min(2)).max(y + 1), (x + w).saturating_sub(2), &sheet.keys);
        }
    }
}

pub fn bold(s: impl Into<std::borrow::Cow<'static, str>>) -> Span<'static> {
    Span::styled(s, Style::new().add_modifier(Modifier::BOLD))
}

pub fn soft(s: impl Into<std::borrow::Cow<'static, str>>) -> Span<'static> {
    Span::styled(s, Style::new().fg(SOFT))
}

pub fn dim(s: impl Into<std::borrow::Cow<'static, str>>) -> Span<'static> {
    Span::styled(s, Style::new().fg(DIM))
}

pub fn colored(color: Color, s: impl Into<std::borrow::Cow<'static, str>>) -> Span<'static> {
    Span::styled(s, Style::new().fg(color))
}

/// There's something new in it.
pub fn dot() -> Span<'static> {
    Span::styled("●", Style::new().fg(WATER).add_modifier(Modifier::BOLD))
}

pub fn bad(s: impl Into<std::borrow::Cow<'static, str>>) -> Span<'static> {
    Span::styled(s, Style::new().fg(BAD))
}

/// In front of what can be chosen, and what's done.
pub fn tick(on: bool) -> Span<'static> {
    if on { Span::styled("✓", Style::new().fg(GOOD).add_modifier(Modifier::BOLD)) } else { dim("·") }
}

/// What's picked, among what isn't.
pub fn pill(s: &str, on: bool) -> Span<'static> {
    let style = Style::new().fg(INK).bg(WATER).add_modifier(Modifier::BOLD);
    Span::styled(format!(" {s} "), if on { style } else { Style::new().fg(SOFT) })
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
