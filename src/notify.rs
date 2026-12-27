//! Best-effort desktop notifications. The daemon has no guaranteed UI
//! session, so failures are logged and nothing more.

use std::time::Duration;

use tokio::process::Command;

/// Shows a notification via notify-send (Linux) or osascript (macOS).
/// Windows has no built-in equivalent, so it's a no-op there.
pub async fn send(title: &str, body: &str) {
    let mut cmd;
    if cfg!(target_os = "linux") {
        cmd = Command::new("notify-send");
        cmd.args([title, body]);
    } else if cfg!(target_os = "macos") {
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
        return;
    }
    cmd.kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(5), cmd.output()).await {
        Ok(Ok(o)) if o.status.success() => {}
        Ok(Ok(o)) => crate::log!("notify: {}", o.status),
        Ok(Err(e)) => crate::log!("notify: {e}"),
        Err(_) => crate::log!("notify: timed out"),
    }
}
