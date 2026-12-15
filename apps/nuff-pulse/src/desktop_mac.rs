//! macOS desktop helpers for the widget, with the same functions as the
//! Windows `desktop.rs`: monitors, window placement, showing without
//! activation, autostart (a LaunchAgent) and single instance (a lock file).
//!
//! Coordinates are global points with the origin at the top-left corner of
//! the primary screen and y growing downwards, as on Windows; AppKit's own
//! (origin bottom-left, y up) are converted here. A window handle is a
//! retained `NSWindow` pointer (`handle_of`). Every function that touches a
//! window or a screen must run on the main thread; elsewhere they do nothing.

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSScreen, NSView, NSWindow,
    NSWindowCollectionBehavior,
};
use objc2_foundation::{NSPoint, NSRect};
use std::path::PathBuf;

/// What the tray menu and the settings call autostart.
pub const AUTOSTART_LABEL: &str = "Open at Login";

/// The primary screen's height, for flipping y; 0 off the main thread.
fn primary_height(mtm: MainThreadMarker) -> f64 {
    NSScreen::screens(mtm)
        .iter()
        .next()
        .map_or(0.0, |s| s.frame().size.height)
}

fn flip(r: NSRect, h: f64) -> [i32; 4] {
    let (x, y) = (r.origin.x, r.origin.y);
    let (w, ht) = (r.size.width, r.size.height);
    [
        x.round() as i32,
        (h - (y + ht)).round() as i32,
        (x + w).round() as i32,
        (h - y).round() as i32,
    ]
}

/// The `NSWindow` of an eframe window handle, retained for the life of the
/// process; 0 when there is none.
pub fn handle_of(raw: raw_window_handle::RawWindowHandle) -> isize {
    let raw_window_handle::RawWindowHandle::AppKit(h) = raw else {
        return 0;
    };
    let view = unsafe { &*(h.ns_view.as_ptr() as *const NSView) };
    view.window().map_or(0, |w| Retained::into_raw(w) as isize)
}

fn window<'a>(handle: isize) -> Option<&'a NSWindow> {
    MainThreadMarker::new()?;
    (handle != 0).then(|| unsafe { &*(handle as *const NSWindow) })
}

/// Monitor rectangles (left, top, right, bottom), points.
pub fn monitors() -> Vec<[i32; 4]> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let h = primary_height(mtm);
    NSScreen::screens(mtm)
        .iter()
        .map(|s| flip(s.frame(), h))
        .collect()
}

/// The primary screen's work area (without the menu bar and the Dock).
pub fn work_area() -> [i32; 4] {
    let Some(mtm) = MainThreadMarker::new() else {
        return [0, 0, 1440, 900];
    };
    let h = primary_height(mtm);
    NSScreen::screens(mtm)
        .iter()
        .next()
        .map_or([0, 0, 1440, 900], |s| flip(s.visibleFrame(), h))
}

/// True when the point lies on some monitor.
pub fn on_screen(x: i32, y: i32) -> bool {
    monitors()
        .iter()
        .any(|m| (m[0]..m[2]).contains(&x) && (m[1]..m[3]).contains(&y))
}

pub fn window_rect(handle: isize) -> Option<[i32; 4]> {
    let w = window(handle)?;
    let h = primary_height(MainThreadMarker::new()?);
    Some(flip(w.frame(), h))
}

/// Moves a window's top-left corner without resizing or activating it.
pub fn move_window(handle: isize, x: i32, y: i32) {
    let (Some(w), Some(mtm)) = (window(handle), MainThreadMarker::new()) else {
        return;
    };
    let h = primary_height(mtm);
    w.setFrameTopLeftPoint(NSPoint::new(x as f64, h - y as f64));
}

/// Shows (without activating the app) or hides a window.
pub fn set_visible(handle: isize, visible: bool) {
    let Some(w) = window(handle) else { return };
    if visible {
        w.orderFrontRegardless();
    } else {
        w.orderOut(None);
    }
}

/// Makes the bar a widget: on every Space (but not over full-screen apps,
/// like the Windows bar), out of Mission Control's window list, and the app
/// out of the Dock and the app switcher.
pub fn prepare_bar(handle: isize) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    NSApplication::sharedApplication(mtm)
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    if let Some(w) = window(handle) {
        w.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        w.setHidesOnDeactivate(false);
    }
}

pub fn is_visible(handle: isize) -> bool {
    window(handle).is_some_and(|w| w.isVisible())
}

const AGENT_LABEL: &str = "io.github.filip-be.nuff-pulse";

fn launch_agent() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(
        PathBuf::from(home)
            .join("Library/LaunchAgents")
            .join(format!("{AGENT_LABEL}.plist")),
    )
}

/// True when a LaunchAgent opens nuff-pulse at login.
pub fn autostart_enabled() -> bool {
    launch_agent().is_some_and(|p| p.is_file())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The LaunchAgent that starts `exe` at login.
pub fn launch_agent_plist(exe: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{AGENT_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#,
        xml_escape(exe)
    )
}

/// Adds or removes the LaunchAgent for the running executable. It takes
/// effect at the next login.
pub fn set_autostart(on: bool) -> bool {
    let Some(path) = launch_agent() else {
        return false;
    };
    if !on {
        return match std::fs::remove_file(&path) {
            Ok(()) => true,
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        };
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(&path, launch_agent_plist(&exe.to_string_lossy())).is_ok()
}

/// The single-instance lock and the socket a second instance writes to.
pub fn instance_paths() -> Option<(PathBuf, PathBuf)> {
    let dir = crate::settings::config_dir()?;
    Some((dir.join("widget.lock"), dir.join("widget.sock")))
}

/// Claims the per-user single-instance lock; false when another nuff-pulse
/// widget already runs. The lock lives as long as the process.
pub fn claim_single_instance() -> bool {
    use std::os::fd::IntoRawFd;
    let Some((lock, _)) = instance_paths() else {
        return true;
    };
    if let Some(dir) = lock.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(f) = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock)
    else {
        return true;
    };
    let fd = f.into_raw_fd();
    unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// Opens a nuff-pulse release page or download in the default browser;
/// any other address is ignored.
pub fn open_url(url: &str) {
    if crate::update::is_release_link(url) {
        let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_names_the_exe() {
        let p = launch_agent_plist("/Applications/nuff-pulse.app/Contents/MacOS/nuff-pulse");
        assert!(
            p.contains("<string>/Applications/nuff-pulse.app/Contents/MacOS/nuff-pulse</string>")
        );
        assert!(launch_agent_plist("/a&b").contains("/a&amp;b"));
    }

    #[test]
    fn flip_to_top_left() {
        let r = NSRect::new(
            NSPoint::new(0.0, 25.0),
            objc2_foundation::NSSize::new(100.0, 50.0),
        );
        assert_eq!(flip(r, 900.0), [0, 825, 100, 875]);
    }
}
