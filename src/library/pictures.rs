//! Small pictures of what's in the library: what came with a film, or a frame
//! of it. They are made when they're first looked at, a few at a time, and
//! kept in a folder that only takes so much.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use super::File;
use crate::{disk, kinds, paths, webui};

/// About three thousand of them.
const MOST: u64 = 100 << 20;
/// One that comes from elsewhere isn't larger than this.
const LARGEST: u64 = 2 << 20;
const TAKES: Duration = Duration::from_secs(30);

pub struct Pictures {
    dir: PathBuf,
}

/// Its bytes, and what kind they are.
pub type Picture = (Vec<u8>, &'static str);

fn is_picture(data: &[u8]) -> Option<&'static str> {
    let kind = crate::urlname::sniff(data);
    matches!(kind, "image/jpeg" | "image/png" | "image/webp" | "image/gif").then_some(kind)
}

/// The picture that was saved beside a file: yt-dlp gives it the film's name,
/// and albums have a cover.
fn beside(p: &Path) -> Option<PathBuf> {
    const NAMES: &[&str] = &["poster", "cover", "folder", "front"];
    const ENDS: &[&str] = &["jpg", "jpeg", "png", "webp"];
    let dir = p.parent()?;
    let own = ENDS.iter().map(|e| p.with_extension(e));
    let common = NAMES.iter().flat_map(|n| ENDS.iter().map(move |e| dir.join(format!("{n}.{e}"))));
    // In a folder of many downloads a cover may be anything's.
    let common = common.filter(|_| dir.file_name().is_some_and(|n| !matches!(n.to_str(), Some("Downloads" | "Videos" | "Music"))));
    own.chain(common).find(|f| f.metadata().is_ok_and(|m| m.is_file() && m.len() <= LARGEST))
}

/// The length in what ffmpeg says of a file: "Duration: 00:01:30.50, start:".
fn length(said: &str) -> Option<f64> {
    let at = said.split("Duration: ").nth(1)?.split(',').next()?;
    let mut parts = at.split(':').map(|p| p.trim().parse::<f64>().ok());
    Some(parts.next()?? * 3600.0 + parts.next()?? * 60.0 + parts.next()??)
}

/// One frame from `at`, or the cover in a song.
fn frame_args(path: &Path, at: f64, sound: bool) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-threads", "1"].map(Into::into).into();
    if !sound && at > 0.0 {
        a.extend(["-ss".into(), format!("{at:.1}")]);
    }
    a.extend(["-i".into(), paths::to_string(path)]);
    let rest =
        ["-an", "-sn", "-dn", "-map", "0:v:0", "-frames:v", "1", "-vf", "scale=min(400\\,iw):-2", "-q:v", "5", "-f", "mjpeg", "pipe:1"];
    a.extend(rest.map(Into::into));
    a
}

impl Pictures {
    pub fn new(data_dir: &Path) -> Self {
        Self { dir: data_dir.join("posters") }
    }

    fn place(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{}.jpg", &hex::encode(Sha256::digest(key))[..32]))
    }

    /// What was made or fetched before.
    pub fn kept(&self, key: &str) -> Option<Picture> {
        let data = fs::read(self.place(key)).ok()?;
        let kind = is_picture(&data)?;
        Some((data, kind))
    }

    pub fn keep(&self, key: &str, data: &[u8]) -> Result<()> {
        if is_picture(data).is_none() || data.len() as u64 > LARGEST {
            bail!("that’s no picture");
        }
        paths::create_private_dir(&self.dir)?;
        self.make_room(data.len() as u64);
        fs::write(self.place(key), data).context("keeping a picture")
    }

    /// The ones that are there the longest go first.
    fn make_room(&self, more: u64) {
        let all = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let mut all: Vec<_> = all.filter_map(|e| e.metadata().ok().map(|m| (m.modified().ok(), m.len(), e.path()))).collect();
        let mut total = more + all.iter().map(|f| f.1).sum::<u64>();
        if total > MOST {
            all.sort();
            for (_, len, p) in all {
                if total <= MOST * 9 / 10 {
                    break;
                }
                let _ = fs::remove_file(p);
                total -= len;
            }
        }
    }

    /// What a file's is kept by. Another one in its place has another size.
    pub fn key(f: &File) -> String {
        format!("{}\n{}", paths::to_string(&f.path), f.size)
    }

    /// The picture that's there for a file without making one.
    pub fn there(&self, f: &File) -> Option<Picture> {
        disk::wait(|| {
            let own = || beside(&f.path).and_then(|p| fs::read(p).ok()).and_then(|d| is_picture(&d).map(|k| (d, k)));
            self.kept(&Self::key(f)).or_else(own)
        })
    }

    /// Makes one, and says how long the film is.
    pub async fn make(&self, f: &File, ffmpeg: &Path) -> Result<(Picture, f64)> {
        let sound = kinds::is_sound(&f.name);
        let run = async |at: f64| {
            let out = webui::media::command(ffmpeg, frame_args(&f.path, at, sound)).output();
            let out = tokio::time::timeout(TAKES, out).await.context("ffmpeg takes too long")?.context("starting ffmpeg")?;
            anyhow::Ok((out.stdout, length(&String::from_utf8_lossy(&out.stderr)).unwrap_or(0.0)))
        };
        // Films begin in the dark.
        let (mut data, long) = run(120.0).await?;
        for at in [long / 4.0, 0.0] {
            if !data.is_empty() || sound || long <= 0.0 {
                break;
            }
            data = run(at).await?.0;
        }
        let kind = is_picture(&data).context("there’s no picture in it")?;
        disk::wait(|| self.keep(&Self::key(f), &data))?;
        Ok(((data, kind), long))
    }

    /// Where the Android app is to put one, which it makes itself.
    pub fn place_of(&self, f: &File) -> Result<PathBuf> {
        paths::create_private_dir(&self.dir)?;
        Ok(self.place(&Self::key(f)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000";

    #[test]
    fn what_was_saved_with_it_comes_first() {
        let t = tempfile::tempdir().unwrap();
        let p = Pictures::new(t.path());
        let dir = t.path().join("Film (2019)");
        fs::create_dir(&dir).unwrap();
        let f = File { path: dir.join("film.mkv"), size: 5, ..Default::default() };
        assert!(p.there(&f).is_none());
        fs::write(dir.join("poster.png"), PNG).unwrap();
        assert_eq!(p.there(&f).unwrap().1, "image/png");
        fs::write(dir.join("film.jpg"), b"<html>").unwrap();
        assert!(p.there(&f).is_none(), "whatever it's called");
        p.keep(&Pictures::key(&f), PNG).unwrap();
        assert_eq!(p.there(&f).unwrap().0, PNG);
        assert!(p.there(&File { size: 6, ..f }).is_none(), "that's another file");
        assert!(p.keep("x", b"<html>").is_err());
    }

    #[test]
    fn takes_only_so_much() {
        let t = tempfile::tempdir().unwrap();
        let p = Pictures::new(t.path());
        p.keep("new", PNG).unwrap();
        let old = p.dir.join("old.jpg");
        let f = fs::File::create(&old).unwrap();
        f.set_len(MOST).unwrap();
        f.set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
        p.keep("newer", PNG).unwrap();
        assert!(!old.exists() && p.kept("new").is_some() && p.kept("newer").is_some());
    }

    #[test]
    fn reads_how_long_it_is() {
        assert_eq!(length("Input #0\n  Duration: 01:02:03.50, start: 0.0, bitrate"), Some(3723.5));
        assert_eq!(length("  Duration: N/A, start"), None);
        assert_eq!(length(""), None);
    }
}
