//! The HTTP clients the rest of godl uses. A whole-request deadline is
//! right for a release manifest and catastrophic for a 40GB file, so the
//! two are built separately.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use bytes::{Bytes, BytesMut};
use futures_util::FutureExt;
use reqwest::{
    Client, Method, Response, StatusCode,
    header::{HeaderMap, HeaderValue, LOCATION, RANGE},
    redirect::Policy,
};
use url::Url;

use crate::reqhdr::HeaderSet;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Bounds the wait for response headers, not the body: a server that
/// accepts and then says nothing fails, a slow transfer is untouched.
const HEADER_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_REDIRECTS: usize = 10;

pub const METADATA_TIMEOUT: Duration = Duration::from_secs(30);
/// For yt-dlp, ffmpeg and godl releases, on slow links too.
pub const BINARY_FETCH_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// How much a transfer hands to disk and the rate limiter at once.
pub const COPY_SIZE: usize = 256 * 1024;

/// Picks the TLS implementation. More than one is compiled in through
/// dependencies, and rustls refuses to guess between them.
pub fn init_tls() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

fn builder(insecure: bool) -> reqwest::ClientBuilder {
    init_tls();
    Client::builder()
        .user_agent(concat!("godl/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_keepalive(Duration::from_secs(30))
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(16)
        .http1_title_case_headers()
        .tls_danger_accept_invalid_certs(insecure)
}

/// For file content: no deadline on the request as a whole. Use
/// [`header_timeout`] or [`fetch`] so a silent server still fails.
pub fn transfer_client(insecure: bool) -> Result<Client> {
    builder(insecure).build().context("building an HTTP client")
}

/// For downloads carrying a job's own headers, whose redirects [`fetch`]
/// follows itself so credentials are re-decided at each hop.
pub fn job_client() -> Result<Client> {
    builder(false).redirect(Policy::none()).build().context("building an HTTP client")
}

/// For a short, bounded exchange.
pub fn client(timeout: Duration) -> Result<Client> {
    builder(false).timeout(timeout).build().context("building an HTTP client")
}

/// Sends a request, failing if the headers don't arrive in time. Errors
/// omit the URL, which can hold a token.
pub async fn header_timeout(req: reqwest::RequestBuilder) -> Result<Response> {
    match tokio::time::timeout(HEADER_TIMEOUT, req.send()).await {
        Ok(r) => Ok(r.map_err(reqwest::Error::without_url)?),
        Err(_) => bail!("timed out waiting for the server to answer"),
    }
}

fn same_site(original: &Url, next: &Url) -> bool {
    match (original.host_str(), next.host_str()) {
        (Some(a), Some(b)) => a == b || b.ends_with(&format!(".{a}")),
        _ => false,
    }
}

/// Requests `url` with a job's headers, following redirects. `client`
/// must come from [`job_client`].
pub async fn fetch(client: &Client, method: Method, url: &str, headers: Option<&HeaderSet>, range: Option<&str>) -> Result<Response> {
    let original = Url::parse(url).context("invalid URL")?;
    let mut current = original.clone();
    let mut trusted = true;
    for _ in 0..=MAX_REDIRECTS {
        let mut map = HeaderMap::new();
        if let Some(h) = headers {
            h.apply(&mut map, &current, trusted);
        }
        if let Some(r) = range {
            map.insert(RANGE, HeaderValue::from_str(r)?);
        }
        let resp = header_timeout(client.request(method.clone(), current.clone()).headers(map)).await?;
        let status = resp.status();
        let location = match status.as_u16() {
            301 | 302 | 303 | 307 | 308 => resp.headers().get(LOCATION),
            _ => None,
        };
        let Some(location) = location else { return Ok(resp) };
        let location = String::from_utf8_lossy(location.as_bytes());
        current = current.join(&location).context("following a redirect")?;
        if !matches!(current.scheme(), "http" | "https") {
            bail!("refusing to follow a redirect to {}:", current.scheme());
        }
        trusted = trusted && same_site(&original, &current);
    }
    bail!("stopped after {MAX_REDIRECTS} redirects")
}

/// The body length the server declared, or -1.
pub fn content_length(resp: &Response) -> i64 {
    // From the header, not Response::content_length, which is the *body*
    // size: zero for HEAD.
    header(resp, "content-length").and_then(|v| v.parse().ok()).unwrap_or(-1)
}

pub fn header<'a>(resp: &'a Response, name: &str) -> Option<&'a str> {
    resp.headers().get(name)?.to_str().ok()
}

/// "404 Not Found".
pub fn status_text(s: StatusCode) -> String {
    match s.canonical_reason() {
        Some(r) => format!("{} {r}", s.as_u16()),
        None => s.as_u16().to_string(),
    }
}

/// Reads a response body in batches of up to [`COPY_SIZE`], so disk
/// writes and limiter waits aren't paid per network packet, without ever
/// waiting for a batch to fill.
pub struct Body {
    resp: Response,
    end: Option<Option<anyhow::Error>>,
}

impl Body {
    pub fn new(resp: Response) -> Self {
        Self { resp, end: None }
    }

    /// The next batch, or `None` at the end. An error is reported only
    /// after everything received before it has been handed over.
    pub async fn next(&mut self) -> Result<Option<Bytes>> {
        let mut buf = BytesMut::new();
        while self.end.is_none() && buf.len() < COPY_SIZE {
            let chunk = if buf.is_empty() {
                self.resp.chunk().await
            } else {
                match self.resp.chunk().now_or_never() {
                    Some(c) => c,
                    None => break,
                }
            };
            match chunk {
                Ok(Some(c)) if buf.is_empty() && c.len() >= COPY_SIZE => return Ok(Some(c)),
                Ok(Some(c)) => buf.extend_from_slice(&c),
                Ok(None) => self.end = Some(None),
                Err(e) => self.end = Some(Some(e.without_url().into())),
            }
        }
        if !buf.is_empty() {
            return Ok(Some(buf.freeze()));
        }
        match self.end.replace(None).flatten() {
            Some(e) => Err(e),
            None => Ok(None),
        }
    }
}

/// Writes `data` at `pos` off the async threads, so a slow disk can't
/// stall every other transfer.
pub async fn write_at(file: &Arc<std::fs::File>, data: Bytes, pos: u64) -> std::io::Result<()> {
    let file = file.clone();
    tokio::task::spawn_blocking(move || write_all_at(&file, &data, pos)).await.map_err(std::io::Error::other)?
}

/// Writes all of `data` at `pos`, leaving the file's own position alone.
#[cfg(unix)]
pub fn write_all_at(f: &std::fs::File, data: &[u8], pos: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(f, data, pos)
}

#[cfg(windows)]
pub fn write_all_at(f: &std::fs::File, mut data: &[u8], mut pos: u64) -> std::io::Result<()> {
    while !data.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_write(f, data, pos)?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        data = &data[n..];
        pos += n as u64;
    }
    Ok(())
}
