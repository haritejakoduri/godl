//! HTTP downloads for `godl url` and TorBox files: concurrent ranged
//! chunks when the server supports them, a single stream otherwise, with
//! resume from a saved offset or a chunk sidecar file.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::{
    canceled::Canceled,
    disk, ghrelease,
    httpx::{self, Body, Transfer},
    limiter::{self, Limiter},
    paths, remote,
    reqhdr::HeaderSet,
};

/// Called a few times a second with bytes done and the total (-1 if
/// unknown).
pub type ProgressFn = Arc<dyn Fn(i64, i64) + Send + Sync>;

#[derive(Clone, Default)]
pub struct Options {
    pub url: String,
    pub output: PathBuf,
    pub concurrency: usize,
    /// Resumes a single stream. The chunked path uses its sidecar.
    pub start_offset: i64,
    pub progress: Option<ProgressFn>,
    /// This job's own cap, shared by every chunk.
    pub limiter: Option<Arc<Limiter>>,
    /// The daemon-wide cap, waited on as well.
    pub global_limiter: Option<Arc<Limiter>>,
    /// Expected hex digest, checked once at the end. Empty to skip.
    pub sha256: String,
    pub headers: Option<Arc<HeaderSet>>,
    /// For links to FTP and SFTP servers.
    pub keys: Option<Arc<remote::Keys>>,
    /// Told what the server calls this very file (its ETag), before any of
    /// it arrives.
    pub tagged: Option<TaggedFn>,
}

pub type TaggedFn = Arc<dyn Fn(&str) + Send + Sync>;

impl Options {
    pub(crate) fn report(&self, done: i64, total: i64) {
        if let Some(p) = &self.progress {
            p(done, total);
        }
    }

    pub(crate) async fn throttle(&self, n: usize) {
        limiter::wait_all(n, [self.limiter.as_deref(), self.global_limiter.as_deref()]).await;
    }

    async fn get(&self, client: &Transfer, range: Option<&str>) -> Result<reqwest::Response> {
        httpx::fetch(client, Method::GET, &self.url, self.headers.as_deref(), range).await
    }
}

/// What happened, and how far it got either way: on a pause or failure
/// `bytes_done` is the caller's new resume point.
pub struct Outcome {
    pub bytes_done: i64,
    pub result: Result<()>,
}

impl Outcome {
    fn failed(bytes_done: i64, e: anyhow::Error) -> Self {
        Self { bytes_done, result: Err(e) }
    }
}

pub const SIDECAR_SUFFIX: &str = ".godl-progress.json";

pub fn sidecar_path(output: &Path) -> PathBuf {
    paths::with_suffix(output, SIDECAR_SUFFIX)
}

const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
/// Not too often: on a phone it takes another app's help to rename a file.
const SIDECAR_INTERVAL: Duration = Duration::from_secs(1);

/// The server answered a ranged request with the whole file. Every chunk
/// would write a full copy at its own offset, so chunking is abandoned.
#[derive(Debug, thiserror::Error)]
#[error("server ignored the Range header")]
struct RangeIgnored;

pub async fn run(cancel: &CancellationToken, opt: &Options) -> Outcome {
    let mut out = if remote::is(&opt.url) { remote::run(cancel, opt).await } else { run_web(cancel, opt).await };
    if out.result.is_ok() && !opt.sha256.is_empty() {
        let (path, want) = (opt.output.clone(), opt.sha256.clone());
        let checked = tokio::task::spawn_blocking(move || verify_checksum(&path, &want)).await;
        if let Err(e) = checked.map_err(Into::into).flatten() {
            remove(&opt.output);
            remove(&sidecar_path(&opt.output));
            out = Outcome::failed(0, e);
        }
    }
    out
}

async fn run_web(cancel: &CancellationToken, opt: &Options) -> Outcome {
    let started = async {
        let client = Transfer::for_job()?;
        let found = probe(&client, opt).await?;
        if let Some(tagged) = &opt.tagged {
            tagged(&found.etag);
        }
        Ok((client, found.ranges, found.total))
    };
    let (client, ranges, total) = match cancel.run_until_cancelled(started).await {
        None => return Outcome::failed(so_far(opt), Canceled.into()),
        // What's here still is: the link may only have expired.
        Some(Err(e)) => return Outcome::failed(so_far(opt), e),
        Some(Ok(v)) => v,
    };

    if opt.concurrency > 1 && ranges && total > 0 {
        let out = run_chunked(cancel, &client, opt, total).await;
        if out.result.as_ref().is_err_and(|e| e.is::<RangeIgnored>()) {
            // What the chunks wrote is garbage; start over as one stream.
            remove(&sidecar_path(&opt.output));
            run_single(cancel, &client, &Options { start_offset: 0, ..opt.clone() }, false, total).await
        } else {
            out
        }
    } else {
        run_single(cancel, &client, opt, ranges, total).await
    }
}

/// What an earlier attempt left here.
fn so_far(opt: &Options) -> i64 {
    let saved = disk::wait(|| fs::read(sidecar_path(&opt.output))).ok().and_then(|d| serde_json::from_slice::<Sidecar>(&d).ok());
    saved.map_or(opt.start_offset, |s| s.chunks.iter().map(|c| c.done).sum())
}

/// A whole-file digest can't say which part is bad, so a mismatch means
/// deleting and redownloading everything — as curl, wget and aria2 do.
fn verify_checksum(path: &Path, want: &str) -> Result<()> {
    let got = ghrelease::hash_file(path)?;
    let want = want.trim().to_lowercase();
    if got != want {
        bail!(
            "sha256 mismatch (got {got}, want {want}): the downloaded file doesn't match the expected checksum — likely corrupted or altered in transit, not a godl error; deleted it and a retry will redownload the whole file, since a whole-file checksum can't tell which part was bad"
        );
    }
    Ok(())
}

/// What the server says about a file.
struct Probed {
    ranges: bool,
    total: i64,
    etag: String,
}

/// Whether the server honors ranges, and the total size (-1 if unknown):
/// HEAD first, then a one-byte GET for servers that mishandle HEAD.
async fn probe(client: &Transfer, opt: &Options) -> Result<Probed> {
    // A weak one stays the same though the bytes don't.
    let etag = |r: &reqwest::Response| httpx::header(r, "etag").filter(|t| t.starts_with('"')).unwrap_or_default().to_string();
    if let Ok(r) = httpx::fetch(client, Method::HEAD, &opt.url, opt.headers.as_deref(), None).await
        && r.status().is_success()
    {
        let ranges = httpx::header(&r, "accept-ranges") == Some("bytes");
        return Ok(Probed { ranges, total: httpx::content_length(&r), etag: etag(&r) });
    }
    let r = opt.get(client, Some("bytes=0-0")).await?;
    match r.status() {
        StatusCode::PARTIAL_CONTENT => {
            let total = httpx::header(&r, "content-range").and_then(|v| v.rsplit_once('/')?.1.parse().ok());
            Ok(Probed { ranges: true, total: total.unwrap_or(-1), etag: etag(&r) })
        }
        StatusCode::OK => Ok(Probed { ranges: false, total: httpx::content_length(&r), etag: etag(&r) }),
        s => Err(httpx::refused(s)),
    }
}

fn open_output(path: &Path) -> Result<fs::File> {
    fs::OpenOptions::new().create(true).write(true).truncate(false).open(path).with_context(|| format!("opening {}", path.display()))
}

fn remove(path: &Path) {
    let _ = disk::wait(|| fs::remove_file(path));
}

/// Streams the whole file, or what's left of it, over one connection.
async fn run_single(cancel: &CancellationToken, client: &Transfer, opt: &Options, ranges: bool, total: i64) -> Outcome {
    let mut written = 0;
    let work = async {
        let file = disk::wait(|| {
            let file = open_output(&opt.output)?;
            if opt.start_offset > 0 && ranges && file.metadata()?.len() as i64 >= opt.start_offset {
                written = opt.start_offset;
            } else {
                file.set_len(0)?;
            }
            anyhow::Ok(file)
        })?;
        let range = (written > 0).then(|| format!("bytes={written}-"));
        let resp = opt.get(client, range.as_deref()).await?;
        match resp.status() {
            StatusCode::PARTIAL_CONTENT => {}
            // Asked to resume, sent everything: start over.
            StatusCode::OK => {
                written = 0;
                disk::wait(|| file.set_len(0))?;
            }
            // The offset is the end: the file was complete already.
            StatusCode::RANGE_NOT_SATISFIABLE if written > 0 && written == total => return Ok(()),
            s => return Err(httpx::refused(s)),
        }
        let mut body = Body::new(resp);
        let mut last = Instant::now();
        while let Some(data) = body.next().await? {
            opt.throttle(data.len()).await;
            let n = data.len() as i64;
            disk::write_at(&file, &data, written as u64)?;
            written += n;
            if last.elapsed() > PROGRESS_INTERVAL {
                opt.report(written, total);
                last = Instant::now();
            }
        }
        // Drop anything a longer previous attempt left past the end.
        disk::wait(|| file.set_len(written as u64))?;
        opt.report(written, total);
        Ok(())
    };
    let result = cancel.run_until_cancelled(work).await.unwrap_or_else(|| Err(Canceled.into()));
    Outcome { bytes_done: written, result }
}

/// Field names as the Go releases wrote them, so a download they left
/// half done resumes.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Chunk {
    start: i64,
    end: i64,
    done: i64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Sidecar {
    #[serde(rename = "URL")]
    url: String,
    #[serde(rename = "Total")]
    total: i64,
    #[serde(rename = "Chunks")]
    chunks: Vec<Chunk>,
}

/// The existing resume state if it still describes this download, or a
/// fresh even split.
fn load_or_init_sidecar(opt: &Options, total: i64) -> Sidecar {
    let path = sidecar_path(&opt.output);
    let saved = fs::read(&path).ok().and_then(|d| serde_json::from_slice::<Sidecar>(&d).ok());
    if let Some(s) = saved
        && s.total == total
        && !s.chunks.is_empty()
        && s.url == opt.url
        && opt.output.exists()
    {
        return s;
    }
    let n = (opt.concurrency as i64).clamp(1, total);
    let size = total / n;
    let chunks = (0..n).map(|i| Chunk { start: i * size, end: if i == n - 1 { total } else { (i + 1) * size }, done: 0 }).collect();
    let s = Sidecar { url: opt.url.clone(), total, chunks };
    // Before the file gets its full size: one without this is finished.
    write_sidecar(&path, &s);
    s
}

/// Via a temp file and rename: a crash mid-write would otherwise leave
/// truncated JSON and cost the whole download.
fn write_sidecar(path: &Path, s: &Sidecar) {
    let tmp = paths::with_suffix(path, ".tmp");
    let Ok(data) = serde_json::to_vec(s) else { return };
    if fs::write(&tmp, data).is_ok() && fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// What's here of a file that another link is to go on with.
pub struct Had<'a> {
    pub done: i64,
    /// -1 if nobody said.
    pub total: i64,
    pub etag: &'a str,
    /// The link it had until now.
    pub url: &'a str,
}

/// How much of what's here is held against what the new link leads to.
const COMPARED: i64 = 64 * 1024;

/// Whether the link in `opt` leads to the same file, and its server lets
/// it go on. If not, why. An error means that the link leads nowhere.
pub async fn goes_on(opt: &Options, had: &Had<'_>) -> Result<Option<String>> {
    let found = match (&opt.keys, remote::is(&opt.url)) {
        (Some(keys), true) => match remote::look(&opt.url, keys).await? {
            remote::Look::File(total) => Probed { ranges: true, total, etag: String::new() },
            remote::Look::Folder(..) => bail!("that link is to a folder"),
        },
        _ => probe(&Transfer::for_job()?, opt).await?,
    };
    if found.total >= 0 && had.total >= 0 && found.total != had.total {
        let size = |n: i64| crate::format::bytes(n);
        return Ok(Some(format!("It’s a different file: {} instead of {}.", size(found.total), size(had.total))));
    }
    let host = |u: &str| url::Url::parse(u).ok().and_then(|u| u.host_str().map(String::from));
    // Two servers have a name each for the same file.
    if !found.etag.is_empty() && !had.etag.is_empty() && found.etag != had.etag && host(&opt.url) == host(had.url) {
        return Ok(Some("The file on the server has changed since.".into()));
    }
    if !found.ranges {
        return Ok(Some("That server can’t go on from the middle of a file.".into()));
    }
    let Some((from, here)) = disk::wait(|| last_of(&opt.output, had.done)) else {
        return Ok(Some("What was downloaded isn’t here any more.".into()));
    };
    let there = match &opt.keys {
        Some(keys) if remote::is(&opt.url) => remote::piece(&opt.url, keys, from, here.len()).await?,
        _ => {
            let r = opt.get(&Transfer::for_job()?, Some(&format!("bytes={from}-{}", from + here.len() as i64 - 1))).await?;
            match r.status() {
                StatusCode::PARTIAL_CONTENT => {}
                StatusCode::OK => return Ok(Some("That server can’t go on from the middle of a file.".into())),
                s => return Err(httpx::refused(s)),
            }
            let (mut body, mut got) = (Body::new(r), vec![]);
            while got.len() < here.len()
                && let Some(data) = body.next().await?
            {
                got.extend_from_slice(&data);
            }
            got.truncate(here.len());
            got
        }
    };
    Ok((here != there).then(|| "It’s a different file: what’s in it isn’t the same.".into()))
}

/// The end of what's known to be here, and where that begins.
fn last_of(output: &Path, done: i64) -> Option<(i64, Vec<u8>)> {
    let saved = fs::read(sidecar_path(output)).ok().and_then(|d| serde_json::from_slice::<Sidecar>(&d).ok());
    let (start, end) = match saved {
        Some(s) => s.chunks.iter().rfind(|c| c.done > 0).map(|c| (c.start, c.start + c.done))?,
        None => (0, done),
    };
    let from = start.max(end - COMPARED);
    let mut here = vec![0; usize::try_from(end - from).ok().filter(|n| *n > 0)?];
    let mut f = fs::File::open(output).ok()?;
    io::Seek::seek(&mut f, io::SeekFrom::Start(from as u64)).ok()?;
    io::Read::read_exact(&mut f, &mut here).ok()?;
    Some((from, here))
}

/// Has what's here go on from another link. Whether it's in pieces.
pub fn relink(output: &Path, url: &str) -> bool {
    let path = sidecar_path(output);
    let Some(mut s) = fs::read(&path).ok().and_then(|d| serde_json::from_slice::<Sidecar>(&d).ok()) else { return false };
    s.url = url.into();
    write_sidecar(&path, &s);
    true
}

/// Splits the file into ranged requests written straight to their final
/// offsets, checkpointing each chunk's progress to the sidecar.
async fn run_chunked(cancel: &CancellationToken, client: &Transfer, opt: &Options, total: i64) -> Outcome {
    let sc_path = sidecar_path(&opt.output);
    let opened = disk::wait(|| {
        let sidecar = load_or_init_sidecar(opt, total);
        let file = open_output(&opt.output)?;
        file.set_len(total as u64)?;
        anyhow::Ok((sidecar, file))
    });
    let (sidecar, file) = match opened {
        Ok(v) => v,
        Err(e) => return Outcome::failed(0, e),
    };
    let n = sidecar.chunks.len();
    let shared = Arc::new(Chunked {
        client: client.clone(),
        opt: opt.clone(),
        file,
        done: AtomicI64::new(sidecar.chunks.iter().map(|c| c.done).sum()),
        state: Mutex::new(sidecar),
    });
    let snapshot = || shared.state.lock().unwrap().clone();
    let save = |s: &Sidecar| disk::wait(|| write_sidecar(&sc_path, s));

    let siblings = cancel.child_token();
    let ticker = async {
        let mut t = tokio::time::interval(PROGRESS_INTERVAL);
        let (mut saved, mut at) = (0, Instant::now());
        loop {
            t.tick().await;
            let done = shared.done.load(Ordering::Relaxed);
            opt.report(done, total);
            if done != saved && at.elapsed() >= SIDECAR_INTERVAL {
                save(&snapshot());
                (saved, at) = (done, Instant::now());
            }
        }
    };
    // A task each: in a single one, every packet of every connection would
    // have to be handed to the same thread.
    let mut tasks = JoinSet::new();
    for i in 0..n {
        let (shared, siblings) = (shared.clone(), siblings.clone());
        tasks.spawn(async move {
            let r = siblings.run_until_cancelled(shared.fetch(i)).await.unwrap_or(Ok(()));
            if r.as_ref().is_err_and(|e| e.is::<RangeIgnored>()) {
                siblings.cancel();
            }
            r
        });
    }
    let results = tokio::select! {
        r = tasks.join_all() => r,
        _ = ticker => unreachable!("the ticker never ends"),
    };

    // First: the cancellation it caused would mask the real reason, and
    // the partial file is unusable.
    if results.iter().any(|r| r.as_ref().is_err_and(|e| e.is::<RangeIgnored>())) {
        return Outcome::failed(0, RangeIgnored.into());
    }
    let sidecar = snapshot();
    save(&sidecar);
    let bytes_done = shared.done.load(Ordering::Relaxed);
    if let Some(e) = results.into_iter().find_map(Result::err) {
        return Outcome::failed(bytes_done, e);
    }
    if cancel.is_cancelled() {
        return Outcome::failed(bytes_done, Canceled.into());
    }
    if sidecar.chunks.iter().any(|c| c.done < c.end - c.start) {
        return Outcome::failed(bytes_done, anyhow!("download did not complete"));
    }
    remove(&sc_path);
    opt.report(total, total);
    Outcome { bytes_done: total, result: Ok(()) }
}

/// What the connections of one download share.
struct Chunked {
    client: Transfer,
    opt: Options,
    file: fs::File,
    state: Mutex<Sidecar>,
    done: AtomicI64,
}

impl Chunked {
    async fn fetch(&self, i: usize) -> Result<()> {
        let c = self.state.lock().unwrap().chunks[i].clone();
        let mut pos = c.start + c.done;
        if pos >= c.end {
            return Ok(());
        }
        let resp = self.opt.get(&self.client, Some(&format!("bytes={pos}-{}", c.end - 1))).await?;
        match resp.status() {
            StatusCode::PARTIAL_CONTENT => {}
            StatusCode::OK => return Err(RangeIgnored.into()),
            s => return Err(httpx::refused(s)),
        }
        let mut body = Body::new(resp);
        while pos < c.end {
            let Some(mut data) = body.next().await? else { break };
            // Never outside this chunk's window, whatever the server sends:
            // extra bytes would overwrite the next chunk's region.
            data.truncate((c.end - pos).min(data.len() as i64) as usize);
            self.opt.throttle(data.len()).await;
            let n = data.len() as i64;
            disk::write_at(&self.file, &data, pos as u64)?;
            pos += n;
            self.state.lock().unwrap().chunks[i].done = pos - c.start;
            self.done.fetch_add(n, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
