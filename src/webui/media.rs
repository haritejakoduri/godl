//! What's inside a file, and the ffmpeg command lines that repackage it
//! for a browser. The picture is copied wherever it can be: a remux takes a
//! few percent of one core, an encode takes all of several.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Output,
};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use super::live::Channel;
use crate::{
    kinds::{extension, is_sound},
    proxy,
    sponsor::{self, Part},
    store::nullable,
};

#[derive(Clone, Debug)]
pub enum Input {
    File(PathBuf),
    Url(String),
}

/// Something the player can be pointed at.
#[derive(Clone, Debug)]
pub struct Source {
    pub name: String,
    pub input: Input,
    /// An `Authorization` header for the URL; empty for none. The browser
    /// never sees it.
    pub auth: String,
    /// Skip TLS verification, as the connection it came from does.
    pub insecure: bool,
    /// Set for a web link, resolved by yt-dlp.
    pub link: Option<Link>,
    /// Set for a job's file.
    pub place: Option<Place>,
    /// Set for a TV channel, which has no length and can't be wound.
    pub channel: Option<Channel>,
}

/// Which file of which job something is, and where it was left.
#[derive(Clone, Debug, Default)]
pub struct Place {
    pub job: String,
    /// Its name among the job's files, as the page asks for it.
    pub file: String,
    /// In seconds, 0 to start at the beginning.
    pub at: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Link {
    /// What the site handed the URLs out to.
    pub user_agent: String,
    /// One per language, where the site serves sound separately. Empty
    /// means the main URL has it.
    pub audio: Vec<AudioInput>,
    pub subs: Vec<String>,
    /// More than 0 where the site slows long requests down: read it
    /// through the relay in pieces this large.
    pub chunk: u64,
}

#[derive(Clone, Debug)]
pub struct AudioInput {
    pub url: String,
    pub language: String,
    pub codec: String,
}

impl Source {
    pub fn file(name: String, path: PathBuf) -> Self {
        Self { name, input: Input::File(path), auth: String::new(), insecure: false, link: None, place: None, channel: None }
    }

    pub fn url(name: String, url: String) -> Self {
        Self { name, input: Input::Url(url), auth: String::new(), insecure: false, link: None, place: None, channel: None }
    }

    /// Its path or URL.
    pub fn address(&self) -> String {
        match &self.input {
            Input::File(p) => p.display().to_string(),
            Input::Url(u) => u.clone(),
        }
    }

    fn audio(&self) -> &[AudioInput] {
        self.link.as_ref().map_or(&[], |l| &l.audio)
    }
}

/// What the page needs to know before it can play something.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Info {
    pub name: String,
    /// In seconds, 0 if unknown.
    pub duration: f64,
    /// `None` if there's only sound.
    pub video: Option<Video>,
    pub audio: Vec<Track>,
    pub subs: Vec<Track>,
    /// Whether the browser can be handed the file as it is.
    pub direct: bool,
    /// Its sponsor parts, from and to in seconds, which the page skips.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skip: Vec<Part>,
    /// It's a TV channel.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub live: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Video {
    pub codec: String,
    pub width: i64,
    pub height: i64,
    /// What the page asks the browser whether it can decode.
    pub mime: String,
    /// Its pictures aren't stored in the order they're shown in, and an AVI
    /// doesn't say when each is. Copied into an MP4, they'd come mixed up.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mixed: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Track {
    /// Among tracks of its own kind.
    pub index: usize,
    pub language: String,
    pub title: String,
    pub codec: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub channels: i64,
    /// Whether subtitles are text. Blu-ray and DVD ones are pictures, and
    /// can't become WebVTT.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub text: bool,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Probed {
    format: Format,
    #[serde(deserialize_with = "nullable")]
    streams: Vec<Stream>,
    #[serde(deserialize_with = "nullable")]
    chapters: Vec<Chapter>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Chapter {
    start_time: String,
    end_time: String,
    tags: HashMap<String, String>,
}

impl Chapter {
    /// If it's a sponsor part that yt-dlp marked.
    fn part(&self) -> Option<Part> {
        let marked = self.tags.get("title").is_some_and(|t| t.starts_with(sponsor::CHAPTER));
        marked.then(|| Some([self.start_time.parse().ok()?, self.end_time.parse().ok()?]))?
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Format {
    duration: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Stream {
    codec_type: String,
    codec_name: String,
    profile: String,
    level: i64,
    width: i64,
    height: i64,
    has_b_frames: i64,
    pix_fmt: String,
    channels: i64,
    tags: HashMap<String, String>,
    disposition: HashMap<String, i64>,
}

const TEXT_SUBS: &[&str] = &["subrip", "srt", "ass", "ssa", "webvtt", "mov_text", "text"];

const STILLS: &[&str] = &["mjpeg", "png", "bmp", "gif", "webp"];

impl Info {
    fn from_probe(name: &str, p: Probed) -> Self {
        let duration = p.format.duration.parse().unwrap_or(0.0);
        let skip = sponsor::tidy(p.chapters.iter().filter_map(Chapter::part).collect(), duration);
        let mut info = Info { name: name.into(), duration, skip, ..Default::default() };
        for s in p.streams {
            let tag = |k| s.tags.get(k).cloned().unwrap_or_default();
            let track = |to: &Vec<Track>| Track {
                index: to.len(),
                language: tag("language"),
                title: tag("title"),
                codec: s.codec_name.clone(),
                ..Default::default()
            };
            // Cover art counts as video too, and so do the pictures of an
            // audiobook's chapters, which aren't marked.
            let still = s.disposition.get("attached_pic") == Some(&1) || (is_sound(name) && STILLS.contains(&s.codec_name.as_str()));
            match s.codec_type.as_str() {
                "video" if info.video.is_none() && !still => {
                    let mime = video_mime(&s.codec_name, &s.profile, s.level, &s.pix_fmt);
                    let mixed = s.codec_name == "h264" && s.has_b_frames > 0 && name.to_lowercase().ends_with(".avi");
                    info.video = Some(Video { codec: s.codec_name, width: s.width, height: s.height, mime, mixed });
                }
                "audio" => info.audio.push(Track { channels: s.channels, ..track(&info.audio) }),
                "subtitle" => info.subs.push(Track { text: TEXT_SUBS.contains(&s.codec_name.as_str()), ..track(&info.subs) }),
                _ => {}
            }
        }
        info.direct = direct_playable(name, &info.audio);
        info
    }

    /// Of a channel there's no file to hand over, and its subtitles are
    /// pictures or have yet to come.
    pub fn of_channel(self) -> Self {
        Info { live: true, direct: false, duration: 0.0, subs: vec![], ..self }
    }

    /// What its name says, where ffprobe can't read it. Whether the browser
    /// can play it only shows when it tries.
    pub fn unseen(name: &str) -> Self {
        Info { name: name.into(), video: (!is_sound(name)).then(Video::default), direct: true, ..Default::default() }
    }
}

/// Whether a browser reads this container by itself and there's no choice
/// of sound to make: it plays the first track and offers no other.
/// Whether it can decode the picture is for the page to ask it.
fn direct_playable(name: &str, audio: &[Track]) -> bool {
    let reads =
        ["mp4", "m4v", "webm", "weba", "mp3", "m4a", "m4b", "m4r", "ogg", "oga", "opus", "flac", "wav"].contains(&extension(name).as_str());
    let plays = |t: &Track| ["aac", "mp3", "opus", "vorbis", "flac", "pcm_s16le", "pcm_s24le"].contains(&t.codec.as_str());
    reads && audio.len() < 2 && audio.iter().all(plays)
}

/// The type of an MP4 holding a codec, or "" for one no browser plays. It
/// only has to be right enough for a browser's can-you-play answer.
fn video_mime(codec: &str, profile: &str, level: i64, pix_fmt: &str) -> String {
    let ten_bit = pix_fmt.contains("10");
    let codecs = match codec {
        "h264" => {
            let idc = match profile {
                "Constrained Baseline" | "Baseline" => 0x42,
                "Main" => 0x4d,
                "Extended" => 0x58,
                "High 10" => 0x6e,
                "High 4:2:2" => 0x7a,
                "High 4:4:4 Predictive" => 0xf4,
                _ => 0x64,
            };
            format!("avc1.{idc:02x}00{:02x}", if level > 0 { level } else { 40 })
        }
        "hevc" => {
            let kind = if ten_bit || profile.contains("10") { "2.4" } else { "1.6" };
            format!("hvc1.{kind}.L{}.B0", if level > 0 { level } else { 120 })
        }
        "vp9" if ten_bit => "vp09.02.10.10".into(),
        "vp9" => "vp09.00.10.08".into(),
        "av1" if ten_bit => "av01.0.08M.10".into(),
        "av1" => "av01.0.08M.08".into(),
        _ => return String::new(),
    };
    mp4(&codecs)
}

pub fn mp4(codecs: &str) -> String {
    format!("video/mp4; codecs=\"{codecs}\"")
}

pub fn is_aac(codec: &str) -> bool {
    codec == "aac" || codec.starts_with("mp4a")
}

/// A command line, built up.
#[derive(Default)]
struct Args(Vec<String>);

impl Args {
    fn add<const N: usize>(&mut self, args: [&str; N]) -> &mut Self {
        self.0.extend(args.map(String::from));
        self
    }

    /// The flags for opening an input of `src`'s, but not its name.
    fn options(&mut self, src: &Source) -> &mut Self {
        if let Input::File(_) = src.input {
            return self;
        }
        if let Some(l) = src.link.as_ref().filter(|l| !l.user_agent.is_empty()) {
            self.add(["-user_agent", &l.user_agent]);
        }
        if !src.auth.is_empty() {
            self.add(["-headers", &format!("Authorization: {}\r\n", src.auth)]);
        }
        if let Some(c) = &src.channel {
            // One read through godl says no more than its own playlists
            // do, and mustn't lead anywhere else.
            let own = "http,tcp,crypto";
            let any = "rtmp,rtmps,rtsp,rtsps,rtp,udp,tcp,tls,crypto";
            self.add(["-protocol_whitelist", if c.relay.is_some() { own } else { any }]);
            let listen = if c.slow { "12000000" } else { "1500000" };
            return self.add(["-analyzeduration", listen, "-fflags", "+genpts+discardcorrupt"]);
        }
        // A connection dropped halfway shouldn't end the film.
        self.add(["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "5"])
    }

    /// Opens an input of `src`'s at `seek` seconds. Before -i that's a
    /// jump to a keyframe; after, it would decode all the way there.
    fn open(&mut self, src: &Source, input: &str, seek: f64) -> &mut Self {
        self.open_at(src, input, seek, To::Time)
    }

    fn open_at(&mut self, src: &Source, input: &str, mut seek: f64, to: To) -> &mut Self {
        self.options(src);
        if seek > 0.0 && to != To::Time {
            // With frames out of order it goes back a little further than
            // it's told, and so past the very keyframe that's meant.
            seek += 0.2;
        }
        if seek > 0.0 && to == To::KeyframeWithSound {
            self.add(["-noaccurate_seek"]);
        }
        if seek > 0.0 {
            self.add(["-ss", &format!("{seek:.3}")]);
        }
        self.add(["-i", input])
    }

    /// The picture as it is.
    fn copy_picture(&mut self, v: &Video) -> &mut Self {
        self.add(["-c:v", "copy"]);
        if v.codec == "hevc" {
            // ffmpeg's default tag, hev1, plays nowhere.
            self.add(["-tag:v", "hvc1"]);
        }
        self
    }

    /// The picture as what everything plays, after `filter`.
    fn convert(&mut self, filter: &str) -> &mut Self {
        let size = "scale=w=min(1920\\,iw):h=min(1080\\,ih):force_original_aspect_ratio=decrease:force_divisible_by=2";
        self.add(["-vf", &format!("{size}{filter},format=yuv420p"), "-c:v", "libx264", "-preset", "veryfast", "-crf", "21"]).add([
            "-maxrate",
            "10M",
            "-bufsize",
            "20M",
            "-profile:v",
            "high",
            "-level:v",
            "4.1",
        ])
    }
}

/// What a jump is to.
#[derive(Clone, Copy, PartialEq)]
enum To {
    /// That very time, for what's converted.
    Time,
    /// The keyframe there, for a picture that's copied. The sound begins
    /// right after.
    Keyframe,
    /// The same, with the sound from there or a little before.
    KeyframeWithSound,
}

fn main_input(src: &Source) -> String {
    match &src.input {
        Input::File(p) => p.to_string_lossy().into(),
        Input::Url(u) => u.clone(),
    }
}

fn ffmpeg(src: &Source, seek: f64, to: To) -> Args {
    let mut a = Args::default();
    a.add(["-hide_banner", "-loglevel", "error", "-nostdin"]).open_at(src, &main_input(src), seek, to);
    a
}

/// Asks ffprobe what's in it.
pub async fn probe(ffprobe: &Path, src: &Source) -> Result<Info> {
    let probed = run(ffprobe, probe_args(src)).await.and_then(|out| Ok(serde_json::from_slice(&out)?));
    let probed = probed.map_err(|e| {
        // It says where the file is, which the name says better.
        let e = e.to_string();
        anyhow!("{}: {}", src.name, e.strip_prefix(&format!("{}: ", src.address())).unwrap_or(&e))
    });
    Ok(Info::from_probe(&src.name, probed?))
}

fn probe_args(src: &Source) -> Vec<String> {
    let mut a = Args::default();
    a.add(["-v", "error", "-print_format", "json", "-show_format", "-show_streams", "-show_chapters"]).options(src).add([&main_input(src)]);
    a.0
}

/// Whether how long it is has to be found by going through it. These have
/// no header that says so: ffprobe makes a guess from how dense the sound is
/// at the start, or none.
pub fn unmeasured(src: &Source, info: &Info) -> bool {
    const BARE: &[&str] = &["aac", "ac3", "eac3", "ec3", "dts", "dtshd", "thd", "mlp", "amr", "awb", "mp2", "mpa"];
    let file = matches!(src.input, Input::File(_)) && info.video.is_none() && !info.audio.is_empty();
    file && (info.duration <= 0.0 || BARE.contains(&extension(&src.name).as_str()))
}

/// Goes through a file's sound without decoding it. How far it got is told
/// to [`measured`].
pub fn measure_args(src: &Source) -> Vec<String> {
    let mut a = ffmpeg(src, 0.0, To::Time);
    a.add(["-map", "0:a:0", "-c", "copy", "-progress", "pipe:1", "-f", "null", "-"]);
    a.0
}

/// In seconds.
pub fn measured(progress: &[u8]) -> Option<f64> {
    let text = String::from_utf8_lossy(progress);
    let last = text.lines().rev().find_map(|l| l.strip_prefix("out_time_us="))?;
    last.trim().parse::<f64>().ok().map(|us| us / 1e6).filter(|s| *s > 0.0)
}

/// Asks ffprobe for the last keyframe before `t`. A copied stream can
/// only begin on one, so that's where one "from `t`" really starts.
pub fn keyframe_args(src: &Source, t: f64) -> Vec<String> {
    let mut a = Args::default();
    a.add(["-v", "error", "-select_streams", "v:0", "-read_intervals", &format!("{t:.3}%+#1")])
        .add(["-show_entries", "packet=pts_time", "-of", "csv=p=0"])
        .options(src)
        .add([&main_input(src)]);
    a.0
}

/// The stream the page plays: MP4 in fragments, which needs no seeking
/// back to finish, from `seek` seconds in and with one audio track. Sound
/// that isn't AAC is converted, which is cheap; the AC-3 and DTS that
/// films come with play in no browser. The picture is converted only for
/// a browser that can't show it, which begins at `seek` exactly.
pub fn stream_args(src: &Source, info: &Info, audio: usize, seek: f64, convert: bool) -> Vec<String> {
    let copied = info.video.is_some() && !convert;
    let (mut a, sound) = inputs(src, info, audio, seek, if copied { To::Keyframe } else { To::Time });
    if let Some(v) = &info.video {
        a.add(["-map", "0:v:0"]);
        if convert {
            // Each fragment is sent only once it's whole.
            a.convert("").add(["-g", "48"]);
        } else {
            a.copy_picture(v);
        }
    }
    if let Some((map, codec)) = sound {
        a.add(["-map", &map, "-c:a"]);
        if is_aac(codec) && !convert {
            a.add(["copy"]);
            if in_transport(src) {
                a.add(["-bsf:a", "aac_adtstoasc"]);
            }
        } else {
            a.add(["aac", "-b:a", "160k", "-ac", "2"]);
        }
    }
    a.add(["-sn", "-dn", "-map_metadata", "-1", "-map_chapters", "-1"]);
    fragments(&mut a, src, info.video.is_some());
    a.add(["pipe:1"]);
    a.0
}

/// A film for HLS from `at` on, where a piece of it begins: the same MP4, cut
/// into pieces by [`super::player`]. Converted, there's a keyframe `every` so
/// many seconds. Copied, there has to be one at `at`.
pub fn film_args(src: &Source, info: &Info, audio: usize, at: f64, every: Option<f64>) -> Vec<String> {
    let to = if every.is_none() { To::KeyframeWithSound } else { To::Time };
    let (mut a, sound) = inputs(src, info, audio, at, to);
    match (&info.video, every) {
        (Some(v), None) => {
            a.add(["-map", "0:v:0"]).copy_picture(v);
        }
        (Some(_), Some(every)) => {
            a.add(["-map", "0:v:0"]).convert("");
            a.add(["-g", "1000", "-sc_threshold", "0", "-force_key_frames", &format!("expr:gte(t,n_forced*{every})")]);
        }
        // Without a picture there are no keyframes to go by.
        (None, _) => {
            a.add(["-frag_duration", "1000000"]);
        }
    }
    if let Some((map, codec)) = sound {
        a.add(["-map", &map, "-c:a"]);
        if is_aac(codec) && every.is_none() && !in_transport(src) {
            a.add(["copy"]);
        } else {
            a.add(["aac", "-b:a", "160k", "-ac", "2"]);
        }
    }
    a.add(["-sn", "-dn", "-map_metadata", "-1", "-map_chapters", "-1"]);
    a.add(["-movflags", "frag_keyframe+empty_moov+default_base_moof+negative_cts_offsets", "-f", "mp4", "pipe:1"]);
    a.0
}

/// Asks ffprobe for the keyframes nearest before each of these.
pub fn keyframes_args(src: &Source, times: impl Iterator<Item = f64>) -> Vec<String> {
    let each: Vec<String> = times.map(|t| format!("{t:.0}%+#1")).collect();
    let mut a = Args::default();
    a.add(["-v", "error", "-select_streams", "v:0", "-read_intervals", &each.join(",")])
        .add(["-show_entries", "packet=pts_time,flags", "-of", "csv=p=0"])
        .options(src)
        .add([&main_input(src)]);
    a.0
}

/// Whether it's a transport stream, or AAC with nothing around it. Those
/// tell what their sound is in every packet, and not up front, which is
/// where an MP4 has it.
fn in_transport(src: &Source) -> bool {
    src.channel.is_some() || ["ts", "m2ts", "mts", "m2t", "tp", "trp", "aac"].contains(&extension(&src.name).as_str())
}

/// An MP4 that can be played while it's made.
fn fragments(a: &mut Args, src: &Source, picture: bool) {
    if src.channel.is_some() {
        // Sent on every second, however far apart its keyframes are.
        a.add(["-frag_duration", "1000000", "-max_muxing_queue_size", "4096"]);
    } else if !picture {
        // Without keyframes to cut at, it would all come at the very end.
        a.add(["-frag_duration", "1000000"]);
    }
    let start = if in_transport(src) { "delay_moov" } else { "empty_moov" };
    a.add(["-movflags", &format!("frag_keyframe+{start}+default_base_moof"), "-f", "mp4"]);
}

/// Opens a source, and says where in it the sound asked for is, and what
/// that's in.
fn inputs<'a>(src: &'a Source, info: &'a Info, audio: usize, seek: f64, to: To) -> (Args, Option<(String, &'a String)>) {
    // There's only now in a channel.
    let seek = if src.channel.is_some() { 0.0 } else { seek };
    let mut a = ffmpeg(src, seek, to);
    // Out of range falls back to the first.
    let sound = if let Some(t) = src.audio().get(audio).or(src.audio().first()) {
        a.open(src, &t.url, seek);
        Some(("1:a:0".into(), &t.codec))
    } else {
        info.audio.get(audio).or(info.audio.first()).map(|t| (format!("0:a:{}", t.index), &t.codec))
    };
    (a, sound)
}

/// What a TV is sent when it doesn't take the file as it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pack {
    Mp4,
    /// For TVs that aren't Chromecasts, which know it from broadcasts.
    Ts,
    Mp3,
    Aac,
}

impl Pack {
    /// The sound it can hold that a TV plays.
    fn holds(self, codec: &str) -> bool {
        match self {
            Pack::Ts => is_aac(codec) || ["mp2", "mp3", "ac3", "eac3"].contains(&codec),
            Pack::Mp4 | Pack::Aac => is_aac(codec),
            Pack::Mp3 => codec == "mp3",
        }
    }

    /// Whether its sound can go in without being converted.
    pub fn takes_sound(self, src: &Source, info: &Info, audio: usize) -> bool {
        inputs(src, info, audio, 0.0, To::Time).1.is_none_or(|(_, codec)| self.holds(codec))
    }
}

/// The stream a TV plays, from `seek` seconds in. The picture is copied,
/// unless the TV has turned that down: then it's converted to what they all
/// play. Only then can subtitles be drawn on it, from the WebVTT file `burn`
/// where ffmpeg is run.
pub fn tv_args(src: &Source, info: &Info, audio: usize, seek: f64, pack: Pack, convert: bool, burn: Option<&str>) -> Vec<String> {
    let copied = info.video.is_some() && !convert;
    let (mut a, sound) = inputs(src, info, audio, seek, if copied { To::Keyframe } else { To::Time });
    if let Some(v) = &info.video {
        a.add(["-map", "0:v:0"]);
        if convert {
            // Its times are those of the whole film.
            let burn = burn.map(|file| format!(",setpts=PTS+{seek:.3}/TB,subtitles={file},setpts=PTS-{seek:.3}/TB"));
            a.convert(&burn.unwrap_or_default()).add(["-g", "120"]);
        } else {
            a.add(["-c:v", "copy"]);
            if v.codec == "hevc" && pack == Pack::Mp4 {
                a.add(["-tag:v", "hvc1"]);
            }
        }
    }
    if let Some((map, codec)) = sound {
        a.add(["-map", &map, "-c:a"]);
        match pack {
            // Beside a converted picture it would begin earlier than that:
            // what's copied can't be cut anywhere.
            _ if pack.holds(codec) && !(convert && info.video.is_some()) => {
                a.add(["copy"]);
                if pack == Pack::Mp4 && in_transport(src) {
                    a.add(["-bsf:a", "aac_adtstoasc"]);
                }
                &mut a
            }
            Pack::Mp3 => a.add(["libmp3lame", "-b:a", "256k"]),
            _ => a.add(["aac", "-b:a", "192k", "-ac", "2"]),
        };
    }
    a.add(["-sn", "-dn", "-map_metadata", "-1", "-map_chapters", "-1"]);
    match pack {
        Pack::Mp4 => fragments(&mut a, src, info.video.is_some()),
        Pack::Ts => {
            a.add(["-f", "mpegts"]);
        }
        Pack::Mp3 => {
            a.add(["-f", "mp3"]);
        }
        Pack::Aac => {
            a.add(["-f", "adts"]);
        }
    };
    a.add(["pipe:1"]);
    a.0
}

/// A web link for another player: Matroska with every language in it, so
/// the choice moves there.
pub fn remux_args(src: &Source) -> Vec<String> {
    let mut a = ffmpeg(src, 0.0, To::Time);
    for t in src.audio() {
        a.open(src, &t.url, 0.0);
    }
    a.add(["-map", "0:v:0?"]);
    if src.audio().is_empty() {
        a.add(["-map", "0:a?"]);
    }
    for (i, t) in src.audio().iter().enumerate() {
        a.add(["-map", &format!("{}:a:0", i + 1)]);
        if !t.language.is_empty() {
            a.add([&format!("-metadata:s:a:{i}"), &format!("language={}", t.language)]);
        }
    }
    a.add(["-c", "copy", "-f", "matroska", "pipe:1"]);
    a.0
}

/// A channel as one stream that begins anywhere, for another player or to
/// keep. `at` is how many seconds after others of the same it begins.
pub fn channel_args(src: &Source, at: f64) -> Vec<String> {
    let mut a = ffmpeg(src, 0.0, To::Time);
    a.add(["-map", "0:v:0?", "-map", "0:a?", "-c", "copy", "-max_muxing_queue_size", "4096"]);
    if at > 0.0 {
        a.add(["-output_ts_offset", &format!("{at:.3}")]);
    }
    a.add(["-f", "mpegts", "pipe:1"]);
    a.0
}

/// Makes what was kept of a channel into a file that every player can wind.
pub fn keep_args(from: &Path, to: &Path, hevc: bool) -> Vec<String> {
    let mut a = Args::default();
    a.add(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-fflags", "+genpts+discardcorrupt"]);
    a.add(["-i", &from.to_string_lossy(), "-map", "0:v:0?", "-map", "0:a?", "-c", "copy"]);
    if hevc {
        a.add(["-tag:v", "hvc1"]);
    }
    a.add(["-movflags", "+faststart", "-f", "mp4", &to.to_string_lossy()]);
    a.0
}

/// A text subtitle track as WebVTT, timed from the start of the file; the
/// page shifts it after a seek.
pub fn subs_args(src: &Source, track: usize) -> Vec<String> {
    let mut a = ffmpeg(src, 0.0, To::Time);
    a.add(["-map", &format!("0:s:{track}"), "-f", "webvtt", "pipe:1"]);
    a.0
}

pub fn last_line(s: &[u8]) -> String {
    String::from_utf8_lossy(s).trim().lines().last().unwrap_or_default().trim().into()
}

/// Runs a tool to its end. A failure is told in its own last words
/// rather than as "exit status 1".
pub async fn run(exe: &Path, args: Vec<String>) -> Result<Vec<u8>> {
    if exe.file_stem().is_some_and(|n| n.to_string_lossy().contains("ff")) {
        proxy::mind_ffmpeg(&args)?;
    }
    let Output { status, stdout, stderr } = command(exe, args).output().await.with_context(|| format!("starting {}", exe.display()))?;
    if !status.success() {
        match last_line(&stderr) {
            l if l.is_empty() => bail!("{status}"),
            l => bail!("{l}"),
        }
    }
    Ok(stdout)
}

/// A tool that dies with whoever is waiting for it.
pub fn command(exe: &Path, args: Vec<String>) -> tokio::process::Command {
    let mut c = tokio::process::Command::new(exe);
    c.args(args).kill_on_drop(true).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    c.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    proxy::lend(c.as_std_mut());
    c
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn track(codec: &str) -> Track {
        Track { codec: codec.into(), ..Default::default() }
    }

    #[test]
    fn copies_the_picture_and_picks_the_sound() {
        let video = Some(Video { codec: "h264".into(), ..Default::default() });
        let mut info = Info { video, audio: vec![track("aac"), Track { index: 1, ..track("ac3") }], ..Default::default() };
        let src = Source::file("film.mkv".into(), "/films/film.mkv".into());
        let args = |info: &Info, audio, seek| stream_args(&src, info, audio, seek, false).join(" ");
        let a = args(&info, 1, 0.0);
        assert!(a.contains("-i /films/film.mkv -map 0:v:0 -c:v copy -map 0:a:1 -c:a aac"), "{a}");
        assert!(!a.contains("-ss") && !a.contains("-reconnect") && a.contains("frag_keyframe+empty_moov"), "{a}");
        let a = args(&info, 0, 61.5);
        assert!(a.contains("-ss 61.700 -i /films/film.mkv") && a.contains("-map 0:a:0 -c:a copy"), "{a}");
        assert!(args(&info, 9, 0.0).contains("-map 0:a:0"));
        info.video.as_mut().unwrap().codec = "hevc".into();
        assert!(args(&info, 0, 0.0).contains("-tag:v hvc1"));
        let a = stream_args(&src, &info, 0, 61.5, true).join(" ");
        assert!(a.contains("-ss 61.500") && a.contains("-c:v libx264") && a.contains("-c:a aac"), "{a}");
        assert!(!a.contains("hvc1"), "{a}");
    }

    #[test]
    fn sound_alone() {
        let info = |codec| Info { audio: vec![track(codec)], ..Default::default() };
        let args = |name: &str, codec, at| {
            stream_args(&Source::file(name.into(), format!("/m/{name}").into()), &info(codec), 0, at, false).join(" ")
        };
        let a = args("a.ape", "ape", 61.5);
        assert!(a.contains("-ss 61.500 -i /m/a.ape -map 0:a:0 -c:a aac -b:a 160k -ac 2") && a.contains("+empty_moov+"), "{a}");
        assert!(a.contains("-frag_duration"), "it plays while it's made: {a}");
        let a = args("a.aac", "aac", 0.0);
        assert!(a.contains("-c:a copy -bsf:a aac_adtstoasc") && a.contains("+delay_moov+"), "{a}");
        let a = film_args(&Source::file("a.dts".into(), "/m/a.dts".into()), &info("dts"), 0, 12.0, None).join(" ");
        assert!(a.contains("-map 0:a:0 -c:a aac") && a.contains("-frag_duration") && !a.contains("0:v"), "{a}");
    }

    #[test]
    fn a_channel_on_the_tv() {
        let info =
            Info { video: Some(Video { codec: "h264".into(), ..Default::default() }), audio: vec![track("aac")], ..Default::default() };
        let film = Source::file("film.mkv".into(), "/films/film.mkv".into());
        let src = Source { channel: Some(Channel { id: 1, relay: None, slow: false }), ..film };
        let a = tv_args(&src, &info, 0, 30.0, Pack::Mp4, false, None).join(" ");
        assert!(a.contains("-c:a copy -bsf:a aac_adtstoasc") && a.contains("+delay_moov+"), "{a}");
        assert!(!a.contains("-ss"), "there's only now: {a}");
        assert!(!tv_args(&src, &info, 0, 0.0, Pack::Ts, false, None).join(" ").contains("-bsf"));
    }

    #[test]
    fn what_a_tv_is_sent() {
        let video = Some(Video { codec: "hevc".into(), ..Default::default() });
        let info = Info { video, audio: vec![track("dts"), Track { index: 1, ..track("ac3") }], ..Default::default() };
        let src = Source::file("film.mkv".into(), "/f.mkv".into());
        let args = |audio, pack, convert, burn| tv_args(&src, &info, audio, 5.0, pack, convert, burn).join(" ");
        let a = args(1, Pack::Ts, false, None);
        assert!(a.contains("-c:v copy -map 0:a:1 -c:a copy") && a.ends_with("-f mpegts pipe:1"), "{a}");
        let a = args(0, Pack::Mp4, false, None);
        assert!(a.contains("-c:v copy -tag:v hvc1 -map 0:a:0 -c:a aac") && a.contains("empty_moov"), "{a}");
        let a = args(1, Pack::Ts, true, Some("s.vtt"));
        assert!(a.contains("setpts=PTS+5.000/TB,subtitles=s.vtt,setpts=PTS-5.000/TB") && a.contains("libx264"), "{a}");
        assert!(a.contains("-c:a aac"), "{a}");
        assert!(Pack::Ts.takes_sound(&src, &info, 1) && !Pack::Mp4.takes_sound(&src, &info, 1));
    }

    #[test]
    fn a_link_with_separate_sound() {
        let audio = |url: &str, language: &str, codec: &str| AudioInput { url: url.into(), language: language.into(), codec: codec.into() };
        let tracks = vec![audio("https://cdn/en", "en", "mp4a.40.2"), audio("https://cdn/hi", "hi", "opus")];
        let link = Link { user_agent: "UA".into(), audio: tracks, ..Default::default() };
        let src = Source { link: Some(link), ..Source::url("talk".into(), "https://cdn/video".into()) };
        let info = Info { video: Some(Video::default()), ..Default::default() };
        let a = stream_args(&src, &info, 1, 0.0, false).join(" ");
        assert!(a.contains("-i https://cdn/hi") && !a.contains("https://cdn/en"), "{a}");
        assert!(a.contains("-map 1:a:0 -c:a aac") && a.contains("-user_agent UA"), "{a}");
        let a = remux_args(&src).join(" ");
        assert!(a.contains("-map 1:a:0 -metadata:s:a:0 language=en -map 2:a:0 -metadata:s:a:1 language=hi -c copy"), "{a}");
    }

    #[test]
    fn credentials_go_in_a_header() {
        let src = Source { auth: "Basic abc".into(), ..Source::url("x.mkv".into(), "https://dav/x.mkv".into()) };
        let a = probe_args(&src).join(" ");
        assert!(a.contains("-headers Authorization: Basic abc\r\n") && a.ends_with(" https://dav/x.mkv"), "{a:?}");
    }

    #[test]
    fn reads_ffprobe() {
        let p = r#"{"format":{"duration":"125.5"},"streams":[
            {"codec_type":"video","codec_name":"mjpeg","disposition":{"attached_pic":1}},
            {"codec_type":"video","codec_name":"h264","profile":"High","level":40,"width":1920,"height":1080,"pix_fmt":"yuv420p"},
            {"codec_type":"audio","codec_name":"eac3","channels":6,"tags":{"language":"hin"}},
            {"codec_type":"subtitle","codec_name":"hdmv_pgs_subtitle"},{"codec_type":"subtitle","codec_name":"ass"},
            {"codec_type":"data"}]}"#;
        let info = Info::from_probe("film.mkv", serde_json::from_str(p).unwrap());
        assert_eq!(
            serde_json::to_value(&info).unwrap(),
            json!({
                "name": "film.mkv", "duration": 125.5, "direct": false,
                "video": {"codec": "h264", "width": 1920, "height": 1080, "mime": "video/mp4; codecs=\"avc1.640028\""},
                "audio": [{"index": 0, "language": "hin", "title": "", "codec": "eac3", "channels": 6}],
                "subs": [
                    {"index": 0, "language": "", "title": "", "codec": "hdmv_pgs_subtitle"},
                    {"index": 1, "language": "", "title": "", "codec": "ass", "text": true},
                ],
            })
        );
    }

    #[test]
    fn an_avi_can_have_its_pictures_mixed_up() {
        let mixed = |name: &str, codec: &str, b: i64| {
            let p = json!({"streams": [{"codec_type": "video", "codec_name": codec, "has_b_frames": b}]});
            Info::from_probe(name, serde_json::from_value(p).unwrap()).video.unwrap().mixed
        };
        assert!(mixed("Film.AVI", "h264", 2));
        assert!(!mixed("film.avi", "h264", 0) && !mixed("film.flv", "h264", 2) && !mixed("film.avi", "mpeg4", 1));
    }

    #[test]
    fn covers_arent_films() {
        let info = |name: &str, codec: &str, attached: i64| {
            let p = json!({"streams": [
                {"codec_type": "audio", "codec_name": "ape"},
                {"codec_type": "video", "codec_name": codec, "disposition": {"attached_pic": attached}},
            ]});
            Info::from_probe(name, serde_json::from_value(p).unwrap())
        };
        assert!(info("a.ape", "mjpeg", 1).video.is_none() && info("a.mkv", "png", 1).video.is_none());
        assert!(info("a.m4b", "mjpeg", 0).video.is_none(), "a chapter's picture");
        assert!(info("a.avi", "mjpeg", 0).video.is_some() && info("a.mka", "h264", 0).video.is_some());
    }

    #[test]
    fn how_long_sound_is() {
        let info = |duration| Info { duration, audio: vec![track("dts")], ..Default::default() };
        let file = |name: &str| Source::file(name.into(), format!("/m/{name}").into());
        assert!(unmeasured(&file("a.DTS"), &info(9.0)) && unmeasured(&file("a.ape"), &info(0.0)));
        assert!(!unmeasured(&file("a.ape"), &info(9.0)) && !unmeasured(&file("a.dts"), &Info::default()));
        assert!(!unmeasured(&Source::url("a.dts".into(), "https://x/a.dts".into()), &info(9.0)), "it would all be fetched");
        let film = Info { video: Some(Video::default()), ..info(0.0) };
        assert!(!unmeasured(&file("a.dts"), &film));
        assert!(measure_args(&file("a.dts")).join(" ").contains("-i /m/a.dts -map 0:a:0 -c copy"));
        assert_eq!(measured(b"out_time_us=500000\nprogress=continue\nout_time_us=2500000\nprogress=end\n"), Some(2.5));
        assert_eq!((measured(b""), measured(b"out_time_us=N/A\n")), (None, None));
    }

    #[test]
    fn what_a_browser_plays_as_it_is() {
        for (name, audio, want) in [
            ("a.mp4", vec!["aac"], true),
            ("a.MP4", vec![], true),
            ("a.webm", vec!["opus"], true),
            ("a.mp4", vec!["aac", "aac"], false),
            ("a.mp4", vec!["ac3"], false),
            ("a.mkv", vec!["aac"], false),
            ("a.m4b", vec!["aac"], true),
            ("a.m4a", vec!["alac"], false),
            ("a.weba", vec!["opus"], true),
            ("a.wav", vec!["dts"], false),
            ("a.ape", vec!["ape"], false),
        ] {
            assert_eq!(direct_playable(name, &audio.iter().map(|c| track(c)).collect::<Vec<_>>()), want, "{name} {audio:?}");
        }
    }

    #[test]
    fn video_types() {
        for (codec, profile, level, pix, want) in [
            ("h264", "Main", 31, "yuv420p", "avc1.4d001f"),
            ("hevc", "Main 10", 120, "yuv420p10le", "hvc1.2.4.L120.B0"),
            ("hevc", "Main", -99, "yuv420p", "hvc1.1.6.L120.B0"),
            ("vp9", "", 0, "yuv420p", "vp09.00.10.08"),
        ] {
            assert_eq!(video_mime(codec, profile, level, pix), mp4(want));
        }
        assert_eq!(video_mime("mpeg4", "", 0, "yuv420p"), "");
    }
}
