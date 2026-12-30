//! Playing a web link: which of the streams yt-dlp finds to use.

use std::{
    cmp::{Ordering, Reverse},
    collections::{BTreeMap, HashMap},
    path::Path,
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::media::{self, AudioInput, Info, Link, Source, Track, Video, mp4};
use crate::store::nullable;

/// The parts of "yt-dlp -J" that matter here. It writes null for
/// anything it doesn't know.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Page {
    #[serde(deserialize_with = "nullable")]
    pub title: String,
    #[serde(deserialize_with = "nullable")]
    pub duration: f64,
    /// The link is to the file itself.
    direct: bool,
    #[serde(deserialize_with = "nullable")]
    pub is_live: bool,
    #[serde(deserialize_with = "nullable")]
    pub formats: Vec<Format>,
    #[serde(deserialize_with = "nullable")]
    subtitles: BTreeMap<String, Vec<Sub>>,
    #[serde(deserialize_with = "nullable")]
    pub thumbnail: String,
    #[serde(deserialize_with = "nullable")]
    pub thumbnails: Vec<Thumbnail>,
    /// The videos of a list, and how many there are if that's more.
    #[serde(deserialize_with = "nullable")]
    pub entries: Vec<Page>,
    #[serde(deserialize_with = "nullable")]
    pub playlist_count: usize,
    /// Whose it is.
    #[serde(deserialize_with = "nullable")]
    pub channel: String,
    #[serde(deserialize_with = "nullable")]
    pub channel_url: String,
    #[serde(deserialize_with = "nullable")]
    pub uploader: String,
    #[serde(deserialize_with = "nullable")]
    pub uploader_url: String,
    /// Of a song, where the site knows.
    #[serde(deserialize_with = "nullable")]
    pub track: String,
    #[serde(deserialize_with = "nullable")]
    pub artist: String,
    #[serde(deserialize_with = "nullable")]
    pub album: String,
    #[serde(deserialize_with = "nullable")]
    pub release_year: i64,
    #[serde(deserialize_with = "nullable")]
    pub upload_date: String,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct Format {
    #[serde(deserialize_with = "nullable")]
    url: String,
    #[serde(deserialize_with = "nullable")]
    ext: String,
    /// "none" if it has no picture, empty if that isn't known.
    #[serde(deserialize_with = "nullable")]
    pub vcodec: String,
    #[serde(deserialize_with = "nullable")]
    pub acodec: String,
    #[serde(deserialize_with = "nullable")]
    height: f64,
    #[serde(deserialize_with = "nullable")]
    width: f64,
    /// In thousands of bits a second.
    #[serde(deserialize_with = "nullable")]
    pub tbr: f64,
    #[serde(deserialize_with = "nullable")]
    pub filesize: f64,
    #[serde(deserialize_with = "nullable")]
    pub filesize_approx: f64,
    #[serde(deserialize_with = "nullable")]
    abr: f64,
    #[serde(deserialize_with = "nullable")]
    protocol: String,
    #[serde(deserialize_with = "nullable")]
    language: String,
    /// 10 on the language the video was made in, lower on dubs.
    #[serde(deserialize_with = "nullable")]
    language_preference: i64,
    #[serde(deserialize_with = "nullable")]
    format_note: String,
    #[serde(deserialize_with = "nullable")]
    http_headers: HashMap<String, String>,
    #[serde(deserialize_with = "nullable")]
    downloader_options: DownloaderOptions,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Thumbnail {
    #[serde(deserialize_with = "nullable")]
    pub url: String,
    #[serde(deserialize_with = "nullable")]
    pub width: f64,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct DownloaderOptions {
    /// Set where the site slows down one long request (YouTube).
    #[serde(deserialize_with = "nullable")]
    http_chunk_size: u64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Sub {
    #[serde(deserialize_with = "nullable")]
    ext: String,
    #[serde(deserialize_with = "nullable")]
    url: String,
    #[serde(deserialize_with = "nullable")]
    name: String,
}

/// Asks yt-dlp what `link` can be played from. `quality` is 720 for 720p,
/// and 0 for no limit.
pub async fn resolve(ytdlp: &Path, ffprobe: &Path, link: &str, quality: u32, extra: Vec<String>) -> Result<(Source, Info)> {
    let mut args: Vec<String> = ["-J", "--no-playlist", "--no-warnings"].map(String::from).into();
    args.extend(extra);
    args.push(link.into());
    let out = media::run(ytdlp, args).await?;
    let page: Page = serde_json::from_slice(&out).context("reading yt-dlp's answer")?;
    let Some(src) = unexplored(&page, quality) else { return pick(page, quality) };
    let info = media::probe(ffprobe, &src).await?;
    Ok((src, info))
}

fn has(codec: &str) -> bool {
    !codec.is_empty() && codec != "none"
}

impl Format {
    /// ffmpeg seeks badly in anything else, such as HLS.
    fn plain_http(&self) -> bool {
        self.protocol == "https" || self.protocol == "http"
    }

    /// What "720p" counts: the shorter side, as an upright video goes by its
    /// width. 0 if that isn't known.
    pub fn lines(&self) -> f64 {
        if self.width > 0.0 { self.width.min(self.height) } else { self.height }
    }

    fn track(&self, index: usize) -> Track {
        Track { index, language: self.language.clone(), title: self.format_note.clone(), codec: self.acodec.clone(), ..Default::default() }
    }
}

/// How many lines to look for: up to `quality`, and if there's nothing like
/// that, up to the next more there are, and so on.
fn sizes<'a>(pictures: impl Iterator<Item = &'a Format>, quality: u32) -> Vec<f64> {
    let wanted = if quality == 0 { f64::INFINITY } else { quality.into() };
    let mut sizes: Vec<f64> = pictures.map(Format::lines).filter(|l| *l > wanted).collect();
    sizes.push(wanted);
    sizes.sort_by(f64::total_cmp);
    sizes
}

/// What to play where yt-dlp knows no codecs at all, which it doesn't for
/// a plain file nor on many smaller sites. That takes a look into it.
fn unexplored(y: &Page, quality: u32) -> Option<Source> {
    if y.formats.iter().any(|f| has(&f.vcodec) || has(&f.acodec)) {
        return None;
    }
    let some = || y.formats.iter().filter(|f| !f.url.is_empty() && (f.vcodec != "none" || f.acodec != "none"));
    let rank = |f: &Format| (f.plain_http(), f.lines(), f.tbr);
    let best = |most| some().filter(|f| f.lines() <= most).reduce(|a, b| if rank(b) > rank(a) { b } else { a });
    let f = sizes(some(), quality).into_iter().find_map(best)?;
    let name = if y.title.is_empty() { "video" } else { &y.title };
    if y.direct && f.plain_http() {
        // By its extension a browser may be found to play it as it is.
        return Some(Source::url(format!("{name}.{}", f.ext), f.url.clone()));
    }
    let link = Link { user_agent: f.http_headers.get("User-Agent").cloned().unwrap_or_default(), ..Default::default() };
    Some(Source { link: Some(link), ..Source::url(name.into(), f.url.clone()) })
}

fn pick(y: Page, quality: u32) -> Result<(Source, Info)> {
    let name = if y.title.is_empty() { "video".into() } else { y.title };
    let mut info = Info { name: name.clone(), duration: y.duration, ..Default::default() };
    let mut link = Link::default();
    let mut sound = pick_audio(&y.formats);

    let main = if let Some((video, split)) = pick_video(&y.formats, quality, !sound.is_empty()) {
        info.video = Some(Video {
            codec: codec_name(&video.vcodec).into(),
            width: video.width as i64,
            height: video.height as i64,
            mime: video_mime(&video.vcodec),
            mixed: false,
        });
        if split {
            let input = |a: &&Format| AudioInput { url: a.url.clone(), language: a.language.clone(), codec: a.acodec.clone() };
            link.audio = sound.iter().map(input).collect();
        } else {
            sound = if has(&video.acodec) { vec![video] } else { vec![] };
        }
        for (language, subs) in y.subtitles {
            if let Some(s) = subs.into_iter().find(|s| s.ext == "vtt" && !s.url.is_empty()) {
                info.subs.push(Track { index: info.subs.len(), language, title: s.name, codec: "webvtt".into(), text: true, channels: 0 });
                link.subs.push(s.url);
            }
        }
        video
    } else {
        // Sound only: a podcast, a song.
        sound.truncate(1);
        match sound.first() {
            Some(a) => a,
            None => bail!("yt-dlp found nothing playable at that link"),
        }
    };
    info.audio = sound.iter().enumerate().map(|(i, a)| a.track(i)).collect();
    link.user_agent = main.http_headers.get("User-Agent").cloned().unwrap_or_default();
    link.chunk = main.downloader_options.http_chunk_size;
    Ok((Source { link: Some(link), ..Source::url(name, main.url.clone()) }, info))
}

/// The largest picture allowed; at the same size H.264, which every
/// browser decodes, and then the higher bitrate. Also whether its sound
/// has to come from elsewhere.
fn pick_video(formats: &[Format], quality: u32, separate_audio: bool) -> Option<(&Format, bool)> {
    let pictures = || formats.iter().filter(|f| !f.url.is_empty() && has(&f.vcodec));
    let rank = |f: &Format| (f.plain_http(), f.lines(), f.vcodec.starts_with("avc"), f.tbr);
    let silent = |f: &Format| !has(&f.acodec);
    let split = |v| (v, true);
    sizes(pictures(), quality).into_iter().find_map(|most| {
        let best = |want: &dyn Fn(&Format) -> bool| {
            // On a tie, the first.
            let better = |a, b| if rank(b).partial_cmp(&rank(a)) == Some(Ordering::Greater) { b } else { a };
            pictures().filter(|f| f.lines() <= most && want(f)).reduce(better)
        };
        None.or_else(|| best(&|f| separate_audio && silent(f) && f.plain_http()).map(split))
            .or_else(|| best(&|f| !silent(f)).map(|v| (v, false)))
            .or_else(|| best(&|f| separate_audio && silent(f)).map(split))
    })
}

/// One stream per language, the video's own first. AAC if there is one,
/// as it needs no converting, and then the higher bitrate.
fn pick_audio(formats: &[Format]) -> Vec<&Format> {
    let mut best: BTreeMap<&str, &Format> = BTreeMap::new();
    let rank = |f: &Format| (media::is_aac(&f.acodec), f.abr);
    for f in formats.iter().filter(|f| !f.url.is_empty() && !has(&f.vcodec) && has(&f.acodec) && f.plain_http()) {
        let cur = best.entry(&f.language).or_insert(f);
        if rank(f) > rank(cur) {
            *cur = f;
        }
    }
    let mut out: Vec<_> = best.into_values().collect();
    out.sort_by_key(|f| Reverse(f.language_preference));
    out
}

/// ffmpeg's name for a tag such as "avc1.640028".
fn codec_name(tag: &str) -> &str {
    let known = [("avc", "h264"), ("hev", "hevc"), ("hvc", "hevc"), ("vp09", "vp9"), ("vp9", "vp9"), ("av01", "av1")];
    known.iter().find(|(prefix, _)| tag.starts_with(prefix)).map_or(tag, |(_, name)| name)
}

fn video_mime(tag: &str) -> String {
    match codec_name(tag) {
        "h264" | "av1" => mp4(tag),
        "hevc" => mp4(&tag.replacen("hev1", "hvc1", 1)),
        "vp9" if tag.starts_with("vp09") => mp4(tag),
        "vp9" => mp4("vp09.00.10.08"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webui::media::Input;

    fn page(json: &str) -> Page {
        serde_json::from_str(json).unwrap()
    }

    fn url(s: &Source) -> &str {
        match &s.input {
            Input::Url(u) => u,
            Input::File(_) => panic!("a link has no file"),
        }
    }

    #[test]
    fn a_picture_and_sound_per_language() {
        let (src, info) = pick(
            page(
                r#"{"title": "Talk", "duration": 600, "formats": [
                {"url": "v1080avc", "vcodec": "avc1.640028", "acodec": "none", "height": 1080, "protocol": "https"},
                {"url": "v720avc", "vcodec": "avc1.4d401f", "acodec": "none", "height": 720, "protocol": "https", "tbr": null,
                 "http_headers": {"User-Agent": "UA"}, "downloader_options": {"http_chunk_size": 1000}},
                {"url": "v720vp9", "vcodec": "vp9", "acodec": "none", "height": 720, "protocol": "https", "tbr": 9999},
                {"url": "v720hls", "vcodec": "avc1.4d401f", "acodec": "none", "height": 720, "protocol": "m3u8_native", "tbr": 9999},
                {"url": "hi-aac", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 128, "language": "hi", "protocol": "https"},
                {"url": "en-opus", "vcodec": "none", "acodec": "opus", "abr": 160, "language": "en", "language_preference": 10, "protocol": "https"},
                {"url": "en-aac", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 128, "language": "en", "language_preference": 10, "protocol": "https"},
                {"url": "both360", "vcodec": "avc1.42001e", "acodec": "mp4a.40.2", "height": 360, "protocol": "https"},
                {"url": "storyboard", "vcodec": "none", "acodec": "none", "height": null, "protocol": "mhtml"}],
                "subtitles": {"en": [{"ext": "json3", "url": "x"}, {"ext": "vtt", "url": "en.vtt"}]}}"#,
            ),
            720,
        )
        .unwrap();
        assert_eq!(url(&src), "v720avc");
        let link = src.link.unwrap();
        assert_eq!(link.audio.iter().map(|a| a.url.as_str()).collect::<Vec<_>>(), ["en-aac", "hi-aac"]);
        assert_eq!((link.user_agent.as_str(), link.chunk), ("UA", 1000));
        assert_eq!(info.audio[1].language, "hi");
        assert_eq!(link.subs, ["en.vtt"]);
        assert!(info.subs[0].text && !info.direct);
        let v = info.video.unwrap();
        assert_eq!((info.duration, v.codec.as_str(), v.mime.as_str()), (600.0, "h264", "video/mp4; codecs=\"avc1.4d401f\""));
    }

    #[test]
    fn only_combined_streams() {
        let combined = r#"{"formats": [
            {"url": "low", "vcodec": "avc1", "acodec": "mp4a.40.2", "height": 240, "protocol": "https"},
            {"url": "high", "vcodec": "avc1", "acodec": "mp4a.40.2", "height": 480, "protocol": "https"}]}"#;
        let (src, info) = pick(page(combined), 0).unwrap();
        assert_eq!((url(&src), src.name.as_str(), info.audio.len()), ("high", "video", 1));
        assert!(src.link.unwrap().audio.is_empty());
    }

    #[test]
    fn upright_videos_go_by_their_width() {
        let one = |w: u32, h: u32| {
            format!(r#"{{"url": "{w}", "vcodec": "avc1", "acodec": "mp4a", "width": {w}, "height": {h}, "protocol": "https"}}"#)
        };
        let all = format!(r#"{{"formats": [{}, {}, {}]}}"#, one(576, 1024), one(720, 1280), one(1080, 1920));
        let got = |quality| url(&pick(page(&all), quality).unwrap().0).to_string();
        assert_eq!([got(0), got(1080), got(720), got(700)], ["1080", "1080", "720", "576"]);
        assert_eq!(got(480), "576", "nothing is that small");
        assert_eq!(url(&unexplored(&page(&all.replace(r#""avc1""#, "null").replace(r#""mp4a""#, "null")), 480).unwrap()), "576");
    }

    #[test]
    fn sound_only_or_nothing() {
        let song = r#"{"formats": [{"url": "a", "vcodec": "none", "acodec": "opus", "protocol": "https"}], "subtitles": null}"#;
        let (src, info) = pick(page(song), 720).unwrap();
        assert!(url(&src) == "a" && info.video.is_none() && info.audio.len() == 1 && src.link.unwrap().audio.is_empty());
        assert!(unexplored(&page(song), 0).is_none());
        assert!(unexplored(&page("{}"), 0).is_none() && pick(page("{}"), 0).is_err());
    }

    #[test]
    fn what_yt_dlp_doesnt_look_into() {
        let file = r#"{"title": "clip", "direct": true, "formats": [{"url": "u", "ext": "mp4", "vcodec": null, "protocol": "https"}]}"#;
        let src = unexplored(&page(file), 720).unwrap();
        assert_eq!((url(&src), src.name.as_str(), src.link.is_none()), ("u", "clip.mp4", true));
        let site = r#"{"title": "Talk", "formats": [
            {"url": "low", "ext": "mp4", "height": 360, "protocol": "https", "http_headers": {"User-Agent": "UA"}},
            {"url": "high", "ext": "mp4", "height": 1080, "protocol": "https"},
            {"url": "story", "height": 90, "vcodec": "none", "acodec": "none", "protocol": "mhtml"}]}"#;
        let src = unexplored(&page(site), 720).unwrap();
        assert_eq!((url(&src), src.name.as_str(), src.link.as_ref().unwrap().user_agent.as_str()), ("low", "Talk", "UA"));
    }
}
