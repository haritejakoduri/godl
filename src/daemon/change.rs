//! What can be changed about a download that's already on the list: its
//! name, its turn, and the link it comes from. And deleting its files.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};

use super::{
    Daemon, files,
    jobs::{delete_files, start_over},
};
use crate::{
    bin_it, disk, downloader, jobreq, kinds, paths, remote, reqhdr, songs,
    store::{Job, JobStatus, JobType},
};

/// Something godl only does once the user has been asked, and why. Asked
/// for again with `sure`, it's done.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct Ask(pub String);

/// The longest name most file systems take, in bytes.
const LONGEST: usize = 255;

/// What a new name comes to: one this system can have, with the extension
/// the file has unless another one was given on purpose.
fn cleaned(name: &str, old: &str, folder: bool) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        bail!("type a name for it first");
    }
    if name.contains('/') || name.contains(std::path::MAIN_SEPARATOR) {
        bail!("a name can’t have {} in it", if name.contains('/') { "/" } else { "\\" });
    }
    if name.chars().any(char::is_control) {
        bail!("a name can’t have line breaks in it");
    }
    let mut name = paths::usable(name);
    if !folder {
        let ext = ending(old);
        let own = kinds::extension(&name);
        let meant = kinds::type_of(&name).is_some()
            || ((1..=4).contains(&own.len())
                && own.bytes().all(|b| b.is_ascii_alphanumeric())
                && own.bytes().any(|b| b.is_ascii_alphabetic()));
        let has = name.to_lowercase().ends_with(&ext.to_lowercase());
        if !ext.is_empty() && !has && (!meant || own.len() == name.len() - 1) {
            name += ext;
        }
    }
    if cfg!(windows) {
        name = name.trim_end_matches(['.', ' ']).into();
        let stem = name.split('.').next().unwrap_or_default().to_uppercase();
        let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
        if ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || numbered("COM") || numbered("LPT") {
            bail!("Windows keeps the name “{name}” for itself");
        }
    }
    if matches!(name.as_str(), "" | "." | "..") || name.ends_with(downloader::SIDECAR_SUFFIX) {
        bail!("that can’t be a file’s name");
    }
    if name.len() > LONGEST - downloader::SIDECAR_SUFFIX.len() - 4 {
        bail!("that name is too long");
    }
    Ok(name)
}

/// The extension with its dot, both of them for a ".tar.gz".
fn ending(name: &str) -> &str {
    let Some(at) = name.rfind('.').filter(|i| *i > 0) else { return "" };
    let before = name[..at].to_lowercase();
    if before.ends_with(".tar") && before.len() > 4 { &name[at - 4..] } else { &name[at..] }
}

/// The part before that.
fn stem(name: &str) -> &str {
    &name[..name.len() - ending(name).len()]
}

fn there(p: &Path) -> bool {
    p.symlink_metadata().is_ok()
}

/// Whether both are one and the same, which they are to a file system that
/// doesn't tell capital letters apart.
fn same(a: &Path, b: &Path) -> bool {
    let lower = |p: &Path| paths::to_string(p).to_lowercase();
    lower(a) == lower(b) && fs::canonicalize(a).is_ok_and(|x| fs::canonicalize(b).is_ok_and(|y| x == y))
}

/// Moves all of them or, if one can't be, none.
fn move_all(moves: &[(PathBuf, PathBuf)]) -> Result<()> {
    for (from, to) in moves {
        if there(to) && !same(from, to) {
            bail!("there’s already something called “{}” in that folder", paths::base_name(&paths::to_string(to)));
        }
    }
    for (n, (from, to)) in moves.iter().enumerate() {
        if let Err(e) = fs::rename(from, to) {
            for (from, to) in moves[..n].iter().rev() {
                let _ = fs::rename(to, from);
            }
            return Err(e).with_context(|| format!("couldn’t rename “{}”", paths::base_name(&paths::to_string(from))));
        }
    }
    Ok(())
}

/// What a job's own file or folder is called now, and all that has to move
/// for it to be called `name`.
fn moves(job: &Job, name: &str) -> Result<Vec<(PathBuf, PathBuf)>> {
    const SEVERAL: &str = "it’s several files, which keep their names";
    let beside = |p: &Path, name: &str| (p.to_path_buf(), p.with_file_name(name));
    let mut all = vec![];
    let mut own_folder = |main: &Path, name: &str| {
        // What it was unpacked into has the archive's name.
        if let [unpacked] = &job.options.unpacked[..]
            && Path::new(unpacked).parent() == main.parent()
        {
            all.push(beside(Path::new(unpacked), stem(name)));
        }
    };
    match job.kind {
        JobType::Url => {
            let main = Path::new(&job.output);
            own_folder(main, name);
            all.push(beside(main, name));
            all.push((downloader::sidecar_path(main), downloader::sidecar_path(&main.with_file_name(name))));
            if job.options.channel != 0 {
                let part = |p: &Path| paths::with_suffix(p, ".part");
                all.push((part(main), part(&main.with_file_name(name))));
            }
        }
        JobType::Torrent => {
            let [top] = &job.resolved_paths[..] else { bail!(SEVERAL) };
            let main = Path::new(&job.output).join(top);
            own_folder(&main, name);
            all.push(beside(&main, name));
        }
        JobType::WebDav => {
            let main = top_of(job).context(SEVERAL)?;
            own_folder(&main, name);
            all.push(beside(&main, name));
        }
        JobType::Social if own_folder_of(job).is_some() => all.push(beside(&job.folder(), name)),
        JobType::Social => {
            let main = Path::new(job.resolved_paths.first().context("it has no file yet")?);
            // With it go its subtitles and the like.
            let old = paths::base_name(&job.resolved_paths[0]);
            for p in job.resolved_paths.iter().map(Path::new) {
                let own = paths::base_name(&paths::to_string(p));
                let rest = own.strip_prefix(stem(&old)).filter(|r| r.starts_with('.') && p.parent() == main.parent()).context(SEVERAL)?;
                let to = p.with_file_name(if own == old { name.to_string() } else { format!("{}{rest}", stem(name)) });
                if super::songs::is_song(job) {
                    all.push((songs::lyrics_of(p), songs::lyrics_of(&to)));
                }
                all.push((p.to_path_buf(), to));
            }
        }
    }
    all.retain(|(from, to)| from != to && there(from));
    Ok(all)
}

/// The name of the folder that an album or a playlist is in.
fn own_folder_of(job: &Job) -> Option<&str> {
    job.options.folder.as_ref().filter(|_| job.is_list()).map(|f| &f.name[..]).filter(|n| !n.is_empty())
}

/// The file or folder that all of a folder's files are in.
fn top_of(job: &Job) -> Option<PathBuf> {
    let out = Path::new(&job.output);
    let mut tops = job.resolved_paths.iter().map(|p| Path::new(p).strip_prefix(out).ok()?.components().next().map(|c| out.join(c)));
    let first = tops.next()??;
    tops.all(|t| t.as_ref() == Some(&first)).then_some(first)
}

/// What it's called on disk, once that's known.
fn called(job: &Job) -> Option<String> {
    let name = |p: PathBuf| paths::base_name(&paths::to_string(&p));
    match job.kind {
        JobType::Url => Some(name(job.output.clone().into())),
        JobType::Social if own_folder_of(job).is_some() => own_folder_of(job).map(Into::into),
        JobType::Torrent | JobType::Social => job.resolved_paths.first().map(|p| paths::base_name(p)),
        JobType::WebDav => top_of(job).map(name),
    }
}

/// Notes in a job where its files are now.
fn moved(job: &mut Job, moves: &[(PathBuf, PathBuf)]) {
    let follow = |p: &mut String| {
        let old = Path::new(p.as_str());
        let new = moves.iter().find_map(|(from, to)| {
            let rest = old.strip_prefix(from).ok()?;
            Some(if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) })
        });
        if let Some(new) = new {
            *p = paths::to_string(&new);
        }
    };
    let name = |p: &Path| paths::base_name(&paths::to_string(p));
    let renamed = |old: &str| moves.iter().find(|(from, _)| name(from) == old).map(|(_, to)| name(to));
    match job.kind {
        JobType::Url => follow(&mut job.output),
        // Theirs are only names.
        JobType::Torrent => {
            for p in &mut job.resolved_paths {
                if let Some(new) = renamed(p) {
                    *p = new;
                }
            }
        }
        JobType::Social | JobType::WebDav => job.resolved_paths.iter_mut().for_each(follow),
    }
    job.options.unpacked.iter_mut().for_each(follow);
    for w in &mut job.options.watched {
        let (top, rest) = w.file.split_once('/').map_or((w.file.as_str(), None), |(t, r)| (t, Some(r)));
        if let Some(new) = renamed(top) {
            w.file = rest.map_or(new.clone(), |r| format!("{new}/{r}"));
        }
    }
}

/// The folder that a job's songs are in has another name.
fn in_folder(job: &mut Job, name: &str) {
    if let Some(f) = job.options.folder.as_mut().filter(|f| !f.name.is_empty() && Path::new(&job.output).join(name).is_dir()) {
        (f.name, f.file) = (name.into(), format!("{name}.m3u8"));
    }
}

/// And the playlist file in it goes by what's called what now.
fn follow_list(was: &Job, now: &Job) {
    let (Some(old), Some(new)) = (&was.options.folder, &now.options.folder) else { return };
    let dir = now.folder();
    let done = if old.file != new.file {
        songs::call(&dir, &old.file, &new.file, &new.name)
    } else {
        was.resolved_paths
            .iter()
            .zip(&now.resolved_paths)
            .filter(|(a, b)| a != b)
            .try_for_each(|(a, b)| songs::renamed(&dir, &new.file, &paths::base_name(a), &paths::base_name(b)))
    };
    if let Err(e) = done {
        crate::log!("{}: {e:#}", new.file);
    }
}

impl Daemon {
    /// The other jobs with songs in the folder that's to be renamed with this
    /// one.
    fn songs_beside(&self, job: &Job) -> Result<Vec<String>> {
        let Some(name) = own_folder_of(job) else { return Ok(vec![]) };
        let out = Path::new(&job.output);
        let same = |o: &Job| o.id != job.id && Path::new(&o.output) == out && o.options.folder.as_ref().is_some_and(|f| f.name == name);
        let all: Vec<String> = self.store.jobs()?.into_iter().filter(same).map(|o| o.id).collect();
        if all.iter().any(|id| self.runtime(id).is_some()) {
            bail!("another song is just being saved in that folder. Rename it once that’s here");
        }
        Ok(all)
    }

    /// Gives a download another name: at once, or as soon as that's safe.
    pub(super) fn rename(&self, id: &str, name: &str) -> Result<Job> {
        // Or it could begin or end meanwhile.
        let _none_starts = self.starting.lock().unwrap();
        let job = self.job(id)?;
        if job.options.torbox_only {
            bail!("it's only in your TorBox account; download it here to rename it");
        }
        let here = job.status.finished() || job.options.ended != 0;
        if job.kind == JobType::Torrent
            && !job.options.torbox()
            && (job.options.seeds() && !here || self.seeding.lock().unwrap().contains_key(id))
        {
            bail!("others are getting this torrent from you, by the name it has. Rename it once that’s over");
        }
        // What it's going to be called may not be known yet.
        let old = called(&job).unwrap_or_default();
        // A list without a folder is only called something here.
        if job.is_list() && (here || !super::songs::is_song(&job)) && own_folder_of(&job).is_none() {
            let name = cleaned(name, "", true)?;
            return self.store.modify_job(id, |j| j.options.title = name);
        }
        let folder =
            own_folder_of(&job).is_some() || !old.is_empty() && disk::wait(|| files::roots(&job).first().is_some_and(|r| r.is_dir()));
        let name = cleaned(name, &old, folder)?;
        // What's being written stays as it is till it's here.
        if self.runtime(id).is_some() || (job.kind != JobType::Url && !here) {
            return self.store.modify_job(id, |j| j.options.rename = if name == old { String::new() } else { name });
        }
        self.rename_now(&job, &name)
    }

    fn rename_now(&self, job: &Job, name: &str) -> Result<Job> {
        let to = Path::new(&job.output).with_file_name(name);
        // One that waits has no file yet to be in the way.
        let taken = |o: &Job| o.id != job.id && o.kind == JobType::Url && !o.status.finished() && Path::new(&o.output) == to;
        if job.kind == JobType::Url && self.store.jobs()?.iter().any(taken) {
            bail!("another download on the list is going to be “{name}” in that folder");
        }
        let moves = disk::wait(|| {
            let all = moves(job, name)?;
            if all.is_empty() && job.status.finished() && called(job).as_deref() != Some(name) {
                bail!("its file isn’t where godl saved it any more");
            }
            if job.kind == JobType::Url && !there(Path::new(&job.output)) && there(&to) {
                bail!("there’s already something called “{name}” in that folder");
            }
            let its = self.songs_beside(job)?;
            move_all(&all)?;
            anyhow::Ok((all, its))
        })?;
        let (moves, its) = moves;
        let stored = self.store.modify_job(&job.id, |j| {
            let old = called(j);
            moved(j, &moves);
            if j.kind == JobType::Url {
                j.output = paths::to_string(&to);
            }
            // A torrent is looked for by the name it came with.
            if j.kind == JobType::Torrent && j.options.was.is_empty() {
                j.options.was = old.unwrap_or_default();
            }
            if own_folder_of(j).is_some() {
                j.options.title = name.into();
                in_folder(j, name);
            }
            j.options.rename.clear();
        });
        // Those of a playlist that came one by one.
        for o in its {
            let _ = self.store.modify_job(&o, |j| {
                moved(j, &moves);
                in_folder(j, name);
            });
        }
        if let Ok(now) = &stored {
            disk::wait(|| follow_list(job, now));
        }
        if stored.is_err() {
            let back: Vec<_> = moves.into_iter().rev().map(|(a, b)| (b, a)).collect();
            let _ = disk::wait(|| move_all(&back));
        }
        self.follower.changed();
        stored
    }

    /// Before a job runs: one that's been renamed gets the name back that it
    /// goes by, for as long as it does.
    pub(super) fn name_back(&self, id: &str) {
        let Ok(job) = self.store.job(id) else { return };
        let was = job.options.was.clone();
        if was.is_empty() {
            return;
        }
        let now = if job.options.rename.is_empty() { called(&job).unwrap_or_default() } else { job.options.rename.clone() };
        let _ = self.rename_now(&job, &was);
        let _ = self.store.modify_job(id, |j| {
            j.options.was.clear();
            j.options.rename = if now == was { String::new() } else { now };
        });
    }

    /// And once it's all here, the name that was asked for meanwhile.
    pub(super) fn name_at_last(&self, id: &str) {
        let Ok(job) = self.store.job(id) else { return };
        if job.options.rename.is_empty() {
            return;
        }
        if job.is_list() && own_folder_of(&job).is_none() {
            let _ = self.store.modify_job(id, |j| j.options.title = std::mem::take(&mut j.options.rename));
            return;
        }
        let folder = own_folder_of(&job).is_some() || disk::wait(|| files::roots(&job).first().is_some_and(|r| r.is_dir()));
        let done = cleaned(&job.options.rename, &called(&job).unwrap_or_default(), folder).and_then(|n| self.rename_now(&job, &n));
        if let Err(e) = done {
            let _ = self.store.modify_job(id, |j| {
                j.options.rename.clear();
                j.options.note = format!("it kept its name: {e:#}");
            });
        }
    }

    /// Puts a waiting download before another, or before all of them.
    pub(super) fn put_before(&self, id: &str, before: Option<&str>) -> Result<Job> {
        let _none_starts = self.starting.lock().unwrap();
        let job = self.job(id)?;
        if job.status != JobStatus::Queued {
            bail!("only a download that’s waiting has a turn");
        }
        let mut queue = self.store.queued_jobs()?;
        queue.retain(|j| j.id != id);
        let at = match before {
            None => 0,
            Some("") => queue.len(),
            Some(b) => queue.iter().position(|j| j.id == b).context("that download isn’t waiting any more")?,
        };
        if at == 0 {
            let first = queue.first().map_or(0, |j| j.options.turn);
            return self.store.modify_job(id, |j| j.options.turn = first.min(0) - 1);
        }
        queue.insert(at, job);
        // Below zero, so that what's added from now on comes after them.
        let n = queue.len() as i64;
        for (turn, j) in (-n..).zip(&queue) {
            if j.options.turn != turn {
                self.store.modify_job(&j.id, |j| j.options.turn = turn)?;
            }
        }
        self.job(id)
    }

    /// Has a download that stopped part way go on from a fresh link to the
    /// same file.
    pub(super) async fn new_link(self: &Arc<Self>, id: &str, link: &str, sure: bool) -> Result<Job> {
        let job = self.job(id)?;
        if job.kind != JobType::Url || job.options.channel != 0 {
            bail!("only a download from a direct link can get another one");
        }
        if !matches!(job.status, JobStatus::Paused | JobStatus::Failed | JobStatus::Canceled) || self.runtime(id).is_some() {
            bail!("pause it first; then it can go on from another link");
        }
        let link = link.trim();
        if !jobreq::is_direct(link) {
            bail!("paste a link that starts with https://");
        }
        let link = if remote::is(link) { self.keys.take(link)? } else { link.to_string() };
        // What it logged in with is for the site it was from.
        let host = |l: &str| url::Url::parse(l).ok().and_then(|u| u.host_str().map(String::from));
        let mut headers = job.options.headers.clone();
        if host(&link) != host(&job.source) {
            let secret =
                |h: &String| h.split(':').next().is_some_and(|n| ["cookie", "authorization"].contains(&n.trim().to_lowercase().as_str()));
            headers.retain(|h| !secret(h));
        }
        let set = reqhdr::HeaderSet::build(&headers, &job.options.cookies_file)?;
        let opt = downloader::Options {
            url: link.clone(),
            output: job.output.clone().into(),
            headers: Some(Arc::new(set)),
            keys: Some(self.keys.clone()),
            ..Default::default()
        };
        let had = downloader::Had { done: job.bytes_done, total: job.bytes_total, etag: &job.options.etag, url: &job.source };
        let goes_on = job.bytes_done > 0;
        if goes_on
            && !sure
            && let Some(why) = downloader::goes_on(&opt, &had).await?
        {
            return Err(Ask(why).into());
        }
        let _none_starts = self.starting.lock().unwrap();
        if self.runtime(id).is_some() {
            bail!("it’s going on already");
        }
        let in_pieces = goes_on && !sure && disk::wait(|| downloader::relink(Path::new(&job.output), &link));
        self.store.modify_job(id, |j| {
            (j.source, j.options.headers) = (link, headers);
            j.retry_count = 0;
            if sure || !goes_on {
                start_over(j);
                j.bytes_total = -1;
            } else {
                j.resume_offset = j.bytes_done;
                // Only one connection can go on with what one began.
                if !in_pieces {
                    j.concurrency = 1;
                }
                j.error_msg.clear();
                j.status = JobStatus::Queued;
            }
        })?;
        self.retrying.lock().unwrap().remove(id);
        drop(_none_starts);
        self.start_queued();
        self.job(id)
    }

    /// Deletes what a job wrote: what's whole goes to the bin, so that it
    /// can be had back. Where there's none, only once the user is `sure`.
    pub(super) fn put_away(&self, job: &Job, sure: bool) -> Result<()> {
        if bin_it::has_one() {
            for p in whole(job).into_iter().filter(|p| there(p)) {
                let why = match bin_it::bin(&p) {
                    Ok(true) => continue,
                    _ if sure => continue,
                    Ok(false) => format!("There’s no {} where “{{}}” is", bin_it::NAME),
                    Err(e) => format!("“{{}}” can’t go to the {} ({})", bin_it::NAME, e.root_cause()),
                };
                let why = why.replacen("{}", &paths::base_name(&paths::to_string(&p)), 1);
                return Err(Ask(why + ", so it would be gone for good.").into());
            }
        }
        delete_files(job);
        Ok(())
    }
}

/// What a job wrote that's worth having back: not the half of a file.
fn whole(job: &Job) -> Vec<PathBuf> {
    // A folder's files are done one by one.
    if !job.status.finished() && job.options.ended == 0 && job.kind != JobType::WebDav {
        return vec![];
    }
    let plain = |n: &&String| Path::new(n).file_name().is_some_and(|f| f == n.as_str());
    let mut all: Vec<PathBuf> = match job.kind {
        // The folder it's saved in is shared; only what the torrent added
        // to it may go.
        JobType::Torrent => job.resolved_paths.iter().filter(plain).map(|n| Path::new(&job.output).join(n)).collect(),
        JobType::Social | JobType::WebDav => job.resolved_paths.iter().map(PathBuf::from).collect(),
        JobType::Url => vec![job.output.clone().into()],
    };
    all.extend(job.options.unpacked.iter().map(PathBuf::from));
    all
}

#[cfg(test)]
mod tests;
