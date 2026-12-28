//! Shares a folder over HTTP(S): WebDAV at /dav/, a page to browse it
//! at /, and several files at once as a zip.

mod page;

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    io::Write,
    net::{IpAddr, UdpSocket},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use axum::{
    Router,
    body::Body,
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Redirect, Response},
};
use bytes::Bytes;
use dav_server::{DavHandler, localfs::LocalFs, memls::MemLs};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, mpsc},
};
use url::Url;
use zip::write::SimpleFileOptions;

use crate::{
    httpserve::{self, random_token, same, text},
    paths, webcert,
};

/// How many ports past the one asked for are tried.
const PORT_ATTEMPTS: u16 = 20;
const MAX_FORM: usize = 10 << 20;
/// A wrong password costs the one who sent it this long, and only so many
/// are answered at a time: nobody gets to try them all.
const WRONG_PASSWORD: Duration = Duration::from_millis(500);
const WRONG_AT_ONCE: usize = 4;

pub struct Config {
    pub root: PathBuf,
    /// Empty for any, along with a password.
    pub username: String,
    /// Empty for none.
    pub password: String,
    pub allow_write: bool,
    pub host: String,
    /// 0 takes any free port; a taken one is stepped past.
    pub port: u16,
    pub self_signed: bool,
    /// A certificate and its key, as PEM files, instead.
    pub tls_files: Option<(PathBuf, PathBuf)>,
    /// Allows a host other machines can reach without a password.
    pub insecure_no_auth: bool,
}

/// A share that's up. Dropping it stops it.
pub struct Share {
    pub root: PathBuf,
    pub host: String,
    /// The one actually bound.
    pub port: u16,
    pub tls: bool,
    pub username: String,
    pub password: String,
    /// Lets in who has no password to type: see [`Share::link`].
    pub(crate) key: String,
    pub(crate) write: Arc<AtomicBool>,
    /// Unset only in tests of what's said about a share.
    pub(crate) _server: Option<httpserve::Server>,
}

impl Share {
    pub fn allows_write(&self) -> bool {
        self.write.load(Relaxed)
    }

    pub fn allow_write(&self, allow: bool) {
        self.write.store(allow, Relaxed);
    }

    /// The one of [`Share::urls`] that another device is likeliest to reach,
    /// unless none can.
    pub fn nearby_url(&self) -> Option<String> {
        let local = |u: &String| Url::parse(u).is_ok_and(|u| u.host_str().is_some_and(is_loopback));
        self.urls().into_iter().find(|u| !local(u))
    }

    pub fn who_may(&self) -> String {
        match (self.username.as_str(), self.password.as_str()) {
            (_, "") if is_loopback(&self.host) => "No password — but only this computer can open it.".into(),
            (_, "") => "No password — anyone who can reach this address can download everything above.".into(),
            ("", _) => "Password required, with any username.".into(),
            (u, _) => format!("Username {u:?} and its password required."),
        }
    }

    /// One of [`Share::urls`] for a phone's camera to open: whoever is close
    /// enough to be shown it needn't type the password.
    pub fn link(&self, url: &str) -> String {
        if self.password.is_empty() { url.into() } else { format!("{url}?k={}", self.key) }
    }

    /// Where clients can reach it.
    pub fn urls(&self) -> Vec<String> {
        let scheme = if self.tls { "https" } else { "http" };
        let everywhere = self.host.parse::<IpAddr>().is_ok_and(|ip| ip.is_unspecified());
        let hosts = if everywhere {
            std::iter::once("127.0.0.1".to_string()).chain(reachable_ips()).collect()
        } else if self.host.contains(':') {
            vec![format!("[{}]", self.host)]
        } else {
            vec![self.host.clone()]
        };
        hosts.iter().map(|h| format!("{scheme}://{h}:{}/", self.port)).collect()
    }
}

pub async fn start(cfg: Config) -> Result<Share> {
    let root = paths::absolute(&cfg.root)?;
    if !root.is_dir() {
        bail!("{} is not a directory", cfg.root.display());
    }
    if cfg.host.is_empty() {
        bail!("host is required");
    }
    if cfg.password.is_empty() && !is_loopback(&cfg.host) && !cfg.insecure_no_auth {
        bail!(
            "refusing to share {} on {} without a password — anyone who can reach this address could download everything under it",
            root.display(),
            cfg.host
        );
    }
    let tls = match &cfg.tls_files {
        Some((cert, key)) => Some(webcert::from_files(cert, key)?.tls),
        None if cfg.self_signed => Some(webcert::throwaway(&cfg.host).context("generating self-signed certificate")?.tls),
        None => None,
    };
    let listener = listen(&cfg.host, cfg.port).await?;
    let port = listener.local_addr()?.port();
    let (key, write) = (random_token(), Arc::new(AtomicBool::new(cfg.allow_write)));
    let site = Site {
        dav: DavHandler::builder()
            .filesystem(LocalFs::new(&root, true, false, false))
            .locksystem(MemLs::new())
            .strip_prefix("/dav")
            .build_handler(),
        root: root.clone(),
        local: is_loopback(&cfg.host),
        username: cfg.username.clone(),
        password: cfg.password.clone(),
        key: key.clone(),
        write: write.clone(),
        wrong: Semaphore::new(WRONG_AT_ONCE),
    };
    let app = Router::new().fallback(route).with_state(Arc::new(site));
    Ok(Share {
        root,
        host: cfg.host,
        port,
        tls: tls.is_some(),
        username: cfg.username,
        password: cfg.password,
        key,
        write,
        _server: Some(httpserve::Server::start(listener, tls, app)),
    })
}

/// Only a taken port is worth trying the next one for.
async fn listen(host: &str, port: u16) -> Result<TcpListener> {
    let last = if port == 0 { 0 } else { port.saturating_add(PORT_ATTEMPTS - 1) };
    let mut taken = None;
    for p in port..=last {
        match TcpListener::bind((host, p)).await {
            Ok(l) => return Ok(l),
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => taken = Some(e),
            Err(e) => return Err(e).with_context(|| format!("listening on {host} port {p}")),
        }
    }
    Err(taken.expect("at least one attempt")).with_context(|| format!("no free port from {port} to {last}"))
}

pub fn is_loopback(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// This machine's own addresses, as other devices would type them, the one
/// most likely to work first. IPv6 ones are left out: they're no use without
/// brackets and hard to type.
pub fn reachable_ips() -> Vec<String> {
    let ifaces = if_addrs::get_if_addrs().unwrap_or_default();
    let usable = ifaces.iter().filter(|i| !i.is_loopback() && !i.is_link_local() && i.ip().is_ipv4());
    likeliest_first(usable.map(|i| (i.name.clone(), i.ip().to_string())).collect(), main_ip())
}

/// The address used towards the rest of the world. Connecting a UDP socket
/// only looks up the way there, and sends nothing.
fn main_ip() -> Option<String> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    Some(s.local_addr().ok()?.ip().to_string())
}

/// `found` is each interface's name and address.
fn likeliest_first(mut found: Vec<(String, String)>, main: Option<String>) -> Vec<String> {
    // Virtual machines, containers, VPNs and the mobile network: devices in
    // the same room mostly can't reach those.
    const APART: &str = "br- ccmni cni docker dummy lxc lxd pdp podman ppp tailscale tap tun utun vboxnet veth virbr virtualbox vmnet \
                         vmware wg zt";
    found.sort_by_cached_key(|(name, ip)| {
        let name = name.to_lowercase();
        let apart = name.contains("rmnet") || APART.split_whitespace().any(|p| name.starts_with(p));
        (apart, Some(ip) != main.as_ref(), ip.clone())
    });
    let mut ips: Vec<String> = vec![];
    for (_, ip) in found {
        if !ips.contains(&ip) {
            ips.push(ip);
        }
    }
    ips
}

struct Site {
    dav: DavHandler,
    root: PathBuf,
    /// Whether only this machine is to reach it.
    local: bool,
    username: String,
    password: String,
    key: String,
    write: Arc<AtomicBool>,
    wrong: Semaphore,
}

/// Holds the key for who opened [`Share::link`].
const COOKIE: &str = "godl_share";

impl Site {
    /// `None` lets a request through.
    async fn refuse(&self, method: &Method, uri: &Uri, headers: &HeaderMap) -> Option<Response> {
        if self.password.is_empty() {
            let elsewhere = self.local && !httpserve::is_address(httpserve::host(uri, headers));
            return elsewhere.then(|| text(StatusCode::FORBIDDEN, "godl: open this folder by IP address or localhost"));
        }
        if httpserve::cookie(headers, COOKIE).is_some_and(|k| same(k, &self.key)) {
            return None;
        }
        let shown = || Query::<HashMap<String, String>>::try_from_uri(uri).ok()?.0.remove("k");
        if uri.path() == "/" && *method == Method::GET && shown().is_some_and(|k| same(&k, &self.key)) {
            // Out of the address bar, so that it isn't passed on with a link.
            // "Lax", as a camera is no other site's page but may count as one.
            let cookie = format!("{COOKIE}={}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax", self.key, 7 * 24 * 3600);
            let headers = [(header::SET_COOKIE, cookie.as_str()), (header::LOCATION, "/"), (header::CACHE_CONTROL, "no-store")];
            return Some((StatusCode::SEE_OTHER, headers).into_response());
        }
        let given = httpserve::credentials(headers);
        if given.as_ref().is_some_and(|(u, p)| (self.username.is_empty() || same(u, &self.username)) & same(p, &self.password)) {
            return None;
        }
        if given.is_some() {
            let _turn = self.wrong.acquire().await;
            tokio::time::sleep(WRONG_PASSWORD).await;
        }
        let mut r =
            text(StatusCode::UNAUTHORIZED, "This folder needs its password: reload the page to type it in, or scan the code again.");
        r.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"godl\""));
        Some(r)
    }
}

async fn route(State(site): State<Arc<Site>>, method: Method, uri: Uri, headers: HeaderMap, req: Request) -> Response {
    if let Some(refused) = site.refuse(&method, &uri, &headers).await {
        return refused;
    }
    let reading = matches!(*req.method(), Method::GET | Method::HEAD);
    match req.uri().path() {
        "/" if reading => {
            let dir = Query::<HashMap<String, String>>::try_from_uri(req.uri()).ok().and_then(|mut q| q.remove("dir")).unwrap_or_default();
            let page = move || page::show(&site.root, dir.trim_matches('/'), site.write.load(Relaxed));
            tokio::task::spawn_blocking(page).await.unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        "/zip" if req.method() == Method::POST => zip(&site.root, req.into_body()).await,
        "/" | "/zip" => text(StatusCode::METHOD_NOT_ALLOWED, "method not allowed"),
        "/dav" => Redirect::permanent("/dav/").into_response(),
        p if p.starts_with("/dav/") => dav(&site, req).await,
        p if reading && p.starts_with(page::FILES) => page::file(&p[page::FILES.len()..]),
        _ => text(StatusCode::NOT_FOUND, "not found"),
    }
}

async fn dav(site: &Site, req: Request) -> Response {
    let method = req.method().as_str();
    // Lists what's allowed, so a method nobody thought of isn't.
    if !site.write.load(Relaxed) && !matches!(method, "GET" | "HEAD" | "OPTIONS" | "PROPFIND") {
        let why = "server is read-only (start godl serve with --allow-write to enable uploads/deletes)";
        return text(StatusCode::FORBIDDEN, why);
    }
    if matches!(method, "DELETE" | "MOVE" | "COPY") {
        let from = dav_path(req.uri().path());
        let to = req.headers().get("destination").and_then(|d| d.to_str().ok()).map(|d| match url::Url::parse(d) {
            Ok(u) => dav_path(u.path()),
            Err(_) => dav_path(d),
        });
        // A folder copied into itself would never end.
        if from.is_empty() || to.is_some_and(|to| to.starts_with(&from)) {
            return text(StatusCode::FORBIDDEN, "not on the shared folder itself, nor from a folder into itself");
        }
    }
    site.dav.handle(req).await.map(Body::new)
}

/// The parts of a path under /dav/, however it was written.
fn dav_path(p: &str) -> Vec<String> {
    let mut parts = vec![];
    for s in p.split('/').map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned()) {
        match s.as_str() {
            "" | "." => {}
            ".." => drop(parts.pop()),
            _ => parts.push(s),
        }
    }
    parts.drain(..1.min(parts.len()));
    parts
}

/// `rel` comes straight from the client. Links are followed, though: what
/// the owner put in the folder is theirs to share.
fn resolve(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut path = root.to_path_buf();
    for c in Path::new(rel).components() {
        match c {
            Component::CurDir => {}
            Component::Normal(name) if !(cfg!(windows) && special(&name.to_string_lossy())) => path.push(name),
            _ => return None,
        }
    }
    Some(path)
}

/// Names Windows opens as a device or another stream of a file.
fn special(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.chars().count() == 1 && !n.starts_with('0'));
    name.contains(':')
        || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || numbered("COM")
        || numbered("LPT")
}

/// Streams the chosen files and folders as a zip, staging nothing on disk:
/// each `f` of the form, or everything in its `dir`. One file by itself is
/// sent as it is.
async fn zip(root: &Path, body: Body) -> Response {
    let Ok(form) = axum::body::to_bytes(body, MAX_FORM).await else {
        return text(StatusCode::BAD_REQUEST, "bad form");
    };
    let (mut chosen, mut dir) = (vec![], None);
    for (k, v) in url::form_urlencoded::parse(&form) {
        // Forms end lines like this, even one within a name.
        let v = v.trim_matches('/').replace("\r\n", "\n");
        match &*k {
            "f" => chosen.push(v),
            "dir" => dir = Some(v),
            _ => {}
        }
    }
    if chosen.is_empty() && dir.is_none() {
        return text(StatusCode::BAD_REQUEST, "no files selected");
    }
    let last = |path: &str| path.rsplit('/').next().filter(|n| !n.is_empty()).map_or_else(|| page::name(root), String::from);
    if let [one] = &chosen[..]
        && let Some(path) = resolve(root, one)
        && tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_file())
    {
        let mut r = httpserve::file(&Method::GET, &HeaderMap::new(), &path).await;
        r.headers_mut().insert(header::CONTENT_DISPOSITION, attachment(&last(one)));
        return r;
    }
    let name = match (&chosen[..], &dir) {
        ([one], _) => last(one),
        (_, Some(dir)) => last(dir),
        _ => "godl-download".into(),
    };
    let (tx, mut rx) = mpsc::channel(4);
    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = write_zip(&root, &chosen, dir.as_deref(), Pipe(tx.clone())) {
            // Cuts the response short, so it doesn't pass for a whole one.
            let _ = tx.blocking_send(Err(io::Error::other(e)));
        }
    });
    let headers = [
        (header::CONTENT_TYPE, HeaderValue::from_static("application/zip")),
        (header::CONTENT_DISPOSITION, attachment(&format!("{name}.zip"))),
    ];
    (headers, Body::from_stream(futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx)))).into_response()
}

/// Has a browser save what it's sent, under this name.
fn attachment(name: &str) -> HeaderValue {
    let plain = |c: char| if c == ' ' || c.is_ascii_graphic() && !matches!(c, '"' | '\\' | '%') { c } else { '_' };
    let plain: String = name.chars().map(plain).collect();
    let v = format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{}", utf8_percent_encode(name, NON_ALPHANUMERIC));
    HeaderValue::from_str(&v).expect("nothing but plain characters")
}

struct Pipe(mpsc::Sender<io::Result<Bytes>>);

impl Write for Pipe {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.blocking_send(Ok(Bytes::copy_from_slice(b))).map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn write_zip(root: &Path, chosen: &[String], dir: Option<&str>, out: Pipe) -> Result<()> {
    let mut zip = zip::ZipWriter::new_stream(io::BufWriter::with_capacity(128 * 1024, out));
    let mut added = HashSet::new();
    let paths = match dir.filter(|_| chosen.is_empty()) {
        Some(dir) => resolve(root, dir).map_or(Ok(vec![]), |d| inside(&d))?,
        None => chosen.iter().filter_map(|rel| resolve(root, rel)).collect(),
    };
    for path in paths {
        add_to_zip(&mut zip, root, &path, true, &mut added)?;
    }
    zip.finish()?;
    Ok(())
}

fn inside(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths: Vec<_> = fs::read_dir(dir)?.map(|e| Ok(e?.path())).collect::<io::Result<_>>()?;
    paths.sort();
    Ok(paths)
}

/// Whether this is a link to a folder that all of `root` is in.
fn leads_up(path: &Path, root: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink())
        && matches!((path.canonicalize(), root.canonicalize()), (Ok(to), Ok(root)) if root.starts_with(&to))
}

fn add_to_zip<W: Write>(
    zip: &mut zip::ZipWriter<zip::write::StreamWriter<W>>,
    root: &Path,
    path: &Path,
    chosen: bool,
    added: &mut HashSet<String>,
) -> Result<()> {
    let link = fs::symlink_metadata(path)?.is_symlink();
    let Ok(m) = fs::metadata(path) else { return Ok(()) };
    if m.is_dir() {
        // A linked folder can lead back to itself, so further down than
        // what was chosen it's left out.
        if link && (!chosen || leads_up(path, root)) {
            return Ok(());
        }
        return inside(path)?.iter().try_for_each(|p| add_to_zip(zip, root, p, false, added));
    }
    if !m.is_file() {
        return Ok(());
    }
    let name = path.strip_prefix(root)?.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
    if !added.insert(name.clone()) {
        return Ok(());
    }
    // What gets shared is mostly video and pictures, which don't shrink.
    let mut opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(m.len() >= u32::MAX as u64);
    if let Some(t) = m.modified().ok().and_then(dos_time) {
        opts = opts.last_modified_time(t);
    }
    zip.start_file(name, opts)?;
    // One still being written to can have grown since.
    io::copy(&mut io::Read::take(fs::File::open(path)?, m.len()), zip)?;
    Ok(())
}

fn dos_time(t: std::time::SystemTime) -> Option<zip::DateTime> {
    use chrono::{Datelike, Timelike};
    let t = chrono::DateTime::<chrono::Local>::from(t);
    let date = (t.year().try_into().ok()?, t.month() as u8, t.day() as u8);
    zip::DateTime::from_date_and_time(date.0, date.1, date.2, t.hour() as u8, t.minute() as u8, t.second() as u8).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webdav;

    fn cfg(root: &Path) -> Config {
        Config {
            root: root.into(),
            username: String::new(),
            password: String::new(),
            allow_write: false,
            host: "127.0.0.1".into(),
            port: 0,
            self_signed: false,
            tls_files: None,
            insecure_no_auth: false,
        }
    }

    /// Names to be escaped in a URL and in HTML, as they are and escaped.
    /// Windows doesn't have ? and < in names.
    const IN_URL: [&str; 2] = if cfg!(windows) { ["b #1%.txt", "b%20%231%25.txt"] } else { ["b #1?.txt", "b%20%231%3F.txt"] };
    const IN_HTML: [&str; 2] = if cfg!(windows) { ["&lt;.txt", "&amp;lt;.txt"] } else { ["<b>&.txt", "&lt;b&gt;&amp;.txt"] };

    fn tree() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, data: &str| {
            let p = d.path().join(p);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, data).unwrap();
        };
        w("docs/a.txt", "hello a");
        w(&format!("docs/{}", IN_URL[0]), "hello b");
        w("photos/vacation/img.jpg", "fake jpeg");
        w(IN_HTML[0], "x");
        d
    }

    fn http() -> reqwest::Client {
        crate::httpx::client(std::time::Duration::from_secs(20)).unwrap()
    }

    async fn failed(c: Config) -> String {
        start(c).await.err().unwrap().to_string()
    }

    #[tokio::test]
    async fn refuses_what_it_should_not_share() {
        let d = tree();
        assert!(failed(cfg(&d.path().join("docs/a.txt"))).await.ends_with("is not a directory"));
        let open = Config { host: "0.0.0.0".into(), ..cfg(d.path()) };
        assert!(failed(open).await.contains("without a password"));
        let half = Config { host: "0.0.0.0".into(), username: "alice".into(), ..cfg(d.path()) };
        assert!(failed(half).await.contains("without a password"));
        assert!(is_loopback("localhost") && is_loopback("127.0.0.9") && is_loopback("::1"));
        assert!(!is_loopback("0.0.0.0") && !is_loopback("example.com"));
    }

    #[tokio::test]
    async fn steps_past_a_taken_port_and_frees_it_when_dropped() {
        let d = tree();
        let first = start(cfg(d.path())).await.unwrap();
        let second = start(Config { port: first.port, ..cfg(d.path()) }).await.unwrap();
        assert!(second.port > first.port);
        assert_eq!(first.urls(), [format!("http://127.0.0.1:{}/", first.port)]);
        let addr = format!("127.0.0.1:{}", first.port);
        drop(first);
        crate::testutil::closed(&addr).await;
        let all = Config { host: "0.0.0.0".into(), insecure_no_auth: true, ..cfg(d.path()) };
        let all = start(all).await.unwrap();
        assert_eq!(all.urls().len(), 1 + reachable_ips().len());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn godls_own_webdav_client_can_use_it() {
        let d = tree();
        let auth = Config { username: "alice".into(), password: "s:cret".into(), ..cfg(d.path()) };
        let share = start(auth).await.unwrap();
        let c = webdav::Client::new(&format!("{}dav/", share.urls()[0]), "alice", "s:cret", false).unwrap();
        let docs = c.list("/docs").await.unwrap();
        let mut names: Vec<_> = docs.iter().map(|e| (e.name(), e.size, e.is_dir)).collect();
        names.sort();
        assert_eq!(names, [("a.txt", Some(7), false), (IN_URL[0], Some(7), false)]);
        assert!(docs.iter().all(|e| e.modified.is_some()));
        assert!(c.stat("/photos").await.unwrap().is_dir);
        let files = c.walk("/photos").await.unwrap();
        assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["/photos/vacation/img.jpg"]);
        let r = http().get(c.url_for(&format!("/docs/{}", IN_URL[0]))).header("authorization", c.auth_header()).header("range", "bytes=6-");
        let r = r.send().await.unwrap();
        assert_eq!((r.status().as_u16(), r.text().await.unwrap()), (206, "b".into()));
    }

    #[tokio::test]
    async fn writes_only_when_allowed() {
        let d = tree();
        let new = d.path().join("docs/new.txt");
        let share = start(cfg(d.path())).await.unwrap();
        for (allow_write, want) in [(false, 403), (true, 201)] {
            share.allow_write(allow_write);
            let url = format!("{}dav/docs/new.txt", share.urls()[0]);
            let send = async |m: &str, url: &str, to: &str| {
                let body = if m == "PUT" { "hi" } else { "" };
                let req = http().request(m.parse().unwrap(), url).header("destination", to).body(body);
                req.send().await.unwrap().status().as_u16()
            };
            assert_eq!(send("PUT", &url, "").await, want);
            assert_eq!(new.exists(), allow_write);
            if allow_write {
                assert_eq!(fs::read(&new).unwrap(), b"hi");
                let dir = format!("{}dav/docs", share.urls()[0]);
                assert_eq!(send("DELETE", &format!("{}dav/", share.urls()[0]), "").await, 403);
                assert_eq!(send("COPY", &dir, "/dav/docs/again").await, 403);
                assert_eq!(send("MOVE", &url, "/dav/docs/moved.txt").await, 201);
                assert_eq!(send("DELETE", &dir, "").await, 204);
                assert!(!d.path().join("docs").exists());
            }
        }
    }

    #[tokio::test]
    async fn the_password_guards_everything() {
        let d = tree();
        let share = start(Config { username: "alice".into(), password: "secret".into(), ..cfg(d.path()) }).await.unwrap();
        let base = share.urls().remove(0);
        let get = async |path: &str, pass: Option<&str>| {
            let mut r = http().get(format!("{base}{path}"));
            if let Some(p) = pass {
                r = r.basic_auth("alice", Some(p));
            }
            r.send().await.unwrap().status().as_u16()
        };
        for path in ["", "dav/", "zip", "nothing"] {
            assert_eq!(get(path, None).await, 401, "{path}");
        }
        assert_eq!(get("", Some("wrong")).await, 401);
        assert_eq!(get("", Some("secret")).await, 200);
    }

    /// A website may point its own name here, and would then read it all.
    #[tokio::test]
    async fn for_this_machine_only_means_no_website_either() {
        let d = tree();
        let get = async |share: &Share, host: &str| {
            let r = http().get(&share.urls()[0]).header("host", host).basic_auth("", Some(&share.password)).send();
            r.await.unwrap().status().as_u16()
        };
        let share = start(cfg(d.path())).await.unwrap();
        for (host, status) in [("evil.example", 403), ("127.0.0.1", 200), ("localhost:1", 200), ("[::1]:80", 200)] {
            assert_eq!(get(&share, host).await, status, "{host}");
        }
        // It doesn't know the password, and there may be a proxy in between.
        let share = start(Config { password: "secret".into(), ..cfg(d.path()) }).await.unwrap();
        assert_eq!(get(&share, "files.example").await, 200);
    }

    #[tokio::test]
    async fn a_password_alone_is_for_any_name() {
        let d = tree();
        let share = start(Config { password: "secret".into(), ..cfg(d.path()) }).await.unwrap();
        // One for all of them, as making one takes a while on a busy computer.
        let c = http();
        let get = async |name: &str, pass| c.get(&share.urls()[0]).basic_auth(name, Some(pass)).send().await.unwrap().status().as_u16();
        assert_eq!((get("", "secret").await, get("anyone", "secret").await, get("", "Secret").await), (200, 200, 401));
        // Wrong ones wait, a few at a time, and hold up nobody else.
        let start = std::time::Instant::now();
        let guesses = futures_util::future::join_all((0..WRONG_AT_ONCE * 2).map(|_| get("", "guess")));
        let (wrong, right) = tokio::join!(guesses, async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let asked = std::time::Instant::now();
            (get("", "secret").await, asked.elapsed())
        });
        assert!(wrong.iter().all(|s| *s == 401) && start.elapsed() >= WRONG_PASSWORD * 2);
        assert!(right.0 == 200 && right.1 < WRONG_PASSWORD, "{right:?}");
    }

    #[tokio::test]
    async fn a_scanned_code_needs_no_password() {
        let d = tree();
        let share = start(Config { username: "alice".into(), password: "secret".into(), ..cfg(d.path()) }).await.unwrap();
        let (base, link) = (share.urls().remove(0), share.link(&share.urls()[0]));
        let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let get = async |url: String, cookie: &str| c.get(url).header("cookie", cookie).send().await.unwrap();
        let r = get(link.clone(), "").await;
        assert_eq!((r.status().as_u16(), r.headers()["location"].to_str().unwrap()), (303, "/"));
        let cookie = r.headers()["set-cookie"].to_str().unwrap();
        assert!(cookie.contains("; HttpOnly; SameSite=Lax"), "{cookie}");
        let cookie = format!("a=b; {}", cookie.split(';').next().unwrap());
        for path in ["", "dav/docs/a.txt", "?dir=docs"] {
            assert_eq!(get(format!("{base}{path}"), &cookie).await.status(), 200, "{path}");
        }
        assert_eq!(get(link.replace("/?k=", "/dav/?k="), "").await.status(), 401, "only the front door");
        for bad in ["", "?k=", "?k=0123"] {
            assert_eq!(get(format!("{base}{bad}"), "godl_share=0123").await.status(), 401, "{bad}");
        }
        // Another share has another key, and an open one needs none.
        let open = start(cfg(d.path())).await.unwrap();
        assert_eq!(open.link("http://a/"), "http://a/");
        let other = start(Config { password: "secret".into(), ..cfg(d.path()) }).await.unwrap();
        assert_eq!(get(other.urls().remove(0), &cookie).await.status(), 401);
    }

    #[test]
    fn the_likeliest_address_comes_first() {
        let found = |all: &[(&str, &str)]| all.iter().map(|(n, ip)| (n.to_string(), ip.to_string())).collect::<Vec<_>>();
        let home = found(&[("docker0", "172.17.0.1"), ("eth0", "192.168.1.9"), ("wlan0", "192.168.1.23"), ("tun0", "10.8.0.2")]);
        let first = likeliest_first(home, Some("192.168.1.23".into()));
        assert_eq!(first, ["192.168.1.23", "192.168.1.9", "10.8.0.2", "172.17.0.1"]);
        // A phone sharing its connection: the mobile network leads out, but
        // nobody comes in by it.
        let phone = found(&[("rmnet_data1", "10.20.30.40"), ("ap0", "192.168.43.1"), ("v4-rmnet_data1", "192.0.0.4")]);
        assert_eq!(likeliest_first(phone, Some("10.20.30.40".into()))[0], "192.168.43.1");
        let windows = found(&[("vEthernet (WSL)", "172.20.0.1"), ("Wi-Fi", "192.168.0.5"), ("Wi-Fi", "192.168.0.5")]);
        assert_eq!(likeliest_first(windows, None), ["192.168.0.5", "172.20.0.1"]);
    }

    #[tokio::test]
    async fn browsing() {
        let d = tree();
        let share = start(cfg(d.path())).await.unwrap();
        let get = async |q: &str| {
            let r = http().get(format!("{}{q}", share.urls()[0])).send().await.unwrap();
            (r.status().as_u16(), r.text().await.unwrap())
        };
        let (_, page) = get("").await;
        assert!(page.find("<b>docs</b>").unwrap() < page.find(&format!("<b>{}</b>", IN_HTML[1])).unwrap(), "folders first, names escaped");
        assert!(!page.contains("Up one folder"));
        let (_, page) = get("?dir=docs").await;
        assert!(page.contains(&format!("href=\"/dav/docs/{}\"", IN_URL[1])));
        assert!(page.contains("href=\"/?dir=\" aria-label=\"Up one folder\""));
        let (_, page) = get("?dir=photos/vacation").await;
        assert!(page.contains("img.jpg") && page.contains("<a href=\"/?dir=photos\">photos</a>"));
        assert!(page.contains("href=\"/?dir=photos\" aria-label=\"Up one folder\""));
        assert_eq!(get("?dir=../../../etc").await.0, 400);
        let (status, page) = get("?dir=missing").await;
        assert!(status == 404 && page.contains("This folder isn’t here"));
    }

    /// Its page has nothing inline, as its own policy would block that, and
    /// what it loads comes from the same share, behind the same password.
    #[tokio::test]
    async fn the_page_brings_all_it_needs() {
        let d = tree();
        let share = start(Config { password: "secret".into(), ..cfg(d.path()) }).await.unwrap();
        let get = async |path: &str| {
            let r = http().get(format!("{}{path}", share.urls()[0])).basic_auth("", Some("secret")).send().await.unwrap();
            assert_eq!(http().get(r.url().clone()).send().await.unwrap().status(), 401, "{path}");
            r
        };
        let page = get("").await;
        let policy = page.headers()["content-security-policy"].to_str().unwrap().to_string();
        assert!(policy.starts_with("default-src 'none'; ") && !policy.contains("unsafe"), "{policy}");
        let page = page.text().await.unwrap();
        for bad in ["<script>", "<style", " style=", " onclick=", "href=\"http", "src=\"http"] {
            assert!(!page.contains(bad), "{bad}");
        }
        let mut files: Vec<_> = regex::Regex::new("\"/-/([^\"]+)\"").unwrap().captures_iter(&page).map(|c| c[1].to_string()).collect();
        assert!(files.len() == 4, "{files:?}");
        files.extend(["font.woff2", "font-ext.woff2", "font-vi.woff2"].map(String::from));
        for f in files {
            let r = get(&format!("-/{f}")).await;
            assert_eq!((r.status().as_u16(), r.headers()["x-content-type-options"].as_bytes()), (200, &b"nosniff"[..]), "{f}");
        }
        for path in ["-/", "-/page.html", "-/../docs/a.txt", "docs/a.txt"] {
            assert_eq!(get(path).await.status(), 404, "{path}");
        }
    }

    #[tokio::test]
    async fn the_page_offers_to_change_things_only_where_thats_allowed() {
        let d = tree();
        let share = start(cfg(d.path())).await.unwrap();
        for write in [false, true] {
            share.allow_write(write);
            let page = http().get(&share.urls()[0]).send().await.unwrap().text().await.unwrap();
            assert_eq!((page.contains("id=\"add\""), page.contains("id=\"delete\"")), (write, write));
        }
    }

    #[test]
    fn stays_inside_the_folder() {
        let root = Path::new("/srv/share");
        for bad in ["../secret", "a/../../secret", "/etc/passwd", "..", "a/.."] {
            assert_eq!(resolve(root, bad), None, "{bad}");
        }
        assert_eq!(resolve(root, "sub/./a.txt").unwrap(), root.join("sub/a.txt"));
        for name in ["nul", "NUL.txt", "com1", "a:b", "C:"] {
            assert!(special(name), "{name}");
        }
        assert!(!special("command.txt") && !special("com10") && !special("nullable"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn several_files_as_a_zip() {
        let d = tree();
        #[cfg(unix)]
        std::os::unix::fs::symlink("..", d.path().join("photos/loop")).unwrap();
        let share = start(cfg(d.path())).await.unwrap();
        let post = |form: &'static str| {
            let r = http().post(format!("{}zip", share.urls()[0])).header("content-type", "application/x-www-form-urlencoded");
            r.body(form).send()
        };
        let r = post("f=docs/a.txt&f=photos&f=docs/a.txt").await.unwrap();
        assert_eq!(r.headers()["content-type"], "application/zip");
        let mut z = zip::ZipArchive::new(io::Cursor::new(r.bytes().await.unwrap())).unwrap();
        let mut got = vec![];
        for i in 0..z.len() {
            let f = z.by_index(i).unwrap();
            assert_eq!(f.compression(), zip::CompressionMethod::Stored);
            assert!(f.last_modified().unwrap().year() > 2020);
            got.push((f.name().unwrap().to_string(), io::read_to_string(f).unwrap()));
        }
        assert_eq!(got, [("docs/a.txt".into(), "hello a".into()), ("photos/vacation/img.jpg".into(), "fake jpeg".into())]);
        assert_eq!(post("").await.unwrap().status(), 400);

        let part = start(cfg(&d.path().join("docs"))).await.unwrap();
        let r = http().post(format!("{}zip", part.urls()[0])).body("f=../photos").send().await.unwrap();
        assert!(zip::ZipArchive::new(io::Cursor::new(r.bytes().await.unwrap())).unwrap().is_empty());
    }

    /// With nothing chosen, all of a folder, linked ones in it too; and one
    /// file by itself isn't zipped.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_whole_folder_or_one_file() {
        let d = tree();
        #[cfg(unix)]
        let other = tree();
        #[cfg(unix)]
        for (to, link) in [(other.path().join("docs"), "photos/linked"), ("..".into(), "photos/loop")] {
            std::os::unix::fs::symlink(to, d.path().join(link)).unwrap();
        }
        let share = start(cfg(d.path())).await.unwrap();
        let post = async |form: &str| {
            let r = http().post(format!("{}zip", share.urls()[0])).body(form.to_string()).send().await.unwrap();
            (r.headers()["content-disposition"].to_str().unwrap().to_string(), r.bytes().await.unwrap())
        };
        let (name, body) = post("dir=photos").await;
        assert_eq!(name, "attachment; filename=\"photos.zip\"; filename*=UTF-8''photos%2Ezip");
        let z = zip::ZipArchive::new(io::Cursor::new(body)).unwrap();
        let mut got: Vec<_> = z.file_names().map(|n| n.unwrap().to_string()).collect();
        got.sort();
        let linked = [format!("photos/linked/{}", "a.txt"), format!("photos/linked/{}", IN_URL[0])];
        let mut want = if cfg!(unix) { linked.to_vec() } else { vec![] };
        want.push("photos/vacation/img.jpg".into());
        assert_eq!(got, want);
        for whole in ["dir=", "dir=/", "dir=&x=y"] {
            let (name, body) = post(whole).await;
            assert!(name.contains(&format!("filename*=UTF-8''{}", utf8_percent_encode(&page::name(d.path()), NON_ALPHANUMERIC))), "{name}");
            assert!(zip::ZipArchive::new(io::Cursor::new(body)).unwrap().len() >= 4);
        }
        assert_eq!(
            post("f=docs/a.txt&dir=docs").await,
            ("attachment; filename=\"a.txt\"; filename*=UTF-8''a%2Etxt".into(), "hello a".into())
        );
        assert_eq!(attachment("a \"b\"\\ 100%\n é.txt").to_str().unwrap().split(';').nth(1).unwrap(), " filename=\"a _b__ 100__ _.txt\"");
    }

    #[tokio::test]
    async fn over_https() {
        let d = tree();
        let share = start(Config { self_signed: true, ..cfg(d.path()) }).await.unwrap();
        assert!(share.urls()[0].starts_with("https://"));
        let c = reqwest::Client::builder().tls_danger_accept_invalid_certs(true).build().unwrap();
        assert_eq!(c.get(&share.urls()[0]).send().await.unwrap().status(), 200);
        assert!(http().get(&share.urls()[0]).send().await.is_err(), "nothing vouches for it");

        // One's own certificate, trusted by the client.
        let certs = tempfile::tempdir().unwrap();
        let own = rcgen::generate_simple_self_signed(["127.0.0.1".into()]).unwrap();
        let (pem, cert, key) = (own.cert.pem(), certs.path().join("c.pem"), certs.path().join("k.pem"));
        fs::write(&cert, &pem).unwrap();
        fs::write(&key, own.signing_key.serialize_pem()).unwrap();
        let share = start(Config { tls_files: Some((cert.clone(), key.clone())), ..cfg(d.path()) }).await.unwrap();
        let c = reqwest::Client::builder().add_root_certificate(reqwest::Certificate::from_pem(pem.as_bytes()).unwrap()).build().unwrap();
        assert_eq!(c.get(&share.urls()[0]).send().await.unwrap().status(), 200);
        for (cert, key) in [(key.clone(), key), (cert.clone(), cert.clone()), (cert, "/nope".into())] {
            assert!(start(Config { tls_files: Some((cert, key)), ..cfg(d.path()) }).await.is_err());
        }
    }
}
