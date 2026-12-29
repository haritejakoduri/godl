//! Starting programs that outlive the godl that started them.

use std::{
    io,
    path::PathBuf,
    process::{Command, Stdio},
};

use crate::paths;

/// Whether other programs can be started: iOS lets no app do that. Asked
/// before looking for one, and before downloading it above all.
pub fn possible() -> anyhow::Result<()> {
    Ok(allowed()?)
}

fn allowed() -> io::Result<()> {
    if paths::on_iphone() { Err(io::Error::other("The iPhone app can’t do this yet")) } else { Ok(()) }
}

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
    allowed()?;
    let mut child = detach(cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// A program and all that it started, which end when this is dropped. Ending
/// only yt-dlp would leave the ffmpeg it has record a live stream going.
pub struct Group {
    #[cfg(unix)]
    leader: Option<libc::pid_t>,
    #[cfg(windows)]
    _job: Option<std::os::windows::io::OwnedHandle>,
}

/// Starts a program as the first of a group.
pub fn spawn_group(cmd: &mut tokio::process::Command) -> io::Result<(tokio::process::Child, Group)> {
    allowed()?;
    #[cfg(unix)]
    {
        let child = cmd.process_group(0).spawn()?;
        let leader = child.id().map(|id| id as libc::pid_t);
        Ok((child, Group { leader }))
    }
    #[cfg(windows)]
    {
        let child = cmd.spawn()?;
        let job = child.raw_handle().and_then(|h| job_with(h).ok());
        Ok((child, Group { _job: job }))
    }
}

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        if let Some(leader) = self.leader {
            // SAFETY: no memory is involved.
            unsafe { libc::killpg(leader, libc::SIGKILL) };
        }
    }
}

/// A job object with a process just started, and so with all it starts.
/// They end when it's closed.
#[cfg(windows)]
fn job_with(process: std::os::windows::io::RawHandle) -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    // SAFETY: the job's handle is checked and then owned, and `limits` is
    // what this kind of information is.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(job);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = size_of_val(&limits) as u32;
        if SetInformationJobObject(job.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) == 0
            || AssignProcessToJobObject(job.as_raw_handle(), process) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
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

#[cfg(test)]
mod tests {
    use std::{fs, time::Duration};

    use super::*;

    /// One that a program started has to end with it.
    #[tokio::test]
    async fn a_group_ends_as_a_whole() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("ticks");
        #[cfg(unix)]
        let mut cmd = {
            let mut c = tokio::process::Command::new("sh");
            c.arg("-c").arg("(for i in $(seq 500); do echo x; sleep 0.02; done) >\"$0\" & wait").arg(&file);
            c
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut c = tokio::process::Command::new("cmd");
            c.raw_arg(format!("/C cmd /C for /L %i in (1,1,3000000) do @echo x>\"{}\"", file.display()));
            c
        };
        let (child, group) = spawn_group(cmd.kill_on_drop(true).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
        let size = || fs::metadata(&file).map_or(0, |m| m.len());
        for _ in 0..200 {
            if size() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(size() > 0, "it never started");
        drop((group, child));
        tokio::time::sleep(Duration::from_millis(500)).await;
        let then = size();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(size(), then, "still going");
    }

    #[cfg(target_os = "linux")]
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
