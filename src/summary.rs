//! What's going on in a line, said the same way by the tray's menu, the
//! terminal and a phone's messages. The page says it in app.js.

use crate::{
    daemon::protocol::JobView,
    format, refusal,
    store::{Job, JobStatus, JobType},
};

/// One snapshot of the job list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub daemon_up: bool,
    pub active: usize,
    pub queued: usize,
    pub paused: usize,
    /// Here, and being uploaded to others.
    pub seeding: usize,
    pub speed_bps: f64,
    /// Until the last of the active ones is done, if that's known.
    pub left: Option<i64>,
    /// Of the active ones, as far as their sizes are known.
    pub done: i64,
    pub total: i64,
}

impl Summary {
    pub fn of(jobs: &[JobView]) -> Self {
        let mut s = Self { daemon_up: true, left: Some(0), ..Default::default() };
        let mut here = false;
        for j in jobs {
            match j.job.status {
                JobStatus::Active => {
                    s.active += 1;
                    // None of that one comes here.
                    if j.job.options.torbox_only {
                        continue;
                    }
                    here = true;
                    s.speed_bps += j.speed_bps;
                    s.left = s.left.filter(|_| j.eta_seconds >= 0).map(|t| t.max(j.eta_seconds));
                    if j.job.bytes_total > 0 {
                        s.done += j.job.bytes_done.min(j.job.bytes_total);
                        s.total += j.job.bytes_total;
                    }
                }
                JobStatus::Queued => s.queued += 1,
                JobStatus::Paused => s.paused += 1,
                JobStatus::Seeding => s.seeding += 1,
                _ => {}
            }
        }
        s.left = s.left.filter(|_| here);
        s
    }

    /// "2 on the way, 1 waiting", or that nothing is.
    fn count(&self) -> String {
        let parts = [(self.active, "on the way"), (self.queued, "waiting")];
        let parts: Vec<_> = parts.iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}")).collect();
        if !self.daemon_up {
            "godl isn’t running".into()
        } else if !parts.is_empty() {
            parts.join(", ")
        } else if self.seeding > 0 {
            format!("{} uploading", self.seeding)
        } else if self.paused > 0 {
            "Everything is paused".into()
        } else {
            "Nothing on the way".into()
        }
    }

    /// With the time it takes.
    pub fn headline(&self) -> String {
        match self.left {
            Some(t) => format!("{} · {}", self.count(), format::left(t)),
            None => self.count(),
        }
    }

    /// With the speed instead.
    pub fn line(&self) -> String {
        // Only when something is moving: a queue waiting its turn isn't a stall.
        if self.active > 0 && self.speed_bps > 0.0 {
            format!("{} · {}", self.count(), format::speed(self.speed_bps))
        } else {
            self.count()
        }
    }

    pub fn tooltip(&self) -> String {
        if self.daemon_up { format!("godl · {}", self.line()) } else { self.line() }
    }
}

/// What to tell of a job that's just finished: that it's here, then its size
/// and the folder it's in.
pub fn is_here(job: &Job) -> (String, String) {
    if job.options.torbox_only {
        return (
            format!("{} is in your TorBox account", job.name()),
            if job.bytes_total > 0 { format::bytes(job.bytes_total) } else { String::new() },
        );
    }
    let folder = match (job.kind, job.resolved_paths.first()) {
        // The rest are saved into the folder they're given.
        (JobType::Url, _) | (_, None) => parent(&job.output),
        (JobType::Torrent, _) => name(&job.output),
        (_, Some(p)) => parent(p),
    };
    let mut parts = vec![];
    if job.options.files > 1 {
        parts.push(format!("{} files", job.options.files));
    }
    if job.bytes_done > 0 {
        parts.push(format::bytes(job.bytes_done));
    }
    let size = parts.join(", ");
    let text = match (size.is_empty(), folder) {
        (_, None) => size,
        (true, Some(f)) => format!("In {f}"),
        (false, Some(f)) => format!("{size}, in {f}"),
    };
    (format!("{} is here", job.name()), text)
}

/// The same of one that godl has given up on: that, and what went wrong.
pub fn isnt_here(job: &Job) -> (String, String) {
    (format!("{} didn’t arrive", job.name()), why_not(job))
}

/// Why a job failed, in as few words as will do.
pub fn why_not(job: &Job) -> String {
    let refused = (job.kind == JobType::Social).then(|| refusal::words(&job.error_msg, &job.source)).flatten();
    refused.unwrap_or_else(|| why(&job.error_msg))
}

/// What went wrong, for whatever it was.
pub fn why(error: &str) -> String {
    if error.starts_with("sha256 mismatch") {
        return "It isn’t what the checksum is for".into();
    }
    let what = error.lines().next().unwrap_or_default();
    let mut what = what.split(" (auto-retry ").next().unwrap_or(what);
    // What yt-dlp says begins with the site and its name for the video.
    if let Some(said) = what.strip_prefix("yt-dlp: ") {
        what = refusal::bare(said);
    }
    let mut rest = what.trim_end_matches('.').chars();
    let what = rest.next().map(|first| first.to_uppercase().chain(rest).collect::<String>());
    format::truncate(what.as_deref().unwrap_or("It failed"), 140)
}

fn name(p: &str) -> Option<String> {
    Some(std::path::Path::new(p).file_name()?.to_string_lossy().into_owned())
}

fn parent(p: &str) -> Option<String> {
    name(std::path::Path::new(p).parent()?.to_str()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(status: JobStatus, speed_bps: f64, eta_seconds: i64) -> JobView {
        let mut job = Job::new("a".into(), JobType::Url, String::new(), String::new());
        (job.status, job.bytes_done, job.bytes_total) = (status, 10, if eta_seconds < 0 { -1 } else { 40 });
        JobView { job, speed_bps, eta_seconds, upload_bps: 0.0, ratio: 0.0, phase: String::new(), retry_in: 0, due: 0, sending: None }
    }

    #[test]
    fn says_what_is_going_on() {
        use JobStatus::*;
        let all = [
            job(Active, 1000.0, 90),
            job(Active, 2000.0, 700),
            job(Queued, 0.0, -1),
            job(Paused, 0.0, -1),
            job(Completed, 500.0, -1),
            job(Failed, 500.0, -1),
            job(Seeding, 0.0, -1),
        ];
        let s = Summary::of(&all);
        assert_eq!((s.active, s.queued, s.paused, s.seeding), (2, 1, 1, 1));
        assert_eq!((s.speed_bps, s.left, s.done, s.total), (3000.0, Some(700), 20, 80));
        for (jobs, headline, line) in [
            (&all[..], "2 on the way, 1 waiting · 12 min left", "2 on the way, 1 waiting · 2.9 KiB/s"),
            (&all[2..], "1 waiting", "1 waiting"),
            (&all[3..], "1 uploading", "1 uploading"),
            (&all[3..6], "Everything is paused", "Everything is paused"),
            (&all[4..6], "Nothing on the way", "Nothing on the way"),
            (&[], "Nothing on the way", "Nothing on the way"),
            (&[job(Active, 0.0, -1), job(Active, 0.0, 9)], "2 on the way", "2 on the way"),
        ] {
            let s = Summary::of(jobs);
            assert_eq!((s.headline().as_str(), s.line().as_str()), (headline, line));
        }
        assert_eq!(Summary::default().tooltip(), "godl isn’t running");
        assert_eq!(Summary::of(&all[2..]).tooltip(), "godl · 1 waiting");
    }

    #[test]
    fn says_what_is_here() {
        let job = |kind, output: &str, paths: &[&str], files, bytes_done| {
            let mut j = Job::new("a".into(), kind, "https://a/b".into(), output.into());
            j.resolved_paths = paths.iter().map(|p| p.to_string()).collect();
            (j.options.files, j.bytes_done) = (files, bytes_done);
            let (title, text) = is_here(&j);
            format!("{title}: {text}")
        };
        assert_eq!(job(JobType::Url, "/home/a/Films/Dawn.mkv", &[], 0, 8 << 30), "Dawn.mkv is here: 8.0 GiB, in Films");
        assert_eq!(job(JobType::Torrent, "/x/Series", &["Show"], 12, 300 << 20), "Show is here: 12 files, 300 MiB, in Series");
        assert_eq!(job(JobType::Social, "/x", &["/x/Clips/A talk.mp4"], 1, 0), "A talk.mp4 is here: In Clips");
        assert_eq!(job(JobType::Url, "/a.zip", &[], 0, 1), "a.zip is here: 1 B");
    }

    #[test]
    fn says_what_isnt_here_and_why() {
        let mut j = Job::new("a".into(), JobType::Url, "https://a/b".into(), "/x/Dawn.mkv".into());
        j.error_msg = "the server answered 404 Not Found.".into();
        assert_eq!(isnt_here(&j), ("Dawn.mkv didn’t arrive".into(), "The server answered 404 Not Found".into()));
        for (error, want) in [
            ("no route to host (auto-retry 1/3 in 40s)", "No route to host"),
            ("yt-dlp: [youtube] a-B_1: Video unavailable. It's private.", "Video unavailable. It's private"),
            ("yt-dlp: [generic] Can't get the page: HTTP Error 404 (caused by <HTTPError 404>)", "Can't get the page: HTTP Error 404"),
            ("yt-dlp: there's no sound in it", "There's no sound in it"),
            ("sha256 mismatch: got 1, want 2", "It isn’t what the checksum is for"),
            ("", "It failed"),
        ] {
            assert_eq!(why(error), want);
        }
        // What a video site refuses has its own reasons, and only that.
        for (kind, want) in [(JobType::Social, "YouTube thinks this is a bot"), (JobType::Url, "HTTP Error 429")] {
            let mut j = Job::new("a".into(), kind, "https://youtu.be/a".into(), "/x".into());
            j.error_msg = "HTTP Error 429".into();
            assert_eq!(isnt_here(&j).1, want);
        }
    }
}
