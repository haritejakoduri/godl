//! Opens a page in a window of its own rather than a browser tab. Every
//! Chromium-family browser does that for --app=URL, which spares godl an
//! embedded web view on each platform. Safari and Firefox have nothing
//! like it.

use std::{path::PathBuf, process::Command};

use anyhow::Result;

use crate::{guide, paths, process};

/// The browser [`open`] would use for that, if there is one.
pub fn browser() -> Option<PathBuf> {
    let home = paths::home_dir().map(|h| paths::to_string(&h)).unwrap_or_default();
    let env = |k: &str| if k == "HOME" { Some(home.clone()) } else { std::env::var(k).ok() };
    // A bare name is looked up on PATH; a path is checked as it is.
    candidates(std::env::consts::OS, &env).iter().find_map(|c| paths::look_path(c))
}

/// Falls back to a tab in the default browser.
pub fn open(url: &str) -> Result<()> {
    // No --window-size: the browser remembers where the user left it.
    if browser().is_some_and(|exe| process::spawn_detached(Command::new(exe).arg(format!("--app={url}"))).is_ok()) {
        return Ok(());
    }
    guide::open_in_browser(url)
}

/// What to try, likeliest first.
fn candidates(os: &str, env: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let under = |roots: &[String], names: &[&str]| roots.iter().flat_map(|r| names.iter().map(move |n| format!("{r}{n}"))).collect();
    let set = |k: &str| env(k).filter(|v| !v.is_empty());
    match os {
        "macos" => {
            let mut roots = vec![String::new()];
            roots.extend(set("HOME"));
            under(
                &roots,
                &[
                    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
                    "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
                    "/Applications/Vivaldi.app/Contents/MacOS/Vivaldi",
                    "/Applications/Chromium.app/Contents/MacOS/Chromium",
                ],
            )
        }
        "windows" => {
            // Installed for the machine, as 32-bit, or for this user.
            let roots: Vec<String> = ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"].into_iter().filter_map(set).collect();
            under(
                &roots,
                &[
                    r"\Google\Chrome\Application\chrome.exe",
                    r"\Microsoft\Edge\Application\msedge.exe",
                    r"\BraveSoftware\Brave-Browser\Application\brave.exe",
                    r"\Vivaldi\Application\vivaldi.exe",
                    r"\Chromium\Application\chrome.exe",
                ],
            )
        }
        _ => [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
            "microsoft-edge-stable",
            "brave-browser",
            "vivaldi-stable",
        ]
        .map(String::from)
        .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_per_platform() {
        let env = |k: &str| match k {
            "HOME" => Some("/Users/u".into()),
            "ProgramFiles" => Some(r"C:\Program Files".into()),
            "LocalAppData" => Some(String::new()),
            _ => None,
        };
        let linux = candidates("linux", &env);
        assert!(linux.iter().all(|c| !c.contains('/')) && linux.contains(&"chromium".into()));
        assert_eq!(candidates("freebsd", &env), linux);
        let mac = candidates("macos", &env);
        // A bundle is a directory; only what's inside can be started.
        assert!(mac.iter().all(|c| c.starts_with('/') && c.contains("/Contents/MacOS/")));
        assert!(mac[0].starts_with("/Applications/") && mac.last().unwrap().starts_with("/Users/u/Applications/"));
        let win = candidates("windows", &env);
        assert_eq!(win[0], r"C:\Program Files\Google\Chrome\Application\chrome.exe");
        assert!(win.iter().all(|c| c.starts_with(r"C:\Program Files\")), "roots that aren't set drop out: {win:?}");
    }
}
