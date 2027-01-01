//! Goes easy on video sites, so that they don't take godl for a bot in the
//! first place: a few videos at once from each, a short break before the
//! next, and no more than so many in an hour.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Mutex,
    time::Duration,
};

use chrono::{DateTime, Local, TimeZone};
use rand::Rng;

use super::{Daemon, hold::Hold};
use crate::{
    refusal, social,
    store::{Job, JobType, Settings},
};

/// Where it's kept what was asked for in the last hour, as a phone ends godl
/// whenever it likes.
const KEY: &str = "videos_this_hour";
const HOUR: i64 = 3600 * 1000;

/// In Unix milliseconds, oldest first.
type Begun = BTreeMap<String, Vec<i64>>;

#[derive(Default)]
struct Site {
    /// Those that are being downloaded from it, and whether each is a list.
    going: HashMap<String, bool>,
    /// The next isn't begun before then, in Unix milliseconds.
    next: i64,
    begun: Vec<i64>,
}

#[derive(Default)]
pub(super) struct Pace {
    sites: Mutex<HashMap<String, Site>>,
}

fn now() -> i64 {
    Local::now().timestamp_millis()
}

fn site_of(j: &Job) -> Option<String> {
    refusal::host(&j.source).filter(|_| j.kind == JobType::Social)
}

/// Whether yt-dlp fetches one video after another for it.
pub(super) fn is_list(j: &Job) -> bool {
    j.is_list()
}

/// Between half as long and half as long again: a bot is more exact.
fn around(ms: i64) -> i64 {
    rand::rng().random_range(ms / 2..=ms / 2 * 3)
}

impl Site {
    fn hold(&self, s: &Settings, list: bool, now: i64) -> Option<Hold> {
        // yt-dlp goes through a list by itself, and two would be twice as fast.
        if self.going.len() as i64 >= s.site_at_once || (list && self.going.values().any(|l| *l)) {
            return Some(Hold::Turn);
        }
        let hour: Vec<_> = self.begun.iter().filter(|t| (now - HOUR + 1..=now).contains(*t)).collect();
        if s.site_hourly > 0 && hour.len() as i64 >= s.site_hourly {
            let frees = hour[hour.len() - s.site_hourly as usize] + HOUR;
            return Local.timestamp_millis_opt(frees).single().map(Hold::Hourly);
        }
        // Unless the clock was set back, or the break made shorter.
        let left = self.next - now;
        (left > 0 && left <= s.site_gap * 1500).then_some(Hold::Break(left))
    }
}

impl Pace {
    pub fn load(saved: &str) -> Self {
        let begun: Begun = serde_json::from_str(saved).unwrap_or_default();
        let sites = begun.into_iter().map(|(site, begun)| (site, Site { begun, ..Default::default() }));
        Self { sites: Mutex::new(sites.collect()) }
    }

    fn hold(&self, j: &Job, s: &Settings) -> Option<Hold> {
        if !s.site_gentle || j.options.now {
            return None;
        }
        let sites = self.sites.lock().unwrap();
        if sites.is_empty() {
            return None;
        }
        sites.get(&site_of(j)?)?.hold(s, is_list(j), now())
    }

    /// How long until the first break is over.
    pub fn next(&self) -> Option<Duration> {
        let now = now();
        let waits = self.sites.lock().unwrap().values().map(|s| s.next - now).filter(|ms| *ms > 0).min()?;
        Some(Duration::from_millis(waits as u64 + 1))
    }
}

impl Daemon {
    pub(super) fn load_pace(store: &crate::store::Store) -> Pace {
        Pace::load(&store.note(KEY).ok().flatten().unwrap_or_default())
    }

    /// Whether a video is to wait, so that its site isn't asked too much.
    pub(super) fn held_by_pace(&self, j: &Job) -> Option<Hold> {
        self.pace.hold(j, &self.settings.read().unwrap())
    }

    /// A job is being started.
    pub(super) fn video_begins(&self, j: &Job) {
        self.count_video(j, true);
    }

    /// yt-dlp goes on to the next of a list.
    pub(super) fn another_video(&self, j: &Job) {
        self.count_video(j, false);
    }

    fn count_video(&self, j: &Job, new: bool) {
        let Some(site) = site_of(j) else { return };
        let gap = self.settings.read().unwrap().site_gap * 1000;
        let (mut sites, now) = (self.pace.sites.lock().unwrap(), now());
        let s = sites.entry(site).or_default();
        if new {
            s.going.insert(j.id.clone(), is_list(j));
        }
        s.next = now + around(gap);
        s.begun.push(now);
        sites.values_mut().for_each(|s| s.begun.retain(|t| (now - HOUR + 1..=now).contains(t)));
        let begun: Begun = sites.iter().filter(|(_, s)| !s.begun.is_empty()).map(|(k, s)| (k.clone(), s.begun.clone())).collect();
        if let Err(e) = self.store.set_note(KEY, &serde_json::to_string(&begun).unwrap_or_default()) {
            crate::log!("noting how many videos there were: {e:#}");
        }
    }

    /// A job has come to an end, whichever.
    pub(super) fn video_ends(&self, j: &Job) {
        let Some(site) = site_of(j) else { return };
        let gap = self.settings.read().unwrap().site_gap * 1000;
        if let Some(s) = self.pace.sites.lock().unwrap().get_mut(&site)
            && s.going.remove(&j.id).is_some()
        {
            s.next = now() + around(gap);
        }
    }

    /// yt-dlp's arguments for taking a break before each video of a list.
    pub(super) fn breaks(&self, j: &Job) -> Vec<String> {
        let s = self.settings.read().unwrap();
        if !s.site_gentle || !is_list(j) {
            return vec![];
        }
        // It's let run, so its breaks are what keeps it to so many an hour.
        let hourly = if s.site_hourly > 0 { 3600.0 / s.site_hourly as f64 } else { 0.0 };
        let mut each = hourly.max(s.site_gap as f64);
        // Picture and sound are two downloads to it, with a break before each.
        if j.format != social::AUDIO {
            each /= 2.0;
        }
        if each == 0.0 {
            return vec![];
        }
        let (least, most) = if hourly > s.site_gap as f64 { (each, each * 1.25) } else { (each * 0.5, each * 1.5) };
        vec!["--sleep-interval".into(), format!("{least:.1}"), "--max-sleep-interval".into(), format!("{most:.1}")]
    }
}

/// What it says of one that waits: "next video in 10 s".
pub(super) fn waiting(link: &str, held: Hold, s: &Settings, now: DateTime<Local>) -> String {
    let site = refusal::called_at(link);
    match held {
        // By fives, so that whoever watches isn't told every second.
        Hold::Break(ms) => format!("next video in {} s", (ms.max(1) as u64).div_ceil(5000) * 5),
        Hold::Turn if s.site_at_once == 1 => format!("one at a time from {site}"),
        Hold::Turn => format!("waiting for others from {site}"),
        _ => format!("{} an hour from {site}. {}", s.site_hourly, held.words(now)),
    }
}

/// Whether yt-dlp says it goes on to another one of a list, or takes a break.
pub(super) fn next_of_list(line: &str) -> bool {
    line.strip_prefix("[download] Downloading item ").is_some_and(|n| !n.starts_with("1 "))
}

/// Which one it's at then, counted from 1.
pub(super) fn item_of_list(line: &str) -> Option<i64> {
    line.strip_prefix("[download] Downloading item ")?.split_once(' ')?.0.parse().ok()
}

pub(super) fn a_break(line: &str) -> bool {
    line.starts_with("[download] Sleeping ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gentle() -> Settings {
        Settings { site_at_once: 2, site_gap: 10, site_hourly: 3, ..Default::default() }
    }

    #[test]
    fn what_a_site_is_asked_at_once_and_in_an_hour() {
        let (s, now) = (gentle(), now());
        let mut site = Site::default();
        assert_eq!(site.hold(&s, true, now), None);
        site.going.insert("a".into(), true);
        assert_eq!((site.hold(&s, false, now), site.hold(&s, true, now)), (None, Some(Hold::Turn)), "one list");
        site.going.insert("b".into(), false);
        assert_eq!(site.hold(&s, false, now), Some(Hold::Turn));
        site.going.clear();

        site.next = now + 9000;
        assert_eq!(site.hold(&s, false, now), Some(Hold::Break(9000)));
        assert_eq!(site.hold(&s, false, now + 9000), None);
        assert_eq!(site.hold(&s, false, now - HOUR), None, "the clock was set back");

        site.next = 0;
        site.begun = vec![now - HOUR, now - 3000, now - 2000, now - 1000];
        let Some(Hold::Hourly(t)) = site.hold(&s, false, now) else { panic!() };
        assert_eq!(t.timestamp_millis(), now - 3000 + HOUR);
        assert_eq!(site.hold(&s, false, now - 3000 + HOUR), None);
        assert_eq!(site.hold(&Settings { site_hourly: 0, ..s }, false, now), None);
    }

    #[test]
    fn says_what_a_video_waits_for() {
        let now = Local.with_ymd_and_hms(2026, 6, 3, 18, 0, 0).unwrap();
        let says = |h, s: &Settings| waiting("https://youtu.be/a", h, s, now);
        assert_eq!(says(Hold::Break(8200), &gentle()), "next video in 10 s");
        assert_eq!(says(Hold::Turn, &gentle()), "waiting for others from YouTube");
        assert_eq!(says(Hold::Turn, &Settings { site_at_once: 1, ..gentle() }), "one at a time from YouTube");
        assert_eq!(says(Hold::Hourly(now + chrono::Duration::minutes(20)), &gentle()), "3 an hour from YouTube. Goes on at 6:20 PM");
    }

    #[test]
    fn a_break_is_never_the_same() {
        let all: std::collections::HashSet<_> = (0..200).map(|_| around(10_000)).collect();
        assert!(all.len() > 50 && all.iter().all(|ms| (5000..=15_000).contains(ms)));
        assert_eq!(around(0), 0);
    }

    #[test]
    fn reads_how_far_yt_dlp_is_in_a_list() {
        assert!(next_of_list("[download] Downloading item 2 of 40") && next_of_list("[download] Downloading item 12 of 40"));
        assert!(!next_of_list("[download] Downloading item 1 of 40") && !next_of_list("[download] Destination: item 2"));
        assert!(a_break("[download] Sleeping 7.31 seconds ..."));
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn videos_are_fetched_a_few_at_a_time() {
        use std::{fs, os::unix::fs::PermissionsExt, sync::Arc, time::Instant};

        use super::super::{Cmd, Request, tests::rig};
        use crate::store::JobStatus::*;
        let rig = rig().await;
        let exe = rig.dir.path().join("yt-dlp");
        let site = r#"#!/bin/sh
dir=${0%/*}
for link; do :; done
echo "$*" >>"$dir/asked"
while [ -e "$dir/slow" ]; do sleep 0.02; done
echo x >"$dir/out/${link##*/}"
echo "GODLFILE MoveFiles $dir/out/${link##*/}"
"#;
        fs::write(&exe, site).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        rig.follower.exe.set(exe).unwrap();
        let slow = rig.dir.path().join("slow");
        fs::write(&slow, "").unwrap();
        rig.set(|s| (s.site_gentle, s.site_at_once, s.site_gap, s.site_hourly) = (true, 2, 0, 5));
        tokio::spawn(Arc::clone(&rig).keep_hours());
        let out = rig.dir.path().join("out");
        let add = async |link: &str| rig.add(Cmd::AddSocial, link, &out, |_| {}).await;
        let is = |id: &str| rig.store.job(id).unwrap().status;
        let mut ids = vec![];
        for n in 1..=5 {
            ids.push(add(&format!("https://youtube.com/{n}")).await);
        }
        let other = add("https://vimeo.com/9").await;
        for id in [&ids[0], &ids[1], &other] {
            rig.until(id, "started", |v| v.job.status == Active).await;
        }
        let v = rig.view(rig.store.job(&ids[2]).unwrap());
        assert_eq!((v.job.status, v.due, v.phase.as_str()), (Queued, 0, "waiting for others from YouTube"));
        // By hand, one more.
        assert!(rig.handle(Request::job(Cmd::Resume, &ids[4])).await.ok);
        rig.until(&ids[4], "started", |v| v.job.status == Active).await;
        assert_eq!((is(&ids[2]), is(&ids[3])), (Queued, Queued));

        // A break, and then the others. Five are enough for an hour.
        rig.set(|s| s.site_gap = 1);
        let start = Instant::now();
        fs::remove_file(&slow).unwrap();
        for id in &ids {
            rig.until(id, "came", |v| v.job.status == Completed).await;
        }
        assert!(start.elapsed() >= Duration::from_millis(1000), "{:?}", start.elapsed());
        let sixth = add("https://youtu.be/6").await;
        let v = rig.until(&sixth, "waited", |v| v.due > 0).await;
        assert!(v.phase.starts_with("5 an hour from YouTube. Goes on "), "{v:?}");
        assert!((3500..=3601).contains(&(v.due - Local::now().timestamp())));
        // It's still so after a restart, but not once there's no limit.
        let again = Daemon::load_pace(&rig.store);
        assert!(matches!(again.hold(&v.job, &rig.settings()), Some(Hold::Hourly(_))));
        rig.apply_settings(Settings { site_hourly: 0, ..rig.settings() }).await.unwrap();
        rig.until(&sixth, "came", |v| v.job.status == Completed).await;
        assert!(rig.apply_settings(Settings { site_at_once: 0, ..rig.settings() }).await.is_err());

        // A list has its breaks inside.
        rig.set(|s| (s.site_gap, s.site_hourly) = (0, 100));
        let list = add("https://youtube.com/playlist?list=7").await;
        rig.until(&list, "came", |v| v.job.status == Completed).await;
        let asked = fs::read_to_string(rig.dir.path().join("asked")).unwrap();
        let slept: Vec<_> = asked.lines().filter(|l| l.contains("--sleep-interval")).collect();
        assert!(slept.len() == 1 && slept[0].contains("--sleep-interval 18.0 --max-sleep-interval 22.5"), "{asked}");
    }
}
