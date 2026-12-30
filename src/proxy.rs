//! The proxy that everything to and from the internet goes through, if the
//! user has set one: for all of it, or for some sites. What's at home never
//! does.
//!
//! Its password is only ever handed to what connects to it. No message here
//! may hold its address.

use std::sync::{Arc, RwLock};

use anyhow::{Result, anyhow, bail};
use url::Url;

use crate::httpx;

#[derive(Clone, Debug, PartialEq)]
pub struct Proxy {
    url: Url,
    /// Only for these and what's below them; all if there are none.
    sites: Vec<String>,
}

/// Where some sites keep what they show, which has to come the same way.
const BELONG: &[(&str, &[&str])] = &[
    ("youtube.com", &["youtu.be", "googlevideo.com", "ytimg.com", "youtube-nocookie.com", "ggpht.com"]),
    ("instagram.com", &["cdninstagram.com", "fbcdn.net"]),
    ("facebook.com", &["fb.watch", "fbcdn.net"]),
    ("x.com", &["twitter.com", "twimg.com", "t.co"]),
    ("twitter.com", &["x.com", "twimg.com", "t.co"]),
    ("vimeo.com", &["vimeocdn.com"]),
    ("reddit.com", &["redd.it", "redditmedia.com"]),
    ("tiktok.com", &["tiktokcdn.com", "tiktokv.com"]),
    ("twitch.tv", &["ttvnw.net", "jtvnw.net"]),
];

/// Reads what the user typed: "user:password@host:port", with or without
/// what kind it is in front.
fn read(proxy: &str) -> Result<Url> {
    let typed = proxy.trim();
    let whole = if typed.contains("://") { typed.to_string() } else { format!("http://{typed}") };
    let url = Url::parse(&whole).ok().filter(|u| u.host_str().is_some_and(|h| !h.is_empty()));
    let url = url.ok_or_else(|| anyhow!("a proxy looks like socks5://name:password@host:1080"))?;
    if !matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h") {
        bail!("godl can use proxies that begin with http://, https://, socks5:// or socks5h://");
    }
    if !matches!(url.path(), "" | "/") || url.query().is_some() {
        bail!("a proxy has a host and a port, and nothing after that");
    }
    Ok(url)
}

/// What the page shows of one: where it is, and not the login.
pub fn shown(proxy: &str) -> String {
    let Ok(mut u) = read(proxy) else { return String::new() };
    let _ = (u.set_username(""), u.set_password(None));
    String::from(u).trim_end_matches('/').into()
}

/// The names in a list of sites, one a line or with commas, links included.
fn hosts(sites: &str) -> Vec<String> {
    let mut all: Vec<String> = vec![];
    for s in sites.split([',', ';', ' ', '\n', '\r', '\t']).map(str::trim).filter(|s| !s.is_empty()) {
        let link = if s.contains("://") { s.to_string() } else { format!("http://{}", s.trim_start_matches("*.").trim_start_matches('.')) };
        let Some(host) = Url::parse(&link).ok().and_then(|u| u.host_str().map(str::to_string)) else { continue };
        let host = host.strip_prefix("www.").map_or(host.clone(), Into::into);
        let more = BELONG.iter().find(|(s, _)| *s == host).map_or(&[][..], |(_, m)| m);
        for h in std::iter::once(host.as_str()).chain(more.iter().copied()) {
            if !all.iter().any(|a| a == h) {
                all.push(h.into());
            }
        }
    }
    all
}

impl Proxy {
    /// `None` if there's none.
    pub fn new(proxy: &str, sites: &str) -> Result<Option<Self>> {
        if proxy.trim().is_empty() {
            return Ok(None);
        }
        let named = hosts(sites);
        if named.is_empty() && !sites.trim().is_empty() {
            bail!("the sites for the proxy look like example.com, one a line");
        }
        Ok(Some(Self { url: read(proxy)?, sites: named }))
    }

    /// What `url` is reached through, if not directly.
    pub fn of(&self, url: &Url) -> Option<&Url> {
        let host = url.host_str()?.trim_end_matches('.');
        let named = |s: &String| host == s || host.strip_suffix(s.as_str()).is_some_and(|sub| sub.ends_with('.'));
        (!httpx::at_home(url) && host != "localhost" && (self.sites.is_empty() || self.sites.iter().any(named))).then_some(&self.url)
    }

    fn is_socks(&self) -> bool {
        self.url.scheme().starts_with("socks")
    }

    /// A page to try it with: of the first site it's for, if it's for some.
    pub fn somewhere(&self, usual: &str) -> String {
        self.sites.first().map_or(usual.into(), |s| format!("https://{s}/"))
    }

    pub fn host(&self) -> &str {
        self.url.host_str().unwrap_or_default()
    }
}

/// How torrents reach their peers.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Peers {
    #[default]
    Direct,
    /// Through this SOCKS5 proxy alone.
    Through(String),
    /// Not at all: everything is to go through a proxy that can't do it.
    No,
}

pub const NO_PEERS: &str = "torrents only go through a SOCKS5 proxy, and the one in the settings isn’t";

impl Peers {
    /// Peers aren't sites: a proxy for some of those isn't for them.
    pub fn by(proxy: Option<&Proxy>) -> Self {
        match proxy {
            Some(p) if p.sites.is_empty() && p.is_socks() => {
                let mut url = p.url.clone();
                if url.port().is_none() {
                    let _ = url.set_port(Some(1080));
                }
                Self::Through(url.into())
            }
            Some(p) if p.sites.is_empty() => Self::No,
            _ => Self::Direct,
        }
    }
}

/// `None` until the daemon has said.
static NOW: RwLock<Option<Option<Arc<Proxy>>>> = RwLock::new(None);

/// What new connections go by from now on.
pub fn set(proxy: Option<Proxy>) {
    *NOW.write().unwrap() = Some(proxy.map(Arc::new));
}

pub fn current() -> Option<Arc<Proxy>> {
    if let Some(p) = &*NOW.read().unwrap() {
        return p.clone();
    }
    // A command, which goes by what's saved.
    let saved = if cfg!(test) { None } else { saved() };
    set(saved);
    NOW.read().unwrap().clone().flatten()
}

fn saved() -> Option<Proxy> {
    let db = crate::paths::db_path().ok().filter(|p| p.exists())?;
    let s = crate::store::Store::open(&db).ok()?.settings().ok()?;
    Proxy::new(&s.proxy, &s.proxy_sites).ok()?
}

/// What a tool is told of it: through its surroundings, where unlike in its
/// arguments nobody else on this computer can read the password. All it
/// fetches goes the way the first link among its arguments does.
fn surroundings<'a>(p: &Proxy, args: impl Iterator<Item = &'a str>) -> Vec<(&'static str, String)> {
    let Some(proxy) = link_in(args).and_then(|u| p.of(&u).cloned()) else { return vec![] };
    let proxy = String::from(proxy);
    let mut all: Vec<_> = ["http_proxy", "https_proxy", "all_proxy"].map(|k| (k, proxy.trim_end_matches('/').to_string())).into();
    if cfg!(not(windows)) {
        let same = |k| (k, proxy.trim_end_matches('/').to_string());
        all.extend(["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"].map(same));
        all.push(("NO_PROXY", AT_HOME.into()));
    }
    all.push(("no_proxy", AT_HOME.into()));
    all
}

const AT_HOME: &str = "localhost,127.0.0.1,::1";

fn link_in<'a>(mut args: impl Iterator<Item = &'a str>) -> Option<Url> {
    args.find_map(|a| Url::parse(a).ok().filter(|u| matches!(u.scheme(), "http" | "https") && !httpx::at_home(u)))
}

/// Has a tool that's about to start go through the proxy, if what it's to
/// fetch does.
pub fn lend(cmd: &mut std::process::Command) {
    let Some(p) = current() else { return };
    let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    cmd.envs(surroundings(&p, args.iter().map(String::as_str)));
}

/// Whether what's at `url` goes through one that ffmpeg can't use, which
/// would go around it.
pub fn beyond_ffmpeg(url: &str) -> bool {
    let Some(p) = current() else { return false };
    Url::parse(url).is_ok_and(|u| p.of(&u).is_some_and(|p| p.scheme() != "http"))
}

/// Refuses to have ffmpeg fetch what it would fetch around the proxy.
pub fn mind_ffmpeg(args: &[String]) -> Result<()> {
    if args.iter().any(|a| a.starts_with("http") && beyond_ffmpeg(a)) {
        bail!("this can’t be played through the proxy in the settings; download it instead");
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn proxy(p: &str, sites: &str) -> Proxy {
        Proxy::new(p, sites).unwrap().unwrap()
    }

    fn goes(p: &Proxy, url: &str) -> bool {
        p.of(&Url::parse(url).unwrap()).is_some()
    }

    #[test]
    fn for_all_but_what_is_at_home() {
        let p = proxy("socks5h://me:secret@proxy.example:1080", " ");
        for url in ["https://example.com/a", "http://9.9.9.9/", "https://sub.example.co.uk"] {
            assert!(goes(&p, url), "{url}");
        }
        for url in [
            "http://127.0.0.1:1/",
            "http://192.168.1.9/tv",
            "http://nas/",
            "http://nas.local/",
            "http://localhost/",
            "http://[::1]/",
            "http://100.100.1.2/",
        ] {
            assert!(!goes(&p, url), "{url}");
        }
    }

    #[test]
    fn for_some_sites() {
        let p = proxy("10.0.0.2:3128", "https://www.example.com/x, *.other.org\nyoutube.com");
        assert_eq!(p.of(&Url::parse("https://example.com/").unwrap()).unwrap().as_str(), "http://10.0.0.2:3128/");
        for url in ["https://a.b.example.com/", "http://other.org", "https://rr1.googlevideo.com/x", "https://youtu.be/x"] {
            assert!(goes(&p, url), "{url}");
        }
        for url in ["https://notexample.com/", "https://example.com.evil.net/", "https://elsewhere.net/"] {
            assert!(!goes(&p, url), "{url}");
        }
    }

    /// Whatever is wrong with one, it isn't said along with it.
    #[test]
    fn what_isnt_one() {
        assert_eq!(Proxy::new("  ", "example.com").unwrap(), None);
        assert_eq!((shown("socks5://me:secret@host:1080").as_str(), shown("").as_str()), ("socks5://host:1080", ""));
        for p in
            ["ftp://me:secret@host", "socks4://me:secret@host:1", "http://", "http://me:secret@host:99999", "http://me:secret@host/path"]
        {
            let e = Proxy::new(p, "").unwrap_err().to_string();
            assert!(!e.contains("secret"), "{e}");
        }
        assert!(Proxy::new("host:1", ", ;").is_err());
    }

    #[test]
    fn torrents_only_through_socks() {
        let by = |p: &str, sites: &str| Peers::by(Proxy::new(p, sites).unwrap().as_ref());
        assert_eq!(by("", ""), Peers::Direct);
        assert_eq!(by("http://host:1", "example.com"), Peers::Direct);
        assert_eq!(by("http://host:1", ""), Peers::No);
        assert_eq!(by("socks5://a:b@host", ""), Peers::Through("socks5://a:b@host:1080".into()));
    }

    #[test]
    fn tools_are_told_around_their_arguments() {
        let p = proxy("socks5://me:secret@proxy.example:1080", "example.com");
        let env = surroundings(&p, ["-J", "https://example.com/v"].into_iter());
        assert!(env.contains(&("https_proxy", "socks5://me:secret@proxy.example:1080".into())), "{env:?}");
        assert!(env.iter().any(|(k, v)| *k == "no_proxy" && v.contains("127.0.0.1")));
        for link in ["https://elsewhere.net/v", "http://127.0.0.1:5/relay", "/films/a.mkv"] {
            assert_eq!(surroundings(&p, ["-i", link].into_iter()), [], "{link}");
        }
    }
}
