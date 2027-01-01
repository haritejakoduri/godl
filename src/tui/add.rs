//! Adding a download. What the link leads to is looked at while the rest
//! is being filled in.

use anyhow::{Result, bail};
use crossterm::event::{KeyCode, KeyEvent};
use url::Url;

use super::{
    effects::{Answer, Ask, Effect},
    files::Files,
    folders::Use,
    form::{Field, Form, Pressed, Value},
    model::{Context, Next, plain},
    page::{Head, Key, Page, bold},
    paint::{BAD, SOFT},
    words::{self, count, joined},
};
use crate::{
    daemon::protocol::{Cmd, Request},
    format, jobreq, limiter,
    social::{self, PRESETS},
    store::{VIA_P2P, VIA_TORBOX},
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
    ("esc", "Back"),
];

pub const LINK: usize = 0;
pub const KIND: usize = 1;
pub const QUALITY: usize = 2;
pub const WHOLE: usize = 3;
pub const VIA: usize = 4;
pub const FILES: usize = 5;
pub const OUTPUT: usize = 6;
pub const RATE: usize = 7;
pub const GO: usize = 8;
pub const WATCH: usize = 9;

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
    Failed(String),
}

pub struct Add {
    pub form: Form,
    /// Once one is picked, it no longer follows from the link.
    by_hand: bool,
    pub found: Found,
    /// How often the link was changed.
    pub changes: u64,
    pub files: Option<Files>,
    /// Going through those files, instead of the form.
    choosing: bool,
    torbox: bool,
    /// Of [`PRESETS`].
    pub quality: usize,
}

/// What the presets are called, in their order.
const QUALITIES: [&str; PRESETS.len()] = ["Best", "1080p", "720p", "480p", "Smallest", "Sound only"];

/// Those a video has whose best picture is this many lines high, 0 if that
/// isn't known. The best there is needn't be offered twice.
fn presets(lines: i64) -> Vec<usize> {
    let high = |name: &str| name.strip_suffix('p').and_then(|n| n.parse::<i64>().ok());
    (0..PRESETS.len()).filter(|i| lines == 0 || high(PRESETS[*i].name).is_none_or(|n| n < lines)).collect()
}

impl Add {
    pub fn new(link: &str) -> Self {
        let rate = |v: &str| if v.trim().is_empty() { Ok(()) } else { limiter::parse_rate(v.trim()).map(drop) };
        let form = Form::new(vec![
            Field::text("Link", link).empty("Paste it here"),
            Field::choice("It’s a", &["File", "Video", "Torrent"]),
            Field::choice("Quality", &QUALITIES),
            Field::choice("It’s in a list", &["Only this video", "The whole list"]),
            Field::choice("Download with", &["TorBox", "Directly", "TorBox only"])
                .help("TorBox fetches it on its servers first, and sends it here over a fast direct connection. With “TorBox only” it stays there, and nothing comes here."),
            Field::new("Files", Value::More(String::new())),
            Field::text("Save to", "")
                .empty("Your download folder")
                .help("A folder, or for a file also what to call it. Press f to go through your folders."),
            Field::text("Speed limit", "").empty("None, or 2M").check(rate),
            Field::new("Download", Value::Button { main: true }),
            Field::new("Watch without saving it", Value::Button { main: false }),
        ]);
        let mut add =
            Self { form, by_hand: false, found: Found::Nothing, changes: 0, files: None, choosing: false, torbox: false, quality: 0 };
        add.changed();
        if link.is_empty() {
            add.form.edit();
        } else {
            add.form.cursor = GO;
        }
        add
    }

    pub fn typing(&self) -> bool {
        self.form.typing()
    }

    pub fn link(&self) -> String {
        self.form.text(LINK).trim().into()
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
        if !self.by_hand {
            self.form.pick(KIND, guess(&self.link()) as usize);
        }
        self.show();
    }

    /// Shows what there is to ask about such a link, and only that.
    fn show(&mut self) {
        let (kind, link) = (self.kind(), Url::parse(&self.link()).ok());
        let lines = if let Found::Video(p) = &self.found { p.lines } else { 0 };
        let several = self.files.as_ref().filter(|f| f.all.len() > 1).map(Files::chosen);
        let list = matches!(&self.found, Found::Video(p) if p.count > 1);
        for (field, shown) in [
            (QUALITY, kind == Kind::Video),
            (WHOLE, kind == Kind::Video && link.as_ref().is_some_and(social::in_list)),
            (VIA, kind == Kind::Torrent && self.torbox),
            (FILES, several.is_some() && !self.only_torbox()),
            (WATCH, kind == Kind::Video && !list),
        ] {
            self.form.fields[field].shown = shown;
        }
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
            (Found::File(look), _) => (String::new(), look.size),
            (Found::Video(p), _) => {
                let size = p.sizes.get(PRESETS[self.quality].name).copied().unwrap_or(0);
                (if list { format!(" {}", count(p.count, "video")) } else { String::new() }, size)
            }
            (_, Some(f)) => {
                let on = f.on.iter().filter(|on| **on).count();
                (if on < f.all.len() { format!(" {}", count(on, "file")) } else { String::new() }, f.size())
            }
            _ => (String::new(), 0),
        };
        self.form.fields[FILES].value = Value::More(several.unwrap_or_default());
        let size = if size > 0 { format!(" · {}", format::bytes(size)) } else { String::new() };
        self.form.fields[GO].label = format!("Download{what}{size}");
    }

    /// Has a look at what's behind the link, if there's a whole one.
    fn look(&mut self) -> Option<Ask> {
        let link = self.link();
        let ask = match self.kind() {
            Kind::Torrent if !link.is_empty() => Ask::TorrentFiles(jobreq::torrent_source(&link).unwrap_or(link)),
            _ if Url::parse(&link).is_ok_and(|u| u.has_host()) && jobreq::is_direct(&link) => match self.kind() {
                Kind::Video => Ask::LookAtVideo { link, single: self.single() },
                _ => Ask::LookAtFile(link),
            },
            _ => return None,
        };
        self.found = Found::Asked;
        Some(ask)
    }

    pub fn answer(&mut self, answer: Answer) -> Option<Ask> {
        let (asked, link) = (matches!(self.found, Found::Asked), self.link());
        match answer {
            // Without an answer the TorBox choice just isn't offered.
            Answer::Settings(s) => {
                if let Ok(s) = s {
                    self.torbox = s.torbox_ready();
                    self.form.pick(VIA, usize::from(!s.torbox_default));
                }
                self.show();
                // It came with a link.
                return if self.changes == 1 { self.look() } else { None };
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
            Answer::Video { link: of, single, found } if asked && of == link && single == self.single() => {
                self.found = found.map_or_else(|e| Found::Failed(format!("{e:#}")), Found::Video);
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

    pub fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        if let Some(files) = self.files.as_mut().filter(|_| self.choosing) {
            match plain(k) {
                KeyCode::Esc | KeyCode::Enter => self.choosing = false,
                code => files.key(code, true, usize::from(cx.size.1) / 2),
            }
            self.show();
            return Next::Stay;
        }
        let (before, at, typing) = (self.link(), self.form.cursor, self.typing());
        if at == OUTPUT && !typing && plain(k) == KeyCode::Char('f') {
            return Next::Choose(Use::Save, self.form.text(OUTPUT).trim().into());
        }
        let pressed = self.form.key(k);
        if self.link() != before {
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
            Pressed::Changed(field @ (KIND | WHOLE)) => {
                self.by_hand |= field == KIND;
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
            Pressed::Go(FILES) => self.choosing = true,
            Pressed::Go(WATCH) => {
                let format = PRESETS[self.quality].format.into();
                match self.link() {
                    link if link.is_empty() => self.missing(),
                    link => return Next::Leave("Starting the player…".into(), Some(Effect::PlayLink { link, format })),
                }
            }
            Pressed::Go(_) if self.link().is_empty() => self.missing(),
            Pressed::Go(_) => match self.request() {
                Ok(req) => return Next::Leave("Starting…".into(), Some(Effect::Add(req))),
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
        match kind {
            Kind::File => {}
            Kind::Video => {
                req.format = PRESETS[self.quality].format.into();
                req.options.single = self.single();
                if let Found::Video(p) = &self.found {
                    req.options.title.clone_from(&p.name);
                }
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
            }
        }
        Ok(req)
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
            Found::Video(p) => {
                let long = match p.count {
                    2.. => count(p.count, "video"),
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
        let name = if name.is_empty() { "Add a download".into() } else { name };
        page.head(Head { name: vec![bold(name)], line, ..Default::default() });
        if let Some(files) = self.files.as_ref().filter(|_| self.choosing) {
            page.keys(&[("space", "choose"), ("a", "all"), ("n", "none"), ("?", "help"), ("enter", "done")]);
            page.note(if files.any() { SOFT } else { BAD }, &if files.any() { files.chosen() } else { "Tick at least one file.".into() });
            return files.draw(page, true);
        }
        page.keys(&if self.typing() {
            [("enter", "done"), ("down", "next"), ("esc", "leave it")]
        } else {
            [("enter", if self.form.cursor >= GO { "start" } else { "change" }), ("?", "help"), ("esc", "back")]
        });
        if let Found::Failed(e) = &self.found {
            page.note(BAD, e);
        }
        self.form.draw(page);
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
