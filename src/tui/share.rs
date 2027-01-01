//! Sharing a folder, as "godl serve" does. It goes on while other screens
//! are looked at, and ends with the dashboard: nothing would show then that
//! one was still running.

use std::path::Path;

use anyhow::{Result, bail};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::Line;

use super::{
    effects::{Ask, Effect},
    folders::Use,
    form::{Field, Form, Pressed, Value},
    list::fact,
    model::{Next, plain},
    page::{Key, Page, bold, dim, soft},
    paint::{BAD, SOFT},
};
use crate::{
    fileserver::{Config, Share, is_loopback},
    folders::{Private, Whole},
    jobreq, paths, qr,
};

pub const KEYS: &[Key] = &[
    ("enter", "Change it, switch it, or press it"),
    ("left right", "Go through what can be picked"),
    ("c", "Copy its address"),
    ("x", "Stop sharing"),
    ("esc", "Back; it stays open until godl’s terminal is closed"),
];

pub const DIR: usize = 0;
pub const WHO: usize = 1;
pub const PASSWORD: usize = 2;
pub const USERNAME: usize = 3;
pub const WRITE: usize = 4;
pub const PORT: usize = 5;
pub const TLS: usize = 6;

/// Who can open it, in the order they're offered.
const LOCKED: usize = 0;
const OPEN: usize = 1;
const LOCAL: usize = 2;

const WRITE_LABEL: &str = "Others can add and delete";

pub struct Sharing {
    pub form: Form,
    state: State,
}

enum State {
    Closed,
    Starting,
    Open(Open),
}

struct Open {
    share: Share,
    /// The addresses it has, those others can reach if there are any.
    urls: Vec<String>,
    form: Form,
}

/// What can be done about one that's open.
const NOW_DIR: usize = 0;
const NOW_WRITE: usize = 1;
const NOW_AT: usize = 2;

impl Sharing {
    pub fn new() -> Self {
        let port = |v: &str| match v.trim().parse::<u16>() {
            Ok(_) => Ok(()),
            Err(_) => bail!("A port is a number up to 65535. With 0 any free one will do."),
        };
        let form = Form::new(vec![
            Field::text("Folder", "").empty("Your download folder").help("Press f to go through your folders."),
            Field::choice("Who can open it", &["With a password", "Anyone nearby", "Only this computer"]),
            Field::text("Password", &password()).help("Or one of your own."),
            Field::text("Username", "").empty("Any will do"),
            Field::new(WRITE_LABEL, Value::Toggle(false)).help("Otherwise they can only look and copy."),
            Field::text("Port", "8080").check(port),
            Field::new("Use https", Value::Toggle(false)).help("With a certificate godl makes itself, which browsers warn about."),
            Field::new("Start sharing", Value::Button { main: true }),
        ]);
        Self { form, state: State::Closed }
    }

    pub fn typing(&self) -> bool {
        matches!(self.state, State::Closed) && self.form.typing()
    }

    #[cfg(test)]
    pub fn at(&self) -> String {
        let State::Open(open) = &self.state else { return String::new() };
        paths::to_string(&open.share.root())
    }

    /// The name of the folder that's shared, if one is.
    pub fn what(&self) -> Option<String> {
        let State::Open(open) = &self.state else { return None };
        let root = paths::to_string(&open.share.root());
        Some(Some(paths::base_name(&root)).filter(|n| !n.is_empty()).unwrap_or(root))
    }

    /// Whether it's only being filled in.
    /// Whether it's being filled in.
    pub fn typed(&self) -> bool {
        matches!(self.state, State::Closed)
    }

    pub fn closed(&self) -> bool {
        !matches!(self.state, State::Open(_))
    }

    pub fn stop(&mut self) {
        self.state = State::Closed;
    }

    /// `None` leads back to the rest.
    pub fn key(&mut self, k: KeyEvent) -> Option<Next> {
        let pressed = match &mut self.state {
            State::Starting => return if k.code == KeyCode::Esc { None } else { Some(Next::Stay) },
            State::Open(open) => {
                let stop = open.form.fields.len() - 1;
                match (plain(k), open.form.key(k)) {
                    (KeyCode::Char('x'), _) => self.state = State::Closed,
                    (KeyCode::Char('c'), _) => {
                        let url = open.urls[open.form.picked(NOW_AT)].clone();
                        return Some(Next::Run("Address copied".into(), Effect::Copy(url)));
                    }
                    (_, Pressed::Go(i)) if i == stop => self.state = State::Closed,
                    (_, Pressed::Go(NOW_DIR)) => return Some(Next::Choose(Use::Share, paths::to_string(&open.share.root()))),
                    (_, Pressed::Changed(NOW_WRITE)) => open.share.allow_write(open.form.on(NOW_WRITE)),
                    (_, Pressed::Close) => return None,
                    _ => {}
                }
                return (!self.closed()).then_some(Next::Stay);
            }
            State::Closed if !self.form.typing() && self.form.cursor == DIR && plain(k) == KeyCode::Char('f') => {
                return Some(Next::Choose(Use::Share, self.form.text(DIR).trim().into()));
            }
            State::Closed => self.form.key(k),
        };
        match pressed {
            Pressed::Nothing => {}
            Pressed::Close => return None,
            Pressed::Changed(_) => {
                let who = self.form.picked(WHO);
                self.form.fields[WHO].help = match who {
                    OPEN => "Anyone on your network can open it, without a password.",
                    LOCAL => "Only what runs on this computer can open it.",
                    _ => "",
                };
                for i in [PASSWORD, USERNAME] {
                    self.form.fields[i].shown = who == LOCKED;
                }
            }
            Pressed::Go(_) => return Some(self.start(false).map_or(Next::Stay, Next::Ask)),
        }
        Some(Next::Stay)
    }

    /// `whole` is for a whole drive or home folder, once that's confirmed.
    pub fn start(&mut self, whole: bool) -> Option<Ask> {
        match self.config() {
            Ok(c) => {
                self.state = State::Starting;
                Some(Ask::Serve(Config { whole, ..c }))
            }
            Err(e) => {
                self.form.err = format!("{e:#}");
                None
            }
        }
    }

    /// Fills in where downloads go, unless something else is there by now.
    pub fn fill(&mut self, dir: &Path) {
        if !self.form.typing() && self.form.text(DIR).is_empty() {
            self.form.fields[DIR].value = Value::Text(paths::to_string(dir));
        }
    }

    /// Shares this folder from now on, or once it's started. An error may be
    /// that it has to be confirmed.
    pub fn chosen(&mut self, dir: &str, whole: bool) -> Result<()> {
        match &mut self.state {
            State::Open(open) => {
                open.form.err.clear();
                open.share.set_root(Path::new(dir), whole)?;
                open.form.fields[NOW_DIR].value = Value::More(dir.into());
            }
            _ => {
                self.form.fields[DIR].value = Value::Text(dir.into());
                self.form.err.clear();
            }
        }
        Ok(())
    }

    pub fn failed(&mut self, e: &anyhow::Error) {
        let form = if let State::Open(open) = &mut self.state { &mut open.form } else { &mut self.form };
        form.err = format!("{e:#}");
    }

    pub fn config(&self) -> Result<Config> {
        let f = &self.form;
        let [dir, username, password] = [DIR, USERNAME, PASSWORD].map(|i| f.text(i).trim().to_string());
        let root = std::path::PathBuf::from(if dir.is_empty() { String::new() } else { jobreq::output_path(&dir, "")? });
        if !dir.is_empty() && !root.is_dir() {
            bail!("{dir} isn’t a folder.");
        }
        let locked = f.picked(WHO) == LOCKED;
        if locked && password.is_empty() {
            bail!("Set a password, or let anyone nearby open it.");
        }
        let only = |s| if locked { s } else { String::new() };
        Ok(Config {
            root,
            private: Private::own()?,
            whole: false,
            username: only(username),
            password: only(password),
            allow_write: f.on(WRITE),
            host: if f.picked(WHO) == LOCAL { "127.0.0.1" } else { "0.0.0.0" }.into(),
            port: f.text(PORT).trim().parse()?,
            self_signed: f.on(TLS),
            tls_files: None,
            insecure_no_auth: f.picked(WHO) == OPEN,
        })
    }

    pub fn started(&mut self, share: Result<Share>) {
        self.state = match share {
            Ok(share) => State::Open(Open::new(share)),
            Err(e) => {
                // One to be confirmed is asked about instead.
                self.form.err = if e.is::<Whole>() { String::new() } else { format!("{e:#}") };
                State::Closed
            }
        };
    }

    pub fn draw(&self, page: &mut Page) {
        if let State::Open(open) = &self.state {
            page.keys(&[("c", "copy address"), ("enter", "change"), ("x", "stop"), ("?", "help"), ("esc", "back, it stays open")]);
            return open.draw(page, &self.what().unwrap_or_default());
        }
        page.popup("Share a folder", "to devices on your network");
        page.keys(&[("enter", "change"), ("f", "go through folders"), ("tab", "next"), ("esc", "back")]);
        if matches!(self.state, State::Starting) {
            return page.text("Starting…");
        }
        self.form.draw(page);
    }
}

impl Open {
    fn new(share: Share) -> Self {
        let mut urls = share.urls();
        let near: Vec<String> = urls.iter().filter(|u| !local(u)).cloned().collect();
        if !near.is_empty() {
            urls = near;
        }
        let shorts: Vec<&str> = urls.iter().map(|u| short(u)).collect();
        // One may be on several networks, and only one of them the right one.
        let mut at = Field::choice("Address", &shorts).help("This computer is on several networks. Try another if a phone can’t reach it.");
        at.shown = urls.len() > 1;
        let mut form = Form::new(vec![
            Field::new("Folder", Value::More(paths::to_string(&share.root()))).help("Another one can be shared at the same address."),
            Field::new(WRITE_LABEL, Value::Toggle(share.allows_write())),
            at,
            Field::new("Stop sharing", Value::Button { main: false }),
        ]);
        form.cursor = NOW_WRITE;
        Self { share, urls, form }
    }

    fn draw(&self, page: &mut Page, name: &str) {
        let (s, url) = (&self.share, &self.urls[self.form.picked(NOW_AT)]);
        let near = !local(url);
        page.title(format!("Sharing {name}"), if near { "open to your network" } else { "on this computer only" });
        let mut about: Vec<Line> = vec![fact("as a drive", format!("{}/dav/ (WebDAV)", short(url)))];
        about.push(fact("others can", if s.allows_write() { "add, change and delete" } else { "look and copy" }));
        about.push(soft("It ends when you quit this terminal.").into());
        if s.tls {
            about.push(soft("Browsers warn about the certificate, because godl made it itself.").into());
        }
        // The code comes first where there isn't room for both.
        let code = near && page.code(qr::lines(&s.link(url)));
        let about = if code {
            about
        } else {
            page.aside("Good to know", about);
            vec![]
        };
        if code {
            page.text(soft("Point a phone’s camera at it to open the folder."));
            page.gap();
        }
        page.text(vec![dim("Address   "), bold(short(url).to_string())]);
        if s.password.is_empty() {
            page.text(vec![dim("Password  "), soft("none is needed")]);
        } else {
            page.text(vec![dim("Password  "), bold(s.password.clone())]);
            page.text(vec![dim("Username  "), if s.username.is_empty() { soft("any will do") } else { bold(s.username.clone()) }]);
        }
        page.gap();
        self.form.draw(page);
        if code {
            page.gap();
            for line in about {
                // Not at the cost of what's above.
                if page.room() > 2 {
                    page.text(line);
                }
            }
        }
        if near && !code {
            page.note(SOFT, "In a larger window there’s a code here for a phone’s camera.");
        }
        if !s.root().is_dir() {
            page.note(BAD, "The folder isn’t there any more.");
        }
    }
}

/// Whether it's only for this computer itself.
fn local(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| u.host_str().is_some_and(is_loopback))
}

fn short(url: &str) -> &str {
    url.trim_start_matches("http://").trim_end_matches('/')
}

/// One that's easy to say across a room and to type on a phone.
fn password() -> String {
    const FIRST: &str = "amber breezy bright calm clear cosy crisp early easy fair fine fresh gentle glad golden grand green happy honest jolly \
        kind lively lucky mellow merry mild misty neat noble quick quiet rapid ready rosy royal shiny silent silver simple smooth snowy soft \
        solid sparkly spring steady still stormy strong summer sunny sweet swift tidy tiny upper vivid warm wavy wild windy winter witty young";
    const SECOND: &str = "anchor apple bakery beach berry boat bridge brook candle canyon castle cedar cherry cloud coast comet coral creek \
        dolphin falcon feather ferry field forest garden harbour hazel hill island jungle kettle lagoon lantern lemon lighthouse lily maple \
        meadow mirror moon mountain ocean orchard otter owl palm pebble pepper pine planet pond puffin rainbow raven river sail shore sparrow \
        star stone tulip valley violet willow";
    let one = |all: &'static str| {
        let all: Vec<&str> = all.split_whitespace().collect();
        all[rand::random_range(0..all.len())]
    };
    format!("{}-{}-{}", one(FIRST), one(SECOND), rand::random_range(1000..10000))
}
