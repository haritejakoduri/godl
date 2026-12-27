use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

use bytes::Bytes;

use super::*;
use crate::testutil::{Reply, Req, Server, serve};

/// A WebDAV server over a list of files, under `/dav`.
pub(crate) fn dav(files: Vec<(&'static str, Bytes)>) -> impl Fn(&Req) -> Reply + Send + Sync {
    move |r| {
        let path = percent_decode_str(&r.path).decode_utf8_lossy().into_owned();
        let path = path.strip_prefix("/dav").unwrap_or(&path).to_string();
        if r.method == "GET" {
            return match files.iter().find(|f| f.0 == path) {
                Some(f) => Reply::file(r, &f.1),
                None => Reply::status(404),
            };
        }
        assert_eq!(r.method, "PROPFIND");
        let dir = format!("{}/", path.trim_end_matches('/'));
        let mut hits: Vec<(String, Option<usize>)> = vec![];
        if let Some(f) = files.iter().find(|f| f.0 == path) {
            hits.push((path.clone(), Some(f.1.len())));
        } else {
            if !files.iter().any(|f| f.0.starts_with(&dir)) {
                return Reply::status(404);
            }
            hits.push((dir.clone(), None));
        }
        if r.header("depth") == "1" {
            for (name, data) in &files {
                if let Some(rest) = name.strip_prefix(&dir) {
                    let hit = match rest.split_once('/') {
                        Some((sub, _)) => (format!("{dir}{sub}/"), None),
                        None => (name.to_string(), Some(data.len())),
                    };
                    if !hits.contains(&hit) {
                        hits.push(hit);
                    }
                }
            }
        }
        let mut xml = String::from(r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:x="other">"#);
        for (href, size) in hits {
            let href = href.replace('%', "%25").replace(' ', "%20").replace('&', "&amp;");
            let props = match size {
                Some(n) => format!("<d:resourcetype/><d:getcontentlength>{n}</d:getcontentlength>"),
                None => "<d:resourcetype><d:collection/></d:resourcetype>".into(),
            };
            xml += &format!(
                "<d:response><d:href>/dav{href}</d:href><d:propstat><d:prop><d:nope/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat>\
                 <d:propstat><d:prop>{props}<x:getcontentlength>9999</x:getcontentlength>\
                 <d:getlastmodified>Tue, 01 Jul 2025 10:00:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
            );
        }
        Reply::status(207).body(xml + "</d:multistatus>")
    }
}

fn client(srv: &Server) -> Client {
    let mut c = Client::new(&srv.url("/dav/"), "u", "p", false).unwrap();
    c.timing = Timing { propfind: Duration::from_millis(1500), idle: Duration::from_millis(300), backoff: Duration::from_millis(5) };
    c
}

const NONE: [Option<&Limiter>; 2] = [None, None];

#[tokio::test]
async fn stat_list_and_walk() {
    let d = dav(vec![("/a b & 100%25.txt", "hi".into()), ("/Docs/x", "123".into()), ("/Docs/deep/y", "".into())]);
    let srv = serve(move |r| {
        assert_eq!(r.header("authorization"), "Basic dTpw");
        d(&r)
    })
    .await;
    let c = client(&srv);
    let f = c.stat("/a b & 100%25.txt").await.unwrap();
    assert_eq!((f.path.as_str(), f.is_dir, f.size), ("/a b & 100%25.txt", false, Some(2)), "names survive encoding exactly once");
    assert_eq!(httpdate::fmt_http_date(f.modified.unwrap()), "Tue, 01 Jul 2025 10:00:00 GMT");
    assert!(c.stat("Docs").await.unwrap().is_dir);
    let names: Vec<_> = c.list("/Docs").await.unwrap().iter().map(|e| (e.name().to_string(), e.is_dir)).collect();
    assert_eq!(names, [("x".to_string(), false), ("deep".into(), true)]);
    let mut all: Vec<_> = c.walk("/").await.unwrap().into_iter().map(|e| e.path).collect();
    all.sort();
    assert_eq!(all, ["/Docs/deep/y", "/Docs/x", "/a b & 100%25.txt"]);
    let e = c.stat("/nope").await.unwrap_err();
    assert_eq!(e.to_string(), "/nope: the server answered 404 Not Found");
}

#[tokio::test]
async fn says_why_a_listing_was_refused() {
    let srv = serve(|r| Reply::status(if r.path.starts_with("/dav") { 401 } else { 405 })).await;
    let why = async |url: &str, user: &str| Client::new(url, user, "", false).unwrap().list("/").await.unwrap_err().to_string();
    assert_eq!(why(&srv.url("/dav/"), "").await, "the server asks for a username and password");
    assert_eq!(why(&srv.url("/dav/"), "u").await, "the server doesn't accept the username and password");
    assert!(why(&srv.url("/"), "").await.starts_with("no WebDAV at this address: the server answered 405 Method Not Allowed."));
}

#[tokio::test]
async fn walks_a_wide_tree_within_the_gate() {
    let names: Vec<&'static str> = (0..60).map(|i| &*format!("/d{}/e{}/f{i}", i % 7, i % 13).leak()).collect();
    let d = dav(names.iter().map(|n| (*n, Bytes::new())).collect());
    let srv = serve(move |r| d(&r)).await;
    assert_eq!(client(&srv).walk("/").await.unwrap().len(), 60);

    let gate = HostGate::for_host("a.test");
    let (now, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
    futures_util::future::join_all((0..30).map(|_| async {
        let _s = gate.acquire().await;
        peak.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(3)).await;
        now.fetch_sub(1, Ordering::SeqCst);
    }))
    .await;
    assert_eq!(peak.into_inner(), gate::DEFAULT_LIMIT);
}

#[tokio::test]
async fn downloads_and_resumes() {
    let body: Bytes = (0..50_000u32).map(|i| i as u8).collect::<Vec<_>>().into();
    let (d, b) = (dav(vec![("/f", body.clone())]), body.clone());
    let srv = serve(move |r| {
        let rep = d(&r);
        if rep.status == 416 { rep.with("Content-Range", format!("bytes */{}", b.len())) } else { rep }
    })
    .await;
    let c = client(&srv);
    let t = tempfile::tempdir().unwrap();
    let local = t.path().join("sub/f");
    for have in [0, 20_000, 50_000] {
        fs::create_dir_all(local.parent().unwrap()).unwrap();
        fs::write(&local, &body[..have]).unwrap();
        let mut last = 0;
        assert_eq!(c.download("/f", &local, NONE, &mut |n| last = n).await.unwrap(), 50_000);
        assert_eq!(last, 50_000);
        assert!(fs::read(&local).unwrap() == body);
    }
}

/// A host answering 429 `n` times, then normally.
async fn throttling(n: usize, retry_after: Option<&'static str>) -> (Server, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let (h, d) = (hits.clone(), dav(vec![("/f", "body".into())]));
    let srv = serve(move |r| {
        if h.fetch_add(1, Ordering::SeqCst) < n {
            let rep = Reply::status(429);
            return match retry_after {
                Some(v) => rep.with("Retry-After", v),
                None => rep,
            };
        }
        d(&r)
    })
    .await;
    (srv, hits)
}

#[tokio::test]
async fn retries_429() {
    let (srv, hits) = throttling(2, None).await;
    client(&srv).stat("/f").await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 3);

    let (srv, _) = throttling(1, Some("1")).await;
    let start = Instant::now();
    client(&srv).stat("/f").await.unwrap();
    assert!(start.elapsed() >= Duration::from_millis(740), "Retry-After was ignored");

    let (srv, hits) = throttling(99, Some("0")).await;
    assert!(client(&srv).stat("/f").await.unwrap_err().to_string().contains("429"));
    assert_eq!(hits.load(Ordering::SeqCst), ATTEMPTS as usize);

    let (srv, _) = throttling(1, None).await;
    let t = tempfile::tempdir().unwrap();
    client(&srv).download("/f", &t.path().join("f"), NONE, &mut |_| {}).await.unwrap();
}

/// A server that accepts, optionally sends something, then says nothing.
async fn silent(say: &'static str) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", l.local_addr().unwrap());
    tokio::spawn(async move {
        let held = Mutex::new(vec![]);
        while let Ok((mut s, _)) = l.accept().await {
            let mut buf = [0; 1024];
            let _ = tokio::io::AsyncReadExt::read(&mut s, &mut buf).await;
            let _ = tokio::io::AsyncWriteExt::write_all(&mut s, say.as_bytes()).await;
            held.lock().unwrap().push(s);
        }
    });
    url
}

#[tokio::test]
async fn gives_up_on_silence() {
    let quick = |url: &str| {
        let mut c = Client::new(url, "", "", false).unwrap();
        c.timing = Timing { propfind: Duration::from_millis(100), idle: Duration::from_millis(100), backoff: Duration::ZERO };
        c
    };
    let e = quick(&silent("").await).stat("/f").await.unwrap_err();
    assert!(e.to_string().contains("in time"), "{e}");
    let t = tempfile::tempdir().unwrap();
    let c = quick(&silent("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npart").await);
    let e = c.download("/f", &t.path().join("f"), NONE, &mut |_| {}).await.unwrap_err();
    assert!(e.to_string().contains("no data received"), "{e}");
}

/// Waiting on a low cap isn't a stall.
#[tokio::test]
async fn a_slow_limit_is_not_a_stall() {
    let d = dav(vec![("/f", vec![0; 1_600_000].into())]);
    let srv = serve(move |r| d(&r)).await;
    let mut c = client(&srv);
    c.timing.idle = Duration::from_millis(100);
    let t = tempfile::tempdir().unwrap();
    let start = Instant::now();
    c.download("/f", &t.path().join("f"), [Some(&Limiter::shared(1_000_000)), None], &mut |_| {}).await.unwrap();
    assert!(start.elapsed() > Duration::from_millis(300), "the cap wasn't applied");
}

#[test]
fn sources() {
    assert_eq!(split_source("nas:/a:b"), Some(("nas", "/a:b".into())));
    assert_eq!(split_source("nas:a"), Some(("nas", "/a".into())));
    assert_eq!((split_source("nas"), split_source(":/a"), split_source("nas:")), (None, None, None));
}

#[test]
fn urls() {
    let c = Client::new("https://h/dav/alice", "", "", false).unwrap();
    assert_eq!(c.url_for("/a b/50%?#").as_str(), "https://h/dav/alice/a%20b/50%25%3F%23");
    assert_eq!(c.url_for("d/").as_str(), "https://h/dav/alice/d/");
    assert_eq!(c.url_for("/").as_str(), "https://h/dav/alice/");
    assert_eq!(c.url_for("/../../x").as_str(), "https://h/dav/alice/x");
    assert_eq!(c.relative("https://h/dav/alice/x%20y"), "/x y");
    assert_eq!(c.relative("/dav/alicex/y"), "/dav/alicex/y");
    assert!(Client::new("ftp://h/", "", "", false).is_err());
}
