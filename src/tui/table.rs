//! Draws the dashboard: a live title line, the job table, and what
//! there is to say about the current job.

use std::time::Instant;

use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};

use super::{
    anim,
    model::Model,
    page::{ACCENT, BOLD, DIM, ERROR, HIGHLIGHT, NOTE, Page, check, fit, rgb, status_style, window},
    sort::JobSort,
};
use crate::{
    daemon::protocol::JobView,
    format,
    store::{JobStatus, JobType},
};

const HELP: &str = "space select  p pause  r resume  x cancel  R retry  d remove  D remove+delete  o play  i details  t sort  n new  \
    w webdav  s settings  S serve  ↑/↓ move  q quit";
/// Lines kept free for messages, so the table only changes size when
/// there's more to say than usual.
const MESSAGE_LINES: usize = 2;

const BAR: usize = 18;
const SPARK: usize = 6;
/// Every column but the last two, which share what's left: a path and a
/// link, both often long.
const COLUMNS: [(&str, usize); 7] =
    [("", 3), ("ID", 9), ("Type", 8), ("Status", 12), ("Progress", BAR + 5), ("Speed", SPARK + 12), ("ETA", 10)];
const MIN_PATH: usize = 16;
const MIN_SOURCE: usize = 20;

/// How wide the Path and Source columns are. Links run longer than
/// paths, so Source gets more of the extra.
pub fn flexible(width: usize) -> (usize, usize) {
    // Each cell has a space either side.
    let taken: usize = COLUMNS.iter().map(|c| c.1 + 2).sum::<usize>() + 4;
    let extra = width.saturating_sub(taken + MIN_PATH + MIN_SOURCE);
    (MIN_PATH + extra * 2 / 5, MIN_SOURCE + extra - extra * 2 / 5)
}

impl Model {
    pub fn draw_dashboard(&self, page: &mut Page) {
        page.spans(1, self.header());
        self.messages(page);
        let messages = page.foot_height();
        page.help(HELP);
        let taken = page.body.len() + page.foot_height() - messages + messages.max(MESSAGE_LINES);
        let rows = page.height.saturating_sub(taken + 1).max(3);

        let (path, source) = flexible(page.width);
        let titles = COLUMNS.iter().copied().chain([("Path", path), ("Source", source)]);
        page.line(Line::styled(titles.map(|(t, w)| format!(" {} ", fit(t, w))).collect::<String>(), BOLD));
        let now = Instant::now();
        let shown = window(self.cursor, rows, self.jobs.len());
        let blank = rows - shown.len();
        for i in shown {
            page.line(self.row(i, path, source, now));
            if i == self.cursor {
                page.focus();
            }
        }
        // The help stays put however few jobs there are.
        for _ in 0..blank {
            page.line("");
        }
    }

    fn header(&self) -> Vec<Span<'static>> {
        let mut out: Vec<Span> = vec![Span::styled(" godl ", *HIGHLIGHT)];
        let accent = Style::new().fg(*ACCENT);
        if self.count(JobStatus::Active) > 0 {
            out.extend(["  ".into(), Span::styled(anim::spinner(self.anim.frame()).to_string(), accent.patch(BOLD))]);
        }
        out.push(Span::styled(format!("  {} job(s)", self.jobs.len()), BOLD));
        use JobStatus::*;
        for s in [Active, Queued, Seeding, Paused, Failed, Completed] {
            let n = self.count(s);
            if n > 0 {
                out.extend([Span::styled(" · ", DIM), Span::styled(format!("{n} {s}"), status_style(s))]);
            }
        }
        if self.anim.speed() > 0.0 {
            let spark = self.anim.speed_sparkline(8);
            out.push(Span::styled(format!("  {spark} ↓ {}", format::speed(self.anim.speed())), accent));
        }
        if let Some(f) = self.overall() {
            out.push("  ".into());
            out.extend(gradient_bar(f, 15));
            out.push(format!(" {:3.0}%", (f * 100.0).floor()).into());
        }
        if !self.selected.is_empty() {
            out.push(Span::styled(format!("  ({} selected)", self.selected.len()), BOLD));
        }
        if self.sort != JobSort::Newest || self.reversed {
            let arrow = if self.reversed { " ↕" } else { "" };
            out.push(Span::styled(format!("  sorted by {}{arrow}", self.sort.name()), DIM));
        }
        out
    }

    /// How far along everything in flight is, by size, moving in step
    /// with the bars in the table.
    fn overall(&self) -> Option<f64> {
        let (mut done, mut total) = (0.0, 0.0);
        for j in self.jobs.iter().map(|j| &j.job) {
            if matches!(j.status, JobStatus::Active | JobStatus::Queued) && j.bytes_total > 0 {
                total += j.bytes_total as f64;
                done += j.bytes_total as f64 * self.anim.fraction(&j.id);
            }
        }
        (total > 0.0).then(|| done / total)
    }

    fn messages(&self, page: &mut Page) {
        if let Some(e) = &self.lost {
            page.foot(ERROR, &format!("daemon connection error: {e}"));
        }
        if !self.status.is_empty() {
            return page.foot(NOTE, &self.status);
        }
        let Some(JobView { job, phase, .. }) = self.current() else { return };
        if job.status == JobStatus::Failed && !job.error_msg.is_empty() {
            page.foot(ERROR, &format!("{} failed: {}", job.id, job.error_msg));
        } else if job.status == JobStatus::Active && phase.starts_with("TorBox") {
            page.foot(NOTE, phase);
        }
    }

    fn row(&self, i: usize, path: usize, source: usize, now: Instant) -> Line<'static> {
        let v = &self.jobs[i];
        let j = &v.job;
        let frame = self.anim.frame();
        let status = format!("{} {}", anim::icon(j.status, frame, self.anim.flashing(&j.id, now)), j.status);
        let kind = if j.kind == JobType::Torrent && j.options.torbox() { "torbox" } else { j.kind.as_str() };
        let eta = match j.status {
            JobStatus::Seeding => format!("ratio {:.2}", v.ratio),
            s => format::eta(v.eta_seconds, s),
        };
        let cells = [
            check(self.selected.contains(&j.id)).to_string(),
            j.id.clone(),
            kind.into(),
            status,
            self.progress(v, frame),
            self.speed(v),
            eta,
        ];
        let cell = |text: &str, width| Span::raw(format!(" {} ", fit(text, width)));
        let mut line: Line = cells.iter().zip(COLUMNS).map(|(text, (_, w))| cell(text, w)).collect();
        line.push_span(cell(&format::shorten_home(&j.output), path));
        line.push_span(cell(&format::shorten_home(&j.source), source));
        if i == self.cursor {
            return line.style(*HIGHLIGHT);
        }
        line.spans[3].style = status_style(j.status);
        line
    }

    fn progress(&self, v: &JobView, frame: usize) -> String {
        let f = self.anim.fraction(&v.job.id);
        let known = v.job.bytes_total > 0 || v.job.status == JobStatus::Completed;
        let bar = anim::bar(f, BAR, frame, v.job.status, known);
        if known { format!("{bar} {:3.0}%", (f * 100.0).floor()) } else { format!("{bar}   --") }
    }

    fn speed(&self, v: &JobView) -> String {
        match v.job.status {
            JobStatus::Seeding => format!("up {}", format::speed(v.upload_bps)),
            JobStatus::Active => format!("{} {}", self.anim.job_sparkline(&v.job.id, SPARK), format::speed(v.speed_bps)),
            _ => format::speed(v.speed_bps),
        }
    }
}

fn gradient_bar(fraction: f64, width: usize) -> impl Iterator<Item = Span<'static>> {
    let full = (fraction * width as f64).round() as usize;
    (0..width).map(move |i| {
        let mix = |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * i as f64 / (width - 1) as f64) as u8;
        if i < full {
            Span::styled("█", Style::new().fg(rgb(mix(0x5F, 0x7B), mix(0xD6, 0x61), mix(0xC9, 0xFF))))
        } else {
            Span::styled("░", Style::new().fg(Color::Indexed(241)))
        }
    })
}
