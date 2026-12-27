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
use crate::daemon::{
    client::{self, Update},
    protocol::{Cmd, Request},
};
pub use crate::summary::Summary;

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
        Item::Pause => client::call(Request::new(Cmd::PauseAll)).await.map(drop),
        Item::Resume => client::call(Request::new(Cmd::ResumeAll)).await.map(drop),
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
