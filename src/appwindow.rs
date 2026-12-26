//! Opens a page in a window of its own rather than a browser tab.

use std::path::PathBuf;

use anyhow::Result;

/// The browser [`open`] would use for that, if there is one.
pub fn browser() -> Option<PathBuf> {
    todo!()
}

/// Falls back to a tab in the default browser.
pub fn open(_url: &str) -> Result<()> {
    todo!()
}
