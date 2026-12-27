//! What the Android app calls. The app (android/) is a window and a
//! background service around this: the daemon runs in the app's own
//! process, and what's shown is its web interface.
//!
//! Where things go is said by GODL_* variables, set by the app before it
//! loads this.

use std::{
    os::fd::AsRawFd,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use jni::{
    EnvUnowned,
    errors::ThrowRuntimeExAndDefault,
    objects::{JClass, JObject, JString},
    sys::jboolean,
};
use serde::Serialize;
use tokio::runtime::Runtime;

use crate::{
    cmd::web::{self, Web},
    daemon::{
        self, client,
        protocol::{Cmd, JobView, Request, Response},
    },
    format, paths,
    store::Job,
    summary::{self, Summary},
    webui::is_media,
};

/// Thrown at Java as a RuntimeException.
#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("{0:#}")]
    Godl(#[from] anyhow::Error),
    #[error(transparent)]
    Java(#[from] jni::errors::Error),
}

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
/// Why the daemon isn't running, once it has stopped.
static STOPPED: Mutex<Option<String>> = Mutex::new(None);

/// `static native String start(Context app)`: starts the daemon unless it
/// is running, and returns the address of its web interface. If that wants a
/// username and password, they follow on lines of their own.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_start<'l>(
    mut env: EnvUnowned<'l>,
    _: JClass<'l>,
    app: JObject<'l>,
) -> JString<'l> {
    env.with_env(|env| -> Result<_, Failure> {
        // Certificates are checked by Android itself, in Java.
        rustls_platform_verifier::android::init_with_env(env, app)?;
        Ok(env.new_string(start()?)?)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// What the message says that stays there while the app is at work.
#[derive(Serialize)]
struct Status {
    /// How many jobs still have something to do.
    busy: usize,
    title: String,
    text: String,
    /// Whether anything is downloading right now, and how much of it is
    /// here in thousandths, or -1 if that's not known.
    moving: bool,
    part: i64,
    can_pause: bool,
    can_resume: bool,
}

/// `static native String status()`: a [`Status`], or nothing if the daemon
/// can't say.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_status<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) -> JString<'l> {
    env.with_env(|env| -> Result<_, Failure> {
        let status = call(Cmd::List).map(|r| serde_json::to_string(&status(&r.jobs)).unwrap_or_default());
        Ok(env.new_string(status.unwrap_or_default())?)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

fn status(jobs: &[JobView]) -> Status {
    let s = Summary::of(jobs);
    Status {
        busy: s.active + s.queued + s.seeding,
        title: s.headline(),
        text: if s.speed_bps > 0.0 { format::speed(s.speed_bps) } else { String::new() },
        moving: s.active > 0,
        part: if s.total > 0 { s.done * 1000 / s.total } else { -1 },
        can_pause: s.active + s.queued > 0,
        can_resume: s.paused > 0,
    }
}

/// `static native void all(boolean go)`: resumes or pauses every download.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_all<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>, go: jboolean) {
    env.with_env(|_| -> Result<_, Failure> { Ok(drop(call(if go { Cmd::ResumeAll } else { Cmd::PauseAll })?)) })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// A download that's here.
#[derive(Serialize)]
struct Finished {
    id: String,
    title: String,
    text: String,
    /// Whether the user wants to be told.
    tell: bool,
    /// All it made: the gallery only knows of files it's told about.
    files: Vec<String>,
    /// The one to open or share, which has a picture if any has.
    main: String,
    /// Whether that's something to watch or listen to.
    plays: bool,
}

/// What's finished since the app last asked.
static FINISHED: Mutex<Vec<Finished>> = Mutex::new(vec![]);

pub fn finished(job: &Job, files: Vec<(PathBuf, i64)>, tell: bool) {
    let (title, text) = summary::is_here(job);
    let plays = |p: &PathBuf| is_media(&paths::to_string(p));
    let main = files.iter().max_by_key(|(p, size)| (plays(p), *size)).map(|(p, _)| p.clone()).unwrap_or_default();
    FINISHED.lock().unwrap().push(Finished {
        id: job.id.clone(),
        title,
        text,
        tell,
        files: files.iter().map(|(p, _)| paths::to_string(p)).collect(),
        plays: plays(&main),
        main: paths::to_string(&main),
    });
}

/// `static native String finished()`: a list of [`Finished`], those since the
/// last call.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_finished<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) -> JString<'l> {
    env.with_env(|env| -> Result<_, Failure> {
        let all = std::mem::take(&mut *FINISHED.lock().unwrap());
        Ok(env.new_string(serde_json::to_string(&all).unwrap_or_default())?)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

fn start() -> Result<String> {
    let mut started = false;
    let rt = RUNTIME.get_or_init(|| {
        started = true;
        Runtime::new().expect("starting the async runtime")
    });
    if started {
        log_to_file()?;
        rt.spawn(async {
            let why = match daemon::run_foreground().await {
                Ok(()) => "it was stopped".into(),
                Err(e) => format!("{e:#}"),
            };
            crate::log!("daemon: {why}");
            *STOPPED.lock().unwrap() = Some(why);
        });
    }
    rt.block_on(async {
        let sock = paths::socket_path();
        for _ in 0..200 {
            if client::ping(&sock).await.is_some() {
                return web_address().await;
            }
            if let Some(why) = &*STOPPED.lock().unwrap() {
                bail!("godl isn't running: {why}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        bail!("godl didn't start (see {})", paths::log_path()?.display())
    })
}

/// Turns the web interface on if need be. Whether it's open to the network
/// too is left as the user has it.
async fn web_address() -> Result<String> {
    let before = client::call(Request::new(Cmd::GetSettings)).await?.settings.context("the daemon sent no settings")?;
    let s = Web::default().apply(before.clone(), || Err(anyhow!("the web interface has no password")))?;
    if s != before {
        client::call(Request { settings: Some(s.clone()), ..Request::new(Cmd::SetSettings) }).await?;
    }
    let port = web::port(&s);
    Ok(if s.webui_network {
        let scheme = if s.webui_https { "https" } else { "http" };
        format!("{scheme}://127.0.0.1:{port}/\n{}\n{}", s.webui_username, s.webui_password)
    } else {
        web::local_address(port)?
    })
}

fn call(cmd: Cmd) -> Result<Response> {
    RUNTIME.get().context("godl isn't running")?.block_on(client::call(Request::new(cmd)))
}

/// An app's stderr goes nowhere.
fn log_to_file() -> Result<()> {
    let path = paths::log_path()?;
    let f = std::fs::File::options().create(true).append(true).open(&path).with_context(|| format!("opening {}", path.display()))?;
    // SAFETY: replaces a descriptor nothing in the process relies on.
    if unsafe { libc::dup2(f.as_raw_fd(), 2) } < 0 {
        return Err(std::io::Error::last_os_error()).context("redirecting the log");
    }
    Ok(())
}
