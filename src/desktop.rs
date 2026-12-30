//! godl's place in the application menu: a .desktop entry and icons on
//! Linux, a Start Menu shortcut on Windows, a small app bundle on macOS. All
//! per user, so none needs an administrator; the .deb and .rpm carry their
//! own files for everyone.
//!
//! Each opens "godl web", the one way in that needs no terminal.

use std::path::Path;

use anyhow::Result;

use crate::{openwith, process};

/// Registers this godl. Doing it again rewrites the entry, which is how one
/// naming a godl that moved gets fixed.
pub fn install() -> Result<()> {
    let exe = process::current_exe()?;
    // What a symlink leads to, minus Windows' \\?\ form of it.
    install_for(&if cfg!(windows) { exe } else { exe.canonicalize().unwrap_or(exe) })
}

/// Registers another godl, for the installer that just put it there.
pub fn install_for(exe: &Path) -> Result<()> {
    imp::install(exe)
}

/// No error if there's nothing to remove.
pub fn remove() -> Result<()> {
    // Nor does it open anything any more.
    openwith::turn_off()?;
    imp::remove()
}

/// Whether there's an entry, and where.
pub fn status() -> Result<(bool, String)> {
    imp::status()
}

/// Removes a file that may not be there.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn remove_file(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Quotes a path for a .desktop file's Exec line if it needs it.
#[cfg(target_os = "linux")]
pub(crate) fn exec_quote(path: &str) -> String {
    let mut out = String::new();
    let mut plain = true;
    for c in path.chars() {
        plain &= c.is_alphanumeric() || "/._-+:@,".contains(c);
        match c {
            // Escaped for the quotes, and again for being in a string value.
            '"' | '`' | '$' => out.extend(["\\\\", c.encode_utf8(&mut [0; 4])]),
            '\\' => out.push_str(r"\\\\"),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    if plain { out } else { format!("\"{out}\"") }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::{
        env, fs,
        path::{Path, PathBuf},
        process::Command,
    };

    use anyhow::Result;

    use super::{exec_quote, remove_file};
    use crate::paths;

    /// The package's entry with the full path of this godl in it: a launcher
    /// has no PATH that ~/.local/bin is sure to be on.
    const ENTRY: &str = include_str!("../packaging/desktop/godl.desktop");

    /// (its place in the hicolor theme, the image)
    const ICONS: [(&str, &[u8]); 9] = [
        ("16x16/apps/godl.png", include_bytes!("icons/app16.png")),
        ("22x22/apps/godl.png", include_bytes!("icons/app22.png")),
        ("24x24/apps/godl.png", include_bytes!("icons/app24.png")),
        ("32x32/apps/godl.png", include_bytes!("icons/app32.png")),
        ("48x48/apps/godl.png", include_bytes!("icons/app48.png")),
        ("64x64/apps/godl.png", include_bytes!("icons/app64.png")),
        ("128x128/apps/godl.png", include_bytes!("icons/app128.png")),
        ("256x256/apps/godl.png", include_bytes!("icons/app256.png")),
        ("scalable/apps/godl.svg", include_bytes!("icons/godl.svg")),
    ];

    fn data_home() -> Result<PathBuf> {
        Ok(match env::var_os("XDG_DATA_HOME") {
            Some(v) if !v.is_empty() => v.into(),
            _ => paths::home_dir()?.join(".local/share"),
        })
    }

    fn entry(data: &Path) -> PathBuf {
        data.join("applications/godl.desktop")
    }

    fn write(path: &Path, data: &[u8]) -> Result<()> {
        fs::create_dir_all(path.parent().unwrap())?;
        Ok(fs::write(path, data)?)
    }

    pub fn install(exe: &Path) -> Result<()> {
        install_in(&data_home()?, exe)
    }

    pub(super) fn install_in(data: &Path, exe: &Path) -> Result<()> {
        for (place, image) in ICONS {
            write(&data.join("icons/hicolor").join(place), image)?;
        }
        let exec = format!("Exec={} web", exec_quote(&paths::to_string(exe)));
        write(&entry(data), ENTRY.replace("Exec=godl web", &exec).as_bytes())?;
        refresh(data);
        Ok(())
    }

    pub fn remove() -> Result<()> {
        remove_in(&data_home()?)
    }

    /// Only godl's own files: the folders are every application's.
    pub(super) fn remove_in(data: &Path) -> Result<()> {
        remove_file(&entry(data))?;
        for (place, _) in ICONS {
            remove_file(&data.join("icons/hicolor").join(place))?;
        }
        refresh(data);
        Ok(())
    }

    /// Makes the change show now rather than at the next login, where these
    /// are installed.
    fn refresh(data: &Path) {
        let _ = Command::new("update-desktop-database").arg(data.join("applications")).output();
        let _ = Command::new("gtk-update-icon-cache").args(["-f", "-t"]).arg(data.join("icons/hicolor")).output();
    }

    pub fn status() -> Result<(bool, String)> {
        status_in(&data_home()?)
    }

    pub(super) fn status_in(data: &Path) -> Result<(bool, String)> {
        let path = entry(data);
        Ok((path.try_exists()?, paths::to_string(&path)))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        process::Command,
    };

    use anyhow::Result;

    use crate::{paths, version::VERSION};

    /// The user's own Applications folder, which Launchpad shows too.
    fn bundle() -> Result<PathBuf> {
        Ok(paths::home_dir()?.join("Applications/godl.app"))
    }

    fn remove_bundle(bundle: &Path) -> Result<()> {
        match fs::remove_dir_all(bundle) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    pub fn install(exe: &Path) -> Result<()> {
        let bundle = bundle()?;
        // From scratch, so nothing of an older layout stays behind.
        remove_bundle(&bundle)?;
        let contents = bundle.join("Contents");
        let launcher = contents.join("MacOS/godl");
        for dir in ["MacOS", "Resources"] {
            fs::create_dir_all(contents.join(dir))?;
        }
        fs::write(contents.join("Info.plist"), super::info_plist(VERSION))?;
        fs::write(contents.join("PkgInfo"), "APPL????")?;
        fs::write(&launcher, super::launcher(&paths::to_string(exe)))?;
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755))?;
        fs::write(contents.join("Resources/godl.icns"), include_bytes!("icons/godl.icns"))?;
        refresh(&bundle);
        Ok(())
    }

    pub fn remove() -> Result<()> {
        let bundle = bundle()?;
        remove_bundle(&bundle)?;
        refresh(&bundle);
        Ok(())
    }

    /// Best effort: gets it into Spotlight and Launchpad now rather than
    /// whenever macOS next looks.
    fn refresh(bundle: &Path) {
        const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
        let _ = Command::new(LSREGISTER).arg("-f").arg(bundle).output();
    }

    pub fn status() -> Result<(bool, String)> {
        let bundle = bundle()?;
        // What makes macOS take the folder for an application.
        Ok((bundle.join("Contents/Info.plist").try_exists()?, paths::to_string(&bundle)))
    }
}

/// No LSUIElement, though it would avoid a moment in the Dock: Launchpad
/// doesn't reliably list such apps. The identifier has to stay as it is, or
/// macOS takes an update for another application.
#[cfg(any(target_os = "macos", test))]
fn info_plist(version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleName</key><string>godl</string>
	<key>CFBundleDisplayName</key><string>godl</string>
	<key>CFBundleIdentifier</key><string>com.github.haritejakoduri.godl</string>
	<key>CFBundleVersion</key><string>{version}</string>
	<key>CFBundleShortVersionString</key><string>{version}</string>
	<key>CFBundleExecutable</key><string>godl</string>
	<key>CFBundleIconFile</key><string>godl</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#
    )
}

/// The bundle's executable. A script, so the bundle runs whatever godl is at
/// that path now; a copy would stay behind at every update.
#[cfg(any(target_os = "macos", test))]
fn launcher(exe: &str) -> String {
    format!("#!/bin/sh\nexec '{}' web\n", exe.replace('\'', r"'\''"))
}

#[cfg(windows)]
mod imp {
    use std::{
        env, fs,
        path::{Path, PathBuf},
        process::Command,
    };

    use anyhow::{Context, Result, bail};

    use super::remove_file;
    use crate::paths;

    /// This user's Start Menu; everyone's would take an administrator.
    fn shortcut() -> Result<PathBuf> {
        let app_data = env::var_os("APPDATA").context("APPDATA is not set, so there's no telling where the Start Menu is")?;
        Ok(Path::new(&app_data).join(r"Microsoft\Windows\Start Menu\Programs\godl.lnk"))
    }

    pub fn install(exe: &Path) -> Result<()> {
        let link = shortcut()?;
        fs::create_dir_all(link.parent().unwrap())?;
        let dir = exe.parent().unwrap_or(Path::new(""));
        let script = super::shortcut_script(&paths::to_string(&link), &paths::to_string(exe), &paths::to_string(dir));
        let out = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .context("creating the Start Menu shortcut")?;
        if !out.status.success() {
            bail!("creating the Start Menu shortcut: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }

    pub fn remove() -> Result<()> {
        remove_file(&shortcut()?)
    }

    pub fn status() -> Result<(bool, String)> {
        let link = shortcut()?;
        Ok((link.try_exists()?, paths::to_string(&link)))
    }
}

/// The PowerShell that makes the shortcut. Windows has an API for its binary
/// format, and -Command isn't subject to the policy that blocks .ps1 files.
/// The icon is the one build.rs puts in the exe.
#[cfg(any(windows, test))]
fn shortcut_script(link: &str, exe: &str, dir: &str) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "''"));
    [
        format!("$s = (New-Object -ComObject WScript.Shell).CreateShortcut({})", quote(link)),
        format!("$s.TargetPath = {}", quote(exe)),
        "$s.Arguments = 'web'".into(),
        format!("$s.IconLocation = {}", quote(&format!("{exe},0"))),
        "$s.Description = 'Download files, videos and torrents in the background'".into(),
        format!("$s.WorkingDirectory = {}", quote(dir)),
        "$s.Save()".into(),
    ]
    .join("; ")
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod imp {
    use std::path::Path;

    use anyhow::{Result, bail};

    pub fn install(_: &Path) -> Result<()> {
        bail!("an application menu entry is not supported on this platform")
    }
    pub fn remove() -> Result<()> {
        install(Path::new(""))
    }
    pub fn status() -> Result<(bool, String)> {
        bail!("an application menu entry is not supported on this platform")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ordinary enough: a surname with an apostrophe, a folder with a space.
    const AWKWARD: &str = "/Users/o'brien/My Apps/godl";

    #[test]
    fn launcher_quotes_the_path() {
        assert_eq!(launcher(AWKWARD), "#!/bin/sh\nexec '/Users/o'\\''brien/My Apps/godl' web\n");
    }

    #[test]
    fn info_plist_is_well_formed() {
        let s = info_plist("1.2.3");
        let mut r = quick_xml::Reader::from_str(&s);
        while r.read_event().unwrap() != quick_xml::events::Event::Eof {}
        assert_eq!(s.matches("<string>1.2.3</string>").count(), 2);
        assert!(!s.contains("LSUIElement"));
    }

    #[test]
    fn shortcut_script_quotes_paths() {
        let s = shortcut_script(r"C:\Users\O'Brien\godl.lnk", r"C:\Apps\o'brien\godl.exe", r"C:\Apps\o'brien");
        assert!(s.contains(r"CreateShortcut('C:\Users\O''Brien\godl.lnk')"));
        assert!(s.contains(r"$s.TargetPath = 'C:\Apps\o''brien\godl.exe'"));
        assert_eq!(s.matches('\'').count() % 2, 0);
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use std::fs;

        use super::super::{exec_quote, imp::*};
        use super::*;

        #[test]
        fn exec_quoting() {
            assert_eq!(exec_quote("/usr/bin/godl"), "/usr/bin/godl");
            assert_eq!(exec_quote("/home/a b/godl"), "\"/home/a b/godl\"");
            assert_eq!(exec_quote("/a$b/100%"), r#""/a\\$b/100%%""#);
        }

        #[test]
        fn installs_and_removes_only_its_own() {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path();
            remove_in(data).unwrap();
            assert!(!status_in(data).unwrap().0);

            for _ in 0..2 {
                install_in(data, Path::new("/opt/godl")).unwrap();
            }
            let (there, path) = status_in(data).unwrap();
            assert!(there);
            let entry = fs::read_to_string(path).unwrap();
            assert!(entry.contains("\nExec=/opt/godl web\n") && entry.contains("\nIcon=godl\n"), "{entry}");
            let icons = data.join("icons/hicolor");
            for place in ["16x16/apps/godl.png", "256x256/apps/godl.png", "scalable/apps/godl.svg"] {
                assert!(icons.join(place).exists(), "{place}");
            }

            let theirs = icons.join("48x48/apps/someone-else.png");
            fs::write(&theirs, "x").unwrap();
            remove_in(data).unwrap();
            assert!(theirs.exists() && !icons.join("48x48/apps/godl.png").exists());
            assert!(!status_in(data).unwrap().0);
        }
    }
}
