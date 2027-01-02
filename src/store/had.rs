//! What was downloaded before, also when the download is gone from the list
//! and its files are deleted.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use url::Url;

use super::{Job, Store};
use crate::social;

/// So many are remembered, the latest of them.
const MOST: i64 = 200_000;

/// Someone who has a video may still want its song.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Video,
    Song,
    Pictures,
}

impl Kind {
    /// Of a job, unless it's only a part of a video: that's not having it.
    pub fn of(j: &Job) -> Option<Self> {
        match j {
            _ if j.options.part.is_some() => None,
            _ if j.options.pictures => Some(Self::Pictures),
            _ => Some(Self::of_format(&j.format)),
        }
    }

    pub fn of_format(format: &str) -> Self {
        if format == social::AUDIO { Self::Song } else { Self::Video }
    }
}

/// What a video goes by: "youtube ID" as in yt-dlp's archives if the link
/// says so, or the link itself.
pub fn key(link: &str) -> String {
    let Ok(u) = Url::parse(link) else { return link.into() };
    let host = u.host_str().unwrap_or_default();
    let host = ["www.", "m.", "music."].iter().find_map(|p| host.strip_prefix(p)).unwrap_or(host);
    let parts: Vec<&str> = u.path().split('/').filter(|p| !p.is_empty()).collect();
    let id = match (host, parts.as_slice()) {
        ("youtu.be", [id, ..]) => Some(id.to_string()),
        ("youtube.com", ["shorts" | "live" | "embed", id, ..]) => Some(id.to_string()),
        ("youtube.com", ["watch"]) => u.query_pairs().find(|(n, _)| n == "v").map(|(_, id)| id.into_owned()),
        _ => None,
    };
    match id.filter(|id| !id.is_empty()) {
        Some(id) => format!("youtube {id}"),
        None => {
            let query = u.query().map(|q| format!("?{q}")).unwrap_or_default();
            format!("{host}/{}{query}", parts.join("/"))
        }
    }
}

pub(super) fn migrate(db: &Connection) -> Result<()> {
    let there: bool = db.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type='table' AND name='had')", [], |r| r.get(0))?;
    if there {
        let sql = "DELETE FROM had WHERE at < (SELECT at FROM had ORDER BY at DESC LIMIT 1 OFFSET ?)";
        db.execute(sql, [MOST])?;
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "CREATE TABLE had (what TEXT NOT NULL, kind INTEGER NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (what, kind)) WITHOUT ROWID;",
    )?;
    // What's known of before it was remembered.
    for sql in [
        "SELECT source, format, updated_at FROM jobs WHERE type='social' AND status='completed'",
        "SELECT v.link, f.format, v.found FROM follow_videos v JOIN follows f ON f.id=v.follow LEFT JOIN jobs j ON j.id=v.job
         WHERE v.job != '' AND (j.id IS NULL OR j.status='completed')",
    ] {
        let mut q = tx.prepare(sql)?;
        let all = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?;
        for (link, format, at) in all.filter_map(|r| r.ok()).filter(|(link, ..)| !social::is_list(link)) {
            note(&tx, &key(&link), Kind::of_format(&format), at)?;
        }
    }
    Ok(tx.commit()?)
}

fn note(db: &Connection, what: &str, kind: Kind, at: i64) -> Result<()> {
    db.prepare_cached("INSERT INTO had (what, kind, at) VALUES (?,?,?) ON CONFLICT DO UPDATE SET at=max(at, excluded.at)")?
        .execute(params![what, kind as i64, at])?;
    Ok(())
}

impl Store {
    /// Remembers these. Those known already get the new date if it's `again`.
    pub fn remember(&self, what: &[String], kind: Kind, again: bool) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        for w in what {
            note(&tx, w, kind, if again { super::now() } else { 0 })?;
        }
        tx.execute("UPDATE had SET at=? WHERE at=0", [super::now()])?;
        Ok(tx.commit()?)
    }

    /// Forgets one that goes by `what`, and those with these IDs at their
    /// site.
    pub fn forget_had(&self, what: &str, ids: &HashSet<&str>, kind: Kind) -> Result<()> {
        let all = if ids.is_empty() { vec![] } else { self.all_had(kind)? };
        let its = all.iter().filter(|w| w.split_once(' ').is_some_and(|(_, id)| ids.contains(id)));
        let mut db = self.db();
        let tx = db.transaction()?;
        for w in its.map(|w| &w[..]).chain([what]) {
            tx.prepare_cached("DELETE FROM had WHERE what=? AND kind=?")?.execute(params![w, kind as i64])?;
        }
        Ok(tx.commit()?)
    }

    /// When this was downloaded, in Unix time.
    pub fn had(&self, what: &str, kind: Kind) -> Result<Option<i64>> {
        let db = self.db();
        let mut q = db.prepare_cached("SELECT at FROM had WHERE what=? AND kind=?")?;
        Ok(q.query_row(params![what, kind as i64], |r| r.get(0)).optional()?)
    }

    /// All of it, the latest first, and when that was.
    pub fn everything_had(&self) -> Result<Vec<(String, Kind, i64)>> {
        let db = self.db();
        let mut q = db.prepare("SELECT what, kind, at FROM had ORDER BY at DESC LIMIT ?")?;
        let kind = |n: i64| match n {
            1 => Kind::Song,
            2 => Kind::Pictures,
            _ => Kind::Video,
        };
        Ok(q.query_map([MOST], |r| Ok((r.get(0)?, kind(r.get(1)?), r.get(2)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Adds what was downloaded elsewhere.
    pub fn add_had(&self, all: &[(String, Kind, i64)]) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        for (what, kind, at) in all {
            note(&tx, what, *kind, *at)?;
        }
        Ok(tx.commit()?)
    }

    /// All of a kind that yt-dlp knows by the same name.
    pub fn all_had(&self, kind: Kind) -> Result<Vec<String>> {
        let db = self.db();
        let mut q = db.prepare_cached("SELECT what FROM had WHERE kind=? AND instr(what, ' ') > 0 AND instr(what, '/') = 0")?;
        Ok(q.query_map([kind as i64], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{JobStatus, JobType};

    #[test]
    fn one_video_has_one_name() {
        for link in [
            "https://www.youtube.com/watch?v=a-1&list=PL2&t=5",
            "https://youtu.be/a-1?si=x",
            "https://m.youtube.com/shorts/a-1",
            "https://music.youtube.com/watch?v=a-1",
        ] {
            assert_eq!(key(link), "youtube a-1", "{link}");
        }
        assert_eq!(key("https://www.vimeo.com/12/?x=1#a"), "vimeo.com/12?x=1");
        assert_eq!(key("https://www.youtube.com/watch"), "youtube.com/watch");
    }

    #[test]
    fn remembers_what_was_there_before_it_did() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("godl.db");
        let s = Store::open(&path).unwrap();
        let add = |id: &str, link: &str, status| {
            let mut j = Job::new(id.into(), JobType::Social, link.into(), "/o".into());
            j.status = status;
            s.create_job(&mut j).unwrap();
        };
        add("1", "https://youtu.be/a", JobStatus::Completed);
        add("2", "https://youtu.be/b", JobStatus::Failed);
        add("3", "https://www.youtube.com/playlist?list=c", JobStatus::Completed);
        s.db().execute_batch("DROP TABLE had").unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        assert_eq!(s.all_had(Kind::Video).unwrap(), ["youtube a"]);
        assert!(s.had("youtube a", Kind::Song).unwrap().is_none(), "its sound is something else");

        s.db().execute("UPDATE had SET at=5", []).unwrap();
        s.remember(&["youtube a".into(), "vimeo.com/1".into()], Kind::Video, false).unwrap();
        assert_eq!(s.had("youtube a", Kind::Video).unwrap(), Some(5));
        assert!(s.had("vimeo.com/1", Kind::Video).unwrap().unwrap() > 1_000_000);
        assert_eq!(s.all_had(Kind::Video).unwrap().len(), 1, "yt-dlp doesn't call it that");
        s.remember(&["youtube a".into()], Kind::Video, true).unwrap();
        assert!(s.had("youtube a", Kind::Video).unwrap().unwrap() > 1_000_000);

        s.remember(&["youtube a".into(), "youtube b".into()], Kind::Song, true).unwrap();
        s.forget_had("vimeo.com/1", &HashSet::from(["a"]), Kind::Video).unwrap();
        assert!(s.all_had(Kind::Video).unwrap().is_empty() && s.had("vimeo.com/1", Kind::Video).unwrap().is_none());
        assert_eq!(s.all_had(Kind::Song).unwrap().len(), 2);
    }
}
