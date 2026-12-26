//! The Settings tab: the daemon's defaults, each saved as soon as it's
//! changed.

use anyhow::{Result, bail};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::Span;

use super::{
    effects::{Answer, Ask},
    input::Input,
    model::{Next, plain},
    page::{DIM, ERROR, NOTE, Page, mark, moved, on_off},
};
use crate::{
    limiter,
    store::{DEFAULT_WEBUI_PORT, Settings},
};

pub struct Field {
    label: &'static str,
    help: &'static str,
    pub edit: Edit,
}

pub enum Edit {
    Toggle(fn(&mut Settings) -> &mut bool),
    /// How it's shown, and how what was typed is applied.
    Text(fn(&Settings) -> String, fn(&mut Settings, &str) -> Result<()>),
    /// Never shown. Leaving it empty keeps what's saved, "-" removes it.
    Secret(fn(&mut Settings) -> &mut String),
}

fn whole(v: &str, min: i64, max: i64, what: &str) -> Result<i64> {
    match v.trim().parse() {
        Ok(n) if (min..=max).contains(&n) => Ok(n),
        _ => bail!("must be {what}"),
    }
}

fn rate(v: &str) -> Result<String> {
    let v = v.trim();
    if !v.is_empty() {
        limiter::parse_rate(v)?;
    }
    Ok(v.into())
}

pub const FIELDS: &[Field] = &[
    Field {
        label: "Max concurrent downloads",
        help: "0 = unlimited. Extra jobs queue and start as running ones finish.",
        edit: Edit::Text(
            |s| s.max_concurrent.to_string(),
            |s, v| whole(v, 0, i64::MAX, "a whole number, 0 or more").map(|n| s.max_concurrent = n),
        ),
    },
    Field {
        label: "Default rate limit",
        help: "e.g. \"2M\" or \"500K\"; empty = unlimited. Applied to a job that doesn't pass its own -R.",
        edit: Edit::Text(|s| s.default_rate_limit.clone(), |s, v| rate(v).map(|r| s.default_rate_limit = r)),
    },
    Field {
        label: "Global bandwidth limit",
        help: "e.g. \"5M\"; empty = unlimited. Caps every job's transfer COMBINED, not each one separately (a true shared cap \
            for url/webdav; torrent and social are each individually capped at it instead — see README).",
        edit: Edit::Text(|s| s.global_rate_limit.clone(), |s, v| rate(v).map(|r| s.global_rate_limit = r)),
    },
    Field {
        label: "Auto-retry on failure",
        help: "Automatically re-queues a failed job after a backoff delay instead of leaving it failed.",
        edit: Edit::Toggle(|s| &mut s.auto_retry),
    },
    Field {
        label: "Auto-retry max attempts",
        help: "How many times to auto-retry before leaving a job failed for good.",
        edit: Edit::Text(
            |s| s.auto_retry_max_attempts.to_string(),
            |s, v| whole(v, 1, i64::MAX, "a whole number, at least 1").map(|n| s.auto_retry_max_attempts = n),
        ),
    },
    Field {
        label: "Notify on completion",
        help: "Fires a desktop notification when a job finishes successfully (best-effort; needs notify-send on Linux or macOS).",
        edit: Edit::Toggle(|s| &mut s.notify_on_complete),
    },
    Field {
        label: "Show tray icon",
        help: "Puts a system tray icon up while the daemon runs, with a menu to open godl, pause everything, restart the service \
            or check for updates. Ignored where there's no desktop session.",
        edit: Edit::Toggle(|s| &mut s.show_tray),
    },
    Field {
        label: "Web interface",
        help: "Serves godl's browser interface from the background daemon. Run \"godl web\" to open it. Off = nothing is listening.",
        edit: Edit::Toggle(|s| &mut s.webui),
    },
    Field {
        label: "Web interface port",
        help: "The port the web interface is served on.",
        edit: Edit::Text(
            |s| if s.webui_port == 0 { DEFAULT_WEBUI_PORT } else { s.webui_port }.to_string(),
            |s, v| whole(v, 1, 65535, "a port number between 1 and 65535").map(|n| s.webui_port = n),
        ),
    },
    Field {
        label: "Web interface username",
        help: "Needed, with a password, before other devices can be let in.",
        edit: Edit::Text(
            |s| s.webui_username.clone(),
            |s, v| {
                s.webui_username = v.trim().into();
                Ok(())
            },
        ),
    },
    Field {
        label: "Web interface password",
        help: "Stored in godl's data directory, readable only by your user account. Type \"-\" to remove it; leave empty to keep it.",
        edit: Edit::Secret(|s| &mut s.webui_password),
    },
    Field {
        label: "Web interface: other devices",
        help: "Off = only this machine. On = phones and computers on your network too, signing in with the username and password \
            above (set those first). Plain http: for a home network, not the internet.",
        edit: Edit::Toggle(|s| &mut s.webui_network),
    },
    Field {
        label: "TorBox API key",
        help: "From torbox.app → Settings. With it, a torrent can be downloaded by TorBox first and then come here over a fast \
            direct connection. Type \"-\" to remove it; leave empty to keep it.",
        edit: Edit::Secret(|s| &mut s.torbox_api_key),
    },
    Field {
        label: "Use TorBox for new torrents",
        help: "Pre-picks TorBox when adding a torrent (needs the key above). Each torrent can still go either way when it's added.",
        edit: Edit::Toggle(|s| &mut s.torbox_default),
    },
    Field {
        label: "Keep torrents in TorBox",
        help: "Off = once a torrent's files are here, it's deleted from your TorBox account to free the slot. On = it stays there.",
        edit: Edit::Toggle(|s| &mut s.torbox_keep),
    },
];

pub struct SettingsTab {
    /// What the daemon last said; `None` until it has.
    pub current: Option<Settings>,
    /// Waiting for the daemon. An edit made meanwhile would be based on
    /// settings about to be replaced, and undo the one being saved.
    pub busy: bool,
    pub saved: bool,
    pub err: String,
    pub cursor: usize,
    editing: Option<Input>,
}

impl SettingsTab {
    pub fn new() -> Self {
        Self { current: None, busy: true, saved: false, err: String::new(), cursor: 0, editing: None }
    }

    pub fn typing(&self) -> bool {
        self.editing.is_some()
    }

    pub fn answer(&mut self, answer: Answer) -> Option<Ask> {
        let (result, saved) = match answer {
            Answer::Settings(r) => (r, false),
            Answer::Saved(r) => (r, true),
            _ => return None,
        };
        self.busy = false;
        match result {
            Ok(s) => {
                self.current = Some(s);
                self.saved = saved;
            }
            Err(e) => self.err = format!("{e:#}"),
        }
        None
    }

    fn save(&mut self, s: Settings) -> Next {
        (self.busy, self.saved) = (true, false);
        self.err.clear();
        Next::Ask(Ask::Save(Box::new(s)))
    }

    pub fn key(&mut self, k: KeyEvent) -> Next {
        let field = &FIELDS[self.cursor];
        if let Some(input) = &mut self.editing {
            match (k.code, &self.current) {
                (KeyCode::Esc, _) => {
                    self.editing = None;
                    self.err.clear();
                }
                (KeyCode::Enter, Some(current)) => {
                    let (mut s, typed) = (current.clone(), input.value());
                    let set = match &field.edit {
                        Edit::Text(_, set) => set(&mut s, &typed),
                        Edit::Secret(at) => {
                            match typed.trim() {
                                "" => {}
                                "-" => at(&mut s).clear(),
                                v => *at(&mut s) = v.into(),
                            }
                            Ok(())
                        }
                        Edit::Toggle(_) => Ok(()),
                    };
                    if let Err(e) = set {
                        self.err = format!("{e:#}");
                        return Next::Stay;
                    }
                    self.editing = None;
                    return self.save(s);
                }
                _ => input.key(k),
            }
            return Next::Stay;
        }
        match plain(k) {
            KeyCode::Esc => return Next::close(),
            KeyCode::Enter | KeyCode::Char(' ') => {
                let Some(current) = self.current.as_ref().filter(|_| !self.busy) else { return Next::Stay };
                match &field.edit {
                    Edit::Toggle(at) => {
                        let mut s = current.clone();
                        *at(&mut s) ^= true;
                        return self.save(s);
                    }
                    Edit::Text(show, _) => self.editing = Some(Input::new(128, &show(current))),
                    Edit::Secret(_) => self.editing = Some(Input::new(128, "").masked(true)),
                }
                self.err.clear();
            }
            code => {
                if let Some(to) = moved(code, self.cursor, FIELDS.len(), FIELDS.len()) {
                    (self.cursor, self.saved) = (to, false);
                    self.err.clear();
                }
            }
        }
        Next::Stay
    }

    pub fn draw(&self, page: &mut Page) {
        page.text(NOTE, "Settings");
        if !self.err.is_empty() {
            page.foot(ERROR, &format!("error: {}", self.err));
        } else if self.saved {
            page.foot(NOTE, "saved");
        }
        let Some(mut s) = self.current.clone() else {
            if self.busy {
                page.line("loading...");
            }
            return page.help("esc close");
        };
        for (i, f) in FIELDS.iter().enumerate() {
            let here = i == self.cursor;
            let mut line = vec![Span::raw(format!("{}{:28} ", mark(here), f.label))];
            match (&f.edit, &self.editing) {
                (_, Some(input)) if here => line.extend(input.spans(page.width.saturating_sub(31))),
                (Edit::Toggle(at), _) => line.push(on_off(*at(&mut s)).into()),
                (Edit::Text(show, _), _) => line.push(show(&s).into()),
                (Edit::Secret(at), _) => line.push(if at(&mut s).is_empty() { "" } else { "(set)" }.into()),
            }
            page.line(line);
            if here {
                page.spans(4, vec![Span::styled(f.help, DIM)]);
                page.focus();
            }
        }
        page.help(if self.typing() { "enter save  esc cancel" } else { "↑/↓ select  enter edit/toggle  esc close" });
    }
}
