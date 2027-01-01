//! "Show in folder": opens the file manager with a download selected in it.

use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::Command;

use anyhow::{Result, bail};

use crate::{paths, store::Job};
#[cfg(not(windows))]
use anyhow::Context;

/// Whether there's a file manager to show anything in.
pub fn possible() -> bool {
    let screen = || ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()));
    !paths::on_phone() && (cfg!(any(windows, target_os = "macos")) || screen())
}

/// Shows what a job downloaded, or the folder it goes in while there's
/// nothing of it.
pub fn job(job: &Job) -> Result<()> {
    if job.options.torbox_only {
        bail!("it's only in your TorBox account, not on this device");
    }
    path(&place(job)?)
}

fn place(job: &Job) -> Result<PathBuf> {
    let roots = crate::daemon::roots(job);
    if let Some(p) = roots.iter().find(|p| p.exists()) {
        return paths::absolute(p);
    }
    let out = Path::new(&job.output);
    let dir = if out.is_dir() { Some(out) } else { out.parent() };
    match dir.filter(|d| d.is_dir()) {
        Some(d) => paths::absolute(d),
        None => bail!("it isn’t where godl saved it any more"),
    }
}

/// Never by a command line for a shell: a name can have anything in it.
#[cfg(windows)]
fn path(p: &Path) -> Result<()> {
    crate::windows::show_in_folder(p)
}

#[cfg(target_os = "macos")]
fn path(p: &Path) -> Result<()> {
    // It begins with a slash, so it can't be taken for an option.
    run(Command::new("open").arg("-R").arg(p))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn path(p: &Path) -> Result<()> {
    let uri = url::Url::from_file_path(p).ok().context("that has no address")?;
    // Most file managers can be asked to select a file.
    let mut ask = Command::new("gdbus");
    ask.args(["call", "--session", "--timeout", "5", "--dest", "org.freedesktop.FileManager1"]);
    ask.args(["--object-path", "/org/freedesktop/FileManager1", "--method", "org.freedesktop.FileManager1.ShowItems"]);
    // Everything but plain characters is escaped in a URL, except this one.
    ask.arg(format!("['{}']", uri.as_str().replace('\'', "%27"))).arg("");
    if run(&mut ask).is_ok() {
        return Ok(());
    }
    // Or else the folder it's in is as good as it gets.
    let dir = if p.is_dir() { p } else { p.parent().unwrap_or(p) };
    crate::process::spawn_detached(Command::new("xdg-open").arg(dir)).context("opening the folder")
}

#[cfg(not(windows))]
fn run(c: &mut Command) -> Result<()> {
    let out = c.output().context("opening the file manager")?;
    if !out.status.success() {
        bail!("the file manager: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::JobType;

    #[test]
    fn shows_the_file_or_else_its_folder() {
        let t = tempfile::tempdir().unwrap();
        // Windows has no such thing as a name with a quotation mark.
        let quoted = if cfg!(windows) { "there" } else { "\"there\"" };
        let file = t.path().join(format!("it's $(here) & {quoted}.bin"));
        let j = Job::new("a".into(), JobType::Url, "s".into(), paths::to_string(&file));
        assert_eq!(place(&j).unwrap(), t.path());
        std::fs::write(&file, "x").unwrap();
        assert_eq!(place(&j).unwrap(), file);
        let gone = Job { output: paths::to_string(&t.path().join("no/such/file")), ..j };
        assert!(place(&gone).is_err());
    }
}
