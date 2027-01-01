//! The on-disk locations godl uses, and where downloads go by default.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub fn home_dir() -> Result<PathBuf> {
    env::home_dir().filter(|h| !h.as_os_str().is_empty()).context("no home directory ($HOME is not set)")
}

/// Creates `dir` (and parents) readable only by its owner.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// Writes a file only its owner can read, replacing any existing one
/// atomically so a crash can't leave it truncated.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut o = fs::OpenOptions::new();
    o.create(true).write(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp)?;
    io::Write::write_all(&mut f, data)?;
    drop(f);
    fs::rename(&tmp, path)
}

/// Whether godl is a phone's app: the daemon runs in it, there's no command
/// line, and a phone has its own ways to tell its user something.
pub fn on_phone() -> bool {
    cfg!(target_os = "android") || on_iphone()
}

/// Whether it's the iPhone app, which can't start any other program. A debug
/// build with `GODL_AS_IPHONE` set acts as that app does, for trying it out.
pub fn on_iphone() -> bool {
    #[cfg(debug_assertions)]
    {
        static AS_ONE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| env_path("GODL_AS_IPHONE").is_some());
        if *AS_ONE {
            return true;
        }
    }
    cfg!(target_os = "ios")
}

/// Where godl keeps its state. Owner-only: job records hold full source
/// URLs, which can carry auth tokens. `GODL_DATA_DIR` overrides it.
pub fn data_dir() -> Result<PathBuf> {
    let dir = match env_path("GODL_DATA_DIR") {
        Some(d) => d,
        None => home_dir()?.join(".local").join("share").join("godl"),
    };
    create_private_dir(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

pub fn db_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("godl.db"))
}

/// The daemon's Unix socket. Kept out of [`data_dir`], which can be
/// longer than the ~108 bytes a socket path is allowed.
pub fn socket_path() -> PathBuf {
    if let Some(p) = env_path("GODL_SOCKET_PATH") {
        return p;
    }
    if let Some(rt) = env_path("XDG_RUNTIME_DIR") {
        return rt.join("godl.sock");
    }
    env::temp_dir().join(format!("godl-{}.sock", uid()))
}

#[cfg(unix)]
fn uid() -> i64 {
    unsafe { libc::getuid() as i64 }
}
#[cfg(not(unix))]
fn uid() -> i64 {
    -1
}

pub fn log_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("daemon.log"))
}

pub fn torrent_data_dir() -> Result<PathBuf> {
    let d = data_dir()?.join("torrents");
    create_private_dir(&d)?;
    Ok(d)
}

/// Saved WebDAV connections, credentials included.
pub fn connections_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("connections.json"))
}

/// Where downloads go until another folder is set: "godl" in the user's
/// Downloads. `GODL_DOWNLOADS_DIR` overrides it, and is taken as it is.
/// The daemon knows which folder is set: ask that.
pub fn usual_downloads_dir() -> Result<PathBuf> {
    match env_path("GODL_DOWNLOADS_DIR") {
        Some(d) => absolute(d),
        None => {
            let home = home_dir()?;
            Ok(user_folder("Downloads", &home).unwrap_or_else(|| home.join("Downloads")).join("godl"))
        }
    }
}

/// One of the folders systems make for everyone: Downloads, Documents, Music,
/// Pictures or Videos. They can be relocated or, in a non-English locale,
/// renamed.
pub fn user_folder(name: &str, home: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let key = if name == "Downloads" { "DOWNLOAD".into() } else { name.to_uppercase() };
        if let Ok(v) = env::var(format!("XDG_{key}_DIR"))
            && !v.is_empty()
        {
            return expand_xdg_value(&v, home);
        }
        let set = fs::read_to_string(home.join(".config/user-dirs.dirs")).ok().and_then(|t| xdg_user_dir(&t, &key, home));
        Some(set.unwrap_or_else(|| home.join(name)))
    }
    #[cfg(windows)]
    {
        crate::windows::known_folder(name).or_else(|| Some(home.join(name)))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    Some(home.join(if name == "Videos" { "Movies" } else { name }))
}

#[cfg(target_os = "linux")]
fn xdg_user_dir(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let start = format!("XDG_{key}_DIR=");
    let v = text.lines().find_map(|l| l.trim().strip_prefix(&start))?;
    expand_xdg_value(v.trim_matches('"'), home)
}

/// Expands $HOME, the one variable these values use, and insists on an
/// absolute result.
#[cfg(target_os = "linux")]
fn expand_xdg_value(v: &str, home: &Path) -> Option<PathBuf> {
    let p = PathBuf::from(v.replace("$HOME", &home.to_string_lossy()));
    p.is_absolute().then_some(p)
}

/// An absolute, lexically cleaned form of `p` ("." and ".." resolved
/// without touching the filesystem).
pub fn absolute(p: impl AsRef<Path>) -> Result<PathBuf> {
    let abs = std::path::absolute(p.as_ref()).with_context(|| format!("resolving {}", p.as_ref().display()))?;
    Ok(clean(&abs))
}

/// Resolves "." and ".." components lexically.
pub fn clean(p: &Path) -> PathBuf {
    use std::path::Component::*;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            CurDir => {}
            ParentDir => match out.components().next_back() {
                Some(Normal(_)) => {
                    out.pop();
                }
                Some(RootDir | Prefix(_)) => {}
                _ => out.push(".."),
            },
            c => out.push(c),
        }
    }
    if out.as_os_str().is_empty() { PathBuf::from(".") } else { out }
}

/// Turns a user-supplied destination into an absolute path string; empty
/// passes through, so "no -o given" stays distinguishable.
pub fn resolve_output(output: &str) -> Result<String> {
    if output.is_empty() {
        return Ok(String::new());
    }
    Ok(to_string(&absolute(output)?))
}

pub fn to_string(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// `p` with `suffix` appended to its file name.
pub fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    s.into()
}

/// The last component of a path, or the whole thing if it has none.
pub fn base_name(p: &str) -> String {
    Path::new(p).file_name().map_or_else(|| p.to_string(), |n| n.to_string_lossy().into_owned())
}

/// A file's name, or several joined by "/", from a server or a torrent, as
/// this system can have it: Windows and Android refuse some characters.
pub fn usable(name: &str) -> String {
    if cfg!(any(windows, target_os = "android")) { with_look_alikes(name) } else { name.into() }
}

/// With those characters replaced the way yt-dlp does it.
pub fn with_look_alikes(name: &str) -> String {
    let look_alike = |c| match c {
        '"' | '*' | ':' | '<' | '>' | '?' | '|' => char::from_u32(c as u32 + 0xfee0).unwrap_or('_'),
        '\\' => '⧹',
        c => c,
    };
    name.chars().map(look_alike).collect()
}

/// A program that came with the Android app. They're among its libraries,
/// as that's all Android unpacks and lets it run.
pub fn app_program(name: &str) -> Result<PathBuf> {
    let dir = env_path("GODL_NATIVE_DIR").context("GODL_NATIVE_DIR isn't set")?;
    Ok(dir.join(format!("lib{name}.so")))
}

/// Finds an executable on PATH, or accepts a path to one directly.
pub fn look_path(name: &str) -> Option<PathBuf> {
    look_path_in(name, &env::var_os("PATH")?)
}

pub fn look_path_in(name: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let exts: Vec<String> = if cfg!(windows) && Path::new(name).extension().is_none() {
        env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into()).split(';').map(str::to_lowercase).collect()
    } else {
        vec![String::new()]
    };
    let candidates: Vec<PathBuf> = if Path::new(name).components().count() > 1 {
        vec![name.into()]
    } else {
        env::split_paths(path).filter(|d| !d.as_os_str().is_empty()).map(|d| d.join(name)).collect()
    };
    candidates.iter().flat_map(|c| exts.iter().map(move |e| with_suffix(c, e))).find(|p| is_executable(p))
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    p.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_paths() {
        for (p, want) in [("/a/b/../c", "/a/c"), ("/../a", "/a"), ("a/./b", "a/b"), ("../x", "../x"), ("a/..", "."), ("/a//b/", "/a/b")] {
            assert_eq!(clean(Path::new(p)), Path::new(want), "{p}");
        }
        assert_eq!(resolve_output("").unwrap(), "");
        assert!(Path::new(&resolve_output("x").unwrap()).is_absolute());
    }

    #[test]
    fn names_windows_and_android_refuse() {
        assert_eq!(with_look_alikes(r#"a/Q&A: "why?" 1.mkv"#), "a/Q&A： ＂why？＂ 1.mkv");
        assert_eq!(with_look_alikes(r"<*>|C:\x"), "＜＊＞｜C：⧹x");
        assert_eq!(usable("a:b") == "a:b", cfg!(not(any(windows, target_os = "android"))));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_xdg_user_dirs() {
        let home = Path::new("/home/a");
        let t = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Bureau\"\nXDG_DOWNLOAD_DIR=\"$HOME/Téléchargements\"\n";
        assert_eq!(xdg_user_dir(t, "DOWNLOAD", home).unwrap(), Path::new("/home/a/Téléchargements"));
        assert_eq!(xdg_user_dir("#XDG_DOWNLOAD_DIR=\"/x\"\n", "DOWNLOAD", home), None);
        assert_eq!(xdg_user_dir("XDG_MUSIC_DIR=\"/for_music\"\n", "MUSIC", home).unwrap(), Path::new("/for_music"));
        assert_eq!(xdg_user_dir("XDG_DOWNLOAD_DIR=\"relative\"\n", "DOWNLOAD", home), None);
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("a/b");
        create_private_dir(&d).unwrap();
        assert_eq!(fs::metadata(&d).unwrap().permissions().mode() & 0o777, 0o700);
        let f = d.join("secret");
        write_private(&f, b"x").unwrap();
        assert_eq!(fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
