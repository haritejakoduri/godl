//! Torrent jobs that go through TorBox: it fetches the torrent on its
//! servers, then godl downloads the files from there over HTTPS.

use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, bail};

use super::{
    Daemon, FileEntry,
    parts::{Part, Parts, under},
    queue::Runtime,
};
use crate::{
    disk, downloader, format,
    store::{Job, JobOptions, JobStatus},
    torbox::{self, ApiError, Client, Created, File, Queued, Torrent},
    torrent::Selection,
};

/// API calls in a row that may fail before a job gives up.
const MAX_FAILURES: u32 = 15;
/// TorBox's CDN takes ranged requests, so files split like any other.
const FILES_AT_ONCE: usize = 2;
const PIECES: usize = 8;

/// Counts failures in a row, passing on the one that's too many or that
/// waiting won't fix.
#[derive(Default)]
struct Patience(u32);

impl Patience {
    fn spend(&mut self, e: anyhow::Error) -> Result<()> {
        if torbox::unauthorized(&e) {
            return Err(anyhow!("{e:#} — check the TorBox API key in Settings"));
        }
        self.0 += 1;
        if self.0 >= MAX_FAILURES { Err(e) } else { Ok(()) }
    }
}

impl Daemon {
    pub(super) fn torbox(&self) -> Result<Client> {
        let s = self.settings();
        if !s.torbox_ready() {
            bail!("TorBox isn't set up — add your TorBox API key in Settings, or retry this torrent without TorBox");
        }
        #[cfg(test)]
        if let Some(url) = self.torbox_url.get() {
            return Ok(Client::at(&s.torbox_api_key, url));
        }
        Client::new(&s.torbox_api_key)
    }

    pub(super) async fn run_torbox(self: &Arc<Self>, j: &Job, rt: &Arc<Runtime>) -> Result<()> {
        let client = self.torbox()?;
        let sel = Selection::parse(&j.options.torrent_files)?;
        let t = self.wait_ready(&client, j, rt).await?;
        if j.options.torbox_only {
            return self.torbox_is_at(j, rt, &t);
        }
        let parts = Parts::new(self.torbox_parts(&t, j, &sel).await?);
        if !parts.files.iter().any(|f| f.selected) {
            bail!("--files {:?} matched none of the torrent's {} file(s)", j.options.torrent_files, parts.files.len());
        }
        self.store.modify_job(&j.id, |job| {
            job.info_hash = t.hash.to_lowercase();
            job.resolved_paths = vec![top_name(&t)];
        })?;
        rt.set_phase("from TorBox");
        let (parts, client, limits) = (&parts, &client, &self.limits(j));
        // The downloader makes files their full size at once; only its
        // sidecar being gone says one is finished.
        let have = |f: &Part| {
            let whole =
                disk::wait(|| f.local.metadata().is_ok_and(|m| m.len() as i64 == f.len) && !downloader::sidecar_path(&f.local).exists());
            whole.then_some(f.len)
        };
        let fetch = |f: &'_ Arc<Part>| {
            let progress = {
                let (d, j, rt, parts, f) = (self.clone(), j.clone(), rt.clone(), parts.clone(), f.clone());
                move |done, _| d.part_progress(&j, &rt, &parts, &f, done)
            };
            let opt = downloader::Options {
                output: f.local.clone(),
                concurrency: PIECES,
                limiter: limits.own.clone(),
                global_limiter: Some(limits.global.clone()),
                progress: Some(Arc::new(progress)),
                ..Default::default()
            };
            let f = f.clone();
            async move {
                let r = self.fetch_from_torbox(client, t.id, &f, opt, rt).await;
                r.with_context(|| format!("downloading {} from TorBox", f.path))
            }
        };
        self.fetch_parts(j, rt, parts, FILES_AT_ONCE, have, fetch).await?;
        // Frees the slot in the account; the files are here now.
        if !self.stays_in_torbox(&self.store.job(&j.id)?)
            && let Ok(Ok(())) = tokio::time::timeout(Duration::from_secs(30), client.delete(t.id)).await
        {
            self.store.modify_job(&j.id, |job| (job.options.torbox_id, job.options.torbox_own) = (0, false))?;
        }
        Ok(())
    }

    /// Downloads one file. Links expire after a few hours, so each
    /// attempt asks for a new one; it resumes from the sidecar.
    async fn fetch_from_torbox(&self, client: &Client, torrent: i64, f: &Part, mut opt: downloader::Options, rt: &Runtime) -> Result<()> {
        if let Some(dir) = f.local.parent() {
            crate::folders::create(dir)?;
        }
        let id = f.remote.parse()?;
        for attempt in 1.. {
            let r = match client.link(torrent, id).await {
                Ok(link) => {
                    opt.url = link;
                    downloader::run(&rt.cancel, &opt).await.result
                }
                Err(e) => Err(e),
            };
            match r {
                Err(e) if attempt < 3 && !torbox::unauthorized(&e) => {}
                r => return r,
            }
            tokio::time::sleep(self.timing.torbox_poll * attempt).await;
        }
        unreachable!("the last attempt returns")
    }

    /// Adds the torrent to TorBox, unless a previous run did, and waits
    /// until TorBox has it.
    async fn wait_ready(&self, client: &Client, j: &Job, rt: &Runtime) -> Result<Torrent> {
        let poll = self.timing.torbox_poll;
        let mut patience = Patience::default();
        let (mut id, mut own) = (j.options.torbox_id, j.options.torbox_own);
        let mut added = false;
        loop {
            if id == 0 {
                (id, own) = self.add_to_torbox(client, j, own, rt, &mut patience).await?;
                added = true;
                self.store.modify_job(&j.id, |job| (job.options.torbox_id, job.options.torbox_own) = (id, own))?;
            }
            match client.torrent(id).await {
                Ok(t) => {
                    patience = Patience::default();
                    // Tried again: what godl added and went wrong is added anew.
                    if t.failed() && !t.ready() && !added && own {
                        client.delete(id).await?;
                        (id, own) = (0, false);
                        self.store.modify_job(&j.id, |job| (job.options.torbox_id, job.options.torbox_own) = (id, own))?;
                        continue;
                    }
                    if t.failed() {
                        bail!("TorBox couldn't download this torrent ({})", t.download_state);
                    }
                    if t.ready() && (j.options.torbox_only || !t.files.is_empty()) {
                        return Ok(t);
                    }
                    if j.options.torbox_only {
                        self.torbox_is_at(j, rt, &t)?;
                    }
                    rt.set_phase(phase(&t));
                }
                // Deleted from the account since the last run.
                Err(e) if !added && e.downcast_ref::<ApiError>().is_some_and(|e| e.status == 404) => {
                    (id, own) = (0, false);
                    self.store.modify_job(&j.id, |job| (job.options.torbox_id, job.options.torbox_own) = (id, own))?;
                    continue;
                }
                Err(e) => patience.spend(e)?,
            }
            tokio::time::sleep(poll).await;
        }
    }

    /// The torrent's ID once it has one, and whether it's godl's: it is if
    /// it's `queued` by a previous run, or wasn't in the account before.
    async fn add_to_torbox(&self, client: &Client, j: &Job, queued: bool, rt: &Runtime, patience: &mut Patience) -> Result<(i64, bool)> {
        rt.set_phase("TorBox: adding the torrent");
        if queued && !j.info_hash.is_empty() {
            if let Ok(Some(t)) = client.find_by_hash(&j.info_hash).await {
                return Ok((t.id, true));
            }
            let waits = client.queued().await.is_ok_and(|q| q.iter().any(|q| q.hash.eq_ignore_ascii_case(&j.info_hash)));
            if waits {
                return Ok((self.wait_for_slot(client, &j.info_hash, rt, patience).await?, true));
            }
        }
        let before = Before::look(client).await;
        let created = loop {
            match client.add(&j.source).await {
                Ok(c) => break c,
                // Refused outright: a bad link, the plan's limit, ...
                Err(e) if e.downcast_ref::<ApiError>().is_some_and(|e| e.status < 500 && e.status != 429) => return Err(e),
                Err(e) => patience.spend(e)?,
            }
            tokio::time::sleep(self.timing.torbox_poll).await;
        };
        if created.torrent_id != 0 {
            return Ok((created.torrent_id, self.is_own(j, &before, &created)));
        }
        if created.hash.is_empty() {
            bail!("TorBox queued the torrent but didn't say which it was");
        }
        // That can take hours, and another run may have to go on with it.
        let own = self.is_own(j, &before, &created);
        self.store.modify_job(&j.id, |job| {
            job.options.torbox_own = own;
            job.info_hash = created.hash.to_lowercase();
        })?;
        Ok((self.wait_for_slot(client, &created.hash, rt, patience).await?, own))
    }

    /// Whether what was just added is godl's to delete: it wasn't there
    /// before, unless it was for another job that isn't done with it. When
    /// in doubt it's the user's.
    fn is_own(&self, j: &Job, before: &Before, new: &Created) -> bool {
        let same = |o: &Job| {
            (new.torrent_id != 0 && o.options.torbox_id == new.torrent_id)
                || (!new.hash.is_empty() && o.info_hash.eq_ignore_ascii_case(&new.hash))
        };
        let of_another = |o: &Job| o.id != j.id && goes_on(o) && o.options.torbox_own && !o.options.torbox_stays && same(o);
        match before.had(new) {
            Some(false) => true,
            Some(true) => self.store.jobs().is_ok_and(|all| all.iter().any(of_another)),
            None => false,
        }
    }

    /// Every slot of the plan is in use; a torrent gets an ID when it starts.
    async fn wait_for_slot(&self, client: &Client, hash: &str, rt: &Runtime, patience: &mut Patience) -> Result<i64> {
        rt.set_phase("TorBox: waiting in your TorBox queue for a free slot");
        loop {
            tokio::time::sleep(self.timing.torbox_queue_poll).await;
            match client.find_by_hash(hash).await {
                Ok(Some(t)) => return Ok(t.id),
                Ok(None) => {}
                Err(e) => patience.spend(e)?,
            }
        }
    }

    /// TorBox's file list as a job's, numbered as the torrent numbers its
    /// files, so --files means the same either way.
    async fn torbox_parts(&self, t: &Torrent, j: &Job, sel: &Selection) -> Result<Vec<Part>> {
        let output = self.settle(j, t.files.iter().map(|f| (rooted(f), f.size)))?;
        let mut files = t.files.clone();
        files.sort_by_key(|f| f.id); // the torrent's own order
        let part = |(index, f): (usize, &File)| Part {
            index,
            remote: f.id.to_string(),
            path: display_path(&t.name, f),
            local: under(&output, rooted(f)),
            len: f.size,
            selected: false,
            done: Default::default(),
        };
        let mut parts: Vec<Part> = files.iter().enumerate().map(part).collect();
        // Files picked by number were numbered from the torrent's own
        // metadata; go by that, in case TorBox's order ever differs.
        if sel.uses_numbers()
            && let Ok(meta) = self.torrents.list(&j.source, self.timing.torbox_meta).await
        {
            let order: Vec<String> = meta.list(sel).into_iter().map(|f| f.path).collect();
            let at: Option<Vec<usize>> = parts.iter().map(|p| order.iter().position(|o| *o == p.path)).collect();
            if let Some(at) = at.filter(|_| order.len() == parts.len()) {
                parts.iter_mut().zip(at).for_each(|(p, i)| p.index = i);
                parts.sort_by_key(|p| p.index);
            }
        }
        for p in &mut parts {
            p.selected = sel.matches(p.index + 1, &p.path);
        }
        Ok(parts)
    }

    /// A TorBox job's files for choosing among, or `None` if TorBox can't
    /// say: the torrent isn't there, or not yet.
    pub(super) async fn torbox_choice(&self, j: &Job) -> Option<(String, Vec<FileEntry>)> {
        if let Some(parts) = self.running_parts(&j.id) {
            return Some((j.resolved_paths.first().cloned().unwrap_or_default(), parts.entries()));
        }
        if j.options.torbox_id == 0 {
            return None;
        }
        // Where it'd go is settled once it's downloaded.
        let j = &Job { options: JobOptions { sort: j.options.sort && !j.options.torbox_only, ..j.options.clone() }, ..j.clone() };
        let t = self.torbox().ok()?.torrent(j.options.torbox_id).await.ok().filter(|t| !t.files.is_empty())?;
        let sel = Selection::parse(&j.options.torrent_files).ok()?;
        let parts = Parts::new(self.torbox_parts(&t, j, &sel).await.ok()?);
        Some((t.name, parts.entries()))
    }

    /// Deletes a job's torrent from the TorBox account, best effort,
    /// unless it's to stay there. Says whether that worked.
    pub(super) fn forget_torbox(&self, j: &Job) -> Option<impl Future<Output = bool> + use<>> {
        let id = j.options.torbox_id;
        if !j.options.torbox() || id == 0 || self.stays_in_torbox(j) {
            return None;
        }
        let client = self.torbox().ok()?;
        Some(async move { matches!(tokio::time::timeout(Duration::from_secs(15), client.delete(id)).await, Ok(Ok(()))) })
    }
}

/// Whether a job may still need its torrent in the account.
pub(super) fn goes_on(j: &Job) -> bool {
    j.options.torbox() && !j.status.finished() && j.status != JobStatus::Canceled
}

/// What was in the account before a torrent was added: TorBox doesn't say
/// whether it had it already. `None` where it couldn't be asked.
struct Before {
    torrents: Option<Vec<Torrent>>,
    /// Only looked at if something takes up a slot; nothing waits otherwise.
    queued: Option<Vec<Queued>>,
}

impl Before {
    async fn look(client: &Client) -> Self {
        let torrents = client.torrents().await.ok();
        let busy = torrents.as_ref().is_some_and(|all| all.iter().any(|t| t.active || !t.download_finished));
        let queued = if busy { client.queued().await.ok() } else { torrents.is_some().then(Vec::new) };
        Self { torrents, queued }
    }

    fn had(&self, new: &Created) -> Option<bool> {
        let (torrents, queued) = (self.torrents.as_ref()?, self.queued.as_ref()?);
        let waited = |q: &Queued| (new.queued_id != 0 && q.id == new.queued_id) || q.hash.eq_ignore_ascii_case(&new.hash);
        Some(torrents.iter().any(|t| t.id == new.torrent_id) || queued.iter().any(waited))
    }
}

/// What TorBox is doing, while nothing has reached this computer yet.
fn phase(t: &Torrent) -> String {
    let state = t.download_state.to_lowercase();
    let percent = format!("{:.0}%", t.progress * 100.0);
    let is = |s: &str| state.contains(s);
    if t.download_finished {
        return "TorBox: finishing up".into();
    } else if is("meta") {
        return "TorBox: getting the torrent's details from peers".into();
    } else if is("stalled") {
        return format!("TorBox: {percent} · stalled, waiting for peers");
    } else if is("queued") {
        return "TorBox: queued".into();
    } else if is("check") {
        return "TorBox: checking".into();
    }
    let mut s = format!("TorBox: downloading {percent}");
    if t.download_speed > 0.0 {
        s += &format!(" · {}/s", format::bytes(t.download_speed as i64));
    }
    if t.seeds > 0 {
        s += &format!(" · {} seeds", t.seeds);
    }
    if t.download_speed > 0.0 && t.eta >= 1.0 {
        s += &format!(" · {}", format::left(t.eta as i64));
    }
    s
}

/// A file's path with the torrent's folder.
fn rooted(f: &File) -> &str {
    match f.name.trim_start_matches('/') {
        "" => &f.short_name,
        n => n,
    }
}

/// A file's path as --list-files shows it: without that folder.
fn display_path(torrent: &str, f: &File) -> String {
    let name = rooted(f);
    let rest = name.strip_prefix(torrent).and_then(|r| r.strip_prefix('/')).filter(|_| !torrent.is_empty());
    rest.unwrap_or(name).into()
}

/// What the torrent adds to the output directory: its folder, or its one
/// file.
fn top_name(t: &Torrent) -> String {
    let local = under(Path::new("/o"), rooted(&t.files[0]));
    let top = local.components().nth(2).map(|c| c.as_os_str().to_string_lossy().into_owned());
    top.unwrap_or_default()
}
