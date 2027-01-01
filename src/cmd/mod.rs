//! The command line.

mod add;
mod backup;
mod connection;
mod follow;
mod guide;
mod help;
mod jobs;
mod out;
mod serve;
mod system;
mod telegram;
mod update;
pub(crate) mod web;

use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, error::ErrorKind};

use crate::{daemon, httpx, reqhdr, social, tui, version::VERSION};

#[derive(Parser)]
#[command(
    name = "godl",
    // Printed after the name.
    version = concat!("version ", env!("CARGO_PKG_VERSION")),
    about = "A terminal download manager for direct links, torrents, social/media sites, and WebDAV",
    long_about = help::ROOT,
    disable_version_flag = true,
)]
struct Cli {
    /// Print the version
    #[arg(short = 'v', long, action = clap::ArgAction::Version)]
    version: (),
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Download a direct HTTP(S) link, resumable and concurrently chunked
    Url(add::Url),
    /// Download from a social/media site via yt-dlp, in the background like other jobs
    #[command(long_about = help::SOCIAL)]
    Social(add::Social),
    /// Follow a channel or playlist, and have its new videos downloaded by themselves
    #[command(long_about = help::FOLLOW, arg_required_else_help = true)]
    Follow {
        #[command(subcommand)]
        action: follow::Action,
    },
    /// Send downloads to your own Telegram, through a bot of yours
    #[command(long_about = help::TELEGRAM, arg_required_else_help = true)]
    Telegram {
        #[command(subcommand)]
        action: telegram::Action,
    },
    /// Download via BitTorrent, from a magnet link or a .torrent file
    #[command(long_about = help::TORRENT)]
    Torrent(add::Torrent),
    /// Play a torrent job in mpv/VLC while it's still downloading
    #[command(long_about = help::STREAM)]
    Stream(jobs::Stream),
    /// Stream a social/media link in mpv/VLC without downloading it
    #[command(long_about = help::PLAY)]
    Play(jobs::Play),
    /// Open the illustrated user guide in your browser
    #[command(long_about = help::GUIDE)]
    Guide(guide::Guide),
    /// Open godl's web interface in a window of its own (and turn it on if it's off)
    #[command(long_about = help::WEB)]
    Web(web::Web),
    /// Download a file, or an entire folder recursively, from a saved WebDAV connection
    #[command(name = "webdav", long_about = help::WEBDAV)]
    WebDav(add::WebDav),
    /// Manage saved connections to remote storage (WebDAV today; more providers planned)
    #[command(visible_aliases = ["connections", "conn"], arg_required_else_help = true)]
    Connection {
        #[command(subcommand)]
        action: connection::Action,
    },
    /// Serve a local directory over HTTP(S)/WebDAV for other devices to browse and download from
    #[command(long_about = help::SERVE)]
    Serve(serve::Serve),
    /// Full-screen dashboard of all jobs, with live progress, speed, and ETA
    Status,
    /// Pause a running job, or all of them
    Pause(jobs::IdOrAll),
    /// Resume a paused (or failed) job from where it left off, or all that are paused
    Resume(jobs::IdOrAll),
    /// Reinitiate a job from scratch, or all that a video site refused
    Retry(jobs::Retry),
    /// Cancel a job
    Cancel(jobs::Id),
    /// Remove a job from the list
    #[command(visible_alias = "rm", long_about = help::REMOVE)]
    Remove(jobs::Remove),
    /// Rename a download and its file or folder
    #[command(long_about = help::RENAME)]
    Rename(jobs::Rename),
    /// Download a torrent that's only stored in TorBox to this device
    DownloadHere(jobs::DownloadHere),
    /// Have a waiting job start before the other ones
    Next(jobs::Id),
    /// Have a download that stopped part way go on from a fresh link
    #[command(name = "new-link", long_about = help::NEW_LINK)]
    NewLink(jobs::NewLink),
    /// Accept an SFTP server's new key, and go on with the job that it stopped
    #[command(long_about = help::TRUST)]
    Trust(jobs::Id),
    /// Show a job's file in the file manager
    Show(jobs::Show),
    /// Put the computer to sleep or shut it down once everything is downloaded, for this time only
    #[command(name = "when-done", long_about = help::WHEN_DONE)]
    WhenDone(jobs::WhenDone),
    /// Add a magnet link or a .torrent file on godl's page
    #[command(long_about = help::OPEN)]
    Open(web::Open),
    /// List all jobs (active/paused/queued/completed/failed)
    List,
    /// Save settings, followed channels, saved servers and the list of downloads to one file
    #[command(long_about = help::BACKUP)]
    Backup(backup::Backup),
    /// Load a file that "godl backup" or the web page made, here or on another computer
    #[command(long_about = help::RESTORE)]
    Restore(backup::Restore),
    /// Check for (and install) newer godl/yt-dlp/ffmpeg builds right now
    #[command(long_about = help::UPDATE)]
    Update,
    /// Restart godl's background daemon
    #[command(long_about = help::RESTART)]
    Restart,
    /// Show godl in the system tray, with a menu to control the daemon
    #[command(long_about = help::TRAY)]
    Tray(system::Tray),
    /// Add godl to your system's application menu
    #[command(long_about = help::DESKTOP, arg_required_else_help = true)]
    Desktop {
        #[command(subcommand)]
        action: system::Desktop,
    },
    /// Generate the autocompletion script for the specified shell
    #[command(arg_required_else_help = true)]
    Completion {
        /// bash, zsh, fish, powershell or elvish
        #[arg(hide_possible_values = true)]
        shell: clap_complete::Shell,
    },
    #[command(name = daemon::client::DAEMON_ARG, hide = true)]
    Daemon,
}

/// Headers and cookies, for url and social.
#[derive(Args)]
struct RequestFlags {
    /// Extra request header, e.g. -H "Authorization: Bearer abc" (repeatable)
    #[arg(short = 'H', long = "header", value_name = "NAME: VALUE")]
    headers: Vec<String>,
    /// User-Agent to send instead of the default
    #[arg(long, default_value = "", hide_default_value = true)]
    user_agent: String,
    /// Referer header to send (some hosts refuse downloads without one)
    #[arg(long, default_value = "", hide_default_value = true)]
    referer: String,
    /// Cookies to send, e.g. --cookie "session=abc; theme=dark"
    #[arg(long, default_value = "", hide_default_value = true)]
    cookie: String,
    /// Netscape-format cookies.txt file (as exported by a browser extension); only each site's own cookies are sent to it
    #[arg(long, value_name = "FILE", default_value = "", hide_default_value = true)]
    cookies: String,
}

impl RequestFlags {
    /// Checks them now rather than when the job starts.
    fn options(self) -> Result<crate::store::JobOptions> {
        let mut headers = self.headers;
        for (name, v) in [("User-Agent", self.user_agent), ("Referer", self.referer), ("Cookie", self.cookie)] {
            if !v.is_empty() {
                headers.push(format!("{name}: {v}"));
            }
        }
        // The daemon has its own working directory.
        let cookies_file = crate::paths::resolve_output(&self.cookies)?;
        reqhdr::HeaderSet::build(&headers, &cookies_file)?;
        Ok(crate::store::JobOptions { headers, cookies_file, ..Default::default() })
    }
}

/// The two ways to pick a quality, for social and play.
#[derive(Args)]
struct FormatFlags {
    /// Quality preset (see "godl social --list-presets"); not together with -f
    #[arg(short, long, default_value = "", hide_default_value = true)]
    preset: String,
    /// yt-dlp format selector (passed through as -f), e.g. "bv*+ba" or "bv*[height<=1080]+ba"; not together with -p
    #[arg(short, long, default_value = "", hide_default_value = true)]
    format: String,
}

impl FormatFlags {
    /// The yt-dlp selector they stand for, "" for its default.
    fn selector(&self) -> Result<String> {
        if self.preset.is_empty() {
            return Ok(self.format.clone());
        }
        if !self.format.is_empty() {
            bail!("pass either -p/--preset or -f/--format, not both");
        }
        match social::lookup(&self.preset) {
            Some(p) => Ok(p.format.into()),
            None => bail!("unknown preset {:?} — see \"godl social --list-presets\"", self.preset),
        }
    }
}

/// The derived command line with what holds for every command: a value
/// may start with "-", a repeated flag's last value counts, and -h says
/// as much as --help.
fn command() -> clap::Command {
    fn adjust(c: clap::Command) -> clap::Command {
        let c = match c.get_long_about().cloned() {
            // clap's long help would also spread every flag over lines.
            Some(long) => c.before_help(long).help_template("{before-help}{usage-heading} {usage}\n\n{all-args}"),
            None => c,
        };
        c.args_override_self(true)
            .disable_help_flag(true)
            .arg(clap::Arg::new("help").short('h').long("help").help("Print help").action(clap::ArgAction::HelpShort))
            .mut_args(|a| {
                if a.is_positional() && a.get_help().is_none() {
                    // The usage line names it already.
                    return a.hide(true);
                }
                let value = !a.is_positional() && matches!(a.get_action(), clap::ArgAction::Set | clap::ArgAction::Append);
                if value { a.allow_hyphen_values(true) } else { a }
            })
            .mut_subcommands(adjust)
    }
    adjust(Cli::command())
}

pub fn main() -> ExitCode {
    let cli = match command().try_get_matches().and_then(|m| Cli::from_arg_matches(&m)) {
        Ok(cli) => cli,
        Err(e) => return usage(&e),
    };
    match run(cli.command.unwrap_or(Command::Status)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("godl: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// Reports what clap made of the command line: help and the version too
/// arrive as errors.
fn usage(e: &clap::Error) -> ExitCode {
    let text = e.render();
    match e.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            use std::io::Write;
            let _ = writeln!(std::io::stdout(), "{}", text.to_string().trim_end());
            ExitCode::SUCCESS
        }
        _ => {
            let text = text.to_string();
            eprintln!("godl: {}", text.trim_start_matches("error: ").trim_end());
            ExitCode::FAILURE
        }
    }
}

fn run(c: Command) -> Result<()> {
    #[cfg(unix)]
    if !matches!(c, Command::Daemon | Command::Tray(_) | Command::Status | Command::Serve(_) | Command::Guide(_) | Command::Web(_)) {
        // So that "godl list | head" ends quietly. Not where a write to a
        // connection somebody closed could end godl too.
        // SAFETY: restores the default before any thread exists.
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    }
    httpx::init_tls();
    if let Command::Tray(t) = c {
        return t.run();
    }
    let rt = tokio::runtime::Runtime::new().context("starting the async runtime")?;
    let result = rt.block_on(dispatch(c));
    // Doesn't wait for a blocking call that may never return.
    rt.shutdown_background();
    result
}

async fn dispatch(c: Command) -> Result<()> {
    use daemon::protocol::Cmd;
    match c {
        Command::Url(a) => a.run().await,
        Command::Social(a) => a.run().await,
        Command::Follow { action } => action.run().await,
        Command::Telegram { action } => action.run().await,
        Command::Torrent(a) => a.run().await,
        Command::Stream(a) => a.run().await,
        Command::Play(a) => a.run().await,
        Command::Guide(a) => a.run().await,
        Command::Web(a) => a.run().await,
        Command::WebDav(a) => a.run().await,
        Command::Connection { action } => action.run(),
        Command::Serve(a) => a.run().await,
        Command::Status => tui::run().await,
        Command::Pause(j) => j.run((Cmd::Pause, Cmd::PauseAll), "paused").await,
        Command::Resume(j) => j.run((Cmd::Resume, Cmd::ResumeAll), "resumed").await,
        Command::Retry(j) => j.run().await,
        Command::Cancel(j) => j.run(Cmd::Cancel, "canceled").await,
        Command::Remove(a) => a.run().await,
        Command::Rename(a) => a.run().await,
        Command::DownloadHere(a) => a.run().await,
        Command::Next(j) => j.next().await,
        Command::NewLink(a) => a.run().await,
        Command::Trust(j) => j.run(Cmd::TrustServer, "goes on").await,
        Command::Show(a) => a.run().await,
        Command::WhenDone(a) => a.run().await,
        Command::Open(a) => a.run().await,
        Command::List => jobs::list().await,
        Command::Backup(a) => a.run().await,
        Command::Restore(a) => a.run().await,
        Command::Update => update::run().await,
        Command::Restart => {
            daemon::client::restart().await?;
            println!("godl's background daemon restarted (version {VERSION}).");
            Ok(())
        }
        Command::Desktop { action } => action.run(),
        Command::Completion { shell } => {
            clap_complete::generate(shell, &mut command(), "godl", &mut std::io::stdout());
            Ok(())
        }
        Command::Daemon => daemon::run_foreground().await,
        // Handled in run: it needs the main thread to itself.
        Command::Tray(_) => unreachable!(),
    }
}

/// Resolves when the user presses Ctrl+C, or the process is told to stop.
async fn interrupted() {
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => drop(s.recv().await),
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = term => {}
    }
}

/// Runs `f` until it's done or interrupted. Dropping it then is what
/// removes half-written files and stops child processes.
async fn or_interrupted<T>(f: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::select! {
        r = f => r,
        () = interrupted() => bail!("interrupted"),
    }
}

/// Asks for a password without showing it, naming the ways to give one
/// where there's no terminal to ask on.
fn prompt_password(prompt: &str, var: &str) -> Result<String> {
    rpassword::prompt_password(prompt).with_context(|| format!("reading password (pass --password or set {var} for non-interactive use)"))
}

/// Asks something only the user can say yes to. Without a terminal to ask
/// on, that's a no.
fn sure(question: &str) -> Result<bool> {
    use std::io::{IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        return Ok(false);
    }
    eprint!("{question} [y/N] ");
    std::io::stderr().flush()?;
    let mut said = String::new();
    std::io::stdin().read_line(&mut said)?;
    Ok(matches!(said.trim().to_lowercase().as_str(), "y" | "yes"))
}

/// Sends a request, and once more if it's only done after a yes. `None`
/// for a no.
async fn call_or_ask(mut req: daemon::protocol::Request, yes: bool, question: &str) -> Result<Option<daemon::protocol::Response>> {
    req.sure = yes;
    match daemon::client::call(req.clone()).await {
        Err(e) if e.is::<daemon::client::Asks>() => {
            eprintln!("{e}");
            if !sure(question)? {
                return Ok(None);
            }
            req.sure = true;
            daemon::client::call(req).await.map(Some)
        }
        r => r.map(Some),
    }
}

/// The flag, or else the environment variable.
fn password_or_env(flag: String, var: &str) -> String {
    if flag.is_empty() { std::env::var(var).unwrap_or_default() } else { flag }
}

#[cfg(test)]
mod tests;
