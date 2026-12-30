//! What downloads wait for besides a free place: Wi-Fi, a time of their
//! own, or the hours that all of them are kept to.

use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use chrono::{DateTime, Days, Local, NaiveDate, TimeZone, Timelike};

use super::{Daemon, queue::UNPACKING};
use crate::store::{Job, JobStatus, Settings};

/// How often what waits for a time is looked at. The clock can be set, and
/// a computer can sleep for longer than it was told to.
const LOOK: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Hold {
    Wifi,
    Until(DateTime<Local>),
    /// Its site took godl for a bot: until then, or until one that's being
    /// tried has shown whether it still does.
    Bot(Option<DateTime<Local>>),
    /// The drive it's saved on isn't there.
    Drive,
    /// For the sake of its site: a break before the next video, for so many
    /// milliseconds,
    Break(i64),
    /// until others from there are done,
    Turn,
    /// or as there were enough for an hour.
    Hourly(DateTime<Local>),
}

impl Hold {
    /// As in [`super::JobView::due`].
    pub fn due(self) -> i64 {
        match self {
            Self::Wifi => -1,
            Self::Drive => -2,
            Self::Until(t) | Self::Bot(Some(t)) | Self::Hourly(t) => t.timestamp(),
            // So soon that a phone had better stay awake.
            Self::Bot(None) | Self::Break(_) | Self::Turn => 0,
        }
    }

    /// "waiting for Wi-Fi", "starts at 11:00 PM", "Next try at 6:40 PM".
    pub fn words(self, now: DateTime<Local>) -> String {
        let (what, t) = match self {
            Self::Wifi => return "waiting for Wi-Fi".into(),
            Self::Drive => return "waiting for its drive".into(),
            Self::Bot(None) => return "Trying one first".into(),
            Self::Bot(Some(t)) => ("Next try", t),
            Self::Until(t) => ("starts", t),
            Self::Break(_) | Self::Turn => return "waiting for others".into(),
            Self::Hourly(t) => ("Goes on", t),
        };
        let time = t.format("%-I:%M %p");
        match t.date_naive().signed_duration_since(now.date_naive()).num_days() {
            ..=0 => format!("{what} at {time}"),
            1 => format!("{what} tomorrow at {time}"),
            2..=6 => format!("{what} {} at {time}", t.format("%A")),
            _ => format!("{what} on {} at {time}", t.format("%-d %B")),
        }
    }
}

/// Whether minute `m` of a day is in the hours from one to another, which may
/// go past midnight.
fn within(from: i64, to: i64, m: i64) -> bool {
    if from <= to { (from..to).contains(&m) } else { m >= from || m < to }
}

fn at(day: NaiveDate, minute: i64) -> Option<DateTime<Local>> {
    let time = day.and_hms_opt((minute / 60) as u32, (minute % 60) as u32, 0)?;
    // An hour that's left out in spring is over once the next begins.
    Local.from_local_datetime(&time).earliest().or_else(|| Local.from_local_datetime(&(time + chrono::Duration::hours(1))).earliest())
}

/// When the hours next begin.
fn opening(s: &Settings, now: DateTime<Local>) -> Option<DateTime<Local>> {
    let days = (0..3).filter_map(|n| now.date_naive().checked_add_days(Days::new(n)));
    days.filter_map(|d| at(d, s.hours_from)).find(|t| *t > now)
}

/// What a job has to wait for, if anything.
pub(super) fn hold(j: &Job, s: &Settings, metered: bool, now: DateTime<Local>) -> Option<Hold> {
    let o = &j.options;
    if o.now {
        return None;
    }
    if o.start_at > now.timestamp() {
        return Local.timestamp_opt(o.start_at, 0).single().map(Hold::Until);
    }
    let minute = i64::from(now.hour() * 60 + now.minute());
    // One with a time of its own goes by that.
    if s.hours_on && o.start_at == 0 && !within(s.hours_from, s.hours_to, minute) {
        return opening(s, now).map(Hold::Until);
    }
    (metered && (s.wifi_only || o.wifi)).then_some(Hold::Wifi)
}

impl Daemon {
    pub(super) fn held(&self, j: &Job) -> Option<Hold> {
        self.held_here(j).or_else(|| self.held_by_site(j)).or_else(|| self.held_by_pace(j))
    }

    /// By what's set here, which one that's running has to keep to as well.
    fn held_here(&self, j: &Job) -> Option<Hold> {
        // Not even one that's to start now can do without.
        if self.drive_awaited(&j.id).is_some() {
            return Some(Hold::Drive);
        }
        hold(j, &self.settings.read().unwrap(), self.metered.load(Ordering::Relaxed), Local::now())
    }

    /// Told by a phone, whenever its network changes: whether it's one that
    /// costs, as mobile data does.
    pub fn network(&self, metered: bool) {
        self.metered.store(metered, Ordering::Relaxed);
        self.look_again.notify_one();
    }

    /// Looks at what waits, now. A phone that was asleep is woken for that.
    pub fn look_at_held(&self) {
        self.look_again.notify_one();
    }

    /// Starts what's due and stops what no longer may go on, for as long as
    /// the daemon runs.
    pub(super) async fn keep_hours(self: Arc<Self>) {
        loop {
            let again = self.mind_held().await;
            tokio::select! {
                _ = self.look_again.notified() => {}
                _ = tokio::time::sleep([self.wary.next(), self.pace.next()].into_iter().flatten().fold(LOOK, Duration::min)), if again => {}
                _ = self.stop.cancelled() => return,
            }
        }
    }

    /// Does that once, and says whether time alone can change anything.
    pub(super) async fn mind_held(self: &Arc<Self>) -> bool {
        let settings = self.settings();
        let running: Vec<_> = self.running.lock().unwrap().iter().map(|(id, rt)| (id.clone(), rt.clone())).collect();
        for (id, rt) in &running {
            // By then it's all here.
            if !rt.live.lock().unwrap().phase.starts_with(UNPACKING) && self.store.job(id).is_ok_and(|j| self.held_here(&j).is_some()) {
                rt.put_back();
            }
        }
        let could_go = self.mind_drives(&running);
        self.look_for_drives();
        if settings.wifi_only && self.metered.load(Ordering::Relaxed) {
            let seeding: Vec<_> = self.seeding.lock().unwrap().keys().cloned().collect();
            for id in seeding {
                self.stop_seeding(&id).await;
            }
        }
        self.fill();
        let by_time = |h| matches!(h, Hold::Until(_) | Hold::Bot(Some(_)) | Hold::Break(_) | Hold::Hourly(_));
        let waits = self.store.queued_jobs().is_ok_and(|q| q.iter().any(|j| self.held(j).is_some_and(by_time)));
        waits || could_go || self.waits_for_drive() || self.some_again() || (settings.hours_on && !self.running.lock().unwrap().is_empty())
    }

    /// What [`super::JobView`] says of a job that waits.
    pub(super) fn why_waiting(&self, j: &Job) -> Option<(i64, String)> {
        let held = self.held(j).filter(|_| j.status == JobStatus::Queued)?;
        let now = Local::now();
        Some(match held {
            Hold::Drive => (held.due(), self.drive_awaited(&j.id).map_or_else(|| held.words(now), |d| format!("waiting for {}", d.0))),
            Hold::Bot(until) => (held.due(), super::wary::waiting(&j.source, until, now)),
            Hold::Break(_) | Hold::Turn | Hold::Hourly(_) => {
                (held.due(), super::pace::waiting(&j.source, held, &self.settings.read().unwrap(), now))
            }
            _ => (held.due(), held.words(now)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::JobType;

    fn time(day: u32, h: u32, m: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 6, day, h, m, 0).unwrap()
    }

    #[test]
    fn what_a_download_waits_for() {
        let mut j = Job::new("a".into(), JobType::Url, "s".into(), "o".into());
        let free = Settings::default();
        let nights = Settings { hours_on: true, hours_from: 23 * 60, hours_to: 7 * 60, ..Default::default() };
        let wifi = Settings { wifi_only: true, ..Default::default() };
        let (noon, night) = (time(3, 12, 0), time(3, 23, 30));

        assert_eq!(hold(&j, &free, true, noon), None);
        assert_eq!(hold(&j, &wifi, false, noon), None);
        assert_eq!(hold(&j, &wifi, true, noon), Some(Hold::Wifi));
        assert_eq!(hold(&j, &nights, false, noon), Some(Hold::Until(time(3, 23, 0))));
        assert_eq!([night, time(4, 0, 0), time(4, 6, 59)].map(|t| hold(&j, &nights, false, t)), [None; 3]);
        assert_eq!(hold(&j, &nights, false, time(4, 7, 0)), Some(Hold::Until(time(4, 23, 0))));
        let days = Settings { hours_from: 8 * 60, hours_to: 20 * 60, ..nights.clone() };
        assert_eq!(hold(&j, &days, false, noon), None);
        assert_eq!(hold(&j, &days, false, night), Some(Hold::Until(time(4, 8, 0))));

        // Its own time goes before the hours, but isn't Wi-Fi.
        j.options.start_at = time(3, 15, 0).timestamp();
        assert_eq!(hold(&j, &nights, false, noon), Some(Hold::Until(time(3, 15, 0))));
        assert_eq!(hold(&j, &nights, false, time(3, 15, 0)), None);
        assert_eq!(hold(&j, &wifi, true, time(3, 15, 0)), Some(Hold::Wifi));
        j.options.start_at = 0;
        j.options.wifi = true;
        assert_eq!(hold(&j, &free, true, noon), Some(Hold::Wifi));
        j.options.now = true;
        assert_eq!(hold(&j, &Settings { wifi_only: true, ..nights }, true, noon), None);
    }

    #[test]
    fn says_when() {
        let now = time(3, 12, 0); // a Wednesday
        let words = |t| Hold::Until(t).words(now);
        assert_eq!(words(time(3, 23, 0)), "starts at 11:00 PM");
        assert_eq!(words(time(4, 0, 5)), "starts tomorrow at 12:05 AM");
        assert_eq!(words(time(6, 7, 30)), "starts Saturday at 7:30 AM");
        assert_eq!(words(time(20, 7, 0)), "starts on 20 June at 7:00 AM");
        assert_eq!((Hold::Wifi.words(now).as_str(), Hold::Wifi.due()), ("waiting for Wi-Fi", -1));
    }
}
