//! Plays things in mpv, or VLC where there's no mpv.

use anyhow::Result;

use crate::progress::Emit;

pub struct Auth {
    pub username: String,
    pub password: String,
}

/// Which player [`play`] would launch: "mpv" or "vlc".
pub fn name() -> Result<&'static str> {
    todo!()
}

/// Starts the player on a file or URL and doesn't wait for it.
pub fn play(_target: &str, _auth: Option<&Auth>) -> Result<()> {
    todo!()
}

/// Plays a page link yt-dlp understands, saving nothing. An empty
/// `format` means the player's best.
pub async fn play_link(_link: &str, _format: &str, _emit: Emit<'_>) -> Result<()> {
    todo!()
}
