//! The background process that owns every download. The command line,
//! the dashboard, the tray and the web page are all clients of it.

mod arrive;
mod away;
mod backup;
mod casting;
mod change;
mod clean;
pub mod client;
mod devices;
mod drives;
mod files;
mod find;
mod follow;
mod followpause;
#[cfg(test)]
mod formtests;
mod hold;
pub mod inside;
mod ipc;
mod jobs;
mod library;
mod pace;
mod parts;
pub mod protocol;
mod proxy;
mod queue;
mod room;
mod run;
mod settings;
mod songs;
#[cfg(all(test, unix))]
mod songtests;
mod sources;
#[cfg(all(test, unix))]
mod sourcetests;
mod sponsors;
mod stream;
pub mod telegram;
#[cfg(test)]
mod tests;
mod torbox;
mod torboxonly;
mod tv;
mod update;
mod usage;
mod wary;
mod web;
mod webapi;
#[cfg(test)]
mod webtests;
pub mod whendone;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock, atomic::AtomicBool},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::{Notify, OnceCell, broadcast},
};
use tokio_util::sync::CancellationToken;

pub(crate) use self::files::{keep_torrent, roots};
pub use self::run::{look_at_video, ytdlp_auth_args};
use self::{
    ipc::Conn,
    protocol::{Cmd, FileEntry, JobView, Kind, Request, Response},
    queue::Runtime,
    run::Seeder,
    stream::StreamServer,
};
use crate::{
    connections::Book,
    folders::{self, Away, Folders, Private},
    jobreq,
    limiter::Limiter,
    paths, phone, process, remote,
    store::{Job, JobStatus, JobType, Settings, Store},
    torrent::{Engine, Selection},
    version::VERSION,
};

/// How long "--list-files" waits for a magnet's metadata from peers.
const TORRENT_INFO_TIMEOUT: Duration = Duration::from_secs(90);
/// How often a client watching the job list hears about changes.
const SNAPSHOT_INTERVAL: Duration = Duration::from_millis(500);

/// A backup as base64, and some.
const MAX_REQUEST: u64 = (crate::backup::MOST as u64) * 3 / 2;

/// Delays that tests shorten.
#[derive(Clone, Copy)]
struct Timing {
    torbox_poll: Duration,
    /// For a torrent waiting in TorBox's queue, which takes listing all
    /// of them.
    torbox_queue_poll: Duration,
    /// For asking peers for a magnet's file order.
    torbox_meta: Duration,
    /// The first auto-retry's delay; each further one is three times
    /// longer.
    retry: Duration,
    /// How long a site that takes godl for a bot is first left alone.
    bot: Duration,
}

pub struct Daemon {
    store: Store,
    torrents: Engine,
    data_dir: PathBuf,
    connections: Book,
    /// The logins for FTP and SFTP servers.
    keys: Arc<remote::Keys>,
    timing: Timing,

    /// Jobs running now; an entry is what holds a concurrency slot.
    running: Mutex<HashMap<String, Arc<Runtime>>>,
    /// Held while looking for queued jobs to start.
    starting: Mutex<()>,
    /// Finished torrents still uploading. They hold no slot.
    seeding: Mutex<HashMap<String, Seeder>>,
    /// When failed jobs are to be tried again.
    retrying: Mutex<HashMap<String, Instant>>,
    /// The sites that are left alone for now.
    wary: wary::Wary,
    /// And how much the others were asked.
    pace: pace::Pace,

    /// The settings table as last saved.
    settings: RwLock<Settings>,
    /// One bucket shared by every url, webdav and TorBox job. Re-rated in
    /// place on a settings change, so running downloads feel it.
    global_limiter: Arc<Limiter>,

    /// Whether the network is one that costs. Only a phone says so.
    metered: AtomicBool,
    /// Those that may be chosen to download to and to share.
    pub(crate) folders: Folders,
    /// Jobs whose drive isn't there: the folder, and what to call the drive.
    away: Mutex<HashMap<String, (PathBuf, Away)>>,
    /// Archives that are being opened with a password.
    unlocking: Mutex<std::collections::HashSet<String>>,
    library: library::Library,
    lyrics: crate::lyrics::Service,
    room: room::Room,
    usage: usage::Usage,
    /// Has [`Daemon::keep_hours`] look at what waits.
    look_again: Notify,

    logs: broadcast::Sender<LogLine>,
    stream_server: OnceCell<StreamServer>,
    web: web::Web,
    tv: tv::Tv,
    shown: sources::Shown,
    sponsors: sponsors::Sponsors,
    telegram: telegram::Telegram,
    pub(crate) follower: follow::Follower,
    backups: backup::Backups,
    updates: update::Updates,
    /// What's playing on the TV.
    pub cast: crate::cast::Caster,
    pub(crate) devices: Arc<crate::devices::Devices>,
    /// What's to be done once nothing's left to download.
    when_done: whendone::WhenDone,
    /// Ends [`Daemon::serve`]. Jobs cut off by it stay "active" in the
    /// store, which is how the next daemon knows to resume them.
    stop: CancellationToken,
    #[cfg(test)]
    torbox_url: std::sync::OnceLock<String>,
    #[cfg(test)]
    downloads: std::sync::OnceLock<PathBuf>,
}

#[derive(Clone)]
struct LogLine {
    job: String,
    /// `None` ends the job's log.
    text: Option<String>,
}

impl Daemon {
    pub fn new() -> Result<Arc<Self>> {
        let timing = Timing {
            torbox_poll: Duration::from_secs(4),
            torbox_queue_poll: Duration::from_secs(20),
            torbox_meta: Duration::from_secs(30),
            retry: Duration::from_secs(5),
            bot: Duration::from_secs(15 * 60),
        };
        let torrents = Engine::new(paths::torrent_data_dir()?);
        Self::build(paths::data_dir()?, &paths::db_path()?, Book::open()?, torrents, timing)
    }

    fn build(data_dir: PathBuf, db: &Path, connections: Book, torrents: Engine, timing: Timing) -> Result<Arc<Self>> {
        let store = Store::open(db)?;
        let devices = crate::devices::Devices::open(&data_dir, db)?;
        let settings = store.settings()?;
        // Tests save next to it all.
        let own = if cfg!(test) { data_dir.join("own") } else { data_dir.clone() };
        folders::recall(store.drives()?);
        let d = Self {
            folders: Folders::new(Private::new(&[own]))?,
            away: Default::default(),
            wary: Self::load_wary(&store),
            pace: Self::load_pace(&store),
            store,
            torrents,
            tv: tv::Tv::new(&data_dir),
            library: library::Library::new(&data_dir),
            lyrics: Default::default(),
            keys: Arc::new(remote::Keys::at(data_dir.join("logins.json"))),
            when_done: Default::default(),
            data_dir,
            connections,
            timing,
            running: Default::default(),
            starting: Default::default(),
            seeding: Default::default(),
            retrying: Default::default(),
            global_limiter: Limiter::shared(0),
            settings: RwLock::new(Settings::default()),
            metered: AtomicBool::new(false),
            unlocking: Default::default(),
            room: Default::default(),
            usage: Default::default(),
            look_again: Notify::new(),
            logs: broadcast::channel(1024).0,
            stream_server: OnceCell::new(),
            web: Default::default(),
            shown: Default::default(),
            sponsors: Default::default(),
            telegram: Default::default(),
            follower: Default::default(),
            backups: Default::default(),
            updates: Default::default(),
            cast: Default::default(),
            devices,
            stop: CancellationToken::new(),
            #[cfg(test)]
            torbox_url: Default::default(),
            #[cfg(test)]
            downloads: Default::default(),
        };
        d.adopt_settings(settings);
        Ok(Arc::new(d))
    }

    /// Resumes what a previous daemon left unfinished, then answers
    /// clients until told to stop.
    pub async fn serve(self: &Arc<Self>) -> Result<()> {
        let sock = paths::socket_path();
        if client::ping(&sock).await.is_some() {
            bail!("a godl daemon is already running");
        }
        let _ = std::fs::remove_file(&sock); // left by a killed daemon
        let listener = ipc::Listener::bind(&sock).with_context(|| format!("listening on {}", sock.display()))?;
        if paths::on_phone() {
            self.network(phone::metered());
        }
        self.resume_interrupted();
        tokio::spawn(self.clone().follow_all());
        tokio::spawn(self.clone().keep_hours());
        tokio::spawn(self.clone().keep_clean());
        tokio::spawn(self.clone().keep_sending());
        if let Err(e) = self.sync_web(&self.settings()).await {
            crate::log!("{e:#}");
        }
        self.start_devices().await;
        loop {
            let conn = tokio::select! {
                c = listener.accept() => c,
                _ = self.stop.cancelled() => break,
            };
            match conn {
                Ok(c) => {
                    let d = self.clone();
                    tokio::spawn(async move { d.answer(c).await });
                }
                Err(e) => {
                    crate::log!("accept: {e}");
                    // Out of file descriptors, most likely.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
        let _ = std::fs::remove_file(&sock);
        self.cast.stop().await;
        self.close_web().await;
        self.devices.stop();
        self.torrents.close().await;
        Ok(())
    }

    fn resume_interrupted(self: &Arc<Self>) {
        let jobs = match self.store.jobs() {
            Ok(j) => j,
            Err(e) => return crate::log!("resume scan: {e:#}"),
        };
        for j in jobs {
            let settled = match j.status {
                // The download itself is done; seeding doesn't outlive
                // the daemon.
                JobStatus::Seeding => JobStatus::Completed,
                JobStatus::Active | JobStatus::Queued if self.is_held(&j) => JobStatus::Paused,
                JobStatus::Active => JobStatus::Queued,
                _ => continue,
            };
            if let Err(e) = self.store.update_status(&j.id, settled, "") {
                crate::log!("resume scan: job {}: {e:#}", j.id);
            }
        }
        self.start_queued();
    }

    async fn answer(self: Arc<Self>, conn: Box<dyn Conn>) {
        let mut conn = BufReader::new(conn);
        let mut line = vec![];
        // The largest real request is a backup to load.
        match (&mut conn).take(MAX_REQUEST).read_until(b'\n', &mut line).await {
            Ok(n) if n > 0 => {}
            _ => return,
        }
        let req: Request = match serde_json::from_slice(&line) {
            Ok(r) => r,
            Err(e) => {
                let _ = send(&mut conn, &Response::error(format!("bad request: {e}"))).await;
                return;
            }
        };
        match req.cmd {
            Cmd::AddSocial => {
                // Before starting the job, so no line is missed.
                let logs = self.logs.subscribe();
                let resp = self.handle(req).await;
                let id = resp.job.as_ref().map(|j| j.job.id.clone());
                if send(&mut conn, &resp).await.is_ok()
                    && let Some(id) = id
                {
                    pump_logs(&mut conn, &id, logs).await;
                }
            }
            Cmd::Subscribe => self.stream_snapshots(&mut conn).await,
            _ => {
                let _ = send(&mut conn, &self.handle(req).await).await;
            }
        }
    }

    /// Carries out one request. The socket and the web page share this,
    /// so a command can't mean something different in each.
    pub async fn handle(self: &Arc<Self>, req: Request) -> Response {
        let failed = |e: anyhow::Error| Response { ask: e.is::<change::Ask>(), ..Response::error(e) };
        self.try_handle(req).await.unwrap_or_else(failed)
    }

    fn in_effect(&self, s: Settings) -> Response {
        let say = |dir: Result<PathBuf>| dir.map(|d| paths::to_string(&d)).unwrap_or_default();
        let (downloads, usual_downloads) = (say(self.downloads()), say(self.usual_downloads()));
        Response { settings: Some(s), downloads, usual_downloads, ..Response::ok() }
    }

    async fn try_handle(self: &Arc<Self>, mut req: Request) -> Result<Response> {
        let id = std::mem::take(&mut req.job_id);
        let done = |j: Job| Response { job: Some(view(j, None)), ..Response::ok() };
        Ok(match req.cmd {
            Cmd::Ping => Response { version: VERSION.into(), ..Response::ok() },
            Cmd::Shutdown => {
                let stop = self.stop.clone();
                tokio::spawn(async move {
                    // Once the reply is on its way.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    stop.cancel();
                });
                Response::ok()
            }
            Cmd::AddUrl => {
                if !jobreq::is_direct(&req.source) {
                    bail!("{:?} isn't a link; those start with https:// or http://", req.source);
                }
                if remote::is(&req.source) {
                    req.source = self.keys.take(&req.source)?;
                }
                self.add(JobType::Url, req)?
            }
            Cmd::AddSocial => {
                process::possible()?;
                let note = self.had_note(&req);
                Response { note, ..self.add(JobType::Social, req)? }
            }
            Cmd::AddWebDav => self.add(JobType::WebDav, req)?,
            Cmd::AddTorrent => {
                self.resolve_via(&mut req.options)?;
                req.source = self.local_torrent(req.source).await?;
                self.add(JobType::Torrent, req)?
            }
            Cmd::Pause => done(self.pause(&id).await?),
            Cmd::Resume => done(self.resume(&id)?),
            Cmd::PauseAll => {
                self.pause_all().await?;
                Response::ok()
            }
            Cmd::ResumeAll => {
                let note = self.resume_all()?;
                Response { note, ..Response::ok() }
            }
            Cmd::RetryRefused => {
                let jobs = self.retry_refused()?.into_iter().map(|j| self.view(j)).collect();
                Response { jobs, ..Response::ok() }
            }
            Cmd::Seen => done(self.seen(&id)?),
            Cmd::Retry => done(self.retry(&id).await?),
            Cmd::Cancel => done(self.cancel(&id).await?),
            Cmd::Remove => {
                let job = self.remove_if(&id, req.purge, req.sure, req.from_torbox).await?;
                self.forget_had(&job);
                done(job)
            }
            Cmd::DownloadHere => done(self.download_here(&id, &req.options.torrent_files).await?),
            Cmd::Rename => done(self.rename(&id, &req.source)?),
            Cmd::Move => done(self.put_before(&id, Some(req.source.as_str()).filter(|s| *s != "first"))?),
            Cmd::NewLink => done(self.new_link(&id, &req.source, req.sure).await?),
            Cmd::TrustServer if !req.source.is_empty() => {
                self.keys.forget(&req.source)?;
                Response::ok()
            }
            Cmd::TrustServer => {
                self.keys.forget(&self.job(&id)?.source)?;
                done(self.resume(&id)?)
            }
            Cmd::WhenDone => Response { when_done: Some(self.when_done(&req.source)?), ..Response::ok() },
            Cmd::SelectFiles => done(self.select_files(&id, &req.options.torrent_files).await?),
            Cmd::TorrentFiles => {
                let source = self.local_torrent(req.source).await?;
                let meta = self.torrents.list(&source, TORRENT_INFO_TIMEOUT).await?;
                let files = files::entries(meta.list(&Selection::default()));
                Response { name: meta.name.clone(), files, ..Response::ok() }
            }
            Cmd::StreamTorrent => {
                let (stream_url, files) = self.stream_torrent(&id, req.file_index.checked_sub(1)).await?;
                Response { stream_url, files, ..Response::ok() }
            }
            Cmd::JobFiles => {
                let (files, note, live) = self.job_files(&id)?;
                Response { files, note, live, ..Response::ok() }
            }
            Cmd::TorrentChoice => {
                let (name, files) = self.torrent_choice(&id).await?;
                Response { name, files, ..Response::ok() }
            }
            Cmd::List => Response { jobs: self.snapshot(), ..Response::ok() },
            Cmd::GetSettings => self.in_effect(self.settings()),
            Cmd::SetSettings => {
                let s = self.apply_settings(req.settings.context("settings is required")?).await?;
                self.in_effect(s)
            }
            Cmd::Follow => Response { follows: self.follow(req.follow.context("what about them?")?).await?, ..Response::ok() },
            Cmd::Backup => Response { backup: Some(self.backup(req.backup.context("what about it?")?).await?), ..Response::ok() },
            Cmd::Web => Response { web: Some(self.ask_inside(req.web.unwrap_or_default()).await?), ..Response::ok() },
            Cmd::Subscribe => bail!("subscribe needs a connection of its own"),
        })
    }

    fn add(self: &Arc<Self>, kind: JobType, req: Request) -> Result<Response> {
        if req.options.to_telegram == Some(true) && !self.telegram_on() {
            bail!("connect Telegram in the settings first");
        }
        let id = self.create_job(kind, req)?.id;
        self.start_queued();
        Ok(Response { job: Some(self.view(self.store.job(&id)?)), ..Response::ok() })
    }

    fn job(&self, id: &str) -> Result<Job> {
        self.store.job(id).with_context(|| format!("job {id} not found")).map_err(|e| {
            // Sqlite's own words for it add nothing.
            anyhow::anyhow!("{e}")
        })
    }

    pub fn snapshot(&self) -> Vec<JobView> {
        self.store.jobs().unwrap_or_default().into_iter().map(|j| self.view(j)).collect()
    }

    fn view(&self, job: Job) -> JobView {
        let rt = self.runtime(&job.id);
        let mut v = view(job, rt.as_deref());
        if let Some((due, why)) = self.why_waiting(&v.job) {
            (v.due, v.phase) = (due, why);
        }
        if v.job.status == JobStatus::Seeding
            && let Some(s) = self.seeding.lock().unwrap().get(&v.job.id)
        {
            (v.upload_bps, v.ratio) = *s.stats.lock().unwrap();
        }
        if v.job.status == JobStatus::Failed
            && let Some(at) = self.retrying.lock().unwrap().get(&v.job.id)
        {
            v.retry_in = at.saturating_duration_since(Instant::now()).as_secs() + 1;
        }
        if let Some(s) = self.again_in(&v.job) {
            v.retry_in = s;
        }
        v.sending = self.telegram.progress(&v.job.id);
        v
    }

    /// Sends the job list whenever it differs from what was last sent, so
    /// an idle dashboard costs one query a tick and nothing else.
    async fn stream_snapshots(&self, conn: &mut BufReader<Box<dyn Conn>>) {
        let mut tick = tokio::time::interval(SNAPSHOT_INTERVAL);
        let mut last = vec![];
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                // Clients say nothing more; this is them hanging up.
                _ = conn.read_u8() => return,
            }
            let snapshot = Response { kind: Kind::Snapshot, jobs: self.snapshot(), also: Some(self.also()), ..Response::ok() };
            let Ok(data) = encode(&snapshot) else { return };
            if data != last {
                if conn.get_mut().write_all(&data).await.is_err() {
                    return;
                }
                last = data;
            }
        }
    }

    fn log(&self, job: &str, line: &str) {
        let _ = self.logs.send(LogLine { job: job.into(), text: Some(line.into()) });
    }

    fn end_log(&self, job: &str) {
        let _ = self.logs.send(LogLine { job: job.into(), text: None });
    }
}

fn view(mut job: Job, rt: Option<&Runtime>) -> JobView {
    let (mut speed_bps, mut eta_seconds, mut phase) = (0.0, -1, String::new());
    if let Some(rt) = rt {
        let l = rt.live.lock().unwrap();
        (speed_bps, phase) = (l.speed_bps, l.phase.clone());
        job.bytes_done = l.done;
        if l.total > 0 {
            job.bytes_total = l.total;
        }
        if speed_bps > 0.0 && job.bytes_total > job.bytes_done {
            eta_seconds = ((job.bytes_total - job.bytes_done) as f64 / speed_bps) as i64;
        }
    }
    JobView { job, speed_bps, eta_seconds, upload_bps: 0.0, ratio: 0.0, phase, retry_in: 0, due: 0, sending: None }
}

fn encode(r: &Response) -> Result<Vec<u8>> {
    let mut data = serde_json::to_vec(r)?;
    data.push(b'\n');
    Ok(data)
}

async fn send(conn: &mut BufReader<Box<dyn Conn>>, r: &Response) -> Result<()> {
    conn.get_mut().write_all(&encode(r)?).await?;
    Ok(conn.get_mut().flush().await?)
}

async fn pump_logs(conn: &mut BufReader<Box<dyn Conn>>, id: &str, mut logs: broadcast::Receiver<LogLine>) {
    loop {
        let line = tokio::select! {
            l = logs.recv() => l,
            _ = conn.read_u8() => return,
        };
        let msg = match line {
            Ok(l) if l.job == id => l,
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(_) => return,
        };
        let done = msg.text.is_none();
        let r =
            Response { kind: Kind::Log, job_id_for_log: id.into(), line: msg.text.unwrap_or_default(), log_done: done, ..Response::ok() };
        if send(conn, &r).await.is_err() || done {
            return;
        }
    }
}

/// Runs the daemon in this process until it's told to stop.
pub async fn run_foreground() -> Result<()> {
    crate::httpx::init_tls();
    raise_file_limit();
    let d = Daemon::new()?;
    if paths::on_phone() {
        phone::runs(&d);
    }
    if d.settings().show_tray {
        client::show_tray(true);
    }
    d.serve().await
}

/// Torrents hold many files and connections open; the usual soft limit
/// of 1024 is there for programs that use select(2).
fn raise_file_limit() {
    #[cfg(unix)]
    // SAFETY: both calls only read or write the struct they're given.
    unsafe {
        let mut l = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) == 0 && l.rlim_cur < l.rlim_max {
            // Apple's refuse anything above this, whatever the maximum says.
            l.rlim_cur = if cfg!(target_vendor = "apple") { l.rlim_max.min(10240) } else { l.rlim_max };
            libc::setrlimit(libc::RLIMIT_NOFILE, &l);
        }
    }
}
