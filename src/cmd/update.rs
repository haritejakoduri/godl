//! "godl update".

use anyhow::Result;

use super::{or_interrupted, out::StatusLine};
use crate::{
    ffmpeg,
    selfupdate::{self, Outcome},
    ytdlp,
};

const RELEASES: &str = "https://github.com/haritejakoduri/godl/releases/latest";

pub async fn run() -> Result<()> {
    or_interrupted(async {
        let status = StatusLine::new("  ");
        let emit = |m: &str| status.print(m);
        let report = |result: String| {
            status.finish();
            if !result.is_empty() {
                println!("  {result}");
            }
        };
        println!("godl:");
        report(own_result(selfupdate::force_update(&emit).await));
        println!("yt-dlp:");
        report(tool_result(ytdlp::force_update(&emit).await));
        println!("ffmpeg:");
        report(tool_result(ffmpeg::force_update(&emit).await));
        Ok(())
    })
    .await
}

/// Nothing after an update: the progress has said so already.
fn tool_result(r: Result<bool>) -> String {
    match r {
        Err(e) => format!("error: {e:#}"),
        Ok(true) => String::new(),
        Ok(false) => "already up to date.".into(),
    }
}

pub fn own_result(r: Result<(Outcome, String)>) -> String {
    match r {
        Err(e) => format!("error: {e:#}"),
        Ok((Outcome::Updated, _)) => String::new(),
        Ok((Outcome::AlreadyLatest, _)) => "already up to date.".into(),
        Ok((Outcome::Managed, _)) => "installed via the .deb package — run \"sudo apt update && sudo apt upgrade\" instead.".into(),
        Ok((Outcome::Unsupported, ver)) => {
            format!("{ver} available — no self-update for this platform/install; grab it from {RELEASES}")
        }
    }
}
