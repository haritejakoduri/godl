//! One download, opened: how far it has got, where it's from and where it
//! goes, and every file in it. A torrent's files can be chosen here too.

use chrono::Local;
use crossterm::event::{KeyCode, KeyEvent};

use super::{
    effects::{Answer, Ask},
    files::Files,
    model::{Context, Next, plain},
    page::{Head, Key, Page, bad, bold, cut, soft},
    paint::{BAD, SOFT},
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
    ("d  D", "Remove it, or its files too"),
    ("R", "Start it over"),
    ("c", "Choose which files of a torrent to download"),
    ("x", "While choosing, tick a file or not"),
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
    /// downloads, any other's once asked for with "c".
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
            KeyCode::Char('c') if self.choosing.is_none() && self.view(cx).is_some_and(|j| j.job.kind == JobType::Torrent) => {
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
            KeyCode::Char('o' | 'd' | 'D' | 'r' | 'R') => return Next::Act(code),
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
            keys.extend(words::play(&v.job).map(|does| ("o", does)));
            match self.choosing {
                Some(Choosing::Live) if self.changed() == 0 => keys.push(("x", "tick")),
                None if v.job.kind == JobType::Torrent => keys.push(("c", "choose files")),
                _ => {}
            }
            keys.push(("d", "remove"));
        }
        keys.extend([("?", "help"), ("esc", "back")]);
        keys
    }

    pub fn draw(&self, page: &mut Page, cx: &Context) {
        let Some(v) = self.view(cx) else { return };
        let j = &v.job;
        let going = !j.status.finished() && j.status != JobStatus::Canceled;
        let part = format::fraction(j.bytes_done, j.bytes_total);
        let size = words::size(j);
        page.head(Head {
            name: vec![bold(j.name()), soft(if size.is_empty() { size } else { format!("  {size}") })],
            number: (going && j.bytes_total > 0)
                .then(|| (words::percent(j.bytes_done, j.bytes_total).trim_end_matches('%').into(), "%".into())),
            line: words::progress(v, Local::now()),
            level: Some(cx.anim.part(&j.id).unwrap_or(part)),
        });
        page.keys(&self.keys(cx));

        let mut fact = |name: &str, value: String, more: &'static str| {
            // A magnet link goes on for a page.
            page.text(vec![soft(format!("{name:10}")), cut(&value, 240).into(), soft(more)]);
        };
        let by_torbox = if j.options.torbox() { " · by way of TorBox" } else { "" };
        fact(if j.kind == JobType::WebDav { "Server" } else { "From" }, j.source.clone(), by_torbox);
        if !j.options.torbox_only {
            fact("Saved to", words::saved_to(j), "");
        }
        fact("Added", words::ago(j.created_at, Local::now()), "");
        if j.status == JobStatus::Failed {
            page.gap();
            page.text(bad(words::why(v, false)));
        }

        if !self.msg.is_empty() {
            page.note(if self.msg.starts_with("Appl") { SOFT } else { BAD }, &self.msg);
        } else if let Some(f) = self.files.as_ref().filter(|_| self.changed() > 0) {
            page.note(SOFT, &if f.any() { f.chosen() } else { "Tick at least one file.".into() });
        }
        let about = match (&self.files, self.choosing) {
            (_, Some(Choosing::Asked)) if j.source.starts_with("magnet:") => {
                "Asking other people for the list of files. That can take a minute…"
            }
            (_, Some(Choosing::Asked)) | (None, _) if self.err.is_empty() => "Getting the list of files…",
            _ if !self.err.is_empty() => &self.err,
            _ => &self.note,
        };
        let files = self.files.as_ref().filter(|_| self.err.is_empty() && self.choosing != Some(Choosing::Asked));
        // One file with the download's own name says nothing new.
        let files = files.filter(|f| !matches!(&f.all[..], [only] if paths::base_name(&only.path) == j.name()) && !f.all.is_empty());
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
}
