//! One icon per user. The daemon starts one and "godl tray" another, so
//! whichever comes second stands down.

use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    thread,
};

#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

use anyhow::{Context, Result};

#[derive(Debug, thiserror::Error)]
#[error("a godl tray is already running")]
pub struct AlreadyRunning;

/// Held for as long as the icon is up. A listening socket rather than a pid
/// file: a killed tray can't leave one behind that looks alive.
#[derive(Debug)]
pub struct Lock {
    listener: UnixListener,
    path: PathBuf,
}

impl Lock {
    /// Calls `f` once somebody asks for the icon to go.
    pub fn when_dismissed(&self, f: impl FnOnce() + Send + 'static) {
        let Ok(listener) = self.listener.try_clone() else { return };
        thread::spawn(move || {
            // Another tray only looks whether there's one, and says nothing.
            while let Ok((mut c, _)) = listener.accept() {
                if matches!(c.read(&mut [0]), Ok(1)) {
                    return f();
                }
            }
        });
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Beside the daemon's own socket, which is per user too.
pub fn path() -> PathBuf {
    crate::paths::socket_path().with_file_name("godl-tray.sock")
}

/// Has the icon behind the lock at `path` go, if there is one.
pub fn dismiss(path: &Path) {
    let _ = UnixStream::connect(path).and_then(|mut c| c.write_all(b"x"));
}

pub fn claim(path: &Path) -> Result<Lock> {
    let listener = UnixListener::bind(path).or_else(|e| {
        // Held by a live tray, or left over from a dead one.
        if UnixStream::connect(path).is_ok() {
            return Err(io::Error::other(AlreadyRunning));
        }
        fs::remove_file(path).map_err(|_| e)?;
        UnixListener::bind(path)
    });
    match listener {
        Ok(l) => Ok(Lock { listener: l, path: path.into() }),
        Err(e) if e.get_ref().is_some_and(|e| e.is::<AlreadyRunning>()) => Err(AlreadyRunning.into()),
        Err(e) => Err(e).with_context(|| format!("claiming {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_second_tray_stands_down() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.sock");
        let first = claim(&path).unwrap();
        assert!(claim(&path).unwrap_err().is::<AlreadyRunning>());
        drop(first);
        assert!(!path.exists());
        drop(claim(&path).unwrap());
    }

    #[test]
    fn an_icon_goes_when_asked_to() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.sock");
        dismiss(&path);
        let lock = claim(&path).unwrap();
        let (went, goes) = std::sync::mpsc::channel();
        lock.when_dismissed(move || went.send(()).unwrap());
        assert!(claim(&path).is_err());
        assert!(goes.recv_timeout(Duration::from_millis(50)).is_err());
        dismiss(&path);
        goes.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn a_dead_trays_socket_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.sock");
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());
        claim(&path).unwrap();
    }
}
