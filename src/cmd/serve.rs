//! "godl serve".

use std::{io::IsTerminal, net::IpAddr, path::PathBuf};

use anyhow::{Result, bail};
use clap::Args;

use super::{interrupted, password_or_env, prompt_password};
use crate::{
    fileserver::{self, Config, Share},
    folders::{Private, Whole},
    paths, qr,
};

#[derive(Args)]
pub struct Serve {
    dir: PathBuf,
    /// Address to bind to (default: every interface, and the startup banner lists each one's real IP; use 127.0.0.1 to only allow this machine)
    #[arg(long, default_value = "0.0.0.0")]
    host: String,
    /// Port to listen on (if already in use, tries the next few ports and warns which one it picked)
    #[arg(short, long, default_value_t = 8080)]
    port: u16,
    /// Require this username, along with a password
    #[arg(long, default_value = "", hide_default_value = true)]
    username: String,
    /// Require this password (asked for if only --username is given; or set GODL_SERVE_PASSWORD)
    #[arg(long, default_value = "", hide_default_value = true)]
    password: String,
    /// Allow uploads/deletes over WebDAV (default: read-only)
    #[arg(long)]
    allow_write: bool,
    /// TLS certificate file (use with --tls-key) for https://
    #[arg(long, value_name = "FILE")]
    tls_cert: Option<PathBuf>,
    /// TLS private key file (use with --tls-cert)
    #[arg(long, value_name = "FILE")]
    tls_key: Option<PathBuf>,
    /// Serve https:// with a generated, untrusted self-signed certificate
    #[arg(long)]
    self_signed: bool,
    /// Allow serving on a non-loopback address without a password (anyone who can reach it can download everything)
    #[arg(long)]
    insecure_no_auth: bool,
    /// Allow serving a whole drive or your home folder (default: refused, as it's easily done by mistake)
    #[arg(long)]
    whole: bool,
}

impl Serve {
    pub async fn run(self) -> Result<()> {
        let root = paths::absolute(&self.dir)?;
        if !root.is_dir() {
            bail!("{} is not a directory", self.dir.display());
        }
        let mut password = password_or_env(self.password, "GODL_SERVE_PASSWORD");
        if password.is_empty() && !self.username.is_empty() {
            password = prompt_password("Password for incoming connections: ", "GODL_SERVE_PASSWORD")?;
        }
        if password.is_empty() && !self.insecure_no_auth && !fileserver::is_loopback(&self.host) {
            bail!(
                "refusing to serve {} on {} without a password — anyone who can reach this address could download everything under it. \
                 Pass --password, bind to --host 127.0.0.1 instead, or pass --insecure-no-auth to override",
                root.display(),
                self.host
            );
        }
        let tls_files = match (self.tls_cert, self.tls_key) {
            (Some(_), Some(_)) if self.self_signed => bail!("pass either --tls-cert/--tls-key or --self-signed, not both"),
            (Some(cert), Some(key)) => Some((cert, key)),
            (None, None) => None,
            _ => bail!("--tls-cert and --tls-key must be set together"),
        };
        let share = fileserver::start(Config {
            root,
            private: Private::own()?,
            whole: self.whole,
            username: self.username,
            password,
            allow_write: self.allow_write,
            host: self.host,
            port: self.port,
            self_signed: self.self_signed,
            tls_files,
            insecure_no_auth: self.insecure_no_auth,
        })
        .await
        .map_err(|e| if e.is::<Whole>() { e.context("refusing without --whole") } else { e })?;
        if self.port != 0 && share.port != self.port {
            eprintln!("godl: warning: port {} is already in use, using {} instead", self.port, share.port);
        }
        print!("{}", banner(&share, self.self_signed, &fileserver::reachable_ips()));
        if std::io::stdout().is_terminal()
            && let Some(url) = share.nearby_url()
        {
            println!("\nOr point another phone's camera here:");
            for l in qr::lines(&share.link(&url)) {
                // White on black whatever the terminal's own colours are.
                println!("  \x1b[38;5;231;48;5;16m{l}\x1b[0m");
            }
        }
        interrupted().await;
        println!("\nShutting down...");
        Ok(())
    }
}

/// `ips` are this machine's other addresses.
pub fn banner(s: &Share, self_signed: bool, ips: &[String]) -> String {
    let scheme = if s.tls { "https" } else { "http" };
    let url = |host: &str| {
        let host = if host.contains(':') { format!("[{host}]") } else { host.into() };
        format!("{scheme}://{host}:{}/", s.port)
    };
    let mut out = format!("Serving {}\n", s.root().display());
    let mut line = |l: String| {
        out.push_str(&l);
        out.push('\n');
    };
    // What another device would need, where there is one to give.
    let mut example = url(&s.host);
    if s.host.parse::<IpAddr>().is_ok_and(|ip| ip.is_unspecified()) {
        line("  Reachable at (use whichever address the other device can actually reach):".into());
        for u in std::iter::once("127.0.0.1").chain(ips.iter().map(String::as_str)).map(url) {
            line(format!("    {u}   (WebDAV: {u}dav/)"));
        }
        example = url(ips.first().map_or("127.0.0.1", String::as_str));
    } else {
        line(format!("  Browse:  {example}"));
        line(format!("  WebDAV:  {example}dav/"));
    }
    line(match s.allows_write() {
        true => "  Others can add files and delete them, on that page and over WebDAV.".into(),
        false => "  Read-only — pass --allow-write to let others add files and delete them.".into(),
    });
    line(format!("  {}", s.who_may()));
    if self_signed {
        line("  Self-signed certificate — browsers and WebDAV clients will warn until you trust it.".into());
    }
    let user = if s.username.is_empty() { String::new() } else { format!(" --username {}", s.username) };
    line(format!("Add it as a godl connection with:\n  godl connection add <name> --url {example}dav/{user}\nCtrl+C to stop."));
    out
}
