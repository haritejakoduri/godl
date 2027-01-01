//! What's asked on top of a screen: a yes or a no, one of a few things to
//! do, or a name. What follows from the answer comes with the question.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::Line;

use super::{
    effects::Effect,
    input::Input,
    model::{Model, plain},
    page::{Choice, Key, Sheet, moved, soft},
};

/// What was said to a question.
#[derive(Default)]
pub struct Said {
    pub text: String,
    /// Of each line that can be ticked, in their order.
    pub ticks: Vec<bool>,
}

pub type Act = Box<dyn FnOnce(&mut Model, Said) -> Option<Effect>>;

pub struct Item {
    text: String,
    beside: String,
    key: Option<KeyCode>,
    tick: Option<bool>,
    act: Option<Act>,
}

impl Item {
    pub fn new(key: KeyCode, text: impl Into<String>, act: impl FnOnce(&mut Model, Said) -> Option<Effect> + 'static) -> Self {
        Self { text: text.into(), beside: String::new(), key: Some(key), tick: None, act: Some(Box::new(act)) }
    }

    /// Does what that key does on the screen below.
    pub fn press(key: KeyCode, text: impl Into<String>) -> Self {
        Self::new(key, text, move |m, _| m.press(KeyEvent::from(key)))
    }

    pub fn tick(key: char, text: impl Into<String>, on: bool) -> Self {
        Self { text: text.into(), beside: String::new(), key: Some(KeyCode::Char(key)), tick: Some(on), act: None }
    }

    pub fn beside(self, beside: impl Into<String>) -> Self {
        Self { beside: beside.into(), ..self }
    }
}

type Lines = Box<dyn Fn(&[bool]) -> String>;

pub struct Pop {
    title: String,
    /// What's said below that, which may go by what's ticked.
    lines: Lines,
    pub items: Vec<Item>,
    at: usize,
    input: Option<Input>,
    /// Stands behind what's typed, and can't be changed.
    after: String,
    keys: Vec<Key>,
    /// The key that says yes, besides enter in a field.
    yes: Option<(char, Act)>,
}

impl Pop {
    fn new(title: impl Into<String>, line: impl Into<String>) -> Self {
        let line = line.into();
        Self {
            title: title.into(),
            lines: Box::new(move |_| line.clone()),
            items: vec![],
            at: 0,
            input: None,
            after: String::new(),
            keys: vec![],
            yes: None,
        }
    }

    /// Any key but "y" is a no.
    pub fn ask(
        title: impl Into<String>,
        line: impl Into<String>,
        does: &'static str,
        yes: impl FnOnce(&mut Model, Said) -> Option<Effect> + 'static,
    ) -> Self {
        Self { yes: Some(('y', Box::new(yes))), keys: vec![("y", does), ("n", "cancel")], ..Self::new(title, line) }
    }

    pub fn no(mut self, says: &'static str) -> Self {
        if let Some(last) = self.keys.last_mut() {
            last.1 = says;
        }
        self
    }

    /// With more to tick before that.
    pub fn with(self, items: Vec<Item>, lines: impl Fn(&[bool]) -> String + 'static) -> Self {
        Self { items, lines: Box::new(lines), at: usize::MAX, ..self }
    }

    pub fn menu(title: impl Into<String>, items: Vec<Item>) -> Self {
        Self { items, keys: vec![("enter", "do it"), ("esc", "back")], ..Self::new(title, "") }
    }

    pub fn about(mut self, line: impl Into<String>) -> Self {
        let line = line.into();
        self.lines = Box::new(move |_| line.clone());
        self
    }

    pub fn at(self, at: usize) -> Self {
        Self { at, ..self }
    }

    pub fn field(
        title: impl Into<String>,
        line: impl Into<String>,
        text: &str,
        does: &'static str,
        done: impl FnOnce(&mut Model, Said) -> Option<Effect> + 'static,
    ) -> Self {
        Self {
            input: Some(Input::new(4096, text)),
            yes: Some(('\n', Box::new(done))),
            keys: vec![("enter", does), ("esc", "leave it")],
            ..Self::new(title, line)
        }
    }

    pub fn after(self, after: impl Into<String>) -> Self {
        Self { after: after.into(), ..self }
    }

    pub fn masked(mut self) -> Self {
        self.input = self.input.map(|i| i.masked(true));
        self
    }

    pub fn typing(&self) -> bool {
        self.input.is_some()
    }

    fn ticks(&self) -> Vec<bool> {
        self.items.iter().filter_map(|i| i.tick).collect()
    }

    fn said(&self) -> Said {
        Said { text: self.input.as_ref().map(Input::value).unwrap_or_default(), ticks: self.ticks() }
    }

    /// What's done about a key. Without an answer, it's asked on.
    pub fn key(mut self, k: KeyEvent) -> Result<Option<(Act, Said)>, Box<Self>> {
        if k.code == KeyCode::Esc {
            return Ok(None);
        }
        let said = self.said();
        if let Some(input) = &mut self.input {
            if k.code == KeyCode::Enter {
                return Ok(self.yes.map(|(_, act)| (act, said)));
            }
            input.key(k);
            return Err(Box::new(self));
        }
        let code = plain(k);
        let pressed = self.items.iter().position(|i| i.key == Some(code) && code != KeyCode::Enter);
        if let Some(i) = pressed {
            if let Some(on) = &mut self.items[i].tick {
                *on = !*on;
                return Err(Box::new(self));
            }
            return Ok(self.items.swap_remove(i).act.map(|act| (act, said)));
        }
        if let Some((yes, _)) = &self.yes {
            let yes = code == KeyCode::Char(*yes) || code == KeyCode::Char(yes.to_ascii_uppercase());
            return Ok(self.yes.filter(|_| yes).map(|(_, act)| (act, said)));
        }
        if let Some(to) = moved(code, self.at, self.items.len(), self.items.len()) {
            self.at = to;
            return Err(Box::new(self));
        }
        if matches!(code, KeyCode::Enter | KeyCode::Char(' ')) && self.at < self.items.len() {
            return Ok(self.items.swap_remove(self.at).act.map(|act| (act, said)));
        }
        Ok(None)
    }

    pub fn sheet(&self) -> Sheet {
        let line = (self.lines)(&self.ticks());
        let name = |code: KeyCode| match code {
            KeyCode::Char(' ') => "space".into(),
            KeyCode::Char(c) => c.to_string(),
            KeyCode::Enter => "enter".into(),
            _ => String::new(),
        };
        let choice =
            |i: &Item| Choice { text: i.text.clone(), tick: i.tick, beside: i.beside.clone(), key: i.key.map(name).unwrap_or_default() };
        let mut field = self.input.as_ref().map(|i| i.spans(40)).unwrap_or_default();
        if !field.is_empty() && !self.after.is_empty() {
            field.push(soft(self.after.clone()));
        }
        Sheet {
            title: self.title.clone(),
            lines: if line.is_empty() { vec![] } else { line.lines().map(|l| Line::from(l.to_string())).collect() },
            choices: self.items.iter().map(choice).collect(),
            at: (self.at < self.items.len()).then_some(self.at),
            field,
            help: vec![],
            keys: self.keys.clone(),
        }
    }
}
