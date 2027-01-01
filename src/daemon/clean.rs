//! Deleting films by themselves some days after they were watched to the
//! end, if the user wants that. A day before, they're told.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Result, anyhow, bail};
use axum::{Router, extract::State, http::StatusCode, routing::get};
use chrono::{DateTime, Days, Local, TimeZone, Timelike};
use serde::Serialize;

use super::{Daemon, files, follow::being_watched, hold::at};
use crate::{
    bin_it, disk, folders, format, kinds, paths,
    store::{Job, JobStatus, JobType, library::Known},
    webui::{OrStatus, Reply, json},
};

/// The time of day at which they go, in minutes.
const HOUR: i64 = 10 * 60;
const LOOK: Duration = Duration::from_secs(10 * 60);

/// Deletes for good. That's for what the user ticked to make room: in the
/// Recycle Bin it would take as much as before.
fn delete(path: &Path) -> Result<()> {
    let gone = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    match gone {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(anyhow!("{}: {e}", path.display())),
        _ => Ok(()),
    }
}

/// Puts all of these in the bin. False says that one of them can't be, and is
/// still there.
fn all_binned(paths: &[PathBuf]) -> Result<bool> {
    for p in paths {
        // It may have been in another one of them.
        if p.symlink_metadata().is_ok() && !bin_it::bin(p)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// One that was watched to its end.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Goes {
    job: String,
    name: String,
    size: i64,
    /// When it's deleted, in Unix time.
    at: i64,
    keep: bool,
}

/// When something watched at `seen` goes: at ten in the morning, and not
/// before a day has passed since the user was `told`.
fn goes(seen: i64, days: i64, told: i64, now: DateTime<Local>) -> Option<DateTime<Local>> {
    let ten = |of: i64, days: i64| {
        let day = Local.timestamp_opt(of, 0).single()?.date_naive().checked_add_days(Days::new(days.max(0) as u64))?;
        at(day, HOUR)
    };
    let told = if told > 0 { told } else { now.timestamp() };
    Some(ten(seen, days)?.max(ten(told, 1)?))
}

/// What a job wrote, as long as it's plain that it did.
pub(super) fn its_own(j: &Job) -> Vec<PathBuf> {
    // The folder a torrent goes in isn't its own, only what it added there.
    let own = |p: &PathBuf| {
        j.kind != JobType::Torrent || p.parent() == Some(Path::new(&j.output)) || j.options.unpacked.iter().any(|u| Path::new(u) == p)
    };
    files::roots(j).into_iter().filter(own).collect()
}

impl Daemon {
    /// The watched films and when each goes, by that.
    pub(super) fn to_go(&self, now: DateTime<Local>) -> Result<Vec<Goes>> {
        let days = self.settings.read().unwrap().clean_days;
        let known = self.store.library()?;
        let mut by_job: HashMap<&str, Vec<&Known>> = HashMap::new();
        for k in &known {
            by_job.entry(&k.job).or_default().push(k);
        }
        let jobs = self.store.jobs()?;
        let mut all = vec![];
        for j in jobs.iter().filter(|j| j.status == JobStatus::Completed) {
            // One with several films goes once all of them were watched.
            let Some(its) = by_job.get(&j.id[..]).filter(|all| all.iter().any(|k| k.seen > 0)) else { continue };
            let here = self.all_files_of(j);
            let films: Vec<_> = here.iter().filter(|f| f.named.is_some() && !kinds::is_sound(&f.name)).collect();
            let seen = |name: &str| its.iter().find(|k| k.file == name).map_or(0, |k| k.seen);
            if films.is_empty() || films.iter().any(|f| seen(&f.name) == 0) || !j.options.watched.is_empty() {
                continue;
            }
            let (last, told) = (films.iter().map(|f| seen(&f.name)).max().unwrap_or(0), its.iter().map(|k| k.told).max().unwrap_or(0));
            let Some(at) = goes(last, days, told, now) else { continue };
            let keep = its.iter().any(|k| k.keep) || self.is_kept(j);
            all.push(Goes { job: j.id.clone(), name: j.name(), size: here.iter().map(|f| f.size).sum(), at: at.timestamp(), keep });
        }
        all.sort_by_key(|g| g.at);
        Ok(all)
    }

    /// Whether one is left alone although its time has come.
    fn is_in_use(&self, j: &Job, all: &[Job]) -> bool {
        let own = its_own(j);
        let shared = self.of_share(|s| s.root().to_path_buf()).ok().map(|r| folders::real(&r));
        let on_tv = self.cast.showed().is_some_and(|s| s.play["job"] == j.id[..]);
        let of_another =
            || all.iter().any(|o| o.id != j.id && files::roots(o).iter().any(|r| own.iter().any(|p| r.starts_with(p) || p.starts_with(r))));
        own.is_empty()
            || being_watched(j)
            || super::telegram::is_to_go(j)
            || on_tv
            || self.devices.busy()
            || disk::wait(|| own.iter().any(|p| !p.exists() || shared.as_ref().is_some_and(|s| folders::real(p).starts_with(s))))
            || of_another()
    }

    /// Tells of what goes tomorrow and deletes what's due. Answers with how
    /// many there were of each.
    pub(super) async fn clean_up(self: &Arc<Self>, now: DateTime<Local>) -> Result<(usize, usize)> {
        if !self.settings.read().unwrap().clean_on {
            // Once it's on again, everything is told of anew.
            self.store.untell()?;
            return Ok((0, 0));
        }
        let known = self.store.library()?;
        let was_told = |id: &str| known.iter().any(|k| k.job == id && k.told > 0);
        let jobs = self.store.jobs()?;
        let (mut soon, mut gone) = (vec![], 0);
        for g in self.to_go(now)?.into_iter().filter(|g| !g.keep) {
            let Some(j) = jobs.iter().find(|j| j.id == g.job).filter(|j| !self.is_in_use(j, &jobs)) else { continue };
            if !was_told(&g.job) {
                let day = Local.timestamp_opt(g.at, 0).single().map(|t| t.date_naive());
                // Not in the middle of the night before.
                if day.is_some_and(|d| d <= now.date_naive() + Days::new(1)) && now.hour() >= 8 {
                    self.store.know(&g.job, "", |k| k.told = now.timestamp())?;
                    soon.push(g);
                }
            } else if g.at <= now.timestamp() {
                crate::log!("deleting {}, which was watched", g.name);
                // Phones have no bin, and the page doesn't speak of one there.
                if bin_it::has_one() && !disk::wait(|| all_binned(&its_own(j)))? {
                    // Nobody agreed to have it gone for good.
                    self.store.know(&g.job, "", |k| (k.keep, k.told) = (true, 0))?;
                    let why = format!("There’s no {} for where it’s saved. You can delete it yourself in godl.", bin_it::NAME);
                    self.tell(format!("{} stays", g.name), why);
                    self.library.changed();
                    continue;
                }
                self.let_go(j).await?;
                gone += 1;
            }
        }
        if !soon.is_empty() {
            let size = format::bytes(soon.iter().map(|g| g.size).sum());
            let title = match &soon[..] {
                [one] => format!("{} is deleted tomorrow", one.name),
                all => format!("{} watched films are deleted tomorrow", all.len()),
            };
            self.tell(title, format!("{size}. Open godl to keep some of it."));
        }
        Ok((soon.len(), gone))
    }

    /// Deletes a job and what it brought, or what's still there of it.
    pub(super) async fn let_go(self: &Arc<Self>, j: &Job) -> Result<()> {
        disk::wait(|| its_own(j).iter().try_for_each(|p| delete(p)))?;
        self.remove(&j.id, true).await?;
        Ok(())
    }

    /// Something to know that no download has to do with.
    fn tell(&self, title: String, text: String) {
        if paths::on_phone() {
            crate::phone::news("", title, text);
        } else if !cfg!(test) {
            tokio::spawn(async move { crate::notify::send(&title, &text).await });
        }
    }

    pub(super) async fn keep_clean(self: Arc<Self>) {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(LOOK) => {}
                _ = self.stop.cancelled() => return,
            }
            if let Err(e) = self.clean_up(Local::now()).await {
                crate::log!("deleting what was watched: {e:#}");
            }
        }
    }

    /// The names of files in the download folder that may be deleted, checked
    /// to belong to that job.
    pub(super) async fn let_go_files(self: &Arc<Self>, j: &Job, names: &[String]) -> Result<()> {
        let here = self.all_files_of(j);
        let own = its_own(j);
        for n in names {
            let Some(f) = here.iter().find(|f| f.name == *n) else { bail!("{n} isn’t there any more") };
            if !own.iter().any(|o| f.path.starts_with(o)) {
                bail!("{n} isn’t godl’s to delete");
            }
            disk::wait(|| delete(&f.path))?;
        }
        self.look_at_files();
        self.look_at_room();
        self.look_at_held();
        Ok(())
    }
}

pub(super) fn routes<S>(d: Arc<Daemon>) -> Router<S> {
    let show = async |State(d): State<Arc<Daemon>>| -> Reply {
        let s = d.settings();
        let all = d.to_go(Local::now()).or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
        Ok(json(
            serde_json::json!({ "on": s.clean_on, "days": s.clean_days, "items": all, "bin": if bin_it::has_one() { bin_it::NAME } else { "" } }),
        ))
    };
    Router::new().route("/api/clean", get(show)).with_state(d)
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            protocol::Cmd,
            tests::{Rig, body, file_server, rig},
        },
        *,
    };

    fn time(day: u32, h: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 6, day, h, 0, 0).unwrap()
    }

    #[test]
    fn at_ten_and_never_without_a_word() {
        let of = |seen: DateTime<Local>, days, told: Option<DateTime<Local>>, now| {
            goes(seen.timestamp(), days, told.map_or(0, |t| t.timestamp()), now).unwrap()
        };
        assert_eq!(of(time(1, 23), 7, None, time(2, 9)), time(8, 10));
        assert_eq!(of(time(1, 23), 7, Some(time(7, 11)), time(8, 9)), time(8, 10));
        // It was only just switched on, or the computer was off.
        assert_eq!(of(time(1, 23), 7, None, time(20, 9)), time(21, 10));
        assert_eq!(of(time(1, 23), 7, Some(time(20, 9)), time(21, 9)), time(21, 10));
    }

    async fn watched(rig: &Rig, url: &str, name: &str, seen: DateTime<Local>) -> String {
        let id = rig.add(Cmd::AddUrl, url, &rig.out(name), |_| {}).await;
        rig.completed(&id).await;
        rig.left_at(&id, name, 99.0, 100.0);
        rig.store.know(&id, name, |k| k.seen = seen.timestamp()).unwrap();
        id
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn watched_films_go_after_some_days() {
        let (rig, srv) = (rig().await, file_server(body(1000)).await);
        rig.set(|s| (s.clean_on, s.clean_days) = (true, 7));
        let noon = at(Local::now().date_naive(), 12 * 60).unwrap();
        let days = |n| noon + chrono::Duration::days(n);
        let goes = watched(&rig, &srv.url("/a"), "goes.mkv", days(-20)).await;
        let kept = watched(&rig, &srv.url("/a"), "kept.mkv", days(-20)).await;
        let half = watched(&rig, &srv.url("/a"), "half.mkv", days(-20)).await;
        let moved = watched(&rig, &srv.url("/a"), "moved.mkv", days(-20)).await;
        let later = watched(&rig, &srv.url("/a"), "later.mkv", days(0)).await;
        let never = rig.add(Cmd::AddUrl, &srv.url("/a"), &rig.out("never.mkv"), |_| {}).await;
        rig.completed(&never).await;
        rig.store.know(&kept, "", |k| k.keep = true).unwrap();
        rig.store.modify_job(&half, |j| j.options.leave("half.mkv", 50.0, 100.0)).unwrap();
        std::fs::rename(rig.out("moved.mkv"), rig.out("elsewhere.mkv")).unwrap();
        rig.look_at_files();

        assert_eq!(rig.clean_up(noon - chrono::Duration::hours(7)).await.unwrap(), (0, 0), "everyone is asleep");
        assert_eq!(rig.clean_up(noon).await.unwrap(), (1, 0), "told of one");
        assert_eq!(rig.clean_up(noon).await.unwrap(), (0, 0), "and only once");
        assert!(rig.out("goes.mkv").exists());
        assert_eq!(rig.clean_up(days(2)).await.unwrap(), (0, 1));
        assert!(!rig.out("goes.mkv").exists() && rig.store.job(&goes).is_err());
        for (id, name) in
            [(&kept, "kept.mkv"), (&half, "half.mkv"), (&later, "later.mkv"), (&never, "never.mkv"), (&moved, "elsewhere.mkv")]
        {
            assert!(rig.out(name).exists() && rig.store.job(id).is_ok(), "{name}");
        }
        // One where there's no bin stays, and isn't tried again.
        let far = rig.out("no-bin");
        std::fs::create_dir(&far).unwrap();
        let id = rig.add(Cmd::AddUrl, &srv.url("/a"), &far.join("far.mkv"), |_| {}).await;
        rig.completed(&id).await;
        rig.left_at(&id, "far.mkv", 99.0, 100.0);
        rig.store.know(&id, "far.mkv", |k| k.seen = days(-20).timestamp()).unwrap();
        assert_eq!(rig.clean_up(noon).await.unwrap(), (1, 0));
        assert_eq!(rig.clean_up(days(2)).await.unwrap(), (0, 0));
        assert!(far.join("far.mkv").exists() && rig.to_go(noon).unwrap().iter().any(|g| g.job == id && g.keep));
        rig.remove(&id, true).await.unwrap();
        rig.set(|s| s.clean_on = false);
        assert_eq!(rig.clean_up(days(30)).await.unwrap(), (0, 0));
        assert!(rig.out("later.mkv").exists());
        // The page still says what would go.
        let all = rig.to_go(noon).unwrap();
        assert_eq!(all.iter().map(|g| (&g.job, g.keep)).collect::<Vec<_>>().len(), 2, "{all:?}");
    }
}
