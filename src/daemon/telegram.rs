//! Sending downloads to the user's own Telegram: whose bot it is and where
//! it posts, which downloads are to go there, and sending them one by one.

use std::{
    collections::HashSet,
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{delete, get, post},
};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::{Daemon, files, follow::now};
use crate::{
    ffmpeg,
    format::bytes,
    ghrelease, kinds, paths,
    store::{Job, JobStatus, JobType, SendState, Sending},
    telegram::{self, Account, Kept, Kind, LARGEST, Line, Piece, Shows, TOGETHER, code, kind},
    webui::{self, Input, OrStatus, Reply, json},
};

/// Its row among the settings, which no client is ever given.
const ROW: &str = "telegram";
/// How long a code may be posted, in seconds.
const LASTS: i64 = 10 * 60;
/// Nobody wants more messages of one download. Songs go together, as many
/// as there are.
const MOST: usize = 300;
/// Waiting after something went wrong: this long at first, then longer.
const AGAIN: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 20 });
const LONGEST: Duration = Duration::from_secs(10 * 60);
const TOOL: Duration = Duration::from_secs(60);

/// One thing that's done there.
#[derive(Clone, Copy)]
enum Step<'a> {
    /// An album's name, and its cover.
    Head(&'a str, Option<&'a [u8]>),
    /// A file that isn't posted yet.
    Keep(&'a Path, &'a Piece),
    Send(&'a Path, &'a Piece),
    Together(&'a [Kept]),
}

/// A code that's waited for.
struct Link {
    code: String,
    until: i64,
    stop: CancellationToken,
}

/// What's being sent right now.
struct Live {
    job: String,
    at: Progress,
    /// How much of it went before the file that's on its way.
    before: u64,
    /// When its speed was last looked at, and how much there was then.
    mark: (Instant, u64),
    stop: CancellationToken,
}

#[derive(Default)]
pub(super) struct Telegram {
    /// Who's signed in, once that has been read.
    account: Mutex<Option<Option<Account>>>,
    link: Mutex<Option<Link>>,
    live: Mutex<Option<Live>>,
    wake: Notify,
    /// Why nothing can be sent at the moment, or nobody was found.
    trouble: Mutex<String>,
    #[cfg(test)]
    pub fake: std::sync::OnceLock<telegram::fake::Fake>,
}

/// How far a download that's being sent is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub speed: f64,
    /// Which of its files it's at, and of how many.
    pub file: usize,
    pub files: usize,
}

/// What's known of it all, without what's secret.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    /// "off", "code" while one is waited for, or "on".
    pub state: String,
    pub bot: String,
    pub code: String,
    /// Until when that may be posted, in Unix time.
    pub until: i64,
    /// Where files go, and whether that's the chat with the bot.
    pub chat: String,
    pub own: bool,
    /// How many downloads wait for their turn.
    pub waiting: usize,
    pub error: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Connect {
    token: String,
    #[serde(deserialize_with = "text")]
    api_id: String,
    api_hash: String,
}

/// A number may come as one.
fn text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_str().map_or_else(|| if v.is_null() { String::new() } else { v.to_string() }, String::from))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Which {
    ids: Vec<String>,
}

fn waits(j: &Job) -> bool {
    j.options.telegram.as_ref().is_some_and(|s| s.state == SendState::Waiting)
}

/// Whether what a job left here can be sent at all.
fn sendable(j: &Job) -> bool {
    j.status.finished() && !j.options.torbox_only
}

/// A file of a job's: what it's called there, where it is and its size.
type Found = (String, PathBuf, i64);

/// What's sent of a job, in order: what can be played, or else everything.
fn to_send(j: &Job) -> Vec<Found> {
    let mut all: Vec<Found> = vec![];
    for root in files::roots(j) {
        let mut inside = vec![];
        files::walk(&root, &mut inside);
        all.extend(inside.into_iter().map(|(p, size)| (files::name_in(j, &root, &p), p, size)));
    }
    all.retain(|(_, p, size)| *size > 0 && p.is_file());
    if all.iter().any(|f| kinds::is_media(&f.0)) {
        all.retain(|f| kinds::is_media(&f.0));
    }
    all.sort_by(|a, b| crate::library::natural(&a.0, &b.0));
    all
}

/// Whether a file that was sent leaves nothing behind that's worth keeping.
/// What yt-dlp put beside a video or song isn't.
fn all_sent(j: &Job, sent: &[String]) -> bool {
    let mut inside = vec![];
    files::roots(j).iter().for_each(|r| {
        let mut f = vec![];
        files::walk(r, &mut f);
        inside.extend(f.into_iter().map(|(p, _)| files::name_in(j, r, &p)));
    });
    !inside.is_empty() && inside.iter().all(|n| sent.contains(n) || (j.kind == JobType::Social && !kinds::is_media(n)))
}

/// What's written under it: what it's called, and whose it is.
fn caption(j: &Job, name: &str) -> String {
    let file = paths::base_name(name);
    let mut title = file.rsplit_once('.').map_or(&file[..], |(stem, _)| stem);
    // yt-dlp puts a video's ID at the end.
    if j.kind == JobType::Social
        && let Some((t, id)) = title.rsplit_once(" [")
        && id.ends_with(']')
    {
        title = t;
    }
    if j.options.from.is_empty() { title.into() } else { format!("{title}\n{}", j.options.from) }
}

/// Whether what an MP4 holds is told at its start, or else nothing of it
/// shows before all of it is there.
fn starts_fast(path: &Path) -> bool {
    let look = || -> std::io::Result<bool> {
        let mut f = fs::File::open(path)?;
        for _ in 0..64 {
            let mut head = [0; 16];
            f.read_exact(&mut head[..8])?;
            let (mut size, mut read) = (u64::from(u32::from_be_bytes(head[..4].try_into().unwrap())), 8);
            match &head[4..8] {
                b"moov" => return Ok(true),
                b"mdat" => return Ok(false),
                _ => {}
            }
            if size == 1 {
                f.read_exact(&mut head[8..])?;
                (size, read) = (u64::from_be_bytes(head[8..].try_into().unwrap()), 16);
            }
            if size < read {
                break;
            }
            f.seek(SeekFrom::Current((size - read) as i64))?;
        }
        Ok(false)
    };
    look().unwrap_or(false)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Probe {
    streams: Vec<Stream>,
    format: Format,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Stream {
    codec_type: String,
    width: i32,
    height: i32,
    disposition: std::collections::HashMap<String, i32>,
    tags: std::collections::HashMap<String, String>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Format {
    duration: String,
    tags: std::collections::HashMap<String, String>,
}

impl Probe {
    fn tag(&self, name: &str) -> Option<String> {
        let all = self.format.tags.iter().chain(self.streams.iter().filter(|s| s.codec_type == "audio").flat_map(|s| &s.tags));
        all.into_iter().find(|(k, v)| k.eq_ignore_ascii_case(name) && !v.is_empty()).map(|(_, v)| v.chars().take(200).collect())
    }
}

/// ffmpeg and ffprobe if they're here: nothing is fetched for this.
fn tools() -> Option<(PathBuf, PathBuf)> {
    if cfg!(target_os = "android") {
        return Some((paths::app_program("ffmpeg").ok()?, paths::app_program("ffprobe").ok()?));
    }
    let ffmpeg = ffmpeg::here()?;
    let probe = ffmpeg.with_file_name(ghrelease::exe_name("ffprobe"));
    probe.is_file().then_some((ffmpeg, probe))
}

fn args(words: &str, files: &[&Path]) -> Vec<String> {
    let mut files = files.iter().map(|f| format!("file:{}", paths::to_string(f)));
    words.split(' ').map(|a| if a == "@" { files.next().unwrap_or_default() } else { a.into() }).collect()
}

async fn run(exe: &Path, a: Vec<String>, long: Duration) -> Option<Vec<u8>> {
    tokio::time::timeout(long, webui::run_tool(exe, a)).await.ok()?.ok()
}

async fn probe(ffprobe: &Path, path: &Path) -> Probe {
    let look =
        "-v error -show_entries format=duration:format_tags:stream=codec_type,width,height:stream_tags:stream_disposition -of json @";
    run(ffprobe, args(look, &[path]), TOOL).await.and_then(|o| serde_json::from_slice(&o).ok()).unwrap_or_default()
}

/// What most of them say, if that's more than half.
fn most(all: &[Option<String>]) -> Option<&str> {
    let times = |s: &str| all.iter().filter(|a| a.as_deref() == Some(s)).count();
    all.iter().flatten().map(|s| &s[..]).find(|s| times(s) * 2 > all.len())
}

/// What's said before an album's songs, and its cover as a JPEG.
async fn head(j: &Job, songs: &[Found], dir: &Path) -> (String, Option<Vec<u8>>) {
    let name = match &j.options.folder {
        Some(f) if !f.name.is_empty() => f.name.clone(),
        Some(_) => paths::base_name(&j.output),
        None => j.name(),
    };
    let (mut by, mut years, mut cover) = (vec![], vec![], None);
    if let Some((ffmpeg, ffprobe)) = tools() {
        // That many tell enough of a long list.
        for (_, path, _) in songs.iter().take(50) {
            let p = probe(&ffprobe, path).await;
            by.push(p.tag("album_artist").or_else(|| p.tag("artist")));
            let year = p.tag("date").or_else(|| p.tag("year")).and_then(|d| d.get(..4).map(String::from));
            years.push(year.filter(|y| y.bytes().all(|b| b.is_ascii_digit())));
        }
        let jpeg = dir.join("cover.jpg");
        let fit = "scale='min(1280,iw)':'min(1280,ih)':force_original_aspect_ratio=decrease";
        let draw = args(&format!("-v error -y -i @ -an -frames:v 1 -vf {fit} -q:v 2 @"), &[&songs[0].1, &jpeg]);
        if run(&ffmpeg, draw, TOOL).await.is_some() {
            cover = fs::read(&jpeg).ok().filter(|b| !b.is_empty() && b.len() < 5 << 20);
        }
    }
    let by = most(&by).or(Some(&j.options.from[..]).filter(|f| !f.is_empty()));
    let about = [by.map(String::from), most(&years).map(String::from), Some(format!("{} songs", songs.len()))];
    (format!("{name}\n{}", about.into_iter().flatten().collect::<Vec<_>>().join(" · ")), cover)
}

/// What a file is shown as. A video that phones couldn't play while it
/// loads is copied into one they can, in `dir`.
async fn prepare(j: &Job, name: &str, path: &Path, dir: &Path) -> (PathBuf, Piece) {
    let plain = Piece { name: paths::base_name(name), caption: caption(j, name), ..Default::default() };
    let Some((ffmpeg, ffprobe)) = tools().filter(|_| kinds::is_media(name)) else {
        let shows = match kinds::type_of(name) {
            Some("film") => Shows::Video { seconds: 0.0, width: 0, height: 0, streams: false },
            Some("note") => Shows::Sound { seconds: 0.0, title: None, by: None },
            _ => Shows::File,
        };
        return (path.into(), Piece { shows, ..plain });
    };
    let said = probe(&ffprobe, path).await;
    let seconds = said.format.duration.parse().unwrap_or(0.0);
    let film = said.streams.iter().find(|s| s.codec_type == "video" && s.disposition.get("attached_pic") != Some(&1) && s.width > 0);
    let jpeg = dir.join("small.jpg");
    let small = "scale='min(320,iw)':'min(320,ih)':force_original_aspect_ratio=decrease";
    let Some((width, height)) = film.map(|s| (s.width, s.height)).filter(|_| !kinds::is_sound(name)) else {
        // Its cover, if there's one in it.
        let draw = args(&format!("-v error -y -i @ -an -frames:v 1 -vf {small} -q:v 5 @"), &[path, &jpeg]);
        let drawn = run(&ffmpeg, draw, TOOL).await;
        let shows = Shows::Sound { seconds, title: said.tag("title"), by: said.tag("artist") };
        return (path.into(), Piece { shows, picture: drawn.and_then(|_| small_enough(&jpeg)), ..plain });
    };
    let at = (seconds / 10.0).min(10.0);
    let draw = args(&format!("-v error -y -ss {at:.2} -i @ -an -frames:v 1 -vf {small} -q:v 5 @"), &[path, &jpeg]);
    let drawn = run(&ffmpeg, draw, TOOL).await;
    let picture = drawn.and_then(|_| small_enough(&jpeg));
    let mp4 = matches!(&kinds::extension(name)[..], "mp4" | "m4v");
    let (mut file, mut called, mut streams) = (path.to_path_buf(), plain.name.clone(), mp4 && starts_fast(path));
    let size = fs::metadata(path).map_or(u64::MAX, |m| m.len());
    let room = crate::folders::space(dir).is_some_and(|s| s.free > size + (1 << 30));
    if !streams && room {
        let out = dir.join("video.mp4");
        let copy = args("-v error -y -i @ -map 0:V:0 -map 0:a? -c copy -movflags +faststart -strict -2 @", &[path, &out]);
        let whole = || fs::metadata(&out).is_ok_and(|m| m.len() > size / 2 && m.len() <= LARGEST);
        if run(&ffmpeg, copy, TOOL * 30).await.is_some() && whole() {
            let stem = called.rsplit_once('.').map_or(&called[..], |(s, _)| s).to_string();
            (file, called, streams) = (out, stem + ".mp4", true);
        }
    }
    (file, Piece { name: called, shows: Shows::Video { seconds, width, height, streams }, picture, ..plain })
}

/// Telegram shows none that's larger.
fn small_enough(jpeg: &Path) -> Option<Vec<u8>> {
    fs::read(jpeg).ok().filter(|b| !b.is_empty() && b.len() < 200 << 10)
}

impl Telegram {
    /// There may be something to send.
    pub fn look(&self) {
        self.wake.notify_one();
    }

    pub fn progress(&self, job: &str) -> Option<Progress> {
        let live = self.live.lock().unwrap();
        live.as_ref().filter(|l| l.job == job).map(|l| l.at)
    }

    fn heard(&self, done: u64) {
        if let Some(l) = self.live.lock().unwrap().as_mut() {
            let done = (l.before + done).min(l.at.total);
            l.at.done = done;
            let (at, before) = l.mark;
            let gone = at.elapsed().as_secs_f64();
            if gone >= 1.0 {
                let fast = done.saturating_sub(before) as f64 / gone;
                l.at.speed = if l.at.speed > 0.0 { l.at.speed * 0.7 + fast * 0.3 } else { fast };
                l.mark = (Instant::now(), done);
            }
        }
    }

    fn say(&self, trouble: impl Into<String>) {
        *self.trouble.lock().unwrap() = trouble.into();
    }
}

impl Daemon {
    fn telegram_account(&self) -> Option<Account> {
        let mut known = self.telegram.account.lock().unwrap();
        let read = || serde_json::from_str(&self.store.note(ROW).ok()??).ok();
        #[cfg_attr(not(test), allow(unused_mut))]
        let mut a = known.get_or_insert_with(read).clone();
        #[cfg(test)]
        if let (Some(a), Some(fake)) = (&mut a, self.telegram.fake.get()) {
            fake.lead(a);
        }
        a
    }

    fn keep_account(&self, a: Option<&Account>) -> Result<()> {
        let mut known = self.telegram.account.lock().unwrap();
        self.store.set_note(ROW, &a.map(serde_json::to_string).transpose()?.unwrap_or_default())?;
        *known = Some(a.cloned());
        Ok(())
    }

    pub(super) fn telegram_on(&self) -> bool {
        self.telegram_account().is_some_and(|a| a.chat.is_some())
    }

    pub(super) fn telegram_status(&self) -> Result<Status> {
        let error = self.telegram.trouble.lock().unwrap().clone();
        let waiting = self.store.jobs()?.iter().filter(|j| waits(j)).count();
        let Some(a) = self.telegram_account() else { return Ok(Status { state: "off".into(), error, ..Default::default() }) };
        let mut s = Status { state: "off".into(), bot: a.bot.clone(), waiting, error, ..Default::default() };
        if let Some(c) = &a.chat {
            s.state = "on".into();
            (s.chat, s.own) = (c.name.clone(), c.own);
        }
        if let Some(l) = &*self.telegram.link.lock().unwrap() {
            s.state = "code".into();
            (s.code, s.until) = (l.code.clone(), l.until);
        }
        Ok(s)
    }

    /// Signs the bot in and waits for a code to be posted where files are to
    /// go. Told nothing, it's for the bot that's signed in already.
    async fn telegram_connect(self: &Arc<Self>, c: Connect) -> Result<Status> {
        let known = self.telegram_account();
        let mut a = match &known {
            Some(a) if c.token.is_empty() && c.api_id.is_empty() && c.api_hash.is_empty() => a.clone(),
            _ => Account::new(&c.token, &c.api_id, &c.api_hash)?,
        };
        if known.as_ref().is_some_and(|k| k.token == a.token && k.api_id == a.api_id) {
            a.chat = known.and_then(|k| k.chat);
        }
        #[cfg(test)]
        if let Some(fake) = self.telegram.fake.get() {
            fake.lead(&mut a);
        }
        self.telegram_unlink();
        self.stop_sending(None);
        let mut line = a.open().await?;
        self.keep_account(Some(&a))?;
        self.telegram.say("");
        let (code, until, stop) = (code(), now() + LASTS, self.stop.child_token());
        *self.telegram.link.lock().unwrap() = Some(Link { code: code.clone(), until, stop: stop.clone() });
        let d = self.clone();
        tokio::spawn(async move {
            let wait = tokio::time::timeout(Duration::from_secs(LASTS as u64), line.wait_for(&code));
            let Some(found) = stop.run_until_cancelled(wait).await else { return };
            // It may have been taken back just as it was posted, or another
            // one begun.
            if d.telegram.link.lock().unwrap().take_if(|l| l.code == code).is_none() {
                return;
            }
            let linked = async {
                let chat = found.map_err(|_| anyhow!("the code wasn’t posted in time, so that it’s no longer good"))??;
                a.chat = Some(chat.clone());
                d.keep_account(Some(&a))?;
                line.say(&chat, "godl is connected. What it sends will show up here.").await
            };
            if let Err(e) = linked.await {
                crate::log!("telegram: {e:#}");
                d.telegram.say(e.to_string());
            }
            d.telegram.wake.notify_one();
        });
        self.telegram_status()
    }

    fn telegram_unlink(&self) {
        if let Some(l) = self.telegram.link.lock().unwrap().take() {
            l.stop.cancel();
        }
    }

    /// Ends what's being sent, or only if it's that job's.
    fn stop_sending(&self, job: Option<&str>) {
        if let Some(l) = self.telegram.live.lock().unwrap().as_ref().filter(|l| job.is_none_or(|j| l.job == j)) {
            l.stop.cancel();
        }
    }

    /// The same for one that's to be removed, whose file must be let go of.
    pub(super) async fn let_telegram_go(&self, job: &str) -> Option<Sending> {
        // Or it would be begun anew right away.
        let waited = self.store.job(job).ok().filter(waits).and_then(|j| j.options.telegram);
        if waited.is_some() {
            let _ = self.store.modify_job(job, |j| j.options.telegram = None);
        }
        self.stop_sending(Some(job));
        for _ in 0..100 {
            if self.telegram.progress(job).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        waited
    }

    async fn telegram_off(self: &Arc<Self>) -> Result<()> {
        self.telegram_unlink();
        self.stop_sending(None);
        let account = self.telegram_account();
        self.keep_account(None)?;
        self.telegram.say("");
        for j in self.store.jobs()?.into_iter().filter(waits) {
            self.store.modify_job(&j.id, |j| j.options.telegram = None)?;
        }
        if let Some(mut a) = account {
            // It's forgotten here either way.
            tokio::spawn(async move {
                if let Ok(line) = a.open().await {
                    line.sign_out().await;
                }
            });
        }
        Ok(())
    }

    /// The user wants these to be sent.
    pub(super) fn send_to_telegram(&self, ids: &[String]) -> Result<usize> {
        if !self.telegram_on() {
            bail!("connect Telegram in the settings first");
        }
        let (mut n, mut why) = (0, None);
        for id in ids {
            let j = self.job(id)?;
            if !sendable(&j) {
                why = Some("it can be sent once it’s here");
            } else if waits(&j) {
                n += 1;
            } else {
                self.want_sent(&j, false)?;
                n += 1;
            }
        }
        match why {
            Some(why) if n == 0 => bail!(why),
            _ => Ok(n),
        }
    }

    fn want_sent(&self, j: &Job, auto: bool) -> Result<()> {
        self.store.modify_job(&j.id, |j| {
            let before = j.options.telegram.take().unwrap_or_default();
            // What got there before one failed isn't sent twice.
            let (sent, headed) = if before.state == SendState::Failed { (before.sent, before.headed) } else { (vec![], false) };
            j.options.telegram = Some(Sending { auto, sent, headed, since: now(), ..Default::default() });
        })?;
        self.telegram.wake.notify_one();
        Ok(())
    }

    fn dont_send(&self, ids: &[String]) -> Result<()> {
        for id in ids {
            self.store.modify_job(id, |j| j.options.telegram = j.options.telegram.take().filter(|s| s.state != SendState::Waiting))?;
            self.stop_sending(Some(id));
        }
        Ok(())
    }

    /// One has just been downloaded, and goes to Telegram if it's set so.
    pub(super) fn send_new(&self, j: &Job) {
        if !sendable(j) || waits(j) || !self.telegram_on() {
            return;
        }
        let which = self.settings.read().unwrap().telegram_send.clone();
        let followed = !j.options.follow.is_empty();
        let left_out = followed && self.store.follow(&j.options.follow).is_ok_and(|f| !f.telegram);
        let by_itself = !left_out && (which == "all" || (which != "none" && followed));
        // What was said when it was added goes before the settings.
        if j.options.to_telegram.unwrap_or(by_itself)
            && let Err(e) = self.want_sent(j, j.options.to_telegram.is_none())
        {
            crate::log!("telegram: {}: {e:#}", j.id);
        }
    }

    /// Sends what's waiting, one after the other, for as long as the daemon
    /// runs.
    pub(super) async fn keep_sending(self: Arc<Self>) {
        let work = async {
            let (mut line, mut wait) = (None, AGAIN);
            loop {
                let next = if self.telegram.link.lock().unwrap().is_some() || !self.telegram_on() { None } else { self.next_to_send() };
                let Some(job) = next else {
                    line = None;
                    self.telegram.wake.notified().await;
                    continue;
                };
                let costs = self.metered.load(std::sync::atomic::Ordering::Relaxed) && self.settings().wifi_only;
                let sent = if costs { Err(later("it waits for Wi-Fi")) } else { self.send_one(&job, &mut line).await };
                match sent {
                    Ok(()) => {
                        wait = AGAIN;
                        self.telegram.say("");
                    }
                    Err(e) => {
                        crate::log!("telegram: {}: {e:#}", job.id);
                        self.telegram.say(e.to_string());
                        line = None;
                        tokio::select! {
                            _ = tokio::time::sleep(wait) => {}
                            _ = self.telegram.wake.notified() => {}
                        }
                        wait = (wait * 2).min(LONGEST);
                    }
                }
            }
        };
        self.stop.run_until_cancelled(work).await;
    }

    /// What it waited for may be there.
    pub(super) fn telegram_again(&self) {
        self.telegram.wake.notify_one();
    }

    fn next_to_send(&self) -> Option<Job> {
        let all = self.store.jobs().ok()?;
        let since = |j: &Job| j.options.telegram.as_ref().map_or(0, |s| s.since);
        all.into_iter().filter(|j| waits(j) && sendable(j)).min_by_key(|j| (since(j), j.created_at))
    }

    /// Sends one. Only what may work later is an error: all else is noted
    /// with the download.
    async fn send_one(self: &Arc<Self>, job: &Job, line: &mut Option<Line>) -> Result<()> {
        let stop = self.stop.child_token();
        *self.telegram.live.lock().unwrap() =
            Some(Live { job: job.id.clone(), at: Progress::default(), before: 0, mark: (Instant::now(), 0), stop: stop.clone() });
        let dir = self.data_dir.join("telegram");
        let done = stop.run_until_cancelled(Box::pin(self.send_files(job, line, &dir))).await;
        *self.telegram.live.lock().unwrap() = None;
        let _ = fs::remove_dir_all(&dir);
        let error = match done {
            // Told to stop, by whoever has noted why.
            None => {
                *line = None;
                return Ok(());
            }
            Some(Err(e)) if kind(&e) != Kind::Never => return Err(e),
            Some(Err(e)) => format!("{e:#}"),
            Some(Ok(())) => String::new(),
        };
        if !error.is_empty() {
            crate::log!("telegram: {}: {error}", job.id);
        }
        // It may have been removed meanwhile.
        let Ok(job) = self.store.modify_job(&job.id, |j| {
            if let Some(s) = j.options.telegram.as_mut().filter(|s| s.state == SendState::Waiting) {
                s.state = if error.is_empty() { SendState::Sent } else { SendState::Failed };
                s.error = error;
            }
        }) else {
            return Ok(());
        };
        let over = job.options.telegram.as_ref().filter(|s| s.auto && s.state == SendState::Sent);
        let goes = match self.settings().telegram_delete.as_str() {
            "all" => true,
            "followed" => !job.options.follow.is_empty(),
            _ => false,
        };
        if over.is_some_and(|s| goes && all_sent(&job, &s.sent)) && job.status == JobStatus::Completed {
            crate::log!("telegram: {} is there, and deleted here", job.name());
            self.remove(&job.id, true).await?;
        }
        Ok(())
    }

    async fn send_files(&self, job: &Job, line: &mut Option<Line>, dir: &Path) -> Result<()> {
        let mut all = crate::disk::wait(|| to_send(job));
        if all.is_empty() {
            bail!("the downloaded file is no longer where godl saved it");
        }
        let music = all.len() > 1 && all.iter().all(|f| kinds::is_sound(&f.0));
        if all.len() > MOST && !music {
            bail!("it has {} files, and godl sends {MOST} of one download at most", all.len());
        }
        let large: Vec<Found> = all.extract_if(.., |f| f.2 as u64 > LARGEST).collect();
        if let Some(l) = self.telegram.live.lock().unwrap().as_mut() {
            (l.at.files, l.at.total) = (all.len(), all.iter().map(|f| f.2 as u64).sum());
        }
        fs::create_dir_all(dir)?;
        if music && !all.is_empty() && !job.options.telegram.as_ref().is_some_and(|s| s.headed) {
            let (text, cover) = head(job, &all, dir).await;
            self.on_line(line, Step::Head(&text, cover.as_deref())).await?;
            self.note_sending(job, |s| s.headed = true)?;
        }
        let mut block = vec![];
        let done = self.send_each(job, all, music, line, dir, &mut block).await;
        // Those that are there already needn't wait for what went wrong.
        if done.as_ref().err().is_none_or(|e| kind(e) == Kind::Never) {
            self.post_block(job, line, &mut block).await?;
        }
        done?;
        match &large[..] {
            [] => Ok(()),
            [(name, _, size)] => {
                bail!("“{}” is {}, and a bot can send 2 GB at most. It’s kept here", paths::base_name(name), bytes(*size))
            }
            more => bail!("{} files are larger than the 2 GB that a bot can send. They’re kept here", more.len()),
        }
    }

    /// Songs are put into `block`, whose last ones are left to be posted.
    async fn send_each(
        &self,
        job: &Job,
        all: Vec<Found>,
        music: bool,
        line: &mut Option<Line>,
        dir: &Path,
        block: &mut Vec<(String, Kept)>,
    ) -> Result<()> {
        let sent: HashSet<&String> = job.options.telegram.iter().flat_map(|s| &s.sent).collect();
        let mut before = 0;
        for (i, (name, path, size)) in all.into_iter().enumerate() {
            let size = size as u64;
            if sent.contains(&name) {
                before += size;
                continue;
            }
            let (file, mut piece) = prepare(job, &name, &path, dir).await;
            let now = fs::metadata(&file)?.len();
            if let Some(l) = self.telegram.live.lock().unwrap().as_mut() {
                // A copy that was made for phones has another size.
                l.at.total = (l.at.total + now).saturating_sub(size);
                (l.before, l.at.done, l.at.file, l.mark) = (before, before, i + 1, (Instant::now(), before));
            }
            before += now;
            if music {
                if matches!(piece.shows, Shows::Sound { title: Some(_), .. }) {
                    // It's said once already.
                    piece.caption.clear();
                }
                let Some(kept) = self.on_line(line, Step::Keep(&file, &piece)).await? else { continue };
                block.push((name, kept));
                if block.len() == TOGETHER {
                    self.post_block(job, line, block).await?;
                }
            } else {
                self.on_line(line, Step::Send(&file, &piece)).await?;
                self.note_sending(job, |s| s.sent.push(name))?;
            }
        }
        Ok(())
    }

    async fn post_block(&self, job: &Job, line: &mut Option<Line>, block: &mut Vec<(String, Kept)>) -> Result<()> {
        if block.is_empty() {
            return Ok(());
        }
        let (names, kept): (Vec<_>, Vec<_>) = std::mem::take(block).into_iter().unzip();
        self.on_line(line, Step::Together(&kept)).await?;
        self.note_sending(job, |s| s.sent.extend(names))
    }

    fn note_sending(&self, job: &Job, change: impl FnOnce(&mut Sending)) -> Result<()> {
        self.store.modify_job(&job.id, |j| j.options.telegram.as_mut().map(change).unwrap_or_default())?;
        Ok(())
    }

    /// Does something there, signing in first if that's needed, and once
    /// more if the bot was signed out meanwhile.
    async fn on_line(&self, line: &mut Option<Line>, step: Step<'_>) -> Result<Option<Kept>> {
        let mut signed_in_again = false;
        loop {
            let l = match line {
                Some(l) => l,
                None => {
                    let (l, a) = Box::pin(self.telegram_line()).await?;
                    self.keep_account(Some(&a))?;
                    line.insert(l)
                }
            };
            let chat = self.telegram_account().and_then(|a| a.chat).context("connect Telegram in the settings first")?;
            let tell = |n| self.telegram.heard(n);
            // These are large, and would fill the stack of whoever waits.
            let done = match step {
                Step::Head(text, cover) => Box::pin(l.head(&chat, text, cover)).await.map(|()| None),
                Step::Keep(file, piece) => Box::pin(l.keep(&chat, file, piece.clone(), tell)).await.map(Some),
                Step::Send(file, piece) => Box::pin(l.send(&chat, file, piece.clone(), tell)).await.map(|()| None),
                Step::Together(all) => Box::pin(l.together(&chat, all)).await.map(|()| None),
            };
            match done {
                Err(e) if kind(&e) == Kind::SignIn && !signed_in_again => {
                    signed_in_again = true;
                    *line = None;
                    if let Some(mut a) = self.telegram_account() {
                        a.signed_out();
                        self.keep_account(Some(&a))?;
                    }
                }
                Err(e) if kind(&e) == Kind::SignIn => return Err(later(&e.to_string())),
                r => return r,
            }
        }
    }

    /// Whatever keeps the bot from signing in isn't the download's fault:
    /// that waits until it's seen to.
    async fn telegram_line(&self) -> Result<(Line, Account)> {
        let mut a = self.telegram_account().context("connect Telegram in the settings first")?;
        let line = a.open().await.map_err(|e| later(&e.to_string()))?;
        Ok((line, a))
    }
}

fn later(why: &str) -> anyhow::Error {
    telegram::Trouble { why: why.into(), kind: Kind::Later }.into()
}

/// One that waits to be sent isn't deleted to make room.
pub(super) fn is_to_go(j: &Job) -> bool {
    waits(j)
}

type This = State<Arc<Daemon>>;

pub(super) fn routes<S>(d: Arc<Daemon>) -> Router<S> {
    let show = async |State(d): This| -> Reply { Ok(json(d.telegram_status().or_status(StatusCode::INTERNAL_SERVER_ERROR)?)) };
    let connect = async |State(d): This, Input(c): Input<Connect>| -> Reply {
        Ok(json(d.telegram_connect(c).await.or_status(StatusCode::BAD_REQUEST)?))
    };
    let off = async |State(d): This| -> Reply {
        d.telegram_off().await.or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
        Ok(json(d.telegram_status().or_status(StatusCode::INTERNAL_SERVER_ERROR)?))
    };
    let never_mind = async |State(d): This| -> Reply {
        d.telegram_unlink();
        d.telegram_again();
        Ok(json(d.telegram_status().or_status(StatusCode::INTERNAL_SERVER_ERROR)?))
    };
    let send = async |State(d): This, Input(w): Input<Which>| -> Reply {
        Ok(json(serde_json::json!({ "sent": d.send_to_telegram(&w.ids).or_status(StatusCode::CONFLICT)? })))
    };
    let stop = async |State(d): This, Input(w): Input<Which>| -> Reply {
        d.dont_send(&w.ids).or_status(StatusCode::CONFLICT)?;
        Ok(json(serde_json::json!({})))
    };
    Router::new()
        .route("/api/telegram", get(show).delete(off))
        .route("/api/telegram/connect", post(connect))
        .route("/api/telegram/code", delete(never_mind))
        .route("/api/telegram/send", post(send))
        .route("/api/telegram/stop", post(stop))
        .with_state(d)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        super::{
            inside::Ask,
            protocol::{Cmd, JobView, Request},
            tests::{Rig, body, file_server, rig},
        },
        *,
    };
    use crate::{
        store::{JobOptions, SongFolder, follow::Follow},
        telegram::fake::{CHANNEL, Fake, HASH, PASS, Sent, TOKEN},
        testutil::Server,
    };

    struct Here {
        rig: Rig,
        files: Server,
    }

    impl std::ops::Deref for Here {
        type Target = Rig;
        fn deref(&self) -> &Rig {
            &self.rig
        }
    }

    impl Drop for Here {
        fn drop(&mut self) {
            self.rig.stop.cancel();
        }
    }

    fn payload(h: &Here) -> String {
        String::from_utf8(h.web_payload()).unwrap()
    }

    impl Here {
        /// With nobody signed in yet.
        async fn new() -> Self {
            let rig = rig().await;
            assert!(rig.telegram.fake.set(Fake::new().await).is_ok());
            tokio::spawn(rig.d.clone().keep_sending());
            Self { rig, files: file_server(body(700_000)).await }
        }

        async fn connected() -> Self {
            let h = Self::new().await;
            h.connect().await;
            h
        }

        fn fake(&self) -> &Fake {
            self.telegram.fake.get().unwrap()
        }

        async fn ask(&self, method: &str, path: &str, body: Value) -> Result<Value, String> {
            let ask = Ask { method: method.into(), path: format!("/api/telegram{path}"), body, ..Default::default() };
            self.ask_inside(ask).await.map_err(|e| e.to_string())
        }

        async fn status(&self) -> Status {
            serde_json::from_value(self.ask("GET", "", Value::Null).await.unwrap()).unwrap()
        }

        async fn connect(&self) {
            let all = json!({ "token": format!(" {TOKEN} "), "api_id": 12345, "api_hash": HASH });
            let s = self.ask("POST", "/connect", all).await.unwrap();
            assert_eq!((s["state"].as_str(), s["bot"].as_str()), (Some("code"), Some("my_godl_bot")));
            self.posted(2, s["code"].as_str().unwrap()).await;
            let s = self.status().await;
            assert_eq!((&s.state[..], &s.chat[..], s.own, &s.error[..]), ("on", "My videos", false, ""));
            self.sent(1).await;
        }

        /// Somebody posts that in the channel, until it has been read.
        async fn posted(&self, pts: i32, code: &str) {
            for n in 0..50 {
                self.fake().post(pts + n, code);
                tokio::time::sleep(Duration::from_millis(100)).await;
                if self.status().await.state != "code" {
                    return;
                }
            }
            panic!("nobody read the code");
        }

        async fn sent(&self, n: usize) -> Vec<Sent> {
            for _ in 0..1000 {
                let all = self.fake().sent();
                if all.len() >= n {
                    return all;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("only {} of {n} came: {:?}", self.fake().sent().len(), self.status().await);
        }

        async fn download(&self, name: &str) -> String {
            let url = self.files.url(&format!("/{name}"));
            let id = self.add(Cmd::AddUrl, &url, &self.out(name), |_| {}).await;
            self.completed(&id).await;
            id
        }

        async fn told(&self, id: &str, state: SendState) -> JobView {
            self.until(id, "told", |v| v.job.options.telegram.as_ref().is_some_and(|s| s.state == state) && v.sending.is_none()).await
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sends_what_it_is_told_to() {
        let h = Here::new().await;
        let id = h.download("holiday.zip").await;
        assert_eq!(h.status().await.state, "off");
        let ids = json!({ "ids": [id] });
        assert!(h.ask("POST", "/send", ids.clone()).await.unwrap_err().contains("connect Telegram"));
        let wrong = json!({ "token": "123456789:AAF-of-somebody-else-entirely", "api_id": "12345", "api_hash": HASH });
        assert!(h.ask("POST", "/connect", wrong).await.unwrap_err().contains("@BotFather"));
        assert_eq!(h.status().await.state, "off", "one that doesn't work isn't kept");

        h.connect().await;
        // Nothing that's secret is told to anyone.
        let all = format!("{:?} {} {}", h.status().await, payload(&h), serde_json::to_string(&h.settings()).unwrap_or_default());
        assert!(!all.contains(TOKEN) && !all.contains(HASH) && !all.contains("AAF"));
        assert_eq!(h.fake().sent().len(), 1, "what was here before isn't sent by itself");

        h.ask("POST", "/send", ids.clone()).await.unwrap();
        let sent = h.sent(2).await.remove(1);
        assert_eq!((sent.chat, sent.pass, &sent.name[..], &sent.text[..]), (CHANNEL, PASS, "holiday.zip", "holiday"));
        assert!(sent.bytes == body(700_000));
        let v = h.told(&id, SendState::Sent).await;
        assert!(!v.job.options.telegram.unwrap().auto && h.out("holiday.zip").exists());

        // Once more, if that's wanted.
        h.ask("POST", "/send", ids).await.unwrap();
        h.sent(3).await;

        // Everything is, if the settings say so. Then it may go.
        h.set(|s| (s.telegram_send, s.telegram_delete) = ("all".into(), "followed".into()));
        let url = h.files.url("/new.zip");
        let id = h.add(Cmd::AddUrl, &url, &h.out("new.zip"), |_| {}).await;
        h.told(&id, SendState::Sent).await;
        assert!(h.out("new.zip").exists(), "it's of no channel");
        h.set(|s| s.telegram_delete = "all".into());
        let url = h.files.url("/newer.zip");
        let id = h.add(Cmd::AddUrl, &url, &h.out("newer.zip"), |_| {}).await;
        h.sent(5).await;
        for _ in 0..500 {
            if h.store.job(&id).is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(h.store.job(&id).is_err() && !h.out("newer.zip").exists() && h.out("holiday.zip").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn of_followed_channels_unless_left_out() {
        let h = Here::connected().await;
        let f =
            |id: &str, telegram| Follow { id: id.into(), name: id.into(), link: format!("http://x/{id}"), telegram, ..Default::default() };
        h.store.save_follow(&f("yes", true)).unwrap();
        h.store.save_follow(&f("no", false)).unwrap();
        let id = h.download("a.bin").await;
        let wants = |follow: &str, which: &str| {
            h.set(|s| s.telegram_send = which.into());
            let j = h.store.modify_job(&id, |j| (j.options.follow, j.options.telegram) = (follow.into(), None)).unwrap();
            // Nothing is to be sent here.
            h.telegram.link.lock().unwrap().get_or_insert(Link { code: "X".into(), until: 0, stop: Default::default() });
            h.send_new(&j);
            waits(&h.store.job(&id).unwrap())
        };
        assert_eq!(["", "yes", "no"].map(|c| wants(c, "")), [false, true, false]);
        assert_eq!(["", "yes", "no"].map(|c| wants(c, "all")), [true, true, false]);
        assert_eq!(["", "yes", "no"].map(|c| wants(c, "none")), [false; 3]);

        // Those may be the only ones that go once they're there.
        h.set(|s| s.telegram_delete = "followed".into());
        assert!(wants("yes", ""));
        *h.telegram.link.lock().unwrap() = None;
        h.telegram.look();
        for _ in 0..500 {
            if h.store.job(&id).is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(h.store.job(&id).is_err() && !h.out("a.bin").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_download_says_whether_it_is_sent() {
        let h = Here::new().await;
        let say = |to: Option<bool>| Request {
            source: h.files.url("/x.zip"),
            output: paths::to_string(&h.out("x.zip")),
            options: JobOptions { to_telegram: to, ..Default::default() },
            ..Request::new(Cmd::AddUrl)
        };
        assert!(h.handle(say(Some(true))).await.error.contains("connect Telegram"));
        assert!(h.handle(say(Some(false))).await.ok);
        h.connect().await;
        h.set(|s| s.telegram_delete = "all".into());
        let link = h.files.url("/y.zip");
        let get = async |name: &str, to: Option<bool>| {
            let id = h.add(Cmd::AddUrl, &link, &h.out(name), |r| r.options.to_telegram = to).await;
            h.completed(&id).await;
            id
        };
        // By the settings it wouldn't be, and what's asked for stays here.
        let id = get("yes.zip", Some(true)).await;
        let v = h.told(&id, SendState::Sent).await;
        assert!(!v.job.options.telegram.unwrap().auto && h.out("yes.zip").exists());
        h.set(|s| s.telegram_send = "all".into());
        let id = get("no.zip", Some(false)).await;
        assert!(h.store.job(&id).unwrap().options.telegram.is_none() && h.out("no.zip").exists());
        // The page's form says it for all of its links.
        let form = json!({ "type": "url", "links": [link, h.files.url("/z.zip")], "to_telegram": false });
        let form = serde_json::from_value(form).unwrap();
        assert!(h.requests(form).await.unwrap().iter().all(|r| r.options.to_telegram == Some(false)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn albums_come_one_after_the_other() {
        let h = Here::connected().await;
        let album = |name: &str, songs: usize| {
            let id = name.to_lowercase();
            let dir = h.out(name);
            fs::create_dir_all(&dir).unwrap();
            let mut j = Job::new(id.clone(), JobType::Social, format!("http://x/{id}"), paths::to_string(dir.parent().unwrap()));
            (j.status, j.format) = (JobStatus::Completed, crate::social::AUDIO.into());
            j.options.from = "The Lowlands".into();
            j.options.folder = Some(SongFolder { name: name.into(), digits: 2, ..Default::default() });
            for n in 1..=songs {
                let song = dir.join(format!("{n:02} Song [id{n}].mp3"));
                fs::write(&song, format!("{name} {n}")).unwrap();
                j.resolved_paths.push(paths::to_string(&song));
            }
            h.store.create_job(&mut j).unwrap();
            id
        };
        let ids = [album("Tides", 12), album("Harbour", 2)];
        h.send_to_telegram(&ids).unwrap();
        for id in &ids {
            h.told(id, SendState::Sent).await;
        }
        let sent = h.fake().sent().split_off(1);
        let blocks: Vec<_> = sent.chunk_by(|a, b| a.block == b.block && a.block > 0).map(|c| c.len()).collect();
        assert_eq!(blocks, [1, 10, 2, 1, 2]);
        assert_eq!([&sent[0].text, &sent[13].text], ["Tides\nThe Lowlands · 12 songs", "Harbour\nThe Lowlands · 2 songs"]);
        let songs: Vec<_> = sent[1..13].iter().map(|s| String::from_utf8_lossy(&s.bytes).into_owned()).collect();
        assert_eq!(songs, (1..=12).map(|n| format!("Tides {n}")).collect::<Vec<_>>());

        // It's cut off within the second block, and goes on from there.
        let id = album("Long", 12);
        h.fake().fail("block", 0, "");
        h.fake().fail("block", 400, "CHAT_WRITE_FORBIDDEN");
        h.send_to_telegram(std::slice::from_ref(&id)).unwrap();
        let v = h.told(&id, SendState::Failed).await;
        let s = v.job.options.telegram.unwrap();
        assert!(s.headed && s.sent.len() == 10 && s.error.contains("admin"), "{s:?}");
        h.send_to_telegram(std::slice::from_ref(&id)).unwrap();
        h.told(&id, SendState::Sent).await;
        let sent = h.fake().sent().split_off(17);
        assert_eq!(sent.len(), 13, "nothing came twice");
        assert_eq!(sent[12].bytes, b"Long 12");

        // More songs than messages that anyone wants.
        let id = album("Everything", MOST + 1);
        // Most are there already, as it takes a while otherwise.
        let sent = to_send(&h.store.job(&id).unwrap()).into_iter().take(MOST - 1).map(|f| f.0).collect();
        let before = Sending { state: SendState::Failed, headed: true, sent, ..Default::default() };
        h.store.modify_job(&id, |j| j.options.telegram = Some(before)).unwrap();
        h.send_to_telegram(std::slice::from_ref(&id)).unwrap();
        h.told(&id, SendState::Sent).await;
        let sent = h.fake().sent().split_off(30);
        assert_eq!(sent.iter().map(|s| &s.bytes[..]).collect::<Vec<_>>(), [&b"Everything 300"[..], b"Everything 301"]);
    }

    /// Only where there's an ffmpeg to try it with.
    #[tokio::test]
    async fn an_album_has_its_cover_first() {
        let Some((ffmpeg, _)) = tools() else { return };
        let t = tempfile::tempdir().unwrap();
        let mut songs = vec![];
        for (n, by) in ["Anna Weiss", "Anna Weiss", "Somebody"].iter().enumerate() {
            let path = t.path().join(format!("{n}.mp3"));
            let by = format!("artist={}", by.replace(' ', "_"));
            let how = "-v error -f lavfi -i sine=440:d=1 -f lavfi -i testsrc=s=1600x1600:d=1 -map 0 -map 1 -frames:v 1 -c:v mjpeg \
                -disposition:v attached_pic -metadata date=2024-05-31 -metadata";
            webui::run_tool(&ffmpeg, args(&format!("{how} {by} @"), &[&path])).await.unwrap();
            songs.push((format!("{n}.mp3"), path, 1));
        }
        let mut j = Job::new("a".into(), JobType::Social, "x".into(), paths::to_string(&t.path().join("Evening Piano")));
        j.options.folder = Some(Default::default());
        let (text, cover) = head(&j, &songs, t.path()).await;
        assert_eq!(text, "Evening Piano\nAnna_Weiss · 2024 · 3 songs");
        assert!(cover.unwrap().starts_with(&[0xff, 0xd8]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn waits_out_trouble_and_tells_of_the_rest() {
        let h = Here::connected().await;
        let id = h.download("a.zip").await;
        // Something that goes by, and a session that was ended elsewhere.
        h.fake().fail("post", 500, "INTERNAL");
        h.fake().fail("post", 401, "SESSION_REVOKED");
        h.send_to_telegram(std::slice::from_ref(&id)).unwrap();
        h.told(&id, SendState::Sent).await;
        assert_eq!(h.fake().seen.lock().unwrap().sign_ins, 2);

        // The bot was thrown out.
        h.fake().fail("post", 400, "CHAT_WRITE_FORBIDDEN");
        h.send_to_telegram(std::slice::from_ref(&id)).unwrap();
        let v = h.told(&id, SendState::Failed).await;
        assert!(v.job.options.telegram.unwrap().error.contains("admin"));
        assert!(payload(&h).contains(r#""state":"failed""#));

        // It's stopped half-way, and removed.
        h.fake().seen.lock().unwrap().stuck_after = Some(0);
        h.send_to_telegram(std::slice::from_ref(&id)).unwrap();
        h.until(&id, "sending", |v| v.sending.is_some_and(|p| p.total > 0)).await;
        h.ask("POST", "/stop", json!({ "ids": [id] })).await.unwrap();
        h.until(&id, "let go", |v| v.sending.is_none() && v.job.options.telegram.is_none()).await;
        h.send_to_telegram(std::slice::from_ref(&id)).unwrap();
        h.until(&id, "sending", |v| v.sending.is_some_and(|p| p.total > 0)).await;
        h.remove(&id, true).await.unwrap();
        assert!(!h.out("a.zip").exists() && h.telegram.progress(&id).is_none());

        // And what waits is forgotten along with the bot.
        h.set(|s| s.wifi_only = true);
        h.metered.store(true, std::sync::atomic::Ordering::Relaxed);
        let id = h.add(Cmd::AddUrl, &h.files.url("/b"), &h.out("b"), |r| r.options.now = true).await;
        h.completed(&id).await;
        h.send_to_telegram(std::slice::from_ref(&id)).unwrap();
        for _ in 0..300 {
            if h.status().await.error.contains("Wi-Fi") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let s = h.status().await;
        assert!(s.error.contains("Wi-Fi") && s.waiting == 1, "{s:?}");
        let s = h.ask("DELETE", "", Value::Null).await.unwrap();
        assert!(s["state"] == "off" && s["waiting"] == 0 && !h.telegram_on());
        assert!(h.store.note(ROW).unwrap().unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_code_can_be_taken_back() {
        let h = Here::connected().await;
        let code = h.ask("POST", "/connect", json!({})).await.unwrap()["code"].as_str().unwrap().to_string();
        // What's to be sent waits until that's settled.
        let id = h.download("a.zip").await;
        h.send_to_telegram(std::slice::from_ref(&id)).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(h.fake().sent().len(), 1);
        let s = h.ask("DELETE", "/code", Value::Null).await.unwrap();
        assert_eq!((&s["state"], &s["chat"]), (&json!("on"), &json!("My videos")), "it stays where it was");
        h.fake().post(70, &code);
        h.told(&id, SendState::Sent).await;
        assert_eq!(h.fake().sent().len(), 2);
    }

    #[test]
    fn what_is_sent_of_a_download() {
        let t = tempfile::tempdir().unwrap();
        let folder = t.path().join("Films");
        fs::create_dir(&folder).unwrap();
        for n in ["Part 10.mkv", "Part 2.mkv", "cover.jpg", "empty.mp4"] {
            fs::write(folder.join(n), if n.starts_with('e') { "" } else { "x" }).unwrap();
        }
        let mut j = Job::new("a".into(), JobType::Torrent, "magnet:?".into(), paths::to_string(t.path()));
        j.resolved_paths = vec!["Films".into()];
        let names = |j: &Job| to_send(j).into_iter().map(|f| paths::base_name(&f.0)).collect::<Vec<_>>();
        assert_eq!(names(&j), ["Part 2.mkv", "Part 10.mkv"]);
        let sent: Vec<String> = to_send(&j).into_iter().map(|f| f.0).collect();
        assert!(!all_sent(&j, &sent), "the picture would be lost");
        for n in ["Part 10.mkv", "Part 2.mkv"] {
            fs::remove_file(folder.join(n)).unwrap();
        }
        assert_eq!(names(&j), ["cover.jpg"]);

        let mut j = Job::new("b".into(), JobType::Social, "https://youtu.be/x".into(), paths::to_string(t.path()));
        assert_eq!(caption(&j, "Soup [live] [dQw4w9WgXcQ].mp4"), "Soup [live]");
        j.options.from = "Kitchen Diaries".into();
        assert_eq!(caption(&j, "x/Soup [dQw4w9WgXcQ].mp4"), "Soup\nKitchen Diaries");
    }

    /// Only where there's an ffmpeg to try it with.
    #[tokio::test]
    async fn makes_a_video_ready_for_phones() {
        let Some((ffmpeg, _)) = tools() else { return };
        let t = tempfile::tempdir().unwrap();
        let make = async |name: &str, how: &str| {
            let path = t.path().join(name);
            let words = format!("-v error -f lavfi -i testsrc=s=640x360:d=3 -f lavfi -i sine=440:d=3 -pix_fmt yuv420p {how} @");
            webui::run_tool(&ffmpeg, args(&words, &[&path])).await.unwrap();
            path
        };
        let dir = t.path().join("tmp");
        fs::create_dir(&dir).unwrap();
        let j = Job::new("a".into(), JobType::Url, "x".into(), "y".into());
        let good = make("good.mp4", "-movflags +faststart").await;
        let late = make("late.mp4", "-c:a aac").await;
        let other = make("other.mkv", "-c:a libopus").await;
        assert_eq!([&good, &late, &other].map(|p| starts_fast(p)), [true, false, false]);
        for (path, copied, called) in [(good, false, "good.mp4"), (late, true, "late.mp4"), (other, true, "other.mp4")] {
            let name = paths::base_name(&paths::to_string(&path));
            let (file, p) = prepare(&j, &name, &path, &dir).await;
            assert_eq!((file != path, &p.name[..]), (copied, called));
            assert!(starts_fast(&file) && p.picture.is_some_and(|b| b.starts_with(&[0xff, 0xd8])), "{name}");
            let Shows::Video { seconds, width, height, streams } = p.shows else { panic!("{name}") };
            assert!((seconds - 3.0).abs() < 0.3 && (width, height, streams) == (640, 360, true), "{name}");
        }
        let song = make("song.mp3", "-map 1:a -metadata title=La -metadata artist=Somebody").await;
        let (file, p) = prepare(&j, "song.mp3", &song, &dir).await;
        assert!(file == song && matches!(p.shows, Shows::Sound { title: Some(t), by: Some(b), .. } if t == "La" && b == "Somebody"));
    }
}
