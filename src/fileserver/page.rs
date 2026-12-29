//! The page at / of a shared folder: what's in it, to open, to choose from
//! and to download. It works as plain links and a form; its script only
//! makes that nicer, and adds and deletes.

use std::{
    collections::hash_map::DefaultHasher,
    fmt::Write as _,
    fs,
    hash::{Hash, Hasher},
    io,
    path::Path,
    sync::LazyLock,
    time::{Duration, Instant},
};

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use super::{Place, leads_up};
use crate::{folders::Private, format, httpserve::text, webui};

const CSS: &str = concat!(include_str!("../water.css"), include_str!("page.css"));
const JS: &str = include_str!("page.js");

/// Where the page's own files are. What's shared is never there: it's all
/// under /dav/.
pub const FILES: &str = "/-/";

/// Nothing but the page's own files. What's shared doesn't come under this:
/// it's opened by itself.
const POLICY: &str = "default-src 'none'; style-src 'self'; script-src 'self'; font-src 'self'; img-src 'self' data:; \
                      connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

/// A browser may keep the page's files, but not for another godl.
static VERSION: LazyLock<String> = LazyLock::new(|| {
    let mut h = DefaultHasher::new();
    (CSS, JS).hash(&mut h);
    format!("{:x}", h.finish())
});

pub fn file(name: &str) -> Response {
    let (kind, data) = match name {
        "page.css" => ("text/css; charset=utf-8", CSS.as_bytes()),
        "page.js" => ("text/javascript; charset=utf-8", JS.as_bytes()),
        // The same as godl's own page has.
        "font.woff2" | "font-ext.woff2" | "font-vi.woff2" | "icon-192.png" | "licenses.txt" => {
            webui::asset(name).expect("one of the web page's files")
        }
        _ => return text(StatusCode::NOT_FOUND, "not found"),
    };
    let headers =
        [(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "private, max-age=86400"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff")];
    (headers, data).into_response()
}

/// What a file is, by its name: the same kinds as on godl's own page, in
/// webui/static/app.js.
const KINDS: &[(&str, &str)] = &[
    ("film", "mkv mp4 m4v webm avi mov ts m2ts mpg mpeg wmv flv 3gp ogv vob"),
    ("note", "mp3 flac m4a m4b ogg opus oga wav aac wma aiff ape"),
    ("picture", "jpg jpeg png gif webp avif heic bmp tif tiff svg raw dng cr2 nef psd"),
    ("zip", "zip tar gz tgz bz2 xz txz zst 7z rar lz lz4 cab"),
    ("disc", "iso img dmg vhd vhdx vmdk qcow2 wim"),
    ("app", "exe msi deb rpm apk appimage flatpak snap pkg jar msix xapk"),
    ("doc", "pdf epub mobi azw3 txt md doc docx odt rtf xls xlsx ods csv ppt pptx odp html json xml srt vtt"),
];

/// What browsers play by themselves; the rest they save.
const PLAYS: &str = "mp4 m4v webm mp3 m4a ogg oga wav flac aac";

fn kind(name: &str) -> &'static str {
    KINDS.iter().find(|(_, exts)| has_ext(name, exts)).map_or("file", |(kind, _)| kind)
}

fn has_ext(name: &str, exts: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| exts.split(' ').any(|e| e.eq_ignore_ascii_case(ext)))
}

/// As people order names: "IMG_9" before "IMG_10", and "b" before "C".
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub enum Run {
    /// How many digits, and which: any number fits.
    Number(usize, String),
    Text(String),
}

pub fn order(name: &str) -> Vec<Run> {
    let mut runs = vec![];
    let mut rest = name;
    while let Some(first) = rest.chars().next() {
        let digits = first.is_ascii_digit();
        let end = rest.find(|c: char| c.is_ascii_digit() != digits).unwrap_or(rest.len());
        let (run, after) = rest.split_at(end);
        runs.push(if digits {
            let n = run.trim_start_matches('0');
            Run::Number(n.len(), n.into())
        } else {
            Run::Text(run.to_lowercase())
        });
        rest = after;
    }
    runs
}

/// Files, and how big they are together.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Sum {
    files: u64,
    bytes: u64,
}

impl Sum {
    fn add(&mut self, other: Sum) {
        self.files += other.files;
        self.bytes += other.bytes;
    }

    /// "214 files · 2.1 GiB"
    fn says(self) -> String {
        if self.files == 0 { "Empty".into() } else { format!("{} · {}", count(self.files, "file"), bytes(self.bytes)) }
    }
}

/// How many things the page looks at to say what folders hold, and for how
/// long. It does without knowing when there are more: nobody waits for that.
const LOOKS: usize = 20_000;
const LOOKS_FOR: Duration = Duration::from_millis(150);

struct Counter<'a> {
    private: &'a Private,
    left: usize,
    until: Instant,
}

impl Counter<'_> {
    /// What `dir` holds and all that's below it, as a zip of it would, or
    /// `None` if that's too much to look at or can't be.
    fn sum(&mut self, dir: &Path) -> Option<Sum> {
        let mut sum = Sum::default();
        for e in fs::read_dir(dir).ok()? {
            self.left = self.left.checked_sub(1).filter(|_| Instant::now() < self.until)?;
            let e = e.ok()?;
            if self.private.hides_entry(&e.path()) {
                continue;
            }
            let kind = e.file_type().ok()?;
            if kind.is_dir() {
                sum.add(self.sum(&e.path())?);
            } else if let Ok(m) = if kind.is_symlink() { fs::metadata(e.path()) } else { e.metadata() }
                && m.is_file()
            {
                sum.add(Sum { files: 1, bytes: m.len() });
            }
        }
        Some(sum)
    }
}

struct Entry {
    name: String,
    folder: bool,
    /// `None` where it isn't known.
    sum: Option<Sum>,
}

/// What's in `dir`: folders first, both as people order names.
fn list(place: &Place, dir: &Path) -> io::Result<Vec<Entry>> {
    let mut counter = Counter { private: &place.private, left: LOOKS, until: Instant::now() + LOOKS_FOR };
    let mut entries = vec![];
    for e in fs::read_dir(dir)?.flatten().filter(|e| !place.private.hides_entry(&e.path())) {
        // What a link leads to, or else the link itself.
        let m = fs::metadata(e.path()).or_else(|_| e.metadata()).ok();
        let folder = m.as_ref().is_some_and(|m| m.is_dir());
        let sum = (!folder).then(|| Sum { files: 1, bytes: m.map_or(0, |m| m.len()) });
        entries.push(Entry { name: e.file_name().to_string_lossy().into_owned(), folder, sum });
    }
    entries.sort_by_cached_key(|e| (!e.folder, order(&e.name), e.name.clone()));
    for e in entries.iter_mut().filter(|e| e.folder) {
        let path = dir.join(&e.name);
        // One that leads back up is never all counted.
        e.sum = if leads_up(&path, &place.root) { None } else { counter.sum(&path) };
    }
    Ok(entries)
}

/// The page for `dir`, which comes straight from the client. `write` is
/// whether others may change what's in it.
pub(super) fn show(place: &Place, dir: &str, write: bool) -> Response {
    let root = place.root.as_path();
    let Some(abs) = place.find(dir) else {
        return sorry(root, StatusCode::BAD_REQUEST, "That isn’t in this folder.");
    };
    match list(place, &abs) {
        Ok(entries) => Page { root, dir, write, id: &place.id }.draw(&entries),
        Err(e) if e.kind() == io::ErrorKind::NotFound => sorry(root, StatusCode::NOT_FOUND, "It was moved, renamed or deleted."),
        Err(e) => sorry(root, StatusCode::NOT_FOUND, &format!("It can’t be opened: {e}")),
    }
}

struct Page<'a> {
    root: &'a Path,
    dir: &'a str,
    write: bool,
    id: &'a str,
}

/// What's put into page.html, already escaped.
#[derive(Default)]
struct Parts {
    title: String,
    class: &'static str,
    dir: String,
    id: String,
    from: String,
    add: &'static str,
    sum: String,
    all: &'static str,
    list: String,
    dock: String,
}

impl Parts {
    fn answer(self, status: StatusCode) -> Response {
        let Self { title, class, dir, id, from, add, sum, all, list, dock } = self;
        let long = if title.chars().count() > 24 { " class=\"long\"" } else { "" };
        let page = format!(
            include_str!("page.html"),
            title = title,
            class = class,
            dir = dir,
            id = id,
            from = from,
            add = add,
            long = long,
            sum = sum,
            all = all,
            list = list,
            dock = dock,
            version = *VERSION
        );
        let headers = [
            (header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY)),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
            (header::REFERRER_POLICY, HeaderValue::from_static("no-referrer")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ];
        (status, headers, Html(page)).into_response()
    }
}

impl Page<'_> {
    fn draw(&self, entries: &[Entry]) -> Response {
        let dir = self.dir;
        let folders = entries.iter().filter(|e| e.folder).count();
        let files = entries.len() - folders;
        let total = entries.iter().try_fold(Sum::default(), |mut all, e| {
            all.add(e.sum?);
            Some(all)
        });
        let sum = match total {
            _ if entries.is_empty() => "Empty".into(),
            Some(t) if t.files > 0 => t.says(),
            _ => {
                let here = [(folders, "folder"), (files, "file")];
                let here: Vec<_> = here.iter().filter(|(n, _)| *n > 0).map(|(n, what)| count(*n as u64, what)).collect();
                here.join(" · ")
            }
        };
        let mut p = Parts {
            title: escape(&match dir.rsplit('/').next() {
                Some("") | None => name(self.root),
                Some(name) => name.into(),
            }),
            class: if entries.len() > 200 { "many" } else { "" },
            dir: escape(dir),
            id: self.id.into(),
            from: self.way(),
            add: if self.write { ADD } else { "" },
            sum,
            ..Default::default()
        };
        if entries.is_empty() {
            p.list = "<div class=\"gl none\"><h2>Nothing in it yet</h2></div>".into();
        } else {
            p.all = "<button type=\"button\" class=\"quiet lone\" id=\"all\">All</button>";
            p.list = self.rows(entries);
            p.dock = self.dock(total);
        }
        p.answer(StatusCode::OK)
    }

    /// Where this is: in a folder within, each one above is a link.
    fn way(&self) -> String {
        let Some((up, _)) = self.dir.rsplit_once('/').or((!self.dir.is_empty()).then_some(("", ""))) else {
            return SHARED.into();
        };
        let mut way = format!(
            "<a class=\"rb gl\" href=\"/?dir={}\" aria-label=\"Up one folder\">{BACK}</a><p class=\"way\"><a href=\"/\">{}</a>",
            encode(up),
            escape(&name(self.root))
        );
        let mut path = String::new();
        for part in up.split('/').filter(|p| !p.is_empty()) {
            path += &format!("{}{part}", if path.is_empty() { "" } else { "/" });
            let _ = write!(way, " / <a href=\"/?dir={}\">{}</a>", encode(&path), escape(part));
        }
        way + "</p>"
    }

    fn rows(&self, entries: &[Entry]) -> String {
        let mut rows = String::from("<ul class=\"gl rows two\">\n");
        for e in entries {
            let path = if self.dir.is_empty() { e.name.clone() } else { format!("{}/{}", self.dir, e.name) };
            let (name, value, link) = (escape(&e.name), escape(&path), encode(&path));
            let (kind, class, link) = match e.folder {
                true => ("folder", "x in-to", format!("/?dir={link}")),
                false => (kind(&e.name), if has_ext(&e.name, PLAYS) { "x play" } else { "x" }, format!("/dav/{link}")),
            };
            let says = match e.sum {
                Some(s) if e.folder => s.says(),
                Some(s) => bytes(s.bytes),
                None => "Folder".into(),
            };
            let size = e.sum.map_or(String::new(), |s| format!(" data-n=\"{}\"", s.bytes));
            // Cut short, it's still to be read by pointing at it.
            let title = if e.name.chars().count() > 60 { format!(" title=\"{name}\"") } else { String::new() };
            let _ = writeln!(
                rows,
                "<li class=\"row\"><i class=\"t {kind}\"></i><a class=\"{class}\" href=\"{link}\"{title}><b>{name}</b><span>{says}</span></a>\
                 <label class=\"mark\"><input type=\"checkbox\" name=\"f\" value=\"{value}\"{size} aria-label=\"Choose {name}\"><i class=\"tick\"></i></label></li>"
            );
        }
        rows + "</ul>"
    }

    fn dock(&self, total: Option<Sum>) -> String {
        let whole = total.map_or("As one zip".into(), |t| format!("{}, as one zip", bytes(t.bytes)));
        let delete = if self.write { DELETE } else { "" };
        format!(
            "<div class=\"gl dock\" role=\"group\" aria-label=\"Download\">{NONE}<p class=\"lone\" aria-live=\"polite\"><b id=\"what\">Everything</b>\
             <span id=\"how\" data-whole=\"{whole}\">{whole}</span></p><p class=\"plain\"><b>Everything</b><span>or what you tick, as one zip</span></p>\
             {delete}<button type=\"submit\" class=\"cta\">Download</button></div>"
        )
    }
}

/// What's asked for isn't there.
fn sorry(root: &Path, status: StatusCode, why: &str) -> Response {
    let top = escape(&name(root));
    let parts = Parts {
        title: "Not here".into(),
        from: SHARED.into(),
        list: format!(
            "<div class=\"gl none\"><h2>This folder isn’t here</h2><p>{}</p><a class=\"chip\" href=\"/\">Go to “{top}”</a></div>",
            escape(why)
        ),
        ..Default::default()
    };
    parts.answer(status)
}

/// What a shared folder is called.
pub fn name(root: &Path) -> String {
    root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned())
}

fn count(n: u64, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Never apart at the end of a line.
fn bytes(n: u64) -> String {
    format::bytes(n as i64).replace(' ', "\u{a0}")
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

const IN_PATH: &AsciiSet = &NON_ALPHANUMERIC.remove(b'/').remove(b'-').remove(b'.').remove(b'_').remove(b'~');

fn encode(path: &str) -> impl std::fmt::Display {
    utf8_percent_encode(path, IN_PATH)
}

const SHARED: &str = r##"<svg class="i mark-of" viewBox="0 0 64 64" aria-hidden="true"><path fill="none" stroke="currentColor" stroke-width="8.5" stroke-linecap="round" stroke-linejoin="round" d="M32 7v27M19.5 23.5 32 36l12.5-12.5"/><path fill="none" stroke="currentColor" stroke-width="7.5" stroke-linecap="round" d="M9 51c5.75 0 5.75-4 11.5-4s5.75 4 11.5 4 5.75-4 11.5-4 5.75 4 11.5 4"/></svg><p>Shared with you</p>"##;
const ADD: &str = r##"<label class="chip gl filebtn lone" id="add"><svg class="i" viewBox="0 -960 960 960" aria-hidden="true"><path d="M445.93-445.93H228.09q-14.43 0-24.25-9.88-9.82-9.87-9.82-24.37 0-14.49 9.82-24.19 9.82-9.7 24.25-9.7h217.84v-217.84q0-14.43 9.88-24.37 9.87-9.94 24.37-9.94 14.49 0 24.19 9.94 9.7 9.94 9.7 24.37v217.84h217.84q14.43 0 24.37 9.88 9.94 9.87 9.94 24.37 0 14.49-9.94 24.19-9.94 9.7-24.37 9.7H514.07v217.84q0 14.43-9.88 24.25-9.87 9.82-24.37 9.82-14.49 0-24.19-9.82-9.7-9.82-9.7-24.25v-217.84Z"/></svg>Add files<input type="file" id="files" multiple></label>"##;
const NONE: &str = r##"<button type="button" class="rb lone" id="none" aria-label="Choose none" title="Choose none" hidden><svg class="i" viewBox="0 -960 960 960" aria-hidden="true"><path d="M480-432.26 272.87-225.13q-10.2 10.2-23.87 10.2-13.67 0-23.87-10.2-10.2-10.2-10.2-23.87 0-13.67 10.2-23.87L432.26-480 225.13-687.13q-10.2-10.2-10.2-23.87 0-13.67 10.2-23.87 10.2-10.2 23.87-10.2 13.67 0 23.87 10.2L480-527.74l207.13-207.13q10.2-10.2 23.87-10.2 13.67 0 23.87 10.2 10.2 10.2 10.2 23.87 0 13.67-10.2 23.87L527.74-480l207.13 207.13q10.2 10.2 10.2 23.87 0 13.67-10.2 23.87-10.2 10.2-23.87 10.2-13.67 0-23.87-10.2L480-432.26Z"/></svg></button>"##;
const DELETE: &str = r##"<button type="button" class="rb lone" id="delete" aria-label="Delete" title="Delete" hidden><svg class="i" viewBox="0 -960 960 960" aria-hidden="true"><path d="M259.09-114.02q-28.45 0-48.41-19.89-19.96-19.89-19.96-48.24v-565.94h-11q-14.43 0-24.25-9.87t-9.82-24.37q0-14.5 9.82-24.19 9.82-9.7 24.25-9.7h164.21q0-14.67 9.83-24.49 9.82-9.81 24.24-9.81h203.76q14.42 0 24.25 9.95 9.82 9.96 9.82 24.35h164.45q14.43 0 24.25 9.87t9.82 24.37q0 14.5-9.82 24.2-9.82 9.69-24.25 9.69h-11v565.94q0 28.35-19.96 48.24t-48.41 19.89H259.09Zm159.77-161.47q9.1-9.26 9.1-22.66v-335.18q0-13.4-9.28-22.65-9.27-9.26-22.93-9.26t-22.76 9.26q-9.1 9.25-9.1 22.65v335.18q0 13.4 9.27 22.66 9.28 9.25 22.94 9.25 13.66 0 22.76-9.25Zm168.27 0q9.22-9.26 9.22-22.66v-335.18q0-13.4-9.37-22.65-9.37-9.26-22.93-9.26-13.57 0-22.79 9.26-9.22 9.25-9.22 22.65v335.18q0 13.4 9.44 22.66 9.44 9.25 22.94 9.25 13.49 0 22.71-9.25Z"/></svg></button>"##;
const BACK: &str = r##"<svg class="i" viewBox="0 -960 960 960" aria-hidden="true"><path d="m283.8-445.93 220.07 220.06q10.2 10.22 10.31 24 .12 13.78-10.07 24.08-10.2 10.33-24.07 10.21-13.87-.12-24.15-10.31l-278-278q-5.46-5.52-7.94-11.48-2.49-5.97-2.49-12.66t2.49-12.63q2.48-5.95 7.94-11.45l278.24-278.24q10.55-10.19 24.17-10.19 13.61 0 23.81 10.19 10.19 10.44 10.19 24.09 0 13.66-10.19 23.89L283.8-514.07h488.11q14.65 0 24.48 9.7t9.83 24.37q0 14.67-9.83 24.37-9.83 9.7-24.48 9.7H283.8Z"/></svg>"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, files: &[(&str, usize)]) {
        for (name, size) in files {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![b'x'; *size]).unwrap();
        }
    }

    async fn page(root: &Path, dir: &str) -> String {
        let body = show(&Place::of(root.into(), Private::default()), dir, false).into_body();
        String::from_utf8(axum::body::to_bytes(body, usize::MAX).await.unwrap().to_vec()).unwrap()
    }

    #[test]
    fn it_works_in_old_browsers() {
        crate::testutil::works_in_old_browsers(CSS, JS);
    }

    #[test]
    fn names_are_in_the_order_people_expect() {
        let mut names = ["b", "IMG_10.jpg", "img_9.jpg", "IMG_010.jpg", "C", "a", "2", "10", "9 lives", "99999999999999999999999", "é"];
        names.sort_by_cached_key(|n| order(n));
        assert_eq!(names, ["2", "9 lives", "10", "99999999999999999999999", "a", "b", "C", "img_9.jpg", "IMG_10.jpg", "IMG_010.jpg", "é"]);
    }

    /// The tiles mean the same on both pages.
    #[test]
    fn kinds_are_those_of_the_main_page() {
        let (_, js) = webui::asset("app.js").unwrap();
        let js = std::str::from_utf8(js).unwrap();
        for (kind, exts) in KINDS {
            assert!(js.contains(&format!("\n  {kind}: '{exts}',\n")), "{kind}");
            assert!(CSS.contains(&format!(".{kind} {{ background-color:")), "{kind}");
        }
        assert_eq!(
            [kind("A film.MKV"), kind("notes"), kind("x.tar.gz"), kind(".jpg"), kind("a.b")],
            ["film", "file", "zip", "picture", "file"]
        );
    }

    #[tokio::test]
    async fn it_says_whats_in_a_folder() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("Tom & Jerry");
        fs::create_dir(&root).unwrap();
        assert!(page(&root, "").await.contains("<h2>Nothing in it yet</h2>"));
        write(&root, &[("a/1.jpg", 2048), ("a/deep/er/2.jpg", 1024), ("{list}.mp4", 5), ("b.mkv", 0)]);
        let top = page(&root, "").await;
        for want in [
            "<title>Tom &amp; Jerry</title>",
            "<h1>Tom &amp; Jerry</h1>",
            "<p>4 files · 3.0\u{a0}KiB</p>",
            "<b>a</b><span>2 files · 3.0\u{a0}KiB</span>",
            "<i class=\"t film\"></i><a class=\"x play\" href=\"/dav/%7Blist%7D.mp4\"><b>{list}.mp4</b><span>5\u{a0}B</span>",
            "<i class=\"t film\"></i><a class=\"x\" href=\"/dav/b.mkv\">",
            ">3.0\u{a0}KiB, as one zip</span>",
        ] {
            assert!(top.contains(want), "{want}");
        }
        assert!(page(&root, "a/deep").await.contains("<h1>deep</h1>\n<div class=\"sum\"><p>1 file · 1.0\u{a0}KiB</p>"));
        fs::remove_file(root.join("a/deep/er/2.jpg")).unwrap();
        assert!(page(&root, "a/deep").await.contains("<p>1 folder</p>"));
    }

    #[tokio::test]
    async fn it_does_without_what_would_take_long() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), &[("a/1", 1), ("a/2", 1), ("b/1", 1), ("c", 1)]);
        let count =
            |left, secs| Counter { private: &Private::default(), left, until: Instant::now() + Duration::from_secs(secs) }.sum(d.path());
        assert_eq!(count(LOOKS, 60), Some(Sum { files: 4, bytes: 4 }));
        assert_eq!((count(5, 60), count(LOOKS, 0)), (None, None));
        // Nor does it go round in circles.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("..", d.path().join("b/loop")).unwrap();
            assert_eq!(count(LOOKS, 60), Some(Sum { files: 4, bytes: 4 }));
            let b = page(d.path(), "b").await;
            assert!(
                b.contains("<b>loop</b><span>Folder</span>") && b.contains("<p>1 folder · 1 file</p>") && b.contains(">As one zip</span>")
            );
        }
    }
}
