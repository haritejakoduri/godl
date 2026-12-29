//! The browsers on this computer whose sign-in yt-dlp can use. godl only
//! looks for the folders they keep their profiles in: reading what's in
//! them is yt-dlp's, and only once the user has chosen one.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{
    paths,
    store::{JobOptions, Store},
};

/// What yt-dlp calls them, and what they're called.
pub const KNOWN: [(&str, &str); 8] = [
    ("firefox", "Firefox"),
    ("chrome", "Chrome"),
    ("edge", "Edge"),
    ("safari", "Safari"),
    ("brave", "Brave"),
    ("vivaldi", "Vivaldi"),
    ("opera", "Opera"),
    ("chromium", "Chromium"),
];

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Browser {
    pub id: &'static str,
    pub name: &'static str,
}

/// The name of one that can be chosen.
pub fn name(id: &str) -> Option<&'static str> {
    KNOWN.iter().find(|(known, _)| *known == id).map(|(_, name)| *name)
}

/// Where one keeps its profiles, from its user's folders. yt-dlp looks in
/// the first of them by itself, and has to be told of the others.
const LINUX: [(&str, &str, bool); 21] = [
    ("firefox", "~/.mozilla/firefox", true),
    ("firefox", "$config/mozilla/firefox", false),
    ("firefox", "~/snap/firefox/common/.mozilla/firefox", false),
    ("firefox", "~/.var/app/org.mozilla.firefox/.mozilla/firefox", false),
    ("firefox", "~/.var/app/org.mozilla.firefox/config/mozilla/firefox", false),
    ("chrome", "$config/google-chrome", true),
    ("chrome", "~/.var/app/com.google.Chrome/config/google-chrome", false),
    ("edge", "$config/microsoft-edge", true),
    ("edge", "~/.var/app/com.microsoft.Edge/config/microsoft-edge", false),
    ("brave", "$config/BraveSoftware/Brave-Browser", true),
    ("brave", "~/snap/brave/current/.config/BraveSoftware/Brave-Browser", false),
    ("brave", "~/.var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser", false),
    ("vivaldi", "$config/vivaldi", true),
    ("vivaldi", "~/snap/vivaldi/current/.config/vivaldi", false),
    ("vivaldi", "~/.var/app/com.vivaldi.Vivaldi/config/vivaldi", false),
    ("opera", "$config/opera", true),
    ("opera", "~/snap/opera/current/.config/opera", false),
    ("opera", "~/.var/app/com.opera.Opera/config/opera", false),
    ("chromium", "$config/chromium", true),
    ("chromium", "~/snap/chromium/common/chromium", false),
    ("chromium", "~/.var/app/org.chromium.Chromium/config/chromium", false),
];

const MACOS: [(&str, &str, bool); 9] = [
    ("firefox", "~/Library/Application Support/Firefox/Profiles", true),
    ("chrome", "~/Library/Application Support/Google/Chrome", true),
    ("edge", "~/Library/Application Support/Microsoft Edge", true),
    ("safari", "~/Library/Containers/com.apple.Safari", true),
    ("safari", "~/Library/Safari", true),
    ("brave", "~/Library/Application Support/BraveSoftware/Brave-Browser", true),
    ("vivaldi", "~/Library/Application Support/Vivaldi", true),
    ("opera", "~/Library/Application Support/com.operasoftware.Opera", true),
    ("chromium", "~/Library/Application Support/Chromium", true),
];

const WINDOWS: [(&str, &str, bool); 8] = [
    ("firefox", "%APPDATA%/Mozilla/Firefox/Profiles", true),
    // From Microsoft's store.
    ("firefox", "%LOCALAPPDATA%/Packages/Mozilla.Firefox_n80bbvh6b1yt2/LocalCache/Roaming/Mozilla/Firefox/Profiles", false),
    ("chrome", "%LOCALAPPDATA%/Google/Chrome/User Data", true),
    ("edge", "%LOCALAPPDATA%/Microsoft/Edge/User Data", true),
    ("brave", "%LOCALAPPDATA%/BraveSoftware/Brave-Browser/User Data", true),
    ("vivaldi", "%LOCALAPPDATA%/Vivaldi/User Data", true),
    ("opera", "%APPDATA%/Opera Software/Opera Stable", true),
    ("chromium", "%LOCALAPPDATA%/Chromium/User Data", true),
];

/// Those of a system whose folder is there, each once: which, where, and
/// whether yt-dlp finds it by itself.
fn found_in(os: &str, env: &dyn Fn(&str) -> Option<String>) -> Vec<(Browser, PathBuf, bool)> {
    let all: &[(&str, &str, bool)] = match os {
        "linux" | "freebsd" => &LINUX,
        "macos" => &MACOS,
        "windows" => &WINDOWS,
        _ => &[],
    };
    let set = |k: &str| env(k).filter(|v| !v.is_empty());
    let place = |p: &str| -> Option<PathBuf> {
        let (base, rest) = p.split_once('/')?;
        let base = match base {
            "~" => PathBuf::from(set("HOME")?),
            "$config" => set("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| Some(Path::new(&set("HOME")?).join(".config")))?,
            var => PathBuf::from(set(var.trim_matches('%'))?),
        };
        Some(rest.split('/').fold(base, |dir, part| dir.join(part)))
    };
    let mut found = vec![];
    for (id, name) in KNOWN {
        let its = all.iter().filter(|(of, ..)| *of == id);
        let there = its.filter_map(|(_, p, plain)| Some((place(p)?, *plain))).find(|(p, _)| p.is_dir());
        found.extend(there.map(|(p, plain)| (Browser { id, name }, p, plain)));
    }
    found
}

fn here() -> Vec<(Browser, PathBuf, bool)> {
    // An app can't see another's files.
    if paths::on_phone() { vec![] } else { found_in(std::env::consts::OS, &|k| std::env::var(k).ok()) }
}

/// The ones to choose from: none in a phone's app.
pub fn found() -> Vec<Browser> {
    here().into_iter().map(|(b, ..)| b).collect()
}

/// What yt-dlp's --cookies-from-browser is given for one of those known.
fn arg(id: &str, here: &[(Browser, PathBuf, bool)]) -> String {
    match here.iter().find(|(b, ..)| b.id == id) {
        Some((_, path, false)) => format!("{id}:{}", paths::to_string(path)),
        _ => id.into(),
    }
}

/// The options with the sign-in of the browser that's chosen in the
/// settings, unless they've one of their own.
pub fn signed_in(o: &JobOptions, with: &str) -> JobOptions {
    let mut o = o.clone();
    let cookie = |h: &String| h.split(':').next().is_some_and(|name| name.trim().eq_ignore_ascii_case("cookie"));
    let own = !o.cookies_file.is_empty() || !o.cookies_from_browser.is_empty() || o.headers.iter().any(cookie);
    if !own && !paths::on_phone() && name(with).is_some() {
        o.cookies_from_browser = arg(with, &here());
    }
    o
}

/// The one that's chosen, for a command that runs yt-dlp by itself. The
/// daemon needn't be running for that.
pub fn chosen() -> String {
    let saved = || {
        let db = paths::db_path().ok().filter(|p| p.is_file())?;
        Store::open(&db).ok()?.settings().ok()
    };
    if cfg!(test) { String::new() } else { saved().map(|s| s.sign_in_with).unwrap_or_default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there(os: &str, dirs: &[&str]) -> Vec<(&'static str, String)> {
        let t = tempfile::tempdir().unwrap();
        dirs.iter().for_each(|d| std::fs::create_dir_all(t.path().join(d)).unwrap());
        let env = |k: &str| match k {
            "HOME" => Some(paths::to_string(t.path())),
            "APPDATA" => Some(paths::to_string(&t.path().join("Roaming"))),
            "LOCALAPPDATA" => Some(paths::to_string(&t.path().join("Local"))),
            _ => Some(String::new()),
        };
        let found = found_in(os, &env);
        let root = paths::to_string(t.path());
        found.iter().map(|(b, ..)| (b.id, arg(b.id, &found).replace(&root, "~").replace('\\', "/"))).collect()
    }

    #[test]
    fn finds_those_with_a_profile() {
        assert!(there("linux", &[]).is_empty());
        assert_eq!(
            there("linux", &[".config/google-chrome", ".mozilla/firefox", "snap/firefox/common/.mozilla/firefox", ".config/vlc"]),
            [("firefox", "firefox".into()), ("chrome", "chrome".into())]
        );
        // Where yt-dlp doesn't look by itself.
        assert_eq!(
            there("linux", &["snap/chromium/common/chromium", ".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser"]),
            [
                ("brave", "brave:~/.var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser".into()),
                ("chromium", "chromium:~/snap/chromium/common/chromium".into())
            ]
        );
        assert_eq!(
            there("macos", &["Library/Safari", "Library/Application Support/Microsoft Edge"]),
            [("edge", "edge".into()), ("safari", "safari".into())]
        );
        assert_eq!(
            there("windows", &["Local/Google/Chrome/User Data", "Roaming/Mozilla/Firefox/Profiles"]),
            [("firefox", "firefox".into()), ("chrome", "chrome".into())]
        );
        assert!(there("android", &[".mozilla/firefox"]).is_empty() && there("ios", &["Library/Safari"]).is_empty());
    }

    #[test]
    fn a_job_keeps_its_own_cookies() {
        let with = |o: JobOptions| signed_in(&o, "safari").cookies_from_browser;
        assert_eq!(with(JobOptions::default()), "safari");
        assert_eq!(with(JobOptions { headers: vec!["Referer: cookie".into()], ..Default::default() }), "safari");
        assert_eq!(with(JobOptions { cookies_from_browser: "edge".into(), ..Default::default() }), "edge");
        assert_eq!(with(JobOptions { cookies_file: "/c".into(), ..Default::default() }), "");
        assert_eq!(with(JobOptions { headers: vec!["cookie: a=b".into()], ..Default::default() }), "");
        // Only what's known is ever passed on.
        for no in ["", "firefox:/etc", "--exec", "Firefox"] {
            assert_eq!(signed_in(&JobOptions::default(), no).cookies_from_browser, "", "{no}");
        }
    }
}
