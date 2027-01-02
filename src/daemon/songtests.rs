//! Albums and playlists as songs, with a stand-in for yt-dlp.

use std::fs;

use serde_json::json;

use super::{songs::routes, tests::*, *};
use crate::{
    follow::{Add, Ask},
    social,
    store::JobOptions,
    testutil::Reply,
};

/// Downloads the songs in "list.json", one to a line there, but those in
/// "gone". It numbers them if it's told to, as yt-dlp does.
const YTDLP: &str = r#"#!/bin/sh
dir=${0%/*}
echo "$*" >>"$dir/asked"
list= archive= out= items= numbered=
while [ $# -gt 1 ]; do
    case $1 in
        -a) list=$2 ;;
        -P) out=$2 ;;
        -I) items=",$2," ;;
        --download-archive) archive=$2 ;;
        -J|--dump-single-json) [ -e "$dir/list.json" ] || { echo "ERROR: [youtube:tab] PL: No such list" >&2; exit 1; }; cat "$dir/list.json"; exit ;;
        *playlist_index*02d*) numbered=1 ;;
    esac
    shift
done
if [ -e "$dir/down" ]; then echo "ERROR: [youtube:tab] PL: Unable to download webpage" >&2; exit 1; fi
mkdir -p "$out"
ids=$(sed -n 's/^{"id": "\([^"]*\)".*/\1/p' "$dir/list.json" 2>/dev/null)
case "$list$1" in
    *list=*) [ -n "$list" ] || echo "[download] Downloading playlist: The list" ;;
    *) ids=$(for l in $(cat "$list" "$1" 2>/dev/null) $1; do echo "${l##*=}"; done) ;;
esac
[ -n "$list" ] && ids=$(for l in $(cat "$list"); do echo "${l##*=}"; done)
code=0 at=0 n=0
for id in $ids; do
    at=$((at + 1))
    [ -n "$items" ] && case $items in *,$at,*) ;; *) continue ;; esac
    n=$((n + 1))
    [ -z "$list" ] && echo "[download] Downloading item $n of 9"
    echo "[youtube] Extracting URL: https://x.example/watch?v=$id"
    if grep -qx "youtube $id" "$archive" 2>/dev/null; then echo "[download] $id: has already been recorded in the archive"; continue; fi
    if grep -qx "$id" "$dir/gone" 2>/dev/null; then echo "ERROR: [youtube] $id: ${WHY:-Video unavailable}" >&2; code=1; continue; fi
    f="$out/$([ -n "$numbered" ] && printf '%02d ' $at)Song $id [$id].opus"
    echo "GODLPROGRESS downloading|1|1|NA|1|1|Song $id"
    echo "$id" >"$f"
    echo "youtube $id" >>"$archive"
    for twice in 1 2; do
        printf 'GODLFILE MoveFiles %s\t{"id": "%s", "title": "Song %s", "artist": "Anu", "album": "Rain", "duration": 61.5}\n' "$f" "$id" "$id"
    done
done
exit $code
"#;

const ALBUM: &str = "https://music.youtube.com/playlist?list=OLAK5uy_1";
const MIX: &str = "https://www.youtube.com/playlist?list=PL1";

async fn singer() -> Rig {
    let rig = rig().await;
    crate::ghrelease::write_executable(&rig.dir.path().join("yt-dlp"), YTDLP.as_bytes()).unwrap();
    rig.follower.exe.set(rig.dir.path().join("yt-dlp")).unwrap();
    rig.set(|s| s.auto_retry = false);
    rig
}

impl Rig {
    fn put(&self, name: &str, text: &str) {
        fs::write(self.dir.path().join(name), text).unwrap();
    }

    fn lists(&self, id: &str, title: &str, songs: &[&str]) {
        let all: Vec<_> = songs
            .iter()
            .map(|s| {
                format!(
                    "{{\"id\": \"{s}\", \"title\": \"Song {s}\", \"url\": \"https://x.example/watch?v={s}\", \"channel\": \"Anu - Topic\"}}"
                )
            })
            .collect();
        self.put(
            "list.json",
            &format!(" {{\"id\": \"{id}\", \"title\": \"{title}\", \"channel\": null, \"entries\": [\n{}\n]}}", all.join(",\n")),
        );
    }

    async fn sings(&self, link: &str, f: impl FnOnce(&mut JobOptions)) -> Job {
        let id = self
            .add(Cmd::AddSocial, link, &self.out(""), |r| {
                r.format = social::AUDIO.into();
                f(&mut r.options);
            })
            .await;
        self.completed(&id).await
    }

    /// What's in the output folder, with what's in its folders.
    fn all(&self) -> Vec<String> {
        let mut all = vec![];
        let mut dirs = vec![self.out("")];
        while let Some(d) = dirs.pop() {
            for e in fs::read_dir(&d).unwrap().flatten() {
                all.push(e.path().strip_prefix(self.out("")).unwrap().display().to_string());
                if e.path().is_dir() {
                    dirs.push(e.path());
                }
            }
        }
        all.sort();
        all
    }

    fn last_asked(&self) -> String {
        fs::read_to_string(self.dir.path().join("asked")).unwrap().lines().last().unwrap().into()
    }

    fn m3u(&self, name: &str) -> Vec<String> {
        let text = fs::read_to_string(self.out(name)).unwrap();
        text.lines().filter(|l| !l.starts_with('#')).map(String::from).collect()
    }
}

/// What the library and the player know its songs by.
fn names(j: &Job) -> Vec<String> {
    files::roots(j).iter().map(|p| files::name_in(j, p, p)).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_album_gets_its_folder_and_numbers() {
    let rig = singer().await;
    rig.lists("OLAK5uy_1", "Album - Rain: Live", &["a", "b", "c"]);
    rig.put("gone", "b\n");
    let j = rig.sings(ALBUM, |_| {}).await;
    let songs = ["Anu - Rain： Live", "Anu - Rain： Live/01 Song a [a].opus", "Anu - Rain： Live/03 Song c [c].opus"];
    let list = "Anu - Rain： Live/Anu - Rain： Live.m3u8";
    assert_eq!(rig.all(), [&songs[..], &[list]].concat());
    assert_eq!((j.name().as_str(), &j.options.note[..]), ("Anu - Rain: Live", "One of the songs isn’t there any more."));
    let m = &j.options.missing[..];
    assert_eq!(m.len(), 1);
    assert_eq!((&m[0].id[..], &m[0].title[..], &m[0].why[..], m[0].at), ("b", "Song b", "Video unavailable", 2));
    assert_eq!(rig.m3u(list), ["01 Song a [a].opus", "03 Song c [c].opus"]);
    let text = fs::read_to_string(rig.out(list)).unwrap();
    assert!(text.contains("#EXTINF:62,Anu - Song a\n"), "{text}");

    // Only that one is asked for again, and gets its own place.
    let a = fs::metadata(rig.out(songs[1])).unwrap().modified().unwrap();
    rig.retry_missing(&j.id).unwrap();
    let j = rig.completed(&j.id).await;
    assert!(rig.last_asked().contains(" -I 2 ") && j.options.missing.len() == 1, "still gone");
    // Nor does it take anything away if the list can't be had just then.
    rig.put("down", "");
    rig.retry_missing(&j.id).unwrap();
    let j = rig.completed(&j.id).await;
    assert!(j.options.missing.len() == 1 && j.resolved_paths.len() == 2 && j.options.note.contains("Unable to download"), "{j:?}");
    fs::remove_file(rig.dir.path().join("down")).unwrap();
    rig.put("gone", "");
    rig.retry_missing(&j.id).unwrap();
    let j = rig.completed(&j.id).await;
    assert!(j.options.missing.is_empty() && !j.options.only_missing && j.options.note.is_empty(), "{j:?}");
    assert_eq!(rig.m3u(list), ["01 Song a [a].opus", "02 Song b [b].opus", "03 Song c [c].opus"]);
    assert!(j.resolved_paths[1].ends_with("02 Song b [b].opus") && j.resolved_paths.len() == 3, "{:?}", j.resolved_paths);
    assert_eq!(fs::metadata(rig.out(songs[1])).unwrap().modified().unwrap(), a);
    assert!(rig.retry_missing(&j.id).is_err());

    // To the library and the player it's one album.
    let files = names(&j);
    assert_eq!(files[0], songs[1]);

    fs::write(rig.out("Anu - Rain： Live/01 Song a [a].lrc"), "[00:01.00] x").unwrap();
    rig.remove(&j.id, true).await.unwrap();
    assert!(rig.all().is_empty(), "{:?}", rig.all());
    assert!(!rig.kept_songs(&j.id).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_album_comes_again() {
    let rig = singer().await;
    rig.set(|s| s.auto_retry = true);
    let song = "Anu - Rain/01 Song a [a].opus";
    rig.lists("OLAK5uy_1", "Album - Rain", &["a", "b"]);
    let j = rig.sings(ALBUM, |_| {}).await;
    let known = || rig.store.all_had(crate::store::had::Kind::Song).unwrap();
    assert_eq!(known().len(), 2);

    // While it's here it isn't had twice, unless that's asked for. Nor is
    // that tried over and over.
    let add = async || rig.add(Cmd::AddSocial, ALBUM, &rig.out(""), |r| r.format = social::AUDIO.into()).await;
    let twice = [add().await, add().await];
    for id in &twice {
        let j = rig.ended(id).await;
        assert!(j.status == JobStatus::Failed && j.error_msg.starts_with("all of these are here already"), "{j:?}");
        assert!(j.retry_count == 0 && !j.error_msg.contains("auto-retry"), "{}", j.error_msg);
    }
    // Each by itself.
    assert!(rig.handle(Request { job_id: twice[0].clone(), ..Request::new(Cmd::Retry) }).await.ok);
    rig.completed(&twice[0]).await;
    assert_eq!(rig.job(&twice[1]).unwrap().status, JobStatus::Failed);

    // The user removes it, and it's as if it had never been there.
    for id in [&j.id, &twice[0], &twice[1]] {
        assert!(rig.handle(Request { job_id: id.clone(), purge: true, ..Request::new(Cmd::Remove) }).await.ok);
    }
    assert!(known().is_empty() && !rig.out(song).exists());
    let j = rig.sings(ALBUM, |_| {}).await;
    assert!(j.resolved_paths.len() == 2 && rig.out(song).is_file());

    // Nor is it in the way while it's in the list, if its files are gone. Of
    // one that's half there, only the rest comes.
    fs::remove_file(rig.out(song)).unwrap();
    let half = rig.sings(ALBUM, |_| {}).await;
    assert!(half.resolved_paths.len() == 1 && rig.out(song).is_file(), "{half:?}");
    assert!(rig.handle(Request { job_id: half.id, purge: true, ..Request::new(Cmd::Remove) }).await.ok);

    // So it is for one that an older godl removed, and still knows.
    rig.remove(&j.id, true).await.unwrap();
    rig.store.remember(&["youtube a".into(), "youtube b".into()], crate::store::had::Kind::Song, true).unwrap();
    assert!(known().len() == 2 && !rig.out(song).exists());
    let j = rig.sings(ALBUM, |_| {}).await;
    assert!(j.resolved_paths.len() == 2 && rig.out(song).is_file());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_playlist_is_one_folder() {
    let rig = singer().await;
    rig.lists("PL1", "Road/Trip", &["b", "a"]);
    let j = rig.sings(MIX, |_| {}).await;
    let all = ["Road⧸Trip", "Road⧸Trip/Road⧸Trip.m3u8", "Road⧸Trip/Song a [a].opus", "Road⧸Trip/Song b [b].opus"];
    assert_eq!((rig.all(), &j.name()[..]), (all.map(String::from).to_vec(), "Road/Trip"));
    assert_eq!(rig.m3u(all[1]), ["Song b [b].opus", "Song a [a].opus"]);
    assert_eq!(names(&j), [all[3], all[2]], "in the playlist's order");

    // Started over it goes where it was, whatever it's called by now.
    rig.lists("PL1", "Renamed", &["b", "a", "c"]);
    rig.retry(&j.id).await.unwrap();
    let j = rig.completed(&j.id).await;
    assert_eq!(rig.m3u(all[1]).len(), 3);
    // Another playlist of that name has one of its own.
    rig.lists("PL2", "ROAD/Trip", &["z"]);
    let other = rig.sings("https://www.youtube.com/playlist?list=PL2", |_| {}).await;
    assert!(rig.out("ROAD⧸Trip (2)/Song z [z].opus").is_file());

    // One that's in another's folder is in the playlist too.
    rig.lists("PL3", "Third", &["z", "y"]);
    let third = rig.sings("https://www.youtube.com/playlist?list=PL3", |_| {}).await;
    assert_eq!(rig.m3u("Third/Third.m3u8"), ["../ROAD⧸Trip (2)/Song z [z].opus", "Song y [y].opus"]);

    // What isn't godl's stays, and the folder with it.
    fs::write(rig.out("Third/mine.txt"), "x").unwrap();
    rig.remove(&third.id, true).await.unwrap();
    assert!(rig.out("Third/mine.txt").is_file() && !rig.out("Third/Third.m3u8").exists());
    rig.remove(&other.id, true).await.unwrap();

    let j = rig.rename(&j.id, "Trip").unwrap();
    assert_eq!((&j.name()[..], j.folder()), ("Trip", rig.out("Trip")));
    assert_eq!(rig.m3u("Trip/Trip.m3u8").len(), 3);
    assert!(j.resolved_paths.iter().all(|p| Path::new(p).is_file()) && !rig.out(all[0]).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_an_older_godl_began_goes_on_where_it_was() {
    let rig = singer().await;
    rig.lists("PL1", "Mix", &["a", "b"]);
    let id = rig.add(Cmd::AddSocial, MIX, &rig.out(""), |r| r.format = social::AUDIO.into()).await;
    rig.completed(&id).await;
    rig.remove(&id, true).await.unwrap();

    let mut j = Job::new(rig.store.new_id().unwrap(), JobType::Social, MIX.into(), rig.out("").display().to_string());
    j.format = social::AUDIO.into();
    j.resolved_paths = vec![rig.out("Song a [a].opus").display().to_string()];
    fs::write(rig.out("Song a [a].opus"), "a").unwrap();
    rig.store.create_job(&mut j).unwrap();
    fs::create_dir_all(rig.listed("x").parent().unwrap()).unwrap();
    fs::write(rig.listed("x").with_file_name(&j.id), "youtube a\n").unwrap();
    rig.start_queued();
    let j = rig.completed(&j.id).await;
    assert_eq!(rig.all(), ["Song a [a].opus", "Song b [b].opus"]);
    assert!(j.options.folder.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn singles_videos_and_lists_by_hand() {
    let rig = singer().await;
    rig.lists("PL1", "Mix", &["a", "b"]);
    rig.sings("https://x.example/watch?v=q", |o| o.single = true).await;
    assert_eq!(rig.all(), ["Song q [q].opus"]);
    let id = rig.add(Cmd::AddSocial, MIX, &rig.out(""), |_| {}).await;
    let j = rig.completed(&id).await;
    assert_eq!((&j.name()[..], j.options.folder.is_none()), ("The list", true), "videos are called what their list is");
    assert!(rig.out("Song a [a].opus").is_file());

    // Asked for before it was here, its name is the list's, and no file's.
    rig.store.modify_job(&j.id, |j| j.options.rename = "Road trip".into()).unwrap();
    rig.name_at_last(&j.id);
    let j = rig.store.job(&j.id).unwrap();
    assert_eq!((&j.name()[..], &j.options.rename[..], &j.options.note[..]), ("Road trip", "", ""));

    // Picked by hand.
    let id = rig.store.new_id().unwrap();
    let mut j = Job::new(id, JobType::Social, MIX.into(), rig.out("").display().to_string());
    j.format = social::AUDIO.into();
    (j.options.title, j.options.listed) = ("Picked".into(), 2);
    rig.store.create_job(&mut j).unwrap();
    fs::create_dir_all(rig.listed(&j.id).parent().unwrap()).unwrap();
    fs::write(rig.listed(&j.id), "https://x.example/watch?v=m\nhttps://x.example/watch?v=n\n").unwrap();
    rig.put("gone", "m\n");
    rig.start_queued();
    let j = rig.completed(&j.id).await;
    assert!(rig.out("Picked/Song n [n].opus").is_file());
    assert_eq!(rig.m3u("Picked/Picked.m3u8"), ["Song n [n].opus"]);
    rig.put("gone", "");
    rig.retry_missing(&j.id).unwrap();
    let j = rig.completed(&j.id).await;
    assert!(rig.last_asked().contains(".missing.list") && j.options.missing.is_empty(), "{}", rig.last_asked());
    assert_eq!(rig.m3u("Picked/Picked.m3u8"), ["Song m [m].opus", "Song n [n].opus"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_that_cant_be_had_says_why() {
    let rig = singer().await;
    let id = rig.add(Cmd::AddSocial, MIX, &rig.out(""), |r| r.format = social::AUDIO.into()).await;
    let j = rig.ended(&id).await;
    assert_eq!(j.status, JobStatus::Failed);
    assert!(j.error_msg.contains("No such list"), "{}", j.error_msg);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_followed_playlists_songs_go_with_the_rest() {
    let rig = singer().await;
    rig.lists("PL1", "Mix", &["a"]);
    rig.sings(MIX, |_| {}).await;
    let add = Add {
        link: MIX.into(),
        output: rig.out("").display().to_string(),
        format: social::AUDIO.into(),
        auto: Some(true),
        ..Default::default()
    };
    let f = rig.follow(Ask::Add(Box::new(add))).await.unwrap().remove(0);
    assert!(f.playlist);
    rig.follow_now().await;
    rig.lists("PL1", "Mix", &["n", "a"]);
    rig.store.modify_follow(&f.id, |f| f.due = 1).unwrap();
    rig.follow_now().await;
    let id = rig.store.jobs().unwrap().into_iter().find(|j| !j.options.follow.is_empty()).unwrap().id;
    let j = rig.completed(&id).await;
    assert_eq!(rig.m3u("Mix/Mix.m3u8"), ["Song a [a].opus", "Song n [n].opus"]);
    rig.rename(&j.id, "New").unwrap();
    assert_eq!(rig.m3u("Mix/Mix.m3u8"), ["Song a [a].opus", "New.opus"]);
    rig.remove(&j.id, true).await.unwrap();
    assert_eq!(rig.m3u("Mix/Mix.m3u8"), ["Song a [a].opus"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn lyrics_come_with_songs_if_theyre_wanted() {
    let rig = singer().await;
    rig.lists("PL1", "Mix", &["a", "b"]);
    let srv = serve(|r| match r.query.contains("Song+a") {
        true => Reply::ok(
            json!({ "trackName": "Song a", "artistName": "Anu", "duration": 61, "plainLyrics": "la", "syncedLyrics": "[00:01.00] la" })
                .to_string(),
        ),
        false => Reply::status(404),
    })
    .await;
    rig.lyrics.at.set(srv.url("")).unwrap();
    let j = rig.sings(MIX, |_| {}).await;
    let beside = rig.out("Mix/Song a [a].lrc");
    assert_eq!(fs::read_to_string(&beside).unwrap(), "[00:01.00] la\n");
    assert!(!rig.out("Mix/Song b [b].lrc").exists() && j.resolved_paths.len() == 2);

    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    let app: axum::Router = routes(rig.d.clone());
    tokio::spawn(async move { axum::serve(l, app).await });
    let ask = async |path: &str| reqwest::get(format!("{at}{path}")).await.unwrap().text().await.unwrap();
    let file = percent_encoding::utf8_percent_encode("Mix/Song a [a].opus", percent_encoding::NON_ALPHANUMERIC).to_string();
    assert!(ask(&format!("/api/jobs/{}/lyrics?file={file}", j.id)).await.contains("[00:01.00] la"));
    assert!(ask(&format!("/api/jobs/{}/lyrics?file=..%2F..%2Fgodl.db", j.id)).await.contains(r#""text":"""#));
    assert_eq!(ask(&format!("/api/jobs/{}/missing", j.id)).await.trim(), "[]");

    rig.set(|s| s.save_lyrics = false);
    rig.remove(&j.id, true).await.unwrap();
    assert!(rig.all().is_empty());
    let id = rig.add(Cmd::AddSocial, MIX, &rig.out(""), |r| r.format = social::AUDIO.into()).await;
    rig.ended(&id).await;
    rig.retry(&id).await.unwrap();
    rig.completed(&id).await;
    assert!(!beside.exists() && rig.out("Mix/Song a [a].opus").exists());
}
