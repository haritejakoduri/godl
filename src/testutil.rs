//! What tests share, above all a small scripted HTTP server.

use std::{sync::Arc, time::Duration};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Response, body::Incoming, service::service_fn};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
pub struct Req {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: http::HeaderMap,
    pub body: Bytes,
}

impl Req {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default()
    }
}

#[derive(Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Bytes,
}

impl Reply {
    pub fn ok(body: impl Into<Bytes>) -> Self {
        Self { status: 200, headers: vec![], body: body.into() }
    }
    pub fn status(status: u16) -> Self {
        Self { status, headers: vec![], body: Bytes::new() }
    }
    pub fn body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = body.into();
        self
    }
    pub fn with(mut self, k: &str, v: impl ToString) -> Self {
        self.headers.push((k.into(), v.to_string()));
        self
    }
    /// Serves `data` as a file server would, honoring Range.
    pub fn file(r: &Req, data: &Bytes) -> Self {
        let len = data.len();
        let full = Self::ok(if r.method == "HEAD" { Bytes::new() } else { data.clone() }).with("Accept-Ranges", "bytes");
        let Some((a, b)) = r.header("range").strip_prefix("bytes=").and_then(|v| v.split_once('-')) else {
            return if r.method == "HEAD" { full.with("Content-Length", len) } else { full };
        };
        let start: usize = a.parse().unwrap();
        let end = b.parse().unwrap_or(len - 1).min(len - 1);
        if start >= len {
            return Self::status(416);
        }
        Self::status(206).body(data.slice(start..=end)).with("Content-Range", format!("bytes {start}-{end}/{len}"))
    }
}

pub struct Server {
    addr: std::net::SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Server {
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn serve(f: impl Fn(Req) -> Reply + Send + Sync + 'static) -> Server {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let f = Arc::new(f);
    let task = tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let f = f.clone();
            tokio::spawn(async move {
                let svc = service_fn(move |r: hyper::Request<Incoming>| {
                    let f = f.clone();
                    async move {
                        let (p, body) = r.into_parts();
                        let req = Req {
                            method: p.method.to_string(),
                            path: p.uri.path().into(),
                            query: p.uri.query().unwrap_or_default().into(),
                            headers: p.headers,
                            body: body.collect().await?.to_bytes(),
                        };
                        // It may well wait for something. On one of the
                        // runtime's own threads, a few of those would leave
                        // none for what's being tested.
                        let rep = tokio::task::spawn_blocking(move || f(req)).await.unwrap();
                        let mut b = Response::builder().status(rep.status);
                        for (k, v) in rep.headers {
                            b = b.header(k, v);
                        }
                        Ok::<_, hyper::Error>(b.body(Full::new(rep.body)).unwrap())
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(s), svc).await;
            });
        }
    });
    Server { addr, task }
}

/// Closes this process's listener on a port under it, as iOS does while an app
/// sleeps.
#[cfg(target_os = "linux")]
pub fn cut_off(port: u16) {
    for f in std::fs::read_dir("/proc/self/fd").unwrap().flatten() {
        let fd: i32 = f.file_name().to_str().unwrap().parse().unwrap();
        // SAFETY: only borrowed for what follows; another file is no socket,
        // and says so.
        let s = std::mem::ManuallyDrop::new(unsafe { <socket2::Socket as std::os::fd::FromRawFd>::from_raw_fd(fd) });
        if s.is_listener().unwrap_or(false) && s.local_addr().ok().and_then(|a| a.as_socket()).is_some_and(|a| a.port() == port) {
            return s.shutdown(std::net::Shutdown::Both).unwrap();
        }
    }
    panic!("nothing listens on port {port}");
}

/// Waits for a port to be given up. It can take a moment longer than it
/// should: a program another test is starting holds a copy of every socket
/// until it runs.
pub async fn closed(addr: &str) {
    for _ in 0..200 {
        if tokio::net::TcpStream::connect(addr).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{addr} is still open");
}

/// Android phones that no longer get updates have a web view from 2020
/// (Chrome 83). It skips what it doesn't know without a word, so a page
/// that uses these falls apart there, or its script never runs.
#[track_caller]
pub fn works_in_old_browsers(css: &str, js: &str) {
    let newer_css = [
        r"\binset:",
        r"(margin|padding|border|inset)-(inline|block)",
        r":(is|where|has)\(",
        "aspect-ratio",
        r"color-mix\(",
        r"\d[sdl]v[hw]\b",
        "@(container|layer)",
    ];
    let newer_js = [r"(\?\?|\|\||&&)=", r"\.(at|replaceAll|findLast|toSorted|toReversed|hasOwn)\(", "structuredClone", "randomUUID"];
    let find = |re: &str, text: &str| regex::Regex::new(re).unwrap().find(text).map(|m| m.as_str().to_string());
    for re in newer_css {
        assert_eq!(find(re, css), None);
    }
    for re in newer_js {
        assert_eq!(find(re, js), None);
    }
    // Only grids had one yet.
    let gap = regex::Regex::new(r"\{[^{}]*[;{\s]gap:[^{}]*").unwrap();
    assert!(gap.find_iter(css).all(|m| m.as_str().contains("grid")));
}
