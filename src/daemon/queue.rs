//! Which jobs are running, within the concurrency setting, and how far
//! along they are.

use std::{
    collections::HashSet,
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::anyhow;
use futures_util::FutureExt;
use tokio_util::sync::CancellationToken;

use super::{Daemon, parts::Parts};
use crate::store::{Job, JobStatus};

/// How stale the stored byte counts may get while a job runs, whichever
/// comes first. They're only a checkpoint: a resume goes by the file on
/// disk, and the final counts are always written.
const PERSIST_INTERVAL: Duration = Duration::from_secs(2);
const PERSIST_BYTES: i64 = 8 << 20;
/// The shortest stretch a speed is measured over.
const SPEED_INTERVAL: Duration = Duration::from_millis(200);

/// A running job's live state.
pub(super) struct Runtime {
    pub cancel: CancellationToken,
    /// Cancelled once the job's final state is stored.
    pub ended: CancellationToken,
    pub live: Mutex<Live>,
}

pub(super) struct Live {
    pub done: i64,
    /// -1 when unknown.
    pub total: i64,
    pub speed_bps: f64,
    pub phase: String,
    /// The files of a WebDAV or TorBox job, once known.
    pub parts: Option<Arc<Parts>>,
    /// How many a finished torrent has.
    pub files: usize,
    measured: (Instant, i64),
    persisted: Option<(Instant, i64)>,
}

impl Runtime {
    pub fn new(j: &Job) -> Arc<Self> {
        let live = Live {
            done: j.bytes_done,
            total: j.bytes_total,
            speed_bps: 0.0,
            phase: String::new(),
            parts: None,
            files: 0,
            measured: (Instant::now(), j.bytes_done),
            persisted: None,
        };
        Arc::new(Self { cancel: CancellationToken::new(), ended: CancellationToken::new(), live: Mutex::new(live) })
    }

    pub fn set_phase(&self, p: impl Into<String>) {
        self.live.lock().unwrap().phase = p.into();
    }

    /// Stops the job and waits until it has.
    pub async fn stop(&self) {
        self.cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.ended.cancelled()).await;
    }
}

impl Daemon {
    pub(super) fn runtime(&self, id: &str) -> Option<Arc<Runtime>> {
        self.running.lock().unwrap().get(id).cloned()
    }

    /// Starts queued jobs, oldest first, for as long as there's room.
    /// Called whenever a job is queued, one ends, or the limit changes.
    pub(super) fn start_queued(self: &Arc<Self>) {
        let _one_at_a_time = self.starting.lock().unwrap();
        // One attempt per job: if the store can't record a job as active
        // it stays queued, and would be offered again for ever.
        let mut tried = HashSet::new();
        while !self.full() {
            let Ok(queued) = self.store.queued_jobs() else { return };
            let next = queued.into_iter().find(|j| !tried.contains(&j.id) && self.runtime(&j.id).is_none());
            let Some(j) = next else { return };
            tried.insert(j.id.clone());
            self.launch(j);
        }
    }

    /// Starts a queued job before its turn, even if there's no room.
    pub(super) fn start_now(self: &Arc<Self>, id: &str) {
        let _one_at_a_time = self.starting.lock().unwrap();
        if let Ok(j) = self.store.job(id)
            && j.status == JobStatus::Queued
            && self.runtime(id).is_none()
        {
            self.launch(j);
        }
    }

    fn full(&self) -> bool {
        let max = self.settings.read().unwrap().max_concurrent;
        max > 0 && self.running.lock().unwrap().len() >= max as usize
    }

    fn launch(self: &Arc<Self>, j: Job) {
        let rt = Runtime::new(&j);
        self.running.lock().unwrap().insert(j.id.clone(), rt.clone());
        if let Err(e) = self.store.update_status(&j.id, JobStatus::Active, "") {
            crate::log!("job {}: recording it as active failed: {e:#}", j.id);
            self.running.lock().unwrap().remove(&j.id);
            rt.ended.cancel();
            return;
        }
        let d = self.clone();
        tokio::spawn(async move {
            // One job hitting a bug mustn't take the others down.
            let r = AssertUnwindSafe(d.run(&j, &rt)).catch_unwind().await.unwrap_or_else(|p| {
                let what = p.downcast_ref::<String>().map(String::as_str).or(p.downcast_ref::<&str>().copied());
                Err(anyhow!("internal error: {}", what.unwrap_or("unknown")))
            });
            d.finish(&j, &rt, r);
            d.running.lock().unwrap().remove(&j.id);
            rt.ended.cancel();
            d.start_queued();
        });
    }

    /// Records a job's byte counts: in memory every time, in the store now
    /// and then. `resumable` also stores `done` as the offset to resume a
    /// single stream from.
    pub(super) fn report(&self, id: &str, rt: &Runtime, done: i64, total: i64, resumable: bool) {
        let persist = {
            let mut l = rt.live.lock().unwrap();
            let now = Instant::now();
            let took = now - l.measured.0;
            if took >= SPEED_INTERVAL {
                l.speed_bps = ((done - l.measured.1) as f64 / took.as_secs_f64()).max(0.0);
                l.measured = (now, done);
            }
            (l.done, l.total) = (done, total);
            let due = l.persisted.is_none_or(|(at, n)| now - at >= PERSIST_INTERVAL || done - n >= PERSIST_BYTES);
            if due {
                l.persisted = Some((now, done));
            }
            due
        };
        if persist {
            let _ = self.store.update_progress(id, done, total, resumable.then_some(done));
        }
    }
}
