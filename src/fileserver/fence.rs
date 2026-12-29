//! What's shared over WebDAV, without the folders that are only godl's own.
//! They aren't there to be listed, opened, copied or replaced, whichever way
//! a request leads to them.

use std::{path::PathBuf, time::SystemTime};

use dav_server::{
    davpath::DavPath,
    fs::{DavDirEntry, DavFile, DavFileSystem, DavMetaData, FsError, FsFuture, FsStream, OpenOptions, ReadDirMeta},
    localfs::LocalFs,
};
use futures_util::{FutureExt, StreamExt, future::ready};

use crate::{disk, folders::Private};

#[derive(Clone)]
pub struct Fence {
    pub root: PathBuf,
    pub private: Private,
    pub fs: Box<LocalFs>,
}

impl Fence {
    fn hides(&self, p: &DavPath) -> bool {
        disk::wait(|| self.private.hides(&self.root.join(p.as_rel_ospath())))
    }

    /// Asks the disk, if none of these is hidden.
    fn pass<'a, T: Send + 'a>(
        &'a self,
        paths: &[&'a DavPath],
        refused: FsError,
        ask: impl FnOnce(&'a LocalFs) -> FsFuture<'a, T> + Send + 'a,
    ) -> FsFuture<'a, T> {
        if paths.iter().any(|p| self.hides(p)) { ready(Err(refused)).boxed() } else { ask(&self.fs) }
    }
}

impl DavFileSystem for Fence {
    fn open<'a>(&'a self, path: &'a DavPath, options: OpenOptions) -> FsFuture<'a, Box<dyn DavFile>> {
        let refused = if options.write { FsError::Forbidden } else { FsError::NotFound };
        self.pass(&[path], refused, move |fs| fs.open(path, options))
    }

    fn read_dir<'a>(&'a self, path: &'a DavPath, meta: ReadDirMeta) -> FsFuture<'a, FsStream<Box<dyn DavDirEntry>>> {
        let dir = self.root.join(path.as_rel_ospath());
        async move {
            let all = self.pass(&[path], FsError::NotFound, move |fs| fs.read_dir(path, meta)).await?;
            let private = self.private.clone();
            let shown = move |e: &Result<Box<dyn DavDirEntry>, FsError>| {
                let hidden = e.as_ref().is_ok_and(|e| disk::wait(|| private.hides_entry(&dir.join(name(&**e)))));
                ready(!hidden)
            };
            Ok(all.filter(shown).boxed())
        }
        .boxed()
    }

    fn metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        self.pass(&[path], FsError::NotFound, move |fs| fs.metadata(path))
    }

    fn symlink_metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        self.pass(&[path], FsError::NotFound, move |fs| fs.symlink_metadata(path))
    }

    fn create_dir<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        self.pass(&[path], FsError::Forbidden, move |fs| fs.create_dir(path))
    }

    fn remove_dir<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        self.pass(&[path], FsError::Forbidden, move |fs| fs.remove_dir(path))
    }

    fn remove_file<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        self.pass(&[path], FsError::Forbidden, move |fs| fs.remove_file(path))
    }

    fn rename<'a>(&'a self, from: &'a DavPath, to: &'a DavPath) -> FsFuture<'a, ()> {
        self.pass(&[from, to], FsError::Forbidden, move |fs| fs.rename(from, to))
    }

    fn copy<'a>(&'a self, from: &'a DavPath, to: &'a DavPath) -> FsFuture<'a, ()> {
        self.pass(&[from, to], FsError::Forbidden, move |fs| fs.copy(from, to))
    }

    fn set_modified<'a>(&'a self, path: &'a DavPath, t: SystemTime) -> FsFuture<'a, ()> {
        self.pass(&[path], FsError::Forbidden, move |fs| fs.set_modified(path, t))
    }

    fn set_created<'a>(&'a self, path: &'a DavPath, t: SystemTime) -> FsFuture<'a, ()> {
        self.pass(&[path], FsError::Forbidden, move |fs| fs.set_created(path, t))
    }
}

#[cfg(unix)]
fn name(e: &dyn DavDirEntry) -> PathBuf {
    <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(e.name()).into()
}
#[cfg(not(unix))]
fn name(e: &dyn DavDirEntry) -> PathBuf {
    String::from_utf8_lossy(&e.name()).into_owned().into()
}
