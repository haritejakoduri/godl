//! "godl telegram".

use std::io::{IsTerminal, Write};

use anyhow::{Result, bail};
use clap::Subcommand;
use serde_json::{Value, json};

use super::or_interrupted;
use crate::daemon::{client, inside::Ask, telegram::Status};

#[derive(Subcommand)]
pub enum Action {
    /// Show whether it's connected, and where files go
    Status,
    /// Connect your bot, or choose another channel for it
    Connect {
        /// Keep the bot, and only choose again where files go
        #[arg(long)]
        again: bool,
    },
    /// Send finished downloads
    Send {
        #[arg(required = true, value_name = "JOB_ID")]
        ids: Vec<String>,
    },
    /// Don't send downloads that wait for it or are being sent
    Stop {
        #[arg(required = true, value_name = "JOB_ID")]
        ids: Vec<String>,
    },
    /// Sign the bot out and forget it
    Off,
}

async fn ask(method: &str, path: &str, body: Value) -> Result<Value> {
    client::web(Ask { method: method.into(), path: path.into(), body, ..Default::default() }).await
}

async fn status() -> Result<Status> {
    Ok(serde_json::from_value(ask("GET", "/api/telegram", Value::Null).await?)?)
}

/// What's typed is as good as a password: it's asked for, so that it doesn't
/// end up in the shell's history.
fn typed(what: &str) -> Result<String> {
    print!("{what}: ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().into())
}

fn say(s: &Status) {
    match &s.state[..] {
        "on" => println!("@{} sends to {}", s.bot, if s.own { "your chat with it" } else { &s.chat }),
        "code" => println!("@{} waits for the code {}", s.bot, s.code),
        _ => println!("Telegram isn't connected. \"godl telegram connect\" does that."),
    }
    if s.waiting > 0 {
        println!("{} waiting to be sent", s.waiting);
    }
    if !s.error.is_empty() {
        println!("{}", s.error);
    }
}

async fn connect(again: bool) -> Result<()> {
    let body = if again {
        json!({})
    } else {
        if !std::io::stdin().is_terminal() {
            bail!("run this in a terminal: it asks for the bot's token");
        }
        println!("1. In Telegram, send /newbot to @BotFather. It gives you a token.");
        let token = typed("   Token")?;
        println!("2. At my.telegram.org, sign in and open “API development tools”.");
        let (id, hash) = (typed("   API ID")?, typed("   API hash")?);
        json!({ "token": token, "api_id": id, "api_hash": hash })
    };
    let s: Status = serde_json::from_value(ask("POST", "/api/telegram/connect", body).await?)?;
    println!("3. Add @{} to your private channel as an admin, then post this there:\n\n   {}\n", s.bot, s.code);
    println!("Or send it to the bot itself. Waiting for it, for ten minutes at most…");
    or_interrupted(async {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let s = status().await?;
            if s.state != "code" {
                if !s.error.is_empty() {
                    bail!("{}", s.error);
                }
                say(&s);
                return Ok(());
            }
        }
    })
    .await
}

impl Action {
    pub async fn run(self) -> Result<()> {
        match self {
            Self::Status => say(&status().await?),
            Self::Connect { again } => connect(again).await?,
            Self::Send { ids } => {
                let r = ask("POST", "/api/telegram/send", json!({ "ids": ids })).await?;
                println!("{} on the way to Telegram; \"godl status\" shows how far", r["sent"]);
            }
            Self::Stop { ids } => {
                ask("POST", "/api/telegram/stop", json!({ "ids": ids })).await?;
                println!("Not sent");
            }
            Self::Off => {
                ask("DELETE", "/api/telegram", Value::Null).await?;
                println!("The bot is signed out. What it has sent stays in Telegram.");
            }
        }
        Ok(())
    }
}
