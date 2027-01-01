//! Torrents that are only stored in the TorBox account: godl adds them
//! there and says how far TorBox is. Nothing comes to this device, unless
//! it's asked for later.

use std::sync::Arc;

use anyhow::{Result, bail};

use super::{Daemon, queue::Runtime, torbox::goes_on};
use crate::{
    store::{Job, JobOptions, JobStatus, VIA_P2P, VIA_TORBOX},
    torbox::{ApiError, Torrent},
};

/// What's asked of a new one has to make sense.
pub(super) fn settle(o: &mut JobOptions) -> Result<()> {
    if !o.torbox_only {
        return Ok(());
    }
    if o.via == VIA_P2P {
        bail!("only TorBox can store a torrent; it can't go straight to peers as well");
    }
    if !o.torrent_files.is_empty() {
        bail!("TorBox stores the whole torrent; which of its files you want is asked when you download it here");
    }
    o.via = VIA_TORBOX.into();
    (o.seed_ratio, o.seed_time_sec) = (0.0, 0);
    (o.torbox_stays, o.torbox_own, o.torbox_id) = (true, false, 0);
    Ok(())
}

impl Daemon {
    /// Notes how far TorBox is. It doesn't count as downloaded: none of it
    /// came through this device's connection.
    pub(super) fn torbox_is_at(&self, j: &Job, rt: &Runtime, t: &Torrent) -> Result<()> {
        let size = t.whole_size();
        let done = if t.ready() { size } else { (size as f64 * t.progress.clamp(0.0, 1.0)) as i64 };
        {
            let mut l = rt.live.lock().unwrap();
            (l.done, l.total, l.files) = (done, if size > 0 { size } else { -1 }, t.files.len());
        }
        if size > 0 {
            self.store.update_progress(&j.id, done, size, None)?;
        }
        let hash = t.hash.to_lowercase();
        if (!t.name.is_empty() && t.name != j.options.title) || (!hash.is_empty() && hash != j.info_hash) {
            self.store.modify_job(&j.id, |j| {
                if !t.name.is_empty() {
                    j.options.title.clone_from(&t.name);
                }
                if !hash.is_empty() {
                    j.info_hash = hash;
                }
            })?;
        }
        Ok(())
    }

    /// Whether a job's torrent is to stay in the account: for the setting,
    /// as it was there before, or as the user put it there to have it there
    /// or another job isn't done with it. TorBox has the same torrent only
    /// once.
    pub(super) fn stays_in_torbox(&self, j: &Job) -> bool {
        let id = j.options.torbox_id;
        let of_another = |o: &Job| o.id != j.id && o.options.torbox_id == id && (o.options.torbox_stays || goes_on(o));
        // If that can't be told, better not to delete anything.
        let kept = self.settings().torbox_keep || j.options.torbox_stays || !j.options.torbox_own;
        kept || self.store.jobs().map_or(true, |all| all.iter().any(of_another))
    }

    /// Downloads one to this device after all, or only some of its files.
    pub(super) async fn download_here(self: &Arc<Self>, id: &str, files: &str) -> Result<Job> {
        crate::torrent::Selection::parse(files)?;
        if !self.torrent_job(id)?.options.torbox_only {
            bail!("that isn't only in TorBox; it's downloaded here as it is");
        }
        if matches!(self.job(id)?.status, JobStatus::Active | JobStatus::Queued) {
            self.pause(id).await?;
        }
        self.store.modify_job(id, |j| {
            j.options.torbox_only = false;
            j.options.torrent_files = files.into();
            (j.options.start_at, j.options.ended, j.options.files) = (0, 0, 0);
            (j.bytes_done, j.retry_count, j.status) = (0, 0, JobStatus::Queued);
            j.error_msg.clear();
        })?;
        self.retrying.lock().unwrap().remove(id);
        self.start_queued();
        self.job(id)
    }

    /// Deletes a job's torrent from the account, as the user wants that.
    pub(super) async fn delete_from_torbox(&self, job: &Job) -> Result<Job> {
        let client = self.torbox()?;
        let done = match job.options.torbox_id {
            // It never got there.
            0 if job.info_hash.is_empty() => Ok(()),
            // It was waiting for a slot, and may have got one since.
            0 => match client.find_by_hash(&job.info_hash).await? {
                Some(t) => client.delete(t.id).await,
                None => {
                    let all = client.queued().await?;
                    match all.iter().find(|q| q.hash.eq_ignore_ascii_case(&job.info_hash)) {
                        Some(q) => client.delete_queued(q.id).await,
                        None => Ok(()),
                    }
                }
            },
            id => client.delete(id).await,
        };
        match done {
            // It's gone already.
            Err(e) if e.downcast_ref::<ApiError>().is_some_and(|e| e.status == 404) => {}
            r => r?,
        }
        self.store.modify_job(&job.id, |j| (j.options.torbox_id, j.options.torbox_own) = (0, false))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering::SeqCst},
        },
    };

    use super::*;
    use crate::{
        daemon::{
            protocol::{Cmd, Request},
            tests::{MAGNET, Rig, body, rig, serve, stuck_server},
        },
        testutil::{Reply, Server},
    };

    /// An account: what's in it, by ID and how it is, and what was done.
    #[derive(Default)]
    struct Account {
        all: Vec<(i64, &'static str)>,
        next: i64,
        did: Vec<String>,
        /// Something else takes the only slot, so that new ones wait.
        full: bool,
        queue: Vec<i64>,
        /// The lists can't be had.
        deaf: bool,
        /// How often the lists were asked for.
        lists: usize,
    }

    impl Account {
        /// The slot is free again.
        fn free(&mut self) {
            self.full = false;
            for _ in std::mem::take(&mut self.queue) {
                self.all.push((42 + self.next, "completed"));
                self.next += 1;
            }
        }
    }

    type Shared = Arc<Mutex<Account>>;

    async fn account(rig: &Rig) -> (Server, Shared) {
        let a = Shared::default();
        let its = a.clone();
        let srv = serve(move |r| {
            let ok = |data: String| Reply::ok(format!(r#"{{"success":true,"data":{data}}}"#));
            let mut a = its.lock().unwrap();
            match r.path.trim_start_matches("/torrents/") {
                "mylist" | "/queued/getqueued" if !r.query.contains("id=") => {
                    a.lists += 1;
                    if a.deaf {
                        return Reply::status(500);
                    }
                    if r.path.ends_with("getqueued") {
                        return ok(a.queue.iter().map(|id| format!(r#"[{{"id":{id},"hash":"ABC"}}]"#)).next().unwrap_or("[]".into()));
                    }
                    let other = a.full.then(|| r#"{"id":7,"hash":"other","active":true}"#.to_string());
                    let all = a.all.iter().map(|(id, s)| format!(r#"{{"id":{id},"hash":"ABC","download_finished":{}}}"#, *s == "completed"));
                    ok(format!("[{}]", all.chain(other).collect::<Vec<_>>().join(",")))
                }
                "createtorrent" if a.full => {
                    a.did.push("add".into());
                    if a.queue.is_empty() {
                        a.queue.push(5);
                    }
                    ok(r#"{"queued_id":5,"hash":"abc"}"#.into())
                }
                "createtorrent" => {
                    a.did.push("add".into());
                    // The same torrent isn't there twice.
                    let id = a.all.first().map_or(42 + a.next, |t| t.0);
                    if a.all.is_empty() {
                        a.next += 1;
                        a.all.push((id, "downloading"));
                    }
                    ok(format!(r#"{{"torrent_id":{id},"hash":"abc"}}"#))
                }
                "mylist" => {
                    let id: i64 = r.query.split('&').find_map(|q| q.strip_prefix("id=")).unwrap().parse().unwrap();
                    let Some((_, state)) = a.all.iter().find(|t| t.0 == id) else { return ok("null".into()) };
                    let (done, part) = if *state == "completed" { (true, 1.0) } else { (false, 0.4) };
                    let files = if done { r#"[{"id":0,"name":"Pack/a.bin","size":300000},{"id":1,"name":"Pack/b.bin","size":200000}]"# } else { "null" };
                    ok(format!(
                        r#"{{"id":{id},"hash":"ABC","name":"Pack","download_state":"{state}","progress":{part},"size":500000,"seeds":7,"eta":90,
                        "download_speed":2097152,"download_finished":{done},"download_present":{done},"files":{files}}}"#
                    ))
                }
                "/queued/controlqueued" => {
                    a.did.push("unqueue".into());
                    a.queue.clear();
                    ok("null".into())
                }
                "controltorrent" => {
                    a.did.push("delete".into());
                    a.all.clear();
                    ok("null".into())
                }
                "requestdl" => {
                    let id = r.query.split('&').find_map(|q| q.strip_prefix("file_id=")).unwrap();
                    ok(format!(r#""http://{}/cdn/{id}""#, r.header("host")))
                }
                "/cdn/0" => Reply::file(&r, &body(300_000)),
                _ => Reply::file(&r, &body(200_000)),
            }
        })
        .await;
        rig.torbox_url.set(srv.url("")).unwrap();
        rig.set(|s| s.torbox_api_key = "key-1".into());
        (srv, a)
    }

    fn is(a: &Shared, state: &'static str) {
        a.lock().unwrap().all.iter_mut().for_each(|t| t.1 = state);
    }

    fn did(a: &Shared) -> String {
        std::mem::take(&mut a.lock().unwrap().did).join(" ")
    }

    async fn only(rig: &Rig) -> String {
        rig.add(Cmd::AddTorrent, MAGNET, &rig.out(""), |r| r.options.torbox_only = true).await
    }

    fn here(rig: &Rig) -> usize {
        fs::read_dir(rig.out("")).map_or(0, |d| d.count())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stored_there_and_only_there() {
        let rig = rig().await;
        let (_srv, a) = account(&rig).await;
        // Neither a place among the downloads nor a time for them matters.
        let go = Arc::new(AtomicBool::new(false));
        let busy = stuck_server(go.clone(), body(9)).await;
        rig.set(|s| (s.max_concurrent, s.wifi_only, s.sort, s.min_free) = (1, true, true, 1 << 30));
        rig.add(Cmd::AddUrl, &busy.url("/a"), &rig.out("a"), |_| ()).await;
        rig.network(true);
        let before = here(&rig);

        let id = only(&rig).await;
        let v = rig.until(&id, "got on", |v| v.job.bytes_done == 200_000).await;
        assert_eq!((v.job.bytes_total, v.speed_bps, v.job.name().as_str()), (500_000, 0.0, "Pack"));
        assert!(v.phase.starts_with("TorBox: downloading 40% · 2.0 MiB/s · 7 seeds · 90 s left"), "{}", v.phase);

        // It goes on with the same one after a pause, or a new daemon.
        rig.pause(&id).await.unwrap();
        assert_eq!(rig.job(&id).unwrap().status, JobStatus::Paused);
        rig.store.modify_job(&id, |j| j.status = JobStatus::Active).unwrap();
        rig.resume_interrupted();
        rig.until(&id, "went on", |v| v.job.status == JobStatus::Active && !v.phase.is_empty()).await;
        is(&a, "completed");
        let j = rig.completed(&id).await;
        assert_eq!((j.bytes_done, j.bytes_total, j.options.files, j.options.fresh), (500_000, 500_000, 2, false));
        assert_eq!((j.options.torbox_id, j.info_hash.as_str(), j.resolved_paths.len()), (42, "abc", 0));
        assert_eq!((did(&a).as_str(), here(&rig)), ("add", before), "nothing is deleted there or made here");
        assert!(rig.job_files(&id).unwrap().0.is_empty() && rig.rename(&id, "x").is_err());

        // Taken off the list, it's still there.
        rig.remove(&id, true).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(did(&a), "");
        // Unless the user wants it gone.
        let id = only(&rig).await;
        rig.completed(&id).await;
        let r = rig.handle(Request { from_torbox: true, ..Request::job(Cmd::Remove, &id) }).await;
        assert!(r.ok && rig.store.job(&id).is_err(), "{}", r.error);
        assert_eq!(did(&a), "add delete");
        // Also while it waits for a slot there.
        a.lock().unwrap().full = true;
        let id = only(&rig).await;
        rig.until(&id, "waited", |v| !v.job.info_hash.is_empty()).await;
        let r = rig.handle(Request { from_torbox: true, ..Request::job(Cmd::Remove, &id) }).await;
        assert!(r.ok && rig.store.job(&id).is_err(), "{}", r.error);
        assert_eq!(did(&a), "add unqueue");
        go.store(true, SeqCst);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn downloaded_here_later() {
        let rig = rig().await;
        let (_srv, a) = account(&rig).await;
        let id = only(&rig).await;
        rig.until(&id, "began", |v| v.job.options.torbox_id == 42).await;
        is(&a, "completed");
        rig.completed(&id).await;
        let mut req = Request::job(Cmd::DownloadHere, &id);
        req.options.torrent_files = "2".into();
        assert!(rig.handle(req).await.ok);
        let j = rig.completed(&id).await;
        assert!(fs::read(rig.out("Pack/b.bin")).unwrap() == body(200_000) && !rig.out("Pack/a.bin").exists());
        assert!(j.options.fresh && !j.options.torbox_only && j.options.torbox_id == 42);
        assert_eq!(did(&a), "add", "it's the one that was there, and stays");
        assert!(rig.download_here(&id, "").await.is_err(), "it's here");

        // Nor does another download of the same torrent take it away.
        let other = rig.add(Cmd::AddTorrent, MAGNET, &rig.out("o"), |r| r.options.via = VIA_TORBOX.into()).await;
        rig.completed(&other).await;
        rig.remove(&other, false).await.unwrap();
        rig.retry(&id).await.unwrap();
        rig.completed(&id).await;
        rig.remove(&id, false).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(did(&a), "add");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn added_again_if_it_is_gone_or_failed() {
        let rig = rig().await;
        let (_srv, a) = account(&rig).await;
        let id = only(&rig).await;
        rig.until(&id, "began", |v| v.job.options.torbox_id == 42).await;
        is(&a, "completed");
        rig.completed(&id).await;
        a.lock().unwrap().all.clear();
        rig.download_here(&id, "").await.unwrap();
        rig.until(&id, "was added again", |v| v.job.options.torbox_id == 43).await;
        is(&a, "completed");
        rig.completed(&id).await;
        assert!(rig.out("Pack/a.bin").exists());
        assert_eq!(did(&a), "add add");

        rig.remove(&id, false).await.unwrap();
        a.lock().unwrap().all.clear();
        rig.set(|s| s.auto_retry = false);
        let id = only(&rig).await;
        rig.until(&id, "began", |v| v.job.options.torbox_id == 44).await;
        is(&a, "error");
        assert!(rig.ended(&id).await.error_msg.contains("couldn't download"));
        rig.retry(&id).await.unwrap();
        rig.until(&id, "was added again", |v| v.job.options.torbox_id == 45).await;
        assert_eq!(did(&a), "add delete add");
        rig.cancel(&id).await.unwrap();
        assert_eq!((rig.job(&id).unwrap().status, did(&a).as_str()), (JobStatus::Canceled, ""));
    }

    async fn through(rig: &Rig, out: &str) -> String {
        rig.add(Cmd::AddTorrent, MAGNET, &rig.out(out), |r| r.options.via = VIA_TORBOX.into()).await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_what_godl_added_is_deleted() {
        let rig = rig().await;
        let (_srv, a) = account(&rig).await;
        rig.set(|s| s.auto_retry = false);
        // An ordinary one, also after a pause. That it's new takes one call.
        let id = through(&rig, "a").await;
        rig.until(&id, "began", |v| v.job.options.torbox_id == 42).await;
        assert_eq!(a.lock().unwrap().lists, 1);
        rig.pause(&id).await.unwrap();
        rig.resume(&id).unwrap();
        is(&a, "completed");
        let j = rig.completed(&id).await;
        assert_eq!((did(&a).as_str(), j.options.torbox_id, j.options.torbox_own), ("add delete", 0, false));

        // One that went wrong is added anew, and still godl's.
        rig.remove(&id, true).await.unwrap();
        let id = through(&rig, "b").await;
        rig.until(&id, "began", |v| v.job.options.torbox_id == 43).await;
        is(&a, "error");
        rig.ended(&id).await;
        rig.retry(&id).await.unwrap();
        rig.until(&id, "was added again", |v| v.job.options.torbox_id == 44).await;
        is(&a, "completed");
        rig.completed(&id).await;
        assert_eq!(did(&a), "add delete add delete");

        // The user had this one, and it stays whatever becomes of the job.
        rig.remove(&id, true).await.unwrap();
        a.lock().unwrap().all.push((9, "completed"));
        let id = through(&rig, "c").await;
        let j = rig.completed(&id).await;
        assert_eq!((j.options.torbox_id, j.options.torbox_own), (9, false));
        rig.retry(&id).await.unwrap();
        rig.completed(&id).await;
        rig.remove(&id, true).await.unwrap();
        // Also if it went wrong there.
        is(&a, "error");
        let id = through(&rig, "c").await;
        rig.ended(&id).await;
        rig.retry(&id).await.unwrap();
        rig.ended(&id).await;
        rig.remove(&id, true).await.unwrap();
        // And one that was only to be stored, once its job is gone.
        is(&a, "completed");
        let id = only(&rig).await;
        rig.completed(&id).await;
        rig.remove(&id, false).await.unwrap();
        let id = through(&rig, "d").await;
        rig.completed(&id).await;
        rig.remove(&id, true).await.unwrap();
        // Nor is one deleted that godl can't tell about.
        a.lock().unwrap().all.clear();
        a.lock().unwrap().deaf = true;
        let id = through(&rig, "e").await;
        rig.until(&id, "began", |v| v.job.options.torbox_id == 45).await;
        is(&a, "completed");
        rig.completed(&id).await;
        rig.remove(&id, true).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!did(&a).contains("delete"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn two_downloads_share_a_torrent() {
        let rig = rig().await;
        let (_srv, a) = account(&rig).await;
        let one = through(&rig, "a").await;
        rig.until(&one, "began", |v| v.job.options.torbox_id == 42).await;
        let two = through(&rig, "b").await;
        rig.until(&two, "began", |v| v.job.options.torbox_id == 42).await;
        rig.pause(&two).await.unwrap();
        is(&a, "completed");
        rig.completed(&one).await;
        assert_eq!(did(&a), "add add", "the other one still needs it");
        rig.resume(&two).unwrap();
        rig.completed(&two).await;
        assert_eq!(did(&a), "delete", "it was godl's all along");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_that_waits_for_a_slot() {
        let rig = rig().await;
        let (_srv, a) = account(&rig).await;
        // Its own, also if it gets its turn while godl isn't running.
        a.lock().unwrap().full = true;
        let id = through(&rig, "a").await;
        rig.until(&id, "waits", |v| v.phase.contains("free slot")).await;
        rig.pause(&id).await.unwrap();
        rig.resume(&id).unwrap();
        rig.until(&id, "waits again", |v| v.phase.contains("free slot")).await;
        rig.pause(&id).await.unwrap();
        a.lock().unwrap().free();
        rig.resume(&id).unwrap();
        rig.completed(&id).await;
        assert_eq!(did(&a), "add delete");

        // The user had queued this one.
        {
            let mut a = a.lock().unwrap();
            (a.full, a.queue) = (true, vec![5]);
        }
        let id = through(&rig, "b").await;
        rig.until(&id, "waits", |v| v.phase.contains("free slot")).await;
        a.lock().unwrap().free();
        rig.completed(&id).await;
        rig.remove(&id, true).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(did(&a), "add");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn several_at_once_from_the_page() {
        let rig = rig().await;
        let file = rig.dir.path().join("a.torrent");
        fs::write(&file, "d4:infoe").unwrap();
        let links = [MAGNET.to_string(), file.display().to_string()];
        let form = serde_json::json!({ "type": "torrent", "links": links, "via": "torbox", "torbox_only": true });
        let all = rig.requests(serde_json::from_value(form).unwrap()).await.unwrap();
        assert!(all.len() == 2 && all.iter().all(|r| r.options.torbox_only && r.options.via == VIA_TORBOX));
        let r = rig.handle(all[0].clone()).await;
        assert!(r.error.contains("TorBox isn't set up"), "{}", r.error);
    }

    #[test]
    fn what_can_be_asked_for() {
        let of = |via: &str, files: &str| JobOptions {
            torbox_only: true,
            via: via.into(),
            torrent_files: files.into(),
            seed_ratio: 2.0,
            ..Default::default()
        };
        let mut o = of("", "");
        settle(&mut o).unwrap();
        assert_eq!((o.via.as_str(), o.torbox_stays, o.seed_ratio), (VIA_TORBOX, true, 0.0));
        assert!(settle(&mut of(VIA_P2P, "")).is_err() && settle(&mut of(VIA_TORBOX, "1")).is_err());
    }
}
