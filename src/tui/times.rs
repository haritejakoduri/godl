//! Times and stretches of time, the way they're typed.

use anyhow::{Result, anyhow, bail};
use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveTime, TimeZone};

const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

pub fn clock(m: i64) -> String {
    let h = m / 60;
    format!("{}:{:02} {}", (h + 11) % 12 + 1, m % 60, if h < 12 { "AM" } else { "PM" })
}

/// A time as a minute of the day: "11 PM", "11:30 pm", "23:30".
pub fn minute(v: &str) -> Result<i64> {
    let v = v.trim().to_lowercase();
    let half = ["am", "pm"].iter().position(|h| v.ends_with(h));
    let (h, m) = match &v[..v.len() - if half.is_some() { 2 } else { 0 }].trim_end() {
        t if t.contains(':') => t.split_once(':').unwrap_or_default(),
        t => (*t, "0"),
    };
    let time = match (h.parse::<i64>(), m.parse::<i64>(), half) {
        (Ok(h @ 1..=12), Ok(m @ 0..=59), Some(half)) => Some((h % 12 + 12 * half as i64) * 60 + m),
        (Ok(h @ 0..=23), Ok(m @ 0..=59), None) => Some(h * 60 + m),
        _ => None,
    };
    time.ok_or_else(|| anyhow!("It must be a time, such as 11:00 PM."))
}

/// The next time it's that minute of the day.
pub fn next(minute: i64, now: DateTime<Local>) -> DateTime<Local> {
    let today = on(now.date_naive(), minute);
    if today > now { today } else { on(now.date_naive() + Days::new(1), minute) }
}

fn on(day: NaiveDate, minute: i64) -> DateTime<Local> {
    let time = NaiveTime::from_num_seconds_from_midnight_opt(minute as u32 * 60, 0).unwrap_or_default();
    let at = day.and_time(time);
    // One that the clocks skip is as good an hour later.
    let later = || Local.from_local_datetime(&(at + chrono::TimeDelta::hours(1))).earliest();
    Local.from_local_datetime(&at).earliest().or_else(later).unwrap_or_else(Local::now)
}

/// "11 PM", "tomorrow 7:00", "Fri 8 PM" or "2027-01-31 20:00", as the next
/// time it's that.
pub fn when(v: &str, now: DateTime<Local>) -> Result<DateTime<Local>> {
    let v = v.trim().to_lowercase();
    let (first, rest) = v.split_once(char::is_whitespace).unwrap_or((&v, ""));
    let today = now.date_naive();
    let weekday = DAYS.iter().position(|d| first.starts_with(d));
    let day = match first {
        "today" => today,
        "tomorrow" => today + Days::new(1),
        _ if let Some(d) = weekday => {
            let ahead = (d as u64 + 7 - u64::from(today.weekday().num_days_from_monday())) % 7;
            let at = on(today + Days::new(ahead), minute(rest)?);
            return Ok(if at > now { at } else { on(today + Days::new(ahead + 7), minute(rest)?) });
        }
        _ => match NaiveDate::parse_from_str(first, "%Y-%m-%d") {
            Ok(day) => day,
            Err(_) => match minute(&v) {
                Ok(m) => return Ok(next(m, now)),
                Err(_) => bail!("Write it like 11 PM, tomorrow 7:00 or Fri 8 PM."),
            },
        },
    };
    let at = on(day, minute(rest)?);
    if at <= now {
        bail!("That’s over already.");
    }
    Ok(at)
}

/// "1:02:30" or "90", in seconds.
fn seconds(v: &str) -> Option<f64> {
    let parts: Vec<f64> =
        v.trim().split(':').map(|p| p.trim().parse().ok().filter(|n: &f64| *n >= 0.0 && n.is_finite())).collect::<Option<_>>()?;
    (parts.len() <= 3).then(|| parts.iter().fold(0.0, |all, p| all * 60.0 + p))
}

/// "1:00 - 2:30", where either of them can be left out if it's known how
/// long the whole is.
pub fn part(v: &str, long: f64) -> Result<Option<[f64; 2]>> {
    if v.trim().is_empty() {
        return Ok(None);
    }
    let wrong = || anyhow!("Write it like 1:00 - 2:30.");
    let (from, to) = v.split_once(['-', '–']).ok_or_else(wrong)?;
    let one = |s: &str, or: f64| if s.trim().is_empty() { Ok(or) } else { seconds(s).ok_or_else(wrong) };
    let (from, to) = (one(from, 0.0)?, one(to, long)?);
    if to <= from {
        bail!("It has to end after it begins, as in 1:00 - 2:30.");
    }
    Ok(Some([from, to]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_of_the_day() {
        for (typed, m) in [("11 PM", 1380), ("11:30pm", 1410), ("23:05", 1385), ("7", 420), ("12:00 am", 0), ("12 PM", 720), ("0:00", 0)] {
            assert_eq!(minute(typed).unwrap(), m, "{typed}");
            assert_eq!(minute(&clock(m)).unwrap(), m);
        }
        for wrong in ["", "pm", "13 PM", "24:00", "7:60", "ज़:१", "0 am"] {
            assert!(minute(wrong).is_err(), "{wrong}");
        }
        assert_eq!((clock(1380), clock(5)), ("11:00 PM".into(), "12:05 AM".into()));
    }

    #[test]
    fn days_and_times() {
        // A Wednesday.
        let now = Local.with_ymd_and_hms(2026, 7, 15, 12, 0, 0).unwrap();
        for (typed, at) in [
            ("11 PM", "07-15 23:00"),
            ("9:00", "07-16 09:00"),
            ("tomorrow 7:00", "07-16 07:00"),
            ("Fri 8 PM", "07-17 20:00"),
            ("wed 9:00", "07-22 09:00"),
            ("Wednesday 1 pm", "07-15 13:00"),
            ("2026-08-01 20:30", "08-01 20:30"),
        ] {
            assert_eq!(when(typed, now).unwrap().format("%m-%d %H:%M").to_string(), at, "{typed}");
        }
        for wrong in ["", "soon", "today 9:00", "2026-07-01 10:00", "tomorrow"] {
            assert!(when(wrong, now).is_err(), "{wrong}");
        }
    }

    #[test]
    fn parts() {
        assert_eq!(part(" ", 0.0).unwrap(), None);
        assert_eq!(part("1:00 - 2:30", 0.0).unwrap(), Some([60.0, 150.0]));
        assert_eq!(part("-90", 0.0).unwrap(), Some([0.0, 90.0]));
        assert_eq!(part("1:00:00-", 4000.0).unwrap(), Some([3600.0, 4000.0]));
        for wrong in ["5", "a-b", "2:00-1:00", "1:00-", "-"] {
            assert!(part(wrong, 0.0).is_err(), "{wrong}");
        }
    }
}
