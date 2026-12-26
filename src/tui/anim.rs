//! Movement between the daemon's twice-a-second snapshots: bars glide to
//! their new value, active rows spin, speed history draws as a
//! sparkline. Frames only tick while something moves, so an idle
//! dashboard costs nothing.

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use crate::{daemon::protocol::JobView, format, store::JobStatus};

pub const FPS: u32 = 15;
/// Snapshots of speed kept: about the last five seconds.
const HISTORY: usize = 10;
/// How long a job that just completed celebrates.
pub const FLASH: Duration = Duration::from_millis(1500);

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

    /// Moves one frame along, stopping within `near` of the target.
    fn step(&mut self, near: f64) {
        const SPEED: f64 = 9.0;
        let dt = 1.0 / f64::from(FPS);
        let decay = (-SPEED * dt).exp();
        let off = self.shown - self.target;
        let pull = self.velocity + SPEED * off;
        self.shown = self.target + (off + pull * dt) * decay;
        self.velocity = (self.velocity - SPEED * pull * dt) * decay;
        if (self.shown - self.target).abs() < near {
            self.settle();
        }
    }

    fn moving(&self) -> bool {
        self.shown != self.target
    }
}

#[derive(Default)]
struct JobAnim {
    bar: Spring,
    speeds: Speeds,
    status: Option<JobStatus>,
    flash_until: Option<Instant>,
}

#[derive(Default)]
struct Speeds(VecDeque<f64>);

impl Speeds {
    fn push(&mut self, bps: f64) {
        if self.0.len() == HISTORY {
            self.0.pop_front();
        }
        self.0.push_back(bps);
    }

    fn sparkline(&self, width: usize) -> String {
        sparkline(&self.0.iter().copied().collect::<Vec<_>>(), width)
    }
}

pub struct Anim {
    jobs: HashMap<String, JobAnim>,
    /// Every download's speed combined, for the header.
    speed: Spring,
    speeds: Speeds,
    frame: usize,
    ticking: bool,
    /// Values snap, nothing spins and no frames tick.
    pub off: bool,
}

impl Anim {
    pub fn new() -> Self {
        let set = |k| std::env::var(k).unwrap_or_default();
        let off = !matches!(set("GODL_NO_ANIMATION").as_str(), "" | "0") || set("TERM") == "dumb";
        Self { jobs: HashMap::new(), speed: Spring::default(), speeds: Speeds::default(), frame: 0, ticking: false, off }
    }

    /// Takes in a new snapshot.
    pub fn observe(&mut self, jobs: &[JobView], now: Instant) {
        self.jobs.retain(|id, _| jobs.iter().any(|j| j.job.id == *id));
        for v in jobs {
            let status = v.job.status;
            let a = self.jobs.entry(v.job.id.clone()).or_default();
            a.bar.target = if status.finished() { 1.0 } else { format::fraction(v.job.bytes_done, v.job.bytes_total) };
            // On first sight a bar starts where the job already is, so
            // opening the dashboard doesn't replay them all from zero.
            if self.off || a.status.is_none() {
                a.bar.settle();
            }
            match status {
                JobStatus::Active => a.speeds.push(v.speed_bps),
                _ => a.speeds.0.clear(),
            }
            if status == JobStatus::Completed && !self.off && a.status.is_some_and(|was| was != status) {
                a.flash_until = Some(now + FLASH);
            }
            a.status = Some(status);
        }
        self.speed.target = jobs.iter().filter(|v| v.job.status == JobStatus::Active).map(|v| v.speed_bps).sum();
        if self.speed.target > 0.0 {
            self.speeds.push(self.speed.target);
        } else {
            self.speeds.0.clear();
        }
        if self.off {
            self.speed.settle();
        }
    }

    /// Advances everything by a frame, reporting whether another should
    /// follow.
    pub fn step(&mut self, now: Instant) -> bool {
        self.frame += 1;
        for a in self.jobs.values_mut() {
            a.bar.step(0.0005);
        }
        self.speed.step(1.0);
        self.ticking = self.needs_frames(now);
        self.ticking
    }

    /// Whether to start ticking: something moves, and it isn't already.
    pub fn kick(&mut self, now: Instant) -> bool {
        let start = !self.ticking && self.needs_frames(now);
        self.ticking |= start;
        start
    }

    pub fn needs_frames(&self, now: Instant) -> bool {
        let busy = |a: &JobAnim| {
            matches!(a.status, Some(JobStatus::Active | JobStatus::Seeding))
                || a.bar.moving()
                || a.flash_until.is_some_and(|t| now < t)
        };
        !self.off && (self.speed.moving() || self.jobs.values().any(busy))
    }

    /// How full a job's bar is right now.
    pub fn fraction(&self, id: &str) -> f64 {
        self.jobs.get(id).map_or(0.0, |a| a.bar.shown)
    }

    pub fn flashing(&self, id: &str, now: Instant) -> bool {
        self.jobs.get(id).and_then(|a| a.flash_until).is_some_and(|t| now < t)
    }

    pub fn job_sparkline(&self, id: &str, width: usize) -> String {
        self.jobs.get(id).map_or_else(String::new, |a| a.speeds.sparkline(width))
    }

    pub fn speed(&self) -> f64 {
        self.speed.shown
    }

    pub fn speed_sparkline(&self, width: usize) -> String {
        self.speeds.sparkline(width)
    }

    /// Stays 0 with animation off, holding every glyph in its first pose.
    pub fn frame(&self) -> usize {
        self.frame
    }
}

const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const SEEDING: [char; 8] = ['⣾', '⣽', '⣻', '⢿', '⡿', '⣟', '⣯', '⣷'];
const QUEUED: [char; 8] = ['⠁', '⠂', '⠄', '⡀', '⢀', '⠠', '⠐', '⠈'];
const FLASHING: [char; 5] = ['✦', '✧', '✦', '✧', '*'];
const EIGHTHS: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

pub fn spinner(frame: usize) -> char {
    SPINNER[frame % SPINNER.len()]
}

/// The one-cell glyph in front of a status: moving while the job is.
pub fn icon(status: JobStatus, frame: usize, flash: bool) -> char {
    match status {
        JobStatus::Active => spinner(frame),
        JobStatus::Seeding => SEEDING[frame / 2 % SEEDING.len()],
        JobStatus::Queued => QUEUED[frame / 3 % QUEUED.len()],
        JobStatus::Completed if flash => FLASHING[frame / 2 % FLASHING.len()],
        JobStatus::Completed => '✓',
        JobStatus::Failed => '✗',
        JobStatus::Paused => '=',
        JobStatus::Canceled => '-',
    }
}

/// A progress bar drawn to an eighth of a cell, so a slow download still
/// visibly creeps forward. A running one has a highlight sweeping along
/// it, or without a known size a block going back and forth.
pub fn bar(fraction: f64, width: usize, frame: usize, status: JobStatus, size_known: bool) -> String {
    let active = status == JobStatus::Active;
    if active && !size_known {
        return bounce(width, frame);
    }
    let eighths = (fraction.clamp(0.0, 1.0) * (width * 8) as f64).round() as usize;
    let full = eighths / 8;
    let mut cells = vec!['░'; width];
    cells[..full].fill('█');
    if !eighths.is_multiple_of(8) {
        cells[full] = EIGHTHS[eighths % 8];
    }
    // The sweep runs a few cells past the end, so it reads as passing
    // through rather than bouncing off.
    let sweep = frame % (full + 4);
    if active && full > 2 && sweep < full {
        cells[sweep] = '▓';
    }
    cells.into_iter().collect()
}

fn bounce(width: usize, frame: usize) -> String {
    const BLOCK: usize = 3;
    let span = width.saturating_sub(BLOCK).max(1);
    let at = frame % (2 * span);
    let at = at.min(2 * span - at);
    (0..width).map(|i| if (at..at + BLOCK).contains(&i) { '▓' } else { '░' }).collect()
}

/// Speeds scaled between their own low and high, so changes show at any
/// speed. A steady one (within 10%) draws flat.
fn sparkline(samples: &[f64], width: usize) -> String {
    if samples.is_empty() {
        return String::new();
    }
    let samples = &samples[samples.len().saturating_sub(width)..];
    let lo = samples.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = samples.iter().copied().fold(0.0, f64::max);
    let level = |s: f64| if hi - lo > hi * 0.1 { ((s - lo) / (hi - lo) * 7.0).round() as usize } else { 3 };
    format!("{:>width$}", samples.iter().map(|s| LEVELS[level(*s)]).collect::<String>())
}

#[cfg(test)]
mod tests {
    use unicode_width::UnicodeWidthStr;

    use super::*;
    use crate::tui::tests::job;

    const WIDTH: usize = 18;

    #[test]
    fn a_bar_keeps_its_width_on_every_frame() {
        for status in [JobStatus::Active, JobStatus::Paused, JobStatus::Completed] {
            for frame in 0..60 {
                for f in [0.0, 0.013, 0.5, 0.937, 1.0, 1.4, -0.2] {
                    for known in [true, false] {
                        assert_eq!(bar(f, WIDTH, frame, status, known).width(), WIDTH);
                    }
                }
            }
        }
        let p = JobStatus::Paused;
        assert_ne!(bar(0.5, WIDTH, 0, p, true), bar(0.5 + 1.0 / 144.0, WIDTH, 0, p, true));
        assert_eq!(bar(1.0, WIDTH, 0, JobStatus::Completed, true), "█".repeat(WIDTH));
    }

    #[test]
    fn the_unknown_size_bar_moves_in_bounds() {
        let seen: std::collections::HashSet<_> = (0..40).map(|f| bounce(WIDTH, f)).collect();
        assert!(seen.iter().all(|b| b.matches('▓').count() == 3));
        assert_eq!(seen.len(), WIDTH - 2);
    }

    #[test]
    fn sparklines_scale_to_their_own_range() {
        assert_eq!(sparkline(&[200.0, 250.0, 300.0], 5), "  ▁▅█");
        assert_eq!(sparkline(&[100.0, 104.0, 98.0], 3), "▄▄▄");
        assert_eq!(sparkline(&[], 5), "");
        assert_eq!(sparkline(&[0.0; 20], 6).width(), 6);
    }

    fn progress(done: i64, status: JobStatus) -> Vec<JobView> {
        let mut j = job("j", status);
        (j.job.bytes_done, j.job.bytes_total) = (done, 100);
        vec![j]
    }

    fn anim() -> Anim {
        Anim { off: false, ..Anim::new() }
    }

    #[test]
    fn bars_ease_to_their_target_then_rest() {
        let (mut a, now) = (anim(), Instant::now());
        a.observe(&progress(0, JobStatus::Paused), now);
        a.observe(&progress(80, JobStatus::Paused), now);
        let mut last = a.fraction("j");
        assert_eq!(last, 0.0);
        for _ in 0..FPS * 3 {
            a.step(now);
            let shown = a.fraction("j");
            assert!((last..=0.8).contains(&shown), "{last} -> {shown}");
            last = shown;
        }
        assert_eq!(last, 0.8);
        assert!(!a.needs_frames(now));
    }

    #[test]
    fn a_job_first_seen_shows_where_it_is() {
        let mut a = anim();
        a.observe(&progress(70, JobStatus::Paused), Instant::now());
        assert_eq!(a.fraction("j"), 0.7);
    }

    #[test]
    fn completion_flashes_for_a_while() {
        let (mut a, now) = (anim(), Instant::now());
        a.observe(&progress(90, JobStatus::Active), now);
        a.observe(&progress(100, JobStatus::Completed), now);
        assert!(a.flashing("j", now));
        assert!(!a.flashing("j", now + FLASH));
    }

    #[test]
    fn switched_off_it_snaps_and_never_ticks() {
        let (mut a, now) = (Anim { off: true, ..anim() }, Instant::now());
        a.observe(&progress(0, JobStatus::Active), now);
        a.observe(&progress(50, JobStatus::Active), now);
        assert_eq!(a.fraction("j"), 0.5);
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
    fn settled_icons_hold_still() {
        assert_ne!(icon(JobStatus::Active, 0, false), icon(JobStatus::Active, 1, false));
        assert_eq!(icon(JobStatus::Completed, 0, false), icon(JobStatus::Completed, 7, false));
    }
}
