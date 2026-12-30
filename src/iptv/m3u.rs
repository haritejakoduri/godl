//! Reads an M3U playlist of TV channels. There's no standard for one:
//! every provider and player added what it liked, so nothing here fails,
//! and what makes no sense is passed over.

use std::io::{self, BufRead, Read};

use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};

/// A line longer than this isn't one, but some other file.
const MAX_LINE: u64 = 64 << 10;
pub const MAX_CHANNELS: usize = 200_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Channel {
    pub name: String,
    pub group: String,
    pub logo: String,
    /// What the programme guide knows it by.
    pub guide_id: String,
    pub url: String,
    /// "Name: value", to be sent when it's asked for.
    pub headers: Vec<String>,
}

#[derive(Debug, Default)]
pub struct List {
    pub channels: Vec<Channel>,
    /// Where it says its programme guide is.
    pub guides: Vec<String>,
    /// Films and series, which some providers put in as well.
    pub films: usize,
    /// It isn't a list of channels but the stream of one.
    pub stream: bool,
}

/// What a channel can be played from.
pub fn playable(url: &str) -> bool {
    const SCHEMES: &[&str] = &["http", "https", "rtmp", "rtmps", "rtsp", "rtsps", "udp", "rtp"];
    url.len() < 4096 && url.split_once("://").is_some_and(|(s, rest)| !rest.is_empty() && SCHEMES.contains(&s.to_lowercase().as_str()))
}

fn is_film(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or_default().to_lowercase();
    path.contains("/movie/") || path.contains("/series/") || [".mp4", ".mkv", ".avi", ".mov"].iter().any(|e| path.ends_with(e))
}

/// UTF-8, or else what older programs on Windows write.
fn text(line: &[u8]) -> String {
    String::from_utf8(line.to_vec()).unwrap_or_else(|_| line.iter().map(|b| *b as char).collect())
}

/// The `key="value"` pairs of an #EXTINF line, and the name after them.
fn attributes(mut s: &str) -> (Vec<(String, String)>, &str) {
    let mut found = vec![];
    loop {
        // The name comes after the first comma outside quotes.
        let Some(at) = s.find(['=', ',']) else { return (found, "") };
        if s.as_bytes()[at] == b',' {
            return (found, s[at + 1..].trim());
        }
        let key = s[..at].rsplit([' ', '\t', '"']).next().unwrap_or_default().to_lowercase();
        let rest = &s[at + 1..];
        let (value, after) = match rest.strip_prefix('"') {
            // A quote that's never closed ends where the name begins.
            Some(r) => match r.find('"').or_else(|| r.find(',')) {
                Some(end) => (&r[..end], if r.as_bytes()[end] == b'"' { &r[end + 1..] } else { &r[end..] }),
                None => (r, ""),
            },
            None => rest.split_at(rest.find([' ', ',']).unwrap_or(rest.len())),
        };
        found.push((key, value.trim().to_string()));
        s = after;
    }
}

/// A header, if it can be sent as one.
pub fn header(name: &str, value: &str) -> Option<String> {
    let name = match name.trim().to_lowercase().as_str() {
        "http-user-agent" | "user-agent" => "User-Agent".into(),
        "http-referrer" | "http-referer" | "referer" | "referrer" => "Referer".into(),
        "http-origin" | "origin" => "Origin".into(),
        "http-cookie" | "cookie" => "Cookie".into(),
        "authorization" => "Authorization".into(),
        x if x.starts_with("x-") => x.to_string(),
        _ => return None,
    };
    let value = value.trim().trim_matches('"');
    let ok = http::HeaderName::from_bytes(name.as_bytes()).is_ok() && http::HeaderValue::from_str(value).is_ok();
    (ok && !value.is_empty()).then(|| format!("{name}: {value}"))
}

pub fn read(mut from: impl BufRead) -> io::Result<List> {
    let mut list = List::default();
    let mut next = Channel::default();
    let mut group = String::new();
    let mut line = vec![];
    loop {
        line.clear();
        let n = (&mut from).take(MAX_LINE).read_until(b'\n', &mut line)? as u64;
        if n == 0 {
            break;
        }
        if n == MAX_LINE && line.last() != Some(&b'\n') {
            // Past the rest of it.
            while !from.fill_buf()?.is_empty() {
                let buf = from.fill_buf()?;
                let end = buf.iter().position(|b| *b == b'\n');
                let n = end.map_or(buf.len(), |e| e + 1);
                from.consume(n);
                if end.is_some() {
                    break;
                }
            }
            continue;
        }
        let line = text(&line);
        let line = line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() {
            continue;
        }
        let Some(tag) = line.strip_prefix('#') else {
            let (url, given) = line.split_once('|').unwrap_or((line, ""));
            let mut c = Channel { url: url.trim().into(), ..std::mem::take(&mut next) };
            if !playable(&c.url) {
                continue;
            }
            if is_film(&c.url) {
                list.films += 1;
                continue;
            }
            let decoded = |s: &str| percent_decode_str(s).decode_utf8_lossy().into_owned();
            c.headers.extend(given.split('&').filter_map(|h| h.split_once('=')).filter_map(|(k, v)| header(k, &decoded(v))));
            if c.name.is_empty() {
                let end = c.url.split(['?', '#']).next().unwrap_or_default().rsplit('/').next().unwrap_or_default();
                c.name = decoded(end.rsplit_once('.').map_or(end, |(stem, _)| stem));
            }
            if c.group.is_empty() {
                c.group.clone_from(&group);
            }
            if !c.name.is_empty() && list.channels.len() < MAX_CHANNELS {
                list.channels.push(c);
            }
            continue;
        };
        let (name, rest) = tag.split_once(':').unwrap_or((tag, ""));
        match name.split_whitespace().next().unwrap_or_default().to_uppercase().as_str() {
            "EXTM3U" => {
                let all = attributes(&tag["EXTM3U".len()..]).0;
                let guides = all.into_iter().filter(|(k, _)| ["url-tvg", "x-tvg-url", "tvg-url"].contains(&k.as_str()));
                list.guides.extend(guides.flat_map(|(_, v)| v.split(',').map(|u| u.trim().to_string()).collect::<Vec<_>>()));
                list.guides.retain(|u| u.starts_with("http"));
            }
            "EXTINF" => {
                let (all, name) = attributes(rest);
                let mut title = String::new();
                for (k, v) in all {
                    match k.as_str() {
                        "tvg-id" => next.guide_id = v,
                        "tvg-logo" | "logo" => next.logo = v,
                        "tvg-name" => title = v,
                        // One in several is looked for in the first.
                        "group-title" => next.group = v.split(';').next().unwrap_or_default().trim().into(),
                        "user-agent" | "http-user-agent" | "http-referrer" | "referer" => next.headers.extend(header(&k, &v)),
                        _ => {}
                    }
                }
                next.name = if name.is_empty() { title } else { name.into() };
            }
            // Those after it are in it too, until there's another.
            "EXTGRP" => {
                group = rest.trim().into();
                next.group.clone_from(&group);
            }
            "EXTVLCOPT" => next.headers.extend(rest.split_once('=').and_then(|(k, v)| header(k, v))),
            "EXTHTTP" => {
                let all: serde_json::Map<String, serde_json::Value> = serde_json::from_str(rest).unwrap_or_default();
                next.headers.extend(all.iter().filter_map(|(k, v)| header(k, v.as_str()?)));
            }
            "EXT-X-TARGETDURATION" | "EXT-X-STREAM-INF" => {
                list.stream = true;
                list.channels.clear();
                return Ok(list);
            }
            _ => {}
        }
    }
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(s: &str) -> List {
        read(s.as_bytes()).unwrap()
    }

    #[test]
    fn reads_what_providers_write() {
        let l = list(concat!(
            "\u{feff}#EXTM3U url-tvg=\"http://g.test/a.xml.gz, http://g.test/b.xml\" m3u-autoload=1\r\n",
            "#EXTINF:-1 tvg-id=\"news.in\" tvg-logo=\"http://l.test/n.png\" group-title=\"News;HD\",City News, late\r\n",
            "#EXTVLCOPT:http-user-agent=Some Player/1.0\r\n",
            "http://s.test/live/me/secret/1.ts|Referer=http%3A%2F%2Fs.test%2F&Foo=1\r\n\r\n",
            "#EXTINF:0 tvg-name=\"Wild Earth\" group-title=Nature,\n",
            "https://s.test/2.m3u8?x=1\n",
            "#EXTGRP:Music\n#EXTINF:-1,Music 24\nrtmp://s.test/m\n",
            "udp://@239.0.0.1:1234\n",
        ));
        assert_eq!(l.guides, ["http://g.test/a.xml.gz", "http://g.test/b.xml"]);
        let c = &l.channels;
        assert_eq!(c.len(), 4);
        assert_eq!((c[0].name.as_str(), c[0].group.as_str(), c[0].guide_id.as_str()), ("City News, late", "News", "news.in"));
        assert_eq!((c[0].url.as_str(), c[0].logo.as_str()), ("http://s.test/live/me/secret/1.ts", "http://l.test/n.png"));
        assert_eq!(c[0].headers, ["User-Agent: Some Player/1.0", "Referer: http://s.test/"]);
        assert_eq!((c[1].name.as_str(), c[1].group.as_str(), c[1].headers.len()), ("Wild Earth", "Nature", 0));
        assert_eq!((c[2].name.as_str(), c[2].group.as_str(), c[3].name.as_str()), ("Music 24", "Music", "@239.0.0"));
    }

    #[test]
    fn passes_over_what_makes_no_sense() {
        let long = "x".repeat(200_000);
        let l = list(&format!(
            "<html>\n{long}\n#EXTINF\n#EXTINF:-1 a=\"b,Open quote\nfile:///etc/passwd\nconcat:/etc/passwd\n/etc/passwd\nhttp://\n#EXTINF:-1,Good\nhttp://s.test/1|User-Agent=a%0D%0AHost: b\n#EXTINF:1,Film\nhttp://s.test/movie/a/b/3.mp4\n#EXTINF:-1,\n"
        ));
        assert_eq!((l.channels.len(), l.films, l.stream), (1, 1, false));
        assert_eq!((l.channels[0].name.as_str(), l.channels[0].headers.len()), ("Good", 0));
        let latin = read(&b"#EXTINF:-1,Caf\xe9 TV\nhttp://s.test/1\n"[..]).unwrap();
        assert_eq!(latin.channels[0].name, "Café TV");
        assert!(list("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nhttp://s.test/low.m3u8\n").stream);
    }

    #[test]
    fn a_long_list_takes_a_moment() {
        let mut s = String::from("#EXTM3U\n");
        for i in 0..60_000 {
            s += &format!(
                "#EXTINF:-1 tvg-id=\"c{i}\" tvg-logo=\"http://l.test/{i}.png\" group-title=\"G{}\",Channel {i}\nhttp://s.test/u/p/{i}\n",
                i % 90
            );
        }
        let start = std::time::Instant::now();
        assert_eq!(list(&s).channels.len(), 60_000);
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}
