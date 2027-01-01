//! Everything godl can reach: servers, folders that are shared, one's other
//! devices, and godl itself from away.

use std::time::Duration;

use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::{Line, Span};
use serde_json::{Value, json};

use super::{
    browse::{self, Browse},
    cast::Cast,
    effects::{Ask, Effect, Web},
    folders::Use,
    list::fact,
    model::{Context, Model, Next, Over, Screen, plain},
    page::{Bar, Key, Page, Row, bad, bold, colored, dim, dot, moved, soft, tick},
    paint::{BAD, GOOD, SOFT},
    pop::{Item, Pop},
    share::{self, Sharing},
    value::Get,
    words::{self, count},
};
use crate::{
    connections::{Connection, Kind},
    daemon::{
        inside::Also,
        protocol::{Cmd, Request},
    },
    format, qr, remote,
    store::JobStatus,
};

const KEYS: &[Key] = &[
    ("enter", "Open it"),
    ("a", "Add a server"),
    ("+", "Connect another device"),
    ("h", "Share a folder"),
    ("s", "Send a file to a device"),
    ("w", "Open godl from away"),
    ("d", "Remove it"),
    ("r", "Look again"),
];

const SEND_KEYS: &[Key] = &[
    ("space", "Tick it, or not"),
    ("enter", "Send those that are ticked"),
    ("f", "Send a whole folder"),
    ("p", "Send a file by its path"),
    ("x", "Stop what’s on its way"),
    ("r", "Send again what didn’t arrive"),
    ("esc", "Back"),
];

const FIND_KEYS: &[Key] = &[("enter", "Connect it"), ("i", "Type its address"), ("esc", "Back")];
const AWAY_KEYS: &[Key] = &[("enter", "Switch it on or off"), ("c", "Copy the address"), ("esc", "Back")];

/// How often what's shown of Tailscale is asked again.
const AWAY_AGAIN: Duration = Duration::from_secs(5);

/// A screen of its own, in place of the list.
enum At {
    Sharing,
    /// Looking for a device to connect.
    Find(usize),
    /// Sending to this device: what's ticked, and the current line.
    Send {
        to: String,
        ticked: Vec<String>,
        cursor: usize,
    },
    Away(Option<Result<Value, String>>),
}

#[derive(Clone, PartialEq)]
enum Entry {
    Server(usize),
    AddServer,
    Share,
    Pairing,
    Device(String),
    AddDevice,
    Coming(String),
    Visible,
    Button(String),
    Away,
    Tv,
}

pub struct Devices {
    pub servers: Browse,
    pub sharing: Sharing,
    at: Option<At>,
    cursor: usize,
}

fn same(yes: bool) -> Effect {
    Web::post("/api/devices/same", json!({ "yes": yes }), |m, r| {
        if let Err(e) = r {
            m.fail(&e);
        }
        None
    })
}

fn quietly(r: Result<Value>, m: &mut Model) -> Option<Effect> {
    if let Err(e) = r {
        m.fail(&e);
    }
    None
}

/// "481 206", which is read out more easily.
fn spaced(number: &str) -> String {
    number.split_at_checked(3).map_or(number.into(), |(a, b)| format!("{a} {b}"))
}

fn kind(c: &Connection) -> String {
    match c.kind {
        Kind::WebDav => "WebDAV".into(),
        Kind::Ftp => c.url.split(':').next().unwrap_or_default().to_uppercase(),
    }
}

fn address(c: &Connection) -> String {
    let shown = remote::shown(&c.url);
    shown.split_once("://").map_or(&shown[..], |(_, rest)| rest).trim_end_matches('/').into()
}

fn of<'a>(devices: &'a Value, id: &str) -> Option<&'a Value> {
    devices.all("list").iter().find(|d| d["id"] == id)
}

/// Where one that's sent or received has got to.
fn move_line(m: &Value) -> String {
    match &m.text("state")[..] {
        "active" if m.int("total") > 0 => {
            let speed = Some(m.number("speed")).filter(|s| *s > 0.0).map(format::speed);
            [Some(words::percent(m.int("done"), m.int("total"))), speed].into_iter().flatten().collect::<Vec<_>>().join(" · ")
        }
        "active" => "on its way".into(),
        "done" => "arrived".into(),
        "stopped" => "stopped".into(),
        "failed" => words::uncapital(&m.text("why")),
        _ => "goes when it’s back".into(),
    }
}

fn open_server(at: usize) -> Next {
    Next::run(Effect::then(move |m| {
        let next = m.devices.servers.open(at, &m.book).unwrap_or_else(|e| Next::Say(format!("{e:#}")));
        m.follow_up(next)
    }))
}

impl Devices {
    pub fn new() -> Self {
        Self { servers: Browse::default(), sharing: Sharing::new(), at: None, cursor: 0 }
    }

    /// Its heading, and what can be done there.
    fn entries(&self, cx: &Context) -> Vec<(&'static str, Entry)> {
        let d = &cx.also.devices;
        let mut all: Vec<_> = (0..self.servers.conns.len()).map(|i| ("My servers", Entry::Server(i))).collect();
        all.extend([("My servers", Entry::AddServer), ("Sharing", Entry::Share)]);
        let mine = "My devices";
        if d["pairing"]["stage"].as_str().is_some_and(|s| s != "done") {
            all.push((mine, Entry::Pairing));
        }
        all.extend(d.all("list").iter().map(|d| (mine, Entry::Device(d.text("id")))));
        all.push((mine, Entry::AddDevice));
        let coming = d.all("moves").iter().filter(|m| !m.is("out") && m["state"] != "done");
        all.extend(coming.map(|m| (mine, Entry::Coming(m.text("id")))));
        if d.is("on") || !d.all("list").is_empty() {
            all.push((mine, Entry::Visible));
        }
        all.extend(d.all("buttons").iter().map(|b| ("In your browser", Entry::Button(b.text("id")))));
        all.push(("From away", Entry::Away));
        if !cx.also.cast.is_null() {
            all.push(("On a TV", Entry::Tv));
        }
        all
    }

    fn current(&self, cx: &Context) -> Option<Entry> {
        let mut all = self.entries(cx);
        let at = self.cursor.min(all.len().checked_sub(1)?);
        Some(all.swap_remove(at).1)
    }

    /// Asks whether it's the right device or browser, wherever one is.
    pub fn question(&self, before: &Also, now: &Also) -> Option<Pop> {
        let asks = |a: &Also| (a.devices["pairing"]["stage"] == "compare").then(|| a.devices["pairing"].clone());
        if let (Some(p), None) = (asks(now), asks(before)) {
            return Some(compare(&p));
        }
        let (ask, was) = (&now.devices["ask"], &before.devices["ask"]);
        if ask.is_null() || ask == was {
            return None;
        }
        let say = |yes: bool| {
            move |_: &mut Model, _| {
                let done = if yes { "Connected" } else { "It can’t add anything" };
                Some(Web::post("/api/button/same", json!({ "yes": yes }), move |m, r| m.done(r, done)))
            }
        };
        let items = vec![
            Item::new(KeyCode::Char('y'), "Yes, it shows the same number", say(true)),
            Item::new(KeyCode::Char('n'), "No", say(false)),
        ];
        let line = format!("{}\nIt wants to add downloads to godl.", spaced(&ask.text("number")));
        Some(Pop::menu(format!("Is that your {}?", ask.text("name")), items).about(line))
    }

    fn share(&mut self) -> Next {
        self.at = Some(At::Sharing);
        if self.sharing.closed() { Next::Ask(Ask::Downloads) } else { Next::Stay }
    }

    fn find(&mut self, cx: &Context) -> Next {
        self.at = Some(At::Find(0));
        if cx.also.devices.is("on") {
            return Next::run(Web::post("/api/devices/look", Value::Null, |m, r| quietly(r, m)));
        }
        Next::run(Web::new("PUT", "/api/devices", json!({ "on": true }), |m, r| quietly(r, m)))
    }

    fn send_to(&mut self, to: String) -> Next {
        self.at = Some(At::Send { to, ticked: vec![], cursor: 0 });
        Next::Stay
    }

    fn away(&mut self) -> Next {
        self.at = Some(At::Away(None));
        Next::run(look_away(Duration::ZERO))
    }

    /// A folder that was gone through to.
    pub fn send_folder(&self, dir: String) -> Option<Effect> {
        let Some(At::Send { to, .. }) = &self.at else { return None };
        Some(send(to, json!({ "paths": [dir] })))
    }

    fn open_entry(&mut self, e: Entry, cx: &Context) -> Next {
        match e {
            Entry::Server(at) => open_server(at),
            Entry::AddServer => {
                self.servers.add();
                Next::Stay
            }
            Entry::Share => self.share(),
            Entry::Pairing => match &cx.also.devices["pairing"] {
                p if p["stage"] == "compare" => Next::Pop(compare(p)),
                _ => self.find(cx),
            },
            Entry::Device(id) => self.send_to(id),
            Entry::AddDevice => self.find(cx),
            Entry::Coming(_) => Next::Stay,
            Entry::Visible => {
                let on = !cx.also.devices.is("on");
                Next::run(Web::new("PUT", "/api/devices", json!({ "on": on }), |m, r| quietly(r, m)))
            }
            Entry::Button(_) => Next::Say("It adds downloads from that browser. d disconnects it.".into()),
            Entry::Away => self.away(),
            Entry::Tv => Next::run(Effect::then(|m| m.open(Over::Cast(Cast::now()), None))),
        }
    }

    fn remove(&mut self, e: Entry, cx: &Context) -> Next {
        let d = &cx.also.devices;
        match e {
            Entry::Server(i) => {
                let Some(name) = self.servers.conns.get(i).map(|c| c.name.clone()) else { return Next::Stay };
                let title = format!("Remove the server “{name}”?");
                let yes = move |m: &mut Model, _: super::pop::Said| {
                    match m.book.remove(&name).and_then(|()| m.devices.servers.enter(&m.book)) {
                        Ok(()) => m.say(format!("“{name}” removed")),
                        Err(e) => m.fail(&e),
                    }
                    None
                };
                Next::Pop(Pop::ask(title, "godl forgets its address and password. Nothing on it changes.", "remove", yes).no("keep"))
            }
            Entry::Share if !self.sharing.closed() => {
                self.sharing.stop();
                Next::Say("It’s not shared any more".into())
            }
            Entry::Device(id) => {
                let name = of(d, &id).map(|d| d.text("name")).unwrap_or_default();
                let yes = move |_: &mut Model, _| {
                    Some(Web::new("DELETE", format!("/api/devices/{id}"), Value::Null, |m, r| m.done(r, "Disconnected")).into())
                };
                Next::Pop(
                    Pop::ask(
                        format!("Disconnect “{name}”?"),
                        "You can’t send each other anything until you connect it again.",
                        "disconnect",
                        yes,
                    )
                    .no("keep"),
                )
            }
            Entry::Coming(id) => stop_move(&id),
            Entry::Button(id) => {
                let yes = move |_: &mut Model, _| {
                    Some(Web::new("DELETE", format!("/api/button/{id}"), Value::Null, |m, r| m.done(r, "Disconnected")).into())
                };
                Next::Pop(Pop::ask("Disconnect it?", "Its godl button can’t add downloads any more.", "disconnect", yes).no("keep"))
            }
            _ => Next::Stay,
        }
    }

    fn find_key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        let Some(At::Find(cursor)) = &mut self.at else { return Next::Stay };
        let d = &cx.also.devices;
        let found = d.all("found");
        let pairing = !d["pairing"].is_null() && d["pairing"]["stage"] != "done";
        match plain(k) {
            KeyCode::Esc => {
                self.at = None;
                // What's not been compared by then isn't going to be.
                return if pairing { Next::run(same(false)) } else { Next::Stay };
            }
            KeyCode::Enter if pairing => {
                return if d["pairing"]["stage"] == "compare" { Next::Pop(compare(&d["pairing"])) } else { Next::Stay };
            }
            KeyCode::Char('i') if !pairing => {
                let line = "Such as 192.168.1.20, as that device shows it.";
                return Next::Pop(Pop::field("Its address", line, "", "connect", |_, said| {
                    Some(Web::post("/api/devices/pair", json!({ "address": said.text.trim() }), |m, r| quietly(r, m)))
                }));
            }
            KeyCode::Enter => {
                if let Some(d) = found.get((*cursor).min(found.len().saturating_sub(1))) {
                    return Next::run(Web::post("/api/devices/pair", json!({ "id": d["id"] }), |m, r| quietly(r, m)));
                }
            }
            code => *cursor = moved(code, *cursor, found.len(), 10).unwrap_or(*cursor),
        }
        Next::Stay
    }

    fn send_key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        let all = sendable(cx);
        let Some(At::Send { to, ticked, cursor }) = &mut self.at else { return Next::Stay };
        let moving = |states: &[&str]| {
            let mine = cx.also.devices.all("moves").iter().filter(|m| m.is("out") && m["device"] == to[..]);
            mine.rev().find(|m| states.contains(&&m.text("state")[..])).map(|m| m.text("id"))
        };
        match plain(k) {
            KeyCode::Esc => self.at = None,
            KeyCode::Char(' ') => {
                if let Some((id, ..)) = all.get(*cursor) {
                    match ticked.iter().position(|t| t == id) {
                        Some(i) => drop(ticked.remove(i)),
                        None => ticked.push(id.clone()),
                    }
                    *cursor = (*cursor + 1).min(all.len() - 1);
                }
            }
            KeyCode::Enter => {
                let mut jobs = std::mem::take(ticked);
                if jobs.is_empty() {
                    jobs.extend(all.get(*cursor).map(|(id, ..)| id.clone()));
                }
                if !jobs.is_empty() {
                    return Next::run(send(to, json!({ "jobs": jobs })));
                }
            }
            KeyCode::Char('f') => return Next::Choose(Use::Send, String::new()),
            KeyCode::Char('p') => {
                let to = to.clone();
                return Next::Pop(Pop::field("Send a file", "Type where it is, or drop it on this window.", "", "send", move |m, said| {
                    match crate::paths::resolve_output(said.text.trim().trim_matches(['"', '\''])) {
                        Ok(path) => Some(send(&to, json!({ "paths": [path] }))),
                        Err(e) => {
                            m.fail(&e);
                            None
                        }
                    }
                }));
            }
            KeyCode::Char('x') => return moving(&["active", "waiting"]).map_or(Next::Stay, |id| stop_move(&id)),
            KeyCode::Char('r') => {
                return moving(&["failed", "stopped"])
                    .map_or(Next::Stay, |id| Next::run(Web::post(format!("/api/moves/{id}/again"), Value::Null, |m, r| quietly(r, m))));
            }
            code => *cursor = moved(code, *cursor, all.len(), cx.page()).unwrap_or(*cursor),
        }
        Next::Stay
    }

    fn away_key(&mut self, k: KeyEvent) -> Next {
        let Some(At::Away(known)) = &self.at else { return Next::Stay };
        let known = known.as_ref().and_then(|k| k.as_ref().ok());
        match (plain(k), known) {
            (KeyCode::Esc, _) => self.at = None,
            (KeyCode::Char('c'), Some(v)) if !v.text("link").is_empty() => {
                return Next::Run("Address copied".into(), Effect::Copy(v.text("link")));
            }
            (KeyCode::Enter | KeyCode::Char(' '), Some(v)) if v.is("open") => return Next::run(open_page(None)),
            (KeyCode::Enter | KeyCode::Char(' '), Some(v)) => {
                let name = Some(v.text("username")).filter(|n| !n.is_empty()).unwrap_or("godl".into());
                let line = "They sign in with these on your other devices. First the name.";
                return Next::Pop(Pop::field("Open godl’s page to your devices", line, &name, "next", |m, said| {
                    let name = said.text.trim().to_string();
                    let line = "Nothing keeps the one there is, if you chose one before.";
                    m.pop = Some(
                        Pop::field("And a password", line, "", "open it", move |_, said| Some(open_page(Some((name, said.text))))).masked(),
                    );
                    None
                }));
            }
            _ => {}
        }
        Next::Stay
    }

    fn draw_all(&self, page: &mut Page, cx: &Context) {
        page.title("Devices", "");
        page.keys(&[
            ("enter", "open"),
            ("a", "add a server"),
            ("+", "a device"),
            ("h", "share"),
            ("m", "menu"),
            ("?", "help"),
            ("q", "quit"),
        ]);
        let d = &cx.also.devices;
        let all = self.entries(cx);
        let at = self.cursor.min(all.len() - 1);
        if let Some((title, lines)) = self.about(&all[at].1, cx) {
            page.aside(title, lines);
        }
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
                let blank: Span = " ".into();
                let mut bar = None;
                let (mark, name, what, right): (_, Span, String, String) = match &all[i].1 {
                    Entry::Server(i) => {
                        let c = &self.servers.conns[*i];
                        (blank, c.name.clone().into(), address(c), kind(c))
                    }
                    Entry::AddServer => (blank, soft("Add a server…"), String::new(), String::new()),
                    Entry::Share => match self.sharing.what() {
                        Some(name) => (dot(), name.into(), "open to others".into(), String::new()),
                        None => (blank, soft("Share a folder…"), String::new(), String::new()),
                    },
                    Entry::Pairing => (dot(), d["pairing"].text("name").into(), "wants to connect".into(), String::new()),
                    Entry::Device(id) => {
                        let it = of(d, id).cloned().unwrap_or_default();
                        let near = it.is("near");
                        (
                            if near { dot() } else { blank },
                            it.text("name").into(),
                            if near { "here now" } else { "away" }.into(),
                            it.text("os"),
                        )
                    }
                    Entry::AddDevice => (blank, soft("Add a device…"), String::new(), String::new()),
                    Entry::Coming(id) => {
                        let m = d.all("moves").iter().find(|m| m["id"] == id[..]).cloned().unwrap_or_default();
                        bar = (m.int("total") > 0).then(|| Bar::to(m.number("done") / m.number("total")));
                        (colored(GOOD, "↓"), m.text("name").into(), String::new(), move_line(&m))
                    }
                    Entry::Visible => (blank, "Send and get files".into(), String::new(), if d.is("on") { "on" } else { "off" }.into()),
                    Entry::Button(id) => {
                        let b = d.all("buttons").iter().find(|b| b["id"] == id[..]).map(|b| b.text("name")).unwrap_or_default();
                        (blank, b.into(), "can add downloads".into(), String::new())
                    }
                    Entry::Away => (blank, "Open godl from anywhere".into(), String::new(), "▸".into()),
                    Entry::Tv => (dot(), cx.also.cast["tv"].text("name").into(), cx.also.cast.text("title"), cx.also.cast.text("phase")),
                };
                let here = i == at;
                let name = if here { bold(name.content) } else { name };
                let mut row = Row { mark: Some(mark), left: vec![name], right: vec![soft(right)], here, ..Default::default() };
                if let Some(bar) = bar {
                    row.bar = Some((bar, 0, 0));
                } else if !what.is_empty() && !page_small(cx) {
                    row.cells = vec![super::page::Cell::from(26, soft(super::page::cut(&what, usize::from(cx.size.0).saturating_sub(50))))];
                }
                rows.push(row);
                rows
            },
        );
    }

    /// What there's to say of the current one.
    fn about(&self, e: &Entry, cx: &Context) -> Option<(String, Vec<Line<'static>>)> {
        let d = &cx.also.devices;
        let say = |s: &str| vec![soft(s.to_string()).into()];
        Some(match e {
            Entry::Server(i) => {
                let c = self.servers.conns.get(*i)?;
                let who = if c.username.is_empty() { "nobody".into() } else { c.username.clone() };
                ("Chosen".into(), vec![bold(c.name.clone()).into(), fact("address", address(c)), fact("signed in", who)])
            }
            Entry::AddServer => (
                "Good to know".into(),
                say("WebDAV, FTP and SFTP: a NAS, a seedbox or another computer. You go through its folders and take what you want."),
            ),
            Entry::Share => {
                ("Good to know".into(), say("Others open it in any browser, or as a drive. It ends when you quit this terminal."))
            }
            Entry::Device(id) => {
                let it = of(d, id)?;
                let near = if it.is("near") { "here now, on this network" } else { "away; it gets files when it’s back" };
                ("Chosen".into(), vec![bold(it.text("name")).into(), fact("state", near), fact("runs", it.text("os"))])
            }
            Entry::AddDevice | Entry::Visible | Entry::Pairing | Entry::Coming(_) => {
                let name = d.text("name");
                let line = format!(
                    "This computer is called {}. Files go straight between your devices, encrypted, and never through the internet.",
                    if name.is_empty() { "like you named it".into() } else { name }
                );
                ("Good to know".into(), vec![soft(line).into()])
            }
            Entry::Button(_) => ("Good to know".into(), say("The godl button of that browser sends links here.")),
            Entry::Away => {
                ("Good to know".into(), say("Through Tailscale, without touching your router. Only your own devices can reach it."))
            }
            Entry::Tv => ("Chosen".into(), vec![fact("plays", cx.also.cast.text("title"))]),
        })
    }

    fn draw_find(page: &mut Page, d: &Value, cursor: usize) {
        page.popup("Add a device", format!("this one is called {}", d.text("name")));
        let p = &d["pairing"];
        if !p.is_null() && p["stage"] != "done" {
            page.keys(&[("esc", "stop")]);
            let name = p.text("name");
            return page.text(match &p.text("stage")[..] {
                "failed" => vec![bad(format!("That didn’t work: {}", words::uncapital(&p.text("why"))))],
                "compare" => vec!["Compare the numbers: ".into(), bold(spaced(&p.text("number"))), soft("  enter")],
                "waiting" => vec![format!("Say yes on {name} too. Its number is ").into(), bold(spaced(&p.text("number")))],
                _ => vec![format!("Calling {name}…").into()],
            });
        }
        page.keys(&[("enter", "connect"), ("i", "type its address"), ("esc", "back")]);
        let found = d.all("found");
        for (i, f) in found.iter().enumerate() {
            let here = i == cursor.min(found.len() - 1);
            page.row(Row::new(dot(), vec![f.text("name").into()], soft(f.text("os"))).here(here));
        }
        page.gap();
        page.text(soft(if found.is_empty() { "Looking…" } else { "Looking for more…" }));
        page.text(dim("Open godl there, on the same network, then Devices and “Add a device”."));
    }

    fn draw_send(page: &mut Page, cx: &Context, to: &str, ticked: &[String], cursor: usize) {
        let d = &cx.also.devices;
        let it = of(d, to).cloned().unwrap_or_default();
        page.title(format!("Send to {}", it.text("name")), if it.is("near") { "here now" } else { "away; it gets them when it’s back" });
        page.keys(&[
            ("space", "tick"),
            ("enter", "send"),
            ("f", "a folder"),
            ("p", "a path"),
            ("x", "stop"),
            ("?", "help"),
            ("esc", "back"),
        ]);
        let moves: Vec<&Value> = d.all("moves").iter().filter(|m| m.is("out") && m["device"] == *to).collect();
        if !moves.is_empty() {
            page.row(Line::from(dim("On its way")));
            for m in moves.iter().rev().take(5) {
                let bar = (m["state"] == "active" && m.int("total") > 0).then(|| (Bar::to(m.number("done") / m.number("total")), 0, 0));
                let mark = match &m.text("state")[..] {
                    "done" => tick(true),
                    "failed" => bad("!"),
                    _ => " ".into(),
                };
                page.row(Row {
                    mark: Some(mark),
                    left: vec![m.text("name").into()],
                    right: vec![soft(move_line(m))],
                    bar,
                    ..Default::default()
                });
            }
            page.heading("From your downloads");
        }
        let all = sendable(cx);
        if !ticked.is_empty() {
            page.note(SOFT, &format!("{} ticked", count(ticked.len(), "download")));
        }
        if all.is_empty() {
            return page.text(soft("There’s no finished download. f sends a folder, and p a file by its path."));
        }
        page.list(
            all.len(),
            cursor,
            |_| 1,
            |i| {
                let (id, name, size) = &all[i];
                vec![Row::new(tick(ticked.contains(id)), vec![name.clone().into()], soft(size.clone())).here(i == cursor)]
            },
        );
    }

    fn draw_away(page: &mut Page, known: Option<&Result<Value, String>>) {
        page.title("From away", "through Tailscale");
        let v = match known {
            None => return page.text("Opening…"),
            Some(Err(e)) => return page.note(BAD, e),
            Some(Ok(v)) => v,
        };
        let (on, open, link) = (v["state"] == "on", v.is("open"), v.text("link"));
        page.keys(&[
            ("enter", if open { "switch it off" } else { "open the page" }),
            ("c", "copy address"),
            ("?", "help"),
            ("esc", "back"),
        ]);
        let lines = if link.is_empty() {
            vec![soft("The address shows here once the first and the last are done.").into()]
        } else {
            vec![bold(link.clone()).into(), soft("Only devices signed in to your Tailscale can open it.").into()]
        };
        page.aside("Your address", lines);
        if !link.is_empty() {
            page.code(qr::lines(&link));
        }
        let here = match &v.text("state")[..] {
            "missing" => "get it at tailscale.com/download".into(),
            "off" => "it’s switched off; connect it".into(),
            "sign_in" => "open it and sign in".into(),
            _ => "signed in".to_string(),
        };
        let phones: Vec<&str> = v.all("phones").iter().filter_map(Value::as_str).collect();
        page.row(Row::new(tick(on), vec!["Tailscale on this computer".into()], soft(here)));
        let phone = if phones.is_empty() { "with the same account".to_string() } else { phones.join(", ") };
        page.row(Row::new(tick(!phones.is_empty()), vec!["Tailscale on your phone".into()], soft(phone)));
        let says = if open { format!("on, as {}", v.text("username")) } else { "off".into() };
        page.row(Row::new(tick(open), vec!["Open godl’s page there".into()], soft(says)).here(true));
        page.gap();
        page.text(soft("It opens at home and away, as long as Tailscale is on there and this computer is awake. Devices on your own network can open it too, with that name and password."));
    }
}

fn page_small(cx: &Context) -> bool {
    cx.size.0 < 71
}

fn compare(p: &Value) -> Pop {
    let name = p.text("name");
    let say = |yes: bool| move |_: &mut Model, _| Some(same(yes));
    let items = vec![Item::new(KeyCode::Char('y'), "Yes, it’s the same", say(true)), Item::new(KeyCode::Char('n'), "No", say(false))];
    let line = format!("{}\n{name} wants to connect with this computer.", spaced(&p.text("number")));
    Pop::menu(format!("Is it the same on {name}?"), items).about(line)
}

fn send(to: &str, what: Value) -> Effect {
    Web::post(format!("/api/devices/{to}/send"), what, |m, r| m.done(r, "It’s on its way"))
}

fn stop_move(id: &str) -> Next {
    Next::run(Web::new("DELETE", format!("/api/moves/{id}"), Value::Null, |m, r| m.done(r, "Stopped")))
}

/// The downloads that are here to be sent: their IDs, names and sizes.
fn sendable(cx: &Context) -> Vec<(String, String, String)> {
    let here = cx.jobs.iter().rev().filter(|v| v.job.status == JobStatus::Completed && !v.job.options.torbox_only);
    here.map(|v| (v.job.id.clone(), v.job.name(), words::size(&v.job))).collect()
}

/// Asked again for as long as it's looked at, so that a step ticks itself.
fn look_away(after: Duration) -> Effect {
    Web::new("GET", "/api/away", Value::Null, |m, r| {
        let Some(At::Away(known)) = &mut m.devices.at else { return None };
        *known = Some(r.map_err(|e| format!("{e:#}")));
        Some(look_away(AWAY_AGAIN))
    })
    .after(after)
    .into()
}

/// Opens the page to other devices with this name and password, or closes
/// it to them.
fn open_page(login: Option<(String, String)>) -> Effect {
    let done = |m: &mut Model, r: Result<crate::daemon::protocol::Response>| {
        match r {
            Ok(_) => m.say("Saved"),
            Err(e) => m.fail(&e),
        }
        None
    };
    Effect::Call(
        Box::new(Request::new(Cmd::GetSettings)),
        Box::new(move |m, r| {
            let mut s = match r.map(|r| r.settings) {
                Ok(Some(s)) => s,
                Ok(None) => return None,
                Err(e) => {
                    m.fail(&e);
                    return None;
                }
            };
            s.webui_network = login.is_some();
            if let Some((name, password)) = login {
                (s.webui, s.webui_username) = (true, name);
                if !password.is_empty() {
                    s.webui_password = password;
                }
            }
            Some(Effect::Call(Box::new(Request { settings: Some(s), ..Request::new(Cmd::SetSettings) }), Box::new(done)))
        }),
    )
}

impl Screen for Devices {
    fn enter(&mut self, cx: &Context) -> Option<Effect> {
        if let Err(e) = self.servers.enter(cx.book) {
            return Some(Effect::then(move |m| {
                m.fail(&e);
                None
            }));
        }
        None
    }

    fn changed(&mut self, also: &Also) -> Option<Effect> {
        let p = &also.devices["pairing"];
        if p["stage"] != "done" {
            return None;
        }
        if matches!(self.at, Some(At::Find(_))) {
            self.at = None;
        }
        let name = p.text("name");
        Some(Effect::then(move |m| {
            m.say(format!("Connected to {name}"));
            Some(same(false))
        }))
    }

    fn typing(&self) -> bool {
        match self.at {
            Some(At::Sharing) => self.sharing.typing(),
            _ => self.servers.typing(),
        }
    }

    fn busy(&self) -> bool {
        self.servers.form.is_some() || matches!(self.at, Some(At::Sharing)) && self.sharing.closed() || matches!(self.at, Some(At::Find(_)))
    }

    fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        if let Some(next) = self.servers.key(k, cx) {
            return next;
        }
        match &self.at {
            Some(At::Sharing) => {
                let next = self.sharing.key(k);
                if next.is_none() {
                    self.at = None;
                }
                return next.unwrap_or(Next::Stay);
            }
            Some(At::Find(_)) => return self.find_key(k, cx),
            Some(At::Send { .. }) => return self.send_key(k, cx),
            Some(At::Away(_)) => return self.away_key(k),
            None => {}
        }
        let len = self.entries(cx).len();
        self.cursor = self.cursor.min(len.saturating_sub(1));
        let Some(now) = self.current(cx) else { return Next::Stay };
        match plain(k) {
            KeyCode::Enter | KeyCode::Right => return self.open_entry(now, cx),
            KeyCode::Char('a' | 'n') => self.servers.add(),
            KeyCode::Char('+') => return self.find(cx),
            KeyCode::Char('h') => return self.share(),
            KeyCode::Char('w') => return self.away(),
            KeyCode::Char('s') => {
                let to = match now {
                    Entry::Device(id) => Some(id),
                    _ => cx.also.devices.all("list").first().map(|d| d.text("id")),
                };
                return to.map_or_else(|| Next::Say("Connect a device first, with +.".into()), |id| self.send_to(id));
            }
            KeyCode::Char('d' | 'x') => return self.remove(now, cx),
            KeyCode::Char('r') => return Next::maybe(self.enter(cx)),
            code => self.cursor = moved(code, self.cursor, len, cx.page()).unwrap_or(self.cursor),
        }
        Next::Stay
    }

    fn draw(&self, page: &mut Page, cx: &Context) {
        if let Some(f) = &self.servers.folder {
            return f.draw(page);
        }
        match &self.at {
            Some(At::Sharing) if !self.sharing.closed() => return self.sharing.draw(page),
            Some(At::Send { to, ticked, cursor }) => return Self::draw_send(page, cx, to, ticked, *cursor),
            Some(At::Away(known)) => return Self::draw_away(page, known.as_ref()),
            _ => self.draw_all(page, cx),
        }
        match &self.at {
            Some(At::Sharing) => self.sharing.draw(page),
            Some(At::Find(cursor)) => Self::draw_find(page, &cx.also.devices, *cursor),
            _ => self.servers.draw_form(page),
        }
    }

    fn help(&self) -> &'static [Key] {
        match &self.at {
            _ if self.servers.folder.is_some() => browse::KEYS,
            Some(At::Sharing) => share::KEYS,
            Some(At::Find(_)) => FIND_KEYS,
            Some(At::Send { .. }) => SEND_KEYS,
            Some(At::Away(_)) => AWAY_KEYS,
            None => KEYS,
        }
    }

    fn menu(&self, cx: &Context) -> Option<(String, Vec<Item>)> {
        if self.at.is_some() || self.servers.folder.is_some() || self.servers.form.is_some() {
            return None;
        }
        let key = KeyCode::Char;
        let mut items = vec![Item::press(KeyCode::Enter, "Open it")];
        if let Some(Entry::Server(_) | Entry::Device(_) | Entry::Button(_) | Entry::Coming(_)) = self.current(cx) {
            items.push(Item::press(key('d'), "Remove it"));
        }
        items.extend([
            Item::press(key('a'), "Add a server"),
            Item::press(key('+'), "Connect a device"),
            Item::press(key('h'), if self.sharing.closed() { "Share a folder" } else { "What’s shared" }),
            Item::press(key('s'), "Send a file to a device"),
            Item::press(key('w'), "Open godl from away"),
        ]);
        Some(("Devices".into(), items))
    }
}
