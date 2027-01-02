//! The sections next to the downloads, with a daemon that's made up.

use super::*;
use crate::tui::{kept::Kept, sort::Part, sound::Song};
use serde_json::{Value, json};

/// Everything that's asked for, one by one.
fn asked(e: Option<Effect>) -> Vec<effects::Web> {
    match e {
        Some(Effect::All(all)) => all.into_iter().flat_map(|e| asked(Some(e))).collect(),
        Some(Effect::Web(w)) => vec![w],
        _ => vec![],
    }
}

#[track_caller]
fn one(e: Option<Effect>) -> (String, String, Value) {
    let w = asked(e).into_iter().next().expect("nothing was asked");
    (w.ask.method, w.ask.path, w.ask.body)
}

impl Ui {
    /// Answers what's asked, until nothing more is, but for what's asked
    /// again and again.
    fn told(&mut self, e: Option<Effect>) {
        match e {
            Some(Effect::All(all)) => all.into_iter().for_each(|e| self.told(Some(e))),
            Some(Effect::Web(w)) if w.after < std::time::Duration::from_secs(1) => {
                let v = answers(&w.ask.path);
                let next = self.m.update(Msg::Web(w.then, Ok(v)));
                self.told(next);
            }
            e @ Some(Effect::Then(_)) => {
                let next = self.then(e);
                self.told(next);
            }
            _ => {}
        }
    }

    fn go(&mut self, keys: &str) {
        for c in keys.chars() {
            let e = self.press(&c.to_string());
            self.told(e);
        }
    }

    fn held(&mut self, c: char) -> Option<Effect> {
        self.m.update(Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)))
    }
}

fn section(key: &str) -> Ui {
    let mut missing = with("album", JobStatus::Completed, 9, 9);
    missing.job.options.missing =
        vec![crate::store::Missing { title: "Long Way Down".into(), why: "It isn’t there any more".into(), ..Default::default() }];
    let mut ui = Ui::new(vec![missing, with("film", JobStatus::Completed, 9, 9), job("other", JobStatus::Paused)]);
    ui.resize(120, 44);
    ui.go(key);
    ui
}

fn answers(path: &str) -> Value {
    // One test has one time, or what's planned begins a second beside what's on.
    thread_local!(static NOW: i64 = chrono::Local::now().timestamp());
    let now = NOW.with(|n| *n);
    let e = |job: &str, file: &str, name: &str, s: i64, n: i64, len: f64, at: f64, seen: bool| json!({"job":job,"file":file,"name":name,"season":s,"episode":n,"size":734003200,"length":len,"at":at,"seen":seen});
    match path.split('?').next().unwrap() {
        "/api/library" => json!({"items":[
            {"id":"f1","kind":"film","title":"Northern Lights","year":2024,"entries":[e("film","Northern.Lights.2024.mkv","",0,0,6720.0,6480.0,false)]},
            {"id":"f2","kind":"film","title":"Harbour","year":2023,"entries":[e("film2","Harbour.mkv","",0,0,7020.0,0.0,true)]},
            {"id":"s1","kind":"series","title":"The Long Coast","entries":(1..=8).map(|n| e("series",&format!("tlc{n}.mkv"),["The Tide","Low Water","Salt"][n as usize%3],1+(n-1)/5,1+(n-1)%5,2520.0,if n==3{600.0}else{0.0},n<3)).collect::<Vec<_>>()},
            {"id":"m1","kind":"music","title":"Evening Piano","by":"Anna Weiss","entries":(1..=12).map(|n| e("album",&format!("{n:02} Song.opus"),&format!("Song number {n}"),0,n,200.0+n as f64,0.0,false)).collect::<Vec<_>>()},
            {"id":"c1","kind":"channel","title":"Workshop","entries":[e("job4","a.mp4","How a lathe works",0,0,900.0,0.0,false),e("job4","b.mp4","Sharpening",0,0,700.0,0.0,false)]}
        ]}),
        "/api/tv" => {
            json!({"lists":[{"id":1,"name":"Home TV","host":"tv.example.com","channels":214,"updated":now-4000,"guide":true,"busy":"","error":"","guide_error":""}],"total":214,"starred":5,"groups":[["News",20],["Sport",12]],"recording":{"2":"jobx"},"planned":[{"job":"p","channel":1,"start":now+1800,"end":now+5400}]})
        }
        "/api/tv/channels" => {
            let day = path.contains("hours");
            let shows = |i: i64| {
                if day {
                    (-3..9).map(|n| json!({"start":now+n*3600-1800,"end":now+n*3600+1800,"title":format!("Programme {n}"),"about":"What it is about."})).collect::<Vec<_>>()
                } else if i == 4 {
                    vec![]
                } else {
                    vec![
                        json!({"start":now-1800,"end":now+1800,"title":"Evening news with a long name","about":"The day’s events, and the weather."}),
                        json!({"start":now+1800,"end":now+5400,"title":"Talk show","about":""}),
                    ]
                }
            };
            json!({"total":5,"channels":(1..=5).map(|i| json!({"id":i,"name":format!("News {i}"),"group":"News","starred":true,"shows":shows(i)})).collect::<Vec<_>>()})
        }
        "/api/room" => {
            json!({"min":0,"disks":[{"folder":"/home/a/Downloads","free":1,"waits":2,"needs":9000000000i64,"short":4000000000i64}],"most":[{"what":"watched","items":[{"job":"film2","files":["Harbour.mkv"],"name":"Harbour.mkv","size":3000000000i64}]},{"what":"large","items":[{"job":"film","files":["x"],"name":"Big.iso","size":9000000000i64}]}]})
        }
        "/api/usage" => {
            json!({"weeks":[{"from":"2026-12-28","total":9000000000i64,"parts":[["Downloads",6000000000i64],["Uploads",0],["Streams",3000000000i64]]},{"from":"2026-12-21","total":4000000000i64,"parts":[]}],"months":[{"from":"2027-01-01","total":1000,"parts":[]},{"from":"2026-12-01","total":30000000000i64,"parts":[]}]})
        }
        "/api/update" => json!({"step":"out","version":"0.15.4","can":true,"looked":now-500,"trouble":""}),
        "/api/search" => {
            json!({"groups":[{"kind":"film","hits":[{"name":"Northern Lights","job":"film","file":"x","item":"f1"}]},{"kind":"tv","hits":[{"name":"News 1","channel":1}]}]})
        }
        "/api/cast/tvs" => json!({"tvs":[]}),
        p if p.ends_with("lyrics") => json!({"text":"[00:01.00]First line\n[00:10.00]Second line\n[00:20.00]Third line"}),
        _ => json!({}),
    }
}

// Watch.

#[test]
fn what_is_here_is_listed_by_its_name() {
    let mut ui = section("2");
    let y = |s: &str| ui.find(s).1;
    let order = [
        "Continue watching",
        "4 min left",
        "New from who you follow",
        "Sharpening",
        "Films",
        "Harbour (2023)",
        "Series",
        "2 of 8 watched",
        "Music",
        "12 songs",
        "Channels",
    ];
    assert!(order.windows(2).all(|w| y(w[0]) < y(w[1])), "{}", ui.screen());
    // What was begun goes on.
    match ui.press("\n") {
        Some(Effect::Film { view: Some(v), job, file }) => {
            assert_eq!((&v.job.id[..], &job[..], &file[..]), ("film", "film", "Northern.Lights.2024.mkv"))
        }
        _ => panic!("not played"),
    }
    let (_, path, body) = one(ui.press("u"));
    assert_eq!(
        (&path[..], body),
        ("/api/library/do", json!({ "do": "seen", "files": [["film", "Northern.Lights.2024.mkv"]], "on": true }))
    );
    ui.press("/coast");
    ui.lacks("Harbour");
    ui.shows("The Long Coast");
    ui.press("\n\x1b");
    ui.press("F");
    ui.shows("only what you haven’t finished");
    ui.press("F");
    ui.shows("only films");
    ui.lacks("Evening Piano");
    assert_eq!(Kept::read(&ui.book()).library, Part::Films, "it's the same the next time");
    ui.press("FFFF");
    ui.shows("Evening Piano");
}

#[test]
fn a_series_opens_at_the_next_one() {
    let mut ui = section("2");
    ui.go("/coast\n\n");
    ui.shows("Season 2");
    assert!(ui.current().1.contains("E03") && ui.current().1.contains("32 min left"), "{}", ui.current().1);
    assert!(matches!(ui.press("o"), Some(Effect::Film { file, .. }) if file == "tlc3.mkv"));
    // This one is corrected by itself.
    ui.press("e");
    ui.shows("What is it?");
    assert!(ui.press("\n").is_none());
    wipe(&mut ui);
    ui.press("The Short Coast\n");
    while !ui.current().1.contains("Save") {
        ui.press("j");
    }
    let (_, _, body) = one(ui.press("\n"));
    let want = json!({ "do": "name", "files": [["series", "tlc3.mkv"]], "kind": "series", "title": "The Short Coast", "year": 0, "season": 1, "episode": 3 });
    assert_eq!(body, want);
    ui.press("d");
    ui.shows("Delete “The Long Coast  E03 The Tide”?");
    let (_, path, body) = one(ui.press("y"));
    assert_eq!((&path[..], body), ("/api/room", json!({ "items": [{ "job": "series", "files": ["tlc3.mkv"] }] })));
    ui.press("\x1b");
    ui.shows("The Long Coast");
    ui.lacks("Season 2");
}

#[test]
fn an_album_says_what_is_missing_and_has_lyrics() {
    let mut ui = section("2");
    ui.go("/piano\n\n");
    ui.shows("Evening Piano · Anna Weiss");
    ui.shows("! Long Way Down");
    ui.shows("1 song missing. M tries again.");
    let (_, path, body) = one(ui.press("M"));
    assert_eq!((&path[..], body), ("/api/jobs/action", json!({ "ids": ["album"], "action": "retry-missing" })));
    let songs = (1..4).map(|n| Song { job: "album".into(), file: format!("{n:02} Song.opus"), title: format!("Song number {n}") });
    ui.m.sound.start(songs.collect(), 1);
    ui.shows("♪ Song number 2");
    ui.go("sR");
    ui.shows("shuffled, over and over");
    ui.go("sRy");
    ui.shows("Second line");
    ui.shows("Next songs");
    assert!(matches!(ui.press(" "), Some(Effect::Sound(crate::tui::sound::Do::Pause))));
    ui.press("\x1b");
    ui.shows("Evening Piano");
    // And from anywhere else.
    ui.go("1y");
    ui.shows("Second line");
}

// TV.

#[test]
fn channels_with_what_is_on() {
    let mut ui = section("4");
    ui.shows("News 1");
    ui.shows("Evening news");
    ui.shows("5 favourites. F goes on to all 214 channels, then to each group.");
    for (title, want) in
        [("all", "q=&skip=0"), ("News", "q=&group=News&skip=0"), ("Sport", "q=&group=Sport&skip=0"), ("favourites", "q=&starred=1&skip=0")]
    {
        let e = ui.press("F");
        let w = asked(e).remove(0);
        assert!(w.ask.path.starts_with(&format!("/api/tv/channels?{want}")), "{}", w.ask.path);
        ui.told(Some(w.into()));
        ui.shows(title);
    }
    assert!(ui.press("/").is_none());
    let path = one(ui.press("sp")).1;
    assert!(path.starts_with("/api/tv/channels?q=sp&skip=0"), "{path}");
    ui.press("\x1b");
    let (_, path, _) = one(ui.press("\n"));
    assert_eq!(path, "/own/channel/1");
    let (_, path, body) = one(ui.press("*"));
    assert_eq!((&path[..], body), ("/api/tv/channels/1/star", json!({ "on": false })));
}

#[test]
fn programmes_are_recorded_now_and_later() {
    let mut ui = section("4");
    let shows = answers("/api/tv/channels")["channels"][0]["shows"].clone();
    ui.press("R");
    ui.shows("Record on News 1");
    let (_, path, body) = one(ui.press("2"));
    assert_eq!((&path[..], &body["title"], &body["channel"]), ("/api/tv/record", &json!("Talk show"), &json!(1)));
    assert!((body["from"].as_i64().unwrap() - shows[1]["start"].as_i64().unwrap()).abs() < 5);
    assert_eq!(one(ui.press("Ru")).2, json!({ "channel": 1 }), "until it's stopped");
    ui.press("Rtsoon\n");
    ui.lacks("Record until");
    let body = one(ui.press("Rt23:59\n")).2;
    assert!(body["until"].as_i64().unwrap() > body["from"].as_i64().unwrap());
    // The second is being recorded.
    ui.press("jR");
    ui.shows("Stop recording News 2?");
    assert_eq!(one(ui.press("y")).2, json!({ "ids": ["jobx"], "action": "pause" }));

    ui.press("k");
    let e = ui.code(KeyCode::Right);
    ui.told(e);
    ui.shows("on now · until");
    ui.press("j");
    assert!(ui.current().1.contains("will be recorded"), "{}", ui.current().1);
    assert_eq!(one(ui.press("R")).2, json!({ "ids": ["p"], "action": "remove" }));
    ui.press("gR");
    ui.shows("That’s over already.");
    let e = ui.code(KeyCode::Right);
    ui.told(e);
    ui.shows("tomorrow");
}

#[test]
fn a_list_of_channels_is_added_and_removed() {
    let mut ui = section("4");
    ui.press("aG\n");
    ui.shows("It needs an address.");
    ui.press("gll");
    ui.shows("Username");
    ui.press("j\ntv.example.com\nj\nanna\nj\nsecret\nG");
    ui.shows("••••••");
    ui.press("\x1bL");
    ui.shows("214 channels");
    ui.press("d");
    ui.shows("Remove “Home TV”?");
    let (method, path, _) = one(ui.press("y"));
    assert_eq!((&method[..], &path[..]), ("DELETE", "/api/tv/lists/1"));
}

// Finding anything.

#[test]
fn one_search_finds_everything() {
    let mut ui = section("1");
    ui.held('k');
    ui.shows("Find anything");
    ui.shows("Sleep or shut down when all is done");
    ui.press("nor");
    ui.m.find.as_mut().unwrap().heard("nor", answers("/api/search")["groups"].as_array().unwrap().clone());
    ui.shows("Northern Lights");
    let e = ui.press("\n");
    ui.told(e);
    assert_eq!(ui.m.section, Section::Watch);
    ui.shows("0 of 1 watched");

    ui.held('k');
    ui.press("speed lim");
    ui.shows("setting");
    assert!(matches!(ask(ui.press("\n")), Ask::Settings));
    ui.answer(Answer::Settings(Ok(Settings::default())));
    assert!(ui.current().1.contains("Speed limit"));

    ui.held('k');
    ui.press("share a");
    ui.press("\n");
    ui.shows("Who can open it");
    ui.press("\x1b");

    ui.held('k');
    ui.press("https://youtu.be/a");
    ui.shows("Download this link");
    ui.code(KeyCode::Down);
    assert!(matches!(ui.press("\n"), Some(Effect::PlayLink { link, .. }) if link == "https://youtu.be/a"));
    ui.held('k');
    ui.press("https://youtu.be/a\n");
    ui.shows("Add a download");
}

// Settings that lead on.

fn at_setting(name: &str) -> Ui {
    let mut ui = section("1");
    ui.press("6");
    ui.answer(Answer::Settings(Ok(Settings::default())));
    ui.press(&format!("/{name}\n"));
    ui.go("\n");
    ui
}

#[test]
fn a_setting_is_found_by_what_it_does() {
    let mut ui = section("1");
    ui.press("6");
    ui.answer(Answer::Settings(Ok(Settings::default())));
    ui.press("/lrclib");
    ui.shows("Save lyrics with songs");
    ui.lacks("Speed limit");
    ui.press("xyz");
    ui.shows("No setting matches “lrclibxyz”.");
}

#[test]
fn each_kind_has_a_folder() {
    let mut ui = at_setting("choose the");
    ui.shows("Documents");
    let e = ui.press("j\n");
    assert!(matches!(ask(e), Ask::Folder(at)|Ask::NewFolder{parent:at,..} if at.ends_with("Music")));
    ui.press("\x1b");
    assert_eq!(ask_settings(ui.press("u")).sort_folders.len(), 0);
    let e = ui.press("\n");
    assert!(e.is_some());
    ui.m.update(Msg::Answer(ui.m.opened, Answer::Saved(Ok(Settings::default()))));
    let l = crate::folders::Listing { path: "/music".into(), writable: true, ..Default::default() };
    let Ask::Folder(asked) = ask(e) else { panic!() };
    ui.answer(Answer::Folder { asked, found: Ok(l) });
    assert_eq!(ask_settings(ui.press("\n")).sort_folders["note"], "/music");
}

#[track_caller]
fn ask_settings(e: Option<Effect>) -> Settings {
    match ask(e) {
        Ask::Save(s) => *s,
        _ => panic!("not saved"),
    }
}

#[test]
fn room_is_made_after_a_yes() {
    let mut ui = at_setting("make room");
    ui.shows("2 downloads wait for room");
    ui.shows("You’ve watched these");
    ui.press("d");
    ui.shows("Tick something first");
    ui.press("W");
    ui.shows("1 ticked, 2.8 GiB");
    ui.press("j d");
    ui.shows("Delete 2 downloads, 11.2 GiB?");
    let body = one(ui.press("y")).2;
    assert_eq!(body["items"], json!([{ "job": "film2", "files": ["Harbour.mkv"] }, { "job": "film", "files": ["x"] }]));
}

#[test]
fn what_was_downloaded_by_week_and_month() {
    let mut ui = at_setting("how much");
    for want in ["This week", "8.4 GiB", "December 2026", "Streams"] {
        ui.shows(want);
    }
    ui.press("j");
    ui.shows("Last week");
    ui.press("\x1b");
    ui.shows("How much was downloaded");
}

#[test]
fn a_backup_is_made_and_loaded() {
    use crate::backup;
    let mut ui = at_setting("back up");
    ui.shows("What goes in");
    ui.press("j G\n");
    ui.shows("The password needs at least 8 characters.");
    ui.press("gjj\nlong enough\n");
    let Some(Effect::Call(req, _)) = ui.press("G\n") else { panic!("not made") };
    assert!(matches!(req.backup, Some(backup::Ask::Make { password, .. }) if password == "long enough"));

    let part = |id: &str, title: &str, count| backup::Part { id: id.into(), title: title.into(), count, ..Default::default() };
    let parts = vec![part("settings", "Settings and folders", 1), part("follows", "Channels and feeds", 12)];
    let about = backup::Answer { parts, secrets: vec!["TorBox".into()], version: "0.15.2".into(), ..Default::default() };
    let file = ui.dir.path().join("a.godl");
    std::fs::write(&file, "x").unwrap();
    let mut ui = at_setting("load a");
    ui.shows("Nothing changes until you say so.");
    let Some(Effect::Work(read)) = ui.press(&format!("{}\n", file.display())) else { panic!("not read") };
    let Some(Effect::Call(_, then)) = read()(&mut ui.m) else { panic!("not looked at") };
    let e = then(&mut ui.m, Ok(Response { backup: Some(about), ..Response::ok() }));
    ui.then(e);
    ui.shows("Channels and feeds");
    ui.shows("they replace yours");
    let Some(Effect::Call(req, _)) = ui.press("\n") else { panic!("not loaded") };
    let Some(backup::Ask::Load { choice, .. }) = req.backup else { panic!() };
    assert_eq!((choice.parts, choice.secrets), (vec!["follows".to_string()], false), "what would replace something is for a tick");
}

#[test]
fn a_newer_godl_is_a_key_away() {
    let mut ui = at_setting("whether there");
    ui.shows("godl 0.15.4 is out.");
    assert_eq!(one(ui.press("\n")).2, json!({ "action": "install" }));
}

// What all of them have in common.

#[test]
fn a_menu_does_what_its_keys_do() {
    let mut ui = Ui::many(1);
    ui.press("m");
    ui.shows("Go on from a new link");
    ui.press("\x1b");
    ui.lacks("Go on from a new link");
    ui.press("me");
    ui.shows("The file on the disk gets the new name too.");
    wipe(&mut ui);
    assert!(matches!(ui.press("New\n"), Some(Effect::Rename { id, name }) if id == "job0" && name == "New.bin"));
}

/// Nobody is to miss that an album's link is for all of it.
#[test]
fn several_albums_come_whole() {
    let mut ui = Ui::many(0);
    let links: Vec<String> = (0..3).map(|n| format!("https://music.youtube.com/watch?v=a{n}&list=OLAK5uy_{n}")).collect();
    let e = ui.m.update(Msg::Paste(links.join("\n")));
    assert!(e.is_some());
    ui.answer(Answer::Settings(Ok(Settings::default())));
    ui.shows("Add 3 downloads");
    let (_, path, body) = one(ui.press("\n"));
    assert_eq!((&path[..], &body["links"], &body["single"]), ("/api/jobs", &json!(links), &Value::Null), "each goes by its own link");
}

#[test]
fn every_section_fits_any_window() {
    for key in ["2", "3", "4", "5", "6"] {
        let mut ui = section(key);
        ui.answer(Answer::Settings(Ok(Settings::default())));
        for (w, h) in [(200, 60), (100, 30), (80, 24), (60, 16), (40, 12), (9, 4), (1, 1)] {
            ui.resize(w, h);
            ui.screen();
            for keys in ["?", "x", "m", "\x1b", "j"] {
                ui.press(keys);
                ui.screen();
            }
        }
    }
}

// Following.

#[track_caller]
fn of_follow(e: Option<Effect>) -> crate::follow::Ask {
    match e {
        Some(Effect::Call(req, _)) => req.follow.expect("not about those that are followed"),
        _ => panic!("nothing was asked"),
    }
}

#[test]
fn what_is_new_waits_for_the_user() {
    use crate::follow::{Ask, View};
    let mut ui = section("3");
    let v = View { id: "k".into(), name: "Kitchen Diaries".into(), auto: false, new: 2, ..Default::default() };
    ui.m.following.heard(Ok(vec![v]));
    ui.press("\n");
    assert_eq!(of_follow(ui.press("D")), Ask::Download { id: "k".into(), video: String::new() });

    // A new one goes by the settings, unless it's said.
    let mut ui = section("3");
    ui.press("ahttps://youtu.be/a\n");
    ui.shows("As in the settings");
    while !ui.current().1.contains("New videos") {
        ui.press("k");
    }
    ui.press("ll");
    while !ui.current().1.contains(" Follow ") {
        ui.press("j");
    }
    let Ask::Add(a) = of_follow(ui.press("\n")) else { panic!("not followed") };
    assert_eq!(a.auto, Some(false));
}

// Telegram.

/// Everything that's asked gets the same answer.
fn hears(ui: &mut Ui, e: Option<Effect>, v: Value) {
    match e {
        Some(Effect::All(all)) => all.into_iter().for_each(|e| hears(ui, Some(e), v.clone())),
        Some(Effect::Web(w)) => {
            ui.m.update(Msg::Web(w.then, Ok(v)));
        }
        e => {
            ui.then(e);
        }
    }
}

#[test]
fn sends_to_telegram_and_says_how_far_it_is() {
    use crate::{
        daemon::telegram::Progress,
        store::{SendState, Sending},
    };
    let all = |state, sending| {
        let mut v = with("film", JobStatus::Completed, 9, 9);
        v.job.options.telegram = Some(Sending {
            state,
            error: if state == SendState::Failed { "the bot can’t post there".into() } else { String::new() },
            ..Default::default()
        });
        v.sending = sending;
        v
    };
    let mut ui = Ui::new(vec![with("film", JobStatus::Completed, 9, 9)]);
    ui.resize(120, 40);
    assert!(ui.press("S").is_none());
    ui.shows("Connect Telegram first");
    ui.m.also.telegram = true;
    let (_, path, body) = one(ui.press("S"));
    assert_eq!((&path[..], body), ("/api/telegram/send", json!({ "ids": ["film"] })));
    ui.press("m");
    ui.shows("Send to Telegram");
    ui.press("\x1b");

    let half = Progress { done: 430, total: 1000, speed: 26.0, ..Default::default() };
    for (state, sending, says) in [
        (SendState::Waiting, None, "waits for Telegram"),
        (SendState::Waiting, Some(half), "↑ Telegram 43%"),
        (SendState::Sent, None, "in Telegram"),
        (SendState::Failed, None, "Not in Telegram: the bot can’t post there"),
    ] {
        ui.m.update(Msg::Jobs(vec![all(state, sending)]));
        ui.shows(says);
    }
    // An album says which song it's at.
    let mut album = all(SendState::Waiting, Some(Progress { file: 4, files: 12, ..half }));
    album.job.format = crate::social::AUDIO.into();
    album.job.resolved_paths = (0..12).map(|n| n.to_string()).collect();
    ui.m.update(Msg::Jobs(vec![album.clone()]));
    ui.shows("↑ Telegram song 4 of 12");
    album.sending = None;
    ui.m.update(Msg::Jobs(vec![album]));
    ui.shows("waits for Telegram · 12 songs");
    ui.m.update(Msg::Jobs(vec![all(SendState::Waiting, Some(half))]));
    assert_eq!(one(ui.press("S")).1, "/api/telegram/stop");
}

#[test]
fn a_new_download_asks_about_telegram() {
    use crate::tui::{add::TELEGRAM, effects::Answer};
    let form = |connected: bool, which: &str| {
        let mut ui = Ui::many(1);
        ui.resize(120, 44);
        ui.m.also.telegram = connected;
        ui.press("a");
        ui.answer(Answer::Settings(Ok(Settings { telegram_send: which.into(), ..Default::default() })));
        ui.press("https://example.com/a.zip");
        ui
    };
    form(false, "all").lacks("Telegram");
    let said = |ui: &mut Ui| match &ui.m.over {
        Some(Over::Add(a)) => a.request().unwrap().options.to_telegram,
        _ => panic!("no form"),
    };
    for (which, other) in [("", true), ("all", false)] {
        let mut ui = form(true, which);
        ui.shows("Send it Don’t");
        assert_eq!(said(&mut ui), None, "as the settings say");
        ui.code(KeyCode::Tab);
        let Some(Over::Add(a)) = &mut ui.m.over else { panic!("no form") };
        a.form.cursor = TELEGRAM;
        ui.code(KeyCode::Right);
        assert_eq!(said(&mut ui), Some(other));
    }
}

#[test]
fn a_bot_is_connected_in_the_terminal() {
    let mut ui = settings(Settings::default());
    ui.resize(120, 44);
    ui.press("/Telegram\n");
    ui.shows("Only from channels you follow");
    while !ui.current().1.contains("Telegram  ") {
        ui.press("k");
    }
    let code = ui.press("\n");
    hears(&mut ui, code, json!({ "state": "off" }));
    ui.shows("Bot token");
    ui.press("\n123456789:AAF-abc");
    ui.code(KeyCode::Tab);
    ui.press("\n12345");
    ui.code(KeyCode::Tab);
    ui.press("\nabcdef");
    ui.code(KeyCode::Tab);
    ui.lacks("AAF-abc");
    let e = ui.press("\n");
    ui.shows("Signing your bot in…");
    let w = asked(e).remove(0);
    assert_eq!(w.ask.body, json!({ "token": "123456789:AAF-abc", "api_id": "12345", "api_hash": "abcdef" }));
    ui.m.update(Msg::Web(w.then, Ok(json!({ "state": "code", "bot": "my_godl_bot", "code": "7K2M-QX4D" }))));
    ui.shows("7K2M-QX4D");
    let copied = ui.press("c");
    assert!(matches!(ui.then(copied), Some(Effect::Copy(c)) if c == "7K2M-QX4D"));
    assert_eq!(one(ui.press("n")).0, "DELETE");

    let mut ui = settings(Settings::default());
    ui.resize(120, 44);
    ui.press("/Telegram\n");
    while !ui.current().1.contains("Telegram  ") {
        ui.press("k");
    }
    let e = ui.press("\n");
    hears(&mut ui, e, json!({ "state": "on", "bot": "my_godl_bot", "chat": "My videos", "waiting": 2, "error": "it waits for Wi-Fi" }));
    for want in ["@my_godl_bot", "My videos", "2 downloads to be sent", "It waits for Wi-Fi"] {
        ui.shows(want);
    }
    println!("{}", ui.screen());
    ui.press("d");
    ui.shows("Disconnect Telegram?");
    let (how, path, _) = one(ui.press("y"));
    assert_eq!((&how[..], &path[..]), ("DELETE", "/api/telegram"));
}
