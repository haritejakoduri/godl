//! Going through this computer's folders to choose one: to save to, or to
//! share.

use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent};

use super::{
    effects::Ask,
    input::Input,
    model::plain,
    page::{Glass, Key, Page, Row, bold, moved, soft},
    paint::{BAD, SOFT},
};
use crate::{
    folders::{Kind, Listing},
    format,
};

pub const KEYS: &[Key] = &[
    ("enter", "Open a folder, or use this one"),
    ("left", "Up to the folder it's in"),
    ("n", "Make a new folder in this one"),
    ("u", "Back to the usual folder, in Settings"),
    ("esc", "Leave it as it was"),
];

/// What's done with the folder that's chosen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Use {
    /// Downloads go there from now on, unless it's the usual one again.
    Settings,
    Save,
    Share,
}

pub struct Chooser {
    what: Use,
    /// The one that's looked at; `None` until the first is.
    at: Option<Listing>,
    cursor: usize,
    /// The one that's being opened.
    asked: Option<String>,
    /// The name of a new one, while it's typed.
    name: Option<Input>,
    err: String,
}

pub enum Chosen {
    Not,
    Ask(Ask),
    /// Empty for the usual one.
    Folder(String),
    Close,
}

impl Chooser {
    /// Begins at `path`, or where downloads go if that's empty.
    pub fn new(what: Use, path: &str) -> (Self, Ask) {
        let new = Self { what, at: None, cursor: 0, asked: Some(path.into()), name: None, err: String::new() };
        (new, if path.is_empty() { Ask::DownloadsFolder } else { Ask::Folder(path.into()) })
    }

    pub fn typing(&self) -> bool {
        self.name.is_some()
    }

    fn open(&mut self, path: String) -> Chosen {
        self.err.clear();
        self.asked = Some(path.clone());
        Chosen::Ask(Ask::Folder(path))
    }

    /// Where it begins if there's no going into the one that was asked for.
    pub fn answer(&mut self, asked: &str, found: Result<Listing>) -> Option<Ask> {
        if self.asked.as_deref() != Some(asked) {
            return None;
        }
        self.asked = None;
        match found {
            Ok(l) => {
                // On the one it was in before, coming back up.
                let from = self.at.as_ref().map_or("", |l| &l.path);
                self.cursor = l.folders.iter().position(|f| f.path == from).map_or(0, |i| i + usize::from(!l.path.is_empty()));
                self.at = Some(l);
            }
            Err(e) => {
                self.err = format!("{e:#}");
                if self.at.is_none() && !(asked.is_empty() && self.cursor > 0) {
                    // Only once, or it would never end.
                    (self.asked, self.cursor) = (Some(String::new()), 1);
                    return Some(Ask::Folder(String::new()));
                }
            }
        }
        None
    }

    pub fn key(&mut self, k: KeyEvent, page: usize) -> Chosen {
        if let Some(input) = &mut self.name {
            match k.code {
                KeyCode::Esc => self.name = None,
                KeyCode::Enter => {
                    let (name, parent) = (input.value(), self.at.as_ref().map(|l| l.path.clone()).unwrap_or_default());
                    self.name = None;
                    self.err.clear();
                    self.asked = Some(parent.clone());
                    return Chosen::Ask(Ask::NewFolder { parent, name });
                }
                _ => input.key(k),
            }
            return Chosen::Not;
        }
        let code = plain(k);
        if code == KeyCode::Esc {
            return Chosen::Close;
        }
        let Some(l) = self.at.as_ref().filter(|_| self.asked.is_none()) else { return Chosen::Not };
        // The first row is the folder itself, except among the places.
        let own = usize::from(!l.path.is_empty());
        match code {
            KeyCode::Char('u') if self.what == Use::Settings => return Chosen::Folder(String::new()),
            KeyCode::Char('n') if own == 1 => {
                self.err.clear();
                self.name = Some(Input::new(255, ""));
            }
            KeyCode::Enter | KeyCode::Char(' ') if own == 1 && self.cursor == 0 => {
                if self.what != Use::Share && !l.writable {
                    self.err = "godl can’t save anything in this folder. Choose another one.".into();
                    return Chosen::Not;
                }
                return Chosen::Folder(l.path.clone());
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if let Some(f) = self.cursor.checked_sub(own).and_then(|i| l.folders.get(i)) {
                    let path = f.path.clone();
                    return self.open(path);
                }
            }
            KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h') => {
                if let Some(up) = l.parent.clone() {
                    return self.open(up);
                }
            }
            code => {
                self.err.clear();
                self.cursor = moved(code, self.cursor, l.folders.len() + own, page).unwrap_or(self.cursor);
            }
        }
        Chosen::Not
    }

    pub fn draw(&self, page: &mut Page) {
        page.text(bold(match self.what {
            Use::Settings => "Where downloads go",
            Use::Save => "Where to save this one",
            Use::Share => "Which folder to share",
        }));
        if self.typing() {
            page.keys(&[("enter", "make it"), ("esc", "cancel")]);
        } else if self.what == Use::Settings {
            page.keys(&[("enter", "open or use"), ("left", "up"), ("n", "new folder"), ("u", "the usual one"), ("esc", "cancel")]);
        } else {
            page.keys(&[("enter", "open or use"), ("left", "up"), ("n", "new folder"), ("esc", "cancel")]);
        }
        let Some(l) = &self.at else {
            page.note(BAD, &self.err);
            return page.text("Opening…");
        };
        if !l.path.is_empty() {
            let free = l.free.map_or_else(String::new, |n| format!("  {} free", format::bytes(n as i64)));
            page.text(vec![format::shorten_home(&l.path).into(), soft(free)]);
        }
        page.note(BAD, &self.err);
        page.note(SOFT, &l.note);
        if l.more {
            page.note(SOFT, "There are more than fit here. One that’s missing can be typed in.");
        }
        page.gap();
        if let Some(input) = &self.name {
            let mut line = vec![soft("New folder  ")];
            line.extend(input.spans(page.inner().saturating_sub(14).max(4)));
            page.row(Row { left: line, ..Default::default() }.on(Glass::default()).here(true));
        }
        let own = usize::from(!l.path.is_empty());
        page.list(
            l.folders.len() + own,
            self.cursor,
            |_| 1,
            |i| {
                let (name, right) = match i.checked_sub(own).map(|i| &l.folders[i]) {
                    None if self.what == Use::Share => (bold("Share this folder"), ""),
                    None => (bold("Save in this folder"), ""),
                    Some(f) => (format!("{}/", f.name).into(), if f.kind == Some(Kind::Drive) { "drive" } else { "" }),
                };
                vec![Row::new(" ".into(), vec![name], right).on(Glass::default()).here(!self.typing() && i == self.cursor)]
            },
        );
    }
}
