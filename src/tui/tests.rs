//! The dashboard driven the way a user would: key by key, looking at
//! what's on screen.

use std::path::Path;

use anyhow::anyhow;
use bytes::Bytes;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};

use super::{
    details::Choosing,
    effects::{self, Answer, Ask, Effect},
    model::{Model, Msg, Overlay},
    newjob::{KINDS, Kind, Step},
    page::{HIGHLIGHT, fit, status_style},
    serve,
    settings::{Edit, FIELDS},
    sort::{self, EntrySort, JobSort},
    table::flexible,
};
use crate::{
    connections::{Book, Connection},
    daemon::protocol::{Cmd, FileEntry, JobView, Request, Response},
    fileserver::Share,
    social::PRESETS,
    store::{Job, JobStatus, JobType, Settings},
    testutil,
    webdav::{self, Client, Entry},
};

pub fn job(id: &str, status: JobStatus) -> JobView {
    let mut job = Job::new(id.into(), JobType::Url, format!("https://example.com/{id}"), format!("/d/{id}.bin"));
    job.status = status;
    JobView { job, speed_bps: 0.0, eta_seconds: -1, upload_bps: 0.0, ratio: 0.0, phase: String::new(), retry_in: 0 }
}

fn torrent(id: &str) -> JobView {
    let mut j = job(id, JobStatus::Active);
    (j.job.kind, j.job.source, j.job.output) = (JobType::Torrent, "magnet:?xt=urn:btih:abc".into(), "/home/a/Downloads".into());
    j
}

struct Ui {
    m: Model,
    size: (u16, u16),
    /// Holds connections.json.
    dir: tempfile::TempDir,
}

impl Ui {
    fn new(jobs: Vec<JobView>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut m = Model::new(Book::at(dir.path().join("connections.json")));
        m.anim.off = true;
        let mut ui = Self { m, size: (0, 0), dir };
        ui.resize(140, 30);
        ui.m.update(Msg::Jobs(jobs));
        ui
    }

    fn many(n: usize) -> Self {
        Self::new((0..n).map(|i| job(&format!("job{i}"), JobStatus::Paused)).collect())
    }

    fn resize(&mut self, w: u16, h: u16) {
        self.size = (w, h);
        self.m.update(Msg::Resize(w, h));
    }

    fn code(&mut self, code: KeyCode) -> Option<Effect> {
        self.m.update(Msg::Key(code.into()))
    }

    /// Presses each character in turn: \n is enter, \x1b esc, \x08
    /// backspace. Returns what the last one asked for.
    fn press(&mut self, keys: &str) -> Option<Effect> {
        let code = |c| match c {
            '\n' => KeyCode::Enter,
            '\x1b' => KeyCode::Esc,
            '\x08' => KeyCode::Backspace,
            c => KeyCode::Char(c),
        };
        keys.chars().map(|c| self.code(code(c))).last().flatten()
    }

    fn answer(&mut self, a: Answer) -> Option<Effect> {
        self.m.update(Msg::Answer(self.m.opened, a))
    }

    fn buffer(&self) -> Buffer {
        let mut t = Terminal::new(TestBackend::new(self.size.0, self.size.1)).unwrap();
        t.draw(|f| self.m.draw(f)).unwrap();
        t.backend().buffer().clone()
    }

    fn screen(&self) -> String {
        let b = self.buffer();
        let rows = b.content().chunks(self.size.0.into());
        rows.map(|r| r.iter().map(|c| c.symbol()).collect::<String>().trim_end().to_string() + "\n").collect()
    }

    #[track_caller]
    fn shows(&self, want: &str) {
        let s = self.screen();
        // It may well have been wrapped.
        let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(s.contains(want) || flat.contains(want), "{want:?} isn't on screen:\n{s}");
    }

    #[track_caller]
    fn lacks(&self, unwanted: &str) {
        let s = self.screen();
        assert!(!s.contains(unwanted), "{unwanted:?} is on screen:\n{s}");
    }

    fn book(&self) -> Book {
        Book::at(self.dir.path().join("connections.json"))
    }

    fn ids(&self) -> String {
        self.m.jobs.iter().map(|j| &j.job.id[..]).collect()
    }
}

fn ask(e: Option<Effect>) -> Ask {
    match e {
        Some(Effect::Ask(_, a)) => a,
        _ => panic!("nothing was asked"),
    }
}

// The dashboard.

#[test]
fn lists_jobs_newest_first_with_their_paths() {
    let ui = Ui::many(3);
    let s = ui.screen();
    assert!(s.find("job2").unwrap() < s.find("job0").unwrap(), "{s}");
    ui.shows("3 job(s) · 3 paused");
    ui.shows("/d/job1.bin");
    ui.shows("https://example.com/j…");
}

#[test]
fn fits_small_screens_and_keeps_all_the_help() {
    for (w, h) in [(200, 40), (100, 30), (60, 24), (40, 20)] {
        let mut ui = Ui::many(60);
        ui.resize(w, h);
        ui.m.status = "error: ".to_string() + &"something went wrong ".repeat(3);
        ui.m.update(Msg::Lost("connecting to godl daemon: connection refused".into()));
        ui.shows("60 job(s)");
        ui.shows("job59");
        let flat: String = ui.screen().split_whitespace().collect();
        assert!(flat.ends_with("↑/↓moveqquit"), "{w}x{h}:\n{}", ui.screen());
    }
    // Too small for everything, but not a reason to fall over.
    for (w, h) in [(1, 1), (5, 3), (20, 6)] {
        let mut ui = Ui::many(5);
        ui.resize(w, h);
        ui.screen();
        for keys in ["n", "\x1bs", "\x1bS", "\x1bw", "\x1bi"] {
            ui.press(keys);
            ui.screen();
        }
    }
}

#[test]
fn paths_and_links_get_the_extra_width() {
    let ((p1, s1), (p2, s2)) = (flexible(40), flexible(220));
    assert_eq!((p1, s1), (16, 20));
    assert!(p2 > p1 && s2 > s1);
    let mut ui = Ui::many(1);
    ui.resize(220, 20);
    let row = ui.screen().lines().find(|l| l.contains("job0")).unwrap().to_string();
    assert!(row.ends_with("https://example.com/job0"), "{row:?}");
}

#[test]
fn the_current_row_is_highlighted_across_and_others_color_their_status() {
    let ui = Ui::many(2);
    let b = ui.buffer();
    let at = |id: &str| {
        let y = ui.screen().lines().position(|l| l.contains(id)).unwrap() as u16;
        (0..flexible(140).0 as u16 + 100).map(move |x| (x, y))
    };
    assert!(at("job1").all(|p| b[p].bg == HIGHLIGHT.bg.unwrap()));
    let word = at("job0").find(|p| b[*p].symbol() == "=").unwrap();
    assert_eq!(b[word].fg, status_style(JobStatus::Paused).fg.unwrap());
}

#[test]
fn the_cursor_stays_on_its_job_and_on_screen() {
    let mut ui = Ui::many(80);
    ui.resize(100, 24);
    for _ in 0..50 {
        ui.code(KeyCode::Down);
    }
    ui.shows("job29");
    ui.m.update(Msg::Lost("x".repeat(200)));
    ui.shows("job29");
    ui.resize(100, 18);
    ui.shows("job29");
    let more = (0..85).map(|i| job(&format!("job{i}"), JobStatus::Paused)).collect();
    ui.m.update(Msg::Jobs(more));
    assert_eq!(ui.m.current().unwrap().job.id, "job29");
    ui.shows("job29");
    // Gone: the row now in its place, not the top of the list.
    let fewer = (0..85).filter(|i| *i != 29).map(|i| job(&format!("job{i}"), JobStatus::Paused)).collect();
    ui.m.update(Msg::Jobs(fewer));
    assert_eq!(ui.m.current().unwrap().job.id, "job28");
}

#[test]
fn a_lost_connection_shows_until_the_next_snapshot() {
    let mut ui = Ui::many(1);
    ui.m.update(Msg::Lost("the daemon hung up".into()));
    ui.shows("daemon connection error: the daemon hung up");
    ui.m.update(Msg::Jobs(vec![]));
    ui.lacks("hung up");
}

#[test]
fn ctrl_c_quits_from_every_screen() {
    for keys in ["", "n", "n\n", "w", "wa\n", "s", "S", "i", "d"] {
        let mut ui = Ui::many(1);
        ui.press(keys);
        assert!(!ui.m.quit);
        ui.m.update(Msg::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
        assert!(ui.m.quit, "after {keys:?}");
    }
}

#[test]
fn a_key_dismisses_the_last_message() {
    let mut failed = job("job1", JobStatus::Failed);
    failed.job.error_msg = "connection refused".into();
    let mut ui = Ui::new(vec![failed]);
    ui.shows("job1 failed: connection refused");
    ui.press("dn");
    ui.shows("remove canceled");
    ui.lacks("connection refused");
    ui.code(KeyCode::Down);
    ui.shows("connection refused");
}

#[test]
fn removing_asks_first() {
    let mut ui = Ui::many(2);
    assert!(ui.press("D").is_none());
    ui.shows("Remove job1 AND DELETE the downloaded file(s)? [y/N]");
    match ui.press("y") {
        Some(Effect::Jobs { cmd: Cmd::Remove, ids, purge: true }) => assert_eq!(ids, ["job1"]),
        _ => panic!("nothing removed"),
    }
    assert!(ui.press("d\n").is_none());
    assert!(Ui::new(vec![]).press("dy").is_none());
}

#[test]
fn actions_apply_to_the_ticked_jobs_in_order() {
    let mut ui = Ui::many(4);
    ui.press(" jj jj ");
    ui.shows("(3 selected)");
    ui.shows("[x]");
    assert_eq!(ui.m.targets(), ["job3", "job1", "job0"]);
    ui.m.update(Msg::Jobs(vec![job("job0", JobStatus::Paused), job("job1", JobStatus::Paused)]));
    match ui.press("p") {
        Some(Effect::Jobs { cmd: Cmd::Pause, ids, purge: false }) => assert_eq!(ids, ["job1", "job0"]),
        _ => panic!("nothing paused"),
    }
    assert!(ui.m.selected.is_empty());
    ui.press("g");
    assert_eq!(ui.m.targets(), ["job1"]);
    ui.m.update(Msg::JobsDone { total: 3, failed: vec![anyhow!("first"), anyhow!("second")] });
    ui.shows("1 job(s) updated, 2 failed: first");
}

#[test]
fn sorting() {
    let j = |id: &str, name: &str, status, done, total, speed, eta| {
        let mut j = job(id, status);
        (j.job.output, j.job.bytes_done, j.job.bytes_total) = (format!("/d/{name}"), done, total);
        (j.speed_bps, j.eta_seconds) = (speed, eta);
        j
    };
    let jobs = vec![
        j("a", "zeta.iso", JobStatus::Completed, 100, 100, 0.0, -1),
        j("b", "Alpha.iso", JobStatus::Active, 10, 400, 5.0, 60),
        j("c", "mid.iso", JobStatus::Paused, 150, 200, 0.0, -1),
        j("d", "beta.iso", JobStatus::Active, 30, 300, 9.0, 20),
    ];
    for (by, reverse, want) in [
        (JobSort::Newest, false, "dcba"),
        (JobSort::Newest, true, "abcd"),
        (JobSort::Name, false, "bdca"),
        (JobSort::Status, false, "dbca"),
        (JobSort::Progress, false, "acdb"),
        (JobSort::Size, false, "bdca"),
        (JobSort::Size, true, "acdb"),
        (JobSort::Speed, false, "dbca"),
        (JobSort::TimeLeft, false, "dbca"),
    ] {
        let got: String = sort::jobs(&jobs, by, reverse).into_iter().map(|j| j.job.id).collect();
        assert_eq!(got, want, "{by:?} {reverse}");
    }
    let mut ui = Ui::new(jobs);
    assert_eq!(ui.ids(), "dcba");
    ui.press("t");
    assert_eq!(ui.ids(), "bdca");
    assert_eq!(ui.m.current().unwrap().job.id, "d");
    ui.press("T");
    assert_eq!(ui.ids(), "acdb");
    ui.shows("sorted by name ↕");
    ui.press("Tt");
    assert_eq!(ui.m.sort, JobSort::Status);
}

#[test]
fn folders_come_before_files() {
    let now = std::time::SystemTime::now();
    let e = |path: &str, size, age| Entry {
        path: path.into(),
        is_dir: path.ends_with('/'),
        size,
        modified: Some(now - std::time::Duration::from_secs(age)),
    };
    let all = [e("/b.mkv", Some(10), 60), e("/Zdir/", None, 0), e("/a.mkv", Some(30), 5), e("/adir/", None, 0)];
    for (by, reverse, want) in [
        (EntrySort::Name, false, "/adir/ /Zdir/ /a.mkv /b.mkv"),
        (EntrySort::Name, true, "/Zdir/ /adir/ /b.mkv /a.mkv"),
        (EntrySort::Size, false, "/adir/ /Zdir/ /a.mkv /b.mkv"),
        (EntrySort::Modified, true, "/Zdir/ /adir/ /b.mkv /a.mkv"),
    ] {
        let mut got = all.to_vec();
        sort::entries(&mut got, by, reverse);
        assert_eq!(got.iter().map(|e| &e.path[..]).collect::<Vec<_>>().join(" "), want, "{by:?} {reverse}");
    }
}

#[test]
fn cells_line_up_whatever_the_script() {
    use unicode_width::UnicodeWidthStr;
    for s in ["a.mkv", "映画の名前.mkv", &"長い".repeat(30), "🎬movie🎬", &"x".repeat(100), "", "a\x1b[31m\nb"] {
        assert_eq!(fit(s, 20).width(), 20, "{s:?}");
        assert!(!fit(s, 20).contains(char::is_control));
    }
    assert_eq!(fit("映画の名前", 4), "映… ");
}

// The new-download wizard.

fn wizard(kind: Kind) -> Ui {
    let mut ui = Ui::many(1);
    ask(ui.press("n"));
    let at = KINDS.iter().position(|k| k.0 == kind).unwrap();
    ui.press(&("j".repeat(at) + "\n"));
    ui
}

#[track_caller]
fn at(ui: &Ui, step: Step) {
    match &ui.m.overlay {
        Some(Overlay::NewJob(n)) => assert_eq!(n.step, step),
        _ => panic!("the wizard closed"),
    }
}

#[track_caller]
fn added(e: Option<Effect>) -> Request {
    match e {
        Some(Effect::Add(r)) => r,
        _ => panic!("no download started"),
    }
}

fn listed(source: &str, paths: &[&str]) -> Answer {
    let file = |(index, path): (usize, &&str)| FileEntry { index, path: path.to_string(), length: 100, ..Default::default() };
    let files = paths.iter().enumerate().map(file).collect();
    Answer::TorrentFiles { source: source.into(), files: Ok(("Show".into(), files)) }
}

#[test]
fn a_link_goes_through_output_and_rate() {
    let mut ui = wizard(Kind::Url);
    ui.press("\n");
    at(&ui, Step::Link); // nothing typed yet
    ui.press("https://example.com/a.iso\n");
    at(&ui, Step::Output);
    ui.press("\n");
    at(&ui, Step::Rate);
    ui.press("\x1b\x1b");
    at(&ui, Step::Link);
    ui.press("\n~/x.iso\nfast\n");
    ui.shows("error:");
    at(&ui, Step::Rate);
    let r = added(ui.press("\x08\x08\x08\x082M\n"));
    assert_eq!((r.cmd, &r.source[..], &r.output[..], r.limit_rate), (Cmd::AddUrl, "https://example.com/a.iso", "~/x.iso", 2 << 20));
    assert!(ui.m.overlay.is_none());
    ui.shows("starting...");
}

#[test]
fn pasting_types_into_fields_only() {
    let mut ui = wizard(Kind::Url);
    ui.m.update(Msg::Paste("https://example.com/a.iso\n".into()));
    at(&ui, Step::Link);
    ui.shows("> https://example.com/a.iso");
    assert_eq!(added(ui.press("\n\n\n")).source, "https://example.com/a.iso");
    ui.m.update(Msg::Paste("q".into()));
    assert!(!ui.m.quit);
}

#[test]
fn yt_dlp_links_pick_a_quality_first() {
    let mut ui = wizard(Kind::Social);
    at(&ui, Step::Preset);
    ui.press("j\nhttps://example.com/v");
    ui.shows(&format!("[{}]", PRESETS[1].name));
    ui.press("\x1b");
    at(&ui, Step::Preset);
    let r = added(ui.press("\n\n\n\n"));
    assert_eq!((r.cmd, &r.format[..]), (Cmd::AddSocial, PRESETS[1].format));

    let mut ui = wizard(Kind::Play);
    match ui.press("j\nhttps://example.com/v\n") {
        Some(Effect::PlayLink { link, format }) => assert_eq!((&link[..], &format[..]), ("https://example.com/v", PRESETS[1].format)),
        _ => panic!("not played"),
    }
    ui.shows("opening player...");
}

#[test]
fn a_torrents_files_can_be_picked() {
    let mut ui = wizard(Kind::Torrent);
    let link = "magnet:?xt=urn:btih:abc";
    assert!(matches!(ask(ui.press(&format!("{link}\n"))), Ask::TorrentFiles(s) if s == link));
    at(&ui, Step::Files);
    ui.shows("from peers");
    ui.answer(listed("magnet:other", &["wrong", "torrent"]));
    ui.shows("from peers");
    ui.answer(listed(link, &["Show/e01.mkv", "Show/e02.mkv", "Show/sample.mkv"]));
    ui.shows("3 of 3 selected, 300 B");
    ui.press("n\n");
    ui.shows("pick at least one file");
    ui.press(" j \n");
    at(&ui, Step::Output);
    ui.press("\x1b");
    ui.shows("2 of 3 selected");
    assert_eq!(added(ui.press("\n\n\n")).options.torrent_files, "1-2");
}

#[test]
fn one_file_or_no_list_leaves_nothing_to_pick() {
    let mut ui = wizard(Kind::Torrent);
    ui.press("magnet:?x\n");
    ui.answer(listed("magnet:?x", &["film.mkv"]));
    at(&ui, Step::Output);
    ui.press("\x1b");
    at(&ui, Step::Link);

    let mut ui = wizard(Kind::Torrent);
    ui.press("magnet:?x\n");
    ui.answer(Answer::TorrentFiles { source: "magnet:?x".into(), files: Err(anyhow!("no peers")) });
    ui.shows("Couldn't list the torrent's files: no peers");
    assert_eq!(added(ui.press("\n\n\n")).options.torrent_files, "");
}

#[test]
fn torbox_is_offered_once_set_up() {
    let mut ui = wizard(Kind::Torrent);
    let key = Settings { torbox_api_key: "k".into(), torbox_default: true, ..Default::default() };
    ui.answer(Answer::Settings(Ok(key)));
    ui.press("magnet:?x\n");
    ui.answer(listed("magnet:?x", &["film.mkv"]));
    at(&ui, Step::Via);
    ui.shows("> TorBox");
    assert_eq!(added(ui.press("\n\n\n")).options.via, "torbox");
    let mut ui = wizard(Kind::Torrent);
    ui.answer(Answer::Settings(Ok(Settings { torbox_api_key: "k".into(), ..Default::default() })));
    assert_eq!(added(ui.press("magnet:?x\n\n\n\n\n")).options.via, "p2p");
}

#[tokio::test]
async fn requests_are_completed_like_the_command_lines() {
    let custom = std::env::temp_dir().join("custom.iso").to_str().unwrap().to_string();
    let named = Request { source: "https://example.com/a.iso".into(), output: custom.clone(), ..Request::new(Cmd::AddUrl) };
    let r = effects::prepare(named).await.unwrap();
    assert_eq!((r.output, r.concurrency), (custom, 4));
    let dir = crate::jobreq::output_path("", "").unwrap();
    let r = effects::prepare(Request { source: "x.torrent".into(), ..Request::new(Cmd::AddTorrent) }).await.unwrap();
    assert!(Path::new(&r.source).is_absolute());
    assert_eq!(r.output, dir);
}

// The WebDAV browser.

fn nas(url: &str) -> Connection {
    Connection {
        name: "nas".into(),
        kind: crate::connections::Kind::WebDav,
        url: url.into(),
        username: "alice".into(),
        password: "s3cret".into(),
        insecure: false,
        created_at: Default::default(),
    }
}

/// Browsing "nas", its top folder holding `paths`.
fn browsing(paths: &[&str]) -> Ui {
    let mut ui = Ui::many(1);
    ui.book().add(nas("https://nas.example.com/dav/")).unwrap();
    assert!(matches!(ask(ui.press("w\n")), Ask::List(_, d) if d == "/"));
    ui.shows("Loading...");
    ui.answer(listing("/", paths));
    ui
}

fn listing(dir: &str, paths: &[&str]) -> Answer {
    let entry = |p: &&str| Entry { path: p.to_string(), is_dir: p.ends_with('/'), size: Some(1 << 30), modified: None };
    Answer::Listed { dir: dir.into(), entries: Ok(paths.iter().map(entry).collect()) }
}

#[track_caller]
fn fetched(e: Option<Effect>) -> Vec<String> {
    match e {
        Some(Effect::Fetch { conn, paths, .. }) => {
            assert_eq!(conn, "nas");
            paths
        }
        _ => panic!("nothing fetched"),
    }
}

#[test]
fn a_connection_can_be_added_and_removed() {
    let mut ui = Ui::many(1);
    ui.press("w");
    ui.shows("No saved connections yet");
    ui.press("a\nmy nas!\njjjjj\n");
    ui.shows("name must contain only");
    ui.press("g\n\x08\x08\x08\x08\x08nas\njjjjj\n");
    ui.shows("URL is required");
    ui.press("gj\nftp://h/\nG\n");
    ui.shows("must start with http");
    ui.press("gj\n");
    ui.m.update(Msg::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)));
    ui.press("https://dav.example.com/\nj\nalice\nj\nsecret");
    ui.shows("> ••••••");
    ui.lacks("secret");
    ui.press("\nj ");
    ui.shows("Insecure (skip TLS verify)   on");
    ui.press("j\n");
    ui.shows("saved connection \"mynas\"");
    ui.shows("> mynas (https://dav.example.com/)");
    let c = ui.book().get("mynas").unwrap();
    assert_eq!((&c.username[..], &c.password[..], c.insecure), ("alice", "secret", true));

    ui.press("d");
    ui.shows("Remove connection \"mynas\"? [y/N]");
    ui.press("n");
    assert!(ui.book().get("mynas").is_ok());
    ui.press("dy");
    assert!(ui.book().get("mynas").is_err());
    ui.shows("No saved connections yet");
}

#[test]
fn browsing_fetches_the_ticked_or_current_or_whole_folder() {
    let all = ["/a.txt", "/b.txt", "/sub/"];
    assert_eq!(fetched(browsing(&all).press("d")), ["/sub/"]);
    assert_eq!(fetched(browsing(&all).press("G  gj d")), ["/a.txt"]);
    assert_eq!(fetched(browsing(&all).press(" G gd")), ["/b.txt", "/sub/"]);
    let mut ui = browsing(&all);
    assert!(matches!(ask(ui.press("\n")), Ask::List(_, d) if d == "/sub/"));
    assert!(ui.press("D").is_none(), "not while it's still loading");
    ui.answer(listing("/sub/", &["/sub/x"]));
    assert_eq!(fetched(ui.press("D")), ["/sub/"]);
    ui.shows("starting...");
}

#[test]
fn searching_narrows_the_folder() {
    let mut ui = browsing(&["/vacation-photos/", "/report.pdf", "/Report-final.docx"]);
    ui.press("/report");
    ui.lacks("vacation");
    ui.shows("Report-final.docx");
    ui.press("\n");
    ui.shows("filter: \"report\"");
    assert_eq!(fetched(ui.press("jd")), ["/report.pdf"]);

    let mut ui = browsing(&["/sub/", "/b.txt"]);
    ui.press("/b.t\x1b");
    ui.shows("sub/");
    ui.press("/s\n\n");
    ui.answer(listing("/sub/", &["/sub/b.txt"]));
    ui.shows("b.txt");
    ui.lacks("filter:");
}

#[test]
fn a_folder_seen_before_needs_no_request() {
    let mut ui = browsing(&["/sub/"]);
    ui.press("\n");
    ui.answer(listing("/sub/", &["/sub/deeper/"]));
    ui.press("\n");
    ui.answer(listing("/sub/deeper/", &[]));
    ui.shows("(empty folder)");
    assert!(ui.press("\x08").is_none());
    ui.shows("nas:/sub/ ");
    assert!(ui.press("\x08").is_none());
    ui.shows("nas:/ ");
    assert!(ui.press("\x08").is_none());
    assert!(ui.press("\n").is_none());
    ui.shows("nas:/sub/ ");
}

#[test]
fn late_and_failed_listings() {
    let mut ui = browsing(&["/a/", "/b/"]);
    ui.press("\n");
    ui.answer(listing("/b/", &["/b/stale"]));
    ui.shows("Loading...");
    ui.answer(Answer::Listed { dir: "/a/".into(), entries: Err(anyhow!("502 Bad Gateway")) });
    ui.shows("502 Bad Gateway");
    // Still there to try again, or to pick another.
    ui.shows("> [ ] a/");
    assert!(matches!(ask(ui.press("\n")), Ask::List(_, d) if d == "/a/"));

    let before = ui.m.opened;
    ui.press("\x1bw\n");
    ui.m.update(Msg::Answer(before, listing("/", &["/stale"])));
    ui.shows("Loading...");
}

#[test]
fn the_browser_fits_the_screen() {
    let paths: Vec<String> = (0..300).map(|i| format!("/file{i:03}.mkv")).collect();
    let mut ui = browsing(&paths.iter().map(|p| &p[..]).collect::<Vec<_>>());
    for (w, h) in [(120, 40), (60, 24), (40, 20)] {
        ui.resize(w, h);
        ui.press(&("g".to_string() + &"j".repeat(150)));
        ui.shows("nas:/ ");
        ui.shows("file150");
        ui.shows("of 300)");
        ui.shows("cancel");
        ui.press("/");
        ui.shows("Search:");
        ui.press("\n");
    }
}

#[test]
fn names_use_the_width_there_is() {
    let name = "Avatar.Fire.And.Ash.2025.2160p.AMZN.WEB-DL.DDP5.1.Atmos.H.265.mkv";
    for w in [200, 120, 60, 30] {
        let mut ui = browsing(&[&format!("/{name}")]);
        ui.resize(w, 30);
        ui.shows("1.0 GiB");
        assert_eq!(ui.screen().contains(name), w > 100);
    }
}

#[test]
fn a_remote_file_plays_without_its_password_in_the_link() {
    let mut ui = browsing(&["/movie.mkv", "/sub/"]);
    assert!(ui.press("o").is_none());
    ui.shows("nas:/ ");
    let Some(Effect::PlayRemote { conn, path }) = ui.press("jo") else { panic!("not played") };
    ui.shows("starting player...");
    let (url, auth) = effects::remote(&conn, &path).unwrap();
    assert_eq!(url, "https://nas.example.com/dav/movie.mkv");
    assert_eq!(auth.password, "s3cret");
}

#[tokio::test]
async fn listing_asks_the_server() {
    let dav = webdav::tests::dav(vec![("/a.txt", Bytes::from("hi")), ("/sub/b.txt", Bytes::new())]);
    let srv = testutil::serve(move |r| dav(&r)).await;
    let client = Client::connect(&nas(&srv.url("/dav/"))).unwrap();
    match Effect::Ask(7, Ask::List(client, "/".into())).run().await {
        Msg::Answer(7, Answer::Listed { dir, entries }) => {
            assert_eq!(dir, "/");
            assert_eq!(entries.unwrap().len(), 2);
        }
        _ => panic!("no listing"),
    }
}

// Settings.

fn settings(s: Settings) -> Ui {
    let mut ui = Ui::many(1);
    assert!(matches!(ask(ui.press("s")), Ask::Settings));
    ui.shows("loading...");
    ui.answer(Answer::Settings(Ok(s)));
    ui
}

#[track_caller]
fn saved(e: Option<Effect>) -> Settings {
    match ask(e) {
        Ask::Save(s) => *s,
        _ => panic!("nothing saved"),
    }
}

#[test]
fn settings_save_as_they_change() {
    let mut ui = settings(Settings { max_concurrent: 4, ..Default::default() });
    ui.press("\n\x08x\n");
    ui.shows("error: must be a whole number, 0 or more");
    let s = saved(ui.press("\x087\n"));
    assert_eq!(s.max_concurrent, 7);
    assert!(ui.press("jjj\n").is_none(), "a second edit waits for the first");
    ui.answer(Answer::Saved(Ok(s)));
    ui.shows("saved");
    let s = saved(ui.press("\n"));
    assert!(s.auto_retry && s.max_concurrent == 7);
    ui.answer(Answer::Saved(Err(anyhow!("nope"))));
    ui.shows("error: nope");
    ui.shows("Auto-retry on failure        off");
    ui.press("k");
    ui.lacks("nope");
}

#[test]
fn a_saved_secret_is_never_shown() {
    let at = FIELDS.iter().position(|f| matches!(f.edit, Edit::Secret(_))).unwrap();
    let start = || {
        let mut ui = settings(Settings { webui_password: "hunter2".into(), ..Default::default() });
        ui.press(&"j".repeat(at));
        ui
    };
    let mut ui = start();
    ui.shows("(set)");
    ui.lacks("hunter2");
    assert_eq!(saved(ui.press("\n\n")).webui_password, "hunter2");
    assert_eq!(saved(start().press("\n-\n")).webui_password, "");
    assert_eq!(saved(start().press("\nnew\n")).webui_password, "new");
}

#[test]
fn settings_stay_in_bounds_and_on_screen() {
    let mut ui = settings(Settings::default());
    for (w, h) in [(140, 30), (60, 20), (40, 14)] {
        ui.resize(w, h);
        ui.press("kg");
        ui.shows("> Max concurrent");
        ui.press(&"j".repeat(FIELDS.len() + 2));
        ui.shows("> Keep torrents in TorBox");
        ui.shows("esc close");
    }
}

#[test]
fn late_settings_are_ignored() {
    let mut ui = settings(Settings::default());
    let before = ui.m.opened;
    ui.press("\x1b");
    ui.m.update(Msg::Answer(before, Answer::Settings(Ok(Settings::default()))));
    assert!(ui.m.overlay.is_none());
    ui.press("s");
    ui.m.update(Msg::Answer(before, Answer::Settings(Ok(Settings::default()))));
    ui.shows("loading...");
    // Nothing to edit yet, so nothing that could be saved over the rest.
    assert!(ui.press("jjj\n").is_none());
}

// Serving a folder.

fn serving(host: &str, port: &str) -> Ui {
    let mut ui = Ui::many(1);
    ui.press("S\n");
    ui.m.update(Msg::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)));
    let dir = ui.dir.path().to_str().unwrap().to_string();
    ui.press(&format!("{dir}\nj\n"));
    ui.m.update(Msg::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)));
    ui.press(&format!("{host}\nj\n\x08\x08\x08\x08{port}\n"));
    ui
}

#[test]
fn the_serve_form_checks_itself() {
    let mut ui = Ui::many(1);
    ui.press("S");
    ui.shows("0.0.0.0");
    ui.shows("8080");
    ui.press("\n/does/not/exist\nG\n");
    ui.shows("is not a directory");
    let mut ui = serving("0.0.0.0", "nope");
    ui.press("G\n");
    ui.shows("port must be a number");

    let mut ui = serving("0.0.0.0", "0");
    ui.press("jjjj \nG");
    ui.shows("Self-signed HTTPS              off");
    match ask(ui.press("k G\n")) {
        Ask::Serve(c) => assert!(c.insecure_no_auth && c.port == 0 && !c.allow_write && c.host == "0.0.0.0"),
        _ => panic!("not served"),
    }
    ui.answer(Answer::Serving(Err(anyhow!("address in use"))));
    ui.shows("error: address in use");
}

#[tokio::test]
async fn serving_starts_and_stops() {
    let mut ui = serving("0.0.0.0", "0");
    ui.press("G\n");
    ui.shows("refusing to serve on 0.0.0.0 without a password");
    let mut ui = serving("127.0.0.1", "0");
    let Some(effect @ Effect::Ask(_, Ask::Serve(_))) = ui.press("G\n") else { panic!("not served") };
    ui.m.update(effect.run().await);
    ui.shows("Read-only.");
    ui.press("q");
    ui.shows("Read-only.");
    let screen = ui.screen();
    let addr = screen.split("http://").nth(1).unwrap().split('/').next().unwrap();
    assert!(tokio::net::TcpStream::connect(addr).await.is_ok());
    ui.press("x");
    ui.shows("stopped serving");
    testutil::closed(addr).await;
}

#[test]
fn the_banner_says_how_to_connect() {
    let mut share = Share {
        root: "/srv".into(),
        host: String::new(),
        port: 8080,
        tls: false,
        username: String::new(),
        password: String::new(),
        key: "0123".into(),
        write: Default::default(),
        _server: None,
    };
    let lines = serve::banner(&share, &["http://127.0.0.1:8080/".into(), "http://192.168.1.50:8080/".into()]).join("\n");
    for want in ["/srv", "WebDAV: http://192.168.1.50:8080/dav/)", "No password", "--url http://192.168.1.50:8080/dav/"] {
        assert!(lines.contains(want), "{want}:\n{lines}");
    }
    share.username = "al".into();
    let lines = serve::banner(&share, &["http://10.0.0.1:8080/".into()]).join("\n");
    assert!(lines.contains("Browse:  http://10.0.0.1:8080/\n") && lines.ends_with("--username al"), "{lines}");
}

// Details.

fn files() -> Vec<FileEntry> {
    let f = |index, path: &str, length, done, skipped| FileEntry { index, path: path.into(), length, done, skipped };
    vec![f(0, "Show/S01E01.mkv", 1000, 1000, false), f(1, "Show/S01E02.mkv", 1000, 250, false), f(2, "Show/extras.nfo", 10, 0, true)]
}

fn job_files(files: Vec<FileEntry>, live: bool) -> Answer {
    Answer::JobFiles(Ok(Response { files, live, ..Response::ok() }))
}

#[test]
fn details_show_every_file() {
    let mut ui = Ui::new(vec![torrent("j1")]);
    assert!(matches!(ask(ui.press("i")), Ask::JobFiles(id) if id == "j1"));
    ui.shows("loading the file list");
    let again = ui.answer(job_files(files(), false));
    assert!(matches!(ask(again), Ask::RefreshJobFiles(_)));
    for want in ["S01E01.mkv", "extras.nfo", "3 file(s) · 2.0 KiB · 1 finished · 1 skipped", " 25%", "skip", "250 B / 1000 B"] {
        ui.shows(want);
    }
    ui.lacks("[x]");
    ui.press("\x1b");
    assert!(ui.m.overlay.is_none());

    let mut done = torrent("j1");
    done.job.status = JobStatus::Completed;
    let mut ui = Ui::new(vec![done]);
    ui.press("i");
    assert!(ui.answer(job_files(files(), false)).is_none(), "a finished job's list doesn't change");
}

#[test]
fn a_running_torrents_files_can_be_ticked() {
    let mut ui = Ui::new(vec![torrent("j1")]);
    ui.press("i");
    ui.answer(job_files(files(), true));
    ui.shows("space tick");
    ui.press("j  ");
    ui.shows("2 change(s) not applied: 2 of 3 files");
    let mut now = files();
    now[1].skipped = true;
    ui.answer(job_files(now, true));
    ui.shows("1 change(s) not applied");
    assert!(ui.press("ns").is_none());
    ui.shows("tick at least one file");
    ui.press("u");
    ui.lacks("not applied");
    match ask(ui.press("as")) {
        Ask::SelectFiles { job, spec } => assert_eq!((&job[..], &spec[..]), ("j1", "")),
        _ => panic!("not applied"),
    }
    ui.press("g s");
    ui.answer(Answer::FilesSelected(Ok(())));
    ui.shows("applied");
}

#[test]
fn a_stopped_torrents_files_can_be_asked_for() {
    let mut j = torrent("j1");
    j.job.status = JobStatus::Completed;
    let mut ui = Ui::new(vec![j]);
    ui.press("i");
    ui.answer(job_files(files()[..1].to_vec(), false));
    assert!(matches!(ask(ui.press("c")), Ask::TorrentChoice(_)));
    ui.shows("getting the file list");
    ui.answer(Answer::TorrentChoice(Ok(files())));
    let Some(Overlay::Details(d)) = &ui.m.overlay else { panic!() };
    assert!(d.choosing == Some(Choosing::Offline));
    match ask(ui.press("G s")) {
        Ask::SelectFiles { spec, .. } => assert_eq!(spec, ""),
        _ => panic!("not applied"),
    }
    assert!(matches!(ask(ui.answer(Answer::FilesSelected(Ok(())))), Ask::RefreshJobFiles(_)));
}

#[test]
fn a_long_file_list_scrolls_to_its_end_and_no_further() {
    let many = |live| {
        let f = |index| FileEntry { index, path: format!("file{index:03}"), length: 9, ..Default::default() };
        job_files((0..100).map(f).collect(), live)
    };
    for live in [false, true] {
        for (w, h) in [(120, 30), (60, 20)] {
            let mut ui = Ui::new(vec![torrent("j1")]);
            ui.resize(w, h);
            ui.press("i");
            ui.answer(many(live));
            ui.shows("file000");
            ui.press(&"f".repeat(100));
            ui.shows("file099");
            ui.shows("–100 of 100");
            ui.shows("esc close");
            ui.press(&"k".repeat(99));
            ui.shows("file000");
        }
    }
}

// Playing.

#[tokio::test]
async fn a_finished_job_plays_from_disk() {
    let make = |kind, status, output: &str, resolved: &[&str]| {
        let mut j = job("j", status);
        (j.job.kind, j.job.output) = (kind, output.into());
        j.job.resolved_paths = resolved.iter().map(|s| s.to_string()).collect();
        j
    };
    use JobStatus::*;
    for (j, want) in [
        (make(JobType::Url, Active, "/d/m.mkv", &[]), None),
        (make(JobType::Url, Completed, "/d/m.mkv", &[]), Some("/d/m.mkv")),
        (make(JobType::Url, Completed, "", &[]), None),
        (make(JobType::Torrent, Seeding, "/d", &["My Show"]), Path::new("/d").join("My Show").to_str()),
        (make(JobType::Torrent, Completed, "/d", &[]), None),
        (make(JobType::Social, Completed, "/d", &["/d/v.mp4"]), Some("/d/v.mp4")),
        (make(JobType::WebDav, Completed, "/d", &["/d/a", "/d/b"]), Some("/d/a")),
    ] {
        assert_eq!(effects::local_file(&j.job).as_deref(), want);
    }
    let j = make(JobType::Social, Active, "/d", &[]);
    assert_eq!(effects::target(&j).await.unwrap().0, j.job.source);
    let mut ui = Ui::many(1);
    assert!(matches!(ui.press("o"), Some(Effect::Play(_))));
    ui.m.update(Msg::Played { target: "/d/m.mkv".into(), done: Ok(()) });
    ui.shows("playing /d/m.mkv");
}

/// The dashboard is one front end of several. Nothing but the command
/// line that opens it may know it, and it may not know the command line.
#[test]
fn nothing_depends_on_the_dashboard() {
    fn scan(dir: &Path, src: &Path) {
        for f in std::fs::read_dir(dir).unwrap() {
            let path = f.unwrap().path();
            if path.is_dir() {
                scan(&path, src);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let name = path.strip_prefix(src).unwrap();
            let own = |m: &str| name.starts_with(m) || name == Path::new(&format!("{m}.rs"));
            let code = std::fs::read_to_string(&path).unwrap();
            let words: Vec<&str> = code.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()).collect();
            // The module as a path ("tui::") or inside a use list.
            let uses = |m: &str| {
                let listed = code.split("use ").skip(1).filter_map(|u| u.split(';').next()).filter(|u| u.starts_with("crate"));
                let word = |u: &str| u.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == m);
                words.contains(&m) && (code.contains(&format!("crate::{m}::")) || listed.into_iter().any(word))
            };
            if !own("tui") && !own("cmd") && name != Path::new("main.rs") {
                assert!(!uses("tui"), "{} uses the dashboard", name.display());
            }
            if own("tui") {
                assert!(!uses("cmd"), "{} uses the command line", name.display());
            }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    scan(&src, &src);
}
