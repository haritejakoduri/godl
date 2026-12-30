//! The browser button: an extension that hands links to the godl on the
//! same computer. It's let in once, by whoever looks at godl's own page and
//! sees the number the button shows too. From then on it can add
//! downloads, and see what the devices it could send them to are called.

use std::{
    io::{Cursor, Write},
    sync::Mutex,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use rusqlite::Connection;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::Devices;
use crate::httpserve::{random_token, same};

const TO_ANSWER: Duration = Duration::from_secs(180);
const ASK_AGAIN: Duration = Duration::from_secs(1);
const ASKED_NO: Duration = Duration::from_secs(60);
const MOST: usize = 20;

struct Button {
    id: String,
    name: String,
    /// The extension's own address, which no website can have.
    origin: String,
    /// Only what it hashes to is kept.
    token: String,
}

struct Ask {
    id: String,
    name: String,
    origin: String,
    number: String,
    since: Instant,
    /// `None` until someone has said.
    yes: Option<bool>,
}

#[derive(Default)]
struct Inner {
    all: Vec<Button>,
    ask: Option<Ask>,
    /// Not before this may another ask.
    not_before: Option<Instant>,
}

pub struct Buttons(Mutex<Inner>);

#[derive(Serialize)]
pub struct View {
    buttons: Vec<Named>,
    ask: Option<Asking>,
}

#[derive(Serialize)]
struct Named {
    id: String,
    name: String,
}

#[derive(Serialize)]
struct Asking {
    name: String,
    number: String,
}

/// Whether a request comes from an extension. Browsers write this
/// themselves, and a website's always begins with http.
pub fn is_extension(origin: &str) -> bool {
    ["chrome-extension://", "moz-extension://"].iter().any(|s| {
        let id = origin.strip_prefix(s).unwrap_or_default();
        !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn hash(token: &str) -> String {
    hex::encode(Sha256::digest(token))
}

impl Buttons {
    pub(super) fn load(db: &Connection) -> Result<Self> {
        let mut q = db.prepare("SELECT id, name, origin, token FROM browser_buttons ORDER BY rowid")?;
        let read = |r: &rusqlite::Row| Ok(Button { id: r.get(0)?, name: r.get(1)?, origin: r.get(2)?, token: r.get(3)? });
        let all = q.query_map([], read)?.collect::<rusqlite::Result<_>>()?;
        Ok(Self(Mutex::new(Inner { all, ..Default::default() })))
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        let mut i = self.0.lock().unwrap_or_else(|e| e.into_inner());
        i.ask.take_if(|a| a.since.elapsed() > TO_ANSWER);
        i
    }

    pub(super) fn view(&self) -> View {
        let i = self.inner();
        let ask = i.ask.as_ref().filter(|a| a.yes.is_none());
        View {
            buttons: i.all.iter().map(|b| Named { id: b.id.clone(), name: b.name.clone() }).collect(),
            ask: ask.map(|a| Asking { name: a.name.clone(), number: a.number.clone() }),
        }
    }

    /// Someone clicked "Connect" in a browser. Returns which asking it is,
    /// and the number to show.
    pub fn ask(&self, name: &str, origin: &str) -> Result<(String, String)> {
        let mut i = self.inner();
        if i.not_before.is_some_and(|t| t > Instant::now()) {
            bail!("wait a little, then try again");
        }
        if i.ask.as_ref().is_some_and(|a| a.origin != origin && a.yes.is_none()) {
            bail!("another browser is being connected");
        }
        if i.all.len() >= MOST {
            bail!("too many browsers are connected already; remove one in godl");
        }
        i.not_before = Some(Instant::now() + ASK_AGAIN);
        let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
        let name = if name.trim().is_empty() { "A browser".into() } else { name.trim().to_string() };
        let (id, number) = (random_token(), format!("{:06}", rand::random_range(0..1_000_000)));
        i.ask = Some(Ask { id: id.clone(), name, origin: origin.into(), number: number.clone(), since: Instant::now(), yes: None });
        Ok((id, number))
    }

    /// The first with the right token from the right extension.
    pub fn knows(&self, token: &str, origin: &str) -> bool {
        let token = hash(token);
        self.inner().all.iter().any(|b| same(&b.token, &token) && b.origin == origin)
    }

    pub fn same(&self, yes: bool) -> Result<()> {
        let mut i = self.inner();
        i.ask.as_mut().context("no browser is asking any more")?.yes = Some(yes);
        if !yes {
            i.not_before = Some(Instant::now() + ASKED_NO);
        }
        Ok(())
    }
}

/// What becomes of someone's asking.
#[derive(Debug, PartialEq)]
pub enum Answer {
    Wait,
    No,
    /// With the token, which is given out once.
    Yes(String),
}

impl Devices {
    pub fn button_answer(&self, id: &str, origin: &str) -> Answer {
        let mut i = self.buttons.inner();
        let Some(a) = i.ask.take_if(|a| same(&a.id, id) && a.origin == origin) else { return Answer::No };
        match a.yes {
            None => {
                i.ask = Some(a);
                Answer::Wait
            }
            Some(false) => Answer::No,
            Some(true) => {
                let token = random_token();
                let b = Button { id: Self::new_id(), name: a.name, origin: a.origin, token: hash(&token) };
                // The same browser again takes its own place.
                let old: Vec<String> = i.all.extract_if(.., |o| o.origin == b.origin).map(|o| o.id).collect();
                old.iter().for_each(|o| self.write("DELETE FROM browser_buttons WHERE id=?", &[o]));
                self.write("INSERT INTO browser_buttons VALUES (?, ?, ?, ?)", &[&b.id, &b.name, &b.origin, &b.token]);
                i.all.push(b);
                Answer::Yes(token)
            }
        }
    }

    pub fn remove_button(&self, id: &str) {
        self.buttons.inner().all.retain(|b| b.id != id);
        self.write("DELETE FROM browser_buttons WHERE id=?", &[&id]);
    }
}

macro_rules! files {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_bytes!(concat!("../../extension/", $name)))),*]
    };
}

const FILES: &[(&str, &[u8])] = files![
    "manifest.json",
    "background.js",
    "common.js",
    "page.js",
    "popup.html",
    "popup.css",
    "popup.js",
    "font.woff2",
    "icon-16.png",
    "icon-32.png",
    "icon-48.png",
    "icon-128.png",
    "LICENSES.txt",
];

/// The extension as a ZIP. Chrome is shown the folder it's unpacked to, so
/// it has one in it. Firefox takes the ZIP itself, and only with nothing
/// around the files: `folder` is empty for that.
pub fn package(folder: &str) -> Result<Vec<u8>> {
    let mut z = zip::ZipWriter::new(Cursor::new(vec![]));
    let how = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in FILES {
        z.start_file(format!("{folder}{name}"), how)?;
        z.write_all(data)?;
    }
    Ok(z.finish()?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_extensions_are_extensions() {
        for (o, is) in [
            ("chrome-extension://abcdefghijklmnop", true),
            ("moz-extension://4f1c2a-11", true),
            ("https://evil.example", false),
            ("chrome-extension://", false),
            ("chrome-extension://a.evil.example", false),
            ("null", false),
            ("", false),
        ] {
            assert_eq!(is_extension(o), is, "{o}");
        }
    }

    #[test]
    fn the_package_is_whole() {
        for folder in ["", "godl-button/"] {
            whole(folder);
        }
    }

    fn whole(folder: &str) {
        let mut z = zip::ZipArchive::new(Cursor::new(package(folder).unwrap())).unwrap();
        let manifest: serde_json::Value = serde_json::from_reader(z.by_name(&format!("{folder}manifest.json")).unwrap()).unwrap();
        let mut named = vec![manifest["background"]["service_worker"].clone(), manifest["action"]["default_popup"].clone()];
        named.extend(manifest["icons"].as_object().unwrap().values().cloned());
        for n in named {
            z.by_name(&format!("{folder}{}", n.as_str().unwrap())).unwrap();
        }
        assert_eq!(manifest["permissions"], serde_json::json!(["activeTab", "contextMenus", "scripting", "storage"]));
        assert_eq!(manifest["host_permissions"], serde_json::json!(["http://127.0.0.1/*"]));
        // Among the others, it'd turn the extension off till that's been agreed to.
        assert_eq!(manifest["optional_permissions"], serde_json::json!(["downloads"]));
    }
}
