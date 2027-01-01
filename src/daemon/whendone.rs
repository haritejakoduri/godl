//! "When everything is done": has the computer sleep or shut down once
//! nothing's left to download. For one time only, and a restart forgets it.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::Daemon;
use crate::{notify, paths, store::JobStatus};

/// How long there's to stop it.
const COUNTDOWN: Duration = Duration::from_secs(60);
const LOOK: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum What {
    #[default]
    Nothing,
    Sleep,
    Shutdown,
}

/// What the page and the command line are told.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct View {
    pub what: What,
    /// The seconds left, once everything is done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<u64>,
}

enum Next {
    Wait,
    /// It begins to count down.
    Tell(What),
    Do(What),
}

#[derive(Default)]
struct Inner {
    what: What,
    due: Option<Instant>,
    /// Counts the choices, for the last one to be the one that holds.
    choice: u64,
}

#[derive(Default)]
pub(super) struct WhenDone {
    now: Mutex<Inner>,
    /// Tests only note what would have been done, and don't wait as long.
    #[cfg(test)]
    pub did: Mutex<Vec<What>>,
}

impl WhenDone {
    /// `None` while nothing is to be done.
    pub fn view(&self) -> Option<View> {
        let i = self.now.lock().unwrap();
        let left = |at: Instant| at.saturating_duration_since(Instant::now()).as_secs_f64().ceil() as u64;
        (i.what != What::Nothing).then(|| View { what: i.what, left: i.due.map(left) })
    }
}

impl Daemon {
    /// Chooses what's done once everything is, or only says what's chosen.
    pub(super) fn when_done(self: &Arc<Self>, what: &str) -> Result<View> {
        let what = match what {
            "" => return Ok(self.when_done.view().unwrap_or_default()),
            "nothing" => What::Nothing,
            "sleep" => What::Sleep,
            "shutdown" => What::Shutdown,
            other => bail!("{other:?} isn’t one of sleep, shutdown and nothing"),
        };
        if what != What::Nothing {
            if paths::on_phone() {
                bail!("a phone can’t be switched off by godl");
            }
            if !self.is_busy() {
                bail!("nothing is downloading, so there’s nothing to wait for");
            }
        }
        let choice = {
            let mut i = self.when_done.now.lock().unwrap();
            i.choice += 1;
            (i.what, i.due) = (what, None);
            i.choice
        };
        if what != What::Nothing {
            tokio::spawn(self.clone().wait_till_done(choice));
        }
        Ok(self.when_done.view().unwrap_or_default())
    }

    /// Whether anything is being downloaded, or going to be by itself.
    fn is_busy(&self) -> bool {
        let to_come = |j: crate::store::Job| match j.status {
            // TorBox goes on without this device.
            JobStatus::Active if j.options.torbox_only && j.options.torbox_id != 0 => false,
            JobStatus::Active | JobStatus::Queued => true,
            JobStatus::Failed => j.options.again || self.retrying.lock().unwrap().contains_key(&j.id),
            _ => false,
        };
        // If that can't be told, better not to switch anything off.
        self.store.jobs().map_or(true, |all| all.into_iter().any(to_come))
    }

    async fn wait_till_done(self: Arc<Self>, choice: u64) {
        let (countdown, look) = if cfg!(test) { (Duration::from_millis(300), Duration::from_millis(10)) } else { (COUNTDOWN, LOOK) };
        loop {
            tokio::select! {
                _ = tokio::time::sleep(look) => {}
                _ = self.stop.cancelled() => return,
            }
            let busy = self.is_busy();
            let next = {
                let mut i = self.when_done.now.lock().unwrap();
                if i.choice != choice {
                    return;
                }
                match i.due {
                    // Something new was added meanwhile.
                    _ if busy => {
                        i.due = None;
                        Next::Wait
                    }
                    None => {
                        i.due = Some(Instant::now() + countdown);
                        Next::Tell(i.what)
                    }
                    Some(at) if Instant::now() >= at => {
                        i.due = None;
                        Next::Do(std::mem::take(&mut i.what))
                    }
                    Some(_) => Next::Wait,
                }
            };
            match next {
                Next::Wait => {}
                Next::Do(what) => return self.now_do(what).await,
                Next::Tell(what) => {
                    let how = if what == What::Sleep { "goes to sleep" } else { "shuts down" };
                    tokio::spawn(async move {
                        let title = format!("This computer {how} in a minute");
                        notify::send(&title, "All downloads are done. Open godl to stop it.").await;
                    });
                }
            }
        }
    }

    async fn now_do(&self, what: What) {
        #[cfg(test)]
        self.when_done.did.lock().unwrap().push(what);
        #[cfg(not(test))]
        {
            let done = tokio::task::spawn_blocking(move || act(what)).await.map_err(anyhow::Error::from).flatten();
            if let Err(e) = done {
                crate::log!("when everything is done: {e:#}");
                notify::send("Everything is downloaded", "This computer wouldn’t go off by itself.").await;
            }
        }
    }
}

/// Really does it.
#[cfg_attr(test, allow(dead_code))]
fn act(what: What) -> Result<()> {
    #[cfg(windows)]
    if what == What::Sleep {
        return crate::windows::sleep();
    }
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let shutdown = format!(r"{system}\System32\shutdown.exe");
    let (program, args): (&str, &[&str]) = match (what, std::env::consts::OS) {
        (What::Nothing, _) => return Ok(()),
        (What::Sleep, "macos") => ("pmset", &["sleepnow"]),
        (What::Shutdown, "macos") => ("osascript", &["-e", "tell application \"System Events\" to shut down"]),
        (What::Shutdown, "windows") => (&shutdown, &["/s", "/t", "0"]),
        (What::Sleep, _) => ("systemctl", &["suspend"]),
        (What::Shutdown, _) => ("systemctl", &["poweroff"]),
    };
    let out = std::process::Command::new(program).args(args).output().with_context(|| format!("starting {program}"))?;
    if !out.status.success() {
        bail!("{program}: {} {}", out.status, String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}
