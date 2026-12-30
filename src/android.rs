//! What the Android app calls. The app (android/) is a window and a
//! background service around this: the daemon runs in the app's own
//! process, and what's shown is its web interface.
//!
//! Where things go is said by GODL_* variables, set by the app before it
//! loads this.

use anyhow::Result;
use jni::{
    EnvUnowned,
    errors::ThrowRuntimeExAndDefault,
    objects::{JClass, JObject, JString},
    sys::{jboolean, jlong},
};

use crate::phone::{self, daemon};

/// Thrown at Java as a RuntimeException.
#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("{0:#}")]
    Godl(#[from] anyhow::Error),
    #[error(transparent)]
    Java(#[from] jni::errors::Error),
}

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
        let a = phone::start(false)?;
        Ok(env.new_string(if a.username.is_empty() { a.address } else { format!("{}\n{}\n{}", a.address, a.username, a.password) })?)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// `static native String status()`: a [`messages::Status`], or nothing if
/// godl isn't running.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_status<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) -> JString<'l> {
    env.with_env(|env| -> Result<_, Failure> {
        let status = phone::status();
        Ok(env.new_string(status.map(|s| serde_json::to_string(&s).unwrap_or_default()).unwrap_or_default())?)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// `static native void all(boolean go)`: resumes or pauses every download.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_all<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>, go: jboolean) {
    env.with_env(|_| -> Result<_, Failure> { Ok(phone::all(go)?) }).resolve::<ThrowRuntimeExAndDefault>()
}

/// `static native void again(String job)`: tries again one that failed.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_again<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>, job: JString<'l>) {
    env.with_env(|env| -> Result<_, Failure> {
        let id = job.try_to_string(env)?;
        Ok(phone::again(&id)?)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// `static native void network(boolean metered)`
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_network<'l>(_: EnvUnowned<'l>, _: JClass<'l>, metered: jboolean) {
    phone::network(metered);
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
        phone::runtime()?.block_on(d.follow_now());
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// `static native String nextFrame()`: waits for a file that a picture of is
/// wanted, and answers with where that is to go and the file, on two lines.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_nextFrame<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) -> JString<'l> {
    env.with_env(|env| -> Result<_, Failure> { Ok(env.new_string(phone::frames::next())?) }).resolve::<ThrowRuntimeExAndDefault>()
}

/// `static native void frameMade(String out)`: that's done, whether there's
/// a picture now or not.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_frameMade<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>, out: JString<'l>) {
    env.with_env(|env| -> Result<_, Failure> {
        let out = out.try_to_string(env)?;
        phone::frames::made(&out);
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// `static native String ended()`: a list of [`messages::Ended`], those since
/// the last call.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_haritejakoduri_godl_Native_ended<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) -> JString<'l> {
    env.with_env(|env| -> Result<_, Failure> { Ok(env.new_string(serde_json::to_string(&phone::take_ended()).unwrap_or_default())?) })
        .resolve::<ThrowRuntimeExAndDefault>()
}
