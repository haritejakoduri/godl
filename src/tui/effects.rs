//! What the dashboard does off screen: requests to the daemon, WebDAV
//! listings, starting a player. Each runs as its own task and answers
//! with one message.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result};
use futures_util::TryFutureExt;
use serde_json::Value;

use super::{
    anim,
    browse::Server,
    model::{Model, Msg},
    sound,
};
use crate::{
    browsers,
    connections::{Book, Connection},
    daemon::{
        self, client, inside,
        protocol::{Cmd, FileEntry, JobView, Request, Response},
    },
    fileserver,
    folders::{Folders, Listing, Private},
    follow, jobreq, mpv, paths, show, sponsor,
    store::{Job, JobOptions, JobType, Settings},
    urlname::{self, Look},
    webdav::{self, Client, Entry},
    webui::Preview,
};

pub enum Effect {
    /// Wait for the next animation frame.
    Tick,
    /// All of these at once.
    All(Vec<Self>),
    /// One command against several jobs.
    Jobs {
        cmd: Cmd,
        ids: Vec<String>,
    },
    /// Take these off the list. With `sure`, files go for good if need be.
    Remove {
        ids: Vec<String>,
        purge: bool,
        torbox: bool,
        sure: bool,
    },
    Rename {
        id: String,
        name: String,
    },
    NewLink {
        id: String,
        link: String,
        sure: bool,
    },
    /// Put one in the queue before this one, or at the end.
    Order {
        id: String,
        before: String,
    },
    /// Start downloads; `output` is still as typed.
    Add(Vec<Request>),
    Copy(String),
    ShowFolder(Box<Job>),
    /// A command, and what's to follow.
    Call(Box<Request>, Told),
    /// What's to follow from nothing else.
    Then(After),
    /// Something that may take a disk a moment, and what's to follow.
    Work(Box<dyn FnOnce() -> After + Send>),
    /// Something the page can ask too.
    Web(Web),
    Sound(sound::Do),
    Play(Box<JobView>),
    /// One of a download's files, its main one without a name.
    Film {
        view: Option<Box<JobView>>,
        job: String,
        file: String,
    },
    /// Stream a yt-dlp link without downloading it.
    PlayLink {
        link: String,
        format: String,
    },
    PlayRemote {
        conn: Connection,
        path: String,
    },
    /// Download from a WebDAV connection.
    Fetch {
        conn: String,
        paths: Vec<String>,
    },
    /// What a screen asked for, under its number.
    Ask(u64, Ask),
}

pub type After = Box<dyn FnOnce(&mut Model) -> Option<Effect> + Send>;

/// What's done once it has answered a command.
pub type Told = Box<dyn FnOnce(&mut Model, Result<Response>) -> Option<Effect> + Send>;

/// What's done once the daemon has answered.
pub type Then = Box<dyn FnOnce(&mut Model, Result<Value>) -> Option<Effect> + Send>;

pub struct Web {
    pub ask: inside::Ask,
    /// It's asked a moment later.
    pub after: Duration,
    pub then: Then,
}

impl Web {
    pub fn new(
        method: &str,
        path: impl Into<String>,
        body: Value,
        then: impl FnOnce(&mut Model, Result<Value>) -> Option<Effect> + Send + 'static,
    ) -> Self {
        let ask = inside::Ask { method: method.into(), path: path.into(), body, ..Default::default() };
        Self { ask, after: Duration::ZERO, then: Box::new(then) }
    }

    pub fn get(path: impl Into<String>, then: impl FnOnce(&mut Model, Result<Value>) -> Option<Effect> + Send + 'static) -> Effect {
        Effect::Web(Self::new("GET", path, Value::Null, then))
    }

    pub fn post(
        path: impl Into<String>,
        body: Value,
        then: impl FnOnce(&mut Model, Result<Value>) -> Option<Effect> + Send + 'static,
    ) -> Effect {
        Effect::Web(Self::new("POST", path, body, then))
    }

    pub fn file(mut self, path: &str) -> Self {
        self.ask.file = path.into();
        self
    }

    pub fn after(self, after: Duration) -> Self {
        Self { after, ..self }
    }
}

impl From<Web> for Effect {
    fn from(w: Web) -> Self {
        Self::Web(w)
    }
}

/// A question from a screen. Its [`Answer`] reaches that screen only if
/// it's still open.
pub enum Ask {
    Settings,
    Save(Box<Settings>),
    /// Whether a link is still the same after a moment, by its number: it
    /// isn't looked at while it's being typed.
    Settle(u64),
    /// What a link leads to.
    LookAtFile(String),
    /// The same on an FTP or SFTP server, where it can be a folder.
    LookAtServer(String),
    LookAtVideo {
        link: String,
        single: bool,
    },
    /// The files in a magnet link or .torrent file.
    TorrentFiles(String),
    /// A job's files, now that it's been opened.
    Open(String),
    JobFiles(String),
    /// The same, after a moment.
    RefreshJobFiles(String),
    TorrentChoice(String),
    SelectFiles {
        job: String,
        spec: String,
    },
    List {
        at: Server,
        /// What it's called.
        server: String,
        dir: String,
    },
    /// An empty folder is the one downloads go to.
    Serve(fileserver::Config),
    /// Where downloads go.
    Downloads,
    /// A folder of this computer, or with an empty path where to begin.
    Folder(String),
    DownloadsFolder,
    NewFolder {
        parent: String,
        name: String,
    },
}

pub enum Answer {
    Settings(Result<Settings>),
    Saved(Result<Settings>),
    Settled(u64),
    File { link: String, found: Result<Look> },
    Server { link: String, found: Result<Value> },
    Video { link: String, single: bool, found: Result<Preview> },
    TorrentFiles { source: String, files: Result<(String, Vec<FileEntry>)> },
    JobFiles(Result<Response>),
    TorrentChoice(Result<Vec<FileEntry>>),
    FilesSelected(Result<()>),
    Listed { server: String, dir: String, entries: Result<Vec<Entry>> },
    Serving(Result<fileserver::Share>),
    Downloads(Result<PathBuf>),
    Folder { asked: String, found: Result<Listing> },
}

const DETAILS_REFRESH: Duration = Duration::from_secs(1);
const SETTLED: Duration = Duration::from_millis(450);
/// What the command line uses too.
const CONCURRENCY: i64 = 4;

impl Effect {
    /// None of them, the only one, or all of them.
    pub fn all(mut all: Vec<Self>) -> Option<Self> {
        if all.len() > 1 { Some(Self::All(all)) } else { all.pop() }
    }

    pub fn follow(ask: follow::Ask, then: impl FnOnce(&mut Model, Result<Response>) -> Option<Effect> + Send + 'static) -> Self {
        Self::Call(Box::new(Request { follow: Some(ask), ..Request::new(Cmd::Follow) }), Box::new(then))
    }

    pub fn then(f: impl FnOnce(&mut Model) -> Option<Self> + Send + 'static) -> Self {
        Self::Then(Box::new(f))
    }

    pub fn work<T: Send + 'static>(
        f: impl FnOnce() -> T + Send + 'static,
        then: impl FnOnce(&mut Model, T) -> Option<Self> + Send + 'static,
    ) -> Self {
        Self::Work(Box::new(move || {
            let found = f();
            Box::new(move |m| then(m, found))
        }))
    }

    /// Those that can run side by side.
    pub fn each(self) -> Vec<Self> {
        match self {
            Self::All(all) => all.into_iter().flat_map(Self::each).collect(),
            one => vec![one],
        }
    }

    pub async fn run(self) -> Msg {
        match self {
            Self::Tick => {
                tokio::time::sleep(Duration::from_secs(1) / anim::FPS).await;
                Msg::Tick
            }
            // Their messages come from each of them: see `each`.
            Self::All(_) => Msg::Say(String::new(), false),
            Self::Remove { ids, purge, torbox, sure } => remove(ids, purge, torbox, sure).await,
            Self::Rename { id, name } => told(client::call(Request { source: name, ..Request::job(Cmd::Rename, &id) }).await, "Renamed"),
            Self::Order { id, before } => told(client::call(Request { source: before, ..Request::job(Cmd::Move, &id) }).await, ""),
            Self::NewLink { id, link, sure } => {
                match client::call(Request { source: link.clone(), sure, ..Request::job(Cmd::NewLink, &id) }).await {
                    Err(e) if e.is::<client::Asks>() => {
                        let why = e.to_string();
                        Msg::Web(Box::new(move |m, _| m.ask_new_link(id, link, why)), Ok(Value::Null))
                    }
                    r => told(r, "It goes on from the new link"),
                }
            }
            Self::Copy(text) => {
                copy(&text);
                Msg::Say(String::new(), false)
            }
            Self::ShowFolder(job) => {
                let shown = tokio::task::spawn_blocking(move || if show::possible() { show::job(&job) } else { Err(no_folder(&job)) });
                match shown.await.unwrap_or_else(|e| Err(e.into())) {
                    Ok(()) => Msg::Say(String::new(), false),
                    Err(e) => Msg::Say(format!("{e:#}"), true),
                }
            }
            Self::Call(req, then) => {
                let answer = client::ensure_running().and_then(|()| client::call(*req)).await;
                Msg::Called(then, Box::new(answer))
            }
            Self::Then(f) => Msg::Then(f),
            Self::Work(f) => match tokio::task::spawn_blocking(f).await {
                Ok(then) => Msg::Then(then),
                Err(e) => Msg::Say(e.to_string(), true),
            },
            Self::Web(w) => {
                tokio::time::sleep(w.after).await;
                let answer = client::ensure_running().and_then(|()| client::web(w.ask)).await;
                Msg::Web(w.then, answer)
            }
            Self::Sound(what) => sound::run(what).await,
            Self::Jobs { cmd, ids } => {
                // One at a time: these are quick, and the first failure
                // reported is then the first one on screen.
                let (total, mut failed) = (ids.len(), vec![]);
                for id in ids {
                    if let Err(e) = client::call(Request::job(cmd, &id)).await {
                        failed.push(e);
                    }
                }
                Msg::JobsDone { cmd, total, failed }
            }
            Self::Add(all) => {
                let n = all.len();
                let mut first = Ok(());
                for req in all {
                    first = first.and(add(req).await);
                }
                Msg::Added(n, first)
            }
            // From where it was left.
            Self::Film { view, job, file } => {
                let parts = view.as_ref().and_then(|v| local_file(&v.job).map(|f| sponsor::kept(&v.job, &f))).unwrap_or_default();
                let parts: Vec<_> = parts.into_iter().map(Into::into).collect();
                let done = sound::film(&job, &file, &parts).await;
                seen(&job).await;
                Msg::Played { target: done.as_ref().map_or_else(|_| String::new(), |p| sound::title(p)), done: done.map(drop) }
            }
            Self::Play(j) => {
                let (target, done) = match target(&j).await {
                    Ok((target, auth)) => (target.clone(), start(&target, auth, &j).await),
                    Err(e) => (String::new(), Err(e)),
                };
                if done.is_ok() {
                    seen(&j.job.id).await;
                }
                Msg::Played { target, done }
            }
            Self::PlayLink { link, format } => {
                let done = mpv::play_link(&link, &format, &|_| {}).await;
                Msg::Played { target: link, done }
            }
            Self::PlayRemote { conn, path } => match remote(&conn, &path) {
                Ok((target, auth)) => Msg::Played { done: mpv::play(&target, Some(&auth)), target },
                Err(e) => Msg::Played { target: path, done: Err(e) },
            },
            Self::Fetch { conn, paths: wanted } => {
                let (mut started, mut err, mut output) = (0, None, String::new());
                match client::downloads().await {
                    Ok(dir) => output = paths::to_string(&dir),
                    Err(e) => err = Some(e),
                }
                if err.is_none() {
                    for p in wanted {
                        let req =
                            Request { source: webdav::join_source(&conn, &p), output: output.clone(), ..Request::new(Cmd::AddWebDav) };
                        match client::call(req).await {
                            Ok(_) => started += 1,
                            Err(e) => err = err.or(Some(e)),
                        }
                    }
                }
                Msg::Fetching { started, output, err }
            }
            Self::Ask(id, ask) => Msg::Answer(id, ask.run().await),
        }
    }
}

impl Ask {
    async fn run(self) -> Answer {
        let settings = |r: Response| async { r.settings.context("the daemon returned no settings") };
        let job_files = async |id: &str| client::call(Request::job(Cmd::JobFiles, id)).await;
        match self {
            Self::Settings => {
                let ask = client::ensure_running().and_then(|()| client::call(Request::new(Cmd::GetSettings)));
                Answer::Settings(ask.and_then(settings).await)
            }
            Self::Save(s) => {
                let req = Request { settings: Some(*s), ..Request::new(Cmd::SetSettings) };
                Answer::Saved(client::call(req).and_then(settings).await)
            }
            Self::TorrentFiles(source) => {
                let req = Request { source: source.clone(), ..Request::new(Cmd::TorrentFiles) };
                let ask = client::ensure_running().and_then(|()| client::call(req));
                Answer::TorrentFiles { source, files: ask.await.map(|r| (r.name, r.files)) }
            }
            Self::Settle(n) => {
                tokio::time::sleep(SETTLED).await;
                Answer::Settled(n)
            }
            Self::LookAtFile(link) => Answer::File { found: urlname::look(&link, None).await, link },
            Self::LookAtServer(link) => {
                let body = serde_json::json!({ "type": "url", "links": [link] });
                let ask = inside::Ask { method: "POST".into(), path: "/api/preview".into(), body, ..Default::default() };
                let found = client::ensure_running().and_then(|()| client::web(ask)).await;
                Answer::Server { link, found }
            }
            Self::LookAtVideo { link, single } => {
                let options = JobOptions { single, ..Default::default() };
                Answer::Video {
                    found: daemon::look_at_video(&link, &browsers::signed_in(&options, &browsers::chosen()), false).await,
                    link,
                    single,
                }
            }
            Self::Open(id) => {
                seen(&id).await;
                Answer::JobFiles(job_files(&id).await)
            }
            Self::JobFiles(id) => Answer::JobFiles(job_files(&id).await),
            Self::RefreshJobFiles(id) => {
                tokio::time::sleep(DETAILS_REFRESH).await;
                Answer::JobFiles(job_files(&id).await)
            }
            Self::TorrentChoice(id) => Answer::TorrentChoice(client::call(Request::job(Cmd::TorrentChoice, &id)).await.map(|r| r.files)),
            Self::SelectFiles { job, spec } => {
                let mut req = Request::job(Cmd::SelectFiles, &job);
                req.options.torrent_files = spec;
                Answer::FilesSelected(client::call(req).await.map(drop))
            }
            Self::List { at, server, dir } => {
                let entries = at.list(&dir).await;
                Answer::Listed { server, dir, entries }
            }
            Self::Serve(mut cfg) => {
                if cfg.root.as_os_str().is_empty() {
                    match client::downloads().await {
                        Ok(dir) => cfg.root = dir,
                        Err(e) => return Answer::Serving(Err(e)),
                    }
                }
                Answer::Serving(fileserver::start(cfg).await)
            }
            Self::Downloads => Answer::Downloads(client::downloads().await),
            Self::Folder(asked) => look(asked.clone(), move |f| f.list(&asked)).await,
            Self::DownloadsFolder => {
                // One that can't be asked for leaves the places to begin at.
                let dir = client::downloads().await.map(|d| paths::to_string(&d)).unwrap_or_default();
                look(String::new(), move |f| f.list(&dir)).await
            }
            Self::NewFolder { parent, name } => look(parent.clone(), move |f| f.make(&parent, &name)).await,
        }
    }
}

/// Looks at this computer's folders, on a thread that may wait for a disk.
async fn look(asked: String, f: impl FnOnce(&Folders) -> Result<Listing> + Send + 'static) -> Answer {
    let look = move || f(&Folders::new(Private::own()?)?);
    Answer::Folder { asked, found: tokio::task::spawn_blocking(look).await.unwrap_or_else(|e| Err(e.into())) }
}

/// Takes the dot off it. A daemon from before there was one says no.
async fn seen(id: &str) {
    let _ = client::call(Request::job(Cmd::Seen, id)).await;
}

fn told(r: Result<Response>, done: &str) -> Msg {
    r.map_or_else(|e| Msg::Say(format!("{e:#}"), true), |_| Msg::Say(done.into(), false))
}

/// By way of the terminal, which has the clipboard of whoever looks at it,
/// over ssh too.
fn copy(text: &str) {
    use base64::Engine;
    use std::io::Write;
    let text = base64::engine::general_purpose::STANDARD.encode(text);
    let mut out = std::io::stdout().lock();
    let _ = write!(out, "\x1b]52;c;{text}\x07").and_then(|()| out.flush());
}

/// Without a desktop, where it is has to do.
fn no_folder(job: &Job) -> anyhow::Error {
    anyhow::anyhow!("It’s in {}", super::words::saved_to(job))
}

async fn add(mut req: Request) -> Result<()> {
    client::ensure_running().await?;
    if req.output.is_empty() {
        req.output = jobreq::into_folder(&client::downloads().await?);
    }
    client::call(prepare(req).await?).await.map(drop)
}

/// What can't go to the bin is asked about once more.
async fn remove(ids: Vec<String>, purge: bool, from_torbox: bool, sure: bool) -> Msg {
    let (total, mut failed, mut ask, mut why) = (ids.len(), vec![], vec![], String::new());
    for id in ids {
        match client::call(Request { purge, from_torbox, sure, ..Request::job(Cmd::Remove, &id) }).await {
            Err(e) if e.is::<client::Asks>() => {
                why = e.to_string();
                ask.push(id);
            }
            Err(e) => failed.push(e),
            Ok(_) => {}
        }
    }
    if ask.is_empty() { Msg::JobsDone { cmd: Cmd::Remove, total, failed } } else { Msg::NoBin { ids: ask, torbox: from_torbox, why } }
}

/// Fills in what the command line would: what the download is called, and a
/// .torrent file's full path.
pub async fn prepare(mut req: Request) -> Result<Request> {
    let mut name = String::new();
    match req.cmd {
        Cmd::AddUrl => {
            req.concurrency = CONCURRENCY;
            if !jobreq::names_file(&req.output) {
                name = urlname::from_url(&req.source, None).await;
            }
        }
        Cmd::AddTorrent => req.source = jobreq::torrent_source(&req.source)?,
        _ => {}
    }
    req.output = jobreq::output_path(&req.output, &name)?;
    Ok(req)
}

/// The file a finished job left on disk. Preferred to streaming it
/// again: a signed link may well have expired since.
pub fn local_file(j: &Job) -> Option<String> {
    if !j.status.finished() {
        return None;
    }
    let first = j.resolved_paths.first();
    match j.kind {
        JobType::Url => Some(j.output.clone()).filter(|o| !o.is_empty()),
        JobType::Torrent => first.map(|p| paths::to_string(&Path::new(&j.output).join(p))),
        JobType::Social | JobType::WebDav => first.cloned(),
    }
}

/// What to give the player for a job. One still downloading streams from
/// its source, a preview while it finishes.
pub async fn target(j: &JobView) -> Result<(String, Option<mpv::Auth>)> {
    let job = &j.job;
    if let Some(file) = local_file(job) {
        return Ok((file, None));
    }
    match job.kind {
        JobType::Url | JobType::Social => Ok((job.source.clone(), None)),
        JobType::WebDav => {
            let (conn, path) = webdav::split_source(&job.source).with_context(|| format!("invalid webdav job source {:?}", job.source))?;
            let (url, auth) = remote(&Book::open()?.get(conn)?, &path)?;
            Ok((url, Some(auth)))
        }
        // The daemon serves the file on loopback, fetching the pieces
        // just ahead of the player first.
        JobType::Torrent => Ok((client::call(Request::job(Cmd::StreamTorrent, &job.id)).await?.stream_url, None)),
    }
}

async fn start(target: &str, auth: Option<mpv::Auth>, j: &JobView) -> Result<()> {
    if j.job.kind == JobType::Social && !j.job.status.finished() {
        return mpv::play_link(target, &j.job.format, &|_| {}).await;
    }
    let parts: Vec<_> = sponsor::kept(&j.job, target).into_iter().map(Into::into).collect();
    mpv::play_past(target, auth.as_ref(), &parts)
}

/// A remote file's URL, with the credentials beside it, not in it.
pub fn remote(conn: &Connection, path: &str) -> Result<(String, mpv::Auth)> {
    let url = Client::connect(conn)?.url_for(path);
    Ok((url.into(), mpv::Auth { username: conn.username.clone(), password: conn.password.clone() }))
}
