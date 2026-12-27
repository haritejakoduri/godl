//! A one-line text field, and a search made with one.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    style::{Modifier, Style},
    text::Span,
};
use unicode_width::UnicodeWidthStr;

use super::page::{Row, bold, soft};

#[derive(Default)]
pub struct Input {
    text: Vec<char>,
    cursor: usize,
    limit: usize,
    hint: &'static str,
    masked: bool,
}

impl Input {
    /// `limit` is in characters.
    pub fn new(limit: usize, text: &str) -> Self {
        let text: Vec<char> = text.chars().take(limit).collect();
        Self { cursor: text.len(), text, limit, ..Default::default() }
    }

    /// Shown while the field is empty.
    pub fn hint(mut self, hint: &'static str) -> Self {
        self.hint = hint;
        self
    }

    pub fn masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }

    pub fn value(&self) -> String {
        self.text.iter().collect()
    }

    fn word_start(&self) -> usize {
        let before = &self.text[..self.cursor];
        let end = before.iter().rposition(|c| !c.is_whitespace()).map_or(0, |i| i + 1);
        before[..end].iter().rposition(|c| c.is_whitespace()).map_or(0, |i| i + 1)
    }

    fn word_end(&self) -> usize {
        let after = &self.text[self.cursor..];
        let start = after.iter().take_while(|c| c.is_whitespace()).count();
        self.cursor + start + after[start..].iter().take_while(|c| !c.is_whitespace()).count()
    }

    pub fn key(&mut self, k: KeyEvent) {
        let (mut ctrl, mut alt) = (k.modifiers.contains(KeyModifiers::CONTROL), k.modifiers.contains(KeyModifiers::ALT));
        if ctrl && alt {
            // How Windows reports AltGr, which types ordinary characters.
            (ctrl, alt) = (false, false);
        }
        let (at, len) = (self.cursor, self.text.len());
        let erased = match k.code {
            KeyCode::Left if ctrl || alt => return self.cursor = self.word_start(),
            KeyCode::Right if ctrl || alt => return self.cursor = self.word_end(),
            KeyCode::Char('b') if alt => return self.cursor = self.word_start(),
            KeyCode::Char('f') if alt => return self.cursor = self.word_end(),
            KeyCode::Left => return self.cursor = at.saturating_sub(1),
            KeyCode::Char('b') if ctrl => return self.cursor = at.saturating_sub(1),
            KeyCode::Right => return self.cursor = (at + 1).min(len),
            KeyCode::Char('f') if ctrl => return self.cursor = (at + 1).min(len),
            KeyCode::Home => return self.cursor = 0,
            KeyCode::Char('a') if ctrl => return self.cursor = 0,
            KeyCode::End => return self.cursor = len,
            KeyCode::Char('e') if ctrl => return self.cursor = len,
            KeyCode::Backspace if alt || ctrl => self.word_start()..at,
            KeyCode::Char('w') if ctrl => self.word_start()..at,
            KeyCode::Delete if alt || ctrl => at..self.word_end(),
            KeyCode::Char('d') if alt => at..self.word_end(),
            KeyCode::Backspace => at.saturating_sub(1)..at,
            KeyCode::Char('h') if ctrl => at.saturating_sub(1)..at,
            KeyCode::Delete => at..(at + 1).min(len),
            KeyCode::Char('d') if ctrl => at..(at + 1).min(len),
            KeyCode::Char('u') if ctrl => 0..at,
            KeyCode::Char('k') if ctrl => at..len,
            KeyCode::Char(c) if !ctrl && !alt && len < self.limit => {
                self.text.insert(at, c);
                return self.cursor = at + 1;
            }
            _ => return,
        };
        self.cursor = erased.start;
        self.text.drain(erased);
    }

    /// The field as drawn in `width` cells, scrolled to its cursor.
    pub fn spans(&self, width: usize) -> Vec<Span<'static>> {
        let cursor = Style::new().add_modifier(Modifier::REVERSED);
        if self.text.is_empty() && !self.hint.is_empty() {
            let (first, rest) = self.hint.split_at(1);
            return vec![Span::styled(first, cursor), soft(rest)];
        }
        let shown = |r: &[char]| if self.masked { "•".repeat(r.len()) } else { r.iter().collect::<String>() };
        let mut start = 0;
        while shown(&self.text[start..self.cursor]).width() + 1 > width.max(4) {
            start += 1;
        }
        let under = self.text.get(self.cursor).map_or(" ".into(), |c| shown(&[*c]));
        let after = &self.text[(self.cursor + 1).min(self.text.len())..];
        vec![shown(&self.text[start..self.cursor]).into(), Span::styled(under, cursor), shown(after).into()]
    }
}

/// What a list is narrowed down to: as it's being typed, and from then on.
#[derive(Default)]
pub struct Search {
    input: Option<Input>,
    pub query: String,
}

impl Search {
    pub fn typing(&self) -> bool {
        self.input.is_some()
    }

    pub fn begin(&mut self) {
        self.input = Some(Input::new(200, &self.query).hint("type a part of the name"));
    }

    /// Whether the key was for the search. Esc leaves it.
    pub fn key(&mut self, k: KeyEvent) -> bool {
        let Some(input) = &mut self.input else {
            if k.code == KeyCode::Esc && !self.query.is_empty() {
                self.query.clear();
                return true;
            }
            return false;
        };
        match k.code {
            KeyCode::Esc => *self = Self::default(),
            KeyCode::Enter => self.input = None,
            // On to what was found.
            KeyCode::Up | KeyCode::Down => {
                self.input = None;
                return false;
            }
            _ => {
                input.key(k);
                self.query = input.value();
            }
        }
        true
    }

    pub fn finds(&self, name: &str) -> bool {
        self.query.is_empty() || name.to_lowercase().contains(&self.query.to_lowercase())
    }

    /// Above the list, while there's one.
    pub fn row(&self, width: usize) -> Option<Row> {
        let text = match &self.input {
            Some(i) => i.spans(width),
            None if self.query.is_empty() => return None,
            None => vec![self.query.clone().into()],
        };
        Some(Row { mark: Some(bold("/")), left: text, ..Default::default() })
    }
}
