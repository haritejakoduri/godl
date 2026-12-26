//! What the page can ask for. Everything that changes something goes
//! through [`Daemon::handle`], as the command line's requests do, so the
//! page can't do more than they can, or mean something else by it.

use std::{cmp::Reverse, collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    body::Body,
    extract::{Path, Query, State},
    http::StatusCode,
    response::Response as HttpResponse,
    routing::{delete, get, post, put},
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Cmd, Daemon, Request, Response, files, stream::is_media};
use crate::{
    connections::{Connection, Kind},
    fileserver, jobreq, limiter, paths,
    reqhdr::{self, HeaderSet},
    social,
    store::{DEFAULT_WEBUI_PORT, JobOptions, JobStatus, JobType, Settings},
    torrent::{self, Selection},
    urlname,
    version::VERSION,
    webdav,
    webui::{Broadcaster, Input, OpenRequest, OrStatus, Reply, Source, body, json},
};

const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const BAD_GATEWAY: StatusCode = StatusCode::BAD_GATEWAY;

/// Real ones run from a few KB to a couple of MB.
const MAX_TORRENT: usize = 16 << 20;

struct Web {
    d: Arc<Daemon>,
    events: Arc<Broadcaster>,
    network: bool,
}

type This = State<Arc<Web>>;
type Params = Query<HashMap<String, String>>;

pub(super) fn routes(d: Arc<Daemon>, events: Arc<Broadcaster>, network: bool) -> Router {
    Router::new()
        .route("/api/state", get(state))
        .route("/api/events", get(async |State(w): This| w.events.subscribe().into_response()))
        .route("/api/jobs", post(add_jobs))
        .route("/api/jobs/action", post(jobs_action))
        .route("/api/jobs/{id}/files", get(playable_files))
        .route("/api/jobs/{id}/details", get(details))
        .route("/api/jobs/{id}/torrent-choice", get(torrent_choice))
        .route("/api/jobs/{id}/select", post(select_files))
        .route("/api/torrent/files", post(torrent_files))
        .route("/api/torrent/upload", post(torrent_upload))
        .route("/api/torbox/cached", post(torbox_cached))
        .route("/api/settings", put(put_settings))
        .route("/api/connections", post(add_connection))
        .route("/api/connections/{name}", delete(remove_connection))
        .route("/api/webdav/list", get(webdav_list))
        .route("/api/webdav/download", post(webdav_download))
        .route("/api/share", post(share).delete(unshare))
        .with_state(Arc::new(Web { d, events, network }))
}

impl Web {
    async fn ask(&self, req: Request) -> Result<Response> {
        let r = self.d.handle(req).await;
        if !r.ok {
            bail!("{}", r.error);
        }
        Ok(r)
    }
}

/// Settings as the page reads and writes them. Passwords only travel
/// inward: the page is told whether there is one, and sends another to
/// change it.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct WebSettings {
    max_concurrent: i64,
    default_rate_limit: String,
    global_rate_limit: String,
    auto_retry: bool,
    auto_retry_max_attempts: i64,
    notify_on_complete: bool,
    show_tray: bool,
    webui: bool,
    webui_port: i64,
    webui_network: bool,
    webui_username: String,
    #[serde(skip_serializing)]
    webui_password: String,
    webui_password_set: bool,
    #[serde(skip_serializing)]
    torbox_api_key: String,
    #[serde(skip_serializing)]
    torbox_key_clear: bool,
    torbox_key_set: bool,
    torbox_default: bool,
    torbox_keep: bool,
}

impl From<Settings> for WebSettings {
    fn from(s: Settings) -> Self {
        Self {
            max_concurrent: s.max_concurrent,
            default_rate_limit: s.default_rate_limit,
            global_rate_limit: s.global_rate_limit,
            auto_retry: s.auto_retry,
            auto_retry_max_attempts: s.auto_retry_max_attempts,
            notify_on_complete: s.notify_on_complete,
            show_tray: s.show_tray,
            webui: s.webui,
            webui_port: if s.webui_port == 0 { DEFAULT_WEBUI_PORT } else { s.webui_port },
            webui_network: s.webui_network,
            webui_username: s.webui_username,
            webui_password_set: !s.webui_password.is_empty(),
            torbox_key_set: !s.torbox_api_key.is_empty(),
            torbox_default: s.torbox_default,
            torbox_keep: s.torbox_keep,
            ..Default::default()
        }
    }
}

impl WebSettings {
    /// What the page has no control for keeps its current value.
    pub(super) fn apply_to(self, mut s: Settings) -> Settings {
        s.max_concurrent = self.max_concurrent;
        s.default_rate_limit = self.default_rate_limit.trim().into();
        s.global_rate_limit = self.global_rate_limit.trim().into();
        s.auto_retry = self.auto_retry;
        s.auto_retry_max_attempts = self.auto_retry_max_attempts;
        s.notify_on_complete = self.notify_on_complete;
        s.show_tray = self.show_tray;
        s.webui = self.webui;
        s.webui_port = self.webui_port;
        s.webui_network = self.webui_network;
        s.webui_username = self.webui_username.trim().into();
        if !self.webui_password.is_empty() {
            s.webui_password = self.webui_password;
        }
        s.torbox_default = self.torbox_default;
        s.torbox_keep = self.torbox_keep;
        if self.torbox_key_clear {
            s.torbox_api_key.clear();
        } else if !self.torbox_api_key.trim().is_empty() {
            s.torbox_api_key = self.torbox_api_key;
        }
        s
    }
}

async fn put_settings(State(w): This, Input(new): Input<WebSettings>) -> Reply {
    let settings = Some(new.apply_to(w.d.settings()));
    let r = w.ask(Request { settings, ..Request::new(Cmd::SetSettings) }).await.or_status(BAD_REQUEST)?;
    Ok(json(WebSettings::from(r.settings.unwrap_or_default())))
}

#[derive(Serialize)]
struct WebConnection {
    name: String,
    url: String,
    username: String,
    insecure: bool,
}

fn connections(d: &Daemon) -> Vec<WebConnection> {
    let show = |c: Connection| WebConnection { name: c.name, url: c.url, username: c.username, insecure: c.insecure };
    d.connections.list().unwrap_or_default().into_iter().map(show).collect()
}

/// All that the page needs once, on loading. What changes after that
/// comes over /api/events.
async fn state(State(w): This) -> HttpResponse {
    let presets = social::PRESETS.iter().map(|p| json!({ "name": p.name, "description": p.description }));
    json(json!({
        "version": VERSION,
        "downloads": paths::downloads_dir().map(|d| paths::to_string(&d)).unwrap_or_default(),
        "presets": presets.collect::<Vec<_>>(),
        "settings": WebSettings::from(w.d.settings()),
        "connections": connections(&w.d),
        "share": w.d.share_state(),
        "network": w.network,
        "lan": fileserver::reachable_ips(),
    }))
}

/// The "new download" form.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct AddForm {
    /// "url", "social" or "torrent"; what the others don't use is ignored.
    #[serde(rename = "type")]
    pub kind: String,
    pub links: Vec<String>,
    pub output: String,
    pub rate: String,
    pub concurrency: i64,
    pub sha256: String,
    pub headers: Vec<String>,
    pub cookie: String,
    pub cookies_file: String,
    pub preset: String,
    pub format: String,
    pub cookies_from_browser: String,
    pub torrent_files: String,
    pub seed_ratio: f64,
    pub seed_time: String,
    /// "torbox", "p2p", or "" for whichever the settings say.
    pub via: String,
}

impl AddForm {
    /// One request per link, with outputs as the command line picks them.
    pub(super) async fn requests(self) -> Result<Vec<Request>> {
        let links = self.links.iter().map(|l| l.trim()).filter(|l| !l.is_empty() && !l.starts_with('#'));
        let links: Vec<String> = links.map(String::from).collect();
        if links.is_empty() {
            bail!("paste at least one link");
        }
        let rate = self.rate.trim();
        let limit_rate = if rate.is_empty() { 0 } else { limiter::parse_rate(rate)? };
        let output = self.output.trim();
        let like = |cmd, options| Request { limit_rate, options, ..Request::new(cmd) };
        let each = |links: Vec<String>, outputs: Vec<String>, like: Request| {
            let one = |(source, output)| Request { source, output, ..like.clone() };
            links.into_iter().zip(outputs).map(one).collect()
        };
        match self.kind.as_str() {
            "url" => {
                let sha256 = self.sha256.trim().to_lowercase();
                if !sha256.is_empty() && !(sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit())) {
                    bail!("the checksum must be 64 hexadecimal characters");
                }
                if !sha256.is_empty() && links.len() > 1 {
                    bail!("a checksum belongs to one file; start that link by itself");
                }
                let (options, set) = self.headers()?;
                // Finding a name can mean asking the server.
                let names = if links.len() == 1 && !output.is_empty() {
                    vec![String::new()]
                } else {
                    let asking: Vec<_> = links.iter().map(|l| urlname::from_url(l, Some(&set))).collect();
                    futures_util::stream::iter(asking).buffered(8).collect().await
                };
                let outputs = jobreq::url_outputs(&names, output)?;
                let concurrency = if self.concurrency < 1 { 4 } else { self.concurrency };
                Ok(each(links, outputs, Request { concurrency, sha256, ..like(Cmd::AddUrl, options) }))
            }
            "social" => {
                let mut format = self.format.trim().to_string();
                if format.is_empty() && !self.preset.is_empty() {
                    format = social::lookup(&self.preset).with_context(|| format!("unknown quality {:?}", self.preset))?.format.into();
                }
                let (mut options, _) = self.headers()?;
                options.cookies_from_browser = self.cookies_from_browser.trim().into();
                let output = jobreq::output_path(output, "")?;
                std::fs::create_dir_all(&output)?;
                let outputs = vec![output; links.len()];
                Ok(each(links, outputs, Request { format, ..like(Cmd::AddSocial, options) }))
            }
            "torrent" => {
                Selection::parse(&self.torrent_files)?;
                if self.seed_ratio < 0.0 {
                    bail!("the seed ratio can't be negative");
                }
                let options = JobOptions {
                    torrent_files: self.torrent_files,
                    seed_ratio: self.seed_ratio,
                    seed_time_sec: seconds(self.seed_time.trim())?,
                    via: self.via,
                    ..Default::default()
                };
                let outputs = vec![jobreq::output_path(output, "")?; links.len()];
                let links = links.iter().map(|l| torrent_source(l)).collect::<Result<_>>()?;
                Ok(each(links, outputs, like(Cmd::AddTorrent, options)))
            }
            other => bail!("unknown download type {other:?}"),
        }
    }

    fn headers(&self) -> Result<(JobOptions, HeaderSet)> {
        let headers = self.headers.iter().map(|h| h.trim()).filter(|h| !h.is_empty()).map(String::from).collect();
        let mut o = JobOptions { headers, ..Default::default() };
        if !self.cookie.trim().is_empty() {
            o.headers.push(format!("Cookie: {}", self.cookie.trim()));
        }
        for h in &o.headers {
            reqhdr::parse_header(h)?;
        }
        if !self.cookies_file.trim().is_empty() {
            o.cookies_file = paths::resolve_output(self.cookies_file.trim())?;
        }
        let set = HeaderSet::build(&o.headers, &o.cookies_file)?;
        Ok((o, set))
    }
}

/// A magnet link, or a .torrent's full path.
fn torrent_source(s: &str) -> Result<String> {
    if s.starts_with("magnet:") { Ok(s.into()) } else { paths::resolve_output(s) }
}

/// A duration such as "90m" or "1h30m", in seconds.
fn seconds(s: &str) -> Result<i64> {
    let parse = || {
        let mut total = 0.0;
        let mut rest = s;
        while !rest.is_empty() {
            let (n, after) = rest.split_at(rest.find(|c: char| !c.is_ascii_digit() && c != '.')?);
            let (unit, after) = after.split_at(after.find(|c: char| c.is_ascii_digit()).unwrap_or(after.len()));
            let unit = match unit {
                "h" => 3600.0,
                "m" => 60.0,
                "s" => 1.0,
                "ms" => 0.001,
                _ => return None,
            };
            total += n.parse::<f64>().ok()? * unit;
            rest = after;
        }
        Some(total as i64)
    };
    if s == "0" {
        return Ok(0);
    }
    parse().with_context(|| format!("seed time {s:?} isn't a duration — write it like 30m or 2h"))
}

#[derive(Default, Serialize)]
struct Outcome {
    started: Vec<String>,
    failed: Vec<Failed>,
}

#[derive(Serialize)]
struct Failed {
    source: String,
    error: String,
}

/// Starts each, whatever becomes of the others.
async fn start_all(w: &Web, reqs: Vec<Request>) -> Outcome {
    let mut out = Outcome::default();
    for req in reqs {
        let source = req.source.clone();
        match w.ask(req).await.map(|r| r.job.map(|v| v.job)) {
            Ok(Some(j)) if j.status == JobStatus::Failed => out.failed.push(Failed { source, error: j.error_msg }),
            Ok(j) => out.started.extend(j.map(|j| j.id)),
            Err(e) => out.failed.push(Failed { source, error: format!("{e:#}") }),
        }
    }
    out
}

async fn add_jobs(State(w): This, Input(form): Input<AddForm>) -> Reply {
    let reqs = form.requests().await.or_status(BAD_REQUEST)?;
    Ok(json(start_all(&w, reqs).await))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Action {
    ids: Vec<String>,
    action: String,
    purge: bool,
}

async fn jobs_action(State(w): This, Input(a): Input<Action>) -> Reply {
    let cmd = match a.action.as_str() {
        "pause" => Cmd::Pause,
        "resume" => Cmd::Resume,
        "retry" => Cmd::Retry,
        "cancel" => Cmd::Cancel,
        "remove" => Cmd::Remove,
        other => return Err(anyhow!("unknown action {other:?}")).or_status(BAD_REQUEST),
    };
    let (mut ok, mut failed) = (0, vec![]);
    for id in a.ids {
        match w.ask(Request { purge: a.purge && cmd == Cmd::Remove, ..Request::job(cmd, &id) }).await {
            Ok(_) => ok += 1,
            Err(e) => failed.push(Failed { source: id, error: format!("{e:#}") }),
        }
    }
    Ok(json(json!({ "ok": ok, "failed": failed })))
}

/// A file of a job that the player can be pointed at.
#[derive(Clone, Serialize)]
struct Playable {
    /// From 1; what the page sends back to play it.
    file: usize,
    name: String,
    size: i64,
    /// Unset for one still being downloaded.
    #[serde(skip)]
    path: Option<PathBuf>,
}

/// The sound and video among them, or all if there is none.
fn media(files: Vec<Playable>) -> Vec<Playable> {
    let some: Vec<_> = files.iter().filter(|f| is_media(&f.name)).cloned().collect();
    if some.is_empty() { files } else { some }
}

impl Daemon {
    /// What a job has to play: the files of a running torrent, which come
    /// through the stream server so that the pieces wanted are fetched
    /// first, or what a finished job left on disk.
    async fn playable(self: &Arc<Self>, id: &str) -> Result<Vec<Playable>> {
        let job = self.job(id)?;
        if !job.status.finished() {
            if job.kind != JobType::Torrent {
                bail!("this download hasn't finished yet — it can be played once it has");
            }
            let (_, files) = self.stream_torrent(id, None).await?;
            let chosen = files.into_iter().filter(|f| !f.skipped);
            return Ok(chosen.map(|f| Playable { file: f.index + 1, name: f.path, size: f.length, path: None }).collect());
        }
        let mut found = vec![];
        for root in files::roots(&job) {
            let mut inside = vec![];
            files::walk(&root, &mut inside);
            found.extend(inside.into_iter().map(|(path, size)| {
                let rel = root.parent().and_then(|dir| path.strip_prefix(dir).ok()).unwrap_or(&path);
                Playable { file: 0, name: files::slashed(rel), size, path: Some(path) }
            }));
        }
        if found.is_empty() {
            bail!("the downloaded file is no longer where godl saved it");
        }
        found.sort_by(|a, b| a.name.cmp(&b.name));
        found.iter_mut().zip(1..).for_each(|(f, n)| f.file = n);
        Ok(found)
    }

    /// What the player's "this job" or "that file on this server" means.
    pub(super) async fn resolve_media(self: &Arc<Self>, req: OpenRequest) -> Result<Source> {
        let base = |p: &str| p.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_string();
        match req.kind.as_str() {
            "job" => {
                let files = self.playable(&req.job).await?;
                let file = match req.file {
                    0 => media(files).into_iter().max_by_key(|f| (f.size, Reverse(f.file))).context("that job has no files")?,
                    n => files.into_iter().find(|f| f.file == n).with_context(|| format!("that job has no file #{n}"))?,
                };
                Ok(match file.path {
                    Some(p) => Source::file(base(&file.name), p),
                    None => Source::url(base(&file.name), self.stream_torrent(&req.job, Some(file.file - 1)).await?.0),
                })
            }
            "webdav" => {
                let conn = self.connections.get(&req.conn)?;
                let client = webdav::Client::connect(&conn)?;
                let url = client.url_for(&req.path).to_string();
                Ok(Source { auth: client.auth_header(), insecure: conn.insecure, ..Source::url(base(&req.path), url) })
            }
            other => bail!("unknown thing to play: {other:?}"),
        }
    }
}

async fn playable_files(State(w): This, Path(id): Path<String>) -> Reply {
    let files = w.d.playable(&id).await.or_status(StatusCode::CONFLICT)?;
    Ok(json(json!({ "files": media(files) })))
}

/// A job's files with their progress, for its opened row.
async fn details(State(w): This, Path(id): Path<String>) -> Reply {
    let r = w.ask(Request::job(Cmd::JobFiles, &id)).await.or_status(NOT_FOUND)?;
    Ok(json(json!({ "files": r.files, "note": r.note, "live": r.live })))
}

async fn torrent_choice(State(w): This, Path(id): Path<String>) -> Reply {
    let r = w.ask(Request::job(Cmd::TorrentChoice, &id)).await.or_status(BAD_GATEWAY)?;
    Ok(json(json!({ "name": r.name, "files": r.files })))
}

#[derive(Deserialize)]
struct Choice {
    torrent_files: String,
}

async fn select_files(State(w): This, Path(id): Path<String>, Input(c): Input<Choice>) -> Reply {
    let options = JobOptions { torrent_files: c.torrent_files, ..Default::default() };
    w.ask(Request { options, ..Request::job(Cmd::SelectFiles, &id) }).await.or_status(BAD_REQUEST)?;
    Ok(json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct Torrent {
    source: String,
}

async fn torrent_files(State(w): This, Input(t): Input<Torrent>) -> Reply {
    if t.source.trim().is_empty() {
        return Err(anyhow!("paste a magnet link or a .torrent path first")).or_status(BAD_REQUEST);
    }
    let source = torrent_source(t.source.trim()).or_status(BAD_REQUEST)?;
    let r = w.ask(Request { source: source.clone(), ..Request::new(Cmd::TorrentFiles) }).await.or_status(BAD_GATEWAY)?;
    Ok(json(json!({ "name": r.name, "files": r.files, "source": source })))
}

/// Keeps a .torrent the browser sent, and answers with the path to add it
/// by. A phone has no path on this machine to type.
async fn torrent_upload(State(w): This, Query(q): Params, sent: Body) -> Reply {
    let not_one = |why| Err(anyhow!("that isn't a .torrent file{why}")).or_status(BAD_REQUEST);
    let data = match body(sent, MAX_TORRENT).await {
        Ok(d) if !d.is_empty() => d,
        _ => return not_one(" (it's empty or larger than 16 MB)"),
    };
    if data[0] != b'd' {
        return not_one("");
    }
    let name = paths::base_name(q.get("name").map_or("", |n| n));
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    let name = match safe.trim_matches(['.', '_']) {
        "" => "upload",
        n => n.trim_end_matches(".torrent"),
    };
    let dir = w.d.data_dir.join("uploads");
    let save = || {
        paths::create_private_dir(&dir)?;
        let path = dir.join(format!("{}-{name}.torrent", hex::encode(rand::random::<[u8; 4]>())));
        paths::write_private(&path, &data)?;
        std::io::Result::Ok(path)
    };
    let path = save().or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(json(json!({ "path": paths::to_string(&path) })))
}

/// Whether TorBox already has a torrent, so that it'd be ready at once.
async fn torbox_cached(State(w): This, Input(t): Input<Torrent>) -> Reply {
    let client = w.d.torbox().or_status(BAD_REQUEST)?;
    let hash = torrent_source(t.source.trim()).and_then(|s| torrent::info_hash_of(&s)).or_status(BAD_REQUEST)?;
    let cached = tokio::time::timeout(Duration::from_secs(15), client.cached(&hash)).await;
    let cached = cached.context("TorBox didn't answer").and_then(|r| r).or_status(BAD_GATEWAY)?;
    Ok(json(json!({ "cached": cached })))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NewConnection {
    name: String,
    url: String,
    username: String,
    password: String,
    insecure: bool,
}

async fn add_connection(State(w): This, Input(c): Input<NewConnection>) -> Reply {
    let (name, url) = (c.name.trim(), c.url.trim());
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(anyhow!("the name may contain only letters, digits, - and _")).or_status(BAD_REQUEST);
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(anyhow!("the address must start with http:// or https://")).or_status(BAD_REQUEST);
    }
    let c = Connection {
        name: name.into(),
        kind: Kind::WebDav,
        url: url.into(),
        username: c.username.trim().into(),
        password: c.password,
        insecure: c.insecure,
        created_at: Default::default(),
    };
    w.d.connections.add(c).or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(json(connections(&w.d)))
}

async fn remove_connection(State(w): This, Path(name): Path<String>) -> Reply {
    w.d.connections.remove(&name).or_status(NOT_FOUND)?;
    Ok(json(connections(&w.d)))
}

async fn webdav_list(State(w): This, Query(q): Params) -> Reply {
    let conn = w.d.connections.get(q.get("conn").map_or("", |c| c)).or_status(NOT_FOUND)?;
    let client = webdav::Client::connect(&conn).or_status(NOT_FOUND)?;
    let dir = q.get("path").filter(|p| !p.is_empty()).map_or("/", |p| p);
    let mut entries = client.list(dir).await.or_status(BAD_GATEWAY)?;
    entries.sort_by_cached_key(|e| (!e.is_dir, e.path.to_lowercase()));
    let entry = |e: &webdav::Entry| {
        let mut v = json!({ "path": e.path, "name": e.name(), "dir": e.is_dir, "size": e.size.unwrap_or(-1) });
        if let Some(t) = e.modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
            v["modified"] = t.as_secs().into();
        }
        v
    };
    Ok(json(json!({ "path": dir, "entries": entries.iter().map(entry).collect::<Vec<_>>() })))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Remote {
    conn: String,
    paths: Vec<String>,
    output: String,
}

async fn webdav_download(State(w): This, Input(r): Input<Remote>) -> Reply {
    w.d.connections.get(&r.conn).or_status(NOT_FOUND)?;
    let output = jobreq::output_path(r.output.trim(), "").or_status(BAD_REQUEST)?;
    let one = |p: &String| Request { source: webdav::join_source(&r.conn, p), output: output.clone(), ..Request::new(Cmd::AddWebDav) };
    let done = start_all(&w, r.paths.iter().map(one).collect()).await;
    Ok(json(json!({ "started": done.started, "failed": done.failed, "output": output })))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ShareForm {
    dir: String,
    host: String,
    port: i64,
    username: String,
    password: String,
    allow_write: bool,
    self_signed: bool,
    insecure_no_auth: bool,
}

async fn share(State(w): This, Input(s): Input<ShareForm>) -> Reply {
    let start = async {
        let cfg = fileserver::Config {
            root: jobreq::output_path(s.dir.trim(), "")?.into(),
            username: s.username.trim().into(),
            password: s.password,
            allow_write: s.allow_write,
            host: Some(s.host.trim()).filter(|h| !h.is_empty()).unwrap_or("0.0.0.0").into(),
            port: if s.port == 0 { 8080 } else { s.port.try_into().context("port must be between 0 and 65535")? },
            self_signed: s.self_signed,
            tls_files: None,
            insecure_no_auth: s.insecure_no_auth,
        };
        w.d.start_share(cfg).await
    };
    start.await.or_status(BAD_REQUEST)?;
    Ok(json(w.d.share_state()))
}

async fn unshare(State(w): This) -> HttpResponse {
    w.d.stop_share();
    json(json!({ "ok": true }))
}
