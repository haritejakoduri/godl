//! Which jobs are running, within the concurrency setting, and how far
//! along they are.

use std::{
    collections::HashSet,
    panic::AssertUnwindSafe,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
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

/// How the phase of one that's here and being unpacked begins.
pub(super) const UNPACKING: &str = "unpacking";

/// A running job's live state.
pub(super) struct Runtime {
    pub cancel: CancellationToken,
    /// Cancelled once the job's final state is stored.
    pub ended: CancellationToken,
    /// It's stopped to wait again, and not by the user.
    pub again: AtomicBool,
    /// TorBox does the work, and nothing comes here: it takes no place,
    /// room or drive.
    pub elsewhere: bool,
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
    /// How far what was downloaded is counted.
    pub(super) counted: i64,
}

impl Live {
    /// How many files it comes to, as far as that's known.
    pub fn count(&self) -> i64 {
        let chosen = self.parts.as_ref().map_or(0, |p| p.files.iter().filter(|f| f.selected).count());
        self.files.max(chosen) as i64
    }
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
            counted: j.bytes_done,
        };
        Arc::new(Self {
            cancel: CancellationToken::new(),
            ended: CancellationToken::new(),
            again: AtomicBool::new(false),
            elsewhere: j.options.torbox_only,
            live: Mutex::new(live),
        })
    }

    pub fn set_phase(&self, p: impl Into<String>) {
        self.live.lock().unwrap().phase = p.into();
    }

    /// Stops the job and waits until it has.
    pub async fn stop(&self) {
        self.again.store(false, Ordering::SeqCst);
        self.cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.ended.cancelled()).await;
    }
}

impl Runtime {
    /// Stops the job for now: it goes back to those that wait.
    pub fn put_back(&self) {
        if !self.cancel.is_cancelled() {
            self.again.store(true, Ordering::SeqCst);
            self.cancel.cancel();
        }
    }
}

impl Daemon {
    pub(super) fn runtime(&self, id: &str) -> Option<Arc<Runtime>> {
        self.running.lock().unwrap().get(id).cloned()
    }

    /// Starts queued jobs, in their order, for as long as there's room.
    /// Called whenever a job is queued, one ends, or the limit changes.
    pub(super) fn start_queued(self: &Arc<Self>) {
        self.fill();
        // What's left may be waiting for a time.
        self.look_at_held();
    }

    pub(super) fn fill(self: &Arc<Self>) {
        let _one_at_a_time = self.starting.lock().unwrap();
        self.requeue();
        // One attempt per job: if the store can't record a job as active
        // it stays queued, and would be offered again for ever.
        let mut tried = HashSet::new();
        loop {
            let full = self.full();
            let Ok(queued) = self.store.queued_jobs() else { return };
            let next = queued.into_iter().find(|j| {
                (!full || j.options.torbox_only || j.options.channel != 0)
                    && !tried.contains(&j.id)
                    && self.runtime(&j.id).is_none()
                    && self.held(j).is_none()
            });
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
            // Asked for by itself, it needn't wait for anything.
            && let Ok(j) = self.store.modify_job(id, |j| (j.options.now, j.options.start_at) = (true, 0)).or(Ok::<_, ()>(j))
            // But without room, or a way to its peers, it'd get nowhere.
            && !self.wants_socks(&j)
            && self.short_of_room(&j).is_none()
        {
            self.launch(j);
        }
    }

    fn full(&self) -> bool {
        let max = self.settings.read().unwrap().max_concurrent;
        max > 0 && self.running.lock().unwrap().values().filter(|rt| !rt.elsewhere).count() >= max as usize
    }

    fn launch(self: &Arc<Self>, j: Job) {
        let rt = Runtime::new(&j);
        self.away.lock().unwrap().remove(&j.id);
        self.running.lock().unwrap().insert(j.id.clone(), rt.clone());
        if let Err(e) = self.store.update_status(&j.id, JobStatus::Active, "") {
            crate::log!("job {}: recording it as active failed: {e:#}", j.id);
            self.running.lock().unwrap().remove(&j.id);
            rt.ended.cancel();
            return;
        }
        self.look_at_room();
        self.keep_pace(&self.settings());
        self.site_asked(&j);
        self.video_begins(&j);
        let d = self.clone();
        tokio::spawn(async move {
            // One job hitting a bug mustn't take the others down.
            let work = async {
                if rt.elsewhere {
                    return d.run(&d.store.job(&j.id)?, &rt).await;
                }
                d.has_drive(&j)?;
                if !j.options.unpacking {
                    d.name_back(&j.id);
                    d.run(&d.store.job(&j.id)?, &rt).await?;
                    d.name_at_last(&j.id);
                }
                d.unpack(&j.id, &rt).await
            };
            let r = AssertUnwindSafe(work).catch_unwind().await.unwrap_or_else(|p| {
                let what = p.downcast_ref::<String>().map(String::as_str).or(p.downcast_ref::<&str>().copied());
                Err(anyhow!("internal error: {}", what.unwrap_or("unknown")))
            });
            d.finish(&j, &rt, r);
            d.video_ends(&j);
            d.running.lock().unwrap().remove(&j.id);
            d.look_at_room();
            rt.ended.cancel();
            d.start_queued();
        });
    }

    /// Records a job's byte counts: in memory every time, in the store now
    /// and then. `resumable` also stores `done` as the offset to resume a
    /// single stream from.
    pub(super) fn report(&self, id: &str, rt: &Runtime, done: i64, total: i64, resumable: bool) {
        let size_known;
        let persist = {
            let mut l = rt.live.lock().unwrap();
            let now = Instant::now();
            let took = now - l.measured.0;
            if took >= SPEED_INTERVAL {
                l.speed_bps = ((done - l.measured.1) as f64 / took.as_secs_f64()).max(0.0);
                l.measured = (now, done);
            }
            self.count_usage((done - l.counted).max(0));
            l.counted = done;
            size_known = l.total <= 0 && total > 0;
            (l.done, l.total) = (done, total);
            let due = l.persisted.is_none_or(|(at, n)| now - at >= PERSIST_INTERVAL || done - n >= PERSIST_BYTES);
            if due {
                l.persisted = Some((now, done));
            }
            due
        };
        if persist {
            let _ = self.store.update_progress(id, done, total, resumable.then_some(done));
            self.save_usage();
        }
        if size_known {
            self.size_is_known();
        }
    }
}
