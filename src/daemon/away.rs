//! Opening godl away from home, by way of Tailscale: how far the user is
//! with that, and the address for the phone. godl itself is opened to other
//! devices by the settings, as for those at home.

use std::sync::Arc;

use anyhow::Context;
use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use serde::Serialize;

use super::Daemon;
use crate::{
    paths, qr,
    store::{DEFAULT_WEBUI_PORT, Settings},
    tailscale::{self, Found},
    webui::{OrStatus, Reply, json},
};

type This = State<Arc<Daemon>>;

pub(super) fn routes(d: Arc<Daemon>) -> Router {
    Router::new().route("/api/away", get(how_far)).route("/api/away/qr", get(code)).with_state(d)
}

#[derive(Serialize)]
struct View {
    #[serde(flatten)]
    found: Found,
    /// "windows", "macos", "linux", "android" or "ios", for where to get it.
    system: &'static str,
    /// Whether godl takes other devices, and the name they sign in with.
    open: bool,
    username: String,
    /// What to open on them, or empty until they could.
    link: String,
    https: bool,
}

/// Its name, or its address where names are switched off.
fn link(s: &Settings, f: &Found) -> String {
    let host = if f.name.is_empty() { &f.ip } else { &f.name };
    if host.is_empty() || f.state != tailscale::State::On || !(s.webui && s.webui_network) {
        return String::new();
    }
    let port = if s.webui_port == 0 { DEFAULT_WEBUI_PORT } else { s.webui_port };
    format!("{}://{host}:{port}/", if s.webui_https { "https" } else { "http" })
}

async fn how_far(State(d): This) -> Reply {
    let (s, found) = (d.settings(), tailscale::look().await);
    Ok(json(View {
        link: link(&s, &found),
        found,
        system: if paths::on_iphone() { "ios" } else { std::env::consts::OS },
        open: s.webui && s.webui_network,
        username: s.webui_username,
        https: s.webui_https,
    }))
}

async fn code(State(d): This) -> Reply {
    let link = link(&d.settings(), &tailscale::look().await);
    let svg = Some(link).filter(|l| !l.is_empty()).and_then(|l| qr::svg(&l));
    let svg = svg.context("there’s no address for other devices yet").or_status(StatusCode::NOT_FOUND)?;
    Ok(([(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "no-store")], svg).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_link_leads_here_from_elsewhere() {
        let mut s = Settings { webui: true, webui_port: 8787, ..Default::default() };
        let mut f = Found { state: tailscale::State::On, name: "desk.tail1.ts.net".into(), ip: "100.64.0.1".into(), ..Default::default() };
        assert_eq!(link(&s, &f), "", "only this computer can open it");
        s.webui_network = true;
        assert_eq!(link(&s, &f), "http://desk.tail1.ts.net:8787/");
        f.name.clear();
        s.webui_https = true;
        assert_eq!(link(&s, &f), "https://100.64.0.1:8787/");
        f.state = tailscale::State::Off;
        assert_eq!(link(&s, &f), "");
    }
}
