//! Sponsor parts in YouTube videos: where they are, as the volunteers of
//! SponsorBlock say. That service learns something about which videos are
//! asked about, so it's off until the user says otherwise, and then it's
//! only told the beginning of a video's hash, which many others share.

use std::{
    net::Ipv4Addr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    httpserve::{self, random_token, same},
    httpx, paths,
    store::{Job, Store, nullable},
};

/// What's done about them, as it's saved. Off is "".
pub const SKIP: &str = "skip";
pub const CUT: &str = "cut";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    Skip,
    Cut,
}

impl Mode {
    pub fn of(saved: &str) -> Self {
        match saved {
            SKIP => Self::Skip,
            CUT => Self::Cut,
            _ => Self::Off,
        }
    }
}

/// What's chosen in the settings, for a command that starts a player by
/// itself. The daemon needn't be running for that.
pub fn chosen() -> Mode {
    let saved = || {
        let db = paths::db_path().ok().filter(|p| p.is_file())?;
        Store::open(&db).ok()?.settings().ok()
    };
    if cfg!(test) { Mode::Off } else { saved().map_or(Mode::Off, |s| Mode::of(&s.sponsors)) }
}

/// Paid for, for something of their own, and "like and subscribe".
pub const KINDS: [&str; 3] = ["sponsor", "selfpromo", "interaction"];

/// How yt-dlp begins the names of the chapters it makes of them.
pub const CHAPTER: &str = "[SponsorBlock]:";

/// From and to, in seconds.
pub type Part = [f64; 2];

/// Shorter than this isn't worth a jump.
const SHORTEST: f64 = 1.0;
/// For an answer that somebody waits for, and for one that nobody does.
pub const SOON: Duration = Duration::from_secs(2);
const TAKES: Duration = Duration::from_secs(10);
const LARGEST: usize = 4 << 20;

/// One of them, with what yt-dlp wants to know of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Segment {
    pub segment: Part,
    #[serde(deserialize_with = "nullable")]
    pub category: String,
    #[serde(deserialize_with = "nullable")]
    pub action_type: String,
    /// How long the video was when somebody marked it, or 0.
    #[serde(deserialize_with = "nullable")]
    pub video_duration: f64,
}

impl Segment {
    fn is_fine(&self) -> bool {
        let [from, to] = self.segment;
        from >= 0.0 && to > from && self.action_type == "skip" && KINDS.contains(&self.category.as_str())
    }
}

/// One that's known to fit.
impl From<Part> for Segment {
    fn from(segment: Part) -> Self {
        Self { segment, ..Default::default() }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Video {
    #[serde(rename = "videoID")]
    id: String,
    segments: Vec<Segment>,
}

/// Where the service is, which tests change. `GODL_SPONSORBLOCK_URL` points
/// a whole godl process at another one.
#[derive(Clone)]
pub struct Service(pub String);

impl Default for Service {
    fn default() -> Self {
        Self(match std::env::var("GODL_SPONSORBLOCK_URL") {
            Ok(u) if !u.is_empty() => u.trim_end_matches('/').into(),
            _ => "https://sponsor.ajay.app".into(),
        })
    }
}

impl Service {
    /// What's known of all videos whose hash begins like that.
    async fn beginning(&self, hash: &str) -> Result<Vec<Video>> {
        let mut url = Url::parse(&format!("{}/api/skipSegments/{hash}", self.0))?;
        url.query_pairs_mut().append_pair("categories", &serde_json::to_string(&KINDS)?).append_pair("actionTypes", r#"["skip"]"#);
        let mut r = httpx::client(TAKES)?.get(url).send().await.map_err(httpx::plain)?;
        if r.status() == StatusCode::NOT_FOUND {
            return Ok(vec![]); // nobody has marked anything
        }
        if !r.status().is_success() {
            return Err(httpx::refused(r.status()));
        }
        let mut data = vec![];
        while let Some(more) = r.chunk().await.map_err(httpx::plain)? {
            data.extend_from_slice(&more);
            anyhow::ensure!(data.len() <= LARGEST, "the answer is too long");
        }
        let mut all: Vec<Video> = serde_json::from_slice(&data).context("reading SponsorBlock's answer")?;
        all.iter_mut().for_each(|v| v.segments.retain(Segment::is_fine));
        Ok(all)
    }

    /// What's marked in one video.
    pub async fn video(&self, id: &str) -> Result<Vec<Segment>> {
        let hash = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(id));
        let all = self.beginning(&hash[..4]).await?;
        Ok(all.into_iter().find(|v| v.id == id).map(|v| v.segments).unwrap_or_default())
    }
}

/// Those that are about a video of this length, in order and as one where
/// they touch. Without a length, 0, all are taken to be.
pub fn fitting(segments: &[Segment], length: f64) -> Vec<Part> {
    let fits = |s: &&Segment| {
        let (off, [from, to]) = ((length - s.video_duration).abs(), s.segment);
        // As yt-dlp has it. Another length is an older version of the video,
        // or one that's been cut.
        length <= 0.0 || s.video_duration <= 0.0 || off < 1.0 || (off < 5.0 && off / (to - from) < 0.05)
    };
    tidy(segments.iter().filter(fits).map(|s| s.segment).collect(), length)
}

/// In order, as one where they touch, and within the video.
pub fn tidy(mut parts: Vec<Part>, length: f64) -> Vec<Part> {
    parts.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut all: Vec<Part> = vec![];
    for [from, to] in parts {
        let from = if from <= 1.0 { 0.0 } else { from };
        let to = if length > 0.0 && length - to <= 1.0 { length } else { to };
        match all.last_mut() {
            Some(last) if from - last[1] <= 1.0 => last[1] = last[1].max(to),
            _ => all.push([from, to]),
        }
    }
    all.retain(|[from, to]| to - from >= SHORTEST);
    all
}

fn is_id(s: &str) -> bool {
    s.len() == 11 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Whether a link is to YouTube.
pub fn is_youtube(link: &str) -> bool {
    let Ok(link) = Url::parse(link) else { return false };
    let of = |site: &str| link.host_str().is_some_and(|h| h.strip_suffix(site).is_some_and(|sub| sub.is_empty() || sub.ends_with('.')));
    matches!(link.scheme(), "http" | "https") && (of("youtube.com") || of("youtu.be") || of("youtube-nocookie.com"))
}

/// The video a link to YouTube is to, if it's to one.
pub fn video_of(link: &str) -> Option<String> {
    if !is_youtube(link) {
        return None;
    }
    let link = Url::parse(link).ok()?;
    let mut path = link.path_segments()?.filter(|p| !p.is_empty());
    let id = match (path.next(), path.next()) {
        (Some("watch"), _) => link.query_pairs().find(|(k, _)| k == "v").map(|(_, v)| v.into_owned()),
        (Some("shorts" | "live" | "embed" | "v"), Some(id)) => Some(id.into()),
        (Some(id), None) if link.host_str().is_some_and(|h| h.ends_with("youtu.be")) => Some(id.into()),
        _ => None,
    };
    id.filter(|id| is_id(id))
}

/// The video a file is, by the name that godl gives those: "Title [ID].mp4".
pub fn video_in(name: &str) -> Option<String> {
    let id = name.rsplit_once('[')?.1.split_once(']')?.0;
    is_id(id).then(|| id.into())
}

/// Which video one of a job's files is. Renamed, it's still the only one.
pub fn video_of_file(j: &Job, file: &str) -> Option<String> {
    video_in(file).or_else(|| video_of(&j.source).filter(|_| j.resolved_paths.len() == 1))
}

/// What was found out about one of them once it was here.
pub fn kept(j: &Job, file: &str) -> Vec<Part> {
    video_of_file(j, file).and_then(|v| j.options.sponsor_parts.get(&v).cloned()).unwrap_or_default()
}

/// Stands between yt-dlp and the service. Where that doesn't answer, yt-dlp
/// would ask it over and over and then give the whole download up; from here
/// it hears that nobody has marked anything.
pub struct Relay {
    pub url: String,
    _server: httpserve::Server,
}

impl Relay {
    pub async fn start(service: Service, failed: impl Fn(&str) + Send + Sync + 'static) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let token = random_token();
        let url = format!("http://{}/{token}", listener.local_addr()?);
        let app = Router::new().route("/{token}/api/skipSegments/{hash}", get(relay)).with_state(Arc::new(Relayed {
            token,
            service,
            failed: Box::new(failed),
            failures: AtomicUsize::new(0),
        }));
        Ok(Self { url, _server: httpserve::Server::start(listener, None, app) })
    }
}

/// So often it may fail before one run of yt-dlp goes on without it.
const TRIES: usize = 3;

struct Relayed {
    token: String,
    service: Service,
    failed: Box<dyn Fn(&str) + Send + Sync>,
    failures: AtomicUsize,
}

async fn relay(State(r): State<Arc<Relayed>>, Path((token, hash)): Path<(String, String)>) -> Response {
    let fine = hash.len() == 4 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    if !same(&token, &r.token) || !fine {
        return StatusCode::NOT_FOUND.into_response();
    }
    // A long list doesn't wait for it at every video.
    if r.failures.load(Ordering::Relaxed) >= TRIES {
        return StatusCode::NOT_FOUND.into_response();
    }
    match r.service.beginning(&hash).await {
        Ok(all) => Json(all).into_response(),
        Err(e) => {
            r.failures.fetch_add(1, Ordering::Relaxed);
            (r.failed)(&format!("SponsorBlock can't be asked ({e:#}); going on without it"));
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

/// yt-dlp's arguments for that, asking at `api`.
pub fn ytdlp_args(mode: Mode, api: &str) -> Vec<String> {
    let kinds = KINDS.join(",");
    let does = match mode {
        Mode::Off => return vec![],
        // The video's own chapters come along.
        Mode::Skip => vec!["--sponsorblock-mark".into(), kinds, "--embed-chapters".into()],
        Mode::Cut => vec!["--sponsorblock-remove".into(), kinds],
    };
    does.into_iter().chain(["--sponsorblock-api".into(), api.into()]).collect()
}

/// Has mpv skip them. Its name is also what its options go by.
const SCRIPT: &str = include_str!("sponsor.lua");

/// mpv's arguments for skipping what's marked in the file itself, and
/// `segments` of what it plays.
pub fn mpv_args(segments: &[Segment]) -> Vec<String> {
    match script() {
        Ok(path) => mpv_args_with(&path, segments),
        Err(e) => {
            crate::log!("writing the script for mpv: {e:#}");
            vec![]
        }
    }
}

fn mpv_args_with(script: &std::path::Path, segments: &[Segment]) -> Vec<String> {
    let mut args = vec![format!("--script={}", paths::to_string(script))];
    if !segments.is_empty() {
        let one = |s: &Segment| format!("{}-{}-{}", s.segment[0], s.segment[1], s.video_duration);
        let all: Vec<_> = segments.iter().map(one).collect();
        // Not --script-opts, which takes the place of the user's own.
        args.push(format!("--script-opts-append=godl-sponsor-parts={}", all.join("/")));
    }
    args
}

/// Where the script is, written there if it isn't yet or is an older one.
fn script() -> Result<PathBuf> {
    script_in(&paths::data_dir()?)
}

fn script_in(dir: &std::path::Path) -> Result<PathBuf> {
    let path = dir.join("godl-sponsor.lua");
    if std::fs::read(&path).ok().as_deref() != Some(SCRIPT.as_bytes()) {
        paths::write_private(&path, SCRIPT.as_bytes()).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(path)
}

#[cfg(test)]
pub mod tests;
