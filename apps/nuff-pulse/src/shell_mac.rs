//! The macOS shell side of the widget, with the same API as the Windows
//! `shell.rs`: the menu bar icon (alert badge, blinking while a session
//! needs you, menu), the global hotkey, display changes and the socket a
//! second instance writes to. It reports to the UI through a callback and
//! never touches the UI's windows itself.
//!
//! AppKit objects live on the main thread, which eframe's event loop runs:
//! `Shell` holds only shared state and queues its work there (Grand Central
//! Dispatch's main queue); a small timer thread does the same for the blink
//! and the display check. A full-screen app needs no check: it has a Space
//! of its own, where the bar does not appear.

use crate::desktop;
use dispatch2::DispatchQueue;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

/// Menu bar icons are 18 points high; drawn for Retina screens.
const ICON_PX: u32 = 36;
const TICK_MS: u64 = 300;
/// Blink every 2 ticks (600 ms), check the displays every 7 (~2 s).
const BLINK_TICKS: u64 = 2;
const DISPLAY_TICKS: u64 = 7;

const CMD_SHOW_BAR: &str = "show_bar";
const CMD_OPEN_APP: &str = "open_app";
const CMD_SETTINGS: &str = "settings";
const CMD_AUTOSTART: &str = "autostart";
const CMD_QUIT: &str = "quit";
const CMD_VERSION: &str = "version";
const CMD_UPDATE: &str = "update";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEvent {
    /// Menu "Show bar": show or hide the bar.
    ToggleBar,
    /// Another instance was started: show the bar.
    ShowBar,
    OpenApp,
    OpenSettings,
    /// The global hotkey: pill ↔ list.
    ToggleMode,
    /// A full-screen app came to the front (true) or left (false). Never
    /// sent on macOS.
    Fullscreen(bool),
    /// Monitors were added, removed or rearranged.
    LayoutChanged,
    /// A hotkey change was registered or refused (see `Shell::hotkey_ok`).
    HotkeyRegistered,
    Quit,
}

/// What the menu bar icon shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrayState {
    pub alerts: usize,
    pub blink: bool,
    pub tooltip: String,
    /// For the check mark on "Show bar".
    pub bar_visible: bool,
    /// A newer release to offer in the menu.
    pub update: Option<String>,
}

type Emit = Arc<dyn Fn(ShellEvent) + Send + Sync>;

#[derive(Default)]
struct Inner {
    tray: TrayState,
    hotkey: Option<(u32, u32)>,
    hotkey_ok: Option<bool>,
    /// The hotkey `hotkey_ok` is the outcome for.
    tried: Option<(u32, u32)>,
    /// The hotkey registered now.
    registered: Option<(u32, u32)>,
}

/// Handle to the shell; its work runs on the main thread.
pub struct Shell {
    inner: Arc<Mutex<Inner>>,
    emit: Emit,
    closed: Arc<AtomicBool>,
}

/// Main-thread state.
struct Main {
    tray: TrayIcon,
    menu: Menu,
    /// "Update available: …", in the menu while `update_shown` is set.
    update_item: MenuItem,
    update_shown: Option<String>,
    show_bar: CheckMenuItem,
    autostart: CheckMenuItem,
    manager: Option<GlobalHotKeyManager>,
    hotkey: Option<HotKey>,
    /// Alerts and badge drawn now.
    shown: Option<(usize, bool)>,
    tip: String,
    blink_on: bool,
    layout: String,
}

thread_local! {
    static MAIN: RefCell<Option<Main>> = const { RefCell::new(None) };
}

/// Id of the registered hotkey (0: none), read by the hotkey handler.
static HOTKEY_ID: AtomicU32 = AtomicU32::new(0);

fn on_main(f: impl FnOnce() + Send + 'static) {
    DispatchQueue::main().exec_async(f);
}

impl Shell {
    /// Sets up the menu bar icon and the hotkey on the main thread.
    /// `on_event` may run on any thread.
    pub fn spawn(
        on_event: impl Fn(ShellEvent) + Send + 'static,
        hotkey: Option<(u32, u32)>,
        tray: TrayState,
    ) -> Option<Shell> {
        let on_event = Mutex::new(on_event);
        let emit: Emit = Arc::new(move |e| (on_event.lock().unwrap())(e));
        let inner = Arc::new(Mutex::new(Inner {
            tray,
            hotkey,
            ..Default::default()
        }));
        let shell = Shell {
            inner,
            emit,
            closed: Arc::new(AtomicBool::new(false)),
        };
        {
            let (inner, emit) = (shell.inner.clone(), shell.emit.clone());
            on_main(move || setup(inner, emit));
        }
        listen(shell.emit.clone());
        {
            let (inner, emit, closed) = (
                shell.inner.clone(),
                shell.emit.clone(),
                shell.closed.clone(),
            );
            let _ = std::thread::Builder::new()
                .name("nuff-pulse-shell".into())
                .spawn(move || timer(inner, emit, closed));
        }
        Some(shell)
    }

    /// Updates the menu bar icon when something it shows changed.
    pub fn set_tray(&self, tray: TrayState) {
        let mut inner = self.inner.lock().unwrap();
        if inner.tray != tray {
            inner.tray = tray;
            let inner = self.inner.clone();
            on_main(move || refresh_tray(&inner));
        }
    }

    /// Registers a new hotkey; see `hotkey_ok` for the outcome.
    pub fn set_hotkey(&self, hotkey: Option<(u32, u32)>) {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.hotkey = hotkey;
            inner.hotkey_ok = None;
        }
        let (inner, emit) = (self.inner.clone(), self.emit.clone());
        on_main(move || {
            register_hotkey(&inner);
            emit(ShellEvent::HotkeyRegistered);
        });
    }

    /// `Some(false)` when the hotkey could not be registered (taken by
    /// another app; the previous one then stays active); `None` while
    /// pending or when there is none.
    pub fn hotkey_ok(&self) -> Option<bool> {
        self.inner.lock().unwrap().hotkey_ok
    }

    /// The outcome of the last registration together with the hotkey it was
    /// for, so a result is never taken for a later request's.
    pub fn hotkey_result(&self) -> (Option<(u32, u32)>, Option<bool>) {
        let i = self.inner.lock().unwrap();
        (i.tried, i.hotkey_ok)
    }

    /// Removes the menu bar icon and the hotkey.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        on_main(|| {
            MAIN.with(|m| {
                if let Some(main) = m.borrow_mut().take() {
                    if let (Some(manager), Some(h)) = (&main.manager, main.hotkey) {
                        let _ = manager.unregister(h);
                    }
                    HOTKEY_ID.store(0, Ordering::Relaxed);
                    drop(main); // dropping the TrayIcon removes it
                }
            });
        });
        if let Some((_, sock)) = desktop::instance_paths() {
            let _ = std::fs::remove_file(sock);
        }
    }
}

/// Asks a running instance to show its bar or open its app window; false
/// when none answers.
pub fn signal_running_instance(open_app: bool) -> bool {
    let Some((_, sock)) = desktop::instance_paths() else {
        return false;
    };
    let Ok(mut s) = UnixStream::connect(sock) else {
        return false;
    };
    s.write_all(if open_app { b"app\n" } else { b"bar\n" })
        .is_ok()
}

/// Accepts the messages of later instances (`signal_running_instance`).
fn listen(emit: Emit) {
    let Some((_, sock)) = desktop::instance_paths() else {
        return;
    };
    // This instance holds the lock: a socket file left over is stale.
    let _ = std::fs::remove_file(&sock);
    let Ok(listener) = UnixListener::bind(&sock) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("nuff-pulse-instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                let mut line = String::new();
                let _ = BufReader::new(stream).read_line(&mut line);
                emit(if line.trim() == "app" {
                    ShellEvent::OpenApp
                } else {
                    ShellEvent::ShowBar
                });
            }
        });
}

/// Blinks the badge and watches the display layout and the login item.
fn timer(inner: Arc<Mutex<Inner>>, emit: Emit, closed: Arc<AtomicBool>) {
    let mut tick: u64 = 0;
    while !closed.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(TICK_MS));
        tick += 1;
        if tick.is_multiple_of(BLINK_TICKS) && inner.lock().unwrap().tray.blink {
            let inner = inner.clone();
            on_main(move || {
                MAIN.with(|m| {
                    if let Some(main) = m.borrow_mut().as_mut() {
                        main.blink_on = !main.blink_on;
                    }
                });
                refresh_tray(&inner);
            });
        }
        if tick.is_multiple_of(DISPLAY_TICKS) {
            let emit = emit.clone();
            on_main(move || {
                let layout = crate::settings::layout_key(&desktop::monitors());
                let changed = MAIN.with(|m| {
                    let mut m = m.borrow_mut();
                    let Some(main) = m.as_mut() else { return false };
                    main.autostart.set_checked(desktop::autostart_enabled());
                    !layout.is_empty()
                        && std::mem::replace(&mut main.layout, layout.clone()) != layout
                });
                if changed {
                    emit(ShellEvent::LayoutChanged);
                }
            });
        }
    }
}

fn setup(inner: Arc<Mutex<Inner>>, emit: Emit) {
    let bar_visible = inner.lock().unwrap().tray.bar_visible;
    let show_bar = CheckMenuItem::with_id(CMD_SHOW_BAR, "Show bar", true, bar_visible, None);
    let open_app = MenuItem::with_id(CMD_OPEN_APP, "Open app", true, None);
    let settings = MenuItem::with_id(CMD_SETTINGS, "Settings", true, None);
    let autostart = CheckMenuItem::with_id(
        CMD_AUTOSTART,
        desktop::AUTOSTART_LABEL,
        true,
        desktop::autostart_enabled(),
        None,
    );
    let quit = MenuItem::with_id(CMD_QUIT, "Quit nuff-pulse", true, None);
    let version = MenuItem::with_id(
        CMD_VERSION,
        format!("nuff-pulse {}", crate::update::VERSION),
        false,
        None,
    );
    let update_item = MenuItem::with_id(CMD_UPDATE, "Update available", true, None);
    let menu = Menu::new();
    let _ = menu.append_items(&[
        &version,
        &PredefinedMenuItem::separator(),
        &show_bar,
        &open_app,
        &settings,
        &PredefinedMenuItem::separator(),
        &autostart,
        &PredefinedMenuItem::separator(),
        &quit,
    ]);
    let icon = Icon::from_rgba(crate::icon::render(ICON_PX, 0, true), ICON_PX, ICON_PX).ok();
    let mut builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu.clone()))
        .with_menu_on_left_click(true)
        .with_tooltip("nuff-pulse");
    if let Some(icon) = icon {
        builder = builder.with_icon(icon);
    }
    let Ok(tray) = builder.build() else {
        return;
    };
    {
        let emit = emit.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| match e.id.0.as_str() {
            CMD_SHOW_BAR => emit(ShellEvent::ToggleBar),
            CMD_OPEN_APP => emit(ShellEvent::OpenApp),
            CMD_SETTINGS | CMD_UPDATE => emit(ShellEvent::OpenSettings),
            CMD_AUTOSTART => {
                desktop::set_autostart(!desktop::autostart_enabled());
                on_main(|| {
                    MAIN.with(|m| {
                        if let Some(main) = m.borrow().as_ref() {
                            main.autostart.set_checked(desktop::autostart_enabled());
                        }
                    })
                });
            }
            CMD_QUIT => emit(ShellEvent::Quit),
            _ => {}
        })));
    }
    {
        let emit = emit.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            let id = HOTKEY_ID.load(Ordering::Relaxed);
            if e.state() == HotKeyState::Pressed && id != 0 && e.id() == id {
                emit(ShellEvent::ToggleMode);
            }
        }));
    }
    MAIN.with(|m| {
        *m.borrow_mut() = Some(Main {
            tray,
            menu,
            update_item,
            update_shown: None,
            show_bar,
            autostart,
            manager: GlobalHotKeyManager::new().ok(),
            hotkey: None,
            shown: Some((0, true)),
            tip: "nuff-pulse".into(),
            blink_on: true,
            layout: crate::settings::layout_key(&desktop::monitors()),
        })
    });
    register_hotkey(&inner);
    refresh_tray(&inner);
}

/// `settings::parse_hotkey`'s (modifiers, Windows virtual-key code) as a
/// macOS hotkey: Win is Cmd, Alt is Option.
pub fn to_hotkey((mods, vk): (u32, u32)) -> Option<HotKey> {
    use crate::settings::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN};
    let mut m = Modifiers::empty();
    for (flag, modifier) in [
        (MOD_WIN, Modifiers::META),
        (MOD_ALT, Modifiers::ALT),
        (MOD_CONTROL, Modifiers::CONTROL),
        (MOD_SHIFT, Modifiers::SHIFT),
    ] {
        if mods & flag != 0 {
            m |= modifier;
        }
    }
    let name = match vk {
        0x41..=0x5A => format!("Key{}", char::from_u32(vk)?),
        0x30..=0x39 => format!("Digit{}", char::from_u32(vk)?),
        // Carbon hot keys go up to F20.
        0x70..=0x83 => format!("F{}", vk - 0x70 + 1),
        0x20 => "Space".into(),
        0x0D => "Enter".into(),
        0x09 => "Tab".into(),
        0x1B => "Escape".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x26 => "ArrowUp".into(),
        0x28 => "ArrowDown".into(),
        0x25 => "ArrowLeft".into(),
        0x27 => "ArrowRight".into(),
        0xC0 => "Backquote".into(),
        _ => return None,
    };
    Some(HotKey::new(Some(m), Code::from_str(&name).ok()?))
}

fn register_hotkey(inner: &Arc<Mutex<Inner>>) {
    let (wanted, previous) = {
        let i = inner.lock().unwrap();
        (i.hotkey, i.registered)
    };
    let (ok, registered) = MAIN.with(|m| {
        let mut m = m.borrow_mut();
        let Some(main) = m.as_mut() else {
            return (wanted.map(|_| false), None);
        };
        let Some(manager) = main.manager.as_ref() else {
            return (wanted.map(|_| false), None);
        };
        if let Some(h) = main.hotkey.take() {
            let _ = manager.unregister(h);
        }
        let register = |hk: (u32, u32)| {
            let h = to_hotkey(hk)?;
            manager.register(h).ok().map(|_| h)
        };
        let first = wanted.map(|w| register(w).ok_or(()));
        let (ok, keep) = match first {
            Some(Ok(h)) => (Some(true), Some((wanted, h))),
            // Taken by another app: keep the one that worked.
            Some(Err(())) => (
                Some(false),
                previous.and_then(|p| register(p).map(|h| (Some(p), h))),
            ),
            None => (None, None),
        };
        main.hotkey = keep.map(|(_, h)| h);
        HOTKEY_ID.store(main.hotkey.map_or(0, |h| h.id()), Ordering::Relaxed);
        (ok, keep.and_then(|(k, _)| k))
    });
    let mut i = inner.lock().unwrap();
    // A newer request arrived meanwhile: its own call reports.
    if i.hotkey == wanted {
        i.hotkey_ok = ok;
        i.tried = wanted;
    }
    i.registered = registered;
}

/// Updates the icon, its tooltip and the menu's check marks.
fn refresh_tray(inner: &Arc<Mutex<Inner>>) {
    let tray = inner.lock().unwrap().tray.clone();
    MAIN.with(|m| {
        let mut m = m.borrow_mut();
        let Some(main) = m.as_mut() else { return };
        if !tray.blink {
            main.blink_on = true;
        }
        let badge_on = !tray.blink || main.blink_on;
        let want = (tray.alerts, badge_on);
        if main.shown != Some(want) {
            let rgba = crate::icon::render(ICON_PX, tray.alerts, badge_on);
            if let Ok(icon) = Icon::from_rgba(rgba, ICON_PX, ICON_PX) {
                let _ = main.tray.set_icon(Some(icon));
                main.shown = Some(want);
            }
        }
        if main.tip != tray.tooltip {
            let _ = main.tray.set_tooltip(Some(&tray.tooltip));
            main.tip = tray.tooltip.clone();
        }
        main.show_bar.set_checked(tray.bar_visible);
        if main.update_shown != tray.update {
            match &tray.update {
                Some(v) => {
                    main.update_item.set_text(format!("Update available: {v}…"));
                    if main.update_shown.is_none() {
                        // Under the version line.
                        let _ = main.menu.insert(&main.update_item, 1);
                    }
                }
                None => {
                    let _ = main.menu.remove(&main.update_item);
                }
            }
            main.update_shown = tray.update.clone();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::parse_hotkey;

    #[test]
    fn hotkeys_map_to_mac_keys() {
        let h = to_hotkey(parse_hotkey("Ctrl+Option+P").unwrap()).unwrap();
        assert_eq!(
            h,
            HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyP)
        );
        let h = to_hotkey(parse_hotkey("Cmd+Shift+F12").unwrap()).unwrap();
        assert_eq!(
            h,
            HotKey::new(Some(Modifiers::META | Modifiers::SHIFT), Code::F12)
        );
        assert!(to_hotkey(parse_hotkey("Cmd+7").unwrap()).is_some());
        assert!(to_hotkey(parse_hotkey("Cmd+F24").unwrap()).is_none());
    }
}
