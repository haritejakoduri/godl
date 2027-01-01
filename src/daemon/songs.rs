//! Albums and playlists as songs: which folder they go in, their playlist
//! file, their lyrics, and what couldn't be had of a list.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    extract::{self, Query, State},
    http::StatusCode,
    routing::get,
};
use serde_json::json;
use tokio::sync::mpsc::UnboundedReceiver;

use super::{Daemon, files, queue::Runtime, run::ytdlp_error};
use crate::{
    disk, ffmpeg, format, jsruntime,
    lyrics::{self, Of},
    paths, social,
    songs::{self, Entry, Known, Line, Page},
    store::{Job, JobStatus, Missing, SongFolder},
    webui::{OrStatus, Reply, json as answer, run_tool},
};

/// A playlist of thousands takes a while on a phone.
const LIST_TIMEOUT: Duration = Duration::from_secs(300);
/// So many that couldn't be had are kept.
const MOST_MISSING: usize = 1000;

/// Two lists of one name mustn't get the same folder at once.
static DECIDING: Mutex<()> = Mutex::new(());

pub(super) fn is_song(j: &Job) -> bool {
    j.format == social::AUDIO && !j.options.pictures
}

/// Which of a list yt-dlp is to fetch.
pub(super) enum Wanted {
    All,
    /// Those whose links are in this file.
    Links(PathBuf),
    /// Those at these places of it, which an album's are numbered by.
    Places(Vec<i64>),
}

impl Wanted {
    /// The place in the list of the one that's fetched `n`th.
    pub fn place(&self, n: i64) -> i64 {
        match self {
            Self::All => n,
            Self::Links(_) => 0,
            Self::Places(all) => usize::try_from(n - 1).ok().and_then(|n| all.get(n)).copied().unwrap_or(0),
        }
    }
}

/// The ID and what's wrong of "[youtube] ID: Private video".
fn told(error: &str) -> (&str, &str) {
    let own = error.strip_prefix('[').and_then(|e| e.split_once("] ")).and_then(|(_, e)| e.split_once(": "));
    own.filter(|(id, _)| !id.contains(' ')).unwrap_or(("", error))
}

/// Whether a link names this ID.
fn is_to(link: &str, id: &str) -> bool {
    !id.is_empty() && link.split(['/', '=', '&', '?', '#']).any(|p| p == id)
}

/// The ID that's in a link, if it's one of YouTube's.
fn id_in(link: &str) -> String {
    crate::store::had::key(link).strip_prefix("youtube ").unwrap_or_default().into()
}

/// What couldn't be had, of the errors and how many of the list yt-dlp had
/// begun by then. `begun` has each one's place and link: errors come another
/// way than those, and may be a little early or late, but name what they're
/// of.
pub(super) fn missing(errors: &[(String, usize)], begun: &[(i64, String)]) -> Vec<Missing> {
    let mut all = Vec::<Missing>::new();
    for (e, n) in errors {
        let (id, why) = told(e);
        let named = begun.iter().rfind(|(_, link)| is_to(link, id));
        let Some((at, link)) = named.or_else(|| begun.get(n.checked_sub(1)?)) else { continue };
        // That's the list itself.
        if *at < 0 || all.iter().any(|m| m.at == *at && (*at > 0 || m.link == *link)) {
            continue;
        }
        let id = if id.is_empty() { id_in(link) } else { id.into() };
        all.push(Missing { id, title: String::new(), why: format::truncate(why, 200), at: *at, link: link.clone() });
    }
    all
}

/// What to do with the songs of a job whose files were just deleted.
pub(super) fn deleted(j: &Job) {
    if !is_song(j) {
        return;
    }
    for p in j.resolved_paths.iter().map(Path::new).filter(|p| !p.exists()) {
        let _ = fs::remove_file(songs::lyrics_of(p));
    }
    if let Some(f) = &j.options.folder {
        songs::tidy(&j.folder(), &f.file, !f.name.is_empty());
    }
}

impl Daemon {
    /// The songs of a list as its site had them, kept beside its archive.
    fn songs_of(&self, j: &Job) -> Vec<Entry> {
        fs::read(self.kept_songs(&j.id)).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
    }

    fn keep_songs(&self, j: &Job, all: &[Entry]) -> Result<()> {
        let path = self.kept_songs(&j.id);
        paths::create_private_dir(path.parent().unwrap())?;
        Ok(paths::write_private(&path, &serde_json::to_vec(all)?)?)
    }

    /// Before a job runs: finds out what a list is called and what's in it,
    /// and has its songs go in a folder. Answers with the job as it is then.
    pub(super) async fn in_its_folder(&self, j: &Job, rt: &Runtime) -> Result<Job> {
        let begun = !j.resolved_paths.is_empty() || !j.options.begun.is_empty();
        // What an older godl began goes on where it was.
        if !is_song(j) || j.options.part.is_some() || (begun && j.options.folder.is_none()) {
            return Ok(j.clone());
        }
        if !j.is_list() {
            let Ok(f) = self.store.follow(&j.options.follow) else { return Ok(j.clone()) };
            if j.options.folder.is_some() || !f.playlist || f.feed.rss {
                return Ok(j.clone());
            }
            return self.give_folder(j, &f.name, &songs::key(&f.link), 0);
        }
        if j.options.only_missing {
            return Ok(j.clone());
        }
        let (name, digits, all) = if j.options.listed > 0 {
            let links = fs::read_to_string(self.listed(&j.id)).unwrap_or_default();
            let entry = |l: &str| Entry::of(l, id_in(l));
            (j.options.title.clone(), 0, links.lines().map(entry).collect())
        } else {
            rt.set_phase("looking at what’s in it");
            let page = self.list_of(j).await;
            rt.set_phase("");
            let page = match page {
                // It's known already, as far as it's needed.
                Err(_) if j.options.folder.is_some() => return Ok(j.clone()),
                page => page?,
            };
            // Some links look like a list's and aren't.
            let Some(called) = page.called(&j.source, &j.options.title) else { return Ok(j.clone()) };
            let all = page.songs();
            (called.name, if called.album { all.len().to_string().len().max(2) as i64 } else { 0 }, all)
        };
        self.keep_songs(j, &all)?;
        if j.options.folder.is_some() {
            return Ok(j.clone());
        }
        let of = if j.options.listed > 0 { format!("{} {name}", songs::key(&j.source)) } else { songs::key(&j.source) };
        self.give_folder(j, &name, &of, digits)
    }

    async fn list_of(&self, j: &Job) -> Result<Page> {
        let emit = |line: &str| self.log(&j.id, line);
        let exe = self.ytdlp(&emit).await?;
        let mut args: Vec<String> = ["-J", "--flat-playlist", "--no-warnings"].map(String::from).into();
        args.extend(self.auth_args(&j.options));
        if !cfg!(test) {
            args.extend(jsruntime::args(&emit).await);
        }
        args.extend(["--".into(), j.source.clone()]);
        let found = tokio::time::timeout(LIST_TIMEOUT, run_tool(&exe, args)).await.context("the site didn't answer")?;
        let found = found.map_err(|e| {
            let e = e.to_string();
            anyhow!("yt-dlp: {}", ytdlp_error(&e).unwrap_or(&e))
        })?;
        serde_json::from_slice(&found).context("reading yt-dlp's answer")
    }

    /// The folder for a list, which every job of the same list shares. Another
    /// list of that name gets one of its own.
    fn give_folder(&self, j: &Job, name: &str, of: &str, digits: i64) -> Result<Job> {
        let _one = DECIDING.lock().unwrap_or_else(|e| e.into_inner());
        let jobs = self.store.jobs()?;
        let there: Vec<&SongFolder> = jobs
            .iter()
            .filter(|o| o.id != j.id && Path::new(&o.output) == Path::new(&j.output))
            .filter_map(|o| o.options.folder.as_ref())
            .collect();
        let folder = match there.iter().find(|f| f.of == of) {
            Some(f) => SongFolder { digits, ..(*f).clone() },
            None => {
                let safe = songs::safe(name);
                let taken = |n: &str| there.iter().any(|f| f.name.to_lowercase() == n.to_lowercase());
                // The user may have made one for it already.
                let own = paths::base_name(&j.output) == safe && !taken("");
                let numbered = (1..).map(|n| if n == 1 { safe.clone() } else { format!("{safe} ({n})") });
                let name = if own { String::new() } else { numbered.into_iter().find(|n| !taken(n)).unwrap_or_default() };
                let file = format!("{}.m3u8", if own { &safe } else { &name });
                SongFolder { name, file, digits, of: of.into() }
            }
        };
        let title = format::truncate(name.trim(), 200);
        self.store.modify_job(&j.id, |j| {
            if j.is_list() && !title.is_empty() {
                j.options.title = title;
            }
            j.options.folder = Some(folder);
        })
    }

    /// Which of its list a job is to fetch now.
    pub(super) fn wanted(&self, j: &Job) -> Result<Wanted> {
        let missing = &j.options.missing;
        if j.options.only_missing && !missing.is_empty() {
            if j.options.folder.as_ref().is_some_and(|f| f.digits > 0) {
                if missing.iter().all(|m| m.at > 0) {
                    return Ok(Wanted::Places(missing.iter().map(|m| m.at).collect()));
                }
            } else if missing.iter().all(|m| !m.link.is_empty()) {
                let path = self.listed(&format!("{}.missing", j.id));
                paths::create_private_dir(path.parent().unwrap())?;
                paths::write_private(&path, missing.iter().map(|m| &m.link[..]).collect::<Vec<_>>().join("\n").as_bytes())?;
                return Ok(Wanted::Links(path));
            }
        }
        // Of these, yt-dlp passes over what's here.
        Ok(if j.options.listed > 0 { Wanted::Links(self.listed(&j.id)) } else { Wanted::All })
    }

    /// Has a list that's here try once more to get those that it couldn't.
    pub(super) fn retry_missing(self: &Arc<Self>, id: &str) -> Result<Job> {
        {
            let _none_starts = self.starting.lock().unwrap();
            let job = self.job(id)?;
            if job.status != JobStatus::Completed || job.options.missing.is_empty() {
                bail!("nothing is missing from that");
            }
            self.store.modify_job(id, |j| {
                j.status = JobStatus::Queued;
                j.options.only_missing = true;
                j.options.note.clear();
                j.options.now = false;
                j.retry_count = 0;
            })?;
            self.ask_at_once(&job);
        }
        self.start_queued();
        self.job(id)
    }

    /// Once yt-dlp is done with a job, notes what's missing, and writes the
    /// playlist file. `here` is what it said of the songs that it saved.
    pub(super) fn after_list(&self, j: &Job, here: &[(String, Known)], mut missing: Vec<Missing>, cut_short: bool) -> Result<()> {
        let mut all = if is_song(j) { self.songs_of(j) } else { vec![] };
        for (_, k) in here.iter().filter(|(_, k)| !k.title().is_empty()) {
            if let Some(e) = all.iter_mut().find(|e| e.id == k.id || e.id.is_empty() && is_to(&e.url, &k.id)) {
                e.id = k.id.clone();
                (e.title, e.artist) = (k.title().into(), k.artist().into());
                e.duration = if k.duration > 0.0 { k.duration } else { e.duration };
            }
        }
        if j.is_list() {
            for m in &mut missing {
                // Of those tried once more, their places are known from before.
                let was = j.options.missing.iter().find(|o| m.at == 0 && (o.link == m.link || !m.id.is_empty() && o.id == m.id));
                m.at = was.map_or(m.at, |o| o.at);
                let same = |e: &&Entry| !m.id.is_empty() && e.id == m.id || !m.link.is_empty() && e.url == m.link;
                let e = all.iter().find(same).or_else(|| all.get(usize::try_from(m.at - 1).ok()?));
                if let Some(e) = e {
                    (m.id, m.title) = (e.id.clone(), e.called().into());
                }
            }
            missing.truncate(MOST_MISSING);
            let places: HashMap<&str, usize> = all.iter().enumerate().map(|(n, e)| (&e.id[..], n)).collect();
            let place = |p: &String| songs::id_of(p).and_then(|id| places.get(id).copied()).unwrap_or(usize::MAX);
            self.store.modify_job(&j.id, |j| {
                if j.options.only_missing && cut_short {
                    // It may not have got to all of them.
                    let here = &j.resolved_paths;
                    j.options.missing.retain(|m| m.id.is_empty() || !here.iter().any(|p| songs::id_of(p) == Some(&m.id)));
                    for m in &mut j.options.missing {
                        let now = missing.iter_mut().find(|n| n.id == m.id && n.at == m.at);
                        m.why = now.map_or(m.why.clone(), |n| std::mem::take(&mut n.why));
                    }
                } else {
                    j.options.missing = missing;
                }
                // One that came later isn't last for that.
                if !places.is_empty() {
                    j.resolved_paths.sort_by_cached_key(place);
                }
            })?;
        }
        let j = self.store.job(&j.id)?;
        let Some(f) = j.options.folder.as_ref().filter(|_| is_song(&j)) else { return Ok(()) };
        let name = if f.name.is_empty() { f.file.trim_end_matches(".m3u8") } else { &f.name };
        let songs = if j.is_list() {
            self.keep_songs(&j, &all)?;
            disk::wait(|| self.lines(&j, &all))?
        } else {
            let line = |(path, k): &(String, Known)| line(paths::base_name(path), k.title(), k.artist(), k.duration);
            here.iter().map(line).collect()
        };
        disk::wait(|| songs::list(&j.folder(), &f.file, name, songs, j.is_list()))
    }

    /// Those songs of a list that are here, in its order: also one that came
    /// by another download, as long as that went somewhere below the same
    /// folder.
    fn lines(&self, j: &Job, all: &[Entry]) -> Result<Vec<Line>> {
        let (dir, top) = (j.folder(), Path::new(&j.output));
        let here = songs::names_in(&dir);
        let mut others: HashMap<String, PathBuf> = HashMap::new();
        if all.iter().any(|e| songs::with_id(&here, &e.id).is_none()) {
            for p in self.store.jobs()?.iter().filter(|o| is_song(o) && o.id != j.id).flat_map(|o| &o.resolved_paths) {
                if let Some(id) = songs::id_of(p).filter(|_| Path::new(p).starts_with(top)) {
                    others.insert(id.into(), p.into());
                }
            }
        }
        let mut lines = vec![];
        for e in all {
            let path = songs::with_id(&here, &e.id).cloned();
            let path = path.or_else(|| others.get(&e.id).and_then(|p| songs::from_here(&dir, p, top)));
            let Some(path) = path else { continue };
            let title = if e.title.is_empty() { songs::plain_title(&paths::base_name(&path)) } else { e.title.clone() };
            lines.push(line(path, &title, &e.artist, e.duration));
        }
        // Of a list within a list, the songs aren't known.
        for p in j.resolved_paths.iter().filter_map(|p| songs::from_here(&dir, Path::new(p), &dir)) {
            if !lines.iter().any(|l| l.path == p) {
                let title = songs::plain_title(&p);
                lines.push(line(p, &title, "", 0.0));
            }
        }
        Ok(lines)
    }

    /// Looks up the lyrics of songs as they come, until there are no more of
    /// them.
    pub(super) async fn save_lyrics(&self, mut come: UnboundedReceiver<(String, Known)>) {
        while let Some((path, k)) = come.recv().await {
            if !self.settings().save_lyrics {
                continue;
            }
            let of = Of { title: k.title(), artist: k.artist(), album: &k.album, length: k.duration };
            let Some(found) = self.lyrics.find(of).await else { continue };
            let exe = ffmpeg::exe(&|_| {}).await.ok();
            // The song is as good as it was.
            if let Err(e) = lyrics::save(exe.as_deref(), Path::new(&path), &found).await {
                crate::log!("{}: saving its lyrics: {e:#}", paths::base_name(&path));
            }
        }
    }
}

fn line(path: String, title: &str, artist: &str, length: f64) -> Line {
    let title = if artist.is_empty() { title.into() } else { format!("{artist} - {title}") };
    Line { path, length: length.round() as i64, title }
}

type This = State<Arc<Daemon>>;

pub(super) fn routes<S>(d: Arc<Daemon>) -> Router<S> {
    Router::new().route("/api/jobs/{id}/missing", get(show_missing)).route("/api/jobs/{id}/lyrics", get(show_lyrics)).with_state(d)
}

async fn show_missing(State(d): This, extract::Path(id): extract::Path<String>) -> Reply {
    let job = d.job(&id).or_status(StatusCode::NOT_FOUND)?;
    Ok(answer(json!(job.options.missing)))
}

/// The lyrics of a song that's here, with times if there are any.
async fn show_lyrics(State(d): This, extract::Path(id): extract::Path<String>, Query(q): Query<HashMap<String, String>>) -> Reply {
    let job = d.job(&id).or_status(StatusCode::NOT_FOUND)?;
    let name = q.get("file").map_or("", |f| f);
    let text = disk::wait(|| {
        let path = files::named(&job, name)?;
        lyrics::beside(&path).or_else(|| lyrics::inside(&path))
    });
    Ok(answer(json!({ "text": text.unwrap_or_default() })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_couldnt_be_had_goes_by_what_the_error_names() {
        let link = |id: &str| format!("https://www.youtube.com/watch?v={id}");
        let begun = [(-1, "https://x/playlist?list=PL".into()), (1, link("aaaaaaaaaaa")), (2, link("bbbbbbbbbbb")), (3, String::new())];
        let of = |e: &str, n| missing(&[(e.into(), n)], &begun).pop().map(|m| (m.at, m.id, m.why));
        // Read late, and early.
        assert_eq!(
            of("[youtube] aaaaaaaaaaa: Private video: sign in", 4),
            Some((1, "aaaaaaaaaaa".into(), "Private video: sign in".into()))
        );
        assert_eq!(of("[youtube] bbbbbbbbbbb: Gone", 2).unwrap().0, 2);
        assert_eq!(of("unable to write: No space", 3), Some((2, "bbbbbbbbbbb".into(), "unable to write: No space".into())));
        assert_eq!(of("[youtube:tab] PL: No such list", 1), None);
        assert_eq!(of("something", 0), None);
        let twice = [("[youtube] aaaaaaaaaaa: One".into(), 2), ("[youtube] aaaaaaaaaaa: Two".into(), 2)];
        assert_eq!(missing(&twice, &begun).len(), 1);
    }
}
