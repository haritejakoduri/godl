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
mod details;
mod effects;
mod files;
mod form;
mod input;
mod list;
mod model;
mod page;
mod paint;
mod settings;
mod share;
mod sort;
mod words;

#[cfg(test)]
mod tests;

use anyhow::{Context, Result};
use crossterm::{
    event::{DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyEventKind},
    execute,
    terminal::is_raw_mode_enabled,
};
use futures_util::StreamExt;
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
    execute!(std::io::stdout(), EnableBracketedPaste)?;
    drive(&mut terminal, model).await
}

struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = execute!(std::io::stdout(), DisableBracketedPaste);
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
    let mut tasks = JoinSet::new();
    let size = terminal.size()?;
    model.update(Msg::Resize(size.width, size.height));
    while !model.quit {
        // Off once a panic in a task has restored the terminal: drawing
        // would cover up its message.
        if is_raw_mode_enabled()? {
            terminal.draw(|f| model.draw(f))?;
        }
        let msg = tokio::select! {
            e = events.next() => match e.context("the terminal closed")?? {
                Event::Key(k) if k.kind != KeyEventKind::Release => Msg::Key(k),
                Event::Paste(s) => Msg::Paste(s),
                Event::Resize(w, h) => Msg::Resize(w, h),
                _ => continue,
            },
            Some(u) = updates.recv() => match u {
                Update::Jobs(jobs) => Msg::Jobs(jobs),
                Update::Lost(e) => Msg::Lost(e),
            },
            // Ends on a panic, there being no screen left to carry on with.
            Some(done) = tasks.join_next() => done?,
            _ = terminated() => return Ok(()),
        };
        if let Some(effect) = model.update(msg) {
            tasks.spawn(effect.run());
        }
    }
    Ok(())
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
