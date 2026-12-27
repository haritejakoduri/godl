//! Fetches files from GitHub Releases, verified against the SHA-256
//! digest GitHub's API reports for each asset. That catches corruption
//! and tampering in transit, not a compromised upstream account.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{
    httpx::{self, Body, Transfer},
    paths,
    progress::{Emit, Reporter},
};

/// Held while installing yt-dlp, ffmpeg or deno, so two downloads that
/// need one at once don't write the same temp file.
pub static INSTALL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Deserialize)]
struct Release {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
}

/// `api` is one release object's URL, such as
/// `https://api.github.com/repos/OWNER/REPO/releases/latest`.
async fn release(api: &str) -> Result<Release> {
    let client = httpx::client(httpx::METADATA_TIMEOUT)?;
    let resp = client
        .get(api)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(httpx::plain)
        .context("fetching release metadata")?;
    if resp.status() != 200 {
        bail!("fetching release metadata: {}", httpx::refused(resp.status()));
    }
    resp.json().await.context("parsing release metadata")
}

pub async fn asset_digest(api: &str, asset: &str) -> Result<String> {
    let r = release(api).await?;
    let Some(a) = r.assets.into_iter().find(|a| a.name == asset) else {
        bail!("asset {asset} not found in release metadata");
    };
    match a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")) {
        Some(hex) if hex.len() == 64 => Ok(hex.to_string()),
        _ => bail!("release metadata for {asset} has no sha256 digest"),
    }
}

/// The same from a release's own list of checksums at `url`. GitHub's API
/// answers only 60 questions an hour from one address, and on a mobile
/// network many phones share one. Files have no such limit.
pub async fn listed_digest(url: &str, asset: &str) -> Result<String> {
    let resp = httpx::client(httpx::METADATA_TIMEOUT)?.get(url).send().await.map_err(httpx::plain).context("fetching the checksums")?;
    if resp.status() != 200 {
        bail!("fetching the checksums: {}", httpx::refused(resp.status()));
    }
    let list = resp.text().await.context("reading the checksums")?;
    let found = list.lines().filter_map(|l| l.split_once("  ")).find(|(hash, name)| hash.len() == 64 && *name == asset);
    Ok(found.with_context(|| format!("{asset} isn't among the checksums"))?.0.to_string())
}

/// The release's git tag, such as "v0.9.7".
pub async fn tag_name(api: &str) -> Result<String> {
    let r = release(api).await?;
    if r.tag_name.is_empty() {
        bail!("release metadata has no tag_name");
    }
    Ok(r.tag_name)
}

pub fn verify(got: &str, want: &str) -> Result<()> {
    if !got.eq_ignore_ascii_case(want) {
        bail!("sha256 mismatch: downloaded file doesn't match GitHub's published digest (got {got}, want {want}) — refusing to use it");
    }
    Ok(())
}

/// Fetches `url` to `dest` as an executable. Nothing changes at `dest`
/// unless the content matches `want`: it is staged beside it (as `dest` +
/// `tmp_suffix`) and renamed. Bytes are shown as progress on `label`.
pub async fn download_verified(url: &str, dest: &Path, tmp_suffix: &str, want: &str, label: &str, emit: Emit<'_>) -> Result<()> {
    let tmp = TempFile(paths::with_suffix(dest, tmp_suffix));
    let got = download(url, &tmp.0, label, emit).await?;
    verify(&got, want)?;
    make_executable(&tmp.0)?;
    fs::rename(&tmp.0, dest)?;
    Ok(())
}

/// Fetches `url` to `dest`, returning the content's SHA-256.
pub async fn download(url: &str, dest: &Path, label: &str, emit: Emit<'_>) -> Result<String> {
    let resp = Transfer::new(false)?.send(|c| c.get(url).timeout(httpx::BINARY_FETCH_TIMEOUT)).await?;
    if resp.status() != 200 {
        return Err(httpx::refused(resp.status()));
    }
    let total = httpx::content_length(&resp).max(0);
    let bar = Reporter::new(label, emit);
    let mut f = fs::File::create(dest).with_context(|| format!("creating {}", dest.display()))?;
    let mut hash = Sha256::new();
    let mut body = Body::new(resp);
    let mut done = 0;
    while let Some(data) = body.next().await? {
        io::Write::write_all(&mut f, &data)?;
        hash.update(&data);
        done += data.len() as i64;
        bar.report(done, total);
    }
    Ok(hex::encode(hash.finalize()))
}

/// A path removed when dropped, whether or not anything is there: an
/// abandoned download cleans up after itself.
pub struct TempFile(pub PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn make_executable(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    let _ = path;
    Ok(())
}

/// Writes an executable extracted from an archive, atomically.
pub fn write_executable(dest: &Path, mut from: impl io::Read) -> Result<()> {
    let tmp = TempFile(paths::with_suffix(dest, ".part"));
    io::copy(&mut from, &mut fs::File::create(&tmp.0)?)?;
    make_executable(&tmp.0)?;
    fs::rename(&tmp.0, dest)?;
    Ok(())
}

pub fn hash_file(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    loop {
        match io::Read::read(&mut f, &mut buf)? {
            0 => return Ok(hex::encode(h.finalize())),
            n => h.update(&buf[..n]),
        }
    }
}

/// Whether a "last checked" stamp file is missing or older than `window`.
pub fn is_stale(stamp: &Path, window: Duration) -> bool {
    match fs::metadata(stamp).and_then(|m| m.modified()) {
        // An mtime in the future counts as fresh.
        Ok(t) => t.elapsed().is_ok_and(|e| e >= window),
        Err(_) => true,
    }
}

/// Where the tools godl manages live.
pub fn bin_dir() -> Result<PathBuf> {
    let dir = paths::data_dir()?.join("bin");
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

pub fn exe_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// "linux/x86_64", for messages about a platform nothing is built for.
pub fn platform() -> String {
    format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, serve};

    #[tokio::test]
    async fn verified_download_replaces_only_on_a_match() {
        let srv = serve(|_| Reply::ok("new")).await;
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("tool");
        fs::write(&dest, "old").unwrap();
        let e = download_verified(&srv.url("/"), &dest, ".new", &"0".repeat(64), "x", &|_| {}).await.unwrap_err();
        assert!(e.to_string().contains("sha256 mismatch"), "{e}");
        assert_eq!(fs::read(&dest).unwrap(), b"old");
        let want = hex::encode(Sha256::digest("new")).to_uppercase();
        download_verified(&srv.url("/"), &dest, ".new", &want, "x", &|_| {}).await.unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new");
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 1, "no temp file left behind");
        assert_eq!(hash_file(&dest).unwrap(), want.to_lowercase());
    }

    #[tokio::test]
    async fn digests_come_from_the_api() {
        let d = "a".repeat(64);
        let json = format!(r#"{{"tag_name":"v1.2","assets":[{{"name":"a","digest":"sha256:{d}"}},{{"name":"b","digest":null}}]}}"#);
        let srv = serve(move |r| if r.path == "/none" { Reply::status(404) } else { Reply::ok(json.clone()) }).await;
        assert_eq!(asset_digest(&srv.url("/r"), "a").await.unwrap(), d);
        assert!(asset_digest(&srv.url("/r"), "b").await.is_err());
        assert!(asset_digest(&srv.url("/r"), "c").await.is_err());
        assert_eq!(tag_name(&srv.url("/r")).await.unwrap(), "v1.2");
        assert!(tag_name(&srv.url("/none")).await.unwrap_err().to_string().contains("404 Not Found"));
    }

    #[tokio::test]
    async fn digests_come_from_a_list_too() {
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let list = format!("{a}  tool.exe\n{b}  tool\n");
        let srv = serve(move |r| if r.path == "/none" { Reply::status(404) } else { Reply::ok(list.clone()) }).await;
        assert_eq!(listed_digest(&srv.url("/s"), "tool").await.unwrap(), b);
        assert!(listed_digest(&srv.url("/s"), "too").await.unwrap_err().to_string().contains("isn't among"));
        assert!(listed_digest(&srv.url("/none"), "tool").await.unwrap_err().to_string().contains("404 Not Found"));
    }

    #[test]
    fn staleness() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("stamp");
        let hour = Duration::from_secs(3600);
        assert!(is_stale(&p, hour));
        let f = fs::File::create(&p).unwrap();
        assert!(!is_stale(&p, hour));
        f.set_modified(std::time::SystemTime::now() - 2 * hour).unwrap();
        assert!(is_stale(&p, hour));
    }
}
