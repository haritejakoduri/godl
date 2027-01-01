//! Folders to save to and to share: going through those there are, making
//! new ones, whether one's drive is there, and which must never be shown.

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::{disk, fileserver, paths};

/// More than this in one folder is nothing to go through.
const MOST: usize = 2000;

/// Where a path leads with every link in it followed, as far as it exists.
/// The rest is kept: a folder that's still to be made, or a drive's that
/// isn't there.
pub fn real(path: &Path) -> PathBuf {
    let mut p = paths::clean(path);
    // A link may lead to another, but not for ever.
    for _ in 0..40 {
        let Some(there) = p.ancestors().find(|a| a.symlink_metadata().is_ok()) else { return p };
        let rest = p.strip_prefix(there).unwrap_or(Path::new("")).to_path_buf();
        p = match (there.canonicalize(), fs::read_link(there)) {
            (Ok(to), _) => return paths::clean(&plain(&to).join(rest)),
            // Its drive is gone, most likely.
            (_, Ok(to)) => paths::clean(&there.parent().unwrap_or(there).join(to).join(rest)),
            _ => return p,
        };
    }
    p
}

/// Without the `\\?\` Windows puts in front, which nobody types.
fn plain(p: &Path) -> PathBuf {
    if !cfg!(windows) {
        return p.into();
    }
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}").into(),
        None => s.strip_prefix(r"\\?\").map_or_else(|| p.into(), PathBuf::from),
    }
}

/// What tells a folder from any other, whatever it's called and however it's
/// reached. Windows has only its name.
#[cfg(unix)]
fn id(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
}
#[cfg(not(unix))]
fn id(_: &Path) -> Option<(u64, u64)> {
    None
}

/// One folder, to compare others with.
#[derive(Clone, Debug)]
struct Known {
    path: PathBuf,
    id: Option<(u64, u64)>,
}

impl Known {
    fn new(p: &Path) -> Self {
        let path = real(p);
        Self { id: id(&path), path }
    }

    /// `p` must be real.
    fn is(&self, p: &Path) -> bool {
        let named =
            if cfg!(windows) { self.path.to_string_lossy().to_lowercase() == p.to_string_lossy().to_lowercase() } else { self.path == p };
        // Also where capitals make no difference, or it's mounted twice.
        named || (self.id.is_some() && self.id == id(p))
    }

    /// Whether `p`, which must be real, is this one or in it.
    fn has(&self, p: &Path) -> bool {
        p.ancestors().any(|a| self.is(a))
    }
}

/// Whether both lead to the same folder.
pub fn same(a: &Path, b: &Path) -> bool {
    Known::new(a).is(&real(b))
}

/// Folders that are nobody's business but godl's: passwords are in there.
#[derive(Clone, Debug, Default)]
pub struct Private(Arc<Vec<Known>>);

impl Private {
    pub fn new(dirs: &[PathBuf]) -> Self {
        Self(Arc::new(dirs.iter().map(|d| Known::new(d)).collect()))
    }

    /// The one this godl keeps its things in.
    pub fn own() -> Result<Self> {
        Ok(Self::new(&[paths::data_dir()?]))
    }

    /// Whether a path leads into one, links and all.
    pub fn hides(&self, p: &Path) -> bool {
        let p = real(p);
        self.0.iter().any(|k| k.has(&p))
    }

    /// The same for something found in a folder that isn't hidden, which is
    /// quicker: only a folder or a link can be a way in.
    pub fn hides_entry(&self, p: &Path) -> bool {
        match fs::symlink_metadata(p) {
            // It may have been made since, or anew.
            Ok(m) if m.is_dir() && cfg!(unix) && !self.0.iter().any(|k| k.path.file_name() == p.file_name()) => {
                self.0.iter().any(|k| k.id.is_some() && k.id == id(p))
            }
            Ok(m) if m.is_file() => false,
            _ => self.hides(p),
        }
    }

    /// Whether one is somewhere in this folder.
    pub fn within(&self, p: &Path) -> bool {
        let p = Known::new(p);
        self.0.iter().any(|k| p.has(&k.path))
    }
}

/// A folder that can't be used for now, as its drive isn't connected.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{0} isn’t connected")]
pub struct Away(pub String);

impl Away {
    fn new(drive: &Path) -> Self {
        let name = paths::base_name(&paths::to_string(drive));
        // An SD card in an Android phone is called something like 1A2B-3C4D.
        if cfg!(target_os = "android") {
            Self("the SD card".into())
        } else {
            Self(format!("the drive “{}”", name.trim_end_matches('\\')))
        }
    }
}

/// Everything in it would be shared, which is asked about first.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("that would share {0}")]
pub struct Whole(String);

impl Whole {
    pub fn of(p: &Path) -> Option<Self> {
        let p = real(p);
        let home = paths::home_dir().is_ok_and(|h| real(&h) == p);
        let name = paths::to_string(&p);
        is_whole(&p).then(|| {
            Self(if home {
                "everything in your home folder".into()
            } else {
                format!("everything in {name}, which is a whole drive or more")
            })
        })
    }
}

/// Where drives were found to be. One that's gone leaves an empty folder
/// there, or none, and nothing else tells that from a folder like any other.
static SEEN: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn seen_drives() -> std::sync::MutexGuard<'static, BTreeSet<PathBuf>> {
    SEEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Puts back what [`seen`] gave.
pub fn recall(drives: impl IntoIterator<Item = String>) {
    seen_drives().extend(drives.into_iter().map(PathBuf::from));
}

pub fn seen() -> Vec<String> {
    seen_drives().iter().map(|p| paths::to_string(p)).collect()
}

/// Whether another drive begins at this folder.
#[cfg(unix)]
fn mounted(p: &Path) -> bool {
    // Tests have no drives to plug in.
    #[cfg(test)]
    if p.extension().is_some_and(|e| e == "drive") {
        return p.join(".mounted").exists();
    }
    matches!((id(p), id(&p.join(".."))), (Some(here), Some(up)) if here.0 != up.0)
}

/// The drive a real path is on, unless that's the system's.
#[cfg(unix)]
fn drive_of(p: &Path) -> Option<&Path> {
    p.ancestors().find(|a| a.parent().is_some() && mounted(a))
}

/// Notes which drive a folder is on, to know later that it's gone. Says
/// whether that's new.
pub fn remember(dir: &Path) -> bool {
    #[cfg(unix)]
    return disk::wait(|| {
        let dir = real(dir);
        drive_of(&dir).is_some_and(|d| seen_drives().insert(d.into()))
    });
    #[cfg(not(unix))]
    {
        let _ = dir;
        false
    }
}

/// Whether a folder is on a drive that could be taken out.
pub fn on_drive(dir: &Path) -> bool {
    let dir = disk::wait(|| real(dir));
    seen_drives().iter().any(|d| dir.starts_with(d))
}

/// Whether a folder's drive is there. The folder itself needn't be.
pub fn check(dir: &Path) -> Result<(), Away> {
    let p = real(dir);
    #[cfg(windows)]
    {
        // A drive's letter, or another computer's folder.
        let root: PathBuf = p.components().take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir)).collect();
        if root.exists() { Ok(()) } else { Err(Away::new(Path::new(root.to_string_lossy().trim_end_matches('\\')))) }
    }
    #[cfg(not(windows))]
    {
        let on = drive_of(&p);
        let known = seen_drives().iter().filter(|d| p.starts_with(d)).cloned().collect::<Vec<_>>();
        // With something in it, it's a folder like any other by now.
        let empty = |d: &Path| match fs::read_dir(d) {
            Ok(mut all) => all.next().is_none(),
            Err(e) => e.kind() == io::ErrorKind::NotFound,
        };
        if let Some(gone) = known.iter().find(|d| !mounted(d) && empty(d) && on.is_none_or(|on| !on.starts_with(d))) {
            return Err(Away::new(gone));
        }
        never_seen(&p, on, Path::new("/")).map_or(Ok(()), |d| Err(Away::new(&d)))
    }
}

/// The drive a path must be on, going by where systems put them, if it isn't
/// there. `on` is the one it's on as things are.
#[cfg(unix)]
fn never_seen(p: &Path, on: Option<&Path>, root: &Path) -> Option<PathBuf> {
    let gone = |p: &Path| matches!(fs::metadata(p), Err(e) if e.kind() == io::ErrorKind::NotFound);
    let below = |base: &str| {
        let base = root.join(base);
        let rest: Vec<_> = p.strip_prefix(&base).ok()?.components().collect();
        // A drive at the base itself, or above, says nothing.
        let first = base.join(rest.first()?).to_path_buf();
        on.is_none_or(|on| base.starts_with(on) && base != on).then(|| (first.clone(), rest.get(1).map(|s| first.join(s))))
    };
    // There's one for each user in these, or the drives themselves.
    if let Some((first, second)) = below("run/media") {
        return Some(second.unwrap_or(first));
    }
    if let Some((first, second)) = below("media") {
        // What's in a server's own /media/films can be made there.
        let own = || disk::wait(|| access(&first));
        return if gone(&first) { Some(first) } else { second.filter(|s| gone(s) && !own()) };
    }
    if let Some((first, _)) = below("mnt") {
        return gone(&first).then_some(first);
    }
    if cfg!(target_os = "macos")
        && let Some((first, _)) = below("Volumes")
    {
        return Some(first);
    }
    if cfg!(target_os = "android")
        && let Some((first, _)) = below("storage")
    {
        return gone(&first).then_some(first);
    }
    None
}

/// Makes a folder, but never where its drive would be if it were there.
pub fn create(dir: &Path) -> Result<()> {
    disk::wait(|| {
        check(dir)?;
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))
    })
}

/// The same for a download that can wait for its drive.
pub fn prepare(dir: &Path) -> Result<()> {
    create(dir).or_else(|e| if e.is::<Away>() { Ok(()) } else { Err(e) })
}

#[cfg(unix)]
fn access(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(p) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
    // SAFETY: a NUL-terminated string that outlives the call.
    unsafe { libc::access(p.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

/// Saves something there and takes it away again.
fn try_saving(dir: &Path) -> io::Result<()> {
    let file = dir.join(format!("godl-{:08x}.tmp", rand::random::<u32>()));
    fs::File::create_new(&file)?;
    fs::remove_file(&file)
}

/// Whether godl can save there. Android and Windows have rules that show only
/// once it's tried.
fn writable(dir: &Path) -> bool {
    #[cfg(all(unix, not(target_os = "android")))]
    return access(dir);
    #[cfg(any(not(unix), target_os = "android"))]
    try_saving(dir).is_ok()
}

/// The disk a folder is on, or will be, and how much more it takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space {
    /// The same for all of its folders.
    pub disk: u64,
    pub free: u64,
}

pub fn space(dir: &Path) -> Option<Space> {
    #[cfg(test)]
    if let Some(s) = PRETENDED.lock().unwrap().iter().find(|(d, _)| dir.starts_with(d)) {
        return Some(s.1);
    }
    let there = dir.ancestors().find(|d| d.is_dir())?;
    #[cfg(unix)]
    let disk = id(there)?.0;
    #[cfg(not(unix))]
    let disk = {
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        plain(&real(there)).components().next()?.as_os_str().to_ascii_lowercase().hash(&mut h);
        h.finish()
    };
    Some(Space { disk, free: free(there)? })
}

/// Folders that are said to be on such disks.
#[cfg(test)]
pub static PRETENDED: std::sync::Mutex<Vec<(PathBuf, Space)>> = std::sync::Mutex::new(vec![]);

fn free(dir: &Path) -> Option<u64> {
    Some(sizes(dir)?.0)
}

/// How much can still be saved there, and how much that disk holds.
pub fn room(dir: &Path) -> Option<(u64, u64)> {
    sizes(dir.ancestors().find(|d| d.exists())?)
}

#[cfg(unix)]
fn sizes(dir: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let p = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: the string is NUL-terminated, and the struct is plain numbers
    // that the call fills in.
    unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        // The types differ from system to system.
        #[allow(clippy::unnecessary_cast)]
        (libc::statvfs(p.as_ptr(), &mut s) == 0).then(|| (s.f_bavail as u64 * s.f_frsize as u64, s.f_blocks as u64 * s.f_frsize as u64))
    }
}
#[cfg(windows)]
fn sizes(dir: &Path) -> Option<(u64, u64)> {
    crate::windows::disk_space(dir)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Home,
    Folder,
    Drive,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Folder {
    pub name: String,
    pub path: String,
    /// Of the places to begin at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
}

/// A folder, and those in it.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Listing {
    /// Empty for the places to begin at, and then there's no `parent`.
    pub path: String,
    pub name: String,
    /// Empty for one of those places.
    pub parent: Option<String>,
    pub folders: Vec<Folder>,
    /// There are more than that.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    pub writable: bool,
    /// In bytes, if it's known.
    pub free: Option<u64>,
    /// See [`is_whole`].
    pub whole: bool,
    pub note: String,
}

/// The drives there are, by name.
pub fn drives() -> Vec<(String, PathBuf)> {
    #[cfg(windows)]
    return crate::windows::drives();
    #[cfg(target_os = "macos")]
    return inside("/Volumes".as_ref()).map(|d| (paths::base_name(&paths::to_string(&d)), real(&d))).collect();
    #[cfg(target_os = "android")]
    {
        let mut all = vec![("Phone".to_string(), phone_storage())];
        // Apps may not list /storage everywhere, but what's mounted they see.
        let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let known = mounted_at(&mounts).into_iter().map(|(p, _)| p).filter(|p| p.parent() == Some(Path::new("/storage")));
        let cards: BTreeSet<_> =
            inside("/storage".as_ref()).chain(known).filter(|p| !p.ends_with("emulated") && !p.ends_with("self")).collect();
        all.extend(cards.into_iter().map(|p| ("SD card".into(), p)));
        return all;
    }
    #[cfg(target_os = "ios")]
    return vec![];
    #[cfg(not(any(windows, target_os = "macos", target_os = "android", target_os = "ios")))]
    {
        let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let mut all = vec![("This computer".to_string(), PathBuf::from("/"))];
        let found: BTreeSet<_> =
            mounted_at(&mounts).into_iter().filter(|(p, kind)| for_people(p, kind) && p.is_dir()).map(|(p, _)| p).collect();
        all.extend(found.into_iter().map(|p| (paths::base_name(&paths::to_string(&p)), p)));
        all
    }
}

#[cfg(any(target_os = "macos", target_os = "android"))]
fn inside(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
}

/// What people have of an Android phone's own storage.
#[cfg(target_os = "android")]
fn phone_storage() -> PathBuf {
    let of = |d: PathBuf| Some(d.ancestors().find(|a| a.parent().is_some_and(|p| p.ends_with("emulated")))?.to_path_buf());
    paths::usual_downloads_dir().ok().and_then(of).unwrap_or_else(|| "/storage/emulated/0".into())
}

/// Where /proc/self/mountinfo says something is mounted, and of what kind.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn mounted_at(info: &str) -> Vec<(PathBuf, String)> {
    let one = |l: &str| {
        let (mount, kind) = l.split_once(" - ")?;
        // Spaces and the like are written as "\040".
        let mut path = vec![];
        let mut rest = mount.split(' ').nth(4)?.as_bytes();
        while let [c, after @ ..] = rest {
            let octal = || u8::from_str_radix(std::str::from_utf8(after.get(..3)?).ok()?, 8).ok();
            match octal().filter(|_| *c == b'\\') {
                Some(b) => (path.push(b), rest = &after[3..]).0,
                None => (path.push(*c), rest = after).0,
            }
        }
        Some((String::from_utf8(path).ok()?.into(), kind.split(' ').next()?.to_string()))
    };
    info.lines().filter_map(one).collect()
}

/// Whether that's a place for people's files, and not one of the system's.
#[cfg(target_os = "linux")]
fn for_people(p: &Path, kind: &str) -> bool {
    const SYSTEM: &str = "/boot /dev /efi /etc /nix /proc /root /run /snap /sys /tmp /usr /var";
    const NOT_FILES: &str =
        "autofs binfmt_misc cgroup cgroup2 devpts devtmpfs fusectl mqueue nsfs overlay proc ramfs squashfs sysfs tmpfs tracefs";
    p.parent().is_some()
        && !NOT_FILES.split(' ').any(|k| k == kind)
        && (p.starts_with("/run/media") || !SYSTEM.split(' ').any(|s| p.starts_with(s)))
}

/// Whether sharing this would share a whole drive, or the home folder, or
/// what these are in.
pub fn is_whole(p: &Path) -> bool {
    if paths::on_iphone() {
        return false;
    }
    let p = Known::new(p);
    let drives = drives().into_iter().map(|(_, d)| d);
    p.path.parent().is_none() || paths::home_dir().into_iter().chain(drives).any(|d| p.has(&real(&d)))
}

/// Where people keep things, to begin at.
fn places() -> Vec<Folder> {
    let folder = |name: &str, p: &Path, kind| Folder { name: name.into(), path: paths::to_string(p), kind: Some(kind) };
    let mut all = vec![];
    if !paths::on_phone()
        && let Ok(home) = paths::home_dir()
    {
        let own = ["Downloads", "Documents", "Music", "Pictures", "Videos"].into_iter();
        let own = own.filter_map(|n| paths::user_folder(n, &home).map(|p| (n, p))).filter(|(_, p)| *p != home && p.is_dir());
        all.extend(own.map(|(n, p)| folder(n, &p, Kind::Folder)));
        all.push(folder("Home", &home, Kind::Home));
    }
    all.extend(drives().iter().map(|(n, p)| folder(n, p, Kind::Drive)));
    all
}

/// What the system has at the top for itself.
#[cfg(windows)]
const SYSTEM: &str =
    "$recycle.bin/config.msi/perflogs/program files/program files (x86)/programdata/recovery/system volume information/windows";
#[cfg(target_os = "macos")]
const SYSTEM: &str = "applications/bin/cores/dev/etc/home/library/net/opt/private/sbin/system/tmp/usr/var";
#[cfg(not(any(windows, target_os = "macos")))]
const SYSTEM: &str = "bin/boot/dev/efi/etc/lib/lib32/lib64/libx32/nix/proc/run/sbin/snap/sys/tmp/usr/var";

/// Whether one is the system's, or hidden from people anyway.
fn hidden(dir: &Path, name: &str, m: &fs::Metadata) -> bool {
    let lower = name.to_lowercase();
    if name.starts_with('.') || lower == "lost+found" || (dir.parent().is_none() && SYSTEM.split('/').any(|s| s == lower)) {
        return true;
    }
    // Other apps' own.
    if cfg!(target_os = "android") && name == "Android" {
        return true;
    }
    #[cfg(windows)]
    {
        const HIDDEN_OR_SYSTEM: u32 = 2 | 4;
        std::os::windows::fs::MetadataExt::file_attributes(m) & HIDDEN_OR_SYSTEM != 0
    }
    #[cfg(target_os = "macos")]
    {
        const HIDDEN: u32 = 0x8000;
        // To people, an app is no folder.
        std::os::macos::fs::MetadataExt::st_flags(m) & HIDDEN != 0 || lower.ends_with(".app") || lower.ends_with(".photoslibrary")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = m;
        false
    }
}

/// The folders that may be gone through and chosen.
#[derive(Clone, Debug, Default)]
pub struct Folders {
    private: Private,
    /// On an iPhone there's nothing else an app can get at.
    only: Option<PathBuf>,
}

impl Folders {
    pub fn new(private: Private) -> Result<Self> {
        let only = if paths::on_iphone() { Some(paths::usual_downloads_dir()?) } else { None };
        Ok(Self { private, only })
    }

    pub fn is_private(&self, p: &Path) -> bool {
        self.private.hides(p)
    }

    /// For a share to keep to itself.
    pub fn private(&self) -> Private {
        self.private.clone()
    }

    fn outside(&self, p: &Path) -> bool {
        self.only.as_ref().is_some_and(|o| !Known::new(o).has(&real(p)))
    }

    fn places(&self) -> Vec<Folder> {
        match &self.only {
            Some(o) => vec![Folder { name: "godl".into(), path: paths::to_string(o), kind: Some(Kind::Home) }],
            None => places(),
        }
    }

    fn refuse(&self, p: &Path) -> Result<()> {
        if !p.is_absolute() {
            bail!("give the whole path of a folder, such as {}", if cfg!(windows) { r"D:\Films" } else { "/home/you/Films" });
        }
        if self.private.hides(p) {
            bail!("godl keeps its own things in that folder, passwords among them. Choose another one.");
        }
        if self.outside(p) {
            bail!("on an iPhone, godl can only use its own folder and those in it");
        }
        Ok(())
    }

    /// What's in a folder, or with an empty path where to begin.
    pub fn list(&self, path: &str) -> Result<Listing> {
        let places = self.places();
        if path.is_empty() {
            return Ok(Listing { folders: places, ..Default::default() });
        }
        let dir = paths::clean(Path::new(path));
        self.refuse(&dir)?;
        check(&dir)?;
        let mut note = String::new();
        let entries = match fs::read_dir(&dir) {
            Ok(all) => Some(all),
            // It's there, and may be allowed yet.
            Err(e) if cfg!(target_os = "android") && e.kind() == io::ErrorKind::PermissionDenied => {
                note = "Android doesn’t show godl this folder yet.".into();
                None
            }
            Err(e) => return Err(Shut::new(&dir, &e).into()),
        };
        let mut folders = vec![];
        for e in entries.into_iter().flatten().flatten() {
            // One whose name isn't text can't be asked for.
            let (p, Ok(name)) = (e.path(), e.file_name().into_string()) else { continue };
            let Ok(m) = fs::metadata(&p) else { continue };
            if m.is_dir() && !hidden(&dir, &name, &m) && !self.private.hides_entry(&p) && !self.outside(&p) {
                folders.push(Folder { path: paths::to_string(&p), name, kind: None });
            }
        }
        folders.sort_by_cached_key(|f| (fileserver::order(&f.name), f.name.clone()));
        let more = folders.len() > MOST;
        folders.truncate(MOST);
        let path = paths::to_string(&dir);
        let place = places.into_iter().find(|p| Path::new(&p.path) == dir);
        let parent = dir.parent().filter(|_| place.is_none()).map_or_else(String::new, paths::to_string);
        Ok(Listing {
            name: place.map_or_else(|| paths::base_name(&path), |p| p.name),
            path,
            parent: Some(parent),
            folders,
            more,
            writable: writable(&dir),
            free: free(&dir),
            whole: is_whole(&dir),
            note,
        })
    }

    /// Makes a folder, and answers with what's in it: nothing.
    pub fn make(&self, parent: &str, name: &str) -> Result<Listing> {
        if parent.is_empty() {
            bail!("open a folder first, to make the new one in");
        }
        let name = name.trim();
        named(name)?;
        let parent = paths::clean(Path::new(parent));
        self.refuse(&parent)?;
        check(&parent)?;
        let dir = parent.join(name);
        fs::create_dir(&dir).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => anyhow::anyhow!("there’s already something called “{name}” in here"),
            io::ErrorKind::PermissionDenied => anyhow::anyhow!("godl isn’t allowed to make a folder in here"),
            io::ErrorKind::NotFound => anyhow::anyhow!("this folder isn’t there any more"),
            _ => anyhow::anyhow!("couldn’t make “{name}”: {e}"),
        })?;
        self.list(&paths::to_string(&dir))
    }

    /// Checks a folder that downloads are to go to from now on, and makes it.
    pub fn usable(&self, dir: &str) -> Result<PathBuf> {
        let dir = paths::clean(Path::new(dir.trim()));
        self.refuse(&dir)?;
        create(&dir)
            .map_err(|e| if e.is::<Away>() { e } else { anyhow::anyhow!("godl can’t use {}: {}", dir.display(), e.root_cause()) })?;
        try_saving(&dir).with_context(|| format!("godl can’t save in {}", dir.display()))?;
        remember(&dir);
        Ok(dir)
    }
}

/// Why a folder can't be looked into.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum Shut {
    #[error("there’s no folder “{0}”")]
    Gone(String),
    #[error("godl isn’t allowed to open “{0}”")]
    Denied(String),
    #[error("“{0}” can’t be opened: {1}")]
    Else(String, String),
}

impl Shut {
    fn new(dir: &Path, e: &io::Error) -> Self {
        let path = paths::to_string(dir);
        let name = Some(paths::base_name(&path)).filter(|n| !n.is_empty()).unwrap_or(path);
        match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Self::Gone(name),
            io::ErrorKind::PermissionDenied => Self::Denied(name),
            _ => Self::Else(name, e.to_string()),
        }
    }
}

/// Whether a folder can be called that on every system it might be seen from.
fn named(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("give the new folder a name");
    }
    if name.starts_with('.') {
        bail!("a name that starts with a dot would hide the folder");
    }
    if name.len() > 255 {
        bail!("that name is too long");
    }
    let not_there: &str = match () {
        _ if cfg!(any(windows, target_os = "android")) => r#"/\:*?"<>|"#,
        _ if cfg!(target_vendor = "apple") => "/:",
        _ => "/",
    };
    if let Some(c) = name.chars().find(|c| c.is_control() || not_there.contains(*c)) {
        if c.is_control() {
            bail!("there’s something in that name that can’t be typed");
        }
        bail!("a folder’s name can’t have {c} in it");
    }
    if cfg!(windows) && (name.ends_with('.') || fileserver::special(name)) {
        bail!("Windows doesn’t allow that name");
    }
    // Only one, and no way out of the folder it's made in.
    match Path::new(name).components().collect::<Vec<_>>()[..] {
        [Component::Normal(n)] if n == name => Ok(()),
        _ => bail!("that isn’t a name for a folder"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(p: &Path) -> String {
        paths::to_string(p)
    }

    /// A folder to begin in, with links in its own path followed.
    fn dir() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let p = real(t.path());
        (t, p)
    }

    fn make(root: &Path, dirs: &[&str]) {
        dirs.iter().for_each(|d| fs::create_dir_all(root.join(d)).unwrap());
    }

    fn names(l: &Listing) -> Vec<&str> {
        l.folders.iter().map(|f| &f.name[..]).collect()
    }

    #[test]
    fn what_is_in_a_folder() {
        let (_t, d) = dir();
        make(&d, &["Trip 10", "Trip 9", "b", "A", ".hidden", "lost+found", "own/deep"]);
        fs::write(d.join("a file.txt"), "").unwrap();
        let all = Folders { private: Private::new(&[d.join("own")]), only: None };
        let l = all.list(&text(&d)).unwrap();
        assert_eq!(names(&l), ["A", "b", "Trip 9", "Trip 10"]);
        assert_eq!((&l.path, l.parent.as_deref()), (&text(&d), d.parent().map(text).as_deref()));
        assert!(l.writable && l.free.is_some_and(|n| n > 0) && !l.whole && !l.more);
        assert_eq!(l.folders[0].path, text(&d.join("A")));
        let err = |p: &str| all.list(p).unwrap_err();
        assert_eq!(err(&text(&d.join("nope"))).downcast_ref(), Some(&Shut::Gone("nope".into())));
        assert_eq!(err(&text(&d.join("a file.txt"))).downcast_ref(), Some(&Shut::Gone("a file.txt".into())));
        assert!(err("b").to_string().contains("whole path"));
        for own in ["own", "own/deep", "b/../own"] {
            assert!(err(&text(&d.join(own))).to_string().contains("its own things"), "{own}");
        }
        fs::create_dir(d.join("many")).unwrap();
        (0..MOST + 1).for_each(|i| fs::create_dir(d.join(format!("many/{i}"))).unwrap());
        let l = all.list(&text(&d.join("many"))).unwrap();
        assert!(l.more && l.folders.len() == MOST);
    }

    #[cfg(unix)]
    #[test]
    fn links_lead_where_they_do_but_not_to_godls_own() {
        let (_t, d) = dir();
        make(&d, &["real/in", "own/deep"]);
        for (to, link) in [("real", "link"), ("own", "sneaky"), ("own/deep", "deeper"), ("nowhere", "broken")] {
            std::os::unix::fs::symlink(to, d.join(link)).unwrap();
        }
        let all = Folders { private: Private::new(&[d.join("sneaky")]), only: None };
        assert_eq!(names(&all.list(&text(&d)).unwrap()), ["link", "real"]);
        assert_eq!(names(&all.list(&text(&d.join("link"))).unwrap()), ["in"]);
        assert!(all.list(&text(&d.join("deeper"))).is_err());
        assert!(all.make(&text(&d.join("sneaky")), "x").is_err() && !d.join("own/x").exists());
        assert!(all.usable(&text(&d.join("sneaky/new"))).is_err() && !d.join("own/new").exists());
        assert_eq!(real(&d.join("broken/deep")), d.join("nowhere/deep"));
        assert!(same(&d.join("link/in"), &d.join("real/in")) && !same(&d.join("link"), &d));
        assert!(all.private.within(&d) && !all.private.within(&d.join("real")));
    }

    #[test]
    fn new_folders() {
        let (_t, d) = dir();
        let all = Folders::default();
        let l = all.make(&text(&d), "  Holiday 2026 ").unwrap();
        assert!(d.join("Holiday 2026").is_dir() && l.name == "Holiday 2026" && l.folders.is_empty() && l.writable);
        assert!(all.make(&text(&d), "Holiday 2026").unwrap_err().to_string().contains("already"));
        for bad in ["", "  ", ".", "..", "../up", "a/b", "/abs", ".hidden", "a\nb", "a\0b", &"x".repeat(256)] {
            assert!(all.make(&text(&d), bad).is_err(), "{bad:?}");
        }
        assert!(all.make("", "x").is_err() && all.make(&text(&d.join("gone")), "x").is_err());
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
        assert!(!d.parent().unwrap().join("up").exists());
    }

    #[test]
    fn a_folder_to_download_to() {
        let (_t, d) = dir();
        let all = Folders { private: Private::new(&[d.join("own")]), only: None };
        assert_eq!(all.usable(&format!(" {} ", text(&d.join("a/x/../b")))).unwrap(), d.join("a/b"));
        assert!(d.join("a/b").is_dir() && fs::read_dir(d.join("a/b")).unwrap().next().is_none());
        fs::write(d.join("file"), "").unwrap();
        for bad in ["relative", &text(&d.join("file")), &text(&d.join("file/in")), &text(&d.join("own/new"))] {
            assert!(all.usable(bad).is_err(), "{bad}");
        }
        assert!(!d.join("own").exists());
    }

    /// On an iPhone nothing leads out of the one folder there is.
    #[test]
    fn an_iphone_has_only_one() {
        let (_t, d) = dir();
        make(&d, &["Documents/Films", "Library"]);
        let all = Folders { private: Private::default(), only: Some(d.join("Documents")) };
        let begin = all.list("").unwrap();
        assert_eq!((names(&begin), begin.parent.as_deref()), (vec!["godl"], None));
        let l = all.list(&begin.folders[0].path).unwrap();
        assert_eq!((names(&l), l.parent.as_deref()), (vec!["Films"], Some("")));
        #[cfg(unix)]
        std::os::unix::fs::symlink("../Library", d.join("Documents/out")).unwrap();
        assert_eq!(names(&all.list(&l.path).unwrap()), ["Films"]);
        for out in ["", "Library", "Documents/../Library", "Documents/out"] {
            assert!(all.list(&text(&d.join(out))).is_err() || cfg!(windows), "{out}");
            assert!(all.usable(&text(&d.join(out))).is_err() || cfg!(windows), "{out}");
        }
        assert!(all.make(&text(&d), "x").is_err() && all.usable(&text(&d.join("Documents/New"))).is_ok());
    }

    #[test]
    fn places_to_begin_at() {
        let l = Folders::default().list("").unwrap();
        assert_eq!((l.path.as_str(), l.parent), ("", None));
        assert!(l.folders.iter().all(|f| f.kind.is_some() && Path::new(&f.path).is_absolute()));
        let home = l.folders.iter().find(|f| f.kind == Some(Kind::Home)).unwrap();
        assert!(Path::new(&home.path) == paths::home_dir().unwrap() && l.folders.iter().any(|f| f.kind == Some(Kind::Drive)));
    }

    #[test]
    fn what_is_a_lot_to_share() {
        let home = paths::home_dir().unwrap();
        assert!(home.ancestors().all(is_whole));
        assert!(!is_whole(&home.join("Downloads/godl")));
        let (_t, d) = dir();
        assert!(!is_whole(&d));
        assert_eq!(Whole::of(&home).unwrap().to_string(), "that would share everything in your home folder");
    }

    #[cfg(unix)]
    #[test]
    fn a_drive_that_is_gone() {
        let (_t, d) = dir();
        let usb = d.join("USB.drive");
        let films = usb.join("films");
        // Never seen, it's a folder like any other.
        assert!(check(&films).is_ok());
        make(&d, &["USB.drive/films"]);
        fs::write(usb.join(".mounted"), "").unwrap();
        assert!(remember(&films) && !remember(&films) && on_drive(&films) && !on_drive(&d));
        assert!(check(&films).is_ok() && check(&usb.join("new")).is_ok());
        fs::rename(&usb, d.join("away")).unwrap();
        let away = Away("the drive “USB.drive”".into());
        assert_eq!(check(&films), Err(away.clone()));
        assert_eq!(create(&films).unwrap_err().downcast_ref(), Some(&away));
        assert!(prepare(&films).is_ok() && !usb.exists());
        // An empty folder may be left of it.
        fs::create_dir(&usb).unwrap();
        assert!(create(&films).is_err() && !films.exists());
        assert!(Folders::default().usable(&text(&films)).unwrap_err().to_string().contains("isn’t connected"));
        fs::remove_dir(&usb).unwrap();
        fs::rename(d.join("away"), &usb).unwrap();
        assert!(create(&usb.join("more")).is_ok());
        // It was copied there instead.
        fs::remove_file(usb.join(".mounted")).unwrap();
        assert!(check(&films).is_ok());
    }

    /// Where systems put drives, one needn't have been seen before.
    #[cfg(unix)]
    #[test]
    fn a_drive_that_was_never_there() {
        let (_t, d) = dir();
        make(&d, &["media/films", "mnt/nas", "run"]);
        let gone = |p: &str, on: Option<&str>| {
            let on = on.map(|on| d.join(on));
            never_seen(&d.join(p), on.as_deref(), &d).map(|g| text(g.strip_prefix(&d).unwrap()))
        };
        assert_eq!(gone("run/media/ann/USB/x", None).as_deref(), Some("run/media/ann/USB"));
        assert_eq!(gone("run/media/ann/USB/x", Some("run/media/ann/USB")), None);
        assert_eq!(gone("media/ann/USB/x", None).as_deref(), Some("media/ann"));
        assert_eq!(gone("media/films/new", None), None, "a server's own folder");
        assert_eq!((gone("mnt/usb/x", None).as_deref(), gone("mnt/nas/x", None)), (Some("mnt/usb"), None));
        assert_eq!((gone("home/ann/x", None), gone("media", None)), (None, None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mounts_for_people() {
        let info = "22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw\n\
                    30 22 0:5 / /proc rw - proc proc rw\n\
                    31 22 8:17 / /run/media/ann/My\\040USB rw - vfat /dev/sdb1 rw\n\
                    32 22 8:2 / /boot/efi rw - vfat /dev/sda2 rw\n\
                    33 22 8:3 / /srv rw - ext4 /dev/sda3 rw\n\
                    34 22 0:9 / /mnt/tmp rw - tmpfs none rw\n";
        let all: Vec<_> = mounted_at(info).into_iter().filter(|(p, k)| for_people(p, k)).map(|(p, _)| text(&p)).collect();
        assert_eq!(all, ["/run/media/ann/My USB", "/srv"]);
    }
}
