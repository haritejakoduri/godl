//! Opens the dashboard in a terminal window, the tray having none.

use std::{path::Path, process::{Command, Stdio}};

use anyhow::{Result, bail};

use crate::paths;

pub fn open_dashboard() -> Result<()> {
    try_each(&candidates(&paths::to_string(&paths::current_exe()?)))
}

/// There's no one way to a terminal on Linux: first the one the user chose
/// (as Debian and Ubuntu record it), then each desktop's own, then those
/// people install, then xterm.
#[cfg(target_os = "linux")]
fn candidates(exe: &str) -> Vec<Vec<String>> {
    let joined = format!("{} status", sh_quote(exe));
    [
        &["x-terminal-emulator", "-e", exe, "status"][..],
        &["gnome-terminal", "--", exe, "status"],
        &["konsole", "-e", exe, "status"],
        &["xfce4-terminal", "-e", &joined],
        &["kitty", exe, "status"],
        &["alacritty", "-e", exe, "status"],
        &["wezterm", "start", "--", exe, "status"],
        &["foot", exe, "status"],
        &["xterm", "-e", exe, "status"],
    ]
    .map(|c| c.iter().map(|s| s.to_string()).collect())
    .into()
}

/// The empty argument is the window's title, which "start" would otherwise
/// take a quoted path for.
#[cfg(windows)]
fn candidates(exe: &str) -> Vec<Vec<String>> {
    vec![["cmd", "/c", "start", "", exe, "status"].map(String::from).into()]
}

/// AppleScript, because "open" can't hand a new window a command line.
#[cfg(target_os = "macos")]
fn candidates(exe: &str) -> Vec<Vec<String>> {
    vec![vec!["osascript".into(), "-e".into(), apple_script(exe)]]
}

/// Starts the first of these that's installed.
fn try_each(candidates: &[Vec<String>]) -> Result<()> {
    let mut failed = vec![];
    for argv in candidates {
        let Some(program) = paths::look_path(&argv[0]) else { continue };
        match spawn(&program, &argv[1..]) {
            Ok(()) => return Ok(()),
            Err(e) => failed.push(format!("{}: {e}", argv[0])),
        }
    }
    if !failed.is_empty() {
        bail!("no terminal emulator would start ({})", failed.join("; "));
    }
    bail!("no terminal emulator found to open the dashboard in")
}

fn spawn(program: &Path, args: &[String]) -> std::io::Result<()> {
    let mut child =
        Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    // Reaped, or each window ever opened would leave a zombie behind.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Two layers of quoting: for the shell "do script" hands its text to, then
/// for the AppleScript string that text is in.
#[cfg(any(target_os = "macos", test))]
fn apple_script(exe: &str) -> String {
    let command = format!("{} status", sh_quote(exe)).replace('\\', r"\\").replace('"', "\\\"");
    format!("tell application \"Terminal\"\n\tactivate\n\tdo script \"{command}\"\nend tell")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_script_quotes_awkward_paths() {
        assert!(apple_script("/Users/o'brien/My Apps/godl").contains(r"'/Users/o'\\''brien/My Apps/godl' status"));
        let s = apple_script("/tmp/a\"b\\c/godl");
        assert!(s.contains("do script \"'/tmp/a\\\"b\\\\c/godl' status\""), "{s}");
    }

    #[test]
    fn nothing_installed_is_an_error() {
        assert!(try_each(&[vec!["godl-no-such-terminal".into()]]).is_err());
    }
}
