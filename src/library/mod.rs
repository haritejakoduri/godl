//! What's here to watch and to listen to, sorted into films, series, music
//! and channels by the names of the files.

pub mod names;
pub mod online;
pub mod pictures;

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};

use serde::Serialize;

use self::names::{Named, key};
use crate::{
    kinds,
    store::library::{Called, Known},
};

/// One file of a finished job.
#[derive(Clone, Debug, Default)]
pub struct File {
    pub job: String,
    /// Its name among the job's, folders included.
    pub name: String,
    pub path: PathBuf,
    pub size: i64,
    /// What the name says it is, if it's to watch or to listen to.
    pub named: Option<Named>,
    /// Its place among the job's, if they aren't to go by their names.
    pub turn: usize,
}

/// What's known of a job, for its files.
#[derive(Clone, Debug, Default)]
pub struct From {
    /// The channel it's a new video of, and its name.
    pub follow: String,
    pub from: String,
    /// Whose video or song it is, if its site said.
    pub by: String,
    /// When it came.
    pub ended: i64,
    /// Where its films were left, and how long they are.
    pub left: Vec<(String, f64, f64)>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Entry {
    pub job: String,
    pub file: String,
    pub name: String,
    #[serde(skip_serializing_if = "zero")]
    pub season: i64,
    #[serde(skip_serializing_if = "zero")]
    pub episode: i64,
    pub size: i64,
    /// In seconds, as far as it's known.
    #[serde(skip_serializing_if = "none")]
    pub length: f64,
    /// Where it was left.
    #[serde(skip_serializing_if = "none")]
    pub at: f64,
    #[serde(skip_serializing_if = "no")]
    pub seen: bool,
    #[serde(skip_serializing_if = "no")]
    pub keep: bool,
    #[serde(skip)]
    pub ended: i64,
    #[serde(skip)]
    turn: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Item {
    /// The same for as long as it's called that.
    pub id: String,
    /// "film", "series", "music" or "channel".
    pub kind: &'static str,
    pub title: String,
    #[serde(skip_serializing_if = "zero")]
    pub year: i64,
    /// Whose music it is.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub by: String,
    /// When the last of it came.
    pub added: i64,
    /// In the order to play them.
    pub entries: Vec<Entry>,
    /// A picture that a service has of it, and what it said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found: Option<online::Shown>,
}

fn zero(n: &i64) -> bool {
    *n == 0
}
fn none(n: &f64) -> bool {
    *n == 0.0
}
fn no(b: &bool) -> bool {
    !b
}

/// Reads the names of a job's files. `job` is what it's called.
pub fn read(files: Vec<(String, PathBuf, i64)>, id: &str, job: &str) -> Vec<File> {
    let named = |name: &str| kinds::is_media(name).then(|| names::read(name, job));
    files.into_iter().map(|(name, path, size)| File { job: id.into(), named: named(&name), name, path, size, turn: 0 }).collect()
}

/// What comes with a film to show what it looks like.
fn is_sample(f: &File) -> bool {
    f.size < 200 << 20 && f.name.to_lowercase().rsplit('/').take(2).any(|p| p.split(|c: char| !c.is_alphanumeric()).any(|w| w == "sample"))
}

fn folder(name: &str) -> &str {
    name.rsplit_once('/').map_or("", |(f, _)| f)
}

fn stem(name: &str) -> &str {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.rsplit_once('.').map_or(base, |(s, _)| s)
}

/// Whether a folder is only one disc of an album.
fn is_disc(folder: &str) -> bool {
    let f = folder.to_lowercase();
    let n = f.trim_start_matches("cd").trim_start_matches("disc").trim_start_matches("disk").trim();
    f != n && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
}

/// Which album a song is on, and by whom, going by its folders.
fn album(name: &str) -> (String, String) {
    let mut up = folder(name).split('/').rev().filter(|f| !f.is_empty() && !is_disc(f));
    let (album, by) = (up.next().unwrap_or_default(), up.next().unwrap_or_default());
    match album.split_once(" - ") {
        Some((who, what)) if by.is_empty() && !what.trim().is_empty() => (what.trim().into(), who.trim().into()),
        _ => (album.replace('_', " "), by.replace('_', " ")),
    }
}

/// Sorts all files into what the library shows, the latest first.
pub fn sort(files: &[File], from: &HashMap<String, From>, known: &[Known]) -> Vec<Item> {
    let known: HashMap<(&str, &str), &Known> = known.iter().map(|k| ((&k.job[..], &k.file[..]), k)).collect();
    // How many without a number or a year of their own there are in a folder.
    let mut loose: HashMap<(&str, &str), usize> = HashMap::new();
    let is_loose = |f: &File| !kinds::is_sound(&f.name) && f.named.as_ref().is_some_and(|n| n.episode == 0 && n.year == 0);
    for f in files.iter().filter(|f| is_loose(f) && !folder(&f.name).is_empty() && !is_sample(f)) {
        *loose.entry((&f.job, folder(&f.name))).or_default() += 1;
    }
    let mut all: BTreeMap<String, Item> = BTreeMap::new();
    let nothing = (From::default(), Known::default());
    for f in files {
        let Some(named) = f.named.as_ref().filter(|_| !is_sample(f)) else { continue };
        let from = from.get(&f.job).unwrap_or(&nothing.0);
        let k = known.get(&(&f.job[..], &f.name[..])).copied().unwrap_or(&nothing.1);
        let whole = known.get(&(&f.job[..], "")).copied().unwrap_or(&nothing.1);
        let (at, length) = from.left.iter().find(|l| l.0 == f.name).map_or((0.0, k.length), |l| (l.1, l.2));
        let entry = |name: String, season, episode| Entry {
            job: f.job.clone(),
            file: f.name.clone(),
            name,
            season,
            episode,
            size: f.size,
            length,
            at,
            seen: k.seen > 0,
            keep: k.keep || whole.keep,
            ended: from.ended,
            turn: f.turn,
        };
        let said = |kind| k.called.kind == kind;
        let (kind, id, title, year, by, e);
        // What's new in a playlist is with what was there of it.
        let listed = f.turn > 0 && kinds::is_sound(&f.name);
        if !from.follow.is_empty() && k.called.kind.is_empty() && !listed {
            (kind, id) = ("channel", from.follow.clone());
            (title, year, by) = (from.from.clone(), 0, String::new());
            e = entry(as_titled(&f.name), 0, 0);
        } else if kinds::is_sound(&f.name) {
            let (album, who) = album(&f.name);
            by = if who.is_empty() { from.by.clone() } else { who };
            title = if album.is_empty() { named.title.clone() } else { album };
            let alone = folder(&f.name).is_empty();
            (kind, id, year) = ("music", format!("{}/{}{}", key(&by), key(&title), if alone { &f.job[..] } else { "" }), 0);
            e = entry(stem(&f.name).into(), 0, 0);
        } else {
            let Named { title: t, year: y, season, episode, own } = corrected(named, &k.called);
            let together = loose.get(&(&f.job, folder(&f.name))).copied().unwrap_or(0) > 1 && is_loose(f) && !said("film");
            if together && !said("series") {
                let above = names::read(&format!("{}.mkv", folder(&f.name).rsplit('/').next().unwrap_or_default()), "");
                (kind, title, year, by) = ("series", above.title, above.year, String::new());
                e = entry(as_titled(&f.name), above.season, 0);
            } else if episode > 0 || said("series") {
                (kind, title, year, by) = ("series", t, y, String::new());
                e = entry(own, season, episode);
            } else {
                (kind, title, year, by) = ("film", t, y, String::new());
                e = entry(title.clone(), 0, 0);
            }
            // The same film twice is one of each.
            id = if kind == "film" { format!("{}/{}", f.job, f.name) } else { key(&title) };
        }
        let item =
            all.entry(format!("{kind}:{id}")).or_insert_with_key(|id| Item { id: id.clone(), kind, title, by, ..Default::default() });
        item.year = item.year.max(year);
        item.added = item.added.max(from.ended);
        item.entries.push(e);
    }
    let mut all: Vec<Item> = all.into_values().collect();
    for i in &mut all {
        match i.kind {
            "channel" => i.entries.sort_by(|a, b| b.ended.cmp(&a.ended).then_with(|| natural(&a.name, &b.name))),
            "series" => i.entries.sort_by(|a, b| (a.season, a.episode).cmp(&(b.season, b.episode)).then_with(|| natural(&a.file, &b.file))),
            // A playlist's songs, and then those that came to it later.
            _ if i.entries.iter().any(|e| e.turn > 0) => i.entries.sort_by_key(|e| (e.ended, e.turn)),
            _ => i.entries.sort_by(|a, b| natural(&a.file, &b.file)),
        }
    }
    all.sort_by(|a, b| b.added.cmp(&a.added).then_with(|| natural(&a.title, &b.title)));
    all
}

/// A video's name as its site has it.
fn as_titled(name: &str) -> String {
    let s = stem(name);
    match s.rsplit_once(" [") {
        Some((title, id)) if id.ends_with(']') && !id.contains(' ') && !title.is_empty() => title.into(),
        _ => s.into(),
    }
}

fn corrected(n: &Named, c: &Called) -> Named {
    let or = |a: i64, b: i64| if a > 0 { a } else { b };
    Named {
        title: if c.title.is_empty() { n.title.clone() } else { c.title.clone() },
        year: or(c.year, if c.title.is_empty() { n.year } else { 0 }),
        season: if c.kind == "film" { 0 } else { or(c.season, n.season) },
        episode: if c.kind == "film" { 0 } else { or(c.episode, n.episode) },
        own: n.own.clone(),
    }
}

/// "2" before "10".
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut a, mut b) = (a, b);
    let digits = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    loop {
        let (na, nb) = (digits(a), digits(b));
        let (x, y);
        if na > 0 && nb > 0 {
            let (da, db) = (a[..na].trim_start_matches('0'), b[..nb].trim_start_matches('0'));
            let by = da.len().cmp(&db.len()).then_with(|| da.cmp(db));
            if by.is_ne() {
                return by;
            }
            (a, b) = (&a[na..], &b[nb..]);
            continue;
        }
        (x, y) = (a.chars().next(), b.chars().next());
        match (x, y) {
            (Some(x), Some(y)) => {
                let by = x.to_lowercase().cmp(y.to_lowercase());
                if by.is_ne() {
                    return by;
                }
                (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]);
            }
            _ => return x.is_some().cmp(&y.is_some()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(job: &str, names: &[&str]) -> Vec<File> {
        read(names.iter().map(|n| (n.to_string(), n.into(), 1 << 30)).collect(), job, "The job")
    }

    fn sorted(files: &[File], from: &[(&str, From)], known: &[Known]) -> Vec<Item> {
        sort(files, &from.iter().map(|(j, f)| (j.to_string(), f.clone())).collect(), known)
    }

    #[test]
    fn a_series_from_several_downloads() {
        let mut all = files("a", &["Harbour.Lights.S01E02.mkv", "Harbour.Lights.S01E02.srt"]);
        all.extend(files("b", &["harbour lights/Season 1/Episode 10.mkv", "harbour lights/Season 1/Episode 1.mkv"]));
        all.extend(files("c", &["The.Long.Way.2019.1080p.mkv", "Sample/sample.mkv"]));
        all.last_mut().unwrap().size = 5 << 20;
        let from = From { ended: 5, left: vec![("Harbour.Lights.S01E02.mkv".into(), 60.0, 600.0)], ..Default::default() };
        let known =
            Known { job: "b".into(), file: "harbour lights/Season 1/Episode 1.mkv".into(), seen: 9, length: 700.0, ..Default::default() };
        let items = sorted(&all, &[("a", from)], &[known]);
        assert_eq!(
            items.iter().map(|i| (i.kind, &i.title[..], i.year)).collect::<Vec<_>>(),
            [("series", "Harbour Lights", 0), ("film", "The Long Way", 2019)]
        );
        let e: Vec<_> = items[0].entries.iter().map(|e| (e.season, e.episode, e.seen, e.at, e.length)).collect();
        assert_eq!(e, [(1, 1, true, 0.0, 700.0), (1, 2, false, 60.0, 600.0), (1, 10, false, 0.0, 0.0)]);
    }

    #[test]
    fn channels_music_and_lectures() {
        let mut all = files("v1", &["Bread [abcdefghijk].mp4"]);
        all.extend(files("v2", &["Soup [abcdefghijl].mp4"]));
        all.extend(files("m", &["The Band/First Light/CD1/02 - Two.mp3", "The Band/First Light/CD1/01 - One.mp3"]));
        all.extend(files("n", &["The Band - Later/1.flac"]));
        all.extend(files("s", &["Song.m4a"]));
        all.extend(files("l", &["Physics/2 Waves.mp4", "Physics/10 Light.mp4", "Physics/1 Sound.mp4"]));
        let of = |ended| From { follow: "k".into(), from: "Kitchen".into(), ended, ..Default::default() };
        let song = From { by: "Someone".into(), ..Default::default() };
        let items = sorted(&all, &[("v1", of(1)), ("v2", of(2)), ("s", song)], &[]);
        let find = |t: &str| items.iter().find(|i| i.title == t).unwrap_or_else(|| panic!("{t}: {items:?}"));
        assert_eq!((find("Kitchen").kind, &find("Kitchen").entries[0].name[..], &find("Kitchen").id[..]), ("channel", "Soup", "channel:k"));
        assert_eq!((find("First Light").by.as_str(), find("First Light").entries.len()), ("The Band", 2));
        assert_eq!(find("First Light").entries[0].name, "01 - One");
        assert_eq!((find("Later").by.as_str(), find("Song").by.as_str(), find("Song").kind), ("The Band", "Someone", "music"));
        let names: Vec<_> = find("Physics").entries.iter().map(|e| &e.name[..]).collect();
        assert_eq!((find("Physics").kind, names), ("series", vec!["1 Sound", "2 Waves", "10 Light"]));
    }

    #[test]
    fn the_user_knows_better() {
        let all = files("a", &["Harbour.S01E02.mkv", "Odd.mkv"]);
        let called = |file: &str, called| Known { job: "a".into(), file: file.into(), called, ..Default::default() };
        let known = [
            called("Harbour.S01E02.mkv", Called { kind: "film".into(), title: "Harbour".into(), year: 1999, ..Default::default() }),
            called(
                "Odd.mkv",
                Called { kind: "series".into(), title: "Harbour Lights".into(), season: 2, episode: 3, ..Default::default() },
            ),
        ];
        let items = sorted(&all, &[], &known);
        assert_eq!((items[0].kind, &items[0].title[..], items[0].year), ("film", "Harbour", 1999));
        assert_eq!(
            (items[1].kind, &items[1].title[..], items[1].entries[0].season, items[1].entries[0].episode),
            ("series", "Harbour Lights", 2, 3)
        );
    }

    #[test]
    fn numbers_count_as_such() {
        let mut v = vec!["b10", "a2", "A10", "b9", "a02x", "b"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["a2", "a02x", "A10", "b", "b9", "b10"]);
    }

    #[test]
    fn five_thousand_are_sorted_at_once() {
        let many: Vec<String> =
            (0..5000).map(|n| format!("Show {}/Season {}/Episode {}.mkv", n / 100, n / 10 % 10 + 1, n % 10 + 1)).collect();
        let all = files("a", &many.iter().map(String::as_str).collect::<Vec<_>>());
        let start = std::time::Instant::now();
        assert_eq!(sorted(&all, &[], &[]).len(), 50);
        assert!(start.elapsed() < std::time::Duration::from_secs(1), "{:?}", start.elapsed());
    }
}
