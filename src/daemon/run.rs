//! What each type of job does while it runs, and seeding afterwards.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use tokio::{io::AsyncBufReadExt, process::Command};
use tokio_util::sync::CancellationToken;

use super::{
    Daemon, pace,
    parts::{Limits, Part, Parts, under},
    queue::Runtime,
};
use crate::{
    browsers,
    canceled::Canceled,
    disk, downloader, ffmpeg, folders, jsruntime,
    limiter::Limiter,
    paths, process,
    progress::Emit,
    proxy, refusal, remote, reqhdr, social,
    store::{Job, JobOptions, JobStatus, JobType},
    torrent::Selection,
    webdav,
    webui::{self, Preview},
    ytdlp,
};

/// Matches "godl url"'s default number of pieces, so a folder of small
/// files moves about as fast as one big file does.
const WEBDAV_FILES_AT_ONCE: usize = 4;

/// The lower of a job's own cap and the global one, 0 being no cap.
pub(super) fn lower_rate(a: i64, b: i64) -> i64 {
    match (a > 0, b > 0) {
        (true, true) => a.min(b),
        (true, false) => a,
        _ => b.max(0),
    }
}

impl Daemon {
    pub(super) fn limits(&self, j: &Job) -> Limits {
        Limits { own: Limiter::per_job(j.limit_rate), global: self.global_limiter.clone() }
    }

    pub(super) async fn run(self: &Arc<Self>, j: &Job, rt: &Arc<Runtime>) -> Result<()> {
        // Everything but these two stops cleanly just by being dropped.
        match j.kind {
            JobType::Url => return self.run_url(j, rt).await,
            JobType::Torrent if !j.options.torbox() => return self.run_torrent(j, rt).await,
            _ => {}
        }
        let work = async {
            match j.kind {
                JobType::Social => self.run_social(j, rt).await,
                JobType::WebDav => self.run_webdav(j, rt).await,
                _ => self.run_torbox(j, rt).await,
            }
        };
        let r = rt.cancel.run_until_cancelled(work).await.unwrap_or(Err(Canceled.into()));
        if j.kind == JobType::Social {
            self.end_log(&j.id);
        }
        r
    }

    async fn run_url(self: &Arc<Self>, j: &Job, rt: &Arc<Runtime>) -> Result<()> {
        if j.options.channel != 0 {
            return self.run_recording(j, rt).await;
        }
        // Read now rather than when the job was added, so a resume picks
        // up an updated cookies file.
        let headers = reqhdr::HeaderSet::build(&j.options.headers, &j.options.cookies_file)?;
        if let Some(dir) = Path::new(&j.output).parent() {
            folders::create(dir)?;
        }
        let limits = self.limits(j);
        let progress = {
            let (d, id, rt) = (self.clone(), j.id.clone(), rt.clone());
            // Several pieces keep their place in a sidecar instead.
            let single = j.concurrency <= 1 || remote::is(&j.source);
            move |done, total| d.report(&id, &rt, done, total, single)
        };
        let tagged = {
            let (d, id, before) = (self.clone(), j.id.clone(), j.options.etag.clone());
            move |tag: &str| {
                if tag != before {
                    let _ = d.store.modify_job(&id, |j| j.options.etag = tag.into());
                }
            }
        };
        let out = downloader::run(
            &rt.cancel,
            &downloader::Options {
                url: j.source.clone(),
                output: j.output.clone().into(),
                concurrency: j.concurrency.max(1) as usize,
                start_offset: j.resume_offset,
                progress: Some(Arc::new(progress)),
                limiter: limits.own,
                global_limiter: Some(limits.global),
                sha256: j.sha256.clone(),
                headers: Some(Arc::new(headers)),
                keys: Some(self.keys.clone()),
                tagged: Some(Arc::new(tagged)),
            },
        )
        .await;
        rt.live.lock().unwrap().done = out.bytes_done;
        out.result
    }

    async fn run_torrent(&self, j: &Job, rt: &Runtime) -> Result<()> {
        let r = rt.cancel.run_until_cancelled(self.download_torrent(j, rt)).await.unwrap_or(Err(Canceled.into()));
        if r.is_err() {
            if let Ok(Some(p)) = self.torrents.progress(&j.id)
                && p.checking.is_none()
            {
                let mut l = rt.live.lock().unwrap();
                (l.done, l.total) = (p.done, p.total);
            }
            self.torrents.drop_job(&j.id).await;
        } else {
            let files = self.torrents.files(&j.id).unwrap_or_default();
            rt.live.lock().unwrap().files = files.iter().filter(|f| f.selected).count();
            if !j.options.seeds() {
                // It would otherwise keep its connections open.
                self.torrents.drop_job(&j.id).await;
            }
        }
        r
    }

    async fn download_torrent(&self, j: &Job, rt: &Runtime) -> Result<()> {
        Selection::parse(&j.options.torrent_files)?;
        rt.set_phase("getting the torrent's details from peers");
        let meta = self.torrents.resolve(&j.source).await?;
        let output = self.settle(j, meta.list(&Selection::default()).iter().map(|f| (&f.path[..], f.len)))?;
        self.store.modify_job(&j.id, |job| {
            job.info_hash = meta.info_hash.clone();
            job.resolved_paths = vec![paths::usable(&meta.name)];
        })?;
        // The choice may have been changed while peers were asked.
        let spec = self.store.job(&j.id)?.options.torrent_files;
        let added = self.torrents.add(&j.id, meta, &output, &Selection::parse(&spec)?, j.limit_rate).await;
        added.map_err(|e| if spec.is_empty() { e } else { anyhow!("--files {spec:?} {e:#}") })?;
        let mut checked = false;
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tick.tick().await;
            let p = self.torrents.progress(&j.id)?.context("the torrent stopped by itself")?;
            if let Some(n) = p.checking {
                rt.set_phase(match n {
                    0 => String::new(),
                    n => format!("checking what's already here · {}", crate::format::bytes(n)),
                });
                continue;
            }
            rt.set_phase("");
            if !std::mem::replace(&mut checked, true) {
                rt.counts_from(p.done);
                if p.done >= p.total && j.bytes_done == 0 {
                    self.was_there(&j.id);
                }
            }
            self.report(&j.id, rt, p.done, p.total, false);
            if p.done >= p.total {
                return Ok(());
            }
        }
    }

    async fn run_webdav(self: &Arc<Self>, j: &Job, rt: &Runtime) -> Result<()> {
        let (conn, remote) = webdav::split_source(&j.source).with_context(|| format!("invalid webdav job source {:?}", j.source))?;
        let client = webdav::Client::connect(&self.connections.get(conn)?)?;
        let root = client.stat(&remote).await?;
        let is_dir = root.is_dir;
        let mut found = if is_dir { client.walk(&remote).await? } else { vec![root] };
        found.sort_by(|a, b| a.path.cmp(&b.path));
        let output = self.settle(j, found.iter().map(|e| (&e.path[..], e.size.unwrap_or(0))))?;
        let part = |(index, e): (usize, webdav::Entry)| {
            let path = webdav_name(&remote, &e.path, is_dir);
            Part {
                index,
                local: under(&output, &path),
                path,
                remote: e.path,
                len: e.size.unwrap_or(0),
                selected: true,
                done: Default::default(),
            }
        };
        let parts = Parts::new(found.into_iter().enumerate().map(part).collect());
        let limits = self.limits(j);
        let (parts, limits, client) = (&parts, &limits, &client);
        // One deleted since it was finished is fetched again.
        let have = |f: &Part| {
            let known = j.resolved_paths.contains(&paths::to_string(&f.local));
            known.then(|| disk::wait(|| f.local.metadata()).ok().map(|m| m.len() as i64)).flatten()
        };
        let fetch = |f: &'_ Arc<Part>| {
            let f = f.clone();
            async move {
                let local = paths::to_string(&f.local);
                self.store.begin_file(&j.id, &local)?;
                let mut progress = |done| self.part_progress(j, rt, parts, &f, done);
                client
                    .download(&f.remote, &f.local, limits.refs(), &mut progress)
                    .await
                    .with_context(|| format!("downloading {}", f.remote))?;
                self.store.append_resolved_path(&j.id, &local)
            }
        };
        self.fetch_parts(j, rt, parts, WEBDAV_FILES_AT_ONCE, have, fetch).await
    }

    async fn run_social(&self, j: &Job, rt: &Runtime) -> Result<()> {
        let r = self.download_social(j, rt).await;
        if let Err(e) = &r {
            self.log(&j.id, &format!("error: {e:#}"));
        }
        r
    }

    async fn download_social(&self, j: &Job, rt: &Runtime) -> Result<()> {
        let emit = |line: &str| self.log(&j.id, line);
        let exe = self.ytdlp(&emit).await?;
        // Whether any of it was downloaded by this, or was there before.
        let ours = AtomicBool::new(!j.options.begun.is_empty() || !j.resolved_paths.is_empty());
        let mut cmd = Command::new(exe);
        cmd.args(self.ytdlp_args(j).await).arg(&j.source);
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        proxy::lend(cmd.as_std_mut());
        let (mut child, _group) = process::spawn_group(&mut cmd).context("starting yt-dlp")?;
        let named = AtomicBool::new(!j.options.title.is_empty());
        let error = Mutex::new(String::new());
        let resting = AtomicBool::new(false);
        let on_line = |line: &str| {
            let rests = pace::a_break(line);
            if rests != resting.swap(rests, Ordering::Relaxed) {
                rt.set_phase(if rests { "a short break before the next one" } else { "" });
            }
            if pace::next_of_list(line) {
                self.another_video(j);
            }
            if let Some(had) = had_already(line) {
                rt.counts_from(had);
            }
            if let Some((done, total, title)) = parse_progress(line) {
                if !title.is_empty() && !named.swap(true, Ordering::Relaxed) {
                    let _ = self.store.modify_job(&j.id, |j| j.options.title = title.into());
                }
                self.report(&j.id, rt, done, total, false);
            } else if let Some(step) = line.strip_prefix(FILE_PREFIX) {
                // Its last one. Before it there may be a video that goes
                // once its sound is taken out.
                if let Some(path) = step.strip_prefix("MoveFiles ") {
                    let _ = self.store.append_resolved_path(&j.id, path);
                }
            } else {
                if let Some(path) = begun(line) {
                    ours.store(true, Ordering::Relaxed);
                    let _ = self.store.begin_file(&j.id, path);
                } else if let Some(e) = ytdlp_error(line) {
                    *error.lock().unwrap() = e.into();
                }
                emit(line);
            }
        };
        let (out, err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        tokio::join!(each_line(out, &on_line), each_line(err, &on_line));
        let status = child.wait().await?;
        if !status.success() {
            let why = error.into_inner().unwrap();
            bail!("yt-dlp: {}", if why.is_empty() { status.to_string() } else { why });
        }
        // Separate streams were begun too, and are gone once merged.
        let saved = self.store.modify_job(&j.id, |j| j.options.begun.clear())?.resolved_paths;
        // Its progress counts one stream at a time, and nothing at all if
        // the file was already there. What's on disk is the truth.
        let size = saved_size(&saved)?;
        if !ours.into_inner() {
            self.keep_followed(j);
            self.was_there(&j.id);
        }
        let mut l = rt.live.lock().unwrap();
        (l.done, l.total) = (size, size);
        Ok(())
    }

    async fn ytdlp(&self, emit: Emit<'_>) -> Result<PathBuf> {
        #[cfg(test)]
        if let Some(exe) = self.follower.exe.get() {
            return Ok(exe.clone());
        }
        ytdlp::ensure(emit).await
    }

    /// [`ytdlp_auth_args`], with the sign-in of the browser that's chosen in
    /// the settings.
    pub(super) fn auth_args(&self, o: &JobOptions) -> Vec<String> {
        ytdlp_auth_args(&self.signed_in(o))
    }

    pub(super) fn signed_in(&self, o: &JobOptions) -> JobOptions {
        browsers::signed_in(o, &self.settings.read().unwrap().sign_in_with)
    }

    async fn ytdlp_args(&self, j: &Job) -> Vec<String> {
        let emit = |line: &str| self.log(&j.id, line);
        let mut args: Vec<String> = vec![
            "--newline".into(),
            // On Windows it leaves out what the system's code page doesn't
            // have, and then the files it names aren't there.
            "--encoding".into(),
            "utf-8".into(),
            "-P".into(),
            j.output.clone(),
            // yt-dlp's usual name, but no longer than a file's can be: that's
            // counted in bytes, and in many scripts a letter has three.
            "-o".into(),
            "%(title).180B [%(id)s].%(ext)s".into(),
            "--progress-template".into(),
            format!(
                "download:{PROGRESS_PREFIX}%(progress.status)s|%(progress.downloaded_bytes)s|\
                 %(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(info.title).200s"
            ),
            // Among them the final path, after merging. "--print
            // after_move:" says it too but silently turns the progress
            // lines off.
            "--progress-template".into(),
            format!("postprocess:{FILE_PREFIX}%(progress.postprocessor)s %(info.filepath)s"),
        ];
        if cfg!(target_os = "android") {
            // It doesn't know that names are as limited there.
            args.push("--windows-filenames".into());
        }
        args.extend(social::args(&j.format));
        if j.options.single {
            args.push("--no-playlist".into());
        }
        args.extend(self.breaks(j));
        args.extend(self.auth_args(&j.options));
        #[cfg(test)]
        if self.follower.exe.get().is_some() {
            // A stand-in needs none of the tools below.
            return args;
        }
        // YouTube's streams need a JavaScript runtime.
        args.extend(jsruntime::args(&emit).await);
        // Its bytes don't pass through here, so the global cap can only
        // be an upper bound for each such job.
        let rate = lower_rate(j.limit_rate, self.global_limiter.rate());
        if rate > 0 {
            args.extend(["--limit-rate".into(), rate.to_string()]);
        }
        match ffmpeg::ensure(&emit).await {
            Ok(dir) => {
                args.extend(["--ffmpeg-location".into(), paths::to_string(&dir)]);
                if j.format == social::AUDIO {
                    args.push("-x".into());
                }
            }
            Err(e) => emit(&format!("warning: {e:#} — separately downloaded video/audio streams won't be merged")),
        }
        args
    }
}

/// A remote file's path below the output directory: with the downloaded
/// folder's own name, so two albums' "vacation" folders don't mix. The
/// connection's root has no name to keep.
pub(super) fn webdav_name(root: &str, file: &str, root_is_dir: bool) -> String {
    let base = |p: &str| p.rsplit('/').next().unwrap_or_default().to_string();
    let root = root.trim_end_matches('/');
    if !root_is_dir {
        return base(file);
    }
    let rel = file.strip_prefix(root).unwrap_or(file).trim_start_matches('/');
    match base(root) {
        n if n.is_empty() => rel.into(),
        n => format!("{n}/{rel}"),
    }
}

/// A job's headers and cookies as yt-dlp's own flags.
pub fn ytdlp_auth_args(o: &JobOptions) -> Vec<String> {
    let mut args = vec![];
    for (name, value) in o.headers.iter().filter_map(|h| reqhdr::parse_header(h).ok()) {
        args.extend(["--add-headers".into(), format!("{name}:{value}")]);
    }
    for (flag, v) in [("--cookies", &o.cookies_file), ("--cookies-from-browser", &o.cookies_from_browser)] {
        if !v.is_empty() {
            args.extend([flag.into(), v.clone()]);
        }
    }
    args
}

/// Some sites take yt-dlp a while, on a phone above all.
const LOOK_TIMEOUT: Duration = Duration::from_secs(60);

/// What a link to a video leads to, asked as a download with these options
/// would.
pub async fn look_at_video(link: &str, options: &JobOptions, picture: bool) -> Result<Preview> {
    process::possible()?;
    // The first time, this downloads it.
    let exe = ytdlp::ensure(&|_| {}).await.context("getting yt-dlp")?;
    let mut args = ytdlp_auth_args(options);
    args.extend(jsruntime::args(&|_| {}).await);
    if options.single {
        args.push("--no-playlist".into());
    }
    let found = tokio::time::timeout(LOOK_TIMEOUT, webui::preview(&exe, link, args, picture)).await;
    found.context("the site didn't answer")?.map_err(|e| {
        let e = e.to_string();
        let e = ytdlp_error(&e).unwrap_or(&e);
        anyhow!("{}", refusal::words(e, link).unwrap_or_else(|| e.into()))
    })
}

/// Mark the lines yt-dlp prints for godl rather than the user.
const PROGRESS_PREFIX: &str = "GODLPROGRESS ";
const FILE_PREFIX: &str = "GODLFILE ";

/// Reads "GODLPROGRESS status|done|total|estimate|title", where yt-dlp
/// writes "NA" for what it doesn't know.
pub(super) fn parse_progress(line: &str) -> Option<(i64, i64, &str)> {
    let fields: Vec<&str> = line.strip_prefix(PROGRESS_PREFIX)?.splitn(5, '|').collect();
    let [status, done, total, estimate, title] = fields[..] else { return None };
    let title = if title == "NA" { "" } else { title };
    // An estimate is a float.
    let num = |s: &str| s.parse::<f64>().ok().map(|n| n as i64);
    let total = num(total).or(num(estimate)).unwrap_or(0);
    match num(done) {
        Some(d) => Some((d, total, title)),
        // A file that was already there is reported once, without a count.
        None if status == "finished" && total > 0 => Some((total, total, title)),
        None => None,
    }
}

/// How much of a file there was before, where yt-dlp says that there was
/// some.
fn had_already(line: &str) -> Option<i64> {
    match line.strip_prefix("[download] Resuming download at byte ") {
        Some(n) => n.trim().parse().ok(),
        // All of it.
        None if line.starts_with(PROGRESS_PREFIX) && line.contains("finished|NA|") => parse_progress(line).map(|p| p.0),
        None => None,
    }
}

/// The file one of yt-dlp's steps starts on: "[download] Destination: a.mp4".
pub(super) fn begun(line: &str) -> Option<&str> {
    line.strip_prefix('[')?.split_once("] ")?.1.strip_prefix("Destination: ")
}

/// The reason yt-dlp gives for giving up, less how to report it.
pub(super) fn ytdlp_error(line: &str) -> Option<&str> {
    let why = line.strip_prefix("ERROR: ")?.split("; please report this issue on").next()?;
    // Of a silent video whose sound is wanted.
    Some(if why.ends_with("unable to obtain file audio codec with ffprobe") { "there's no sound in it" } else { why })
}

async fn each_line(r: impl tokio::io::AsyncRead + Unpin, on_line: &(dyn Fn(&str) + Send + Sync)) {
    let mut r = tokio::io::BufReader::new(r);
    let mut buf = vec![];
    while r.read_until(b'\n', &mut buf).await.is_ok_and(|n| n > 0) {
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end_matches(['\r', '\n']);
        if !line.is_empty() {
            on_line(line);
        }
        buf.clear();
    }
}

/// The size of the files yt-dlp said it saved, or why there are none.
pub(super) fn saved_size(saved: &[String]) -> Result<i64> {
    let Some(first) = saved.first() else { bail!("yt-dlp finished without saving a file") };
    let sizes: Vec<_> = disk::wait(|| saved.iter().filter_map(|p| PathBuf::from(p).metadata().ok()).filter(|m| m.is_file()).collect());
    if sizes.is_empty() {
        bail!("yt-dlp reported saving {}, but it isn't there", paths::base_name(first));
    }
    Ok(sizes.iter().map(|m| m.len() as i64).sum())
}

/// A finished torrent that keeps uploading.
pub(super) struct Seeder {
    cancel: CancellationToken,
    ended: CancellationToken,
    /// Bytes/second, and the ratio reached.
    pub stats: Arc<Mutex<(f64, f64)>>,
}

impl Daemon {
    /// Keeps a finished torrent uploading until one of its limits is
    /// reached. What it uploaded while downloading counts too.
    pub(super) fn start_seeding(self: &Arc<Self>, j: &Job) {
        let s = Seeder { cancel: CancellationToken::new(), ended: CancellationToken::new(), stats: Default::default() };
        let (cancel, ended, stats) = (s.cancel.clone(), s.ended.clone(), s.stats.clone());
        self.seeding.lock().unwrap().insert(j.id.clone(), s);
        if let Err(e) = self.store.update_status(&j.id, JobStatus::Seeding, "") {
            crate::log!("job {}: recording it as seeding failed: {e:#}", j.id);
        }
        let (d, j) = (self.clone(), j.clone());
        tokio::spawn(async move {
            cancel.run_until_cancelled(d.seed_until_done(&j, &stats)).await;
            d.torrents.drop_job(&j.id).await;
            let _ = d.store.update_status(&j.id, JobStatus::Completed, "");
            d.seeding.lock().unwrap().remove(&j.id);
            ended.cancel();
        });
    }

    async fn seed_until_done(&self, j: &Job, stats: &Mutex<(f64, f64)>) {
        let o = &j.options;
        let start = Instant::now();
        let (mut last, mut at) = (self.torrents.uploaded(&j.id), start);
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let up = self.torrents.uploaded(&j.id);
            let ratio = if j.bytes_total > 0 { up as f64 / j.bytes_total as f64 } else { 0.0 };
            *stats.lock().unwrap() = ((up - last) as f64 / at.elapsed().as_secs_f64(), ratio);
            (last, at) = (up, Instant::now());
            let long_enough = o.seed_time_sec > 0 && start.elapsed() >= Duration::from_secs(o.seed_time_sec as u64);
            if (o.seed_ratio > 0.0 && ratio >= o.seed_ratio) || long_enough {
                return;
            }
        }
    }

    /// Ends a job's seeding early, leaving it completed.
    pub(super) async fn stop_seeding(&self, id: &str) {
        let ended = self.seeding.lock().unwrap().get(id).map(|s| {
            s.cancel.cancel();
            s.ended.clone()
        });
        if let Some(e) = ended {
            e.cancelled().await;
        }
    }
}

#[cfg(test)]
#[test]
fn lower_rate_ignores_unset_ones() {
    for (a, b, want) in [(0, 0, 0), (5, 0, 5), (0, 5, 5), (3, 5, 3), (5, 3, 3), (-1, 5, 5), (-1, -1, 0)] {
        assert_eq!(lower_rate(a, b), want, "{a} {b}");
    }
}
