//! The page's live feed.

use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    body::Body,
    http::header,
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use tokio::{sync::watch, task::JoinHandle};

/// So that nothing in between takes an idle feed for a dead one.
const KEEP_ALIVE: Duration = Duration::from_secs(20);

/// Feeds any number of open tabs at the cost of one, and costs nothing
/// while there are none: producing a payload takes a query on the same
/// database connection that downloads save their progress through.
pub struct Broadcaster {
    produce: Box<dyn Fn() -> Bytes + Send + Sync>,
    interval: Duration,
    latest: watch::Sender<Bytes>,
    readers: Mutex<Readers>,
}

#[derive(Default)]
struct Readers {
    count: usize,
    producing: Option<JoinHandle<()>>,
}

/// Holds only the latest payload, so a slow reader skips stale ones.
pub struct Subscription {
    from: Arc<Broadcaster>,
    rx: watch::Receiver<Bytes>,
}

impl Broadcaster {
    pub fn new(interval: Duration, produce: impl Fn() -> Bytes + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { produce: Box::new(produce), interval, latest: watch::channel(Bytes::new()).0, readers: Default::default() })
    }

    /// Starts with the current payload.
    pub fn subscribe(self: &Arc<Self>) -> Subscription {
        let mut r = self.readers.lock().unwrap();
        r.count += 1;
        if r.count == 1 {
            self.latest.send_replace((self.produce)());
            r.producing = Some(tokio::spawn(self.clone().run()));
        }
        let mut rx = self.latest.subscribe();
        rx.mark_changed();
        Subscription { from: self.clone(), rx }
    }

    async fn run(self: Arc<Self>) {
        loop {
            tokio::time::sleep(self.interval).await;
            let new = (self.produce)();
            self.latest.send_if_modified(|old| {
                let changed = *old != new;
                *old = new;
                changed
            });
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut r = self.from.readers.lock().unwrap();
        r.count -= 1;
        if r.count == 0
            && let Some(p) = r.producing.take()
        {
            p.abort();
        }
    }
}

impl Subscription {
    /// The next payload that differs from the last one returned.
    pub async fn next(&mut self) -> Bytes {
        // The sender is in `from`, so it can't be gone.
        let _ = self.rx.changed().await;
        self.rx.borrow_and_update().clone()
    }

    /// As Server-Sent Events, for payloads without a newline.
    pub fn into_response(mut self) -> Response {
        let feed = async_stream::stream! {
            loop {
                yield Ok::<_, Infallible>(match tokio::time::timeout(KEEP_ALIVE, self.next()).await {
                    Ok(p) => [b"data: ", &p[..], b"\n\n"].concat(),
                    Err(_) => b": keep-alive\n\n".to_vec(),
                });
            }
        };
        let headers = [(header::CONTENT_TYPE, "text/event-stream"), (header::CACHE_CONTROL, "no-store")];
        (headers, [("x-accel-buffering", "no")], Body::from_stream(feed)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering::SeqCst};

    use super::*;

    #[tokio::test]
    async fn readers_share_one_producer() {
        let ms = Duration::from_millis;
        let (calls, value) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicU8::new(b'0')));
        let (c, v) = (calls.clone(), value.clone());
        let b = Broadcaster::new(ms(10), move || {
            c.fetch_add(1, SeqCst);
            Bytes::from(vec![v.load(SeqCst)])
        });
        tokio::time::sleep(ms(40)).await;
        assert_eq!(calls.load(SeqCst), 0, "nobody's reading");

        let (mut one, mut two) = (b.subscribe(), b.subscribe());
        assert_eq!((one.next().await, two.next().await), ("0".into(), "0".into()));
        let before = calls.load(SeqCst);
        assert!(tokio::time::timeout(ms(105), one.next()).await.is_err(), "nothing changed");
        // One per tick rather than per reader; a busy machine misses some.
        assert!((1..=13).contains(&(calls.load(SeqCst) - before)));
        value.store(b'1', SeqCst);
        assert_eq!((one.next().await, two.next().await), ("1".into(), "1".into()));
        let mut late = b.subscribe();
        assert_eq!(late.next().await, "1");

        drop((one, two, late));
        let after = calls.load(SeqCst);
        tokio::time::sleep(ms(50)).await;
        assert_eq!(calls.load(SeqCst), after);
        value.store(b'2', SeqCst);
        assert_eq!(b.subscribe().next().await, "2");
    }
}
