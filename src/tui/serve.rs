//! Sharing a folder from the dashboard, as "godl serve" does. The share
//! lasts as long as this overlay: nothing on the dashboard would show
//! that one was still running.

use std::path::PathBuf;

use anyhow::{Result, bail};
use crossterm::event::{KeyCode, KeyEvent};

use super::{
    effects::{Answer, Ask},
    form::{Form, Pressed, Value},
    model::{Next, plain},
    page::{NOTE, Page},
};
use crate::{
    fileserver::{self, Config, Share},
    paths,
};

pub const DIR: usize = 0;
pub const HOST: usize = 1;
pub const PORT: usize = 2;
pub const USERNAME: usize = 3;
pub const PASSWORD: usize = 4;
pub const ALLOW_WRITE: usize = 5;
pub const SELF_SIGNED: usize = 6;
pub const NO_AUTH: usize = 7;

pub struct Serve {
    pub form: Form,
    starting: bool,
    share: Option<Share>,
}

impl Serve {
    /// Starts out as a plain "godl serve" of the Downloads folder.
    pub fn new() -> Self {
        let dir = paths::downloads_dir().map_or_else(|_| ".".into(), |d| paths::to_string(&d));
        let form = Form::new(vec![
            ("Directory", Value::Text(dir)),
            ("Host", Value::Text("0.0.0.0".into())),
            ("Port", Value::Text("8080".into())),
            ("Username", Value::Text(String::new())),
            ("Password", Value::Secret(String::new())),
            ("Allow write (uploads/deletes)", Value::Toggle(false)),
            ("Self-signed HTTPS", Value::Toggle(false)),
            ("Insecure: allow no-auth", Value::Toggle(false)),
            ("Start serving", Value::Button),
        ]);
        Self { form, starting: false, share: None }
    }

    pub fn typing(&self) -> bool {
        self.form.typing()
    }

    pub fn key(&mut self, k: KeyEvent) -> Next {
        if let Some(share) = &self.share {
            return match plain(k) {
                KeyCode::Esc | KeyCode::Char('x') => Next::Leave(format!("stopped serving {}", share.root.display()), None),
                _ => Next::Stay,
            };
        }
        if self.starting && k.code != KeyCode::Esc {
            return Next::Stay;
        }
        match self.form.key(k) {
            Pressed::Nothing => Next::Stay,
            Pressed::Close => Next::close(),
            Pressed::Submit => match self.config() {
                Ok(c) => {
                    self.starting = true;
                    Next::Ask(Ask::Serve(c))
                }
                Err(e) => {
                    self.form.err = format!("{e:#}");
                    Next::Stay
                }
            },
        }
    }

    pub fn config(&self) -> Result<Config> {
        let f = &self.form;
        let dir = f.text(DIR).trim();
        let root = PathBuf::from(paths::resolve_output(dir)?);
        if dir.is_empty() || !root.is_dir() {
            bail!("{dir} is not a directory");
        }
        let host = f.text(HOST).trim().to_string();
        if host.is_empty() {
            bail!("host is required");
        }
        let Ok(port) = f.text(PORT).trim().parse() else {
            bail!("port must be a number between 0 and 65535 (0 = let the OS pick a free port)");
        };
        let (username, password) = (f.text(USERNAME).to_string(), f.text(PASSWORD).to_string());
        if (username.is_empty() || password.is_empty()) && !f.on(NO_AUTH) && !fileserver::is_loopback(&host) {
            bail!(
                "refusing to serve on {host} without a username/password — anyone who can reach this address could download \
                 everything under {dir}. Set both, use host 127.0.0.1, or turn on \"Insecure: allow no-auth\""
            );
        }
        Ok(Config {
            root,
            username,
            password,
            allow_write: f.on(ALLOW_WRITE),
            host,
            port,
            self_signed: f.on(SELF_SIGNED),
            insecure_no_auth: f.on(NO_AUTH),
            tls_files: None,
        })
    }

    pub fn answer(&mut self, answer: Answer) -> Option<Ask> {
        if let Answer::Serving(result) = answer {
            self.starting = false;
            match result {
                Ok(share) => self.share = Some(share),
                Err(e) => self.form.err = format!("{e:#}"),
            }
        }
        None
    }

    pub fn draw(&self, page: &mut Page) {
        if let Some(share) = &self.share {
            page.text(NOTE, "Serving until stopped from here:");
            for l in banner(share, &share.urls()) {
                page.text(Default::default(), l);
            }
            return page.help("esc/x stop serving and return");
        }
        page.text(NOTE, if self.starting { "Starting..." } else { "Serve a local folder over HTTP(S)/WebDAV:" });
        self.form.draw(page, 30, "start");
        page.help("leaving username/password blank requires host 127.0.0.1, or turn on Insecure");
    }
}

pub fn banner(share: &Share, urls: &[String]) -> Vec<String> {
    let mut lines = vec![format!("Serving {}", share.root.display())];
    let dav = |url: &str| format!("{}/dav/", url.trim_end_matches('/'));
    if let [url] = urls {
        lines.extend([format!("Browse:  {url}"), format!("WebDAV:  {}", dav(url))]);
    } else {
        lines.push("Reachable at (whichever address the other device can actually reach):".into());
        lines.extend(urls.iter().map(|u| format!("  {u}   (WebDAV: {})", dav(u))));
    }
    lines.push(if share.allow_write { "Read-write — uploads and deletes over WebDAV are allowed." } else { "Read-only." }.into());
    lines.push(if share.username.is_empty() {
        "No authentication — anyone who can reach this address can download everything above.".into()
    } else {
        format!("Auth: username {:?} required.", share.username)
    });
    if share.tls {
        lines.push("Self-signed certificate — browsers and WebDAV clients will warn until you trust it.".into());
    }
    let local = |u: &&String| u.contains("//127.") || u.contains("//localhost") || u.contains("//[::1]");
    if let Some(url) = urls.iter().find(|u| !local(u)).or(urls.first()) {
        let user = if share.username.is_empty() { String::new() } else { format!(" --username {}", share.username) };
        lines.push(format!("Add as a connection: godl connection add <name> --url {}{user}", dav(url)));
    }
    lines
}
