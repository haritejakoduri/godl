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
use tokio::{
    sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
    time::Instant,
};

use super::{actions, instance::Lock};
use crate::daemon::{
    client::{self, Update},
    protocol::{Cmd, Request},
};
pub use crate::summary::Summary;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Open,
    Pause,
    Resume,
    Update,
    Quit,
    /// Not in the menu: what turning the icon off in the settings does.
    Hide,
}

/// The menu below its first line.
pub const GROUPS: [&[Item]; 2] = [&[Item::Open, Item::Pause, Item::Resume], &[Item::Update, Item::Quit]];

impl Item {
    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open godl",
            Self::Pause => "Pause all",
            Self::Resume => "Resume all",
            Self::Update => "Check for updates",
            Self::Quit => "Quit godl",
            Self::Hide => "Hide this icon",
        }
    }

    /// What can't do anything right now is grayed out rather than hidden, so
    /// the menu keeps its shape. The rest works without a daemon too: opening
    /// godl starts one, an update might fix one that won't start, and
    /// quitting then only closes the icon.
    pub fn enabled(self, s: &Summary) -> bool {
        match self {
            Self::Pause => s.active + s.queued > 0,
            Self::Resume => s.paused > 0,
            _ => true,
        }
    }
}

/// Where clicks go, and where they come out.
pub fn clicks(lock: &Lock) -> (UnboundedSender<Item>, UnboundedReceiver<Item>) {
    let (clicks, clicked) = mpsc::unbounded_channel();
    let hide = clicks.clone();
    lock.when_dismissed(move || {
        let _ = hide.send(Item::Hide);
    });
    (clicks, clicked)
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
            Update::Jobs(jobs, _) => {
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
                    let guard = matches!(item, Item::Update) as usize;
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
        Item::Open => actions::open_web_ui().await,
        Item::Pause => client::call(Request::new(Cmd::PauseAll)).await.map(drop),
        Item::Resume => client::call(Request::new(Cmd::ResumeAll)).await.map(drop),
        Item::Update => actions::check_for_updates().await,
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
        use Item::*;
        let enabled = |s: Summary| GROUPS.concat().into_iter().filter(|i| i.enabled(&s)).collect::<Vec<_>>();
        assert_eq!(enabled(Summary::default()), [Open, Update, Quit]);
        let idle = Summary { daemon_up: true, ..Default::default() };
        assert_eq!(enabled(Summary { seeding: 1, ..idle.clone() }), [Open, Update, Quit]);
        assert_eq!(enabled(Summary { queued: 1, ..idle.clone() }), [Open, Pause, Update, Quit]);
        assert_eq!(enabled(Summary { active: 1, paused: 1, ..idle }), [Open, Pause, Resume, Update, Quit]);
    }
}
