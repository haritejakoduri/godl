//! What a music app shows of a file: title, artist, album, date and cover,
//! written into the file itself.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};

use crate::{ghrelease::TempFile, kinds, store::Song, webui};

/// yt-dlp's arguments for a song: what the site says of it, less what the
/// user has put right.
pub fn ytdlp_args(song: &Song, cover: bool) -> Vec<String> {
    let mut all: Vec<String> = ["--embed-metadata", "--no-embed-chapters", "--no-embed-info-json"].map(String::from).into();
    let mut say = |from: &str, to: &str| all.extend(["--parse-metadata".into(), format!("{from}:{to}")]);
    // The page's whole text would come along with it.
    say("", "(?s)(?P<meta_comment>)(?P<meta_synopsis>)(?P<meta_description>)");
    // Few sites know who's playing. Then it's often in the title, and "="
    // marks those where it's known.
    say("%(artist&=|)s%(title)s", r"^(?!=)(?P<meta_artist>.+?)\s+[-–—]\s+(?P<meta_title>.+)$");
    for (name, value) in [("title", &song.title), ("artist", &song.artist), ("album", &song.album), ("date", &song.date)] {
        let value = one_line(value);
        if !value.is_empty() {
            // It's a template, and up to the first colon.
            let value = value.replace('%', "%%").replace(':', "\\:");
            say(&format!("={value}"), &format!("^=(?P<meta_{name}>.*)$"));
        }
    }
    if cover {
        // Sites have WebP, which few music apps know.
        all.extend(["--embed-thumbnail", "--convert-thumbnails", "jpg"].map(String::from));
        if !cfg!(target_os = "android") {
            // A video's picture is wide, with an album's cover in its middle.
            all.extend(["--ppa".into(), format!("ThumbnailsConvertor+ffmpeg_o:-q:v 2 -vf {SQUARE}")]);
        }
    }
    all
}

/// The same of each song of an album: its number, and what the album is called
/// where the site doesn't say so of the song.
pub fn album_args() -> Vec<String> {
    let album = r"%(album&=|)s%(playlist_title)s:^(?!=)(?:(?:Album|Single|EP) - )?(?P<meta_album>.+)$";
    ["--parse-metadata", r"%(playlist_index)s:^(?P<meta_track>\d+)$", "--parse-metadata", album].map(String::from).into()
}

/// The middle of a picture, as ffmpeg takes it out. yt-dlp splits what it's
/// given as a shell would, and ffmpeg has a use for quotes and commas too.
const SQUARE: &str = r"crop=min(iw\\,ih):min(iw\\,ih)";

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Splits "Artist - Title", as a video is often called.
pub fn split(title: &str) -> Option<(&str, &str)> {
    let at = [" - ", " – ", " — "].iter().filter_map(|d| title.find(d).map(|i| (i, d.len()))).min()?;
    let (artist, song) = (title[..at.0].trim(), title[at.0 + at.1..].trim());
    (!artist.is_empty() && !song.is_empty()).then_some((artist, song))
}

/// Kinds of files that a cover can be put in without anything but ffmpeg.
const COVERED: [&str; 4] = ["mp3", "m4a", "m4b", "flac"];

/// Writes it into a file that's here, whose sound stays as it is. Where the
/// file has a cover of its own, it keeps that.
pub async fn write(ffmpeg: &Path, file: &Path, song: &Song, cover: Option<Vec<u8>>) -> Result<()> {
    let name = file.file_name().context("no file")?.to_string_lossy().into_owned();
    let ext = kinds::extension(&name);
    if !kinds::is_sound(&name) || ext == "wav" {
        return Ok(());
    }
    let beside = |end: &str| TempFile(file.with_file_name(format!(".{name}.{end}")));
    let picture = beside("jpg");
    let cover = match cover {
        Some(data) if COVERED.contains(&&ext[..]) && !has_cover(ffmpeg, file).await => {
            fs::write(&picture.0, data)?;
            Some(&picture.0)
        }
        _ => None,
    };
    let new = beside(&format!("new.{ext}"));
    let whole = [("title", &song.title), ("artist", &song.artist), ("album", &song.album), ("date", &song.date)];
    let tags: Vec<_> = whole.into_iter().filter(|(_, v)| !v.trim().is_empty()).map(|(n, v)| (n, one_line(v))).collect();
    let first = rewrite(ffmpeg, file, &tags, cover, &new.0).await;
    if first.is_err() && cover.is_some() {
        rewrite(ffmpeg, file, &tags, None, &new.0).await?;
    } else {
        first?;
    }
    take(&new.0, file)
}

/// Writes a song's lyrics into an M4A or FLAC.
pub async fn write_lyrics(ffmpeg: &Path, file: &Path, lyrics: &str) -> Result<()> {
    let name = file.file_name().context("no file")?.to_string_lossy();
    let new = TempFile(file.with_file_name(format!(".{name}.new.{}", kinds::extension(&name))));
    rewrite(ffmpeg, file, &[("lyrics", lyrics.into())], None, &new.0).await?;
    take(&new.0, file)
}

/// Puts what ffmpeg made of a file in its place.
fn take(new: &Path, file: &Path) -> Result<()> {
    // Not less than what it was: ffmpeg may have thrown something away.
    let size = |p: &Path| fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    if size(new) < size(file) / 10 * 9 {
        bail!("what ffmpeg made of it is too small");
    }
    fs::rename(new, file)?;
    Ok(())
}

async fn has_cover(ffmpeg: &Path, file: &Path) -> bool {
    let args = ["-hide_banner", "-i"].map(String::from).into_iter().chain([path(file)]).collect();
    let out = webui::tool(ffmpeg, args).output().await;
    // It says that no output was asked for, and before that what's in it.
    out.is_ok_and(|o| String::from_utf8_lossy(&o.stderr).contains(" Video: "))
}

fn path(p: &Path) -> String {
    // A name can't be taken for an option or a protocol.
    format!("file:{}", p.display())
}

async fn rewrite(ffmpeg: &Path, file: &Path, tags: &[(&str, String)], cover: Option<&PathBuf>, to: &Path) -> Result<()> {
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y", "-i"].map(String::from).into();
    args.push(path(file));
    if let Some(cover) = cover {
        args.extend(["-i".into(), path(cover)]);
    }
    args.extend(["-map", "0:a", "-map", if cover.is_some() { "1:v" } else { "0:v?" }, "-c", "copy"].map(String::from));
    if cover.is_some() {
        args.extend(["-disposition:v:0", "attached_pic", "-metadata:s:v", "comment=Cover (front)"].map(String::from));
    }
    // Ogg has them with the sound, and not with the file.
    let ogg = matches!(&kinds::extension(&file.to_string_lossy())[..], "ogg" | "opus" | "oga");
    let at = if ogg { "-metadata:s:a:0" } else { "-metadata" };
    for (name, value) in tags {
        args.extend([at.into(), format!("{name}={value}")]);
    }
    args.extend(["-id3v2_version", "3", "-movflags", "+faststart"].map(String::from).into_iter().filter(|_| !ogg));
    args.push(path(to));
    webui::run_tool(ffmpeg, args).await.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_is_playing() {
        assert_eq!(split("Anu - Rain (Live)"), Some(("Anu", "Rain (Live)")));
        assert_eq!(split("Anu — Rain - Live"), Some(("Anu", "Rain - Live")));
        assert_eq!(split("Rain-coat"), None);
        assert_eq!(split(" - Rain"), None);
    }

    #[test]
    fn what_yt_dlp_is_told() {
        let song = Song { title: "100%: a \\ b\nc".into(), ..Default::default() };
        let all = ytdlp_args(&song, false);
        assert!(all.contains(&r"=100%%\: a \ b c:^=(?P<meta_title>.*)$".to_string()), "{all:?}");
        assert!(!all.iter().any(|a| a.contains("meta_album") || a == "--embed-thumbnail"));
        assert!(ytdlp_args(&song, true).contains(&"--embed-thumbnail".to_string()));
    }

    /// Only where there's an ffmpeg to try it with.
    #[tokio::test]
    async fn a_file_keeps_its_sound_and_gets_the_rest() {
        let Some(ffmpeg) = crate::paths::look_path("ffmpeg") else { return };
        let t = tempfile::tempdir().unwrap();
        let make = |args: &str, to: &Path| {
            let all = ["-loglevel", "error", "-f", "lavfi", "-i"].into_iter().chain(args.split(' ')).map(String::from);
            webui::run_tool(&ffmpeg, all.chain([path(to)]).collect::<Vec<_>>())
        };
        let cover = t.path().join("c.jpg");
        make("color=red:s=32x32 -frames:v 1", &cover).await.unwrap();
        let cover = fs::read(cover).unwrap();
        let song =
            Song { title: "Rain: 1".into(), artist: "Anu".into(), album: "Monsoon".into(), date: "2024".into(), ..Default::default() };
        for ext in ["mp3", "m4a", "flac", "ogg"] {
            let file = t.path().join(format!("a - b.{ext}"));
            if make("sine=440:d=2", &file).await.is_err() {
                continue; // this ffmpeg can't make one
            }
            write(&ffmpeg, &file, &song, Some(cover.clone())).await.unwrap();
            let args = ["-hide_banner", "-i"].map(String::from).into_iter().chain([path(&file)]).collect();
            let said = webui::tool(&ffmpeg, args).output().await.unwrap().stderr;
            let said = String::from_utf8_lossy(&said).to_lowercase();
            for want in ["rain: 1", "anu", "monsoon", "2024", "audio:"] {
                assert!(said.contains(want), "{ext} has no {want}: {said}");
            }
            assert_eq!(has_cover(&ffmpeg, &file).await, ext != "ogg", "{ext}");
        }
        assert_eq!(
            fs::read_dir(t.path()).unwrap().filter(|f| f.as_ref().unwrap().file_name().to_string_lossy().starts_with('.')).count(),
            0
        );
    }
}
