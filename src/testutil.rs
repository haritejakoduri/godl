//! A small scripted HTTP server for tests.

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
                        let rep = f(req);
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
