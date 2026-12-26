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
    store::{DEFAULT_WEBUI_PORT, JobStatus, Settings},
    webui,
};

/// Sends `cmd` for every job in one of `statuses`. One that ended or was
/// removed meanwhile mustn't stop the rest, and is no news to the user.
async fn bulk(cmd: Cmd, statuses: &[JobStatus]) -> Result<()> {
    for j in client::call(Request::new(Cmd::List)).await?.jobs {
        if statuses.contains(&j.job.status) {
            let _ = client::call(Request::job(cmd, &j.job.id)).await;
        }
    }
    Ok(())
}

pub async fn pause_all() -> Result<()> {
    bulk(Cmd::Pause, &[JobStatus::Active, JobStatus::Queued]).await
}

pub async fn resume_all() -> Result<()> {
    bulk(Cmd::Resume, &[JobStatus::Paused]).await
}

/// Turns the web interface on if it's off: for someone who never opens a
/// terminal, this is the only way to it.
pub async fn open_web_ui() -> Result<()> {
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

/// Says so either way: the menu blinking is no different from a crash.
pub async fn restart_daemon() -> Result<()> {
    let r = client::restart().await;
    let said = match &r {
        Ok(()) => "Background daemon restarted. Downloads carry on from where they were.".into(),
        Err(e) => format!("Couldn't restart the daemon: {e:#}"),
    };
    notify::send("godl", &said).await;
    r
}

/// What "godl update" does to godl itself, reported as a notification.
pub async fn check_for_updates() -> Result<()> {
    let update = tokio::time::timeout(Duration::from_secs(15 * 60), selfupdate::force_update(&|_| {}));
    let said = match update.await.context("timed out").and_then(|r| r) {
        Err(e) => {
            notify::send("godl", &format!("Update check failed: {e:#}")).await;
            return Err(e);
        }
        Ok((Outcome::Updated, latest)) => {
            // Only a restart puts the new version to work.
            notify::send("godl", &format!("Updated to {latest}. Restarting the daemon…")).await;
            return restart_daemon().await;
        }
        Ok((Outcome::Managed, latest)) => format!("godl {latest} is available — install it with your package manager."),
        Ok((Outcome::Unsupported, _)) => "This build can't update itself. Reinstall to upgrade.".into(),
        Ok((Outcome::AlreadyLatest, _)) => "godl is already up to date.".into(),
    };
    notify::send("godl", &said).await;
    Ok(())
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
