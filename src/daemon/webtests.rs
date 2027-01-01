//! The web interface end to end, over HTTP.

use serde_json::{Value, json};

use super::{tests::*, webapi::AddForm, *};
use crate::testutil::{self, Reply};

fn free_port() -> i64 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().into()
}

/// The page's side of a running interface.
pub(super) struct Browser {
    pub base: String,
    cookie: String,
}

impl Browser {
    pub async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let r = reqwest::Client::new().request(method.parse().unwrap(), format!("{}{path}", self.base)).header("cookie", &self.cookie);
        let r = if body.is_null() { r } else { r.json(&body) };
        let r = r.send().await.unwrap();
        (r.status().as_u16(), r.json().await.unwrap())
    }
}

pub(super) async fn web(rig: &Rig) -> Browser {
    let port = free_port();
    rig.apply_settings(Settings { webui: true, webui_port: port, ..rig.settings() }).await.unwrap();
    let token = crate::webui::token(rig.dir.path()).unwrap();
    Browser { base: format!("http://127.0.0.1:{port}"), cookie: format!("godl_web={token}") }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_web_interface_follows_the_settings() {
    let rig = rig().await;
    let port = free_port();
    let status = async |port: i64| reqwest::get(format!("http://127.0.0.1:{port}/")).await.map_or(0, |r| r.status().as_u16());
    let apply = async |f: &dyn Fn(&mut Settings)| {
        let mut s = rig.settings();
        f(&mut s);
        rig.apply_settings(s).await.map_err(|e| format!("{e:#}"))
    };
    assert_eq!(status(port).await, 0);
    apply(&|s| (s.webui, s.webui_port) = (true, port)).await.unwrap();
    assert_eq!(status(port).await, 401);

    assert!(apply(&|s| s.webui_network = true).await.unwrap_err().contains("needs a username and a password"));
    assert!(apply(&|s| s.webui_port = 70000).await.unwrap_err().contains("between 1 and 65535"));
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy = taken.local_addr().unwrap().port().into();
    let e = apply(&|s| s.webui_port = busy).await.unwrap_err();
    assert!(e.starts_with("starting the web interface: listening on 127.0.0.1:"), "{e}");
    assert_eq!((rig.settings().webui_port, rig.store.settings().unwrap().webui_port), (port, port), "a refused change was saved");
    assert_eq!(status(port).await, 401, "a refused change took the interface down");

    // The same port, for others too, encrypted.
    let open = |s: &mut Settings| {
        (s.webui_network, s.webui_https) = (true, true);
        (s.webui_username, s.webui_password) = ("alice".into(), "pw".into());
    };
    apply(&open).await.unwrap();
    let c = reqwest::Client::builder().tls_danger_accept_invalid_certs(true).build().unwrap();
    let url = format!("https://127.0.0.1:{port}");
    assert_eq!(c.get(&url).send().await.unwrap().status(), 401);
    assert_eq!(c.get(&url).basic_auth("alice", Some("pw")).send().await.unwrap().status(), 200);
    let cert = c.get(format!("{url}{}", crate::webui::CERT_PATH)).send().await.unwrap();
    assert_eq!(cert.headers()["content-type"], "application/x-x509-ca-cert");
    assert!(cert.text().await.unwrap().contains("BEGIN CERTIFICATE"));

    apply(&|s| s.webui = false).await.unwrap();
    // Not on a connection from before, which may still be closing.
    testutil::closed(&format!("127.0.0.1:{port}")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_settings_page() {
    let rig = rig().await;
    rig.set(|s| (s.webui_https, s.webui_password, s.torbox_api_key) = (true, "hunter2".into(), "key-1".into()));
    let b = web(&rig).await;
    let (_, state) = b.call("GET", "/api/state", Value::Null).await;
    assert!(!state.to_string().contains("hunter2") && !state.to_string().contains("key-1"));
    let mut s = state["settings"].clone();
    assert!(s["webui_password_set"] == true && s["torbox_key_set"] == true);
    assert_eq!(state["presets"].as_array().unwrap().len(), crate::social::PRESETS.len());

    // Saving something else changes nothing the page can't see.
    s["max_concurrent"] = 4.into();
    s["webui_password"] = "".into();
    let (status, saved) = b.call("PUT", "/api/settings", s.clone()).await;
    assert!(status == 200 && saved["max_concurrent"] == 4, "{saved}");
    let now = rig.settings();
    assert!(now.webui_https && now.webui_password == "hunter2" && now.torbox_api_key == "key-1");

    // A page from before there was a choice doesn't undo it.
    s["follow_hours"] = 6.into();
    s["follow_auto"] = false.into();
    assert_eq!(b.call("PUT", "/api/settings", s.clone()).await.1["follow_hours"], 6);
    for k in ["follow_hours", "follow_auto"] {
        s.as_object_mut().unwrap().remove(k);
    }
    assert_eq!(b.call("PUT", "/api/settings", s.clone()).await.1["follow_auto"], false, "a page from before leaves it");
    assert_eq!(b.call("PUT", "/api/settings", s.clone()).await.1["follow_hours"], 6);

    (s["site_gentle"], s["site_gap"]) = (true.into(), 45.into());
    assert_eq!(b.call("PUT", "/api/settings", s.clone()).await.1["site_gap"], 45);
    s.as_object_mut().unwrap().retain(|k, _| !k.starts_with("site_"));
    let (_, saved) = b.call("PUT", "/api/settings", s.clone()).await;
    assert!(saved["site_gentle"] == true && saved["site_gap"] == 45 && saved["site_at_once"] == 2, "{saved}");

    s["torbox_key_clear"] = true.into();
    s["global_rate_limit"] = "fast".into();
    assert_eq!(b.call("PUT", "/api/settings", s.clone()).await.0, 400);
    s["global_rate_limit"] = " 2M ".into();
    // Switching itself off, the interface still gets to say so.
    s["webui"] = false.into();
    let (status, saved) = b.call("PUT", "/api/settings", s).await;
    assert!(status == 200 && saved["webui"] == false && saved["torbox_key_set"] == false, "{saved}");
    testutil::closed(b.base.trim_start_matches("http://")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn downloading_and_playing_from_the_page() {
    let (rig, srv) = (rig().await, file_server(body(5000)).await);
    let b = web(&rig).await;
    let out = paths::to_string(&rig.out("clip.mp4"));
    let form = json!({
        "type": "url", "links": [srv.url("/clip.mp4"), "  # a comment", " "], "output": out,
        "headers": ["Authorization: Bearer topsecret"], "cookie": "a=b",
    });
    let (_, r) = b.call("POST", "/api/jobs", form).await;
    assert_eq!(r["failed"], json!([]));
    let id = r["started"][0].as_str().unwrap().to_string();
    rig.completed(&id).await;

    let payload = String::from_utf8(rig.web_payload()).unwrap();
    assert!(payload.contains(r#""status":"completed""#) && payload.contains(r#""share":null"#), "{payload}");
    assert!(payload.contains(r#""fresh":true"#) && !payload.contains("watched") && !payload.contains("retry"), "{payload}");
    assert!(!payload.contains("topsecret") && !payload.contains("a=b") && !payload.contains('\n'));

    let files = format!("/api/jobs/{id}/files");
    assert_eq!(b.call("GET", &files, Value::Null).await.1, json!({ "files": [{ "name": "clip.mp4", "size": 5000 }] }));
    let (_, r) = b.call("GET", &format!("/api/jobs/{id}/details"), Value::Null).await;
    assert_eq!(r["files"][0]["path"], "clip.mp4");
    let play = async |v| rig.resolve_media(serde_json::from_value(v).unwrap()).await;
    let src = play(json!({ "kind": "job", "job": id })).await.unwrap();
    assert!(src.name == "clip.mp4" && format!("{src:?}").contains(&format!("{out:?}")), "{src:?}");
    let place = src.place.unwrap();
    assert_eq!((place.job.as_str(), place.file.as_str(), place.at), (&id[..], "clip.mp4", 0.0));
    rig.store.modify_job(&id, |j| j.options.leave("clip.mp4", 90.0, 200.0)).unwrap();
    let payload = String::from_utf8(rig.web_payload()).unwrap();
    assert!(!payload.contains("fresh") && payload.contains(r#""watched":{"at":90.0,"file":"clip.mp4","length":200.0}"#), "{payload}");
    assert_eq!(play(json!({ "kind": "job", "job": id })).await.unwrap().place.unwrap().at, 90.0);
    assert!(play(json!({ "kind": "job", "job": id, "file": "clip.mp4" })).await.is_ok());
    for other in ["clip", "../clip.mp4", "/etc/passwd"] {
        assert!(play(json!({ "kind": "job", "job": id, "file": other })).await.is_err(), "{other}");
    }
    assert!(play(json!({ "kind": "disk", "path": "/etc/passwd" })).await.is_err());

    let act = |action: &str| json!({ "ids": [id, "nope"], "action": action, "purge": true });
    for all in ["pause-all", "resume-all"] {
        assert_eq!(b.call("POST", "/api/jobs/action", act(all)).await, (200, json!({ "ok": 0, "failed": [], "note": "" })));
    }
    assert_eq!(b.call("POST", "/api/jobs/action", act("seen")).await.1["ok"], 1);

    // All of them at once, whichever those are.
    rig.store.modify_job(&id, |j| j.options.fresh = true).unwrap();
    assert!(String::from_utf8(rig.web_payload()).unwrap().contains(r#""fresh":true"#));
    for n in [1, 0] {
        assert_eq!(b.call("POST", "/api/jobs/action", json!({ "action": "seen-all" })).await, (200, json!({ "ok": n, "failed": [] })));
        assert!(!rig.store.job(&id).unwrap().options.fresh && !String::from_utf8(rig.web_payload()).unwrap().contains("fresh"));
    }
    let (_, r) = b.call("POST", "/api/jobs/action", act("remove")).await;
    assert!(r["ok"] == 1 && r["failed"][0]["source"] == "nope", "{r}");
    assert!(!rig.out("clip.mp4").exists());
    assert_eq!(b.call("POST", "/api/jobs/action", act("explode")).await.0, 400);
    assert_eq!(b.call("GET", &files, Value::Null).await.0, 409);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_seen_before_it_is_downloaded() {
    let (rig, srv) = (rig().await, file_server(body(5000)).await);
    let b = web(&rig).await;
    let look = async |link: &str| b.call("POST", "/api/preview", json!({ "type": "url", "links": [link] })).await;
    let link = srv.url("/get/My%20file");
    assert_eq!(look(&link).await, (200, json!({ "name": "My file", "size": 5000, "page": false })));
    assert_eq!(look("magnet:?x").await.0, 400);
    assert_eq!(look("http://127.0.0.1:1/x").await.0, 502);
    // What it was called then is what it's called now.
    let form = json!({ "type": "url", "links": [link], "output": paths::to_string(&rig.out("")), "title": "../My file.zip" });
    let (_, r) = b.call("POST", "/api/jobs", form).await;
    rig.completed(r["started"][0].as_str().unwrap()).await;
    assert!(rig.out("My file.zip").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_added_and_browsed_from_the_page() {
    let files = dav(vec![("/film.mkv", body(100)), ("/Sub/x.bin", body(10))]);
    let srv = serve(move |q| files(&q)).await;
    let rig = rig().await;
    let b = web(&rig).await;
    let new = |name: &str| json!({ "name": name, "url": srv.url("/dav"), "username": "u", "password": "p" });
    assert_eq!(b.call("POST", "/api/connections", new("my nas")).await.0, 400);
    let (_, r) = b.call("POST", "/api/connections", new("nas")).await;
    assert!(r[0]["name"] == "nas" && r[0].get("password").is_none(), "{r}");
    let (_, r) = b.call("GET", "/api/webdav/list?conn=nas&path=", Value::Null).await;
    let names: Vec<_> = r["entries"].as_array().unwrap().iter().map(|e| (e["name"].as_str().unwrap(), e["dir"] == true)).collect();
    assert_eq!((names, &r["path"]), (vec![("Sub", true), ("film.mkv", false)], &"/".into()));
    let want = json!({ "conn": "nas", "paths": ["/film.mkv"], "output": paths::to_string(&rig.out("dl")) });
    let (_, r) = b.call("POST", "/api/webdav/download", want).await;
    rig.completed(r["started"][0].as_str().unwrap()).await;
    assert!(rig.out("dl/film.mkv").exists());
    let film = serde_json::from_value(json!({ "kind": "webdav", "conn": "nas", "path": "/film.mkv" })).unwrap();
    let src = rig.resolve_media(film).await.unwrap();
    assert_eq!((src.name.as_str(), src.auth.as_str()), ("film.mkv", "Basic dTpw"));
    assert_eq!(b.call("DELETE", "/api/connections/nas", Value::Null).await, (200, json!([])));
    assert_eq!(b.call("DELETE", "/api/connections/nas", Value::Null).await.0, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn sharing_a_folder_from_the_page() {
    let rig = rig().await;
    let b = web(&rig).await;
    let form = |host: &str| json!({ "dir": paths::to_string(&rig.out("")), "host": host, "port": free_port() });
    let (status, r) = b.call("POST", "/api/share", form("")).await;
    assert!(status == 400 && r["error"].as_str().unwrap().contains("without a password"), "{r}");
    assert_eq!(b.call("GET", "/api/share/password", Value::Null).await.0, 404);
    let mut protected = form("127.0.0.1");
    protected["password"] = "let me in".into();
    let (_, r) = b.call("POST", "/api/share", protected).await;
    let url = r["urls"][0].as_str().unwrap().to_string();
    assert_eq!(reqwest::get(&url).await.unwrap().status(), 401);
    let feed = String::from_utf8(rig.web_payload()).unwrap();
    assert!(r["protected"] == true && !feed.contains("let me in"), "{feed}");
    assert_eq!(b.call("GET", "/api/share/password", Value::Null).await.1["password"], "let me in");
    // Changed while it's open, which nobody using it notices.
    assert!(!rig.of_share(|s| s.allows_write()).unwrap());
    let (_, changed) = b.call("PUT", "/api/share", json!({ "allow_write": true })).await;
    assert!(changed["allow_write"] == true && changed["urls"] == r["urls"] && rig.of_share(|s| s.allows_write()).unwrap());
    let code = async |i: usize| {
        let r = reqwest::Client::new().get(format!("{}/api/share/qr?i={i}", b.base)).header("cookie", &b.cookie).send().await.unwrap();
        (r.headers()["content-type"].to_str().unwrap().to_string(), r.text().await.unwrap())
    };
    let (kind, svg) = code(0).await;
    assert!(kind == "image/svg+xml" && Some(svg) == crate::qr::svg(&rig.of_share(|s| s.link(&url)).unwrap()));
    assert!(code(9).await.1.contains("no such address"));
    b.call("DELETE", "/api/share", Value::Null).await;
    assert_eq!(b.call("PUT", "/api/share", json!({ "allow_write": true })).await.0, 404);

    let (_, r) = b.call("POST", "/api/share", form("127.0.0.1")).await;
    let url = r["urls"][0].as_str().unwrap().to_string();
    assert_eq!(reqwest::get(&url).await.unwrap().status(), 200);
    let payload: Value = serde_json::from_slice(&rig.web_payload()).unwrap();
    assert_eq!(payload["share"], r);
    let (_, r) = b.call("POST", "/api/share", form("127.0.0.1")).await;
    assert!(r["error"].as_str().unwrap().starts_with("already sharing"));
    b.call("DELETE", "/api/share", Value::Null).await;
    assert!(rig.share_state().is_none());
    testutil::closed(url.trim_start_matches("http://").trim_end_matches('/')).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_torrent_file_sent_by_the_browser() {
    let rig = rig().await;
    let b = web(&rig).await;
    let send = async |name: &str, data: Vec<u8>| {
        let r = reqwest::Client::new().post(format!("{}/api/torrent/upload?name={name}", b.base)).header("cookie", &b.cookie);
        let r = r.body(data).send().await.unwrap();
        (r.status().as_u16(), r.json::<Value>().await.unwrap())
    };
    let (_, r) = send("..%2F..%2Fmy%20film.torrent", b"d4:infoe".into()).await;
    let path = PathBuf::from(r["path"].as_str().unwrap());
    assert_eq!(path.parent().unwrap(), rig.dir.path().join("uploads"));
    assert!(path.to_str().unwrap().ends_with("-my_film.torrent"));
    assert_eq!(std::fs::read(path).unwrap(), b"d4:infoe");
    for bad in [vec![], b"<html>".to_vec(), vec![b'd'; (16 << 20) + 1]] {
        assert_eq!(send("a.torrent", bad).await.0, 400);
    }
}

/// Most sites hand out a link to one.
#[tokio::test(flavor = "multi_thread")]
async fn a_torrent_from_a_link() {
    let (rig, seed) = (rig().await, crate::torrent::tests::seed().await);
    let b = web(&rig).await;
    let data = std::fs::read(&seed.torrent).unwrap();
    let srv = serve(move |r| match &r.path[..] {
        "/My%20Show.torrent" => Reply::ok(data.clone()),
        "/page.torrent" => Reply::ok("<html>"),
        _ => Reply::status(404),
    })
    .await;
    let list = async |path: &str| b.call("POST", "/api/torrent/files", json!({ "source": srv.url(path) })).await.1;
    let r = list("/My%20Show.torrent?id=7").await;
    assert!(r["name"] == "Show" && r["files"].as_array().unwrap().len() == 3, "{r}");
    let path = r["source"].as_str().unwrap().to_string();
    assert!(path.ends_with("-My_Show.torrent"), "{path}");
    assert_eq!(list("/page.torrent").await["error"], "that isn't a .torrent file");
    assert_eq!(list("/gone.torrent").await["error"], "fetching the .torrent: the server answered 404 Not Found");

    let form = json!({ "type": "torrent", "links": [srv.url("/My%20Show.torrent")], "output": paths::to_string(&rig.out("")) });
    let (_, r) = b.call("POST", "/api/jobs", form).await;
    rig.until(r["started"][0].as_str().unwrap(), "known by its name", |v| !v.job.resolved_paths.is_empty()).await;
    let payload: Value = serde_json::from_slice(&rig.web_payload()).unwrap();
    let job = &payload["jobs"][0];
    assert_eq!((job["name"].as_str(), job["source"].as_str()), (Some("Show"), Some(&path[..])), "{payload}");
}

#[tokio::test]
async fn the_new_download_form() {
    let rig = rig().await;
    let out = || paths::to_string(&rig.out("new"));
    let form = |kind: &str, links: &[&str]| AddForm {
        kind: kind.into(),
        links: links.iter().map(|l| l.to_string()).collect(),
        output: out(),
        ..Default::default()
    };
    let social = AddForm { preset: "720p".into(), rate: "2M".into(), ..form("social", &[" https://a/watch ", "", "# no", "https://b"]) };
    let r = social.requests().await.unwrap();
    assert_eq!((r.len(), r[0].cmd, r[0].source.as_str(), r[0].limit_rate), (2, Cmd::AddSocial, "https://a/watch", 2 << 20));
    assert!(!r[0].format.is_empty() && r[0].output == out() && rig.out("new").is_dir());

    let limits =
        AddForm { torrent_files: "1,3-4".into(), seed_ratio: 1.5, seed_time: "1h30m".into(), via: "p2p".into(), ..Default::default() };
    let t = AddForm { kind: "torrent".into(), links: vec![MAGNET.into()], output: out(), ..limits };
    let o = t.requests().await.unwrap().remove(0).options;
    assert_eq!((o.torrent_files.as_str(), o.seed_ratio, o.seed_time_sec, o.via.as_str()), ("1,3-4", 1.5, 5400, "p2p"));

    let known = AddForm { title: " A talk ".into(), single: Some(true), ..form("social", &["https://a/watch?v=1&list=2"]) };
    let o = known.requests().await.unwrap().remove(0).options;
    assert!(o.title == "A talk" && o.single);
    // Each of several albums comes in full, whichever of its songs the link is to.
    let album = "https://music.youtube.com/watch?v=1&list=OLAK5uy_";
    let links =
        [&format!("{album}a")[..], &format!("{album}b"), "https://youtube.com/watch?v=1&list=PL2", "https://youtube.com/playlist?list=PL2"];
    let alone = async |single| {
        let all = AddForm { single, ..form("social", &links) }.requests().await.unwrap();
        all.iter().map(|r| r.options.single).collect::<Vec<_>>()
    };
    assert_eq!(alone(None).await, [false, false, true, false]);
    assert_eq!(alone(Some(false)).await, [false; 4]);
    let r = form("url", &["https://a/x.bin", "https://b/x.bin"]).requests().await.unwrap();
    assert_eq!(r[1].output, paths::to_string(&rig.out("new").join("x (2).bin")));
    assert_eq!(r[0].concurrency, 4);

    let url = || form("url", &["https://a/b.c"]);
    let torrent = || form("torrent", &[MAGNET]);
    for (why, bad) in [
        ("no links", form("url", &["#"])),
        ("rate", AddForm { rate: "fast".into(), ..url() }),
        ("checksum", AddForm { sha256: "abc".into(), ..url() }),
        ("checksum for two", AddForm { sha256: "a".repeat(64), ..form("url", &["https://a/b.c", "https://a/d.c"]) }),
        ("header", AddForm { headers: vec!["no colon".into()], ..url() }),
        ("cookies file", AddForm { cookies_file: out() + "/nope", ..url() }),
        ("files", AddForm { torrent_files: "5-2".into(), ..torrent() }),
        ("seed time", AddForm { seed_time: "soon".into(), ..torrent() }),
        ("seed time without a unit", AddForm { seed_time: "30".into(), ..torrent() }),
        ("seed ratio", AddForm { seed_ratio: -1.0, ..torrent() }),
        ("type", form("ftp", &["x"])),
        ("quality", AddForm { preset: "8k".into(), ..form("social", &["https://a"]) }),
    ] {
        assert!(bad.requests().await.is_err(), "{why}");
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn following_from_the_page() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let rig = rig().await;
    let b = web(&rig).await;
    let face = testutil::serve(|r| Reply::file(&r, &b"face"[..].into())).await;
    let exe = rig.dir.path().join("yt-dlp");
    let list = json!({ "title": "K - Videos", "channel": "K", "thumbnails": [{ "url": face.url("/k.png"), "id": "avatar" }],
        "entries": [{ "id": "1", "url": "https://x.example/1", "title": "One" }] });
    fs::write(&exe, format!("#!/bin/sh\necho '{list}'\n")).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    rig.follower.exe.set(exe).unwrap();

    let link = face.url("/playlist/k");
    let (status, f) = b.call("POST", "/api/follows", json!({ "links": [link], "preset": "720p", "keep": 10 })).await;
    assert!(status == 200 && f[0]["quality"] == "720p" && f[0]["keep"] == 10 && f[0]["auto"] == true && f[0]["tell"] == true, "{f}");
    let (status, again) = b.call("POST", "/api/follows", json!({ "links": [link] })).await;
    assert!(status == 400 && again["error"].as_str().unwrap().contains("already"), "{again}");
    assert_eq!(b.call("POST", "/api/follows", json!({ "links": [] })).await.0, 400);

    let id = &f[0]["id"];
    let (_, f) = b.call("POST", "/api/follows/do", json!({ "do": "change", "id": id, "auto": false, "format": "" })).await;
    assert!(f[0]["auto"] == false && f[0]["quality"] == "best" && f[0]["keep"] == 10, "{f}");
    assert_eq!(b.call("GET", "/api/follows/nobody/picture", Value::Null).await.0, 404);
    assert_eq!(b.call("POST", "/api/follows/do", json!({ "do": "change", "id": id, "keep": -1 })).await.0, 400);
    assert_eq!(b.call("POST", "/api/follows/do", json!({ "do": "remove", "id": id })).await.0, 200);
    assert_eq!(b.call("GET", "/api/follows", Value::Null).await.1, json!([]));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn what_a_video_site_refuses() {
    let rig = rig().await;
    let exe = rig.dir.path().join("yt-dlp");
    let script = b"#!/bin/sh\necho 'ERROR: [youtube] a: Private video. Use --cookies-from-browser or --cookies' >&2; exit 1\n";
    crate::ghrelease::write_executable(&exe, &script[..]).unwrap();
    rig.follower.exe.set(exe).unwrap();
    let b = web(&rig).await;
    let (_, state) = b.call("GET", "/api/state", Value::Null).await;
    assert!(state["browsers"].is_array() && state["settings"]["sign_in_with"] == "", "{state}");

    let id = rig.add(Cmd::AddSocial, "https://youtu.be/a", &rig.out(""), |_| {}).await;
    rig.until(&id, "failed", |v| v.job.status == JobStatus::Failed).await;
    let payload: Value = serde_json::from_slice(&rig.web_payload()).unwrap();
    let j = &payload["jobs"][0];
    assert!(j["refused"] == "account" && j["why"] == "This video needs an account", "{j}");
    assert_eq!(j["refusal"][2], "Private video");
    let (status, r) = b.call("POST", "/api/jobs/action", json!({ "ids": [], "action": "retry-refused" })).await;
    assert!(status == 200 && r["ok"] == 1, "{r}");

    // Only one of the names, and no more than that.
    let mut s = state["settings"].clone();
    s["sign_in_with"] = "firefox:/home/me".into();
    assert_eq!(b.call("PUT", "/api/settings", s.clone()).await.0, 400);
    s["sign_in_with"] = "firefox".into();
    assert_eq!(b.call("PUT", "/api/settings", s.clone()).await.1["sign_in_with"], "firefox");
    // A page from before there was a choice doesn't undo it.
    s.as_object_mut().unwrap().remove("sign_in_with");
    assert_eq!(b.call("PUT", "/api/settings", s).await.1["sign_in_with"], "firefox");
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_on_the_tv() {
    let rig = rig().await;
    let w = web(&rig).await;
    assert_eq!(w.call("DELETE", "/api/cast", Value::Null).await, (200, json!({ "was": null })));
    let (status, r) = w.call("POST", "/api/cast/do", json!({ "do": "seek", "to": 12 })).await;
    assert_eq!((status, r["error"].as_str().unwrap()), (502, "nothing is on the TV"));
    assert_eq!(w.call("POST", "/api/cast/do", json!({ "do": "explode" })).await.0, 400);
    assert_eq!(w.call("POST", "/api/cast", json!({ "tv": "x" })).await.0, 409);
    assert_eq!(
        w.call("POST", "/api/cast", json!({ "tv": "x", "session": "gone", "at": 3.5, "subs": null, "title": "t", "play": {} })).await.0,
        404
    );
    let feed: Value = serde_json::from_slice(&rig.web_payload()).unwrap();
    assert_eq!(feed["cast"], Value::Null);
    let r = reqwest::Client::new().get(format!("{}/api/cast/tvs", w.base)).send().await.unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_daemons_connect_and_send_from_the_page() {
    let (a, b) = (rig().await, rig().await);
    for r in [&a, &b] {
        r.start_devices().await;
    }
    let (pa, pb) = (web(&a).await, web(&b).await);
    let post = async |p: &Browser, path: &str, body: Value| {
        let (status, v) = p.call("POST", path, body).await;
        assert_eq!(status, 200, "{path}: {v}");
        v
    };
    assert_eq!(pa.call("PUT", "/api/devices", json!({ "name": "Phone" })).await.0, 200);
    assert_eq!(pb.call("PUT", "/api/devices", json!({ "name": "Laptop", "on": true })).await.0, 200);
    let port = b.devices.view().port;
    post(&pa, "/api/devices/pair", json!({ "address": format!("127.0.0.1:{port}") })).await;
    let start = Instant::now();
    while b.devices.view().pairing.is_none() {
        assert!(start.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for p in [&pa, &pb] {
        post(p, "/api/devices/same", json!({ "yes": true })).await;
    }
    while a.devices.view().list.is_empty() || b.devices.view().list.is_empty() {
        assert!(start.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let to = a.devices.view().list[0].id.clone();

    // A photo from the browser, and a finished download.
    let up = reqwest::Client::new().post(format!("{}/api/devices/{to}/upload?name=..%2FIMG%201.jpg", pa.base));
    let r = up.header("cookie", &pa.cookie).body("pixels").send().await.unwrap();
    assert_eq!(r.status(), 200);
    let srv = file_server(body(1000)).await;
    let added = post(&pa, "/api/jobs", json!({ "type": "url", "links": [srv.url("/f.bin")], "output": a.out("f.bin") })).await;
    let id = added["started"][0].as_str().unwrap().to_string();
    a.completed(&id).await;
    post(&pa, &format!("/api/devices/{to}/send"), json!({ "jobs": [id], "links": [{ "url": srv.url("/linked.bin") }] })).await;
    let here = |n: &str| b.out(n).exists();
    while !(here("IMG 1.jpg") && here("f.bin") && here("linked.bin")) || b.snapshot().iter().any(|v| !v.job.status.finished()) {
        assert!(start.elapsed() < Duration::from_secs(20), "{:?}", b.devices.view().moves);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let jobs = b.snapshot();
    let photo = jobs.iter().find(|v| v.job.source == "Phone:/IMG 1.jpg").expect("listed like a download");
    assert_eq!((photo.job.status, photo.job.bytes_done, photo.job.options.fresh), (JobStatus::Completed, 6, true));
    let feed: Value = serde_json::from_slice(&b.web_payload()).unwrap();
    assert_eq!(feed["devices"]["list"][0]["name"], "Phone");
    assert!(feed["devices"]["moves"].as_array().unwrap().len() >= 3);
    // Playing, opening and removing go by where it is.
    let r = b.handle(Request { purge: true, ..Request::job(Cmd::Remove, &photo.job.id) }).await;
    assert!(r.ok && !here("IMG 1.jpg"), "{}", r.error);

    let (status, _) = pa.call("DELETE", &format!("/api/devices/{to}"), Value::Null).await;
    assert_eq!((status, a.devices.view().list.len()), (200, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_browser_button_can_add_downloads_and_no_more() {
    let rig = rig().await;
    rig.start_devices().await;
    let page = web(&rig).await;
    const EXT: &str = "chrome-extension://abcdefghijklmnop";
    let ask = async |path: &str, origin: &str, token: &str, body: Value| {
        let mut r = reqwest::Client::new().post(format!("{}{path}", page.base)).json(&body);
        if !origin.is_empty() {
            r = r.header("origin", origin);
        }
        if !token.is_empty() {
            r = r.bearer_auth(token);
        }
        let r = r.send().await.unwrap();
        (r.status().as_u16(), r.json::<Value>().await.unwrap_or_default())
    };
    let name = json!({ "name": "Chrome" });
    // Nobody else gets in here, and it gets in nowhere else.
    for origin in ["", "https://evil.example", "null", &page.base] {
        assert_eq!(ask("/button/connect", origin, "", name.clone()).await.0, 403, "{origin:?}");
    }
    assert_eq!(ask("/api/jobs", EXT, "", json!({})).await.0, 403);
    assert_eq!(ask("/button/state", EXT, "", json!({})).await.0, 401);

    let (status, asked) = ask("/button/connect", EXT, "", name.clone()).await;
    assert_eq!(status, 200);
    assert_eq!(ask("/button/connect", EXT, "", name.clone()).await.0, 429, "again at once");
    let waiting = json!({ "ask": asked["ask"] });
    assert_eq!(ask("/button/connected", EXT, "", waiting.clone()).await.1["answer"], "wait");
    let feed: Value = serde_json::from_slice(&rig.web_payload()).unwrap();
    assert_eq!(feed["devices"]["ask"], json!({ "name": "Chrome", "number": asked["number"] }));
    assert!(!feed.to_string().contains(asked["ask"].as_str().unwrap()));
    assert_eq!(page.call("POST", "/api/button/same", json!({ "yes": true })).await.0, 200);
    // Not for another extension that has got hold of the question.
    assert_eq!(ask("/button/connected", "chrome-extension://other", "", waiting.clone()).await.1["answer"], "no");
    let yes = ask("/button/connected", EXT, "", waiting.clone()).await.1;
    let token = yes["token"].as_str().unwrap().to_string();
    assert_eq!(ask("/button/connected", EXT, "", waiting).await.1["answer"], "no", "given out once");

    assert_eq!(ask("/button/state", EXT, &token, json!({})).await, (200, json!({ "devices": [], "video": false })));
    assert_eq!(ask("/button/state", "chrome-extension://other", &token, json!({})).await.0, 401);
    assert_eq!(ask("/api/state", EXT, &token, json!({})).await.0, 403);
    let srv = file_server(body(500)).await;
    let add = |url: &str| json!({ "link": { "url": url, "title": "x" } });
    assert_eq!(ask("/button/add", EXT, &token, add(&srv.url("/clip.bin"))).await.0, 200);
    let id = rig.snapshot()[0].job.id.clone();
    assert_eq!(rig.completed(&id).await.output, paths::to_string(&rig.out("clip.bin")));
    assert_eq!(ask("/button/add", EXT, &token, add("/etc/passwd")).await.0, 400);
    // What the browser is downloading itself is only taken over if it's the same.
    let instead = |size: i64| json!({ "link": { "url": srv.url("/big.bin") }, "size": size, "referrer": "https://a.example/page" });
    let (status, said) = ask("/button/add", EXT, &token, instead(499)).await;
    assert!(status == 400 && said["error"].as_str().unwrap().contains("only to the browser"), "{said}");
    assert_eq!(ask("/button/add", EXT, &token, instead(500)).await.0, 200);
    let j = rig.snapshot().into_iter().find(|v| v.job.source.ends_with("/big.bin")).unwrap().job;
    assert_eq!(j.options.headers, ["Referer: https://a.example/page"]);
    assert!(j.options.now, "whatever hours are set");

    let id = rig.devices.view();
    let id = serde_json::to_value(id).unwrap()["buttons"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(page.call("DELETE", &format!("/api/button/{id}"), Value::Null).await.0, 200);
    assert_eq!(ask("/button/state", EXT, &token, json!({})).await.0, 401);

    // Open to other devices, it's only here, and not where they can reach.
    let mut s = rig.settings();
    (s.webui_network, s.webui_username, s.webui_password) = (true, "me".into(), "secret".into());
    // Below those the system hands out to anyone.
    let free = |p: &u16| [*p, p + 2].iter().all(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok());
    let port = std::iter::repeat_with(|| rand::random_range(20_000..32_000)).find(free).unwrap();
    s.webui_port = port.into();
    assert!(rig.apply_settings(s).await.is_ok());
    let at =
        |port: u16| reqwest::Client::new().post(format!("http://127.0.0.1:{port}/button/state")).header("origin", EXT).json(&json!({}));
    let r = at(port).send().await.unwrap();
    assert_eq!((r.status().as_u16(), &r.text().await.unwrap()[..]), (401, "unauthorized\n"));
    let r = at(port + 2).send().await.unwrap();
    assert!(r.text().await.unwrap().contains("connect the button"));

    // Its browser asks first.
    let r =
        reqwest::Client::new().request(reqwest::Method::OPTIONS, format!("http://127.0.0.1:{}/button/add", port + 2)).header("origin", EXT);
    let r = r.send().await.unwrap();
    assert_eq!((r.status().as_u16(), &r.headers()["access-control-allow-origin"]), (204, &EXT.parse().unwrap()));
}

const HLS: &str = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6.0,\na.ts\n";
const CHANNELS: &str = "#EXTM3U\n#EXTINF:-1,One\nhttp://s.test/1.m3u8\n";

#[tokio::test(flavor = "multi_thread")]
async fn a_playlist_is_told_from_a_file() {
    let rig = rig().await;
    let b = web(&rig).await;
    let srv = serve(|r| match r.path.as_str() {
        "/film.m3u8" => Reply::ok(HLS),
        "/get.php" | "/tv.m3u8" => Reply::ok(CHANNELS),
        "/opaque" => Reply::ok(HLS).with("Content-Type", "application/vnd.apple.mpegurl"),
        _ => Reply::ok("data"),
    })
    .await;
    let form = |auto, kind: &str, paths: &[&str]| AddForm {
        kind: kind.into(),
        auto,
        links: paths.iter().map(|p| srv.url(p)).collect(),
        output: paths::to_string(&rig.out("")),
        ..Default::default()
    };
    let cmds = async |f: AddForm| f.requests().await.map(|all| all.iter().map(|r| r.cmd).collect::<Vec<_>>()).map_err(|e| e.to_string());
    use Cmd::{AddSocial, AddUrl};
    assert_eq!(cmds(form(true, "url", &["/a.bin", "/film.m3u8", "/opaque"])).await.unwrap(), [AddUrl, AddSocial, AddSocial]);
    assert_eq!(cmds(form(true, "social", &["/film.m3u8", "/watch?v=1"])).await.unwrap(), [AddSocial, AddSocial]);
    assert_eq!(cmds(form(false, "url", &["/film.m3u8"])).await.unwrap(), [AddUrl], "chosen by hand");
    for (kind, path) in [("url", "/get.php?username=me&password=secret&type=m3u"), ("social", "/tv.m3u8")] {
        let e = cmds(form(true, kind, &[path])).await.unwrap_err();
        assert!(e.contains("a list of TV channels") && !e.contains("secret"), "{e}");
        let look = json!({ "type": kind, "auto": true, "links": [srv.url(path)] });
        assert_eq!(b.call("POST", "/api/preview", look).await.1["playlist"], "channels");
    }
}

/// What the browser that started a download saves of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_download_is_saved_by_the_browser() {
    let rig = rig().await;
    let b = web(&rig).await;
    let put = |name: &str| {
        let p = rig.out(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, name).unwrap();
        paths::to_string(&p)
    };
    let mut j = Job::new("z".into(), JobType::Url, "https://a.test/a b.zip".into(), put("a b.zip"));
    j.options.unpacked = vec![paths::to_string(&rig.out("a b"))];
    put("a b/1.txt");
    put("a b/2.txt");
    rig.store.create_job(&mut j).unwrap();
    let list = async || b.call("GET", "/api/jobs/z/saves", Value::Null).await;
    assert_eq!(list().await, (200, json!({ "ready": false, "count": 0, "files": [] })));
    rig.store.modify_job("z", |j| j.status = JobStatus::Completed).unwrap();
    assert_eq!(list().await.1["files"], json!([{ "name": "a b.zip", "size": 7 }]));
    let get = async |name: &str| {
        let url = reqwest::Url::parse_with_params(&format!("{}/api/jobs/z/save", b.base), [("file", name)]).unwrap();
        reqwest::Client::new().get(url).header("cookie", &b.cookie).send().await.unwrap()
    };
    let r = get("a b.zip").await;
    assert_eq!(r.headers()["content-disposition"], "attachment; filename*=UTF-8''a%20b%2Ezip");
    assert_eq!(r.text().await.unwrap(), "a b.zip");
    // Of one there's no zip to make.
    let url = format!("{}/api/jobs/z/save?all=1", b.base);
    let r = reqwest::Client::new().get(url).header("cookie", &b.cookie).send().await.unwrap();
    assert_eq!(r.headers()["content-disposition"], "attachment; filename*=UTF-8''a%20b%2Ezip");
    assert_eq!(r.text().await.unwrap(), "a b.zip");
    for bad in ["../../data.db", "/etc/passwd", "", "a b/1.txt"] {
        assert_eq!(get(bad).await.status(), 404, "{bad}");
    }
    // Deleted once it was unpacked, there's what came out of it.
    std::fs::remove_file(rig.out("a b.zip")).unwrap();
    assert_eq!(list().await.1["count"], 2);
    assert_eq!(get("a b/2.txt").await.text().await.unwrap(), "a b/2.txt");
    // Several at once are one file, and the browser may ask about it first.
    let all = async |method: reqwest::Method| {
        let r = reqwest::Client::new().request(method, format!("{}/api/jobs/z/save?all=1", b.base)).header("cookie", &b.cookie);
        let r = r.send().await.unwrap();
        (r.status().as_u16(), r.headers().clone(), r.bytes().await.unwrap())
    };
    let (status, _, body) = all(reqwest::Method::HEAD).await;
    assert!(status == 200 && body.is_empty());
    let (_, headers, body) = all(reqwest::Method::GET).await;
    assert!(headers["content-disposition"].to_str().unwrap().contains("\"a b.zip\""), "{headers:?}");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(body)).unwrap();
    let mut names: Vec<_> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["a b/1.txt", "a b/2.txt"]);
    assert_eq!(std::io::read_to_string(zip.by_name("a b/2.txt").unwrap()).unwrap(), "a b/2.txt");
    for i in 0..30 {
        put(&format!("a b/more {i}.txt"));
    }
    let (_, r) = list().await;
    assert_eq!((r["count"].as_u64(), r["files"].as_array().unwrap().len()), (Some(32), 20));
    assert_eq!(b.call("GET", "/api/jobs/none/saves", Value::Null).await.0, 404);
}

/// What the page is told of this computer's folders, and nobody else.
#[tokio::test(flavor = "multi_thread")]
async fn folders_to_choose_from() {
    let rig = rig().await;
    let b = web(&rig).await;
    for d in ["out/Films/New", "out/Music", "own/deep"] {
        std::fs::create_dir_all(rig.dir.path().join(d)).unwrap();
    }
    let real = crate::folders::real(rig.dir.path());
    let at =
        |p: &str| paths::to_string(&if p.is_empty() { real.clone() } else { real.join(p.replace('/', std::path::MAIN_SEPARATOR_STR)) });
    let url = |p: &str| {
        let url = reqwest::Url::parse_with_params("http://x/api/folders", [("path", p)]).unwrap();
        format!("{}?{}", url.path(), url.query().unwrap())
    };
    let (status, places) = b.call("GET", "/api/folders", Value::Null).await;
    assert!(status == 200 && places["path"] == "" && places["parent"].is_null(), "{places}");
    assert!(places["folders"].as_array().unwrap().iter().any(|f| f["kind"] == "home"), "{places}");
    let (_, l) = b.call("GET", &url(&at("out")), Value::Null).await;
    assert_eq!(l["folders"], json!([{ "name": "Films", "path": at("out/Films") }, { "name": "Music", "path": at("out/Music") }]));
    assert!(l["name"] == "out" && l["parent"] == at("") && l["writable"] == true && l["whole"] == false && l["free"].is_u64(), "{l}");
    let (status, new) = b.call("POST", "/api/folders", json!({ "parent": at("out"), "name": "Holiday" })).await;
    assert!(status == 200 && new["path"] == at("out/Holiday") && new["folders"] == json!([]) && rig.out("Holiday").is_dir(), "{new}");
    for name in ["Holiday", "../up", "", "."] {
        let (status, e) = b.call("POST", "/api/folders", json!({ "parent": at("out"), "name": name })).await;
        assert!(status == 400 && e["error"].is_string(), "{name}: {e}");
    }
    assert_eq!(b.call("GET", &url(&at("nope")), Value::Null).await.0, 404);
    // Not where its passwords are.
    let (_, l) = b.call("GET", &url(&at("")), Value::Null).await;
    assert!(l["folders"].as_array().unwrap().iter().all(|f| f["name"] != "own"), "{l}");
    for own in ["own", "own/deep", "out/../own"] {
        assert_eq!(b.call("GET", &url(&at(own)), Value::Null).await.0, 400, "{own}");
        assert_eq!(b.call("POST", "/api/folders", json!({ "parent": at(own), "name": "x" })).await.0, 400, "{own}");
    }

    let ask = async |method: &str, headers: &[(&str, &str)]| {
        let r = reqwest::Client::new().request(method.parse().unwrap(), format!("{}{}", b.base, url(&at("out"))));
        let r = headers.iter().fold(r.json(&json!({ "parent": at("out"), "name": "Bad" })), |r, (k, v)| r.header(*k, *v));
        r.send().await.unwrap().status().as_u16()
    };
    let cookie = ("cookie", &b.cookie[..]);
    assert_eq!((ask("GET", &[]).await, ask("GET", &[cookie]).await), (401, 200));
    assert_eq!(ask("GET", &[cookie, ("origin", &b.base), ("sec-fetch-site", "same-origin")]).await, 200);
    let ext = ("origin", "chrome-extension://abcdefghijklmnop");
    for (method, from) in [
        ("GET", ("origin", "https://evil.example")),
        ("GET", ("sec-fetch-site", "cross-site")),
        ("GET", ("sec-fetch-site", "same-site")),
        ("POST", ("sec-fetch-site", "cross-site")),
        ("POST", ("origin", "https://evil.example")),
        ("GET", ext),
        ("POST", ext),
    ] {
        assert_eq!(ask(method, &[cookie, from]).await, 403, "{method} {from:?}");
    }
    assert!(!rig.out("Bad").exists());
}

/// The button in the browser may add downloads, and that's all.
#[tokio::test(flavor = "multi_thread")]
async fn the_button_sees_no_folders() {
    const EXT: &str = "chrome-extension://abcdefghijklmnop";
    let rig = rig().await;
    rig.start_devices().await;
    let b = web(&rig).await;
    let ask = async |path: &str, token: &str, body: Value| {
        let r = reqwest::Client::new().post(format!("{}{path}", b.base)).header("origin", EXT);
        let r = r.header("authorization", format!("Bearer {token}")).json(&body).send().await.unwrap();
        (r.status().as_u16(), r.json::<Value>().await.unwrap_or_default())
    };
    let asked = ask("/button/connect", "", json!({ "name": "Chrome" })).await.1;
    assert_eq!(b.call("POST", "/api/button/same", json!({ "yes": true })).await.0, 200);
    let yes = ask("/button/connected", "", json!({ "ask": asked["ask"] })).await.1;
    let token = yes["token"].as_str().unwrap().to_string();
    assert_eq!(ask("/button/state", &token, json!({})).await.0, 200);
    let get = reqwest::Client::new().get(format!("{}/api/folders", b.base)).header("authorization", format!("Bearer {token}"));
    assert_eq!(get.send().await.unwrap().status(), 401);
    let new = json!({ "parent": paths::to_string(&rig.out("")), "name": "x" });
    assert_eq!(ask("/api/folders", &token, new).await.0, 403);
    assert!(!rig.out("x").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn another_folder_to_download_to() {
    let rig = rig().await;
    let srv = file_server(body(9)).await;
    let b = web(&rig).await;
    let state = async || b.call("GET", "/api/state", Value::Null).await.1;
    let s = state().await;
    let usual = paths::to_string(&rig.dir.path().join("usual"));
    assert!(s["downloads"] == usual && s["usual_downloads"] == usual && s["settings"]["download_dir"] == "", "{s}");
    assert!(rig.dir.path().join("usual").is_dir(), "it's there from the start");
    let set = async |dir: &str| {
        let mut s = state().await["settings"].clone();
        s["download_dir"] = dir.into();
        b.call("PUT", "/api/settings", s).await
    };
    let films = paths::to_string(&rig.out("films"));
    for bad in ["films", &paths::to_string(&rig.dir.path().join("own")), &paths::to_string(&rig.dir.path().join("godl.db"))] {
        assert_eq!(set(bad).await.0, 400, "{bad}");
    }
    assert_eq!(state().await["downloads"], usual);
    let (status, saved) = set(&films).await;
    assert!(status == 200 && saved["download_dir"] == films && rig.out("films").is_dir(), "{saved}");
    let s = state().await;
    assert!(s["downloads"] == films && s["usual_downloads"] == usual, "{s}");
    let r = rig.handle(Request::new(Cmd::GetSettings)).await;
    assert_eq!((r.downloads, r.usual_downloads), (films.clone(), usual.clone()));

    // Links of every kind go there, and by kind in folders there.
    rig.set(|s| s.sort = true);
    let (_, r) = b.call("POST", "/api/jobs", json!({ "type": "url", "links": [srv.url("/a.bin"), srv.url("/b.pdf")] })).await;
    let ids: Vec<_> = r["started"].as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_string()).collect();
    let mut went = vec![];
    for id in &ids {
        went.push(rig.completed(id).await.output);
    }
    let docs = crate::kinds::folder("doc", &Default::default(), std::path::Path::new(&films));
    assert_eq!(went, [paths::to_string(&rig.out("films").join("a.bin")), paths::to_string(&docs.join("b.pdf"))]);

    // What's here stays where it is, and the usual one isn't written down.
    let (_, saved) = set(&usual).await;
    assert_eq!((saved["download_dir"].as_str(), rig.store.job(&ids[0]).unwrap().output), (Some(""), went[0].clone()));
    assert_eq!(state().await["downloads"], usual);
}

/// Another folder is shared at the same address, and one that may not be
/// changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn changing_the_folder_that_is_shared() {
    let rig = rig().await;
    let b = web(&rig).await;
    let dir = |p: &str| paths::to_string(&rig.out(p));
    for f in ["one/1.txt", "two/2.txt"] {
        std::fs::create_dir_all(rig.out(f).parent().unwrap()).unwrap();
        std::fs::write(rig.out(f), f).unwrap();
    }
    std::fs::create_dir_all(rig.dir.path().join("own")).unwrap();
    let home = paths::to_string(&paths::home_dir().unwrap());
    let form = |dir: &str| json!({ "dir": dir, "host": "127.0.0.1", "port": free_port(), "password": "pw", "allow_write": true });
    let (status, e) = b.call("POST", "/api/share", form(&home)).await;
    assert!(status == 409 && e["error"].as_str().unwrap().contains("home folder"), "{e}");
    assert_eq!(b.call("POST", "/api/share", form(&paths::to_string(&rig.dir.path().join("own")))).await.0, 400);
    assert!(rig.share_state().is_none());

    let (_, was) = b.call("POST", "/api/share", form(&dir("one"))).await;
    let url = was["urls"][0].as_str().unwrap().to_string();
    let get = async |f: &str| {
        let r = reqwest::Client::new().get(format!("{url}dav/{f}")).basic_auth("", Some("pw")).send().await.unwrap();
        r.status().as_u16()
    };
    assert_eq!((get("1.txt").await, get("2.txt").await), (200, 404));
    let (status, now) = b.call("PUT", "/api/share", json!({ "dir": dir("two") })).await;
    assert!(status == 200 && now["root"] == dir("two") && now["urls"] == was["urls"] && now["allow_write"] == true, "{now}");
    assert_eq!((get("1.txt").await, get("2.txt").await), (404, 200));
    assert_eq!(b.call("GET", "/api/share/password", Value::Null).await.1["password"], "pw");

    for (dir, want) in [(home.clone(), 409), (dir("nope"), 400), (paths::to_string(&rig.dir.path().join("own")), 400)] {
        let (status, e) = b.call("PUT", "/api/share", json!({ "dir": dir, "allow_write": false })).await;
        assert!(status == want && e["error"].is_string(), "{dir}: {e}");
        assert!(get("2.txt").await == 200 && rig.of_share(|s| s.allows_write()).unwrap());
    }
    let (status, now) = b.call("PUT", "/api/share", json!({ "dir": "", "allow_write": false })).await;
    assert!(status == 200 && now["root"] == paths::to_string(&rig.dir.path().join("usual")) && now["allow_write"] == false, "{now}");
    let (status, now) = b.call("PUT", "/api/share", json!({ "dir": home, "whole": true })).await;
    assert!(status == 200 && now["root"] == home, "{now}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_by_way_of_the_page() {
    let (a, b) = (rig().await, rig().await);
    a.set(|s| s.film_key = "film-secret".into());
    a.connections.add(serde_json::from_value(json!({"name": "nas", "type": "webdav", "url": "https://nas.test/"})).unwrap()).unwrap();
    let (from, to) = (web(&a).await, web(&b).await);
    let (code, made) = from.call("POST", "/api/backup", json!({ "parts": ["settings", "servers"], "password": "correct horse" })).await;
    assert_eq!(code, 200, "{made}");
    let id = made["id"].as_str().unwrap();
    let get = async |cookie: &str| {
        reqwest::Client::new().get(format!("{}/api/backup/{id}", from.base)).header("cookie", cookie).send().await.unwrap()
    };
    assert_eq!(get("").await.status(), 401);
    let r = get(&from.cookie).await;
    let how = r.headers()["content-disposition"].to_str().unwrap().to_string();
    assert!(how.starts_with("attachment; filename=\"godl-backup-") && how.contains(".godl\""), "{how}");
    let file = r.bytes().await.unwrap();

    let send = async |data: Vec<u8>| {
        let r = reqwest::Client::new()
            .post(format!("{}/api/backup/open", to.base))
            .header("cookie", &to.cookie)
            .body(data)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json::<Value>().await.unwrap())
    };
    let (_, sent) = send(file.to_vec()).await;
    assert_eq!((&sent["about"]["locked"], &sent["about"]["parts"]), (&json!(true), &json!([])));
    let id = sent["id"].as_str().unwrap();
    let load = json!({ "id": id, "parts": ["servers", "settings"], "secrets": true });
    assert_eq!(to.call("POST", "/api/backup/load", load.clone()).await.0, 404, "it's still locked");
    let unlock = async |password: &str| to.call("POST", &format!("/api/backup/{id}/unlock"), json!({ "password": password })).await;
    let (code, no) = unlock("wrong horse").await;
    assert!(code == 400 && no["error"].as_str().unwrap().contains("not the password"), "{no}");
    let (_, open) = unlock("correct horse").await;
    assert_eq!(open["about"]["secrets"], json!(["The key for film posters"]));
    assert_eq!(to.call("GET", &format!("/api/backup/{id}"), Value::Null).await.0, 404, "one that was sent isn't handed out");
    let (code, done) = to.call("POST", "/api/backup/load", load.clone()).await;
    assert_eq!((code, &done["parts"][1]["added"]), (200, &json!(1)), "{done}");
    assert_eq!((b.settings().film_key.as_str(), b.settings().webui), ("film-secret", true));
    assert_eq!(to.call("POST", "/api/backup/load", load).await.0, 404, "once is enough");

    // It may be larger than what the page sends otherwise.
    let (code, no) = send(vec![0; 2 << 20]).await;
    assert_eq!((code, no["error"].as_str().unwrap()), (400, "this isn’t a backup of godl"));
    // In a phone's app, godl saves it itself.
    let (_, made) = from.call("POST", "/api/backup", json!({ "parts": ["servers"] })).await;
    let save = format!("/api/backup/{}", made["id"].as_str().unwrap());
    let paths: Vec<_> = [from.call("POST", &save, json!({})).await.1, from.call("POST", &save, json!({})).await.1]
        .map(|r| std::path::PathBuf::from(r["path"].as_str().unwrap()))
        .into();
    assert!(paths[0] != paths[1] && paths.iter().all(|p| p.is_file() && p.parent() == Some(&a.downloads().unwrap())));
}
