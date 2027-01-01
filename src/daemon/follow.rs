//! Looks for new videos of the channels and playlists that are followed,
//! and has them downloaded like any others.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicI64, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    extract::{self, State},
    http::{StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use chrono::Local;
use rand::Rng;
use serde::Deserialize;
use tokio::sync::{Mutex, Notify};
use url::Url;

use super::{Cmd, Daemon, Request, run::ytdlp_error};
use crate::{
    disk,
    feed::{self, Answer, Item},
    follow::{self, Add, Ask, Change, Listing, VideoView, View},
    jobreq,
    refusal::{self, Refused},
    social,
    store::{
        Job, JobOptions, JobStatus, JobType,
        follow::{Feed, Follow, Seen, Video},
    },
    webui::{Input, OrStatus, Reply, fetch_picture, json},
};

const HOUR: i64 = 3600;
/// Up to such a part of the wait is added to it, so that they spread out.
const SPREAD: i64 = 10;
/// One that fails is looked at less and less often, down to this, or to
/// what's usual if that's longer.
const RARELY: i64 = 8 * HOUR;
/// How long the daemon does other things first.
const AT_FIRST: Duration = Duration::from_secs(45);
/// How often it sees whether it's time. A timer doesn't go on while the
/// machine sleeps, but the clock does.
const TICK: Duration = Duration::from_secs(60);
/// A long playlist on a phone takes a while.
const LOOK_TIMEOUT: Duration = Duration::from_secs(150);
/// So many of its videos are shown.
const SHOWN: usize = 60;
pub(super) const MOST_FOLLOWED: usize = 1000;
/// Its feed says whether there's something new. Now and then its page is
/// read all the same.
const WEEK: i64 = 7 * 24 * HOUR;
/// A feed has some videos before the page does.
const SOON: i64 = 2 * HOUR;

#[derive(Default)]
pub(crate) struct Follower {
    /// Held while asking a site: one at a time, and nothing twice.
    looking: Mutex<()>,
    /// Something was changed that says when to look.
    pub(super) wake: Notify,
    /// Goes up with each change that a client may want to show.
    changes: AtomicU64,
    /// When to look next, in Unix time, or 0.
    due: AtomicI64,
    /// The seconds between looks that they're all planned by, or 0.
    planned: AtomicI64,
    #[cfg(test)]
    pub exe: std::sync::OnceLock<PathBuf>,
}

/// What a feed says of a channel.
enum Light {
    /// Nothing's new, and what to know the next time.
    Nothing(Feed),
    /// There may be: its page is to be read. If the feed could be, that's
    /// what's in it.
    Look(Option<(Feed, Vec<Item>)>),
}

impl Follower {
    /// There's something else to look at next.
    pub(super) fn replanned(&self) {
        self.wake.notify_one();
    }

    pub(super) fn changed(&self) {
        self.changes.fetch_add(1, Relaxed);
    }

    /// Differs from the last one if there's something else to show.
    pub(super) fn mark(&self) -> u64 {
        self.changes.load(Relaxed)
    }

    async fn ytdlp(&self) -> Result<PathBuf> {
        #[cfg(test)]
        return Ok(self.exe.get().context("no stand-in for yt-dlp")?.clone());
        #[cfg(not(test))]
        {
            crate::process::possible()?;
            crate::ytdlp::ensure(&|_| {}).await.context("getting yt-dlp")
        }
    }
}

pub(super) fn now() -> i64 {
    Local::now().timestamp()
}

/// How long to wait after `fails` times that it didn't work, if it's
/// usually `every`.
fn wait(fails: i64, every: i64) -> i64 {
    match fails {
        0 => every,
        n => (HOUR / 4).saturating_mul(3i64.saturating_pow((n - 1).min(9) as u32)).min(every.max(RARELY)),
    }
}

/// When to look again.
fn next(now: i64, fails: i64, every: i64) -> i64 {
    let wait = wait(fails, every);
    now + wait + rand::rng().random_range(0..=wait / SPREAD)
}

/// The middle of the longest time from `from` to `to` at which there's none
/// of the `others`, so that they don't all come at once.
fn between(from: i64, to: i64, mut others: Vec<i64>) -> i64 {
    others.retain(|t| (from..=to).contains(t));
    if others.is_empty() {
        return rand::rng().random_range(from..=to.max(from));
    }
    others.extend([from, to]);
    others.sort_unstable();
    let longest = others.windows(2).max_by_key(|w| w[1] - w[0]).unwrap();
    longest[0] + (longest[1] - longest[0]) / 2
}

/// How long to wait between two whose time has come: with many of them
/// there's less for each, but never none.
fn gap(all: usize, every: i64) -> Duration {
    let fair = (every * 500 / all.max(1) as i64).clamp(5000, 30_000);
    Duration::from_millis(rand::rng().random_range(fair * 7 / 10..=fair * 13 / 10) as u64)
}

fn is_due(due: i64, now: i64, every: i64) -> bool {
    // Further off than ever set: the clock was wrong then, or is now.
    due <= now || due > now + 2 * every.max(RARELY)
}

/// The site's own reason, as a download that failed gives it.
fn plain(e: anyhow::Error, link: &str) -> anyhow::Error {
    let said = format!("{e:#}");
    if let Some(words) = refusal::words(ytdlp_error(&said).unwrap_or(&said), link) {
        return anyhow!("{words}");
    }
    match ytdlp_error(&said) {
        // "[youtube:tab] @k: This channel…"
        Some(why) => anyhow!("{}", why.split_once(": ").filter(|(at, _)| at.starts_with('[')).map_or(why, |(_, why)| why)),
        None => e,
    }
}

pub(super) fn room_for(more: usize, all: usize) -> Result<()> {
    if all + more > MOST_FOLLOWED {
        bail!("that's more than godl can follow; stop following one first");
    }
    Ok(())
}

pub(super) fn check(format: &str, keep: i64) -> Result<()> {
    if !(0..=1000).contains(&keep) {
        bail!("it can keep up to 1000 videos, or all of them with 0");
    }
    if format.starts_with('-') && social::order(format).is_none() {
        bail!("{format:?} isn't a quality");
    }
    Ok(())
}

/// Whether a video turned out not to be one yet.
fn too_early(j: &Job) -> bool {
    let why = j.error_msg.to_lowercase();
    ["premieres in", "premiere will begin", "live event will begin", "will begin in"].iter().any(|w| why.contains(w))
}

impl Daemon {
    pub(super) async fn follow(self: &Arc<Self>, ask: Ask) -> Result<Vec<View>> {
        let id = match ask {
            Ask::List => return self.store.follows()?.into_iter().map(|f| self.follow_view(f)).collect(),
            Ask::Add(a) => self.follow_new(*a).await?,
            Ask::Import(i) => return self.follow_import(*i).await,
            Ask::Change { id, to } => self.follow_change(id, to).await?,
            Ask::Remove { id } => {
                let was = self.follow_view(self.store.follow(&id)?)?;
                self.store.delete_follow(&id)?;
                self.unhold(&HashSet::from([&id[..]]), false)?;
                self.follower.changed();
                return Ok(vec![was]);
            }
            Ask::Check { id } if id.is_empty() => {
                let (mut all, began) = (vec![], Local::now().timestamp_millis());
                for f in self.store.follows()?.into_iter().filter(|f| !f.pause.on()) {
                    // One refusal answers for all from that site.
                    let _ = self.look(&f.id, self.refused_since(&f, began), true).await;
                    // It may have been given up meanwhile.
                    all.extend(self.store.follow(&f.id).and_then(|f| self.follow_view(f)));
                }
                return Ok(all);
            }
            Ask::Check { id } => {
                let f = self.store.follow(&id)?;
                if f.pause.on() {
                    bail!("{} is paused; resume it first", f.name);
                }
                self.look(&id, false, false).await?;
                id
            }
            Ask::Pause { id } => return self.follow_pause(&id).await,
            Ask::Resume { id, from_now } => return self.follow_resume(&id, from_now),
            Ask::Seen { id } => {
                self.store.saw_videos(&id)?;
                id
            }
            Ask::Download { id, video } => {
                let f = self.store.follow(&id)?;
                let all = self.store.follow_videos(&id, SHOWN)?;
                if video.is_empty() {
                    for v in all.iter().rev().filter(|v| v.seen == Seen::New && self.store.job(&v.job).is_err()) {
                        self.download_video(&f, v).await?;
                    }
                    self.follower.changed();
                    return Ok(vec![self.follow_view(f)?]);
                }
                let v = all.iter().find(|v| v.id == video).context("that video isn't in the list any more")?;
                match self.store.job(&v.job) {
                    Ok(j) if j.options.held && j.status == JobStatus::Paused => drop(self.resume(&j.id)?),
                    Ok(_) => {}
                    Err(_) => drop(self.download_video(&f, v).await?),
                }
                id
            }
            Ask::Keep { id, video, on } => {
                self.store.keep_video(&id, &video, on)?;
                id
            }
        };
        self.follower.changed();
        Ok(vec![self.follow_view(self.store.follow(&id)?)?])
    }

    pub(super) fn follow_view(&self, f: Follow) -> Result<View> {
        let mut videos = vec![];
        for v in self.store.follow_videos(&f.id, SHOWN)? {
            if v.seen == Seen::Before && v.job.is_empty() && !f.feed.rss {
                continue;
            }
            let job = if v.job.is_empty() { None } else { self.store.job(&v.job).ok() };
            // Opened from the list of downloads, or taken off it.
            let done_with = !v.job.is_empty() && job.as_ref().is_none_or(|j| j.status == JobStatus::Completed && !j.options.fresh);
            videos.push(VideoView {
                new: v.seen == Seen::New && !done_with,
                job: job.map(|j| j.id).unwrap_or_default(),
                id: v.id,
                link: v.link,
                title: v.title,
                duration: v.duration,
                found: v.found,
                kept: v.kept,
            });
        }
        let preset = social::PRESETS.iter().find(|p| p.format == f.format);
        Ok(View {
            quality: preset.map(|p| p.name.into()).unwrap_or_default(),
            new: videos.iter().filter(|v| v.new).count(),
            videos,
            picture: !f.picture.is_empty(),
            id: f.id,
            name: f.name,
            link: f.link,
            playlist: f.playlist,
            rss: f.feed.rss,
            with: f.feed.with,
            without: f.feed.without,
            auto: f.auto,
            format: f.format,
            keep: f.keep,
            tell: f.tell,
            telegram: f.telegram,
            output: f.output,
            checked: f.checked,
            due: f.due,
            error: f.error,
            paused: f.pause.since,
        })
    }

    async fn follow_new(self: &Arc<Self>, a: Add) -> Result<String> {
        let link = a.link.trim();
        if !jobreq::is_web(link) {
            bail!("{link:?} isn't a link; those start with https:// or http://");
        }
        check(&a.format, a.keep)?;
        let output = if a.output.is_empty() { String::new() } else { self.usable_folder(&a.output)? };
        let page = follow::of_feed(link);
        let link = page.as_deref().unwrap_or(link);
        let _one = self.follower.looking.lock().await;
        let mut named = None;
        // A video site has pages of its own for what it feeds.
        if page.is_none() && Url::parse(link).is_ok_and(|u| !social::is_video(&u)) {
            match feed::find(link).await {
                Ok(Some((at, contents))) if at == link || crate::paths::on_iphone() => {
                    return self.follow_feed(&a, output, at, contents).await;
                }
                Ok(found) => named = found.filter(|(_, c)| !c.videos().is_empty()),
                Err(e) if crate::paths::on_iphone() => return Err(e),
                Err(_) => {}
            }
        }
        if crate::paths::on_iphone() {
            bail!("the iPhone app can follow podcasts and other feeds, and there's none at that link");
        }
        let args = self.auth_args(&a.options);
        let exe = self.follower.ytdlp().await?;
        let found = tokio::time::timeout(LOOK_TIMEOUT, follow::find(&exe, link, a.options.single, &args)).await;
        let l = match (found.context("the site didn't answer").and_then(|l| l.map_err(|e| plain(e, link))), named) {
            // A page with a podcast on it, say.
            (Err(_), Some((at, contents))) => return self.follow_feed(&a, output, at, contents).await,
            (l, _) => l?,
        };
        let all = self.store.follows()?;
        if let Some(f) = all.iter().find(|f| f.link == l.link) {
            bail!("you follow {} already", f.name);
        }
        room_for(1, all.len())?;
        let JobOptions { headers, cookies_file, cookies_from_browser, .. } = a.options;
        let f = Follow {
            id: self.store.new_id()?,
            picture: picture(&l).await,
            link: l.link,
            name: l.name,
            playlist: l.playlist,
            auto: a.auto.unwrap_or_else(|| self.settings().follow_auto),
            format: a.format,
            keep: a.keep,
            tell: a.tell,
            telegram: true,
            output,
            options: JobOptions { headers, cookies_file, cookies_from_browser, ..Default::default() },
            created: now(),
            checked: now(),
            due: self.look_after(now(), 0, ""),
            feed: Feed { link: l.feed, full: now(), ..Default::default() },
            ..Default::default()
        };
        // Those there already are left alone.
        self.store.add_videos(&f.id, &l.videos.into_iter().rev().collect::<Vec<_>>())?;
        self.store.save_follow(&f)?;
        self.follower.wake.notify_one();
        Ok(f.id)
    }

    async fn follow_change(self: &Arc<Self>, id: String, to: Change) -> Result<String> {
        check(to.format.as_deref().unwrap_or_default(), to.keep.unwrap_or(0))?;
        let was = self.store.follow(&id)?.output;
        let output = match to.output.as_deref().map(str::trim) {
            Some(dir) if !dir.is_empty() && dir != was => Some(self.usable_folder(dir)?),
            dir => dir.map(String::from),
        };
        let moved = output.as_ref().is_some_and(|o| *o != was);
        self.store.modify_follow(&id, |f| {
            f.output = output.unwrap_or(std::mem::take(&mut f.output));
            f.auto = to.auto.unwrap_or(f.auto);
            f.keep = to.keep.unwrap_or(f.keep);
            f.tell = to.tell.unwrap_or(f.tell);
            f.telegram = to.telegram.unwrap_or(f.telegram);
            if let Some(format) = to.format {
                f.format = format;
            }
            f.feed.with = to.with.unwrap_or(std::mem::take(&mut f.feed.with));
            f.feed.without = to.without.unwrap_or(std::mem::take(&mut f.feed.without));
        })?;
        if moved {
            self.redirect(&self.store.follow(&id)?)?;
        }
        if to.keep.is_some() {
            self.make_room(&id).await?;
        }
        Ok(id)
    }

    /// Has the videos that nothing is here of yet go where the others will.
    fn redirect(self: &Arc<Self>, f: &Follow) -> Result<()> {
        let dir = if f.output.is_empty() { crate::paths::to_string(&self.downloads()?) } else { f.output.clone() };
        let settings = self.settings();
        {
            // Or one could start meanwhile.
            let _none_starts = self.starting.lock().unwrap();
            // Those that were paused along with it wait as well.
            let held = |j: &Job| j.status == JobStatus::Paused && j.options.held;
            for j in self.store.jobs()?.into_iter().filter(|j| j.status == JobStatus::Queued || held(j)) {
                let begun = j.bytes_done > 0 || !j.options.begun.is_empty() || !j.resolved_paths.is_empty();
                if j.options.follow == f.id && !begun && self.runtime(&j.id).is_none() {
                    self.store.modify_job(&j.id, |j| {
                        j.output.clone_from(&dir);
                        self.sort(j, &settings);
                    })?;
                    self.away.lock().unwrap().remove(&j.id);
                }
            }
        }
        self.start_queued();
        Ok(())
    }

    /// Looks whenever it's time to, for as long as the daemon runs.
    pub(super) async fn follow_all(self: Arc<Self>) {
        let look = async {
            tokio::time::sleep(AT_FIRST).await;
            loop {
                let wait = match self.next_follow(0) {
                    Ok(Some((id, true))) => {
                        // What went wrong is kept with it.
                        let _ = self.look(&id, true, true).await;
                        gap(self.store.follow_dues().map_or(1, |all| all.len()), self.follow_every())
                    }
                    Ok(None) => Duration::MAX,
                    _ => TICK,
                };
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = self.follower.wake.notified() => {}
                }
            }
        };
        self.stop.run_until_cancelled(look).await;
    }

    /// In seconds, how often each is looked at.
    pub(super) fn follow_every(&self) -> i64 {
        self.settings.read().unwrap().follow_hours.clamp(1, 24) * HOUR
    }

    /// The setting was changed, which is for all channels and playlists. Each
    /// can be set otherwise after that. Feeds are always set by themselves.
    pub(super) fn follow_all_so(&self, auto: bool) -> Result<()> {
        for f in self.store.follows()?.iter().filter(|f| !f.feed.rss && f.auto != auto) {
            self.store.modify_follow(&f.id, |f| f.auto = auto)?;
        }
        self.follower.changed();
        Ok(())
    }

    /// How often to look may have changed.
    pub(super) fn follow_replan(&self) {
        if self.follower.planned.load(Relaxed) != self.follow_every() {
            let _ = self.next_follow(0);
            self.follower.wake.notify_one();
        }
    }

    /// When to look at one next that was looked at `from`, and that has
    /// failed so many times since: when there are few others.
    pub(super) fn look_after(&self, from: i64, fails: i64, id: &str) -> i64 {
        let wait = wait(fails, self.follow_every());
        let others = self.store.follow_dues().unwrap_or_default();
        between(from + wait, from + wait + wait / SPREAD, others.into_iter().filter(|(i, _)| i != id).map(|(_, due)| due).collect())
    }

    /// Moves those that were planned by another setting, perhaps before godl
    /// was last started, to when they'd be due by this one.
    fn plan_follows(&self, every: i64) -> Result<()> {
        for f in self.store.follows()? {
            let fits = |f: &Follow| {
                let wait = wait(f.fails, every);
                // Those that came with others are looked at one by one first.
                f.checked == 0 || (f.checked + wait..=f.checked + wait + wait / SPREAD).contains(&f.due)
            };
            if !fits(&f) {
                // It may be looked at, or given up, at this moment.
                let _ = self.store.modify_follow(&f.id, |f| {
                    if !fits(f) {
                        f.due = next(f.checked.min(now()), f.fails, every);
                    }
                });
            }
        }
        self.follower.planned.store(every, Relaxed);
        Ok(())
    }

    /// The one to look at next, and whether it's time to, or will be in so
    /// many seconds.
    fn next_follow(&self, ahead: i64) -> Result<Option<(String, bool)>> {
        let every = self.follow_every();
        if self.follower.planned.load(Relaxed) != every {
            self.plan_follows(every)?;
        }
        let (all, now) = (self.store.follow_dues()?, now());
        let next = all.into_iter().min_by_key(|(_, due)| (!is_due(*due, now, every), *due));
        self.follower.due.store(next.as_ref().map_or(0, |(_, due)| *due), Relaxed);
        Ok(next.map(|(id, due)| (id, is_due(due, now + ahead, every))))
    }

    /// When there's something to look at next, in Unix time, or 0.
    #[cfg(target_os = "android")]
    pub fn follow_due(&self) -> i64 {
        // Before the first look at them that isn't known.
        if self.follower.due.load(Relaxed) == 0 {
            let _ = self.next_follow(0);
        }
        self.follower.due.load(Relaxed)
    }

    /// Looks at all whose time has come, one after another. A phone that's
    /// awake for one takes those along that come soon, or it'd have to wake
    /// for each.
    #[cfg(any(target_os = "android", test))]
    pub async fn follow_now(self: &Arc<Self>) {
        let ahead = if cfg!(test) { 0 } else { self.follow_every() / 4 };
        while let Ok(Some((id, true))) = self.next_follow(ahead) {
            if ahead > 0 {
                let _ = self.store.modify_follow(&id, |f| f.due = f.due.min(now()));
            }
            let _ = self.look(&id, true, true).await;
        }
    }

    /// Looks for new videos of one: if it's `due` only, unless that has
    /// happened while waiting for others. `light` asks its feed first, and
    /// its page only if there's something new.
    async fn look(self: &Arc<Self>, id: &str, due: bool, light: bool) -> Result<()> {
        let _one = self.follower.looking.lock().await;
        let f = self.store.follow(id)?;
        if f.pause.on() {
            return Ok(());
        }
        if due && !is_due(f.due, now(), self.follow_every()) {
            return Ok(());
        }
        if f.feed.rss {
            let done = self.look_at_feed(&f).await;
            return self.looked(&f, done, false);
        }
        let mut seen = None;
        if light && !f.feed.link.is_empty() {
            match self.ask_feed(&f).await? {
                Light::Nothing(feed) => return self.looked(&f, Ok(Some(feed)), false),
                Light::Look(found) => seen = found,
            }
        }
        // By hand it's asked in any case.
        if due && let Some((then, why)) = self.look_later(&f) {
            return self.put_off(id, then, why);
        }
        let args = self.auth_args(&f.options);
        let mut bot = false;
        let list = async {
            let exe = self.follower.ytdlp().await?;
            let found = if f.pause.behind {
                let known = self.store.known_videos(id)?;
                tokio::time::timeout(3 * LOOK_TIMEOUT, follow::list_back(&exe, &f.link, &args, &known)).await
            } else {
                tokio::time::timeout(LOOK_TIMEOUT, follow::list(&exe, &f.link, &args)).await
            };
            found.context("the site didn't answer")?.map_err(|e| {
                bot = refusal::of(&e.to_string()) == Some(Refused::Bot);
                plain(e, &f.link)
            })
        };
        let done = match list.await {
            Ok(l) => {
                let picture = if f.picture.is_empty() { picture(&l).await } else { String::new() };
                // To a playlist one may be added long after it came out.
                let items = seen.iter().filter(|_| !f.playlist).flat_map(|(_, items)| items);
                let out = items.map(|i| (i.id.clone(), i.published)).collect();
                let feed = after(&f, &l, seen);
                self.found(id, l, picture, out).await.map(|all| all.then_some(feed))
            }
            Err(e) => Err(e),
        };
        if bot {
            self.site_refused(&f.link, "");
        }
        self.looked(&f, done, bot)
    }

    /// Notes how a look at one went, as it was then, and when the next is.
    fn looked(&self, before: &Follow, done: Result<Option<Feed>>, bot: bool) -> Result<()> {
        // It was paused meanwhile: what was found is found again.
        let Some(done) = done.transpose() else { return Ok(()) };
        let id = &before.id;
        let was = self.store.follow(id)?;
        let next = |fails| self.look_after(now(), fails, id);
        let (fine, failed) = (next(0), next(was.fails + i64::from(!bot)));
        self.store.modify_follow(id, |f| {
            f.checked = now();
            match &done {
                Ok(feed) => {
                    // The words may have been changed meanwhile.
                    let (with, without) = (std::mem::take(&mut f.feed.with), std::mem::take(&mut f.feed.without));
                    f.feed = Feed { with, without, ..feed.clone() };
                    (f.fails, f.error, f.due) = (0, String::new(), fine);
                    if f.pause == before.pause {
                        f.pause = Default::default();
                    }
                }
                Err(e) => {
                    // A site that takes godl for a bot is no fault of the channel's.
                    f.fails += i64::from(!bot);
                    (f.error, f.due) = (format!("{e:#}"), failed);
                }
            }
            if bot && let Some((then, why)) = self.look_later(f) {
                (f.due, f.error) = (then, why);
            }
        })?;
        let _ = self.next_follow(0);
        self.follower.changed();
        done.map(drop)
    }

    /// Whether a channel's feed has something that isn't known.
    async fn ask_feed(&self, f: &Follow) -> Result<Light> {
        let whole = now() - f.feed.full >= WEEK || f.feed.full > now();
        let (contents, tag, modified) = match feed::read(&f.feed).await {
            Ok(Answer::Same) if !whole => return Ok(Light::Nothing(f.feed.clone())),
            Ok(Answer::New { contents, tag, modified }) => (contents, tag, modified),
            _ => return Ok(Light::Look(None)),
        };
        let feed = Feed { tag, modified, ..f.feed.clone() };
        // Of a long playlist it has the first, and what's new may be last.
        let all = !f.playlist || contents.items.len() < feed::YOUTUBE_ITEMS || f.link.contains("list=UU");
        let mut known = self.store.known_videos(&f.id)?;
        if f.checked == 0 && known.is_empty() && !f.playlist {
            // It was followed without asking what there is already.
            let old = contents.videos().into_iter().rev().filter(|v| v.about.published <= f.created);
            let old: Vec<_> = old.map(|v| Video { about: Default::default(), ..v }).collect();
            known.extend(old.iter().map(|v| v.id.clone()));
            self.store.add_videos(&f.id, &old)?;
        }
        let new = contents.items.iter().any(|i| !known.contains(&i.id) && !feed.last.contains(&i.id));
        if whole || new || !all {
            return Ok(Light::Look(Some((feed, contents.items))));
        }
        Ok(Light::Nothing(feed))
    }

    /// The same for one that has nothing but its feed.
    async fn look_at_feed(self: &Arc<Self>, f: &Follow) -> Result<Option<Feed>> {
        let Answer::New { contents, tag, modified } = feed::read(&f.feed).await? else { return Ok(Some(f.feed.clone())) };
        let l = Listing { videos: contents.videos(), ..Default::default() };
        let all = self.found(&f.id, l, String::new(), HashMap::new()).await?;
        Ok(all.then(|| Feed { tag, modified, full: now(), ..f.feed.clone() }))
    }

    /// Doesn't look at one before then.
    fn put_off(&self, id: &str, then: i64, why: String) -> Result<()> {
        self.store.modify_follow(id, |f| (f.due, f.error) = (then, why))?;
        let _ = self.next_follow(0);
        self.follower.changed();
        Ok(())
    }

    /// Those whose last look didn't work are due: it may now.
    pub(super) fn look_again_where_refused(&self) {
        for f in self.store.follows().unwrap_or_default().iter().filter(|f| !f.error.is_empty() && !f.pause.on()) {
            let _ = self.store.modify_follow(&f.id, |f| f.due = now());
        }
        self.follower.wake.notify_one();
    }

    /// What there is now of one: downloads what's new, or tells of it. `out`
    /// is when some came out, where the list doesn't say. Answers with whether
    /// it got to the end before it was paused.
    async fn found(self: &Arc<Self>, id: &str, l: Listing, picture: String, out: HashMap<String, i64>) -> Result<bool> {
        // It may have been changed since, or given up.
        let f = self.store.modify_follow(id, |f| {
            if !picture.is_empty() {
                f.picture = picture;
            }
        })?;
        if f.pause.on() {
            return Ok(false);
        }
        let known = self.store.known_videos(id)?;
        let mut found = follow::unseen(l, &known);
        if f.checked == 0 && known.is_empty() {
            // It was followed without asking what there is already.
            found.iter_mut().for_each(|v| v.seen = Seen::Before);
        }
        for v in found.iter_mut().filter(|v| v.seen == Seen::New) {
            if f.feed.rss && !feed::wanted(&v.title, &f.feed.with, &f.feed.without) {
                v.seen = Seen::Before;
            } else if f.pause.skips(out.get(&v.id).copied().unwrap_or(v.about.published)) || f.auto && self.has_had(v, &f.format)? {
                v.seen = Seen::Seen;
            }
        }
        if f.auto && f.keep > 0 {
            // No use in downloading what'd be deleted at once.
            let new = found.iter_mut().rev().filter(|v| v.seen == Seen::New);
            new.skip(f.keep as usize).for_each(|v| v.seen = Seen::Seen);
        }
        self.store.add_videos(id, &found)?;
        found.retain(|v| v.seen == Seen::New);
        if f.auto {
            let mut failed = Ok(());
            let mut all = true;
            for v in &found {
                let paused = || self.store.follow(id).is_ok_and(|f| f.pause.on());
                if paused() {
                    // Nor is this one known yet.
                    self.store.forget_video(id, &v.id)?;
                    all = false;
                } else if let Err(e) = self.download_video(&f, v).await {
                    // It's found again the next time.
                    self.store.forget_video(id, &v.id)?;
                    failed = Err(e);
                } else if paused() {
                    self.hold(&HashSet::from([id])).await?;
                }
            }
            failed?;
            if !all {
                return Ok(false);
            }
        } else if f.tell && !found.is_empty() {
            self.tell_of(&f, &found);
        }
        self.make_room(id).await?;
        Ok(true)
    }

    async fn download_video(self: &Arc<Self>, f: &Follow, v: &Video) -> Result<()> {
        let output = if f.output.is_empty() { crate::paths::to_string(&self.downloads()?) } else { f.output.clone() };
        crate::folders::prepare(std::path::Path::new(&output))?;
        if v.about.torrent || !v.about.file.is_empty() {
            return self.download_item(f, v, output).await;
        }
        let options = JobOptions { title: v.title.clone(), single: true, follow: f.id.clone(), from: f.name.clone(), ..f.options.clone() };
        let req = Request { source: v.link.clone(), output, format: f.format.clone(), options, ..Request::new(Cmd::AddSocial) };
        let job = self.create_job(JobType::Social, req)?;
        // Before it can come to an end.
        self.store.set_video_job(&f.id, &v.id, &job.id)?;
        self.start_queued();
        Ok(())
    }

    fn tell_of(&self, f: &Follow, new: &[Video]) {
        let title = if new.len() == 1 { format!("New from {}", f.name) } else { format!("{} new from {}", new.len(), f.name) };
        let text = new.iter().rev().take(3).map(|v| v.title.as_str()).collect::<Vec<_>>().join(", ");
        if crate::paths::on_phone() {
            crate::phone::news(&f.id, title, text);
        } else if !cfg!(test) {
            tokio::spawn(async move { crate::notify::send(&title, &text).await });
        }
    }

    /// A download has come to an end. If it was a new video of one that's
    /// followed, answers with whether to tell the user.
    pub(super) fn followed(self: &Arc<Self>, j: &Job) -> Option<bool> {
        if j.options.follow.is_empty() {
            return None;
        }
        self.follower.changed();
        let f = self.store.follow(&j.options.follow).ok()?;
        let early = j.status == JobStatus::Failed && too_early(j);
        if early || (j.status == JobStatus::Completed && f.keep > 0) {
            let (d, j, id) = (self.clone(), j.id.clone(), f.id.clone());
            tokio::spawn(async move {
                if !early {
                    let _ = d.make_room(&id).await;
                } else if let Some(v) = d.video_of(&id, &j)
                    && d.remove(&j, true).await.is_ok()
                {
                    // It's found again once it can be watched.
                    let _ = d.store.forget_video(&id, &v.id);
                    let _ = d.store.modify_follow(&id, |f| f.feed.last.retain(|l| *l != v.id));
                }
            });
        }
        Some(f.tell && !early)
    }

    fn video_of(&self, follow: &str, job: &str) -> Option<Video> {
        self.store.follow_videos(follow, usize::MAX >> 1).ok()?.into_iter().find(|v| v.job == job)
    }

    /// What the user had before is theirs to delete.
    pub(super) fn keep_followed(&self, j: &Job) {
        if let Some(v) = self.video_of(&j.options.follow, &j.id) {
            let _ = self.store.keep_video(&j.options.follow, &v.id, true);
        }
    }

    /// Whether it's a video that the user wants kept, or had before.
    pub(super) fn is_kept(&self, j: &Job) -> bool {
        !j.options.follow.is_empty() && self.video_of(&j.options.follow, &j.id).is_some_and(|v| v.kept)
    }

    /// Deletes the oldest videos of one that are more than it's to keep:
    /// only those that godl downloaded for it, and that are still where it
    /// put them and in its list.
    async fn make_room(self: &Arc<Self>, id: &str) -> Result<()> {
        let f = self.store.follow(id)?;
        if f.keep <= 0 {
            return Ok(());
        }
        let videos = self.store.follow_videos(id, usize::MAX >> 1)?;
        let its = |v: &Video| self.store.job(&v.job).ok().filter(|j| j.status.finished() && j.options.follow == id);
        let there: Vec<Job> = videos.iter().filter(|v| !v.kept && !v.job.is_empty()).filter_map(its).collect();
        let old = there.get(f.keep as usize..).unwrap_or_default();
        if old.is_empty() {
            return Ok(());
        }
        let all = self.store.jobs()?;
        for j in old {
            let paths: HashSet<_> = files_of(j).into_iter().collect();
            let shared = all.iter().any(|o| o.id != j.id && files_of(o).iter().any(|p| paths.contains(p)));
            let moved = !disk::wait(|| paths.iter().any(|p| p.exists()));
            if !(shared || moved || being_watched(j) || super::telegram::is_to_go(j)) {
                crate::log!("{}: deleting {} to keep {}", f.name, j.name(), f.keep);
                self.remove(&j.id, true).await?;
            }
        }
        Ok(())
    }
}

/// Where a job's files are.
fn files_of(j: &Job) -> Vec<PathBuf> {
    match j.kind {
        JobType::Url => vec![j.output.clone().into()],
        JobType::Torrent => j.resolved_paths.iter().map(|p| Path::new(&j.output).join(p)).collect(),
        _ => j.resolved_paths.iter().map(PathBuf::from).collect(),
    }
}

/// What to know of a channel's feed once its page was read, `seen` being
/// what the feed had just before.
fn after(f: &Follow, l: &Listing, seen: Option<(Feed, Vec<Item>)>) -> Feed {
    let mut feed = Feed { full: now(), ..f.feed.clone() };
    if feed.link.is_empty() {
        feed.link.clone_from(&l.feed);
    }
    if let Some((new, items)) = seen {
        let there: HashSet<&String> = l.videos.iter().map(|v| &v.id).collect();
        // Shorts and the like never are on that page, but others come late.
        let left_out = |i: &Item| !l.later.contains(&i.id) && i.published < now() - SOON;
        feed.last = items.into_iter().filter(|i| there.contains(&i.id) || left_out(i)).map(|i| i.id).collect();
        (feed.tag, feed.modified) = (new.tag, new.modified);
    }
    feed
}

/// Left half-way, or opened and still in use a moment ago: the player says
/// how far it is every few seconds.
pub(super) fn being_watched(j: &Job) -> bool {
    !j.options.watched.is_empty() || (!j.options.fresh && now() - j.updated_at.timestamp() < 15 * 60)
}

async fn picture(l: &Listing) -> String {
    let Ok(near) = Url::parse(&l.link) else { return String::new() };
    // It's shown small, and YouTube has them in any size.
    let url = l.picture.replace("=s900-", "=s176-");
    if url.is_empty() { url } else { fetch_picture(&url, &near).await.unwrap_or_default() }
}

type This = State<Arc<Daemon>>;

/// What the page asks for.
pub(super) fn routes<S>(d: Arc<Daemon>) -> Router<S> {
    Router::new()
        .route("/api/follows", get(async |State(d): This| answer(&d, Ask::List).await).post(add))
        .route("/api/follows/do", post(async |State(d): This, Input(ask): Input<Ask>| answer(&d, ask).await))
        .route("/api/follows/{id}/picture", get(show_picture))
        .with_state(d)
}

async fn answer(d: &Arc<Daemon>, ask: Ask) -> Reply {
    let r = d.handle(Request { follow: Some(ask), ..Request::new(Cmd::Follow) }).await;
    if r.ok { Ok(json(r.follows)) } else { Err(anyhow!("{}", r.error)).or_status(StatusCode::BAD_REQUEST) }
}

/// The form for a video, as far as it says how to follow.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Form {
    #[serde(flatten)]
    form: super::webapi::AddForm,
    auto: Option<bool>,
    keep: i64,
    tell: Option<bool>,
    with: String,
    without: String,
}

async fn add(State(d): This, Input(f): Input<Form>) -> Reply {
    let output = f.form.output.trim().to_string();
    let form = super::webapi::AddForm { kind: "social".into(), ..f.form };
    let reqs = d.requests(form).await.or_status(StatusCode::BAD_REQUEST)?;
    let Some(r) = reqs.into_iter().next() else { return Err(anyhow!("paste a link")).or_status(StatusCode::BAD_REQUEST) };
    let output = if output.is_empty() { output } else { r.output };
    let (auto, tell) = (f.auto, f.tell.unwrap_or(true));
    let add =
        Add { link: r.source, auto, format: r.format, keep: f.keep, tell, output, options: r.options, with: f.with, without: f.without };
    answer(&d, Ask::Add(Box::new(add))).await
}

async fn show_picture(State(d): This, extract::Path(id): extract::Path<String>) -> Reply {
    let f = d.store.follow(&id).or_status(StatusCode::NOT_FOUND)?;
    let data = || {
        let (kind, data) = f.picture.strip_prefix("data:")?.split_once(";base64,")?;
        Some((kind.to_string(), BASE64_STANDARD.decode(data).ok()?))
    };
    let (kind, data) = data().context("it has none").or_status(StatusCode::NOT_FOUND)?;
    Ok(([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "private, max-age=86400".into())], data).into_response())
}

#[cfg(all(test, unix))]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt, sync::atomic::AtomicBool};

    use super::{
        super::tests::{Rig, body, rig, stuck_server},
        *,
    };
    use crate::store::Settings;

    /// Stands in for yt-dlp: a channel's videos are the lines of a file.
    const CHANNEL: &str = r#"#!/bin/sh
dir=${0%/*}
for link; do :; done
echo "$*" >>"$dir/asked"
if [ -e "$dir/down" ]; then echo 'ERROR: [site] K: The site is down; please report this issue on x' >&2; exit 1; fi
if [ -e "$dir/bot" ]; then echo 'ERROR: [youtube:tab] K: Sign in to confirm you’re not a bot. Use --cookies' >&2; exit 1; fi
most=$(echo "$*" | sed -n 's/.*-I :\([0-9]*\) .*/\1/p')
printf '{"title": "K", "channel": "Kitchen Diaries", "entries": ['
sep=
while read -r id rest; do
    printf '%s{"id": "%s", "url": "https://x.example/%s", "title": "Video %s" %s}' "$sep" "$id" "$id" "$id" "$rest"
    sep=,
done <<END
$(head -n "$most" "$dir/videos")
END
echo ']}'
"#;

    struct Channel {
        rig: Rig,
        /// Holds the only place there is, so that nothing else starts.
        _busy: crate::testutil::Server,
        go: Arc<AtomicBool>,
    }

    impl Drop for Channel {
        fn drop(&mut self) {
            self.rig.stop.cancel();
            self.go.store(true, Relaxed);
        }
    }

    impl std::ops::Deref for Channel {
        type Target = Rig;
        fn deref(&self) -> &Rig {
            &self.rig
        }
    }

    impl Channel {
        async fn new() -> Self {
            let rig = rig().await;
            let exe = rig.dir.path().join("yt-dlp");
            fs::write(&exe, CHANNEL).unwrap();
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
            rig.follower.exe.set(exe).unwrap();
            rig.set(|s| s.max_concurrent = 1);
            let go = Arc::new(AtomicBool::new(false));
            let busy = stuck_server(go.clone(), body(9)).await;
            let first = Request { source: busy.url("/a"), output: rig.out("a").display().to_string(), ..Request::new(Cmd::AddUrl) };
            assert!(rig.handle(first).await.ok);
            Self { rig, _busy: busy, go }
        }

        fn has(&self, videos: &str) {
            fs::write(self.dir.path().join("videos"), videos.replace(' ', "\n") + "\n").unwrap();
        }

        async fn start(&self, f: impl FnOnce(&mut Add)) -> View {
            let output = self.out("").display().to_string();
            let mut add = Add { link: "http://localhost:9/playlist/K".into(), output, ..Default::default() };
            f(&mut add);
            self.follow(Ask::Add(Box::new(add))).await.unwrap().remove(0)
        }

        async fn check(&self, id: &str) -> View {
            self.follow(Ask::Check { id: id.into() }).await.unwrap().remove(0)
        }

        async fn change(&self, id: &str, to: Change) -> View {
            self.follow(Ask::Change { id: id.into(), to }).await.unwrap().remove(0)
        }

        /// The videos that are waiting to be downloaded, oldest first.
        fn queued(&self) -> Vec<String> {
            let jobs = self.store.queued_jobs().unwrap();
            jobs.iter().map(|j| j.source.rsplit('/').next().unwrap().to_string()).collect()
        }

        /// Has a video's download come to its end.
        fn arrives(&self, video: &str) -> Job {
            let all = self.store.jobs().unwrap();
            let j = all.into_iter().find(|j| j.source.ends_with(&format!("/{video}")) && !j.options.follow.is_empty()).unwrap();
            let path = self.out(&format!("{video}.mp4"));
            fs::write(&path, video).unwrap();
            let done = |j: &mut Job| {
                j.status = JobStatus::Completed;
                j.options.fresh = true;
                j.resolved_paths = vec![path.display().to_string()];
            };
            self.store.modify_job(&j.id, done).unwrap()
        }

        fn files(&self) -> String {
            ('1'..='6').filter(|v| self.out(&format!("{v}.mp4")).exists()).collect()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn new_videos_are_downloaded_and_older_ones_left_alone() {
        let c = Channel::new().await;
        c.has("2 1");
        let f = c.start(|a| (a.format, a.options.cookies_from_browser) = ("-S res:720".into(), "firefox".into())).await;
        assert_eq!((f.new, f.videos.len(), f.quality.as_str(), f.auto), (0, 0, "720p", true));
        assert!(c.queued().is_empty(), "from before it was followed");
        let again = c.follow(Ask::Add(Box::new(Add { link: f.link.clone(), ..Default::default() }))).await;
        assert!(again.unwrap_err().to_string().contains("already"));

        fs::write(c.dir.path().join("videos"), "5 , \"live_status\": \"is_upcoming\"\n4\n3\n2\n1\n").unwrap();
        let mark = c.follower.mark();
        let v = c.check(&f.id).await;
        assert_eq!((v.new, c.queued()), (2, vec!["3".to_string(), "4".into()]), "the oldest first");
        assert_ne!(c.follower.mark(), mark);
        let j = &c.store.queued_jobs().unwrap()[0];
        assert_eq!((j.format.as_str(), j.options.from.as_str(), j.name().as_str()), ("-S res:720", "K", "Video 3"));
        assert_eq!((j.options.cookies_from_browser.as_str(), j.options.single), ("firefox", true));
        assert_eq!(j.output, c.out("").display().to_string().trim_end_matches('/'));

        // The premiere can be watched now. Nothing comes twice, not even
        // what was taken off the list.
        c.remove(&j.id, false).await.unwrap();
        c.has("5 4 3 2 1");
        assert_eq!((c.check(&f.id).await.new, c.queued()), (2, vec!["4".to_string(), "5".into()]));
        let j = c.arrives("4");
        c.seen(&j.id).unwrap();
        let v = c.follow(Ask::List).await.unwrap().remove(0);
        assert_eq!(
            v.videos.iter().map(|v| (v.id.as_str(), v.new, v.job.is_empty())).collect::<Vec<_>>(),
            [("5", true, false), ("4", false, false), ("3", false, true)]
        );
        let gone = c.follow(Ask::Remove { id: f.id.clone() }).await.unwrap();
        assert_eq!((gone[0].name.as_str(), c.files().as_str(), c.store.follows().unwrap().len()), ("K", "4", 0));
        assert!(c.follow(Ask::Check { id: f.id }).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_listed_until_asked_for() {
        let c = Channel::new().await;
        c.has("1");
        let f = c.start(|a| a.auto = Some(false)).await;
        c.has("3 2 1");
        assert_eq!((c.check(&f.id).await.new, c.queued().len()), (2, 0));
        let v = c.follow(Ask::Download { id: f.id.clone(), video: "2".into() }).await.unwrap().remove(0);
        assert_eq!((v.new, c.queued()), (2, vec!["2".to_string()]));
        c.follow(Ask::Download { id: f.id.clone(), video: "2".into() }).await.unwrap();
        assert_eq!(c.queued().len(), 1, "twice");
        assert_eq!(c.follow(Ask::Seen { id: f.id.clone() }).await.unwrap()[0].new, 0);
        assert!(c.follow(Ask::Download { id: f.id, video: "1".into() }).await.is_ok(), "one from before");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_setting_is_for_all_until_one_is_changed() {
        let c = Channel::new().await;
        c.has("1");
        let f = c.start(|_| ()).await;
        let auto = async |on| c.apply_settings(Settings { follow_auto: on, ..c.settings() }).await.unwrap();
        let is = || c.store.follow(&f.id).unwrap().auto;
        assert!(is());
        let feed = Follow { id: "p".into(), auto: true, feed: Feed { rss: true, ..Default::default() }, ..Default::default() };
        c.store.save_follow(&feed).unwrap();
        auto(false).await;
        assert!(!is() && c.store.follow("p").unwrap().auto, "a podcast is set by itself");
        c.has("3 2 1");
        assert_eq!((c.check(&f.id).await.new, c.queued().len()), (2, 0));
        // All of them at once, and no one twice.
        for _ in 0..2 {
            c.follow(Ask::Download { id: f.id.clone(), video: String::new() }).await.unwrap();
            assert_eq!(c.queued(), ["2", "3"]);
        }
        c.change(&f.id, Change { auto: Some(true), ..Default::default() }).await;
        c.apply_settings(Settings { follow_hours: 5, ..c.settings() }).await.unwrap();
        assert!(is(), "another setting leaves it");
        c.store.delete_follow(&f.id).unwrap();
        assert!(!c.start(|_| ()).await.auto, "as the settings have it");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn makes_room_by_deleting_only_its_own() {
        let c = Channel::new().await;
        c.has("0");
        let f = c.start(|_| ()).await;
        c.has("6 5 4 3 2 1 0");
        c.check(&f.id).await;
        let jobs: Vec<Job> = ["1", "2", "3", "4", "5", "6"].iter().map(|v| c.arrives(v)).collect();
        // Another download has the first's file, the second is half
        // watched, and the third is to be kept.
        let mut other = Job::new("other".into(), JobType::Social, "https://x.example/1".into(), "/o".into());
        other.resolved_paths = jobs[0].resolved_paths.clone();
        other.status = JobStatus::Paused;
        c.store.create_job(&mut other).unwrap();
        c.store.modify_job(&jobs[1].id, |j| j.options.leave("2.mp4", 600.0, 1500.0)).unwrap();
        c.follow(Ask::Keep { id: f.id.clone(), video: "3".into(), on: true }).await.unwrap();
        c.change(&f.id, Change { keep: Some(1), ..Default::default() }).await;
        assert_eq!(c.files(), "1236", "4 and 5 went");
        assert!(c.store.job(&jobs[4].id).is_err() && c.store.job(&jobs[1].id).is_ok());

        // Watched to its end just now, and a while ago.
        c.store.modify_job(&jobs[1].id, |j| (j.options.watched, j.options.fresh) = (vec![], false)).unwrap();
        c.check(&f.id).await;
        assert_eq!(c.files(), "1236");
        c.store.exec("UPDATE jobs SET updated_at = updated_at - 3600");
        c.follow(Ask::Keep { id: f.id.clone(), video: "3".into(), on: false }).await.unwrap();
        fs::rename(c.out("3.mp4"), c.out("mine.mp4")).unwrap();
        c.check(&f.id).await;
        assert_eq!((c.files().as_str(), c.out("mine.mp4").exists()), ("16", true));

        // Only what's to be kept is downloaded at all.
        c.has("9 8 7 6 5 4 3 2 1 0");
        c.follow(Ask::Seen { id: f.id.clone() }).await.unwrap();
        assert_eq!((c.check(&f.id).await.new, c.queued()), (1, vec!["9".to_string()]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn looks_when_its_time_and_less_often_when_it_fails() {
        let c = Channel::new().await;
        c.has("1");
        let f = c.start(|_| ()).await;
        let asked = || fs::read_to_string(c.dir.path().join("asked")).unwrap().lines().count();
        let before = asked();
        assert!((now() + HOUR - 5..=now() + HOUR * 11 / 10).contains(&f.due), "{}", f.due - now());
        c.follow_now().await;
        assert_eq!(asked(), before, "too soon");

        fs::write(c.dir.path().join("down"), "").unwrap();
        let due = |at: i64| drop(c.store.modify_follow(&f.id, |f| f.due = at).unwrap());
        due(now() - 1);
        c.follow_now().await;
        let v = c.follow(Ask::List).await.unwrap().remove(0);
        assert_eq!((asked(), v.error.as_str()), (before + 1, "The site is down"));
        assert!(v.due - now() <= HOUR / 2, "{}", v.due - now());
        due(now() + 400 * 24 * HOUR);
        fs::remove_file(c.dir.path().join("down")).unwrap();
        c.follow_now().await;
        assert_eq!((asked(), c.follow(Ask::List).await.unwrap()[0].error.as_str()), (before + 2, ""), "the clock was wrong");

        for (every, most) in [(HOUR, RARELY), (24 * HOUR, 24 * HOUR)] {
            let waits: Vec<i64> = (1..9).map(|n| next(0, n, every)).collect();
            assert!(waits[0] >= HOUR / 4 && waits[1] > waits[0] && waits[7] >= most, "{waits:?}");
            assert!(*waits.iter().max().unwrap() <= most * 11 / 10, "{waits:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_site_that_refuses_is_left_alone() {
        let c = Channel::new().await;
        c.has("1");
        let one = c.start(|_| ()).await;
        let two = c.start(|a| a.link = "http://localhost:9/playlist/L".into()).await;
        let other = c.start(|a| a.link = "http://other.localhost:9/playlist/M".into()).await;
        let asked = || fs::read_to_string(c.dir.path().join("asked")).unwrap().lines().count();
        let (before, bot) = (asked(), c.dir.path().join("bot"));
        let due = || {
            for f in c.store.follows().unwrap() {
                c.store.modify_follow(&f.id, |f| f.due = now() - 1).unwrap();
            }
        };
        fs::write(&bot, "").unwrap();
        c.follow_now().await;
        due();
        c.follow_now().await;
        assert_eq!(asked(), before + 2, "one for each site");
        for id in [&one.id, &two.id, &other.id] {
            let f = c.store.follow(id).unwrap();
            assert!(f.error.contains(" took godl for a bot. Next try ") && f.fails == 0, "{f:?}");
            assert!((880..=901).contains(&(f.due - now())), "{}", f.due - now());
        }
        // Nor is it asked for all of them when that's done by hand.
        c.follow(Ask::Check { id: String::new() }).await.unwrap();
        assert_eq!(asked(), before + 4);
        // One that's asked for by itself always is.
        fs::remove_file(&bot).unwrap();
        assert_eq!(c.check(&two.id).await.error, "");
        // A browser's sign-in is used at once, and for all that waited.
        c.apply_settings(Settings { sign_in_with: "safari".into(), ..c.settings() }).await.unwrap();
        c.follow_now().await;
        assert!(c.store.follows().unwrap().iter().all(|f| f.error.is_empty()));
        let all = fs::read_to_string(c.dir.path().join("asked")).unwrap();
        assert!(all.lines().last().unwrap().contains("--cookies-from-browser safari"), "{all}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn another_setting_reaches_those_already_planned() {
        let c = Channel::new().await;
        c.has("1");
        let f = c.start(|_| ()).await;
        let set = |due: i64, fails: i64| drop(c.store.modify_follow(&f.id, |f| (f.due, f.fails) = (due, fails)).unwrap());
        let wait = || {
            let f = c.store.follow(&f.id).unwrap();
            f.due - f.checked
        };
        // As godl planned it when it looked every four hours.
        set(f.checked + 4 * HOUR + 60, 0);
        c.follower.planned.store(0, Relaxed);
        c.next_follow(0).unwrap();
        assert!((HOUR..=HOUR * 11 / 10).contains(&wait()), "{}", wait());
        let was = wait();
        c.follower.planned.store(0, Relaxed);
        c.next_follow(0).unwrap();
        assert_eq!(wait(), was, "started again, it stays as it is");

        let hours = async |n| c.apply_settings(Settings { follow_hours: n, ..c.settings() }).await;
        hours(24).await.unwrap();
        assert!((24 * HOUR..=27 * HOUR).contains(&wait()), "{}", wait());
        assert_eq!(c.next_follow(0).unwrap(), Some((f.id.clone(), false)));
        hours(2).await.unwrap();
        assert!((2 * HOUR..=2 * HOUR + HOUR / 5).contains(&wait()), "{}", wait());
        for bad in [0, 25] {
            hours(bad).await.unwrap_err();
        }
        // One that fails is still tried again soon.
        set(f.checked + HOUR / 4, 1);
        hours(24).await.unwrap();
        assert_eq!(wait(), HOUR / 4);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_premiere_is_found_again_later() {
        let c = Channel::new().await;
        c.has("1");
        let f = c.start(|_| ()).await;
        c.has("2 1");
        c.check(&f.id).await;
        let id = c.store.queued_jobs().unwrap()[0].id.clone();
        let j = c
            .store
            .modify_job(&id, |j| (j.status, j.error_msg) = (JobStatus::Failed, "yt-dlp: [youtube] 2: Premieres in 3 hours".into()))
            .unwrap();
        assert_eq!(c.followed(&j), Some(false));
        for _ in 0..400 {
            if c.store.known_videos(&f.id).unwrap().len() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(c.queued().is_empty());
        c.check(&f.id).await;
        assert_eq!(c.queued(), ["2"]);
    }

    /// Those that wait go to the new folder; one that's begun stays.
    #[tokio::test(flavor = "multi_thread")]
    async fn its_videos_can_go_elsewhere() {
        let c = Channel::new().await;
        c.has("1");
        let f = c.start(|a| a.output.clear()).await;
        assert_eq!(f.output, "");
        c.has("3 2 1");
        c.check(&f.id).await;
        let all = || c.store.queued_jobs().unwrap();
        let usual = crate::paths::to_string(&c.dir.path().join("usual"));
        assert!(all().len() == 2 && all().iter().all(|j| j.output == usual), "{:?}", all());
        c.store.modify_job(&all()[0].id, |j| j.bytes_done = 5).unwrap();
        let new = c.out("K").display().to_string();
        let to = |dir: &str| Change { output: Some(dir.into()), ..Default::default() };
        let v = c.change(&f.id, to(&new)).await;
        assert!(v.output == new && v.auto && c.out("K").is_dir());
        assert_eq!(all().iter().map(|j| j.output.clone()).collect::<Vec<_>>(), [usual.clone(), new.clone()]);
        for bad in ["K".to_string(), c.dir.path().join("own/x").display().to_string()] {
            assert!(c.follow(Ask::Change { id: f.id.clone(), to: to(&bad) }).await.is_err(), "{bad}");
        }
        assert_eq!(c.change(&f.id, Change { keep: Some(0), ..Default::default() }).await.output, new);
        assert_eq!(c.change(&f.id, to("")).await.output, "");
        assert_eq!(all()[1].output, usual);
    }

    fn state(c: &Channel, id: &str) -> (JobStatus, bool) {
        let j = c.store.job(id).unwrap();
        (j.status, j.options.held)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn paused_it_neither_looks_nor_downloads() {
        let c = Channel::new().await;
        c.has("1");
        let f = c.start(|_| ()).await;
        let other = c.start(|a| a.link = "http://localhost:9/playlist/L".into()).await;
        c.has("4 3 2 1");
        c.check(&f.id).await;
        let jobs = c.store.queued_jobs().unwrap();
        // The user paused one, one is part way, one waits to be tried again.
        c.pause(&jobs[0].id).await.unwrap();
        let running = c.store.jobs().unwrap().into_iter().find(|j| j.status == JobStatus::Active).unwrap();
        c.store.modify_job(&running.id, |j| j.options.follow = f.id.clone()).unwrap();
        c.store.modify_job(&jobs[1].id, |j| (j.status, j.options.again) = (JobStatus::Failed, true)).unwrap();

        let v = c.follow(Ask::Pause { id: f.id.clone() }).await.unwrap();
        assert!(v.len() == 1 && now() - v[0].paused < 9, "{v:?}");
        assert_eq!(state(&c, &jobs[0].id), (JobStatus::Paused, false));
        for id in [&jobs[1].id, &jobs[2].id, &running.id] {
            assert_eq!(state(&c, id), (JobStatus::Paused, true));
        }
        // Downloads ask it too, and the other one's may begin: there's a place for them now.
        let looks = |l: &&str| l.starts_with("-J");
        let asked = || fs::read_to_string(c.dir.path().join("asked")).unwrap().lines().filter(looks).count();
        let before = asked();
        assert!(c.follow(Ask::Check { id: f.id.clone() }).await.unwrap_err().to_string().contains("is paused"));
        c.store.modify_follow(&f.id, |f| (f.due, f.error) = (now() - 9, "refused".into())).unwrap();
        c.look_again_where_refused();
        c.follow_now().await;
        assert_eq!(asked(), before);
        c.follow(Ask::Check { id: String::new() }).await.unwrap();
        assert_eq!(asked(), before + 1, "only the other one");

        // Neither a restart nor resuming everything else changes that, but
        // the one that the user had paused belongs to it from then on.
        c.store.modify_job(&running.id, |j| j.status = JobStatus::Active).unwrap();
        c.resume_interrupted();
        assert_eq!(state(&c, &running.id), (JobStatus::Paused, true));
        c.resume_all().unwrap();
        for j in &jobs {
            assert_eq!(state(&c, &j.id), (JobStatus::Paused, true));
        }
        // One that's asked for comes anyway.
        c.follow(Ask::Download { id: f.id.clone(), video: "3".into() }).await.unwrap();
        assert!(!state(&c, &jobs[1].id).1 && state(&c, &jobs[1].id).0 != JobStatus::Paused);

        c.follow(Ask::Pause { id: String::new() }).await.unwrap();
        assert!(c.follow(Ask::List).await.unwrap().iter().all(|f| f.paused > 0));
        assert!(c.follow(Ask::Pause { id: other.id.clone() }).await.unwrap().is_empty(), "it is already");
        // What's left of it stays as it is without the channel.
        c.follow(Ask::Remove { id: f.id }).await.unwrap();
        assert_eq!(state(&c, &jobs[2].id), (JobStatus::Paused, false));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn goes_on_from_where_it_was_paused() {
        let c = Channel::new().await;
        c.has("1");
        let f = c.start(|a| a.link = "http://localhost:9/@k".into()).await;
        c.has("2 1");
        c.check(&f.id).await;
        let j = c.store.queued_jobs().unwrap().remove(0);
        c.store.modify_job(&j.id, |j| j.bytes_done = 7).unwrap();
        c.follow(Ask::Pause { id: f.id.clone() }).await.unwrap();
        // More than a look usually goes back.
        let many: Vec<String> = (1..=40).rev().map(|v| v.to_string()).collect();
        c.has(&many.join(" "));
        c.follow(Ask::Resume { id: f.id.clone(), from_now: false }).await.unwrap();
        c.follow_now().await;
        let found = c.queued();
        assert_eq!((found.len(), found[0].as_str(), found[38].as_str()), (39, "2", "40"));
        let same = c.store.job(&j.id).unwrap();
        assert_eq!((same.bytes_done, same.options.held), (7, false), "it isn't begun anew");
        assert_eq!(c.store.follow(&f.id).unwrap().pause, Default::default());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn goes_on_from_now() {
        let c = Channel::new().await;
        c.has("1");
        let f = c.start(|_| ()).await;
        c.has("2 1");
        c.check(&f.id).await;
        c.follow(Ask::Pause { id: f.id.clone() }).await.unwrap();
        c.has("4 3 2 1");
        // It counts from then although the site can't be asked just now.
        fs::write(c.dir.path().join("down"), "").unwrap();
        c.follow(Ask::Resume { id: f.id.clone(), from_now: true }).await.unwrap();
        c.follow_now().await;
        fs::remove_file(c.dir.path().join("down")).unwrap();
        let v = c.check(&f.id).await;
        assert_eq!((v.error.as_str(), c.queued()), ("", vec!["2".to_string()]), "what it had begun");
        let listed: Vec<_> = v.videos.iter().map(|v| (v.id.as_str(), v.new)).collect();
        assert_eq!(listed, [("4", false), ("3", false), ("2", true)]);
        c.follow(Ask::Download { id: f.id.clone(), video: "3".into() }).await.unwrap();
        c.has("5 4 3 2 1");
        assert_eq!((c.check(&f.id).await.new, c.queued()), (2, vec!["2".to_string(), "3".into(), "5".into()]));
    }
}
