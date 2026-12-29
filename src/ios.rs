//! What the iPhone app calls: ios/godl.h says what each of these is for.
//! The app (ios/) is a window around this, as android/ is around
//! `android.rs`.
//!
//! Where things go is said by GODL_* variables, set by the app before it
//! calls any of these.

use std::{
    ffi::{CStr, CString, c_char},
    panic::{AssertUnwindSafe, catch_unwind},
};

use anyhow::Result;
use serde_json::json;

use crate::phone::{self, Address};

/// A panic mustn't leave Rust: it would end the app.
fn guard<T>(f: impl FnOnce() -> T, failed: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| failed())
}

/// For what has nobody to tell that it didn't work.
fn quietly(f: impl FnOnce() -> Result<()>) {
    guard(
        || {
            if let Err(e) = f() {
                crate::log!("app: {e:#}");
            }
        },
        || {},
    );
}

/// The app's from here on, until [`godl_free`].
fn give(s: String) -> *mut c_char {
    CString::new(s).unwrap_or_default().into_raw()
}

fn address(f: impl FnOnce() -> Result<Address>) -> *mut c_char {
    let why = |e: String| json!({ "error": e }).to_string();
    let answer = || f().map_or_else(|e| why(format!("{e:#}")), |a| json!(a).to_string());
    give(guard(answer, || why("godl has a bug, and couldn’t start because of it".into())))
}

#[unsafe(no_mangle)]
pub extern "C" fn godl_start() -> *mut c_char {
    address(|| phone::start(true))
}

#[unsafe(no_mangle)]
pub extern "C" fn godl_wake() -> *mut c_char {
    address(phone::wake)
}

#[unsafe(no_mangle)]
pub extern "C" fn godl_status() -> *mut c_char {
    let status = || phone::status().and_then(|s| serde_json::to_string(&s).ok()).unwrap_or_default();
    give(guard(status, String::new))
}

#[unsafe(no_mangle)]
pub extern "C" fn godl_ended() -> *mut c_char {
    give(guard(|| json!(phone::take_ended()).to_string(), || "[]".into()))
}

#[unsafe(no_mangle)]
pub extern "C" fn godl_all(go: bool) {
    quietly(|| phone::all(go));
}

/// # Safety
/// `job` is a C string, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn godl_again(job: *const c_char) {
    if job.is_null() {
        return;
    }
    // SAFETY: the caller's promise.
    let id = unsafe { CStr::from_ptr(job) }.to_string_lossy();
    quietly(|| phone::again(&id));
}

#[unsafe(no_mangle)]
pub extern "C" fn godl_network(metered: bool) {
    quietly(|| {
        phone::network(metered);
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn godl_look() {
    quietly(|| {
        let d = phone::daemon()?;
        // What's due is started as tasks of its runtime.
        let _on = phone::runtime()?.enter();
        d.look_at_held();
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn godl_unshare() {
    quietly(|| {
        phone::daemon()?.stop_share();
        Ok(())
    });
}

/// # Safety
/// `s` is null, or came from one of these and wasn't given back yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn godl_free(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: the caller's promise.
        drop(unsafe { CString::from_raw(s) });
    }
}
