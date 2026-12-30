//! What becomes of a download once it's here: which folder it goes in, and
//! unpacking it if it's an archive.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result};

use super::{
    Daemon, files,
    queue::{Runtime, UNPACKING},
};
use crate::{
    canceled, disk, folders, kinds, paths, social,
    store::{Job, JobType, Settings},
    unpack,
};

/// More archives than this in one download aren't there to be unpacked: they
/// are what it's about.
const MOST_ARCHIVES: usize = 3;

impl Daemon {
    /// Where downloads go unless told otherwise.
    pub(super) fn downloads(&self) -> Result<PathBuf> {
        let set = self.settings.read().unwrap().download_dir.clone();
        let dir = if set.is_empty() { self.usual_downloads()? } else { set.into() };
        // For it to be there to look at. What downloads makes it, too.
        if disk::wait(|| !dir.exists()) {
            let _ = folders::create(&dir);
        }
        Ok(dir)
    }

    /// The same as long as no other folder is set.
    pub(super) fn usual_downloads(&self) -> Result<PathBuf> {
        #[cfg(test)]
        return Ok(self.downloads.get().cloned().unwrap_or_else(|| self.data_dir.join("usual")));
        #[cfg(not(test))]
        paths::usual_downloads_dir()
    }

    /// Gives a new job the folder of its kind, if downloads are sorted and it
    /// wasn't given another one than the usual. What a torrent or a folder on
    /// a server holds is only known later.
    pub(super) fn sort(&self, j: &mut Job, s: &Settings) {
        let Some(home) = self.downloads().ok().filter(|_| s.sort) else { return };
        let folder = |kind| kinds::folder(kind, &s.sort_folders, &home);
        let output = Path::new(&j.output);
        match j.kind {
            JobType::Url if output.parent() == Some(&home) => {
                let name = paths::base_name(&j.output);
                // It's what comes out of it that's wanted.
                let kind = kinds::of_one(&name).filter(|_| !(s.unpack && unpack::is_archive(output)));
                if let Some(kind) = kind {
                    j.output = paths::to_string(&folder(kind).join(name));
                }
            }
            JobType::Social if output == home => {
                j.output = paths::to_string(&folder(match j.format.as_str() {
                    _ if j.options.pictures => "picture",
                    social::AUDIO => "note",
                    _ => "film",
                }));
            }
            JobType::Torrent | JobType::WebDav if output == home => j.options.sort = true,
            _ => {}
        }
    }

    /// Where a job's files go, now that it's known what they are.
    pub(super) fn settle<'a>(&self, j: &Job, files: impl IntoIterator<Item = (&'a str, i64)>) -> Result<PathBuf> {
        if !j.options.sort {
            return Ok(j.output.clone().into());
        }
        let s = self.settings();
        let files: Vec<_> = files.into_iter().collect();
        let unpacks = s.unpack && files.len() == 1 && unpack::is_archive(Path::new(files[0].0));
        let kind = kinds::of_most(files).filter(|_| !unpacks);
        let to = kind.map_or_else(|| j.output.clone().into(), |k| kinds::folder(k, &s.sort_folders, Path::new(&j.output)));
        folders::create(&to)?;
        self.store.modify_job(&j.id, |j| {
            j.output = paths::to_string(&to);
            j.options.sort = false;
        })?;
        Ok(to)
    }

    /// Unpacks what a job that's just finished has brought. That it couldn't
    /// be is noted, but the download is as good as it was.
    pub(super) async fn unpack(self: &Arc<Self>, id: &str, rt: &Arc<Runtime>) -> Result<()> {
        let s = self.settings();
        let j = self.store.job(id)?;
        if !s.unpack || matches!(j.kind, JobType::Social) {
            return Ok(());
        }
        let archives = disk::wait(|| self.archives(&j));
        if archives.is_empty() {
            return Ok(());
        }
        // A daemon that's stopped now needn't fetch it all again.
        let (done, total, files) = {
            let l = rt.live.lock().unwrap();
            (l.done, l.total, l.count())
        };
        self.store.modify_job(id, |j| {
            (j.bytes_done, j.bytes_total) = (done, total.max(j.bytes_total));
            (j.options.unpacking, j.options.files) = (true, files.max(j.options.files));
        })?;
        rt.set_phase(UNPACKING);
        let stop = unpack::Stop::new();
        let work = {
            let (stop, rt) = (stop.clone(), rt.clone());
            let several = archives.len() > 1;
            tokio::task::spawn_blocking(move || {
                let mut made = vec![];
                for a in &archives {
                    let mut tell = |part| {
                        if !several && part > 0 {
                            rt.set_phase(format!("{UNPACKING} · {part}%"));
                        }
                    };
                    match unpack::unpack(a, &stop, &mut tell) {
                        Ok(to) => made.push((a.clone(), to)),
                        Err(e) => return (made, Some(e)),
                    }
                }
                (made, None)
            })
        };
        let (cancel, down) = (rt.cancel.clone(), self.stop.clone());
        let watch = tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = down.cancelled() => {}
            }
            stop.cancel();
        });
        let done = work.await;
        watch.abort();
        let (made, failed) = done.context("unpacking it")?;
        let seeds = j.options.seeds();
        self.store.modify_job(id, |j| {
            j.options.unpacked.extend(made.iter().map(|(_, to)| paths::to_string(to)));
            j.options.note = match &failed {
                None => String::new(),
                Some(e) if canceled::is_canceled(e) => "not unpacked".into(),
                Some(e) => format!("couldn’t unpack it: {e:#}"),
            };
        })?;
        if s.unpack_clean && failed.is_none() && !seeds {
            disk::wait(|| {
                for file in made.iter().flat_map(|(a, _)| unpack::parts(a)) {
                    let _ = std::fs::remove_file(file);
                }
            });
        }
        Ok(())
    }

    /// The archives a job is there for.
    fn archives(&self, j: &Job) -> Vec<PathBuf> {
        let mut all = vec![];
        files::roots(j).iter().for_each(|r| files::walk(r, &mut all));
        let (mut found, mut parts) = (vec![], HashSet::new());
        for (p, _) in &all {
            if let Some(first) = unpack::first(p)
                && !found.contains(&first)
            {
                parts.extend(unpack::parts(&first));
                found.push(first);
            }
        }
        let size = |packed: bool| all.iter().filter(|(p, _)| parts.contains(p) == packed).map(|(_, n)| *n).sum::<i64>();
        // In a folder of other things they may well belong as they are.
        if found.len() > MOST_ARCHIVES || size(false) > size(true) / 10 {
            return vec![];
        }
        // The last of its parts to arrive sees to it.
        let waits = |a: &Path| {
            let others = self.store.jobs().unwrap_or_default();
            others
                .iter()
                .any(|o| o.id != j.id && o.kind == JobType::Url && !o.status.finished() && unpack::same_set(a, Path::new(&o.output)))
        };
        found.retain(|a| !waits(a));
        found
    }
}
