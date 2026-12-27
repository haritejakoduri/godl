//! "godl web".

use anyhow::{Context, Result, bail};
use clap::Args;

use super::{password_or_env, prompt_password};
use crate::{
    appwindow,
    daemon::{
        client,
        protocol::{Cmd, Request},
    },
    fileserver, guide, paths,
    store::{DEFAULT_WEBUI_PORT, Settings},
    webui,
};

#[derive(Args, Default)]
pub struct Web {
    /// Turn the web interface off
    #[arg(long)]
    pub off: bool,
    /// Let other devices on your network use it (needs --username and a password)
    #[arg(long)]
    pub network: bool,
    /// Only this machine may use it (the default)
    #[arg(long)]
    pub local: bool,
    /// Username for --network
    #[arg(long, default_value = "", hide_default_value = true)]
    pub username: String,
    /// Password for --network (prompted if omitted; or set GODL_WEB_PASSWORD)
    #[arg(long, default_value = "", hide_default_value = true)]
    pub password: String,
    /// Port to serve it on (default: the one it was last on, at first 8787)
    #[arg(long)]
    pub port: Option<u16>,
    /// Print the address without opening anything
    #[arg(long)]
    pub no_open: bool,
    /// Open it as a tab in your default browser, not in a window of its own
    #[arg(long)]
    pub browser: bool,
    /// With --network, serve over TLS so passwords aren't sent in the clear (needs trusting godl's certificate on each device)
    #[arg(long)]
    pub https: bool,
    /// With --network, go back to plain http
    #[arg(long)]
    pub no_https: bool,
}

impl Web {
    /// The settings these flags lead to. `ask` is for a password that's
    /// needed and not yet known.
    pub fn apply(self, mut s: Settings, ask: impl FnOnce() -> Result<String>) -> Result<Settings> {
        if self.off {
            s.webui = false;
            return Ok(s);
        }
        s.webui = true;
        if let Some(p) = self.port {
            s.webui_port = p.into();
        }
        s.webui_network = (s.webui_network || self.network) && !self.local;
        s.webui_https = (s.webui_https || self.https) && !self.no_https;
        if !self.username.is_empty() {
            s.webui_username = self.username;
        }
        if !self.password.is_empty() {
            s.webui_password = self.password;
        }
        // Saved earlier, it just has no effect here.
        if self.https && !s.webui_network {
            bail!(
                "--https applies to --network only: on this machine the address is 127.0.0.1, which browsers already treat as secure, \
                 and a self-signed certificate there would only produce a warning"
            );
        }
        if s.webui_network && s.webui_username.is_empty() {
            bail!(
                "--network needs --username (and a password): anyone who could reach the page could otherwise start and delete downloads"
            );
        }
        if s.webui_network && s.webui_password.is_empty() {
            s.webui_password = ask()?;
        }
        Ok(s)
    }

    pub async fn run(mut self) -> Result<()> {
        if self.network && self.local {
            bail!("pass either --network or --local, not both");
        }
        if self.https && self.no_https {
            bail!("pass either --https or --no-https, not both");
        }
        let (off, no_open, tab) = (self.off, self.no_open, self.browser);
        self.password = password_or_env(self.password, "GODL_WEB_PASSWORD");
        client::ensure_running().await?;
        let before = client::call(Request::new(Cmd::GetSettings)).await?.settings.context("the daemon sent no settings")?;
        let s = self.apply(before.clone(), || prompt_password("Password for the web interface: ", "GODL_WEB_PASSWORD"))?;
        if s != before {
            client::call(Request { settings: Some(s.clone()), ..Request::new(Cmd::SetSettings) }).await?;
        }
        if off {
            println!("godl's web interface is off.");
            return Ok(());
        }
        let port = port(&s);
        let url = if s.webui_network {
            let (url, text) = network_banner(&s, port, &fileserver::reachable_ips());
            print!("{text}");
            url
        } else {
            let url = local_address(port)?;
            println!("godl's web interface is on, for this machine only:\n  {url}");
            url
        };
        if no_open {
            return Ok(());
        }
        if tab {
            if guide::open_in_browser(&url).is_err() {
                println!("Couldn't open a browser by itself — open that address in one.");
            }
            return Ok(());
        }
        if appwindow::browser().is_none() {
            println!("Opening it as a browser tab — install Chrome, Edge or Chromium for a window of its own.");
        }
        if appwindow::open(&url).is_err() {
            println!("Couldn't open it by itself — open that address in a browser.");
        }
        Ok(())
    }
}

pub fn port(s: &Settings) -> i64 {
    if s.webui_port == 0 { DEFAULT_WEBUI_PORT } else { s.webui_port }
}

/// The token is what lets this browser in.
pub fn local_address(port: i64) -> Result<String> {
    Ok(format!("http://127.0.0.1:{port}/?token={}", webui::token(&paths::data_dir()?)?))
}

/// This machine's address, and what to say.
pub fn network_banner(s: &Settings, port: i64, ips: &[String]) -> (String, String) {
    let scheme = if s.webui_https { "https" } else { "http" };
    let local = format!("{scheme}://127.0.0.1:{port}/");
    let mut out =
        format!("godl's web interface is on, for this machine and your network (sign in as {:?}):\n  {local}\n", s.webui_username);
    for ip in ips {
        out += &format!("  {scheme}://{ip}:{port}/\n");
    }
    if s.webui_https {
        out += "\nIt is served with a certificate godl made itself, so each device will\n\
                refuse the page until you tell it to trust that certificate once:\n";
        if let Some(ip) = ips.first() {
            out += &format!("  https://{ip}:{port}{}\n", webui::CERT_PATH);
        }
        out += "Open that on the device, then install it (on Android: Settings, then\n\
                search for \"CA certificate\"). Until then the page will not load there.\n";
    }
    (local, out)
}
