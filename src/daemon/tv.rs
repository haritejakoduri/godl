//! TV channels for the page: its questions about them, playing one, and
//! recording it, which is a download that ends when it's told to.

use std::{
    path::{Path as FsPath, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    body::Body,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::IntoResponse,
    routing::{get, post, put},
};
use chrono::{DateTime, Local};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{Cmd, Daemon, Request, queue::Runtime};
use crate::{
    disk, ffmpeg,
    iptv::{self, Span, Which},
    paths,
    store::{Job, JobOptions, JobStatus, JobType, nullable},
    webui::{
        Input, OrStatus, Reply, Source, body, json as answer,
        live::{Channel, Live, Lives},
        media,
    },
};

/// A list from a file is sent whole.
const MAX_FILE: usize = 64 << 20;
/// Recording ends by itself after this, whoever forgot about it.
const LONGEST: i64 = 12 * 3600;
/// Kept on for a little: programmes seldom end on time.
const EXTRA: i64 = 60;
/// A channel that has been gone for so long isn't coming back.
const GIVE_UP: Duration = Duration::from_secs(15 * 60);
/// One that never came isn't waited for as much.
const NEVER_CAME: Duration = Duration::from_secs(40);

pub(super) struct Tv {
    pub(super) list: Arc<iptv::Tv>,
    lives: Lives,
    #[cfg(test)]
    pub tools: std::sync::OnceLock<PathBuf>,
}

impl Tv {
    pub fn new(dir: &FsPath) -> Self {
        Self {
            list: iptv::Tv::new(dir),
            lives: Lives::default(),
            #[cfg(test)]
            tools: Default::default(),
        }
    }

    /// The channels that are called like that: their numbers, names and
    /// groups.
    pub fn find(&self, q: &str, most: i64) -> Vec<(i64, String, String)> {
        // Without a list there's none, and no file is made to say so.
        if disk::wait(|| self.list.lists()).map_or(true, |l| l.is_empty()) {
            return vec![];
        }
        let found = disk::wait(|| self.list.channels(&Which { q: q.into(), ..Default::default() }, 0, most, None));
        found.map(|(_, all)| all.into_iter().map(|c| (c.id, c.name, c.group)).collect()).unwrap_or_default()
    }

    /// What the player reads to play a channel.
    pub fn source(&self, id: i64, hls: bool) -> Result<Source> {
        let a = self.list.address(id, hls)?;
        let relay = if Live::over_http(&a.url) { Some(Live::new(&a.url, &a.headers)?) } else { None };
        let _ = self.list.seen(id);
        Ok(Source { channel: Some(Channel { id, relay, slow: false }), ..Source::url(a.name, a.url) })
    }

    async fn program(&self, name: &str) -> Result<PathBuf> {
        #[cfg(test)]
        if let Some(d) = self.tools.get() {
            return Ok(d.join(name));
        }
        ffmpeg::program(name).await
    }
}

/// What's been recorded so far. It becomes a file that can be wound once
/// it's all there.
pub(super) fn unfinished(job: &Job) -> PathBuf {
    paths::with_suffix(FsPath::new(&job.output), ".part")
}

fn now() -> i64 {
    Local::now().timestamp()
}

fn clock(at: i64) -> String {
    DateTime::from_timestamp(at, 0).map(|t| t.with_timezone(&Local).format("%-I:%M %p").to_string()).unwrap_or_default()
}

/// A name for a file: no folders, and nothing that some system refuses.
fn file_name(name: &str) -> String {
    let plain = |c: char| if c.is_control() || "/\\:*?\"<>|".contains(c) { ' ' } else { c };
    let name: String = name.chars().map(plain).take(120).collect();
    name.split_whitespace().collect::<Vec<_>>().join(" ").trim_matches('.').trim().into()
}

impl Daemon {
    /// The job that's recording a channel, if one is.
    fn recordings(&self) -> Result<Vec<Job>> {
        let on = |j: &Job| j.options.channel != 0 && matches!(j.status, JobStatus::Active | JobStatus::Queued);
        Ok(self.store.jobs()?.into_iter().filter(on).collect())
    }

    /// Records a channel until `until` in Unix time, or until it's stopped.
    /// With `from` it begins then, and now if that's 0.
    fn record(self: &Arc<Self>, id: i64, from: i64, until: i64, title: &str, dir: &str) -> Result<Job> {
        let same = |j: &Job| j.options.channel == id && if from > 0 { j.options.start_at == from } else { begun(j) };
        if let Some(j) = self.recordings()?.into_iter().find(same) {
            return Ok(j);
        }
        let name = self.tv.list.channel(id)?.name;
        let dir = if dir.trim().is_empty() { self.downloads()? } else { dir.trim().into() };
        let title = if title.is_empty() { name.clone() } else { format!("{name} - {title}") };
        let at = DateTime::from_timestamp(from, 0).filter(|_| from > 0).map_or_else(Local::now, |t| t.with_timezone(&Local));
        let title = file_name(&format!("{title} {}", at.format("%Y-%m-%d %H.%M")));
        // Where it will be, for what's there to be known.
        let named = |n: usize| {
            let name = if n < 2 { format!("{title}.mp4") } else { format!("{title} ({n}).mp4") };
            let mut j = Job::new(String::new(), JobType::Url, String::new(), paths::to_string(&dir.join(name)));
            self.sort(&mut j, &self.settings());
            j
        };
        let free = |j: &Job| !FsPath::new(&j.output).exists() && !unfinished(j).exists();
        let output = disk::wait(|| (1..).map(named).find(free)).expect("some number is free").output;
        let options = JobOptions { channel: id, until, start_at: from, title: name.clone(), ..Default::default() };
        let req = Request { source: format!("tv:{name}"), output, options, ..Request::new(Cmd::AddUrl) };
        let job = self.create_job(JobType::Url, req)?;
        // The programme won't wait for its turn.
        if from == 0 {
            self.start_now(&job.id);
        }
        self.job(&job.id)
    }

    /// Records until it's time, or it's stopped or paused, and then keeps
    /// what there is. The channel breaking off is no reason to end.
    pub(super) async fn run_recording(self: &Arc<Self>, j: &Job, rt: &Arc<Runtime>) -> Result<()> {
        let part = unfinished(j);
        let began = j.created_at.timestamp().max(j.options.start_at);
        let until = if j.options.until > 0 { j.options.until } else { began + LONGEST };
        rt.set_phase(if j.options.until > 0 { format!("recording until {}", clock(until)) } else { "recording".into() });
        if let Some(dir) = part.parent() {
            crate::folders::create(dir)?;
        }
        let mut file = tokio::fs::File::options().create(true).append(true).open(&part).await.context("creating the recording")?;
        let mut had = file.metadata().await?.len() as i64;
        let (mut wait, mut last) = (Duration::from_secs(1), Instant::now());
        let why = loop {
            let left = until - now();
            if left <= 0 || rt.cancel.is_cancelled() {
                break None;
            }
            let before = had;
            let kept = self.keep(j, rt, &mut file, &mut had, (now() - began).max(0));
            let ended = tokio::select! {
                r = kept => r,
                _ = rt.cancel.cancelled() => break None,
                _ = tokio::time::sleep(Duration::from_secs(left as u64)) => break None,
            };
            if had > before {
                (wait, last) = (Duration::from_secs(1), Instant::now());
            }
            let e = ended.err().unwrap_or_else(|| anyhow!("the channel ended"));
            // No room left, or its folder is gone: that won't pass.
            let hopeless = e.downcast_ref::<std::io::Error>().is_some() || self.tv.list.channel(j.options.channel).is_err();
            if hopeless || last.elapsed() > if had > 0 { GIVE_UP } else { NEVER_CAME } {
                break Some(e);
            }
            tokio::select! {
                _ = rt.cancel.cancelled() => {}
                _ = tokio::time::sleep(wait) => {}
            }
            wait = (wait * 2).min(Duration::from_secs(20));
        };
        let _ = file.flush().await;
        drop(file);
        // godl itself is going: the next one carries on with it.
        if self.stop.is_cancelled() {
            return Ok(());
        }
        if had == 0 {
            disk::wait(|| std::fs::remove_file(&part)).ok();
            let late = || {
                if rt.cancel.is_cancelled() { crate::canceled::Canceled.into() } else { anyhow!("it was over before godl could record it") }
            };
            return Err(why.unwrap_or_else(late));
        }
        rt.set_phase("saving the recording");
        self.close(j, &part).await?;
        let mut l = rt.live.lock().unwrap();
        l.done = std::fs::metadata(self.store.job(&j.id)?.output).map_or(had, |m| m.len() as i64);
        (l.total, l.files) = (l.done, 1);
        Ok(())
    }

    /// Adds what a channel sends to `file`, for as long as it does.
    async fn keep(&self, j: &Job, rt: &Runtime, file: &mut tokio::fs::File, had: &mut i64, at: i64) -> Result<()> {
        let src = self.tv.source(j.options.channel, false)?;
        let relay = src.channel.as_ref().and_then(|c| c.relay.clone());
        let src = match &relay {
            Some(relay) => Source { channel: src.channel.clone(), ..Source::url(src.name.clone(), self.tv.lives.url(relay).await?) },
            None => src,
        };
        let exe = self.tv.program("ffmpeg").await.context("getting ffmpeg")?;
        let args = media::channel_args(&src, at as f64);
        let mut child = media::command(&exe, args).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().context("starting ffmpeg")?;
        let mut out = child.stdout.take().expect("piped");
        let mut buf = bytes::BytesMut::with_capacity(256 << 10);
        while out.read_buf(&mut buf).await.unwrap_or(0) > 0 {
            file.write_all(&buf).await?;
            *had += buf.len() as i64;
            buf.clear();
            self.report(&j.id, rt, *had, -1, false);
        }
        file.flush().await?;
        match relay.and_then(|r| r.why()) {
            Some(why) => bail!("{why}"),
            None => bail!("the channel stopped sending"),
        }
    }

    /// Turns what was recorded into the file that was promised, or if that
    /// can't be done, leaves it as it is under a name that says so.
    async fn close(&self, j: &Job, part: &FsPath) -> Result<()> {
        let output = FsPath::new(&j.output);
        let made = async {
            let src = Source::file(j.options.title.clone(), part.into());
            let info = media::probe(&self.tv.program("ffprobe").await?, &src).await?;
            let hevc = info.video.is_some_and(|v| v.codec == "hevc");
            media::run(&self.tv.program("ffmpeg").await?, media::keep_args(part, output, hevc)).await?;
            anyhow::Ok(())
        };
        match made.await {
            Ok(()) => disk::wait(|| std::fs::remove_file(part)).ok(),
            Err(e) => {
                crate::log!("job {}: the recording stays as it was sent: {e:#}", j.id);
                let raw = output.with_extension("ts");
                disk::wait(|| {
                    let _ = std::fs::remove_file(output);
                    std::fs::rename(part, &raw)
                })
                .context("saving the recording")?;
                self.store.modify_job(&j.id, |j| j.output = paths::to_string(&raw))?;
                Some(())
            }
        };
        Ok(())
    }
}

type This = State<Arc<Daemon>>;

const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const BAD_GATEWAY: StatusCode = StatusCode::BAD_GATEWAY;
const INTERNAL: StatusCode = StatusCode::INTERNAL_SERVER_ERROR;

pub(super) fn routes(d: Arc<Daemon>) -> Router {
    Router::new()
        .route("/api/tv", get(overview))
        .route("/api/tv/lists", post(add))
        .route("/api/tv/lists/file", post(add_file))
        .route("/api/tv/lists/{id}", put(rename).delete(remove))
        .route("/api/tv/lists/{id}/refresh", post(refresh))
        .route("/api/tv/channels", get(channels))
        .route("/api/tv/channels/{id}", get(channel))
        .route("/api/tv/channels/{id}/star", post(star))
        .route("/api/tv/logo/{id}", get(logo))
        .route("/api/tv/record", post(record))
        .with_state(d)
}

fn done() -> Reply {
    Ok(answer(json!({ "ok": true })))
}

fn begun(j: &Job) -> bool {
    j.status == JobStatus::Active || j.options.start_at <= now()
}

/// Those that are going to be recorded.
fn planned(d: &Daemon) -> Value {
    let all = d.recordings().unwrap_or_default();
    let it = |j: &Job| json!({ "job": j.id, "channel": j.options.channel, "start": j.options.start_at, "end": j.options.until });
    all.iter().filter(|j| !begun(j)).map(it).collect()
}

/// Which job records which channel.
fn recording(d: &Daemon) -> Value {
    let all = d.recordings().unwrap_or_default();
    all.iter().filter(|j| begun(j)).map(|j| (j.options.channel.to_string(), json!(j.id))).collect::<serde_json::Map<_, _>>().into()
}

/// All that the page needs to begin with. Asking is also what keeps the
/// lists up to date.
async fn overview(State(d): This) -> Reply {
    let tv = &d.tv.list;
    let mut lists = disk::wait(|| tv.lists()).or_status(INTERNAL)?;
    if lists.is_empty() {
        return Ok(answer(json!({ "lists": [], "total": 0, "starred": 0, "groups": [], "picks": [], "recording": {}, "planned": [] })));
    }
    tv.refresh(None).or_status(INTERNAL)?;
    let all = disk::wait(|| {
        lists = tv.lists()?;
        let total = tv.channels(&Which::default(), 0, 1, None)?.0;
        anyhow::Ok(json!({
            "lists": lists, "total": total, "starred": tv.starred()?, "groups": tv.groups()?, "picks": tv.picks(8)?,
            "recording": recording(&d), "planned": planned(&d),
        }))
    });
    Ok(answer(all.or_status(INTERNAL)?))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NewList {
    name: String,
    /// The playlist's link or the server's address.
    address: String,
    username: String,
    password: String,
    guide: String,
}

async fn add(State(d): This, Input(n): Input<NewList>) -> Reply {
    let new = iptv::New { name: n.name, address: n.address, username: n.username, password: n.password, guide: n.guide };
    Ok(answer(json!({ "id": d.tv.list.add(new).await.or_status(BAD_GATEWAY)? })))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct FileList {
    name: String,
    guide: String,
}

async fn add_file(State(d): This, Query(q): Query<FileList>, sent: Body) -> Reply {
    let Ok(data) = body(sent, MAX_FILE).await else {
        return Err(anyhow!("that’s too large for a playlist")).or_status(BAD_REQUEST);
    };
    Ok(answer(json!({ "id": d.tv.list.add_file(&q.name, &q.guide, data.into()).await.or_status(BAD_REQUEST)? })))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Name {
    name: String,
}

async fn rename(State(d): This, Path(id): Path<i64>, Input(n): Input<Name>) -> Reply {
    d.tv.list.rename(id, &n.name).or_status(BAD_REQUEST)?;
    done()
}

async fn remove(State(d): This, Path(id): Path<i64>) -> Reply {
    d.tv.list.remove(id).or_status(INTERNAL)?;
    done()
}

async fn refresh(State(d): This, Path(id): Path<i64>) -> Reply {
    d.tv.list.refresh(Some(id)).or_status(INTERNAL)?;
    done()
}

/// Which channels, which of those, and what of their programmes: what's on
/// and what's next, or with `hours` all from `from` on.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Ask {
    q: String,
    group: String,
    starred: u8,
    list: i64,
    skip: i64,
    n: i64,
    from: i64,
    hours: i64,
    /// "next" or "prev", for the one beside a channel.
    dir: String,
}

impl Ask {
    fn which(&self) -> Which {
        Which { q: self.q.clone(), group: self.group.clone(), starred: self.starred, list: self.list }
    }
}

async fn channels(State(d): This, Query(a): Query<Ask>) -> Reply {
    let span = (a.hours > 0).then(|| Span { from: a.from, to: a.from.saturating_add(a.hours.min(48) * 3600), most: 60 });
    let n = if a.n > 0 { a.n } else { 50 };
    let (total, found) = disk::wait(|| d.tv.list.channels(&a.which(), a.skip, n, span)).or_status(INTERNAL)?;
    Ok(answer(json!({ "total": total, "channels": found })))
}

async fn channel(State(d): This, Path(id): Path<i64>, Query(a): Query<Ask>) -> Reply {
    let find = || match a.dir.as_str() {
        "" => d.tv.list.channel(id),
        dir => d.tv.list.beside(id, &a.which(), dir == "prev"),
    };
    let found = disk::wait(find).or_status(NOT_FOUND)?;
    let job = recording(&d)[found.id.to_string()].take();
    let mut found = serde_json::to_value(found).or_status(INTERNAL)?;
    found["recording"] = job;
    Ok(answer(found))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Star {
    on: bool,
}

async fn star(State(d): This, Path(id): Path<i64>, Input(s): Input<Star>) -> Reply {
    d.tv.list.star(id, s.on).or_status(NOT_FOUND)?;
    done()
}

async fn logo(State(d): This, Path(id): Path<i64>) -> Reply {
    let (kind, data) = d.tv.list.logo(id).await.or_status(NOT_FOUND)?;
    let headers = [
        (header::CONTENT_TYPE, kind),
        (header::CACHE_CONTROL, "private, max-age=86400".into()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
    ];
    Ok((headers, data).into_response())
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Record {
    channel: i64,
    /// Only to the end of what's on. Otherwise it goes on until it's
    /// stopped, as a job is: by pausing it.
    programme: bool,
    /// Or from then until then, in Unix time, and what that's called.
    from: i64,
    until: i64,
    title: String,
    #[serde(deserialize_with = "nullable")]
    output: String,
}

async fn record(State(d): This, Input(r): Input<Record>) -> Reply {
    crate::process::possible().or_status(BAD_REQUEST)?;
    let start = || {
        if r.until > 0 {
            if r.until <= now().max(r.from) {
                bail!("that’s over already");
            }
            let from = if r.from > now() { r.from } else { 0 };
            return d.record(r.channel, from, r.until, &r.title, &r.output);
        }
        let on = d.tv.list.channel(r.channel)?.shows.into_iter().next().filter(|s| s.start <= now());
        let until = on.as_ref().filter(|_| r.programme).map_or(0, |s| s.end + EXTRA);
        d.record(r.channel, 0, until, on.map(|s| s.title).as_deref().unwrap_or_default(), &r.output)
    };
    let job = start().or_status(BAD_REQUEST)?;
    Ok(answer(json!({ "job": job.id, "until": job.options.until })))
}

#[cfg(all(test, unix))]
mod tests;
