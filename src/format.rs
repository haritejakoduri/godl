//! Renders values for people to read: byte counts, rates, remaining
//! time and paths. Shared by every front end, so depends on none.

use crate::{paths, store::JobStatus};

/// A byte count in binary units, or "?" for a negative (unknown) one. Three
/// digits are as many as anyone reads: "9.5 GiB", but "148 MiB".
pub fn bytes(n: i64) -> String {
    if n < 0 {
        return "?".into();
    }
    if n < 1024 {
        return format!("{n} B");
    }
    let (mut div, mut exp) = (1024i64, 0);
    while n / div >= 1024 {
        div *= 1024;
        exp += 1;
    }
    let n = n as f64 / div as f64;
    format!("{n:.*} {}iB", if n < 99.95 { 1 } else { 0 }, b"KMGTPE"[exp] as char)
}

/// A transfer rate, or "-" when there isn't one to show.
pub fn speed(bps: f64) -> String {
    if bps <= 0.0 { "-".into() } else { bytes(bps as i64) + "/s" }
}

/// Time remaining. Only an active job has one: a paused job's last
/// estimate is stale.
pub fn eta(seconds: i64, status: JobStatus) -> String {
    if status != JobStatus::Active || seconds < 0 {
        return "-".into();
    }
    if seconds > 99 * 3600 {
        return ">99h".into();
    }
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match (h, m) {
        (1.., _) => format!("{h}h{m:02}m"),
        (_, 1..) => format!("{m}m{s:02}s"),
        _ => format!("{s}s"),
    }
}

/// The same as [`eta`], in words.
pub fn left(seconds: i64) -> String {
    let minutes = (seconds + 30) / 60;
    match seconds {
        ..100 => format!("{} s left", seconds.max(1)),
        _ if minutes < 100 => format!("{minutes} min left"),
        _ if minutes >= 48 * 60 => format!("{} days left", minutes / (24 * 60)),
        _ if minutes % 60 == 0 => format!("{} h left", minutes / 60),
        _ => format!("{} h {} min left", minutes / 60, minutes % 60),
    }
}

/// done/total clamped to 0..=1, and 0 when the total isn't known.
pub fn fraction(done: i64, total: i64) -> f64 {
    if total <= 0 { 0.0 } else { (done as f64 / total as f64).clamp(0.0, 1.0) }
}

/// Shortens `s` to at most `n` characters, marking the cut.
pub fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.into();
    }
    if n <= 1 {
        return s.chars().take(n).collect();
    }
    s.chars().take(n - 1).chain(['…']).collect()
}

/// `p` with the user's home directory replaced by "~".
pub fn shorten_home(p: &str) -> String {
    let Ok(home) = paths::home_dir() else { return p.into() };
    let home = home.to_string_lossy();
    match p.strip_prefix(home.as_ref()) {
        Some("") => "~".into(),
        Some(rest) if rest.starts_with(std::path::MAIN_SEPARATOR) => format!("~{rest}"),
        _ => p.into(),
    }
}

/// The seconds in "2:10", "1:02:03.5" or "130".
pub fn clock(s: &str) -> Option<f64> {
    let parts: Vec<f64> =
        s.trim().split(':').map(|p| p.parse().ok().filter(|n: &f64| n.is_finite() && *n >= 0.0)).collect::<Option<_>>()?;
    (1..=3).contains(&parts.len()).then(|| parts.iter().fold(0.0, |all, n| all * 60.0 + n))
}

/// "45s", "10m", "1h30m": no zero parts.
pub fn duration(d: std::time::Duration) -> String {
    let s = d.as_secs();
    let parts = [(s / 3600, "h"), (s / 60 % 60, "m"), (s % 60, "s")];
    let out: String = parts.iter().filter(|p| p.0 > 0).map(|(n, u)| format!("{n}{u}")).collect();
    if out.is_empty() { "0s".into() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_times() {
        for (s, want) in [
            ("2:10", Some(130.0)),
            (" 1:02:03.5 ", Some(3723.5)),
            ("90", Some(90.0)),
            ("", None),
            ("1:-2", None),
            ("1:2:3:4", None),
            ("a", None),
        ] {
            assert_eq!(clock(s), want, "{s}");
        }
    }

    #[test]
    fn byte_counts() {
        for (n, want) in [
            (-1, "?"),
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (1536, "1.5 KiB"),
            (5 << 30, "5.0 GiB"),
            (102_348, "99.9 KiB"),
            (102_350, "100 KiB"),
        ] {
            assert_eq!(bytes(n), want);
        }
        assert_eq!(speed(0.0), "-");
        assert_eq!(speed(2048.0), "2.0 KiB/s");
    }

    #[test]
    fn etas() {
        let a = JobStatus::Active;
        for (s, want) in [(-1, "-"), (5, "5s"), (65, "1m05s"), (3700, "1h01m"), (100 * 3600, ">99h")] {
            assert_eq!(eta(s, a), want);
        }
        assert_eq!(eta(5, JobStatus::Paused), "-");
    }

    #[test]
    fn time_left_in_words() {
        let words = [0, 99, 100, 90 * 60, 125 * 60, 3 * 3600, 50 * 3600].map(left);
        let want = ["1 s left", "99 s left", "2 min left", "90 min left", "2 h 5 min left", "3 h left", "2 days left"];
        assert_eq!(words, want);
    }

    #[test]
    fn truncates_on_characters() {
        assert_eq!(truncate("héllo", 5), "héllo");
        assert_eq!(truncate("héllo wörld", 6), "héllo…");
        assert_eq!(truncate("abc", 1), "a");
        assert_eq!(fraction(5, 0), 0.0);
        assert_eq!(fraction(15, 10), 1.0);
    }
}
