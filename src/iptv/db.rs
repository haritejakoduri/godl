//! Where channels and programmes are kept: a database of its own, since a
//! guide can be larger than everything else godl knows, and is only ever a
//! copy. The logins in it are why its folder is private.

use std::{collections::HashMap, path::Path, time::Duration};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Row, ToSql, params, params_from_iter};
use serde::{Deserialize, Serialize};

use super::{
    guide,
    m3u::{self, Channel},
};
use crate::store::nullable;

pub fn open(path: &Path) -> Result<Connection> {
    let db = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    db.busy_timeout(Duration::from_secs(20))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    // So that a list can be looked at while a guide is being read in.
    db.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
    db.execute_batch("PRAGMA synchronous=NORMAL;")?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS tv_list (
            id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, kind TEXT NOT NULL, address TEXT NOT NULL,
            username TEXT NOT NULL DEFAULT '', password TEXT NOT NULL DEFAULT '',
            guide TEXT NOT NULL DEFAULT '', found TEXT NOT NULL DEFAULT '', gen INTEGER NOT NULL DEFAULT 0,
            updated INTEGER NOT NULL DEFAULT 0, guided INTEGER NOT NULL DEFAULT 0, tried INTEGER NOT NULL DEFAULT 0,
            error TEXT NOT NULL DEFAULT '', guide_error TEXT NOT NULL DEFAULT '');
        CREATE TABLE IF NOT EXISTS tv_channel (
            id INTEGER PRIMARY KEY AUTOINCREMENT, list INTEGER NOT NULL, key TEXT NOT NULL, n INTEGER NOT NULL, gen INTEGER NOT NULL,
            name TEXT NOT NULL, fold TEXT NOT NULL, grp TEXT NOT NULL, logo TEXT NOT NULL, url TEXT NOT NULL, headers TEXT NOT NULL,
            guide TEXT NOT NULL, shows TEXT NOT NULL, starred INTEGER NOT NULL DEFAULT 0, seen INTEGER NOT NULL DEFAULT 0,
            UNIQUE (list, key));
        CREATE INDEX IF NOT EXISTS tv_channel_order ON tv_channel (list, n);
        CREATE INDEX IF NOT EXISTS tv_channel_starred ON tv_channel (starred) WHERE starred > 0;
        CREATE INDEX IF NOT EXISTS tv_channel_seen ON tv_channel (seen) WHERE seen > 0;
        CREATE TABLE IF NOT EXISTS tv_show (
            list INTEGER NOT NULL, gen INTEGER NOT NULL, channel TEXT NOT NULL, start INTEGER NOT NULL, stop INTEGER NOT NULL,
            title TEXT NOT NULL, about TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS tv_show_when ON tv_show (list, gen, channel, start);
        CREATE TABLE IF NOT EXISTS tv_logo (url TEXT PRIMARY KEY, kind TEXT NOT NULL, data BLOB NOT NULL, at INTEGER NOT NULL);",
    )
    .context("preparing the list of TV channels")?;
    Ok(db)
}

#[derive(Clone, Debug, Default)]
pub struct List {
    pub id: i64,
    pub name: String,
    /// "link", "file" or "login".
    pub kind: String,
    pub address: String,
    pub username: String,
    pub password: String,
    /// The guide the user named, and those the list did.
    pub guide: String,
    pub found: String,
    /// In Unix time: when its channels and its guide were last read, and
    /// when that was last tried.
    pub updated: i64,
    pub guided: i64,
    pub tried: i64,
    pub error: String,
    pub guide_error: String,
}

const LIST: &str =
    "SELECT id, name, kind, address, username, password, guide, found, updated, guided, tried, error, guide_error FROM tv_list";

fn list(r: &Row) -> rusqlite::Result<List> {
    Ok(List {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        address: r.get(3)?,
        username: r.get(4)?,
        password: r.get(5)?,
        guide: r.get(6)?,
        found: r.get(7)?,
        updated: r.get(8)?,
        guided: r.get(9)?,
        tried: r.get(10)?,
        error: r.get(11)?,
        guide_error: r.get(12)?,
    })
}

pub fn lists(db: &Connection) -> Result<Vec<List>> {
    let found = db.prepare_cached(&format!("{LIST} ORDER BY id"))?.query_map([], list)?.collect::<rusqlite::Result<_>>()?;
    Ok(found)
}

pub fn get_list(db: &Connection, id: i64) -> Result<List> {
    db.query_row(&format!("{LIST} WHERE id=?"), [id], list).optional()?.context("there’s no such list of channels")
}

pub fn add_list(db: &Connection, l: &List) -> Result<i64> {
    db.execute(
        "INSERT INTO tv_list (name, kind, address, username, password, guide) VALUES (?, ?, ?, ?, ?, ?)",
        params![l.name, l.kind, l.address, l.username, l.password, l.guide],
    )?;
    Ok(db.last_insert_rowid())
}

pub fn remove_list(db: &mut Connection, id: i64) -> Result<()> {
    let tx = db.transaction()?;
    for sql in ["DELETE FROM tv_show WHERE list=?", "DELETE FROM tv_channel WHERE list=?", "DELETE FROM tv_list WHERE id=?"] {
        tx.execute(sql, [id])?;
    }
    Ok(tx.commit()?)
}

/// Makes a list's channels these. One that was there before stays the same
/// one, going by its name: its address may well have changed.
pub fn put_channels(db: &mut Connection, id: i64, new: &[Channel], found: &str, now: i64) -> Result<()> {
    let tx = db.transaction()?;
    let generation: i64 = tx.query_row("SELECT COALESCE(MAX(gen), 0) + 1 FROM tv_channel WHERE list=?", [id], |r| r.get(0))?;
    {
        let mut put = tx.prepare(
            "INSERT INTO tv_channel (list, key, n, gen, name, fold, grp, logo, url, headers, guide, shows)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)
             ON CONFLICT (list, key) DO UPDATE SET n=?3, gen=?4, name=?5, fold=?6, grp=?7, url=?9, headers=?10,
                logo=CASE WHEN ?8='' THEN logo ELSE ?8 END, shows=CASE WHEN guide=?11 THEN shows ELSE ?11 END, guide=?11",
        )?;
        let mut same: HashMap<&str, usize> = HashMap::new();
        for (n, c) in new.iter().enumerate() {
            let nth = same.entry(&c.name).or_default();
            *nth += 1;
            let key = if *nth == 1 { c.name.clone() } else { format!("{}\u{1f}{nth}", c.name) };
            let (headers, guide) = (c.headers.join("\n"), c.guide_id.trim().to_lowercase());
            put.execute(params![id, key, n as i64, generation, c.name, c.name.to_lowercase(), c.group, c.logo, c.url, headers, guide])?;
        }
    }
    tx.execute("DELETE FROM tv_channel WHERE list=? AND gen<>?", [id, generation])?;
    tx.execute("UPDATE tv_list SET updated=?, tried=?, error='', found=? WHERE id=?", params![now, now, found, id])?;
    Ok(tx.commit()?)
}

/// A list's channels as they came.
pub fn all_channels(db: &Connection, id: i64) -> Result<Vec<Channel>> {
    let mut q = db.prepare_cached("SELECT name, grp, logo, guide, url, headers FROM tv_channel WHERE list=? ORDER BY n")?;
    let read = |r: &Row| {
        let headers: String = r.get(5)?;
        let headers = headers.lines().map(String::from).collect();
        Ok(Channel { name: r.get(0)?, group: r.get(1)?, logo: r.get(2)?, guide_id: r.get(3)?, url: r.get(4)?, headers })
    };
    Ok(q.query_map([id], read)?.collect::<rusqlite::Result<_>>()?)
}

/// A channel's name without what differs between a playlist and a guide:
/// a country before it, and how sharp it is.
fn plain(name: &str) -> String {
    let name = name.to_lowercase();
    let name = match name.split_once([':', '|']) {
        Some((before, after)) if before.trim().chars().count() <= 3 && !after.trim().is_empty() => after,
        _ => &name,
    };
    let words = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !["", "hd", "fhd", "uhd", "sd", "4k", "hevc", "h265"].contains(w));
    words.collect()
}

/// Fills a list's programme guide in, a batch at a time so that nobody has
/// to wait for all of it. It's not shown until [`Filling::done`].
pub struct Filling<'a> {
    db: &'a mut Connection,
    list: i64,
    generation: i64,
    /// The channels a programme may belong to, by its guide's ID.
    wanted: HashMap<String, bool>,
    by_name: HashMap<String, Vec<(i64, String)>>,
    matched: Vec<(i64, String, String)>,
    icons: Vec<(String, String)>,
    batch: Vec<guide::Show>,
    pub shows: usize,
}

const BATCH: usize = 4000;

impl<'a> Filling<'a> {
    pub fn new(db: &'a mut Connection, list: i64) -> Result<Self> {
        let generation: i64 = db.query_row("SELECT gen + 1 FROM tv_list WHERE id=?", [list], |r| r.get(0))?;
        // Left by one that was cut off.
        db.execute("DELETE FROM tv_show WHERE list=? AND gen>=?", [list, generation])?;
        let (mut wanted, mut by_name) = (HashMap::new(), HashMap::<_, Vec<_>>::new());
        {
            let mut q = db.prepare("SELECT id, guide, name FROM tv_channel WHERE list=?")?;
            let mut rows = q.query([list])?;
            while let Some(r) = rows.next()? {
                let (id, guide, name): (i64, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
                if !guide.is_empty() {
                    wanted.insert(guide.clone(), false);
                }
                by_name.entry(plain(&name)).or_default().push((id, guide));
            }
        }
        by_name.remove("");
        Ok(Self { db, list, generation, wanted, by_name, matched: vec![], icons: vec![], batch: vec![], shows: 0 })
    }

    pub fn add(&mut self, f: guide::Found) -> Result<()> {
        match f {
            guide::Found::Channel(c) => {
                let id = c.id.to_lowercase();
                if let Some(there) = self.wanted.get_mut(&id) {
                    *there = true;
                }
                for (row, own) in c.names.iter().filter_map(|n| self.by_name.get(&plain(n))).flatten() {
                    if *own != id {
                        self.matched.push((*row, own.clone(), id.clone()));
                    }
                }
                if self.matched.last().is_some_and(|m| m.2 == id) {
                    self.wanted.insert(id.clone(), true);
                }
                if m3u::playable(&c.icon) && self.wanted.contains_key(&id) {
                    self.icons.push((id, c.icon));
                }
            }
            guide::Found::Show(mut s) => {
                s.channel = s.channel.to_lowercase();
                // Not every guide lists its channels.
                if let Some(there) = self.wanted.get_mut(&s.channel) {
                    *there = true;
                    self.batch.push(s);
                    if self.batch.len() >= BATCH {
                        self.write()?;
                    }
                }
            }
        }
        Ok(())
    }

    fn write(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        {
            let mut put =
                tx.prepare_cached("INSERT INTO tv_show (list, gen, channel, start, stop, title, about) VALUES (?, ?, ?, ?, ?, ?, ?)")?;
            for s in &self.batch {
                put.execute(params![self.list, self.generation, s.channel, s.start, s.end, s.title, s.about])?;
            }
        }
        tx.commit()?;
        self.shows += self.batch.len();
        self.batch.clear();
        Ok(())
    }

    pub fn done(mut self, now: i64) -> Result<()> {
        self.write()?;
        let tx = self.db.transaction()?;
        {
            let mut set = tx.prepare("UPDATE tv_channel SET shows=? WHERE id=?")?;
            let mut settled = std::collections::HashSet::new();
            for (row, own, id) in &self.matched {
                // By its own ID, if the guide has that.
                if !self.wanted.get(own).copied().unwrap_or(false) && settled.insert(row) {
                    set.execute(params![id, row])?;
                }
            }
            let mut icon = tx.prepare("UPDATE tv_channel SET logo=? WHERE list=? AND shows=? AND logo=''")?;
            tx.execute_batch("CREATE INDEX IF NOT EXISTS tv_channel_shows ON tv_channel (list, shows)")?;
            for (id, url) in &self.icons {
                icon.execute(params![url, self.list, id])?;
            }
        }
        tx.execute("DELETE FROM tv_show WHERE list=? AND gen<>?", [self.list, self.generation])?;
        tx.execute("UPDATE tv_list SET gen=?, guided=?, guide_error='' WHERE id=?", [self.generation, now, self.list])?;
        Ok(tx.commit()?)
    }
}

/// Which channels: all that fit what's given.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Which {
    pub q: String,
    pub group: String,
    #[serde(deserialize_with = "nullable")]
    pub starred: u8,
    #[serde(deserialize_with = "nullable")]
    pub list: i64,
}

impl Which {
    fn sql(&self) -> (String, Vec<Box<dyn ToSql>>) {
        let (mut sql, mut args) = (String::from("1"), Vec::<Box<dyn ToSql>>::new());
        // Each word, wherever it is in the name.
        for word in self.q.to_lowercase().split_whitespace().take(8) {
            sql += " AND instr(fold, ?) > 0";
            args.push(Box::new(word.to_string()));
        }
        if !self.group.is_empty() {
            sql += " AND grp=?";
            args.push(Box::new(self.group.clone()));
        }
        if self.starred > 0 {
            sql += " AND starred>0";
        }
        if self.list > 0 {
            sql += " AND list=?";
            args.push(Box::new(self.list));
        }
        (sql, args)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Show {
    pub start: i64,
    pub end: i64,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub about: String,
}

/// A channel as the page is told of it. Its address has the login in it.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Shown {
    pub id: i64,
    pub name: String,
    pub group: String,
    pub logo: bool,
    pub starred: bool,
    /// What's on and what comes after it, or all that was asked for.
    pub shows: Vec<Show>,
    #[serde(skip)]
    list: i64,
    #[serde(skip)]
    guide: String,
}

const SHOWN: &str = "SELECT id, name, grp, logo<>'', starred>0, list, shows FROM tv_channel";

fn shown(r: &Row) -> rusqlite::Result<Shown> {
    Ok(Shown {
        id: r.get(0)?,
        name: r.get(1)?,
        group: r.get(2)?,
        logo: r.get(3)?,
        starred: r.get(4)?,
        list: r.get(5)?,
        guide: r.get(6)?,
        shows: vec![],
    })
}

/// Adds what's on from `from` to `to`, at most `most` of each channel.
fn with_shows(db: &Connection, mut all: Vec<Shown>, from: i64, to: i64, most: usize) -> Result<Vec<Shown>> {
    let mut q = db.prepare_cached(
        "SELECT start, stop, title, about FROM tv_show
         WHERE list=?1 AND gen=(SELECT gen FROM tv_list WHERE id=?1) AND channel=?2 AND start<?4 AND stop>?3 ORDER BY start LIMIT ?5",
    )?;
    for c in all.iter_mut().filter(|c| !c.guide.is_empty()) {
        let row = |r: &Row| Ok(Show { start: r.get(0)?, end: r.get(1)?, title: r.get(2)?, about: r.get(3)? });
        c.shows = q.query_map(params![c.list, c.guide, from, to, most as i64], row)?.collect::<rusqlite::Result<_>>()?;
    }
    Ok(all)
}

pub struct Span {
    pub from: i64,
    pub to: i64,
    pub most: usize,
}

impl Span {
    /// What's on, and what's next.
    pub fn now(at: i64) -> Self {
        Self { from: at, to: at + 86400, most: 2 }
    }
}

pub fn channels(db: &Connection, w: &Which, skip: i64, n: i64, span: &Span) -> Result<(i64, Vec<Shown>)> {
    let (sql, args) = w.sql();
    let total = db.query_row(&format!("SELECT COUNT(*) FROM tv_channel WHERE {sql}"), params_from_iter(&args), |r| r.get(0))?;
    let mut q = db.prepare(&format!("{SHOWN} WHERE {sql} ORDER BY list, n LIMIT {} OFFSET {}", n.clamp(1, 500), skip.max(0)))?;
    let found = q.query_map(params_from_iter(&args), shown)?.collect::<rusqlite::Result<_>>()?;
    Ok((total, with_shows(db, found, span.from, span.to, span.most)?))
}

/// The channels to begin with: those last watched, then the favourites,
/// then the first there are.
pub fn picks(db: &Connection, n: usize, at: i64) -> Result<Vec<Shown>> {
    let mut found: Vec<Shown> = vec![];
    for rest in ["WHERE seen>0 ORDER BY seen DESC", "WHERE starred>0 ORDER BY starred", "ORDER BY list, n"] {
        let mut q = db.prepare_cached(&format!("{SHOWN} {rest} LIMIT {}", n * 2))?;
        for c in q.query_map([], shown)?.collect::<rusqlite::Result<Vec<_>>>()? {
            if found.len() < n && found.iter().all(|f| f.id != c.id) {
                found.push(c);
            }
        }
    }
    let now = Span::now(at);
    with_shows(db, found, now.from, now.to, now.most)
}

pub fn one(db: &Connection, id: i64, at: i64) -> Result<Shown> {
    let c = db.query_row(&format!("{SHOWN} WHERE id=?"), [id], shown).optional()?.context("that channel is no longer in your list")?;
    let now = Span::now(at);
    Ok(with_shows(db, vec![c], now.from, now.to, now.most)?.remove(0))
}

/// The one before or after a channel among those that fit, going round.
pub fn beside(db: &Connection, id: i64, w: &Which, back: bool, at: i64) -> Result<Shown> {
    let (list, n): (i64, i64) = db
        .query_row("SELECT list, n FROM tv_channel WHERE id=?", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .context("that channel is no longer in your list")?;
    let (sql, args) = w.sql();
    let (than, order) = if back { ("<", "DESC") } else { (">", "ASC") };
    for place in [format!("AND (list, n) {than} ({list}, {n})"), String::new()] {
        let sql = format!("SELECT id FROM tv_channel WHERE {sql} {place} ORDER BY list {order}, n {order} LIMIT 1");
        if let Some(found) = db.query_row(&sql, params_from_iter(&args), |r| r.get(0)).optional()? {
            return one(db, found, at);
        }
    }
    one(db, id, at)
}

/// Every group with how many channels it has, in the lists' own order.
pub fn groups(db: &Connection) -> Result<Vec<(String, i64)>> {
    let mut q =
        db.prepare_cached("SELECT grp, COUNT(*) FROM tv_channel WHERE grp<>'' GROUP BY grp ORDER BY MIN(list), MIN(n) LIMIT 400")?;
    Ok(q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
}

/// What it takes to play a channel: its name, address and headers, and
/// whether the list is a login.
pub fn address(db: &Connection, id: i64) -> Result<(String, String, Vec<String>, bool)> {
    let row = |r: &Row| {
        let headers: String = r.get(2)?;
        Ok((r.get(0)?, r.get(1)?, headers.lines().map(String::from).collect(), r.get(3)?))
    };
    let sql = "SELECT c.name, c.url, c.headers, l.kind='login' FROM tv_channel c JOIN tv_list l ON l.id=c.list WHERE c.id=?";
    db.query_row(sql, [id], row).optional()?.context("that channel is no longer in your list")
}
