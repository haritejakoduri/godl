//! TV channels from the user's own provider: a playlist, or a login to a
//! server, with a programme guide if there is one. godl comes with none.
//!
//! Nothing here runs by itself. A list that has become old is read again
//! when somebody looks at it, and shown as it was until that's done.

mod db;
mod guide;
mod kept;
mod login;
mod m3u;

use std::{
    collections::HashMap,
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde::Serialize;
use tokio::{io::AsyncWriteExt, sync::Semaphore};

use self::db::{Filling, List};
pub use self::{
    db::{Shown, Span, Which},
    kept::Kept,
};
use crate::{disk, ghrelease::TempFile, httpserve::random_token, httpx};

pub const MAX_PLAYLIST: usize = 200 << 20;
const MAX_GUIDE: usize = 600 << 20;
/// How long a server may say nothing halfway.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// How old the channels and the guide may get, and how long to wait after
/// one that failed, in seconds.
const CHANNELS_LAST: i64 = 24 * 3600;
const GUIDE_LASTS: i64 = 12 * 3600;
const TRY_AGAIN: i64 = 3600;
/// How much of a guide is kept: what was just on, and two days to come.
const PAST: i64 = 4 * 3600;
const AHEAD: i64 = 48 * 3600;

const MAX_LOGO: usize = 1 << 20;
const LOGO_TIMEOUT: Duration = Duration::from_secs(20);
const LOGOS_KEPT: i64 = 5000;
/// One that couldn't be had isn't asked for again before this.
const LOGO_MISSING: i64 = 24 * 3600;

pub struct Tv {
    dir: PathBuf,
    db: OnceLock<Mutex<Connection>>,
    /// What's being read right now, "channels" or "guide", by list.
    busy: Mutex<HashMap<i64, &'static str>>,
    logos: Semaphore,
}

/// What the user fills in to add channels.
#[derive(Default)]
pub struct New {
    pub name: String,
    /// A playlist's address, or its login's server.
    pub address: String,
    pub username: String,
    pub password: String,
    /// The guide's address, if it was given.
    pub guide: String,
}

/// A list as the page is told of it.
#[derive(Serialize)]
pub struct ShownList {
    id: i64,
    name: String,
    kind: String,
    /// The server it's from, without anything that may be a secret.
    host: String,
    channels: i64,
    updated: i64,
    guide: bool,
    busy: &'static str,
    error: String,
    guide_error: String,
}

pub struct Address {
    pub name: String,
    pub url: String,
    pub headers: Vec<String>,
}

fn now() -> i64 {
    chrono::Local::now().timestamp()
}

fn web(link: &str, what: &str) -> Result<()> {
    if !url::Url::parse(link).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host()) {
        bail!("the {what} should start with https:// or http://");
    }
    Ok(())
}

fn host(address: &str) -> String {
    url::Url::parse(address).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default()
}

/// Names no more than a TV list needs in what's told about an error: an
/// address may come with a login.
fn said(e: &anyhow::Error) -> String {
    format!("{e:#}").chars().take(300).collect()
}

/// Clears a list's mark once it's been read, however that ends.
struct Busy<'a>(&'a Tv, i64);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.busy.lock().unwrap().remove(&self.1);
    }
}

impl Tv {
    pub fn new(dir: &Path) -> Arc<Self> {
        Arc::new(Self { dir: dir.into(), db: OnceLock::new(), busy: Default::default(), logos: Semaphore::new(6) })
    }

    fn path(&self) -> PathBuf {
        self.dir.join("tv.db")
    }

    /// The database, made only once somebody looks at the TV channels.
    fn db(&self) -> Result<MutexGuard<'_, Connection>> {
        if self.db.get().is_none() {
            let _ = self.db.set(Mutex::new(db::open(&self.path())?));
        }
        Ok(self.db.get().expect("just set").lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn lists(&self) -> Result<Vec<ShownList>> {
        // Without ever having had one there's no database to make.
        if self.db.get().is_none() && !self.path().exists() {
            return Ok(vec![]);
        }
        let db = self.db()?;
        let busy = self.busy.lock().unwrap().clone();
        let show = |l: List| -> Result<ShownList> {
            Ok(ShownList {
                channels: db.prepare_cached("SELECT COUNT(*) FROM tv_channel WHERE list=?")?.query_row([l.id], |r| r.get(0))?,
                busy: busy.get(&l.id).copied().unwrap_or_default(),
                host: if l.kind == "file" { String::new() } else { host(&l.address) },
                id: l.id,
                name: l.name,
                kind: l.kind,
                updated: l.updated,
                guide: l.guided > 0,
                error: l.error,
                guide_error: l.guide_error,
            })
        };
        db::lists(&db)?.into_iter().map(show).collect()
    }

    pub fn groups(&self) -> Result<Vec<(String, i64)>> {
        db::groups(&*self.db()?)
    }

    pub fn picks(&self, n: usize) -> Result<Vec<Shown>> {
        db::picks(&*self.db()?, n, now())
    }

    pub fn starred(&self) -> Result<i64> {
        Ok(self.db()?.query_row("SELECT COUNT(*) FROM tv_channel WHERE starred>0", [], |r| r.get(0))?)
    }

    pub fn channels(&self, w: &Which, skip: i64, n: i64, span: Option<Span>) -> Result<(i64, Vec<Shown>)> {
        db::channels(&*self.db()?, w, skip, n, &span.unwrap_or_else(|| Span::now(now())))
    }

    pub fn channel(&self, id: i64) -> Result<Shown> {
        db::one(&*self.db()?, id, now())
    }

    pub fn beside(&self, id: i64, w: &Which, back: bool) -> Result<Shown> {
        db::beside(&*self.db()?, id, w, back, now())
    }

    pub fn star(&self, id: i64, on: bool) -> Result<()> {
        let n = self.db()?.execute("UPDATE tv_channel SET starred=? WHERE id=?", params![if on { now() } else { 0 }, id])?;
        if n == 0 { bail!("that channel is no longer in your list") } else { Ok(()) }
    }

    /// Notes that a channel is being watched, so that it's offered first.
    pub fn seen(&self, id: i64) -> Result<()> {
        self.db()?.execute("UPDATE tv_channel SET seen=? WHERE id=?", [now(), id])?;
        Ok(())
    }

    /// Where a channel is played from. `hls` asks for the form that Apple's
    /// players read by themselves, where a provider has more than one.
    pub fn address(&self, id: i64, hls: bool) -> Result<Address> {
        let (name, mut url, headers, login) = db::address(&*self.db()?, id)?;
        if login && hls {
            url = url.strip_suffix(".ts").map_or(url.clone(), |u| format!("{u}.m3u8"));
        }
        Ok(Address { name, url, headers })
    }

    pub fn rename(&self, id: i64, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            bail!("it needs a name");
        }
        self.db()?.execute("UPDATE tv_list SET name=? WHERE id=?", params![name, id])?;
        Ok(())
    }

    pub fn remove(&self, id: i64) -> Result<()> {
        disk::wait(|| db::remove_list(&mut *self.db()?, id))
    }

    // ---------- reading them in ----------

    fn begin(&self, id: i64, what: &'static str) -> Option<Busy<'_>> {
        let mut busy = self.busy.lock().unwrap();
        if busy.contains_key(&id) {
            return None;
        }
        busy.insert(id, what);
        Some(Busy(self, id))
    }

    /// Adds a playlist from the web, or a login's channels. Answers once
    /// they're here; the guide follows.
    pub async fn add(self: &Arc<Self>, new: New) -> Result<i64> {
        let login = !new.username.trim().is_empty() || !new.password.is_empty();
        let mut l = List {
            name: new.name.trim().into(),
            kind: if login { "login" } else { "link" }.into(),
            address: new.address.trim().into(),
            username: new.username.trim().into(),
            password: new.password,
            guide: new.guide.trim().into(),
            ..Default::default()
        };
        if login {
            l.address = login::Login::new(&l.address, &l.username, &l.password)?.server.into();
        } else {
            web(&l.address, "playlist’s link")?;
        }
        self.keep(l, None).await
    }

    /// Adds a playlist from a file, which is read once and not kept.
    pub async fn add_file(self: &Arc<Self>, name: &str, guide: &str, data: Vec<u8>) -> Result<i64> {
        let l = List { name: name.trim().into(), kind: "file".into(), guide: guide.trim().into(), ..Default::default() };
        self.keep(l, Some(data)).await
    }

    async fn keep(self: &Arc<Self>, mut l: List, data: Option<Vec<u8>>) -> Result<i64> {
        if l.name.is_empty() {
            l.name = if l.kind == "file" { "My channels".into() } else { host(&l.address) };
        }
        if !l.guide.is_empty() {
            web(&l.guide, "programme guide’s link")?;
        }
        let (channels, found) = match data {
            Some(data) => disk::wait(|| self.playlist(&l, &data[..]))?,
            None => self.fetch_channels(&l).await?,
        };
        let id = disk::wait(|| {
            let mut db = self.db()?;
            let id = db::add_list(&db, &l)?;
            db::put_channels(&mut db, id, &channels, &found, now())?;
            anyhow::Ok(id)
        })?;
        self.spawn(id, false);
        Ok(id)
    }

    fn spawn(self: &Arc<Self>, id: i64, channels: bool) {
        let this = self.clone();
        tokio::spawn(async move {
            if channels {
                this.refresh_channels(id).await;
            }
            this.refresh_guide(id).await;
        });
    }

    /// Reads again what has become too old, or everything of one list if
    /// it's asked for. It goes on in the background.
    pub fn refresh(self: &Arc<Self>, only: Option<i64>) -> Result<()> {
        let at = now();
        for l in db::lists(&*self.db()?)?.into_iter().filter(|l| only.is_none_or(|id| l.id == id)) {
            let due = |last: i64, lasts: i64| only.is_some() || (at - last > lasts && at - l.tried > TRY_AGAIN);
            let channels = l.kind != "file" && due(l.updated, CHANNELS_LAST);
            if channels || due(l.guided, GUIDE_LASTS) {
                self.spawn(l.id, channels);
            }
        }
        Ok(())
    }

    async fn refresh_channels(&self, id: i64) {
        let Some(_busy) = self.begin(id, "channels") else { return };
        let read = async {
            let l = db::get_list(&*self.db()?, id)?;
            let (channels, found) = self.fetch_channels(&l).await?;
            // It may have been removed meanwhile.
            disk::wait(|| {
                let mut db = self.db()?;
                db::get_list(&db, id)?;
                db::put_channels(&mut db, id, &channels, &found, now())
            })
        };
        if let Err(e) = read.await {
            self.failed(id, "error", &e);
        }
    }

    fn failed(&self, id: i64, column: &str, e: &anyhow::Error) {
        if let Ok(db) = self.db() {
            let _ = db.execute(&format!("UPDATE tv_list SET {column}=?, tried=? WHERE id=?"), params![said(e), now(), id]);
        }
    }

    async fn fetch_channels(&self, l: &List) -> Result<(Vec<m3u::Channel>, String)> {
        if l.kind == "login" {
            let login = login::Login::new(&l.address, &l.username, &l.password)?;
            let channels = login.channels().await?;
            if channels.is_empty() {
                bail!("there are no channels in this account");
            }
            return Ok((channels, login.guide()));
        }
        let file = self.fetch(&l.address, &l.address, true, MAX_PLAYLIST).await?;
        disk::wait(|| self.playlist(l, File::open(&file.0)?))
    }

    fn playlist(&self, l: &List, src: impl std::io::Read) -> Result<(Vec<m3u::Channel>, String)> {
        let mut list = m3u::read(BufReader::with_capacity(128 << 10, src)).context("reading the playlist")?;
        if list.stream {
            if l.kind == "file" {
                bail!("this file is one channel’s own stream; add its link instead");
            }
            // The link is one channel, and not a list of them.
            list.channels = vec![m3u::Channel { name: l.name.clone(), url: l.address.clone(), ..Default::default() }];
        }
        if list.channels.is_empty() {
            bail!(if list.films > 0 { "it only has films in it, and no TV channels" } else { "there are no TV channels in it" });
        }
        if list.guides.is_empty() {
            list.guides.extend(login::guide_of(&l.address));
        }
        Ok((list.channels, list.guides.join("\n")))
    }

    /// Downloads something to a file of its own, which goes when it's
    /// dropped. `from` and `typed` are as for [`httpx::get_from`].
    async fn fetch(&self, url: &str, from: &str, typed: bool, most: usize) -> Result<TempFile> {
        let mut resp = httpx::get_from(url, from, typed).await?;
        if !resp.status().is_success() {
            return Err(httpx::refused(resp.status()));
        }
        let to = TempFile(self.dir.join(format!("tv-{}.tmp", random_token())));
        let mut f = tokio::fs::File::create(&to.0).await.context("saving it")?;
        let mut had = 0;
        while let Some(part) =
            tokio::time::timeout(IDLE_TIMEOUT, resp.chunk()).await.context("the server stopped sending")?.map_err(httpx::plain)?
        {
            had += part.len();
            if had > most {
                bail!("it’s too large to be what it should be");
            }
            f.write_all(&part).await?;
        }
        f.flush().await?;
        Ok(to)
    }

    async fn refresh_guide(&self, id: i64) {
        let Some(_busy) = self.begin(id, "guide") else { return };
        let read = async {
            let l = db::get_list(&*self.db()?, id)?;
            // The list's own words, unless there's a login: then it's what
            // the user typed, and only that.
            let typed = !l.guide.is_empty() || l.kind == "login";
            let (links, from) = if l.guide.is_empty() { (l.found, l.address) } else { (l.guide.clone(), l.guide) };
            let mut files = vec![];
            let mut failed = None;
            // One of several that's gone is no reason to do without the rest.
            for link in links.lines().take(12) {
                match self.fetch(link, &from, typed, MAX_GUIDE).await {
                    Ok(f) => files.push(f),
                    Err(e) => failed = Some(e),
                }
            }
            if files.is_empty() {
                return failed.map_or(Ok(()), Err);
            }
            disk::wait(|| {
                let mut db = db::open(&self.path())?;
                let mut filling = Filling::new(&mut db, id)?;
                let at = now();
                for f in &files {
                    if let Err(e) = guide::read(File::open(&f.0)?, at - PAST, at + AHEAD, |found| filling.add(found)) {
                        failed = Some(e);
                    }
                }
                if let (0, Some(e)) = (filling.shows, failed) {
                    // What was there before may still do.
                    return Err(e);
                }
                filling.done(at)
            })
        };
        if let Err(e) = read.await {
            self.failed(id, "guide_error", &e);
        }
    }

    // ---------- their pictures ----------

    /// A channel's logo, kept once it's been fetched. The page can't be
    /// sent to where it is, and can only ask for a channel's.
    pub async fn logo(&self, id: i64) -> Result<(String, Vec<u8>)> {
        type Kept = (String, Vec<u8>, i64);
        let kept = |url: &str| -> Result<Option<Kept>> {
            use rusqlite::OptionalExtension;
            let row = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?, r.get(2)?));
            Ok(self.db()?.query_row("SELECT kind, data, at FROM tv_logo WHERE url=?", [url], row).optional()?)
        };
        let (url, from): (String, String) = {
            let sql = "SELECT c.logo, l.address FROM tv_channel c JOIN tv_list l ON l.id=c.list WHERE c.id=?";
            self.db()?.query_row(sql, [id], |r| Ok((r.get(0)?, r.get(1)?))).context("no such channel")?
        };
        let answer = |(kind, data, _): Kept| if kind.is_empty() { bail!("there’s no picture") } else { Ok((kind, data)) };
        let there = |k: &Kept| !k.0.is_empty() || now() - k.2 < LOGO_MISSING;
        if let Some(k) = kept(&url)?.filter(there) {
            return answer(k);
        }
        let _slot = self.logos.acquire().await?;
        // Another channel with the same one may have been first.
        if let Some(k) = kept(&url)?.filter(there) {
            return answer(k);
        }
        let got = tokio::time::timeout(LOGO_TIMEOUT, picture(&url, &from)).await.ok().and_then(Result::ok).unwrap_or_default();
        let db = self.db()?;
        db.execute("INSERT OR REPLACE INTO tv_logo (url, kind, data, at) VALUES (?, ?, ?, ?)", params![url, got.0, got.1, now()])?;
        db.execute("DELETE FROM tv_logo WHERE at < (SELECT at FROM tv_logo ORDER BY at DESC LIMIT 1 OFFSET ?)", [LOGOS_KEPT])?;
        answer((got.0, got.1, 0))
    }
}

/// Fetches a picture for a list that came from `from`. The list may be on
/// the user's own network, and only then may its pictures.
async fn picture(url: &str, from: &str) -> Result<(String, Vec<u8>)> {
    let resp = httpx::get_from(url, from, false).await?;
    if !resp.status().is_success() {
        return Err(httpx::refused(resp.status()));
    }
    let body = http_body_util::Limited::new(reqwest::Body::from(resp), MAX_LOGO);
    let data = http_body_util::BodyExt::collect(body).await.map_err(|_| anyhow::anyhow!("it’s too large for a logo"))?.to_bytes();
    // By what it is and not what it's said to be. An SVG could be a page.
    let kind = match &data[..] {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => bail!("it isn’t a picture"),
    };
    Ok((kind.into(), data.into()))
}

#[cfg(test)]
mod tests;
