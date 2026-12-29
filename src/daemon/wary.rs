//! Sites that took godl for a bot. Asking them again at once only makes it
//! worse, so what's still wanted from one waits. Then one download is tried,
//! and only if that works do the others go on, a few at a time at first.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

use chrono::{DateTime, Local, TimeZone};
use serde::{Deserialize, Serialize};

use super::{Daemon, hold::Hold, jobs::start_over};
use crate::{
    refusal::{self, Refused},
    store::{Job, JobStatus, JobType, follow::Follow},
};

/// Where it's kept, so that a restart doesn't ask the site again.
const KEY: &str = "refused_as_bot";
/// The longest wait, in first ones: six hours.
const LONGEST: u32 = 24;
/// Once so many have worked, a site is like any other again.
const ENOUGH: usize = 4;
/// A refusal this long after the last try is a new one.
const FORGET: i64 = 24 * 3600 * 1000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Site {
    /// Nothing is asked of it before then, in Unix milliseconds.
    until: i64,
    /// How often in a row it has refused.
    times: u32,
    /// How many have worked since the last time.
    went: usize,
    /// When that was.
    last: i64,
    /// Those that are being downloaded from it.
    #[serde(skip)]
    going: HashSet<String>,
}

#[derive(Default)]
pub(super) struct Wary {
    sites: Mutex<BTreeMap<String, Site>>,
    /// Jobs that the user wants tried again right away, and their sites.
    asked: Mutex<HashMap<String, String>>,
    /// There may be jobs with [`crate::store::JobOptions::again`].
    again: AtomicBool,
}

fn now() -> i64 {
    Local::now().timestamp_millis()
}

fn time(ms: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ms).single()
}

/// 1x, 3x, 9x, … the first wait, up to the longest.
fn wait(first: Duration, times: u32) -> i64 {
    first.saturating_mul(3u32.saturating_pow(times.saturating_sub(1)).min(LONGEST)).as_millis() as i64
}

impl Wary {
    pub fn load(saved: &str) -> Self {
        // One that can't be read is as good as none.
        let sites = serde_json::from_str(saved).unwrap_or_default();
        Self { sites: Mutex::new(sites), again: AtomicBool::new(true), ..Default::default() }
    }

    /// Until when a site is left alone, if it still is.
    fn until(&self, link: &str) -> Option<i64> {
        let sites = self.sites.lock().unwrap();
        if sites.is_empty() {
            return None;
        }
        sites.get(&refusal::host(link)?).map(|s| s.until).filter(|until| *until > now())
    }

    fn hold(&self, j: &Job) -> Option<Hold> {
        let sites = self.sites.lock().unwrap();
        if j.kind != JobType::Social || j.options.now || sites.is_empty() {
            return None;
        }
        let s = sites.get(&refusal::host(&j.source)?)?;
        if s.until > now() && !self.asked.lock().unwrap().contains_key(&j.id) {
            return Some(Hold::Bot(time(s.until)));
        }
        (s.going.len() > s.went).then_some(Hold::Bot(None))
    }

    /// How long until the first of them may be tried again.
    pub fn next(&self) -> Option<Duration> {
        let now = now();
        let waits = self.sites.lock().unwrap().values().map(|s| s.until - now).filter(|ms| *ms > 0).min()?;
        Some(Duration::from_millis(waits as u64 + 1))
    }

    /// Whether a site has refused since then, in Unix milliseconds.
    fn since(&self, link: &str, then: i64) -> bool {
        refusal::host(link).is_some_and(|h| self.sites.lock().unwrap().get(&h).is_some_and(|s| s.last > then))
    }
}

impl Daemon {
    /// Whether its site is why a job has to wait.
    pub(super) fn held_by_site(&self, j: &Job) -> Option<Hold> {
        self.wary.hold(j)
    }

    fn save_wary(&self, sites: &BTreeMap<String, Site>) {
        let saved = serde_json::to_string(sites).unwrap_or_default();
        if let Err(e) = self.store.set_note(KEY, &saved) {
            crate::log!("noting which sites refuse: {e:#}");
        }
    }

    pub(super) fn load_wary(store: &crate::store::Store) -> Wary {
        Wary::load(&store.note(KEY).ok().flatten().unwrap_or_default())
    }

    /// The user wants this one now, whatever its site said before.
    pub(super) fn ask_at_once(&self, j: &Job) {
        if let Some(site) = refusal::host(&j.source).filter(|_| j.kind == JobType::Social) {
            self.wary.asked.lock().unwrap().insert(j.id.clone(), site);
        }
    }

    /// A job is being started.
    pub(super) fn site_asked(&self, j: &Job) {
        self.wary.asked.lock().unwrap().remove(&j.id);
        if j.kind == JobType::Social
            && let Some(site) = refusal::host(&j.source)
            && let Some(s) = self.wary.sites.lock().unwrap().get_mut(&site)
        {
            s.going.insert(j.id.clone());
        }
    }

    /// Notes that a site refused, and says whether that's news.
    pub(super) fn site_refused(&self, link: &str, job: &str) -> bool {
        let Some(site) = refusal::host(link) else { return false };
        let mut sites = self.wary.sites.lock().unwrap();
        let (s, now) = (sites.entry(site.clone()).or_default(), now());
        s.going.remove(job);
        if s.until < now - FORGET {
            s.times = 0;
        }
        let news = s.times == 0;
        // What was under way with the one that was refused says nothing new.
        if s.until <= now {
            s.times += 1;
            s.until = now + wait(self.timing.bot, s.times);
        }
        (s.went, s.last) = (0, now);
        self.wary.asked.lock().unwrap().retain(|_, of| *of != site);
        self.save_wary(&sites);
        news
    }

    /// A job came to an end that its site had no part in, or it worked.
    pub(super) fn site_let_go(&self, j: &Job) {
        let Some(site) = refusal::host(&j.source).filter(|_| j.kind == JobType::Social) else { return };
        let mut sites = self.wary.sites.lock().unwrap();
        // One that began before the site refused proves nothing.
        let Some(s) = sites.get_mut(&site).filter(|s| s.going.contains(&j.id)) else { return };
        s.going.remove(&j.id);
        if j.status == JobStatus::Completed {
            s.went += 1;
            s.until = s.until.min(now());
            if s.went >= ENOUGH {
                sites.remove(&site);
            }
            self.save_wary(&sites);
        }
    }

    /// All sites may be asked again, one download at a time: something was
    /// changed that they may answer differently to.
    pub(super) fn ask_sites_again(&self, afresh: bool) {
        {
            let mut sites = self.wary.sites.lock().unwrap();
            for s in sites.values_mut() {
                s.until = s.until.min(now());
                if afresh {
                    s.times = 0;
                }
            }
            self.save_wary(&sites);
        }
        self.wary.again.store(true, Relaxed);
    }

    /// Whether some that failed are tried again once their site can be asked.
    pub(super) fn some_again(&self) -> bool {
        self.wary.again.load(Relaxed)
    }

    pub(super) fn try_later(&self) {
        self.wary.again.store(true, Relaxed);
    }

    /// Puts those that failed back in the queue whose site can be asked
    /// again: all of them once it has let one through, and until then one,
    /// if no other is waiting to be that.
    pub(super) fn requeue(&self) {
        if !self.some_again() {
            return;
        }
        let Ok(jobs) = self.store.jobs() else { return };
        let mut later: Vec<&Job> = jobs.iter().filter(|j| j.status == JobStatus::Failed && j.options.again).collect();
        if later.is_empty() {
            return self.wary.again.store(false, Relaxed);
        }
        // Not always the same one, should it be refused for itself.
        later.sort_by_key(|j| j.updated_at);
        let mut one = HashSet::new();
        for j in later {
            let site = refusal::host(&j.source).unwrap_or_default();
            let now = now();
            let ready = match self.wary.sites.lock().unwrap().get(&site) {
                None => true,
                Some(s) if s.until > now => false,
                Some(s) if s.went > 0 => true,
                Some(s) => {
                    let another = |o: &Job| o.status == JobStatus::Queued && refusal::host(&o.source).as_ref() == Some(&site);
                    s.going.is_empty() && !jobs.iter().any(another) && one.insert(site.clone())
                }
            };
            if ready {
                let _ = self.store.modify_job(&j.id, |j| {
                    start_over(j);
                    j.options.now = false;
                });
            }
        }
    }

    /// The seconds until a failed job may be tried again. By the minute, so
    /// that whoever watches isn't told every second for hours.
    pub(super) fn again_in(&self, j: &Job) -> Option<u64> {
        let until = self.wary.until(&j.source).filter(|_| j.status == JobStatus::Failed && j.options.again)?;
        let s = ((until - now()) / 1000).max(0) as u64 + 1;
        Some(if s > 100 { s.div_ceil(60) * 60 } else { s })
    }

    /// Tries everything again that a site refused, and says which.
    pub(super) fn retry_refused(self: &Arc<Self>) -> anyhow::Result<Vec<Job>> {
        let mut all = vec![];
        for j in self.store.jobs()?.into_iter().rev().filter(|j| refusal::of_job(j).is_some()) {
            all.push(self.store.modify_job(&j.id, |j| {
                start_over(j);
                j.options.now = false;
                j.retry_count = 0;
            })?);
        }
        self.ask_sites_again(false);
        self.start_queued();
        Ok(all)
    }

    /// When to look at one that's followed instead, in Unix time, if its site
    /// isn't to be asked now, and why.
    pub(super) fn look_later(&self, f: &Follow) -> Option<(i64, String)> {
        if let Some(until) = self.wary.until(&f.link) {
            let when = time(until)?;
            return Some((until / 1000 + 1, why(&f.link, Some(when), Local::now())));
        }
        // A download is finding out whether it can be.
        let site = refusal::host(&f.link)?;
        let trying = self.wary.sites.lock().unwrap().get(&site).is_some_and(|s| s.going.len() > s.went);
        trying.then(|| (now() / 1000 + 60, f.error.clone()))
    }

    /// Whether the site of one that's followed has refused since a time, in
    /// Unix milliseconds.
    pub(super) fn refused_since(&self, f: &Follow, then: i64) -> bool {
        self.wary.since(&f.link, then)
    }

    /// Of a job that's come to its end: which refusal it is, if it's one.
    pub(super) fn refusal(j: &Job, error: &anyhow::Error) -> Option<Refused> {
        (j.kind == JobType::Social).then(|| refusal::of(&format!("{error:#}"))).flatten()
    }
}

/// "waiting: YouTube took godl for a bot. Next try at 6:40 PM".
pub(super) fn waiting(link: &str, until: Option<DateTime<Local>>, now: DateTime<Local>) -> String {
    format!("waiting: {}", why(link, until, now))
}

fn why(link: &str, until: Option<DateTime<Local>>, now: DateTime<Local>) -> String {
    format!("{} took godl for a bot. {}", refusal::called_at(link), Hold::Bot(until).words(now))
}

#[cfg(all(test, unix))]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    use super::{
        super::{
            Cmd, Request,
            tests::{Rig, rig_with_bot},
        },
        *,
    };

    /// Stands in for yt-dlp: refuses while there's a file "bot", and takes as
    /// long over it as there's one named "slow".
    const SITE: &str = r#"#!/bin/sh
dir=${0%/*}
for link; do :; done
echo "$link $*" >>"$dir/asked"
while [ -e "$dir/slow" ]; do sleep 0.02; done
case $link in
*private*) echo 'ERROR: [youtube] p: Private video. Use --cookies-from-browser or --cookies' >&2; exit 1 ;;
esac
if [ -e "$dir/bot" ]; then
    echo 'ERROR: [youtube] a: Sign in to confirm you’re not a bot. Use --cookies-from-browser or --cookies for the authentication' >&2
    exit 1
fi
echo x >"$dir/out/${link##*/}"
echo "GODLFILE MoveFiles $dir/out/${link##*/}"
"#;

    async fn site(bot: Duration) -> Rig {
        let rig = rig_with_bot(bot).await;
        let exe = rig.dir.path().join("yt-dlp");
        fs::write(&exe, SITE).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        rig.follower.exe.set(exe).unwrap();
        rig.set(|s| s.auto_retry = false);
        tokio::spawn(Arc::clone(&rig).keep_hours());
        rig
    }

    fn put(rig: &Rig, name: &str, there: bool) {
        let p = rig.dir.path().join(name);
        if there { fs::write(p, "").unwrap() } else { fs::remove_file(p).unwrap() }
    }

    fn asked(rig: &Rig) -> Vec<String> {
        let all = fs::read_to_string(rig.dir.path().join("asked")).unwrap_or_default();
        all.lines().map(|l| l.split(' ').next().unwrap().rsplit('/').next().unwrap().to_string()).collect()
    }

    async fn add(rig: &Rig, link: &str) -> String {
        let out = rig.dir.path().join("out");
        rig.add(Cmd::AddSocial, link, Path::new(&out), |_| {}).await
    }

    async fn status(rig: &Rig, id: &str, s: JobStatus) {
        rig.until(id, &format!("was {s}"), |v| v.job.status == s && rig.runtime(id).is_none()).await;
    }

    const LONG: Duration = Duration::from_secs(900);

    #[test]
    fn waits_longer_each_time() {
        let first = Duration::from_secs(900);
        let minutes: Vec<_> = [1, 2, 3, 4, 90].map(|n| wait(first, n) / 60_000).into();
        assert_eq!(minutes, [15, 45, 135, 360, 360]);
    }

    #[test]
    fn says_why_it_waits() {
        let now = Local.with_ymd_and_hms(2026, 6, 3, 18, 0, 0).unwrap();
        let at = |m| Some(now + chrono::Duration::minutes(m));
        let yt = "https://youtu.be/a";
        assert_eq!(waiting(yt, at(40), now), "waiting: YouTube took godl for a bot. Next try at 6:40 PM");
        assert_eq!(waiting(yt, at(400), now), "waiting: YouTube took godl for a bot. Next try tomorrow at 12:40 AM");
        assert_eq!(waiting("https://vimeo.com/1", None, now), "waiting: Vimeo took godl for a bot. Trying one first");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refusal_holds_back_that_site_only() {
        let rig = site(LONG).await;
        put(&rig, "bot", true);
        let first = add(&rig, "https://www.youtube.com/1").await;
        status(&rig, &first, JobStatus::Failed).await;
        let next = add(&rig, "https://youtu.be/2").await;
        let v = rig.until(&next, "waited", |v| v.due > 0).await;
        assert!(v.job.status == JobStatus::Queued && v.phase.starts_with("waiting: YouTube took godl for a bot. Next try "), "{v:?}");
        assert!((v.due - Local::now().timestamp() - 900).abs() < 5);
        put(&rig, "bot", false);
        let other = add(&rig, "https://vimeo.com/3").await;
        status(&rig, &other, JobStatus::Completed).await;
        assert_eq!(asked(&rig), ["1", "3"]);
        // It's still so after a restart.
        let again = Wary::load(&rig.store.note(KEY).unwrap().unwrap());
        assert!(again.hold(&rig.store.job(&next).unwrap()).is_some() && again.next().unwrap() > Duration::from_secs(800));
        // Wanted by hand, it doesn't wait, and the one before isn't touched.
        assert!(rig.handle(Request::job(Cmd::Resume, &next)).await.ok);
        status(&rig, &next, JobStatus::Completed).await;
        assert_eq!(rig.store.job(&first).unwrap().status, JobStatus::Failed);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_is_tried_and_then_the_rest() {
        let rig = site(Duration::from_millis(300)).await;
        put(&rig, "bot", true);
        let first = add(&rig, "https://youtube.com/0").await;
        status(&rig, &first, JobStatus::Failed).await;
        let mut ids = vec![];
        for n in 1..=6 {
            ids.push(add(&rig, &format!("https://youtube.com/{n}")).await);
        }
        // The first of them finds out, and it's refused as well.
        status(&rig, &ids[0], JobStatus::Failed).await;
        assert_eq!(asked(&rig), ["0", "1"]);
        put(&rig, "bot", false);
        put(&rig, "slow", true);
        rig.until(&ids[1], "was tried", |v| v.job.status == JobStatus::Active).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(ids[2..].iter().all(|id| rig.store.job(id).unwrap().status == JobStatus::Queued), "one at a time");
        let v = rig.view(rig.store.job(&ids[2]).unwrap());
        assert_eq!((v.due, v.phase.as_str()), (0, "waiting: YouTube took godl for a bot. Trying one first"));
        put(&rig, "slow", false);
        for id in &ids[1..] {
            status(&rig, id, JobStatus::Completed).await;
        }
        assert!(rig.wary.sites.lock().unwrap().is_empty(), "it's like any other again");
        // Nobody asked for those that had failed.
        assert!([&first, &ids[0]].iter().all(|id| rig.store.job(id).unwrap().status == JobStatus::Failed));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn trying_again_by_itself_waits_for_the_site() {
        let rig = site(Duration::from_millis(400)).await;
        rig.set(|s| (s.auto_retry, s.auto_retry_max_attempts) = (true, 1));
        put(&rig, "bot", true);
        let id = add(&rig, "https://youtube.com/1").await;
        let v = rig.until(&id, "failed", |v| v.job.status == JobStatus::Failed && v.retry_in > 0).await;
        assert!(v.job.retry_count == 0 && !v.job.error_msg.contains("auto-retry"), "{v:?}");
        // More often than the setting says, but not more than the site bears.
        let start = std::time::Instant::now();
        while asked(&rig).len() < 3 {
            assert!(start.elapsed() < Duration::from_secs(15));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(start.elapsed() > Duration::from_millis(1300), "{:?}", start.elapsed());
        put(&rig, "bot", false);
        status(&rig, &id, JobStatus::Completed).await;
        // One that needs an account isn't tried again at all.
        let id = add(&rig, "https://youtube.com/private").await;
        status(&rig, &id, JobStatus::Failed).await;
        let v = rig.view(rig.store.job(&id).unwrap());
        assert!(v.retry_in == 0 && !v.job.options.again && !v.job.error_msg.contains("auto-retry"), "{v:?}");
        assert_eq!(asked(&rig).iter().filter(|l| *l == "private").count(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn all_that_was_refused_again() {
        let rig = site(LONG).await;
        put(&rig, "bot", true);
        put(&rig, "slow", true);
        let mut ids = vec![];
        for n in ["1", "2", "private"] {
            ids.push(add(&rig, &format!("https://youtube.com/{n}")).await);
        }
        rig.until(&ids[2], "started", |v| v.job.status == JobStatus::Active).await;
        put(&rig, "slow", false);
        for id in &ids {
            status(&rig, id, JobStatus::Failed).await;
        }
        assert_eq!(rig.wary.sites.lock().unwrap()["youtube.com"].times, 1, "they were all under way");
        put(&rig, "bot", false);
        let r = rig.handle(Request::new(Cmd::RetryRefused)).await;
        assert!(r.ok && r.jobs.len() == 3, "{r:?}");
        for id in &ids[..2] {
            status(&rig, id, JobStatus::Completed).await;
        }
        status(&rig, &ids[2], JobStatus::Failed).await;
        // By itself, too, one that failed is tried at once.
        put(&rig, "bot", true);
        let id = add(&rig, "https://youtube.com/4").await;
        status(&rig, &id, JobStatus::Failed).await;
        put(&rig, "bot", false);
        assert!(rig.handle(Request::job(Cmd::Retry, &id)).await.ok);
        status(&rig, &id, JobStatus::Completed).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_browser_chosen_is_used_at_once() {
        let rig = site(LONG).await;
        put(&rig, "bot", true);
        let failed = add(&rig, "https://youtube.com/1").await;
        status(&rig, &failed, JobStatus::Failed).await;
        let next = add(&rig, "https://youtube.com/2").await;
        put(&rig, "bot", false);
        let with = |b: &str| crate::store::Settings { sign_in_with: b.into(), ..rig.settings() };
        for wrong in ["netscape", "firefox:/etc", "--exec", "Firefox"] {
            assert!(rig.apply_settings(with(wrong)).await.is_err(), "{wrong}");
        }
        rig.apply_settings(with("safari")).await.unwrap();
        status(&rig, &next, JobStatus::Completed).await;
        assert_eq!(rig.store.job(&failed).unwrap().status, JobStatus::Failed);
        let own = rig
            .add(Cmd::AddSocial, "https://youtube.com/3", &rig.dir.path().join("out"), |r| r.options.cookies_file = "/c.txt".into())
            .await;
        status(&rig, &own, JobStatus::Completed).await;
        let all = fs::read_to_string(rig.dir.path().join("asked")).unwrap();
        let browser = |n: usize| all.lines().nth(n).unwrap().contains("--cookies-from-browser safari");
        assert_eq!([0, 1, 2].map(browser), [false, true, false], "{all}");
    }
}
