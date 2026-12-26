//! The end-user guide: one self-contained page inside the binary.

use anyhow::Result;

pub const HTML: &str = include_str!("guide.html");

/// Opens a URL or file in the user's default browser.
pub fn open_in_browser(_target: &str) -> Result<()> {
    todo!()
}
