//! Starting programs that outlive the godl that started them.

use std::{
    io,
    path::PathBuf,
    process::{Command, Stdio},
};

/// Unties a process from this terminal, so it outlives it.
pub fn detach(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and touches no memory.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            })
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
    }
}

/// Starts a program with its own window, keeping its output off this
/// terminal. A thread waits for it, or it would stay a zombie for as long
/// as this process runs.
pub fn spawn_detached(cmd: &mut Command) -> io::Result<()> {
    let mut child = detach(cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// This program's path, also after an update replaced the file: Linux
/// then reports the old one with " (deleted)" on the end.
pub fn current_exe() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(match exe.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
        Some(p) if cfg!(target_os = "linux") => p.into(),
        _ => exe,
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn leaves_no_zombie() {
        let t = tempfile::tempdir().unwrap();
        let pid_file = t.path().join("pid");
        spawn_detached(Command::new("sh").arg("-c").arg(format!("echo $$ > {}.new; mv {0}.new {0}", pid_file.display()))).unwrap();
        let wait =
            |what: &dyn Fn() -> bool| (0..200).any(|_| what() || (std::thread::sleep(std::time::Duration::from_millis(25)), false).1);
        assert!(wait(&|| pid_file.exists()));
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        assert!(wait(&|| !std::path::Path::new("/proc").join(pid.trim()).exists()), "still in the process table");
        assert!(spawn_detached(&mut Command::new("/nonexistent")).is_err());
    }
}
