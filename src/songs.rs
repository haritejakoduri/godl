//! An album's or a playlist's songs: what's in it, the folder they're kept
//! in, and the playlist file that has them in their order.

use std::{
    collections::HashSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{kinds, paths, store::nullable};

/// What YouTube Music's albums begin with, among its playlists.
pub const ALBUM: &str = "OLAK5uy_";

/// A list as "yt-dlp -J --flat-playlist" has it, which writes null for what
/// it doesn't know.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Page {
    #[serde(deserialize_with = "nullable")]
    id: String,
    #[serde(deserialize_with = "nullable")]
    title: String,
    #[serde(deserialize_with = "nullable")]
    artist: String,
    #[serde(deserialize_with = "nullable")]
    channel: String,
    #[serde(deserialize_with = "nullable")]
    uploader: String,
    #[serde(deserialize_with = "nullable")]
    extractor_key: String,
    #[serde(deserialize_with = "nullable")]
    pub entries: Vec<Option<Entry>>,
}

/// One of its songs. This is also what's kept of it with the download.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    #[serde(deserialize_with = "nullable")]
    pub id: String,
    #[serde(deserialize_with = "nullable")]
    pub title: String,
    #[serde(deserialize_with = "nullable")]
    pub url: String,
    #[serde(deserialize_with = "nullable")]
    pub duration: f64,
    #[serde(deserialize_with = "nullable")]
    pub artist: String,
    #[serde(deserialize_with = "nullable", skip_serializing)]
    channel: String,
    #[serde(deserialize_with = "nullable", skip_serializing)]
    uploader: String,
}

/// A song as yt-dlp knows it once it's here.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Known {
    #[serde(deserialize_with = "nullable")]
    pub id: String,
    #[serde(deserialize_with = "nullable")]
    title: String,
    #[serde(deserialize_with = "nullable")]
    track: String,
    #[serde(deserialize_with = "nullable")]
    artist: String,
    #[serde(deserialize_with = "nullable")]
    pub album: String,
    #[serde(deserialize_with = "nullable")]
    pub duration: f64,
    #[serde(deserialize_with = "nullable")]
    uploader: String,
    #[serde(deserialize_with = "nullable")]
    channel: String,
    /// What's written into the file, where that's something else.
    #[serde(deserialize_with = "nullable")]
    meta_title: String,
    #[serde(deserialize_with = "nullable")]
    meta_artist: String,
}

/// What of it is asked for, as yt-dlp's templates have it.
pub const KNOWN: &str = "%(info.{id,title,track,artist,album,duration,uploader,channel,meta_title,meta_artist})j";

fn first<'a>(all: &[&'a str]) -> &'a str {
    all.iter().map(|s| s.trim()).find(|s| !s.is_empty()).unwrap_or_default()
}

/// YouTube's own channels of artists are called so.
fn artist(channel: &str) -> &str {
    channel.trim().trim_end_matches(" - Topic").trim()
}

impl Known {
    pub fn title(&self) -> &str {
        first(&[&self.meta_title, &self.track, &self.title])
    }

    pub fn artist(&self) -> &str {
        first(&[&self.meta_artist, &self.artist, artist(&self.uploader), artist(&self.channel)])
    }
}

impl Entry {
    /// One that only its link is known of.
    pub fn of(link: &str, id: String) -> Self {
        Self { id, url: link.into(), ..Self::default() }
    }

    fn artist(&self) -> &str {
        first(&[&self.artist, artist(&self.uploader), artist(&self.channel)])
    }

    /// What's shown of one that isn't here: sites have no name for those
    /// that are gone.
    pub fn called(&self) -> &str {
        if self.title.starts_with('[') && self.title.ends_with(" video]") { "" } else { &self.title }
    }
}

/// What a list is called, and whether it's an album.
#[derive(Debug, PartialEq)]
pub struct Called {
    pub name: String,
    pub album: bool,
}

impl Page {
    /// `None` if it isn't a list after all. `known` is what it was called
    /// before anyone asked its site.
    pub fn called(&self, link: &str, known: &str) -> Option<Called> {
        if self.entries.is_empty() {
            return None;
        }
        let album = self.id.starts_with(ALBUM) || list_id(link).starts_with(ALBUM) || self.extractor_key == "BandcampAlbum";
        let title = first(&[&self.title, known, &self.id, "Playlist"]);
        if !album {
            return Some(Called { name: title.into(), album });
        }
        let title = ["Album - ", "Single - ", "EP - "].iter().find_map(|p| title.strip_prefix(p)).unwrap_or(title);
        Some(Called { name: self.by().map_or(title.into(), |by| format!("{by} - {title}")), album })
    }

    /// Whose album it is, if that's one and the same for all of it.
    fn by(&self) -> Option<&str> {
        let own = first(&[&self.artist, artist(&self.uploader), artist(&self.channel)]);
        let some = |who: &str| !["", "youtube", "youtube music", "various artists"].contains(&&who.to_lowercase()[..]);
        if some(own) {
            return Some(own);
        }
        let mut all = self.entries.iter().flatten().map(Entry::artist);
        let who = all.next().filter(|w| some(w))?;
        all.all(|w| w == who).then_some(who)
    }

    /// Its songs in their order, with a blank for one there's nothing of.
    pub fn songs(self) -> Vec<Entry> {
        let own = |e: Option<Entry>| {
            let mut e = e.unwrap_or_default();
            // Any other channel may be anyone's.
            let topic = [&e.uploader, &e.channel].into_iter().find(|c| c.ends_with(" - Topic")).map(|c| artist(c).to_string());
            if e.artist.is_empty() {
                e.artist = topic.unwrap_or_default();
            }
            e
        };
        self.entries.into_iter().map(own).collect()
    }
}

/// The ID of a playlist, or "".
fn list_id(link: &str) -> String {
    let id = Url::parse(link).ok().and_then(|u| u.query_pairs().find(|(n, _)| n == "list").map(|(_, id)| id.into_owned()));
    id.unwrap_or_default()
}

/// What a list goes by, whichever link it's from.
pub fn key(link: &str) -> String {
    Some(list_id(link)).filter(|id| !id.is_empty()).unwrap_or_else(|| link.trim_end_matches('/').into())
}

/// A name that a folder can have on every system: one may be moved from
/// here to there, or be on a drive they share.
pub fn safe(name: &str) -> String {
    let plain = |c: char| match c {
        '/' => '⧸',
        c if c.is_control() => ' ',
        c => c,
    };
    let name = name.chars().map(plain).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    let name = paths::with_look_alikes(&name);
    // Counted in bytes: in many scripts a letter has three.
    let name = name[..name.floor_char_boundary(150)].trim_matches([' ', '.']);
    let stem = name.split('.').next().unwrap_or_default().trim().to_uppercase();
    let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    match name {
        "" => "Playlist".into(),
        // Windows keeps those for itself.
        n if ["CON", "PRN", "AUX", "NUL"].contains(&&stem[..]) || numbered("COM") || numbered("LPT") => format!("_{n}"),
        n => n.into(),
    }
}

/// How yt-dlp is to name a file, less what comes after the title: a song of
/// an album begins with its number.
pub fn number(digits: i64) -> String {
    if digits > 0 { format!("%(playlist_index)0{digits}d ") } else { String::new() }
}

/// The ID that's in a file's name, if it's one that godl gave it.
pub fn id_of(name: &str) -> Option<&str> {
    name.rsplit_once('.')?.0.strip_suffix(']')?.rsplit_once('[').map(|(_, id)| id)
}

/// The song with this ID among those files.
pub fn with_id<'a>(names: &'a [String], id: &str) -> Option<&'a String> {
    names.iter().find(|n| !id.is_empty() && kinds::is_sound(n) && id_of(n) == Some(id))
}

/// The names of the files in a folder.
pub fn names_in(dir: &Path) -> Vec<String> {
    let all = fs::read_dir(dir).into_iter().flatten().flatten();
    all.filter_map(|e| e.file_name().into_string().ok()).filter(|n| !n.starts_with('.')).collect()
}

/// A song's lyrics with their times, which music apps look for beside it.
pub fn lyrics_of(song: &Path) -> PathBuf {
    song.with_extension("lrc")
}

// The playlist file.

/// Tells one that godl wrote from the user's own.
const OURS: &str = "# Made by godl";

/// One song in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    /// From the folder it's in, with slashes.
    pub path: String,
    /// In seconds, 0 if that's not known.
    pub length: i64,
    pub title: String,
}

/// One at a time: several jobs may have songs in a folder.
static WRITING: Mutex<()> = Mutex::new(());

fn read(text: &str) -> Vec<Line> {
    let mut all = vec![];
    let mut next = Line::default();
    for l in text.lines().map(str::trim_end) {
        if let Some(info) = l.strip_prefix("#EXTINF:") {
            let (length, title) = info.split_once(',').unwrap_or((info, ""));
            (next.length, next.title) = (length.parse::<i64>().unwrap_or(0).max(0), title.into());
        } else if !l.is_empty() && !l.starts_with('#') {
            next.path = l.strip_prefix("./").unwrap_or(l).into();
            all.push(std::mem::take(&mut next));
        }
    }
    all
}

fn written(name: &str, all: &[Line]) -> String {
    let plain = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = format!("#EXTM3U\n{OURS}\n#PLAYLIST:{}\n", plain(name));
    for l in all {
        let length = if l.length > 0 { l.length } else { -1 };
        // One that begins so would be a remark.
        let dot = if l.path.starts_with('#') { "./" } else { "" };
        text += &format!("#EXTINF:{length},{}\n{dot}{}\n", plain(&l.title), l.path);
    }
    text
}

/// The file, if it's there and godl's.
fn ours(file: &Path) -> Option<String> {
    fs::read_to_string(file).ok().filter(|t| t.lines().take(3).any(|l| l == OURS))
}

fn save(file: &Path, text: &str) -> Result<()> {
    if fs::read_to_string(file).is_ok_and(|t| t == text) {
        return Ok(());
    }
    let new = file.with_file_name(format!(".{}.new", paths::base_name(&paths::to_string(file))));
    fs::write(&new, text).and_then(|_| fs::rename(&new, file)).with_context(|| format!("writing {}", file.display()))
}

/// Writes these songs into the playlist file of `dir`, in the order they're
/// in if they're `whole`, or after those that are there. Of what's there
/// already, songs that are gone are left out.
pub fn list(dir: &Path, file: &str, name: &str, songs: Vec<Line>, whole: bool) -> Result<()> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(file);
    if songs.is_empty() || (path.exists() && ours(&path).is_none()) {
        return Ok(());
    }
    let before = ours(&path).map(|t| read(&t)).unwrap_or_default();
    let (mut all, more) = if whole { (songs, before) } else { (before, songs) };
    let mut had: HashSet<String> = HashSet::new();
    if !whole {
        // One that's here again may be called otherwise by now.
        all.retain(|l| !more.iter().any(|m| m.path == l.path));
    }
    all.extend(more);
    all.retain(|l| dir.join(&l.path).is_file() && had.insert(l.path.clone()));
    if all.is_empty() {
        return Ok(());
    }
    save(&path, &written(name, &all))
}

/// What the playlist file is called that's in it.
fn name_in(text: &str) -> &str {
    text.lines().find_map(|l| l.strip_prefix("#PLAYLIST:")).unwrap_or_default()
}

/// A song has another name.
pub fn renamed(dir: &Path, file: &str, old: &str, new: &str) -> Result<()> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(file);
    let Some(text) = ours(&path) else { return Ok(()) };
    let mut all = read(&text);
    all.iter_mut().filter(|l| l.path == old).for_each(|l| l.path = new.into());
    save(&path, &written(name_in(&text), &all))
}

/// The playlist itself has another name.
pub fn call(dir: &Path, file: &str, new: &str, name: &str) -> Result<()> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(text) = ours(&dir.join(file)).filter(|_| !dir.join(new).exists()) else { return Ok(()) };
    save(&dir.join(new), &written(name, &read(&text)))?;
    Ok(fs::remove_file(dir.join(file))?)
}

/// Songs were deleted from `dir`. Without any the playlist file goes too, and
/// so does the folder if it's `own` and nothing else is in it.
pub fn tidy(dir: &Path, file: &str, own: bool) {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(file);
    if let Some(text) = ours(&path) {
        let mut all = read(&text);
        all.retain(|l| dir.join(&l.path).is_file());
        // Those elsewhere aren't what keeps it.
        if all.iter().any(|l| !l.path.contains('/')) {
            let _ = save(&path, &written(name_in(&text), &all));
        } else {
            let _ = fs::remove_file(&path);
        }
    }
    if own {
        // Which it only is where it's empty.
        if let Err(e) = fs::remove_dir(dir)
            && !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty)
        {
            crate::log!("removing {}: {e}", dir.display());
        }
    }
}

/// Where `to` is from `dir`, if it's below `top`, which `dir` is in too.
pub fn from_here(dir: &Path, to: &Path, top: &Path) -> Option<String> {
    let slashed = |p: &Path| p.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
    if let Ok(rel) = to.strip_prefix(dir) {
        return Some(slashed(rel));
    }
    let up = dir.strip_prefix(top).ok()?.components().count();
    Some("../".repeat(up) + &slashed(to.strip_prefix(top).ok()?))
}

/// What to show of a file that nothing more is known of.
pub fn plain_title(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let end = id_of(name).map_or(stem.len(), |id| stem.len() - id.len() - 2);
    stem[..end].trim().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(json: serde_json::Value) -> Page {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn what_a_list_is_called() {
        let songs = |who: [&str; 2]| serde_json::json!([{ "id": "a", "uploader": who[0] }, { "id": "b", "channel": who[1] }]);
        let album = |more: serde_json::Value, who| {
            let mut v = serde_json::json!({ "id": "OLAK5uy_x", "title": "Album - After Hours", "entries": songs(who) });
            v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            page(v).called("https://music.youtube.com/playlist?list=OLAK5uy_x", "").unwrap()
        };
        let none = serde_json::json!({ "channel": null });
        assert_eq!(album(none.clone(), ["Anu - Topic", "Anu"]), Called { name: "Anu - After Hours".into(), album: true });
        assert_eq!(album(none.clone(), ["Anu", "Bo"]).name, "After Hours", "by several");
        assert_eq!(album(none, ["", ""]).name, "After Hours", "nobody knows");
        assert_eq!(album(serde_json::json!({ "uploader": "Anu - Topic" }), ["Anu", "Bo"]).name, "Anu - After Hours");
        assert_eq!(album(serde_json::json!({ "uploader": "Various Artists" }), ["Anu", "Bo"]).name, "After Hours");

        let p = page(serde_json::json!({ "id": "PLx", "title": "Album - ish", "channel": "Me", "entries": songs(["Anu", "Anu"]) }));
        let link = "https://www.youtube.com/playlist?list=PLx";
        assert_eq!(p.called(link, ""), Some(Called { name: "Album - ish".into(), album: false }), "a playlist is nobody's");
        let p = page(serde_json::json!({ "id": "PLx", "title": null, "entries": [null, { "id": "a" }] }));
        assert_eq!(p.called(link, "As I knew it").unwrap().name, "As I knew it");
        assert_eq!(p.songs().len(), 2, "its numbers stay right");
        assert!(page(serde_json::json!({ "id": "one", "title": "Song" })).called(link, "").is_none());
    }

    #[test]
    fn names_for_every_system() {
        for (name, want) in [
            ("AC/DC: Who? *Live*", "AC⧸DC： Who？ ＊Live＊"),
            ("../../etc", "⧸..⧸etc"),
            ("..", "Playlist"),
            (" a\n b\t", "a b"),
            ("C:\\x", "C：⧹x"),
            ("con", "_con"),
            ("Lpt1.x", "_Lpt1.x"),
            ("Concert", "Concert"),
            ("mix...", "mix"),
        ] {
            assert_eq!(safe(name), want, "{name}");
            assert_eq!(Path::new(&safe(name)).components().count(), 1);
        }
        let long = safe(&"மழை ".repeat(100));
        assert!(long.len() <= 150 && long.starts_with("மழை") && !long.ends_with(' '), "{long}");
    }

    #[test]
    fn a_list_has_one_key() {
        let of = |id: &str| format!("https://{id}?list=PL1&si=x");
        assert_eq!(key(&of("www.youtube.com/playlist")), key(&of("music.youtube.com/playlist")));
        assert_eq!(key("https://x.bandcamp.com/album/a/"), "https://x.bandcamp.com/album/a");
    }

    #[test]
    fn the_playlist_file() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("Mix");
        fs::create_dir(&dir).unwrap();
        let song = |path: &str, length, title: &str| Line { path: path.into(), length, title: title.into() };
        for f in ["#1 [a].opus", "Two [b].opus", "Three [c].m4a"] {
            fs::write(dir.join(f), "x").unwrap();
        }
        let get = || fs::read_to_string(dir.join("Mix.m3u8")).unwrap();
        let songs = vec![song("#1 [a].opus", 61, "Anu - #1\nhit"), song("gone.opus", 1, "x"), song("Two [b].opus", 0, "Two")];
        list(&dir, "Mix.m3u8", "Mix", songs, true).unwrap();
        let two = "#EXTM3U\n# Made by godl\n#PLAYLIST:Mix\n#EXTINF:61,Anu - #1 hit\n./#1 [a].opus\n#EXTINF:-1,Two\nTwo [b].opus\n";
        assert_eq!(get(), two);
        // A new one comes last, and a whole list says itself what's first.
        list(&dir, "Mix.m3u8", "Mix", vec![song("Three [c].m4a", 5, "Three")], false).unwrap();
        assert_eq!(get(), format!("{two}#EXTINF:5,Three\nThree [c].m4a\n"));
        list(&dir, "Mix.m3u8", "Mix", vec![song("Three [c].m4a", 5, "Three")], true).unwrap();
        assert_eq!(read(&get()).iter().map(|l| &l.path[..]).collect::<Vec<_>>(), ["Three [c].m4a", "#1 [a].opus", "Two [b].opus"]);

        fs::rename(dir.join("Two [b].opus"), dir.join("Zwei.opus")).unwrap();
        renamed(&dir, "Mix.m3u8", "Two [b].opus", "Zwei.opus").unwrap();
        fs::remove_file(dir.join("#1 [a].opus")).unwrap();
        tidy(&dir, "Mix.m3u8", true);
        assert_eq!(read(&get()).iter().map(|l| &l.path[..]).collect::<Vec<_>>(), ["Three [c].m4a", "Zwei.opus"]);
        fs::remove_file(dir.join("Zwei.opus")).unwrap();
        fs::remove_file(dir.join("Three [c].m4a")).unwrap();
        fs::write(dir.join("notes.txt"), "mine").unwrap();
        tidy(&dir, "Mix.m3u8", true);
        assert_eq!(names_in(&dir), ["notes.txt"]);
        fs::remove_file(dir.join("notes.txt")).unwrap();
        tidy(&dir, "Mix.m3u8", true);
        assert!(!dir.exists() && t.path().exists());
    }

    #[test]
    fn a_users_own_playlist_is_left_alone() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a.mp3"), "x").unwrap();
        fs::write(t.path().join("P.m3u8"), "#EXTM3U\na.mp3\n").unwrap();
        list(t.path(), "P.m3u8", "P", vec![Line { path: "a.mp3".into(), ..Default::default() }], true).unwrap();
        fs::remove_file(t.path().join("a.mp3")).unwrap();
        tidy(t.path(), "P.m3u8", false);
        assert_eq!(fs::read_to_string(t.path().join("P.m3u8")).unwrap(), "#EXTM3U\na.mp3\n");
    }

    #[test]
    fn songs_by_their_ids() {
        let names = ["01 A [x] [a-b_1].opus", "B [cc].lrc", "B [cc].opus"].map(String::from);
        assert_eq!(with_id(&names, "a-b_1"), Some(&names[0]));
        assert_eq!(with_id(&names, "cc"), Some(&names[2]));
        assert_eq!(with_id(&names, ""), None);
        assert_eq!((plain_title(&names[0]), plain_title("C.mp3")), ("01 A [x]".into(), "C".into()));
        let (dir, top) = (Path::new("/m/Mix"), Path::new("/m"));
        assert_eq!(from_here(dir, Path::new("/m/Mix/a"), top).unwrap(), "a");
        assert_eq!(from_here(dir, Path::new("/m/x/a"), top).unwrap(), "../x/a");
        assert_eq!(from_here(dir, Path::new("/n/a"), top), None);
    }
}
