//! A backup as a file: what it looks like, and how one with passwords in it
//! is locked. What goes in it and what's made of it is up to
//! `daemon::backup`.
//!
//! One without passwords is JSON packed by gzip. One with them is the same,
//! encrypted, with a header that says how its key is made of the password.

use std::{
    collections::BTreeMap,
    io::{Read, Write},
    sync::Mutex,
};

use anyhow::{Context, Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store::nullable;

/// Goes up when a godl from before would misread what's in it. Another
/// section or field is no reason: those are passed over.
pub const VERSION: i64 = 1;
/// The largest file, and what may come out of it.
pub const MOST: usize = 32 << 20;
const MOST_INSIDE: usize = 48 << 20;
pub const SHORTEST_PASSWORD: usize = 8;

const MAGIC: &[u8] = b"godl-locked";
/// Of the header, which is: that, this, memory in KiB, passes, lanes, salt
/// and nonce.
const LOCK: u8 = 1;
const SALT: usize = 16;
const NONCE: usize = 24;
const HEADER: usize = MAGIC.len() + 1 + 3 * 4 + SALT + NONCE;
/// Argon2id with what RFC 9106 has for machines with less memory. What a
/// file asks for is held to some more than that: it may be from anyone.
const COST: [u32; 3] = if cfg!(test) { [1 << 10, 1, 1] } else { [64 << 10, 3, 4] };
const MOST_COST: [u32; 3] = [256 << 10, 10, 8];

/// What can be chosen to go in, as the page and `--only` name it.
pub const PARTS: &[(&str, &str)] = &[
    ("settings", "Settings and folders"),
    ("follows", "Channels and feeds"),
    ("history", "History and what you watched"),
    ("servers", "Servers and TV channels"),
];

/// All of a backup, unlocked.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Contents {
    pub godl_backup: i64,
    /// The godl that made it, when in Unix time, and on what.
    pub version: String,
    pub made: i64,
    pub system: String,
    /// The folders that paths in it may begin with.
    pub home: String,
    pub downloads: String,
    /// What was left out, and has to be typed in again.
    #[serde(deserialize_with = "nullable")]
    pub again: Vec<String>,
    /// By the names of `daemon::backup::SECTIONS`.
    pub sections: BTreeMap<String, Value>,
}

/// What's asked of the daemon. Files travel as base64.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Ask {
    /// With a password, what's secret goes in as well.
    Make {
        parts: Vec<String>,
        password: String,
    },
    /// Says what's in one and changes nothing.
    Look {
        data: String,
        password: String,
    },
    Load {
        data: String,
        password: String,
        choice: Choice,
    },
}

/// What to take from a backup.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    /// Those of [`PARTS`]. The settings replace those here, and all else is
    /// added to what's here.
    pub parts: Vec<String>,
    /// Have the passwords and sign-ins in it replace those here.
    pub secrets: bool,
}

/// Answers all of them, as far as it applies.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Answer {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub data: String,
    /// It needs its password first; nothing else is known yet.
    pub locked: bool,
    pub made: i64,
    pub version: String,
    pub system: String,
    pub parts: Vec<Part>,
    /// Passwords and the like in it, by what they're for.
    pub secrets: Vec<String>,
    /// What isn't in it and has to be typed in again.
    pub again: Vec<String>,
    /// The settings here have never been changed.
    pub untouched: bool,
    /// What the user should know of how it went.
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Part {
    pub id: String,
    pub title: String,
    pub count: usize,
    /// Some of what's in it, by name.
    pub names: Vec<String>,
    /// Once it's loaded: how many weren't here before.
    pub added: usize,
}

pub fn is_locked(data: &[u8]) -> bool {
    data.starts_with(MAGIC)
}

/// The file for these contents, locked if there's a password.
pub fn write(c: &Contents, password: &str) -> Result<Vec<u8>> {
    let json = serde_json::to_vec(c)?;
    if json.len() > MOST_INSIDE {
        bail!("that’s more than one file can hold; leave out the history");
    }
    let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
    gz.write_all(&json)?;
    let data = gz.finish()?;
    let data = if password.is_empty() { data } else { lock(&data, password)? };
    if data.len() > MOST {
        bail!("that’s more than one file can hold; leave out the history");
    }
    Ok(data)
}

pub fn read(data: &[u8], password: &str) -> Result<Contents> {
    if data.len() > MOST {
        bail!("this file is too large to be a backup of godl");
    }
    let open = if is_locked(data) { Some(unlock(data, password)?) } else { None };
    let packed = open.as_deref().unwrap_or(data);
    let not_one = || anyhow!("this isn’t a backup of godl");
    let mut json = vec![];
    flate2::read::GzDecoder::new(packed).take(MOST_INSIDE as u64 + 1).read_to_end(&mut json).map_err(|_| not_one())?;
    if json.len() > MOST_INSIDE {
        bail!("this file is too large to be a backup of godl");
    }
    /// Read first: a newer one may be laid out differently.
    #[derive(Deserialize)]
    struct Mark {
        godl_backup: i64,
    }
    let mark: Mark = serde_json::from_slice(&json).map_err(|_| not_one())?;
    if mark.godl_backup > VERSION {
        return Err(newer());
    }
    if mark.godl_backup < 1 {
        return Err(not_one());
    }
    serde_json::from_slice(&json).context("this backup is damaged")
}

fn newer() -> anyhow::Error {
    anyhow!("this backup was made by a newer godl. Update this one first, then load it again")
}

fn cipher(password: &str, salt: &[u8], [memory, passes, lanes]: [u32; 3]) -> Result<XChaCha20Poly1305> {
    // Each takes a good deal of memory, so there's one at a time.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let params = Params::new(memory, passes, lanes, Some(32)).map_err(|_| anyhow!("this backup is damaged"))?;
    let mut key = [0; 32];
    let argon = Argon2::new(Algorithm::Argon2id, argon2::Version::V0x13, params);
    argon.hash_password_into(password.as_bytes(), salt, &mut key).map_err(|e| anyhow!("making the key: {e}"))?;
    Ok(XChaCha20Poly1305::new(&key.into()))
}

fn lock(data: &[u8], password: &str) -> Result<Vec<u8>> {
    if password.chars().count() < SHORTEST_PASSWORD {
        bail!("the password needs at least {SHORTEST_PASSWORD} characters");
    }
    let (salt, nonce) = (rand::random::<[u8; SALT]>(), rand::random::<[u8; NONCE]>());
    let mut out = [MAGIC, &[LOCK]].concat();
    COST.iter().for_each(|n| out.extend(n.to_le_bytes()));
    out.extend(salt);
    out.extend(nonce);
    // The header can't be changed either.
    let sealed = cipher(password, &salt, COST)?.encrypt(&nonce.into(), Payload { msg: data, aad: &out });
    out.extend(sealed.map_err(|_| anyhow!("locking the file didn’t work"))?);
    Ok(out)
}

/// Wrong rather than missing: that is asked for first.
fn unlock(data: &[u8], password: &str) -> Result<Vec<u8>> {
    if data.get(MAGIC.len()).is_some_and(|v| *v > LOCK) {
        return Err(newer());
    }
    let (header, sealed) = data.split_at_checked(HEADER).context("this backup is damaged")?;
    if password.is_empty() {
        bail!("this backup is locked with a password");
    }
    let rest = &header[MAGIC.len() + 1..];
    let number = |i: usize| u32::from_le_bytes(rest[i * 4..][..4].try_into().expect("four bytes"));
    let cost = [number(0), number(1), number(2)];
    if cost.iter().zip(MOST_COST).any(|(n, most)| *n == 0 || *n > most) {
        bail!("this backup is damaged");
    }
    let (salt, nonce) = rest[12..].split_at(SALT);
    let nonce: [u8; NONCE] = nonce.try_into().expect("the rest of it");
    let open = cipher(password, salt, cost)?.decrypt(&nonce.into(), Payload { msg: sealed, aad: header });
    open.map_err(|_| anyhow!("that’s not the password of this backup, or the file is damaged"))
}

/// What a backup is called, in a folder with others.
pub fn file_name() -> String {
    format!("godl-backup-{}.godl", chrono::Local::now().format("%Y-%m-%d"))
}

/// The same without a login in it, and whether there was one. A link can
/// carry it before the server's name or among what comes after a "?".
pub fn without_login(link: &str) -> (String, bool) {
    if let Some(query) = link.strip_prefix("magnet:?") {
        return without_passkeys(query);
    }
    let Ok(mut u) = url::Url::parse(link) else { return (link.into(), false) };
    if !u.has_host() {
        return (link.into(), false);
    }
    let mut had = !u.username().is_empty() || u.password().is_some();
    if had {
        let _ = (u.set_username(""), u.set_password(None));
    }
    let pairs: Vec<(String, String)> = u.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    let kept: Vec<_> = pairs.iter().filter(|(k, _)| !is_login(k)).collect();
    if kept.len() < pairs.len() {
        had = true;
        u.set_query(None);
        if !kept.is_empty() {
            u.query_pairs_mut().extend_pairs(kept);
        }
    }
    // As servers for TV and films have it: /movie/name/password/7.mp4.
    let path: Vec<&str> = u.path().split('/').collect();
    if let ["", "live" | "movie" | "series" | "timeshift" | "playlist", _, _, rest @ ..] = &path[..]
        && !rest.is_empty()
    {
        had = true;
        let path = format!("/{}/-/-/{}", path[1], rest.join("/"));
        u.set_path(&path);
    }
    // As it was written, if nothing had to go.
    if had { (u.into(), true) } else { (link.into(), false) }
}

fn is_login(name: &str) -> bool {
    const LOGINS: &str = "username user login password passwd pass pwd passkey token access_token auth auth_token authkey apikey api_key \
                          key secret sig signature session sessionid x-amz-signature x-amz-credential x-amz-security-token";
    LOGINS.split_whitespace().any(|l| name.eq_ignore_ascii_case(l))
}

/// A private tracker knows its members by a long word in its address.
fn without_passkeys(query: &str) -> (String, bool) {
    let secret = |part: &&str| {
        let Some(tracker) = part.strip_prefix("tr").and_then(|t| t.split_once('=')).map(|(_, t)| t) else { return false };
        let tracker = percent_encoding::percent_decode_str(tracker).decode_utf8_lossy();
        let path = tracker.split_once("://").map_or(&*tracker, |(_, t)| t).split_once('/').map_or("", |(_, p)| p);
        tracker.contains('@') || path.split(['/', '?', '=', '&']).any(|w| w.len() >= 16 && w.bytes().all(|b| b.is_ascii_alphanumeric()))
    };
    let all: Vec<&str> = query.split('&').collect();
    let kept: Vec<&str> = all.iter().filter(|p| !secret(p)).copied().collect();
    (format!("magnet:?{}", kept.join("&")), kept.len() < all.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some() -> Contents {
        let sections = [("history".to_string(), serde_json::json!([1, 2]))].into();
        Contents { godl_backup: VERSION, home: "/home/a".into(), again: vec!["TorBox key".into()], sections, ..Default::default() }
    }

    fn packed(json: &str) -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
        gz.write_all(json.as_bytes()).unwrap();
        gz.finish().unwrap()
    }

    fn why(data: &[u8], password: &str) -> String {
        read(data, password).err().unwrap().to_string()
    }

    #[test]
    fn comes_back_as_it_was() {
        let c = read(&write(&some(), "").unwrap(), "").unwrap();
        assert_eq!((c.home.as_str(), &c.sections["history"][1]), ("/home/a", &Value::from(2)));
    }

    #[test]
    fn a_locked_one_needs_its_password() {
        assert!(write(&some(), "short").unwrap_err().to_string().contains("at least 8"));
        let data = write(&some(), "correct horse").unwrap();
        assert!(is_locked(&data) && !data.windows(4).any(|w| w == b"home"));
        assert_eq!(read(&data, "correct horse").unwrap().home, "/home/a");
        assert!(why(&data, "").contains("locked with a password"));
        assert!(why(&data, "correct horsf").contains("not the password"));
        // Neither what's in it nor its header can be changed.
        for at in [data.len() - 1, HEADER, HEADER - 1, MAGIC.len() + 5] {
            let mut bad = data.clone();
            bad[at] ^= 1;
            assert!(read(&bad, "correct horse").is_err(), "{at}");
        }
        assert_ne!(data, write(&some(), "correct horse").unwrap(), "each has a salt of its own");
    }

    /// It may be from anyone, and ask for all the memory there is.
    #[test]
    fn asks_for_no_more_than_it_may() {
        let mut data = write(&some(), "correct horse").unwrap();
        data[MAGIC.len() + 1..][..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(why(&data, "correct horse"), "this backup is damaged");
        assert_eq!(why(&data[..HEADER - 1], "correct horse"), "this backup is damaged");
    }

    #[test]
    fn refuses_what_it_cant_read() {
        assert!(why(&packed(r#"{"godl_backup":2,"sections":7}"#), "").contains("newer godl"));
        let mut locked = write(&some(), "correct horse").unwrap();
        locked[MAGIC.len()] = LOCK + 1;
        assert!(why(&locked, "correct horse").contains("newer godl"));
        for not in [b"".to_vec(), b"{}".to_vec(), packed("{}"), packed("[]"), packed(r#"{"godl_backup":0}"#), vec![0x1f, 0x8b]] {
            assert!(why(&not, "").contains("isn’t a backup"));
        }
        // What a later one has besides is passed over.
        assert!(read(&packed(r#"{"godl_backup":1,"more":[1],"again":null,"sections":{"new":{}}}"#), "").is_ok());
        let bomb = packed(&" ".repeat(MOST_INSIDE + 2));
        assert!(bomb.len() < 1 << 20 && why(&bomb, "").contains("too large"));
    }

    #[test]
    fn finds_logins_in_links() {
        let same = [
            "https://x.test/watch?v=1&list=a%20b",
            "tv:News",
            "nas:/Films",
            "magnet:?xt=urn:btih:ab&tr=udp%3A%2F%2Ft.test%3A80%2Fannounce",
        ];
        for link in same {
            assert_eq!(without_login(link), (link.into(), false));
        }
        for (link, left) in [
            ("https://me:pw@x.test/a?b=1", "https://x.test/a?b=1"),
            ("http://tv.test/get.php?username=a&password=b&type=m3u", "http://tv.test/get.php?type=m3u"),
            ("https://x.test/a?TOKEN=1", "https://x.test/a"),
            ("http://tv.test:80/movie/me/pw/7.mp4", "http://tv.test/movie/-/-/7.mp4"),
            ("magnet:?xt=urn:btih:ab&tr=https%3A%2F%2Ft.test%2F0123456789abcdef0123%2Fannounce", "magnet:?xt=urn:btih:ab"),
            ("magnet:?xt=urn:btih:ab&tr.1=https://t.test/a?passkey=0123456789abcdef0123", "magnet:?xt=urn:btih:ab"),
        ] {
            assert_eq!(without_login(link), (left.into(), true));
        }
    }
}
