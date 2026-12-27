//! yt-dlp as a program of the app's: Python, told where its modules are.
//! android/python/launch.py goes on from there.
//!
//! Android only runs programs that came with the app, and only unpacks
//! what's named like a library. So this is libytdlp.so.

use std::{
    env,
    ffi::{CString, c_char, c_int, c_void},
    os::unix::ffi::OsStringExt,
};

#[link(name = "python3.14")]
unsafe extern "C" {
    fn Py_BytesMain(argc: c_int, argv: *const *const c_char) -> c_int;
    fn PyImport_AppendInittab(name: *const c_char, init: unsafe extern "C" fn() -> *mut c_void) -> c_int;
}

unsafe extern "C" {
    fn PyInit_zlib() -> *mut c_void;
}

fn main() {
    let modules = format!("{}/assets/python", env::var("GODL_APK").expect("GODL_APK is set by the app"));
    let mut given = env::args_os().map(|a| CString::new(a.into_vec()).expect("arguments have no NUL"));
    // Our own path comes first. Without it Python takes itself for a part of
    // an app, and writes to the system's log instead of to whoever ran it.
    let own = given.next().into_iter().chain([c"-c".into(), c"import launch; launch.run()".into()]);
    let args: Vec<CString> = own.chain(given).collect();
    let mut argv: Vec<_> = args.iter().map(|a| a.as_ptr()).collect();
    argv.push(std::ptr::null());
    // SAFETY: there's no other thread yet, and argv outlives the call.
    let status = unsafe {
        env::set_var("PYTHONPATH", &modules);
        env::set_var("PYTHONHOME", &modules); // it isn't to look for one
        env::set_var("PYTHONSAFEPATH", "1");
        env::set_var("PYTHONNOUSERSITE", "1");
        // Unpacks the modules, so it can't be one of those itself.
        PyImport_AppendInittab(c"zlib".as_ptr(), PyInit_zlib);
        Py_BytesMain(args.len() as c_int, argv.as_ptr())
    };
    std::process::exit(status);
}
