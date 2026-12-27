//! Picking files off a saved WebDAV connection: choose or add the
//! connection, then walk its folders and queue what's wanted.

use std::collections::{BTreeSet, HashMap};

use anyhow::{Result, bail};
use chrono::{DateTime, Local};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::{Line, Span};

use super::{
    effects::{Answer, Ask, Effect},
    form::{Form, Pressed, Value},
    input::Input,
    model::{Context, Next, plain},
    page::{DIM, ERROR, NOTE, Page, check, fit, mark, moved},
    sort::{self, EntrySort},
};
use crate::{
    connections::{Book, Connection, Kind},
    format, paths,
    webdav::{Client, Entry},
};

pub struct Browse {
    conns: Vec<Connection>,
    cursor: usize,
    form: Option<Form>,
    /// A connection waiting for its y/N.
    removing: Option<String>,
    /// About the last thing done to the list, until the next key.
    msg: String,
    /// Browsing one, once it's picked.
    pub folder: Option<Folder>,
}

impl Browse {
    /// Opens even with nothing saved: this is where the first connection
    /// can be added.
    pub fn new(book: &Book) -> Result<Self> {
        Ok(Self { conns: book.list()?, cursor: 0, form: None, removing: None, msg: String::new(), folder: None })
    }

    pub fn typing(&self) -> bool {
        match &self.folder {
            Some(f) => f.search.is_some(),
            None => self.form.as_ref().is_some_and(Form::typing),
        }
    }

    pub fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        if let Some(f) = &mut self.folder {
            return f.key(k, cx);
        }
        if let Some(form) = &mut self.form {
            match form.key(k) {
                Pressed::Nothing => {}
                Pressed::Close => self.form = None,
                Pressed::Submit => {
                    if let Err(e) = connection(form).and_then(|c| self.add(c, cx.book)) {
                        self.form.as_mut().unwrap().err = format!("{e:#}");
                    }
                }
            }
            return Next::Stay;
        }
        self.msg.clear();
        if let Some(name) = self.removing.take() {
            self.msg = match plain(k) {
                KeyCode::Char('y' | 'Y') => match cx.book.remove(&name).and_then(|()| cx.book.list()) {
                    Ok(conns) => {
                        self.conns = conns;
                        self.cursor = self.cursor.min(self.conns.len().saturating_sub(1));
                        format!("removed connection {name:?}")
                    }
                    Err(e) => format!("error: {e:#}"),
                },
                _ => "remove canceled".into(),
            };
            return Next::Stay;
        }
        let current = self.conns.get(self.cursor);
        match plain(k) {
            KeyCode::Esc => return Next::close(),
            KeyCode::Char('a') => {
                self.form = Some(Form::new(vec![
                    ("Name", Value::Text(String::new())),
                    ("URL", Value::Text(String::new())),
                    ("Username", Value::Text(String::new())),
                    ("Password", Value::Secret(String::new())),
                    ("Insecure (skip TLS verify)", Value::Toggle(false)),
                    ("Save connection", Value::Button),
                ]));
            }
            KeyCode::Char('d' | 'x') => self.removing = current.map(|c| c.name.clone()),
            KeyCode::Enter => {
                let Some(conn) = current else { return Next::Stay };
                match Folder::open(conn.clone()) {
                    Ok(mut f) => {
                        let ask = f.go("/".into());
                        self.folder = Some(f);
                        return ask;
                    }
                    Err(e) => self.msg = format!("error: {e:#}"),
                }
            }
            code => self.cursor = moved(code, self.cursor, self.conns.len(), 10).unwrap_or(self.cursor),
        }
        Next::Stay
    }

    fn add(&mut self, c: Connection, book: &Book) -> Result<()> {
        let name = c.name.clone();
        book.add(c)?;
        self.conns = book.list()?;
        self.cursor = self.conns.iter().position(|c| c.name == name).unwrap_or(0);
        self.msg = format!("saved connection {name:?}");
        self.form = None;
        Ok(())
    }

    pub fn answer(&mut self, answer: Answer) -> Option<Ask> {
        self.folder.as_mut()?.answer(answer);
        None
    }

    pub fn draw(&self, page: &mut Page) {
        if let Some(f) = &self.folder {
            return f.draw(page);
        }
        if let Some(form) = &self.form {
            page.text(NOTE, "Add a WebDAV connection:");
            return form.draw(page, 28, "save");
        }
        page.text(NOTE, "Browse WebDAV — pick a connection:");
        if self.conns.is_empty() {
            page.line("No saved connections yet. Press a to add one.");
        }
        match &self.removing {
            Some(name) => page.foot(NOTE, &format!("Remove connection {name:?}? [y/N]")),
            None => page.foot(NOTE, &self.msg),
        }
        page.help("↑/↓ select  enter connect  a add connection  d remove  esc cancel");
        page.list(self.conns.len(), self.cursor, |i| {
            let c = &self.conns[i];
            Line::from(format!("{}{} ({})", mark(i == self.cursor), c.name, c.url))
        });
    }
}

/// The form's connection, held to the rules of "godl connection add".
fn connection(f: &Form) -> Result<Connection> {
    let (name, url) = (f.text(0).trim(), f.text(1).trim());
    if name.is_empty() {
        bail!("name is required");
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("name must contain only letters, digits, - and _");
    }
    if url.is_empty() {
        bail!("URL is required");
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        bail!("URL must start with http:// or https://");
    }
    Ok(Connection {
        name: name.into(),
        kind: Kind::WebDav,
        url: url.into(),
        username: f.text(2).trim().into(),
        password: f.text(3).into(),
        insecure: f.on(4),
        created_at: Default::default(),
    })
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
    /// as long as the browser, which bounds how stale it gets.
    seen: HashMap<String, Vec<Entry>>,
    /// The folder being listed.
    pub loading: Option<String>,
    err: String,
    /// The search prompt, while it's being typed in. What it holds stays
    /// in `query`, filtering by name, until esc or another folder.
    search: Option<Input>,
    pub query: String,
    sort: EntrySort,
    reversed: bool,
}

/// Room for "1023.9 MiB".
const SIZE_WIDTH: usize = 10;
const DATE_WIDTH: usize = 10;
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
            search: None,
            query: String::new(),
            sort: EntrySort::default(),
            reversed: false,
        })
    }

    pub fn arrange(&mut self) {
        let q = self.query.to_lowercase();
        self.shown = self.entries.iter().filter(|e| e.name().to_lowercase().contains(&q)).cloned().collect();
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
        self.query.clear();
        self.err.clear();
        if let Some(entries) = self.seen.get(&dir) {
            self.show(dir, entries.clone());
            return Next::Stay;
        }
        self.loading = Some(dir.clone());
        Next::Ask(Ask::List(self.client.clone(), dir))
    }

    fn answer(&mut self, answer: Answer) {
        let Answer::Listed { dir, entries } = answer else { return };
        if self.loading.as_ref() != Some(&dir) {
            return;
        }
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

    fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        if let Some(input) = &mut self.search {
            match k.code {
                KeyCode::Esc => {
                    self.search = None;
                    self.query.clear();
                }
                KeyCode::Enter => self.search = None,
                _ => {
                    input.key(k);
                    self.query = input.value();
                }
            }
            self.cursor = 0;
            self.arrange();
            return Next::Stay;
        }
        let page = usize::from(cx.size.1) / 2;
        match plain(k) {
            KeyCode::Esc => return Next::close(),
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
            KeyCode::Char('/') if self.loading.is_none() => {
                self.search = Some(Input::new(200, &self.query).hint("search filenames..."));
            }
            KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h') if self.loading.is_none() && self.path != "/" => {
                let up = self.path.trim_end_matches('/');
                let up = up[..=up.rfind('/').unwrap_or(0)].to_string();
                return self.go(up);
            }
            KeyCode::Enter => {
                if let Some(e) = self.current().filter(|e| e.is_dir) {
                    let dir = e.path.clone();
                    return self.go(dir);
                }
            }
            KeyCode::Char(' ') => {
                if let Some(path) = self.current().map(|e| e.path.clone())
                    && !self.selected.remove(&path)
                {
                    self.selected.insert(path);
                }
            }
            KeyCode::Char('d') if !self.selected.is_empty() => return self.fetch(self.selected.iter().cloned().collect()),
            KeyCode::Char('d') => {
                if let Some(e) = self.current() {
                    return self.fetch(vec![e.path.clone()]);
                }
            }
            // The folder being looked at. Its own entry is one level up,
            // out of the cursor's reach.
            KeyCode::Char('D') if self.loading.is_none() => return self.fetch(vec![self.path.clone()]),
            KeyCode::Char('o') => {
                if let Some(e) = self.current().filter(|e| !e.is_dir) {
                    let play = Effect::PlayRemote { conn: self.conn.clone(), path: e.path.clone() };
                    return Next::Leave("starting player...".into(), Some(play));
                }
            }
            code => self.cursor = moved(code, self.cursor, self.shown.len(), page).unwrap_or(self.cursor),
        }
        Next::Stay
    }

    fn fetch(&self, paths: Vec<String>) -> Next {
        let fetch = Effect::Fetch { conn: self.conn.name.clone(), output: self.output.clone(), paths };
        Next::Leave("starting...".into(), Some(fetch))
    }

    pub fn draw(&self, page: &mut Page) {
        let mut head = format!("{}:{}  ({} selected)", self.conn.name, self.path, self.selected.len());
        if self.sort != EntrySort::Name || self.reversed {
            head += &format!("  sorted by {}{}", self.sort.name(), if self.reversed { ", reversed" } else { "" });
        }
        page.text(NOTE, head);
        page.text(DIM, format!("downloading to {}", format::shorten_home(&self.output)));
        if let Some(input) = &self.search {
            page.line([vec![Span::raw("Search: ")], input.spans(page.width.saturating_sub(8))].concat());
            page.help("type to filter  enter confirm  esc cancel");
        } else {
            if !self.query.is_empty() {
                page.text(NOTE, format!("filter: {:?} (/ to edit)", self.query));
            }
            page.help(
                "↑/↓ move  enter open folder  space select  / search  t/T sort  d download selected (or current)  \
                 D download this whole folder  o play/stream  ←/backspace up  esc cancel",
            );
        }
        page.line("");
        if self.loading.is_some() {
            return page.line("Loading...");
        }
        page.text(ERROR, &self.err);
        if self.shown.is_empty() {
            return page.line(match (&self.query[..], &self.err[..]) {
                ("", "") => "(empty folder)",
                ("", _) => "",
                _ => "(no matches)",
            });
        }
        let dates = page.width >= DATES_FROM;
        let other = 2 + 4 + 1 + SIZE_WIDTH + if dates { 1 + DATE_WIDTH } else { 0 };
        let name_width = page.width.saturating_sub(other).max(12);
        page.list(self.shown.len(), self.cursor, |i| {
            let e = &self.shown[i];
            let name = if e.is_dir { format!("{}/", e.name()) } else { e.name().into() };
            let size = e.size.filter(|_| !e.is_dir).map_or("-".into(), format::bytes);
            let here = mark(i == self.cursor);
            let mut line = format!("{here}{} {} {size:>SIZE_WIDTH$}", check(self.selected.contains(&e.path)), fit(&name, name_width));
            if let Some(t) = e.modified.filter(|_| dates) {
                line += &DateTime::<Local>::from(t).format(" %Y-%m-%d").to_string();
            }
            Line::from(line)
        });
    }
}
