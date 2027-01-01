//! The library: what's here to watch and to listen to, with its pictures,
//! what was watched of it, and what a service says of it.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    extract::{Query, State},
    http::{StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use chrono::Local;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Semaphore;

use super::{Daemon, files};
use crate::{
    disk, kinds,
    library::{
        self, File, From, Item,
        names::key,
        online::{BETWEEN, Found, Services, Shown},
        pictures::{Picture, Pictures},
    },
    store::{Job, library::Called},
    webui::{Failure, Input, OrStatus, Reply, json as answer},
};

/// Files may be moved or deleted by hand. That's noticed by then.
const LOOK_AGAIN: Duration = Duration::from_secs(10 * 60);
/// How many pictures are made at once. While something is downloading it's
/// one: they read from the same disk.
const AT_ONCE: u32 = 2;
/// A name that nothing was found for is asked about again after so long.
const ASK_AGAIN: i64 = 30 * 24 * 3600;
/// A service that doesn't answer is left alone for so long.
const REST: Duration = Duration::from_secs(3600);

pub(super) struct Library {
    seen: Mutex<Seen>,
    /// Goes up whenever there's something else to show.
    changes: AtomicU64,
    pictures: Pictures,
    slots: Arc<Semaphore>,
    /// Files that no picture can be made of.
    without: Mutex<HashSet<String>>,
    pub services: Mutex<Services>,
    /// What they said, by kind and name; and since when nobody is asking.
    found: Mutex<Option<Answers>>,
    asking: Mutex<Asking>,
}

type Answers = HashMap<(String, String), (i64, Option<Found>)>;

#[derive(Default)]
struct Asking {
    now: bool,
    not_before: Option<Instant>,
}

#[derive(Default)]
struct Seen {
    at: Option<Instant>,
    jobs: HashMap<String, (Stamp, Arc<Vec<File>>)>,
}

/// What changes when a job has other files than before.
type Stamp = (i64, String, usize, usize);

fn stamp(j: &Job) -> Stamp {
    (j.options.ended, j.output.clone(), j.resolved_paths.len(), j.options.unpacked.len())
}

impl Library {
    pub fn new(data_dir: &std::path::Path) -> Self {
        Self {
            seen: Default::default(),
            changes: Default::default(),
            pictures: Pictures::new(data_dir),
            slots: Arc::new(Semaphore::new(AT_ONCE as usize)),
            without: Default::default(),
            services: Default::default(),
            found: Default::default(),
            asking: Default::default(),
        }
    }

    pub fn changed(&self) {
        self.changes.fetch_add(1, Relaxed);
    }

    pub fn mark(&self) -> u64 {
        self.changes.load(Relaxed)
    }
}

/// A job's files under the names that the player knows them by.
fn files_of(j: &Job) -> Vec<(String, PathBuf, i64)> {
    let mut all = vec![];
    for root in files::roots(j) {
        let mut inside = vec![];
        files::walk(&root, &mut inside);
        all.extend(inside.into_iter().map(|(p, size)| (files::name_in(j, &root, &p), p, size)));
    }
    all
}

/// What's known of them by their names. Of a playlist they're in the order
/// that it has.
fn read(j: &Job) -> Vec<File> {
    let mut all = library::read(files_of(j), &j.id, &j.name());
    if j.options.folder.as_ref().is_some_and(|f| f.digits == 0) {
        all.iter_mut().zip(1..).for_each(|(f, n)| f.turn = n);
    }
    all
}

/// What a service is asked about something by.
fn asked_by(kind: &str, title: &str, year: i64) -> (String, String) {
    (kind.into(), format!("{}/{year}", key(title)))
}

impl Daemon {
    /// Every file that was downloaded and is still where it was saved. The
    /// disk is only looked at for what has changed, and all of it once in a
    /// while.
    pub(super) fn all_files(&self, jobs: &[Job]) -> Vec<Arc<Vec<File>>> {
        disk::wait(|| {
            let mut seen = self.library.seen.lock().unwrap();
            let anew = seen.at.is_none_or(|at| at.elapsed() > LOOK_AGAIN);
            let mut before = std::mem::take(&mut seen.jobs);
            let mut all = vec![];
            for j in jobs.iter().filter(|j| j.status.finished()) {
                let stamp = stamp(j);
                let known = before.remove(&j.id).filter(|(s, _)| !anew && *s == stamp);
                let (_, files) = known.unwrap_or_else(|| (stamp.clone(), Arc::new(read(j))));
                seen.jobs.insert(j.id.clone(), (stamp, files.clone()));
                all.push(files);
            }
            if anew {
                seen.at = Some(Instant::now());
            }
            all
        })
    }

    /// Has the whole disk looked at when it's next asked about.
    pub(super) fn look_at_files(&self) {
        self.library.seen.lock().unwrap().at = None;
        self.library.changed();
    }

    /// What's here, by the names of the files.
    fn sorted(&self) -> Result<Vec<Item>> {
        let jobs = self.store.jobs()?;
        let files: Vec<File> = self.all_files(&jobs).iter().flat_map(|f| f.iter().filter(|f| f.named.is_some()).cloned()).collect();
        let from = |j: Job| {
            let o = j.options;
            let left = o.watched.into_iter().map(|w| (w.file, w.at, w.length)).collect();
            (j.id, From { follow: o.follow, from: o.from, by: String::new(), ended: o.ended, left })
        };
        let from: HashMap<String, From> = jobs.into_iter().map(from).collect();
        Ok(library::sort(&files, &from, &self.store.library()?))
    }

    /// What the library shows.
    pub(super) fn library(&self) -> Result<Vec<Item>> {
        let mut items = self.sorted()?;
        self.with_found(|found| {
            for i in &mut items {
                let by = asked_by(i.kind, &i.title, i.year);
                if let Some((_, Some(f))) = found.get(&by) {
                    let picture = if f.picture.is_empty() { String::new() } else { by.1 };
                    i.found = Some(Shown { title: f.title.clone(), picture, link: f.link.clone() });
                    i.year = if i.year > 0 { i.year } else { f.year };
                    for e in i.entries.iter_mut().filter(|e| e.name.is_empty()) {
                        let its = f.episodes.iter().find(|(s, n, _)| (*s, *n) == (e.season.max(1), e.episode));
                        e.name = its.map(|(_, _, n)| n.clone()).unwrap_or_default();
                    }
                }
            }
        })?;
        Ok(items)
    }

    fn with_found<T>(&self, f: impl FnOnce(&mut Answers) -> T) -> Result<T> {
        let mut found = self.library.found.lock().unwrap();
        if found.is_none() {
            let all = self.store.looked_up()?;
            *found = Some(all.into_iter().map(|(k, n, at, f)| ((k, n), (at, serde_json::from_str(&f).ok()))).collect());
        }
        Ok(f(found.get_or_insert_default()))
    }

    /// Notes how far a film was watched. At its end it counts as watched.
    pub(super) fn left_at(&self, job: &str, file: &str, at: f64, length: f64) {
        // The job may have been removed meanwhile, which is no matter.
        let _ = self.store.modify_job(job, |j| j.options.leave(file, at, length));
        if length > 0.0 && at > length * 0.95 && !kinds::is_sound(file) {
            let _ = self.store.know(job, file, |k| {
                if k.seen == 0 {
                    self.library.changed();
                }
                (k.seen, k.length, k.told) = (Local::now().timestamp(), length, 0);
            });
        }
    }

    /// A job found all of its files here already. Those aren't godl's to
    /// delete by itself.
    pub(super) fn was_there(&self, job: &str) {
        let _ = self.store.know(job, "", |k| k.keep = true);
    }

    fn file(&self, job: &str, name: &str) -> Result<File> {
        let j = self.store.job(job)?;
        let all = self.all_files_of(&j);
        all.iter().find(|f| f.name == name).cloned().context("that file isn’t there any more")
    }

    /// Of one job, without looking at any other.
    pub(super) fn all_files_of(&self, j: &Job) -> Arc<Vec<File>> {
        let known = self.library.seen.lock().unwrap().jobs.get(&j.id).filter(|(s, _)| *s == stamp(j)).map(|(_, f)| f.clone());
        known.unwrap_or_else(|| Arc::new(disk::wait(|| read(j))))
    }

    /// A small picture of a file, made now if there's none.
    async fn picture(&self, job: &str, name: &str) -> Result<Picture> {
        let f = self.file(job, name)?;
        let l = &self.library;
        if let Some(p) = l.pictures.there(&f) {
            return Ok(p);
        }
        let key = Pictures::key(&f);
        let none = || anyhow!("there’s no picture of it");
        if l.without.lock().unwrap().contains(&key) {
            return Err(none());
        }
        let busy = !self.running.lock().unwrap().is_empty();
        let _slot = l.slots.clone().acquire_many_owned(if busy { AT_ONCE } else { 1 }).await?;
        // Somebody else may have waited for the same one.
        if let Some(p) = l.pictures.there(&f) {
            return Ok(p);
        }
        match self.make_picture(&f).await {
            Ok((p, length)) => {
                if length > 0.0 {
                    let _ = self.store.know(job, name, |k| k.length = length);
                }
                Ok(p)
            }
            Err(e) => {
                l.without.lock().unwrap().insert(key);
                Err(e)
            }
        }
    }

    #[cfg(target_os = "android")]
    async fn make_picture(&self, f: &File) -> Result<(Picture, f64)> {
        // The app's own ffmpeg makes no pictures, but Android does.
        crate::phone::frames::make(&f.path, &self.library.pictures.place_of(f)?).await?;
        Ok((self.library.pictures.there(f).context("there’s no picture in it")?, 0.0))
    }

    #[cfg(not(target_os = "android"))]
    async fn make_picture(&self, f: &File) -> Result<(Picture, f64)> {
        crate::process::possible()?;
        // It's not worth downloading ffmpeg for that. Playing something is.
        let exe = crate::ffmpeg::here().context("ffmpeg isn’t here yet")?;
        self.library.pictures.make(f, &exe).await
    }

    /// The one that a service has.
    async fn found_picture(&self, kind: &str, name: &str) -> Result<Picture> {
        let key = format!("{kind}\n{name}");
        let l = &self.library;
        if let Some(p) = disk::wait(|| l.pictures.kept(&key)) {
            return Ok(p);
        }
        let url = self.with_found(|f| f.get(&(kind.into(), name.into())).and_then(|(_, f)| Some(f.as_ref()?.picture.clone())))?;
        let url = url.filter(|u| !u.is_empty() && self.settings().look_up_names).context("there’s no picture of it")?;
        let _slot = l.slots.clone().acquire_owned().await?;
        let services = l.services.lock().unwrap().clone();
        let data = services.picture(&url).await?;
        disk::wait(|| l.pictures.keep(&key, &data))?;
        disk::wait(|| l.pictures.kept(&key)).context("there’s no picture of it")
    }

    /// Asks about all that's here and nobody has asked about yet, in its own
    /// time.
    pub(super) fn look_up(self: &Arc<Self>) {
        {
            let mut a = self.library.asking.lock().unwrap();
            if !self.settings().look_up_names || a.now || a.not_before.is_some_and(|t| Instant::now() < t) {
                return;
            }
            a.now = true;
        }
        let d = self.clone();
        tokio::spawn(async move {
            let rest = d.look_up_all().await.is_err().then(|| Instant::now() + REST);
            *d.library.asking.lock().unwrap() = Asking { now: false, not_before: rest };
        });
    }

    async fn look_up_all(&self) -> Result<()> {
        let now = Local::now().timestamp();
        for i in self.sorted()? {
            let s = self.settings();
            if !s.look_up_names || self.stop.is_cancelled() {
                return Ok(());
            }
            let by = asked_by(i.kind, &i.title, i.year);
            let film = i.kind == "film";
            if !(i.kind == "series" || (film && !s.film_key.is_empty())) || key(&i.title).is_empty() {
                continue;
            }
            let known = self.with_found(|f| f.get(&by).is_some_and(|(at, f)| f.is_some() || now - at < ASK_AGAIN))?;
            if known {
                continue;
            }
            let services = self.library.services.lock().unwrap().clone();
            let found =
                if film { services.film(&i.title, i.year, s.film_key.trim()).await } else { services.series(&i.title, i.year).await };
            let found = found.inspect_err(|e| crate::log!("looking up names: {e:#}"))?;
            let kept = found.as_ref().map(serde_json::to_string).transpose()?.unwrap_or_default();
            self.store.save_lookup(&by.0, &by.1, &kept)?;
            if found.is_some() {
                self.library.changed();
            }
            self.with_found(|f| f.insert(by, (now, found)))?;
            tokio::time::sleep(if cfg!(test) { Duration::ZERO } else { BETWEEN }).await;
        }
        Ok(())
    }

    fn change_library(&self, ask: Ask) -> Result<()> {
        let files = match &ask {
            Ask::Name { files, .. } | Ask::Seen { files, .. } | Ask::Keep { files, .. } => files,
        };
        for (job, file) in files {
            self.job(job)?;
            if !file.is_empty() {
                self.file(job, file)?;
            }
        }
        for (job, file) in files {
            match &ask {
                Ask::Name { called, .. } => {
                    if !matches!(&called.kind[..], "" | "film" | "series") || called.title.chars().count() > 200 {
                        bail!("that isn’t something it can be called");
                    }
                    let called = Called { title: called.title.trim().into(), ..called.clone() };
                    self.store.know(job, file, |k| {
                        // Of several at once, each stays the episode it is.
                        let (season, episode) = (k.called.season, k.called.episode);
                        k.called = called;
                        if files.len() > 1 {
                            (k.called.season, k.called.episode) = (season, episode);
                        }
                    })?;
                }
                Ask::Seen { on, .. } => {
                    self.store.know(job, file, |k| (k.seen, k.told) = (if *on { Local::now().timestamp() } else { 0 }, 0))?;
                    self.store.modify_job(job, |j| j.options.watched.retain(|w| w.file != *file))?;
                }
                Ask::Keep { on, .. } => drop(self.store.know(job, file, |k| (k.keep, k.told) = (*on, 0))?),
            }
        }
        self.library.changed();
        Ok(())
    }
}

/// What the page changes. Files are named by their job and their name in it.
#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
enum Ask {
    /// They are called something else than their names say. With nothing in
    /// it, they're what their names say again.
    Name {
        files: Vec<(String, String)>,
        #[serde(flatten)]
        called: Called,
    },
    /// They were watched, or weren't.
    Seen { files: Vec<(String, String)>, on: bool },
    /// They are never deleted by themselves, or may be again.
    Keep { files: Vec<(String, String)>, on: bool },
}

type This = State<Arc<Daemon>>;

pub(super) fn routes<S>(d: Arc<Daemon>) -> Router<S> {
    Router::new()
        .route("/api/library", get(show))
        .route("/api/library/do", post(change))
        .route("/api/library/picture", get(picture))
        .with_state(d)
}

async fn show(State(d): This) -> Reply {
    let mark = d.library.mark();
    let items = d.library().or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    d.look_up();
    Ok(answer(json!({ "mark": mark, "items": items })))
}

async fn change(State(d): This, Input(ask): Input<Ask>) -> Reply {
    d.change_library(ask).or_status(StatusCode::BAD_REQUEST)?;
    Ok(answer(json!({ "ok": true })))
}

/// Of a file, or the one a service has of what's called that.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Which {
    job: String,
    file: String,
    kind: String,
    name: String,
}

async fn picture(State(d): This, Query(w): Query<Which>) -> Reply {
    let found = if w.kind.is_empty() { d.picture(&w.job, &w.file).await } else { d.found_picture(&w.kind, &w.name).await };
    let (data, kind) = found.map_err(|e| Failure(StatusCode::NOT_FOUND, e))?;
    Ok(([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "private, max-age=86400")], data).into_response())
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            protocol::Cmd,
            tests::{Rig, body, file_server, rig},
        },
        *,
    };
    use crate::{
        paths,
        store::{JobStatus, JobType},
        testutil::{Reply, serve},
    };

    async fn get(rig: &Rig, name: &str) -> String {
        let srv = file_server(body(100)).await;
        let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out(name), |_| {}).await;
        rig.completed(&id).await;
        id
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn shows_what_is_here_and_what_was_watched() {
        let rig = rig().await;
        let one = get(&rig, "Harbour.Lights.S01E01.1080p.WEB-DL.mkv").await;
        get(&rig, "Harbour Lights 1x02.mkv").await;
        let film = get(&rig, "The.Long.Way.2019.mkv").await;
        get(&rig, "readme.pdf").await;
        let of = |title: &str| {
            rig.library().unwrap().into_iter().find(|i| i.title == title).unwrap_or_else(|| panic!("{title}: {:?}", rig.library()))
        };
        assert_eq!(rig.library().unwrap().len(), 2);
        let s = of("Harbour Lights");
        assert_eq!((s.kind, s.entries.iter().map(|e| (e.season, e.episode)).collect::<Vec<_>>()), ("series", vec![(1, 1), (1, 2)]));

        let file = &s.entries[0].file;
        let mark = rig.library.mark();
        rig.left_at(&one, file, 500.0, 1000.0);
        let e = &of("Harbour Lights").entries[0];
        assert_eq!((e.at, e.length, e.seen), (500.0, 1000.0, false));
        rig.left_at(&one, file, 960.0, 1000.0);
        let e = &of("Harbour Lights").entries[0];
        assert!(e.at == 0.0 && e.seen && rig.library.mark() > mark, "{e:?}");

        // It's a series after all, and that's kept.
        let its = || vec![(film.clone(), "The.Long.Way.2019.mkv".to_string())];
        let called = Called { kind: "series".into(), title: "Harbour Lights".into(), season: 2, episode: 1, ..Default::default() };
        rig.change_library(Ask::Name { files: its(), called }).unwrap();
        assert_eq!((of("Harbour Lights").entries.len(), rig.library().unwrap().len()), (3, 1));
        rig.change_library(Ask::Name { files: its(), called: Called::default() }).unwrap();
        assert_eq!(of("The Long Way").year, 2019);
        rig.change_library(Ask::Seen { files: its(), on: true }).unwrap();
        rig.change_library(Ask::Keep { files: its(), on: true }).unwrap();
        assert!(of("The Long Way").entries[0].seen && of("The Long Way").entries[0].keep);
        assert!(rig.change_library(Ask::Seen { files: vec![(film.clone(), "../x".into())], on: true }).is_err());

        std::fs::remove_file(rig.out("The.Long.Way.2019.mkv")).unwrap();
        rig.look_at_files();
        assert_eq!(rig.library().unwrap().len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thousands_are_no_matter() {
        let rig = rig().await;
        let dir = rig.out("many");
        std::fs::create_dir(&dir).unwrap();
        for i in 0..5000 {
            std::fs::write(dir.join(format!("Show {}.S01E{:02}.mkv", i / 20, i % 20 + 1)), b"x").unwrap();
        }
        let mut j = Job::new("t".into(), JobType::Torrent, "s".into(), paths::to_string(&rig.out("")));
        (j.status, j.resolved_paths) = (JobStatus::Completed, vec!["many".into()]);
        rig.store.create_job(&mut j).unwrap();
        assert_eq!(rig.library().unwrap().len(), 250);
        // The disk isn't looked at again: what's gone since still shows.
        std::fs::remove_dir_all(&dir).unwrap();
        let start = Instant::now();
        assert_eq!(rig.library().unwrap().iter().map(|i| i.entries.len()).sum::<usize>(), 5000);
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        assert_eq!(rig.find("show 1").unwrap()[0].kind, "series");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_service_is_asked_once_and_only_if_it_may_be() {
        let rig = rig().await;
        get(&rig, "Harbour.Lights.S01E02.mkv").await;
        get(&rig, "Nobody Knows S01E01.mkv").await;
        get(&rig, "The.Long.Way.2019.mkv").await;
        let asked = Arc::new(Mutex::new(vec![]));
        let seen = asked.clone();
        let srv = serve(move |r| {
            seen.lock().unwrap().push(format!("{}?{}", r.path, r.query));
            match r.path.as_str() {
                "/search/shows" if r.query.to_lowercase().contains("harbour") => {
                    let picture = format!("http://{}/p.png", r.header("host"));
                    Reply::ok(format!(r#"[{{"show":{{"id":7,"name":"Harbour Lights","premiered":"2019-02-03","url":"https://x/7","image":{{"medium":"{picture}"}}}}}}]"#))
                }
                "/search/shows" => Reply::ok("[]"),
                "/shows/7/episodes" => Reply::ok(r#"[{"season":1,"number":2,"name":"The storm"}]"#),
                "/p.png" => Reply::ok(&b"\x89PNG\r\n\x1a\n0000"[..]),
                _ => Reply::status(500),
            }
        })
        .await;
        *rig.library.services.lock().unwrap() = Services { series: srv.url(""), films: srv.url(""), posters: srv.url("") };
        rig.look_up();
        rig.look_up_all().await.unwrap();
        assert!(asked.lock().unwrap().is_empty(), "nobody agreed to it");
        rig.set(|s| s.look_up_names = true);
        rig.look_up_all().await.unwrap();
        let all = rig.library().unwrap();
        let s = all.iter().find(|i| i.title == "Harbour Lights").unwrap();
        let f = s.found.as_ref().unwrap();
        assert_eq!((s.year, s.entries[0].name.as_str(), f.link.as_str()), (2019, "The storm", "https://x/7"));
        assert_eq!(rig.found_picture("series", &f.picture).await.unwrap().1, "image/png");
        // Films only with a key, and what's unknown isn't asked about daily.
        let n = asked.lock().unwrap().len();
        rig.look_up_all().await.unwrap();
        assert_eq!((asked.lock().unwrap().len(), n), (4, 4), "{asked:?}");
        rig.found_picture("series", &f.picture).await.unwrap();
        assert_eq!(asked.lock().unwrap().len(), 4, "the picture is kept");
        rig.set(|s| s.film_key = "k".into());
        assert!(rig.look_up_all().await.is_err());
        // Then nobody is asked for a while.
        *rig.library.asking.lock().unwrap() = Asking { now: false, not_before: Some(Instant::now() + REST) };
        let n = asked.lock().unwrap().len();
        rig.look_up();
        assert!(!rig.library.asking.lock().unwrap().now && asked.lock().unwrap().len() == n);
    }
}
