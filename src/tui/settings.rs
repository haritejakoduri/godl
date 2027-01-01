//! The settings: the daemon's defaults, each saved as soon as it's changed.

use anyhow::{Result, bail};
use crossterm::event::{KeyCode, KeyEvent};

use super::{
    effects::{Answer, Ask},
    folders::Use,
    form::{Field, Form, Pressed, Value},
    input::Search,
    model::{Context, Next},
    page::{Key, Page},
    paint::BAD,
    times::{clock, minute},
    upkeep::{Part, Upkeep},
};
use crate::{
    browsers, limiter, paths, sponsor,
    store::{DEFAULT_WEBUI_PORT, Settings},
};

pub const KEYS: &[Key] = &[
    ("enter", "Change it, or switch it on or off"),
    ("/", "Find a setting by its name, or what it does"),
    ("g  G", "To the top, or the end"),
    ("esc", "While typing, leave it as it was"),
];

pub enum Edit {
    Toggle(fn(&mut Settings) -> &mut bool),
    /// How it's shown, and how what was typed is applied.
    Text(fn(&Settings) -> String, fn(&mut Settings, &str) -> Result<()>),
    /// One of these, by what's saved and what it's called.
    Choice(fn() -> Vec<(String, String)>, fn(&mut Settings) -> &mut String),
    /// A folder that's gone through to. Empty is the usual one.
    Folder(fn(&mut Settings) -> &mut String),
    /// Never shown. Leaving it empty keeps what's saved, "-" removes it.
    Secret(fn(&mut Settings) -> &mut String),
    /// Leads to a screen of its own.
    Open(Part),
}

pub struct Setting {
    pub label: &'static str,
    help: &'static str,
    /// Said where nothing's filled in.
    empty: &'static str,
    pub edit: Edit,
    /// Starts a group.
    heading: &'static str,
    pub shown: fn(&Settings) -> bool,
}

const fn setting(label: &'static str, help: &'static str, edit: Edit) -> Setting {
    Setting { label, help, empty: "None", edit, heading: "", shown: |_| true }
}

fn whole(v: &str, min: i64, max: i64, what: &str) -> Result<i64> {
    match v.trim().parse() {
        Ok(n) if (min..=max).contains(&n) => Ok(n),
        _ => bail!("It must be {what}."),
    }
}

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const EVERY_DAY: i64 = 127;

/// Days as the settings have them, a bit each.
fn days(bits: i64) -> String {
    if bits == EVERY_DAY {
        return "Every day".into();
    }
    let on = DAYS.iter().enumerate().filter(|(i, _)| bits & (1 << i) != 0).map(|(_, d)| *d);
    on.collect::<Vec<_>>().join(", ")
}

/// "Mon, Tue", "monday friday" or "every day".
fn some_days(v: &str) -> Result<i64> {
    let v = v.trim().to_lowercase();
    if v == "every day" {
        return Ok(EVERY_DAY);
    }
    let of = |w: &str| DAYS.iter().position(|d| w.starts_with(&d.to_lowercase()));
    let mut words = v.split(|c: char| c == ',' || c.is_whitespace()).filter(|w| !w.is_empty()).peekable();
    if words.peek().is_none() {
        bail!("Name at least one day, such as Mon, Tue.");
    }
    words.try_fold(0, |bits, w| match of(w) {
        Some(i) => Ok(bits | 1 << i),
        None => bail!("“{w}” isn’t a day. Write them as Mon, Tue."),
    })
}

fn rate(v: &str) -> Result<String> {
    let v = v.trim();
    if !v.is_empty() {
        limiter::parse_rate(v)?;
    }
    Ok(v.into())
}

/// Those found on this computer, after none at all.
fn browsers() -> Vec<(String, String)> {
    let none = (String::new(), "Off".to_string());
    std::iter::once(none).chain(browsers::found().iter().map(|b| (b.id.to_string(), b.name.to_string()))).collect()
}

fn sponsors() -> Vec<(String, String)> {
    [("", "Off"), (sponsor::SKIP, "Skip them"), (sponsor::CUT, "Cut them out")].map(|(v, n)| (v.into(), n.into())).into()
}

fn sent() -> Vec<(String, String)> {
    [("all", "Everything"), ("", "Only from channels you follow"), ("none", "Nothing, I choose")].map(|(v, n)| (v.into(), n.into())).into()
}

fn gone() -> Vec<(String, String)> {
    [("", "Nothing"), ("followed", "Only from channels you follow"), ("all", "Everything sent by itself")]
        .map(|(v, n)| (v.into(), n.into()))
        .into()
}

const HELP_DAYS: &str = "The days they begin on, such as Mon, Tue, or Every day. 11 PM to 7 AM on Fri goes on into Saturday.";
const SECRET_HELP: &str = "Never shown. Type a new one, or - to remove it.";

pub const ALL: &[Setting] = &[
    Setting {
        heading: "Downloads",
        ..setting(
            "Download folder",
            "Where downloads go, unless one is given another folder. What’s here already stays where it is.",
            Edit::Folder(|s| &mut s.download_dir),
        )
    },
    Setting {
        empty: "No limit",
        ..setting(
            "At the same time",
            "How many are downloaded at once. The others wait.",
            Edit::Text(
                |s| if s.max_concurrent == 0 { String::new() } else { s.max_concurrent.to_string() },
                |s, v| {
                    let n = if v.trim().is_empty() { Ok(0) } else { whole(v, 0, i64::MAX, "a whole number, or nothing for no limit") };
                    n.map(|n| s.max_concurrent = n)
                },
            ),
        )
    },
    setting(
        "Speed limit",
        "For all of them together, such as 5M. A torrent or a video is held to it on its own.",
        Edit::Text(|s| s.global_rate_limit.clone(), |s, v| rate(v).map(|r| s.global_rate_limit = r)),
    ),
    setting(
        "Limit for each new download",
        "Such as 2M or 500K, unless it’s given one of its own.",
        Edit::Text(|s| s.default_rate_limit.clone(), |s, v| rate(v).map(|r| s.default_rate_limit = r)),
    ),
    setting("Try again when one fails", "After a while, and then a longer one.", Edit::Toggle(|s| &mut s.auto_retry)),
    Setting {
        shown: |s| s.auto_retry,
        ..setting(
            "How many times",
            "Before it’s left alone.",
            Edit::Text(
                |s| s.auto_retry_max_attempts.to_string(),
                |s, v| whole(v, 1, i64::MAX, "a whole number, at least 1").map(|n| s.auto_retry_max_attempts = n),
            ),
        )
    },
    setting(
        "Tell me when one is ready",
        "With a message on the desktop. On Linux that takes notify-send.",
        Edit::Toggle(|s| &mut s.notify_on_complete),
    ),
    setting("Show godl beside the clock", "In the tray, or the menu bar of a Mac.", Edit::Toggle(|s| &mut s.show_tray)),
    Setting {
        heading: "When to download",
        ..setting("Only at set times", "Outside of them, downloads wait.", Edit::Toggle(|s| &mut s.hours_on))
    },
    Setting {
        shown: |s| s.hours_on,
        ..setting("From", "Such as 11:00 PM.", Edit::Text(|s| clock(s.hours_from), |s, v| minute(v).map(|m| s.hours_from = m)))
    },
    Setting {
        shown: |s| s.hours_on,
        ..setting("To", "Such as 7:00 AM.", Edit::Text(|s| clock(s.hours_to), |s, v| minute(v).map(|m| s.hours_to = m)))
    },
    Setting {
        shown: |s| s.hours_on,
        ..setting("On these days", HELP_DAYS, Edit::Text(|s| days(s.hours_days), |s, v| some_days(v).map(|d| s.hours_days = d)))
    },
    setting("Slower at certain times", "So that others can use the internet, too.", Edit::Toggle(|s| &mut s.slow_on)),
    Setting {
        shown: |s| s.slow_on,
        ..setting("From", "Such as 9:00 AM.", Edit::Text(|s| clock(s.slow_from), |s, v| minute(v).map(|m| s.slow_from = m)))
    },
    Setting {
        shown: |s| s.slow_on,
        ..setting("To", "Such as 6:00 PM.", Edit::Text(|s| clock(s.slow_to), |s, v| minute(v).map(|m| s.slow_to = m)))
    },
    Setting {
        shown: |s| s.slow_on,
        ..setting("On these days", HELP_DAYS, Edit::Text(|s| days(s.slow_days), |s, v| some_days(v).map(|d| s.slow_days = d)))
    },
    Setting {
        shown: |s| s.slow_on,
        ..setting(
            "No faster than",
            "Such as 2M. Videos keep to the limit there is when they start.",
            Edit::Text(|s| s.slow_rate.clone(), |s, v| rate(v).map(|r| s.slow_rate = r)),
        )
    },
    Setting {
        heading: "Room on the disk",
        ..setting(
            "Always leave free, in GiB",
            "Downloads wait rather than take more. 0 is no limit.",
            Edit::Text(|s| s.min_free.to_string(), |s, v| whole(v, 0, 1000, "a whole number from 0 to 1000").map(|n| s.min_free = n)),
        )
    },
    Setting {
        empty: "What takes the most",
        ..setting("Make room", "What takes the most, and what could go. Nothing is deleted without asking.", Edit::Open(Part::Room))
    },
    Setting {
        empty: "By week and month",
        ..setting("How much was downloaded", "What godl downloaded to this computer.", Edit::Open(Part::Used))
    },
    setting(
        "Delete watched videos",
        "Those you watched to the end in godl’s page, some days later. You’re told the day before.",
        Edit::Toggle(|s| &mut s.clean_on),
    ),
    Setting {
        shown: |s| s.clean_on,
        ..setting(
            "After",
            "So many days, 1 to 365.",
            Edit::Text(|s| s.clean_days.to_string(), |s, v| whole(v, 1, 365, "a whole number from 1 to 365").map(|n| s.clean_days = n)),
        )
    },
    Setting {
        heading: "Once it’s here",
        ..setting("Unpack ZIP, RAR and 7z", "Into a folder of its own, beside it.", Edit::Toggle(|s| &mut s.unpack))
    },
    Setting {
        shown: |s| s.unpack,
        ..setting("Delete the archive afterwards", "If it could be unpacked.", Edit::Toggle(|s| &mut s.unpack_clean))
    },
    Setting {
        empty: "Type one to add it",
        ..setting(
            "Archive passwords",
            "Tried when unpacking, and never shown. Type one to add it, or - to forget them all.",
            Edit::Text(
                |_| String::new(),
                |s, v| {
                    if v.trim() == "-" {
                        s.archive_passwords.clear();
                    } else if !v.is_empty() {
                        s.archive_passwords = format!("{}\n{v}", s.archive_passwords).trim_start().into();
                    }
                    Ok(())
                },
            ),
        )
    },
    setting("Sort into folders", "Videos, music, documents and so on.", Edit::Toggle(|s| &mut s.sort)),
    Setting {
        empty: "Videos, Music, Documents…",
        ..setting("Choose the folders", "Where each kind of file goes, while they’re sorted into folders.", Edit::Open(Part::Kinds))
    },
    Setting {
        heading: "Channels you follow",
        ..setting(
            "Download new videos",
            "By themselves, of all channels and playlists you follow. Off, godl tells you when there’s one, and you choose what to download. It can still be changed for each in Following.",
            Edit::Toggle(|s| &mut s.follow_auto),
        )
    },
    Setting {
        ..setting(
            "Look for new videos",
            "Every so many hours: 1 for every hour, 24 for once a day.",
            Edit::Text(|s| s.follow_hours.to_string(), |s, v| whole(v, 1, 24, "a whole number from 1 to 24").map(|n| s.follow_hours = n)),
        )
    },
    Setting {
        heading: "Video sites",
        shown: |s| !s.sign_in_with.is_empty() || browsers().len() > 1,
        ..setting(
            "Sign in to video sites with",
            "For videos that are only shown to those who are signed in, or when a site takes godl for a bot. The site then sees your downloads as yours, and Google can restrict an account for that: sign in there with a spare one. Firefox works best.",
            Edit::Choice(browsers, |s| &mut s.sign_in_with),
        )
    },
    Setting {
        heading: "So sites don’t block you",
        ..setting(
            "Go easy on video sites",
            "They take many videos at once, one right after another, for a bot. For each site on its own.",
            Edit::Toggle(|s| &mut s.site_gentle),
        )
    },
    Setting {
        shown: |s| s.site_gentle,
        ..setting(
            "Videos at once, per site",
            "1 to 10.",
            Edit::Text(|s| s.site_at_once.to_string(), |s, v| whole(v, 1, 10, "a whole number from 1 to 10").map(|n| s.site_at_once = n)),
        )
    },
    Setting {
        shown: |s| s.site_gentle,
        ..setting(
            "Break between videos",
            "In seconds, but never quite the same. 0 for none.",
            Edit::Text(|s| s.site_gap.to_string(), |s, v| whole(v, 0, 300, "a whole number from 0 to 300").map(|n| s.site_gap = n)),
        )
    },
    Setting {
        empty: "No limit",
        shown: |s| s.site_gentle,
        ..setting(
            "Most in an hour, per site",
            "The others wait. Nothing for no limit.",
            Edit::Text(
                |s| if s.site_hourly == 0 { String::new() } else { s.site_hourly.to_string() },
                |s, v| {
                    let n =
                        if v.trim().is_empty() { Ok(0) } else { whole(v, 0, 1000, "a whole number up to 1000, or nothing for no limit") };
                    n.map(|n| s.site_hourly = n)
                },
            ),
        )
    },
    Setting {
        heading: "Sponsors",
        ..setting(
            "Sponsor parts in YouTube videos",
            "Skipped while playing in godl’s page and in mpv, or cut out of what’s downloaded, which can’t be undone and can be a little rough at the edges. Where they are, the free SponsorBlock service says, made by volunteers. It learns something about which videos you download or watch.",
            Edit::Choice(sponsors, |s| &mut s.sponsors),
        )
    },
    Setting {
        heading: "Library",
        ..setting(
            "Look up names online",
            "Posters and episode names for the page. The names of your films and series are sent to TVmaze and TMDB.",
            Edit::Toggle(|s| &mut s.look_up_names),
        )
    },
    setting(
        "Save lyrics with songs",
        "Where there are any. The title, artist, album and length of each song are sent to LRCLIB, a free service.",
        Edit::Toggle(|s| &mut s.save_lyrics),
    ),
    Setting {
        shown: |s| s.look_up_names,
        ..setting(
            "Your TMDB key, for films",
            "Free, from your account at themoviedb.org. Never shown; type - to remove it.",
            Edit::Secret(|s| &mut s.film_key),
        )
    },
    Setting {
        heading: "Connection",
        ..setting(
            "Proxy",
            "Such as socks5://name:password@host:1080. Never shown; type - to remove it. Torrents need SOCKS5.",
            Edit::Secret(|s| &mut s.proxy),
        )
    },
    Setting {
        empty: "All",
        shown: |s| !s.proxy.is_empty(),
        ..setting(
            "Only for these sites",
            "Such as example.com youtube.com. Nothing for all.",
            Edit::Text(
                |s| s.proxy_sites.clone(),
                |s, v| {
                    s.proxy_sites = v.trim().into();
                    Ok(())
                },
            ),
        )
    },
    Setting {
        heading: "From other devices",
        ..setting("The page in a browser", "“godl web” opens it. Off, nothing is listening.", Edit::Toggle(|s| &mut s.webui))
    },
    setting(
        "Open it from my other devices",
        "On your own network, with a username and password. It goes over plain http, so only on a home network you trust.",
        Edit::Toggle(|s| &mut s.webui_network),
    ),
    setting(
        "Username",
        "For signing in from another device.",
        Edit::Text(
            |s| s.webui_username.clone(),
            |s, v| {
                s.webui_username = v.trim().into();
                Ok(())
            },
        ),
    ),
    setting("Password", SECRET_HELP, Edit::Secret(|s| &mut s.webui_password)),
    setting(
        "Port",
        "Where the page is.",
        Edit::Text(
            |s| if s.webui_port == 0 { DEFAULT_WEBUI_PORT } else { s.webui_port }.to_string(),
            |s, v| whole(v, 1, 65535, "a number from 1 to 65535").map(|n| s.webui_port = n),
        ),
    ),
    Setting {
        heading: "Telegram",
        empty: "",
        ..setting(
            "Telegram",
            "Sends what you download to your own Telegram, so that you can watch it on any device.",
            Edit::Open(Part::Telegram),
        )
    },
    setting(
        "Send by itself",
        "Once Telegram is connected. Any channel you follow can be left out where you change what it’s followed with.",
        Edit::Choice(sent, |s| &mut s.telegram_send),
    ),
    setting(
        "Delete here once it’s sent",
        "What was sent by itself, and only once all of it is there. What you send by hand stays.",
        Edit::Choice(gone, |s| &mut s.telegram_delete),
    ),
    Setting {
        heading: "TorBox",
        ..setting(
            "API key",
            "From torbox.app, Settings. Its servers then fetch a torrent first and send it here over a fast direct connection. Type - to remove it.",
            Edit::Secret(|s| &mut s.torbox_api_key),
        )
    },
    Setting {
        shown: Settings::torbox_ready,
        ..setting("Fetch torrents through TorBox", "You can still choose for each one.", Edit::Toggle(|s| &mut s.torbox_default))
    },
    Setting {
        shown: Settings::torbox_ready,
        ..setting(
            "Keep them in my TorBox account",
            "Otherwise they’re removed there once they’re here.",
            Edit::Toggle(|s| &mut s.torbox_keep),
        )
    },
    Setting {
        heading: "Keep it safe",
        empty: "",
        ..setting("Back up", "One file with your settings, servers, channels and the list.", Edit::Open(Part::Backup))
    },
    Setting {
        empty: "",
        ..setting("Load a backup", "Shows what’s in it first. Nothing changes until you say so.", Edit::Open(Part::Load))
    },
    Setting { empty: "", ..setting("Updates", "Whether there’s a newer godl, and getting it.", Edit::Open(Part::Update)) },
];

impl Setting {
    fn field(&self, s: &mut Settings) -> Field {
        let shown = (self.shown)(s);
        let value = match self.edit {
            Edit::Toggle(at) => Value::Toggle(*at(s)),
            Edit::Text(show, _) => Value::Text(show(s)),
            Edit::Choice(all, at) => {
                let (mut all, now) = (all(), at(s));
                // Chosen, and gone since.
                if !all.iter().any(|(id, _)| id == now) {
                    all.push((now.clone(), now.clone()));
                }
                let i = all.iter().position(|(id, _)| id == now).unwrap_or(0);
                Value::Choice(all.into_iter().map(|(_, name)| name).collect(), i)
            }
            Edit::Folder(at) => Value::More(at(s).clone()),
            Edit::Secret(at) => Value::Kept { saved: !at(s).is_empty(), typed: String::new() },
            Edit::Open(_) => Value::More(String::new()),
        };
        let mut f = Field::new(self.label, value).help(self.help).empty(self.empty).under(self.heading);
        if let Edit::Text(_, set) = self.edit {
            f = f.check(move |v| set(&mut Settings::default(), v));
        }
        if let Edit::Folder(_) = self.edit {
            f = f.empty(paths::usual_downloads_dir().map(|d| paths::to_string(&d)).unwrap_or_default());
        }
        f.shown = shown;
        f
    }

    /// Takes over what's in the field, if it has been changed.
    fn apply(&self, value: &Value, s: &mut Settings) -> Result<()> {
        match (&self.edit, value) {
            (Edit::Toggle(at), Value::Toggle(on)) => *at(s) = *on,
            (Edit::Folder(at), Value::More(dir)) => at(s).clone_from(dir),
            (Edit::Choice(all, at), Value::Choice(names, i)) => {
                // One that isn't among them is what was saved.
                if let Some((id, _)) = all().into_iter().find(|(_, name)| Some(name) == names.get(*i)) {
                    *at(s) = id;
                }
            }
            (Edit::Text(show, set), Value::Text(v)) if show(s) != *v => set(s, v)?,
            (Edit::Secret(at), Value::Kept { typed, .. }) => match typed.trim() {
                "" => {}
                "-" => at(s).clear(),
                v => *at(s) = v.into(),
            },
            _ => {}
        }
        Ok(())
    }
}

/// All of them as fields, or those that are looked for.
fn fields(s: &mut Settings, search: &Search) -> Vec<Field> {
    let all = ALL.iter().map(|a| {
        let mut f = a.field(s);
        if !search.query.is_empty() {
            f.shown &= search.finds(&format!("{} {} {}", a.label, a.help, a.heading));
            f = f.under("");
        }
        f
    });
    all.collect()
}

pub struct SettingsTab {
    /// What the daemon last said, and that to change; `None` until it has.
    pub current: Option<(Settings, Form)>,
    /// Waiting for the daemon to save them.
    busy: bool,
    /// Something else was changed meanwhile.
    again: bool,
    err: String,
    search: Search,
    /// The one to begin at, by its name.
    begin: String,
    pub upkeep: Option<Upkeep>,
}

impl SettingsTab {
    pub fn new() -> Self {
        Self { current: None, busy: false, again: false, err: String::new(), search: Search::default(), begin: String::new(), upkeep: None }
    }

    /// Begins at one of them, as from a search.
    pub fn at(label: &str) -> Self {
        Self { begin: label.into(), ..Self::new() }
    }

    fn arrange(&mut self) {
        if let Some((s, form)) = &mut self.current {
            form.fill(fields(s, &self.search));
            if !form.fields[form.cursor].shown {
                form.cursor = form.fields.iter().position(|f| f.shown).unwrap_or(form.cursor);
            }
        }
    }

    pub fn typing(&self) -> bool {
        match &self.upkeep {
            Some(u) => u.typing(),
            None => self.search.typing() || self.current.as_ref().is_some_and(|(_, f)| f.typing()),
        }
    }

    pub fn answer(&mut self, answer: Answer) -> Option<Ask> {
        let (Answer::Settings(result) | Answer::Saved(result)) = answer else { return None };
        self.busy = false;
        match (result, &mut self.current) {
            (Ok(mut s), None) => {
                let mut form = Form::new(fields(&mut s, &self.search));
                form.cursor = ALL.iter().position(|a| a.label == self.begin).filter(|i| form.fields[*i].shown).unwrap_or(0);
                self.current = Some((s, form));
            }
            (Ok(s), Some((current, form))) => {
                *current = s;
                // What's in the form is newer than that.
                if std::mem::take(&mut self.again) {
                    return self.save();
                }
                form.fill(fields(current, &self.search));
                form.said = "Saved";
            }
            (Err(e), None) => self.err = format!("{e:#}"),
            (Err(e), Some((current, form))) => {
                self.again = false;
                form.fill(fields(current, &self.search));
                form.err = format!("{e:#}");
            }
        }
        None
    }

    /// One at a time: each has to be based on what the last one led to.
    fn save(&mut self) -> Option<Ask> {
        let (current, form) = self.current.as_mut()?;
        if self.busy {
            self.again = true;
            return None;
        }
        let mut s = current.clone();
        for (a, f) in ALL.iter().zip(&form.fields) {
            if let Err(e) = a.apply(&f.value, &mut s) {
                form.err = format!("{e:#}");
                return None;
            }
        }
        self.busy = true;
        Some(Ask::Save(Box::new(s)))
    }

    /// Has a kind of file go to this folder, or with none to its usual one.
    pub fn put_kind(&mut self, dir: String) -> Option<Ask> {
        let kind = self.upkeep.as_ref()?.kind()?;
        let (s, _) = self.current.as_ref().filter(|_| !self.busy)?;
        let mut s = s.clone();
        s.sort_folders.remove(kind);
        if !dir.is_empty() {
            s.sort_folders.insert(kind.into(), dir);
        }
        self.busy = true;
        Some(Ask::Save(Box::new(s)))
    }

    pub fn keys(&self) -> &'static [Key] {
        self.upkeep.as_ref().map_or(KEYS, Upkeep::keys)
    }

    pub fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        let Some((s, form)) = &mut self.current else {
            return if k.code == KeyCode::Esc { Next::close() } else { Next::Stay };
        };
        if let Some(u) = &mut self.upkeep {
            let next = u.key(k, cx, s);
            if next.is_none() {
                self.upkeep = None;
            }
            return next.unwrap_or(Next::Stay);
        }
        if !form.typing() {
            if self.search.key(k) {
                self.arrange();
                return Next::Stay;
            }
            if k.code == KeyCode::Char('/') {
                self.search.begin();
                return Next::Stay;
            }
        }
        match form.key(k) {
            Pressed::Close => Next::close(),
            Pressed::Changed(_) => self.save().map_or(Next::Stay, Next::Ask),
            Pressed::Go(i) => match &form.fields[i].value {
                _ if let Edit::Open(part) = ALL[i].edit => Upkeep::open(part),
                Value::More(dir) => Next::Choose(Use::Settings, dir.clone()),
                _ => Next::Stay,
            },
            _ => Next::Stay,
        }
    }

    /// Takes over the folder that was gone through to.
    pub fn chosen(&mut self, dir: String) -> Option<Ask> {
        let (_, form) = self.current.as_mut()?;
        let at = form.cursor;
        form.fields[at].value = Value::More(dir);
        self.save()
    }

    pub fn draw(&self, page: &mut Page, cx: &Context) {
        if let (Some(u), Some((s, form))) = (&self.upkeep, &self.current) {
            page.note(BAD, &form.err);
            return u.draw(page, cx, s);
        }
        let typing = self.current.as_ref().is_some_and(|(_, f)| f.typing());
        page.keys(&[("enter", if typing { "save" } else { "change" }), ("/", "find a setting"), ("?", "help"), ("q", "quit")]);
        page.note(BAD, &self.err);
        if let Some(row) = self.search.row(page.inner()) {
            page.row(row);
            page.gap();
        }
        match &self.current {
            Some((_, form)) if form.fields.iter().all(|f| !f.shown) => page.text(format!("No setting matches “{}”.", self.search.query)),
            Some((_, form)) => form.draw(page),
            None if self.err.is_empty() => page.text("Opening…"),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_as_they_are_written() {
        for (v, bits) in [("Mon, Tue", 3), ("friday sun", 16 + 64), ("Every day", 127), ("mon tue wed thu fri sat sun", 127)] {
            assert_eq!(some_days(v).unwrap(), bits, "{v}");
            assert_eq!(some_days(&days(bits)).unwrap(), bits);
        }
        assert!(some_days("").is_err() && some_days("someday").is_err());
    }
}
