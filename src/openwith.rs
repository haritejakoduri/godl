//! Has magnet links and .torrent files open in godl, for this user and only
//! once asked to: another program may have them already, and keeps them
//! unless the user says otherwise. Each runs "godl open".
//!
//! Not on macOS: a link comes there as an event to an application that's
//! running, which the script in godl's bundle can't hear.

use anyhow::Result;
use serde::Serialize;

/// Who opens them now.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Who {
    /// Whether that can be changed here at all.
    pub possible: bool,
    /// godl does.
    pub on: bool,
    /// Another program does, or some of them.
    pub other: String,
}

pub fn who() -> Who {
    imp::who()
}

/// Makes it godl. Who it was before gets them back once it's turned off.
pub fn turn_on() -> Result<()> {
    imp::turn_on()
}

pub fn turn_off() -> Result<()> {
    imp::turn_off()
}

#[cfg(target_os = "linux")]
mod imp {
    use std::{
        env, fs,
        path::{Path, PathBuf},
        process::Command,
    };

    use anyhow::{Context, Result};

    use super::Who;
    use crate::{
        desktop::{exec_quote, remove_file},
        paths, process,
    };

    const OWN: &str = "godl-open.desktop";
    const KINDS: [&str; 2] = ["x-scheme-handler/magnet", "application/x-bittorrent"];
    const SECTION: &str = "[Default Applications]";
    /// Who had them before, in mimeapps.list's own form.
    const BEFORE: &str = "[godl]";

    /// Where things are for this user.
    struct Dirs {
        data: PathBuf,
        config: PathBuf,
    }

    impl Dirs {
        fn own() -> Result<Self> {
            let of = |var: &str, or: &str| match env::var_os(var) {
                Some(v) if !v.is_empty() => Ok(PathBuf::from(v)),
                _ => anyhow::Ok(paths::home_dir()?.join(or)),
            };
            Ok(Self { data: of("XDG_DATA_HOME", ".local/share")?, config: of("XDG_CONFIG_HOME", ".config")? })
        }

        fn list(&self) -> PathBuf {
            self.config.join("mimeapps.list")
        }

        fn entry(&self) -> PathBuf {
            self.data.join("applications").join(OWN)
        }
    }

    /// The value of `key` in one section of such a file.
    fn value<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
        let mut inside = false;
        text.lines().map(str::trim).find_map(|l| {
            if l.starts_with('[') {
                inside = l == section;
            }
            let (k, v) = l.split_once('=').filter(|_| inside)?;
            (k.trim() == key).then(|| v.trim())
        })
    }

    /// The file with that value changed, or taken out, and nothing else.
    fn with(text: &str, section: &str, key: &str, to: Option<&str>) -> String {
        let (mut out, mut inside, mut line) = (vec![], false, to.map(|v| format!("{key}={v}")));
        for l in text.lines() {
            let t = l.trim();
            if t.starts_with('[') {
                inside = t == section;
            } else if inside && t.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
                continue;
            }
            out.push(l.to_string());
            if t == section {
                out.extend(line.take());
            }
        }
        if let Some(line) = line {
            out.extend([section.to_string(), line]);
        }
        out.join("\n") + "\n"
    }

    fn read(path: &Path) -> Result<String> {
        match fs::read_to_string(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            r => r.with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Whom the system says, which knows more places than godl does.
    fn ask(kind: &str) -> Option<String> {
        let out = Command::new("xdg-mime").args(["query", "default", kind]).output().ok()?;
        let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
        id.ends_with(".desktop").then_some(id)
    }

    /// What a program is called.
    fn name(id: &str, data: &Path) -> String {
        let all = env::var("XDG_DATA_DIRS").unwrap_or_default();
        let all = if all.is_empty() { "/usr/local/share:/usr/share".into() } else { all };
        let dirs = [data.to_path_buf()].into_iter().chain(all.split(':').map(PathBuf::from));
        let text = dirs.filter_map(|d| fs::read_to_string(d.join("applications").join(id)).ok()).next().unwrap_or_default();
        value(&text, "[Desktop Entry]", "Name").unwrap_or(id.trim_end_matches(".desktop")).into()
    }

    pub fn who() -> Who {
        Dirs::own().map(|d| who_in(&d, &ask)).unwrap_or_default()
    }

    fn who_in(d: &Dirs, ask: &dyn Fn(&str) -> Option<String>) -> Who {
        let list = read(&d.list()).unwrap_or_default();
        let now = KINDS.map(|k| match value(&list, SECTION, k) {
            Some(v) => v.split(';').find(|s| !s.is_empty()).map(String::from),
            None => ask(k),
        });
        Who {
            possible: true,
            on: d.entry().exists() && now.iter().all(|n| n.as_deref() == Some(OWN)),
            other: now.iter().flatten().find(|n| *n != OWN).map(|n| name(n, &d.data)).unwrap_or_default(),
        }
    }

    pub fn turn_on() -> Result<()> {
        let exe = process::current_exe()?;
        turn_on_in(&Dirs::own()?, &paths::to_string(&exe.canonicalize().unwrap_or(exe)))
    }

    fn turn_on_in(d: &Dirs, exe: &str) -> Result<()> {
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName=godl\nComment=Add a torrent to godl\nTryExec={exe}\nExec={} open %u\nIcon=godl\n\
             Terminal=false\nNoDisplay=true\nMimeType={};\n",
            exec_quote(exe),
            KINDS.join(";"),
        );
        fs::create_dir_all(d.data.join("applications"))?;
        fs::write(d.entry(), entry)?;
        let _ = Command::new("update-desktop-database").arg(d.data.join("applications")).output();
        change(d, |text| {
            KINDS.iter().fold(text, |text, k| {
                let had = value(&text, SECTION, k).filter(|v| v.split(';').next() != Some(OWN)).map(String::from);
                let text = with(&text, SECTION, k, Some(OWN));
                match had {
                    Some(had) => with(&text, BEFORE, k, Some(&had)),
                    None => text,
                }
            })
        })
    }

    pub fn turn_off() -> Result<()> {
        turn_off_in(&Dirs::own()?)
    }

    fn turn_off_in(d: &Dirs) -> Result<()> {
        remove_file(&d.entry())?;
        if !d.list().exists() {
            return Ok(());
        }
        change(d, |text| {
            let text = KINDS.iter().fold(text, |text, k| {
                let had = value(&text, BEFORE, k).map(String::from);
                // Someone else's by now.
                let ours = value(&text, SECTION, k).is_some_and(|v| v.split(';').next() == Some(OWN));
                let text = with(&text, BEFORE, k, None);
                if ours { with(&text, SECTION, k, had.as_deref()) } else { text }
            });
            text.replace(&format!("{BEFORE}\n"), "")
        })
    }

    fn change(d: &Dirs, f: impl FnOnce(String) -> String) -> Result<()> {
        let path = d.list();
        // Some keep it elsewhere and link to it.
        let path = path.canonicalize().unwrap_or(path);
        let text = f(read(&path)?);
        fs::create_dir_all(&d.config)?;
        let new = paths::with_suffix(&path, ".godl");
        fs::write(&new, text)?;
        fs::rename(&new, &path).with_context(|| format!("writing {}", path.display()))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn takes_them_over_and_gives_them_back() {
            let t = tempfile::tempdir().unwrap();
            let d = Dirs { data: t.path().join("data"), config: t.path().join("config") };
            let nobody = |_: &str| None;
            assert_eq!(who_in(&d, &nobody), Who { possible: true, ..Default::default() });
            assert_eq!(who_in(&d, &|_| Some("org.x.Torrents.desktop".into())).other, "org.x.Torrents");

            let before = "# mine\n[Added Associations]\nx-scheme-handler/magnet=a.desktop;\n\n[Default Applications]\ntext/html=b.desktop\n\
                          x-scheme-handler/magnet=qb.desktop;tr.desktop\n";
            fs::create_dir_all(&d.config).unwrap();
            fs::create_dir_all(d.data.join("applications")).unwrap();
            fs::write(d.data.join("applications/qb.desktop"), "[Desktop Entry]\nName=qBittorrent\n[Desktop Action x]\nName=No\n").unwrap();
            fs::write(d.list(), before).unwrap();
            assert_eq!(who_in(&d, &nobody), Who { possible: true, on: false, other: "qBittorrent".into() });

            for _ in 0..2 {
                turn_on_in(&d, "/opt/my apps/godl").unwrap();
                assert_eq!(who_in(&d, &nobody), Who { possible: true, on: true, other: String::new() });
            }
            let entry = fs::read_to_string(d.entry()).unwrap();
            assert!(entry.contains("\nExec=\"/opt/my apps/godl\" open %u\n"), "{entry}");
            assert!(entry.contains("\nMimeType=x-scheme-handler/magnet;application/x-bittorrent;\n"), "{entry}");

            turn_off_in(&d).unwrap();
            assert!(!d.entry().exists());
            let after = fs::read_to_string(d.list()).unwrap();
            assert_eq!(value(&after, SECTION, KINDS[0]), Some("qb.desktop;tr.desktop"), "{after}");
            assert_eq!(value(&after, SECTION, KINDS[1]), None);
            assert!(
                after.contains("# mine\n[Added Associations]\nx-scheme-handler/magnet=a.desktop;\n") && !after.contains("godl"),
                "{after}"
            );
            turn_off_in(&d).unwrap();
        }

        /// Chosen in the meantime, another one stays.
        #[test]
        fn leaves_what_was_chosen_since() {
            let t = tempfile::tempdir().unwrap();
            let d = Dirs { data: t.path().join("data"), config: t.path().join("config") };
            turn_off_in(&d).unwrap();
            assert!(!d.list().exists());
            turn_on_in(&d, "/usr/bin/godl").unwrap();
            let text = fs::read_to_string(d.list()).unwrap();
            fs::write(d.list(), with(&text, SECTION, KINDS[0], Some("new.desktop"))).unwrap();
            assert_eq!(who_in(&d, &|_| None), Who { possible: true, on: false, other: "new".into() });
            turn_off_in(&d).unwrap();
            assert_eq!(value(&fs::read_to_string(d.list()).unwrap(), SECTION, KINDS[0]), Some("new.desktop"));
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::io;

    use anyhow::{Result, bail};
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};

    use super::Who;
    use crate::{paths, process, windows};

    const CLASSES: &str = r"Software\Classes";
    const OWN: &str = r"Software\godl";
    const APPS: &str = r"Software\RegisteredApplications";
    /// (what's opened, what it's called in the registry, godl's own name for it)
    const KINDS: [(&str, &str, &str); 2] = [("magnet", "magnet", "godl.magnet"), (".torrent", ".torrent", "godl.torrent")];

    fn user() -> RegKey {
        RegKey::predef(HKEY_CURRENT_USER)
    }

    fn command() -> Result<String> {
        Ok(format!("\"{}\" open \"%1\"", paths::to_string(&process::current_exe()?)))
    }

    pub fn who() -> Who {
        let ours = process::current_exe().map(|e| paths::to_string(&e).to_lowercase()).unwrap_or_default();
        let now = KINDS.map(|(what, ..)| windows::opened_by(what));
        let is_ours = |n: &(String, String)| n.0.to_lowercase() == ours;
        let other = now.iter().flatten().find(|n| !is_ours(n)).map(|n| n.1.clone()).unwrap_or_default();
        Who { possible: true, on: now.iter().all(|n| n.as_ref().is_some_and(is_ours)), other }
    }

    pub fn turn_on() -> Result<()> {
        let (user, command) = (user(), command()?);
        let class = |name: &str, text: &str| -> io::Result<RegKey> {
            let (key, _) = user.create_subkey(format!(r"{CLASSES}\{name}"))?;
            key.set_value("", &text)?;
            key.create_subkey(r"shell\open\command")?.0.set_value("", &command)?;
            Ok(key)
        };
        class(KINDS[0].2, "Magnet link")?.set_value("URL Protocol", &"")?;
        class(KINDS[1].2, "Torrent")?;
        // So that Windows offers godl among the default apps.
        let (own, _) = user.create_subkey(format!(r"{OWN}\Capabilities"))?;
        own.set_value("ApplicationName", &"godl")?;
        own.set_value("ApplicationDescription", &"Downloads files, videos and torrents")?;
        own.create_subkey("URLAssociations")?.0.set_value(KINDS[0].0, &KINDS[0].2)?;
        own.create_subkey("FileAssociations")?.0.set_value(KINDS[1].0, &KINDS[1].2)?;
        user.create_subkey(APPS)?.0.set_value("godl", &format!(r"{OWN}\Capabilities"))?;
        // And what it goes by where the user never chose one.
        let (before, _) = user.create_subkey(format!(r"{OWN}\Before"))?;
        let (magnet, _) = user.create_subkey(format!(r"{CLASSES}\magnet"))?;
        let (open, _) = magnet.create_subkey(r"shell\open\command")?;
        let (torrent, _) = user.create_subkey(format!(r"{CLASSES}\.torrent"))?;
        for (key, to, name) in [(&open, command.as_str(), KINDS[0].0), (&torrent, KINDS[1].2, KINDS[1].0)] {
            match key.get_value::<String, _>("") {
                Ok(had) if had != to => before.set_value(name, &had)?,
                _ => {}
            }
            key.set_value("", &to)?;
        }
        if magnet.get_raw_value("URL Protocol").is_err() {
            magnet.set_value("", &"URL:magnet")?;
            magnet.set_value("URL Protocol", &"")?;
        }
        torrent.create_subkey("OpenWithProgids")?.0.set_value(KINDS[1].2, &"")?;
        windows::associations_changed();
        let now = who();
        if !now.on {
            let by = if now.other.is_empty() { "another app".into() } else { format!("“{}”", now.other) };
            bail!("Windows still has {by} open these, and only you can change that: in its Settings, under Default apps, choose godl");
        }
        Ok(())
    }

    pub fn turn_off() -> Result<()> {
        let (user, command) = (user(), command()?);
        let before = user.open_subkey(format!(r"{OWN}\Before")).ok();
        let back = [(r"magnet\shell\open\command", command.as_str(), KINDS[0].0), (".torrent", KINDS[1].2, KINDS[1].0)];
        for (place, ours, name) in back {
            let Ok((key, _)) = user.create_subkey(format!(r"{CLASSES}\{place}")) else { continue };
            // Someone else's by now.
            if key.get_value::<String, _>("").is_ok_and(|v| v != ours) {
                continue;
            }
            match before.as_ref().and_then(|b| b.get_value::<String, _>(name).ok()) {
                Some(had) => key.set_value("", &had)?,
                None if name == "magnet" => gone(user.delete_subkey_all(format!(r"{CLASSES}\magnet")))?,
                None => gone(key.delete_value(""))?,
            }
        }
        if let Ok(progs) = user.open_subkey_with_flags(format!(r"{CLASSES}\.torrent\OpenWithProgids"), winreg::enums::KEY_SET_VALUE) {
            gone(progs.delete_value(KINDS[1].2))?;
        }
        for (.., class) in KINDS {
            gone(user.delete_subkey_all(format!(r"{CLASSES}\{class}")))?;
        }
        if let Ok(apps) = user.open_subkey_with_flags(APPS, winreg::enums::KEY_SET_VALUE) {
            gone(apps.delete_value("godl"))?;
        }
        gone(user.delete_subkey_all(OWN))?;
        windows::associations_changed();
        Ok(())
    }

    fn gone(r: io::Result<()>) -> io::Result<()> {
        r.or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    use anyhow::{Result, bail};

    use super::Who;

    pub fn who() -> Who {
        Who::default()
    }
    pub fn turn_on() -> Result<()> {
        bail!("that isn’t possible on this system")
    }
    pub fn turn_off() -> Result<()> {
        Ok(())
    }
}
