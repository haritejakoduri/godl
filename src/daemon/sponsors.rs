//! Sponsor parts in YouTube videos: having yt-dlp see to them as it
//! downloads, and looking them up for what's already here.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use axum::{
    Router,
    extract::{Path, State},
    http::StatusCode,
    routing::post,
};
use futures_util::future::BoxFuture;
use serde::Serialize;

use super::{Daemon, webapi::Playable};
use crate::{
    ffmpeg, kinds,
    sponsor::{self, Mode, Part, Relay, Segment, Service},
    store::{Job, JobType, Settings},
    webui::{OrStatus, Place, Reply, Source, json, media},
};

/// So many videos of one download are asked about at a time.
const MOST: usize = 200;
/// Between two questions.
const BETWEEN: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct Sponsors {
    pub service: Mutex<Service>,
    /// For tests, which fetch none.
    #[cfg(test)]
    ffprobe: std::sync::OnceLock<PathBuf>,
}

impl Sponsors {
    async fn ffprobe(&self) -> Result<PathBuf> {
        #[cfg(test)]
        if let Some(p) = self.ffprobe.get() {
            return Ok(p.clone());
        }
        ffmpeg::program("ffprobe").await
    }
}

/// What one run of yt-dlp does about them.
#[derive(Default)]
pub(super) struct Handling {
    pub args: Vec<String>,
    /// Its work on a file that's here failed.
    pub broke: AtomicBool,
    _relay: Option<Relay>,
}

impl Handling {
    /// Notes an error yt-dlp told of.
    pub fn heard(&self, error: &str) {
        if error.contains("ostprocessing: ") {
            self.broke.store(true, Ordering::Relaxed);
        }
    }

    /// Whether it may be this that kept a video from being finished.
    pub fn is_to_blame(&self) -> bool {
        !self.args.is_empty() && self.broke.load(Ordering::Relaxed)
    }
}

/// Whether a job is for videos that may have any. Of a part of a video the
/// times would be others, and songs are left as they are.
fn may_have(j: &Job) -> bool {
    j.kind == JobType::Social
        && j.format != crate::social::AUDIO
        && j.options.part.is_none()
        && !j.options.pictures
        && sponsor::is_youtube(&j.source)
}

/// Whether they can be looked up for what it left here.
pub(super) fn findable(j: &Job, s: &Settings) -> bool {
    Mode::of(&s.sponsors) != Mode::Off && j.status.finished() && may_have(j)
}

impl Daemon {
    fn sponsor_service(&self) -> Service {
        self.sponsors.service.lock().unwrap().clone()
    }

    /// As it's set when the job starts.
    pub(super) async fn handle_sponsors(self: &Arc<Self>, j: &Job) -> Handling {
        let mode = match j.options.sponsors.as_str() {
            "" => Mode::of(&self.settings.read().unwrap().sponsors),
            own => Mode::of(own),
        };
        if mode == Mode::Off || !may_have(j) {
            return Handling::default();
        }
        let (d, id) = (Arc::downgrade(self), j.id.clone());
        let failed = move |why: &str| {
            if let Some(d) = d.upgrade() {
                d.log(&id, why);
            }
        };
        match Relay::start(self.sponsor_service(), failed).await {
            Ok(r) => Handling { args: sponsor::ytdlp_args(mode, &r.url), _relay: Some(r), ..Default::default() },
            Err(e) => {
                self.log(&j.id, &format!("sponsor parts stay as they are: {e:#}"));
                Handling::default()
            }
        }
    }

    /// Looks up the sponsor parts of videos that are here, and keeps them
    /// beside what's known of the download. The files stay as they are.
    async fn find_sponsors(self: &Arc<Self>, id: &str) -> Result<Found> {
        let job = self.store.job(id)?;
        if Mode::of(&self.settings().sponsors) == Mode::Off {
            bail!("sponsor parts are off in the settings");
        }
        if !findable(&job, &self.settings()) {
            bail!("that’s no video from YouTube that’s here");
        }
        let files = self.playable(id).await?;
        let videos: Vec<_> = files.iter().filter(|f| kinds::is_media(&f.name) && !kinds::is_sound(&f.name)).collect();
        let (mut found, mut all) = (Found::default(), BTreeMap::new());
        let (mut asked, mut last) = (0, None);
        for f in videos.into_iter().take(MOST) {
            let Some(video) = sponsor::video_of_file(&job, &f.name) else { continue };
            if asked > 0 {
                tokio::time::sleep(BETWEEN).await;
            }
            match self.sponsor_service().video(&video).await {
                Ok(segments) => {
                    asked += 1;
                    found.videos += 1;
                    let parts = self.parts_in(f, &segments).await?;
                    found.other += usize::from(parts.is_empty() && !segments.is_empty());
                    found.parts += parts.len();
                    all.insert(video, parts);
                }
                // It won't answer the others either.
                Err(e) => {
                    last = Some(e);
                    break;
                }
            }
        }
        match last {
            Some(e) if asked == 0 => return Err(e.context("SponsorBlock can’t be reached right now")),
            None if asked == 0 => bail!("godl can’t tell which video on YouTube that is"),
            _ => {}
        }
        self.store.modify_job(id, |j| {
            for (video, parts) in all {
                if parts.is_empty() {
                    j.options.sponsor_parts.remove(&video)
                } else {
                    j.options.sponsor_parts.insert(video, parts)
                };
            }
        })?;
        Ok(found)
    }

    /// Those that are where they say in a file: one that's been cut, or is
    /// an older version, has another length.
    async fn parts_in(&self, f: &Playable, segments: &[Segment]) -> Result<Vec<Part>> {
        let (Some(path), false) = (f.path(), segments.is_empty()) else { return Ok(vec![]) };
        let exe = self.sponsors.ffprobe().await.context("getting ffmpeg")?;
        let length = media::probe(&exe, &Source::file(f.name.clone(), path.into())).await?.duration;
        Ok(sponsor::fitting(segments, length))
    }
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub(super) struct Found {
    /// How many videos were asked about.
    pub videos: usize,
    pub parts: usize,
    /// Videos where the marks are for one of another length.
    pub other: usize,
}

/// What the page's player asks.
pub(super) struct ForPlayer(pub Arc<Daemon>);

impl crate::webui::Marks for ForPlayer {
    fn on(&self) -> bool {
        Mode::of(&self.0.settings.read().unwrap().sponsors) != Mode::Off
    }

    fn kept(&self, p: &Place) -> Vec<Part> {
        self.0.store.job(&p.job).map(|j| sponsor::kept(&j, &p.file)).unwrap_or_default()
    }

    fn of_link(&self, link: &str) -> BoxFuture<'static, Vec<Segment>> {
        let (service, video) = (self.0.sponsor_service(), sponsor::video_of(link));
        Box::pin(async move {
            let Some(video) = video else { return vec![] };
            service.video(&video).await.inspect_err(|e| crate::log!("sponsor parts: {e:#}")).unwrap_or_default()
        })
    }
}

pub(super) fn routes<S>(d: Arc<Daemon>) -> Router<S> {
    Router::new().route("/api/jobs/{id}/sponsors", post(find)).with_state(d)
}

async fn find(State(d): State<Arc<Daemon>>, Path(id): Path<String>) -> Reply {
    Ok(json(d.find_sponsors(&id).await.or_status(StatusCode::CONFLICT)?))
}

#[cfg(all(test, unix))]
mod tests;
