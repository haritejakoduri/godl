//! The end-user guide: one self-contained page inside the binary.

use std::{process::Command, sync::LazyLock};

use anyhow::{Context, Result};
use axum::{
    http::header,
    response::{Html, IntoResponse},
};
use base64::{Engine, engine::general_purpose::STANDARD};

use crate::{process, webui};

/// All of it is in here, the letters too, so that it can be saved as a file.
pub static HTML: LazyLock<String> = LazyLock::new(|| {
    let (kind, font) = webui::asset("font.woff2").expect("one of the web page's files");
    let water = include_str!("water.css").replace("url(font.woff2)", &format!("url(data:{kind};base64,{})", STANDARD.encode(font)));
    include_str!("guide.html").replacen("/* water.css goes here (see guide.rs), so that the guide is one file. */", &water, 1)
});

/// Serves it, with leave to be itself and nothing else: its style and
/// script are inside, which the web interface's own policy would block.
pub async fn page() -> impl IntoResponse {
    let policy = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; font-src data:; img-src data:; \
                  base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
    ([(header::CONTENT_SECURITY_POLICY, policy)], Html(HTML.as_str()))
}

/// Opens a URL or file in the user's default browser.
pub fn open_in_browser(target: &str) -> Result<()> {
    let mut cmd;
    if cfg!(windows) {
        cmd = Command::new("rundll32");
        cmd.arg("url.dll,FileProtocolHandler");
    } else if cfg!(target_os = "macos") {
        cmd = Command::new("open");
    } else {
        cmd = Command::new("xdg-open");
    }
    process::spawn_detached(cmd.arg(target)).context("opening a browser")
}
