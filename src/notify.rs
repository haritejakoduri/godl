//! Best-effort desktop notifications. The daemon has no guaranteed UI
//! session, so failures are logged and nothing more.

#[cfg(not(windows))]
use std::time::Duration;

#[cfg(not(windows))]
use tokio::process::Command;

/// Shows a notification via notify-send (Linux) or osascript (macOS).
#[cfg(not(windows))]
pub async fn send(title: &str, body: &str) {
    // The app does it itself: see `phone::ended`.
    if crate::paths::on_phone() {
        return;
    }
    let mut cmd;
    if cfg!(target_os = "macos") {
        // argv items rather than script text, so nothing needs quoting.
        cmd = Command::new("osascript");
        cmd.args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 1 of argv) with title (item 2 of argv)",
            "-e",
            "end run",
            "--",
            body,
            title,
        ]);
    } else {
        cmd = Command::new("notify-send");
        // With the icon and the settings of godl's application menu entry.
        cmd.args(["--app-name=godl", "--icon=godl", "--hint=string:desktop-entry:godl", "--", title, body]);
    }
    cmd.kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(5), cmd.output()).await {
        Ok(Ok(o)) if o.status.success() => {}
        Ok(Ok(o)) => crate::log!("notify: {}", o.status),
        Ok(Err(e)) => crate::log!("notify: {e}"),
        Err(_) => crate::log!("notify: timed out"),
    }
}

#[cfg(windows)]
pub async fn send(title: &str, body: &str) {
    let (title, body) = (title.to_string(), body.to_string());
    // It stays up for a while, and nobody has to wait for that.
    std::thread::spawn(move || {
        if let Err(e) = crate::windows::show_message(&title, &body) {
            crate::log!("notify: {e}");
        }
    });
}
