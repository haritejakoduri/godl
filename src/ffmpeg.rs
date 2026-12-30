//! Finds ffmpeg and ffprobe, which yt-dlp merges separate video and audio
//! with. On x86-64 Linux and Windows godl keeps its own copy of the BtbN
//! static build; elsewhere an installed one is used.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};

use crate::{
    ghrelease::{self, TempFile},
    paths, process,
    progress::{Emit, Reporter},
};

const RELEASE_BASE: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/";
const RELEASE_API: &str = "https://api.github.com/repos/BtbN/FFmpeg-Builds/releases/latest";
const STALE_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);

fn asset() -> Result<&'static str> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "ffmpeg-master-latest-linux64-gpl.tar.xz",
        ("windows", "x86_64") => "ffmpeg-master-latest-win64-gpl.zip",
        _ => bail!("no prebuilt ffmpeg for {}", ghrelease::platform()),
    })
}

fn bin_names() -> [String; 2] {
    [ghrelease::exe_name("ffmpeg"), ghrelease::exe_name("ffprobe")]
}

type Look<'a> = &'a (dyn Fn(&str) -> Option<PathBuf> + Sync);

/// The directory of an installed ffmpeg. ffprobe is required too: without
/// it yt-dlp fails partway through a merge rather than here.
fn system_dir(look: Look) -> Option<PathBuf> {
    let [ffmpeg, ffprobe] = bin_names();
    look(&ffprobe)?;
    Some(look(&ffmpeg)?.parent()?.to_path_buf())
}

/// The program itself.
pub async fn exe(emit: Emit<'_>) -> Result<PathBuf> {
    let at = ensure(emit).await?;
    Ok(if at.is_dir() { at.join(ghrelease::exe_name("ffmpeg")) } else { at })
}

/// A directory holding ffmpeg and ffprobe, installing or updating godl's
/// copy as needed. In the Android app, which comes with them under names of
/// their own, it's ffmpeg's path; yt-dlp finds the other one by it.
pub async fn ensure(emit: Emit<'_>) -> Result<PathBuf> {
    if cfg!(target_os = "android") {
        return paths::app_program("ffmpeg");
    }
    process::possible()?;
    ensure_in(&ghrelease::bin_dir()?, asset(), &paths::look_path, emit).await
}

/// ffmpeg, if it's here already.
pub fn here() -> Option<PathBuf> {
    let own = ghrelease::bin_dir().ok()?.join(&bin_names()[0]);
    if own.is_file() { Some(own) } else { Some(system_dir(&paths::look_path)?.join(&bin_names()[0])) }
}

/// ffmpeg or ffprobe itself.
pub async fn program(name: &str) -> Result<PathBuf> {
    if cfg!(target_os = "android") {
        return paths::app_program(name);
    }
    Ok(ensure(&|_| {}).await?.join(ghrelease::exe_name(name)))
}

/// The installed archive's digest. The extracted binaries can't be hashed
/// back to it, so it has to be remembered.
fn version_file(bin: &Path) -> PathBuf {
    bin.join("ffmpeg.version")
}

async fn ensure_in(bin: &Path, asset: Result<&'static str>, look: Look<'_>, emit: Emit<'_>) -> Result<PathBuf> {
    let stamp = bin.join("ffmpeg.checked");
    let _installing = ghrelease::INSTALL_LOCK.lock().await;
    if bin.join(&bin_names()[0]).is_file() {
        if ghrelease::is_stale(&stamp, STALE_AFTER) {
            let _ = fs::write(&stamp, "");
            let _ = check_and_update(bin, emit).await;
        }
        return Ok(bin.to_path_buf());
    }
    let asset = match asset {
        Ok(a) => a,
        Err(e) => {
            if let Some(dir) = system_dir(look) {
                emit(&format!("using the ffmpeg already installed in {}", dir.display()));
                return Ok(dir);
            }
            return Err(anyhow!("no ffmpeg: {e}, and none on PATH (install it yourself, e.g. via your OS package manager)"));
        }
    };
    emit("fetching ffmpeg release checksum...");
    let want = ghrelease::asset_digest(RELEASE_API, asset)
        .await
        .context("looking up ffmpeg's published checksum (refusing to download unverified)")?;
    emit(&format!("ffmpeg not found; downloading a static build from {RELEASE_BASE}{asset} (one-time download, a couple hundred MB)"));
    install(bin, asset, &want, emit).await?;
    let _ = fs::write(&stamp, "");
    emit(&format!("ffmpeg installed to {}", bin.display()));
    Ok(bin.to_path_buf())
}

/// Downloads the archive whole and verifies it before extracting any
/// executable from it.
async fn install(bin: &Path, asset: &'static str, want: &str, emit: Emit<'_>) -> Result<()> {
    let archive = TempFile(bin.join(format!("ffmpeg-download-{asset}")));
    let got = ghrelease::download(&format!("{RELEASE_BASE}{asset}"), &archive.0, "  downloading ffmpeg", emit)
        .await
        .context("downloading ffmpeg")?;
    ghrelease::verify(&got, want)?;
    // Unpacking takes long enough on its own to look like a hang, so its
    // progress comes back from the blocking thread too.
    let bar = Reporter::new("  extracting ffmpeg", emit);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let dir = bin.to_path_buf();
    let work = tokio::task::spawn_blocking(move || {
        extract(&archive.0, &dir, &bin_names(), &|done, total| {
            let _ = tx.send((done, total));
        })
    });
    while let Some((done, total)) = rx.recv().await {
        bar.report(done, total);
    }
    work.await?.context("extracting ffmpeg")?;
    let _ = fs::write(version_file(bin), want);
    Ok(())
}

struct Counting<'a> {
    file: fs::File,
    done: i64,
    total: i64,
    report: &'a dyn Fn(i64, i64),
}

impl io::Read for Counting<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(buf)?;
        self.done += n as i64;
        (self.report)(self.done, self.total);
        Ok(n)
    }
}

/// Writes the files of `archive` whose base name is in `want` to `dir`.
fn extract(archive: &Path, dir: &Path, want: &[String], report: &dyn Fn(i64, i64)) -> Result<()> {
    let mut missing = want.to_vec();
    let file = fs::File::open(archive)?;
    let mut take = |name: String, from: &mut dyn io::Read| -> Result<()> {
        if let Some(i) = missing.iter().position(|m| *m == name) {
            ghrelease::write_executable(&dir.join(&name), from)?;
            missing.remove(i);
        }
        Ok(())
    };
    if archive.extension().is_some_and(|e| e == "zip") {
        let mut zip = zip::ZipArchive::new(file)?;
        for i in 0..zip.len() {
            let mut f = zip.by_index(i)?;
            let name = paths::base_name(&f.name()?);
            take(name, &mut f)?;
        }
    } else {
        let total = file.metadata()?.len() as i64;
        let counted = io::BufReader::with_capacity(256 * 1024, Counting { file, done: 0, total, report });
        let mut tar = tar::Archive::new(liblzma::read::XzDecoder::new_multi_decoder(counted));
        for entry in tar.entries()? {
            let mut e = entry?;
            let name = e.path()?.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            take(name, &mut e)?;
        }
    }
    if !missing.is_empty() {
        bail!("archive missing expected file(s): {}", missing.join(", "));
    }
    Ok(())
}

async fn check_and_update(bin: &Path, emit: Emit<'_>) -> Result<bool> {
    let asset = asset()?;
    let latest = ghrelease::asset_digest(RELEASE_API, asset).await?;
    if fs::read_to_string(version_file(bin)).is_ok_and(|v| v.trim().eq_ignore_ascii_case(&latest)) {
        return Ok(false);
    }
    emit("installing the latest ffmpeg build...");
    install(bin, asset, &latest, emit).await.context("updating ffmpeg")?;
    emit("ffmpeg updated to the latest build");
    Ok(true)
}

/// Checks for a newer build now, for "godl update". Returns whether one
/// was installed.
pub async fn force_update(emit: Emit<'_>) -> Result<bool> {
    let bin = ghrelease::bin_dir()?;
    if !bin.join(&bin_names()[0]).is_file() {
        bail!("no managed ffmpeg installed yet (run a social download first to install one)");
    }
    let _installing = ghrelease::INSTALL_LOCK.lock().await;
    let _ = fs::write(bin.join("ffmpeg.checked"), "");
    check_and_update(&bin, emit).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn uses_an_installed_one_where_no_build_exists() {
        let t = tempfile::tempdir().unwrap();
        let none = || Err(anyhow!("no prebuilt ffmpeg for macos/aarch64"));
        let brew: Look = &|n| Some(Path::new("/opt/homebrew/bin").join(n));
        assert_eq!(ensure_in(t.path(), none(), brew, &|_| {}).await.unwrap(), Path::new("/opt/homebrew/bin"));
        let e = ensure_in(t.path(), none(), &|_| None, &|_| {}).await.unwrap_err().to_string();
        assert!(e.contains("macos/aarch64") && e.contains("none on PATH"), "{e}");
        // ffmpeg without ffprobe is no use.
        assert!(system_dir(&|n| (!n.starts_with("ffprobe")).then(|| n.into())).is_none());
    }

    #[test]
    fn extracts_both_archive_kinds() {
        let t = tempfile::tempdir().unwrap();
        let want = ["ffmpeg".to_string(), "ffprobe".to_string()];

        let txz = t.path().join("a.tar.xz");
        let mut tar = tar::Builder::new(liblzma::write::XzEncoder::new(fs::File::create(&txz).unwrap(), 1));
        for (name, body) in [("b/bin/ffmpeg", "FF"), ("b/doc/x", "no"), ("b/bin/ffprobe", "FP")] {
            let mut h = tar::Header::new_gnu();
            h.set_size(2);
            h.set_mode(0o644);
            tar.append_data(&mut h, name, body.as_bytes()).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();

        let zipf = t.path().join("a.zip");
        let mut z = zip::ZipWriter::new(fs::File::create(&zipf).unwrap());
        for (name, body) in [("b/bin/ffmpeg", "FF"), ("b/bin/ffprobe", "FP")] {
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            io::Write::write_all(&mut z, body.as_bytes()).unwrap();
        }
        z.finish().unwrap();

        for a in [txz, zipf] {
            let out = tempfile::tempdir().unwrap();
            extract(&a, out.path(), &want, &|_, _| {}).unwrap();
            assert_eq!(fs::read(out.path().join("ffmpeg")).unwrap(), b"FF");
            assert_eq!(fs::read(out.path().join("ffprobe")).unwrap(), b"FP");
            let e = extract(&a, out.path(), &["other".to_string()], &|_, _| {}).unwrap_err();
            assert!(e.to_string().contains("other"));
        }
    }
}
