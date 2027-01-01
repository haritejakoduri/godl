//! Which videos a channel or playlist has, by asking yt-dlp, and which of
//! them are new. What becomes of those is up to the daemon.

use std::{collections::HashSet, path::Path};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    feed, social,
    store::{
        JobOptions,
        follow::{About, Seen, Video},
        nullable,
    },
    webui,
};

/// A channel has its newest first, and nobody posts more than this between
/// two looks.
const NEWEST: usize = 30;
/// A playlist may have them anywhere.
const PLAYLIST: usize = 2000;

/// What's asked of the daemon about those that are followed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Ask {
    List,
    Add(Box<Add>),
    /// Answers with those that weren't followed yet.
    Import(Box<Import>),
    Change {
        id: String,
        #[serde(flatten)]
        to: Change,
    },
    Remove {
        id: String,
    },
    /// Looks for new videos now: of one, or without an ID of all.
    Check {
        #[serde(default)]
        id: String,
    },
    /// Nothing's looked for or downloaded for a while: of one, or without an
    /// ID of all.
    Pause {
        #[serde(default)]
        id: String,
    },
    /// Goes on from where it was paused, or from now: then what came out
    /// meanwhile is only listed.
    Resume {
        #[serde(default)]
        id: String,
        #[serde(default)]
        from_now: bool,
    },
    /// The user has seen what's new.
    Seen {
        id: String,
    },
    /// Downloads one that's only listed, or without a video's ID all that are
    /// new.
    Download {
        id: String,
        #[serde(default)]
        video: String,
    },
    /// Keeps one from being deleted to make room, or no longer.
    Keep {
        id: String,
        video: String,
        on: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Add {
    /// To the channel, the playlist, or a video of the channel's.
    pub link: String,
    /// Without an answer it goes by the settings.
    pub auto: Option<bool>,
    pub format: String,
    pub keep: i64,
    pub tell: bool,
    pub output: String,
    pub options: JobOptions,
    /// Of a feed: only what has such words in its name, and none of those.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub with: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub without: String,
}

/// Channels and playlists that are followed without asking about each.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Import {
    pub all: Vec<Listed>,
    pub format: String,
    pub keep: i64,
    /// Those of them of which only the newest ten are kept.
    pub few: Vec<String>,
    /// Whether each gets a folder of its own, in `output`.
    pub folders: bool,
    pub output: String,
    /// These aren't followed: all their videos are downloaded.
    pub playlists: Vec<Playlist>,
}

/// A playlist of an export, with the IDs of its videos.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Playlist {
    /// Its own ID, if the export has it.
    pub id: String,
    pub name: String,
    pub videos: Vec<String>,
}

/// One of an export: its ID at YouTube, and its name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Listed {
    pub id: String,
    pub name: String,
}

impl Default for Add {
    fn default() -> Self {
        let none = String::new;
        let (options, with, without) = Default::default();
        Self { link: none(), auto: None, format: none(), keep: 0, tell: true, output: none(), options, with, without }
    }
}

/// What isn't there stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Change {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tell: Option<bool>,
    /// Where its videos go. Empty is where downloads go anyway.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Whether they may go to the user's Telegram by themselves.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub without: Option<String>,
}

/// One that's followed, as clients are told of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct View {
    pub id: String,
    pub name: String,
    pub link: String,
    pub playlist: bool,
    /// It's a feed: a podcast, or one of torrents.
    pub rss: bool,
    pub with: String,
    pub without: String,
    /// Whether there's a picture of it.
    pub picture: bool,
    pub auto: bool,
    /// The quality's name, or "" if it's none of the usual ones.
    pub quality: String,
    pub format: String,
    pub keep: i64,
    pub tell: bool,
    /// Whether they may go to the user's Telegram by themselves.
    pub telegram: bool,
    /// The folder its videos go to, or "" for where downloads go anyway.
    pub output: String,
    /// The last time it was looked at, and the next, in Unix time.
    pub checked: i64,
    pub due: i64,
    /// Why that failed, if it did.
    pub error: String,
    /// Since when it's paused, in Unix time, or 0.
    pub paused: i64,
    /// How many videos the user hasn't seen.
    pub new: usize,
    /// Those found since it's followed, newest first.
    pub videos: Vec<VideoView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoView {
    pub id: String,
    pub link: String,
    pub title: String,
    pub duration: f64,
    pub found: i64,
    pub new: bool,
    /// The download, if there's one, or it's still in the list.
    pub job: String,
    pub kept: bool,
}

/// What yt-dlp says of a list, or of a video in one. It writes null for what
/// it doesn't know.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Page {
    #[serde(rename = "_type", deserialize_with = "nullable")]
    kind: String,
    #[serde(deserialize_with = "nullable")]
    id: String,
    #[serde(deserialize_with = "nullable")]
    url: String,
    #[serde(deserialize_with = "nullable")]
    webpage_url: String,
    #[serde(deserialize_with = "nullable")]
    title: String,
    #[serde(deserialize_with = "nullable")]
    ie_key: String,
    #[serde(deserialize_with = "nullable")]
    duration: f64,
    #[serde(deserialize_with = "nullable")]
    live_status: String,
    #[serde(deserialize_with = "nullable")]
    is_live: bool,
    #[serde(deserialize_with = "nullable")]
    availability: String,
    #[serde(deserialize_with = "nullable")]
    channel_id: String,
    #[serde(flatten)]
    by: By,
    #[serde(deserialize_with = "nullable")]
    thumbnails: Vec<Picture>,
    entries: Option<Vec<Option<Page>>>,
}

/// Whose it is.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct By {
    #[serde(deserialize_with = "nullable")]
    pub channel: String,
    #[serde(deserialize_with = "nullable")]
    pub uploader: String,
    #[serde(deserialize_with = "nullable")]
    pub channel_url: String,
    #[serde(deserialize_with = "nullable")]
    pub uploader_url: String,
}

impl By {
    pub fn name(&self) -> &str {
        if self.channel.is_empty() { &self.uploader } else { &self.channel }
    }

    pub fn link(&self) -> &str {
        if self.channel_url.is_empty() { &self.uploader_url } else { &self.channel_url }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Picture {
    #[serde(deserialize_with = "nullable")]
    url: String,
    #[serde(deserialize_with = "nullable")]
    id: String,
    #[serde(deserialize_with = "nullable")]
    width: f64,
    #[serde(deserialize_with = "nullable")]
    height: f64,
}

/// A channel or playlist as it is now.
#[derive(Debug, Default)]
pub struct Listing {
    pub link: String,
    pub name: String,
    pub playlist: bool,
    /// Where its picture is, or "".
    pub picture: String,
    /// In the site's order.
    pub videos: Vec<Video>,
    /// Whether there may be more than these.
    pub more: bool,
    /// Those that can't be watched yet.
    pub later: Vec<String>,
    /// Its feed, if it's known to have one.
    pub feed: String,
}

/// Whether a link says by itself that it's to a channel.
pub fn is_channel(link: &str) -> bool {
    videos_of(link) != link
}

/// Where a channel's videos are. Its own address leads YouTube's to a list
/// of lists: videos, shorts and streams.
fn videos_of(link: &str) -> String {
    let Ok(mut u) = Url::parse(link) else { return link.into() };
    let youtube = on_youtube(&u);
    let parts: Vec<_> = u.path().trim_end_matches('/').split('/').skip(1).map(String::from).collect();
    let named = |n: usize| parts.len() == n || (parts.len() == n + 1 && matches!(parts[n].as_str(), "featured" | "home"));
    let channel = match parts.first().map(String::as_str) {
        Some(p) if p.starts_with('@') && p.len() > 1 => named(1).then_some(1),
        Some("channel" | "c" | "user") => named(2).then_some(2),
        _ => None,
    };
    match channel {
        Some(n) if youtube => {
            u.set_path(&format!("/{}/videos", parts[..n].join("/")));
            u.set_query(None);
            u.set_fragment(None);
            u.into()
        }
        _ => link.into(),
    }
}

pub fn is_playlist(link: &str) -> bool {
    link.contains("list=") || ["/playlist", "/sets/", "/album", "/series/", "/collection"].iter().any(|p| link.contains(p))
}

/// Which list it is that a link means: with a video in it, the video's
/// channel, unless the list is asked for.
fn listed(link: &str, single: bool) -> bool {
    !(single && Url::parse(link).is_ok_and(|u| social::in_list(&u)))
}

async fn ask(exe: &Path, link: &str, args: &[String], extra: &[&str]) -> Result<Page> {
    let mut all: Vec<String> = ["-J", "--flat-playlist", "--no-warnings"].map(String::from).into();
    all.extend(extra.iter().map(|a| a.to_string()));
    all.extend_from_slice(args);
    // Nothing that a site says is an option.
    all.extend(["--".into(), link.into()]);
    serde_json::from_slice(&webui::run_tool(exe, all).await?).context("reading yt-dlp's answer")
}

/// The channel or playlist that `link` is to, or whose video it is to.
/// `args` are the ones a download would have for who's asking.
pub async fn find(exe: &Path, link: &str, single: bool, args: &[String]) -> Result<Listing> {
    // A channel's own page, or a playlist, needs no asking what it is.
    let whole = videos_of(link);
    if whole != link || (is_playlist(link) && listed(link, single)) {
        return list(exe, &whole, args).await;
    }
    let mut extra = vec!["-I", ":2"];
    if !listed(link, single) {
        extra.push("--no-playlist");
    }
    let page = ask(exe, link, args, &extra).await?;
    // Many sites have a list of one, or of a video's parts.
    let several = page.entries.as_ref().is_some_and(|e| e.len() > 1) || (page.entries.is_some() && page.by.link().is_empty());
    if several {
        return list(exe, link, args).await;
    }
    match page.by.link() {
        "" => bail!("that link isn't to a channel or a playlist, and the site doesn't say whose video it is"),
        channel => list(exe, &videos_of(channel), args).await,
    }
}

/// What a channel or playlist has now.
pub async fn list(exe: &Path, link: &str, args: &[String]) -> Result<Listing> {
    list_up_to(exe, link, args, NEWEST).await
}

/// The same after a long while: as much of it as it takes to get to what's
/// `known`.
pub async fn list_back(exe: &Path, link: &str, args: &[String], known: &HashSet<String>) -> Result<Listing> {
    let first = list(exe, link, args).await?;
    let reaches = |l: &Listing| !l.more || l.videos.iter().any(|v| known.contains(&v.id));
    if reaches(&first) || known.is_empty() {
        return Ok(first);
    }
    for most in [10 * NEWEST, PLAYLIST] {
        let more = list_up_to(exe, link, args, most).await?;
        if reaches(&more) {
            return Ok(more);
        }
    }
    // With nothing known in all of that, it's no telling what's new.
    Ok(first)
}

async fn list_up_to(exe: &Path, link: &str, args: &[String], most: usize) -> Result<Listing> {
    let playlist = is_playlist(link);
    let most = if playlist { PLAYLIST } else { most };
    let range = format!(":{most}");
    let extra = ["-I", &range];
    let (mut at, mut page) = (link.to_string(), ask(exe, link, args, &extra).await);
    if page.as_ref().is_err_and(|e| e.to_string().contains("does not have a videos tab")) {
        // One with only streams, say.
        at = link.trim_end_matches("/videos").into();
        page = ask(exe, &at, args, &extra).await;
    }
    let mut page = page?;
    for _ in 0..2 {
        // A list of lists: that of its videos, or else the first.
        let lists: Vec<&Page> = page.entries.iter().flatten().flatten().filter(|e| e.is_list()).collect();
        let all = lists.len() == page.entries.iter().flatten().flatten().count();
        let Some(next) = lists.iter().find(|l| l.address().ends_with("/videos")).or(lists.first()).filter(|_| all) else { break };
        at = next.address().into();
        let within = std::mem::take(&mut page);
        page = ask(exe, &at, args, &extra).await?;
        if page.by.name().is_empty() {
            page.by = within.by;
        }
        if page.thumbnails.is_empty() {
            page.thumbnails = within.thumbnails;
        }
    }
    describe(page, at, playlist, most)
}

fn describe(page: Page, link: String, playlist: bool, most: usize) -> Result<Listing> {
    let Some(entries) = page.entries else { bail!("that link isn't to a channel or a playlist") };
    let listed = entries.len();
    let entries: Vec<Page> = entries.into_iter().flatten().collect();
    let first = entries.iter().find(|e| !e.by.name().is_empty()).map(|e| e.by.name().to_string());
    let title = page.title.trim_end_matches(" - Videos").to_string();
    let name = match page.by.name() {
        by if !playlist && !by.is_empty() => by.to_string(),
        _ if !title.is_empty() => title,
        by if !by.is_empty() => by.to_string(),
        _ => first.unwrap_or_else(|| Url::parse(&link).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default()),
    };
    // Its own if there's a square one, or that of its latest video.
    let square = |t: &&Picture| t.width > 0.0 && t.width == t.height || t.id.contains("avatar");
    let small = |all: &[Picture]| {
        let fits = all.iter().filter(|t| t.width >= 160.0).min_by(|a, b| a.width.total_cmp(&b.width));
        fits.or(all.last()).map(|t| t.url.clone())
    };
    let own: Vec<_> = page.thumbnails.iter().filter(square).collect();
    let own = own.iter().filter(|t| t.width >= 160.0).min_by(|a, b| a.width.total_cmp(&b.width)).or(own.last()).map(|t| t.url.clone());
    let picture = own.or_else(|| entries.iter().find_map(|e| small(&e.thumbnails))).unwrap_or_default();
    let videos = entries.iter().filter(|e| e.is_there()).filter_map(Page::video).collect();
    let later = entries.iter().filter(|e| !e.id.is_empty() && e.is_to_come()).map(|e| e.id.clone()).collect();
    let feed = feed_of(&link, &page.channel_id, &page.by, playlist).unwrap_or_default();
    Ok(Listing { link, name, playlist, picture, videos, more: listed >= most, later, feed })
}

fn on_youtube(u: &Url) -> bool {
    u.host_str().is_some_and(|h| h == "youtube.com" || h.ends_with(".youtube.com"))
}

/// Where YouTube has the feed of what's at `link`.
fn feed_of(link: &str, channel: &str, by: &By, playlist: bool) -> Option<String> {
    let u = Url::parse(link).ok().filter(on_youtube)?;
    if playlist {
        return feed::of_youtube(&u.query_pairs().find(|(n, _)| n == "list")?.1);
    }
    let in_link = |l: &str| l.split("/channel/").nth(1).map(|rest| rest.split('/').next().unwrap_or_default().to_string());
    let found = [Some(channel.to_string()), in_link(by.link()), in_link(link)];
    feed::of_youtube(&found.into_iter().flatten().find(|id| feed::is_channel_id(id))?)
}

/// The page of a channel or playlist of YouTube's, by its ID.
pub fn youtube_page(id: &str) -> Option<String> {
    let safe = feed::of_youtube(id).is_some();
    let link = if feed::is_channel_id(id) {
        format!("https://www.youtube.com/channel/{id}/videos")
    } else {
        format!("https://www.youtube.com/playlist?list={id}")
    };
    safe.then_some(link)
}

/// What a link to YouTube's feed is about.
pub fn of_feed(link: &str) -> Option<String> {
    let u = Url::parse(link).ok().filter(|u| on_youtube(u) && u.path() == "/feeds/videos.xml")?;
    let id = u.query_pairs().find(|(n, _)| n == "channel_id" || n == "playlist_id")?.1.into_owned();
    youtube_page(&id)
}

impl Page {
    fn address(&self) -> &str {
        if self.url.is_empty() { &self.webpage_url } else { &self.url }
    }

    fn is_list(&self) -> bool {
        self.entries.is_some()
            || matches!(self.kind.as_str(), "playlist")
            || matches!(self.ie_key.as_str(), "YoutubeTab" | "YoutubePlaylist")
    }

    /// Whether it can be watched by now, and by anyone. What's still to come
    /// is found once it can.
    fn is_there(&self) -> bool {
        !self.is_to_come()
            && !matches!(self.availability.as_str(), "private" | "premium_only" | "subscriber_only")
            && !matches!(self.title.as_str(), "[Private video]" | "[Deleted video]")
    }

    fn is_to_come(&self) -> bool {
        self.is_live || matches!(self.live_status.as_str(), "is_upcoming" | "is_live" | "post_live")
    }

    fn video(&self) -> Option<Video> {
        let link = self.address();
        if self.is_list() || !(link.starts_with("https://") || link.starts_with("http://")) {
            return None;
        }
        let id = if self.id.is_empty() { link } else { &self.id };
        let key = if self.ie_key.is_empty() { String::new() } else { format!("{} {id}", self.ie_key.to_lowercase()) };
        let about = About { key, ..Default::default() };
        Some(Video { id: id.into(), link: link.into(), title: self.title.clone(), duration: self.duration, about, ..Default::default() })
    }
}

/// Which of a list's videos haven't been seen in it, oldest first.
pub fn unseen(now: Listing, known: &HashSet<String>) -> Vec<Video> {
    // Where only the first are looked at, one that was further down comes
    // up when another is deleted. There's nothing known after it then.
    let last = now.videos.iter().rposition(|v| known.contains(&v.id));
    let new = |i: usize| !now.more || last.is_none_or(|l| i < l);
    let state = |i: usize| if new(i) { Seen::New } else { Seen::Before };
    let all = now.videos.iter().enumerate().filter(|(_, v)| !known.contains(&v.id));
    // What was added to the end of a playlist is newer the further down.
    let first = now.videos.iter().position(|v| known.contains(&v.id)).unwrap_or(usize::MAX);
    let (above, mut found): (Vec<_>, Vec<_>) = all.map(|(i, v)| (i, Video { seen: state(i), ..v.clone() })).partition(|(i, _)| *i < first);
    found.extend(above.into_iter().rev());
    found.into_iter().map(|(_, v)| v).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_is_its_videos() {
        for (link, at) in [
            ("https://www.youtube.com/@kitchen", "https://www.youtube.com/@kitchen/videos"),
            ("https://m.youtube.com/@kitchen/featured?si=x", "https://m.youtube.com/@kitchen/videos"),
            ("https://youtube.com/channel/UC12/", "https://youtube.com/channel/UC12/videos"),
            ("https://www.youtube.com/@kitchen/shorts", "https://www.youtube.com/@kitchen/shorts"),
            ("https://www.youtube.com/watch?v=1", "https://www.youtube.com/watch?v=1"),
            ("https://vimeo.com/@kitchen", "https://vimeo.com/@kitchen"),
        ] {
            assert_eq!(videos_of(link), at);
        }
    }

    #[test]
    fn where_its_feed_is() {
        let id = "UCabcdefghijklmnopqrstuv";
        let by = By { channel_url: format!("https://www.youtube.com/channel/{id}"), ..Default::default() };
        let link = format!("https://www.youtube.com/feeds/videos.xml?channel_id={id}");
        let feed = Some(link.clone());
        assert_eq!(feed_of("https://www.youtube.com/@k/videos", "", &by, false), feed);
        assert_eq!(feed_of("https://www.youtube.com/@k/videos", id, &By::default(), false), feed);
        assert_eq!(feed_of("https://vimeo.com/@k", id, &by, false), None);
        let list = feed_of("https://www.youtube.com/playlist?list=PLabcdefghijkl", id, &by, true).unwrap();
        assert!(list.ends_with("?playlist_id=PLabcdefghijkl"));
        assert_eq!(of_feed(&list).unwrap(), "https://www.youtube.com/playlist?list=PLabcdefghijkl");
        assert_eq!(of_feed(&link).unwrap(), format!("https://www.youtube.com/channel/{id}/videos"));
    }

    fn page(json: &str) -> Page {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn what_a_list_says() {
        let p = page(
            r#"{"_type": "playlist", "title": "Kitchen Diaries - Videos", "channel": "Kitchen Diaries", "thumbnails": [
            {"url": "banner", "width": 1060, "height": 175}, {"url": "small", "width": 88, "height": 88},
            {"url": "face", "width": 900, "height": 900}, {"url": "whole", "id": "avatar_uncropped"}],
            "entries": [
            {"_type": "url", "id": "u", "url": "https://x/u", "title": "Soon", "live_status": "is_upcoming"},
            {"_type": "url", "id": "l", "url": "https://x/l", "title": "Now", "live_status": "is_live"},
            {"_type": "url", "id": "m", "url": "https://x/m", "title": "Members", "availability": "subscriber_only"},
            null, {"_type": "url", "id": "o", "url": "-odd", "title": "Odd"},
            {"_type": "url", "id": "b", "url": "https://x/b", "title": "Bread", "duration": 60.5, "live_status": null},
            {"_type": "url", "id": "a", "url": "https://x/a", "title": null, "live_status": "was_live"}]}"#,
        );
        let l = describe(p, "https://x/@k".into(), false, 30).unwrap();
        assert_eq!((l.name.as_str(), l.picture.as_str(), l.more), ("Kitchen Diaries", "face", false));
        assert_eq!(l.videos.iter().map(|v| (v.id.as_str(), v.duration)).collect::<Vec<_>>(), [("b", 60.5), ("a", 0.0)]);
        assert_eq!(l.later, ["u", "l"]);
        // A playlist is called what it's called, and shown by its latest.
        let p = r#"{"title": "Slow Trains", "uploader": "Someone", "entries": [{"id": "1", "url": "https://x/1", "thumbnails": [{"url": "p"}]}]}"#;
        let l = describe(page(p), "https://x/playlist?list=1".into(), true, 1).unwrap();
        assert_eq!((l.name.as_str(), l.picture.as_str(), l.more), ("Slow Trains", "p", true));
        assert!(describe(page(r#"{"title": "Talk"}"#), "https://x/1".into(), false, 30).is_err());
    }

    #[test]
    fn only_what_came_since_is_new() {
        let list = |ids: &str, more| Listing {
            videos: ids.chars().map(|c| Video { id: c.into(), ..Default::default() }).collect(),
            more,
            ..Default::default()
        };
        let known: HashSet<String> = "cba".chars().map(String::from).collect();
        let new = |ids, more| {
            let found = unseen(list(ids, more), &known);
            found.iter().map(|v| format!("{}{}", v.id, if v.seen == Seen::New { "+" } else { "" })).collect::<String>()
        };
        assert_eq!(new("edcba", true), "d+e+", "the oldest first");
        assert_eq!(new("dbaxy", true), "xyd+", "x and y were only too far down");
        assert_eq!(new("cbax", false), "x+", "a playlist that's added to at its end");
        assert_eq!(new("xyz", true), "z+y+x+", "it has been a while");
        assert_eq!(new("cba", true), "");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn finds_the_channel_of_a_video() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("yt-dlp");
        let script = r#"#!/bin/sh
for link; do :; done
echo "$*" >>"${0%/*}/asked"
case $link in
*/watch*) echo '{"id": "1", "channel": "K", "channel_url": "https://www.youtube.com/channel/UC1"}' ;;
*/UC1/videos) echo 'ERROR: [youtube:tab] UC1: This channel does not have a videos tab' >&2; exit 1 ;;
*/UC1) echo '{"channel": "K", "entries": [{"_type": "url", "ie_key": "YoutubeTab", "url": "https://www.youtube.com/channel/UC1/streams"}]}' ;;
*/streams) echo '{"title": "K - Live", "entries": [{"id": "9", "url": "https://x/9"}]}' ;;
*/clip) echo '{"id": "1"}' ;;
esac
"#;
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let args = ["--cookies".to_string(), "c.txt".into()];
        let l = find(&exe, "https://www.youtube.com/watch?v=1&list=2", true, &args).await.unwrap();
        assert_eq!((l.name.as_str(), l.link.as_str(), l.videos.len()), ("K", "https://www.youtube.com/channel/UC1/streams", 1));
        let asked = std::fs::read_to_string(dir.path().join("asked")).unwrap();
        let first = "-J --flat-playlist --no-warnings -I :2 --no-playlist --cookies c.txt -- https://www.youtube.com/watch?v=1&list=2";
        assert_eq!(asked.lines().next().unwrap(), first);
        assert!(find(&exe, "https://x/clip", false, &[]).await.unwrap_err().to_string().contains("isn't to a channel"));
    }
}
