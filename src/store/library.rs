//! What's known of the films and songs that are here beyond their files:
//! which were watched, which are kept, and what the user calls them. And how
//! much was downloaded each day.

use anyhow::Result;
use chrono::NaiveDate;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use super::{Store, now};

/// How long the days are kept.
const A_YEAR: u64 = 366;

/// What the user says a file is, where its name says something else. What's
/// empty or 0 is as the name says.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Called {
    /// "film" or "series".
    pub kind: String,
    pub title: String,
    pub year: i64,
    pub season: i64,
    pub episode: i64,
}

/// One file of a job, by its name among that job's. An empty name stands for
/// all of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    pub job: String,
    pub file: String,
    pub called: Called,
    /// In seconds, or 0.
    pub length: f64,
    /// When it was watched to its end, in Unix time.
    pub seen: i64,
    /// Never deleted by itself.
    pub keep: bool,
    /// When the user was told that it's about to be.
    pub told: i64,
}

pub(super) fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS library (
            job     TEXT NOT NULL,
            file    TEXT NOT NULL,
            kind    TEXT NOT NULL DEFAULT '',
            title   TEXT NOT NULL DEFAULT '',
            year    INTEGER NOT NULL DEFAULT 0,
            season  INTEGER NOT NULL DEFAULT 0,
            episode INTEGER NOT NULL DEFAULT 0,
            length  REAL NOT NULL DEFAULT 0,
            seen    INTEGER NOT NULL DEFAULT 0,
            keep    INTEGER NOT NULL DEFAULT 0,
            told    INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (job, file)
        ) WITHOUT ROWID;
        CREATE TRIGGER IF NOT EXISTS library_goes AFTER DELETE ON jobs BEGIN DELETE FROM library WHERE job = old.id; END;
        CREATE TABLE IF NOT EXISTS usage (day TEXT PRIMARY KEY, bytes INTEGER NOT NULL) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS lookups (
            kind  TEXT NOT NULL,
            name  TEXT NOT NULL,
            at    INTEGER NOT NULL,
            found TEXT NOT NULL,
            PRIMARY KEY (kind, name)
        ) WITHOUT ROWID;",
    )?;
    Ok(())
}

const COLUMNS: &str = "job, file, kind, title, year, season, episode, length, seen, keep, told";

fn known(r: &Row) -> rusqlite::Result<Known> {
    let called = Called { kind: r.get(2)?, title: r.get(3)?, year: r.get(4)?, season: r.get(5)?, episode: r.get(6)? };
    Ok(Known { job: r.get(0)?, file: r.get(1)?, called, length: r.get(7)?, seen: r.get(8)?, keep: r.get(9)?, told: r.get(10)? })
}

impl Store {
    pub fn library(&self) -> Result<Vec<Known>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!("SELECT {COLUMNS} FROM library"))?;
        Ok(q.query_map([], known)?.collect::<rusqlite::Result<_>>()?)
    }

    /// Changes what's known of one file. There's nothing to know of one whose
    /// job is gone.
    pub fn know(&self, job: &str, file: &str, f: impl FnOnce(&mut Known)) -> Result<Known> {
        let db = self.db();
        let sql = format!("SELECT {COLUMNS} FROM library WHERE job=? AND file=?");
        let found = db.query_row(&sql, [job, file], known).optional()?;
        let mut k = found.unwrap_or_else(|| Known { job: job.into(), file: file.into(), ..Default::default() });
        f(&mut k);
        db.execute(
            &format!(
                "INSERT OR REPLACE INTO library ({COLUMNS}) SELECT ?,?,?,?,?,?,?,?,?,?,? WHERE EXISTS (SELECT 1 FROM jobs WHERE id=?1)"
            ),
            params![
                k.job,
                k.file,
                k.called.kind,
                k.called.title,
                k.called.year,
                k.called.season,
                k.called.episode,
                k.length,
                k.seen,
                k.keep,
                k.told
            ],
        )?;
        Ok(k)
    }

    /// It's downloaded anew, and so nothing of it has been watched.
    pub fn unwatch(&self, job: &str) -> Result<()> {
        self.db().execute("UPDATE library SET seen=0, told=0 WHERE job=?", [job])?;
        Ok(())
    }

    /// Nothing is about to be deleted any more.
    pub fn untell(&self) -> Result<()> {
        self.db().execute("UPDATE library SET told=0 WHERE told<>0", [])?;
        Ok(())
    }

    pub fn add_usage(&self, day: NaiveDate, bytes: i64) -> Result<()> {
        let db = self.db();
        let day_ = day.to_string();
        let sql = "INSERT INTO usage (day, bytes) VALUES (?, ?) ON CONFLICT(day) DO UPDATE SET bytes=bytes+excluded.bytes";
        db.execute(sql, params![day_, bytes])?;
        if let Some(old) = day.checked_sub_days(chrono::Days::new(A_YEAR)) {
            db.execute("DELETE FROM usage WHERE day<?", [old.to_string()])?;
        }
        Ok(())
    }

    /// The bytes of each day since `from`, those without any left out.
    pub fn usage(&self, from: NaiveDate) -> Result<Vec<(NaiveDate, i64)>> {
        let db = self.db();
        let mut q = db.prepare_cached("SELECT day, bytes FROM usage WHERE day>=? ORDER BY day")?;
        let days = q.query_map([from.to_string()], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?;
        let days: Vec<(String, i64)> = days.collect::<rusqlite::Result<_>>()?;
        Ok(days.into_iter().filter_map(|(d, n)| Some((d.parse().ok()?, n))).collect())
    }

    /// What a service said of a name, and when: "" if it knew nothing.
    pub fn looked_up(&self) -> Result<Vec<(String, String, i64, String)>> {
        let db = self.db();
        let mut q = db.prepare_cached("SELECT kind, name, at, found FROM lookups")?;
        Ok(q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn save_lookup(&self, kind: &str, name: &str, found: &str) -> Result<()> {
        self.db().execute("INSERT OR REPLACE INTO lookups (kind, name, at, found) VALUES (?,?,?,?)", params![kind, name, now(), found])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Job, JobType};

    fn store() -> (tempfile::TempDir, Store) {
        let t = tempfile::tempdir().unwrap();
        let s = Store::open(&t.path().join("godl.db")).unwrap();
        (t, s)
    }

    #[test]
    fn a_file_is_known_for_as_long_as_its_job() {
        let (_t, s) = store();
        s.create_job(&mut Job::new("a".into(), JobType::Url, "s".into(), "o".into())).unwrap();
        s.know("a", "f.mkv", |k| (k.seen, k.keep) = (5, true)).unwrap();
        let k = s.know("a", "f.mkv", |k| k.called.title = "Dawn".into()).unwrap();
        assert_eq!((k.seen, k.keep, k.called.title.as_str()), (5, true, "Dawn"));
        s.know("gone", "f.mkv", |k| k.seen = 5).unwrap();
        assert_eq!(s.library().unwrap(), [k]);
        s.unwatch("a").unwrap();
        assert!(s.library().unwrap()[0].seen == 0 && s.library().unwrap()[0].keep);
        s.delete_job("a").unwrap();
        assert_eq!(s.library().unwrap(), []);
    }

    #[test]
    fn a_year_of_days() {
        let (_t, s) = store();
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        s.add_usage(day(2025, 6, 1), 7).unwrap();
        s.add_usage(day(2026, 6, 1), 10).unwrap();
        s.add_usage(day(2026, 6, 3), 1).unwrap();
        s.add_usage(day(2026, 6, 3), 2).unwrap();
        assert_eq!(s.usage(day(2025, 1, 1)).unwrap(), [(day(2026, 6, 1), 10), (day(2026, 6, 3), 3)]);
        assert_eq!(s.usage(day(2026, 6, 2)).unwrap(), [(day(2026, 6, 3), 3)]);
    }
}
