//! What the apps for phones have in common: the daemon runs in the app's
//! own process, and what's shown is its web interface. `android.rs` and
//! `ios.rs` are how each of them calls this.

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use tokio::runtime::Runtime;

use crate::{
    cmd::web::{self, Web},
    daemon::{
        self, Daemon, client,
        protocol::{Cmd, Request},
    },
    messages, paths,
    store::{Job, Settings},
};

pub mod frames;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
/// Why the daemon isn't running, once it has stopped.
static STOPPED: Mutex<Option<String>> = Mutex::new(None);
/// The daemon in this process, for what there's no command for.
static DAEMON: Mutex<Weak<Daemon>> = Mutex::new(Weak::new());
/// Those that have come to an end since the app last asked.
static ENDED: Mutex<Vec<messages::Ended>> = Mutex::new(vec![]);
/// Whether the network costs, also from before the daemon runs.
static METERED: AtomicBool = AtomicBool::new(false);

/// Tried on an iPhone if another app has the usual port.
const OTHER_PORTS: [i64; 3] = [8887, 18787, 28787];

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the web interface is, and what it asks for, if it does.
#[derive(Debug, Default, Serialize)]
pub struct Address {
    pub address: String,
    pub username: String,
    pub password: String,
}

pub fn runs(d: &Arc<Daemon>) {
    *lock(&DAEMON) = Arc::downgrade(d);
}

pub fn daemon() -> Result<Arc<Daemon>> {
    lock(&DAEMON).upgrade().context("godl isn't running")
}

pub fn runtime() -> Result<&'static Runtime> {
    RUNTIME.get().context("godl isn't running")
}

/// Starts the daemon unless it is running: one that has stopped only if it's
/// to start `anew`.
pub fn start(anew: bool) -> Result<Address> {
    let mut started = false;
    let rt = RUNTIME.get_or_init(|| {
        started = true;
        Runtime::new().expect("starting the async runtime")
    });
    if started && let Err(e) = log_to_file() {
        *lock(&STOPPED) = Some(format!("{e:#}"));
        return Err(e);
    }
    if started || (anew && lock(&STOPPED).take().is_some()) {
        rt.spawn(async {
            let why = match daemon::run_foreground().await {
                Ok(()) => "it was stopped".into(),
                Err(e) => format!("{e:#}"),
            };
            crate::log!("daemon: {why}");
            *lock(&STOPPED) = Some(why);
        });
    }
    rt.block_on(async {
        let sock = paths::socket_path();
        for _ in 0..200 {
            if client::ping(&sock).await.is_some() {
                return web_address().await;
            }
            if let Some(why) = &*lock(&STOPPED) {
                bail!("godl isn't running: {why}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        bail!("godl didn't start (see {})", paths::log_path()?.display())
    })
}

/// Listens again where the system has closed what godl listens on, as it may
/// while the app sleeps.
pub fn wake() -> Result<Address> {
    let Ok(d) = daemon() else { return start(true) };
    runtime()?.block_on(async {
        d.wake().await;
        web_address().await
    })
}

/// Turns the web interface on if need be. Whether it's open to the network
/// too is left as the user has it.
async fn web_address() -> Result<Address> {
    let before = client::call(Request::new(Cmd::GetSettings)).await?.settings.context("the daemon sent no settings")?;
    let mut s = Web::default().apply(before.clone(), || Err(anyhow!("the web interface has no password")))?;
    if paths::on_iphone() {
        // It may be on and yet have found its port taken.
        s = open_somewhere(s).await?;
    } else if s != before {
        save(&s).await?;
    }
    let port = web::port(&s);
    Ok(if s.webui_network {
        let scheme = if s.webui_https { "https" } else { "http" };
        Address { address: format!("{scheme}://127.0.0.1:{port}/"), username: s.webui_username, password: s.webui_password }
    } else {
        Address { address: web::local_address(port)?, ..Default::default() }
    })
}

async fn save(s: &Settings) -> Result<()> {
    client::call(Request { settings: Some(s.clone()), ..Request::new(Cmd::SetSettings) }).await.map(drop)
}

/// Apps share the ports, and nobody types this address unless it's open to
/// the network.
async fn open_somewhere(s: Settings) -> Result<Settings> {
    let Err(e) = save(&s).await else { return Ok(s) };
    if !s.webui_network {
        for webui_port in OTHER_PORTS {
            let other = Settings { webui_port, ..s.clone() };
            if save(&other).await.is_ok() {
                return Ok(other);
            }
        }
    }
    Err(e)
}

/// What there is to say of it all, or nothing if godl isn't running.
pub fn status() -> Option<messages::Status> {
    let d = daemon().ok()?;
    let s = messages::status(&d.snapshot(), d.shared().as_ref()).with_tv(d.cast.showed());
    // What goes to another device or comes from one keeps the app going too.
    Some(if d.devices.busy() {
        messages::Status { busy: s.busy + 1, title: if s.busy == 0 { "Files between your devices".into() } else { s.title }, ..s }
    } else {
        s
    })
}

fn call(req: Request) -> Result<()> {
    runtime()?.block_on(client::call(req)).map(drop)
}

/// Resumes or pauses every download.
pub fn all(go: bool) -> Result<()> {
    call(Request::new(if go { Cmd::ResumeAll } else { Cmd::PauseAll }))
}

/// Tries again one that failed.
pub fn again(id: &str) -> Result<()> {
    let jobs = daemon()?.snapshot();
    let job = jobs.iter().find(|j| j.job.id == id).context("it isn't there any more")?;
    call(Request::job(messages::again(&job.job), id))
}

pub fn metered() -> bool {
    METERED.load(Ordering::Relaxed)
}

pub fn network(metered: bool) {
    METERED.store(metered, Ordering::Relaxed);
    if let Ok(d) = daemon() {
        d.network(metered);
    }
}

pub fn ended(job: &Job, files: &[(PathBuf, i64)], tell: bool) {
    lock(&ENDED).push(messages::ended(job, files, tell));
}

/// New videos of a channel that aren't downloaded by themselves.
pub fn news(id: &str, title: String, text: String) {
    lock(&ENDED).push(messages::listed(id, title, text));
}

pub fn take_ended() -> Vec<messages::Ended> {
    std::mem::take(&mut *lock(&ENDED))
}

/// An app's stderr goes nowhere.
fn log_to_file() -> Result<()> {
    let path = paths::log_path()?;
    let f = std::fs::File::options().create(true).append(true).open(&path).with_context(|| format!("opening {}", path.display()))?;
    #[cfg(unix)]
    // SAFETY: replaces a descriptor nothing in the process relies on.
    if unsafe { libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&f), 2) } < 0 {
        return Err(std::io::Error::last_os_error()).context("redirecting the log");
    }
    #[cfg(not(unix))]
    drop(f);
    Ok(())
}
