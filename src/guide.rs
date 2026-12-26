//! The end-user guide: one self-contained page inside the binary.

use std::process::Command;

use anyhow::{Context, Result};

use crate::process;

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
    process::spawn_detached(cmd.arg(target)).context("opening a browser")
}
