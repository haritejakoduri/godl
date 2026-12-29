//! The other way providers hand out channels: a server with a username and
//! password, which answers in JSON what a playlist would say ("Xtream").

use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::Value;
use url::Url;

use super::m3u::{self, Channel};
use crate::httpx;

const MAX_ANSWER: usize = 100 << 20;

pub struct Login {
    pub server: Url,
    pub username: String,
    pub password: String,
}

/// These servers write a number as a number one day and as text the next.
fn loose<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s,
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => u8::from(b).to_string(),
        _ => String::new(),
    })
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Category {
    #[serde(deserialize_with = "loose")]
    category_id: String,
    #[serde(deserialize_with = "loose")]
    category_name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Stream {
    #[serde(deserialize_with = "loose")]
    name: String,
    #[serde(deserialize_with = "loose")]
    stream_id: String,
    #[serde(deserialize_with = "loose")]
    stream_icon: String,
    #[serde(deserialize_with = "loose")]
    epg_channel_id: String,
    #[serde(deserialize_with = "loose")]
    category_id: String,
}

impl Login {
    pub fn new(server: &str, username: &str, password: &str) -> Result<Self> {
        let server = server.trim();
        let full = if server.contains("://") { server.to_string() } else { format!("http://{server}") };
        let mut server = Url::parse(&full).ok().filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
        let server = server.as_mut().context("the server’s address should look like http://tv.example.com:8080")?;
        // Copied from a longer address, as often as not.
        let path = server.path().trim_end_matches('/').to_string();
        let path = path.strip_suffix("/player_api.php").or(path.strip_suffix("/get.php")).unwrap_or(&path).to_string() + "/";
        server.set_path(&path);
        server.set_query(None);
        server.set_fragment(None);
        if username.trim().is_empty() || password.is_empty() {
            bail!("the username and the password are both needed");
        }
        Ok(Self { server: server.clone(), username: username.trim().into(), password: password.into() })
    }

    fn page(&self, name: &str, action: &str) -> Url {
        let mut u = self.server.join(name).expect("a plain name");
        u.query_pairs_mut().append_pair("username", &self.username).append_pair("password", &self.password);
        if !action.is_empty() {
            u.query_pairs_mut().append_pair("action", action);
        }
        u
    }

    pub fn guide(&self) -> String {
        self.page("xmltv.php", "").into()
    }

    fn channel_url(&self, id: &str) -> String {
        let mut u = self.server.clone();
        u.path_segments_mut().expect("http has a path").pop_if_empty().extend([
            "live",
            &self.username,
            &self.password,
            &format!("{id}.ts"),
        ]);
        u.into()
    }

    async fn ask<T: DeserializeOwned>(&self, client: &httpx::Transfer, action: &str) -> Result<T> {
        let resp = client.send(|c| c.get(self.page("player_api.php", action))).await?;
        if !resp.status().is_success() {
            bail!("the server answered {}", httpx::status_text(resp.status()));
        }
        let body = http_body_util::Limited::new(reqwest::Body::from(resp), MAX_ANSWER);
        let data = http_body_util::BodyExt::collect(body).await.map_err(|_| anyhow::anyhow!("the server stopped halfway"))?.to_bytes();
        let read = move || serde_json::from_slice(&data).ok().context("that isn’t the address of a TV provider’s server");
        crate::disk::wait(read)
    }

    pub async fn channels(&self) -> Result<Vec<Channel>> {
        let client = httpx::Transfer::new(false)?;
        let who: Value = self.ask(&client, "").await?;
        let user = &who["user_info"];
        if user.is_null() {
            bail!("that isn’t the address of a TV provider’s server");
        }
        let auth = &user["auth"];
        if auth == &Value::from(0) || auth == "0" || auth == false {
            bail!("the server doesn’t know that username and password");
        }
        if let Some(status) = user["status"].as_str().filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("active")) {
            let status = status.to_lowercase().chars().take(30).collect::<String>();
            bail!("the server says this account is {status}");
        }
        let groups: Vec<Category> = self.ask(&client, "get_live_categories").await.unwrap_or_default();
        let groups: HashMap<_, _> = groups.into_iter().map(|c| (c.category_id, c.category_name)).collect();
        let streams: Vec<Stream> = self.ask(&client, "get_live_streams").await?;
        let of = |s: Stream| Channel {
            url: self.channel_url(&s.stream_id),
            name: s.name.trim().into(),
            group: groups.get(&s.category_id).map(|g| g.trim().to_string()).unwrap_or_default(),
            logo: s.stream_icon,
            guide_id: s.epg_channel_id,
            headers: vec![],
        };
        let whole = streams.into_iter().filter(|s| !s.stream_id.is_empty() && !s.name.trim().is_empty());
        Ok(whole.map(of).take(m3u::MAX_CHANNELS).collect())
    }
}

/// The guide that goes with a playlist's link, for the many that come from
/// such a server.
pub fn guide_of(link: &str) -> Option<String> {
    let mut u = Url::parse(link).ok()?;
    let get = |k: &str| u.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned());
    let (name, password) = (get("username")?, get("password")?);
    let path = u.path().strip_suffix("get.php")?.to_string() + "xmltv.php";
    u.set_path(&path);
    u.query_pairs_mut().clear().append_pair("username", &name).append_pair("password", &password);
    Some(u.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let l = Login::new(" tv.test:8080/player_api.php?x=1 ", "me ", "p/w d").unwrap();
        assert_eq!(l.guide(), "http://tv.test:8080/xmltv.php?username=me&password=p%2Fw+d");
        assert_eq!(l.channel_url("7"), "http://tv.test:8080/live/me/p%2Fw%20d/7.ts");
        assert_eq!(Login::new("https://tv.test/sub/", "a", "b").unwrap().channel_url("7"), "https://tv.test/sub/live/a/b/7.ts");
        for (s, u, p) in [("ftp://x", "a", "b"), ("", "a", "b"), ("tv.test", "", "b"), ("tv.test", "a", "")] {
            assert!(Login::new(s, u, p).is_err(), "{s} {u} {p}");
        }
        let guide = guide_of("http://tv.test:80/get.php?username=a&password=b&type=m3u_plus&output=ts").unwrap();
        assert_eq!(guide, "http://tv.test/xmltv.php?username=a&password=b");
        assert_eq!(guide_of("http://tv.test/list.m3u"), None);
    }
}
