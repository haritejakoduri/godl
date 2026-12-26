//! The system tray icon: what the daemon is doing at a glance, with a menu
//! to open godl, pause or resume everything, and stop the daemon without
//! hunting for its process.
//!
//! It is a front end like the dashboard, and talks to the daemon the same
//! way. Linux publishes the icon over D-Bus ([`linux`]); Windows and macOS
//! have native ones ([`native`]).

use anyhow::Result;

mod instance;
mod session;
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
mod actions;
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
mod menu;
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
mod terminal;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod icon;
#[cfg(any(windows, target_os = "macos"))]
#[path = "native.rs"]
mod icon;
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod icon {
    pub fn show(_attached: bool) -> anyhow::Result<()> {
        Err(super::Unavailable::Unsupported.into())
    }
}

/// Why there can't be an icon here. Found with `downcast_ref`.
#[derive(Debug, thiserror::Error)]
pub enum Unavailable {
    #[error("the system tray is not available in this build")]
    Unsupported,
    #[error("no desktop session to show a tray icon in")]
    NoSession,
}

/// "godl tray": shows the icon until told to quit. Blocks; call it on the
/// main thread, outside any async runtime, as macOS and Windows insist.
///
/// The daemon isn't started for the user, and the icon stays when it stops,
/// offering to start it again.
pub fn run() -> Result<()> {
    start(false)
}

/// The daemon's own icon, gone when the daemon is. Quiet about every
/// reason there might not be one: nobody asked for it, and a server
/// shouldn't log a complaint at every start.
pub fn attach() -> Result<()> {
    match start(true) {
        Err(e) if e.is::<Unavailable>() || e.is::<instance::AlreadyRunning>() => Ok(()),
        r => r,
    }
}

fn start(attached: bool) -> Result<()> {
    session::check()?;
    let _lock = instance::claim(&instance::path())?;
    icon::show(attached)
}

/// Decodes one of godl's own icons to (RGBA, width, height).
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn rgba(png: &[u8]) -> (Vec<u8>, u32, u32) {
    let mut r = png::Decoder::new(std::io::Cursor::new(png)).read_info().expect("a valid built-in icon");
    let mut buf = vec![0; r.output_buffer_size().expect("a small icon")];
    let info = r.next_frame(&mut buf).expect("a valid built-in icon");
    debug_assert_eq!((info.color_type, info.bit_depth), (png::ColorType::Rgba, png::BitDepth::Eight));
    (buf, info.width, info.height)
}
