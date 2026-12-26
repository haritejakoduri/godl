//! The system tray icon.

use anyhow::Result;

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
pub fn run() -> Result<()> {
    todo!()
}

/// The daemon's own icon, gone when the daemon is. Quiet about every
/// reason there might not be one.
pub fn attach() -> Result<()> {
    todo!()
}
