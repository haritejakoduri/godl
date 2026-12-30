//! Keeping to the proxy in the settings, and trying it out.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, bail};

use super::Daemon;
use crate::{
    proxy::{self, Peers, Proxy},
    store::{Job, JobType, Settings},
};

/// Says nothing but that it's there, and is there to be asked.
const SOMEWHERE: &str = "https://www.gstatic.com/generate_204";
const TRY_FOR: Duration = Duration::from_secs(20);

impl Daemon {
    /// What's connected already stays as it is.
    pub(super) fn use_proxy(&self, s: &Settings) {
        let before = self.settings.read().unwrap();
        // Several daemons run at once in the tests, and share what's set.
        if cfg!(test) && (&before.proxy, &before.proxy_sites) == (&s.proxy, &s.proxy_sites) {
            return;
        }
        let proxy = Proxy::new(&s.proxy, &s.proxy_sites).unwrap_or_else(|e| {
            crate::log!("{e:#}");
            None
        });
        self.torrents.reach_by(Peers::by(proxy.as_ref()));
        proxy::set(proxy);
    }

    /// Whether it's a torrent that would have to go around the proxy.
    pub(super) fn wants_socks(&self, j: &Job) -> bool {
        j.kind == JobType::Torrent && !j.options.torbox() && self.torrents.peers() == Peers::No
    }

    /// Fetches something small through a proxy, the one in the settings if
    /// `typed` is empty.
    pub(super) async fn try_proxy(self: &Arc<Self>, typed: &str, sites: &str) -> Result<()> {
        let typed = if typed.trim().is_empty() { self.settings().proxy } else { typed.into() };
        let Some(p) = Proxy::new(&typed, sites)? else { bail!("type a proxy first") };
        let at = p.somewhere(SOMEWHERE);
        let ask = async { crate::httpx::through(p)?.get(&at).send().await.map_err(crate::httpx::plain) };
        let answer = tokio::time::timeout(TRY_FOR, ask).await.context("the proxy doesn’t answer")?;
        let login = "the proxy wants another name or password";
        let answer = answer.map_err(|e| match format!("{e:#}") {
            e if e.contains("proxy authorization required") => anyhow!(login),
            e if e.contains("unsuccessful") => anyhow!("the proxy doesn’t get through"),
            e => anyhow!("the proxy doesn’t work: {e}"),
        });
        match answer?.status().as_u16() {
            407 => bail!(login),
            // What the site itself says shows that it was reached.
            502..=504 => bail!("the proxy doesn’t get through"),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::super::{
        protocol::Cmd,
        tests::{body, rig},
    };
    use crate::{
        store::JobStatus,
        testutil::{Reply, serve},
    };

    #[tokio::test(flavor = "multi_thread")]
    async fn a_download_comes_through_it() {
        // Nobody else can say what these names are.
        let data = body(5000);
        let asked = std::sync::Arc::new(Mutex::new(vec![]));
        let (file, seen) = (data.clone(), asked.clone());
        let proxy = serve(move |r| {
            seen.lock().unwrap().push(r.header("host").to_string());
            // "me:secret"
            if r.header("proxy-authorization") != "Basic bWU6c2VjcmV0" {
                return Reply::status(407);
            }
            // It has no way out of here.
            if r.method == "CONNECT" { Reply::status(502) } else { Reply::file(&r, &file) }
        })
        .await;
        let at = |login: &str| proxy.url("").replace("http://", &format!("http://{login}@"));
        let rig = rig().await;
        let site = "http://files.behind-a-proxy.example/f";
        assert_eq!(rig.try_proxy(&at("me:secret"), site).await.unwrap_err().to_string(), "the proxy doesn’t get through");
        let e = rig.try_proxy(&at("me:wrong"), site).await.unwrap_err().to_string();
        assert!(e.contains("password") && !e.contains("wrong"), "{e}");
        assert!(rig.try_proxy("", "").await.unwrap_err().to_string().contains("first"));
        let e = rig.try_proxy("http://me:secret@127.0.0.1:9", site).await.unwrap_err();
        assert!(!format!("{e:#}").contains("secret"), "{e:#}");

        rig.set(|s| (s.proxy, s.proxy_sites) = (at("me:secret"), "behind-a-proxy.example".into()));
        asked.lock().unwrap().clear();
        let id = rig.add(Cmd::AddUrl, site, &rig.out("f"), |_| {}).await;
        rig.completed(&id).await;
        assert!(std::fs::read(rig.out("f")).unwrap() == data);
        assert!(asked.lock().unwrap().iter().all(|h| h == "files.behind-a-proxy.example"));
        rig.set(|s| s.proxy.clear());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_torrent_rather_waits_than_goes_around_it() {
        let rig = rig().await;
        rig.torrents.reach_by(super::Peers::No);
        let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=x";
        let id = rig.add(Cmd::AddTorrent, magnet, &rig.out(""), |_| {}).await;
        let v = rig.until(&id, "waits", |v| v.due == -4).await;
        assert!(v.job.status == JobStatus::Queued && v.phase.contains("SOCKS5"), "{}", v.phase);
    }
}
