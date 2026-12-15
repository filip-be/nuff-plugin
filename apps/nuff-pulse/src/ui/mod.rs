//! The widget: a floating bar (the root window), the app window (a second
//! window, created hidden and shown on demand), the tray and hotkey (shell
//! thread on Windows, the main thread on macOS) and the engine (worker
//! thread).
//!
//! Threads: the engine thread owns the `Engine`, reads files and publishes
//! rows into `Shared`; the update thread asks GitHub for a newer release at
//! start, once a day and on demand; the shell thread owns the tray icon and hotkey and
//! sends `ShellEvent`s; the UI thread draws and owns the windows. Each wakes
//! the UI with `request_repaint`, so the UI only repaints on change, once a
//! minute for countdowns, and while something works (the turning ring).

mod bar;
mod look;
mod window;

use eframe::egui::{self, ViewportBuilder, ViewportCommand, ViewportId};
use nuff_pulse::engine::{Engine, Options};
use nuff_pulse::model::{Row, SessionKey};
use nuff_pulse::roots::{self, Root};
use nuff_pulse::settings::{self, BarMode, Settings};
use nuff_pulse::shell::{Shell, ShellEvent, TrayState};
use nuff_pulse::update::{self, Release};
use nuff_pulse::{desktop, fmt, util, wsl};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const BAR_WIDTH: f32 = 460.0;
/// At startup, a Done older than this raises no alert.
const STARTUP_SEEN_DONE: f64 = 5.0 * 60.0;
/// The first update check waits this long after start, for the network.
const FIRST_CHECK_AFTER: f64 = 10.0;
/// A failed check is tried again this much later.
const RETRY_CHECK_AFTER: f64 = 3600.0;

pub fn app_viewport() -> ViewportId {
    ViewportId::from_hash_of("nuff-pulse-app")
}

/// What the engine thread publishes.
#[derive(Default)]
pub struct Published {
    pub rows: Vec<Row>,
    pub roots: Vec<Root>,
}

/// What the update check found; the bar, the tray and Settings show it.
#[derive(Debug, Clone, Default)]
pub struct UpdateState {
    pub checking: bool,
    /// The newest release found by the last check that worked.
    pub latest: Option<Release>,
    /// When a check last worked, and what the last one that failed said
    /// (cleared by one that works).
    pub last_ok: Option<f64>,
    pub error: Option<String>,
    /// The settings' `skipped_version`.
    pub skipped: Option<String>,
}

impl UpdateState {
    /// The latest release when it is newer than this build.
    pub fn newer(&self) -> Option<&Release> {
        self.latest
            .as_ref()
            .filter(|r| update::is_newer(&r.version, update::VERSION))
    }

    /// A newer release the user has not skipped: the one the bar and the
    /// tray offer.
    pub fn offer(&self) -> Option<&Release> {
        self.newer().filter(|r| {
            self.skipped
                .as_deref()
                .is_none_or(|s| update::is_newer(&r.version, s))
        })
    }
}

pub enum Cmd {
    Ack(SessionKey),
    /// Hide from the bar until the session's next activity.
    Hide(SessionKey),
    Unhide(SessionKey),
    Settings(Settings),
    Quit,
}

/// State shared by the threads.
pub struct Shared {
    pub data: Mutex<Published>,
    pub cmd: Mutex<Sender<Cmd>>,
    pub events: Mutex<VecDeque<ShellEvent>>,
    pub bar_visible: AtomicBool,
    pub app_open: AtomicBool,
    pub shell: Mutex<Option<Arc<Shell>>>,
    pub update: Mutex<UpdateState>,
    /// The settings' `check_updates`, for the update thread.
    pub check_updates: AtomicBool,
    /// Wakes the update thread for a check now.
    pub check_now: Mutex<Sender<()>>,
}

impl Shared {
    pub fn send(&self, c: Cmd) {
        let _ = self.cmd.lock().unwrap().send(c);
    }

    pub fn rows(&self) -> Vec<Row> {
        self.data.lock().unwrap().rows.clone()
    }

    /// Pushes alert count, blink and tooltip to the tray.
    pub fn push_tray(&self, rows: &[Row]) {
        let Some(shell) = self.shell.lock().unwrap().clone() else {
            return;
        };
        let s = fmt::summary(rows, util::now());
        let offer = self.offer_version();
        shell.set_tray(TrayState {
            alerts: s.alerts,
            blink: s.blink,
            tooltip: fmt::tooltip(&s, offer.as_deref()),
            bar_visible: self.bar_visible.load(Ordering::Relaxed),
            update: offer,
        });
    }

    /// The version of the release the bar and the tray offer, if any.
    pub fn offer_version(&self) -> Option<String> {
        self.update
            .lock()
            .unwrap()
            .offer()
            .map(|r| r.version.clone())
    }

    pub fn check_updates_now(&self) {
        let _ = self.check_now.lock().unwrap().send(());
    }
}

/// Clears a row's alert and brings its window to the front.
pub fn open_row(shared: &Shared, r: &Row) {
    shared.send(Cmd::Ack(r.key.clone()));
    if can_focus(r) {
        nuff_pulse::focus::focus(r.focus_pid, r.focus_started, &r.workspace);
    }
}

/// Ctrl+mouse wheel (Cmd on macOS, or a pinch) over a window zooms the bar
/// and the app window together: 10 % per wheel notch, within the settings' limits.
pub fn zoom_input(ctx: &egui::Context) {
    let mut z = ctx.zoom_factor();
    let before = z;
    ctx.input(|i| {
        for e in &i.events {
            match e {
                egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } if modifiers.command => {
                    let notches = match unit {
                        egui::MouseWheelUnit::Line => delta.y,
                        egui::MouseWheelUnit::Point => delta.y / 50.0,
                        egui::MouseWheelUnit::Page => delta.y * 3.0,
                    };
                    z += 0.1 * notches;
                }
                egui::Event::Zoom(f) => z *= f,
                _ => {}
            }
        }
    });
    let z = z.clamp(settings::ZOOM_MIN, settings::ZOOM_MAX);
    if z != before {
        ctx.set_zoom_factor(z);
    }
}

/// Local sessions with an agent pid, or WSL sessions (by title); never an
/// ended session, whose window is gone or belongs to something else now.
pub fn can_focus(r: &Row) -> bool {
    r.state != nuff_pulse::model::Display::Ended
        && (r.focus_pid.is_some() || matches!(r.key.origin, nuff_pulse::model::Origin::Wsl(_)))
}

/// Runs the widget; `open_app` also opens the app window. When a widget
/// already runs, it is asked to show its bar (or app window) instead.
pub fn run(open_app: bool) -> eframe::Result {
    if !desktop::claim_single_instance() {
        nuff_pulse::shell::signal_running_instance(open_app);
        return Ok(());
    }
    let settings = Settings::load();
    let icon = egui::IconData {
        rgba: nuff_pulse::icon::render(64, 0, true),
        width: 64,
        height: 64,
    };
    let opts = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("nuff-pulse")
            .with_app_id("nuff-pulse")
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_inner_size([BAR_WIDTH, 60.0])
            .with_icon(icon),
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "nuff-pulse",
        opts,
        Box::new(move |cc| Ok(Box::new(App::new(cc, settings, open_app)))),
    )
}

struct App {
    shared: Arc<Shared>,
    hwnd: isize,
    settings: Settings,
    fullscreen: bool,
    quitting: bool,
    layout: String,
    /// Bar top-left last placed or seen (physical pixels; points on macOS).
    placed: Option<[i32; 2]>,
    /// A new hotkey being registered; it reaches the settings file only once
    /// registration succeeded.
    hotkey_pending: Option<String>,
    save_position_at: Option<f64>,
    /// Zoom last seen, and when to save it (a wheel turn changes it often).
    zoom_seen: f32,
    save_zoom_at: Option<f64>,
    /// While a zoom resizes the bar: the right edge to keep and until when.
    keep_right: Option<(i32, f64)>,
    /// macOS, while the bar resizes: the top edge to keep and until when
    /// (AppKit may keep the bottom edge instead).
    keep_top: Option<(i32, f64)>,
    placed_once: bool,
    /// Bar size last asked for, in points times zoom.
    last_size: egui::Vec2,
    win: Arc<Mutex<window::WinState>>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, settings: Settings, open_app: bool) -> App {
        use raw_window_handle::HasWindowHandle;
        let hwnd = cc
            .window_handle()
            .map_or(0, |h| desktop::handle_of(h.as_raw()));
        if hwnd != 0 {
            desktop::prepare_bar(hwnd);
        }
        let ctx = cc.egui_ctx.clone();
        ctx.set_zoom_factor(settings.zoom);
        let (tx, rx) = channel();
        let (check_tx, check_rx) = channel();
        let shared = Arc::new(Shared {
            data: Mutex::new(Published::default()),
            cmd: Mutex::new(tx),
            events: Mutex::new(if open_app {
                VecDeque::from([ShellEvent::OpenApp])
            } else {
                VecDeque::new()
            }),
            bar_visible: AtomicBool::new(settings.bar_visible),
            app_open: AtomicBool::new(false),
            shell: Mutex::new(None),
            update: Mutex::new(UpdateState {
                skipped: settings.skipped_version.clone(),
                ..Default::default()
            }),
            check_updates: AtomicBool::new(settings.check_updates),
            check_now: Mutex::new(check_tx),
        });
        let ev_shared = shared.clone();
        let ev_ctx = ctx.clone();
        let shell = Shell::spawn(
            move |ev| {
                ev_shared.events.lock().unwrap().push_back(ev);
                ev_ctx.request_repaint_of(ViewportId::ROOT);
            },
            settings::parse_hotkey(&settings.hotkey),
            TrayState {
                tooltip: "nuff-pulse".into(),
                bar_visible: settings.bar_visible,
                ..Default::default()
            },
        );
        *shared.shell.lock().unwrap() = shell.map(Arc::new);
        {
            let (shared, ctx, settings) = (shared.clone(), ctx.clone(), settings.clone());
            let _ = std::thread::Builder::new()
                .name("nuff-pulse-engine".into())
                .spawn(move || worker(ctx, shared, rx, settings));
        }
        {
            let (shared, ctx) = (shared.clone(), ctx.clone());
            let _ = std::thread::Builder::new()
                .name("nuff-pulse-update".into())
                .spawn(move || updater(ctx, shared, check_rx));
        }
        let win = Arc::new(Mutex::new(window::WinState::new(&settings)));
        App {
            shared,
            hwnd,
            settings,
            fullscreen: false,
            quitting: false,
            layout: String::new(),
            placed: None,
            hotkey_pending: None,
            save_position_at: None,
            zoom_seen: ctx.zoom_factor(),
            save_zoom_at: None,
            keep_right: None,
            keep_top: None,
            placed_once: false,
            last_size: egui::Vec2::ZERO,
            win,
        }
    }

    fn bar_should_show(&self) -> bool {
        self.settings.bar_visible && !self.fullscreen
    }

    fn apply_bar_visibility(&mut self) {
        if self.hwnd == 0 {
            return;
        }
        let want = self.bar_should_show();
        if desktop::is_visible(self.hwnd) != want {
            desktop::set_visible(self.hwnd, want);
        }
        self.shared
            .bar_visible
            .store(self.settings.bar_visible, Ordering::Relaxed);
        self.shared.push_tray(&self.shared.rows());
    }

    fn save_settings(&self) {
        let _ = self.settings.save();
    }

    fn open_app(&mut self, ctx: &egui::Context, settings_tab: bool) {
        {
            let mut w = self.win.lock().unwrap();
            w.open = true;
            if settings_tab {
                w.tab = window::Tab::Settings;
            }
            w.hotkey_ok = self
                .shared
                .shell
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|s| s.hotkey_ok());
        }
        self.shared.app_open.store(true, Ordering::Relaxed);
        let id = app_viewport();
        ctx.send_viewport_cmd_to(id, ViewportCommand::Visible(true));
        ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
        ctx.request_repaint_of(id);
    }

    /// Places the bar for the current monitor layout: the remembered spot,
    /// or the top-right corner of the primary work area.
    fn place_bar(&mut self) {
        if self.hwnd == 0 {
            return;
        }
        self.layout = settings::layout_key(&desktop::monitors());
        let size =
            desktop::window_rect(self.hwnd).map_or([460, 60], |r| [r[2] - r[0], r[3] - r[1]]);
        let pos = match self.settings.bar_positions.get(&self.layout) {
            Some(&[x, y]) if desktop::on_screen(x + 8, y + 8) => [x, y],
            _ => {
                let wa = desktop::work_area();
                [wa[2] - size[0] - 24, wa[1] + 24]
            }
        };
        desktop::move_window(self.hwnd, pos[0], pos[1]);
        self.placed = Some(pos);
    }

    /// Remembers where the user dragged the bar, per monitor layout; saved
    /// once the bar has rested for a second (a drag moves it many times).
    fn track_position(&mut self, ctx: &egui::Context) {
        if self.hwnd == 0 || !desktop::is_visible(self.hwnd) {
            return;
        }
        let Some(mut r) = desktop::window_rect(self.hwnd) else {
            return;
        };
        let now = util::now();
        match self.keep_right {
            Some((_, until)) if now > until => self.keep_right = None,
            Some((right, _)) if r[2] != right => {
                let w = r[2] - r[0];
                desktop::move_window(self.hwnd, right - w, r[1]);
                r = [right - w, r[1], right, r[3]];
            }
            _ => {}
        }
        match self.keep_top {
            Some((_, until)) if now > until => self.keep_top = None,
            Some((top, _)) if r[1] != top => {
                let h = r[3] - r[1];
                desktop::move_window(self.hwnd, r[0], top);
                r = [r[0], top, r[2], top + h];
            }
            _ => {}
        }
        let pos = [r[0], r[1]];
        if self.placed != Some(pos) {
            self.placed = Some(pos);
            self.save_position_at = Some(now + 1.0);
            ctx.request_repaint_after(Duration::from_millis(1100));
        } else if self.save_position_at.is_some_and(|t| now >= t) {
            self.save_position_at = None;
            self.settings.bar_positions.insert(self.layout.clone(), pos);
            self.save_settings();
        }
    }

    /// Follows the zoom (wheel or egui's Ctrl+plus/minus keys): keeps it
    /// within limits, keeps a bar in the right half of its monitor growing
    /// leftwards, and saves the zoom once it has rested for a second.
    fn track_zoom(&mut self, ctx: &egui::Context) {
        let z = ctx.zoom_factor();
        let clamped = z.clamp(settings::ZOOM_MIN, settings::ZOOM_MAX);
        if clamped != z {
            ctx.set_zoom_factor(clamped);
        }
        let now = util::now();
        if (clamped - self.zoom_seen).abs() > 1e-4 {
            self.zoom_seen = clamped;
            self.save_zoom_at = Some(now + 1.0);
            ctx.request_repaint_after(Duration::from_millis(1100));
            if let Some(r) = (self.hwnd != 0)
                .then(|| desktop::window_rect(self.hwnd))
                .flatten()
            {
                let right_half = desktop::monitors().iter().any(|m| {
                    (m[0]..m[2]).contains(&r[0])
                        && (m[1]..m[3]).contains(&r[1])
                        && r[0] + r[2] > m[0] + m[2]
                });
                let right = self.keep_right.map_or(r[2], |(right, _)| right);
                self.keep_right = right_half.then_some((right, now + 1.5));
            }
        } else if self.save_zoom_at.is_some_and(|t| now >= t) {
            self.save_zoom_at = None;
            self.settings.zoom = settings::clamp_zoom(clamped);
            self.save_settings();
        }
    }

    fn handle_events(&mut self, ctx: &egui::Context) {
        let events: Vec<ShellEvent> = self.shared.events.lock().unwrap().drain(..).collect();
        for ev in events {
            match ev {
                ShellEvent::ToggleBar => {
                    self.settings.bar_visible = !self.settings.bar_visible;
                    self.save_settings();
                    self.apply_bar_visibility();
                }
                ShellEvent::ShowBar => {
                    self.settings.bar_visible = true;
                    self.save_settings();
                    self.apply_bar_visibility();
                }
                ShellEvent::ToggleMode => {
                    self.settings.bar_mode = match self.settings.bar_mode {
                        BarMode::Pill => BarMode::List,
                        BarMode::List => BarMode::Pill,
                    };
                    if !self.settings.bar_visible {
                        self.settings.bar_visible = true;
                        self.apply_bar_visibility();
                    }
                    self.save_settings();
                }
                ShellEvent::OpenApp => self.open_app(ctx, false),
                ShellEvent::OpenSettings => self.open_app(ctx, true),
                ShellEvent::Fullscreen(f) => {
                    self.fullscreen = f;
                    self.apply_bar_visibility();
                }
                ShellEvent::LayoutChanged => self.place_bar(),
                // Handled in `logic` from the shell's hotkey state.
                ShellEvent::HotkeyRegistered => {}
                ShellEvent::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
                }
            }
        }
        // Skip this version / Stop skipping, from the app window: saved at
        // once, without the rest of the form.
        let skip = self.win.lock().unwrap().skip.take();
        if let Some(skip) = skip {
            self.settings.skipped_version = skip.clone();
            self.save_settings();
            self.win.lock().unwrap().edit.skipped_version = skip.clone();
            self.shared.update.lock().unwrap().skipped = skip;
            self.shared.push_tray(&self.shared.rows());
            ctx.request_repaint_of(app_viewport());
        }
        // Settings saved in the app window.
        let applied = self.win.lock().unwrap().apply.take();
        if let Some(mut s) = applied {
            s.bar_positions = self.settings.bar_positions.clone();
            s.bar_mode = self.settings.bar_mode;
            s.bar_visible = self.settings.bar_visible;
            s.zoom = self.settings.zoom;
            s.skipped_version = self.settings.skipped_version.clone();
            let turned_on = s.check_updates && !self.settings.check_updates;
            self.shared
                .check_updates
                .store(s.check_updates, Ordering::Relaxed);
            if turned_on {
                self.shared.check_updates_now();
            }
            let candidate = s.hotkey.clone();
            let hotkey_changed = candidate != self.settings.hotkey;
            // The file keeps the working hotkey until the new one registers.
            s.hotkey = self.settings.hotkey.clone();
            s.save_blocked = self.settings.save_blocked;
            self.settings = s;
            let saved = self.settings.save();
            self.shared.send(Cmd::Settings(self.settings.clone()));
            let shell = self.shared.shell.lock().unwrap().clone();
            if let (true, Some(shell)) = (hotkey_changed, shell) {
                self.hotkey_pending = Some(candidate.clone());
                shell.set_hotkey(settings::parse_hotkey(&candidate));
            }
            let mut w = self.win.lock().unwrap();
            w.edit.skipped_version = self.settings.skipped_version.clone();
            w.status = match saved {
                Ok(()) => "Saved.".into(),
                Err(e) => format!("Could not save: {e}"),
            };
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.placed_once {
            self.placed_once = true;
            self.place_bar();
            self.shared
                .bar_visible
                .store(self.settings.bar_visible, Ordering::Relaxed);
        }
        self.handle_events(ctx);
        self.track_zoom(ctx);
        // eframe shows the root after its first frame, so a bar hidden when
        // the app last ran is hidden again here.
        if self.hwnd != 0
            && self.placed.is_some()
            && desktop::is_visible(self.hwnd)
            && !self.bar_should_show()
        {
            desktop::set_visible(self.hwnd, false);
        }
        // The hotkey outcome arrives from the shell thread after a change.
        if let Some(shell) = self.shared.shell.lock().unwrap().as_ref() {
            let ok = shell.hotkey_ok();
            let mut w = self.win.lock().unwrap();
            if w.hotkey_ok != ok {
                w.hotkey_ok = ok;
                ctx.request_repaint_of(app_viewport());
            }
            // A new hotkey is saved once it registered; one taken by another
            // app is dropped and the old one registered again.
            let (tried, result) = shell.hotkey_result();
            let pending = self.hotkey_pending.take();
            let for_pending = pending
                .as_deref()
                .is_some_and(|p| settings::parse_hotkey(p) == tried && tried.is_some());
            match (if for_pending { result } else { None }, pending) {
                (Some(true), Some(new)) => {
                    self.settings.hotkey = new;
                    if let Err(e) = self.settings.save() {
                        w.status = format!("Could not save: {e}");
                    }
                }
                (Some(false), Some(new)) => {
                    w.status = format!(
                        "{new} is in use by another app; kept {}.",
                        self.settings.hotkey
                    );
                    w.edit.hotkey = self.settings.hotkey.clone();
                    shell.set_hotkey(settings::parse_hotkey(&self.settings.hotkey));
                }
                (_, Some(new)) => self.hotkey_pending = Some(new), // still registering
                _ => {}
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            // Alt+F4 (Cmd+W) on the bar hides it; Quit is in the tray menu.
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.settings.bar_visible = false;
            self.save_settings();
            self.apply_bar_visibility();
        }
        zoom_input(&ctx);
        self.track_position(&ctx);

        // The app window: always registered, hidden until opened.
        let (shared, win) = (self.shared.clone(), self.win.clone());
        ctx.show_viewport_deferred(
            app_viewport(),
            ViewportBuilder::default()
                .with_title("nuff-pulse")
                .with_app_id("nuff-pulse")
                .with_inner_size([1240.0, 680.0])
                .with_min_inner_size([640.0, 360.0])
                .with_visible(false),
            move |ui, _class| window::show(ui, &shared, &win),
        );

        let rows = self.shared.rows();
        let now = util::now();
        let out = bar::show(
            ui,
            &self.shared,
            &rows,
            now,
            self.settings.bar_mode,
            self.settings.bar_cost,
        );
        if out.toggle_mode {
            self.settings.bar_mode = match self.settings.bar_mode {
                BarMode::Pill => BarMode::List,
                BarMode::List => BarMode::Pill,
            };
            self.save_settings();
            ctx.request_repaint();
        }
        if out.open_app {
            self.open_app(&ctx, false);
        }
        if out.open_update {
            self.open_app(&ctx, true);
        }
        // Compared zoomed: a zoom keeps the size in points but not on screen.
        let zoomed = out.size * ctx.zoom_factor();
        if (zoomed - self.last_size).length() > 0.5 {
            self.last_size = zoomed;
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(out.size));
            if cfg!(target_os = "macos")
                && let Some(r) = desktop::window_rect(self.hwnd)
            {
                self.keep_top = Some((r[1], util::now() + 1.0));
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
        // Countdowns change once a minute; the ring turns while working.
        let mut next = 60.0f64;
        for r in rows.iter().filter(|r| r.active) {
            if let Some(e) = r.cache_expires {
                next = next.min(fmt::next_tick(e, now));
            }
        }
        let working = rows
            .iter()
            .any(|r| r.active && r.state == nuff_pulse::model::Display::Working);
        if working {
            // The ring turns at 4 frames a second: enough to read as busy.
            next = next.min(0.25);
        }
        ctx.request_repaint_after(Duration::from_secs_f64(next.max(0.05)));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shared.send(Cmd::Quit);
        if self.save_zoom_at.is_some() {
            self.settings.zoom = settings::clamp_zoom(self.zoom_seen);
        }
        if let Some(shell) = self.shared.shell.lock().unwrap().take() {
            shell.close();
        }
        self.save_settings();
    }
}

/// The engine thread: reads files, follows WSL distros and settings, and
/// publishes rows when something the UI shows changed.
fn worker(ctx: egui::Context, shared: Arc<Shared>, rx: Receiver<Cmd>, settings: Settings) {
    let base = roots::default_roots();
    let mut extra = settings.roots();
    // WSL first, so the startup rule below covers WSL sessions too.
    let mut wsl_roots: Vec<Root> = wsl::discover().unwrap_or_default();
    let all = |extra: &[Root], wsl_roots: &[Root]| -> Vec<Root> {
        let mut v = base.clone();
        for r in extra.iter().chain(wsl_roots) {
            if !v.contains(r) {
                v.push(r.clone());
            }
        }
        v
    };
    let mut engine = Engine::new(all(&extra, &wsl_roots), Options::default());
    engine.set_config(settings.config());
    engine.start(util::now());
    // Turns that finished well before the widget started are not news.
    let now = util::now();
    for r in engine.model.rows(now, util::start_of_today(now)) {
        if r.alert
            && r.state == nuff_pulse::model::Display::Done
            && now - r.state_since > STARTUP_SEEN_DONE
        {
            engine.acknowledge(&r.key, now);
        }
    }
    let mut next_wsl = util::now() + wsl::REFRESH_EVERY;
    let mut last_shown = Vec::new();
    let mut last_publish = f64::MIN;
    let mut generation = u64::MAX;
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Cmd::Ack(key)) => engine.acknowledge(&key, util::now()),
            Ok(Cmd::Hide(key)) => engine.hide(&key, util::now()),
            Ok(Cmd::Unhide(key)) => engine.unhide(&key),
            Ok(Cmd::Settings(s)) => {
                extra = s.roots();
                engine.set_config(s.config());
                engine.set_roots(all(&extra, &wsl_roots), util::now());
            }
            Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        let now = util::now();
        if now >= next_wsl {
            next_wsl = now + wsl::REFRESH_EVERY;
            if let Some(found) = wsl::discover().filter(|f| *f != wsl_roots) {
                wsl_roots = found;
                engine.set_roots(all(&extra, &wsl_roots), now);
            }
        }
        engine.poll(now);
        let rows = engine.model.rows(now, util::start_of_today(now));
        let shown: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r.key.clone(),
                    r.state,
                    r.alert,
                    r.cache_expiring,
                    r.active,
                    r.hidden,
                )
            })
            .collect();
        if engine.generation() != generation || shown != last_shown || now - last_publish >= 30.0 {
            generation = engine.generation();
            last_shown = shown;
            last_publish = now;
            shared.push_tray(&rows);
            {
                let mut d = shared.data.lock().unwrap();
                d.rows = rows;
                d.roots = engine.roots().to_vec();
            }
            ctx.request_repaint_of(ViewportId::ROOT);
            if shared.app_open.load(Ordering::Relaxed) {
                ctx.request_repaint_of(app_viewport());
            }
        }
    }
}

/// The update thread: asks GitHub for the newest release shortly after
/// start and then once a day while checking is on, and whenever woken
/// (Check now, or checking turned on). Only `update::check` touches the
/// network.
fn updater(ctx: egui::Context, shared: Arc<Shared>, wake: Receiver<()>) {
    let repaint = |shared: &Shared| {
        ctx.request_repaint_of(ViewportId::ROOT);
        if shared.app_open.load(Ordering::Relaxed) {
            ctx.request_repaint_of(app_viewport());
        }
    };
    let mut next = util::now() + FIRST_CHECK_AFTER;
    loop {
        let now = util::now();
        let on = shared.check_updates.load(Ordering::Relaxed);
        if !(on && now >= next) {
            // Wall-clock time is checked at least hourly, so a machine that
            // slept through the due time checks soon after it wakes.
            let wait = if on {
                (next - now).clamp(1.0, 3600.0)
            } else {
                3600.0
            };
            match wake.recv_timeout(Duration::from_secs_f64(wait)) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        shared.update.lock().unwrap().checking = true;
        repaint(&shared);
        let result = update::check();
        let now = util::now();
        {
            let mut u = shared.update.lock().unwrap();
            u.checking = false;
            match result {
                Ok(latest) => {
                    u.latest = latest;
                    u.last_ok = Some(now);
                    u.error = None;
                    next = now + update::CHECK_EVERY;
                }
                Err(e) => {
                    u.error = Some(e);
                    next = now + RETRY_CHECK_AFTER;
                }
            }
        }
        // Clicks on Check now made while this one ran are answered by it.
        while wake.try_recv().is_ok() {}
        shared.push_tray(&shared.rows());
        repaint(&shared);
    }
}
