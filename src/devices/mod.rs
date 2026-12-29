//! My other devices: each a godl of the same person's, connected once by
//! comparing a number, and from then on able to hand files and links to
//! this one, and to do nothing else here. Off until it's switched on.
//!
//! The browser button is a guest of the same kind: see [`button`].

pub mod button;
mod find;
mod identity;
mod pair;
#[cfg(test)]
mod tests;
mod transfer;
mod wire;

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::future::BoxFuture;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use tokio::{
    net::TcpListener,
    sync::{Notify, OwnedSemaphorePermit, Semaphore, oneshot},
};
use tokio_util::sync::CancellationToken;

use self::{
    button::Buttons,
    identity::{Identity, Print},
    transfer::{Move, MoveView, State},
    wire::{Line, Me, Say},
};
use crate::{httpserve::Door, paths};

/// Where a godl answers another, unless something else is there.
const PORT: u16 = 8788;
/// How long there is to say that the numbers are the same.
const TO_COMPARE: Duration = Duration::from_secs(120);
/// Heard from within this, it's nearby. Each speaks up every minute.
const NEARBY: Duration = Duration::from_secs(150);
/// Connections at once from those that haven't said who they are.
const STRANGERS: usize = 8;
const MOST_SEEN: usize = 64;
/// How often a stranger may ask, and after having been told no.
const ASK_AGAIN: Duration = Duration::from_secs(3);
const ASKED_NO: Duration = Duration::from_secs(300);

/// What the rest of godl does for this.
pub trait Host: Send + Sync + 'static {
    /// Where what's sent here goes.
    fn folder(&self) -> Result<PathBuf>;
    /// Something's here, whole: a file, or a folder of `files`.
    fn landed(&self, from: &str, path: &Path, folder: bool, files: usize, size: u64);
    /// Downloads a link that was sent here.
    fn link(&self, link: Link) -> BoxFuture<'static, Result<()>>;
    /// Tells whoever isn't looking at the page.
    fn tell(&self, title: String, text: String);
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Link {
    pub url: String,
    pub title: String,
    /// To be looked at for a video, whatever site it's on.
    pub video: bool,
}

impl Link {
    /// Refuses all but what's on the web: a path would mean a file on this
    /// machine.
    pub fn check(&self) -> Result<()> {
        if self.url.len() > 32 << 10 || !(crate::jobreq::is_web(&self.url) || self.url.starts_with("magnet:?")) {
            bail!("that isn’t a link godl can download");
        }
        Ok(())
    }
}

struct Device {
    print: Print,
    me: Me,
    /// Where it last answered, and where it was last heard from.
    addr: String,
    hint: String,
    heard: Option<Instant>,
    /// Something's waiting for it, or it's there again.
    wake: Arc<Notify>,
    /// Ends whatever it's doing here, once it's not to be connected.
    cut: CancellationToken,
}

struct Seen {
    me: Me,
    ip: IpAddr,
    at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Calling,
    /// Both show the number.
    Compare,
    /// Said yes here, and not yet over there.
    Waiting,
    Done,
    Failed,
}

struct Pairing {
    /// Which one, so that a late word isn't taken for the next.
    no: u64,
    me: Me,
    number: String,
    stage: Stage,
    why: String,
    answer: Option<oneshot::Sender<bool>>,
    /// Not before there's a number, if it's the other one that asked.
    shown: bool,
}

#[derive(Default)]
struct Inner {
    on: bool,
    name: String,
    port: u16,
    devices: Vec<Device>,
    seen: HashMap<Print, Seen>,
    pairing: Option<Pairing>,
    pairings: u64,
    /// When each address may ask again.
    refused: HashMap<IpAddr, Instant>,
    moves: Vec<Move>,
    /// Ends the listener and all that runs because of it.
    running: Option<CancellationToken>,
}

pub struct Devices {
    id: Identity,
    data_dir: PathBuf,
    db: Mutex<Connection>,
    inner: Mutex<Inner>,
    /// Someone wants to know who's there.
    look: Notify,
    /// The app has slept, and may have lost its sockets.
    woken: Notify,
    strangers: Arc<Semaphore>,
    /// What each device is handing over, by one connection at a time.
    receiving: Mutex<HashMap<Print, transfer::Turn>>,
    host: OnceLock<Arc<dyn Host>>,
    pub buttons: Buttons,
}

/// Called when the database is opened.
pub fn tables(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS devices_own (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS devices (
            id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL, os TEXT NOT NULL, addr TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS device_moves (id TEXT PRIMARY KEY, at INTEGER NOT NULL, data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS browser_buttons (
            id TEXT PRIMARY KEY, name TEXT NOT NULL, origin TEXT NOT NULL, token TEXT NOT NULL);",
    )
}

/// As the page shows it.
#[derive(Serialize)]
pub struct View {
    pub on: bool,
    pub name: String,
    pub port: u16,
    pub list: Vec<DeviceView>,
    /// Others nearby, not connected.
    pub found: Vec<DeviceView>,
    pub pairing: Option<PairingView>,
    pub moves: Vec<MoveView>,
    #[serde(flatten)]
    pub buttons: button::View,
}

#[derive(Clone, Debug, Serialize)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub os: String,
    pub near: bool,
}

#[derive(Debug, Serialize)]
pub struct PairingView {
    pub name: String,
    pub kind: String,
    pub os: String,
    pub number: String,
    pub stage: Stage,
    pub why: String,
}

impl DeviceView {
    fn of(who: Print, me: &Me, near: bool) -> Self {
        Self { id: who.to_string(), name: me.name.clone(), kind: me.kind.clone(), os: me.os.clone(), near }
    }
}

impl Devices {
    pub fn open(data_dir: &Path, db: &Path) -> Result<Arc<Self>> {
        let db = Connection::open(db)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch("PRAGMA synchronous=NORMAL;")?;
        tables(&db)?;
        let mut inner = Inner { name: own_name(), ..Default::default() };
        {
            let mut q = db.prepare("SELECT key, value FROM devices_own")?;
            for row in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
                match row? {
                    (k, v) if k == "on" => inner.on = v == "true",
                    (k, v) if k == "name" && !v.is_empty() => inner.name = v,
                    _ => {}
                }
            }
            let mut q = db.prepare("SELECT id, name, kind, os, addr FROM devices ORDER BY rowid")?;
            let read = |r: &rusqlite::Row| {
                let me = Me { name: r.get(1)?, kind: r.get(2)?, os: r.get(3)?, port: 0 };
                Ok((r.get::<_, String>(0)?, me, r.get::<_, String>(4)?))
            };
            for row in q.query_map([], read)? {
                let (id, me, addr) = row?;
                inner.devices.extend(Print::parse(&id).map(|print| Device::new(print, me, addr)));
            }
        }
        inner.moves = transfer::load(&db)?;
        Ok(Arc::new(Self {
            id: Identity::load(data_dir)?,
            data_dir: data_dir.into(),
            buttons: Buttons::load(&db)?,
            db: Mutex::new(db),
            inner: Mutex::new(inner),
            look: Notify::new(),
            woken: Notify::new(),
            strangers: Arc::new(Semaphore::new(STRANGERS)),
            receiving: Default::default(),
            host: Default::default(),
        }))
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) {
        if let Err(e) = self.db.lock().unwrap_or_else(|e| e.into_inner()).execute(sql, args) {
            crate::log!("devices: {e}");
        }
    }

    fn host(&self) -> Result<&Arc<dyn Host>> {
        self.host.get().context("godl is only just starting")
    }

    fn me(&self) -> Me {
        let i = self.inner();
        Me { name: i.name.clone(), kind: own_kind().into(), os: own_os().into(), port: i.port }
    }

    /// Goes by what was last chosen.
    pub async fn start(self: &Arc<Self>, host: Arc<dyn Host>) {
        let _ = self.host.set(host);
        crate::disk::wait(|| self.tidy_up());
        let on = self.inner().on;
        if on && let Err(e) = self.switch(true).await {
            crate::log!("devices: {e:#}");
        }
    }

    /// Ends all of it, for now.
    pub fn stop(&self) {
        let mut i = self.inner();
        if let Some(r) = i.running.take() {
            r.cancel();
        }
        (i.port, i.pairing) = (0, None);
    }

    pub async fn switch(self: &Arc<Self>, on: bool) -> Result<()> {
        let running = self.inner().running.is_some();
        if !on {
            self.stop();
        } else if !running {
            self.listen().await?;
        }
        self.inner().on = on;
        self.keep("on", if on { "true" } else { "false" });
        Ok(())
    }

    async fn listen(self: &Arc<Self>) -> Result<()> {
        let l = match TcpListener::bind(("0.0.0.0", if cfg!(test) { 0 } else { PORT })).await {
            Err(_) => TcpListener::bind("0.0.0.0:0").await,
            l => l,
        };
        let l = l.context("listening for my other devices")?;
        let tls = self.id.server()?;
        let stop = CancellationToken::new();
        let all: Vec<_> = {
            let mut i = self.inner();
            if i.running.is_some() {
                return Ok(());
            }
            (i.port, i.running) = (l.local_addr()?.port(), Some(stop.clone()));
            i.devices.iter().map(|d| d.print).collect()
        };
        let d = self.clone();
        let (door, accepting) = (Door::new(l)?, stop.clone());
        tokio::spawn(stop.clone().run_until_cancelled_owned(async move { d.accept(door, tls, accepting).await }));
        if !cfg!(test) {
            tokio::spawn(stop.run_until_cancelled_owned(find::run(self.clone())));
        }
        all.into_iter().for_each(|p| self.look_after(p));
        Ok(())
    }

    fn keep(&self, key: &str, value: &str) {
        self.write("INSERT INTO devices_own VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=?2", &[&key, &value]);
    }

    /// What the others call this one.
    pub fn rename(&self, name: &str) {
        let name = (!name.trim().is_empty()).then(|| Me { name: name.into(), ..Default::default() }.tidy().name);
        self.keep("name", name.as_deref().unwrap_or_default());
        self.inner().name = name.unwrap_or_else(own_name);
        self.look.notify_one();
    }

    /// Asks the network who's there.
    pub fn look(&self) {
        self.look.notify_one();
    }

    /// Finds the others anew after the app has slept. Its [`Door`] is woken
    /// with all others.
    pub fn slept(&self) {
        self.woken.notify_one();
        for d in &self.inner().devices {
            d.wake.notify_one();
        }
    }

    fn seen(&self, who: Print, me: Me, ip: IpAddr) {
        let mut i = self.inner();
        if let Some(d) = i.devices.iter_mut().find(|d| d.print == who) {
            // Only a hint: where it last answered is tried as well.
            d.heard = Some(Instant::now());
            d.hint = SocketAddr::new(ip, me.port).to_string();
            d.wake.notify_one();
            return;
        }
        i.seen.retain(|_, s| s.at.elapsed() < NEARBY);
        if i.seen.len() < MOST_SEEN || i.seen.contains_key(&who) {
            i.seen.insert(who, Seen { me, ip, at: Instant::now() });
        }
    }

    /// It has proved to be who it is, and there.
    fn met(&self, who: Print, me: Me, ip: IpAddr) {
        let addr = SocketAddr::new(ip, me.port).to_string();
        {
            let mut i = self.inner();
            let Some(d) = i.devices.iter_mut().find(|d| d.print == who) else { return };
            d.heard = Some(Instant::now());
            if d.addr == addr && d.me == me {
                return;
            }
            (d.addr, d.me) = (addr.clone(), me.clone());
        }
        self.write("UPDATE devices SET name=?, kind=?, os=?, addr=? WHERE id=?", &[&me.name, &me.kind, &me.os, &addr, &who.to_string()]);
    }

    async fn accept(self: Arc<Self>, mut door: Door, tls: Arc<rustls::ServerConfig>, stop: CancellationToken) {
        loop {
            // No more of them than this until some have said who they are.
            let Ok(permit) = self.strangers.clone().acquire_owned().await else { return };
            let sock = door.accept().await;
            let (d, tls) = (self.clone(), tls.clone());
            tokio::spawn(stop.clone().run_until_cancelled_owned(async move {
                if let Ok(line) = Line::answer(tls, sock).await {
                    d.answer(line, permit).await;
                }
            }));
        }
    }

    async fn answer(self: Arc<Self>, mut line: Line, permit: OwnedSemaphorePermit) {
        let Ok(first) = line.hear_within(wire::HANDSHAKE).await else { return };
        let me = match first {
            Say::Pair { me, commit } => {
                let _ = self.asked(line, me.tidy(), commit, permit).await;
                return;
            }
            Say::Hello { me } => me.tidy(),
            _ => return,
        };
        let cut = self.inner().devices.iter().find(|d| d.print == line.who).map(|d| d.cut.clone());
        let Some(cut) = cut else {
            let _ = line.say(&Say::Stranger).await;
            return line.close().await;
        };
        drop(permit);
        self.met(line.who, me, line.ip);
        self.wake(line.who);
        let d = self.clone();
        cut.run_until_cancelled_owned(async move {
            if line.say(&Say::Hello { me: d.me() }).await.is_ok() {
                let _ = d.serve(line).await;
            }
        })
        .await;
    }

    fn wake(&self, who: Print) {
        if let Some(d) = self.inner().devices.iter().find(|d| d.print == who) {
            d.wake.notify_one();
        }
    }

    // ---------- connecting ----------

    fn begin(&self, me: Me, shown: bool) -> Result<(u64, oneshot::Receiver<bool>)> {
        let mut i = self.inner();
        if i.running.is_none() {
            bail!("switched off there");
        }
        if i.pairing.as_ref().is_some_and(|p| !matches!(p.stage, Stage::Done | Stage::Failed)) {
            bail!("busy with another device");
        }
        let (tx, rx) = oneshot::channel();
        i.pairings += 1;
        let no = i.pairings;
        let (number, why) = Default::default();
        i.pairing = Some(Pairing { no, me, number, stage: Stage::Calling, why, answer: Some(tx), shown });
        Ok((no, rx))
    }

    fn pairing(&self, no: u64, f: impl FnOnce(&mut Pairing)) {
        if let Some(p) = self.inner().pairing.as_mut().filter(|p| p.no == no) {
            f(p);
        }
    }

    /// Asks the device found nearby, or at an address, to be connected.
    /// Returns once there's a number to compare.
    pub async fn connect(self: &Arc<Self>, id: &str, address: &str) -> Result<()> {
        self.switch(true).await?;
        let known = Print::parse(id);
        let (addr, me) = match known {
            Some(p) => {
                let i = self.inner();
                let s = i.seen.get(&p).context("it’s no longer nearby")?;
                (SocketAddr::new(s.ip, s.me.port), s.me.clone())
            }
            None => {
                let a = address.trim().trim_start_matches("http://").trim_end_matches('/');
                let addr = match (a.parse::<SocketAddr>(), a.parse::<IpAddr>()) {
                    (Ok(a), _) => a,
                    (_, Ok(ip)) => SocketAddr::new(ip, PORT),
                    _ => bail!("type the address the other device shows, such as 192.168.1.20"),
                };
                wire::home(addr.ip())?;
                (addr, Me { name: a.into(), ..Default::default() }.tidy())
            }
        };
        let (no, answer) = self.begin(me, true)?;
        match self.call_to_pair(no, &addr.to_string(), known).await {
            Ok(line) => {
                let d = self.clone();
                tokio::spawn(async move { d.settle(no, line, answer).await });
                Ok(())
            }
            Err(e) => {
                let e = if wire::is_cut(&e) {
                    anyhow!("It doesn’t answer. Is godl open there, with “My devices” switched on?")
                } else {
                    e
                };
                self.pairing(no, |p| (p.stage, p.why) = (Stage::Failed, format!("{e:#}")));
                Err(e)
            }
        }
    }

    async fn call_to_pair(&self, no: u64, addr: &str, who: Option<Print>) -> Result<Line> {
        let mut line = Line::call(&self.id, addr, who).await?;
        let (own, part) = (self.id.print, pair::nonce());
        if line.who == own {
            bail!("That’s this device itself.");
        }
        line.say(&Say::Pair { me: self.me(), commit: pair::commit(own, line.who, &part)? }).await?;
        let (me, theirs) = match line.hear().await? {
            Say::Part { me, nonce } => (me.tidy(), nonce),
            Say::No { why } => bail!("It can’t just now: {}.", said(&why)),
            _ => bail!("That isn’t how godl answers."),
        };
        let number = pair::number(own, line.who, &part, &theirs)?;
        line.say(&Say::Reveal { nonce: part }).await?;
        self.pairing(no, |p| (p.me, p.number, p.stage) = (me, number, Stage::Compare));
        Ok(line)
    }

    /// Whether this address may ask now. Each time puts off the next.
    fn may_ask(&self, ip: IpAddr) -> bool {
        let refused = &mut self.inner().refused;
        let now = Instant::now();
        refused.retain(|_, until| *until > now);
        let until = refused.get(&ip).copied();
        refused.insert(ip, until.unwrap_or(now).max(now + ASK_AGAIN));
        until.is_none()
    }

    /// Someone asks to be connected with this one.
    async fn asked(self: &Arc<Self>, mut line: Line, me: Me, commit: String, permit: OwnedSemaphorePermit) -> Result<()> {
        let part = pair::nonce();
        let begun = if self.may_ask(line.ip) { self.begin(me.clone(), false) } else { Err(anyhow!("asked too often. Wait a little")) };
        let (no, answer) = match begun {
            Ok(b) => b,
            Err(e) => {
                line.say(&Say::No { why: e.to_string() }).await?;
                line.close().await;
                return Ok(());
            }
        };
        let number = async {
            line.say(&Say::Part { me: self.me(), nonce: part.clone() }).await?;
            let Say::Reveal { nonce } = line.hear_within(wire::HANDSHAKE).await? else { bail!("that isn’t how godl asks") };
            if pair::commit(line.who, self.id.print, &nonce)? != commit {
                bail!("it changed its mind about its part");
            }
            pair::number(line.who, self.id.print, &nonce, &part)
        };
        match number.await {
            Ok(n) => {
                drop(permit);
                self.pairing(no, |p| (p.number, p.stage, p.shown) = (n, Stage::Compare, true));
                if let Ok(h) = self.host() {
                    h.tell(format!("{} wants to connect", me.name), "Open godl and compare the number both show.".into());
                }
                self.settle(no, line, answer).await;
            }
            // Nobody has seen anything of it yet.
            Err(_) => drop(self.inner().pairing.take_if(|p| p.no == no)),
        }
        Ok(())
    }

    /// Both have the number. Connected is only who's said yes to on both.
    async fn settle(self: &Arc<Self>, no: u64, line: Line, answer: oneshot::Receiver<bool>) {
        let (who, ip) = (line.who, line.ip);
        let stop = self.inner().running.clone().unwrap_or_default();
        let (from, mut to) = tokio::io::split(line.io);
        let mut own_no = false;
        let both = async {
            let mut answer = std::pin::pin!(answer);
            // One and the same all along: what's been read of a word mustn't
            // be lost to the answer coming in between.
            let mut from = from;
            let mut there = std::pin::pin!(wire::hear_from(&mut from, TO_COMPARE));
            let (mut yes_here, mut yes_there) = (false, false);
            while !(yes_here && yes_there) {
                tokio::select! {
                    yes = &mut answer, if !yes_here => {
                        // Dropped if there's no one to say it any more.
                        let yes = yes.unwrap_or(false);
                        wire::say_to(&mut to, &Say::Same { yes }).await?;
                        if !yes {
                            own_no = true;
                            bail!("No.");
                        }
                        yes_here = true;
                        self.pairing(no, |p| p.stage = Stage::Waiting);
                    }
                    heard = &mut there, if !yes_there => match heard? {
                        Say::Same { yes: true } => yes_there = true,
                        _ => bail!("The other device said no."),
                    },
                }
            }
            Ok(())
        };
        let done = tokio::select! {
            r = tokio::time::timeout(TO_COMPARE, both) => r.unwrap_or_else(|_| Err(anyhow!("Nobody answered in time."))),
            _ = stop.cancelled() => return,
        };
        match done {
            Ok(()) => {
                let mut me = None;
                self.pairing(no, |p| {
                    p.stage = Stage::Done;
                    me = Some(p.me.clone());
                });
                // Gone if it was called off here at the last moment.
                if let Some(me) = me {
                    self.add(who, me, ip);
                }
            }
            Err(_) if own_no => {
                let mut i = self.inner();
                i.refused.insert(ip, Instant::now() + ASKED_NO);
                i.pairing.take_if(|p| p.no == no);
            }
            Err(e) => {
                let why = if wire::is_cut(&e) { "The other device is gone. Try once more.".into() } else { e.to_string() };
                self.pairing(no, |p| (p.stage, p.why) = (Stage::Failed, why));
            }
        }
        // Lets the last word arrive.
        let _ = tokio::time::timeout(wire::HANDSHAKE, tokio::io::AsyncWriteExt::shutdown(&mut to)).await;
    }

    /// What whoever looks at this device says of the number.
    pub fn same(&self, yes: bool) -> Result<()> {
        let mut i = self.inner();
        let p = i.pairing.as_mut().context("nothing is being connected")?;
        match p.stage {
            Stage::Compare => drop(p.answer.take().map(|a| a.send(yes))),
            _ if yes => {}
            // Changed their mind, or has seen how it ended.
            _ => i.pairing = None,
        }
        Ok(())
    }

    fn add(self: &Arc<Self>, who: Print, me: Me, ip: IpAddr) {
        let addr = SocketAddr::new(ip, me.port).to_string();
        self.write(
            "INSERT OR REPLACE INTO devices (id, name, kind, os, addr) VALUES (?, ?, ?, ?, ?)",
            &[&who.to_string(), &me.name, &me.kind, &me.os, &addr],
        );
        {
            let mut i = self.inner();
            i.seen.remove(&who);
            i.refused.remove(&ip);
            if let Some(old) = i.devices.iter().position(|d| d.print == who) {
                i.devices.remove(old).cut.cancel();
            }
            let mut d = Device::new(who, me, addr);
            d.heard = Some(Instant::now());
            i.devices.push(d);
        }
        self.look_after(who);
    }

    /// From here on it's a stranger. It's told so if it's there.
    pub fn remove(self: &Arc<Self>, id: &str) -> Result<()> {
        let who = Print::parse(id).context("no such device")?;
        let addrs = self.drop_device(who).context("no such device")?;
        let d = self.clone();
        tokio::spawn(async move {
            for a in addrs {
                if let Ok(mut line) = Line::call(&d.id, &a, Some(who)).await {
                    let _ = line.say(&Say::Hello { me: d.me() }).await;
                    let _ = line.hear().await;
                    let _ = line.say(&Say::Bye).await;
                    return line.close().await;
                }
            }
        });
        Ok(())
    }

    /// Ends all it's doing here, and forgets it. Returns where it was.
    fn drop_device(&self, who: Print) -> Option<Vec<String>> {
        let id = who.to_string();
        let d = {
            let mut i = self.inner();
            let n = i.devices.iter().position(|d| d.print == who)?;
            i.devices.remove(n)
        };
        d.cut.cancel();
        self.write("DELETE FROM devices WHERE id=?", &[&id]);
        self.forget_moves(|m| m.device == id);
        Some(d.addrs())
    }

    pub fn view(&self) -> View {
        let i = self.inner();
        let near = |d: &Device| i.running.is_some() && d.heard.is_some_and(|h| h.elapsed() < NEARBY);
        let nearby = i.seen.iter().filter(|(_, s)| s.at.elapsed() < NEARBY);
        let mut found: Vec<_> = nearby.map(|(p, s)| DeviceView::of(*p, &s.me, true)).collect();
        found.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        let pairing = i.pairing.as_ref().filter(|p| p.shown).map(|p| PairingView {
            name: p.me.name.clone(),
            kind: p.me.kind.clone(),
            os: p.me.os.clone(),
            number: p.number.clone(),
            stage: p.stage,
            why: p.why.clone(),
        });
        View {
            on: i.on,
            name: i.name.clone(),
            port: i.port,
            list: i.devices.iter().map(|d| DeviceView::of(d.print, &d.me, near(d))).collect(),
            found: if i.running.is_some() { found } else { vec![] },
            pairing,
            moves: i.moves.iter().map(Move::view).collect(),
            buttons: self.buttons.view(),
        }
    }

    /// Whether something's on its way in or out right now.
    pub fn busy(&self) -> bool {
        self.inner().moves.iter().any(|m| m.state == State::Active)
    }
}

impl Device {
    fn new(print: Print, me: Me, addr: String) -> Self {
        Self { print, me, addr, hint: String::new(), heard: None, wake: Default::default(), cut: Default::default() }
    }

    fn addrs(&self) -> Vec<String> {
        let mut all = vec![self.hint.clone(), self.addr.clone()];
        all.dedup();
        all.retain(|a| !a.is_empty());
        all
    }
}

/// A reason another godl gives, as it may be shown.
fn said(why: &str) -> String {
    why.chars().filter(|c| !c.is_control()).take(200).collect()
}

fn own_os() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "ios" => "iOS",
        "android" => "Android",
        "linux" => "Linux",
        os => os,
    }
}

/// What Android says of the phone.
fn prop(name: &str) -> String {
    let out = std::process::Command::new("/system/bin/getprop").arg(name).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// Whether the app for iPhone is on an iPad, which runs it too.
fn is_ipad() -> bool {
    #[cfg(target_os = "ios")]
    {
        // SAFETY: it's plain text, which the call fills in, with an end.
        unsafe {
            let mut u: libc::utsname = std::mem::zeroed();
            libc::uname(&mut u) == 0 && std::ffi::CStr::from_ptr(u.machine.as_ptr()).to_bytes().starts_with(b"iPad")
        }
    }
    #[cfg(not(target_os = "ios"))]
    false
}

fn own_kind() -> &'static str {
    static KIND: OnceLock<&str> = OnceLock::new();
    KIND.get_or_init(|| {
        if !paths::on_phone() {
            return "computer";
        }
        let tablet = if paths::on_iphone() { is_ipad() } else { prop("ro.build.characteristics").contains("tablet") };
        if tablet { "tablet" } else { "phone" }
    })
}

fn own_name() -> String {
    let name = if paths::on_iphone() {
        // iOS tells an app no more than that.
        format!("My {}", if own_kind() == "tablet" { "iPad" } else { "iPhone" })
    } else if cfg!(target_os = "android") {
        prop("ro.product.model")
    } else if cfg!(windows) {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    } else {
        let out = std::process::Command::new("hostname").output();
        out.map(|o| String::from_utf8_lossy(&o.stdout).trim().trim_end_matches(".local").to_string()).unwrap_or_default()
    };
    match &name[..] {
        "" | "localhost" => format!("My {}", if cfg!(target_os = "android") { "phone" } else { "computer" }),
        n => n.into(),
    }
}
