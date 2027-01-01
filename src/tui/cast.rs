//! Playing on a TV: which one, and then the buttons for what's on it.

use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent};
use serde_json::{Value, json};

use super::{
    effects::{Effect, Web},
    list::fact,
    model::{Context, Model, Next, Over, plain},
    page::{Bar, Cell, Key, Page, Row, bold, dim, dot, moved, soft},
    paint::{BAD, PAUSED, WATER},
    sound::clock,
    value::Get,
};
use crate::mpv;

pub const KEYS: &[Key] = &[
    ("space", "Pause, or go on"),
    ("left right", "Back or on by 10 seconds"),
    ("-  +", "Quieter or louder"),
    ("b", "Bring it back to this computer"),
    ("x", "Stop it"),
    ("esc", "Back; it goes on playing"),
];

/// How often it's asked which ones there are.
const AGAIN: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub struct Cast {
    /// What's to be played, until a TV has it.
    what: Option<(String, String, String)>,
    tvs: Vec<Value>,
    searching: bool,
    cursor: usize,
    /// It's being handed over to this one.
    going: String,
    err: String,
}

impl Cast {
    /// The buttons for what's on already.
    pub fn now() -> Self {
        Self::default()
    }

    pub fn of(job: String, file: String, title: String) -> Self {
        Self { what: Some((job, file, title)), searching: true, ..Default::default() }
    }

    pub fn choosing(&self) -> bool {
        self.what.is_some()
    }

    /// Asks which there are, and again for as long as that's open.
    pub fn look(opened: u64) -> Effect {
        fn ask(opened: u64, after: Duration) -> Effect {
            Web::new("GET", "/api/cast/tvs", Value::Null, move |m, r| {
                let Some(Over::Cast(c)) = m.over.as_mut().filter(|_| opened == m.opened) else { return None };
                match r {
                    Ok(v) => (c.tvs, c.searching) = (v.all("tvs").to_vec(), v.is("searching")),
                    Err(e) => c.err = format!("{e:#}"),
                }
                c.choosing().then(|| ask(opened, AGAIN))
            })
            .after(after)
            .into()
        }
        ask(opened, Duration::ZERO)
    }

    /// Hands it to this one.
    fn play(&mut self, tv: &Value) -> Next {
        let Some((job, file, title)) = self.what.clone() else { return Next::Stay };
        (self.going, self.err) = (tv.text("name"), String::new());
        let (id, req) = (tv.text("id"), json!({ "kind": "job", "job": job, "file": file }));
        fn failed(m: &mut Model, e: &anyhow::Error) {
            if let Some(Over::Cast(c)) = &mut m.over {
                (c.going, c.err) = (String::new(), format!("{e:#}"));
            }
        }
        Next::run(Web::post("/api/play/open", req.clone(), move |m, r| {
            let open = match r {
                Ok(v) => v,
                Err(e) => {
                    failed(m, &e);
                    return None;
                }
            };
            let play = json!({ "req": req, "title": title, "job": job });
            let body = json!({ "tv": id, "session": open["id"], "at": open["at"].as_f64().unwrap_or(0.0), "subs": null, "title": title, "play": play });
            Some(Web::post("/api/cast", body, |m, r| {
                match r {
                    // It's told by itself what's on, and that may take a moment.
                    Ok(v) => {
                        m.also.cast = v["cast"].clone();
                        if let Some(Over::Cast(c)) = &mut m.over {
                            *c = Self::now();
                        }
                    }
                    Err(e) => failed(m, &e),
                }
                None
            }))
        }))
    }

    fn choose(&mut self, k: KeyEvent) -> Next {
        match plain(k) {
            KeyCode::Esc => return Next::Leave(String::new(), None),
            _ if !self.going.is_empty() => {}
            KeyCode::Enter if self.cursor == 0 => {
                let Some((job, file, _)) = self.what.clone() else { return Next::Stay };
                return Next::Leave("Starting the player…".into(), Some(Effect::Film { view: None, job, file }));
            }
            KeyCode::Enter => {
                if let Some(tv) = self.tvs.get(self.cursor - 1).cloned() {
                    return self.play(&tv);
                }
            }
            code => self.cursor = moved(code, self.cursor, self.tvs.len() + 1, 10).unwrap_or(self.cursor),
        }
        Next::Stay
    }

    pub fn key(&mut self, k: KeyEvent, cx: &Context) -> Next {
        if self.choosing() {
            return self.choose(k);
        }
        let on = &cx.also.cast;
        let order = |what: &str, to: Value| {
            let mut body = json!({ "do": what });
            if !to.is_null() {
                body["to"] = to;
            }
            Next::run(Web::post("/api/cast/do", body, |m, r| {
                match r {
                    Ok(v) => m.also.cast = v["cast"].clone(),
                    Err(e) => m.fail(&e),
                }
                None
            }))
        };
        let (at, volume) = (on.number("at"), on.number("volume"));
        match plain(k) {
            KeyCode::Esc => return Next::Leave(String::new(), None),
            _ if on.is_null() => {}
            KeyCode::Char(' ') => return order(if on["phase"] == "paused" { "play" } else { "pause" }, Value::Null),
            KeyCode::Left => return order("seek", json!((at - 10.0).max(0.0))),
            KeyCode::Right if on.number("length") > 0.0 => return order("seek", json!((at + 10.0).min(on.number("length")))),
            KeyCode::Char('-') => return order("volume", json!((volume - 0.05).max(0.0))),
            KeyCode::Char('+' | '=') => return order("volume", json!((volume + 0.05).min(1.0))),
            KeyCode::Char(c @ ('x' | 'b')) => {
                let req = on["play"]["req"].clone();
                let stop = Web::new("DELETE", "/api/cast", Value::Null, move |m, r| {
                    if let Err(e) = r {
                        m.fail(&e);
                        return None;
                    }
                    m.also.cast = Value::Null;
                    (c == 'b' && req["kind"] == "job").then(|| Effect::Film { view: None, job: req.text("job"), file: req.text("file") })
                });
                return Next::Leave(if c == 'b' { "Bringing it back…" } else { "Stopped" }.into(), Some(stop.into()));
            }
            _ => {}
        }
        Next::Stay
    }

    pub fn draw(&self, page: &mut Page, cx: &Context) {
        if let Some((_, _, title)) = &self.what {
            return self.draw_choice(page, title, &cx.also.cast);
        }
        let on = &cx.also.cast;
        if on.is_null() {
            page.title("On a TV", "");
            page.keys(&[("esc", "back")]);
            return page.text("Nothing is on a TV now. Choose a film under Watch, and press C.");
        }
        let (at, long) = (on.number("at"), on.number("length"));
        let phase = on.text("phase");
        let says = match &phase[..] {
            "loading" => "getting it ready…",
            "paused" => "paused",
            "over" => "it’s over",
            "failed" => "it didn’t play",
            _ => "playing",
        };
        page.title(format!("On {}", on["tv"].text("name")), says);
        page.keys(&[
            ("space", if phase == "paused" { "go on" } else { "pause" }),
            ("left right", "10 s"),
            ("- +", "volume"),
            ("b", "bring it back"),
            ("x", "stop"),
            ("esc", "back, it plays on"),
        ]);
        page.note(BAD, &on.text("error"));
        page.text(bold(on.text("title")));
        page.gap();
        if long > 0.0 {
            let (end, wide) = (page.inner(), page.inner().saturating_sub(18));
            let cells = vec![Cell::from(0, soft(clock(at))), Cell::to(end, soft(clock(long)))];
            let bar = Bar::to(at / long).color(if phase == "paused" { PAUSED } else { WATER });
            page.row(Row { bar: Some((bar, 9, wide)), cells, ..Default::default() });
            page.gap();
        }
        if let Some(v) = on["volume"].as_f64() {
            page.row(Row {
                left: vec![dim("Volume")],
                cells: vec![Cell::from(31, soft(format!("{:.0}%", v * 100.0)))],
                bar: Some((Bar::to(v), 9, 20)),
                ..Default::default()
            });
        }
        page.aside(
            "Good to know",
            vec![fact("on", on["tv"].text("name")), soft("It goes on when you leave this screen, or quit the terminal.").into()],
        );
    }

    fn draw_choice(&self, page: &mut Page, title: &str, on: &Value) {
        page.popup(format!("Play “{title}” on"), "");
        page.keys(&[("enter", "play there"), ("esc", "back")]);
        page.note(BAD, &self.err);
        if !self.going.is_empty() {
            return page.text(format!("Handing it to {}…", self.going));
        }
        page.row(Row {
            left: vec!["This computer".into()],
            right: vec![soft(mpv::name().unwrap_or("no player"))],
            here: self.cursor == 0,
            ..Default::default()
        });
        let busy = on["tv"].text("id");
        for (i, tv) in self.tvs.iter().enumerate() {
            let now = !busy.is_empty() && tv.text("id") == busy;
            let says = if now {
                "playing now"
            } else if tv.is("sound_only") {
                "plays sound"
            } else {
                "ready"
            };
            let mark = if now { vec![tv.text("name").into(), "  ".into(), dot()] } else { vec![tv.text("name").into()] };
            page.row(Row { left: mark, right: vec![soft(says)], here: self.cursor == i + 1, ..Default::default() });
        }
        page.gap();
        page.text(dim(match (self.searching, self.tvs.is_empty()) {
            (true, _) => "Looking for others…",
            (_, true) => "No TV found yet. Turn it on, and join both to the same Wi-Fi.",
            _ => "Not here? Turn it on, and join both to the same Wi-Fi.",
        }));
    }
}
