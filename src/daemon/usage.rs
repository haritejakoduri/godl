//! How much is downloaded each day, whatever becomes of it.

use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering::Relaxed},
};

use anyhow::Result;
use axum::{Router, extract::State, http::StatusCode, routing::get};
use chrono::{Datelike, Days, Local, NaiveDate};
use serde::Serialize;

use super::{Daemon, queue::Runtime};
use crate::webui::{OrStatus, json};

/// Bytes that aren't in the store yet.
#[derive(Default)]
pub(super) struct Usage(AtomicI64);

/// A week from Monday, or a month: what came to this machine in it.
#[derive(Debug, PartialEq, Serialize)]
pub(super) struct Span {
    from: NaiveDate,
    total: i64,
    /// For each of a week's days, or of a month's weeks: what it's called,
    /// and how much. Those to come have none.
    parts: Vec<(String, i64)>,
}

fn span(from: NaiveDate, parts: Vec<(String, i64)>) -> Span {
    Span { from, total: parts.iter().map(|(_, n)| n).sum(), parts }
}

fn week(from: NaiveDate, days: &[(NaiveDate, i64)]) -> Span {
    let of = |d: NaiveDate| days.iter().filter(|(at, _)| *at == d).map(|(_, n)| n).sum();
    span(from, from.iter_days().take(7).map(|d| (d.format("%a").to_string(), of(d))).collect())
}

/// Its weeks are of seven days from the first, the last being what's left.
fn month(from: NaiveDate, days: &[(NaiveDate, i64)]) -> Span {
    let its = |d: &NaiveDate| (d.year(), d.month()) == (from.year(), from.month());
    let of = |week| days.iter().filter(|(d, _)| its(d) && d.day0() / 7 == week).map(|(_, n)| n).sum();
    let last = from.iter_days().take_while(its).last().unwrap_or(from).day0() / 7;
    let name = |w: u32| {
        let end = from.iter_days().take_while(its).filter(|d| d.day0() / 7 == w).last().unwrap_or(from).day();
        if w * 7 + 1 == end { format!("{end}") } else { format!("{}–{end}", w * 7 + 1) }
    };
    span(from, (0..=last).map(|w| (name(w), of(w))).collect())
}

/// The weeks and months to page through, this one first.
fn spans(today: NaiveDate, days: &[(NaiveDate, i64)]) -> (Vec<Span>, Vec<Span>) {
    let first = days.first().map_or(today, |(d, _)| (*d).min(today));
    let monday = |d: NaiveDate| d - Days::new(d.weekday().num_days_from_monday().into());
    let begun = |d: NaiveDate| d.with_day(1).unwrap_or(d);
    let weeks = std::iter::successors(Some(monday(today)), |d| d.checked_sub_days(Days::new(7)));
    let months = std::iter::successors(Some(begun(today)), |d| d.pred_opt().map(begun));
    (
        weeks.take_while(|d| *d >= monday(first)).map(|d| week(d, days)).collect(),
        months.take_while(|d| *d >= begun(first)).map(|d| month(d, days)).collect(),
    )
}

impl Runtime {
    /// It has so much already that wasn't downloaded just now.
    pub fn counts_from(&self, done: i64) {
        self.live.lock().unwrap().counted = done;
    }
}

impl Daemon {
    pub(super) fn count_usage(&self, bytes: i64) {
        self.usage.0.fetch_add(bytes, Relaxed);
    }

    /// Notes it down.
    pub(super) fn save_usage(&self) {
        let n = self.usage.0.swap(0, Relaxed);
        if n > 0
            && let Err(e) = self.store.add_usage(Local::now().date_naive(), n)
        {
            crate::log!("counting what was downloaded: {e:#}");
            self.usage.0.fetch_add(n, Relaxed);
        }
    }

    /// What has come today.
    pub(super) fn today(&self) -> i64 {
        let day = Local::now().date_naive();
        let noted = self.store.usage(day).unwrap_or_default();
        noted.iter().map(|(_, n)| n).sum::<i64>() + self.usage.0.load(Relaxed)
    }

    pub(super) fn usage(&self) -> Result<(Vec<Span>, Vec<Span>)> {
        self.save_usage();
        let today = Local::now().date_naive();
        Ok(spans(today, &self.store.usage(NaiveDate::MIN.max(today - Days::new(366)))?))
    }
}

pub(super) fn routes<S>(d: Arc<Daemon>) -> Router<S> {
    let show = async |State(d): State<Arc<Daemon>>| {
        let (weeks, months) = d.usage().or_status(StatusCode::INTERNAL_SERVER_ERROR)?;
        crate::webui::Reply::Ok(json(serde_json::json!({ "weeks": weeks, "months": months })))
    };
    Router::new().route("/api/usage", get(show)).with_state(d)
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            protocol::{Cmd, Request},
            tests::{body, file_server, rig},
        },
        *,
    };

    fn day(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, d).unwrap()
    }

    #[test]
    fn weeks_and_months() {
        // The 3rd of June is a Wednesday.
        let days = [(day(5, 28), 1), (day(6, 1), 10), (day(6, 3), 100)];
        let (weeks, months) = spans(day(6, 3), &days);
        assert_eq!((weeks.len(), months.len()), (2, 2));
        assert_eq!((weeks[0].from, weeks[0].total, weeks[1].from, weeks[1].total), (day(6, 1), 110, day(5, 25), 1));
        assert_eq!(weeks[0].parts.iter().map(|(_, n)| *n).collect::<Vec<_>>(), [10, 0, 100, 0, 0, 0, 0]);
        assert_eq!((weeks[0].parts[0].0.as_str(), weeks[0].parts[6].0.as_str()), ("Mon", "Sun"));
        assert_eq!((months[0].from, months[0].total, months[1].total), (day(6, 1), 110, 1));
        let names = |s: &Span| s.parts.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
        assert_eq!(names(&months[0]), ["1–7", "8–14", "15–21", "22–28", "29–30"]);
        assert_eq!(names(&month(day(2, 1), &[])).len(), 4, "a February of four weeks");
        assert_eq!(spans(day(6, 3), &[]).0.len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn counts_what_came_and_nothing_twice() {
        let (rig, srv) = (rig().await, file_server(body(300_000)).await);
        let today = || rig.usage().unwrap().0[0].total;
        for name in ["a", "b"] {
            let id = rig.add(Cmd::AddUrl, &srv.url("/f"), &rig.out(name), |_| {}).await;
            rig.completed(&id).await;
            // Nor does it go with its job.
            rig.handle(Request { purge: true, ..Request::job(Cmd::Remove, &id) }).await;
        }
        assert_eq!(today(), 600_000);

        let rt = Runtime::new(&crate::store::Job::new("x".into(), crate::store::JobType::Social, "s".into(), "o".into()));
        for (done, comes_to) in [(100, 100), (500, 500), (50, 500), (150, 600)] {
            rig.report("x", &rt, done, 1000, false);
            assert_eq!(today(), 600_000 + comes_to, "the sound comes after the picture");
        }
        rt.counts_from(700);
        rig.report("x", &rt, 900, 1000, false);
        assert_eq!(today(), 600_800);
    }
}
