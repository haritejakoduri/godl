//! Downloads to a drive that isn't connected wait until it is, and aren't
//! saved somewhere else.

use std::path::{Path, PathBuf};

use anyhow::Result;

use super::{Daemon, queue::Runtime};
use crate::{
    disk,
    folders::{self, Away},
    store::{Job, JobStatus, JobType},
};

/// The folder a job saves in.
pub(super) fn folder(j: &Job) -> PathBuf {
    let output = Path::new(&j.output);
    match j.kind {
        JobType::Url => output.parent().unwrap_or(output).into(),
        _ => output.into(),
    }
}

impl Daemon {
    /// Makes sure a job that starts has its drive.
    pub(super) fn has_drive(&self, j: &Job) -> Result<()> {
        let dir = folder(j);
        disk::wait(|| folders::check(&dir))?;
        if folders::remember(&dir) {
            self.save_drives();
        }
        Ok(())
    }

    pub(super) fn save_drives(&self) {
        if let Err(e) = self.store.save_drives(&folders::seen()) {
            crate::log!("noting which drives there are: {e:#}");
        }
    }

    /// Which drive a job failed for, if that's why it did.
    pub(super) fn lost_drive(&self, id: &str, e: &anyhow::Error) -> Option<Away> {
        let dir = folder(&self.store.job(id).ok()?);
        let away = e.downcast_ref::<Away>().cloned().or_else(|| disk::wait(|| folders::check(&dir)).err())?;
        self.away.lock().unwrap().insert(id.into(), (dir, away.clone()));
        Some(away)
    }

    /// The drive that a job waits for.
    pub(super) fn drive_awaited(&self, id: &str) -> Option<Away> {
        self.away.lock().unwrap().get(id).map(|(_, away)| away.clone())
    }

    /// Lets go on what has its drive again.
    pub(super) fn look_for_drives(&self) {
        let waiting: Vec<_> = self.away.lock().unwrap().iter().map(|(id, (dir, _))| (id.clone(), dir.clone())).collect();
        for (id, dir) in waiting {
            let waits = self.store.job(&id).is_ok_and(|j| j.status == JobStatus::Queued);
            if !waits || disk::wait(|| folders::check(&dir)).is_ok() {
                self.away.lock().unwrap().remove(&id);
            }
        }
    }

    /// Stops what's running if its drive has gone, before it has tried for
    /// long to go on. Says whether any of it is on one that could go.
    pub(super) fn mind_drives(&self, running: &[(String, std::sync::Arc<Runtime>)]) -> bool {
        let mut could = false;
        for (id, rt) in running.iter().filter(|(_, rt)| !rt.elsewhere) {
            let Ok(dir) = self.store.job(id).map(|j| folder(&j)) else { continue };
            if disk::wait(|| folders::check(&dir)).is_err() {
                rt.put_back();
            }
            could |= folders::on_drive(&dir);
        }
        could
    }

    pub(super) fn waits_for_drive(&self) -> bool {
        !self.away.lock().unwrap().is_empty()
    }
}
