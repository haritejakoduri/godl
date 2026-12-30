//! The BitTorrent client: librqbit wrapped in the small surface the
//! daemon needs — add a job, choose its files, poll it, stream it, drop it.
//!
//! Pausing just drops the torrent. Adding it again checks what's on disk
//! first, so nothing already downloaded is fetched twice.

mod files;
mod selection;

use std::{
    collections::{HashMap, HashSet},
    fs,
    net::SocketAddr,
    num::NonZeroU32,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use bytes::Bytes;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ByteBufOwned, CloneToOwned, ConnectionOptions, DhtSessionConfig, ListenerMode,
    ListenerOptions, Magnet, ManagedTorrent, Session, SessionOptions, TorrentStatsState, ValidatedTorrentMetaV1Info, limits::LimitsConfig,
    torrent_from_bytes,
};
use tokio::{
    io::{AsyncRead, AsyncSeek},
    sync::OnceCell,
};

use self::files::{Files, Slot};
pub use self::selection::Selection;
use crate::{
    format, paths,
    proxy::{NO_PEERS, Peers},
    version::VERSION,
};

/// Tried first for incoming peers; any free port does if it's taken.
const PORT: u16 = 42069;

/// Peers send 16 KiB at a time, and the limiter refuses anything larger
/// than a second's allowance.
const MIN_RATE: i64 = 16 * 1024;

pub struct Engine {
    /// Started by the first torrent, so a machine that never uses one
    /// never joins the DHT or opens a port, and a client that can't start
    /// fails only torrent jobs.
    session: Mutex<Arc<OnceCell<Arc<Session>>>>,
    data_dir: PathBuf,
    global_limit: Mutex<i64>,
    /// How the next session reaches its peers.
    peers: Mutex<Peers>,
    active: Mutex<HashMap<String, Arc<Active>>>,
    /// For tests: loopback only, with these peers and no others.
    isolated: Option<Vec<SocketAddr>>,
}

struct Active {
    session: Arc<Session>,
    handle: Arc<ManagedTorrent>,
    meta: Arc<Meta>,
    files: Files,
    /// Parallel to `meta.files`.
    selected: Mutex<Vec<bool>>,
}

/// One file of a torrent.
#[derive(Clone, Debug, PartialEq)]
pub struct FileInfo {
    /// Slash-separated, without the torrent's own folder.
    pub path: String,
    pub len: i64,
    pub done: i64,
    pub selected: bool,
}

/// A torrent's contents, from its .torrent file or its peers.
pub struct Meta {
    pub info_hash: String,
    /// What it adds to the output directory: a folder, or its one file.
    pub name: String,
    files: Vec<MetaFile>,
    bytes: Bytes,
    peers: Vec<SocketAddr>,
}

struct MetaFile {
    path: String,
    /// Relative to the output directory.
    rel: PathBuf,
    len: i64,
    padding: bool,
}

pub struct Progress {
    pub done: i64,
    /// Only the selected files.
    pub total: i64,
    /// Bytes checked so far of what was on disk already, while that's
    /// still going on.
    pub checking: Option<i64>,
}

impl Meta {
    fn new(info_hash: String, info: &ValidatedTorrentMetaV1Info<ByteBufOwned>, bytes: Bytes, peers: Vec<SocketAddr>) -> Result<Self> {
        let details: Vec<_> = info.iter_file_details().map(|d| (d.filename.to_vec(), d.len as i64, d.attrs().padding)).collect();
        let single = info.info().files.is_none();
        let name = match info.name() {
            Some(n) => n.into_owned(),
            None if single => details[0].0.join("/"),
            None => info_hash.clone(),
        };
        // The names come from whoever made the torrent; none may lead
        // out of the output directory.
        let safe = |p: &Path| p.components().all(|c| matches!(c, Component::Normal(_))) && p.components().next().is_some();
        let top = PathBuf::from(paths::usable(&name));
        if !safe(&top) || top.components().count() != 1 {
            bail!("the torrent's name {name:?} isn't a plain file name");
        }
        let mut files = vec![];
        for (parts, len, padding) in details {
            let rel = if single { top.clone() } else { parts.iter().fold(top.clone(), |p, c| p.join(paths::usable(c))) };
            if !safe(&rel) || rel.components().count() < parts.len() {
                bail!("the torrent has an unsafe file name: {:?}", parts.join("/"));
            }
            files.push(MetaFile { path: if single { name.clone() } else { parts.join("/") }, rel, len, padding });
        }
        Ok(Self { info_hash, name, files, bytes, peers })
    }

    /// The files as they'd be with `sel` chosen and nothing downloaded.
    pub fn list(&self, sel: &Selection) -> Vec<FileInfo> {
        let chosen = self.choose(sel);
        self.files.iter().zip(chosen).map(|(f, selected)| FileInfo { path: f.path.clone(), len: f.len, done: 0, selected }).collect()
    }

    fn choose(&self, sel: &Selection) -> Vec<bool> {
        self.files.iter().enumerate().map(|(i, f)| sel.matches(i + 1, &f.path)).collect()
    }
}

fn parse_file(bytes: Bytes) -> Result<Meta> {
    let t = torrent_from_bytes(&bytes).map_err(|e| anyhow!("loading torrent file: {e:#}"))?;
    let info_hash = t.info_hash.as_string();
    let info = t.info.data.clone_to_owned(None).validate().context("loading torrent file")?;
    Meta::new(info_hash, &info, bytes, vec![])
}

fn read_file(path: &str) -> Result<Meta> {
    parse_file(fs::read(path).context("loading torrent file")?.into())
}

/// A magnet link's or .torrent file's info hash (hex), without touching
/// the network.
pub fn info_hash_of(source: &str) -> Result<String> {
    if !source.starts_with("magnet:") {
        return Ok(read_file(source)?.info_hash);
    }
    let hash = Magnet::parse(source)?.as_id20().context("the magnet link has no BitTorrent v1 info hash")?.as_string();
    if hash.bytes().all(|b| b == b'0') {
        bail!("invalid torrent source: empty/zero info hash");
    }
    Ok(hash)
}

fn limit(bps: i64) -> Option<NonZeroU32> {
    (bps > 0).then(|| NonZeroU32::new(bps.clamp(MIN_RATE, u32::MAX as i64) as u32)).flatten()
}

impl Engine {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            session: Default::default(),
            data_dir,
            global_limit: Mutex::new(0),
            peers: Default::default(),
            active: Default::default(),
            isolated: None,
        }
    }

    #[cfg(test)]
    pub fn isolated(data_dir: PathBuf, peers: Vec<SocketAddr>) -> Self {
        Self { isolated: Some(peers), ..Self::new(data_dir) }
    }

    async fn session(&self) -> Result<Arc<Session>> {
        if self.peers() == Peers::No {
            bail!(NO_PEERS);
        }
        let cell = self.session.lock().unwrap().clone();
        cell.get_or_try_init(|| self.start()).await.cloned().context("starting the torrent client")
    }

    /// The client, if it was needed yet.
    fn started(&self) -> Option<Arc<Session>> {
        self.session.lock().unwrap().get().cloned()
    }

    pub fn peers(&self) -> Peers {
        self.peers.lock().unwrap().clone()
    }

    /// Sets how peers are reached, and says whether that's a change. It's for
    /// [`Self::start_over`] to end what still goes the other way.
    pub fn reach_by(&self, peers: Peers) -> bool {
        let mut now = self.peers.lock().unwrap();
        let changed = *now != peers;
        *now = peers;
        changed
    }

    /// Whether the system has closed its port, and its other sockets with it.
    pub async fn is_cut_off(&self) -> bool {
        match self.started().and_then(|s| s.listen_addr()) {
            Some(at) => crate::httpserve::is_shut(at).await,
            None => false,
        }
    }

    /// Ends the client, so that the next torrent starts a new one. Those that
    /// ran in it have to be added again.
    pub async fn start_over(&self) {
        let old = std::mem::take(&mut *self.session.lock().unwrap());
        if let Some(s) = old.get() {
            s.stop().await;
        }
    }

    async fn start(&self) -> Result<Arc<Session>> {
        crate::httpx::init_tls();
        let through = match self.peers() {
            Peers::Through(url) => Some(url),
            _ => None,
        };
        let options = |port: u16, ipv4_only: bool| {
            // A SOCKS5 proxy only takes connections that are made, over TCP.
            // Anything else would show this computer's own address.
            let direct = through.is_none();
            let public = self.isolated.is_none();
            let ip: std::net::IpAddr = if public { [0u16; 8].into() } else { [127, 0, 0, 1].into() };
            SessionOptions {
                dht: (public && direct).then_some(DhtSessionConfig { bootstrap_addrs: None, port: None, persistence: None }),
                disable_trackers: !public,
                disable_local_service_discovery: true,
                connect: through.clone().map(|url| ConnectionOptions { proxy_url: Some(url), ..Default::default() }),
                listen: direct.then(|| ListenerOptions {
                    mode: if public { ListenerMode::TcpAndUtp } else { ListenerMode::TcpOnly },
                    listen_addr: (ip, port).into(),
                    enable_upnp_port_forwarding: public,
                    ipv4_only,
                    ..Default::default()
                }),
                ipv4_only,
                client_name_and_version: Some(format!("godl {VERSION}")),
                ratelimits: LimitsConfig { upload_bps: None, download_bps: limit(*self.global_limit.lock().unwrap()) },
                ..Default::default()
            }
        };
        // The port may be taken by another client, and a host may have no
        // IPv6 at all.
        let attempts: &[(u16, bool)] =
            if self.isolated.is_some() { &[(0, true)] } else { &[(PORT, false), (0, false), (PORT, true), (0, true)] };
        let mut last = anyhow!("no attempt made");
        for (port, v4) in attempts {
            match Session::new_with_opts(self.data_dir.clone(), options(*port, *v4)).await {
                Ok(s) => return Ok(s),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Caps every torrent's download combined; 0 removes the cap.
    pub fn set_global_limit(&self, bps: i64) {
        *self.global_limit.lock().unwrap() = bps;
        if let Some(s) = self.started() {
            s.ratelimits.set_download_bps(limit(bps));
        }
    }

    /// Reads a torrent's contents — from peers, for a magnet link, which
    /// can take as long as it takes to find one.
    pub async fn resolve(&self, source: &str) -> Result<Arc<Meta>> {
        let hash = info_hash_of(source)?;
        let running = self.active.lock().unwrap().values().find(|a| a.meta.info_hash == hash).map(|a| a.meta.clone());
        if let Some(meta) = running {
            return Ok(meta);
        }
        if !source.starts_with("magnet:") {
            return Ok(Arc::new(read_file(source)?));
        }
        let opts = AddTorrentOptions { list_only: true, initial_peers: self.isolated.clone(), ..Default::default() };
        match self.session().await?.add_torrent(AddTorrent::from_url(source), Some(opts)).await? {
            AddTorrentResponse::ListOnly(l) => Ok(Arc::new(Meta::new(hash, &l.info, l.torrent_bytes, l.seen_peers)?)),
            _ => bail!("the torrent client didn't list the torrent"),
        }
    }

    /// [`Engine::resolve`], giving up after `timeout`.
    pub async fn list(&self, source: &str, timeout: Duration) -> Result<Arc<Meta>> {
        match tokio::time::timeout(timeout, self.resolve(source)).await {
            Ok(r) => r,
            Err(_) => bail!("timed out after {} fetching the torrent's metadata from peers", format::duration(timeout)),
        }
    }

    /// Starts downloading `sel`'s files of a resolved torrent under
    /// `output`. Fails if `sel` matches nothing.
    pub async fn add(&self, job: &str, meta: Arc<Meta>, output: &Path, sel: &Selection, limit_bps: i64) -> Result<()> {
        let selected = meta.choose(sel);
        if !selected.contains(&true) {
            bail!("matched none of the torrent's {} file(s) — see \"godl torrent --list-files\"", selected.len());
        }
        let files = Files(Arc::new(meta.files.iter().map(|f| Slot::new(output.join(&f.rel), f.len as u64, f.padding)).collect()));
        let mut peers = meta.peers.clone();
        peers.extend(self.isolated.iter().flatten());
        let opts = AddTorrentOptions {
            only_files: Some(indices(&selected)),
            overwrite: true,
            output_folder: Some(paths::to_string(output)),
            storage_factory: Some(files.factory()),
            initial_peers: Some(peers),
            ratelimits: LimitsConfig { upload_bps: None, download_bps: limit(limit_bps) },
            ..Default::default()
        };
        let session = self.session().await?;
        let added = session.add_torrent(AddTorrent::from_bytes(meta.bytes.clone()), Some(opts)).await?;
        let AddTorrentResponse::Added(_, handle) = added else {
            bail!("another job is already downloading this torrent");
        };
        let active = Arc::new(Active { session, handle, meta, files, selected: Mutex::new(selected) });
        self.active.lock().unwrap().insert(job.into(), active);
        Ok(())
    }

    fn get(&self, job: &str) -> Option<Arc<Active>> {
        self.active.lock().unwrap().get(job).cloned()
    }

    /// Changes which files a running job downloads. Fails, changing
    /// nothing, if `sel` matches none.
    pub async fn select(&self, job: &str, sel: &Selection) -> Result<()> {
        let a = self.get(job).with_context(|| format!("torrent job {job} is not running"))?;
        let selected = a.meta.choose(sel);
        if !selected.contains(&true) {
            bail!("that choice leaves no files to download");
        }
        *a.selected.lock().unwrap() = selected;
        let session = a.session.clone();
        let apply = async move {
            a.handle.wait_until_initialized().await?;
            let want: HashSet<usize> = indices(&a.selected.lock().unwrap()).into_iter().collect();
            session.update_only_files(&a.handle, &want).await
        };
        // The client takes a new choice only once it has checked what's on
        // disk, which for a big torrent is too long to keep anyone waiting.
        let mut apply = Box::pin(apply);
        if let Ok(r) = tokio::time::timeout(Duration::from_secs(1), &mut apply).await {
            return r;
        }
        tokio::spawn(async move {
            if let Err(e) = apply.await {
                crate::log!("changing a torrent's files: {e:#}");
            }
        });
        Ok(())
    }

    /// A running job's files, `None` until its metadata has arrived.
    pub fn files(&self, job: &str) -> Option<Vec<FileInfo>> {
        let a = self.get(job)?;
        let done = a.handle.stats().file_progress;
        let selected = a.selected.lock().unwrap().clone();
        let info = |(i, f): (usize, &MetaFile)| FileInfo {
            path: f.path.clone(),
            len: f.len,
            done: done.get(i).map_or(0, |d| *d as i64),
            selected: selected[i],
        };
        Some(a.meta.files.iter().enumerate().map(info).collect())
    }

    /// How far a running job is, giving files that are now complete their
    /// real names. An error means the client gave up on it.
    pub fn progress(&self, job: &str) -> Result<Option<Progress>> {
        let Some(a) = self.get(job) else { return Ok(None) };
        let stats = a.handle.stats();
        if let TorrentStatsState::Error = stats.state {
            // The full chain is in debug format; its first lines say it.
            let e = stats.error.unwrap_or_default();
            bail!("torrent client: {}", e.lines().filter(|l| !l.trim().is_empty()).take(3).collect::<Vec<_>>().join(" "));
        }
        let checking = matches!(stats.state, TorrentStatsState::Initializing { .. }).then_some(stats.progress_bytes as i64);
        let mut p = Progress { done: 0, total: 0, checking };
        let selected = a.selected.lock().unwrap().clone();
        for (i, f) in a.meta.files.iter().enumerate().filter(|(i, f)| selected[*i] && !f.padding) {
            let done = stats.file_progress.get(i).map_or(0, |d| *d as i64);
            if checking.is_none() && done >= f.len {
                a.files.finish(i)?;
            }
            p.done += done;
            p.total += f.len;
        }
        Ok(Some(p))
    }

    /// Bytes a running job has sent to peers since it was added.
    pub fn uploaded(&self, job: &str) -> i64 {
        self.get(job).map_or(0, |a| a.handle.stats().uploaded_bytes as i64)
    }

    /// Opens a running job's file for playing while it downloads: pieces
    /// just ahead of where it's read are fetched first.
    pub async fn stream(&self, job: &str, file: usize) -> Option<(FileInfo, impl AsyncRead + AsyncSeek + Send + Unpin + use<>)> {
        let a = self.get(job)?;
        let info = self.files(job)?.get(file)?.clone();
        Some((info, a.handle.clone().stream(file).await.ok()?))
    }

    /// Stops a job's torrent. What it has downloaded stays on disk.
    pub async fn drop_job(&self, job: &str) {
        let Some(a) = self.active.lock().unwrap().remove(job) else { return };
        let _ = a.session.delete(a.handle.id().into(), false).await;
    }

    pub async fn close(&self) {
        self.active.lock().unwrap().clear();
        if let Some(s) = self.started() {
            s.stop().await;
        }
    }

    #[cfg(test)]
    pub async fn listen_addr(&self) -> SocketAddr {
        self.session().await.unwrap().listen_addr().unwrap()
    }
}

fn indices(selected: &[bool]) -> Vec<usize> {
    selected.iter().enumerate().filter_map(|(i, s)| s.then_some(i)).collect()
}

#[cfg(test)]
pub(crate) mod tests;
