//! The lists of channels as a backup has them.

use std::sync::Arc;

use anyhow::{Result, bail};
use rusqlite::params;
use serde::{Deserialize, Serialize};

use super::{
    Tv,
    db::{self, List},
    host, login,
    m3u::{self, Channel},
    now, web,
};
use crate::{backup::without_login, disk};

/// More of them than that would fill the backup.
const MOST_CHANNELS: i64 = 20_000;
const MOST_STARRED: usize = 5000;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    pub name: String,
    kind: String,
    address: String,
    username: String,
    password: String,
    guide: String,
    /// Only of a list that came from a file: the others are read again.
    channels: Vec<Channel>,
    /// The channels marked with a star, as they're told apart.
    starred: Vec<String>,
}

impl Kept {
    /// Whether it's only in a backup that's locked.
    pub fn is_secret(&self) -> bool {
        is_secret(&self.kind, &self.address, &self.guide)
    }

    /// What to call it: its name, and the server it's from.
    pub fn title(&self) -> String {
        match host(&self.address) {
            h if h.is_empty() || h == self.name => self.name.clone(),
            h => format!("{} ({h})", self.name),
        }
    }
}

fn is_secret(kind: &str, address: &str, guide: &str) -> bool {
    // A file's channels have the login in each of their links.
    kind != "link" || may_be_secret(address) || may_be_secret(guide)
}

/// Whether a link may have a login in it. Some providers have it look like a
/// folder, which only a long word with digits gives away.
fn may_be_secret(link: &str) -> bool {
    let word = |w: &str| w.len() >= 10 && w.bytes().all(|b| b.is_ascii_alphanumeric()) && w.bytes().any(|b| b.is_ascii_digit());
    without_login(link).1 || url::Url::parse(link).is_ok_and(|u| u.path().split(['/', '.']).any(word))
}

impl Tv {
    /// The lists there are, and the names of those that need a login, which
    /// are left out unless it's to be in there.
    pub fn kept(&self, secrets: bool) -> Result<(Vec<Kept>, Vec<String>)> {
        if self.db.get().is_none() && !self.path().exists() {
            return Ok(Default::default());
        }
        let db = self.db()?;
        let (mut all, mut left) = (vec![], vec![]);
        for l in db::lists(&db)? {
            let many = db.query_row("SELECT COUNT(*) FROM tv_channel WHERE list=?", [l.id], |r| r.get::<_, i64>(0))? > MOST_CHANNELS;
            if (is_secret(&l.kind, &l.address, &l.guide) && !secrets) || (l.kind == "file" && many) {
                left.push(l.name);
                continue;
            }
            let mut starred = db.prepare_cached("SELECT key FROM tv_channel WHERE list=? AND starred>0 ORDER BY starred")?;
            let starred = starred.query_map([l.id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            let channels = if l.kind == "file" { db::all_channels(&db, l.id)? } else { vec![] };
            let List { name, kind, address, username, password, guide, .. } = l;
            all.push(Kept { name, kind, address, username, password, guide, channels, starred });
        }
        Ok((all, left))
    }

    /// Adds one, checked as if it was typed in, unless it's here. Its
    /// channels are read in the background.
    pub fn add_kept(self: &Arc<Self>, k: Kept) -> Result<bool> {
        let mut l = List {
            name: k.name.trim().chars().take(200).collect(),
            address: k.address.trim().into(),
            guide: k.guide.trim().into(),
            ..Default::default()
        };
        let mut channels = vec![];
        match k.kind.as_str() {
            "link" => web(&l.address, "playlist’s link")?,
            "login" => {
                let login = login::Login::new(&l.address, &k.username, &k.password)?;
                (l.address, l.username, l.password) = (login.server.into(), login.username, login.password);
            }
            "file" => {
                l.address.clear();
                channels = k.channels.into_iter().filter(|c| m3u::playable(&c.url) && !c.name.is_empty()).take(m3u::MAX_CHANNELS).collect();
                for c in &mut channels {
                    c.headers = c.headers.iter().filter_map(|h| h.split_once(':')).filter_map(|(k, v)| m3u::header(k, v)).collect();
                }
                if channels.is_empty() {
                    bail!("there are no TV channels in it");
                }
            }
            _ => bail!("it’s of a kind that this godl doesn’t know"),
        }
        l.kind = k.kind;
        if !l.guide.is_empty() {
            web(&l.guide, "programme guide’s link")?;
        }
        if l.name.is_empty() {
            l.name = if l.kind == "file" { "My channels".into() } else { host(&l.address) };
        }
        let same =
            |o: &List| (&o.kind, &o.address, &o.username) == (&l.kind, &l.address, &l.username) && (l.kind != "file" || o.name == l.name);
        let read = l.kind != "file";
        let id = disk::wait(|| {
            let mut db = self.db()?;
            if db::lists(&db)?.iter().any(same) {
                return anyhow::Ok(None);
            }
            let id = db::add_list(&db, &l)?;
            if !read {
                db::put_channels(&mut db, id, &channels, "", now())?;
            }
            // They wait there for the others: what's read in later finds them
            // by this key, and leaves the star.
            let tx = db.transaction()?;
            for key in k.starred.iter().filter(|k| !k.is_empty() && k.len() < 500).take(MOST_STARRED) {
                if read {
                    let name = key.split('\u{1f}').next().unwrap_or(key);
                    tx.execute(
                        "INSERT OR IGNORE INTO tv_channel (list, key, n, gen, name, fold, grp, logo, url, headers, guide, shows)
                         VALUES (?, ?, 0, 0, ?, ?, '', '', '', '', '', '')",
                        params![id, key, name, name.to_lowercase()],
                    )?;
                }
                tx.execute("UPDATE tv_channel SET starred=? WHERE list=? AND key=?", params![now(), id, key])?;
            }
            tx.commit()?;
            Ok(Some(id))
        })?;
        if let Some(id) = id {
            self.spawn(id, read);
        }
        Ok(id.is_some())
    }
}
