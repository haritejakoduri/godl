use std::sync::Mutex;

use super::*;
use crate::testutil::{Reply, Server, serve};

/// The hash of this one begins with dd20.
pub const VIDEO: &str = "AAAAAAAAAAA";

/// Stands in for the service, and notes what it's asked.
pub async fn service(asked: Arc<Mutex<Vec<String>>>, answer: impl Fn() -> Reply + Send + Sync + 'static) -> Server {
    serve(move |r| {
        asked.lock().unwrap().push(format!("{}?{}", r.path, r.query));
        answer()
    })
    .await
}

pub fn marked(parts: &[Part], length: f64) -> String {
    let one = |p: &Part| {
        format!(
            r#"{{"segment":[{},{}],"category":"sponsor","actionType":"skip","videoDuration":{length},"UUID":"u","votes":1,"description":""}}"#,
            p[0], p[1]
        )
    };
    let all = parts.iter().map(one).collect::<Vec<_>>().join(",");
    // Others' hashes begin like that too.
    format!(
        r#"[{{"videoID":"other","hash":"dd20","segments":[{}]}},{{"videoID":"{VIDEO}","hash":"dd20","segments":[{all}]}}]"#,
        one(&[1.0, 2.0])
    )
}

#[test]
fn which_video_it_is() {
    let is = |link: &str| video_of(&format!("https://{link}")).as_deref() == Some(VIDEO);
    for link in [
        "www.youtube.com/watch?v=AAAAAAAAAAA&t=4",
        "youtu.be/AAAAAAAAAAA?si=x",
        "m.youtube.com/shorts/AAAAAAAAAAA",
        "youtube.com/live/AAAAAAAAAAA",
    ] {
        assert!(is(link), "{link}");
    }
    for link in [
        "youtube.com/@AAAAAAAAAAA",
        "youtube.com/playlist?list=AAAAAAAAAAA",
        "vimeo.com/watch?v=AAAAAAAAAAA",
        "youtu.be/short",
        "notyoutube.com/watch?v=AAAAAAAAAAA",
    ] {
        assert!(!is(link), "{link}");
    }
    assert!(is_youtube("https://www.youtube.com/@name/videos") && !is_youtube("https://youtube.com.example/"));
    assert_eq!(video_in("A [b] title [AAAAAAAAAAA].mp4").as_deref(), Some(VIDEO));
    assert_eq!(video_in("A title [1080p].mp4"), None);
    let mut j = Job::new("1".into(), crate::store::JobType::Social, format!("https://youtu.be/{VIDEO}"), "/out".into());
    j.resolved_paths = vec!["/out/Called something else.mp4".into()];
    j.options.sponsor_parts.insert(VIDEO.into(), vec![[1.0, 9.0]]);
    assert_eq!(kept(&j, "Called something else.mp4"), [[1.0, 9.0]]);
    j.resolved_paths.push("/out/b.mp4".into());
    assert!(kept(&j, "b.mp4").is_empty(), "it could be either");
}

#[test]
fn only_what_is_about_this_video() {
    let s = |from, to, length| Segment { segment: [from, to], video_duration: length, ..Default::default() };
    assert_eq!(fitting(&[s(50.0, 59.5, 60.0), s(0.4, 5.0, 60.3), s(5.5, 8.0, 0.0)], 60.0), [[0.0, 8.0], [50.0, 60.0]]);
    assert!(fitting(&[s(10.0, 20.0, 90.0), s(10.0, 20.0, 58.0)], 60.0).is_empty(), "another version of it");
    assert_eq!(fitting(&[s(10.0, 50.0, 58.5)], 60.0), [[10.0, 50.0]], "as yt-dlp has it");
    assert_eq!(fitting(&[s(10.0, 20.0, 90.0)], 0.0), [[10.0, 20.0]]);
    assert!(tidy(vec![[10.0, 10.5]], 60.0).is_empty());
}

#[tokio::test]
async fn tells_only_the_beginning_of_a_hash() {
    let asked = Arc::new(Mutex::new(vec![]));
    let srv = service(asked.clone(), || Reply::ok(marked(&[[10.0, 20.0], [30.0, 30.0]], 60.0))).await;
    let got = Service(srv.url("")).video(VIDEO).await.unwrap();
    assert_eq!(got.iter().map(|s| s.segment).collect::<Vec<_>>(), [[10.0, 20.0]], "one without a length is none");
    let asked = asked.lock().unwrap().remove(0);
    assert!(asked.starts_with("/api/skipSegments/dd20?categories=") && !asked.contains(VIDEO), "{asked}");
    assert!(asked.contains("sponsor") && asked.contains("selfpromo") && asked.contains("interaction"), "{asked}");
    let none = service(Default::default(), || Reply::status(404)).await;
    assert!(Service(none.url("")).video(VIDEO).await.unwrap().is_empty());
}

#[tokio::test]
async fn yt_dlp_never_hears_that_it_failed() {
    let get = async |r: &Relay, path: &str| {
        let r = reqwest::get(format!("{}{path}", r.url)).await.unwrap();
        (r.status().as_u16(), r.text().await.unwrap())
    };
    let asked = Arc::new(Mutex::new(vec![]));
    let srv = service(asked.clone(), || Reply::ok(marked(&[[10.0, 20.0], [30.0, 30.0]], 60.0))).await;
    let r = Relay::start(Service(srv.url("")), |_| panic!("it works")).await.unwrap();
    let (status, text) = get(&r, "/api/skipSegments/dd20?service=YouTube").await;
    let all: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!((status, all[1]["videoID"].as_str()), (200, Some(VIDEO)));
    let one = serde_json::json!([{ "segment": [10.0, 20.0], "category": "sponsor", "actionType": "skip", "videoDuration": 60.0 }]);
    assert_eq!(all[1]["segments"], one, "what yt-dlp would trip over isn't passed on");
    assert_eq!(get(&r, "/api/skipSegments/AAAAAAAAAAA").await.0, 404);
    assert_eq!(asked.lock().unwrap().len(), 1, "nothing but that goes there");

    for bad in [Reply::status(500), Reply::ok("<html>")] {
        let srv = service(Default::default(), move || bad.clone()).await;
        let said = Arc::new(Mutex::new(vec![]));
        let to = said.clone();
        let r = Relay::start(Service(srv.url("")), move |why| to.lock().unwrap().push(why.to_string())).await.unwrap();
        assert_eq!(get(&r, "/api/skipSegments/dd20").await.0, 404);
        for _ in 0..TRIES {
            assert_eq!(get(&r, "/api/skipSegments/dd20").await.0, 404);
        }
        let said = said.lock().unwrap();
        assert!(said.len() == TRIES && said[0].contains("going on without it"), "{said:?}");
    }
}

#[test]
fn what_yt_dlp_and_mpv_are_told() {
    assert!(ytdlp_args(Mode::Off, "http://x").is_empty());
    let all = "sponsor,selfpromo,interaction";
    assert_eq!(ytdlp_args(Mode::Skip, "http://x"), ["--sponsorblock-mark", all, "--embed-chapters", "--sponsorblock-api", "http://x"]);
    assert_eq!(ytdlp_args(Mode::Cut, "http://x"), ["--sponsorblock-remove", all, "--sponsorblock-api", "http://x"]);
    assert_eq!((Mode::of(""), Mode::of("off"), Mode::of(SKIP), Mode::of(CUT)), (Mode::Off, Mode::Off, Mode::Skip, Mode::Cut));

    let t = tempfile::tempdir().unwrap();
    let path = script_in(t.path()).unwrap();
    std::fs::write(&path, "an older one").unwrap();
    script_in(t.path()).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SCRIPT);
    assert!(SCRIPT.contains(&format!("\"{CHAPTER}\"")), "they go by the same name");
    let windows = std::path::Path::new(r"C:\Users\A, B;C\godl\godl-sponsor.lua");
    assert_eq!(mpv_args_with(windows, &[]), [r"--script=C:\Users\A, B;C\godl\godl-sponsor.lua"]);
    let parts = [Segment { video_duration: 60.0, ..[10.5, 20.0].into() }, [30.0, 40.0].into()];
    assert_eq!(mpv_args_with(windows, &parts)[1], "--script-opts-append=godl-sponsor-parts=10.5-20-60/30-40-0");
}
