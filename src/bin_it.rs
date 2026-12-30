//! Deleting the way people expect it: into the Recycle Bin on Windows, the
//! Trash on macOS and Linux, from where it can be had back. What only godl
//! knows of, such as half a file, isn't worth keeping and goes directly.

use std::path::Path;

use anyhow::{Context, Result};

use crate::paths;

/// What people call it here.
pub const NAME: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

/// Whether this system has a bin at all. Phones have none for other apps.
pub fn has_one() -> bool {
    cfg!(any(windows, target_os = "macos", target_os = "linux")) && !paths::on_phone()
}

/// Puts a file or folder in the bin. False says that there's no bin for
/// where it is, such as on a network drive, and then it's still there: only
/// the user can say whether it's to be deleted for good.
pub fn bin(path: &Path) -> Result<bool> {
    let path = paths::absolute(path)?;
    path.symlink_metadata().with_context(|| format!("deleting {}", path.display()))?;
    if !has_one() {
        return Ok(false);
    }
    put(&path).with_context(|| format!("putting {} in the bin", path.display()))
}

/// Tests leave the user's own bin alone, and find none for what's in a
/// folder called "no-bin".
#[cfg(test)]
fn put(path: &Path) -> Result<bool> {
    if path.iter().any(|p| p == "no-bin") {
        return Ok(false);
    }
    let dir = path.ancestors().find(|p| p.join("bin").is_dir() || p.parent().is_none());
    let dir = dir.filter(|p| p.parent().is_some()).map_or_else(|| std::env::temp_dir().join("godl-test-bin"), |p| p.join("bin"));
    std::fs::create_dir_all(&dir)?;
    std::fs::rename(path, dir.join(format!("{:08x}-{}", rand::random::<u32>(), paths::base_name(&paths::to_string(path)))))?;
    Ok(true)
}

#[cfg(not(test))]
use imp::put;

/// The freedesktop.org Trash specification, version 1.0.
#[cfg(target_os = "linux")]
mod imp {
    use std::{
        env, fs, io,
        os::unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt},
        },
        path::{Path, PathBuf},
    };

    use anyhow::Result;
    use chrono::{DateTime, Local};
    use percent_encoding::{AsciiSet, CONTROLS, percent_encode};

    use crate::paths;

    /// All but what a path in a URL may have as it is.
    const ESCAPED: &AsciiSet =
        &CONTROLS.add(b' ').add(b'"').add(b'#').add(b'%').add(b'<').add(b'>').add(b'?').add(b'`').add(b'{').add(b'}');

    #[cfg_attr(test, allow(dead_code))]
    pub fn put(path: &Path) -> Result<bool> {
        let data = match env::var_os("XDG_DATA_HOME") {
            Some(v) if Path::new(&v).is_absolute() => v.into(),
            _ => paths::home_dir()?.join(".local/share"),
        };
        put_in(path, &data.join("Trash"))
    }

    /// `home` is the user's own bin. A file on another disk goes in a bin on
    /// that one, as it'd have to be copied otherwise.
    pub(super) fn put_in(path: &Path, home: &Path) -> Result<bool> {
        let disk = path.symlink_metadata()?.dev();
        let on_it = |p: &Path| p.metadata().is_ok_and(|m| m.dev() == disk);
        if private_dir(home).is_ok() && on_it(home) {
            return into(home, path, path);
        }
        // The top of its disk: the last folder above it that's still on it.
        let Some(top) = path.ancestors().skip(1).take_while(|p| on_it(p)).last() else { return Ok(false) };
        let user = unsafe { libc::getuid() };
        // One for all users is only to be trusted if it's no link, and if
        // they can't delete each other's in it.
        let shared = top.join(".Trash");
        let trusted = shared.symlink_metadata().is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0);
        let places = [trusted.then(|| shared.join(user.to_string())), Some(top.join(format!(".Trash-{user}")))];
        for dir in places.into_iter().flatten() {
            let own = private_dir(&dir).is_ok() && dir.symlink_metadata().is_ok_and(|m| m.is_dir() && m.uid() == user);
            if own {
                return into(&dir, path, path.strip_prefix(top)?);
            }
        }
        Ok(false)
    }

    fn private_dir(dir: &Path) -> io::Result<()> {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }

    /// `was` is where it's to go when it's put back.
    fn into(bin: &Path, path: &Path, was: &Path) -> Result<bool> {
        let (files, info) = (bin.join("files"), bin.join("info"));
        if private_dir(&files).and(private_dir(&info)).is_err() {
            return Ok(false);
        }
        let Some(name) = path.file_name() else { return Ok(false) };
        let (stem, ext) = (path.file_stem().unwrap_or(name), path.extension());
        let mut note = PathBuf::new();
        let mut to = PathBuf::new();
        for n in 1.. {
            let mut as_name = stem.to_owned();
            if n > 1 {
                as_name.push(format!(" {n}"));
            }
            if let Some(e) = ext {
                as_name.push(".");
                as_name.push(e);
            }
            to = files.join(&as_name);
            as_name.push(".trashinfo");
            note = info.join(as_name);
            // Making the note is what claims the name.
            match fs::OpenOptions::new().write(true).create_new(true).open(&note) {
                Ok(mut f) if to.symlink_metadata().is_err() => {
                    io::Write::write_all(&mut f, about(was, Local::now()).as_bytes())?;
                    break;
                }
                Ok(_) => fs::remove_file(&note)?,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => return Ok(false),
            }
        }
        let moved = fs::rename(path, &to);
        if moved.is_err() {
            let _ = fs::remove_file(&note);
        }
        match moved {
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => Ok(false),
            r => Ok(r.map(|()| true)?),
        }
    }

    pub(super) fn about(was: &Path, now: DateTime<Local>) -> String {
        let path = percent_encode(was.as_os_str().as_bytes(), ESCAPED);
        format!("[Trash Info]\nPath={path}\nDeletionDate={}\n", now.format("%Y-%m-%dT%H:%M:%S"))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::Path;

    use anyhow::{Result, bail};
    use objc2_foundation::{NSFileManager, NSString, NSURL};

    /// NSFeatureUnsupportedError: this disk has no Trash.
    const NO_TRASH: isize = 3328;

    #[cfg_attr(test, allow(dead_code))]
    pub fn put(path: &Path) -> Result<bool> {
        // One that can't be written this way would name another file.
        let Some(name) = path.to_str() else { return Ok(false) };
        let url = NSURL::fileURLWithPath(&NSString::from_str(name));
        match NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, None) {
            Ok(()) => Ok(true),
            Err(e) if e.code() == NO_TRASH => Ok(false),
            Err(e) => bail!("{}", e.localizedDescription()),
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::path::Path;

    use anyhow::Result;

    #[cfg_attr(test, allow(dead_code))]
    pub fn put(path: &Path) -> Result<bool> {
        crate::windows::recycle(path)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[cfg(not(test))]
mod imp {
    pub fn put(_: &std::path::Path) -> anyhow::Result<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn says_so_if_there_is_none_and_leaves_it() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("bin")).unwrap();
        let far = t.path().join("no-bin");
        fs::create_dir(&far).unwrap();
        for (f, want) in [(far.join("a"), false), (t.path().join("b"), true)] {
            fs::write(&f, "x").unwrap();
            assert_eq!(bin(&f).unwrap(), want);
            assert_eq!(f.exists(), !want);
        }
        assert!(bin(&t.path().join("gone")).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_can_be_put_back_from_the_bin() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("Trash");
        let f = t.path().join("50% é.txt");
        for n in ["50% é.txt", "50% é 2.txt"] {
            fs::write(&f, n).unwrap();
            assert!(imp::put_in(&f, &home).unwrap());
            assert!(!f.exists());
            assert_eq!(fs::read_to_string(home.join("files").join(n)).unwrap(), n);
            let info = fs::read_to_string(home.join("info").join(format!("{n}.trashinfo"))).unwrap();
            let path = info.lines().nth(1).unwrap().strip_prefix("Path=").unwrap();
            assert!(path.ends_with("/50%25%20%C3%A9.txt"), "{info}");
            assert!(info.starts_with("[Trash Info]\n") && info.lines().nth(2).unwrap().starts_with("DeletionDate=20"), "{info}");
        }
        // Folders, and links to what isn't theirs, go as they are.
        let dir = t.path().join("a.b");
        fs::create_dir(&dir).unwrap();
        std::os::unix::fs::symlink(t.path(), dir.join("up")).unwrap();
        assert!(imp::put_in(&dir, &home).unwrap() && home.join("files/a.b/up").is_symlink() && t.path().exists());
    }

    /// The system's own, on the systems whose bin isn't only files.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn the_systems_bin_takes_a_file() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("godl test.txt");
        fs::write(&f, "x").unwrap();
        // A machine without a desktop may have none.
        if let Ok(done) = imp::put(&f) {
            assert_eq!(f.exists(), !done);
        }
    }
}
