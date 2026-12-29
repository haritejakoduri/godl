//! The daemon's Unix socket, which Windows has too — just not in tokio.

use std::{io, path::Path, time::Duration};

use tokio::io::{AsyncRead, AsyncWrite};

/// One connection, from either end.
pub trait Conn: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Conn for T {}

pub use imp::{Listener, connect, server_pid};
#[cfg(unix)]
mod memory;

/// [`connect`], for something that ought to answer at once.
pub async fn connect_quickly(path: &Path) -> io::Result<Box<dyn Conn>> {
    tokio::time::timeout(Duration::from_millis(300), connect(path)).await?
}

#[cfg(unix)]
mod imp {
    use std::{fs, io, os::unix::fs::PermissionsExt, path::Path};

    use tokio::net::{UnixListener, UnixStream};

    use super::{Conn, memory};
    use crate::paths;

    pub enum Listener {
        Socket(UnixListener),
        Memory(memory::Listener),
    }

    impl Listener {
        /// Only this user may connect, whichever directory the socket is
        /// in: whoever can may start, delete and read downloads.
        pub fn bind(path: &Path) -> io::Result<Self> {
            if paths::on_iphone() {
                return Ok(Self::Memory(memory::Listener::bind(path)));
            }
            let l = UnixListener::bind(path)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            Ok(Self::Socket(l))
        }

        pub async fn accept(&self) -> io::Result<Box<dyn Conn>> {
            match self {
                Self::Socket(l) => Ok(Box::new(l.accept().await?.0)),
                Self::Memory(l) => l.accept().await,
            }
        }
    }

    pub async fn connect(path: &Path) -> io::Result<Box<dyn Conn>> {
        if paths::on_iphone() {
            return memory::connect(path);
        }
        Ok(Box::new(UnixStream::connect(path).await?))
    }

    /// The process listening on the socket, as the kernel reports it.
    pub async fn server_pid(path: &Path) -> Option<i32> {
        UnixStream::connect(path).await.ok()?.peer_cred().ok()?.pid().filter(|p| *p > 0)
    }
}

#[cfg(windows)]
mod imp {
    use std::{
        io::{self, Read, Write},
        os::windows::io::{AsRawSocket, AsSocket, BorrowedSocket},
        path::Path,
    };

    use async_io::{Async, IoSafe};
    use tokio_util::compat::FuturesAsyncReadCompatExt;
    use uds_windows::{UnixListener, UnixStream};

    use super::Conn;

    struct Stream(UnixStream);

    impl AsSocket for Stream {
        fn as_socket(&self) -> BorrowedSocket<'_> {
            self.0.as_socket()
        }
    }
    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }
    impl Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }
    // SAFETY: reading and writing never replace or close the socket.
    unsafe impl IoSafe for Stream {}

    fn wrap(s: UnixStream) -> io::Result<Box<dyn Conn>> {
        Ok(Box::new(Async::new(Stream(s))?.compat()))
    }

    struct Server(UnixListener);

    impl AsSocket for Server {
        fn as_socket(&self) -> BorrowedSocket<'_> {
            // SAFETY: the listener keeps its socket open as long as it lives.
            unsafe { BorrowedSocket::borrow_raw(self.0.as_raw_socket()) }
        }
    }

    pub struct Listener(Async<Server>);

    impl Listener {
        pub fn bind(path: &Path) -> io::Result<Self> {
            Ok(Self(Async::new(Server(UnixListener::bind(path)?))?))
        }

        pub async fn accept(&self) -> io::Result<Box<dyn Conn>> {
            wrap(self.0.read_with(|l| l.0.accept()).await?.0)
        }
    }

    pub async fn connect(path: &Path) -> io::Result<Box<dyn Conn>> {
        let path = path.to_owned();
        wrap(tokio::task::spawn_blocking(move || UnixStream::connect(path)).await??)
    }

    pub async fn server_pid(_: &Path) -> Option<i32> {
        None
    }
}
