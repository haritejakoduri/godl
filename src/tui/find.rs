//! One search for everything: what's here, on its way, followed or on TV,
//! the settings, and what can be done. A link is taken for a download.

use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;
use url::form_urlencoded::Serializer;

use super::{
    add::Add,
    effects::{Ask, Effect, Web},
    input::Input,
    model::{Model, Over, Section, capital},
    page::{Key, Page, Row, bold, dim, soft},
    settings::{self, SettingsTab},
    value::Get,
    words::{self, count},
};
use crate::jobreq;

pub const KEYS: &[Key] = &[("enter", "Open it, or do it"), ("up down", "Choose"), ("esc", "Close")];

/// It waits this long for the next letter.
const TYPING: Duration = Duration::from_millis(200);
/// How many are shown of each kind, as there are others.
const EACH: usize = 5;
/// How many lines there are for them.
const LINES: usize = 12;

type Go = Box<dyn FnOnce(&mut Model) -> Option<Effect>>;

/// Its name, other words for it, and what it does.
type Action = (&'static str, &'static str, fn(&mut Model) -> Option<Effect>);

/// What can be done from anywhere.
const ACTIONS: &[Action] = &[
    ("Add a download", "new link paste", |m| m.open(Over::Add(Add::new("")), Some(Ask::Settings))),
    ("Pause or resume all downloads", "stop", |m| press(m, Section::Downloads, 'p')),
    ("Sleep or shut down when all is done", "turn off computer", |m| press(m, Section::Downloads, 'z')),
    ("Follow a channel or playlist", "subscribe", |m| press(m, Section::Following, 'a')),
    ("Import channels from Google Takeout", "subscriptions youtube", |m| press(m, Section::Following, 'i')),
    ("Import a list of TV channels", "add iptv m3u", |m| press(m, Section::Tv, 'a')),
    ("Add a server", "webdav ftp sftp nas", |m| press(m, Section::Devices, 'a')),
    ("Share a folder", "", |m| press(m, Section::Devices, 'h')),
    ("Connect a device", "pair phone computer", |m| press(m, Section::Devices, '+')),
    ("Send a file to a device", "phone", |m| press(m, Section::Devices, 's')),
    ("Open godl from away", "tailscale remote phone", |m| press(m, Section::Devices, 'w')),
];

fn press(m: &mut Model, section: Section, key: char) -> Option<Effect> {
    let shown = m.show(section);
    let then = m.press(KeyEvent::from(KeyCode::Char(key)));
    Effect::all(shown.into_iter().chain(then).collect())
}

/// A line that's found: what it's called, and what it is.
struct Hit {
    name: String,
    what: String,
    to: To,
}

#[derive(Clone)]
enum To {
    Download,
    Watch,
    Action(usize),
    Setting(&'static str),
    Of(&'static str, Value),
}

pub struct Find {
    input: Input,
    /// What was last asked for.
    asked: String,
    found: Vec<Value>,
    cursor: usize,
    /// It's being looked for.
    waiting: bool,
}

impl Default for Find {
    fn default() -> Self {
        let input = Input::new(4096, "").hint("a film, a song, a download, a setting, or a link");
        Self { input, asked: String::new(), found: vec![], cursor: 0, waiting: false }
    }
}

fn kind(kind: &str) -> Option<&'static str> {
    ["going", "film", "series", "music", "channel", "video", "file", "history", "tv"].into_iter().find(|k| *k == kind)
}

/// Whether each word of `q` begins one in the text.
fn fits(q: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    q.split_whitespace().all(|w| text.split(|c: char| !c.is_alphanumeric()).any(|t| t.starts_with(w)))
}

impl Find {
    fn hits(&self) -> Vec<Hit> {
        let typed = self.input.value().trim().to_string();
        if typed.is_empty() {
            let hit = |(i, (name, ..)): (usize, &Action)| Hit { name: (*name).into(), what: "action".into(), to: To::Action(i) };
            return ACTIONS.iter().enumerate().map(hit).collect();
        }
        if jobreq::is_direct(&typed) || typed.starts_with("magnet:") {
            let hit = |name: &str, to| Hit { name: name.into(), what: "action".into(), to };
            let mut all = vec![hit("Download this link", To::Download)];
            if jobreq::is_web(&typed) {
                all.push(hit("Watch it without saving", To::Watch));
            }
            return all;
        }
        let mut all = vec![];
        for g in &self.found {
            let Some(kind) = kind(&g.text("kind")) else { continue };
            for h in g.all("hits").iter().take(EACH) {
                let what = match kind {
                    "going" => "download",
                    "film" => "film",
                    "series" => "series",
                    "music" => "song",
                    "channel" => "you follow it",
                    "video" => {
                        if h.text("job").is_empty() {
                            "not downloaded"
                        } else {
                            "video"
                        }
                    }
                    "tv" => "TV channel",
                    "history" => "downloaded before",
                    _ => "file",
                };
                let what = match (kind, h.int("count") as usize) {
                    ("music", n) if n > 1 => "album",
                    _ => what,
                };
                let of = if matches!(kind, "file") { String::new() } else { h.text("of") };
                all.push(Hit { name: h.text("name"), what: words::joined([what.into(), of]), to: To::Of(kind, h.clone()) });
            }
        }
        let q = typed.to_lowercase();
        for a in settings::ALL.iter().filter(|a| fits(&q, a.label)).take(EACH) {
            all.push(Hit { name: a.label.into(), what: "setting".into(), to: To::Setting(a.label) });
        }
        for (i, (name, more, _)) in ACTIONS.iter().enumerate() {
            if fits(&q, &format!("{name} {more}")) {
                all.push(Hit { name: (*name).into(), what: "action".into(), to: To::Action(i) });
            }
        }
        all
    }

    /// What's done, once it's been chosen.
    pub fn key(&mut self, k: KeyEvent) -> Option<Go> {
        let held = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Esc => {}
            KeyCode::Up => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Tab => self.cursor = (self.cursor + 1).min(self.hits().len().saturating_sub(1)),
            KeyCode::Char('k') if held => {}
            KeyCode::Enter => {
                let mut hits = self.hits();
                if self.cursor < hits.len() {
                    let (to, typed) = (hits.swap_remove(self.cursor).to, self.input.value().trim().to_string());
                    return Some(Box::new(move |m| go(m, to, typed)));
                }
            }
            _ => {
                let was = self.input.value();
                self.input.key(k);
                if self.input.value() != was {
                    self.cursor = 0;
                }
            }
        }
        None
    }

    /// Asks for what's typed by now, unless that's been done.
    pub fn look(&mut self) -> Option<Effect> {
        let q = self.input.value().trim().to_string();
        if q == self.asked {
            return None;
        }
        self.asked.clone_from(&q);
        self.waiting = !q.is_empty() && !jobreq::is_direct(&q);
        if !self.waiting {
            self.found.clear();
            return None;
        }
        // Only once nothing more is typed.
        let wait = Effect::work(
            move || {
                std::thread::sleep(TYPING);
                q
            },
            |m, q| {
                m.find.as_ref().filter(|f| f.asked == q)?;
                let path = format!("/api/search?{}", Serializer::new(String::new()).append_pair("q", &q).finish());
                Some(Web::get(path, move |m, r| {
                    if let Some(f) = m.find.as_mut().filter(|f| f.asked == q) {
                        (f.found, f.waiting) = (r.map(|v| v.all("groups").to_vec()).unwrap_or_default(), false);
                        f.cursor = f.cursor.min(f.hits().len().saturating_sub(1));
                    }
                    None
                }))
            },
        );
        Some(wait)
    }

    #[cfg(test)]
    pub fn heard(&mut self, q: &str, groups: Vec<Value>) {
        (self.asked, self.found, self.waiting) = (q.into(), groups, false);
    }

    pub fn draw(&self, page: &mut Page) {
        page.popup("Find anything", "");
        page.keys(&[("enter", "open"), ("up down", "choose"), ("esc", "close")]);
        page.row(Row { mark: Some(bold("/")), left: self.input.spans(page.inner().saturating_sub(3)), ..Default::default() });
        page.gap();
        let hits = self.hits();
        let most = page.room().clamp(1, LINES);
        let from = (self.cursor + 1).saturating_sub(most);
        for (i, h) in hits.iter().enumerate().skip(from).take(most) {
            let here = i == self.cursor;
            let name = if here { bold(h.name.clone()) } else { h.name.clone().into() };
            page.row(Row { left: vec![name], right: vec![soft(super::page::cut(&h.what, 30))], here, ..Default::default() });
        }
        if hits.is_empty() {
            page.text(dim(if self.waiting { "Looking…" } else { "Nothing is called that. Paste a link to download it." }));
        } else if hits.len() > most {
            page.text(dim(format!("{} in all", count(hits.len(), "hit"))));
        }
    }
}

fn go(m: &mut Model, to: To, typed: String) -> Option<Effect> {
    let (kind, h) = match to {
        To::Download => {
            m.over = None;
            return m.open(Over::Add(Add::new(&typed)), Some(Ask::Settings));
        }
        To::Watch => {
            m.say("Starting the player…");
            return Some(Effect::PlayLink { link: typed, format: String::new() });
        }
        To::Action(i) => {
            m.over = None;
            return ACTIONS[i].2(m);
        }
        To::Setting(label) => {
            m.section = Section::Settings;
            return m.open(Over::Settings(SettingsTab::at(label)), Some(Ask::Settings));
        }
        To::Of(kind, h) => (kind, h),
    };
    let (job, file, item, follow) = (h.text("job"), h.text("file"), h.text("item"), h.text("follow"));
    match kind {
        "tv" => {
            let shown = m.show(Section::Tv);
            let open = m.tv.open(h.int("channel"));
            Effect::all(shown.into_iter().chain([open]).collect())
        }
        "channel" | "video" if !follow.is_empty() => {
            let shown = m.show(Section::Following);
            m.following.open(&follow);
            shown
        }
        "film" | "series" | "music" | "video" if !item.is_empty() => {
            let shown = m.show(Section::Watch);
            m.watch.open(&item, &file);
            shown
        }
        _ if !job.is_empty() => {
            m.over = None;
            m.look_into(job)
        }
        _ => {
            m.say(capital("it isn’t here any more"));
            None
        }
    }
}
