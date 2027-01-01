//! "godl connection": saved servers for "godl webdav".

use anyhow::{Result, bail};
use clap::{Args, Subcommand};

use super::{help, out, password_or_env, prompt_password};
use crate::connections::{Book, Connection, Kind};

#[derive(Subcommand)]
pub enum Action {
    /// Save a WebDAV connection's credentials for later use
    #[command(long_about = help::CONNECTION_ADD)]
    Add(Add),
    /// List saved connections
    List,
    /// Remove a saved connection
    #[command(visible_alias = "rm")]
    Remove { name: String },
}

#[derive(Args)]
pub struct Add {
    name: String,
    /// WebDAV base URL, must start with http:// or https://
    #[arg(long, default_value = "", hide_default_value = true)]
    url: String,
    /// WebDAV username
    #[arg(long, default_value = "", hide_default_value = true)]
    username: String,
    /// WebDAV password (omit to be prompted, or set GODL_WEBDAV_PASSWORD)
    #[arg(long, default_value = "", hide_default_value = true)]
    password: String,
    /// Skip TLS certificate verification (self-signed https servers)
    #[arg(long)]
    insecure: bool,
}

impl Action {
    pub fn run(self) -> Result<()> {
        match self {
            Self::Add(a) => a.run(),
            Self::List => list(),
            Self::Remove { name } => {
                Book::open()?.remove(&name)?;
                println!("Removed connection {name:?}");
                Ok(())
            }
        }
    }
}

impl Add {
    fn run(self) -> Result<()> {
        if self.name.is_empty() || !self.name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            bail!("connection name must contain only letters, digits, - and _");
        }
        if self.url.is_empty() {
            bail!("--url is required, e.g. --url https://dav.example.com/remote.php/dav/files/alice/");
        }
        if !self.url.starts_with("http://") && !self.url.starts_with("https://") {
            bail!("--url must start with http:// or https://");
        }
        let mut password = password_or_env(self.password, "GODL_WEBDAV_PASSWORD");
        // Without a username the server is taken to need no login.
        if password.is_empty() && !self.username.is_empty() {
            password = prompt_password("WebDAV password: ", "GODL_WEBDAV_PASSWORD")?;
        }
        let saved = format!("Saved connection {:?} (webdav, {})", self.name, self.url);
        Book::open()?.add(Connection {
            name: self.name,
            kind: Kind::WebDav,
            url: self.url,
            username: self.username,
            password,
            insecure: self.insecure,
            created_at: chrono::Local::now(),
        })?;
        println!("{saved}");
        Ok(())
    }
}

fn list() -> Result<()> {
    let all = Book::open()?.list()?;
    if all.is_empty() {
        println!("No connections yet. Try \"godl connection add <name> --url ... --username ...\"");
        return Ok(());
    }
    let rows = all.into_iter().map(|c| {
        let kind = match c.kind {
            Kind::WebDav => "webdav".into(),
            Kind::Ftp => c.url.split(':').next().unwrap_or_default().to_string(),
        };
        vec![c.name, kind, if c.username.is_empty() { "-".into() } else { c.username }, c.url]
    });
    out::table(&["NAME", "TYPE", "USERNAME", "URL"], rows.collect());
    Ok(())
}
