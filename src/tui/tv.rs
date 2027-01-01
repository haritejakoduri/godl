//! TV channels from the lists of one's provider: what's on now, what comes
//! next, and recording it.

use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, Local, NaiveTime, TimeZone};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::Line;
use serde_json::{Value, json};
use url::form_urlencoded::Serializer;

use super::{
    effects::{Effect, Web},
    form::{self, Field, Form, Pressed},
    input::Search,
    list::fact,
    model::{Context, Model, Next, Screen, plain},
    page::{Bar, Cell, Key, Page, Row, bad, bold, colored, cut, dim, moved, soft, tick},
    paint::{BAD, LIVE, SOFT},
    pop::{Item, Pop},
    times::{self, clock},
    value::Get,
    words::{self, count},
};
use crate::{format, mpv, paths, store::JobStatus};

const KEYS: &[Key] = &[
    ("enter", "Watch it"),
    ("right", "What’s on there today"),
    ("R", "Record it, or stop recording"),
    ("*", "Make it a favourite, or not"),
    ("F", "Favourites, all of them, then each group"),
    ("/", "Search by name"),
    ("a", "Add a list of channels"),
    ("L", "Your lists: look again, rename, remove"),
];

const GUIDE_KEYS: &[Key] = &[
    ("enter", "Watch the channel"),
    ("R", "Record this programme"),
    ("left right", "The day before, or the next"),
    ("esc", "Back to the channels"),
];

const LISTS_KEYS: &[Key] =
    &[("r", "Look again what’s in it"), ("e", "Rename it"), ("d", "Remove it"), ("a", "Add another one"), ("esc", "Back to the channels")];

/// How many channels are asked for at a time.
const MORE: usize = 200;
/// What's on is asked again so often, and sooner while a list is read.
const AGAIN: Duration = Duration::from_secs(60);
const SOON: Duration = Duration::from_secs(2);
/// A search waits this long for the next letter.
const TYPING: Duration = Duration::from_millis(250);

const KIND: usize = 0;
const ADDRESS: usize = 1;
const FILE: usize = 2;
const USER: usize = 3;
const PASSWORD: usize = 4;
const NAME: usize = 5;
const GUIDE: usize = 6;
const GO: usize = 7;

/// Which channels are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Part {
    /// The favourites, if there are any.
    #[default]
    First,
    Starred,
    All,
    /// By its place among them.
    Group(usize),
}

#[derive(Default)]
pub struct Tv {
    about: Value,
    /// What the daemon said at last; `None` until it has.
    known: Option<Result<(), String>>,
    channels: Vec<Value>,
    total: usize,
    /// Goes up with every question, so that only the last one's answer counts.
    asked: u64,
    /// More are on their way.
    more: bool,
    /// It's asked again by itself already.
    watching: bool,
    cursor: usize,
    search: Search,
    part: Part,
    day: Option<Day>,
    lists: Option<usize>,
    form: Option<Adding>,
}

/// One channel's programmes of a day.
struct Day {
    channel: Value,
    /// How many days from today.
    from: i64,
    shows: Option<Vec<Value>>,
    cursor: usize,
}

struct Adding {
    form: Form,
    busy: bool,
}

fn now() -> i64 {
    Local::now().timestamp()
}

fn at(t: i64) -> String {
    let t: DateTime<Local> = Local.timestamp_opt(t, 0).single().unwrap_or_default();
    clock(i64::from(t.format("%H").to_string().parse::<i32>().unwrap_or(0)) * 60 + t.format("%M").to_string().parse::<i64>().unwrap_or(0))
}

/// What's on, if the guide says.
fn on(c: &Value) -> Option<&Value> {
    c.all("shows").iter().find(|s| s.int("start") <= now() && s.int("end") > now())
}

fn minutes(s: &Value) -> String {
    words::length(((s.int("end") - s.int("start")) / 60 * 60) as f64)
}

fn play(id: i64) -> Next {
    let open = Web::get(format!("/own/channel/{id}"), |m, r| match r {
        Ok(v) => {
            let (name, url) = (v.text("name"), v.text("url"));
            let headers: Vec<String> = v.all("headers").iter().filter_map(|h| h.as_str().map(str::to_string)).collect();
            let said = format!("Playing {name}");
            Some(Effect::work(
                move || mpv::play_channel(&name, &url, &headers),
                move |m, r| {
                    match r {
                        Ok(()) => m.say(said),
                        Err(e) => m.fail(&e),
                    }
                    None
                },
            ))
        }
        Err(e) => {
            m.fail(&e);
            None
        }
    });
    Next::Run("Starting the player…".into(), open)
}

impl Tv {
    /// Asks what lists there are, and what's recorded.
    fn look() -> Effect {
        Web::get("/api/tv", |m, r| m.tv.heard(r))
    }

    fn heard(&mut self, r: Result<Value>) -> Option<Effect> {
        match r {
            Ok(v) => {
                let read = |v: &Value| (v.int("total"), v.all("lists").iter().map(|l| l.int("updated")).collect::<Vec<_>>());
                let new = self.known.is_none() || read(&v) != read(&self.about);
                (self.about, self.known) = (v, Some(Ok(())));
                if let Part::Group(n) = self.part
                    && n >= self.about.all("groups").len()
                {
                    self.part = Part::First;
                }
                new.then(|| self.ask(Duration::ZERO, 0))
            }
            Err(e) => {
                self.known = Some(Err(format!("{e:#}")));
                None
            }
        }
    }

    /// Asks again by itself for as long as the section is open.
    fn keep_on(&mut self) -> Option<Effect> {
        if std::mem::replace(&mut self.watching, true) {
            return None;
        }
        let soon = self.about.all("lists").iter().any(|l| !l.text("busy").is_empty());
        let again = Web::new("GET", "/api/tv", Value::Null, |m, r| {
            m.tv.watching = false;
            if m.section != super::model::Section::Tv {
                return None;
            }
            let heard = m.tv.heard(r);
            // What's on may be another programme by now.
            let fresh = heard.is_none().then(|| m.tv.refresh());
            Effect::all(heard.into_iter().chain(fresh).chain(m.tv.keep_on()).collect())
        });
        Some(again.after(if soon { SOON } else { AGAIN }).into())
    }

    fn starred(&self) -> bool {
        self.part == Part::Starred || (self.part == Part::First && self.about.int("starred") > 0)
    }

    fn query(&self) -> Serializer<'static, String> {
        let mut q = Serializer::new(String::new());
        q.append_pair("q", self.search.query.trim());
        // A search goes through all of them.
        if self.search.query.is_empty() {
            match self.part {
                Part::Group(n) => drop(q.append_pair("group", self.about["groups"][n][0].as_str().unwrap_or_default())),
                _ if self.starred() => drop(q.append_pair("starred", "1")),
                _ => {}
            }
        }
        q
    }

    /// Asks for the channels from `skip` on.
    fn ask(&mut self, after: Duration, skip: usize) -> Effect {
        self.asked += 1;
        self.more = true;
        let (asked, n) = (self.asked, if skip == 0 { self.channels.len().max(MORE).min(500) } else { MORE });
        let q = self.query().append_pair("skip", &skip.to_string()).append_pair("n", &n.to_string()).finish();
        let then = move |m: &mut Model, r: Result<Value>| {
            let tv = &mut m.tv;
            if tv.asked != asked {
                return None;
            }
            tv.more = false;
            match r {
                Ok(v) => {
                    tv.channels.truncate(skip);
                    tv.channels.extend(v.all("channels").iter().cloned());
                    tv.total = v.int("total") as usize;
                    tv.cursor = tv.cursor.min(tv.channels.len().saturating_sub(1));
                }
                Err(e) => m.fail(&e),
            }
            None
        };
        Web::new("GET", format!("/api/tv/channels?{q}"), Value::Null, then).after(after).into()
    }

    fn refresh(&mut self) -> Effect {
        self.ask(Duration::ZERO, 0)
    }

    /// Shows another part of them, from the top.
    fn show(&mut self, part: Part) -> Next {
        (self.part, self.cursor) = (part, 0);
        self.channels.clear();
        Next::run(self.refresh())
    }

    /// Opens one channel's programmes, as from a search.
    pub fn open(&mut self, id: i64) -> Effect {
        (self.form, self.lists) = (None, None);
        Web::get(format!("/api/tv/channels/{id}"), move |m, r| match r {
            Ok(c) => Some(m.tv.open_day(c, 0)),
            Err(e) => {
                m.fail(&e);
                None
            }
        })
    }

    fn open_day(&mut self, channel: Value, from: i64) -> Effect {
        let day = Local::now().date_naive() + chrono::Duration::days(from);
        let begin = day.and_time(NaiveTime::MIN).and_local_timezone(Local).earliest().map_or_else(now, |t| t.timestamp());
        let id = channel.int("id");
        let q = Serializer::new(String::new())
            .append_pair("q", &channel.text("name"))
            .append_pair("from", &begin.to_string())
            .append_pair("hours", "24")
            .append_pair("n", "500")
            .finish();
        self.day = Some(Day { channel, from, shows: None, cursor: 0 });
        Web::get(format!("/api/tv/channels?{q}"), move |m, r| {
            let Some(d) = m.tv.day.as_mut().filter(|d| d.from == from && d.channel.int("id") == id) else { return None };
            match r {
                Ok(v) => {
                    let found = v.all("channels").iter().find(|c| c.int("id") == id).map(|c| c.all("shows").to_vec()).unwrap_or_default();
                    d.cursor = found.iter().position(|s| s.int("end") > now()).unwrap_or(0);
                    d.shows = Some(found);
                }
                Err(e) => m.fail(&e),
            }
            None
        })
    }

    /// The job that records this channel now.
    fn recording(&self, id: i64) -> Option<String> {
        self.about["recording"][id.to_string()].as_str().map(str::to_string)
    }

    /// The one that's going to record this programme.
    fn planned(&self, id: i64, start: i64) -> Option<String> {
        self.about.all("planned").iter().find(|p| p.int("channel") == id && p.int("start") == start).map(|p| p.text("job"))
    }

    fn record(&self, c: &Value, what: Option<&Value>, until: Option<i64>, title: &str) -> Effect {
        let id = c.int("id");
        let body = match (what, until) {
            (Some(s), _) => json!({ "channel": id, "from": s["start"], "until": s["end"], "title": s["title"] }),
            (_, Some(until)) => json!({ "channel": id, "from": 0, "until": until, "title": title }),
            _ => json!({ "channel": id }),
        };
        let later = what.filter(|s| s.int("start") > now()).map(|s| at(s.int("start")));
        Web::post("/api/tv/record", body, move |m, r| {
            let said = later.map_or("Recording. It’s under Downloads".into(), |t| format!("It will be recorded at {t}"));
            m.done(r, &said);
            Some(Self::look())
        })
    }

    fn ask_record(&self, c: &Value) -> Next {
        let id = c.int("id");
        if let Some(job) = self.recording(id) {
            let yes = move |_: &mut Model, _| Some(stop(job, "pause", "Recorded. It’s under Downloads"));
            let line = "What there is by now is kept.";
            return Next::Pop(Pop::ask(format!("Stop recording {}?", c.text("name")), line, "stop", yes).no("go on"));
        }
        let mut items = vec![];
        for (n, s) in c.all("shows").iter().filter(|s| s.int("end") > now()).take(2).enumerate() {
            let start = s.int("start");
            let when =
                if start <= now() { format!("now, until {}", at(s.int("end"))) } else { format!("{} to {}", at(start), at(s.int("end"))) };
            let (c, one) = (c.clone(), s.clone());
            let key = KeyCode::Char(char::from(b'1' + n as u8));
            items.push(Item::new(key, cut(&s.text("title"), 36), move |m, _| Some(m.tv.record(&c, Some(&one), None, ""))).beside(when));
        }
        let it = c.clone();
        items.push(Item::new(KeyCode::Char('u'), "From now until I stop it", move |m, _| Some(m.tv.record(&it, None, None, ""))));
        let it = c.clone();
        items.push(Item::new(KeyCode::Char('t'), "From now until a time…", move |m, _| {
            let line = "Such as 10:30 PM or 22:30.";
            m.pop = Some(Pop::field("Record until", line, "", "record", move |m, said| match times::minute(said.text.trim()) {
                Ok(t) => Some(m.tv.record(&it, None, Some(times::next(t, Local::now()).timestamp()), "")),
                Err(e) => {
                    m.fail(&e);
                    None
                }
            }));
            None
        }));
        Next::Pop(Pop::menu(format!("Record on {}", c.text("name")), items))
    }

    fn add(&mut self) {
        let form = Form::new(vec![
            Field::choice("It’s a", &["Link", "File", "Login"]),
            Field::text("Playlist link", "").empty("https://…, ending in .m3u or .m3u8"),
            Field::text("File", "").empty("An .m3u file on this computer"),
            Field::text("Username", ""),
            Field::new("Password", form::Value::Secret(String::new())),
            Field::text("Name", "").empty("What the list says"),
            Field::text("Programme guide", "").empty("From the list"),
            Field::new("Add channels", form::Value::Button { main: true }),
        ]);
        let mut a = Adding { form, busy: false };
        a.show();
        self.form = Some(a);
    }

    fn form_key(&mut self, k: KeyEvent) -> Next {
        let Some(a) = &mut self.form else { return Next::Stay };
        if a.busy {
            return Next::Stay;
        }
        match a.form.key(k) {
            Pressed::Close => {
                self.form = None;
                // There's nothing behind it yet.
                if self.about.all("lists").is_empty() {
                    return Next::Show(super::model::Section::Downloads);
                }
            }
            Pressed::Changed(KIND) => a.show(),
            Pressed::Go(GO) => match a.send() {
                Ok(w) => {
                    (a.busy, a.form.err) = (true, String::new());
                    return Next::run(w);
                }
                Err(e) => a.form.err = format!("{e:#}"),
            },
            _ => {}
        }
        Next::Stay
    }

    fn day_key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        let Some(d) = &mut self.day else { return Next::Stay };
        let (len, channel, from) = (d.shows.as_ref().map_or(0, Vec::len), d.channel.clone(), d.from);
        match plain(k) {
            KeyCode::Esc => self.day = None,
            KeyCode::Enter | KeyCode::Char('o') => return play(channel.int("id")),
            // The guide keeps what has been for a while only.
            KeyCode::Left if from > -1 => return Next::run(self.open_day(channel, from - 1)),
            KeyCode::Right if from < 7 => return Next::run(self.open_day(channel, from + 1)),
            KeyCode::Char('R') => {
                let Some(s) = d.shows.as_ref().and_then(|s| s.get(d.cursor)).cloned() else { return self.ask_record(&channel) };
                let (id, start) = (channel.int("id"), s.int("start"));
                if s.int("end") <= now() {
                    return Next::Say("That’s over already.".into());
                }
                if start <= now() && self.recording(id).is_some() {
                    return self.ask_record(&channel);
                }
                if let Some(job) = self.planned(id, start) {
                    return Next::run(stop(job, "remove", "It won’t be recorded"));
                }
                return Next::run(self.record(&channel, Some(&s), None, ""));
            }
            code => d.cursor = moved(code, d.cursor, len, cx.page()).unwrap_or(d.cursor),
        }
        Next::Stay
    }

    fn lists_key(&mut self, k: KeyEvent) -> Next {
        let all = self.about.all("lists");
        let at = self.lists.unwrap_or(0).min(all.len().saturating_sub(1));
        let Some(l) = all.get(at).cloned() else {
            self.lists = None;
            return Next::Stay;
        };
        let id = l.int("id");
        let then = |said: &'static str| {
            move |m: &mut Model, r: Result<Value>| {
                m.done(r, said);
                m.tv.known = None;
                Some(Self::look())
            }
        };
        match plain(k) {
            KeyCode::Esc => self.lists = None,
            KeyCode::Char('a' | 'n') => self.add(),
            KeyCode::Char('r') => return Next::run(Web::post(format!("/api/tv/lists/{id}/refresh"), Value::Null, then("Looking again…"))),
            KeyCode::Char('e') => {
                return Next::Pop(Pop::field("Rename", "", &l.text("name"), "rename", move |_, said| {
                    Some(Web::new("PUT", format!("/api/tv/lists/{id}"), json!({ "name": said.text }), then("Renamed")).into())
                }));
            }
            KeyCode::Char('d') => {
                let yes =
                    move |_: &mut Model, _| Some(Web::new("DELETE", format!("/api/tv/lists/{id}"), Value::Null, then("Removed")).into());
                let line = "Its channels and its login are forgotten. What you recorded stays.";
                return Next::Pop(Pop::ask(format!("Remove “{}”?", l.text("name")), line, "remove", yes).no("keep"));
            }
            code => self.lists = Some(moved(code, at, all.len(), 10).unwrap_or(at)),
        }
        Next::Stay
    }

    fn what(&self) -> String {
        match self.part {
            _ if !self.search.query.is_empty() => String::new(),
            Part::Group(n) => self.about["groups"][n][0].as_str().unwrap_or_default().into(),
            _ if self.starred() => "favourites".into(),
            _ => "all".into(),
        }
    }

    fn draw_channels(&self, page: &mut Page) {
        page.title("TV", self.what());
        page.keys(&[
            ("enter", "watch"),
            ("right", "guide"),
            ("R", "record"),
            ("*", "favourite"),
            ("F", "group"),
            ("m", "menu"),
            ("/", "search"),
            ("a", "add list"),
            ("?", "help"),
            ("q", "quit"),
        ]);
        page.count(self.total);
        let lists = self.about.all("lists");
        for l in lists {
            match (&l.text("busy")[..], &l.text("error")[..]) {
                ("", "") => {}
                ("", e) => page.note(BAD, &format!("{}: {e}", l.text("name"))),
                _ => page.note(SOFT, &format!("Reading “{}”…", l.text("name"))),
            }
        }
        if let Some(row) = self.search.row(page.inner()) {
            page.row(row);
        }
        if self.channels.is_empty() {
            return page.text(match &self.search.query[..] {
                _ if self.more || lists.iter().any(|l| !l.text("busy").is_empty()) => "Opening…".into(),
                "" => "There are no channels here. F shows others.".into(),
                q => format!("No channel matches “{q}”."),
            });
        }
        if let Some(c) = self.channels.get(self.cursor) {
            page.aside("Chosen", self.about_one(c));
        }
        let (wide, narrow) = (page.inner(), page.narrow());
        let show = wide * 26 / 100;
        // Below them, what else there is.
        let hint = self.starred() && self.search.query.is_empty() && self.channels.len() == self.total;
        let more = hint.then(|| {
            let groups = if self.about.all("groups").is_empty() { "." } else { ", then to each group." };
            format!("{}.  F goes on to all {}{groups}", count(self.total, "favourite"), count(self.about.int("total") as usize, "channel"))
        });
        page.list(
            self.channels.len() + 2 * usize::from(more.is_some()),
            self.cursor,
            |_| 1,
            |i| {
                let Some(c) = self.channels.get(i) else {
                    let last = i > self.channels.len();
                    return vec![if last { Line::from(soft(more.clone().unwrap_or_default())).into() } else { Row::default() }];
                };
                let here = i == self.cursor;
                let name = if here { bold(c.text("name")) } else { c.text("name").into() };
                let mark = match () {
                    () if self.recording(c.int("id")).is_some() => colored(LIVE, "●"),
                    () if c.is("starred") && !self.starred() => colored(super::paint::WATER, "*"),
                    () => "".into(),
                };
                let on = on(c);
                let until = on.map(|s| format!("until {}", at(s.int("end")))).unwrap_or_default();
                let mut row = Row::new(mark, vec![name], soft(until)).here(here);
                if let Some(s) = on.filter(|_| !narrow) {
                    let (start, end) = (s.int("start") as f64, s.int("end") as f64);
                    let part = (now() as f64 - start) / (end - start).max(1.0);
                    let (from, w) = (wide * 60 / 100, wide * 18 / 100);
                    row.cells = vec![Cell::from(show + 2, soft(cut(&s.text("title"), from.saturating_sub(show + 4))))];
                    row.bar = Some((Bar::to(part), from, w));
                }
                vec![row]
            },
        );
    }

    fn about_one(&self, c: &Value) -> Vec<Line<'static>> {
        let mut lines = vec![];
        let on = on(c);
        let title = on.map(|s| format!("  {}", s.text("title"))).unwrap_or_default();
        lines.push(Line::from(vec![bold(c.text("name")), soft(title)]));
        if let Some(s) = on.filter(|s| !s.text("about").is_empty()) {
            lines.push(soft(s.text("about")).into());
        }
        for s in c.all("shows").iter().filter(|s| s.int("start") > now()).take(2) {
            lines.push(fact("then", format!("{} {}", at(s.int("start")), s.text("title"))));
        }
        if on.is_none() {
            lines.push(soft(if c.text("group").is_empty() { "The guide says nothing about it.".into() } else { c.text("group") }).into());
        }
        lines
    }

    fn draw_day(&self, page: &mut Page, d: &Day) {
        let id = d.channel.int("id");
        let day = Local::now() + chrono::Duration::days(d.from);
        let said = match d.from {
            0 => "today".into(),
            1 => "tomorrow".into(),
            -1 => "yesterday".into(),
            _ => day.format("%A, %-d %B").to_string(),
        };
        page.title(d.channel.text("name"), said);
        page.keys(&[("enter", "watch"), ("R", "record"), ("left right", "day"), ("?", "help"), ("esc", "back")]);
        let Some(all) = &d.shows else { return page.text("Opening…") };
        let Some(s) = all.get(d.cursor) else {
            return page.text("The guide says nothing about this day.");
        };
        let mut about = vec![bold(s.text("title")).into(), fact("when", format!("{} to {}", at(s.int("start")), at(s.int("end"))))];
        if !s.text("about").is_empty() {
            about.push(soft(s.text("about")).into());
        }
        page.aside("Chosen", about);
        page.list(
            all.len(),
            d.cursor,
            |_| 1,
            |i| {
                let s = &all[i];
                let (start, end) = (s.int("start"), s.int("end"));
                let (past, live) = (end <= now(), start <= now() && end > now());
                let recorded = if live { self.recording(id).is_some() } else { self.planned(id, start).is_some() };
                let says = match () {
                    () if recorded && live => "being recorded".into(),
                    () if recorded => "will be recorded".into(),
                    () if live => format!("on now · until {}", at(end)),
                    () => minutes(s),
                };
                let text = format!("{:>8}  {}", at(start), s.text("title"));
                let here = i == d.cursor;
                let text = if here {
                    bold(text)
                } else if past {
                    dim(text)
                } else {
                    text.into()
                };
                let row = Row::new(if recorded { colored(LIVE, "●") } else { "".into() }, vec![text], soft(says)).here(here);
                vec![if live { row.bar(Bar::to((now() - start) as f64 / (end - start).max(1) as f64)) } else { row }]
            },
        );
    }

    fn draw_lists(&self, page: &mut Page, cursor: usize) {
        page.title("Your lists", "");
        page.keys(&[("r", "look again"), ("e", "rename"), ("d", "remove"), ("a", "add another"), ("esc", "back")]);
        let all = self.about.all("lists");
        let cursor = cursor.min(all.len().saturating_sub(1));
        for (i, l) in all.iter().enumerate() {
            let says = if l.text("busy").is_empty() { count(l.int("channels") as usize, "channel") } else { "being read…".into() };
            let mark = if l.text("error").is_empty() { tick(true) } else { bad("!") };
            page.row(Row::new(mark, vec![l.text("name").into(), soft(format!("  {}", l.text("host")))], soft(says)).here(i == cursor));
        }
        if let Some(l) = all.get(cursor) {
            let when = Local.timestamp_opt(l.int("updated"), 0).single().filter(|_| l.int("updated") > 0);
            let mut about = vec![bold(l.text("name")).into(), fact("read", when.map_or("not yet".into(), |t| words::ago(t, Local::now())))];
            about.push(fact("guide", if l.is("guide") { "yes" } else { "none" }));
            about.extend([l.text("error"), l.text("guide_error")].into_iter().filter(|e| !e.is_empty()).map(|e| bad(e).into()));
            page.aside("Chosen", about);
        }
    }
}

fn stop(job: String, action: &str, said: &'static str) -> Effect {
    Web::post("/api/jobs/action", json!({ "ids": [job], "action": action }), move |m, r| {
        m.acted(r, said);
        Some(Tv::look())
    })
}

impl Adding {
    fn show(&mut self) {
        let kind = self.form.picked(KIND);
        for (field, kinds) in [(ADDRESS, &[0, 2][..]), (FILE, &[1]), (USER, &[2]), (PASSWORD, &[2]), (GUIDE, &[0, 1])] {
            self.form.fields[field].shown = kinds.contains(&kind);
        }
        self.form.fields[ADDRESS].label = if kind == 2 { "Server" } else { "Playlist link" }.into();
        self.form.fields[ADDRESS].set_empty(if kind == 2 { "http://tv.example.com:8080" } else { "https://…, ending in .m3u or .m3u8" });
    }

    fn send(&self) -> Result<Effect> {
        let text = |field| self.form.text(field).trim().to_string();
        let then = |m: &mut Model, r: Result<Value>| match r {
            Ok(_) => {
                (m.tv.form, m.tv.known, m.tv.watching) = (None, None, false);
                m.say("Added. Its channels are being read.");
                Effect::all(vec![Tv::look()].into_iter().chain(m.tv.keep_on()).collect())
            }
            Err(e) => {
                if let Some(a) = &mut m.tv.form {
                    (a.busy, a.form.err) = (false, super::model::capital(&format!("{e:#}")));
                }
                None
            }
        };
        if self.form.picked(KIND) == 1 {
            let file = text(FILE);
            let file = file.trim_matches(['"', '\'']);
            anyhow::ensure!(!file.is_empty(), "Type where the file is, or drop it here.");
            let path = paths::resolve_output(file)?;
            let q = Serializer::new(String::new()).append_pair("name", &text(NAME)).append_pair("guide", &text(GUIDE)).finish();
            return Ok(Web::new("POST", format!("/api/tv/lists/file?{q}"), Value::Null, then).file(&path).into());
        }
        anyhow::ensure!(!text(ADDRESS).is_empty(), "It needs an address.");
        let login = self.form.picked(KIND) == 2;
        let own = |field| if login { text(field) } else { String::new() };
        let body = json!({
            "name": text(NAME), "address": text(ADDRESS), "username": own(USER),
            "password": if login { self.form.text(PASSWORD) } else { String::new() }, "guide": if login { String::new() } else { text(GUIDE) },
        });
        Ok(Web::post("/api/tv/lists", body, then))
    }

    fn draw(&self, page: &mut Page) {
        page.keys(&[("enter", "change"), ("left right", "pick"), ("tab", "next"), ("esc", "back")]);
        if self.busy {
            return page.text(soft("Looking what’s there. This can take a moment…"));
        }
        self.form.draw(page);
        page.gap();
        page.text(dim("Use the list or login from your TV provider. Your login stays on this computer."));
    }
}

impl Screen for Tv {
    fn enter(&mut self, _: &Context) -> Option<Effect> {
        Effect::all(vec![Self::look()].into_iter().chain(self.keep_on()).collect())
    }

    fn typing(&self) -> bool {
        match &self.form {
            Some(a) => a.form.typing(),
            None => self.day.is_none() && self.lists.is_none() && self.search.typing(),
        }
    }

    fn busy(&self) -> bool {
        self.form.is_some()
    }

    fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        if self.form.is_some() {
            return self.form_key(k);
        }
        if self.day.is_some() {
            return self.day_key(k, cx);
        }
        if self.lists.is_some() {
            return self.lists_key(k);
        }
        if self.about.all("lists").is_empty() {
            if matches!(plain(k), KeyCode::Char('a' | 'n') | KeyCode::Enter) {
                self.add();
            }
            return Next::Stay;
        }
        let was = self.search.query.clone();
        if self.search.key(k) {
            if self.search.query == was {
                return Next::Stay;
            }
            self.cursor = 0;
            return Next::run(self.ask(TYPING, 0));
        }
        let c = self.channels.get(self.cursor).cloned();
        match (plain(k), c) {
            (KeyCode::Char('a' | 'n'), _) => self.add(),
            (KeyCode::Char('L'), _) => self.lists = Some(0),
            (KeyCode::Char('/'), _) => self.search.begin(),
            (KeyCode::Char('r'), _) => return Next::run(Self::look()),
            (KeyCode::Char('F'), _) => {
                let groups = self.about.all("groups").len();
                let next = match self.part {
                    _ if self.starred() => Part::All,
                    Part::Group(n) if n + 1 < groups => Part::Group(n + 1),
                    Part::Group(_) if self.about.int("starred") > 0 => Part::Starred,
                    Part::Group(_) => Part::All,
                    _ if groups > 0 => Part::Group(0),
                    _ if self.about.int("starred") > 0 => Part::Starred,
                    _ => Part::All,
                };
                return self.show(next);
            }
            (KeyCode::Enter | KeyCode::Char('o'), Some(c)) => return play(c.int("id")),
            (KeyCode::Right | KeyCode::Char('i'), Some(c)) => return Next::run(self.open_day(c, 0)),
            (KeyCode::Char('R'), Some(c)) => return self.ask_record(&c),
            (KeyCode::Char('*'), Some(c)) => {
                let on = !c.is("starred");
                self.channels[self.cursor]["starred"] = on.into();
                let star = Web::post(format!("/api/tv/channels/{}/star", c.int("id")), json!({ "on": on }), move |m, r| {
                    m.done(r, if on { "One of your favourites now" } else { "No favourite any more" });
                    Some(Self::look())
                });
                return Next::run(star);
            }
            (code, _) => {
                let Some(to) = moved(code, self.cursor, self.channels.len(), cx.page()) else { return Next::Stay };
                self.cursor = to;
                if to + 50 > self.channels.len() && self.channels.len() < self.total && !self.more {
                    let skip = self.channels.len();
                    return Next::run(self.ask(Duration::ZERO, skip));
                }
            }
        }
        Next::Stay
    }

    fn draw(&self, page: &mut Page, cx: &Context) {
        let going = cx.jobs.iter().filter(|v| v.job.options.channel != 0 && v.job.status == JobStatus::Active);
        let size: i64 = going.map(|v| v.job.bytes_done).sum();
        if let Some(Err(e)) = &self.known {
            page.note(BAD, e);
        }
        match (&self.form, &self.day, self.lists) {
            (Some(a), ..) => {
                page.title("TV", "");
                let lines =
                    ["Your login stays on this computer.", "The list is looked at again every day.", "Channels open in mpv or VLC."];
                page.aside("Good to know", lines.map(|l| soft(l).into()).into());
                return a.draw(page);
            }
            (_, Some(d), _) => self.draw_day(page, d),
            (.., Some(at)) => self.draw_lists(page, at),
            _ if self.known.is_none() => page.text("Opening…"),
            _ if self.about.all("lists").is_empty() => {
                page.keys(&[("a", "add channels"), ("?", "help"), ("q", "quit")]);
                page.text(bold("Watch live channels, and record them."));
                page.text(soft("godl comes with none of its own. Add the list or login from your TV provider."));
                page.gap();
                page.row(Row { left: vec!["Add channels".into()], button: Some(true), here: true, ..Default::default() });
            }
            _ => self.draw_channels(page),
        }
        if size > 0 {
            page.note(SOFT, &format!("Recording, {} so far", format::bytes(size)));
        }
    }

    fn help(&self) -> &'static [Key] {
        match () {
            () if self.day.is_some() => GUIDE_KEYS,
            () if self.lists.is_some() => LISTS_KEYS,
            () => KEYS,
        }
    }

    fn menu(&self, _: &Context) -> Option<(String, Vec<Item>)> {
        if self.form.is_some() || self.day.is_some() || self.lists.is_some() {
            return None;
        }
        let c = self.channels.get(self.cursor)?;
        let key = KeyCode::Char;
        let items = vec![
            Item::press(KeyCode::Enter, "Watch"),
            Item::press(KeyCode::Right, "What’s on there today"),
            Item::press(key('R'), if self.recording(c.int("id")).is_some() { "Stop recording" } else { "Record" }),
            Item::press(key('*'), if c.is("starred") { "No favourite any more" } else { "Make it a favourite" }),
            Item::press(key('L'), "Your lists of channels"),
            Item::press(key('a'), "Add a list of channels"),
        ];
        Some((c.text("name"), items))
    }
}
