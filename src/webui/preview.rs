//! What a video link leads to, for the page to show before anything is
//! downloaded: its title, length and picture, and about how large it is.

use std::{collections::BTreeMap, path::Path, time::Duration};

use anyhow::{Context, Result};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde::Serialize;
use url::{Host, Url};

use super::{
    link::{Format, Page},
    media,
};
use crate::{follow, httpx, song, store::Song, urlname};

/// Of a long list, only so many are looked at.
const LISTED: usize = 100;
/// The page shows it no wider than a third of this, on a sharp screen.
const PICTURE_WIDTH: f64 = 480.0;
const MAX_PICTURE: usize = 2 << 20;

#[derive(Debug, Default, Serialize)]
pub struct Preview {
    pub name: String,
    /// In seconds, 0 if unknown.
    pub duration: f64,
    pub live: bool,
    /// How many videos it leads to.
    pub count: usize,
    /// How many lines the best picture has, such as 2160: 0 if that's not
    /// known or there's only sound.
    pub lines: i64,
    /// About how large it'd be, by the preset's name. Not every site says.
    pub sizes: BTreeMap<&'static str, i64>,
    /// As a data URI, or empty.
    pub picture: String,
    /// What'd be written into the file of one song.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub song: Option<Song>,
    /// The channel or playlist whose new videos could be followed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow: Option<Whose>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Whose {
    pub name: String,
    /// Empty if it's the link itself.
    pub link: String,
}

/// A list can be followed if it's one that grows, and not the parts of a
/// post; a video by whoever it's from.
fn whose(y: &Page, link: &str) -> Option<Whose> {
    let first = |a: &String, b: &String| if a.is_empty() { b.clone() } else { a.clone() };
    let by = |p: &Page| Whose { name: first(&p.channel, &p.uploader), link: first(&p.channel_url, &p.uploader_url) };
    if !y.entries.is_empty() && (follow::is_playlist(link) || follow::is_channel(link) || !y.channel_url.is_empty()) {
        let name = if follow::is_playlist(link) { first(&y.title, &y.channel) } else { first(&by(y).name, &y.title) };
        return Some(Whose { name, link: String::new() });
    }
    Some(by(y.entries.first().unwrap_or(y))).filter(|w| !w.name.is_empty() && !w.link.is_empty())
}

/// Asks yt-dlp about `link` without downloading it. `args` are the ones the
/// download would have for who's asking, and for how much of it is wanted.
/// Its picture is only fetched if there's somewhere to show it.
pub async fn preview(ytdlp: &Path, link: &str, args: Vec<String>, picture: bool) -> Result<Preview> {
    let mut all: Vec<String> = ["-J", "--flat-playlist", "--no-warnings", "-I"].map(String::from).into();
    all.push(format!(":{LISTED}"));
    all.extend(args);
    all.push(link.into());
    let page: Page = serde_json::from_slice(&media::run(ytdlp, all).await?).context("reading yt-dlp's answer")?;
    let pictures = if picture { pictures(&page) } else { vec![] };
    let follow = whose(&page, link);
    let mut p = Preview { follow, ..describe(page) };
    let near = Url::parse(link)?;
    for url in pictures {
        if let Some(found) = fetch(&url, &near).await {
            p.picture = found;
            break;
        }
    }
    Ok(p)
}

/// As a download would have it, so that it can be put right before.
fn song_of(y: &Page) -> Song {
    let split = song::split(&y.title).filter(|_| y.artist.is_empty() && y.track.is_empty());
    let first = |all: [&str; 3]| all.into_iter().find(|s| !s.is_empty()).unwrap_or_default().to_string();
    let year = if y.release_year > 0 { y.release_year.to_string() } else { y.upload_date.chars().take(4).collect() };
    Song {
        title: first([split.map_or("", |s| s.1), &y.track, &y.title]),
        artist: first([split.map_or("", |s| s.0), &y.artist, if y.uploader.is_empty() { &y.channel } else { &y.uploader }]),
        album: y.album.clone(),
        date: year,
        ..Default::default()
    }
}

fn describe(mut y: Page) -> Preview {
    // Many sites have a list of one, or of a video's parts.
    if y.entries.len() == 1 && y.formats.is_empty() {
        let mut only = y.entries.remove(0);
        if only.title.is_empty() {
            only.title = y.title;
        }
        y = only;
    }
    let lengths: Vec<f64> = y.entries.iter().map(|e| e.duration).collect();
    let listed = lengths.len();
    let count = listed.max(y.playlist_count).max(1);
    // Only a whole list has a length.
    let duration = if listed == 0 {
        y.duration
    } else if listed == count && lengths.iter().all(|d| *d > 0.0) {
        lengths.iter().sum()
    } else {
        0.0
    };
    let lines = best(&y).map_or(0.0, Format::lines) as i64;
    let song = (listed == 0).then(|| song_of(&y));
    Preview { duration, live: y.is_live, count, lines, sizes: sizes(&y), song, name: y.title, ..Default::default() }
}

/// The formats with a picture, or that may have one, from worst to best as
/// yt-dlp has them.
fn moving(y: &Page) -> impl DoubleEndedIterator<Item = &Format> {
    y.formats.iter().filter(|f| f.vcodec != "none")
}

fn sound(y: &Page) -> impl DoubleEndedIterator<Item = &Format> {
    y.formats.iter().filter(|f| f.vcodec == "none" && f.acodec != "none")
}

fn best(y: &Page) -> Option<&Format> {
    moving(y).next_back()
}

/// What each preset would come to, as far as the site says. yt-dlp can't be
/// asked for all of them at once, so this picks as it does.
fn sizes(y: &Page) -> BTreeMap<&'static str, i64> {
    let size = |f: &Format| [f.filesize, f.filesize_approx, f.tbr * 125.0 * y.duration].into_iter().find(|n| *n > 0.0);
    let with_sound = |f: &Format, sound: Option<&Format>| {
        let extra = if f.acodec == "none" { sound.and_then(size).unwrap_or(0.0) } else { 0.0 };
        Some(size(f)? + extra)
    };
    let up_to = |most: f64| {
        let lines = || moving(y).map(Format::lines).filter(|l| *l > 0.0);
        let fits = lines().filter(|l| *l <= most).reduce(f64::max).or_else(|| lines().reduce(f64::min))?;
        with_sound(moving(y).rev().find(|f| f.lines() == fits)?, sound(y).next_back())
    };
    let least = || {
        let lines = moving(y).map(Format::lines).reduce(f64::min)?;
        let small = |a: &&Format, b: &&Format| size(a).unwrap_or(f64::MAX).total_cmp(&size(b).unwrap_or(f64::MAX));
        with_sound(moving(y).filter(|f| f.lines() == lines).min_by(small)?, sound(y).min_by(small))
    };
    let only_sound = || size(sound(y).rfind(|f| !f.acodec.contains("c-3")).or_else(|| sound(y).next_back())?);
    let found = [
        ("best", best(y).and_then(|f| with_sound(f, sound(y).next_back()))),
        ("1080p", up_to(1080.0)),
        ("720p", up_to(720.0)),
        ("480p", up_to(480.0)),
        ("worst", least()),
        ("audio", only_sound()),
    ];
    found.into_iter().filter_map(|(name, n)| Some((name, n? as i64))).collect()
}

/// Where there's a picture: one just large enough, then the site's choice.
fn pictures(y: &Page) -> Vec<String> {
    let of = if y.thumbnails.is_empty() && y.thumbnail.is_empty() { y.entries.first().unwrap_or(y) } else { y };
    let fits = of.thumbnails.iter().filter(|t| t.width >= PICTURE_WIDTH).min_by(|a, b| a.width.total_cmp(&b.width));
    let last = of.thumbnails.last();
    let mut all: Vec<String> = vec![];
    for url in [fits.map(|t| &t.url), Some(&of.thumbnail), last.map(|t| &t.url)].into_iter().flatten() {
        if !url.is_empty() && !all.contains(url) {
            all.push(url.clone());
        }
    }
    all.truncate(2);
    all
}

/// A picture as a data URI. `near` is where the link itself leads.
pub async fn fetch(url: &str, near: &Url) -> Option<String> {
    let (kind, data) = fetch_data(url, near, MAX_PICTURE).await?;
    Some(format!("data:{kind};base64,{}", BASE64_STANDARD.encode(data)))
}

/// The same as it is, if it's what a music app can show.
pub async fn fetch_jpeg(url: &str, near: &Url) -> Option<Vec<u8>> {
    fetch_data(url, near, 2 * MAX_PICTURE).await.filter(|(kind, _)| *kind == "image/jpeg").map(|(_, data)| data)
}

/// A picture and what kind it is, of no more than `most` bytes.
pub async fn fetch_data(url: &str, near: &Url, most: usize) -> Option<(&'static str, Vec<u8>)> {
    let url = Url::parse(url).ok()?;
    if !outside(&url) && url.host() != near.host() {
        return None;
    }
    let mut resp = httpx::client(Duration::from_secs(10)).ok()?.get(url).send().await.ok()?.error_for_status().ok()?;
    let mut data = vec![];
    while let Some(more) = resp.chunk().await.ok()? {
        data.extend_from_slice(&more);
        if data.len() > most {
            return None;
        }
    }
    let kind = urlname::sniff(&data);
    let shown = matches!(kind, "image/jpeg" | "image/png" | "image/webp" | "image/gif");
    shown.then_some((kind, data))
}

/// Whether an address is out on the internet. A web page mustn't be able to
/// send godl to this machine or the ones around it.
fn outside(u: &Url) -> bool {
    match u.host() {
        Some(Host::Domain(d)) => d != "localhost" && !d.ends_with(".localhost"),
        Some(Host::Ipv4(a)) => !(a.is_loopback() || a.is_private() || a.is_link_local() || a.is_unspecified()),
        Some(Host::Ipv6(a)) => !(a.is_loopback() || a.is_unique_local() || a.is_unicast_link_local() || a.is_unspecified()),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, serve};

    fn page(json: &str) -> Page {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn how_large_each_quality_is() {
        // As yt-dlp lists them: storyboards and sound, then worst to best.
        let p = describe(page(
            r#"{"title": "Talk", "duration": 100, "is_live": null, "formats": [
            {"vcodec": "none", "acodec": "none", "height": 90, "filesize": 5},
            {"vcodec": "none", "acodec": "mp4a.40.2", "filesize": 1000},
            {"vcodec": "none", "acodec": "opus", "filesize": 1500},
            {"vcodec": "none", "acodec": "ec-3", "filesize": 9000},
            {"vcodec": "avc1", "acodec": "none", "width": 640, "height": 360, "filesize": 40000},
            {"vcodec": "avc1", "acodec": "mp4a.40.2", "width": 640, "height": 360, "filesize": 45000},
            {"vcodec": "avc1", "acodec": "none", "width": 1280, "height": 720, "filesize": null, "filesize_approx": 90000.5},
            {"vcodec": "vp9", "acodec": "none", "width": 1280, "height": 720, "tbr": 8},
            {"vcodec": "vp9", "acodec": "none", "width": 3840, "height": 2160, "filesize": 800000}]}"#,
        ));
        assert_eq!((p.name.as_str(), p.duration, p.live, p.count, p.lines), ("Talk", 100.0, false, 1, 2160));
        let want = [("1080p", 109000), ("480p", 45000), ("720p", 109000), ("audio", 1500), ("best", 809000), ("worst", 41000)];
        assert_eq!(p.sizes.into_iter().collect::<Vec<_>>(), want);
    }

    #[test]
    fn sites_that_say_little() {
        let p = describe(page(r#"{"title": "Clip", "formats": [{"url": "u", "height": null, "vcodec": null}]}"#));
        assert_eq!((p.duration, p.lines, p.sizes.len()), (0.0, 0, 0));
        let song = r#"{"title": "Song", "duration": 10, "formats": [{"vcodec": "none", "acodec": "mp3", "tbr": 128}]}"#;
        let p = describe(page(song));
        assert_eq!((p.lines, p.sizes.into_iter().collect::<Vec<_>>()), (0, vec![("audio", 160000)]));
        assert_eq!(describe(page("{}")).count, 1);
    }

    #[test]
    fn lists() {
        let p = describe(page(r#"{"title": "Course", "entries": [{"title": "1", "duration": 60}, {"title": "2", "duration": 90.5}]}"#));
        assert_eq!((p.name.as_str(), p.count, p.duration), ("Course", 2, 150.5));
        // Longer than what was listed.
        let p = describe(page(r#"{"title": "All", "playlist_count": 900, "entries": [{"duration": 60}, {"duration": null}]}"#));
        assert_eq!((p.count, p.duration), (900, 0.0));
        let one = r#"{"title": "Post", "entries": [{"title": "", "duration": 9, "formats": [{"vcodec": "avc1", "height": 480, "filesize": 7}]}]}"#;
        let p = describe(page(one));
        assert_eq!((p.name.as_str(), p.count, p.duration, p.lines, p.sizes["best"]), ("Post", 1, 9.0, 480, 7));
    }

    #[test]
    fn what_a_song_is_called() {
        let is = |json: &str| describe(page(json)).song.map(|s| [s.title, s.artist, s.album, s.date].join("|")).unwrap_or_default();
        assert_eq!(
            is(r#"{"title": "Anu - Rain (Official)", "uploader": "Label", "upload_date": "20240531"}"#),
            "Rain (Official)|Anu||2024"
        );
        let known = r#"{"title": "Rain - Live", "track": "Rain", "artist": "Anu", "album": "Monsoon", "release_year": 2023, "upload_date": "2024"}"#;
        assert_eq!(is(known), "Rain|Anu|Monsoon|2023");
        assert_eq!(is(r#"{"title": "Rain", "channel": "Anu"}"#), "Rain|Anu||");
        assert_eq!(is(r#"{"entries": [{"title": "1"}, {"title": "2"}]}"#), "");
    }

    #[test]
    fn whose_it_is() {
        let is = |json: &str, link: &str| whose(&page(json), link).map_or(String::new(), |w| format!("{}@{}", w.name, w.link));
        let video = r#"{"title": "Soup", "channel": "K", "channel_url": "https://x/K", "uploader": "k1"}"#;
        assert_eq!(is(video, "https://x/watch?v=1"), "K@https://x/K");
        let list = r#"{"title": "Slow Trains", "channel": "K", "entries": [{"title": "1"}]}"#;
        assert_eq!(is(list, "https://youtube.com/playlist?list=1"), "Slow Trains@");
        let post = r#"{"title": "Post", "entries": [{"uploader": "k", "uploader_url": "https://x/k"}, {}]}"#;
        assert_eq!(is(post, "https://x/p/1"), "k@https://x/k");
        assert_eq!(is(r#"{"uploader": "k"}"#, "https://x/1"), "", "with nowhere to look");
    }

    #[test]
    fn which_picture() {
        let y = r#"{"thumbnail": "big", "thumbnails": [
            {"url": "tiny", "width": 120}, {"url": "huge", "width": 1920}, {"url": "right", "width": 640}, {"url": "unknown"}]}"#;
        assert_eq!(pictures(&page(y)), ["right", "big"]);
        assert_eq!(pictures(&page(r#"{"entries": [{"thumbnails": [{"url": "a"}, {"url": "b"}]}]}"#)), ["b"]);
        assert!(pictures(&page("{}")).is_empty());
        for (url, out) in [
            ("https://i.example.com/a.jpg", true),
            ("http://93.184.215.14/a.jpg", true),
            ("http://127.0.0.1:9000/a.jpg", false),
            ("http://localhost/a.jpg", false),
            ("http://192.168.1.1/a.jpg", false),
            ("http://169.254.169.254/a.jpg", false),
            ("http://[::1]/a.jpg", false),
        ] {
            assert_eq!(outside(&Url::parse(url).unwrap()), out, "{url}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn asks_ytdlp() {
        use std::os::unix::fs::PermissionsExt;
        let srv = serve(|_| Reply::ok(b"\xff\xd8\xff".to_vec())).await;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("yt-dlp");
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in *gone*) echo 'ERROR: [site] 1: Gone' >&2; exit 1;; esac\n\
             echo \"$@\" > '{}/args'\necho '{{\"title\": \"A talk\", \"duration\": 61, \"thumbnail\": \"{}\"}}'\n",
            dir.path().display(),
            srv.url("/p.jpg")
        );
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let link = srv.url("/watch?v=1");
        let p = preview(&exe, &link, vec!["--no-playlist".into()], true).await.unwrap();
        assert_eq!((p.name.as_str(), p.duration, p.picture.as_str()), ("A talk", 61.0, "data:image/jpeg;base64,/9j/"));
        let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
        assert_eq!(args.trim(), format!("-J --flat-playlist --no-warnings -I :100 --no-playlist {link}"));
        let e = preview(&exe, &srv.url("/gone"), vec![], true).await.unwrap_err().to_string();
        assert!(e.contains("ERROR: [site] 1: Gone"), "{e}");
    }

    #[tokio::test]
    async fn only_pictures_come_back() {
        let srv = serve(|r| match r.path.as_str() {
            "/a.jpg" => Reply::ok("\u{89}PNG").with("Content-Type", "image/png"),
            "/big" => Reply::ok(vec![0xffu8; MAX_PICTURE + 1]),
            "/ok" => Reply::ok(b"\xff\xd8\xffrest".to_vec()),
            _ => Reply::status(404),
        })
        .await;
        let near = Url::parse(&srv.url("/")).unwrap();
        assert_eq!(fetch(&srv.url("/ok"), &near).await.unwrap(), "data:image/jpeg;base64,/9j/cmVzdA==");
        for path in ["/a.jpg", "/big", "/none"] {
            assert_eq!(fetch(&srv.url(path), &near).await, None, "{path}");
        }
        assert_eq!(fetch(&srv.url("/ok"), &Url::parse("https://example.com/").unwrap()).await, None, "nobody else's business");
    }
}
