//! What a TV is given to play. It fetches that itself, so while something
//! plays there's a door for it: on the home network's side only, with one
//! thing behind it, under an address that can't be guessed.

use std::{
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result};
use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::any,
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use tokio::net::TcpListener;

use super::dlna::{FEATURES, FEATURES_LIVE};
use crate::{
    httpserve::{Server, random_token, same, text},
    webui::{Failure, Pack, Showing},
};

/// In which form something is handed over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Form {
    /// As it is.
    Original,
    /// The same picture in another package.
    Copied(Pack),
    /// Converted to what every TV plays.
    Converted(Pack),
}

pub struct Given {
    token: String,
    pub what: Showing,
    pub form: Form,
    pub kind: &'static str,
    pub audio: usize,
    /// Where in it the stream begins.
    pub start: f64,
    /// Subtitles to show beside it, and a file of them to draw on it.
    pub subs: Option<String>,
    pub burn: Option<PathBuf>,
}

impl Given {
    pub fn new(what: Showing, form: Form, kind: &'static str) -> Self {
        Self { token: random_token(), what, form, kind, audio: 0, start: 0.0, subs: None, burn: None }
    }
}

type Door = Arc<Mutex<Option<Arc<Given>>>>;

pub struct Giving {
    base: String,
    door: Door,
    _server: Server,
}

/// The address of this machine that a TV can reach.
async fn towards(tv: IpAddr) -> Result<IpAddr> {
    // Connecting one of these only looks up the way there.
    let s = tokio::net::UdpSocket::bind("0.0.0.0:0").await?;
    s.connect(SocketAddr::new(tv, 9)).await.context("there’s no way to the TV")?;
    Ok(s.local_addr()?.ip())
}

impl Giving {
    pub async fn open(tv: IpAddr) -> Result<Self> {
        let l = TcpListener::bind(SocketAddr::new(towards(tv).await?, 0)).await.context("opening a door for the TV")?;
        let base = format!("http://{}", l.local_addr()?);
        let door = Door::default();
        let app = Router::new().route("/{token}/{name}", any(give)).with_state(door.clone());
        Ok(Self { base, door, _server: Server::start(l, None, app) })
    }

    /// Puts something behind the door in place of what was there, and
    /// answers with the addresses of it and its subtitles.
    pub fn put(&self, g: Given) -> (String, Option<String>) {
        let ext = match g.form {
            Form::Original => g.what.info().name.rsplit_once('.').map_or("bin", |(_, e)| e).to_lowercase(),
            Form::Copied(p) | Form::Converted(p) => match p {
                Pack::Mp4 => "mp4",
                Pack::Ts => "ts",
                Pack::Mp3 => "mp3",
                Pack::Aac => "aac",
            }
            .into(),
        };
        let at = format!("{}/{}", self.base, g.token);
        let all = (format!("{at}/godl.{}", utf8_percent_encode(&ext, NON_ALPHANUMERIC)), g.subs.as_ref().map(|_| format!("{at}/{SUBS}")));
        *self.door.lock().unwrap() = Some(Arc::new(g));
        all
    }
}

const SUBS: &str = "subtitles.vtt";

async fn give(State(door): State<Door>, Path((token, name)): Path<(String, String)>, method: Method, headers: HeaderMap) -> Response {
    let g = door.lock().unwrap().clone();
    let Some(g) = g.filter(|g| same(&g.token, &token)) else {
        return text(StatusCode::NOT_FOUND, "not found");
    };
    let mut r = match method {
        Method::GET | Method::HEAD => answer(&g, &name, method, headers).await.unwrap_or_else(|Failure(status, e)| {
            crate::log!("for the TV: {e:#}");
            text(status, "it can’t be read")
        }),
        // A Chromecast's player is a page, which asks first.
        Method::OPTIONS => StatusCode::NO_CONTENT.into_response(),
        _ => return text(StatusCode::METHOD_NOT_ALLOWED, "method not allowed"),
    };
    let h = r.headers_mut();
    for (k, v) in [
        ("access-control-allow-origin", "*"),
        ("access-control-allow-headers", "content-type, accept-encoding, range"),
        ("access-control-expose-headers", "content-length, content-range, accept-ranges"),
        ("transfermode.dlna.org", "Streaming"),
        ("contentfeatures.dlna.org", if g.form == Form::Original { FEATURES } else { FEATURES_LIVE }),
    ] {
        h.insert(k, HeaderValue::from_static(v));
    }
    r
}

async fn answer(g: &Given, name: &str, method: Method, headers: HeaderMap) -> crate::webui::Reply {
    if name == SUBS {
        return Ok(([(header::CONTENT_TYPE, "text/vtt; charset=utf-8")], g.subs.clone().unwrap_or_default()).into_response());
    }
    let (pack, convert) = match g.form {
        Form::Original => {
            let mut r = g.what.original(method, headers).await?;
            if r.status().is_success() {
                r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(g.kind));
            }
            return Ok(r);
        }
        Form::Copied(p) => (p, false),
        Form::Converted(p) => (p, true),
    };
    if method == Method::HEAD {
        return Ok([(header::CONTENT_TYPE, g.kind)].into_response());
    }
    g.what.remade(g.kind, g.audio, g.start, pack, convert, g.burn.as_deref()).await
}

/// WebVTT as it is from `by` seconds in.
pub fn shift(vtt: &str, by: f64) -> String {
    if by <= 0.0 {
        return vtt.into();
    }
    let mut out = String::with_capacity(vtt.len());
    let vtt = vtt.replace("\r\n", "\n");
    for block in vtt.split("\n\n") {
        let mut gone = false;
        let mut lines = vec![];
        for l in block.lines() {
            let Some((from, rest)) = l.split_once("-->") else {
                lines.push(l.to_string());
                continue;
            };
            let (to, how) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
            match (seconds(from.trim()), seconds(to)) {
                (Some(a), Some(b)) if b > by => {
                    lines.push(format!("{} --> {} {how}", stamp(a - by), stamp(b - by)).trim_end().into());
                }
                _ => gone = true,
            }
        }
        if !gone {
            out += &lines.join("\n");
            out += "\n\n";
        }
    }
    out
}

fn seconds(s: &str) -> Option<f64> {
    s.split(':').try_fold(0.0, |all, part| Some(all * 60.0 + part.parse::<f64>().ok()?))
}

fn stamp(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitles_from_the_middle() {
        let vtt = "WEBVTT\n\n00:05.000 --> 00:06.500\nGone\n\n1\n00:00:59.000 --> 00:01:02.250 line:90%\nAcross\n\n01:00:00.000 --> 01:00:01.000\nLate";
        assert_eq!(
            shift(vtt, 60.0),
            "WEBVTT\n\n1\n00:00:00.000 --> 00:00:02.250 line:90%\nAcross\n\n00:59:00.000 --> 00:59:01.000\nLate\n\n"
        );
        assert_eq!(shift(vtt, 0.0), vtt);
    }
}
