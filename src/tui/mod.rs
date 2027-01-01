//! The full-screen dashboard, "godl status".
//!
//! [`model::Model`] holds everything on screen and changes only in
//! `update`, which hands back whatever has to happen off screen as an
//! [`effects::Effect`]. Those run as tasks and answer with another
//! message, so nothing slow ever holds up a key press.

// One message or overlay exists at a time; boxing them would save nothing.
#![allow(clippy::large_enum_variant)]

mod add;
mod anim;
mod browse;
mod cast;
mod details;
mod devices;
mod effects;
mod files;
mod find;
mod folders;
mod following;
mod form;
mod input;
mod kept;
mod list;
mod model;
mod page;
mod paint;
mod pop;
mod settings;
mod share;
mod sort;
mod sound;
mod times;
mod tv;
mod upkeep;
mod value;
mod watch;
mod words;

#[cfg(test)]
mod tests;

use std::{io, time::Duration};

use anyhow::{Context, Result};
use crossterm::{
    event::{DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyCode, KeyEventKind},
    execute,
    terminal::is_raw_mode_enabled,
};
use futures_util::{Stream, StreamExt};
use ratatui::DefaultTerminal;
use tokio::task::JoinSet;

use self::model::{Model, Msg};
use crate::{
    connections::Book,
    daemon::client::{self, Update},
};

/// Shows the dashboard until the user quits.
pub async fn run() -> Result<()> {
    client::ensure_running().await?;
    let model = Model::new(Book::open()?);
    // Also restores the terminal on a panic, before the message prints.
    let mut terminal = ratatui::try_init().context("setting up the terminal")?;
    let _restore = Restore;
    // On Windows it's told by how fast it comes, see `gather`.
    if cfg!(not(windows)) {
        execute!(io::stdout(), EnableBracketedPaste)?;
    }
    drive(&mut terminal, model).await
}

struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableBracketedPaste);
        // Not after a panic, which did: leaving the alternate screen
        // twice moves the cursor back over the message.
        if is_raw_mode_enabled().unwrap_or(true) {
            ratatui::restore();
        }
    }
}

async fn drive(terminal: &mut DefaultTerminal, mut model: Model) -> Result<()> {
    let mut events = EventStream::new();
    let mut updates = client::subscribe();
    let mut sounds = sound::listen();
    let mut tasks = JoinSet::new();
    let size = terminal.size()?;
    model.update(Msg::Resize(size.width, size.height));
    while !model.quit {
        // Off once a panic in a task has restored the terminal: drawing
        // would cover up its message.
        if is_raw_mode_enabled()? {
            terminal.draw(|f| model.draw(f))?;
        }
        let msgs = tokio::select! {
            e = events.next() => match read(e.context("the terminal closed")??) {
                Some(msg @ Msg::Key(_)) if cfg!(windows) => gather(msg, &mut events).await,
                msg => msg.into_iter().collect(),
            },
            Some(u) = updates.recv() => match u {
                Update::Jobs(jobs, also) => vec![Msg::Also(Box::new(also)), Msg::Jobs(jobs)],
                Update::Lost(e) => vec![Msg::Lost(e)],
            },
            Some(now) = sounds.recv() => vec![Msg::Sound(now)],
            // Ends on a panic, there being no screen left to carry on with.
            Some(done) = tasks.join_next() => vec![done?],
            _ = terminated() => break,
        };
        for effect in msgs.into_iter().filter_map(|msg| model.update(msg)) {
            for effect in effect.each() {
                tasks.spawn(effect.run());
            }
        }
    }
    // The song ends with what shows that there's one.
    sound::stop();
    Ok(())
}

fn read(e: Event) -> Option<Msg> {
    match e {
        Event::Key(k) if k.kind != KeyEventKind::Release => Some(Msg::Key(k)),
        Event::Paste(s) => Some(Msg::Paste(s)),
        Event::Resize(w, h) => Some(Msg::Resize(w, h)),
        _ => None,
    }
}

/// Nobody presses the next key as soon as this.
const TYPED: Duration = Duration::from_millis(10);

/// Windows doesn't say that something is pasted. It types it, faster than
/// anyone could, and a link would then pause everything with its "p" and go
/// on from there. So what comes all at once with a link in it was pasted.
async fn gather(first: Msg, events: &mut (impl Stream<Item = io::Result<Event>> + Unpin)) -> Vec<Msg> {
    let mut all = vec![first];
    while let Ok(Some(Ok(e))) = tokio::time::timeout(TYPED, events.next()).await {
        all.extend(read(e));
    }
    let letter = |msg: &Msg| match msg {
        Msg::Key(k) => match k.code {
            KeyCode::Char(c) => Some(c),
            KeyCode::Enter => Some('\n'),
            KeyCode::Tab => Some('\t'),
            _ => None,
        },
        _ => None,
    };
    match all.iter().map(letter).collect::<Option<String>>() {
        Some(text) if text.contains("://") || text.contains("magnet:") => vec![Msg::Paste(text)],
        _ => all,
    }
}

/// Resolves when the process is asked to end, so that it does so with
/// the terminal restored.
async fn terminated() {
    #[cfg(unix)]
    if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        s.recv().await;
        return;
    }
    std::future::pending().await
}
