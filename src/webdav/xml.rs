//! Reads a PROPFIND answer (RFC 4918 multistatus).

use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use quick_xml::{
    NsReader,
    escape::resolve_predefined_entity,
    events::Event,
    name::ResolveResult,
};

#[derive(Debug, Default, PartialEq)]
pub struct Found {
    /// As the server wrote it: usually percent-encoded, maybe a full URL.
    pub href: String,
    pub is_dir: bool,
    pub size: Option<i64>,
    pub modified: Option<SystemTime>,
}

#[derive(Default)]
struct Propstat {
    status: String,
    collection: bool,
    length: String,
    modified: String,
}

/// The resources in a multistatus body whose properties were found.
pub fn parse(body: &[u8]) -> Result<Vec<Found>> {
    let mut r = NsReader::from_reader(body);
    let mut out = vec![];
    let mut path: Vec<String> = vec![];
    let (mut href, mut found, mut stat) = (String::new(), None, Propstat::default());
    let mut multistatus = false;
    loop {
        let (ns, event) = r.read_resolved_event().context("malformed XML")?;
        // Prefixes vary between servers; what they stand for doesn't.
        let dav = matches!(ns, ResolveResult::Bound(n) if n.0 == b"DAV:");
        let mut open = |name: &[u8], stat: &mut Propstat| {
            let name = if dav { String::from_utf8_lossy(name).into_owned() } else { String::new() };
            multistatus |= path.is_empty() && name == "multistatus";
            if name == "collection" && path.last().is_some_and(|p| p == "resourcetype") {
                stat.collection = true;
            }
            name
        };
        match event {
            Event::Start(e) => {
                let name = open(e.local_name().as_ref(), &mut stat);
                match name.as_str() {
                    "response" => (href, found) = Default::default(),
                    "propstat" => stat = Propstat::default(),
                    _ => {}
                }
                path.push(name);
            }
            Event::Empty(e) => {
                open(e.local_name().as_ref(), &mut stat);
            }
            Event::End(_) => match path.pop().as_deref() {
                Some("propstat") if stat.status.contains("200") && found.is_none() => {
                    found = Some(Found {
                        href: String::new(),
                        is_dir: stat.collection,
                        size: stat.length.trim().parse().ok(),
                        modified: httpdate::parse_http_date(stat.modified.trim()).ok(),
                    });
                }
                Some("response") => {
                    out.extend(found.take().map(|f| Found { href: href.trim().to_string(), ..f }));
                }
                _ => {}
            },
            Event::Eof => break,
            text => {
                let text = match text {
                    Event::Text(t) => t.decode()?.into_owned(),
                    Event::CData(t) => t.decode()?.into_owned(),
                    Event::GeneralRef(e) => match e.resolve_char_ref()? {
                        Some(c) => c.to_string(),
                        None => resolve_predefined_entity(&e.decode()?).unwrap_or_default().to_string(),
                    },
                    _ => continue,
                };
                let parent = path.len().checked_sub(2).and_then(|i| path.get(i)).map(String::as_str);
                match (parent, path.last().map(String::as_str)) {
                    (Some("response"), Some("href")) => href.push_str(&text),
                    (Some("propstat"), Some("status")) => stat.status.push_str(&text),
                    (_, Some("getcontentlength")) => stat.length.push_str(&text),
                    (_, Some("getlastmodified")) => stat.modified.push_str(&text),
                    _ => {}
                }
            }
        }
    }
    if !multistatus {
        bail!("not a WebDAV multistatus answer");
    }
    Ok(out)
}
