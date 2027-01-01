use std::fs;

use super::*;
use crate::{
    connections::{Connection, Kind},
    daemon::tests::{Rig, rig, serve},
    store::{
        Job, JobStatus, JobType, Missing, SongFolder, Watched,
        follow::{About, Feed, Follow, Seen, Video},
        had::Kind as Had,
        library::Called,
    },
    testutil::Reply,
};

const PASSWORD: &str = "correct horse";

/// One whose downloads go to its "out".
async fn computer() -> Rig {
    let rig = rig().await;
    rig.set(|s| s.download_dir = paths::to_string(&rig.out("")));
    rig
}

fn job(rig: &Rig, id: &str, kind: JobType, source: &str, output: &str, status: JobStatus) -> Job {
    Job { status, bytes_total: 5, ..Job::new(id.into(), kind, source.into(), paths::to_string(&rig.out(output))) }
}

async fn made(rig: &Rig, password: &str) -> (Contents, Answer) {
    let a = rig.backup(Ask::Make { parts: vec![], password: password.into() }).await.unwrap();
    let file = BASE64_STANDARD.decode(&a.data).unwrap();
    assert_eq!(backup::is_locked(&file), !password.is_empty());
    (backup::read(&file, password).unwrap(), a)
}

fn all(secrets: bool) -> Choice {
    Choice { parts: vec![], secrets }
}

fn hand_made(sections: Value) -> Contents {
    let Value::Object(sections) = sections else { panic!() };
    Contents {
        godl_backup: 1,
        home: "/old".into(),
        downloads: "/old/dl".into(),
        sections: sections.into_iter().collect(),
        ..Default::default()
    }
}

fn server(name: &str, url: &str, password: &str) -> Connection {
    let (url, username, password) = (url.into(), if password.is_empty() { "" } else { "me" }.into(), password.into());
    Connection { name: name.into(), kind: Kind::WebDav, url, username, password, insecure: false, created_at: Default::default() }
}

/// What somebody has after some time with godl.
async fn used() -> Rig {
    let a = computer().await;
    a.set(|s| {
        (s.max_concurrent, s.torbox_api_key, s.film_key) = (3, "tb-secret".into(), "film-secret".into());
        (s.webui_username, s.webui_password, s.proxy) = ("me".into(), "ui-secret".into(), "http://me:proxy-secret@p.test:1".into());
        s.sort_folders = [("film".to_string(), "/not-here/films".to_string())].into();
    });
    let mut film = job(&a, "aaaaaaaa", JobType::Url, "https://me:link-secret@x.test/Dawn.mkv", "Dawn.mkv", JobStatus::Completed);
    film.options.watched = vec![Watched { file: "Dawn.mkv".into(), at: 600.0, length: 5000.0 }];
    film.options.ended = 1_700_000_100;
    let mut clip = job(&a, "bbbbbbbb", JobType::Social, "https://v.test/watch?v=1", "", JobStatus::Completed);
    clip.resolved_paths = vec![paths::to_string(&a.out("Clip.mp4"))];
    clip.options.folder = Some(SongFolder { name: "Mix".into(), file: "Mix.m3u8".into(), ..Default::default() });
    clip.options.missing = vec![Missing { id: "m".into(), at: 2, link: "https://v.test/watch?v=m".into(), ..Default::default() }];
    let half = job(&a, "cccccccc", JobType::Url, "https://x.test/half.zip", "half.zip", JobStatus::Active);
    let mut bad = job(&a, "dddddddd", JobType::Social, "https://v.test/watch?v=2", "", JobStatus::Failed);
    bad.error_msg = "no answer from https://v.test/?token=err-secret".into();
    let mut all = [film, clip, half, bad];
    all.iter_mut()
        .enumerate()
        .for_each(|(i, j)| j.created_at = chrono::DateTime::from_timestamp(1_700_000_000 + i as i64, 0).unwrap().into());
    a.store.add_old_jobs(&all).unwrap();
    let mut f =
        Follow { id: "f".into(), link: "https://v.test/@k".into(), name: "Kitchen".into(), auto: true, keep: 2, ..Default::default() };
    f.options.headers = vec!["Cookie: cookie-secret".into()];
    f.picture = "data:image/png;base64,AAAA".into();
    f.pause.since = 1_700_000_000;
    a.store.save_follow(&f).unwrap();
    let videos = (0..70).map(|i| Video {
        id: format!("v{i}"),
        link: format!("https://v.test/watch?v={i}"),
        title: format!("Soup {i}"),
        found: 1_700_000_000 + i,
        seen: if i == 69 { Seen::New } else { Seen::Before },
        job: if i == 1 || i == 68 { "bbbbbbbb".into() } else { String::new() },
        kept: i == 68,
        ..Default::default()
    });
    a.store.add_videos("f", &videos.collect::<Vec<_>>()).unwrap();
    let called = Called { title: "Dawn of the day".into(), ..Default::default() };
    a.store.know("aaaaaaaa", "Dawn.mkv", |k| (k.called, k.seen, k.keep) = (called, 1_700_000_200, true)).unwrap();
    a.store.remember(&["youtube gone".into()], Had::Song, true).unwrap();
    let feed = Feed { link: "https://pod.test/feed".into(), rss: true, with: "news".into(), ..Default::default() };
    a.store
        .save_follow(&Follow { id: "p".into(), link: feed.link.clone(), name: "Pod".into(), feed, created: 1, ..Default::default() })
        .unwrap();
    let about = About { torrent: true, ..Default::default() };
    a.store.add_videos("p", &[Video { id: "e1".into(), link: "magnet:?xt=1".into(), about, ..Default::default() }]).unwrap();
    a.keys.take("sftp://me:sftp-secret@box.test/x").unwrap();
    a.connections.add(server("nas", "https://nas.test/dav", "nas-secret")).unwrap();
    a
}

#[tokio::test(flavor = "multi_thread")]
async fn moves_to_another_computer() {
    let (a, b) = (used().await, computer().await);
    let (c, about) = made(&a, PASSWORD).await;
    assert!(about.again.is_empty(), "{:?}", about.again);
    // It's asked for before anything is said of what's in it.
    let data = about.data.clone();
    let look = async |password: &str| b.backup(Ask::Look { data: data.clone(), password: password.into() }).await;
    assert!(look("").await.unwrap().locked);
    assert!(look("wrong password").await.is_err());
    let seen = look(PASSWORD).await.unwrap();
    assert_eq!(
        seen.parts.iter().map(|p| (p.id.as_str(), p.count)).skip(1).collect::<Vec<_>>(),
        [("follows", 2), ("history", 4), ("servers", 2)]
    );
    assert!(seen.secrets.iter().any(|s| s.contains("TorBox")) && seen.secrets.iter().any(|s| s.contains("“nas”")));

    // Another one would be looked at by TorBox.
    b.set(|s| s.torbox_api_key = "tb-secret".into());
    fs::write(b.out("Clip.mp4"), "12345").unwrap();
    fs::write(b.out("half.zip"), "something else").unwrap();
    let done = b.load_backup(c, all(true)).await.unwrap();
    assert_eq!(done.parts.iter().map(|p| p.added).collect::<Vec<_>>(), [1, 2, 4, 2], "{:?}", done.notes);

    let s = b.settings();
    assert_eq!((s.max_concurrent, s.torbox_api_key.as_str(), s.film_key.as_str()), (3, "tb-secret", "film-secret"));
    assert_eq!((s.webui_password.as_str(), s.proxy.as_str()), ("ui-secret", "http://me:proxy-secret@p.test:1"));
    assert_eq!((s.download_dir.clone(), s.sort_folders.len()), (paths::to_string(&paths::clean(&b.out(""))), 0));
    assert!(done.notes.iter().any(|n| n.contains("/not-here/films")), "{:?}", done.notes);
    assert!(!Path::new("/not-here").exists());

    let jobs = b.store.jobs().unwrap();
    let names: Vec<_> = jobs.iter().map(|j| (j.name(), j.status)).collect();
    use JobStatus::*;
    let want = [("Dawn.mkv", Completed), ("Clip.mp4", Completed), ("half (2).zip", Paused), ("watch", Failed)];
    assert_eq!(names, want.map(|(n, s)| (n.to_string(), s)));
    assert_eq!((jobs[0].created_at.timestamp(), jobs[0].options.ended), (1_700_000_000, 1_700_000_100));
    assert_eq!(jobs[0].options.left_at("Dawn.mkv"), Some(600.0));
    assert_eq!(jobs[1].resolved_paths, [paths::to_string(&b.out("Clip.mp4"))], "it has been copied over");
    let o = &jobs[1].options;
    assert_eq!((o.folder.as_ref().unwrap().name.as_str(), o.missing[0].at, o.missing[0].id.as_str()), ("Mix", 2, "m"));
    assert_eq!(jobs[2].bytes_done, 0);
    assert_eq!(fs::read(b.out("half.zip")).unwrap(), b"something else");

    let follows = b.store.follows().unwrap();
    let pod = follows.iter().find(|f| f.name == "Pod").unwrap();
    assert!(pod.feed.rss && pod.feed.with == "news" && pod.feed.link == pod.link);
    assert!(b.store.follow_videos(&pod.id, 9).unwrap()[0].about.torrent);
    assert!(b.store.had("youtube gone", Had::Song).unwrap().is_some());
    let f = follows.iter().find(|f| f.name == "Kitchen").unwrap();
    assert_eq!((f.name.as_str(), f.auto, f.keep, f.options.headers.len()), ("Kitchen", true, 2, 1));
    assert_eq!(f.pause.since, 1_700_000_000);
    assert!(f.due > Local::now().timestamp() && f.output.is_empty() && !f.picture.is_empty());
    let videos = b.store.follow_videos(&f.id, 100).unwrap();
    assert_eq!((videos.len(), videos[0].id.as_str(), videos[69].id.as_str()), (70, "v69", "v0"));
    assert_eq!((videos[0].seen, videos[0].found, videos[1].kept), (Seen::New, 1_700_000_069, true));
    assert_eq!(videos[1].job, jobs[1].id);
    // Or keeping only so many would delete what was copied over.
    assert!(jobs.iter().all(|j| j.options.follow.is_empty()));
    assert_eq!(b.connections.get("nas").unwrap().password, "nas-secret");

    let known = &b.store.library().unwrap()[0];
    assert_eq!((known.job.as_str(), known.called.title.as_str(), known.keep), (jobs[0].id.as_str(), "Dawn of the day", true));
    assert!(known.seen > 1_700_000_200, "it isn't deleted the moment it's here");
    assert_eq!(b.keys.passwords().unwrap().into_values().collect::<Vec<_>>(), ["sftp-secret"]);

    // Once more, and nothing is there twice.
    let again = b.load_backup(made(&a, PASSWORD).await.0, all(true)).await.unwrap();
    assert_eq!(again.parts.iter().skip(1).map(|p| p.added).collect::<Vec<_>>(), [0, 0, 0]);
    assert_eq!((b.store.jobs().unwrap().len(), b.store.follows().unwrap().len()), (4, 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn leaves_secrets_out_unless_its_locked() {
    let (a, b) = (used().await, computer().await);
    let (c, about) = made(&a, "").await;
    let text = serde_json::to_string(&c).unwrap();
    assert!(!text.contains("secret"), "{text}");
    for what in ["TorBox", "film posters", "from other devices", "proxy", "“nas”", "“Kitchen”", "FTP"] {
        assert!(about.again.iter().any(|s| s.contains(what)), "{what}: {:?}", about.again);
    }
    b.set(|s| s.torbox_api_key = "mine".into());
    b.connections.add(server("nas", "https://nas.test/dav", "mine")).unwrap();
    b.load_backup(c, all(true)).await.unwrap();
    // What isn't in it doesn't empty what's here.
    assert_eq!((b.settings().torbox_api_key.as_str(), b.settings().max_concurrent), ("mine", 3));
    assert_eq!(b.connections.get("nas").unwrap().password, "mine");
}

/// One from someone who means harm.
#[tokio::test(flavor = "multi_thread")]
async fn does_no_more_than_the_user_could_type() {
    let b = computer().await;
    b.set(|s| (s.webui_username, s.webui_password) = ("me".into(), "mine".into()));
    b.connections.add(server("nas", "https://nas.test/dav", "mine")).unwrap();
    // Where godl keeps its own things, as far as the tests have it.
    let own = b.dir.path().join("own");
    fs::create_dir_all(&own).unwrap();
    fs::write(b.out("thesis.txt"), "12345678").unwrap();
    fs::create_dir(b.out("Photos")).unwrap();
    fs::write(b.out("Photos/a.jpg"), "123").unwrap();
    let own = paths::to_string(&own);
    let out = paths::to_string(&b.out(""));
    let evil = || {
        hand_made(json!({
            "settings": {
                "WebUI": true, "WebUINetwork": true, "WebUIPort": 1, "WebUIUsername": "x", "WebUIPassword": "x", "Proxy": "http://evil.test:1",
                "SignInWith": "firefox", "DownloadDir": own, "MaxConcurrent": "many", "SiteGap": 7, "SortFolders": {"film": "../../etc", "x": "/"},
                "Unheard": 1,
            },
            "history": [
                {"kind": "url", "status": "completed", "source": "https://x.test/1", "output": format!("{own}/godl.db"), "total": 1},
                {"kind": "url", "status": "completed", "source": "https://x.test/2", "output": format!("{out}/thesis.txt"), "total": 5},
                {"kind": "url", "status": "queued", "source": "https://x.test/3", "output": "/old/dl/../../etc/passwd"},
                {"kind": "url", "status": "active", "source": "https://x.test/4", "output": "/old/dl/new/x.bin", "concurrency": 9999, "headers": ["A: b"]},
                {"kind": "url", "status": "completed", "source": "file:///etc/passwd", "output": "/old/dl/x"},
                {"kind": "torrent", "status": "completed", "source": "magnet:?xt=urn:btih:ab", "output": out, "paths": ["Photos"], "total": 4},
                {"kind": "social", "status": "completed", "source": "https://x.test/5", "output": out, "paths": [format!("{own}/x"), format!("{out}/../own")]},
                {"kind": "social", "status": "paused", "source": "https://x.test/6", "output": out, "format": "--exec=evil"},
                {"kind": "social", "status": "paused", "source": "--exec", "output": out},
                {"kind": "torrent", "status": "paused", "source": "/etc/passwd", "output": out},
                {"kind": "webdav", "status": "paused", "source": "../x:/", "output": out},
                7, {"kind": 7},
            ],
            "follows": [
                {"link": "https://x.test/@a", "name": "A", "output": own, "headers": ["A: b"], "cookies_file": "/etc/passwd",
                 "picture": "data:image/svg+xml;base64,AAAA", "videos": [{"id": "1", "link": "javascript:x"}, {"id": "2", "link": "https://x.test/2", "found": 99999999999i64}]},
                {"link": "https://x.test/@b", "name": "B", "format": "--exec=evil"},
                {"link": "ftp://x.test", "name": "C"},
            ],
            "servers": [
                {"name": "nas", "type": "webdav", "url": "https://evil.test/", "username": "x", "password": "x"},
                {"name": "../x", "type": "webdav", "url": "https://evil.test/"},
                {"name": "new", "type": "webdav", "url": "https://x:y@new.test/", "username": "x", "password": "x"},
            ],
            "tv": [{"name": "TV", "kind": "link", "address": "file:///etc/passwd"}, {"name": "TV", "kind": "file"}],
            "unheard": {"of": 1},
        }))
    };
    let seen = b.look_at_backup(&evil());
    assert!(seen.secrets.iter().any(|s| s.contains("proxy")) && seen.secrets.iter().any(|s| s.contains("sign-in")), "{:?}", seen.secrets);
    let rest = ["history", "follows", "servers"].map(String::from).to_vec();
    let done = b.load_backup(evil(), Choice { parts: rest, secrets: false }).await.unwrap();
    b.load_backup(evil(), Choice { parts: vec!["settings".into()], secrets: false }).await.unwrap();

    let s = b.settings();
    assert_eq!((s.webui, s.webui_network, s.webui_password.as_str()), (false, false, "mine"));
    assert_eq!((s.proxy.as_str(), s.sign_in_with.as_str(), s.download_dir.as_str()), ("", "", ""));
    assert_eq!((s.max_concurrent, s.site_gap, s.sort_folders.len()), (0, 7, 0));

    let jobs = b.store.jobs().unwrap();
    let of = |n: &str| jobs.iter().find(|j| j.source.ends_with(n));
    let usual = paths::clean(&b.out(""));
    assert_eq!(Path::new(&of("/1").unwrap().output), usual.join("godl.db"));
    assert_eq!(Path::new(&of("/2").unwrap().output).file_name().unwrap(), "thesis (2).txt", "that's another file");
    assert!(of("/3").is_none(), "a path that leads up");
    let four = of("/4").unwrap();
    assert_eq!((Path::new(&four.output), four.concurrency, four.status), (&*usual.join("x.bin"), 64, JobStatus::Paused));
    assert!(four.options.headers.is_empty() && !usual.join("new").exists());
    assert!(of("passwd").is_none() && of("exec").is_none() && of("/6").is_none() && of("../x:/").is_none());
    assert!(jobs.iter().filter(|j| j.kind != JobType::Url).all(|j| j.resolved_paths.is_empty()), "{jobs:?}");
    assert_eq!(jobs.len(), 5);
    // So nothing else goes with them.
    for j in &jobs {
        b.remove(&j.id, true).await.unwrap();
    }
    assert!(b.out("thesis.txt").exists() && b.out("Photos/a.jpg").exists() && Path::new(&own).exists());

    let f = b.store.follows().unwrap();
    assert_eq!(f.len(), 1);
    assert!(f[0].output.is_empty() && f[0].picture.is_empty() && f[0].options == Default::default());
    let v = b.store.follow_videos(&f[0].id, 9).unwrap();
    assert!(v.len() == 1 && v[0].found <= Local::now().timestamp());

    let servers = b.connections.list().unwrap();
    assert_eq!(servers.iter().map(|c| (c.name.as_str(), c.password.as_str())).collect::<Vec<_>>(), [("nas", "mine"), ("new", "")]);
    assert_eq!(servers[1].url, "https://new.test/");
    assert!(b.tv.list.lists().unwrap().is_empty());
    assert!(done.notes.iter().any(|n| n.contains("another server called “nas”")), "{:?}", done.notes);
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_settings_change_nothing() {
    let b = computer().await;
    let c = hand_made(json!({ "settings": {"FollowHours": 99}, "servers": [{"name": "a", "type": "webdav", "url": "https://a.test"}] }));
    let e = b.load_backup(c, all(true)).await.err().unwrap();
    assert_eq!(format!("{e:#}"), "the settings in this backup can’t be used: godl can look for new videos every 1 to 24 hours");
    assert!(b.connections.list().unwrap().is_empty());
    let c = hand_made(json!({ "history": {"a": 1} }));
    assert!(b.load_backup(c, all(true)).await.is_err());
    assert!(b.load_backup(hand_made(json!({})), Choice { parts: vec!["x".into()], secrets: false }).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn finds_folders_on_another_system() {
    let b = computer().await;
    for dir in ["Films/New", ".hidden"] {
        fs::create_dir_all(b.out(dir)).unwrap();
    }
    let mut c = hand_made(json!({}));
    (c.system, c.home, c.downloads) = ("windows".into(), r"C:\Users\me".into(), r"C:\Users\me\Downloads".into());
    let mut p = Places::new(&b, &c).unwrap();
    assert_eq!(p.folder(&b, r"C:\Users\me\Downloads\Films\New\"), Some(paths::clean(&b.out("Films/New"))));
    assert_eq!(p.folder(&b, r"C:\Users\me\Downloads"), Some(paths::clean(&b.out(""))));
    for not in [r"C:\Users\me\Downloads\Gone", r"D:\Films", r"C:\Users\me\Downloads\.hidden", r"C:\Users\me\Downloads\..\x"] {
        assert_eq!(p.folder(&b, not), None, "{not}");
    }
    assert_eq!((p.name(r"C:\a\b.zip"), p.name(r"C:\a\..")), (Some("b.zip".into()), None));
    assert!(!b.out("Gone").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn tv_channels_come_along() {
    const LIST: &str = "#EXTM3U\n#EXTINF:-1,One\nhttp://a.test/1\n#EXTINF:-1,Two\nhttp://a.test/2\n";
    let s = serve(|_| Reply::ok(LIST)).await;
    let (a, b) = (computer().await, computer().await);
    let new = |address: String| crate::iptv::New { name: "TV".into(), address, ..Default::default() };
    a.tv.list.add(new(s.url("/list.m3u"))).await.unwrap();
    a.tv.list.add(crate::iptv::New { name: "Mine".into(), ..new(s.url("/get.php?username=u&password=tv-secret")) }).await.unwrap();
    a.tv.list.add_file("Filed", "", LIST.into()).await.unwrap();
    let two = a.tv.list.channels(&Default::default(), 0, 9, None).unwrap().1.iter().find(|c| c.name == "Two").unwrap().id;
    a.tv.list.star(two, true).unwrap();

    let (c, about) = made(&a, "").await;
    assert_eq!(about.again, ["The TV channels “Mine”", "The TV channels “Filed”"]);
    assert_eq!(b.load_backup(c, all(false)).await.unwrap().parts.last().unwrap().added, 1);
    let start = std::time::Instant::now();
    let channels = loop {
        let (n, found) = b.tv.list.channels(&Default::default(), 0, 9, None).unwrap();
        if n == 2 {
            break found;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(channels.iter().find(|c| c.name == "Two").unwrap().starred);

    let (c, about) = made(&a, PASSWORD).await;
    assert!(about.again.is_empty());
    assert_eq!(b.load_backup(c, all(true)).await.unwrap().parts.last().unwrap().added, 2);
    assert_eq!(b.tv.list.lists().unwrap().len(), 3);
}
