//! Backups: gathering what goes in one, and adding what's in one to what's
//! here. Each kind of thing is a [`Section`], see `sections.rs`.
//!
//! A backup may be from someone else. So whatever is in one is checked as if
//! the user had typed it in, it never says where something is written, and
//! what would open godl to others or replace a password takes a tick of its
//! own.

mod sections;
#[cfg(all(test, unix))]
mod tests;

use std::{
    collections::{BTreeMap, HashMap},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    body::Body,
    extract::{self, State},
    http::{StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use chrono::Local;
use serde::Deserialize;
use serde_json::{Value, json};

use self::sections::SECTIONS;
use super::Daemon;
use crate::{
    backup::{self, Answer, Ask, Choice, Contents, PARTS, Part},
    disk, fileserver, folders,
    httpserve::random_token,
    jobreq, paths,
    store::Settings,
    version::VERSION,
    webui::{Input, OrStatus, Reply, body, json as answer},
};

/// How many of a part's things are named before it's loaded.
const NAMED: usize = 12;
const MOST_NOTES: usize = 40;
/// How long the page has to fetch one it had made, or to say what to take
/// from one it sent.
const KEPT: Duration = Duration::from_secs(15 * 60);

/// One kind of thing in a backup. To add one: implement this, and name it in
/// [`SECTIONS`], which are loaded in that order. A godl that doesn't know a
/// section passes it over, so none needs another [`backup::VERSION`].
pub(super) trait Section: Sync {
    /// What it's called in the file, for good.
    fn name(&self) -> &'static str;
    /// The one of [`PARTS`] that it's chosen by.
    fn part(&self) -> &'static str;
    /// All there is of it, a list unless [`Section::look`] says otherwise.
    fn pack(&self, d: &Daemon, out: &mut Packing) -> Result<Value>;
    /// What a file has of it, for the user to choose by. Nothing is checked
    /// yet but what's looked at here.
    fn look(&self, data: &Value, seen: &mut Seen) {
        seen.count += data.as_array().map_or(0, Vec::len);
    }
    /// Adds it to what's here. It may be from anyone: see above.
    fn load(&self, d: &Arc<Daemon>, data: Value, to: &mut Loading) -> Result<()>;
}

pub(super) struct Packing {
    /// Whether passwords go in: only ever in a locked file.
    pub secrets: bool,
    /// What's left out for that, to be typed in again.
    pub again: Vec<String>,
}

#[derive(Default)]
pub(super) struct Seen {
    pub count: usize,
    pub names: Vec<String>,
    pub secrets: Vec<String>,
}

pub(super) struct Loading {
    /// Whether what's secret in it may replace what's here.
    pub secrets: bool,
    pub places: Places,
    pub added: usize,
    pub notes: Vec<String>,
    /// The new IDs of the downloads in it, by those they had.
    pub jobs: HashMap<String, String>,
    /// To be put into effect, once a section has set it.
    pub settings: Option<Settings>,
}

impl Loading {
    pub fn note(&mut self, note: impl Into<String>) {
        if self.notes.len() < MOST_NOTES {
            self.notes.push(note.into());
        }
    }
}

/// Finds the folders in a backup again, on what may be another system.
pub(super) struct Places {
    windows: bool,
    /// What a path may begin with there, and what that is here.
    known: Vec<(Vec<String>, PathBuf)>,
    found: HashMap<String, Option<PathBuf>>,
}

/// A path's parts, whichever system it's from. `None` if it leads back up.
fn parts_of(path: &str, windows: bool) -> Option<Vec<String>> {
    let cut = |c: char| c == '/' || (windows && c == '\\');
    let parts: Vec<String> = path.split(cut).filter(|p| !p.is_empty() && *p != ".").map(String::from).collect();
    (!parts.iter().any(|p| p == ".." || p.contains('\0'))).then_some(parts)
}

impl Places {
    fn new(d: &Daemon, c: &Contents) -> Result<Self> {
        let windows = c.system == "windows";
        let mut known = vec![];
        for (there, here) in [(&c.downloads, Some(d.downloads()?)), (&c.home, paths::home_dir().ok())] {
            if let (Some(there), Some(here)) = (parts_of(there, windows).filter(|p| !p.is_empty()), here) {
                known.push((there, here));
            }
        }
        Ok(Self { windows, known, found: HashMap::new() })
    }

    /// The folder that a path in the backup is here, if it's there already
    /// and one that may be downloaded to. None is ever made.
    pub fn folder(&mut self, d: &Daemon, path: &str) -> Option<PathBuf> {
        if let Some(f) = self.found.get(path) {
            return f.clone();
        }
        let found = disk::wait(|| self.look(d, path));
        self.found.insert(path.into(), found.clone());
        found
    }

    fn look(&self, d: &Daemon, path: &str) -> Option<PathBuf> {
        let parts = parts_of(path, self.windows)?;
        let within = |(there, here): &(Vec<String>, PathBuf)| Some((here.clone(), parts.strip_prefix(&there[..])?.to_vec()));
        let mut all: Vec<(PathBuf, Vec<String>)> = self.known.iter().filter_map(within).collect();
        if Path::new(path).is_absolute() {
            all.push((PathBuf::new(), vec![path.to_string()]));
        }
        all.into_iter().find_map(|(base, rest)| {
            let dir = paths::clean(&rest.iter().fold(base.clone(), |p, r| p.join(r)));
            // What's hidden is some program's own.
            let below = dir.strip_prefix(&base).unwrap_or(&dir);
            let hidden = below.components().any(|c| matches!(c, Component::Normal(n) if n.to_string_lossy().starts_with('.')));
            // Listing it also refuses godl's own.
            (!hidden && dir.is_dir() && d.folders.list(&paths::to_string(&dir)).is_ok()).then_some(dir)
        })
    }

    /// A path's last part, as a name that can be used here.
    pub fn name(&self, path: &str) -> Option<String> {
        let name = paths::usable(&parts_of(path, self.windows)?.pop()?).replace(['/', '\\'], "_");
        (name != "." && name.len() < 250 && !name.contains(char::is_control)).then_some(name)
    }
}

/// Something the page is about to come back for.
struct Waiting {
    id: String,
    /// What to save it as. Empty for one that was sent.
    name: String,
    file: Vec<u8>,
    /// Of one that was sent, once it's open.
    contents: Option<Contents>,
}

#[derive(Default)]
pub(super) struct Backups {
    waiting: Mutex<Option<Waiting>>,
}

fn chosen(parts: &[String]) -> Result<Vec<&'static str>> {
    if let Some(p) = parts.iter().find(|p| !PARTS.iter().any(|(id, _)| id == p)) {
        bail!("{p:?} isn’t part of a backup; there are {}", PARTS.iter().map(|(id, _)| *id).collect::<Vec<_>>().join(", "));
    }
    Ok(PARTS.iter().map(|(id, _)| *id).filter(|id| parts.is_empty() || parts.iter().any(|p| p == id)).collect())
}

fn short(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(120).collect()
}

impl Daemon {
    /// Answers the command line. The page has its own ways in, as it sends
    /// files as they are.
    pub(super) async fn backup(self: &Arc<Self>, ask: Ask) -> Result<Answer> {
        let read = |data: &str| BASE64_STANDARD.decode(data).context("bad request");
        match ask {
            Ask::Make { parts, password } => {
                let (file, a) = self.backup_file(&parts, &password)?;
                Ok(Answer { data: BASE64_STANDARD.encode(file), ..a })
            }
            Ask::Look { data, password } => {
                let data = read(&data)?;
                if backup::is_locked(&data) && password.is_empty() {
                    return Ok(Answer { locked: true, ..Default::default() });
                }
                Ok(self.look_at_backup(&disk::wait(|| backup::read(&data, &password))?))
            }
            Ask::Load { data, password, choice } => {
                let data = read(&data)?;
                self.load_backup(disk::wait(|| backup::read(&data, &password))?, choice).await
            }
        }
    }

    /// Makes one of these parts, or of all if there are none. With a
    /// password, what's secret goes in as well.
    fn backup_file(&self, parts: &[String], password: &str) -> Result<(Vec<u8>, Answer)> {
        let parts = chosen(parts)?;
        let mut out = Packing { secrets: !password.is_empty(), again: vec![] };
        let mut all = BTreeMap::new();
        for s in SECTIONS.iter().filter(|s| parts.contains(&s.part())) {
            all.insert(s.name().to_string(), s.pack(self, &mut out).with_context(|| format!("reading the {}", s.name()))?);
        }
        let c = Contents {
            godl_backup: backup::VERSION,
            version: VERSION.into(),
            made: Local::now().timestamp(),
            system: std::env::consts::OS.into(),
            home: paths::home_dir().map(|h| paths::to_string(&h)).unwrap_or_default(),
            downloads: paths::to_string(&self.downloads()?),
            again: out.again,
            sections: all,
        };
        let file = disk::wait(|| backup::write(&c, password))?;
        Ok((file, Answer { name: backup::file_name(), ..self.look_at_backup(&c) }))
    }

    fn look_at_backup(&self, c: &Contents) -> Answer {
        let mut secrets = vec![];
        let part = |(id, title): &(&str, &str)| {
            let mut seen = Seen::default();
            let its: Vec<_> = SECTIONS.iter().filter(|s| s.part() == *id).filter_map(|s| Some((s, c.sections.get(s.name())?))).collect();
            its.iter().for_each(|(s, data)| s.look(data, &mut seen));
            secrets.append(&mut seen.secrets);
            let names = seen.names.iter().take(NAMED).map(|n| short(n)).collect();
            (!its.is_empty()).then(|| Part { id: id.to_string(), title: title.to_string(), count: seen.count, names, added: 0 })
        };
        let parts = PARTS.iter().filter_map(part).collect();
        // How godl is opened is never in a backup, so it's no loss either.
        let new = Settings::default();
        let now = Settings {
            webui: new.webui,
            webui_port: new.webui_port,
            webui_network: new.webui_network,
            webui_https: new.webui_https,
            ..self.settings()
        };
        Answer {
            made: c.made,
            version: short(&c.version),
            system: short(&c.system),
            parts,
            secrets,
            again: c.again.iter().take(MOST_NOTES).map(|a| short(a)).collect(),
            untouched: now == new,
            ..Default::default()
        }
    }

    async fn load_backup(self: &Arc<Self>, mut c: Contents, choice: Choice) -> Result<Answer> {
        let parts = chosen(&choice.parts)?;
        let mut to = Loading {
            secrets: choice.secrets,
            places: Places::new(self, &c)?,
            added: 0,
            notes: vec![],
            jobs: HashMap::new(),
            settings: None,
        };
        let mut a = self.look_at_backup(&c);
        a.parts.retain(|p| parts.contains(&p.id.as_str()));
        for s in SECTIONS.iter().filter(|s| parts.contains(&s.part())) {
            let Some(data) = c.sections.remove(s.name()) else { continue };
            to.added = 0;
            s.load(self, data, &mut to).with_context(|| format!("the {} in this backup can’t be used", s.name()))?;
            // They're first, so that nothing is changed if they're refused.
            if let Some(new) = to.settings.take() {
                let mine = self.settings().torbox_api_key;
                let mut done = self.apply_settings(new.clone()).await;
                // A key that has run out is no reason to do without the rest.
                if done.is_err() && new.torbox_api_key != mine {
                    done = self.apply_settings(Settings { torbox_api_key: mine, ..new }).await;
                    if done.is_ok() {
                        to.note("TorBox doesn’t accept the key in this backup, so it wasn’t taken.");
                    }
                }
                done.with_context(|| format!("the {} in this backup can’t be used", s.name()))?;
            }
            if let Some(p) = a.parts.iter_mut().find(|p| p.id == s.part()) {
                p.added += to.added;
            }
        }
        self.follower.changed();
        a.notes = to.notes.iter().map(|n| n.chars().filter(|c| !c.is_control()).take(400).collect()).collect();
        Ok(a)
    }

    /// Keeps something for the page for a while, and says by what name.
    fn wait_with(self: &Arc<Self>, name: String, file: Vec<u8>, contents: Option<Contents>) -> String {
        let id = random_token();
        *self.backups.waiting.lock().unwrap() = Some(Waiting { id: id.clone(), name, file, contents });
        let (d, its) = (Arc::downgrade(self), id.clone());
        tokio::spawn(async move {
            tokio::time::sleep(KEPT).await;
            if let Some(d) = d.upgrade() {
                let mut now = d.backups.waiting.lock().unwrap();
                now.take_if(|w| w.id == its);
            }
        });
        id
    }

    fn waiting<T>(&self, id: &str, f: impl FnOnce(&mut Waiting) -> Option<T>) -> Result<T> {
        let mut now = self.backups.waiting.lock().unwrap();
        now.as_mut().filter(|w| w.id == id).and_then(f).context("that was too long ago; begin again")
    }

    /// Saves one where downloads go, for the phone apps: a page can't save
    /// files there.
    fn save_backup(&self, name: &str, file: &[u8]) -> Result<PathBuf> {
        let dir = self.downloads()?;
        disk::wait(|| {
            folders::create(&dir)?;
            let mut taken = std::fs::read_dir(&dir)?.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
            let path = dir.join(jobreq::unique_name(name, &mut taken));
            paths::write_private(&path, file).with_context(|| format!("saving {}", path.display()))?;
            Ok(path)
        })
    }
}

type This = State<Arc<Daemon>>;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;

/// What the page asks for.
pub(super) fn routes(d: Arc<Daemon>) -> Router {
    Router::new()
        .route("/api/backup", post(make))
        .route("/api/backup/open", post(open))
        .route("/api/backup/load", post(load))
        .route("/api/backup/{id}", get(fetch).post(save))
        .route("/api/backup/{id}/unlock", post(unlock))
        .with_state(d)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Make {
    parts: Vec<String>,
    password: String,
}

/// Makes one, and answers with where it's to be had.
async fn make(State(d): This, Input(m): Input<Make>) -> Reply {
    let (file, a) = d.backup_file(&m.parts, &m.password).or_status(BAD_REQUEST)?;
    let (name, size) = (a.name.clone(), file.len());
    let id = d.wait_with(name, file, None);
    Ok(answer(json!({ "id": id, "size": size, "about": a })))
}

async fn fetch(State(d): This, extract::Path(id): extract::Path<String>) -> Reply {
    let found = d.waiting(&id, |w| (!w.name.is_empty()).then(|| (w.name.clone(), w.file.clone())));
    let (name, file) = found.or_status(NOT_FOUND)?;
    let headers = [(header::CONTENT_TYPE, "application/octet-stream"), (header::CACHE_CONTROL, "no-store")];
    let how = [(header::CONTENT_DISPOSITION, fileserver::attachment(&name))];
    Ok((headers, how, file).into_response())
}

async fn save(State(d): This, extract::Path(id): extract::Path<String>) -> Reply {
    let found = d.waiting(&id, |w| (!w.name.is_empty()).then(|| (w.name.clone(), w.file.clone())));
    let (name, file) = found.or_status(NOT_FOUND)?;
    let path = d.save_backup(&name, &file).or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(answer(json!({ "path": paths::to_string(&path) })))
}

/// Has a file sent as it is, and says what's in it, unless it's locked.
async fn open(State(d): This, b: Body) -> Reply {
    let data = body(b, backup::MOST).await.map_err(|_| anyhow!("this file is too large to be a backup of godl")).or_status(BAD_REQUEST)?;
    if backup::is_locked(&data) {
        let about = Answer { locked: true, ..Default::default() };
        return Ok(answer(json!({ "id": d.wait_with(String::new(), data.into(), None), "about": about })));
    }
    let c = disk::wait(|| backup::read(&data, "")).or_status(BAD_REQUEST)?;
    let about = d.look_at_backup(&c);
    Ok(answer(json!({ "id": d.wait_with(String::new(), vec![], Some(c)), "about": about })))
}

#[derive(Deserialize)]
struct Unlock {
    password: String,
}

/// The same for the one that was sent before, now that there's a password.
async fn unlock(State(d): This, extract::Path(id): extract::Path<String>, Input(u): Input<Unlock>) -> Reply {
    let data = d.waiting(&id, |w| Some(w.file.clone())).or_status(NOT_FOUND)?;
    let c = disk::wait(|| backup::read(&data, &u.password)).or_status(BAD_REQUEST)?;
    let about = d.look_at_backup(&c);
    d.waiting(&id, |w| {
        w.contents = Some(c);
        Some(())
    })
    .or_status(NOT_FOUND)?;
    Ok(answer(json!({ "id": id, "about": about })))
}

#[derive(Deserialize)]
struct Load {
    id: String,
    #[serde(flatten)]
    choice: Choice,
}

async fn load(State(d): This, Input(l): Input<Load>) -> Reply {
    if l.choice.parts.is_empty() {
        return Err(anyhow!("choose something to load")).or_status(BAD_REQUEST);
    }
    let c = d.waiting(&l.id, |w| w.contents.take()).or_status(NOT_FOUND)?;
    Ok(answer(d.load_backup(c, l.choice).await.or_status(BAD_REQUEST)?))
}
