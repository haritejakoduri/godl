//! Room on the disks: downloads wait when finishing them would leave too
//! little of it, and what takes the most can be deleted to make some.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::Result;
use axum::{Router, extract::State, http::StatusCode, routing::get};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Daemon, drives::folder, files, hold::Hold};
use crate::{
    disk,
    folders::{self, Space},
    kinds, paths,
    store::{Job, JobStatus, JobType},
    unpack,
    webui::{Input, OrStatus, Reply, json as answer},
};

/// How many of the largest downloads are listed.
const BIGGEST: usize = 30;

/// How long what was seen of the disks is good for.
const FRESH: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Room(Mutex<Seen>);

#[derive(Default)]
struct Seen {
    at: Option<Instant>,
    /// By folder.
    disks: HashMap<PathBuf, Option<Space>>,
    going: Vec<Going>,
}

/// One that's being downloaded.
struct Going {
    id: String,
    /// The first there was goes on the longest.
    order: (i64, String),
    disk: Option<u64>,
    left: i64,
}

/// What a file takes on its disk already, which may be all it will ever: some
/// systems set aside the whole of it at once.
#[cfg(unix)]
fn taken(p: &Path) -> i64 {
    use std::os::unix::fs::MetadataExt;
    p.metadata().map_or(0, |m| (m.blocks() * 512).min(m.len()) as i64)
}
#[cfg(not(unix))]
fn taken(p: &Path) -> i64 {
    p.metadata().map_or(0, |m| m.len() as i64)
}

/// How much more a job is going to take, 0 as long as that isn't known.
fn left(j: &Job, done: i64, total: i64) -> i64 {
    if total <= 0 || total <= done {
        return 0;
    }
    let has = match j.kind {
        JobType::Url => taken(Path::new(&j.output)),
        JobType::Torrent if cfg!(windows) => files::on_disk(j).iter().map(|f| f.done).sum(),
        _ => 0,
    };
    (total - done.max(has)).max(0)
}

fn space(disks: &mut HashMap<PathBuf, Option<Space>>, dir: PathBuf) -> Option<Space> {
    *disks.entry(dir).or_insert_with_key(|d| folders::space(d))
}

/// As the settings have it, in bytes.
pub(super) fn wanted(gb: i64) -> i64 {
    gb << 30
}

impl Daemon {
    /// Has the disks looked at anew when they're next asked about.
    pub(super) fn look_at_room(&self) {
        self.room.0.lock().unwrap().at = None;
    }

    fn with_seen<T>(&self, f: impl FnOnce(&mut Seen) -> T) -> T {
        disk::wait(|| {
            // Before the other lock is taken: whoever has this one may want it.
            let running: Vec<_> =
                self.running.lock().unwrap().iter().filter(|(_, rt)| !rt.elsewhere).map(|(id, rt)| (id.clone(), rt.clone())).collect();
            let mut seen = self.room.0.lock().unwrap();
            if seen.at.is_none_or(|at| at.elapsed() > FRESH) {
                let mut disks = HashMap::new();
                let going = running.into_iter().filter_map(|(id, rt)| {
                    let j = self.store.job(&id).ok()?;
                    let (done, total) = {
                        let l = rt.live.lock().unwrap();
                        (l.done, l.total)
                    };
                    let disk = space(&mut disks, folder(&j)).map(|s| s.disk);
                    Some(Going { order: (j.created_at.timestamp(), id.clone()), id, disk, left: left(&j, done, total) })
                });
                let going = going.collect();
                *seen = Seen { at: Some(Instant::now()), disks, going };
            }
            f(&mut seen)
        })
    }

    /// How many bytes too little there are for a job to be finished, with
    /// what's under way on its disk finished too. What comes to nobody knows
    /// how much counts with what it has.
    pub(super) fn short_of_room(&self, j: &Job) -> Option<i64> {
        let min = self.settings.read().unwrap().min_free;
        // One that's only being unpacked is here.
        if min <= 0 || j.options.unpacking || j.options.torbox_only {
            return None;
        }
        self.with_seen(|seen| {
            let s = space(&mut seen.disks, folder(j))?;
            let order = (j.created_at.timestamp(), j.id.clone());
            let me = seen.going.iter().find(|g| g.id == j.id);
            // Of those that run, the latest give way first. One that waits
            // gives way to all of them.
            let before = seen.going.iter().filter(|g| g.disk == Some(s.disk) && g.id != j.id && (me.is_none() || g.order < order));
            let mine = me.map_or_else(|| left(j, j.bytes_done, j.bytes_total), |g| g.left);
            if j.bytes_total > 0 && mine == 0 {
                return None;
            }
            let rest = s.free as i64 - wanted(min) - before.map(|g| g.left).sum::<i64>() - mine;
            (rest < 0).then_some(-rest)
        })
    }

    /// Of what's under way, as soon as it's known how much that is.
    pub(super) fn size_is_known(&self) {
        if self.settings.read().unwrap().min_free > 0 && !self.stop.is_cancelled() {
            self.look_at_held();
        }
    }
}

/// A disk that downloads are saved on.
#[derive(Debug, Serialize)]
pub(super) struct Disk {
    /// The page can't hold a number this large.
    id: String,
    /// A folder on it that downloads go to.
    folder: String,
    pub free: i64,
    /// How many downloads wait for room, how much those are still going to
    /// take, and how much has to go for them to.
    pub waits: usize,
    pub needs: i64,
    pub short: i64,
}

/// Something that could go: a whole download, or some files of one.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Piece {
    pub job: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    pub name: String,
    pub size: i64,
    disk: String,
}

#[derive(Debug, Serialize)]
pub(super) struct Group {
    /// "watched", "channel", "unpacked" or "large".
    pub what: &'static str,
    /// The channel's.
    #[serde(skip_serializing_if = "String::is_empty")]
    name: String,
    pub size: i64,
    pub items: Vec<Piece>,
}

impl Daemon {
    /// The disks, those with something that waits first.
    pub(super) fn disks(&self) -> Result<Vec<Disk>> {
        let min = wanted(self.settings.read().unwrap().min_free);
        let mut all: Vec<Disk> = vec![];
        let mut add = |dir: PathBuf, waits: Option<i64>| {
            let Some(s) = disk::wait(|| folders::space(&dir)) else { return };
            let id = s.disk.to_string();
            let at = all.iter().position(|d| d.id == id).unwrap_or_else(|| {
                let going = self.with_seen(|seen| seen.going.iter().filter(|g| g.disk == Some(s.disk)).map(|g| g.left).sum::<i64>());
                let short = min + going - s.free as i64;
                all.push(Disk { id, folder: paths::to_string(&dir), free: s.free as i64, waits: 0, needs: 0, short });
                all.len() - 1
            });
            if let Some(n) = waits {
                let d = &mut all[at];
                (d.waits, d.needs, d.short) = (d.waits + 1, d.needs + n, d.short + n);
            }
        };
        add(self.downloads()?, None);
        for j in self.store.queued_jobs()?.iter().filter(|j| matches!(self.held(j), Some(Hold::Room(_)))) {
            add(folder(j), Some(left(j, j.bytes_done, j.bytes_total)));
        }
        all.iter_mut().for_each(|d| d.short = d.short.max(0));
        all.sort_by_key(|d| std::cmp::Reverse(d.waits));
        Ok(all)
    }

    /// What takes the most, in groups. Nothing is in two of them.
    pub(super) fn takes_most(&self) -> Result<Vec<Group>> {
        let jobs = self.store.jobs()?;
        let seen: HashSet<(String, String)> = self.store.library()?.into_iter().filter(|k| k.seen > 0).map(|k| (k.job, k.file)).collect();
        let mut disks: HashMap<PathBuf, Option<Space>> = HashMap::new();
        let (mut watched, mut unpacked, mut large) = (vec![], vec![], vec![]);
        let mut channels: HashMap<String, (String, Vec<Piece>)> = HashMap::new();
        self.all_files(&jobs);
        for j in jobs.iter().filter(|j| j.status == JobStatus::Completed) {
            let here = self.all_files_of(j);
            let size = here.iter().map(|f| f.size).sum();
            let Some(s) = disk::wait(|| space(&mut disks, folder(j))).filter(|_| size > 0) else { continue };
            let piece = |files: Vec<String>, size| Piece { job: j.id.clone(), files, name: j.name(), size, disk: s.disk.to_string() };
            let films = || here.iter().filter(|f| f.named.is_some() && !kinds::is_sound(&f.name));
            if films().next().is_some() && films().all(|f| seen.contains(&(j.id.clone(), f.name.clone()))) && j.options.watched.is_empty() {
                watched.push(piece(vec![], size));
            } else if !j.options.follow.is_empty() {
                let c = channels.entry(j.options.follow.clone()).or_insert_with(|| (j.options.from.clone(), vec![]));
                c.1.push(piece(vec![], size));
            } else {
                // Beside what came out of them they're of no more use.
                let came_out = |p: &Path| j.options.unpacked.iter().any(|u| p.starts_with(u));
                let firsts: Vec<_> = here.iter().filter_map(|f| unpack::first(&f.path)).collect();
                let part = |p: &Path| firsts.iter().any(|a| a == p || unpack::same_set(a, p));
                let packed: Vec<_> =
                    here.iter().filter(|f| !j.options.unpacked.is_empty() && !came_out(&f.path) && part(&f.path)).collect();
                if packed.is_empty() {
                    large.push(piece(vec![], size));
                } else {
                    unpacked.push(piece(packed.iter().map(|f| f.name.clone()).collect(), packed.iter().map(|f| f.size).sum()));
                }
            }
        }
        let group = |what, name: String, mut items: Vec<Piece>| {
            items.sort_by_key(|p| std::cmp::Reverse(p.size));
            if what == "large" {
                items.truncate(BIGGEST);
            }
            Group { what, name, size: items.iter().map(|p| p.size).sum(), items }
        };
        let mut all = vec![group("watched", String::new(), watched), group("unpacked", String::new(), unpacked)];
        all.extend(channels.into_values().map(|(name, items)| group("channel", name, items)));
        all.sort_by_key(|g| std::cmp::Reverse(g.size));
        // Those are for the user to choose from, one by one.
        all.push(group("large", String::new(), large));
        all.retain(|g| !g.items.is_empty());
        Ok(all)
    }

    /// Deletes what the user ticked.
    pub(super) async fn make_room_of(self: &Arc<Self>, pieces: &[Gone]) -> Result<()> {
        for p in pieces {
            let j = self.job(&p.job)?;
            if p.files.is_empty() { self.let_go(&j).await? } else { self.let_go_files(&j, &p.files).await? }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
pub(super) struct Gone {
    job: String,
    /// All of it, if none are named.
    #[serde(default)]
    files: Vec<String>,
}

#[derive(Deserialize)]
struct Ticked {
    items: Vec<Gone>,
}

pub(super) fn routes<S>(d: Arc<Daemon>) -> Router<S> {
    type This = State<Arc<Daemon>>;
    const INTERNAL: StatusCode = StatusCode::INTERNAL_SERVER_ERROR;
    let show = async |State(d): This| -> Reply {
        let min = wanted(d.settings().min_free);
        Ok(answer(json!({ "min": min, "disks": d.disks().or_status(INTERNAL)?, "most": d.takes_most().or_status(INTERNAL)? })))
    };
    let free = async |State(d): This, Input(t): Input<Ticked>| -> Reply {
        d.make_room_of(&t.items).await.or_status(StatusCode::CONFLICT)?;
        Ok(answer(json!({ "ok": true })))
    };
    // Looked at more often, and without the files.
    let disks = async |State(d): This| -> Reply {
        let min = wanted(d.settings().min_free);
        Ok(answer(json!({ "min": min, "disks": d.disks().or_status(INTERNAL)? })))
    };
    Router::new().route("/api/room", get(show).post(free)).route("/api/room/disks", get(disks)).with_state(d)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{
        super::{
            protocol::Cmd,
            tests::{Rig, body, file_server, rig, stuck_server},
        },
        *,
    };
    use crate::folders::PRETENDED;

    /// Says how much is free where the rig saves.
    fn free(rig: &Rig, free: u64) {
        let dir = rig.out("");
        let mut all = PRETENDED.lock().unwrap();
        all.retain(|(d, _)| *d != dir);
        // Some disk that no other test has.
        let disk = dir.to_string_lossy().bytes().fold(7, |n: u64, b| n.wrapping_mul(31).wrapping_add(b.into()));
        all.push((dir, Space { disk, free }));
        drop(all);
        rig.look_at_room();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn waits_until_there_is_room() {
        const GB: u64 = 1 << 30;
        let (rig, srv) = (rig().await, file_server(body(3 << 20)).await);
        rig.set(|s| s.min_free = 2);
        free(&rig, 2 * GB + (1 << 20));
        // Nobody knows how large it is until it's asked for.
        let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("f"), |r| r.limit_rate = 1 << 20).await;
        rig.until(&id, "got going", |v| v.job.bytes_total > 0).await;
        rig.mind_held().await;
        let v = rig.until(&id, "waits", |v| v.due == -3).await;
        assert!(v.phase.starts_with("waits for ") && v.phase.ends_with(" of room"), "{}", v.phase);
        let d = &rig.disks().unwrap();
        let d = d.iter().find(|d| d.waits > 0).unwrap();
        assert!(d.waits == 1 && d.needs > 0 && d.short > 0, "{d:?}");
        // Not even at once.
        rig.start_now(&id);
        assert_eq!(rig.store.job(&id).unwrap().status, JobStatus::Queued);

        free(&rig, 3 * GB);
        rig.store.modify_job(&id, |j| j.limit_rate = 0).unwrap();
        rig.mind_held().await;
        rig.completed(&id).await;
        // And with nothing kept free nobody asks.
        free(&rig, 5);
        rig.set(|s| s.min_free = 0);
        let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out("g"), |_| {}).await;
        rig.completed(&id).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_is_under_way_counts_and_the_first_goes_on() {
        let go = Arc::new(AtomicBool::new(false));
        let (rig, srv) = (rig().await, stuck_server(go.clone(), body(10)).await);
        rig.set(|s| s.min_free = 1);
        free(&rig, 10 << 30);
        let a = rig.add(Cmd::AddUrl, &srv.url("/a"), &rig.out("a"), |_| {}).await;
        let b = rig.add(Cmd::AddUrl, &srv.url("/b"), &rig.out("b"), |_| {}).await;
        rig.store.exec(&format!("UPDATE jobs SET created_at = created_at - 100 WHERE id = '{a}'"));
        for id in [&a, &b] {
            rig.runtime(id).unwrap().live.lock().unwrap().total = 5 << 30;
        }
        rig.look_at_room();
        let short = |id: &str| rig.short_of_room(&rig.store.job(id).unwrap());
        assert_eq!((short(&a), short(&b)), (None, Some(1 << 30)));
        // One that waits gives way to both.
        let mut c = Job { bytes_total: 1 << 30, ..Job::new("c".into(), JobType::Url, srv.url("/c"), paths::to_string(&rig.out("c"))) };
        assert_eq!(short(&b), Some(1 << 30));
        assert_eq!(rig.short_of_room(&c), Some(2 << 30));
        // What's known to be small enough or not known at all is told by what's there.
        c.bytes_total = 0;
        assert_eq!(rig.short_of_room(&c), Some(1 << 30));
        free(&rig, 12 << 30);
        assert_eq!((short(&b), rig.short_of_room(&c)), (None, None));
        go.store(true, Ordering::SeqCst);
        rig.completed(&a).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_takes_the_most_can_go() {
        let rig = rig().await;
        let get = async |name: &str, data: Vec<u8>| {
            let srv = file_server(data.into()).await;
            let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out(name), |_| {}).await;
            rig.completed(&id).await;
            id
        };
        rig.set(|s| s.unpack = true);
        let film = get("seen.mkv", vec![1; 3000]).await;
        rig.left_at(&film, "seen.mkv", 100.0, 100.0);
        let zip = get("a.zip", unpack::tests::a_zip(&[("doc.txt", &[7; 500])])).await;
        let big = get("big.iso", vec![2; 9000]).await;
        let all = rig.takes_most().unwrap();
        let of = |what| all.iter().find(|g| g.what == what).unwrap_or_else(|| panic!("{what}: {all:?}"));
        assert_eq!((of("watched").items[0].job.as_str(), of("watched").size), (&film[..], 3000));
        assert_eq!((of("unpacked").items[0].files.as_slice(), of("large").items[0].job.as_str()), (&["a.zip".to_string()][..], &big[..]));

        let gone = |job: &str, files: &[&str]| Gone { job: job.into(), files: files.iter().map(|f| f.to_string()).collect() };
        assert!(rig.make_room_of(&[gone(&zip, &["../../x"])]).await.is_err());
        rig.make_room_of(&[gone(&film, &[]), gone(&zip, &["a.zip"])]).await.unwrap();
        assert!(!rig.out("seen.mkv").exists() && !rig.out("a.zip").exists() && rig.store.job(&film).is_err());
        assert!(rig.out("a").join("doc.txt").exists() && rig.out("big.iso").exists() && rig.store.job(&zip).is_ok());
    }
}
