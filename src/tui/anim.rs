//! What happens between the daemon's snapshots: bars glide to where they've
//! come to, and the speeds are kept for the graphs. Frames only tick while
//! something moves, so an idle dashboard costs nothing.

use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    time::{Duration, Instant},
};

use crate::{daemon::protocol::JobView, format, store::JobStatus, summary::Summary};

pub const FPS: u32 = 8;
/// How often a graph has another dot.
const SAMPLE: Duration = Duration::from_millis(500);
/// Enough dots for the widest window.
const KEPT: usize = 600;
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

/// The speeds there have been, the latest last.
#[derive(Default)]
struct Past {
    speeds: VecDeque<f64>,
    at: Option<Instant>,
}

impl Past {
    /// Nothing is sent while nothing changes, and then it's been as it was.
    fn add(&mut self, speed: f64, now: Instant) {
        let since = self.at.map_or(SAMPLE, |t| now.saturating_duration_since(t));
        let n = (since.as_millis() / SAMPLE.as_millis()).min(KEPT as u128) as u32;
        if n == 0 {
            return;
        }
        let before = self.speeds.back().copied().unwrap_or(0.0);
        self.speeds.extend((1..n).map(|_| before));
        self.speeds.push_back(speed);
        self.at = Some(now);
        self.speeds.drain(..self.speeds.len().saturating_sub(KEPT));
    }

    /// The last so many, next to the highest of them.
    fn graph(&self, dots: usize) -> Vec<f64> {
        let last = self.speeds.iter().skip(self.speeds.len().saturating_sub(dots));
        let most = last.clone().copied().fold(1.0, f64::max);
        let all: Vec<f64> = last.map(|v| v / most * 0.95).collect();
        // Less jagged than what comes off a network.
        let near = |i: usize| &all[i.saturating_sub(1)..(i + 2).min(all.len())];
        (0..all.len()).map(|i| near(i).iter().sum::<f64>() / near(i).len() as f64).collect()
    }
}

#[derive(Default)]
struct JobAnim {
    part: Spring,
    past: Past,
    status: Option<JobStatus>,
    flash_until: Option<Instant>,
    /// The snapshot it was last in.
    seen: usize,
}

#[derive(Default)]
pub struct Anim {
    jobs: HashMap<String, JobAnim>,
    snapshots: usize,
    past: Past,
    /// Bytes a second, as last said, and when.
    speed: f64,
    said: Option<Instant>,
    /// Something is on its way.
    busy: bool,
    /// How many frames there have been.
    frame: u32,
    /// One of them has no size, and moves all the time.
    drifting: bool,
    ticking: bool,
    /// Values snap and nothing moves.
    pub off: bool,
}

impl Anim {
    pub fn new() -> Self {
        let set = |k| std::env::var(k).unwrap_or_default();
        let off = !matches!(set("GODL_NO_ANIMATION").as_str(), "" | "0") || set("TERM") == "dumb";
        Self { off, ..Default::default() }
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
            // On first sight a bar is as full as it is, so opening the
            // dashboard doesn't fill them all from empty.
            if self.off || !known {
                a.part.settle();
            }
            if status.finished() && !self.off && a.status == Some(JobStatus::Active) {
                a.flash_until = Some(now + FLASH);
            }
            a.status = Some(status);
            if status == JobStatus::Active {
                a.past.add(v.speed_bps, now);
            }
        }
        self.jobs.retain(|_, a| a.seen == self.snapshots);
        let s = Summary::of(jobs);
        let up: f64 = jobs.iter().filter(|v| v.job.status == JobStatus::Seeding).map(|v| v.upload_bps).sum();
        let speed = if s.active > 0 { s.speed_bps } else { up };
        self.busy = s.active > 0 || speed > 0.0;
        self.drifting = jobs.iter().any(|v| v.job.status == JobStatus::Active && v.job.bytes_total <= 0);
        self.past.add(speed, now);
        if speed <= 0.0 || self.speed <= 0.0 || self.said.is_none_or(|t| now >= t + SPEED_EVERY) {
            (self.speed, self.said) = (speed, Some(now));
        }
    }

    /// Advances everything by a frame, reporting whether another should
    /// follow.
    pub fn step(&mut self, now: Instant) -> bool {
        self.frame = self.frame.wrapping_add(1);
        for a in self.jobs.values_mut().filter(|a| a.part.moving()) {
            a.part.step(9.0);
        }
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
        !self.off && (self.drifting || self.jobs.values().any(busy))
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

    /// Whether anything is on its way at all.
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// How it's been going, in so many dots: of one job, or all of them.
    pub fn graph(&self, job: Option<&str>, dots: usize) -> Vec<f64> {
        match job {
            Some(id) => self.jobs.get(id).map(|a| a.past.graph(dots)).unwrap_or_default(),
            None => self.past.graph(dots),
        }
    }

    /// Which part of a bar is full when there's no telling how much of it is
    /// here: some, going back and forth.
    pub fn adrift(&self) -> Range<f64> {
        const LONG: f64 = 0.2;
        // There and back in five seconds.
        let turn = (f64::from(self.frame) / f64::from(FPS) / 5.0).fract();
        let from = (1.0 - (2.0 * turn - 1.0).abs()) * (1.0 - LONG);
        from..from + LONG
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
    fn a_bar_glides_to_where_it_is_then_rests() {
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
        assert!(!a.kick(now), "nothing moves yet");
        a.observe(&progress(50, JobStatus::Active), now);
        assert!(a.kick(now));
        assert!(!a.kick(now));
        assert!(a.step(now));
    }

    #[test]
    fn a_graph_goes_by_the_clock() {
        let (mut a, now) = (anim(), Instant::now());
        a.observe(&running(1000.0), now);
        // Too soon for another dot, and then late for a few.
        a.observe(&running(9000.0), now + SAMPLE / 2);
        a.observe(&running(4000.0), now + SAMPLE * 3);
        for g in [a.graph(None, 100), a.graph(Some("j"), 100)] {
            assert_eq!(g.len(), 4);
            assert!(g[0] < 0.3 && g[3] > 0.5 && g.iter().all(|v| *v <= 1.0), "{g:?}");
        }
        assert_eq!(a.graph(None, 2).len(), 2);
        assert!(a.graph(Some("another"), 9).is_empty());
        assert!(a.busy());
        a.observe(&progress(10, JobStatus::Paused), now + SAMPLE * 9999);
        assert!(!a.busy() && a.graph(None, 9999).len() == KEPT);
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
    fn what_has_no_size_moves_within_its_bar() {
        let (mut a, now) = (anim(), Instant::now());
        let mut unknown = running(10.0);
        unknown[0].job.bytes_total = 0;
        a.observe(&unknown, now);
        assert!(a.kick(now));
        let mut seen = vec![];
        for _ in 0..FPS * 10 {
            a.step(now);
            let Range { start, end } = a.adrift();
            assert!(start >= 0.0 && end <= 1.0 + 1e-9);
            seen.push(start);
        }
        assert!(seen.iter().any(|s| *s < 0.05) && seen.iter().any(|s| *s > 0.75));
    }
}
