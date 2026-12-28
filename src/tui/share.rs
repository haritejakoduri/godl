//! Sharing a folder, as "godl serve" does. It goes on while other screens
//! are looked at, and ends with the dashboard: nothing would show then that
//! one was still running.

use anyhow::{Result, bail};
use crossterm::event::{KeyCode, KeyEvent};

use super::{
    effects::Ask,
    form::{Field, Form, Pressed, Value},
    model::{Next, plain},
    page::{Key, Page, bold, soft},
    paint::{BAD, SOFT},
};
use crate::{
    fileserver::{Config, Share, is_loopback},
    jobreq, paths, qr,
};

pub const KEYS: &[Key] = &[
    ("enter", "Change it, switch it, or press it"),
    ("left right", "Go through what can be picked"),
    ("x", "Stop sharing"),
    ("1-4", "Downloads, Servers, Share, Settings (or tab)"),
    ("q", "Quit, which ends the sharing"),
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
const NOW_WRITE: usize = 0;
const NOW_AT: usize = 1;

impl Sharing {
    pub fn new() -> Self {
        let dir = paths::downloads_dir().map_or_else(|_| ".".into(), |d| paths::to_string(&d));
        let port = |v: &str| match v.trim().parse::<u16>() {
            Ok(_) => Ok(()),
            Err(_) => bail!("A port is a number up to 65535. With 0 any free one will do."),
        };
        let form = Form::new(vec![
            Field::text("Folder", &dir),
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

    /// The name of the folder that's shared, if one is.
    pub fn what(&self) -> Option<String> {
        let State::Open(open) = &self.state else { return None };
        let root = paths::to_string(&open.share.root);
        Some(Some(paths::base_name(&root)).filter(|n| !n.is_empty()).unwrap_or(root))
    }

    pub fn key(&mut self, k: KeyEvent) -> Next {
        let pressed = match &mut self.state {
            State::Starting => return if k.code == KeyCode::Esc { Next::close() } else { Next::Stay },
            State::Open(open) => {
                let stop = open.form.fields.len() - 1;
                match (plain(k), open.form.key(k)) {
                    (KeyCode::Char('x'), _) => self.state = State::Closed,
                    (_, Pressed::Go(i)) if i == stop => self.state = State::Closed,
                    (_, Pressed::Changed(NOW_WRITE)) => open.share.allow_write(open.form.on(NOW_WRITE)),
                    (_, Pressed::Close) => return Next::close(),
                    _ => {}
                }
                return Next::Stay;
            }
            State::Closed => self.form.key(k),
        };
        match pressed {
            Pressed::Nothing => {}
            Pressed::Close => return Next::close(),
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
            Pressed::Go(_) => match self.config() {
                Ok(c) => {
                    self.state = State::Starting;
                    return Next::Ask(Ask::Serve(c));
                }
                Err(e) => self.form.err = format!("{e:#}"),
            },
        }
        Next::Stay
    }

    pub fn config(&self) -> Result<Config> {
        let f = &self.form;
        let [dir, username, password] = [DIR, USERNAME, PASSWORD].map(|i| f.text(i).trim().to_string());
        let root = std::path::PathBuf::from(jobreq::output_path(&dir, "")?);
        if !root.is_dir() {
            bail!("{dir} isn’t a folder.");
        }
        let locked = f.picked(WHO) == LOCKED;
        if locked && password.is_empty() {
            bail!("Set a password, or let anyone nearby open it.");
        }
        let only = |s| if locked { s } else { String::new() };
        Ok(Config {
            root,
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
                self.form.err = format!("{e:#}");
                State::Closed
            }
        };
    }

    pub fn draw(&self, page: &mut Page) {
        if let State::Open(open) = &self.state {
            page.keys(&[("enter", "change"), ("x", "stop sharing"), ("?", "help"), ("esc", "back")]);
            return open.draw(page, &self.what().unwrap_or_default());
        }
        page.keys(&[("enter", "change"), ("?", "help"), ("q", "quit")]);
        page.text(bold("Share a folder"));
        page.text(soft("A phone or another computer on your network can open it with its camera, or by typing in an address."));
        page.gap();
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
        let form = Form::new(vec![
            Field::new(WRITE_LABEL, Value::Toggle(share.allows_write())),
            at,
            Field::new("Stop sharing", Value::Button { main: false }),
        ]);
        Self { share, urls, form }
    }

    fn draw(&self, page: &mut Page, name: &str) {
        let (s, url) = (&self.share, &self.urls[self.form.picked(NOW_AT)]);
        let near = !local(url);
        let code = near && page.code(qr::lines(&s.link(url)));
        let says = match (near, code) {
            (false, _) => " is open on this computer only.",
            (_, true) => " is open to your network. Point another phone’s camera here.",
            _ => " is open to your network.",
        };
        page.text(vec![bold(format!("“{name}”")), says.into()]);
        page.gap();
        page.text(vec![soft("Address   "), bold(short(url).to_string())]);
        if !s.password.is_empty() {
            page.text(vec![soft("Password  "), bold(s.password.clone())]);
            page.text(vec![soft("Username  "), if s.username.is_empty() { "any will do".into() } else { bold(s.username.clone()) }]);
        }
        page.gap();
        self.form.draw(page);
        page.gap();
        page.text(soft(if s.allows_write() { "They can change this folder." } else { "They can only look and copy." }));
        if s.password.is_empty() {
            page.text(soft("No password is needed."));
        }
        page.text(soft(format!("As a drive, it’s {}/dav/ (WebDAV).", short(url))));
        if s.tls {
            page.text(soft("Browsers warn about the certificate, because godl made it itself."));
        }
        if near && !code {
            page.note(SOFT, "In a larger window there’s a code here for a phone’s camera.");
        }
        if !s.root.is_dir() {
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
