//! Picking files off a saved server: add it, then walk its folders and
//! queue what's wanted.

use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

use anyhow::{Result, bail};
use chrono::{DateTime, Local};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::Span;
use serde_json::json;

use super::{
    effects::{Ask, Effect, Web},
    form::{Field, Form, Pressed, Value},
    input::Search,
    kept::{Folders, Kept},
    list::fact,
    model::{Context, Next, plain},
    page::{Key, Page, Row, bold, moved, tick},
    paint::{BAD, SOFT},
    sort::{self, EntrySort},
};
use crate::{
    connections::{Book, Connection, Kind},
    format, kinds, remote,
    webdav::{Client, Entry},
};

pub const KEYS: &[Key] = &[
    ("enter", "Open a folder"),
    ("left", "Up to the folder it's in"),
    ("space", "Choose it, or not"),
    ("d", "Download what's chosen, or this one"),
    ("D", "Download this whole folder"),
    ("o", "Watch it without downloading"),
    ("/", "Search"),
    ("t  T", "Sort by something else, the other way round"),
    ("F", "Show only videos, only music…"),
    ("V", "Choose all, or none"),
    ("r", "Look again at what’s in this folder"),
    ("esc", "Back to the servers"),
];

/// What's behind a connection.
#[derive(Clone)]
pub enum Server {
    Dav(Client),
    /// The link to where it begins, with the login in it.
    Ftp(String),
}

impl Server {
    fn connect(c: &Connection) -> Result<Self> {
        Ok(match c.kind {
            Kind::WebDav => Self::Dav(Client::connect(c)?),
            Kind::Ftp if c.username.is_empty() => Self::Ftp(c.url.clone()),
            Kind::Ftp => Self::Ftp(remote::with_login(&c.url, &c.username, &c.password)?),
        })
    }

    pub async fn list(&self, dir: &str) -> Result<Vec<Entry>> {
        match self {
            Self::Dav(client) => client.list(dir).await,
            Self::Ftp(link) => remote::list(link, dir, &Arc::new(remote::Keys::own()?)).await,
        }
    }
}

#[derive(Default)]
pub struct Browse {
    pub conns: Vec<Connection>,
    pub form: Option<Form>,
    /// Whether the one that's being filled in answers.
    tried: Option<Result<usize>>,
    /// Browsing one, once it's picked.
    pub folder: Option<Folder>,
}

/// In the place of a name, for one that has none yet.
const TRIED: &str = "";

const TRY: usize = 6;

impl Browse {
    /// Shows what's saved by now. It may well be nothing.
    pub fn enter(&mut self, book: &Book) -> Result<()> {
        self.conns = book.list()?;
        Ok(())
    }

    pub fn typing(&self) -> bool {
        match &self.folder {
            Some(f) => f.search.typing(),
            None => self.form.as_ref().is_some_and(Form::typing),
        }
    }

    /// How an open folder is sorted.
    pub fn sorted(&self) -> Option<(EntrySort, bool)> {
        self.folder.as_ref().map(|f| (f.order.sort, f.order.reversed))
    }

    /// Begins to fill one in.
    pub fn add(&mut self) {
        let mut form = Form::new(vec![
            Field::text("Address", "").empty("https://…/dav, sftp://… or ftp://…"),
            Field::text("Name", "").help("What to call it here. Letters, digits, - and _.").check(named),
            Field::text("Username", ""),
            Field::new("Password", Value::Secret(String::new())),
            Field::new("Skip the certificate check", Value::Toggle(false))
                .help("For a server of your own that made its certificate itself."),
            Field::new("Save server", Value::Button { main: true }),
            Field::new("Try it", Value::Button { main: false }),
        ]);
        form.edit();
        (self.form, self.tried) = (Some(form), None);
    }

    pub fn open(&mut self, at: usize, book: &Book) -> Result<Next> {
        let Some(conn) = self.conns.get(at) else { return Ok(Next::Stay) };
        let mut f = Folder::open(conn.clone(), Kept::read(book).folders)?;
        let ask = f.go("/".into());
        self.folder = Some(f);
        Ok(ask)
    }

    /// While one of its own screens is open. `None` leads back to the rest.
    pub fn key(&mut self, k: KeyEvent, cx: &Context) -> Option<Next> {
        if let Some(f) = &mut self.folder {
            let next = f.key(k, cx);
            if next.is_none() {
                self.folder = None;
            }
            return Some(next.unwrap_or(Next::Stay));
        }
        let form = self.form.as_mut()?;
        match form.key(k) {
            Pressed::Changed(0) => form.fields[4].shown = !remote::is(form.text(0).trim()),
            Pressed::Nothing | Pressed::Changed(_) => {}
            Pressed::Close => self.form = None,
            Pressed::Go(TRY) => match connection(form).and_then(|c| Server::connect(&c)) {
                Ok(at) => {
                    form.said = "Trying it…";
                    return Some(Next::Ask(Ask::List { at, server: TRIED.into(), dir: "/".into() }));
                }
                Err(e) => form.err = format!("{e:#}"),
            },
            Pressed::Go(_) => {
                let done = connection(form).and_then(|c| {
                    let name = c.name.clone();
                    Server::connect(&c)?;
                    cx.book.add(c)?;
                    Ok(name)
                });
                match done.and_then(|name| self.enter(cx.book).map(|()| name)) {
                    Ok(name) => {
                        self.form = None;
                        return Some(Next::Say(format!("“{name}” saved")));
                    }
                    Err(e) => self.form.iter_mut().for_each(|f| f.err = format!("{e:#}")),
                }
            }
        }
        Some(Next::Stay)
    }

    pub fn listed(&mut self, server: &str, dir: String, entries: Result<Vec<Entry>>) {
        if server == TRIED {
            if let Some(form) = &mut self.form {
                form.said = "";
                match entries {
                    Ok(_) => form.said = "It works. Save it, and look through it.",
                    Err(e) => form.err = format!("{e:#}"),
                }
            }
            return;
        }
        if let Some(f) = self.folder.as_mut().filter(|f| f.conn.name == server && f.loading.as_ref() == Some(&dir)) {
            f.listed(dir, entries);
        }
    }

    pub fn draw_form(&self, page: &mut Page) {
        let Some(form) = &self.form else { return };
        let kind = match form.text(0).trim().split_once("://") {
            Some(("sftp", _)) => "SFTP, going by the address",
            Some(("ftp" | "ftps", _)) => "FTP, going by the address",
            Some(("http" | "https", _)) => "WebDAV, going by the address",
            _ => "WebDAV, FTP or SFTP",
        };
        page.popup("Add a server", kind);
        page.keys(&[("enter", "change"), ("tab", "next"), ("esc", "back")]);
        form.draw(page);
    }
}

fn named(name: &str) -> Result<()> {
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("A name can only have letters, digits, - and _ in it.");
    }
    Ok(())
}

/// The form's server, held to the rules of "godl connection add".
fn connection(f: &Form) -> Result<Connection> {
    let [url, name, username] = [0, 1, 2].map(|i| f.text(i).trim().to_string());
    if url.is_empty() {
        bail!("It needs an address.");
    }
    let ftp = remote::is(&url);
    if !ftp && !url.starts_with("http://") && !url.starts_with("https://") {
        bail!("The address must start with https://, http://, sftp:// or ftp://");
    }
    if name.is_empty() {
        bail!("It needs a name.");
    }
    Ok(Connection {
        name,
        kind: if ftp { Kind::Ftp } else { Kind::WebDav },
        url,
        username,
        password: f.text(3),
        insecure: f.on(4),
        created_at: Default::default(),
    })
}

pub struct Folder {
    conn: Connection,
    server: Server,
    /// The folder on screen, starting with "/".
    pub path: String,
    entries: Vec<Entry>,
    /// `entries` as filtered and sorted, which the cursor indexes.
    pub shown: Vec<Entry>,
    pub cursor: usize,
    pub selected: BTreeSet<String>,
    /// Every folder listed so far, so going back to one is instant. Lives
    /// as long as this server is open, which bounds how stale it gets.
    seen: HashMap<String, Vec<Entry>>,
    /// The folder being listed.
    pub loading: Option<String>,
    err: String,
    /// That's because the server has another key than before.
    new_key: bool,
    /// What it's narrowed down to, until another folder is opened.
    search: Search,
    order: Folders,
    /// What the cursor goes to once the next folder is listed.
    back: String,
}

/// Room for "1023.9 MiB".
const SIZE_WIDTH: usize = 10;
/// Narrower than this, names need the date column's room more.
const DATES_FROM: usize = 60;

impl Folder {
    pub fn open(conn: Connection, order: Folders) -> Result<Self> {
        Ok(Self {
            server: Server::connect(&conn)?,
            conn,
            path: "/".into(),
            entries: vec![],
            shown: vec![],
            cursor: 0,
            selected: BTreeSet::new(),
            seen: HashMap::new(),
            loading: None,
            err: String::new(),
            new_key: false,
            search: Search::default(),
            order,
            back: String::new(),
        })
    }

    pub fn arrange(&mut self) {
        let only = &self.order.only[..];
        let fits = |e: &&Entry| e.is_dir || only.is_empty() || kinds::type_of(e.name()) == Some(only);
        self.shown = self.entries.iter().filter(fits).filter(|e| self.search.finds(e.name())).cloned().collect();
        sort::entries(&mut self.shown, self.order.sort, self.order.reversed);
    }

    fn current(&self) -> Option<&Entry> {
        self.shown.get(self.cursor).filter(|_| self.loading.is_none())
    }

    fn show(&mut self, dir: String, entries: Vec<Entry>) {
        (self.path, self.entries) = (dir, entries);
        self.arrange();
        let back = std::mem::take(&mut self.back);
        self.cursor = self.shown.iter().position(|e| e.path == back).unwrap_or(0);
    }

    fn go(&mut self, dir: String) -> Next {
        // A search made for one folder would silently hide things in
        // the next.
        self.search = Search::default();
        self.err.clear();
        if let Some(entries) = self.seen.get(&dir) {
            self.show(dir, entries.clone());
            return Next::Stay;
        }
        self.loading = Some(dir.clone());
        Next::Ask(Ask::List { at: self.server.clone(), server: self.conn.name.clone(), dir })
    }

    fn listed(&mut self, dir: String, entries: Result<Vec<Entry>>) {
        self.loading = None;
        match entries {
            Ok(entries) => {
                self.seen.insert(dir.clone(), entries.clone());
                self.show(dir, entries);
            }
            Err(e) => {
                // Still in the folder it was opened from, to try again.
                self.new_key = e.is::<remote::NewKey>();
                self.err = format!("{e:#}");
                self.back.clear();
                self.arrange();
            }
        }
    }

    /// `None` leads back to the servers.
    fn key(&mut self, k: KeyEvent, cx: &Context) -> Option<Next> {
        let was = self.search.query.clone();
        if self.search.key(k) {
            self.arrange();
            if self.search.query != was {
                self.cursor = 0;
            }
            return Some(Next::Stay);
        }
        let page = usize::from(cx.size.1) / 2;
        match plain(k) {
            KeyCode::Esc => return None,
            KeyCode::Char('y') if self.new_key => {
                let Server::Ftp(link) = &self.server else { return Some(Next::Stay) };
                let (link, dir) = (link.clone(), self.path.clone());
                self.loading = Some(dir.clone());
                (self.new_key, self.err) = (false, String::new());
                let ask = Ask::List { at: self.server.clone(), server: self.conn.name.clone(), dir };
                let trust = Web::post("/api/server/trust", json!({ "link": link }), move |m, r| match r {
                    Ok(_) => Some(Effect::Ask(m.opened, ask)),
                    Err(e) => {
                        m.fail(&e);
                        None
                    }
                });
                return Some(Next::run(trust));
            }
            KeyCode::Char(c @ ('t' | 'T' | 'F')) => {
                match c {
                    't' => self.order.sort = self.order.sort.next(),
                    'T' => self.order.reversed = !self.order.reversed,
                    _ => self.order.only = sort::next_kind(&self.entries, &self.order.only).into(),
                }
                Kept::change(cx.book, |k| k.folders = self.order.clone());
                self.arrange();
                self.cursor = 0;
            }
            KeyCode::Char('V') if self.loading.is_none() => {
                let all = || self.shown.iter().map(|e| &e.path);
                if all().all(|p| self.selected.contains(p)) {
                    all().for_each(|p| _ = self.selected.remove(p));
                } else {
                    self.selected.extend(all().cloned());
                }
            }
            KeyCode::Char('r') if self.loading.is_none() => {
                self.back = self.current().map(|e| e.path.clone()).unwrap_or_default();
                self.seen.remove(&self.path);
                let search = std::mem::take(&mut self.search);
                let ask = self.go(self.path.clone());
                self.search = search;
                return Some(ask);
            }
            KeyCode::Char('/') if self.loading.is_none() => self.search.begin(),
            KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h') if self.loading.is_none() => {
                if self.path == "/" {
                    return None;
                }
                let up = self.path.trim_end_matches('/');
                let up = up[..=up.rfind('/').unwrap_or(0)].to_string();
                self.back = self.path.clone();
                return Some(self.go(up));
            }
            KeyCode::Enter | KeyCode::Right => {
                if let Some(e) = self.current().filter(|e| e.is_dir) {
                    let dir = e.path.clone();
                    return Some(self.go(dir));
                }
            }
            KeyCode::Char(' ') => {
                if let Some(path) = self.current().map(|e| e.path.clone()) {
                    if !self.selected.remove(&path) {
                        self.selected.insert(path);
                    }
                    self.cursor = (self.cursor + 1).min(self.shown.len() - 1);
                }
            }
            KeyCode::Char('d') if !self.selected.is_empty() => {
                let all = std::mem::take(&mut self.selected);
                return Some(self.fetch(all.into_iter().collect()));
            }
            KeyCode::Char('d') => return Some(self.current().map_or(Next::Stay, |e| self.fetch(vec![e.path.clone()]))),
            // The folder being looked at. Its own entry is one level up,
            // out of the cursor's reach.
            KeyCode::Char('D') if self.loading.is_none() => return Some(self.fetch(vec![self.path.clone()])),
            KeyCode::Char('o') => {
                if let (Some(e), Server::Ftp(link)) = (self.current().filter(|e| !e.is_dir), &self.server) {
                    let play = Effect::PlayLink { link: remote::inside(link, e.path.trim_start_matches('/')), format: String::new() };
                    return Some(Next::Run("Starting the player…".into(), play));
                }
                if let Some(e) = self.current().filter(|e| !e.is_dir) {
                    let play = Effect::PlayRemote { conn: self.conn.clone(), path: e.path.clone() };
                    return Some(Next::Run("Starting the player…".into(), play));
                }
            }
            code => self.cursor = moved(code, self.cursor, self.shown.len(), page).unwrap_or(self.cursor),
        }
        Some(Next::Stay)
    }

    fn fetch(&self, paths: Vec<String>) -> Next {
        if let Server::Ftp(link) = &self.server {
            let links: Vec<String> = paths.iter().map(|p| remote::inside(link, p.trim_start_matches('/'))).collect();
            let start = Web::post("/api/jobs", json!({ "type": "url", "links": links }), |m, r| {
                m.started(r);
                None
            });
            return Next::Run("Starting…".into(), start);
        }
        Next::Run("Starting…".into(), Effect::Fetch { conn: self.conn.name.clone(), paths })
    }

    pub fn draw(&self, page: &mut Page) {
        let by = EntrySort::ALL[self.order.sort as usize].1.to_lowercase();
        let by = (self.order.sort != EntrySort::Name).then_some(&by[..]);
        let said = sort::said(sort::kind_name(&self.order.only), by, self.order.reversed);
        page.title(format!("{}:{}", self.conn.name, self.path), said.unwrap_or_default());
        page.keys(&match self.selected.len() {
            0 => {
                [("enter", "open"), ("space", "choose"), ("d", "download"), ("left", "up"), ("/", "search"), ("?", "help"), ("esc", "back")]
                    .to_vec()
            }
            _ => [("d", "download"), ("space", "choose"), ("enter", "open"), ("left", "up"), ("?", "help"), ("esc", "back")].to_vec(),
        });
        if let Some(e) = self.current() {
            let size = e.size.filter(|_| !e.is_dir).map(format::bytes);
            let changed = e.modified.map(|t| DateTime::<Local>::from(t).format("%-d %b %Y").to_string());
            let mut lines = vec![bold(e.name().to_string()).into()];
            lines.extend(size.map(|s| fact("size", s)));
            lines.extend(changed.map(|c| fact("changed", c)));
            page.aside("Chosen", lines);
        }
        if !self.selected.is_empty() {
            let size: i64 = self.entries.iter().filter(|e| self.selected.contains(&e.path)).filter_map(|e| e.size).sum();
            let size = if size > 0 { format!(", {}", format::bytes(size)) } else { String::new() };
            page.note(SOFT, &format!("{} chosen{size}, to your download folder", self.selected.len()));
        }
        page.note(BAD, &self.err);
        if self.new_key {
            page.note(SOFT, "If you know why, such as after it was set up again, press y to trust the new key.");
        }
        if let Some(row) = self.search.row(page.inner()) {
            page.row(row);
        }
        if self.loading.is_some() {
            return page.text("Opening…");
        }
        if self.shown.is_empty() {
            return page.text(match (&self.search.query[..], &self.err[..]) {
                ("", "") if !self.entries.is_empty() => "There are none of those here. F shows others.",
                ("", "") => "This folder is empty.",
                ("", _) => "",
                _ => "Nothing in this folder matches.",
            });
        }
        let dates = page.width >= DATES_FROM;
        page.list(
            self.shown.len(),
            self.cursor,
            |_| 1,
            |i| {
                let e = &self.shown[i];
                let name: Span = if e.is_dir { bold(format!("{}/", e.name())) } else { e.name().to_string().into() };
                let mut right = e.size.filter(|_| !e.is_dir).map_or_else(String::new, format::bytes);
                if let Some(t) = e.modified.filter(|_| dates) {
                    right = format!("{right:>SIZE_WIDTH$}{:>13}", DateTime::<Local>::from(t).format("%-d %b %Y").to_string());
                }
                let mark = if self.selected.contains(&e.path) { tick(true) } else { " ".into() };
                vec![Row::new(mark, vec![name], right).here(i == self.cursor)]
            },
        );
    }
}
