//! One search across everything there is: what's here, what's on the way,
//! what's followed, and the TV channels.

use std::sync::Arc;

use anyhow::Result;
use axum::{
    Router,
    extract::{Query, State},
    http::StatusCode,
    routing::get,
};
use serde::{Deserialize, Serialize};

use super::Daemon;
use crate::{
    kinds,
    library::names::fold,
    store::{Job, JobStatus, JobType},
    webui::{OrStatus, Reply, json},
};

/// How many of each are shown.
const MOST: usize = 12;

/// The beginnings of words that are looked for.
struct Words(Vec<String>);

impl Words {
    fn new(q: &str) -> Self {
        Self(words(&fold(q)).take(8).map(Into::into).collect())
    }

    /// Whether each of them begins a word in it. Some languages leave no
    /// room between words.
    fn are_in(&self, text: &str) -> bool {
        let text = fold(text);
        self.0.iter().all(|w| words(&text).any(|t| t.starts_with(w.as_str())) || (!w.is_ascii() && text.contains(w.as_str())))
    }
}

/// Letters with their marks, and digits.
fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| c.is_ascii() && !c.is_ascii_alphanumeric() || c.is_whitespace() || "–—’“”·…".contains(c)).filter(|w| !w.is_empty())
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(default)]
pub(super) struct Hit {
    pub name: String,
    /// More about it: whose it is, or which series it's an episode of.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub of: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub job: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// Of the library.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub item: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub follow: String,
    #[serde(skip_serializing_if = "none")]
    pub channel: i64,
    /// What there is of it: episodes, videos.
    #[serde(skip_serializing_if = "none")]
    pub count: i64,
}

fn none(n: &i64) -> bool {
    *n == 0
}

/// Those of one kind, and how many there are altogether.
#[derive(Debug, Serialize)]
pub(super) struct Group {
    pub kind: &'static str,
    pub total: usize,
    pub hits: Vec<Hit>,
}

impl Daemon {
    pub(super) fn find(&self, q: &str) -> Result<Vec<Group>> {
        let w = Words::new(q);
        if w.0.is_empty() {
            return Ok(vec![]);
        }
        let mut all: Vec<(&'static str, Vec<Hit>)> =
            ["going", "film", "series", "music", "channel", "video", "file", "history", "tv"].map(|k| (k, vec![])).into();
        let mut put = |kind: &str, h: Hit| {
            if let Some((_, hits)) = all.iter_mut().find(|(k, _)| *k == kind) {
                hits.push(h);
            }
        };
        let jobs = self.store.jobs()?;
        let called = |j: &Job| if j.options.title.is_empty() { j.name() } else { format!("{} {}", j.name(), j.options.title) };
        for j in jobs.iter().filter(|j| !j.status.finished() && w.are_in(&called(j))) {
            let name = if j.kind == JobType::Social && !j.options.title.is_empty() { j.options.title.clone() } else { j.name() };
            let kind = if matches!(j.status, JobStatus::Canceled) { "history" } else { "going" };
            put(kind, Hit { name, job: j.id.clone(), ..Default::default() });
        }
        for i in self.library()? {
            let titled = w.are_in(&format!("{} {}", i.title, i.by));
            let whole =
                Hit { name: i.title.clone(), of: i.by.clone(), item: i.id.clone(), count: i.entries.len() as i64, ..Default::default() };
            if titled && i.kind != "channel" {
                match &i.entries[..] {
                    [e] if i.kind != "series" => put(i.kind, Hit { job: e.job.clone(), file: e.file.clone(), ..whole }),
                    _ => put(i.kind, whole),
                }
            } else {
                let kind = if i.kind == "channel" { "video" } else { i.kind };
                for e in i.entries.iter().filter(|e| w.are_in(&format!("{} {} {}", i.title, i.by, e.name))) {
                    let (job, file, item) = (e.job.clone(), e.file.clone(), i.id.clone());
                    put(kind, Hit { name: e.name.clone(), of: i.title.clone(), job, file, item, ..Default::default() });
                }
            }
        }
        for f in self.store.follows()? {
            let videos = self.store.follow_videos(&f.id, usize::MAX >> 1)?;
            if w.are_in(&f.name) {
                put("channel", Hit { name: f.name.clone(), follow: f.id.clone(), count: videos.len() as i64, ..Default::default() });
            }
            // The others are there with their files.
            for v in videos.into_iter().filter(|v| v.job.is_empty() && w.are_in(&v.title)) {
                put("video", Hit { name: v.title, of: f.name.clone(), follow: f.id.clone(), ..Default::default() });
            }
        }
        let files = self.all_files(&jobs);
        for f in files.iter().flat_map(|f| f.iter()).filter(|f| f.named.is_none()) {
            let base = f.name.rsplit('/').next().unwrap_or(&f.name);
            if w.are_in(base) {
                let of = kinds::type_of(base).unwrap_or_default().into();
                put("file", Hit { name: base.into(), of, job: f.job.clone(), file: f.name.clone(), ..Default::default() });
            }
        }
        // What was downloaded and isn't there any more, and those whose own
        // name says more than their files do.
        for j in jobs.iter().filter(|j| j.status.finished() && w.are_in(&called(j))) {
            let here = files.iter().any(|f| f.first().is_some_and(|f| f.job == j.id));
            if !here || j.kind == JobType::Torrent {
                put("history", Hit { name: j.name(), job: j.id.clone(), ..Default::default() });
            }
        }
        for (id, name, group) in self.tv.find(q, MOST as i64) {
            put("tv", Hit { name, of: group, channel: id, ..Default::default() });
        }
        let shown = |(kind, mut hits): (&'static str, Vec<Hit>)| {
            let total = hits.len();
            // Those that begin with it come first.
            hits.sort_by_cached_key(|h| !fold(&h.name).starts_with(&w.0[0]));
            hits.truncate(MOST);
            (total > 0).then_some(Group { kind, total, hits })
        };
        Ok(all.into_iter().filter_map(shown).collect())
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Asked {
    q: String,
}

pub(super) fn routes<S>(d: Arc<Daemon>) -> Router<S> {
    let find = async |State(d): State<Arc<Daemon>>, Query(a): Query<Asked>| -> Reply {
        Ok(json(serde_json::json!({ "q": a.q, "groups": d.find(&a.q).or_status(StatusCode::INTERNAL_SERVER_ERROR)? })))
    };
    Router::new().route("/api/search", get(find)).with_state(d)
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            protocol::Cmd,
            tests::{body, file_server, rig, stuck_server},
        },
        *,
    };
    use crate::store::follow::Follow;

    #[test]
    fn the_beginnings_of_words() {
        let is_in = |q: &str, text: &str| Words::new(q).are_in(text);
        for (q, text) in [
            ("light", "Harbour Lights"),
            ("HARB lig", "Harbour.Lights.S01E02"),
            ("lig harb", "Harbour Lights"),
            ("amelie", "Amélie (2001)"),
            ("ete", "L’Été"),
            ("हिं", "मेरी हिंदी फ़िल्म"),
            ("तेलु", "तेलुगु"),
            ("映画", "日本映画の夜"),
        ] {
            assert!(is_in(q, text), "{q} in {text}");
        }
        assert!(!is_in("ights", "Harbour Lights") && !is_in("harbour dark", "Harbour Lights"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn finds_what_is_here_on_its_way_and_followed() {
        let go = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (rig, srv, slow) = (rig().await, file_server(body(100)).await, stuck_server(go.clone(), body(10)).await);
        for name in [
            "Harbour.Lights.S01E01.mkv",
            "Harbour.Lights.S01E02.The.Storm.mkv",
            "Harbour (2003).mkv",
            "Harbour plan.pdf",
            "Harbour song.mp3",
        ] {
            let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out(name), |_| {}).await;
            rig.completed(&id).await;
        }
        let gone = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("harbour old.mkv"), |_| {}).await;
        rig.completed(&gone).await;
        std::fs::remove_file(rig.out("harbour old.mkv")).unwrap();
        rig.look_at_files();
        let going = rig.add(Cmd::AddUrl, &slow.url("/f"), &rig.out("harbour next.iso"), |_| {}).await;
        rig.store.save_follow(&Follow { id: "k".into(), name: "Harbour Tours".into(), ..Default::default() }).unwrap();

        let found = |q: &str| rig.find(q).unwrap().into_iter().map(|g| (g.kind, g.hits)).collect::<Vec<_>>();
        let all = found("harb");
        assert_eq!(
            all.iter().map(|(k, h)| (*k, h.len())).collect::<Vec<_>>(),
            [("going", 1), ("film", 1), ("series", 1), ("music", 1), ("channel", 1), ("file", 1), ("history", 1)],
            "{all:?}"
        );
        assert_eq!((all[0].1[0].job.as_str(), all[2].1[0].count), (&going[..], 2));
        let storm = found("harbour storm");
        assert_eq!((storm.len(), storm[0].1[0].name.as_str(), storm[0].1[0].of.as_str()), (1, "The Storm", "Harbour Lights"));
        assert!(found(" - ").is_empty() && found("nothing like it").is_empty());
        go.store(true, std::sync::atomic::Ordering::SeqCst);
        rig.completed(&going).await;
    }
}
