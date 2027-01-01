//! Plays things in mpv, or VLC where there's no mpv. Both have to be
//! installed already: neither has a download whose publisher vouches for
//! its checksum, as yt-dlp's and ffmpeg's do.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use base64::Engine;

use crate::{browsers, jsruntime, paths, process, progress::Emit, proxy, social, sponsor, store::JobOptions, ytdlp};

/// For the yt-dlp call VLC needs, which only fetches a page's metadata.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Auth {
    pub username: String,
    pub password: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Player {
    Mpv,
    Vlc,
}

fn install_hint() -> &'static str {
    match std::env::consts::OS {
        "windows" => "winget install mpv-player.mpv-CI.MSVC",
        "macos" => "brew install mpv",
        _ => "your distro's package manager, e.g. apt install mpv / dnf install mpv / pacman -S mpv",
    }
}

/// Where VLC's Windows installer puts it, which isn't on PATH.
fn vlc_install_paths(os: &str, env: &dyn Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    if os != "windows" {
        return vec![];
    }
    let roots = ["ProgramFiles", "ProgramFiles(x86)"].into_iter().filter_map(env).filter(|d| !d.is_empty());
    roots.map(|d| format!(r"{d}\VideoLAN\VLC\vlc.exe").into()).collect()
}

fn find() -> Result<(PathBuf, Player)> {
    find_with(&paths::look_path, &vlc_install_paths(std::env::consts::OS, &|k| std::env::var(k).ok()))
}

fn find_with(look: &dyn Fn(&str) -> Option<PathBuf>, vlc_paths: &[PathBuf]) -> Result<(PathBuf, Player)> {
    if let Some(p) = look("mpv") {
        return Ok((p, Player::Mpv));
    }
    if let Some(p) = look("vlc").or_else(|| vlc_paths.iter().find(|p| p.exists()).cloned()) {
        return Ok((p, Player::Vlc));
    }
    bail!("no media player found — install mpv ({}) or VLC (https://www.videolan.org/vlc/) to use this", install_hint())
}

/// Which player [`play`] would launch: "mpv" or "vlc".
pub fn name() -> Result<&'static str> {
    Ok(match find()?.1 {
        Player::Mpv => "mpv",
        Player::Vlc => "vlc",
    })
}

/// Starts the player on a file or URL and doesn't wait for it.
///
/// Credentials go in flags rather than the URL. Either way they show in
/// the process list, but players also save the URLs they opened.
pub fn play(target: &str, auth: Option<&Auth>) -> Result<()> {
    play_past(target, auth, &[])
}

/// The same, with what's known of its sponsor parts beyond what the file
/// itself says.
pub fn play_past(target: &str, auth: Option<&Auth>, parts: &[sponsor::Segment]) -> Result<()> {
    let (exe, player) = find()?;
    let mut args = auth.map(|a| auth_args(player, a)).unwrap_or_default();
    args.extend(skip_args(player, sponsor::chosen(), parts));
    args.push(target.into());
    launch(&exe, &args)
}

/// mpv itself, which can be talked to while it plays. VLC can't.
pub fn found() -> Option<PathBuf> {
    find().ok().filter(|(_, player)| *player == Player::Mpv).map(|(exe, _)| exe)
}

/// Plays a file from `at` on, in seconds, and says whether it can be talked
/// to, at `ipc`.
pub fn play_from(target: &str, parts: &[sponsor::Segment], at: f64, ipc: &str) -> Result<bool> {
    let (exe, player) = find()?;
    let mut args = skip_args(player, sponsor::chosen(), parts);
    args.extend(match player {
        Player::Mpv => vec![format!("--start={at:.1}"), format!("--input-ipc-server={ipc}")],
        Player::Vlc => vec![format!("--start-time={at:.1}")],
    });
    args.push(target.into());
    launch(&exe, &args).map(|()| player == Player::Mpv)
}

/// Plays a TV channel, with what its server wants to be told.
pub fn play_channel(name: &str, url: &str, headers: &[String]) -> Result<()> {
    let (exe, player) = find()?;
    let mut args = match player {
        Player::Mpv => vec![format!("--force-media-title={name}")],
        Player::Vlc => vec![format!("--meta-title={name}")],
    };
    for h in headers {
        let (what, value) = h.split_once(':').map(|(n, v)| (n.trim().to_lowercase(), v.trim())).unwrap_or_default();
        args.extend(match (player, &what[..]) {
            (_, "") => None,
            (Player::Mpv, _) => Some(format!("--http-header-fields-append={h}")),
            (Player::Vlc, "user-agent") => Some(format!("--http-user-agent={value}")),
            (Player::Vlc, "referer") => Some(format!("--http-referrer={value}")),
            _ => None,
        });
    }
    args.extend(["--".into(), url.into()]);
    launch(&exe, &args)
}

/// Has mpv skip sponsor parts, unless that's off. VLC has no way to.
fn skip_args(player: Player, mode: sponsor::Mode, parts: &[sponsor::Segment]) -> Vec<String> {
    if player != Player::Mpv || mode == sponsor::Mode::Off { vec![] } else { sponsor::mpv_args(parts) }
}

/// What's marked in the video at a link, if godl may ask and hears it soon.
async fn marked(player: Player, link: &str) -> Vec<sponsor::Segment> {
    let Some(id) = sponsor::video_of(link).filter(|_| player == Player::Mpv && sponsor::chosen() != sponsor::Mode::Off) else {
        return vec![];
    };
    let found = tokio::time::timeout(sponsor::SOON, sponsor::Service::default().video(&id)).await;
    found.ok().and_then(Result::ok).unwrap_or_default()
}

fn launch(exe: &Path, args: &[String]) -> Result<()> {
    proxy::mind_ffmpeg(args)?;
    let mut cmd = Command::new(exe);
    proxy::lend(cmd.args(args));
    process::spawn_detached(&mut cmd).with_context(|| format!("starting {}", paths::base_name(&paths::to_string(exe))))
}

fn auth_args(player: Player, a: &Auth) -> Vec<String> {
    if a.username.is_empty() && a.password.is_empty() {
        return vec![];
    }
    match player {
        Player::Vlc => vec![format!("--http-user={}", a.username), format!("--http-pwd={}", a.password)],
        Player::Mpv => {
            let token = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", a.username, a.password));
            vec![format!("--http-header-fields=Authorization: Basic {token}")]
        }
    }
}

/// Plays a page link yt-dlp understands, saving nothing. An empty
/// `format` means the player's best.
///
/// mpv runs yt-dlp by itself, given one to run. VLC can't, so it gets the
/// stream URLs already looked up.
pub async fn play_link(link: &str, format: &str, emit: Emit<'_>) -> Result<()> {
    // First, since without a player there's nothing to fetch yt-dlp for.
    let (exe, player) = find()?;
    let tools = async {
        let yt_dlp = ytdlp::ensure(emit).await.context("getting yt-dlp to resolve the link")?;
        anyhow::Ok((yt_dlp, jsruntime::args(emit).await))
    };
    let (tools, parts) = tokio::join!(tools, marked(player, link));
    let (yt_dlp, js) = tools?;
    let sign_in = browsers::signed_in(&JobOptions::default(), &browsers::chosen()).cookies_from_browser;
    let mut args = skip_args(player, sponsor::chosen(), &parts);
    args.extend(match player {
        Player::Mpv => mpv_signed_in(mpv_link_args(&yt_dlp, link, format, &js), &sign_in),
        Player::Vlc => {
            vlc_link_args(resolve(&yt_dlp, link, format, &vlc_signed_in(js, &sign_in)).await.context("resolving a stream URL for VLC")?)
        }
    });
    launch(&exe, &args)
}

fn mpv_link_args(yt_dlp: &Path, link: &str, format: &str, js: &[String]) -> Vec<String> {
    let mut args = vec![
        // Not --script-opts, which splits its value on commas.
        format!("--script-opts-append=ytdl_hook-ytdl_path={}", yt_dlp.display()),
        // Resolving takes seconds in which nothing would show, and an
        // audio-only stream would never get a window to close.
        "--force-window=immediate".into(),
    ];
    if let [_, runtime] = js {
        args.push(format!("--ytdl-raw-options-append=js-runtimes={runtime}"));
    }
    if let Some(order) = social::order(format) {
        args.push(format!("--ytdl-raw-options-append=format-sort={order}"));
    } else if !format.is_empty() {
        args.push(format!("--ytdl-format={format}"));
    }
    args.push(link.into());
    args
}

/// With the sign-in of the browser that's chosen in the settings.
fn mpv_signed_in(mut args: Vec<String>, browser: &str) -> Vec<String> {
    if !browser.is_empty() {
        args.insert(0, format!("--ytdl-raw-options-append=cookies-from-browser={browser}"));
    }
    args
}

fn vlc_signed_in(mut args: Vec<String>, browser: &str) -> Vec<String> {
    if !browser.is_empty() {
        args.extend(["--cookies-from-browser".into(), browser.into()]);
    }
    args
}

/// Sites that keep video and audio apart give two URLs, video first.
fn vlc_link_args(mut urls: Vec<String>) -> Vec<String> {
    urls.truncate(2);
    if let Some(audio) = urls.get_mut(1) {
        *audio = format!("--input-slave={audio}");
    }
    urls
}

/// The direct stream URLs behind a page link.
async fn resolve(yt_dlp: &Path, link: &str, format: &str, js: &[String]) -> Result<Vec<String>> {
    let mut cmd = tokio::process::Command::new(yt_dlp);
    cmd.arg("-g").args(js).args(social::args(format)).stdin(std::process::Stdio::null()).kill_on_drop(true);
    proxy::lend(cmd.arg(link).as_std_mut());
    let out = tokio::time::timeout(RESOLVE_TIMEOUT, cmd.output()).await.context("yt-dlp took too long")??;
    if !out.status.success() {
        // Warnings come first and the actual error last.
        match String::from_utf8_lossy(&out.stderr).trim().lines().last() {
            Some(l) => bail!("{}", l.trim()),
            None => bail!("yt-dlp: {}", out.status),
        }
    }
    let urls: Vec<String> = String::from_utf8_lossy(&out.stdout).split_whitespace().map(Into::into).collect();
    if urls.is_empty() {
        bail!("yt-dlp returned no URL");
    }
    Ok(urls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_mpv_then_vlc() {
        let got = |have: &[&str]| find_with(&|n| have.contains(&n).then(|| n.into()), &[]).map(|(_, p)| p);
        assert_eq!(got(&["vlc", "mpv"]).unwrap(), Player::Mpv);
        assert_eq!(got(&["vlc"]).unwrap(), Player::Vlc);
        let e = got(&[]).unwrap_err().to_string();
        assert!(e.contains("mpv") && e.contains("VLC"), "{e}");
        let t = tempfile::NamedTempFile::new().unwrap();
        let (p, player) = find_with(&|_| None, &["/nonexistent".into(), t.path().into()]).unwrap();
        assert_eq!((p.as_path(), player), (t.path(), Player::Vlc));
    }

    #[test]
    fn vlc_on_windows() {
        let env = |k: &str| match k {
            "ProgramFiles" => Some(r"C:\Program Files".into()),
            _ => Some(String::new()),
        };
        assert_eq!(vlc_install_paths("windows", &env), [Path::new(r"C:\Program Files\VideoLAN\VLC\vlc.exe")]);
        assert!(vlc_install_paths("linux", &env).is_empty());
    }

    #[test]
    fn credentials_per_player() {
        let a = Auth { username: "alice".into(), password: "s3cret".into() };
        assert_eq!(auth_args(Player::Mpv, &a), ["--http-header-fields=Authorization: Basic YWxpY2U6czNjcmV0"]);
        assert_eq!(auth_args(Player::Vlc, &a), ["--http-user=alice", "--http-pwd=s3cret"]);
        assert!(auth_args(Player::Mpv, &Auth { username: String::new(), password: String::new() }).is_empty());
    }

    #[test]
    fn link_args() {
        let js = ["--js-runtimes".to_string(), "node:/usr/bin/node".into()];
        assert_eq!(
            mpv_link_args(Path::new("/a,b/yt-dlp"), "L", "", &[]),
            ["--script-opts-append=ytdl_hook-ytdl_path=/a,b/yt-dlp", "--force-window=immediate", "L"]
        );
        assert_eq!(
            mpv_link_args(Path::new("/y"), "L", "b[height<=720]", &js)[2..],
            ["--ytdl-raw-options-append=js-runtimes=node:/usr/bin/node", "--ytdl-format=b[height<=720]", "L"]
        );
        assert_eq!(mpv_link_args(Path::new("/y"), "L", "-S res:720", &[])[2..], ["--ytdl-raw-options-append=format-sort=res:720", "L"]);
        let signed_in = |b| mpv_signed_in(mpv_link_args(Path::new("/y"), "L", "", &[]), b);
        assert_eq!(signed_in("edge")[0], "--ytdl-raw-options-append=cookies-from-browser=edge");
        assert_eq!((signed_in("edge").len(), signed_in("").len()), (4, 3));
        assert_eq!(vlc_signed_in(vec!["a".into()], "edge"), ["a", "--cookies-from-browser", "edge"]);
        assert_eq!(vlc_link_args(vec!["v".into()]), ["v"]);
        assert_eq!(vlc_link_args(vec!["v".into(), "a".into()]), ["v", "--input-slave=a"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn resolves_through_yt_dlp() {
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("yt-dlp");
        let script =
            "#!/bin/sh\nif [ \"$4\" = bad ]; then echo WARNING: w >&2; echo ERROR: gone >&2; exit 1; fi\necho \"$1$3\"; echo \"$4\"\n";
        crate::ghrelease::write_executable(&exe, script.as_bytes()).unwrap();
        assert_eq!(resolve(&exe, "link", "fmt", &[]).await.unwrap(), ["-gfmt", "link"]);
        assert_eq!(resolve(&exe, "bad", "fmt", &[]).await.unwrap_err().to_string(), "ERROR: gone");
    }
}
