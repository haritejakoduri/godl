//! Movement between the daemon's snapshots: the water rolls while
//! something is on its way, and glides to where it's come to. Frames only
//! tick while something moves, so an idle dashboard costs nothing.

use std::{
    collections::HashMap,
    ops::Range,
    time::{Duration, Instant},
};

use super::paint::Wave;
use crate::{daemon::protocol::JobView, format, store::JobStatus, summary::Summary};

pub const FPS: u32 = 8;
/// How far the waves go in a second.
const ROLL: f64 = 26.0;
/// How long one that's just come in stands out.
pub const FLASH: Duration = Duration::from_millis(2600);
/// A number that changes more often can't be read.
const SPEED_EVERY: Duration = Duration::from_millis(900);

/// A value chasing its target. Critically damped: overshooting would
/// read as progress lost.
#[derive(Default)]
struct Spring {
    shown: f64,
    velocity: f64,
    target: f64,
}

impl Spring {
    fn settle(&mut self) {
        (self.shown, self.velocity) = (self.target, 0.0);
    }

    /// Moves one frame along, stopping close to the target.
    fn step(&mut self, speed: f64) {
        let dt = 1.0 / f64::from(FPS);
        let decay = (-speed * dt).exp();
        let off = self.shown - self.target;
        let pull = self.velocity + speed * off;
        self.shown = self.target + (off + pull * dt) * decay;
        self.velocity = (self.velocity - speed * pull * dt) * decay;
        if (self.shown - self.target).abs() < 0.001 {
            self.settle();
        }
    }

    fn moving(&self) -> bool {
        self.shown != self.target
    }
}

#[derive(Default)]
struct JobAnim {
    part: Spring,
    status: Option<JobStatus>,
    flash_until: Option<Instant>,
    /// The snapshot it was last in.
    seen: usize,
}

#[derive(Default)]
pub struct Anim {
    jobs: HashMap<String, JobAnim>,
    snapshots: usize,
    level: Spring,
    swell: Spring,
    /// The fastest it's been lately, which the water's height goes by.
    peak: f64,
    /// Bytes a second, as last said, and when.
    speed: f64,
    said: Option<Instant>,
    /// How far the waves have rolled.
    at: f64,
    /// Something is on its way, so they do.
    rolling: bool,
    ticking: bool,
    /// Values snap and nothing moves.
    pub off: bool,
}

impl Anim {
    pub fn new() -> Self {
        let set = |k| std::env::var(k).unwrap_or_default();
        let off = !matches!(set("GODL_NO_ANIMATION").as_str(), "" | "0") || set("TERM") == "dumb";
        let mut a = Self { at: 190.0, off, ..Default::default() };
        a.flow(0.0, false);
        a
    }

    /// Where the water should be at this speed.
    fn flow(&mut self, speed: f64, busy: bool) {
        self.peak = speed.max(self.peak * 0.98);
        let part = if speed > 0.0 { speed / (self.peak * 1.25) } else { 0.0 };
        self.level.target = 0.08 + 0.54 * part;
        self.swell.target = match (speed > 0.0, busy) {
            (true, _) => 1.0,
            (_, true) => 0.5,
            _ => 0.15,
        };
        if self.off || self.snapshots <= 1 {
            self.level.settle();
            self.swell.settle();
        }
    }

    /// Takes in a new snapshot.
    pub fn observe(&mut self, jobs: &[JobView], now: Instant) {
        self.snapshots += 1;
        for v in jobs {
            let status = v.job.status;
            let known = self.jobs.contains_key(&v.job.id);
            // One that's long been here has nothing left to move.
            if !known && matches!(status, JobStatus::Completed | JobStatus::Canceled) {
                continue;
            }
            let a = self.jobs.entry(v.job.id.clone()).or_default();
            a.seen = self.snapshots;
            a.part.target = if status.finished() { 1.0 } else { format::fraction(v.job.bytes_done, v.job.bytes_total) };
            // On first sight a glass is as full as it is, so opening the
            // dashboard doesn't fill them all from empty.
            if self.off || !known {
                a.part.settle();
            }
            if status.finished() && !self.off && a.status == Some(JobStatus::Active) {
                a.flash_until = Some(now + FLASH);
            }
            a.status = Some(status);
        }
        self.jobs.retain(|_, a| a.seen == self.snapshots);
        let s = Summary::of(jobs);
        let up: f64 = jobs.iter().filter(|v| v.job.status == JobStatus::Seeding).map(|v| v.upload_bps).sum();
        let speed = if s.active > 0 { s.speed_bps } else { up };
        self.rolling = s.active > 0 || speed > 0.0;
        self.flow(speed, s.active > 0);
        if speed <= 0.0 || self.speed <= 0.0 || self.said.is_none_or(|t| now >= t + SPEED_EVERY) {
            (self.speed, self.said) = (speed, Some(now));
        }
    }

    /// Advances everything by a frame, reporting whether another should
    /// follow.
    pub fn step(&mut self, now: Instant) -> bool {
        if self.rolling {
            self.at += ROLL / f64::from(FPS);
        }
        for a in self.jobs.values_mut().filter(|a| a.part.moving()) {
            a.part.step(9.0);
        }
        // Water takes its time.
        self.level.step(3.0);
        self.swell.step(3.0);
        self.ticking = self.needs_frames(now);
        self.ticking
    }

    /// Whether to start ticking: something moves, and it isn't already.
    pub fn kick(&mut self, now: Instant) -> bool {
        let start = !self.ticking && self.needs_frames(now);
        self.ticking |= start;
        start
    }

    fn needs_frames(&self, now: Instant) -> bool {
        let busy = |a: &JobAnim| a.part.moving() || a.flash_until.is_some_and(|t| now < t);
        !self.off && (self.rolling || self.level.moving() || self.swell.moving() || self.jobs.values().any(busy))
    }

    /// How much of a job is here, if that's still changing.
    pub fn part(&self, id: &str) -> Option<f64> {
        self.jobs.get(id).map(|a| a.part.shown)
    }

    /// Whether it's only just come in.
    pub fn flashing(&self, id: &str, now: Instant) -> bool {
        self.jobs.get(id).and_then(|a| a.flash_until).is_some_and(|t| now < t)
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn wave(&self) -> Wave {
        Wave { level: self.level.shown, swell: self.swell.shown, at: self.at }
    }

    /// Which part of a glass is water when there's no telling how much of
    /// it is here: some, going back and forth.
    pub fn adrift(&self) -> Range<f64> {
        const LONG: f64 = 0.2;
        // There and back in five seconds.
        let turn = (self.at / ROLL / 5.0).fract();
        let from = (1.0 - (2.0 * turn - 1.0).abs()) * (1.0 - LONG);
        from..from + LONG
    }

    /// How far the water in a glass leans over.
    pub fn lean(&self) -> isize {
        if self.off { 0 } else { ((self.at / 9.0).sin() * 1.4).round() as isize }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::tests::job;

    fn progress(done: i64, status: JobStatus) -> Vec<JobView> {
        let mut j = job("j", status);
        (j.job.bytes_done, j.job.bytes_total) = (done, 100);
        vec![j]
    }

    fn running(speed: f64) -> Vec<JobView> {
        let mut j = progress(10, JobStatus::Active);
        j[0].speed_bps = speed;
        j
    }

    fn anim() -> Anim {
        Anim { off: false, ..Anim::new() }
    }

    #[test]
    fn water_glides_to_its_level_then_rests() {
        let (mut a, now) = (anim(), Instant::now());
        a.observe(&progress(0, JobStatus::Paused), now);
        a.observe(&progress(80, JobStatus::Paused), now);
        let mut last = a.part("j").unwrap();
        assert_eq!(last, 0.0);
        for _ in 0..FPS * 5 {
            a.step(now);
            let shown = a.part("j").unwrap();
            assert!((last..=0.8).contains(&shown), "{last} -> {shown}");
            last = shown;
        }
        assert_eq!(last, 0.8);
        assert!(!a.needs_frames(now), "nothing moves while it's paused");
    }

    #[test]
    fn a_job_first_seen_shows_where_it_is() {
        let mut a = anim();
        a.observe(&progress(70, JobStatus::Paused), Instant::now());
        assert_eq!(a.part("j"), Some(0.7));
    }

    #[test]
    fn one_that_comes_in_stands_out_for_a_while() {
        let (mut a, now) = (anim(), Instant::now());
        a.observe(&progress(90, JobStatus::Active), now);
        a.observe(&progress(100, JobStatus::Completed), now);
        assert!(a.flashing("j", now));
        assert!(!a.flashing("j", now + FLASH));
        // One that was already here doesn't.
        let mut a = anim();
        a.observe(&progress(100, JobStatus::Completed), now);
        assert!(!a.flashing("j", now) && !a.kick(now));
    }

    #[test]
    fn switched_off_it_snaps_and_never_ticks() {
        let (mut a, now) = (Anim { off: true, ..anim() }, Instant::now());
        a.observe(&progress(0, JobStatus::Active), now);
        a.observe(&progress(50, JobStatus::Active), now);
        assert_eq!(a.part("j"), Some(0.5));
        assert!(!a.kick(now));
    }

    #[test]
    fn only_one_frame_loop_runs() {
        let (mut a, now) = (anim(), Instant::now());
        a.observe(&progress(10, JobStatus::Active), now);
        assert!(a.kick(now));
        assert!(!a.kick(now));
        assert!(a.step(now));
    }

    #[test]
    fn the_sea_goes_by_the_speed() {
        let (mut a, now) = (anim(), Instant::now());
        let calm = a.wave();
        a.observe(&running(4000.0), now);
        let full = a.wave();
        assert!(full.level > calm.level + 0.3 && full.swell > calm.swell);
        a.observe(&running(1000.0), now);
        for _ in 0..FPS * 5 {
            a.step(now);
        }
        let slow = a.wave();
        assert!(slow.level > calm.level && slow.level < full.level);
        assert!(slow.at > full.at, "it rolls");
        a.observe(&progress(10, JobStatus::Paused), now);
        for _ in 0..FPS * 5 {
            a.step(now);
        }
        assert_eq!((a.wave().level, a.needs_frames(now)), (calm.level, false));
    }

    #[test]
    fn the_speed_can_be_read() {
        let (mut a, now) = (anim(), Instant::now());
        a.observe(&running(1000.0), now);
        a.observe(&running(3000.0), now + SPEED_EVERY / 2);
        assert_eq!(a.speed(), 1000.0);
        a.observe(&running(2000.0), now + SPEED_EVERY);
        assert_eq!(a.speed(), 2000.0);
        a.observe(&running(0.0), now + SPEED_EVERY);
        assert_eq!(a.speed(), 0.0, "stopping is said at once");
    }

    #[test]
    fn what_has_no_size_moves_within_its_glass() {
        let mut a = anim();
        a.rolling = true;
        let mut seen = vec![];
        for _ in 0..FPS * 10 {
            a.step(Instant::now());
            let Range { start, end } = a.adrift();
            assert!(start >= 0.0 && end <= 1.0 + 1e-9);
            seen.push(start);
        }
        assert!(seen.iter().any(|s| *s < 0.05) && seen.iter().any(|s| *s > 0.75));
    }
}
