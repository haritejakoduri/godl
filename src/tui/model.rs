//! The dashboard's state, and how messages change it.

use std::{collections::HashSet, time::Instant};

use anyhow::{Error, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;

use super::{
    anim::Anim,
    browse::Browse,
    details::Details,
    effects::{Answer, Ask, Effect},
    newjob::NewJob,
    page::{Page, moved},
    serve::Serve,
    settings::SettingsTab,
    sort::{self, JobSort},
};
use crate::{
    connections::Book,
    daemon::protocol::{Cmd, JobView},
    format,
    store::JobStatus,
};

pub enum Msg {
    Key(KeyEvent),
    Paste(String),
    Resize(u16, u16),
    Jobs(Vec<JobView>),
    /// The daemon connection dropped. It comes back by itself, with the
    /// next `Jobs`.
    Lost(String),
    /// Time for the next animation frame.
    Tick,
    JobsDone {
        total: usize,
        failed: Vec<Error>,
    },
    Added(Result<()>),
    /// The player was started. It's never waited for, so naming what it
    /// was given is all that tells success from nothing happening.
    Played {
        target: String,
        done: Result<()>,
    },
    Fetching {
        started: usize,
        output: String,
        err: Option<Error>,
    },
    Answer(u64, Answer),
}

/// A screen shown in place of the dashboard.
pub enum Overlay {
    NewJob(NewJob),
    Browse(Browse),
    Settings(SettingsTab),
    Serve(Serve),
    Details(Details),
}

/// What an overlay wants done after a key press.
pub enum Next {
    Stay,
    Ask(Ask),
    /// Back to the dashboard, with a message and maybe something to run.
    Leave(String, Option<Effect>),
}

impl Next {
    pub fn close() -> Self {
        Self::Leave(String::new(), None)
    }
}

/// What overlays can see of the rest.
pub struct Context<'a> {
    pub jobs: &'a [JobView],
    pub book: &'a Book,
    /// Of the screen.
    pub size: (u16, u16),
}

/// A remove waiting for its y/N.
struct Removal {
    ids: Vec<String>,
    purge: bool,
}

pub struct Model {
    book: Book,
    /// The daemon's last snapshot, oldest job first, and as shown.
    snapshot: Vec<JobView>,
    pub jobs: Vec<JobView>,
    pub sort: JobSort,
    pub reversed: bool,
    pub cursor: usize,
    /// Ticked jobs, by ID. An action applies to these if there are any,
    /// else to the one under the cursor.
    pub selected: HashSet<String>,
    pub anim: Anim,
    pub lost: Option<String>,
    pub status: String,
    removal: Option<Removal>,
    pub overlay: Option<Overlay>,
    /// How many overlays were ever opened: the current one's number, so
    /// a late answer to an earlier one isn't taken for its own.
    pub opened: u64,
    size: (u16, u16),
    pub quit: bool,
}

/// A key's code, or `Null` if it's held with a modifier that makes it
/// something else.
pub fn plain(k: KeyEvent) -> KeyCode {
    if k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) { KeyCode::Null } else { k.code }
}

impl Model {
    pub fn new(book: Book) -> Self {
        Self {
            book,
            snapshot: vec![],
            jobs: vec![],
            sort: JobSort::Newest,
            reversed: false,
            cursor: 0,
            selected: HashSet::new(),
            anim: Anim::new(),
            lost: None,
            status: String::new(),
            removal: None,
            overlay: None,
            opened: 0,
            size: (80, 24),
            quit: false,
        }
    }

    pub fn update(&mut self, msg: Msg) -> Option<Effect> {
        match msg {
            Msg::Key(k) => return self.key(k),
            Msg::Paste(s) => {
                // Typed in, so whatever follows from typing still does.
                // Outside a text field it would be a string of commands.
                for c in s.chars().map(|c| if c.is_control() { ' ' } else { c }) {
                    if self.typing() {
                        self.key(KeyEvent::from(KeyCode::Char(c)));
                    }
                }
            }
            Msg::Resize(w, h) => self.size = (w, h),
            Msg::Jobs(jobs) => {
                self.snapshot = jobs;
                self.lost = None;
                self.arrange();
                self.selected.retain(|id| self.jobs.iter().any(|j| j.job.id == *id));
                let now = Instant::now();
                self.anim.observe(&self.jobs, now);
                return self.anim.kick(now).then_some(Effect::Tick);
            }
            Msg::Lost(e) => self.lost = Some(e),
            Msg::Tick => return self.anim.step(Instant::now()).then_some(Effect::Tick),
            Msg::JobsDone { total, failed } => {
                self.status = match &failed[..] {
                    // One job's row already shows that it worked.
                    [] if total == 1 => String::new(),
                    [] => format!("{total} job(s) updated"),
                    [e] if total == 1 => format!("error: {e:#}"),
                    [e, ..] => format!("{} job(s) updated, {} failed: {e:#}", total - failed.len(), failed.len()),
                }
            }
            Msg::Added(done) => self.status = done.err().map_or_else(String::new, |e| format!("error: {e:#}")),
            Msg::Played { target, done } => {
                self.status = match done {
                    Ok(()) => format!("playing {}", format::truncate(&format::shorten_home(&target), 70)),
                    Err(e) => format!("error: {e:#}"),
                }
            }
            Msg::Fetching { started, output, err } => {
                self.status = match err {
                    None => format!("started {started} download(s) -> {}", format::shorten_home(&output)),
                    Some(e) if started > 0 => format!("started {started} download(s), then: {e:#}"),
                    Some(e) => format!("error: {e:#}"),
                }
            }
            Msg::Answer(id, answer) => {
                let cx = Context { jobs: &self.jobs, book: &self.book, size: self.size };
                let overlay = self.overlay.as_mut().filter(|_| id == self.opened)?;
                let ask = match overlay {
                    Overlay::NewJob(o) => o.answer(answer),
                    Overlay::Browse(o) => o.answer(answer),
                    Overlay::Settings(o) => o.answer(answer),
                    Overlay::Serve(o) => o.answer(answer),
                    Overlay::Details(o) => o.answer(answer, &cx),
                };
                return ask.map(|a| Effect::Ask(id, a));
            }
        }
        None
    }

    /// Whether keys are going into a text field.
    fn typing(&self) -> bool {
        match &self.overlay {
            Some(Overlay::NewJob(o)) => o.typing(),
            Some(Overlay::Browse(o)) => o.typing(),
            Some(Overlay::Settings(o)) => o.typing(),
            Some(Overlay::Serve(o)) => o.typing(),
            Some(Overlay::Details(_)) | None => false,
        }
    }

    /// Sorts the snapshot, keeping the cursor on its job: rows move
    /// under it whenever another one starts.
    fn arrange(&mut self) {
        let on = self.current().map(|j| j.job.id.clone());
        self.jobs = sort::jobs(&self.snapshot, self.sort, self.reversed);
        self.cursor =
            self.jobs.iter().position(|j| Some(&j.job.id) == on.as_ref()).unwrap_or(self.cursor.min(self.jobs.len().saturating_sub(1)));
    }

    pub fn current(&self) -> Option<&JobView> {
        self.jobs.get(self.cursor)
    }

    /// The jobs an action applies to, in the order they're shown.
    pub fn targets(&self) -> Vec<String> {
        if self.selected.is_empty() {
            return self.current().map(|j| j.job.id.clone()).into_iter().collect();
        }
        self.jobs.iter().map(|j| &j.job.id).filter(|id| self.selected.contains(*id)).cloned().collect()
    }

    fn open(&mut self, overlay: Overlay, ask: Option<Ask>) -> Option<Effect> {
        self.overlay = Some(overlay);
        self.opened += 1;
        ask.map(|a| Effect::Ask(self.opened, a))
    }

    fn key(&mut self, k: KeyEvent) -> Option<Effect> {
        if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return None;
        }
        let cx = Context { jobs: &self.jobs, book: &self.book, size: self.size };
        let next = match &mut self.overlay {
            None => return self.dashboard_key(k),
            Some(Overlay::NewJob(o)) => o.key(k, &cx),
            Some(Overlay::Browse(o)) => o.key(k, &cx),
            Some(Overlay::Settings(o)) => o.key(k),
            Some(Overlay::Serve(o)) => o.key(k),
            Some(Overlay::Details(o)) => o.key(k, &cx),
        };
        match next {
            Next::Stay => None,
            Next::Ask(a) => Some(Effect::Ask(self.opened, a)),
            Next::Leave(status, effect) => {
                self.overlay = None;
                self.status = status;
                effect
            }
        }
    }

    fn dashboard_key(&mut self, k: KeyEvent) -> Option<Effect> {
        if let Some(Removal { ids, purge }) = self.removal.take() {
            if !matches!(plain(k), KeyCode::Char('y' | 'Y')) {
                self.status = "remove canceled".into();
                return None;
            }
            self.status.clear();
            self.selected.clear();
            return Some(Effect::Jobs { cmd: Cmd::Remove, ids, purge });
        }
        // Whatever the last action said has been read by now, and would
        // hide why the current job failed.
        self.status.clear();
        let half = usize::from(self.size.1) / 4;
        let cmd = match plain(k) {
            KeyCode::Char('q') => {
                self.quit = true;
                return None;
            }
            KeyCode::Char('n') => return self.open(Overlay::NewJob(NewJob::new()), Some(Ask::Settings)),
            KeyCode::Char('w') => {
                return match Browse::new(&self.book) {
                    Ok(b) => self.open(Overlay::Browse(b), None),
                    Err(e) => {
                        self.status = format!("error: {e:#}");
                        None
                    }
                };
            }
            KeyCode::Char('s') => return self.open(Overlay::Settings(SettingsTab::new()), Some(Ask::Settings)),
            KeyCode::Char('S') => return self.open(Overlay::Serve(Serve::new()), None),
            KeyCode::Char('i') | KeyCode::Enter => {
                let id = self.current()?.job.id.clone();
                return self.open(Overlay::Details(Details::new(id.clone())), Some(Ask::JobFiles(id)));
            }
            KeyCode::Char('t') => {
                self.sort = self.sort.next();
                self.arrange();
                return None;
            }
            KeyCode::Char('T') => {
                self.reversed = !self.reversed;
                self.arrange();
                return None;
            }
            KeyCode::Char(' ') => {
                let id = self.current()?.job.id.clone();
                if !self.selected.remove(&id) {
                    self.selected.insert(id);
                }
                return None;
            }
            KeyCode::Char('o') => {
                let j = Box::new(self.current()?.clone());
                self.status = "starting player...".into();
                return Some(Effect::Play(j));
            }
            KeyCode::Char(c @ ('d' | 'D')) => {
                self.ask_removal(c == 'D');
                return None;
            }
            KeyCode::Char('p') => Cmd::Pause,
            KeyCode::Char('r') => Cmd::Resume,
            KeyCode::Char('x') => Cmd::Cancel,
            KeyCode::Char('R') => Cmd::Retry,
            code => {
                let to = match k.code {
                    KeyCode::Char('u') => Some(self.cursor.saturating_sub(half)),
                    KeyCode::Char('d') => Some((self.cursor + half).min(self.jobs.len().saturating_sub(1))),
                    _ => moved(code, self.cursor, self.jobs.len(), half * 2),
                };
                self.cursor = to.unwrap_or(self.cursor);
                return None;
            }
        };
        let ids = self.targets();
        self.selected.clear();
        (!ids.is_empty()).then_some(Effect::Jobs { cmd, ids, purge: false })
    }

    fn ask_removal(&mut self, purge: bool) {
        let ids = self.targets();
        let what = match &ids[..] {
            [] => return,
            [id] => id.clone(),
            ids => format!("{} jobs", ids.len()),
        };
        self.status = if purge {
            format!("Remove {what} AND DELETE the downloaded file(s)? [y/N]")
        } else {
            format!("Remove {what} from the list (keeps files)? [y/N]")
        };
        self.removal = Some(Removal { ids, purge });
    }

    pub fn draw(&self, frame: &mut Frame) {
        let mut page = Page::new(frame.area());
        let cx = Context { jobs: &self.jobs, book: &self.book, size: self.size };
        match &self.overlay {
            None => self.draw_dashboard(&mut page),
            Some(Overlay::NewJob(o)) => o.draw(&mut page),
            Some(Overlay::Browse(o)) => o.draw(&mut page),
            Some(Overlay::Settings(o)) => o.draw(&mut page),
            Some(Overlay::Serve(o)) => o.draw(&mut page),
            Some(Overlay::Details(o)) => o.draw(&mut page, &cx),
        }
        page.draw(frame);
    }

    pub fn count(&self, s: JobStatus) -> usize {
        self.jobs.iter().filter(|j| j.job.status == s).count()
    }
}
