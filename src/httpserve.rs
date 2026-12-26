//! Serving one file or stream over HTTP, a range of it if asked.

use std::{io::SeekFrom, path::Path, time::SystemTime};

use axum::{
    body::Body,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt};
use tokio_util::io::ReaderStream;

const COPY_SIZE: usize = 128 * 1024;

/// What a file of this name is served as.
pub fn content_type(name: &str) -> String {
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
}
