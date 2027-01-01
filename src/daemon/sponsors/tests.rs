use std::fs;

use super::*;
use crate::{
    daemon::{
        protocol::{Cmd, Request},
        tests::*,
    },
    sponsor::tests::{VIDEO, marked, service},
    store::JobStatus,
    testutil::{Reply, Server},
    webui::Marks,
};

/// Notes what it's asked and what the service says, and saves one file. With
/// "trips" there, it fails at sponsor parts.
const YTDLP: &str = r#"#!/bin/sh
dir=${0%/*}
echo "$*" >>"$dir/asked"
file="$dir/out/Clip [AAAAAAAAAAA].mp4"
echo video >"$file"
for a in "$@"; do
    case $was in --sponsorblock-api) curl -s "$a/api/skipSegments/dd20" >"$dir/heard" ;; esac
    was=$a
done
case "$*" in *sponsorblock*) if [ -e "$dir/trips" ]; then echo "ERROR: Postprocessing: Conversion failed!" >&2; exit 1; fi ;; esac
echo "GODLFILE SponsorBlock NA"
echo "GODLFILE ModifyChapters $file"
echo "GODLFILE MoveFiles $file"
"#;

const LINK: &str = "https://www.youtube.com/watch?v=AAAAAAAAAAA";

struct Here {
    rig: Rig,
    asked: Arc<Mutex<Vec<String>>>,
    _srv: Server,
}

async fn here(mode: &str) -> Here {
    let rig = rig().await;
    let exe = rig.dir.path().join("yt-dlp");
    crate::ghrelease::write_executable(&exe, YTDLP.as_bytes()).unwrap();
    rig.follower.exe.set(exe).unwrap();
    let asked = Arc::new(Mutex::new(vec![]));
    let srv = service(asked.clone(), || Reply::ok(marked(&[[10.0, 20.0]], 60.0))).await;
    *rig.sponsors.service.lock().unwrap() = Service(srv.url(""));
    rig.set(|s| s.sponsors = mode.into());
    Here { rig, asked, _srv: srv }
}

impl Here {
    /// The arguments yt-dlp got each time.
    async fn get(&self, link: &str, f: impl FnOnce(&mut Request)) -> (Job, Vec<String>) {
        let id = self.rig.add(Cmd::AddSocial, link, &self.rig.out(""), f).await;
        let j = self.rig.completed(&id).await;
        let path = self.rig.dir.path().join("asked");
        let asked = fs::read_to_string(&path).unwrap().lines().map(String::from).collect();
        fs::remove_file(path).unwrap();
        (j, asked)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn off_asks_nobody() {
    let h = here("").await;
    let (j, asked) = h.get(LINK, |_| {}).await;
    assert!(!asked[0].contains("sponsor") && !asked[0].contains("chapters"), "{asked:?}");
    assert!(h.rig.find_sponsors(&j.id).await.is_err());
    assert!(!findable(&j, &h.rig.settings()) && !ForPlayer(h.rig.d.clone()).on());
    assert!(h.asked.lock().unwrap().is_empty());
    // For this one alone.
    let (_, asked) = h.get(LINK, |r| r.options.sponsors = "cut".into()).await;
    assert!(asked[0].contains("--sponsorblock-remove sponsor,selfpromo,interaction"), "{asked:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn youtubes_videos_are_marked_or_cut() {
    let h = here("skip").await;
    let (j, asked) = h.get(LINK, |_| {}).await;
    assert!(asked[0].contains("--sponsorblock-mark sponsor,selfpromo,interaction --embed-chapters --sponsorblock-api http://127.0.0.1:"));
    assert_eq!(j.resolved_paths.len(), 1, "{:?}", j.resolved_paths);
    let heard = fs::read_to_string(h.rig.dir.path().join("heard")).unwrap();
    assert!(heard.contains(VIDEO), "the service was asked by way of godl: {heard}");
    let none = async |link: &str, f: fn(&mut Request)| {
        let asked = h.get(link, f).await.1;
        assert!(!asked[0].contains("sponsorblock"), "{asked:?}");
    };
    none(LINK, |r| r.format = crate::social::AUDIO.into()).await;
    none(LINK, |r| r.options.part = Some([5.0, 30.0])).await;
    none(LINK, |r| r.options.sponsors = "off".into()).await;
    none("https://vimeo.com/1", |_| {}).await;
    h.rig.set(|s| s.sponsors = "cut".into());
    assert!(h.get(LINK, |_| {}).await.1[0].contains("--sponsorblock-remove"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_is_never_lost_to_them() {
    let h = here("cut").await;
    fs::write(h.rig.dir.path().join("trips"), "").unwrap();
    let (j, asked) = h.get(LINK, |_| {}).await;
    assert_eq!((j.status, asked.len()), (JobStatus::Completed, 2));
    assert!(asked[0].contains("sponsorblock") && !asked[1].contains("sponsorblock"), "{asked:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn found_for_what_is_here() {
    let look = crate::paths::look_path;
    let (Some(ffmpeg), Some(ffprobe)) = (look("ffmpeg"), look("ffprobe")) else { return };
    let h = here("skip").await;
    h.rig.sponsors.ffprobe.set(ffprobe).unwrap();
    let (j, _) = h.get(LINK, |_| {}).await;
    let file = PathBuf::from(&j.resolved_paths[0]);
    let make = |seconds: &str| {
        let made = std::process::Command::new(&ffmpeg)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=s=32x32:r=5", "-t", seconds])
            .arg(&file)
            .status();
        assert!(made.unwrap().success());
    };
    make("60");
    let was = fs::read(&file).unwrap();
    assert!(findable(&j, &h.rig.settings()));
    assert_eq!(h.rig.find_sponsors(&j.id).await.unwrap(), Found { videos: 1, parts: 1, other: 0 });
    assert!(fs::read(&file).unwrap() == was, "the file is as it was");
    let p = Place { job: j.id.clone(), file: "Clip [AAAAAAAAAAA].mp4".into(), at: 0.0 };
    let player = ForPlayer(h.rig.d.clone());
    assert_eq!(player.kept(&p), [[10.0, 20.0]]);
    assert_eq!(player.of_link(LINK).await.len(), 1);
    assert!(player.of_link("https://vimeo.com/1").await.is_empty());

    // Cut since.
    make("50");
    assert_eq!(h.rig.find_sponsors(&j.id).await.unwrap(), Found { videos: 1, parts: 0, other: 1 });
    assert!(player.kept(&p).is_empty());
}
