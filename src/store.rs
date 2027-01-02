//! Persists jobs and settings in a local sqlite database, so the daemon
//! survives restarts. The schema and the JSON field names are the ones
//! godl's earlier Go releases used: an upgrade opens the same database,
//! and has to be able to talk to the old daemon to replace it.

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local, TimeZone};
use rusqlite::{Connection, OptionalExtension, Row, params, types::Type as SqlType};
use serde::{Deserialize, Deserializer, Serialize};

use crate::{paths, social};

pub mod follow;
pub mod had;
pub mod library;

macro_rules! string_enum {
    ($(#[$m:meta])* $name:ident { $($var:ident = $s:literal),* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $s)] $var),* }
        impl $name {
            pub fn as_str(self) -> &'static str { match self { $(Self::$var => $s),* } }
            pub fn parse(s: &str) -> Option<Self> { match s { $($s => Some(Self::$var),)* _ => None } }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.pad(self.as_str()) }
        }
    };
}

string_enum!(JobType { Url = "url", Social = "social", Torrent = "torrent", WebDav = "webdav" });
string_enum!(
    /// `Seeding` is a finished torrent still uploading; it holds no
    /// concurrency slot.
    JobStatus {
        Queued = "queued",
        Active = "active",
        Paused = "paused",
        Completed = "completed",
        Seeding = "seeding",
        Failed = "failed",
        Canceled = "canceled",
    }
);

impl JobStatus {
    /// Whether everything the job fetches is on disk.
    pub fn finished(self) -> bool {
        matches!(self, Self::Completed | Self::Seeding)
    }
}

/// `null` as the default: what Go writes for an empty list.
pub(crate) fn nullable<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

fn is_zero_f(n: &f64) -> bool {
    *n == 0.0
}

fn is_false(b: &bool) -> bool {
    !b
}

/// How a torrent job is fetched; see [`JobOptions::via`].
pub const VIA_TORBOX: &str = "torbox";
pub const VIA_P2P: &str = "p2p";

/// A download that goes to the user's Telegram.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sending {
    pub state: SendState,
    /// Why it failed.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// The files that are there.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sent: Vec<String>,
    /// An album's cover and name are there, which its songs come after.
    #[serde(skip_serializing_if = "is_false")]
    pub headed: bool,
    /// Nobody asked for it: it's sent as the settings say.
    #[serde(skip_serializing_if = "is_false")]
    pub auto: bool,
    /// Since when it's in the queue, in Unix time.
    pub since: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SendState {
    #[default]
    Waiting,
    Sent,
    Failed,
}

/// The less common per-job settings, stored as one JSON column.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JobOptions {
    /// Extra "Name: value" request headers (url, social).
    #[serde(skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub headers: Vec<String>,
    /// A Netscape-format cookies.txt (url, social).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cookies_file: String,
    /// Passed to yt-dlp's --cookies-from-browser.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cookies_from_browser: String,
    /// Which of a torrent's files to download; see `torrent::Selection`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub torrent_files: String,
    /// Keep a finished torrent uploading until either limit is reached.
    #[serde(skip_serializing_if = "is_zero_f")]
    pub seed_ratio: f64,
    #[serde(skip_serializing_if = "is_zero")]
    pub seed_time_sec: i64,
    /// [`VIA_TORBOX`], or "" for godl's own client. On an add request it
    /// may also be [`VIA_P2P`], or "" to follow the TorBox setting; the
    /// daemon stores the answer.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub via: String,
    /// The torrent's ID in the TorBox account, so a resume finds it.
    #[serde(skip_serializing_if = "is_zero")]
    pub torbox_id: i64,
    /// TorBox is to have it, and nothing of it comes here.
    #[serde(skip_serializing_if = "is_false")]
    pub torbox_only: bool,
    /// godl added it to the account, where it wasn't before. Only then may
    /// godl take it out again; not set if that couldn't be told.
    #[serde(skip_serializing_if = "is_false")]
    pub torbox_own: bool,
    /// The user put it in the account to have it there, so that godl never
    /// takes it out by itself, not even once it has been downloaded.
    #[serde(skip_serializing_if = "is_false")]
    pub torbox_stays: bool,
    /// What a video is called, which is known well before it has a file.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// Files begun and not finished, which removing the job has to know of
    /// (social, webdav).
    #[serde(skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub begun: Vec<String>,
    /// Only the video a link is to, and not the list it's in.
    #[serde(skip_serializing_if = "is_false")]
    pub single: bool,
    /// Finished, and not opened since.
    #[serde(skip_serializing_if = "is_false")]
    pub fresh: bool,
    /// When it finished, in Unix time.
    #[serde(skip_serializing_if = "is_zero")]
    pub ended: i64,
    /// How many files a torrent or folder came to, once it's here.
    #[serde(skip_serializing_if = "is_zero")]
    pub files: i64,
    /// Where each film of its was left, the latest last.
    #[serde(skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub watched: Vec<Watched>,
    /// The TV channel it records, and until when in Unix time, 0 being
    /// until it's stopped (url).
    #[serde(skip_serializing_if = "is_zero")]
    pub channel: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub until: i64,
    /// The ID of the channel or playlist it's a new video of, and its name.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub follow: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub from: String,
    /// It was paused along with its channel, and goes on along with it.
    #[serde(skip_serializing_if = "is_false")]
    pub held: bool,
    /// Not before this, in Unix time.
    #[serde(skip_serializing_if = "is_zero")]
    pub start_at: i64,
    /// Only over Wi-Fi, whatever the settings say.
    #[serde(skip_serializing_if = "is_false")]
    pub wifi: bool,
    /// The user wants it at once: neither the settings nor the two above
    /// hold it back.
    #[serde(skip_serializing_if = "is_false")]
    pub now: bool,
    /// It failed as its site took godl for a bot, and is tried again once
    /// that may be asked (social).
    #[serde(skip_serializing_if = "is_false")]
    pub again: bool,
    /// Goes in the folder of its kind once it's known what it is (torrent,
    /// webdav).
    #[serde(skip_serializing_if = "is_false")]
    pub sort: bool,
    /// It's all here, and was being unpacked.
    #[serde(skip_serializing_if = "is_false")]
    pub unpacking: bool,
    /// The folders it was unpacked into.
    #[serde(skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub unpacked: Vec<String>,
    /// Something to know about one that's here, such as why it couldn't be
    /// unpacked.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// Leaves out what was downloaded before (social, a list).
    #[serde(skip_serializing_if = "is_false")]
    pub only_new: bool,
    /// How many videos of a list there are where only godl knows which: they
    /// came from an export, and are in a file of its own (social).
    #[serde(skip_serializing_if = "is_zero")]
    pub listed: i64,
    /// Only this part of a video, from and to in seconds (social).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<[f64; 2]>,
    /// The pictures of a post, and not its video (social), and which of
    /// them: counted from 1, or none for all.
    #[serde(skip_serializing_if = "is_false")]
    pub pictures: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub chosen: Vec<usize>,
    /// What's written into the file (social, url).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub song: Option<Song>,
    /// The folder below its output that the songs of a list go in (social).
    /// None for what was begun before there were any, which stays in its
    /// place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<SongFolder>,
    /// Those of a list that couldn't be had, and whether only they are tried
    /// again (social).
    #[serde(skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub missing: Vec<Missing>,
    #[serde(skip_serializing_if = "is_false")]
    pub only_missing: bool,
    /// Its place among those that wait, the lowest first. One nobody moved
    /// has 0, and goes by its age.
    #[serde(skip_serializing_if = "is_zero")]
    pub turn: i64,
    /// What it's to be called once it's here.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub rename: String,
    /// What a renamed torrent was called, which it's checked by.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub was: String,
    /// The server's own mark of the file's version (url).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub etag: String,
    /// What became of sending it to the user's Telegram, if it's sent there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram: Option<Sending>,
    /// Whether it's to be sent there once it's here, where that isn't what
    /// the settings say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_telegram: Option<bool>,
    /// What's done about a video's sponsor parts, "off", "skip" or "cut",
    /// where that isn't what the settings say (social).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sponsors: String,
    /// Where they are, found once the video was here: by its ID, from and to
    /// in seconds.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "nullable")]
    pub sponsor_parts: BTreeMap<String, Vec<[f64; 2]>>,
}

/// Where an album's or a playlist's songs are kept together.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SongFolder {
    /// Empty if they're in the output folder itself, which has that name.
    pub name: String,
    /// The playlist file in it.
    pub file: String,
    /// How many digits an album's songs are numbered with. 0 is no album.
    #[serde(skip_serializing_if = "is_zero")]
    pub digits: i64,
    /// Which list it's of, as another one may have the same name.
    pub of: String,
}

/// One of a list that couldn't be downloaded, and why.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Missing {
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub why: String,
    /// Its place in the list, counted from 1, or 0 if that isn't known.
    #[serde(skip_serializing_if = "is_zero")]
    pub at: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub link: String,
}

/// What a music app shows of a file. Empty is whatever the site says.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Song {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub album: String,
    /// "2024" or "2024-05-31".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub date: String,
    /// A link to its cover (url).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cover: String,
}

/// How far a film has been watched, in seconds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watched {
    /// Its name among the job's files, folders included.
    pub file: String,
    pub at: f64,
    pub length: f64,
}

/// Films left half-way in one job. Whoever has more on the go starts the
/// oldest from the beginning.
const MAX_WATCHED: usize = 20;

impl JobOptions {
    /// Where `file` was left, if it was left half-way.
    pub fn left_at(&self, file: &str) -> Option<f64> {
        self.watched.iter().find(|w| w.file == file).map(|w| w.at)
    }

    /// Notes that `file` was left at `at`. Near its start or its end there's
    /// nothing to go on with.
    pub fn leave(&mut self, file: &str, at: f64, length: f64) {
        self.watched.retain(|w| w.file != file);
        if at.is_finite() && length.is_finite() && at >= 20.0 && at <= length * 0.95 {
            self.watched.push(Watched { file: file.into(), at, length });
            let extra = self.watched.len().saturating_sub(MAX_WATCHED);
            self.watched.drain(..extra);
        }
    }

    pub fn torbox(&self) -> bool {
        self.via == VIA_TORBOX
    }

    /// Whether a finished torrent keeps uploading. A TorBox one never
    /// does: godl was never a peer.
    pub fn seeds(&self) -> bool {
        !self.torbox() && (self.seed_ratio > 0.0 || self.seed_time_sec > 0)
    }
}

/// One download, of whatever type; irrelevant fields stay empty.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Job {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "Type")]
    pub kind: JobType,
    /// URL, magnet link, .torrent path, or "connection:/remote/path".
    pub source: String,
    /// Destination file (url) or directory (everything else).
    pub output: String,
    /// yt-dlp -f value (social).
    pub format: String,
    /// Pieces at once (url).
    pub concurrency: i64,
    /// Bytes/second, 0 = unlimited.
    pub limit_rate: i64,
    /// Expected hex digest (url), empty to skip.
    pub sha256: String,
    pub status: JobStatus,
    pub bytes_done: i64,
    pub bytes_total: i64,
    /// Confirmed-contiguous offset for single-stream url jobs. Chunked
    /// ones keep their state in a sidecar file instead.
    pub resume_offset: i64,
    pub info_hash: String,
    /// The actual file(s) on disk where `output` is a directory — what
    /// "remove --purge" deletes. For torrents, names relative to `output`.
    #[serde(deserialize_with = "nullable")]
    pub resolved_paths: Vec<String>,
    pub error_msg: String,
    /// Auto-retries since the last success or manual retry.
    pub retry_count: i64,
    #[serde(default)]
    pub options: JobOptions,
    pub created_at: DateTime<Local>,
    pub updated_at: DateTime<Local>,
}

impl Job {
    /// A queued job with everything optional left empty. `id` is assigned
    /// by [`Store::new_id`].
    pub fn new(id: String, kind: JobType, source: String, output: String) -> Self {
        let now = Local::now();
        Self {
            id,
            kind,
            source,
            output,
            format: String::new(),
            concurrency: 1,
            limit_rate: 0,
            sha256: String::new(),
            status: JobStatus::Queued,
            bytes_done: 0,
            bytes_total: 0,
            resume_offset: 0,
            info_hash: String::new(),
            resolved_paths: vec![],
            error_msg: String::new(),
            retry_count: 0,
            options: JobOptions::default(),
            created_at: now,
            updated_at: now,
        }
    }

    /// Whether yt-dlp fetches one video after another for it.
    pub fn is_list(&self) -> bool {
        self.kind == JobType::Social && (self.options.listed > 0 || (!self.options.single && social::is_list(&self.source)))
    }

    /// Where its songs go: a folder of their own, or its output.
    pub fn folder(&self) -> PathBuf {
        match &self.options.folder {
            Some(f) if !f.name.is_empty() => Path::new(&self.output).join(&f.name),
            _ => PathBuf::from(&self.output),
        }
    }

    /// What to call it: its file, or the folder or title it goes by.
    pub fn name(&self) -> String {
        let of_source = || {
            let path = self.source.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
            Some(paths::base_name(path)).filter(|n| !n.is_empty()).unwrap_or_else(|| self.source.clone())
        };
        match self.kind {
            JobType::Url if !self.output.is_empty() => paths::base_name(&self.output),
            JobType::Torrent | JobType::Social => match self.resolved_paths.first() {
                // A list isn't called like the first one of it.
                Some(p) if !(self.is_list() && !self.options.title.is_empty()) => paths::base_name(p),
                _ if !self.options.title.is_empty() => self.options.title.clone(),
                // A magnet link has its name in it, and is nothing to read.
                _ => magnet_name(&self.source).unwrap_or_else(of_source),
            },
            _ => of_source(),
        }
    }
}

fn magnet_name(source: &str) -> Option<String> {
    let query = source.strip_prefix("magnet:?")?;
    let name = url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "dn").map(|(_, v)| v.into_owned());
    Some(name.filter(|n| !n.is_empty()).unwrap_or_else(|| "Torrent".into()))
}

pub const DEFAULT_WEBUI_PORT: i64 = 8787;
/// Monday is 1, Tuesday 2, Wednesday 4, and so on.
pub const EVERY_DAY: i64 = 0b111_1111;

/// The daemon's user-configurable defaults, stored as key/value rows so a
/// new field needs no migration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Settings {
    /// How many jobs run at once, across every type. 0 = unlimited.
    pub max_concurrent: i64,
    /// For a new job without its own --limit-rate, in the flag's syntax.
    pub default_rate_limit: String,
    /// Caps every job combined. url and webdav jobs share one bucket;
    /// torrent and social ones are each capped at it individually.
    pub global_rate_limit: String,
    pub auto_retry: bool,
    pub auto_retry_max_attempts: i64,
    pub notify_on_complete: bool,
    /// The browser interface. Off means no listener exists.
    #[serde(rename = "WebUI")]
    pub webui: bool,
    #[serde(rename = "WebUIPort")]
    pub webui_port: i64,
    /// Bind every interface; requires the username and password.
    #[serde(rename = "WebUINetwork")]
    pub webui_network: bool,
    #[serde(rename = "WebUIUsername")]
    pub webui_username: String,
    #[serde(rename = "WebUIPassword")]
    pub webui_password: String,
    /// Serve over TLS with a self-signed certificate, in network mode.
    /// Loopback already counts as secure, so it stays plain there.
    #[serde(rename = "WebUIHTTPS")]
    pub webui_https: bool,
    #[serde(rename = "TorBoxAPIKey")]
    pub torbox_api_key: String,
    /// Pre-pick TorBox for new torrents.
    #[serde(rename = "TorBoxDefault")]
    pub torbox_default: bool,
    /// Leave torrents in the TorBox account once downloaded.
    #[serde(rename = "TorBoxKeep")]
    pub torbox_keep: bool,
    pub show_tray: bool,
    /// Downloads wait while a phone is on mobile data.
    pub wifi_only: bool,
    /// Downloads wait outside of these hours, in minutes of the day. They may
    /// go past midnight.
    pub hours_on: bool,
    pub hours_from: i64,
    pub hours_to: i64,
    /// Unpack a ZIP, RAR or 7z once it's here, and delete it afterwards.
    pub unpack: bool,
    pub unpack_clean: bool,
    /// Put each download in the folder of its kind, see `kinds`: the usual
    /// one, or the one chosen for it here.
    pub sort: bool,
    #[serde(deserialize_with = "nullable")]
    pub sort_folders: BTreeMap<String, String>,
    /// How many hours apart followed channels are looked at, 1 to 24.
    pub follow_hours: i64,
    /// Whether new videos of channels and playlists are downloaded by
    /// themselves. Otherwise they're listed, for the user to choose.
    pub follow_auto: bool,
    /// Where downloads go unless told otherwise. Empty means the usual
    /// folder, see `paths::usual_downloads_dir`.
    pub download_dir: String,
    /// The browser whose sign-in video sites get, as yt-dlp's
    /// --cookies-from-browser takes it. Empty means none.
    pub sign_in_with: String,
    /// Look up the lyrics of songs at LRCLIB, and save them with those.
    pub save_lyrics: bool,
    /// Go easy on video sites: so many at once from each, so many seconds
    /// between them, and so many in an hour, 0 being no limit.
    pub site_gentle: bool,
    pub site_at_once: i64,
    pub site_gap: i64,
    pub site_hourly: i64,
    /// The days those hours begin on, a bit each from Monday on.
    pub hours_days: i64,
    /// Downloads are held to `slow_rate` between these times of these days.
    pub slow_on: bool,
    pub slow_from: i64,
    pub slow_to: i64,
    pub slow_days: i64,
    pub slow_rate: String,
    /// http://, https:// or socks5://, with a login if it needs one. For the
    /// sites named, separated by spaces, or for all if there are none.
    pub proxy: String,
    pub proxy_sites: String,
    /// Tried on archives that need one, a line each.
    pub archive_passwords: String,
    /// Downloads wait rather than leave less than so many GB free. 0 is off.
    pub min_free: i64,
    /// Films watched to the end are deleted so many days later.
    pub clean_on: bool,
    pub clean_days: i64,
    /// Ask the services on the internet for posters and titles. They learn what
    /// films there are, so it's off until the user says so.
    pub look_up_names: bool,
    /// The user's own key for films (TMDB).
    pub film_key: String,
    /// Sponsor parts in YouTube videos: "skip", "cut" or, to do nothing about
    /// them, "". A service on the internet says where they are, which learns
    /// something about what's watched.
    pub sponsors: String,
    /// What goes to the user's Telegram by itself: "all", "none", or "" for
    /// the videos of followed channels.
    pub telegram_send: String,
    /// Which of those are deleted here once they're there: "all", "followed"
    /// for the videos of followed channels, or "" for none.
    pub telegram_delete: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max_concurrent: 0,
            default_rate_limit: String::new(),
            global_rate_limit: String::new(),
            // iOS cuts off what's under way when it puts the app to sleep.
            auto_retry: paths::on_iphone(),
            auto_retry_max_attempts: 3,
            // A phone is mostly in a pocket.
            notify_on_complete: paths::on_phone(),
            webui: false,
            webui_port: DEFAULT_WEBUI_PORT,
            webui_network: false,
            webui_username: String::new(),
            webui_password: String::new(),
            webui_https: false,
            torbox_api_key: String::new(),
            torbox_default: false,
            torbox_keep: false,
            show_tray: true,
            wifi_only: false,
            hours_on: false,
            hours_from: 23 * 60,
            hours_to: 7 * 60,
            unpack: false,
            unpack_clean: false,
            sort: false,
            sort_folders: BTreeMap::new(),
            follow_hours: 1,
            follow_auto: true,
            download_dir: String::new(),
            sign_in_with: String::new(),
            save_lyrics: true,
            site_gentle: true,
            site_at_once: 2,
            site_gap: 10,
            site_hourly: 200,
            hours_days: EVERY_DAY,
            slow_on: false,
            slow_from: 9 * 60,
            slow_to: 18 * 60,
            slow_days: EVERY_DAY,
            slow_rate: "2M".into(),
            proxy: String::new(),
            proxy_sites: String::new(),
            archive_passwords: String::new(),
            min_free: 2,
            clean_on: false,
            clean_days: 7,
            look_up_names: false,
            film_key: String::new(),
            sponsors: String::new(),
            telegram_send: String::new(),
            telegram_delete: String::new(),
        }
    }
}

/// One settings row: how a field is written to and read from its text
/// form. A value that doesn't parse leaves the field alone.
trait SettingValue {
    fn store(&self) -> String;
    fn load(&mut self, v: &str);
}
impl SettingValue for i64 {
    fn store(&self) -> String {
        self.to_string()
    }
    fn load(&mut self, v: &str) {
        if let Ok(n) = v.parse() {
            *self = n;
        }
    }
}
impl SettingValue for bool {
    fn store(&self) -> String {
        self.to_string()
    }
    fn load(&mut self, v: &str) {
        *self = v == "true";
    }
}
impl SettingValue for String {
    fn store(&self) -> String {
        self.clone()
    }
    fn load(&mut self, v: &str) {
        *self = v.to_string();
    }
}
impl SettingValue for BTreeMap<String, String> {
    fn store(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
    fn load(&mut self, v: &str) {
        if let Ok(m) = serde_json::from_str(v) {
            *self = m;
        }
    }
}

impl Settings {
    pub fn torbox_ready(&self) -> bool {
        !self.torbox_api_key.is_empty()
    }

    /// Every row the settings table holds, so reading and writing can't
    /// disagree about a key.
    fn rows(&mut self) -> [(&'static str, &mut dyn SettingValue); 50] {
        [
            ("max_concurrent", &mut self.max_concurrent),
            ("default_rate_limit", &mut self.default_rate_limit),
            ("global_rate_limit", &mut self.global_rate_limit),
            ("auto_retry", &mut self.auto_retry),
            ("auto_retry_max_attempts", &mut self.auto_retry_max_attempts),
            // Before the app could tell anyone, what was saved meant nothing.
            (if paths::on_phone() { "notify" } else { "notify_on_complete" }, &mut self.notify_on_complete),
            ("webui", &mut self.webui),
            ("webui_port", &mut self.webui_port),
            ("webui_network", &mut self.webui_network),
            ("webui_username", &mut self.webui_username),
            ("webui_password", &mut self.webui_password),
            ("webui_https", &mut self.webui_https),
            ("torbox_api_key", &mut self.torbox_api_key),
            ("torbox_default", &mut self.torbox_default),
            ("torbox_keep", &mut self.torbox_keep),
            ("show_tray", &mut self.show_tray),
            ("wifi_only", &mut self.wifi_only),
            ("hours_on", &mut self.hours_on),
            ("hours_from", &mut self.hours_from),
            ("hours_to", &mut self.hours_to),
            ("unpack", &mut self.unpack),
            ("unpack_clean", &mut self.unpack_clean),
            ("sort", &mut self.sort),
            ("sort_folders", &mut self.sort_folders),
            ("follow_hours", &mut self.follow_hours),
            ("follow_auto", &mut self.follow_auto),
            ("download_dir", &mut self.download_dir),
            ("sign_in_with", &mut self.sign_in_with),
            ("save_lyrics", &mut self.save_lyrics),
            ("site_gentle", &mut self.site_gentle),
            ("site_at_once", &mut self.site_at_once),
            ("site_gap", &mut self.site_gap),
            ("site_hourly", &mut self.site_hourly),
            ("hours_days", &mut self.hours_days),
            ("slow_on", &mut self.slow_on),
            ("slow_from", &mut self.slow_from),
            ("slow_to", &mut self.slow_to),
            ("slow_days", &mut self.slow_days),
            ("slow_rate", &mut self.slow_rate),
            ("proxy", &mut self.proxy),
            ("proxy_sites", &mut self.proxy_sites),
            ("archive_passwords", &mut self.archive_passwords),
            ("min_free", &mut self.min_free),
            ("clean_on", &mut self.clean_on),
            ("clean_days", &mut self.clean_days),
            ("look_up_names", &mut self.look_up_names),
            ("film_key", &mut self.film_key),
            ("sponsors", &mut self.sponsors),
            ("telegram_send", &mut self.telegram_send),
            ("telegram_delete", &mut self.telegram_delete),
        ]
    }
}

pub struct Store {
    /// One connection behind a lock: sqlite takes one writer at a time,
    /// and holding it across a read-modify-write makes those atomic.
    db: Mutex<Connection>,
}

/// The column order [`job_from_row`] expects; every query selects this.
const JOB_COLUMNS: &str = "id, type, source, output, format, concurrency, status, \
    bytes_done, bytes_total, resume_offset, info_hash, resolved_paths, \
    error_msg, limit_rate, sha256, retry_count, options, created_at, updated_at";

fn now() -> i64 {
    Local::now().timestamp()
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        // For a second godl, which would otherwise get SQLITE_BUSY at once.
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        db.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
        // NORMAL: what's stored is a checkpoint resume re-derives from
        // disk, so an fsync per commit buys nothing.
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;")?;
        migrate(&db)?;
        if paths::on_iphone() {
            follow_home(&db, &paths::to_string(&paths::home_dir()?))?;
        }
        Ok(Self { db: Mutex::new(db) })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A short, unused job id (8 hex characters).
    pub fn new_id(&self) -> Result<String> {
        for _ in 0..10 {
            let id = hex::encode(rand::random::<[u8; 4]>());
            if self.find_job(&id)?.is_none() {
                return Ok(id);
            }
        }
        bail!("could not allocate a unique job id")
    }

    pub fn create_job(&self, j: &mut Job) -> Result<()> {
        j.created_at = Local::now();
        j.updated_at = j.created_at;
        insert_job(&self.db(), j)
    }

    /// Adds jobs from a backup, all of them or none, from when they were.
    pub fn add_old_jobs(&self, all: &[Job]) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        for j in all {
            insert_job(&tx, j)?;
        }
        Ok(tx.commit()?)
    }

    /// Reads job `id`, lets `f` change it, and writes it back, atomically
    /// with respect to every other store call.
    pub fn modify_job(&self, id: &str, f: impl FnOnce(&mut Job)) -> Result<Job> {
        let db = self.db();
        let mut j = get(&db, id)?.with_context(|| format!("job {id} not found"))?;
        f(&mut j);
        write_job(&db, &mut j)?;
        Ok(j)
    }

    /// Notes that the user knows of all that has finished, in one go.
    pub fn seen_all(&self) -> Result<usize> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let ids: Vec<String> = tx
            .prepare(r#"SELECT id FROM jobs WHERE options LIKE '%"fresh":true%'"#)?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut n = 0;
        for id in ids {
            let Some(mut j) = get(&tx, &id)?.filter(|j| j.options.fresh && j.status.finished()) else { continue };
            j.options.fresh = false;
            write_job(&tx, &mut j)?;
            n += 1;
        }
        tx.commit()?;
        Ok(n)
    }

    pub fn update_job(&self, j: &mut Job) -> Result<()> {
        write_job(&self.db(), j)
    }

    /// Records byte counts without rewriting the row, and the resume
    /// offset with them for single-stream url jobs.
    pub fn update_progress(&self, id: &str, done: i64, total: i64, resume_offset: Option<i64>) -> Result<()> {
        self.db()
            .prepare_cached(
                "UPDATE jobs SET bytes_done=?, bytes_total=?, resume_offset=COALESCE(?, resume_offset), updated_at=? WHERE id=?",
            )?
            .execute(params![done, total, resume_offset, now(), id])?;
        Ok(())
    }

    pub fn update_status(&self, id: &str, status: JobStatus, error: &str) -> Result<()> {
        self.db().execute("UPDATE jobs SET status=?, error_msg=?, updated_at=? WHERE id=?", params![status.as_str(), error, now(), id])?;
        Ok(())
    }

    /// Moves every job with one status to another.
    pub fn move_all(&self, from: JobStatus, to: JobStatus) -> Result<()> {
        let args = params![to.as_str(), now(), from.as_str()];
        self.db().execute("UPDATE jobs SET status=?, error_msg='', updated_at=? WHERE status=?", args)?;
        Ok(())
    }

    /// Notes a file a job starts to write, for removing it unfinished.
    pub fn begin_file(&self, id: &str, path: &str) -> Result<()> {
        self.modify_job(id, |j| {
            if !j.options.begun.iter().any(|p| p == path) {
                j.options.begun.push(path.to_string());
            }
        })?;
        Ok(())
    }

    /// Records another on-disk file for a job, unless it's already there.
    pub fn append_resolved_path(&self, id: &str, path: &str) -> Result<()> {
        self.modify_job(id, |j| {
            j.options.begun.retain(|p| p != path);
            if !j.resolved_paths.iter().any(|p| p == path) {
                j.resolved_paths.push(path.to_string());
            }
        })?;
        Ok(())
    }

    pub fn delete_job(&self, id: &str) -> Result<()> {
        self.db().execute("DELETE FROM jobs WHERE id=?", [id])?;
        Ok(())
    }

    fn find_job(&self, id: &str) -> Result<Option<Job>> {
        get(&self.db(), id)
    }

    pub fn job(&self, id: &str) -> Result<Job> {
        self.find_job(id)?.with_context(|| format!("job {id} not found"))
    }

    fn query_jobs(&self, rest: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Job>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!("SELECT {JOB_COLUMNS} FROM jobs {rest}"))?;
        let jobs = q.query_map(args, job_from_row)?.collect::<rusqlite::Result<_>>()?;
        Ok(jobs)
    }

    /// Every job, oldest first.
    pub fn jobs(&self) -> Result<Vec<Job>> {
        self.query_jobs("ORDER BY created_at ASC", &[])
    }

    /// Jobs waiting for a slot, in the order they were put in and otherwise
    /// oldest first. Its own indexed query because it runs on every job
    /// completion.
    pub fn queued_jobs(&self) -> Result<Vec<Job>> {
        let mut all = self.query_jobs("WHERE status=? ORDER BY created_at ASC", &[&JobStatus::Queued.as_str()])?;
        all.sort_by_key(|j| j.options.turn);
        Ok(all)
    }

    pub fn settings(&self) -> Result<Settings> {
        let db = self.db();
        let mut q = db.prepare("SELECT key, value FROM settings")?;
        let kv: HashMap<String, String> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        let mut s = Settings::default();
        for (k, field) in s.rows() {
            if let Some(v) = kv.get(k) {
                field.load(v);
            }
        }
        Ok(s)
    }

    /// Persists every field. Callers validate first.
    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        for (k, field) in s.clone().rows() {
            tx.execute(
                "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![k, field.store()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Something the daemon keeps for itself beside the settings.
    pub fn note(&self, key: &str) -> Result<Option<String>> {
        Ok(self.db().query_row("SELECT value FROM settings WHERE key=?", [key], |r| r.get(0)).optional()?)
    }

    pub fn set_note(&self, key: &str, value: &str) -> Result<()> {
        self.db().execute(
            "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Where drives were found to be: see [`crate::folders::recall`].
    pub fn drives(&self) -> Result<Vec<String>> {
        let v: Option<String> = self.db().query_row("SELECT value FROM settings WHERE key='drives'", [], |r| r.get(0)).optional()?;
        Ok(v.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
    }

    pub fn save_drives(&self, drives: &[String]) -> Result<()> {
        let sql = "INSERT INTO settings (key, value) VALUES ('drives', ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value";
        self.db().execute(sql, [serde_json::to_string(drives)?])?;
        Ok(())
    }

    #[cfg(test)]
    pub fn exec(&self, sql: &str) {
        self.db().execute_batch(sql).unwrap();
    }
}

fn get(db: &Connection, id: &str) -> Result<Option<Job>> {
    Ok(db.prepare_cached(&format!("SELECT {JOB_COLUMNS} FROM jobs WHERE id=?"))?.query_row([id], job_from_row).optional()?)
}

fn insert_job(db: &Connection, j: &Job) -> Result<()> {
    db.execute(
        &format!("INSERT INTO jobs ({JOB_COLUMNS}) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)"),
        params![
            j.id,
            j.kind.as_str(),
            j.source,
            j.output,
            j.format,
            j.concurrency,
            j.status.as_str(),
            j.bytes_done,
            j.bytes_total,
            j.resume_offset,
            j.info_hash,
            serde_json::to_string(&j.resolved_paths)?,
            j.error_msg,
            j.limit_rate,
            j.sha256,
            j.retry_count,
            serde_json::to_string(&j.options)?,
            j.created_at.timestamp(),
            j.updated_at.timestamp()
        ],
    )?;
    Ok(())
}

fn write_job(db: &Connection, j: &mut Job) -> Result<()> {
    j.updated_at = Local::now();
    db.execute(
        "UPDATE jobs SET type=?, source=?, output=?, format=?, concurrency=?, status=?, bytes_done=?, bytes_total=?, \
         resume_offset=?, info_hash=?, resolved_paths=?, error_msg=?, limit_rate=?, sha256=?, retry_count=?, options=?, \
         updated_at=? WHERE id=?",
        params![
            j.kind.as_str(),
            j.source,
            j.output,
            j.format,
            j.concurrency,
            j.status.as_str(),
            j.bytes_done,
            j.bytes_total,
            j.resume_offset,
            j.info_hash,
            serde_json::to_string(&j.resolved_paths)?,
            j.error_msg,
            j.limit_rate,
            j.sha256,
            j.retry_count,
            serde_json::to_string(&j.options)?,
            j.updated_at.timestamp(),
            j.id
        ],
    )?;
    Ok(())
}

fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS jobs (
            id            TEXT PRIMARY KEY,
            type          TEXT NOT NULL,
            source        TEXT NOT NULL,
            output        TEXT NOT NULL,
            format        TEXT NOT NULL DEFAULT '',
            concurrency   INTEGER NOT NULL DEFAULT 1,
            status        TEXT NOT NULL,
            bytes_done    INTEGER NOT NULL DEFAULT 0,
            bytes_total   INTEGER NOT NULL DEFAULT 0,
            resume_offset INTEGER NOT NULL DEFAULT 0,
            info_hash     TEXT NOT NULL DEFAULT '',
            error_msg     TEXT NOT NULL DEFAULT '',
            created_at    INTEGER NOT NULL,
            updated_at    INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )?;
    crate::devices::tables(db)?;
    // Columns added after jobs first shipped without them.
    let have: Vec<String> =
        db.prepare("SELECT name FROM pragma_table_info('jobs')")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    for (col, def) in [
        ("resolved_paths", "TEXT NOT NULL DEFAULT '[]'"),
        ("limit_rate", "INTEGER NOT NULL DEFAULT 0"),
        ("sha256", "TEXT NOT NULL DEFAULT ''"),
        ("retry_count", "INTEGER NOT NULL DEFAULT 0"),
        ("options", "TEXT NOT NULL DEFAULT '{}'"),
    ] {
        if !have.iter().any(|c| c == col) {
            db.execute_batch(&format!("ALTER TABLE jobs ADD COLUMN {col} {def}"))?;
        }
    }
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS jobs_created_at ON jobs(created_at);
         CREATE INDEX IF NOT EXISTS jobs_status_created_at ON jobs(status, created_at);",
    )?;
    library::migrate(db)?;
    follow::migrate(db)?;
    had::migrate(db)
}

/// An iPhone gives an app's folder another path whenever the app is updated or
/// signed again. What's in it has moved along, and so what's kept here has to.
fn follow_home(db: &Connection, home: &str) -> Result<()> {
    const KEY: &str = "home";
    let before: Option<String> = db.query_row("SELECT value FROM settings WHERE key=?", [KEY], |r| r.get(0)).optional()?;
    if before.as_deref() == Some(home) {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    if let Some(before) = before.filter(|b| b.len() > 1) {
        // With what follows it, or it could be the beginning of another name.
        let (from, to) = (format!("{}/", before.trim_end_matches('/')), format!("{}/", home.trim_end_matches('/')));
        let columns: Vec<(String, String)> = tx
            .prepare("SELECT t.name, c.name FROM sqlite_master t, pragma_table_info(t.name) c WHERE t.type='table' AND t.name NOT LIKE 'sqlite_%'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (table, column) in columns {
            let sql = format!(
                "UPDATE \"{table}\" SET \"{column}\"=replace(\"{column}\", ?1, ?2) WHERE typeof(\"{column}\")='text' AND instr(\"{column}\", ?1)"
            );
            tx.execute(&sql, [&from, &to])?;
        }
    }
    tx.execute("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [KEY, home])?;
    Ok(tx.commit()?)
}

fn job_from_row(r: &Row) -> rusqlite::Result<Job> {
    fn bad(col: usize, what: String) -> rusqlite::Error {
        rusqlite::Error::FromSqlConversionFailure(col, SqlType::Text, what.into())
    }
    fn json<T: Default + for<'de> Deserialize<'de>>(r: &Row, col: usize) -> rusqlite::Result<T> {
        let s: String = r.get(col)?;
        if s.is_empty() {
            return Ok(T::default());
        }
        let v: Option<T> = serde_json::from_str(&s).map_err(|e| bad(col, e.to_string()))?;
        Ok(v.unwrap_or_default())
    }
    let time = |col| -> rusqlite::Result<DateTime<Local>> { Ok(Local.timestamp_opt(r.get(col)?, 0).single().unwrap_or_default()) };
    let kind: String = r.get(1)?;
    let status: String = r.get(6)?;
    Ok(Job {
        id: r.get(0)?,
        kind: JobType::parse(&kind).ok_or_else(|| bad(1, format!("unknown job type {kind:?}")))?,
        source: r.get(2)?,
        output: r.get(3)?,
        format: r.get(4)?,
        concurrency: r.get(5)?,
        status: JobStatus::parse(&status).ok_or_else(|| bad(6, format!("unknown job status {status:?}")))?,
        bytes_done: r.get(7)?,
        bytes_total: r.get(8)?,
        resume_offset: r.get(9)?,
        info_hash: r.get(10)?,
        resolved_paths: json(r, 11)?,
        error_msg: r.get(12)?,
        limit_rate: r.get(13)?,
        sha256: r.get(14)?,
        retry_count: r.get(15)?,
        options: json(r, 16)?,
        created_at: time(17)?,
        updated_at: time(18)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> (tempfile::TempDir, Store) {
        let t = tempfile::tempdir().unwrap();
        let s = Store::open(&t.path().join("godl.db")).unwrap();
        (t, s)
    }

    #[test]
    fn an_app_that_moved_finds_its_files() {
        let (_t, s) = open();
        let (old, new) = ("/var/mobile/Containers/Data/Application/0A-1", "/var/mobile/Containers/Data/Application/7F-2");
        let move_to = |home| follow_home(&s.db(), home).unwrap();
        move_to(old);
        let mut j = Job::new(s.new_id().unwrap(), JobType::Url, "https://x/a".into(), format!("{old}/Documents/It’s here.mp4"));
        j.resolved_paths = vec![format!("{old}/Documents/a \"b\".mp4"), format!("{old}5/c.mp4")];
        j.options.begun = vec![format!("{old}/Documents/d")];
        s.create_job(&mut j).unwrap();
        let folders = BTreeMap::from([("film".to_string(), format!("{old}/Documents/Films"))]);
        s.save_settings(&Settings { sort_folders: folders, download_dir: format!("{old}/Documents/New"), ..Default::default() }).unwrap();
        move_to(old);
        assert_eq!(s.job(&j.id).unwrap().output, j.output);
        for _ in 0..2 {
            move_to(new);
            let now = s.job(&j.id).unwrap();
            assert_eq!(now.output, format!("{new}/Documents/It’s here.mp4"));
            assert_eq!(now.resolved_paths, [format!("{new}/Documents/a \"b\".mp4"), format!("{old}5/c.mp4")]);
            assert_eq!(now.options.begun, [format!("{new}/Documents/d")]);
            assert_eq!(s.settings().unwrap().sort_folders["film"], format!("{new}/Documents/Films"));
            assert_eq!(s.settings().unwrap().download_dir, format!("{new}/Documents/New"));
        }
    }

    fn job(s: &Store) -> Job {
        let mut j = Job::new(s.new_id().unwrap(), JobType::Url, "https://x/a".into(), "/tmp/a".into());
        j.options.headers = vec!["A: b".into()];
        j.options.torbox_id = 7;
        s.create_job(&mut j).unwrap();
        j
    }

    #[test]
    fn jobs_round_trip() {
        let (_t, s) = open();
        let j = job(&s);
        let got = s.job(&j.id).unwrap();
        assert_eq!((got.kind, got.status, &got.options), (JobType::Url, JobStatus::Queued, &j.options));
        s.update_progress(&j.id, 5, 10, None).unwrap();
        assert_eq!(s.job(&j.id).unwrap().resume_offset, 0);
        s.update_progress(&j.id, 6, 10, Some(6)).unwrap();
        s.update_progress(&j.id, 7, 10, None).unwrap();
        let got = s.job(&j.id).unwrap();
        assert_eq!((got.bytes_done, got.bytes_total, got.resume_offset), (7, 10, 6));
        s.update_status(&j.id, JobStatus::Failed, "boom").unwrap();
        assert!(s.queued_jobs().unwrap().is_empty());
        assert_eq!(s.jobs().unwrap()[0].error_msg, "boom");
        s.delete_job(&j.id).unwrap();
        assert_eq!(s.job(&j.id).unwrap_err().to_string(), format!("job {} not found", j.id));
    }

    #[test]
    fn films_are_left_and_gone_on_with() {
        let mut o = JobOptions::default();
        o.leave("Show/E1.mkv", 600.0, 1500.0);
        o.leave("Show/E2.mkv", 90.5, 1500.0);
        assert_eq!((o.left_at("Show/E1.mkv"), o.left_at("Show/E2.mkv"), o.left_at("E1.mkv")), (Some(600.0), Some(90.5), None));
        o.leave("Show/E1.mkv", 700.0, 1500.0);
        assert_eq!((o.watched.last().unwrap().at, o.watched.len()), (700.0, 2), "one place for each");
        let there_and_back: JobOptions = serde_json::from_str(&serde_json::to_string(&o).unwrap()).unwrap();
        assert_eq!(there_and_back, o);
        // The end, the start, and nonsense.
        for (at, length) in [(1450.0, 1500.0), (5.0, 1500.0), (f64::NAN, 1500.0), (60.0, 0.0), (60.0, f64::INFINITY)] {
            o.leave("Show/E1.mkv", 600.0, 1500.0);
            o.leave("Show/E1.mkv", at, length);
            assert_eq!(o.left_at("Show/E1.mkv"), None, "{at} of {length}");
        }
        (0..50).for_each(|i| o.leave(&format!("{i}.mkv"), 60.0, 100.0));
        assert_eq!((o.watched.len(), o.left_at("49.mkv"), o.left_at("Show/E2.mkv")), (MAX_WATCHED, Some(60.0), None));
        assert_eq!(serde_json::to_string(&JobOptions::default()).unwrap(), "{}");
    }

    #[test]
    fn what_a_job_is_called() {
        let name = |kind, source: &str, output: &str, saved: &[&str], title: &str| {
            let mut j = Job::new("a".into(), kind, source.into(), output.into());
            j.resolved_paths = saved.iter().map(|s| s.to_string()).collect();
            j.options.title = title.into();
            j.name()
        };
        assert_eq!(name(JobType::Url, "https://x/dl?id=1", "/home/me/a.iso", &[], ""), "a.iso");
        assert_eq!(name(JobType::Social, "https://x/watch?v=1", "/home/me", &["/home/me/Talk.mkv"], "Talk"), "Talk.mkv");
        assert_eq!(name(JobType::Social, "https://x/watch?v=1", "/home/me", &[], "Talk"), "Talk");
        assert_eq!(name(JobType::Social, "https://x/watch?v=1", "/home/me", &[], ""), "watch");
        assert_eq!(name(JobType::Torrent, "magnet:?xt=urn:btih:00&dn=My+Show", "/o", &[], ""), "My Show");
        assert_eq!(name(JobType::Torrent, "magnet:?xt=urn:btih:00", "/o", &[], ""), "Torrent");
        assert_eq!(name(JobType::Torrent, "/tmp/show.torrent", "/o", &["Show"], ""), "Show");
        assert_eq!(name(JobType::WebDav, "nas:/films/a.mkv", "/o", &["/o/a.mkv"], ""), "a.mkv");
        assert_eq!(name(JobType::WebDav, "nas:/films/", "/o", &[], ""), "films");
    }

    #[test]
    fn concurrent_appends_all_land() {
        let (_t, s) = open();
        let j = job(&s);
        std::thread::scope(|sc| {
            for i in 0..20 {
                let (s, id) = (&s, &j.id);
                sc.spawn(move || {
                    s.append_resolved_path(id, &format!("/f{i}")).unwrap();
                    s.append_resolved_path(id, "/same").unwrap();
                });
            }
        });
        assert_eq!(s.job(&j.id).unwrap().resolved_paths.len(), 21);
    }

    #[test]
    fn settings_default_then_round_trip() {
        let (_t, s) = open();
        assert_eq!(s.settings().unwrap(), Settings::default());
        let want = Settings {
            max_concurrent: 3,
            webui: true,
            webui_password: "p".into(),
            show_tray: false,
            sort_folders: [("film".into(), "/films".into())].into(),
            follow_hours: 6,
            follow_auto: false,
            site_gentle: false,
            site_gap: 30,
            slow_on: true,
            archive_passwords: "a\nb".into(),
            ..Default::default()
        };
        s.save_settings(&want).unwrap();
        assert_eq!(s.settings().unwrap(), want);
        s.exec("UPDATE settings SET value='junk' WHERE key='webui_port'");
        assert_eq!(s.settings().unwrap().webui_port, DEFAULT_WEBUI_PORT);
    }

    #[test]
    fn migrates_the_first_schema() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("godl.db");
        Connection::open(&p)
            .unwrap()
            .execute_batch(
                "CREATE TABLE jobs (id TEXT PRIMARY KEY, type TEXT NOT NULL, source TEXT NOT NULL, output TEXT NOT NULL,
                 format TEXT NOT NULL DEFAULT '', concurrency INTEGER NOT NULL DEFAULT 1, status TEXT NOT NULL,
                 bytes_done INTEGER NOT NULL DEFAULT 0, bytes_total INTEGER NOT NULL DEFAULT 0,
                 resume_offset INTEGER NOT NULL DEFAULT 0, info_hash TEXT NOT NULL DEFAULT '',
                 error_msg TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
                 INSERT INTO jobs (id,type,source,output,status,created_at,updated_at) VALUES ('old','torrent','m','/o','paused',1700000000,1700000000);",
            )
            .unwrap();
        let s = Store::open(&p).unwrap();
        let j = s.job("old").unwrap();
        assert_eq!(
            (j.kind, j.status, j.resolved_paths.len(), j.created_at.timestamp()),
            (JobType::Torrent, JobStatus::Paused, 0, 1700000000)
        );
        drop(s);
        Store::open(&p).unwrap(); // and again, with nothing to do
    }

    /// The exact JSON the Go releases put on the socket.
    #[test]
    fn json_matches_the_go_releases() {
        let go = r#"{"ID":"a1","Type":"url","Source":"s","Output":"o","Format":"","Concurrency":4,"LimitRate":0,"Sha256":"","Status":"active","BytesDone":1,"BytesTotal":2,"ResumeOffset":0,"InfoHash":"","ResolvedPaths":null,"ErrorMsg":"","RetryCount":0,"Options":{"headers":["A: b"]},"CreatedAt":"2026-01-02T03:04:05+01:00","UpdatedAt":"2026-01-02T03:04:05Z"}"#;
        let j: Job = serde_json::from_str(go).unwrap();
        assert_eq!((j.id.as_str(), j.concurrency, j.resolved_paths.len()), ("a1", 4, 0));
        let back = serde_json::to_value(&j).unwrap();
        let want: serde_json::Value = serde_json::from_str(go).unwrap();
        let keys = |v: &serde_json::Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&back), keys(&want));

        let s = serde_json::to_value(Settings::default()).unwrap();
        for k in ["MaxConcurrent", "WebUI", "WebUIPort", "WebUIHTTPS", "TorBoxAPIKey", "TorBoxDefault", "ShowTray", "AutoRetryMaxAttempts"]
        {
            assert!(s.get(k).is_some(), "{k}");
        }
    }
}
