//! The downloads, in a table: what's on its way, each with a bar of its
//! own, and below that what's ready to open.

use std::time::Instant;

use chrono::Local;
use ratatui::{
    style::Color,
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use super::{
    model::Model,
    page::{Bar, Cell, Key, Page, Row, bad, bold, colored, cut, dim, dot, soft, tick},
    paint::{BAD, GOOD, LIVE, PAUSED, SOFT, WATER},
    sort::{self, JobSort, Show},
    words::{self, Place},
};
use crate::{
    daemon::protocol::JobView,
    daemon::whendone::What,
    format,
    store::{Job, JobStatus},
};

pub const KEYS: &[Key] = &[
    ("space", "Pause, resume, start now or try again"),
    ("p", "Pause all, or resume all"),
    ("enter", "Open it, and see its files"),
    ("o", "Watch it or listen to it"),
    ("a", "Add a download, or just paste its link"),
    ("d  D", "Remove it, or its files too"),
    ("e  l", "Rename it, give it a new link"),
    ("O  c", "Open its folder, copy its link"),
    ("K  J", "Up or down the queue"),
    ("x  R", "Cancel it, start it over"),
    ("S", "Send it to Telegram, or don’t after all"),
    ("A", "Try all again that a video site refused"),
    ("z", "Sleep or shut down when everything is done"),
    ("/", "Show only those with this in their name"),
    ("t  T", "Sort by something else, the other way round"),
    ("F", "Show only some: what’s ready, what failed…"),
    ("v  V", "Choose several, or all"),
];

/// Those that work on every screen.
pub const MORE_KEYS: &[Key] = &[
    ("1 to 6", "Downloads, Watch, Following, TV, Devices, Settings"),
    ("ctrl+k", "Find anything"),
    ("m", "What you can do with this one"),
    (",  .  \\", "Previous song, next one, pause"),
    ("q", "Quit; downloads go on"),
];

/// Where a table's columns are, from its left edge.
#[derive(Clone, Copy)]
struct Columns {
    /// Where the row ends.
    end: usize,
    /// These aren't there where it's narrow.
    kind: Option<usize>,
    size: Option<usize>,
    bar: (usize, usize),
    percent: Option<usize>,
    speed: Option<usize>,
}

impl Columns {
    fn of(page: &Page) -> Self {
        let end = page.inner();
        let at = |n: usize| end.saturating_sub(n);
        if page.wide() {
            Self { end, kind: Some(at(61)), size: Some(at(45)), bar: (at(43), 16), percent: Some(at(22)), speed: Some(at(14)) }
        } else if !page.small() {
            Self { end, kind: None, size: Some(at(40)), bar: (at(38), 12), percent: Some(at(20)), speed: Some(at(14)) }
        } else {
            Self { end, kind: None, size: None, bar: (at(24), 8), percent: None, speed: None }
        }
    }

    fn head(&self, ticks: bool) -> Row {
        let mut cells = vec![];
        cells.extend(self.kind.map(|at| Cell::from(at, dim("kind"))));
        cells.extend(self.size.map(|at| Cell::to(at, dim("size"))));
        cells.push(Cell::from(self.bar.0, dim("done")));
        cells.extend(self.speed.map(|at| Cell::to(at, dim("MiB/s"))));
        cells.push(Cell::to(self.end, dim("left")));
        Row { mark: ticks.then(Span::default), left: vec![dim("name")], cells, ..Default::default() }
    }
}

impl Model {
    pub fn draw_list(&self, page: &mut Page) {
        let by = JobSort::ALL[self.order.sort as usize].1.to_lowercase();
        let by = (self.order.sort != JobSort::Newest).then_some(&by[..]);
        let said = sort::said(self.order.show.name(), by, self.order.reversed);
        let line = match (said, self.also.when_done.as_ref().map(|w| w.what)) {
            (Some(said), _) if self.order.show == Show::All => format!("all {said}"),
            (Some(said), _) => said,
            (_, Some(What::Sleep)) => "then the computer goes to sleep".into(),
            (_, Some(What::Shutdown)) => "then the computer shuts down".into(),
            _ if self.snapshot.is_empty() => String::new(),
            _ => "by place in the queue".into(),
        };
        page.title("Downloads", line);
        page.keys(&self.list_keys());
        if self.snapshot.is_empty() {
            return start(page);
        }
        page.count(self.jobs.len());
        self.about(page);
        if let Some(row) = self.search.row(page.inner()) {
            page.row(row);
        }
        if self.jobs.is_empty() {
            return page.text(match &self.search.query[..] {
                "" => "There are none of those now. F shows others.".into(),
                q => format!("No download matches “{q}”."),
            });
        }
        let columns = Columns::of(page);
        if columns.percent.is_some() {
            page.row(columns.head(!self.selected.is_empty()));
        }
        let place = |i: usize| Place::of(self.jobs[i].job.status);
        let first = |i: usize| i == 0 || place(i) != place(i - 1);
        // An empty line and what comes next, where that has a name.
        let named = columns.percent.is_some();
        let above = |i: usize| if named && first(i) && place(i) != Place::OnTheWay { 1 + usize::from(i > 0) } else { 0 };
        let waits: Vec<&str> = self.jobs.iter().filter(|v| v.job.status == JobStatus::Queued).map(|v| &v.job.id[..]).collect();
        page.list(
            self.jobs.len(),
            self.cursor,
            |i| above(i) + 1,
            |i| {
                let mut rows = vec![];
                if above(i) > 0 {
                    rows.extend((i > 0).then(Row::default));
                    rows.push(Line::from(dim(place(i).heading())).into());
                }
                let turn = waits.iter().position(|id| *id == self.jobs[i].job.id);
                rows.push(if place(i) == Place::OnTheWay { self.coming(i, columns, turn) } else { self.here(i, columns) });
                rows
            },
        );
    }

    fn list_keys(&self) -> Vec<Key> {
        if self.ordering {
            return vec![("K", "up"), ("J", "down"), ("space", "start now"), ("m", "menu"), ("esc", "done")];
        }
        let mut keys: Vec<Key> = self.step().map(|(_, does, _)| ("space", does)).into_iter().collect();
        if !self.selected.is_empty() {
            keys.extend([("m", "menu"), ("d", "remove"), ("v", "choose"), ("V", "all"), ("esc", "none")]);
        } else if let Some(v) = self.current() {
            keys.extend(self.all().map(|(_, does)| ("p", does)));
            keys.push(("enter", "open"));
            keys.extend(words::play(&v.job).filter(|_| v.job.status.finished()).map(|does| ("o", does)));
            if self.refused() > 0 {
                keys.push(("A", "try refused again"));
            }
            keys.extend([("m", "menu"), ("a", "add"), ("/", "filter"), ("t", "sort")]);
        } else {
            keys.push(("a", "add"));
        }
        keys.extend([("?", "keys"), ("q", "quit")]);
        keys
    }

    /// Whether it's among those chosen, once there are any.
    fn mark(&self, v: &JobView) -> Option<Span<'static>> {
        (!self.selected.is_empty()).then(|| tick(self.selected.contains(&v.job.id)))
    }

    fn what(v: &JobView, c: Columns) -> Vec<Cell> {
        let mut cells = vec![];
        cells.extend(c.kind.map(|at| Cell::from(at, soft(words::kind(&v.job)))));
        let size = v.job.bytes_total.max(if v.job.status.finished() { v.job.bytes_done } else { 0 });
        cells.extend(c.size.map(|at| Cell::to(at, soft(if size > 0 { format::bytes(size) } else { "–".into() }))));
        cells
    }

    /// One that's on its way.
    fn coming(&self, i: usize, c: Columns, turn: Option<usize>) -> Row {
        let v = &self.jobs[i];
        let j = &v.job;
        let waits = j.status == JobStatus::Queued;
        let color = color(j);
        let part = self.anim.part(&j.id).unwrap_or_else(|| format::fraction(j.bytes_done, j.bytes_total));
        let moving = j.status == JobStatus::Active && words::busy(v).is_empty();
        let bar = if moving && j.bytes_total <= 0 && j.bytes_done > 0 {
            Bar { part: self.anim.adrift(), color }
        } else {
            Bar::to(part).color(color)
        };
        let mut cells = Self::what(v, c);
        let begun = j.bytes_done > 0 || v.speed_bps > 0.0;
        let speed = (moving && v.speed_bps > 0.0).then(|| words::mib(v.speed_bps));
        let (left, shade) = match j.status {
            JobStatus::Queued if self.ordering => (turn.map(words::nth).unwrap_or_default(), SOFT),
            JobStatus::Queued if turn == Some(0) && v.phase.is_empty() => ("next".into(), SOFT),
            JobStatus::Paused => ("paused".into(), PAUSED),
            JobStatus::Failed => (words::uncapital(&words::why(v, true)), BAD),
            _ => (words::left(v), SOFT),
        };
        // What there's no number for leaves its room to the words.
        let space = match (begun, &speed) {
            (_, Some(_)) => 12,
            (true, None) => c.percent.map_or(14, |at| c.end - at - 2),
            _ => c.end - c.bar.0,
        };
        let long = left.width() > space.min(if begun { space } else { 14 });
        let only_words = !begun && long;
        if !only_words {
            let known = j.bytes_total > 0 && (begun || !waits);
            cells.extend(c.percent.map(|at| Cell::to(at, if known { words::percent(j.bytes_done, j.bytes_total) } else { "–".into() })));
            let said = speed.map_or_else(|| dim("–"), Span::from);
            cells.extend(c.speed.filter(|_| left.width() <= 12).map(|at| Cell::to(at, said)));
        }
        cells.push(Cell::to(c.end, colored(shade, cut(&left, space))));
        let here = i == self.cursor;
        let name = j.name();
        let name = if here {
            bold(name)
        } else if waits {
            soft(name)
        } else {
            name.into()
        };
        let bar = (!only_words).then_some((bar, c.bar.0, c.bar.1));
        Row { mark: self.mark(v), left: vec![name], cells, bar, here, ..Default::default() }
    }

    /// One that's here, or that nobody waits for any more.
    fn here(&self, i: usize, c: Columns) -> Row {
        let v = &self.jobs[i];
        let j = &v.job;
        let mut cells = Self::what(v, c);
        let here = i == self.cursor;
        // It has only just come in.
        let new = self.anim.flashing(&j.id, Instant::now());
        if j.status.finished() {
            let (mark, color) = if j.options.missing.is_empty() { ("✓", GOOD) } else { ("!", PAUSED) };
            let said = match (c.percent.is_some(), j.options.torbox_only, j.options.missing.len()) {
                (false, ..) => mark.into(),
                (_, true, _) => "✓ in TorBox".into(),
                (.., 0) => "✓ here".into(),
                (.., n) => format!("! {n} missing"),
            };
            cells.push(Cell::from(c.bar.0, if new { Span::from(said).style(bold("").style.fg(color)) } else { colored(color, said) }));
        }
        let room = c.end.saturating_sub(c.bar.0 + if c.percent.is_some() { 13 } else { 3 });
        cells.push(Cell::to(c.end, dim(cut(&words::came(v, Local::now()), room))));
        let strong = here || j.options.fresh;
        let mut left = vec![if strong { bold(j.name()) } else { j.name().into() }];
        if j.options.fresh {
            left.extend([" ".into(), dot()]);
        }
        Row { mark: self.mark(v), left, cells, here, ..Default::default() }
    }

    /// What there's to say of the current one, and how fast it is.
    fn about(&self, page: &mut Page) {
        let wide = 2 * (page.width / 2).saturating_sub(4);
        if let Some(v) = self.current() {
            page.aside("Chosen", about(v, page.wide()));
            if v.job.status == JobStatus::Active {
                let speed = words::speed(v.speed_bps);
                return page.speed("Its speed", speed, self.anim.graph(Some(&v.job.id), wide));
            }
        } else {
            page.aside("Chosen", vec![]);
        }
        page.speed("Speed of all", words::speed(self.anim.speed()), if self.anim.busy() { self.anim.graph(None, wide) } else { vec![] });
    }
}

/// A download's bar goes by how it's doing.
pub fn color(j: &Job) -> Color {
    match j.status {
        JobStatus::Paused => PAUSED,
        JobStatus::Failed => BAD,
        JobStatus::Active if j.options.channel != 0 => LIVE,
        _ => WATER,
    }
}

/// What it's called, and what that is.
pub fn fact(name: &str, value: impl Into<String>) -> Line<'static> {
    vec![dim(format!("{name:9} ")), Span::from(value.into())].into()
}

/// How far it is on its way to Telegram, or why it isn't there.
pub fn in_telegram(v: &JobView) -> Option<Line<'static>> {
    let why = v.job.options.telegram.as_ref().map(|s| s.error.clone()).filter(|e| !e.is_empty());
    let said = words::telegram(v)?;
    Some(match why {
        Some(why) => bad(format!("{}: {why}", words::capital(&said))).into(),
        None => fact("telegram", said.trim_start_matches("↑ Telegram ").trim_start_matches("↑ ").trim_end_matches(" Telegram").to_string()),
    })
}

fn about(v: &JobView, wide: bool) -> Vec<Line<'static>> {
    let j = &v.job;
    let mut lines = vec![bold(j.name()).into()];
    let so_far = words::so_far(v);
    if !wide {
        let place = if j.options.torbox_only { String::new() } else { format!(", into {}", words::folder(j)) };
        lines.push(soft(format!("from {}{place}", words::from(j))).into());
        lines.push(if j.status == JobStatus::Failed { bad(words::why(v, false)).into() } else { soft(so_far).into() });
        return lines;
    }
    lines.push(fact("from", words::from(j)));
    if !j.options.torbox_only {
        lines.push(fact("into", words::folder(j)));
    }
    if !so_far.is_empty() {
        lines.push(fact(if j.status.finished() { "size" } else { "so far" }, so_far));
    }
    lines.extend(in_telegram(v));
    match j.status {
        JobStatus::Failed => lines.push(bad(words::why(v, false)).into()),
        JobStatus::Queued => lines.push(soft(words::waiting(v)).into()),
        _ => {}
    }
    lines
}

/// Before there's anything to show.
fn start(page: &mut Page) {
    page.text(bold("Give it a link. It does the rest."));
    page.text(soft("Files, videos and torrents. It keeps going when you leave."));
    page.gap();
    for (key, does) in [
        ("a", "Add a download, or just paste its link here"),
        ("3", "Follow a channel, and what’s new comes by itself"),
        ("5", "Look through a server, or share a folder"),
        ("?", "All the keys"),
    ] {
        page.text(vec![colored(WATER, format!("{key}  ")), does.into()]);
    }
    page.aside("Good to know", vec![soft("Everything goes into your download folder. 6 is where you change that.").into()]);
    page.speed("Speed", words::speed(0.0), vec![]);
}
