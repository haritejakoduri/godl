//! Playing on the TV. godl finds the TVs on the home network, tells one
//! what to play and hands it over, and is its remote. It's the daemon that
//! does it, so it goes on when the page is closed.

mod chromecast;
mod dlna;
mod find;
mod give;
#[cfg(all(test, unix))]
mod tests;

use std::{
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use self::give::{Form, Given, Giving};
use crate::{
    httpserve::random_token,
    webui::{Pack, Showing},
};

/// Something on the home network that plays what it's sent.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Tv {
    pub id: String,
    pub name: String,
    pub model: String,
    /// A speaker.
    pub sound_only: bool,
    #[serde(skip)]
    how: How,
}

#[derive(Clone, Debug, PartialEq)]
enum How {
    Cast(SocketAddr),
    Dlna(Box<dlna::Renderer>),
}

impl Tv {
    fn ip(&self) -> Option<IpAddr> {
        match &self.how {
            How::Cast(a) => Some(a.ip()),
            How::Dlna(r) => r.address().map(|a| a.ip()),
        }
    }
}

/// What a TV is told to play.
struct Play {
    url: String,
    kind: &'static str,
    title: String,
    picture: bool,
    /// In seconds, 0 if there's no telling.
    length: f64,
    at: f64,
    /// Whether the TV can go back and forth in it by itself.
    seeks: bool,
    /// Where there are subtitles for it.
    subs: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Loading,
    Playing,
    Paused,
    Over,
    Failed,
}

struct Now {
    phase: Phase,
    at: f64,
    /// From 0 to 1, if it says.
    volume: Option<f64>,
}

/// The TV plays it, but won't start anywhere but at the beginning.
#[derive(Debug)]
struct NoSeek;

impl std::fmt::Display for NoSeek {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the TV can’t go to another place in it")
    }
}

enum Remote {
    Cast(Box<chromecast::Remote>),
    Dlna(Box<dlna::Remote>),
}

macro_rules! both {
    ($self:ident, $r:ident => $e:expr) => {
        match $self {
            Remote::Cast($r) => $e,
            Remote::Dlna($r) => $e,
        }
    };
}

impl Remote {
    async fn connect(tv: &Tv) -> Result<Self> {
        Ok(match &tv.how {
            How::Cast(at) => Self::Cast(Box::new(chromecast::Remote::connect(*at).await?)),
            How::Dlna(r) => Self::Dlna(Box::new(dlna::Remote::new((**r).clone())?)),
        })
    }

    async fn takes(&self) -> Vec<String> {
        match self {
            Self::Cast(_) => CHROMECAST.iter().map(|k| k.to_string()).collect(),
            Self::Dlna(r) => r.takes().await,
        }
    }

    async fn load(&mut self, p: &Play) -> Result<()> {
        both!(self, r => r.load(p).await)
    }

    async fn now(&mut self) -> Result<Now> {
        both!(self, r => r.now().await)
    }

    async fn play(&self) -> Result<()> {
        both!(self, r => r.play().await)
    }

    async fn pause(&self) -> Result<()> {
        both!(self, r => r.pause().await)
    }

    async fn seek(&self, t: f64) -> Result<()> {
        both!(self, r => r.seek(t).await)
    }

    async fn stop(&self) -> Result<()> {
        both!(self, r => r.stop().await)
    }

    async fn set_volume(&mut self, v: f64) -> Result<()> {
        both!(self, r => r.set_volume(v).await)
    }
}

/// What a Chromecast reads, which it doesn't say itself.
const CHROMECAST: &[&str] =
    &["video/mp4", "video/webm", "audio/mpeg", "audio/mp4", "audio/ogg", "audio/flac", "audio/wav", "audio/aac", "audio/webm"];

/// What files are called on the way to a TV, by their extension: each TV has
/// its own names for some.
fn kinds(name: &str) -> &'static [&'static str] {
    match name.rsplit_once('.').map_or("", |(_, e)| e).to_lowercase().as_str() {
        "mp4" | "m4v" => &["video/mp4"],
        "mov" | "qt" => &["video/quicktime", "video/mp4"],
        "mkv" | "mk3d" => &["video/x-matroska", "video/x-mkv", "video/matroska"],
        "webm" => &["video/webm"],
        "avi" | "divx" | "xvid" => &["video/x-msvideo", "video/avi", "video/divx", "video/x-divx"],
        "ts" | "m2ts" | "mts" | "m2t" | "tp" | "trp" => &["video/vnd.dlna.mpeg-tts", "video/mp2t", "video/mpeg"],
        "mpg" | "mpeg" | "mpe" | "m2p" => &["video/mpeg"],
        "wmv" => &["video/x-ms-wmv"],
        "asf" => &["video/x-ms-asf", "video/x-ms-wmv"],
        "3gp" | "3gpp" => &["video/3gpp"],
        "3g2" => &["video/3gpp2"],
        "mp3" => &["audio/mpeg", "audio/mp3"],
        "m4a" | "m4b" | "m4r" => &["audio/mp4", "audio/x-m4a"],
        "aac" => &["audio/aac", "audio/x-aac", "audio/vnd.dlna.adts"],
        "ogg" | "oga" | "opus" => &["audio/ogg", "audio/x-ogg", "application/ogg"],
        "flac" => &["audio/flac", "audio/x-flac"],
        "wav" => &["audio/wav", "audio/x-wav", "audio/wave"],
        "weba" => &["audio/webm"],
        "mka" => &["audio/x-matroska"],
        "wma" => &["audio/x-ms-wma"],
        "aiff" | "aif" => &["audio/aiff", "audio/x-aiff"],
        "ac3" => &["audio/ac3", "audio/x-ac3", "audio/vnd.dolby.dd-raw"],
        "eac3" | "ec3" => &["audio/eac3", "audio/vnd.dolby.dd-raw"],
        _ => &[],
    }
}

/// The forms to try something in, best first, each with what it's called.
fn forms(what: &Showing, cast: bool, takes: &[String], audio: usize, subs: bool) -> Vec<(Form, &'static str)> {
    let info = what.info();
    let mut all = vec![];
    let known = |k: &[&'static str]| k.iter().copied().find(|k| takes.is_empty() || takes.iter().any(|t| t == k || t == "*"));
    let sound = info.audio.get(audio).or(info.audio.first()).map_or("", |t| t.codec.as_str());
    // Of these a TV may play the picture and leave out the sound without a
    // word.
    let silent = match cast {
        true => ["ac3", "eac3", "dts", "truehd", "mp2"].contains(&sound),
        false => ["dts", "truehd"].contains(&sound),
    };
    if let Some(kind) = known(kinds(&info.name)).filter(|_| what.is_file() && audio == 0 && !silent) {
        all.push((Form::Original, kind));
    }
    let (pack, kind) = match (&info.video, cast) {
        (Some(_), true) => (Pack::Mp4, "video/mp4"),
        (Some(_), false) => (Pack::Ts, known(kinds("a.ts")).unwrap_or("video/mpeg")),
        (None, true) => (Pack::Aac, "audio/aac"),
        (None, false) => (Pack::Mp3, "audio/mpeg"),
    };
    let copies = info.video.as_ref().is_none_or(|v| {
        let holds: &[&str] = if cast { &["h264", "hevc", "vp9", "av1"] } else { &["h264", "hevc", "mpeg2video"] };
        holds.contains(&v.codec.as_str())
    });
    if copies && what.packs(pack, audio) {
        all.push((Form::Copied(pack), kind));
    }
    if info.video.is_some() && what.converts() && what.packs(pack, audio) {
        let converted = (Form::Converted(pack), kind);
        // Only a Chromecast can be relied on to show subtitles itself.
        if subs && !cast { all.insert(0, converted) } else { all.push(converted) }
    }
    if all.is_empty() && what.is_file() {
        // It may know better than it says.
        all.push((Form::Original, kinds(&info.name).first().copied().unwrap_or("video/mp4")));
    }
    all
}

/// What's asked for from the page.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Wish {
    /// Where to begin.
    pub at: f64,
    pub audio: usize,
    /// Which subtitles, if any.
    pub subs: Option<usize>,
    pub title: String,
    /// The page's own words for what this is, which it gets back.
    pub play: Value,
}

/// What's on the TV, as the page is told.
#[derive(Clone, Debug, Serialize)]
pub struct Showed {
    pub tv: Tv,
    pub title: String,
    pub play: Value,
    pub phase: Phase,
    pub at: f64,
    pub length: f64,
    pub volume: Option<f64>,
    pub picture: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[cfg(test)]
impl Showed {
    pub fn made_up(tv: &str, title: &str, phase: Phase) -> Self {
        let how = How::Cast("10.0.0.2:8009".parse().unwrap());
        let tv = Tv { id: "tv".into(), name: tv.into(), model: String::new(), sound_only: false, how };
        let (title, error) = (title.into(), String::new());
        Self { tv, title, play: Value::Null, phase, at: 0.0, length: 0.0, volume: None, picture: true, error }
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "do", content = "to", rename_all = "lowercase")]
pub enum Order {
    Play,
    Pause,
    Seek(f64),
    Volume(f64),
}

enum Asked {
    Do(Order, oneshot::Sender<Result<()>>),
    Stop(oneshot::Sender<()>),
}

struct Running {
    state: Arc<Mutex<Showed>>,
    ask: mpsc::Sender<Asked>,
    what: Showing,
    wish: Wish,
    task: JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
struct Found {
    tvs: Vec<(Tv, Instant)>,
    searching: bool,
    searched: Option<Instant>,
}

/// How long what's been found is good for.
const FRESH: Duration = Duration::from_secs(15);
/// One that hasn't answered for this long has been switched off.
const FORGET: Duration = Duration::from_secs(90);

#[derive(Default)]
pub struct Caster {
    found: Arc<Mutex<Found>>,
    now: Arc<Mutex<Option<Running>>>,
    /// Two requests at once don't start two.
    starting: tokio::sync::Mutex<()>,
}

impl Caster {
    /// The TVs known of, and whether more may still turn up. Looks for them
    /// unless it just has.
    pub fn tvs(&self) -> (Vec<Tv>, bool) {
        let mut f = self.found.lock().unwrap();
        if !f.searching && f.searched.is_none_or(|s| s.elapsed() > FRESH) {
            f.searching = true;
            let found = self.found.clone();
            tokio::spawn(async move {
                let (to, mut from) = mpsc::channel(16);
                let search = tokio::spawn(find::search(to));
                while let Some(tv) = from.recv().await {
                    found.lock().unwrap().add(tv);
                }
                let _ = search.await;
                let mut f = found.lock().unwrap();
                f.tvs.retain(|(_, seen)| seen.elapsed() < FORGET);
                (f.searching, f.searched) = (false, Some(Instant::now()));
            });
        }
        (f.list(), f.searching)
    }

    #[cfg(all(test, unix))]
    fn knows(&self, tv: Tv) {
        let mut f = self.found.lock().unwrap();
        f.add(tv);
        f.searched = Some(Instant::now());
    }

    /// What's on, if anything is.
    pub fn showed(&self) -> Option<Showed> {
        self.now.lock().unwrap().as_ref().map(|r| r.state.lock().unwrap().clone())
    }

    /// Plays something on a TV, in place of what was on. `dir` is for what
    /// it takes meanwhile.
    pub async fn start(&self, tv: &str, what: Showing, wish: Wish, dir: PathBuf) -> Result<()> {
        let _one = self.starting.lock().await;
        let tv = self.found.lock().unwrap().tvs.iter().find(|(t, _)| t.id == tv).map(|(t, _)| t.clone());
        let tv = tv.context("that TV isn’t there any more — look for it again")?;
        if tv.sound_only && what.info().video.is_some() {
            bail!("{} only plays sound", tv.name);
        }
        self.end().await;
        let state = Arc::new(Mutex::new(Showed {
            title: if wish.title.is_empty() { what.info().name.clone() } else { wish.title.clone() },
            play: wish.play.clone(),
            phase: Phase::Loading,
            at: wish.at,
            length: what.info().duration,
            volume: None,
            picture: what.info().video.is_some(),
            error: String::new(),
            tv,
        }));
        let (ask, asked) = mpsc::channel(8);
        let show = Show { state: state.clone(), what: what.clone(), wish: wish.clone(), dir, asked };
        let now = self.now.clone();
        let mine = state.clone();
        let task = tokio::spawn(async move {
            match show.run().await {
                Ok(()) => {
                    // Over: the page goes back to where it was. Letting go of
                    // it ends this task, which has nothing left to do.
                    let mut now = now.lock().unwrap();
                    if now.as_ref().is_some_and(|r| Arc::ptr_eq(&r.state, &mine)) {
                        *now = None;
                    }
                }
                Err(e) => {
                    crate::log!("on the TV: {e:#}");
                    let mut s = mine.lock().unwrap();
                    (s.phase, s.error) = (Phase::Failed, format!("{e:#}"));
                }
            }
        });
        let mut now = self.now.lock().unwrap();
        // It can't be over yet but for having failed, which stays to be read.
        *now = Some(Running { state, ask, what, wish, task });
        Ok(())
    }

    /// Goes on with what's on, on another TV.
    pub async fn take_to(&self, tv: &str, dir: PathBuf) -> Result<()> {
        let (what, wish) = {
            let now = self.now.lock().unwrap();
            let r = now.as_ref().context("nothing is on the TV")?;
            (r.what.clone(), Wish { at: r.state.lock().unwrap().at, ..r.wish.clone() })
        };
        self.start(tv, what, wish, dir).await
    }

    pub async fn order(&self, order: Order) -> Result<()> {
        let ask = self.now.lock().unwrap().as_ref().map(|r| r.ask.clone()).context("nothing is on the TV")?;
        let (tell, done) = oneshot::channel();
        ask.send(Asked::Do(order, tell)).await.map_err(|_| anyhow!("nothing is on the TV"))?;
        done.await.context("the TV has gone")?
    }

    /// Ends it, and answers with where it was.
    pub async fn stop(&self) -> Option<Showed> {
        let _one = self.starting.lock().await;
        self.end().await
    }

    async fn end(&self) -> Option<Showed> {
        let mut running = self.now.lock().unwrap().take()?;
        let (tell, done) = oneshot::channel();
        if running.ask.send(Asked::Stop(tell)).await.is_ok() {
            // A TV that has gone won't say so.
            let _ = tokio::time::timeout(Duration::from_secs(5), done).await;
            // What it made for the TV goes too.
            let _ = tokio::time::timeout(Duration::from_secs(1), &mut running.task).await;
        }
        let state = running.state.lock().unwrap().clone();
        Some(state)
    }
}

impl Found {
    fn add(&mut self, tv: Tv) {
        self.tvs.retain(|(t, _)| t.id != tv.id);
        self.tvs.push((tv, Instant::now()));
    }

    /// By name. One that can be spoken to both ways is there once.
    fn list(&self) -> Vec<Tv> {
        let casts: Vec<_> = self.tvs.iter().filter(|(t, _)| matches!(t.how, How::Cast(_))).filter_map(|(t, _)| t.ip()).collect();
        let twice = |t: &Tv| matches!(t.how, How::Dlna(_)) && t.ip().is_some_and(|ip| casts.contains(&ip));
        let mut all: Vec<_> = self.tvs.iter().map(|(t, _)| t).filter(|t| !twice(t)).cloned().collect();
        all.sort_by_key(|t| (t.sound_only, t.name.to_lowercase(), t.id.clone()));
        all
    }
}

/// How often the TV is asked where it is, and how often that's kept.
const POLL: Duration = Duration::from_millis(if cfg!(test) { 40 } else { 1000 });
const KEEP: Duration = Duration::from_secs(10);
/// How long it may take to begin.
const BEGIN: Duration = Duration::from_secs(30);
/// How many times in a row it may not answer.
const MISSED: usize = 6;

/// One thing on one TV, from beginning to end.
struct Show {
    state: Arc<Mutex<Showed>>,
    what: Showing,
    wish: Wish,
    dir: PathBuf,
    asked: mpsc::Receiver<Asked>,
}

/// A file that's gone when this is.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Show {
    fn at(&self) -> f64 {
        self.state.lock().unwrap().at
    }

    fn keep(&self) {
        let (at, length) = {
            let s = self.state.lock().unwrap();
            (s.at, s.length)
        };
        if length > 0.0 {
            self.what.leave(at, length);
        }
    }

    /// The end of the sponsor part that it's just come to, playing from `was`
    /// to `at`.
    fn past(&self, was: f64, at: f64) -> Option<f64> {
        let info = self.what.info();
        let [_, to] = info.skip.iter().find(|[from, to]| was <= *from && *from <= at && at < to - 2.0 && at - was < 5.0)?;
        Some(if info.duration > 0.0 { to.min(info.duration - 1.0) } else { *to })
    }

    async fn run(mut self) -> Result<()> {
        let tv = self.state.lock().unwrap().tv.clone();
        let opening = async {
            let remote = Remote::connect(&tv).await?;
            let giving = Giving::open(tv.ip().context("the TV has no address")?).await?;
            let subs = match self.wish.subs {
                Some(n) => self.what.subtitles(n).await.inspect_err(|e| crate::log!("subtitles for the TV: {e:#}")).ok(),
                None => None,
            };
            let takes = remote.takes().await;
            anyhow::Ok((remote, giving, subs, takes))
        };
        let (mut remote, giving, subs, takes) = tokio::select! {
            o = opening => o?,
            // Given up on before it began.
            Some(Asked::Stop(done)) = self.asked.recv() => {
                let _ = done.send(());
                return Ok(());
            }
        };
        let cast = matches!(remote, Remote::Cast(_));
        let burn = match &subs {
            Some(s) if !cast => {
                std::fs::create_dir_all(&self.dir)?;
                let f = Temp(self.dir.join(format!("{}.vtt", random_token())));
                std::fs::write(&f.0, s)?;
                Some(f)
            }
            _ => None,
        };
        let forms = forms(&self.what, cast, &takes, self.wish.audio, subs.is_some());
        let mut forms = forms.into_iter();
        let mut why = anyhow!("there’s no way to play this on a TV from here");
        let mut start = self.wish.at.max(0.0);
        'form: while let Some((form, kind)) = forms.next() {
            'load: loop {
                let ways = Ways { subs: subs.as_deref(), burn: burn.as_ref().map(|b| b.0.clone()), more: forms.len() > 0 };
                let (began, tried) = match self.load(&mut remote, &giving, (form, kind), start, ways).await {
                    Ok(from) => (from, Instant::now()),
                    Err(e) if e.is::<Gone>() => return Ok(()),
                    Err(e) => {
                        crate::log!("{} as {form:?}: {e:#}", tv.name);
                        why = e;
                        continue 'form;
                    }
                };
                match self.watch(&mut remote, form, began, tried).await? {
                    Then::Over => {
                        self.keep();
                        return Ok(());
                    }
                    Then::Refused => {
                        why = anyhow!("the TV can’t play it");
                        continue 'form;
                    }
                    Then::From(t) => {
                        start = t;
                        continue 'load;
                    }
                }
            }
        }
        let _ = remote.stop().await;
        Err(why)
    }

    /// Hands it over in one form. Answers with where that begins.
    async fn load(
        &mut self,
        remote: &mut Remote,
        giving: &Giving,
        (form, kind): (Form, &'static str),
        at: f64,
        ways: Ways<'_>,
    ) -> Result<f64> {
        let info = self.what.info().clone();
        let mut g = Given::new(self.what.clone(), form, kind);
        g.audio = self.wish.audio;
        g.start = match form {
            Form::Original => 0.0,
            Form::Copied(_) if info.video.is_some() => self.what.starts(at).await,
            _ => at,
        };
        let start = g.start;
        if matches!(remote, Remote::Cast(_)) {
            g.subs = ways.subs.map(|s| give::shift(s, start));
        }
        if matches!(form, Form::Converted(_)) {
            g.burn = ways.burn;
        }
        let (url, subs) = giving.put(g);
        {
            let mut s = self.state.lock().unwrap();
            (s.phase, s.at) = (Phase::Loading, at);
        }
        let p = Play {
            url,
            kind,
            title: self.state.lock().unwrap().title.clone(),
            picture: info.video.is_some(),
            length: (info.duration - start).max(0.0),
            at: if form == Form::Original { at } else { 0.0 },
            seeks: form == Form::Original,
            subs,
        };
        let loading = async {
            match remote.load(&p).await {
                // From the beginning is better than not at all.
                Err(e) if e.is::<NoSeek>() && !ways.more => Ok(()),
                r => r,
            }
        };
        tokio::pin!(loading);
        loop {
            tokio::select! {
                r = &mut loading => { r?; break; }
                Some(asked) = self.asked.recv() => match asked {
                    Asked::Stop(done) => {
                        let _ = done.send(());
                        return Err(Gone.into());
                    }
                    Asked::Do(_, done) => drop(done.send(Err(anyhow!("it’s still opening")))),
                },
            }
        }
        Ok(start)
    }

    /// Follows it until it's over or has to be handed over anew.
    async fn watch(&mut self, remote: &mut Remote, form: Form, began: f64, tried: Instant) -> Result<Then> {
        let mut tick = tokio::time::interval(POLL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let (mut kept, mut missed, mut played) = (Instant::now(), 0, false);
        loop {
            let asked = tokio::select! {
                _ = tick.tick() => None,
                asked = self.asked.recv() => match asked {
                    Some(a) => Some(a),
                    None => return Ok(Then::Over),
                },
            };
            match asked {
                Some(Asked::Stop(done)) => {
                    self.keep();
                    let _ = remote.stop().await;
                    let _ = done.send(());
                    return Ok(Then::Over);
                }
                Some(Asked::Do(Order::Seek(t), done)) => {
                    let length = self.state.lock().unwrap().length;
                    let t = if length > 0.0 { t.clamp(0.0, (length - 1.0).max(0.0)) } else { t.max(0.0) };
                    if form != Form::Original {
                        let _ = done.send(Ok(()));
                        return Ok(Then::From(t));
                    }
                    let r = remote.seek(t).await;
                    if r.is_ok() {
                        self.state.lock().unwrap().at = t;
                    }
                    let _ = done.send(r);
                }
                Some(Asked::Do(order, done)) => {
                    let r = match order {
                        Order::Play => remote.play().await,
                        Order::Pause => remote.pause().await,
                        Order::Volume(v) if v.is_finite() => remote.set_volume(v.clamp(0.0, 1.0)).await,
                        _ => Ok(()),
                    };
                    let ok = r.is_ok();
                    let mut s = self.state.lock().unwrap();
                    match order {
                        Order::Play if ok => s.phase = Phase::Playing,
                        Order::Pause if ok => s.phase = Phase::Paused,
                        Order::Volume(v) if ok => s.volume = Some(v.clamp(0.0, 1.0)),
                        _ => {}
                    }
                    drop(s);
                    let _ = done.send(r);
                    // It takes a moment to say so itself.
                    tick.reset();
                }
                None => {
                    let now = match remote.now().await {
                        Ok(n) => n,
                        Err(_) if missed < MISSED => {
                            missed += 1;
                            continue;
                        }
                        Err(e) => {
                            self.keep();
                            return Err(e);
                        }
                    };
                    missed = 0;
                    let was = self.at();
                    let length = self.state.lock().unwrap().length;
                    match now.phase {
                        Phase::Failed if played && was > began + 10.0 => {
                            self.keep();
                            bail!("the TV stopped playing it");
                        }
                        Phase::Failed => return Ok(Then::Refused),
                        Phase::Loading if !played && tried.elapsed() > BEGIN => return Ok(Then::Refused),
                        // Opened, and given up on at once.
                        Phase::Over if tried.elapsed() < Duration::from_secs(6) && (length == 0.0 || was < length - 10.0) => {
                            return Ok(Then::Refused);
                        }
                        Phase::Over => {
                            if length > 0.0 && was > length - 15.0 {
                                self.state.lock().unwrap().at = length;
                            }
                            return Ok(Then::Over);
                        }
                        _ => {}
                    }
                    played |= now.phase == Phase::Playing;
                    // Where the TV itself can go on elsewhere, sponsor parts
                    // are skipped there too, unless one was gone to by hand.
                    if form == Form::Original
                        && now.phase == Phase::Playing
                        && let Some(to) = self.past(was, now.at)
                        && remote.seek(to).await.is_ok()
                    {
                        self.state.lock().unwrap().at = to;
                        continue;
                    }
                    let paused = now.phase == Phase::Paused;
                    {
                        let mut s = self.state.lock().unwrap();
                        s.phase = now.phase;
                        if now.volume.is_some() {
                            s.volume = now.volume;
                        }
                        if now.phase != Phase::Loading && now.at > 0.0 {
                            let from = if form == Form::Original { 0.0 } else { began };
                            s.at = from + now.at;
                        }
                    }
                    if kept.elapsed() > KEEP && !paused {
                        kept = Instant::now();
                        self.keep();
                    }
                }
            }
        }
    }
}

struct Ways<'a> {
    subs: Option<&'a str>,
    burn: Option<PathBuf>,
    /// Whether there's another form to try after this one.
    more: bool,
}

enum Then {
    Over,
    Refused,
    /// Hand it over again, from here on.
    From(f64),
}

/// Stopped while it was opening.
#[derive(Debug, thiserror::Error)]
#[error("stopped")]
struct Gone;
