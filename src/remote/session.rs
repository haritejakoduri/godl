//! A connection to such a server, whichever kind it is.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use russh::{
    client::{self, Handle, KeyboardInteractiveAuthResponse},
    keys::{HashAlg, PublicKeyOrCertificate},
};
use russh_sftp::client::{SftpSession, error::Error as SftpError};
use rustls_platform_verifier::BuilderVerifierExt;
use suppaftp::{
    FtpError, Status,
    list::ListParser,
    tokio::{AsyncRustlsConnector, AsyncRustlsStream, ImplAsyncFtpStream, TransferStream},
    types::FileType,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt},
    net::TcpStream,
};

use super::{
    NeedsLogin, Place,
    keys::{Keys, Login},
};
type Ftp = ImplAsyncFtpStream<AsyncRustlsStream>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

pub(super) struct Session {
    path: String,
    how: How,
}

enum How {
    Ftp(Box<Ftp>),
    Sftp {
        sftp: Box<SftpSession>,
        /// The connection ends with it.
        _ssh: Handle<Guard>,
    },
}

pub(super) struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: i64,
}

/// What a file is read from.
pub(super) enum Reading {
    Ftp(Box<TransferStream<AsyncRustlsStream>>),
    Sftp(Box<russh_sftp::client::fs::File>),
}

impl Reading {
    pub async fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        // As much as there is up to a whole buffer: each goes to the disk.
        async fn fill(r: &mut (impl AsyncRead + Unpin), buf: &mut [u8]) -> std::io::Result<usize> {
            let mut n = r.read(buf).await?;
            while n > 0 && n < buf.len() {
                match tokio::time::timeout(Duration::from_millis(50), r.read(&mut buf[n..])).await {
                    Ok(Ok(0)) | Err(_) => break,
                    Ok(more) => n += more?,
                }
            }
            Ok(n)
        }
        match self {
            Self::Ftp(r) => fill(r, buf).await,
            Self::Sftp(r) => fill(r, buf).await,
        }
        .context("reading from the server")
    }

    /// Waits for the server to say that this was all.
    pub async fn finish(self) -> Result<()> {
        match self {
            Self::Ftp(r) => tokio::time::timeout(CONNECT_TIMEOUT, r.finish()).await.context("the server didn't answer")?.map_err(refused),
            Self::Sftp(_) => Ok(()),
        }
    }
}

/// In the server's own words, without the library's around them.
fn refused(e: FtpError) -> anyhow::Error {
    match e {
        FtpError::UnexpectedResponse(r) => {
            let words = String::from_utf8_lossy(&r.body);
            let words = words.trim();
            let words = words.strip_prefix(&r.status.code().to_string()).unwrap_or(words).trim_start_matches(['-', ' ']);
            anyhow!("the server answered {} {}", r.status.code(), crate::format::truncate(words, 200))
        }
        FtpError::ConnectionError(e) => anyhow!("{e}"),
        FtpError::SecureError(e) => anyhow!("the connection couldn’t be secured: {e}"),
        e => anyhow!("{e}"),
    }
}

fn status(e: &FtpError) -> Option<Status> {
    if let FtpError::UnexpectedResponse(r) = e { Some(r.status) } else { None }
}

fn said(e: SftpError) -> anyhow::Error {
    use russh_sftp::protocol::StatusCode;
    match e {
        SftpError::Status(s) => match s.status_code {
            StatusCode::NoSuchFile => anyhow!("there’s no such file on the server"),
            StatusCode::PermissionDenied => anyhow!("the server doesn’t let you read that"),
            _ => anyhow!("the server answered: {}", crate::format::truncate(&s.error_message, 200)),
        },
        SftpError::Timeout => anyhow!("the server didn't answer"),
        e => anyhow!("{e}"),
    }
}

/// Sees to it that the server is the one it was.
struct Guard {
    server: String,
    keys: Arc<Keys>,
}

impl client::Handler for Guard {
    type Error = anyhow::Error;

    async fn check_server_key(&mut self, shown: &PublicKeyOrCertificate) -> Result<bool> {
        let key = match shown {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.fingerprint(HashAlg::Sha256),
            // Nobody here could say whether its signer is to be trusted: it's
            // as good as the key in it.
            PublicKeyOrCertificate::Certificate(c) => c.public_key().fingerprint(HashAlg::Sha256),
        };
        self.keys.check(&self.server, &key.to_string())?;
        Ok(true)
    }
}

impl Session {
    pub async fn open(link: &str, keys: &Arc<Keys>) -> Result<Self> {
        let (p, url) = Place::of(link)?;
        let login = keys.login(&p, &url)?;
        let connecting = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((p.host.as_str(), p.port)));
        let sock = connecting.await.context("couldn't connect: no answer")?.map_err(|e| {
            let e = e.to_string();
            anyhow!("couldn't connect: {}", e.split(" (os error").next().unwrap_or_default())
        })?;
        let _ = sock.set_nodelay(true);
        if p.scheme == "sftp" { Self::sftp(p, sock, login, keys).await } else { Self::ftp(p, sock, login).await }
    }

    async fn sftp(p: Place, sock: TcpStream, login: Login, keys: &Arc<Keys>) -> Result<Self> {
        if login.user.is_empty() {
            return Err(NeedsLogin { wrong: false }.into());
        }
        let mut config = client::Config::default();
        config.keepalive_interval = Some(Duration::from_secs(30));
        // Enough on its way for a fast line over a distance.
        config.window_size = 16 << 20;
        let guard = Guard { server: p.server(), keys: keys.clone() };
        let mut ssh = client::connect_stream(Arc::new(config), sock, guard).await?;
        let wrong = login.password.is_some();
        let password = login.password.unwrap_or_default();
        let mut let_in = ssh.authenticate_password(&login.user, &password).await?.success();
        if !let_in && wrong {
            let_in = by_questions(&mut ssh, &login.user, &password).await.unwrap_or(false);
        }
        if !let_in {
            return Err(NeedsLogin { wrong }.into());
        }
        let channel = ssh.channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        let sftp = SftpSession::new(channel.into_stream()).await.map_err(said).context("the server has no SFTP")?;
        sftp.set_timeout(60);
        Ok(Self { path: if p.path.is_empty() { ".".into() } else { p.path }, how: How::Sftp { sftp: Box::new(sftp), _ssh: ssh } })
    }

    async fn ftp(p: Place, sock: TcpStream, login: Login) -> Result<Self> {
        let tls = || -> Result<AsyncRustlsConnector> {
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let config = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions()?;
            let config = config.with_platform_verifier()?.with_no_client_auth();
            Ok(tokio_rustls::TlsConnector::from(Arc::new(config)).into())
        };
        let mut ftp = match (p.scheme, p.port) {
            // The port where everything is encrypted from the first byte.
            ("ftps", 990) => Ftp::connect_secure_implicit_with_stream(sock, tls()?, &p.host).await.map_err(refused)?,
            ("ftps", _) => {
                let plain = Ftp::connect_with_stream(sock).await.map_err(refused)?;
                plain.into_secure(tls()?, &p.host).await.map_err(refused)?
            }
            _ => Ftp::connect_with_stream(sock).await.map_err(refused)?,
        };
        // Files come from where the server itself is, whatever address it
        // gives: behind a router it's often the wrong one.
        ftp.set_passive_nat_workaround(true);
        let anybody = login.user.is_empty();
        let (user, password) =
            if anybody { ("anonymous".into(), "anonymous@".into()) } else { (login.user, login.password.clone().unwrap_or_default()) };
        if let Err(e) = ftp.login(&user, &password).await {
            if matches!(status(&e), Some(Status::NotLoggedIn)) {
                return Err(NeedsLogin { wrong: !anybody && login.password.is_some() }.into());
            }
            return Err(refused(e));
        }
        ftp.transfer_type(FileType::Binary).await.map_err(refused)?;
        // In full, as it changes folders on the way.
        let home = if p.path.starts_with('/') { String::new() } else { ftp.pwd().await.unwrap_or_default() };
        let path = if home.is_empty() { p.path } else { format!("{}/{}", home.trim_end_matches('/'), p.path) };
        Ok(Self { path, how: How::Ftp(Box::new(ftp)) })
    }

    /// How large the file is, -1 if the server doesn't say, or `None` for a
    /// folder.
    pub async fn size(&mut self) -> Result<Option<i64>> {
        match &mut self.how {
            How::Ftp(ftp) => match ftp.size(&self.path).await {
                Ok(n) => Ok(Some(n as i64)),
                Err(e) if status(&e).is_none() => Err(refused(e)),
                Err(e) => {
                    if ftp.cwd(&self.path).await.is_ok() {
                        return Ok(None);
                    }
                    // Some don't know that command.
                    if matches!(status(&e), Some(Status::FileUnavailable)) { Err(refused(e)) } else { Ok(Some(-1)) }
                }
            },
            How::Sftp { sftp, .. } => {
                let m = sftp.metadata(self.path.as_str()).await.map_err(said)?;
                Ok(if m.is_dir() { None } else { Some(m.size.map_or(-1, |n| n as i64)) })
            }
        }
    }

    /// What's in a folder below the one the link is to.
    pub async fn list(&mut self, below: &str) -> Result<Vec<Entry>> {
        let mut dir = self.path.trim_end_matches('/').to_string();
        if !below.is_empty() {
            dir = format!("{dir}/{below}");
        }
        let all = match &mut self.how {
            How::Ftp(ftp) => {
                ftp.cwd(if dir.is_empty() { "/" } else { &dir }).await.map_err(refused)?;
                match ftp.mlsd(None).await {
                    Ok(lines) => lines.iter().filter_map(|l| ListParser::parse_mlsd(l).ok()).map(entry).collect(),
                    Err(e) if status(&e).is_none() => return Err(refused(e)),
                    Err(_) => {
                        let lines = ftp.list(None).await.map_err(refused)?;
                        let parse = |l: &String| ListParser::parse_posix(l).or_else(|_| ListParser::parse_dos(l)).ok();
                        lines.iter().filter_map(parse).map(entry).collect()
                    }
                }
            }
            How::Sftp { sftp, .. } => {
                let dir = if dir.is_empty() && self.path.starts_with('/') {
                    "/"
                } else if dir.is_empty() {
                    "."
                } else {
                    &dir
                };
                let mut all = vec![];
                for e in sftp.read_dir(dir).await.map_err(said)? {
                    let Ok(name) = std::str::from_utf8(e.file_name().as_bytes()).map(String::from) else { continue };
                    let m = e.metadata();
                    // A folder it links to could lead round in circles.
                    if e.file_type().is_symlink() || e.file_type().is_other() {
                        continue;
                    }
                    all.push(Entry { name, dir: m.is_dir(), size: m.size.map_or(-1, |n| n as i64) });
                }
                all
            }
        };
        let fine =
            |e: &Entry| !matches!(e.name.as_str(), "" | "." | "..") && !e.name.contains('/') && !e.name.chars().any(char::is_control);
        Ok(all.into_iter().filter(fine).collect())
    }

    /// Reads the file from `from` on.
    pub async fn read(&mut self, from: i64) -> Result<Reading> {
        match &mut self.how {
            How::Ftp(ftp) => {
                ftp.resume_transfer(from.max(0) as usize).await.map_err(refused)?;
                Ok(Reading::Ftp(Box::new(ftp.retr_as_stream(&self.path).await.map_err(refused)?)))
            }
            How::Sftp { sftp, .. } => {
                let mut file = sftp.open(self.path.as_str()).await.map_err(said)?;
                if from > 0 {
                    file.seek(std::io::SeekFrom::Start(from as u64)).await?;
                }
                Ok(Reading::Sftp(Box::new(file)))
            }
        }
    }
}

fn entry(f: suppaftp::list::File) -> Entry {
    Entry { name: f.name().into(), dir: f.is_directory(), size: f.size() as i64 }
}

/// Some servers ask for the password as the answer to a question.
async fn by_questions(ssh: &mut Handle<Guard>, user: &str, password: &str) -> Result<bool> {
    let mut asked = ssh.authenticate_keyboard_interactive_start(user, None).await?;
    for _ in 0..3 {
        match asked {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                let answers = prompts.iter().map(|_| password.to_string()).collect();
                asked = ssh.authenticate_keyboard_interactive_respond(answers).await?;
            }
        }
    }
    bail!("the server asks too much")
}
