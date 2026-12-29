//! A film as HLS, for Apple's browsers: those play nothing that has no end
//! yet in any other form. The playlist names every piece from the start, so
//! that it can be wound at once, but a piece is only made when it's asked
//! for. One ffmpeg makes them in a row, waiting while it's far enough ahead,
//! and another takes over where the viewer jumps to. Nothing goes to disk.

use std::{collections::BTreeMap, fmt::Write, ops::Range};

use bytes::{Bytes, BytesMut};
use tokio::{sync::watch, task::JoinHandle};

use super::*;

/// The length of a piece where godl decides, and at least so much else.
const PIECE: f64 = 6.0;
/// Further apart than this, keyframes are of no use.
const MOST_APART: f64 = 30.0;
/// ffprobe is told of each on its command line.
const MOST_PIECES: f64 = 2000.0;
const INDEX_TIMEOUT: Duration = Duration::from_secs(15);
/// How far ffmpeg goes ahead of the viewer.
const AHEAD: usize = 8;
const AHEAD_BYTES: usize = 48 << 20;
const BEHIND: usize = 2;
/// After so long without a question, the viewer has gone, or has paused:
/// going on then takes a new ffmpeg, and until then others can have it.
const IDLE: Duration = Duration::from_secs(30);
/// How far into ffmpeg's way it's still worth waiting for it.
const SOON: usize = 4;
/// A box of an MP4 is never larger.
const MAX_BOX: usize = 1 << 30;

/// The forms of one session's film that were asked for.
#[derive(Default)]
pub(super) struct Films {
    /// Where its keyframes are; `None` if they can't be cut at.
    cuts: OnceCell<Option<Vec<f64>>>,
    all: Mutex<Vec<Arc<Film>>>,
}

impl Films {
    pub(super) fn stop(&self) {
        self.all.lock().unwrap().iter().for_each(|f| f.stop());
    }

    fn get(&self, how: How) -> Option<Arc<Film>> {
        self.all.lock().unwrap().iter().find(|f| f.how == how).cloned()
    }
}

/// Which language, and whether the picture is converted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct How {
    audio: usize,
    convert: bool,
}

#[derive(Debug, PartialEq)]
enum What {
    List,
    Start,
    Piece(usize),
}

/// "film-0.m3u8", "film-1c-start.mp4", "film-1c-27.m4s".
#[derive(Debug, PartialEq)]
pub(super) struct Name(How, What);

impl Name {
    pub(super) fn read(name: &str) -> Option<Self> {
        let number = |s: &str| s.parse::<usize>().ok().filter(|_| s.bytes().all(|b| b.is_ascii_digit()));
        let (stem, ext) = name.strip_prefix("film-")?.split_once('.')?;
        let (how, piece) = stem.split_once('-').map_or((stem, None), |(h, p)| (h, Some(p)));
        let (audio, convert) = how.strip_suffix('c').map_or((how, false), |a| (a, true));
        let what = match (piece, ext) {
            (None, "m3u8") => What::List,
            (Some("start"), "mp4") => What::Start,
            (Some(n), "m4s") => What::Piece(number(n)?),
            _ => return None,
        };
        Some(Self(How { audio: number(audio)?, convert }, what))
    }
}

impl std::fmt::Display for How {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "film-{}{}", self.audio, if self.convert { "c" } else { "" })
    }
}

struct Film {
    how: How,
    /// Where each piece begins, in seconds.
    cuts: Vec<f64>,
    length: f64,
    now: Mutex<Now>,
    /// Goes up whenever `now` has changed.
    news: watch::Sender<u64>,
    starting: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Now {
    start: Option<Bytes>,
    pieces: BTreeMap<usize, Bytes>,
    run: Option<Run>,
    runs: u64,
    /// The last piece asked for, and when.
    wanted: usize,
    asked: Option<Instant>,
}

/// An ffmpeg at work, which ends with this.
struct Run {
    id: u64,
    first: usize,
    /// The piece it's at.
    at: usize,
    /// It has come to its end, or why it couldn't.
    over: Option<Result<(), String>>,
    task: JoinHandle<()>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Makes ready what the page is to play, and says where it is.
pub(super) async fn make(State(p): This, Path(id): Path<String>, Query(q): Params) -> Reply {
    let s = p.session(&id)?;
    if s.src.channel.is_some() || s.info.duration <= 0.0 {
        return Err(anyhow!("this can only be played in another app")).or_status(StatusCode::NOT_IMPLEMENTED);
    }
    let copies = s.info.video.as_ref().is_none_or(|v| ["h264", "hevc"].contains(&v.codec.as_str()));
    let mut convert = s.info.video.is_some() && (!copies || q.contains_key("convert"));
    let mut cuts = None;
    if s.info.video.is_some() && !convert {
        cuts = s.films.cuts.get_or_init(|| p.keyframes(&s)).await.clone();
        convert = cuts.is_none();
    }
    if convert && !p.converts() {
        return Err(anyhow!("godl can’t convert video on a phone")).or_status(StatusCode::NOT_IMPLEMENTED);
    }
    let how = How { audio: number(&q, "audio"), convert };
    {
        let mut all = s.films.all.lock().unwrap();
        // Only one is watched.
        all.iter().filter(|f| f.how != how).for_each(|f| f.stop());
        if !all.iter().any(|f| f.how == how) {
            let cuts = cuts.unwrap_or_else(|| even(s.info.duration));
            all.push(Arc::new(Film {
                how,
                cuts,
                length: s.info.duration,
                now: Default::default(),
                news: Default::default(),
                starting: Default::default(),
            }));
        }
    }
    let token = random_token();
    p.open.lock().unwrap().links.insert(token.clone(), (Instant::now(), id));
    // By a link of its own: iOS asks for the pieces outside of the page, and
    // doesn't always send the login along.
    Ok(json(serde_json::json!({ "url": format!("{}{token}/{how}.m3u8", crate::webui::LINK_PREFIX), "converted": convert })))
}

/// Pieces as long as each other, the last a little longer.
fn even(length: f64) -> Vec<f64> {
    let n = (length / PIECE).floor().max(1.0) as usize;
    (0..n).map(|i| i as f64 * PIECE).collect()
}

/// Reads what [`media::keyframes_args`] asked for.
fn cuts(said: &str, length: f64) -> Option<Vec<f64>> {
    let mut all: Vec<f64> = vec![];
    for line in said.lines() {
        let (at, flags) = line.split_once(',')?;
        let at: f64 = at.parse().ok()?;
        if !flags.starts_with('K') {
            return None;
        }
        if all.last().is_none_or(|last| at > last + 0.1) {
            all.push(at);
        }
    }
    // One whose clock doesn't begin at 0 would be wound to the wrong place.
    let begins = all.first().is_some_and(|f| (0.0..0.5).contains(f));
    let last = all.last().copied().unwrap_or(length);
    let near = all.windows(2).all(|w| w[1] - w[0] <= MOST_APART) && length - last <= MOST_APART;
    if all.len() > 1 && length - last < 1.0 {
        all.pop();
    }
    (begins && near).then_some(all)
}

impl Player {
    async fn keyframes(&self, s: &Session) -> Option<Vec<f64>> {
        let length = s.info.duration;
        let step = (length / MOST_PIECES).max(PIECE).ceil();
        let times = (0..(length / step).ceil() as usize).map(|i| i as f64 * step);
        let find = async {
            let args = media::keyframes_args(self.input(s).await.ok()?, times);
            let out = media::run(&self.tool("ffprobe").await.ok()?, args).await.ok()?;
            cuts(&String::from_utf8_lossy(&out), length)
        };
        timeout(INDEX_TIMEOUT, find).await.ok().flatten()
    }

    pub(super) async fn film_part(self: &Arc<Self>, s: &Arc<Session>, Name(how, what): Name) -> Reply {
        let film = s.films.get(how).context("no such film").or_status(StatusCode::NOT_FOUND)?;
        let (kind, data) = match what {
            What::List => (live::HLS, film.list().into()),
            What::Start => ("video/mp4", film.part(self, s, None).await?),
            What::Piece(n) if n < film.cuts.len() => ("video/iso.segment", film.part(self, s, Some(n)).await?),
            What::Piece(_) => return Err(anyhow!("no such piece")).or_status(StatusCode::NOT_FOUND),
        };
        Ok(([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-store")], data).into_response())
    }
}

/// What to do about a piece that isn't there.
enum Next {
    Wait,
    Start(usize),
}

impl Film {
    fn piece(&self, n: usize) -> Range<f64> {
        self.cuts[n]..self.cuts.get(n + 1).copied().unwrap_or(self.length)
    }

    fn list(&self) -> String {
        let lengths: Vec<f64> = (0..self.cuts.len()).map(|n| self.piece(n)).map(|p| (p.end - p.start).max(0.1)).collect();
        let most = lengths.iter().fold(1.0, |a: f64, b| a.max(*b)).ceil();
        let mut out = format!(
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{most}\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-MAP:URI=\"{}-start.mp4\"\n",
            self.how
        );
        for (n, length) in lengths.iter().enumerate() {
            let _ = writeln!(out, "#EXTINF:{length:.5},\n{}-{n}.m4s", self.how);
        }
        out + "#EXT-X-ENDLIST\n"
    }

    fn now(&self) -> std::sync::MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn told(&self) {
        self.news.send_modify(|n| *n += 1);
    }

    fn stop(&self) {
        {
            let mut now = self.now();
            now.run = None;
            now.pieces.clear();
        }
        self.told();
    }

    /// A piece, or what comes before all of them.
    async fn part(self: &Arc<Self>, p: &Arc<Player>, s: &Arc<Session>, piece: Option<usize>) -> Reply<Bytes> {
        let mut news = self.news.subscribe();
        let mut mine = None;
        let until = tokio::time::Instant::now() + PROBE_TIMEOUT;
        self.asked(piece);
        self.told();
        loop {
            let one = self.starting.lock().await;
            news.borrow_and_update();
            match self.look(piece, &mut mine)? {
                Ok(data) => return Ok(data),
                Err(Next::Start(n)) => {
                    // The one before gives its slots back first.
                    self.now().run = None;
                    mine = Some(self.start(p, s, n).await?);
                }
                Err(Next::Wait) => {}
            }
            drop(one);
            if tokio::time::timeout_at(until, news.changed()).await.is_err() {
                return Err(anyhow!("it took too long to get there")).or_status(StatusCode::GATEWAY_TIMEOUT);
            }
        }
    }

    fn asked(&self, piece: Option<usize>) {
        let mut now = self.now();
        now.asked = Some(Instant::now());
        now.wanted = piece.unwrap_or(now.wanted);
    }

    fn look(&self, piece: Option<usize>, mine: &mut Option<u64>) -> Reply<Result<Bytes, Next>> {
        let mut now = self.now();
        if let Some(data) = piece.map_or(now.start.as_ref(), |n| now.pieces.get(&n)) {
            return Ok(Ok(data.clone()));
        }
        let n = piece.unwrap_or(now.wanted);
        let gone = |why: &'static str| Err(anyhow!(why)).or_status(StatusCode::GONE);
        match &now.run {
            None if mine.is_some() => gone("it was closed"),
            None => Ok(Err(Next::Start(n))),
            // The viewer has gone somewhere else since.
            Some(r) if mine.is_some_and(|m| m != r.id) => gone("this isn’t wanted any more"),
            Some(Run { over: Some(Err(why)), .. }) => {
                let e = anyhow!("ffmpeg couldn't read this: {why}");
                now.run = None;
                Err(e).or_status(StatusCode::BAD_GATEWAY)
            }
            Some(r) if r.over.is_some() && n >= r.at => Err(anyhow!("the film ends before this")).or_status(StatusCode::NOT_FOUND),
            Some(r) if piece.is_none() || (r.at..=r.at + SOON).contains(&n) => {
                *mine = Some(r.id);
                Ok(Err(Next::Wait))
            }
            Some(_) => Ok(Err(Next::Start(n))),
        }
    }

    /// Has ffmpeg begin at a piece.
    async fn start(self: &Arc<Self>, p: &Arc<Player>, s: &Arc<Session>, n: usize) -> Reply<u64> {
        let converting = if self.how.convert { Some(p.may_convert(s).await?) } else { None };
        let every = (self.how.convert || s.info.video.is_none()).then_some(PIECE);
        let args = media::film_args(p.input(s).await?, &s.info, self.how.audio, self.cuts[n], every);
        let (mut child, out, slot) = p.spawn(args, None).await?;
        let errors = tokio::spawn(tail(child.stderr.take().expect("piped")));
        let film = self.clone();
        let mut now = self.now();
        now.runs += 1;
        let id = now.runs;
        now.pieces.clear();
        let task = tokio::spawn(async move {
            let done = film.fill(id, n, out).await;
            drop((child, slot, converting));
            let over = match done {
                Ok(true) => Ok(()),
                Ok(false) => Err(media::last_line(&errors.await.unwrap_or_default())),
                Err(e) => Err(format!("{e:#}")),
            };
            film.ended(id, over);
            film.told();
            while !film.is_idle() {
                film.rest().await;
            }
            // This ends itself with it.
            film.forget(id);
        });
        now.run = Some(Run { id, first: n, at: n, over: None, task });
        Ok(id)
    }

    fn ended(&self, id: u64, over: Result<(), String>) {
        if let Some(r) = self.now().run.as_mut().filter(|r| r.id == id) {
            r.over = Some(over);
        }
    }

    fn forget(&self, id: u64) {
        let mut now = self.now();
        if now.run.as_ref().is_some_and(|r| r.id == id) {
            now.pieces.clear();
            now.run = None;
        }
    }

    fn is_idle(&self) -> bool {
        self.now().asked.is_none_or(|t| t.elapsed() >= IDLE)
    }

    /// Until something is asked for, or a while has passed.
    async fn rest(&self) {
        let mut news = self.news.subscribe();
        let _ = timeout(IDLE / 6, news.changed()).await;
    }

    /// Cuts what ffmpeg writes into pieces, from the one at `first`. Says
    /// whether there was anything.
    async fn fill(&self, id: u64, first: usize, mut out: ChildStdout) -> Result<bool> {
        let mut buf = BytesMut::with_capacity(256 << 10);
        let mut start = BytesMut::new();
        let mut cutter = Cutter { cuts: &self.cuts, first, tracks: vec![], shift: None };
        let (mut at, mut piece) = (first, BytesMut::new());
        let mut any = false;
        loop {
            while let Some(size) = whole(&buf)? {
                let mut one = buf.split_to(size);
                match &one[4..8] {
                    b"ftyp" => start.extend_from_slice(&one),
                    b"moov" => {
                        cutter.tracks = tracks(&one);
                        start.extend_from_slice(&one);
                        self.now().start.get_or_insert_with(|| start.split().freeze());
                        self.told();
                    }
                    b"moof" => {
                        let n = cutter.place(&mut one).max(at);
                        if n > at && !piece.is_empty() {
                            self.keep(id, at, piece.split().freeze()).await?;
                        }
                        at = n;
                        any = true;
                        piece.extend_from_slice(&one);
                    }
                    b"mdat" => piece.extend_from_slice(&one),
                    _ => {}
                }
            }
            buf.reserve(256 << 10);
            if out.read_buf(&mut buf).await? == 0 {
                break;
            }
        }
        if !piece.is_empty() {
            self.keep(id, at, piece.freeze()).await?;
        }
        Ok(any)
    }

    /// Hands a piece over, and waits while there are enough.
    async fn keep(&self, id: u64, n: usize, data: Bytes) -> Result<()> {
        {
            let mut now = self.now();
            match &mut now.run {
                Some(r) if r.id == id => r.at = n + 1,
                _ => bail!("it was stopped"),
            }
            now.pieces.insert(n, data);
        }
        self.told();
        loop {
            let mut news = self.news.subscribe();
            if !self.is_enough() {
                return Ok(());
            }
            if timeout(IDLE / 6, news.changed()).await.is_err() && self.is_idle() {
                bail!("nobody is watching");
            }
        }
    }

    /// Whether there's enough ahead of the viewer. What's far behind goes.
    fn is_enough(&self) -> bool {
        let mut now = self.now();
        let old = now.wanted.saturating_sub(BEHIND);
        now.pieces.retain(|k, _| *k >= old);
        let from = now.run.as_ref().map_or(0, |r| r.first).max(now.wanted + 1);
        let ahead: Vec<usize> = now.pieces.range(from..).map(|(_, d)| d.len()).collect();
        ahead.len() >= AHEAD || ahead.iter().sum::<usize>() >= AHEAD_BYTES
    }
}

// ---------- just enough of MP4 ----------

/// The size of the box at the front, once all of it is there.
fn whole(buf: &[u8]) -> Result<Option<usize>> {
    if buf.len() < 8 {
        return Ok(None);
    }
    let size = match u32_at(buf, 0) {
        1 if buf.len() < 16 => return Ok(None),
        1 => u64::from_be_bytes(buf[8..16].try_into().expect("eight")) as usize,
        n => n as usize,
    };
    if !(8..=MAX_BOX).contains(&size) {
        bail!("ffmpeg wrote something else than an MP4");
    }
    Ok((buf.len() >= size).then_some(size))
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |b| u32::from_be_bytes(b.try_into().expect("four")))
}

/// The boxes in one: each one's kind, and where what's in it is.
fn boxes(b: &[u8], within: Range<usize>) -> Vec<([u8; 4], Range<usize>)> {
    let (mut all, mut at) = (vec![], within.start);
    while at + 8 <= within.end {
        let size = u32_at(b, at) as usize;
        if size < 8 || at + size > within.end {
            break;
        }
        all.push((b[at + 4..at + 8].try_into().expect("four"), at + 8..at + size));
        at += size;
    }
    all
}

fn child(b: &[u8], within: &Range<usize>, kind: &[u8; 4]) -> Option<Range<usize>> {
    boxes(b, within.clone()).into_iter().find(|(k, _)| k == kind).map(|(_, r)| r)
}

#[derive(Debug, PartialEq)]
struct Track {
    id: u32,
    /// How many of its units are a second.
    scale: f64,
    video: bool,
}

fn tracks(moov: &[u8]) -> Vec<Track> {
    let one = |trak: Range<usize>| {
        let wide = |r: &Range<usize>| moov.get(r.start) == Some(&1);
        let tkhd = child(moov, &trak, b"tkhd")?;
        let mdia = child(moov, &trak, b"mdia")?;
        let mdhd = child(moov, &mdia, b"mdhd")?;
        let hdlr = child(moov, &mdia, b"hdlr")?;
        Some(Track {
            id: u32_at(moov, tkhd.start + if wide(&tkhd) { 20 } else { 12 }),
            scale: u32_at(moov, mdhd.start + if wide(&mdhd) { 20 } else { 12 }).max(1).into(),
            video: moov.get(hdlr.start + 8..hdlr.start + 12) == Some(b"vide"),
        })
    };
    boxes(moov, 8..moov.len()).into_iter().filter(|(k, _)| k == b"trak").filter_map(|(_, r)| one(r)).collect()
}

/// Tells which piece each fragment belongs to, and puts it at its place in
/// the film: each ffmpeg begins at 0.
struct Cutter<'a> {
    cuts: &'a [f64],
    first: usize,
    tracks: Vec<Track>,
    /// By how many seconds what this ffmpeg writes is too early.
    shift: Option<f64>,
}

impl Cutter<'_> {
    fn place(&mut self, moof: &mut [u8]) -> usize {
        let mut times = vec![];
        let mut starts: Option<f64> = None;
        let picture = self.tracks.iter().any(|t| t.video);
        for (_, traf) in boxes(moof, 8..moof.len()).into_iter().filter(|(k, _)| k == b"traf") {
            let (Some(tfhd), Some(tfdt)) = (child(moof, &traf, b"tfhd"), child(moof, &traf, b"tfdt")) else { continue };
            let id = u32_at(moof, tfhd.start + 4);
            let Some(track) = self.tracks.iter().find(|t| t.id == id) else { continue };
            let (at, wide) = (tfdt.start + 4, moof[tfdt.start] == 1);
            let time = if wide { u64::from(u32_at(moof, at)) << 32 | u64::from(u32_at(moof, at + 4)) } else { u32_at(moof, at).into() };
            times.push((at..at + if wide { 8 } else { 4 }, time, track.scale));
            if track.video == picture {
                let late = child(moof, &traf, b"trun").map_or(0, |r| first_late(moof, r));
                starts.get_or_insert((time as f64 + f64::from(late)) / track.scale);
            }
        }
        let starts = starts.unwrap_or(0.0);
        // Converted sound begins a moment before the picture, and nothing can
        // be before 0.
        let earliest = times.iter().map(|(_, time, scale)| *time as f64 / scale).fold(f64::MAX, f64::min);
        let shift = *self.shift.get_or_insert((self.cuts[self.first] - starts).max(-earliest));
        for (at, time, scale) in times {
            let time = ((time as f64 + shift * scale).round().max(0.0) as u64).to_be_bytes();
            let n = at.len();
            if let Some(to) = moof.get_mut(at) {
                to.copy_from_slice(&time[8 - n..]);
            }
        }
        // The first frame after a cut may be a little before what was
        // worked out for it.
        self.cuts.partition_point(|c| *c <= starts + shift + 0.05).saturating_sub(1)
    }
}

/// By how much the first sample of a run is shown after it's decoded.
fn first_late(b: &[u8], trun: Range<usize>) -> i32 {
    let flags = u32_at(b, trun.start) & 0xff_ffff;
    let has = |f: u32| if flags & f != 0 { 4 } else { 0 };
    if flags & 0x800 == 0 {
        return 0;
    }
    u32_at(b, trun.start + 8 + has(0x1) + has(0x4) + has(0x100) + has(0x200) + has(0x400)) as i32
}

/// An MP4 as ffmpeg writes it, with a picture (1000 to the second) and sound
/// (100 to the second), and a fragment beginning at each of these seconds.
#[cfg(test)]
pub(super) fn made_up(fragments: &[f64]) -> Vec<u8> {
    let a_box = |kind: &[u8], parts: &[&[u8]]| {
        let data = parts.concat();
        [&(data.len() as u32 + 8).to_be_bytes(), kind, &data].concat()
    };
    let n = |n: u32| n.to_be_bytes();
    let trak = |id: u32, scale: u32, kind: &[u8]| {
        let mdhd = a_box(b"mdhd", &[&[0; 12], &n(scale), &[0; 8]]);
        let mdia = a_box(b"mdia", &[&mdhd, &a_box(b"hdlr", &[&[0; 8], kind, &[0; 12]])]);
        a_box(b"trak", &[&a_box(b"tkhd", &[&[0; 12], &n(id), &[0; 60]]), &mdia])
    };
    let traf = |id: u32, time: u64| {
        let tfdt = a_box(b"tfdt", &[&n(1 << 24), &time.to_be_bytes()]);
        let trun = a_box(b"trun", &[&n(1 << 24 | 0xf01), &n(1), &[0; 16], &n(0)]);
        a_box(b"traf", &[&a_box(b"tfhd", &[&n(0), &n(id)]), &tfdt, &trun])
    };
    let moov = a_box(b"moov", &[&trak(1, 1000, b"vide"), &trak(2, 100, b"soun")]);
    let mut out = [a_box(b"ftyp", &[b"isom\0\0\0\0"]), moov].concat();
    for f in fragments {
        // The sound begins a little before the picture.
        out.extend(a_box(b"moof", &[&traf(1, (f * 1000.0) as u64 + 20), &traf(2, (f * 100.0) as u64)]));
        out.extend(a_box(b"mdat", &[format!("from {f}").as_bytes()]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_only_what_there_is() {
        let how = |audio, convert| How { audio, convert };
        for (name, want) in [
            ("film-0.m3u8", Some(Name(how(0, false), What::List))),
            ("film-12c-start.mp4", Some(Name(how(12, true), What::Start))),
            ("film-1-27.m4s", Some(Name(how(1, false), What::Piece(27)))),
            ("film-1-+2.m4s", None),
            ("film-.m3u8", None),
            ("film-0-../a.m4s", None),
            ("film-0-3.mp4", None),
            ("a b.mp4", None),
        ] {
            assert_eq!(Name::read(name), want, "{name}");
        }
        assert_eq!(how(2, true).to_string() + ".m3u8", "film-2c.m3u8");
    }

    #[test]
    fn where_to_cut() {
        assert_eq!(even(20.0), [0.0, 6.0, 12.0]);
        assert_eq!(even(3.0), [0.0]);
        let said = "0.000000,K__\n5.005000,K__\n5.005000,K__\n17.100000,K__\n29.900000,K__\n";
        assert_eq!(cuts(said, 30.0).unwrap(), [0.0, 5.005, 17.1]);
        assert_eq!(cuts(said, 90.0), None, "too far apart");
        assert_eq!(cuts("1.400000,K__\n", 5.0), None, "a clock of its own");
        assert_eq!(cuts("0.000000,___\n", 5.0), None);
        assert_eq!(cuts("N/A,K__\n", 5.0), None);
        assert_eq!(cuts("", 5.0), None);
    }

    #[test]
    fn puts_everything_in_its_place() {
        let film = made_up(&[0.0, 2.0, 6.0, 8.0]);
        let all: Vec<_> = boxes(&film, 0..film.len()).into_iter().map(|(k, r)| (k, r.start - 8..r.end)).collect();
        let moov = &film[all[1].1.clone()];
        let track = |id, scale, video| Track { id, scale, video };
        assert_eq!(tracks(moov), [track(1, 1000.0, true), track(2, 100.0, false)]);
        let cuts = [0.0, 6.0, 12.0, 18.0];
        let place = |first| {
            let mut cutter = Cutter { cuts: &cuts, first, tracks: tracks(moov), shift: None };
            let mut times = vec![];
            for (_, at) in all.iter().filter(|(k, _)| k == b"moof") {
                let mut moof = film[at.clone()].to_vec();
                let n = cutter.place(&mut moof);
                let traf = child(&moof, &(8..moof.len()), b"traf").unwrap();
                let tfdt = child(&moof, &traf, b"tfdt").unwrap();
                times.push((n, u32_at(&moof, tfdt.start + 8)));
            }
            times
        };
        assert_eq!(place(0), [(0, 20), (0, 2020), (1, 6020), (1, 8020)], "nothing is before 0");
        assert_eq!(place(1), [(1, 6000), (1, 8000), (2, 12000), (2, 14000)]);
    }

    #[test]
    fn not_an_mp4() {
        assert!(whole(b"\0\0\0\x02ftypisom0000000").is_err());
        assert_eq!(whole(b"\0\0\0\x20ftypisom0000000").unwrap(), None);
        assert_eq!(whole(b"\0\0\0\x10ftypisom0000000").unwrap(), Some(16));
        assert!(tracks(b"\0\0\0\x10moov\0\0\0\xfftrak").is_empty());
    }
}
