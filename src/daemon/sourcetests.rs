//! Feeds, imports, pictures, parts and what was had before, with stand-ins
//! for the sites and for yt-dlp and gallery-dl.

use std::{fs, sync::Mutex};

use super::{follow::now, sources::routes, tests::*, *};
use crate::{
    follow::{Add, Ask, Change, Import, Listed, Playlist, View},
    store::{JobOptions, Song},
    testutil::{Reply, Server},
};

/// Notes what it's asked, and downloads whatever it's asked for: each ends
/// in its ID. Those named in "bad" fail.
const YTDLP: &str = r#"#!/bin/sh
dir=${0%/*}
echo "$*" >>"$dir/asked"
list= archive= cover=
while [ $# -gt 1 ]; do
    case $1 in
        -a) list=$2 ;;
        --download-archive) archive=$2 ;;
        --embed-thumbnail) cover=1 ;;
        -J|--dump-single-json) echo '{"title": "K", "channel": "K", "entries": [{"id": "new", "url": "https://x.example/new", "title": "New"}]}'; exit ;;
    esac
    shift
done
if [ -e "$dir/dump" ]; then cat "$dir/dump"; exit; fi
if [ -n "$list" ]; then all=$(cat "$list" 2>/dev/null || cat "$1"); else all=$1; fi
code=0
for link in $all; do
    id=${link##*[=/]}
    echo "[youtube] Extracting URL: $link"
    if grep -qx "youtube $id" "$archive" 2>/dev/null; then echo "[download] $id: has already been recorded in the archive"; continue; fi
    if grep -qx "$id" "$dir/bad" 2>/dev/null; then echo "ERROR: [youtube] $id: No connection" >&2; code=1; [ -e "$dir/stops" ] && exit 1; continue; fi
    if [ -n "$cover" ] && [ -e "$dir/nocover" ]; then
        echo "[info] Writing video thumbnail 1 to: $dir/out/$id.webp"; : >"$dir/out/$id.webp"
        echo "ERROR: Postprocessing: Conversion failed" >&2; exit 1
    fi
    echo "$id $id" >"$dir/out/$id.mp4"
    [ -n "$archive" ] && echo "youtube $id" >>"$archive"
    echo "GODLFILE MoveFiles $dir/out/$id.mp4"
done
exit $code
"#;

const GALLERYDL: &str = r#"#!/bin/sh
dir=${0%/*}
echo "$*" >>"$dir/asked"
if [ -e "$dir/login" ]; then echo '[instagram][error] HTTP redirect to login page (https://x)' >&2; echo '[]'; exit 4; fi
case "$*" in
    *' -j '*) echo '[[2, {"content": "Three days"}], [3, "https://pbs.example/1.jpg", {"width": 12, "height": 8, "content": "Three days"}], [3, "https://pbs.example/2.jpg", {}]]' ;;
    *) for n in 1 2; do echo $n$n$n >"$dir/out/$n.jpg"; echo "$dir/out/$n.jpg"; done ;;
esac
"#;

async fn sources() -> Rig {
    let rig = rig().await;
    for (name, script) in [("yt-dlp", YTDLP), ("gallery-dl", GALLERYDL)] {
        crate::ghrelease::write_executable(&rig.dir.path().join(name), script.as_bytes()).unwrap();
    }
    rig.follower.exe.set(rig.dir.path().join("yt-dlp")).unwrap();
    rig
}

impl Rig {
    fn note(&self, name: &str, text: &str) {
        fs::write(self.dir.path().join(name), text).unwrap();
    }

    /// What the stand-ins were asked since the last time.
    fn asked(&self) -> Vec<String> {
        let path = self.dir.path().join("asked");
        let all = fs::read_to_string(&path).unwrap_or_default().lines().map(String::from).collect();
        let _ = fs::remove_file(path);
        all
    }

    async fn follows(&self, a: Ask) -> Vec<View> {
        self.follow(a).await.unwrap()
    }

    async fn social(&self, link: &str, f: impl FnOnce(&mut Request)) -> Job {
        let id = self.add(Cmd::AddSocial, link, &self.out(""), f).await;
        self.completed(&id).await
    }
}

/// A feed that says what's in `now`, and that it hasn't changed if so.
async fn feed_server(now: Arc<Mutex<String>>) -> Server {
    serve(move |r| {
        let text = now.lock().unwrap().clone();
        let tag = format!("\"{}\"", text.len());
        if r.path != "/feed" {
            return Reply::ok(format!("sound of {}", r.path));
        }
        if r.header("if-none-match") == tag { Reply::status(304) } else { Reply::ok(text).with("ETag", tag) }
    })
    .await
}

fn youtube_feed(ids: &[&str]) -> String {
    let of = |id: &&str| {
        format!("<entry><yt:videoId>{id}</yt:videoId><title>{id}</title><published>2024-01-02T03:04:05+00:00</published></entry>")
    };
    format!("<feed xmlns:yt=\"y\"><title>K</title>{}</feed>", ids.iter().map(of).collect::<String>())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_channels_feed_saves_the_heavier_check() {
    let rig = sources().await;
    let now = Arc::new(Mutex::new(youtube_feed(&["new"])));
    let srv = feed_server(now.clone()).await;
    let add = Add { link: "http://127.0.0.1:9/playlist/K".into(), output: rig.out("").display().to_string(), ..Default::default() };
    let id = rig.follows(Ask::Add(Box::new(add))).await.remove(0).id;
    rig.follow_now().await;
    let look = async || {
        rig.store.modify_follow(&id, |f| f.due = 1).unwrap();
        rig.follow_now().await;
        rig.store.follow(&id).unwrap()
    };
    rig.store.modify_follow(&id, |f| (f.feed.link, f.playlist) = (srv.url("/feed"), false)).unwrap();
    rig.asked();

    let f = look().await;
    let asked = rig.asked();
    assert!(asked.is_empty() && !f.feed.tag.is_empty() && f.due > 1, "all in the feed is known: {asked:?} {f:?}");
    look().await;
    assert!(rig.asked().is_empty(), "it hasn't changed");
    *now.lock().unwrap() = youtube_feed(&["newer", "new"]);
    look().await;
    assert_eq!(rig.asked().len(), 1);
    // That one isn't on the channel's page, and is no reason to go on asking.
    look().await;
    assert!(rig.asked().is_empty());
    rig.store.modify_follow(&id, |f| f.feed.full = 5).unwrap();
    look().await;
    assert_eq!(rig.asked().len(), 1, "a week later its page is read all the same");
    *now.lock().unwrap() = "gone".into();
    look().await;
    assert_eq!(rig.asked().len(), 1, "without a feed it's as before");
}

#[tokio::test(flavor = "multi_thread")]
async fn hundreds_are_followed_at_once_and_looked_at_one_by_one() {
    let rig = sources().await;
    let id = |n: usize| format!("UC{n:022}");
    let all: Vec<_> = (0..300).map(|n| Listed { id: id(n), name: format!("Channel {n}/{n}") }).collect();
    let i = Import { all, keep: 5, few: vec![id(7)], folders: true, output: rig.out("").display().to_string(), ..Default::default() };
    assert_eq!(rig.follows(Ask::Import(Box::new(i.clone()))).await.len(), 300);
    assert!(rig.follows(Ask::Import(Box::new(i.clone()))).await.is_empty(), "none twice");
    assert!(rig.asked().is_empty(), "YouTube was asked");

    let every = rig.settings().follow_hours * 3600;
    let mut dues: Vec<_> = rig.store.follow_dues().unwrap().into_iter().map(|(_, due)| due).collect();
    dues.sort();
    assert!(dues.windows(2).all(|w| w[1] - w[0] >= every / 400), "{dues:?}");
    assert!(dues[0] > now() && dues[299] <= now() + every);
    let all = rig.store.follows().unwrap();
    let f = all.iter().find(|f| f.link.contains(&id(7))).unwrap();
    assert!(f.keep == 10 && f.output.ends_with("Channel 7⧸7") && f.feed.link.ends_with(&id(7)), "{f:?}");
    assert_eq!(all.iter().filter(|f| f.keep == 5).count(), 299);
    for bad in ["UC1", "UC/../../../../../../etc", "WL"] {
        let i = Import { all: vec![Listed { id: bad.into(), ..Default::default() }], ..Default::default() };
        assert!(rig.follow(Ask::Import(Box::new(i))).await.is_err(), "{bad}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_podcast_is_followed() {
    let rig = sources().await;
    let item = |n: u32, name: &str| {
        format!(
            "<item><title>{name}</title><guid>g{n}</guid><pubDate>0{n} Jan 2024 10:00:00 GMT</pubDate><enclosure url=\"BASE/{n}.mp3\" type=\"audio/mpeg\"/></item>"
        )
    };
    let now = Arc::new(Mutex::new(String::new()));
    let srv = feed_server(now.clone()).await;
    let has = |items: &str| {
        *now.lock().unwrap() = format!("<rss><channel><title>Night</title>{}</channel></rss>", items.replace("BASE", &srv.url("")))
    };
    has(&item(1, "Old"));
    let add =
        Add { link: srv.url("/feed"), output: rig.out("").display().to_string(), without: "trailer".into(), keep: 2, ..Default::default() };
    let f = rig.follows(Ask::Add(Box::new(add))).await.remove(0);
    assert!(f.rss && f.name == "Night" && f.videos.len() == 1 && f.new == 0 && f.without == "trailer", "{f:?}");
    assert!(rig.asked().is_empty(), "yt-dlp has nothing to do with it");

    has(&(item(5, "Five: a/b") + &item(4, "Trailer") + &item(3, "Three") + &item(2, "Two") + &item(1, "Old")));
    let v = rig.follows(Ask::Check { id: f.id.clone() }).await.remove(0);
    let coming = || v.videos.iter().filter(|v| !v.job.is_empty());
    assert_eq!(coming().map(|v| v.title.as_str()).collect::<Vec<_>>(), ["Five: a/b", "Three"], "no more than are kept");
    for v in coming() {
        rig.completed(&v.job).await;
    }
    let file = rig.out("2024-01-05 Five: a⧸b.mp3");
    assert_eq!(fs::read_to_string(&file).unwrap(), "sound of /5.mp3");
    let j = rig.store.job(&v.videos[0].job).unwrap();
    assert_eq!((j.kind, j.options.song.unwrap().album.as_str()), (JobType::Url, "Night"));
    assert!(rig.out("2024-01-03 Three.mp3").exists());

    let to = Change { with: Some("live".into()), ..Default::default() };
    let v = rig.follows(Ask::Change { id: f.id.clone(), to }).await.remove(0);
    assert_eq!((v.with.as_str(), v.without.as_str()), ("live", "trailer"));
    has(&(item(7, "Seven") + &item(6, "Six, LIVE") + &item(5, "Five again")));
    let v = rig.follows(Ask::Check { id: f.id }).await.remove(0);
    let six = v.videos.iter().find(|v| v.title == "Six, LIVE").unwrap();
    rig.until(&six.job, "made room", |_| rig.out("2024-01-06 Six, LIVE.mp3").exists() && !rig.out("2024-01-03 Three.mp3").exists()).await;
    assert!(v.videos.iter().filter(|v| v.title == "Seven" || v.title == "Five again").all(|v| v.job.is_empty()), "{v:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_feed_of_torrents_is_followed() {
    let rig = sources().await;
    let now = Arc::new(Mutex::new("<rss><channel><title>T</title></channel></rss>".to_string()));
    let srv = feed_server(now.clone()).await;
    let add = Add { link: srv.url("/feed"), output: rig.out("").display().to_string(), ..Default::default() };
    let f = rig.follows(Ask::Add(Box::new(add))).await.remove(0);
    let hash = "a".repeat(40);
    *now.lock().unwrap() =
        format!("<rss><channel><title>T</title><item><title>One</title><link>magnet:?xt=urn:btih:{hash}</link></item></channel></rss>");
    let v = rig.follows(Ask::Check { id: f.id }).await.remove(0);
    let j = rig.store.job(&v.videos[0].job).unwrap();
    assert_eq!((j.kind, j.options.from.as_str()), (JobType::Torrent, "T"));
    assert!(j.source.contains(&hash));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_had_is_remembered() {
    let rig = sources().await;
    let link = "https://www.youtube.com/watch?v=aaaaaaaaaa1";
    let j = rig.social(link, |_| ()).await;
    rig.remove(&j.id, true).await.unwrap();
    assert!(!rig.out("aaaaaaaaaa1.mp4").exists());

    // By hand it's said, and downloaded all the same.
    let ask = |f: &dyn Fn(&mut Request)| {
        let mut r = Request {
            source: "https://youtu.be/aaaaaaaaaa1".into(),
            output: rig.out("").display().to_string(),
            ..Request::new(Cmd::AddSocial)
        };
        f(&mut r);
        r
    };
    let r = rig.handle(ask(&|_| ())).await;
    assert!(r.note.starts_with("You've had this before, on "), "{:?}", r.note);
    let id = r.job.unwrap().job.id;
    rig.completed(&id).await;
    assert!(rig.out("aaaaaaaaaa1.mp4").exists());
    assert_eq!(rig.handle(ask(&|r| r.options.part = Some([1.0, 2.0]))).await.note, "", "a part is something else");
    assert_eq!(rig.handle(ask(&|r| r.format = crate::social::AUDIO.into())).await.note, "", "and so is its sound");

    // Again is again, also if its file is gone.
    fs::remove_file(rig.out("aaaaaaaaaa1.mp4")).unwrap();
    assert!(rig.handle(Request { job_id: id.clone(), ..Request::new(Cmd::Retry) }).await.ok);
    rig.completed(&id).await;
    assert!(rig.out("aaaaaaaaaa1.mp4").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_playlist_goes_on_where_it_stopped() {
    let rig = sources().await;
    // One is here, and another was.
    for n in [1, 2] {
        rig.social(&format!("https://www.youtube.com/watch?v=aaaaaaaaaa{n}"), |_| ()).await;
    }
    fs::remove_file(rig.out("aaaaaaaaaa2.mp4")).unwrap();
    rig.asked();
    rig.note("bad", "aaaaaaaaaa4\n");
    rig.note("stops", "");
    let videos = (1..=5).map(|n| format!("aaaaaaaaaa{n}")).collect();
    let p = Playlist { id: String::new(), name: "Slow Trains".into(), videos };
    let i = Import { playlists: vec![p], output: rig.out("").display().to_string(), ..Default::default() };
    assert!(rig.follows(Ask::Import(Box::new(i))).await.is_empty());
    let id = rig.store.jobs().unwrap().into_iter().find(|j| j.options.listed > 0).unwrap().id;
    let j = rig.ended(&id).await;
    assert_eq!(j.status, JobStatus::Failed);
    assert_eq!((j.name().as_str(), j.resolved_paths.len()), ("Slow Trains", 2), "{:?}", j.resolved_paths);

    rig.note("bad", "");
    assert!(rig.handle(Request { job_id: id.clone(), ..Request::new(Cmd::Resume) }).await.ok);
    let j = rig.completed(&id).await;
    let names: Vec<_> = j.resolved_paths.iter().map(|p| paths::base_name(p)).collect();
    assert_eq!(names, ["aaaaaaaaaa2.mp4", "aaaaaaaaaa3.mp4", "aaaaaaaaaa4.mp4", "aaaaaaaaaa5.mp4"]);
    assert_eq!(j.bytes_total, 4 * 24, "all of it, whenever it was downloaded");
    assert!(rig.out("aaaaaaaaaa1.mp4").exists(), "one that's here is left out, and one that's gone isn't");
    let link = "https://www.youtube.com/watch?v=aaaaaaaaaa3";
    assert!(rig.store.had(&crate::store::had::key(link), crate::store::had::Kind::Video).unwrap().is_some());

    let files = || fs::read_dir(rig.dir.path().join("archives")).unwrap().count();
    let before = files();
    rig.remove(&id, false).await.unwrap();
    assert!(files() < before, "its lists go with it");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_song_does_without_a_cover_and_a_part_says_so() {
    let rig = sources().await;
    rig.note("nocover", "");
    let song = Song { title: "Rain 100%".into(), artist: "Anu".into(), ..Default::default() };
    let sound = crate::social::AUDIO;
    let j = rig.social("https://x.example/s1", |r| (r.format, r.options.song) = (sound.into(), Some(song.clone()))).await;
    let asked = rig.asked();
    assert!(asked.len() == 2 && asked[0].contains("--embed-thumbnail") && !asked[1].contains("--embed-thumbnail"), "{asked:?}");
    assert!(asked[1].contains("--embed-metadata") && asked[1].contains("Rain 100"));
    assert!(!rig.out("s1.webp").exists() && j.resolved_paths.len() == 1);

    rig.social("https://x.example/v1", |r| r.options.part = Some([130.0, 340.5])).await;
    let asked = rig.asked().remove(0);
    assert!(asked.contains("--download-sections *130-340.5"), "{asked}");
    assert!(!asked.contains("--force-keyframes-at-cuts"));
    let add = |part| Request {
        source: "https://x.example/v".into(),
        options: JobOptions { part: Some(part), ..Default::default() },
        ..Request::new(Cmd::AddSocial)
    };
    for bad in [[5.0, 5.0], [-1.0, 5.0], [f64::NAN, 1.0], [0.0, f64::INFINITY]] {
        assert!(!rig.handle(add(bad)).await.ok, "{bad:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pictures_of_a_post() {
    let rig = sources().await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    let app: axum::Router = routes(rig.clone());
    tokio::spawn(async move { axum::serve(l, app).await });
    let post = async |path: &str, body: serde_json::Value| {
        let r = reqwest::Client::new().post(format!("{at}{path}")).json(&body).send().await.unwrap();
        (r.status().as_u16(), r.json::<serde_json::Value>().await.unwrap())
    };
    let link = "https://www.instagram.com/p/abc/";
    let (status, p) = post("/api/photos", serde_json::json!({ "links": [link], "cookies_from_browser": "firefox" })).await;
    assert!(status == 200 && p["name"] == "Three days" && p["pictures"] == serde_json::json!([[12, 8], [0, 0]]), "{p}");
    assert!(rig.asked()[0].contains("--cookies-from-browser firefox"));
    assert_eq!(reqwest::get(format!("{at}/api/photos/{}/9", p["key"].as_str().unwrap())).await.unwrap().status(), 404);

    let j = rig.social(link, |r| (r.options.pictures, r.options.chosen) = (true, vec![1, 2])).await;
    assert_eq!((j.bytes_total, j.resolved_paths.len()), (8, 2));
    assert!(rig.asked()[0].contains("--range 1,2"));
    let (_, had) = post("/api/had", serde_json::json!({ "links": [link], "pictures": true })).await;
    assert!(had[0].as_i64().unwrap() > 0);
    let (_, had) = post("/api/had", serde_json::json!({ "links": [link] })).await;
    assert_eq!(had, serde_json::json!([0]), "its video wasn't");

    rig.note("login", "");
    let (status, e) = post("/api/photos", serde_json::json!({ "links": [link] })).await;
    assert!(status == 502 && !e["error"].as_str().unwrap().contains("redirect"), "{e}");
    let id = rig.add(Cmd::AddSocial, link, &rig.out(""), |r| r.options.pictures = true).await;
    let v = rig.until(&id, "failed", |v| v.job.status == JobStatus::Failed).await;
    assert!(crate::refusal::of(&v.job.error_msg).is_some(), "{}", v.job.error_msg);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_export_through_the_page() {
    let rig = sources().await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    let app: axum::Router = routes(rig.clone());
    tokio::spawn(async move { axum::serve(l, app).await });
    let post = async |path: &str, body: String| {
        let r = reqwest::Client::new().post(format!("{at}{path}")).body(body).send().await.unwrap();
        (r.status().as_u16(), r.json::<serde_json::Value>().await.unwrap())
    };
    let id = format!("UC{}", "a".repeat(22));
    let csv = format!("Kanal-ID,Kanal-URL,Kanaltitel\n{id},http://www.youtube.com/channel/{id},\"Tea, etc.\"\n");
    let body = format!("[{{\"name\":\"abos.csv\",\"size\":{}}}]\n{csv}", csv.len());
    let (status, found) = post("/api/takeout", body).await;
    assert_eq!((status, found["channels"][0]["name"].as_str()), (200, Some("Tea, etc.")), "{found}");
    assert_eq!(post("/api/takeout", "[]\n".into()).await.0, 400);
    let start =
        serde_json::json!({ "preset": "1080p", "all": found["channels"], "folders": true, "output": rig.out("").display().to_string() });
    assert_eq!(post("/api/takeout/start", start.to_string()).await, (200, serde_json::json!(1)));
    let f = rig.store.follows().unwrap().remove(0);
    assert!(f.format.contains("1080") && f.output.ends_with("Tea, etc"), "{f:?}");
}
