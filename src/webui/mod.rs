//! The HTTP side of the browser interface.

use std::path::Path;

use anyhow::Result;

/// Where the daemon offers its certificate when serving https.
pub const CERT_PATH: &str = "/godl.crt";

/// The credential for local mode, made on first use.
pub fn token(_data_dir: &Path) -> Result<String> {
    todo!()
}
