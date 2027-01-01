//! The dashboard's state, and how messages change it.

use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

use anyhow::{Error, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{style::Style, text::Line};
use serde_json::Value;

use super::{
    add::Add,
    anim::Anim,
    cast::Cast,
    details::Details,
    devices::Devices,
    effects::{Answer, Ask, Effect, Web},
    find::Find,
    folders::{self, Chooser, Chosen, Use},
    following::Following,
    input::Search,
    kept::{Downloads, Kept},
    list::MORE_KEYS,
    page::{Frame, Key, Page, SECTIONS, Sheet, moved},
    paint::{BAD, PAUSED, SOFT, Terminal, WATER},
    pop::{Item, Pop},
    settings::SettingsTab,
    sort::{self, EntrySort, JobSort},
    sound::{self, Song, Sound},
    tv::Tv,
    value::Get,
    watch::Watch,
    words::{self, count},
};
use crate::{
    bin_it,
    connections::Book,
    daemon::{
        inside::Also,
        protocol::{Cmd, JobView, Response},
        whendone::What,
    },
    folders::Whole,
    format, jobreq, refusal,
    store::{JobStatus, JobType, SendState},
    summary::Summary,
};

pub enum Msg {
    Key(KeyEvent),
    Paste(String),
    Resize(u16, u16),
    Jobs(Vec<JobView>),
    /// What else there's to see by now.
    Also(Box<Also>),
    /// The daemon connection dropped. It comes back by itself, with the
    /// next `Jobs`.
    Lost(String),
    /// Time for the next animation frame.
    Tick,
    /// The files of these would be gone for good, and why.
    NoBin {
        ids: Vec<String>,
        torbox: bool,
        why: String,
    },
    JobsDone {
        cmd: Cmd,
        total: usize,
        failed: Vec<Error>,
    },
    /// So many were started, unless one couldn't be.
    Added(usize, Result<()>),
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
    /// What the daemon says to a [`Web`], and what's to follow.
    Web(super::effects::Then, Result<Value>),
    Called(super::effects::Told, Box<Result<Response>>),
    Then(super::effects::After),
    Sound(sound::Now),
    /// Something to tell, and whether it went wrong.
    Say(String, bool),
}

/// In the order of [`SECTIONS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Section {
    Downloads,
    Watch,
    Following,
    Tv,
    Devices,
    Settings,
}

const ALL: [Section; SECTIONS.len()] =
    [Section::Downloads, Section::Watch, Section::Following, Section::Tv, Section::Devices, Section::Settings];

/// A section of its own, next to the downloads.
pub trait Screen {
    /// It's been opened.
    fn enter(&mut self, cx: &Context) -> Option<Effect>;
    /// Whether keys are going into a text field.
    fn typing(&self) -> bool {
        false
    }
    /// Whether something is to be finished or left before anything else.
    fn busy(&self) -> bool {
        false
    }
    fn key(&mut self, k: KeyEvent, cx: &Context) -> Next;
    fn draw(&self, page: &mut Page, cx: &Context);
    fn help(&self) -> &'static [Key];
    /// What can be done with the current one: what it's called, and the
    /// keys that do it.
    fn menu(&self, _: &Context) -> Option<(String, Vec<Item>)> {
        None
    }
    /// Something is there by now that wasn't before.
    fn changed(&mut self, _: &Also) -> Option<Effect> {
        None
    }
}

/// A screen shown in place of a section, or on top of it.
pub enum Over {
    Add(Add),
    Details(Details),
    Settings(SettingsTab),
    /// Something for a TV, or what's on one.
    Cast(Cast),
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
    Pop(Pop),
    Say(String),
    /// Open this download.
    Open(String),
    Show(Section),
}

impl Next {
    pub fn close() -> Self {
        Self::Leave(String::new(), None)
    }

    /// Runs it without a word.
    pub fn run(effect: impl Into<Effect>) -> Self {
        Self::Run(String::new(), effect.into())
    }

    pub fn maybe(effect: Option<Effect>) -> Self {
        effect.map_or(Self::Stay, Self::run)
    }
}

/// What screens can see of the rest.
pub struct Context<'a> {
    pub jobs: &'a [JobView],
    pub book: &'a Book,
    pub anim: &'a Anim,
    pub also: &'a Also,
    pub sound: &'a Sound,
    /// Of the screen.
    pub size: (u16, u16),
}

impl Context<'_> {
    /// How far to go with a page key.
    pub fn page(&self) -> usize {
        usize::from(self.size.1) / 2
    }
}

pub fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

pub struct Model {
    pub book: Book,
    /// The daemon's last snapshot, oldest job first, and as shown.
    pub snapshot: Vec<JobView>,
    pub jobs: Vec<JobView>,
    pub also: Also,
    pub order: Downloads,
    pub search: Search,
    pub cursor: usize,
    /// Ticked jobs, by ID. An action applies to these if there are any,
    /// else to the one under the cursor.
    pub selected: HashSet<String>,
    /// The queue is being put in another order, so its places are shown.
    pub ordering: bool,
    pub anim: Anim,
    pub terminal: Terminal,
    lost: Option<String>,
    /// About the last thing done, and whether it went wrong.
    note: (String, bool),
    pub pop: Option<Pop>,
    /// The orders there are, shown while they're gone through.
    sorting: bool,
    help: bool,
    pub section: Section,
    pub watch: Watch,
    pub following: Following,
    pub tv: Tv,
    pub devices: Devices,
    pub over: Option<Over>,
    pub find: Option<Find>,
    pub sound: Sound,
    /// On top of any of these.
    choosing: Option<(Use, Chooser)>,
    /// How many of those were ever opened: the current one's number, so
    /// a late answer to an earlier one isn't taken for its own.
    pub opened: u64,
    pub size: (u16, u16),
    pub quit: bool,
}

/// A key's code, or `Null` if it's held with a modifier that makes it
/// something else.
pub fn plain(k: KeyEvent) -> KeyCode {
    if k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) { KeyCode::Null } else { k.code }
}

/// The context, borrowing only what's not a screen of its own.
macro_rules! cx {
    ($m:expr) => {
        Context { jobs: &$m.snapshot, book: &$m.book, anim: &$m.anim, also: &$m.also, sound: &$m.sound, size: $m.size }
    };
}

impl Model {
    pub fn new(book: Book) -> Self {
        Self {
            snapshot: vec![],
            jobs: vec![],
            also: Also::default(),
            order: Kept::read(&book).downloads,
            search: Search::default(),
            cursor: 0,
            selected: HashSet::new(),
            ordering: false,
            anim: Anim::new(),
            terminal: Terminal::detect(),
            lost: None,
            note: Default::default(),
            pop: None,
            sorting: false,
            help: false,
            section: Section::Downloads,
            watch: Watch::default(),
            following: Following::default(),
            tv: Tv::default(),
            devices: Devices::new(),
            over: None,
            find: None,
            sound: Sound::default(),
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
        self.devices.sharing.at()
    }

    pub fn say(&mut self, s: impl Into<String>) {
        self.note = (s.into(), false);
    }

    pub fn fail(&mut self, e: &Error) {
        self.note = (format!("{e:#}"), true);
    }

    /// Nothing but the error, if there is one.
    pub fn done(&mut self, r: Result<Value>, said: &str) -> Option<Effect> {
        match r {
            Ok(_) => self.say(said),
            Err(e) => self.fail(&e),
        }
        None
    }

    /// What became of downloads the page's way of starting them began.
    pub fn started(&mut self, r: Result<Value>) {
        match &r {
            Ok(v) => match v["failed"][0]["error"].as_str() {
                Some(e) => self.note = (capital(e), true),
                None => self.say(format!("{} started", count(v["started"].as_array().map_or(0, Vec::len), "download"))),
            },
            Err(e) => self.fail(e),
        }
    }

    fn shown(&self) -> Option<&dyn Screen> {
        Some(match self.section {
            Section::Watch => &self.watch,
            Section::Following => &self.following,
            Section::Tv => &self.tv,
            Section::Devices => &self.devices,
            Section::Downloads | Section::Settings => return None,
        })
    }

    pub fn update(&mut self, msg: Msg) -> Option<Effect> {
        match msg {
            Msg::Key(k) => return self.press(k),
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
            Msg::Also(also) => {
                let before = std::mem::replace(&mut self.also, *also);
                let mut all = vec![];
                if before.follow != self.also.follow {
                    all.extend(self.following.changed(&self.also));
                }
                if before.library != self.also.library || before.follow != self.also.follow {
                    all.extend(self.watch.changed(&self.also));
                }
                if before.devices != self.also.devices {
                    all.extend(self.devices.changed(&self.also));
                    if let Some(pop) = self.devices.question(&before, &self.also) {
                        self.pop = Some(pop);
                    }
                }
                return Effect::all(all);
            }
            Msg::Lost(e) => self.lost = Some(e),
            Msg::Tick => return self.anim.step(Instant::now()).then_some(Effect::Tick),
            Msg::Web(then, answer) => return then(self, answer),
            Msg::Called(then, answer) => return then(self, *answer),
            Msg::Then(f) => return f(self),
            Msg::Sound(now) => {
                let next = self.sound.heard(now);
                let lyrics = self.watch.follow(&self.sound);
                return Effect::all(next.into_iter().chain(lyrics).collect());
            }
            Msg::Say(s, wrong) => {
                if !s.is_empty() {
                    self.note = (s, wrong);
                }
            }
            Msg::NoBin { ids, torbox, why } => {
                let yes = move |_: &mut Self, _| Some(Effect::Remove { ids, purge: true, torbox, sure: true });
                self.pop = Some(Pop::ask("Delete for good?", why, "delete for good", yes).no("keep"));
            }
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
            Msg::Added(n, Ok(())) => self.say(if n > 1 { format!("{n} downloads started") } else { "Download started".into() }),
            Msg::Added(_, Err(e)) | Msg::Played { done: Err(e), .. } => self.fail(&e),
            Msg::Played { target, .. } => self.say(format!("Playing {}", format::truncate(&format::shorten_home(&target), 70))),
            Msg::Fetching { started, output, err } => match err {
                None => self.say(format!("{} started, into {}", count(started, "download"), format::shorten_home(&output))),
                Some(e) if started > 0 => self.note = (format!("{} started, and then: {e:#}", count(started, "download")), true),
                Some(e) => self.fail(&e),
            },
            Msg::Answer(id, answer) => {
                let cx = cx!(self);
                let ask = match (answer, self.over.as_mut().filter(|_| id == self.opened)) {
                    // These two know their own answers, and stay.
                    (Answer::Listed { server, dir, entries }, _) => {
                        self.devices.servers.listed(&server, dir, entries);
                        None
                    }
                    (Answer::Serving(share), _) => {
                        if let Some(e) = share.as_ref().err().and_then(|e| e.downcast_ref::<Whole>()) {
                            self.pop = Some(whole(&e.to_string(), None));
                        }
                        self.devices.sharing.started(share);
                        None
                    }
                    (Answer::Downloads(dir), _) => {
                        if let Ok(dir) = dir {
                            self.devices.sharing.fill(&dir);
                        }
                        None
                    }
                    (Answer::Folder { asked, found }, _) => self.choosing.as_mut().and_then(|(_, c)| c.answer(&asked, found)),
                    (a, Some(Over::Add(o))) => o.answer(a),
                    (a, Some(Over::Details(o))) => o.answer(a, &cx),
                    (a, Some(Over::Settings(o))) => o.answer(a),
                    (_, Some(Over::Cast(_)) | None) => None,
                };
                return ask.map(|a| Effect::Ask(id, a));
            }
        }
        None
    }

    /// Whether keys are going into a text field.
    fn typing(&self) -> bool {
        if let Some(p) = &self.pop {
            return p.typing();
        }
        if let Some((_, c)) = &self.choosing {
            return c.typing();
        }
        if self.find.is_some() {
            return true;
        }
        match &self.over {
            Some(Over::Add(o)) => o.typing(),
            Some(Over::Settings(o)) => o.typing(),
            Some(Over::Details(_) | Over::Cast(_)) => false,
            None => self.shown().map_or_else(|| self.search.typing(), |s| s.typing()),
        }
    }

    /// Typed in, so whatever follows from typing still does. Outside a text
    /// field it would be a string of commands, but a link is to be
    /// downloaded.
    fn paste(&mut self, s: &str) -> Option<Effect> {
        let is_link = |s: &str| jobreq::is_direct(s) || s.starts_with("magnet:");
        let mut links: Vec<&str> = s.split_whitespace().filter(|s| is_link(s)).collect();
        links.dedup();
        let free = self.pop.is_none() && self.choosing.is_none() && self.find.is_none();
        let adding = matches!(&self.over, Some(Over::Add(a)) if links.len() > 1 && a.link_only());
        let begun = self.over.is_some() || self.shown().is_some_and(|s| s.busy());
        if links.len() > 1 && free && (adding || !(self.typing() || begun)) {
            self.help = false;
            let add = Add::many(&links);
            let look = add.look_at_all();
            let settings = self.open(Over::Add(add), Some(Ask::Settings));
            return Effect::all(settings.into_iter().chain(look).collect());
        }
        if !self.typing() && is_link(s.trim()) && !begun && free {
            self.help = false;
            return self.open(Over::Add(Add::new(s.trim())), Some(Ask::Settings));
        }
        let typed = s.trim().chars().map(|c| if c.is_control() { ' ' } else { c });
        typed.fold(None, |last, c| if self.typing() { self.press(KeyEvent::from(KeyCode::Char(c))) } else { last })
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

    /// Opens one download.
    pub fn look_into(&mut self, id: String) -> Option<Effect> {
        self.section = Section::Downloads;
        self.open(Over::Details(Details::new(id.clone())), Some(Ask::Open(id)))
    }

    pub fn show(&mut self, section: Section) -> Option<Effect> {
        self.section = section;
        self.over = None;
        // What the daemon has may have changed since.
        if section == Section::Settings {
            return self.open(Over::Settings(SettingsTab::new()), Some(Ask::Settings));
        }
        let cx = cx!(self);
        match section {
            Section::Watch => self.watch.enter(&cx),
            Section::Following => self.following.enter(&cx),
            Section::Tv => self.tv.enter(&cx),
            Section::Devices => self.devices.enter(&cx),
            _ => None,
        }
    }

    pub fn press(&mut self, k: KeyEvent) -> Option<Effect> {
        let held = k.modifiers.contains(KeyModifiers::CONTROL);
        if k.code == KeyCode::Char('c') && held {
            self.quit = true;
            return None;
        }
        if std::mem::take(&mut self.help) {
            return None;
        }
        if let Some(p) = self.pop.take() {
            return match p.key(k) {
                Ok(Some((act, said))) => act(self, said),
                Ok(None) => None,
                Err(p) => {
                    self.pop = Some(*p);
                    None
                }
            };
        }
        // Whatever the last action said has been read by now.
        self.note = Default::default();
        self.sorting = false;
        if let Some(f) = &mut self.find {
            return match f.key(k) {
                Some(next) => {
                    self.find = None;
                    next(self)
                }
                None if k.code == KeyCode::Esc => {
                    self.find = None;
                    None
                }
                None => self.find.as_mut().and_then(Find::look),
            };
        }
        if k.code == KeyCode::Char('k') && held && self.choosing.is_none() && !matches!(self.over, Some(Over::Add(_))) {
            self.find = Some(Find::default());
            return None;
        }
        let typing = self.typing();
        // Of a section, and not of something to finish or leave first.
        let section = !typing
            && self.choosing.is_none()
            && !matches!(self.over, Some(Over::Add(_) | Over::Details(_) | Over::Cast(_)))
            && !self.shown().is_some_and(|s| s.busy());
        if !typing && self.choosing.is_none() && !matches!(self.over, Some(Over::Add(_))) {
            if let Some(effect) = self.sound.key(plain(k)) {
                return effect;
            }
            if plain(k) == KeyCode::Char('m') && self.menu() {
                return None;
            }
            if plain(k) == KeyCode::Char('y') && section && self.section != Section::Watch && self.sound.now().is_some() {
                let shown = self.show(Section::Watch);
                let lyrics = self.watch.sing(&self.sound);
                return Effect::all(shown.into_iter().chain(lyrics).collect());
            }
        }
        match plain(k) {
            KeyCode::Char('?') if !typing => {
                self.help = true;
                return None;
            }
            KeyCode::Char('q') if section => {
                match self.devices.sharing.what() {
                    Some(name) => {
                        let line = "It’s only shared while this is open. Downloads go on without it.";
                        let yes = |m: &mut Self, _| {
                            m.quit = true;
                            None
                        };
                        self.pop = Some(Pop::ask(format!("Stop sharing “{name}”?"), line, "stop sharing and quit", yes));
                    }
                    None => self.quit = true,
                }
                return None;
            }
            KeyCode::Char(c @ '1'..='6') if section => return self.show(ALL[c as usize - '1' as usize]),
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
        let cx = cx!(self);
        let next = match &mut self.over {
            Some(Over::Add(o)) => o.key(k, &cx),
            Some(Over::Details(o)) => o.key(k, &cx),
            Some(Over::Settings(o)) => o.key(k, &cx),
            Some(Over::Cast(o)) => o.key(k, &cx),
            None => {
                let was = self.devices.servers.sorted();
                let next = match self.section {
                    Section::Watch => self.watch.key(k, &cx),
                    Section::Following => self.following.key(k, &cx),
                    Section::Tv => self.tv.key(k, &cx),
                    Section::Devices => self.devices.key(k, &cx),
                    _ => return self.list_key(k),
                };
                let now = self.devices.servers.sorted();
                self.sorting = was.is_some() && now.is_some() && was != now;
                next
            }
        };
        self.follow_up(next)
    }

    pub fn follow_up(&mut self, next: Next) -> Option<Effect> {
        match next {
            Next::Stay => None,
            Next::Ask(a) => Some(Effect::Ask(self.opened, a)),
            Next::Run(say, effect) => {
                if !say.is_empty() {
                    self.say(say);
                }
                Some(effect)
            }
            Next::Leave(say, effect) => {
                // A form that's given up leads back to where it was opened.
                if !matches!(self.over, Some(Over::Add(_))) || effect.is_some() {
                    self.section = Section::Downloads;
                }
                self.over = None;
                self.say(say);
                effect
            }
            Next::Act(code) => self.act(code),
            Next::Choose(what, path) => {
                let (c, ask) = Chooser::new(what, &path);
                self.choosing = Some((what, c));
                Some(Effect::Ask(self.opened, ask))
            }
            Next::Pop(pop) => {
                self.pop = Some(pop);
                None
            }
            Next::Say(s) => {
                self.say(s);
                None
            }
            Next::Open(id) => self.look_into(id),
            Next::Show(section) => self.show(section),
        }
    }

    /// Lists what can be done here, each with its key.
    fn menu(&mut self) -> bool {
        let cx = cx!(self);
        let menu = match &self.over {
            Some(Over::Settings(_) | Over::Add(_) | Over::Cast(_)) => None,
            _ => match self.shown() {
                Some(s) => s.menu(&cx),
                None => self.job_menu(),
            },
        };
        let any = menu.is_some();
        if let Some((title, items)) = menu {
            self.pop = Some(Pop::menu(title, items));
        }
        any
    }

    /// Hands a folder to what it was chosen for.
    fn chosen(&mut self, what: Use, dir: String, whole_of_it: bool) -> Option<Effect> {
        match (what, &mut self.over) {
            (Use::Settings, Some(Over::Settings(o))) => return o.chosen(dir).map(|a| Effect::Ask(self.opened, a)),
            (Use::Kind, _) => return self.put_kind(dir),
            (Use::Backup, Some(Over::Settings(o))) => o.upkeep.iter_mut().for_each(|u| u.save_in(&dir)),
            (Use::Save, Some(Over::Add(o))) => o.save_in(&dir),
            (Use::Follow, _) => self.following.save_in(&dir),
            (Use::Send, _) => return self.devices.send_folder(dir),
            (Use::Share, _) => {
                if let Err(e) = self.devices.sharing.chosen(&dir, whole_of_it) {
                    match e.downcast_ref::<Whole>() {
                        Some(what) => self.pop = Some(whole(&what.to_string(), Some(dir))),
                        None => self.devices.sharing.failed(&e),
                    }
                }
            }
            _ => {}
        }
        None
    }

    /// Has a kind of file go to this folder.
    pub fn put_kind(&mut self, dir: String) -> Option<Effect> {
        let Some(Over::Settings(o)) = &mut self.over else { return None };
        o.put_kind(dir).map(|a| Effect::Ask(self.opened, a))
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
        let code = plain(k);
        let ordering =
            std::mem::replace(&mut self.ordering, matches!(code, KeyCode::Char('K' | 'J' | 'j' | 'k') | KeyCode::Up | KeyCode::Down));
        self.ordering &= ordering || matches!(code, KeyCode::Char('K' | 'J'));
        match code {
            KeyCode::Char('n' | 'a') => return self.open(Over::Add(Add::new("")), Some(Ask::Settings)),
            KeyCode::Char('s') => return self.show(Section::Settings),
            KeyCode::Char('i') | KeyCode::Enter => {
                let id = self.current()?.job.id.clone();
                return self.look_into(id);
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
                return Some(Effect::Jobs { cmd, ids: vec![String::new()] });
            }
            KeyCode::Char('z') => {
                self.pop = Some(when_done(self.also.when_done.as_ref().map(|w| w.what).unwrap_or_default()));
            }
            KeyCode::Char('A') if self.refused() > 0 => {
                return Some(Effect::Jobs { cmd: Cmd::RetryRefused, ids: vec![String::new()] });
            }
            KeyCode::Char(c @ ('K' | 'J')) => return self.reorder(c == 'K'),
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

    /// Moves a waiting one up or down the queue.
    fn reorder(&mut self, up: bool) -> Option<Effect> {
        let id = self.current()?.job.id.clone();
        let waits: Vec<&str> = self.jobs.iter().filter(|v| v.job.status == JobStatus::Queued).map(|v| &v.job.id[..]).collect();
        let Some(at) = waits.iter().position(|w| *w == id) else {
            self.say("Only one that’s waiting can be moved.");
            return None;
        };
        if self.order.sort != JobSort::Newest || self.order.reversed {
            self.say("The list is sorted by something else. t shows the queue again.");
            return None;
        }
        let before = if up {
            if at == 0 {
                return None;
            }
            waits[at - 1].to_string()
        } else {
            if at + 1 == waits.len() {
                return None;
            }
            waits.get(at + 2).map(|w| w.to_string()).unwrap_or_default()
        };
        Some(Effect::Order { id, before })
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
        let one = (views.len() == 1).then(|| views[0].clone());
        let here = views.iter().any(|v| v.job.status == JobStatus::Completed && !v.job.options.torbox_only);
        let cmd = match code {
            KeyCode::Char(' ') => {
                let (cmd, _, ids) = self.step()?;
                self.selected.clear();
                return Some(Effect::Jobs { cmd, ids });
            }
            KeyCode::Char('o') => {
                let v = views[0].clone();
                return self.play(v);
            }
            KeyCode::Char('O') => {
                let job = views[0].job.clone();
                return Some(Effect::ShowFolder(Box::new(job)));
            }
            KeyCode::Char('c') => {
                let links: Vec<String> = views.iter().map(|v| v.job.source.clone()).collect();
                self.say(if links.len() == 1 { "Link copied".into() } else { format!("{} links copied", links.len()) });
                return Some(Effect::Copy(links.join("\n")));
            }
            KeyCode::Char('e') => {
                let v = one?;
                let (id, name) = (v.job.id.clone(), v.job.name());
                let (stem, ending) = ending(&name);
                let end = ending.to_string();
                let rename =
                    move |_: &mut Self, said: super::pop::Said| Some(Effect::Rename { id, name: said.text.trim().to_string() + &end });
                let line = "The file on the disk gets the new name too.";
                self.pop = Some(Pop::field("Rename", line, stem, "rename", rename).after(ending));
                return None;
            }
            KeyCode::Char('l') => {
                let id = one?.job.id.clone();
                let go =
                    move |_: &mut Self, said: super::pop::Said| Some(Effect::NewLink { id, link: said.text.trim().into(), sure: false });
                let line = "godl goes on from where it stopped if it’s the same file.";
                self.pop = Some(Pop::field("Go on from a new link", line, "", "go on", go));
                return None;
            }
            KeyCode::Char('M') => {
                let id = one.filter(|v| !v.job.options.missing.is_empty())?.job.id.clone();
                let body = serde_json::json!({ "ids": [id], "action": "retry-missing" });
                return Some(Web::post("/api/jobs/action", body, |m, r| m.acted(r, "Trying them again")));
            }
            KeyCode::Char('S') => {
                let waits = |v: &&JobView| v.job.options.telegram.as_ref().is_some_and(|s| s.state == SendState::Waiting);
                if !self.also.telegram {
                    self.say("Connect Telegram first: press 6, then choose Telegram.");
                    return None;
                }
                let (path, said) =
                    if views.iter().all(|v| waits(&v)) { ("stop", "It isn’t sent") } else { ("send", "On its way to Telegram") };
                let ids: Vec<&String> = views.iter().map(|v| &v.job.id).collect();
                let body = serde_json::json!({ "ids": ids });
                self.selected.clear();
                return Some(Web::post(format!("/api/telegram/{path}"), body, move |m, r| m.done(r, said)));
            }
            KeyCode::Char('C') => {
                let v = one.filter(|v| words::play(&v.job).is_some() && v.job.status.finished())?;
                return self.on_tv(v.job.id.clone(), None, v.job.name());
            }
            KeyCode::Char(c @ ('d' | 'D')) => {
                let only = views.iter().all(|v| v.job.options.torbox_only);
                let in_torbox = views.iter().any(|v| v.job.options.torbox_id != 0);
                self.pop = Some(remove(ids, &what, c == 'D' && !only, only, in_torbox));
                return None;
            }
            KeyCode::Char('R') if here => {
                let yes = move |m: &mut Self, _| {
                    m.selected.clear();
                    Some(Effect::Jobs { cmd: Cmd::Retry, ids })
                };
                self.pop = Some(Pop::ask(format!("Download {what} again?"), "The finished file is replaced.", "download again", yes));
                return None;
            }
            KeyCode::Char('r') => Cmd::Resume,
            KeyCode::Char('x') => Cmd::Cancel,
            KeyCode::Char('R') => Cmd::Retry,
            _ => return None,
        };
        self.selected.clear();
        Some(Effect::Jobs { cmd, ids })
    }

    /// What's at the new link isn't quite the same.
    pub fn ask_new_link(&mut self, id: String, link: String, why: String) -> Option<Effect> {
        let yes = move |_: &mut Self, _| Some(Effect::NewLink { id, link, sure: true });
        self.pop = Some(Pop::ask("Go on from it all the same?", why, "go on", yes));
        None
    }

    /// A song that's here plays on in the background, where it can.
    pub fn play(&mut self, v: JobView) -> Option<Effect> {
        let sound = words::play(&v.job) == Some("listen");
        if sound && v.job.status.finished() && sound::possible() {
            let id = v.job.id.clone();
            return Some(Web::get(format!("/api/jobs/{id}/files"), move |m, r| m.hear_all(&id, r)));
        }
        self.say("Starting the player…");
        Some(Effect::Play(Box::new(v)))
    }

    /// Asks which TV one of a download's files is for, its main one without a
    /// name.
    pub fn on_tv(&mut self, job: String, file: Option<String>, title: String) -> Option<Effect> {
        let cast = Cast::of(job, file.unwrap_or_default(), title);
        self.open(Over::Cast(cast), None);
        Some(Cast::look(self.opened))
    }

    /// Plays all the songs of a download, one after another.
    pub fn hear_all(&mut self, job: &str, r: Result<Value>) -> Option<Effect> {
        let files = match r {
            Ok(v) => v.all("files").iter().map(|f| f.text("name")).collect::<Vec<_>>(),
            Err(e) => {
                self.fail(&e);
                return None;
            }
        };
        let song = |file: String| Song { job: job.into(), title: sound::title(&file), file };
        let mut songs: Vec<Song> = files.into_iter().filter(|f| crate::kinds::is_sound(f)).map(song).collect();
        if songs.is_empty() {
            // The only one there is, whatever it's called.
            let title = self.snapshot.iter().find(|v| v.job.id == job).map(|v| sound::title(&v.job.name()));
            songs.push(Song { job: job.into(), title: title.unwrap_or_default(), file: String::new() });
        }
        self.sound.start(songs, 0)
    }

    /// What the daemon said to something it was to do with downloads.
    pub fn acted(&mut self, r: Result<Value>, said: &str) -> Option<Effect> {
        let failed = r.as_ref().ok().and_then(|v| v["failed"][0]["error"].as_str()).map(str::to_string);
        match failed {
            Some(e) => self.note = (capital(&e), true),
            None => return self.done(r, said),
        }
        None
    }

    /// What can be done with the downloads that are chosen.
    fn job_menu(&self) -> Option<(String, Vec<Item>)> {
        let ids = self.targets();
        let views = self.views(&ids);
        let key = KeyCode::Char;
        let mut items = vec![];
        if views.len() > 1 {
            // What only some of them can do says how many.
            let of = |n: usize| if n == views.len() { String::new() } else { format!("{n} of them") };
            if let Some((_, does, ids)) = self.step() {
                items.push(Item::press(key(' '), capital(does)).beside(of(ids.len())));
            }
            let paused = views.iter().filter(|v| v.job.status == JobStatus::Paused).count();
            if paused > 0 && self.step().is_some_and(|s| s.0 != Cmd::Resume) {
                items.push(Item::press(key('r'), "Resume").beside(of(paused)));
            }
            items.extend([
                Item::press(key('S'), "Send them to Telegram"),
                Item::press(key('c'), "Copy their links"),
                Item::press(key('d'), "Remove"),
                Item::press(key('D'), "Remove with their files"),
            ]);
            return Some((count(views.len(), "download"), items));
        }
        let v = *views.first()?;
        let j = &v.job;
        let here = j.status.finished() && !j.options.torbox_only;
        items.extend(words::step(v).map(|(_, does)| Item::press(key(' '), capital(does))));
        items.extend(words::play(j).map(|does| Item::press(key('o'), capital(does))));
        if here && words::play(j) == Some("watch") {
            items.push(Item::press(key('C'), "Play on a TV"));
        }
        if here {
            let waits = j.options.telegram.as_ref().is_some_and(|s| s.state == SendState::Waiting);
            items.push(Item::press(key('S'), if waits { "Don’t send it to Telegram" } else { "Send to Telegram" }));
        }
        if !j.options.missing.is_empty() {
            items.push(Item::press(key('M'), "Try what’s missing again"));
        }
        if j.status == JobStatus::Queued && self.over.is_none() {
            items.extend([Item::press(key('K'), "Up in the queue"), Item::press(key('J'), "Down in the queue")]);
        }
        if !j.options.torbox_only {
            items.extend([Item::press(key('e'), "Rename"), Item::press(key('O'), "Open its folder")]);
        }
        items.push(Item::press(key('c'), "Copy its link"));
        if j.kind == JobType::Url && !j.status.finished() && j.options.channel == 0 {
            items.push(Item::press(key('l'), "Go on from a new link"));
        }
        items.push(Item::press(key('R'), if here { "Download again" } else { "Start over" }));
        if !j.status.finished() && j.status != JobStatus::Canceled {
            items.push(Item::new(key('x'), "Cancel", |m, _| m.act(KeyCode::Char('x'))));
        }
        items.push(Item::press(key('d'), "Remove"));
        if !j.options.torbox_only {
            items.push(Item::press(key('D'), "Remove with its files"));
        }
        Some((j.name(), items))
    }

    /// The top of every screen.
    fn frame(&self, wide: usize) -> Frame {
        let s = Summary::of(&self.snapshot);
        let speed = format::bytes(self.anim.speed() as i64);
        let (n, unit) = speed.split_once(' ').unwrap_or((&speed, "B"));
        // At rest the unit most speeds have.
        let unit = if self.anim.speed() > 0.0 { unit } else { "MiB" };
        let (also, size) = (&self.also, |n: i64| format::bytes(n));
        let left: i64 =
            self.snapshot.iter().filter(|v| matches!(v.job.status, JobStatus::Active | JobStatus::Queued)).map(words::to_come).sum();
        let done_in = s.left.map(|t| format::left(t).trim_end_matches(" left").to_string());
        let at_once = match also.at_once {
            0 => (if s.active > 0 { 1.0 } else { 0.0 }, format!("{}, no limit", s.active)),
            most => (s.active as f64 / most as f64, format!("{} of {most}", s.active)),
        };
        let coming = self.jobs_on_the_way().map(|v| (v.job.name(), self.anim.part(&v.job.id).unwrap_or(0.0))).take(8).collect();
        let mut dots = [false; SECTIONS.len()];
        dots[Section::Following as usize] = self.following.any_new();
        dots[Section::Devices as usize] = self.devices.sharing.what().is_some();
        dots[Section::Tv as usize] = self.snapshot.iter().any(|v| v.job.status == JobStatus::Active && v.job.options.channel != 0);
        let dots_wide = if wide >= 100 { 25 + (wide - 100) / 2 } else { 20 + wide.saturating_sub(80) };
        Frame {
            terminal: self.terminal,
            section: self.section as usize,
            speed: (n.into(), format!("{unit}/s")),
            graph: if self.anim.busy() { self.anim.graph(None, 2 * dots_wide) } else { vec![] },
            meters: vec![
                (
                    "disk",
                    format::fraction(also.disk - also.free, also.disk),
                    if also.disk > 0 { format!("{} free", size(also.free)) } else { String::new() },
                ),
                ("at once", at_once.0, at_once.1),
                ("today", format::fraction(also.today, also.today + left), size(also.today)),
            ],
            facts: vec![
                ("on the way", s.active.to_string()),
                ("waiting", s.queued.to_string()),
                ("done in", done_in.unwrap_or("–".into())),
            ],
            line: s.headline(),
            dots,
            coming,
            on_the_way: s.active,
            playing: self.sound.line(),
        }
    }

    fn jobs_on_the_way(&self) -> impl Iterator<Item = &JobView> {
        self.snapshot.iter().filter(|v| v.job.status == JobStatus::Active)
    }

    pub fn draw(&self, frame: &mut ratatui::Frame) {
        let cx = cx!(self);
        let mut page = Page::new(frame.area(), self.frame(frame.area().width.into()));
        let (note, wrong) = &self.note;
        if let Some(e) = &self.lost {
            page.note(BAD, &format!("Lost the connection to godl. Trying again by itself; your downloads aren’t lost. ({e})"));
        }
        if let Some((w, left)) = self.also.when_done.as_ref().and_then(|w| Some((w.what, w.left?))) {
            let what = if w == What::Sleep { "goes to sleep" } else { "shuts down" };
            page.note(PAUSED, &format!("Everything is done. This computer {what} in {left} s. Press 1 and z to change that."));
        }
        if !note.is_empty() {
            page.note(if *wrong { BAD } else { SOFT }, note);
        }
        // What's below a form is drawn first.
        let help: &[Key] = match (&self.over, self.shown()) {
            (Some(Over::Details(o)), _) => {
                o.draw(&mut page, &cx);
                super::details::KEYS
            }
            (Some(Over::Settings(o)), _) => {
                o.draw(&mut page, &cx);
                o.keys()
            }
            (Some(Over::Cast(o)), _) if !o.choosing() => {
                o.draw(&mut page, &cx);
                super::cast::KEYS
            }
            (_, Some(s)) => {
                s.draw(&mut page, &cx);
                s.help()
            }
            _ => {
                self.draw_list(&mut page);
                super::list::KEYS
            }
        };
        let help = match (&self.over, &self.find) {
            _ if let Some((_, c)) = &self.choosing => {
                c.draw(&mut page);
                folders::KEYS
            }
            (_, Some(f)) => {
                f.draw(&mut page);
                super::find::KEYS
            }
            (Some(Over::Add(o)), _) => {
                o.draw(&mut page);
                super::add::KEYS
            }
            (Some(Over::Cast(o)), _) if o.choosing() => {
                o.draw(&mut page, &cx);
                super::cast::KEYS
            }
            _ => help,
        };
        if let Some(p) = &self.pop {
            page.sheet(p.sheet());
        } else if self.help {
            let all = |keys: &[Key]| keys.iter().map(|(k, does)| (k.to_string(), does.to_string())).collect::<Vec<_>>();
            let mut help = all(help);
            help.push((String::new(), String::new()));
            help.push(("Anywhere".into(), String::new()));
            help.extend(all(MORE_KEYS));
            page.sheet(Sheet { title: "Keys".into(), help, keys: vec![("esc", "close")], ..Default::default() });
        } else if self.sorting {
            page.sheet(self.orders());
        }
        page.draw(frame.buffer_mut());
    }

    fn orders(&self) -> Sheet {
        let line = |on: bool, name: &str| {
            Line::styled(format!("{} {name}", if on { "▶" } else { " " }), if on { Style::new().fg(WATER) } else { Style::new() })
        };
        let (lines, reversed): (Vec<_>, _) = match self.devices.servers.sorted().filter(|_| self.section == Section::Devices) {
            Some((sort, reversed)) => (EntrySort::ALL.iter().map(|(by, name)| line(*by == sort, name)).collect(), reversed),
            None => (JobSort::ALL.iter().map(|(by, name)| line(*by == self.order.sort, name)).collect(), self.order.reversed),
        };
        let way = if reversed { "the usual way round" } else { "the other way round" };
        Sheet { title: "Sort by".into(), lines, keys: vec![("t", "the next one"), ("T", way)], ..Default::default() }
    }
}

/// A file's name without its ending, which stays.
fn ending(name: &str) -> (&str, &str) {
    match name.rfind('.').filter(|i| *i > 0 && name.len() - i <= 6 && !name[*i..].contains(' ')) {
        Some(i) => name.split_at(i),
        None => (name, ""),
    }
}

/// Asks about taking these off the list, and what goes with them.
fn remove(ids: Vec<String>, what: &str, purge: bool, only_torbox: bool, in_torbox: bool) -> Pop {
    let several = ids.len() > 1;
    let (its, them) = if several { ("Their", "them") } else { ("Its", "it") };
    let mut ticks = vec![];
    if !only_torbox {
        ticks.push(Item::tick('f', format!("Delete {} files too", its.to_lowercase()), purge));
    }
    if in_torbox {
        ticks.push(Item::tick('b', format!("Delete {them} from my TorBox account"), false));
    }
    let line = move |on: &[bool]| match (only_torbox, on.first()) {
        (true, Some(false)) | (true, None) => format!("This only takes {them} off the list."),
        (true, _) => format!("Nobody else can bring {them} back from there."),
        (_, Some(true)) if bin_it::has_one() => format!("{its} files go to the {}.", bin_it::NAME),
        (_, Some(true)) => format!("{its} files can’t be brought back."),
        _ => format!("{its} files stay where they are."),
    };
    let yes = move |m: &mut Model, said: super::pop::Said| {
        m.selected.clear();
        let mut on = said.ticks.into_iter();
        let purge = !only_torbox && on.next().unwrap_or(false);
        Some(Effect::Remove { ids, purge, torbox: on.next().unwrap_or(false), sure: false })
    };
    Pop::ask(format!("Remove {what}?"), "", "remove", yes).no("keep").with(ticks, line)
}

/// What would be shared, and which folder that is if one is open already.
fn whole(what: &str, open: Option<String>) -> Pop {
    let line = format!("{}. Whoever opens it sees every file in there.", capital(what));
    Pop::ask("Share all of it?", line, "share it", move |m, _| match open {
        Some(dir) => m.chosen(Use::Share, dir, true),
        None => m.devices.sharing.start(true).map(|a| Effect::Ask(m.opened, a)),
    })
}

fn when_done(now: What) -> Pop {
    let all = [
        ("nothing", "Nothing", What::Nothing),
        ("sleep", "Put the computer to sleep", What::Sleep),
        ("shutdown", "Shut it down", What::Shutdown),
    ];
    let item = |(i, (what, text, _)): (usize, &(&'static str, &str, What))| {
        let what = *what;
        Item::new(KeyCode::Char(char::from(b'1' + i as u8)), *text, move |_, _| {
            Some(Web::post("/api/when-done", serde_json::json!({ "what": what }), move |m, r| {
                m.done(r, if what == "nothing" { "Nothing happens once everything is done" } else { "It will, for this one time" })
            }))
        })
    };
    let at = all.iter().position(|(.., what)| *what == now).unwrap_or(0);
    Pop::menu("Once everything is done", all.iter().enumerate().map(item).collect()).at(at)
}
