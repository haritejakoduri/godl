//! Lyrics of songs, from LRCLIB, which anyone may ask without an account.
//! It learns the title, artist, album and length of each, and nothing else.

mod tags;

use std::{fs, path::Path, time::Duration};

use anyhow::{Context, Result};
use reqwest::{StatusCode, header::RETRY_AFTER};
use serde::{Deserialize, de::DeserializeOwned};
use tokio::{sync::Mutex, time::Instant};

use crate::{httpx, kinds, songs, store::nullable};

#[cfg(not(test))]
const AT: &str = "https://lrclib.net";
/// A song isn't kept waiting for longer than that.
const TIMEOUT: Duration = Duration::from_secs(8);
/// Left alone for so long if it doesn't answer, or has had enough.
const REST: Duration = Duration::from_secs(10 * 60);
const MOST_REST: Duration = Duration::from_secs(3600);
/// How many times in a row it may fail before that.
const FAILS: u32 = 2;
/// How far two recordings of the same may differ, in seconds.
const CLOSE: f64 = 3.0;
const MOST: usize = 2 << 20;
/// No song has as many.
const MOST_LYRICS: usize = 60_000;

/// What a song goes by.
#[derive(Clone, Copy, Debug, Default)]
pub struct Of<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    /// In seconds.
    pub length: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lyrics {
    pub plain: String,
    /// With the time of each line in front, as .lrc files have them.
    pub synced: String,
}

/// One of LRCLIB's.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Found {
    #[serde(deserialize_with = "nullable")]
    track_name: String,
    #[serde(deserialize_with = "nullable")]
    artist_name: String,
    #[serde(deserialize_with = "nullable")]
    duration: f64,
    #[serde(deserialize_with = "nullable")]
    plain_lyrics: String,
    #[serde(deserialize_with = "nullable")]
    synced_lyrics: String,
}

#[derive(Default)]
pub struct Service {
    /// Held while asking: one at a time.
    state: Mutex<State>,
    /// Another one, for tests.
    #[cfg(test)]
    pub at: std::sync::OnceLock<String>,
}

#[derive(Default)]
struct State {
    fails: u32,
    not_before: Option<Instant>,
}

/// What an answer comes to.
enum Said<T> {
    Found(T),
    Nothing,
    /// It wants to be left alone for a while.
    Enough(Duration),
}

impl Service {
    fn at(&self) -> Option<String> {
        #[cfg(test)]
        return self.at.get().cloned();
        #[cfg(not(test))]
        {
            // For trying it out with another one.
            #[cfg(debug_assertions)]
            if let Ok(at) = std::env::var("GODL_LRCLIB") {
                return Some(at);
            }
            Some(AT.into())
        }
    }

    /// The lyrics of a song, if there are any. That it couldn't be asked is
    /// no error: songs do without.
    pub async fn find(&self, of: Of<'_>) -> Option<Lyrics> {
        let at = self.at()?;
        let (title, artist) = (without_remarks(of.title), of.artist.trim());
        if title.is_empty() || artist.is_empty() {
            return None;
        }
        let mut s = self.state.lock().await;
        if s.not_before.is_some_and(|t| Instant::now() < t) {
            return None;
        }
        match look(&at, Of { title: &title, artist, ..of }).await {
            Ok(said) => {
                (s.fails, s.not_before) = (0, None);
                match said {
                    Said::Found(l) => return Some(l),
                    Said::Nothing => {}
                    Said::Enough(rest) => s.not_before = Some(Instant::now() + rest),
                }
            }
            Err(e) => {
                s.fails += 1;
                if s.fails >= FAILS {
                    (s.fails, s.not_before) = (0, Some(Instant::now() + REST));
                    crate::log!("looking up lyrics: {e:#}");
                }
            }
        }
        None
    }
}

async fn look(at: &str, of: Of<'_>) -> Result<Said<Lyrics>> {
    let client = httpx::client(TIMEOUT)?;
    // It only knows one by all four.
    if !of.album.is_empty() && of.length > 0.0 {
        let length = of.length.round().to_string();
        let what = [("artist_name", of.artist), ("track_name", of.title), ("album_name", of.album), ("duration", &length)];
        match ask::<Found>(&client, &format!("{at}/api/get"), &what).await? {
            Said::Found(f) => {
                if let Some(l) = f.fits(&of).then(|| f.lyrics()).flatten() {
                    return Ok(Said::Found(l));
                }
            }
            Said::Nothing => {}
            Said::Enough(rest) => return Ok(Said::Enough(rest)),
        }
    }
    // Under one name: the others of a song are written in many ways.
    let one = names(of.artist).next().unwrap_or(of.artist);
    Ok(match ask::<Vec<Found>>(&client, &format!("{at}/api/search"), &[("track_name", of.title), ("artist_name", one)]).await? {
        Said::Found(all) => best(all, &of).map_or(Said::Nothing, Said::Found),
        Said::Nothing => Said::Nothing,
        Said::Enough(rest) => Said::Enough(rest),
    })
}

async fn ask<T: DeserializeOwned>(client: &reqwest::Client, url: &str, what: &[(&str, &str)]) -> Result<Said<T>> {
    let url = url::Url::parse_with_params(url, what)?;
    let mut resp = client.get(url).send().await.map_err(httpx::plain)?;
    match resp.status() {
        StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST => return Ok(Said::Nothing),
        StatusCode::TOO_MANY_REQUESTS => {
            let wait = resp.headers().get(RETRY_AFTER).and_then(|v| v.to_str().ok()?.trim().parse().ok()).map(Duration::from_secs);
            return Ok(Said::Enough(wait.unwrap_or(REST).clamp(Duration::from_secs(5), MOST_REST)));
        }
        s if !s.is_success() => return Err(httpx::refused(s)),
        _ => {}
    }
    let mut data = vec![];
    while let Some(more) = resp.chunk().await.map_err(httpx::plain)? {
        data.extend_from_slice(&more);
        anyhow::ensure!(data.len() <= MOST, "that's too much for lyrics");
    }
    serde_json::from_slice(&data).map(Said::Found).context("reading its answer")
}

/// The one that's surely of that song, rather with times than without.
fn best(mut all: Vec<Found>, of: &Of) -> Option<Lyrics> {
    all.retain(|f| f.fits(of));
    all.sort_by(|a, b| {
        let by = |f: &Found| (f.synced_lyrics.trim().is_empty(), (f.duration - of.length).abs());
        by(a).0.cmp(&by(b).0).then(by(a).1.total_cmp(&by(b).1))
    });
    all.iter().find_map(Found::lyrics)
}

impl Found {
    /// Lyrics of another song are worse than none.
    fn fits(&self, of: &Of) -> bool {
        let long = of.length <= 0.0 || (self.duration - of.length).abs() <= CLOSE;
        let who: Vec<String> = names(of.artist).map(key).collect();
        long && key(bare(&self.track_name)) == key(bare(of.title)) && names(&self.artist_name).map(key).any(|n| who.contains(&n))
    }

    fn lyrics(&self) -> Option<Lyrics> {
        let fits = |s: &str| if s.len() > MOST_LYRICS { String::new() } else { s.trim().replace("\r\n", "\n") };
        let (plain, synced) = (fits(&self.plain_lyrics), fits(&self.synced_lyrics));
        let synced = if synced.lines().any(|l| timed(l).is_some()) { synced } else { String::new() };
        let plain = if plain.is_empty() { without_times(&synced) } else { plain };
        (!plain.is_empty()).then_some(Lyrics { plain, synced })
    }
}

/// "[01:02.34] and what's sung then".
fn timed(line: &str) -> Option<&str> {
    let (time, rest) = line.trim().strip_prefix('[')?.split_once(']')?;
    let (min, sec) = time.split_once(':')?;
    (min.parse::<u32>().is_ok() && sec.parse::<f64>().is_ok()).then_some(rest)
}

fn without_times(synced: &str) -> String {
    let plain = |l| {
        let mut l: &str = timed(l)?;
        // One that's sung again may have several.
        while let Some(rest) = timed(l) {
            l = rest;
        }
        Some(l.trim())
    };
    synced.lines().filter_map(plain).collect::<Vec<_>>().join("\n").trim().into()
}

/// The names of several who sing together.
fn names(artist: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(artist);
    std::iter::from_fn(move || {
        let s = rest?;
        let lower = s.to_ascii_lowercase();
        let between = [",", ";", " & ", " feat. ", " feat ", " ft. ", " featuring ", " x "];
        let cut = between.iter().filter_map(|b| lower.find(b).map(|i| (i, b.len()))).min();
        let (one, more) = cut.map_or((s, None), |(i, n)| (&s[..i], Some(&s[i + n..])));
        rest = more;
        Some(one.trim())
    })
    .filter(|n| !n.is_empty())
}

/// To tell whether two names are the same.
fn key(name: impl AsRef<str>) -> String {
    name.as_ref().to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// A title without the bracketed parts that hold one of these words.
fn less(title: &str, words: &[&str]) -> String {
    let (mut out, mut rest) = (String::new(), title);
    while let Some(from) = rest.find(['(', '[']) {
        let end = if rest[from..].starts_with('(') { ')' } else { ']' };
        let Some(to) = rest[from..].find(end).map(|n| from + n + 1) else { break };
        let inside = rest[from..to].to_lowercase();
        let has = inside.split(|c: char| !c.is_alphanumeric()).any(|w| words.contains(&w));
        out += &rest[..if has { from } else { to }];
        rest = &rest[to..];
    }
    out + rest
}

/// Without what only a video is called: "(Official Video)".
fn without_remarks(title: &str) -> String {
    let words = ["official", "video", "audio", "lyric", "lyrics", "visualizer", "visualiser", "hd", "hq", "4k", "mv"];
    less(title, &words).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Nor with who else is on it, or that it was done up again: it's the same
/// song. One that's live isn't.
fn bare(title: &str) -> String {
    let title = less(&without_remarks(title), &["feat", "ft", "featuring", "with", "remaster", "remastered"]);
    let lower = title.to_ascii_lowercase();
    let end = [" feat. ", " ft. ", " featuring "].iter().filter_map(|w| lower.find(w)).min();
    title[..end.unwrap_or(title.len())].into()
}

/// Saves them: in the song itself, where most music apps look, and those
/// with times beside it.
pub async fn save(ffmpeg: Option<&Path>, song: &Path, l: &Lyrics) -> Result<()> {
    let beside = songs::lyrics_of(song);
    if !l.synced.is_empty() && !beside.exists() {
        fs::write(&beside, format!("{}\n", l.synced)).with_context(|| format!("writing {}", beside.display()))?;
    }
    match &kinds::extension(&song.to_string_lossy())[..] {
        "opus" | "ogg" | "oga" => tags::in_ogg(song, &l.plain),
        "mp3" => tags::in_mp3(song, &l.plain),
        "m4a" | "flac" => match ffmpeg {
            Some(exe) => crate::song::write_lyrics(exe, song, &l.plain).await,
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

/// What a song has beside it: for the page to show.
pub fn beside(song: &Path) -> Option<String> {
    let file = songs::lyrics_of(song);
    let size = file.metadata().ok()?.len();
    (kinds::is_sound(&song.to_string_lossy()) && size < 1 << 20).then(|| fs::read_to_string(file).ok()).flatten()
}

/// The same as it's written in the song itself, of those that godl writes
/// without ffmpeg.
pub fn inside(song: &Path) -> Option<String> {
    matches!(&kinds::extension(&song.to_string_lossy())[..], "opus" | "ogg" | "oga").then(|| tags::of_ogg(song)).flatten()
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    };

    use super::*;
    use crate::testutil::{Reply, serve};

    const OF: Of = Of { title: "Rain (Official Video)", artist: "Anu, Bo", album: "Monsoon", length: 200.4 };

    fn found(title: &str, by: &str, length: f64, synced: &str) -> Found {
        Found {
            track_name: title.into(),
            artist_name: by.into(),
            duration: length,
            plain_lyrics: "drip".into(),
            synced_lyrics: synced.into(),
        }
    }

    #[test]
    fn only_of_the_same_song() {
        for (title, by, length, fits) in [
            ("Rain", "Anu", 202.0, true),
            ("RAIN (feat. Bo)", "anu & Bo", 200.0, true),
            ("Rain (2011 Remaster)", "Bo", 199.0, true),
            ("Rain", "Anu", 204.0, false),
            ("Rain (Live)", "Anu", 200.0, false),
            ("Rain", "Anuj", 200.0, false),
            ("Rainy", "Anu", 200.0, false),
        ] {
            assert_eq!(found(title, by, length, "").fits(&OF), fits, "{title} {by} {length}");
        }
        let all = vec![found("Rain", "Anu", 200.0, ""), found("Rain", "Anu", 202.0, "[00:01.00] drip\n[00:02.00][00:03.00] drop")];
        let l = best(all, &OF).unwrap();
        assert!(l.synced.starts_with("[00:01.00]"), "rather with times");
        assert_eq!(without_times(&l.synced), "drip\ndrop");
        assert!(best(vec![Found { plain_lyrics: String::new(), ..found("Rain", "Anu", 200.0, "") }], &OF).is_none(), "instrumental");
        assert_eq!(without_remarks("A [Official Audio] (Part 2)  (HD)"), "A (Part 2)");
        assert_eq!(names("A, B & C feat. D").collect::<Vec<_>>(), ["A", "B", "C", "D"]);
        assert_eq!(names("Lil Nas X").collect::<Vec<_>>(), ["Lil Nas X"]);
    }

    fn service(at: String) -> Service {
        let s = Service::default();
        s.at.set(at).unwrap();
        s
    }

    #[tokio::test]
    async fn asks_for_one_and_then_looks_around() {
        let srv = serve(|r| {
            assert!(r.header("user-agent").starts_with("godl/") && !r.header("user-agent").contains(' '));
            let link = url::Url::parse(&format!("http://x/?{}", r.query)).unwrap();
            let q: std::collections::HashMap<_, _> = link.query_pairs().into_owned().collect();
            match (r.path.as_str(), q["track_name"].as_str()) {
                ("/api/get", "Rain") => {
                    assert_eq!((&q["artist_name"][..], &q["album_name"][..], &q["duration"][..]), ("Anu, Bo", "Monsoon", "200"));
                    Reply::ok(r#"{"trackName":"Rain","artistName":"Anu","duration":200,"plainLyrics":"drip","syncedLyrics":null}"#)
                }
                ("/api/get", _) => Reply::status(404),
                _ => {
                    assert_eq!(&q["artist_name"], "Anu");
                    Reply::ok(
                        r#"[{"trackName":"Sun","artistName":"Cy","duration":200,"plainLyrics":"no"},
                        {"trackName":"Sun","artistName":"Anu","duration":201,"plainLyrics":"yes","syncedLyrics":"[00:01.00] yes"}]"#,
                    )
                }
            }
        })
        .await;
        let s = service(srv.url(""));
        assert_eq!(s.find(OF).await.unwrap(), Lyrics { plain: "drip".into(), ..Default::default() });
        let l = s.find(Of { title: "Sun", ..OF }).await.unwrap();
        assert_eq!((&l.plain[..], &l.synced[..]), ("yes", "[00:01.00] yes"));
        assert!(s.find(Of { artist: "", ..OF }).await.is_none());
    }

    #[tokio::test]
    async fn leaves_it_alone_when_asked_to() {
        for (status, asked) in [(429, 1), (500, 2)] {
            let n = Arc::new(AtomicUsize::new(0));
            let count = n.clone();
            let srv = serve(move |_| {
                count.fetch_add(1, Relaxed);
                Reply::status(status).with("Retry-After", "600")
            })
            .await;
            let s = service(srv.url(""));
            for _ in 0..4 {
                assert!(s.find(OF).await.is_none());
            }
            assert_eq!(n.load(Relaxed), asked, "{status}");
        }
    }
}
