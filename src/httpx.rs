//! The HTTP clients the rest of godl uses. A whole-request deadline is
//! right for a release manifest and catastrophic for a 40GB file, so the
//! two are built separately.

use std::{error::Error, sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use bytes::{Bytes, BytesMut};
use reqwest::{
    Client, Method, RequestBuilder, Response, StatusCode,
    header::{HeaderMap, HeaderValue, LOCATION, RANGE},
    redirect::Policy,
};
use tokio::runtime::{Handle, RuntimeFlavor};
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

/// How much a server may send ahead over HTTP/2.
const HTTP2_WINDOW: u32 = 16 << 20;

/// How much a transfer hands to disk and the rate limiter at once.
pub const COPY_SIZE: usize = 256 * 1024;
/// How long [`Body`] holds back what it has while gathering that much.
const GATHER_TIME: Duration = Duration::from_millis(50);

/// Picks the TLS implementation. More than one is compiled in through
/// dependencies, and rustls refuses to guess between them.
///
/// Most servers go by the client's order of ciphers, which here is the
/// cheapest first, as browsers have it: rustls would put AES-256 ahead of
/// AES-128, and both ahead of ChaCha20 even without hardware for AES.
pub fn init_tls() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut p = rustls::crypto::aws_lc_rs::default_provider();
        let aes = has_aes();
        p.cipher_suites.sort_by_key(|c| cipher_rank(&format!("{:?}", c.suite()), aes));
        let _ = p.install_default();
    });
}

/// Keeps TLS 1.3 ahead of 1.2, whose names have a "WITH".
fn cipher_rank(name: &str, aes: bool) -> (bool, u8) {
    let cost = match name {
        n if n.contains("CHACHA20") => 1,
        n if n.contains("AES_128") => 2 * u8::from(!aes),
        _ => 3,
    };
    (name.contains("WITH"), cost)
}

fn has_aes() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    return std::arch::is_x86_feature_detected!("aes");
    #[cfg(target_arch = "aarch64")]
    return std::arch::is_aarch64_feature_detected!("aes");
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
    false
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

/// What file content is fetched with. There's no deadline on a request as
/// a whole, but a server that says nothing still fails.
///
/// It speaks HTTP/1.1, which gives every piece of a file a connection of
/// its own. Over HTTP/2 they'd share one, and only so much of them may be
/// on its way at a time: over any distance, a fraction of the speed.
#[derive(Clone)]
pub struct Transfer {
    client: Client,
    insecure: bool,
    redirects: bool,
}

impl Transfer {
    /// `insecure` skips TLS verification, for self-signed servers.
    pub fn new(insecure: bool) -> Result<Self> {
        Self::with(insecure, true)
    }

    /// For downloads carrying a job's own headers, whose redirects
    /// [`fetch`] follows itself so credentials are re-decided at each hop.
    pub fn for_job() -> Result<Self> {
        Self::with(false, false)
    }

    fn with(insecure: bool, redirects: bool) -> Result<Self> {
        let client = Self::builder(insecure, redirects).http1_only().build().context("building an HTTP client")?;
        Ok(Self { client, insecure, redirects })
    }

    fn builder(insecure: bool, redirects: bool) -> reqwest::ClientBuilder {
        builder(insecure).redirect(if redirects { Policy::default() } else { Policy::none() })
    }

    /// Sends the request `make` describes, and once more with a client for
    /// HTTP/2 to the few servers that speak nothing else.
    pub async fn send(&self, make: impl Fn(&Client) -> RequestBuilder) -> Result<Response> {
        let mut sent = header_timeout(make(&self.client)).await?;
        if sent.as_ref().is_err_and(refused_http1) {
            let b = Self::builder(self.insecure, self.redirects).http2_initial_stream_window_size(HTTP2_WINDOW);
            let client = b.http2_initial_connection_window_size(HTTP2_WINDOW).build().context("building an HTTP client")?;
            sent = header_timeout(make(&client)).await?;
        }
        sent.map_err(plain)
    }
}

/// Whether the server ended the TLS handshake for want of a protocol both
/// sides speak.
fn refused_http1(e: &reqwest::Error) -> bool {
    causes(e).any(|mut e| {
        // Not in the chain: what an io::Error is made from.
        while let Some(inner) = e.downcast_ref::<std::io::Error>().and_then(|e| e.get_ref()) {
            e = inner;
        }
        e.downcast_ref() == Some(&rustls::Error::AlertReceived(rustls::AlertDescription::NoApplicationProtocol))
    })
}

/// For a short, bounded exchange.
pub fn client(timeout: Duration) -> Result<Client> {
    builder(false).timeout(timeout).build().context("building an HTTP client")
}

/// Sends a request, failing if the headers don't arrive in time.
async fn header_timeout(req: RequestBuilder) -> Result<reqwest::Result<Response>> {
    let sent = tokio::time::timeout(HEADER_TIMEOUT, req.send()).await;
    sent.map_err(|_| anyhow!("timed out waiting for the server to answer"))
}

fn causes(e: &reqwest::Error) -> impl Iterator<Item = &(dyn Error + 'static)> {
    std::iter::successors(Some(e as &(dyn Error + 'static)), |&e| e.source())
}

/// What went wrong with a request, as someone waiting for a download wants
/// to read it: the innermost cause. The layers around that only say that it
/// went wrong, and one of them the URL, which can hold a token.
pub fn plain(e: reqwest::Error) -> anyhow::Error {
    let e = e.without_url();
    let cause = causes(&e).last().map(|c| c.to_string()).unwrap_or_default();
    let cause = cause.split(" (os error").next().unwrap_or_default();
    if e.is_connect() { anyhow!("couldn't connect: {cause}") } else { anyhow!("{cause}") }
}

/// For an answer other than what was asked for.
pub fn refused(s: StatusCode) -> anyhow::Error {
    anyhow!("the server answered {}", status_text(s))
}

fn same_site(original: &Url, next: &Url) -> bool {
    match (original.host_str(), next.host_str()) {
        (Some(a), Some(b)) => a == b || b.ends_with(&format!(".{a}")),
        _ => false,
    }
}

/// Requests `url` with a job's headers, following redirects. `client`
/// must come from [`Transfer::for_job`].
pub async fn fetch(client: &Transfer, method: Method, url: &str, headers: Option<&HeaderSet>, range: Option<&str>) -> Result<Response> {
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
        let resp = client.send(|c| c.request(method.clone(), current.clone()).headers(map.clone())).await?;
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

/// Reads a response body in batches of about [`COPY_SIZE`], or as much as
/// comes within [`GATHER_TIME`], so disk writes and limiter waits aren't
/// paid per network packet.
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
        let deadline = tokio::time::sleep(GATHER_TIME);
        tokio::pin!(deadline);
        while self.end.is_none() && buf.len() < COPY_SIZE {
            let chunk = if buf.is_empty() {
                let c = self.resp.chunk().await;
                deadline.as_mut().reset(tokio::time::Instant::now() + GATHER_TIME);
                c
            } else {
                tokio::select! {
                    biased;
                    c = self.resp.chunk() => c,
                    _ = &mut deadline => break,
                }
            };
            match chunk {
                Ok(Some(c)) if buf.is_empty() && c.len() >= COPY_SIZE => return Ok(Some(c)),
                Ok(Some(c)) => {
                    if buf.is_empty() {
                        buf.reserve(COPY_SIZE + c.len());
                    }
                    buf.extend_from_slice(&c);
                }
                Ok(None) => self.end = Some(None),
                Err(e) => self.end = Some(Some(plain(e))),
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

/// Writes `data` at `pos` in a way that a slow disk can't stall every
/// other transfer. Where possible that means moving the others to another
/// thread rather than this, whose processor has the data at hand.
pub async fn write_at(file: &Arc<std::fs::File>, data: Bytes, pos: u64) -> std::io::Result<()> {
    if Handle::current().runtime_flavor() == RuntimeFlavor::MultiThread {
        return tokio::task::block_in_place(|| write_all_at(file, &data, pos));
    }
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

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[test]
    fn cheapest_cipher_first() {
        let order = |aes| {
            let mut all = [
                "TLS13_AES_256_GCM_SHA384",
                "TLS13_AES_128_GCM_SHA256",
                "TLS13_CHACHA20_POLY1305_SHA256",
                "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384",
                "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256",
                "TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256",
            ];
            all.sort_by_key(|n| cipher_rank(n, aes));
            all.map(|n| (n.contains("WITH"), n.split('_').find(|p| matches!(*p, "128" | "256" | "CHACHA20")).unwrap()))
        };
        let both = |a, b, c| [(false, a), (false, b), (false, c), (true, a), (true, b), (true, c)];
        assert_eq!(order(true), both("128", "CHACHA20", "256"));
        assert_eq!(order(false), both("CHACHA20", "128", "256"));
        // The names really look like that.
        let suites = rustls::crypto::aws_lc_rs::default_provider().cipher_suites;
        let names: Vec<_> = suites.iter().map(|c| format!("{:?}", c.suite())).collect();
        assert!(names.iter().any(|n| n == "TLS13_AES_128_GCM_SHA256"), "{names:?}");
        assert!(names.iter().any(|n| n == "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256"), "{names:?}");
    }

    /// HTTP/1.1 wherever it's spoken, whatever the server would rather.
    #[tokio::test]
    async fn only_uses_http2_where_it_must() {
        let serve = async |protocols: &[&str]| {
            let mut tls = (*crate::webcert::throwaway("127.0.0.1").unwrap().tls).clone();
            tls.alpn_protocols = protocols.iter().map(|p| p.as_bytes().into()).collect();
            let tls = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("https://{}/", l.local_addr().unwrap());
            tokio::spawn(async move {
                while let Ok((sock, _)) = l.accept().await {
                    let Ok(sock) = tls.accept(sock).await else { continue };
                    let http2 = sock.get_ref().1.alpn_protocol() == Some(b"h2");
                    let io = hyper_util::rt::TokioIo::new(sock);
                    let answer = hyper::service::service_fn(async |r: hyper::Request<_>| {
                        let _: &hyper::body::Incoming = r.body();
                        anyhow::Ok(hyper::Response::new(format!("{:?}", r.headers().get("range")) + r.method().as_str()))
                    });
                    let _ = if http2 {
                        hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new()).serve_connection(io, answer).await
                    } else {
                        hyper::server::conn::http1::Builder::new().serve_connection(io, answer).await
                    };
                }
            });
            url
        };
        let client = Transfer::new(true).unwrap();
        for (protocols, want) in [
            (&["h2", "http/1.1"][..], reqwest::Version::HTTP_11),
            (&["http/1.1"], reqwest::Version::HTTP_11),
            (&[], reqwest::Version::HTTP_11),
            (&["h2"], reqwest::Version::HTTP_2),
        ] {
            let url = serve(protocols).await;
            let r = fetch(&client, Method::GET, &url, None, Some("bytes=1-2")).await.unwrap();
            assert_eq!(r.version(), want, "{protocols:?}");
            assert_eq!(r.text().await.unwrap(), "Some(\"bytes=1-2\")GET");
        }
        // The second try is as strict about certificates as the first.
        let (url, tries) = (serve(&["h2"]).await, std::cell::Cell::new(0));
        let get = |c: &Client| {
            tries.set(tries.get() + 1);
            c.get(&url)
        };
        assert!(Transfer::new(false).unwrap().send(get).await.is_err());
        assert_eq!(tries.get(), 2, "refused for its protocol, then for its certificate");
    }

    /// Packets close together come as one batch; a pause ends it, and
    /// what came before an error isn't lost.
    #[tokio::test]
    async fn body_gathers_but_does_not_wait_for_long() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let _ = c.read(&mut [0; 4096]).await;
            c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n").await.unwrap();
            for part in ["a", "b", "c"] {
                c.write_all(part.as_bytes()).await.unwrap();
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(GATHER_TIME * 6).await;
            c.write_all(b"d").await.unwrap();
        });
        let mut body = Body::new(client(Duration::from_secs(10)).unwrap().get(url).send().await.unwrap());
        let start = std::time::Instant::now();
        assert_eq!(body.next().await.unwrap().unwrap(), "abc");
        assert!(start.elapsed() < GATHER_TIME * 5, "{:?}", start.elapsed());
        assert_eq!(body.next().await.unwrap().unwrap(), "d");
        assert!(body.next().await.is_err());
    }

    #[tokio::test]
    async fn errors_are_short_and_do_not_give_the_url_away() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/?token=secret", l.local_addr().unwrap());
        drop(l);
        let e = Transfer::new(false).unwrap().send(|c| c.get(&url)).await.unwrap_err();
        let text = format!("{e:#}");
        assert!(text.starts_with("couldn't connect: "), "{text}");
        assert!(!text.contains("secret") && !text.contains("os error") && !text.contains("client error"), "{text}");
    }
}
