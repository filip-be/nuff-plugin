//! nuff-pulse core: reads Claude, GitHub Copilot and FreeHand session logs, the
//! nuff-pulse hook files and Claude's session status files, and reduces them
//! to one row per session. The widget UI lives in the binary (`main.rs`,
//! `ui/`); the desktop parts it drives (tray, hotkey, focus) are here, for
//! Windows (`desktop.rs`, `shell.rs`) and macOS (`desktop_mac.rs`,
//! `shell_mac.rs`, with the same functions).

pub mod claude;
pub mod copilot;
#[cfg(windows)]
pub mod desktop;
#[cfg(target_os = "macos")]
#[path = "desktop_mac.rs"]
pub mod desktop;
pub mod engine;
pub mod fmt;
pub mod focus;
pub mod freehand;
pub mod icon;
pub mod model;
pub mod procs;
pub mod pulse;
pub mod roots;
pub mod settings;
#[cfg(windows)]
pub mod shell;
#[cfg(target_os = "macos")]
#[path = "shell_mac.rs"]
pub mod shell;
pub mod tailer;
pub mod update;
pub mod util;
pub mod wsl;
