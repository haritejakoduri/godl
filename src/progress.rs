//! Turns a moving byte count into lines something else can print. The
//! receiver decides whether to repaint in place or write them down.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use crate::format;

/// Receives human-readable status lines.
pub type Emit<'a> = &'a (dyn Fn(&str) + Send + Sync);

/// The shortest gap between two lines.
const INTERVAL: Duration = Duration::from_millis(400);
/// Leaves room for counts and speed beside it in 80 columns.
const BAR_WIDTH: usize = 24;

pub struct Reporter<'a> {
    what: String,
    emit: Emit<'a>,
    start: Instant,
    last: Mutex<Option<Instant>>,
}

impl<'a> Reporter<'a> {
    pub fn new(what: impl Into<String>, emit: Emit<'a>) -> Self {
        Self { what: what.into(), emit, start: Instant::now(), last: Mutex::new(None) }
    }

    /// Records progress; `total` is 0 when unknown. Throttled, except
    /// that the final report always goes out.
    pub fn report(&self, done: i64, total: i64) {
        let finished = total > 0 && done >= total;
        {
            let mut last = self.last.lock().unwrap();
            if !finished && last.is_some_and(|l| l.elapsed() < INTERVAL) {
                return;
            }
            *last = Some(Instant::now());
        }
        (self.emit)(&line(&self.what, done, total, self.start.elapsed().as_secs_f64()));
    }
}

fn line(what: &str, done: i64, total: i64, elapsed: f64) -> String {
    let speed = if elapsed > 0.0 { format!("  {}", format::speed(done as f64 / elapsed)) } else { String::new() };
    if total <= 0 {
        // No bar: it would need an invented denominator.
        return format!("{what}  {}{speed}", format::bytes(done));
    }
    format!(
        "{what}  {} {:3.0}%  {} / {}{speed}",
        bar(done, total, BAR_WIDTH),
        format::fraction(done, total) * 100.0,
        format::bytes(done),
        format::bytes(total)
    )
}

pub fn bar(done: i64, total: i64, width: usize) -> String {
    if width < 2 {
        return String::new();
    }
    let filled = (width as f64 * format::fraction(done, total)) as usize;
    format!("[{}{}]", "█".repeat(filled), "░".repeat(width - filled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_lines() {
        assert_eq!(line("x", 512, 1024, 1.0), format!("x  [{}{}]  50%  512 B / 1.0 KiB  512 B/s", "█".repeat(12), "░".repeat(12)));
        assert_eq!(line("x", 2048, 0, 1.0), "x  2.0 KiB  2.0 KiB/s");
        assert_eq!(bar(500, 100, 4), "[████]");
        assert_eq!(bar(0, 0, 4), "[░░░░]");
    }

    #[test]
    fn throttles_but_always_sends_the_end() {
        let lines = Mutex::new(vec![]);
        let emit = |l: &str| lines.lock().unwrap().push(l.to_string());
        let r = Reporter::new("x", &emit);
        for i in 0..=1000 {
            r.report(i, 1000);
        }
        let l = lines.lock().unwrap();
        assert!(l.len() >= 2 && l.len() < 10, "{}", l.len());
        assert!(l.last().unwrap().contains("100%"));
    }
}
