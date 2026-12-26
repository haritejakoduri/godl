//! What a job is made of: listings with per-file progress, and choosing
//! among a torrent's files.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Result, bail};

use super::{Daemon, FileEntry, TORRENT_INFO_TIMEOUT, parts::Parts};
use crate::{
    downloader::SIDECAR_SUFFIX,
    paths,
    store::{Job, JobStatus, JobType},
    torrent::{FileInfo, Selection},
    webdav,
};

/// A torrent can hold tens of thousands; nobody reads that far.
const MAX_FILES: usize = 5000;

pub(super) fn entries(files: Vec<FileInfo>) -> Vec<FileEntry> {
    let entry = |(index, f): (usize, FileInfo)| FileEntry { index, path: f.path, length: f.len, done: f.done, skipped: !f.selected };
    files.into_iter().enumerate().map(entry).collect()
}

impl Daemon {
    pub(super) fn running_parts(&self, id: &str) -> Option<Arc<Parts>> {
        self.runtime(id)?.live.lock().unwrap().parts.clone()
    }

    /// A job's files, a note on what's missing from the list, and whether
    /// files can be chosen from it.
    pub(super) fn job_files(&self, id: &str) -> Result<(Vec<FileEntry>, String, bool)> {
        let job = self.job(id)?;
        let torrent = job.kind == JobType::Torrent;
        let running = self.running_parts(id).map(|p| p.entries()).or_else(|| self.torrents.files(id).map(entries));
        if let Some(mut files) = running {
            let (n, live) = (files.len(), torrent && files.len() <= MAX_FILES);
            files.truncate(MAX_FILES);
            return Ok((files, capped(n), live));
        }
        let mut files = on_disk(&job);
        let any = !files.is_empty();
        let mut note = match job.kind {
            _ if job.status.finished() => "",
            JobType::Torrent if job.options.torbox() && job.status == JobStatus::Active => {
                "TorBox is downloading this torrent; the file list appears once it's ready."
            }
            JobType::Torrent if any => "Showing what's on disk so far. Resume the torrent to see every file and its progress.",
            JobType::Torrent => "The file list arrives once the torrent is running and has its metadata.",
            JobType::WebDav if any => "Showing what's downloaded so far. Resume the job to see every file on the server.",
            _ if !any => "Nothing has been saved yet.",
            _ => "",
        }
        .to_string();
        let more = capped(files.len());
        if !more.is_empty() && !note.is_empty() {
            note.push(' ');
        }
        files.truncate(MAX_FILES);
        Ok((files, note + &more, false))
    }

    /// Every file of a torrent job, marked with whether it's set to be
    /// downloaded. For one that isn't running this may have to ask peers.
    pub(super) async fn torrent_choice(&self, id: &str) -> Result<(String, Vec<FileEntry>)> {
        let job = self.torrent_job(id)?;
        if job.options.torbox()
            && let Some(answer) = self.torbox_choice(&job).await
        {
            return Ok(answer);
        }
        if let Some(files) = self.torrents.files(id) {
            return Ok((job.resolved_paths.first().cloned().unwrap_or_default(), entries(files)));
        }
        let sel = Selection::parse(&job.options.torrent_files)?;
        let meta = self.torrents.list(&job.source, TORRENT_INFO_TIMEOUT).await?;
        Ok((meta.name.clone(), entries(meta.list(&sel))))
    }

    pub(super) fn torrent_job(&self, id: &str) -> Result<Job> {
        let job = self.job(id)?;
        if job.kind != JobType::Torrent {
            bail!("job {id} is a {} job, not a torrent", job.kind);
        }
        Ok(job)
    }

    /// Changes which of a torrent's files are downloaded: at once if it's
    /// running, or for when it next does. A finished one runs again to
    /// fetch what was added; what's on disk isn't fetched twice.
    pub(super) async fn select_files(self: &Arc<Self>, id: &str, spec: &str) -> Result<Job> {
        let job = self.torrent_job(id)?;
        let sel = Selection::parse(spec)?;
        if self.torrents.files(id).is_some() {
            self.torrents.select(id, &sel).await?;
        }
        // A TorBox download takes a new choice by starting over.
        let restart = job.options.torbox() && matches!(job.status, JobStatus::Active | JobStatus::Queued);
        if restart {
            if let Some(p) = self.running_parts(id)
                && !p.files.iter().any(|f| sel.matches(f.index + 1, &f.path))
            {
                bail!("that choice leaves no files to download");
            }
            self.pause(id).await?;
        }
        self.stop_seeding(id).await;
        self.store.modify_job(id, |j| {
            j.options.torrent_files = spec.into();
            if restart || j.status.finished() {
                j.status = JobStatus::Queued;
                j.error_msg.clear();
            }
        })?;
        self.start_queued();
        self.job(id)
    }
}

fn capped(n: usize) -> String {
    if n > MAX_FILES { format!("Showing the first {MAX_FILES} of {n} files.") } else { String::new() }
}

/// Every file under `root`, or `root` itself if it's a file.
pub(super) fn walk(root: &Path, found: &mut Vec<(PathBuf, i64)>) {
    let Ok(m) = fs::symlink_metadata(root) else { return };
    if !m.is_dir() {
        return found.push((root.into(), m.len() as i64));
    }
    for e in fs::read_dir(root).into_iter().flatten().flatten() {
        walk(&e.path(), found);
    }
}

/// Where a job's downloaded files are.
pub(super) fn roots(job: &Job) -> Vec<PathBuf> {
    match job.kind {
        JobType::Url => vec![job.output.clone().into()],
        JobType::Torrent => job.resolved_paths.iter().map(|p| Path::new(&job.output).join(p)).collect(),
        JobType::Social | JobType::WebDav => job.resolved_paths.iter().map(PathBuf::from).collect(),
    }
}

/// A job's files as they are on disk now. A file not known to be whole
/// gets length 0, so it shows as what has arrived rather than as done.
pub(super) fn on_disk(job: &Job) -> Vec<FileEntry> {
    let mut roots = roots(job);
    if job.kind == JobType::WebDav && !job.status.finished() {
        // The folder also holds files still in progress.
        let name = webdav::split_source(&job.source).map(|(_, p)| paths::base_name(p.trim_end_matches('/')));
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            roots = vec![Path::new(&job.output).join(name)];
        }
    }
    let mut found = vec![];
    roots.iter().for_each(|r| walk(r, &mut found));
    let whole: HashSet<&Path> = job.resolved_paths.iter().map(Path::new).collect();
    let mut seen = HashSet::new();
    let mut files = vec![];
    for (p, size) in found {
        if paths::to_string(&p).ends_with(SIDECAR_SUFFIX) || !seen.insert(p.clone()) {
            continue;
        }
        let rel = p.strip_prefix(&job.output).ok().filter(|r| job.kind != JobType::Url && !r.as_os_str().is_empty());
        let path = rel.map_or_else(|| paths::base_name(&paths::to_string(&p)), slashed);
        let done = job.status.finished() || (job.kind == JobType::WebDav && whole.contains(p.as_path()));
        files.push(FileEntry { path, length: if done { size } else { 0 }, done: size, ..Default::default() });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files.iter_mut().enumerate().for_each(|(i, f)| f.index = i);
    files
}

pub(super) fn slashed(p: &Path) -> String {
    p.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}
