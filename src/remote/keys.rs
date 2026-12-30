//! The logins for these servers, and what each showed to prove that it's
//! itself. In a file of its own that only this user can read, as the
//! connections' passwords are.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs, io,
    path::PathBuf,
    sync::Mutex,
};

use anyhow::{Context, Result};
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use url::Url;

use super::Place;
use crate::paths;

/// The server shows another key than it did before.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error(
    "{server} isn’t the server it was: it shows another key than before. Someone could be in between, reading the password. \
     Go on only if whoever runs it says that the key was changed"
)]
pub struct NewKey {
    pub server: String,
    pub key: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Contents {
    /// By scheme, user and server: "sftp://me@nas:22".
    passwords: BTreeMap<String, String>,
    /// The keys' fingerprints, by server: "nas:22".
    servers: BTreeMap<String, String>,
}

pub struct Keys {
    path: Option<PathBuf>,
    /// One change at a time.
    changing: Mutex<()>,
}

/// Who asks: a name, empty for nobody, and a password.
pub(super) struct Login {
    pub user: String,
    pub password: Option<String>,
}

fn decoded(s: &str) -> Result<String> {
    Ok(percent_decode_str(s).decode_utf8().context("invalid URL")?.into_owned())
}

fn whose(p: &Place, user: &str) -> String {
    format!("{}://{user}@{}", p.scheme, p.server())
}

impl Keys {
    pub fn at(path: PathBuf) -> Self {
        Self { path: Some(path), changing: Mutex::new(()) }
    }

    /// godl's own.
    pub fn own() -> Result<Self> {
        Ok(Self::at(paths::data_dir()?.join("logins.json")))
    }

    /// One that keeps nothing.
    pub fn none() -> Self {
        Self { path: None, changing: Mutex::new(()) }
    }

    fn load(&self) -> Result<Contents> {
        let Some(path) = &self.path else { return Ok(Contents::default()) };
        match fs::read(path) {
            Ok(d) => serde_json::from_slice(&d).with_context(|| format!("parsing {}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Contents::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn change(&self, f: impl FnOnce(&mut Contents)) -> Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        let _one = self.changing.lock().unwrap();
        let mut c = self.load()?;
        f(&mut c);
        paths::write_private(path, &serde_json::to_vec_pretty(&c)?).with_context(|| format!("writing {}", path.display()))
    }

    /// Keeps the password a link has in it, and answers with the link
    /// without it.
    pub fn take(&self, link: &str) -> Result<String> {
        let (p, mut url) = Place::of(link)?;
        if let Some(password) = url.password() {
            let (user, password) = (decoded(url.username())?, decoded(password)?);
            self.change(|c| drop(c.passwords.insert(whose(&p, &user), password)))?;
            // It has a host, or it wouldn't have got here.
            let _ = url.set_password(None);
        }
        Ok(url.into())
    }

    /// All the passwords, by scheme, user and server.
    pub fn passwords(&self) -> Result<BTreeMap<String, String>> {
        Ok(self.load()?.passwords)
    }

    /// Adds those of `more` for which there's none yet, and says how many.
    pub fn add(&self, more: BTreeMap<String, String>) -> Result<usize> {
        let mut added = 0;
        self.change(|c| {
            for (whose, password) in more {
                if let Entry::Vacant(e) = c.passwords.entry(whose) {
                    e.insert(password);
                    added += 1;
                }
            }
        })?;
        Ok(added)
    }

    pub(super) fn login(&self, p: &Place, url: &Url) -> Result<Login> {
        let user = decoded(url.username())?;
        let password = match url.password() {
            Some(w) => Some(decoded(w)?),
            None => self.load()?.passwords.remove(&whose(p, &user)),
        };
        Ok(Login { user, password })
    }

    /// Checks what a server shows against what it showed first, which is
    /// remembered.
    pub(super) fn check(&self, server: &str, key: &str) -> Result<()> {
        match self.load()?.servers.get(server) {
            Some(known) if known == key => Ok(()),
            Some(_) => Err(NewKey { server: server.into(), key: key.into() }.into()),
            None => self.change(|c| drop(c.servers.insert(server.into(), key.into()))),
        }
    }

    /// The user says that a server's new key is fine: whichever it shows
    /// next is taken for its own.
    pub fn forget(&self, link: &str) -> Result<()> {
        let server = Place::of(link)?.0.server();
        self.change(|c| drop(c.servers.remove(&server)))
    }
}

/// A link with a login in it.
pub fn with_login(link: &str, user: &str, password: &str) -> Result<String> {
    let (_, mut url) = Place::of(link)?;
    // It has a host, which is all these ask for.
    let _ = url.set_username(user).and_then(|()| url.set_password(Some(password)));
    Ok(url.into())
}

/// A link as it may be shown: without a password.
pub fn shown(link: &str) -> String {
    match Url::parse(link) {
        Ok(mut u) if u.password().is_some() => {
            let _ = u.set_password(None);
            u.into()
        }
        _ => link.into(),
    }
}
