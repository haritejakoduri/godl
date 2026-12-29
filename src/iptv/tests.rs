use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::testutil::{Reply, serve};

fn tv() -> (tempfile::TempDir, Arc<Tv>) {
    let t = tempfile::tempdir().unwrap();
    let tv = Tv::new(t.path());
    (t, tv)
}

async fn settled(tv: &Tv) {
    let start = std::time::Instant::now();
    loop {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let l = tv.lists().unwrap();
        if tv.busy.lock().unwrap().is_empty() && l.iter().all(|l| l.guide || !l.guide_error.is_empty()) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "it never settled");
    }
}

fn when(minutes: i64) -> String {
    chrono::DateTime::from_timestamp(now() + minutes * 60, 0).unwrap().format("%Y%m%d%H%M%S +0000").to_string()
}

fn show(channel: &str, from: i64, to: i64, title: &str) -> String {
    format!(r#"<programme start="{}" stop="{}" channel="{channel}"><title>{title}</title></programme>"#, when(from), when(to))
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

/// A provider with a playlist whose addresses change every time, a guide
/// and logos.
async fn provider(asked: Arc<AtomicUsize>) -> crate::testutil::Server {
    serve(move |r| {
        let host = r.header("host").to_string();
        match r.path.as_str() {
            "/list" => {
                let n = asked.fetch_add(1, Ordering::SeqCst);
                let gone = if n == 0 { "#EXTINF:-1,Gone soon\nhttp://s.test/gone\n" } else { "" };
                Reply::ok(format!(
                    "#EXTM3U url-tvg=\"http://{host}/guide\"\n\
                     #EXTINF:-1 tvg-id=\"News.in\" tvg-logo=\"http://{host}/n.png\" group-title=\"News\",City News\nhttp://s.test/{n}/1\n\
                     {gone}#EXTINF:-1 tvg-logo=\"http://{host}/page\" group-title=\"Nature\",IN: Wild Earth HD\nhttp://s.test/{n}/2\n\
                     #EXTINF:-1 group-title=\"Nature\",City News\nhttp://s.test/{n}/3\n"
                ))
            }
            "/guide" => Reply::ok(format!(
                "<tv><channel id=\"earth.1\"><display-name>Wild Earth</display-name></channel>{}{}{}{}</tv>",
                show("news.IN", -10, 20, "Bulletin"),
                show("news.IN", 20, 40, "Weather"),
                show("earth.1", -10, 50, "The deep sea"),
                show("other", -10, 50, "Not ours"),
            )),
            "/n.png" => Reply::ok(PNG),
            "/page" => Reply::ok("<svg onload=\"alert(1)\"/>"),
            _ => Reply::status(404),
        }
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_playlist_with_its_guide() {
    let asked = Arc::new(AtomicUsize::new(0));
    let (srv, (_t, tv)) = (provider(asked.clone()).await, tv());
    assert!(tv.lists().unwrap().is_empty() && !tv.path().exists(), "nobody asked for channels");
    let id = tv.add(New { name: " Home TV ".into(), address: srv.url("/list"), ..Default::default() }).await.unwrap();
    settled(&tv).await;
    let all = Which::default();
    let (n, c) = tv.channels(&all, 0, 50, None).unwrap();
    assert_eq!((n, c[0].name.as_str(), c[2].name.as_str(), c[2].group.as_str()), (4, "City News", "IN: Wild Earth HD", "Nature"));
    let on = |c: &Shown| c.shows.iter().map(|s| s.title.clone()).collect::<Vec<_>>();
    assert_eq!((on(&c[0]), on(&c[1]).len(), on(&c[2])), (vec!["Bulletin".into(), "Weather".into()], 0, vec!["The deep sea".into()]));
    assert_eq!(tv.groups().unwrap(), [("News".to_string(), 1), ("Nature".into(), 2)]);

    let find = |q: &str, group: &str| tv.channels(&Which { q: q.into(), group: group.into(), ..Default::default() }, 0, 9, None).unwrap().0;
    assert_eq!((find("NEWS city", ""), find("news", "Nature"), find("%", ""), find("'", "")), (2, 1, 0, 0));

    // The next day the addresses are others, and one channel is gone.
    let (news, twin) = (c[0].id, c[3].id);
    tv.star(news, true).unwrap();
    tv.seen(twin).unwrap();
    assert!(tv.star(999, true).is_err());
    let shown = serde_json::to_string(&(tv.lists().unwrap(), &c)).unwrap();
    assert!(!shown.contains("s.test") && !shown.contains("/list") && shown.contains("127.0.0.1"), "{shown}");
    tv.refresh(None).unwrap();
    assert_eq!(asked.load(Ordering::SeqCst), 1, "it isn't old yet");
    tv.db().unwrap().execute("UPDATE tv_list SET updated=1, tried=1", []).unwrap();
    tv.refresh(None).unwrap();
    while asked.load(Ordering::SeqCst) < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    settled(&tv).await;
    let (n, c) = tv.channels(&all, 0, 50, None).unwrap();
    assert_eq!((n, c[0].id, c[0].starred, c[2].id), (3, news, true, twin));
    assert_eq!((on(&c[1]).len(), tv.address(news, false).unwrap().url.as_str()), (1, "http://s.test/1/1"));
    assert_eq!(tv.picks(2).unwrap().iter().map(|c| c.id).collect::<Vec<_>>(), [twin, news]);
    let starred = Which { starred: 1, ..Default::default() };
    assert_eq!((tv.channels(&starred, 0, 9, None).unwrap().0, tv.starred().unwrap()), (1, 1));

    // To the next and the one before, going round.
    let nature = Which { group: "Nature".into(), ..Default::default() };
    assert_eq!(tv.beside(news, &all, true).unwrap().id, twin);
    assert_eq!(tv.beside(twin, &nature, false).unwrap().id, c[1].id);

    let logo = tv.logo(news).await.unwrap();
    assert_eq!((logo.0.as_str(), &logo.1[..]), ("image/png", PNG));
    assert!(tv.logo(c[1].id).await.is_err(), "a page is no picture");
    tv.remove(id).unwrap();
    assert!(tv.lists().unwrap().is_empty() && tv.channel(news).is_err());
}

/// Another server at home is only asked when the user says so.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_cant_send_godl_round_the_house() {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let other = serve(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        Reply::ok(format!("<tv>{}</tv>", show("n", -10, 20, "Bulletin")))
    })
    .await;
    let other = other.url("/guide").replace("127.0.0.1", "localhost");
    let list = format!("#EXTM3U url-tvg=\"{other}\"\n#EXTINF:-1 tvg-id=\"n\" tvg-logo=\"{other}\",News\nhttp://s.test/1\n");
    let srv = serve(move |_| Reply::ok(list.clone())).await;
    let (_t, tv) = tv();
    let id = tv.add(New { address: srv.url("/list"), ..Default::default() }).await.unwrap();
    settled(&tv).await;
    let c = tv.channels(&Which::default(), 0, 9, None).unwrap().1;
    assert!(tv.logo(c[0].id).await.is_err() && tv.lists().unwrap()[0].guide_error.contains("home network"));
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    tv.remove(id).unwrap();
    tv.add(New { address: srv.url("/list"), guide: other, ..Default::default() }).await.unwrap();
    settled(&tv).await;
    assert_eq!(tv.channels(&Which::default(), 0, 9, None).unwrap().1[0].shows[0].title, "Bulletin");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_that_fails_stays_as_it_was() {
    let (srv, (t, tv)) = (provider(Default::default()).await, tv());
    for (address, why) in [
        (srv.url("/nothing"), "the server answered 404 Not Found"),
        (srv.url("/guide"), "there are no TV channels in it"),
        ("file:///etc/passwd".into(), "the playlist’s link should start with https:// or http://"),
    ] {
        let e = tv.add(New { address, ..Default::default() }).await.unwrap_err();
        assert_eq!(format!("{e:#}"), why);
    }
    assert!(tv.lists().unwrap().is_empty());
    let id = tv.add(New { address: srv.url("/list"), ..Default::default() }).await.unwrap();
    settled(&tv).await;
    drop(srv);
    tv.refresh(Some(id)).unwrap();
    let start = std::time::Instant::now();
    while tv.lists().unwrap()[0].guide_error.is_empty() {
        assert!(start.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let l = &tv.lists().unwrap()[0];
    assert!(l.error.starts_with("couldn't connect") && l.channels == 4 && l.guide, "{}", l.error);
    assert_eq!(tv.channels(&Which::default(), 0, 1, None).unwrap().1[0].shows.len(), 2);
    let left: Vec<_> = std::fs::read_dir(t.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert!(left.iter().all(|n| n.starts_with("tv.db")), "{left:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login() {
    let srv = serve(|r| {
        let ok = r.query.contains("username=me") && r.query.contains("password=p%2F1");
        match (r.path.as_str(), r.query.rsplit_once("action=").map(|(_, a)| a)) {
            ("/xmltv.php", _) => Reply::ok(format!("<tv>{}</tv>", show("n", -5, 5, "Bulletin"))),
            ("/player_api.php", None) if ok => Reply::ok(r#"{"user_info":{"auth":1,"status":"Active"}}"#),
            ("/player_api.php", None) => Reply::ok(r#"{"user_info":{"auth":0}}"#),
            (_, Some("get_live_categories")) => Reply::ok(r#"[{"category_id":"3","category_name":"News"}]"#),
            (_, Some("get_live_streams")) => {
                Reply::ok(r#"[{"name":"City News","stream_id":71,"stream_icon":null,"epg_channel_id":"N","category_id":3},{"name":"","stream_id":"72"}]"#)
            }
            _ => Reply::status(404),
        }
    })
    .await;
    let (_t, tv) = tv();
    let login = |password: &str| New { address: srv.url(""), username: "me".into(), password: password.into(), ..Default::default() };
    let e = tv.add(login("wrong")).await.unwrap_err();
    assert_eq!(e.to_string(), "the server doesn’t know that username and password");
    tv.add(login("p/1")).await.unwrap();
    settled(&tv).await;
    let (n, c) = tv.channels(&Which::default(), 0, 9, None).unwrap();
    assert_eq!((n, c[0].group.as_str(), c[0].shows[0].title.as_str()), (1, "News", "Bulletin"));
    assert_eq!(tv.address(c[0].id, false).unwrap().url, srv.url("/live/me/p%2F1/71.ts"));
    assert_eq!(tv.address(c[0].id, true).unwrap().url, srv.url("/live/me/p%2F1/71.m3u8"));
    assert!(!serde_json::to_string(&(tv.lists().unwrap(), c)).unwrap().contains("p/1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn from_a_file() {
    let (_t, tv) = tv();
    let id = tv.add_file("", "", b"#EXTINF:-1,One\nhttp://s.test/1\n".to_vec()).await.unwrap();
    assert_eq!(tv.lists().unwrap()[0].name, "My channels");
    tv.rename(id, "TV").unwrap();
    assert!(tv.rename(id, " ").is_err());
    let own = tv.add_file("", "", b"#EXTM3U\n#EXT-X-TARGETDURATION:6\n".to_vec()).await.unwrap_err();
    assert!(own.to_string().contains("one channel’s own stream"));
}

/// As large as they come: it has to stay quick to look at.
#[tokio::test(flavor = "multi_thread")]
async fn a_very_long_list() {
    let (_t, tv) = tv();
    let mut s = String::new();
    for i in 0..60_000 {
        s += &format!("#EXTINF:-1 tvg-id=\"c{i}\" group-title=\"G{}\",Channel {i}\nhttp://s.test/{i}\n", i % 90);
    }
    tv.add_file("Long", "", s.into()).await.unwrap();
    let start = std::time::Instant::now();
    let (n, c) = tv.channels(&Which { q: "channel 599".into(), ..Default::default() }, 0, 50, None).unwrap();
    assert_eq!((n, c.len()), (220, 50));
    tv.channels(&Which::default(), 59_000, 100, None).unwrap();
    assert_eq!(tv.groups().unwrap().len(), 90);
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
}
