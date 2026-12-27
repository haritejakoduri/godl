//! A job's extra request headers and cookies.txt cookies.
//!
//! Cookies are matched against each request's URL rather than put in a
//! fixed header, so a whole-browser export only ever sends a site its own.

use std::{fs, path::Path};

use anyhow::{Context, Result, bail};
use reqwest::header::{COOKIE, HeaderMap, HeaderName, HeaderValue, RANGE};
use url::Url;

#[derive(Debug, Default)]
pub struct HeaderSet {
    headers: Vec<(HeaderName, HeaderValue)>,
    cookies: Vec<Cookie>,
}

#[derive(Debug)]
struct Cookie {
    /// Without a leading dot.
    domain: String,
    subdomains: bool,
    path: String,
    secure: bool,
    /// Unix seconds, 0 for a session cookie.
    expires: i64,
    name: String,
    value: String,
}

impl HeaderSet {
    /// Parses "Name: value" lines and, if set, a Netscape cookies file.
    pub fn build(headers: &[String], cookies_file: &str) -> Result<Self> {
        let mut set = Self::default();
        for h in headers {
            let (name, value) = parse_header(h)?;
            set.headers.push((
                HeaderName::try_from(name.as_str()).with_context(|| format!("invalid header {h:?}"))?,
                HeaderValue::from_bytes(value.as_bytes()).with_context(|| format!("invalid header {h:?}"))?,
            ));
        }
        if !cookies_file.is_empty() {
            set.cookies = load_cookies(Path::new(cookies_file))?;
        }
        Ok(set)
    }

    /// Adds the headers and matching cookies for a request to `url`,
    /// replacing any already set. Credentials (Cookie, Authorization) are
    /// left out when `trusted` is false: a redirect that left the original
    /// domain. Range is the downloader's own.
    pub fn apply(&self, map: &mut HeaderMap, url: &Url, trusted: bool) {
        for (name, _) in &self.headers {
            map.remove(name);
        }
        for (name, value) in &self.headers {
            let credential = ["cookie", "authorization", "www-authenticate", "host"].contains(&name.as_str());
            if *name == RANGE || (credential && !trusted) {
                continue;
            }
            map.append(name, value.clone());
        }
        let mut pairs = self.cookies_for(url, chrono::Utc::now().timestamp());
        if pairs.is_empty() {
            return;
        }
        if let Some(existing) = map.get(COOKIE).and_then(|v| v.to_str().ok()) {
            pairs.insert(0, existing.to_string());
        }
        if let Ok(v) = HeaderValue::from_bytes(pairs.join("; ").as_bytes()) {
            map.insert(COOKIE, v);
        }
    }

    fn cookies_for(&self, url: &Url, now: i64) -> Vec<String> {
        let host = url.host_str().unwrap_or_default().to_lowercase();
        self.cookies
            .iter()
            .filter(|c| c.expires == 0 || c.expires >= now)
            .filter(|c| !c.secure || url.scheme() == "https")
            .filter(|c| host == c.domain || (c.subdomains && host.ends_with(&format!(".{}", c.domain))))
            .filter(|c| path_matches(url.path(), &c.path))
            .map(|c| format!("{}={}", c.name, c.value))
            .collect()
    }
}

/// Splits a curl-style "Name: value" header, with the name in canonical
/// (Title-Case) form.
pub fn parse_header(h: &str) -> Result<(String, String)> {
    let Some((name, value)) = h.split_once(':') else {
        bail!("invalid header {h:?}: expected \"Name: value\"");
    };
    let name = name.trim();
    if name.is_empty() || name.contains([' ', '\t', '\r', '\n']) {
        bail!("invalid header {h:?}: expected \"Name: value\"");
    }
    if value.contains(['\r', '\n']) {
        bail!("invalid header {h:?}: value contains a line break");
    }
    let canonical = name
        .split('-')
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or(String::new(), |f| f.to_ascii_uppercase().to_string() + &c.as_str().to_ascii_lowercase())
        })
        .collect::<Vec<_>>()
        .join("-");
    Ok((canonical, value.trim().to_string()))
}

/// RFC 6265's path-match.
fn path_matches(req: &str, cookie: &str) -> bool {
    if cookie.is_empty() || cookie == "/" || req == cookie {
        return true;
    }
    req.strip_prefix(cookie).is_some_and(|rest| cookie.ends_with('/') || rest.starts_with('/'))
}

/// Reads the Netscape cookies.txt format: seven tab-separated fields,
/// with "#HttpOnly_" marking a cookie rather than a comment.
fn load_cookies(path: &Path) -> Result<Vec<Cookie>> {
    let text = fs::read(path).with_context(|| format!("reading cookies file {}", path.display()))?;
    let text = String::from_utf8_lossy(&text);
    let mut out = vec![];
    for (i, line) in text.lines().enumerate() {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.splitn(7, '\t').collect();
        let [domain, sub, path_field, secure, expires, name, value] = f[..] else {
            bail!("cookies file {} line {}: expected 7 tab-separated fields (Netscape cookies.txt format)", path.display(), i + 1);
        };
        let domain = domain.trim().to_lowercase();
        out.push(Cookie {
            subdomains: sub.eq_ignore_ascii_case("true") || domain.starts_with('.'),
            domain: domain.trim_start_matches('.').to_string(),
            path: path_field.into(),
            secure: secure.eq_ignore_ascii_case("true"),
            // Some exporters write fractional seconds.
            expires: expires.trim().parse::<f64>().map_or(0, |v| v as i64),
            name: name.into(),
            value: value.into(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headers() {
        assert_eq!(parse_header("x-api-key:  a:b ").unwrap(), ("X-Api-Key".into(), "a:b".into()));
        for bad in ["nocolon", ": v", "a b: c", "A: b\r\nC: d"] {
            assert!(parse_header(bad).is_err(), "{bad:?}");
        }
    }

    fn cookie_header(set: &HeaderSet, url: &str) -> String {
        let mut m = HeaderMap::new();
        set.apply(&mut m, &url.parse().unwrap(), true);
        m.get(COOKIE).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default()
    }

    #[test]
    fn cookies_go_only_where_they_belong() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("c.txt");
        fs::write(
            &f,
            "# Netscape HTTP Cookie File\n\n\
             .example.com\tTRUE\t/\tFALSE\t0\ta\t1\r\n\
             #HttpOnly_example.com\tFALSE\t/dir\tFALSE\t0\tb\t2\n\
             example.com\tFALSE\t/\tTRUE\t0\tsec\t3\n\
             example.com\tFALSE\t/\tFALSE\t1000\told\t4\n\
             other.com\tTRUE\t/\tFALSE\t0\to\t5\n",
        )
        .unwrap();
        let s = HeaderSet::build(&["Cookie: x=y".into()], f.to_str().unwrap()).unwrap();
        assert_eq!(cookie_header(&s, "http://example.com/"), "x=y; a=1");
        assert_eq!(cookie_header(&s, "https://example.com/dir/f"), "x=y; a=1; b=2; sec=3");
        assert_eq!(cookie_header(&s, "http://example.com/directory"), "x=y; a=1");
        assert_eq!(cookie_header(&s, "http://sub.example.com/dir/"), "x=y; a=1");
        assert_eq!(cookie_header(&s, "http://notexample.com/"), "x=y");
    }

    #[test]
    fn untrusted_hop_gets_no_credentials_and_range_is_ours() {
        let s = HeaderSet::build(&["Authorization: secret".into(), "X-A: 1".into(), "Range: bytes=0-1".into()], "").unwrap();
        let u: Url = "http://evil/".parse().unwrap();
        let mut m = HeaderMap::new();
        m.insert(RANGE, HeaderValue::from_static("bytes=5-"));
        s.apply(&mut m, &u, false);
        assert!(m.get("authorization").is_none());
        assert_eq!(m["x-a"], "1");
        s.apply(&mut m, &u, true);
        assert_eq!(m["authorization"], "secret");
    }

    #[test]
    fn malformed_cookie_files_are_reported() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("c.txt");
        fs::write(&f, "{\"json\": true}\n").unwrap();
        let e = HeaderSet::build(&[], f.to_str().unwrap()).unwrap_err();
        assert!(e.to_string().contains("line 1"), "{e}");
        assert!(HeaderSet::build(&[], "/no/such/file").is_err());
    }
}
