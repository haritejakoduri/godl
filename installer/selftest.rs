//! `godl-setup.exe -selftest`: tries the parts only Windows can, on
//! throwaway state — never the real PATH, and nothing is stopped.

use std::{env, fs, io, process::exit};

use anyhow::{Context, Result, ensure};
use godl::version::VERSION;
use winreg::{
    RegKey, RegValue,
    enums::{HKEY_CURRENT_USER, REG_EXPAND_SZ, REG_SZ, RegType},
    types::ToRegValue,
};

use crate::{
    setup::{GODL_EXE, installed_version},
    system::{processes_named, same_entry, split_path, update_path},
};

pub fn run() {
    let mut failed = false;
    for (name, r) in [
        ("split_path", split()),
        ("update_path (REG_SZ)", path_value(REG_SZ)),
        ("update_path (REG_EXPAND_SZ)", path_value(REG_EXPAND_SZ)),
        ("processes_named", own_process()),
        ("installed_version", payload_version()),
    ] {
        match r {
            Ok(()) => println!("PASS {name}"),
            Err(e) => {
                failed = true;
                println!("FAIL {name}: {e:#}");
            }
        }
    }
    println!("\nSELFTEST {}", if failed { "FAILED" } else { "OK" });
    if failed {
        exit(1);
    }
}

fn split() -> Result<()> {
    let got = split_path(r"C:\a;;C:\b\;C:\c");
    ensure!(got == [r"C:\a", r"C:\b\", r"C:\c"], "got {got:?}");
    ensure!(same_entry(r"C:\Foo\", r"c:\foo"), "case and trailing slashes shouldn't matter");
    Ok(())
}

/// In a key of its own, gone again afterwards.
fn path_value(kind: RegType) -> Result<()> {
    const KEY: &str = r"Software\godl-installer-selftest";
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let _ = user.delete_subkey_all(KEY);
    let (key, _) = user.create_subkey(KEY).context("creating a scratch key")?;
    let r = path_value_in(&key, kind);
    drop(key);
    user.delete_subkey_all(KEY)?;
    r
}

fn path_value_in(key: &RegKey, kind: RegType) -> Result<()> {
    let theirs = r"C:\existing\path";
    let ours = r"C:\Users\Test\AppData\Local\Programs\godl";
    key.set_raw_value("Path", &RegValue { vtype: kind.clone(), ..theirs.to_reg_value() })?;
    let check = |add: bool, changes: bool, want: &str| -> Result<()> {
        ensure!(update_path(key, ours, add)? == changes, "add={add}: expected changed={changes}");
        let got: String = key.get_value("Path")?;
        ensure!(got == want, "add={add}: Path={got:?}, want {want:?}");
        ensure!(key.get_raw_value("Path")?.vtype == kind, "add={add}: the value's type changed");
        Ok(())
    };
    let both = format!("{theirs};{ours}");
    check(true, true, &both)?;
    check(true, false, &both)?;
    check(false, true, theirs)?;
    check(false, false, theirs)
}

fn own_process() -> Result<()> {
    let exe = env::current_exe()?;
    let name = exe.file_name().context("no file name")?.to_string_lossy();
    let found = processes_named(&name)?;
    ensure!(found.contains(&std::process::id()), "{name}: found {found:?}, not our own {}", std::process::id());
    Ok(())
}

fn payload_version() -> Result<()> {
    let dir = env::temp_dir().join(format!("godl-selftest-{}", std::process::id()));
    fs::create_dir_all(&dir)?;
    let r = payload_version_in(&dir.join("godl.exe"));
    let _ = fs::remove_dir_all(dir);
    r
}

fn payload_version_in(exe: &std::path::Path) -> Result<()> {
    ensure!(installed_version(exe).is_none(), "found a version where there's no file");
    fs::write(exe, GODL_EXE).or_else(|e: io::Error| Err(e).context("writing a copy"))?;
    let got = installed_version(exe);
    ensure!(got.as_deref() == Some(VERSION), "got {got:?}, want {VERSION}");
    Ok(())
}
