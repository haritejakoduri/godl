//! Reads a programme guide in XMLTV. They run to hundreds of MB, for more
//! channels and days than anyone looks at, so it's read as it comes and
//! only what's wanted is passed on.

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read},
};

use anyhow::{Context, Result, bail};
use chrono::{FixedOffset, NaiveDateTime, TimeZone};
use quick_xml::{
    Reader,
    escape::resolve_predefined_entity,
    events::{BytesStart, Event},
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Show {
    /// The channel's ID in the guide.
    pub channel: String,
    /// In Unix time.
    pub start: i64,
    pub end: i64,
    pub title: String,
    pub about: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Channel {
    pub id: String,
    pub names: Vec<String>,
    pub icon: String,
}

pub enum Found {
    Channel(Channel),
    Show(Show),
}

const MAX_TITLE: usize = 200;
const MAX_ABOUT: usize = 500;
/// What a programme without an end lasts, if nothing follows it.
const USUAL: i64 = 3600;
/// Text longer than this isn't read into memory.
const MAX_TEXT: usize = 64 << 10;

/// "20261229173000 +0530", of which only the start has to be there.
fn time(s: &str) -> Option<i64> {
    let s = s.trim();
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    let full = format!("{:0<14}", s.get(..digits.min(14)).filter(|d| d.len() >= 8)?);
    let at = NaiveDateTime::parse_from_str(&full, "%Y%m%d%H%M%S").ok()?;
    let zone = s[digits..].trim();
    let offset = match zone.as_bytes() {
        [sign @ (b'+' | b'-'), rest @ ..] => {
            let n: String = rest.iter().filter(|b| b.is_ascii_digit()).map(|b| *b as char).collect();
            let n: i32 = n.get(..4)?.parse().ok()?;
            (n / 100 * 3600 + n % 100 * 60) * if *sign == b'-' { -1 } else { 1 }
        }
        _ => 0,
    };
    Some(FixedOffset::east_opt(offset)?.from_local_datetime(&at).single()?.timestamp())
}

fn attribute(e: &BytesStart, name: &[u8]) -> String {
    let found = e.attributes().with_checks(false).flatten().find(|a| a.key.as_ref() == name);
    let raw = found.map(|a| String::from_utf8_lossy(&a.value).into_owned()).unwrap_or_default();
    quick_xml::escape::unescape(&raw).map(|v| v.into_owned()).unwrap_or(raw).trim().into()
}

/// Reads all of it, telling `each` of every channel, and of every programme
/// that's on at some time from `from` to `to`. An error from `each` ends it.
pub fn read(src: impl Read, from: i64, to: i64, mut each: impl FnMut(Found) -> Result<()>) -> Result<()> {
    let mut src = BufReader::with_capacity(128 << 10, src);
    let zipped = src.fill_buf().context("reading the programme guide")?.starts_with(&[0x1f, 0x8b]);
    let src: Box<dyn BufRead + '_> =
        if zipped { Box::new(BufReader::with_capacity(128 << 10, flate2::bufread::MultiGzDecoder::new(src))) } else { Box::new(src) };
    let mut r = Reader::from_reader(src);
    r.config_mut().check_end_names = false;
    r.config_mut().allow_unmatched_ends = true;

    let (mut buf, mut text) = (vec![], String::new());
    let (mut channel, mut show): (Option<Channel>, Option<Show>) = (None, None);
    // Of each channel, the last programme whose end isn't told: it ends
    // when the next one starts.
    let mut open: HashMap<String, Show> = HashMap::new();
    let mut known = false;
    let keep = |s: &Show| s.end > from && s.start < to && s.end > s.start && !s.title.is_empty();
    loop {
        buf.clear();
        let event = match r.read_event_into(&mut buf) {
            Ok(e) => e,
            // Cut off, or broken further on. What came before is still right.
            Err(_) if known => break,
            Err(e) => return Err(e).context("this isn’t a programme guide"),
        };
        let begun = |e: &BytesStart, show: &mut Option<Show>, channel: &mut Option<Channel>| match e.local_name().as_ref() {
            b"programme" => {
                let start = time(&attribute(e, b"start")).unwrap_or_default();
                let end = time(&attribute(e, b"stop")).unwrap_or_default();
                *show = Some(Show { channel: attribute(e, b"channel"), start, end, ..Default::default() });
            }
            b"channel" => *channel = Some(Channel { id: attribute(e, b"id"), ..Default::default() }),
            b"icon" => {
                if let Some(c) = channel.as_mut().filter(|c| c.icon.is_empty()) {
                    c.icon = attribute(e, b"src");
                }
            }
            _ => {}
        };
        match event {
            Event::Start(e) => {
                known |= e.local_name().as_ref() == b"tv";
                begun(&e, &mut show, &mut channel);
                text.clear();
            }
            Event::Empty(e) => begun(&e, &mut show, &mut channel),
            Event::End(e) => {
                let said = text.trim();
                match e.local_name().as_ref() {
                    b"title" => {
                        if let Some(s) = show.as_mut().filter(|s| s.title.is_empty()) {
                            s.title = said.chars().take(MAX_TITLE).collect();
                        }
                    }
                    b"desc" => {
                        if let Some(s) = show.as_mut().filter(|s| s.about.is_empty()) {
                            s.about = said.chars().take(MAX_ABOUT).collect();
                        }
                    }
                    b"display-name" => {
                        if let Some(c) = channel.as_mut().filter(|c| c.names.len() < 8 && !said.is_empty()) {
                            c.names.push(said.into());
                        }
                    }
                    b"channel" => {
                        if let Some(c) = channel.take().filter(|c| !c.id.is_empty()) {
                            each(Found::Channel(c))?;
                        }
                    }
                    b"programme" => {
                        if let Some(s) = show.take().filter(|s| s.start > 0 && !s.channel.is_empty()) {
                            if let Some(mut before) = open.remove(&s.channel) {
                                before.end = s.start;
                                if keep(&before) {
                                    each(Found::Show(before))?;
                                }
                            }
                            if s.end == 0 {
                                open.insert(s.channel.clone(), s);
                            } else if keep(&s) {
                                each(Found::Show(s))?;
                            }
                        }
                    }
                    _ => {}
                }
                text.clear();
            }
            Event::Eof => break,
            _ if show.is_none() && channel.is_none() || text.len() > MAX_TEXT => {}
            Event::Text(t) => text.push_str(&String::from_utf8_lossy(&t)),
            Event::CData(t) => text.push_str(&String::from_utf8_lossy(&t)),
            Event::GeneralRef(e) => match e.resolve_char_ref() {
                Ok(Some(c)) => text.push(c),
                _ => text.push_str(resolve_predefined_entity(&String::from_utf8_lossy(&e)).unwrap_or_default()),
            },
            _ => {}
        }
    }
    if !known {
        bail!("this isn’t a programme guide");
    }
    for (_, mut s) in open {
        s.end = s.start + USUAL;
        if keep(&s) {
            each(Found::Show(s))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE tv SYSTEM "xmltv.dtd"><tv generator-info-name="x">
        <channel id="news.in"><display-name>City News</display-name><display-name>CN &amp; more</display-name><icon src="http://l.test/n.png?a=1&amp;b=2"/></channel>
        <programme start="20261229173000 +0530" stop="20261229180000 +0530" channel="news.in"><title lang="en">Bulletin &amp; weather</title><title>Other</title><desc><![CDATA[All <b>news</b>]]></desc></programme>
        <programme start="20261229180000 +0530" channel="news.in"><title>Weather</title></programme>
        <programme start="202612291815 +0530" stop="20261229190000 +0530" channel="news.in"><title>City tonight</title></programme>
        <programme start="20250101000000" stop="20250101010000" channel="news.in"><title>Long ago</title></programme>
        <programme start="junk" channel="news.in"><title>Junk</title></programme>
        <programme start="20261229120000" channel="b"><title>Alone</title></programme>
        </tv>"#;

    fn all(src: &[u8]) -> Result<(Vec<Channel>, Vec<Show>)> {
        let (mut c, mut s) = (vec![], vec![]);
        let from = time("20261229000000").unwrap();
        read(src, from, from + 86400, |f| {
            match f {
                Found::Channel(x) => c.push(x),
                Found::Show(x) => s.push(x),
            }
            Ok(())
        })?;
        Ok((c, s))
    }

    #[test]
    fn reads_channels_and_what_is_on() {
        let (c, s) = all(XML.as_bytes()).unwrap();
        assert_eq!((c.len(), c[0].names.as_slice()), (1, &["City News".to_string(), "CN & more".into()][..]));
        assert_eq!(c[0].icon, "http://l.test/n.png?a=1&b=2");
        let at = time("20261229120000 +0000").unwrap();
        let shown: Vec<_> = s.iter().map(|s| (s.title.as_str(), (s.start - at) / 60, (s.end - s.start) / 60)).collect();
        assert_eq!(shown, [("Bulletin & weather", 0, 30), ("Weather", 30, 15), ("City tonight", 45, 45), ("Alone", 0, 60)]);
        assert_eq!(s[0].about, "All <b>news</b>");

        let mut z = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        z.write_all(XML.as_bytes()).unwrap();
        assert_eq!(all(&z.finish().unwrap()).unwrap().1.len(), 4);
        // Cut off, it's as good as it goes.
        assert!((1..4).contains(&all(&XML.as_bytes()[..900]).unwrap().1.len()));
        assert!(all(b"<html><body>Sign in</body></html>").is_err() && all(b"not found").is_err() && all(b"").is_err());
    }

    #[test]
    fn times() {
        assert_eq!(time("20261229173000 +0530"), time("20261229120000 +0000"));
        assert_eq!(time("20261229173000 -01:00"), time("20261229183000"));
        assert_eq!((time("2026"), time(""), time("20269929")), (None, None, None));
    }
}
