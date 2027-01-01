//! The HTTP side of the browser interface: who may use it, the page
//! itself, its live feed, and its player. It knows nothing of the daemon,
//! which adds its own routes and wraps the lot in [`guard`].

mod events;
mod link;
pub mod live;
pub mod media;
mod player;
mod preview;
mod relay;

use std::{path::Path, sync::Arc};

use anyhow::{Context, Result};
use axum::{
    Router,
    body::Body,
    extract::{FromRequest, Query, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use serde::{Serialize, de::DeserializeOwned};

#[cfg(all(test, unix))]
pub use self::player::try_out;
pub use self::{
    events::Broadcaster,
    media::command as tool,
    media::run as run_tool,
    media::{Info, Pack, Place, Source},
    player::{Marks, OpenRequest, Player, Showing},
    preview::{Preview, fetch as fetch_picture, fetch_data, fetch_jpeg, preview},
};
use crate::{
    httpserve::{self, random_token, same, text},
    paths,
};

/// Where the daemon offers its certificate when serving https.
pub const CERT_PATH: &str = "/godl.crt";

/// Links for other apps, which carry their own credential.
pub const LINK_PREFIX: &str = "/s/";

/// What the browser button asks for, with a credential of its own. The only
/// place where an extension's Origin isn't refused.
pub const BUTTON_PREFIX: &str = "/button/";

/// The credential for local mode, made on first use. It outlives the
/// daemon so that a bookmarked page's cookie keeps working.
pub fn token(data_dir: &Path) -> Result<String> {
    let path = data_dir.join("webui.token");
    if let Ok(tok) = std::fs::read_to_string(&path)
        && tok.trim().len() >= 32
    {
        return Ok(tok.trim().into());
    }
    let tok = random_token();
    paths::write_private(&path, format!("{tok}\n").as_bytes()).with_context(|| format!("writing {}", path.display()))?;
    Ok(tok)
}

const COOKIE: &str = "godl_web";

/// The page can start downloads into any folder and delete files, so it
/// always takes one of these. Listening only on this machine isn't enough
/// by itself: any other user of it, and any website open in a browser on
/// it, can reach the port.
#[derive(Clone)]
pub enum Auth {
    /// Local mode. "godl web" opens a link carrying the token, which the
    /// page then keeps as a cookie.
    Token(String),
    /// Network mode: HTTP Basic.
    Password { username: String, password: String },
    /// Nobody, but to what's open.
    Closed,
}

struct Gate {
    auth: Auth,
    /// Path prefixes served without credentials.
    open: Vec<&'static str>,
}

/// Puts everything `app` serves behind `auth`, apart from what's under
/// the `open` prefixes, and refuses what other websites send.
pub fn guard(auth: Auth, open: Vec<&'static str>, app: Router) -> Router {
    app.layer(middleware::from_fn_with_state(Arc::new(Gate { auth, open }), check))
}

async fn check(State(gate): State<Arc<Gate>>, req: Request, next: Next) -> Response {
    let named = gate.is_named(httpserve::host(req.uri(), req.headers()).to_string()).await;
    let mut resp = match gate.refuse(&req, named) {
        Some(r) => r,
        None => next.run(req).await,
    };
    let h = resp.headers_mut();
    h.entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static("default-src 'self'; media-src 'self' blob:; img-src 'self' data:; frame-ancestors 'none'"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // The first URL carries the token.
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    resp
}

impl Gate {
    /// Whether this is the name that this computer has in the user's
    /// Tailscale network. That's for other devices, which need a password.
    async fn is_named(&self, host: String) -> bool {
        matches!(self.auth, Auth::Password { .. }) && crate::tailscale::is_me(&host).await
    }

    fn refuse(&self, req: &Request, named: bool) -> Option<Response> {
        let headers = req.headers();
        let host = httpserve::host(req.uri(), headers);
        if !named && !httpserve::is_address(host) {
            return Some(text(StatusCode::FORBIDDEN, "godl: open this page by IP address or localhost"));
        }
        // Browsers put an Origin on everything another site makes them
        // send. Without one it isn't a browser, and still has to log in.
        let reading = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
        let button = req.uri().path().starts_with(BUTTON_PREFIX)
            && headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()).is_some_and(crate::devices::button::is_extension);
        if !reading
            && !button
            && headers.get(header::ORIGIN).is_some_and(|o| o.to_str().ok().and_then(|o| o.split_once("://")).is_none_or(|(_, o)| o != host))
        {
            return Some(text(StatusCode::FORBIDDEN, "godl: cross-site request refused"));
        }
        let path = req.uri().path();
        if self.open.iter().any(|p| path.starts_with(p)) {
            return None;
        }
        match &self.auth {
            Auth::Password { username, password } => {
                if httpserve::basic_auth(headers, username, password) {
                    return None;
                }
                let mut r = text(StatusCode::UNAUTHORIZED, "unauthorized");
                // The browser button looks here first, and has a token of its
                // own. Asked like the page, its browser would want this password.
                if !button {
                    r.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"godl\""));
                }
                Some(r)
            }
            Auth::Closed => Some(text(StatusCode::NOT_FOUND, "not found")),
            Auth::Token(token) => {
                if httpserve::cookie(headers, COOKIE).is_some_and(|c| same(c, token)) {
                    return None;
                }
                let given = Query::<std::collections::HashMap<String, String>>::try_from_uri(req.uri()).ok();
                if req.method() == Method::GET && given.is_some_and(|q| q.get("token").is_some_and(|t| same(t, token))) {
                    return Some(log_in(token, path));
                }
                Some(text(
                    StatusCode::UNAUTHORIZED,
                    "godl: this page needs the link \"godl web\" prints — run it in a terminal to open the web interface.",
                ))
            }
        }
    }
}

/// Trades the token for a cookie, and gets it out of the address bar and
/// the history. The cookie outlasts the browser: godl installed as an app
/// starts at an address without the token.
fn log_in(token: &str, path: &str) -> Response {
    let cookie = format!("{COOKIE}={token}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict", 30 * 24 * 3600);
    // "//name" would lead to another site.
    let path = format!("/{}", path.trim_start_matches('/'));
    (StatusCode::SEE_OTHER, [(header::SET_COOKIE, cookie), (header::LOCATION, path)]).into_response()
}

macro_rules! assets {
    ($($name:literal: $kind:literal),* $(,)?) => {
        &[$(($name, $kind, include_bytes!(concat!("static/", $name)))),*]
    };
}

/// The whole page, compiled in: it works offline, and no CDN can change it.
const STATIC: &[(&str, &str, &[u8])] = assets! {
    "index.html": "text/html; charset=utf-8",
    "app.js": "text/javascript; charset=utf-8",
    "app.css": "text/css; charset=utf-8",
    "play.js": "text/javascript; charset=utf-8",
    "soft.js": "text/javascript; charset=utf-8",
    "folders.js": "text/javascript; charset=utf-8",
    "folders.css": "text/css; charset=utf-8",
    "follow.js": "text/javascript; charset=utf-8",
    "follow.css": "text/css; charset=utf-8",
    "tv.js": "text/javascript; charset=utf-8",
    "tv.css": "text/css; charset=utf-8",
    "cast.js": "text/javascript; charset=utf-8",
    "cast.css": "text/css; charset=utf-8",
    "devices.js": "text/javascript; charset=utf-8",
    "devices.css": "text/css; charset=utf-8",
    "save.js": "text/javascript; charset=utf-8",
    "signin.js": "text/javascript; charset=utf-8",
    "signin.css": "text/css; charset=utf-8",
    "queue.js": "text/javascript; charset=utf-8",
    "queue.css": "text/css; charset=utf-8",
    "sources.js": "text/javascript; charset=utf-8",
    "sources.css": "text/css; charset=utf-8",
    "library.js": "text/javascript; charset=utf-8",
    "motion.js": "text/javascript; charset=utf-8",
    "order.js": "text/javascript; charset=utf-8",
    "library.css": "text/css; charset=utf-8",
    "room.js": "text/javascript; charset=utf-8",
    "room.css": "text/css; charset=utf-8",
    "move.js": "text/javascript; charset=utf-8",
    "move.css": "text/css; charset=utf-8",
    "songs.js": "text/javascript; charset=utf-8",
    "songs.css": "text/css; charset=utf-8",
    "skip.js": "text/javascript; charset=utf-8",
    "skip.css": "text/css; charset=utf-8",
    "telegram.js": "text/javascript; charset=utf-8",
    "telegram.css": "text/css; charset=utf-8",
    // With "nosniff", a browser ignores one served as anything else.
    "manifest.webmanifest": "application/manifest+json",
    "font.woff2": "font/woff2",
    "font-ext.woff2": "font/woff2",
    "font-vi.woff2": "font/woff2",
    "licenses.txt": "text/plain; charset=utf-8",
    "favicon.ico": "image/x-icon",
    "icon-180.png": "image/png",
    "icon-192.png": "image/png",
    "icon-512.png": "image/png",
    "icon-maskable-512.png": "image/png",
};

#[cfg(any(target_os = "android", target_os = "ios", test))]
macro_rules! decoder {
    ($($end:literal: $kind:literal),* $(,)?) => {
        &[$((
            concat!("libav/1/libav-6.11.9.0.2-oldvideo.wasm.", $end),
            $kind,
            include_bytes!(concat!("libav/libav-6.11.9.0.2-oldvideo.wasm.", $end, ".gz")),
        )),*]
    };
}

/// What soft.js decodes old films with, packed by gzip. Only the phone apps
/// have it: a computer converts such films with ffmpeg. The 1 is its build,
/// see libav/README.md.
#[cfg(any(target_os = "android", target_os = "ios", test))]
const DECODER: &[(&str, &str, &[u8])] = decoder! { "mjs": "text/javascript; charset=utf-8", "wasm": "application/wasm" };
#[cfg(not(any(target_os = "android", target_os = "ios", test)))]
const DECODER: &[(&str, &str, &[u8])] = &[];

/// A worker goes by the policy its script came with. So only this one may
/// run WebAssembly, and it can reach nothing but godl; the page can't.
const DECODER_POLICY: &str = "default-src 'none'; script-src 'wasm-unsafe-eval'; connect-src 'self'";

/// All the page says, and each of its scripts and styles together, for the tests.
#[cfg(test)]
pub fn all_of(end: &str) -> String {
    let text = |(_, _, data): &(&str, &str, &[u8])| String::from_utf8_lossy(data).into_owned();
    STATIC.iter().filter(|(n, ..)| n.ends_with(end)).map(text).collect()
}

/// What a browser fetches without credentials when it installs the page
/// as an app. Refused, it would just never offer to.
pub const PUBLIC_PATHS: &[&str] =
    &["/manifest.webmanifest", "/favicon.ico", "/icon-180.png", "/icon-192.png", "/icon-512.png", "/icon-maskable-512.png"];

/// One of the page's files and its kind, for another page that looks like it.
pub fn asset(name: &str) -> Option<(&'static str, &'static [u8])> {
    STATIC.iter().find(|(n, ..)| *n == name).map(|(_, kind, data)| (*kind, *data))
}

/// Serves the page's own files, as a router's fallback.
pub async fn static_files(req: Request) -> Response {
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return text(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    }
    let name = match req.uri().path().trim_start_matches('/') {
        "" => "index.html",
        n => n,
    };
    if let Some((_, kind, data)) = DECODER.iter().find(|(n, ..)| *n == name) {
        let headers = [
            (header::CONTENT_TYPE, *kind),
            (header::CONTENT_ENCODING, "gzip"),
            (header::CONTENT_SECURITY_POLICY, DECODER_POLICY),
            // Another build gets another address.
            (header::CACHE_CONTROL, "max-age=31536000, immutable"),
        ];
        return (headers, *data).into_response();
    }
    match asset(name) {
        // Checked on every load: an old script against a new godl breaks.
        Some((kind, data)) => ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-cache")], data).into_response(),
        None => text(StatusCode::NOT_FOUND, "not found"),
    }
}

/// An error as the page reads it.
#[derive(Debug)]
pub struct Failure(pub StatusCode, pub anyhow::Error);

pub type Reply<T = Response> = Result<T, Failure>;

/// `.or_status(…)` gives an error the status it's answered with.
pub trait OrStatus<T> {
    fn or_status(self, status: StatusCode) -> Reply<T>;
}

impl<T, E: Into<anyhow::Error>> OrStatus<T> for Result<T, E> {
    fn or_status(self, status: StatusCode) -> Reply<T> {
        self.map_err(|e| Failure(status, e.into()))
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let mut r = json(serde_json::json!({ "error": format!("{:#}", self.1) }));
        *r.status_mut() = self.0;
        r
    }
}

pub fn json(v: impl Serialize) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], axum::Json(v)).into_response()
}

/// The largest real request is a pasted list of links.
const MAX_BODY: usize = 1 << 20;

/// A JSON request body.
pub struct Input<T>(pub T);

impl<T: DeserializeOwned, S: Sync> FromRequest<S> for Input<T> {
    type Rejection = Failure;

    async fn from_request(req: Request, _: &S) -> Reply<Self> {
        let data = body(req.into_body(), MAX_BODY).await?;
        serde_json::from_slice(&data).context("bad request").or_status(StatusCode::BAD_REQUEST).map(Self)
    }
}

pub async fn body(b: Body, max: usize) -> Reply<bytes::Bytes> {
    axum::body::to_bytes(b, max).await.context("reading the request").or_status(StatusCode::BAD_REQUEST)
}

#[cfg(test)]
mod tests;
