//! A minimal WebDAV client: stat a path, list a directory, walk a tree,
//! and download a file with resume.

mod gate;
mod xml;

use std::{
    collections::HashSet,
    fs,
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use futures_util::{StreamExt, stream::FuturesUnordered};
use percent_encoding::percent_decode_str;
use reqwest::{Method, RequestBuilder, Response, StatusCode, header::RANGE};
use url::Url;

use self::gate::{HostGate, jitter};
use crate::{
    connections::{Connection, Kind},
    disk,
    httpx::{self, Body, Transfer},
    limiter::{self, Limiter},
};

/// A file or directory. `path` is relative to the client's base URL and
/// starts with "/".
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: String,
    pub is_dir: bool,
    pub size: Option<i64>,
    /// Optional in the protocol; some servers skip it for folders.
    pub modified: Option<SystemTime>,
}

impl Entry {
    pub fn name(&self) -> &str {
        self.path.trim_end_matches('/').rsplit('/').next().unwrap_or_default()
    }
}

/// Everything about waiting, so tests needn't.
#[derive(Clone, Copy)]
struct Timing {
    /// One listing end to end, retries included: a connection that never
    /// answers would otherwise stall a whole walk.
    propfind: Duration,
    /// Silence during a download, not its length.
    idle: Duration,
    /// Base of the exponential wait after a 429 without a Retry-After.
    backoff: Duration,
}

const TIMING: Timing = Timing { propfind: Duration::from_secs(180), idle: Duration::from_secs(90), backoff: Duration::from_secs(1) };

/// Some backends rate-limit so hard that a lone listing can draw a 429.
const ATTEMPTS: u32 = 5;
/// However long a Retry-After asks for.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);

const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8" ?>
<D:propfind xmlns:D="DAV:"><D:prop><D:resourcetype/><D:getcontentlength/><D:getlastmodified/></D:prop></D:propfind>"#;

#[derive(Clone)]
pub struct Client {
    base: Url,
    username: String,
    password: String,
    http: Transfer,
    gate: Arc<HostGate>,
    timing: Timing,
}

impl Client {
    /// `insecure` skips TLS verification, for self-signed servers.
    pub fn new(base_url: &str, username: &str, password: &str, insecure: bool) -> Result<Self> {
        let base = Url::parse(base_url).with_context(|| format!("invalid webdav url {base_url:?}"))?;
        if !matches!(base.scheme(), "http" | "https") {
            bail!("webdav url must be http:// or https://, got {base_url:?}");
        }
        let host = format!("{}:{}", base.host_str().unwrap_or_default(), base.port_or_known_default().unwrap_or_default());
        Ok(Self {
            gate: HostGate::for_host(&host),
            base,
            username: username.into(),
            password: password.into(),
            http: Transfer::new(insecure)?,
            timing: TIMING,
        })
    }

    pub fn connect(c: &Connection) -> Result<Self> {
        if c.kind != Kind::WebDav {
            bail!("“{}” is an FTP or SFTP server; give “godl url” a link to what’s on it", c.name);
        }
        Self::new(&c.url, &c.username, &c.password, c.insecure)
    }

    /// The URL of a remote path. A trailing slash is kept: some servers
    /// only recognize a directory by it.
    pub fn url_for(&self, remote: &str) -> Url {
        let mut parts: Vec<&str> = vec![];
        for p in remote.split('/') {
            match p {
                "" | "." => {}
                ".." => drop(parts.pop()),
                p => parts.push(p),
            }
        }
        let mut u = self.base.clone();
        if let Ok(mut segs) = u.path_segments_mut() {
            segs.pop_if_empty().extend(parts);
            if remote.ends_with('/') {
                segs.push("");
            }
        }
        u
    }

    /// An `Authorization` header value, empty without credentials — for
    /// handing to a player rather than putting the password in a URL.
    pub fn auth_header(&self) -> String {
        if self.username.is_empty() && self.password.is_empty() {
            return String::new();
        }
        format!("Basic {}", BASE64_STANDARD.encode(format!("{}:{}", self.username, self.password)))
    }

    /// An authenticated request for a remote path.
    fn request(&self, http: &reqwest::Client, method: Method, remote: &str) -> RequestBuilder {
        let r = http.request(method, self.url_for(remote));
        match self.auth_header() {
            a if a.is_empty() => r,
            a => r.header("Authorization", a),
        }
    }

    /// "/dav/alice/Docs/a%20b" → "/Docs/a b", for a base of /dav/alice.
    fn relative(&self, href: &str) -> String {
        let path = match href.split_once("://") {
            Some((_, rest)) => rest.find('/').map_or("/", |i| &rest[i..]),
            None => href,
        };
        let path = percent_decode_str(path.split('?').next().unwrap_or(path)).decode_utf8_lossy().into_owned();
        let base = percent_decode_str(self.base.path()).decode_utf8_lossy().into_owned();
        let base = base.trim_end_matches('/');
        let rel = path.strip_prefix(base).filter(|r| r.is_empty() || r.starts_with('/')).unwrap_or(&path);
        if rel.starts_with('/') { rel.into() } else { format!("/{rel}") }
    }

    /// Sends a request, waiting out 429s. The gate's slot covers only the
    /// request and its headers: new requests are what draw a 429, and a
    /// slot held through a long transfer would starve every listing.
    async fn send(&self, req: impl Fn(&reqwest::Client) -> RequestBuilder) -> Result<Response> {
        for attempt in 0.. {
            let resp = {
                let _slot = self.gate.acquire().await;
                self.http.send(&req).await?
            };
            if resp.status() != StatusCode::TOO_MANY_REQUESTS || attempt + 1 == ATTEMPTS {
                return Ok(resp);
            }
            let delay = httpx::header(&resp, "retry-after")
                .and_then(|v| v.trim().parse().ok())
                .map_or(self.timing.backoff * 2u32.pow(attempt), Duration::from_secs)
                .min(MAX_RETRY_DELAY);
            self.gate.throttled(delay);
            tokio::time::sleep(jitter(delay)).await;
        }
        unreachable!("the last attempt returns")
    }

    async fn propfind(&self, remote: &str, depth: &str) -> Result<Vec<Entry>> {
        let method = Method::from_bytes(b"PROPFIND").expect("a valid method");
        let work = async {
            let resp = self
                .send(|c| {
                    self.request(c, method.clone(), remote)
                        .header("Depth", depth)
                        .header("Content-Type", "application/xml; charset=utf-8")
                        .body(PROPFIND_BODY)
                })
                .await?;
            if resp.status() != StatusCode::MULTI_STATUS {
                return Err(self.not_listed(remote, resp.status()));
            }
            let body = resp.bytes().await.map_err(httpx::plain)?;
            xml::parse(&body).with_context(|| format!("parsing PROPFIND response for {remote}"))
        };
        let found = match tokio::time::timeout(self.timing.propfind, work).await {
            Ok(r) => r?,
            Err(_) => bail!("the server didn't answer a listing of {remote} in time"),
        };
        let entry = |f: xml::Found| Entry { path: self.relative(&f.href), is_dir: f.is_dir, size: f.size, modified: f.modified };
        Ok(found.into_iter().map(entry).collect())
    }

    fn not_listed(&self, remote: &str, s: StatusCode) -> anyhow::Error {
        let why = httpx::refused(s);
        match s {
            StatusCode::UNAUTHORIZED if self.auth_header().is_empty() => anyhow!("the server asks for a username and password"),
            StatusCode::UNAUTHORIZED => anyhow!("the server doesn't accept the username and password"),
            // Any web page's answer to a question it doesn't know.
            StatusCode::OK | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {
                anyhow!("no WebDAV at this address: {why}. A folder shared by godl has it under /dav/")
            }
            _ => anyhow!("{remote}: {why}"),
        }
    }

    pub async fn stat(&self, remote: &str) -> Result<Entry> {
        self.propfind(remote, "0").await?.into_iter().next().with_context(|| format!("no such remote path: {remote}"))
    }

    /// A directory's immediate children.
    pub async fn list(&self, remote: &str) -> Result<Vec<Entry>> {
        let dir = if remote.ends_with('/') { remote.to_string() } else { format!("{remote}/") };
        let mut found = self.propfind(&dir, "1").await?;
        // The directory itself is always in the answer.
        let me = self.relative(self.url_for(&dir).path());
        found.retain(|e| e.path.trim_end_matches('/') != me.trim_end_matches('/'));
        Ok(found)
    }

    /// Every file under `root`. One level per request, since many servers
    /// refuse a listing of infinite depth.
    pub async fn walk(&self, root: &str) -> Result<Vec<Entry>> {
        let mut queue = vec![root.to_string()];
        let mut seen = HashSet::new();
        let mut files = vec![];
        let mut running = FuturesUnordered::new();
        loop {
            // The gate is what caps requests; more would only queue there.
            while running.len() < gate::DEFAULT_LIMIT
                && let Some(dir) = queue.pop()
            {
                if seen.insert(dir.trim_end_matches('/').to_string()) {
                    running.push(async move { self.list(&dir).await });
                }
            }
            let Some(listed) = running.next().await else { break };
            for e in listed? {
                if e.is_dir { queue.push(e.path) } else { files.push(e) }
            }
        }
        Ok(files)
    }

    /// Fetches a file to `local`, continuing from what's already there,
    /// and returns its size. `limits` are both waited on.
    pub async fn download(
        &self,
        remote: &str,
        local: &Path,
        limits: [Option<&Limiter>; 2],
        progress: &mut (dyn FnMut(i64) + Send),
    ) -> Result<i64> {
        let (file, mut written) = disk::wait(|| {
            if let Some(dir) = local.parent() {
                crate::folders::create(dir)?;
            }
            let file = fs::OpenOptions::new().create(true).write(true).truncate(false).open(local);
            let file = file.with_context(|| format!("opening {}", local.display()))?;
            let len = file.metadata()?.len();
            anyhow::Ok((file, len))
        })?;

        let resp = self
            .send(|c| {
                let r = self.request(c, Method::GET, remote);
                if written > 0 { r.header(RANGE, format!("bytes={written}-")) } else { r }
            })
            .await?;
        match resp.status() {
            StatusCode::PARTIAL_CONTENT => {}
            StatusCode::OK => {
                written = 0;
                disk::wait(|| file.set_len(0))?;
            }
            // Nothing past what's here: it was complete already.
            StatusCode::RANGE_NOT_SATISFIABLE if httpx::header(&resp, "content-range") == Some(format!("bytes */{written}").as_str()) => {
                progress(written as i64);
                return Ok(written as i64);
            }
            s => return Err(httpx::refused(s)),
        }
        let mut body = Body::new(resp);
        let mut last = Instant::now();
        loop {
            // Only the wait for data is timed: a limiter can hold a
            // healthy download longer than this.
            let Ok(data) = tokio::time::timeout(self.timing.idle, body.next()).await else {
                bail!("no data received for {}, giving up", crate::format::duration(self.timing.idle));
            };
            let Some(data) = data? else { break };
            limiter::wait_all(data.len(), limits).await;
            let n = data.len() as u64;
            disk::write_at(&file, &data, written)?;
            written += n;
            if last.elapsed() > Duration::from_millis(200) {
                progress(written as i64);
                last = Instant::now();
            }
        }
        progress(written as i64);
        Ok(written as i64)
    }
}

/// Splits a job's "connection:/remote/path" source.
pub fn split_source(source: &str) -> Option<(&str, String)> {
    let (conn, path) = source.split_once(':')?;
    if conn.is_empty() || path.is_empty() {
        return None;
    }
    Some((conn, if path.starts_with('/') { path.into() } else { format!("/{path}") }))
}

pub fn join_source(conn: &str, path: &str) -> String {
    format!("{conn}:{path}")
}

#[cfg(test)]
pub(crate) mod tests;
