//! Songs, played by an mpv that nobody sees, and the films that mpv shows:
//! both say how far they are, so that they go on from there another time.

use std::{
    process::Stdio,
    sync::Mutex,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use crossterm::event::KeyCode;
use futures_util::TryFutureExt;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines, ReadHalf, WriteHalf, split},
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
};

use super::{
    effects::{Effect, Web},
    model::Msg,
};
use crate::{
    daemon::{client, inside},
    format, mpv,
};

/// What mpv says while it plays a song.
#[derive(Clone, Debug, PartialEq)]
pub enum Now {
    At(f64),
    Long(f64),
    Paused(bool),
    Volume(f64),
    /// It's over, and what went wrong if it wasn't played to its end.
    Ended(String),
    /// There's no player any more.
    Closed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Load(String),
    Pause,
    /// By so many seconds.
    Skip(f64),
    Seek(f64),
    Volume(f64),
    Stop,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Song {
    pub job: String,
    pub file: String,
    pub title: String,
}

/// What's playing, and what comes after it.
#[derive(Default)]
pub struct Sound {
    /// In the order they're played.
    pub songs: Vec<Song>,
    /// As they are in the album.
    ordered: Vec<Song>,
    pub at: usize,
    pub time: f64,
    pub long: f64,
    pub paused: bool,
    pub volume: f64,
    pub shuffled: bool,
    pub over_again: bool,
    /// How many in a row couldn't be played.
    failed: usize,
}

/// Whether songs can be played without a window.
pub fn possible() -> bool {
    mpv::found().is_some()
}

impl Sound {
    pub fn now(&self) -> Option<&Song> {
        self.songs.get(self.at)
    }

    pub fn plays(&self, job: &str, file: &str) -> bool {
        self.now().is_some_and(|s| s.job == job && s.file == file)
    }

    /// Plays these, beginning with one of them.
    pub fn start(&mut self, songs: Vec<Song>, at: usize) -> Option<Effect> {
        let first = songs.get(at)?.clone();
        (self.ordered, self.failed) = (songs, 0);
        self.arrange(&first);
        self.load()
    }

    /// Puts them in the order they're to be played in, around the one that
    /// is.
    fn arrange(&mut self, now: &Song) {
        self.songs = self.ordered.clone();
        if self.shuffled {
            use rand::seq::SliceRandom;
            self.songs.shuffle(&mut rand::rng());
            let at = self.songs.iter().position(|s| s == now).unwrap_or(0);
            self.songs.swap(0, at);
        }
        self.at = self.songs.iter().position(|s| s == now).unwrap_or(0);
    }

    pub fn shuffle(&mut self) {
        self.shuffled = !self.shuffled;
        if let Some(now) = self.now().cloned() {
            self.arrange(&now);
        }
    }

    fn load(&mut self) -> Option<Effect> {
        (self.time, self.long, self.paused) = (0.0, 0.0, false);
        let s = self.now()?;
        Some(Web::get(file_of(&s.job, &s.file), |m, r| match r {
            Ok(v) => Some(Effect::Sound(Do::Load(v["path"].as_str()?.into()))),
            Err(e) => m.sound.heard(Now::Ended(format!("{e:#}"))).or_else(|| {
                m.fail(&e);
                None
            }),
        }))
    }

    /// The next song, or with `back` the one before; `None` at the end.
    fn step(&mut self, back: bool) -> Option<Effect> {
        if back {
            // Back to its own beginning first.
            if self.time > 5.0 || self.at == 0 {
                self.time = 0.0;
                return Some(Effect::Sound(Do::Seek(0.0)));
            }
            self.at -= 1;
        } else if self.at + 1 < self.songs.len() {
            self.at += 1;
        } else if self.over_again && !self.songs.is_empty() {
            self.at = 0;
        } else {
            return Some(self.stop());
        }
        self.load()
    }

    pub fn stop(&mut self) -> Effect {
        (self.songs, self.ordered) = Default::default();
        Effect::Sound(Do::Stop)
    }

    pub fn heard(&mut self, now: Now) -> Option<Effect> {
        match now {
            Now::At(t) => {
                self.time = t;
                self.failed = 0;
            }
            Now::Long(t) => self.long = t,
            Now::Paused(p) => self.paused = p,
            Now::Volume(v) => self.volume = v,
            Now::Ended(why) => {
                self.failed = if why.is_empty() { 0 } else { self.failed + 1 };
                // None of them, and it'd go round and round.
                if self.failed >= self.songs.len().max(1) {
                    let stop = self.stop();
                    return Effect::all(vec![
                        stop,
                        Effect::then(move |m| {
                            m.fail(&anyhow!("It couldn’t be played: {why}"));
                            None
                        }),
                    ]);
                }
                return self.step(false);
            }
            Now::Closed => (self.songs, self.ordered) = Default::default(),
        }
        None
    }

    /// The keys that work wherever one is, while something plays.
    pub fn key(&mut self, code: KeyCode) -> Option<Option<Effect>> {
        self.now()?;
        Some(match code {
            KeyCode::Char(',') => self.step(true),
            KeyCode::Char('.') => self.step(false),
            KeyCode::Char('\\') => Some(Effect::Sound(Do::Pause)),
            _ => return None,
        })
    }

    /// For the line above the keys.
    pub fn line(&self) -> Option<(String, f64, String)> {
        let s = self.now()?;
        let part = if self.long > 0.0 { self.time / self.long } else { 0.0 };
        let title = if self.paused { format!("{} · paused", s.title) } else { s.title.clone() };
        Some((title, part, format!("{} of {}", clock(self.time), clock(self.long))))
    }
}

pub fn clock(t: f64) -> String {
    let s = t.max(0.0) as i64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// What to ask for where one of a download's files is.
pub fn file_of(job: &str, file: &str) -> String {
    let q = url::form_urlencoded::Serializer::new(String::new()).append_pair("job", job).append_pair("file", file).finish();
    format!("/own/file?{q}")
}

/// Who hears of it, and the player while there's one.
static OUT: Mutex<Option<UnboundedSender<Now>>> = Mutex::new(None);
static PLAYER: Mutex<Option<UnboundedSender<Do>>> = Mutex::new(None);

pub fn listen() -> UnboundedReceiver<Now> {
    let (tx, rx) = unbounded_channel();
    *OUT.lock().unwrap() = Some(tx);
    rx
}

fn tell(now: Now) {
    if let Some(out) = &*OUT.lock().unwrap() {
        let _ = out.send(now);
    }
}

pub fn stop() {
    PLAYER.lock().unwrap().take();
}

/// Has the player do it, and starts one for the first song.
pub async fn run(what: Do) -> Msg {
    let silent = Msg::Say(String::new(), false);
    if what == Do::Stop {
        stop();
        return silent;
    }
    let sent = PLAYER.lock().unwrap().as_ref().is_some_and(|p| p.send(what.clone()).is_ok());
    if sent || !matches!(what, Do::Load(_)) {
        return silent;
    }
    match Player::open().await {
        Ok(p) => {
            let (tx, rx) = unbounded_channel();
            let _ = tx.send(what);
            *PLAYER.lock().unwrap() = Some(tx);
            tokio::spawn(p.serve(rx));
            silent
        }
        Err(e) => {
            tell(Now::Closed);
            Msg::Say(format!("{e:#}"), true)
        }
    }
}

trait Pipe: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Pipe for T {}

/// A folder that's gone again afterwards.
struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A way to talk to an mpv: its address, and what has to stay for as long.
#[cfg(windows)]
fn address() -> Result<(String, Option<Dir>)> {
    Ok((format!(r"\\.\pipe\godl-mpv-{:x}", rand::random::<u64>()), None))
}

/// The same. Nobody else may come into the folder.
#[cfg(unix)]
fn address() -> Result<(String, Option<Dir>)> {
    use std::os::unix::fs::DirBuilderExt;
    let dir = std::env::temp_dir().join(format!("godl-mpv-{:x}", rand::random::<u64>()));
    std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    Ok((crate::paths::to_string(&dir.join("mpv")), Some(Dir(dir))))
}

/// It takes mpv a moment to be there.
async fn connect(at: &str) -> Result<Box<dyn Pipe>> {
    let since = Instant::now();
    loop {
        #[cfg(unix)]
        let pipe = tokio::net::UnixStream::connect(at).await;
        #[cfg(windows)]
        let pipe = tokio::net::windows::named_pipe::ClientOptions::new().open(at);
        match pipe {
            Ok(p) => return Ok(Box::new(p)),
            Err(e) if since.elapsed() > Duration::from_secs(10) => return Err(e).context("mpv didn’t start"),
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// What's said to an mpv, and what it says.
struct Talk {
    hear: Lines<BufReader<ReadHalf<Box<dyn Pipe>>>>,
    say: WriteHalf<Box<dyn Pipe>>,
}

impl Talk {
    async fn to(at: &str, watch: &[&str]) -> Result<Self> {
        let (hear, say) = split(connect(at).await?);
        let mut talk = Self { hear: BufReader::new(hear).lines(), say };
        for (n, name) in watch.iter().enumerate() {
            talk.ask(json!(["observe_property", n + 1, name])).await?;
        }
        Ok(talk)
    }

    async fn ask(&mut self, command: Value) -> Result<()> {
        let line = json!({ "command": command }).to_string() + "\n";
        Ok(self.say.write_all(line.as_bytes()).await?)
    }

    /// `None` once it's gone.
    async fn next(&mut self) -> Option<Value> {
        loop {
            let line = self.hear.next_line().await.ok()??;
            if let Ok(v) = serde_json::from_str(&line) {
                return Some(v);
            }
        }
    }
}

struct Player {
    child: tokio::process::Child,
    talk: Talk,
    _dir: Option<Dir>,
}

impl Player {
    async fn open() -> Result<Self> {
        let exe = mpv::found().context("mpv plays songs in the terminal, and it isn’t installed")?;
        let (at, dir) = address()?;
        let mut cmd = tokio::process::Command::new(exe);
        cmd.args(["--idle=yes", "--no-video", "--no-terminal", "--audio-client-name=godl"]).arg(format!("--input-ipc-server={at}"));
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        let child = cmd.spawn().context("starting mpv")?;
        let talk = Talk::to(&at, &["time-pos", "duration", "pause", "volume"]).await?;
        Ok(Self { child, talk, _dir: dir })
    }

    /// Until nobody wants it any more, or it's gone.
    async fn serve(mut self, mut wanted: UnboundedReceiver<Do>) {
        let mut second = -1.0;
        loop {
            tokio::select! {
                what = wanted.recv() => {
                    let Some(what) = what else { break };
                    let command = match what {
                        Do::Load(path) => json!(["loadfile", path]),
                        Do::Pause => json!(["cycle", "pause"]),
                        Do::Skip(by) => json!(["seek", by]),
                        Do::Seek(to) => json!(["seek", to, "absolute"]),
                        Do::Volume(by) => json!(["add", "volume", by]),
                        Do::Stop => break,
                    };
                    let load = command[0] == "loadfile";
                    if self.talk.ask(command).await.is_err() || (load && self.talk.ask(json!(["set_property", "pause", false])).await.is_err()) {
                        break tell(Now::Closed);
                    }
                }
                said = self.talk.next() => {
                    let Some(v) = said else { break tell(Now::Closed) };
                    match heard(&v) {
                        // Once a second is enough for a line of text.
                        Some(Now::At(t)) if t.floor() == second => {}
                        Some(Now::At(t)) => {
                            second = t.floor();
                            tell(Now::At(t));
                        }
                        Some(now) => tell(now),
                        None => {}
                    }
                }
            }
        }
        let _ = self.child.kill().await;
    }
}

/// What one of its lines says of the song.
fn heard(v: &Value) -> Option<Now> {
    match (v["event"].as_str()?, v["name"].as_str(), v["reason"].as_str()) {
        ("property-change", Some("time-pos"), _) => v["data"].as_f64().map(Now::At),
        ("property-change", Some("duration"), _) => v["data"].as_f64().map(Now::Long),
        ("property-change", Some("pause"), _) => v["data"].as_bool().map(Now::Paused),
        ("property-change", Some("volume"), _) => v["data"].as_f64().map(Now::Volume),
        ("end-file", _, Some("eof")) => Some(Now::Ended(String::new())),
        ("end-file", _, Some("error")) => Some(Now::Ended(v["file_error"].as_str().unwrap_or("mpv can’t read it").into())),
        // Another was put in its place.
        _ => None,
    }
}

/// A film that mpv shows, in a window of its own, and goes on showing when
/// the terminal is closed.
pub async fn film(job: &str, file: &str, parts: &[crate::sponsor::Segment]) -> Result<String> {
    let ask = |method: &str, path: String, body| inside::Ask { method: method.into(), path, body, ..Default::default() };
    let found = client::ensure_running().and_then(|()| client::web(ask("GET", file_of(job, file), Value::Null))).await?;
    let (path, file) = (found["path"].as_str().unwrap_or_default().to_string(), found["file"].as_str().unwrap_or(file).to_string());
    let (at, dir) = address()?;
    if !mpv::play_from(&path, parts, found["at"].as_f64().unwrap_or(0.0), &at)? {
        return Ok(path);
    }
    let job = job.to_string();
    tokio::spawn(async move {
        let _dir = dir;
        let Ok(mut talk) = Talk::to(&at, &["time-pos", "duration"]).await else { return };
        let (mut time, mut long, mut told) = (0.0, 0.0, Instant::now());
        loop {
            let said = talk.next().await;
            match said.as_ref().and_then(heard) {
                Some(Now::At(t)) => time = t,
                Some(Now::Long(t)) => long = t,
                _ => {}
            }
            // Often enough for a terminal that's closed meanwhile.
            if long > 0.0 && time > 0.0 && (said.is_none() || told.elapsed() > Duration::from_secs(5)) {
                told = Instant::now();
                let body = json!({ "job": job, "file": file, "at": time, "length": long });
                let _ = client::web(ask("POST", "/own/file".into(), body)).await;
            }
            if said.is_none() {
                return;
            }
        }
    });
    Ok(path)
}

/// What a file is called, without the folders it's in and its ending.
pub fn title(file: &str) -> String {
    let name = crate::paths::base_name(file);
    let stem = name.rfind('.').filter(|i| *i > 0).map_or(&name[..], |i| &name[..i]);
    // The ID that makes the names of a list's songs different.
    let bare = stem.strip_suffix(']').and_then(|s| s.rsplit_once(" [")).filter(|(_, id)| !id.contains(' ')).map_or(stem, |(s, _)| s);
    format::truncate(bare, 200)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn songs(n: usize) -> Vec<Song> {
        (0..n).map(|i| Song { job: "j".into(), file: format!("{i}.opus"), title: format!("{i}") }).collect()
    }

    #[test]
    fn plays_one_after_another() {
        let mut s = Sound::default();
        assert!(s.key(KeyCode::Char('.')).is_none(), "nothing plays");
        assert!(s.start(songs(3), 1).is_some() && s.plays("j", "1.opus"));
        s.heard(Now::Long(100.0));
        s.heard(Now::At(25.0));
        assert_eq!(s.line().unwrap(), ("1".into(), 0.25, "0:25 of 1:40".into()));
        s.key(KeyCode::Char(','));
        assert_eq!((s.at, s.time), (1, 0.0), "back to its own beginning first");
        s.key(KeyCode::Char(','));
        assert_eq!(s.at, 0);
        s.heard(Now::Ended(String::new()));
        s.heard(Now::Ended(String::new()));
        assert!(s.plays("j", "2.opus"));
        s.over_again = true;
        s.heard(Now::Ended(String::new()));
        assert!(s.plays("j", "0.opus"));
        (s.over_again, s.at) = (false, 2);
        assert!(s.heard(Now::Ended(String::new())).is_some() && s.now().is_none());
    }

    #[test]
    fn gives_up_when_none_can_be_played() {
        let mut s = Sound::default();
        s.start(songs(2), 0);
        s.heard(Now::Ended("no".into()));
        assert_eq!(s.at, 1);
        s.heard(Now::Ended("no".into()));
        assert!(s.now().is_none());
    }

    #[test]
    fn shuffling_goes_on_from_the_one_that_plays() {
        let mut s = Sound::default();
        s.start(songs(20), 7);
        s.shuffle();
        assert!(s.at == 0 && s.plays("j", "7.opus") && s.songs.len() == 20);
        s.shuffle();
        assert!(s.at == 7 && s.songs == songs(20));
    }

    #[test]
    fn understands_mpv() {
        let of = |s: &str| heard(&serde_json::from_str(s).unwrap());
        assert_eq!(of(r#"{"event":"property-change","id":1,"name":"time-pos","data":1.5}"#), Some(Now::At(1.5)));
        assert_eq!(of(r#"{"event":"property-change","id":1,"name":"time-pos"}"#), None);
        assert_eq!(of(r#"{"event":"property-change","id":3,"name":"pause","data":true}"#), Some(Now::Paused(true)));
        assert_eq!(of(r#"{"event":"end-file","reason":"eof"}"#), Some(Now::Ended(String::new())));
        assert_eq!(of(r#"{"event":"end-file","reason":"stop"}"#), None);
        assert_eq!(of(r#"{"data":null,"request_id":0,"error":"success"}"#), None);
    }

    #[test]
    fn names() {
        assert_eq!(title("Road Trip/02 Two Lane Blue [dQw4w9WgXcQ].opus"), "02 Two Lane Blue");
        assert_eq!(title("Live [at the Roxy].mp3"), "Live [at the Roxy]");
        assert_eq!((clock(65.9), clock(3661.0)), ("1:05".into(), "1:01:01".into()));
    }
}
