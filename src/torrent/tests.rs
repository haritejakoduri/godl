use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::*;

const PIECE: usize = 32 << 10;

/// A three-file torrent with a loopback client seeding it.
pub(crate) struct Seed {
    pub dir: tempfile::TempDir,
    pub torrent: String,
    pub engine: Engine,
    pub content: Vec<(&'static str, Vec<u8>)>,
}

pub(crate) async fn seed() -> Seed {
    let dir = tempfile::tempdir().unwrap();
    let show = dir.path().join("src/Show");
    fs::create_dir_all(&show).unwrap();
    let content: Vec<(&str, Vec<u8>)> = [("a-episode.mkv", 2 << 20), ("b-info.nfo", 100 << 10), ("c-notes.txt", 300 << 10)]
        .into_iter()
        .map(|(n, len): (&str, usize)| (n, (0..len).map(|_| rand::random()).collect()))
        .collect();
    for (n, d) in &content {
        fs::write(show.join(n), d).unwrap();
    }
    let opts = librqbit::CreateTorrentOptions { piece_length: Some(PIECE as u32), ..Default::default() };
    let made = librqbit::create_torrent(&show, opts, &librqbit::spawn_utils::BlockingSpawner::new(1)).await.unwrap();
    let torrent = paths::to_string(&dir.path().join("show.torrent"));
    fs::write(&torrent, made.as_bytes().unwrap()).unwrap();

    let engine = Engine::isolated(dir.path().join("data"), vec![]);
    let meta = engine.resolve(&torrent).await.unwrap();
    engine.add("seed", meta, &dir.path().join("src"), &Selection::default(), 0).await.unwrap();
    wait(&engine, "seed").await;
    // Content in the torrent's own file order, which is the directory's.
    let order: Vec<String> = engine.files("seed").unwrap().into_iter().map(|f| f.path).collect();
    let mut content = content;
    content.sort_by_key(|c| order.iter().position(|p| p == c.0));
    Seed { dir, torrent, engine, content }
}

pub(crate) async fn wait(e: &Engine, job: &str) -> Progress {
    for _ in 0..300 {
        let p = e.progress(job).unwrap().unwrap();
        if p.checking.is_none() && p.done == p.total {
            return p;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the torrent never finished");
}

/// The path the daemon takes for a torrent job with --files, a change of
/// mind, and a player: only chosen files are fetched and counted, and a
/// stream returns the exact bytes.
#[tokio::test(flavor = "multi_thread")]
async fn select_stream_and_resume() {
    let s = seed().await;
    let addr = s.engine.listen_addr().await;
    let e = Engine::isolated(s.dir.path().join("data2"), vec![addr]);
    let out = s.dir.path().join("out");

    let magnet = format!("magnet:?xt=urn:btih:{}", info_hash_of(&s.torrent).unwrap());
    let meta = e.list(&magnet, Duration::from_secs(20)).await.unwrap();
    assert_eq!(meta.name, "Show");
    assert_eq!(
        meta.list(&Selection::default()).iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        s.content.iter().map(|c| c.0).collect::<Vec<_>>()
    );

    let none = e.add("j", meta.clone(), &out, &Selection::parse("*.iso").unwrap(), 0).await.unwrap_err();
    assert!(none.to_string().contains("matched none of the torrent's 3 file(s)"), "{none}");
    e.add("j", meta.clone(), &out, &Selection::parse("*.mkv").unwrap(), 0).await.unwrap();
    assert!(e.add("j2", meta, &out, &Selection::default(), 0).await.unwrap_err().to_string().contains("another job"));

    let at = |name: &str| s.content.iter().position(|c| c.0 == name).unwrap();
    let (mkv, notes) = (at("a-episode.mkv"), at("c-notes.txt"));
    let (info, mut stream) = e.stream("j", mkv).await.unwrap();
    assert_eq!(info.path, "a-episode.mkv");
    stream.seek(std::io::SeekFrom::Start(1_000_000)).await.unwrap();
    let mut got = vec![0; 50_000];
    stream.read_exact(&mut got).await.unwrap();
    assert!(got == s.content[mkv].1[1_000_000..1_050_000]);
    drop(stream);

    assert_eq!(wait(&e, "j").await.total, 2 << 20);
    assert!(fs::read(out.join("Show/a-episode.mkv")).unwrap() == s.content[mkv].1);
    // The torrent has its files in the order the disk lists them, so the
    // two can be neighbours with a piece in common.
    let pieces = |i: usize| {
        let start: usize = s.content[..i].iter().map(|c| c.1.len()).sum();
        start / PIECE..(start + s.content[i].1.len()).div_ceil(PIECE)
    };
    let common = pieces(mkv).start < pieces(notes).end && pieces(notes).start < pieces(mkv).end;
    assert!(!out.join("Show/c-notes.txt").exists(), "an unselected file appeared");
    assert_eq!(out.join("Show/c-notes.txt.part").exists(), common, "of others, only what a chosen file's pieces hold");

    let both = format!("{},{}", mkv + 1, notes + 1);
    assert!(e.select("j", &Selection::parse("9").unwrap()).await.is_err());
    e.select("j", &Selection::parse(&both).unwrap()).await.unwrap();
    assert_eq!(wait(&e, "j").await.total, (2 << 20) + (300 << 10));
    assert!(fs::read(out.join("Show/c-notes.txt")).unwrap() == s.content[notes].1);
    assert!(e.files("j").unwrap().iter().all(|f| f.selected == (f.path != "b-info.nfo")));
    assert!(s.engine.uploaded("seed") >= 2 << 20);

    // Dropped and added again with the seeder gone: it's all on disk, even
    // where a crash left the finished file under its temporary name.
    e.drop_job("j").await;
    assert!(e.files("j").is_none());
    fs::rename(out.join("Show/a-episode.mkv"), out.join("Show/a-episode.mkv.part")).unwrap();
    s.engine.close().await;
    let meta = e.resolve(&s.torrent).await.unwrap();
    e.add("j", meta, &out, &Selection::parse(&both).unwrap(), 0).await.unwrap();
    wait(&e, "j").await;
    assert!(out.join("Show/a-episode.mkv").exists());
    e.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limit_applies() {
    let s = seed().await;
    let e = Engine::isolated(s.dir.path().join("data2"), vec![s.engine.listen_addr().await]);
    // Below one block a second, which the client alone would choke on.
    let meta = e.resolve(&s.torrent).await.unwrap();
    e.add("j", meta, &s.dir.path().join("out"), &Selection::default(), 1000).await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let p = e.progress("j").unwrap().unwrap();
    assert!(p.done < 200_000, "{} bytes in 2 s", p.done);
    e.close().await;
}

#[test]
fn bad_sources() {
    assert!(info_hash_of(&format!("magnet:?xt=urn:btih:{}", "0".repeat(40))).unwrap_err().to_string().contains("zero info hash"));
    assert!(info_hash_of("magnet:?dn=x").is_err());
    assert!(info_hash_of("/no/such.torrent").unwrap_err().to_string().contains("loading torrent file"));
    let h = "ABCDEF0123456789abcdef0123456789ABCDEF01";
    assert_eq!(info_hash_of(&format!("magnet:?xt=urn:btih:{h}&dn=x")).unwrap(), h.to_lowercase());
}

/// A torrent whose names climb out of the output directory is refused.
#[test]
fn unsafe_names_are_refused() {
    let make = |name: &str, path: &str| {
        format!(
            "d4:infod5:filesld6:lengthi1e4:pathl{}:{path}eee4:name{}:{name}12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee",
            path.len(),
            name.len()
        )
    };
    parse_file(make("ok", "f").into()).unwrap();
    for (n, p) in [("..", "f"), ("ok", ".."), ("a/b", "f"), ("/etc", "f"), ("ok", "/etc/passwd")] {
        assert!(parse_file(make(n, p).into()).is_err(), "{n} {p}");
    }
}
