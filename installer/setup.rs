//! What installing and uninstalling do, step by step.

use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, exit},
};

use anyhow::{Context, Result};
use godl::{desktop, version::VERSION};

use crate::{selftest, system};

pub static GODL_EXE: &[u8] = include_bytes!(env!("GODL_PAYLOAD"));

pub fn main() {
    let flag = |name: &str| env::args().skip(1).any(|a| a == name);
    if flag("-selftest") {
        return selftest::run();
    }
    let r = if flag("-uninstall") { uninstall() } else { install() };
    if let Err(e) = &r {
        println!("\nError: {e:#}");
    }
    // Started from Explorer, the window would be gone before it's read.
    ask("\nPress Enter to close this window... ");
    if r.is_err() {
        exit(1);
    }
}

fn ask(question: &str) -> String {
    print!("{question}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    line.trim().to_owned()
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn install_dir() -> Result<PathBuf> {
    if let Some(dir) = env_path("GODL_INSTALL_DIR") {
        return Ok(dir);
    }
    Ok(env_path("LOCALAPPDATA").context("%LOCALAPPDATA% is not set")?.join(r"Programs\godl"))
}

fn install() -> Result<()> {
    let dir = install_dir()?;
    let exe = dir.join("godl.exe");
    match installed_version(&exe).as_deref() {
        None => println!("Installing godl {VERSION}\n"),
        Some(VERSION) => println!("godl {VERSION} is already installed; reinstalling\n"),
        Some(old) => println!("Upgrading godl {old} -> {VERSION}\n"),
    }

    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    replace(&exe, GODL_EXE).with_context(|| format!("writing {}", exe.display()))?;
    println!("  wrote {}", exe.display());

    // A copy that stays, for uninstalling once the download is gone.
    let setup = dir.join("godl-setup.exe");
    if let Ok(own) = env::current_exe()
        && own != setup
    {
        let _ = fs::copy(own, &setup);
    }

    if system::add_to_path(&dir).context("updating PATH")? {
        println!("  added {} to your user PATH", dir.display());
    } else {
        println!("  already on your PATH");
    }
    // godl works in a terminal without the rest.
    match desktop::install_for(&exe) {
        Ok(()) => println!("  added a Start Menu shortcut"),
        Err(e) => println!("  warning: couldn't add a Start Menu shortcut: {e:#}"),
    }
    match system::register_uninstaller(&dir, &setup) {
        Ok(()) => println!("  registered with Windows Settings > Apps (uninstall from there works too)"),
        Err(e) => println!("  warning: couldn't register with Windows Settings > Apps: {e:#}"),
    }
    println!("\nDone. Open a NEW terminal window and run: godl --help");
    Ok(())
}

/// Windows won't let go of the file of a running program, which the daemon
/// may well be, but doesn't mind it being renamed.
fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    let old = path.with_extension("exe.old");
    let _ = fs::remove_file(&old);
    if fs::write(path, data).is_ok() {
        return Ok(());
    }
    fs::rename(path, &old)?;
    fs::write(path, data).inspect_err(|_| {
        let _ = fs::rename(&old, path);
    })
}

/// The version of a godl.exe, if it's there and says.
pub fn installed_version(exe: &Path) -> Option<String> {
    let out = Command::new(exe).arg("--version").output().ok()?;
    String::from_utf8_lossy(&out.stdout).split_whitespace().last().map(String::from)
}

fn uninstall() -> Result<()> {
    let dir = install_dir()?;
    println!("Uninstalling godl\n");

    // By name: the daemon, or a command someone has open right now, which
    // loses nothing by it.
    let stopped = system::stop_processes("godl.exe");
    if stopped > 0 {
        println!("  stopped {stopped} running godl.exe process(es)");
    }
    match system::remove_from_path(&dir) {
        Ok(true) => println!("  removed {} from your user PATH", dir.display()),
        Ok(false) => {}
        Err(e) => println!("  warning: couldn't update PATH: {e:#}"),
    }
    if let Err(e) = system::unregister_uninstaller() {
        println!("  warning: couldn't remove the Settings > Apps entry: {e:#}");
    }
    match desktop::remove() {
        Ok(()) => println!("  removed the Start Menu shortcut"),
        Err(e) => println!("  warning: couldn't remove the Start Menu shortcut: {e:#}"),
    }

    if let Some(data) = env_path("GODL_DATA_DIR").or_else(|| Some(env_path("USERPROFILE")?.join(r".local\share\godl")))
        && data.exists()
        && ask(&format!("\nAlso remove job history and cached yt-dlp/ffmpeg ({})? [y/N] ", data.display())).eq_ignore_ascii_case("y")
    {
        match fs::remove_dir_all(&data) {
            Ok(()) => println!("  removed {}", data.display()),
            Err(e) => println!("  warning: couldn't remove {}: {e}", data.display()),
        }
    }
    println!("\nRemoving installed files...");
    system::remove_dir_after_exit(&dir);
    Ok(())
}
