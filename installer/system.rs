//! The registry, processes, and getting rid of a running program's folder.

use std::{
    env,
    ffi::OsString,
    io,
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    ptr,
};

use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
        Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, OpenProcess, PROCESS_TERMINATE, TerminateProcess},
    },
    UI::WindowsAndMessaging::{HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE},
};
use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ},
    types::ToRegValue,
};

const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\godl";

fn user_key() -> RegKey {
    RegKey::predef(HKEY_CURRENT_USER)
}

/// NotFound as `None`.
fn existing<T>(r: io::Result<T>) -> io::Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn split_path(path: &str) -> Vec<&str> {
    path.split(';').filter(|p| !p.trim().is_empty()).collect()
}

pub fn same_entry(a: &str, b: &str) -> bool {
    a.trim_end_matches('\\').to_lowercase() == b.trim_end_matches('\\').to_lowercase()
}

/// Adds `dir` to the "Path" value under `key` or removes it, and says whether
/// that changed anything. The value keeps its type: the user's PATH is
/// usually of the kind that expands %VARIABLES%, which any in it need.
pub fn update_path(key: &RegKey, dir: &str, add: bool) -> io::Result<bool> {
    let old = existing(key.get_raw_value("Path"))?;
    let text: String = existing(key.get_value("Path"))?.unwrap_or_default();
    let mut parts = split_path(&text);
    let there = parts.iter().position(|p| same_entry(p, dir));
    match (there, add) {
        (None, true) => parts.push(dir),
        (Some(i), false) => drop(parts.remove(i)),
        _ => return Ok(false),
    }
    let text = parts.join(";");
    let mut new = text.to_reg_value();
    // A user without a PATH yet gets what Windows would have made.
    new.vtype = old.map_or(REG_EXPAND_SZ, |v| v.vtype);
    key.set_raw_value("Path", &new)?;
    Ok(true)
}

fn update_user_path(dir: &Path, add: bool) -> io::Result<bool> {
    let key = user_key().open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)?;
    let changed = update_path(&key, &dir.to_string_lossy(), add)?;
    if changed {
        announce_environment();
    }
    Ok(changed)
}

pub fn add_to_path(dir: &Path) -> io::Result<bool> {
    update_user_path(dir, true)
}

pub fn remove_from_path(dir: &Path) -> io::Result<bool> {
    update_user_path(dir, false)
}

/// Tells Explorer and the like, whose new terminals then know the new PATH.
/// Without it that would take logging out.
fn announce_environment() {
    let what: Vec<u16> = "Environment\0".encode_utf16().collect();
    // SAFETY: `what` is NUL-terminated and outlives the call.
    unsafe {
        SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, what.as_ptr() as isize, SMTO_ABORTIFHUNG, 5000, ptr::null_mut());
    }
}

pub fn register_uninstaller(dir: &Path, setup: &Path) -> io::Result<()> {
    let (key, _) = user_key().create_subkey(UNINSTALL_KEY)?;
    key.set_value("DisplayName", &"godl")?;
    key.set_value("DisplayVersion", &godl::version::VERSION)?;
    key.set_value("DisplayIcon", &dir.join("godl.exe").as_os_str())?;
    key.set_value("UninstallString", &format!("\"{}\" -uninstall", setup.display()))?;
    key.set_value("InstallLocation", &dir.as_os_str())?;
    key.set_value("Publisher", &"godl")?;
    key.set_value("NoModify", &1u32)?;
    key.set_value("NoRepair", &1u32)
}

pub fn unregister_uninstaller() -> io::Result<()> {
    existing(user_key().delete_subkey(UNINSTALL_KEY)).map(drop)
}

pub fn processes_named(name: &str) -> io::Result<Vec<u32>> {
    let mut found = vec![];
    // SAFETY: the entry's size is set as the API asks, and the snapshot is
    // closed once, after its last use.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let exe = entry.szExeFile.split(|c| *c == 0).next().unwrap_or_default();
            if String::from_utf16_lossy(exe).eq_ignore_ascii_case(name) {
                found.push(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    Ok(found)
}

/// Returns how many it stopped.
pub fn stop_processes(name: &str) -> usize {
    let stop = |pid: &u32| {
        // SAFETY: the handle is checked, and closed once.
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, *pid);
            if process.is_null() {
                return false;
            }
            let stopped = TerminateProcess(process, 0) != 0;
            CloseHandle(process);
            stopped
        }
    };
    processes_named(name).unwrap_or_default().iter().filter(|pid| stop(pid)).count()
}

/// Removes the folder this program runs from. Windows won't while it runs, so
/// a hidden helper does a moment later. Should that fail, some files are left
/// over and nothing else.
pub fn remove_dir_after_exit(dir: &Path) {
    // Only if it's really where this was installed to, not something
    // GODL_INSTALL_DIR was set to by mistake.
    if env::current_exe().is_ok_and(|exe| exe.parent() != Some(dir)) {
        return;
    }
    // cmd parses its command line itself, so there's no passing it these.
    let dir = dir.to_string_lossy();
    if dir.contains(['"', '&', '|', '<', '>', '^', '%']) {
        return;
    }
    // ping is the pause, since "timeout" insists on a console.
    let mut command = OsString::from("/C ping -n 3 127.0.0.1 >nul & rmdir /s /q ");
    command.push(format!("\"{dir}\""));
    let _ = Command::new("cmd")
        .raw_arg(command)
        // A folder that's someone's working directory can't go.
        .current_dir(env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
        .spawn();
}
