//! The dashboard's state, and how messages change it.

use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

use anyhow::{Error, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Frame, text::Line};

use super::{
    add::Add,
    anim::Anim,
    browse::Browse,
    details::Details,
    effects::{Answer, Ask, Effect},
    folders::{self, Chooser, Chosen, Use},
    input::Search,
    kept::{Downloads, Kept},
    page::{Key, Page, SECTIONS, Sea, Sheet, moved},
    paint::{BAD, SOFT, Terminal},
    settings::SettingsTab,
    share::Sharing,
    sort::{self, EntrySort, JobSort},
    words::{self, count},
};
use crate::{
    bin_it,
    connections::Book,
    daemon::protocol::{Cmd, JobView},
    folders::Whole,
    format, jobreq, refusal,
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
    /// The files of these would be gone for good, and why.
    NoBin {
        ids: Vec<String>,
        why: String,
    },
    JobsDone {
        cmd: Cmd,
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

/// In the order of [`SECTIONS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Section {
    Downloads,
    Servers,
    Share,
    Settings,
}

const ALL: [Section; SECTIONS.len()] = [Section::Downloads, Section::Servers, Section::Share, Section::Settings];

/// A screen shown in place of the downloads.
pub enum Over {
    Add(Add),
    Details(Details),
    Settings(SettingsTab),
}

/// What a screen wants done after a key press.
pub enum Next {
    Stay,
    Ask(Ask),
    /// Something to run, and to say meanwhile.
    Run(String, Effect),
    /// Back to the downloads, with something to run.
    Leave(String, Option<Effect>),
    /// What this key does to a download in the list, for the opened one.
    Act(KeyCode),
    /// Go through folders, beginning at this one.
    Choose(Use, String),
    /// Take this server out of the book, once that's been confirmed.
    Forget(String),
}

impl Next {
    pub fn close() -> Self {
        Self::Leave(String::new(), None)
    }
}

/// What screens can see of the rest.
pub struct Context<'a> {
    pub jobs: &'a [JobView],
    pub book: &'a Book,
    pub anim: &'a Anim,
    /// Of the screen.
    pub size: (u16, u16),
}

/// Waits for a yes. Any other key is a no.
enum Question {
    Remove {
        ids: Vec<String>,
        what: String,
        purge: bool,
        /// None of it is here, only in the TorBox account.
        torbox: bool,
    },
    /// There's no bin for these.
    ForGood {
        ids: Vec<String>,
        why: String,
    },
    /// One that's here already.
    Again {
        ids: Vec<String>,
        what: String,
    },
    Forget(String),
    /// Which ends the sharing of this.
    Quit(String),
    /// What would be shared, and which folder that is if one is open already.
    Whole(String, Option<String>),
}

impl Question {
    fn sheet(&self) -> Sheet {
        let to_bin = if bin_it::has_one() {
            format!("Deleted files go to the {}.", bin_it::NAME)
        } else {
            "Deleted files can’t be brought back.".into()
        };
        let cancel = ("esc", "Cancel");
        let (title, line, keys) = match self {
            Self::Remove { ids, what, torbox: true, .. } => (
                format!("Remove {what}?"),
                format!("Taking {} off the list leaves {0} in your TorBox account.", if ids.len() == 1 { "it" } else { "them" }),
                vec![("y", "Remove from the list"), cancel],
            ),
            Self::Remove { ids, what, purge: false, .. } => (
                format!("Remove {what}?"),
                format!("Taking {} off the list leaves the files where they are. {to_bin}", if ids.len() == 1 { "it" } else { "them" }),
                vec![("y", "Remove from the list"), ("D", "Remove and delete the files"), cancel],
            ),
            Self::Remove { ids, what, .. } => (
                format!("Remove {what} and delete {} files?", if ids.len() == 1 { "its" } else { "their" }),
                to_bin,
                vec![("y", "Remove and delete the files"), cancel],
            ),
            Self::ForGood { why, .. } => ("Delete for good?".into(), why.clone(), vec![("y", "Delete for good"), cancel]),
            Self::Again { what, .. } => {
                (format!("Download {what} again?"), "The finished file is replaced.".into(), vec![("y", "Download again"), cancel])
            }
            Self::Forget(name) => (
                format!("Remove the server “{name}”?"),
                "Its address and password are forgotten. Nothing on it is touched.".into(),
                vec![("y", "Remove"), cancel],
            ),
            Self::Whole(what, _) => (
                "Share all of it?".into(),
                format!("{}. Whoever opens it sees every file in there.", capital(what)),
                vec![("y", "Share it"), cancel],
            ),
            Self::Quit(name) => (
                format!("Stop sharing “{name}”?"),
                "It’s only shared while this is open. Downloads go on without it.".into(),
                vec![("y", "Stop sharing and quit"), cancel],
            ),
        };
        Sheet { title, lines: vec![Line::default(), line.into()], keys }
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

pub struct Model {
    book: Book,
    /// The daemon's last snapshot, oldest job first, and as shown.
    pub snapshot: Vec<JobView>,
    pub jobs: Vec<JobView>,
    pub order: Downloads,
    pub search: Search,
    pub cursor: usize,
    /// Ticked jobs, by ID. An action applies to these if there are any,
    /// else to the one under the cursor.
    pub selected: HashSet<String>,
    pub anim: Anim,
    pub terminal: Terminal,
    lost: Option<String>,
    /// About the last thing done, and whether it went wrong.
    note: (String, bool),
    question: Option<Question>,
    /// The orders there are, shown while they're gone through.
    sorting: bool,
    help: bool,
    pub section: Section,
    pub servers: Browse,
    pub sharing: Sharing,
    pub over: Option<Over>,
    /// On top of any of these.
    choosing: Option<(Use, Chooser)>,
    /// How many of those were ever opened: the current one's number, so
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
            snapshot: vec![],
            jobs: vec![],
            order: Kept::read(&book).downloads,
            search: Search::default(),
            cursor: 0,
            selected: HashSet::new(),
            anim: Anim::new(),
            terminal: Terminal::detect(),
            lost: None,
            note: Default::default(),
            question: None,
            sorting: false,
            help: false,
            section: Section::Downloads,
            servers: Browse::default(),
            sharing: Sharing::new(),
            over: None,
            choosing: None,
            opened: 0,
            size: (80, 24),
            quit: false,
            book,
        }
    }

    /// The folder that's open to others.
    #[cfg(test)]
    pub fn sharing_at(&self) -> String {
        self.sharing.at()
    }

    pub fn say(&mut self, s: impl Into<String>) {
        self.note = (s.into(), false);
    }

    fn fail(&mut self, e: &Error) {
        self.note = (format!("{e:#}"), true);
    }

    pub fn update(&mut self, msg: Msg) -> Option<Effect> {
        match msg {
            Msg::Key(k) => return self.key(k),
            Msg::Paste(s) => return self.paste(&s),
            Msg::Resize(w, h) => self.size = (w, h),
            Msg::Jobs(jobs) => {
                self.snapshot = jobs;
                self.lost = None;
                self.arrange();
                let there: HashSet<&str> = self.snapshot.iter().map(|j| &j.job.id[..]).collect();
                self.selected.retain(|id| there.contains(&id[..]));
                if let Some(Over::Details(d)) = &self.over
                    && !there.contains(&d.job[..])
                {
                    self.over = None;
                }
                let now = Instant::now();
                self.anim.observe(&self.snapshot, now);
                return self.anim.kick(now).then_some(Effect::Tick);
            }
            Msg::Lost(e) => self.lost = Some(e),
            Msg::Tick => return self.anim.step(Instant::now()).then_some(Effect::Tick),
            Msg::NoBin { ids, why } => self.question = Some(Question::ForGood { ids, why }),
            Msg::JobsDone { cmd, total, failed } => {
                let done = match cmd {
                    Cmd::Remove => "removed",
                    Cmd::Pause => "paused",
                    Cmd::Resume => "resumed",
                    Cmd::Cancel => "canceled",
                    _ => "started again",
                };
                match &failed[..] {
                    [] if cmd == Cmd::Remove && total == 1 => self.say("Removed"),
                    // Its row already shows that it worked.
                    [] if total == 1 => self.say(""),
                    [] => self.say(format!("{} {done}", count(total, "download"))),
                    [e] if total == 1 => self.fail(e),
                    [e, ..] => self.note = (format!("{} of {total} couldn’t be {done}: {e:#}", failed.len()), true),
                }
            }
            Msg::Added(Ok(())) => self.say("Download started"),
            Msg::Added(Err(e)) | Msg::Played { done: Err(e), .. } => self.fail(&e),
            Msg::Played { target, .. } => self.say(format!("Playing {}", format::truncate(&format::shorten_home(&target), 70))),
            Msg::Fetching { started, output, err } => match err {
                None => self.say(format!("{} started, into {}", count(started, "download"), format::shorten_home(&output))),
                Some(e) if started > 0 => self.note = (format!("{} started, and then: {e:#}", count(started, "download")), true),
                Some(e) => self.fail(&e),
            },
            Msg::Answer(id, answer) => {
                let cx = Context { jobs: &self.snapshot, book: &self.book, anim: &self.anim, size: self.size };
                let ask = match (answer, self.over.as_mut().filter(|_| id == self.opened)) {
                    // These two know their own answers, and stay.
                    (Answer::Listed { server, dir, entries }, _) => {
                        self.servers.listed(&server, dir, entries);
                        None
                    }
                    (Answer::Serving(share), _) => {
                        if let Some(e) = share.as_ref().err().and_then(|e| e.downcast_ref::<Whole>()) {
                            self.question = Some(Question::Whole(e.to_string(), None));
                        }
                        self.sharing.started(share);
                        None
                    }
                    (Answer::Downloads(dir), _) => {
                        if let Ok(dir) = dir {
                            self.sharing.fill(&dir);
                        }
                        None
                    }
                    (Answer::Folder { asked, found }, _) => self.choosing.as_mut().and_then(|(_, c)| c.answer(&asked, found)),
                    (a, Some(Over::Add(o))) => o.answer(a),
                    (a, Some(Over::Details(o))) => o.answer(a, &cx),
                    (a, Some(Over::Settings(o))) => o.answer(a),
                    (_, None) => None,
                };
                return ask.map(|a| Effect::Ask(id, a));
            }
        }
        None
    }

    /// Whether keys are going into a text field.
    fn typing(&self) -> bool {
        if let Some((_, c)) = &self.choosing {
            return c.typing();
        }
        match (&self.over, self.section) {
            (Some(Over::Add(o)), _) => o.typing(),
            (Some(Over::Settings(o)), _) => o.typing(),
            (Some(Over::Details(_)), _) => false,
            (None, Section::Servers) => self.servers.typing(),
            (None, Section::Share) => self.sharing.typing(),
            (None, _) => self.search.typing(),
        }
    }

    /// Typed in, so whatever follows from typing still does. Outside a text
    /// field it would be a string of commands, but a link is to be
    /// downloaded.
    fn paste(&mut self, s: &str) -> Option<Effect> {
        let is_link = |s: &str| jobreq::is_direct(s) || s.starts_with("magnet:");
        let links: Vec<&str> = s.split_whitespace().filter(|s| is_link(s)).collect();
        let s = if links.len() > 1 { links[0] } else { s.trim() };
        let effect = if !self.typing() && is_link(s) && self.over.is_none() && self.choosing.is_none() && self.question.is_none() {
            self.help = false;
            self.open(Over::Add(Add::new(s)), Some(Ask::Settings))
        } else {
            let typed = s.chars().map(|c| if c.is_control() { ' ' } else { c });
            typed.fold(None, |last, c| if self.typing() { self.key(KeyEvent::from(KeyCode::Char(c))) } else { last })
        };
        if links.len() > 1 {
            self.say(format!("Those were {} links, and this is the first. Add them one at a time.", links.len()));
        }
        effect
    }

    /// Sorts the snapshot, keeping the cursor on its job: rows move
    /// under it whenever another one starts.
    pub fn arrange(&mut self) {
        let on = self.current().map(|j| j.job.id.clone());
        self.jobs = sort::placed(&self.snapshot, self.order.sort, self.order.reversed);
        self.jobs.retain(|v| self.order.show.has(v));
        if !self.search.query.is_empty() {
            self.jobs.retain(|v| self.search.finds(&format!("{} {} {}", v.job.name(), v.job.source, v.job.output)));
        }
        self.cursor =
            self.jobs.iter().position(|j| Some(&j.job.id) == on.as_ref()).unwrap_or(self.cursor.min(self.jobs.len().saturating_sub(1)));
    }

    pub fn current(&self) -> Option<&JobView> {
        self.jobs.get(self.cursor)
    }

    /// The jobs an action applies to, in the order they're shown.
    pub fn targets(&self) -> Vec<String> {
        if let Some(Over::Details(d)) = &self.over {
            return vec![d.job.clone()];
        }
        if self.selected.is_empty() {
            return self.current().map(|j| j.job.id.clone()).into_iter().collect();
        }
        self.jobs.iter().map(|j| &j.job.id).filter(|id| self.selected.contains(*id)).cloned().collect()
    }

    fn views(&self, ids: &[String]) -> Vec<&JobView> {
        let all: HashMap<&str, &JobView> = self.snapshot.iter().map(|j| (&j.job.id[..], j)).collect();
        ids.iter().filter_map(|id| all.get(&id[..]).copied()).collect()
    }

    /// What's most likely wanted next, what that's called, and of which.
    pub fn step(&self) -> Option<(Cmd, &'static str, Vec<String>)> {
        let ids = self.targets();
        let views = self.views(&ids);
        let (cmd, does) = views.iter().find_map(|v| words::step(v))?;
        let same = views.iter().filter(|v| words::step(v).is_some_and(|s| s.0 == cmd));
        Some((cmd, does, same.map(|v| v.job.id.clone()).collect()))
    }

    /// Pausing or resuming all of them, if there's anything to.
    pub fn all(&self) -> Option<(Cmd, &'static str)> {
        let any = |s| self.snapshot.iter().any(|j| j.job.status == s);
        if any(JobStatus::Active) || any(JobStatus::Queued) {
            Some((Cmd::PauseAll, "pause all"))
        } else {
            any(JobStatus::Paused).then_some((Cmd::ResumeAll, "resume all"))
        }
    }

    pub fn open(&mut self, over: Over, ask: Option<Ask>) -> Option<Effect> {
        self.over = Some(over);
        self.opened += 1;
        ask.map(|a| Effect::Ask(self.opened, a))
    }

    pub fn show(&mut self, section: Section) -> Option<Effect> {
        self.section = section;
        self.over = None;
        match section {
            // What the daemon has may have changed since.
            Section::Settings => return self.open(Over::Settings(SettingsTab::new()), Some(Ask::Settings)),
            Section::Servers => {
                if let Err(e) = self.servers.enter(&self.book) {
                    self.fail(&e);
                }
            }
            Section::Share => return Some(Effect::Ask(self.opened, Ask::Downloads)),
            Section::Downloads => {}
        }
        None
    }

    fn key(&mut self, k: KeyEvent) -> Option<Effect> {
        if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return None;
        }
        if std::mem::take(&mut self.help) {
            return None;
        }
        if let Some(q) = self.question.take() {
            return self.decide(q, plain(k));
        }
        // Whatever the last action said has been read by now.
        self.note = Default::default();
        self.sorting = false;
        let typing = self.typing();
        // Of a section, and not of something to finish or leave first.
        let section = !typing
            && self.choosing.is_none()
            && !matches!(self.over, Some(Over::Add(_) | Over::Details(_)))
            && !self.servers.adding(self.section);
        match plain(k) {
            KeyCode::Char('?') if !typing => {
                self.help = true;
                return None;
            }
            KeyCode::Char('q') if section => {
                match self.sharing.what() {
                    Some(name) => self.question = Some(Question::Quit(name)),
                    None => self.quit = true,
                }
                return None;
            }
            KeyCode::Char(c @ '1'..='4') if section => return self.show(ALL[c as usize - '1' as usize]),
            code @ (KeyCode::Tab | KeyCode::BackTab) if section => {
                let by = if code == KeyCode::Tab { 1 } else { ALL.len() - 1 };
                return self.show(ALL[(self.section as usize + by) % ALL.len()]);
            }
            _ => {}
        }
        if let Some((what, c)) = &mut self.choosing {
            let what = *what;
            return match c.key(k, usize::from(self.size.1) / 2) {
                Chosen::Not => None,
                Chosen::Ask(a) => Some(Effect::Ask(self.opened, a)),
                Chosen::Close => {
                    self.choosing = None;
                    None
                }
                Chosen::Folder(dir) => {
                    self.choosing = None;
                    self.chosen(what, dir, false)
                }
            };
        }
        let cx = Context { jobs: &self.snapshot, book: &self.book, anim: &self.anim, size: self.size };
        let next = match (&mut self.over, self.section) {
            (Some(Over::Add(o)), _) => o.key(k, &cx),
            (Some(Over::Details(o)), _) => o.key(k, &cx),
            (Some(Over::Settings(o)), _) => o.key(k),
            (None, Section::Servers) => {
                let was = self.servers.sorted();
                let next = self.servers.key(k, &cx);
                let now = self.servers.sorted();
                self.sorting = was.is_some() && now.is_some() && was != now;
                next
            }
            (None, Section::Share) => self.sharing.key(k),
            (None, _) => return self.list_key(k),
        };
        match next {
            Next::Stay => None,
            Next::Ask(a) => Some(Effect::Ask(self.opened, a)),
            Next::Run(say, effect) => {
                self.say(say);
                Some(effect)
            }
            Next::Leave(say, effect) => {
                (self.over, self.section) = (None, Section::Downloads);
                self.say(say);
                effect
            }
            Next::Act(code) => self.act(code),
            Next::Choose(what, path) => {
                let (c, ask) = Chooser::new(what, &path);
                self.choosing = Some((what, c));
                Some(Effect::Ask(self.opened, ask))
            }
            Next::Forget(name) => {
                self.question = Some(Question::Forget(name));
                None
            }
        }
    }

    /// Hands a folder to what it was chosen for.
    fn chosen(&mut self, what: Use, dir: String, whole: bool) -> Option<Effect> {
        match (what, &mut self.over) {
            (Use::Settings, Some(Over::Settings(o))) => return o.chosen(dir).map(|a| Effect::Ask(self.opened, a)),
            (Use::Save, Some(Over::Add(o))) => o.save_in(&dir),
            (Use::Share, _) => {
                if let Err(e) = self.sharing.chosen(&dir, whole) {
                    match e.downcast_ref::<Whole>() {
                        Some(what) => self.question = Some(Question::Whole(what.to_string(), Some(dir))),
                        None => self.sharing.failed(&e),
                    }
                }
            }
            _ => {}
        }
        None
    }

    /// Carries out what was asked about, if that was a yes.
    fn decide(&mut self, q: Question, code: KeyCode) -> Option<Effect> {
        match (q, code) {
            (Question::Remove { ids, what, purge: false, torbox: false }, KeyCode::Char('D')) => {
                self.question = Some(Question::Remove { ids, what, purge: true, torbox: false });
                None
            }
            (q, KeyCode::Char('y' | 'Y')) => match q {
                Question::Remove { ids, purge, .. } => {
                    self.selected.clear();
                    Some(Effect::Jobs { cmd: Cmd::Remove, ids, purge })
                }
                Question::ForGood { ids, .. } => Some(Effect::ForGood(ids)),
                Question::Again { ids, .. } => {
                    self.selected.clear();
                    Some(Effect::Jobs { cmd: Cmd::Retry, ids, purge: false })
                }
                Question::Forget(name) => {
                    match self.book.remove(&name).and_then(|()| self.servers.enter(&self.book)) {
                        Ok(()) => self.say("Removed"),
                        Err(e) => self.fail(&e),
                    }
                    None
                }
                Question::Quit(_) => {
                    self.quit = true;
                    None
                }
                Question::Whole(_, Some(dir)) => self.chosen(Use::Share, dir, true),
                Question::Whole(_, None) => self.sharing.start(true).map(|a| Effect::Ask(self.opened, a)),
            },
            _ => None,
        }
    }

    /// The keys that only move about the list, or lead away from it.
    fn list_key(&mut self, k: KeyEvent) -> Option<Effect> {
        let was = self.search.query.clone();
        if self.search.key(k) {
            self.arrange();
            if self.search.query != was {
                self.cursor = 0;
            }
            return None;
        }
        let half = usize::from(self.size.1) / 4;
        match plain(k) {
            KeyCode::Char('n' | 'a') => return self.open(Over::Add(Add::new("")), Some(Ask::Settings)),
            KeyCode::Char('w') => return self.show(Section::Servers),
            KeyCode::Char('S') => return self.show(Section::Share),
            KeyCode::Char('s') => return self.show(Section::Settings),
            KeyCode::Char('i') | KeyCode::Enter => {
                let id = self.current()?.job.id.clone();
                return self.open(Over::Details(Details::new(id.clone())), Some(Ask::Open(id)));
            }
            KeyCode::Char('/') => self.search.begin(),
            KeyCode::Char(c @ ('t' | 'T' | 'F')) => {
                match c {
                    't' => self.order.sort = self.order.sort.next(),
                    'T' => self.order.reversed = !self.order.reversed,
                    _ => self.order.show = self.order.show.next(),
                }
                self.sorting = c != 'F';
                let order = self.order;
                Kept::change(&self.book, |k| k.downloads = order);
                self.arrange();
                self.cursor = 0;
            }
            KeyCode::Char('v') => {
                let id = self.current()?.job.id.clone();
                if !self.selected.remove(&id) {
                    self.selected.insert(id);
                }
                self.cursor = (self.cursor + 1).min(self.jobs.len() - 1);
            }
            KeyCode::Char('V') if self.jobs.iter().all(|j| self.selected.contains(&j.job.id)) => self.selected.clear(),
            KeyCode::Char('V') => self.selected = self.jobs.iter().map(|j| j.job.id.clone()).collect(),
            KeyCode::Esc => self.selected.clear(),
            KeyCode::Char('p') => {
                let (cmd, _) = self.all()?;
                return Some(Effect::Jobs { cmd, ids: vec![String::new()], purge: false });
            }
            KeyCode::Char('A') if self.refused() > 0 => {
                return Some(Effect::Jobs { cmd: Cmd::RetryRefused, ids: vec![String::new()], purge: false });
            }
            code => {
                let to = match k.code {
                    KeyCode::Char('u') if code == KeyCode::Null => Some(self.cursor.saturating_sub(half)),
                    KeyCode::Char('d') if code == KeyCode::Null => Some((self.cursor + half).min(self.jobs.len().saturating_sub(1))),
                    _ => moved(code, self.cursor, self.jobs.len(), half * 2),
                };
                match to {
                    Some(to) => self.cursor = to,
                    None => return self.act(code),
                }
            }
        }
        None
    }

    /// How many were refused by their site.
    pub fn refused(&self) -> usize {
        self.snapshot.iter().filter(|v| refusal::of_job(&v.job).is_some()).count()
    }

    /// The keys that do something to downloads.
    fn act(&mut self, code: KeyCode) -> Option<Effect> {
        let ids = self.targets();
        let views = self.views(&ids);
        let what = match &views[..] {
            [] => return None,
            [one] => format!("“{}”", one.job.name()),
            many => count(many.len(), "download"),
        };
        let here = views.iter().any(|v| v.job.status == JobStatus::Completed && !v.job.options.torbox_only);
        let torbox = views.iter().all(|v| v.job.options.torbox_only);
        let cmd = match code {
            KeyCode::Char(' ') => {
                let (cmd, _, ids) = self.step()?;
                self.selected.clear();
                return Some(Effect::Jobs { cmd, ids, purge: false });
            }
            KeyCode::Char('o') => {
                let play = Effect::Play(Box::new(views[0].clone()));
                self.say("Starting the player…");
                return Some(play);
            }
            KeyCode::Char(c @ ('d' | 'D')) => {
                self.question = Some(Question::Remove { ids, what, purge: c == 'D' && !torbox, torbox });
                return None;
            }
            KeyCode::Char('R') if here => {
                self.question = Some(Question::Again { ids, what });
                return None;
            }
            KeyCode::Char('r') => Cmd::Resume,
            KeyCode::Char('x') => Cmd::Cancel,
            KeyCode::Char('R') => Cmd::Retry,
            _ => return None,
        };
        self.selected.clear();
        Some(Effect::Jobs { cmd, ids, purge: false })
    }

    pub fn draw(&self, frame: &mut Frame) {
        let cx = Context { jobs: &self.snapshot, book: &self.book, anim: &self.anim, size: self.size };
        let speed = self.anim.speed();
        let sea = Sea {
            terminal: self.terminal,
            wave: self.anim.wave(),
            section: self.section as usize,
            sharing: self.sharing.what().is_some(),
            speed: if speed > 0.0 { format::speed(speed) } else { String::new() },
        };
        let mut page = Page::new(frame.area(), sea);
        if let Some(e) = &self.lost {
            page.note(BAD, &format!("Lost the connection to godl. Trying again… ({e})"));
        }
        let (note, wrong) = &self.note;
        if !note.is_empty() {
            page.note(if *wrong { BAD } else { SOFT }, note);
        }
        let help: &[Key] = match (&self.over, self.section) {
            _ if let Some((_, c)) = &self.choosing => {
                c.draw(&mut page);
                folders::KEYS
            }
            (Some(Over::Add(o)), _) => {
                o.draw(&mut page);
                super::add::KEYS
            }
            (Some(Over::Details(o)), _) => {
                o.draw(&mut page, &cx);
                super::details::KEYS
            }
            (Some(Over::Settings(o)), _) => {
                o.draw(&mut page);
                super::settings::KEYS
            }
            (None, Section::Servers) => {
                self.servers.draw(&mut page);
                self.servers.help()
            }
            (None, Section::Share) => {
                self.sharing.draw(&mut page);
                super::share::KEYS
            }
            (None, _) => {
                self.draw_list(&mut page);
                super::list::KEYS
            }
        };
        if let Some(q) = &self.question {
            page.sheet(q.sheet());
        } else if self.help {
            page.sheet(Sheet { title: "Keys".into(), lines: vec![], keys: help.to_vec() });
        } else if self.sorting {
            page.sheet(self.orders());
        }
        page.draw(frame.buffer_mut());
    }

    fn orders(&self) -> Sheet {
        let line = |on: bool, name: &str| Line::from(format!("{} {name}", if on { "▶" } else { " " }));
        let (lines, reversed): (Vec<_>, _) = match self.servers.sorted().filter(|_| self.section == Section::Servers) {
            Some((sort, reversed)) => (EntrySort::ALL.iter().map(|(by, name)| line(*by == sort, name)).collect(), reversed),
            None => (JobSort::ALL.iter().map(|(by, name)| line(*by == self.order.sort, name)).collect(), self.order.reversed),
        };
        let way = if reversed { "The usual way round" } else { "The other way round" };
        Sheet { title: "Sort by".into(), lines, keys: vec![("t", "The next one"), ("T", way)] }
    }
}
