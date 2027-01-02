//! Adding downloads. What a link leads to is looked at while the rest is
//! being filled in.

use anyhow::{Result, bail};
use chrono::Local;
use crossterm::event::{KeyCode, KeyEvent};
use serde_json::{Value as Json, json};
use url::Url;

use super::{
    effects::{Answer, Ask, Effect, Web},
    files::Files,
    folders::Use,
    form::{Field, Form, Pressed, Value},
    model::{Context, Model, Next, Over, capital, plain},
    page::{Key, Page, Row, colored, dim, moved, soft, tick},
    paint::{BAD, PAUSED},
    pop::Pop,
    times,
    words::{self, count, joined},
};
use crate::{
    browsers,
    daemon::protocol::{Cmd, Request},
    follow, format, jobreq, limiter, remote,
    social::{self, PRESETS},
    sponsor,
    store::{Song, VIA_P2P, VIA_TORBOX},
    urlname::{self, Look, Playlist},
    webui::Preview,
};

pub const KEYS: &[Key] = &[
    ("enter", "Change it, or press it"),
    ("left right", "Go through what can be picked"),
    ("up down", "To the next one, also while typing"),
    ("f", "Go through your folders, on “Save to”"),
    ("space", "Choose a file of a torrent, or not"),
    ("a  n", "Choose all of them, or none"),
    ("x  e", "Of several links, leave one out or correct it"),
    ("esc", "Back"),
];

pub const LINK: usize = 0;
pub const KIND: usize = 1;
pub const QUALITY: usize = 2;
pub const WHOLE: usize = 3;
pub const VIA: usize = 4;
pub const FILES: usize = 5;
pub const TITLE: usize = 6;
pub const ALBUM: usize = 7;
pub const ARTIST: usize = 8;
pub const USER: usize = 9;
pub const SECRET: usize = 10;
pub const OUTPUT: usize = 11;
pub const FOLLOW: usize = 12;
pub const START: usize = 13;
pub const AT: usize = 14;
pub const TELEGRAM: usize = 15;
pub const MORE: usize = 16;
pub const RATE: usize = 17;
pub const PART: usize = 18;
pub const BROWSER: usize = 19;
pub const FORMAT: usize = 20;
pub const SPONSORS: usize = 21;
pub const SHA: usize = 22;
pub const HEADERS: usize = 23;
pub const SEED: usize = 24;
pub const GO: usize = 25;
pub const WATCH: usize = 26;

/// Those that are folded away.
const FOLDED: std::ops::RangeInclusive<usize> = RATE..=SEED;

/// When to start, in the order that's offered.
const TONIGHT: usize = 1;
const LATER: usize = 2;
const WIFI: usize = 3;

/// In the order they're offered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    File,
    Video,
    Torrent,
}

const KINDS: [Kind; 3] = [Kind::File, Kind::Video, Kind::Torrent];

/// What the link was found to lead to.
pub enum Found {
    Nothing,
    /// Not known yet.
    Asked,
    File(Look),
    Video(Preview),
    /// Its files are in [`Add::files`].
    Torrent(String),
    /// A folder on a server: its name, its size, how many files are in it,
    /// and whether there are more than that.
    Folder(String, i64, usize, bool),
    Failed(String),
}

/// One of several links.
#[derive(Default)]
pub struct Item {
    pub link: String,
    pub on: bool,
    name: String,
    size: i64,
    what: &'static str,
    err: String,
}

pub struct Add {
    pub form: Form,
    /// Once one is picked, it no longer follows from the link.
    by_hand: bool,
    /// Whether it's for the list a video is in, once that's been picked.
    whole: Option<bool>,
    pub found: Found,
    /// How often the link was changed.
    pub changes: u64,
    pub files: Option<Files>,
    /// Going through those files, instead of the form.
    choosing: bool,
    torbox: bool,
    /// Whether a bot is connected, and sends everything by itself.
    telegram: (bool, bool),
    /// Of [`PRESETS`].
    pub quality: usize,
    more: bool,
    /// The minute of the day that "tonight" is.
    evening: i64,
    /// The browsers that can be signed in with, by their IDs.
    browsers: Vec<&'static str>,
    /// Instead of the one link, and which is the current one. After the
    /// last of them it's the form.
    pub many: Vec<Item>,
    at: usize,
}

/// What the presets are called, in their order.
pub const QUALITIES: [&str; PRESETS.len()] = ["Best", "1080p", "720p", "480p", "Smallest", "Music"];
const MUSIC: usize = PRESETS.len() - 1;

/// Those a video has whose best picture is this many lines high, 0 if that
/// isn't known. The best there is needn't be offered twice.
fn presets(lines: i64) -> Vec<usize> {
    let high = |name: &str| name.strip_suffix('p').and_then(|n| n.parse::<i64>().ok());
    (0..PRESETS.len()).filter(|i| lines == 0 || high(PRESETS[*i].name).is_none_or(|n| n < lines)).collect()
}

fn rate(v: &str) -> Result<()> {
    if v.trim().is_empty() { Ok(()) } else { limiter::parse_rate(v.trim()).map(drop) }
}

impl Add {
    pub fn new(link: &str) -> Self {
        let mut signed = vec!["As in settings"];
        signed.extend(browsers::found().iter().map(|b| b.name));
        let form = Form::new(vec![
            Field::text("Link", link).empty("Paste it here"),
            Field::choice("It’s a", &["File", "Video", "Torrent"]),
            Field::choice("Quality", &QUALITIES),
            Field::choice("It’s in a list", &["Only this video", "The whole list"]),
            Field::choice("Download with", &["TorBox", "Directly", "TorBox only"])
                .help("TorBox fetches it on its servers first, and sends it here over a fast direct connection. With “TorBox only” it stays there, and nothing comes here."),
            Field::new("Files", Value::More(String::new())),
            Field::text("Title", ""),
            Field::text("Album", "").empty("What the site says"),
            Field::text("Artist", "").empty("What the site says"),
            Field::text("Username", ""),
            Field::new("Password", Value::Secret(String::new())),
            Field::text("Save to", "")
                .empty("Your download folder")
                .help("A folder, or for a file also what to call it. Press f to go through your folders."),
            Field::new("Follow it", Value::Toggle(false)).help("On, what’s added later comes by itself."),
            Field::choice("Start", &["Now", "Tonight", "Pick a time", "On Wi-Fi"]),
            Field::text("At", "").empty("11 PM, tomorrow 7:00 or Fri 8 PM").check(|v| times::when(v, Local::now()).map(drop)),
            Field::choice("Telegram", &["Send it", "Don’t"]).help("Your bot sends it to your Telegram once it’s here."),
            Field::new("More options", Value::More(String::new())).empty("limit, part, sign-in…"),
            Field::text("Speed limit", "").empty("None, or 2M").check(rate),
            Field::text("Only a part", "").empty("All of it, or 1:00 - 2:30").check(|v| times::part(v, f64::MAX).map(drop)),
            Field::choice("Signed in with", &signed).help("For a video that’s only shown to those who are signed in."),
            Field::text("Format", "").empty("By the quality, or yt-dlp’s own words"),
            Field::choice("Sponsor parts", &["As in settings", "Keep", "Skip", "Cut out"]),
            Field::text("Checksum", "").empty("None, or its SHA-256").check(|v| sha256(v).map(drop)),
            Field::text("Headers", "").empty("None, or Name: value").help("What the server is to be told with the request. A cookie too, as Cookie: name=value."),
            Field::text("Upload back until", "").empty("Not at all, or so many times its size: 1.5").check(|v| seed(v).map(drop)),
            Field::new("Download", Value::Button { main: true }),
            Field::new("Watch without saving it", Value::Button { main: false }),
        ]);
        let mut add = Self {
            form,
            by_hand: false,
            whole: None,
            found: Found::Nothing,
            changes: 0,
            files: None,
            choosing: false,
            torbox: false,
            telegram: (false, false),
            quality: 0,
            more: false,
            evening: 23 * 60,
            browsers: browsers::found().iter().map(|b| b.id).collect(),
            many: vec![],
            at: 0,
        };
        add.changed();
        if link.is_empty() {
            add.form.edit();
        } else {
            add.form.cursor = GO;
        }
        add
    }

    /// For all of these at once.
    pub fn many(links: &[&str]) -> Self {
        let mut add = Self::new(links.first().copied().unwrap_or_default());
        add.many = links.iter().map(|l| Item { link: l.to_string(), on: true, ..Item::default() }).collect();
        add.at = add.many.len();
        add.form.pick(WHOLE, usize::from(links.iter().any(|l| in_list(l) && !social::is_for_one(l))));
        add.show();
        add
    }

    /// There's nothing in it but a link, if even that.
    pub fn link_only(&self) -> bool {
        self.form.cursor == LINK && self.many.is_empty()
    }

    pub fn typing(&self) -> bool {
        self.form.typing()
    }

    pub fn link(&self) -> String {
        let link = self.form.text(LINK).trim().to_string();
        let (user, password) = (self.form.text(USER), self.form.text(SECRET));
        if !self.form.fields[USER].shown || user.trim().is_empty() {
            return link;
        }
        remote::with_login(&link, user.trim(), &password).unwrap_or(link)
    }

    pub fn kind(&self) -> Kind {
        KINDS[self.form.picked(KIND)]
    }

    /// Nothing of it is to come here.
    fn only_torbox(&self) -> bool {
        self.torbox && self.kind() == Kind::Torrent && self.form.picked(VIA) == 2
    }

    fn single(&self) -> bool {
        self.form.fields[WHOLE].shown && self.form.picked(WHOLE) == 0
    }

    /// Whatever was found was behind another link.
    fn changed(&mut self) {
        self.changes += 1;
        (self.found, self.files) = (Found::Nothing, None);
        for field in [USER, SECRET] {
            self.form.fields[field].shown = false;
        }
        if !self.by_hand {
            self.form.pick(KIND, guess(&self.link()) as usize);
        }
        if self.whole.is_none() {
            self.form.pick(WHOLE, usize::from(!social::is_for_one(&self.link())));
        }
        self.show();
    }

    /// Shows what there is to ask about such a link, and only that.
    fn show(&mut self) {
        let (kind, link) = (self.kind(), Url::parse(&self.link()).ok());
        let several = self.files.as_ref().filter(|f| f.all.len() > 1).map(Files::chosen);
        let video = if let Found::Video(p) = &self.found { Some(p) } else { None };
        let (lines, list) = (video.map_or(0, |p| p.lines), video.is_some_and(|p| p.count > 1));
        let (music, follow) = (kind == Kind::Video && self.quality == MUSIC, list && video.is_some_and(|p| p.follow.is_some()));
        let one = self.many.is_empty();
        let is = |k: Kind| one && kind == k;
        for (field, shown) in [
            (LINK, one),
            (KIND, one),
            (QUALITY, is(Kind::Video) || self.many.iter().any(|i| i.on && guess(&i.link) == Kind::Video)),
            (WHOLE, is(Kind::Video) && link.as_ref().is_some_and(social::in_list) || self.many.iter().any(|i| i.on && in_list(&i.link))),
            (VIA, is(Kind::Torrent) && self.torbox),
            (FILES, several.is_some() && !self.only_torbox()),
            (TITLE, music && video.is_some() && !list),
            (ALBUM, music && video.is_some()),
            (ARTIST, music && video.is_some()),
            (FOLLOW, follow),
            (AT, self.form.picked(START) == LATER),
            (TELEGRAM, self.telegram.0 && !self.only_torbox()),
            (MORE, one),
            (RATE, one),
            (PART, is(Kind::Video) && !list),
            (BROWSER, is(Kind::Video) && !self.browsers.is_empty()),
            (FORMAT, is(Kind::Video)),
            (SPONSORS, is(Kind::Video) && !music),
            (SHA, is(Kind::File)),
            (HEADERS, is(Kind::File) || is(Kind::Video)),
            (SEED, is(Kind::Torrent)),
            (WATCH, is(Kind::Video) && !list),
        ] {
            self.form.fields[field].shown = shown && (self.more || !FOLDED.contains(&field));
        }
        self.form.fields[MORE].set_empty(if self.more { "▾" } else { "limit, part, sign-in…" });
        let have = presets(lines);
        let at = have.iter().position(|i| *i == self.quality).unwrap_or(0);
        self.quality = have[at];
        let mut options: Vec<String> = have.iter().map(|i| QUALITIES[*i].into()).collect();
        match lines {
            0 => {}
            4320 => options[0] += " · 8K",
            2160 => options[0] += " · 4K",
            n => options[0] += &format!(" · {n}p"),
        }
        self.form.fields[QUALITY].value = Value::Choice(options, at);
        let (what, size) = match (&self.found, &self.files) {
            _ if !one => (format!(" {}", self.many.iter().filter(|i| i.on).count()), 0),
            (Found::File(look), _) => (String::new(), look.size),
            (Found::Folder(_, size, files, _), _) => (format!(" {}", count(*files, "file")), *size),
            (Found::Video(p), _) => {
                let size = p.sizes.get(PRESETS[self.quality].name).copied().unwrap_or(0);
                (if list { format!(" {}", count(p.count, self.each())) } else { String::new() }, size)
            }
            (_, Some(f)) => {
                let on = f.on.iter().filter(|on| **on).count();
                (if on < f.all.len() { format!(" {}", count(on, "file")) } else { String::new() }, f.size())
            }
            _ => (String::new(), 0),
        };
        self.form.fields[FILES].value = Value::More(several.unwrap_or_default());
        let size = if size > 0 { format!(" · {}", format::bytes(size)) } else { String::new() };
        let when = match self.form.picked(START) {
            TONIGHT if self.evening >= 17 * 60 => " tonight".into(),
            TONIGHT => format!(" at {}", times::clock(self.evening)),
            LATER => " later".into(),
            WIFI => " on Wi-Fi".into(),
            _ => String::new(),
        };
        self.form.fields[GO].label = format!("Download{what}{when}{size}");
    }

    /// What each in a list is.
    fn each(&self) -> &'static str {
        if self.quality == MUSIC { "song" } else { "video" }
    }

    /// Has a look at what's behind the link, if there's a whole one.
    fn look(&mut self) -> Option<Ask> {
        let link = self.link();
        let ask = match self.kind() {
            Kind::Torrent if !link.is_empty() => Ask::TorrentFiles(jobreq::torrent_source(&link).unwrap_or(link)),
            _ if Url::parse(&link).is_ok_and(|u| u.has_host()) && jobreq::is_direct(&link) => match self.kind() {
                Kind::Video => Ask::LookAtVideo { link, single: self.single() },
                _ if remote::is(&link) => Ask::LookAtServer(link),
                _ => Ask::LookAtFile(link),
            },
            _ => return None,
        };
        self.found = Found::Asked;
        Some(ask)
    }

    /// Whether it's to be sent there, unless that's what would be done anyway.
    fn to_telegram(&self) -> Option<bool> {
        let sends = self.form.picked(TELEGRAM) == 0;
        (self.form.fields[TELEGRAM].shown && sends != self.telegram.1).then_some(sends)
    }

    /// With `telegram`, a bot is connected.
    pub fn answer(&mut self, answer: Answer, telegram: bool) -> Option<Ask> {
        let (asked, link) = (matches!(self.found, Found::Asked), self.link());
        match answer {
            // Without an answer the TorBox choice just isn't offered.
            Answer::Settings(s) => {
                if let Ok(s) = s {
                    self.torbox = s.torbox_ready();
                    self.form.pick(VIA, usize::from(!s.torbox_default));
                    self.telegram = (telegram, s.telegram_send == "all");
                    self.form.pick(TELEGRAM, usize::from(!self.telegram.1));
                    self.evening = if s.hours_on { s.hours_from } else { self.evening };
                }
                self.show();
                // It came with a link.
                return if self.changes == 1 && self.many.is_empty() { self.look() } else { None };
            }
            Answer::Settled(n) if n == self.changes => {
                let ask = self.look();
                self.show();
                return ask;
            }
            Answer::File { link: of, found } if asked && of == link => {
                if found.as_ref().is_ok_and(|f| f.playlist == Some(Playlist::Video)) && !self.by_hand {
                    self.form.pick(KIND, Kind::Video as usize);
                    let ask = self.look();
                    self.show();
                    return ask;
                }
                self.found = match found {
                    Ok(f) if f.playlist == Some(Playlist::Channels) => Found::Failed(format!("{:#}", urlname::is_channels(&of))),
                    Ok(f) => Found::File(f),
                    Err(e) => Found::Failed(format!("{e:#}")),
                };
            }
            Answer::Server { link: of, found } if asked && of == link => self.on_server(found),
            Answer::Video { link: of, single, found } if asked && of == link && single == self.single() => {
                self.found = found.map_or_else(|e| Found::Failed(format!("{e:#}")), Found::Video);
                self.fill();
            }
            Answer::TorrentFiles { source, files } if asked && source == jobreq::torrent_source(&link).unwrap_or(link) => match files {
                Ok((name, files)) => (self.found, self.files) = (Found::Torrent(name), Some(Files::new(files))),
                Err(e) => self.found = Found::Failed(format!("{e:#}")),
            },
            _ => {}
        }
        self.show();
        None
    }

    /// What the site says of a song or a list of them, to be corrected.
    fn fill(&mut self) {
        let Found::Video(p) = &self.found else { return };
        let song = p.song.clone().unwrap_or_default();
        let album = if p.count > 1 && song.album.is_empty() { p.name.clone() } else { song.album };
        for (field, v) in [(TITLE, song.title), (ALBUM, album), (ARTIST, song.artist)] {
            self.form.fields[field].value = Value::Text(v);
        }
    }

    fn on_server(&mut self, found: Result<Json>) {
        let v = match found {
            Ok(v) => v,
            Err(e) => return self.found = Found::Failed(format!("{e:#}")),
        };
        let (name, size) = (v["name"].as_str().unwrap_or_default().to_string(), v["size"].as_i64().unwrap_or(-1));
        self.found = match (v["login"].as_str(), v["new_key"].as_str(), v["folder"].as_array()) {
            (Some(e), ..) => {
                for field in [USER, SECRET] {
                    self.form.fields[field].shown = true;
                }
                self.form.cursor = USER;
                Found::Failed(capital(e))
            }
            (_, Some(e), _) => Found::Failed(format!("{}. Press T to trust it.", capital(e))),
            (.., Some(files)) => Found::Folder(name, size, files.len(), v["more"] == true),
            _ => Found::File(Look { name, size, page: false, playlist: None }),
        };
    }

    /// Asks about each of several links.
    pub fn look_at_all(&self) -> Option<Effect> {
        Effect::all(
            self.many.iter().enumerate().filter(|(_, i)| i.name.is_empty() && i.err.is_empty()).map(|(n, i)| look_at(n, &i.link)).collect(),
        )
    }

    fn looked(&mut self, link: &str, r: Result<Json>) {
        let Some(item) = self.many.iter_mut().find(|i| i.link == link) else { return };
        match r {
            Ok(v) if v["login"].is_string() || v["new_key"].is_string() => {
                (item.err, item.on) = (capital(v["login"].as_str().or(v["new_key"].as_str()).unwrap_or_default()), false);
            }
            Ok(v) => {
                item.name = v["name"].as_str().unwrap_or_default().into();
                item.size = v["size"].as_i64().or_else(|| v["sizes"]["best"].as_i64()).unwrap_or(0);
                let video = v["count"].is_number() || v["playlist"] == "video";
                item.what = if video {
                    "video"
                } else if v["folder"].is_array() {
                    "folder"
                } else {
                    "file"
                };
                if v["page"] == true {
                    (item.err, item.on) = ("a web page".into(), false);
                }
            }
            Err(e) => (item.err, item.on) = (format!("{e:#}"), false),
        }
        self.show();
    }

    /// Keys for the links above the form.
    fn among(&mut self, k: KeyEvent, page: usize) -> Option<Next> {
        let (code, last) = (plain(k), self.many.len());
        if self.at == last {
            let first = (0..self.form.fields.len()).find(|i| self.form.fields[*i].shown);
            if Some(self.form.cursor) == first && matches!(code, KeyCode::Up | KeyCode::Char('k')) && !self.typing() {
                self.at = last - 1;
                return Some(Next::Stay);
            }
            return None;
        }
        match code {
            KeyCode::Esc => return Some(Next::close()),
            KeyCode::Char('x' | ' ') => self.many[self.at].on ^= true,
            KeyCode::Char('e') | KeyCode::Enter => {
                let (at, link) = (self.at, self.many[self.at].link.clone());
                let change = move |m: &mut Model, said: super::pop::Said| {
                    let Some(Over::Add(a)) = &mut m.over else { return None };
                    let link = said.text.trim().to_string();
                    *a.many.get_mut(at)? = Item { link: link.clone(), on: true, ..Item::default() };
                    a.show();
                    Some(look_at(at, &link))
                };
                return Some(Next::Pop(Pop::field("Correct the link", "", &link, "done", change)));
            }
            code => {
                let to = moved(code, self.at, last + 1, page).unwrap_or(self.at);
                self.at = to;
                if to == last {
                    self.form.cursor = OUTPUT;
                }
            }
        }
        self.show();
        Some(Next::Stay)
    }

    pub fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        if let Some(files) = self.files.as_mut().filter(|_| self.choosing) {
            match plain(k) {
                KeyCode::Esc | KeyCode::Enter => self.choosing = false,
                code => files.key(code, true, cx.page()),
            }
            self.show();
            return Next::Stay;
        }
        if !self.many.is_empty()
            && let Some(next) = self.among(k, cx.page())
        {
            return next;
        }
        let (before, at, typing) = (self.link(), self.form.cursor, self.typing());
        if at == OUTPUT && !typing && plain(k) == KeyCode::Char('f') {
            return Next::Choose(Use::Save, self.form.text(OUTPUT).trim().into());
        }
        if !typing && plain(k) == KeyCode::Char('T') && remote::is(&before) && matches!(self.found, Found::Failed(_)) {
            let then = |m: &mut Model, r: Result<Json>| {
                let Some(Over::Add(a)) = m.over.as_mut().filter(|_| r.is_ok()) else {
                    return m.done(r, "");
                };
                let ask = a.look()?;
                Some(Effect::Ask(m.opened, ask))
            };
            return Next::run(Web::post("/api/server/trust", json!({ "link": before }), then));
        }
        let pressed = self.form.key(k);
        // A login is only part of it once both are there.
        if self.link() != before && !(typing && matches!(at, USER | SECRET) && self.typing()) && at == LINK {
            self.changed();
            return Next::Ask(Ask::Settle(self.changes));
        }
        // With a link, the rest is optional.
        if at == LINK && typing && k.code == KeyCode::Enter {
            if self.link().is_empty() {
                self.missing();
            } else {
                self.form.cursor = GO;
            }
        }
        match pressed {
            Pressed::Close => return Next::close(),
            Pressed::Changed(SECRET) => {
                let ask = self.look();
                return ask.map_or(Next::Stay, Next::Ask);
            }
            Pressed::Changed(field @ (KIND | WHOLE)) => {
                self.by_hand |= field == KIND;
                if field == WHOLE {
                    self.whole = Some(self.form.picked(WHOLE) == 1);
                }
                (self.found, self.files) = (Found::Nothing, None);
                self.show();
                let ask = self.look();
                return ask.map_or(Next::Stay, Next::Ask);
            }
            Pressed::Changed(QUALITY) => {
                let lines = if let Found::Video(p) = &self.found { p.lines } else { 0 };
                self.quality = presets(lines)[self.form.picked(QUALITY)];
                self.show();
            }
            Pressed::Changed(VIA) => self.show(),
            Pressed::Changed(START) => {
                self.show();
                if self.form.picked(START) == LATER && self.form.text(AT).is_empty() {
                    self.form.cursor = AT;
                    self.form.edit();
                }
            }
            Pressed::Go(FILES) => self.choosing = true,
            Pressed::Go(MORE) => {
                self.more = !self.more;
                self.show();
            }
            Pressed::Go(WATCH) => {
                let format = self.format();
                match self.link() {
                    link if link.is_empty() => self.missing(),
                    link => return Next::Leave("Starting the player…".into(), Some(Effect::PlayLink { link, format })),
                }
            }
            Pressed::Go(_) if self.link().is_empty() && self.many.is_empty() => self.missing(),
            Pressed::Go(_) => match self.start() {
                Ok(effect) => return Next::Leave("Starting…".into(), Some(effect)),
                Err(e) => self.form.err = format!("{e:#}"),
            },
            _ => {}
        }
        Next::Stay
    }

    pub fn save_in(&mut self, dir: &str) {
        self.form.fields[OUTPUT].value = Value::Text(jobreq::into_folder(dir.as_ref()));
        self.form.err.clear();
    }

    fn missing(&mut self) {
        self.form.cursor = LINK;
        self.form.edit();
        self.form.err = "Paste a link first.".into();
    }

    fn format(&self) -> String {
        match self.form.text(FORMAT).trim() {
            "" => PRESETS[self.quality].format.into(),
            own => own.into(),
        }
    }

    /// When to start, in Unix time, or 0.
    fn start_at(&self) -> Result<i64> {
        Ok(match self.form.picked(START) {
            TONIGHT => times::next(self.evening, Local::now()).timestamp(),
            LATER if self.form.text(AT).trim().is_empty() => bail!("Say when to start, such as 11 PM."),
            LATER => times::when(&self.form.text(AT), Local::now())?.timestamp(),
            _ => 0,
        })
    }

    fn start(&self) -> Result<Effect> {
        if !self.many.is_empty() {
            return self.start_many();
        }
        let link = self.link();
        if remote::is(&link) && matches!(self.found, Found::Folder(..)) {
            return self.start_all("url", &[link]);
        }
        let mut all = vec![];
        if let Found::Video(p) = &self.found
            && let Some(who) = p.follow.as_ref().filter(|_| self.form.fields[FOLLOW].shown && self.form.on(FOLLOW))
        {
            let add = follow::Add {
                link: if who.link.is_empty() { link } else { who.link.clone() },
                format: self.format(),
                output: self.output()?,
                ..Default::default()
            };
            all.push(Effect::follow(follow::Ask::Add(Box::new(add)), |m, r| {
                if let Err(e) = r {
                    m.fail(&e);
                }
                None
            }));
        }
        all.push(Effect::Add(vec![self.request()?]));
        Effect::all(all).ok_or_else(|| anyhow::anyhow!("Paste a link first."))
    }

    /// Where it all goes, as the daemon can use it: it runs in another
    /// directory.
    fn output(&self) -> Result<String> {
        match self.form.text(OUTPUT).trim() {
            "" => Ok(String::new()),
            dir => Ok(jobreq::into_folder(jobreq::output_path(dir, "")?.as_ref())),
        }
    }

    fn start_many(&self) -> Result<Effect> {
        let on = || self.many.iter().filter(|i| i.on).map(|i| i.link.clone());
        let (torrents, rest): (Vec<_>, Vec<_>) = on().partition(|l| guess(l) == Kind::Torrent);
        let mut all = vec![];
        for (kind, links) in [("social", rest), ("torrent", torrents)] {
            if !links.is_empty() {
                all.push(self.start_all(kind, &links)?);
            }
        }
        Effect::all(all).ok_or_else(|| anyhow::anyhow!("Tick at least one link."))
    }

    fn start_all(&self, kind: &str, links: &[String]) -> Result<Effect> {
        let form = json!({
            "type": kind,
            "auto": kind == "social",
            "links": links,
            "preset": if kind == "social" { PRESETS[self.quality].name } else { "" },
            "single": self.whole.map(|whole| !whole),
            "output": self.output()?,
            "rate": self.form.text(RATE).trim(),
            "start_at": self.start_at()?,
            "wifi": self.form.picked(START) == WIFI,
            "to_telegram": self.to_telegram(),
        });
        Ok(Web::post("/api/jobs", form, |m, r| {
            m.started(r);
            None
        }))
    }

    pub fn request(&self) -> Result<Request> {
        let (f, kind) = (&self.form, self.kind());
        let rate = f.text(RATE);
        let mut req = Request {
            source: self.link(),
            output: f.text(OUTPUT).trim().into(),
            limit_rate: if rate.trim().is_empty() { 0 } else { limiter::parse_rate(rate.trim())? },
            ..Request::new(match kind {
                Kind::File => Cmd::AddUrl,
                Kind::Video => Cmd::AddSocial,
                Kind::Torrent => Cmd::AddTorrent,
            })
        };
        (req.options.start_at, req.options.wifi) = (self.start_at()?, f.picked(START) == WIFI);
        req.options.to_telegram = self.to_telegram();
        if kind != Kind::Torrent && !f.text(HEADERS).trim().is_empty() {
            let header = f.text(HEADERS).trim().to_string();
            crate::reqhdr::parse_header(&header)?;
            req.options.headers = vec![header];
        }
        match kind {
            Kind::File => req.sha256 = sha256(&f.text(SHA))?,
            Kind::Video => {
                req.format = self.format();
                req.options.single = self.single();
                let (mut long, mut list) = (0.0, false);
                if let Found::Video(p) = &self.found {
                    req.options.title.clone_from(&p.name);
                    (long, list) = (p.duration, p.count > 1);
                }
                if !list {
                    req.options.part = times::part(&f.text(PART), long)?;
                }
                if f.fields[ALBUM].shown {
                    let [title, album, artist] = [TITLE, ALBUM, ARTIST].map(|i| f.text(i).trim().to_string());
                    let song = Song { title: if list { String::new() } else { title }, album, artist, ..self.song() };
                    req.options.song = Some(song).filter(|s| *s != self.song());
                }
                if let Some(id) = f.picked(BROWSER).checked_sub(1).and_then(|i| self.browsers.get(i)) {
                    req.options.cookies_from_browser = id.to_string();
                }
                req.options.sponsors = ["", "off", sponsor::SKIP, sponsor::CUT][f.picked(SPONSORS)].into();
            }
            Kind::Torrent => {
                if let Some(files) = self.files.as_ref().filter(|_| !self.only_torbox()) {
                    if !files.any() {
                        bail!("Tick at least one file.");
                    }
                    req.options.torrent_files = files.spec();
                }
                if self.torbox {
                    req.options.via = if f.picked(VIA) == 1 { VIA_P2P } else { VIA_TORBOX }.into();
                    req.options.torbox_only = self.only_torbox();
                }
                req.options.seed_ratio = seed(&f.text(SEED))?;
            }
        }
        Ok(req)
    }

    /// What the site says it is.
    fn song(&self) -> Song {
        let Found::Video(p) = &self.found else { return Song::default() };
        p.song.clone().unwrap_or_default()
    }

    /// What it is, and what's known of it.
    fn about(&self) -> (String, String) {
        let link = self.link();
        let host = Url::parse(&link).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string())).unwrap_or_default();
        match &self.found {
            Found::Nothing => (String::new(), "Files, videos and torrents.".into()),
            Found::Asked if link.starts_with("magnet:") => {
                (String::new(), "Asking other people what’s in it. That can take a minute, and you can start without it.".into())
            }
            Found::Asked => (host, "Having a look…".into()),
            Found::Failed(_) if self.kind() == Kind::Torrent => (String::new(), "Couldn’t list its files".into()),
            Found::Failed(_) => (host, "Couldn’t look it up".into()),
            Found::File(l) if l.page => (l.name.clone(), "This is a web page, not a file. If there’s a video in it, choose Video.".into()),
            Found::File(l) => {
                let size = if l.size >= 0 { format::bytes(l.size) } else { "size not known".into() };
                (l.name.clone(), joined([size, host]))
            }
            Found::Folder(name, size, files, more) => {
                let files = if *more { format!("more than {files} files, choose one further in") } else { count(*files, "file") };
                (name.clone(), joined([files, format::bytes(*size), host]))
            }
            Found::Video(p) => {
                let long = match p.count {
                    2.. => count(p.count, self.each()),
                    _ if p.duration > 0.0 => words::length(p.duration),
                    _ => String::new(),
                };
                let live = if p.live { "Live now".into() } else { String::new() };
                (if p.name.is_empty() { host.clone() } else { p.name.clone() }, joined([live, long, host]))
            }
            Found::Torrent(name) => {
                let files = self.files.iter().flat_map(|f| &f.all);
                let all = files.clone().count();
                let some = if all > 1 { count(all, "file") } else { String::new() };
                (name.clone(), joined(["Torrent".into(), format::bytes(files.map(|f| f.length).sum()), some]))
            }
        }
    }

    pub fn draw(&self, page: &mut Page) {
        let (name, line) = self.about();
        if let Some(files) = self.files.as_ref().filter(|_| self.choosing) {
            page.popup(if name.is_empty() { "Files".into() } else { name }, files.chosen());
            page.keys(&[("space", "tick"), ("a", "all"), ("n", "none"), ("enter", "done"), ("esc", "back")]);
            if !files.any() {
                page.note(BAD, "Tick at least one file.");
            }
            return files.draw(page, true);
        }
        let list = matches!(&self.found, Found::Video(p) if p.count > 1);
        let title = match self.many.len() {
            0 if list => "Add a playlist".into(),
            0 => "Add a download".into(),
            n => format!("Add {n} downloads"),
        };
        let wrong = self.many.iter().filter(|i| !i.err.is_empty()).count();
        let fine = match (self.many.len() - wrong, wrong) {
            (_, 0) => "all of them are fine".into(),
            (n, 1) => format!("{n} are fine · 1 needs a look"),
            (n, w) => format!("{n} are fine · {w} need a look"),
        };
        let long = line.chars().count() > 40;
        page.popup(
            title,
            if !self.many.is_empty() {
                fine
            } else if long {
                String::new()
            } else {
                joined([name.clone(), line.clone()])
            },
        );
        page.keys(&if self.typing() {
            vec![("enter", "done"), ("down", "next"), ("esc", "leave it")]
        } else if self.at < self.many.len() {
            vec![("x", "tick"), ("e", "correct"), ("down", "to the rest"), ("esc", "back")]
        } else {
            vec![("enter", if self.form.cursor >= GO { "start" } else { "change" }), ("?", "help"), ("esc", "back")]
        });
        if let Found::Failed(e) = &self.found
            && self.many.is_empty()
        {
            page.note(BAD, e);
        }
        if self.many.is_empty() && long {
            page.text(vec![name.into(), soft("  "), soft(line)]);
            page.gap();
        }
        // What's in the way of one is said in full below it.
        let most = page.room().saturating_sub(8).max(3);
        let from = self.at.min(self.many.len().saturating_sub(1)).saturating_sub(most / 2).min(self.many.len().saturating_sub(most));
        for (n, item) in self.many.iter().enumerate().skip(from).take(most) {
            let mark = if item.err.is_empty() || item.on { tick(item.on) } else { colored(PAUSED, "!") };
            let name = if item.name.is_empty() { item.link.clone() } else { item.name.clone() };
            let size = if item.size > 0 { format::bytes(item.size) } else { String::new() };
            let what = if item.err.is_empty() { item.what } else { "needs a look" };
            page.row(Row {
                mark: Some(mark),
                left: vec![name.into()],
                columns: vec![size.into(), dim(what)],
                here: n == self.at,
                ..Default::default()
            });
            if n == self.at && !item.err.is_empty() {
                page.below(BAD, &item.err);
            }
        }
        if !self.many.is_empty() {
            if self.many.len() > most {
                page.text(soft(format!("{} in all", self.many.len())));
            }
            page.gap();
        }
        self.form.draw_if(page, self.at >= self.many.len());
    }
}

fn look_at(at: usize, link: &str) -> Effect {
    let kind = match guess(link) {
        Kind::Torrent => {
            let name = Url::parse(link).ok().and_then(|u| u.query_pairs().find(|(k, _)| k == "dn").map(|(_, v)| v.to_string()));
            let name = name.unwrap_or_else(|| link.into());
            let link = link.to_string();
            return Effect::then(move |m| {
                if let Some(Over::Add(a)) = &mut m.over
                    && let Some(i) = a.many.get_mut(at).filter(|i| i.link == link)
                {
                    (i.name, i.what) = (name, "torrent");
                }
                None
            });
        }
        Kind::Video => "social",
        Kind::File => "url",
    };
    let of = link.to_string();
    Web::post("/api/preview", json!({ "type": kind, "auto": true, "links": [link] }), move |m, r| {
        if let Some(Over::Add(a)) = &mut m.over {
            a.looked(&of, r);
        }
        None
    })
}

fn in_list(link: &str) -> bool {
    Url::parse(link).is_ok_and(|u| social::in_list(&u))
}

fn sha256(v: &str) -> Result<String> {
    let v = v.trim().to_lowercase();
    if !v.is_empty() && !(v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())) {
        bail!("A SHA-256 checksum is 64 digits and letters from a to f.");
    }
    Ok(v)
}

/// How many times its size to upload of a torrent.
fn seed(v: &str) -> Result<f64> {
    match v.trim() {
        "" => Ok(0.0),
        v => match v.parse::<f64>() {
            Ok(n) if n >= 0.0 && n.is_finite() => Ok(n),
            _ => bail!("It must be a number, such as 1 or 1.5."),
        },
    }
}

/// What a link most likely leads to.
fn guess(link: &str) -> Kind {
    let end = link.find(['?', '#']).unwrap_or(link.len());
    if link.starts_with("magnet:") || link[..end].to_lowercase().ends_with(".torrent") {
        Kind::Torrent
    } else if Url::parse(link).is_ok_and(|u| social::is_video(&u)) || Playlist::guess(link) == Some(Playlist::Video) {
        Kind::Video
    } else {
        Kind::File
    }
}
