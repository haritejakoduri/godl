//! A job's life from request to removal. A running job's own task writes
//! its final state; everything here waits for that before writing more,
//! so the two never race.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use chrono::Local;

use super::{Daemon, Request, queue::Runtime, run::AllHad};
use crate::{
    canceled, disk, downloader, format, limiter, notify, paths, phone,
    refusal::Refused,
    store::{Job, JobStatus, JobType},
    summary,
};

/// Well past where more connections stop helping, and servers start
/// refusing them.
const MAX_PIECES: i64 = 64;

/// 1x, 3x, 9x, ... the first delay, up to five minutes.
pub(super) fn retry_delay(first: Duration, attempt: i64) -> Duration {
    first.saturating_mul(3u32.saturating_pow((attempt - 1).max(0) as u32)).min(Duration::from_secs(300))
}

impl Daemon {
    pub(super) fn create_job(&self, kind: JobType, req: Request) -> Result<Job> {
        if req.source.is_empty() {
            bail!("source is required");
        }
        // Empty would mean whatever directory the daemon happens to be in.
        if req.output.is_empty() {
            bail!("output is required");
        }
        // Each piece is a connection and a sidecar entry; a request
        // mustn't be able to ask for millions.
        if req.concurrency > MAX_PIECES {
            bail!("at most {MAX_PIECES} pieces at once (asked for {})", req.concurrency);
        }
        check(kind, &req.options)?;
        let limit_rate = match req.limit_rate {
            0 => limiter::parse_rate(&self.settings.read().unwrap().default_rate_limit).unwrap_or(0),
            n => n,
        };
        let mut j = Job {
            format: req.format,
            concurrency: req.concurrency.max(1),
            limit_rate,
            sha256: req.sha256,
            options: req.options,
            ..Job::new(self.store.new_id()?, kind, req.source, req.output)
        };
        // Of a list, what's here or was here isn't wanted twice.
        j.options.only_new |= kind == JobType::Social && super::pace::is_list(&j);
        self.sort(&mut j, &self.settings());
        self.store.create_job(&mut j)?;
        // Whoever minds the time may be asleep for longer than that.
        if j.options.start_at > 0 {
            self.look_at_held();
        }
        Ok(j)
    }

    /// Stores how a job that ran came out, and what follows from it.
    pub(super) fn finish(self: &Arc<Self>, j: &Job, rt: &Runtime, result: Result<()>) {
        if self.stop.is_cancelled() {
            return; // left as running, for the next daemon to resume
        }
        self.save_usage();
        let settings = self.settings();
        let mut retry = None;
        let stopped = |e: &anyhow::Error| canceled::is_canceled(e) || rt.cancel.is_cancelled();
        let away = result.as_ref().err().filter(|e| !stopped(e) && !rt.elsewhere).and_then(|e| self.lost_drive(&j.id, e)).is_some();
        let refused = result.as_ref().err().and_then(|e| Self::refusal(j, e));
        let stored = self.store.modify_job(&j.id, |job| {
            let l = rt.live.lock().unwrap();
            job.bytes_done = l.done;
            if l.total > 0 {
                job.bytes_total = l.total;
            }
            if job.kind == JobType::Url {
                job.resume_offset = l.done;
            }
            job.error_msg.clear();
            let unpacked = std::mem::take(&mut job.options.unpacking);
            job.options.again = false;
            match &result {
                Ok(()) => {
                    job.options.held = false;
                    job.status = JobStatus::Completed;
                    job.retry_count = 0;
                    job.options.only_missing = false;
                    job.options.fresh = !rt.elsewhere;
                    job.options.ended = Local::now().timestamp();
                    // After a restart only the unpacking was still to do.
                    let before = if unpacked { job.options.files } else { 0 };
                    job.options.files = l.count().max(before);
                }
                Err(e) if stopped(e) => {
                    let again = rt.again.load(Ordering::SeqCst);
                    job.status = if again { JobStatus::Queued } else { JobStatus::Paused };
                    job.options.now &= again;
                }
                // It goes on once its drive is back.
                Err(_) if away => {
                    job.status = JobStatus::Queued;
                    job.options.unpacking = unpacked;
                }
                Err(e) => {
                    job.status = JobStatus::Failed;
                    job.error_msg = format!("{e:#}");
                    if let Some(refused) = refused {
                        // Not after some seconds, and as often as it takes. To
                        // one that needs an account, nothing changes by waiting.
                        job.options.again = settings.auto_retry && refused == Refused::Bot;
                    } else if settings.auto_retry && !e.is::<AllHad>() && job.retry_count < settings.auto_retry_max_attempts {
                        job.retry_count += 1;
                        let delay = retry_delay(self.timing.retry, job.retry_count);
                        job.error_msg += &format!(
                            " (auto-retry {}/{} in {})",
                            job.retry_count,
                            settings.auto_retry_max_attempts,
                            format::duration(delay)
                        );
                        retry = Some(delay);
                    }
                }
            }
        });
        let bot = refused == Some(Refused::Bot) && stored.as_ref().is_ok_and(|j| j.status == JobStatus::Failed);
        let news = bot && self.site_refused(&j.source, &j.id);
        if !bot {
            self.site_let_go(stored.as_ref().unwrap_or(j));
        }
        let Ok(job) = stored else { return };
        self.remember(&job);
        if job.status == JobStatus::Completed {
            self.library.changed();
            self.send_new(&job);
        }
        if job.options.again {
            self.try_later();
        }
        let tell = self.followed(&job).unwrap_or(settings.notify_on_complete);
        let here = job.status == JobStatus::Completed;
        // One that's tried again by itself is no news yet, but that its site
        // refuses is: there's something to do about it.
        let over = here || (job.status == JobStatus::Failed && retry.is_none() && (news || !job.options.again));
        if over && paths::on_phone() {
            let mut files = vec![];
            if here {
                disk::wait(|| super::files::roots(&job).iter().for_each(|r| super::files::walk(r, &mut files)));
            }
            phone::ended(&job, &files, tell);
        } else if over && tell {
            let (title, mut text) = if here { summary::is_here(&job) } else { summary::isnt_here(&job) };
            if !here {
                text += if job.options.again { ". It’s tried again later." } else { ". Open godl to try again." };
            }
            tokio::spawn(async move { notify::send(&title, &text).await });
        }
        if let Some(delay) = retry {
            let (d, id, at) = (self.clone(), job.id.clone(), Instant::now() + delay);
            self.retrying.lock().unwrap().insert(id.clone(), at);
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                // Anything may have happened to it since, such as failing
                // again, after which there's another wait.
                let due = {
                    let mut waiting = d.retrying.lock().unwrap();
                    waiting.get(&id) == Some(&at) && waiting.remove(&id).is_some()
                };
                if due && d.store.job(&id).is_ok_and(|j| j.status == JobStatus::Failed) && d.store.modify_job(&id, start_over).is_ok() {
                    d.start_queued();
                }
            });
        }
        if job.status == JobStatus::Completed && job.kind == JobType::Torrent && job.options.seeds() {
            self.start_seeding(&job);
        }
    }

    pub(super) async fn pause(&self, id: &str) -> Result<Job> {
        let job = self.job(id)?;
        match job.status {
            // Its download is done; this only ends the upload.
            JobStatus::Seeding => {
                self.stop_seeding(id).await;
            }
            JobStatus::Active | JobStatus::Queued => {
                let running = {
                    // Or it could be started while it's being marked.
                    let _none_starts = self.starting.lock().unwrap();
                    let running = self.runtime(id);
                    if running.is_none() {
                        self.store.modify_job(id, |j| {
                            // It may have finished this very moment.
                            if matches!(j.status, JobStatus::Active | JobStatus::Queued) {
                                j.status = JobStatus::Paused;
                                (j.options.now, j.options.start_at) = (false, 0);
                            }
                        })?;
                    }
                    running
                };
                if let Some(rt) = running {
                    rt.stop().await;
                }
            }
            s => bail!("job {id} is {s}, not active"),
        }
        self.job(id)
    }

    /// Pauses everything that's downloading, waiting to, or about to be
    /// tried again. What waits goes first, or it'd take the place of what
    /// stops.
    pub(super) async fn pause_all(&self) -> Result<()> {
        {
            let _none_starts = self.starting.lock().unwrap();
            self.store.move_all(JobStatus::Queued, JobStatus::Paused)?;
            let retrying = std::mem::take(&mut *self.retrying.lock().unwrap());
            let again = self.store.jobs()?.into_iter().filter(|j| j.options.again).map(|j| j.id);
            for id in retrying.into_keys().chain(again) {
                // One that was removed is no reason to stop here.
                let _ = self.store.modify_job(&id, |j| {
                    if j.status == JobStatus::Failed {
                        j.status = JobStatus::Paused;
                        j.error_msg.clear();
                    }
                });
            }
        }
        let running: Vec<_> = self.running.lock().unwrap().values().cloned().collect();
        futures_util::future::join_all(running.iter().map(|rt| rt.stop())).await;
        Ok(())
    }

    /// Has everything that's paused go on, except what belongs to a channel
    /// that is: that goes on along with it. Answers with what there's to say
    /// of those.
    pub(super) fn resume_all(self: &Arc<Self>) -> Result<String> {
        let follows = self.paused_follows()?;
        let mut left = 0;
        if follows.is_empty() {
            self.store.move_all(JobStatus::Paused, JobStatus::Queued)?;
        } else {
            for j in self.store.jobs()?.iter().filter(|j| j.status == JobStatus::Paused) {
                left += i32::from(follows.contains(&j.options.follow));
                self.store.modify_job(&j.id, |j| {
                    j.options.held = follows.contains(&j.options.follow);
                    if !j.options.held && j.status == JobStatus::Paused {
                        j.status = JobStatus::Queued;
                        j.error_msg.clear();
                    }
                })?;
            }
        }
        self.start_queued();
        Ok(match left {
            0 => String::new(),
            1 => "One download stays paused, as its channel is".into(),
            n => format!("{n} downloads stay paused, as their channels are"),
        })
    }

    /// Notes that the user has opened what a job downloaded.
    pub(super) fn seen(&self, id: &str) -> Result<Job> {
        let job = self.job(id)?;
        self.follower.changed();
        if job.options.fresh { self.store.modify_job(id, |j| j.options.fresh = false) } else { Ok(job) }
    }

    /// The same of all there are at once.
    pub(super) fn seen_all(&self) -> Result<usize> {
        self.follower.changed();
        self.store.seen_all()
    }

    pub(super) fn resume(self: &Arc<Self>, id: &str) -> Result<Job> {
        let job = self.job(id)?;
        match job.status {
            JobStatus::Paused | JobStatus::Failed => {
                self.ask_at_once(&job);
                self.store.modify_job(id, |j| {
                    (j.status, j.options.held) = (JobStatus::Queued, false);
                    j.error_msg.clear();
                })?;
                self.start_queued();
            }
            // Asked for by itself, one that waits needn't any longer.
            JobStatus::Queued => self.start_now(id),
            other => bail!("job {id} is {other}, cannot resume"),
        }
        self.job(id)
    }

    pub(super) async fn retry(self: &Arc<Self>, id: &str) -> Result<Job> {
        self.job(id)?;
        self.stop_seeding(id).await;
        let job = self.job(id)?;
        if matches!(job.status, JobStatus::Active | JobStatus::Queued) {
            bail!("job {id} is already {}", job.status);
        }
        if job.options.channel != 0 && job.status == JobStatus::Completed {
            bail!("what was recorded can’t be recorded again");
        }
        // In case what went wrong was TorBox's copy. Waited for, or it
        // could take the copy about to be added with it.
        let forgotten = match self.forget_torbox(&job) {
            Some(forget) => forget.await,
            None => false,
        };
        // What's here, or was all had before, is downloaded again.
        if job.status == JobStatus::Completed || (job.options.only_new && job.resolved_paths.is_empty()) {
            self.forget_archive(id);
        }
        self.store.modify_job(id, |j| {
            j.options.only_new &= j.status != JobStatus::Completed && !j.resolved_paths.is_empty();
            start_over(j);
            // If it's still there, it goes on with that one.
            if forgotten {
                (j.options.torbox_id, j.options.torbox_own) = (0, false);
            }
            j.options.now = false;
            j.retry_count = 0;
        })?;
        self.store.unwatch(id)?;
        self.ask_at_once(&job);
        self.start_queued();
        self.job(id)
    }

    /// Ends whatever a job is doing, for good.
    pub(super) async fn halt(&self, id: &str) {
        self.stop_seeding(id).await;
        if let Some(rt) = self.runtime(id) {
            rt.stop().await;
        }
    }

    pub(super) async fn cancel(&self, id: &str) -> Result<Job> {
        // Canceling a finished torrent's upload leaves it completed.
        let was = self.job(id)?.status;
        self.halt(id).await;
        // Nor does stopping one from being unpacked undo that it's here.
        let here = was == JobStatus::Active && self.job(id)?.status == JobStatus::Completed;
        if was != JobStatus::Seeding && !here {
            self.store.update_status(id, JobStatus::Canceled, "")?;
        }
        self.job(id)
    }

    /// Takes a job off the list, and with `purge` its files off the disk.
    /// Answers with the job as it was.
    pub(super) async fn remove(&self, id: &str, purge: bool) -> Result<Job> {
        self.remove_if(id, purge, true, false).await
    }

    /// The same, but unless the user is `sure` nothing's deleted for good
    /// that they could want back.
    pub(super) async fn remove_if(&self, id: &str, purge: bool, sure: bool, from_torbox: bool) -> Result<Job> {
        self.job(id)?;
        self.halt(id).await;
        let waited = self.let_telegram_go(id).await;
        let job = self.job(id)?;
        if purge && let Err(e) = disk::wait(|| self.put_away(&job, sure)) {
            // It stays, and is to be sent like before.
            if waited.is_some() {
                self.store.modify_job(id, |j| j.options.telegram = waited)?;
                self.telegram.look();
            }
            return Err(e);
        }
        // Only now: the user may have been asked about the files, and said no.
        let job = if from_torbox { self.delete_from_torbox(&job).await? } else { job };
        if let Some(forget) = self.forget_torbox(&job) {
            tokio::spawn(forget);
        }
        self.store.delete_job(id)?;
        self.forget_archive(id);
        for list in [self.listed(id), self.listed(&format!("{id}.missing")), self.kept_songs(id)] {
            let _ = fs::remove_file(list);
        }
        self.follower.changed();
        self.library.changed();
        self.look_at_room();
        self.look_at_held();
        Ok(job)
    }
}

/// What's asked of a video or a post may make no sense.
fn check(kind: JobType, o: &crate::store::JobOptions) -> Result<()> {
    if (o.part.is_some() || o.pictures) && kind != JobType::Social {
        bail!("only a video has parts, and only a post pictures");
    }
    if let Some([from, to]) = o.part
        && !(from >= 0.0 && to > from && to < 1e6)
    {
        bail!("the end has to come after the start");
    }
    if o.chosen.len() > 1000 || o.chosen.contains(&0) {
        bail!("pictures are counted from 1");
    }
    Ok(())
}

/// Sets a job back to the start, partial files included: they could be
/// what was wrong with it.
pub(super) fn start_over(job: &mut Job) {
    job.bytes_done = 0;
    job.resume_offset = 0;
    (job.options.fresh, job.options.ended) = (false, 0);
    job.options.watched.clear();
    job.options.sponsor_parts.clear();
    (job.options.again, job.options.held, job.options.turn) = (false, false, 0);
    job.error_msg.clear();
    job.status = JobStatus::Queued;
    if matches!(job.kind, JobType::Url | JobType::WebDav) {
        disk::wait(|| delete_files(job));
    } else {
        disk::wait(|| delete_unpacked(job));
    }
    job.options.unpacking = false;
    job.options.unpacked.clear();
    job.options.note.clear();
    job.options.telegram = None;
    job.options.missing.clear();
    job.options.only_missing = false;
    if job.kind == JobType::WebDav {
        job.resolved_paths.clear();
        job.options.begun.clear();
    }
}

/// Deletes what a job wrote. Files already gone are fine.
pub(super) fn delete_files(job: &Job) {
    delete_unpacked(job);
    match job.kind {
        JobType::Url => {
            delete(Path::new(&job.output));
            delete(&downloader::sidecar_path(Path::new(&job.output)));
            if job.options.channel != 0 {
                delete(&super::tv::unfinished(job));
            }
        }
        // The output directory is shared; only what the torrent added to
        // it may go. Nothing recorded means it never got that far.
        JobType::Torrent => {
            for name in job.resolved_paths.iter().filter(|n| Path::new(n).file_name().is_some_and(|f| f == n.as_str())) {
                let p = Path::new(&job.output).join(name);
                if p.is_dir() {
                    let _ = fs::remove_dir_all(&p);
                } else {
                    delete(&p);
                }
                delete(&paths::with_suffix(&p, ".part"));
            }
        }
        JobType::Social | JobType::WebDav => {
            for p in job.resolved_paths.iter().chain(&job.options.begun).map(Path::new) {
                delete(p);
                if job.kind == JobType::Social {
                    unfinished(p).iter().for_each(|p| delete(p));
                }
            }
            super::songs::deleted(job);
        }
    }
}

/// Deletes the folders that a job's archives were unpacked into. They were
/// new then, so all that's in them came with it.
fn delete_unpacked(job: &Job) {
    for dir in &job.options.unpacked {
        let _ = fs::remove_dir_all(dir);
    }
}

/// Windows doesn't delete what's still open, which it is for a moment after
/// the program that wrote it was ended.
fn delete(file: &Path) {
    const IN_USE: i32 = 32;
    for _ in 0..20 {
        match fs::remove_file(file) {
            Err(e) if cfg!(windows) && e.raw_os_error() == Some(IN_USE) => std::thread::sleep(Duration::from_millis(50)),
            _ => return,
        }
    }
}

/// What yt-dlp has of "a.mp4" before that's there: "a.mp4.part",
/// "a.mp4.part-Frag7" and "a.mp4.ytdl", and "a.temp.mp4" while ffmpeg
/// writes it.
fn unfinished(file: &Path) -> Vec<PathBuf> {
    let Some((dir, name)) = file.parent().zip(file.file_name().and_then(|n| n.to_str())) else { return vec![] };
    let temp = name.rsplit_once('.').map(|(stem, ext)| format!("{stem}.temp.{ext}"));
    let its = |n: &str| Some(n) == temp.as_deref() || n.strip_prefix(name).is_some_and(|end| end == ".ytdl" || end.starts_with(".part"));
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries.filter(|e| e.file_name().to_str().is_some_and(its)).map(|e| e.path()).collect()
}
