//! One job's details: its full source and destination, and every file
//! with its own progress. A torrent's files can be chosen here too.

use std::{collections::HashMap, ops::Range};

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::Span,
};

use super::{
    anim,
    effects::{Answer, Ask},
    model::{Context, Next, plain},
    page::{ACCENT, BOLD, DIM, ERROR, NOTE, Page, check, cut, fit, mark, moved, status_style, window},
};
use crate::{
    daemon::protocol::{FileEntry, JobView},
    format, paths,
    store::{JobStatus, JobType},
    torrent::Selection,
};

pub struct Details {
    job: String,
    files: Option<Vec<FileEntry>>,
    note: String,
    err: String,
    /// Whether files can be ticked: a running torrent's can as it
    /// downloads, any other's once asked for with "c".
    pub choosing: Option<Choosing>,
    /// Ticks not applied yet, by file index.
    pub pick: HashMap<usize, bool>,
    /// The file under the cursor, or where the list can only be scrolled,
    /// the topmost one shown.
    pub cursor: usize,
    msg: String,
    /// The job is over, so the list isn't being refreshed.
    settled: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Choosing {
    /// Waiting for the full list.
    Asked,
    /// It's in, and stands until the torrent runs.
    Offline,
    Live,
}

const BAR: usize = 12;
const SIZE: usize = 21;

impl Details {
    pub fn new(job: String) -> Self {
        Self {
            job,
            files: None,
            note: String::new(),
            err: String::new(),
            choosing: None,
            pick: HashMap::new(),
            cursor: 0,
            msg: String::new(),
            settled: false,
        }
    }

    fn view<'a>(&self, cx: &Context<'a>) -> Option<&'a JobView> {
        cx.jobs.iter().find(|j| j.job.id == self.job)
    }

    fn files(&self) -> &[FileEntry] {
        self.files.as_deref().unwrap_or_default()
    }

    fn selectable(&self) -> bool {
        matches!(self.choosing, Some(Choosing::Live | Choosing::Offline))
    }

    fn wants(&self, f: &FileEntry) -> bool {
        self.pick.get(&f.index).copied().unwrap_or(!f.skipped)
    }

    /// Drops ticks the torrent has taken on by now.
    fn prune(&mut self) {
        let files = self.files.as_deref().unwrap_or_default();
        self.pick.retain(|i, on| files.iter().any(|f| f.index == *i && f.skipped == *on));
        self.cursor = self.cursor.min(files.len().saturating_sub(1));
    }

    fn set(&mut self, i: usize, on: bool) {
        let f = &self.files()[i];
        let (index, was) = (f.index, !f.skipped);
        if on == was {
            self.pick.remove(&index);
        } else {
            self.pick.insert(index, on);
        }
    }

    fn chosen(&self) -> Vec<bool> {
        let mut on = vec![false; self.files().len()];
        for f in self.files() {
            if let Some(slot) = on.get_mut(f.index) {
                *slot = self.wants(f);
            }
        }
        on
    }

    /// The ticks as --files takes them.
    pub fn spec(&self) -> String {
        Selection::spec(&self.chosen())
    }

    pub fn answer(&mut self, answer: Answer, cx: &Context) -> Option<Ask> {
        match answer {
            Answer::JobFiles(result) => {
                match result {
                    // Not running yet: keep the list being chosen from.
                    Ok(r) if self.choosing == Some(Choosing::Offline) && !r.live => {}
                    Ok(r) => {
                        self.err.clear();
                        (self.files, self.note) = (Some(r.files), r.note);
                        if r.live {
                            self.choosing = Some(Choosing::Live);
                        } else if self.choosing == Some(Choosing::Live) {
                            self.choosing = None;
                        }
                        self.prune();
                    }
                    Err(e) => self.err = format!("{e:#}"),
                }
                let over = |s| matches!(s, JobStatus::Completed | JobStatus::Failed | JobStatus::Canceled);
                self.settled = self.view(cx).is_none_or(|j| over(j.job.status));
                return (!self.settled).then(|| Ask::RefreshJobFiles(self.job.clone()));
            }
            Answer::TorrentChoice(Ok(files)) => {
                (self.files, self.choosing, self.cursor) = (Some(files), Some(Choosing::Offline), 0);
                self.note.clear();
                self.err.clear();
                self.prune();
            }
            Answer::TorrentChoice(Err(e)) => {
                self.choosing = None;
                self.msg = format!("couldn't list the files: {e:#}");
            }
            Answer::FilesSelected(Ok(())) => {
                self.pick.clear();
                self.msg = "applied".into();
                // Adding files restarts a finished job, so it's worth
                // watching again.
                if std::mem::take(&mut self.settled) {
                    return Some(Ask::RefreshJobFiles(self.job.clone()));
                }
            }
            Answer::FilesSelected(Err(e)) => self.msg = format!("error: {e:#}"),
            _ => {}
        }
        None
    }

    pub fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        if let KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | 'i') = plain(k) {
            return Next::close();
        }
        let len = self.files().len();
        if !self.selectable() {
            let torrent = self.view(cx).is_some_and(|j| j.job.kind == JobType::Torrent);
            if plain(k) == KeyCode::Char('c') && torrent && self.choosing.is_none() {
                self.choosing = Some(Choosing::Asked);
                self.msg.clear();
                return Next::Ask(Ask::TorrentChoice(self.job.clone()));
            }
            let rows = self.rows(cx);
            let code = if plain(k) == KeyCode::Char(' ') { KeyCode::PageDown } else { plain(k) };
            let tops = len.saturating_sub(rows) + 1;
            self.cursor = moved(code, self.cursor, tops, rows).unwrap_or(self.cursor);
            return Next::Stay;
        }
        self.msg.clear();
        match plain(k) {
            KeyCode::Char(' ' | 'x') if len > 0 => {
                self.set(self.cursor, !self.wants(&self.files()[self.cursor]));
                self.cursor = (self.cursor + 1).min(len - 1);
            }
            KeyCode::Char(c @ ('a' | 'n')) => (0..len).for_each(|i| self.set(i, c == 'a')),
            KeyCode::Char('u') => self.pick.clear(),
            KeyCode::Char('s') if !self.pick.is_empty() => {
                if !self.chosen().contains(&true) {
                    self.msg = "tick at least one file (a ticks all)".into();
                    return Next::Stay;
                }
                self.msg = "applying...".into();
                return Next::Ask(Ask::SelectFiles { job: self.job.clone(), spec: self.spec() });
            }
            code => self.cursor = moved(code, self.cursor, len, self.rows(cx)).unwrap_or(self.cursor),
        }
        Next::Stay
    }

    /// How many files fit on the screen.
    fn rows(&self, cx: &Context) -> usize {
        let mut page = Page::new(Rect::new(0, 0, cx.size.0, cx.size.1));
        self.frame(&mut page, cx, None);
        page.room().max(3)
    }

    /// Everything but the file rows, above and below them.
    fn frame(&self, page: &mut Page, cx: &Context, shown: Option<Range<usize>>) {
        let Some(v) = self.view(cx) else {
            page.text(NOTE, "That job is no longer in the list.");
            return page.help("esc close");
        };
        let j = &v.job;
        let name = match j.kind {
            JobType::WebDav => j.source.clone(),
            _ => paths::base_name(&j.output),
        };
        page.spans(1, vec![Span::styled(format!("{name}  "), BOLD), Span::styled(j.status.as_str(), status_style(j.status))]);
        let mut line = |label: &str, value: String| {
            page.spans(1, vec![Span::styled(format!("{label:9}"), DIM), Span::raw(value)]);
        };
        line("Source", j.source.clone());
        line("Saved to", format::shorten_home(&j.output));
        if j.options.torbox() {
            let via = match &v.phase[..] {
                "from TorBox" => "TorBox has it; downloading the files here",
                p if j.status == JobStatus::Active && !p.is_empty() => p.strip_prefix("TorBox: ").unwrap_or(p),
                _ => "TorBox",
            };
            line("Via", via.into());
        }
        if j.status == JobStatus::Failed {
            page.text(ERROR, &j.error_msg);
        }

        let files = self.files();
        match &self.files {
            _ if !self.err.is_empty() => page.text(ERROR, format!("error: {}", self.err)),
            None => page.text(NOTE, "loading the file list..."),
            Some(files) => {
                let mut about = summary(files);
                if self.selectable() && !self.pick.is_empty() {
                    let chosen = self.chosen().iter().filter(|on| **on).count();
                    about += &format!("  —  {} change(s) not applied: {chosen} of {} files", self.pick.len(), files.len());
                }
                page.text(NOTE, about);
                page.text(DIM, &self.note);
                let indent = if self.selectable() { 7 } else { 1 };
                page.line(Span::styled(format!("{:indent$}{:BAR$}        {:>SIZE$}  FILE", "", "PROGRESS", "SIZE"), DIM));
            }
        }

        let help = match self.choosing {
            Some(Choosing::Asked) => "getting the file list...  esc close",
            Some(_) if self.pick.is_empty() => "↑/↓ move  space tick/untick  a all  n none  esc close",
            Some(_) => "space tick  a all  n none  s apply  u undo  esc close",
            None if j.kind == JobType::Torrent => "↑/↓ scroll  c choose files  esc close",
            None => "↑/↓ scroll  pgup/pgdn page  esc close",
        };
        let mut foot = String::new();
        let n = files.len();
        // Unless told what's shown, as wide as that could get: how many
        // rows are left depends on how this wraps.
        let (from, to) = shown.map_or((n, n), |r| (r.start + 1, r.end));
        if (from, to) != (1, n) {
            foot = format!("files {from}–{to} of {n}   ");
        }
        if !self.msg.is_empty() {
            foot += &format!("{}   ", self.msg);
        }
        page.help(&(foot + help));
    }

    pub fn draw(&self, page: &mut Page, cx: &Context) {
        // The page may be smaller than the last known screen, never the
        // other way round for longer than a frame.
        let cx = &Context { size: (page.width as u16, page.height as u16), ..*cx };
        let rows = self.rows(cx);
        let len = self.files().len();
        let shown = if self.selectable() {
            window(self.cursor, rows, len)
        } else {
            let top = self.cursor.min(len.saturating_sub(rows));
            top..(top + rows).min(len)
        };
        self.frame(page, cx, Some(shown.clone()));
        let Some(v) = self.view(cx).filter(|_| self.err.is_empty()) else { return };
        for i in shown {
            page.line(self.row(i, v.job.status, page.width));
        }
    }

    fn row(&self, i: usize, job: JobStatus, width: usize) -> Vec<Span<'static>> {
        let f = &self.files()[i];
        let done = f.length > 0 && f.done >= f.length;
        let status = if done { JobStatus::Completed } else { job };
        let part = format::fraction(f.done, f.length);
        let mut bar = anim::bar(part, BAR, 0, status, true);
        let mut percent = format!("{:3.0}%", (part * 100.0).floor());
        let mut size = format::bytes(f.length);
        let (mut bar_style, mut name_style) = (Style::new(), Style::new());
        if f.skipped {
            (bar, percent) = (" ".repeat(BAR), "skip".into());
            name_style = DIM.add_modifier(Modifier::CROSSED_OUT);
        } else if f.length <= 0 {
            (bar, percent, size) = ("·".repeat(BAR), String::new(), format!("{} so far", format::bytes(f.done)));
        } else if done {
            bar_style = status_style(JobStatus::Completed);
        } else {
            size = format!("{} / {size}", format::bytes(f.done));
        }
        let mut line = vec![];
        if self.selectable() {
            let changed = if self.pick.contains_key(&f.index) { BOLD.fg(*ACCENT) } else { Style::new() };
            line.extend([mark(i == self.cursor).into(), Span::styled(check(self.wants(f)), changed), " ".into()]);
        }
        let before = if self.selectable() { 6 } else { 0 } + 1 + BAR + 6 + SIZE + 4;
        line.extend([
            Span::styled(format!(" {bar}"), bar_style),
            format!(" {percent:>5}  {}  ", fit(&format!("{size:>SIZE$}"), SIZE)).into(),
            Span::styled(cut(&f.path, width.saturating_sub(before).max(10)), name_style),
        ]);
        line
    }
}

/// How many files, how big, and how many are finished or left out.
fn summary(files: &[FileEntry]) -> String {
    let wanted = || files.iter().filter(|f| !f.skipped && f.length > 0);
    let total: i64 = wanted().map(|f| f.length).sum();
    let mut parts = vec![format!("{} file(s)", files.len())];
    if total > 0 {
        parts.push(format::bytes(total));
    }
    if files.len() > 1 {
        parts.push(format!("{} finished", wanted().filter(|f| f.done >= f.length).count()));
    }
    let skipped = files.iter().filter(|f| f.skipped).count();
    if skipped > 0 {
        parts.push(format!("{skipped} skipped"));
    }
    parts.join(" · ")
}
