use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::Relaxed},
};

use super::{fake::*, *};

fn chat() -> Chat {
    Chat { id: PeerId::channel(CHANNEL).unwrap().bot_api_dialog_id().unwrap(), hash: PASS, name: "My videos".into(), own: false }
}

#[test]
fn knows_what_was_typed() {
    let a = Account::new(&format!(" {TOKEN}\n"), " 12345 ", &HASH.to_uppercase()).unwrap();
    assert_eq!((&a.token[..], a.api_id, &a.api_hash[..]), (TOKEN, 12345, HASH));
    for (token, id, hash, why) in [
        ("my_godl_bot", "12345", HASH, "bot token"),
        (TOKEN, "godl", HASH, "API ID"),
        (TOKEN, "-1", HASH, "API ID"),
        (TOKEN, "12345", "0123", "API hash"),
    ] {
        let e = Account::new(token, id, hash).err().unwrap().to_string();
        assert!(e.contains(why), "{e}");
        assert!(!e.contains(TOKEN), "{e}");
    }
    let (one, two) = (code(), code());
    assert!(one.len() == 9 && one != two);
    assert_eq!(bare(&format!(" {} ", one.to_lowercase().replace('-', " "))), bare(&one));
}

#[tokio::test]
async fn signs_in_once_and_sends_a_film() {
    let t = Fake::new().await;
    let mut a = t.account();
    let line = a.open().await.unwrap();
    assert_eq!(a.bot, "my_godl_bot");
    // It's saved and read again, and needn't sign in once more.
    drop(line);
    let mut a: Account = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
    t.lead(&mut a);
    let line = a.open().await.unwrap();
    assert_eq!(t.seen.lock().unwrap().sign_ins, 1);

    // Large enough to go in many parts at a time.
    let dir = tempfile::tempdir().unwrap();
    let film: Vec<u8> = (0..11 << 20).map(|i: u32| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    let path = dir.path().join("film.mp4");
    std::fs::write(&path, &film).unwrap();
    t.fail("part", 420, "FLOOD_WAIT_2");
    t.fail("part", 500, "INTERNAL");
    let read = Arc::new(AtomicU64::new(0));
    let p = Piece {
        name: "A film.mp4".into(),
        caption: format!("A film{}", "é".repeat(3000)),
        shows: Shows::Video { seconds: 61.5, width: 1920, height: 1080, streams: true },
        picture: Some(vec![9; 700]),
    };
    let r = read.clone();
    line.send(&chat(), &path, p, move |n| r.store(n, Relaxed)).await.unwrap();
    assert_eq!(read.load(Relaxed), film.len() as u64);
    let sent = t.sent().remove(0);
    assert!(sent.bytes == film, "all of it arrived, in order");
    assert_eq!((sent.chat, sent.pass, &sent.name[..], sent.picture.len()), (CHANNEL, PASS, "A film.mp4", 700));
    assert_eq!(sent.text.chars().count(), CAPTION);
    let d = sent.file.unwrap();
    assert!(d.mime_type == "video/mp4" && !d.force_file);
    let video = d.attributes.iter().find_map(|a| match a {
        tl::enums::DocumentAttribute::Video(v) => Some((v.supports_streaming, v.duration.round() as i32, v.w, v.h)),
        _ => None,
    });
    assert_eq!(video.map(|v| (v.0, v.2, v.3)), Some((true, 1920, 1080)));

    // A song and something else, both small.
    let path = dir.path().join("song.mp3");
    std::fs::write(&path, b"la la la").unwrap();
    let shows = Shows::Sound { seconds: 9.0, title: Some("La".into()), by: Some("Somebody".into()) };
    line.send(&chat(), &path, Piece { name: "song.mp3".into(), shows, ..Default::default() }, |_| {}).await.unwrap();
    line.send(&chat(), &path, Piece { name: "x.zip".into(), ..Default::default() }, |_| {}).await.unwrap();
    let sent = t.sent();
    let heard = sent[1].file.clone().unwrap().attributes.into_iter().find_map(|a| match a {
        tl::enums::DocumentAttribute::Audio(a) => Some((a.duration, a.title, a.performer)),
        _ => None,
    });
    assert_eq!(heard, Some((9, Some("La".into()), Some("Somebody".into()))));
    assert!(sent[1].bytes == b"la la la" && sent[2].file.as_ref().unwrap().force_file);
}

#[tokio::test]
async fn posts_songs_as_one() {
    let t = Fake::new().await;
    let line = t.account().open().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    line.head(&chat(), "An album", Some(&[9; 700])).await.unwrap();
    let mut songs = vec![];
    for n in 1..4 {
        let path = dir.path().join("song.opus");
        std::fs::write(&path, format!("la {n}")).unwrap();
        let shows = Shows::Sound { seconds: 9.0, title: Some("La".into()), by: None };
        let p = Piece { name: format!("{n}.opus"), caption: n.to_string(), shows, picture: Some(vec![n; 9]) };
        songs.push(line.keep(&chat(), &path, p, |_| {}).await.unwrap());
    }
    let all = |sent: Vec<Sent>| sent.into_iter().map(|s| (s.block, s.text, s.name, s.picture.len())).collect::<Vec<_>>();
    assert_eq!(all(t.sent()), [(0, "An album".into(), String::new(), 700)], "nothing else is posted yet");
    assert_eq!(songs.len(), 3);
    line.together(&chat(), &songs).await.unwrap();
    // One is no block, and some don't go as one.
    line.together(&chat(), &songs[..1]).await.unwrap();
    t.fail("block", 400, "MEDIA_INVALID");
    line.together(&chat(), &songs[1..]).await.unwrap();
    let want = [(1, 1), (1, 2), (1, 3), (0, 1), (0, 2), (0, 3)].map(|(b, n)| (b, n.to_string(), format!("{n}.opus"), 9));
    assert_eq!(all(t.sent().split_off(1)), want);
    assert_eq!(t.sent()[1].file.as_ref().unwrap().mime_type, "audio/ogg");
    // A cover that isn't taken doesn't keep the album away.
    t.fail("post", 400, "PHOTO_INVALID_DIMENSIONS");
    line.head(&chat(), "Another", Some(&[9; 700])).await.unwrap();
    assert_eq!(all(t.sent()).pop().unwrap(), (0, "Another".into(), String::new(), 0));
}

#[tokio::test]
async fn says_what_is_wrong() {
    let t = Fake::new().await;
    let mut a = t.account();
    a.token = "123456789:AAF-of-somebody-else-entirely".into();
    let e = a.open().await.err().unwrap();
    assert!(e.to_string().contains("@BotFather") && kind(&e) == Kind::Never, "{e}");

    let mut a = t.account();
    t.fail("sign in", 400, "API_ID_INVALID");
    assert!(a.open().await.err().unwrap().to_string().contains("my.telegram.org"));

    let line = a.open().await.unwrap();
    let wrong = Chat { hash: 1, ..chat() };
    let e = line.say(&wrong, "Hello").await.unwrap_err();
    assert!(e.to_string().contains("admin") && kind(&e) == Kind::Never, "{e}");
    t.fail("post", 401, "AUTH_KEY_UNREGISTERED");
    assert_eq!(kind(&line.say(&chat(), "Hello").await.unwrap_err()), Kind::SignIn);
    let line = a.open().await.unwrap();
    // It had arrived before.
    t.fail("post", 400, "RANDOM_ID_DUPLICATE");
    line.say(&chat(), "Hello").await.unwrap();
    // Much too long to wait here.
    t.fail("post", 420, "FLOOD_WAIT_9000");
    assert_eq!(kind(&line.say(&chat(), "Hello").await.unwrap_err()), Kind::Later);
    line.sign_out().await;
    assert_eq!(kind(&line.say(&chat(), "Hello").await.unwrap_err()), Kind::SignIn);
}

#[tokio::test]
async fn finds_the_channel_by_a_code() {
    let t = Fake::new().await;
    let mut a = t.account();
    for again in [false, true] {
        let mut line = a.open().await.unwrap();
        let waits = tokio::spawn(async move { (line.wait_for("7K2M-QX4D").await, line) });
        tokio::time::sleep(Duration::from_millis(300)).await;
        // What others write is nobody's business.
        t.post(2 + 2 * again as i32, "Is this 7K2M-QX4D?");
        t.post(3 + 2 * again as i32, " 7k2m qx4d ");
        let (found, line) = tokio::time::timeout(Duration::from_secs(20), waits).await.unwrap().unwrap();
        let found = found.unwrap();
        assert_eq!(found, chat());
        line.say(&found, "Here it is").await.unwrap();
    }
    assert_eq!(t.sent().len(), 2);
}

#[tokio::test]
async fn nobody_there() {
    let t = Fake::new().await;
    let mut a = t.account();
    drop(t);
    let e = a.open().await.err().unwrap();
    assert!(kind(&e) == Kind::Later && e.to_string().contains("can’t be reached"), "{e}");
}
