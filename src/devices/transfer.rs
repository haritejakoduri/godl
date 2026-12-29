//! Handing files and links over, and taking them. What's for a device that
//! isn't there waits for it. What was cut off goes on where it was, and
//! only counts as here once it adds up to what was sent.

use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use super::{
    Devices, Link,
    identity::Print,
    said,
    wire::{self, Line, QUIET, Say},
};
use crate::{disk, downloader::SIDECAR_SUFFIX, paths};

const CHUNK: usize = 256 << 10;
/// For going over what's there already, of a large file on a slow disk.
const TO_ADD_UP: Duration = Duration::from_secs(900);
const MOST_FILES: usize = 100_000;
/// How many that are over stay in the list.
const KEPT: usize = 60;
/// What was begun and never went on is cleared away after this.
const GIVEN_UP: i64 = 7 * 24 * 3600;
const RETRY: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Waiting,
    Active,
    Done,
    Failed,
    Stopped,
}

/// One thing on its way, or that was: a file, a folder or a link.
#[derive(Clone, Serialize, Deserialize)]
pub struct Move {
    pub id: String,
    /// The other device.
    pub device: String,
    /// From here, or to here.
    pub out: bool,
    pub name: String,
    /// What's sent, or where it came to be.
    path: String,
    pub folder: bool,
    /// Only here to be sent.
    temp: bool,
    pub link: Option<Link>,
    pub state: State,
    pub why: String,
    pub count: usize,
    pub total: u64,
    pub done: u64,
    /// When it was last something else than now, in Unix time.
    pub at: i64,
    #[serde(skip)]
    cut: CancellationToken,
    #[serde(skip)]
    speed: Speed,
}

#[derive(Clone, Default)]
struct Speed {
    since: Option<Instant>,
    bytes: u64,
    rate: f64,
}

impl Speed {
    fn add(&mut self, n: u64) {
        let since = *self.since.get_or_insert_with(Instant::now);
        self.bytes += n;
        let s = since.elapsed().as_secs_f64();
        if s >= 0.5 {
            let now = self.bytes as f64 / s;
            self.rate = if self.rate == 0.0 { now } else { self.rate * 0.6 + now * 0.4 };
            (self.since, self.bytes) = (Some(Instant::now()), 0);
        }
    }
}

#[derive(Debug, Serialize)]
pub struct MoveView {
    pub id: String,
    pub device: String,
    pub out: bool,
    pub name: String,
    pub link: bool,
    pub folder: bool,
    pub count: usize,
    pub state: State,
    pub why: String,
    pub total: u64,
    pub done: u64,
    pub speed: f64,
    pub at: i64,
}

impl Move {
    fn new(id: String, device: String, out: bool, name: String) -> Self {
        Self {
            id,
            device,
            out,
            name,
            path: String::new(),
            folder: false,
            temp: false,
            link: None,
            state: State::Waiting,
            why: String::new(),
            count: 1,
            total: 0,
            done: 0,
            at: now(),
            cut: Default::default(),
            speed: Default::default(),
        }
    }

    pub fn view(&self) -> MoveView {
        MoveView {
            id: self.id.clone(),
            device: self.device.clone(),
            out: self.out,
            name: self.name.clone(),
            link: self.link.is_some(),
            folder: self.folder,
            count: self.count,
            state: self.state,
            why: self.why.clone(),
            total: self.total,
            done: self.done,
            speed: if self.state == State::Active { self.speed.rate } else { 0.0 },
            at: self.at,
        }
    }

    fn over(&self) -> bool {
        !matches!(self.state, State::Waiting | State::Active)
    }
}

fn now() -> i64 {
    chrono::Local::now().timestamp()
}

pub fn load(db: &Connection) -> Result<Vec<Move>> {
    let mut q = db.prepare("SELECT data FROM device_moves ORDER BY at, rowid")?;
    let rows = q.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut all: Vec<Move> = rows.iter().filter_map(|r| serde_json::from_str(r).ok()).collect();
    all.iter_mut().filter(|m| m.state == State::Active).for_each(|m| m.state = State::Waiting);
    Ok(all)
}

/// Who's handing something over, so that a new connection takes the place
/// of one that was cut without this side having noticed.
#[derive(Default)]
pub struct Turn {
    cut: CancellationToken,
    lock: Arc<tokio::sync::Mutex<()>>,
}

/// It can't be done, and calling again wouldn't help.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Failed(String);

fn failed(e: impl std::fmt::Display) -> anyhow::Error {
    Failed(e.to_string()).into()
}

/// A path from another device below a folder of ours. "" if there's none.
fn inside(path: &str) -> Option<PathBuf> {
    let parts: Vec<String> = path.split(['/', '\\']).filter(|p| !p.is_empty()).map(safe).collect::<Option<_>>()?;
    let all: PathBuf = parts.iter().collect();
    let plain = !parts.is_empty() && parts.len() <= 64 && all.components().all(|c| matches!(c, Component::Normal(_)));
    plain.then_some(all)
}

/// A name from another device, as one on this one: no way up or elsewhere,
/// nothing that Windows takes for a device, and not too long for a disk.
fn safe(name: &str) -> Option<String> {
    let plain: String = name.chars().filter(|c| !c.is_control()).collect();
    let mut n = paths::usable(plain.trim_end_matches([' ', '.']).trim_start()).replace(['/', '\\'], "_");
    if n.is_empty() {
        return None;
    }
    let stem = n.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = |s: &str| s.len() == 4 && (s.starts_with("COM") || s.starts_with("LPT")) && s.ends_with(|c: char| c.is_ascii_digit());
    if ["CON", "PRN", "AUX", "NUL"].contains(&&stem[..]) || numbered(&stem) {
        n.insert(0, '_');
    }
    if n.len() > 200 {
        let ext = n.rfind('.').map(|i| n[i..].to_string()).filter(|e| e.len() <= 12).unwrap_or_default();
        let mut end = 200 - ext.len();
        while !n.is_char_boundary(end) {
            end -= 1;
        }
        n = format!("{}{ext}", &n[..end]);
    }
    Some(n)
}

/// `name` in `dir`, or "name (2)" and so on if there's one.
fn free(dir: &Path, name: &str, folder: bool) -> PathBuf {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !folder => name.split_at(i),
        _ => (name, ""),
    };
    let mut to = dir.join(name);
    for n in 2.. {
        if fs::symlink_metadata(&to).is_err() {
            break;
        }
        to = dir.join(format!("{stem} ({n}){ext}"));
    }
    to
}

struct Piece {
    path: PathBuf,
    /// Below the folder, or "" for a file by itself.
    name: String,
    size: u64,
}

/// A folder's files, or the one file. Links in it aren't followed: they
/// could lead to anywhere on this machine.
fn pieces(root: &Path) -> Result<(bool, Vec<Piece>)> {
    let m = fs::symlink_metadata(root).map_err(|_| failed("It’s no longer where it was."))?;
    // What's asked for by name may be a link.
    let m = if m.is_symlink() { fs::metadata(root).map_err(failed)? } else { m };
    if !m.is_dir() {
        return Ok((false, vec![Piece { path: root.into(), name: String::new(), size: m.len() }]));
    }
    fn walk(dir: &Path, below: &str, all: &mut Vec<Piece>) -> Result<()> {
        let mut here: Vec<_> = fs::read_dir(dir).map_err(failed)?.collect::<std::io::Result<_>>().map_err(failed)?;
        here.sort_by_key(|e| e.file_name());
        for e in here {
            let (kind, name) = (e.file_type().map_err(failed)?, e.file_name().to_string_lossy().into_owned());
            let name = format!("{below}{name}");
            if kind.is_dir() {
                walk(&e.path(), &format!("{name}/"), all)?;
            } else if kind.is_file() && !name.ends_with(SIDECAR_SUFFIX) {
                if all.len() == MOST_FILES {
                    return Err(failed(format!("That’s more than {MOST_FILES} files. Put them in a ZIP first.")));
                }
                all.push(Piece { path: e.path(), name, size: e.metadata().map_err(failed)?.len() });
            }
        }
        Ok(())
    }
    let mut all = vec![];
    walk(root, "", &mut all)?;
    Ok((true, all))
}

impl Devices {
    fn save_move(&self, m: &Move) {
        let data = serde_json::to_string(m).unwrap_or_default();
        self.write("INSERT INTO device_moves VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET at=?2, data=?3", &[&m.id, &m.at, &data]);
    }

    /// Changes one and stores it.
    fn change(&self, id: &str, f: impl FnOnce(&mut Move)) -> Option<Move> {
        let m = {
            let mut i = self.inner();
            let m = i.moves.iter_mut().find(|m| m.id == id)?;
            f(m);
            m.at = now();
            m.clone()
        };
        self.save_move(&m);
        if m.over() && m.temp {
            // Failed ones may be tried again.
            if m.state != State::Failed {
                self.clear_outbox(id);
            }
        }
        Some(m)
    }

    fn step(&self, id: &str, done: u64, more: u64) {
        if let Some(m) = self.inner().moves.iter_mut().find(|m| m.id == id) {
            m.done = done;
            m.speed.add(more);
        }
    }

    fn enlist(&self, m: Move) {
        self.save_move(&m);
        let extra: Vec<String> = {
            let mut i = self.inner();
            i.moves.push(m);
            let over: Vec<_> = i.moves.iter().filter(|m| m.over()).map(|m| m.id.clone()).collect();
            over[..over.len().saturating_sub(KEPT)].to_vec()
        };
        if !extra.is_empty() {
            self.forget_moves(|m| extra.contains(&m.id));
        }
    }

    /// Takes them off the list, and clears away what's left of them.
    pub(super) fn forget_moves(&self, which: impl Fn(&Move) -> bool) {
        let gone: Vec<Move> = {
            let mut i = self.inner();
            let (gone, kept) = std::mem::take(&mut i.moves).into_iter().partition(which);
            i.moves = kept;
            gone
        };
        for m in gone {
            m.cut.cancel();
            self.write("DELETE FROM device_moves WHERE id=?", &[&m.id]);
            self.clear_after(&m);
        }
    }

    fn clear_after(&self, m: &Move) {
        if m.temp {
            self.clear_outbox(&m.id);
        }
        if !m.out
            && m.state != State::Done
            && let Ok(folder) = self.host().and_then(|h| h.folder())
        {
            let _ = disk::wait(|| fs::remove_dir_all(shop(&folder, &m.id)));
        }
    }

    /// Where the page puts what's only here to be sent.
    pub fn outbox(&self, id: &str) -> PathBuf {
        self.data_dir.join("outbox").join(id)
    }

    fn clear_outbox(&self, id: &str) {
        let _ = disk::wait(|| fs::remove_dir_all(self.outbox(id)));
    }

    /// What a daemon before this one left behind.
    pub(super) fn tidy_up(&self) {
        let old = now() - GIVEN_UP;
        self.forget_moves(|m| !m.out && !m.over() && m.at < old);
        let known: HashSet<String> = self.inner().moves.iter().map(|m| m.id.clone()).collect();
        for e in fs::read_dir(self.data_dir.join("outbox")).into_iter().flatten().flatten() {
            if !known.contains(&*e.file_name().to_string_lossy()) {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }

    // ---------- from the page ----------

    fn to(&self, device: &str) -> Result<Print> {
        let who = Print::parse(device).context("no such device")?;
        if !self.inner().devices.iter().any(|d| d.print == who) {
            bail!("no such device");
        }
        Ok(who)
    }

    pub fn new_id() -> String {
        hex::encode(rand::random::<[u8; 8]>())
    }

    /// Sends a file or folder, now or when the device is back. One that's
    /// in the outbox under `temp` is removed once it's over.
    pub fn send(&self, device: &str, path: &Path, temp: Option<String>) -> Result<String> {
        let who = self.to(device)?;
        let (folder, files) = disk::wait(|| pieces(path))?;
        let name = paths::base_name(&paths::to_string(path));
        let is_temp = temp.is_some();
        let m = Move {
            path: paths::to_string(path),
            folder,
            temp: is_temp,
            count: files.len(),
            total: files.iter().map(|f| f.size).sum(),
            ..Move::new(temp.unwrap_or_else(Self::new_id), device.into(), true, name)
        };
        let id = m.id.clone();
        self.enlist(m);
        self.wake(who);
        Ok(id)
    }

    pub fn send_link(&self, device: &str, link: Link) -> Result<String> {
        let who = self.to(device)?;
        link.check()?;
        let name = if link.title.is_empty() { link.url.clone() } else { link.title.clone() };
        let m = Move { link: Some(link), ..Move::new(Self::new_id(), device.into(), true, crate::format::truncate(&name, 200)) };
        let id = m.id.clone();
        self.enlist(m);
        self.wake(who);
        Ok(id)
    }

    /// Stops one that's on its way or waiting. One that's over goes off the
    /// list.
    pub fn stop_move(self: &Arc<Self>, id: &str) -> Result<()> {
        let m = self.inner().moves.iter().find(|m| m.id == id).cloned().context("that’s no longer in the list")?;
        if m.over() {
            self.forget_moves(|m| m.id == id);
            return Ok(());
        }
        self.change(id, |m| m.state = State::Stopped);
        m.cut.cancel();
        if m.out {
            // What's there of it is of no use.
            let (d, id) = (self.clone(), id.to_string());
            if m.done > 0 {
                tokio::spawn(async move {
                    if let Some(who) = Print::parse(&m.device)
                        && let Ok(Some(mut line)) = d.reach(who).await
                    {
                        let _ = line.say(&Say::Drop { id }).await;
                        line.close().await;
                    }
                });
            }
        }
        Ok(())
    }

    pub fn again(&self, id: &str) -> Result<()> {
        let old = self.inner().moves.iter().find(|m| m.id == id && m.out && m.over()).cloned();
        let old = old.context("that can’t be sent again")?;
        let who = self.to(&old.device)?;
        if old.temp && old.state != State::Failed {
            bail!("godl no longer has it. Send it once more");
        }
        // Over there it's over: this is another.
        let mut fresh = Move { id: Self::new_id(), state: State::Waiting, why: String::new(), done: 0, at: now(), ..old.clone() };
        fresh.cut = CancellationToken::new();
        if old.temp {
            let (from, to) = (self.outbox(&old.id), self.outbox(&fresh.id));
            disk::wait(|| fs::rename(from, &to)).context("godl no longer has it. Send it once more")?;
            fresh.path = paths::to_string(&to.join(&old.name));
        }
        self.write("DELETE FROM device_moves WHERE id=?", &[&old.id]);
        self.inner().moves.retain(|m| m.id != old.id);
        self.enlist(fresh);
        self.wake(who);
        Ok(())
    }

    // ---------- handing over ----------

    /// Sees to it that a device gets what's meant for it, for as long as
    /// it's connected and this is switched on.
    pub(super) fn look_after(self: &Arc<Self>, who: Print) {
        let (wake, cut, stop) = {
            let i = self.inner();
            let (Some(d), Some(stop)) = (i.devices.iter().find(|d| d.print == who), &i.running) else { return };
            (d.wake.clone(), d.cut.clone(), stop.clone())
        };
        let d = self.clone();
        let work = async move {
            let mut tries = 0;
            loop {
                if d.next(who).is_none() {
                    wake.notified().await;
                    tries = 0;
                } else if d.visit(who).await.is_err() {
                    tries += 1;
                    let wait = RETRY * 2u32.pow(tries.min(5) - 1);
                    let _ = timeout(wait, wake.notified()).await;
                } else {
                    tries = 0;
                }
            }
        };
        tokio::spawn(stop.run_until_cancelled_owned(async move { cut.run_until_cancelled_owned(work).await }));
    }

    fn next(&self, who: Print) -> Option<Move> {
        let id = who.to_string();
        self.inner().moves.iter().find(|m| m.out && m.state == State::Waiting && m.device == id).cloned()
    }

    /// Calls a device and says hello. `None` if it doesn't want to know us.
    async fn reach(self: &Arc<Self>, who: Print) -> Result<Option<Line>> {
        let addrs = self.inner().devices.iter().find(|d| d.print == who).map(|d| d.addrs()).context("no such device")?;
        let mut last = anyhow!("no address");
        for a in addrs {
            let mut line = match Line::call(&self.id, &a, Some(who)).await {
                Ok(l) => l,
                Err(e) => {
                    last = e;
                    continue;
                }
            };
            line.say(&Say::Hello { me: self.me() }).await?;
            return match line.hear().await? {
                Say::Hello { me } => {
                    self.met(who, me.tidy(), line.ip);
                    Ok(Some(line))
                }
                // It has proved to be the one we knew: it means it.
                Say::Stranger => {
                    let name = self.inner().devices.iter().find(|d| d.print == who).map(|d| d.me.name.clone());
                    self.drop_device(who);
                    if let (Some(name), Ok(h)) = (name, self.host()) {
                        h.tell(format!("{name} is no longer connected"), "It was removed over there.".into());
                    }
                    Ok(None)
                }
                _ => Err(anyhow!("that isn’t how godl answers")),
            };
        }
        Err(last)
    }

    async fn visit(self: &Arc<Self>, who: Print) -> Result<()> {
        let Some(mut line) = self.reach(who).await? else { return Ok(()) };
        while let Some(m) = self.next(who) {
            let begun = self.change(&m.id, |m| {
                (m.state, m.why) = (State::Active, String::new());
                m.speed = Speed::default();
                m.cut = CancellationToken::new();
            });
            let Some(m) = begun else { continue };
            let result = tokio::select! {
                r = self.hand_over(&mut line, &m) => r,
                // In the middle of something: this line is of no more use.
                _ = m.cut.cancelled() => return Ok(()),
            };
            let ended = |s: State, why: String| {
                self.change(&m.id, |m| {
                    // Stopped just now, perhaps.
                    if m.state == State::Active {
                        (m.state, m.why) = (s, why);
                    }
                })
            };
            match result {
                Ok(()) => drop(ended(State::Done, String::new())),
                Err(e) if e.is::<Failed>() => {
                    ended(State::Failed, e.to_string());
                    // Wherever that was, the next one starts afresh.
                    return Ok(());
                }
                Err(e) => {
                    ended(State::Waiting, String::new());
                    return Err(e);
                }
            }
        }
        line.close().await;
        Ok(())
    }

    async fn hand_over(&self, line: &mut Line, m: &Move) -> Result<()> {
        let id = m.id.clone();
        if let Some(l) = &m.link {
            line.say(&Say::Link { id, url: l.url.clone(), title: l.title.clone(), video: l.video }).await?;
            return match line.hear_within(TO_ADD_UP).await? {
                Say::Ok | Say::Have => Ok(()),
                Say::No { why } => Err(failed(said(&why))),
                _ => bail!("that isn’t how godl answers"),
            };
        }
        let (folder, files) = disk::wait(|| pieces(Path::new(&m.path)))?;
        let (count, size) = (files.len(), files.iter().map(|f| f.size).sum());
        self.change(&m.id, |m| (m.count, m.total) = (count, size));
        line.say(&Say::Offer { id, name: m.name.clone(), folder, count, size }).await?;
        match line.hear_within(TO_ADD_UP).await? {
            Say::Ok => {}
            Say::Have => {
                self.step(&m.id, size, 0);
                return Ok(());
            }
            Say::No { why } => return Err(failed(said(&why))),
            _ => bail!("that isn’t how godl answers"),
        }
        let mut before = 0;
        for f in &files {
            let mut tries = 0;
            while !self.hand_file(line, &m.id, f, before).await? {
                tries += 1;
                if tries == 3 {
                    return Err(failed(format!("{} never arrived as it is here.", paths::base_name(&f.name))));
                }
            }
            before += f.size;
        }
        line.say(&Say::All).await?;
        match line.hear_within(TO_ADD_UP).await? {
            Say::Ok => Ok(()),
            Say::No { why } => Err(failed(said(&why))),
            _ => bail!("that isn’t how godl answers"),
        }
    }

    /// Whether it arrived as it is. `before` is what came before it.
    async fn hand_file(&self, line: &mut Line, id: &str, f: &Piece, before: u64) -> Result<bool> {
        let mut file = disk::wait(|| fs::File::open(&f.path)).map_err(failed)?;
        line.say(&Say::File { path: f.name.clone(), size: f.size }).await?;
        let at = match line.hear_within(TO_ADD_UP).await? {
            Say::From { at } if at <= f.size => at,
            Say::No { why } => return Err(failed(said(&why))),
            _ => bail!("that isn’t how godl answers"),
        };
        let (mut sum, mut buf, mut done) = (Sha256::new(), vec![0; CHUNK], 0);
        while done < f.size {
            // Up to what's there already it's only added up.
            let end = if done < at { at } else { f.size };
            let want = buf.len().min((end - done) as usize);
            let n = disk::wait(|| file.read(&mut buf[..want])).map_err(failed)?;
            if n == 0 {
                return Err(failed("It changed while it was being sent."));
            }
            sum.update(&buf[..n]);
            done += n as u64;
            if done > at {
                let wait = if at > 0 { TO_ADD_UP } else { QUIET };
                timeout(wait, line.io.write_all(&buf[..n])).await??;
                self.step(id, before + done, n as u64);
            } else {
                self.step(id, before + done, 0);
                tokio::task::yield_now().await;
            }
        }
        line.say(&Say::Sum { sha256: hex::encode(sum.finalize()) }).await?;
        match line.hear_within(TO_ADD_UP).await? {
            Say::Ok => Ok(true),
            Say::Again => Ok(false),
            Say::No { why } => Err(failed(said(&why))),
            _ => bail!("that isn’t how godl answers"),
        }
    }

    // ---------- taking ----------

    /// All that a connected device can have from this one: its files taken,
    /// its links downloaded.
    pub(super) async fn serve(self: &Arc<Self>, mut line: Line) -> Result<()> {
        let mut turn = None;
        loop {
            match line.hear().await? {
                Say::Offer { id, name, folder, count, size } => {
                    if turn.is_none() {
                        turn = Some(self.take_turn(line.who).await);
                    }
                    let (cut, _) = turn.as_ref().expect("just taken");
                    let (d, l) = (self.clone(), &mut line);
                    let Some(r) = cut.run_until_cancelled(d.take(l, id, name, folder, count, size)).await else { return Ok(()) };
                    r?;
                }
                Say::Link { id, url, title, video } => {
                    let r = self.take_link(line.who, id, Link { url, title, video }).await;
                    let answer = r.map_or_else(|e| Say::No { why: format!("{e:#}") }, |new| if new { Say::Ok } else { Say::Have });
                    line.say(&answer).await?;
                }
                Say::Drop { id } => {
                    let device = line.who.to_string();
                    self.forget_moves(|m| m.id == id && m.device == device && !m.out && m.state != State::Done);
                }
                Say::Bye => {
                    self.drop_device(line.who);
                    return Ok(());
                }
                _ => return Ok(()),
            }
        }
    }

    async fn take_turn(&self, who: Print) -> (CancellationToken, tokio::sync::OwnedMutexGuard<()>) {
        let (cut, lock) = {
            let mut all = self.receiving.lock().unwrap_or_else(|e| e.into_inner());
            let t = all.entry(who).or_default();
            t.cut.cancel();
            t.cut = CancellationToken::new();
            (t.cut.clone(), t.lock.clone())
        };
        (cut, lock.lock_owned().await)
    }

    /// Whether it's a new one, or an error if it can't be.
    fn admit(&self, who: Print, id: &str) -> Result<Option<Move>> {
        if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("that isn’t how godl asks");
        }
        let old = self.inner().moves.iter().find(|m| m.id == id).cloned();
        if old.as_ref().is_some_and(|m| m.out || m.device != who.to_string()) {
            bail!("that isn’t yours");
        }
        Ok(old)
    }

    async fn take_link(self: &Arc<Self>, who: Print, id: String, link: Link) -> Result<bool> {
        if self.admit(who, &id)?.is_some() {
            return Ok(false);
        }
        link.check()?;
        self.host()?.link(link.clone()).await?;
        let name = if link.title.is_empty() { link.url.clone() } else { link.title.clone() };
        let name = crate::format::truncate(&name, 200);
        self.enlist(Move { link: Some(link), state: State::Done, ..Move::new(id, who.to_string(), false, name) });
        Ok(true)
    }

    async fn take(self: Arc<Self>, line: &mut Line, id: String, name: String, folder: bool, count: usize, size: u64) -> Result<()> {
        let old = match self.admit(line.who, &id) {
            Ok(o) => o,
            Err(e) => return line.say(&Say::No { why: e.to_string() }).await,
        };
        match old.as_ref().map(|m| m.state) {
            Some(State::Done) => return line.say(&Say::Have).await,
            Some(State::Failed) => {
                let why = old.map(|m| m.why).unwrap_or_default();
                return line.say(&Say::No { why }).await;
            }
            Some(State::Stopped) => return line.say(&Say::No { why: "It was stopped over there.".into() }).await,
            _ => {}
        }
        let name = safe(&name).filter(|_| count <= MOST_FILES && (folder || count == 1));
        let Some(name) = name else { return line.say(&Say::No { why: "It can’t have that name there.".into() }).await };
        let cut = CancellationToken::new();
        let fresh = |m: &mut Move| {
            (m.state, m.why, m.count, m.total) = (State::Active, String::new(), count, size);
            (m.cut, m.speed) = (cut.clone(), Speed::default());
        };
        if old.is_some() {
            self.change(&id, fresh);
        } else {
            let mut m = Move { folder, ..Move::new(id.clone(), line.who.to_string(), false, name.clone()) };
            fresh(&mut m);
            self.enlist(m);
        }
        let result = tokio::select! {
            r = self.take_all(line, &id, &name, folder, count, size) => r,
            _ = cut.cancelled() => {
                if let Some(m) = self.inner().moves.iter().find(|m| m.id == id).cloned() {
                    self.clear_after(&m);
                }
                bail!("stopped here");
            }
        };
        match result {
            Ok(to) => {
                let from = {
                    let i = self.inner();
                    i.devices.iter().find(|d| d.print == line.who).map(|d| d.me.name.clone()).unwrap_or_default()
                };
                self.change(&id, |m| (m.state, m.done, m.path) = (State::Done, size, paths::to_string(&to)));
                self.host()?.landed(&from, &to, folder, count, size);
                line.say(&Say::Ok).await
            }
            Err(e) if e.is::<Failed>() => {
                let m = self.change(&id, |m| (m.state, m.why) = (State::Failed, e.to_string()));
                if let Some(m) = m {
                    self.clear_after(&m);
                }
                line.say(&Say::No { why: e.to_string() }).await?;
                Err(e)
            }
            Err(e) => {
                self.change(&id, |m| m.state = State::Waiting);
                Err(e)
            }
        }
    }

    /// Puts it all into a folder nobody looks into, and once it's whole,
    /// where it belongs. Returns that.
    async fn take_all(&self, line: &mut Line, id: &str, name: &str, folder: bool, count: usize, size: u64) -> Result<PathBuf> {
        let into = self.host().and_then(|h| h.folder()).map_err(failed)?;
        let shop = shop(&into, id);
        let root = shop.join(name);
        disk::wait(|| fs::create_dir_all(if folder { &root } else { &shop })).map_err(failed)?;
        line.say(&Say::Ok).await?;
        let (mut before, mut had, mut last, mut files) = (0u64, HashSet::new(), None, 0);
        loop {
            let (path, len) = match line.hear_within(TO_ADD_UP).await? {
                Say::File { path, size } => (path, size),
                Say::All if files == count => break,
                _ => bail!("that isn’t how godl hands things over"),
            };
            // The same one again is one that didn't add up.
            let (to, again) = match &last {
                Some((p, to)) if *p == path => (PathBuf::clone(to), true),
                _ if !folder => (root.clone(), false),
                _ => {
                    let mut to = root.join(inside(&path).ok_or_else(|| failed("It has a file that can’t be here."))?);
                    // Two may only differ in large and small letters, or in
                    // what can't be in a name here.
                    while !had.insert(paths::to_string(&to).to_lowercase()) {
                        to.set_file_name(format!("_{}", to.file_name().unwrap_or_default().to_string_lossy()));
                    }
                    (to, false)
                }
            };
            files += usize::from(!again);
            if files > count || (!again && before.saturating_add(len) > size) {
                bail!("that’s more than was offered");
            }
            if again {
                before -= len;
            }
            self.take_file(line, id, &to, len, before).await?;
            before += len;
            last = Some((path, to));
        }
        let to = disk::wait(|| {
            let to = free(&into, name, folder);
            fs::rename(&root, &to).map(|()| to)
        })
        .map_err(failed)?;
        let _ = disk::wait(|| fs::remove_dir_all(&shop));
        Ok(to)
    }

    async fn take_file(&self, line: &mut Line, id: &str, to: &Path, len: u64, before: u64) -> Result<()> {
        let open = || -> std::io::Result<(fs::File, u64)> {
            if let Some(dir) = to.parent() {
                fs::create_dir_all(dir)?;
            }
            // Not to append: Windows doesn't let one empty a file it has open for that.
            // What's there is read first, and so it's written on from its end.
            let f = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(to)?;
            let mut have = f.metadata()?.len();
            if have > len {
                f.set_len(0)?;
                have = 0;
            }
            Ok((f, have))
        };
        let (mut f, at) = disk::wait(open).map_err(failed)?;
        line.say(&Say::From { at }).await?;
        let (mut sum, mut buf, mut done) = (Sha256::new(), vec![0; CHUNK], 0);
        while done < len {
            let there = done < at;
            let want = buf.len().min((if there { at } else { len } - done) as usize);
            let n = if there {
                disk::wait(|| f.read(&mut buf[..want])).map_err(failed)?
            } else {
                timeout(if done == at && at > 0 { TO_ADD_UP } else { QUIET }, line.io.read(&mut buf[..want])).await??
            };
            if n == 0 {
                return Err(wire::quiet().into());
            }
            sum.update(&buf[..n]);
            if !there {
                disk::wait(|| f.write_all(&buf[..n])).map_err(failed)?;
            }
            done += n as u64;
            self.step(id, before + done, if there { 0 } else { n as u64 });
        }
        let Say::Sum { sha256 } = line.hear().await? else { bail!("that isn’t how godl hands things over") };
        if hex::encode(sum.finalize()) == sha256 {
            return line.say(&Say::Ok).await;
        }
        disk::wait(|| f.set_len(0)).map_err(failed)?;
        line.say(&Say::Again).await
    }
}

/// Where something's put together before it's whole.
fn shop(into: &Path, id: &str) -> PathBuf {
    into.join(format!(".godl-{id}"))
}

#[cfg(test)]
mod names {
    use super::*;

    #[test]
    fn names_from_elsewhere_stay_inside() {
        let at = |p: &str| inside(p).map(|p| p.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"));
        for (p, want) in [
            ("a/b.txt", Some("a/b.txt")),
            ("/etc/passwd", Some("etc/passwd")),
            ("a//b", Some("a/b")),
            ("..\\..\\x", None),
            ("../x", None),
            ("a/../../x", None),
            ("a/./b", None),
            ("", None),
            ("a\0b/c", Some("ab/c")),
            ("nul.txt", Some("_nul.txt")),
            ("x/COM1", Some("x/_COM1")),
            ("end. ", Some("end")),
        ] {
            assert_eq!(at(p).as_deref(), want, "{p:?}");
        }
        assert!(cfg!(not(windows)) || inside("C:/x").is_none_or(|p| p.is_relative()));
        let long = safe(&format!("{}.mp4", "ü".repeat(300))).unwrap();
        assert!(long.len() <= 200 && long.ends_with(".mp4"));
    }

    #[test]
    fn taken_names_are_numbered() {
        let d = tempfile::tempdir().unwrap();
        let name = |n: &str, folder| paths::base_name(&paths::to_string(&free(d.path(), n, folder)));
        assert_eq!(name("a.b.mp4", false), "a.b.mp4");
        fs::write(d.path().join("a.b.mp4"), "").unwrap();
        fs::create_dir(d.path().join("Trip v1.2")).unwrap();
        assert_eq!((name("a.b.mp4", false), name("Trip v1.2", true)), ("a.b (2).mp4".into(), "Trip v1.2 (2)".into()));
    }
}
