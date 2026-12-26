//! Parses `--limit-rate` values and provides the token bucket every
//! download path throttles its transfer against.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use tokio::sync::Notify;

const KIB: f64 = 1024.0;

/// Parses a bytes-per-second limit like "500K", "2M", "1.5G" or a bare
/// byte count. Units are 1024-based, matching how godl prints speeds.
pub fn parse_rate(s: &str) -> Result<i64> {
    let s = s.trim();
    let Some(last) = s.chars().last() else {
        bail!("empty rate");
    };
    let mult = match last {
        'k' | 'K' => KIB,
        'm' | 'M' => KIB * KIB,
        'g' | 'G' => KIB * KIB * KIB,
        _ => 1.0,
    };
    let num = if mult > 1.0 { &s[..s.len() - 1] } else { s };
    let n: f64 = match num.parse() {
        Ok(n) if f64::is_finite(n) => n,
        _ => bail!("invalid rate {num:?}: use a number optionally followed by K/M/G, e.g. 500K or 2M"),
    };
    if n <= 0.0 {
        bail!("rate must be positive, got {num:?}");
    }
    Ok((n * mult) as i64)
}

/// Floor for every bucket's burst, comfortably above the largest single
/// read a transfer makes.
const MIN_BURST: f64 = 1024.0 * 1024.0;

struct State {
    /// Bytes per second; `None` is unlimited.
    rate: Option<f64>,
    tokens: f64,
    last: Instant,
}

/// A token bucket shared by every connection a cap applies to. Its rate
/// can be changed in place, and transfers already waiting on it feel the
/// change — replacing the limiter instead would leave them on the old cap.
pub struct Limiter {
    state: Mutex<State>,
    /// Serialises waiters so they're served in arrival order.
    turn: tokio::sync::Mutex<()>,
    changed: Notify,
}

fn burst(rate: f64) -> f64 {
    rate.max(MIN_BURST)
}

impl Limiter {
    /// A per-job limiter, or `None` when there's no cap to apply.
    pub fn per_job(bytes_per_sec: i64) -> Option<Arc<Self>> {
        (bytes_per_sec > 0).then(|| Self::shared(bytes_per_sec))
    }

    /// A limiter held for the life of the process and re-rated with
    /// [`Limiter::set_rate`]. `bytes_per_sec <= 0` is unlimited.
    pub fn shared(bytes_per_sec: i64) -> Arc<Self> {
        let rate = (bytes_per_sec > 0).then_some(bytes_per_sec as f64);
        Arc::new(Self {
            state: Mutex::new(State {
                rate,
                tokens: burst(rate.unwrap_or(0.0)),
                last: Instant::now(),
            }),
            turn: tokio::sync::Mutex::new(()),
            changed: Notify::new(),
        })
    }

    pub fn set_rate(&self, bytes_per_sec: i64) {
        let mut st = self.state.lock().unwrap();
        st.refill();
        st.rate = (bytes_per_sec > 0).then_some(bytes_per_sec as f64);
        if let Some(r) = st.rate {
            st.tokens = st.tokens.min(burst(r));
        }
        drop(st);
        self.changed.notify_waiters();
    }

    /// The current cap in bytes per second, 0 when unlimited.
    pub fn rate(&self) -> i64 {
        self.state.lock().unwrap().rate.unwrap_or(0.0) as i64
    }

    /// Waits until `n` more bytes may pass. Dropping the future gives the
    /// turn to the next waiter without consuming anything.
    pub async fn wait(&self, n: usize) {
        if n == 0 || self.state.lock().unwrap().rate.is_none() {
            return;
        }
        let _turn = self.turn.lock().await;
        let mut left = n as f64;
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let pause = {
                let mut st = self.state.lock().unwrap();
                st.refill();
                let Some(rate) = st.rate else { return };
                // A request bigger than the bucket is taken in bucket-sized
                // bites rather than waiting for a level it can never reach.
                let want = left.min(burst(rate));
                if st.tokens >= want {
                    st.tokens -= want;
                    left -= want;
                    if left <= 0.0 {
                        return;
                    }
                    continue;
                }
                Duration::from_secs_f64((want - st.tokens) / rate)
            };
            tokio::select! {
                _ = tokio::time::sleep(pause) => {}
                _ = &mut changed => {}
            }
        }
    }
}

impl State {
    fn refill(&mut self) {
        let now = Instant::now();
        if let Some(r) = self.rate {
            let add = now.duration_since(self.last).as_secs_f64() * r;
            self.tokens = (self.tokens + add).min(burst(r));
        }
        self.last = now;
    }
}

/// Waits on every limiter that's set, so the more restrictive one wins.
pub async fn wait_all(n: usize, limiters: [Option<&Limiter>; 2]) {
    for l in limiters.into_iter().flatten() {
        l.wait(n).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rates() {
        for (s, want) in [
            ("500", 500),
            ("500K", 500 * 1024),
            ("2m", 2 << 20),
            ("1.5G", 3 << 29),
            (" 1M ", 1 << 20),
        ] {
            assert_eq!(parse_rate(s).unwrap(), want, "{s}");
        }
        for s in ["", "  ", "abc", "-5", "0", "K", "1T", "nan", "inf"] {
            assert!(parse_rate(s).is_err(), "{s:?} should be rejected");
        }
    }

    #[test]
    fn no_cap_means_no_limiter() {
        assert!(Limiter::per_job(0).is_none());
        assert!(Limiter::per_job(-1).is_none());
        assert!(Limiter::per_job(1).is_some());
    }

    #[tokio::test]
    async fn paces_past_the_burst() {
        let l = Limiter::shared(4 << 20);
        let start = Instant::now();
        l.wait(4 << 20).await; // the burst
        assert!(start.elapsed() < Duration::from_millis(100));
        l.wait(1 << 20).await; // a quarter of a second's worth
        let took = start.elapsed();
        assert!(took >= Duration::from_millis(200) && took < Duration::from_millis(900), "{took:?}");
    }

    #[tokio::test]
    async fn waiter_feels_a_raised_cap() {
        let l = Limiter::shared(1024);
        l.wait(1 << 20).await;
        let l2 = l.clone();
        let h = tokio::spawn(async move { l2.wait(1 << 20).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!h.is_finished());
        l.set_rate(0);
        tokio::time::timeout(Duration::from_secs(1), h).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn unlimited_can_become_capped() {
        let l = Limiter::shared(0);
        l.wait(usize::MAX / 2).await;
        l.set_rate(1 << 20);
        assert_eq!(l.rate(), 1 << 20);
        l.wait(1 << 20).await;
        assert!(tokio::time::timeout(Duration::from_millis(100), l.wait(1 << 20)).await.is_err());
    }
}
