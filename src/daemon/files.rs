//! What a job is made of: listings with per-file progress, choosing among
//! a torrent's files, and the .torrent itself.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use percent_encoding::percent_decode_str;
use sha2::{Digest, Sha256};
use url::Url;

use super::{Daemon, FileEntry, TORRENT_INFO_TIMEOUT, parts::Parts};
use crate::{
    disk,
    downloader::SIDECAR_SUFFIX,
    httpx, jobreq, paths,
    store::{Job, JobStatus, JobType},
    torrent::{FileInfo, Selection},
    webdav,
};

/// A torrent can hold tens of thousands; nobody reads that far.
const MAX_FILES: usize = 5000;

/// Real ones run from a few KB to a couple of MB.
pub(super) const MAX_TORRENT: usize = 16 << 20;

pub(super) fn entries(files: Vec<FileInfo>) -> Vec<FileEntry> {
    let entry = |(index, f): (usize, FileInfo)| FileEntry { index, path: f.path, length: f.len, done: f.done, skipped: !f.selected };
    files.into_iter().enumerate().map(entry).collect()
}

/// Saves a .torrent under a name of its own among godl's files.
pub(crate) fn keep_torrent(data_dir: &Path, name: &str, data: &[u8]) -> Result<PathBuf> {
    if data.first() != Some(&b'd') {
        bail!("that isn't a .torrent file");
    }
    let safe = |c: char| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' };
    let name: String = paths::base_name(name).chars().map(safe).collect();
    let name = match name.trim_matches(['.', '_']) {
        "" => "upload",
        n => n.trim_end_matches(".torrent"),
    };
    let dir = data_dir.join("uploads");
    paths::create_private_dir(&dir)?;
    // The same one again is the same file.
    let path = dir.join(format!("{}-{name}.torrent", hex::encode(&Sha256::digest(data)[..4])));
    paths::write_private(&path, data)?;
    Ok(path)
}

impl Daemon {
    /// Fetches a .torrent that's on the web and returns its path. Any other
    /// source is returned as it is.
    pub(super) async fn local_torrent(&self, source: String) -> Result<String> {
        if !jobreq::is_web(&source) {
            return Ok(source);
        }
        let resp = async { httpx::client(httpx::METADATA_TIMEOUT)?.get(&source).send().await.map_err(httpx::plain) };
        self.answered_torrent(&source, resp.await).await
    }

    /// The same of a link that's in someone's feed.
    pub(super) async fn fed_torrent(&self, source: &str, from: &str) -> Result<String> {
        self.answered_torrent(source, httpx::get_from(source, from, false).await).await
    }

    async fn answered_torrent(&self, source: &str, resp: Result<reqwest::Response>) -> Result<String> {
        let url = Url::parse(source).context("invalid URL")?;
        let read = async {
            let resp = resp?;
            if !resp.status().is_success() {
                return Err(httpx::refused(resp.status()));
            }
            Ok(axum::body::to_bytes(axum::body::Body::from_stream(resp.bytes_stream()), MAX_TORRENT).await?)
        };
        let data = tokio::time::timeout(httpx::METADATA_TIMEOUT, read)
            .await
            .context("the server didn't answer")?
            .context("fetching the .torrent")?;
        self.keep_torrent(&percent_decode_str(url.path()).decode_utf8_lossy(), &data)
    }

    /// Saves a .torrent that isn't a file on this machine, and returns the
    /// path to add it by.
    pub(super) fn keep_torrent(&self, name: &str, data: &[u8]) -> Result<String> {
        Ok(paths::to_string(&keep_torrent(&self.data_dir, name, data)?))
    }

    /// The path of one that's been saved so already, by its name alone:
    /// that may come from anywhere.
    pub(super) fn kept_torrent(&self, name: &str) -> Result<String> {
        let path = self.data_dir.join("uploads").join(name);
        let own = name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) && !name.starts_with('.');
        if !own || !name.ends_with(".torrent") || !path.is_file() {
            bail!("godl has no such .torrent file");
        }
        Ok(paths::to_string(&path))
    }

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
        if let [f] = &mut files[..]
            && job.kind == JobType::Url
            && !job.status.finished()
        {
            // Fetched over several connections, it's as large as it's going
            // to be from the start.
            let v = self.view(job.clone()).job;
            (f.done, f.length) = (v.bytes_done, v.bytes_total.max(0));
        }
        let any = !files.is_empty();
        let mut note = match job.kind {
            _ if job.options.torbox_only => "",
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
        if job.options.torbox_only {
            return self.download_here(id, spec).await;
        }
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
pub(crate) fn roots(job: &Job) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = match job.kind {
        JobType::Url => vec![job.output.clone().into()],
        JobType::Torrent => job.resolved_paths.iter().map(|p| Path::new(&job.output).join(p)).collect(),
        JobType::Social | JobType::WebDav => job.resolved_paths.iter().map(PathBuf::from).collect(),
    };
    // Unless it's in one of those already.
    let more: Vec<_> = job.options.unpacked.iter().map(PathBuf::from).filter(|u| !roots.iter().any(|r| u.starts_with(r))).collect();
    roots.extend(more);
    roots
}

/// What the player and the library know a file by that's in one of a job's
/// `roots`: its name, and the folder it came in.
pub(super) fn name_in(job: &Job, root: &Path, file: &Path) -> String {
    let out = Path::new(&job.output);
    let out = if job.options.folder.as_ref().is_some_and(|f| f.name.is_empty()) { out.parent().unwrap_or(out) } else { out };
    let songs = (job.kind == JobType::Social).then_some(out);
    let rel = songs.and_then(|o| file.strip_prefix(o).ok()).or_else(|| file.strip_prefix(root.parent()?).ok());
    slashed(rel.unwrap_or(file))
}

/// And the file that has such a name.
pub(super) fn named(job: &Job, name: &str) -> Option<PathBuf> {
    roots(job).into_iter().find(|r| name_in(job, r, r) == name)
}

/// A job's files as they are on disk now. A file not known to be whole
/// gets length 0, so it shows as what has arrived rather than as done.
pub(super) fn on_disk(job: &Job) -> Vec<FileEntry> {
    let mut roots = roots(job);
    if job.kind == JobType::WebDav && !job.status.finished() {
        // The folder also holds files still in progress.
        let name = webdav::split_source(&job.source).map(|(_, p)| paths::base_name(p.trim_end_matches('/')));
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            roots = vec![Path::new(&job.output).join(paths::usable(&name))];
        }
    }
    let mut found = vec![];
    disk::wait(|| roots.iter().for_each(|r| walk(r, &mut found)));
    let whole: HashSet<&Path> = job.resolved_paths.iter().map(Path::new).collect();
    let mut seen = HashSet::new();
    let mut files = vec![];
    for (p, size) in found {
        if paths::to_string(&p).ends_with(SIDECAR_SUFFIX) || !seen.insert(p.clone()) {
            continue;
        }
        let above = job.options.unpacked.iter().map(Path::new).find(|u| p.starts_with(u)).and_then(Path::parent);
        let above = above.filter(|_| job.kind == JobType::Url).unwrap_or(Path::new(&job.output));
        let rel = p.strip_prefix(above).ok().filter(|r| !r.as_os_str().is_empty());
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
