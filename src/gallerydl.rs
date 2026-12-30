//! gallery-dl, which finds the pictures of a post as yt-dlp finds its
//! video. It's a program of its own that godl fetches from its makers the
//! first time it's needed, and keeps up to date.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::Value;

use crate::{ghrelease, httpx, paths, process, progress::Emit, store::JobOptions, webui};

/// Its makers' own builds, one for each day something changed.
const RELEASE_BASE: &str = "https://github.com/gdl-org/builds/releases/latest/download/";
const RELEASE_API: &str = "https://api.github.com/repos/gdl-org/builds/releases/latest";
/// The same as a package for any system with Python, as our Android app
/// brings one.
const PACKAGE: &str = "https://pypi.org/pypi/gallery-dl/json";
const STALE_AFTER: Duration = Duration::from_secs(24 * 3600);

/// So many pictures of one post can be chosen from.
const MOST: usize = 200;

fn asset() -> Result<&'static str> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "gallery-dl_linux",
        // For Intel, which other Macs run as well.
        ("macos", _) => "gallery-dl_macos",
        ("windows", _) => "gallery-dl_windows.exe",
        ("android", _) => "",
        _ => bail!("no prebuilt gallery-dl for {}", ghrelease::platform()),
    })
}

/// Where the latest is, and its SHA-256.
async fn latest(asset: &str) -> Result<(String, String)> {
    if asset.is_empty() {
        return package(PACKAGE).await;
    }
    Ok((format!("{RELEASE_BASE}{asset}"), ghrelease::asset_digest(RELEASE_API, asset).await?))
}

async fn package(api: &str) -> Result<(String, String)> {
    #[derive(Deserialize)]
    struct Package {
        urls: Vec<File>,
    }
    #[derive(Deserialize)]
    struct File {
        filename: String,
        url: String,
        digests: Digests,
    }
    #[derive(Deserialize)]
    struct Digests {
        sha256: String,
    }
    let resp = httpx::client(httpx::METADATA_TIMEOUT)?.get(api).send().await.map_err(httpx::plain)?;
    if resp.status() != 200 {
        return Err(httpx::refused(resp.status()));
    }
    let found: Package = resp.json().await.context("parsing what PyPI says")?;
    let wheel = found.urls.into_iter().find(|f| f.filename.ends_with("-none-any.whl")).context("PyPI has no package of it")?;
    if wheel.digests.sha256.len() != 64 {
        bail!("PyPI has no checksum of it");
    }
    Ok((wheel.url, wheel.digests.sha256))
}

/// The path of a gallery-dl to run, installing or updating godl's copy as
/// needed.
pub async fn ensure(emit: Emit<'_>) -> Result<PathBuf> {
    process::possible()?;
    let bin = ghrelease::bin_dir()?;
    let local = bin.join(ghrelease::exe_name("gallery-dl"));
    let stamp = bin.join("gallery-dl.checked");
    let _installing = ghrelease::INSTALL_LOCK.lock().await;
    let asset = match asset() {
        Ok(a) => a,
        Err(e) => {
            let Some(p) = paths::look_path("gallery-dl") else {
                return Err(anyhow!("no gallery-dl, which finds the pictures of a post: {e}, and none on PATH"));
            };
            return Ok(p);
        }
    };
    if !local.is_file() {
        emit("pictures of a post need gallery-dl; downloading it from its makers");
        install(&local, asset, emit).await.context("downloading gallery-dl")?;
        let _ = fs::write(&stamp, "");
    } else if ghrelease::is_stale(&stamp, STALE_AFTER) {
        let _ = fs::write(&stamp, "");
        // An old one beats none.
        let _ = install(&local, asset, emit).await;
    }
    // Android lets an app run only what came with it: android/ytdlp.rs.
    if cfg!(target_os = "android") { paths::app_program("ytdlp") } else { Ok(local) }
}

/// Fetches the latest unless it's there. Returns whether it wasn't.
async fn install(local: &Path, asset: &str, emit: Emit<'_>) -> Result<bool> {
    let (url, want) = latest(asset).await.context("looking up its published checksum (refusing to download unverified)")?;
    let path = local.to_path_buf();
    let have = tokio::task::spawn_blocking(move || ghrelease::hash_file(&path)).await?;
    if have.is_ok_and(|h| h.eq_ignore_ascii_case(&want)) {
        return Ok(false);
    }
    ghrelease::download_verified(&url, local, ".part", &want, "  gallery-dl", emit).await?;
    emit("gallery-dl installed (checksum verified)");
    Ok(true)
}

/// For "godl update": `None` if it was never needed.
pub async fn force_update(emit: Emit<'_>) -> Option<Result<bool>> {
    let bin = ghrelease::bin_dir().ok()?;
    let local = bin.join(ghrelease::exe_name("gallery-dl"));
    if !local.is_file() {
        return None;
    }
    let _installing = ghrelease::INSTALL_LOCK.lock().await;
    let _ = fs::write(bin.join("gallery-dl.checked"), "");
    let work = async { install(&local, asset()?, emit).await };
    Some(work.await)
}

/// Only pictures: a post's videos are yt-dlp's.
const PICTURES: &str = "extension.lower() in ('jpg', 'jpeg', 'png', 'webp', 'gif', 'avif', 'heic', 'bmp', 'tif', 'tiff', 'jfif')";

/// What every call has: nobody's own settings, only pictures, and whose
/// sign-in to use.
fn args(o: &JobOptions) -> Vec<String> {
    let mut all: Vec<String> = ["--config-ignore", "--no-input", "--no-colors", "--filter", PICTURES].map(String::from).into();
    let (mut agent, mut others) = (None, serde_json::Map::new());
    for (name, value) in o.headers.iter().filter_map(|h| crate::reqhdr::parse_header(h).ok()) {
        if name.to_string().eq_ignore_ascii_case("user-agent") {
            agent = Some(value.to_string());
        } else {
            others.insert(name.to_string(), value.to_string().into());
        }
    }
    all.extend(agent.into_iter().flat_map(|a| ["--user-agent".into(), a]));
    if !others.is_empty() {
        all.extend(["-o".into(), format!("downloader.http.headers={}", Value::Object(others))]);
    }
    for (flag, v) in [("--cookies", &o.cookies_file), ("--cookies-from-browser", &o.cookies_from_browser)] {
        if !v.is_empty() {
            all.extend([flag.into(), v.clone()]);
        }
    }
    all
}

/// Has it run as gallery-dl: on Android it's the program that yt-dlp is, too.
pub fn command(exe: &Path, args: Vec<String>) -> tokio::process::Command {
    let mut c = webui::tool(exe, args);
    // On Windows it'd leave out what the system's code page doesn't have.
    c.env("GODL_RUN", "gallery-dl").env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
    c
}

/// The arguments for downloading a post's pictures: the `chosen`, counted
/// from 1, or all of them.
pub fn download_args(o: &JobOptions, output: &str, rate: i64) -> Vec<String> {
    let mut all = args(o);
    all.extend(["-o".into(), "output.mode=pipe".into(), "-D".into(), output.into()]);
    if !o.chosen.is_empty() {
        let which: Vec<_> = o.chosen.iter().map(usize::to_string).collect();
        all.extend(["--range".into(), which.join(",")]);
    }
    if rate > 0 {
        all.extend(["--limit-rate".into(), rate.to_string()]);
    }
    if cfg!(target_os = "android") {
        all.push("--windows-filenames".into());
    }
    all.push("--".into());
    all
}

/// A post's pictures.
#[derive(Debug, Default, PartialEq)]
pub struct Post {
    pub title: String,
    /// Links to them, small if the site has them so.
    pub pictures: Vec<Picture>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Picture {
    pub link: String,
    pub width: i64,
    pub height: i64,
}

/// Asks what pictures there are.
pub async fn look(exe: &Path, link: &str, o: &JobOptions) -> Result<Post> {
    let mut all = args(o);
    all.extend(["-j".into(), "--range".into(), format!("1-{MOST}"), "--".into(), link.into()]);
    let out = command(exe, all).output().await.context("starting gallery-dl")?;
    let post = read(&out.stdout);
    if post.as_ref().is_ok_and(|p| !p.pictures.is_empty()) {
        return post;
    }
    match String::from_utf8_lossy(&out.stderr).lines().filter_map(error).next_back() {
        Some(why) => bail!("{why}"),
        None => post,
    }
}

/// What it says went wrong: "[instagram][error] …".
pub fn error(line: &str) -> Option<&str> {
    line.strip_prefix('[')?.split_once("[error] ").map(|(_, why)| why.trim())
}

fn read(json: &[u8]) -> Result<Post> {
    let all: Vec<Vec<Value>> = serde_json::from_slice(json).context("reading gallery-dl's answer")?;
    let mut post = Post::default();
    for m in &all {
        match (m.first().and_then(Value::as_i64), m.get(1), m.get(2)) {
            (Some(3), Some(Value::String(url)), Some(about)) if url.starts_with("http") => {
                let size = |name: &str| about.get(name).and_then(Value::as_i64).unwrap_or_default();
                post.pictures.push(Picture { link: small(url, about), width: size("width"), height: size("height") });
                if post.title.is_empty() {
                    post.title = title(about);
                }
            }
            (Some(-1), Some(e), _) if post.pictures.is_empty() => {
                bail!("{}", e.get("message").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("the site didn't hand it over"))
            }
            _ => {}
        }
    }
    Ok(post)
}

/// What a post says, wherever its site has that.
fn title(about: &Value) -> String {
    let text = |v: &Value| match v {
        Value::String(s) => s.split_whitespace().collect::<Vec<_>>().join(" "),
        Value::Object(o) => o.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
        _ => String::new(),
    };
    let first = |names: &[&str]| names.iter().filter_map(|n| about.get(*n)).map(text).find(|s| !s.is_empty()).unwrap_or_default();
    let said = first(&["title", "content", "description", "summary", "text"]);
    let by = first(&["username", "author", "user", "blog_name", "pinner"]);
    let all = if said.is_empty() && !by.is_empty() { format!("Pictures by {by}") } else { said };
    crate::format::truncate(&all, 120)
}

/// The same picture as the site shows it in a list.
fn small(url: &str, about: &Value) -> String {
    if let Some(s) = about.get("thumbnail").or(about.get("display_url")).and_then(Value::as_str).filter(|s| s.starts_with("https://")) {
        return s.into();
    }
    if url.contains("://pbs.twimg.com/") {
        return url.replace("name=orig", "name=small").replace("name=4096x4096", "name=small");
    }
    if url.contains("://i.pinimg.com/originals/") {
        return url.replace("/originals/", "/236x/");
    }
    url.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, serve};

    #[test]
    fn what_a_post_has() {
        let p = read(
            br#"[[2, {"content": "Three\n days"}],
            [3, "https://pbs.twimg.com/media/a?format=jpg&name=orig", {"content": "Three\n days", "width": 1200, "height": 800, "extension": "jpg"}],
            [3, "ytdl:https://x/v", {"extension": "mp4"}], [3, "https://i.pinimg.com/originals/b.jpg", {"width": null}]]"#,
        )
        .unwrap();
        assert_eq!(p.title, "Three days");
        assert_eq!(p.pictures[0], Picture { link: "https://pbs.twimg.com/media/a?format=jpg&name=small".into(), width: 1200, height: 800 });
        assert_eq!((p.pictures.len(), p.pictures[1].link.as_str()), (2, "https://i.pinimg.com/236x/b.jpg"));
        assert_eq!(title(&serde_json::json!({"content": "", "author": {"name": "k"}})), "Pictures by k");
        let e = read(br#"[[-1, {"error": "AuthRequired", "message": "'authenticated cookies' needed to access this post"}]]"#).unwrap_err();
        assert_eq!(crate::refusal::of(&e.to_string()), Some(crate::refusal::Refused::Account));
        assert!(read(b"").is_err() && read(b"[]").unwrap().pictures.is_empty());
        assert_eq!(error("[instagram][error] HTTP redirect to login page (x)"), Some("HTTP redirect to login page (x)"));
        assert_eq!(error("[instagram][warning] slow"), None);
    }

    #[test]
    fn how_its_asked() {
        let o =
            JobOptions { chosen: vec![1, 3], cookies_from_browser: "firefox".into(), headers: vec!["A: b".into()], ..Default::default() };
        let all = download_args(&o, "/out", 5);
        let has = |two: [&str; 2]| all.windows(2).any(|w| w == two);
        assert!(has(["--range", "1,3"]) && has(["--cookies-from-browser", "firefox"]) && has(["-D", "/out"]) && has(["--limit-rate", "5"]));
        assert!(has(["-o", r#"downloader.http.headers={"A":"b"}"#]) && all.last().unwrap() == "--", "{all:?}");
    }

    #[tokio::test]
    async fn the_package_for_android() {
        let sum = "a".repeat(64);
        let json = format!(
            r#"{{"urls":[{{"filename":"g.tar.gz","url":"u1","digests":{{"sha256":"x"}}}},
            {{"filename":"g-1-py3-none-any.whl","url":"u2","digests":{{"sha256":"{sum}"}}}}]}}"#
        );
        let srv = serve(move |_| Reply::ok(json.clone())).await;
        assert_eq!(package(&srv.url("/")).await.unwrap(), ("u2".into(), sum));
    }
}
