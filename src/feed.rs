//! RSS and Atom: podcasts, feeds of torrents, and the small feed that
//! YouTube has of each channel and playlist.

use std::{sync::LazyLock, time::Duration};

use anyhow::{Context, Result, bail};
use chrono::DateTime;
use quick_xml::{
    Reader,
    escape::resolve_predefined_entity,
    events::{BytesStart, Event},
};
use regex::Regex;
use url::Url;

use crate::{
    httpx::{self, Body},
    store::{
        JobOptions,
        follow::{About, Feed, Video},
    },
};

const TIMEOUT: Duration = Duration::from_secs(30);
/// Some podcasts have a thousand episodes, each with a long text.
const MAX_SIZE: usize = 16 << 20;
/// The newest of them, and how many are read to find those.
const MAX_ITEMS: usize = 500;
const MAX_READ: usize = 10_000;
const MAX_TEXT: usize = 2000;
/// So deep in one another, elements are up to no good.
const MAX_DEPTH: usize = 64;

/// How many YouTube's have.
pub const YOUTUBE_ITEMS: usize = 15;
const YOUTUBE: &str = "https://www.youtube.com/feeds/videos.xml";

#[derive(Debug, Default, PartialEq)]
pub struct Contents {
    pub title: String,
    pub author: String,
    /// A link to its picture, or "".
    pub picture: String,
    /// Newest first.
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub link: String,
    pub file: String,
    /// The file's type, such as "audio/mpeg".
    pub kind: String,
    pub magnet: String,
    pub picture: String,
    pub author: String,
    pub duration: f64,
    pub published: i64,
}

/// What the server said about a feed.
#[derive(Debug)]
pub enum Answer {
    Same,
    New { contents: Contents, tag: String, modified: String },
}

/// The feed that YouTube has of a channel's or playlist's page, going by
/// their ID.
pub fn of_youtube(id: &str) -> Option<String> {
    let safe = id.len() >= 12 && id.len() <= 80 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    let name = if is_channel_id(id) { "channel_id" } else { "playlist_id" };
    (safe && id != "WL" && id != "LL").then(|| format!("{YOUTUBE}?{name}={id}"))
}

pub fn is_channel_id(id: &str) -> bool {
    id.len() == 24 && id.starts_with("UC") && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Reads one, unless it's as it was the last time.
pub async fn read(f: &Feed) -> Result<Answer> {
    let known = [("If-None-Match", f.tag.as_str()), ("If-Modified-Since", f.modified.as_str())];
    let (resp, data) = tokio::time::timeout(TIMEOUT, get(&f.link, &f.link, &known)).await.context("the site didn't answer")??;
    if resp.0 == 304 {
        return Ok(Answer::Same);
    }
    Ok(Answer::New { contents: parse(&data)?, tag: resp.1, modified: resp.2 })
}

/// The feed at `link`, or that of the page there, and where it is. `None` if
/// there's none.
pub async fn find(link: &str) -> Result<Option<(String, Contents)>> {
    let work = async {
        let (_, data) = get(link, link, &[]).await?;
        if let Ok(found) = parse(&data) {
            return Ok(Some((link.to_string(), found)));
        }
        let Some(at) = named_in(&String::from_utf8_lossy(&data), link) else { return Ok(None) };
        let (_, data) = get(&at, link, &[]).await?;
        Ok(parse(&data).ok().map(|found| (at, found)))
    };
    tokio::time::timeout(TIMEOUT, work).await.context("the site didn't answer")?
}

type Said = (u16, String, String);

async fn get(url: &str, from: &str, known: &[(&str, &str)]) -> Result<(Said, Vec<u8>)> {
    let resp = httpx::get_if_changed(url, from, true, known).await?;
    let header = |name| httpx::header(&resp, name).filter(|v| v.len() < 500).unwrap_or_default().to_string();
    let said = (resp.status().as_u16(), header("etag"), header("last-modified"));
    if said.0 == 304 {
        return Ok((said, vec![]));
    }
    if !resp.status().is_success() {
        return Err(httpx::refused(resp.status()));
    }
    let kind = header("content-type");
    if ["video/", "audio/", "image/", "application/octet-stream", "application/zip"].iter().any(|k| kind.starts_with(k)) {
        return Ok((said, vec![]));
    }
    let (mut body, mut data) = (Body::new(resp), vec![]);
    while let Some(more) = body.next().await? {
        if data.len() + more.len() > MAX_SIZE {
            bail!("that feed is too large");
        }
        data.extend_from_slice(&more);
    }
    Ok((said, data))
}

/// The feed a web page says it has.
fn named_in(page: &str, at: &str) -> Option<String> {
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<link\b[^>]{1,2000}>").unwrap());
    static VALUE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?is)\b(rel|type|href)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#).unwrap());
    LINK.find_iter(page).find_map(|link| {
        let value = |name: &str| {
            let found = VALUE.captures_iter(link.as_str()).find(|c| c[1].eq_ignore_ascii_case(name))?;
            (2..5).find_map(|i| found.get(i)).map(|v| v.as_str().replace("&amp;", "&"))
        };
        let feed = matches!(value("type")?.to_lowercase().trim(), "application/rss+xml" | "application/atom+xml");
        let other = value("rel")?.to_lowercase().split_whitespace().any(|r| r == "alternate");
        // Every blog has one of what's said about it, too.
        let comments = value("href")?.contains("/comments/");
        (feed && other && !comments).then(|| Url::parse(at).ok()?.join(&value("href")?).ok().map(String::from)).flatten()
    })
}

fn attribute(e: &BytesStart, name: &[u8]) -> String {
    let found = e.attributes().with_checks(false).flatten().find(|a| a.key.local_name().as_ref() == name);
    let raw = found.map(|a| String::from_utf8_lossy(&a.value).into_owned()).unwrap_or_default();
    // Only what XML itself knows: nothing that the file makes up.
    quick_xml::escape::unescape(&raw).map(|v| v.trim().to_string()).unwrap_or(raw)
}

fn time(s: &str) -> i64 {
    // Some write "UT", or the day's name wrongly.
    let s = s.trim();
    let bare = s.split_once(", ").map_or(s, |(_, rest)| rest);
    let found =
        DateTime::parse_from_rfc3339(s).or_else(|_| DateTime::parse_from_rfc2822(bare)).or_else(|_| DateTime::parse_from_rfc2822(s));
    found.map_or(0, |t| t.timestamp())
}

/// "1:02:03", "62:03" or "3723".
fn length(s: &str) -> f64 {
    crate::format::clock(s).unwrap_or_default()
}

fn set(to: &mut String, text: &str) {
    if to.is_empty() {
        *to = text.trim().chars().take(MAX_TEXT).collect();
    }
}

/// What a feed says, whichever of the kinds it is.
pub fn parse(data: &[u8]) -> Result<Contents> {
    let mut r = Reader::from_reader(data);
    r.config_mut().check_end_names = false;
    r.config_mut().allow_unmatched_ends = true;
    let (mut found, mut item): (Contents, Option<Item>) = Default::default();
    // The elements around, and the text in the innermost.
    let (mut around, mut text): (Vec<String>, String) = Default::default();
    let mut known = false;
    loop {
        let event = match r.read_event() {
            Ok(e) => e,
            // Cut off, or broken further on. What came before is still right.
            Err(_) if known && !found.items.is_empty() => break,
            Err(_) => bail!("that isn't a feed"),
        };
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_lowercase();
                if !known {
                    known = matches!(name.as_str(), "rss" | "feed" | "rdf");
                    if !known {
                        bail!("that isn't a feed");
                    }
                }
                text.clear();
                begun(&name, &e, &mut found, &mut item);
                if !empty {
                    around.push(name);
                    if around.len() > MAX_DEPTH {
                        bail!("that isn't a feed");
                    }
                }
            }
            Event::End(_) => {
                let Some(name) = around.pop() else { continue };
                let within = around.last().map(String::as_str).unwrap_or_default();
                ended(&name, within, &text, &mut found, &mut item);
                text.clear();
                if found.items.len() >= MAX_READ {
                    break;
                }
            }
            Event::Eof => break,
            _ if text.len() > 4 * MAX_TEXT => {}
            Event::Text(t) => text.push_str(&String::from_utf8_lossy(&t)),
            Event::CData(t) => text.push_str(&String::from_utf8_lossy(&t)),
            Event::GeneralRef(e) => match e.resolve_char_ref() {
                Ok(Some(c)) => text.push(c),
                _ => text.push_str(resolve_predefined_entity(&String::from_utf8_lossy(&e)).unwrap_or_default()),
            },
            _ => {}
        }
    }
    if !known {
        bail!("that isn't a feed");
    }
    // As they come, except where the dates all say otherwise: some podcasts
    // begin with the first episode.
    let dates: Vec<i64> = found.items.iter().map(|i| i.published).collect();
    if dates.iter().all(|d| *d > 0) && dates.first() < dates.last() {
        found.items.sort_by_key(|i| std::cmp::Reverse(i.published));
    }
    found.items.truncate(MAX_ITEMS);
    Ok(found)
}

fn begun(name: &str, e: &BytesStart, found: &mut Contents, item: &mut Option<Item>) {
    let Some(i) = item else {
        match name {
            "item" | "entry" => *item = Some(Item::default()),
            // iTunes' own, with the address as an attribute.
            "image" => set(&mut found.picture, &attribute(e, b"href")),
            _ => {}
        }
        return;
    };
    let mut file = |url: String, kind: String| {
        let better = i.file.is_empty() || (!is_media(&i.kind) && is_media(&kind));
        if better && !url.is_empty() {
            (i.file, i.kind) = (url, kind.to_lowercase());
        }
    };
    match name {
        "enclosure" => file(attribute(e, b"url"), attribute(e, b"type")),
        // With a namespace it's a file; YouTube has a player there.
        "content" if is_media(&attribute(e, b"type")) => file(attribute(e, b"url"), attribute(e, b"type")),
        "link" => match attribute(e, b"rel").as_str() {
            "enclosure" => file(attribute(e, b"href"), attribute(e, b"type")),
            "" | "alternate" => set(&mut i.link, &attribute(e, b"href")),
            _ => {}
        },
        "image" => set(&mut i.picture, &attribute(e, b"href")),
        "thumbnail" => set(&mut i.picture, &attribute(e, b"url")),
        _ => {}
    }
}

fn is_media(kind: &str) -> bool {
    let kind = kind.to_lowercase();
    kind.starts_with("audio/") || kind.starts_with("video/")
}

fn ended(name: &str, within: &str, text: &str, found: &mut Contents, item: &mut Option<Item>) {
    let direct = matches!(within, "item" | "entry");
    match item {
        Some(i) => match name {
            "item" | "entry" => {
                let mut i = item.take().unwrap_or_default();
                if i.magnet.is_empty() && i.link.starts_with("magnet:") {
                    i.magnet = i.link.clone();
                }
                if i.id.is_empty() {
                    i.id = [&i.link, &i.file, &i.title].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default();
                }
                if !i.id.is_empty() {
                    found.items.push(i);
                }
            }
            "title" if direct => set(&mut i.title, text),
            "link" if direct => set(&mut i.link, text),
            "guid" | "id" if direct => set(&mut i.id, text),
            // YouTube's own name for it is the one that yt-dlp has.
            "videoid" => i.id = text.trim().into(),
            "pubdate" | "published" | "date" => i.published = time(text),
            "updated" if i.published == 0 => i.published = time(text),
            "duration" => i.duration = length(text),
            "magneturi" => set(&mut i.magnet, text),
            "author" | "creator" if direct => set(&mut i.author, text),
            "name" if within == "author" => set(&mut i.author, text),
            _ => {}
        },
        None => match (within, name) {
            ("channel" | "feed", "title") => set(&mut found.title, text),
            ("channel" | "feed", "author") => set(&mut found.author, text),
            ("author", "name") => set(&mut found.author, text),
            ("image", "url") | ("feed", "logo") => set(&mut found.picture, text),
            _ => {}
        },
    }
}

/// Whether a name has one of the words in `with`, if there are any, and none
/// of those in `without`. Both are separated by commas.
pub fn wanted(name: &str, with: &str, without: &str) -> bool {
    let name = name.to_lowercase();
    let words = |list: &str| -> Vec<String> { list.split(',').map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty()).collect() };
    let with = words(with);
    (with.is_empty() || with.iter().any(|w| name.contains(w))) && !words(without).iter().any(|w| name.contains(w))
}

impl Contents {
    /// What there is to download, newest first.
    pub fn videos(&self) -> Vec<Video> {
        self.items.iter().filter_map(|i| i.video(&self.author)).collect()
    }
}

impl Item {
    fn video(&self, author: &str) -> Option<Video> {
        let web = |l: &str| Url::parse(l).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
        let torrent = |l: &str| Url::parse(l).is_ok_and(|u| u.path().to_lowercase().ends_with(".torrent"));
        let magnet = self.magnet.starts_with("magnet:?") && self.magnet.len() < 16 << 10;
        let mut about = About { published: self.published, ..Default::default() };
        let link = if magnet {
            about.torrent = true;
            &self.magnet
        } else if web(&self.file) && (self.kind.contains("bittorrent") || torrent(&self.file)) {
            about.torrent = true;
            &self.file
        } else if web(&self.file) && (is_media(&self.kind) || self.kind.is_empty() || self.kind == "application/octet-stream") {
            about.file = if self.kind.is_empty() { "audio/mpeg".into() } else { self.kind.clone() };
            &self.file
        } else if web(&self.link) && torrent(&self.link) {
            about.torrent = true;
            &self.link
        } else if web(&self.link) && Url::parse(&self.link).is_ok_and(|u| crate::social::is_video(&u)) {
            &self.link
        } else {
            return None;
        };
        if web(&self.picture) {
            about.picture.clone_from(&self.picture);
        }
        about.artist = if self.author.is_empty() { author } else { &self.author }.into();
        let title = if self.title.is_empty() { "Untitled".into() } else { self.title.clone() };
        Some(Video { id: self.id.clone(), link: link.clone(), title, duration: self.duration, about, ..Default::default() })
    }
}

/// The options for a file of a podcast: what a music app is to show of it.
pub fn song(show: &str, v: &Video, picture: &str) -> JobOptions {
    let date = DateTime::from_timestamp(v.about.published, 0).filter(|_| v.about.published > 0).map(|d| d.format("%Y-%m-%d").to_string());
    let cover = if v.about.picture.is_empty() { picture } else { &v.about.picture };
    let song = crate::store::Song {
        title: v.title.clone(),
        artist: if v.about.artist.is_empty() { show.into() } else { v.about.artist.clone() },
        album: show.into(),
        date: date.unwrap_or_default(),
        cover: cover.into(),
    };
    JobOptions { song: Some(song), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, serve};

    const PODCAST: &str = r#"<?xml version="1.0"?><!DOCTYPE rss [<!ENTITY boom "x"><!ENTITY file SYSTEM "file:///etc/passwd">]>
        <rss xmlns:itunes="i" xmlns:media="m" xmlns:atom="a"><channel><title>Night &amp; Day</title><itunes:author>Radio</itunes:author>
        <atom:link rel="self" href="https://x/self"/><image><url>https://x/show.jpg</url><title>Not this</title></image>
        <item><title><![CDATA[Two <b>]]></title><guid isPermaLink="false">g2</guid><pubDate>Tue, 02 Jan 2024 10:00:00 GMT</pubDate>
        <enclosure url="https://x/2.mp3?a=1&amp;b=2" length="5" type="audio/mpeg"/><itunes:duration>1:02:03</itunes:duration>
        <itunes:image href="https://x/2.jpg"/><media:content url="https://x/2.png" type="image/png"/></item>
        <item><title>One &boom;&file;</title><enclosure url="https://x/1.mp3" type="audio/mpeg"/><pubDate>Mon, 01 Jan 2024 10:00:00 +0000</pubDate></item>
        <item><title>Only words</title><link>https://x/post</link></item></channel></rss>"#;

    #[test]
    fn podcasts() {
        let c = parse(PODCAST.as_bytes()).unwrap();
        assert_eq!((c.title.as_str(), c.author.as_str(), c.picture.as_str()), ("Night & Day", "Radio", "https://x/show.jpg"));
        assert_eq!(c.items[1].title, "One", "nothing the file makes up is read");
        let all = c.videos();
        assert_eq!(all.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["g2", "https://x/1.mp3"]);
        let v = &all[0];
        assert_eq!((v.title.as_str(), v.link.as_str(), v.duration), ("Two <b>", "https://x/2.mp3?a=1&b=2", 3723.0));
        let song = song(&c.title, v, &c.picture).song.unwrap();
        let song = [song.title, song.artist, song.album, song.date, song.cover];
        assert_eq!(song, ["Two <b>", "Radio", "Night & Day", "2024-01-02", "https://x/2.jpg"]);
    }

    #[test]
    fn torrents() {
        let c = parse(
            br#"<rss xmlns:torrent="t"><channel><title>Linux</title>
            <item><title>A</title><link>https://x/a.torrent?k=1</link></item>
            <item><title>B</title><link>https://x/b</link><torrent:magnetURI><![CDATA[magnet:?xt=urn:btih:b]]></torrent:magnetURI></item>
            <item><title>C</title><link>magnet:?xt=urn:btih:c</link></item>
            <item><title>D</title><enclosure type="application/x-bittorrent" url="https://x/get?id=4"/></item>
            <item><title>E</title><enclosure type="application/x-bittorrent" url="file:///etc/passwd"/></item>
            <item><title>F</title><link>javascript:x.torrent</link></item></channel></rss>"#,
        )
        .unwrap();
        let all: Vec<_> = c.videos().into_iter().map(|v| (v.title, v.link, v.about.torrent)).collect();
        let want =
            [("A", "https://x/a.torrent?k=1"), ("B", "magnet:?xt=urn:btih:b"), ("C", "magnet:?xt=urn:btih:c"), ("D", "https://x/get?id=4")];
        assert_eq!(all, want.map(|(t, l)| (t.to_string(), l.to_string(), true)));
    }

    #[test]
    fn youtubes_own() {
        let c = parse(
            br#"<feed xmlns:yt="y" xmlns:media="m"><title>Kitchen</title><author><name>K</name></author><published>2010-01-01T00:00:00+00:00</published>
            <entry><id>yt:video:a_1</id><yt:videoId>a_1</yt:videoId><title>Soup</title><link rel="alternate" href="https://www.youtube.com/watch?v=a_1"/>
            <author><name>K</name></author><published>2024-01-02T03:04:05+00:00</published><updated>2024-02-02T03:04:05+00:00</updated>
            <media:group><media:title>Soup</media:title><media:content url="https://www.youtube.com/v/a_1" type="application/x-shockwave-flash"/></media:group>
            </entry></feed>"#,
        )
        .unwrap();
        let i = &c.items[0];
        assert_eq!((i.id.as_str(), i.title.as_str(), i.published, c.title.as_str()), ("a_1", "Soup", 1704164645, "Kitchen"));
        assert_eq!(i.video("").unwrap().link, "https://www.youtube.com/watch?v=a_1");
        assert_eq!(of_youtube("UCabcdefghijklmnopqrstuv").unwrap(), format!("{YOUTUBE}?channel_id=UCabcdefghijklmnopqrstuv"));
        assert_eq!(of_youtube("PLabcdefghijkl").unwrap(), format!("{YOUTUBE}?playlist_id=PLabcdefghijkl"));
        assert!(of_youtube("WL").is_none() && of_youtube("PL&abcdefghijklm").is_none());
    }

    #[test]
    fn the_oldest_first_is_turned_round() {
        let item = |id: u32| format!("<item><guid>{id}</guid><pubDate>0{id} Jan 2024 10:00:00 GMT</pubDate></item>");
        let c = parse(format!("<rss><channel>{}{}</channel></rss>", item(1), item(2)).as_bytes()).unwrap();
        assert_eq!(c.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["2", "1"]);
        let many = format!("<rss><channel>{}</channel></rss>", item(1).repeat(MAX_ITEMS + 5));
        assert_eq!(parse(many.as_bytes()).unwrap().items.len(), MAX_ITEMS);
        assert!(parse(format!("<rss>{}", "<a>".repeat(MAX_DEPTH)).as_bytes()).is_err());
        for not in ["", "hello", "<html><title>x</title></html>", "{}"] {
            assert!(parse(not.as_bytes()).is_err(), "{not}");
        }
    }

    #[test]
    fn words() {
        assert!(wanted("Ubuntu Desktop 24", "server, desktop", "arm"));
        assert!(!wanted("Ubuntu Desktop ARM", "desktop", "arm"));
        assert!(!wanted("Ubuntu", "desktop", ""));
        assert!(wanted("Ubuntu", " , ", ","));
    }

    #[tokio::test]
    async fn found_by_its_page_and_asked_for_only_if_it_changed() {
        let page = r#"<html><LINK rel=stylesheet href=a.css><link href='/comments/feed' type='application/rss+xml' rel='alternate'>
            <link rel="alternate" type="application/rss+xml" title="T" href="/feed?a=1&amp;b=2"></html>"#;
        let srv = serve(move |r| match r.path.as_str() {
            "/show" => Reply::ok(page),
            "/plain" => Reply::ok("<html></html>"),
            "/big" => Reply::ok(vec![b' '; MAX_SIZE + 1]),
            _ if r.header("if-none-match") == "\"1\"" => Reply::status(304),
            _ => Reply::ok(PODCAST).with("ETag", "\"1\""),
        })
        .await;
        let (at, c) = find(&srv.url("/show")).await.unwrap().unwrap();
        assert_eq!((at, c.items.len()), (srv.url("/feed?a=1&b=2"), 3));
        assert!(find(&srv.url("/plain")).await.unwrap().is_none());
        assert!(find(&srv.url("/big")).await.unwrap_err().to_string().contains("too large"));

        let mut f = Feed { link: srv.url("/feed"), ..Default::default() };
        let Answer::New { tag, .. } = read(&f).await.unwrap() else { panic!("it's new") };
        f.tag = tag;
        assert!(matches!(read(&f).await.unwrap(), Answer::Same));
    }
}
