//! One download, opened: how far it has got, where it's from and where it
//! goes, and every file in it. A torrent's files can be chosen here too.

use chrono::Local;
use crossterm::event::{KeyCode, KeyEvent};

use super::{
    effects::{Answer, Ask},
    files::Files,
    list::{color, fact},
    model::{Context, Next, plain},
    page::{Bar, Cell, Key, Page, Row, bad, bold, colored, cut, dim, soft},
    paint::{BAD, PAUSED, SOFT},
    words,
};
use crate::{
    daemon::protocol::JobView,
    format, paths,
    store::{JobStatus, JobType},
};

pub const KEYS: &[Key] = &[
    ("space", "Pause, resume, start now or try again"),
    ("o", "Watch it or listen to it"),
    ("e  l", "Rename it, give it a new link"),
    ("O  c", "Open its folder, copy its link"),
    ("M", "Try those of a list again that are missing"),
    ("d  D", "Remove it, or its files too"),
    ("S", "Send it to Telegram, or don’t after all"),
    ("R", "Start it over"),
    ("x", "Choose which files of a torrent to download"),
    ("a  n", "Tick all of them, or none"),
    ("s  u", "Apply what’s ticked, or undo it"),
    ("esc", "Back"),
];

pub struct Details {
    pub job: String,
    pub files: Option<Files>,
    /// Why the list isn't all of them.
    note: String,
    err: String,
    /// Whether files can be ticked: a running torrent's can as it
    /// downloads, any other's once asked for with "x".
    pub choosing: Option<Choosing>,
    msg: String,
    /// The job is over, so the list isn't being refreshed.
    settled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choosing {
    /// Waiting for the full list.
    Asked,
    /// It's in, and stands until the torrent runs.
    Offline,
    Live,
}

impl Details {
    pub fn new(job: String) -> Self {
        Self { job, files: None, note: String::new(), err: String::new(), choosing: None, msg: String::new(), settled: false }
    }

    fn view<'a>(&self, cx: &Context<'a>) -> Option<&'a JobView> {
        cx.jobs.iter().find(|j| j.job.id == self.job)
    }

    fn tickable(&self) -> bool {
        matches!(self.choosing, Some(Choosing::Live | Choosing::Offline))
    }

    fn changed(&self) -> usize {
        self.files.as_ref().filter(|_| self.tickable()).map_or(0, Files::changed)
    }

    pub fn answer(&mut self, answer: Answer, cx: &Context) -> Option<Ask> {
        match answer {
            Answer::JobFiles(result) => {
                match result {
                    // Not running yet: keep the list being chosen from.
                    Ok(r) if self.choosing == Some(Choosing::Offline) && !r.live => {}
                    Ok(r) => {
                        self.err.clear();
                        self.note = r.note;
                        if r.live {
                            self.choosing = Some(Choosing::Live);
                        } else if self.choosing == Some(Choosing::Live) {
                            self.choosing = None;
                        }
                        match &mut self.files {
                            Some(f) => f.update(r.files),
                            None => self.files = Some(Files::new(r.files)),
                        }
                    }
                    Err(e) => self.err = format!("{e:#}"),
                }
                let over = |s| matches!(s, JobStatus::Completed | JobStatus::Failed | JobStatus::Canceled);
                self.settled = self.view(cx).is_none_or(|j| over(j.job.status));
                return (!self.settled).then(|| Ask::RefreshJobFiles(self.job.clone()));
            }
            Answer::TorrentChoice(Ok(files)) => {
                (self.files, self.choosing) = (Some(Files::new(files)), Some(Choosing::Offline));
                self.note = if self.view(cx).is_some_and(|j| j.job.options.torbox_only) {
                    "What you leave ticked is downloaded here. It all stays in your TorBox account.".into()
                } else if self.view(cx).is_some_and(|j| j.job.status.finished()) {
                    "This torrent is finished. It starts again to fetch what you add; files already here aren’t downloaded twice.".into()
                } else {
                    "What’s already here of the files you leave out is kept.".into()
                };
                self.err.clear();
            }
            Answer::TorrentChoice(Err(e)) => {
                self.choosing = None;
                self.msg = format!("Couldn’t list the files: {e:#}");
            }
            Answer::FilesSelected(Ok(())) => {
                self.msg = "Applied".into();
                self.choosing = self.choosing.filter(|c| *c == Choosing::Live);
                // Adding files restarts a finished job, so it's worth
                // watching again.
                if std::mem::take(&mut self.settled) {
                    return Some(Ask::RefreshJobFiles(self.job.clone()));
                }
            }
            Answer::FilesSelected(Err(e)) => self.msg = format!("{e:#}"),
            _ => {}
        }
        None
    }

    pub fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        self.msg.clear();
        let (code, tickable) = (plain(k), self.tickable());
        let asked = self.choosing == Some(Choosing::Offline);
        match code {
            // Back to how it was.
            KeyCode::Esc if asked => {
                (self.choosing, self.files) = (None, None);
                return Next::Ask(Ask::JobFiles(self.job.clone()));
            }
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | 'i') => return Next::close(),
            KeyCode::Char('x') if self.choosing.is_none() && self.view(cx).is_some_and(|j| j.job.kind == JobType::Torrent) => {
                self.choosing = Some(Choosing::Asked);
                return Next::Ask(Ask::TorrentChoice(self.job.clone()));
            }
            KeyCode::Char('u') if tickable => self.files.iter_mut().for_each(Files::reset),
            KeyCode::Char('s') if self.changed() > 0 => {
                let Some(files) = self.files.as_ref().filter(|f| f.any()) else {
                    self.msg = "Tick at least one file.".into();
                    return Next::Stay;
                };
                self.msg = "Applying…".into();
                return Next::Ask(Ask::SelectFiles { job: self.job.clone(), spec: files.spec() });
            }
            // What they do in the list, for this one.
            KeyCode::Char(c @ (' ' | 'x')) if !(asked || tickable && c == 'x') => return Next::Act(code),
            KeyCode::Char('o' | 'd' | 'D' | 'r' | 'R' | 'e' | 'l' | 'c' | 'O' | 'M' | 'C' | 'S') => return Next::Act(code),
            _ => {
                if let Some(f) = &mut self.files {
                    f.key(code, tickable, usize::from(cx.size.1) / 2);
                }
            }
        }
        Next::Stay
    }

    pub fn keys(&self, cx: &Context) -> Vec<Key> {
        let mut keys = vec![];
        if let Some(v) = self.view(cx) {
            keys.extend(match self.choosing {
                _ if self.changed() > 0 => vec![("s", "apply"), ("u", "undo"), ("x", "tick"), ("a", "all"), ("n", "none")],
                Some(Choosing::Offline) => vec![("space", "tick"), ("a", "all"), ("n", "none")],
                _ => words::step(v).map(|(_, does)| ("space", does)).into_iter().collect(),
            });
            let j = &v.job;
            if j.status == JobStatus::Failed && j.kind == JobType::Url {
                keys.insert(0, ("l", "new link"));
            }
            if !j.options.missing.is_empty() {
                keys.push(("M", "try missing again"));
            }
            keys.extend(words::play(j).map(|does| ("o", does)));
            match self.choosing {
                Some(Choosing::Live) if self.changed() == 0 => keys.push(("x", "tick")),
                None if j.kind == JobType::Torrent => keys.push(("x", "choose files")),
                _ => {}
            }
            keys.extend([("m", "menu"), ("d", "remove")]);
        }
        keys.extend([("?", "keys"), ("esc", "back")]);
        keys
    }

    pub fn draw(&self, page: &mut Page, cx: &Context) {
        let Some(v) = self.view(cx) else { return };
        let j = &v.job;
        let going = !j.status.finished() && j.status != JobStatus::Canceled;
        page.title(j.name(), words::progress(v, Local::now()));
        page.keys(&self.keys(cx));
        self.about(page, v);
        if j.status == JobStatus::Active {
            page.speed("Its speed", words::speed(v.speed_bps), cx.anim.graph(Some(&j.id), page.width.saturating_sub(8)));
        }

        if going && (j.bytes_total > 0 || j.bytes_done > 0) {
            let part = cx.anim.part(&j.id).unwrap_or_else(|| format::fraction(j.bytes_done, j.bytes_total));
            let (end, wide) = (page.inner(), page.inner().saturating_sub(18));
            let size = if j.bytes_total > 0 { format::bytes(j.bytes_total) } else { String::new() };
            let percent = if j.bytes_total > 0 { words::percent(j.bytes_done, j.bytes_total) } else { String::new() };
            let cells = vec![Cell::to(wide + 6, bold(percent)), Cell::to(end, soft(size))];
            page.row(Row { bar: Some((Bar::to(part).color(color(j)), 0, wide)), cells, ..Default::default() });
            page.gap();
        }
        if j.status == JobStatus::Failed {
            page.text(bad(words::why(v, false)));
            if j.kind == JobType::Url && !j.options.torbox_only {
                let on = if j.bytes_done > 0 && j.bytes_total > 0 {
                    format!("goes on from {} if it’s the same file", words::percent(j.bytes_done, j.bytes_total))
                } else {
                    "starts it with that".into()
                };
                page.text(soft(format!(
                    "If the link doesn’t work any more, get a new one from where you found it. Press l to paste it, and godl {on}."
                )));
            }
            page.gap();
        }
        if let Some(line) = super::list::in_telegram(v) {
            page.text(line);
        }
        let mut fact = |name: &str, value: String, more: &'static str| {
            // A magnet link goes on for a page.
            page.text(vec![dim(format!("{name:10}")), cut(&value, 240).into(), soft(more)]);
        };
        let by_torbox = if j.options.torbox() { " · by way of TorBox" } else { "" };
        fact(if j.kind == JobType::WebDav { "Server" } else { "From" }, crate::remote::shown(&j.source), by_torbox);
        if !j.options.torbox_only {
            fact("Saved to", words::saved_to(j), "");
        }
        fact("Added", words::ago(j.created_at, Local::now()), "");

        if !self.msg.is_empty() {
            page.note(if self.msg.starts_with("Appl") { SOFT } else { BAD }, &self.msg);
        } else if let Some(f) = self.files.as_ref().filter(|_| self.changed() > 0) {
            page.note(SOFT, &if f.any() { f.chosen() } else { "Tick at least one file.".into() });
        }
        if !j.options.missing.is_empty() {
            page.heading(format!("{} missing", j.options.missing.len()));
            let most = (page.room() / 2).max(3);
            for m in j.options.missing.iter().take(most) {
                let name = [&m.title, &m.link, &m.id].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or("One of them".into());
                page.row(Row::new(colored(PAUSED, "!"), vec![name.into()], soft(cut(&words::uncapital(&m.why), page.inner() / 2))));
            }
            if j.options.missing.len() > most {
                page.text(dim(format!("and {} more", j.options.missing.len() - most)));
            }
        }
        let about = match (&self.files, self.choosing) {
            (_, Some(Choosing::Asked)) if j.source.starts_with("magnet:") => {
                "Asking other people for the list of files. That can take a minute…"
            }
            (_, Some(Choosing::Asked)) | (None, _) if self.err.is_empty() => "Getting the list of files…",
            _ if !self.err.is_empty() => &self.err,
            _ => &self.note,
        };
        let files =
            self.listed().filter(|f| !matches!(&f.all[..], [only] if paths::base_name(&only.path) == j.name()) && !f.all.is_empty());
        if let Some(f) = files {
            let here = f.all.iter().filter(|f| f.length > 0 && f.done >= f.length).count();
            let some = if here > 0 && here < f.all.len() { format!(" · {here} of them here") } else { String::new() };
            page.heading(words::count(f.all.len(), "file") + &some);
        } else if !about.is_empty() {
            page.gap();
        }
        if !about.is_empty() {
            page.text(soft(about.to_string()));
        }
        if let Some(f) = files {
            f.draw(page, self.tickable());
        }
    }

    /// The files, once it's known which there are.
    fn listed(&self) -> Option<&Files> {
        self.files.as_ref().filter(|_| self.err.is_empty() && self.choosing != Some(Choosing::Asked))
    }

    fn about(&self, page: &mut Page, v: &JobView) {
        let j = &v.job;
        if j.status == JobStatus::Failed {
            let mut lines = vec![bad(words::why(v, true)).into(), fact("so far", words::so_far(v)), fact("from", words::from(j))];
            if v.retry_in > 0 {
                lines.push(soft("It tries again by itself.").into());
            }
            return page.aside("What happened", lines);
        }
        match self.listed().and_then(|f| f.all.get(f.cursor)) {
            Some(f) => {
                let size = if f.length > 0 { format::bytes(f.length) } else { "not known".into() };
                let here = match () {
                    () if f.length > 0 && f.done >= f.length => "all of it".into(),
                    () if f.done > 0 => words::percent(f.done, f.length),
                    () => "not yet".into(),
                };
                page.aside("Chosen file", vec![bold(f.path.clone()).into(), fact("size", size), fact("here", here)]);
            }
            None => page.aside("Chosen", vec![fact("from", words::from(j)), fact("so far", words::so_far(v))]),
        }
    }
}
