//! What the page can ask, asked over the socket instead. The terminal has
//! all of it that way, with the page switched off and without a password:
//! the socket is the user's own.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    extract::{Path, Query, State},
    http::{Request as HttpRequest, StatusCode, header},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{Daemon, SNAPSHOT_INTERVAL, whendone};
use crate::{
    folders,
    httpserve::Peer,
    iptv, paths,
    store::{JobOptions, nullable},
    webui::{self, Broadcaster, Input, OpenRequest, OrStatus, Player, Reply, media},
};

/// The largest answer that's passed on.
const MOST: usize = 64 << 20;

/// One question, as the page would put it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ask {
    pub method: String,
    /// With its query.
    pub path: String,
    pub body: Value,
    /// A file to send instead, by its full path.
    pub file: String,
}

impl Daemon {
    /// Has the page's own code answer.
    pub(super) async fn ask_inside(self: &Arc<Self>, ask: Ask) -> Result<Value> {
        let body = if !ask.file.is_empty() {
            let data = tokio::fs::read(&ask.file).await.with_context(|| format!("reading {}", ask.file))?;
            Body::from(data)
        } else if ask.body.is_null() {
            Body::empty()
        } else {
            Body::from(ask.body.to_string())
        };
        let req = HttpRequest::builder().method(ask.method.as_str()).uri(&ask.path).header(header::HOST, "localhost");
        let req = req.header(header::CONTENT_TYPE, "application/json").body(body)?;
        let app = self.web.inside.lock().unwrap().get_or_insert_with(|| self.inside()).clone();
        let Ok(r) = app.oneshot(req).await;
        let status = r.status();
        let data = to_bytes(r.into_body(), MOST).await.context("the answer is too large")?;
        let data = serde_json::from_slice(&data).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&data).into_owned()));
        if status.is_success() {
            return Ok(data);
        }
        match data.get("error").and_then(Value::as_str).or(data.as_str()).filter(|e| !e.is_empty()) {
            Some(e) => bail!("{e}"),
            None => bail!("godl can’t do that ({status})"),
        }
    }

    fn inside(self: &Arc<Self>) -> Router {
        // What's under way comes over the socket by itself.
        let events = Broadcaster::new(SNAPSHOT_INTERVAL, Default::default);
        let player = Arc::new(self.player());
        self.page_routes(events, false, player).merge(routes(self.clone())).layer(Extension(Peer(std::net::Ipv4Addr::LOCALHOST.into())))
    }

    /// The page's player, which finds what's here by its job.
    pub(super) fn player(self: &Arc<Self>) -> Player {
        let (this, keep) = (self.clone(), self.clone());
        let mut player = Player::new(
            move |req| {
                let d = this.clone();
                async move { d.resolve_media(req).await }
            },
            move |p, at, length| keep.left_at(&p.job, &p.file, at, length),
        );
        let this = self.clone();
        player.sign_in(move || this.signed_in(&JobOptions::default()).cookies_from_browser);
        player.marks(super::sponsors::ForPlayer(self.clone()));
        player
    }
}

/// What changes by itself, next to the downloads.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Also {
    /// These two only count: once one is another, there's something new.
    pub follow: u64,
    pub library: u64,
    pub cast: Value,
    pub devices: Value,
    pub when_done: Option<whendone::View>,
    /// Of the disk downloads go to, in bytes.
    pub free: i64,
    pub disk: i64,
    /// What has come today.
    pub today: i64,
    /// How many are downloaded at once, 0 for as many as there are.
    pub at_once: i64,
    /// Whether Telegram is connected, so that things can be sent there.
    pub telegram: bool,
}

/// The disk isn't asked any more often.
const ROOM_EVERY: Duration = Duration::from_secs(5);
/// Nor is less than this worth telling.
const ROOM_STEP: u64 = 1 << 26;

impl Daemon {
    pub(super) fn also(&self) -> Also {
        let value = |v: Result<Value, serde_json::Error>| v.unwrap_or_default();
        let (free, disk) = self.room_now();
        Also {
            follow: self.follower.mark(),
            library: self.library.mark(),
            cast: value(serde_json::to_value(self.cast.showed())),
            devices: value(serde_json::to_value(self.devices.view())),
            when_done: self.when_done.view(),
            free,
            disk,
            today: self.today(),
            at_once: self.settings().max_concurrent,
            telegram: self.telegram_on(),
        }
    }

    fn room_now(&self) -> (i64, i64) {
        let mut known = self.web.room.lock().unwrap();
        if let Some((_, free, disk)) = known.filter(|(at, ..)| at.elapsed() < ROOM_EVERY) {
            return (free, disk);
        }
        let Ok(dir) = self.downloads() else { return (0, 0) };
        let (free, disk) = crate::disk::wait(|| folders::room(&dir)).unwrap_or((0, 0));
        let (free, disk) = ((free / ROOM_STEP * ROOM_STEP) as i64, disk as i64);
        *known = Some((Instant::now(), free, disk));
        (free, disk)
    }
}

type This = State<Arc<Daemon>>;

/// What only a program on this computer has a use for, and the page is
/// never told: where files are, and what a channel's address is.
fn routes(d: Arc<Daemon>) -> Router {
    Router::new().route("/own/file", get(file).post(left)).route("/own/channel/{id}", get(channel)).with_state(d)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct One {
    job: String,
    #[serde(deserialize_with = "nullable")]
    file: String,
    at: f64,
    length: f64,
}

/// Where one of a job's files is, and where it was left.
async fn file(State(d): This, Query(o): Query<One>) -> Reply {
    let ask = OpenRequest::of_job(o.job, o.file);
    let found = d.resolve_media(ask).await.or_status(StatusCode::NOT_FOUND)?;
    let path = match found.input {
        media::Input::File(p) => paths::to_string(&p),
        media::Input::Url(u) => u,
    };
    let place = found.place.unwrap_or_default();
    Ok(webui::json(json!({ "path": path, "file": place.file, "at": place.at })))
}

async fn left(State(d): This, Input(o): Input<One>) -> Reply {
    d.left_at(&o.job, &o.file, o.at, o.length);
    Ok(webui::json(json!({ "ok": true })))
}

async fn channel(State(d): This, Path(id): Path<i64>) -> Reply {
    let a: iptv::Address = d.tv.list.address(id, false).or_status(StatusCode::NOT_FOUND)?;
    let _ = d.tv.list.seen(id);
    Ok(webui::json(json!({ "name": a.name, "url": a.url, "headers": a.headers })))
}

#[cfg(test)]
mod tests {
    use super::{super::tests::*, *};
    use crate::daemon::protocol::{Cmd, Request};

    #[tokio::test(flavor = "multi_thread")]
    async fn the_page_answers_over_the_socket_too() {
        let (rig, srv) = (rig().await, file_server(body(300)).await);
        let ask = async |method: &str, path: &str, body: Value| {
            let web = Some(Ask { method: method.into(), path: path.into(), body, ..Default::default() });
            let r = rig.handle(Request { web, ..Request::new(Cmd::Web) }).await;
            if r.ok { Ok(r.web.unwrap_or_default()) } else { Err(r.error) }
        };
        // With the page itself switched off.
        assert!(!rig.settings().webui);
        let form = json!({ "type": "url", "links": [srv.url("/a.mp4")], "output": rig.out("a.mp4") });
        let started = ask("POST", "/api/jobs", form).await.unwrap();
        let id = started["started"][0].as_str().unwrap().to_string();
        rig.completed(&id).await;
        let found = ask("GET", "/api/search?q=a", Value::Null).await.unwrap();
        assert!(found["groups"].as_array().is_some_and(|g| !g.is_empty()), "{found}");
        assert_eq!(ask("POST", "/api/jobs", json!({})).await.unwrap_err(), "paste at least one link");
        assert!(ask("GET", "/api/nothing", Value::Null).await.is_err());

        let here = ask("GET", &format!("/own/file?job={id}&file=a.mp4"), Value::Null).await.unwrap();
        assert_eq!(here["path"], json!(rig.out("a.mp4")));
        ask("POST", "/own/file", json!({ "job": id, "file": "a.mp4", "at": 40, "length": 100 })).await.unwrap();
        let here = ask("GET", &format!("/own/file?job={id}&file=a.mp4"), Value::Null).await.unwrap();
        assert_eq!(here["at"], 40.0);
    }
}
