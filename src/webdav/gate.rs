//! Caps concurrent requests to one WebDAV host, shared by every client in
//! the process: it's the total that draws 429s. The ceiling halves on a
//! 429 and widens by one after a quiet spell.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use tokio::sync::Notify;

/// Enough to keep a link busy; gentle on backends that proxy cloud
/// storage.
pub const DEFAULT_LIMIT: usize = 4;
const RECOVER_AFTER: Duration = Duration::from_secs(5);

struct State {
    limit: usize,
    in_flight: usize,
    /// Holds every request to the host after a 429, so the rest don't
    /// each discover the limit for themselves.
    cool_until: Instant,
    last_throttle: Instant,
}

pub struct HostGate {
    state: Mutex<State>,
    freed: Notify,
}

/// A slot, given back when dropped.
pub struct Slot<'a>(&'a HostGate);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().in_flight -= 1;
        self.0.freed.notify_one();
    }
}

impl HostGate {
    fn new() -> Self {
        let now = Instant::now();
        let state = State { limit: DEFAULT_LIMIT, in_flight: 0, cool_until: now, last_throttle: now };
        Self { state: Mutex::new(state), freed: Notify::new() }
    }

    pub fn for_host(host: &str) -> Arc<Self> {
        static GATES: LazyLock<Mutex<HashMap<String, Arc<HostGate>>>> = LazyLock::new(Default::default);
        GATES.lock().unwrap().entry(host.into()).or_insert_with(|| Arc::new(Self::new())).clone()
    }

    pub async fn acquire(&self) -> Slot<'_> {
        loop {
            let cooling = {
                let mut s = self.state.lock().unwrap();
                if s.limit < DEFAULT_LIMIT && s.last_throttle.elapsed() >= RECOVER_AFTER {
                    s.limit += 1;
                    s.last_throttle = Instant::now();
                    self.freed.notify_one();
                }
                let cooling = s.cool_until.saturating_duration_since(Instant::now());
                if cooling.is_zero() && s.in_flight < s.limit {
                    s.in_flight += 1;
                    return Slot(self);
                }
                cooling
            };
            if cooling.is_zero() {
                self.freed.notified().await;
            } else {
                tokio::time::sleep(cooling).await;
            }
        }
    }

    /// Records a 429. A zero `pause` is the server saying to go ahead at
    /// once, and is taken at its word.
    pub fn throttled(&self, pause: Duration) {
        let mut s = self.state.lock().unwrap();
        s.limit = (s.limit / 2).max(1);
        s.last_throttle = Instant::now();
        s.cool_until = s.cool_until.max(Instant::now() + pause);
    }
}

/// Spreads a backoff by ±25%, so requests throttled together don't
/// collide again.
pub fn jitter(d: Duration) -> Duration {
    d.mul_f64(rand::random_range(0.75..1.25))
}
