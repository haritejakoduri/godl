//! What settings lead to: a folder for each kind of file, room on the disk,
//! what was downloaded, backups, Telegram, and a newer godl.

use std::{collections::HashSet, fs, io::Read, path::Path, time::Duration};

use anyhow::{Context as _, Result, bail};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use chrono::{DateTime, Local, NaiveDate, TimeZone};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::Line;
use serde_json::{Value, json};

use super::{
    effects::{Effect, Web},
    folders::Use,
    form::{self, Field, Form, Pressed},
    list::fact,
    model::{Context, Model, Next, Over, plain},
    page::{Bar, Key, Page, Row, bold, dim, moved, soft, tick},
    paint::{BAD, GOOD},
    pop::Pop,
    value::Get,
    words::count,
};
use crate::{
    backup::{self, Answer, Ask, Choice},
    bin_it,
    daemon::protocol::{Cmd, Request},
    format, kinds, paths,
    store::Settings,
};

const KINDS_KEYS: &[Key] = &[("enter", "Choose a folder"), ("u", "Back to the usual one"), ("esc", "Back")];
const ROOM_KEYS: &[Key] = &[
    ("space", "Tick it, or not"),
    ("W", "Tick all you’ve watched"),
    ("d", "Delete those that are ticked"),
    ("enter", "Open the download"),
    ("esc", "Back"),
];
const USED_KEYS: &[Key] = &[("esc", "Back")];
const FORM_KEYS: &[Key] = &[("enter", "Change it"), ("tab", "The next one"), ("esc", "Back")];
const LOAD_KEYS: &[Key] = &[("space", "Tick it, or not"), ("enter", "Load those that are ticked"), ("esc", "Back")];
const TELEGRAM_KEYS: &[Key] =
    &[("enter", "Change it, or go on"), ("c", "Copy the code"), ("n", "Send to another channel"), ("d", "Disconnect"), ("esc", "Back")];
const UPDATE_KEYS: &[Key] = &[("enter", "Update, or look again"), ("esc", "Back")];

/// How often it's asked how far an update is.
const AGAIN: Duration = Duration::from_secs(1);

const OUTPUT: usize = 0;
const SECRETS: usize = 1;
const PASSWORD: usize = 2;
const SAVE: usize = 3;

/// Which of these a setting leads to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Kinds,
    Room,
    Used,
    Backup,
    Load,
    Update,
    Telegram,
}

pub enum Upkeep {
    Kinds(usize),
    Room(Room),
    Used { known: Known, cursor: usize },
    Backup { form: Form, busy: bool, done: String },
    Load(Load),
    Update(Known),
    Telegram(Telegram),
}

#[derive(Default)]
pub struct Telegram {
    known: Known,
    /// Filled in while it isn't connected.
    form: Option<Form>,
    busy: bool,
}

/// What the daemon said; `None` until it has.
type Known = Option<Result<Value, String>>;

#[derive(Default)]
pub struct Room {
    known: Known,
    /// By the job and its first file.
    ticked: HashSet<String>,
    cursor: usize,
}

/// A backup that's been read.
pub struct Load {
    data: String,
    password: String,
    about: Answer,
    on: Vec<bool>,
    cursor: usize,
    busy: bool,
}

fn backup(ask: Ask, then: impl FnOnce(&mut Model, Result<Answer>) -> Option<Effect> + Send + 'static) -> Effect {
    let req = Request { backup: Some(ask), ..Request::new(Cmd::Backup) };
    Effect::Call(Box::new(req), Box::new(move |m, r| then(m, r.and_then(|r| r.backup.context("godl gave no answer")))))
}

fn read(path: &str) -> Result<String> {
    let path = paths::resolve_output(path.trim().trim_matches(['"', '\'']))?;
    let mut data = vec![];
    fs::File::open(&path).with_context(|| format!("opening {path}"))?.take(backup::MOST as u64 + 1).read_to_end(&mut data)?;
    if data.len() > backup::MOST {
        bail!("That’s too large to be a backup of godl.");
    }
    Ok(BASE64_STANDARD.encode(data))
}

/// The one that's shown, if that's still so.
fn shown(m: &mut Model) -> Option<&mut Upkeep> {
    match &mut m.over {
        Some(Over::Settings(s)) => s.upkeep.as_mut(),
        _ => None,
    }
}

fn open(u: Upkeep) -> Effect {
    Effect::then(move |m| {
        if let Some(Over::Settings(s)) = &mut m.over {
            s.upkeep = Some(u);
        }
        None
    })
}

/// Asks for a backup's file, and for its password if it has one.
fn choose() -> Pop {
    Pop::field(
        "Load a backup",
        "Type where the file is, or drop it on this window. Nothing changes until you say so.",
        "",
        "open",
        |_, said| {
            Some(Effect::work(
                move || read(&said.text),
                |m, r| match r {
                    Ok(data) => Some(look(data, String::new())),
                    Err(e) => {
                        m.fail(&e);
                        None
                    }
                },
            ))
        },
    )
}

fn look(data: String, password: String) -> Effect {
    backup(Ask::Look { data: data.clone(), password: password.clone() }, move |m, r| {
        let about = match r {
            Ok(a) => a,
            Err(e) => {
                m.fail(&e);
                return None;
            }
        };
        if about.locked {
            let line = "This one is locked.";
            m.pop = Some(Pop::field("Its password", line, "", "open", move |_, said| Some(look(data, said.text))).masked());
            return None;
        }
        // Settings are the one thing that's replaced, and not added to.
        let on = about.parts.iter().map(|p| p.id != "settings").chain((!about.secrets.is_empty()).then_some(false)).collect();
        Some(open(Upkeep::Load(Load { data, password, about, on, cursor: 0, busy: false })))
    })
}

fn usage_line(from: &str, week: bool, now: NaiveDate) -> String {
    let Ok(day) = from.parse::<NaiveDate>() else { return from.into() };
    match (week, (now - day).num_days() / 7) {
        (true, 0) => "This week".into(),
        (true, 1) => "Last week".into(),
        (true, _) => day.format("From %-d %b").to_string(),
        _ => day.format("%B %Y").to_string(),
    }
}

/// Everything in the list of what takes the most, with the heading it's
/// under.
fn pieces(v: &Value) -> Vec<(String, &Value)> {
    let under = |g: &Value| match &g.text("what")[..] {
        "watched" => "You’ve watched these".into(),
        "channel" => format!("From {}", g.text("name")),
        "unpacked" => "Archives that were unpacked".into(),
        _ => "What takes the most".to_string(),
    };
    v.all("most").iter().flat_map(|g| g.all("items").iter().map(move |i| (under(g), i))).collect()
}

fn mark(i: &Value) -> String {
    format!("{}/{}", i.text("job"), i["files"][0].as_str().unwrap_or_default())
}

impl Upkeep {
    /// Shows one of them, with what it takes to.
    pub fn open(part: Part) -> Next {
        let (new, path) = match part {
            Part::Load => return Next::Pop(choose()),
            Part::Kinds => (Self::Kinds(0), ""),
            Part::Room => (Self::Room(Room::default()), "/api/room"),
            Part::Used => (Self::Used { known: None, cursor: 0 }, "/api/usage"),
            Part::Update => (Self::Update(None), "/api/update"),
            Part::Telegram => (Self::Telegram(Telegram::default()), TELEGRAM),
            Part::Backup => {
                let fields = vec![
                    Field::new("Save to", form::Value::More(String::new())).empty("Your download folder"),
                    Field::new("With passwords and keys", form::Value::Toggle(false))
                        .help("The file is then locked with a password of its own."),
                    Field::new("Password for the file", form::Value::Secret(String::new()))
                        .help("At least 8 characters. Without it nobody can open the file, you neither."),
                    Field::new("Save the backup", form::Value::Button { main: true }),
                ];
                let mut form = Form::new(fields);
                form.fields[PASSWORD].shown = false;
                (Self::Backup { form, busy: false, done: String::new() }, "")
            }
        };
        let ask = (!path.is_empty()).then(|| Self::ask(path, Duration::ZERO));
        Next::maybe(Effect::all([open(new)].into_iter().chain(ask).collect()))
    }

    fn ask(path: &'static str, after: Duration) -> Effect {
        let then = move |m: &mut Model, r: Result<Value>| {
            let r = r.map_err(|e| format!("{e:#}"));
            match shown(m) {
                Some(Self::Room(x)) if path == "/api/room" => x.known = Some(r),
                Some(Self::Used { known, .. }) if path == "/api/usage" => *known = Some(r),
                Some(Self::Update(known)) if path == "/api/update" => {
                    // While it's replaced, godl may be gone for a moment.
                    if r.is_ok() || known.is_none() {
                        *known = Some(r);
                    }
                    return Some(Self::ask(path, AGAIN));
                }
                Some(Self::Telegram(t)) if path == TELEGRAM => {
                    t.heard(r);
                    return Some(Self::ask(path, AGAIN));
                }
                _ => {}
            }
            None
        };
        Web::new("GET", path, Value::Null, then).after(after).into()
    }

    pub fn typing(&self) -> bool {
        match self {
            Self::Backup { form, .. } => form.typing(),
            Self::Telegram(t) => t.form.as_ref().is_some_and(Form::typing),
            _ => false,
        }
    }

    /// Takes over a folder that was gone through to.
    pub fn save_in(&mut self, dir: &str) {
        if let Self::Backup { form, .. } = self {
            form.fields[OUTPUT].value = form::Value::More(dir.into());
        }
    }

    /// The kind of file that a folder was chosen for.
    pub fn kind(&self) -> Option<&'static str> {
        if let Self::Kinds(at) = self { Some(kinds::FOLDERS[*at].0) } else { None }
    }

    /// `None` once it's to be closed.
    pub fn key(&mut self, k: KeyEvent, cx: &Context, s: &Settings) -> Option<Next> {
        let code = plain(k);
        if code == KeyCode::Esc && !self.typing() {
            return None;
        }
        Some(match self {
            Self::Kinds(at) => match code {
                KeyCode::Enter | KeyCode::Right => Next::Choose(Use::Kind, place(s, kinds::FOLDERS[*at].0)),
                KeyCode::Char('u') => Next::run(Effect::then(|m| m.put_kind(String::new()))),
                code => {
                    *at = moved(code, *at, kinds::FOLDERS.len(), 10).unwrap_or(*at);
                    Next::Stay
                }
            },
            Self::Room(r) => r.key(code, cx),
            Self::Used { known, cursor } => {
                let len = known.as_ref().and_then(|k| k.as_ref().ok()).map_or(0, |v| v.all("weeks").len().min(5) + v.all("months").len());
                *cursor = moved(code, *cursor, len, 10).unwrap_or(*cursor);
                Next::Stay
            }
            Self::Backup { form, busy, done } => {
                if *busy {
                    return Some(Next::Stay);
                }
                let pressed = form.key(k);
                match pressed {
                    Pressed::Close => return None,
                    Pressed::Changed(SECRETS) => form.fields[PASSWORD].shown = form.on(SECRETS),
                    Pressed::Go(OUTPUT) => {
                        let form::Value::More(dir) = &form.fields[OUTPUT].value else { return Some(Next::Stay) };
                        return Some(Next::Choose(Use::Backup, dir.clone()));
                    }
                    Pressed::Go(SAVE) => {
                        let password = if form.on(SECRETS) { form.text(PASSWORD) } else { String::new() };
                        if form.on(SECRETS) && password.chars().count() < 8 {
                            form.err = "The password needs at least 8 characters.".into();
                            return Some(Next::Stay);
                        }
                        let form::Value::More(dir) = &form.fields[OUTPUT].value else { return Some(Next::Stay) };
                        (*busy, *done) = (true, String::new());
                        return Some(Next::run(save(if dir.is_empty() { downloads(s) } else { dir.clone() }, password)));
                    }
                    _ => {}
                }
                Next::Stay
            }
            Self::Load(l) => l.key(code),
            Self::Telegram(t) => match t.key(k) {
                Some(next) => next,
                None => return None,
            },
            Self::Update(known) => {
                let Some(Ok(v)) = known else { return Some(Next::Stay) };
                let action = match &v.text("step")[..] {
                    "out" if v.is("can") => "install",
                    "none" | "out" => "look",
                    _ => return Some(Next::Stay),
                };
                if !matches!(code, KeyCode::Enter | KeyCode::Char(' ')) {
                    return Some(Next::Stay);
                }
                Next::run(Web::post("/api/update", json!({ "action": action }), |m, r| {
                    match r {
                        Ok(v) => {
                            if let Some(Self::Update(known)) = shown(m) {
                                *known = Some(Ok(v));
                            }
                        }
                        Err(e) => m.fail(&e),
                    }
                    None
                }))
            }
        })
    }

    pub fn keys(&self) -> &'static [Key] {
        match self {
            Self::Kinds(_) => KINDS_KEYS,
            Self::Room(_) => ROOM_KEYS,
            Self::Used { .. } => USED_KEYS,
            Self::Backup { .. } => FORM_KEYS,
            Self::Load(_) => LOAD_KEYS,
            Self::Update(_) => UPDATE_KEYS,
            Self::Telegram(_) => TELEGRAM_KEYS,
        }
    }

    pub fn draw(&self, page: &mut Page, cx: &Context, s: &Settings) {
        match self {
            Self::Kinds(at) => draw_kinds(page, s, *at),
            Self::Room(r) => r.draw(page, cx),
            Self::Used { known, cursor } => draw_used(page, known, *cursor),
            Self::Backup { form, busy, done } => {
                page.title("Back up", "");
                page.keys(&[("enter", "change"), ("tab", "next"), ("?", "help"), ("esc", "back")]);
                let parts = "Settings, servers, the channels you follow, TV lists and the list of your downloads. The downloaded files aren’t in it.";
                page.aside("What goes in", vec![soft(parts).into()]);
                form.draw(page);
                page.gap();
                match (*busy, &done[..]) {
                    (true, _) => page.text(soft("Saving…")),
                    (_, "") => {}
                    (_, path) => page.text(Line::from(vec![tick(true), format!(" Saved as {path}").into()])),
                }
            }
            Self::Load(l) => l.draw(page),
            Self::Update(known) => draw_update(page, known),
            Self::Telegram(t) => t.draw(page),
        }
    }
}

const TELEGRAM: &str = "/api/telegram";
const TOKEN: usize = 0;
const API_ID: usize = 1;
const API_HASH: usize = 2;
const CONNECT: usize = 3;

/// Does something with Telegram and shows what's so after that.
fn telegram(method: &str, path: &str, body: Value) -> Effect {
    let then = |m: &mut Model, r: Result<Value>| {
        let failed = r.as_ref().err().map(|e| format!("{e:#}"));
        if let Some(Upkeep::Telegram(t)) = shown(m) {
            t.busy = false;
            match (r, &mut t.form, failed) {
                (Ok(v), ..) => t.heard(Ok(v)),
                (_, Some(f), Some(e)) => f.err = super::model::capital(&e),
                (Err(e), ..) => m.fail(&e),
            }
        }
        None
    };
    Web::new(method, format!("{TELEGRAM}{path}"), body, then).into()
}

impl Telegram {
    fn state(&self) -> Option<(String, &Value)> {
        let v = self.known.as_ref()?.as_ref().ok()?;
        Some((v.text("state"), v))
    }

    fn heard(&mut self, r: Result<Value, String>) {
        if r.is_err() && self.known.is_some() {
            return;
        }
        self.known = Some(r);
        let off = self.state().is_some_and(|(s, _)| s == "off");
        if !off {
            self.form = None;
        } else if self.form.is_none() {
            let form = Form::new(vec![
                Field::new("Bot token", form::Value::Secret(String::new()))
                    .help("Send /newbot to @BotFather in Telegram, and it gives you one."),
                Field::text("API ID", "").empty("").help("Sign in at my.telegram.org and open “API development tools”."),
                Field::new("API hash", form::Value::Secret(String::new())).help("It’s on the same page as the API ID."),
                Field::new("Connect", form::Value::Button { main: true }),
            ]);
            self.form = Some(form);
        }
    }

    /// `None` once it's to be closed.
    fn key(&mut self, k: KeyEvent) -> Option<Next> {
        if self.busy {
            return Some(Next::Stay);
        }
        if let Some(form) = &mut self.form {
            match form.key(k) {
                Pressed::Close => return None,
                Pressed::Go(CONNECT) => {
                    let [token, id, hash] = [TOKEN, API_ID, API_HASH].map(|i| form.text(i).trim().to_string());
                    if token.is_empty() || id.is_empty() || hash.is_empty() {
                        form.err = "All three are needed.".into();
                        return Some(Next::Stay);
                    }
                    (self.busy, form.err) = (true, String::new());
                    return Some(Next::run(telegram("POST", "/connect", json!({ "token": token, "api_id": id, "api_hash": hash }))));
                }
                _ => return Some(Next::Stay),
            }
        }
        let Some((state, v)) = self.state() else { return Some(Next::Stay) };
        Some(match (&state[..], plain(k)) {
            ("code", KeyCode::Char('c') | KeyCode::Enter) => {
                let code = v.text("code");
                Next::run(Effect::then(move |m| {
                    m.say("Copied".to_string());
                    Some(Effect::Copy(code))
                }))
            }
            ("code", KeyCode::Char('n')) => Next::run(telegram("DELETE", "/code", Value::Null)),
            ("on", KeyCode::Char('n') | KeyCode::Enter) => {
                self.busy = true;
                Next::run(telegram("POST", "/connect", json!({})))
            }
            (_, KeyCode::Char('d')) => {
                let yes = |_: &mut Model, _| Some(telegram("DELETE", "", Value::Null));
                let line = "The bot is signed out and forgotten here. What it has sent stays in Telegram.";
                Next::Pop(Pop::ask("Disconnect Telegram?", line, "disconnect", yes))
            }
            _ => Next::Stay,
        })
    }

    fn draw(&self, page: &mut Page) {
        page.title("Telegram", "");
        let about = "Your own bot sends what you download to a private channel of yours. Only godl on this computer and Telegram have anything to do with it. Up to 2 GB a file.";
        page.aside("What it does", vec![soft(about).into()]);
        if let Some(form) = &self.form {
            page.keys(&[("enter", "change"), ("tab", "next"), ("?", "help"), ("esc", "back")]);
            form.draw(page);
            if self.busy {
                page.gap();
                page.text(soft("Signing your bot in…"));
            }
            return;
        }
        let (state, v) = match &self.known {
            None => return page.text("Opening…"),
            Some(Err(e)) => return page.note(BAD, e),
            Some(Ok(v)) => (v.text("state"), v),
        };
        let bot = format!("@{}", v.text("bot"));
        if state == "code" {
            page.keys(&[("c", "copy the code"), ("n", "never mind"), ("d", "disconnect"), ("esc", "back")]);
            page.text(format!("{bot} is ready. Add it to your private channel as an admin that may post, then post this code there:"));
            page.gap();
            page.text(bold(format!("    {}", v.text("code"))));
            page.gap();
            page.text(soft("Or send it to the bot itself. Waiting for it…"));
        } else {
            page.keys(&[("n", "another channel"), ("d", "disconnect"), ("esc", "back")]);
            let to = if v.is("own") { "Your chat with the bot".into() } else { v.text("chat") };
            for (name, value, here) in [("Bot", bot, false), ("Sends to", to, true)] {
                page.row(Row { left: vec![name.into()], right: vec![soft(value)], here, ..Default::default() });
            }
            if self.busy {
                page.text(soft("Asking Telegram…"));
            }
            page.gap();
            page.text(soft(match v.int("waiting") {
                0 => "Nothing waits to be sent.".into(),
                n => format!("{} to be sent", count(n as usize, "download")),
            }));
        }
        if !v.text("error").is_empty() {
            page.note(BAD, &super::model::capital(&v.text("error")));
        }
    }
}

fn save(dir: String, password: String) -> Effect {
    backup(Ask::Make { parts: vec![], password }, move |m, r| {
        let failed = |m: &mut Model, e: &anyhow::Error| {
            if let Some(Upkeep::Backup { busy, .. }) = shown(m) {
                *busy = false;
            }
            m.fail(e);
            None
        };
        let data = match r {
            Ok(a) => a.data,
            Err(e) => return failed(m, &e),
        };
        let write = move || {
            let path = Path::new(&dir).join(backup::file_name());
            // Never in place of an earlier one.
            let free = |n: usize| if n < 2 { path.clone() } else { path.with_extension(format!("{n}.godl")) };
            let path = (1..).map(free).find(|p| !p.exists()).context("there’s no name left")?;
            fs::create_dir_all(&dir)?;
            paths::write_private(&path, &BASE64_STANDARD.decode(&data)?).with_context(|| format!("saving {}", path.display()))?;
            anyhow::Ok(paths::to_string(&path))
        };
        Some(Effect::work(write, move |m, r| match r {
            Ok(path) => {
                if let Some(Upkeep::Backup { busy, done, .. }) = shown(m) {
                    (*busy, *done) = (false, format::shorten_home(&path));
                }
                None
            }
            Err(e) => failed(m, &e),
        }))
    })
}

fn downloads(s: &Settings) -> String {
    if s.download_dir.is_empty() {
        paths::usual_downloads_dir().map(|d| paths::to_string(&d)).unwrap_or_default()
    } else {
        s.download_dir.clone()
    }
}

/// Where a kind goes, as far as that's been chosen.
fn place(s: &Settings, kind: &str) -> String {
    paths::to_string(&kinds::folder(kind, &s.sort_folders, Path::new(&downloads(s))))
}

fn draw_kinds(page: &mut Page, s: &Settings, at: usize) {
    page.title("Choose the folders", if s.sort { "" } else { "used once “Sort into folders” is on" });
    page.keys(&[("enter", "choose folder"), ("u", "usual one"), ("?", "help"), ("esc", "back")]);
    for (i, (kind, name)) in kinds::FOLDERS.iter().enumerate() {
        let here = i == at;
        let name = if here { bold(*name) } else { (*name).into() };
        let own = s.sort_folders.get(*kind).is_some_and(|d| !d.is_empty());
        let dir = format::shorten_home(&place(s, kind));
        page.row(Row { left: vec![name], right: vec![if own { dir.into() } else { soft(dir) }], here, ..Default::default() });
    }
    let what = match kinds::FOLDERS[at].0 {
        "film" => "Films, series and anything from a channel.",
        "note" => "Songs, albums and audiobooks.",
        "picture" => "Photos and drawings.",
        "doc" => "PDFs, books, tables and texts.",
        "app" => "What installs something.",
        _ => "ZIP, RAR and 7z files that stay as they are.",
    };
    page.aside(kinds::FOLDERS[at].1, vec![soft(what).into(), soft("What’s here already stays where it is.").into()]);
}

impl Room {
    fn all(&self) -> Vec<(String, &Value)> {
        self.known.as_ref().and_then(|k| k.as_ref().ok()).map(pieces).unwrap_or_default()
    }

    fn key(&mut self, code: KeyCode, cx: &Context) -> Next {
        let all: Vec<(String, Value)> = self.all().into_iter().map(|(under, i)| (under, i.clone())).collect();
        let at = self.cursor.min(all.len().saturating_sub(1));
        match code {
            KeyCode::Char(' ') => {
                if let Some((_, i)) = all.get(at) {
                    let it = mark(i);
                    if !self.ticked.remove(&it) {
                        self.ticked.insert(it);
                    }
                    self.cursor = (at + 1).min(all.len() - 1);
                }
            }
            KeyCode::Char('W') => self.ticked.extend(all.iter().filter(|(under, _)| under.starts_with("You")).map(|(_, i)| mark(i))),
            KeyCode::Enter => return all.get(at).map_or(Next::Stay, |(_, i)| Next::Open(i.text("job"))),
            KeyCode::Char('d') => {
                // One that's in two groups goes once.
                let mut had = HashSet::new();
                let some: Vec<&Value> =
                    all.iter().map(|(_, i)| i).filter(|i| self.ticked.contains(&mark(i)) && had.insert(mark(i))).collect();
                if some.is_empty() {
                    return Next::Say("Tick something first, with space.".into());
                }
                let size = format::bytes(some.iter().map(|i| i.int("size")).sum());
                let items: Vec<Value> =
                    some.iter().map(|i| json!({ "job": i["job"], "files": i["files"].as_array().cloned().unwrap_or_default() })).collect();
                let line = match bin_it::has_one() {
                    true => format!("They go to the {}. There’s only more room once that’s emptied.", bin_it::NAME),
                    false => "They can’t be brought back.".into(),
                };
                let title = format!("Delete {}, {size}?", count(items.len(), "download"));
                let yes = move |_: &mut Model, _| {
                    Some(Web::post("/api/room", json!({ "items": items }), |m, r| {
                        if let Some(Upkeep::Room(r)) = shown(m) {
                            r.ticked.clear();
                        }
                        m.done(r, "Deleted");
                        Some(Upkeep::ask("/api/room", Duration::ZERO))
                    }))
                };
                return Next::Pop(Pop::ask(title, line, "delete", yes).no("keep"));
            }
            code => self.cursor = moved(code, at, all.len(), cx.page()).unwrap_or(at),
        }
        Next::Stay
    }

    fn draw(&self, page: &mut Page, cx: &Context) {
        page.title("Room on the disk", "");
        page.keys(&[("space", "tick"), ("W", "tick watched"), ("d", "delete"), ("enter", "open"), ("?", "help"), ("esc", "back")]);
        let v = match &self.known {
            None => return page.text("Opening…"),
            Some(Err(e)) => return page.note(BAD, e),
            Some(Ok(v)) => v,
        };
        let (free, disk) = (cx.also.free, cx.also.disk);
        if disk > 0 {
            let used = Bar::to(format::fraction(disk - free, disk));
            page.row(
                Row {
                    left: vec!["Used".into()],
                    right: vec![soft(format!("{} free of {}", format::bytes(free), format::bytes(disk)))],
                    ..Default::default()
                }
                .bar(used),
            );
        }
        for d in v.all("disks").iter().filter(|d| d.int("short") > 0) {
            let (n, more) = (d.int("waits") as usize, format::bytes(d.int("short")));
            page.text(format!(
                "{} for room in {}. {more} has to go.",
                count(n, "download") + if n == 1 { " waits" } else { " wait" },
                format::shorten_home(&d.text("folder"))
            ));
        }
        let all = self.all();
        if all.is_empty() {
            page.gap();
            return page.text(soft("There’s nothing here to delete."));
        }
        let mut had = HashSet::new();
        let size: i64 = all.iter().filter(|(_, i)| self.ticked.contains(&mark(i)) && had.insert(mark(i))).map(|(_, i)| i.int("size")).sum();
        if size > 0 {
            page.note(GOOD, &format!("{} ticked, {}", had.len(), format::bytes(size)));
        }
        let at = self.cursor.min(all.len() - 1);
        let i = all[at].1;
        let mut about = vec![bold(i.text("name")).into(), fact("size", format::bytes(i.int("size")))];
        if let Some(v) = cx.jobs.iter().find(|v| v.job.id == i.text("job")) {
            about.extend([fact("came", super::words::came(v, Local::now())), fact("into", super::words::folder(&v.job))]);
        }
        page.aside("Chosen", about);
        page.list(
            all.len(),
            at,
            |n| if n == 0 || all[n].0 != all[n - 1].0 { 3 } else { 1 },
            |n| {
                let (under, i) = &all[n];
                let mut rows = vec![];
                if n == 0 || *under != all[n - 1].0 {
                    rows.extend([Row::default(), Line::from(dim(under.clone())).into()]);
                }
                let on = self.ticked.contains(&mark(i));
                rows.push(Row::new(tick(on), vec![i.text("name").into()], soft(format::bytes(i.int("size")))).here(n == at));
                rows
            },
        );
    }
}

fn draw_used(page: &mut Page, known: &Known, cursor: usize) {
    page.title("How much was downloaded", "counted by godl, for this computer");
    page.keys(&[("esc", "back")]);
    let v = match known {
        None => return page.text("Opening…"),
        Some(Err(e)) => return page.note(BAD, e),
        Some(Ok(v)) => v,
    };
    let (weeks, months) = (v.all("weeks"), v.all("months"));
    let now = Local::now().date_naive();
    let mut at = 0;
    for (heading, all, week) in [("By week", &weeks[..weeks.len().min(5)], true), ("By month", months, false)] {
        let most = all.iter().map(|s| s.int("total")).max().unwrap_or(0).max(1);
        page.heading(heading);
        for s in all {
            let name = usage_line(&s.text("from"), week, now);
            let bar = Bar::to(s.int("total") as f64 / most as f64);
            page.row(
                Row {
                    left: vec![name.clone().into()],
                    right: vec![soft(format::bytes(s.int("total")))],
                    here: at == cursor,
                    ..Default::default()
                }
                .bar(bar),
            );
            if at == cursor {
                let parts = s.all("parts").iter().filter(|p| p[1].as_i64() > Some(0));
                let lines = parts.map(|p| fact(p[0].as_str().unwrap_or_default(), format::bytes(p[1].as_i64().unwrap_or(0))));
                let lines: Vec<_> = lines.collect();
                page.aside(name, if lines.is_empty() { vec![soft("Nothing came then.").into()] } else { lines });
            }
            at += 1;
        }
    }
}

impl Load {
    fn key(&mut self, code: KeyCode) -> Next {
        if self.busy {
            return Next::Stay;
        }
        match code {
            KeyCode::Char(' ') => self.on[self.cursor] ^= true,
            KeyCode::Enter => {
                let parts: Vec<String> = self.about.parts.iter().zip(&self.on).filter(|(_, on)| **on).map(|(p, _)| p.id.clone()).collect();
                let secrets = self.on.get(self.about.parts.len()) == Some(&true);
                if parts.is_empty() {
                    return Next::Say("Tick something first, with space.".into());
                }
                self.busy = true;
                let ask = Ask::Load { data: self.data.clone(), password: self.password.clone(), choice: Choice { parts, secrets } };
                return Next::run(backup(ask, |m, r| {
                    match r {
                        Ok(a) => {
                            let said = a.parts.iter().map(|p| {
                                if p.id == "settings" { "settings replaced".into() } else { format!("{}: {} added", p.title, p.added) }
                            });
                            let said = said.chain(a.notes).collect::<Vec<_>>().join(". ");
                            let shown = m.show(super::model::Section::Settings);
                            m.say(said);
                            return shown;
                        }
                        Err(e) => {
                            if let Some(Upkeep::Load(l)) = shown(m) {
                                l.busy = false;
                            }
                            m.fail(&e);
                        }
                    }
                    None
                }));
            }
            code => self.cursor = moved(code, self.cursor, self.on.len(), 10).unwrap_or(self.cursor),
        }
        Next::Stay
    }

    fn draw(&self, page: &mut Page) {
        let a = &self.about;
        let made = Local.timestamp_opt(a.made, 0).single().map(|t: DateTime<Local>| t.format("%-d %B %Y").to_string()).unwrap_or_default();
        page.title("Load a backup", format!("from {made}, godl {}", a.version));
        page.keys(&[("space", "tick"), ("enter", "load"), ("?", "help"), ("esc", "back")]);
        if self.busy {
            return page.text(soft("Loading it…"));
        }
        for (i, p) in a.parts.iter().enumerate() {
            let says = if p.id == "settings" { "they replace yours".into() } else { p.count.to_string() };
            page.row(Row::new(tick(self.on[i]), vec![p.title.clone().into()], soft(says)).here(self.cursor == i));
        }
        if !a.secrets.is_empty() {
            let i = a.parts.len();
            page.row(Row::new(tick(self.on[i]), vec!["Passwords and keys".into()], soft("they replace yours")).here(self.cursor == i));
        }
        let (title, lines) = match a.parts.get(self.cursor) {
            Some(p) if p.id == "settings" => {
                (p.title.clone(), vec![soft("Speed, folders, quality and so on. Your own are replaced.").into()])
            }
            Some(p) => {
                let more = p.count.saturating_sub(p.names.len());
                let names = p.names.join(", ") + &if more > 0 { format!(" and {more} more") } else { String::new() };
                (p.title.clone(), vec![soft(names).into(), soft("They’re added to those you have.").into()])
            }
            None => ("Passwords and keys".into(), a.secrets.iter().map(|s| soft(s.clone()).into()).collect()),
        };
        page.aside(title, lines);
    }
}

fn draw_update(page: &mut Page, known: &Known) {
    let mine = env!("CARGO_PKG_VERSION");
    page.title("Updates", format!("this is {mine}"));
    page.keys(&[("enter", "update"), ("?", "help"), ("esc", "back")]);
    let v = match known {
        None => return page.text("Opening…"),
        Some(Err(e)) => return page.note(BAD, e),
        Some(Ok(v)) => v,
    };
    let (new, looked) = (v.text("version"), v.int("looked"));
    let button = |page: &mut Page, text: &str| {
        page.gap();
        page.row(Row { left: vec![text.to_string().into()], button: Some(true), here: true, ..Default::default() });
    };
    match &v.text("step")[..] {
        "looking" => page.text("Looking for a newer one…"),
        "installing" => page.text(format!("Installing godl {new}. Downloads stop for a moment, and go on where they were. Start “godl” again afterwards to have the new screens.")),
        "out" => {
            page.text(bold(format!("godl {new} is out.")));
            if v.is("can") {
                page.text(soft("Downloads stop for a moment, and go on where they were."));
                button(page, "Update now");
            } else {
                page.text(soft("This one was installed by your system’s package manager, which also updates it. Or get it at github.com/haritejakoduri/godl/releases."));
                button(page, "Look again");
            }
        }
        _ => {
            page.text(if looked > 0 { format!("You have the latest, godl {mine}.") } else { format!("This is godl {mine}.") });
            button(page, "Look again");
        }
    }
    if !v.text("trouble").is_empty() {
        page.note(BAD, &v.text("trouble"));
    }
    if let Some(t) = Local.timestamp_opt(looked, 0).single().filter(|_| looked > 0) {
        page.aside("Last looked", vec![super::words::ago(t, Local::now()).into()]);
    }
}
