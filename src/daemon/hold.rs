//! What downloads wait for besides a free place: Wi-Fi, a time of their
//! own, or the hours that all of them are kept to.

use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, TimeZone};

use super::{Daemon, queue::UNPACKING};
use crate::{
    format, limiter,
    store::{Job, JobStatus, Settings},
};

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
    /// There's too little room for it, by so many bytes.
    Room(i64),
    /// All is to go through a proxy, and torrents can't through that one.
    Proxy,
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
            Self::Room(_) => -3,
            Self::Proxy => -4,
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
            Self::Room(n) => return format!("waits for {} of room", format::bytes(n)),
            Self::Proxy => return "waits: torrents only go through a SOCKS5 proxy".into(),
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

pub(super) fn at(day: NaiveDate, minute: i64) -> Option<DateTime<Local>> {
    let time = day.and_hms_opt((minute / 60) as u32, (minute % 60) as u32, 0)?;
    // An hour that's left out in spring is over once the next begins.
    Local.from_local_datetime(&time).earliest().or_else(|| Local.from_local_datetime(&(time + chrono::Duration::hours(1))).earliest())
}

/// Hours from one minute of the day to another, on some days of the week.
/// They may go past midnight, and belong to the day they begin on.
struct Hours {
    from: i64,
    to: i64,
    /// A bit for each day, Monday's being 1.
    days: i64,
}

impl Hours {
    /// To download in, if they're kept to.
    fn open(s: &Settings) -> Option<Self> {
        s.hours_on.then_some(Self { from: s.hours_from, to: s.hours_to, days: s.hours_days })
    }

    /// To go slower in, if that's wanted.
    fn slow(s: &Settings) -> Option<Self> {
        s.slow_on.then_some(Self { from: s.slow_from, to: s.slow_to, days: s.slow_days })
    }

    /// When they begin and end, from yesterday's to those in a week.
    fn times(&self, now: DateTime<Local>) -> impl Iterator<Item = (DateTime<Local>, DateTime<Local>)> {
        let days = (0..9).filter_map(move |n| now.date_naive().pred_opt()?.checked_add_days(Days::new(n)));
        days.filter(|d| self.days >> d.weekday().num_days_from_monday() & 1 == 1).filter_map(|d| {
            let end = if self.from < self.to { d } else { d.succ_opt()? };
            Some((at(d, self.from)?, at(end, self.to)?))
        })
    }

    fn include(&self, now: DateTime<Local>) -> bool {
        self.times(now).any(|(from, to)| from <= now && now < to)
    }

    fn next_begin(&self, now: DateTime<Local>) -> Option<DateTime<Local>> {
        self.times(now).map(|(from, _)| from).find(|t| *t > now)
    }

    /// The next time they begin or end.
    fn next_change(&self, now: DateTime<Local>) -> Option<DateTime<Local>> {
        self.times(now).flat_map(|(from, to)| [from, to]).filter(|t| *t > now).min()
    }
}

/// How fast everything together may go at that time, 0 being no limit.
pub(super) fn cap(s: &Settings, now: DateTime<Local>) -> i64 {
    let rate = |r: &str| limiter::parse_rate(r).unwrap_or(0);
    let slow = Hours::slow(s).filter(|h| h.include(now)).map_or(0, |_| rate(&s.slow_rate));
    super::run::lower_rate(rate(&s.global_rate_limit), slow)
}

/// How long until the hours to download in or the slower ones begin or end.
fn to_change(s: &Settings, now: DateTime<Local>) -> Option<Duration> {
    let next = [Hours::open(s), Hours::slow(s)].into_iter().flatten().filter_map(|h| h.next_change(now)).min()?;
    // Not a moment too soon.
    (next - now).to_std().ok().map(|d| d + Duration::from_millis(1))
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
    // A programme won't wait for anything.
    if o.channel != 0 {
        return None;
    }
    // One with a time of its own goes by that.
    if o.start_at == 0
        && let Some(h) = Hours::open(s).filter(|h| !h.include(now))
    {
        return h.next_begin(now).map(Hold::Until);
    }
    (metered && (s.wifi_only || o.wifi)).then_some(Hold::Wifi)
}

impl Daemon {
    pub(super) fn held(&self, j: &Job) -> Option<Hold> {
        self.held_here(j).or_else(|| self.held_by_site(j)).or_else(|| self.held_by_pace(j))
    }

    /// By what's set here, which one that's running has to keep to as well.
    fn held_here(&self, j: &Job) -> Option<Hold> {
        // Nothing of it comes here, so all it can have is a time of its own.
        if j.options.torbox_only {
            return hold(j, &Settings::default(), false, Local::now());
        }
        // Not even one that's to start now can do without.
        if self.drive_awaited(&j.id).is_some() {
            return Some(Hold::Drive);
        }
        if self.wants_socks(j) {
            return Some(Hold::Proxy);
        }
        if let Some(short) = self.short_of_room(j) {
            return Some(Hold::Room(short));
        }
        hold(j, &self.settings.read().unwrap(), self.metered.load(Ordering::Relaxed), Local::now())
    }

    /// Told by a phone, whenever its network changes: whether it's one that
    /// costs, as mobile data does.
    pub fn network(&self, metered: bool) {
        self.metered.store(metered, Ordering::Relaxed);
        self.telegram_again();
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
            let next = [self.wary.next(), self.pace.next(), to_change(&self.settings(), Local::now()), self.next_start()];
            tokio::select! {
                _ = self.look_again.notified() => {}
                _ = tokio::time::sleep(next.into_iter().flatten().fold(LOOK, Duration::min)), if again => {}
                _ = self.stop.cancelled() => return,
            }
        }
    }

    /// How long until the first one that's to start at a time of its own.
    fn next_start(&self) -> Option<Duration> {
        let now = Local::now();
        let starts = self.store.queued_jobs().ok()?.into_iter().map(|j| j.options.start_at).filter(|at| *at > now.timestamp());
        let left = starts.min()? * 1000 - now.timestamp_millis();
        // Not a hair too early, as that's another round.
        Some(Duration::from_millis(left.max(0) as u64 + 20))
    }

    /// Does that once, and says whether time alone can change anything.
    pub(super) async fn mind_held(self: &Arc<Self>) -> bool {
        let settings = self.settings();
        self.keep_pace(&settings);
        self.look_at_room();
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
        let by_time = |h| matches!(h, Hold::Until(_) | Hold::Bot(Some(_)) | Hold::Break(_) | Hold::Hourly(_) | Hold::Room(_));
        let waits = self.store.queued_jobs().is_ok_and(|q| q.iter().any(|j| self.held(j).is_some_and(by_time)));
        let busy = !self.running.lock().unwrap().is_empty();
        let slower = settings.slow_on && (busy || !self.seeding.lock().unwrap().is_empty());
        waits || could_go || self.waits_for_drive() || self.some_again() || slower || (busy && (settings.hours_on || settings.min_free > 0))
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
        assert_eq!(hold(&j, &days, false, time(3, 20, 0)), Some(Hold::Until(time(4, 8, 0))));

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

    /// The 5th is a Friday.
    #[test]
    fn only_on_some_days() {
        const FRI_SAT: i64 = 1 << 4 | 1 << 5;
        let j = Job::new("a".into(), JobType::Url, "s".into(), "o".into());
        let nights = Settings { hours_on: true, hours_from: 23 * 60, hours_to: 7 * 60, hours_days: FRI_SAT, ..Default::default() };
        let held = |t| hold(&j, &nights, false, t);
        assert_eq!(held(time(3, 23, 30)), Some(Hold::Until(time(5, 23, 0))));
        assert_eq!(held(time(5, 6, 0)), Some(Hold::Until(time(5, 23, 0))), "that's Thursday's night");
        assert_eq!([time(5, 23, 0), time(6, 6, 59), time(6, 23, 30), time(7, 6, 59)].map(held), [None; 4]);
        assert_eq!(held(time(6, 7, 0)), Some(Hold::Until(time(6, 23, 0))));
        assert_eq!(held(time(7, 7, 0)), Some(Hold::Until(time(12, 23, 0))), "a week away");
        let mondays = Settings { hours_from: 8 * 60, hours_to: 9 * 60, hours_days: 1, ..nights.clone() };
        assert_eq!(hold(&j, &mondays, false, time(1, 9, 0)), Some(Hold::Until(time(8, 8, 0))));
    }

    #[test]
    fn slower_at_times() {
        let day =
            Settings { slow_on: true, slow_rate: "2M".into(), slow_from: 9 * 60, slow_to: 18 * 60, slow_days: 31, ..Default::default() };
        let caps = |s: &Settings| [time(3, 8, 59), time(3, 9, 0), time(3, 17, 59), time(3, 18, 0), time(6, 12, 0)].map(|t| cap(s, t) >> 20);
        assert_eq!(caps(&day), [0, 2, 2, 0, 0]);
        assert_eq!(caps(&Settings { global_rate_limit: "5M".into(), ..day.clone() }), [5, 2, 2, 5, 5]);
        assert_eq!(caps(&Settings { global_rate_limit: "1M".into(), ..day.clone() }), [1; 5]);
        assert_eq!(caps(&Settings { slow_on: false, ..day.clone() }), [0; 5]);

        let ms = Duration::from_millis(1);
        assert_eq!(to_change(&day, time(3, 8, 59)), Some(Duration::from_secs(60) + ms));
        assert_eq!(to_change(&day, time(5, 18, 0)), Some(Duration::from_secs(63 * 3600) + ms), "until Monday");
        assert_eq!(to_change(&Settings::default(), time(3, 8, 0)), None);
    }

    /// Wherever this runs, a day may have 23 hours or 25.
    #[test]
    fn whatever_the_clocks_do() {
        let h = Hours { from: 90, to: 150, days: crate::store::EVERY_DAY };
        let mut t = Local.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        for _ in 0..365 {
            let begin = h.next_begin(t).unwrap();
            assert!(begin > t && h.include(begin) && !h.include(begin - chrono::Duration::seconds(1)), "{begin}");
            let end = h.next_change(begin).unwrap();
            assert!(!h.include(end) && h.include(end - chrono::Duration::seconds(1)) && end - begin <= chrono::Duration::hours(2), "{end}");
            t = end;
        }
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
        assert_eq!((Hold::Room(6872 << 20).words(now).as_str(), Hold::Room(1).due()), ("waits for 6.7 GiB of room", -3));
    }
}
