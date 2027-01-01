//! A client for TorBox (torbox.app), a paid service that downloads a
//! torrent on its servers and hands back plain HTTPS links to its files.

use std::{fmt, path::Path};

use anyhow::{Context, Result, anyhow, bail};
use reqwest::{Client as Http, Method, RequestBuilder, StatusCode, multipart};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{httpx, store::nullable};

/// `GODL_TORBOX_URL` points a whole godl process at a stand-in.
fn base_url() -> String {
    match std::env::var("GODL_TORBOX_URL") {
        Ok(u) if !u.is_empty() => u.trim_end_matches('/').to_string(),
        _ => "https://api.torbox.app/v1/api".into(),
    }
}

/// Calls TorBox with one account's API key.
#[derive(Clone)]
pub struct Client {
    key: String,
    base: String,
    http: Http,
}

/// One torrent in the account.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Torrent {
    #[serde(deserialize_with = "nullable")]
    pub id: i64,
    #[serde(deserialize_with = "nullable")]
    pub hash: String,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    #[serde(deserialize_with = "nullable")]
    pub download_state: String,
    /// 0..1
    #[serde(deserialize_with = "nullable")]
    pub progress: f64,
    #[serde(deserialize_with = "nullable")]
    pub download_speed: f64,
    /// Seconds left, as TorBox reckons.
    #[serde(deserialize_with = "nullable")]
    pub eta: f64,
    #[serde(deserialize_with = "nullable")]
    pub size: f64,
    #[serde(deserialize_with = "nullable")]
    pub seeds: i64,
    /// It takes up one of the plan's slots.
    #[serde(deserialize_with = "nullable")]
    pub active: bool,
    /// TorBox has the whole torrent.
    #[serde(deserialize_with = "nullable")]
    pub download_finished: bool,
    /// Its files can be fetched; shortly after `download_finished`.
    #[serde(deserialize_with = "nullable")]
    pub download_present: bool,
    #[serde(deserialize_with = "nullable")]
    pub files: Vec<File>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct File {
    #[serde(deserialize_with = "nullable")]
    pub id: i64,
    /// The path including the torrent's own folder.
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    #[serde(deserialize_with = "nullable")]
    pub short_name: String,
    #[serde(deserialize_with = "nullable")]
    pub size: i64,
}

impl Torrent {
    /// TorBox gave up on it.
    pub fn failed(&self) -> bool {
        let s = self.download_state.to_lowercase();
        s.contains("error") || s.contains("failed") || s == "missingfiles"
    }

    pub fn ready(&self) -> bool {
        self.download_finished && self.download_present
    }

    /// In bytes, 0 as long as nobody knows.
    pub fn whole_size(&self) -> i64 {
        let files: i64 = self.files.iter().map(|f| f.size).sum();
        if files > 0 { files } else { self.size.max(0.0) as i64 }
    }
}

/// TorBox refusing a request, with its own explanation.
#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub detail: String,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let status = StatusCode::from_u16(self.status).ok().and_then(|s| s.canonical_reason()).unwrap_or("request failed");
        let msg = [self.detail.as_str(), &self.code, status].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
        write!(f, "TorBox: {msg}")
    }
}

impl std::error::Error for ApiError {}

/// Whether `e` is TorBox rejecting the API key.
pub fn unauthorized(e: &anyhow::Error) -> bool {
    e.downcast_ref::<ApiError>()
        .is_some_and(|e| matches!(e.status, 401 | 403) || ["AUTH_ERROR", "BAD_TOKEN", "NO_AUTH"].contains(&e.code.as_str()))
}

/// How every answer is wrapped.
#[derive(Deserialize)]
#[serde(default)]
#[derive(Default)]
struct Envelope {
    #[serde(deserialize_with = "nullable")]
    success: bool,
    error: Value,
    #[serde(deserialize_with = "nullable")]
    detail: String,
    data: Value,
}

/// What adding a torrent gives back. The ID is 0 if TorBox queued it,
/// every slot of the plan being in use; it's listed under the same hash
/// once a slot frees.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Created {
    #[serde(deserialize_with = "nullable")]
    pub torrent_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub hash: String,
    /// Its ID in the queue, if that's where it went.
    #[serde(deserialize_with = "nullable")]
    pub queued_id: i64,
}

/// A torrent that waits for a slot.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Queued {
    #[serde(deserialize_with = "nullable")]
    pub id: i64,
    #[serde(deserialize_with = "nullable")]
    pub hash: String,
}

/// As many as TorBox lists at once.
const LISTED: usize = 1000;

impl Client {
    pub fn new(key: &str) -> Result<Self> {
        Ok(Self { key: key.trim().into(), base: base_url(), http: httpx::client(httpx::METADATA_TIMEOUT)? })
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http.request(method, format!("{}{path}", self.base))
    }

    /// `None` when the answer carries no data.
    async fn call<T: DeserializeOwned>(&self, req: RequestBuilder) -> Result<Option<T>> {
        // Without the URL: requestdl's carries the API key, which must not
        // end up in a job's error message.
        let net = |e: reqwest::Error| httpx::plain(e).context("TorBox");
        let resp = req.bearer_auth(&self.key).header("Accept", "application/json").send().await.map_err(net)?;
        let status = resp.status();
        let refused = !status.is_success() && !status.is_redirection();
        let body = resp.bytes().await.map_err(net)?;
        let Ok(env) = serde_json::from_slice::<Envelope>(&body) else {
            if refused {
                return Err(ApiError { status: status.as_u16(), code: String::new(), detail: String::new() }.into());
            }
            bail!("TorBox: unexpected answer ({})", httpx::status_text(status));
        };
        if refused || !env.success {
            let code = env.error.as_str().unwrap_or_default().to_string();
            return Err(ApiError { status: status.as_u16(), code, detail: env.detail }.into());
        }
        serde_json::from_value(env.data).context("TorBox: reading its answer")
    }

    /// Adds a magnet link or local .torrent file. One that's already in
    /// the account comes back with its existing ID.
    pub async fn add(&self, source: &str) -> Result<Created> {
        let form = multipart::Form::new();
        let form = if source.starts_with("magnet:") {
            form.text("magnet", source.to_string())
        } else {
            let data = tokio::fs::read(source).await.with_context(|| format!("reading {source}"))?;
            let name = Path::new(source).file_name().unwrap_or_default().to_string_lossy().into_owned();
            // Without its type, "Torrent file is not valid".
            form.part("file", multipart::Part::bytes(data).file_name(name).mime_str("application/x-bittorrent")?)
        };
        // seed=3: never on godl's behalf. allow_zip=false: every file
        // stays individually linkable.
        let form = form.text("seed", "3").text("allow_zip", "false");
        Ok(self.call(self.request(Method::POST, "/torrents/createtorrent").multipart(form)).await?.unwrap_or_default())
    }

    /// One torrent's state, bypassing TorBox's cache so progress is live.
    pub async fn torrent(&self, id: i64) -> Result<Torrent> {
        let q = [("id", id.to_string()), ("bypass_cache", "true".into())];
        match self.call(self.request(Method::GET, "/torrents/mylist").query(&q)).await? {
            Some(Torrent { id: 0, .. }) | None => {
                Err(ApiError { status: 404, code: String::new(), detail: "that torrent is no longer in your TorBox account".into() }.into())
            }
            Some(t) => Ok(t),
        }
    }

    async fn list<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        Ok(self.call(self.request(Method::GET, path)).await?.unwrap_or_default())
    }

    /// How a queued torrent is found once it starts.
    pub async fn find_by_hash(&self, hash: &str) -> Result<Option<Torrent>> {
        let list: Vec<Torrent> = self.list("/torrents/mylist?bypass_cache=true").await?;
        Ok(list.into_iter().find(|t| t.hash.eq_ignore_ascii_case(hash)))
    }

    /// Every torrent in the account, those waiting for a slot aside.
    pub async fn torrents(&self) -> Result<Vec<Torrent>> {
        whole(self.list("/torrents/mylist?bypass_cache=true").await?)
    }

    /// Those waiting for a slot.
    pub async fn queued(&self) -> Result<Vec<Queued>> {
        whole(self.list("/queued/getqueued?type=torrent&bypass_cache=true").await?)
    }

    /// A direct link to one file, good for a few hours and any number of
    /// ranged requests.
    pub async fn link(&self, torrent_id: i64, file_id: i64) -> Result<String> {
        let q = [("token", self.key.clone()), ("torrent_id", torrent_id.to_string()), ("file_id", file_id.to_string())];
        let link: Option<String> = self.call(self.request(Method::GET, "/torrents/requestdl").query(&q)).await?;
        link.filter(|l| l.starts_with("https://") || l.starts_with("http://"))
            .ok_or_else(|| anyhow!("TorBox: no download link for that file"))
    }

    /// Removes a torrent and its files from the account.
    pub async fn delete(&self, id: i64) -> Result<()> {
        let body = serde_json::json!({"torrent_id": id, "operation": "delete"});
        self.call::<Value>(self.request(Method::POST, "/torrents/controltorrent").json(&body)).await?;
        Ok(())
    }

    /// The same for one that waits for a slot.
    pub async fn delete_queued(&self, id: i64) -> Result<()> {
        let body = serde_json::json!({"queued_id": id, "operation": "delete"});
        self.call::<Value>(self.request(Method::POST, "/queued/controlqueued").json(&body)).await?;
        Ok(())
    }

    /// Whether TorBox already has a torrent, so adding it is instant.
    pub async fn cached(&self, hash: &str) -> Result<bool> {
        let q = [("hash", hash), ("format", "object")];
        let data: Option<Value> = self.call(self.request(Method::GET, "/torrents/checkcached").query(&q)).await?;
        Ok(data.as_ref().and_then(Value::as_object).is_some_and(|m| m.keys().any(|k| k.eq_ignore_ascii_case(hash))))
    }

    /// Checks the key, returning the email address it belongs to.
    pub async fn me(&self) -> Result<String> {
        let user: Option<Value> = self.call(self.request(Method::GET, "/user/me")).await?;
        Ok(user.and_then(|u| Some(u.get("email")?.as_str()?.to_string())).unwrap_or_default())
    }

    #[cfg(test)]
    pub fn at(key: &str, base: &str) -> Self {
        Self { base: base.into(), ..Self::new(key).unwrap() }
    }
}

/// A list, if nothing can be missing from it.
fn whole<T>(list: Vec<T>) -> Result<Vec<T>> {
    if list.len() >= LISTED {
        bail!("TorBox: too many torrents to list");
    }
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, serve};

    #[tokio::test]
    async fn errors_carry_torboxs_own_explanation() {
        let srv = serve(|r| {
            assert_eq!(r.header("authorization"), "Bearer key-1", "the key is trimmed");
            Reply::status(403).body(r#"{"success":false,"error":"BAD_TOKEN","detail":"Your API token is invalid."}"#)
        })
        .await;
        let e = Client::at(" key-1 \n", &srv.url("")).me().await.unwrap_err();
        assert!(unauthorized(&e));
        assert_eq!(e.to_string(), "TorBox: Your API token is invalid.");
    }

    #[tokio::test]
    async fn links_torrents_and_cache_checks() {
        let srv = serve(|r| {
            Reply::ok(match r.path.as_str() {
                "/torrents/requestdl" => {
                    assert!(!r.query.contains("redirect"), "a redirect link costs an API call per range request");
                    r#"{"success":true,"data":"https://cdn.example/f?token=x"}"#
                }
                "/torrents/mylist" if r.query.contains("id=8") => r#"{"success":true,"data":null}"#,
                "/torrents/mylist" => {
                    r#"{"success":true,"error":null,"data":{"id":7,"name":"Pack","hash":null,"download_state":"completed",
                    "download_finished":true,"download_present":false,"files":[{"id":0,"name":"Pack/a","size":3}]}}"#
                }
                "/torrents/checkcached" => r#"{"success":true,"data":{"abc":{}}}"#,
                p => panic!("{p}"),
            })
        })
        .await;
        let c = Client::at("k", &srv.url(""));
        assert_eq!(c.link(7, 0).await.unwrap(), "https://cdn.example/f?token=x");
        let t = c.torrent(7).await.unwrap();
        assert!(!t.ready() && !t.failed() && t.files.len() == 1);
        let gone = c.torrent(8).await.unwrap_err();
        assert_eq!(gone.downcast_ref::<ApiError>().unwrap().status, 404);
        assert!(c.cached("ABC").await.unwrap());
        assert!(!c.cached("abd").await.unwrap());
    }

    #[tokio::test]
    async fn a_torrent_file_is_sent_whole_and_says_what_it_is() {
        const TORRENT: &[u8] = b"d4:infod6:pieces4:\xff\0\r\nee";
        let srv = serve(|r| {
            let head = b"name=\"file\"; filename=\"a b.torrent\"\r\nContent-Type: application/x-bittorrent\r\n\r\n";
            let file = [head, TORRENT, b"\r\n--"].concat();
            assert!(r.body.windows(file.len()).any(|w| w == file), "{}", String::from_utf8_lossy(&r.body));
            Reply::ok(r#"{"success":true,"data":{"torrent_id":7,"hash":"abc"}}"#)
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a b.torrent");
        std::fs::write(&path, TORRENT).unwrap();
        let added = Client::at("k", &srv.url("")).add(path.to_str().unwrap()).await.unwrap();
        assert_eq!((added.torrent_id, added.hash.as_str()), (7, "abc"));
    }

    #[tokio::test]
    async fn network_errors_dont_leak_the_key() {
        let e = Client::at("secret-key", "http://127.0.0.1:1").link(1, 2).await.unwrap_err();
        assert!(!format!("{e:?} {e:#}").contains("secret-key"), "{e:?}");
    }
}
