//! Lets a media player play a torrent's file while it downloads: a
//! loopback HTTP server reading straight from the torrent, which fetches
//! the pieces ahead of the player first.

use std::{net::SocketAddr, sync::{Arc, Weak}};

use anyhow::{Context, Result, bail};
use axum::{
    Router,
    extract::{Path as UrlPath, State},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
    routing::get,
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use tokio::net::TcpListener;

use super::{Daemon, FileEntry, files};
use crate::{httpserve, store::JobStatus};

pub(super) struct StreamServer {
    addr: SocketAddr,
    /// Any user of this machine can reach the port.
    token: String,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for StreamServer {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// 128 random bits, as the credential in a URL.
pub fn random_token() -> String {
    hex::encode(rand::random::<[u8; 16]>())
}

pub fn same(a: &str, b: &str) -> bool {
    subtle::ConstantTimeEq::ct_eq(a.as_bytes(), b.as_bytes()).into()
}

const MEDIA: &[&str] = &[
    "mkv", "mp4", "m4v", "webm", "avi", "mov", "wmv", "flv", "ts", "m2ts", "mpg", "mpeg", "ogv", "mp3", "flac", "m4a", "aac", "ogg",
    "opus", "wav",
];

pub fn is_media(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| MEDIA.contains(&ext.to_lowercase().as_str()))
}

/// The largest chosen media file — the episode rather than the .nfo — or
/// failing that the largest chosen one.
fn main_file(files: &[FileEntry]) -> Option<usize> {
    files.iter().filter(|f| !f.skipped).max_by_key(|f| (is_media(&f.path), f.length, std::cmp::Reverse(f.index))).map(|f| f.index)
}

impl Daemon {
    /// A URL for playing a running torrent's file (from 0), by default its
    /// main one, along with all of its files.
    pub(super) async fn stream_torrent(self: &Arc<Self>, id: &str, file: Option<usize>) -> Result<(String, Vec<FileEntry>)> {
        let job = self.torrent_job(id)?;
        if job.options.torbox() {
            bail!("this torrent comes through TorBox; it can be played once it has downloaded");
        }
        let Some(files) = self.torrents.files(id) else {
            match job.status {
                JobStatus::Active | JobStatus::Queued => {
                    bail!("job {id} is still fetching the torrent's metadata — try again in a moment")
                }
                s => bail!("job {id} is {s}; resume it to stream it"),
            }
        };
        let files = files::entries(files);
        let Some(f) = file.or_else(|| main_file(&files)).and_then(|i| files.get(i)) else {
            bail!("job {id} has no file #{} (it has {})", file.unwrap_or_default() + 1, files.len());
        };
        let srv = self.stream_server.get_or_try_init(|| start(Arc::downgrade(self))).await?;
        let name = f.path.rsplit('/').next().unwrap_or_default();
        // The name is there for players that go by the extension.
        let name = utf8_percent_encode(name, NON_ALPHANUMERIC);
        Ok((format!("http://{}/{}/{id}/{}/{name}", srv.addr, srv.token, f.index), files))
    }
}

async fn start(d: Weak<Daemon>) -> Result<StreamServer> {
    let listener = TcpListener::bind("127.0.0.1:0").await.context("starting the torrent stream server")?;
    let addr = listener.local_addr()?;
    let token = random_token();
    let app = Router::new().route("/{token}/{job}/{file}/{name}", get(serve)).with_state((d, token.clone()));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(StreamServer { addr, token, server })
}

async fn serve(
    State((d, token)): State<(Weak<Daemon>, String)>,
    UrlPath((given, job, file, _)): UrlPath<(String, String, usize, String)>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    if !same(&given, &token) {
        return httpserve::text(StatusCode::NOT_FOUND, "not found");
    }
    let Some(d) = d.upgrade() else { return httpserve::text(StatusCode::SERVICE_UNAVAILABLE, "shutting down") };
    match d.torrents.stream(&job, file).await {
        Some((info, reader)) => httpserve::stream(&method, &headers, &info.path, info.len as u64, None, reader).await,
        None => httpserve::text(StatusCode::NOT_FOUND, "that torrent job isn't running (paused, finished or removed)"),
    }
}

#[cfg(test)]
#[test]
fn picks_the_largest_chosen_media_file() {
    let f = |index, path: &str, length, skipped| FileEntry { index, path: path.into(), length, skipped, done: 0 };
    let mut files = vec![f(0, "big.zip", 900, false), f(1, "a.MKV", 500, false), f(2, "b.mkv", 800, true), f(3, "c.srt", 1, false)];
    assert_eq!(main_file(&files), Some(1));
    files[1].skipped = true;
    assert_eq!(main_file(&files), Some(0));
    files.iter_mut().for_each(|f| f.skipped = true);
    assert_eq!(main_file(&files), None);
}
