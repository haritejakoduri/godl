//! The browser interface and the folder it can share. Both exist only
//! while switched on: until then there's no listener and no timer.

use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use axum::{Router, http::header, routing::get};
use serde::Serialize;

use super::{Daemon, SNAPSHOT_INTERVAL, queue::UNPACKING, webapi};
use crate::{
    fileserver::{self, Share},
    guide, httpserve, paths,
    refusal::{self, Refused},
    store::{DEFAULT_WEBUI_PORT, Job, JobStatus, JobType, SendState, Settings, Watched},
    webcert,
    webui::{self, Auth, Broadcaster, Player},
};

/// What a request gets to finish once the interface is switched off. It
/// may well be the one that asked for that. The live feeds never finish.
const GRACE: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct Web {
    server: tokio::sync::Mutex<Option<WebServer>>,
    share: Mutex<Option<Share>>,
    /// How much room there was on the disk, and when.
    pub room: Mutex<Option<(std::time::Instant, i64, i64)>>,
    /// What answers the terminal, once it has asked: see `inside`. It holds
    /// on to the daemon, so it's let go of in the end.
    pub inside: Mutex<Option<Router>>,
}

struct WebServer {
    key: Key,
    server: httpserve::Server,
    /// For the browser button, once the page is open to others too.
    button: Option<httpserve::Server>,
}

/// All that a server is started with. A settings change that leaves this
/// alone leaves the server alone.
#[derive(Clone, PartialEq)]
struct Key {
    port: u16,
    network: bool,
    https: bool,
    username: String,
    password: String,
}

impl Key {
    fn of(s: &Settings) -> Result<Self> {
        let port = if s.webui_port == 0 { DEFAULT_WEBUI_PORT } else { s.webui_port };
        let port = port.try_into().context("web interface port must be between 1 and 65535")?;
        let (username, password) = if s.webui_network { (&s.webui_username, &s.webui_password) } else { (&String::new(), &String::new()) };
        // Loopback needs no encryption, and browsers trust it as it is.
        let https = s.webui_network && s.webui_https;
        Ok(Self { port, network: s.webui_network, https, username: username.clone(), password: password.clone() })
    }
}

/// Refuses what wouldn't start, or would be unsafe to. The page can
/// download to any folder and delete files.
pub(super) fn validate(s: &Settings) -> Result<()> {
    Key::of(s)?;
    if s.webui_network && (s.webui_username.is_empty() || s.webui_password.is_empty()) {
        bail!(
            "opening the web interface to other devices needs a username and a password — anyone who could reach it could otherwise start and delete downloads"
        );
    }
    Ok(())
}

#[derive(Serialize)]
pub(super) struct ShareState {
    root: String,
    urls: Vec<String>,
    allow_write: bool,
    username: String,
    /// Whether it takes a password.
    protected: bool,
    tls: bool,
}

/// A job as the page shows it, and no more: its headers and cookies can
/// hold logins.
#[derive(Serialize)]
struct WebJob {
    id: String,
    /// Sponsor parts can be looked up for it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    sponsors: bool,
    #[serde(rename = "type")]
    kind: JobType,
    status: JobStatus,
    source: String,
    output: String,
    /// Of a torrent or video, once it's known. The others' show in their
    /// source and output.
    #[serde(skip_serializing_if = "String::is_empty")]
    name: String,
    done: i64,
    total: i64,
    speed: f64,
    eta: i64,
    #[serde(skip_serializing_if = "zero")]
    upload: f64,
    #[serde(skip_serializing_if = "zero")]
    ratio: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
    /// Why, if it's one of those that godl has words for.
    #[serde(skip_serializing_if = "String::is_empty")]
    why: String,
    /// Its site refused: "bot" or "account".
    #[serde(skip_serializing_if = "Option::is_none")]
    refused: Option<Refused>,
    /// The same in full, that site's name and its own words.
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal: Option<[String; 3]>,
    created: i64,
    /// "torbox" for a torrent fetched through it.
    #[serde(skip_serializing_if = "String::is_empty")]
    via: String,
    /// It's only stored there.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    torbox_only: bool,
    /// It stays there, whatever happens here.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    torbox_stays: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    phase: String,
    /// Seconds until it's tried again.
    #[serde(skip_serializing_if = "none")]
    retry: u64,
    /// How many files it came to, once it's here.
    #[serde(skip_serializing_if = "none")]
    files: u64,
    /// When it was all here, in Unix time.
    #[serde(skip_serializing_if = "none")]
    ended: u64,
    /// Here, and not opened yet.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    fresh: bool,
    /// The film last watched and not to its end.
    #[serde(skip_serializing_if = "Option::is_none")]
    watched: Option<Watched>,
    /// The channel it's a new video of.
    #[serde(skip_serializing_if = "String::is_empty")]
    from: String,
    /// Paused along with that channel.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    held: bool,
    /// When it's due, in Unix time, or -1 once there's Wi-Fi.
    #[serde(skip_serializing_if = "naught")]
    due: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    note: String,
    /// Only the sound of a video or a list.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    sound: bool,
    /// The folder in its output that its songs are in.
    #[serde(skip_serializing_if = "String::is_empty")]
    folder: String,
    /// How many of a list couldn't be had.
    #[serde(skip_serializing_if = "none")]
    missing: u64,
    /// It's in a folder, and its archive may be gone.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unpacked: bool,
    /// Its place among those that wait, the lowest first; 0 goes by age.
    #[serde(skip_serializing_if = "no_turn")]
    turn: i64,
    /// What it's to be called once it's here.
    #[serde(skip_serializing_if = "String::is_empty")]
    rename: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    telegram: Option<InTelegram>,
}

/// What becomes of one that goes to Telegram.
#[derive(Serialize)]
struct InTelegram {
    /// "waiting", "sending", "sent" or "failed".
    state: &'static str,
    #[serde(flatten)]
    at: super::telegram::Progress,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

fn in_telegram(v: &mut super::JobView) -> Option<InTelegram> {
    let s = v.job.options.telegram.take()?;
    let state = match s.state {
        SendState::Waiting if v.sending.is_some() => "sending",
        SendState::Waiting => "waiting",
        SendState::Sent => "sent",
        SendState::Failed => "failed",
    };
    Some(InTelegram { state, at: v.sending.unwrap_or_default(), error: s.error })
}

fn no_turn(n: &i64) -> bool {
    *n == 0
}

fn zero(n: &f64) -> bool {
    *n == 0.0
}

fn naught(n: &i64) -> bool {
    *n == 0
}

fn none(n: &u64) -> bool {
    *n == 0
}

impl Daemon {
    /// Makes the running interface match `s`. If that fails, it's left
    /// running as it was.
    pub(super) async fn sync_web(self: &Arc<Self>, s: &Settings) -> Result<()> {
        let mut web = self.web.server.lock().await;
        if !s.webui {
            if let Some(old) = web.take() {
                old.server.close(GRACE).await;
            }
            return Ok(());
        }
        let key = Key::of(s)?;
        let started = match web.take() {
            Some(old) if old.key == key => {
                *web = Some(old);
                return Ok(());
            }
            // The old one is in the way of the new.
            Some(old) if old.key.port == key.port => {
                drop(old.button);
                old.server.close(GRACE).await;
                let new = self.start_web(key).await;
                if new.is_err() {
                    *web = self.start_web(old.key).await.ok();
                }
                new
            }
            Some(old) => match self.start_web(key).await {
                Ok(new) => {
                    old.server.close(GRACE).await;
                    Ok(new)
                }
                Err(e) => {
                    *web = Some(old);
                    Err(e)
                }
            },
            None => self.start_web(key).await,
        };
        *web = Some(started.context("starting the web interface")?);
        Ok(())
    }

    async fn start_web(self: &Arc<Self>, key: Key) -> Result<WebServer> {
        let (host, auth) = if key.network {
            (Ipv4Addr::UNSPECIFIED, Auth::Password { username: key.username.clone(), password: key.password.clone() })
        } else {
            (Ipv4Addr::LOCALHOST, Auth::Token(webui::token(&self.data_dir)?))
        };
        // This port or none: people bookmark the address, so moving to
        // the next free one would be worse than saying it's taken.
        let addr = SocketAddr::from((host, key.port));
        let listener = httpserve::listen(addr).await.with_context(|| format!("listening on {addr}"))?;

        let this = Arc::downgrade(self);
        let events = Broadcaster::new(SNAPSHOT_INTERVAL, move || this.upgrade().map(|d| d.web_payload()).unwrap_or_default().into());
        let mut app = self.page_routes(events, key.network, Arc::new(self.player())).route("/guide", get(guide::page));

        let mut open = webui::PUBLIC_PATHS.to_vec();
        open.push(webui::LINK_PREFIX);
        let mut button = None;
        if key.network {
            button = self.start_button(key.port).await;
        } else {
            open.push(webui::BUTTON_PREFIX);
            app = app.merge(super::devices::button_routes(self.clone()));
        }
        let mut tls = None;
        if key.https {
            let id = webcert::load(&self.data_dir).context("making its certificate")?;
            tls = Some(id.tls);
            // Public by nature, and a phone fetches it before it trusts
            // the page enough to log in.
            let headers =
                [(header::CONTENT_TYPE, "application/x-x509-ca-cert"), (header::CONTENT_DISPOSITION, "attachment; filename=\"godl.crt\"")];
            app = app.route(webui::CERT_PATH, get(async move || (headers, id.pem)));
            open.push(webui::CERT_PATH);
        }
        let app = webui::guard(auth, open, app.fallback(webui::static_files));
        crate::log!("web interface listening on {addr} ({})", if key.https { "https" } else { "http" });
        Ok(WebServer { key, server: httpserve::Server::start(listener, tls, app), button })
    }

    /// All that the page asks of godl.
    pub(super) fn page_routes(self: &Arc<Self>, events: Arc<Broadcaster>, network: bool, player: Arc<Player>) -> Router {
        webapi::routes(self.clone(), events, network)
            .merge(super::tv::routes(self.clone()))
            .merge(super::sources::routes(self.clone()))
            .merge(super::songs::routes(self.clone()))
            .merge(super::casting::routes(self.clone(), player.clone()))
            .merge(super::devices::routes(self.clone()))
            .merge(super::backup::routes(self.clone()))
            .merge(super::away::routes(self.clone()))
            .merge(player.routes())
    }

    /// Has all that listens do so again where the system has closed it. What
    /// torrents need is seen to in the background: it can take a while.
    pub async fn wake(self: &Arc<Self>) {
        httpserve::wake().await;
        self.devices.slept();
        let d = self.clone();
        tokio::spawn(async move {
            d.wake_torrents().await;
            d.start_queued();
        });
    }

    /// The torrent client keeps the sockets it was started with, so that it
    /// takes a new one. What it was downloading goes on from what's here.
    pub(super) async fn wake_torrents(self: &Arc<Self>) {
        if !self.torrents.is_cut_off().await {
            return;
        }
        crate::log!("torrents: starting again, as the port was closed");
        self.torrents_anew().await;
    }

    /// Ends the torrent client. What it was downloading waits for its turn
    /// again, in a new one.
    pub(super) async fn torrents_anew(&self) {
        let seeding: Vec<_> = self.seeding.lock().unwrap().keys().cloned().collect();
        for id in seeding {
            self.stop_seeding(&id).await;
        }
        self.torrents.start_over().await;
        let running: Vec<_> = self.running.lock().unwrap().iter().map(|(id, rt)| (id.clone(), rt.clone())).collect();
        for (id, rt) in running {
            if self.store.job(&id).is_ok_and(|j| j.kind == JobType::Torrent && !j.options.torbox())
                && !rt.live.lock().unwrap().phase.starts_with(UNPACKING)
            {
                rt.put_back();
            }
        }
    }

    pub(super) async fn close_web(&self) {
        self.web.server.lock().await.take();
        self.web.inside.lock().unwrap().take();
        self.stop_share();
    }

    /// One frame of the page's live feed.
    pub(super) fn web_payload(&self) -> Vec<u8> {
        let name = |j: &Job| match (j.kind, j.resolved_paths.first()) {
            (JobType::Url | JobType::WebDav, _) => String::new(),
            _ if j.is_list() && !j.options.title.is_empty() => j.options.title.clone(),
            (_, Some(p)) => paths::base_name(p),
            _ => j.options.title.clone(),
        };
        let refusal = |j: &Job, r| {
            let site = refusal::site(&j.error_msg, &j.source).unwrap_or("The site".into());
            [refusal::at_length(r, &site), site, refusal::said(&j.error_msg)]
        };
        let why = |j: &Job| match (j.kind, j.status) {
            (JobType::Social, JobStatus::Failed) => refusal::words(&j.error_msg, &j.source).unwrap_or_default(),
            _ => String::new(),
        };
        let settings = self.settings();
        let job = |mut v: super::JobView| WebJob {
            sponsors: super::sponsors::findable(&v.job, &settings),
            name: name(&v.job),
            why: why(&v.job),
            refused: refusal::of_job(&v.job),
            refusal: refusal::of_job(&v.job).map(|r| refusal(&v.job, r)),
            sound: super::songs::is_song(&v.job),
            telegram: in_telegram(&mut v),
            id: v.job.id,
            kind: v.job.kind,
            status: v.job.status,
            source: v.job.source,
            output: v.job.output,
            done: v.job.bytes_done,
            total: v.job.bytes_total,
            speed: v.speed_bps,
            eta: v.eta_seconds,
            upload: v.upload_bps,
            ratio: v.ratio,
            error: v.job.error_msg,
            created: v.job.created_at.timestamp(),
            retry: v.retry_in,
            files: v.job.options.files.max(0) as u64,
            ended: v.job.options.ended.max(0) as u64,
            fresh: v.job.options.fresh && v.job.status.finished(),
            watched: v.job.options.watched.pop(),
            torbox_only: v.job.options.torbox_only,
            torbox_stays: v.job.options.torbox_stays || (v.job.options.torbox_id != 0 && !v.job.options.torbox_own),
            via: v.job.options.via,
            phase: v.phase,
            from: v.job.options.from,
            held: v.job.options.held && v.job.status == JobStatus::Paused,
            due: v.due,
            note: v.job.options.note,
            folder: v.job.options.folder.map(|f| f.name).unwrap_or_default(),
            missing: v.job.options.missing.len() as u64,
            unpacked: !v.job.options.unpacked.is_empty(),
            turn: v.job.options.turn,
            rename: v.job.options.rename,
        };
        let jobs: Vec<_> = self.snapshot().into_iter().map(job).collect();
        serde_json::json!({
            "jobs": jobs, "share": self.share_state(), "follow": self.follower.mark(), "cast": self.cast.showed(), "devices": self.devices.view(),
            "library": self.library.mark(),
            "when_done": self.when_done.view(),
            "telegram": self.telegram_on(),
        })
        .to_string()
        .into()
    }

    pub(super) fn share_state(&self) -> Option<ShareState> {
        self.web.share.lock().unwrap().as_ref().map(|s| ShareState {
            root: s.root().display().to_string(),
            urls: s.urls(),
            allow_write: s.allows_write(),
            username: s.username.clone(),
            protected: !s.password.is_empty(),
            tls: s.tls,
        })
    }

    /// Asks something of the folder being shared, if there is one.
    pub(super) fn of_share<T>(&self, f: impl FnOnce(&Share) -> T) -> Result<T> {
        self.web.share.lock().unwrap().as_ref().map(f).context("nothing is being shared")
    }

    /// Shares a folder from here rather than from the page's request, so
    /// that it carries on once the page is closed.
    pub(super) async fn start_share(&self, cfg: fileserver::Config) -> Result<()> {
        let free = |s: &Option<Share>| match s {
            Some(s) => bail!("already sharing {} — stop that first", s.root().display()),
            None => Ok(()),
        };
        free(&self.web.share.lock().unwrap())?;
        let new = fileserver::start(cfg).await?;
        let mut share = self.web.share.lock().unwrap();
        free(&share)?;
        *share = Some(new);
        Ok(())
    }

    /// The folder being shared, and the first address others can reach it at.
    pub fn shared(&self) -> Option<crate::messages::Shared> {
        self.of_share(|s| {
            let urls = s.urls();
            let url = urls.iter().find(|u| !u.contains("//127.0.0.1:")).or(urls.first()).cloned().unwrap_or_default();
            crate::messages::Shared {
                folder: paths::base_name(&paths::to_string(&s.root())),
                address: url.trim_start_matches("http://").trim_end_matches('/').into(),
            }
        })
        .ok()
    }

    pub fn stop_share(&self) {
        self.web.share.lock().unwrap().take();
    }
}
