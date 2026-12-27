//! What the icon says and offers, and what keeps it up to date. Drawing it
//! is left to each platform.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use anyhow::Result;
use tokio::{sync::mpsc::UnboundedReceiver, time::Instant};

use super::{actions, terminal};
use crate::{
    daemon::{
        client::{self, Update},
        protocol::JobView,
    },
    format,
    store::JobStatus,
};

/// One snapshot of the job list, reduced to what the icon shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub daemon_up: bool,
    pub active: usize,
    pub queued: usize,
    pub paused: usize,
    pub speed_bps: f64,
}

impl Summary {
    pub fn of(jobs: &[JobView]) -> Self {
        let mut s = Self { daemon_up: true, ..Default::default() };
        for j in jobs {
            match j.job.status {
                JobStatus::Active => {
                    s.active += 1;
                    s.speed_bps += j.speed_bps;
                }
                JobStatus::Queued => s.queued += 1,
                JobStatus::Paused => s.paused += 1,
                _ => {}
            }
        }
        s
    }

    /// The menu's first line.
    pub fn line(&self) -> String {
        if !self.daemon_up {
            return "Daemon not running".into();
        }
        let parts: Vec<_> = [(self.active, "active"), (self.queued, "queued"), (self.paused, "paused")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, what)| format!("{n} {what}"))
            .collect();
        if parts.is_empty() {
            return "Idle".into();
        }
        let mut line = parts.join(", ");
        // Only when something is moving: a queue waiting its turn isn't a stall.
        if self.active > 0 {
            line += &format!(" — {}", format::speed(self.speed_bps));
        }
        line
    }

    pub fn tooltip(&self) -> String {
        format!("godl — {}", self.line())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Web,
    Dashboard,
    Pause,
    Resume,
    Restart,
    Update,
    Start,
    Quit,
    Hide,
}

impl Item {
    pub fn label(self) -> &'static str {
        match self {
            Self::Web => "Open godl",
            Self::Dashboard => "Open terminal dashboard",
            Self::Pause => "Pause all",
            Self::Resume => "Resume all",
            Self::Restart => "Restart background service",
            Self::Update => "Check for updates",
            Self::Start => "Start background service",
            Self::Quit => "Quit godl",
            Self::Hide => "Hide this icon",
        }
    }

    /// What can't do anything right now is grayed out rather than hidden, so
    /// the menu keeps its shape. Updating stays on offer without a daemon:
    /// it's what might fix a broken one.
    pub fn enabled(self, s: &Summary) -> bool {
        match self {
            Self::Web | Self::Dashboard | Self::Restart | Self::Quit => s.daemon_up,
            Self::Pause => s.active + s.queued > 0,
            Self::Resume => s.paused > 0,
            Self::Start => !s.daemon_up,
            Self::Update | Self::Hide => true,
        }
    }
}

/// The menu below its first line, in groups: where to go, what to do to the
/// downloads, and, furthest from a stray click, what to do to godl itself.
pub fn groups(attached: bool) -> [Vec<Item>; 3] {
    let mut service = vec![Item::Restart, Item::Update];
    if !attached {
        // An attached icon goes away with the daemon, so could never offer this.
        service.push(Item::Start);
    }
    service.extend([Item::Quit, Item::Hide]);
    [vec![Item::Web, Item::Dashboard], vec![Item::Pause, Item::Resume], service]
}

/// Keeps the icon in step with the daemon and does what's clicked, until the
/// icon should go.
pub async fn drive(attached: bool, clicks: UnboundedReceiver<Item>, show: impl AsyncFn(Summary)) {
    let restarting = Arc::new(AtomicUsize::new(0));
    tokio::select! {
        () = watch(attached, &restarting, show) => {}
        () = handle(clicks, &restarting) => {}
    }
}

/// How long the daemon may take to answer after starting an icon for itself.
const STARTUP_GRACE: Duration = Duration::from_secs(30);

/// Returns when an attached icon has lost its daemon. A restart asked for
/// here doesn't count: the icon would race the new daemon's own for the one
/// place there is, and might leave none.
async fn watch(attached: bool, restarting: &AtomicUsize, show: impl AsyncFn(Summary)) {
    let deadline = Instant::now() + STARTUP_GRACE;
    let mut seen = false;
    let mut updates = client::subscribe();
    while let Some(u) = updates.recv().await {
        match u {
            Update::Jobs(jobs) => {
                seen = true;
                show(Summary::of(&jobs)).await;
            }
            // Only the connection may have dropped; another follows.
            Update::Lost(_) if client::running().await => {}
            Update::Lost(_) => {
                if attached && restarting.load(Ordering::SeqCst) == 0 && (seen || Instant::now() > deadline) {
                    return;
                }
                show(Summary::default()).await;
            }
        }
    }
}

/// Returns when the user is done with the icon.
async fn handle(mut clicks: UnboundedReceiver<Item>, restarting: &Arc<AtomicUsize>) {
    while let Some(item) = clicks.recv().await {
        match item {
            Item::Hide => return,
            Item::Quit => {
                report(item, client::stop().await.map(drop));
                return;
            }
            // In the background, so the menu goes on working meanwhile.
            _ => {
                let restarting = restarting.clone();
                tokio::spawn(async move {
                    let guard = matches!(item, Item::Restart | Item::Update) as usize;
                    restarting.fetch_add(guard, Ordering::SeqCst);
                    let r = act(item).await;
                    restarting.fetch_sub(guard, Ordering::SeqCst);
                    report(item, r);
                });
            }
        }
    }
}

async fn act(item: Item) -> Result<()> {
    match item {
        Item::Web => actions::open_web_ui().await,
        Item::Dashboard => terminal::open_dashboard(),
        Item::Pause => actions::pause_all().await,
        Item::Resume => actions::resume_all().await,
        Item::Restart => actions::restart_daemon().await,
        Item::Update => actions::check_for_updates().await,
        Item::Start => client::ensure_running().await,
        Item::Quit | Item::Hide => Ok(()),
    }
}

/// An icon has nowhere good to show an error, and the menu goes on telling
/// the real state either way.
fn report(item: Item, r: Result<()>) {
    if let Err(e) = r {
        crate::log!("tray: {}: {e:#}", item.label());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Job, JobType};

    fn job(status: JobStatus, speed_bps: f64) -> JobView {
        let mut job = Job::new("a".into(), JobType::Url, String::new(), String::new());
        job.status = status;
        JobView { job, speed_bps, eta_seconds: -1, upload_bps: 0.0, ratio: 0.0, phase: String::new() }
    }

    #[test]
    fn counts_by_status() {
        let s = Summary::of(&[
            job(JobStatus::Active, 1000.0),
            job(JobStatus::Active, 2000.0),
            job(JobStatus::Queued, 0.0),
            job(JobStatus::Paused, 0.0),
            job(JobStatus::Completed, 500.0),
            job(JobStatus::Failed, 500.0),
        ]);
        assert_eq!(s, Summary { daemon_up: true, active: 2, queued: 1, paused: 1, speed_bps: 3000.0 });
    }

    #[test]
    fn summary_lines() {
        let up = Summary { daemon_up: true, ..Default::default() };
        for (s, want) in [
            (Summary::default(), "Daemon not running"),
            (up.clone(), "Idle"),
            (Summary::of(&[job(JobStatus::Completed, 0.0)]), "Idle"),
            (Summary { queued: 3, ..up.clone() }, "3 queued"),
            (Summary { paused: 2, ..up.clone() }, "2 paused"),
            (Summary { active: 2, speed_bps: 4_300_000.0, ..up.clone() }, "2 active — 4.1 MiB/s"),
            (Summary { active: 1, queued: 5, paused: 2, speed_bps: 1024.0, ..up }, "1 active, 5 queued, 2 paused — 1.0 KiB/s"),
        ] {
            assert_eq!(s.line(), want);
            assert_eq!(s.tooltip(), format!("godl — {want}"));
        }
    }

    #[test]
    fn offers_what_makes_sense() {
        let enabled = |s: &Summary| groups(false).concat().into_iter().filter(|i| i.enabled(s)).collect::<Vec<_>>();
        assert_eq!(enabled(&Summary::default()), [Item::Update, Item::Start, Item::Hide]);
        let idle = Summary { daemon_up: true, ..Default::default() };
        assert_eq!(enabled(&idle), [Item::Web, Item::Dashboard, Item::Restart, Item::Update, Item::Quit, Item::Hide]);
        assert!(Item::Pause.enabled(&Summary { queued: 1, ..idle.clone() }));
        assert!(Item::Resume.enabled(&Summary { paused: 1, ..idle }));
        assert!(!groups(true).concat().contains(&Item::Start));
    }
}
