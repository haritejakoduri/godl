//! Files on FTP, FTPS and SFTP servers: ftp://, ftps:// and sftp:// links.
//! Their logins are kept apart from the links, which are shown and logged.

mod keys;
mod session;
#[cfg(test)]
pub(crate) mod tests;

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use serde::Serialize;
use tokio_util::sync::CancellationToken;
use url::Url;

pub use self::keys::{Keys, NewKey, shown, with_login};
use self::session::Session;
use crate::{canceled::Canceled, disk, downloader, httpx::COPY_SIZE};

/// What asking about a link may take, all in all.
const LOOK_TIMEOUT: Duration = Duration::from_secs(45);
/// A server that says nothing for so long has gone.
const SILENCE: Duration = Duration::from_secs(90);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
/// More files than this in one folder aren't listed, nor deeper ones.
pub const MOST_FILES: usize = 1000;
const DEEPEST: usize = 12;

const SCHEMES: [&str; 3] = ["ftp", "ftps", "sftp"];
/// What a name may not have in a link's path.
const IN_PATH: &AsciiSet =
    &CONTROLS.add(b' ').add(b'"').add(b'#').add(b'%').add(b'<').add(b'>').add(b'?').add(b'`').add(b'{').add(b'}').add(b';');

/// Whether a link is one of these.
pub fn is(link: &str) -> bool {
    link.split_once("://").is_some_and(|(s, _)| SCHEMES.iter().any(|k| s.eq_ignore_ascii_case(k)))
}

/// Whether it's to a folder: those end in a slash.
pub fn is_folder(link: &str) -> bool {
    is(link) && Url::parse(link).is_ok_and(|u| u.path().ends_with('/') || u.path().is_empty())
}

/// The server wants to know who's asking, or doesn't accept the answer.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{}", if *.wrong { "the server didn’t accept that username and password" } else { "the server asks for a username and a password" })]
pub struct NeedsLogin {
    pub wrong: bool,
}

/// Where a link leads.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    scheme: &'static str,
    host: String,
    port: u16,
    /// From where the login leads to, unless it begins with a slash.
    path: String,
}

impl Place {
    fn of(link: &str) -> Result<(Self, Url)> {
        let url = Url::parse(link.trim()).context("invalid URL")?;
        let Some(scheme) = SCHEMES.into_iter().find(|s| *s == url.scheme()) else { bail!("that isn’t an FTP or SFTP link") };
        let host = url.host_str().filter(|h| !h.is_empty()).context("the link names no server")?;
        // These aren't web links to the parser, which leaves them as they are.
        let host = percent_decode_str(host).decode_utf8().context("invalid URL")?.trim_matches(['[', ']']).to_lowercase();
        let path = percent_decode_str(url.path()).decode_utf8().context("this name isn’t in Unicode, which godl needs here")?;
        // Any more would be another command to the server.
        if host.chars().chain(path.chars()).any(char::is_control) {
            bail!("the link has characters in it that no name has");
        }
        let path = match scheme {
            // As ssh has it, from the top; "/~/" is the user's own folder.
            "sftp" => path.strip_prefix("/~/").map_or_else(|| path.to_string(), String::from),
            _ => path.strip_prefix('/').unwrap_or(&path).to_string(),
        };
        let port = url.port().unwrap_or(if scheme == "sftp" { 22 } else { 21 });
        Ok((Self { scheme, host, port, path }, url))
    }

    fn server(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    fn name(&self) -> String {
        self.path.trim_end_matches('/').rsplit('/').next().filter(|n| !matches!(*n, "" | "." | "..")).unwrap_or(&self.host).into()
    }
}

/// What a link to a file or folder would be called, without asking.
pub fn name(link: &str) -> String {
    Place::of(link).map_or_else(|_| "download".into(), |(p, _)| crate::paths::usable(&p.name()))
}

/// A file in a folder: where it is in there, and its size or -1.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Found {
    pub path: String,
    pub size: i64,
}

/// What a link leads to.
#[derive(Clone, Debug, PartialEq)]
pub enum Look {
    File(i64),
    /// Its files, and whether there are more.
    Folder(Vec<Found>, bool),
}

/// Asks what a link leads to.
pub async fn look(link: &str, keys: &Arc<Keys>) -> Result<Look> {
    let work = async {
        let mut s = Session::open(link, keys).await?;
        if !is_folder(link)
            && let Some(size) = s.size().await?
        {
            return Ok(Look::File(size));
        }
        let (mut files, mut dirs, mut more) = (vec![], vec![(String::new(), 0)], false);
        while let Some((dir, depth)) = dirs.pop() {
            for e in s.list(&dir).await? {
                let path = if dir.is_empty() { e.name } else { format!("{dir}/{}", e.name) };
                match e.dir {
                    true if depth < DEEPEST => dirs.push((path, depth + 1)),
                    true => more = true,
                    false if files.len() < MOST_FILES => files.push(Found { path, size: e.size }),
                    false => more = true,
                }
            }
            if files.len() >= MOST_FILES {
                more |= !dirs.is_empty();
                break;
            }
        }
        files.sort_by_cached_key(|f| f.path.to_lowercase());
        Ok(Look::Folder(files, more))
    };
    tokio::time::timeout(LOOK_TIMEOUT, work).await.context("the server didn't answer")?
}

/// What's in one folder, counted from where `link` leads, as a WebDAV server
/// would list it.
pub async fn list(link: &str, dir: &str, keys: &Arc<Keys>) -> Result<Vec<crate::webdav::Entry>> {
    let work = async {
        let below = dir.trim_matches('/');
        let all = Session::open(link, keys).await?.list(below).await?;
        let entry = |e: session::Entry| crate::webdav::Entry {
            path: format!("{dir}{}{}", e.name, if e.dir { "/" } else { "" }),
            is_dir: e.dir,
            size: Some(e.size).filter(|n| !e.dir && *n >= 0),
            modified: None,
        };
        Ok(all.into_iter().map(entry).collect())
    };
    tokio::time::timeout(LOOK_TIMEOUT, work).await.context("the server didn't answer")?
}

/// The files of a folder, all of them.
pub async fn files(link: &str, keys: &Arc<Keys>) -> Result<Vec<String>> {
    match look(link, keys).await? {
        Look::File(_) => bail!("that isn’t a folder"),
        Look::Folder(_, true) => bail!("there are more than {MOST_FILES} files in that folder; choose one further in"),
        Look::Folder(files, _) if files.is_empty() => bail!("there’s nothing in that folder"),
        Look::Folder(files, _) => Ok(files.into_iter().map(|f| f.path).collect()),
    }
}

/// The link to a file in a folder that `link` leads to.
pub fn inside(link: &str, path: &str) -> String {
    let slash = if link.ends_with('/') { "" } else { "/" };
    format!("{link}{slash}{}", utf8_percent_encode(path, IN_PATH))
}

/// Some of a file, for comparing it.
pub async fn piece(link: &str, keys: &Arc<Keys>, from: i64, len: usize) -> Result<Vec<u8>> {
    let work = async {
        let mut s = Session::open(link, keys).await?;
        let mut body = s.read(from).await?;
        let mut got = vec![0; len];
        let mut n = 0;
        while n < len {
            match body.read(&mut got[n..]).await? {
                0 => break,
                more => n += more,
            }
        }
        got.truncate(n);
        Ok(got)
    };
    tokio::time::timeout(LOOK_TIMEOUT, work).await.context("the server didn't answer")?
}

/// Downloads a file over one connection, going on from `start_offset`.
pub async fn run(cancel: &CancellationToken, opt: &downloader::Options) -> downloader::Outcome {
    let mut written = opt.start_offset.max(0);
    let work = async {
        let keys = opt.keys.clone().unwrap_or_else(|| Arc::new(Keys::none()));
        let opening = async {
            let mut s = Session::open(&opt.url, &keys).await?;
            let size = s.size().await?.context("this is a folder: with / at its end, the link leads to what’s in it")?;
            anyhow::Ok((s, size))
        };
        let (mut s, total) = tokio::time::timeout(LOOK_TIMEOUT, opening).await.context("the server didn't answer")??;
        let file = disk::wait(|| {
            let how = fs::OpenOptions::new().create(true).write(true).truncate(false).open(&opt.output);
            let file = how.with_context(|| format!("opening {}", opt.output.display()))?;
            // Another file by now, or not all of what was here still is.
            if file.metadata()?.len() < written as u64 || (total >= 0 && written > total) {
                written = 0;
            }
            file.set_len(written as u64)?;
            anyhow::Ok(file)
        })?;
        if total < 0 || written < total {
            let mut body = s.read(written).await?;
            let mut buf = vec![0; COPY_SIZE];
            let mut last = Instant::now();
            loop {
                let n = tokio::time::timeout(SILENCE, body.read(&mut buf)).await.context("the server stopped sending")??;
                if n == 0 {
                    break;
                }
                opt.throttle(n).await;
                disk::write_at(&file, &buf[..n], written as u64)?;
                written += n as i64;
                if last.elapsed() > PROGRESS_INTERVAL {
                    opt.report(written, total);
                    last = Instant::now();
                }
            }
            body.finish().await?;
        }
        if total >= 0 && written != total {
            bail!("the server sent {written} bytes, and not the {total} it said");
        }
        opt.report(written, total);
        Ok(())
    };
    let result = cancel.run_until_cancelled(work).await.unwrap_or_else(|| Err(Canceled.into()));
    downloader::Outcome { bytes_done: written, result }
}
