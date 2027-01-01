//! What travels over the daemon's socket: one JSON object per line. The
//! field names are the Go releases', because the first thing an updated
//! godl does is ask an old daemon to stop.

use serde::{Deserialize, Serialize};

use crate::{
    backup, follow,
    store::{Job, JobOptions, Settings, nullable},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cmd {
    AddUrl,
    AddSocial,
    AddTorrent,
    /// `source` is "connection:/remote/path", so no credentials travel.
    #[serde(rename = "add_webdav")]
    AddWebDav,
    Pause,
    Resume,
    /// Everything that's downloading or waiting to.
    PauseAll,
    /// Everything that's paused.
    ResumeAll,
    /// The user has opened what it downloaded.
    Seen,
    Retry,
    /// Everything that failed because its site refused.
    RetryRefused,
    Cancel,
    Remove,
    List,
    /// Streams snapshots instead of answering once.
    Subscribe,
    #[default]
    Ping,
    /// Stops the daemon; unfinished jobs resume in the next one.
    Shutdown,
    GetSettings,
    SetSettings,
    /// Lists a torrent's files without downloading anything.
    TorrentFiles,
    /// Answers with a loopback URL a player can stream from.
    StreamTorrent,
    /// A job's files with per-file progress.
    JobFiles,
    /// Every file of a torrent job, marked with whether it's chosen.
    TorrentChoice,
    SelectFiles,
    /// Downloads what's only stored in TorBox, or those of its files.
    DownloadHere,
    /// Gives a job's files the name in `source`.
    Rename,
    /// Puts a waiting job before the one whose ID is in `source`, or first
    /// if that's "first", or last if it's empty.
    Move,
    /// Has a job go on from the link in `source`.
    NewLink,
    /// The new key of the server a job's link is to, or the link in
    /// `source`, is fine.
    TrustServer,
    /// What to do once everything is done: "sleep", "shutdown" or, to do
    /// nothing, "nothing". Empty only asks.
    WhenDone,
    /// See [`follow::Ask`].
    Follow,
    /// See [`backup::Ask`].
    Backup,
    /// What the page would ask: see [`super::inside::Ask`].
    Web,
}

fn unset<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Request {
    pub cmd: Cmd,
    #[serde(skip_serializing_if = "unset")]
    pub source: String,
    #[serde(skip_serializing_if = "unset")]
    pub output: String,
    #[serde(skip_serializing_if = "unset")]
    pub concurrency: i64,
    #[serde(skip_serializing_if = "unset")]
    pub format: String,
    #[serde(skip_serializing_if = "unset")]
    pub limit_rate: i64,
    #[serde(skip_serializing_if = "unset")]
    pub sha256: String,
    #[serde(skip_serializing_if = "unset")]
    pub options: JobOptions,
    #[serde(skip_serializing_if = "unset")]
    pub job_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow: Option<follow::Ask>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<backup::Ask>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web: Option<super::inside::Ask>,
    /// stream_torrent: from 1; 0 picks the largest media file.
    #[serde(skip_serializing_if = "unset")]
    pub file_index: usize,
    /// remove: delete the downloaded files too.
    #[serde(skip_serializing_if = "unset")]
    pub purge: bool,
    /// remove: delete it from the TorBox account too.
    #[serde(skip_serializing_if = "unset")]
    pub from_torbox: bool,
    /// The user was asked, and wants it all the same: see
    /// [`Response::ask`].
    #[serde(skip_serializing_if = "unset")]
    pub sure: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<Settings>,
}

impl Request {
    pub fn new(cmd: Cmd) -> Self {
        Self { cmd, ..Default::default() }
    }

    pub fn job(cmd: Cmd, id: &str) -> Self {
        Self { cmd, job_id: id.into(), ..Default::default() }
    }
}

/// One file in a listing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileEntry {
    /// From 0.
    pub index: usize,
    pub path: String,
    /// 0 when unknown.
    pub length: i64,
    #[serde(skip_serializing_if = "unset")]
    pub done: i64,
    /// Left out by --files.
    #[serde(skip_serializing_if = "unset")]
    pub skipped: bool,
}

/// A job plus the live figures the daemon doesn't store.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobView {
    #[serde(flatten)]
    pub job: Job,
    #[serde(default)]
    pub speed_bps: f64,
    /// -1 if unknown.
    #[serde(default)]
    pub eta_seconds: i64,
    /// Only while seeding.
    #[serde(default, skip_serializing_if = "unset")]
    pub upload_bps: f64,
    #[serde(default, skip_serializing_if = "unset")]
    pub ratio: f64,
    /// What a job that isn't transferring yet is waiting on, or that its
    /// files come "from TorBox".
    #[serde(default, skip_serializing_if = "unset")]
    pub phase: String,
    /// Seconds until a failed job is tried again, if it's going to be.
    #[serde(default, skip_serializing_if = "unset")]
    pub retry_in: u64,
    /// When one that waits is due, in Unix time, or -1 if that's once there's
    /// Wi-Fi and -2 once its drive is back. The phase says it in words.
    #[serde(default)]
    pub due: i64,
    /// How much of a file of its is at Telegram, while it's sent there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sending: Option<super::telegram::Progress>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Result,
    Log,
    Snapshot,
    Error,
}

/// Most commands get one of these. add_social is followed by a `Log`
/// for every line until the job ends; subscribe gets `Snapshot`s.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Response {
    #[serde(rename = "type")]
    pub kind: Kind,
    pub ok: bool,
    #[serde(skip_serializing_if = "unset")]
    pub error: String,
    /// It isn't done before the user has been asked, and the error is what
    /// about. Asked for again with `sure`, it is.
    #[serde(skip_serializing_if = "unset")]
    pub ask: bool,
    /// ping. Daemons before 0.8.1 leave it out.
    #[serde(skip_serializing_if = "unset")]
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<JobView>,
    #[serde(skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub jobs: Vec<JobView>,
    /// What's in effect now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<Settings>,
    /// get_settings, set_settings: where downloads go, and where they would
    /// if no folder was set.
    #[serde(skip_serializing_if = "unset")]
    pub downloads: String,
    #[serde(skip_serializing_if = "unset")]
    pub usual_downloads: String,
    /// job_files: why the listing is partial. add_social: that it was
    /// downloaded before.
    #[serde(skip_serializing_if = "unset")]
    pub note: String,
    #[serde(skip_serializing_if = "unset")]
    pub name: String,
    #[serde(skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub files: Vec<FileEntry>,
    #[serde(skip_serializing_if = "unset")]
    pub stream_url: String,
    /// job_files: every file of a running torrent at its own index, so a
    /// choice can be made from the listing.
    #[serde(skip_serializing_if = "unset")]
    pub live: bool,
    #[serde(skip_serializing_if = "unset")]
    pub job_id_for_log: String,
    #[serde(skip_serializing_if = "unset")]
    pub line: String,
    #[serde(skip_serializing_if = "unset")]
    pub log_done: bool,
    /// follow: all of them, or the one that was asked about.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub follows: Vec<follow::View>,
    /// when_done: what's going to be done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when_done: Option<super::whendone::View>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<backup::Answer>,
    /// web: what the page would be answered with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web: Option<serde_json::Value>,
    /// snapshot: what else there is to see.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub also: Option<super::inside::Also>,
}

impl Response {
    pub fn ok() -> Self {
        Self { ok: true, ..Default::default() }
    }

    pub fn error(e: impl std::fmt::Display) -> Self {
        Self { kind: Kind::Error, error: format!("{e:#}"), ..Default::default() }
    }
}
