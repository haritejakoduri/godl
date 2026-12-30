//! A job made of several files fetched over HTTP: a WebDAV folder, or a
//! torrent's files from TorBox.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering::Relaxed},
    },
};

use anyhow::Result;
use futures_util::{StreamExt, TryStreamExt, stream};

use super::{Daemon, FileEntry, queue::Runtime};
use crate::{limiter::Limiter, paths, store::Job};

pub(super) struct Part {
    /// From 0, as the listing shows it.
    pub index: usize,
    /// How the file is asked for: a remote path, or TorBox's file ID.
    pub remote: String,
    /// As listed to the user.
    pub path: String,
    pub local: PathBuf,
    pub len: i64,
    pub selected: bool,
    pub done: AtomicI64,
}

pub(super) struct Parts {
    pub files: Vec<Arc<Part>>,
    /// -1 when no size is known.
    pub total: i64,
    done: AtomicI64,
}

impl Parts {
    pub fn new(files: Vec<Part>) -> Arc<Self> {
        let total = files.iter().filter(|f| f.selected).map(|f| f.len.max(0)).sum();
        Arc::new(Self {
            files: files.into_iter().map(Arc::new).collect(),
            total: if total > 0 { total } else { -1 },
            done: AtomicI64::new(0),
        })
    }

    /// Records how much of a file is here, and returns the sum.
    pub fn set(&self, f: &Part, done: i64) -> i64 {
        let delta = done - f.done.swap(done, Relaxed);
        self.done.fetch_add(delta, Relaxed) + delta
    }

    pub fn entries(&self) -> Vec<FileEntry> {
        let entry = |f: &Arc<Part>| FileEntry {
            index: f.index,
            path: f.path.clone(),
            length: f.len.max(0),
            done: f.done.load(Relaxed),
            skipped: !f.selected,
        };
        self.files.iter().map(entry).collect()
    }
}

impl Daemon {
    /// Fetches the selected parts, `at_once` at a time, skipping those
    /// `have` says are complete. The first failure stops the rest.
    pub(super) async fn fetch_parts<'a, F>(
        &'a self,
        j: &'a Job,
        rt: &'a Runtime,
        parts: &'a Arc<Parts>,
        at_once: usize,
        have: impl Fn(&Part) -> Option<i64>,
        fetch: impl Fn(&'a Arc<Part>) -> F,
    ) -> Result<()>
    where
        F: Future<Output = Result<()>> + 'a,
    {
        let mut pending = vec![];
        for f in parts.files.iter().filter(|f| f.selected) {
            match have(f) {
                Some(n) => drop(parts.set(f, n)),
                None => pending.push(fetch(f)),
            }
        }
        rt.live.lock().unwrap().parts = Some(parts.clone());
        rt.counts_from(parts.done.load(Relaxed));
        self.report(&j.id, rt, parts.done.load(Relaxed), parts.total, false);
        stream::iter(pending).buffer_unordered(at_once).try_collect::<()>().await
    }

    pub(super) fn part_progress(&self, j: &Job, rt: &Runtime, parts: &Parts, f: &Part, done: i64) {
        self.report(&j.id, rt, parts.set(f, done), parts.total, false);
    }
}

/// The two caps on a job's transfer: its own, shared by all its files,
/// and everyone's.
pub(super) struct Limits {
    pub own: Option<Arc<Limiter>>,
    pub global: Arc<Limiter>,
}

impl Limits {
    pub fn refs(&self) -> [Option<&Limiter>; 2] {
        [self.own.as_deref(), Some(&self.global)]
    }
}

/// `output/rel`, or just its file name under `output` if a server came
/// up with a `rel` that leads anywhere else.
pub(super) fn under(output: &Path, rel: &str) -> PathBuf {
    let out = paths::clean(output);
    let rel = paths::usable(rel);
    let joined = paths::clean(&out.join(&rel));
    if joined != out && joined.starts_with(&out) {
        return joined;
    }
    let base = rel.rsplit(['/', '\\']).find(|p| !matches!(*p, "" | "." | "..")).unwrap_or("download");
    out.join(base.replace(':', "_"))
}
