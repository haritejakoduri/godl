//! What's said of a download, in the words the web page has for it.

use chrono::{DateTime, Local, TimeZone};

use crate::{
    daemon::protocol::{Cmd, JobView},
    format,
    kinds::{self, is_media, is_sound},
    paths, refusal,
    store::{Job, JobStatus, JobType},
};

/// The part of the list a job is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    OnTheWay,
    Ready,
    Canceled,
}

impl Place {
    pub fn of(s: JobStatus) -> Self {
        match s {
            JobStatus::Completed | JobStatus::Seeding => Self::Ready,
            JobStatus::Canceled => Self::Canceled,
            _ => Self::OnTheWay,
        }
    }

    pub fn heading(self) -> &'static str {
        match self {
            Self::OnTheWay => "",
            Self::Ready => "ready to open",
            Self::Canceled => "canceled",
        }
    }
}

/// What's known of these, side by side.
pub fn joined<const N: usize>(parts: [String; N]) -> String {
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

pub fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

pub fn percent(done: i64, total: i64) -> String {
    format!("{}%", (format::fraction(done, total) * 100.0).floor())
}

pub fn uncapital(s: &str) -> String {
    let mut c = s.chars();
    let (first, second) = (c.next(), s.chars().nth(1));
    // Not of something like "DNS".
    if second.is_some_and(char::is_uppercase) {
        return s.into();
    }
    first.map_or_else(String::new, |f| f.to_lowercase().chain(c).collect())
}

/// "1st", "2nd", for the place after so many others.
pub fn nth(before: usize) -> String {
    let n = before + 1;
    let end = match (n % 100, n % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{n}{end}")
}

/// A speed as a number of MiB, for a column of them.
pub fn mib(bps: f64) -> String {
    match bps / f64::from(1 << 20) {
        n if n >= 100.0 => format!("{n:.0}"),
        n if n >= 0.095 => format!("{n:.1}"),
        n => format!("{:.2}", n.max(0.01)),
    }
}

pub fn speed(bps: f64) -> String {
    if bps > 0.0 { format::speed(bps) } else { "0 MiB/s".into() }
}

/// What's still to come of it.
pub fn to_come(v: &JobView) -> i64 {
    (v.job.bytes_total - v.job.bytes_done).max(0)
}

/// A word for what it is.
pub fn kind(j: &Job) -> &'static str {
    match j.kind {
        _ if j.options.channel != 0 => "TV",
        JobType::Torrent => "torrent",
        JobType::Social if j.format == crate::social::AUDIO => "music",
        JobType::Social if kinds::type_of(&j.name()) != Some("picture") => "video",
        _ => match kinds::type_of(&j.name()) {
            Some("film") => "video",
            Some("note") => "music",
            Some("picture") => "picture",
            _ => "file",
        },
    }
}

/// How long until it's here, or what it's busy with.
pub fn left(v: &JobView) -> String {
    match v.job.status {
        JobStatus::Active if !busy(v).is_empty() => uncapital(&busy(v)),
        JobStatus::Active if v.eta_seconds >= 0 => format::left(v.eta_seconds).trim_end_matches(" left").into(),
        JobStatus::Active if v.job.bytes_done > 0 && v.job.bytes_total <= 0 => format::bytes(v.job.bytes_done),
        JobStatus::Active if v.job.bytes_done > 0 => "–".into(),
        JobStatus::Active => "starting".into(),
        _ if v.phase.is_empty() => "waiting".into(),
        _ => uncapital(&v.phase),
    }
}

/// When it came, or what's still to be seen of it.
pub fn came(v: &JobView, now: DateTime<Local>) -> String {
    let j = &v.job;
    match j.status {
        JobStatus::Seeding => {
            if v.upload_bps > 0.0 {
                format!("uploading {}", format::speed(v.upload_bps))
            } else {
                "uploading".into()
            }
        }
        JobStatus::Canceled => so_much(j),
        _ => unseen(j).unwrap_or_else(|| when(ended(j), now)),
    }
}

/// A time as anyone would look for it: today's by the clock.
pub fn when(then: DateTime<Local>, now: DateTime<Local>) -> String {
    let days = (now.date_naive() - then.date_naive()).num_days();
    match days {
        _ if (0..90).contains(&(now - then).num_seconds()) => "just now".into(),
        0 => then.format("%H:%M").to_string(),
        1 => "yesterday".into(),
        2..7 => then.format("%A").to_string(),
        _ => ago(then, now),
    }
}

/// "3.5 of 5.9 GiB, 9 s left", or its size once it's here.
pub fn so_far(v: &JobView) -> String {
    let j = &v.job;
    if j.status.finished() {
        return size(j);
    }
    let left = if j.status == JobStatus::Active && v.eta_seconds >= 0 { format!(", {}", format::left(v.eta_seconds)) } else { String::new() };
    match (j.bytes_done, j.bytes_total) {
        (done @ 1.., total @ 1..) => {
            let (done, all) = (format::bytes(done), format::bytes(total));
            // The unit only once, if it's the same.
            let same = done.split(' ').nth(1) == all.split(' ').nth(1);
            format!("{} of {all}{left}", if same { done.split(' ').next().unwrap_or_default() } else { &done })
        }
        (done @ 1.., _) => format!("{} so far", format::bytes(done)),
        _ => String::new(),
    }
}

/// The folder it goes in.
pub fn folder(j: &Job) -> String {
    let at = match j.kind {
        JobType::Torrent => return format::shorten_home(&j.output),
        JobType::Social | JobType::WebDav => j.resolved_paths.first().cloned().unwrap_or_else(|| j.output.clone()),
        _ => j.output.clone(),
    };
    let path = std::path::Path::new(&at);
    let dir = if at.ends_with(['/', '\\']) || path.is_dir() { Some(path) } else { path.parent() };
    format::shorten_home(&dir.map(paths::to_string).unwrap_or(at.clone()))
}

/// What one that waits is waiting for.
pub fn waiting(v: &JobView) -> String {
    if v.phase.is_empty() { "Starts when another one is done".into() } else { capital(&v.phase) }
}

/// What an active one is busy with, if it isn't downloading yet.
pub fn busy(v: &JobView) -> String {
    match &v.phase[..] {
        _ if v.job.status != JobStatus::Active => String::new(),
        "from TorBox" => String::new(),
        p => capital(p),
    }
}

fn so_much(j: &Job) -> String {
    match (j.bytes_done, j.bytes_total) {
        (done, total @ 1..) => format!("{} of {}", percent(done, total), format::bytes(total)),
        (done @ 1.., _) => format!("{} so far", format::bytes(done)),
        _ => String::new(),
    }
}

/// "214 files · 2.1 GiB", as far as it's known.
pub fn size(j: &Job) -> String {
    let here = if j.status == JobStatus::Completed { j.bytes_done } else { 0 };
    let files = if j.options.files > 1 { count(j.options.files as usize, "file") } else { String::new() };
    let size = match j.bytes_total.max(here) {
        n @ 1.. => n,
        _ => j.bytes_done,
    };
    joined([files, if size > 0 { format::bytes(size) } else { String::new() }])
}

/// The site, server or network it's from.
pub fn from(j: &Job) -> String {
    match j.kind {
        JobType::Torrent if j.options.torbox_only && j.status.finished() => "In your TorBox account".into(),
        JobType::Torrent => if j.options.torbox() { "TorBox" } else { "Torrent" }.into(),
        JobType::WebDav => j.source.split(':').next().unwrap_or_default().into(),
        _ => url::Url::parse(&j.source)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
            .unwrap_or_else(|| j.source.clone()),
    }
}

/// How long a film is.
pub fn length(seconds: f64) -> String {
    let s = seconds.round() as i64;
    let (h, m, s) = (s / 3600, s % 3600 / 60, s % 60);
    match (h, m, s) {
        (0, 0, s) => format!("{s} s"),
        (0, m, 0) => format!("{m} min"),
        (0, m, s) => format!("{m} min {s} s"),
        (h, 0, _) => format!("{h} h"),
        (h, m, _) => format!("{h} h {m} min"),
    }
}

/// How long ago, as anyone would say it.
pub fn ago(then: DateTime<Local>, now: DateTime<Local>) -> String {
    let s = (now - then).num_seconds();
    let days = (now.date_naive() - then.date_naive()).num_days();
    match s {
        ..90 => "just now".into(),
        90..3570 => format!("{} min ago", (s + 30) / 60),
        _ if days == 0 || s < 6 * 3600 => format!("{} h ago", (s + 1800) / 3600),
        _ if days == 1 => "yesterday".into(),
        _ if days < 7 => format!("{days} days ago"),
        _ => then.format(if then.format("%Y").to_string() == now.format("%Y").to_string() { "%-d %b" } else { "%-d %b %Y" }).to_string(),
    }
}

fn ended(j: &Job) -> DateTime<Local> {
    Local.timestamp_opt(j.options.ended, 0).single().filter(|_| j.options.ended > 0).unwrap_or(j.created_at)
}

/// How much of a film is still to be watched, if it was begun.
fn unseen(j: &Job) -> Option<String> {
    let w = j.options.watched.last().filter(|w| j.status.finished() && w.length > 0.0)?;
    let left = format::left((w.length - w.at).max(1.0) as i64);
    Some(format!("{} to {}", left, if is_sound(&j.name()) { "hear" } else { "watch" }))
}

/// Why it failed. In a list there's only room for what's wrong.
pub fn why(v: &JobView, brief: bool) -> String {
    let j = &v.job;
    let again = match v.retry_in {
        0 => String::new(),
        s @ ..=100 => format!(". Trying again in {s} s"),
        s @ ..7200 => format!(". Trying again in {} min", (s + 30) / 60),
        s => format!(". Trying again in {} h", (s + 1800) / 3600),
    };
    if let (true, Some(words)) = (j.kind == JobType::Social, refusal::words(&j.error_msg, &j.source)) {
        return match refusal::of_job(j) {
            Some(r) if !brief => {
                let site = refusal::site(&j.error_msg, &j.source).unwrap_or("The site".into());
                format!("{} {site} said: “{}”{again}", refusal::at_length(r, &site), refusal::said(&j.error_msg))
            }
            _ => format!("{words}{again}"),
        };
    }
    let said = j.error_msg.rsplit_once(" (auto-retry ").map_or(&j.error_msg[..], |(why, _)| why);
    let what = said.trim_end().trim_end_matches('.');
    let what = if what.is_empty() { "It failed" } else { what };
    if brief && what.starts_with("sha256 mismatch") {
        return "It isn’t what the checksum is for".into();
    }
    format!("{}{again}", capital(what))
}

/// What stands beside a job's name.
#[derive(Debug, PartialEq)]
pub enum Beside {
    /// Below one another in every row: how much, how fast, how long.
    Columns([String; 3]),
    Line(String),
    Wrong(String),
}

pub fn beside(v: &JobView, now: DateTime<Local>) -> Beside {
    let j = &v.job;
    let part = if j.bytes_total > 0 && (j.bytes_done > 0 || j.status == JobStatus::Active) {
        percent(j.bytes_done, j.bytes_total)
    } else {
        String::new()
    };
    Beside::Line(match j.status {
        JobStatus::Active if !busy(v).is_empty() => busy(v),
        JobStatus::Active if j.bytes_done <= 0 && v.speed_bps <= 0.0 => "Starting…".into(),
        JobStatus::Active => {
            let speed = if v.speed_bps > 0.0 { format::speed(v.speed_bps) } else { String::new() };
            let left = match v.eta_seconds {
                _ if j.bytes_total <= 0 => so_much(j),
                ..0 => String::new(),
                s => format::left(s),
            };
            return Beside::Columns([part, speed, left]);
        }
        JobStatus::Queued => return Beside::Columns([part, String::new(), "Waiting".into()]),
        JobStatus::Paused => return Beside::Columns([part, String::new(), "Paused".into()]),
        JobStatus::Failed => return Beside::Wrong(why(v, true)),
        JobStatus::Seeding => {
            let up = if v.upload_bps > 0.0 { format!("uploading {}", format::speed(v.upload_bps)) } else { "uploading".into() };
            joined([size(j), up])
        }
        JobStatus::Canceled => Some(so_much(j)).filter(|s| !s.is_empty()).unwrap_or_else(|| from(j)),
        JobStatus::Completed if j.options.torbox_only => joined([from(j), size(j)]),
        JobStatus::Completed => unseen(j).unwrap_or_else(|| {
            let size = size(j);
            let ago = if j.options.fresh || size.is_empty() { ago(ended(j), now) } else { String::new() };
            joined([size, ago])
        }),
    })
}

/// Where an opened one has got to, below its number if it has one.
pub fn progress(v: &JobView, now: DateTime<Local>) -> String {
    let j = &v.job;
    let here = match (j.bytes_done, j.bytes_total) {
        _ if j.options.torbox_only => String::new(),
        (done @ 1.., 1..) => format!("{} here", format::bytes(done)),
        (1.., _) => "So far".into(),
        _ => String::new(),
    };
    let rate = |bps: f64| if bps > 0.0 { format::speed(bps) } else { String::new() };
    match j.status {
        JobStatus::Active if !busy(v).is_empty() => busy(v),
        JobStatus::Active => joined([
            if here.is_empty() { "Starting…".into() } else { here },
            rate(v.speed_bps),
            if v.eta_seconds >= 0 { format::left(v.eta_seconds) } else { String::new() },
        ]),
        JobStatus::Queued => joined([here, waiting(v)]),
        JobStatus::Paused => joined([here, "Paused".into()]),
        JobStatus::Failed => joined([here, "Failed".into()]),
        JobStatus::Canceled => "Canceled".into(),
        JobStatus::Completed if j.options.torbox_only => joined([from(j), ago(ended(j), now)]),
        JobStatus::Completed => unseen(j).unwrap_or_else(|| format!("It’s here · {}", ago(ended(j), now))),
        JobStatus::Seeding => {
            joined(["It’s here".into(), format!("uploading {}", rate(v.upload_bps)).trim().into(), format!("ratio {:.2}", v.ratio)])
        }
    }
}

/// What's most likely wanted of it next, and what that's called.
pub fn step(v: &JobView) -> Option<(Cmd, &'static str)> {
    let j = &v.job;
    Some(match j.status {
        JobStatus::Active => (Cmd::Pause, "pause"),
        JobStatus::Queued => (Cmd::Resume, "start now"),
        JobStatus::Seeding => (Cmd::Cancel, "stop uploading"),
        JobStatus::Paused => (Cmd::Resume, "resume"),
        // One that failed part of the way goes on from there; trying again
        // starts it over.
        JobStatus::Failed => {
            let goes_on = j.bytes_done > 0 && !(j.bytes_total > 0 && j.bytes_done >= j.bytes_total);
            (if goes_on { Cmd::Resume } else { Cmd::Retry }, if v.retry_in > 0 { "try now" } else { "try again" })
        }
        JobStatus::Canceled => (Cmd::Retry, "download again"),
        JobStatus::Completed if j.options.torbox_only => (Cmd::DownloadHere, "download here"),
        JobStatus::Completed => return None,
    })
}

/// What playing it is called, if there's anything in it to play.
pub fn play(j: &Job) -> Option<&'static str> {
    let name = j.name();
    let media = is_media(&name) || j.kind == JobType::Social || (j.kind == JobType::Torrent && !j.status.finished());
    (media && !j.options.torbox_only).then(|| if is_sound(&name) || j.format == crate::social::AUDIO { "listen" } else { "watch" })
}

/// Where a job's files went.
pub fn saved_to(j: &Job) -> String {
    let inside = match (j.kind, j.resolved_paths.first()) {
        (JobType::Torrent, Some(p)) => paths::to_string(&std::path::Path::new(&j.output).join(p)),
        (JobType::Social | JobType::WebDav, Some(p)) => p.clone(),
        _ => j.output.clone(),
    };
    format::shorten_home(&inside)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{store::Watched, tui::tests::job};

    fn at(status: JobStatus, done: i64, total: i64) -> JobView {
        let mut v = job("j", status);
        (v.job.bytes_done, v.job.bytes_total) = (done, total);
        v
    }

    fn line(v: &JobView) -> String {
        match beside(v, Local::now()) {
            Beside::Columns(c) => c.join("|"),
            Beside::Line(s) => s,
            Beside::Wrong(s) => format!("!{s}"),
        }
    }

    #[test]
    fn says_where_each_one_is() {
        use JobStatus::*;
        let mut v = at(Active, 0, 0);
        assert_eq!(line(&v), "Starting…");
        v.phase = "getting the video’s details".into();
        assert_eq!((&line(&v)[..], &progress(&v, Local::now())[..]), ("Getting the video’s details", "Getting the video’s details"));
        v.phase = "from TorBox".into();
        (v.job.bytes_done, v.job.bytes_total, v.speed_bps, v.eta_seconds) = (780, 1000, 2048.0, 70);
        assert_eq!(line(&v), "78%|2.0 KiB/s|70 s left");
        assert_eq!(progress(&v, Local::now()), "780 B here · 2.0 KiB/s · 70 s left");
        (v.job.bytes_total, v.eta_seconds) = (0, -1);
        assert_eq!(line(&v), "|2.0 KiB/s|780 B so far");
        assert_eq!(line(&at(Queued, 0, 1000)), "||Waiting");
        assert_eq!(line(&at(Paused, 620, 1000)), "62%||Paused");
        assert_eq!(line(&at(Canceled, 0, 0)), "example.com");
        assert_eq!(line(&at(Canceled, 500, 1000)), "50% of 1000 B");
        let mut v = at(Seeding, 1000, 1000);
        (v.upload_bps, v.ratio) = (1024.0, 0.8);
        assert_eq!(line(&v), "1000 B · uploading 1.0 KiB/s");
        assert_eq!(progress(&v, Local::now()), "It’s here · uploading 1.0 KiB/s · ratio 0.80");
    }

    #[test]
    fn what_is_here_says_how_much_or_what_is_left_of_it() {
        let mut v = at(JobStatus::Completed, 2 << 30, 2 << 30);
        v.job.options.files = 214;
        assert_eq!(line(&v), "214 files · 2.0 GiB");
        v.job.options.fresh = true;
        assert_eq!(line(&v), "214 files · 2.0 GiB · just now");
        v.job.options.watched = vec![Watched { file: "a.mkv".into(), at: 60.0, length: 420.0 }];
        assert_eq!(line(&v), "6 min left to watch");
        v.job.output = "/d/a.mp3".into();
        assert_eq!(line(&v), "6 min left to hear");
        assert_eq!(line(&at(JobStatus::Completed, 0, 0)), "just now");
    }

    #[test]
    fn says_what_went_wrong() {
        let mut v = at(JobStatus::Failed, 0, 0);
        for (msg, retry, brief, full) in [
            ("", 0, "It failed", "It failed"),
            (
                "the server answered 403 (auto-retry 1/3 in 40s)",
                40,
                "The server answered 403. Trying again in 40 s",
                "The server answered 403. Trying again in 40 s",
            ),
            ("no route to host.", 600, "No route to host. Trying again in 10 min", "No route to host. Trying again in 10 min"),
            ("sha256 mismatch: got 1", 0, "It isn’t what the checksum is for", "Sha256 mismatch: got 1"),
        ] {
            (v.job.error_msg, v.retry_in) = (msg.into(), retry);
            assert_eq!((&why(&v, true)[..], &why(&v, false)[..]), (brief, full));
        }
        v.job.kind = JobType::Social;
        for (msg, retry, brief, full) in [
            (
                "yt-dlp: [youtube] a: Private video. Use --cookies-from-browser or --cookies for it",
                0,
                "This video needs an account",
                "This video needs an account: YouTube only shows it to those who are signed in, or allowed to see it. YouTube said: “Private video”",
            ),
            (
                "yt-dlp: [youtube] a: Sign in to confirm you’re not a bot. Use --cookies for it",
                900,
                "YouTube thinks this is a bot. Trying again in 15 min",
                "YouTube thinks this is a bot, so it won’t send the video. YouTube said: “Sign in to confirm you’re not a bot”. Trying again in 15 min",
            ),
            (
                "yt-dlp: [youtube] a: New here",
                8 * 3600,
                "Yt-dlp: [youtube] a: New here. Trying again in 8 h",
                "Yt-dlp: [youtube] a: New here. Trying again in 8 h",
            ),
        ] {
            (v.job.error_msg, v.retry_in) = (msg.into(), retry);
            assert_eq!((&why(&v, true)[..], &why(&v, false)[..]), (brief, full));
        }
    }

    #[test]
    fn the_next_step_goes_by_where_it_is() {
        use JobStatus::*;
        for (v, want) in [
            (at(Active, 1, 9), Some((Cmd::Pause, "pause"))),
            (at(Queued, 1, 9), Some((Cmd::Resume, "start now"))),
            (at(Paused, 1, 9), Some((Cmd::Resume, "resume"))),
            (at(Failed, 0, 9), Some((Cmd::Retry, "try again"))),
            (at(Failed, 4, 9), Some((Cmd::Resume, "try again"))),
            (at(Failed, 9, 9), Some((Cmd::Retry, "try again"))),
            (JobView { retry_in: 5, ..at(Failed, 0, 9) }, Some((Cmd::Retry, "try now"))),
            (at(Seeding, 9, 9), Some((Cmd::Cancel, "stop uploading"))),
            (at(Canceled, 0, 9), Some((Cmd::Retry, "download again"))),
            (at(Completed, 9, 9), None),
        ] {
            assert_eq!(step(&v), want);
        }
    }

    #[test]
    fn times_read_as_anyone_would_say_them() {
        let now = Local.with_ymd_and_hms(2026, 12, 27, 14, 2, 0).unwrap();
        for (then, want) in [
            ((2026, 12, 27, 14, 1), "just now"),
            ((2026, 12, 27, 13, 40), "22 min ago"),
            ((2026, 12, 27, 9, 0), "5 h ago"),
            ((2026, 12, 26, 9, 0), "yesterday"),
            ((2026, 12, 23, 9, 0), "4 days ago"),
            ((2026, 12, 1, 9, 0), "1 Dec"),
            ((2025, 12, 1, 9, 0), "1 Dec 2025"),
        ] {
            let (y, m, d, h, min) = then;
            assert_eq!(ago(Local.with_ymd_and_hms(y, m, d, h, min, 0).unwrap(), now), want);
        }
    }
}
