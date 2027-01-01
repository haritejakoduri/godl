//! Saved credentials for remote storage. A list of typed connections, so
//! another kind of backend can join WebDAV without a new file format.

use std::{fs, io, path::PathBuf};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::{paths, store::nullable};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    WebDav,
    /// FTP, FTPS or SFTP, as its address says.
    Ftp,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Connection {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    /// Base URL, including the scheme.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
    /// Skip TLS verification, for a self-signed server.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub insecure: bool,
    /// Set by [`Book::add`].
    #[serde(default)]
    pub created_at: DateTime<Local>,
}

/// The connections file.
pub struct Book {
    path: PathBuf,
}

#[derive(Default, Serialize, Deserialize)]
struct Contents {
    #[serde(default, deserialize_with = "nullable")]
    connections: Vec<Connection>,
}

impl Book {
    pub fn open() -> Result<Self> {
        Ok(Self { path: paths::connections_path()? })
    }

    pub fn at(path: PathBuf) -> Self {
        Self { path }
    }

    /// Another file in the folder that this one is in.
    pub fn beside(&self, name: &str) -> PathBuf {
        self.path.with_file_name(name)
    }

    pub fn list(&self) -> Result<Vec<Connection>> {
        let data = match fs::read(&self.path) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e).with_context(|| format!("reading {}", self.path.display())),
        };
        let c: Contents = serde_json::from_slice(&data).with_context(|| format!("parsing {}", self.path.display()))?;
        Ok(c.connections)
    }

    fn save(&self, connections: Vec<Connection>) -> Result<()> {
        let data = serde_json::to_vec_pretty(&Contents { connections })?;
        paths::write_private(&self.path, &data).with_context(|| format!("writing {}", self.path.display()))
    }

    pub fn get(&self, name: &str) -> Result<Connection> {
        match self.list()?.into_iter().find(|c| c.name == name) {
            Some(c) => Ok(c),
            None => bail!("connection {name:?} not found (see \"godl connection list\")"),
        }
    }

    /// Saves a connection, replacing one of the same name but keeping
    /// when it was first added.
    pub fn add(&self, mut c: Connection) -> Result<()> {
        let mut all = self.list()?;
        c.created_at = Local::now();
        match all.iter_mut().find(|e| e.name == c.name) {
            Some(old) => {
                c.created_at = old.created_at;
                *old = c;
            }
            None => all.push(c),
        }
        self.save(all)
    }

    pub fn remove(&self, name: &str) -> Result<()> {
        let mut all = self.list()?;
        let before = all.len();
        all.retain(|c| c.name != name);
        if all.len() == before {
            bail!("connection {name:?} not found");
        }
        self.save(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_replace_get_remove() {
        let t = tempfile::tempdir().unwrap();
        let b = Book::at(t.path().join("connections.json"));
        assert!(b.list().unwrap().is_empty());
        let nas = |url: &str| Connection {
            name: "nas".into(),
            kind: Kind::WebDav,
            url: url.into(),
            username: String::new(),
            password: "p".into(),
            insecure: false,
            created_at: Default::default(),
        };
        b.add(nas("http://a")).unwrap();
        let first = b.get("nas").unwrap().created_at;
        assert!(first.timestamp() > 0);
        b.add(nas("http://b")).unwrap();
        let got = b.get("nas").unwrap();
        assert_eq!((got.url.as_str(), got.created_at), ("http://b", first));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&b.path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(b.remove("other").is_err());
        b.remove("nas").unwrap();
        assert!(b.get("nas").unwrap_err().to_string().contains("not found"));
    }

    #[test]
    fn reads_the_go_releases_file() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("c.json");
        fs::write(
            &p,
            r#"{"connections":[{"name":"n","type":"webdav","url":"https://h/","created_at":"2026-01-02T03:04:05.123456789+02:00"}]}"#,
        )
        .unwrap();
        assert_eq!(Book::at(p.clone()).get("n").unwrap().url, "https://h/");
        fs::write(&p, r#"{"connections":null}"#).unwrap();
        assert!(Book::at(p).list().unwrap().is_empty());
    }
}
