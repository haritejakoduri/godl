//! What the Android app calls. The app (android/) is a window and a
//! background service around this: the daemon runs in the app's own
//! process, and what's shown is its web interface.
//!
//! Where things go is said by GODL_* variables, set by the app before it
//! loads this.

use std::{
    os::fd::AsRawFd,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use jni::{
    EnvUnowned,
    errors::ThrowRuntimeExAndDefault,
    objects::{JClass, JObject, JString},
    sys::{jboolean, jlong},
};
use tokio::runtime::Runtime;

use crate::{
    cmd::web::{self, Web},
    daemon::{
        self, Daemon, client,
        protocol::{Cmd, Request},
    },
    messages, paths,
    store::Job,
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

/// `static native String status()`: a [`messages::Status`], or nothing if
/// godl isn't running.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_status<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) -> JString<'l> {
    env.with_env(|env| -> Result<_, Failure> {
        let status = daemon().map(|d| messages::status(&d.snapshot(), d.shared().as_ref()).with_tv(d.cast.showed()));
        // What goes to another device or comes from one keeps the app going too.
        let moving = daemon().is_ok_and(|d| d.devices.busy());
        let status = status.map(|s| {
            if moving {
                messages::Status { busy: s.busy + 1, title: if s.busy == 0 { "Files between your devices".into() } else { s.title }, ..s }
            } else {
                s
            }
        });
        Ok(env.new_string(status.map(|s| serde_json::to_string(&s).unwrap_or_default()).unwrap_or_default())?)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// `static native void all(boolean go)`: resumes or pauses every download.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_all<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>, go: jboolean) {
    env.with_env(|_| -> Result<_, Failure> { Ok(call(Request::new(if go { Cmd::ResumeAll } else { Cmd::PauseAll }))?) })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// `static native void again(String job)`: tries again one that failed.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_again<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>, job: JString<'l>) {
    env.with_env(|env| -> Result<_, Failure> {
        let id = job.try_to_string(env)?;
        let jobs = daemon()?.snapshot();
        let job = jobs.iter().find(|j| j.job.id == id).context("it isn't there any more")?;
        Ok(call(Request::job(messages::again(&job.job), &id))?)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// Whether the network costs, also from before the daemon runs.
static METERED: AtomicBool = AtomicBool::new(false);

pub fn metered() -> bool {
    METERED.load(Ordering::Relaxed)
}

/// `static native void network(boolean metered)`
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_network<'l>(_: EnvUnowned<'l>, _: JClass<'l>, metered: jboolean) {
    METERED.store(metered, Ordering::Relaxed);
    if let Ok(d) = daemon() {
        d.network(metered);
    }
}

/// `static native void look()`: starts what's due by now.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_look<'l>(_: EnvUnowned<'l>, _: JClass<'l>) {
    if let Ok(d) = daemon() {
        d.look_at_held();
    }
}

/// `static native void unshare()`: ends the sharing of a folder.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_unshare<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) {
    env.with_env(|_| -> Result<_, Failure> { Ok(daemon()?.stop_share()) }).resolve::<ThrowRuntimeExAndDefault>()
}

/// Those that have come to an end since the app last asked.
static ENDED: Mutex<Vec<messages::Ended>> = Mutex::new(vec![]);

pub fn ended(job: &Job, files: &[(PathBuf, i64)], tell: bool) {
    ENDED.lock().unwrap().push(messages::ended(job, files, tell));
}

/// New videos of a channel that aren't downloaded by themselves.
pub fn news(id: &str, title: String, text: String) {
    ENDED.lock().unwrap().push(messages::listed(id, title, text));
}

/// `static native long followDue()`: when to look for new videos next, in
/// Unix time, or 0.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_followDue<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) -> jlong {
    env.with_env(|_| -> Result<_, Failure> { Ok(daemon().map_or(0, |d| d.follow_due())) }).resolve::<ThrowRuntimeExAndDefault>()
}

/// `static native void follow()`: looks for them if it's time to, and
/// returns once that's done.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_follow<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) {
    env.with_env(|_| -> Result<_, Failure> {
        let d = daemon()?;
        RUNTIME.get().context("godl isn't running")?.block_on(d.follow_now());
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// `static native String ended()`: a list of [`messages::Ended`], those since
/// the last call.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_ended<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) -> JString<'l> {
    env.with_env(|env| -> Result<_, Failure> {
        let all = std::mem::take(&mut *ENDED.lock().unwrap());
        Ok(env.new_string(serde_json::to_string(&all).unwrap_or_default())?)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// The daemon in this process, for what there's no command for.
static DAEMON: Mutex<Weak<Daemon>> = Mutex::new(Weak::new());

pub fn runs(d: &Arc<Daemon>) {
    *DAEMON.lock().unwrap() = Arc::downgrade(d);
}

fn daemon() -> Result<Arc<Daemon>> {
    DAEMON.lock().unwrap().upgrade().context("godl isn't running")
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

fn call(req: Request) -> Result<()> {
    RUNTIME.get().context("godl isn't running")?.block_on(client::call(req)).map(drop)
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
