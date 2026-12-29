//! Finds yt-dlp for "godl social". Where yt-dlp publishes a standalone
//! build, godl keeps its own copy current and ignores PATH; elsewhere an
//! installed one is used.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};

use crate::{ghrelease, paths, process, progress::Emit};

const RELEASE_BASE: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/";
const RELEASE_API: &str = "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest";

/// Sites change often, so yt-dlp has to keep up — but not at the price
/// of a GitHub API call per download.
const STALE_AFTER: Duration = Duration::from_secs(24 * 3600);

fn asset() -> Result<&'static str> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "aarch64") => "yt-dlp_linux_aarch64",
        ("linux", "x86_64") => "yt-dlp_linux",
        ("macos", _) => "yt-dlp_macos",
        ("windows", _) => "yt-dlp.exe",
        // For any system with Python, as our app brings one.
        ("android", _) => "yt-dlp",
        _ => bail!("no prebuilt yt-dlp binary for {}", ghrelease::platform()),
    })
}

type Look<'a> = &'a (dyn Fn(&str) -> Option<PathBuf> + Sync);

/// The path of a yt-dlp to run, installing or updating godl's copy as
/// needed.
pub async fn ensure(emit: Emit<'_>) -> Result<PathBuf> {
    process::possible()?;
    let found = ensure_in(&ghrelease::bin_dir()?, asset(), &paths::look_path, emit).await?;
    // Android lets an app run only what came with it. That's a program
    // which reads what was found: android/ytdlp.rs.
    if cfg!(target_os = "android") { paths::app_program("ytdlp") } else { Ok(found) }
}

async fn latest_digest(asset: &str) -> Result<String> {
    match ghrelease::asset_digest(RELEASE_API, asset).await {
        Err(e) => ghrelease::listed_digest(&format!("{RELEASE_BASE}SHA2-256SUMS"), asset).await.map_err(|_| e),
        found => found,
    }
}

async fn ensure_in(bin: &Path, asset: Result<&str>, look: Look<'_>, emit: Emit<'_>) -> Result<PathBuf> {
    let local = bin.join(ghrelease::exe_name("yt-dlp"));
    let stamp = bin.join("yt-dlp.checked");
    let _installing = ghrelease::INSTALL_LOCK.lock().await;
    if local.is_file() {
        if ghrelease::is_stale(&stamp, STALE_AFTER) {
            let _ = fs::write(&stamp, "");
            // A stale yt-dlp beats failing the download over a failed check.
            let _ = check_and_update(&local, emit).await;
        }
        return Ok(local);
    }
    let asset = match asset {
        Ok(a) => a,
        Err(e) => {
            if let Some(p) = look("yt-dlp") {
                emit(&format!("using the yt-dlp already installed at {}", p.display()));
                return Ok(p);
            }
            return Err(anyhow!("no yt-dlp: {e}, and none on PATH (install it yourself: https://github.com/yt-dlp/yt-dlp#installation)"));
        }
    };
    emit("fetching yt-dlp release checksum...");
    let want = latest_digest(asset).await.context("looking up yt-dlp's published checksum (refusing to download unverified)")?;
    let url = format!("{RELEASE_BASE}{asset}");
    emit(&format!("yt-dlp not found; downloading a standalone copy from {url}"));
    ghrelease::download_verified(&url, &local, ".part", &want, "  yt-dlp", emit).await.context("downloading yt-dlp")?;
    let _ = fs::write(&stamp, "");
    emit(&format!("yt-dlp installed to {} (checksum verified)", local.display()));
    Ok(local)
}

/// Replaces the installed copy if its digest isn't the latest release's.
async fn check_and_update(local: &Path, emit: Emit<'_>) -> Result<bool> {
    let asset = asset()?;
    let latest = latest_digest(asset).await?;
    let path = local.to_path_buf();
    let current = tokio::task::spawn_blocking(move || ghrelease::hash_file(&path)).await?;
    if current.is_ok_and(|c| c.eq_ignore_ascii_case(&latest)) {
        return Ok(false);
    }
    emit("installing the latest yt-dlp release...");
    ghrelease::download_verified(&format!("{RELEASE_BASE}{asset}"), local, ".part", &latest, "  yt-dlp", emit)
        .await
        .context("updating yt-dlp")?;
    emit("yt-dlp updated to the latest release");
    Ok(true)
}

/// Checks for a newer release now, for "godl update". Returns whether one
/// was installed.
pub async fn force_update(emit: Emit<'_>) -> Result<bool> {
    let bin = ghrelease::bin_dir()?;
    let local = bin.join(ghrelease::exe_name("yt-dlp"));
    if !local.is_file() {
        bail!("no managed yt-dlp installed yet (run a social download first to install one)");
    }
    let _installing = ghrelease::INSTALL_LOCK.lock().await;
    let _ = fs::write(bin.join("yt-dlp.checked"), "");
    check_and_update(&local, emit).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn uses_an_installed_one_where_nothing_is_published() {
        let t = tempfile::tempdir().unwrap();
        let none = || Err(anyhow!("no prebuilt yt-dlp binary for android/arm64"));
        let got = ensure_in(t.path(), none(), &|n| (n == "yt-dlp").then(|| "/usr/bin/yt-dlp".into()), &|_| {}).await.unwrap();
        assert_eq!(got, Path::new("/usr/bin/yt-dlp"));
        let e = ensure_in(t.path(), none(), &|_| None, &|_| {}).await.unwrap_err().to_string();
        assert!(e.contains("android/arm64") && e.contains("none on PATH"), "{e}");
    }

    #[tokio::test]
    async fn prefers_the_managed_copy() {
        let t = tempfile::tempdir().unwrap();
        let local = t.path().join(ghrelease::exe_name("yt-dlp"));
        fs::write(&local, "").unwrap();
        fs::write(t.path().join("yt-dlp.checked"), "").unwrap();
        let got = ensure_in(t.path(), Ok("x"), &|_| panic!("PATH consulted"), &|_| {}).await.unwrap();
        assert_eq!(got, local);
    }
}
