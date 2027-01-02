//! What the page can ask for. Everything that changes something goes
//! through [`Daemon::handle`], as the command line's requests do, so the
//! page can't do more than they can, or mean something else by it.

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Extension, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response as HttpResponse},
    routing::{delete, get, post, put},
};
use futures_util::StreamExt;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    Cmd, Daemon, Request, Response,
    files::{self, MAX_TORRENT},
    run::look_at_video,
};
use crate::{
    bin_it, browsers,
    connections::{Connection, Kind},
    fileserver, folders, format,
    httpserve::{self, Peer},
    jobreq,
    kinds::is_media,
    limiter, openwith, paths, qr, remote,
    reqhdr::{self, HeaderSet},
    series, show, social,
    store::{DEFAULT_WEBUI_PORT, JobOptions, JobStatus, JobType, Settings, Song},
    torrent::{self, Selection},
    urlname::{self, Playlist},
    version::VERSION,
    webdav,
    webui::{Broadcaster, Failure, Input, OpenRequest, OrStatus, Place, Reply, Source, body, json},
};

const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const BAD_GATEWAY: StatusCode = StatusCode::BAD_GATEWAY;
/// More files than this in one download are no use one by one in a browser's
/// list of downloads.
const MOST_SAVED: usize = 20;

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
        .route("/api/preview", post(preview))
        .route("/api/numbered", post(numbered))
        .route("/api/server/trust", post(trust))
        .route("/api/jobs", post(add_jobs))
        .route("/api/jobs/action", post(jobs_action))
        .route("/api/jobs/{id}/show", post(show))
        .route("/api/when-done", post(when_done))
        .route("/api/open-with", get(opens).post(open_with))
        .route("/api/torrent/kept", get(kept_torrent))
        .route("/api/jobs/{id}/files", get(playable_files))
        .route("/api/jobs/{id}/details", get(details))
        .route("/api/jobs/{id}/saves", get(save_list))
        .route("/api/jobs/{id}/save", get(save_file))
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
        .route("/api/folders", get(list_folders).post(make_folder))
        .route("/api/share", post(share).put(change_share).delete(unshare))
        .route("/api/share/qr", get(share_code))
        .route("/api/share/password", get(share_password))
        .merge(super::follow::routes(d.clone()))
        .merge(super::library::routes(d.clone()))
        .merge(super::room::routes(d.clone()))
        .merge(super::clean::routes(d.clone()))
        .merge(super::find::routes(d.clone()))
        .merge(super::usage::routes(d.clone()))
        .merge(super::sponsors::routes(d.clone()))
        .merge(super::telegram::routes(d.clone()))
        .merge(super::update::routes(d.clone()))
        .route("/api/proxy/try", post(try_proxy))
        .route("/api/jobs/{id}/unlock", post(unlock))
        .route("/api/passwords", post(add_passwords))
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
    wifi_only: bool,
    hours_on: bool,
    hours_from: i64,
    hours_to: i64,
    unpack: bool,
    unpack_clean: bool,
    sort: bool,
    sort_folders: BTreeMap<String, String>,
    /// Unset by a page from before there was a choice.
    follow_hours: Option<i64>,
    follow_auto: Option<bool>,
    download_dir: Option<String>,
    sign_in_with: Option<String>,
    site_gentle: Option<bool>,
    site_at_once: Option<i64>,
    site_gap: Option<i64>,
    site_hourly: Option<i64>,
    hours_days: Option<i64>,
    slow_on: Option<bool>,
    slow_from: Option<i64>,
    slow_to: Option<i64>,
    slow_days: Option<i64>,
    slow_rate: Option<String>,
    proxy_sites: Option<String>,
    min_free: Option<i64>,
    clean_on: Option<bool>,
    clean_days: Option<i64>,
    look_up_names: Option<bool>,
    save_lyrics: Option<bool>,
    sponsors: Option<String>,
    telegram_send: Option<String>,
    telegram_delete: Option<String>,
    /// These may hold a login: the page learns whether there is one, and
    /// sends another to change it, or "" to be rid of it.
    #[serde(skip_serializing)]
    archive_passwords: Option<String>,
    archive_passwords_set: bool,
    /// How many there are.
    archive_passwords_count: usize,
    #[serde(skip_serializing)]
    film_key: Option<String>,
    film_key_set: bool,
    #[serde(skip_serializing)]
    proxy: Option<String>,
    proxy_set: bool,
    /// Which one it is, without its login.
    proxy_shown: String,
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
            wifi_only: s.wifi_only,
            hours_on: s.hours_on,
            hours_from: s.hours_from,
            hours_to: s.hours_to,
            unpack: s.unpack,
            unpack_clean: s.unpack_clean,
            sort: s.sort,
            sort_folders: s.sort_folders,
            follow_hours: Some(s.follow_hours),
            follow_auto: Some(s.follow_auto),
            download_dir: Some(s.download_dir),
            sign_in_with: Some(s.sign_in_with),
            site_gentle: Some(s.site_gentle),
            site_at_once: Some(s.site_at_once),
            site_gap: Some(s.site_gap),
            site_hourly: Some(s.site_hourly),
            hours_days: Some(s.hours_days),
            slow_on: Some(s.slow_on),
            slow_from: Some(s.slow_from),
            slow_to: Some(s.slow_to),
            slow_days: Some(s.slow_days),
            slow_rate: Some(s.slow_rate),
            proxy_sites: Some(s.proxy_sites),
            min_free: Some(s.min_free),
            clean_on: Some(s.clean_on),
            clean_days: Some(s.clean_days),
            look_up_names: Some(s.look_up_names),
            save_lyrics: Some(s.save_lyrics),
            sponsors: Some(s.sponsors),
            telegram_send: Some(s.telegram_send),
            telegram_delete: Some(s.telegram_delete),
            archive_passwords_set: !s.archive_passwords.is_empty(),
            archive_passwords_count: super::arrive::passwords(&s.archive_passwords).len(),
            film_key_set: !s.film_key.is_empty(),
            proxy_set: !s.proxy.is_empty(),
            proxy_shown: crate::proxy::shown(&s.proxy),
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
        s.wifi_only = self.wifi_only;
        s.hours_on = self.hours_on;
        s.hours_from = self.hours_from;
        s.hours_to = self.hours_to;
        s.unpack = self.unpack;
        s.unpack_clean = self.unpack_clean;
        s.sort = self.sort;
        s.sort_folders = self.sort_folders;
        s.follow_hours = self.follow_hours.unwrap_or(s.follow_hours);
        s.follow_auto = self.follow_auto.unwrap_or(s.follow_auto);
        s.download_dir = self.download_dir.unwrap_or(s.download_dir);
        s.sign_in_with = self.sign_in_with.unwrap_or(s.sign_in_with);
        s.site_gentle = self.site_gentle.unwrap_or(s.site_gentle);
        s.site_at_once = self.site_at_once.unwrap_or(s.site_at_once);
        s.site_gap = self.site_gap.unwrap_or(s.site_gap);
        s.site_hourly = self.site_hourly.unwrap_or(s.site_hourly);
        s.hours_days = self.hours_days.unwrap_or(s.hours_days);
        s.slow_on = self.slow_on.unwrap_or(s.slow_on);
        s.slow_from = self.slow_from.unwrap_or(s.slow_from);
        s.slow_to = self.slow_to.unwrap_or(s.slow_to);
        s.slow_days = self.slow_days.unwrap_or(s.slow_days);
        s.slow_rate = self.slow_rate.unwrap_or(s.slow_rate);
        s.proxy = self.proxy.unwrap_or(s.proxy);
        s.proxy_sites = self.proxy_sites.unwrap_or(s.proxy_sites);
        s.archive_passwords = self.archive_passwords.unwrap_or(s.archive_passwords);
        s.min_free = self.min_free.unwrap_or(s.min_free);
        s.clean_on = self.clean_on.unwrap_or(s.clean_on);
        s.clean_days = self.clean_days.unwrap_or(s.clean_days);
        s.look_up_names = self.look_up_names.unwrap_or(s.look_up_names);
        s.save_lyrics = self.save_lyrics.unwrap_or(s.save_lyrics);
        s.sponsors = self.sponsors.unwrap_or(s.sponsors);
        s.telegram_send = self.telegram_send.unwrap_or(s.telegram_send);
        s.telegram_delete = self.telegram_delete.unwrap_or(s.telegram_delete);
        s.film_key = self.film_key.unwrap_or(s.film_key);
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

#[derive(Default, Deserialize)]
#[serde(default)]
struct TryProxy {
    /// Empty for the one in the settings.
    proxy: String,
    sites: String,
}

async fn try_proxy(State(w): This, Input(t): Input<TryProxy>) -> Reply {
    w.d.try_proxy(&t.proxy, &t.sites).await.or_status(BAD_GATEWAY)?;
    Ok(json(json!({ "ok": true })))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Unlock {
    password: String,
    remember: bool,
}

async fn unlock(State(w): This, Path(id): Path<String>, Input(u): Input<Unlock>) -> Reply {
    if u.password.is_empty() {
        return Err(anyhow!("type its password")).or_status(BAD_REQUEST);
    }
    w.d.unlock(&id, &u.password, u.remember).await.or_status(BAD_REQUEST)?;
    Ok(json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct Passwords {
    add: String,
}

/// More passwords for archives. The page doesn't know the ones there are, so
/// it can't send them all.
async fn add_passwords(State(w): This, Input(p): Input<Passwords>) -> Reply {
    let mut s = w.d.settings();
    let mut all = super::arrive::passwords(&s.archive_passwords);
    for new in super::arrive::passwords(&p.add) {
        if !all.contains(&new) {
            all.push(new);
        }
    }
    s.archive_passwords = all.join("\n");
    w.d.apply_settings(s).await.or_status(BAD_REQUEST)?;
    Ok(json(WebSettings::from(w.d.settings())))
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
async fn state(State(w): This, h: HeaderMap, peer: Option<Extension<Peer>>) -> HttpResponse {
    let presets = social::PRESETS.iter().map(|p| json!({ "name": p.name, "description": p.description, "format": p.format }));
    let home = w.d.downloads().unwrap_or_default();
    json(json!({
        "version": VERSION,
        "downloads": paths::to_string(&home),
        "usual_downloads": paths::to_string(&w.d.usual_downloads().unwrap_or_default()),
        "presets": presets.collect::<Vec<_>>(),
        "settings": WebSettings::from(w.d.settings()),
        "connections": connections(&w.d),
        "share": w.d.share_state(),
        "network": w.network,
        "lan": fileserver::reachable_ips(),
        "browsers": browsers::found(),
        "android": cfg!(target_os = "android"),
        "ios": paths::on_iphone(),
        "updates": super::update::possible(),
        "bin": if bin_it::has_one() { bin_it::NAME } else { "" },
        "shows": show::possible() && here(&h, peer),
    }))
}

/// The "new download" form.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct AddForm {
    /// "url", "social" or "torrent"; what the others don't use is ignored.
    #[serde(rename = "type")]
    pub kind: String,
    /// Nobody chose that: the links decide, by what's behind them.
    pub auto: bool,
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
    /// Not the list that a video is in. Without it each link tells.
    pub single: Option<bool>,
    /// What the page was told one link leads to, so that it needn't be
    /// found out again.
    pub title: String,
    pub torrent_files: String,
    pub seed_ratio: f64,
    pub seed_time: String,
    /// "torbox", "p2p", or "" for whichever the settings say.
    pub via: String,
    /// TorBox is to have it, and nothing of it comes here.
    pub torbox_only: bool,
    /// When to start: a time, only over Wi-Fi, or whatever the settings say.
    pub start_at: i64,
    pub wifi: bool,
    pub now: bool,
    /// Whether it goes to Telegram, or nothing for what the settings say.
    pub to_telegram: Option<bool>,
    /// Only this part of a video, from and to in seconds.
    pub part: Option<[f64; 2]>,
    /// What to write into a song.
    pub song: Option<Song>,
    /// The pictures of a post, and which of them, counted from 1.
    pub pictures: bool,
    pub chosen: Vec<usize>,
    /// Those of the links that stand for several: see [`series`].
    pub numbered: Vec<String>,
    /// The link is to a folder on an FTP or SFTP server, and these of its
    /// files are wanted.
    pub pick: Vec<String>,
}

impl Daemon {
    /// What a form asks for, saved where downloads go if it doesn't say.
    pub(super) async fn requests(&self, mut form: AddForm) -> Result<Vec<Request>> {
        if form.output.trim().is_empty() {
            form.output = jobreq::into_folder(&self.downloads()?);
        }
        if !form.numbered.is_empty() {
            let one = |l: &String| if form.numbered.contains(l) { series::links(l) } else { Ok(None) };
            let all = form.links.iter().map(|l| Ok(one(l)?.unwrap_or_else(|| vec![l.clone()])));
            form.links = all.collect::<Result<Vec<_>>>()?.concat();
        }
        let is_folder = |l: &String| remote::is_folder(l.trim()) || (!form.pick.is_empty() && remote::is(l.trim()));
        let (folders, links): (Vec<_>, Vec<_>) = std::mem::take(&mut form.links).into_iter().partition(is_folder);
        let mut all = vec![];
        for link in &folders {
            all.extend(self.in_folder(link.trim(), &form).await?);
        }
        if folders.is_empty() || !links.is_empty() {
            form.links = links;
            all.extend(form.requests().await?);
        }
        Ok(all)
    }

    /// One request for each file in a folder on an FTP or SFTP server.
    async fn in_folder(&self, link: &str, form: &AddForm) -> Result<Vec<Request>> {
        let files = if form.pick.is_empty() { remote::files(link, &self.keys).await? } else { form.pick.clone() };
        let one =
            AddForm { kind: "url".into(), auto: false, links: vec![link.into()], title: "-".into(), sha256: String::new(), ..form.clone() };
        let like = one.requests().await?.remove(0);
        let each = |(source, output)| Request { source, output, ..like.clone() };
        Ok(jobreq::from_folder(link, &files, &form.output)?.into_iter().map(each).collect())
    }
}

impl AddForm {
    /// One request per link, with outputs as the command line picks them.
    pub(super) async fn requests(self) -> Result<Vec<Request>> {
        let (start_at, wifi, now, telegram) = (self.start_at.max(0), self.wifi, self.now, self.to_telegram);
        let mut all = if self.auto { self.sorted_out().await? } else { self.what().await? };
        for r in &mut all {
            (r.options.start_at, r.options.wifi, r.options.now) = (start_at, wifi, now);
            r.options.to_telegram = telegram;
        }
        Ok(all)
    }

    /// Has what's behind each link say whether it's a file or a video. For
    /// most, their address has said so already.
    async fn sorted_out(mut self) -> Result<Vec<Request>> {
        if !matches!(self.kind.as_str(), "url" | "social") || !self.sha256.trim().is_empty() {
            return self.what().await;
        }
        let (_, set) = self.headers()?;
        let links = std::mem::take(&mut self.links);
        let asked: Vec<_> = links.iter().map(|l| Playlist::of(l.trim(), Some(&set))).collect();
        let found: Vec<_> = futures_util::stream::iter(asked).buffered(8).collect().await;
        let (mut files, mut videos) = (vec![], vec![]);
        for (link, is) in links.into_iter().zip(found) {
            match is {
                Some(Playlist::Channels) => return Err(urlname::is_channels(link.trim())),
                Some(Playlist::Video) => videos.push(link),
                None if self.kind == "social" && Playlist::guess(link.trim()).is_none() => videos.push(link),
                None => files.push(link),
            }
        }
        let mut all = vec![];
        if !files.iter().all(|l| l.trim().is_empty()) || videos.is_empty() {
            let form = Self { links: files, kind: "url".into(), ..self.clone() };
            for r in form.what().await? {
                // Only its server could say what it is.
                match Some(&r).filter(|r| urlname::names_playlist(&r.output) && Playlist::guess(&r.source).is_none()) {
                    Some(r) => match Playlist::ask(&r.source, Some(&set)).await.unwrap_or_default() {
                        Some(Playlist::Channels) => return Err(urlname::is_channels(&r.source)),
                        Some(Playlist::Video) => videos.push(r.source.clone()),
                        None => all.push(r.clone()),
                    },
                    None => all.push(r),
                }
            }
        }
        if !videos.is_empty() {
            if self.kind == "url" {
                // What its server calls it is the playlist's name.
                (self.title, self.output) = (String::new(), jobreq::video_dir(self.output.trim())?);
            }
            all.extend(Self { links: videos, kind: "social".into(), ..self }.what().await?);
        }
        Ok(all)
    }

    async fn what(self) -> Result<Vec<Request>> {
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
                let names = if links.len() == 1 && (jobreq::names_file(output) || !self.title.is_empty()) {
                    vec![paths::usable(&paths::base_name(&self.title))]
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
                let alone = if self.pictures { Some(true) } else { self.single };
                if self.pictures {
                    (options.pictures, options.chosen) = (true, self.chosen);
                } else if links.len() == 1 {
                    options.part = self.part;
                    options.song = self.song.filter(|s| *s != Song::default());
                }
                if links.len() == 1 {
                    options.title = format::truncate(self.title.trim(), 200);
                }
                let output = jobreq::output_path(output, "")?;
                folders::prepare(std::path::Path::new(&output))?;
                let outputs = vec![output; links.len()];
                let mut all = each(links, outputs, Request { format, ..like(Cmd::AddSocial, options) });
                for r in &mut all {
                    r.options.single = alone.unwrap_or_else(|| social::is_for_one(&r.source));
                }
                Ok(all)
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
                    torbox_only: self.torbox_only,
                    ..Default::default()
                };
                let outputs = vec![jobreq::output_path(output, "")?; links.len()];
                let links = links.iter().map(|l| jobreq::torrent_source(l)).collect::<Result<_>>()?;
                Ok(each(links, outputs, like(Cmd::AddTorrent, options)))
            }
            other => bail!("unknown download type {other:?}"),
        }
    }

    pub(super) fn headers(&self) -> Result<(JobOptions, HeaderSet)> {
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

/// Answers with what a link leads to, before it's downloaded.
async fn preview(State(w): This, Input(form): Input<AddForm>) -> Reply {
    let link = form.links.first().map_or("", |l| l.trim());
    if remote::is(link) {
        return on_server(&w.d, link).await.or_status(BAD_GATEWAY);
    }
    if !jobreq::is_web(link) {
        return Err(anyhow!("that doesn't look like a web link")).or_status(BAD_REQUEST);
    }
    let (mut options, set) = form.headers().or_status(BAD_REQUEST)?;
    // By its address it may be a playlist, which only its server can tell.
    let url = form.kind == "url" || (form.auto && form.kind == "social" && Playlist::guess(link).is_some());
    if url {
        return Ok(json(urlname::look(link, Some(&set)).await.or_status(BAD_GATEWAY)?));
    }
    options.cookies_from_browser = form.cookies_from_browser.trim().into();
    options.single = form.single.unwrap_or_else(|| social::is_for_one(link));
    Ok(json(look_at_video(link, &w.d.signed_in(&options), true).await.or_status(BAD_GATEWAY)?))
}

/// The same of one to an FTP or SFTP server. What can be put right on the
/// page isn't an error.
async fn on_server(d: &Daemon, link: &str) -> Result<HttpResponse> {
    let name = remote::name(link);
    Ok(json(match remote::look(link, &d.keys).await {
        Ok(remote::Look::File(size)) => json!({ "name": name, "size": size }),
        Ok(remote::Look::Folder(files, more)) => {
            let size: i64 = files.iter().map(|f| f.size.max(0)).sum();
            json!({ "name": name, "size": size, "folder": files, "more": more })
        }
        Err(e) => match (e.downcast_ref::<remote::NeedsLogin>(), e.downcast_ref::<remote::NewKey>()) {
            (Some(n), _) => json!({ "name": name, "size": -1, "login": e.to_string(), "wrong": n.wrong }),
            (_, Some(_)) => json!({ "name": name, "size": -1, "new_key": e.to_string() }),
            _ => return Err(e),
        },
    }))
}

#[derive(Deserialize)]
struct Linked {
    link: String,
}

/// The user says that a server's other key is fine.
async fn trust(State(w): This, Input(l): Input<Linked>) -> Reply {
    w.ask(Request { source: l.link, ..Request::new(Cmd::TrustServer) }).await.or_status(BAD_REQUEST)?;
    Ok(json(json!({ "ok": true })))
}

/// How many links one with a range in it stands for, and the first and the
/// last of them.
async fn numbered(Input(l): Input<Linked>) -> Reply {
    let all = series::links(&l.link).or_status(BAD_REQUEST)?.unwrap_or_default();
    Ok(json(json!({ "count": all.len(), "first": all.first(), "second": all.get(1), "last": all.last() })))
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
        let source = remote::shown(&req.source);
        match w.ask(req).await.map(|r| r.job.map(|v| v.job)) {
            Ok(Some(j)) if j.status == JobStatus::Failed => out.failed.push(Failed { source, error: j.error_msg }),
            Ok(j) => out.started.extend(j.map(|j| j.id)),
            Err(e) => out.failed.push(Failed { source, error: format!("{e:#}") }),
        }
    }
    out
}

async fn add_jobs(State(w): This, Input(form): Input<AddForm>) -> Reply {
    let reqs = w.d.requests(form).await.or_status(BAD_REQUEST)?;
    Ok(json(start_all(&w, reqs).await))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Action {
    ids: Vec<String>,
    action: String,
    purge: bool,
    /// Which of them to delete from the TorBox account too.
    from_torbox: Vec<String>,
    /// The user was asked about what an earlier try answered with.
    sure: bool,
    /// The new name, the new link, or which one to go before.
    to: String,
}

async fn jobs_action(State(w): This, Input(a): Input<Action>) -> Reply {
    let cmd = match a.action.as_str() {
        "pause" => Cmd::Pause,
        "resume" => Cmd::Resume,
        "retry" => Cmd::Retry,
        "cancel" => Cmd::Cancel,
        "remove" => Cmd::Remove,
        "download-here" => Cmd::DownloadHere,
        "seen" => Cmd::Seen,
        "rename" => Cmd::Rename,
        "move" => Cmd::Move,
        "new-link" => Cmd::NewLink,
        "trust-server" => Cmd::TrustServer,
        "retry-refused" => {
            let r = w.ask(Request::new(Cmd::RetryRefused)).await.or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
            return Ok(json(json!({ "ok": r.jobs.len(), "failed": [] })));
        }
        "seen-all" => {
            let n = w.d.seen_all().or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
            return Ok(json(json!({ "ok": n, "failed": [] })));
        }
        "pause-all" | "resume-all" => {
            let cmd = if a.action == "pause-all" { Cmd::PauseAll } else { Cmd::ResumeAll };
            let r = w.ask(Request::new(cmd)).await.or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
            return Ok(json(json!({ "ok": 0, "failed": [], "note": r.note })));
        }
        "retry-missing" => {
            let mut failed = vec![];
            for id in &a.ids {
                if let Err(e) = w.d.retry_missing(id) {
                    failed.push(json!({ "source": id, "error": e.to_string() }));
                }
            }
            return Ok(json(json!({ "ok": a.ids.len() - failed.len(), "failed": failed })));
        }
        other => return Err(anyhow!("unknown action {other:?}")).or_status(BAD_REQUEST),
    };
    let (mut ok, mut failed) = (0, vec![]);
    for id in a.ids {
        let req = Request {
            purge: a.purge && cmd == Cmd::Remove,
            from_torbox: a.from_torbox.contains(&id),
            sure: a.sure,
            source: a.to.clone(),
            ..Request::job(cmd, &id)
        };
        match w.d.handle(req).await {
            r if r.ok => ok += 1,
            r => failed.push(json!({ "source": id, "error": r.error, "ask": r.ask })),
        }
    }
    Ok(json(json!({ "ok": ok, "failed": failed })))
}

/// Whether the page is open on the computer godl runs on. What comes
/// through something else on it, such as a tunnel, has another name.
fn here(h: &HeaderMap, peer: Option<Extension<Peer>>) -> bool {
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let name = host.rsplit_once(':').filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit())).map_or(host, |(n, _)| n);
    let passed_on = ["x-forwarded-for", "forwarded", "x-real-ip"].iter().any(|n| h.contains_key(*n));
    !passed_on && ["127.0.0.1", "localhost", "[::1]"].contains(&name) && peer.is_some_and(|Extension(p)| p.0.to_canonical().is_loopback())
}

/// Shows a job's file in the file manager.
async fn show(State(w): This, Path(id): Path<String>, h: HeaderMap, peer: Option<Extension<Peer>>) -> Reply {
    if !here(&h, peer) {
        return Err(anyhow!("that only works on the computer godl runs on")).or_status(StatusCode::FORBIDDEN);
    }
    let job = w.d.job(&id).or_status(NOT_FOUND)?;
    tokio::task::spawn_blocking(move || show::job(&job)).await.map_err(Into::into).flatten().or_status(BAD_REQUEST)?;
    Ok(json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct Choose {
    what: String,
}

async fn when_done(State(w): This, Input(c): Input<Choose>) -> Reply {
    let r = w.ask(Request { source: c.what, ..Request::new(Cmd::WhenDone) }).await.or_status(BAD_REQUEST)?;
    Ok(json(r.when_done))
}

/// Whether magnet links and .torrent files open in godl on this computer.
async fn opens(h: HeaderMap, peer: Option<Extension<Peer>>) -> Reply {
    if !here(&h, peer) {
        return Ok(json(openwith::Who::default()));
    }
    Ok(json(tokio::task::spawn_blocking(openwith::who).await.unwrap_or_default()))
}

#[derive(Deserialize)]
struct OpenWith {
    on: bool,
    /// Another program had them, and the user knows.
    #[serde(default)]
    sure: bool,
}

async fn open_with(h: HeaderMap, peer: Option<Extension<Peer>>, Input(o): Input<OpenWith>) -> Reply {
    if !here(&h, peer) {
        return Err(anyhow!("that only works on the computer godl runs on")).or_status(StatusCode::FORBIDDEN);
    }
    let change = move || -> Result<_> {
        let other = openwith::who().other;
        if o.on && !o.sure && !other.is_empty() {
            return Ok(json!({ "ask": other }));
        }
        if o.on {
            openwith::turn_on()?
        } else {
            openwith::turn_off()?
        }
        Ok(serde_json::to_value(openwith::who())?)
    };
    Ok(json(tokio::task::spawn_blocking(change).await.map_err(Into::into).flatten().or_status(BAD_REQUEST)?))
}

/// Where the .torrent is that "godl open" was given.
async fn kept_torrent(State(w): This, Query(q): Params) -> Reply {
    let path = w.d.kept_torrent(q.get("name").map_or("", |n| n)).or_status(NOT_FOUND)?;
    Ok(json(json!({ "path": path })))
}

/// A file of a job that the player can be pointed at.
#[derive(Clone, Serialize)]
pub(super) struct Playable {
    /// What the page sends back to play it: the same while a torrent is
    /// being downloaded and once it has finished.
    pub(super) name: String,
    size: i64,
    #[serde(skip)]
    from: Origin,
}

impl Playable {
    /// Where it is, if it's all here.
    pub(super) fn path(&self) -> Option<&std::path::Path> {
        if let Origin::Disk(p) = &self.from { Some(p) } else { None }
    }
}

#[derive(Clone)]
enum Origin {
    /// A running torrent, by the file's place in it.
    Torrent(usize),
    Disk(PathBuf),
}

fn by_name(mut files: Vec<Playable>) -> Vec<Playable> {
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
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
    pub(super) async fn playable(self: &Arc<Self>, id: &str) -> Result<Vec<Playable>> {
        let job = self.job(id)?;
        if job.options.torbox_only {
            bail!("it's only in your TorBox account; download it here first");
        }
        if !job.status.finished() {
            if job.kind != JobType::Torrent {
                bail!("this download hasn't finished yet — it can be played once it has");
            }
            let (_, files) = self.stream_torrent(id, None).await?;
            // Named as they'll be once it has finished, folder and all.
            let folder = job.resolved_paths.first().filter(|top| files.iter().any(|f| paths::usable(&f.path) != **top));
            let name = |f: &str| folder.map_or_else(|| paths::usable(f), |top| format!("{top}/{}", paths::usable(f)));
            let chosen = files.iter().filter(|f| !f.skipped);
            let chosen = chosen.map(|f| Playable { name: name(&f.path), size: f.length, from: Origin::Torrent(f.index) });
            return Ok(by_name(chosen.collect()));
        }
        let mut found = vec![];
        for root in files::roots(&job) {
            let mut inside = vec![];
            files::walk(&root, &mut inside);
            found.extend(inside.into_iter().map(|(path, size)| Playable {
                name: files::name_in(&job, &root, &path),
                size,
                from: Origin::Disk(path),
            }));
        }
        if found.is_empty() {
            bail!("the downloaded file is no longer where godl saved it");
        }
        // A playlist's songs are in its order already.
        let listed = job.options.folder.as_ref().is_some_and(|f| f.digits == 0);
        Ok(if listed { found } else { by_name(found) })
    }

    /// What the player's "this job" or "that file on this server" means.
    pub(super) async fn resolve_media(self: &Arc<Self>, req: OpenRequest) -> Result<Source> {
        let base = |p: &str| p.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_string();
        match req.kind.as_str() {
            "job" => {
                let files = self.playable(&req.job).await?;
                let options = self.seen(&req.job)?.options;
                let last = || files.iter().find(|f| options.watched.last().is_some_and(|w| w.file == f.name)).cloned();
                let file = match req.file.as_str() {
                    // The one last watched, or else the main one: the
                    // first of the largest, or of an album.
                    "" if options.folder.is_some() => {
                        last().or_else(|| media(files).into_iter().next()).context("that job has no files")?
                    }
                    "" => last().or_else(|| media(files).into_iter().rev().max_by_key(|f| f.size)).context("that job has no files")?,
                    name => files.into_iter().find(|f| f.name == name).with_context(|| format!("that job has no file {name:?}"))?,
                };
                let src = match file.from {
                    Origin::Disk(p) => Source::file(base(&file.name), p),
                    Origin::Torrent(n) => Source::url(base(&file.name), self.stream_torrent(&req.job, Some(n)).await?.0),
                };
                let at = options.left_at(&file.name).unwrap_or_default();
                Ok(Source { place: Some(Place { job: req.job, file: file.name, at }), ..src })
            }
            "webdav" => {
                let conn = self.connections.get(&req.conn)?;
                let client = webdav::Client::connect(&conn)?;
                let url = client.url_for(&req.path).to_string();
                Ok(Source { auth: client.auth_header(), insecure: conn.insecure, ..Source::url(base(&req.path), url) })
            }
            "channel" => self.tv.source(req.channel, req.hls),
            other => bail!("unknown thing to play: {other:?}"),
        }
    }
}

async fn playable_files(State(w): This, Path(id): Path<String>) -> Reply {
    let files = w.d.playable(&id).await.or_status(StatusCode::CONFLICT)?;
    let listed = w.d.job(&id).is_ok_and(|j| j.options.folder.is_some());
    let files = json!({ "files": media(files) });
    Ok(json(if listed { json!({ "files": files["files"], "listed": true }) } else { files }))
}

/// What a browser that started a download saves of it: an archive as it is
/// rather than what came out of it.
async fn saves(d: &Arc<Daemon>, id: &str) -> Result<Vec<Playable>> {
    let job = d.job(id)?;
    if !job.status.finished() {
        return Ok(vec![]);
    }
    let files = d.playable(id).await?;
    let unpacked = |f: &Playable| matches!(&f.from, Origin::Disk(p) if job.options.unpacked.iter().any(|u| p.starts_with(u)));
    let own: Vec<_> = files.iter().filter(|f| !unpacked(f)).cloned().collect();
    Ok(if own.is_empty() { files } else { own })
}

async fn save_list(State(w): This, Path(id): Path<String>) -> Reply {
    let job = w.d.job(&id).or_status(NOT_FOUND)?;
    let ready = job.status.finished() && !job.options.torbox_only;
    // Moved away or deleted since, there's nothing to save.
    let files = saves(&w.d, &id).await.unwrap_or_default();
    let all: Vec<_> = files.iter().take(MOST_SAVED).collect();
    Ok(json(json!({ "ready": ready, "count": files.len(), "files": all })))
}

/// One of those, for the browser to keep as a file of its own, or with
/// `all` every one of them, as a zip if they're several.
async fn save_file(State(w): This, Path(id): Path<String>, Query(q): Params, method: Method, headers: HeaderMap) -> Reply {
    let mut files = saves(&w.d, &id).await.or_status(NOT_FOUND)?;
    if q.contains_key("all") && files.len() > 1 {
        let name = w.d.job(&id).or_status(NOT_FOUND)?.name();
        if method == Method::HEAD {
            return Ok([(header::CONTENT_TYPE, "application/zip")].into_response());
        }
        let on_disk = files.into_iter().filter_map(|f| if let Origin::Disk(p) = f.from { Some((f.name, p)) } else { None });
        return Ok(fileserver::zip_of(name.strip_suffix(".zip").unwrap_or(&name), on_disk.collect()));
    }
    let name = if q.contains_key("all") { files.first().map(|f| f.name.clone()) } else { q.get("file").cloned() }.unwrap_or_default();
    let found = files.iter().position(|f| f.name == name).map(|i| files.swap_remove(i));
    let Some(Playable { from: Origin::Disk(path), .. }) = found else {
        return Err(anyhow!("that file isn't there any more")).or_status(NOT_FOUND);
    };
    let mut r = httpserve::file(&method, &headers, &path).await;
    let base = utf8_percent_encode(name.rsplit('/').next().unwrap_or_default(), NON_ALPHANUMERIC);
    let how = format!("attachment; filename*=UTF-8''{base}").parse().expect("ASCII");
    r.headers_mut().insert(header::CONTENT_DISPOSITION, how);
    Ok(r)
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

impl Torrent {
    async fn open(&self, w: &Web) -> Result<String> {
        w.d.local_torrent(jobreq::torrent_source(self.source.trim())?).await
    }
}

async fn torrent_files(State(w): This, Input(t): Input<Torrent>) -> Reply {
    if t.source.trim().is_empty() {
        return Err(anyhow!("paste a magnet link or a .torrent path first")).or_status(BAD_REQUEST);
    }
    let source = t.open(&w).await.or_status(BAD_REQUEST)?;
    let r = w.ask(Request { source: source.clone(), ..Request::new(Cmd::TorrentFiles) }).await.or_status(BAD_GATEWAY)?;
    Ok(json(json!({ "name": r.name, "files": r.files, "source": source })))
}

/// Keeps a .torrent the browser sent, and answers with the path to add it
/// by. A phone has no path on this machine to type.
async fn torrent_upload(State(w): This, Query(q): Params, sent: Body) -> Reply {
    let Ok(data) = body(sent, MAX_TORRENT).await else {
        return Err(anyhow!("that's too large for a .torrent file")).or_status(BAD_REQUEST);
    };
    let path = w.d.keep_torrent(q.get("name").map_or("", |n| n), &data).or_status(BAD_REQUEST)?;
    Ok(json(json!({ "path": path })))
}

/// Whether TorBox already has a torrent, so that it'd be ready at once.
async fn torbox_cached(State(w): This, Input(t): Input<Torrent>) -> Reply {
    let client = w.d.torbox().or_status(BAD_REQUEST)?;
    let hash = t.open(&w).await.and_then(|s| torrent::info_hash_of(&s)).or_status(BAD_REQUEST)?;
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
    let output = w.d.folder(&r.output).or_status(BAD_REQUEST)?;
    let one = |p: &String| Request { source: webdav::join_source(&r.conn, p), output: output.clone(), ..Request::new(Cmd::AddWebDav) };
    let done = start_all(&w, r.paths.iter().map(one).collect()).await;
    Ok(json(json!({ "started": done.started, "failed": done.failed, "output": output })))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ShareForm {
    dir: String,
    /// It's fine for that to be a whole drive, or the home folder.
    whole: bool,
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
            root: w.d.folder(&s.dir)?.into(),
            private: w.d.folders.private(),
            whole: s.whole,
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
    start.await.map_err(of_folder)?;
    Ok(json(w.d.share_state()))
}

/// What's left out stays as it is.
#[derive(Default, Deserialize)]
#[serde(default)]
struct ShareChange {
    allow_write: Option<bool>,
    dir: Option<String>,
    whole: bool,
}

async fn change_share(State(w): This, Input(c): Input<ShareChange>) -> Reply {
    let dir = c.dir.map(|d| w.d.folder(&d)).transpose().or_status(BAD_REQUEST)?;
    let change = |s: &fileserver::Share| {
        let before = s.allows_write();
        // At no time may others change a folder they weren't meant to.
        if c.allow_write == Some(false) {
            s.allow_write(false);
        }
        if let Some(dir) = &dir {
            s.set_root(std::path::Path::new(dir), c.whole).inspect_err(|_| s.allow_write(before))?;
        }
        s.allow_write(c.allow_write.unwrap_or(before));
        anyhow::Ok(())
    };
    w.d.of_share(change).or_status(NOT_FOUND)?.map_err(of_folder)?;
    Ok(json(w.d.share_state()))
}

/// What's wrong with a folder, as the page tells it apart: 409 is for one
/// that needs to be confirmed.
fn of_folder(e: anyhow::Error) -> Failure {
    let status = match e.downcast_ref() {
        Some(folders::Shut::Gone(_)) => NOT_FOUND,
        Some(folders::Shut::Denied(_)) => StatusCode::FORBIDDEN,
        _ if e.is::<folders::Whole>() => StatusCode::CONFLICT,
        _ => BAD_REQUEST,
    };
    Failure(status, e)
}

impl Daemon {
    /// A folder as the page gives it. Empty is where downloads go.
    fn folder(&self, dir: &str) -> Result<String> {
        match dir.trim() {
            "" => Ok(paths::to_string(&self.downloads()?)),
            dir => jobreq::output_path(dir, ""),
        }
    }
}

/// What's on this computer is for the page alone: a browser says when it's
/// another website that asks, or an extension.
fn only_the_page(h: &HeaderMap, uri: &Uri) -> Reply<()> {
    let of = |name| h.get(name).and_then(|v| v.to_str().ok());
    let own = |o: &str| o.split_once("://").is_some_and(|(_, o)| o == httpserve::host(uri, h));
    if of(header::ORIGIN).is_none_or(own) && !matches!(of(SEC_FETCH_SITE), Some("cross-site" | "same-site")) {
        return Ok(());
    }
    Err(anyhow!("only godl’s own page may look through folders")).or_status(StatusCode::FORBIDDEN)
}

const SEC_FETCH_SITE: header::HeaderName = header::HeaderName::from_static("sec-fetch-site");

async fn list_folders(State(w): This, uri: Uri, h: HeaderMap, Query(q): Params) -> Reply {
    only_the_page(&h, &uri)?;
    let path = q.get("path").cloned().unwrap_or_default();
    look(move || w.d.folders.list(&path)).await
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NewFolder {
    parent: String,
    name: String,
}

async fn make_folder(State(w): This, uri: Uri, h: HeaderMap, Input(n): Input<NewFolder>) -> Reply {
    only_the_page(&h, &uri)?;
    look(move || w.d.folders.make(&n.parent, &n.name)).await
}

/// Waits for a disk that may be asleep, but for nothing else.
async fn look(f: impl FnOnce() -> Result<folders::Listing> + Send + 'static) -> Reply {
    let found = tokio::task::spawn_blocking(f).await.or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(json(found.map_err(of_folder)?))
}

/// A picture of the shared folder's address for another phone's camera:
/// `i` says which of its addresses.
async fn share_code(State(w): This, Query(q): Params) -> Reply {
    let i: usize = q.get("i").and_then(|i| i.parse().ok()).unwrap_or_default();
    let link = w.d.of_share(|s| s.urls().get(i).map(|u| s.link(u))).or_status(NOT_FOUND)?;
    let svg = link.and_then(|l| qr::svg(&l)).context("no such address").or_status(NOT_FOUND)?;
    Ok(([(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "no-store")], svg).into_response())
}

/// For the page to show when it's asked to.
async fn share_password(State(w): This) -> Reply {
    let password = w.d.of_share(|s| s.password.clone()).or_status(NOT_FOUND)?;
    Ok(json(json!({ "password": password })))
}

async fn unshare(State(w): This) -> HttpResponse {
    w.d.stop_share();
    json(json!({ "ok": true }))
}
