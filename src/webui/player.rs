//! The page's player: what a file or link contains, the stream itself,
//! its subtitles, and links for playing it somewhere else.

mod film;
mod showing;

use std::{
    collections::HashMap,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, LazyLock, Mutex, Weak},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    body::Body,
    extract::{Path, Query, State},
    http::{Extensions, HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use futures_util::future::BoxFuture;
use http_body_util::BodyExt;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, ChildStdout},
    sync::{OnceCell, OwnedSemaphorePermit, Semaphore},
    time::timeout,
};

pub use self::showing::Showing;
#[cfg(all(test, unix))]
pub use self::showing::try_out;
use super::{
    Failure, Input as Json, OrStatus, Reply, json, link,
    live::{self, Channel, Lives},
    media::{self, Info, Input, Place, Source},
    relay::Relay,
};
use crate::{
    ffmpeg,
    ghrelease::exe_name,
    httpserve::{self, Hangup, random_token, text},
    httpx::{self, Transfer},
    jsruntime, paths, process, proxy, refusal,
    sponsor::{self, Part, Segment},
    store::nullable,
    ytdlp,
};

/// One viewer changing language overlaps two streams for a moment. This
/// leaves room for that and a second viewer, without letting a stuck tab
/// pile them up.
const MAX_STREAMS: usize = 3;
const STREAM_WAIT: Duration = Duration::from_secs(3);
const MAX_SESSIONS: usize = 64;
/// How long an "open in another app" link works.
const LINK_TTL: Duration = Duration::from_secs(12 * 3600);
/// A magnet without peers or a dead server shouldn't hang the page.
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);
const SEEK_TIMEOUT: Duration = Duration::from_secs(20);
/// For finding out how long a sound file is. A guess will do after that.
const MEASURE_TIMEOUT: Duration = Duration::from_secs(5);
/// What a site is asked for at a time that doesn't say.
const RELAY_CHUNK: u64 = 10 << 20;
/// Finding out what a link leads to takes longer.
const MARKS_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_SUBS: u64 = 16 << 20;

/// What to play. The page can't name a path, only things godl knows, so
/// the player can't be talked into reading some other file.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct OpenRequest {
    /// "job", "webdav", "link" or "channel".
    pub kind: String,
    #[serde(deserialize_with = "nullable")]
    pub job: String,
    /// One of a job's files, by its name; empty is the main one.
    #[serde(deserialize_with = "nullable")]
    pub file: String,
    #[serde(deserialize_with = "nullable")]
    pub conn: String,
    #[serde(deserialize_with = "nullable")]
    pub path: String,
    #[serde(deserialize_with = "nullable")]
    link: String,
    /// 720 for up to 720p; 0 is any.
    #[serde(deserialize_with = "nullable")]
    quality: u32,
    /// A browser on this machine whose sign-in yt-dlp may use.
    #[serde(deserialize_with = "nullable")]
    cookies: String,
    /// A TV channel in the user's list.
    #[serde(deserialize_with = "nullable")]
    pub channel: i64,
    /// Whether the browser reads HLS by itself, as Apple's do, which don't
    /// play a stream without an end any other way.
    #[serde(deserialize_with = "nullable")]
    pub hls: bool,
}

impl OpenRequest {
    pub fn of_job(job: String, file: String) -> Self {
        Self { kind: "job".into(), job, file, ..Default::default() }
    }
}

/// Finds what any request but a "link" means.
type Resolve = Box<dyn Fn(OpenRequest) -> BoxFuture<'static, Result<Source>> + Send + Sync>;
/// Keeps where a job's file was left, of how many seconds.
type Leave = Box<dyn Fn(&Place, f64, f64) + Send + Sync>;

/// What's known of sponsor parts beyond what a file itself says.
pub trait Marks: Send + Sync {
    /// Whether they're skipped at all.
    fn on(&self) -> bool;
    fn kept(&self, p: &Place) -> Vec<Part>;
    fn of_link(&self, link: &str) -> BoxFuture<'static, Vec<Segment>>;
}

pub struct Player {
    resolve: Resolve,
    leave: Leave,
    /// The browser whose sign-in a link gets that says none, or "".
    sign_in: Box<dyn Fn() -> String + Send + Sync>,
    marks: Option<Box<dyn Marks>>,
    /// Holds ffmpeg and ffprobe; unset, they're found or fetched.
    tools: Option<PathBuf>,
    /// The Android app: its yt-dlp is only for downloads, and what its
    /// ffprobe can't read, its web view may still play.
    app: bool,
    /// The iPhone app: there's no ffmpeg, and all that can be played is what
    /// its web view plays as it is.
    bare: bool,
    open: Mutex<Open>,
    slots: Arc<Semaphore>,
    /// Those among them that convert the picture.
    converting: Arc<Semaphore>,
    relay: Relay,
    lives: Lives,
    /// What was in each channel, and when. It rarely changes, and finding
    /// out takes a few seconds.
    channels: Mutex<HashMap<i64, (Instant, Info, bool)>>,
}

#[derive(Default)]
struct Open {
    sessions: HashMap<String, (Instant, Arc<Session>)>,
    /// Links for other apps: when each was made, and its session.
    links: HashMap<String, (Instant, String)>,
}

struct Session {
    src: Source,
    info: Info,
    /// `src` with its URLs read through the relay.
    relayed: OnceCell<Source>,
    /// For handing on a source that lives elsewhere.
    client: Transfer,
    /// What the page is being sent of it.
    sent: Sent,
    /// It as Apple's browsers read it.
    films: film::Films,
    /// Leave to convert its picture, while any stream of it does.
    converting: Mutex<Weak<OwnedSemaphorePermit>>,
}

/// The answers a player still gets. Android's web view keeps those it's done
/// with, without taking any more of them, and so ffmpeg would stay.
#[derive(Default)]
struct Sent(Mutex<Vec<Going>>);

struct Going {
    alive: Weak<()>,
    connection: Hangup,
    /// Which of the page's loads asked for it.
    load: String,
}

impl Sent {
    /// Ends them, but for those of this load: a browser may ask for the same
    /// thing again, and cutting off the first would only have it ask once more.
    fn end(&self, but: Option<&str>) {
        self.0.lock().unwrap().retain(|g| {
            let stays = but == Some(g.load.as_str());
            // By now the connection may be used for something else.
            if !stays && g.alive.strong_count() > 0 {
                g.connection.0.cancel();
            }
            stays
        });
    }

    fn add(&self, r: Response, connection: Option<Hangup>, load: &str) -> Response {
        let Some(connection) = connection else { return r };
        let going = Arc::new(());
        let mut all = self.0.lock().unwrap();
        all.retain(|g| g.alive.strong_count() > 0);
        all.push(Going { alive: Arc::downgrade(&going), connection, load: load.into() });
        r.map(|body| {
            Body::new(body.map_frame(move |f| {
                let _ = &going;
                f
            }))
        })
    }
}

impl Open {
    fn session(&mut self, id: &str) -> Option<Arc<Session>> {
        let (used, s) = self.sessions.get_mut(id)?;
        *used = Instant::now();
        Some(s.clone())
    }

    fn add(&mut self, s: Session) -> String {
        self.links.retain(|_, (made, _)| made.elapsed() < LINK_TTL);
        while self.sessions.len() >= MAX_SESSIONS {
            let oldest = self.sessions.iter().min_by_key(|(_, (used, _))| *used).map(|(id, _)| id.clone());
            self.sessions.remove(&oldest.unwrap_or_default());
        }
        let id = random_token();
        self.sessions.insert(id.clone(), (Instant::now(), Arc::new(s)));
        id
    }
}

type Params = Query<HashMap<String, String>>;
type This = State<Arc<Player>>;

impl Player {
    pub fn new<F>(
        resolve: impl Fn(OpenRequest) -> F + Send + Sync + 'static,
        leave: impl Fn(&Place, f64, f64) + Send + Sync + 'static,
    ) -> Self
    where
        F: Future<Output = Result<Source>> + Send + 'static,
    {
        Self {
            resolve: Box::new(move |r| Box::pin(resolve(r))),
            leave: Box::new(leave),
            sign_in: Box::new(String::new),
            marks: None,
            tools: None,
            app: paths::on_phone(),
            bare: paths::on_iphone(),
            open: Default::default(),
            slots: Arc::new(Semaphore::new(MAX_STREAMS)),
            // Each takes most of a small computer.
            converting: Arc::new(Semaphore::new(if std::thread::available_parallelism().is_ok_and(|n| n.get() >= 8) { 2 } else { 1 })),
            relay: Default::default(),
            lives: Default::default(),
            channels: Default::default(),
        }
    }

    /// Whose sign-in to use, by the settings.
    pub fn sign_in(&mut self, with: impl Fn() -> String + Send + Sync + 'static) {
        self.sign_in = Box::new(with);
    }

    /// Has the page skip sponsor parts.
    pub fn marks(&mut self, by: impl Marks + 'static) {
        self.marks = Some(Box::new(by));
    }

    fn skips(&self) -> Option<&dyn Marks> {
        self.marks.as_deref().filter(|m| m.on())
    }

    /// Where a link's are, if that's known soon.
    async fn marked(&self, link: &str) -> Vec<Segment> {
        let Some(m) = self.skips() else { return vec![] };
        timeout(MARKS_TIMEOUT, m.of_link(link)).await.unwrap_or_default()
    }

    /// The player's API, and the links under [`super::LINK_PREFIX`],
    /// which work without logging in.
    pub fn routes(self: Arc<Self>) -> Router {
        Router::new()
            .route("/api/play/open", post(open))
            .route("/api/play/{id}", delete(close))
            .route("/api/play/{id}/stream", get(stream))
            .route("/api/play/{id}/file", get(file))
            .route("/api/play/{id}/film", get(film::make))
            .route("/api/play/{id}/seek", get(seek))
            .route("/api/play/{id}/subs", get(subs))
            .route("/api/play/{id}/at", post(left_at))
            .route("/api/play/{id}/link", post(make_link))
            .route("/api/play/{id}/hls/{name}", get(hls))
            .route("/s/{token}/{name}", get(shared))
            .with_state(self)
    }

    async fn tool(&self, name: &str) -> Reply<PathBuf> {
        process::possible().or_status(StatusCode::NOT_IMPLEMENTED)?;
        match &self.tools {
            Some(d) => Ok(d.join(exe_name(name))),
            None => ffmpeg::program(name).await.context("getting ffmpeg").or_status(StatusCode::BAD_GATEWAY),
        }
    }

    /// Finds out what a channel sends, and has ffmpeg read it through godl.
    async fn tune(&self, mut src: Source, hls: bool) -> Result<(Source, Info)> {
        let Some(c) = src.channel.clone() else { bail!("that's not a channel") };
        if let Some(relay) = &c.relay {
            src.input = Input::Url(self.lives.url(relay).await?);
            if hls && relay.is_hls().await? {
                return Ok((src.clone(), Info { name: src.name, video: Some(Default::default()), ..Default::default() }.of_channel()));
            }
        }
        if self.bare {
            bail!("the iPhone app plays only channels sent as HLS, and this one isn’t");
        }
        let known = self.channels.lock().unwrap().get(&c.id).filter(|(at, ..)| at.elapsed() < LINK_TTL).cloned();
        let (info, slow) = match known {
            Some((_, i, slow)) => (i, slow),
            None => {
                let exe = self.tool("ffprobe").await.map_err(|Failure(_, e)| e)?;
                let vague = |i: &Info| i.video.as_ref().map_or(i.audio.is_empty(), |v| v.width == 0);
                let mut found = media::probe(&exe, &src).await.map_err(|e| off_air(&src, e))?;
                let slow = vague(&found);
                if slow {
                    src.channel = Some(Channel { slow, ..c.clone() });
                    found = media::probe(&exe, &src).await.map_err(|e| off_air(&src, e))?;
                }
                if vague(&found) {
                    bail!("{} doesn’t send anything right now", src.name);
                }
                let found = found.of_channel();
                self.channels.lock().unwrap().insert(c.id, (Instant::now(), found.clone(), slow));
                (found, slow)
            }
        };
        src.channel = Some(Channel { slow, ..c });
        Ok((src, info))
    }

    /// Like [`Self::pipe`], for a channel: with an end to the waiting, and
    /// the reason that the channel itself gave.
    async fn pipe_channel(&self, src: &Source, kind: &'static str, args: Vec<String>) -> Reply {
        let sent = timeout(PROBE_TIMEOUT, self.pipe(kind, args)).await;
        let sent = sent.context("the channel doesn’t send anything").or_status(StatusCode::BAD_GATEWAY).and_then(|r| r);
        sent.map_err(|Failure(status, e)| {
            if let Some(c) = &src.channel {
                // It may not be what it was.
                self.channels.lock().unwrap().remove(&c.id);
            }
            Failure(status, off_air(src, e))
        })
    }

    fn session(&self, id: &str) -> Reply<Arc<Session>> {
        let s = self.open.lock().unwrap().session(id);
        s.context("this player session has expired — reopen the video").or_status(StatusCode::NOT_FOUND)
    }

    /// The source as ffmpeg should read it.
    async fn input<'a>(&self, s: &'a Session) -> Reply<&'a Source> {
        // Through a proxy that ffmpeg can't use, godl fetches it too. A list
        // of pieces would still lead around that.
        let plain = |url: &str| !url.split('?').next().is_some_and(|u| u.ends_with(".m3u8") || u.ends_with(".mpd"));
        let beyond = matches!(&s.src.input, Input::Url(u) if s.src.channel.is_none() && plain(u) && proxy::beyond_ffmpeg(u));
        let Some(link) = s.src.link.as_ref().filter(|l| l.chunk > 0 || beyond) else { return Ok(&s.src) };
        let relayed = async || {
            let chunk = if link.chunk > 0 { link.chunk } else { RELAY_CHUNK };
            let relay = |url: String| async move { self.relay.url(&url, &link.user_agent, chunk, LINK_TTL).await };
            let mut src = s.src.clone();
            if let Input::Url(u) = &mut src.input {
                *u = relay(u.clone()).await?;
            }
            if let Some(l) = &mut src.link {
                for a in &mut l.audio {
                    a.url = relay(a.url.clone()).await?;
                }
                l.user_agent.clear(); // the relay's to send
            }
            anyhow::Ok(src)
        };
        s.relayed.get_or_try_init(relayed).await.or_status(StatusCode::BAD_GATEWAY)
    }

    /// Answers with what ffmpeg writes. A client that stops reading stops
    /// ffmpeg, and one that leaves ends it.
    async fn pipe(&self, kind: &'static str, args: Vec<String>) -> Reply {
        self.pipe_in(kind, args, None).await
    }

    /// Whether the picture can be converted here: the ffmpeg in the Android
    /// app can't, and a phone would be too slow.
    fn converts(&self) -> bool {
        !self.app && !self.bare
    }

    /// Leave to convert a picture, if few enough are being. A browser may
    /// ask for the same one twice.
    async fn may_convert(&self, s: &Session) -> Reply<Arc<OwnedSemaphorePermit>> {
        if !self.converts() {
            return Err(anyhow!("godl can’t convert video on a phone")).or_status(StatusCode::NOT_IMPLEMENTED);
        }
        if let Some(slot) = s.converting.lock().unwrap().upgrade() {
            return Ok(slot);
        }
        match timeout(STREAM_WAIT, self.converting.clone().acquire_owned()).await {
            Ok(Ok(slot)) => {
                let slot = Arc::new(slot);
                *s.converting.lock().unwrap() = Arc::downgrade(&slot);
                Ok(slot)
            }
            _ => {
                let e = anyhow!("godl is already converting another film — close that one and try again");
                Err(Failure(StatusCode::SERVICE_UNAVAILABLE, e))
            }
        }
    }

    /// Starts ffmpeg, with what it writes and the slot it takes.
    async fn spawn(&self, args: Vec<String>, dir: Option<&std::path::Path>) -> Reply<(Child, ChildStdout, OwnedSemaphorePermit)> {
        proxy::mind_ffmpeg(&args).or_status(StatusCode::BAD_GATEWAY)?;
        let exe = self.tool("ffmpeg").await?;
        // A stream just left, for another language say, takes a moment to
        // notice.
        let Ok(Ok(slot)) = timeout(STREAM_WAIT, self.slots.clone().acquire_owned()).await else {
            let e = anyhow!("too many videos are playing at once — close one and try again");
            return Err(Failure(StatusCode::SERVICE_UNAVAILABLE, e));
        };
        let mut command = media::command(&exe, args);
        if let Some(d) = dir {
            command.current_dir(d);
        }
        let child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        let mut child = child.context("starting ffmpeg").or_status(StatusCode::BAD_GATEWAY)?;
        let out = child.stdout.take().expect("piped");
        Ok((child, out, slot))
    }

    /// Runs ffmpeg in a folder that has something for it.
    async fn pipe_in(&self, kind: &'static str, args: Vec<String>, dir: Option<&std::path::Path>) -> Reply {
        let (mut child, mut out, slot) = self.spawn(args, dir).await?;
        let errors = tokio::spawn(tail(child.stderr.take().expect("piped")));

        // Until there's something to send, a source ffmpeg can't open is
        // still an error the page can show.
        let mut buf = bytes::BytesMut::with_capacity(64 << 10);
        if out.read_buf(&mut buf).await.unwrap_or(0) == 0 {
            let why = media::last_line(&errors.await.unwrap_or_default());
            return Err(Failure(StatusCode::BAD_GATEWAY, anyhow!("ffmpeg couldn't read this: {why}")));
        }
        let body = async_stream::stream! {
            let _held = (child, slot);
            loop {
                yield std::io::Result::Ok(buf.split().freeze());
                buf.reserve(64 << 10);
                match out.read_buf(&mut buf).await {
                    Ok(0) => return,
                    Ok(_) => {}
                    Err(e) => {
                        yield Err(e);
                        return;
                    }
                }
            }
        };
        let headers = [(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-store")];
        Ok((headers, Body::from_stream(body)).into_response())
    }
}

/// Why a channel can't be played, without its address, which may have a
/// login in it.
fn off_air(src: &Source, e: anyhow::Error) -> anyhow::Error {
    match src.channel.as_ref().and_then(|c| c.relay.as_ref()?.why()) {
        Some(why) => anyhow!("{}: {why}", src.name),
        None => anyhow!("{}", format!("{e:#}").replace(&src.address(), &src.name)),
    }
}

/// Reads to the end, keeping the last few KB.
async fn tail(mut from: impl AsyncRead + Unpin) -> Vec<u8> {
    let mut buf = vec![];
    while from.read_buf(&mut buf).await.unwrap_or(0) > 0 {
        buf.drain(..buf.len().saturating_sub(4096));
    }
    buf
}

/// What yt-dlp's --cookies-from-browser takes: a browser, perhaps with a
/// keyring, profile and container ("chrome:Profile 1", "firefox::Work").
static BROWSER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z]+(\+[A-Za-z]+)?(:[\w .\-]*){0,2}$").expect("valid"));

async fn open(State(p): This, Json(req): Json<OpenRequest>) -> Reply {
    // Before the clock starts: the first time, this downloads ffmpeg, and
    // yt-dlp for a link, which is no fault of the source.
    // A channel that's played as it is needs none.
    let ffprobe = if p.bare || req.kind == "channel" { Default::default() } else { p.tool("ffprobe").await? };
    let hls = req.hls;
    let mut marked = vec![];
    let (src, mut info) = if req.kind == "link" {
        process::possible().or_status(StatusCode::NOT_IMPLEMENTED)?;
        if p.app {
            return Err(anyhow!("the app can't play from other sites")).or_status(StatusCode::NOT_IMPLEMENTED);
        }
        let url = req.link.trim();
        if !url::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https")) {
            return Err(anyhow!("that doesn't look like a web link")).or_status(StatusCode::BAD_REQUEST);
        }
        let cookies = req.cookies.trim();
        if !cookies.is_empty() && !BROWSER.is_match(cookies) {
            return Err(anyhow!("{cookies:?} isn't a browser name like firefox or chrome")).or_status(StatusCode::BAD_REQUEST);
        }
        let exe = ytdlp::ensure(&|_| {}).await.context("getting yt-dlp").or_status(StatusCode::BAD_GATEWAY)?;
        let mut extra = jsruntime::args(&|_| {}).await;
        let cookies = if cookies.is_empty() { (p.sign_in)() } else { cookies.into() };
        if !cookies.is_empty() {
            extra.extend(["--cookies-from-browser".into(), cookies]);
        }
        let found = timeout(PROBE_TIMEOUT, link::resolve(&exe, &ffprobe, url, req.quality, extra));
        let (found, parts) = tokio::join!(found, p.marked(url));
        marked = parts;
        found.map(|r| r.map_err(|e| refusal::words(&e.to_string(), url).map_or(e, |words| anyhow!("{words}"))))
    } else {
        let find = async {
            let src = (p.resolve)(req).await?;
            if src.channel.is_some() {
                return p.tune(src, hls).await;
            }
            let info = match p.bare {
                true => Info::unseen(&src.name),
                false => match media::probe(&ffprobe, &src).await {
                    Err(_) if p.app => Info::unseen(&src.name),
                    Err(e) => return Err(e),
                    Ok(info) => p.measure(&src, info).await,
                },
            };
            anyhow::Ok((src, info))
        };
        timeout(PROBE_TIMEOUT, find).await
    }
    .context("timed out finding out what's in it")
    .and_then(|r| r)
    .or_status(StatusCode::BAD_GATEWAY)?;
    info.skip = match p.skips() {
        None => vec![],
        Some(_) if !marked.is_empty() => sponsor::fitting(&marked, info.duration),
        Some(m) => match src.place.as_ref().map(|at| m.kept(at)) {
            Some(kept) if !kept.is_empty() => kept,
            _ => info.skip,
        },
    };

    let path = match &src.input {
        Input::File(f) if p.bare => paths::to_string(f),
        _ => String::new(),
    };
    let client = Transfer::new(src.insecure).or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    let (file, at) = src.place.as_ref().map_or_else(Default::default, |p| (p.file.clone(), p.at));
    let session = Session {
        src,
        info: info.clone(),
        relayed: OnceCell::new(),
        client,
        sent: Default::default(),
        films: Default::default(),
        converting: Default::default(),
    };
    // Told only where it's what was asked for and it can be had.
    let hls = match session.src.channel.as_ref().and_then(|c| c.relay.as_ref()) {
        Some(relay) => hls && relay.is_hls().await.unwrap_or(false),
        None => false,
    };
    let id = p.open.lock().unwrap().add(session);
    let hls = if hls { format!("/api/play/{id}/hls/{}", live::MAIN) } else { String::new() };

    #[derive(Serialize)]
    struct Opened {
        id: String,
        #[serde(flatten)]
        info: Info,
        /// Which of the job's files it is, and where it was left.
        file: String,
        at: f64,
        /// Whether godl can convert the picture, if the browser can't show it.
        converts: bool,
        /// A channel's playlist, for a browser that reads those.
        #[serde(skip_serializing_if = "String::is_empty")]
        hls: String,
        /// Where it is, for the iPhone app to hand it to another.
        #[serde(skip_serializing_if = "String::is_empty")]
        path: String,
    }
    let converts = p.converts() && !info.live && info.video.is_some();
    Ok(json(Opened { id, info, file, at, converts, hls, path }))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Left {
    #[serde(deserialize_with = "nullable")]
    t: f64,
    #[serde(deserialize_with = "nullable")]
    length: f64,
}

/// Where the viewer is, or has stopped.
async fn left_at(State(p): This, Path(id): Path<String>, Json(at): Json<Left>) -> Reply {
    let s = p.session(&id)?;
    if let Some(place) = &s.src.place {
        // As it's told, or else as ffprobe found it.
        (p.leave)(place, at.t, if at.length > 0.0 { at.length } else { s.info.duration });
    }
    Ok(json(serde_json::json!({ "ok": true })))
}

fn number<T: std::str::FromStr + Default>(q: &HashMap<String, String>, name: &str) -> T {
    q.get(name).and_then(|v| v.parse().ok()).unwrap_or_default()
}

fn seconds(q: &HashMap<String, String>) -> f64 {
    Some(number(q, "t")).filter(|t: &f64| t.is_finite()).unwrap_or(0.0).max(0.0)
}

async fn stream(State(p): This, Path(id): Path<String>, Query(q): Params, on: Extensions) -> Reply {
    let s = p.session(&id)?;
    // A player shows one at a time.
    let load = q.get("n").map_or("", String::as_str);
    s.sent.end(Some(load));
    let convert = q.contains_key("convert") && s.src.channel.is_none() && s.info.video.is_some();
    let converting = if convert { Some(p.may_convert(&s).await?) } else { None };
    let args = media::stream_args(p.input(&s).await?, &s.info, number(&q, "audio"), seconds(&q), convert);
    let r = match s.src.channel {
        Some(_) => p.pipe_channel(&s.src, "video/mp4", args).await,
        None => p.pipe("video/mp4", args).await,
    }?;
    let r = r.map(|body| {
        Body::new(body.map_frame(move |f| {
            let _ = &converting;
            f
        }))
    });
    Ok(s.sent.add(r, on.get().cloned(), load))
}

/// The page has closed it. What was opened stays known, for the TV say.
async fn close(State(p): This, Path(id): Path<String>) -> Reply {
    if let Ok(s) = p.session(&id) {
        s.sent.end(None);
        s.films.stop();
    }
    Ok(json(serde_json::json!({ "ok": true })))
}

/// A channel's own playlist and what it names.
async fn hls(State(p): This, Path((id, name)): Path<(String, String)>, method: Method, headers: HeaderMap) -> Reply {
    let s = p.session(&id)?;
    let relay = s.src.channel.as_ref().and_then(|c| c.relay.as_ref()).context("not a channel").or_status(StatusCode::NOT_FOUND)?;
    Ok(relay.serve(&name, false, &method, &headers).await)
}

/// The source as it is, for what the browser can play directly.
async fn file(State(p): This, Path(id): Path<String>, method: Method, headers: HeaderMap, on: Extensions) -> Reply {
    let s = p.session(&id)?;
    let r = s.original(method, headers).await?;
    Ok(s.sent.add(r, on.get().cloned(), ""))
}

/// Where a stream asked to start at `t` really starts, which the page
/// needs to show the right time and line subtitles up.
async fn seek(State(p): This, Path(id): Path<String>, Query(q): Params) -> Reply {
    let start = p.keyframe(&*p.session(&id)?, seconds(&q)).await;
    Ok(json(serde_json::json!({ "start": start })))
}

async fn subs(State(p): This, Path(id): Path<String>, Query(q): Params) -> Reply {
    let n = q.get("track").and_then(|n| n.parse::<usize>().ok()).unwrap_or(usize::MAX);
    p.subtitles(&*p.session(&id)?, n).await
}

impl Player {
    /// With how long it really is, if ffprobe can only guess.
    async fn measure(&self, src: &Source, info: Info) -> Info {
        if !media::unmeasured(src, &info) {
            return info;
        }
        let find = async { media::measured(&media::run(&self.tool("ffmpeg").await.ok()?, media::measure_args(src)).await.ok()?) };
        let found = timeout(MEASURE_TIMEOUT, find).await.ok().flatten();
        // Older versions of ffmpeg leave out the last bit, so a good guess is better.
        let close = |d: &f64| (d - info.duration).abs() < info.duration * 0.01;
        Info { duration: found.filter(|d| !close(d)).unwrap_or(info.duration), ..info }
    }

    async fn keyframe(&self, s: &Session, t: f64) -> f64 {
        let find = async {
            let args = media::keyframe_args(self.input(s).await.ok()?, t);
            let out = media::run(&self.tool("ffprobe").await.ok()?, args).await.ok()?;
            let first = String::from_utf8_lossy(&out).lines().next()?.trim().trim_end_matches(',').parse::<f64>().ok()?;
            (0.0..=t).contains(&first).then_some(first)
        };
        let found = if t > 0.0 && s.info.video.is_some() { timeout(SEEK_TIMEOUT, find).await.ok().flatten() } else { None };
        found.unwrap_or(t)
    }

    /// A track of text as WebVTT.
    async fn subtitles(&self, s: &Session, n: usize) -> Reply {
        const KIND: &str = "text/vtt; charset=utf-8";
        let track = s.info.subs.get(n).context("no such subtitle track").or_status(StatusCode::NOT_FOUND)?;
        if !track.text {
            return Err(anyhow!("picture-based subtitles can't be shown in the browser")).or_status(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        let Some(url) = s.src.link.as_ref().and_then(|l| l.subs.get(n)) else {
            return self.pipe(KIND, media::subs_args(&s.src, n)).await;
        };
        let fetch = async {
            let resp = s.client.send(|c| c.get(url)).await?;
            if !resp.status().is_success() {
                bail!("the site answered {}", httpx::status_text(resp.status()));
            }
            Ok(resp)
        };
        let resp = fetch.await.or_status(StatusCode::BAD_GATEWAY)?;
        let body = http_body_util::Limited::new(reqwest::Body::from(resp), MAX_SUBS as usize);
        Ok(([(header::CONTENT_TYPE, KIND)], Body::new(body)).into_response())
    }
}

async fn make_link(State(p): This, Path(id): Path<String>) -> Reply {
    let s = p.session(&id)?;
    let token = random_token();
    p.open.lock().unwrap().links.insert(token.clone(), (Instant::now(), id));
    let remote = s.src.link.is_some();
    if let Some(c) = &s.src.channel {
        let at = format!("{}{token}/", super::LINK_PREFIX);
        let name = utf8_percent_encode(&format!("{}.ts", s.src.name), NON_ALPHANUMERIC).to_string();
        let mut out = serde_json::json!({ "stream": at.clone() + &name, "remote": true, "live": true });
        if let Some(relay) = &c.relay
            && relay.is_hls().await.unwrap_or(false)
        {
            out["hls"] = (at + live::MAIN).into();
        }
        return Ok(json(out));
    }
    let name = s.src.name.rsplit('/').next().unwrap_or_default().to_string() + if remote { ".mkv" } else { "" };
    let stream = format!("{}{token}/{}", super::LINK_PREFIX, utf8_percent_encode(&name, NON_ALPHANUMERIC));
    let mut out = serde_json::json!({ "stream": stream, "remote": remote });
    if !remote {
        out["download"] = format!("{stream}?dl=1").into();
    }
    Ok(json(out))
}

/// Serves a link made for another app, such as VLC or a download. The
/// token is all it takes: such an app can't log in.
async fn shared(
    State(p): This,
    Path((token, name)): Path<(String, String)>,
    Query(q): Params,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let find = || {
        let mut open = p.open.lock().unwrap();
        let (made, id) = open.links.get(&token)?;
        if made.elapsed() >= LINK_TTL {
            return None;
        }
        let id = id.clone();
        open.session(&id)
    };
    let Some(s) = find() else {
        return text(StatusCode::NOT_FOUND, "godl: this link has expired — make a new one from the web interface");
    };
    let answer = async {
        if let Some(part) = film::Name::read(&name) {
            return p.film_part(&s, part).await;
        }
        if let Some(c) = &s.src.channel {
            let own = name == live::MAIN || name.starts_with("part-");
            let mut r = match &c.relay {
                Some(relay) if own => relay.serve(&name, false, &method, &headers).await,
                _ if method == Method::HEAD => [(header::CONTENT_TYPE, "video/mp2t")].into_response(),
                _ => p.pipe_channel(&s.src, "video/mp2t", media::channel_args(&s.src, 0.0)).await?,
            };
            // A TV's player is a page of somebody else's.
            r.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            return Ok(r);
        }
        if s.src.link.is_some() {
            return p.pipe("video/x-matroska", media::remux_args(p.input(&s).await?)).await;
        }
        let mut r = s.original(method, headers).await?;
        if q.get("dl").is_some_and(|d| d == "1") {
            let name = utf8_percent_encode(s.src.name.rsplit('/').next().unwrap_or_default(), NON_ALPHANUMERIC);
            let v = format!("attachment; filename*=UTF-8''{name}").parse().expect("ASCII");
            r.headers_mut().insert(header::CONTENT_DISPOSITION, v);
        }
        Ok(r)
    };
    answer.await.unwrap_or_else(|Failure(status, e)| text(status, &format!("{e:#}")))
}

impl Session {
    /// The file untouched: off the disk, or passed on from where it is,
    /// a range of it if asked.
    async fn original(&self, method: Method, headers: HeaderMap) -> Reply {
        let url = match &self.src.input {
            Input::File(p) => return Ok(httpserve::file(&method, &headers, p).await),
            Input::Url(u) => u,
        };
        let request = |c: &reqwest::Client| {
            let mut req = c.request(method.clone(), url);
            if !self.src.auth.is_empty() {
                req = req.header(header::AUTHORIZATION, &self.src.auth);
            }
            for h in [header::RANGE, header::IF_RANGE] {
                if let Some(v) = headers.get(&h) {
                    req = req.header(h, v);
                }
            }
            req
        };
        let resp = self.client.send(request).await.or_status(StatusCode::BAD_GATEWAY)?;
        let mut out = HeaderMap::new();
        for h in [
            header::CONTENT_TYPE,
            header::CONTENT_LENGTH,
            header::CONTENT_RANGE,
            header::ACCEPT_RANGES,
            header::LAST_MODIFIED,
            header::ETAG,
        ] {
            if let Some(v) = resp.headers().get(&h) {
                out.insert(h, v.clone());
            }
        }
        if out.get(header::CONTENT_TYPE).is_none_or(|t| t == "application/octet-stream") {
            let kind = httpserve::content_type(&self.src.name);
            out.insert(header::CONTENT_TYPE, HeaderValue::try_from(kind).expect("ASCII"));
        }
        Ok((resp.status(), out, Body::new(reqwest::Body::from(resp))).into_response())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use serde_json::{Value, json};
    use tokio::net::TcpListener;

    use super::*;
    use crate::testutil::{Reply as Rep, serve};

    /// A player whose tools are shell scripts, playing whatever file or
    /// URL a request's `path` names.
    struct Rig {
        base: String,
        dir: tempfile::TempDir,
        left: Arc<Mutex<Vec<String>>>,
        _server: httpserve::Server,
    }

    async fn rig(ffmpeg: &str) -> Rig {
        rig_with(ffmpeg, false).await
    }

    async fn rig_with(ffmpeg: &str, app: bool) -> Rig {
        rig_as(ffmpeg, app, false).await
    }

    async fn rig_as(ffmpeg: &str, app: bool, bare: bool) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let probe = r#"case "$*" in
            */broken*) echo '/broken: Invalid data' >&2; exit 1 ;;
            *read_intervals*) echo 4.5, ;;
            *) echo '{"format":{"duration":"9"},"streams":[{"codec_type":"video","codec_name":"h264"},{"codec_type":"subtitle","codec_name":"srt"},{"codec_type":"subtitle","codec_name":"dvd_subtitle"}]}' ;;
        esac"#;
        for (name, script) in [("ffmpeg", ffmpeg), ("ffprobe", probe)] {
            let p = dir.path().join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let left: Arc<Mutex<Vec<String>>> = Default::default();
        let l = left.clone();
        let mut p = Player::new(
            async |r: OpenRequest| match r.path.as_str() {
                "" => bail!("nothing there"),
                u if u.starts_with("http") => Ok(Source { auth: "Basic abc".into(), ..Source::url("a b.mp4".into(), u.into()) }),
                f if !r.job.is_empty() => {
                    let place = Place { job: r.job, file: "a b.mp4".into(), at: 61.5 };
                    Ok(Source { place: Some(place), ..Source::file("a b.mp4".into(), f.into()) })
                }
                f => Ok(Source::file("a b.mp4".into(), f.into())),
            },
            move |p, at, length| l.lock().unwrap().push(format!("{} {} {at} {length}", p.job, p.file)),
        );
        p.tools = Some(dir.path().into());
        (p.app, p.bare) = (app, bare);
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        Rig { base, dir, left, _server: httpserve::Server::start(l, None, Arc::new(p).routes()) }
    }

    impl Rig {
        async fn post(&self, path: &str, body: Value) -> (u16, Value) {
            let r = reqwest::Client::new().post(format!("{}{path}", self.base)).json(&body).send().await.unwrap();
            (r.status().as_u16(), r.json().await.unwrap())
        }

        async fn open(&self, path: &str) -> String {
            let (status, v) = self.post("/api/play/open", json!({ "kind": "job", "path": path })).await;
            assert_eq!(status, 200, "{v}");
            v["id"].as_str().unwrap().into()
        }

        async fn get(&self, path: &str) -> reqwest::Response {
            reqwest::get(format!("{}{path}", self.base)).await.unwrap()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn plays_what_ffmpeg_writes() {
        let r = rig(r#"echo "$*""#).await;
        let (_, info) = r.post("/api/play/open", json!({ "kind": "job", "path": "/x", "file": null })).await;
        assert_eq!((&info["duration"], &info["direct"], &info["video"]["codec"]), (&json!(9.0), &json!(true), &json!("h264")));
        let id = info["id"].as_str().unwrap();
        let got = r.get(&format!("/api/play/{id}/stream?t=2&audio=0")).await;
        assert_eq!(got.headers()["content-type"], "video/mp4");
        assert!(got.text().await.unwrap().contains("-ss 2.200 -i /x"));
        let start = async |t: &str| r.get(&format!("/api/play/{id}/seek?t={t}")).await.json::<Value>().await.unwrap()["start"].clone();
        assert_eq!((start("6").await, start("2").await, start("nan").await), (json!(4.5), json!(2.0), json!(0.0)));
        let subs = async |n: u8| r.get(&format!("/api/play/{id}/subs?track={n}")).await.status().as_u16();
        assert_eq!((subs(0).await, subs(1).await, subs(2).await), (200, 415, 404));
        assert_eq!(r.get("/api/play/nope/stream").await.status(), 404);
        assert_eq!(r.post("/api/play/open", json!({ "kind": "job" })).await, (502, json!({ "error": "nothing there" })));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_film_is_gone_on_with() {
        let r = rig("true").await;
        let (_, info) = r.post("/api/play/open", json!({ "kind": "job", "job": "j1", "path": "/x" })).await;
        assert_eq!((&info["at"], &info["file"]), (&json!(61.5), &json!("a b.mp4")));
        let at = format!("/api/play/{}/at", info["id"].as_str().unwrap());
        assert_eq!(r.post(&at, json!({ "t": 70, "length": 100.5 })).await.0, 200);
        r.post(&at, json!({ "t": 71.5, "length": null })).await;
        assert_eq!(*r.left.lock().unwrap(), ["j1 a b.mp4 70 100.5", "j1 a b.mp4 71.5 9"], "or as long as ffprobe says");
        // What isn't a job's is for the page itself to remember.
        let (_, info) = r.post("/api/play/open", json!({ "kind": "webdav", "path": "/x" })).await;
        assert_eq!((&info["at"], &info["file"]), (&json!(0.0), &json!("")));
        assert_eq!(r.post(&format!("/api/play/{}/at", info["id"].as_str().unwrap()), json!({ "t": 70 })).await.0, 200);
        assert_eq!(r.left.lock().unwrap().len(), 2);
        assert_eq!(r.post("/api/play/nope/at", json!({ "t": 70 })).await.0, 404);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_ffmpeg_cannot_open_is_an_error() {
        let r = rig("echo first >&2; echo 'Invalid data' >&2; exit 1").await;
        let id = r.open("/x").await;
        let got = r.get(&format!("/api/play/{id}/stream")).await;
        assert_eq!(got.status(), 502);
        assert_eq!(got.json::<Value>().await.unwrap()["error"], "ffmpeg couldn't read this: Invalid data");
        let (_, broken) = r.post("/api/play/open", json!({ "kind": "job", "path": "/broken" })).await;
        assert_eq!(broken["error"], "a b.mp4: Invalid data", "without where it is");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_app_tries_what_ffprobe_cannot_read() {
        let r = rig_with("exit 1", true).await;
        let (_, info) = r.post("/api/play/open", json!({ "kind": "job", "path": "/x" })).await;
        assert_eq!((&info["duration"], info["subs"].as_array().unwrap().len()), (&json!(9.0), 2), "what it can, it does: {info}");
        let f = r.dir.path().join("broken film");
        std::fs::write(&f, "moving").unwrap();
        let (_, info) = r.post("/api/play/open", json!({ "kind": "job", "path": f })).await;
        assert_eq!((&info["direct"], &info["video"]["codec"], &info["name"]), (&json!(true), &json!(""), &json!("a b.mp4")), "{info}");
        let got = r.get(&format!("/api/play/{}/file", info["id"].as_str().unwrap())).await;
        assert_eq!(got.text().await.unwrap(), "moving");
        assert_eq!(r.post("/api/play/open", json!({ "kind": "link", "link": "https://a.test/" })).await.0, 501);
        assert!(Info::unseen("a.OGG").video.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_guess_at_the_length_is_checked() {
        let r = rig("echo out_time_us=4500000").await;
        let probe = r#"{"streams":[{"codec_type":"audio","codec_name":"dts"}]}"#;
        std::fs::write(r.dir.path().join("ffprobe"), format!("#!/bin/sh\necho '{probe}'\n")).unwrap();
        let (_, info) = r.post("/api/play/open", json!({ "kind": "job", "path": "/x" })).await;
        assert_eq!((&info["duration"], &info["video"]), (&json!(4.5), &Value::Null), "{info}");
        // It isn't worth giving up for.
        std::fs::write(r.dir.path().join("ffmpeg"), "#!/bin/sh\nexit 1\n").unwrap();
        let (status, info) = r.post("/api/play/open", json!({ "kind": "job", "path": "/x" })).await;
        assert_eq!((status, &info["duration"]), (200, &json!(0.0)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_iphone_app_asks_no_ffprobe() {
        let r = rig_as("exit 1", true, true).await;
        let (_, info) = r.post("/api/play/open", json!({ "kind": "job", "path": "/broken.mp4" })).await;
        assert_eq!((&info["direct"], &info["path"], &info["duration"]), (&json!(true), &json!("/broken.mp4"), &json!(0.0)), "{info}");
        assert_eq!((&info["audio"], &info["subs"]), (&json!([]), &json!([])));
        let (_, info) = r.post("/api/play/open", json!({ "kind": "webdav", "path": "http://127.0.0.1:1/a" })).await;
        assert!(info["direct"] == true && info.get("path").is_none(), "{info}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_viewer_who_leaves_ends_ffmpeg() {
        let r = rig(r#"echo $$ >> "$(dirname "$0")/pids"; echo start; exec sleep 60"#).await;
        let viewer = async || format!("/api/play/{}/stream", r.open("/x").await);
        let mut held = vec![];
        for _ in 0..MAX_STREAMS {
            held.push(r.get(&viewer().await).await);
        }
        let url = viewer().await;
        assert_eq!(r.get(&url).await.status(), 503);
        drop(held);
        assert_eq!(r.get(&url).await.status(), 200, "a slot is free again");
        let pids = std::fs::read_to_string(r.dir.path().join("pids")).unwrap();
        for pid in pids.lines().take(MAX_STREAMS) {
            let start = Instant::now();
            // SAFETY: signal 0 only asks whether the process exists.
            while unsafe { libc::kill(pid.parse().unwrap(), 0) } == 0 {
                assert!(start.elapsed() < Duration::from_secs(5), "ffmpeg is still running");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_viewer_who_holds_on_gets_one_stream() {
        // More than fits in between, so that ffmpeg waits for whoever reads.
        let r = rig(r#"echo $$ >> "$(dirname "$0")/pids"; exec cat /dev/zero"#).await;
        let id = r.open("/x").await;
        let url = format!("/api/play/{id}/stream");
        let mut held = vec![];
        for n in 0..MAX_STREAMS + 2 {
            let got = r.get(&format!("{url}?n={n}")).await;
            assert_eq!(got.status(), 200);
            tokio::time::sleep(Duration::from_millis(50)).await;
            held.push(got);
        }
        let running = || {
            let pids = std::fs::read_to_string(r.dir.path().join("pids")).unwrap();
            // SAFETY: signal 0 only asks whether the process exists.
            pids.lines().filter(|p| unsafe { libc::kill(p.parse().unwrap(), 0) } == 0).count()
        };
        let until = async |n: usize| {
            let start = Instant::now();
            while running() != n {
                assert!(start.elapsed() < Duration::from_secs(5), "{} of ffmpeg, not {n}", running());
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        until(1).await;
        // The browser itself asking twice for the same.
        held.push(r.get(&format!("{url}?n={}", MAX_STREAMS + 1)).await);
        until(2).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        until(2).await;
        let closed = reqwest::Client::new().delete(format!("{}/api/play/{id}", r.base)).send().await.unwrap();
        assert_eq!(closed.status(), 200);
        until(0).await;
        assert_eq!(r.get(&url).await.status(), 200, "it can be gone on with");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_film_in_pieces() {
        let r = rig(
            r#"echo "$*" >> "$(dirname "$0")/asked"; case "$*" in */bad*) echo no >&2; exit 1 ;; esac; exec cat "$(dirname "$0")/film""#,
        )
        .await;
        std::fs::write(r.dir.path().join("film"), film::made_up(&[0.0, 2.0])).unwrap();
        let film = async |path: &str| {
            let id = r.open(path).await;
            // ffprobe doesn't say where its keyframes are.
            let v = r.get(&format!("/api/play/{id}/film?audio=0")).await.json::<Value>().await.unwrap();
            assert_eq!(v["converted"], true);
            (id, v["url"].as_str().unwrap().to_string())
        };
        let (id, url) = film("/x").await;
        let part = async |url: &str, name: &str| r.get(&url.replace(".m3u8", name)).await;
        let list = r.get(&url).await;
        assert_eq!(list.headers()["content-type"], live::HLS);
        let list = list.text().await.unwrap();
        assert!(list.contains("URI=\"film-0c-start.mp4\"") && list.contains("#EXTINF:9.00000,\nfilm-0c-0.m4s\n#EXT-X-ENDLIST"), "{list}");
        assert!(part(&url, "-start.mp4").await.bytes().await.unwrap().windows(4).any(|w| w == b"moov"));
        let piece = part(&url, "-0.m4s").await.bytes().await.unwrap();
        assert!(piece.windows(6).any(|w| w == b"from 0") && piece.windows(6).any(|w| w == b"from 2"));
        for gone in [part(&url, "-1.m4s").await, part(&url.replace("0c.", "1."), "-0.m4s").await] {
            assert_eq!(gone.status(), 404);
        }
        let asked = || std::fs::read_to_string(r.dir.path().join("asked")).unwrap();
        assert_eq!(asked().lines().count(), 1, "one for all of it");
        assert!(asked().contains("-force_key_frames expr:gte(t,n_forced*6)"), "{}", asked());
        reqwest::Client::new().delete(format!("{}/api/play/{id}", r.base)).send().await.unwrap();
        let (_, url) = film("/bad").await;
        let got = part(&url, "-0.m4s").await;
        assert_eq!((got.status().as_u16(), got.text().await.unwrap().trim()), (502, "ffmpeg couldn't read this: no"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_so_many_are_converted() {
        let r = rig("exec cat /dev/zero").await;
        let most = std::thread::available_parallelism().map_or(1, |n| if n.get() >= 8 { 2 } else { 1 });
        let mut held = vec![];
        for _ in 0..most {
            let url = format!("/api/play/{}/stream?convert=1", r.open("/x").await);
            held.push(r.get(&url).await);
            held.push(r.get(&url).await);
            assert!(held.iter().all(|h| h.status() == 200), "the same twice");
        }
        let (another, copied) = (r.open("/x").await, r.open("/x").await);
        assert_eq!(r.get(&format!("/api/play/{another}/stream?convert=1")).await.status(), 503);
        if most == 1 {
            assert_eq!(r.get(&format!("/api/play/{copied}/stream")).await.status(), 200);
        }
        drop(held);
        assert_eq!(r.get(&format!("/api/play/{another}/stream?convert=1")).await.status(), 200);
        let phone = rig_with("true", true).await;
        let id = phone.open("/x").await;
        assert_eq!(phone.get(&format!("/api/play/{id}/stream?convert=1")).await.status(), 501);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn links_for_other_apps() {
        let r = rig("true").await;
        let film = r.dir.path().join("film.mp4");
        std::fs::write(&film, "0123456789").unwrap();
        let id = r.open(film.to_str().unwrap()).await;
        let (_, link) = r.post(&format!("/api/play/{id}/link"), json!({})).await;
        let stream = link["stream"].as_str().unwrap();
        assert!(stream.starts_with("/s/") && stream.ends_with("/a%20b%2Emp4"), "{stream}");
        assert_eq!(r.get(stream).await.text().await.unwrap(), "0123456789");
        let got = r.get(link["download"].as_str().unwrap()).await;
        assert_eq!(got.headers()["content-disposition"], "attachment; filename*=UTF-8''a%20b%2Emp4");
        assert_eq!(r.get("/s/nope/a.mp4").await.status(), 404);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_remote_file_is_passed_on_with_its_login() {
        let srv = serve(|q| {
            assert_eq!(q.header("authorization"), "Basic abc");
            Rep::file(&q, &"0123456789".into())
        })
        .await;
        let r = rig("true").await;
        let id = r.open(&srv.url("/f")).await;
        let req = reqwest::Client::new().get(format!("{}/api/play/{id}/file", r.base)).header("range", "bytes=2-4");
        let got = req.send().await.unwrap();
        assert_eq!((got.status().as_u16(), got.headers()["content-type"].as_bytes()), (206, &b"video/mp4"[..]));
        assert_eq!(got.headers()["content-range"], "bytes 2-4/10");
        assert_eq!(got.text().await.unwrap(), "234");
    }

    #[test]
    fn browser_names() {
        for ok in ["firefox", "chrome:Profile 1", "firefox::Work", "chrome+gnomekeyring:Default"] {
            assert!(BROWSER.is_match(ok), "{ok}");
        }
        for bad in ["", "--exec", "chrome;rm", "a:b:c:d", "firefox:/etc"] {
            assert!(!BROWSER.is_match(bad), "{bad}");
        }
    }

    #[test]
    fn the_least_recently_used_session_goes_first() {
        let mut o = Open::default();
        let add = |o: &mut Open| {
            let src = Source::file("a".into(), "/a".into());
            o.add(Session {
                src,
                info: Info::default(),
                relayed: OnceCell::new(),
                client: Transfer::new(false).unwrap(),
                sent: Default::default(),
                films: Default::default(),
                converting: Default::default(),
            })
        };
        let first = add(&mut o);
        let second = add(&mut o);
        for _ in 2..MAX_SESSIONS {
            add(&mut o);
        }
        assert!(o.session(&first).is_some());
        add(&mut o);
        assert!(o.session(&first).is_some() && o.session(&second).is_none());
    }
}
