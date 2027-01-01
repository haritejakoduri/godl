//! What the messages of the Android app say: the one that's there for as
//! long as there's something to do, and one for each download that ends.

use std::path::PathBuf;

use serde::Serialize;

use crate::{
    cast::{Phase, Showed},
    daemon::protocol::{Cmd, JobView},
    format,
    kinds::is_media,
    paths,
    store::{Job, JobStatus},
    summary::{self, Summary},
};

/// A folder others can open, and the address it has for them.
#[derive(Clone, Debug)]
pub struct Shared {
    pub folder: String,
    pub address: String,
}

/// The message that stays.
#[derive(Debug, PartialEq, Serialize)]
pub struct Status {
    /// How many things there are to keep the app going for.
    pub busy: usize,
    pub title: String,
    pub text: String,
    /// Whether anything is downloading right now, and how much of it is
    /// here in thousandths, or -1 if that's not known.
    pub moving: bool,
    pub part: i64,
    pub can_pause: bool,
    pub can_resume: bool,
    pub sharing: bool,
    /// What's tried again next, if there's nothing else to do.
    pub again: Option<String>,
    /// If all there is waits, when the first of it is due, in Unix time, or
    /// -1 once there's Wi-Fi. Until then the phone may sleep. Otherwise 0.
    pub waits: i64,
}

pub fn status(jobs: &[JobView], shared: Option<&Shared>) -> Status {
    let s = Summary::of(jobs);
    let going = s.active + s.queued + s.seeding;
    let mut failed: Vec<_> = jobs.iter().filter(|j| j.retry_in > 0).collect();
    failed.sort_by_key(|j| j.retry_in);
    let next = failed.first().filter(|_| going == 0);
    let idle = going == s.queued && failed.is_empty() && shared.is_none();
    let queued = || jobs.iter().filter(|j| j.job.status == JobStatus::Queued);
    // The earliest, and one that waits for Wi-Fi after all that have a time.
    let first = queued().min_by_key(|j| if j.due < 0 { i64::MAX } else { j.due }).filter(|j| idle && j.due != 0);

    let (title, text) = if let Some(next) = next {
        let (name, more) = (next.job.name(), failed.len() - 1);
        (format!("Trying again in {}", wait(next.retry_in)), if more > 0 { format!("{name} and {more} more") } else { name })
    } else if let Some(f) = shared.filter(|_| going == 0) {
        (format!("Sharing {}", f.folder), f.address.clone())
    } else if let Some(j) = first {
        (s.headline(), capital(&j.phase))
    } else if going == 0 && s.paused > 0 {
        (s.headline(), if s.paused > 1 { format!("{} downloads", s.paused) } else { "1 download".into() })
    } else {
        let speed = if s.active > 0 { s.speed_bps } else { jobs.iter().map(|j| j.upload_bps).sum() };
        let speed = (speed > 0.0).then(|| format::speed(speed));
        let folder = shared.map(|f| format!("Sharing {}", f.folder));
        (s.headline(), speed.into_iter().chain(folder).collect::<Vec<_>>().join(" · "))
    };
    Status {
        busy: going + failed.len() + shared.iter().count(),
        title,
        text,
        moving: s.active > 0,
        part: if s.total > 0 { s.done * 1000 / s.total } else { -1 },
        can_pause: s.active + s.queued + failed.len() > 0,
        can_resume: s.paused > 0,
        sharing: shared.is_some(),
        again: next.map(|j| j.job.id.clone()),
        waits: first.map_or(0, |j| j.due.max(-1)),
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

impl Status {
    /// With what's playing on the TV, which the phone hands over.
    pub fn with_tv(mut self, on: Option<Showed>) -> Self {
        let Some(s) = on.filter(|s| s.phase != Phase::Failed) else { return self };
        let tv = format!("On {}", s.tv.name);
        if self.busy == 0 {
            (self.title, self.text) = (tv, s.title);
        } else {
            self.text = [self.text, tv].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        }
        self.busy += 1;
        self.waits = 0;
        self
    }
}

/// As the page says it of one in its list.
fn wait(seconds: u64) -> String {
    if seconds < 100 { format!("{seconds} s") } else { format!("{} min", (seconds + 30) / 60) }
}

/// A download that's come to an end, whether it's here or not.
#[derive(Debug, Serialize)]
pub struct Ended {
    pub id: String,
    pub failed: bool,
    pub title: String,
    pub text: String,
    /// Whether the user wants to be told.
    pub tell: bool,
    /// All it made: the gallery only knows of files it's told about.
    pub files: Vec<String>,
    /// The one to open, which has a picture if any has.
    pub main: String,
    /// Whether that's something to watch or listen to.
    pub plays: bool,
    /// It's not a download but new videos that are only listed.
    pub listed: bool,
}

/// `files` are those it made, with their sizes.
pub fn ended(job: &Job, files: &[(PathBuf, i64)], tell: bool) -> Ended {
    let failed = job.status == JobStatus::Failed;
    let (title, text) = if failed { summary::isnt_here(job) } else { summary::is_here(job) };
    let files: Vec<_> = files.iter().map(|(p, size)| (paths::to_string(p), *size)).collect();
    let main = files.iter().max_by_key(|(p, size)| (is_media(p), *size)).map(|(p, _)| p.clone()).unwrap_or_default();
    Ended {
        id: job.id.clone(),
        failed,
        title,
        text,
        tell,
        plays: is_media(&main),
        listed: false,
        main,
        files: files.into_iter().map(|(p, _)| p).collect(),
    }
}

/// New videos of a channel that aren't downloaded by themselves.
pub fn listed(id: &str, title: String, text: String) -> Ended {
    let main = String::new();
    Ended { id: format!("follow-{id}"), failed: false, title, text, tell: true, files: vec![], main, plays: false, listed: true }
}

/// What "Try again" is for one that failed: it goes on if part of it is
/// here, as on the page.
pub fn again(job: &Job) -> Cmd {
    let part = job.bytes_done > 0 && !(job.bytes_total > 0 && job.bytes_done >= job.bytes_total);
    if part { Cmd::Resume } else { Cmd::Retry }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::JobType;

    #[test]
    fn what_is_on_the_tv_keeps_the_app_going() {
        let on = |phase| Some(Showed::made_up("Bedroom TV", "Dawn.mkv", phase));
        let idle = status(&[], None).with_tv(on(Phase::Paused));
        assert_eq!((idle.busy, idle.title.as_str(), idle.text.as_str()), (1, "On Bedroom TV", "Dawn.mkv"));
        let both = status(&[view("a.iso", JobStatus::Queued, 0)], None).with_tv(on(Phase::Playing));
        assert_eq!((both.busy, both.text.as_str()), (2, "On Bedroom TV"));
        assert_eq!(both.waits, 0, "nor may the phone sleep");
        assert_eq!(status(&[], None).with_tv(on(Phase::Failed)).busy, 0);
    }

    fn job(name: &str, status: JobStatus) -> Job {
        let mut j = Job::new(name.into(), JobType::Url, format!("https://a.example/{name}"), format!("/x/Films/{name}"));
        j.status = status;
        j
    }

    fn view(name: &str, status: JobStatus, retry_in: u64) -> JobView {
        JobView {
            job: job(name, status),
            speed_bps: 0.0,
            eta_seconds: -1,
            upload_bps: 0.0,
            ratio: 0.0,
            phase: String::new(),
            retry_in,
            due: 0,
            sending: None,
        }
    }

    #[test]
    fn the_message_that_stays() {
        use JobStatus::*;
        let mut on = view("a.iso", Active, 0);
        (on.speed_bps, on.eta_seconds, on.job.bytes_done, on.job.bytes_total) = (3.0 * 1048576.0, 90, 25, 100);
        let mut up = view("b.iso", Seeding, 0);
        up.upload_bps = 1024.0;
        let (waits, stopped, tries, later) =
            (view("c.iso", Queued, 0), view("d.iso", Paused, 0), view("e.iso", Failed, 40), view("f.iso", Failed, 240));
        let films = Shared { folder: "Films".into(), address: "192.168.1.20:8080".into() };
        let says = |jobs: &[&JobView], shared: Option<&Shared>| {
            let s = status(&jobs.iter().map(|j| (*j).clone()).collect::<Vec<_>>(), shared);
            let buttons = [(s.can_pause, "pause"), (s.can_resume, "resume"), (s.sharing, "stop sharing"), (s.again.is_some(), "now")];
            let buttons: Vec<_> = buttons.iter().filter(|b| b.0).map(|b| b.1).collect();
            format!("{} | {} | {} | {}", s.busy, s.title, s.text, buttons.join(", "))
        };
        assert_eq!(says(&[&on, &waits, &stopped], None), "2 | 1 on the way, 1 waiting · 90 s left | 3.0 MiB/s | pause, resume");
        assert_eq!(says(&[&on, &tries], Some(&films)), "3 | 1 on the way · 90 s left | 3.0 MiB/s · Sharing Films | pause, stop sharing");
        assert_eq!(says(&[&up, &stopped], None), "1 | 1 uploading | 1.0 KiB/s | resume");
        // Nothing would try again if the phone went to sleep.
        assert_eq!(says(&[&later, &tries], None), "2 | Trying again in 40 s | e.iso and 1 more | pause, now");
        assert_eq!(says(&[&later], Some(&films)), "2 | Trying again in 4 min | f.iso | pause, stop sharing, now");
        assert_eq!(says(&[&stopped], Some(&films)), "1 | Sharing Films | 192.168.1.20:8080 | resume, stop sharing");
        assert_eq!(says(&[&stopped, &stopped], None), "0 | Everything is paused | 2 downloads | resume");
        assert_eq!(says(&[&view("g.iso", Completed, 0)], None), "0 | Nothing on the way |  | ");
        let s = status(&[on, waits], None);
        assert_eq!((s.moving, s.part), (true, 250));
        assert_eq!(status(&[stopped], None).part, -1);

        // The phone may sleep if all that's left waits for its time.
        let held = |due, why: &str| JobView { due, phase: why.into(), ..view("h.iso", Queued, 0) };
        let (wifi, night) = (held(-1, "waiting for Wi-Fi"), held(500, "starts at 11:00 PM"));
        assert_eq!(says(&[&wifi], None), "1 | 1 waiting | Waiting for Wi-Fi | pause");
        assert_eq!(says(&[&wifi, &night], None), "2 | 2 waiting | Starts at 11:00 PM | pause");
        let waits = |jobs: &[&JobView], shared| status(&jobs.iter().map(|j| (*j).clone()).collect::<Vec<_>>(), shared).waits;
        assert_eq!((waits(&[&wifi], None), waits(&[&wifi, &night], None)), (-1, 500));
        assert_eq!((waits(&[&wifi, &tries], None), waits(&[&up, &night], None), waits(&[&night], Some(&films))), (0, 0, 0));
        assert_eq!(waits(&[&night, &view("c.iso", Queued, 0)], None), 0, "one waits for a place alone");
    }

    #[test]
    fn one_that_is_here() {
        let mut j = job("Dawn.mkv", JobStatus::Completed);
        j.bytes_done = 8 << 30;
        let files = [("/x/Films/Dawn/notes.pdf", 900), ("/x/Films/Dawn/Dawn.mkv", 800), ("/x/Films/Dawn/b.mp3", 7)];
        let e = ended(&j, &files.map(|(p, size)| (p.into(), size)), true);
        assert_eq!((e.title.as_str(), e.text.as_str(), e.failed, e.plays), ("Dawn.mkv is here", "8.0 GiB, in Films", false, true));
        assert_eq!((e.main.as_str(), e.files.len()), ("/x/Films/Dawn/Dawn.mkv", 3), "something to watch, not the largest");
        let e = ended(&j, &[("/x/a.zip".into(), 1), ("/x/b.zip".into(), 2)], true);
        assert_eq!((e.main.as_str(), e.plays), ("/x/b.zip", false));
    }

    #[test]
    fn one_that_is_not() {
        let mut j = job("Dawn.mkv", JobStatus::Failed);
        j.error_msg = "no route to host (auto-retry 3/3 in 5m)".into();
        let e = ended(&j, &[], true);
        assert!(e.failed && e.files.is_empty() && !e.plays, "{e:?}");
        assert_eq!((e.title.as_str(), e.text.as_str()), ("Dawn.mkv didn’t arrive", "No route to host"));
    }

    #[test]
    fn trying_again_goes_on_from_where_it_was() {
        for (done, total, cmd) in [(0, 100, Cmd::Retry), (5, 100, Cmd::Resume), (5, -1, Cmd::Resume), (100, 100, Cmd::Retry)] {
            let mut j = job("a", JobStatus::Failed);
            (j.bytes_done, j.bytes_total) = (done, total);
            assert_eq!(format!("{:?}", again(&j)), format!("{cmd:?}"), "{done} of {total}");
        }
    }
}
