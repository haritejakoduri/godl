use std::{
    collections::HashMap,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use russh::{
    keys::{Algorithm, PrivateKey},
    server::{Auth, Msg, Server as _},
};
use russh_sftp::protocol::{Attrs, Data, File, FileAttributes, Handle, Name, SftpHandle, SftpString, Status, StatusCode};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

use super::*;

/// A server over FTP for what's in a folder, for "me" with the password "pw"
/// and for anybody, unless there's something in "private".
pub(crate) async fn ftp(root: PathBuf) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            tokio::spawn(ftp_client(s, root.clone()));
        }
    });
    at
}

async fn ftp_client(s: TcpStream, root: PathBuf) {
    let (r, mut w) = s.into_split();
    let mut lines = BufReader::new(r).lines();
    let _ = w.write_all(b"220 hello\r\n").await;
    let (mut user, mut cwd, mut data, mut from) = (String::new(), "/".to_string(), None::<TcpListener>, 0usize);
    let at = |cwd: &str, p: &str| if p.starts_with('/') { p.to_string() } else { format!("{}/{p}", cwd.trim_end_matches('/')) };
    while let Ok(Some(line)) = lines.next_line().await {
        let (cmd, arg) = line.split_once(' ').unwrap_or((&line, ""));
        let disk = |p: &str| root.join(at(&cwd, p).trim_start_matches('/'));
        let answer = match cmd {
            "USER" => {
                user = arg.into();
                "331 and the password?".into()
            }
            "PASS" if (user == "anonymous" && !root.join("private").exists()) || (user == "me" && arg == "p@ss word") => {
                "230 come in".into()
            }
            "PASS" => "530 Login incorrect.".into(),
            "TYPE" => "200 ok".into(),
            "PWD" => format!("257 \"{cwd}\" is where you are"),
            "CWD" if disk(arg).is_dir() => {
                cwd = at(&cwd, arg);
                "250 ok".into()
            }
            "SIZE" => match disk(arg).metadata() {
                Ok(m) if m.is_file() => format!("213 {}", m.len()),
                _ => "550 no such file".into(),
            },
            "REST" => {
                from = arg.parse().unwrap();
                "350 from there".into()
            }
            "PASV" => {
                let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let port = l.local_addr().unwrap().port();
                data = Some(l);
                // As one behind a router does, whose own address is no use.
                format!("227 Entering Passive Mode (10,9,8,7,{},{})", port >> 8, port & 255)
            }
            "RETR" | "LIST" => {
                let sent = if cmd == "LIST" {
                    let mut all = String::new();
                    for e in std::fs::read_dir(disk("")).unwrap().flatten() {
                        let m = e.metadata().unwrap();
                        let kind = if m.is_dir() { "drwxr-xr-x" } else { "-rw-r--r--" };
                        all += &format!("{kind} 1 u g {} Jan 02 03:04 {}\r\n", m.len(), e.file_name().to_str().unwrap());
                    }
                    all.into_bytes()
                } else {
                    std::fs::read(disk(arg)).unwrap()[from..].to_vec()
                };
                from = 0;
                let (mut out, _) = data.take().unwrap().accept().await.unwrap();
                let _ = w.write_all(b"150 here it comes\r\n").await;
                let _ = out.write_all(&sent).await;
                drop(out);
                "226 that was it".into()
            }
            "CWD" => "550 no such folder".into(),
            _ => "502 what?".into(),
        };
        if w.write_all(format!("{answer}\r\n").as_bytes()).await.is_err() {
            return;
        }
    }
}

/// The same over SFTP. `seed` makes its key.
pub(crate) async fn sftp(root: PathBuf) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap().to_string();
    sftp_at(l, root);
    at
}

fn sftp_at(l: TcpListener, root: PathBuf) -> tokio::task::JoinHandle<()> {
    let mut config = russh::server::Config::default();
    config.auth_rejection_time = Duration::from_millis(1);
    config.keys = vec![PrivateKey::random(&mut russh::keys::key::safe_rng(), Algorithm::Ed25519).unwrap()];
    tokio::spawn(async move {
        let _ = Ssh { root, channels: HashMap::new() }.run_on_socket(Arc::new(config), &l).await;
    })
}

struct Ssh {
    root: PathBuf,
    channels: HashMap<russh::ChannelId, russh::Channel<Msg>>,
}

impl russh::server::Server for Ssh {
    type Handler = Self;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self {
        Self { root: self.root.clone(), channels: HashMap::new() }
    }
}

impl russh::server::Handler for Ssh {
    type Error = anyhow::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth> {
        Ok(if (user, password) == ("me", "p@ss word") { Auth::Accept } else { Auth::reject() })
    }

    async fn channel_open_session(
        &mut self,
        channel: russh::Channel<Msg>,
        reply: russh::server::ChannelOpenHandle,
        _: &mut russh::server::Session,
    ) -> Result<()> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(&mut self, id: russh::ChannelId, _: &str, session: &mut russh::server::Session) -> Result<()> {
        let channel = self.channels.remove(&id).unwrap();
        session.channel_success(id)?;
        russh_sftp::server::run(channel.into_stream(), Files { root: self.root.clone(), read: AtomicUsize::new(0) }).await;
        Ok(())
    }
}

struct Files {
    root: PathBuf,
    /// Folders are listed in one go; after that there's no more.
    read: AtomicUsize,
}

fn attrs(m: &std::fs::Metadata) -> FileAttributes {
    let mut a = FileAttributes::from(m);
    a.size = Some(m.len());
    a
}

impl Files {
    fn at(&self, p: &[u8]) -> PathBuf {
        self.root.join(std::str::from_utf8(p).unwrap().trim_start_matches('/'))
    }
}

impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
        let m = self.at(path.as_bytes()).metadata().map_err(|_| StatusCode::NoSuchFile)?;
        Ok(Attrs { id, attrs: attrs(&m) })
    }

    async fn open(
        &mut self,
        id: u32,
        path: SftpString,
        _: russh_sftp::protocol::OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        Ok(Handle { id, handle: path.into() })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, StatusCode> {
        self.read.store(0, Ordering::Relaxed);
        Ok(Handle { id, handle: path.into() })
    }

    async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, StatusCode> {
        Ok(Status { id, status_code: StatusCode::Ok, error_message: String::new(), language_tag: String::new() })
    }

    async fn read(&mut self, id: u32, handle: SftpHandle, offset: u64, len: u32) -> Result<Data, StatusCode> {
        let all = std::fs::read(self.at(handle.as_bytes())).map_err(|_| StatusCode::NoSuchFile)?;
        let from = (offset as usize).min(all.len());
        let data = all[from..].iter().take((len as usize).min(32 << 10)).copied().collect::<Vec<u8>>();
        if data.is_empty() { Err(StatusCode::Eof) } else { Ok(Data { id, data }) }
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, StatusCode> {
        if self.read.fetch_add(1, Ordering::Relaxed) > 0 {
            return Err(StatusCode::Eof);
        }
        let all = std::fs::read_dir(self.at(handle.as_bytes())).unwrap().flatten();
        Ok(Name { id, files: all.map(|e| File::new(e.file_name().to_str().unwrap(), attrs(&e.metadata().unwrap()))).collect() })
    }
}

const LOGIN: &str = "me:p%40ss%20word@";

fn tree() -> (tempfile::TempDir, Vec<u8>) {
    let t = tempfile::tempdir().unwrap();
    let data: Vec<u8> = (0..700_000usize).map(|i| (i / 251 + i) as u8).collect();
    std::fs::create_dir_all(t.path().join("pub/a b/deep")).unwrap();
    std::fs::write(t.path().join("pub/big.bin"), &data).unwrap();
    std::fs::write(t.path().join("pub/a b/one #1.txt"), "one").unwrap();
    std::fs::write(t.path().join("pub/a b/deep/two.txt"), "two!").unwrap();
    (t, data)
}

fn keys(t: &tempfile::TempDir) -> Arc<Keys> {
    Arc::new(Keys::at(t.path().join("logins.json")))
}

async fn files_come(link: &str, t: &tempfile::TempDir, data: &[u8]) {
    let keys = keys(t);
    assert_eq!(look(&format!("{link}/pub/big.bin"), &keys).await.unwrap(), Look::File(data.len() as i64));
    let folder = vec![Found { path: "deep/two.txt".into(), size: 4 }, Found { path: "one #1.txt".into(), size: 3 }];
    for dir in ["/pub/a%20b/", "/pub/a%20b"] {
        assert_eq!(look(&format!("{link}{dir}"), &keys).await.unwrap(), Look::Folder(folder.clone(), false), "{dir}");
    }
    let one = inside(&format!("{link}/pub/a%20b/"), "one #1.txt");
    assert_eq!((look(&one, &keys).await.unwrap(), name(&one)), (Look::File(3), "one #1.txt".into()));
    assert!(look(&format!("{link}/pub/none"), &keys).await.is_err());

    // Whole, and going on from the middle.
    for from in [0, 300_000] {
        let output = t.path().join(format!("out{from}"));
        std::fs::write(&output, &data[..from]).unwrap();
        let opt = downloader::Options {
            url: format!("{link}/pub/big.bin"),
            output: output.clone(),
            start_offset: from as i64,
            keys: Some(keys.clone()),
            ..Default::default()
        };
        let out = downloader::run(&CancellationToken::new(), &opt).await;
        out.result.unwrap();
        assert_eq!(out.bytes_done, data.len() as i64);
        assert!(std::fs::read(&output).unwrap() == data);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn over_ftp() {
    let (t, data) = tree();
    let at = ftp(t.path().into()).await;
    files_come(&format!("ftp://{at}"), &t, &data).await;
    files_come(&format!("ftp://{LOGIN}{at}"), &t, &data).await;
    let wrong = look(&format!("ftp://me:x@{at}/pub/big.bin"), &keys(&t)).await.unwrap_err();
    assert_eq!(wrong.downcast_ref(), Some(&NeedsLogin { wrong: true }));
}

#[tokio::test(flavor = "multi_thread")]
async fn over_sftp() {
    let (t, data) = tree();
    let at = sftp(t.path().into()).await;
    files_come(&format!("sftp://{LOGIN}{at}"), &t, &data).await;
    let link = format!("sftp://{at}/pub/big.bin");
    assert_eq!(look(&link, &keys(&t)).await.unwrap_err().downcast_ref(), Some(&NeedsLogin { wrong: false }));
}

#[tokio::test(flavor = "multi_thread")]
async fn another_server_key_is_refused() {
    let (t, _) = tree();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let (first, keys) = (sftp_at(l, t.path().into()), keys(&t));
    let link = format!("sftp://{LOGIN}{addr}/pub/big.bin");
    assert!(look(&link, &keys).await.is_ok() && look(&link, &keys).await.is_ok());
    first.abort();
    let _ = first.await;
    let mut again = TcpListener::bind(addr).await;
    for _ in 0..100 {
        if again.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        again = TcpListener::bind(addr).await;
    }
    sftp_at(again.unwrap(), t.path().into());
    let e = look(&link, &keys).await.unwrap_err();
    assert!(e.is::<NewKey>() && e.to_string().contains("another key than before"), "{e:#}");
    keys.forget(&link).unwrap();
    assert!(look(&link, &keys).await.is_ok());
}

#[test]
fn passwords_stay_out_of_links() {
    let t = tempfile::tempdir().unwrap();
    let keys = keys(&t);
    let link = keys.take("sftp://me:p%40ss@nas:2222/~/a.zip").unwrap();
    assert_eq!(link, "sftp://me@nas:2222/~/a.zip");
    let (p, url) = Place::of(&link).unwrap();
    assert_eq!((p.port, p.path.as_str()), (2222, "a.zip"));
    let login = keys.login(&p, &url).unwrap();
    assert_eq!((login.user.as_str(), login.password.as_deref()), ("me", Some("p@ss")));
    let (p, url) = Place::of("sftp://you@nas:2222/a.zip").unwrap();
    assert!(keys.login(&p, &url).unwrap().password.is_none());
    assert_eq!(shown("ftp://u:secret@h/x"), "ftp://u@h/x");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(t.path().join("logins.json").metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn where_links_lead() {
    let at = |l: &str| Place::of(l).map(|(p, _)| (p.scheme, p.host, p.port, p.path));
    assert_eq!(at("ftp://h/pub/x").unwrap(), ("ftp", "h".into(), 21, "pub/x".into()));
    assert_eq!(at("ftps://h:990/%2Fetc/x").unwrap(), ("ftps", "h".into(), 990, "/etc/x".into()));
    assert_eq!(at("SFTP://[::1]/x").unwrap(), ("sftp", "::1".into(), 22, "/x".into()));
    assert!(at("ftp://h/a%0D%0ADELE%20x").is_err() && at("http://h/x").is_err() && at("ftp://").is_err());
    assert!(is("ftp://h") && is("SFTP://h/x") && !is("https://h/ftp://x") && !is("ftp:/x"));
    assert!(is_folder("ftp://h") && is_folder("ftp://h/a/") && !is_folder("ftp://h/a"));
    assert_eq!([name("ftp://h/a/b/"), name("ftp://h/")], ["b", "h"]);
}
