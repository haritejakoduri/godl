//! godl's place in the desktop: the application menu and the tray.

use anyhow::{Result, anyhow, bail};
use clap::{Args, Subcommand};

use crate::{autostart, daemon::client, desktop, tray};

#[derive(Subcommand)]
pub enum Desktop {
    /// Add the application menu entry and icons
    Install,
    /// Remove the application menu entry and icons
    Remove,
    /// Report whether the menu entry is installed
    Status,
}

impl Desktop {
    pub fn run(self) -> Result<()> {
        match self {
            Self::Install => {
                desktop::install()?;
                match desktop::status() {
                    Ok((_, at)) => println!(
                        "Added godl to your application menu: {at}\nSearch for \"godl\" in your launcher. It opens the web interface."
                    ),
                    Err(_) => println!("Added godl to your application menu."),
                }
            }
            Self::Remove => {
                desktop::remove()?;
                println!("Removed godl from your application menu.");
            }
            Self::Status => match desktop::status()? {
                (true, at) => println!("Installed: {at}"),
                (false, at) => println!("Not installed (would be {at})\nRun \"godl desktop install\" to add it."),
            },
        }
        Ok(())
    }
}

#[derive(Args)]
pub struct Tray {
    /// Register the tray to start at login, then exit
    #[arg(long)]
    install_autostart: bool,
    /// Remove the login entry, then exit
    #[arg(long)]
    uninstall_autostart: bool,
    /// Internal: ties this icon's lifetime to the daemon that spawned it
    #[arg(long = client::TRAY_ATTACHED_FLAG, hide = true)]
    attached: bool,
}

impl Tray {
    pub fn run(self) -> Result<()> {
        match (self.install_autostart, self.uninstall_autostart) {
            (true, true) => bail!("pass either --install-autostart or --uninstall-autostart, not both"),
            (true, _) => {
                autostart::install()?;
                report("installed");
                return Ok(());
            }
            (_, true) => {
                autostart::remove()?;
                report("removed");
                return Ok(());
            }
            _ => {}
        }
        if self.attached {
            return tray::attach();
        }
        tray::run().map_err(|e| match e.downcast_ref::<tray::Unavailable>() {
            Some(_) => anyhow!("{e:#}\n\nUse \"godl status\" and \"godl restart\" instead"),
            None => e,
        })
    }
}

/// Says where the login entry is, or was, for whoever would undo this by
/// hand.
fn report(done: &str) {
    match autostart::status() {
        Ok((_, at)) => println!("Autostart entry {done}: {at}"),
        Err(_) => println!("Autostart entry {done}."),
    }
}
