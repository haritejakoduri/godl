//! What's here to watch and to listen to, by its name instead of its files:
//! what wasn't finished first, then films, series, music and channels.

use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::{Line, Span};
use serde_json::{Value, json};

use super::{
    effects::{Effect, Web},
    form::{Field, Form, Pressed},
    input::Search,
    kept::Kept,
    list::fact,
    model::{Context, Model, Next, Screen, plain},
    page::{Bar, Cell, Key, Page, Row, bold, colored, cut, dim, dot, moved, soft, tick},
    paint::{PAUSED, WATER},
    pop::{Item, Pop},
    sort::{self, Part},
    sound::{self, Do, Song, Sound, clock},
    value::Get,
    words::{self, count},
};
use crate::{bin_it, daemon::inside::Also, format};

const KEYS: &[Key] = &[
    ("enter", "Open it, or play it"),
    ("o", "Play it, or the next one you haven’t seen"),
    ("C", "Play it on a TV"),
    ("F", "Show only films, series and so on"),
    ("/", "Search by name"),
    ("u", "You’ve watched it, or haven’t"),
    ("e", "Correct what it’s called"),
    ("O", "Open its folder"),
    ("d", "Delete it"),
    ("y", "The lyrics of the song that plays"),
    ("r", "Look again"),
];

const ONE_KEYS: &[Key] = &[
    ("enter", "Play this one"),
    ("o", "Play the next one you haven’t seen"),
    ("u", "You’ve watched it, or haven’t"),
    ("C", "Play it on a TV"),
    ("e", "Correct what it’s called"),
    ("K", "Never delete it by itself, or do"),
    ("O", "Open its folder"),
    ("d", "Delete it"),
    ("esc", "Back to all of them"),
];

const ALBUM_KEYS: &[Key] = &[
    ("enter", "Play from this song on"),
    ("s", "Shuffle, or in order"),
    ("R", "Over and over, or once"),
    ("x", "Stop"),
    ("y", "Lyrics"),
    ("M", "Try what’s missing again"),
    ("O", "Open its folder"),
    ("d", "Delete it"),
    ("esc", "Back; the music plays on"),
];

const LYRICS_KEYS: &[Key] = &[
    ("space", "Pause, or go on"),
    ("left right", "Back or on by 10 seconds"),
    ("-  +", "Quieter or louder"),
    (",  .", "The song before, or the next"),
    ("up down", "Go through the lyrics"),
    ("esc", "Close them; the music plays on"),
];

/// How many new videos are listed by themselves.
const NEW: usize = 5;

const NAME: usize = 0;
const KIND: usize = 1;
const YEAR: usize = 2;
const SEASON: usize = 3;
const EPISODE: usize = 4;
const SAVE: usize = 5;
const FILE: usize = 6;

/// A line of the list: what it's under, which thing, and which of its files
/// if it's about only one.
type Place = (&'static str, usize, Option<usize>);

#[derive(Default)]
pub struct Watch {
    items: Vec<Value>,
    /// What the daemon said at last; `None` until it has.
    known: Option<Result<(), String>>,
    places: Vec<Place>,
    cursor: usize,
    search: Search,
    part: Part,
    /// The one that's opened, by its ID, and the file that keys go to.
    open: Option<(String, usize)>,
    naming: Option<Naming>,
    lyrics: Option<Lyrics>,
}

/// Giving something another name.
struct Naming {
    form: Form,
    files: Value,
    one: bool,
    about: Vec<Line<'static>>,
}

/// Of one song.
struct Lyrics {
    job: String,
    file: String,
    /// When each is sung, if that's known.
    lines: Option<Vec<(Option<f64>, String)>>,
    /// Where one has gone to by hand.
    at: Option<usize>,
}

/// "[01:02.50]Words" by its times, of which there can be several.
fn lines(text: &str) -> Vec<(Option<f64>, String)> {
    let mut all = vec![];
    for line in text.lines() {
        let (mut rest, mut times) = (line.trim(), vec![]);
        while let Some((mark, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let Some((min, sec)) = mark.split_once(':') else { break };
            match (min.trim().parse::<f64>(), sec.trim().parse::<f64>()) {
                (Ok(m), Ok(s)) => times.push(Some(m * 60.0 + s)),
                // What it's called, or who wrote them.
                _ => times.push(None),
            }
            rest = after.trim_start();
        }
        match &times[..] {
            [] => all.push((None, rest.to_string())),
            marks => all.extend(marks.iter().filter(|t| t.is_some()).map(|t| (*t, rest.to_string()))),
        }
    }
    if all.iter().any(|(t, _)| t.is_some()) {
        all.retain(|(t, _)| t.is_some());
        all.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    }
    while all.last().is_some_and(|(_, s)| s.is_empty()) {
        all.pop();
    }
    all
}

fn is_sound(e: &Value) -> bool {
    crate::kinds::is_sound(&e.text("file"))
}

fn number(e: &Value) -> String {
    match (e.int("season"), e.int("episode")) {
        (0, 0) => String::new(),
        (0 | 1, n) => format!("E{n:02}"),
        (s, n) => format!("S{s:02} E{n:02}"),
    }
}

fn name(i: &Value) -> String {
    match i.int("year") {
        0 => i.text("title"),
        y if i["kind"] == "film" => format!("{} ({y})", i.text("title")),
        _ => i.text("title"),
    }
}

/// What one of its files is called by itself.
fn called(i: &Value, e: &Value) -> String {
    match &i.text("kind")[..] {
        "film" => name(i),
        "series" => {
            let ep = words::joined([number(e), e.text("name")]).replace(" · ", " ");
            format!("{}  {ep}", i.text("title")).trim_end().into()
        }
        _ => Some(e.text("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| sound::title(&e.text("file"))),
    }
}

fn begun(e: &Value) -> bool {
    e.number("at") > 0.0 && !e.is("seen") && !is_sound(e)
}

fn to_come(e: &Value) -> Option<String> {
    let left = e.number("length") - e.number("at");
    (begun(e) && left > 0.0).then(|| format!("{} left", words::length((left / 60.0).ceil() * 60.0)))
}

fn song(i: &Value, e: &Value) -> Song {
    Song { job: e.text("job"), file: e.text("file"), title: called(i, e) }
}

fn files(all: &[&Value]) -> Value {
    all.iter().map(|e| json!([e["job"], e["file"]])).collect()
}

fn change(what: Value, said: &'static str) -> Effect {
    Web::post("/api/library/do", what, move |m, r| {
        m.done(r, said);
        Some(Watch::look())
    })
}

/// The next one to watch: that which was begun, or the first after the last
/// one that's been seen.
fn next_of(i: &Value) -> Option<usize> {
    let all = i.all("entries");
    let after = all.iter().rposition(|e| e.is("seen")).map_or(0, |n| n + 1);
    all.iter()
        .position(begun)
        .or_else(|| (after..all.len()).chain(0..after).find(|n| !all[*n].is("seen")))
        .or((!all.is_empty()).then_some(0))
}

impl Watch {
    fn look() -> Effect {
        Web::get("/api/library", |m, r| {
            m.watch.heard(r);
            None
        })
    }

    pub fn heard(&mut self, r: Result<Value>) {
        match r {
            Ok(v) => {
                let on = self.places.get(self.cursor).map(|p| (p.0, self.items[p.1].text("id"), p.2));
                (self.items, self.known) = (v.all("items").to_vec(), Some(Ok(())));
                self.arrange();
                let same = |p: &Place| on.as_ref().is_some_and(|(under, id, _)| p.0 == *under && self.items[p.1]["id"] == id[..]);
                if let Some(at) = self.places.iter().position(same) {
                    self.cursor = at;
                }
                match &mut self.open {
                    Some((id, at)) => match self.items.iter().find(|i| i["id"] == id[..]) {
                        Some(i) => *at = (*at).min(i.all("entries").len().saturating_sub(1)),
                        None => self.open = None,
                    },
                    None => {}
                }
            }
            Err(e) => self.known = Some(Err(format!("{e:#}"))),
        }
    }

    fn arrange(&mut self) {
        let mut all: Vec<Place> = vec![];
        let found = |i: &Value| self.search.finds(&format!("{} {}", i.text("title"), i.text("by")));
        let items = || self.items.iter().enumerate().filter(|(_, i)| found(i));
        let searching = !self.search.query.is_empty();
        if matches!(self.part, Part::All | Part::Unfinished) && !searching {
            for (n, i) in items().filter(|(_, i)| i["kind"] != "music") {
                all.extend(i.all("entries").iter().enumerate().filter(|(_, e)| begun(e)).map(|(at, _)| ("Continue watching", n, Some(at))));
            }
        }
        if self.part == Part::All && !searching {
            let new = items().filter(|(_, i)| i["kind"] == "channel").filter_map(|(n, i)| {
                let all = i.all("entries");
                let at = all.iter().rposition(|e| !e.is("seen") && e.number("at") <= 0.0)?;
                Some(("New from who you follow", n, Some(at)))
            });
            all.extend(new.take(NEW));
        }
        for (part, kind, under) in [
            (Part::Films, "film", "Films"),
            (Part::Series, "series", "Series"),
            (Part::Music, "music", "Music"),
            (Part::Channels, "channel", "Channels"),
        ] {
            if self.part == Part::All || self.part == part {
                all.extend(items().filter(|(_, i)| i["kind"] == kind).map(|(n, _)| (under, n, None)));
            }
        }
        self.cursor = self.cursor.min(all.len().saturating_sub(1));
        self.places = all;
    }

    /// Opens one of them, as from a search, at one of its files.
    pub fn open(&mut self, id: &str, file: &str) {
        let at = self.items.iter().find(|i| i["id"] == *id).and_then(|i| i.all("entries").iter().position(|e| e["file"] == *file));
        (self.open, self.naming, self.lyrics) = (Some((id.into(), at.unwrap_or(0))), None, None);
    }

    /// The one that keys go to, and the file if it's about only one.
    fn current(&self) -> Option<(&Value, Option<usize>)> {
        match &self.open {
            Some((id, at)) => Some((self.items.iter().find(|i| i["id"] == id[..])?, Some(*at))),
            None => self.places.get(self.cursor).map(|(_, i, at)| (&self.items[*i], *at)),
        }
    }

    fn play(cx: &Context, i: &Value, at: usize) -> Next {
        let all = i.all("entries");
        let Some(e) = all.get(at) else { return Next::Stay };
        if is_sound(e) && sound::possible() {
            let songs: Vec<Song> = all.iter().filter(|e| is_sound(e)).map(|e| song(i, e)).collect();
            let at = all[..at].iter().filter(|e| is_sound(e)).count();
            return Next::run(Effect::then(move |m| m.sound.start(songs, at)));
        }
        let (job, file) = (e.text("job"), e.text("file"));
        let view = cx.jobs.iter().find(|v| v.job.id == job).cloned().map(Box::new);
        Next::Run("Starting the player…".into(), Effect::Film { view, job, file })
    }

    /// Shows what's sung in the song that plays.
    pub fn sing(&mut self, sound: &Sound) -> Option<Effect> {
        let s = sound.now()?;
        if self.lyrics.as_ref().is_some_and(|l| l.job == s.job && l.file == s.file) {
            return None;
        }
        let (job, file) = (s.job.clone(), s.file.clone());
        self.lyrics = Some(Lyrics { job: job.clone(), file: file.clone(), lines: None, at: None });
        let q = url::form_urlencoded::Serializer::new(String::new()).append_pair("file", &file).finish();
        Some(Web::get(format!("/api/jobs/{job}/lyrics?{q}"), move |m, r| {
            if let Some(l) = m.watch.lyrics.as_mut().filter(|l| l.job == job && l.file == file) {
                l.lines = Some(lines(&r.map(|v| v.text("text")).unwrap_or_default()));
            }
            None
        }))
    }

    /// Another song plays by now, or none.
    pub fn follow(&mut self, sound: &Sound) -> Option<Effect> {
        self.lyrics.as_ref()?;
        if sound.now().is_none() {
            self.lyrics = None;
            return None;
        }
        self.sing(sound)
    }

    fn lyrics_key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        let Some(l) = &mut self.lyrics else { return Next::Stay };
        let order = |what| Next::run(Effect::Sound(what));
        match plain(k) {
            KeyCode::Esc | KeyCode::Char('y') => self.lyrics = None,
            KeyCode::Char(' ') => return order(Do::Pause),
            KeyCode::Left => return order(Do::Skip(-10.0)),
            KeyCode::Right => return order(Do::Skip(10.0)),
            KeyCode::Char('-') => return order(Do::Volume((cx.sound.volume - 5.0).max(0.0))),
            KeyCode::Char('+' | '=') => return order(Do::Volume((cx.sound.volume + 5.0).min(100.0))),
            code => {
                let all = l.lines.as_deref().unwrap_or_default();
                let now = l.at.unwrap_or_else(|| sung(all, cx.sound.time).unwrap_or(0));
                l.at = moved(code, now, all.len(), cx.page()).or(l.at);
            }
        }
        Next::Stay
    }

    fn name_it(&mut self) {
        let Some((i, at)) = self.current() else { return };
        if !matches!(&i.text("kind")[..], "film" | "series" | "channel") {
            return;
        }
        let all: Vec<&Value> = i.all("entries").iter().collect();
        // A series is corrected as a whole from outside of it.
        let some = match at {
            Some(at) => all[at..=at].to_vec(),
            None => all,
        };
        let one = some.len() == 1;
        let digits = |n: i64| if n > 0 { n.to_string() } else { String::new() };
        let whole = |v: &str| {
            let fine = v.trim().is_empty() || v.trim().parse::<u16>().is_ok();
            if fine { Ok(()) } else { Err(anyhow::anyhow!("It’s a whole number.")) }
        };
        let e = some[0];
        let series = i["kind"] == "series";
        let mut form = Form::new(vec![
            Field::text("Name", &i.text("title")),
            Field::choice("It’s a", &["Film", "Series"]),
            Field::text("Year", &digits(i.int("year"))).empty("Unknown").check(whole),
            Field::text("Season", &digits(e.int("season"))).empty("1").check(whole),
            Field::text("Episode", &digits(e.int("episode"))).empty("Unknown").check(whole),
            Field::new("Save", super::form::Value::Button { main: true }),
            Field::new("Go by the file’s name", super::form::Value::Button { main: false }),
        ]);
        form.pick(KIND, series.into());
        let mut about = vec![fact(if one { "file" } else { "files" }, if one { e.text("file") } else { some.len().to_string() })];
        about.push(fact("size", format::bytes(some.iter().map(|e| e.int("size")).sum())));
        if one && e.number("length") > 0.0 {
            about.push(fact("length", words::length(e.number("length"))));
        }
        let mut n = Naming { form, files: files(&some), one, about };
        n.show();
        self.naming = Some(n);
    }

    fn naming_key(&mut self, k: KeyEvent) -> Next {
        let Some(n) = &mut self.naming else { return Next::Stay };
        match n.form.key(k) {
            Pressed::Close => self.naming = None,
            Pressed::Changed(KIND) => n.show(),
            Pressed::Go(what @ (SAVE | FILE)) => {
                let number = |at: usize| if n.form.fields[at].shown { n.form.text(at).trim().parse::<i64>().unwrap_or(0) } else { 0 };
                let title = n.form.text(NAME).trim().to_string();
                let body = if what == FILE {
                    json!({ "do": "name", "files": n.files })
                } else if title.is_empty() {
                    n.form.err = "It needs a name.".into();
                    return Next::Stay;
                } else {
                    let kind = if n.form.picked(KIND) == 1 { "series" } else { "film" };
                    json!({
                        "do": "name", "files": n.files, "kind": kind, "title": title, "year": number(YEAR),
                        "season": number(SEASON), "episode": number(EPISODE),
                    })
                };
                // It may be another one's now.
                self.naming = None;
                return Next::run(change(body, "Saved"));
            }
            _ => {}
        }
        Next::Stay
    }

    fn delete(i: &Value, at: Option<usize>) -> Next {
        let all = i.all("entries");
        let some = at.map_or(all, |at| &all[at..=at]);
        let size = format::bytes(some.iter().map(|e| e.int("size")).sum());
        let what = match at {
            Some(at) => format!("“{}”", called(i, &all[at])),
            None => format!("“{}”", name(i)),
        };
        let items: Vec<Value> = some.iter().map(|e| json!({ "job": e["job"], "files": [e["file"]] })).collect();
        let many = some.len() > 1;
        let line = match (bin_it::has_one(), many) {
            (true, false) => format!("{size} go to the {}.", bin_it::NAME),
            (true, true) => format!("All {}, {size}, go to the {}.", count(some.len(), "file"), bin_it::NAME),
            (_, false) => format!("{size}. This can’t be brought back."),
            (_, true) => format!("All {}, {size}. They can’t be brought back.", count(some.len(), "file")),
        };
        let yes = move |_: &mut Model, _| {
            Some(Web::post("/api/room", json!({ "items": items }), |m, r| {
                m.done(r, "Deleted");
                Some(Self::look())
            }))
        };
        Next::Pop(Pop::ask(format!("Delete {what}?"), line, "delete", yes).no("keep"))
    }

    /// The jobs that something's files are of.
    fn jobs(i: &Value) -> Vec<String> {
        let mut all: Vec<String> = i.all("entries").iter().map(|e| e.text("job")).collect();
        all.sort();
        all.dedup();
        all
    }

    /// What couldn't be had of an album, and why.
    fn missing(cx: &Context, i: &Value) -> Vec<(String, String)> {
        let jobs = Self::jobs(i);
        let of = cx.jobs.iter().filter(|v| jobs.contains(&v.job.id)).flat_map(|v| &v.job.options.missing);
        of.map(|m| (m.title.clone(), m.why.clone())).collect()
    }

    /// The keys that do something to what's under the cursor.
    fn act(&mut self, code: KeyCode, cx: &Context) -> Next {
        let Some((i, at)) = self.current() else { return Next::Stay };
        let all = i.all("entries");
        let e = at.or_else(|| next_of(i)).and_then(|at| all.get(at));
        match (code, e) {
            (KeyCode::Char('o'), _) => {
                // In a list of them it's this one's turn only from outside.
                let next = if self.open.is_some() && i["kind"] != "music" { next_of(i) } else { at.or_else(|| next_of(i)) };
                return next.map_or(Next::Stay, |at| Self::play(cx, i, at));
            }
            (KeyCode::Char('u'), _) if i["kind"] != "music" => {
                let some: Vec<&Value> = at.map_or(all.iter().collect(), |at| vec![&all[at]]);
                let on = !some.iter().all(|e| e.is("seen"));
                return Next::run(change(json!({ "do": "seen", "files": files(&some), "on": on }), ""));
            }
            (KeyCode::Char('K'), Some(e)) => {
                let on = !e.is("keep");
                let said = if on { "It’s never deleted by itself" } else { "It may be deleted by itself again" };
                return Next::run(change(json!({ "do": "keep", "files": files(&[e]), "on": on }), said));
            }
            (KeyCode::Char('C'), Some(e)) => {
                let (job, file, title) = (e.text("job"), e.text("file"), called(i, e));
                return Next::run(Effect::then(move |m| m.to_tv(job, Some(file), title)));
            }
            (KeyCode::Char('O'), Some(e)) => {
                let job = cx.jobs.iter().find(|v| v.job.id == e.text("job"));
                return job.map_or(Next::Stay, |v| Next::run(Effect::ShowFolder(Box::new(v.job.clone()))));
            }
            (KeyCode::Char('e'), _) => self.name_it(),
            (KeyCode::Char('d' | 'D'), _) => return Self::delete(i, at),
            (KeyCode::Char('M'), _) => {
                let missing = |id: &String| cx.jobs.iter().any(|v| v.job.id == *id && !v.job.options.missing.is_empty());
                let ids: Vec<String> = Self::jobs(i).into_iter().filter(missing).collect();
                if !ids.is_empty() {
                    let body = json!({ "ids": ids, "action": "retry-missing" });
                    return Next::run(Web::post("/api/jobs/action", body, |m, r| m.acted(r, "Trying them again")));
                }
            }
            (KeyCode::Char('y'), _) if cx.sound.now().is_some() => return Next::run(Effect::then(|m| m.watch.sing(&m.sound))),
            (KeyCode::Char('y'), _) => return Next::Say("No song plays now.".into()),
            (KeyCode::Char('r'), _) => return Next::run(Self::look()),
            _ => {}
        }
        Next::Stay
    }

    fn one_key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        let (Some((i, _)), Some((_, at))) = (self.current(), &self.open) else {
            if k.code == KeyCode::Esc {
                self.open = None;
            }
            return Next::Stay;
        };
        let (len, at, music) = (i.all("entries").len(), *at, i["kind"] == "music");
        match plain(k) {
            KeyCode::Esc | KeyCode::Left => self.open = None,
            KeyCode::Enter => return Self::play(cx, i, at),
            KeyCode::Char('s') if music => {
                return Next::run(Effect::then(|m| {
                    m.sound.shuffle();
                    None
                }));
            }
            KeyCode::Char('R') if music => {
                return Next::run(Effect::then(|m| {
                    m.sound.over_again = !m.sound.over_again;
                    None
                }));
            }
            KeyCode::Char('x') if cx.sound.now().is_some() => return Next::run(Effect::then(|m| Some(m.sound.stop()))),
            code => match moved(code, at, len, cx.page()) {
                Some(to) => self.open = self.open.take().map(|(id, _)| (id, to)),
                None => return self.act(code, cx),
            },
        }
        Next::Stay
    }

    fn draw_all(&self, page: &mut Page, cx: &Context) {
        page.title("Watch", sort::said(self.part.name(), None, false).unwrap_or_default());
        page.keys(&[
            ("enter", "open"),
            ("o", "play"),
            ("F", "show only"),
            ("u", "mark watched"),
            ("m", "menu"),
            ("/", "search"),
            ("?", "help"),
            ("q", "quit"),
        ]);
        if let Some(Err(e)) = &self.known {
            page.note(super::paint::BAD, e);
        }
        if let Some(row) = self.search.row(page.inner()) {
            page.row(row);
        }
        if self.places.is_empty() {
            return page.text(match (&self.known, &self.search.query[..]) {
                (None, _) => "Opening…".into(),
                (_, q) if !q.is_empty() => format!("Nothing here is called “{q}”."),
                _ if self.part != Part::All => "There’s none of that now. F shows others.".into(),
                _ => "Films, series and music show here by their names, once you’ve downloaded some.".to_string(),
            });
        }
        if let Some((i, at)) = self.current() {
            page.aside("Chosen", self.about(i, at));
        }
        let under = |n: usize| self.places[n].0;
        let first = |n: usize| n == 0 || under(n) != under(n - 1);
        let above = |n: usize| if first(n) { 1 + usize::from(n > 0) } else { 0 };
        let (wide, narrow) = (page.inner(), page.narrow());
        page.list(
            self.places.len(),
            self.cursor,
            |n| above(n) + 1,
            |n| {
                let mut rows = vec![];
                if first(n) {
                    rows.extend((n > 0).then(Row::default));
                    rows.push(Line::from(dim(under(n))).into());
                }
                let (_, i, at) = self.places[n];
                rows.push(self.line(cx, &self.items[i], at, n == self.cursor, wide, narrow));
                rows
            },
        );
    }

    /// One of the list.
    fn line(&self, cx: &Context, i: &Value, at: Option<usize>, here: bool, wide: usize, narrow: bool) -> Row {
        let all = i.all("entries");
        let title = if i["kind"] == "channel" && at.is_some() {
            called(i, &all[at.unwrap_or(0)])
        } else {
            at.map_or_else(|| name(i), |at| called(i, &all[at]))
        };
        let title = if here { bold(title) } else { title.into() };
        let mut left = vec![title];
        // Something that wasn't finished, or is new.
        if let Some(at) = at {
            let e = &all[at];
            if i["kind"] == "channel" {
                left.push(dim(format!("  {}", i.text("title"))));
            }
            if begun(e) && e.number("length") > 0.0 {
                let bar = Bar::to(e.number("at") / e.number("length"));
                return Row::new("".into(), left, soft(to_come(e).unwrap_or_default())).bar(bar).here(here);
            }
            let long = if e.number("length") > 0.0 { words::length(e.number("length")) } else { format::bytes(e.int("size")) };
            return Row::new(dot(), left, soft(long)).here(here);
        }
        let plays = cx.sound.now().is_some_and(|s| all.iter().any(|e| e["job"] == s.job[..] && e["file"] == s.file[..]));
        let seen = all.iter().filter(|e| e.is("seen")).count();
        let music = i["kind"] == "music";
        let mark = match () {
            () if plays => colored(WATER, "♪"),
            () if seen == all.len() && !music => tick(true),
            () => "".into(),
        };
        let seasons = {
            let mut all: Vec<i64> = all.iter().map(|e| e.int("season").max(1)).collect();
            all.sort();
            all.dedup();
            all.len()
        };
        let long: f64 = all.iter().map(|e| e.number("length")).sum();
        let (what, state) = match &i.text("kind")[..] {
            "series" => (count(seasons, "season"), format!("{seen} of {} watched", all.len())),
            "channel" => {
                (count(all.len(), "video"), if seen < all.len() { format!("{} to watch", all.len() - seen) } else { "watched".into() })
            }
            "music" => (
                if all.len() > 1 {
                    count(all.len(), "song")
                } else if long > 0.0 {
                    clock(long)
                } else {
                    String::new()
                },
                i.text("by"),
            ),
            _ => (
                if long > 0.0 { words::length(long) } else { format::bytes(all.iter().map(|e| e.int("size")).sum()) },
                if seen == all.len() { "watched".into() } else { String::new() },
            ),
        };
        if narrow {
            return Row::new(mark, left, soft(what)).here(here);
        }
        let cells = vec![Cell::to(wide.saturating_sub(20), soft(what)), Cell::from(wide.saturating_sub(17), soft(cut(&state, 17)))];
        Row { mark: Some(mark), left, cells, here, ..Default::default() }
    }

    fn about(&self, i: &Value, at: Option<usize>) -> Vec<Line<'static>> {
        let all = i.all("entries");
        let mut lines = vec![bold(at.map_or_else(|| name(i), |at| called(i, &all[at]))).into()];
        let some = at.map_or(all, |at| &all[at..=at]);
        if let Some(e) = at.and_then(|at| all.get(at)) {
            if begun(e) && e.number("length") > 0.0 {
                lines.push(fact("seen", format!("{} of {}", clock(e.number("at")), clock(e.number("length")))));
            } else if e.number("length") > 0.0 {
                lines.push(fact("length", words::length(e.number("length"))));
            }
        }
        lines.push(fact("size", format::bytes(some.iter().map(|e| e.int("size")).sum())));
        if i["found"].is_object() {
            lines.push(fact("known as", i["found"].text("title")));
        }
        if some.iter().any(|e| e.is("keep")) {
            lines.push(fact("kept", "never deleted by itself"));
        }
        lines
    }

    fn draw_one(&self, page: &mut Page, cx: &Context, i: &Value, at: usize) {
        let all = i.all("entries");
        let series = i["kind"] == "series";
        if i["kind"] == "music" {
            return self.draw_album(page, cx, i, at);
        }
        let seen = all.iter().filter(|e| e.is("seen")).count();
        page.title(name(i), format!("{seen} of {} watched", all.len()));
        page.keys(&[
            ("enter", "play"),
            ("o", "play the next"),
            ("u", "mark watched"),
            ("C", "on a TV"),
            ("e", "correct name"),
            ("?", "help"),
            ("esc", "back"),
        ]);
        page.aside("Chosen", self.about(i, Some(at)));
        let season = |n: usize| all[n].int("season").max(1);
        let first = |n: usize| series && (n == 0 || season(n) != season(n - 1));
        let above = |n: usize| if first(n) { 1 + usize::from(n > 0) } else { 0 };
        page.list(
            all.len(),
            at,
            |n| above(n) + 1,
            |n| {
                let mut rows = vec![];
                if first(n) {
                    rows.extend((n > 0).then(Row::default));
                    rows.push(Line::from(dim(format!("Season {}", season(n)))).into());
                }
                let e = &all[n];
                let label = if series { format!("E{:02}  {}", e.int("episode"), e.text("name")) } else { called(i, e) };
                let left = vec![if n == at { bold(label) } else { label.into() }];
                let mark = if e.is("seen") { tick(true) } else { "".into() };
                let long = if e.number("length") > 0.0 { words::length(e.number("length")) } else { format::bytes(e.int("size")) };
                rows.push(match to_come(e) {
                    Some(left_of_it) => {
                        Row::new(mark, left, soft(left_of_it)).bar(Bar::to(e.number("at") / e.number("length"))).here(n == at)
                    }
                    None => Row {
                        mark: Some(mark),
                        left,
                        columns: vec![soft(long), soft(if e.is("seen") { "watched" } else { "" })],
                        here: n == at,
                        ..Default::default()
                    },
                });
                rows
            },
        );
    }

    fn draw_album(&self, page: &mut Page, cx: &Context, i: &Value, at: usize) {
        let all = i.all("entries");
        let sound = cx.sound;
        let ways = match (sound.shuffled, sound.over_again) {
            (true, true) => "shuffled, over and over",
            (true, _) => "shuffled",
            (_, true) => "over and over",
            _ => "",
        };
        page.title(words::joined([i.text("title"), i.text("by")]), ways);
        page.keys(&[
            ("enter", "play"),
            ("s", if sound.shuffled { "in order" } else { "shuffle" }),
            ("R", "repeat"),
            ("y", "lyrics"),
            ("O", "open folder"),
            ("?", "help"),
            ("esc", "back"),
        ]);
        let missing = Self::missing(cx, i);
        let mut about = vec![];
        if let Some(v) = all.first().and_then(|e| cx.jobs.iter().find(|v| v.job.id == e.text("job"))) {
            about.push(fact("saved", words::folder(&v.job)));
        }
        about.push(fact("songs", format!("{}, {}", all.len(), format::bytes(all.iter().map(|e| e.int("size")).sum()))));
        let long: f64 = all.iter().map(|e| e.number("length")).sum();
        if long > 0.0 {
            about.push(fact("length", words::length(long)));
        }
        if !missing.is_empty() {
            about.push(Line::from(colored(PAUSED, format!("{} missing. M tries again.", count(missing.len(), "song")))));
        }
        page.aside("Album", about);
        let digits = all.len().to_string().len();
        page.list(
            all.len() + missing.len(),
            at,
            |_| 1,
            |n| {
                let Some(e) = all.get(n) else {
                    let (title, why) = &missing[n - all.len()];
                    return vec![Row::new(colored(PAUSED, "!"), vec![soft(title.clone())], soft(cut(why, 40)))];
                };
                let plays = sound.plays(&e.text("job"), &e.text("file"));
                let mark = if plays { colored(WATER, if sound.paused { "‖" } else { "♪" }) } else { "".into() };
                let title = called(i, e);
                let title = if n == at || plays { bold(title) } else { title.into() };
                let long = if e.number("length") > 0.0 { clock(e.number("length")) } else { format::bytes(e.int("size")) };
                // Cut from its end, and never the number.
                let left = vec![Span::from(format!("{:>digits$}  {}", n + 1, title.content)).style(title.style)];
                vec![Row::new(mark, left, soft(long)).here(n == at)]
            },
        );
    }

    fn draw_lyrics(page: &mut Page, cx: &Context, l: &Lyrics) {
        let sound = cx.sound;
        page.title(sound.now().map(|s| s.title.clone()).unwrap_or_default(), if sound.paused { "paused" } else { "" });
        page.keys(&[
            ("space", if sound.paused { "go on" } else { "pause" }),
            (", .", "previous, next"),
            ("left right", "10 s"),
            ("- +", "volume"),
            ("?", "help"),
            ("esc", "close"),
        ]);
        let next = sound.songs.iter().skip(sound.at + 1).take(4).map(|s| Line::from(s.title.clone())).collect::<Vec<_>>();
        page.aside("Next songs", if next.is_empty() { vec![dim("This is the last one.").into()] } else { next });
        let all = match &l.lines {
            None => return page.text("Opening…"),
            Some(all) if all.is_empty() => {
                return page.text("There are no lyrics with this song. godl saves them with new ones if you switch on “Save lyrics with songs” in Settings.");
            }
            Some(all) => all,
        };
        let now = sung(all, sound.time);
        let at = l.at.or(now).unwrap_or(0).min(all.len() - 1);
        page.list(
            all.len(),
            at,
            |_| 1,
            |n| {
                let line = all[n].1.clone();
                let lit = now == Some(n);
                let span = if lit {
                    bold(line).style(bold("").style.fg(WATER))
                } else if now.is_some() {
                    soft(line)
                } else {
                    line.into()
                };
                vec![Row { left: vec![span], here: l.at == Some(n), ..Default::default() }]
            },
        );
    }
}

/// The line that's being sung.
fn sung(all: &[(Option<f64>, String)], time: f64) -> Option<usize> {
    all.iter().rposition(|(t, _)| t.is_some_and(|t| t <= time + 0.2))
}

impl Naming {
    fn show(&mut self) {
        let series = self.form.picked(KIND) == 1;
        for field in [SEASON, EPISODE] {
            self.form.fields[field].shown = self.one && series;
        }
        self.form.fields[YEAR].shown = true;
    }
}

impl Screen for Watch {
    fn enter(&mut self, cx: &Context) -> Option<Effect> {
        if self.known.is_none() {
            self.part = Kept::read(cx.book).library;
        }
        Some(Self::look())
    }

    fn changed(&mut self, _: &Also) -> Option<Effect> {
        // Asked for when it's first opened.
        self.known.is_some().then(Self::look)
    }

    fn typing(&self) -> bool {
        match &self.naming {
            Some(n) => n.form.typing(),
            None => self.lyrics.is_none() && self.open.is_none() && self.search.typing(),
        }
    }

    fn busy(&self) -> bool {
        self.naming.is_some()
    }

    fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        if self.naming.is_some() {
            return self.naming_key(k);
        }
        if self.lyrics.is_some() {
            return self.lyrics_key(k, cx);
        }
        if self.open.is_some() {
            return self.one_key(k, cx);
        }
        if self.search.key(k) {
            self.cursor = 0;
            self.arrange();
            return Next::Stay;
        }
        match plain(k) {
            KeyCode::Enter | KeyCode::Right => {
                let Some((i, at)) = self.current() else { return Next::Stay };
                // What's begun or new goes on at once, and so does a film.
                match (at, i.all("entries").len()) {
                    (Some(at), _) => return Self::play(cx, i, at),
                    (None, 1) if i["kind"] != "series" => return Self::play(cx, i, 0),
                    _ => self.open = Some((i.text("id"), if i["kind"] == "music" { 0 } else { next_of(i).unwrap_or(0) })),
                }
            }
            KeyCode::Char('/') => self.search.begin(),
            KeyCode::Char('F') => {
                self.part = self.part.next();
                let part = self.part;
                Kept::change(cx.book, |k| k.library = part);
                self.cursor = 0;
                self.arrange();
            }
            code => match moved(code, self.cursor, self.places.len(), cx.page()) {
                Some(to) => self.cursor = to,
                None => return self.act(code, cx),
            },
        }
        Next::Stay
    }

    fn draw(&self, page: &mut Page, cx: &Context) {
        match (&self.lyrics, &self.open, self.current()) {
            (Some(l), ..) => Self::draw_lyrics(page, cx, l),
            (_, Some((_, at)), Some((i, _))) => self.draw_one(page, cx, i, *at),
            (_, Some(_), None) => page.text("Opening…"),
            _ => self.draw_all(page, cx),
        }
        if let Some(n) = &self.naming {
            page.aside(if n.one { "The file" } else { "The files" }, n.about.clone());
            page.popup(if n.one { "What is it?" } else { "What are they?" }, "");
            page.keys(&[("enter", "change"), ("left right", "pick"), ("tab", "next"), ("esc", "back")]);
            n.form.draw(page);
        }
    }

    fn help(&self) -> &'static [Key] {
        match self.current() {
            _ if self.lyrics.is_some() => LYRICS_KEYS,
            Some((i, _)) if self.open.is_some() => {
                if i["kind"] == "music" {
                    ALBUM_KEYS
                } else {
                    ONE_KEYS
                }
            }
            _ => KEYS,
        }
    }

    fn menu(&self, cx: &Context) -> Option<(String, Vec<Item>)> {
        if self.naming.is_some() || self.lyrics.is_some() {
            return None;
        }
        let (i, at) = self.current()?;
        let all = i.all("entries");
        let key = KeyCode::Char;
        let music = i["kind"] == "music";
        let mut items = vec![Item::press(key('o'), if music { "Listen" } else { "Watch" })];
        if !music {
            items.push(Item::press(key('C'), "Play on a TV"));
            let seen = at.map_or_else(|| all.iter().all(|e| e.is("seen")), |at| all[at].is("seen"));
            items.push(Item::press(key('u'), if seen { "I haven’t watched it" } else { "I’ve watched it" }));
            items.push(Item::press(key('e'), "Correct what it’s called"));
            if let Some(e) = at.and_then(|at| all.get(at)) {
                items.push(Item::press(key('K'), if e.is("keep") { "May be deleted by itself" } else { "Never delete it by itself" }));
            }
        } else if !Self::missing(cx, i).is_empty() {
            items.push(Item::press(key('M'), "Try what’s missing again"));
        }
        items.extend([Item::press(key('O'), "Open its folder"), Item::press(key('d'), "Delete")]);
        Some((at.map_or_else(|| name(i), |at| called(i, &all[at])), items))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lyrics_by_their_times() {
        let all = lines("[ti:A song]\n[00:12.50]First\n[00:20.00][01:00.00]Again\n\n[00:30.5]Last\n");
        let said: Vec<_> = all.iter().map(|(t, s)| (t.unwrap(), &s[..])).collect();
        assert_eq!(said, [(12.5, "First"), (20.0, "Again"), (30.5, "Last"), (60.0, "Again")]);
        assert_eq!((sung(&all, 5.0), sung(&all, 21.0), sung(&all, 99.0)), (None, Some(1), Some(3)));
        assert_eq!(lines("Only\n[Chorus]\nwords\n"), [(None, "Only".into()), (None, "[Chorus]".into()), (None, "words".into())]);
    }

    #[test]
    fn the_next_episode() {
        let of = |all: &[(bool, f64)]| {
            let all: Vec<Value> = all.iter().map(|(seen, at)| json!({ "file": "a.mkv", "seen": seen, "at": at })).collect();
            next_of(&json!({ "entries": all }))
        };
        assert_eq!(of(&[(true, 0.0), (false, 0.0), (false, 0.0)]), Some(1));
        assert_eq!(of(&[(true, 0.0), (false, 0.0), (false, 9.0)]), Some(2), "that which was begun");
        assert_eq!(of(&[(false, 0.0), (true, 0.0)]), Some(0));
        assert_eq!((of(&[(true, 0.0)]), of(&[])), (Some(0), None));
    }
}
