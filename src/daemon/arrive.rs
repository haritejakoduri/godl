//! What becomes of a download once it's here: which folder it goes in, and
//! unpacking it if it's an archive.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, anyhow, bail};
use tokio_util::sync::CancellationToken;

use super::{
    Daemon, files,
    queue::{Runtime, UNPACKING},
};
use crate::{
    canceled, disk, folders, kinds, paths, social,
    store::{Job, JobStatus, JobType, Settings},
    unpack,
};

/// More archives than this in one download aren't there to be unpacked: they
/// are what it's about.
const MOST_ARCHIVES: usize = 3;

/// What's noted of one that only the user can open. The page asks for the
/// password by this.
pub(super) const NEEDS_PASSWORD: &str = "it needs a password to be unpacked";

/// Those in the settings, one a line.
pub(super) fn passwords(saved: &str) -> Vec<String> {
    saved.lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.is_empty()).map(Into::into).collect()
}

impl Daemon {
    /// Where downloads go unless told otherwise.
    pub(super) fn downloads(&self) -> Result<PathBuf> {
        let set = self.settings.read().unwrap().download_dir.clone();
        let dir = if set.is_empty() { self.usual_downloads()? } else { set.into() };
        // For it to be there to look at. What downloads makes it, too.
        if disk::wait(|| !dir.exists()) {
            let _ = folders::create(&dir);
        }
        Ok(dir)
    }

    /// The same as long as no other folder is set.
    pub(super) fn usual_downloads(&self) -> Result<PathBuf> {
        #[cfg(test)]
        return Ok(self.downloads.get().cloned().unwrap_or_else(|| self.data_dir.join("usual")));
        #[cfg(not(test))]
        paths::usual_downloads_dir()
    }

    /// Gives a new job the folder of its kind, if downloads are sorted and it
    /// wasn't given another one than the usual. What a torrent or a folder on
    /// a server holds is only known later.
    pub(super) fn sort(&self, j: &mut Job, s: &Settings) {
        let Some(home) = self.downloads().ok().filter(|_| s.sort) else { return };
        let folder = |kind| kinds::folder(kind, &s.sort_folders, &home);
        let output = Path::new(&j.output);
        match j.kind {
            JobType::Url if output.parent() == Some(&home) => {
                let name = paths::base_name(&j.output);
                // It's what comes out of it that's wanted.
                let kind = kinds::of_one(&name).filter(|_| !(s.unpack && unpack::is_archive(output)));
                if let Some(kind) = kind {
                    j.output = paths::to_string(&folder(kind).join(name));
                }
            }
            JobType::Social if output == home => {
                j.output = paths::to_string(&folder(match j.format.as_str() {
                    _ if j.options.pictures => "picture",
                    social::AUDIO => "note",
                    _ => "film",
                }));
            }
            JobType::Torrent | JobType::WebDav if output == home => j.options.sort = true,
            _ => {}
        }
    }

    /// Where a job's files go, now that it's known what they are.
    pub(super) fn settle<'a>(&self, j: &Job, files: impl IntoIterator<Item = (&'a str, i64)>) -> Result<PathBuf> {
        if !j.options.sort {
            return Ok(j.output.clone().into());
        }
        let s = self.settings();
        let files: Vec<_> = files.into_iter().collect();
        let unpacks = s.unpack && files.len() == 1 && unpack::is_archive(Path::new(files[0].0));
        let kind = kinds::of_most(files).filter(|_| !unpacks);
        let to = kind.map_or_else(|| j.output.clone().into(), |k| kinds::folder(k, &s.sort_folders, Path::new(&j.output)));
        folders::create(&to)?;
        self.store.modify_job(&j.id, |j| {
            j.output = paths::to_string(&to);
            j.options.sort = false;
        })?;
        Ok(to)
    }

    /// Unpacks what a job that's just finished has brought. That it couldn't
    /// be is noted, but the download is as good as it was.
    pub(super) async fn unpack(self: &Arc<Self>, id: &str, rt: &Arc<Runtime>) -> Result<()> {
        let s = self.settings();
        let j = self.store.job(id)?;
        if !s.unpack || matches!(j.kind, JobType::Social) {
            return Ok(());
        }
        let archives = disk::wait(|| self.archives(&j));
        if archives.is_empty() {
            return Ok(());
        }
        // A daemon that's stopped now needn't fetch it all again.
        let (done, total, files) = {
            let l = rt.live.lock().unwrap();
            (l.done, l.total, l.count())
        };
        self.store.modify_job(id, |j| {
            (j.bytes_done, j.bytes_total) = (done, total.max(j.bytes_total));
            (j.options.unpacking, j.options.files) = (true, files.max(j.options.files));
        })?;
        rt.set_phase(UNPACKING);
        let (told, several) = (rt.clone(), archives.len() > 1);
        let tell = move |part| {
            if !several && part > 0 {
                told.set_phase(format!("{UNPACKING} · {part}%"));
            }
        };
        self.open(&j, archives, passwords(&s.archive_passwords), rt.cancel.clone(), tell).await?;
        Ok(())
    }

    /// Unpacks these, and notes what became of it. Answers with why some
    /// couldn't be.
    async fn open(
        &self,
        j: &Job,
        archives: Vec<PathBuf>,
        passwords: Vec<String>,
        cancel: CancellationToken,
        mut tell: impl FnMut(u64) + Send + 'static,
    ) -> Result<Option<anyhow::Error>> {
        let stop = unpack::Stop::new();
        let work = {
            let stop = stop.clone();
            tokio::task::spawn_blocking(move || {
                let mut made = vec![];
                for a in &archives {
                    match unpack::unpack(a, &passwords, &stop, &mut tell) {
                        Ok(to) => made.push((a.clone(), to)),
                        Err(e) => return (made, Some(e)),
                    }
                }
                (made, None)
            })
        };
        let down = self.stop.clone();
        let watch = tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = down.cancelled() => {}
            }
            stop.cancel();
        });
        let done = work.await;
        watch.abort();
        let (made, failed) = done.context("unpacking it")?;
        self.store.modify_job(&j.id, |j| {
            j.options.unpacked.extend(made.iter().map(|(_, to)| paths::to_string(to)));
            j.options.note = match &failed {
                None => String::new(),
                Some(e) if canceled::is_canceled(e) => "not unpacked".into(),
                Some(e) if unpack::is_locked(e) => NEEDS_PASSWORD.into(),
                Some(e) => format!("couldn’t unpack it: {e:#}"),
            };
        })?;
        if self.settings().unpack_clean && failed.is_none() && !j.options.seeds() {
            disk::wait(|| {
                for file in made.iter().flat_map(|(a, _)| unpack::parts(a)) {
                    let _ = std::fs::remove_file(file);
                }
            });
        }
        Ok(failed)
    }

    /// Unpacks one that needed a password, with this one, or with those in
    /// the settings.
    pub(super) async fn unlock(self: &Arc<Self>, id: &str, password: &str, remember: bool) -> Result<()> {
        let j = self.store.job(id)?;
        if j.status != JobStatus::Completed || j.options.note != NEEDS_PASSWORD {
            bail!("that doesn’t need a password");
        }
        if !self.unlocking.lock().unwrap().insert(id.into()) {
            bail!("it’s being unpacked already");
        }
        let (d, given, password) = (self.clone(), !password.is_empty(), password.to_string());
        // Whoever asked may have closed the page by the time it's done.
        let work = tokio::spawn(async move {
            // What was unpacked already isn't once more.
            let known = passwords(&d.settings().archive_passwords);
            let all = if given { vec![password.clone()] } else { known };
            let archives: Vec<_> = disk::wait(|| d.archives(&j)).into_iter().skip(j.options.unpacked.len()).collect();
            let r = match archives.is_empty() {
                true => Err(anyhow!("the archive is no longer where godl saved it")),
                false => d.open(&j, archives, all, CancellationToken::new(), |_| {}).await,
            };
            d.unlocking.lock().unwrap().remove(&j.id);
            match r? {
                Some(e) if unpack::is_locked(&e) && given => bail!("that isn’t its password"),
                Some(e) => return Err(e),
                None => {}
            }
            if remember && given {
                d.remember_password(&password)?;
            }
            anyhow::Ok(())
        });
        work.await?
    }

    fn remember_password(&self, password: &str) -> Result<()> {
        let mut s = self.settings();
        if !passwords(&s.archive_passwords).iter().any(|p| p == password) {
            s.archive_passwords = format!("{}\n{password}", s.archive_passwords.trim_end()).trim_start().into();
            self.store.save_settings(&s)?;
            self.adopt_settings(s);
        }
        Ok(())
    }

    /// Tries those that need a password again, now that godl knows others.
    pub(super) fn unlock_all(self: &Arc<Self>) {
        let locked = |j: &Job| j.status == JobStatus::Completed && j.options.note == NEEDS_PASSWORD;
        let ids: Vec<_> = self.store.jobs().unwrap_or_default().iter().filter(|j| locked(j)).map(|j| j.id.clone()).collect();
        let d = self.clone();
        tokio::spawn(async move {
            for id in ids {
                let _ = d.unlock(&id, "", false).await;
            }
        });
    }

    /// The archives a job is there for.
    fn archives(&self, j: &Job) -> Vec<PathBuf> {
        let mut all = vec![];
        files::roots(j).iter().for_each(|r| files::walk(r, &mut all));
        let (mut found, mut parts) = (vec![], HashSet::new());
        for (p, _) in &all {
            if let Some(first) = unpack::first(p)
                && !found.contains(&first)
            {
                parts.extend(unpack::parts(&first));
                found.push(first);
            }
        }
        let size = |packed: bool| all.iter().filter(|(p, _)| parts.contains(p) == packed).map(|(_, n)| *n).sum::<i64>();
        // In a folder of other things they may well belong as they are.
        if found.len() > MOST_ARCHIVES || size(false) > size(true) / 10 {
            return vec![];
        }
        // The last of its parts to arrive sees to it.
        let waits = |a: &Path| {
            let others = self.store.jobs().unwrap_or_default();
            others
                .iter()
                .any(|o| o.id != j.id && o.kind == JobType::Url && !o.status.finished() && unpack::same_set(a, Path::new(&o.output)))
        };
        found.retain(|a| !waits(a));
        found
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            protocol::Cmd,
            tests::{file_server, rig},
        },
        *,
    };

    #[tokio::test(flavor = "multi_thread")]
    async fn a_password_is_asked_for_and_remembered() {
        let rig = rig().await;
        rig.set(|s| s.unpack = true);
        let get = async |name: &str, data: &[u8], password: &str| {
            let srv = file_server(unpack::tests::a_locked_zip("in.txt", data, password).into()).await;
            let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out(name), |_| {}).await;
            (rig.completed(&id).await, id)
        };
        let (j, a) = get("a.zip", b"one", "pass word").await;
        assert_eq!((j.options.note.as_str(), rig.out("a").exists()), (NEEDS_PASSWORD, false));
        assert_eq!(rig.unlock(&a, "wrong", true).await.unwrap_err().to_string(), "that isn’t its password");
        assert!(rig.settings().archive_passwords.is_empty());
        rig.unlock(&a, "pass word", true).await.unwrap();
        assert_eq!(rig.store.job(&a).unwrap().options.note, "");
        assert_eq!(std::fs::read(rig.out("a").join("in.txt")).unwrap(), b"one");
        assert_eq!(passwords(&rig.settings().archive_passwords), ["pass word"]);
        assert!(rig.unlock(&a, "pass word", false).await.is_err(), "once is enough");
        // The next one of the same people opens by itself.
        let (j, _) = get("b.zip", b"two", "pass word").await;
        assert_eq!((j.options.note.as_str(), rig.out("b").join("in.txt").exists()), ("", true));
        // And one that waits does as soon as its password is known.
        let (_, c) = get("c.zip", b"three", "other").await;
        rig.apply_settings(Settings { archive_passwords: "pass word\nother\n".into(), ..rig.settings() }).await.unwrap();
        rig.until(&c, "unpacked", |v| v.job.options.note.is_empty()).await;
        assert!(rig.out("c").join("in.txt").exists());
    }
}
