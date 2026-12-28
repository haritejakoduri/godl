//! What the menu's items do.

use std::time::Duration;

use anyhow::{Context, Result};

use crate::{
    appwindow,
    daemon::{
        client,
        protocol::{Cmd, Request},
    },
    notify, paths,
    selfupdate::{self, Outcome},
    store::{DEFAULT_WEBUI_PORT, Settings},
    summary, webui,
};

/// Starts godl if it isn't running, and turns the web interface on if it's
/// off: for someone who never opens a terminal, this is the only way to it.
pub async fn open_web_ui() -> Result<()> {
    client::ensure_running().await?;
    let mut s = client::call(Request::new(Cmd::GetSettings)).await?.settings.context("the daemon returned no settings")?;
    if !s.webui {
        s.webui = true;
        client::call(Request { settings: Some(s.clone()), ..Request::new(Cmd::SetSettings) }).await?;
    }
    // Local mode lets this user in by a token rather than a password.
    let token = if s.webui_network { None } else { Some(webui::token(&paths::data_dir()?)?) };
    appwindow::open(&web_ui_url(&s, token.as_deref()))
}

fn web_ui_url(s: &Settings, token: Option<&str>) -> String {
    let scheme = if s.webui_network && s.webui_https { "https" } else { "http" };
    let port = if s.webui_port == 0 { DEFAULT_WEBUI_PORT } else { s.webui_port };
    let query = token.map(|t| format!("?token={t}")).unwrap_or_default();
    format!("{scheme}://127.0.0.1:{port}/{query}")
}

/// What "godl update" does to godl itself. A message says how it went, as a
/// menu has no place to.
pub async fn check_for_updates() -> Result<()> {
    let update = tokio::time::timeout(Duration::from_secs(15 * 60), selfupdate::force_update(&|_| {}));
    let mut r = update.await.context("it took too long").and_then(|r| r);
    let (title, mut text) = said(&r);
    // Only a restart puts the new version to work.
    if let Ok((Outcome::Updated, _)) = r
        && let Err(e) = client::restart().await
    {
        text = "It didn’t start by itself. “Open godl” starts it.".into();
        r = Err(e.context("starting the new version"));
    }
    notify::send(&title, &text).await;
    r.map(drop)
}

fn said(r: &Result<(Outcome, String)>) -> (String, String) {
    let (title, text) = match r {
        Err(e) => ("Updating godl didn’t work".into(), summary::why(&e.root_cause().to_string())),
        Ok((Outcome::Updated, v)) => (format!("godl {v} is here"), "Your downloads go on from where they were.".into()),
        Ok((Outcome::AlreadyLatest, v)) => ("godl is up to date".into(), format!("{v} is the newest there is.")),
        Ok((Outcome::Managed, _)) => {
            ("Your system updates godl".into(), "It was installed as a package, and is updated like the others.".into())
        }
        Ok((Outcome::Unsupported, v)) => (
            format!("godl {v} is out"),
            concat!("This one can’t update itself. Get it from ", env!("CARGO_PKG_REPOSITORY"), "/releases").into(),
        ),
    };
    (title, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_ui_links() {
        let mut s = Settings { webui_port: 0, webui_https: true, ..Default::default() };
        assert_eq!(web_ui_url(&s, Some("abc")), "http://127.0.0.1:8787/?token=abc");
        s.webui_network = true;
        s.webui_port = 9000;
        assert_eq!(web_ui_url(&s, None), "https://127.0.0.1:9000/");
    }
}
