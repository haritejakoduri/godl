//! The error a transfer ends with when it was asked to stop, as opposed
//! to failing.

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("canceled")]
pub struct Canceled;

pub fn is_canceled(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<Canceled>())
}
