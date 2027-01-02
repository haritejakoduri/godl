//! What goes in a backup, one kind of thing after another.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

use super::{Daemon, Loading, Packing, Section, Seen, parts_of};
use crate::{
    backup::without_login,
    browsers,
    connections::{Connection, Kind},
    daemon::{files, follow as following},
    disk,
    iptv::Kept,
    jobreq, kinds, paths, reqhdr, songs, sponsor,
    store::{
        self, Job, JobOptions, JobStatus, JobType, Missing, Settings, Song, SongFolder, VIA_TORBOX, Watched,
        follow::{About, Feed, Follow, Pause, Video},
        had::Kind as Had,
        library::{Called, Known},
    },
};

/// In the order they're loaded: channels that are followed look for the
/// downloads of their videos, and so does what's known of films.
pub(super) const SECTIONS: &[&dyn Section] = &[&TheSettings, &History, &Library, &Before, &Follows, &Servers, &Logins, &TvLists];

/// Reads a list one by one, as one that makes no sense is no reason to do
/// without the others.
fn each<T: DeserializeOwned>(data: Value, most: usize) -> Result<Vec<T>> {
    let Value::Array(all) = data else { bail!("it’s damaged") };
    Ok(all.into_iter().take(most).filter_map(|v| serde_json::from_value(v).ok()).collect())
}

/// Every one's text by this name.
fn texts<'a>(data: &'a Value, name: &'a str) -> impl Iterator<Item = &'a str> {
    data.as_array().into_iter().flatten().filter_map(move |v| v[name].as_str()).filter(|s| !s.is_empty())
}

// ---------- settings ----------

struct TheSettings;

/// How godl is opened on a computer stays as it is there: a file mustn't
/// open it to anyone.
const STAY: &[&str] = &["WebUI", "WebUIPort", "WebUINetwork", "WebUIHTTPS"];
/// What's secret, or would send what godl does by way of somebody else.
const SECRET: &[(&str, &str)] = &[
    ("WebUIPassword", "The password to open godl from other devices"),
    ("WebUIUsername", ""),
    ("TorBoxAPIKey", "The TorBox key"),
    ("ArchivePasswords", "The passwords for archives"),
    ("FilmKey", "The key for film posters"),
    ("Proxy", "The proxy"),
    ("SignInWith", "The browser whose sign-in video sites get"),
];

fn has_login(proxy: &str) -> bool {
    proxy.contains('@')
}

impl Section for TheSettings {
    fn name(&self) -> &'static str {
        "settings"
    }

    fn part(&self) -> &'static str {
        "settings"
    }

    fn pack(&self, d: &Daemon, out: &mut Packing) -> Result<Value> {
        let mut all = serde_json::to_value(d.settings())?;
        let map = all.as_object_mut().context("no settings")?;
        STAY.iter().for_each(|k| drop(map.remove(*k)));
        for (k, what) in SECRET {
            let v = map.get(*k).and_then(Value::as_str).unwrap_or_default();
            let secret = *k != "SignInWith" && (*k != "Proxy" || has_login(v));
            if v.is_empty() || (secret && !out.secrets) {
                if !v.is_empty() && !what.is_empty() {
                    out.again.push(what.to_string());
                }
                map.remove(*k);
            }
        }
        Ok(all)
    }

    fn look(&self, data: &Value, seen: &mut Seen) {
        seen.count += data.as_object().map_or(0, Map::len);
        let there = |k: &str| data[k].as_str().is_some_and(|v| !v.is_empty());
        seen.secrets.extend(SECRET.iter().filter(|(k, what)| !what.is_empty() && there(k)).map(|(_, what)| what.to_string()));
    }

    fn load(&self, d: &Arc<Daemon>, data: Value, to: &mut Loading) -> Result<()> {
        let Value::Object(data) = data else { bail!("it’s damaged") };
        let mut all = serde_json::to_value(d.settings())?;
        for (k, v) in data {
            let known = all.get(&k).is_some() && !STAY.contains(&&k[..]);
            let secret = SECRET.iter().any(|(s, _)| *s == k);
            if !known || (secret && (!to.secrets || v.as_str().is_none_or(str::is_empty))) {
                continue;
            }
            // One that's another kind of value now stays as it is here.
            let before = std::mem::replace(&mut all[&k], v);
            if serde_json::from_value::<Settings>(all.clone()).is_err() {
                all[&k] = before;
            }
        }
        let mut s: Settings = serde_json::from_value(all)?;
        if browsers::name(&s.sign_in_with).is_none() {
            s.sign_in_with.clear();
        }
        if sponsor::Mode::of(&s.sponsors) == sponsor::Mode::Off {
            s.sponsors.clear();
        }
        let mut folder = |dir: &str| {
            let found = if dir.is_empty() { None } else { to.places.folder(d, dir) };
            if found.is_none() && !dir.is_empty() {
                to.notes.push(format!("The folder “{dir}” isn’t here, so the usual one is used in its place."));
            }
            found.map(|f| paths::to_string(&f)).unwrap_or_default()
        };
        s.download_dir = folder(&s.download_dir);
        let sort: BTreeMap<_, _> = s.sort_folders.into_iter().filter(|(k, _)| kinds::is_kind(k)).collect();
        s.sort_folders = sort.into_iter().map(|(k, dir)| (k, folder(&dir))).filter(|(_, dir)| !dir.is_empty()).collect();
        to.settings = Some(s);
        to.added += 1;
        Ok(())
    }
}

// ---------- the list of downloads ----------

struct History;

const MOST_JOBS: usize = 20_000;
/// How many files of one download are looked for.
const MOST_FILES: usize = 1000;

/// A download as an entry of the list. What it's doing isn't in it, nor
/// where its unfinished files are: they aren't in a backup.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Entry {
    id: String,
    kind: String,
    source: String,
    output: String,
    format: String,
    concurrency: i64,
    limit_rate: i64,
    sha256: String,
    status: String,
    total: i64,
    info_hash: String,
    paths: Vec<String>,
    error: String,
    created: i64,
    title: String,
    torrent_files: String,
    seed_ratio: f64,
    seed_time_sec: i64,
    via: String,
    torbox_only: bool,
    torbox_stays: bool,
    single: bool,
    fresh: bool,
    ended: i64,
    files: i64,
    watched: Vec<Watched>,
    from: String,
    part: Option<[f64; 2]>,
    song: Option<Song>,
    pictures: bool,
    chosen: Vec<usize>,
    sponsors: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    to_telegram: Option<bool>,
    folder: Option<SongFolder>,
    missing: Vec<Missing>,
    /// Only in a locked file.
    headers: Vec<String>,
    cookies_from_browser: String,
}

/// With the links taken out, which may have a login in them.
fn without_links(error: &str) -> String {
    error.split(' ').map(|w| if w.contains("://") { "(link)" } else { w }).collect::<Vec<_>>().join(" ")
}

/// Headers that say who the user is, as far as they're worded right.
fn headers(all: Vec<String>, wanted: bool) -> Vec<String> {
    all.into_iter().filter(|h| wanted && reqhdr::parse_header(h).is_ok()).take(50).collect()
}

fn cookies(browser: String, wanted: bool) -> String {
    if wanted && browsers::name(&browser).is_some() { browser } else { String::new() }
}

impl Entry {
    /// `None` for one that couldn't be gone on with without what's secret.
    fn of(j: Job, secrets: bool) -> Option<Self> {
        let finished = j.status.finished() || matches!(j.status, JobStatus::Failed | JobStatus::Canceled);
        let title = j.name();
        let mut source = j.source;
        // A .torrent file stays behind, but peers have what's in it.
        if j.kind == JobType::Torrent && !source.starts_with("magnet:") && !jobreq::is_web(&source) {
            source = match &j.info_hash[..] {
                "" if finished => paths::base_name(&source),
                "" => return None,
                hash => {
                    let name = percent_encoding::utf8_percent_encode(&title, percent_encoding::NON_ALPHANUMERIC);
                    format!("magnet:?xt=urn:btih:{hash}&dn={name}")
                }
            };
        }
        if !secrets {
            let (without, had) = without_login(&source);
            if !finished && (had || !j.options.headers.is_empty()) {
                return None;
            }
            source = without;
        }
        // Its channel has another number elsewhere.
        // And which videos an export had is in a file that stays behind.
        if (j.options.channel != 0 || j.options.listed > 0) && !finished {
            return None;
        }
        let o = j.options;
        Some(Self {
            id: j.id,
            kind: j.kind.as_str().into(),
            source,
            output: j.output,
            format: j.format,
            concurrency: j.concurrency,
            limit_rate: j.limit_rate,
            sha256: j.sha256,
            status: j.status.as_str().into(),
            total: j.bytes_total,
            info_hash: j.info_hash,
            paths: j.resolved_paths.into_iter().take(MOST_FILES).collect(),
            error: if secrets { j.error_msg } else { without_links(&j.error_msg) },
            created: j.created_at.timestamp(),
            title,
            torrent_files: o.torrent_files,
            seed_ratio: o.seed_ratio,
            seed_time_sec: o.seed_time_sec,
            via: o.via,
            torbox_only: o.torbox_only,
            torbox_stays: o.torbox_stays,
            single: o.single,
            fresh: o.fresh,
            ended: o.ended,
            files: o.files,
            watched: o.watched,
            from: o.from,
            part: o.part,
            song: o.song,
            pictures: o.pictures,
            chosen: o.chosen,
            sponsors: o.sponsors,
            to_telegram: o.to_telegram,
            folder: o.folder,
            missing: o
                .missing
                .into_iter()
                .map(|m| Missing { link: if secrets { m.link } else { without_login(&m.link).0 }, ..m })
                .collect(),
            headers: headers(o.headers, secrets),
            cookies_from_browser: cookies(o.cookies_from_browser, secrets),
        })
    }

    /// As a job for this list, or `None` if it makes no sense.
    fn job(self, d: &Daemon, to: &mut Loading, taken: &HashSet<String>) -> Option<Job> {
        let kind = JobType::parse(&self.kind)?;
        let mut status = match JobStatus::parse(&self.status)? {
            JobStatus::Seeding => JobStatus::Completed,
            s @ (JobStatus::Completed | JobStatus::Failed | JobStatus::Canceled) => s,
            _ => JobStatus::Paused,
        };
        let over = status != JobStatus::Paused;
        let magnet = self.source.starts_with("magnet:?");
        let web = jobreq::is_web(&self.source);
        let plain = !self.source.contains(char::is_control) && self.source.len() < 16 << 10;
        let fits = match kind {
            JobType::Social => web,
            // A recording's is "tv:" and the channel's name.
            JobType::Url => web || (over && self.source.starts_with("tv:")),
            // A file's name says only what it was.
            JobType::Torrent => magnet || web || (over && !self.source.contains(['/', '\\'])),
            JobType::WebDav => self.source.split_once(":/").is_some_and(|(name, _)| is_name(name)),
        };
        if !fits || !plain || following::check(&self.format, 0).is_err() {
            return None;
        }
        let home = d.downloads().ok()?;
        let whole = |dir: &str| if dir.is_empty() { None } else { Some(dir.to_string()) };
        let mut options = JobOptions {
            title: self.title.chars().take(500).collect(),
            torrent_files: self.torrent_files,
            seed_ratio: self.seed_ratio.max(0.0),
            seed_time_sec: self.seed_time_sec.max(0),
            torbox_only: self.torbox_only && self.via == VIA_TORBOX,
            torbox_stays: self.torbox_stays && self.via == VIA_TORBOX,
            via: if self.via == VIA_TORBOX { self.via } else { String::new() },
            single: self.single,
            fresh: self.fresh && status == JobStatus::Completed,
            ended: self.ended.max(0),
            files: self.files.max(0),
            // Not which channel it's of: what's kept of one deletes files.
            from: self.from.chars().take(200).collect(),
            part: self.part.filter(|[from, to]| (0.0..*to).contains(from) && to.is_finite()),
            // Its cover would be fetched from wherever the file says.
            song: self.song.map(|s| Song { cover: String::new(), ..s }),
            pictures: self.pictures,
            chosen: self.chosen.into_iter().take(1000).collect(),
            sponsors: Some(self.sponsors).filter(|s| ["off", "skip", "cut"].contains(&&s[..])).unwrap_or_default(),
            to_telegram: self.to_telegram,
            folder: self.folder.and_then(song_folder),
            missing: self
                .missing
                .into_iter()
                .filter(|m| m.link.is_empty() || jobreq::is_web(&m.link))
                .filter(plain_link)
                .take(1000)
                .collect(),
            headers: headers(self.headers, to.secrets),
            cookies_from_browser: cookies(self.cookies_from_browser, to.secrets),
            ..Default::default()
        };
        self.watched.iter().take(50).filter(|w| w.file.len() < 2000).for_each(|w| options.leave(&w.file, w.at, w.length));
        let mut resolved = vec![];
        let output = if kind == JobType::Url {
            let (dir, _) = self.output.trim_end_matches(['/', '\\']).rsplit_once(['/', '\\'])?;
            let dir = whole(dir).and_then(|dir| to.places.folder(d, &dir)).unwrap_or(home);
            let name = to.places.name(&self.output)?;
            let there = |n: &str| disk::wait(|| dir.join(n).symlink_metadata()).ok();
            let mut names = (1..).map(|n| if n == 1 { name.clone() } else { numbered(&name, n) });
            // What's there may be another file of that name, and is neither
            // written over nor taken for this one.
            let its = |n: &str| match there(n) {
                Some(m) => status == JobStatus::Completed && m.is_file() && m.len() as i64 == self.total,
                None => over || !taken.contains(&paths::to_string(&dir.join(n))),
            };
            paths::to_string(&dir.join(names.find(|n| its(n))?))
        } else {
            let dir = whole(&self.output).and_then(|dir| to.places.folder(d, &dir)).unwrap_or(home);
            if status == JobStatus::Completed {
                resolved = disk::wait(|| still_there(d, kind, &dir, &self.output, &self.paths, self.total, to.places.windows));
            }
            paths::to_string(&dir)
        };
        let error: String = self.error.chars().take(2000).collect();
        if status == JobStatus::Failed && error.is_empty() {
            status = JobStatus::Canceled;
        }
        let hex = |s: &str, n: &[usize]| n.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit());
        let created = when(self.created);
        Some(Job {
            format: self.format,
            concurrency: self.concurrency.clamp(1, 64),
            limit_rate: self.limit_rate.max(0),
            sha256: if hex(&self.sha256, &[64]) { self.sha256 } else { String::new() },
            status,
            bytes_total: self.total.max(0),
            bytes_done: if status == JobStatus::Completed { self.total.max(0) } else { 0 },
            info_hash: if hex(&self.info_hash, &[40, 64]) { self.info_hash } else { String::new() },
            resolved_paths: resolved,
            error_msg: error,
            created_at: created,
            updated_at: created,
            options,
            ..Job::new(d.store.new_id().ok()?, kind, self.source, output)
        })
    }
}

fn plain_link(m: &Missing) -> bool {
    !m.link.contains(char::is_control) && m.link.len() < 16 << 10 && m.at >= 0
}

/// It and its playlist file are to be in the output folder, and nowhere else.
fn song_folder(f: SongFolder) -> Option<SongFolder> {
    let stem = f.file.strip_suffix(".m3u8")?;
    let fits = |n: &str| songs::safe(n) == n && !n.starts_with('.');
    ((f.name.is_empty() || fits(&f.name)) && fits(stem) && (0..=9).contains(&f.digits)).then_some(f)
}

fn numbered(name: &str, n: usize) -> String {
    let (stem, ext) = name.rfind('.').filter(|i| *i > 0).map_or((name, ""), |i| name.split_at(i));
    format!("{stem} ({n}){ext}")
}

/// Not from a time to come, which would stay on top for good.
fn when(at: i64) -> DateTime<Local> {
    let now = Local::now();
    DateTime::from_timestamp(at, 0).map(DateTime::<Local>::from).filter(|t| *t < now).unwrap_or(now)
}

/// Those of a download's files that are in this folder too, as they are if
/// the user has copied them. Removing a download with its files deletes
/// these, so a folder counts only if there's exactly as much in it.
fn still_there(d: &Daemon, kind: JobType, dir: &Path, was: &str, files: &[String], total: i64, windows: bool) -> Vec<String> {
    let mut found = vec![];
    for f in files.iter().take(MOST_FILES) {
        let Some(parts) = parts_of(f, windows) else { continue };
        let below = match kind {
            JobType::Torrent => Some(&parts[..]).filter(|p| p.len() == 1),
            _ => parts_of(was, windows).and_then(|w| parts.strip_prefix(&w[..])).filter(|p| !p.is_empty()),
        };
        let Some(below) = below.filter(|b| !b.iter().any(|p| p.starts_with('.'))) else { continue };
        let path = below.iter().fold(dir.to_path_buf(), |p, b| p.join(paths::usable(b)));
        let Ok(m) = path.symlink_metadata() else { continue };
        let of_torrent = kind == JobType::Torrent && (m.is_dir() || m.is_file());
        if (of_torrent || m.is_file()) && !d.folders.is_private(&path) {
            found.push(path);
        }
    }
    if kind == JobType::Torrent {
        let mut all = vec![];
        found.iter().for_each(|p| files::walk(p, &mut all));
        if total <= 0 || all.iter().map(|(_, size)| size).sum::<i64>() != total {
            return vec![];
        }
        return found.iter().map(|p| paths::base_name(&paths::to_string(p))).collect();
    }
    found.iter().map(|p| paths::to_string(p)).collect()
}

/// What two entries for the same download have in common.
fn same_as(j: &Job) -> (JobType, String, String) {
    if j.kind == JobType::Torrent && !j.info_hash.is_empty() {
        return (j.kind, j.info_hash.to_lowercase(), String::new());
    }
    (j.kind, without_login(&j.source).0, j.format.clone())
}

impl Section for History {
    fn name(&self) -> &'static str {
        "history"
    }

    fn part(&self) -> &'static str {
        "history"
    }

    fn pack(&self, d: &Daemon, out: &mut Packing) -> Result<Value> {
        let all = d.store.jobs()?;
        // The newest, if they're too many.
        let old = all.len().saturating_sub(MOST_JOBS);
        let entries: Vec<_> = all.into_iter().skip(old).map(|j| Entry::of(j, out.secrets)).collect();
        match entries.iter().filter(|e| e.is_none()).count() {
            0 => {}
            1 => out.again.push("One unfinished download, which needs a login or its own file".into()),
            n => out.again.push(format!("{n} unfinished downloads, which need a login or a file of their own")),
        }
        Ok(serde_json::to_value(entries.into_iter().flatten().collect::<Vec<_>>())?)
    }

    fn look(&self, data: &Value, seen: &mut Seen) {
        seen.count += data.as_array().map_or(0, Vec::len);
        // The newest first, as the page has them.
        let mut names: Vec<_> = texts(data, "title").map(String::from).collect();
        names.reverse();
        seen.names.extend(names);
        if data.as_array().into_iter().flatten().any(|e| e["headers"].as_array().is_some_and(|h| !h.is_empty())) {
            seen.secrets.push("What some downloads sign in with".into());
        }
    }

    fn load(&self, d: &Arc<Daemon>, data: Value, to: &mut Loading) -> Result<()> {
        let here = d.store.jobs()?;
        let mut taken: HashSet<String> = here.iter().map(|j| j.output.clone()).collect();
        let mut known: HashMap<_, _> = here.iter().map(|j| (same_as(j), j)).collect();
        let (mut new, mut paused) = (vec![], 0);
        for e in each::<Entry>(data, MOST_JOBS)? {
            let was = e.id.clone();
            let Some(j) = e.job(d, to, &taken) else { continue };
            if let Some(k) = known.get_mut(&same_as(&j)) {
                if k.options.watched.is_empty() && !j.options.watched.is_empty() {
                    d.store.modify_job(&k.id, |k| k.options.watched = j.options.watched)?;
                }
                to.jobs.insert(was, k.id.clone());
                continue;
            }
            to.jobs.insert(was, j.id.clone());
            taken.insert(j.output.clone());
            paused += usize::from(j.status == JobStatus::Paused);
            new.push(j);
        }
        d.store.add_old_jobs(&new)?;
        to.added += new.len();
        match paused {
            0 => {}
            1 => to.note("One download wasn’t finished. It’s paused, and begins again once you resume it."),
            n => to.note(format!("{n} downloads weren’t finished. They’re paused, and begin again once you resume them.")),
        }
        Ok(())
    }
}

// ---------- what's known of films ----------

struct Library;

/// What the user calls a film, and whether it was watched or is kept.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Film {
    job: String,
    file: String,
    called: Called,
    length: f64,
    seen: bool,
    keep: bool,
}

impl Section for Library {
    fn name(&self) -> &'static str {
        "library"
    }

    fn part(&self) -> &'static str {
        "history"
    }

    fn pack(&self, d: &Daemon, _: &mut Packing) -> Result<Value> {
        let film = |k: Known| Film { job: k.job, file: k.file, called: k.called, length: k.length, seen: k.seen > 0, keep: k.keep };
        Ok(serde_json::to_value(d.store.library()?.into_iter().map(film).collect::<Vec<_>>())?)
    }

    /// They're part of the downloads, which have been counted.
    fn look(&self, _: &Value, _: &mut Seen) {}

    fn load(&self, d: &Arc<Daemon>, data: Value, to: &mut Loading) -> Result<()> {
        let now = Local::now().timestamp();
        for f in each::<Film>(data, MOST_JOBS * 5)? {
            let Some(job) = to.jobs.get(&f.job).filter(|_| f.file.len() < 2000) else { continue };
            let called = f.called;
            let sound = matches!(&called.kind[..], "" | "film" | "series") && called.title.chars().count() <= 200;
            d.store.know(job, &f.file, |k| {
                if sound && k.called == Called::default() {
                    k.called = called;
                }
                if k.length <= 0.0 && f.length.is_finite() {
                    k.length = f.length.max(0.0);
                }
                // As if watched just now: the days until watched films are
                // deleted begin anew.
                if f.seen && k.seen == 0 {
                    k.seen = now;
                }
                k.keep |= f.keep;
            })?;
        }
        d.library.changed();
        Ok(())
    }
}

// ---------- what was downloaded before ----------

/// Also what's no longer in the list, so that none of it comes twice.
struct Before;

const MOST_BEFORE: usize = 200_000;

impl Section for Before {
    fn name(&self) -> &'static str {
        "before"
    }

    fn part(&self) -> &'static str {
        "history"
    }

    fn pack(&self, d: &Daemon, _: &mut Packing) -> Result<Value> {
        Ok(serde_json::to_value(d.store.everything_had()?)?)
    }

    fn look(&self, _: &Value, _: &mut Seen) {}

    fn load(&self, d: &Arc<Daemon>, data: Value, _: &mut Loading) -> Result<()> {
        let mut all = each::<(String, Had, i64)>(data, MOST_BEFORE)?;
        all.retain(|(what, ..)| !what.is_empty() && what.len() < 4000);
        all.iter_mut().for_each(|(.., at)| *at = when(*at).timestamp());
        d.store.add_had(&all)
    }
}

// ---------- what's followed ----------

struct Follows;

/// So many of a channel's videos are shown, and of the others godl only
/// needs to know that they aren't new.
const WHOLE: usize = 60;
const MOST_VIDEOS: usize = 20_000;
const MOST_PICTURE: usize = 200 << 10;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Followed {
    link: String,
    name: String,
    playlist: bool,
    picture: String,
    auto: bool,
    format: String,
    keep: i64,
    tell: bool,
    /// One from before there was a choice leaves it out.
    telegram: Option<bool>,
    output: String,
    created: i64,
    checked: i64,
    /// It's a podcast's or a site's own feed, and which of it is wanted.
    rss: bool,
    with: String,
    without: String,
    pause: Pause,
    /// The newest first, and the IDs of those before them.
    videos: Vec<Clip>,
    older: Vec<String>,
    /// Only in a locked file.
    headers: Vec<String>,
    cookies_from_browser: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Clip {
    id: String,
    link: String,
    title: String,
    duration: f64,
    found: i64,
    seen: store::follow::Seen,
    job: String,
    kept: bool,
    about: About,
}

/// A picture as the page may show it: no kind that can have a script in it.
fn picture(data: String) -> String {
    let fine = ["png", "jpeg", "webp", "gif"].iter().any(|k| data.starts_with(&format!("data:image/{k};base64,")));
    if fine && data.len() <= MOST_PICTURE { data } else { String::new() }
}

impl Section for Follows {
    fn name(&self) -> &'static str {
        "follows"
    }

    fn part(&self) -> &'static str {
        "follows"
    }

    fn pack(&self, d: &Daemon, out: &mut Packing) -> Result<Value> {
        let mut all = vec![];
        for f in d.store.follows()? {
            let (link, had) = without_login(&f.link);
            if !out.secrets && (had || !f.options.headers.is_empty()) {
                out.again.push(format!("What “{}” is followed with", f.name));
            }
            let mut videos: Vec<Clip> = d.store.follow_videos(&f.id, MOST_VIDEOS)?.into_iter().map(clip).collect();
            let older = videos.split_off(videos.len().min(WHOLE)).into_iter().map(|v| v.id).collect();
            all.push(Followed {
                link: if out.secrets { f.link } else { link },
                name: f.name,
                playlist: f.playlist,
                picture: picture(f.picture),
                auto: f.auto,
                format: f.format,
                keep: f.keep,
                tell: f.tell,
                telegram: Some(f.telegram),
                output: f.output,
                created: f.created,
                checked: f.checked,
                rss: f.feed.rss,
                with: f.feed.with,
                without: f.feed.without,
                pause: f.pause,
                videos,
                older,
                headers: headers(f.options.headers, out.secrets),
                cookies_from_browser: cookies(f.options.cookies_from_browser, out.secrets),
            });
        }
        Ok(serde_json::to_value(all)?)
    }

    fn look(&self, data: &Value, seen: &mut Seen) {
        seen.count += data.as_array().map_or(0, Vec::len);
        seen.names.extend(texts(data, "name").map(String::from));
        let signed = |f: &Value| {
            f["headers"].as_array().is_some_and(|h| !h.is_empty()) || f["cookies_from_browser"].as_str().is_some_and(|c| !c.is_empty())
        };
        if data.as_array().into_iter().flatten().any(signed) {
            seen.secrets.push("What some channels are followed with".into());
        }
    }

    fn load(&self, d: &Arc<Daemon>, data: Value, to: &mut Loading) -> Result<()> {
        let here = d.store.follows()?;
        let mut links: HashSet<String> = here.iter().map(|f| without_login(&f.link).0).collect();
        for f in each::<Followed>(data, 10 * following::MOST_FOLLOWED)? {
            if !jobreq::is_web(&f.link) || f.name.is_empty() || following::check(&f.format, f.keep).is_err() {
                continue;
            }
            if !links.insert(without_login(&f.link).0) {
                continue;
            }
            if here.len() + to.added >= following::MOST_FOLLOWED {
                to.note(format!("“{}” and those after it aren’t followed: that’s more than godl can follow.", f.name));
                break;
            }
            // That of a channel is found once its page is read.
            let words = |w: String| w.chars().take(500).collect();
            let link = if f.rss { f.link.clone() } else { String::new() };
            let feed = Feed { link, rss: f.rss, with: words(f.with), without: words(f.without), ..Default::default() };
            let output = if f.output.is_empty() { None } else { to.places.folder(d, &f.output) };
            if output.is_none() && !f.output.is_empty() {
                to.note(format!("“{}” saves to the usual folder, as its own isn’t here.", f.name));
            }
            let id = d.store.new_id()?;
            // The oldest first, as they were found.
            let older = f.older.into_iter().map(|id| Video { id, ..Default::default() });
            let new = f.videos.into_iter().map(|v| video(v, to)).chain(older).filter(|v| !v.id.is_empty()).take(MOST_VIDEOS);
            let mut videos: Vec<_> = new.collect();
            videos.reverse();
            d.store.add_videos(&id, &videos)?;
            d.store.save_follow(&Follow {
                id,
                link: f.link,
                name: f.name.chars().take(200).collect(),
                playlist: f.playlist,
                picture: picture(f.picture),
                auto: f.auto,
                format: f.format,
                keep: f.keep,
                tell: f.tell,
                telegram: f.telegram.unwrap_or(true),
                output: output.map(|o| paths::to_string(&o)).unwrap_or_default(),
                options: JobOptions {
                    headers: headers(f.headers, to.secrets),
                    cookies_from_browser: cookies(f.cookies_from_browser, to.secrets),
                    ..Default::default()
                },
                created: when(f.created).timestamp(),
                checked: when(f.checked).timestamp(),
                due: d.look_after(following::now(), 0, ""),
                feed,
                pause: Pause { since: f.pause.since.clamp(0, following::now()), ..f.pause },
                ..Default::default()
            })?;
            to.added += 1;
        }
        d.follower.wake.notify_one();
        Ok(())
    }
}

fn clip(v: Video) -> Clip {
    Clip {
        id: v.id,
        link: v.link,
        title: v.title,
        duration: v.duration,
        found: v.found,
        seen: v.seen,
        job: v.job,
        kept: v.kept,
        about: v.about,
    }
}

fn video(v: Clip, to: &Loading) -> Video {
    let web = jobreq::is_web(&v.link) || (v.about.torrent && v.link.starts_with("magnet:?"));
    Video {
        n: 0,
        id: if web { v.id } else { String::new() },
        link: v.link,
        title: v.title.chars().take(500).collect(),
        duration: if v.duration.is_finite() { v.duration.max(0.0) } else { 0.0 },
        found: when(v.found).timestamp(),
        seen: v.seen,
        job: to.jobs.get(&v.job).cloned().unwrap_or_default(),
        kept: v.kept,
        about: v.about,
    }
}

// ---------- servers ----------

struct Servers;

/// As "godl connection add" has it.
fn is_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn login_of(name: &str) -> String {
    format!("The login of the server “{name}”")
}

impl Section for Servers {
    fn name(&self) -> &'static str {
        "servers"
    }

    fn part(&self) -> &'static str {
        "servers"
    }

    fn pack(&self, d: &Daemon, out: &mut Packing) -> Result<Value> {
        let mut all = d.connections.list()?;
        for c in all.iter_mut().filter(|_| !out.secrets) {
            let (url, had) = without_login(&c.url);
            if had || !c.username.is_empty() || !c.password.is_empty() {
                out.again.push(login_of(&c.name));
            }
            (c.url, c.username, c.password) = (url, String::new(), String::new());
        }
        Ok(serde_json::to_value(all)?)
    }

    fn look(&self, data: &Value, seen: &mut Seen) {
        seen.count += data.as_array().map_or(0, Vec::len);
        for c in data.as_array().into_iter().flatten() {
            let Ok(c) = serde_json::from_value::<Connection>(c.clone()) else { continue };
            let (url, had) = without_login(&c.url);
            if had || !c.username.is_empty() || !c.password.is_empty() {
                seen.secrets.push(login_of(&c.name));
            }
            seen.names.push(format!("{} ({url})", c.name));
        }
    }

    fn load(&self, d: &Arc<Daemon>, data: Value, to: &mut Loading) -> Result<()> {
        let here = d.connections.list()?;
        for mut c in each::<Connection>(data, 500)? {
            let fits = if c.kind == Kind::Ftp { crate::remote::is(&c.url) } else { jobreq::is_web(&c.url) };
            if !is_name(&c.name) || !fits {
                continue;
            }
            if !to.secrets {
                (c.url, c.username, c.password) = (without_login(&c.url).0, String::new(), String::new());
            }
            let bare = c.password.is_empty() && c.username.is_empty();
            match here.iter().find(|h| h.name == c.name) {
                Some(h) if (&h.url, &h.username, &h.password, h.insecure) == (&c.url, &c.username, &c.password, c.insecure) => continue,
                Some(h) if bare && without_login(&h.url).0 == c.url => continue,
                Some(_) if !to.secrets || bare => {
                    to.note(format!("There’s another server called “{}” here, which stays as it is.", c.name));
                    continue;
                }
                _ => {}
            }
            d.connections.add(c)?;
            to.added += 1;
        }
        Ok(())
    }
}

/// The passwords for FTP and SFTP servers.
struct Logins;

const LOGINS: &str = "The passwords for FTP and SFTP servers";

impl Section for Logins {
    fn name(&self) -> &'static str {
        "logins"
    }

    fn part(&self) -> &'static str {
        "servers"
    }

    fn pack(&self, d: &Daemon, out: &mut Packing) -> Result<Value> {
        let all = d.keys.passwords()?;
        if !all.is_empty() && !out.secrets {
            out.again.push(LOGINS.into());
            return Ok(serde_json::json!({}));
        }
        Ok(serde_json::to_value(all)?)
    }

    fn look(&self, data: &Value, seen: &mut Seen) {
        let n = data.as_object().map_or(0, Map::len);
        seen.count += n;
        if n > 0 {
            seen.secrets.push(LOGINS.into());
        }
    }

    fn load(&self, d: &Arc<Daemon>, data: Value, to: &mut Loading) -> Result<()> {
        if to.secrets {
            let all: BTreeMap<String, String> = serde_json::from_value(data).context("it’s damaged")?;
            to.added += d.keys.add(all.into_iter().take(500).collect())?;
        }
        Ok(())
    }
}

struct TvLists;

impl Section for TvLists {
    fn name(&self) -> &'static str {
        "tv"
    }

    fn part(&self) -> &'static str {
        "servers"
    }

    fn pack(&self, d: &Daemon, out: &mut Packing) -> Result<Value> {
        let (all, left) = d.tv.list.kept(out.secrets)?;
        out.again.extend(left.iter().map(|name| format!("The TV channels “{name}”")));
        Ok(serde_json::to_value(all)?)
    }

    fn look(&self, data: &Value, seen: &mut Seen) {
        for l in each::<Kept>(data.clone(), 200).unwrap_or_default() {
            seen.count += 1;
            if l.is_secret() {
                seen.secrets.push(format!("The login of the TV channels “{}”", l.name));
            }
            seen.names.push(l.title());
        }
    }

    fn load(&self, d: &Arc<Daemon>, data: Value, to: &mut Loading) -> Result<()> {
        for l in each::<Kept>(data, 200)? {
            let name = l.title();
            if l.is_secret() && !to.secrets {
                to.note(format!("The TV channels “{name}” need their login and weren’t added."));
                continue;
            }
            match d.tv.list.add_kept(l) {
                Ok(new) => to.added += usize::from(new),
                Err(e) => to.note(format!("The TV channels “{name}” weren’t added: {e:#}")),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn songs_go_nowhere_but_in_their_folder() {
        let of = |name: &str, file: &str| song_folder(SongFolder { name: name.into(), file: file.into(), ..Default::default() }).is_some();
        assert!(of("Mix", "Mix.m3u8") && of("", "Mix.m3u8") && of("AC⧸DC", "AC⧸DC.m3u8"));
        for (name, file) in
            [("..", "x.m3u8"), ("a/b", "x.m3u8"), ("/etc", "x.m3u8"), ("Mix", "../x.m3u8"), ("Mix", "x.txt"), ("Mix", ".m3u8")]
        {
            assert!(!of(name, file), "{name} {file}");
        }
    }
}
