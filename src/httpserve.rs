//! What godl's HTTP servers have in common: listening, credentials, and
//! sending one file or stream, a range of it if asked.

use std::{
    io::{self, ErrorKind, SeekFrom},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWrite},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use tokio_util::{io::ReaderStream, sync::CancellationToken};

use crate::kinds;

const COPY_SIZE: usize = 128 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// For a client that connects and then sends its request byte by byte,
/// or never.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a listener on this machine gets to answer.
const KNOCK_TIMEOUT: Duration = Duration::from_secs(1);

/// Someone who'd like a door to be looked at, and hears once it has been.
type Knock = oneshot::Sender<()>;

/// All that are open, for [`wake`].
static DOORS: Mutex<Vec<mpsc::UnboundedSender<Knock>>> = Mutex::new(vec![]);

/// A listener that's opened again if the system closes it, on the same port:
/// iOS does that to an app that sleeps.
pub struct Door {
    listener: Option<TcpListener>,
    at: SocketAddr,
    knocks: mpsc::UnboundedReceiver<Knock>,
}

impl Door {
    pub fn new(listener: TcpListener) -> io::Result<Self> {
        let (tx, knocks) = mpsc::unbounded_channel();
        let mut all = DOORS.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|d| !d.is_closed());
        all.push(tx);
        Ok(Self { at: listener.local_addr()?, listener: Some(listener), knocks })
    }

    /// The next to come in. Whatever goes wrong meanwhile, it goes on, and
    /// takes its time.
    pub async fn accept(&mut self) -> TcpStream {
        loop {
            let Some(l) = &self.listener else {
                if let Err(e) = self.open().await {
                    crate::log!("listening on {} again: {e}", self.at);
                    // Who knocks needn't wait for that.
                    let _ = timeout(Duration::from_secs(5), self.knocks.recv()).await;
                }
                continue;
            };
            let knock = tokio::select! {
                s = l.accept() => match s {
                    Ok((sock, _)) => return sock,
                    Err(_) => {
                        // Out of file descriptors, most likely.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        None
                    }
                },
                k = self.knocks.recv() => k,
            };
            if is_shut(self.at).await {
                self.listener = None;
                if self.open().await.is_ok() {
                    crate::log!("listening on {} again", self.at);
                }
            }
            if let Some(k) = knock {
                let _ = k.send(());
            }
        }
    }

    async fn open(&mut self) -> io::Result<()> {
        self.listener = Some(listen(self.at).await?);
        Ok(())
    }
}

/// Tries more than once, as a port that was only just given up can still be
/// taken: a program being started holds a copy of every socket until it runs.
pub async fn listen(at: SocketAddr) -> io::Result<TcpListener> {
    for _ in 0..5 {
        match TcpListener::bind(at).await {
            Err(e) if e.kind() == ErrorKind::AddrInUse => tokio::time::sleep(Duration::from_millis(50)).await,
            done => return done,
        }
    }
    TcpListener::bind(at).await
}

/// Whether nobody listens at an address of this machine. Only being refused
/// says so: there may be no file descriptor left to try it with.
pub async fn is_shut(mut at: SocketAddr) -> bool {
    if at.ip().is_unspecified() {
        at.set_ip(if at.is_ipv4() { Ipv4Addr::LOCALHOST.into() } else { Ipv6Addr::LOCALHOST.into() });
    }
    matches!(timeout(KNOCK_TIMEOUT, TcpStream::connect(at)).await, Ok(Err(e)) if e.kind() == ErrorKind::ConnectionRefused)
}

/// Has every [`Door`] make sure that it's open, and returns once they have.
pub async fn wake() {
    let all = DOORS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let knock = |d: &mpsc::UnboundedSender<Knock>| {
        let (tx, seen) = oneshot::channel();
        d.send(tx).ok().map(|()| seen)
    };
    let seen: Vec<_> = all.iter().filter_map(knock).collect();
    let _ = timeout(Duration::from_secs(3), futures_util::future::join_all(seen)).await;
}

/// A server on one listener. Dropping it cuts everyone off.
/// Who a request comes from, among its extensions.
#[derive(Clone, Copy, Debug)]
pub struct Peer(pub IpAddr);

pub struct Server {
    stop: CancellationToken,
    kill: CancellationToken,
    accepting: JoinHandle<()>,
}

impl Server {
    pub fn start(listener: TcpListener, tls: Option<Arc<rustls::ServerConfig>>, app: Router) -> Self {
        let (stop, kill) = (CancellationToken::new(), CancellationToken::new());
        let accepting = tokio::spawn(accept(listener, tls, app, stop.clone(), kill.clone()));
        Self { stop, kill, accepting }
    }

    /// Frees the port before returning. Requests already under way get
    /// `grace` to finish in the background.
    pub async fn close(mut self, grace: Duration) {
        self.stop.cancel();
        let _ = (&mut self.accepting).await;
        let kill = std::mem::take(&mut self.kill);
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            kill.cancel();
        });
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.accepting.abort();
        self.kill.cancel();
    }
}

async fn accept(
    listener: TcpListener,
    tls: Option<Arc<rustls::ServerConfig>>,
    app: Router,
    stop: CancellationToken,
    kill: CancellationToken,
) {
    let mut door = match Door::new(listener) {
        Ok(d) => d,
        Err(e) => return crate::log!("listening: {e}"),
    };
    loop {
        let sock = tokio::select! {
            s = door.accept() => s,
            _ = stop.cancelled() => return,
        };
        let _ = sock.set_nodelay(true);
        let (tls, stop, kill) = (tls.clone(), stop.clone(), kill.clone());
        // One that's at work on another thread right now only stops after
        // it: what comes in meanwhile gets no answer either.
        let over = kill.clone();
        let peer = sock.peer_addr().ok().map(|a| Peer(a.ip()));
        let app = app.clone().layer(axum::middleware::from_fn(move |mut req: axum::extract::Request, next: axum::middleware::Next| {
            let over = over.is_cancelled();
            if let Some(p) = peer {
                req.extensions_mut().insert(p);
            }
            async move { if over { std::future::pending().await } else { next.run(req).await } }
        }));
        let serve = async move {
            let Some(tls) = tls else { return connection(sock, app, stop).await };
            let hello = tokio_rustls::TlsAcceptor::from(tls).accept(sock);
            if let Ok(Ok(sock)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, hello).await {
                connection(sock, app, stop).await;
            }
        };
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = kill.cancelled() => {}
                _ = serve => {}
            }
        });
    }
}

/// Among a request's extensions: closes the connection it came over, even
/// while the other side takes none of what's sent.
#[derive(Clone, Default)]
pub struct Hangup(pub CancellationToken);

async fn connection(sock: impl AsyncRead + AsyncWrite + Unpin, app: Router, stop: CancellationToken) {
    let hangup = Hangup::default();
    let app = app.layer(axum::Extension(hangup.clone()));
    let mut http = hyper::server::conn::http1::Builder::new();
    http.timer(TokioTimer::new()).header_read_timeout(REQUEST_TIMEOUT);
    let mut conn = std::pin::pin!(http.serve_connection(TokioIo::new(sock), TowerToHyperService::new(app)));
    tokio::select! {
        _ = conn.as_mut() => return,
        _ = hangup.0.cancelled() => return,
        _ = stop.cancelled() => {}
    }
    conn.as_mut().graceful_shutdown();
    tokio::select! {
        _ = conn => {}
        _ = hangup.0.cancelled() => {}
    }
}

/// 128 random bits, as the credential in a URL.
pub fn random_token() -> String {
    hex::encode(rand::random::<[u8; 16]>())
}

pub fn same(a: &str, b: &str) -> bool {
    subtle::ConstantTimeEq::ct_eq(a.as_bytes(), b.as_bytes()).into()
}

/// The name and password a request carries, as HTTP Basic has them.
pub fn credentials(headers: &HeaderMap) -> Option<(String, String)> {
    let (scheme, cred) = headers.get(header::AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    let cred = String::from_utf8(BASE64_STANDARD.decode(cred.trim()).ok()?).ok()?;
    let (name, password) = cred.split_once(':').filter(|_| scheme.eq_ignore_ascii_case("basic"))?;
    Some((name.into(), password.into()))
}

/// Whether a request carries these.
pub fn basic_auth(headers: &HeaderMap, username: &str, password: &str) -> bool {
    credentials(headers).is_some_and(|(u, p)| same(&u, username) & same(&p, password))
}

/// What a request calls this machine, with the port.
pub fn host<'a>(uri: &'a Uri, headers: &'a HeaderMap) -> &'a str {
    uri.authority().map(|a| a.as_str()).or_else(|| headers.get(header::HOST)?.to_str().ok()).unwrap_or_default()
}

/// Whether that's an address, or "localhost". A website can point its own
/// hostname at this machine and so become same-origin with a page of ours.
/// It can't do that with an address.
pub fn is_address(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host.rsplit_once(':').map_or(host, |(h, _)| h),
    };
    name == "localhost" || name.parse::<IpAddr>().is_ok()
}

pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let all = headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';'));
    all.filter_map(|c| c.trim().split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v)
}

/// Film and sound that the table below doesn't know, or by a name that
/// browsers don't go by.
const PLAYS: &[(&str, &str)] = &[
    ("m4b m4r", "audio/mp4"),
    ("mpa", "audio/mpeg"),
    ("eac3 ec3", "audio/eac3"),
    ("thd mlp", "audio/vnd.dolby.mlp"),
    ("amr", "audio/amr"),
    ("awb", "audio/amr-wb"),
    ("ape", "audio/x-ape"),
    ("wv", "audio/x-wavpack"),
    ("tta", "audio/x-tta"),
    ("tak", "audio/x-tak"),
    ("shn", "audio/x-shorten"),
    ("mpc", "audio/x-musepack"),
    ("dsf", "audio/x-dsf"),
    ("dff", "audio/x-dff"),
    ("w64", "audio/x-w64"),
    ("xvid", "video/x-msvideo"),
    ("ogm", "video/ogg"),
    ("m2p evo", "video/mpeg"),
    ("tp trp", "video/mp2t"),
    ("wtv", "video/x-ms-wtv"),
    ("amv", "video/x-amv"),
];

/// What a file of this name is served as.
pub fn content_type(name: &str) -> String {
    let ext = kinds::extension(name);
    if let Some((_, kind)) = PLAYS.iter().find(|(all, _)| all.split(' ').any(|e| e == ext)) {
        return kind.to_string();
    }
    match mime_guess::from_path(name).first() {
        Some(m) if m.type_() == mime_guess::mime::TEXT => format!("{m}; charset=utf-8"),
        Some(m) => m.to_string(),
        None => "application/octet-stream".into(),
    }
}

pub fn text(status: StatusCode, msg: &str) -> Response {
    (status, format!("{msg}\n")).into_response()
}

#[derive(Debug, PartialEq)]
enum Range {
    Whole,
    /// First and last byte.
    Part(u64, u64),
    Unsatisfiable,
}

/// Anything but a single plain range gets the whole thing, which is
/// always a correct answer.
fn parse_range(h: Option<&str>, len: u64) -> Range {
    let Some((a, b)) = h.and_then(|h| h.strip_prefix("bytes=")).and_then(|s| s.trim().split_once('-')) else {
        return Range::Whole;
    };
    let last = len.saturating_sub(1);
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(a), Ok(b)) if b < a => Range::Whole,
        (Ok(a), _) if (b.is_empty() || b.parse::<u64>().is_ok()) && a >= len => Range::Unsatisfiable,
        (Ok(a), Ok(b)) => Range::Part(a, b.min(last)),
        (Ok(a), _) if b.is_empty() => Range::Part(a, last),
        (_, Ok(0)) if a.is_empty() => Range::Unsatisfiable,
        (_, Ok(n)) if a.is_empty() && len > 0 => Range::Part(len.saturating_sub(n), last),
        _ => Range::Whole,
    }
}

/// Answers a GET or HEAD from `src`, which is `len` bytes long.
pub async fn stream(
    method: &Method,
    headers: &HeaderMap,
    name: &str,
    len: u64,
    modified: Option<SystemTime>,
    mut src: impl AsyncRead + AsyncSeek + Send + Unpin + 'static,
) -> Response {
    let get = |h| headers.get(h).and_then(|v: &HeaderValue| v.to_str().ok());
    let date = |h| get(h).and_then(|v| httpdate::parse_http_date(v).ok());
    // HTTP dates have no fractions.
    let secs = |t: SystemTime| t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut resp = Response::builder().header(header::ACCEPT_RANGES, "bytes");
    if let Some(m) = modified {
        resp = resp.header(header::LAST_MODIFIED, httpdate::fmt_http_date(m));
        if date(header::IF_MODIFIED_SINCE).is_some_and(|since| secs(m) <= secs(since)) {
            return resp.status(StatusCode::NOT_MODIFIED).body(Body::empty()).expect("valid headers");
        }
    }
    let fresh = match get(header::IF_RANGE) {
        None => true,
        Some(_) => matches!((date(header::IF_RANGE), modified), (Some(a), Some(b)) if secs(a) == secs(b)),
    };
    let (start, n) = match parse_range(get(header::RANGE).filter(|_| fresh), len) {
        Range::Whole => (0, len),
        Range::Unsatisfiable => {
            let r = resp.status(StatusCode::RANGE_NOT_SATISFIABLE).header(header::CONTENT_RANGE, format!("bytes */{len}"));
            return r.body(Body::empty()).expect("valid headers");
        }
        Range::Part(a, b) => {
            resp = resp.status(StatusCode::PARTIAL_CONTENT).header(header::CONTENT_RANGE, format!("bytes {a}-{b}/{len}"));
            (a, b - a + 1)
        }
    };
    let resp = resp.header(header::CONTENT_LENGTH, n).header(header::CONTENT_TYPE, content_type(name));
    if method == Method::HEAD {
        return resp.body(Body::empty()).expect("valid headers");
    }
    if start > 0
        && let Err(e) = src.seek(SeekFrom::Start(start)).await
    {
        return text(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    resp.body(Body::from_stream(ReaderStream::with_capacity(src.take(n), COPY_SIZE))).expect("valid headers")
}

pub async fn file(method: &Method, headers: &HeaderMap, path: &Path) -> Response {
    let open = async {
        let f = tokio::fs::File::open(path).await?;
        let m = f.metadata().await?;
        std::io::Result::Ok((f, m))
    };
    match open.await {
        Ok((f, m)) if m.is_file() => {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            stream(method, headers, &name, m.len(), m.modified().ok(), f).await
        }
        Ok(_) => text(StatusCode::NOT_FOUND, "not found"),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => text(StatusCode::FORBIDDEN, "forbidden"),
        Err(_) => text(StatusCode::NOT_FOUND, "not found"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Safari goes by it.
    #[test]
    fn film_and_sound_are_served_as_such() {
        for (kind, top) in [("film", "video/"), ("note", "audio/")] {
            let (_, all) = kinds::TYPES.iter().find(|(k, _)| *k == kind).unwrap();
            for ext in all.split_ascii_whitespace() {
                let is = content_type(&format!("a.{ext}"));
                assert!(is.starts_with(top) || ["mxf", "rm", "rmvb"].contains(&ext), "{ext}: {is}");
            }
        }
        assert_eq!((content_type("a.M4B"), content_type("notes")), ("audio/mp4".into(), "application/octet-stream".into()));
    }

    #[test]
    fn ranges() {
        use Range::*;
        for (h, want) in [
            (None, Whole),
            (Some("bytes=0-"), Part(0, 99)),
            (Some("bytes=10-19"), Part(10, 19)),
            (Some("bytes=90-500"), Part(90, 99)),
            (Some("bytes=-10"), Part(90, 99)),
            (Some("bytes=-500"), Part(0, 99)),
            (Some("bytes=100-"), Unsatisfiable),
            (Some("bytes=-0"), Unsatisfiable),
            (Some("bytes=5-2"), Whole),
            (Some("bytes=0-1,5-6"), Whole),
            (Some("bytes=x-"), Whole),
            (Some("bytes=-"), Whole),
            (Some("items=0-1"), Whole),
        ] {
            assert_eq!(parse_range(h, 100), want, "{h:?}");
        }
        assert_eq!(parse_range(Some("bytes=0-"), 0), Unsatisfiable);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread")]
    async fn listens_again_on_the_same_port() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        let s = Server::start(l, None, Router::new().route("/", axum::routing::get(|| async { "here" })));
        let get = async || reqwest::get(format!("http://{at}/")).await?.text().await;
        assert_eq!(get().await.unwrap(), "here");
        for _ in 0..2 {
            crate::testutil::cut_off(at.port());
            wake().await;
            assert!(!is_shut(at).await);
            assert_eq!(get().await.unwrap(), "here");
        }
        // By itself too, if it's told.
        crate::testutil::cut_off(at.port());
        let start = std::time::Instant::now();
        while is_shut(at).await {
            assert!(start.elapsed() < Duration::from_secs(10), "it stays closed");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        s.close(Duration::ZERO).await;
        assert!(is_shut(at).await, "but not once it's to be closed");
    }

    /// While somebody else has the port it neither ends nor holds anyone up.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread")]
    async fn waits_for_its_port() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        let mut door = Door::new(l).unwrap();
        door.listener = None;
        let other = std::net::TcpListener::bind(at).unwrap();
        let came = tokio::spawn(async move { door.accept().await });
        tokio::time::sleep(Duration::from_millis(400)).await;
        timeout(Duration::from_secs(5), wake()).await.unwrap();
        assert!(!came.is_finished());
        drop(other);
        let start = std::time::Instant::now();
        while !came.is_finished() {
            assert!(start.elapsed() < Duration::from_secs(15), "it never came back");
            let _ = TcpStream::connect(at).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn serves_parts_of_a_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.mp4");
        std::fs::write(&p, "0123456789").unwrap();
        let get = async |h: &[(&'static str, &str)]| {
            let map: HeaderMap = h.iter().map(|(k, v)| (k.parse::<axum::http::HeaderName>().unwrap(), v.parse().unwrap())).collect();
            let r = file(&Method::GET, &map, &p).await;
            let (parts, body) = r.into_parts();
            (parts, axum::body::to_bytes(body, 100).await.unwrap())
        };
        let (h, body) = get(&[]).await;
        assert_eq!((h.status.as_u16(), &body[..]), (200, &b"0123456789"[..]));
        assert_eq!(h.headers["content-type"], "video/mp4");
        let modified = h.headers["last-modified"].to_str().unwrap().to_string();
        let (h, body) = get(&[("range", "bytes=2-4"), ("if-range", &modified)]).await;
        assert_eq!((h.status.as_u16(), &body[..]), (206, &b"234"[..]));
        assert_eq!(h.headers["content-range"], "bytes 2-4/10");
        assert_eq!(get(&[("range", "bytes=2-4"), ("if-range", "\"etag\"")]).await.0.status, 200);
        assert_eq!(get(&[("if-modified-since", &modified)]).await.0.status, 304);
        assert_eq!(get(&[("range", "bytes=50-")]).await.0.status, 416);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_that_is_dropped_answers_nothing_more() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const ASK: &[u8] = b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        for n in 0..500 {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let at = l.local_addr().unwrap();
            let server = Server::start(l, None, Router::new().fallback(async || "here"));
            let mut c = TcpStream::connect(at).await.unwrap();
            c.write_all(ASK).await.unwrap();
            assert!(c.read(&mut [0; 1024]).await.unwrap() > 0);
            // Over a connection it had open.
            drop(server);
            let _ = c.write_all(ASK).await;
            assert_eq!(c.read(&mut [0; 1024]).await.unwrap_or(0), 0, "the {n}th");
        }
    }
}
