//! The bits of Windows nothing else wraps.

use std::{
    ffi::OsString,
    fs::File,
    io,
    os::windows::{ffi::OsStringExt, io::AsRawHandle},
    path::PathBuf,
    ptr, thread,
    time::Duration,
};

use windows_sys::Win32::{
    System::{Com::CoTaskMemFree, IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE, LibraryLoader::GetModuleHandleW},
    UI::{
        Shell::{
            FOLDERID_Downloads, NIF_ICON, NIF_INFO, NIF_TIP, NIIF_LARGE_ICON, NIIF_USER, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
            SHGetKnownFolderPath, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE, LoadIconW},
    },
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

/// Shows a message, and returns once it's been up for long enough. It has to
/// come from an icon in the notification area; this one is there for just as
/// long, as godl's own may be turned off.
pub fn show_message(title: &str, text: &str) -> io::Result<()> {
    // One without a text isn't shown at all.
    let (title, text) = if text.is_empty() { ("godl", title) } else { (title, text) };
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    // SAFETY: the window is a plain one of Windows' own that nobody sees, and
    // gone only after the icon that names it.
    unsafe {
        let window =
            CreateWindowExW(0, class.as_ptr(), ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, ptr::null_mut(), ptr::null_mut(), ptr::null());
        // The one build.rs gives the program.
        let icon = LoadIconW(GetModuleHandleW(ptr::null()), 1 as _);
        let message = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: window,
            uFlags: NIF_ICON | NIF_TIP | NIF_INFO,
            hIcon: icon,
            szTip: field("godl"),
            szInfoTitle: field(title),
            szInfo: field(text),
            dwInfoFlags: NIIF_USER | NIIF_LARGE_ICON,
            hBalloonIcon: icon,
            ..Default::default()
        };
        let shown = if Shell_NotifyIconW(NIM_ADD, &message) == 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
        if shown.is_ok() {
            thread::sleep(Duration::from_secs(10));
            Shell_NotifyIconW(NIM_DELETE, &message);
        }
        DestroyWindow(window);
        shown
    }
}

/// As much of `s` as there's room for. What's too long loses its middle: at
/// the end a title says what became of the file it begins with.
fn field<const N: usize>(s: &str) -> [u16; N] {
    let mut s: Vec<u16> = s.encode_utf16().collect();
    if s.len() >= N {
        let end = s.split_off(s.len() - N / 3);
        s.truncate(N - 2 - end.len());
        s.push('…' as u16);
        s.extend(end);
    }
    s.resize(N, 0);
    s.try_into().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_titles_lose_their_middle() {
        let shown = |s: &str| String::from_utf16(&field::<16>(s)).unwrap();
        assert_eq!(shown("a.zip is here"), "a.zip is here\0\0\0");
        assert_eq!(shown("lighthouse.mkv is here"), "lighthous… here\0");
    }
}
