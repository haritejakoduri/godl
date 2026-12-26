//! godl-setup.exe: a one-click installer for Windows that needs no
//! administrator. It carries godl.exe, puts it in a per-user folder on the
//! user's PATH, and adds a Start Menu shortcut and an entry under
//! Settings > Apps. That entry runs it again with -uninstall.
//!
//! Built by scripts/build-windows-installer.sh, which says where the
//! godl.exe to carry is in GODL_PAYLOAD.

#[cfg(windows)]
mod selftest;
#[cfg(windows)]
mod setup;
#[cfg(windows)]
mod system;

#[cfg(windows)]
fn main() {
    setup::main();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("godl-setup is for Windows only");
    std::process::exit(1);
}
