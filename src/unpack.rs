//! Unpacking a ZIP, RAR or 7z that's been downloaded. What's in one comes
//! from anywhere: nothing it says may write outside the folder it's given,
//! make a link, or fill the disk with a few KB blown up.

use std::{
    collections::HashSet,
    ffi::OsStr,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail};
pub use rars::ReadCancellation as Stop;

use crate::{
    canceled::{self, Canceled},
    paths,
};

/// More than this many times its own size isn't an archive anyone made to be
/// useful. Small ones may come to [`ALWAYS_FINE`].
const MOST_TIMES: u64 = 250;
const ALWAYS_FINE: u64 = 2 << 30;
const MOST_FILES: usize = 200_000;
/// For what an archive needs to be read: its dictionary, mostly.
const MEMORY: u64 = if cfg!(target_pointer_width = "32") { 128 << 20 } else { 1 << 30 };

fn extension(p: &Path) -> String {
    p.extension().and_then(OsStr::to_str).unwrap_or_default().to_lowercase()
}

/// Whether it's an archive to unpack: of one in parts, the first.
pub fn is_archive(p: &Path) -> bool {
    match extension(p).as_str() {
        "zip" | "7z" => true,
        "rar" => rars::volume_name::parse(p).and_then(|v| v.index).is_none_or(|i| i == 0),
        _ => false,
    }
}

/// The archive a file is or belongs to, by its first part, if that's here.
pub fn first(p: &Path) -> Option<PathBuf> {
    if is_archive(p) { Some(p.into()) } else { rars::volume_name::find_first(p).filter(|f| is_archive(f)) }
}

/// Whether two files are parts of one archive, by their names.
pub fn same_set(a: &Path, b: &Path) -> bool {
    use rars::volume_name::parse;
    a != b && a.parent() == b.parent() && parse(a).zip(parse(b)).is_some_and(|(a, b)| a.base == b.base && a.naming == b.naming)
}

/// An archive's files: itself, or all its parts.
pub fn parts(p: &Path) -> Vec<PathBuf> {
    if extension(p) == "rar" { rars::volume_name::find_set(p) } else { vec![p.into()] }
}

/// What it's called without its extension, nor "part1".
fn stem(p: &Path) -> String {
    let stem = p.file_stem().unwrap_or_default().to_string_lossy();
    let part = |end: &str| end.strip_prefix("part").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let stem = match stem.rsplit_once('.') {
        Some((before, end)) if extension(p) == "rar" && part(&end.to_lowercase()) => before,
        _ => &stem,
    };
    // Windows can't have one that ends in either.
    match stem.trim_end_matches([' ', '.']) {
        "" => "Unpacked".into(),
        s => s.into(),
    }
}

/// Where it's unpacked before it's whole. The same each time, so that what
/// was cut off is found and cleared away.
pub fn workshop(p: &Path) -> PathBuf {
    p.with_file_name(format!(".{}.unpacking", stem(p)))
}

/// Unpacks an archive into a folder of its own beside it, and answers with
/// that. `tell` hears how much of it is done, in hundredths.
///
/// If it needs a password, each of those is tried. That none of them fits
/// shows in [`is_locked`].
pub fn unpack(archive: &Path, passwords: &[String], stop: &Stop, tell: &mut dyn FnMut(u64)) -> Result<PathBuf> {
    let mut done = open(archive, None, stop, tell);
    for p in passwords {
        if !done.as_ref().is_err_and(is_locked) || stop.is_cancelled() {
            break;
        }
        // With a wrong one, some look damaged rather than locked.
        done = open(archive, Some(p), stop, tell).map_err(|e| if canceled::is_canceled(&e) || no_room(&e) { e } else { Locked.into() });
    }
    done
}

/// What an error says when an archive needs a password that godl hasn't got.
#[derive(Debug)]
struct Locked;
impl std::error::Error for Locked {}
impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(LOCKED)
    }
}

pub fn is_locked(e: &anyhow::Error) -> bool {
    e.is::<Locked>()
}

fn no_room(e: &anyhow::Error) -> bool {
    e.chain().filter_map(|e| e.downcast_ref::<io::Error>()).any(|e| e.kind() == io::ErrorKind::StorageFull)
}

fn open(archive: &Path, password: Option<&str>, stop: &Stop, tell: &mut dyn FnMut(u64)) -> Result<PathBuf> {
    let shop = workshop(archive);
    clear(&shop)?;
    fs::create_dir(&shop).with_context(|| format!("creating {}", shop.display()))?;
    let done = match extension(archive).as_str() {
        "zip" => zip(archive, password, &shop, stop, tell),
        "7z" => seven(archive, password, &shop, stop, tell),
        _ => rar(archive, password, &shop, stop),
    };
    let done = done.and_then(|()| settle(archive, &shop));
    if done.is_err() {
        let _ = clear(&shop);
    }
    if stop.is_cancelled() && done.is_err() { Err(Canceled.into()) } else { done }
}

fn clear(shop: &Path) -> Result<()> {
    match fs::remove_dir_all(shop) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e).with_context(|| format!("clearing {}", shop.display())),
        _ => Ok(()),
    }
}

/// Gives what was unpacked its place and name. A single folder is taken as
/// it is, and not put into another.
fn settle(archive: &Path, shop: &Path) -> Result<PathBuf> {
    let inside: Vec<_> = fs::read_dir(shop)?.take(2).collect::<io::Result<_>>()?;
    let (from, name) = match &inside[..] {
        [] => bail!("there’s nothing in it"),
        [one] if one.file_type()?.is_dir() => (one.path(), one.file_name().to_string_lossy().into_owned()),
        _ => (shop.to_path_buf(), stem(archive)),
    };
    let mut to = archive.with_file_name(&name);
    for n in 2.. {
        if fs::symlink_metadata(&to).is_err() {
            break;
        }
        to = archive.with_file_name(format!("{name} ({n})"));
    }
    fs::rename(&from, &to).with_context(|| format!("naming {}", to.display()))?;
    clear(shop)?;
    Ok(to)
}

/// The path a name in an archive means, if there's one inside its folder.
fn inside(name: &str) -> Option<PathBuf> {
    let parts: Vec<_> = name.split(['/', '\\']).filter(|p| !matches!(*p, "" | ".")).collect();
    if parts.is_empty() || parts.contains(&"..") || name.contains('\0') || parts[0] == "__MACOSX" {
        return None;
    }
    let path: PathBuf = paths::usable(&parts.join("/")).split('/').collect();
    // Whatever this system makes of it.
    path.components().all(|c| matches!(c, std::path::Component::Normal(_))).then_some(path)
}

/// Writes an archive's files, up to as much as it may come to.
struct Out<'a> {
    shop: &'a Path,
    stop: &'a Stop,
    tell: &'a mut dyn FnMut(u64),
    made: HashSet<PathBuf>,
    done: u64,
    total: u64,
    left: u64,
    said: u64,
}

fn most(archive: &Path) -> Result<u64> {
    Ok((archive.metadata()?.len().saturating_mul(MOST_TIMES)).max(ALWAYS_FINE))
}

impl<'a> Out<'a> {
    fn new(archive: &Path, shop: &'a Path, stop: &'a Stop, tell: &'a mut dyn FnMut(u64), files: usize, total: u64) -> Result<Self> {
        let left = most(archive)?;
        if files > MOST_FILES || total > left {
            bail!("it would come to far more than is likely to be meant");
        }
        Ok(Self { shop, stop, tell, made: HashSet::new(), done: 0, total, left, said: 0 })
    }

    fn folder(&mut self, dir: &Path) -> io::Result<()> {
        if !self.made.contains(dir) {
            fs::create_dir_all(self.shop.join(dir))?;
            self.made.insert(dir.into());
        }
        Ok(())
    }

    fn file(&mut self, name: &str, from: &mut dyn Read, mode: Option<u32>) -> io::Result<()> {
        let Some(path) = inside(name) else { return Ok(()) };
        self.folder(path.parent().unwrap_or(Path::new("")))?;
        // One that's in it twice is the later one.
        let mut to = BufWriter::with_capacity(256 << 10, File::create(self.shop.join(&path))?);
        let mut buf = vec![0; 256 << 10];
        loop {
            if self.stop.is_cancelled() {
                return Err(io::Error::other("canceled"));
            }
            let n = match from.read(&mut buf) {
                Ok(0) => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                n => n?,
            };
            self.left = self.left.checked_sub(n as u64).ok_or_else(|| io::Error::other("it’s far larger than it says"))?;
            to.write_all(&buf[..n])?;
            self.done += n as u64;
            let part = (self.done * 100).checked_div(self.total).unwrap_or(0).min(100);
            if part != self.said {
                self.said = part;
                (self.tell)(part);
            }
        }
        let _file = to.into_inner().map_err(|e| e.into_error())?;
        // Programs stay programs. A phone has no such thing.
        #[cfg(all(unix, not(target_os = "android")))]
        if mode.is_some_and(|m| m & 0o111 != 0) {
            use std::os::unix::fs::PermissionsExt;
            let m = _file.metadata()?.permissions().mode();
            _file.set_permissions(fs::Permissions::from_mode(m | (m & 0o444) >> 2))?;
        }
        let _ = mode;
        Ok(())
    }
}

pub const LOCKED: &str = "it needs a password";

fn zip(archive: &Path, password: Option<&str>, shop: &Path, stop: &Stop, tell: &mut dyn FnMut(u64)) -> Result<()> {
    let mut z = ::zip::ZipArchive::new(BufReader::new(File::open(archive)?)).map_err(|e| match e {
        ::zip::result::ZipError::Io(e) => anyhow!(e).context("it can’t be read"),
        _ => anyhow!("it’s damaged, or no archive at all"),
    })?;
    let total = (0..z.len()).map(|i| z.by_index_raw(i).map_or(0, |f| f.size())).fold(0, u64::saturating_add);
    let mut out = Out::new(archive, shop, stop, tell, z.len(), total)?;
    for i in 0..z.len() {
        let f = z.by_index_raw(i)?;
        let name = f.name().map_or_else(|_| String::from_utf8_lossy(f.name_raw()).into(), |n| n.into_owned());
        let (locked, dir, link, mode) = (f.encrypted(), f.is_dir(), f.is_symlink(), f.unix_mode());
        drop(f);
        if locked && password.is_none() {
            return Err(Locked.into());
        }
        if link {
            continue;
        }
        if dir {
            if let Some(d) = inside(&name) {
                out.folder(&d)?;
            }
            continue;
        }
        let how = ::zip::read::ZipReadOptions::new().password(password.filter(|_| locked).map(str::as_bytes));
        out.file(&name, &mut z.by_index_with_options(i, how)?, mode).with_context(|| format!("unpacking {name}"))?;
    }
    Ok(())
}

fn seven(archive: &Path, password: Option<&str>, shop: &Path, stop: &Stop, tell: &mut dyn FnMut(u64)) -> Result<()> {
    use sevenz_rust2::{ArchiveReader, Error, Password};
    let plain = |e: Error| match e {
        Error::PasswordRequired | Error::MaybeBadPassword(_) => Locked.into(),
        e => anyhow::Error::from(e),
    };
    let file = BufReader::new(File::open(archive)?);
    let mut z = ArchiveReader::new_with_memory_limit(file, password.map_or_else(Password::empty, Password::from), (MEMORY >> 10) as usize)
        .map_err(plain)?;
    let total = z.archive().files.iter().map(|f| f.size()).fold(0, u64::saturating_add);
    let mut out = Out::new(archive, shop, stop, tell, z.archive().files.len(), total)?;
    let each = |e: &sevenz_rust2::ArchiveEntry, from: &mut dyn Read| {
        let mode = (e.has_windows_attributes && e.windows_attributes & 0x8000 != 0).then_some(e.windows_attributes >> 16);
        if e.is_directory() {
            if let Some(d) = inside(e.name()) {
                out.folder(&d)?;
            }
        } else if mode.is_none_or(|m| m & 0o170000 != 0o120000) {
            out.file(e.name(), from, mode)?;
        }
        Ok(true)
    };
    z.for_each_entries(each).map_err(plain)
}

fn rar(archive: &Path, password: Option<&str>, shop: &Path, stop: &Stop) -> Result<()> {
    use rars::{ArchiveReadOptions, ArchiveReader, ErrorKind, ExtractDirOptions, SymlinkPolicy};
    let plain = |e: rars::Error| match e.kind() {
        ErrorKind::PasswordRequired | ErrorKind::BadPassword => Locked.into(),
        _ => anyhow::Error::from(e),
    };
    let parts = parts(archive);
    let read = ArchiveReadOptions::with_optional_password(password.map(str::as_bytes))
        .with_cancellation(stop)
        .with_max_header_count(MOST_FILES as u64)
        .with_max_reader_workspace_bytes(MEMORY)
        .with_max_total_output_bytes(parts.iter().map(|p| most(p)).sum::<Result<u64>>()?);
    let volumes = parts.iter().map(|p| ArchiveReader::read_path_with_options(p, read)).collect::<rars::Result<Vec<_>>>().map_err(plain)?;
    let phone = cfg!(target_os = "android");
    let how = ExtractDirOptions::new()
        .with_read_options(read)
        .with_symlinks(SymlinkPolicy::Skip)
        .with_restore_times(!phone)
        .with_restore_modes(false);
    rars::extract_volumes_to_dir(&volumes, shop, &how).map_err(plain)?;
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use std::io::Cursor;

    use rars::{ArchiveVersion, Builder};
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, NtTime, Password};
    use zip::{ZipWriter, write::SimpleFileOptions};

    use super::*;

    type Files<'a> = &'a [(&'a str, &'a [u8])];

    pub fn a_zip(files: Files) -> Vec<u8> {
        let mut z = ZipWriter::new(Cursor::new(vec![]));
        for (name, data) in files {
            z.start_file(*name, SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    /// One with a password, as they are made now.
    pub fn a_locked_zip(name: &str, data: &[u8], password: &str) -> Vec<u8> {
        let mut z = ZipWriter::new(Cursor::new(vec![]));
        z.start_file(name, SimpleFileOptions::default().with_aes_encryption(zip::AesMode::Aes256, password)).unwrap();
        z.write_all(data).unwrap();
        z.finish().unwrap().into_inner()
    }

    fn a_7z(files: Files) -> Vec<u8> {
        let mut z = ArchiveWriter::new(Cursor::new(vec![])).unwrap();
        for (name, data) in files {
            let e = ArchiveEntry { last_modified_date: NtTime::now(), ..ArchiveEntry::new_file(name) };
            z.push_archive_entry(e, Some(*data)).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    fn a_rar(version: ArchiveVersion, files: Files, part: Option<usize>, password: Option<&str>) -> Vec<Vec<u8>> {
        let mut b = Builder::new(version).store(part.is_some()).volume_size(part).password(password.map(|p| p.as_bytes().to_vec()));
        for (name, data) in files {
            b.add_bytes(name.as_bytes().to_vec(), data.to_vec(), None, None).unwrap();
        }
        if part.is_some() {
            return b.build_volumes(None).unwrap();
        }
        let f = tempfile::NamedTempFile::new().unwrap();
        b.write_to_path(f.path(), None).unwrap();
        vec![fs::read(f.path()).unwrap()]
    }

    struct Dir(tempfile::TempDir);
    impl Dir {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }
        fn put(&self, name: &str, data: &[u8]) -> PathBuf {
            let p = self.0.path().join(name);
            fs::write(&p, data).unwrap();
            p
        }
        /// All that's there, folders' contents included.
        fn all(&self) -> Vec<String> {
            let mut found = vec![];
            let mut todo = vec![self.0.path().to_path_buf()];
            while let Some(d) = todo.pop() {
                for e in fs::read_dir(d).unwrap().flatten() {
                    if e.file_type().unwrap().is_dir() {
                        todo.push(e.path());
                    } else {
                        found.push(e.path().strip_prefix(self.0.path()).unwrap().to_string_lossy().replace('\\', "/"));
                    }
                }
            }
            found.sort();
            found
        }
    }

    fn now(p: &Path) -> Result<PathBuf> {
        unpack(p, &[], &Stop::new(), &mut |_| {})
    }

    #[test]
    fn unpacks_each_kind_into_a_folder_of_its_name() {
        let long = vec![7; 300_000];
        let files: Files = &[("one.txt", b"1"), ("in/two.bin", &long), ("ज़/३.txt", b"3")];
        let kinds = [
            ("a.zip", a_zip(files)),
            ("b.7z", a_7z(files)),
            ("c.rar", a_rar(ArchiveVersion::Rar50, files, None, None).remove(0)),
            ("d.part1.RAR", a_rar(ArchiveVersion::Rar29, &files[..2], None, None).remove(0)),
        ];
        for (name, data) in kinds {
            let d = Dir::new();
            let mut heard = vec![];
            let to = unpack(&d.put(name, &data), &[], &Stop::new(), &mut |n| heard.push(n)).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert_eq!(to, d.0.path().join(&name[..1]), "{name}");
            assert_eq!(fs::read(to.join("in").join("two.bin")).unwrap(), long, "{name}");
            assert!(heard.is_sorted() && heard.last().is_none_or(|n| *n == 100), "{name}: {heard:?}");
            assert_eq!(d.all().len(), if name.starts_with('d') { 3 } else { 4 }, "{:?}", d.all());
        }
    }

    #[test]
    fn a_single_folder_is_taken_as_it_is_and_nothing_is_written_over() {
        let d = Dir::new();
        d.put("Album", b"in the way");
        let p = d.put("download.zip", &a_zip(&[("Album/1.mp3", b"la")]));
        assert_eq!(now(&p).unwrap(), d.0.path().join("Album (2)"));
        assert_eq!(now(&p).unwrap(), d.0.path().join("Album (3)"));
        assert_eq!(d.all(), ["Album", "Album (2)/1.mp3", "Album (3)/1.mp3", "download.zip"]);
        assert!(now(&d.put("empty.zip", &a_zip(&[]))).unwrap_err().to_string().contains("nothing"));
    }

    #[test]
    fn a_rar_in_parts() {
        let d = Dir::new();
        let data: Vec<u8> = (0..60_000u32).map(|i| ((i * i) >> 7) as u8).collect();
        let parts = a_rar(ArchiveVersion::Rar50, &[("film.mkv", &data)], Some(20_000), None);
        assert!(parts.len() > 2);
        let put = |i: usize| d.put(&format!("film.part{}.rar", i + 1), &parts[i]);
        let first = put(0);
        assert!(now(&first).is_err(), "the others aren't here");
        (1..parts.len() - 1).for_each(|i| drop(put(i)));
        let last = put(parts.len() - 1);
        assert!(is_archive(&first) && !is_archive(&last));
        assert_eq!((super::first(&last), super::parts(&first).len()), (Some(first.clone()), parts.len()));
        assert!(same_set(&first, &last) && !same_set(&first, &first) && !same_set(&first, Path::new("other.part2.rar")));
        assert_eq!(fs::read(now(&first).unwrap().join("film.mkv")).unwrap(), data);
    }

    /// Whatever an archive says, it stays in its folder, and what can't be
    /// unpacked leaves nothing behind.
    #[test]
    fn nothing_gets_out() {
        let out: Files = &[("../out.txt", b"x"), ("a/../../out.txt", b"x"), ("/out.txt", b"x"), ("C:\\out.txt", b"x"), ("fine.txt", b"ok")];
        for (name, data) in [("a.zip", a_zip(out)), ("b.7z", a_7z(out))] {
            let d = Dir::new();
            now(&d.put(name, &data)).unwrap();
            assert!(d.all().iter().all(|f| f == name || f.starts_with(&name[..1])), "{:?}", d.all());
            assert!(!d.0.path().parent().unwrap().join("out.txt").exists() && !Path::new("/out.txt").exists());
        }
        let d = Dir::new();
        let mut z = ZipWriter::new(Cursor::new(vec![]));
        z.add_symlink("link", "/etc", SimpleFileOptions::default()).unwrap();
        z.start_file("fine", SimpleFileOptions::default()).unwrap();
        now(&d.put("links.zip", &z.finish().unwrap().into_inner())).unwrap();
        assert_eq!(d.all(), ["links.zip", "links/fine"]);

        let whole = a_zip(&[("a", &[1; 5000])]);
        for (name, data) in
            [("cut.zip", &whole[..whole.len() / 2]), ("not.zip", b"<html>"), ("not.7z", b"<html>"), ("not.rar", b"<html>"), ("no.zip", b"")]
        {
            let d = Dir::new();
            now(&d.put(name, data)).unwrap_err();
            assert_eq!(d.all(), [name]);
        }
    }

    #[test]
    fn a_password_is_what_is_missing() {
        let d = Dir::new();
        let mut z = ArchiveWriter::new(Cursor::new(vec![])).unwrap();
        z.set_content_methods(vec![
            sevenz_rust2::encoder_options::AesEncoderOptions::new(Password::from("x")).into(),
            sevenz_rust2::EncoderMethod::LZMA2.into(),
        ]);
        z.push_archive_entry(ArchiveEntry::new_file("a"), Some(&b"secret"[..])).unwrap();
        // As ZIPs were locked before there was AES in them.
        const OLD: &str = "UEsDBBQAAQAAAAAAIQDl6KJcEgAAAAYAAAABAAAAYQqNAEGv9iaFwj1MrtLFchQb7lBLAQIUABQAAQAAAAAAIQDl6KJcEgAAAAYAAAABAAAAAAAAAAAAAAAAAAAAAABhUEsFBgAAAAABAAEALwAAADEAAAAAAA==";
        let old = base64::Engine::decode(&base64::prelude::BASE64_STANDARD, OLD).unwrap();
        for (name, data) in [
            ("c.zip", a_locked_zip("a", b"secret", "x")),
            ("d.zip", old),
            ("a.7z", z.finish().unwrap().into_inner()),
            ("b.rar", a_rar(ArchiveVersion::Rar50, &[("a", b"secret")], None, Some("x")).remove(0)),
        ] {
            let p = d.put(name, &data);
            let with = |all: &[&str]| unpack(&p, &all.iter().map(|p| p.to_string()).collect::<Vec<_>>(), &Stop::new(), &mut |_| {});
            for wrong in [&[][..], &["y", "", "XX"]] {
                let e = with(wrong).unwrap_err();
                assert!(is_locked(&e) && e.to_string() == LOCKED, "{name}: {e:#}");
            }
            assert_eq!(fs::read(with(&["y", "x"]).unwrap().join("a")).unwrap(), b"secret", "{name}");
        }
    }

    #[test]
    fn what_blows_up_is_refused_and_a_stop_is_heard() {
        let d = Dir::new();
        let p = d.put("bomb.zip", &a_zip(&[("zeros", &vec![0; 4 << 20])]));
        let mut out = Out::new(&p, d.0.path(), &Stop::new(), &mut |_| {}, 1, 0).unwrap().left;
        assert_eq!(out, ALWAYS_FINE);
        out = 1000;
        let (stop, mut tell) = (Stop::new(), |_| {});
        let mut o = Out { left: out, ..Out::new(&p, d.0.path(), &stop, &mut tell, 1, 0).unwrap() };
        assert!(o.file("x", &mut io::repeat(0).take(5000), None).unwrap_err().to_string().contains("larger"));
        assert!(Out::new(&p, d.0.path(), &stop, &mut |_| {}, 1, 1 << 50).is_err());
        stop.cancel();
        assert!(crate::canceled::is_canceled(&unpack(&p, &[], &stop, &mut |_| {}).unwrap_err()));
        assert!(!workshop(&p).exists());
    }
}
