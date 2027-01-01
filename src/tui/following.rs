//! The channels and playlists that are followed: what's new of them, one of
//! them with its videos, and following more.

use std::collections::HashSet;

use anyhow::{Context as _, Result, bail};
use chrono::{DateTime, Local, TimeZone};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::{Line, Span};
use serde_json::json;

use super::{
    add::QUALITIES,
    effects::{Effect, Web},
    folders::Use,
    form::{self, Field, Form, Pressed},
    input::Search,
    list::{color, fact},
    model::{Context, Model, Next, Screen, plain},
    page::{Bar, Cell, Key, Page, Row, bad, bold, dim, dot, moved, soft, tick},
    paint::BAD,
    pop::{Item, Pop},
    value::Get,
    words::{self, count},
};
use crate::{
    daemon::{inside::Also, protocol::JobView},
    follow::{self, Ask, Listed, Playlist, VideoView, View},
    format,
    social::PRESETS,
    store::JobStatus,
    takeout,
};

const LIST_KEYS: &[Key] = &[
    ("enter", "Open it"),
    ("space", "Pause or resume it"),
    ("p", "Pause or resume all"),
    ("r  R", "Look for new videos, in this one or all"),
    ("u", "You’ve seen what’s new of it"),
    ("a", "Follow another one"),
    ("i", "Import them from Google Takeout"),
    ("e", "Change what it’s followed with"),
    ("c", "Copy its link"),
    ("/", "Search by name"),
    ("d", "Stop following"),
];

const ONE_KEYS: &[Key] = &[
    ("enter", "Download it, or open the download"),
    ("D", "Download all that’s new"),
    ("o", "Play it"),
    ("+", "Keep it when older ones are deleted"),
    ("c", "Copy its link"),
    ("u", "You’ve seen what’s new"),
    ("r", "Look for new videos now"),
    ("space", "Pause or resume the channel"),
    ("e", "Change what it’s followed with"),
    ("esc", "Back to all of them"),
];

const IMPORT_KEYS: &[Key] = &[
    ("space", "Tick it, or not"),
    ("a  n", "Tick all of them, or none"),
    ("/", "Search by name"),
    ("enter", "Go on with those that are ticked"),
    ("esc", "Back"),
];

/// So many of the newest are kept; 0 is all of them.
const KEEP: [i64; 6] = [0, 3, 5, 10, 20, 50];
const KEEP_NAMES: [&str; 6] = ["All", "3", "5", "10", "20", "50"];

const LINK: usize = 0;
const AUTO: usize = 1;
const QUALITY: usize = 2;
const KEPT: usize = 3;
const OUTPUT: usize = 4;
const WITH: usize = 5;
const WITHOUT: usize = 6;
const TELL: usize = 7;
const SENT: usize = 8;
const GO: usize = 9;
const IMPORT: usize = 10;

#[derive(Default)]
pub struct Following {
    all: Vec<View>,
    /// What the daemon said at last; `None` until it has.
    known: Option<Result<(), String>>,
    shown: Vec<usize>,
    cursor: usize,
    search: Search,
    /// The one that's opened, by its ID, and the video that keys go to.
    open: Option<(String, usize)>,
    form: Option<Filled>,
    import: Option<Import>,
}

/// What's filled in to follow one, or to change one that is.
struct Filled {
    form: Form,
    /// The one to change.
    id: Option<String>,
    /// What the link leads to.
    about: String,
    /// It's been sent off.
    busy: bool,
    /// Its quality, if that's none of the usual ones.
    own: String,
    keep: Vec<i64>,
    /// What's picked for an import.
    importing: bool,
}

struct Import {
    channels: Vec<(Listed, bool, bool)>,
    playlists: Vec<(Playlist, bool)>,
    shown: Vec<usize>,
    cursor: usize,
    search: Search,
}

impl Import {
    fn arrange(&mut self) {
        let names = self.channels.iter().map(|(l, ..)| &l.name).chain(self.playlists.iter().map(|(p, _)| &p.name));
        self.shown = names.enumerate().filter(|(_, n)| self.search.finds(n)).map(|(i, _)| i).collect();
        self.cursor = self.cursor.min(self.shown.len().saturating_sub(1));
    }

    fn on(&mut self, i: usize) -> &mut bool {
        let n = self.channels.len();
        if i < n { &mut self.channels[i].1 } else { &mut self.playlists[i - n].1 }
    }

    fn chosen(&self) -> usize {
        self.channels.iter().filter(|c| c.1 && !c.2).count() + self.playlists.iter().filter(|p| p.1).count()
    }
}

fn time(t: i64) -> Option<DateTime<Local>> {
    Local.timestamp_opt(t, 0).single().filter(|_| t > 0)
}

/// "tomorrow" is never that far: it's within a day.
fn until(t: i64, now: DateTime<Local>) -> String {
    match t - now.timestamp() {
        ..90 => "soon".into(),
        s @ 90..3570 => format!("in {} min", (s + 30) / 60),
        s => format!("in {} h", (s + 1800) / 3600),
    }
}

fn kind(v: &View) -> &'static str {
    match () {
        () if v.rss => "podcast",
        () if v.playlist => "playlist",
        () => "",
    }
}

fn quality(v: &View) -> String {
    match PRESETS.iter().position(|p| p.name == v.quality) {
        Some(0) => "best quality".into(),
        Some(i) if i + 1 == PRESETS.len() => "music".into(),
        Some(i) => QUALITIES[i].to_lowercase(),
        None => "a quality of its own".into(),
    }
}

fn into(v: &View) -> String {
    if v.output.is_empty() { "your download folder".into() } else { format::shorten_home(v.output.trim_end_matches('/')) }
}

/// Asks the daemon, and says so once it's done. What's changed then comes
/// by itself.
fn ask(ask: Ask, said: &'static str) -> Effect {
    Effect::follow(ask, move |m, r| {
        match r {
            Ok(_) => m.say(said),
            Err(e) => m.fail(&e),
        }
        Some(m.following.look())
    })
}

/// What came while they were paused can be had, or left.
fn resume(id: String, name: &str) -> Pop {
    let go = |id: String, from_now| move |_: &mut Model, _| Some(ask(Ask::Resume { id, from_now }, "Looked for again"));
    let items = vec![
        Item::new(KeyCode::Char('1'), "Get what came while it was paused", go(id.clone(), false)),
        Item::new(KeyCode::Char('2'), "Go on from now, and only list that", go(id, true)),
    ];
    Pop::menu(format!("Resume {name}"), items)
}

impl Following {
    pub fn any_new(&self) -> bool {
        self.all.iter().any(|v| v.new > 0)
    }

    /// Opens one of them, as from a search.
    pub fn open(&mut self, id: &str) {
        (self.open, self.form, self.import) = (Some((id.into(), 0)), None, None);
    }

    /// Asks for all of them.
    pub fn look(&self) -> Effect {
        Effect::follow(Ask::List, |m, r| {
            m.following.heard(r.map(|r| r.follows));
            None
        })
    }

    pub fn heard(&mut self, all: Result<Vec<View>>) {
        match all {
            Ok(all) => {
                let on = self.current().map(|v| v.id.clone());
                (self.all, self.known) = (all, Some(Ok(())));
                self.arrange();
                if let Some(i) = self.shown.iter().position(|i| Some(&self.all[*i].id) == on.as_ref()) {
                    self.cursor = i;
                }
                if self.open.as_ref().is_some_and(|(id, _)| !self.all.iter().any(|v| v.id == *id)) {
                    self.open = None;
                }
            }
            Err(e) => self.known = Some(Err(format!("{e:#}"))),
        }
    }

    fn arrange(&mut self) {
        self.shown = (0..self.all.len()).filter(|i| self.search.finds(&self.all[*i].name)).collect();
        self.cursor = self.cursor.min(self.shown.len().saturating_sub(1));
    }

    fn current(&self) -> Option<&View> {
        match &self.open {
            Some((id, _)) => self.all.iter().find(|v| v.id == *id),
            None => self.shown.get(self.cursor).map(|i| &self.all[*i]),
        }
    }

    /// A folder that's been chosen.
    pub fn save_in(&mut self, dir: &str) {
        if let Some(f) = &mut self.form {
            f.form.fields[OUTPUT].value = form::Value::More(dir.into());
        }
    }

    /// Begins to follow another one.
    pub fn add(&mut self, link: &str) {
        let mut f = Filled::new(None);
        if link.is_empty() {
            f.form.edit();
        } else {
            f.form.fields[LINK].value = form::Value::Text(link.into());
            f.form.cursor = GO;
        }
        self.form = Some(f);
    }

    fn change(&mut self) {
        if let Some(v) = self.current() {
            self.form = Some(Filled::new(Some(v)));
        }
    }

    fn take_out(&self) -> Next {
        let line = "The .zip that Google gave you, or its subscriptions.csv. takeout.google.com makes one: choose only YouTube there.";
        Next::Pop(Pop::field("Import from Google Takeout", line, "", "open", |m, said| {
            m.say("Reading it…");
            // Dropped on a terminal, it has quotes around it.
            let path = said.text.trim().trim_matches(['"', '\'']).to_string();
            let read = move || {
                let path = crate::paths::resolve_output(&path)?;
                takeout::from_files(&[path])
            };
            Some(Effect::work(read, |m, found| {
                match found {
                    Ok(found) => {
                        m.say("");
                        m.following.found(found);
                    }
                    Err(e) => m.fail(&e),
                }
                None
            }))
        }))
    }

    fn found(&mut self, found: takeout::Found) {
        let links: HashSet<&str> = self.all.iter().filter_map(|v| v.link.trim_end_matches("/videos").rsplit(['/', '=']).next()).collect();
        let channels = found.channels.into_iter().map(|c| {
            let had = links.contains(&c.id[..]);
            (c, true, had)
        });
        let mut i = Import {
            channels: channels.collect(),
            playlists: found.playlists.into_iter().map(|p| (p, false)).collect(),
            shown: vec![],
            cursor: 0,
            search: Search::default(),
        };
        i.arrange();
        (self.import, self.form) = (Some(i), None);
    }

    /// Pauses this one, or asks how it's to go on.
    fn pause(v: &View) -> Next {
        if v.paused > 0 {
            return Next::Pop(resume(v.id.clone(), &format!("“{}”", v.name)));
        }
        Next::run(ask(Ask::Pause { id: v.id.clone() }, "Paused. Nothing is looked for there until you resume it."))
    }

    fn pause_all(&self, jobs: &[JobView]) -> Next {
        let going: Vec<&View> = self.all.iter().filter(|v| v.paused == 0).collect();
        if going.is_empty() {
            return if self.all.is_empty() { Next::Stay } else { Next::Pop(resume(String::new(), &format!("all {}", self.all.len()))) };
        }
        let coming = jobs
            .iter()
            .filter(|v| !v.job.options.follow.is_empty() && matches!(v.job.status, JobStatus::Active | JobStatus::Queued))
            .count();
        let line = match coming {
            0 => "godl won’t look for new videos until you resume them.".into(),
            1 => "godl won’t look for new videos, and the one that’s downloading from them pauses too.".into(),
            n => format!("godl won’t look for new videos, and the {n} that are downloading from them pause too."),
        };
        let yes = |_: &mut Model, _| Some(ask(Ask::Pause { id: String::new() }, "All paused"));
        Next::Pop(Pop::ask(format!("Pause all {}?", going.len()), line, "pause", yes).no("go on"))
    }

    /// The videos of an opened one in the order they're shown, each with the
    /// heading it's under.
    fn videos(v: &View) -> Vec<(&'static str, &VideoView)> {
        let group = |w: &VideoView| match () {
            () if w.new => 0,
            () if !w.job.is_empty() => 1,
            () => 2,
        };
        let mut all: Vec<&VideoView> = v.videos.iter().collect();
        all.sort_by_key(|w| group(w));
        all.into_iter().map(|w| (["New", "Here", "Not downloaded"][group(w)], w)).collect()
    }

    fn form_key(&mut self, k: KeyEvent) -> Next {
        let Some(f) = &mut self.form else { return Next::Stay };
        if f.busy {
            if k.code == KeyCode::Esc {
                self.form = None;
            }
            return Next::Stay;
        }
        let (at, typing) = (f.form.cursor, f.form.typing());
        let pressed = f.form.key(k);
        if at == LINK && typing && k.code == KeyCode::Enter && !f.form.text(LINK).is_empty() {
            f.form.cursor = GO;
        }
        match pressed {
            Pressed::Close => self.form = None,
            Pressed::Changed(LINK) => {
                f.about.clear();
                let link = f.form.text(LINK).trim().to_string();
                if crate::jobreq::is_web(&link) {
                    let body = json!({ "type": "social", "links": [link] });
                    return Next::run(Web::post("/api/preview", body, move |m, r| {
                        // Nothing's wrong with a link only because of this.
                        if let (Some(f), Ok(v)) = (m.following.form.as_mut().filter(|f| f.form.text(LINK).trim() == link), r) {
                            f.heard(&v);
                        }
                        None
                    }));
                }
            }
            Pressed::Go(OUTPUT) => return Next::Choose(Use::Follow, f.output()),
            Pressed::Go(IMPORT) => {
                self.form = None;
                return self.take_out();
            }
            Pressed::Go(GO) => {
                return match if f.importing { self.start_import() } else { f.start() } {
                    Ok(effect) => Next::run(effect),
                    Err(e) => {
                        self.form.iter_mut().for_each(|f| f.form.err = format!("{e:#}"));
                        Next::Stay
                    }
                };
            }
            _ => {}
        }
        Next::Stay
    }

    fn start_import(&mut self) -> Result<Effect> {
        let (Some(f), Some(i)) = (&mut self.form, &self.import) else { bail!("there’s nothing to import") };
        let import = follow::Import {
            all: i.channels.iter().filter(|c| c.1 && !c.2).map(|c| c.0.clone()).collect(),
            playlists: i.playlists.iter().filter(|p| p.1).map(|p| p.0.clone()).collect(),
            format: f.format(),
            keep: f.keep[f.form.picked(KEPT)],
            few: vec![],
            folders: f.form.on(AUTO),
            output: f.output(),
        };
        f.busy = true;
        let n = import.all.len();
        Ok(Effect::follow(Ask::Import(Box::new(import)), move |m, r| {
            match r {
                Ok(_) => {
                    (m.following.import, m.following.form) = (None, None);
                    m.say(if n > 0 { format!("You follow {} more", count(n, "channel")) } else { "Their videos are in the list".into() });
                }
                Err(e) => m.following.form.iter_mut().for_each(|f| f.failed(&e)),
            }
            Some(m.following.look())
        }))
    }

    fn import_key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        let Some(i) = &mut self.import else { return Next::Stay };
        if i.search.key(k) {
            i.cursor = 0;
            i.arrange();
            return Next::Stay;
        }
        match plain(k) {
            KeyCode::Esc => self.import = None,
            KeyCode::Char('/') => i.search.begin(),
            KeyCode::Char(c @ ('a' | 'n')) => {
                for at in i.shown.clone() {
                    *i.on(at) = c == 'a';
                }
            }
            KeyCode::Char(' ') => {
                if let Some(at) = i.shown.get(i.cursor).copied() {
                    *i.on(at) ^= true;
                    i.cursor = (i.cursor + 1).min(i.shown.len() - 1);
                }
            }
            KeyCode::Enter if i.chosen() > 0 => self.form = Some(Filled::import(i.chosen())),
            KeyCode::Enter => return Next::Say("Tick at least one that you don’t follow yet.".into()),
            code => i.cursor = moved(code, i.cursor, i.shown.len(), cx.page()).unwrap_or(i.cursor),
        }
        Next::Stay
    }

    /// The keys inside one of them.
    fn one_key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        let Some(v) = self.current() else { return Next::Stay };
        let all = Self::videos(v);
        let at = self.open.as_ref().map_or(0, |(_, at)| *at).min(all.len().saturating_sub(1));
        let (id, video) = (v.id.clone(), all.get(at).map(|(_, w)| *w));
        let job = video.and_then(|w| cx.jobs.iter().find(|j| j.job.id == w.job));
        match (plain(k), video) {
            (KeyCode::Esc | KeyCode::Left | KeyCode::Backspace, _) => self.open = None,
            (KeyCode::Char('r'), _) => return Next::Run("Looking…".into(), ask(Ask::Check { id }, "Looked just now")),
            (KeyCode::Char('u'), _) => return Next::run(ask(Ask::Seen { id }, "")),
            (KeyCode::Char('D'), _) => {
                return Next::Run("Starting…".into(), ask(Ask::Download { id, video: String::new() }, "All that’s new is on its way"));
            }
            (KeyCode::Char('e'), _) => self.change(),
            (KeyCode::Char(' ' | 'p'), _) => return Self::pause(v),
            (KeyCode::Enter, Some(w)) => {
                return match job {
                    Some(j) => Next::Open(j.job.id.clone()),
                    None => Next::Run("Starting…".into(), ask(Ask::Download { id, video: w.id.clone() }, "Download started")),
                };
            }
            (KeyCode::Char('o'), Some(w)) => {
                return match job.filter(|j| j.job.status.finished()) {
                    Some(j) => {
                        let j = j.clone();
                        Next::maybe(Some(Effect::then(move |m| m.play(j))))
                    }
                    None => Next::Run("Starting the player…".into(), Effect::PlayLink { link: w.link.clone(), format: v.format.clone() }),
                };
            }
            (KeyCode::Char('+' | '='), Some(w)) => {
                let said = if w.kept { "It goes with the older ones again" } else { "Kept, however many there are" };
                return Next::run(ask(Ask::Keep { id, video: w.id.clone(), on: !w.kept }, said));
            }
            (KeyCode::Char('c'), Some(w)) => return Next::Run("Link copied".into(), Effect::Copy(w.link.clone())),
            (code, _) => {
                if let (Some(to), Some((_, cursor))) = (moved(code, at, all.len(), cx.page()), &mut self.open) {
                    *cursor = to;
                }
            }
        }
        Next::Stay
    }

    fn draw_one(&self, page: &mut Page, cx: &Context, v: &View, at: usize) {
        let now = Local::now();
        let mut parts = vec![];
        if v.paused > 0 {
            parts.push("paused".to_string());
        } else if v.new > 0 {
            parts.push(format!("{} new", v.new));
        }
        parts.push(if v.auto { quality(v) } else { "only lists them".into() });
        if v.keep > 0 {
            parts.push(format!("keeps the newest {}", v.keep));
        }
        parts.push(format!("into {}", into(v)));
        page.title(v.name.clone(), parts.join(" · "));
        page.note(BAD, &v.error);
        let all = Self::videos(v);
        let at = at.min(all.len().saturating_sub(1));
        let of = |w: &VideoView| cx.jobs.iter().find(|j| j.job.id == w.job);
        let current = all.get(at).map(|(_, w)| *w);
        let mut keys = match current.map(|w| of(w).is_some()) {
            Some(true) => vec![("enter", "open"), ("o", "play")],
            Some(false) => vec![("enter", "download"), ("o", "watch")],
            None => vec![],
        };
        if v.keep > 0 && current.is_some() {
            keys.push(("+", "keep"));
        }
        keys.extend([("u", "seen"), ("r", "look now"), ("e", "change"), ("?", "help"), ("esc", "back")]);
        page.keys(&keys);
        let Some(w) = current else {
            return page.text(soft("Nothing came out since you follow it. What does is listed here."));
        };
        let mut lines = vec![bold(w.title.clone()).into()];
        lines.extend(time(w.found).map(|t| fact("came", words::when(t, now))));
        if let Some(j) = of(w) {
            lines.extend(Some(words::so_far(j)).filter(|s| !s.is_empty()).map(|s| fact("size", s)));
        }
        if w.duration > 0.0 {
            lines.push(fact("length", words::length(w.duration)));
        }
        page.aside("Chosen", lines);
        let first = |i: usize| i == 0 || all[i].0 != all[i - 1].0;
        let above = |i: usize| if first(i) { 1 + usize::from(i > 0) } else { 0 };
        page.list(
            all.len(),
            at,
            |i| above(i) + 1,
            |i| {
                let mut rows = vec![];
                if first(i) {
                    rows.extend((i > 0).then(Row::default));
                    rows.push(Line::from(dim(all[i].0)).into());
                }
                let (w, end) = (all[i].1, page_end(v));
                let job = of(w);
                let long = if w.duration > 0.0 { super::sound::clock(w.duration) } else { String::new() };
                let (mut said, mut bar) = (if w.kept { "kept".into() } else { String::new() }, None);
                let mark: Span = match job.map(|j| &j.job) {
                    Some(j) if j.status.finished() => tick(true),
                    Some(j) => {
                        let part = cx.anim.part(&j.id).unwrap_or_else(|| format::fraction(j.bytes_done, j.bytes_total));
                        match j.status {
                            JobStatus::Active | JobStatus::Paused => bar = Some(Bar::to(part).color(color(j))),
                            JobStatus::Queued => said = "on the list".into(),
                            _ => said = words::uncapital(&words::why(job.unwrap(), true)),
                        }
                        if j.status == JobStatus::Active && j.bytes_total > 0 {
                            said = words::percent(j.bytes_done, j.bytes_total);
                        } else if j.status == JobStatus::Paused {
                            said = "paused".into();
                        }
                        if w.new { dot() } else { " ".into() }
                    }
                    None if w.new => dot(),
                    None => " ".into(),
                };
                let here = i == at;
                let name = if here { bold(w.title.clone()) } else { w.title.clone().into() };
                let right = vec![soft(super::page::cut(&said, 24)), soft(format!("{long:>end$}"))];
                rows.push(Row { mark: Some(mark), left: vec![name], right, bar: bar.map(|b| (b, 0, 0)), here, ..Default::default() });
                rows
            },
        );
    }

    fn draw_import(i: &Import, page: &mut Page) {
        let had = i.channels.iter().filter(|c| c.2).count();
        let title = format!("{} of {} chosen", i.chosen(), i.channels.len() + i.playlists.len() - had);
        let title = if had > 0 { format!("{title} · you follow {had} of them already") } else { title };
        page.title("Import from Google Takeout", title);
        page.keys(&[("space", "tick"), ("a", "all"), ("n", "none"), ("/", "search"), ("enter", "go on"), ("?", "help"), ("esc", "back")]);
        let lines = vec![
            fact("channels", "only what’s new from now on comes"),
            fact("playlists", "all of their videos do, one after another"),
            fact("already", "those you follow stay as they are"),
        ];
        page.aside("What you get", lines);
        if let Some(row) = i.search.row(page.inner()) {
            page.row(row);
        }
        if i.shown.is_empty() {
            return page.text("None of them has that in its name.");
        }
        let n = i.channels.len();
        let first = |at: usize| at == 0 || (i.shown[at] >= n) != (i.shown[at - 1] >= n);
        let above = |at: usize| if first(at) { 1 + usize::from(at > 0) } else { 0 };
        page.list(
            i.shown.len(),
            i.cursor,
            |at| above(at) + 1,
            |at| {
                let mut rows = vec![];
                let item = i.shown[at];
                if first(at) {
                    rows.extend((at > 0).then(Row::default));
                    rows.push(Line::from(dim(if item < n { "Channels" } else { "Playlists" })).into());
                }
                let (name, on, right) = if item < n {
                    let (c, on, had) = &i.channels[item];
                    (&c.name, *on, if *had { "you follow it already".to_string() } else { String::new() })
                } else {
                    let (p, on) = &i.playlists[item - n];
                    (&p.name, *on, count(p.videos.len(), "video"))
                };
                rows.push(Row::new(tick(on), vec![name.clone().into()], soft(right)).here(at == i.cursor));
                rows
            },
        );
    }

    fn draw_all(&self, page: &mut Page) {
        let now = Local::now();
        let going = || self.all.iter().filter(|v| v.paused == 0);
        let new: usize = self.all.iter().map(|v| v.new).sum();
        let title = match (self.all.iter().map(|v| v.paused).max().and_then(time), going().filter_map(|v| time(v.due)).min()) {
            _ if self.all.is_empty() => String::new(),
            (Some(since), _) if going().next().is_none() => {
                let since = words::when(since, now);
                if since == "just now" { "all paused".into() } else { format!("all paused since {since}") }
            }
            (_, due) => {
                let mut parts = vec![count(self.all.len(), "channel")];
                if new > 0 {
                    parts.push(format!("{new} new"));
                }
                parts.extend(due.map(|d| format!("looks again {}", until(d.timestamp(), now))));
                parts.join(" · ")
            }
        };
        page.title("Following", title);
        if self.all.is_empty() {
            page.keys(&[("a", "follow"), ("i", "import"), ("?", "help"), ("q", "quit")]);
            match &self.known {
                None => page.text("Opening…"),
                Some(Err(e)) => page.text(bad(e.clone())),
                Some(Ok(())) => {
                    page.text(bold("Follow a channel, and what’s new comes by itself."));
                    page.text(soft("A channel, a playlist or a podcast. Press a and paste its link, or that of one of its videos. Press i to import those you’re subscribed to at YouTube."));
                }
            }
            return;
        }
        let p = if going().next().is_some() { "pause all" } else { "resume all" };
        page.keys(&[
            ("enter", "open"),
            ("a", "follow"),
            ("r", "look now"),
            ("space", "pause"),
            ("p", p),
            ("m", "menu"),
            ("?", "help"),
            ("q", "quit"),
        ]);
        if let Some(v) = self.current() {
            let mut lines = vec![bold(v.name.clone()).into()];
            if !v.error.is_empty() {
                lines.push(bad(words::uncapital(&v.error)).into());
            }
            if let Some(w) = v.videos.first() {
                let long = if w.duration > 0.0 { format!(", {}", super::sound::clock(w.duration)) } else { String::new() };
                lines.push(fact("newest", w.title.clone() + &long));
            }
            lines.push(fact(
                "gets",
                if v.auto { format!("new videos in {}", quality(v)) } else { "nothing by itself, it only lists them".into() },
            ));
            lines.push(fact("keeps", if v.keep > 0 { format!("the newest {}", v.keep) } else { "all of them".into() }));
            lines.push(fact("into", into(v)));
            page.aside("Chosen", lines);
        }
        if let Some(row) = self.search.row(page.inner()) {
            page.row(row);
        }
        if self.shown.is_empty() {
            return page.text("None of them has that in its name.");
        }
        let (end, wide) = (page.inner(), !page.narrow());
        page.list(
            self.shown.len(),
            self.cursor,
            |_| 1,
            |i| {
                let v = &self.all[self.shown[i]];
                let here = i == self.cursor;
                let mark = match () {
                    () if !v.error.is_empty() => bad("!"),
                    () if v.new > 0 => dot(),
                    () => " ".into(),
                };
                let mut left = vec![if here || v.new > 0 { bold(v.name.clone()) } else { v.name.clone().into() }];
                if !kind(v).is_empty() {
                    left.push(dim(format!("  {}", kind(v))));
                }
                let says = match () {
                    () if v.paused > 0 => "paused".into(),
                    () if !v.error.is_empty() => "couldn’t look".into(),
                    () if v.new > 0 => format!("{} new", v.new),
                    () => "up to date".to_string(),
                };
                let mut row = Row { mark: Some(mark), left, here, ..Default::default() };
                if wide {
                    let looked = time(v.checked).map_or(String::new(), |t| format!("looked {}", words::ago(t, now)));
                    row.cells = vec![Cell::from(end.saturating_sub(40), soft(says)), Cell::to(end, dim(looked))];
                } else {
                    row.right = vec![soft(says)];
                }
                vec![row]
            },
        );
    }
}

/// How wide the lengths of its videos are, so that they end below one
/// another.
fn page_end(v: &View) -> usize {
    if v.videos.iter().any(|w| w.duration >= 3600.0) { 10 } else { 7 }
}

impl Filled {
    fn new(v: Option<&View>) -> Self {
        let mut keep = KEEP.to_vec();
        let mut names = KEEP_NAMES.map(String::from).to_vec();
        let mut qualities = QUALITIES.map(String::from).to_vec();
        let (mut picked, mut kept, mut own) = (0, 0, String::new());
        if let Some(v) = v {
            picked = PRESETS.iter().position(|p| p.format == v.format).unwrap_or_else(|| {
                qualities.push("Its own".into());
                own = v.format.clone();
                PRESETS.len()
            });
            kept = keep.iter().position(|n| *n == v.keep).unwrap_or_else(|| {
                keep.push(v.keep);
                names.push(v.keep.to_string());
                keep.len() - 1
            });
        }
        let text = |f: fn(&View) -> &String| v.map(f).cloned().unwrap_or_default();
        let feed = v.is_none_or(|v| v.rss);
        // One that's followed already has its answer.
        let mut new: Vec<String> = ["Download", "Only list"].map(String::from).into();
        if v.is_none() {
            new.insert(0, "As in the settings".into());
        }
        let mut form = Form::new(vec![
            Field::text("Link", "").help("To a channel, a playlist or a podcast, or to any video of a channel."),
            Field::new("New videos", form::Value::Choice(new, v.map_or(0, |v| usize::from(!v.auto))))
                .help("Listed means that godl tells you, and you choose what to download."),
            Field::new("Quality", form::Value::Choice(qualities, picked)),
            Field::new("Keep the newest", form::Value::Choice(names, kept))
                .help("Older ones are deleted by themselves, but for those you keep with +."),
            Field::new("Save to", form::Value::More(text(|v| &v.output))).empty("Your download folder"),
            Field::text("Only names with", &text(|v| &v.with))
                .empty("Any")
                .help("Of a podcast or another feed: only what has one of these words in its name. Put commas between them."),
            Field::text("No names with", &text(|v| &v.without))
                .empty("Any")
                .help("Of a podcast or another feed: nothing that has one of these words in its name."),
            Field::new("Tell me when one is here", form::Value::Toggle(v.is_none_or(|v| v.tell))),
            Field::new("Send to Telegram", form::Value::Toggle(v.is_none_or(|v| v.telegram)))
                .help("Once Telegram is connected in the settings, and unless they say that nothing is sent by itself."),
            Field::new(if v.is_some() { "Save" } else { "Follow" }, form::Value::Button { main: true }),
            Field::new("Import from Google Takeout", form::Value::Button { main: false }),
        ]);
        (form.fields[LINK].shown, form.fields[IMPORT].shown) = (v.is_none(), v.is_none());
        (form.fields[WITH].shown, form.fields[WITHOUT].shown, form.fields[SENT].shown) = (feed, feed, v.is_some());
        form.cursor = if v.is_some() { AUTO } else { LINK };
        Self {
            form,
            id: v.map(|v| v.id.clone()),
            about: v.map(|v| v.name.clone()).unwrap_or_default(),
            busy: false,
            own,
            keep,
            importing: false,
        }
    }

    /// How those of an import are followed.
    fn import(n: usize) -> Self {
        let mut a = Self::new(None);
        (a.importing, a.about) = (true, format!("{n} chosen"));
        for i in [LINK, WITH, WITHOUT, TELL, IMPORT] {
            a.form.fields[i].shown = false;
        }
        a.form.fields[AUTO] = Field::new("Each in its own folder", form::Value::Toggle(true)).help("Called like the channel.");
        a.form.fields[GO].label = "Start".into();
        a.form.cursor = GO;
        a
    }

    fn heard(&mut self, v: &serde_json::Value) {
        let mut parts = vec![];
        let by = v["follow"].text("name");
        parts.push(if by.is_empty() { v.text("name") } else { by });
        if v.int("count") > 1 {
            parts.push(count(v.int("count") as usize, "video"));
        }
        parts.retain(|p| !p.is_empty());
        self.about = parts.join(" · ");
    }

    fn output(&self) -> String {
        if let form::Value::More(dir) = &self.form.fields[OUTPUT].value { dir.clone() } else { String::new() }
    }

    fn format(&self) -> String {
        PRESETS.get(self.form.picked(QUALITY)).map_or(self.own.clone(), |p| p.format.into())
    }

    fn failed(&mut self, e: &anyhow::Error) {
        (self.busy, self.form.err) = (false, format!("{e:#}"));
    }

    fn start(&mut self) -> Result<Effect> {
        let f = &self.form;
        let auto = match (&self.id, f.picked(AUTO)) {
            (None, 0) => None,
            (None, n) => Some(n == 1),
            (_, n) => Some(n == 0),
        };
        let (tell, keep) = (f.on(TELL), *self.keep.get(f.picked(KEPT)).context("that isn’t a number to keep")?);
        let [link, with, without] = [LINK, WITH, WITHOUT].map(|i| f.text(i).trim().to_string());
        let (format, output) = (self.format(), self.output());
        let (ask, said) = match &self.id {
            Some(id) => {
                let words = |s: String| f.fields[WITH].shown.then_some(s);
                let to = follow::Change {
                    auto,
                    format: Some(format),
                    keep: Some(keep),
                    tell: Some(tell),
                    output: Some(output),
                    telegram: Some(f.on(SENT)),
                    with: words(with),
                    without: words(without),
                };
                (Ask::Change { id: id.clone(), to }, "Saved")
            }
            None => {
                if link.is_empty() {
                    bail!("Paste a link first.");
                }
                let add = follow::Add { link, auto, format, keep, tell, output, options: Default::default(), with, without };
                (Ask::Add(Box::new(add)), "You follow it from now on")
            }
        };
        self.busy = true;
        Ok(Effect::follow(ask, move |m, r| {
            match r {
                Ok(_) => {
                    m.following.form = None;
                    m.say(said);
                }
                Err(e) => m.following.form.iter_mut().for_each(|f| f.failed(&e)),
            }
            Some(m.following.look())
        }))
    }

    fn draw(&self, page: &mut Page) {
        page.popup(
            match (self.importing, &self.id) {
                (true, _) => "Before you start",
                (_, Some(_)) => "Change",
                _ => "Follow",
            },
            self.about.clone(),
        );
        page.keys(&[("enter", "change"), ("left right", "pick"), ("tab", "next"), ("esc", "back")]);
        if self.busy {
            return page.text(soft(if self.id.is_some() { "Saving…" } else { "Looking what’s there. This can take a moment…" }));
        }
        self.form.draw(page);
    }
}

impl Screen for Following {
    fn enter(&mut self, _: &Context) -> Option<Effect> {
        Some(self.look())
    }

    fn changed(&mut self, _: &Also) -> Option<Effect> {
        Some(self.look())
    }

    fn typing(&self) -> bool {
        match (&self.form, &self.import) {
            (Some(f), _) => f.form.typing(),
            (_, Some(i)) => i.search.typing(),
            _ => self.open.is_none() && self.search.typing(),
        }
    }

    fn busy(&self) -> bool {
        self.form.is_some() || self.import.is_some()
    }

    fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        if self.form.is_some() {
            return self.form_key(k);
        }
        if self.import.is_some() {
            return self.import_key(k, cx);
        }
        if self.open.is_some() {
            return self.one_key(k, cx);
        }
        if self.search.key(k) {
            self.cursor = 0;
            self.arrange();
            return Next::Stay;
        }
        match (plain(k), self.current()) {
            (KeyCode::Char('a' | 'n'), _) => self.add(""),
            (KeyCode::Char('i'), _) => return self.take_out(),
            (KeyCode::Char('/'), _) => self.search.begin(),
            (KeyCode::Char('p'), _) => return self.pause_all(cx.jobs),
            (KeyCode::Char('R'), _) => {
                return Next::Run("Looking at all of them…".into(), ask(Ask::Check { id: String::new() }, "Looked just now"));
            }
            (KeyCode::Enter | KeyCode::Right, Some(v)) => self.open = Some((v.id.clone(), 0)),
            (KeyCode::Char('r'), Some(v)) => {
                return Next::Run(format!("Looking at “{}”…", v.name), ask(Ask::Check { id: v.id.clone() }, "Looked just now"));
            }
            (KeyCode::Char('u'), Some(v)) => return Next::run(ask(Ask::Seen { id: v.id.clone() }, "")),
            (KeyCode::Char(' '), Some(v)) => return Self::pause(v),
            (KeyCode::Char('c'), Some(v)) => return Next::Run("Link copied".into(), Effect::Copy(v.link.clone())),
            (KeyCode::Char('e'), Some(_)) => self.change(),
            (KeyCode::Char('d'), Some(v)) => {
                let id = v.id.clone();
                let yes = move |_: &mut Model, _| Some(ask(Ask::Remove { id }, "You don’t follow it any more"));
                let line = "What’s here already stays. Nothing new comes.";
                return Next::Pop(Pop::ask(format!("Stop following “{}”?", v.name), line, "stop", yes).no("go on"));
            }
            (code, _) => self.cursor = moved(code, self.cursor, self.shown.len(), cx.page()).unwrap_or(self.cursor),
        }
        Next::Stay
    }

    fn draw(&self, page: &mut Page, cx: &Context) {
        match (&self.import, &self.open, self.current()) {
            (Some(i), ..) => Self::draw_import(i, page),
            (_, Some((_, at)), Some(v)) => self.draw_one(page, cx, v, *at),
            _ => self.draw_all(page),
        }
        if let Some(f) = &self.form {
            f.draw(page);
        }
    }

    fn help(&self) -> &'static [Key] {
        match () {
            () if self.import.is_some() => IMPORT_KEYS,
            () if self.open.is_some() => ONE_KEYS,
            () => LIST_KEYS,
        }
    }

    fn menu(&self, _: &Context) -> Option<(String, Vec<Item>)> {
        if self.busy() {
            return None;
        }
        let v = self.current()?;
        let key = KeyCode::Char;
        let mut items = vec![];
        if self.open.is_none() {
            items.push(Item::press(KeyCode::Enter, "Open it"));
        }
        items.push(Item::press(key('r'), "Look for new videos now"));
        if self.open.is_some() && !v.auto && v.new > 0 {
            items.push(Item::press(key('D'), "Download all that’s new"));
        }
        if v.new > 0 {
            items.push(Item::press(key('u'), "I’ve seen what’s new"));
        }
        items.push(Item::press(key(' '), if v.paused > 0 { "Resume it" } else { "Pause it" }));
        items.push(Item::press(key('e'), "Change what it’s followed with"));
        if self.open.is_none() {
            items.extend([Item::press(key('c'), "Copy its link"), Item::press(key('d'), "Stop following")]);
        }
        Some((v.name.clone(), items))
    }
}
