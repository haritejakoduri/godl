//! godl: a terminal download manager for HTTP(S), BitTorrent, yt-dlp
//! sites and WebDAV. See README.md for how the pieces fit together.

/// Logs a timestamped line to stderr, which in the daemon is daemon.log.
#[macro_export]
macro_rules! log {
    ($($a:tt)*) => {
        eprintln!("{} {}", chrono::Local::now().format("%Y/%m/%d %H:%M:%S"), format_args!($($a)*))
    };
}

#[cfg(any(target_env = "musl", test))]
pub mod alloc;
#[cfg(target_os = "android")]
pub mod android;
pub mod appwindow;
pub mod autostart;
pub mod backup;
pub mod bin_it;
pub mod browsers;
pub mod canceled;
pub mod cast;
pub mod cmd;
pub mod connections;
pub mod daemon;
pub mod desktop;
pub mod devices;
pub mod disk;
pub mod downloader;
pub mod feed;
pub mod ffmpeg;
pub mod fileserver;
pub mod folders;
pub mod follow;
pub mod format;
pub mod gallerydl;
pub mod ghrelease;
pub mod guide;
pub mod httpserve;
pub mod httpx;
#[cfg(any(target_os = "ios", all(unix, debug_assertions)))]
pub mod ios;
pub mod iptv;
pub mod jobreq;
pub mod jsruntime;
pub mod kinds;
pub mod library;
pub mod limiter;
pub mod lyrics;
pub mod messages;
pub mod mpv;
pub mod notify;
mod openwith;
pub mod paths;
pub mod phone;
pub mod process;
pub mod progress;
pub mod proxy;
pub mod qr;
pub mod refusal;
pub mod remote;
pub mod reqhdr;
pub mod selfupdate;
pub mod series;
mod show;
pub mod social;
pub mod song;
pub mod songs;
pub mod sponsor;
pub mod store;
pub mod summary;
pub mod tailscale;
pub mod takeout;
pub mod telegram;
pub mod torbox;
pub mod torrent;
pub mod tray;
pub mod tui;
pub mod unpack;
pub mod urlname;
pub mod version;
pub mod webcert;
pub mod webdav;
pub mod webui;
#[cfg(windows)]
pub mod windows;
pub mod ytdlp;

#[cfg(test)]
mod testutil;
