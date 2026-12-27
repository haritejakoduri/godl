//! Shows the tray icon at every login, by whatever means the platform has:
//! an XDG autostart entry on Linux, a LaunchAgent on macOS, the Run key on
//! Windows. All per user, so none needs an administrator.

use anyhow::Result;

/// Runs "<this godl> tray" at login. Doing it again rewrites the entry, which
/// is how one naming a godl that moved gets fixed.
pub fn install() -> Result<()> {
    imp::install()
}

/// No error if there's nothing to remove.
pub fn remove() -> Result<()> {
    imp::remove()
}

/// Whether there's an entry, and where.
pub fn status() -> Result<(bool, String)> {
    imp::status()
}

#[cfg(target_os = "linux")]
mod imp {
    use std::{env, fs, path::PathBuf};

    use anyhow::Result;

    use crate::{
        desktop::{exec_quote, remove_file},
        paths, process,
    };

    fn entry() -> Result<PathBuf> {
        let config = match env::var_os("XDG_CONFIG_HOME") {
            Some(v) if !v.is_empty() => v.into(),
            _ => paths::home_dir()?.join(".config"),
        };
        Ok(config.join("autostart/godl-tray.desktop"))
    }

    pub fn install() -> Result<()> {
        let path = entry()?;
        fs::create_dir_all(path.parent().unwrap())?;
        let exe = exec_quote(&paths::to_string(&process::current_exe()?));
        // The last two are the defaults, spelled out for any desktop that
        // thinks otherwise.
        let body = format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=godl tray\n\
             Comment=Show godl's download daemon in the system tray\n\
             Exec={exe} tray\n\
             Terminal=false\n\
             X-GNOME-Autostart-enabled=true\n"
        );
        Ok(fs::write(path, body)?)
    }

    pub fn remove() -> Result<()> {
        remove_file(&entry()?)
    }

    pub fn status() -> Result<(bool, String)> {
        let path = entry()?;
        Ok((path.try_exists()?, paths::to_string(&path)))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::{
        fs,
        path::{Path, PathBuf},
        process::Command,
    };

    use anyhow::Result;

    use crate::{desktop::remove_file, paths, process};

    fn entry() -> Result<PathBuf> {
        Ok(paths::home_dir()?.join(format!("Library/LaunchAgents/{}.plist", super::LABEL)))
    }

    /// Best effort, so the icon needn't wait for a login (or stay for one):
    /// the plist is what counts.
    fn launchctl(verb: &str, plist: &Path) {
        let _ = Command::new("launchctl").arg(verb).arg(plist).output();
    }

    pub fn install() -> Result<()> {
        let path = entry()?;
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, super::launch_agent(&paths::to_string(&process::current_exe()?)))?;
        launchctl("load", &path);
        Ok(())
    }

    pub fn remove() -> Result<()> {
        let path = entry()?;
        launchctl("unload", &path);
        remove_file(&path)
    }

    pub fn status() -> Result<(bool, String)> {
        let path = entry()?;
        Ok((path.try_exists()?, paths::to_string(&path)))
    }
}

/// launchd's name for the job, which the plist has to be called too.
#[cfg(any(target_os = "macos", test))]
const LABEL: &str = "com.godl.tray";

/// No KeepAlive: dismissing the icon mustn't bring it straight back.
#[cfg(any(target_os = "macos", test))]
fn launch_agent(exe: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key><string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{}</string>
		<string>tray</string>
	</array>
	<key>RunAtLoad</key><true/>
</dict>
</plist>
"#,
        quick_xml::escape::escape(exe)
    )
}

#[cfg(windows)]
mod imp {
    use std::io::ErrorKind;

    use anyhow::Result;
    use winreg::{
        RegKey,
        enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE},
    };

    use crate::{paths, process};

    /// Everything under here runs once at login.
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "godl-tray";

    pub fn install() -> Result<()> {
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey_with_flags(RUN, KEY_SET_VALUE)?;
        // Quoted, being a command line, and profile folders have spaces.
        Ok(key.set_value(NAME, &format!("\"{}\" tray", paths::to_string(&process::current_exe()?)))?)
    }

    pub fn remove() -> Result<()> {
        let removed = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_SET_VALUE).and_then(|k| k.delete_value(NAME));
        match removed {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    pub fn status() -> Result<(bool, String)> {
        let found =
            RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_QUERY_VALUE).and_then(|k| k.get_raw_value(NAME).map(drop));
        match found {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            r => Ok((r.is_ok(), format!(r"HKCU\{RUN}\{NAME}"))),
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod imp {
    use anyhow::{Result, bail};

    pub fn install() -> Result<()> {
        bail!("autostart is not supported on this platform")
    }
    pub use install as remove;
    pub fn status() -> Result<(bool, String)> {
        bail!("autostart is not supported on this platform")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_agent_escapes_the_path() {
        let s = launch_agent("/Users/a&b/<godl>");
        assert!(s.contains("<string>/Users/a&amp;b/&lt;godl&gt;</string>"));
        assert!(s.contains("<key>Label</key><string>com.godl.tray</string>") && !s.contains("KeepAlive"));
    }
}
