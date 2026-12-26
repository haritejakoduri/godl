//! Whether there's a desktop here at all.

use anyhow::Result;

/// macOS alone needs asking up front: a login over SSH or a LaunchDaemon is
/// an ordinary session there with no menu bar behind it, and Cocoa aborts
/// rather than say so. Every Windows login has a notification area, and
/// Linux finds out by trying (see linux.rs).
pub fn check() -> Result<()> {
    #[cfg(target_os = "macos")]
    if let Some(name) = manager_name()
        && !is_aqua(&name)
    {
        return Err(
            anyhow::Error::from(super::Unavailable::NoSession).context(format!("this is a {} session, which has no menu bar", name.trim()))
        );
    }
    Ok(())
}

/// Which launchd domain this process is in; `None` if launchctl won't say.
/// That isn't taken for the lack of a desktop: hiding the icon from someone
/// who has one is the worse mistake.
#[cfg(target_os = "macos")]
fn manager_name() -> Option<String> {
    use std::{
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    // By full path, as the daemon's PATH may not have /bin in it; and not
    // for long, as this runs at every start of the daemon.
    let mut child =
        Command::new("/bin/launchctl").arg("managername").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let out = child.wait_with_output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Aqua is the window server's domain. SSH is "Background" and a
/// LaunchDaemon "System".
#[cfg(any(target_os = "macos", test))]
fn is_aqua(manager_name: &str) -> bool {
    manager_name.trim() == "Aqua"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_aqua_has_a_menu_bar() {
        assert!(is_aqua("Aqua\n") && is_aqua("Aqua"));
        for other in ["Background\n", "System\n", "StandardIO\n", "", "  \n", "NotAqua\n", "aqua\n"] {
            assert!(!is_aqua(other), "{other:?}");
        }
    }

    /// The probe has to reach a verdict on a real Mac, whichever it is.
    #[cfg(target_os = "macos")]
    #[test]
    fn launchctl_answers() {
        let name = manager_name().expect("launchctl managername");
        match check() {
            Ok(()) => assert!(is_aqua(&name)),
            Err(e) => assert!(e.is::<super::super::Unavailable>() && format!("{e:#}").contains(name.trim())),
        }
    }
}
