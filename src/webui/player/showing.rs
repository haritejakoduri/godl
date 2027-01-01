//! What's open in the player, for playing it on the TV. It stays open for
//! that when the page is closed.

use std::path::Path as FilePath;

use super::*;
use crate::webui::Pack;

#[derive(Clone)]
pub struct Showing {
    player: Arc<Player>,
    session: Arc<Session>,
    info: Info,
}

impl Player {
    /// What a session of the page's has open.
    pub async fn showing(self: &Arc<Self>, id: &str) -> Reply<Showing> {
        let mut session = self.session(id)?;
        if session.src.channel.is_some() && session.info.video.as_ref().is_some_and(|v| v.codec.is_empty()) {
            process::possible().or_status(StatusCode::NOT_IMPLEMENTED)?;
            // The browser reads it itself, but the TV has to be told what
            // it is.
            let (src, info) = timeout(PROBE_TIMEOUT, self.tune(session.src.clone(), false))
                .await
                .context("timed out finding out what the channel sends")
                .and_then(|r| r)
                .or_status(StatusCode::BAD_GATEWAY)?;
            session = Arc::new(Session {
                src,
                info,
                relayed: OnceCell::new(),
                client: session.client.clone(),
                sent: Default::default(),
                films: Default::default(),
                converting: Default::default(),
            });
        }
        let info = session.info.clone();
        Ok(Showing { player: self.clone(), session, info })
    }
}

impl Showing {
    pub fn info(&self) -> &Info {
        &self.info
    }

    pub fn place(&self) -> Option<&Place> {
        self.session.src.place.as_ref()
    }

    /// Whether it's a file that can be handed over as it is.
    pub fn is_file(&self) -> bool {
        self.session.src.link.is_none() && self.session.src.channel.is_none()
    }

    /// Whether ffmpeg here can convert pictures: the one in the Android app
    /// can't. Of sound that makes AAC, and nothing else.
    pub fn converts(&self) -> bool {
        !self.player.app
    }

    /// Whether ffmpeg can make one of these of it here.
    pub fn packs(&self, pack: Pack, audio: usize) -> bool {
        let known = self.info.video.as_ref().map_or(!self.info.audio.is_empty(), |v| !v.codec.is_empty());
        known && (self.converts() || pack != Pack::Mp3 || pack.takes_sound(&self.session.src, &self.info, audio))
    }

    /// The file untouched, or a range of it.
    pub async fn original(&self, method: Method, headers: HeaderMap) -> Reply {
        self.session.original(method, headers).await
    }

    /// It in another package, from `t` seconds in. `burn` is a file of
    /// subtitles to draw on the picture.
    pub async fn remade(&self, kind: &'static str, audio: usize, t: f64, pack: Pack, convert: bool, burn: Option<&FilePath>) -> Reply {
        let name = burn.and_then(|b| b.file_name()?.to_str());
        let src = self.player.input(&self.session).await?;
        let args = media::tv_args(src, &self.info, audio, t, pack, convert, name);
        self.player.pipe_in(kind, args, burn.and_then(|b| b.parent())).await
    }

    /// Where a picture that's only copied starts, if it's to at `t`.
    pub async fn starts(&self, t: f64) -> f64 {
        self.player.keyframe(&self.session, t).await
    }

    /// A track of its subtitles as WebVTT.
    pub async fn subtitles(&self, track: usize) -> Result<String> {
        let s = &Session {
            src: self.session.src.clone(),
            info: self.info.clone(),
            relayed: OnceCell::new(),
            client: self.session.client.clone(),
            sent: Default::default(),
            films: Default::default(),
            converting: Default::default(),
        };
        let answer = self.player.subtitles(s, track).await.map_err(|f| f.1)?;
        let all = axum::body::to_bytes(answer.into_body(), MAX_SUBS as usize).await.context("reading the subtitles")?;
        Ok(String::from_utf8_lossy(&all).into_owned())
    }

    /// Keeps where it was left. Of what isn't a download's, the page does.
    pub fn leave(&self, at: f64, length: f64) {
        if let Some(place) = self.place() {
            (self.player.leave)(place, at, length);
        }
    }
}

/// Sponsor parts are skipped, and only files say where they are.
#[cfg(all(test, unix))]
struct NoneKept;

#[cfg(all(test, unix))]
impl Marks for NoneKept {
    fn on(&self) -> bool {
        true
    }

    fn kept(&self, _: &Place) -> Vec<Part> {
        vec![]
    }

    fn of_link(&self, _: &str) -> BoxFuture<'static, Vec<Segment>> {
        Box::pin(async { vec![] })
    }
}

/// A player with tools of its own, showing one file.
#[cfg(all(test, unix))]
pub async fn try_out(
    tools: &FilePath,
    file: &FilePath,
    leave: impl Fn(&Place, f64, f64) + Send + Sync + 'static,
) -> (Arc<Player>, String, Showing) {
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    let path = file.to_path_buf();
    let resolve = move |_| {
        let place = Place { job: "j1".into(), file: name.clone(), at: 0.0 };
        let src = Source { place: Some(place), ..Source::file(name.clone(), path.clone()) };
        async move { Ok(src) }
    };
    let mut p = Player::new(resolve, leave);
    p.tools = Some(tools.into());
    p.marks(NoneKept);
    let p = Arc::new(p);
    let Ok(r) = open(State(p.clone()), Json(OpenRequest { kind: "job".into(), ..Default::default() })).await else { panic!("not opened") };
    let v: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
    let id = v["id"].as_str().unwrap().to_string();
    let Ok(what) = p.showing(&id).await else { panic!("not there") };
    (p, id, what)
}
