//! The files of a download, and which of them are wanted.

use crossterm::event::KeyCode;

use super::{
    page::{Bar, Page, Row, moved, soft, tick},
    sort::by_name,
    words::{count, percent},
};
use crate::{daemon::protocol::FileEntry, format, torrent::Selection};

#[derive(Default)]
pub struct Files {
    pub all: Vec<FileEntry>,
    /// Which are ticked, in the same order.
    pub on: Vec<bool>,
    pub cursor: usize,
}

impl Files {
    pub fn new(mut all: Vec<FileEntry>) -> Self {
        all.sort_by(|a, b| by_name(&a.path, &b.path));
        Self { on: all.iter().map(|f| !f.skipped).collect(), all, cursor: 0 }
    }

    /// How they're doing by now. What's been ticked stays.
    pub fn update(&mut self, mut all: Vec<FileEntry>) {
        all.sort_by(|a, b| by_name(&a.path, &b.path));
        if all.len() != self.all.len() {
            self.on = all.iter().map(|f| !f.skipped).collect();
        }
        self.cursor = self.cursor.min(all.len().saturating_sub(1));
        self.all = all;
    }

    /// Ticks what the download has anyway.
    pub fn reset(&mut self) {
        self.on = self.all.iter().map(|f| !f.skipped).collect();
    }

    pub fn changed(&self) -> usize {
        self.all.iter().zip(&self.on).filter(|(f, on)| f.skipped == **on).count()
    }

    pub fn any(&self) -> bool {
        self.on.contains(&true)
    }

    /// The ticks as --files takes them, "" for everything.
    pub fn spec(&self) -> String {
        let mut on = vec![false; self.all.len()];
        for (f, wanted) in self.all.iter().zip(&self.on) {
            if let Some(slot) = on.get_mut(f.index) {
                *slot = *wanted;
            }
        }
        Selection::spec(&on)
    }

    /// Of those that are ticked.
    pub fn size(&self) -> i64 {
        self.all.iter().zip(&self.on).filter(|(_, on)| **on).map(|(f, _)| f.length).sum()
    }

    /// "2 files of 3, 2.0 KiB", or all of them.
    pub fn chosen(&self) -> String {
        let (n, all) = (self.on.iter().filter(|on| **on).count(), self.all.len());
        let files = if n == all { count(all, "file") } else { format!("{} of {all}", count(n, "file")) };
        format!("{files}, {}", format::bytes(self.size()))
    }

    /// Moves among them, and ticks if `choosing`.
    pub fn key(&mut self, code: KeyCode, choosing: bool, page: usize) {
        match code {
            KeyCode::Char(' ' | 'x') if choosing && !self.all.is_empty() => {
                self.on[self.cursor] ^= true;
                self.cursor = (self.cursor + 1).min(self.all.len() - 1);
            }
            KeyCode::Char('a') if choosing => self.on.fill(true),
            KeyCode::Char('n') if choosing => self.on.fill(false),
            code => self.cursor = moved(code, self.cursor, self.all.len(), page).unwrap_or(self.cursor),
        }
    }

    /// Fills what's left of the page. Call it last.
    pub fn draw(&self, page: &mut Page, choosing: bool) {
        let page_narrow = page.narrow();
        page.list(
            self.all.len(),
            self.cursor,
            |_| 1,
            |i| {
                let (f, on) = (&self.all[i], self.on[i]);
                let done = f.length > 0 && f.done >= f.length;
                let wanted = if choosing { on } else { !f.skipped };
                let part = (wanted && !done && f.done > 0 && f.length > 0).then(|| format::fraction(f.done, f.length));
                let name = f.path.clone();
                let left = if wanted { name.into() } else { soft(name) };
                let mark = if choosing {
                    tick(on)
                } else if done {
                    tick(true)
                } else {
                    " ".into()
                };
                let row = Row::new(mark, vec![left], said(f, wanted)).here(i == self.cursor);
                vec![if let Some(part) = part.filter(|_| !page_narrow) { row.bar(Bar::to(part)) } else { row }]
            },
        );
    }
}

fn said(f: &FileEntry, wanted: bool) -> String {
    match f.length {
        ..=0 if f.done > 0 => format!("{} so far", format::bytes(f.done)),
        ..=0 => String::new(),
        n if !wanted => format!("Left out · {}", format::bytes(n)),
        n if f.done > 0 && f.done < n => format!("{} of {}", percent(f.done, n), format::bytes(n)),
        n => format::bytes(n),
    }
}
