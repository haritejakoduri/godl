//! Where downloads come from other than one link at a time: feeds, an
//! export of what's followed at YouTube, and what was had before.

use std::{
    collections::{HashSet, VecDeque},
    fs,
    path::{Path, PathBuf},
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
use serde::Deserialize;

use super::{
    Cmd, Daemon, Request,
    follow::{check, now, room_for},
    webapi::AddForm,
};
use crate::{
    downloader, feed,
    follow::{Add, Ask, Import, Playlist, View, youtube_page},
    gallerydl, httpx, kinds, paths, refusal, social,
    store::{
        Job, JobOptions, JobStatus, JobType,
        follow::{Feed, Follow, Video},
        had::{self, Kind},
    },
    takeout,
    webui::{self, Input, OrStatus, Reply, body, json},
};

const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;

/// Of a channel that posts a lot.
const FEW: i64 = 10;

impl Daemon {
    /// Follows a feed, whose contents were just read.
    pub(super) async fn follow_feed(self: &Arc<Self>, a: &Add, output: String, link: String, c: feed::Contents) -> Result<String> {
        let all = self.store.follows()?;
        if let Some(f) = all.iter().find(|f| f.link == link) {
            bail!("you follow {} already", f.name);
        }
        room_for(1, all.len())?;
        let videos = c.videos();
        if videos.is_empty() && !c.items.is_empty() {
            bail!("that feed has nothing to download, only pages to read");
        }
        let near = url::Url::parse(&link)?;
        let picture = if c.picture.is_empty() { None } else { webui::fetch_picture(&c.picture, &near).await };
        let f = Follow {
            id: self.store.new_id()?,
            name: if c.title.is_empty() { near.host_str().unwrap_or_default().into() } else { c.title },
            picture: picture.unwrap_or_default(),
            auto: a.auto.unwrap_or(true),
            format: a.format.clone(),
            keep: a.keep,
            tell: a.tell,
            telegram: true,
            output,
            created: now(),
            checked: now(),
            due: self.look_after(now(), 0, ""),
            feed: Feed {
                link: link.clone(),
                rss: true,
                full: now(),
                with: a.with.clone(),
                without: a.without.clone(),
                ..Default::default()
            },
            link,
            ..Default::default()
        };
        // Those there already are left alone.
        self.store.add_videos(&f.id, &videos.into_iter().rev().collect::<Vec<_>>())?;
        self.store.save_follow(&f)?;
        self.follower.replanned();
        Ok(f.id)
    }

    /// Follows all of these without asking about any: they're looked at one
    /// by one, spread over the first round.
    pub(super) async fn follow_import(self: &Arc<Self>, i: Import) -> Result<Vec<View>> {
        crate::process::possible()?;
        check(&i.format, i.keep)?;
        let output = if i.output.is_empty() { i.output } else { self.usable_folder(&i.output)? };
        let base = if output.is_empty() { self.downloads()? } else { PathBuf::from(&output) };
        let have = self.store.follows()?;
        let feeds: std::collections::HashSet<_> = have.iter().map(|f| f.feed.link.clone()).collect();
        let mut new: Vec<Follow> = vec![];
        for one in &i.all {
            let Some((link, feed)) = youtube_page(&one.id).zip(feed::of_youtube(&one.id)) else {
                bail!("{:?} isn't the ID of a channel or playlist at YouTube", one.id);
            };
            if feeds.contains(&feed) || have.iter().chain(&new).any(|f| f.link == link) {
                continue;
            }
            let name = one.name.trim();
            let name = if name.is_empty() { one.id.clone() } else { crate::format::truncate(name, 200) };
            new.push(Follow {
                id: self.store.new_id()?,
                output: if i.folders { paths::to_string(&base.join(file_name(&name))) } else { output.clone() },
                name,
                playlist: !feed::is_channel_id(&one.id),
                link,
                auto: self.settings().follow_auto,
                format: i.format.clone(),
                keep: if i.few.contains(&one.id) { FEW } else { i.keep },
                tell: true,
                telegram: true,
                created: now(),
                feed: Feed { link: feed, full: now(), ..Default::default() },
                ..Default::default()
            });
        }
        room_for(new.len(), have.len())?;
        let (every, all) = (self.follow_every(), new.len() as i64);
        for (n, f) in new.iter_mut().enumerate() {
            f.due = now() + every * (n as i64 + 1) / (all + 1);
            self.store.save_follow(f)?;
        }
        for p in &i.playlists {
            let own = if i.folders { base.join(file_name(&p.name)) } else { base.clone() };
            self.download_playlist(p, &i.format, paths::to_string(&own))?;
        }
        self.start_queued();
        self.follower.replanned();
        self.follower.changed();
        new.into_iter().map(|f| self.follow_view(f)).collect()
    }

    /// Downloads all videos of a playlist as one job, going by their IDs: most
    /// playlists are private, so YouTube wouldn't say what's in them.
    fn download_playlist(&self, p: &Playlist, format: &str, output: String) -> Result<()> {
        if p.videos.is_empty() || p.videos.len() > takeout::MOST_VIDEOS || !p.videos.iter().all(|v| takeout::is_video_id(v)) {
            bail!("{:?} isn't a list of videos at YouTube", p.name);
        }
        let link = |id: &String| format!("https://www.youtube.com/watch?v={id}");
        let source = youtube_page(&p.id).unwrap_or_else(|| link(&p.videos[0]));
        let title = crate::format::truncate(p.name.trim(), 200);
        let options = JobOptions { title, listed: p.videos.len() as i64, only_new: true, ..Default::default() };
        let req = Request { source, output, format: format.into(), options, ..Request::new(Cmd::AddSocial) };
        // It mustn't start before it's written down which videos those are.
        let _none_starts = self.starting.lock().unwrap();
        let job = self.create_job(JobType::Social, req)?;
        let path = self.listed(&job.id);
        paths::create_private_dir(path.parent().unwrap())?;
        paths::write_private(&path, p.videos.iter().map(link).collect::<Vec<_>>().join("\n").as_bytes())
            .context("noting which videos are in it")
    }

    /// Downloads what a feed leads to: a torrent, or a file of a podcast.
    pub(super) async fn download_item(self: &Arc<Self>, f: &Follow, v: &Video, output: String) -> Result<()> {
        let known = JobOptions { title: v.title.clone(), follow: f.id.clone(), from: f.name.clone(), ..Default::default() };
        let job = if v.about.torrent {
            let mut options = known;
            self.resolve_via(&mut options)?;
            let source = if v.link.starts_with("magnet:") { v.link.clone() } else { self.fed_torrent(&v.link, &f.link).await? };
            let req = Request { source, output, options, ..Request::new(Cmd::AddTorrent) };
            self.create_job(JobType::Torrent, req)?
        } else {
            // Someone else's feed mustn't have godl ask what's at home.
            if !httpx::may_lead(&f.link, &v.link) {
                bail!("{} leads to an address in the home network", v.title);
            }
            let ext = extension(&v.link, &v.about.file);
            let day = v.about.published > 0;
            let day = day.then(|| chrono::DateTime::from_timestamp(v.about.published, 0)).flatten();
            let day = day.map(|d| d.format("%Y-%m-%d ").to_string()).unwrap_or_default();
            let file = Path::new(&output).join(format!("{day}{}{ext}", file_name(&v.title)));
            let options = JobOptions { song: feed::song(&f.name, v, "").song, ..known };
            let req = Request {
                source: v.link.clone(),
                output: paths::to_string(&unused(file)),
                concurrency: 4,
                options,
                ..Request::new(Cmd::AddUrl)
            };
            self.create_job(JobType::Url, req)?
        };
        // Before it can come to an end.
        self.store.set_video_job(&f.id, &v.id, &job.id)?;
        self.start_queued();
        Ok(())
    }

    /// What to know of a video that was downloaded before.
    pub(super) fn had_note(&self, r: &Request) -> String {
        let o = &r.options;
        let kind = if o.pictures { Kind::Pictures } else { Kind::of_format(&r.format) };
        let at = if o.part.is_some() { 0 } else { had(self, &r.source, kind, o.single).unwrap_or(0) };
        let at = chrono::DateTime::from_timestamp(at, 0).filter(|_| at > 0);
        at.map(|t| format!("You've had this before, on {}.", t.with_timezone(&chrono::Local).format("%-d %B %Y"))).unwrap_or_default()
    }

    /// Whether a new video was downloaded before in some other way.
    pub(super) fn has_had(&self, v: &Video, format: &str) -> Result<bool> {
        let kind = Kind::of_format(format);
        let yes = |what: &str| Ok::<_, anyhow::Error>(!what.is_empty() && self.store.had(what, kind)?.is_some());
        Ok(yes(&had::key(&v.link))? || yes(&v.about.key)?)
    }

    /// yt-dlp's list of what a job has downloaded so far. With that, a long
    /// list that was stopped goes on where it was.
    fn archive(&self, id: &str) -> PathBuf {
        self.data_dir.join("archives").join(id)
    }

    /// The videos a job is about, where it isn't a link that says so.
    pub(super) fn listed(&self, id: &str) -> PathBuf {
        self.archive(&format!("{id}.list"))
    }

    /// What its site has said is in a list of songs.
    pub(super) fn kept_songs(&self, id: &str) -> PathBuf {
        self.archive(&format!("{id}.songs"))
    }

    /// Has that list ready for a job that starts.
    pub(super) fn archive_for(&self, j: &Job) -> Result<PathBuf> {
        let path = self.archive(&j.id);
        paths::create_private_dir(path.parent().unwrap())?;
        // One that was deleted since is wanted again.
        let there = crate::disk::wait(|| j.resolved_paths.iter().all(|p| Path::new(p).is_file()));
        let mut known = if super::pace::is_list(j) && (there || j.options.only_missing) {
            fs::read_to_string(&path).unwrap_or_default()
        } else {
            String::new()
        };
        if j.options.only_new
            && let Some(kind) = Kind::of(j)
        {
            // Only what's still on the disk is left out: what's gone is
            // wanted again.
            let here = self.ids_here(kind)?;
            let is_here = |w: &String| w.split_once(' ').is_some_and(|(_, id)| here.contains(id));
            for what in self.store.all_had(kind)?.into_iter().filter(is_here) {
                known += &what;
                known.push('\n');
            }
        }
        paths::write_private(&path, known.as_bytes())?;
        Ok(path)
    }

    /// Remembers what a job has downloaded, whether or not it got to its end.
    pub(super) fn remember(&self, j: &Job) {
        let Some(kind) = Kind::of(j).filter(|_| j.kind == JobType::Social) else { return };
        let list = super::pace::is_list(j);
        let mut all: Vec<String> = fs::read_to_string(self.archive(&j.id)).unwrap_or_default().lines().map(String::from).collect();
        if !list && j.status == JobStatus::Completed {
            all.push(had::key(&j.source));
        }
        if let Err(e) = self.store.remember(&all, kind, !list) {
            crate::log!("noting what was downloaded: {e:#}");
        }
    }

    /// The IDs of the videos or songs whose files exist.
    fn ids_here(&self, kind: Kind) -> Result<HashSet<String>> {
        let all = self.store.jobs()?;
        let mut ids = HashSet::new();
        crate::disk::wait(|| {
            for j in all.iter().filter(|j| j.kind == JobType::Social && Kind::of(j) == Some(kind)) {
                let there: Vec<_> = j.resolved_paths.iter().filter(|p| Path::new(p).is_file()).collect();
                ids.extend(there.iter().filter_map(|p| crate::songs::id_of(&paths::base_name(p)).map(String::from)));
                // One that was renamed is known by its link.
                if !there.is_empty()
                    && !super::pace::is_list(j)
                    && let Some((_, id)) = had::key(&j.source).split_once(' ')
                {
                    ids.insert(id.into());
                }
            }
        });
        Ok(ids)
    }

    /// The user has removed this one, and may want it again.
    pub(super) fn forget_had(&self, j: &Job) {
        let Some(kind) = Kind::of(j).filter(|_| j.kind == JobType::Social) else { return };
        let names: Vec<String> = j.resolved_paths.iter().map(|p| paths::base_name(p)).collect();
        let ids = names.iter().filter_map(|n| crate::songs::id_of(n)).collect();
        if let Err(e) = self.store.forget_had(&had::key(&j.source), &ids, kind) {
            crate::log!("forgetting what was downloaded: {e:#}");
        }
    }

    /// It's to be downloaded again, all of it.
    pub(super) fn forget_archive(&self, id: &str) {
        let _ = fs::remove_file(self.archive(id));
    }
}

type This = State<Arc<Daemon>>;

/// What the page asks for.
pub(super) fn routes<S>(d: Arc<Daemon>) -> Router<S> {
    Router::new()
        .route("/api/had", post(had_before))
        .route("/api/feed", post(look_at_feed))
        .route("/api/photos", post(look_at_post))
        .route("/api/photos/{key}/{n}", get(show_photo))
        .route("/api/takeout", post(read_takeout))
        .route("/api/takeout/busy", post(busy))
        .route("/api/takeout/start", post(start_import))
        .with_state(d)
}

/// When each link was downloaded before, or 0.
async fn had_before(State(d): This, Input(f): Input<AddForm>) -> Reply {
    let kind = match social::lookup(&f.preset) {
        _ if f.pictures => Kind::Pictures,
        Some(p) => Kind::of_format(p.format),
        None => Kind::of_format(&f.format),
    };
    let when = |l: &String| self::had(&d, l.trim(), kind, f.single.unwrap_or_else(|| social::is_for_one(l.trim())));
    Ok(json(f.links.iter().take(1000).map(when).collect::<Result<Vec<_>>>().or_status(BAD_REQUEST)?))
}

fn had(d: &Daemon, link: &str, kind: Kind, single: bool) -> Result<i64> {
    if link.is_empty() || (!single && social::is_list(link)) {
        return Ok(0);
    }
    Ok(d.store.had(&had::key(link), kind)?.unwrap_or(0))
}

/// Whether there's a feed at a link, or on the page there.
async fn look_at_feed(Input(f): Input<AddForm>) -> Reply {
    let link = f.links.first().map_or("", |l| l.trim());
    if !crate::jobreq::is_web(link) {
        return Err(anyhow!("that doesn't look like a web link")).or_status(BAD_REQUEST);
    }
    let Some((at, c)) = feed::find(link).await.or_status(StatusCode::BAD_GATEWAY)? else { return Ok(json(())) };
    let all = c.videos();
    if all.is_empty() {
        return Ok(json(()));
    }
    let near = url::Url::parse(&at).or_status(BAD_REQUEST)?;
    let picture = if c.picture.is_empty() { None } else { webui::fetch_picture(&c.picture, &near).await };
    let latest: Vec<_> = all.iter().take(3).map(|v| &v.title).collect();
    Ok(json(serde_json::json!({
        "link": at, "own": at == link, "name": c.title, "by": c.author, "picture": picture, "count": all.len(),
        "torrents": all.iter().any(|v| v.about.torrent), "latest": latest,
    })))
}

/// Pictures the page may show, by a name that says nothing.
#[derive(Default)]
pub(super) struct Shown(Mutex<VecDeque<(String, Vec<String>)>>);

const POSTS_SHOWN: usize = 12;
/// One is shown as large as it is where the site has nothing smaller.
const MAX_PHOTO: usize = 25 << 20;

async fn look_at_post(State(d): This, Input(f): Input<AddForm>) -> Reply {
    let link = f.links.first().map_or("", |l| l.trim());
    if !crate::jobreq::is_web(link) {
        return Err(anyhow!("that doesn't look like a web link")).or_status(BAD_REQUEST);
    }
    let (mut options, _) = f.headers().or_status(BAD_REQUEST)?;
    options.cookies_from_browser = f.cookies_from_browser.trim().into();
    let exe = d.gallerydl(&|_| {}).await.or_status(StatusCode::BAD_GATEWAY)?;
    let options = d.signed_in(&options);
    let post = tokio::time::timeout(Duration::from_secs(60), gallerydl::look(&exe, link, &options)).await;
    let post = post.context("the site didn't answer").and_then(|p| p);
    let post = post.map_err(|e| anyhow!("{}", refusal::words(&e.to_string(), link).unwrap_or_else(|| e.to_string())));
    let post = post.or_status(StatusCode::BAD_GATEWAY)?;
    let key = d.store.new_id().or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    let sizes: Vec<_> = post.pictures.iter().map(|p| [p.width, p.height]).collect();
    let mut shown = d.shown.0.lock().unwrap();
    shown.push_back((key.clone(), post.pictures.into_iter().map(|p| p.link).collect()));
    while shown.len() > POSTS_SHOWN {
        shown.pop_front();
    }
    Ok(json(serde_json::json!({ "key": key, "name": post.title, "pictures": sizes })))
}

async fn show_photo(State(d): This, extract::Path((key, n)): extract::Path<(String, usize)>) -> Reply {
    let link = d.shown.0.lock().unwrap().iter().find(|(k, _)| *k == key).and_then(|(_, all)| all.get(n).cloned());
    let link = link.context("that picture isn't shown any more").or_status(StatusCode::NOT_FOUND)?;
    // What a site says is no reason to look around at home.
    let near = url::Url::parse("https://example.com/").unwrap();
    #[cfg(test)]
    let near = url::Url::parse(&link).unwrap_or(near);
    let (kind, data) =
        webui::fetch_data(&link, &near, MAX_PHOTO).await.context("the site has no picture there").or_status(StatusCode::BAD_GATEWAY)?;
    Ok(([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "private, max-age=3600")], data).into_response())
}

async fn read_takeout(sent: Body) -> Reply {
    let data = body(sent, takeout::MAX_ALL).await?;
    let found = tokio::task::spawn_blocking(move || takeout::from_page(&data)).await.or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(json(found.or_status(BAD_REQUEST)?))
}

/// Channels with this many new videos within a week post a lot.
const A_LOT: usize = 14;

/// Which of a few channels post a lot, going by their small feeds.
async fn busy(Input(ids): Input<Vec<String>>) -> Reply {
    let week = now() - 7 * 24 * 3600;
    let of = async |id: String| {
        let link = feed::of_youtube(&id)?;
        let Ok(feed::Answer::New { contents, .. }) = feed::read(&Feed { link, ..Default::default() }).await else { return None };
        (contents.items.iter().filter(|i| i.published > week).count() >= A_LOT).then_some(id)
    };
    let mut all = vec![];
    // One after another, and no more than it takes a moment for.
    let look = async {
        for id in ids.into_iter().take(20) {
            all.extend(of(id).await);
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(15), look).await;
    Ok(json(all))
}

#[derive(Deserialize)]
struct Start {
    #[serde(default)]
    preset: String,
    #[serde(flatten)]
    import: Import,
}

async fn start_import(State(d): This, sent: Body) -> Reply {
    let data = body(sent, 16 << 20).await?;
    let Start { preset, mut import } = serde_json::from_slice(&data).context("reading what to follow").or_status(BAD_REQUEST)?;
    if let Some(p) = social::lookup(&preset) {
        import.format = p.format.into();
    }
    let r = d.handle(Request { follow: Some(Ask::Import(Box::new(import))), ..Request::new(Cmd::Follow) }).await;
    if r.ok { Ok(json(r.follows.len())) } else { Err(anyhow!("{}", r.error)).or_status(BAD_REQUEST) }
}

/// What someone else calls something, as the name of a file or folder.
fn file_name(name: &str) -> String {
    let safe = |c: char| match c {
        '/' => '⧸',
        '\\' => '⧹',
        c if c.is_control() => ' ',
        c => c,
    };
    let name: String = name.chars().map(safe).collect();
    // Counted in bytes: in many scripts a letter has three.
    let name = name[..name.floor_char_boundary(150)].trim_matches([' ', '.']);
    paths::usable(if name.is_empty() { "Untitled" } else { name })
}

/// Such as ".mp3": the link's own if it's one of sound or film.
fn extension(link: &str, kind: &str) -> String {
    let name = url::Url::parse(link).ok().map(|u| paths::base_name(u.path())).unwrap_or_default();
    let own = Path::new(&name).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase()));
    let played = |e: &String| matches!(kinds::of_one(&format!("a{e}")), Some("note" | "film"));
    own.filter(played).unwrap_or_else(|| {
        match kind.split(';').next().unwrap_or_default() {
            "audio/mp4" | "audio/x-m4a" | "audio/m4a" | "audio/aac" => ".m4a",
            "audio/ogg" => ".ogg",
            "audio/opus" => ".opus",
            "audio/flac" => ".flac",
            k if k.starts_with("video/") => ".mp4",
            _ => ".mp3",
        }
        .into()
    })
}

/// The same name, or with a number if there's a file of that name.
fn unused(path: PathBuf) -> PathBuf {
    let taken = |p: &Path| p.exists() || downloader::sidecar_path(p).exists();
    let (stem, ext) = (path.file_stem().unwrap_or_default().to_string_lossy(), path.extension().unwrap_or_default().to_string_lossy());
    let numbered = |n: u32| path.with_file_name(format!("{stem} ({n}).{ext}"));
    if !taken(&path) { path.clone() } else { (2..1000).map(numbered).find(|p| !taken(p)).unwrap_or_else(|| path.clone()) }
}
