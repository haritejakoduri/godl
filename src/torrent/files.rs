//! Where a torrent's data goes on disk.
//!
//! A file is written as `<name>.part` until it's complete, then renamed,
//! so an unfinished one is never mistaken for the real thing. Files are
//! created on first write, so those not selected don't appear at all
//! (except as the `.part` holding a piece shared with a selected one).

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context, Result};
use librqbit::{
    ManagedTorrentShared, TorrentMetadata,
    storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage},
};

use crate::{disk, folders, paths};

/// Makes the folder a file goes in, unless its drive has gone.
fn make_folder(file: &Path) -> io::Result<()> {
    let dir = file.parent().unwrap_or(Path::new(""));
    folders::check(dir).map_err(io::Error::other)?;
    fs::create_dir_all(dir)
}

pub struct Slot {
    pub path: PathBuf,
    pub len: u64,
    /// Alignment filler the torrent carries, never written.
    pub padding: bool,
    file: RwLock<Option<Arc<fs::File>>>,
    finished: AtomicBool,
}

impl Slot {
    pub fn new(path: PathBuf, len: u64, padding: bool) -> Self {
        Self { path, len, padding, file: RwLock::new(None), finished: AtomicBool::new(false) }
    }

    fn part(&self) -> PathBuf {
        paths::with_suffix(&self.path, ".part")
    }

    /// The open file, creating it if `create`. One already at the final
    /// name is used in place.
    fn open(&self, create: bool) -> io::Result<Arc<fs::File>> {
        if let Some(f) = &*self.file.read().unwrap() {
            return Ok(f.clone());
        }
        let mut slot = self.file.write().unwrap();
        if let Some(f) = &*slot {
            return Ok(f.clone());
        }
        let part = self.part();
        let existing = if self.path.exists() { &self.path } else { &part };
        let f = match fs::OpenOptions::new().read(true).write(true).open(existing) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && !create => fs::File::open(existing)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
                make_folder(&self.path)?;
                let f = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&part)?;
                #[cfg(windows)]
                crate::windows::mark_sparse(&f);
                f
            }
            Err(e) => return Err(e),
        };
        let f = Arc::new(f);
        *slot = Some(f.clone());
        Ok(f)
    }

    /// Gives a complete file its real name, the first time it's called.
    fn finish(&self) -> io::Result<()> {
        if !self.padding && !self.finished.load(Ordering::Relaxed) {
            disk::wait(|| self.rename())?;
            self.finished.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    fn rename(&self) -> io::Result<()> {
        if self.path.exists() {
            return Ok(());
        }
        if self.len == 0 {
            make_folder(&self.path)?;
            fs::File::create(&self.path)?;
            return Ok(());
        }
        fs::rename(self.part(), &self.path)
    }
}

#[derive(Clone)]
pub struct Files(pub Arc<Vec<Slot>>);

impl Files {
    pub fn finish(&self, i: usize) -> Result<()> {
        self.0[i].finish().with_context(|| format!("finishing {}", self.0[i].path.display()))
    }

    pub fn factory(&self) -> BoxStorageFactory {
        Factory(self.clone()).boxed()
    }

    fn slot(&self, id: usize) -> Result<&Slot> {
        self.0.get(id).context("no such file in the torrent")
    }
}

struct Factory(Files);

impl StorageFactory for Factory {
    type Storage = Files;
    fn create(&self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> Result<Files> {
        Ok(self.0.clone())
    }
    fn clone_box(&self) -> BoxStorageFactory {
        self.0.factory()
    }
}

impl TorrentStorage for Files {
    fn init(&mut self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> Result<()> {
        Ok(())
    }

    fn pread_exact(&self, id: usize, offset: u64, buf: &mut [u8]) -> Result<()> {
        let s = self.slot(id)?;
        if s.padding {
            buf.fill(0);
            return Ok(());
        }
        let f = s.open(false)?;
        #[cfg(unix)]
        std::os::unix::fs::FileExt::read_exact_at(&*f, buf, offset)?;
        #[cfg(windows)]
        {
            let (mut buf, mut offset) = (buf, offset);
            while !buf.is_empty() {
                let n = std::os::windows::fs::FileExt::seek_read(&*f, buf, offset)?;
                if n == 0 {
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
                }
                buf = &mut buf[n..];
                offset += n as u64;
            }
        }
        Ok(())
    }

    fn pwrite_all(&self, id: usize, offset: u64, buf: &[u8]) -> Result<()> {
        let s = self.slot(id)?;
        if s.padding || buf.is_empty() {
            return Ok(());
        }
        let f = s.open(true).with_context(|| format!("opening {}", s.path.display()))?;
        disk::write_all_at(&f, buf, offset).with_context(|| format!("writing {}", s.path.display()))
    }

    fn ensure_file_length(&self, id: usize, len: u64) -> Result<()> {
        if len > 0 {
            self.slot(id)?.open(true)?.set_len(len)?;
        }
        Ok(())
    }

    // Deleting data is the daemon's job, never the session's.
    fn remove_file(&self, _: usize, _: &Path) -> Result<()> {
        Ok(())
    }
    fn remove_directory_if_empty(&self, _: &Path) -> Result<()> {
        Ok(())
    }
    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(self.clone()))
    }
}
