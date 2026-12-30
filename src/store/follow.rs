//! The channels and playlists that are followed, and which of their videos
//! have been seen there.

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use super::{JobOptions, Store, now};

/// A channel or playlist whose new videos are looked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Follow {
    pub id: String,
    pub link: String,
    pub name: String,
    pub playlist: bool,
    /// As a data URI, or empty.
    pub picture: String,
    /// Whether what's new is downloaded, and not only listed.
    pub auto: bool,
    /// As a social job's.
    pub format: String,
    /// How many are kept, or 0 for all.
    pub keep: i64,
    /// Whether the user hears of each.
    pub tell: bool,
    /// The folder, or "" for the usual one.
    pub output: String,
    /// The headers and cookies it's asked with.
    pub options: JobOptions,
    pub created: i64,
    /// When it was last looked at and when it's to be next, in Unix time.
    pub checked: i64,
    pub due: i64,
    /// How many times in a row that failed, and why.
    pub fails: i64,
    pub error: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Seen {
    /// From before it was followed.
    #[default]
    Before,
    New,
    /// The user has looked at it.
    Seen,
}

/// One video of a [`Follow`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Video {
    /// The newer, the larger.
    pub n: i64,
    /// The site's own ID.
    pub id: String,
    pub link: String,
    pub title: String,
    pub duration: f64,
    pub found: i64,
    pub seen: Seen,
    /// What downloads it, or "".
    pub job: String,
    /// Never deleted to make room.
    pub kept: bool,
}

pub(super) fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS follows (
            id       TEXT PRIMARY KEY,
            link     TEXT NOT NULL,
            name     TEXT NOT NULL,
            playlist INTEGER NOT NULL,
            picture  TEXT NOT NULL,
            auto     INTEGER NOT NULL,
            format   TEXT NOT NULL,
            keep     INTEGER NOT NULL,
            tell     INTEGER NOT NULL,
            output   TEXT NOT NULL,
            options  TEXT NOT NULL,
            created  INTEGER NOT NULL,
            checked  INTEGER NOT NULL,
            due      INTEGER NOT NULL,
            fails    INTEGER NOT NULL,
            error    TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS follow_videos (
            n        INTEGER PRIMARY KEY AUTOINCREMENT,
            follow   TEXT NOT NULL,
            id       TEXT NOT NULL,
            link     TEXT NOT NULL,
            title    TEXT NOT NULL,
            duration REAL NOT NULL,
            found    INTEGER NOT NULL,
            seen     INTEGER NOT NULL,
            job      TEXT NOT NULL,
            kept     INTEGER NOT NULL,
            UNIQUE (follow, id)
        );",
    )?;
    Ok(())
}

const COLUMNS: &str = "id, link, name, playlist, picture, auto, format, keep, tell, output, options, created, checked, due, fails, error";
const VIDEO_COLUMNS: &str = "n, id, link, title, duration, found, seen, job, kept";

fn follow(r: &Row) -> rusqlite::Result<Follow> {
    let options: String = r.get(10)?;
    Ok(Follow {
        id: r.get(0)?,
        link: r.get(1)?,
        name: r.get(2)?,
        playlist: r.get(3)?,
        picture: r.get(4)?,
        auto: r.get(5)?,
        format: r.get(6)?,
        keep: r.get(7)?,
        tell: r.get(8)?,
        output: r.get(9)?,
        options: serde_json::from_str(&options).unwrap_or_default(),
        created: r.get(11)?,
        checked: r.get(12)?,
        due: r.get(13)?,
        fails: r.get(14)?,
        error: r.get(15)?,
    })
}

fn video(r: &Row) -> rusqlite::Result<Video> {
    let seen = match r.get(6)? {
        0 => Seen::Before,
        1 => Seen::New,
        _ => Seen::Seen,
    };
    Ok(Video {
        n: r.get(0)?,
        id: r.get(1)?,
        link: r.get(2)?,
        title: r.get(3)?,
        duration: r.get(4)?,
        found: r.get(5)?,
        seen,
        job: r.get(7)?,
        kept: r.get(8)?,
    })
}

fn read(db: &Connection, id: &str) -> Result<Follow> {
    let found = db.query_row(&format!("SELECT {COLUMNS} FROM follows WHERE id=?"), [id], follow).optional()?;
    found.context("you don't follow that any more")
}

fn write(db: &Connection, f: &Follow) -> Result<()> {
    // In place, or it'd move to the end.
    db.execute(
        &format!(
            "INSERT INTO follows ({COLUMNS}) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET
                 link=excluded.link, name=excluded.name, playlist=excluded.playlist, picture=excluded.picture, auto=excluded.auto,
                 format=excluded.format, keep=excluded.keep, tell=excluded.tell, output=excluded.output, options=excluded.options,
                 checked=excluded.checked, due=excluded.due, fails=excluded.fails, error=excluded.error"
        ),
        params![
            f.id,
            f.link,
            f.name,
            f.playlist,
            f.picture,
            f.auto,
            f.format,
            f.keep,
            f.tell,
            f.output,
            serde_json::to_string(&f.options)?,
            f.created,
            f.checked,
            f.due,
            f.fails,
            f.error
        ],
    )?;
    Ok(())
}

impl Store {
    /// In the order they were followed.
    pub fn follows(&self) -> Result<Vec<Follow>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!("SELECT {COLUMNS} FROM follows ORDER BY created, rowid"))?;
        Ok(q.query_map([], follow)?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn follow(&self, id: &str) -> Result<Follow> {
        read(&self.db(), id)
    }

    pub fn save_follow(&self, f: &Follow) -> Result<()> {
        write(&self.db(), f)
    }

    /// Changes one as it is now, which may differ from what the caller last
    /// read.
    pub fn modify_follow(&self, id: &str, f: impl FnOnce(&mut Follow)) -> Result<Follow> {
        let db = self.db();
        let mut now = read(&db, id)?;
        f(&mut now);
        write(&db, &now)?;
        Ok(now)
    }

    pub fn delete_follow(&self, id: &str) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM follow_videos WHERE follow=?", [id])?;
        tx.execute("DELETE FROM follows WHERE id=?", [id])?;
        Ok(tx.commit()?)
    }

    /// The videos of one that were found at some time, newest first.
    pub fn follow_videos(&self, follow: &str, most: usize) -> Result<Vec<Video>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!("SELECT {VIDEO_COLUMNS} FROM follow_videos WHERE follow=? ORDER BY n DESC LIMIT ?"))?;
        Ok(q.query_map(params![follow, most as i64], video)?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn known_videos(&self, follow: &str) -> Result<std::collections::HashSet<String>> {
        let db = self.db();
        let mut q = db.prepare_cached("SELECT id FROM follow_videos WHERE follow=?")?;
        Ok(q.query_map([follow], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Notes videos that were found, the oldest first. One that's there
    /// already stays as it is. Those that don't say when are found now.
    pub fn add_videos(&self, follow: &str, all: &[Video]) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        for v in all {
            let found = if v.found > 0 { v.found } else { now() };
            tx.execute(
                "INSERT OR IGNORE INTO follow_videos (follow, id, link, title, duration, found, seen, job, kept) VALUES (?,?,?,?,?,?,?,?,?)",
                params![follow, v.id, v.link, v.title, v.duration, found, v.seen as i64, v.job, v.kept],
            )?;
        }
        Ok(tx.commit()?)
    }

    pub fn set_video_job(&self, follow: &str, video: &str, job: &str) -> Result<()> {
        self.db().execute("UPDATE follow_videos SET job=? WHERE follow=? AND id=?", params![job, follow, video])?;
        Ok(())
    }

    pub fn keep_video(&self, follow: &str, video: &str, on: bool) -> Result<()> {
        self.db().execute("UPDATE follow_videos SET kept=? WHERE follow=? AND id=?", params![on, follow, video])?;
        Ok(())
    }

    /// Has it found anew the next time it's looked for.
    pub fn forget_video(&self, follow: &str, video: &str) -> Result<()> {
        self.db().execute("DELETE FROM follow_videos WHERE follow=? AND id=?", params![follow, video])?;
        Ok(())
    }

    /// The user has seen what's new.
    pub fn saw_videos(&self, follow: &str) -> Result<()> {
        let (new, seen) = (Seen::New as i64, Seen::Seen as i64);
        self.db().execute("UPDATE follow_videos SET seen=? WHERE follow=? AND seen=?", params![seen, follow, new])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_and_their_videos() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::open(&t.path().join("godl.db")).unwrap();
        let mut f = Follow { id: "k".into(), link: "https://x/@k".into(), auto: true, keep: 10, created: 5, ..Default::default() };
        f.options.cookies_from_browser = "firefox".into();
        s.save_follow(&f).unwrap();
        s.save_follow(&Follow { id: "l".into(), created: 5, ..Default::default() }).unwrap();
        f = s.modify_follow("k", |f| f.name = "Kitchen Diaries".into()).unwrap();
        assert_eq!(s.follow("k").unwrap(), f);
        assert_eq!(s.follows().unwrap().iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["k", "l"]);

        let v = |id: &str, seen| Video { id: id.into(), seen, ..Default::default() };
        s.add_videos("k", &[v("1", Seen::Before), v("2", Seen::New)]).unwrap();
        s.add_videos("k", &[v("2", Seen::Before), v("3", Seen::New)]).unwrap();
        s.set_video_job("k", "3", "job").unwrap();
        let got = |s: &Store| s.follow_videos("k", 9).unwrap().into_iter().map(|v| (v.id, v.seen, v.job)).collect::<Vec<_>>();
        let want = [("3", Seen::New, "job"), ("2", Seen::New, ""), ("1", Seen::Before, "")];
        assert_eq!(got(&s), want.map(|(id, seen, job)| (id.to_string(), seen, job.to_string())));
        s.saw_videos("k").unwrap();
        s.forget_video("k", "2").unwrap();
        assert_eq!(got(&s).iter().map(|v| v.1).collect::<Vec<_>>(), [Seen::Seen, Seen::Before]);
        assert_eq!((s.known_videos("k").unwrap().len(), s.follow_videos("k", 1).unwrap().len()), (2, 1));

        s.delete_follow("k").unwrap();
        assert!(s.follow("k").is_err() && s.known_videos("k").unwrap().is_empty());
    }
}
