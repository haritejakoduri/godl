//! The HTTP clients the rest of godl uses. A whole-request deadline is
//! right for a release manifest and catastrophic for a 40GB file, so the
//! two are built separately.

use std::{error::Error, net::IpAddr, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use bytes::{Bytes, BytesMut};
use reqwest::{
    Client, Method, RequestBuilder, Response, StatusCode,
    header::{HeaderMap, HeaderValue, LOCATION, RANGE},
    redirect::Policy,
};
use url::Url;

use crate::{proxy, reqhdr::HeaderSet};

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
    // Without one, it goes by what the system says.
    match proxy::current() {
        Some(p) => plain_builder(insecure).proxy(by(p)),
        None => plain_builder(insecure),
    }
}

fn by(p: std::sync::Arc<proxy::Proxy>) -> reqwest::Proxy {
    reqwest::Proxy::custom(move |url| p.of(url).cloned())
}

/// For trying a proxy out.
pub fn through(p: proxy::Proxy) -> Result<Client> {
    plain_builder(false).redirect(Policy::none()).proxy(by(p.into())).build().context("building an HTTP client")
}

fn plain_builder(insecure: bool) -> reqwest::ClientBuilder {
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
    /// Whether it may reach what's at home.
    home: bool,
}

impl Transfer {
    /// `insecure` skips TLS verification, for self-signed servers.
    pub fn new(insecure: bool) -> Result<Self> {
        Self::with(insecure, true, true)
    }

    /// For downloads carrying a job's own headers, whose redirects
    /// [`fetch`] follows itself so credentials are re-decided at each hop.
    pub fn for_job() -> Result<Self> {
        Self::with(false, false, true)
    }

    fn with(insecure: bool, redirects: bool, home: bool) -> Result<Self> {
        let client = Self::builder(insecure, redirects, home).http1_only().build().context("building an HTTP client")?;
        Ok(Self { client, insecure, redirects, home })
    }

    fn builder(insecure: bool, redirects: bool, home: bool) -> reqwest::ClientBuilder {
        let b = builder(insecure).redirect(if redirects { Policy::default() } else { Policy::none() });
        if home { b } else { b.dns_resolver(std::sync::Arc::new(PublicOnly(proxy::current()))) }
    }

    /// Sends the request `make` describes, and once more with a client for
    /// HTTP/2 to the few servers that speak nothing else.
    pub async fn send(&self, make: impl Fn(&Client) -> RequestBuilder) -> Result<Response> {
        let mut sent = header_timeout(make(&self.client)).await?;
        if sent.as_ref().is_err_and(refused_http1) {
            let b = Self::builder(self.insecure, self.redirects, self.home).http2_initial_stream_window_size(HTTP2_WINDOW);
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

/// Whether an address is out on the internet, and not on this machine or
/// the network it's in.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let [first, second, ..] = a.octets();
            let carrier = first == 100 && second & 0xc0 == 64;
            !(a.is_private() || a.is_loopback() || a.is_link_local() || a.is_multicast() || a.is_broadcast() || first == 0 || carrier)
        }
        IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(a) => is_public(a.into()),
            None => !(a.is_loopback() || a.is_unspecified() || a.is_multicast() || a.is_unique_local() || a.is_unicast_link_local()),
        },
    }
}

fn literal(url: &Url) -> Option<IpAddr> {
    url.host_str()?.trim_matches(['[', ']']).parse().ok()
}

/// Whether something from `from` may have godl ask for `url`: nothing at
/// home, unless it's there itself.
pub fn may_lead(from: &str, url: &str) -> bool {
    let Ok(url) = Url::parse(url) else { return false };
    let web = matches!(url.scheme(), "http" | "https");
    web && (!at_home(&url) || Url::parse(from).is_ok_and(|f| f.host_str() == url.host_str()))
}

/// Finds addresses, leaving out those at home, but for the proxy's own.
struct PublicOnly(Option<std::sync::Arc<proxy::Proxy>>);

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let proxy = self.0.as_ref().is_some_and(|p| p.host().eq_ignore_ascii_case(name.as_str()));
        Box::pin(async move {
            let all = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let found: Vec<_> = all.filter(|a| proxy || is_public(a.ip())).collect();
            if found.is_empty() {
                return Err("it leads to an address in the home network".into());
            }
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Whether the user means something in their own network by it.
pub fn at_home(url: &Url) -> bool {
    let Some(host) = url.host_str() else { return false };
    let names = [".local", ".lan", ".home", ".internal", ".home.arpa", ".localdomain"];
    literal(url).map_or_else(|| !host.contains('.') || names.iter().any(|n| host.ends_with(n)), |ip| !is_public(ip))
}

/// Fetches `url`, which came with something from `from`. That may be
/// someone else's file, which mustn't be used to reach what's on the
/// user's own network: neither by what's in it, nor by a redirect. Only
/// the server the user named may be there, if `typed` says that `url` is
/// all theirs, or if it's plain that they meant one at home.
pub async fn get_from(url: &str, from: &str, typed: bool) -> Result<Response> {
    get_if_changed(url, from, typed, &[]).await
}

/// The same, with headers that say what's here of it already.
pub async fn get_if_changed(url: &str, from: &str, typed: bool, known: &[(&str, &str)]) -> Result<Response> {
    let mut url = Url::parse(url).context("invalid URL")?;
    let from = Url::parse(from).ok();
    for _ in 0..=MAX_REDIRECTS {
        if !matches!(url.scheme(), "http" | "https") {
            bail!("that isn’t an address on the web");
        }
        let home = from.as_ref().is_some_and(|f| f.host_str() == url.host_str() && (typed || at_home(f)));
        if !home && literal(&url).is_some_and(|ip| !is_public(ip)) {
            bail!("it leads to an address in the home network");
        }
        let with = |r: RequestBuilder| known.iter().filter(|(_, v)| !v.is_empty()).fold(r, |r, (name, value)| r.header(*name, *value));
        let resp = Transfer::with(false, false, home)?.send(|c| with(c.get(url.clone()))).await?;
        let location = match resp.status().as_u16() {
            301 | 302 | 303 | 307 | 308 => resp.headers().get(LOCATION),
            _ => None,
        };
        let Some(location) = location else { return Ok(resp) };
        url = url.join(&String::from_utf8_lossy(location.as_bytes())).context("following a redirect")?;
    }
    bail!("stopped after {MAX_REDIRECTS} redirects")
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[tokio::test]
    async fn what_is_at_home_is_left_alone() {
        for home in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_public(home.parse().unwrap()), "{home}");
        }
        assert!(is_public("93.184.216.34".parse().unwrap()) && is_public("2606:2800::1".parse().unwrap()));
        let web = "http://tv.example.com/list";
        for url in ["http://127.0.0.1:1/", "http://[::1]/", "http://localhost:1/", "http://2130706433/"] {
            let e = get_from(url, web, false).await.unwrap_err().to_string();
            assert!(e.contains("home network"), "{url}: {e}");
        }
        assert!(get_from("file:///etc/passwd", "file:///etc/passwd", true).await.is_err());
        for (url, home) in
            [("http://nas/", true), ("http://nas.local:80/", true), ("http://[fd00::1]/", true), (web, false), ("http://9.9.9.9/", false)]
        {
            assert_eq!(at_home(&Url::parse(url).unwrap()), home, "{url}");
        }
    }

    #[tokio::test]
    async fn nor_is_it_reached_by_a_redirect() {
        let srv = crate::testutil::serve(|r| match r.path.as_str() {
            "/away" => crate::testutil::Reply::status(302)
                .with("Location", format!("http://localhost:{}/", r.header("host").rsplit(':').next().unwrap())),
            "/on" => crate::testutil::Reply::status(302).with("Location", "/"),
            _ => crate::testutil::Reply::ok("here"),
        })
        .await;
        let get = async |from: &str, path: &str, typed| get_from(&srv.url(path), from, typed).await.map(|r| r.status().as_u16());
        assert_eq!(get(&srv.url(""), "/on", true).await.unwrap(), 200);
        assert_eq!(get(&srv.url(""), "/on", false).await.unwrap(), 200, "the list is at home itself");
        for typed in [true, false] {
            let e = get(&srv.url(""), "/away", typed).await.unwrap_err().to_string();
            assert!(e.contains("home network"), "{e}");
        }
    }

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
