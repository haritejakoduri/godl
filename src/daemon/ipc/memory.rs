//! The same for the iPhone app, where both ends are in one process. Its
//! folders have longer paths than a socket can have, and iOS closes sockets
//! while the app sleeps.

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use tokio::{
    io::{DuplexStream, duplex},
    sync::mpsc,
};

use super::Conn;

const BUFFER: usize = 64 << 10;

/// Those that listen, by the path a socket would have.
static ALL: Mutex<Option<HashMap<PathBuf, mpsc::UnboundedSender<DuplexStream>>>> = Mutex::new(None);

fn all() -> MutexGuard<'static, Option<HashMap<PathBuf, mpsc::UnboundedSender<DuplexStream>>>> {
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Listener(tokio::sync::Mutex<mpsc::UnboundedReceiver<DuplexStream>>);

impl Listener {
    pub fn bind(path: &Path) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        all().get_or_insert_default().insert(path.into(), tx);
        Self(rx.into())
    }

    pub async fn accept(&self) -> io::Result<Box<dyn Conn>> {
        match self.0.lock().await.recv().await {
            Some(c) => Ok(Box::new(c)),
            // Another has taken its place.
            None => std::future::pending().await,
        }
    }
}

pub fn connect(path: &Path) -> io::Result<Box<dyn Conn>> {
    let (here, there) = duplex(BUFFER);
    let to = all().as_ref().and_then(|a| a.get(path)).cloned();
    to.and_then(|to| to.send(there).ok()).ok_or(io::ErrorKind::ConnectionRefused)?;
    Ok(Box::new(here))
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[tokio::test]
    async fn no_path_is_too_long() {
        let path = Path::new("/var/mobile/Containers/Data/Application").join("0A".repeat(150)).join("godl.sock");
        let refused = |r: io::Result<Box<dyn Conn>>| r.err().map(|e| e.kind()) == Some(io::ErrorKind::ConnectionRefused);
        assert!(refused(connect(&path)));
        let l = Listener::bind(&path);
        let mut a = connect(&path).unwrap();
        a.write_all(b"hello").await.unwrap();
        let mut b = l.accept().await.unwrap();
        let mut got = [0; 5];
        b.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"hello");
        drop(b);
        assert_eq!(a.read(&mut got).await.unwrap(), 0, "it hung up");
        assert!(refused(connect(&path.with_extension("other"))));
        drop(l);
        assert!(refused(connect(&path)), "nobody listens any more");
    }
}
