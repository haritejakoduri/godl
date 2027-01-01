//! The bits of Windows nothing else wraps.

use std::{
    ffi::OsString,
    fs::File,
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr, thread,
    time::Duration,
};

use anyhow::{Result, bail};
use windows_sys::Win32::{
    Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, GetVolumePathNameW},
    System::{
        Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        IO::DeviceIoControl,
        Ioctl::FSCTL_SET_SPARSE,
        LibraryLoader::GetModuleHandleW,
        Power::SetSuspendState,
    },
    UI::{
        Shell::{
            ASSOCF_NONE, ASSOCSTR_EXECUTABLE, ASSOCSTR_FRIENDLYAPPNAME, AssocQueryStringW, FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION,
            FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
            FOLDERID_Videos, ILCreateFromPathW, ILFree, NIF_ICON, NIF_INFO, NIF_TIP, NIIF_LARGE_ICON, NIIF_USER, NIM_ADD, NIM_DELETE,
            NOTIFYICONDATAW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, SHFILEOPSTRUCTW, SHFileOperationW, SHGetKnownFolderPath,
            SHOpenFolderAndSelectItems, SHQUERYRBINFO, SHQueryRecycleBinW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE, LoadIconW},
    },
};

/// Where Downloads and the like really are: Explorer lets people move them to
/// another drive.
pub fn known_folder(name: &str) -> Option<PathBuf> {
    let id = match name {
        "Downloads" => FOLDERID_Downloads,
        "Documents" => FOLDERID_Documents,
        "Music" => FOLDERID_Music,
        "Pictures" => FOLDERID_Pictures,
        "Videos" => FOLDERID_Videos,
        _ => return None,
    };
    let mut p = ptr::null_mut();
    // SAFETY: on success `p` is a NUL-terminated string that's ours to free,
    // which is right on failure too.
    unsafe {
        let ok = SHGetKnownFolderPath(&id, 0, ptr::null_mut(), &mut p) == 0;
        let dir = (ok && !p.is_null()).then(|| {
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            OsString::from_wide(std::slice::from_raw_parts(p, len)).into()
        });
        CoTaskMemFree(p.cast());
        dir
    }
}

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain([0]).collect()
}

/// Moves a file or folder to the Recycle Bin. Only disks that are part of the
/// computer, or as good as, have one: elsewhere Windows deletes for good
/// without a word, so that isn't asked of it.
pub fn recycle(path: &Path) -> Result<bool> {
    const DRIVE_FIXED: u32 = 3;
    let mut root = [0u16; 261];
    let mut from = wide(path);
    // A list of names, which another NUL ends.
    from.push(0);
    let count = |root: &[u16]| {
        let mut i = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
        // SAFETY: a NUL-terminated string, and a struct that says its size.
        (unsafe { SHQueryRecycleBinW(root.as_ptr(), &mut i) } == 0).then_some(i.i64NumItems)
    };
    // SAFETY: a NUL-terminated string and a buffer with its length.
    let fixed = unsafe {
        GetVolumePathNameW(from.as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0 && GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED
    };
    // The function below knows no longer paths.
    if !fixed || from.len() > 260 {
        return Ok(false);
    }
    let Some(before) = count(&root) else { return Ok(false) };
    // Should it not fit in the bin, Windows asks, whatever else it's told.
    let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING;
    let mut op = SHFILEOPSTRUCTW { wFunc: FO_DELETE, pFrom: from.as_ptr(), fFlags: flags as u16, ..Default::default() };
    // SAFETY: the list outlives the call, and the rest may be left out.
    let failed = unsafe { SHFileOperationW(&mut op) };
    if failed != 0 || op.fAnyOperationsAborted != 0 {
        bail!("Windows answered {failed:#x}");
    }
    if count(&root).is_some_and(|after| after <= before) {
        crate::log!("{} may be deleted for good: the Recycle Bin has no more in it than before", path.display());
    }
    Ok(true)
}

/// How much more can be saved there, and how much that disk holds.
pub fn disk_space(dir: &Path) -> Option<(u64, u64)> {
    let (dir, mut free, mut all) = (wide(dir), 0, 0);
    // SAFETY: a NUL-terminated string, two numbers to fill in, and one that
    // needn't be.
    unsafe { GetDiskFreeSpaceExW(dir.as_ptr(), &mut free, &mut all, ptr::null_mut()) != 0 }.then_some((free, all))
}

/// The drives with something in them, named as in Explorer: "Films (D:)".
pub fn drives() -> Vec<(String, PathBuf)> {
    // SAFETY: it takes nothing.
    let there = unsafe { GetLogicalDrives() };
    let letters = (0..26).filter(|i| there & (1 << i) != 0).map(|i| char::from(b'A' + i));
    let drive = |letter: char| {
        let root = PathBuf::from(format!("{letter}:\\"));
        let mut label = [0u16; 261];
        let at = wide(&root);
        // SAFETY: a NUL-terminated string and a buffer with its length; the
        // rest may be left out. It fails for a card reader without a card.
        let ok = unsafe {
            let (none, no) = (ptr::null_mut(), ptr::null_mut());
            GetVolumeInformationW(at.as_ptr(), label.as_mut_ptr(), label.len() as u32, none, none, none, no, 0) != 0
        };
        let label = String::from_utf16_lossy(&label[..label.iter().position(|c| *c == 0).unwrap_or(0)]);
        ok.then(|| (if label.is_empty() { format!("{letter}:") } else { format!("{label} ({letter}:)") }, root))
    };
    letters.filter_map(drive).collect()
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

/// Has the computer sleep.
pub fn sleep() -> Result<()> {
    // SAFETY: it takes no pointers.
    if !unsafe { SetSuspendState(false, false, false) } {
        bail!("{}", io::Error::last_os_error());
    }
    Ok(())
}

/// Opens Explorer with a file or folder selected in it.
pub fn show_in_folder(p: &Path) -> Result<()> {
    let path = wide(p);
    // SAFETY: the path is NUL-terminated, and the list made from it is freed
    // once it has been used.
    unsafe {
        let com = CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let item = ILCreateFromPathW(path.as_ptr());
        let done = if item.is_null() { -1 } else { SHOpenFolderAndSelectItems(item, 0, ptr::null(), 0) };
        if !item.is_null() {
            ILFree(item);
        }
        if com >= 0 {
            CoUninitialize();
        }
        if done < 0 {
            bail!("Explorer couldn’t show {}", p.display());
        }
    }
    Ok(())
}

/// What Windows opens a kind of link or file with: the program, and what
/// it's called.
pub fn opened_by(what: &str) -> Option<(String, String)> {
    let what: Vec<u16> = what.encode_utf16().chain([0]).collect();
    let ask = |about| {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: NUL-terminated strings, and a buffer with its length.
        let r = unsafe { AssocQueryStringW(ASSOCF_NONE, about, what.as_ptr(), ptr::null(), buf.as_mut_ptr(), &mut len) };
        let end = buf.iter().position(|c| *c == 0).unwrap_or(0);
        (r == 0 && end > 0).then(|| String::from_utf16_lossy(&buf[..end]))
    };
    let (exe, name) = (ask(ASSOCSTR_EXECUTABLE), ask(ASSOCSTR_FRIENDLYAPPNAME));
    // That's only what asks what to open it with.
    if exe.as_ref().is_some_and(|e| e.to_lowercase().ends_with("openwith.exe")) || (exe.is_none() && name.is_none()) {
        return None;
    }
    let exe = exe.unwrap_or_default();
    Some((exe.clone(), name.unwrap_or(exe)))
}

/// Tells Explorer that what opens what has changed.
pub fn associations_changed() {
    // SAFETY: this one goes without anything to point at.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, ptr::null(), ptr::null()) }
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
