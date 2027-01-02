//! "godl follow": channels and playlists whose new videos come by themselves.

use anyhow::{Result, bail};
use chrono::{DateTime, Local};
use clap::{Args, Subcommand};

use super::{FormatFlags, help, or_interrupted, out};
use crate::{
    daemon::{
        client,
        protocol::{Cmd, Request},
    },
    follow::{self, Ask, Change, View},
    paths,
    store::JobOptions,
    takeout,
};

#[derive(Subcommand)]
pub enum Action {
    /// Follow a channel or a playlist, by its link or by that of a video of the channel's
    #[command(long_about = help::FOLLOW_ADD)]
    Add(Add),
    /// Follow channels out of an export from Google Takeout
    #[command(long_about = help::FOLLOW_IMPORT)]
    Import(Import),
    /// List who you follow, and how many new videos there are
    List,
    /// Change what's done with the new videos of one
    Set(Set),
    /// Stop following one; its videos stay
    #[command(visible_alias = "rm")]
    Remove { name: String },
    /// Look for new videos now, of one or of all
    Check { name: Option<String> },
    /// Stop looking for new videos for a while and pause what's downloading, of one or of all
    Pause { name: Option<String> },
    /// Go on from where it was paused, for one or for all
    Resume {
        name: Option<String>,
        /// Leave out what came out during the pause
        #[arg(long)]
        from_now: bool,
    },
}

#[derive(Args)]
pub struct Add {
    link: String,
    #[command(flatten)]
    quality: FormatFlags,
    /// Keep only the newest so many; older ones are deleted by themselves
    #[arg(short, long, default_value_t = 0, hide_default_value = true, value_name = "N")]
    keep: i64,
    /// Only list new videos, without downloading them
    #[arg(long)]
    list_only: bool,
    /// Don't tell me when there's a new one
    #[arg(long)]
    quiet: bool,
    /// The folder for its videos (default: your download folder)
    #[arg(short, long, default_value = "", hide_default_value = true)]
    output: String,
    /// Use the cookies of this browser, for what only you can see
    #[arg(long, value_name = "BROWSER", default_value = "", hide_default_value = true)]
    cookies_from_browser: String,
    /// Of a feed: only what has one of these words in its name, e.g. "desktop,server"
    #[arg(long, value_name = "WORDS", default_value = "", hide_default_value = true)]
    with: String,
    /// Of a feed: nothing that has one of these words in its name
    #[arg(long, value_name = "WORDS", default_value = "", hide_default_value = true)]
    without: String,
}

#[derive(Args)]
pub struct Import {
    /// The export's .zip, or .csv files out of it
    #[arg(required = true)]
    files: Vec<std::path::PathBuf>,
    /// Only show what's in it
    #[arg(long)]
    list: bool,
    /// Follow every channel in it
    #[arg(long)]
    all: bool,
    /// Follow this channel or download this playlist, by its name; can be repeated
    #[arg(long, value_name = "NAME")]
    only: Vec<String>,
    #[command(flatten)]
    quality: FormatFlags,
    /// Keep only the newest so many of each channel
    #[arg(short, long, default_value_t = 0, hide_default_value = true, value_name = "N")]
    keep: i64,
    /// The folder that each gets one of its own in (default: your download folder)
    #[arg(short, long, default_value = "", hide_default_value = true)]
    output: String,
}

impl Import {
    async fn run(self) -> Result<()> {
        let found = takeout::from_files(&self.files)?;
        if self.list || (!self.all && self.only.is_empty()) {
            let mut rows: Vec<_> = found.channels.iter().map(|c| vec!["channel".into(), c.name.clone(), String::new()]).collect();
            rows.extend(found.playlists.iter().map(|p| vec!["playlist".into(), p.name.clone(), p.videos.len().to_string()]));
            out::table(&["KIND", "NAME", "VIDEOS"], rows);
            if !self.list {
                println!("Say which with --only <name>, or --all for every channel.");
            }
            return Ok(());
        }
        let named = |name: &str| self.only.iter().any(|o| o.trim().to_lowercase() == name.to_lowercase());
        for o in &self.only {
            let is = |name: &String| name.to_lowercase() == o.trim().to_lowercase();
            if !found.channels.iter().map(|c| &c.name).chain(found.playlists.iter().map(|p| &p.name)).any(is) {
                bail!("there's no {o:?} in it — see --list");
            }
        }
        let base = follow::Import {
            format: self.quality.selector()?,
            keep: self.keep,
            folders: true,
            output: if self.output.is_empty() { String::new() } else { paths::resolve_output(&self.output)? },
            ..Default::default()
        };
        let all: Vec<_> = found.channels.into_iter().filter(|c| self.all || named(&c.name)).collect();
        let (asked, mut new) = (all.len(), 0);
        if asked > 0 {
            new = call(Ask::Import(Box::new(follow::Import { all, ..base.clone() }))).await?.len();
        }
        let mut lists = 0;
        for p in found.playlists.into_iter().filter(|p| named(&p.name)) {
            call(Ask::Import(Box::new(follow::Import { playlists: vec![p], ..base.clone() }))).await?;
            lists += 1;
        }
        if asked > 0 {
            let also = if new < asked { format!(" ({} you follow already)", asked - new) } else { String::new() };
            println!("Following {new} more{also}. godl looks at them one by one, spread over its first round.");
        }
        if lists > 0 {
            println!("Downloading {lists} playlist(s), one video at a time. Track them with \"godl list\".");
        }
        Ok(())
    }
}

#[derive(Args)]
pub struct Set {
    name: String,
    #[command(flatten)]
    quality: FormatFlags,
    /// Keep only the newest so many, or all of them with 0
    #[arg(short, long, value_name = "N")]
    keep: Option<i64>,
    /// Whether to download new videos: yes or no
    #[arg(long, value_name = "YES|NO", value_parser = yes)]
    download: Option<bool>,
    /// Whether to tell me when there's a new one: yes or no
    #[arg(long, value_name = "YES|NO", value_parser = yes)]
    tell: Option<bool>,
    /// Whether they may go to my Telegram by themselves: yes or no
    #[arg(long, value_name = "YES|NO", value_parser = yes)]
    telegram: Option<bool>,
    /// Save its videos in this folder from now on, or with "" where downloads go
    #[arg(short, long)]
    output: Option<String>,
    /// Of a feed: only what has one of these words in its name, or anything with ""
    #[arg(long, value_name = "WORDS")]
    with: Option<String>,
    /// Of a feed: nothing that has one of these words in its name
    #[arg(long, value_name = "WORDS")]
    without: Option<String>,
}

pub(super) fn yes(s: &str) -> Result<bool, String> {
    match s.to_lowercase().as_str() {
        "yes" | "on" | "true" => Ok(true),
        "no" | "off" | "false" => Ok(false),
        _ => Err("yes or no".into()),
    }
}

async fn call(ask: Ask) -> Result<Vec<View>> {
    client::ensure_running().await?;
    let req = Request { follow: Some(ask), ..Request::new(Cmd::Follow) };
    Ok(or_interrupted(client::call(req)).await?.follows)
}

/// The one with that ID, or else that name or a part of it.
fn one<'a>(all: &'a [View], name: &str) -> Result<&'a View> {
    let low = name.to_lowercase();
    let is = |f: &&View| f.id == name || f.link == name || f.name.to_lowercase() == low;
    if let Some(f) = all.iter().find(is) {
        return Ok(f);
    }
    let mut some = all.iter().filter(|f| f.name.to_lowercase().contains(&low));
    match (some.next(), some.next()) {
        (Some(f), None) => Ok(f),
        (None, _) => bail!("you don't follow {name:?} — see \"godl follow list\""),
        _ => bail!("{name:?} fits more than one — see \"godl follow list\""),
    }
}

/// The ID of the one with that name, or none for all.
async fn id_or_all(name: Option<String>) -> Result<String> {
    match name {
        Some(n) => id_of(&n).await,
        None => Ok(String::new()),
    }
}

async fn id_of(name: &str) -> Result<String> {
    Ok(one(&call(Ask::List).await?, name)?.id.clone())
}

fn found(f: &View) -> String {
    let what = match (f.new, f.error.as_str()) {
        _ if f.paused > 0 => "paused".into(),
        (_, e) if !e.is_empty() => format!("couldn't look: {e}"),
        (0, _) => "nothing new".into(),
        (1, _) => "1 new video".into(),
        (n, _) => format!("{n} new videos"),
    };
    format!("{}: {what}", f.name)
}

fn row(f: &View) -> Vec<String> {
    let quality = if f.quality.is_empty() { &f.format } else { &f.quality };
    let when = |at: i64| DateTime::from_timestamp(at, 0).map(|t| t.with_timezone(&Local).format("%d %b %H:%M").to_string());
    let at = match f.paused {
        0 => when(f.checked).filter(|_| f.checked > 0),
        since => when(since).map(|t| format!("paused since {t}")),
    };
    vec![
        f.id.clone(),
        f.name.clone(),
        if f.error.is_empty() { f.new.to_string() } else { format!("couldn't look: {}", f.error) },
        if f.auto { quality.clone() } else { "only listed".into() },
        if f.keep > 0 { format!("last {}", f.keep) } else { "all".into() },
        at.unwrap_or_else(|| "not yet".into()),
    ]
}

impl Action {
    pub async fn run(self) -> Result<()> {
        match self {
            Self::Add(a) => {
                let output = if a.output.is_empty() { a.output } else { paths::resolve_output(&a.output)? };
                let options = JobOptions { cookies_from_browser: a.cookies_from_browser, ..Default::default() };
                let (format, auto, tell) = (a.quality.selector()?, a.list_only.then_some(false), !a.quiet);
                let add = follow::Add { link: a.link, auto, format, keep: a.keep, tell, output, options, with: a.with, without: a.without };
                for f in call(Ask::Add(Box::new(add))).await? {
                    println!("Following {}. godl looks for new videos by itself; those from before are left alone.", f.name);
                }
            }
            Self::Import(i) => i.run().await?,
            Self::List => {
                let all = call(Ask::List).await?;
                if all.is_empty() {
                    println!("You don't follow anyone yet. Try \"godl follow add <link>\".");
                    return Ok(());
                }
                out::table(&["ID", "NAME", "NEW", "QUALITY", "KEEPS", "LOOKED"], all.iter().map(row).collect());
            }
            Self::Set(s) => {
                let some = !(s.quality.preset.is_empty() && s.quality.format.is_empty());
                let format = if some { Some(s.quality.selector()?) } else { None };
                let output = s.output.map(|o| paths::resolve_output(&o)).transpose()?;
                let to = Change {
                    auto: s.download,
                    format,
                    keep: s.keep,
                    tell: s.tell,
                    output,
                    telegram: s.telegram,
                    with: s.with,
                    without: s.without,
                };
                if to == Change::default() {
                    bail!("say what to change, such as -p 720p or --keep 10");
                }
                let changed = call(Ask::Change { id: id_of(&s.name).await?, to }).await?;
                out::table(&["ID", "NAME", "NEW", "QUALITY", "KEEPS", "LOOKED"], changed.iter().map(row).collect());
            }
            Self::Remove { name } => {
                for f in call(Ask::Remove { id: id_of(&name).await? }).await? {
                    println!("You don't follow {} any more (its videos are kept)", f.name);
                }
            }
            Self::Check { name } => {
                let all = call(Ask::Check { id: id_or_all(name).await? }).await?;
                if all.is_empty() {
                    println!("You don't follow anyone yet. Try \"godl follow add <link>\".");
                }
                all.iter().for_each(|f| println!("{}", found(f)));
            }
            Self::Pause { name } => {
                let some = call(Ask::Pause { id: id_or_all(name).await? }).await?;
                if some.is_empty() {
                    println!("There's nothing to pause.");
                }
                some.iter().for_each(|f| println!("Paused {}, until you say \"godl follow resume\"", f.name));
            }
            Self::Resume { name, from_now } => {
                let some = call(Ask::Resume { id: id_or_all(name).await?, from_now }).await?;
                if some.is_empty() {
                    println!("Nothing was paused.");
                }
                let from = if from_now { "now" } else { "where it was paused" };
                some.iter().for_each(|f| println!("{} goes on from {from}", f.name));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn found_by_its_name_or_a_part_of_it() {
        let f = |id: &str, name: &str| View { id: id.into(), name: name.into(), ..Default::default() };
        let all = [f("a1", "Kitchen Diaries"), f("b2", "Slow Trains"), f("c3", "Slow")];
        let is = |name| one(&all, name).map(|f| f.id.clone()).map_err(|e| e.to_string());
        assert_eq!((is("kitchen").unwrap(), is("slow").unwrap(), is("b2").unwrap()), ("a1".into(), "c3".into(), "b2".into()));
        assert!(is("low").unwrap_err().contains("more than one") && is("x").unwrap_err().contains("don't follow"));
        assert_eq!(found(&View { new: 2, ..f("a", "K") }), "K: 2 new videos");
    }
}
