//! Finds yt-dlp a JavaScript runtime, which YouTube's streams need. A
//! deno, node or bun on PATH is used as is; otherwise godl installs deno.
//! The Android app comes with QuickJS instead.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};

use crate::{
    ghrelease::{self, TempFile},
    paths, process,
    progress::Emit,
};

const RELEASE_API: &str = "https://api.github.com/repos/denoland/deno/releases/latest";
const RELEASE_BASE: &str = "https://github.com/denoland/deno/releases/latest/download/";

/// The yt-dlp flags naming a runtime. Empty if there's none to be had:
/// most sites other than YouTube don't need one.
pub async fn args(emit: Emit<'_>) -> Vec<String> {
    match find(emit).await {
        Ok((name, path)) => vec!["--js-runtimes".into(), format!("{name}:{}", path.display())],
        Err(e) => {
            emit(&format!("warning: no JavaScript runtime for yt-dlp ({e:#}) — YouTube may offer fewer formats or slow downloads"));
            vec![]
        }
    }
}

async fn find(emit: Emit<'_>) -> Result<(&'static str, PathBuf)> {
    if cfg!(target_os = "android") {
        return Ok(("quickjs", paths::app_program("qjs")?));
    }
    process::possible()?;
    if let Some(found) = on_path(&paths::look_path) {
        return Ok(found);
    }
    let _installing = ghrelease::INSTALL_LOCK.lock().await;
    let bin = ghrelease::bin_dir()?;
    let dest = bin.join(ghrelease::exe_name("deno"));
    if !dest.is_file() {
        install(&bin, &dest, emit).await?;
    }
    Ok(("deno", dest))
}

fn on_path(look: &dyn Fn(&str) -> Option<PathBuf>) -> Option<(&'static str, PathBuf)> {
    ["deno", "node", "bun"].into_iter().find_map(|n| Some((n, look(n)?)))
}

fn asset() -> Result<String> {
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", a @ ("x86_64" | "aarch64")) => format!("{a}-unknown-linux-gnu"),
        ("macos", a @ ("x86_64" | "aarch64")) => format!("{a}-apple-darwin"),
        ("windows", a @ ("x86_64" | "aarch64")) => format!("{a}-pc-windows-msvc"),
        _ => bail!("no deno build for {}", ghrelease::platform()),
    };
    Ok(format!("deno-{target}.zip"))
}

async fn install(bin: &Path, dest: &Path, emit: Emit<'_>) -> Result<()> {
    let asset = asset()?;
    emit("fetching deno release checksum...");
    let want = ghrelease::asset_digest(RELEASE_API, &asset)
        .await
        .context("looking up deno's published checksum (refusing to install unverified)")?;
    emit("downloading deno (a JavaScript runtime yt-dlp needs for YouTube; one-time, about 40 MB)...");
    let archive = TempFile(bin.join("deno-download.zip"));
    let got = ghrelease::download(&format!("{RELEASE_BASE}{asset}"), &archive.0, "  deno", emit).await.context("downloading deno")?;
    ghrelease::verify(&got, &want)?;
    let to = dest.to_path_buf();
    tokio::task::spawn_blocking(move || extract(&archive.0, &to)).await?.context("unpacking deno")?;
    emit(&format!("deno installed to {}", bin.display()));
    Ok(())
}

fn extract(archive: &Path, dest: &Path) -> Result<()> {
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    let mut zip = zip::ZipArchive::new(fs::File::open(archive)?)?;
    for i in 0..zip.len() {
        let f = zip.by_index(i)?;
        if paths::base_name(&f.name()?) == name {
            return ghrelease::write_executable(dest, f);
        }
    }
    bail!("{name} not found in the archive")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_deno_then_node_then_bun() {
        assert_eq!(on_path(&|n| (n != "deno").then(|| n.into())).unwrap().0, "node");
        assert_eq!(on_path(&|n| Some(n.into())).unwrap().0, "deno");
        assert!(on_path(&|_| None).is_none());
    }

    #[test]
    fn extracts_from_the_zip() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("d.zip");
        let mut z = zip::ZipWriter::new(fs::File::create(&a).unwrap());
        z.start_file("deno", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut z, b"D").unwrap();
        z.finish().unwrap();
        extract(&a, &t.path().join("deno")).unwrap();
        assert_eq!(fs::read(t.path().join("deno")).unwrap(), b"D");
        assert!(extract(&a, &t.path().join("nope")).is_err());
    }
}
