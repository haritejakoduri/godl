//! Picks a filename for a direct link. Many are an opaque ID or token, so
//! when the URL has no extension the server is asked: Content-Disposition,
//! then Content-Type, then the first bytes of the body.

use std::time::Duration;

use anyhow::{Context, Result};
use percent_encoding::percent_decode_str;
use reqwest::{Method, Response};
use serde::Serialize;
use url::Url;

use crate::{httpx, paths, reqhdr::HeaderSet};

/// A nicety, not the download itself, so it gives up quickly.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// The filename to save `link` as.
pub async fn from_url(link: &str, headers: Option<&HeaderSet>) -> String {
    let base = link_base(link);
    if !extension(&base).is_empty() {
        return base;
    }
    match tokio::time::timeout(PROBE_TIMEOUT, probe(link, headers, false)).await {
        Ok(Ok(found)) => found.name(base),
        _ => base,
    }
}

/// What a link leads to, as far as its server says.
#[derive(Debug, PartialEq, Serialize)]
pub struct Look {
    /// What [`from_url`] would call it.
    pub name: String,
    /// -1 if the server doesn't say.
    pub size: i64,
    /// It's a web page.
    pub page: bool,
}

/// Asks what's behind `link`, before any of it is downloaded.
pub async fn look(link: &str, headers: Option<&HeaderSet>) -> Result<Look> {
    let base = link_base(link);
    let found = tokio::time::timeout(PROBE_TIMEOUT, probe(link, headers, true)).await.context("the server didn't answer")??;
    let (size, page) = (found.size, found.page);
    let name = if extension(&base).is_empty() { found.name(base) } else { base };
    Ok(Look { name, size, page })
}

fn link_base(link: &str) -> String {
    Url::parse(link).ok().and_then(|u| url_base(&u)).unwrap_or_else(|| "download".into())
}

fn url_base(u: &Url) -> Option<String> {
    sanitize(&percent_decode_str(u.path()).decode_utf8_lossy())
}

/// From the last dot on, as in "a.tar.gz" → ".gz".
fn extension(name: &str) -> &str {
    name.rfind('.').map_or("", |i| &name[i..])
}

/// What the server said.
struct Probed {
    name: Option<String>,
    ext: String,
    size: i64,
    page: bool,
}

impl Probed {
    fn name(self, or: String) -> String {
        let mut name = self.name.unwrap_or(or);
        if extension(&name).is_empty() {
            name.push_str(&self.ext);
        }
        name
    }
}

/// Asks the server for a name and extension, and if `measure` for a size.
async fn probe(link: &str, headers: Option<&HeaderSet>, measure: bool) -> Result<Probed> {
    let client = httpx::Transfer::for_job()?;
    let ask = async |method, range| {
        let r = httpx::fetch(&client, method, link, headers, range).await?;
        if r.status().as_u16() < 400 { Ok(r) } else { Err(httpx::refused(r.status())) }
    };
    let get = || ask(Method::GET, Some("bytes=0-511"));
    // Not every server answers HEAD.
    let (mut resp, mut has_body) = match ask(Method::HEAD, None).await {
        Ok(r) => (r, false),
        Err(_) => (get().await?, true),
    };
    let kind = httpx::header(&resp, "content-type").unwrap_or_default();
    let mut found = Probed {
        name: httpx::header(&resp, "content-disposition").and_then(disposition_name).or_else(|| url_base(resp.url())),
        ext: ext_by_type(kind),
        size: whole_length(&resp),
        page: kind.starts_with("text/html") || kind.starts_with("application/xhtml"),
    };
    // Some answer HEAD as if there were nothing to have.
    if !has_body
        && (found.ext.is_empty() || (measure && found.size <= 0))
        && let Ok(r) = get().await
    {
        if found.size <= 0 {
            found.size = whole_length(&r);
        }
        (resp, has_body) = (r, true);
    }
    if found.ext.is_empty() && has_body {
        found.ext = sniff_ext(&read_prefix(resp).await);
    }
    Ok(found)
}

/// How large the file is that a response has some or all of, or -1.
fn whole_length(r: &Response) -> i64 {
    let range = httpx::header(r, "content-range").and_then(|v| v.rsplit_once('/')?.1.parse().ok());
    match r.status().as_u16() {
        206 => range.unwrap_or(-1),
        _ => httpx::content_length(r),
    }
}

async fn read_prefix(mut resp: Response) -> Vec<u8> {
    let mut buf = vec![];
    while buf.len() < 512
        && let Ok(Some(c)) = resp.chunk().await
    {
        buf.extend_from_slice(&c);
    }
    buf.truncate(512);
    buf
}

/// The filename in a Content-Disposition header, preferring the encoded
/// `filename*` form.
fn disposition_name(header: &str) -> Option<String> {
    let mut plain = None;
    for (key, value) in params(header) {
        match key.as_str() {
            "filename*" => {
                let raw = value.split_once("''").map_or(value.as_str(), |(_, r)| r);
                if let Some(n) = sanitize(&percent_decode_str(raw).decode_utf8_lossy()) {
                    return Some(n);
                }
            }
            "filename" => plain = sanitize(&value),
            _ => {}
        }
    }
    plain
}

/// The `; key=value` parameters after a header's main value.
fn params(header: &str) -> Vec<(String, String)> {
    let mut parts = vec![String::new()];
    let (mut quoted, mut chars) = (false, header.chars());
    while let Some(c) = chars.next() {
        let cur = parts.last_mut().unwrap();
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => cur.extend(chars.next()),
            ';' if !quoted => parts.push(String::new()),
            c => cur.push(c),
        }
    }
    parts.iter().skip(1).filter_map(|p| p.split_once('=')).map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string())).collect()
}

/// Keeps only the base name of what the server supplied.
fn sanitize(name: &str) -> Option<String> {
    let name = name.trim().trim_end_matches('/');
    let base = name.rsplit(['/', std::path::MAIN_SEPARATOR]).next()?;
    let base: String = base.chars().filter(|c| !c.is_control()).collect();
    (!base.is_empty() && base != "." && base != "..").then(|| paths::usable(&base))
}

/// Types with a conventional extension a lookup table might get wrong,
/// and what [`sniff`] reports.
const COMMON_TYPES: &[(&str, &str)] = &[
    ("video/mp4", ".mp4"),
    ("video/webm", ".webm"),
    ("video/x-matroska", ".mkv"),
    ("video/quicktime", ".mov"),
    ("video/x-msvideo", ".avi"),
    ("video/avi", ".avi"),
    ("video/mp2t", ".ts"),
    ("audio/mpeg", ".mp3"),
    ("audio/mp4", ".m4a"),
    ("audio/x-m4a", ".m4a"),
    ("audio/ogg", ".ogg"),
    ("application/ogg", ".ogg"),
    ("audio/wav", ".wav"),
    ("audio/x-wav", ".wav"),
    ("audio/wave", ".wav"),
    ("audio/flac", ".flac"),
    ("audio/aiff", ".aiff"),
    ("audio/midi", ".mid"),
    ("image/jpeg", ".jpg"),
    ("image/png", ".png"),
    ("image/gif", ".gif"),
    ("image/webp", ".webp"),
    ("image/bmp", ".bmp"),
    ("application/zip", ".zip"),
    ("application/x-7z-compressed", ".7z"),
    ("application/x-rar-compressed", ".rar"),
    ("application/x-tar", ".tar"),
    ("application/gzip", ".gz"),
    ("application/x-gzip", ".gz"),
    ("application/pdf", ".pdf"),
    ("application/json", ".json"),
    ("application/wasm", ".wasm"),
    ("application/x-mpegurl", ".m3u8"),
    ("application/vnd.apple.mpegurl", ".m3u8"),
    ("font/woff", ".woff"),
    ("font/woff2", ".woff2"),
    ("text/plain", ".txt"),
    ("text/html", ".html"),
    ("application/octet-stream", ""),
];

fn ext_by_type(content_type: &str) -> String {
    let ct = content_type.split(';').next().unwrap_or_default().trim().to_lowercase();
    if let Some((_, ext)) = COMMON_TYPES.iter().find(|(t, _)| *t == ct) {
        return ext.to_string();
    }
    match mime_guess::get_mime_extensions_str(&ct) {
        Some([first, ..]) => format!(".{first}"),
        _ => String::new(),
    }
}

fn sniff_ext(data: &[u8]) -> String {
    if data.is_empty() { String::new() } else { ext_by_type(sniff(data)) }
}

/// The content type of a file's first bytes.
pub fn sniff(d: &[u8]) -> &'static str {
    const MAGIC: &[(usize, &[u8], &str)] = &[
        (0, b"%PDF-", "application/pdf"),
        (0, b"\x89PNG\r\n\x1a\n", "image/png"),
        (0, b"\xff\xd8\xff", "image/jpeg"),
        (0, b"GIF87a", "image/gif"),
        (0, b"GIF89a", "image/gif"),
        (8, b"WEBPVP", "image/webp"),
        (0, b"BM", "image/bmp"),
        (8, b"WAVE", "audio/wave"),
        (8, b"AVI ", "video/avi"),
        (8, b"AIFF", "audio/aiff"),
        (0, b"ID3", "audio/mpeg"),
        (0, b"fLaC", "audio/flac"),
        (0, b"OggS\0", "application/ogg"),
        (0, b"MThd\0\0\0\x06", "audio/midi"),
        (4, b"ftypM4A", "audio/mp4"),
        (4, b"ftypqt", "video/quicktime"),
        (4, b"ftyp", "video/mp4"),
        (0, b"PK\x03\x04", "application/zip"),
        (0, b"Rar!\x1a\x07", "application/x-rar-compressed"),
        (0, b"7z\xbc\xaf\x27\x1c", "application/x-7z-compressed"),
        (0, b"\x1f\x8b\x08", "application/gzip"),
        (0, b"\0asm", "application/wasm"),
        (0, b"wOFF", "font/woff"),
        (0, b"wOF2", "font/woff2"),
        (257, b"ustar", "application/x-tar"),
    ];
    for (at, magic, kind) in MAGIC {
        if d.get(*at..).is_some_and(|r| r.starts_with(magic)) {
            return kind;
        }
    }
    if d.starts_with(b"\x1a\x45\xdf\xa3") {
        let webm = d.windows(4).any(|w| w == b"webm");
        return if webm { "video/webm" } else { "video/x-matroska" };
    }
    let text = d.trim_ascii_start();
    let starts = |tag: &str| text.len() >= tag.len() && text[..tag.len()].eq_ignore_ascii_case(tag.as_bytes());
    if ["<!doctype html", "<html", "<head", "<body", "<script", "<title"].into_iter().any(starts) {
        return "text/html";
    }
    let binary = |b: &u8| matches!(b, 0..=8 | 0x0b | 0x0e..=0x1a | 0x1c..=0x1f);
    if d.iter().any(binary) { "application/octet-stream" } else { "text/plain" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, serve};

    #[test]
    fn content_disposition() {
        for (cd, want) in [
            (r#"attachment; filename="movie.mp4""#, "movie.mp4"),
            ("attachment; filename=movie.mp4", "movie.mp4"),
            ("attachment; filename*=UTF-8''some%20file.mp4", "some file.mp4"),
            (r#"attachment; filename="plain.mp4"; filename*=UTF-8''fancy.mp4"#, "fancy.mp4"),
            (r#"attachment; filename="../../etc/passwd""#, "passwd"),
            (r#"attachment; filename="a; b.txt""#, "a; b.txt"),
            ("", ""),
            ("not a valid header", ""),
            (r#"attachment; filename="..""#, ""),
        ] {
            assert_eq!(disposition_name(cd).unwrap_or_default(), want, "{cd}");
        }
    }

    #[test]
    fn types_to_extensions() {
        for (ct, want) in [
            ("video/mp4; charset=binary", ".mp4"),
            ("image/jpeg", ".jpg"),
            ("application/octet-stream", ""),
            ("nonsense/type-that-does-not-exist", ""),
        ] {
            assert_eq!(ext_by_type(ct), want);
        }
        assert!(!ext_by_type("application/epub+zip").is_empty());
    }

    #[test]
    fn sniffing() {
        assert_eq!(sniff_ext(b"\x89PNG\r\n\x1a\nrest"), ".png");
        assert_eq!(sniff_ext(b"\0\0\0\x18ftypisom"), ".mp4");
        assert_eq!(sniff_ext(b"\x1a\x45\xdf\xa3 matroska"), ".mkv");
        assert_eq!(sniff_ext(b"  <!DOCTYPE HTML><p>"), ".html");
        assert_eq!(sniff_ext(b"hello"), ".txt");
        assert_eq!(sniff_ext(b"\x01\x02\x03"), "");
        assert_eq!(sniff_ext(b""), "");
    }

    #[tokio::test]
    async fn asks_the_server_only_when_the_url_has_no_extension() {
        assert_eq!(from_url("https://example.invalid/files/report%201.pdf?x=1", None).await, "report 1.pdf");
        let srv = serve(|r| {
            let rep = Reply::ok(if r.method == "HEAD" { "" } else { "\u{0}asm" });
            match r.path.as_str() {
                "/go" => Reply::status(302).with("Location", "/named"),
                "/named" => rep.with("Content-Disposition", "attachment; filename=n.iso"),
                _ => rep.with("Content-Type", "application/octet-stream"),
            }
        })
        .await;
        assert_eq!(from_url(&srv.url("/dld/opaque"), None).await, "opaque.wasm");
        assert_eq!(from_url(&srv.url("/go"), None).await, "n.iso");
        assert_eq!(from_url("http://127.0.0.1:1/opaque", None).await, "opaque");
        assert_eq!(from_url("http://127.0.0.1:1/", None).await, "download");
    }

    #[tokio::test]
    async fn looks_at_what_a_link_leads_to() {
        let srv = serve(|r| match (r.method.as_str(), r.path.as_str()) {
            (_, "/gone.zip") => Reply::status(404),
            // No size until it's asked for, then in a range.
            ("HEAD", "/quiet/x") => Reply::ok("").with("Content-Type", "application/zip"),
            ("HEAD", "/no-head.zip") => Reply::status(405),
            (_, "/page") => Reply::ok("<html>").with("Content-Type", "text/html; charset=utf-8"),
            _ => Reply::file(&r, &vec![7u8; 5000].into()),
        })
        .await;
        let look = async |path: &str| look(&srv.url(path), None).await.map_err(|e| e.to_string());
        let is = |name: &str, size, page| Ok(Look { name: name.into(), size, page });
        assert_eq!(look("/dir/a%20b.iso?x=1").await, is("a b.iso", 5000, false));
        assert_eq!(look("/quiet/x").await, is("x.zip", 5000, false));
        assert_eq!(look("/no-head.zip").await, is("no-head.zip", 5000, false));
        assert_eq!(look("/page").await, is("page.html", 6, true));
        assert_eq!(look("/gone.zip").await, Err("the server answered 404 Not Found".into()));
    }
}
