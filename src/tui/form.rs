//! A short form whose fields are edited one at a time. Nothing in it
//! takes effect until its last field, a button, is pressed.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::Span;

use super::{
    input::Input,
    model::plain,
    page::{ERROR, Page, mark, moved, on_off},
};

pub enum Value {
    Text(String),
    Secret(String),
    Toggle(bool),
    Button,
}

pub struct Form {
    fields: Vec<(&'static str, Value)>,
    cursor: usize,
    editing: Option<Input>,
    pub err: String,
}

pub enum Pressed {
    Nothing,
    Submit,
    Close,
}

impl Form {
    pub fn new(fields: Vec<(&'static str, Value)>) -> Self {
        Self { fields, cursor: 0, editing: None, err: String::new() }
    }

    pub fn text(&self, field: usize) -> &str {
        match &self.fields[field].1 {
            Value::Text(s) | Value::Secret(s) => s,
            _ => "",
        }
    }

    pub fn on(&self, field: usize) -> bool {
        matches!(self.fields[field].1, Value::Toggle(true))
    }

    pub fn typing(&self) -> bool {
        self.editing.is_some()
    }

    pub fn key(&mut self, k: KeyEvent) -> Pressed {
        let (_, value) = &mut self.fields[self.cursor];
        if let Some(input) = &mut self.editing {
            match k.code {
                KeyCode::Esc => self.editing = None,
                KeyCode::Enter => {
                    if let Value::Text(s) | Value::Secret(s) = value {
                        *s = input.value();
                    }
                    self.editing = None;
                }
                _ => input.key(k),
            }
            return Pressed::Nothing;
        }
        match plain(k) {
            KeyCode::Esc => return Pressed::Close,
            KeyCode::Enter | KeyCode::Char(' ') => {
                self.err.clear();
                match value {
                    Value::Toggle(on) => *on = !*on,
                    Value::Button => return Pressed::Submit,
                    Value::Text(s) => self.editing = Some(Input::new(512, s)),
                    Value::Secret(s) => self.editing = Some(Input::new(512, s).masked(true)),
                }
            }
            code => {
                if let Some(to) = moved(code, self.cursor, self.fields.len(), self.fields.len()) {
                    self.cursor = to;
                    self.err.clear();
                }
            }
        }
        Pressed::Nothing
    }

    /// `verb` is what the button does.
    pub fn draw(&self, page: &mut Page, label_width: usize, verb: &str) {
        for (i, (label, value)) in self.fields.iter().enumerate() {
            let start = format!("{}{label:label_width$} ", mark(i == self.cursor));
            let mut line = vec![Span::raw(start)];
            match (value, &self.editing) {
                (_, Some(input)) if i == self.cursor => line.extend(input.spans(page.width.saturating_sub(label_width + 3))),
                (Value::Text(s), _) => line.push(s.clone().into()),
                (Value::Secret(s), _) => line.push("•".repeat(s.chars().count()).into()),
                (Value::Toggle(on), _) => line.push(on_off(*on).into()),
                (Value::Button, _) => {}
            }
            page.line(line);
            if i == self.cursor {
                page.focus();
            }
        }
        if !self.err.is_empty() {
            page.foot(ERROR, &format!("error: {}", self.err));
        }
        match self.editing {
            Some(_) => page.help("enter save field  esc cancel edit"),
            None => page.help(&format!("↑/↓ select  enter edit/toggle/{verb}  esc cancel")),
        }
    }
}
