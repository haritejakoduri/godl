//! The end-user guide: one self-contained page inside the binary.

use std::process::{Command, Stdio};

use anyhow::{Context, Result};

pub const HTML: &str = include_str!("guide.html");

/// Opens a URL or file in the user's default browser.
pub fn open_in_browser(target: &str) -> Result<()> {
    let mut cmd;
    if cfg!(windows) {
        cmd = Command::new("rundll32");
        cmd.arg("url.dll,FileProtocolHandler");
    } else if cfg!(target_os = "macos") {
        cmd = Command::new("open");
    } else {
        cmd = Command::new("xdg-open");
    }
    // The opener hands off to the browser; what it prints is noise.
    cmd.arg(target).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = cmd.spawn().context("opening a browser")?;
    // Some openers stay as long as the browser does. Something still has
    // to collect them, or each one lingers as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}
