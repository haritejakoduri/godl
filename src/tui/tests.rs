//! The dashboard driven the way a user would: key by key, looking at
//! what's on screen.

use std::path::Path;

use anyhow::anyhow;
use bytes::Bytes;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use futures_util::{StreamExt, stream};
use ratatui::{Terminal as Screen, backend::TestBackend, buffer::Buffer, layout::Rect, style::Color};
use unicode_width::UnicodeWidthStr;

use super::{
    add::{Found, Kind},
    browse::Server,
    details::Choosing,
    effects::{self, Answer, Ask, Effect},
    model::{Model, Msg, Over, Section},
    page::{Frame, Page, Row, cut},
    paint::{BAD, Depth, PAUSED, PICK, Terminal, WATER},
    settings::{ALL, Edit},
    share,
    sort::{self, EntrySort, JobSort, by_name},
};
use crate::{
    connections::{Book, Connection},
    daemon::protocol::{Cmd, FileEntry, JobView, Request, Response},
    fileserver::Share,
    qr,
    social::PRESETS,
    store::{Job, JobStatus, JobType, Settings},
    testutil,
    urlname::Look,
    webdav::{self, Client, Entry},
    webui::Preview,
};

pub fn job(id: &str, status: JobStatus) -> JobView {
    let mut job = Job::new(id.into(), JobType::Url, format!("https://example.com/{id}"), format!("/d/{id}.bin"));
    job.status = status;
    JobView { job, speed_bps: 0.0, eta_seconds: -1, upload_bps: 0.0, ratio: 0.0, phase: String::new(), retry_in: 0, due: 0, sending: None }
}

fn torrent(id: &str) -> JobView {
    let mut j = job(id, JobStatus::Active);
    (j.job.kind, j.job.source, j.job.output) = (JobType::Torrent, "magnet:?xt=urn:btih:abc".into(), "/home/a/Downloads".into());
    j
}

const FULL: Terminal = Terminal { depth: Depth::Full, coarse: false };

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
        m.terminal = FULL;
        let mut ui = Self { m, size: (0, 0), dir };
        ui.resize(100, 32);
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
        let e = self.m.update(Msg::Key(code.into()));
        self.then(e)
    }

    /// Goes on as far as nothing has to be asked for it.
    fn then(&mut self, mut e: Option<Effect>) -> Option<Effect> {
        while let Some(Effect::Then(f)) = e {
            e = f(&mut self.m);
        }
        e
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
        let mut t = Screen::new(TestBackend::new(self.size.0, self.size.1)).unwrap();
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

    /// The cell where that begins.
    #[track_caller]
    fn find(&self, what: &str) -> (u16, u16) {
        let s = self.screen();
        let y = s.lines().position(|l| l.contains(what)).unwrap_or_else(|| panic!("{what:?} isn't on screen:\n{s}"));
        let line = s.lines().nth(y).unwrap();
        (line[..line.find(what).unwrap()].width() as u16, y as u16)
    }

    /// The line that keys go to, and where it is.
    #[track_caller]
    fn current(&self) -> (u16, String) {
        let (b, s) = (self.buffer(), self.screen());
        let wide = usize::from(self.size.0);
        let here = |r: &[ratatui::buffer::Cell]| r.iter().filter(|c| c.bg == PICK).count() > 8;
        let y = b.content().chunks(wide).position(here).unwrap_or_else(|| panic!("nothing is the current one:\n{s}"));
        (y as u16, s.lines().nth(y).unwrap().into())
    }

    fn book(&self) -> Book {
        Book::at(self.dir.path().join("connections.json"))
    }

    fn ids(&self) -> String {
        self.m.jobs.iter().map(|j| &j.job.id[..]).collect()
    }
}

#[track_caller]
fn ask(e: Option<Effect>) -> Ask {
    match e {
        Some(Effect::Ask(_, a)) => a,
        _ => panic!("nothing was asked"),
    }
}

// The downloads.

fn with(id: &str, status: JobStatus, done: i64, total: i64) -> JobView {
    let mut j = job(id, status);
    (j.job.bytes_done, j.job.bytes_total) = (done, total);
    j
}

#[test]
fn lists_jobs_newest_first() {
    let ui = Ui::many(3);
    let s = ui.screen();
    assert!(s.find("job2").unwrap() < s.find("job0").unwrap(), "{s}");
}

#[test]
fn what_is_ready_comes_last_and_what_waits_in_its_turn() {
    use JobStatus::*;
    let all = [Completed, Canceled, Queued, Active, Queued, Seeding, Failed, Completed];
    let mut jobs: Vec<JobView> = "abcdefgh".chars().zip(all).map(|(id, status)| job(&id.to_string(), status)).collect();
    for (age, j) in jobs.iter_mut().rev().enumerate() {
        j.job.created_at -= chrono::TimeDelta::seconds(age as i64);
    }
    // Begun first, but it took longest.
    jobs[0].job.options.ended = i64::MAX;
    let mut ui = Ui::new(jobs);
    ui.resize(100, 40);
    assert_eq!(ui.ids(), "gdceahfb");
    let y = |s: &str| ui.find(s).1;
    assert!(y("e.bin") < y("ready to open") && y("ready to open") < y("a.bin"));
    assert!(y("f.bin") < y("canceled") && y("canceled") < y("b.bin"));
    // Anything else is only an order within those.
    ui.press("t");
    assert_eq!(ui.ids(), "cdegafhb");
}

#[test]
fn each_download_shows_how_far_it_is() {
    let mut half = with("half", JobStatus::Active, 50, 100);
    (half.speed_bps, half.eta_seconds) = (2048.0, 70);
    let mut gone = with("gone", JobStatus::Failed, 75, 100);
    gone.job.error_msg = "connection refused".into();
    let ui = Ui::new(vec![with("done", JobStatus::Completed, 5 << 20, 5 << 20), half, with("held", JobStatus::Paused, 25, 100), gone]);
    let b = ui.buffer();
    let bar = |id: &str, color| {
        let y = ui.find(id).1;
        (0..100).filter(|x| b[(*x, y)].symbol() == "━" && b[(*x, y)].fg == color).count()
    };
    println!("{}", ui.screen());
    let (full, held) = (bar("half.bin", WATER), bar("held.bin", PAUSED));
    assert!(full > 3 && held.abs_diff(full / 2) <= 1, "{full} {held}");
    for want in ["50%", "2.0  KiB/s", "70 s", "✓ here", "5.0 MiB"] {
        ui.shows(want);
    }
    assert_eq!(b[ui.find("Connection refused")].fg, BAD);
}

#[test]
fn fits_small_screens_and_keeps_help_and_quit() {
    for (w, h) in [(200, 50), (100, 32), (80, 24), (60, 18), (60, 16), (40, 14)] {
        let mut ui = Ui::many(60);
        ui.resize(w, h);
        ui.m.say("something went wrong ".repeat(3));
        for want in ["job59", "something went wrong", "? keys", "q quit"] {
            ui.shows(want);
        }
        ui.m.update(Msg::Lost("connecting to godl daemon: connection refused".into()));
        for want in ["job59", "Lost the connection", "? keys", "q quit"] {
            ui.shows(want);
        }
        ui.press("?");
        ui.shows("Pause all");
        ui.press("x");
        ui.lacks("Pause all");
    }
    // No key runs into what it does.
    let mut ui = Ui::many(1);
    ui.press("a\x1b?");
    for want in ["enter       Change it", "left right  Go through"] {
        assert!(ui.screen().contains(want), "{}", ui.screen());
    }
    // The numbers on top are the first to go, then the boxes below.
    let looks = |w, h| {
        let mut ui = Ui::many(9);
        ui.resize(w, h);
        let s = ui.screen();
        [s.contains("at once"), s.contains("Chosen")]
    };
    assert_eq!([looks(100, 32), looks(80, 24), looks(60, 16)], [[true, true], [false, true], [false, false]]);
    // Too small for everything, but not a reason to fall over.
    for (w, h) in [(1, 1), (5, 3), (20, 6)] {
        let mut ui = Ui::many(5);
        ui.resize(w, h);
        ui.screen();
        for keys in ["?", "xd", "\x1bt", "n", "\x1b\x1b6", "5", "h", "\x1b4", "a", "\x1b\x1b3", "2", "1\n"] {
            ui.press(keys);
            ui.screen();
        }
    }
}

#[test]
fn only_what_is_on_screen_is_made() {
    let mut page = Page::new(Rect::new(0, 0, 80, 24), Frame { terminal: FULL, ..Default::default() });
    let mut made = vec![];
    page.list(
        1500,
        700,
        |_| 1,
        |i| {
            made.push(i);
            vec![Row::default()]
        },
    );
    assert!(made.contains(&700) && (10..24).contains(&made.len()), "{made:?}");
}

#[test]
fn it_works_with_however_many_colors_there_are() {
    let jobs = [with("half", JobStatus::Active, 50, 100), with("held", JobStatus::Paused, 25, 100), job("gone", JobStatus::Failed)];
    for (depth, ok) in [
        (Depth::Full, (|c| matches!(c, Color::Rgb(..))) as fn(Color) -> bool),
        (Depth::Indexed, |c| matches!(c, Color::Indexed(16..))),
        (Depth::Sixteen, |c| !matches!(c, Color::Rgb(..) | Color::Indexed(_))),
        (Depth::Plain, |c| c == Color::Reset),
    ] {
        for coarse in [false, true] {
            let mut ui = Ui::new(jobs.to_vec());
            ui.m.terminal = Terminal { depth, coarse };
            for keys in ["", "d", "\x1b?", "x2", "3", "4", "5", "h", "\x1b6", "1m", "\x1ba", "\x1b\x1bjj\n", "\x1b"] {
                ui.press(keys);
                let b = ui.buffer();
                assert!(b.content().iter().all(|c| ok(c.fg) && ok(c.bg)), "{depth:?} after {keys:?}");
                assert!(!coarse || !ui.screen().contains(['▗', '▘', '▂', '▆', '✓', '▶']), "after {keys:?}:\n{}", ui.screen());
            }
            // Without any, what's full is still told from what's empty.
            let line = ui.screen().lines().find(|l| l.contains("half")).unwrap().to_string();
            let (full, empty) = if coarse { ("═", "─") } else { ("━", "─") };
            assert!(depth != Depth::Plain || (line.contains(full) && line.contains(empty)), "{line}");
        }
    }
}

#[test]
fn names_get_the_width_there_is() {
    let name = "Avatar.Fire.And.Ash.2025.2160p.WEB-DL.mkv";
    let mut j = with("j", JobStatus::Active, 30, 100);
    j.job.output = format!("/d/{name}");
    (j.speed_bps, j.eta_seconds) = (3e6, 70);
    let mut ui = Ui::new(vec![j]);
    for (w, whole, speed) in
        [(140, true, true), (110, true, true), (80, false, true), (72, false, true), (60, false, false), (40, false, false)]
    {
        ui.resize(w, 24);
        let line = ui.screen().lines().find(|l| l.contains("Avatar")).unwrap().to_string();
        assert_eq!(line.contains(" 2.9 "), speed, "{line}");
        assert_eq!(line.contains(name), whole, "{line}");
        assert!(line.contains("━") && line.contains("70 s"), "{line}");
    }
    // Why one failed may be long, but which one it was matters too.
    let mut j = job("j", JobStatus::Failed);
    (j.job.output, j.job.error_msg) = (format!("/d/{name}"), "error sending request for url: ".repeat(5));
    let mut ui = Ui::new(vec![j]);
    ui.resize(80, 24);
    ui.shows("Avatar.Fire.And");
    ui.shows("Error sending request");
}

#[test]
fn rows_line_up_whatever_the_script() {
    let names = ["a.mkv", "映画の名前.mkv", &"長い".repeat(30), "🎬movie🎬", &"x".repeat(100), "a\x1b[31m\nb"];
    let jobs = names.map(|n| {
        let mut j = with("j", JobStatus::Active, 30, 100);
        j.job.output = format!("/d/{n}");
        j
    });
    let ui = Ui::new(jobs.into());
    let (s, b) = (ui.screen(), ui.buffer());
    let at = |y| (0..98).find(|x| (0..3).map(|i| b[(x + i, y)].symbol()).collect::<String>() == "30%");
    let ends: Vec<u16> = (0..32).filter_map(at).collect();
    assert!(ends.len() == names.len() && ends.iter().all(|e| *e == ends[0]), "{s}");
    assert!(!s.contains(|c: char| c.is_control() && c != '\n'));
    assert_eq!(cut("映画の名前", 4), "映…");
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
    // From one end to the other, over the headings as well.
    let status = |i: usize| [JobStatus::Completed, JobStatus::Paused, JobStatus::Canceled][i % 3];
    ui.m.update(Msg::Jobs((0..90).map(|i| job(&format!("job{i:02}"), status(i))).collect()));
    ui.press("g");
    for _ in 0..90 {
        let y = ui.find(&ui.m.current().unwrap().job.id).1;
        assert_eq!(ui.current().0, y);
        ui.press("j");
    }
}

#[test]
fn a_lost_connection_shows_until_the_next_snapshot() {
    let mut ui = Ui::many(1);
    ui.m.update(Msg::Lost("the daemon hung up".into()));
    ui.shows("Trying again by itself; your downloads aren’t lost. (the daemon hung up)");
    ui.press("j");
    ui.shows("hung up");
    ui.m.update(Msg::Jobs(vec![]));
    ui.lacks("hung up");
}

#[test]
fn ctrl_c_quits_from_every_screen() {
    for keys in ["", "n", "nhttps://a/b\n", "2", "2a", "4", "4\n", "3", "3\n", "i", "d", "?", "/", "t"] {
        let mut ui = Ui::many(1);
        ui.press(keys);
        assert!(!ui.m.quit);
        ui.m.update(Msg::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
        assert!(ui.m.quit, "after {keys:?}");
    }
}

#[test]
fn a_key_dismisses_the_last_message() {
    let mut ui = Ui::many(1);
    ui.m.update(Msg::Added(1, Err(anyhow!("connection refused"))));
    ui.shows("connection refused");
    ui.code(KeyCode::Down);
    ui.lacks("connection refused");
}

#[test]
fn the_sections_are_a_key_away() {
    let mut ui = Ui::many(1);
    for (key, section, shows) in [
        ("2", Section::Watch, "Opening…"),
        ("3", Section::Following, "Opening…"),
        ("4", Section::Tv, "Opening…"),
        ("5", Section::Devices, "Share a folder"),
        ("6", Section::Settings, "Opening…"),
        ("1", Section::Downloads, "job0"),
        ("s", Section::Settings, "Opening…"),
        ("\x1b", Section::Downloads, "job0"),
    ] {
        ui.press(key);
        assert_eq!(ui.m.section, section, "after {key:?}");
        ui.shows(shows);
    }
    let mut seen = vec![];
    for _ in 0..6 {
        ui.code(KeyCode::Tab);
        seen.push(ui.m.section);
    }
    use Section::*;
    assert_eq!(seen, [Watch, Following, Tv, Devices, Settings, Downloads]);
    ui.code(KeyCode::BackTab);
    assert_eq!(ui.m.section, Settings);
    // In a text field they're text, and what was begun isn't dropped.
    ui.press("5a4");
    assert_eq!(ui.m.section, Devices);
    ui.press("\x1b4");
    assert_eq!(ui.m.section, Devices);
}

#[test]
fn space_does_what_comes_next() {
    use JobStatus::*;
    for (status, want) in [
        (Active, Some((Cmd::Pause, "space pause"))),
        (Paused, Some((Cmd::Resume, "space resume"))),
        (Queued, Some((Cmd::Resume, "space start now"))),
        (Failed, Some((Cmd::Retry, "space try again"))),
        (Canceled, Some((Cmd::Retry, "space download again"))),
        (Completed, None),
    ] {
        for keys in ["", "\n"] {
            let mut ui = Ui::new(vec![job("j", status)]);
            ui.press(keys);
            ui.shows(want.map_or("? keys", |(_, says)| says));
            match ui.press(" ") {
                Some(Effect::Jobs { cmd, ids }) => assert_eq!((Some(cmd), &ids[0][..]), (want.map(|w| w.0), "j")),
                None => assert!(want.is_none(), "{status:?}"),
                _ => panic!("{status:?}"),
            }
        }
    }
}

#[test]
fn all_can_be_paused_at_once() {
    for (status, want) in [
        (JobStatus::Active, Some((Cmd::PauseAll, "p pause all"))),
        (JobStatus::Queued, Some((Cmd::PauseAll, "p pause all"))),
        (JobStatus::Paused, Some((Cmd::ResumeAll, "p resume all"))),
        (JobStatus::Failed, None),
    ] {
        let mut ui = Ui::new(vec![job("a", status), job("b", JobStatus::Completed)]);
        ui.shows(want.map_or("enter open", |(_, says)| says));
        match ui.press("p") {
            Some(Effect::Jobs { cmd, .. }) => assert_eq!(Some(cmd), want.map(|w| w.0)),
            None => assert!(want.is_none(), "{status:?}"),
            _ => panic!("{status:?}"),
        }
    }
}

#[track_caller]
fn removed(e: Option<Effect>) -> (String, bool) {
    match e {
        Some(Effect::Remove { ids, purge, sure: false, .. }) => (ids.join(" "), purge),
        _ => panic!("nothing removed"),
    }
}

#[test]
fn removing_asks_first() {
    let mut ui = Ui::many(2);
    assert!(ui.press("D").is_none());
    ui.shows("Remove “job1.bin”?");
    ui.shows("✓ Delete its files too");
    assert_eq!(removed(ui.press("y")), ("job1".into(), true));
    assert_eq!(removed(ui.press("dy")), ("job1".into(), false));
    ui.m.update(Msg::NoBin {
        ids: vec!["job1".into()], torbox: false, why: "There’s no bin there, so it would be gone for good.".into()
    });
    ui.shows("Delete for good?");
    assert!(ui.press("n").is_none());
    ui.m.update(Msg::NoBin { ids: vec!["job1".into()], torbox: false, why: String::new() });
    assert!(matches!(ui.press("y"), Some(Effect::Remove { ids, sure: true, .. }) if ids == ["job1"]));
    assert!(ui.press("df").is_none(), "that's only ticked");
    assert_eq!(removed(ui.press("y")), ("job1".into(), true));
    assert!(ui.press("d\n").is_none());
    ui.lacks("Remove “job1.bin”?");
    assert!(ui.press("djy").is_none());
    assert!(Ui::new(vec![]).press("dy").is_none());
    // An opened one too. It closes once it's gone.
    assert_eq!(removed(ui.press("j\ndy")), ("job0".into(), false));
    assert!(ui.m.over.is_some());
    ui.m.update(Msg::Jobs(vec![job("job1", JobStatus::Paused)]));
    assert!(ui.m.over.is_none());
    ui.m.update(Msg::JobsDone { cmd: Cmd::Remove, total: 1, failed: vec![] });
    ui.shows("Removed");
}

#[test]
fn all_that_a_site_refused_again() {
    let mut refused = job("a", JobStatus::Failed);
    refused.job.kind = crate::store::JobType::Social;
    refused.job.error_msg = "yt-dlp: [youtube] a: Sign in to confirm you’re not a bot. Use --cookies".into();
    let mut ui = Ui::new(vec![refused, job("b", JobStatus::Failed)]);
    ui.shows("A try refused again");
    ui.shows("YouTube thinks this is a bot");
    assert!(matches!(ui.press("A"), Some(Effect::Jobs { cmd: Cmd::RetryRefused, .. })));
    let mut ui = Ui::new(vec![job("b", JobStatus::Failed)]);
    ui.lacks("try refused again");
    assert!(ui.press("A").is_none());
}

#[test]
fn a_finished_one_is_only_replaced_after_a_yes() {
    let mut ui = Ui::new(vec![job("b", JobStatus::Completed), job("a", JobStatus::Paused)]);
    assert!(matches!(ui.press("R"), Some(Effect::Jobs { cmd: Cmd::Retry, .. })));
    assert!(ui.press("jR").is_none());
    ui.shows("Download “b.bin” again?");
    assert!(matches!(ui.press("y"), Some(Effect::Jobs { cmd: Cmd::Retry, ids, .. }) if ids == ["b"]));
}

#[test]
fn actions_apply_to_the_ticked_jobs_in_order() {
    let mut ui = Ui::many(4);
    ui.press("vjvv");
    ui.shows("✓ job3");
    ui.shows("· job2");
    assert_eq!(ui.m.targets(), ["job3", "job1", "job0"]);
    ui.press("d");
    ui.shows("Remove 3 downloads?");
    ui.press("\x1b");
    ui.m.update(Msg::Jobs(vec![job("job0", JobStatus::Paused), job("job1", JobStatus::Paused)]));
    match ui.press("x") {
        Some(Effect::Jobs { cmd: Cmd::Cancel, ids }) => assert_eq!(ids, ["job1", "job0"]),
        _ => panic!("nothing canceled"),
    }
    assert!(ui.m.selected.is_empty());
    ui.press("g");
    assert_eq!(ui.m.targets(), ["job1"]);
    let done = |failed| Msg::JobsDone { cmd: Cmd::Cancel, total: 3, failed };
    ui.m.update(done(vec![anyhow!("first"), anyhow!("second")]));
    ui.shows("2 of 3 couldn’t be canceled: first");
    ui.m.update(done(vec![]));
    ui.shows("3 downloads canceled");
    ui.press("V");
    assert_eq!(ui.m.selected.len(), 2);
    ui.press("V");
    assert!(ui.m.selected.is_empty());
    // Those that can be are paused, whatever else is ticked.
    ui.m.update(Msg::Jobs(vec![job("a", JobStatus::Active), job("b", JobStatus::Completed), job("c", JobStatus::Active)]));
    assert!(matches!(ui.press("V "), Some(Effect::Jobs { cmd: Cmd::Pause, ids, .. }) if ids == ["c", "a"]));
}

#[test]
fn searching_narrows_the_list() {
    let mut ui = Ui::many(12);
    ui.press("/JOB1");
    assert_eq!(ui.ids(), "job11job10job1");
    ui.shows("/ JOB1");
    assert!(ui.press("\nd").is_none());
    ui.shows("Remove “job11.bin”?");
    ui.press("n\x1b");
    assert_eq!(ui.m.jobs.len(), 12);
    ui.press("/example.com/job7\n");
    assert_eq!(ui.ids(), "job7", "by its link too");
    ui.press("/x");
    ui.shows("No download matches “example.com/job7x”.");
    // On to what was found, right from the field.
    ui.press("\x08");
    ui.code(KeyCode::Down);
    assert!(matches!(ask(ui.press("\n")), Ask::Open(id) if id == "job7"));
}

#[test]
fn before_there_is_anything_it_says_how_to_begin() {
    let mut ui = Ui::new(vec![]);
    for (w, h) in [(100, 32), (80, 24), (60, 16)] {
        ui.resize(w, h);
        ui.shows("Give it a link. It does the rest.");
        ui.shows("Look through a server");
        ui.shows("a add");
    }
}

#[test]
fn sorting() {
    let j = |id: &str, name: &str, status, done, total, speed, eta| {
        let mut j = with(id, status, done, total);
        j.job.output = format!("/d/{name}");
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
    assert_eq!(ui.m.current().unwrap().job.id, "b", "the first one");
    ui.shows("▶ Name");
    ui.press("T");
    assert_eq!(ui.ids(), "cdba", "what's ready stays below");
    ui.shows("the usual way round");
    ui.press("Tt");
    assert_eq!(ui.m.order.sort, JobSort::Status);
    ui.press("j");
    ui.lacks("Sort by");
    ui.shows(" by state");

    ui.press("F");
    assert_eq!((ui.ids(), ui.m.cursor), ("dbc".into(), 0));
    ui.shows("only what’s on its way, by state");
    // It's the same the next time.
    let mut again = Model::new(ui.book());
    again.update(Msg::Jobs(ui.m.snapshot.clone()));
    assert_eq!((again.order, again.jobs.len()), (ui.m.order, 3));
    ui.press("FFF");
    ui.shows("There are none of those now.");
    ui.press("F");
    assert_eq!(ui.ids().len(), 4);
}

#[test]
fn a_folders_order_is_kept() {
    let all = ["/a.mkv", "/b.mp3", "/c.avi", "/sub/", "/tub/"];
    let mut ui = browsing(&all);
    let at = |ui: &Ui| ui.m.devices.servers.folder.as_ref().map(|f| f.shown[f.cursor].path.clone()).unwrap();
    ui.press("GT");
    ui.shows("Sort by");
    assert_eq!(at(&ui), "/tub/");
    ui.press("TttGt");
    ui.shows("▶ Type");
    assert_eq!(at(&ui), "/sub/");
    ui.press("GF");
    ui.lacks("Sort by");
    ui.shows("only videos, by type");
    ui.lacks("b.mp3");
    assert_eq!(at(&ui), "/sub/");

    // Also in the next folder, after which it's back where it was.
    ui.press("j\n");
    ui.answer(listing("/tub/", &["/tub/x.pdf"]));
    ui.shows("There are none of those here.");
    ui.code(KeyCode::Left);
    assert_eq!(at(&ui), "/tub/");
    // And once it's opened again.
    ui.press("\x1b\n");
    ui.answer(listing("/", &all));
    ui.shows("only videos, by type");
    ui.press("F");
    ui.shows("only music");
    ui.press("F");
    ui.shows("b.mp3");
    ui.lacks("only");

    ui.press("V");
    ui.shows("5 chosen");
    ui.press("V");
    ui.lacks("chosen");
    ui.press("G");
    let on = at(&ui);
    assert!(matches!(ask(ui.press("r")), Ask::List { dir, .. } if dir == "/"));
    ui.answer(listing("/", &["/0.avi", "/a.mkv", "/b.mp3", "/c.avi"]));
    assert_eq!(at(&ui), on);
}

#[test]
fn numbers_in_names_count() {
    let mut names = ["Track 10", "track 2", "Track 1", "a", "track", "Track 2b", "B2-10", "b2-9"];
    names.sort_by(|a, b| by_name(a, b));
    assert_eq!(names, ["a", "b2-9", "B2-10", "track", "Track 1", "track 2", "Track 2b", "Track 10"]);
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

// Adding a download.

fn adding(s: Settings) -> Ui {
    let mut ui = Ui::many(1);
    assert!(matches!(ask(ui.press("a")), Ask::Settings));
    assert!(ui.answer(Answer::Settings(Ok(s))).is_none(), "there's nothing to look at yet");
    ui
}

/// Types a link, and lets the moment pass after which it's looked at.
fn look_at(ui: &mut Ui, link: &str) -> Ask {
    let Ask::Settle(n) = ask(ui.press(link)) else { panic!("not looked at") };
    ask(ui.answer(Answer::Settled(n)))
}

#[track_caller]
fn added(e: Option<Effect>) -> Request {
    match e {
        Some(Effect::Add(mut r)) if r.len() == 1 => r.remove(0),
        _ => panic!("no download started"),
    }
}

fn found(ui: &Ui) -> (&Found, Kind) {
    match &ui.m.over {
        Some(Over::Add(a)) => (&a.found, a.kind()),
        _ => panic!("it closed"),
    }
}

fn listed(source: &str, paths: &[&str]) -> Answer {
    let file = |(index, path): (usize, &&str)| FileEntry { index, path: path.to_string(), length: 100, ..Default::default() };
    let files = paths.iter().enumerate().map(file).collect();
    Answer::TorrentFiles { source: source.into(), files: Ok(("Show".into(), files)) }
}

#[test]
fn a_link_is_enough_and_the_rest_can_be_set() {
    let mut ui = adding(Settings::default());
    ui.press("\n");
    ui.shows("Paste a link first.");
    let r = added(ui.press("https://example.com/a.iso\n\n"));
    assert_eq!((r.cmd, &r.source[..], &r.output[..], r.limit_rate), (Cmd::AddUrl, "https://example.com/a.iso", "", 0));
    assert!(ui.m.over.is_none());
    ui.shows("Starting…");
    ui.m.update(Msg::Added(1, Ok(())));
    ui.shows("Download started");

    let mut ui = adding(Settings::default());
    ui.press("https://example.com/a.iso\nk\nj\nfast\n");
    ui.shows("fast");
    assert!(ui.press("\n").is_none(), "that isn't a speed");
    ui.press("\x08\x08\x08\x082M\nkkk\n~/x.iso");
    ui.code(KeyCode::Down);
    let r = added(ui.press("G\n"));
    assert_eq!((&r.output[..], r.limit_rate), ("~/x.iso", 2 << 20));
}

#[test]
fn what_a_link_leads_to_shows_before_it_is_downloaded() {
    let mut ui = adding(Settings::default());
    let link = "https://www.example.com/a?id=1";
    let Ask::Settle(first) = ask(ui.press(&link[..link.len() - 1])) else { panic!() };
    let Ask::Settle(n) = ask(ui.press("1")) else { panic!() };
    assert!(ui.answer(Answer::Settled(first)).is_none(), "there's more of it by now");
    assert!(matches!(ask(ui.answer(Answer::Settled(n))), Ask::LookAtFile(l) if l == link));
    ui.shows("Having a look…");
    let file = |of: &str, name: &str, size, page| Answer::File {
        link: of.into(),
        found: Ok(Look { name: name.into(), size, page, playlist: None }),
    };
    ui.answer(file("https://other", "other.zip", 5, false));
    ui.lacks("other.zip");
    ui.answer(file(link, "Big Film.mkv", 3 << 20, false));
    ui.shows("Big Film.mkv");
    ui.shows("3.0 MiB · example.com");
    ui.shows("Download · 3.0 MiB");
    // It was what's behind that link, and no other.
    ui.press("5");
    ui.lacks("Big Film.mkv");
    ui.lacks("3.0 MiB");

    let mut ui = adding(Settings::default());
    look_at(&mut ui, "https://example.com/news");
    ui.answer(file("https://example.com/news", "news", -1, true));
    ui.shows("If there’s a video in it, choose");
    let mut ui = adding(Settings::default());
    look_at(&mut ui, "https://example.com/x.zip");
    ui.answer(Answer::File { link: "https://example.com/x.zip".into(), found: Err(anyhow!("404 Not Found")) });
    ui.shows("Couldn’t look it up");
    ui.shows("404 Not Found");
    assert_eq!(added(ui.press("\n\n")).source, "https://example.com/x.zip", "it may still work");
    // Half a link isn't worth a look.
    let mut ui = adding(Settings::default());
    let Ask::Settle(n) = ask(ui.press("https:/")) else { panic!() };
    assert!(ui.answer(Answer::Settled(n)).is_none());
}

/// Windows types what's pasted, and says that a key is let go, too.
#[tokio::test]
async fn a_link_typed_at_once_was_pasted() {
    let run = async |text: &str, later: &str| {
        let key = |c: char| {
            let code = if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) };
            let k = |kind| std::io::Result::Ok(Event::Key(KeyEvent { kind, ..KeyEvent::from(code) }));
            [k(KeyEventKind::Press), k(KeyEventKind::Release)]
        };
        let now = stream::iter(text.chars().flat_map(key));
        let pause = stream::once(tokio::time::sleep(std::time::Duration::from_millis(60)));
        let mut events = Box::pin(now.chain(pause.flat_map(|()| stream::iter(later.chars().flat_map(key)))));
        let first = super::read(events.next().await.unwrap().unwrap()).unwrap();
        let said = |m: Msg| match m {
            Msg::Paste(s) => format!("[{s}]"),
            Msg::Key(k) => k.code.to_string(),
            _ => panic!(),
        };
        super::gather(first, &mut events).await.into_iter().map(said).collect::<String>()
    };
    assert_eq!(run("https://a.b/c", "").await, "[https://a.b/c]");
    assert_eq!(run("magnet:?xt=1\n", "p").await, "[magnet:?xt=1\n]");
    assert_eq!(run("jjj", "https://a.b/c").await, "jjj");
    assert_eq!(run("p", "").await, "p");
}

#[test]
fn pasting_types_into_fields_and_a_link_opens_one() {
    let mut ui = adding(Settings::default());
    let Ask::Settle(n) = ask(ui.m.update(Msg::Paste(" https://example.com/a.iso\n".into()))) else { panic!("not looked at") };
    assert!(matches!(ask(ui.answer(Answer::Settled(n))), Ask::LookAtFile(_)));
    ui.shows("https://example.com/a.iso");
    assert_eq!(added(ui.press("\n\n")).source, "https://example.com/a.iso");
    // Not as a string of commands.
    for text in ["q", "dy", "https:nonsense"] {
        assert!(ui.m.update(Msg::Paste(text.into())).is_none());
        assert!(!ui.m.quit && ui.m.over.is_none());
    }
    assert!(matches!(ask(ui.m.update(Msg::Paste("https://example.com/b.iso\n".into()))), Ask::Settings));
    let look = ui.answer(Answer::Settings(Ok(Settings::default())));
    assert!(matches!(ask(look), Ask::LookAtFile(l) if l == "https://example.com/b.iso"));
    assert_eq!(added(ui.press("\n")).source, "https://example.com/b.iso");
    // Several are all shown, and can be left out one by one.
    ui.m.update(Msg::Paste("https://example.com/1\nhttps://example.com/2\n".into()));
    ui.shows("Add 2 downloads");
    ui.answer(Answer::Settings(Ok(Settings::default())));
    match ui.press("\n") {
        Some(Effect::Web(w)) => {
            assert_eq!(w.ask.path, "/api/jobs");
            assert_eq!(w.ask.body["links"], serde_json::json!(["https://example.com/1", "https://example.com/2"]));
        }
        _ => panic!("not started"),
    }
}

#[test]
fn videos_come_in_the_qualities_they_have() {
    let link = "https://youtube.com/watch?v=1&list=2";
    let video = |single, lines, count| {
        let sizes = [("best", 900 << 20), ("720p", 5 << 20)].into();
        let p = Preview { name: "A talk".into(), duration: 3900.0, live: false, count, lines, sizes, ..Default::default() };
        Answer::Video { link: link.into(), single, found: Ok(p) }
    };
    let mut ui = adding(Settings::default());
    assert!(matches!(look_at(&mut ui, link), Ask::LookAtVideo { single: true, .. }));
    assert_eq!(found(&ui).1, Kind::Video);
    ui.press("\n");
    ui.shows("Only this video");
    ui.answer(video(true, 2160, 1));
    ui.shows("A talk");
    ui.shows("1 h 5 min · youtube.com");
    ui.shows("Best · 4K");
    ui.shows("Download · 900 MiB");
    // Up over the speed limit, the folder and the list to the quality.
    ui.press("kkkkkll");
    ui.shows("Download · 5.0 MiB");
    ui.press("G");
    match ui.press("\n") {
        Some(Effect::PlayLink { link: l, format }) => assert_eq!((&l[..], &format[..]), (link, PRESETS[2].format)),
        _ => panic!("not played"),
    }
    ui.shows("Starting the player…");

    let mut ui = adding(Settings::default());
    look_at(&mut ui, link);
    ui.answer(video(true, 480, 1));
    ui.shows("Best · 480p");
    ui.press("\nkkkkk");
    let mut seen = vec![];
    for _ in 0..3 {
        ui.press("l");
        let Some(Over::Add(a)) = &ui.m.over else { panic!() };
        seen.push(PRESETS[a.quality].name);
    }
    assert_eq!(seen, ["worst", "audio", "best"], "480p is the best there is, and it has no more");
    ui.press("h");
    // All of the list is another thing to look at.
    assert!(matches!(ask(ui.press("jl")), Ask::LookAtVideo { single: false, .. }));
    ui.answer(video(true, 480, 1));
    assert!(matches!(found(&ui).0, Found::Asked), "that was about the one");
    ui.answer(video(false, 0, 12));
    ui.shows("12 songs · youtube.com");
    ui.shows("Download 12 songs");
    ui.lacks("Watch without saving it");
    let r = added(ui.press("G\n"));
    assert_eq!((r.cmd, &r.format[..]), (Cmd::AddSocial, PRESETS[5].format));
    assert!(!r.options.single && r.options.title == "A talk");
}

#[test]
fn what_kind_it_is_can_be_said_by_hand() {
    let mut ui = adding(Settings::default());
    look_at(&mut ui, "https://example.com/watch/1");
    assert_eq!(found(&ui).1, Kind::File);
    ui.press("\ng");
    assert!(matches!(ask(ui.press("jl")), Ask::LookAtVideo { single: false, .. }));
    // It stays that, whatever the link looks like now.
    ui.press("k\n?a.torrent");
    assert_eq!(found(&ui).1, Kind::Video);
    let r = added(ui.press("\n\n"));
    assert!(r.cmd == Cmd::AddSocial && !r.options.single && r.format.is_empty());
}

#[test]
fn a_torrents_files_can_be_picked() {
    let mut ui = adding(Settings::default());
    let link = "magnet:?xt=urn:btih:abc";
    assert!(matches!(look_at(&mut ui, link), Ask::TorrentFiles(s) if s == link));
    ui.shows("Asking other people what’s in it.");
    ui.answer(listed("magnet:other", &["wrong", "torrent"]));
    ui.shows("Asking other people");
    ui.answer(listed(link, &["Show/e01.mkv", "Show/e02.mkv", "Show/sample.mkv"]));
    ui.shows("Torrent · 300 B · 3 files");
    ui.lacks("TorBox");
    ui.press("\nkkkk\nn");
    ui.shows("Tick at least one file.");
    ui.press("\njjjj");
    assert!(ui.press("\n").is_none());
    ui.shows("Tick at least one file.");
    ui.press("kkkk\n  \n");
    ui.shows("2 files of 3, 200 B");
    ui.shows("Download 2 files · 200 B");
    let r = added(ui.press("jjjj\n"));
    assert_eq!((r.cmd, &r.options.torrent_files[..], &r.options.via[..]), (Cmd::AddTorrent, "1-2", ""));
}

#[test]
fn one_file_or_no_list_leaves_nothing_to_pick() {
    let mut ui = adding(Settings::default());
    look_at(&mut ui, "magnet:?x");
    ui.answer(listed("magnet:?x", &["film.mkv"]));
    ui.shows("Torrent · 100 B");
    ui.lacks("Files  ");
    assert_eq!(added(ui.press("\n\n")).options.torrent_files, "");

    let mut ui = adding(Settings::default());
    look_at(&mut ui, "magnet:?x");
    ui.answer(Answer::TorrentFiles { source: "magnet:?x".into(), files: Err(anyhow!("no peers")) });
    ui.shows("Couldn’t list its files");
    ui.shows("no peers");
    assert_eq!(added(ui.press("\n\n")).options.torrent_files, "");
}

#[test]
fn torbox_is_offered_once_set_up() {
    for (torbox_default, via, other) in [(true, "torbox", "p2p"), (false, "p2p", "torbox")] {
        let start = || {
            let mut ui = adding(Settings { torbox_api_key: "k".into(), torbox_default, ..Default::default() });
            look_at(&mut ui, "magnet:?x");
            ui.answer(listed("magnet:?x", &["film.mkv"]));
            ui.shows("Download with");
            ui
        };
        assert_eq!(added(start().press("\n\n")).options.via, via);
        assert_eq!(added(start().press("\nkkkkljjjj\n")).options.via, other);
    }
    let mut ui = adding(Settings { torbox_api_key: "k".into(), torbox_default: true, ..Default::default() });
    look_at(&mut ui, "magnet:?x");
    ui.answer(listed("magnet:?x", &["a.mkv", "b.mkv"]));
    ui.press("\n");
    let only = added(ui.press("kkkkklljjjj\n")).options;
    assert!(only.torbox_only && only.via == "torbox" && only.torrent_files.is_empty(), "{only:?}");
}

#[tokio::test]
async fn requests_are_completed_like_the_command_lines() {
    let custom = std::env::temp_dir().join("custom.iso").to_str().unwrap().to_string();
    let named = Request { source: "https://example.com/a.iso".into(), output: custom.clone(), ..Request::new(Cmd::AddUrl) };
    let r = effects::prepare(named).await.unwrap();
    assert_eq!((r.output, r.concurrency), (custom, 4));
    let dir = std::env::temp_dir().join("isos").to_str().unwrap().to_string();
    let torrent = Request { source: "x.torrent".into(), output: dir.clone() + "/", ..Request::new(Cmd::AddTorrent) };
    let r = effects::prepare(torrent).await.unwrap();
    assert!(Path::new(&r.source).is_absolute());
    assert_eq!(r.output, dir);
}

// The servers.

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
    assert!(matches!(ask(ui.press("5\n")), Ask::List { dir, .. } if dir == "/"));
    ui.shows("Opening…");
    ui.answer(listing("/", paths));
    ui
}

fn listing(dir: &str, paths: &[&str]) -> Answer {
    let entry = |p: &&str| Entry { path: p.to_string(), is_dir: p.ends_with('/'), size: Some(1 << 30), modified: None };
    Answer::Listed { server: "nas".into(), dir: dir.into(), entries: Ok(paths.iter().map(entry).collect()) }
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

fn wipe(ui: &mut Ui) {
    ui.m.update(Msg::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)));
}

#[test]
fn a_connection_can_be_added_and_removed() {
    let mut ui = Ui::many(1);
    ui.press("5");
    ui.shows("Add a server…");
    ui.press("agopher://h/");
    ui.code(KeyCode::Down);
    ui.press("\nmy nas!\n");
    ui.shows("A name can only have letters, digits, - and _ in it.");
    ui.press("\x08\x08\x08\x08\x08nas\nG\n");
    ui.shows("must start with http");
    ui.press("g\n");
    wipe(&mut ui);
    ui.press("\nG\n");
    ui.shows("It needs an address.");
    ui.press("g\nhttps://dav.example.com/\njj\nalice");
    // On to the next one from the field itself.
    ui.code(KeyCode::Tab);
    ui.press("\nsecret");
    ui.shows("••••••");
    ui.lacks("secret");
    ui.press("\nj ");
    assert!(ui.press("j\n").is_none());
    ui.shows("“mynas” saved");
    ui.shows("dav.example.com");
    let c = ui.book().get("mynas").unwrap();
    assert_eq!((&c.username[..], &c.password[..], c.insecure), ("alice", "secret", true));

    ui.press("d");
    ui.shows("Remove the server “mynas”?");
    ui.press("n");
    assert!(ui.book().get("mynas").is_ok());
    ui.press("dy");
    assert!(ui.book().get("mynas").is_err());
    ui.press("j");
    ui.lacks("mynas");
}

#[test]
fn browsing_fetches_the_ticked_or_current_or_whole_folder() {
    let all = ["/a.txt", "/b.txt", "/sub/"];
    assert_eq!(fetched(browsing(&all).press("d")), ["/sub/"]);
    assert_eq!(fetched(browsing(&all).press("G  gj d")), ["/a.txt"]);
    let mut ui = browsing(&all);
    ui.press(" G g");
    ui.shows("2 chosen, 2.0 GiB, to ");
    assert_eq!(fetched(ui.press("d")), ["/b.txt", "/sub/"]);
    let mut ui = browsing(&all);
    assert!(matches!(ask(ui.press("\n")), Ask::List { dir, .. } if dir == "/sub/"));
    assert!(ui.press("D").is_none(), "not while it's still loading");
    ui.answer(listing("/sub/", &["/sub/x"]));
    assert_eq!(fetched(ui.press("D")), ["/sub/"]);
    ui.shows("Starting…");
    ui.m.update(Msg::Fetching { started: 2, output: "/d/sub".into(), err: None });
    ui.shows("2 downloads started, into /d/sub");
    ui.shows("nas:/sub/");
}

#[test]
fn searching_narrows_the_folder() {
    let mut ui = browsing(&["/vacation-photos/", "/report.pdf", "/Report-final.docx"]);
    ui.press("/report");
    ui.lacks("vacation");
    ui.shows("Report-final.docx");
    ui.press("\n");
    ui.shows("/ report");
    assert_eq!(fetched(ui.press("jd")), ["/report.pdf"]);

    let mut ui = browsing(&["/sub/", "/b.txt"]);
    ui.press("/b.t\x1b");
    ui.shows("sub/");
    ui.press("/zzz");
    ui.shows("Nothing in this folder matches.");
    ui.press("\x08\x08\x08s\n\n");
    ui.answer(listing("/sub/", &["/sub/b.txt"]));
    ui.shows("b.txt");
    assert!(ui.press("/").is_none());
    ui.shows("type a part of the name");
}

#[test]
fn a_folder_seen_before_needs_no_request() {
    let mut ui = browsing(&["/sub/"]);
    ui.press("\n");
    ui.answer(listing("/sub/", &["/sub/deeper/"]));
    ui.press("\n");
    ui.answer(listing("/sub/deeper/", &[]));
    ui.shows("This folder is empty.");
    assert!(ui.press("\x08").is_none());
    ui.shows("nas:/sub/ ");
    assert!(ui.press("\x08").is_none());
    ui.shows("nas:/ ");
    // Out of the top one it's back to the servers, and in again.
    assert!(ui.press("\x08").is_none());
    ui.shows("nas.example.com");
    ui.press("\n");
    ui.answer(listing("/", &["/sub/"]));
    // Other sections leave it where it is.
    ui.press("15");
    ui.shows("nas:/ ");
}

#[test]
fn late_and_failed_listings() {
    let mut ui = browsing(&["/a/", "/b/"]);
    ui.press("\n");
    ui.answer(listing("/b/", &["/b/stale"]));
    ui.shows("Opening…");
    let of = |server: &str, entries| Answer::Listed { server: server.into(), dir: "/a/".into(), entries };
    ui.answer(of("other", Ok(vec![])));
    ui.shows("Opening…");
    ui.answer(of("nas", Err(anyhow!("502 Bad Gateway"))));
    ui.shows("502 Bad Gateway");
    // Still there to try again, or to pick another.
    assert!(ui.current().1.contains(" a/"));
    assert!(matches!(ask(ui.press("\n")), Ask::List { dir, .. } if dir == "/a/"));
    // It's taken even if it comes while something else is looked at.
    ui.press("1");
    ui.answer(listing("/a/", &["/a/here"]));
    ui.press("5");
    ui.shows("here");
}

#[test]
fn the_browser_fits_the_screen() {
    let paths: Vec<String> = (0..300).map(|i| format!("/file{i:03}.mkv")).collect();
    let mut ui = browsing(&paths.iter().map(|p| &p[..]).collect::<Vec<_>>());
    for (w, h) in [(120, 40), (60, 24), (40, 20)] {
        ui.resize(w, h);
        ui.press(&("g".to_string() + &"j".repeat(150)));
        ui.shows("nas:/");
        assert_eq!(ui.find("file150").1, ui.current().0);
        ui.shows("esc back");
        ui.shows("▐");
        ui.press("/");
        ui.shows("/ type a part");
        ui.press("\n");
    }
}

#[test]
fn remote_names_use_the_width_there_is() {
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
    ui.shows("Starting the player…");
    let (url, auth) = effects::remote(&conn, &path).unwrap();
    assert_eq!(url, "https://nas.example.com/dav/movie.mkv");
    assert_eq!(auth.password, "s3cret");
}

#[tokio::test]
async fn listing_asks_the_server() {
    let dav = webdav::tests::dav(vec![("/a.txt", Bytes::from("hi")), ("/sub/b.txt", Bytes::new())]);
    let srv = testutil::serve(move |r| dav(&r)).await;
    let client = Client::connect(&nas(&srv.url("/dav/"))).unwrap();
    match Effect::Ask(7, Ask::List { at: Server::Dav(client), server: "nas".into(), dir: "/".into() }).run().await {
        Msg::Answer(7, Answer::Listed { server, dir, entries }) => {
            assert_eq!((&server[..], &dir[..]), ("nas", "/"));
            assert_eq!(entries.unwrap().len(), 2);
        }
        _ => panic!("no listing"),
    }
}

// Settings.

fn settings(s: Settings) -> Ui {
    let mut ui = Ui::many(1);
    assert!(matches!(ask(ui.press("s")), Ask::Settings));
    ui.shows("Opening…");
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

/// A setting's label, and whether it's on or what it's set to.
#[track_caller]
fn set_to(ui: &Ui, label: &str, value: &str) {
    let line = ui.screen().lines().find(|l| l.contains(label)).unwrap_or_default().to_string();
    assert!(line.contains(&format!("  {value}")), "{label} isn't {value}:\n{}", ui.screen());
}

#[test]
fn settings_save_as_they_change() {
    let mut ui = settings(Settings { max_concurrent: 4, ..Default::default() });
    ui.press("j\n\x08x\n");
    ui.shows("It must be a whole number, or nothing for no limit.");
    let s = saved(ui.press("\x087\n"));
    assert_eq!(s.max_concurrent, 7);
    assert!(ui.press("jjj\n").is_none(), "a second edit waits for the first");
    set_to(&ui, "Try again when one fails", "on");
    // And then follows it, without undoing it.
    let s = saved(ui.answer(Answer::Saved(Ok(s))));
    assert!(s.auto_retry && s.max_concurrent == 7);
    ui.lacks("How many times");
    ui.answer(Answer::Saved(Ok(s)));
    ui.shows("Saved");
    ui.shows("How many times");
    ui.press("\n");
    set_to(&ui, "Try again when one fails", "off");
    ui.answer(Answer::Saved(Err(anyhow!("nope"))));
    ui.shows("nope");
    set_to(&ui, "Try again when one fails", "on");
    ui.press("k");
    ui.lacks("nope");
    // Leaving a field as it was saves nothing.
    assert!(ui.press("gj\n\n").is_none());
    assert!(ui.press("\n9\x1b").is_none());
    set_to(&ui, "At the same time", "7");
    assert_eq!(saved(ui.press("\n\x08\n")).max_concurrent, 0);
}

/// Which browsers there are is up to the computer, but what's saved is shown.
#[test]
fn a_browser_to_sign_in_with() {
    let at = ALL.iter().position(|f| f.label == "Sign in to video sites with").unwrap();
    let set = Settings { sign_in_with: "safari".into(), ..Default::default() };
    let above = ALL[..at].iter().filter(|f| (f.shown)(&set)).count();
    let mut ui = settings(set);
    ui.press(&"j".repeat(above));
    ui.shows("Google can restrict an account");
    let was = saved(ui.press(" "));
    assert_ne!(was.sign_in_with, "safari");
    assert!(was.sign_in_with.is_empty() || crate::browsers::name(&was.sign_in_with).is_some());
}

#[test]
fn a_saved_secret_is_never_shown() {
    let at = ALL.iter().position(|f| f.label == "Password" && matches!(f.edit, Edit::Secret(_))).unwrap();
    // Some of those above it aren't there while what they belong to is off.
    let start = || {
        let set = Settings { webui_password: "hunter2".into(), auto_retry: false, ..Default::default() };
        let above = ALL[..at].iter().filter(|f| (f.shown)(&set)).count();
        let mut ui = settings(set);
        ui.press(&"j".repeat(above));
        ui
    };
    let mut ui = start();
    set_to(&ui, "Password", "saved");
    ui.lacks("hunter2");
    assert!(ui.press("\n\n").is_none(), "nothing changes");
    let s = start().press("\n-\n");
    assert_eq!(saved(s).webui_password, "");
    let mut ui = start();
    ui.press("\nkoala");
    ui.shows("•••••");
    ui.lacks("koala");
    assert_eq!(saved(ui.press("\n")).webui_password, "koala");
    // Other settings don't touch it.
    let mut ui = start();
    assert_eq!(saved(ui.press("gj\n3\n")).webui_password, "hunter2");
}

#[test]
fn settings_stay_in_bounds_and_on_screen() {
    let mut ui = settings(Settings { torbox_api_key: "k".into(), ..Default::default() });
    for (w, h) in [(140, 30), (80, 24), (60, 16), (40, 14)] {
        ui.resize(w, h);
        ui.press("g");
        assert_eq!(ui.find("Download folder").1, ui.current().0);
        for _ in 0..ALL.len() + 2 {
            ui.press("j");
            ui.current();
        }
        assert_eq!(ui.find("Updates").1, ui.current().0);
        ui.shows("q quit");
    }
    // Only with a key are there torrents to fetch that way.
    settings(Settings::default()).lacks("Keep them in my");
}

#[test]
fn late_settings_are_ignored() {
    let mut ui = settings(Settings::default());
    let before = ui.m.opened;
    ui.press("\x1b");
    ui.m.update(Msg::Answer(before, Answer::Settings(Ok(Settings::default()))));
    assert!(ui.m.over.is_none());
    ui.press("s");
    ui.m.update(Msg::Answer(before, Answer::Settings(Ok(Settings::default()))));
    ui.shows("Opening…");
    // Nothing to edit yet, so nothing that could be saved over the rest.
    assert!(ui.press("jjj\n").is_none());
}

/// Whoever knows one of them knows the other.
#[test]
fn the_page_calls_things_the_same() {
    let page = crate::webui::all_of("index.html") + &crate::webui::all_of(".js");
    // These are only here: the page can't turn itself on.
    let own = ["The page in a browser", "Open it from my other devices"];
    for label in ALL.iter().map(|a| a.label).chain(super::page::SECTIONS).filter(|l| !own.contains(l)) {
        assert!(page.contains(label), "{label:?} isn't in the page");
    }
}

// Sharing a folder.

/// The form, about to share a folder of its own on any free port, with
/// what's typed after that.
fn sharing(keys: &str) -> Ui {
    let mut ui = Ui::many(1);
    ui.press("5h\n");
    wipe(&mut ui);
    let dir = ui.dir.path().to_str().unwrap().to_string();
    ui.press(&format!("{dir}\njjjjj\n\x08\x08\x08\x080\n{keys}"));
    ui
}

#[test]
fn the_share_form_checks_itself() {
    let mut ui = Ui::many(1);
    ui.press("5h\n/does/not/exist\nG\n");
    ui.shows("isn’t a folder.");
    let mut ui = sharing("\n\x08nope\n");
    ui.shows("A port is a number up to 65535.");
    ui.press("\x1b");

    let config = |e| match ask(e) {
        Ask::Serve(c) => c,
        _ => panic!("not shared"),
    };
    let mut ui = sharing("");
    let password = ui.m.devices.sharing.form.text(share::PASSWORD);
    ui.shows(&password);
    let c = config(ui.press("G\n"));
    assert_eq!((c.password, &c.username[..], &c.host[..], c.port), (password, "", "0.0.0.0", 0));
    assert!(!c.allow_write && !c.self_signed && !c.insecure_no_auth);
    ui.shows("Starting…");
    ui.answer(Answer::Serving(Err(anyhow!("address in use"))));
    ui.shows("address in use");

    // The password goes with the choice to have one.
    let mut ui = sharing("ggjl");
    ui.shows("without a password");
    ui.lacks("Username");
    let c = config(ui.press("j jj G\n"));
    assert!(c.password.is_empty() && c.insecure_no_auth && c.allow_write && c.self_signed);
    let mut ui = sharing("ggjh");
    ui.shows("Only what runs on this computer can open it.");
    let c = config(ui.press("G\n"));
    assert!(c.password.is_empty() && !c.insecure_no_auth && c.host == "127.0.0.1");
    let mut ui = sharing("ggjj\n");
    wipe(&mut ui);
    assert!(ui.press("\nG\n").is_none());
    ui.shows("Set a password, or let anyone nearby open it.");
}

#[tokio::test]
async fn sharing_starts_and_stops() {
    let mut ui = sharing("ggjh");
    let Some(effect @ Effect::Ask(_, Ask::Serve(_))) = ui.press("G\n") else { panic!("not shared") };
    // It starts whatever is looked at meanwhile, and stays.
    ui.press("1");
    ui.m.update(effect.run().await);
    ui.shows("5 Devices ●");
    ui.press("5h");
    ui.shows("on this computer only");
    ui.shows("others can look and copy");
    ui.press("\n");
    ui.shows("others can add, change and delete");
    let line = ui.screen().lines().find(|l| l.contains("Address")).unwrap().to_string();
    let addr = line.split_whitespace().nth(2).unwrap();
    assert!(tokio::net::TcpStream::connect(addr).await.is_ok());
    // Leaving would end it.
    ui.press("q");
    ui.shows("Stop sharing “");
    ui.press("n");
    assert!(!ui.m.quit);
    ui.press("q");
    assert!(!ui.m.quit);
    ui.press("y");
    assert!(ui.m.quit);
    ui.press("x");
    ui.shows("Share a folder…");
    ui.lacks("Devices ●");
    testutil::closed(addr).await;
}

fn open_share(host: &str, password: &str) -> Share {
    Share {
        place: crate::fileserver::Place::new("/srv/Holiday".into(), Default::default()),
        host: host.into(),
        port: 8080,
        tls: false,
        username: String::new(),
        password: password.into(),
        key: "0123456789abcdef0123456789abcdef".into(),
        write: Default::default(),
        _server: None,
    }
}

#[test]
fn a_share_says_how_to_get_there() {
    let mut ui = Ui::many(1);
    ui.press("5h");
    ui.answer(Answer::Serving(Ok(open_share("192.168.1.50", "quiet-otter-1234"))));
    let code = qr::lines("http://192.168.1.50:8080/?k=0123456789abcdef0123456789abcdef");
    for (w, h, fits) in [(100, 32, true), (80, 24, true), (72, 24, true), (71, 40, false), (100, 22, false), (60, 16, false)] {
        ui.resize(w, h);
        for want in ["Sharing Holiday", "192.168.1.50:8080", "quiet-otter-1234", "Username", "Stop sharing"] {
            ui.shows(want);
        }
        let s = ui.screen();
        // Every square of it, and it's what the camera is pointed at.
        let whole = code.iter().all(|l| s.contains(l.trim_end()));
        assert_eq!(whole, fits, "{w}x{h}:\n{s}");
        assert_eq!(s.contains("Point a"), fits, "{s}");
        assert_eq!(s.contains("In a larger window"), !fits);
    }
    ui.resize(100, 32);
    let (x, y) = ui.find(&code[1]);
    let b = ui.buffer();
    let wide = code[0].width() as u16;
    assert!((x..x + wide).all(|x| b[(x, y)].fg == Color::Rgb(255, 255, 255) && b[(x, y)].bg == Color::Rgb(0, 0, 0)));
    ui.shows("as a drive 192.168.1.50:8080/dav/ (WebDAV)");

    let mut ui = Ui::many(1);
    ui.press("5h");
    ui.answer(Answer::Serving(Ok(open_share("127.0.0.1", ""))));
    ui.shows("none is needed");
    ui.lacks("camera");
}

// An opened download.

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
    assert!(matches!(ask(ui.press("i")), Ask::Open(id) if id == "j1"));
    ui.shows("Getting the list of files…");
    let again = ui.answer(job_files(files(), false));
    assert!(matches!(ask(again), Ask::RefreshJobFiles(_)));
    for want in
        ["S01E01.mkv", "extras.nfo", "3 files · 1 of them here", "25% of 1000 B", "Left out · 10 B", "magnet:?xt=urn:btih:abc", "just now"]
    {
        ui.shows(want);
    }
    ui.press("\x1b");
    assert!(ui.m.over.is_none());

    let mut done = torrent("j1");
    done.job.status = JobStatus::Completed;
    let mut ui = Ui::new(vec![done]);
    ui.press("i");
    assert!(ui.answer(job_files(files(), false)).is_none(), "a finished job's list doesn't change");
    // One file with the download's own name says nothing new.
    let mut ui = Ui::many(1);
    ui.press("\n");
    ui.answer(job_files(vec![FileEntry { path: "job0.bin".into(), ..Default::default() }], false));
    ui.lacks("1 file");
    ui.lacks("Getting");
    ui.shows("https://example.com/job0");
    ui.shows("/d");
}

#[test]
fn an_opened_one_shows_how_far_it_is() {
    let mut j = with("film", JobStatus::Active, 30, 100);
    (j.speed_bps, j.eta_seconds) = (10.0, 7);
    let mut ui = Ui::new(vec![j]);
    ui.press("\n");
    ui.shows("30 B here · 10 B/s · 7 s left");
    ui.shows("30%");
    ui.resize(60, 18);
    ui.shows("30%");
    // Why it isn't going on is said in full.
    let mut j = with("film", JobStatus::Failed, 30, 100);
    j.job.error_msg = "The certificate has expired. ".repeat(5);
    ui.m.update(Msg::Jobs(vec![j]));
    let flat = ui.screen().replace('│', " ").split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(flat.matches("The certificate has expired").count(), 5, "{flat}");
}

#[test]
fn a_running_torrents_files_can_be_ticked() {
    let mut ui = Ui::new(vec![torrent("j1")]);
    ui.press("i");
    ui.answer(job_files(files(), true));
    ui.shows("x tick");
    // They're in order: the extras, then the two episodes.
    ui.press("xjx");
    ui.shows("2 files of 3, 1010 B");
    ui.shows("s apply");
    let mut now = files();
    now[1].skipped = true;
    ui.answer(job_files(now, true));
    ui.shows("2 files of 3, 1010 B");
    ui.press("gx");
    ui.lacks("s apply");
    assert!(ui.press("ns").is_none());
    ui.shows("Tick at least one file.");
    ui.press("u");
    ui.lacks("Tick at least");
    ui.lacks("s apply");
    match ask(ui.press("as")) {
        Ask::SelectFiles { job, spec } => assert_eq!((&job[..], &spec[..]), ("j1", "")),
        _ => panic!("not applied"),
    }
    ui.press("gxs");
    ui.answer(Answer::FilesSelected(Ok(())));
    ui.shows("Applied");
    // Space is for the download itself.
    assert!(matches!(ui.press(" "), Some(Effect::Jobs { cmd: Cmd::Pause, .. })));
}

#[test]
fn a_stopped_torrents_files_can_be_asked_for() {
    let mut j = torrent("j1");
    j.job.status = JobStatus::Completed;
    let mut ui = Ui::new(vec![j]);
    ui.press("i");
    ui.answer(job_files(files()[..1].to_vec(), false));
    assert!(matches!(ask(ui.press("x")), Ask::TorrentChoice(_)));
    ui.shows("Asking other people for the list of files.");
    ui.answer(Answer::TorrentChoice(Ok(files())));
    ui.shows("This torrent is finished. It starts again to fetch what you add");
    let Some(Over::Details(d)) = &ui.m.over else { panic!() };
    assert!(d.choosing == Some(Choosing::Offline));
    match ask(ui.press("g s")) {
        Ask::SelectFiles { spec, .. } => assert_eq!(spec, ""),
        _ => panic!("not applied"),
    }
    assert!(matches!(ask(ui.answer(Answer::FilesSelected(Ok(())))), Ask::RefreshJobFiles(_)));
    // It can be left as it was.
    ui.press("x");
    ui.answer(Answer::TorrentChoice(Ok(files())));
    assert!(matches!(ask(ui.press("n\x1b")), Ask::JobFiles(_)));
    assert!(ui.m.over.is_some());
    ui.press("x");
    ui.answer(Answer::TorrentChoice(Err(anyhow!("no peers"))));
    ui.shows("Couldn’t list the files: no peers");
}

#[test]
fn a_long_file_list_scrolls_to_its_end_and_no_further() {
    let many = |live| {
        let f = |index| FileEntry { index, path: format!("file{index:03}"), length: 9, ..Default::default() };
        job_files((0..100).map(f).collect(), live)
    };
    for live in [false, true] {
        for (w, h) in [(120, 30), (60, 20), (60, 16)] {
            let mut ui = Ui::new(vec![torrent("j1")]);
            ui.resize(w, h);
            ui.press("i");
            ui.answer(many(live));
            ui.shows("file000");
            ui.press(&"f".repeat(100));
            assert_eq!(ui.find("file099").1, ui.current().0);
            ui.shows("esc back");
            ui.press(&"k".repeat(99));
            assert_eq!(ui.find("file000").1, ui.current().0);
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
    ui.shows("Playing /d/m.mkv");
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

// Going through folders.

fn looked(ui: &mut Ui, e: Option<Effect>, folders: &[&str]) -> String {
    let asked = match ask(e) {
        Ask::Folder(p) => p,
        Ask::DownloadsFolder => String::new(),
        _ => panic!("no folder was asked for"),
    };
    let path = if asked.is_empty() { "/d/godl".to_string() } else { asked.clone() };
    let folder = |n: &&str| crate::folders::Folder { name: n.to_string(), path: format!("{path}/{n}"), kind: None };
    let found = crate::folders::Listing {
        parent: Some(path[..path.rfind('/').unwrap()].into()),
        folders: folders.iter().map(folder).collect(),
        writable: !path.contains("locked"),
        path,
        ..Default::default()
    };
    ui.answer(Answer::Folder { asked: asked.clone(), found: Ok(found) });
    asked
}

#[test]
fn the_download_folder_is_gone_through_to() {
    let mut ui = settings(Settings::default());
    let e = ui.press("\n");
    ui.shows("Where downloads go");
    assert_eq!(looked(&mut ui, e, &["films", "locked"]), "");
    ui.shows("/d/godl");
    // Neither of these leads away while a folder is looked for.
    assert!(ui.press("q2").is_none() && !ui.m.quit);
    let e = ui.press("j\n");
    assert_eq!(looked(&mut ui, e, &[]), "/d/godl/films");
    let e = ui.press("h");
    assert_eq!(looked(&mut ui, e, &["films", "locked"]), "/d/godl");
    assert_eq!(ui.find("films/").1, ui.current().0, "back on the one it was in");
    let e = ui.press("j\n");
    looked(&mut ui, e, &[]);
    assert!(ui.press("\n").is_none());
    ui.shows("can’t save anything in this folder");
    match ask(ui.press("nNew q\n")) {
        Ask::NewFolder { parent, name } => assert_eq!((parent.as_str(), name.as_str()), ("/d/godl/locked", "New q")),
        _ => panic!("no folder is made"),
    }
    ui.answer(Answer::Folder { asked: "/d/godl/locked".into(), found: Err(anyhow!("not allowed")) });
    ui.shows("not allowed");
    let e = ui.press("h");
    looked(&mut ui, e, &["films"]);
    let s = saved(ui.press("\n"));
    assert_eq!(s.download_dir, "/d/godl");
    ui.answer(Answer::Saved(Ok(s)));
    set_to(&ui, "Download folder", "/d/godl");
    // And back to the usual one.
    let e = ui.press("\n");
    assert_eq!(looked(&mut ui, e, &[]), "/d/godl");
    assert_eq!(saved(ui.press("u")).download_dir, "");
    // Leaving it changes nothing.
    let mut ui = settings(Settings::default());
    ui.press("\n");
    assert!(ui.press("\x1b").is_none());
    ui.shows("At the same time");
}

#[test]
fn a_folder_that_is_gone_leaves_the_places_to_begin_at() {
    let mut ui = settings(Settings { download_dir: "/gone".into(), ..Default::default() });
    assert!(matches!(ask(ui.press("\n")), Ask::Folder(p) if p == "/gone"));
    let e = ui.answer(Answer::Folder { asked: "/gone".into(), found: Err(anyhow!("there’s no folder “gone”")) });
    assert!(matches!(ask(e), Ask::Folder(p) if p.is_empty()));
    ui.shows("no folder “gone”");
    assert!(ui.answer(Answer::Folder { asked: String::new(), found: Err(anyhow!("nothing at all")) }).is_none(), "it ends there");
}

#[test]
fn a_folder_for_one_download_or_to_share() {
    let mut ui = adding(Settings::default());
    look_at(&mut ui, "https://example.com/a.iso");
    // To "Save to", which can be typed in as well.
    ui.press("\n");
    while ui.find("Save to").1 != ui.current().0 {
        ui.press("k");
    }
    let e = ui.press("f");
    looked(&mut ui, e, &[]);
    ui.press("\n");
    let within = crate::jobreq::into_folder("/d/godl".as_ref());
    ui.shows(&within);
    ui.press("G");
    while ui.find("Save to").1 != ui.current().0 {
        ui.press("k");
    }
    ui.press("jjj");
    assert_eq!(added(ui.press("\n")).output, within);

    let mut ui = Ui::many(1);
    assert!(matches!(ask(ui.press("5h")), Ask::Downloads));
    ui.answer(Answer::Downloads(Ok("/d/godl".into())));
    ui.shows("/d/godl");
    let e = ui.press("f");
    assert_eq!(looked(&mut ui, e, &["films"]), "/d/godl");
    let e = ui.press("j\n");
    looked(&mut ui, e, &[]);
    ui.press("\n");
    ui.shows("/d/godl/films");
}

#[tokio::test(flavor = "multi_thread")]
async fn sharing_everything_is_asked_about() {
    let home = crate::paths::home_dir().unwrap().to_str().unwrap().to_string();
    let to_home = |ui: &mut Ui| {
        ui.press("gg\n");
        wipe(ui);
        ui.press(&format!("{home}\n"));
    };
    let mut ui = sharing("ggjh");
    to_home(&mut ui);
    let serve = async |ui: &mut Ui, e: Option<Effect>| {
        let Some(e @ Effect::Ask(_, Ask::Serve(_))) = e else { panic!("not shared") };
        let msg = e.run().await;
        ui.m.update(msg);
    };
    let e = ui.press("G\n");
    serve(&mut ui, e).await;
    ui.shows("Share all of it?");
    ui.shows("everything in your home folder");
    assert!(ui.press("n").is_none());
    ui.shows("Start sharing");
    let e = ui.press("G\n");
    serve(&mut ui, e).await;
    let e = ui.press("y");
    serve(&mut ui, e).await;
    ui.shows("on this computer only");

    // While it's open, another folder can take its place.
    let line = |ui: &Ui| ui.screen().lines().find(|l| l.contains("Address")).unwrap().to_string();
    let (at, dir) = (line(&ui), ui.dir.path().to_str().unwrap().to_string());
    let choose = |ui: &mut Ui, path: &str| {
        assert!(matches!(ask(ui.press("gg\n")), Ask::Folder(_)));
        let asked = ui.m.sharing_at();
        let l = crate::folders::Listing { path: path.into(), ..Default::default() };
        ui.answer(Answer::Folder { asked, found: Ok(l) });
        ui.press("\n")
    };
    choose(&mut ui, &dir);
    assert_eq!((ui.m.sharing_at(), line(&ui)), (dir.clone(), at.clone()));
    choose(&mut ui, &home);
    ui.shows("Share all of it?");
    ui.press("n");
    assert_eq!(ui.m.sharing_at(), dir);
    choose(&mut ui, &home);
    ui.press("y");
    assert_eq!((ui.m.sharing_at(), line(&ui)), (home, at));
}

mod sections;
