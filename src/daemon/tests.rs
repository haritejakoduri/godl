use std::{
    fs,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Instant,
};

use bytes::Bytes;
use tempfile::TempDir;

use super::{
    jobs::{delete_files, retry_delay},
    parts::under,
    run::*,
    *,
};
use crate::{
    connections::{Connection, Kind as ConnKind},
    httpserve::random_token,
    store::{JobOptions, VIA_P2P, VIA_TORBOX},
    testutil::{Reply, Server},
    torrent,
};

pub(super) use crate::{testutil::serve, webdav::tests::dav};

/// A daemon with its own state and an output folder.
pub(super) struct Rig {
    pub(super) d: Arc<Daemon>,
    pub(super) dir: TempDir,
}

impl std::ops::Deref for Rig {
    type Target = Arc<Daemon>;
    fn deref(&self) -> &Arc<Daemon> {
        &self.d
    }
}

pub(super) async fn rig() -> Rig {
    rig_with(vec![], Duration::from_millis(5)).await
}

async fn rig_with(peers: Vec<std::net::SocketAddr>, retry: Duration) -> Rig {
    rig_timed(peers, retry, Duration::from_secs(900)).await
}

/// One that leaves a site which takes it for a bot alone for so long.
#[cfg(unix)]
pub(super) async fn rig_with_bot(bot: Duration) -> Rig {
    rig_timed(vec![], Duration::from_millis(5), bot).await
}

async fn rig_timed(peers: Vec<std::net::SocketAddr>, retry: Duration, bot: Duration) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let p = |n: &str| dir.path().join(n);
    fs::create_dir(p("out")).unwrap();
    let ms = Duration::from_millis;
    let timing = Timing { torbox_poll: ms(15), torbox_queue_poll: ms(15), torbox_meta: ms(100), retry, bot };
    let engine = Engine::isolated(p("torrent"), peers);
    let d = Daemon::build(dir.path().into(), &p("godl.db"), Book::at(p("connections.json")), engine, timing).unwrap();
    let rig = Rig { d, dir };
    // It would only keep them waiting.
    rig.set(|s| s.site_gentle = false);
    rig
}

impl Rig {
    pub(super) fn out(&self, name: &str) -> PathBuf {
        self.dir.path().join("out").join(name)
    }

    pub(super) fn set(&self, f: impl FnOnce(&mut Settings)) {
        let mut s = self.settings();
        f(&mut s);
        self.adopt_settings(s);
    }

    async fn ask(&self, req: Request) -> Response {
        self.handle(req).await
    }

    /// Adds a job and returns its ID.
    pub(super) async fn add(&self, cmd: Cmd, source: &str, output: &Path, f: impl FnOnce(&mut Request)) -> String {
        let mut req = Request { source: source.into(), output: paths::to_string(output), ..Request::new(cmd) };
        f(&mut req);
        let r = self.ask(req).await;
        assert!(r.ok, "{}", r.error);
        r.job.unwrap().job.id
    }

    pub async fn until(&self, id: &str, what: &str, f: impl Fn(&JobView) -> bool) -> JobView {
        let start = Instant::now();
        loop {
            let v = self.view(self.store.job(id).unwrap());
            if f(&v) {
                return v;
            }
            assert!(start.elapsed() < Duration::from_secs(15), "job never {what}: {v:?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    pub(super) async fn ended(&self, id: &str) -> Job {
        let stopped = |v: &JobView| !matches!(v.job.status, JobStatus::Active | JobStatus::Queued) && self.runtime(id).is_none();
        self.until(id, "ended", stopped).await.job
    }

    pub(super) async fn completed(&self, id: &str) -> Job {
        let j = self.ended(id).await;
        assert_eq!(j.status, JobStatus::Completed, "{}", j.error_msg);
        j
    }
}

pub(super) fn body(n: usize) -> Bytes {
    (0..n).map(|i| (i / 251 + i) as u8).collect::<Vec<_>>().into()
}

pub(super) async fn file_server(data: Bytes) -> Server {
    serve(move |r| Reply::file(&r, &data)).await
}

/// Answers nothing until told to, or for so long that the test has failed:
/// it couldn't end while this waits.
pub(super) async fn stuck_server(go: Arc<AtomicBool>, data: Bytes) -> Server {
    serve(move |r| {
        let start = Instant::now();
        while !go.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Reply::file(&r, &data)
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn url_job_from_add_to_purge() {
    let (rig, data) = (rig().await, body(300_000));
    let srv = file_server(data.clone()).await;
    let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("f.bin"), |r| r.concurrency = 4).await;
    let j = rig.completed(&id).await;
    assert_eq!((j.bytes_done, j.bytes_total, j.options.files), (300_000, 300_000, 0));
    assert!((0..60).contains(&(chrono::Local::now().timestamp() - j.options.ended)), "{}", j.options.ended);
    // New to the user until it's opened.
    assert!(j.options.fresh && !rig.ask(Request::job(Cmd::Seen, &id)).await.job.unwrap().job.options.fresh);
    assert!(fs::read(rig.out("f.bin")).unwrap() == data);
    let files = rig.ask(Request::job(Cmd::JobFiles, &id)).await;
    assert_eq!((files.files[0].path.as_str(), files.files[0].length, files.live), ("f.bin", 300_000, false));

    let r = rig.ask(Request { purge: true, ..Request::job(Cmd::Remove, &id) }).await;
    assert_eq!(r.job.unwrap().job.id, id);
    assert!(!rig.out("f.bin").exists() && rig.snapshot().is_empty());
    assert_eq!(rig.ask(Request::job(Cmd::Pause, &id)).await.error, format!("job {id} not found"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_on_its_way_and_what_isnt_a_link() {
    let (rig, srv) = (rig().await, file_server(body(9 << 20)).await);
    let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("f"), |r| (r.concurrency, r.limit_rate) = (4, 1 << 20)).await;
    rig.until(&id, "got going", |v| v.job.bytes_done > 0).await;
    let f = &rig.ask(Request::job(Cmd::JobFiles, &id)).await.files[0];
    assert!((1..9 << 20).contains(&f.done) && f.length == 9 << 20, "{f:?}");
    let r = rig.ask(Request { source: "file.zip".into(), ..Request::new(Cmd::AddUrl) }).await;
    assert_eq!(r.error, r#""file.zip" isn't a link; those start with https:// or http://"#);
    assert_eq!(rig.snapshot().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_resume_cancel_and_retry() {
    let go = Arc::new(AtomicBool::new(false));
    let (rig, srv) = (rig().await, stuck_server(go.clone(), body(5000)).await);
    let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("f"), |_| {}).await;
    let status = async |cmd| {
        let r = rig.ask(Request::job(cmd, &id)).await;
        r.job.map(|j| j.job.status).ok_or(r.error)
    };
    assert_eq!(status(Cmd::Retry).await.unwrap_err(), format!("job {id} is already active"));
    assert_eq!(status(Cmd::Pause).await, Ok(JobStatus::Paused));
    assert_eq!(status(Cmd::Pause).await.unwrap_err(), format!("job {id} is paused, not active"));
    assert_eq!(status(Cmd::Resume).await, Ok(JobStatus::Active));
    assert_eq!(status(Cmd::Cancel).await, Ok(JobStatus::Canceled));
    assert_eq!(status(Cmd::Resume).await.unwrap_err(), format!("job {id} is canceled, cannot resume"));
    go.store(true, Ordering::SeqCst);
    status(Cmd::Retry).await.unwrap();
    rig.completed(&id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_concurrency_setting_queues_the_rest() {
    let go = Arc::new(AtomicBool::new(false));
    let (rig, srv) = (rig().await, stuck_server(go.clone(), body(10)).await);
    rig.set(|s| s.max_concurrent = 1);
    let mut ids = vec![];
    for i in 0..3 {
        ids.push(rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out(&i.to_string()), |_| {}).await);
    }
    let statuses = || ids.iter().map(|id| rig.store.job(id).unwrap().status).collect::<Vec<_>>();
    assert_eq!(statuses(), [JobStatus::Active, JobStatus::Queued, JobStatus::Queued]);
    // Raising the limit starts what was waiting, at once.
    rig.apply_settings(Settings { max_concurrent: 2, ..rig.settings() }).await.unwrap();
    assert_eq!(statuses(), [JobStatus::Active, JobStatus::Active, JobStatus::Queued]);
    go.store(true, Ordering::SeqCst);
    for id in &ids {
        rig.completed(id).await;
    }
}

/// Nothing takes the place of what stops, and nothing starts by itself
/// afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn everything_pauses_and_resumes_at_once() {
    let go = Arc::new(AtomicBool::new(false));
    let (srv, gone) = (stuck_server(go.clone(), body(10)).await, serve(|_| Reply::status(404)).await);
    let rig = rig_with(vec![], Duration::from_secs(60)).await;
    rig.set(|s| (s.max_concurrent, s.auto_retry, s.auto_retry_max_attempts) = (2, true, 3));
    let failed = rig.add(Cmd::AddUrl, &gone.url("/f"), &rig.out("failed"), |_| {}).await;
    let v = rig.until(&failed, "failed", |v| v.job.status == JobStatus::Failed && v.retry_in > 0).await;
    assert!((55..=60).contains(&v.retry_in), "{v:?}");
    let mut ids = vec![];
    for i in 0..4 {
        ids.push(rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out(&i.to_string()), |_| {}).await);
    }
    rig.ask(Request::job(Cmd::Cancel, &ids[0])).await;
    ids[0] = failed;

    let statuses = || ids.iter().map(|id| rig.store.job(id).unwrap().status).collect::<Vec<_>>();
    assert!(rig.ask(Request::new(Cmd::PauseAll)).await.ok);
    assert_eq!(statuses(), [JobStatus::Paused; 4]);
    assert_eq!(rig.view(rig.store.job(&ids[0]).unwrap()).retry_in, 0);
    rig.start_queued();
    assert!(ids.iter().all(|id| rig.runtime(id).is_none()));

    assert!(rig.ask(Request::new(Cmd::ResumeAll)).await.ok);
    assert!(statuses()[1..].iter().filter(|s| **s == JobStatus::Queued).count() >= 1, "no more at once than before");
    go.store(true, Ordering::SeqCst);
    for id in &ids[1..] {
        rig.completed(id).await;
    }
    rig.until(&ids[0], "failed again", |v| v.job.status == JobStatus::Failed && v.retry_in > 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_waits_can_be_started_now() {
    let go = Arc::new(AtomicBool::new(false));
    let (rig, srv) = (rig().await, stuck_server(go.clone(), body(10)).await);
    rig.set(|s| s.max_concurrent = 1);
    let mut ids = vec![];
    for i in 0..3 {
        ids.push(rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out(&i.to_string()), |_| {}).await);
    }
    let statuses = || ids.iter().map(|id| rig.store.job(id).unwrap().status).collect::<Vec<_>>();
    assert_eq!(statuses(), [JobStatus::Active, JobStatus::Queued, JobStatus::Queued]);
    assert_eq!(rig.ask(Request::job(Cmd::Resume, &ids[2])).await.job.unwrap().job.status, JobStatus::Active);
    assert_eq!(statuses(), [JobStatus::Active, JobStatus::Queued, JobStatus::Active]);
    go.store(true, Ordering::SeqCst);
    for id in &ids {
        rig.completed(id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_store_doesnt_spin_the_queue() {
    let (rig, srv) = (rig().await, file_server(body(10)).await);
    rig.store.exec("CREATE TRIGGER no BEFORE UPDATE OF status ON jobs BEGIN SELECT RAISE(ABORT, 'no'); END");
    let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("f"), |_| {}).await;
    assert_eq!(rig.store.job(&id).unwrap().status, JobStatus::Queued);
    assert!(rig.runtime(&id).is_none());
    rig.store.exec("DROP TRIGGER no");
    rig.start_queued();
    rig.completed(&id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failures_are_retried_up_to_the_limit() {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let srv = serve(move |_| {
        h.fetch_add(1, Ordering::SeqCst);
        Reply::status(404)
    })
    .await;
    let rig = rig().await;
    rig.set(|s| (s.auto_retry, s.auto_retry_max_attempts) = (true, 2));
    let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("f"), |_| {}).await;
    let v = rig.until(&id, "gave up", |v| v.job.status == JobStatus::Failed && !v.job.error_msg.contains("auto-retry")).await;
    assert_eq!(v.job.retry_count, 2);
    assert!(v.job.error_msg.contains("404"), "{}", v.job.error_msg);
    // A retry by hand starts the count again.
    rig.set(|s| s.auto_retry = false);
    rig.ask(Request::job(Cmd::Retry, &id)).await;
    assert_eq!(rig.ended(&id).await.retry_count, 0);
}

#[test]
fn retry_delays_triple_up_to_five_minutes() {
    let secs: Vec<u64> = [1, 2, 3, 4, 5, 60].map(|n| retry_delay(Duration::from_secs(5), n).as_secs()).into();
    assert_eq!(secs, [5, 15, 45, 135, 300, 300]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_daemon_picks_up_where_the_last_stopped() {
    let (rig, srv) = (rig().await, file_server(body(100)).await);
    let mk = |id: &str, status| {
        let mut j = Job { status, ..Job::new(id.into(), JobType::Url, srv.url("/f"), paths::to_string(&rig.out(id))) };
        rig.store.create_job(&mut j).unwrap();
        rig.store.update_status(id, status, "").unwrap();
    };
    mk("active", JobStatus::Active);
    mk("queued", JobStatus::Queued);
    mk("seeding", JobStatus::Seeding);
    mk("paused", JobStatus::Paused);
    rig.resume_interrupted();
    rig.completed("active").await;
    rig.completed("queued").await;
    assert_eq!(rig.store.job("seeding").unwrap().status, JobStatus::Completed);
    assert_eq!(rig.store.job("paused").unwrap().status, JobStatus::Paused);
}

#[tokio::test]
async fn progress_reaches_the_store_only_now_and_then() {
    let rig = rig().await;
    let mut j = Job::new("j".into(), JobType::Url, "s".into(), "o".into());
    rig.store.create_job(&mut j).unwrap();
    let rt = Runtime::new(&j);
    let stored = || {
        let j = rig.store.job("j").unwrap();
        (j.bytes_done, j.resume_offset)
    };
    rig.report("j", &rt, 100, 1 << 30, true);
    assert_eq!(stored(), (100, 100));
    rig.report("j", &rt, 200, 1 << 30, true);
    assert_eq!(stored(), (100, 100), "too soon to write again");
    assert_eq!(rt.live.lock().unwrap().done, 200);
    rig.report("j", &rt, 9 << 20, 1 << 30, false);
    assert_eq!(stored(), (9 << 20, 100));
}

#[tokio::test]
async fn new_jobs_are_checked_and_take_the_default_limit() {
    let rig = rig().await;
    rig.set(|s| s.default_rate_limit = "500K".into());
    let req =
        |rate, pieces| Request { source: "x".into(), output: "/tmp/x".into(), limit_rate: rate, concurrency: pieces, ..Default::default() };
    assert_eq!(rig.create_job(JobType::Url, req(0, 0)).unwrap().limit_rate, 500 * 1024);
    assert_eq!(rig.create_job(JobType::Url, req(7, 0)).unwrap().limit_rate, 7);
    assert!(rig.create_job(JobType::Url, req(0, 65)).unwrap_err().to_string().contains("at most 64"));
    assert!(rig.create_job(JobType::Url, Request::default()).is_err());
}

#[tokio::test]
async fn settings_are_validated_and_the_global_cap_applies_at_once() {
    let rig = rig().await;
    let with = |f: fn(&mut Settings)| {
        let mut s = rig.settings();
        f(&mut s);
        rig.apply_settings(s)
    };
    for bad in [
        (|s| s.max_concurrent = -1) as fn(&mut Settings),
        |s| s.default_rate_limit = "fast".into(),
        |s| s.global_rate_limit = "-1".into(),
        |s| s.auto_retry_max_attempts = 0,
    ] {
        assert!(with(bad).await.is_err());
    }
    let held = rig.global_limiter.clone();
    with(|s| s.global_rate_limit = "2M".into()).await.unwrap();
    assert_eq!(held.rate(), 2 << 20, "running jobs hold this limiter");
    assert_eq!(rig.store.settings().unwrap(), rig.settings());
}

#[tokio::test]
async fn how_a_torrent_is_fetched_is_settled_when_its_added() {
    let rig = rig().await;
    let via = |v: &str| {
        let mut o = JobOptions { via: v.into(), ..Default::default() };
        rig.resolve_via(&mut o).map(|()| o.via)
    };
    assert_eq!(via("").unwrap(), "");
    assert!(via(VIA_TORBOX).is_err(), "no key");
    assert!(via("pigeon").is_err());
    rig.set(|s| (s.torbox_api_key, s.torbox_default) = ("k".into(), true));
    assert_eq!((via("").unwrap(), via(VIA_P2P).unwrap()), (VIA_TORBOX.into(), String::new()));
}

fn connect_nas(rig: &Rig, srv: &Server) {
    let c = Connection {
        name: "nas".into(),
        kind: ConnKind::WebDav,
        url: srv.url("/dav"),
        username: String::new(),
        password: String::new(),
        insecure: false,
        created_at: chrono::Local::now(),
    };
    rig.connections.add(c).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn webdav_folder_keeps_its_name_and_refetches_whats_missing() {
    let files = vec![("/pics/a.jpg", body(1000)), ("/pics/trip/b.jpg", body(2000)), ("/pics/trip/c.jpg", body(30))];
    let gets = Arc::new(AtomicUsize::new(0));
    let (g, d) = (gets.clone(), dav(files));
    let srv = serve(move |r| {
        g.fetch_add((r.method == "GET") as usize, Ordering::SeqCst);
        d(&r)
    })
    .await;
    let rig = rig().await;
    connect_nas(&rig, &srv);
    let id = rig.add(Cmd::AddWebDav, "nas:/pics", &rig.out(""), |_| {}).await;
    let j = rig.completed(&id).await;
    assert_eq!((j.bytes_done, j.bytes_total, j.resolved_paths.len()), (3030, 3030, 3));
    assert!(fs::read(rig.out("pics/trip/b.jpg")).unwrap() == body(2000));

    // Run again with one file gone: only that one is fetched.
    fs::remove_file(rig.out("pics/trip/c.jpg")).unwrap();
    rig.store.update_status(&id, JobStatus::Paused, "").unwrap();
    assert_eq!(rig.ask(Request::job(Cmd::JobFiles, &id)).await.files.len(), 2);
    gets.store(0, Ordering::SeqCst);
    rig.ask(Request::job(Cmd::Resume, &id)).await;
    assert_eq!(rig.completed(&id).await.bytes_done, 3030);
    assert_eq!(gets.load(Ordering::SeqCst), 1);
    rig.ask(Request { purge: true, ..Request::job(Cmd::Remove, &id) }).await;
    assert!(!rig.out("pics/a.jpg").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_webdav_job_takes_its_unfinished_file_too() {
    let d = dav(vec![("/a.bin", body(3 << 20))]);
    let srv = serve(move |r| d(&r)).await;
    let rig = rig().await;
    connect_nas(&rig, &srv);
    let id = rig.add(Cmd::AddWebDav, "nas:/a.bin", &rig.out(""), |r| r.limit_rate = 1 << 20).await;
    rig.until(&id, "under way", |v| v.job.bytes_done > 0).await;
    assert!(rig.out("a.bin").exists());
    rig.ask(Request { purge: true, ..Request::job(Cmd::Remove, &id) }).await;
    assert!(!rig.out("a.bin").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn webdav_single_file_and_unknown_connection() {
    let rig = rig().await;
    let d = dav(vec![("/pics/a.jpg", body(1000))]);
    let srv = serve(move |r| d(&r)).await;
    connect_nas(&rig, &srv);
    let id = rig.add(Cmd::AddWebDav, "nas:/pics/a.jpg", &rig.out(""), |_| {}).await;
    rig.completed(&id).await;
    assert!(rig.out("a.jpg").is_file());
    let id = rig.add(Cmd::AddWebDav, "nope:/x", &rig.out(""), |_| {}).await;
    let j = rig.ended(&id).await;
    assert!(j.status == JobStatus::Failed && j.error_msg.contains("nope"), "{}", j.error_msg);
}

#[test]
fn server_supplied_paths_stay_inside_the_output_folder() {
    let out = Path::new("/home/u/dl");
    for (rel, want) in [
        ("Photos/a.jpg", "/home/u/dl/Photos/a.jpg"),
        ("Photos/../b", "/home/u/dl/b"),
        ("../../.bashrc", "/home/u/dl/.bashrc"),
        ("/etc/passwd", "/home/u/dl/passwd"),
        ("..", "/home/u/dl/download"),
        ("a/..", "/home/u/dl/a"),
        ("", "/home/u/dl/download"),
    ] {
        assert_eq!(under(out, rel), Path::new(want), "{rel:?}");
    }
    for (root, file, dir, want) in [
        ("/Photos/", "/Photos/2024/a.jpg", true, "Photos/2024/a.jpg"),
        ("/x/Photos", "/x/Photos/a.jpg", true, "Photos/a.jpg"),
        ("/", "/a/b.jpg", true, "a/b.jpg"),
        ("/x/a.jpg", "/x/a.jpg", false, "a.jpg"),
    ] {
        assert_eq!(webdav_name(root, file, dir), want);
    }
}

struct FakeTorBox {
    srv: Server,
    deleted: Arc<AtomicUsize>,
    fetched: Arc<AtomicUsize>,
}

/// Reports the torrent as downloading once, then as `state`.
async fn fake_torbox(rig: &Rig, state: &'static str) -> FakeTorBox {
    let (polls, deleted, fetched) = (AtomicUsize::new(0), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (del, got) = (deleted.clone(), fetched.clone());
    let content = [body(300_000), body(200_000), Bytes::from("info")];
    let srv = serve(move |r| {
        let ok = |data: String| Reply::ok(format!(r#"{{"success":true,"data":{data}}}"#));
        match r.path.trim_start_matches("/torrents/") {
            "mylist" if !r.query.contains("id=") => ok("[]".into()),
            "createtorrent" => {
                assert!(String::from_utf8_lossy(&r.body).contains("magnet:"));
                ok(r#"{"torrent_id":42,"hash":"abc"}"#.into())
            }
            "mylist" if polls.fetch_add(1, Ordering::SeqCst) == 0 => {
                ok(r#"{"id":42,"name":"Pack","download_state":"downloading","progress":0.5,"seeds":7,"files":null}"#.into())
            }
            "mylist" => {
                let done = state == "completed";
                ok(format!(
                    r#"{{"id":42,"hash":"ABC","name":"Pack","download_state":"{state}","download_finished":{done},"download_present":{done},
                    "files":[{{"id":2,"name":"Pack/c.nfo","size":4}},{{"id":0,"name":"Pack/a.bin","size":300000}},
                    {{"id":1,"name":"Pack/sub/b.bin","size":200000}}]}}"#
                ))
            }
            "requestdl" => {
                let id = r.query.split('&').find_map(|q| q.strip_prefix("file_id=")).unwrap();
                ok(format!(r#""http://{}/cdn/{id}""#, r.header("host")))
            }
            "controltorrent" => {
                del.fetch_add(1, Ordering::SeqCst);
                ok("null".into())
            }
            p => {
                let id: usize = p.strip_prefix("/cdn/").unwrap().parse().unwrap();
                got.fetch_or(1 << id, Ordering::SeqCst);
                Reply::file(&r, &content[id])
            }
        }
    })
    .await;
    rig.torbox_url.set(srv.url("")).unwrap();
    rig.set(|s| s.torbox_api_key = "key-1".into());
    FakeTorBox { srv, deleted, fetched }
}

pub(super) const MAGNET: &str = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";

#[tokio::test(flavor = "multi_thread")]
async fn torbox_job_fetches_the_chosen_files_and_takes_a_new_choice() {
    let rig = rig().await;
    let fake = fake_torbox(&rig, "completed").await;
    let add = |r: &mut Request| r.options = JobOptions { via: VIA_TORBOX.into(), torrent_files: "1-2".into(), ..Default::default() };
    let id = rig.add(Cmd::AddTorrent, MAGNET, &rig.out(""), add).await;
    let j = rig.completed(&id).await;
    assert_eq!((j.bytes_total, j.bytes_done, j.info_hash.as_str()), (500_000, 500_000, "abc"));
    assert_eq!((j.resolved_paths, j.options.torbox_id, j.options.files), (vec!["Pack".to_string()], 0, 2));
    assert!(fs::read(rig.out("Pack/sub/b.bin")).unwrap() == body(200_000));
    assert!(!rig.out("Pack/c.nfo").exists());
    assert_eq!(fake.deleted.load(Ordering::SeqCst), 1, "it should be gone from the account");

    // A finished job runs again for a file it didn't have, and only that.
    fake.fetched.store(0, Ordering::SeqCst);
    let mut req = Request::job(Cmd::SelectFiles, &id);
    req.options.torrent_files = String::new();
    assert!(rig.ask(req).await.ok);
    assert_eq!(rig.completed(&id).await.options.files, 3);
    assert_eq!(fs::read(rig.out("Pack/c.nfo")).unwrap(), b"info");
    assert_eq!(fake.fetched.load(Ordering::SeqCst), 1 << 2);
    drop(fake.srv);
}

#[tokio::test(flavor = "multi_thread")]
async fn torbox_giving_up_fails_the_job() {
    let rig = rig().await;
    let _fake = fake_torbox(&rig, "error").await;
    let id = rig.add(Cmd::AddTorrent, MAGNET, &rig.out(""), |r| r.options.via = VIA_TORBOX.into()).await;
    let j = rig.ended(&id).await;
    assert_eq!((j.status, j.options.torbox_id), (JobStatus::Failed, 42));
    assert!(j.error_msg.contains("couldn't download"), "{}", j.error_msg);
}

/// iOS closes the sockets of an app that sleeps, those for torrents too.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_torrent_goes_on_after_a_sleep() {
    let seed = torrent::tests::seed().await;
    let rig = rig_with(vec![seed.engine.listen_addr().await], Duration::from_millis(5)).await;
    let id = rig.add(Cmd::AddTorrent, &seed.torrent, &rig.out(""), |r| r.limit_rate = 200 << 10).await;
    rig.until(&id, "some of it", |v| v.job.bytes_done > 0 && v.phase.is_empty()).await;
    let port = rig.torrents.listen_addr().await.port();
    rig.d.wake_torrents().await;
    assert_eq!(rig.torrents.listen_addr().await.port(), port, "nothing was wrong");

    crate::testutil::cut_off(port);
    rig.d.wake_torrents().await;
    assert!(!rig.torrents.is_cut_off().await);
    rig.completed(&id).await;
    assert!(fs::read(rig.out("Show/a-episode.mkv")).unwrap() == seed.content.iter().find(|c| c.0 == "a-episode.mkv").unwrap().1);
}

/// A torrent job's whole life: chosen files, streaming, a pause that keeps
/// what's there, seeding, and a purge that touches nothing else.
#[tokio::test(flavor = "multi_thread")]
async fn torrent_job_from_add_to_purge() {
    let seed = torrent::tests::seed().await;
    let rig = rig_with(vec![seed.engine.listen_addr().await], Duration::from_millis(5)).await;
    let listed = rig.ask(Request { source: seed.torrent.clone(), ..Request::new(Cmd::TorrentFiles) }).await;
    assert_eq!((listed.name.as_str(), listed.files.len()), ("Show", 3));

    let r = rig.ask(Request { source: seed.torrent.clone(), ..Request::new(Cmd::AddTorrent) }).await;
    assert_eq!(r.error, "output is required");
    let nothing = rig.add(Cmd::AddTorrent, &seed.torrent, &rig.out(""), |r| r.options.torrent_files = "*.zip".into()).await;
    let j = rig.ended(&nothing).await;
    assert_eq!(j.error_msg, "--files \"*.zip\" matched none of the torrent's 3 file(s) — see \"godl torrent --list-files\"");

    let slow = |r: &mut Request| {
        r.options = JobOptions { torrent_files: "*.mkv".into(), seed_time_sec: 3600, ..Default::default() };
        r.limit_rate = 1 << 20;
    };
    let id = rig.add(Cmd::AddTorrent, &seed.torrent, &rig.out(""), slow).await;
    rig.until(&id, "started downloading", |v| v.job.bytes_done > 0).await;
    let play = rig.ask(Request::job(Cmd::StreamTorrent, &id)).await;
    assert!(play.ok, "{}", play.error);
    let mkv = &seed.content.iter().find(|c| c.0.ends_with(".mkv")).unwrap().1;
    let get = |url: &str| reqwest::Client::new().get(url).header("range", "bytes=1000-1999").send();
    let part = get(&play.stream_url).await.unwrap().bytes().await.unwrap();
    assert!(part[..] == mkv[1000..2000]);
    let token = play.stream_url.split('/').nth(3).unwrap();
    let guess = play.stream_url.replace(token, &random_token());
    assert_eq!(get(&guess).await.unwrap().status(), 404);

    // The page's player asks for it by its place on disk to come.
    let open = |file: &str| serde_json::from_value(serde_json::json!({ "kind": "job", "job": id, "file": file })).unwrap();
    let place = rig.resolve_media(open("")).await.unwrap().place.unwrap();
    assert_eq!((place.file.as_str(), place.at), ("Show/a-episode.mkv", 0.0));
    let coming = rig.resolve_media(open(&place.file)).await.unwrap().address();
    assert!(get(&coming).await.unwrap().bytes().await.unwrap()[..] == mkv[1000..2000], "whatever its place in the torrent");
    assert!(rig.resolve_media(open("Show/c-notes.txt")).await.is_err(), "it wasn't chosen");
    rig.store.modify_job(&id, |j| j.options.leave(&place.file, 700.0, 1500.0)).unwrap();

    let paused = rig.ask(Request::job(Cmd::Pause, &id)).await.job.unwrap().job;
    assert_eq!((paused.status, paused.bytes_total), (JobStatus::Paused, mkv.len() as i64));
    assert!(get(&play.stream_url).await.unwrap().status() == 404, "nothing to play while paused");
    // A choice made while paused is kept for later.
    let mut pick = Request::job(Cmd::SelectFiles, &id);
    pick.options.torrent_files = "*.mkv,*.txt".into();
    assert_eq!(rig.ask(pick).await.job.unwrap().job.status, JobStatus::Paused);
    let choice = rig.ask(Request::job(Cmd::TorrentChoice, &id)).await.files;
    assert!(choice.iter().all(|f| f.skipped == f.path.ends_with(".nfo")));

    rig.store.modify_job(&id, |j| j.limit_rate = 0).unwrap();
    rig.ask(Request::job(Cmd::Resume, &id)).await;
    rig.until(&id, "started seeding", |v| v.job.status == JobStatus::Seeding).await;
    rig.until(&id, "given up its slot", |_| rig.runtime(&id).is_none()).await;
    assert!(fs::read(rig.out("Show/a-episode.mkv")).unwrap() == *mkv);
    assert_eq!(rig.store.job(&id).unwrap().options.files, 2);
    for file in ["", "Show/a-episode.mkv", "Show/c-notes.txt"] {
        let src = rig.resolve_media(open(file)).await.unwrap();
        let (name, at) = if file.ends_with(".txt") { (file, 0.0) } else { ("Show/a-episode.mkv", 700.0) };
        assert_eq!(std::path::Path::new(&src.address()), rig.out(name), "gone on with from the disk");
        let place = src.place.unwrap();
        assert_eq!((place.file.as_str(), place.at), (name, at));
    }
    assert!(!rig.out("Show/b-info.nfo").exists());
    assert_eq!(rig.ask(Request::job(Cmd::Pause, &id)).await.job.unwrap().job.status, JobStatus::Completed);

    fs::write(rig.out("other"), "").unwrap();
    rig.ask(Request { purge: true, ..Request::job(Cmd::Remove, &id) }).await;
    assert!(!rig.out("Show").exists() && rig.out("other").exists());
}

#[test]
fn ytdlp_lines() {
    assert_eq!(parse_progress("GODLPROGRESS downloading|10|100|NA|a | b"), Some((10, 100, "a | b")));
    assert_eq!(parse_progress("GODLPROGRESS downloading|10|NA|99.7|NA"), Some((10, 99, "")));
    assert_eq!(parse_progress("GODLPROGRESS finished|NA|100|NA|a"), Some((100, 100, "a")));
    assert_eq!(parse_progress("GODLPROGRESS downloading|NA|100|NA|a"), None);
    assert_eq!(parse_progress("[download] 54%"), None);
    let error = "ERROR: [generic] watch: No video; please report this issue on  https://a.test, filling out the template";
    assert_eq!(ytdlp_error(error), Some("[generic] watch: No video"));
    assert_eq!(ytdlp_error("WARNING: slow"), None);
    let silent = "ERROR: Postprocessing: WARNING: unable to obtain file audio codec with ffprobe";
    assert_eq!(ytdlp_error(silent), Some("there's no sound in it"));
    assert_eq!(begun("[download] Destination: /d/A [x].mp4"), Some("/d/A [x].mp4"));
    assert_eq!(begun("[ExtractAudio] Destination: /d/A [x].m4a"), Some("/d/A [x].m4a"));
    assert_eq!(begun("[generic] a] Destination: b"), None);
    let o = JobOptions {
        headers: vec!["Referer: https://a/".into()],
        cookies_file: "/c.txt".into(),
        cookies_from_browser: "firefox".into(),
        ..Default::default()
    };
    let want = ["--add-headers", "Referer:https://a/", "--cookies", "/c.txt", "--cookies-from-browser", "firefox"];
    assert_eq!(ytdlp_auth_args(&o), want);
}

#[test]
fn a_ytdlp_job_needs_a_file_on_disk() {
    let d = tempfile::tempdir().unwrap();
    let p = |n: &str| paths::to_string(&d.path().join(n));
    fs::write(p("a.mp4"), "12345").unwrap();
    assert!(saved_size(&[]).is_err());
    assert_eq!(saved_size(&[p("gone.m4a"), p("a.mp4")]).unwrap(), 5);
    assert!(saved_size(&[p("gone.m4a")]).unwrap_err().to_string().contains("gone.m4a"));
}

#[test]
fn removing_a_video_takes_its_pieces_too() {
    let d = tempfile::tempdir().unwrap();
    let p = |n: &str| paths::to_string(&d.path().join(n));
    let pieces = ["V [x].f1.mp4.part", "V [x].f1.mp4.part-Frag3.part", "V [x].f1.mp4.ytdl", "V [x].f2.m4a", "V [x].temp.mp4"];
    let others = ["V [x].webm", "V [y].f1.mp4.part"];
    pieces.iter().chain(&others).for_each(|n| fs::write(p(n), "").unwrap());
    let options = JobOptions { begun: vec![p("V [x].f1.mp4"), p("V [x].f2.m4a")], ..Default::default() };
    delete_files(&Job {
        resolved_paths: vec![p("V [x].mp4")],
        options,
        ..Job::new(String::new(), JobType::Social, String::new(), String::new())
    });
    let mut left: Vec<_> = fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    left.sort();
    assert_eq!(left, others);
}

/// Messages as the Go releases wrote them.
#[test]
fn speaks_the_go_releases_protocol() {
    let req: Request = serde_json::from_str(
        r#"{"cmd":"add_webdav","source":"nas:/a","options":{},"settings":{"MaxConcurrent":2,"WebUIPort":8787,"TorBoxAPIKey":"k"}}"#,
    )
    .unwrap();
    assert_eq!((req.cmd, req.settings.unwrap().max_concurrent), (Cmd::AddWebDav, 2));
    let resp: Response = serde_json::from_str(
        r#"{"type":"snapshot","ok":true,"jobs":[{"ID":"ab12","Type":"torrent","Source":"s","Output":"/o","Format":"","Concurrency":1,
        "LimitRate":0,"Sha256":"","Status":"seeding","BytesDone":5,"BytesTotal":5,"ResumeOffset":0,"InfoHash":"","ResolvedPaths":null,
        "ErrorMsg":"","RetryCount":0,"Options":{},"CreatedAt":"2026-01-02T03:04:05+01:00","UpdatedAt":"2026-01-02T03:04:05+01:00",
        "speed_bps":1.5,"eta_seconds":-1,"upload_bps":3}]}"#,
    )
    .unwrap();
    let v = &resp.jobs[0];
    assert_eq!((v.job.id.as_str(), v.job.status, v.speed_bps, v.upload_bps), ("ab12", JobStatus::Seeding, 1.5, 3.0));
    assert_eq!(serde_json::to_string(&Request::new(Cmd::Ping)).unwrap(), r#"{"cmd":"ping"}"#);
    assert_eq!(serde_json::to_string(&Response::ok()).unwrap(), r#"{"type":"result","ok":true}"#);
}

/// On mobile data what's running goes back to waiting, and what waits says
/// why and can be started anyway.
#[tokio::test(flavor = "multi_thread")]
async fn downloads_wait_for_wifi_and_their_time() {
    let go = Arc::new(AtomicBool::new(false));
    let (rig, srv) = (rig().await, stuck_server(go.clone(), body(10)).await);
    tokio::spawn(rig.d.clone().keep_hours());
    let add = async |name: &str, o: JobOptions| rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out(name), |r| r.options = o).await;
    let any = add("any", JobOptions::default()).await;
    let wifi = add("wifi", JobOptions { wifi: true, ..Default::default() }).await;
    let later = add("later", JobOptions { start_at: chrono::Local::now().timestamp() + 5000, ..Default::default() }).await;
    let is = |status| move |v: &JobView| v.job.status == status;
    let v = rig.view(rig.store.job(&later).unwrap());
    assert!(v.job.status == JobStatus::Queued && v.due > 0 && v.phase.starts_with("starts "), "{v:?}");

    rig.network(true);
    let v = rig.until(&wifi, "put back", is(JobStatus::Queued)).await;
    assert_eq!((v.due, v.phase.as_str()), (-1, "waiting for Wi-Fi"));
    assert_eq!(rig.store.job(&any).unwrap().status, JobStatus::Active);
    rig.apply_settings(Settings { wifi_only: true, ..rig.settings() }).await.unwrap();
    rig.until(&any, "put back", is(JobStatus::Queued)).await;
    rig.until(&any, "stopped", |_| rig.runtime(&any).is_none()).await;

    let r = rig.ask(Request::job(Cmd::Resume, &any)).await.job.unwrap().job;
    assert!(r.status == JobStatus::Active && r.options.now);
    rig.look_at_held();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(rig.store.job(&any).unwrap().status, JobStatus::Active, "it was asked for");
    let r = rig.ask(Request::job(Cmd::Pause, &any)).await.job.unwrap().job;
    assert!(r.status == JobStatus::Paused && !r.options.now);

    go.store(true, Ordering::SeqCst);
    rig.network(false);
    rig.completed(&wifi).await;
    assert_eq!(rig.store.job(&later).unwrap().status, JobStatus::Queued);
    rig.ask(Request::job(Cmd::Resume, &later)).await;
    rig.completed(&later).await;

    let bad = |f: fn(&mut Settings)| {
        let mut s = rig.settings();
        f(&mut s);
        s
    };
    for s in [
        bad(|s| (s.hours_on, s.hours_to) = (true, s.hours_from)),
        bad(|s| s.hours_from = 1440),
        bad(|s| drop(s.sort_folders.insert("film".into(), "relative".into()))),
        bad(|s| drop(s.sort_folders.insert("torrent".into(), "/x".into()))),
    ] {
        rig.apply_settings(s).await.unwrap_err();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn archives_are_unpacked_once_theyre_here() {
    let zip = crate::unpack::tests::a_zip(&[("one.txt", b"1"), ("in/two.txt", b"22")]);
    let (rig, good, bad) = (rig().await, file_server(zip.clone().into()).await, file_server(body(500)).await);
    let get = async |srv: &Server, name: &str| {
        let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out(name), |_| {}).await;
        rig.completed(&id).await
    };
    let j = get(&good, "a.zip").await;
    assert!(j.options.unpacked.is_empty() && !rig.out("a").exists(), "only if it's wanted");

    rig.set(|s| s.unpack = true);
    let j = get(&good, "b.zip").await;
    assert_eq!((j.options.unpacked, j.options.note.as_str()), (vec![paths::to_string(&rig.out("b"))], ""));
    assert_eq!(fs::read(rig.out("b/in/two.txt")).unwrap(), b"22");
    let files = rig.ask(Request::job(Cmd::JobFiles, &j.id)).await.files;
    assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["b.zip", "b/in/two.txt", "b/one.txt"]);

    rig.set(|s| s.unpack_clean = true);
    let c = get(&good, "c.zip").await;
    assert!(rig.out("c/one.txt").exists() && !rig.out("c.zip").exists());
    // What isn't one is here all the same, and stays.
    let d = get(&bad, "d.zip").await;
    assert!(d.options.note.starts_with("couldn’t unpack it: ") && d.options.unpacked.is_empty(), "{d:?}");
    assert!(rig.out("d.zip").exists() && !rig.out("d").exists());

    // A daemon that was stopped at it goes on with that alone.
    fs::write(rig.out("e.zip"), &zip).unwrap();
    let mut e = Job::new("e".into(), JobType::Url, "http://127.0.0.1:1/".into(), paths::to_string(&rig.out("e.zip")));
    (e.status, e.bytes_done, e.options.unpacking) = (JobStatus::Active, zip.len() as i64, true);
    rig.store.create_job(&mut e).unwrap();
    rig.store.update_status("e", JobStatus::Active, "").unwrap();
    rig.resume_interrupted();
    assert_eq!(rig.completed("e").await.bytes_done, zip.len() as i64);
    assert!(rig.out("e/one.txt").exists());

    for id in [&j.id, &c.id] {
        rig.ask(Request { purge: true, ..Request::job(Cmd::Remove, id) }).await;
    }
    assert!(!rig.out("b").exists() && !rig.out("b.zip").exists() && !rig.out("c").exists() && rig.out("e").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn each_kind_goes_in_its_folder() {
    let seed = torrent::tests::seed().await;
    let rig = rig_with(vec![seed.engine.listen_addr().await], Duration::from_millis(5)).await;
    let share = dav(vec![("/pics/a.jpg", body(1000))]);
    let (srv, nas) = (file_server(body(10)).await, serve(move |r| share(&r)).await);
    connect_nas(&rig, &nas);
    rig.downloads.set(rig.out("")).unwrap();
    let home = rig.out("").components().collect::<PathBuf>();
    rig.set(|s| {
        s.sort = true;
        s.sort_folders.insert("doc".into(), paths::to_string(&rig.out("papers")));
    });
    let get = async |cmd, source: &str, out: &Path| {
        let id = rig.add(cmd, source, out, |_| {}).await;
        rig.completed(&id).await.output
    };
    let url = srv.url("/f");
    for (name, to) in [("a.mp4", "Videos/a.mp4"), ("b.pdf", "papers/b.pdf"), ("c.iso", "c.iso"), ("own/d.mp4", "own/d.mp4")] {
        assert_eq!(Path::new(&get(Cmd::AddUrl, &url, &home.join(name)).await), rig.out(to));
        assert!(rig.out(to).exists());
    }
    get(Cmd::AddTorrent, &seed.torrent, &home).await;
    assert!(rig.out("Videos/Show/a-episode.mkv").exists() && !rig.out("Show").exists());
    get(Cmd::AddWebDav, "nas:/pics", &home).await;
    assert!(rig.out("Pictures/pics/a.jpg").exists());
}

/// A drive that isn't there is waited for, and nothing is saved elsewhere.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_download_waits_for_its_drive() {
    let rig = rig().await;
    let go = Arc::new(AtomicBool::new(true));
    let srv = stuck_server(go.clone(), body(1000)).await;
    let (usb, unplugged) = (rig.dir.path().join("USB.drive"), rig.dir.path().join("elsewhere"));
    fs::create_dir(&usb).unwrap();
    fs::write(usb.join(".mounted"), "").unwrap();
    let films = paths::to_string(&usb.join("films"));
    rig.apply_settings(Settings { download_dir: films.clone(), ..rig.settings() }).await.unwrap();
    assert_eq!(rig.store.drives().unwrap().iter().filter(|d| d.ends_with("USB.drive")).count(), 1, "known after a restart, too");
    fs::rename(&usb, &unplugged).unwrap();

    // Other settings can still be changed.
    rig.apply_settings(Settings { sort: false, ..rig.settings() }).await.unwrap();
    let form = webapi::AddForm { kind: "url".into(), links: vec![srv.url("/a.bin")], ..Default::default() };
    let r = rig.handle(rig.requests(form).await.unwrap().remove(0)).await;
    let id = r.job.unwrap().job.id;
    let waits = |v: &JobView| v.job.status == JobStatus::Queued && v.due == -2;
    let v = rig.until(&id, "waited", waits).await;
    assert_eq!((v.phase.as_str(), v.job.retry_count), ("waiting for the drive “USB.drive”", 0));
    let sound = rig.add(Cmd::AddUrl, &srv.url("/c.bin"), &rig.out("c.bin"), |_| {}).await;
    rig.completed(&sound).await;
    // An empty folder in its place isn't it. Nor does asking help.
    fs::create_dir(&usb).unwrap();
    assert!(rig.mind_held().await, "it's looked for again");
    rig.resume(&id).unwrap();
    rig.until(&id, "waited again", waits).await;
    assert_eq!(fs::read_dir(&usb).unwrap().count(), 0);

    fs::remove_dir(&usb).unwrap();
    fs::rename(&unplugged, &usb).unwrap();
    rig.mind_held().await;
    assert_eq!(rig.completed(&id).await.output, paths::to_string(&usb.join("films/a.bin")));

    // One that's running when it goes waits as well.
    go.store(false, Ordering::SeqCst);
    let id = rig.add(Cmd::AddUrl, &srv.url("/b.bin"), &usb.join("films/b.bin"), |_| {}).await;
    rig.until(&id, "ran", |v| v.job.status == JobStatus::Active).await;
    fs::rename(&usb, &unplugged).unwrap();
    rig.mind_held().await;
    rig.until(&id, "waited", waits).await;
    assert!(!usb.exists());
    go.store(true, Ordering::SeqCst);
    fs::rename(&unplugged, &usb).unwrap();
    rig.mind_held().await;
    rig.completed(&id).await;
    assert!(usb.join("films/b.bin").exists() && !rig.waits_for_drive());
}
