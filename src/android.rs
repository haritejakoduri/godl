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
    sys::jint,
};
use tokio::runtime::Runtime;

use crate::{
    cmd::web::{self, Web},
    daemon::{
        self, client,
        protocol::{Cmd, Request},
    },
    paths,
    store::JobStatus,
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

/// `static native int active()`: how many jobs still have something to do,
/// or -1 if the daemon can't say.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_active<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) -> jint {
    env.with_env(|_| -> Result<_, Failure> { Ok(active().unwrap_or(-1)) }).resolve::<ThrowRuntimeExAndDefault>()
}

/// Files finished since the app last asked.
static FINISHED: Mutex<Vec<String>> = Mutex::new(vec![]);

pub fn finished(files: impl IntoIterator<Item = PathBuf>) {
    FINISHED.lock().unwrap().extend(files.into_iter().map(|p| paths::to_string(&p)));
}

/// `static native String finished()`: the files finished since the last
/// call, each on a line of its own.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_finished<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) -> JString<'l> {
    env.with_env(|env| -> Result<_, Failure> {
        let files = std::mem::take(&mut *FINISHED.lock().unwrap());
        Ok(env.new_string(files.join("\n"))?)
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

fn active() -> Option<jint> {
    let rt = RUNTIME.get()?;
    let jobs = rt.block_on(client::call(Request::new(Cmd::List))).ok()?.jobs;
    Some(jobs.iter().filter(|j| matches!(j.job.status, JobStatus::Active | JobStatus::Queued | JobStatus::Seeding)).count() as jint)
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
