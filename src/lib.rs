//! godl: a terminal download manager for HTTP(S), BitTorrent, yt-dlp
//! sites and WebDAV. See README.md for how the pieces fit together.

/// Logs a timestamped line to stderr, which in the daemon is daemon.log.
#[macro_export]
macro_rules! log {
    ($($a:tt)*) => {
        eprintln!("{} {}", chrono::Local::now().format("%Y/%m/%d %H:%M:%S"), format_args!($($a)*))
    };
}

pub mod canceled;
pub mod connections;
pub mod daemon;
pub mod downloader;
pub mod ffmpeg;
pub mod format;
pub mod ghrelease;
pub mod httpserve;
pub mod httpx;
pub mod jobreq;
pub mod jsruntime;
pub mod limiter;
pub mod notify;
pub mod paths;
pub mod progress;
pub mod reqhdr;
pub mod social;
pub mod store;
pub mod torbox;
pub mod torrent;
pub mod urlname;
pub mod version;
pub mod webdav;
pub mod ytdlp;

#[cfg(test)]
mod testutil;
