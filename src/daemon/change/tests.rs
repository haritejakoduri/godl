use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;

use super::*;
use crate::{
    daemon::{
        Request,
        protocol::Cmd,
        tests::{Rig, body, file_server, rig, serve, stuck_server},
    },
    store::JobOptions,
    testutil::Reply,
};

#[test]
fn names_keep_their_extension() {
    let as_file = |new: &str, old: &str| cleaned(new, old, false).unwrap();
    assert_eq!(as_file(" Holiday ", "a.mp4"), "Holiday.mp4");
    assert_eq!(as_file("Holiday.MP4", "a.mp4"), "Holiday.MP4");
    assert_eq!(as_file("Holiday.mkv", "a.mp4"), "Holiday.mkv", "on purpose");
    assert_eq!(as_file("Part 1.5", "a.mp4"), "Part 1.5.mp4", "no extension");
    assert_eq!(as_file("St. Moritz in spring", "a.mp4"), "St. Moritz in spring.mp4");
    assert_eq!(as_file("backup", "a.tar.gz"), "backup.tar.gz");
    assert_eq!(as_file(".mkv", "a.zip"), ".mkv.zip", "only a dot in front");
    assert_eq!(as_file("LICENSE", "README"), "LICENSE");
    assert_eq!(cleaned("My show", "a.b", true).unwrap(), "My show");
    for bad in ["", "  ", "a/b", "../x", "..", ".", "a\nb", &"x".repeat(300)] {
        assert!(cleaned(bad, "", false).is_err(), "{bad:?}");
    }
}

async fn told(rig: &Rig, cmd: Cmd, id: &str, source: &str) -> std::result::Result<Job, String> {
    let r = rig.handle(Request { source: source.into(), ..Request::job(cmd, id) }).await;
    if r.ok { Ok(rig.store.job(id).unwrap()) } else { Err(r.error) }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_file_is_renamed_on_disk_too() {
    let (rig, srv) = (rig().await, file_server(body(2000)).await);
    let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("a.mp4"), |_| {}).await;
    rig.completed(&id).await;
    rig.store.modify_job(&id, |j| j.options.leave("a.mp4", 100.0, 500.0)).unwrap();
    fs::write(rig.out("taken.mp4"), "mine").unwrap();
    let e = told(&rig, Cmd::Rename, &id, "taken").await.unwrap_err();
    assert!(e.contains("already something called “taken.mp4”"), "{e}");
    assert_eq!(fs::read(rig.out("taken.mp4")).unwrap(), b"mine");

    let j = told(&rig, Cmd::Rename, &id, "Holiday").await.unwrap();
    assert_eq!(j.output, paths::to_string(&rig.out("Holiday.mp4")));
    assert!(!rig.out("a.mp4").exists() && fs::read(rig.out("Holiday.mp4")).unwrap() == body(2000));
    assert_eq!(j.options.left_at("Holiday.mp4"), Some(100.0));

    fs::remove_file(rig.out("Holiday.mp4")).unwrap();
    assert!(told(&rig, Cmd::Rename, &id, "b").await.unwrap_err().contains("isn’t where"));
}

#[tokio::test(flavor = "multi_thread")]
async fn one_thats_going_gets_its_name_at_the_end() {
    let go = std::sync::Arc::new(AtomicBool::new(false));
    let (rig, srv) = (rig().await, stuck_server(go.clone(), body(3000)).await);
    rig.set(|s| s.max_concurrent = 1);
    let a = rig.add(Cmd::AddUrl, &srv.url("/a"), &rig.out("a.bin"), |_| {}).await;
    let b = rig.add(Cmd::AddUrl, &srv.url("/b"), &rig.out("b.bin"), |_| {}).await;
    let j = told(&rig, Cmd::Rename, &a, "new").await.unwrap();
    assert_eq!((j.output, j.options.rename.as_str()), (paths::to_string(&rig.out("a.bin")), "new.bin"));
    // One that waits has it at once, and no two are to be the same.
    let j = told(&rig, Cmd::Rename, &b, "second").await.unwrap();
    assert_eq!(j.output, paths::to_string(&rig.out("second.bin")));
    go.store(true, Ordering::SeqCst);
    let j = rig.completed(&a).await;
    assert_eq!((j.output, j.options.rename.as_str()), (paths::to_string(&rig.out("new.bin")), ""));
    assert!(rig.out("new.bin").exists() && !rig.out("a.bin").exists());
    rig.completed(&b).await;
    assert!(rig.out("second.bin").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_thats_taken_by_the_end_is_left() {
    let go = std::sync::Arc::new(AtomicBool::new(false));
    let (rig, srv) = (rig().await, stuck_server(go.clone(), body(30)).await);
    let a = rig.add(Cmd::AddUrl, &srv.url("/a"), &rig.out("a.bin"), |_| {}).await;
    told(&rig, Cmd::Rename, &a, "new").await.unwrap();
    fs::write(rig.out("new.bin"), "mine").unwrap();
    go.store(true, Ordering::SeqCst);
    let j = rig.completed(&a).await;
    assert!(j.options.note.contains("kept its name") && j.output.ends_with("a.bin"), "{j:?}");
    assert_eq!(fs::read(rig.out("new.bin")).unwrap(), b"mine");
}

/// Jobs as they are once finished, without having been downloaded.
fn finished(rig: &Rig, kind: JobType, output: &Path, f: impl FnOnce(&mut Job)) -> Job {
    let mut j = Job::new(rig.store.new_id().unwrap(), kind, "s".into(), paths::to_string(output));
    (j.status, j.options.ended) = (JobStatus::Completed, 5);
    f(&mut j);
    rig.store.create_job(&mut j).unwrap();
    j
}

#[tokio::test(flavor = "multi_thread")]
async fn all_thats_known_of_it_moves_along() {
    let rig = rig().await;
    let out = rig.out("");
    let p = |n: &str| paths::to_string(&rig.out(n));
    fs::create_dir_all(rig.out("Show/S1")).unwrap();
    fs::write(rig.out("Show/S1/e1.mkv"), "1").unwrap();
    let t = finished(&rig, JobType::Torrent, &out, |j| {
        j.resolved_paths = vec!["Show".into()];
        j.options.leave("Show/S1/e1.mkv", 50.0, 500.0);
    });
    let j = told(&rig, Cmd::Rename, &t.id, "Our show 2.0").await.unwrap();
    assert_eq!((j.resolved_paths[0].as_str(), j.options.was.as_str()), ("Our show 2.0", "Show"));
    assert_eq!(j.options.left_at("Our show 2.0/S1/e1.mkv"), Some(50.0));
    assert!(rig.out("Our show 2.0/S1/e1.mkv").exists());
    // It's checked by the name it came with, and has the other after that.
    rig.name_back(&t.id);
    assert!(rig.out("Show/S1/e1.mkv").exists());
    rig.name_at_last(&t.id);
    let j = rig.store.job(&t.id).unwrap();
    assert!(rig.out("Our show 2.0/S1/e1.mkv").exists() && j.options.was == "Show" && j.options.rename.is_empty());

    let names = ["V [x].mp4", "V [x].en.srt"];
    names.iter().for_each(|n| fs::write(rig.out(n), "").unwrap());
    let v = finished(&rig, JobType::Social, &out, |j| j.resolved_paths = names.map(p).into());
    let j = told(&rig, Cmd::Rename, &v.id, "Film").await.unwrap();
    assert_eq!(j.resolved_paths, ["Film.mp4", "Film.en.srt"].map(p));
    assert!(rig.out("Film.en.srt").exists());
    let two = finished(&rig, JobType::Social, &out, |j| j.resolved_paths = ["A.mp4", "B.mp4"].map(p).into());
    assert!(told(&rig, Cmd::Rename, &two.id, "Film").await.unwrap_err().contains("several files"));

    fs::create_dir_all(rig.out("docs/deep")).unwrap();
    fs::write(rig.out("docs/deep/a.txt"), "").unwrap();
    let w = finished(&rig, JobType::WebDav, &out, |j| j.resolved_paths = vec![p("docs/deep/a.txt")]);
    let j = told(&rig, Cmd::Rename, &w.id, "papers").await.unwrap();
    // As paths, for Windows takes either slash.
    assert_eq!(j.resolved_paths.iter().map(Path::new).collect::<Vec<_>>(), [rig.out("papers/deep/a.txt")]);

    fs::create_dir(rig.out("pack")).unwrap();
    let u = finished(&rig, JobType::Url, &rig.out("pack.zip"), |j| j.options.unpacked = vec![p("pack")]);
    let j = told(&rig, Cmd::Rename, &u.id, "parcel").await.unwrap();
    assert_eq!((j.output, j.options.unpacked), (p("parcel.zip"), vec![p("parcel")]), "its archive is gone already");
    assert!(rig.out("parcel").is_dir());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_goes_before_others() {
    let go = std::sync::Arc::new(AtomicBool::new(false));
    let (rig, srv) = (rig().await, stuck_server(go.clone(), body(10)).await);
    rig.set(|s| s.max_concurrent = 1);
    let mut ids = vec![];
    for n in ["0", "1", "2", "3", "4"] {
        ids.push(rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out(n), |_| {}).await);
    }
    let order = || rig.store.queued_jobs().unwrap().iter().map(|j| ids.iter().position(|i| *i == j.id).unwrap()).collect::<Vec<_>>();
    assert_eq!(order(), [1, 2, 3, 4]);
    told(&rig, Cmd::Move, &ids[3], "first").await.unwrap();
    assert_eq!(order(), [3, 1, 2, 4]);
    told(&rig, Cmd::Move, &ids[4], &ids[2]).await.unwrap();
    assert_eq!(order(), [3, 1, 4, 2]);
    told(&rig, Cmd::Move, &ids[3], "").await.unwrap();
    assert_eq!(order(), [1, 4, 2, 3]);
    told(&rig, Cmd::Move, &ids[2], "first").await.unwrap();
    assert_eq!(order(), [2, 1, 4, 3]);
    ids.push(rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("5"), |_| {}).await);
    let last = rig.store.queued_jobs().unwrap().pop().unwrap().id;
    assert_eq!(last, ids[5], "a new one comes last");
    assert!(told(&rig, Cmd::Move, &ids[0], "first").await.unwrap_err().contains("waiting"));
    rig.set(|s| s.max_concurrent = 1);
    go.store(true, Ordering::SeqCst);
    for id in &ids {
        rig.completed(id).await;
    }
}

/// A server where the first link stops working part way.
async fn expiring(data: Bytes, tag: &'static str, ranges: bool) -> crate::testutil::Server {
    serve(move |r| match r.path.as_str() {
        "/gone" => Reply::status(403),
        "/other" => Reply::file(&r, &body(data.len() + 1).slice(1..)).with("ETag", tag),
        _ if !ranges => Reply::ok(if r.method == "HEAD" { Bytes::new() } else { data.clone() }).with("Content-Length", data.len()),
        _ => Reply::file(&r, &data).with("ETag", tag),
    })
    .await
}

/// One that's half here, by the link "/gone".
fn half(rig: &Rig, srv: &crate::testutil::Server, data: &Bytes, name: &str) -> Job {
    let n = data.len() / 2;
    fs::write(rig.out(name), &data[..n]).unwrap();
    let mut j = Job::new(rig.store.new_id().unwrap(), JobType::Url, srv.url("/gone"), paths::to_string(&rig.out(name)));
    (j.status, j.concurrency) = (JobStatus::Failed, 1);
    (j.bytes_done, j.resume_offset, j.bytes_total) = (n as i64, n as i64, data.len() as i64);
    j.options = JobOptions { etag: "\"v1\"".into(), ..Default::default() };
    rig.store.create_job(&mut j).unwrap();
    j
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_link_goes_on_with_the_same_file() {
    let (rig, data) = (rig().await, body(200_000));
    let srv = expiring(data.clone(), "\"v1\"", true).await;
    let j = half(&rig, &srv, &data, "a.bin");
    let again = rig.handle(Request::job(Cmd::Resume, &j.id)).await;
    assert!(again.ok);
    let failed = rig.ended(&j.id).await;
    assert_eq!((failed.status, failed.bytes_done), (JobStatus::Failed, 100_000), "the way so far isn't forgotten");
    rig.retrying.lock().unwrap().clear();

    assert!(told(&rig, Cmd::NewLink, &j.id, "file:///etc/passwd").await.is_err());
    // As large, and with something else in it.
    let r = rig.handle(Request { source: srv.url("/other"), ..Request::job(Cmd::NewLink, &j.id) }).await;
    assert!(!r.ok && r.ask && r.error.contains("different file"), "{r:?}");
    assert_eq!(rig.store.job(&j.id).unwrap().source, srv.url("/gone"));

    told(&rig, Cmd::NewLink, &j.id, &srv.url("/fresh")).await.unwrap();
    let j = rig.completed(&j.id).await;
    assert_eq!(j.source, srv.url("/fresh"));
    assert_eq!(fs::read(rig.out("a.bin")).unwrap(), data);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_file_or_a_server_without_ranges_is_asked_about() {
    let (rig, data) = (rig().await, body(100_000));
    let changed = expiring(data.clone(), "\"v2\"", true).await;
    let plain = expiring(data.clone(), "", false).await;
    for (name, srv, why) in [("a", &changed, "changed"), ("b", &plain, "from the middle")] {
        let j = half(&rig, srv, &data, name);
        let req = |sure| Request { source: srv.url("/fresh"), sure, ..Request::job(Cmd::NewLink, &j.id) };
        let r = rig.handle(req(false)).await;
        assert!(r.ask && r.error.contains(why), "{r:?}");
        assert!(rig.handle(req(true)).await.ok);
        rig.completed(&j.id).await;
        assert_eq!(fs::read(rig.out(name)).unwrap(), data);
    }
}

/// Downloaded in pieces, it goes on in the same ones.
#[tokio::test(flavor = "multi_thread")]
async fn pieces_go_on_from_a_fresh_link() {
    let (rig, data) = (rig().await, body(100_000));
    let srv = expiring(data.clone(), "\"v1\"", true).await;
    let j = half(&rig, &srv, &data, "a.bin");
    rig.store.modify_job(&j.id, |j| j.concurrency = 2).unwrap();
    let sidecar = downloader::sidecar_path(&rig.out("a.bin"));
    let mut file = data.to_vec();
    file[30_000..50_000].fill(0);
    file[70_000..].fill(0);
    fs::write(rig.out("a.bin"), &file).unwrap();
    let chunks = r#"[{"Start":0,"End":50000,"Done":30000},{"Start":50000,"End":100000,"Done":20000}]"#;
    fs::write(&sidecar, format!(r#"{{"URL":"{}","Total":100000,"Chunks":{chunks}}}"#, srv.url("/gone"))).unwrap();
    told(&rig, Cmd::NewLink, &j.id, &srv.url("/fresh")).await.unwrap();
    rig.completed(&j.id).await;
    assert_eq!(fs::read(rig.out("a.bin")).unwrap(), data);
    assert!(!sidecar.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn whats_deleted_goes_to_the_bin() {
    let (rig, srv) = (rig().await, file_server(body(50)).await);
    fs::create_dir_all(rig.dir.path().join("bin")).unwrap();
    let binned = || fs::read_dir(rig.dir.path().join("bin")).unwrap().count();
    let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("a.bin"), |_| {}).await;
    rig.completed(&id).await;
    let remove = async |id: &str, sure| rig.handle(Request { purge: true, sure, ..Request::job(Cmd::Remove, id) }).await;
    assert!(remove(&id, false).await.ok);
    assert!(!rig.out("a.bin").exists() && binned() == 1);

    // Half a file is no use to anyone.
    let j = half(&rig, &srv, &body(50), "b.bin");
    assert!(remove(&j.id, false).await.ok);
    assert!(!rig.out("b.bin").exists() && binned() == 1);

    fs::create_dir(rig.out("no-bin")).unwrap();
    fs::write(rig.out("no-bin/c.bin"), "c").unwrap();
    let j = finished(&rig, JobType::Url, &rig.out("no-bin/c.bin"), |_| {});
    let r = remove(&j.id, false).await;
    assert!(r.ask && r.error.contains("gone for good"), "{r:?}");
    assert!(rig.out("no-bin/c.bin").exists() && rig.store.job(&j.id).is_ok());
    assert!(remove(&j.id, true).await.ok);
    assert!(!rig.out("no-bin/c.bin").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_computer_sleeps_once_everything_is_done() {
    use crate::daemon::whendone::What;
    let go = std::sync::Arc::new(AtomicBool::new(false));
    let (rig, srv) = (rig().await, stuck_server(go.clone(), body(10)).await);
    let ask = async |what: &str| rig.handle(Request { source: what.into(), ..Request::new(Cmd::WhenDone) }).await;
    assert!(ask("sleep").await.error.contains("nothing is downloading"));
    let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("a"), |_| {}).await;
    assert!(!ask("explode").await.ok);
    assert_eq!(ask("shutdown").await.when_done.unwrap().what, What::Shutdown);
    assert_eq!(ask("sleep").await.when_done.unwrap().what, What::Sleep);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(ask("").await.when_done.unwrap().left, None, "it's still going");
    go.store(true, Ordering::SeqCst);
    rig.completed(&id).await;
    let did = async |n: usize| {
        for _ in 0..200 {
            if rig.when_done.did.lock().unwrap().len() >= n {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        rig.when_done.did.lock().unwrap().clone()
    };
    assert_eq!(did(1).await, [What::Sleep]);
    assert_eq!(ask("").await.when_done.unwrap().what, What::Nothing, "for one time only");

    // Stopped while it counts down.
    go.store(false, Ordering::SeqCst);
    let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("b"), |_| {}).await;
    assert!(ask("shutdown").await.ok);
    go.store(true, Ordering::SeqCst);
    rig.completed(&id).await;
    assert!(ask("nothing").await.ok);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(did(0).await, [What::Sleep]);
}
