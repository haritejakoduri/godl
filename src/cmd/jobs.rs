//! Listing, controlling and playing jobs.

use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::Args;

use super::{FormatFlags, or_interrupted, out};
use crate::{
    daemon::{
        client,
        protocol::{Cmd, Request},
    },
    format, mpv, paths, refusal,
    store::{Job, JobStatus, JobType},
    summary::Summary,
};

/// A failed job's cell says why.
pub fn status_cell(status: JobStatus, error: &str) -> String {
    let words = refusal::words(error, "").filter(|_| error.starts_with("yt-dlp: "));
    let error = words.as_deref().unwrap_or(error);
    if status == JobStatus::Failed && !error.is_empty() { format!("failed: {error}") } else { status.to_string() }
}

pub fn progress_cell(j: &Job) -> String {
    match (j.bytes_done, j.bytes_total) {
        (done, total) if total > 0 => {
            format!("{:.0}% ({}/{})", format::fraction(done, total) * 100.0, format::bytes(done), format::bytes(total))
        }
        (done, _) if done > 0 => format::bytes(done),
        _ => "-".into(),
    }
}

pub async fn list() -> Result<()> {
    client::ensure_running().await?;
    let jobs = client::call(Request::new(Cmd::List)).await?.jobs;
    if jobs.is_empty() {
        println!("No jobs yet. Try \"godl url\", \"godl social\", or \"godl torrent\".");
        return Ok(());
    }
    let rows = jobs.iter().map(|v| {
        let j = &v.job;
        vec![
            j.id.clone(),
            j.kind.to_string(),
            // One that's held back says what for.
            if v.due != 0 && !v.phase.is_empty() { format!("queued, {}", v.phase) } else { status_cell(j.status, &j.error_msg) },
            progress_cell(j),
            format::speed(v.speed_bps),
            format::truncate(&j.source, 50),
        ]
    });
    out::table(&["ID", "TYPE", "STATUS", "PROGRESS", "SPEED", "SOURCE"], rows.collect());
    Ok(())
}

#[derive(Args)]
pub struct Id {
    job_id: String,
}

impl Id {
    pub async fn run(self, cmd: Cmd, verb: &str) -> Result<()> {
        client::ensure_running().await?;
        let j = client::call(Request::job(cmd, &self.job_id)).await?.into_job()?.job;
        // Pausing or canceling a seeding torrent only ends the upload.
        let seeding = matches!(cmd, Cmd::Pause | Cmd::Cancel) && j.status == JobStatus::Completed;
        let verb = if seeding { "stopped seeding" } else { verb };
        println!("{} {verb} ({}, {}/{})", j.id, j.status, format::bytes(j.bytes_done), format::bytes(j.bytes_total));
        Ok(())
    }
}

#[derive(Args)]
pub struct Retry {
    #[arg(required_unless_present = "refused")]
    job_id: Option<String>,
    /// Everything that failed because a video site refused it
    #[arg(long, conflicts_with = "job_id")]
    refused: bool,
}

impl Retry {
    pub async fn run(self) -> Result<()> {
        if let Some(job_id) = self.job_id {
            return Id { job_id }.run(Cmd::Retry, "retried").await;
        }
        client::ensure_running().await?;
        match client::call(Request::new(Cmd::RetryRefused)).await?.jobs.len() {
            0 => println!("Nothing was refused by its site."),
            1 => println!("Trying 1 download again"),
            n => println!("Trying {n} downloads again, one at a time at first"),
        }
        Ok(())
    }
}

#[derive(Args)]
pub struct IdOrAll {
    #[arg(required_unless_present = "all")]
    job_id: Option<String>,
    /// Every job at once
    #[arg(short, long, conflicts_with = "job_id")]
    all: bool,
}

impl IdOrAll {
    pub async fn run(self, (one, all): (Cmd, Cmd), verb: &str) -> Result<()> {
        if let Some(job_id) = self.job_id {
            return Id { job_id }.run(one, verb).await;
        }
        client::ensure_running().await?;
        client::call(Request::new(all)).await?;
        println!("{}", Summary::of(&client::call(Request::new(Cmd::List)).await?.jobs).line());
        Ok(())
    }
}

#[derive(Args)]
pub struct Remove {
    job_id: String,
    /// Also delete the downloaded file(s)
    #[arg(short, long)]
    purge: bool,
}

impl Remove {
    pub async fn run(self) -> Result<()> {
        client::ensure_running().await?;
        let id = client::call(Request { purge: self.purge, ..Request::job(Cmd::Remove, &self.job_id) }).await?.into_job()?.job.id;
        if self.purge {
            println!("Removed {id} and deleted its downloaded file(s)");
        } else {
            println!("Removed {id} from the list (files kept)");
        }
        Ok(())
    }
}

#[derive(Args)]
pub struct Stream {
    job_id: String,
    /// Which file to play, numbered as in "godl torrent --list-files" (default: the largest video/audio file)
    #[arg(long, value_name = "NUMBER", default_value_t = 0, hide_default_value = true)]
    file: usize,
    /// Print the stream URL instead of launching a player
    #[arg(long)]
    url: bool,
}

impl Stream {
    pub async fn run(self) -> Result<()> {
        client::ensure_running().await?;
        let jobs = client::call(Request::new(Cmd::List)).await?.jobs;
        let Some(j) = jobs.into_iter().map(|v| v.job).find(|j| j.id == self.job_id) else {
            bail!("job {} not found", self.job_id);
        };
        if j.kind != JobType::Torrent {
            bail!("job {} is a {} job; godl stream is for torrents (use \"o\" in godl status for the others)", j.id, j.kind);
        }
        let target = match j.resolved_paths.first() {
            Some(_) if j.status == JobStatus::Completed && self.file > 0 => {
                bail!("job {} has finished; open the file you want from {}", j.id, j.output)
            }
            Some(first) if j.status == JobStatus::Completed => paths::to_string(&Path::new(&j.output).join(first)),
            _ => client::call(Request { file_index: self.file, ..Request::job(Cmd::StreamTorrent, &j.id) }).await?.stream_url,
        };
        if self.url {
            println!("{target}");
            return Ok(());
        }
        mpv::play(&target, None)?;
        println!("Playing {target}");
        Ok(())
    }
}

#[derive(Args)]
pub struct Play {
    link: String,
    #[command(flatten)]
    pub(super) format: FormatFlags,
}

impl Play {
    pub async fn run(self) -> Result<()> {
        let format = self.format.selector()?;
        or_interrupted(mpv::play_link(&self.link, &format, &|m| println!("{m}"))).await?;
        println!("Playing {} in {}", self.link, mpv::name().context("finding the player")?);
        Ok(())
    }
}
