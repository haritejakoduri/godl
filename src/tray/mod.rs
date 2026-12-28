//! The system tray icon: whether anything is on the way, what the daemon is
//! doing, and a menu to open godl, pause or resume everything, and stop the
//! daemon without hunting for its process.
//!
//! It is a front end like the dashboard, and talks to the daemon the same
//! way. Linux publishes the icon over D-Bus ([`linux`]); Windows and macOS
//! have native ones ([`native`]).

use anyhow::Result;

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
mod actions;
// Without an icon, there's none to be told to go.
#[cfg_attr(not(any(target_os = "linux", windows, target_os = "macos")), allow(dead_code))]
mod instance;
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
mod menu;
mod session;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod icon;
#[cfg(any(windows, target_os = "macos"))]
#[path = "native.rs"]
mod icon;
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod icon {
    pub fn show(_attached: bool, _: &super::instance::Lock) -> anyhow::Result<()> {
        Err(super::Unavailable::Unsupported.into())
    }
}

/// Why there can't be an icon here. Found with `downcast_ref`.
#[derive(Debug, thiserror::Error)]
pub enum Unavailable {
    #[error("the system tray is not available in this build")]
    Unsupported,
    #[error("no desktop session to show a tray icon in")]
    NoSession,
}

/// "godl tray": shows the icon until told to quit. Blocks; call it on the
/// main thread, outside any async runtime, as macOS and Windows insist.
///
/// The daemon isn't started for the user, and the icon stays when it stops:
/// opening godl starts it again.
pub fn run() -> Result<()> {
    start(false)
}

/// The daemon's own icon, gone when the daemon is. Quiet about every
/// reason there might not be one: nobody asked for it, and a server
/// shouldn't log a complaint at every start.
pub fn attach() -> Result<()> {
    match start(true) {
        Err(e) if e.is::<Unavailable>() || e.is::<instance::AlreadyRunning>() => Ok(()),
        r => r,
    }
}

fn start(attached: bool) -> Result<()> {
    session::check()?;
    icon::show(attached, &instance::claim(&instance::path())?)
}

/// Takes away the icon there is, whoever put it up.
pub fn hide() {
    instance::dismiss(&instance::path());
}

/// Decodes one of godl's own icons to (RGBA, width, height).
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn rgba(png: &[u8]) -> (Vec<u8>, u32, u32) {
    let mut r = png::Decoder::new(std::io::Cursor::new(png)).read_info().expect("a valid built-in icon");
    let mut buf = vec![0; r.output_buffer_size().expect("a small icon")];
    let info = r.next_frame(&mut buf).expect("a valid built-in icon");
    debug_assert_eq!((info.color_type, info.bit_depth), (png::ColorType::Rgba, png::BitDepth::Eight));
    (buf, info.width, info.height)
}

/// Puts a dot in an icon's upper right corner, for while something is on the
/// way, with a gap to whatever is there.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn dot(rgba: &mut [u8], size: u32, radius: f32, [r, g, b]: [u8; 3]) {
    let (row, size) = (size as usize, size as f32);
    for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i % row) as f32 + 0.5, (i / row) as f32 + 0.5);
        let away = (x - (size - radius)).hypot(y - radius);
        // How much of the pixel is this near.
        let within = |radius: f32| (radius - away + 0.5).clamp(0.0, 1.0);
        px[3] = (px[3] as f32 * (1.0 - within(radius + size / 16.0))) as u8;
        if within(radius) > 0.0 {
            *px = [r, g, b, (within(radius) * 255.0) as u8];
        }
    }
}

/// The one warm color there is in godl, as on the page.
#[cfg(any(target_os = "linux", windows))]
const ORANGE: [u8; 3] = [0xec, 0x57, 0x0f];

#[cfg(all(test, any(target_os = "linux", windows, target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn the_dot_stays_in_its_corner() {
        let mut icon = [1, 2, 3, 255].repeat(16 * 16);
        dot(&mut icon, 16, 3.0, [9, 9, 9]);
        let at = |x: usize, y: usize| icon.as_chunks::<4>().0[y * 16 + x];
        assert_eq!(at(13, 2), [9, 9, 9, 255]);
        assert!(at(9, 3)[3] < 20 && at(12, 6)[3] < 20, "no gap");
        assert_eq!((at(8, 3), at(12, 8), at(0, 0)), ([1, 2, 3, 255], [1, 2, 3, 255], [1, 2, 3, 255]));
    }
}
