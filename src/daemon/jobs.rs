//! A job's life from request to removal. A running job's own task writes
//! its final state; everything here waits for that before writing more,
//! so the two never race.

use std::{fs, path::Path, sync::Arc, time::Duration};

use anyhow::{Result, bail};

use super::{Daemon, Request, queue::Runtime};
use crate::{
    canceled, disk, downloader, format, limiter, notify, paths,
    store::{Job, JobStatus, JobType},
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
        self.store.create_job(&mut j)?;
        Ok(j)
    }

    /// Stores how a job that ran came out, and what follows from it.
    pub(super) fn finish(self: &Arc<Self>, j: &Job, rt: &Runtime, result: Result<()>) {
        if self.stop.is_cancelled() {
            return; // left as running, for the next daemon to resume
        }
        let settings = self.settings();
        let mut retry = None;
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
            match &result {
                Ok(()) => {
                    job.status = JobStatus::Completed;
                    job.retry_count = 0;
                }
                Err(e) if canceled::is_canceled(e) || rt.cancel.is_cancelled() => job.status = JobStatus::Paused,
                Err(e) => {
                    job.status = JobStatus::Failed;
                    job.error_msg = format!("{e:#}");
                    if settings.auto_retry && job.retry_count < settings.auto_retry_max_attempts {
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
        let Ok(job) = stored else { return };
        if job.status == JobStatus::Completed && settings.notify_on_complete {
            let name = if job.output.is_empty() { job.source.clone() } else { paths::base_name(&job.output) };
            tokio::spawn(async move { notify::send("godl: download complete", &name).await });
        }
        #[cfg(target_os = "android")]
        if job.status == JobStatus::Completed {
            let mut files = vec![];
            disk::wait(|| super::files::roots(&job).iter().for_each(|r| super::files::walk(r, &mut files)));
            crate::android::finished(files.into_iter().map(|(path, _)| path));
        }
        if let Some(delay) = retry {
            let (d, id) = (self.clone(), job.id.clone());
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                // Anything may have happened to it since.
                if d.store.job(&id).is_ok_and(|j| j.status == JobStatus::Failed) && d.store.modify_job(&id, start_over).is_ok() {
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
            JobStatus::Active | JobStatus::Queued => match self.runtime(id) {
                Some(rt) => rt.stop().await,
                None => self.store.update_status(id, JobStatus::Paused, "")?,
            },
            s => bail!("job {id} is {s}, not active"),
        }
        self.job(id)
    }

    pub(super) fn resume(self: &Arc<Self>, id: &str) -> Result<Job> {
        let job = self.job(id)?;
        if !matches!(job.status, JobStatus::Paused | JobStatus::Failed) {
            bail!("job {id} is {}, cannot resume", job.status);
        }
        self.store.update_status(id, JobStatus::Queued, "")?;
        self.start_queued();
        self.job(id)
    }

    pub(super) async fn retry(self: &Arc<Self>, id: &str) -> Result<Job> {
        self.job(id)?;
        self.stop_seeding(id).await;
        let job = self.job(id)?;
        if matches!(job.status, JobStatus::Active | JobStatus::Queued) {
            bail!("job {id} is already {}", job.status);
        }
        // In case what went wrong was TorBox's copy. Waited for, or it
        // could take the copy about to be added with it.
        if let Some(forget) = self.forget_torbox(&job) {
            forget.await;
        }
        self.store.modify_job(id, |j| {
            start_over(j);
            j.options.torbox_id = 0;
            j.retry_count = 0;
        })?;
        self.start_queued();
        self.job(id)
    }

    /// Ends whatever a job is doing, for good.
    async fn halt(&self, id: &str) {
        self.stop_seeding(id).await;
        if let Some(rt) = self.runtime(id) {
            rt.stop().await;
        }
    }

    pub(super) async fn cancel(&self, id: &str) -> Result<Job> {
        // Canceling a finished torrent's upload leaves it completed.
        let was = self.job(id)?.status;
        self.halt(id).await;
        if was != JobStatus::Seeding {
            self.store.update_status(id, JobStatus::Canceled, "")?;
        }
        self.job(id)
    }

    /// Takes a job off the list, and with `purge` its files off the disk.
    /// Answers with the job as it was.
    pub(super) async fn remove(&self, id: &str, purge: bool) -> Result<Job> {
        self.job(id)?;
        self.halt(id).await;
        let job = self.job(id)?;
        if purge {
            disk::wait(|| delete_files(&job));
        }
        if let Some(forget) = self.forget_torbox(&job) {
            tokio::spawn(forget);
        }
        self.store.delete_job(id)?;
        Ok(job)
    }
}

/// Sets a job back to the start, partial files included: they could be
/// what was wrong with it.
fn start_over(job: &mut Job) {
    job.bytes_done = 0;
    job.resume_offset = 0;
    job.error_msg.clear();
    job.status = JobStatus::Queued;
    if matches!(job.kind, JobType::Url | JobType::WebDav) {
        disk::wait(|| delete_files(job));
    }
    if job.kind == JobType::WebDav {
        job.resolved_paths.clear();
    }
}

/// Deletes what a job wrote. Files already gone are fine.
fn delete_files(job: &Job) {
    match job.kind {
        JobType::Url => {
            let _ = fs::remove_file(&job.output);
            let _ = fs::remove_file(downloader::sidecar_path(Path::new(&job.output)));
        }
        // The output directory is shared; only what the torrent added to
        // it may go. Nothing recorded means it never got that far.
        JobType::Torrent => {
            for name in job.resolved_paths.iter().filter(|n| Path::new(n).file_name().is_some_and(|f| f == n.as_str())) {
                let p = Path::new(&job.output).join(name);
                let _ = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
                let _ = fs::remove_file(paths::with_suffix(&p, ".part"));
            }
        }
        JobType::Social | JobType::WebDav => {
            for p in &job.resolved_paths {
                let _ = fs::remove_file(p);
            }
        }
    }
}
