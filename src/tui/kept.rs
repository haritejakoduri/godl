//! How the lists were last put in order and narrowed down, for the next time
//! too. It's beside the servers' file.

use std::{fs, path::PathBuf};

use serde::{Deserialize, Serialize};

use super::sort::{EntrySort, JobSort, Part, Show};
use crate::{connections::Book, paths};

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    pub downloads: Downloads,
    pub folders: Folders,
    pub library: Part,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Downloads {
    pub sort: JobSort,
    pub reversed: bool,
    pub show: Show,
}

/// Of every server's folders.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folders {
    pub sort: EntrySort,
    pub reversed: bool,
    /// The only kind of file that's shown, as `kinds` calls it, or "".
    pub only: String,
}

fn path(book: &Book) -> PathBuf {
    book.beside("terminal.json")
}

impl Kept {
    /// What can't be read is as if nothing was chosen.
    pub fn read(book: &Book) -> Self {
        fs::read(path(book)).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
    }

    /// If it can't be written, only the next time is without it.
    pub fn change(book: &Book, f: impl FnOnce(&mut Self)) {
        let mut kept = Self::read(book);
        f(&mut kept);
        if let Ok(data) = serde_json::to_vec_pretty(&kept) {
            let _ = paths::write_private(&path(book), &data);
        }
    }
}
