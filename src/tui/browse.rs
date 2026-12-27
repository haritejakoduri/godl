//! Picking files off a saved WebDAV server: choose or add the server, then
//! walk its folders and queue what's wanted.

use std::collections::{BTreeSet, HashMap};

use anyhow::{Result, bail};
use chrono::{DateTime, Local};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::Span;

use super::{
    effects::{Ask, Effect},
    form::{Field, Form, Pressed, Value},
    input::Search,
    model::{Context, Next, Section, plain},
    page::{Glass, Key, Page, Row, bold, moved, soft, tick},
    paint::{BAD, SOFT},
    sort::{self, EntrySort},
};
use crate::{
    connections::{Book, Connection, Kind},
    format, paths,
    webdav::{Client, Entry},
};

const LIST_KEYS: &[Key] = &[
    ("enter", "Look through it"),
    ("a", "Add a server"),
    ("d", "Remove it"),
    ("1-4", "Downloads, Servers, Share, Settings (or tab)"),
    ("q", "Quit; downloads go on"),
];

const FOLDER_KEYS: &[Key] = &[
    ("enter", "Open a folder"),
    ("left", "Up to the folder it's in"),
    ("space", "Choose it, or not"),
    ("d", "Download what's chosen, or this one"),
    ("D", "Download this whole folder"),
    ("o", "Watch it without downloading"),
    ("/", "Search"),
    ("t  T", "Sort by something else, the other way round"),
    ("esc", "Back to the servers"),
];

#[derive(Default)]
pub struct Browse {
    conns: Vec<Connection>,
    cursor: usize,
    form: Option<Form>,
    /// About the last thing done to the list, until the next key.
    msg: String,
    err: String,
    /// Browsing one, once it's picked.
    pub folder: Option<Folder>,
}

impl Browse {
    /// Shows what's saved by now. It may well be nothing: this is where the
    /// first server can be added.
    pub fn enter(&mut self, book: &Book) -> Result<()> {
        self.conns = book.list()?;
        self.cursor = self.cursor.min(self.conns.len().saturating_sub(1));
        Ok(())
    }

    pub fn typing(&self) -> bool {
        match &self.folder {
            Some(f) => f.search.typing(),
            None => self.form.as_ref().is_some_and(Form::typing),
        }
    }

    /// Whether a server is being filled in, which is to be finished or left
    /// before anything else.
    pub fn adding(&self, section: Section) -> bool {
        section == Section::Servers && self.folder.is_none() && self.form.is_some()
    }

    pub fn help(&self) -> &'static [Key] {
        if self.folder.is_some() { FOLDER_KEYS } else { LIST_KEYS }
    }

    pub fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        if let Some(f) = &mut self.folder {
            return f.key(k, cx).unwrap_or_else(|| {
                self.folder = None;
                Next::Stay
            });
        }
        if let Some(form) = &mut self.form {
            match form.key(k) {
                Pressed::Nothing | Pressed::Changed(_) => {}
                Pressed::Close => self.form = None,
                Pressed::Go(_) => {
                    if let Err(e) = connection(form).and_then(|c| self.add(c, cx.book))
                        && let Some(form) = &mut self.form
                    {
                        form.err = format!("{e:#}");
                    }
                }
            }
            return Next::Stay;
        }
        self.msg.clear();
        self.err.clear();
        let current = self.conns.get(self.cursor);
        match plain(k) {
            KeyCode::Esc => return Next::close(),
            KeyCode::Char('a') => {
                let mut form = Form::new(vec![
                    Field::text("Address", "").empty("https://cloud.example.com/remote.php/dav/files/you/"),
                    Field::text("Name", "").help("What to call it here. Letters, digits, - and _.").check(named),
                    Field::text("Username", ""),
                    Field::new("Password", Value::Secret(String::new())),
                    Field::new("Skip the certificate check", Value::Toggle(false))
                        .help("For a server of your own that made its certificate itself."),
                    Field::new("Save server", Value::Button { main: true }),
                ]);
                form.edit();
                self.form = Some(form);
            }
            KeyCode::Char('d' | 'x') => {
                if let Some(c) = current {
                    return Next::Forget(c.name.clone());
                }
            }
            KeyCode::Enter => {
                let Some(conn) = current else { return Next::Stay };
                match Folder::open(conn.clone()) {
                    Ok(mut f) => {
                        let ask = f.go("/".into());
                        self.folder = Some(f);
                        return ask;
                    }
                    Err(e) => self.err = format!("{e:#}"),
                }
            }
            code => self.cursor = moved(code, self.cursor, self.conns.len(), 10).unwrap_or(self.cursor),
        }
        Next::Stay
    }

    fn add(&mut self, c: Connection, book: &Book) -> Result<()> {
        let name = c.name.clone();
        book.add(c)?;
        self.enter(book)?;
        self.cursor = self.conns.iter().position(|c| c.name == name).unwrap_or(0);
        self.msg = format!("“{name}” saved");
        self.form = None;
        Ok(())
    }

    pub fn listed(&mut self, server: &str, dir: String, entries: Result<Vec<Entry>>) {
        if let Some(f) = self.folder.as_mut().filter(|f| f.conn.name == server && f.loading.as_ref() == Some(&dir)) {
            f.listed(dir, entries);
        }
    }

    pub fn draw(&self, page: &mut Page) {
        if let Some(f) = &self.folder {
            return f.draw(page);
        }
        if let Some(form) = &self.form {
            page.text(bold("Add a server"));
            page.text(soft("WebDAV, such as Nextcloud or a NAS."));
            page.keys(&[("enter", "edit"), ("esc", "back")]);
            page.gap();
            return form.draw(page);
        }
        let mut keys = vec![("a", "add a server")];
        if !self.conns.is_empty() {
            keys = vec![("enter", "open"), ("a", "add"), ("d", "remove")];
        }
        keys.extend([("?", "help"), ("q", "quit")]);
        page.keys(&keys);
        page.note(SOFT, &self.msg);
        page.note(BAD, &self.err);
        if self.conns.is_empty() {
            page.text(bold("No servers yet"));
            return page.text(soft("Add a WebDAV server, such as Nextcloud or a NAS, to look through its folders and download from them."));
        }
        let tall = 3 * self.conns.len() <= page.room();
        page.list(
            self.conns.len(),
            self.cursor,
            |_| if tall { 3 } else { 1 },
            |i| {
                let c = &self.conns[i];
                let address = c.url.split_once("://").map_or(&c.url[..], |(_, rest)| rest).trim_end_matches('/').to_string();
                let row = Row::new("".into(), vec![bold(c.name.clone())], address);
                vec![row.on(Glass { tall, ..Default::default() }).here(i == self.cursor)]
            },
        );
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
    if !url.starts_with("http://") && !url.starts_with("https://") {
        bail!("The address must start with http:// or https://");
    }
    if name.is_empty() {
        bail!("It needs a name.");
    }
    Ok(Connection { name, kind: Kind::WebDav, url, username, password: f.text(3), insecure: f.on(4), created_at: Default::default() })
}

pub struct Folder {
    conn: Connection,
    client: Client,
    /// Where downloads land.
    output: String,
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
    /// What it's narrowed down to, until another folder is opened.
    search: Search,
    sort: EntrySort,
    reversed: bool,
}

/// Room for "1023.9 MiB".
const SIZE_WIDTH: usize = 10;
/// Narrower than this, names need the date column's room more.
const DATES_FROM: usize = 60;

impl Folder {
    pub fn open(conn: Connection) -> Result<Self> {
        Ok(Self {
            client: Client::connect(&conn)?,
            output: paths::to_string(&paths::downloads_dir()?),
            conn,
            path: "/".into(),
            entries: vec![],
            shown: vec![],
            cursor: 0,
            selected: BTreeSet::new(),
            seen: HashMap::new(),
            loading: None,
            err: String::new(),
            search: Search::default(),
            sort: EntrySort::default(),
            reversed: false,
        })
    }

    pub fn arrange(&mut self) {
        self.shown = self.entries.iter().filter(|e| self.search.finds(e.name())).cloned().collect();
        sort::entries(&mut self.shown, self.sort, self.reversed);
    }

    fn current(&self) -> Option<&Entry> {
        self.shown.get(self.cursor).filter(|_| self.loading.is_none())
    }

    fn show(&mut self, dir: String, entries: Vec<Entry>) {
        (self.path, self.entries, self.cursor) = (dir, entries, 0);
        self.arrange();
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
        Next::Ask(Ask::List { client: self.client.clone(), server: self.conn.name.clone(), dir })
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
                self.err = format!("{e:#}");
                self.arrange();
            }
        }
    }

    /// `None` leads back to the servers.
    fn key(&mut self, k: KeyEvent, cx: &Context) -> Option<Next> {
        if self.search.key(k) {
            self.cursor = 0;
            self.arrange();
            return Some(Next::Stay);
        }
        let page = usize::from(cx.size.1) / 2;
        match plain(k) {
            KeyCode::Esc => return None,
            code @ KeyCode::Char('t' | 'T') => {
                if code == KeyCode::Char('t') {
                    self.sort = self.sort.next();
                } else {
                    self.reversed = !self.reversed;
                }
                let on = self.current().map(|e| e.path.clone());
                self.arrange();
                self.cursor = self.shown.iter().position(|e| Some(&e.path) == on.as_ref()).unwrap_or(0);
            }
            KeyCode::Char('/') if self.loading.is_none() => self.search.begin(),
            KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h') if self.loading.is_none() => {
                if self.path == "/" {
                    return None;
                }
                let up = self.path.trim_end_matches('/');
                let up = up[..=up.rfind('/').unwrap_or(0)].to_string();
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
        Next::Run("Starting…".into(), Effect::Fetch { conn: self.conn.name.clone(), output: self.output.clone(), paths })
    }

    pub fn draw(&self, page: &mut Page) {
        let mut place = vec![bold(format!("{}:{}", self.conn.name, self.path))];
        if self.sort != EntrySort::Name || self.reversed {
            place.push(soft(format!("  by {}{}", self.sort.name(), if self.reversed { ", the other way round" } else { "" })));
        }
        page.text(place);
        page.keys(&match self.selected.len() {
            0 => {
                [("enter", "open"), ("space", "choose"), ("d", "download"), ("left", "up"), ("/", "search"), ("?", "help"), ("esc", "back")]
                    .to_vec()
            }
            _ => [("d", "download"), ("space", "choose"), ("enter", "open"), ("left", "up"), ("?", "help"), ("esc", "back")].to_vec(),
        });
        if !self.selected.is_empty() {
            page.note(SOFT, &format!("{} chosen, to {}", self.selected.len(), format::shorten_home(&self.output)));
        }
        page.note(BAD, &self.err);
        if let Some(row) = self.search.row(page.inner()) {
            page.row(row);
        }
        page.gap();
        if self.loading.is_some() {
            return page.text("Opening…");
        }
        if self.shown.is_empty() {
            return page.text(match (&self.search.query[..], &self.err[..]) {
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
                vec![Row::new(mark, vec![name], right).on(Glass::default()).here(i == self.cursor)]
            },
        );
    }
}
