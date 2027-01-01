//! Writes lyrics into files that ffmpeg would lose something of: it takes the
//! cover out of an Ogg file, and has no lyrics for MP3. The sound isn't
//! touched.

use std::{fs, io::Write, path::Path};

use anyhow::{Context, Result, bail, ensure};

use crate::{ghrelease::TempFile, paths};

/// Songs, and not the recording of a whole day.
const MOST: u64 = 400 << 20;

fn read(file: &Path) -> Result<Vec<u8>> {
    ensure!(file.metadata()?.len() <= MOST, "it's too large");
    Ok(fs::read(file)?)
}

/// Puts these one after another in place of the file, all of it or nothing.
fn replace(file: &Path, parts: &[&[u8]]) -> Result<()> {
    let name = paths::base_name(&paths::to_string(file));
    let new = TempFile(file.with_file_name(format!(".{name}.new")));
    let mut f = fs::File::create(&new.0)?;
    parts.iter().try_for_each(|p| f.write_all(p))?;
    drop(f);
    Ok(fs::rename(&new.0, file)?)
}

// Ogg.

struct Page<'a> {
    flags: u8,
    /// What the sound has come to at its end, which stream it's of, and its
    /// number in that.
    until: &'a [u8],
    stream: &'a [u8],
    number: u32,
    /// How long each piece of a packet is: one of less than 255 ends it.
    pieces: &'a [u8],
    data: &'a [u8],
}

const CONTINUED: u8 = 1;

fn page(from: &[u8]) -> Result<(Page<'_>, usize)> {
    ensure!(from.len() >= 27 && from.starts_with(b"OggS\0"), "it isn't an Ogg file");
    let data = 27 + from[26] as usize;
    let pieces = from.get(27..data).context("it's cut off")?;
    let end = data + pieces.iter().map(|n| *n as usize).sum::<usize>();
    let number = u32::from_le_bytes(from[18..22].try_into()?);
    let body = from.get(data..end).context("it's cut off")?;
    Ok((Page { flags: from[5], until: &from[6..14], stream: &from[14..18], number, pieces, data: body }, end))
}

/// The checksum of a page, whose own field is zero meanwhile.
fn sum(page: &[u8]) -> u32 {
    static TABLE: std::sync::LazyLock<[u32; 256]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|i| (0..8).fold((i as u32) << 24, |c, _| if c >> 31 == 1 { (c << 1) ^ 0x04c1_1db7 } else { c << 1 }))
    });
    page.iter().fold(0, |c, b| (c << 8) ^ TABLE[((c >> 24) as u8 ^ b) as usize])
}

fn put(p: &Page, out: &mut Vec<u8>) {
    let from = out.len();
    out.extend(b"OggS\0");
    out.push(p.flags);
    out.extend(p.until);
    out.extend(p.stream);
    out.extend(p.number.to_le_bytes());
    out.extend([0; 4]);
    out.push(p.pieces.len() as u8);
    out.extend(p.pieces);
    out.extend(p.data);
    let sum = sum(&out[from..]).to_le_bytes();
    out[from + 22..from + 26].copy_from_slice(&sum);
}

/// The packets before the sound, as far as they're looked at: the first page
/// as it is, what the comments begin with, them, what comes after them, and
/// where the sound begins.
struct Head<'a> {
    first: usize,
    mark: &'static [u8],
    comments: Vec<u8>,
    after: Option<Vec<u8>>,
    sound: usize,
    page: Page<'a>,
}

fn head(all: &[u8]) -> Result<Head<'_>> {
    let (first, end) = page(all)?;
    let (mark, packets): (&[u8], _) = match first.data {
        d if d.starts_with(b"OpusHead") => (b"OpusTags", 1),
        d if d.starts_with(b"\x01vorbis") => (b"\x03vorbis", 2),
        _ => bail!("its sound is something else"),
    };
    let (mut at, mut found, mut open) = (end, vec![vec![]], false);
    while found.len() <= packets {
        let (p, size) = page(&all[at..])?;
        ensure!(p.stream == first.stream && (p.flags & CONTINUED != 0) == open, "there's more than sound in it");
        let mut data = p.data;
        for (n, piece) in p.pieces.iter().enumerate() {
            let (own, rest) = data.split_at(*piece as usize);
            found.last_mut().unwrap().extend(own);
            data = rest;
            open = *piece == 255;
            if !open {
                found.push(vec![]);
                // The sound begins on a page of its own.
                ensure!(found.len() <= packets || n + 1 == p.pieces.len(), "its sound begins in an odd place");
            }
        }
        at += size;
    }
    found.truncate(packets);
    let after = if packets > 1 { found.pop() } else { None };
    let comments = found.pop().unwrap_or_default();
    ensure!(comments.starts_with(mark), "it has no comments");
    Ok(Head { first: end, mark, comments, after, sound: at, page: first })
}

type Comments<'a> = (&'a [u8], Vec<&'a [u8]>, &'a [u8]);

/// Who wrote the file, its comments ("TITLE=Rain"), and what's after them.
fn comments(data: &[u8]) -> Result<Comments<'_>> {
    let mut rest = data;
    let mut number = || {
        let (n, r) = rest.split_first_chunk::<4>().context("it's cut off")?;
        rest = r;
        anyhow::Ok(u32::from_le_bytes(*n) as usize)
    };
    let n = number()?;
    let maker = rest.split_off(..n).context("it's cut off")?;
    let (count, r) = rest.split_first_chunk::<4>().context("it's cut off")?;
    rest = r;
    let mut all = vec![];
    for _ in 0..u32::from_le_bytes(*count) {
        let (n, r) = rest.split_first_chunk::<4>().context("it's cut off")?;
        rest = r;
        all.push(rest.split_off(..u32::from_le_bytes(*n) as usize).context("it's cut off")?);
    }
    Ok((maker, all, rest))
}

const NAME: &[u8] = b"LYRICS=";

fn is_lyrics(comment: &[u8]) -> bool {
    comment.get(..NAME.len()).is_some_and(|n| n.eq_ignore_ascii_case(NAME))
}

/// Puts lyrics among the comments of an Opus or Vorbis file. Its cover is one
/// of those, and stays.
pub fn in_ogg(file: &Path, lyrics: &str) -> Result<()> {
    let all = read(file)?;
    let h = head(&all)?;
    let (maker, mut each, end) = comments(&h.comments[h.mark.len()..])?;
    each.retain(|c| !is_lyrics(c));
    let own = [NAME, lyrics.as_bytes()].concat();
    each.push(&own);
    let mut packet = h.mark.to_vec();
    let mut add = |part: &[u8]| {
        packet.extend((part.len() as u32).to_le_bytes());
        packet.extend(part);
    };
    add(maker);
    let count = (each.len() as u32).to_le_bytes();
    // A number by itself, and not the length of something.
    packet.extend(count);
    for c in each {
        packet.extend((c.len() as u32).to_le_bytes());
        packet.extend(c);
    }
    packet.extend(end);

    let (mut pieces, mut data) = (vec![], vec![]);
    for p in [Some(packet), h.after].into_iter().flatten() {
        pieces.extend(std::iter::repeat_n(255, p.len() / 255));
        pieces.push((p.len() % 255) as u8);
        data.extend(p);
    }
    let mut new = vec![];
    let (mut number, mut rest, mut open) = (h.page.number, &data[..], false);
    for pieces in pieces.chunks(255) {
        let (own, more) = rest.split_at(pieces.iter().map(|n| *n as usize).sum());
        rest = more;
        number += 1;
        // None that no packet ends on has a time.
        let until = if pieces.iter().any(|n| *n < 255) { [0; 8] } else { [255; 8] };
        put(&Page { flags: if open { CONTINUED } else { 0 }, until: &until, stream: h.page.stream, number, pieces, data: own }, &mut new);
        open = pieces.last() == Some(&255);
    }
    // The pages after them have other numbers now.
    let mut at = h.sound;
    while at < all.len() {
        let (p, size) = page(&all[at..])?;
        ensure!(p.stream == h.page.stream, "there's more than sound in it");
        number += 1;
        put(&Page { number, ..p }, &mut new);
        at += size;
    }
    replace(file, &[&all[..h.first], &new])
}

/// The lyrics that are in one.
pub fn of_ogg(file: &Path) -> Option<String> {
    let all = read(file).ok()?;
    let h = head(&all).ok()?;
    let (_, each, _) = comments(&h.comments[h.mark.len()..]).ok()?;
    each.into_iter().find(|c| is_lyrics(c)).map(|c| String::from_utf8_lossy(&c[NAME.len()..]).into_owned())
}

// MP3.

/// Puts lyrics in the ID3 tag at the front of an MP3.
pub fn in_mp3(file: &Path, lyrics: &str) -> Result<()> {
    let all = read(file)?;
    // Seven bits in each, as eight of them in a row would be taken for sound.
    let size7 = |n: usize| [n >> 21, n >> 14, n >> 7, n].map(|b| b as u8 & 0x7f);
    let of7 = |b: &[u8]| b.iter().fold(0, |n, b| n << 7 | *b as usize);
    let (version, tag, sound) = match &all[..] {
        [b'I', b'D', b'3', v @ (3 | 4), _, flags, size @ ..] => {
            ensure!(*flags == 0, "its tag is of an unusual kind");
            let end = 10 + of7(size.get(..4).context("it's cut off")?);
            (*v, all.get(10..end).context("it's cut off")?, &all[end..])
        }
        [b'I', b'D', b'3', ..] => bail!("its tag is of an unusual kind"),
        _ => (3, &[][..], &all[..]),
    };
    let mut frames = 0;
    while let Some(h) = tag.get(frames..frames + 10).filter(|h| h[0] != 0) {
        let size = if version == 4 { of7(&h[4..8]) } else { u32::from_be_bytes(h[4..8].try_into()?) as usize };
        ensure!(frames + 10 + size <= tag.len(), "its tag is damaged");
        if h.starts_with(b"USLT") {
            return Ok(());
        }
        frames += 10 + size;
    }
    // In UTF-16, which is all that the older kind knows, in no language in
    // particular, and without a description.
    let mut text = b"\x01und\xff\xfe\0\0\xff\xfe".to_vec();
    text.extend(lyrics.encode_utf16().flat_map(u16::to_le_bytes));
    let size = if version == 4 { size7(text.len()) } else { (text.len() as u32).to_be_bytes() };
    let whole = size7(frames + 10 + text.len());
    replace(file, &[b"ID3", &[version, 0, 0], &whole, &tag[..frames], b"USLT", &size, &[0, 0], &text, sound])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webui;

    async fn run(tool: &Path, args: &str, files: &[&Path]) -> Vec<u8> {
        let mut files = files.iter().map(|f| format!("file:{}", f.display()));
        let args = args.split(' ').map(|a| if a == "@" { files.next().unwrap() } else { a.into() }).collect();
        webui::run_tool(tool, args).await.unwrap()
    }

    /// Only where there's an ffmpeg to try it with.
    #[tokio::test]
    async fn lyrics_go_in_and_all_else_stays() {
        let (Some(ffmpeg), Some(ffprobe)) = (paths::look_path("ffmpeg"), paths::look_path("ffprobe")) else { return };
        let t = tempfile::tempdir().unwrap();
        let cover = t.path().join("c.jpg");
        run(&ffmpeg, "-loglevel error -f lavfi -i color=red:s=64x64 -frames:v 1 @", &[&cover]).await;
        // More than fits on a page, and letters of every kind.
        let lyrics = format!("drip\n{}மழை 🌧\nlast", "drop, drop\n".repeat(7000));
        for (ext, codec) in [("opus", "libopus"), ("ogg", "libvorbis"), ("mp3", "libmp3lame"), ("m4a", "aac"), ("flac", "flac")] {
            let file = t.path().join(format!("a.{ext}"));
            let plain = matches!(ext, "opus" | "ogg");
            let make = if plain {
                format!("-loglevel error -f lavfi -i sine=440:d=9 -c:a {codec} -metadata title=Rain @")
            } else {
                format!(
                    "-loglevel error -f lavfi -i sine=440:d=9 -i @ -map 0 -map 1 -c:a {codec} -c:v copy -disposition:v attached_pic -metadata title=Rain @"
                )
            };
            let both = [cover.as_path(), file.as_path()];
            run(&ffmpeg, &make, if plain { &both[1..] } else { &both }).await;
            let sound = async || run(&ffmpeg, "-loglevel error -i @ -map 0:a -c copy -f md5 -", &[&file]).await;
            let before = sound().await;
            let l = super::super::Lyrics { plain: lyrics.clone(), synced: String::new() };
            for _ in 0..2 {
                super::super::save(Some(&ffmpeg), &file, &l).await.unwrap();
            }
            assert!(before.starts_with(b"MD5=") && before == sound().await, "{ext}");
            let said = run(&ffprobe, "-v error -show_entries stream=codec_type:format_tags:stream_tags -of json @", &[&file]).await;
            let said = String::from_utf8(said).unwrap();
            let v: serde_json::Value = serde_json::from_str(&said).unwrap();
            let tags = [&v["format"]["tags"], &v["streams"][0]["tags"]].into_iter().filter_map(|t| t.as_object());
            let tags: Vec<_> =
                tags.flatten().filter(|(n, _)| n.to_lowercase().starts_with("lyrics")).map(|(_, v)| v.as_str().unwrap()).collect();
            assert_eq!(tags, [lyrics.as_str()], "{ext}");
            assert!(said.contains("Rain") && said.contains("\"video\"") != plain, "{ext}: {}", &said[..200]);
            run(&ffmpeg, "-v error -xerror -i @ -map 0:a -f null -", &[&file]).await;
            assert_eq!(of_ogg(&file), plain.then(|| lyrics.clone()), "{ext}");
        }
        let odd = t.path().join("odd.opus");
        fs::write(&odd, "OggS but not really").unwrap();
        assert!(in_ogg(&odd, "x").is_err() && fs::read(&odd).unwrap().len() == 19);
    }

    #[test]
    fn a_page_has_its_checksum() {
        let mut out = vec![];
        put(&Page { flags: 2, until: &[0; 8], stream: &[1, 2, 3, 4], number: 0, pieces: &[5], data: b"hello" }, &mut out);
        let was = out[22..26].to_vec();
        out[22..26].fill(0);
        assert_eq!(sum(&out).to_le_bytes(), was[..]);
        assert_eq!(sum(b"123456789"), 0x89a1897f);
    }
}
