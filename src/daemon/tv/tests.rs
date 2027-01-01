use std::os::unix::fs::PermissionsExt;

use super::{
    super::tests::{Rig, rig},
    *,
};
use crate::{
    store::Settings,
    testutil::{Reply as Rep, serve},
};

/// ffmpeg and ffprobe as scripts: a channel is a few bytes over and over,
/// and what's kept of it the same bytes with "kept" before them.
fn tools(rig: &Rig, channel: &str) {
    let dir = rig.dir.path().join("tools");
    std::fs::create_dir_all(&dir).unwrap();
    let ffmpeg = format!(
        r#"#!/bin/sh
echo "$*" >> {}/asked
case "$*" in
*pipe:1*) {channel} ;;
*) in=$(echo "$*" | sed 's/.* -i \(.*\) -map 0:v.*/\1/'); for out; do :; done; (printf kept; cat "$in") > "$out" ;;
esac
"#,
        dir.display()
    );
    let probe = "#!/bin/sh\necho '{\"streams\":[{\"codec_type\":\"video\",\"codec_name\":\"h264\"}]}'\n";
    for (name, script) in [("ffmpeg", ffmpeg.as_str()), ("ffprobe", probe)] {
        std::fs::write(dir.join(name), script).unwrap();
        std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = rig.tv.tools.set(dir);
}

async fn with_channel(rig: &Rig, url: &str) -> i64 {
    let list = format!("#EXTINF:-1 group-title=\"News\",City/News\n{url}\n#EXTINF:-1,Two\n{url}2\n");
    rig.tv.list.add_file("Home TV", "", list.into()).await.unwrap();
    rig.tv.list.channels(&Which::default(), 0, 1, None).unwrap().1[0].id
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "waiting until {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn records_until_it_is_stopped() {
    let rig = rig().await;
    // It breaks off again and again.
    tools(&rig, "printf abc; sleep 0.1");
    let id = with_channel(&rig, "http://127.0.0.1:1/x").await;
    let dir = rig.dir.path().join("out");
    let j = rig.record(id, 0, 0, "The 5 o'clock: news", dir.to_str().unwrap()).unwrap();
    assert_eq!(rig.record(id, 0, 0, "", "").unwrap().id, j.id, "it's being recorded already");
    let name = paths::base_name(&j.output);
    assert!(name.starts_with("City News - The 5 o'clock news 20") && name.ends_with(".mp4"), "{name}");
    until("it has gone on after breaking off", || std::fs::metadata(unfinished(&j)).is_ok_and(|m| m.len() >= 6)).await;
    assert_eq!(recording(&rig)[id.to_string()], j.id.as_str());

    let after = rig.pause(&j.id).await.unwrap();
    assert_eq!((after.status, after.error_msg.as_str()), (JobStatus::Completed, ""));
    let got = std::fs::read_to_string(&j.output).unwrap();
    assert!(got.starts_with("keptabcabc") && after.bytes_total == got.len() as i64, "{got}");
    assert!(!unfinished(&j).exists() && recording(&rig).as_object().unwrap().is_empty());
    assert!(rig.retry(&j.id).await.is_err() && FsPath::new(&j.output).exists(), "it can't be had again");
    rig.remove(&j.id, true).await.unwrap();
    assert!(!FsPath::new(&j.output).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recording_ends_on_time() {
    let rig = rig().await;
    tools(&rig, "printf abc; exec sleep 60");
    let id = with_channel(&rig, "http://127.0.0.1:1/x").await;
    let j = rig.record(id, 0, now() + 2, "", rig.dir.path().to_str().unwrap()).unwrap();
    until("its time is over", || rig.store.job(&j.id).unwrap().status == JobStatus::Completed).await;
    assert_eq!(std::fs::read_to_string(&j.output).unwrap(), "keptabc");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_programme_to_come_waits_for_its_time_and_for_nothing_else() {
    let rig = rig().await;
    tools(&rig, "printf abc; exec sleep 60");
    let id = with_channel(&rig, "http://127.0.0.1:1/x").await;
    let out = rig.dir.path().to_str().unwrap().to_string();
    rig.set(|s| (s.max_concurrent, s.hours_on, s.hours_from, s.hours_to) = (1, true, 0, 0));
    let (from, to) = (now() + 3, now() + 6);
    let j = rig.record(id, from, to, "Weather", &out).unwrap();
    assert_eq!((j.status, rig.record(id, from, to, "Weather", &out).unwrap().id), (JobStatus::Queued, j.id.clone()));
    assert_eq!(planned(&rig)[0]["start"], from);
    assert!(recording(&rig).as_object().unwrap().is_empty());
    // What's on now can be recorded all the same, and takes the only place.
    let other = rig.record(id, 0, 0, "", &out).unwrap();
    assert_ne!(other.id, j.id);
    until("it has been recorded", || rig.store.job(&j.id).unwrap().status == JobStatus::Completed).await;
    assert_eq!(std::fs::read_to_string(&j.output).unwrap(), "keptabc");
    assert_eq!(rig.store.job(&other.id).unwrap().status, JobStatus::Active);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_converted_is_kept_as_it_was_sent() {
    let rig = rig().await;
    tools(&rig, "printf abc; exec sleep 60");
    let broken = rig.dir.path().join("tools/ffprobe");
    std::fs::write(&broken, "#!/bin/sh\nexit 1\n").unwrap();
    let id = with_channel(&rig, "http://127.0.0.1:1/x").await;
    let j = rig.record(id, 0, 0, "", rig.dir.path().to_str().unwrap()).unwrap();
    until("there's something", || std::fs::metadata(unfinished(&j)).is_ok_and(|m| m.len() == 3)).await;
    let after = rig.pause(&j.id).await.unwrap();
    assert!(after.output.ends_with(".ts") && after.status == JobStatus::Completed);
    assert_eq!(std::fs::read_to_string(&after.output).unwrap(), "abc");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_and_its_channels() {
    let srv = serve(|r| match r.path.as_str() {
        "/list" => Rep::ok(format!("#EXTINF:-1 group-title=\"News\",City News\nhttp://{}/live/me/secret/1.m3u8\n", r.header("host"))),
        "/live/me/secret/1.m3u8" => Rep::ok("#EXTM3U\n#EXTINF:4,\na.ts\n"),
        "/live/me/secret/a.ts" => Rep::ok("picture"),
        _ => Rep::status(404),
    })
    .await;
    let rig = rig().await;
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    rig.apply_settings(Settings { webui: true, webui_port: port.into(), ..rig.settings() }).await.unwrap();
    let cookie = format!("godl_web={}", crate::webui::token(rig.dir.path()).unwrap());
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let call = async |method: &str, path: &str, body: Value| {
        let r = client.request(method.parse().unwrap(), format!("{base}{path}")).header("cookie", &cookie);
        let r = if body.is_null() { r } else { r.json(&body) }.send().await.unwrap();
        let status = r.status().as_u16();
        let text = r.text().await.unwrap();
        assert!(!text.contains("secret") && !text.contains("/list"), "{path} tells: {text}");
        (status, serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text)))
    };
    assert_eq!(call("GET", "/api/tv", Value::Null).await.1["lists"], json!([]));
    let (status, e) = call("POST", "/api/tv/lists", json!({ "address": srv.url("/none") })).await;
    assert_eq!((status, e["error"].as_str()), (502, Some("the server answered 404 Not Found")));
    let (_, new) = call("POST", "/api/tv/lists", json!({ "name": "Home TV", "address": srv.url("/list") })).await;
    let all = call("GET", "/api/tv", Value::Null).await.1;
    assert_eq!((&all["lists"][0]["name"], &all["total"], &all["groups"]), (&json!("Home TV"), &json!(1), &json!([["News", 1]])));
    let id = all["picks"][0]["id"].as_i64().unwrap();
    call("POST", &format!("/api/tv/channels/{id}/star"), json!({ "on": true })).await;
    assert_eq!(call("GET", "/api/tv/channels?starred=1&hours=3", Value::Null).await.1["total"], 1);
    assert_eq!(call("GET", &format!("/api/tv/channels/{id}?dir=next"), Value::Null).await.1["name"], "City News");
    assert_eq!(call("GET", "/api/tv/channels/77", Value::Null).await.0, 404);
    assert_eq!(call("GET", &format!("/api/tv/logo/{id}"), Value::Null).await.0, 404);

    // As Apple's browsers play it: its own playlist, by godl's names.
    let (_, open) = call("POST", "/api/play/open", json!({ "kind": "channel", "channel": id, "hls": true })).await;
    let hls = open["hls"].as_str().unwrap();
    assert_eq!((&open["live"], &open["name"], &open["direct"]), (&json!(true), &json!("City News"), &json!(false)));
    let (_, list) = call("GET", hls, Value::Null).await;
    assert_eq!(list, "#EXTM3U\n#EXTINF:4,\npart-1.ts\n");
    assert_eq!(call("GET", &hls.replace("live.m3u8", "part-1.ts"), Value::Null).await.1, "picture");
    assert_eq!(call("GET", &hls.replace("live.m3u8", "part-2.ts"), Value::Null).await.0, 404);

    // As a TV is told of it, which has no login.
    let (_, link) = call("POST", &format!("/api/play/{}/link", open["id"].as_str().unwrap()), json!({})).await;
    assert_eq!((&link["live"], &link["remote"]), (&json!(true), &json!(true)));
    let r = reqwest::get(format!("{base}{}", link["hls"].as_str().unwrap())).await.unwrap();
    assert_eq!((r.status().as_u16(), &r.headers()["access-control-allow-origin"]), (200, &header::HeaderValue::from_static("*")));
    let ts = client.head(format!("{base}{}", link["stream"].as_str().unwrap())).send().await.unwrap();
    assert_eq!(ts.headers()["content-type"], "video/mp2t");

    assert_eq!(call("DELETE", &format!("/api/tv/lists/{}", new["id"]), Value::Null).await.0, 200);
    let (status, e) = call("POST", "/api/play/open", json!({ "kind": "channel", "channel": id })).await;
    assert_eq!((status, e["error"].as_str()), (502, Some("that channel is no longer in your list")));
    rig.close_web().await;
}
