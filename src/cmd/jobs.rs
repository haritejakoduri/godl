//! Listing, controlling and playing jobs.

use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::Args;

use super::{FormatFlags, call_or_ask, or_interrupted, out};
use crate::{
    bin_it,
    daemon::{
        client,
        protocol::{Cmd, Request},
        whendone::What,
    },
    format, mpv, paths, refusal, show,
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
            if v.due != 0 && !v.phase.is_empty() {
                format!("queued, {}", v.phase)
            } else if j.options.torbox_only && j.status.finished() {
                "in TorBox".into()
            } else {
                status_cell(j.status, &j.error_msg)
            },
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
        let note = client::call(Request::new(all)).await?.note;
        if !note.is_empty() {
            println!("{note}.");
        }
        println!("{}", Summary::of(&client::call(Request::new(Cmd::List)).await?.jobs).line());
        Ok(())
    }
}

#[derive(Args)]
pub struct Remove {
    job_id: String,
    /// Also delete the downloaded file(s): into the Recycle Bin or Trash, where there is one
    #[arg(short, long)]
    purge: bool,
    /// Also delete a torrent from your TorBox account, where it stays otherwise if it was only stored there
    #[arg(long)]
    from_torbox: bool,
    /// Don't ask before deleting for good what can't go to the bin
    #[arg(short, long)]
    yes: bool,
}

impl Remove {
    pub async fn run(self) -> Result<()> {
        client::ensure_running().await?;
        let req = Request { purge: self.purge, from_torbox: self.from_torbox, ..Request::job(Cmd::Remove, &self.job_id) };
        let Some(r) = call_or_ask(req, self.yes, "Delete for good?").await? else {
            bail!("nothing was removed (use --yes to delete for good without being asked)");
        };
        let job = r.into_job()?.job;
        let id = job.id;
        if job.options.torbox_only {
            println!(
                "Removed {id} from the list{}",
                if self.from_torbox { " and from your TorBox account" } else { " (it stays in your TorBox account)" }
            );
        } else if self.purge && bin_it::has_one() && !self.yes {
            println!("Removed {id}; what it downloaded is in the {}", bin_it::NAME);
        } else if self.purge {
            println!("Removed {id} and deleted its downloaded file(s)");
        } else {
            println!("Removed {id} from the list (files kept)");
        }
        Ok(())
    }
}

#[derive(Args)]
pub struct DownloadHere {
    job_id: String,
    /// Only these of its files, as for "godl torrent"
    #[arg(long, default_value = "", hide_default_value = true)]
    files: String,
}

impl DownloadHere {
    pub async fn run(self) -> Result<()> {
        client::ensure_running().await?;
        let mut req = Request::job(Cmd::DownloadHere, &self.job_id);
        req.options.torrent_files = self.files;
        let j = client::call(req).await?.into_job()?.job;
        println!("{} is downloaded to {}; it stays in your TorBox account, too", j.id, j.output);
        Ok(())
    }
}

impl Id {
    pub async fn next(self) -> Result<()> {
        client::ensure_running().await?;
        let req = Request { source: "first".into(), ..Request::job(Cmd::Move, &self.job_id) };
        println!("{} starts next", client::call(req).await?.into_job()?.job.id);
        Ok(())
    }
}

#[derive(Args)]
pub struct Rename {
    job_id: String,
    /// The new name; without an extension, it keeps the one it has
    name: String,
}

impl Rename {
    pub async fn run(self) -> Result<()> {
        client::ensure_running().await?;
        let j = client::call(Request { source: self.name, ..Request::job(Cmd::Rename, &self.job_id) }).await?.into_job()?.job;
        match j.options.rename.as_str() {
            "" => println!("Renamed {}", j.id),
            name => println!("{} will be called {name} once it's here", j.id),
        }
        Ok(())
    }
}

#[derive(Args)]
pub struct NewLink {
    job_id: String,
    link: String,
    /// Start over without being asked if it can't go on from there
    #[arg(short, long)]
    yes: bool,
}

impl NewLink {
    pub async fn run(self) -> Result<()> {
        client::ensure_running().await?;
        let req = Request { source: self.link, ..Request::job(Cmd::NewLink, &self.job_id) };
        match call_or_ask(req, self.yes, "Start over from the new link?").await? {
            Some(r) => println!("{} goes on from the new link", r.into_job()?.job.id),
            None => bail!("nothing was changed (use --yes to start over without being asked)"),
        }
        Ok(())
    }
}

#[derive(Args)]
pub struct Show {
    job_id: String,
}

impl Show {
    pub async fn run(self) -> Result<()> {
        client::ensure_running().await?;
        let jobs = client::call(Request::new(Cmd::List)).await?.jobs;
        let job = jobs.into_iter().map(|v| v.job).find(|j| j.id == self.job_id);
        show::job(&job.with_context(|| format!("job {} not found", self.job_id))?)
    }
}

#[derive(Args)]
pub struct WhenDone {
    /// sleep, shutdown or nothing; without it, says what's chosen
    #[arg(value_parser = ["sleep", "shutdown", "nothing"])]
    what: Option<String>,
}

impl WhenDone {
    pub async fn run(self) -> Result<()> {
        client::ensure_running().await?;
        let r = client::call(Request { source: self.what.unwrap_or_default(), ..Request::new(Cmd::WhenDone) }).await?;
        let v = r.when_done.unwrap_or_default();
        let then = match v.what {
            What::Nothing => {
                println!("Nothing happens when everything is done.");
                return Ok(());
            }
            What::Sleep => "goes to sleep",
            What::Shutdown => "shuts down",
        };
        match v.left {
            Some(s) => println!("Everything is done. This computer {then} in {s} s; stop that with \"godl when-done nothing\"."),
            None => println!("This computer {then} once everything is done. Stop that with \"godl when-done nothing\"."),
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
