//! The commands that start downloads.

use std::{
    fs,
    io::{BufRead, BufReader, IsTerminal, Write},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use clap::Args;
use futures_util::StreamExt;

use super::{FormatFlags, RequestFlags, interrupted, or_interrupted, out, sure};
use crate::{
    browsers,
    daemon::{
        client,
        protocol::{Cmd, Request, Response},
        ytdlp_auth_args,
    },
    folders, format, jobreq, jsruntime, limiter, proxy, remote,
    reqhdr::HeaderSet,
    series, social,
    store::{JobOptions, JobStatus, VIA_P2P, VIA_TORBOX},
    torrent::Selection,
    urlname::{self, Playlist},
    webdav, ytdlp,
};

#[derive(Args)]
struct Links {
    #[arg(value_name = "LINK")]
    links: Vec<String>,
    /// Read links from this file, one per line ("-" for stdin); blank lines and # comments are skipped
    #[arg(short, long, value_name = "FILE", default_value = "", hide_default_value = true)]
    input_file: String,
    /// Take brackets such as [01-50] in a link as they are; otherwise they stand for a link each, up to 1000
    #[arg(long)]
    as_is: bool,
}

impl Links {
    /// Each link there is once ranges are written out.
    fn all(&self) -> Result<Vec<String>> {
        let given = self.given()?;
        if self.as_is {
            return Ok(given);
        }
        let mut all = vec![];
        for link in given {
            match series::links(&link)? {
                Some(some) => {
                    println!("{} links: {} … {}", some.len(), remote::shown(&some[0]), remote::shown(&some[some.len() - 1]));
                    all.extend(some);
                }
                None => all.push(link),
            }
        }
        Ok(all)
    }

    /// One link, or any number along with -i.
    fn given(&self) -> Result<Vec<String>> {
        let mut all = self.links.clone();
        if self.input_file.is_empty() {
            if all.len() != 1 {
                bail!("accepts 1 link, received {} (use -i for a file of links)", all.len());
            }
            return Ok(all);
        }
        all.extend(match self.input_file.as_str() {
            "-" => read_links(std::io::stdin().lock())?,
            f => read_links(BufReader::new(fs::File::open(f).with_context(|| format!("opening {f}"))?))?,
        });
        if all.is_empty() {
            bail!("no links found in {}", self.input_file);
        }
        Ok(all)
    }
}

/// Where to save, as it was given or else as it's set.
async fn save_to(output: String) -> Result<String> {
    if output.is_empty() { Ok(jobreq::into_folder(&client::downloads().await?)) } else { Ok(output) }
}

/// Its full path, for it to be there.
fn folder(output: &str) -> Result<String> {
    let dir = jobreq::output_path(output, "")?;
    folders::prepare(dir.as_ref())?;
    Ok(dir)
}

pub fn read_links(r: impl BufRead) -> Result<Vec<String>> {
    let mut all = vec![];
    for line in r.lines() {
        let line = line?;
        let line = line.trim();
        if !line.is_empty() && !line.starts_with('#') {
            all.push(line.to_string());
        }
    }
    Ok(all)
}

/// Bytes a second; 0, for no limit, when the flag isn't given.
fn limit_rate(flag: &str) -> Result<i64> {
    if flag.is_empty() { Ok(0) } else { limiter::parse_rate(flag) }
}

/// Starts every request, carrying on past the ones that fail.
async fn start(reqs: Vec<Request>) -> Result<()> {
    client::ensure_running().await?;
    let total = reqs.len();
    let mut failed = 0;
    for req in reqs {
        let to = if req.options.torbox_only { "your TorBox account".into() } else { req.output.clone() };
        let (source, output) = (remote::shown(&req.source), to);
        match (start_one(req).await, total) {
            (Ok((id, note)), 1) => {
                if !note.is_empty() {
                    println!("{note}");
                }
                println!("Started job {id} -> {output}\nTrack it with \"godl status\" or \"godl list\".");
                return Ok(());
            }
            (Err(e), 1) => return Err(e),
            (Ok((id, note)), _) => println!("Started job {id} -> {output}{}{note}", if note.is_empty() { "" } else { " — " }),
            (Err(e), _) => {
                failed += 1;
                eprintln!("failed: {source}: {e:#}");
            }
        }
    }
    let also = if failed > 0 { format!(", {failed} failed") } else { String::new() };
    println!("{} job(s) started{also}. Track them with \"godl status\" or \"godl list\".", total - failed);
    if failed > 0 {
        bail!("{failed} of {total} link(s) could not be started");
    }
    Ok(())
}

/// Its ID, and what the daemon has to say of it.
async fn start_one(req: Request) -> Result<(String, String)> {
    let mut r = client::call(req).await?;
    let note = std::mem::take(&mut r.note);
    let job = r.into_job()?.job;
    if job.status == JobStatus::Failed {
        bail!("job {} failed immediately: {}", job.id, job.error_msg);
    }
    Ok((job.id, note))
}

impl Response {
    pub(super) fn into_job(self) -> Result<crate::daemon::protocol::JobView> {
        self.job.context("the daemon didn't say which job that is")
    }
}

/// For whatever can be downloaded.
#[derive(Args)]
pub struct Sends {
    /// Whether to send it to my Telegram once it's here: yes or no (default: as in the settings)
    #[arg(long, value_name = "YES|NO", value_parser = super::follow::yes)]
    telegram: Option<bool>,
}

#[derive(Args)]
#[command(override_usage = "godl url <LINK> [OPTIONS]\n       godl url -i <LINKS-FILE> [OPTIONS]")]
pub struct Url {
    #[command(flatten)]
    links: Links,
    /// Output file path, or the folder to save into (default: your download folder), with a name derived from the URL or the server's Content-Disposition/Content-Type
    #[arg(short, long, default_value = "", hide_default_value = true)]
    output: String,
    /// Number of concurrent chunks (ignored if the server can't do ranges)
    #[arg(short, long, value_name = "N", default_value_t = 4)]
    concurrency: i64,
    /// Cap this download's speed, e.g. 500K or 2M (default: unlimited)
    #[arg(short = 'R', long, value_name = "RATE", default_value = "", hide_default_value = true)]
    limit_rate: String,
    /// Expected sha256 digest of the completed file; on mismatch the file is deleted and the job fails (default: no verification)
    #[arg(long, value_name = "HEX", default_value = "", hide_default_value = true)]
    sha256: String,
    #[command(flatten)]
    pub(super) request: RequestFlags,
    #[command(flatten)]
    sends: Sends,
}

pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Url {
    pub async fn run(self) -> Result<()> {
        let all = self.links.all()?;
        if !self.sha256.is_empty() {
            if !is_sha256(&self.sha256) {
                bail!("--sha256 must be a 64-character hex digest, got {:?}", self.sha256);
            }
            if all.len() > 1 {
                bail!("--sha256 checks a single file; it can't be used with several links");
            }
        }
        let limit_rate = limit_rate(&self.limit_rate)?;
        let options = JobOptions { to_telegram: self.sends.telegram, ..self.request.options()? };
        let headers = HeaderSet::build(&options.headers, &options.cookies_file)?;
        // Named as a playlist, that's what is wanted of it.
        let verbatim = !self.sha256.is_empty() || (all.len() == 1 && urlname::names_playlist(&self.output));
        let (one, mut lists) = (all.len() == 1, 0);
        let (mut files, mut videos) = (vec![], vec![]);
        if verbatim {
            files = all;
        } else {
            let asked: Vec<_> = all.iter().map(|l| Playlist::of(l, Some(&headers))).collect();
            let found: Vec<_> = futures_util::stream::iter(asked).buffered(8).collect().await;
            for (link, is) in all.into_iter().zip(found) {
                match is {
                    Some(Playlist::Channels) => {
                        let e = urlname::is_channels(&link);
                        if one {
                            bail!("{e:#}, or save the list itself with -o channels.m3u");
                        }
                        eprintln!("failed: {e:#}");
                        lists += 1;
                    }
                    Some(Playlist::Video) => videos.push(link),
                    None => files.push(link),
                }
            }
        }
        let to = save_to(self.output).await?;
        let mut reqs = vec![];
        let keys = Arc::new(remote::Keys::own()?);
        let (servers, mut files): (Vec<_>, Vec<_>) = files.into_iter().partition(|l| remote::is(l));
        for link in servers {
            match on_server(link, &keys).await? {
                (link, None) => files.push(link),
                (link, Some(names)) => {
                    let one = |(source, output)| Request {
                        source,
                        output,
                        concurrency: 1,
                        limit_rate,
                        options: options.clone(),
                        ..Request::new(Cmd::AddUrl)
                    };
                    reqs.extend(jobreq::from_folder(&link, &names, &to)?.into_iter().map(one));
                }
            }
        }
        if !videos.is_empty() {
            let output = folder(&jobreq::video_dir(&to)?)?;
            reqs.extend(videos.into_iter().map(|source| Request {
                source,
                output: output.clone(),
                limit_rate,
                options: options.clone(),
                ..Request::new(Cmd::AddSocial)
            }));
        }
        if !files.is_empty() {
            reqs.extend(as_files(files, &to, self.concurrency, &self.sha256, limit_rate, &options, &headers).await?);
        }
        if !reqs.is_empty() {
            start(reqs).await?;
        }
        if lists > 0 {
            bail!("{lists} link(s) lead to TV channels and weren't downloaded");
        }
        Ok(())
    }
}

/// What an FTP or SFTP link leads to: a file, or a folder with these files.
/// The login it needs is asked for, and put in the link for the daemon.
async fn on_server(mut link: String, keys: &Arc<remote::Keys>) -> Result<(String, Option<Vec<String>>)> {
    loop {
        match remote::look(&link, keys).await {
            Ok(remote::Look::File(_)) => return Ok((link, None)),
            Ok(remote::Look::Folder(..)) => {
                let files = remote::files(&link, keys).await?;
                println!("{} files in {}", files.len(), remote::shown(&link));
                return Ok((link, Some(files)));
            }
            Err(e) if e.is::<remote::NeedsLogin>() && std::io::stdin().is_terminal() => {
                eprintln!("{}: {e}", remote::shown(&link));
                eprint!("Username: ");
                std::io::stderr().flush()?;
                let mut user = String::new();
                std::io::stdin().read_line(&mut user)?;
                if user.trim().is_empty() {
                    return Err(e);
                }
                link = remote::with_login(&link, user.trim(), &rpassword::prompt_password("Password: ")?)?;
            }
            Err(e) if e.is::<remote::NewKey>() => {
                eprintln!("{e}.");
                if !sure("Accept the new key?")? {
                    bail!("{} wasn't downloaded", remote::shown(&link));
                }
                keys.forget(&link)?;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn as_files(
    all: Vec<String>,
    output: &str,
    concurrency: i64,
    sha256: &str,
    limit_rate: i64,
    options: &JobOptions,
    headers: &HeaderSet,
) -> Result<Vec<Request>> {
    let names = if all.len() == 1 && jobreq::names_file(output) {
        // The output names the file already; no need to ask the server.
        vec![String::new()]
    } else {
        let names = all.iter().map(|l| urlname::from_url(l, Some(headers)));
        futures_util::stream::iter(names).buffered(8).collect().await
    };
    let outputs = jobreq::url_outputs(&names, output)?;
    let reqs = all.into_iter().zip(outputs).map(|(source, output)| Request {
        source,
        output,
        concurrency,
        limit_rate,
        sha256: sha256.to_lowercase(),
        options: options.clone(),
        ..Request::new(Cmd::AddUrl)
    });
    Ok(reqs.collect())
}

#[derive(Args)]
#[command(override_usage = "godl social <LINK> [OPTIONS]\n       godl social -i <LINKS-FILE> [OPTIONS]")]
pub struct Social {
    #[command(flatten)]
    links: Links,
    /// Output directory (default: your download folder)
    #[arg(short, long, default_value = "", hide_default_value = true)]
    output: String,
    #[command(flatten)]
    format: FormatFlags,
    /// Download only a part of the video, from this time on, e.g. 2:10
    #[arg(long, value_name = "TIME", value_parser = time)]
    from: Option<f64>,
    /// Where that part ends, e.g. 5:40
    #[arg(long, value_name = "TIME", value_parser = time)]
    to: Option<f64>,
    /// Download the pictures of a post instead of its video: all, or those with these numbers
    #[arg(long, value_name = "1,3,…", num_args = 0..=1, default_missing_value = "", conflicts_with_all = ["from", "to"])]
    photos: Option<String>,
    /// What to do about sponsor parts in YouTube videos (default: as in the settings)
    #[arg(long, value_name = "WHAT", value_parser = ["off", "skip", "cut"])]
    sponsors: Option<String>,
    /// Stay attached and stream yt-dlp's output live instead of returning immediately
    #[arg(short, long)]
    wait: bool,
    /// List available formats/resolutions for <link> and exit, without downloading
    #[arg(short = 'F', long)]
    list_formats: bool,
    /// List available quality presets and exit
    #[arg(long)]
    list_presets: bool,
    /// Cap this download's speed, e.g. 500K or 2M (default: unlimited) — passed straight through to yt-dlp's own --limit-rate
    #[arg(short = 'R', long, value_name = "RATE", default_value = "", hide_default_value = true)]
    limit_rate: String,
    /// Use your browser's logged-in cookies, e.g. "firefox" or "chrome" (yt-dlp's --cookies-from-browser) — fixes login-only, private and age-restricted videos
    #[arg(long, value_name = "BROWSER", default_value = "", hide_default_value = true)]
    cookies_from_browser: String,
    #[command(flatten)]
    request: RequestFlags,
    #[command(flatten)]
    sends: Sends,
}

fn time(s: &str) -> Result<f64, String> {
    crate::format::clock(s).ok_or_else(|| "a time such as 2:10 or 1:02:03".into())
}

impl Social {
    pub async fn run(self) -> Result<()> {
        if self.list_presets {
            out::table(&["PRESET", "DESCRIPTION"], social::PRESETS.iter().map(|p| vec![p.name.into(), p.description.into()]).collect());
            return Ok(());
        }
        let all = self.links.all()?;
        let part = match (self.from, self.to) {
            (None, None) => None,
            (_, None) => bail!("say where the part ends, too: --to 5:40"),
            (from, Some(to)) => Some([from.unwrap_or(0.0), to]),
        };
        let chosen = self.photos.as_deref().unwrap_or_default().split(',').map(str::trim).filter(|n| !n.is_empty());
        let chosen = chosen.map(str::parse).collect::<Result<_, _>>().context("--photos takes numbers, such as 1,3")?;
        let options = JobOptions {
            cookies_from_browser: self.cookies_from_browser,
            part,
            sponsors: self.sponsors.unwrap_or_default(),
            to_telegram: self.sends.telegram,
            pictures: self.photos.is_some(),
            chosen,
            single: part.is_some() || self.photos.is_some(),
            ..self.request.options()?
        };
        if self.list_formats {
            let [link] = &all[..] else { bail!("--list-formats takes exactly one link") };
            return or_interrupted(list_formats(link, &options)).await;
        }
        let format = self.format.selector()?;
        if self.wait && all.len() > 1 {
            bail!("--wait streams one download's output; it can't be used with several links");
        }
        let limit_rate = limit_rate(&self.limit_rate)?;
        let output = folder(&save_to(self.output).await?)?;
        let mut reqs: Vec<Request> = all
            .into_iter()
            .map(|source| Request {
                source,
                output: output.clone(),
                format: format.clone(),
                limit_rate,
                options: options.clone(),
                ..Request::new(Cmd::AddSocial)
            })
            .collect();
        if !self.wait {
            return start(reqs).await;
        }
        client::ensure_running().await?;
        let mut job = client::SocialJob::start(reqs.remove(0)).await?;
        let id = job.job.job.id.clone();
        if !job.note.is_empty() {
            println!("{}", job.note);
        }
        println!("Started job {id} -> {output}");
        let follow = async {
            while let Some(line) = job.next_line().await {
                println!("{line}");
            }
        };
        tokio::select! {
            () = follow => println!("Job {id} finished."),
            () = interrupted() => println!("Interrupted; the download continues in the background. Check it with \"godl status\"."),
        }
        Ok(())
    }
}

/// What yt-dlp can see at a link, straight from it: no job, no download.
async fn list_formats(link: &str, options: &JobOptions) -> Result<()> {
    let status = out::StatusLine::new("");
    let exe = ytdlp::ensure(&|m| status.print(m)).await;
    status.finish();
    let mut cmd = tokio::process::Command::new(exe?);
    cmd.args(ytdlp_auth_args(&browsers::signed_in(options, &browsers::chosen())))
        .args(jsruntime::args(&|m| println!("{m}")).await)
        .args(["-F", link]);
    proxy::lend(cmd.as_std_mut());
    let status = cmd.kill_on_drop(true).status().await.context("starting yt-dlp")?;
    if !status.success() {
        bail!("yt-dlp: {status}");
    }
    Ok(())
}

#[derive(Args)]
#[command(override_usage = "godl torrent <MAGNET-OR-FILE> [OPTIONS]\n       godl torrent -i <LINKS-FILE> [OPTIONS]")]
pub struct Torrent {
    #[command(flatten)]
    links: Links,
    /// Output directory (default: your download folder)
    #[arg(short, long, default_value = "", hide_default_value = true)]
    output: String,
    /// Cap download speed, e.g. 500K or 2M (default: unlimited)
    #[arg(short = 'R', long, value_name = "RATE", default_value = "", hide_default_value = true)]
    limit_rate: String,
    /// List the torrent's files (numbered for --files) and exit, without downloading
    #[arg(long)]
    list_files: bool,
    /// Download only these files: numbers and ranges from --list-files and/or glob patterns, e.g. "1,3-5" or "*.mkv" (default: all)
    #[arg(long, default_value = "", hide_default_value = true)]
    files: String,
    /// Keep seeding after completion until uploaded/size reaches this, e.g. 1.0 (default: stop at completion)
    #[arg(long, value_name = "RATIO", default_value_t = 0.0, hide_default_value = true)]
    seed_ratio: f64,
    /// Keep seeding after completion for this long, e.g. 30m or 2h (default: stop at completion)
    #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "0", hide_default_value = true)]
    seed_time: Duration,
    /// Download it through TorBox (needs your TorBox API key in Settings)
    #[arg(long)]
    torbox: bool,
    /// Only store it in your TorBox account, without downloading it here
    #[arg(long)]
    torbox_only: bool,
    /// Download it straight from peers, even with "Fetch torrents through TorBox" on
    #[arg(long)]
    p2p: bool,
    #[command(flatten)]
    sends: Sends,
}

/// "1h30m", "45s", "1.5h": numbers, each with its unit.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    if s.starts_with('-') {
        return Err("it can't be negative".into());
    }
    let bad = || format!("{s:?} is not a duration such as 30m or 1h30m");
    if s == "0" {
        return Ok(Duration::ZERO);
    }
    let (mut rest, mut secs) = (s, 0.0);
    while !rest.is_empty() {
        let unit = rest.find(|c: char| !c.is_ascii_digit() && c != '.').ok_or_else(bad)?;
        let next = rest[unit..].find(|c: char| c.is_ascii_digit() || c == '.').map_or(rest.len(), |i| unit + i);
        let n: f64 = rest[..unit].parse().map_err(|_| bad())?;
        secs += n * match &rest[unit..next] {
            "ms" => 0.001,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return Err(bad()),
        };
        rest = &rest[next..];
    }
    if s.is_empty() { Err(bad()) } else { Duration::try_from_secs_f64(secs).map_err(|_| bad()) }
}

impl Torrent {
    pub async fn run(self) -> Result<()> {
        let mut all = self.links.all()?;
        for source in &mut all {
            *source = jobreq::torrent_source(source)?;
        }
        if self.list_files {
            let [source] = &all[..] else { bail!("--list-files takes exactly one torrent") };
            return list_files(source).await;
        }
        let limit_rate = limit_rate(&self.limit_rate)?;
        Selection::parse(&self.files)?;
        if self.seed_ratio < 0.0 {
            bail!("--seed-ratio and --seed-time can't be negative");
        }
        let via = match (self.torbox || self.torbox_only, self.p2p) {
            (true, true) => bail!("pick one of --torbox{} and --p2p", if self.torbox_only { "-only" } else { "" }),
            (true, false) if self.seed_ratio > 0.0 || !self.seed_time.is_zero() => {
                bail!("a torrent sent through TorBox isn't seeded from here; drop --seed-ratio/--seed-time")
            }
            (true, false) => VIA_TORBOX,
            (false, true) => VIA_P2P,
            (false, false) => "",
        };
        if self.torbox_only && !self.files.is_empty() {
            bail!("TorBox stores the whole torrent; drop --files");
        }
        let output = jobreq::output_path(&save_to(self.output).await?, "")?;
        let options = JobOptions {
            torrent_files: self.files,
            seed_ratio: self.seed_ratio,
            seed_time_sec: self.seed_time.as_secs() as i64,
            via: via.into(),
            torbox_only: self.torbox_only,
            to_telegram: self.sends.telegram,
            ..Default::default()
        };
        let reqs = all.into_iter().map(|source| Request {
            source,
            output: output.clone(),
            limit_rate,
            options: options.clone(),
            ..Request::new(Cmd::AddTorrent)
        });
        start(reqs.collect()).await
    }
}

/// Numbered as --files takes them.
async fn list_files(source: &str) -> Result<()> {
    client::ensure_running().await?;
    if source.starts_with("magnet:") {
        println!("Fetching the torrent's file list from peers...");
    }
    let r = client::call(Request { source: source.into(), ..Request::new(Cmd::TorrentFiles) }).await?;
    println!("{} — {} file(s)\n", r.name, r.files.len());
    let total = r.files.iter().map(|f| f.length).sum();
    let rows = r.files.into_iter().map(|f| vec![(f.index + 1).to_string(), format::bytes(f.length), f.path]).collect();
    out::table(&["#", "SIZE", "PATH"], rows);
    println!("\nTotal {}. Download only some with --files, e.g. --files 1,3-4 or --files \"*.mkv\".", format::bytes(total));
    Ok(())
}

#[derive(Args)]
pub struct WebDav {
    connection: String,
    remote_path: String,
    /// Output directory (default: your download folder)
    #[arg(short, long, default_value = "", hide_default_value = true)]
    output: String,
    /// Cap this download's speed, e.g. 500K or 2M (default: unlimited)
    #[arg(short = 'R', long, value_name = "RATE", default_value = "", hide_default_value = true)]
    limit_rate: String,
}

impl WebDav {
    pub async fn run(self) -> Result<()> {
        let limit_rate = limit_rate(&self.limit_rate)?;
        let req = Request {
            source: webdav::join_source(&self.connection, &self.remote_path),
            output: jobreq::output_path(&save_to(self.output).await?, "")?,
            limit_rate,
            ..Request::new(Cmd::AddWebDav)
        };
        start(vec![req]).await
    }
}
