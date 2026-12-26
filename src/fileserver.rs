//! Shares a folder over HTTP(S): WebDAV at /dav/, a page to browse it
//! at /, and several files at once as a zip.

use std::path::PathBuf;

use anyhow::Result;

pub struct Config {
    pub root: PathBuf,
    /// Both or neither.
    pub username: String,
    pub password: String,
    pub allow_write: bool,
    pub host: String,
    /// 0 takes any free port; a taken one is stepped past.
    pub port: u16,
    pub self_signed: bool,
    /// A certificate and its key, as PEM files, instead.
    pub tls_files: Option<(PathBuf, PathBuf)>,
    /// Allows a host other machines can reach without a password.
    pub insecure_no_auth: bool,
}

/// A share that's up. Dropping it stops it.
pub struct Share {
    pub root: PathBuf,
    pub host: String,
    /// The one actually bound.
    pub port: u16,
    pub tls: bool,
    pub allow_write: bool,
    pub username: String,
}

impl Share {
    /// Where clients can reach it.
    pub fn urls(&self) -> Vec<String> {
        todo!()
    }
}

pub async fn start(_: Config) -> Result<Share> {
    todo!()
}

pub fn is_loopback(_host: &str) -> bool {
    todo!()
}

/// This machine's own addresses, as other devices would type them.
pub fn reachable_ips() -> Vec<String> {
    todo!()
}
