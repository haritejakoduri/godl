//! The bits of Windows nothing else wraps.

use std::{
    ffi::OsString,
    fs::File,
    os::windows::{ffi::OsStringExt, io::AsRawHandle},
    path::PathBuf,
    ptr,
};

use windows_sys::Win32::{
    System::{Com::CoTaskMemFree, IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE},
    UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath},
};

/// Where Downloads really is: Explorer lets people move it to another drive.
pub fn known_downloads_dir() -> Option<PathBuf> {
    let mut p = ptr::null_mut();
    // SAFETY: on success `p` is a NUL-terminated string that's ours to free,
    // which is right on failure too.
    unsafe {
        let ok = SHGetKnownFolderPath(&FOLDERID_Downloads, 0, ptr::null_mut(), &mut p) == 0;
        let dir = (ok && !p.is_null()).then(|| {
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            OsString::from_wide(std::slice::from_raw_parts(p, len)).into()
        });
        CoTaskMemFree(p.cast());
        dir
    }
}

/// Lets a file written out of order take only the space of what's in it;
/// NTFS would otherwise fill everything before a late piece with zeros.
/// Best effort, as other filesystems can't.
pub fn mark_sparse(f: &File) {
    let mut returned = 0;
    // SAFETY: the handle is open, and this control code takes no buffers.
    unsafe {
        DeviceIoControl(f.as_raw_handle(), FSCTL_SET_SPARSE, ptr::null(), 0, ptr::null_mut(), 0, &mut returned, ptr::null_mut());
    }
}
