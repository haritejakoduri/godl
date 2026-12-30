//! "godl backup" and "godl restore": settings, channels and the list of
//! downloads as one file.

use std::{
    fs,
    io::{IsTerminal, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use clap::Args;

use super::{password_or_env, prompt_password};
use crate::{
    backup::{self, Answer, Ask, Choice, PARTS},
    daemon::{
        client,
        protocol::{Cmd, Request},
    },
    format, paths,
};

const PASSWORD_ENV: &str = "GODL_BACKUP_PASSWORD";

#[derive(Args)]
pub struct Backup {
    /// Where to save it (default: godl-backup-<date>.godl in this folder)
    file: Option<PathBuf>,
    /// Put passwords, keys and sign-ins in as well, and lock the file with a password
    #[arg(long)]
    with_passwords: bool,
    /// The password to lock it with (omit to be prompted, or set GODL_BACKUP_PASSWORD)
    #[arg(long, default_value = "", hide_default_value = true, requires = "with_passwords")]
    password: String,
    /// Only these: settings, follows, history, servers
    #[arg(long, value_name = "PARTS", value_delimiter = ',')]
    only: Vec<String>,
    /// Replace a file that's there already
    #[arg(long)]
    force: bool,
}

#[derive(Args)]
pub struct Restore {
    file: PathBuf,
    /// The password it's locked with (omit to be prompted, or set GODL_BACKUP_PASSWORD)
    #[arg(long, default_value = "", hide_default_value = true)]
    password: String,
    /// Only these: settings, follows, history, servers
    #[arg(long, value_name = "PARTS", value_delimiter = ',')]
    only: Vec<String>,
    /// Have its settings replace those here
    #[arg(long)]
    replace_settings: bool,
    /// Have the passwords, keys and sign-ins in it replace those here
    #[arg(long)]
    with_passwords: bool,
    /// Don't ask; without the two above, settings and passwords here stay
    #[arg(short, long)]
    yes: bool,
}

async fn ask(what: Ask) -> Result<Answer> {
    let r = client::call(Request { backup: Some(what), ..Request::new(Cmd::Backup) }).await?;
    r.backup.context("the background daemon gave no answer")
}

impl Backup {
    pub async fn run(self) -> Result<()> {
        let to = self.file.unwrap_or_else(|| backup::file_name().into());
        if !self.force && to.exists() {
            bail!("{} is there already (--force replaces it)", to.display());
        }
        let mut password = String::new();
        if self.with_passwords {
            password = password_or_env(self.password, PASSWORD_ENV);
            if password.is_empty() {
                password = prompt_password("Password for this file: ", PASSWORD_ENV)?;
                if password != prompt_password("The same again: ", PASSWORD_ENV)? {
                    bail!("those weren't the same");
                }
            }
            if password.is_empty() {
                bail!("with passwords in it, the file needs a password of its own");
            }
        }
        client::ensure_running().await?;
        let a = ask(Ask::Make { parts: self.only, password }).await?;
        let data = BASE64_STANDARD.decode(&a.data)?;
        paths::write_private(&to, &data).with_context(|| format!("saving {}", to.display()))?;
        println!("Saved {} ({})", to.display(), format::bytes(data.len() as i64));
        contents(&a);
        if !a.again.is_empty() {
            println!("\nNot in it, and to be typed in again:");
            a.again.iter().for_each(|x| println!("  {x}"));
        }
        println!("\nDownloaded files aren't in it. To load it: godl restore {}", to.display());
        Ok(())
    }
}

fn contents(a: &Answer) {
    for p in &a.parts {
        let names = p.names.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
        match p.id.as_str() {
            "settings" => println!("  {}", p.title),
            _ if names.is_empty() => println!("  {}: {}", p.title, p.count),
            _ => println!("  {}: {} ({names}{})", p.title, p.count, if p.count > 4 { ", …" } else { "" }),
        }
    }
}

fn day(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0).map_or("some time".into(), |t| t.with_timezone(&chrono::Local).format("%-d %B %Y").to_string())
}

fn read(file: &Path) -> Result<String> {
    let f = fs::File::open(file).with_context(|| format!("opening {}", file.display()))?;
    let mut data = vec![];
    f.take(backup::MOST as u64 + 1).read_to_end(&mut data).with_context(|| format!("reading {}", file.display()))?;
    if data.len() > backup::MOST {
        bail!("{} is too large to be a backup of godl", file.display());
    }
    Ok(BASE64_STANDARD.encode(data))
}

fn yes(question: &str) -> Result<bool> {
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(matches!(line.trim().to_lowercase().as_str(), "y" | "yes"))
}

impl Restore {
    pub async fn run(self) -> Result<()> {
        if !self.yes && !std::io::stdin().is_terminal() {
            bail!("say --yes to load it without being asked");
        }
        if let Some(p) = self.only.iter().find(|o| !PARTS.iter().any(|(id, _)| id == o)) {
            bail!("{p:?} isn't part of a backup");
        }
        let data = read(&self.file)?;
        client::ensure_running().await?;
        let mut password = password_or_env(self.password, PASSWORD_ENV);
        let mut a = ask(Ask::Look { data: data.clone(), password: password.clone() }).await?;
        if a.locked {
            password = prompt_password("Password of this file: ", PASSWORD_ENV)?;
            if password.is_empty() {
                bail!("this backup is locked with a password");
            }
            a = ask(Ask::Look { data: data.clone(), password: password.clone() }).await?;
        }
        println!("A backup from {}, made by godl {}:", day(a.made), a.version);
        contents(&a);
        if !self.yes && !yes("\nAdd this to what's here?")? {
            bail!("nothing was changed");
        }
        // The settings are the one thing that's replaced, not added.
        let has = |id: &str| a.parts.iter().any(|p| p.id == id) && (self.only.is_empty() || self.only.iter().any(|o| o == id));
        let settings = has("settings") && (self.replace_settings || (!self.yes && yes("Have its settings replace those here?")?));
        let mut secrets = self.with_passwords;
        if !secrets && !self.yes && !a.secrets.is_empty() {
            println!("It also has:");
            a.secrets.iter().for_each(|s| println!("  {s}"));
            secrets = yes("Take these too, in place of those here?")?;
        }
        let parts: Vec<String> =
            PARTS.iter().map(|(id, _)| id.to_string()).filter(|id| if id == "settings" { settings } else { has(id) }).collect();
        if parts.is_empty() {
            bail!("there's nothing to load then");
        }
        let a = ask(Ask::Load { data, password, choice: Choice { parts, secrets } }).await?;
        for p in &a.parts {
            match p.id.as_str() {
                "settings" => println!("{}: replaced", p.title),
                _ => println!("{}: {} added, {} here already or not of use", p.title, p.added, p.count.saturating_sub(p.added)),
            }
        }
        a.notes.iter().for_each(|n| println!("{n}"));
        if !a.again.is_empty() {
            println!("To be typed in again:");
            a.again.iter().for_each(|x| println!("  {x}"));
        }
        Ok(())
    }
}
