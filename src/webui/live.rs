//! Stands between a TV channel and whatever plays it: ffmpeg, a browser
//! that reads HLS by itself, or another app. godl asks for the channel
//! with the headers its list says, and nobody else gets to see its address,
//! which mostly has the user's login in it.
//!
//! A channel comes in one of two forms. Either it's one answer that never
//! ends, or it's a playlist (HLS) of short pieces that changes all the
//! time, and may lead to further playlists. Every address in one is
//! replaced by a name of ours, so that only what a playlist named can be
//! asked for here.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use tokio::{net::TcpListener, sync::OnceCell, time::timeout};
use url::Url;

use crate::{
    httpserve::{self, random_token, text},
    httpx::{self, Transfer},
};

/// A channel that sends nothing for so long has stopped.
const IDLE_TIMEOUT: Duration = Duration::from_secs(20);
/// How often one that broke off is asked for again before giving up.
const TRIES: u32 = 6;
/// How long before one that was refused is asked for again.
const AGAIN: Duration = Duration::from_millis(1500);
const MAX_PLAYLIST: usize = 4 << 20;
/// How many addresses are remembered. A playlist has a few dozen, each for
/// a minute or so.
const MAX_PARTS: usize = 4000;
pub const HLS: &str = "application/vnd.apple.mpegurl";
/// What the channel itself is called; its pieces are "part-7.ts".
pub const MAIN: &str = "live.m3u8";

/// A TV channel as the player's source.
#[derive(Clone, Debug)]
pub struct Channel {
    /// In the user's list.
    pub id: i64,
    /// Unset for one that only ffmpeg can fetch.
    pub relay: Option<Arc<Live>>,
    /// Whether it takes long to tell what's in it. Listening for longer
    /// than it takes only keeps the viewer waiting.
    pub slow: bool,
}

pub struct Live {
    url: String,
    headers: HeaderMap,
    client: Transfer,
    parts: Mutex<Parts>,
    /// Whether it's a playlist, once that's known.
    hls: OnceLock<bool>,
    /// Why it couldn't be had the last time. ffmpeg can't tell.
    why: Mutex<Option<String>>,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Live") // its address has a login in it
    }
}

#[derive(Default)]
struct Parts {
    next: u64,
    by_url: HashMap<String, u64>,
    /// Each one's address, and when it was last named or asked for.
    all: HashMap<u64, (String, u64)>,
    clock: u64,
}

impl Parts {
    fn name(&mut self, url: &str) -> u64 {
        self.clock += 1;
        if let Some(n) = self.by_url.get(url) {
            self.all.get_mut(n).expect("both know it").1 = self.clock;
            return *n;
        }
        if self.all.len() >= MAX_PARTS {
            // The older half, so that this isn't done every time.
            let mut used: Vec<_> = self.all.values().map(|p| p.1).collect();
            used.sort_unstable();
            let middle = used[used.len() / 2];
            self.all.retain(|_, p| p.1 > middle);
            let all = &self.all;
            self.by_url.retain(|_, n| all.contains_key(n));
        }
        self.next += 1;
        self.by_url.insert(url.into(), self.next);
        self.all.insert(self.next, (url.into(), self.clock));
        self.next
    }

    fn url(&mut self, n: u64) -> Option<String> {
        self.clock += 1;
        let part = self.all.get_mut(&n)?;
        part.1 = self.clock;
        Some(part.0.clone())
    }
}

/// The start of an answer, and the rest of it.
struct Answer {
    resp: reqwest::Response,
    first: bytes::Bytes,
}

impl Live {
    /// `headers` are "Name: value" lines.
    pub fn new(url: &str, headers: &[String]) -> Result<Arc<Self>> {
        let one = |h: &String| {
            let (k, v) = h.split_once(':')?;
            Some((HeaderName::from_bytes(k.trim().as_bytes()).ok()?, HeaderValue::from_str(v.trim()).ok()?))
        };
        let headers = headers.iter().filter_map(one).collect();
        Ok(Arc::new(Self {
            url: url.into(),
            headers,
            client: Transfer::new(false)?,
            parts: Default::default(),
            hls: OnceLock::new(),
            why: Default::default(),
        }))
    }

    /// Whether it's fetched by godl. The rest, such as rtmp:// or a
    /// network's own broadcasts, only ffmpeg can.
    pub fn over_http(url: &str) -> bool {
        Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
    }

    /// Whether it's a playlist, which Apple's players and most TVs read by
    /// themselves.
    pub async fn is_hls(&self) -> Result<bool> {
        if let Some(is) = self.hls.get() {
            return Ok(*is);
        }
        let is = is_playlist(&self.begin(&self.url, None).await?.first);
        Ok(*self.hls.get_or_init(|| is))
    }

    /// Why it can't be played, if it was the channel's own doing.
    pub fn why(&self) -> Option<String> {
        self.why.lock().unwrap().clone()
    }

    /// Asks once more if it's refused: many providers let nobody watch
    /// twice at once, and take a moment to notice that the first is gone.
    async fn begin(&self, url: &str, range: Option<&HeaderValue>) -> Result<Answer> {
        match self.ask(url, range).await {
            Err(_) if url == self.url => {
                tokio::time::sleep(AGAIN).await;
                self.ask(url, range).await
            }
            r => r,
        }
    }

    async fn ask(&self, url: &str, range: Option<&HeaderValue>) -> Result<Answer> {
        let mut headers = self.headers.clone();
        headers.extend(range.map(|r| (header::RANGE, r.clone())));
        let mut resp = self.client.send(|c| c.get(url).headers(headers.clone())).await?;
        if !resp.status().is_success() {
            return Err(httpx::refused(resp.status()));
        }
        let first = timeout(IDLE_TIMEOUT, resp.chunk()).await.context("the channel doesn’t send anything")?.map_err(httpx::plain)?;
        Ok(Answer { resp, first: first.unwrap_or_default() })
    }

    fn part(&self, base: &Url, uri: &str) -> Option<String> {
        let url = base.join(uri.trim()).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
        let ext = url.path().rsplit('/').next()?.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
        // ffmpeg goes by the name, and refuses those it doesn't know.
        let known = ["m3u8", "ts", "aac", "mp4", "m4s", "m4a", "m4v", "mp3", "ac3", "ec3", "vtt", "webvtt", "key"];
        let ext = if known.contains(&ext.as_str()) { ext.as_str() } else { "ts" };
        Some(format!("part-{}.{ext}", self.parts.lock().unwrap().name(url.as_str())))
    }

    /// A playlist with our own names in it. `single` keeps only the best
    /// picture up to 1080 lines: ffmpeg would open every one of them.
    fn rename(&self, base: &Url, playlist: &str, single: bool) -> String {
        let best = single.then(|| best(playlist)).flatten();
        let mut out = String::with_capacity(playlist.len());
        let (mut n, mut left_out) = (0, false);
        for line in playlist.lines().map(str::trim) {
            if line.is_empty() {
                continue;
            }
            if line.starts_with("#EXT-X-STREAM-INF") {
                left_out = best.is_some_and(|b| b != n);
                n += 1;
            } else if line.starts_with("#EXT-X-I-FRAME") && single {
                continue;
            }
            if !line.starts_with('#') {
                if !std::mem::take(&mut left_out)
                    && let Some(name) = self.part(base, line)
                {
                    out += &name;
                    out.push('\n');
                }
                continue;
            }
            if left_out {
                continue;
            }
            // Keys, headers and languages are named inside a tag.
            match line.split_once("URI=\"").and_then(|(before, rest)| Some((before, rest.split_once('"')?))) {
                Some((before, (uri, after))) if !uri.starts_with("data:") => match self.part(base, uri) {
                    Some(name) => out += &format!("{before}URI=\"{name}\"{after}"),
                    None => continue,
                },
                _ => out += line,
            }
            out.push('\n');
        }
        out
    }

    /// Answers a player's request for the channel or one of its pieces.
    pub async fn serve(self: &Arc<Self>, name: &str, single: bool, method: &Method, headers: &HeaderMap) -> Response {
        let url = if name == MAIN {
            Some(self.url.clone())
        } else {
            let n = name.strip_prefix("part-").and_then(|n| n.split('.').next()?.parse().ok());
            n.and_then(|n| self.parts.lock().unwrap().url(n))
        };
        let Some(url) = url else { return text(StatusCode::NOT_FOUND, "not found") };
        match self.answer(&url, single, method, headers.get(header::RANGE)).await {
            Ok(r) => r,
            Err(e) => {
                let why = format!("{e:#}");
                let answer = text(StatusCode::BAD_GATEWAY, &why);
                *self.why.lock().unwrap() = Some(why);
                answer
            }
        }
    }

    async fn answer(self: &Arc<Self>, url: &str, single: bool, method: &Method, range: Option<&HeaderValue>) -> Result<Response> {
        let Answer { mut resp, first } = self.begin(url, range).await?;
        *self.why.lock().unwrap() = None;
        let quiet = method == Method::HEAD;
        let playlist = is_playlist(&first);
        if url == self.url {
            let _ = self.hls.set(playlist);
        }
        if playlist {
            let mut all = first.to_vec();
            while let Some(more) =
                timeout(IDLE_TIMEOUT, resp.chunk()).await.context("the channel stopped sending")?.map_err(httpx::plain)?
            {
                all.extend_from_slice(&more);
                if all.len() > MAX_PLAYLIST {
                    bail!("its playlist never ends");
                }
            }
            // Where it was found in the end is what it's relative to.
            let list = self.rename(resp.url(), &String::from_utf8_lossy(&all), single);
            let body = if quiet { Body::empty() } else { list.into() };
            return Ok(([(header::CONTENT_TYPE, HLS), (header::CACHE_CONTROL, "no-store")], body).into_response());
        }
        let mut h = HeaderMap::new();
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        for k in [header::CONTENT_TYPE, header::CONTENT_LENGTH, header::CONTENT_RANGE] {
            h.extend(resp.headers().get(&k).map(|v| (k, v.clone())));
        }
        let status = resp.status();
        let endless = resp.content_length().is_none() && status == StatusCode::OK;
        let body = if quiet { Body::empty() } else { Body::from_stream(self.clone().pour(url.into(), resp, first, endless)) };
        Ok((status, h, body).into_response())
    }

    /// What it sends. One that never ends is asked for again if it does.
    fn pour(
        self: Arc<Self>,
        url: String,
        mut resp: reqwest::Response,
        first: bytes::Bytes,
        endless: bool,
    ) -> impl futures_util::Stream<Item = Result<bytes::Bytes>> {
        async_stream::try_stream! {
            yield first;
            loop {
                let why = loop {
                    match timeout(IDLE_TIMEOUT, resp.chunk()).await {
                        Ok(Ok(Some(data))) => yield data,
                        Ok(Ok(None)) if !endless => return,
                        Ok(Ok(None)) => break anyhow!("the channel ended"),
                        Ok(Err(e)) => break httpx::plain(e),
                        Err(_) => break anyhow!("the channel stopped sending"),
                    }
                };
                if !endless {
                    Err(why)?;
                    return;
                }
                let mut again = None;
                for n in 0..TRIES {
                    tokio::time::sleep(Duration::from_millis(250 << n)).await;
                    // Nothing but the picture may go in the middle of it.
                    if let Ok(a) = self.ask(&url, None).await && !a.first.is_empty() && !a.first.starts_with(b"#") && !a.first.starts_with(b"<") {
                        again = Some(a);
                        break;
                    }
                }
                let Some(a) = again else {
                    Err(why)?;
                    return;
                };
                resp = a.resp;
                yield a.first;
            }
        }
    }
}

fn is_playlist(first: &[u8]) -> bool {
    first.strip_prefix(b"\xef\xbb\xbf").unwrap_or(first).starts_with(b"#EXTM3U")
}

/// Which of a playlist's pictures to show: the largest up to 1080 lines.
fn best(playlist: &str) -> Option<usize> {
    let number = |line: &str, key: &str| -> u64 {
        let at = line.split([',', ':']).find_map(|a| a.trim().strip_prefix(key));
        at.and_then(|v| v.rsplit(['x', '=']).next()?.trim_matches('"').parse().ok()).unwrap_or_default()
    };
    let all = playlist.lines().filter(|l| l.trim().starts_with("#EXT-X-STREAM-INF"));
    let sizes = all.map(|l| (number(l, "RESOLUTION="), number(l, "BANDWIDTH="))).enumerate();
    // Too large counts as less than any that isn't, and less the larger it is.
    let rank = |(h, rate): (u64, u64)| if h > 1080 { (0, u64::MAX - h, rate) } else { (1, h, rate) };
    sizes.max_by_key(|(n, s)| (rank(*s), std::cmp::Reverse(*n))).map(|(n, _)| n)
}

/// A loopback server that ffmpeg reads channels from.
#[derive(Default)]
pub struct Lives {
    server: OnceCell<(SocketAddr, httpserve::Server)>,
    all: Shared,
}

type Shared = Arc<Mutex<HashMap<String, Weak<Live>>>>;

impl Lives {
    /// The address ffmpeg reads `live` from, for as long as that's kept.
    pub async fn url(&self, live: &Arc<Live>) -> Result<String> {
        let start = async || {
            let listener = TcpListener::bind("127.0.0.1:0").await.context("starting the TV relay")?;
            let addr = listener.local_addr()?;
            let app = Router::new().route("/{token}/{name}", get(read)).with_state(self.all.clone());
            anyhow::Ok((addr, httpserve::Server::start(listener, None, app)))
        };
        let (addr, _) = self.server.get_or_try_init(start).await?;
        let token = random_token();
        let mut all = self.all.lock().unwrap();
        all.retain(|_, l| l.strong_count() > 0);
        all.insert(token.clone(), Arc::downgrade(live));
        Ok(format!("http://{addr}/{token}/{MAIN}"))
    }
}

async fn read(State(all): State<Shared>, Path((token, name)): Path<(String, String)>, method: Method, headers: HeaderMap) -> Response {
    let live = all.lock().unwrap().get(&token).and_then(Weak::upgrade);
    let Some(live) = live else { return text(StatusCode::NOT_FOUND, "not found") };
    // ffmpeg starts every request with "bytes=0-", which some channels
    // answer with an error.
    let mut headers = headers;
    if headers.get(header::RANGE).is_some_and(|r| r == "bytes=0-") {
        headers.remove(header::RANGE);
    }
    live.serve(&name, true, &method, &headers).await
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::testutil::{Reply, serve};

    const MASTER: &str = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"/s/hi.m3u8?k=secret\"\n\
        #EXT-X-STREAM-INF:BANDWIDTH=500000,RESOLUTION=640x360,AUDIO=\"a\"\nlow.m3u8\n\
        #EXT-X-STREAM-INF:BANDWIDTH=9000000,RESOLUTION=3840x2160\nhuge.m3u8\n\
        #EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=1920x1080,CODECS=\"avc1.640028,mp4a.40.2\"\nmid/full.m3u8\n\
        #EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1,URI=\"i.m3u8\"\n";

    #[tokio::test(flavor = "multi_thread")]
    async fn a_playlist_leads_only_to_what_it_names() {
        let srv = serve(|r| {
            assert_eq!(r.header("user-agent"), "TV/1");
            match r.path.as_str() {
                "/s/main" => Reply::ok(MASTER),
                "/s/mid/full.m3u8" => Reply::ok(
                    "#EXTM3U\r\n#EXT-X-TARGETDURATION:4\r\n#EXT-X-KEY:METHOD=AES-128,URI=\"k?x=1\",IV=0x1\r\n#EXTINF:4,\r\nfile:///etc/passwd\r\n#EXTINF:4,\r\nseg.php?n=1\r\n",
                ),
                "/s/mid/seg.php" => Reply::file(&r, &"0123456789".into()),
                "/s/mid/k" => Reply::ok("sixteen bytes...").with("Content-Type", "text/plain"),
                _ => Reply::status(404),
            }
        })
        .await;
        let live = Live::new(&srv.url("/s/main"), &["User-Agent: TV/1".into(), "bad".into()]).unwrap();
        let lives = Lives::default();
        let main = lives.url(&live).await.unwrap();
        let get = async |name: &str| {
            let r = reqwest::Client::new().get(main.replace(MAIN, name)).header("range", "bytes=0-").send().await.unwrap();
            (r.status().as_u16(), r.text().await.unwrap())
        };
        let (_, list) = get(MAIN).await;
        assert!(!list.contains("secret") && !list.contains("low") && list.lines().count() == 4, "only one picture: {list}");
        assert!(list.contains("URI=\"part-1.m3u8\"") && list.contains("1920x1080"), "{list}");
        let (_, list) = get(list.lines().last().unwrap()).await;
        assert!(list.contains("IV=0x1") && !list.contains("passwd") && !list.contains("seg"), "{list}");
        let key = list.split("URI=\"").nth(1).unwrap().split('"').next().unwrap();
        assert_eq!((get(key).await.1.as_str(), get(list.lines().last().unwrap()).await.1.as_str()), ("sixteen bytes...", "0123456789"));
        for no in ["part-99.ts", "part-x", "other", "part-"] {
            assert_eq!(get(no).await.0, 404, "{no}");
        }
        // A browser gets to choose the size itself.
        let all = live.serve(MAIN, false, &Method::GET, &HeaderMap::new()).await;
        assert_eq!(all.headers()["content-type"], HLS);
        let all = axum::body::to_bytes(all.into_body(), 1 << 20).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&all).matches("STREAM-INF").count(), 4);
        drop(live);
        assert_eq!(get(MAIN).await.0, 404, "nobody plays it any more");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_that_breaks_off_goes_on() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (l, n) = (TcpListener::bind("127.0.0.1:0").await.unwrap(), Arc::new(AtomicUsize::new(0)));
        let (url, asked) = (format!("http://{}/ts", l.local_addr().unwrap()), n.clone());
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let n = asked.fetch_add(1, Ordering::SeqCst);
                let _ = c.read(&mut [0; 4096]).await;
                let body =
                    ["Gone", "#EXTM3U", "Gand on"].get(n).map_or("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into(), |b| {
                        format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{b}")
                    });
                let _ = c.write_all(body.as_bytes()).await;
            }
        });
        let live = Live::new(&url, &[]).unwrap();
        let mut body = live.serve(MAIN, true, &Method::GET, &HeaderMap::new()).await.into_body().into_data_stream();
        let mut got = String::new();
        while got.len() < 11 {
            got += std::str::from_utf8(&futures_util::StreamExt::next(&mut body).await.unwrap().unwrap()).unwrap();
        }
        assert_eq!((got.as_str(), n.load(Ordering::SeqCst)), ("GoneGand on", 3));
    }

    #[test]
    fn old_addresses_are_forgotten() {
        let mut p = Parts::default();
        let first = p.name("http://a/main");
        for i in 0..MAX_PARTS * 3 {
            p.name(&format!("http://a/{i}"));
            assert_eq!(p.url(first).as_deref(), Some("http://a/main"), "still in use");
        }
        assert!(p.all.len() <= MAX_PARTS && p.all.len() == p.by_url.len());
        assert_eq!((p.url(2), p.name("http://a/main")), (None, first));
    }

    #[test]
    fn the_best_picture() {
        assert_eq!((best(MASTER), best("#EXTM3U\nseg.ts")), (Some(2), None));
        assert_eq!(best("#EXT-X-STREAM-INF:BANDWIDTH=1\na\n#EXT-X-STREAM-INF:BANDWIDTH=3\nb\n"), Some(1));
        assert_eq!(best("#EXT-X-STREAM-INF:RESOLUTION=1x4320\na\n#EXT-X-STREAM-INF:RESOLUTION=1x2160\nb\n"), Some(1));
    }
}
