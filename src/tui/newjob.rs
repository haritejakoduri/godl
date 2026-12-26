//! The new-download wizard: a type, a link, and whatever that type has
//! to ask, one step at a time.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::{Line, Span};

use super::{
    effects::{Answer, Ask, Effect, torrent_source},
    input::Input,
    model::{Context, Next, plain},
    page::{DIM, ERROR, NOTE, Page, check, cut, mark, moved},
};
use crate::{
    daemon::protocol::{Cmd, FileEntry, Request},
    format, limiter,
    social::PRESETS,
    store::{VIA_P2P, VIA_TORBOX},
    torrent::Selection,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Url,
    Social,
    Torrent,
    Play,
}

pub const KINDS: [(Kind, &str); 4] = [
    (Kind::Url, "URL — direct HTTP(S) link"),
    (Kind::Social, "Social/media — yt-dlp link"),
    (Kind::Torrent, "Torrent — magnet link or .torrent file"),
    (Kind::Play, "Play — stream a yt-dlp link in mpv/VLC, no download"),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Kind,
    /// yt-dlp links only.
    Preset,
    Link,
    /// Torrents only, with TorBox set up: that, or this computer.
    Via,
    /// Torrents only: which of the files.
    Files,
    /// Blank for the usual place.
    Output,
    /// Blank for no limit.
    Rate,
}

/// The files in the torrent being added, all ticked to begin with.
pub struct Pick {
    source: String,
    state: Listing,
}

enum Listing {
    /// A magnet's comes from peers, which can take a while.
    Loading,
    Failed(String),
    Ready {
        name: String,
        files: Vec<FileEntry>,
        on: Vec<bool>,
        cursor: usize,
    },
}

impl Pick {
    fn choice(&self) -> bool {
        !matches!(&self.state, Listing::Ready { files, .. } if files.len() <= 1)
    }

    /// The choice as --files takes it, "" for everything.
    pub fn spec(&self) -> String {
        match &self.state {
            Listing::Ready { on, .. } => Selection::spec(on),
            _ => String::new(),
        }
    }
}

pub struct NewJob {
    pub step: Step,
    pub kind: usize,
    pub preset: usize,
    link: Input,
    output: Input,
    rate: Input,
    pub err: String,
    pub pick: Option<Pick>,
    torbox: bool,
    via_torbox: bool,
}

impl NewJob {
    pub fn new() -> Self {
        Self {
            step: Step::Kind,
            kind: 0,
            preset: 0,
            link: Input::new(2048, "").hint("paste a link..."),
            output: Input::new(4096, "").hint("default"),
            rate: Input::new(16, "").hint("unlimited"),
            err: String::new(),
            pick: None,
            torbox: false,
            via_torbox: false,
        }
    }

    pub fn typing(&self) -> bool {
        matches!(self.step, Step::Link | Step::Output | Step::Rate)
    }

    fn kind(&self) -> Kind {
        KINDS[self.kind].0
    }

    fn has_presets(&self) -> bool {
        matches!(self.kind(), Kind::Social | Kind::Play)
    }

    /// The preset's yt-dlp format, "" where presets don't apply.
    pub fn format(&self) -> &'static str {
        if self.has_presets() { PRESETS[self.preset].format } else { "" }
    }

    /// The step esc leads to from the current one, `None` at the first.
    fn back(&self) -> Option<Step> {
        Some(match self.step {
            Step::Kind => return None,
            Step::Preset => Step::Kind,
            Step::Link if self.has_presets() => Step::Preset,
            Step::Link => Step::Kind,
            Step::Via => Step::Link,
            Step::Output if self.pick.as_ref().is_some_and(Pick::choice) => Step::Files,
            Step::Output | Step::Files if self.torbox && self.pick.is_some() => Step::Via,
            Step::Output | Step::Files => Step::Link,
            Step::Rate => Step::Output,
        })
    }

    pub fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        if k.code == KeyCode::Esc {
            self.err.clear();
            return match self.back() {
                Some(step) => {
                    self.step = step;
                    Next::Stay
                }
                None => Next::close(),
            };
        }
        let enter = k.code == KeyCode::Enter;
        match self.step {
            Step::Kind if enter => self.step = if self.has_presets() { Step::Preset } else { Step::Link },
            Step::Kind => self.kind = moved(plain(k), self.kind, KINDS.len(), KINDS.len()).unwrap_or(self.kind),
            Step::Preset if enter => self.step = Step::Link,
            Step::Preset => {
                self.preset = moved(plain(k), self.preset, PRESETS.len(), PRESETS.len()).unwrap_or(self.preset);
            }
            Step::Link if enter => return self.link_entered(),
            Step::Link => self.link.key(k),
            Step::Via if enter => self.step = if self.pick.as_ref().is_some_and(Pick::choice) { Step::Files } else { Step::Output },
            Step::Via => {
                if let KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::Char('k' | 'j' | 't' | 'v') = plain(k) {
                    self.via_torbox = !self.via_torbox;
                }
            }
            Step::Files => self.pick_key(k, cx),
            Step::Output if enter => self.step = Step::Rate,
            Step::Output => self.output.key(k),
            Step::Rate if enter => return self.finish(),
            Step::Rate => {
                self.err.clear();
                self.rate.key(k);
            }
        }
        Next::Stay
    }

    fn link_entered(&mut self) -> Next {
        let link = self.link.value().trim().to_string();
        if link.is_empty() {
            return Next::Stay;
        }
        match self.kind() {
            // Nothing is saved, so there's nothing more to ask.
            Kind::Play => {
                let format = self.format().into();
                Next::Leave("opening player...".into(), Some(Effect::PlayLink { link, format }))
            }
            Kind::Torrent => {
                self.step = if self.torbox { Step::Via } else { Step::Files };
                let source = torrent_source(&link).unwrap_or(link);
                if self.pick.as_ref().is_some_and(|p| p.source == source && !matches!(p.state, Listing::Failed(_))) {
                    if !self.torbox && !self.pick.as_ref().is_some_and(Pick::choice) {
                        self.step = Step::Output;
                    }
                    return Next::Stay;
                }
                self.pick = Some(Pick { source: source.clone(), state: Listing::Loading });
                Next::Ask(Ask::TorrentFiles(source))
            }
            Kind::Url | Kind::Social => {
                self.pick = None;
                self.step = Step::Output;
                Next::Stay
            }
        }
    }

    fn pick_key(&mut self, k: KeyEvent, cx: &Context) {
        let enter = k.code == KeyCode::Enter;
        let Some(Pick { state: Listing::Ready { files, on, cursor, .. }, .. }) = &mut self.pick else {
            if enter {
                // Download everything, rather than wait or try again.
                self.pick = None;
                self.step = Step::Output;
            }
            return;
        };
        self.err.clear();
        match plain(k) {
            KeyCode::Char(' ' | 'x') => on[*cursor] = !on[*cursor],
            KeyCode::Char('a') => on.fill(true),
            KeyCode::Char('n') => on.fill(false),
            KeyCode::Enter if on.contains(&true) => self.step = Step::Output,
            KeyCode::Enter => self.err = "pick at least one file (a selects all)".into(),
            code => *cursor = moved(code, *cursor, files.len(), usize::from(cx.size.1) / 2).unwrap_or(*cursor),
        }
    }

    pub fn answer(&mut self, answer: Answer) -> Option<Ask> {
        match answer {
            // Without an answer the TorBox choice just isn't offered.
            Answer::Settings(Ok(s)) => {
                self.torbox = s.torbox_ready();
                self.via_torbox = self.torbox && s.torbox_default;
            }
            Answer::TorrentFiles { source, files } => {
                let pick = self.pick.as_mut().filter(|p| p.source == source)?;
                pick.state = match files {
                    Ok((name, files)) => Listing::Ready { name, on: vec![true; files.len()], files, cursor: 0 },
                    Err(e) => Listing::Failed(format!("{e:#}")),
                };
                if self.step == Step::Files && !pick.choice() {
                    self.step = Step::Output;
                }
            }
            _ => {}
        }
        None
    }

    fn finish(&mut self) -> Next {
        let rate = self.rate.value();
        let limit_rate = match rate.trim() {
            "" => 0,
            r => match limiter::parse_rate(r) {
                Ok(n) => n,
                Err(e) => {
                    self.err = format!("{e:#}");
                    return Next::Stay;
                }
            },
        };
        let cmd = match self.kind() {
            Kind::Url => Cmd::AddUrl,
            Kind::Torrent => Cmd::AddTorrent,
            Kind::Social | Kind::Play => Cmd::AddSocial,
        };
        let mut req = Request {
            source: self.link.value().trim().into(),
            output: self.output.value().trim().into(),
            format: self.format().into(),
            limit_rate,
            ..Request::new(cmd)
        };
        if cmd == Cmd::AddTorrent {
            req.options.torrent_files = self.pick.as_ref().map_or_else(String::new, Pick::spec);
            if self.torbox {
                req.options.via = if self.via_torbox { VIA_TORBOX } else { VIA_P2P }.into();
            }
        }
        Next::Leave("starting...".into(), Some(Effect::Add(req)))
    }

    pub fn draw(&self, page: &mut Page) {
        let field = page.width.min(64);
        match self.step {
            Step::Kind => {
                page.text(NOTE, "Start a new download — pick a type:");
                for (i, (_, label)) in KINDS.iter().enumerate() {
                    page.line(format!("{}{label}", mark(i == self.kind)));
                }
                page.help("↑/↓ select  enter next  esc cancel");
            }
            Step::Preset => {
                let what = if self.kind() == Kind::Play { "Play" } else { "Social/media" };
                page.text(NOTE, format!("{what} — pick a quality preset:"));
                for (i, p) in PRESETS.iter().enumerate() {
                    page.line(format!("{}{:8} {}", mark(i == self.preset), p.name, p.description));
                }
                page.help("↑/↓ select  enter next  esc back");
            }
            Step::Link => {
                let preset = if self.has_presets() { format!(" [{}]", PRESETS[self.preset].name) } else { String::new() };
                page.text(NOTE, format!("{}{preset} — paste the link:", KINDS[self.kind].1));
                page.line(self.link.spans(field));
                page.help(if self.kind() == Kind::Play { "enter play  esc back" } else { "enter next  esc back" });
            }
            Step::Via => {
                page.text(NOTE, "Download this torrent with:");
                let torbox = "TorBox fetches it on its servers, then it comes here over a fast direct connection";
                for (on, label, note) in
                    [(self.via_torbox, "TorBox", torbox), (!self.via_torbox, "This computer", "straight from other peers")]
                {
                    page.line(vec![Span::raw(format!("{}{label}  ", mark(on))), Span::styled(note, DIM)]);
                }
                page.help("↑/↓ switch  enter next  esc back");
            }
            Step::Files => self.draw_pick(page),
            Step::Output => {
                page.text(
                    NOTE,
                    match self.kind() {
                        Kind::Url => "Output file path (blank = your Downloads folder, name from the URL):",
                        _ => "Output directory (blank = your Downloads folder):",
                    },
                );
                page.line(self.output.spans(field));
                page.help("enter next (blank = default)  esc back");
            }
            Step::Rate => {
                page.text(NOTE, "Rate limit for this job, e.g. \"2M\" or \"500K\" (blank = unlimited):");
                page.line(self.rate.spans(field));
                if !self.err.is_empty() {
                    page.text(ERROR, format!("error: {}", self.err));
                }
                page.help("enter start  esc back");
            }
        }
    }

    fn draw_pick(&self, page: &mut Page) {
        let Some(pick) = &self.pick else { return };
        match &pick.state {
            Listing::Loading => {
                page.text(
                    NOTE,
                    if pick.source.starts_with("magnet:") {
                        "Getting the file list from peers (can take up to a minute)..."
                    } else {
                        "Reading the torrent's file list..."
                    },
                );
                page.help("enter download every file without waiting  esc back");
            }
            Listing::Failed(e) => {
                page.text(ERROR, format!("Couldn't list the torrent's files: {e}"));
                page.help("enter download every file anyway  esc back");
            }
            Listing::Ready { name, files, on, cursor } => {
                let chosen = || files.iter().zip(on).filter(|(_, on)| **on).map(|(f, _)| f.length);
                let size = format::bytes(chosen().sum());
                page.text(NOTE, format!("{name} — choose files: {} of {} selected, {size}", chosen().count(), files.len()));
                if !self.err.is_empty() {
                    page.foot(ERROR, &self.err);
                }
                page.help("space toggle  a select all  n select none  enter next  esc back");
                let room = page.width.saturating_sub(18).max(10);
                page.list(files.len(), *cursor, |i| {
                    let (mark, check, size) = (mark(i == *cursor), check(on[i]), format::bytes(files[i].length));
                    Line::from(format!("{mark}{check} {size:>10} {}", cut(&files[i].path, room)))
                });
            }
        }
    }
}
