//! The command line's and dashboard's side of the socket.

use std::{path::Path, process::Stdio, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::mpsc,
};

use super::{
    inside::{Also, Ask},
    ipc::{self, Conn},
    protocol::{Cmd, JobView, Kind, Request, Response},
};
use crate::{paths, process, selfupdate::older_version, version::VERSION};

/// The hidden subcommand godl re-runs itself with to be the daemon.
pub const DAEMON_ARG: &str = "__daemon";
/// What the daemon runs to show its own tray icon.
pub const TRAY_COMMAND: &str = "tray";
pub const TRAY_ATTACHED_FLAG: &str = "attached";
/// Turns that icon off without a settings file: for containers and CI.
const NO_TRAY_ENV: &str = "GODL_NO_TRAY";

/// Makes sure a daemon of at least this version is running.
pub async fn ensure_running() -> Result<()> {
    let sock = paths::socket_path();
    if let Some(ver) = ping(&sock).await {
        // Only older ones are replaced, so two installs of different versions
        // don't take turns restarting each other's.
        if !older_version(&ver, VERSION) {
            return Ok(());
        }
        // One left over from before an update doesn't know this version's
        // commands. Its downloads carry on in the new one.
        stop_daemon(&sock, &ver).await.with_context(|| {
            let ver = if ver.is_empty() { "an older version" } else { &ver };
            format!("godl was updated to {VERSION} but its background daemon is still {ver} and couldn't be restarted")
        })?;
    }
    let log_path = paths::log_path()?;
    let mut open = std::fs::OpenOptions::new();
    open.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let log = open.open(&log_path).with_context(|| format!("opening {}", log_path.display()))?;
    let mut cmd = std::process::Command::new(process::current_exe()?);
    cmd.arg(DAEMON_ARG).stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
    process::detach(&mut cmd).spawn().context("starting godl daemon")?;
    for _ in 0..100 {
        if ping(&sock).await.is_some() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bail!("timed out waiting for godl daemon to start (see {})", log_path.display())
}

/// Shows an icon for this daemon, or takes it away. The new process decides
/// for itself whether there can be one, and exits quietly if not.
pub(super) fn show_tray(on: bool) {
    if paths::on_phone() || std::env::var_os(NO_TRAY_ENV).is_some_and(|v| !v.is_empty()) || cfg!(test) {
        return;
    }
    if !on {
        return crate::tray::hide();
    }
    let Ok(exe) = process::current_exe() else { return };
    let mut cmd = std::process::Command::new(exe);
    cmd.args([TRAY_COMMAND, &format!("--{TRAY_ATTACHED_FLAG}")]).stdin(Stdio::null());
    match process::detach(&mut cmd).spawn() {
        // Reaped here, or it would stay a zombie for as long as we run.
        Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
        Err(e) => crate::log!("tray: {e}"),
    }
}

/// The version of the daemon on `sock` ("" from one too old to say).
pub(crate) async fn ping(sock: &Path) -> Option<String> {
    let ask = async {
        let mut c = Connection::over(ipc::connect_quickly(sock).await.ok()?);
        c.send(&Request::new(Cmd::Ping)).await.ok()?;
        c.read().await.ok()?.filter(|r| r.ok).map(|r| r.version)
    };
    tokio::time::timeout(Duration::from_millis(800), ask).await.ok()?
}

async fn stop_daemon(sock: &Path, ver: &str) -> Result<()> {
    let asked = !ver.is_empty() && call(Request::new(Cmd::Shutdown)).await.is_ok();
    if !asked {
        // Too old to be asked, and with no cleanup of its own to skip.
        let Some(pid) = ipc::server_pid(sock).await else {
            bail!(
                "couldn't tell which process the old daemon is — stop the old \"godl {DAEMON_ARG}\" process yourself, then run godl again"
            );
        };
        #[cfg(unix)]
        // SAFETY: a plain signal to a process the kernel just named.
        if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
            return Err(std::io::Error::last_os_error()).context(format!("stopping process {pid}"));
        }
        #[cfg(not(unix))]
        let _ = pid;
    }
    for _ in 0..200 {
        if ping(sock).await.is_none() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bail!("the old daemon didn't stop")
}

/// Where downloads go unless told otherwise. Only the daemon knows which
/// folder is set, so it's started if it isn't running.
pub async fn downloads() -> Result<std::path::PathBuf> {
    ensure_running().await?;
    let dir = call(Request::new(Cmd::GetSettings)).await?.downloads;
    if dir.is_empty() { paths::usual_downloads_dir() } else { Ok(dir.into()) }
}

/// Whether a daemon is running, without starting one.
pub async fn running() -> bool {
    ping(&paths::socket_path()).await.is_some()
}

/// Stops the daemon, reporting whether there was one.
pub async fn stop() -> Result<bool> {
    let sock = paths::socket_path();
    match ping(&sock).await {
        Some(ver) => stop_daemon(&sock, &ver).await.map(|()| true),
        None => Ok(false),
    }
}

pub async fn restart() -> Result<()> {
    stop().await?;
    ensure_running().await
}

struct Connection {
    io: BufReader<Box<dyn Conn>>,
    line: Vec<u8>,
}

impl Connection {
    fn over(conn: Box<dyn Conn>) -> Self {
        Self { io: BufReader::new(conn), line: vec![] }
    }

    async fn open(req: &Request) -> Result<Self> {
        let conn = ipc::connect(&paths::socket_path()).await.context("connecting to godl daemon")?;
        let mut c = Self::over(conn);
        c.send(req).await?;
        Ok(c)
    }

    async fn send(&mut self, req: &Request) -> Result<()> {
        let mut data = serde_json::to_vec(req)?;
        data.push(b'\n');
        self.io.get_mut().write_all(&data).await?;
        Ok(self.io.get_mut().flush().await?)
    }

    /// The next message, `None` once the daemon hung up.
    async fn read(&mut self) -> Result<Option<Response>> {
        self.line.clear();
        if self.io.read_until(b'\n', &mut self.line).await? == 0 {
            return Ok(None);
        }
        serde_json::from_slice(&self.line).context("reading the daemon's answer").map(Some)
    }

    async fn answer(&mut self) -> Result<Response> {
        let r = self.read().await?.context("the daemon hung up without answering")?;
        if r.ask {
            return Err(Asks(r.error).into());
        }
        if r.kind == Kind::Error || !r.ok {
            return Err(anyhow!(r.error));
        }
        Ok(r)
    }
}

/// It isn't done before the user has said yes to this. Then it's sent
/// again with `sure`.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Asks(pub String);

/// Sends one request and returns its answer, an error answer as `Err`.
pub async fn call(req: Request) -> Result<Response> {
    Connection::open(&req).await?.answer().await
}

/// Asks what the page can ask, and returns what it would be told.
pub async fn web(ask: Ask) -> Result<serde_json::Value> {
    Ok(call(Request { web: Some(ask), ..Request::new(Cmd::Web) }).await?.web.unwrap_or_default())
}

/// A yt-dlp job just started, and its output as it runs.
pub struct SocialJob {
    pub job: JobView,
    /// What the daemon has to say of it.
    pub note: String,
    conn: Connection,
}

impl SocialJob {
    pub async fn start(req: Request) -> Result<Self> {
        let mut conn = Connection::open(&req).await?;
        let r = conn.answer().await?;
        let job = r.job.context("the daemon didn't say which job it started")?;
        Ok(Self { job, note: r.note, conn })
    }

    /// The next line, `None` once the job has ended. The job runs in the
    /// daemon whether or not anyone reads this.
    pub async fn next_line(&mut self) -> Option<String> {
        match self.conn.read().await {
            Ok(Some(r)) if !r.log_done => Some(r.line),
            _ => None,
        }
    }
}

pub enum Update {
    Jobs(Vec<JobView>, Also),
    /// The connection dropped, or couldn't be made; another attempt
    /// follows by itself.
    Lost(String),
}

/// The job list whenever it changes, for as long as the receiver lives —
/// across daemon restarts. It never starts a daemon: one stopped on
/// purpose stays stopped.
pub fn subscribe() -> mpsc::Receiver<Update> {
    let (tx, rx) = mpsc::channel(1);
    tokio::spawn(async move {
        let mut backoff = Duration::from_millis(500);
        loop {
            let e = tokio::select! {
                e = forward(&tx, &mut backoff) => e,
                _ = tx.closed() => return,
            };
            if tx.send(Update::Lost(format!("{e:#}"))).await.is_err() {
                return;
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(5));
        }
    });
    rx
}

async fn forward(tx: &mpsc::Sender<Update>, backoff: &mut Duration) -> anyhow::Error {
    let mut conn = match Connection::open(&Request::new(Cmd::Subscribe)).await {
        Ok(c) => c,
        Err(e) => return e,
    };
    loop {
        match conn.read().await {
            Ok(Some(r)) => {
                *backoff = Duration::from_millis(500);
                let _ = tx.send(Update::Jobs(r.jobs, r.also.unwrap_or_default())).await;
            }
            Ok(None) => return anyhow!("the daemon hung up"),
            Err(e) => return e,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_versions() {
        for (a, b, want) in [
            ("", "0.8.1", true),
            ("0.8.0", "0.8.1", true),
            ("0.8.1", "0.8.1", false),
            ("0.9.0", "0.8.1", false),
            ("0.8.9", "0.8.10", true),
            ("0.8", "0.8.0", false),
            ("1.0", "0.9.9", false),
        ] {
            assert_eq!(older_version(a, b), want, "{a:?} {b:?}");
        }
    }
}
