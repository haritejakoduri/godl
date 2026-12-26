//! Replaces the running godl with the latest release.

use anyhow::Result;

use crate::progress::Emit;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    AlreadyLatest,
    Updated,
    /// No build to download for this platform.
    Unsupported,
    /// Installed by a package manager, which is what should update it.
    Managed,
}

/// The outcome, and the latest version.
pub async fn force_update(_emit: Emit<'_>) -> Result<(Outcome, String)> {
    todo!()
}
