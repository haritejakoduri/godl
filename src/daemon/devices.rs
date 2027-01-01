//! My other devices and the browser button, as the daemon and the page
//! have them: what's sent here becomes a download like any other.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    body::Body,
    extract::{Path as At, Query, Request as HttpRequest, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response as HttpResponse},
    routing::{delete, get, post, put},
};
use chrono::Local;
use futures_util::{StreamExt, future::BoxFuture};
use serde::Deserialize;
use serde_json::json;
use tokio::io::AsyncWriteExt;
use url::Url;

use super::{Daemon, files, webapi::AddForm};
use crate::{
    devices::{
        Devices, Host, Link,
        button::{self, Answer},
    },
    disk, folders, httpserve, jobreq, paths, reqhdr, social,
    store::{Job, JobStatus, JobType},
    urlname,
    webui::{Auth, BUTTON_PREFIX, Input, OrStatus, Reply, guard, json},
};

const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;

/// How far from the page's port the button's own is. The next one after the
/// page's is where devices call.
pub(super) const BUTTON_FROM_PAGE: u16 = 2;

struct Here(Weak<Daemon>);

impl Here {
    fn daemon(&self) -> Result<Arc<Daemon>> {
        self.0.upgrade().context("godl is closing")
    }
}

impl Host for Here {
    fn folder(&self) -> Result<PathBuf> {
        let d = self.daemon()?;
        #[cfg(test)]
        if d.settings().download_dir.is_empty() {
            return Ok(d.data_dir.join("out"));
        }
        let dir = d.downloads()?;
        // It can't wait for a drive: the other device can.
        folders::check(&dir)?;
        Ok(dir)
    }

    fn landed(&self, from: &str, path: &Path, folder: bool, count: usize, size: u64) {
        let Ok(d) = self.daemon() else { return };
        if let Err(e) = d.landed(from, path, folder, count, size) {
            crate::log!("listing what {from} sent: {e:#}");
        }
    }

    fn link(&self, link: Link) -> BoxFuture<'static, Result<()>> {
        let d = self.daemon();
        Box::pin(async move { d?.download_link(link).await })
    }

    fn tell(&self, title: String, text: String) {
        tokio::spawn(async move { crate::notify::send(&title, &text).await });
    }
}

impl Daemon {
    pub(super) async fn start_devices(self: &Arc<Self>) {
        self.devices.start(Arc::new(Here(Arc::downgrade(self)))).await;
    }

    /// Puts what another device sent in the list, as something that's here:
    /// from a place called like the device.
    fn landed(&self, from: &str, path: &Path, folder: bool, count: usize, size: u64) -> Result<()> {
        let name = paths::base_name(&paths::to_string(path));
        let source = format!("{}:/{name}{}", from.replace(':', " "), if folder { "/" } else { "" });
        let dir = path.parent().map(paths::to_string).unwrap_or_default();
        let mut j = Job::new(self.store.new_id()?, JobType::WebDav, source, dir);
        j.status = JobStatus::Completed;
        (j.bytes_done, j.bytes_total) = (size as i64, size as i64);
        let mut all = vec![];
        disk::wait(|| files::walk(path, &mut all));
        j.resolved_paths = all.iter().map(|(p, _)| paths::to_string(p)).collect();
        j.options.fresh = true;
        j.options.ended = Local::now().timestamp();
        j.options.files = if folder { count as i64 } else { 0 };
        self.store.create_job(&mut j)?;
        if paths::on_phone() {
            crate::phone::ended(&j, &all, self.settings().notify_on_complete);
        } else if self.settings().notify_on_complete {
            let (title, text) = crate::summary::is_here(&j);
            tokio::spawn(async move { crate::notify::send(&title, &text).await });
        }
        Ok(())
    }

    /// Downloads a link the way the "new download" form would.
    async fn download_link(self: &Arc<Self>, l: Link) -> Result<()> {
        self.download_from(l, "", false).await
    }

    /// What a browser has begun to download, in its place. The browser stops
    /// only once this has said yes, so it's only yes if the site gives godl
    /// the same file: one may want a login that's the browser's.
    async fn take_over(self: &Arc<Self>, l: Link, referrer: &str, size: i64) -> Result<()> {
        if !jobreq::is_web(&l.url) {
            bail!("godl can’t fetch that link itself");
        }
        let referer: Vec<_> = Some(referrer).filter(|r| jobreq::is_web(r)).map(|r| format!("Referer: {r}")).into_iter().collect();
        let set = reqhdr::HeaderSet::build(&referer, "")?;
        let found = urlname::look(&l.url, Some(&set)).await?;
        if found.page || (found.size >= 0 && found.size != size) {
            bail!("this site gives the file only to the browser");
        }
        self.download_from(l, referrer, true).await
    }

    async fn download_from(self: &Arc<Self>, l: Link, referrer: &str, now: bool) -> Result<()> {
        l.check()?;
        let web = Url::parse(&l.url).ok();
        let torrent = l.url.starts_with("magnet:") || web.as_ref().is_some_and(|u| u.path().to_lowercase().ends_with(".torrent"));
        let video = l.video || web.as_ref().is_some_and(social::is_video);
        let kind = if torrent {
            "torrent"
        } else if video {
            "social"
        } else {
            "url"
        };
        let form = AddForm {
            kind: kind.into(),
            auto: true,
            // A file's name is for the server to say.
            title: if video { l.title } else { String::new() },
            single: Some(video && web.as_ref().is_some_and(social::in_list)),
            links: vec![l.url],
            headers: Some(referrer).filter(|r| jobreq::is_web(r)).map(|r| format!("Referer: {r}")).into_iter().collect(),
            now,
            #[cfg(test)]
            output: crate::jobreq::into_folder(&Here(Arc::downgrade(self)).folder()?),
            ..Default::default()
        };
        for req in self.requests(form).await? {
            let r = self.handle(req).await;
            if !r.ok {
                bail!("{}", r.error);
            }
        }
        Ok(())
    }
}

type This = State<Arc<Daemon>>;

/// What the page asks for. Its guard has let it through.
pub(super) fn routes(d: Arc<Daemon>) -> Router {
    Router::new()
        .route("/api/devices", put(change))
        .route("/api/devices/look", post(look))
        .route("/api/devices/pair", post(pair))
        .route("/api/devices/same", post(same))
        .route("/api/devices/{id}", delete(remove))
        .route("/api/devices/{id}/send", post(send))
        .route("/api/devices/{id}/upload", post(upload))
        .route("/api/moves/{id}/again", post(again))
        .route("/api/moves/{id}", delete(stop))
        .route("/api/button", get(async || package("godl-button/", "godl-button.zip").await))
        .route("/api/button/firefox", get(async || package("", "godl-button-firefox.zip").await))
        .route("/api/button/same", post(button_same))
        .route("/api/button/{id}", delete(remove_button))
        .with_state(d)
}

fn fine() -> Reply {
    Ok(json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct Change {
    on: Option<bool>,
    name: Option<String>,
}

async fn change(State(d): This, Input(c): Input<Change>) -> Reply {
    if let Some(name) = c.name {
        d.devices.rename(&name);
    }
    if let Some(on) = c.on {
        d.devices.switch(on).await.or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    }
    fine()
}

async fn look(State(d): This) -> Reply {
    d.devices.look();
    fine()
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Pair {
    id: String,
    address: String,
}

async fn pair(State(d): This, Input(p): Input<Pair>) -> Reply {
    d.devices.connect(&p.id, &p.address).await.or_status(StatusCode::BAD_GATEWAY)?;
    fine()
}

#[derive(Deserialize)]
struct Same {
    yes: bool,
}

async fn same(State(d): This, Input(s): Input<Same>) -> Reply {
    d.devices.same(s.yes).or_status(StatusCode::CONFLICT)?;
    fine()
}

async fn remove(State(d): This, At(id): At<String>) -> Reply {
    d.devices.remove(&id).or_status(NOT_FOUND)?;
    fine()
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ToSend {
    /// Downloads: what's here of them, or where they come from.
    jobs: Vec<String>,
    links: Vec<Link>,
    /// Files or folders on this machine.
    paths: Vec<String>,
}

async fn send(State(d): This, At(id): At<String>, Input(s): Input<ToSend>) -> Reply {
    let all = || {
        for j in &s.jobs {
            let job = d.job(j)?;
            if job.status.finished() && !job.options.torbox_only {
                for root in roots(&job) {
                    d.devices.send(&id, &root, None)?;
                }
            } else {
                let link = Link { video: job.kind == JobType::Social, title: job.options.title, url: job.source };
                link.check().map_err(|_| anyhow!("it isn’t here yet, so it can’t be sent"))?;
                d.devices.send_link(&id, link)?;
            }
        }
        for l in &s.links {
            d.devices.send_link(&id, l.clone())?;
        }
        for p in &s.paths {
            d.devices.send(&id, &paths::absolute(p)?, None)?;
        }
        Ok::<_, anyhow::Error>(())
    };
    all().or_status(BAD_REQUEST)?;
    fine()
}

/// A finished job's files, with a folder that's all its own as one.
fn roots(job: &Job) -> Vec<PathBuf> {
    let all = files::roots(job);
    if job.kind != JobType::WebDav || all.len() < 2 {
        return all;
    }
    // Of a folder from a server or a device, the files are listed.
    let top = all[0].strip_prefix(&job.output).ok().and_then(|p| p.components().next());
    match top.map(|t| Path::new(&job.output).join(t)) {
        Some(t) if t.is_dir() && all.iter().all(|p| p.starts_with(&t)) => vec![t],
        _ => all,
    }
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

/// A file from the browser the page is open in, such as a photo on a phone.
async fn upload(State(d): This, At(id): At<String>, Query(q): Query<Named>, body: Body) -> Reply {
    let new = Devices::new_id();
    let dir = d.devices.outbox(&new);
    let receive = async {
        let name = paths::usable(q.name.rsplit(['/', '\\']).next().unwrap_or_default());
        if name.is_empty() || name == "." || name == ".." {
            bail!("that file has no name");
        }
        paths::create_private_dir(&dir)?;
        let path = dir.join(name);
        let mut f = tokio::fs::File::create(&path).await?;
        let mut data = body.into_data_stream();
        while let Some(part) = data.next().await {
            f.write_all(&part?).await?;
        }
        f.flush().await?;
        d.devices.send(&id, &path, Some(new.clone()))
    };
    // Cut off half-way it's dropped where it is; what's left goes at the
    // next start.
    let sent = receive.await;
    if sent.is_err() {
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
    Ok(json(json!({ "id": sent.or_status(BAD_REQUEST)? })))
}

async fn again(State(d): This, At(id): At<String>) -> Reply {
    d.devices.again(&id).or_status(StatusCode::CONFLICT)?;
    fine()
}

async fn stop(State(d): This, At(id): At<String>) -> Reply {
    d.devices.stop_move(&id).or_status(NOT_FOUND)?;
    fine()
}

// ---------- the browser button ----------

async fn package(folder: &str, name: &str) -> Reply {
    let zip = button::package(folder).or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    let headers =
        [(header::CONTENT_TYPE, "application/zip".into()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))];
    Ok((headers, zip).into_response())
}

async fn button_same(State(d): This, Input(s): Input<Same>) -> Reply {
    d.devices.buttons.same(s.yes).or_status(StatusCode::CONFLICT)?;
    fine()
}

async fn remove_button(State(d): This, At(id): At<String>) -> Reply {
    d.devices.remove_button(&id);
    fine()
}

/// What the button itself can ask for. Without the page's credentials, so
/// each of these looks for itself at who's asking.
pub(super) fn button_routes(d: Arc<Daemon>) -> Router {
    let at = |p: &str| format!("{BUTTON_PREFIX}{p}");
    Router::new()
        .route(&at("connect"), post(button_connect))
        .route(&at("connected"), post(button_connected))
        .route(&at("state"), post(button_state))
        .route(&at("add"), post(button_add))
        .layer(middleware::from_fn(extensions_only))
        .with_state(d)
}

impl Daemon {
    /// Once the page is open to other devices, the button has a place of
    /// its own next to it: only this computer can reach that, and without
    /// the encryption that browsers have to be told to trust.
    pub(super) async fn start_button(self: &Arc<Self>, page: u16) -> Option<httpserve::Server> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", page.checked_add(BUTTON_FROM_PAGE)?)).await;
        let listener = listener.inspect_err(|e| crate::log!("the browser button can’t reach godl: {e}")).ok()?;
        let app = guard(Auth::Closed, vec![BUTTON_PREFIX], button_routes(self.clone()));
        Some(httpserve::Server::start(listener, None, app))
    }
}

fn origin(h: &HeaderMap) -> &str {
    h.get(header::ORIGIN).and_then(|o| o.to_str().ok()).unwrap_or_default()
}

/// Lets in extensions, and only on this computer's own address. Their
/// browser asks first whether they may, and has to be told so.
async fn extensions_only(req: HttpRequest, next: Next) -> HttpResponse {
    let host = httpserve::host(req.uri(), req.headers()).to_string();
    let from = req.headers().get(header::ORIGIN).cloned().filter(|_| button::is_extension(origin(req.headers())));
    let here = ["127.0.0.1", "localhost"].contains(&host.split(':').next().unwrap_or_default());
    let Some(from) = from.filter(|_| here) else {
        return httpserve::text(StatusCode::FORBIDDEN, "this is for godl's browser button");
    };
    let mut r = if req.method() == axum::http::Method::OPTIONS { StatusCode::NO_CONTENT.into_response() } else { next.run(req).await };
    let h = r.headers_mut();
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, from);
    h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static("authorization, content-type"));
    h.insert(header::VARY, HeaderValue::from_static("Origin"));
    r
}

fn let_in(d: &Daemon, h: &HeaderMap) -> Reply<()> {
    let token = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    if token.is_some_and(|t| d.devices.buttons.knows(t, origin(h))) {
        return Ok(());
    }
    Err(anyhow!("connect the button to godl first")).or_status(StatusCode::UNAUTHORIZED)
}

async fn button_connect(State(d): This, h: HeaderMap, Input(n): Input<Named>) -> Reply {
    let (ask, number) = d.devices.buttons.ask(&n.name, origin(&h)).or_status(StatusCode::TOO_MANY_REQUESTS)?;
    Here(Arc::downgrade(&d)).tell("Your browser wants to add downloads".into(), "Open godl to say whether it may.".into());
    Ok(json(json!({ "ask": ask, "number": number })))
}

#[derive(Deserialize)]
struct Asked {
    ask: String,
}

async fn button_connected(State(d): This, h: HeaderMap, Input(a): Input<Asked>) -> Reply {
    Ok(json(match d.devices.button_answer(&a.ask, origin(&h)) {
        Answer::Wait => json!({ "answer": "wait" }),
        Answer::No => json!({ "answer": "no" }),
        Answer::Yes(token) => json!({ "answer": "yes", "token": token }),
    }))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Looked {
    /// The page it's on.
    url: String,
}

async fn button_state(State(d): This, h: HeaderMap, Input(l): Input<Looked>) -> Reply {
    let_in(&d, &h)?;
    let video = Url::parse(&l.url).is_ok_and(|u| social::is_video(&u));
    let v = d.devices.view();
    let to = if v.on { v.list } else { vec![] };
    let to: Vec<_> = to.iter().map(|d| json!({ "id": d.id, "name": d.name, "kind": d.kind, "near": d.near })).collect();
    Ok(json(json!({ "devices": to, "video": video })))
}

#[derive(Deserialize)]
struct Add {
    link: Link,
    /// A device, or "" for this computer.
    #[serde(default)]
    to: String,
    /// The browser is downloading it already, and this is how large it is.
    #[serde(default)]
    size: i64,
    /// The page it was on.
    #[serde(default)]
    referrer: String,
}

async fn button_add(State(d): This, h: HeaderMap, Input(a): Input<Add>) -> Reply {
    let_in(&d, &h)?;
    if a.size > 0 {
        d.take_over(a.link, &a.referrer, a.size).await.or_status(BAD_REQUEST)?;
    } else if a.to.is_empty() {
        d.download_link(a.link).await.or_status(BAD_REQUEST)?;
    } else {
        d.devices.send_link(&a.to, a.link).or_status(BAD_REQUEST)?;
    }
    fine()
}
