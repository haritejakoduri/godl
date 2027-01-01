//! Pausing what's followed: meanwhile nobody looks for new videos of it, and
//! its downloads stop along with it.

use std::{collections::HashSet, sync::Arc};

use anyhow::Result;

use super::{Daemon, follow::now, queue::UNPACKING};
use crate::{
    follow::View,
    store::{Job, JobStatus, follow::Pause},
};

/// Checks are at most this far apart.
const DAY: i64 = 24 * 3600;

impl Pause {
    /// Whether a new video isn't wanted, as it came out during a pause. `out`
    /// is when it did, or 0 if nobody says.
    pub(super) fn skips(&self, out: i64) -> bool {
        let Some([from, to]) = self.skip.last() else { return false };
        let during = self.skip.iter().any(|[from, to]| (from + 1..=*to).contains(&out));
        // From just before the last one, it only hadn't been found yet. What's
        // older than that was put there later.
        during || (out <= *to && out <= from - DAY)
    }
}

impl Daemon {
    /// Pauses one, or all without an ID.
    pub(super) async fn follow_pause(self: &Arc<Self>, id: &str) -> Result<Vec<View>> {
        let mut some = self.which(id)?;
        some.retain(|(_, paused)| !paused);
        for (id, _) in &some {
            self.store.modify_follow(id, |f| f.pause.since = now())?;
        }
        self.hold(&some.iter().map(|(id, _)| &id[..]).collect()).await?;
        self.planned_anew();
        self.follow_views(&some)
    }

    /// Has one go on, or all that are paused. Without `from_now` it catches up
    /// on what came out meanwhile.
    pub(super) fn follow_resume(self: &Arc<Self>, id: &str, from_now: bool) -> Result<Vec<View>> {
        let mut some = self.which(id)?;
        some.retain(|(_, paused)| *paused);
        for (id, _) in &some {
            self.store.modify_follow(id, |f| {
                let since = std::mem::take(&mut f.pause.since);
                f.pause.behind = true;
                if from_now {
                    f.pause.skip.push([since, now()]);
                }
                f.due = now();
            })?;
        }
        self.unhold(&some.iter().map(|(id, _)| &id[..]).collect(), true)?;
        self.start_queued();
        self.planned_anew();
        self.follow_views(&some)
    }

    /// Their IDs, and whether they're paused.
    fn which(&self, id: &str) -> Result<Vec<(String, bool)>> {
        let some = if id.is_empty() { self.store.follows()? } else { vec![self.store.follow(id)?] };
        Ok(some.into_iter().map(|f| (f.id, f.pause.on())).collect())
    }

    fn follow_views(&self, some: &[(String, bool)]) -> Result<Vec<View>> {
        some.iter().map(|(id, _)| self.follow_view(self.store.follow(id)?)).collect()
    }

    fn planned_anew(&self) {
        self.follower.replanned();
        self.follower.changed();
    }

    pub(super) fn paused_follows(&self) -> Result<HashSet<String>> {
        Ok(self.store.follows()?.into_iter().filter(|f| f.pause.on()).map(|f| f.id).collect())
    }

    /// Pauses what these download, and notes that it was them. What the user
    /// had paused before stays theirs.
    pub(super) async fn hold(&self, follows: &HashSet<&str>) -> Result<()> {
        let its = |j: &Job| !j.options.follow.is_empty() && follows.contains(&j.options.follow[..]);
        let mut running = vec![];
        // What waits goes first, or it'd take the place of what stops. And once
        // more at the end: one may have failed just then, to be tried again.
        for last in [false, true] {
            {
                let _none_starts = self.starting.lock().unwrap();
                for j in self.store.jobs()?.iter().filter(|j| its(j)) {
                    let rt = self.runtime(&j.id);
                    let again = || j.options.again || self.retrying.lock().unwrap().remove(&j.id).is_some();
                    let hold = match (j.status, &rt) {
                        (JobStatus::Queued, None) => true,
                        (JobStatus::Failed, None) => again(),
                        // What's being unpacked is here.
                        (JobStatus::Active, Some(rt)) if !last && !rt.live.lock().unwrap().phase.starts_with(UNPACKING) => {
                            self.store.modify_job(&j.id, |j| j.options.held = true)?;
                            running.push(rt.clone());
                            false
                        }
                        _ => false,
                    };
                    if hold {
                        self.store.modify_job(&j.id, |j| {
                            (j.status, j.options.held) = (JobStatus::Paused, true);
                            j.error_msg.clear();
                        })?;
                    }
                }
            }
            futures_util::future::join_all(std::mem::take(&mut running).iter().map(|rt| rt.stop())).await;
        }
        Ok(())
    }

    /// What was paused along with these waits for its turn again, or with
    /// `go` being off stays paused, by itself from then on.
    pub(super) fn unhold(&self, follows: &HashSet<&str>, go: bool) -> Result<()> {
        for j in self.store.jobs()?.iter().filter(|j| j.options.held && follows.contains(&j.options.follow[..])) {
            self.store.modify_job(&j.id, |j| {
                j.options.held = false;
                if go && j.status == JobStatus::Paused {
                    j.status = JobStatus::Queued;
                }
            })?;
        }
        Ok(())
    }

    /// Whether a job that was cut off is to stay paused.
    pub(super) fn is_held(&self, j: &Job) -> bool {
        j.options.held && self.store.follow(&j.options.follow).is_ok_and(|f| f.pause.on())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_came_out_during_a_pause() {
        let (a, b) = (100 * DAY, 110 * DAY);
        let p = Pause { skip: vec![[a, b]], ..Default::default() };
        for (out, skipped) in [(a + 1, true), (b, true), (b + 1, false), (a, false), (a - 3600, false), (a - 2 * DAY, true), (0, true)] {
            assert_eq!(p.skips(out), skipped, "{out}");
        }
        assert!(!Pause { behind: true, ..Default::default() }.skips(0));
        let two = Pause { skip: vec![[a, b], [b + 2 * DAY, b + 3 * DAY]], ..Default::default() };
        assert!(two.skips(a + 1) && !two.skips(b + 2 * DAY - 9) && two.skips(b + 2 * DAY + 9) && two.skips(0));
    }
}
