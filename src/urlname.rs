//! Picks a filename for a direct link. Many are an opaque ID or token, so
//! when the URL has no extension the server is asked: Content-Disposition,
//! then Content-Type, then the first bytes of the body.

use std::time::Duration;

use percent_encoding::percent_decode_str;
use reqwest::{Method, Response};
use url::Url;

use crate::{httpx, paths, reqhdr::HeaderSet};

/// A nicety, not the download itself, so it gives up quickly.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// The filename to save `link` as.
pub async fn from_url(link: &str, headers: Option<&HeaderSet>) -> String {
    let base = Url::parse(link).ok().and_then(|u| url_base(&u)).unwrap_or_else(|| "download".into());
    if !extension(&base).is_empty() {
        return base;
    }
    let probed = tokio::time::timeout(PROBE_TIMEOUT, probe(link, headers)).await.ok().flatten();
    let Some((name, ext)) = probed else { return base };
    let mut name = name.unwrap_or(base);
    if extension(&name).is_empty() {
        name.push_str(&ext);
    }
    name
}

fn url_base(u: &Url) -> Option<String> {
    sanitize(&percent_decode_str(u.path()).decode_utf8_lossy())
}

/// From the last dot on, as in "a.tar.gz" → ".gz".
fn extension(name: &str) -> &str {
    name.rfind('.').map_or("", |i| &name[i..])
}

/// A name and extension from the server; `None` if it couldn't be asked.
async fn probe(link: &str, headers: Option<&HeaderSet>) -> Option<(Option<String>, String)> {
    let client = httpx::Transfer::for_job().ok()?;
    let ok = |r: &Response| r.status().as_u16() < 400;
    let get = || async {
        let r = httpx::fetch(&client, Method::GET, link, headers, Some("bytes=0-511")).await.ok()?;
        ok(&r).then_some(r)
    };
    let head = httpx::fetch(&client, Method::HEAD, link, headers, None).await.ok().filter(ok);
    let (mut resp, had_body) = match head {
        Some(r) => (r, false),
        None => (get().await?, true),
    };
    let name = httpx::header(&resp, "content-disposition").and_then(disposition_name).or_else(|| url_base(resp.url()));
    let mut ext = httpx::header(&resp, "content-type").map(ext_by_type).unwrap_or_default();
    if ext.is_empty() {
        if !had_body {
            match get().await {
                Some(r) => resp = r,
                None => return Some((name, ext)),
            }
        }
        ext = sniff_ext(&read_prefix(resp).await);
    }
    Some((name, ext))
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
fn sniff(d: &[u8]) -> &'static str {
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
}
