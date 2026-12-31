//! Replaces the running godl with the latest release, checked against
//! the digest GitHub publishes for it.
//!
//! A file a package manager owns is never swapped behind its back: an
//! .rpm install gets the release's .rpm through dnf, and a .deb one is
//! left to apt. Windows updates through its installer, which knows how to
//! replace a running .exe.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use futures_util::future::BoxFuture;
use tokio::process::Command;

use crate::{ghrelease, paths, process, progress::Emit, version::VERSION};

const API: &str = "https://api.github.com/repos/haritejakoduri/godl/releases/latest";
const DOWNLOADS: &str = "https://github.com/haritejakoduri/godl/releases/download";

/// What the build scripts publish as a bare binary: OS, architecture and
/// the end of the file's name.
const RAW: &[(&str, &str, &str)] = &[
    ("linux", "x86_64", "linux-amd64"),
    ("linux", "aarch64", "linux-arm64"),
    ("linux", "arm", "linux-armv7"),
    ("macos", "x86_64", "darwin-amd64"),
    ("macos", "aarch64", "darwin-arm64"),
];
/// The architectures there's an .rpm for, which it calls the same.
const RPM: &[&str] = &["x86_64", "aarch64"];
/// The one there's a Windows installer for.
const SETUP: &str = "x86_64";
/// Where both the .deb and the .rpm put godl.
const PACKAGED: &str = "/usr/bin/godl";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    AlreadyLatest,
    Updated,
    /// No build to download for this platform.
    Unsupported,
    /// Installed by a package manager, which is what should update it.
    Managed,
}

type RunSetup<'a> = &'a (dyn Fn(PathBuf) -> BoxFuture<'static, Result<()>> + Sync);
type InstallRpm<'a> = &'a (dyn Fn(PathBuf) -> BoxFuture<'static, Result<()>> + Sync);

enum Install<'a> {
    /// The binary itself, to be replaced.
    Binary(PathBuf),
    Rpm(InstallRpm<'a>),
    /// godl-setup.exe, which is run to install the new one.
    Setup(RunSetup<'a>),
    Deb,
}

/// What a look for a newer version found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// Empty if this one is the latest.
    pub newer: String,
    /// Whether [`force_update`] can install it with nobody at a terminal.
    pub can: bool,
}

/// The outcome, and the latest version. That's empty for `Managed`, where
/// nobody asked.
pub async fn force_update(emit: Emit<'_>) -> Result<(Outcome, String)> {
    let exe = process::current_exe().context("locating the running godl binary")?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let setup = move |p| -> BoxFuture<'static, Result<()>> { Box::pin(run_setup(p, dir.clone())) };
    let install = if from_setup(&exe) {
        Install::Setup(&setup)
    } else if !(cfg!(target_os = "linux") && exe == Path::new(PACKAGED)) {
        Install::Binary(exe)
    } else if rpm_owned(&exe).await {
        Install::Rpm(&|p| Box::pin(install_rpm(p)))
    } else {
        Install::Deb
    };
    update(API, DOWNLOADS, std::env::consts::OS, std::env::consts::ARCH, install, emit).await
}

/// Looks for a newer version, and installs nothing.
pub async fn look() -> Result<Found> {
    let exe = process::current_exe().context("locating the running godl binary")?;
    let exe = exe.canonicalize().unwrap_or(exe);
    // A package takes a password, which there's nowhere to type.
    let packaged = cfg!(target_os = "linux") && exe == Path::new(PACKAGED);
    let raw = RAW.iter().any(|r| (r.0, r.1) == (std::env::consts::OS, std::env::consts::ARCH));
    look_at(API, VERSION, from_setup(&exe) || (raw && !packaged)).await
}

pub(crate) async fn look_at(api: &str, own: &str, can: bool) -> Result<Found> {
    let tag = ghrelease::tag_name(api).await.context("checking the latest godl release")?;
    let ver = tag.trim_start_matches('v');
    let newer = if older_version(own, ver) { ver.into() } else { String::new() };
    Ok(Found { can, newer })
}

/// Whether version `a` is older than `b`.
pub fn older_version(a: &str, b: &str) -> bool {
    let parts = |v: &str| {
        let mut n: Vec<u64> = v.split('.').map(|p| p.parse().unwrap_or(0)).collect();
        while n.last() == Some(&0) {
            n.pop();
        }
        n
    };
    parts(a) < parts(b)
}

/// Whether the Windows installer put it there: that leaves itself beside it.
fn from_setup(exe: &Path) -> bool {
    cfg!(windows) && std::env::consts::ARCH == SETUP && exe.with_file_name("godl-setup.exe").exists()
}

/// Installs over the godl in `dir`. It asks for Enter at the end, and takes
/// having no input for that.
async fn run_setup(setup: PathBuf, dir: PathBuf) -> Result<()> {
    let mut cmd = std::process::Command::new(setup);
    cmd.env("GODL_INSTALL_DIR", dir).stdin(std::process::Stdio::null());
    process::detach(&mut cmd);
    let out = Command::from(cmd).output().await.context("starting the installer")?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stdout);
        bail!("{}", said.lines().find_map(|l| l.strip_prefix("Error: ")).map_or_else(|| out.status.to_string(), String::from));
    }
    Ok(())
}

async fn update(api: &str, downloads: &str, os: &str, arch: &str, install: Install<'_>, emit: Emit<'_>) -> Result<(Outcome, String)> {
    if matches!(install, Install::Deb) {
        return Ok((Outcome::Managed, String::new()));
    }
    let tag = ghrelease::tag_name(api).await.context("checking the latest godl release")?;
    let ver = tag.trim_start_matches('v').to_string();
    if ver == VERSION {
        return Ok((Outcome::AlreadyLatest, ver));
    }
    let asset = match install {
        Install::Rpm(_) => RPM.contains(&arch).then(|| format!("godl-{ver}-1.{arch}.rpm")),
        Install::Setup(_) => Some(format!("godl-setup-{ver}.exe")),
        _ => RAW.iter().find(|r| (r.0, r.1) == (os, arch)).map(|r| format!("godl-{ver}-{}", r.2)),
    };
    let Some(asset) = asset else { return Ok((Outcome::Unsupported, ver)) };
    emit(&format!("fetching godl {ver} release checksum..."));
    let want =
        ghrelease::asset_digest(api, &asset).await.context("looking up godl's published checksum (refusing to update unverified)")?;
    let url = format!("{downloads}/{tag}/{asset}");
    let label = format!("  {asset}");
    let run = async {
        match install {
            Install::Binary(exe) => {
                emit(&format!("downloading godl {ver}..."));
                ghrelease::download_verified(&url, &exe, ".new", &want, &label, emit).await
            }
            Install::Rpm(install) => {
                let dir = PrivateDir::new()?;
                let rpm = dir.0.join(&asset);
                emit(&format!("downloading {asset}..."));
                ghrelease::download_verified(&url, &rpm, ".part", &want, &label, emit).await?;
                emit(&format!("installing {asset} (needs root)..."));
                install(rpm).await
            }
            Install::Setup(run) => {
                let dir = PrivateDir::new()?;
                let setup = dir.0.join(&asset);
                emit(&format!("downloading {asset}..."));
                ghrelease::download_verified(&url, &setup, ".part", &want, &label, emit).await?;
                emit(&format!("installing godl {ver}..."));
                run(setup).await
            }
            Install::Deb => Ok(()),
        }
    };
    run.await.context("updating godl")?;
    emit(&format!(
        "godl updated to {ver} — open godl windows (godl status, godl serve, ...) keep using the old version until reopened; \
         the background daemon restarts by itself on the next godl command"
    ));
    Ok((Outcome::Updated, ver))
}

/// A directory only this user can write to, so nobody can swap the
/// package between its check and its installation. Removed when dropped.
struct PrivateDir(PathBuf);

impl PrivateDir {
    fn new() -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("godl-update-{:016x}", rand::random::<u64>()));
        #[cfg_attr(windows, expect(unused_mut))]
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        // Fails if it exists, whoever made it.
        b.create(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(Self(dir))
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Anything else at that path — no rpm, or one that doesn't know the
/// file — counts as the .deb.
async fn rpm_owned(exe: &Path) -> bool {
    let out = Command::new("rpm").args(["-qf", "--queryformat", "%{NAME}"]).arg(exe).output().await;
    out.is_ok_and(|o| o.status.success() && o.stdout == b"godl")
}

/// Has this terminal to itself: sudo asks for a password, and dnf shows
/// what it does.
async fn install_rpm(rpm: PathBuf) -> Result<()> {
    let have = |name: &str| paths::look_path(name).is_some();
    let rpm = paths::to_string(&rpm);
    #[cfg_attr(windows, expect(unused_mut))]
    let mut argv = if have("dnf") { vec!["dnf", "install", "-y", &rpm] } else { vec!["rpm", "-U", &rpm] };
    #[cfg(unix)]
    // SAFETY: it takes nothing and can't fail.
    if unsafe { libc::geteuid() } != 0 {
        let Some(elevate) = ["sudo", "pkexec"].into_iter().find(|t| have(t)) else {
            bail!("installing a package needs root, and neither sudo nor pkexec is available — re-run \"godl update\" as root");
        };
        argv.insert(0, elevate);
    }
    let status = Command::new(argv[0]).args(&argv[1..]).kill_on_drop(true).status().await;
    match status.with_context(|| argv.join(" "))? {
        s if s.success() => Ok(()),
        s => bail!("{}: {s}", argv.join(" ")),
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, fs, sync::Mutex};

    use sha2::{Digest, Sha256};

    use super::*;
    use crate::testutil::{Reply, Server, serve};

    /// A release with one asset, whose digest is `published`'s.
    async fn release(tag: &str, asset: &str, published: &str, served: &'static str) -> Server {
        let digest = hex::encode(Sha256::digest(published));
        let api = format!(r#"{{"tag_name":"{tag}","assets":[{{"name":"{asset}","digest":"sha256:{digest}"}}]}}"#);
        let file = format!("/dl/{tag}/{asset}");
        serve(move |r| match &r.path {
            p if p == "/api" => Reply::ok(api.clone()),
            p if *p == file => Reply::ok(served),
            _ => Reply::status(404),
        })
        .await
    }

    async fn run(srv: &Server, arch: &str, install: Install<'_>) -> Result<(Outcome, String)> {
        update(&srv.url("/api"), &srv.url("/dl"), "linux", arch, install, &|_| {}).await
    }

    fn old_binary() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("godl");
        fs::write(&exe, "old").unwrap();
        (t, exe)
    }

    #[tokio::test]
    async fn replaces_the_binary() {
        let srv = release("v9.9.9", "godl-9.9.9-linux-arm64", "new", "new").await;
        let (_t, exe) = old_binary();
        assert_eq!(run(&srv, "aarch64", Install::Binary(exe.clone())).await.unwrap(), (Outcome::Updated, "9.9.9".into()));
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&exe).unwrap().permissions()) & 0o777, 0o755);
    }

    #[tokio::test]
    async fn a_wrong_digest_changes_nothing() {
        let srv = release("v9.9.9", "godl-9.9.9-linux-amd64", "legit", "tampered").await;
        let (t, exe) = old_binary();
        let e = run(&srv, "x86_64", Install::Binary(exe.clone())).await.unwrap_err();
        assert!(format!("{e:#}").contains("sha256 mismatch"), "{e:#}");
        assert_eq!(fs::read(&exe).unwrap(), b"old");
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 1);

        let srv = release("v9.9.9", "godl-9.9.9-1.x86_64.rpm", "legit", "tampered").await;
        let e = run(&srv, "x86_64", Install::Rpm(&|_| panic!("installed an unverified package"))).await.unwrap_err();
        assert!(format!("{e:#}").contains("sha256 mismatch"), "{e:#}");
    }

    #[tokio::test]
    async fn nothing_to_do() {
        let srv = release(&format!("v{VERSION}"), "x", "", "").await;
        let never: InstallRpm = &|_| panic!("installed");
        let latest = (Outcome::AlreadyLatest, VERSION.to_string());
        assert_eq!(run(&srv, "x86_64", Install::Binary("/nonexistent/godl".into())).await.unwrap(), latest);
        assert_eq!(run(&srv, "x86_64", Install::Rpm(never)).await.unwrap(), latest);
        // Without even asking what the latest is.
        assert_eq!(update("", "", "linux", "x86_64", Install::Deb, &|_| {}).await.unwrap(), (Outcome::Managed, String::new()));
        // Says what's out there even with no build to offer.
        let srv = release("v9.9.9", "x", "", "").await;
        let none = (Outcome::Unsupported, "9.9.9".to_string());
        assert_eq!(run(&srv, "riscv64", Install::Binary("/nonexistent/godl".into())).await.unwrap(), none);
        assert_eq!(run(&srv, "riscv64", Install::Rpm(never)).await.unwrap(), none);
    }

    #[tokio::test]
    async fn an_rpm_goes_to_the_package_manager() {
        let srv = release("v9.9.9", "godl-9.9.9-1.x86_64.rpm", "rpm", "rpm").await;
        static GOT: Mutex<Option<PathBuf>> = Mutex::new(None);
        let install: InstallRpm = &|p| {
            assert_eq!(fs::read(&p).unwrap(), b"rpm");
            *GOT.lock().unwrap() = Some(p);
            Box::pin(async { Ok(()) })
        };
        assert_eq!(run(&srv, "x86_64", Install::Rpm(install)).await.unwrap(), (Outcome::Updated, "9.9.9".into()));
        let p = GOT.lock().unwrap().take().unwrap();
        assert!(p.ends_with("godl-9.9.9-1.x86_64.rpm") && !p.parent().unwrap().exists());

        let refuse: InstallRpm = &|_| Box::pin(async { bail!("sudo: 3 incorrect password attempts") });
        let e = run(&srv, "x86_64", Install::Rpm(refuse)).await.unwrap_err();
        assert_eq!(format!("{e:#}"), "updating godl: sudo: 3 incorrect password attempts");
    }

    #[tokio::test]
    async fn windows_runs_the_new_installer() {
        let srv = release("v9.9.9", "godl-setup-9.9.9.exe", "new", "new").await;
        let ran = std::sync::Arc::new(Mutex::new(String::new()));
        let seen = ran.clone();
        let setup = move |p: PathBuf| -> BoxFuture<'static, Result<()>> {
            *seen.lock().unwrap() = fs::read_to_string(p).unwrap();
            Box::pin(async { Ok(()) })
        };
        assert_eq!(run(&srv, SETUP, Install::Setup(&setup)).await.unwrap(), (Outcome::Updated, "9.9.9".into()));
        assert_eq!(*ran.lock().unwrap(), "new");
        let srv = release("v9.9.9", "godl-setup-9.9.9.exe", "new", "bad").await;
        ran.lock().unwrap().clear();
        assert!(run(&srv, SETUP, Install::Setup(&setup)).await.is_err());
        assert_eq!(*ran.lock().unwrap(), "", "one that isn't the published one isn't run");
    }

    #[tokio::test]
    async fn a_look_only_finds_newer_ones() {
        let srv = release("v0.15.1", "x", "", "").await;
        let look = async |own: &str| look_at(&srv.url("/api"), own, true).await.unwrap().newer;
        assert_eq!([look("0.15.0").await, look("0.15.1").await, look("0.16.0").await], ["0.15.1", "", ""]);
    }

    /// Nothing else fails when these disagree: godl there just never
    /// finds an update.
    #[test]
    fn assets_are_the_ones_the_scripts_build() {
        let read = |n: &str| fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(n)).unwrap();
        let script = |n: &str| read(&format!("scripts/{n}"));
        let find = |re: &str, text: &str| -> BTreeSet<String> {
            regex::Regex::new(re).unwrap().captures_iter(text).map(|c| c[1].to_string()).collect()
        };
        let all = script("build-all.sh");
        let mut built = find(r"\b(linux-(?:amd64|arm\w*|386|riscv64))\b", &all);
        let mac = find(r"for arch in ([a-z0-9_ ]+);", &script("build-darwin.sh"));
        built.extend(mac.iter().flat_map(|l| l.split_whitespace()).map(|a| format!("darwin-{a}")));
        assert_eq!(built, RAW.iter().map(|r| r.2.to_string()).collect());
        let rpms = find(r#"build-rpm\.sh"?\s+"?(\w+)"#, &all);
        assert_eq!(rpms, RPM.iter().map(|a| a.to_string()).collect());

        assert!(script("build-windows-installer.sh").contains(r#"OUT="dist/godl-setup-${VERSION}.exe""#));
        assert!(script("build-windows-installer.sh").contains(&format!("TARGET={SETUP}-pc-windows")));

        // The Android app looks for its own.
        assert!(script("sign-android.sh").contains(r#"OUT="dist/godl-$VERSION-android.apk""#));
        let app = read("android/java/io/github/haritejakoduri/godl/Updates.java");
        for has in [r#""/godl-" + version + "-android.apk""#, &format!("{:?}", DOWNLOADS.trim_end_matches("/download"))] {
            assert!(app.contains(has), "{has}");
        }
    }
}
