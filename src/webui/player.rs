//! The page's player: what a file or link contains, the stream itself,
//! its subtitles, and links for playing it somewhere else.

use std::{
    collections::HashMap,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::future::BoxFuture;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::{OnceCell, Semaphore},
    time::timeout,
};

use super::{
    Failure, Input as Json, OrStatus, Reply, json, link,
    media::{self, Info, Input, Place, Source},
    relay::Relay,
};
use crate::{
    ffmpeg,
    ghrelease::exe_name,
    httpserve::{self, random_token, text},
    httpx::{self, Transfer},
    jsruntime,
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
const MAX_SUBS: u64 = 16 << 20;

/// What to play. The page can't name a path, only things godl knows, so
/// the player can't be talked into reading some other file.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct OpenRequest {
    /// "job", "webdav" or "link".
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
}

/// Finds what a "job" or "webdav" request means.
type Resolve = Box<dyn Fn(OpenRequest) -> BoxFuture<'static, Result<Source>> + Send + Sync>;
/// Keeps where a job's file was left, of how many seconds.
type Leave = Box<dyn Fn(&Place, f64, f64) + Send + Sync>;

pub struct Player {
    resolve: Resolve,
    leave: Leave,
    /// Holds ffmpeg and ffprobe; unset, they're found or fetched.
    tools: Option<PathBuf>,
    /// The Android app's ffmpeg only puts downloads together. Its web view
    /// is handed files as they are, to play what it can.
    bare: bool,
    open: Mutex<Open>,
    slots: Arc<Semaphore>,
    relay: Relay,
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
            tools: None,
            bare: cfg!(target_os = "android"),
            open: Default::default(),
            slots: Arc::new(Semaphore::new(MAX_STREAMS)),
            relay: Default::default(),
        }
    }

    /// The player's API, and the links under [`super::LINK_PREFIX`],
    /// which work without logging in.
    pub fn routes(self) -> Router {
        Router::new()
            .route("/api/play/open", post(open))
            .route("/api/play/{id}/stream", get(stream))
            .route("/api/play/{id}/file", get(file))
            .route("/api/play/{id}/seek", get(seek))
            .route("/api/play/{id}/subs", get(subs))
            .route("/api/play/{id}/at", post(left_at))
            .route("/api/play/{id}/link", post(make_link))
            .route("/s/{token}/{name}", get(shared))
            .with_state(Arc::new(self))
    }

    async fn tool(&self, name: &str) -> Reply<PathBuf> {
        let dir = match &self.tools {
            Some(d) => d.clone(),
            None => ffmpeg::ensure(&|_| {}).await.context("getting ffmpeg").or_status(StatusCode::BAD_GATEWAY)?,
        };
        Ok(dir.join(exe_name(name)))
    }

    fn session(&self, id: &str) -> Reply<Arc<Session>> {
        let s = self.open.lock().unwrap().session(id);
        s.context("this player session has expired — reopen the video").or_status(StatusCode::NOT_FOUND)
    }

    /// The source as ffmpeg should read it.
    async fn input<'a>(&self, s: &'a Session) -> Reply<&'a Source> {
        let Some(link) = s.src.link.as_ref().filter(|l| l.chunk > 0) else { return Ok(&s.src) };
        let relayed = async || {
            let relay = |url: String| async move { self.relay.url(&url, &link.user_agent, link.chunk, LINK_TTL).await };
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
        let exe = self.tool("ffmpeg").await?;
        // A stream just left, for another language say, takes a moment to
        // notice.
        let Ok(Ok(slot)) = timeout(STREAM_WAIT, self.slots.clone().acquire_owned()).await else {
            let e = anyhow!("too many videos are playing at once — close one and try again");
            return Err(Failure(StatusCode::SERVICE_UNAVAILABLE, e));
        };
        let child = media::command(&exe, args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        let mut child = child.context("starting ffmpeg").or_status(StatusCode::BAD_GATEWAY)?;
        let mut out = child.stdout.take().expect("piped");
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
    let ffprobe = if p.bare { None } else { Some(p.tool("ffprobe").await?) };
    let (src, info) = if req.kind == "link" {
        let Some(ffprobe) = ffprobe else {
            return Err(anyhow!("the app can't play from other sites")).or_status(StatusCode::NOT_IMPLEMENTED);
        };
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
        if !cookies.is_empty() {
            extra.extend(["--cookies-from-browser".into(), cookies.into()]);
        }
        timeout(PROBE_TIMEOUT, link::resolve(&exe, &ffprobe, url, req.quality, extra)).await
    } else {
        let find = async {
            let src = (p.resolve)(req).await?;
            let info = match &ffprobe {
                Some(exe) => media::probe(exe, &src).await?,
                None => Info::unseen(&src.name),
            };
            anyhow::Ok((src, info))
        };
        timeout(PROBE_TIMEOUT, find).await
    }
    .context("timed out finding out what's in it")
    .and_then(|r| r)
    .or_status(StatusCode::BAD_GATEWAY)?;

    let client = Transfer::new(src.insecure).or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    let (file, at) = src.place.as_ref().map_or_else(Default::default, |p| (p.file.clone(), p.at));
    let session = Session { src, info: info.clone(), relayed: OnceCell::new(), client };
    let id = p.open.lock().unwrap().add(session);

    #[derive(Serialize)]
    struct Opened {
        id: String,
        #[serde(flatten)]
        info: Info,
        /// Which of the job's files it is, and where it was left.
        file: String,
        at: f64,
    }
    Ok(json(Opened { id, info, file, at }))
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

async fn stream(State(p): This, Path(id): Path<String>, Query(q): Params) -> Reply {
    let s = p.session(&id)?;
    let args = media::stream_args(p.input(&s).await?, &s.info, number(&q, "audio"), seconds(&q));
    p.pipe("video/mp4", args).await
}

/// The source as it is, for what the browser can play directly.
async fn file(State(p): This, Path(id): Path<String>, method: Method, headers: HeaderMap) -> Reply {
    p.session(&id)?.original(method, headers).await
}

/// Where a stream asked to start at `t` really starts, which the page
/// needs to show the right time and line subtitles up.
async fn seek(State(p): This, Path(id): Path<String>, Query(q): Params) -> Reply {
    let s = p.session(&id)?;
    let t = seconds(&q);
    let find = async {
        let args = media::keyframe_args(p.input(&s).await.ok()?, t);
        let out = media::run(&p.tool("ffprobe").await.ok()?, args).await.ok()?;
        let first = String::from_utf8_lossy(&out).lines().next()?.trim().trim_end_matches(',').parse::<f64>().ok()?;
        (0.0..=t).contains(&first).then_some(first)
    };
    let found = if t > 0.0 && s.info.video.is_some() { timeout(SEEK_TIMEOUT, find).await.ok().flatten() } else { None };
    Ok(json(serde_json::json!({ "start": found.unwrap_or(t) })))
}

async fn subs(State(p): This, Path(id): Path<String>, Query(q): Params) -> Reply {
    const KIND: &str = "text/vtt; charset=utf-8";
    let s = p.session(&id)?;
    let n = q.get("track").and_then(|n| n.parse::<usize>().ok()).unwrap_or(usize::MAX);
    let track = s.info.subs.get(n).context("no such subtitle track").or_status(StatusCode::NOT_FOUND)?;
    if !track.text {
        return Err(anyhow!("picture-based subtitles can't be shown in the browser")).or_status(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let Some(url) = s.src.link.as_ref().and_then(|l| l.subs.get(n)) else {
        return p.pipe(KIND, media::subs_args(&s.src, n)).await;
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

async fn make_link(State(p): This, Path(id): Path<String>) -> Reply {
    let s = p.session(&id)?;
    let token = random_token();
    p.open.lock().unwrap().links.insert(token.clone(), (Instant::now(), id));
    let remote = s.src.link.is_some();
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
    Path((token, _)): Path<(String, String)>,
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

    async fn rig_with(ffmpeg: &str, bare: bool) -> Rig {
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
        p.bare = bare;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        Rig { base, dir, left, _server: httpserve::Server::start(l, None, p.routes()) }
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
        assert!(got.text().await.unwrap().contains("-ss 2.000 -i /x"));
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
    async fn without_ffmpeg_files_are_handed_over_as_they_are() {
        let r = rig_with("exit 1", true).await;
        let f = r.dir.path().join("film");
        std::fs::write(&f, "moving").unwrap();
        let (_, info) = r.post("/api/play/open", json!({ "kind": "job", "path": f })).await;
        assert_eq!((&info["direct"], &info["video"]["codec"], &info["name"]), (&json!(true), &json!(""), &json!("a b.mp4")), "{info}");
        let got = r.get(&format!("/api/play/{}/file", info["id"].as_str().unwrap())).await;
        assert_eq!(got.text().await.unwrap(), "moving");
        assert_eq!(r.post("/api/play/open", json!({ "kind": "link", "link": "https://a.test/" })).await.0, 501);
        assert!(Info::unseen("a.OGG").video.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_viewer_who_leaves_ends_ffmpeg() {
        let r = rig(r#"echo $$ >> "$(dirname "$0")/pids"; echo start; exec sleep 60"#).await;
        let id = r.open("/x").await;
        let url = format!("/api/play/{id}/stream");
        let mut held = vec![];
        for _ in 0..MAX_STREAMS {
            held.push(r.get(&url).await);
        }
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
            o.add(Session { src, info: Info::default(), relayed: OnceCell::new(), client: Transfer::new(false).unwrap() })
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
