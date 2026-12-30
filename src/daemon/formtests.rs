//! What the page can ask for since a download can be renamed, moved up and
//! so on, and since a link can stand for more than one file.

use serde_json::{Value, json};

use super::{
    tests::*,
    webtests::{Browser, web},
    *,
};
use crate::remote;

async fn act(b: &Browser, id: &str, action: &str, to: &str) -> Value {
    b.call("POST", "/api/jobs/action", json!({ "ids": [id], "action": action, "to": to })).await.1
}

#[tokio::test(flavor = "multi_thread")]
async fn waiting_downloads_get_names_and_turns_on_the_page() {
    let (rig, srv) = (rig().await, stuck_server(Default::default(), body(100)).await);
    rig.set(|s| s.max_concurrent = 1);
    let b = web(&rig).await;
    for n in ["a", "b", "c"] {
        rig.add(Cmd::AddUrl, &srv.url(&format!("/{n}")), &rig.out(&format!("{n}.bin")), |_| {}).await;
    }
    let ids: Vec<_> = rig.snapshot().iter().map(|v| v.job.id.clone()).collect();
    assert_eq!(act(&b, &ids[2], "rename", "last").await["ok"], 1);
    assert_eq!(rig.store.job(&ids[2]).unwrap().output, paths::to_string(&rig.out("last.bin")));
    assert_eq!(act(&b, &ids[2], "move", "first").await["ok"], 1);
    let feed: Value = serde_json::from_slice(&rig.web_payload()).unwrap();
    assert!(feed["jobs"][2]["turn"].as_i64() < Some(0), "{feed}");
    let r = act(&b, &ids[0], "move", "first").await;
    assert!(r["ok"] == 0 && r["failed"][0]["error"].as_str().unwrap().contains("waiting"), "{r}");

    // What happens at the end is told along with them.
    let (status, r) = b.call("POST", "/api/when-done", json!({ "what": "sleep" })).await;
    assert_eq!((status, &r["what"]), (200, &json!("sleep")));
    let feed: Value = serde_json::from_slice(&rig.web_payload()).unwrap();
    assert_eq!(feed["when_done"]["what"], "sleep");
    assert_eq!(b.call("POST", "/api/when-done", json!({ "what": "explode" })).await.0, 400);
    assert_eq!(b.call("POST", "/api/when-done", json!({ "what": "nothing" })).await.1["what"], "nothing");
}

/// Files that can't go to the bin aren't deleted before a yes.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_for_good_is_asked_about() {
    let (rig, srv) = (rig().await, file_server(body(100)).await);
    let b = web(&rig).await;
    let at = rig.out("no-bin").join("a.bin");
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    let id = rig.add(Cmd::AddUrl, &srv.url("/a"), &at, |_| {}).await;
    rig.completed(&id).await;
    let remove = async |sure: bool| {
        b.call("POST", "/api/jobs/action", json!({ "ids": [id], "action": "remove", "purge": true, "sure": sure })).await.1
    };
    if crate::bin_it::has_one() {
        let r = remove(false).await;
        assert!(r["failed"][0]["ask"] == true && at.exists(), "{r}");
    }
    assert_eq!(remove(true).await["ok"], 1);
    assert!(!at.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_range_becomes_a_download_each() {
    let (rig, srv) = (rig().await, file_server(body(100)).await);
    let b = web(&rig).await;
    let link = srv.url("/photo[08-11].jpg");
    let (_, r) = b.call("POST", "/api/numbered", json!({ "link": link })).await;
    assert_eq!((&r["count"], &r["first"], &r["last"]), (&json!(4), &json!(srv.url("/photo08.jpg")), &json!(srv.url("/photo11.jpg"))));
    assert_eq!(b.call("POST", "/api/numbered", json!({ "link": srv.url("/[1-2000]") })).await.0, 400);
    assert_eq!(b.call("POST", "/api/numbered", json!({ "link": "http://[::1]/a" })).await.1["count"], 0);

    let form =
        |numbered: Value| json!({ "type": "url", "links": [link], "output": paths::to_string(&rig.out("p")) + "/", "numbered": numbered });
    let (_, r) = b.call("POST", "/api/jobs", form(json!([link]))).await;
    assert_eq!((r["started"].as_array().unwrap().len(), &r["failed"]), (4, &json!([])), "{r}");
    for v in r["started"].as_array().unwrap() {
        rig.completed(v.as_str().unwrap()).await;
    }
    assert!(rig.out("p").join("photo08.jpg").exists() && rig.out("p").join("photo11.jpg").exists());
    // Unless it isn't meant as one.
    let (_, r) = b.call("POST", "/api/jobs", form(json!([]))).await;
    assert_eq!(r["started"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_on_a_server() {
    let rig = rig().await;
    let b = web(&rig).await;
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("private/films");
    std::fs::create_dir_all(root.join("more")).unwrap();
    for (name, n) in [("a b.mkv", 300), ("more/c.mkv", 200), ("d.txt", 5)] {
        std::fs::write(root.join(name), body(n)).unwrap();
    }
    let at = remote::tests::ftp(t.path().into()).await;
    let look = async |link: String| b.call("POST", "/api/preview", json!({ "type": "url", "links": [link] })).await.1;

    let r = look(format!("ftp://{at}/private/films/")).await;
    assert!(r["login"].is_string() && r["wrong"] == false, "{r}");
    let r = look(format!("ftp://me:no@{at}/private/films/")).await;
    assert_eq!(r["wrong"], true, "{r}");
    let link = format!("ftp://me:p%40ss%20word@{at}/private/films");
    let r = look(link.clone()).await;
    assert_eq!((&r["name"], &r["size"], r["folder"].as_array().unwrap().len()), (&json!("films"), &json!(505), 3), "{r}");

    let out = paths::to_string(&rig.out("got")) + "/";
    let form = json!({ "type": "url", "auto": true, "links": [link], "output": out, "pick": ["a b.mkv", "more/c.mkv"] });
    let (_, r) = b.call("POST", "/api/jobs", form).await;
    assert_eq!((r["started"].as_array().unwrap().len(), &r["failed"]), (2, &json!([])), "{r}");
    for v in r["started"].as_array().unwrap() {
        let j = rig.completed(v.as_str().unwrap()).await;
        assert!(!j.source.contains("word"), "{}", j.source);
    }
    let got = |name: &str| std::fs::read(rig.out("got").join("films").join(name)).ok().map(|d| d.len());
    assert_eq!([got("a b.mkv"), got("more/c.mkv"), got("d.txt")], [Some(300), Some(200), None]);
    assert!(!String::from_utf8_lossy(&rig.web_payload()).contains("word"));
    // Without a choice it's all of it, and the login is known by now.
    let (_, r) =
        b.call("POST", "/api/jobs", json!({ "type": "url", "links": [format!("ftp://me@{at}/private/films/")], "output": out })).await;
    assert_eq!(r["started"].as_array().unwrap().len(), 3, "{r}");
}

/// What's for the computer godl runs on is for nobody else.
#[tokio::test(flavor = "multi_thread")]
async fn some_things_are_only_for_this_computer() {
    let rig = rig().await;
    let b = web(&rig).await;
    let port = b.base.rsplit(':').next().unwrap();
    let token = crate::webui::token(rig.dir.path()).unwrap();
    let ask = async |path: &str, host: &str, passed_on: bool| {
        let mut r =
            reqwest::Client::new().get(format!("{}{path}", b.base)).header("cookie", format!("godl_web={token}")).header("host", host);
        if passed_on {
            r = r.header("x-forwarded-for", "10.0.0.2");
        }
        r.send().await.unwrap().json::<Value>().await.unwrap_or_default()
    };
    let here = cfg!(any(target_os = "linux", windows));
    assert_eq!(ask("/api/open-with", &format!("127.0.0.1:{port}"), false).await["possible"], here);
    assert_eq!(ask("/api/open-with", &format!("127.0.0.1:{port}"), true).await["possible"], false);

    let kept = async |name: &str| b.call("GET", &format!("/api/torrent/kept?name={name}"), Value::Null).await;
    let path = keep_torrent(rig.dir.path(), "/tmp/My film.torrent", b"d4:infoe").unwrap();
    let name = paths::base_name(&paths::to_string(&path));
    assert_eq!(kept(&name).await, (200, json!({ "path": paths::to_string(&path) })));
    for bad in ["", "../webui.token", "..%2F..%2Fx.torrent", "nothing.torrent"] {
        assert_eq!(kept(bad).await.0, 404, "{bad}");
    }
}
