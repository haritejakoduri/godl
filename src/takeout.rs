//! What Google Takeout exports of YouTube: the channels someone subscribes
//! to, and their playlists. Its files and columns have names in the user's
//! language, so they're told by what's in them.

use std::{
    collections::HashSet,
    io::{Read, Seek},
    path::Path,
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::{
    feed,
    follow::{Listed, Playlist},
};

/// No list is longer than this, unpacked. YouTube has at most 5000 videos in
/// a playlist and lets nobody follow as many channels.
const MAX_FILE: u64 = 8 << 20;
/// Nor all of them.
pub const MAX_ALL: usize = 64 << 20;
const MAX_FILES: usize = 2000;
pub const MOST_VIDEOS: usize = 10_000;

/// What was found, with nothing in it twice.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Found {
    pub channels: Vec<Listed>,
    pub playlists: Vec<Playlist>,
}

/// One file of an export, as it is in its zip.
#[derive(Debug, Default, Deserialize)]
pub struct Entry {
    pub name: String,
    /// The bytes it takes there.
    pub size: usize,
    /// Whether those are deflated, and not just as they are.
    #[serde(default)]
    pub packed: bool,
}

/// Reads the files that the page took out of an export. Before their data
/// there's a line with a list of them.
pub fn from_page(body: &[u8]) -> Result<Found> {
    let end = body.iter().position(|b| *b == b'\n').context("there's no list of files")?;
    let entries: Vec<Entry> = serde_json::from_slice(&body[..end]).context("reading the list of files")?;
    if entries.len() > MAX_FILES {
        bail!("there are too many files in it");
    }
    let (mut data, mut all, mut left) = (&body[end + 1..], vec![], MAX_ALL as u64);
    for e in entries {
        let Some((its, rest)) = data.split_at_checked(e.size) else { bail!("the file is cut off") };
        data = rest;
        if !is_csv(&e.name) {
            continue;
        }
        let most = MAX_FILE.min(left);
        let text = if e.packed { read_some(flate2::read::DeflateDecoder::new(its), most) } else { read_some(its, most) };
        // One that's broken, or too large to be any of ours, isn't missed.
        if let Ok(text) = text {
            left -= text.len() as u64;
            all.push((e.name, text));
        }
    }
    found(all)
}

/// Reads an export's .zip, or .csv files out of one.
pub fn from_files<P: AsRef<Path>>(paths: &[P]) -> Result<Found> {
    let mut all = vec![];
    for p in paths.iter().map(AsRef::as_ref) {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let file = std::fs::File::open(p).with_context(|| format!("opening {}", p.display()))?;
        if is_csv(&name) {
            all.push((name, read_some(file, MAX_FILE).with_context(|| p.display().to_string())?));
        } else {
            all.extend(from_zip(file).with_context(|| format!("{} isn't an export from Google Takeout", p.display()))?);
        }
    }
    found(all)
}

fn from_zip(file: impl Read + Seek) -> Result<Vec<(String, String)>> {
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))?;
    let (mut all, mut left) = (vec![], MAX_ALL as u64);
    for i in 0..zip.len() {
        // Nothing is written anywhere, so its names lead nowhere.
        let Ok(entry) = zip.by_index(i) else { continue };
        let Ok(name) = entry.name().map(|n| n.into_owned()) else { continue };
        if !is_csv(&name) || all.len() >= MAX_FILES {
            continue;
        }
        if let Ok(text) = read_some(entry, MAX_FILE.min(left)) {
            left -= text.len() as u64;
            all.push((name, text));
        }
    }
    Ok(all)
}

fn is_csv(name: &str) -> bool {
    name.to_lowercase().ends_with(".csv")
}

/// Whatever a zip claims, no more than `most` comes out of it.
fn read_some(from: impl Read, most: u64) -> Result<String> {
    let mut data = vec![];
    from.take(most + 1).read_to_end(&mut data)?;
    if data.len() as u64 > most {
        bail!("it's too large");
    }
    Ok(String::from_utf8_lossy(&data).trim_start_matches('\u{feff}').to_string())
}

pub fn is_video_id(s: &str) -> bool {
    s.len() == 11 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_playlist_id(s: &str) -> bool {
    !feed::is_channel_id(s) && s.starts_with(['P', 'L', 'F', 'O', 'U']) && s.len() >= 13 && feed::of_youtube(s).is_some()
}

/// "2024-05-31T10:00:00+00:00" or "2024-05-31 10:00:00 UTC".
fn is_time(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 16 && b[4] == b'-' && b[7] == b'-' && b[13] == b':' && b[..4].iter().all(u8::is_ascii_digit)
}

/// The rows of a CSV file. In quotes there may be commas, lines and, twice,
/// quotes.
fn rows(text: &str) -> Vec<Vec<String>> {
    let (mut all, mut row, mut cell, mut quoted) = (vec![], vec![], String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.trim().is_empty() => {
                cell.clear();
                quoted = true;
            }
            ',' if !quoted => row.push(std::mem::take(&mut cell).trim().to_string()),
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell).trim().to_string());
                all.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell.trim().to_string());
        all.push(row);
    }
    all.retain(|r| r.iter().any(|c| !c.is_empty()));
    all
}

fn found(files: Vec<(String, String)>) -> Result<Found> {
    let mut found = Found::default();
    let (mut lists, mut about) = (vec![], vec![]);
    for (name, text) in files {
        let rows = rows(&text);
        if let Some(channels) = subscriptions(&rows) {
            found.channels.extend(channels);
        } else if let Some(p) = videos(&rows) {
            lists.push((stem(&name), p));
        } else if rows.iter().skip(1).any(|r| is_playlist_id(&r[0])) {
            about.extend(rows.into_iter().skip(1).filter(|r| is_playlist_id(&r[0])));
        }
    }
    let titles = titles(&about, &lists);
    for (stem, mut p) in lists {
        // "Slow Trains-videos.csv", and "Slow Trains-Videos.csv" elsewhere.
        let mut named = titles.iter().filter(|(_, title)| !letters(title).is_empty() && letters(&stem).starts_with(&letters(title)));
        if p.id.is_empty()
            && let Some((id, title)) = named.by_ref().max_by_key(|(_, title)| title.len())
        {
            (p.id, p.name) = (id.clone(), title.clone());
        }
        if p.name.is_empty() {
            p.name = stem.rsplit_once('-').map_or(stem.as_str(), |(name, _)| name).trim().into();
        }
        found.playlists.push(p);
    }
    let mut seen = HashSet::new();
    found.channels.retain(|c| seen.insert(c.id.clone()));
    found.playlists.retain(|p| seen.insert(if p.id.is_empty() { p.name.clone() } else { p.id.clone() }));
    found.channels.sort_by_key(|c| c.name.to_lowercase());
    found.playlists.sort_by_key(|p| p.name.to_lowercase());
    if found == Found::default() {
        bail!("there are no channels or playlists in it: in Google Takeout, choose “YouTube”, with subscriptions and playlists");
    }
    Ok(found)
}

fn stem(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    name[..name.len() - ".csv".len()].to_string()
}

/// What's left of a title in the name of a file.
fn letters(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Channels: in each row an ID, a link with that in it, and a name.
fn subscriptions(rows: &[Vec<String>]) -> Option<Vec<Listed>> {
    let one = |r: &Vec<String>| {
        let id = r.iter().find(|c| feed::is_channel_id(c))?;
        let link = r.iter().find(|c| c.contains("/channel/") && c.contains(id.as_str()))?;
        let name = r.iter().find(|c| *c != id && *c != link && !c.is_empty());
        Some(Listed { id: id.clone(), name: name.unwrap_or(id).clone() })
    };
    let all: Vec<_> = rows.iter().filter_map(one).collect();
    // All but the header.
    (!all.is_empty() && all.len() + 1 >= rows.len()).then_some(all)
}

/// A playlist's videos: an ID and a time in each row. Older exports have the
/// playlist's own row above those.
fn videos(rows: &[Vec<String>]) -> Option<Playlist> {
    let full = |r: &Vec<String>| r.iter().filter(|c| !c.is_empty()).count();
    let is = |r: &&Vec<String>| is_video_id(&r[0]) && r.len() >= 2 && full(r) == 2 && is_time(&r[1]);
    let all: Vec<_> = rows.iter().filter(is).map(|r| r[0].clone()).take(MOST_VIDEOS).collect();
    let mut p = Playlist { videos: all, ..Default::default() };
    if let Some(own) = rows.iter().take(3).find(|r| is_playlist_id(&r[0]) && r.len() > 4) {
        (p.id, p.name) = (own[0].clone(), own[4].clone());
    }
    let others = rows.len().min(MOST_VIDEOS) - p.videos.len();
    (!p.videos.is_empty() && others <= 3).then_some(p)
}

/// What each playlist is called: in the column that the files are named
/// after.
fn titles(about: &[Vec<String>], lists: &[(String, Playlist)]) -> Vec<(String, String)> {
    let columns = about.iter().map(Vec::len).max().unwrap_or(0);
    let stems: Vec<_> = lists.iter().map(|(stem, _)| letters(stem)).collect();
    let fits = |c: usize| {
        let named =
            |r: &&Vec<String>| r.get(c).map(|t| letters(t)).is_some_and(|t| !t.is_empty() && stems.iter().any(|s| s.starts_with(&t)));
        about.iter().filter(named).count()
    };
    // The first of the best.
    let Some(best) = (1..columns).max_by_key(|c| (fits(*c), std::cmp::Reverse(*c))).filter(|c| fits(*c) > 0) else { return vec![] };
    about.iter().filter_map(|r| Some((r[0].clone(), r.get(best)?.clone()))).collect()
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use super::*;

    const SUBSCRIPTIONS: &str = "\u{feff}Kanal-ID,Kanal-URL,Kanaltitel\r\n\
        UCaaaaaaaaaaaaaaaaaaaaaa,http://www.youtube.com/channel/UCaaaaaaaaaaaaaaaaaaaaaa,\"Soup, \"\"slow\"\"\"\r\n\
        UCbbbbbbbbbbbbbbbbbbbbbb,http://www.youtube.com/channel/UCbbbbbbbbbbbbbbbbbbbbbb,Bread\r\n";
    const LISTS: &str = "Playlist-ID,Neue zuerst,Titel (Original),Erstellt\nPLaaaaaaaaaaaaaaaa,False,Slow Trains,2024-01-02T03:04:05+00:00\n\
        PLbbbbbbbbbbbbbbbb,False,Slow Trains: more?,2024-01-02T03:04:05+00:00\n";
    const VIDEOS: &str = "Video-ID,Zeitstempel\nabcdefghijk,2024-01-02T03:04:05+00:00\n-bcdefghij_,2024-01-02T03:04:05+00:00\n";

    fn check(f: &Found) {
        assert_eq!(f.channels.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Bread", "Soup, \"slow\""]);
        let lists: Vec<_> = f.playlists.iter().map(|p| (p.id.as_str(), p.name.as_str(), p.videos.len())).collect();
        let want = [("PLaaaaaaaaaaaaaaaa", "Slow Trains", 2), ("PLbbbbbbbbbbbbbbbb", "Slow Trains: more?", 2), ("", "Watch later", 2)];
        assert_eq!(lists, want);
    }

    fn files() -> Vec<(&'static str, String)> {
        vec![
            ("T/YouTube und YouTube Music/Abos/Abos.csv", SUBSCRIPTIONS.into()),
            ("T/Playlists/Playlists.csv", LISTS.into()),
            ("T/Playlists/Slow Trains-Videos.csv", VIDEOS.into()),
            ("T/Playlists/Slow Trains_ more_-Videos.csv", VIDEOS.into()),
            ("T/Playlists/Watch later-Videos.csv", VIDEOS.into()),
            ("T/Kommentare/Kommentare.csv", "Kommentar,Kanal,Text\nUgx1,UCaaaaaaaaaaaaaaaaaaaaaa,hello\n".into()),
            ("T/video/1.mp4", "film".into()),
        ]
    }

    #[test]
    fn an_export_in_any_language() {
        let mut z = zip::ZipWriter::new(Cursor::new(vec![]));
        for (name, text) in files() {
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(text.as_bytes()).unwrap();
        }
        // Far more than it looks.
        z.start_file("bomb.csv", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(&vec![b'a'; MAX_FILE as usize + 9]).unwrap();
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("takeout.zip");
        std::fs::write(&path, z.finish().unwrap().into_inner()).unwrap();
        check(&from_files(&[&path]).unwrap());
        std::fs::write(&path, "no zip").unwrap();
        assert!(from_files(&[&path]).unwrap_err().to_string().contains("isn't an export"));
    }

    #[test]
    fn as_the_page_sends_it() {
        let (mut list, mut data) = (vec![], vec![]);
        for (i, (name, text)) in files().into_iter().enumerate() {
            let mut its = text.into_bytes();
            if i % 2 == 0 {
                let mut e = flate2::write::DeflateEncoder::new(vec![], flate2::Compression::default());
                e.write_all(&its).unwrap();
                its = e.finish().unwrap();
            }
            list.push(serde_json::json!({"name": name, "size": its.len(), "packed": i % 2 == 0}));
            data.extend(its);
        }
        let body = |list: &[serde_json::Value], data: &[u8]| [serde_json::to_vec(list).unwrap(), b"\n".to_vec(), data.to_vec()].concat();
        // A name that isn't one of ours is only not read.
        list.pop();
        check(&from_page(&body(&list, &data)).unwrap());
        assert!(from_page(&body(&list, &data[..20])).unwrap_err().to_string().contains("cut off"));
        assert!(from_page(b"{}").is_err());
        assert!(from_page(b"[]\n").unwrap_err().to_string().contains("no channels or playlists"));
    }

    #[test]
    fn an_older_export() {
        let old = "Playlist Id,Channel Id,Time Created,Time Updated,Title,Description,Visibility\n\
            PLaaaaaaaaaaaaaaaa,UCaaaaaaaaaaaaaaaaaaaaaa,2020-01-02 03:04:05 UTC,2020-01-02 03:04:05 UTC,\"Rain, all of it\",,Private\n\n\
            Video Id,Time Added\nabcdefghijk ,2020-01-02 03:04:05 UTC\n";
        let f = found(vec![("Rain.csv".into(), old.into())]).unwrap();
        let p = Playlist { id: "PLaaaaaaaaaaaaaaaa".into(), name: "Rain, all of it".into(), videos: vec!["abcdefghijk".into()] };
        assert_eq!(f.playlists, [p]);
    }

    #[test]
    fn other_tables_are_left_alone() {
        let own = "Video ID,Duration (ms),Channel ID,Title\nabcdefghijk,1000,UCaaaaaaaaaaaaaaaaaaaaaa,Mine\n";
        assert!(found(vec![("videos.csv".into(), own.into())]).is_err());
        assert_eq!(rows("a,\"b\nc\",\r\n\n,\n"), [["a", "b\nc", ""]]);
    }
}
