//! Fields to fill in, one below the other: the settings, and whatever has
//! to be asked before something starts.

use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::Span;
use unicode_width::UnicodeWidthStr;

use super::{
    input::Input,
    model::plain,
    page::{Page, Row, cut, moved, pill, soft},
    paint::{BAD, DIM, GOOD},
};

pub enum Value {
    Text(String),
    /// Shown as dots.
    Secret(String),
    /// One that's saved already, and never shown. What's typed takes its
    /// place: nothing leaves it, "-" removes it.
    Kept {
        saved: bool,
        typed: String,
    },
    Toggle(bool),
    Choice(Vec<String>, usize),
    /// Leads to something else.
    More(String),
    /// Does it. The main one of a form stands out.
    Button {
        main: bool,
    },
}

type Check = Box<dyn Fn(&str) -> Result<()> + Send>;

pub struct Field {
    pub label: String,
    pub value: Value,
    pub shown: bool,
    /// Said while it's the current one.
    pub help: &'static str,
    /// Said where nothing's filled in.
    empty: String,
    /// Starts a group.
    heading: &'static str,
    check: Option<Check>,
}

impl Field {
    pub fn new(label: &str, value: Value) -> Self {
        Self { label: label.into(), value, shown: true, help: "", empty: String::new(), heading: "", check: None }
    }

    pub fn text(label: &str, value: &str) -> Self {
        Self::new(label, Value::Text(value.into()))
    }

    pub fn choice(label: &str, options: &[&str]) -> Self {
        Self::new(label, Value::Choice(options.iter().map(|o| o.to_string()).collect(), 0))
    }

    pub fn help(self, help: &'static str) -> Self {
        Self { help, ..self }
    }

    pub fn empty(self, empty: impl Into<String>) -> Self {
        Self { empty: empty.into(), ..self }
    }

    pub fn set_empty(&mut self, empty: &str) {
        self.empty = empty.into();
    }

    pub fn under(self, heading: &'static str) -> Self {
        Self { heading, ..self }
    }

    /// What's typed is only taken if it passes.
    pub fn check(self, check: impl Fn(&str) -> Result<()> + Send + 'static) -> Self {
        Self { check: Some(Box::new(check)), ..self }
    }
}

pub struct Form {
    pub fields: Vec<Field>,
    pub cursor: usize,
    editing: Option<Input>,
    pub err: String,
    /// In place of the current field's help, until the next key.
    pub said: &'static str,
}

pub enum Pressed {
    Nothing,
    /// This field has a new value.
    Changed(usize),
    /// Enter, on one that leads somewhere or does something.
    Go(usize),
    Close,
}

impl Form {
    pub fn new(fields: Vec<Field>) -> Self {
        Self { fields, cursor: 0, editing: None, err: String::new(), said: "" }
    }

    /// Puts other values in it. What's being typed stays.
    pub fn fill(&mut self, fields: Vec<Field>) {
        self.fields = fields;
        while self.cursor > 0 && !self.fields[self.cursor].shown {
            self.cursor -= 1;
        }
    }

    /// What's in a field, or being typed into it.
    pub fn text(&self, field: usize) -> String {
        match (&self.fields[field].value, &self.editing) {
            (_, Some(input)) if field == self.cursor => input.value(),
            (Value::Text(s) | Value::Secret(s) | Value::Kept { typed: s, .. }, _) => s.clone(),
            _ => String::new(),
        }
    }

    pub fn on(&self, field: usize) -> bool {
        matches!(self.fields[field].value, Value::Toggle(true))
    }

    /// Which of a field's options is picked.
    pub fn picked(&self, field: usize) -> usize {
        if let Value::Choice(_, i) = self.fields[field].value { i } else { 0 }
    }

    pub fn pick(&mut self, field: usize, option: usize) {
        if let Value::Choice(_, i) = &mut self.fields[field].value {
            *i = option;
        }
    }

    pub fn typing(&self) -> bool {
        self.editing.is_some()
    }

    /// Starts typing in the current field.
    pub fn edit(&mut self) {
        self.editing = match &self.fields[self.cursor].value {
            Value::Text(s) => Some(Input::new(4096, s)),
            Value::Secret(s) => Some(Input::new(512, s).masked(true)),
            Value::Kept { .. } => Some(Input::new(512, "").masked(true)),
            _ => None,
        };
    }

    /// Moves by `keys` presses among the fields that are shown.
    fn go(&mut self, code: KeyCode) -> bool {
        let shown: Vec<usize> = (0..self.fields.len()).filter(|i| self.fields[*i].shown).collect();
        let at = shown.iter().position(|i| *i >= self.cursor).unwrap_or(0);
        let Some(to) = moved(code, at, shown.len(), shown.len()) else { return false };
        self.cursor = shown[to];
        self.err.clear();
        true
    }

    fn typed(&mut self, k: KeyEvent) -> Pressed {
        let Some(input) = &mut self.editing else { return Pressed::Nothing };
        let to = match k.code {
            KeyCode::Esc => {
                self.editing = None;
                self.err.clear();
                return Pressed::Nothing;
            }
            KeyCode::Enter => None,
            KeyCode::Down | KeyCode::Tab => Some(KeyCode::Down),
            KeyCode::Up | KeyCode::BackTab => Some(KeyCode::Up),
            _ => {
                input.key(k);
                return Pressed::Nothing;
            }
        };
        let (at, new, field) = (self.cursor, input.value(), &mut self.fields[self.cursor]);
        if let Some(Err(e)) = field.check.as_ref().map(|check| check(&new)) {
            self.err = format!("{e:#}");
            return Pressed::Nothing;
        }
        let changed = match &mut field.value {
            Value::Text(s) | Value::Secret(s) | Value::Kept { typed: s, .. } => std::mem::replace(s, new.clone()) != new,
            _ => false,
        };
        self.editing = None;
        self.err.clear();
        if let Some(code) = to {
            self.go(code);
        }
        if changed { Pressed::Changed(at) } else { Pressed::Nothing }
    }

    pub fn key(&mut self, k: KeyEvent) -> Pressed {
        self.said = "";
        if self.typing() {
            return self.typed(k);
        }
        let at = self.cursor;
        match (plain(k), &mut self.fields[at].value) {
            (KeyCode::Esc, _) => return Pressed::Close,
            (KeyCode::Tab, _) => drop(self.go(KeyCode::Down)),
            (KeyCode::BackTab, _) => drop(self.go(KeyCode::Up)),
            (KeyCode::Enter | KeyCode::Char(' '), Value::Button { .. } | Value::More(_)) => return Pressed::Go(at),
            (KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right, Value::Toggle(on)) => {
                *on = !*on;
                return Pressed::Changed(at);
            }
            (code @ (KeyCode::Enter | KeyCode::Char(' ' | 'h' | 'l') | KeyCode::Left | KeyCode::Right), Value::Choice(options, i)) => {
                let back = matches!(code, KeyCode::Left | KeyCode::Char('h'));
                *i = (*i + if back { options.len() - 1 } else { 1 }) % options.len();
                return Pressed::Changed(at);
            }
            (KeyCode::Enter | KeyCode::Char(' '), _) => {
                self.err.clear();
                self.edit();
            }
            (code, _) => drop(self.go(code)),
        }
        Pressed::Nothing
    }

    pub fn draw(&self, page: &mut Page) {
        self.draw_if(page, true);
    }

    /// With `on`, keys go to it, and not to what's above it.
    pub fn draw_if(&self, page: &mut Page, on: bool) {
        let shown = || self.fields.iter().enumerate().filter(|(_, f)| f.shown);
        let plain = |f: &&Field| !matches!(f.value, Value::Button { .. });
        let wide =
            shown().map(|(_, f)| f).filter(plain).map(|f| f.label.width()).max().unwrap_or(0).min(page.inner().saturating_sub(7)) + 3;
        let room = page.inner().saturating_sub(wide).max(4);
        let mut buttons = false;
        for (i, f) in shown() {
            if !f.heading.is_empty() {
                page.heading(f.heading);
            }
            let here = on && i == self.cursor;
            if let Value::Button { main } = f.value {
                if !std::mem::replace(&mut buttons, true) {
                    page.gap();
                }
                page.row(Row { left: vec![f.label.clone().into()], button: Some(main), here, ..Default::default() });
            } else {
                let label = cut(&f.label, wide - 1);
                let mut line = vec![format!("{label}{}", " ".repeat(wide - label.width())).into()];
                line.extend(self.value(f, here, room));
                page.row(Row { left: line, here, ..Default::default() });
            }
            if !here {
                continue;
            }
            if !self.err.is_empty() {
                page.below(BAD, &self.err);
            } else if !self.said.is_empty() {
                page.below(GOOD, self.said);
            } else if !f.help.is_empty() && !page.explain(&f.label, f.help) {
                page.below(DIM, f.help);
            }
        }
    }

    fn value(&self, f: &Field, here: bool, room: usize) -> Vec<Span<'static>> {
        vec![match (&f.value, &self.editing) {
            (_, Some(input)) if here => return input.spans(room),
            (Value::Choice(options, at), _) => return choice(options, *at, room),
            (Value::Text(s), _) if s.is_empty() => soft(cut(&f.empty, room)),
            (Value::Text(s), _) => cut(s, room).into(),
            (Value::More(s), _) if s.is_empty() && f.empty == "▾" => soft("▾"),
            (Value::More(s), _) if s.is_empty() => soft(format!("{} ▸", cut(&f.empty, room - 2)).trim_start().to_string()),
            (Value::More(s), _) => format!("{} ▸", cut(s, room - 2)).into(),
            (Value::Secret(s), _) => "•".repeat(s.chars().count().min(room)).into(),
            (Value::Kept { saved: true, .. }, _) => "saved".into(),
            (Value::Kept { .. }, _) => soft("none"),
            (Value::Toggle(true), _) => "on".into(),
            (Value::Toggle(false), _) => soft("off"),
            (Value::Button { .. }, _) => return vec![],
        }]
    }
}

/// All of the options where there's room, or else the one that's picked.
fn choice(options: &[String], at: usize, room: usize) -> Vec<Span<'static>> {
    let all: Vec<_> = options.iter().enumerate().map(|(i, o)| pill(o, i == at)).collect();
    if all.iter().map(Span::width).sum::<usize>() <= room {
        return all;
    }
    vec![soft("‹"), pill(&cut(&options[at], room.saturating_sub(4)), true), soft("›")]
}
