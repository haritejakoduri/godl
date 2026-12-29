//! Two of them on one machine, and those who'd like to come between.

use std::sync::atomic::AtomicUsize;
use std::{fs, sync::atomic::Ordering};

use super::*;

struct Side {
    d: Arc<Devices>,
    host: Arc<Fake>,
    dir: tempfile::TempDir,
}

/// From whom, what, whether it's a folder, how many files, how big.
type Landed = (String, String, bool, usize, u64);

#[derive(Default)]
struct Fake {
    into: PathBuf,
    landed: Mutex<Vec<Landed>>,
    links: Mutex<Vec<Link>>,
    told: AtomicUsize,
}

impl Host for Fake {
    fn folder(&self) -> Result<PathBuf> {
        Ok(self.into.clone())
    }
    fn landed(&self, from: &str, path: &Path, folder: bool, files: usize, size: u64) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        self.landed.lock().unwrap().push((from.into(), name, folder, files, size));
    }
    fn link(&self, link: Link) -> BoxFuture<'static, Result<()>> {
        let r = if link.url.contains("refuse") { Err(anyhow!("not today")) } else { Ok(()) };
        self.links.lock().unwrap().push(link);
        Box::pin(async move { r })
    }
    fn tell(&self, _: String, _: String) {
        self.told.fetch_add(1, Ordering::SeqCst);
    }
}

async fn side(name: &str) -> Side {
    let dir = tempfile::tempdir().unwrap();
    let into = dir.path().join("in");
    fs::create_dir(&into).unwrap();
    let host = Arc::new(Fake { into, ..Default::default() });
    let d = Devices::open(dir.path(), &dir.path().join("godl.db")).unwrap();
    d.rename(name);
    d.start(host.clone()).await;
    d.switch(true).await.unwrap();
    Side { d, host, dir }
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(20), "never {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

impl Side {
    fn at(&self) -> String {
        format!("127.0.0.1:{}", self.d.view().port)
    }
    fn id(&self) -> String {
        self.d.id.print.to_string()
    }
    fn number(&self) -> String {
        self.d.view().pairing.map(|p| p.number).unwrap_or_default()
    }
    fn stage(&self) -> Option<Stage> {
        self.d.view().pairing.map(|p| p.stage)
    }
    fn state(&self, id: &str) -> Option<State> {
        self.d.inner().moves.iter().find(|m| m.id == id).map(|m| m.state)
    }
    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let p = self.dir.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, data).unwrap();
        p
    }
    fn here(&self, name: &str) -> Vec<u8> {
        fs::read(self.host.into.join(name)).unwrap_or_default()
    }
    fn names(&self) -> Vec<String> {
        let mut all: Vec<_> = fs::read_dir(&self.host.into).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }
}

async fn compare(a: &Side, b: &Side) {
    a.d.connect("", &b.at()).await.unwrap();
    until("compared", || a.stage() == Some(Stage::Compare) && b.stage() == Some(Stage::Compare)).await;
}

async fn pair_up(a: &Side, b: &Side) {
    compare(a, b).await;
    a.d.same(true).unwrap();
    b.d.same(true).unwrap();
    until("connected", || a.d.view().list.len() == 1 && b.d.view().list.len() == 1).await;
    until("over", || a.stage() == Some(Stage::Done) && b.stage() == Some(Stage::Done)).await;
}

fn data(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i / 253 + i) as u8).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn both_have_to_say_yes() {
    let (a, b) = (side("Phone").await, side("Laptop").await);
    compare(&a, &b).await;
    assert_eq!((a.number(), a.number().len()), (b.number(), 6));
    assert_eq!((&a.d.view().pairing.unwrap().name[..], &b.d.view().pairing.unwrap().name[..]), ("Laptop", "Phone"));
    assert_eq!(b.host.told.load(Ordering::SeqCst), 1);
    a.d.same(true).unwrap();
    until("waiting", || a.stage() == Some(Stage::Waiting)).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(a.d.view().list.is_empty() && b.d.view().list.is_empty(), "one yes isn't enough");
    b.d.same(false).unwrap();
    until("refused", || a.stage() == Some(Stage::Failed)).await;
    assert_eq!(a.d.view().pairing.unwrap().why, "The other device said no.");
    until("cleared", || b.stage().is_none()).await;
    a.d.same(false).unwrap(); // seen
    assert!(a.stage().is_none());

    // Who was told no doesn't get to ask again at once.
    let e = a.d.connect("", &b.at()).await.unwrap_err().to_string();
    assert!(e.contains("asked too often"), "{e}");
    b.d.inner().refused.clear();
    pair_up(&a, &b).await;
    assert_eq!((&a.d.view().list[0].name[..], a.d.view().list[0].near), ("Laptop", true));

    // And it's kept.
    let again = Devices::open(a.dir.path(), &a.dir.path().join("godl.db")).unwrap();
    assert_eq!((again.view().list[0].id.clone(), again.view().on, again.view().name), (b.id(), true, "Phone".into()));
}

/// Someone who answers for each to the other shows each another number.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_is_between_them_shows_in_the_number() {
    let (a, b, m) = (side("Phone").await, side("Laptop").await, side("Laptop").await);
    a.d.connect("", &m.at()).await.unwrap();
    until("asked", || m.stage() == Some(Stage::Compare)).await;
    let first = a.number();
    m.d.inner().pairing = None;
    m.d.connect("", &b.at()).await.unwrap();
    until("asked too", || b.stage() == Some(Stage::Compare)).await;
    // The same by chance once in a million.
    assert_ne!(first, b.number());
    // Whoever is told no by the comparing has nothing.
    a.d.same(false).unwrap();
    b.d.same(false).unwrap();
    until("ended", || b.stage().is_none()).await;
    assert!(a.d.view().list.is_empty() && b.d.view().list.is_empty() && m.d.view().list.is_empty());
}

/// Its part mustn't be changed once it has heard the other's.
#[tokio::test(flavor = "multi_thread")]
async fn a_part_that_was_changed_is_refused() {
    let (b, m) = (side("Laptop").await, side("M").await);
    let mut line = Line::call(&m.d.id, &b.at(), None).await.unwrap();
    let commit = pair::commit(m.d.id.print, line.who, &pair::nonce()).unwrap();
    line.say(&Say::Pair { me: m.d.me(), commit }).await.unwrap();
    assert!(matches!(line.hear().await.unwrap(), Say::Part { .. }));
    assert!(b.d.view().pairing.is_none(), "nothing to see before there's a number");
    line.say(&Say::Reveal { nonce: pair::nonce() }).await.unwrap();
    assert!(line.hear().await.is_err());
    until("over", || b.d.inner().pairing.is_none()).await;
    assert_eq!(b.host.told.load(Ordering::SeqCst), 0);
    // Nor may it try again and again.
    let mut line = Line::call(&m.d.id, &b.at(), None).await.unwrap();
    line.say(&Say::Pair { me: m.d.me(), commit: String::new() }).await.unwrap();
    assert!(matches!(line.hear().await.unwrap(), Say::No { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_get_nothing() {
    let (b, m) = (side("Laptop").await, side("M").await);
    let offer = || Say::Offer { id: "0011223344556677".into(), name: "x".into(), folder: false, count: 1, size: 1 };
    let mut line = Line::call(&m.d.id, &b.at(), None).await.unwrap();
    line.say(&offer()).await.unwrap();
    assert!(line.hear().await.is_err());
    let mut line = Line::call(&m.d.id, &b.at(), None).await.unwrap();
    line.say(&Say::Hello { me: m.d.me() }).await.unwrap();
    assert!(matches!(line.hear().await.unwrap(), Say::Stranger));
    let _ = line.say(&offer()).await;
    assert!(line.hear().await.is_err());
    assert!(b.names().is_empty() && b.d.view().moves.is_empty());

    // Another key than the one that's expected isn't spoken to at all.
    assert!(Line::call(&m.d.id, &b.at(), Some(Print([7; 32]))).await.is_err());
    // Without a certificate there's no connection either.
    let c = reqwest::Client::builder().danger_accept_invalid_certs(true).build().unwrap();
    assert!(c.get(format!("https://{}/", b.at())).send().await.is_err());
    // Nor while it's off.
    let at = b.at();
    b.d.switch(false).await.unwrap();
    until("closed", || std::net::TcpStream::connect(&at).is_err()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_folders_and_links_arrive() {
    let (a, b) = (side("Phone").await, side("Laptop").await);
    pair_up(&a, &b).await;
    let big = data(3_000_000);
    let f = a.file("Holiday.mp4", &big);
    let to = b.id();
    let one = a.d.send(&to, &f, None).unwrap();
    until("sent", || a.state(&one) == Some(State::Done)).await;
    assert!(b.here("Holiday.mp4") == big);
    a.d.send(&to, &f, None).unwrap();
    until("sent twice", || b.names() == ["Holiday (2).mp4", "Holiday.mp4"]).await;

    a.file("Trip/a.txt", b"a");
    a.file("Trip/day 1/b.jpg", &data(70_000));
    a.file("Trip/empty", b"");
    a.file("Trip/x.godl", b"");
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/passwd", a.dir.path().join("Trip/link")).unwrap();
    let trip = a.d.send(&to, &a.dir.path().join("Trip"), None).unwrap();
    until("sent", || a.state(&trip) == Some(State::Done)).await;
    assert_eq!((b.here("Trip/a.txt"), b.here("Trip/day 1/b.jpg")), (b"a".to_vec(), data(70_000)));
    assert!(b.host.into.join("Trip/empty").exists() && !b.host.into.join("Trip/link").exists());
    let landed = b.host.landed.lock().unwrap().last().unwrap().clone();
    assert_eq!((&landed.0[..], &landed.1[..], landed.2), ("Phone", "Trip", true));
    assert!(b.names().iter().all(|n| !n.starts_with('.')), "{:?}", b.names());

    let link = |url: &str| Link { url: url.into(), title: "A talk".into(), video: true };
    let l = a.d.send_link(&to, link("https://x/talk")).unwrap();
    until("sent", || a.state(&l) == Some(State::Done)).await;
    assert_eq!(*b.host.links.lock().unwrap(), [link("https://x/talk")]);
    let l = a.d.send_link(&to, link("https://x/refuse")).unwrap();
    until("refused", || a.state(&l) == Some(State::Failed)).await;
    assert_eq!(a.d.view().moves.last().unwrap().why, "not today");
    assert!(a.d.send_link(&to, link("/etc/passwd")).is_err() && a.d.send_link(&to, link("file:///x")).is_err());

    // Back the other way over the same acquaintance.
    let back = b.d.send(&a.id(), &b.host.into.join("Holiday.mp4"), None).unwrap();
    until("sent back", || b.state(&back) == Some(State::Done)).await;
    assert!(a.here("Holiday.mp4") == big);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_away_device_gets_it_when_its_back() {
    let (a, b) = (side("Phone").await, side("Laptop").await);
    pair_up(&a, &b).await;
    b.d.switch(false).await.unwrap();
    let one = a.d.send(&b.id(), &a.file("a.txt", b"hello"), None).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(a.state(&one), Some(State::Waiting));
    // Kept over a restart.
    let kept = Devices::open(a.dir.path(), &a.dir.path().join("godl.db")).unwrap();
    assert_eq!(kept.view().moves[0].state, State::Waiting);
    drop(kept);

    // It's back at another place, and says so.
    b.d.switch(true).await.unwrap();
    let notice = b.d.notice(true);
    assert!(a.d.heard(&notice, "127.0.0.1:5".parse().unwrap()).is_some());
    until("sent", || a.state(&one) == Some(State::Done)).await;
    assert_eq!(b.here("a.txt"), b"hello");
}

/// Half of it is there already, and is only added up.
#[tokio::test(flavor = "multi_thread")]
async fn goes_on_where_it_was_cut() {
    let (a, b) = (side("Phone").await, side("Laptop").await);
    pair_up(&a, &b).await;
    let all = data(2_000_000);
    let half = |id: &str, part: &[u8]| {
        let shop = b.host.into.join(format!(".godl-{id}"));
        fs::create_dir_all(&shop).unwrap();
        fs::write(shop.join("film.mp4"), part).unwrap();
    };
    b.d.switch(false).await.unwrap();
    let f = a.file("film.mp4", &all);
    let good = a.d.send(&b.id(), &f, None).unwrap();
    let bad = a.d.send(&b.id(), &f, None).unwrap();
    half(&good, &all[..1_500_000]);
    half(&bad, &[9; 1000]);
    b.d.switch(true).await.unwrap();
    a.d.heard(&b.d.notice(false), "127.0.0.1:5".parse().unwrap());
    until("sent", || a.state(&good) == Some(State::Done) && a.state(&bad) == Some(State::Done)).await;
    assert!(b.here("film.mp4") == all && b.here("film (2).mp4") == all, "what didn't add up came once more");
}

/// Cut off for real, in the middle of a file.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_in_the_middle() {
    let (a, b) = (side("Phone").await, side("Laptop").await);
    pair_up(&a, &b).await;
    let all = data(1_000_000);
    let id = "00112233445566aa".to_string();
    let hello = Say::Hello { me: a.d.me() };
    let offer = Say::Offer { id: id.clone(), name: "f".into(), folder: false, count: 1, size: 1_000_000 };
    let begin = async || {
        let mut l = Line::call(&a.d.id, &b.at(), Some(b.d.id.print)).await.unwrap();
        l.say(&hello).await.unwrap();
        l.hear().await.unwrap();
        l.say(&offer).await.unwrap();
        assert!(matches!(l.hear().await.unwrap(), Say::Ok));
        l.say(&Say::File { path: String::new(), size: 1_000_000 }).await.unwrap();
        let Say::From { at } = l.hear().await.unwrap() else { panic!() };
        (l, at as usize)
    };
    use tokio::io::AsyncWriteExt;
    let (mut l, at) = begin().await;
    assert_eq!(at, 0);
    l.io.write_all(&all[..400_000]).await.unwrap();
    l.io.flush().await.unwrap();
    until("begun", || b.d.view().moves.iter().any(|m| m.done == 400_000)).await;
    // Not closed: as after the Wi-Fi went. The next takes its place.
    let (mut l2, at) = begin().await;
    assert_eq!(at, 400_000);
    l2.io.write_all(&all[at..]).await.unwrap();
    l2.say(&Say::Sum { sha256: hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&all)) }).await.unwrap();
    assert!(matches!(l2.hear().await.unwrap(), Say::Ok));
    l2.say(&Say::All).await.unwrap();
    assert!(matches!(l2.hear().await.unwrap(), Say::Ok));
    assert!(b.here("f") == all);
    // Offered again, as after an answer that was lost.
    l2.say(&offer).await.unwrap();
    assert!(matches!(l2.hear().await.unwrap(), Say::Have));
    drop(l);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_device_can_only_hand_things_over() {
    let (a, b) = (side("Phone").await, side("Laptop").await);
    pair_up(&a, &b).await;
    let line = async || {
        let mut l = Line::call(&a.d.id, &b.at(), Some(b.d.id.print)).await.unwrap();
        l.say(&Say::Hello { me: a.d.me() }).await.unwrap();
        l.hear().await.unwrap();
        l
    };
    let offer = |name: &str, count, size| Say::Offer { id: Devices::new_id(), name: name.into(), folder: true, count, size };
    let refused = async |mut l: Line, s: Say| {
        l.say(&s).await.unwrap();
        !matches!(l.hear().await, Ok(Say::Ok | Say::From { .. }))
    };
    assert!(refused(line().await, offer("..", 1, 1)).await);
    assert!(refused(line().await, offer("a", usize::MAX, 1)).await);
    let own = b.d.send(&a.id(), &b.file("own", b"x"), None).unwrap();
    until("sent", || b.state(&own) == Some(State::Done)).await;
    let theirs = Say::Offer { id: own, name: "x".into(), folder: false, count: 1, size: 1 };
    assert!(refused(line().await, theirs).await, "its own list isn't to be touched");
    let evil = Say::Link { id: Devices::new_id(), url: "/etc/passwd".into(), title: String::new(), video: false };
    assert!(refused(line().await, evil).await);
    for path in ["../../x", "..", ""] {
        let mut l = line().await;
        l.say(&offer("a", 1, 5)).await.unwrap();
        assert!(matches!(l.hear().await.unwrap(), Say::Ok));
        assert!(refused(l, Say::File { path: path.into(), size: 1 }).await, "{path}");
    }
    let mut l = line().await;
    l.say(&offer("a", 1, 5)).await.unwrap();
    assert!(matches!(l.hear().await.unwrap(), Say::Ok));
    assert!(refused(l, Say::File { path: "x".into(), size: 6 }).await, "more than was offered");
    assert!(b.host.landed.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_and_disconnecting() {
    let (a, b) = (side("Phone").await, side("Laptop").await);
    pair_up(&a, &b).await;
    // Held up by one that never sends what it announced.
    let mut l = Line::call(&a.d.id, &b.at(), Some(b.d.id.print)).await.unwrap();
    l.say(&Say::Hello { me: a.d.me() }).await.unwrap();
    l.hear().await.unwrap();
    let id = Devices::new_id();
    l.say(&Say::Offer { id: id.clone(), name: "f".into(), folder: false, count: 1, size: 9 }).await.unwrap();
    until("begun", || b.state(&id) == Some(State::Active)).await;
    assert!(b.d.busy());
    b.d.stop_move(&id).unwrap();
    until("cleared", || b.names().is_empty()).await;
    assert_eq!(b.state(&id), Some(State::Stopped));
    b.d.stop_move(&id).unwrap();
    assert_eq!(b.state(&id), None, "off the list");

    let gone = a.d.send(&b.id(), &a.file("gone", b"x"), None).unwrap();
    until("sent", || a.state(&gone) == Some(State::Done)).await;
    // A file that's no longer there says so.
    let p = a.file("moved", b"x");
    b.d.switch(false).await.unwrap();
    let moved = a.d.send(&b.id(), &p, None).unwrap();
    fs::rename(&p, a.dir.path().join("elsewhere")).unwrap();
    b.d.switch(true).await.unwrap();
    a.d.heard(&b.d.notice(false), "127.0.0.1:5".parse().unwrap());
    until("failed", || a.state(&moved) == Some(State::Failed)).await;
    fs::write(&p, b"y").unwrap();
    a.d.again(&moved).unwrap();
    until("sent after all", || b.here("moved") == b"y").await;

    // Cut off at once, and gone on the other side too.
    let mut l = Line::call(&b.d.id, &a.at(), Some(a.d.id.print)).await.unwrap();
    l.say(&Say::Hello { me: b.d.me() }).await.unwrap();
    l.hear().await.unwrap();
    a.d.remove(&b.id()).unwrap();
    assert!(l.hear().await.is_err());
    until("gone there", || b.d.view().list.is_empty()).await;
    assert!(a.d.view().moves.is_empty() && a.d.send(&b.id(), &p, None).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_page_sent_is_cleared_away() {
    let (a, b) = (side("Phone").await, side("Laptop").await);
    pair_up(&a, &b).await;
    let id = Devices::new_id();
    let p = a.file(&format!("outbox/{id}/IMG_1.jpg"), b"pixels");
    a.d.send(&b.id(), &p, Some(id.clone())).unwrap();
    until("sent", || b.here("IMG_1.jpg") == b"pixels" && !a.d.outbox(&id).exists()).await;
    assert_eq!(a.state(&id), Some(State::Done));
    fs::create_dir_all(a.d.outbox("left")).unwrap();
    a.d.tidy_up();
    assert!(!a.d.outbox("left").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn others_nearby_are_seen() {
    let (a, b) = (side("Phone").await, side("Laptop").await);
    let from = "192.168.1.9:5353".parse().unwrap();
    assert!(a.d.heard(&b.d.notice(true), from).is_some(), "asked");
    assert!(a.d.heard(&b.d.notice(false), from).is_none(), "told");
    assert_eq!(a.d.view().found.iter().map(|f| &f.name[..]).collect::<Vec<_>>(), ["Laptop"]);
    assert!(a.d.heard(&a.d.notice(true), from).is_none(), "itself");
    assert!(a.d.heard(&b.d.notice(true), "8.8.8.8:1".parse().unwrap()).is_none(), "from outside");
    assert!(a.d.heard(b"{\"godl\":1}", from).is_none());
    assert!(a.d.connect("", "8.8.8.8").await.unwrap_err().to_string().contains("own network"));
    assert!(a.d.connect("", "laptop").await.is_err());
}
