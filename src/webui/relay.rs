//! Stands between ffmpeg and a site that slows down long downloads.
//!
//! YouTube sends the start of an answer fast and then drips the rest out
//! at about the video's own bitrate, so a player reading one long answer
//! never gets ahead and stutters. yt-dlp gets round it by asking for a
//! few MB at a time, and says which streams need it. ffmpeg can't do
//! that, so here it reads a loopback URL whose answer is put together
//! from such requests. Nothing is buffered: ffmpeg's pace sets the speed.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use tokio::{net::TcpListener, sync::OnceCell};

use crate::{
    httpserve::{self, random_token, text},
    httpx,
};

/// How long the site may say nothing while something is waiting for it.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Relay {
    server: OnceCell<(SocketAddr, httpserve::Server)>,
    targets: Targets,
}

type Targets = Arc<Mutex<HashMap<String, Arc<Target>>>>;

struct Target {
    url: String,
    user_agent: String,
    chunk: u64,
    client: reqwest::Client,
    created: Instant,
}

impl Relay {
    /// The address to read `url` from instead. It works for `ttl`, and
    /// only on this machine.
    pub async fn url(&self, url: &str, user_agent: &str, chunk: u64, ttl: Duration) -> Result<String> {
        let start = async || {
            let listener = TcpListener::bind("127.0.0.1:0").await.context("starting the stream relay")?;
            let addr = listener.local_addr()?;
            let app = Router::new().route("/{token}", get(serve)).with_state(self.targets.clone());
            anyhow::Ok((addr, httpserve::Server::start(listener, None, app)))
        };
        let (addr, _) = self.server.get_or_try_init(start).await?;
        let target = Target {
            url: url.into(),
            user_agent: user_agent.into(),
            chunk,
            client: httpx::transfer_client(false)?,
            created: Instant::now(),
        };
        let token = random_token();
        let mut targets = self.targets.lock().unwrap();
        targets.retain(|_, t| t.created.elapsed() < ttl);
        targets.insert(token.clone(), Arc::new(target));
        Ok(format!("http://{addr}/{token}"))
    }
}

/// Part of the stream, and the length of all of it if the site said.
struct Piece {
    resp: reqwest::Response,
    total: Option<u64>,
}

impl Target {
    async fn fetch(&self, pos: u64, last: Option<u64>) -> Result<Piece> {
        let end = pos + self.chunk - 1;
        let mut req = self.client.get(&self.url).header(header::RANGE, format!("bytes={pos}-{}", last.map_or(end, |l| l.min(end))));
        if !self.user_agent.is_empty() {
            req = req.header(header::USER_AGENT, &self.user_agent);
        }
        let resp = httpx::header_timeout(req).await?;
        let total = match resp.status() {
            StatusCode::PARTIAL_CONTENT => httpx::header(&resp, "content-range").and_then(content_range_total),
            // Ranges mean nothing to this site: here's all of it.
            StatusCode::OK if pos == 0 => resp.content_length(),
            s => bail!("the site answered {}", httpx::status_text(s)),
        };
        Ok(Piece { resp, total })
    }
}

async fn serve(State(targets): State<Targets>, Path(token): Path<String>, method: Method, headers: HeaderMap) -> Response {
    let Some(target) = targets.lock().unwrap().get(&token).cloned() else {
        return text(StatusCode::NOT_FOUND, "not found");
    };
    let range = headers.get(header::RANGE).and_then(|r| parse_range(r.to_str().ok()?)).filter(|_| method != Method::HEAD);
    let (start, asked) = range.unwrap_or((0, None));
    // The answer's headers need the length, which comes with the first
    // piece.
    let first = match target.fetch(start, asked).await {
        Ok(p) => p,
        Err(e) => return text(StatusCode::BAD_GATEWAY, &format!("{e:#}")),
    };
    let mut h = HeaderMap::new();
    h.insert(header::ACCEPT_RANGES, header::HeaderValue::from_static("bytes"));
    if let Some(t) = first.resp.headers().get(header::CONTENT_TYPE) {
        h.insert(header::CONTENT_TYPE, t.clone());
    }
    let mut status = StatusCode::OK;
    let last = first.total.filter(|t| *t > start).map(|total| {
        let last = asked.map_or(total - 1, |a| a.min(total - 1));
        h.insert(header::CONTENT_LENGTH, (last - start + 1).into());
        if range.is_some() {
            status = StatusCode::PARTIAL_CONTENT;
            h.insert(header::CONTENT_RANGE, format!("bytes {start}-{last}/{total}").parse().expect("digits"));
        }
        last
    });
    let body = if method == Method::HEAD { Body::empty() } else { Body::from_stream(pieces(target, first.resp, start, last)) };
    (status, h, body).into_response()
}

/// Everything up to `last`; without one, whatever is in the first piece.
fn pieces(
    target: Arc<Target>,
    mut piece: reqwest::Response,
    mut pos: u64,
    last: Option<u64>,
) -> impl futures_util::Stream<Item = Result<bytes::Bytes>> {
    async_stream::try_stream! {
        loop {
            let from = pos;
            while let Some(mut data) = tokio::time::timeout(IDLE_TIMEOUT, piece.chunk()).await.context("the site stopped sending")?? {
                if let Some(last) = last {
                    data.truncate((last + 1 - pos).min(data.len() as u64) as usize);
                }
                pos += data.len() as u64;
                yield data;
            }
            match last {
                Some(last) if pos <= last && pos > from => piece = target.fetch(pos, Some(last)).await?.resp,
                _ => return,
            }
        }
    }
}

/// "bytes=start-[end]"; anything else means the whole stream.
fn parse_range(h: &str) -> Option<(u64, Option<u64>)> {
    let (a, b) = h.strip_prefix("bytes=")?.split_once('-')?;
    let start = a.parse().ok()?;
    match b {
        "" => Some((start, None)),
        b => b.parse().ok().filter(|end| *end >= start).map(|end| (start, Some(end))),
    }
}

fn content_range_total(h: &str) -> Option<u64> {
    let (range, total) = h.strip_prefix("bytes ")?.split_once('/')?;
    range.contains('-').then(|| total.parse().ok())?
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use bytes::Bytes;

    use super::*;
    use crate::testutil::{Reply, serve as site};

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stream_is_put_together_from_pieces() {
        let data: Bytes = (0..1u32 << 18).flat_map(u32::to_le_bytes).collect::<Vec<_>>().into();
        let largest = Arc::new(AtomicU64::new(0));
        let (d, l) = (data.clone(), largest.clone());
        let src = site(move |r| {
            assert_eq!(r.header("user-agent"), "godl-test");
            let rep = Reply::file(&r, &d);
            l.fetch_max(rep.body.len() as u64, Ordering::SeqCst);
            rep.with("Content-Type", "video/mp4")
        })
        .await;
        let relay = Relay::default();
        let hour = Duration::from_secs(3600);
        let url = relay.url(&src.url("/v"), "godl-test", 100 << 10, hour).await.unwrap();
        let get = async |range: Option<&str>| {
            let mut r = httpx::client(hour).unwrap().get(&url);
            if let Some(v) = range {
                r = r.header("range", v);
            }
            let r = r.send().await.unwrap();
            let range = httpx::header(&r, "content-range").unwrap_or_default().to_string();
            assert_eq!(httpx::header(&r, "content-type"), Some("video/mp4"));
            (r.status().as_u16(), range, r.bytes().await.unwrap())
        };
        assert!(get(None).await == (200, String::new(), data.clone()));
        assert!(get(Some("bytes=500000-")).await == (206, "bytes 500000-1048575/1048576".into(), data.slice(500_000..)));
        assert!(get(Some("bytes=10-300009")).await == (206, "bytes 10-300009/1048576".into(), data.slice(10..300_010)));
        assert_eq!(largest.load(Ordering::SeqCst), 100 << 10);
        let head = httpx::client(hour).unwrap().head(&url).send().await.unwrap();
        assert_eq!(httpx::header(&head, "content-length"), Some("1048576"));

        let bad = url.rsplit_once('/').unwrap().0.to_string() + "/nope";
        assert_eq!(reqwest::get(bad).await.unwrap().status(), 404);
        relay.url("http://x", "", 1, Duration::ZERO).await.unwrap();
        assert_eq!(relay.targets.lock().unwrap().len(), 1, "expired ones are forgotten");
    }

    #[tokio::test]
    async fn a_site_without_ranges() {
        let src = site(|_| Reply::ok("0123456789")).await;
        let relay = Relay::default();
        let url = relay.url(&src.url("/"), "", 4, Duration::from_secs(60)).await.unwrap();
        assert_eq!(reqwest::get(&url).await.unwrap().text().await.unwrap(), "0123456789");
        let c = httpx::client(Duration::from_secs(9)).unwrap();
        assert_eq!(c.get(&url).header("range", "bytes=5-").send().await.unwrap().status(), 502);
    }

    #[test]
    fn reads_content_range() {
        assert_eq!(content_range_total("bytes 0-99/1000"), Some(1000));
        assert_eq!(content_range_total("bytes */1000"), None);
        assert_eq!(content_range_total("bytes 0-99/*"), None);
    }
}
