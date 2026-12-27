//! "godl guide".

use std::path::PathBuf;

use anyhow::{Context, Result};
use axum::{Router, response::Html, routing::get};
use clap::Args;
use tokio::net::TcpListener;

use super::interrupted;
use crate::guide;

#[derive(Args)]
pub struct Guide {
    /// Save the guide to this file instead of opening it
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,
}

impl Guide {
    pub async fn run(self) -> Result<()> {
        if let Some(f) = self.output {
            std::fs::write(&f, guide::HTML).with_context(|| format!("writing {}", f.display()))?;
            println!("Saved the guide to {}", f.display());
            return Ok(());
        }
        let l = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/", l.local_addr()?);
        println!("godl guide: {url}");
        // The browser's first request waits in the listener's queue.
        if guide::open_in_browser(&url).is_err() {
            println!("Couldn't open a browser by itself — open that address in one.");
        }
        println!("Press Ctrl+C when you're done.");
        tokio::select! {
            r = async { axum::serve(l, router()).await } => Ok(r?),
            () = interrupted() => Ok(()),
        }
    }
}

pub fn router() -> Router {
    Router::new().route("/", get(async || Html(guide::HTML)))
}
