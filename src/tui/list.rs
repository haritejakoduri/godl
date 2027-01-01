//! The downloads: those on their way each fill a glass, and below them is
//! what's ready to open.

use std::time::Instant;

use chrono::Local;
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use super::{
    model::Model,
    page::{Glass, Head, Key, Page, Row, bad, bold, cut, soft, tick},
    paint::WATER,
    sort::{self, JobSort, Show},
    words::{self, Beside, Place},
};
use crate::{daemon::protocol::JobView, format, store::JobStatus, summary::Summary};

pub const KEYS: &[Key] = &[
    ("space", "Pause, resume, start now or try again"),
    ("p", "Pause all, or resume all"),
    ("enter", "Open it, and see its files"),
    ("o", "Watch it or listen to it"),
    ("a", "Add a download, or just paste its link"),
    ("d  D", "Remove it, or its files too"),
    ("x  R", "Cancel it, start it over"),
    ("A", "Try all again that a video site refused"),
    ("/", "Search"),
    ("t  T", "Sort by something else, the other way round"),
    ("F", "Show only some: what’s ready, what failed…"),
    ("v  V", "Choose several, or all"),
    ("1-4", "Downloads, Servers, Share, Settings (or tab)"),
    ("q", "Quit; downloads go on"),
];

impl Model {
    pub fn draw_list(&self, page: &mut Page) {
        let speed = format::bytes(self.anim.speed() as i64);
        let (n, unit) = speed.split_once(' ').unwrap_or((&speed, "B"));
        let line = Summary::of(&self.snapshot).headline();
        // At rest the unit most speeds have.
        let unit = if self.anim.speed() > 0.0 { unit } else { "MiB" };
        page.head(Head { number: Some((n.into(), format!(" {unit}/s"))), line, ..Default::default() });
        page.keys(&self.list_keys());
        if self.snapshot.is_empty() {
            return start(page);
        }
        if let Some(row) = self.search.row(page.inner()) {
            page.row(row);
            page.gap();
        }
        let by = JobSort::ALL[self.order.sort as usize].1.to_lowercase();
        let by = (self.order.sort != JobSort::Newest).then_some(&by[..]);
        if let Some(said) = sort::said(self.order.show.name(), by, self.order.reversed) {
            page.text(soft(format!("Showing {}", if self.order.show == Show::All { format!("all {said}") } else { said })));
            page.gap();
        }
        if self.jobs.is_empty() {
            return page.text(match &self.search.query[..] {
                "" => "There are none of those now. F shows others.".into(),
                q => format!("No download matches “{q}”."),
            });
        }
        let place = |i: usize| Place::of(self.jobs[i].job.status);
        let first = |i: usize| i == 0 || place(i) != place(i - 1);
        // An empty line and what comes next, where that has a name.
        let above = |i: usize| if first(i) && place(i) != Place::OnTheWay { 1 + usize::from(i > 0) } else { 0 };
        let coming = (0..self.jobs.len()).take_while(|i| place(*i) == Place::OnTheWay).count();
        // At least the first of those that are ready is to be seen too.
        let tall = 3 * coming + if coming < self.jobs.len() { 3 } else { 0 } <= page.room();
        let height = |i: usize| above(i) + if tall && i < coming { 3 } else { 1 };
        let inner = page.inner();
        page.list(self.jobs.len(), self.cursor, height, |i| {
            let mut rows = vec![];
            if above(i) > 0 {
                rows.extend((i > 0).then(Row::default));
                rows.push(Line::from(bold(place(i).heading())).into());
            }
            rows.push(if i < coming { self.coming(i, tall, inner) } else { self.here(i) });
            rows
        });
    }

    fn list_keys(&self) -> Vec<Key> {
        let mut keys: Vec<Key> = self.step().map(|(_, does, _)| ("space", does)).into_iter().collect();
        if !self.selected.is_empty() {
            keys.extend([("d", "remove"), ("v", "choose"), ("V", "all"), ("esc", "none")]);
        } else if let Some(v) = self.current() {
            keys.extend(self.all().map(|(_, does)| ("p", does)));
            keys.push(("enter", "open"));
            keys.extend(words::play(&v.job).filter(|_| v.job.status.finished()).map(|does| ("o", does)));
            if self.refused() > 0 {
                keys.push(("A", "try refused again"));
            }
            keys.extend([("a", "add"), ("/", "search")]);
        } else {
            keys.push(("a", "add"));
        }
        keys.extend([("?", "help"), ("q", "quit")]);
        keys
    }

    /// Whether it's among those chosen, once there are any.
    fn mark(&self, v: &JobView) -> Option<Span<'static>> {
        (!self.selected.is_empty()).then(|| tick(self.selected.contains(&v.job.id)))
    }

    /// One that's on its way, in a glass of its own.
    fn coming(&self, i: usize, tall: bool, inner: usize) -> Row {
        let v = &self.jobs[i];
        let j = &v.job;
        let name = j.name();
        // What's said may be long, but which one it is matters too.
        let brief = |s: &str| cut(s, inner.saturating_sub(2 + name.width().min(inner * 2 / 5)));
        let (right, wrong) = match words::beside(v, Local::now()) {
            // The speed is the first to go, for the name to have more room.
            Beside::Columns([part, speed, left]) => {
                let columns = match inner {
                    64.. => format!("{part:>7}{speed:>14}{left:>17}"),
                    40.. => format!("{part:>6}{left:>17}"),
                    _ if part.is_empty() => left,
                    _ => part,
                };
                (columns, false)
            }
            Beside::Line(s) => (brief(&s), false),
            Beside::Wrong(s) => (brief(&s), true),
        };
        let moving = j.status == JobStatus::Active;
        let water = match self.anim.part(&j.id) {
            _ if moving && j.bytes_total <= 0 => self.anim.adrift(),
            Some(part) => 0.0..part,
            None => 0.0..format::fraction(j.bytes_done, j.bytes_total),
        };
        let glass = Glass {
            water,
            paused: j.status == JobStatus::Paused,
            failed: wrong,
            tall,
            lean: if moving && v.speed_bps > 0.0 { self.anim.lean() } else { 0 },
        };
        let right = if wrong { bad(right) } else { right.into() };
        Row { mark: Some(self.mark(v).unwrap_or_default()), left: vec![bold(name)], right: vec![right], ..Default::default() }
            .on(glass)
            .here(i == self.cursor)
    }

    /// One that isn't: a line in a list.
    fn here(&self, i: usize) -> Row {
        let v = &self.jobs[i];
        let ready = v.job.status.finished();
        let mark = self.mark(v).unwrap_or_else(|| if ready { tick(true) } else { " ".into() });
        let (Beside::Line(said) | Beside::Wrong(said)) = words::beside(v, Local::now()) else { return Row::default() };
        let mut left = vec![Span::from(v.job.name())];
        if v.job.options.fresh {
            left = vec![bold(v.job.name()), Span::styled(" ●", Style::new().fg(WATER).add_modifier(Modifier::BOLD))];
        }
        let row = Row::new(mark, left, soft(said)).here(i == self.cursor);
        // It has only just come in.
        if self.anim.flashing(&v.job.id, Instant::now()) { row.on(Glass { water: 0.0..1.0, ..Default::default() }) } else { row }
    }
}

/// Before there's anything to show.
fn start(page: &mut Page) {
    for _ in 0..page.room().saturating_sub(6) / 3 {
        page.row(Row::default());
    }
    page.text(bold("Give it a link. It does the rest."));
    page.text(soft("Files, videos and torrents. It keeps going when you leave."));
    page.row(Row::default());
    for (key, does) in
        [("a", "Add a download, or just paste its link here"), ("2", "Look through a server of yours"), ("3", "Share a folder")]
    {
        page.text(vec![bold(format!("{key}  ")), does.into()]);
    }
}
