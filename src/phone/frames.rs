//! Pictures of films that Android makes: godl waits here for them, and a
//! thread of the app's for something to do.

use std::{collections::VecDeque, path::Path, sync::Condvar};

use tokio::sync::oneshot;

use super::*;

const TAKES: Duration = Duration::from_secs(30);

struct Wanted {
    film: String,
    out: String,
    done: oneshot::Sender<()>,
}

static WAITING: Mutex<VecDeque<Wanted>> = Mutex::new(VecDeque::new());
static UNDER_WAY: Mutex<Vec<Wanted>> = Mutex::new(vec![]);
static MORE: Condvar = Condvar::new();

/// Returns once there's a picture of `film` in `out`, if there can be one.
pub async fn make(film: &Path, out: &Path) -> Result<()> {
    let (done, made) = oneshot::channel();
    lock(&WAITING).push_back(Wanted { film: paths::to_string(film), out: paths::to_string(out), done });
    MORE.notify_one();
    tokio::time::timeout(TAKES, made).await.context("the picture takes too long")?.context("no picture was made")
}

/// Waits for the next one: where it goes, and the film.
pub fn next() -> String {
    let mut all = lock(&WAITING);
    loop {
        match all.pop_front() {
            // Nobody waits for it any more.
            Some(w) if w.done.is_closed() => {}
            Some(w) => {
                let said = format!("{}\n{}", w.out, w.film);
                lock(&UNDER_WAY).push(w);
                return said;
            }
            None => all = MORE.wait(all).unwrap_or_else(|e| e.into_inner()),
        }
    }
}

pub fn made(out: &str) {
    let mut all = lock(&UNDER_WAY);
    while let Some(at) = all.iter().position(|w| w.out == out) {
        let _ = all.swap_remove(at).done.send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn asks_the_app_and_waits_for_it() {
        let app = std::thread::spawn(|| {
            let said = next();
            assert_eq!(said, "/o.jpg\n/a\nb.mkv");
            made("/o.jpg");
        });
        make(Path::new("/a\nb.mkv"), Path::new("/o.jpg")).await.unwrap();
        app.join().unwrap();
    }
}
