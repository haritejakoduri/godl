//! The orders the downloads and a server's folder can be put in. Each
//! starts in the direction usually wanted: biggest, fastest, furthest
//! along first.

use std::cmp::{Ordering, Reverse};

use super::words::Place;
use crate::{daemon::protocol::JobView, format, store::JobStatus, webdav::Entry};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JobSort {
    Newest,
    Name,
    Status,
    Progress,
    Size,
    Speed,
    TimeLeft,
}

impl JobSort {
    pub const ALL: [(Self, &str); 7] = [
        (Self::Newest, "Newest"),
        (Self::Name, "Name"),
        (Self::Status, "State"),
        (Self::Progress, "Progress"),
        (Self::Size, "Size"),
        (Self::Speed, "Speed"),
        (Self::TimeLeft, "Time left"),
    ];

    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()].0
    }
}

/// What needs attention or is moving first, finished last.
fn rank(s: JobStatus) -> u8 {
    match s {
        JobStatus::Active => 0,
        JobStatus::Queued => 1,
        JobStatus::Seeding => 2,
        JobStatus::Paused => 3,
        JobStatus::Failed => 4,
        JobStatus::Canceled => 5,
        JobStatus::Completed => 6,
    }
}

fn fraction(j: &JobView) -> f64 {
    if j.job.bytes_total <= 0 && j.job.status == JobStatus::Completed {
        return 1.0;
    }
    format::fraction(j.job.bytes_done, j.job.bytes_total)
}

/// `jobs`, which come oldest first, in the chosen order. Ties stay
/// newest first, so equal rows don't shuffle between snapshots.
pub fn jobs(jobs: &[JobView], by: JobSort, reverse: bool) -> Vec<JobView> {
    if by == JobSort::Newest && reverse {
        return jobs.to_vec();
    }
    let mut out: Vec<JobView> = jobs.iter().rev().cloned().collect();
    let order = |a: &JobView, b: &JobView| match by {
        JobSort::Newest => Ordering::Equal,
        JobSort::Name => a.job.name().to_lowercase().cmp(&b.job.name().to_lowercase()),
        JobSort::Status => rank(a.job.status).cmp(&rank(b.job.status)),
        JobSort::Progress => fraction(b).total_cmp(&fraction(a)),
        JobSort::Size => b.job.bytes_total.cmp(&a.job.bytes_total),
        JobSort::Speed => b.speed_bps.total_cmp(&a.speed_bps),
        // Jobs without an estimate come after every one with.
        JobSort::TimeLeft => (a.eta_seconds < 0, a.eta_seconds).cmp(&(b.eta_seconds < 0, b.eta_seconds)),
    };
    out.sort_by(|a, b| if reverse { order(b, a) } else { order(a, b) });
    out
}

/// What's on its way first, then what's ready to open. As they usually are,
/// those waiting come in the order they'll start in, and those that are
/// ready with the latest first.
pub fn placed(all: &[JobView], by: JobSort, reverse: bool) -> Vec<JobView> {
    let mut out = jobs(all, by, reverse);
    let usual = by == JobSort::Newest && !reverse;
    out.sort_by_key(|v| {
        let (j, place) = (&v.job, Place::of(v.job.status));
        let waits = usual && j.status == JobStatus::Queued && j.bytes_done == 0;
        let ended = if usual && place == Place::Ready { j.options.ended.max(j.created_at.timestamp()) } else { 0 };
        (place, waits.then_some(j.created_at), Reverse(ended))
    });
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum EntrySort {
    #[default]
    Name,
    Size,
    Modified,
}

impl EntrySort {
    pub fn next(self) -> Self {
        match self {
            Self::Name => Self::Size,
            Self::Size => Self::Modified,
            Self::Modified => Self::Name,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Size => "size",
            Self::Modified => "modified",
        }
    }
}

/// Folders stay ahead of files whatever the order.
pub fn entries(entries: &mut [Entry], by: EntrySort, reverse: bool) {
    let order = |a: &Entry, b: &Entry| {
        let by_name = || a.path.to_lowercase().cmp(&b.path.to_lowercase());
        match by {
            EntrySort::Name => by_name(),
            EntrySort::Size => b.size.cmp(&a.size).then_with(by_name),
            EntrySort::Modified => b.modified.cmp(&a.modified).then_with(by_name),
        }
    };
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| if reverse { order(b, a) } else { order(a, b) }));
}
