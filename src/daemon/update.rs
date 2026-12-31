//! New versions of godl, as the page's settings show them. The Android app
//! sees to its own, and the iPhone app has nowhere to get one from.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{Router, extract::State, http::StatusCode, routing::get};
use serde::{Deserialize, Serialize};

use super::{Daemon, follow::now};
use crate::{
    paths, process,
    selfupdate::{self, Found, Outcome},
    summary,
    webui::{Input, OrStatus, Reply, json},
};

/// How long what was found stands, and how soon it's tried again if that
/// didn't work, in seconds.
const STANDS: i64 = 24 * 3600;
const AGAIN: i64 = 3600;
const LONGEST: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Step {
    #[default]
    None,
    Looking,
    /// There's a newer one.
    Out,
    Installing,
}

/// The page knows these from the Android app.
#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct Now {
    step: Step,
    version: String,
    /// Whether godl can install it by itself.
    can: bool,
    /// When it last looked, in Unix time, and whether that worked or not.
    looked: i64,
    #[serde(skip)]
    tried: i64,
    trouble: String,
}

#[derive(Default)]
pub(super) struct Updates {
    now: Mutex<Now>,
    /// Where to look instead of GitHub.
    #[cfg(test)]
    pub api: std::sync::OnceLock<String>,
}

pub(super) fn possible() -> bool {
    !paths::on_phone()
}

pub(super) fn routes<S>(d: Arc<Daemon>) -> Router<S> {
    Router::new().route("/api/update", get(state).post(act)).with_state(d)
}

async fn state(State(d): State<Arc<Daemon>>) -> Reply {
    if possible() {
        let due = {
            let n = d.updates.now.lock().unwrap();
            now() - n.tried > if n.trouble.is_empty() { STANDS } else { AGAIN }
        };
        if due {
            d.look_for_update();
        }
    }
    Ok(json(d.updates.now.lock().unwrap().clone()))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Act {
    /// "look" or "install".
    action: String,
}

async fn act(State(d): State<Arc<Daemon>>, Input(a): Input<Act>) -> Reply {
    let r = match a.action.as_str() {
        _ if !possible() => Err(anyhow!("this one is updated by its app")),
        "look" => {
            d.look_for_update();
            Ok(())
        }
        "install" => d.install_update(),
        other => Err(anyhow!("unknown action {other:?}")),
    };
    r.or_status(StatusCode::BAD_REQUEST)?;
    Ok(json(d.updates.now.lock().unwrap().clone()))
}

impl Daemon {
    fn look_for_update(self: &Arc<Self>) {
        {
            let mut n = self.updates.now.lock().unwrap();
            if matches!(n.step, Step::Looking | Step::Installing) {
                return;
            }
            (n.step, n.tried, n.trouble) = (Step::Looking, now(), String::new());
        }
        let d = self.clone();
        tokio::spawn(async move {
            let r = d.find_update().await;
            let mut n = d.updates.now.lock().unwrap();
            n.step = Step::None;
            match r {
                Ok(f) => {
                    n.looked = now();
                    if !f.newer.is_empty() {
                        n.step = Step::Out;
                    }
                    (n.version, n.can) = (f.newer, f.can);
                }
                Err(e) => n.trouble = summary::why(&e.root_cause().to_string()),
            }
        });
    }

    async fn find_update(&self) -> Result<Found> {
        #[cfg(test)]
        return selfupdate::look_at(self.updates.api.get().context("no stand-in for GitHub")?, "0.0.1", false).await;
        #[cfg(not(test))]
        selfupdate::look().await
    }

    fn install_update(self: &Arc<Self>) -> Result<()> {
        {
            let mut n = self.updates.now.lock().unwrap();
            if n.step == Step::Installing {
                return Ok(());
            }
            if n.step != Step::Out || !n.can {
                bail!("there’s nothing that godl could install");
            }
            (n.step, n.trouble) = (Step::Installing, String::new());
        }
        let d = self.clone();
        tokio::spawn(async move {
            // Until it's stopped by the new one it stays at installing.
            if let Err(e) = install().await {
                crate::log!("updating godl: {e:#}");
                let mut n = d.updates.now.lock().unwrap();
                (n.step, n.trouble) = (Step::Out, summary::why(&e.root_cause().to_string()));
            }
        });
        Ok(())
    }
}

/// Installs the latest, and has that take over from this process.
async fn install() -> Result<()> {
    // Afterwards the system may call it something else.
    let exe = process::current_exe()?;
    let (is, version) = tokio::time::timeout(LONGEST, selfupdate::force_update(&|_| {})).await.context("it took too long")??;
    match is {
        // Something else may have put it there since this was started.
        Outcome::Updated | Outcome::AlreadyLatest => {}
        Outcome::Unsupported | Outcome::Managed => bail!("godl {version} can’t be installed from here"),
    }
    process::spawn_detached(std::process::Command::new(exe).arg("restart")).context("starting the new version")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::{tests::rig, webtests::web};
    use crate::testutil::{Reply, serve};

    #[tokio::test(flavor = "multi_thread")]
    async fn the_page_is_told_of_a_new_version() {
        let rig = rig().await;
        let b = web(&rig).await;
        let srv = serve(|_| Reply::ok(r#"{"tag_name": "v9.9.9"}"#)).await;
        rig.updates.api.set(srv.url("/latest")).unwrap();
        assert_eq!(b.call("GET", "/api/state", Value::Null).await.1["updates"], true);
        let mut now = Value::Null;
        for _ in 0..200 {
            now = b.call("GET", "/api/update", Value::Null).await.1;
            if now["step"] != "looking" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(now["step"] == "out" && now["version"] == "9.9.9" && now["looked"].as_i64() > Some(0), "{now}");
        // A package is left to whatever installs those.
        assert_eq!(b.call("POST", "/api/update", json!({ "action": "install" })).await.0, 400);
        assert_eq!(b.call("POST", "/api/update", json!({ "action": "x" })).await.0, 400);
    }
}
