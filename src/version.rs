//! godl's version, from Cargo.toml. Bumping it there and merging to
//! master is what makes the release workflow publish.

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
