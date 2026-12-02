//! Splitwire for Windows: the Tauri shell around `splitwire_core::controller`.
//!
//! A tray icon (left click: the panel; right click: a short menu), a frameless panel above the
//! tray and a Settings window, both plain HTML in `../ui`. The UI talks to the backend through
//! a handful of commands and gets a full `State` in a "state" event on every change.
//!
//! `--demo <state>` and `--demo-settings` run the same UI on a fake `State` and never touch the
//! controller, the proxy settings or ciadpi; that is also what runs on macOS (see `demo.rs`).

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod demo;
mod place;
mod snap;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use splitwire_core::controller::{CheckPath, Command, Controller, Phase, Problem, State, Step, WarpJob};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

const PANEL: &str = "panel";
const SETTINGS: &str = "settings";
const PANEL_WIDTH: f64 = 360.0;
/// A click on the tray icon that closed the panel (by taking focus from it) must not reopen it.
const REOPEN_GUARD: Duration = Duration::from_millis(300);

// MARK: - Options

#[derive(Clone, Debug, Default)]
struct Opts {
    /// Some(state name) in demo mode.
    demo: Option<String>,
    demo_settings: bool,
    screenshot: Option<PathBuf>,
    theme: Option<String>,
    autostart: bool,
    /// --quit: tells a running Splitwire to quit (as from its menu); the installer uses it.
    quit: bool,
}

impl Opts {
    fn parse() -> Opts {
        let mut o = Opts::default();
        let mut args = std::env::args().skip(1);
        while let Some(a) = args.next() {
            match a.as_str() {
                "--demo" => o.demo = Some(args.next().unwrap_or_else(|| "off".into())),
                "--demo-settings" => o.demo_settings = true,
                "--screenshot" => o.screenshot = args.next().map(PathBuf::from),
                "--theme" => o.theme = args.next().filter(|t| t == "dark" || t == "light"),
                "--autostart" => o.autostart = true,
                "--quit" => o.quit = true,
                _ => {}
            }
        }
        if o.demo_settings && o.demo.is_none() {
            o.demo = Some("on-mixed".into());
        }
        // The real controller only does something on Windows.
        if o.demo.is_none() && !cfg!(windows) {
            o.demo = Some("off".into());
        }
        o
    }

    fn is_demo(&self) -> bool { self.demo.is_some() }

    /// Script run in both webviews before the page: how to look and what mode this is.
    fn init_script(&self) -> String {
        let cfg = serde_json::json!({
            "theme": self.theme,
            "demo": self.demo,
            "screenshot": self.screenshot.is_some(),
            "fixedArgs": format!("{} -p <port>", splitwire_core::settings::FIXED_ARGS.join(" ")),
        });
        format!("window.__SPLITWIRE__ = {cfg};")
    }
}

// MARK: - Backend: the controller, or the demo

enum Backend {
    Demo(demo::Demo),
    /// In a Mutex so the shell only needs `Controller: Send`.
    Real(Mutex<Controller>),
}

impl Backend {
    fn state(&self) -> State {
        match self {
            Backend::Demo(d) => d.state(),
            Backend::Real(c) => c.lock().unwrap_or_else(|e| e.into_inner()).state(),
        }
    }
    fn send(&self, command: Command) {
        match self {
            Backend::Demo(d) => d.send(command),
            Backend::Real(c) => c.lock().unwrap_or_else(|e| e.into_inner()).send(command),
        }
    }
    fn shutdown(&self) {
        match self {
            Backend::Demo(_) => {}
            Backend::Real(c) => c.lock().unwrap_or_else(|e| e.into_inner()).shutdown(),
        }
    }
}

// MARK: - Shell state

#[derive(Default)]
struct Ui {
    /// Last tray icon rect (physical px), to put the panel above it.
    anchor: Option<place::Anchor>,
    /// Content height the panel last reported (logical px).
    height: Option<f64>,
    /// Show the panel as soon as it has reported its height.
    show_pending: bool,
    open: bool,
    last_hide: Option<Instant>,
    icon_key: String,
}

struct Shell {
    opts: Opts,
    backend: OnceLock<Backend>,
    ui: Mutex<Ui>,
    tray: OnceLock<TrayParts>,
    shut_down: AtomicBool,
    /// --screenshot: captures still to take before exiting.
    snaps_left: AtomicUsize,
}

struct TrayParts {
    icon: TrayIcon,
    /// Turn WARP on / Turn WARP off / Stop connecting / Get Cloudflare WARP…
    warp: MenuItem<tauri::Wry>,
    toggle: MenuItem<tauri::Wry>,
    check: MenuItem<tauri::Wry>,
}

impl Shell {
    fn ui(&self) -> std::sync::MutexGuard<'_, Ui> { self.ui.lock().unwrap_or_else(|e| e.into_inner()) }
    fn send(&self, c: Command) {
        if let Some(b) = self.backend.get() { b.send(c) }
    }
}

/// Puts everything back before the process goes: quit, logoff/shutdown (tao turns
/// WM_ENDSESSION into RunEvent::Exit), and any other way out of the event loop. Once.
fn shutdown_once(app: &AppHandle) {
    let shell = app.state::<Shell>();
    if shell.shut_down.swap(true, Ordering::SeqCst) { return; }
    if let Some(b) = shell.backend.get() {
        if matches!(b, Backend::Real(_)) {
            splitwire_core::log!("quitting: restoring the proxy settings");
        }
        b.shutdown();
        if matches!(b, Backend::Real(_)) {
            splitwire_core::log!("---- Splitwire quit");
        }
    }
}

// MARK: - State changes

/// Called by the controller (or demo) from any thread. Everything that touches the tray or
/// the webviews is posted to the main thread without waiting: tray calls block on the main
/// thread, and the main thread may itself be waiting in `shutdown()` for the thread calling us.
fn on_change(app: AppHandle) -> Box<dyn Fn(&State) + Send + Sync> {
    Box::new(move |s: &State| {
        let s = s.clone();
        let h = app.clone();
        let _ = app.run_on_main_thread(move || apply_state(&h, &s));
    })
}

fn apply_state(app: &AppHandle, s: &State) {
    let _ = app.emit("state", s);
    let shell = app.state::<Shell>();
    let Some(t) = shell.tray.get() else { return };
    let (icon, tip) = tray_look(s);
    let on = matches!(s.phase, Phase::On | Phase::Starting);
    let (warp_text, warp_enabled) = warp_menu(s);
    let check_enabled = s.check_path.is_some() && !s.checking;
    let key = format!("{icon}|{tip}|{on}|{}|{check_enabled}|{warp_text}|{warp_enabled}", s.busy);
    {
        let mut ui = shell.ui();
        if ui.icon_key == key { return; }
        ui.icon_key = key;
    }
    let _ = t.icon.set_icon(Some(tray_image(icon)));
    let _ = t.icon.set_tooltip(Some(&tip));
    let _ = t.warp.set_text(warp_text);
    let _ = t.warp.set_enabled(warp_enabled);
    let _ = t.toggle.set_text(if on { "Turn the bypass off" } else { "Turn the bypass on" });
    let _ = t.toggle.set_enabled(!s.busy);
    let _ = t.check.set_enabled(check_enabled);
}

fn pass_count(s: &State) -> usize {
    s.results.iter().filter(|r| r.verdict == splitwire_core::probe::Verdict::Pass).count()
}

fn warp_connected(s: &State) -> bool {
    s.warp.activity.is_none() && s.warp.status.as_deref() == Some("Connected")
}

fn warp_step(s: &State) -> Option<Step> {
    s.warp.activity.map(|a| a.step)
}

/// Connected, trying to connect, or one of our connects/searches running: the switch is on.
fn warp_on(s: &State) -> bool {
    if warp_step(s) == Some(Step::Stopping) {
        return false;
    }
    match s.warp.job {
        Some(WarpJob::Disconnect) => false,
        Some(_) => true,
        None => matches!(s.warp.status.as_deref(), Some("Connected" | "Connecting")),
    }
}

/// The tray menu's WARP item: text, enabled. While Splitwire connects, the item is the only
/// way besides the panel's Stop link to give up ("Stop connecting"); while WARP's setup is
/// being changed nothing can be stopped, so it says what is happening instead.
fn warp_menu(s: &State) -> (&'static str, bool) {
    let w = &s.warp;
    if !w.installed {
        return ("Get Cloudflare WARP…", true);
    }
    match warp_step(s) {
        Some(Step::Stopping) => ("Stopping…", false),
        Some(Step::TurningOff) => ("Turning off…", false),
        Some(step) if step.stoppable() => ("Stop connecting", true),
        Some(_) => ("Finishing WARP's setup…", false),
        None if warp_on(s) => ("Turn WARP off", true),
        None => ("Turn WARP on", w.loaded && w.status.is_some()),
    }
}

/// What the tray's WARP item does now.
fn warp_menu_command(s: &State) -> Option<Command> {
    if !s.warp.installed {
        Some(Command::GetWarp)
    } else if let Some(step) = warp_step(s) {
        step.stoppable().then_some(Command::WarpStop)
    } else if warp_on(s) {
        Some(Command::WarpDisconnect)
    } else {
        Some(Command::WarpConnect)
    }
}

/// Tray icon name and tooltip: WARP first (connected is "on"), then the bypass, as the
/// macOS status item does for the bypass (`symbol`, `tooltip` in Views.swift).
fn tray_look(s: &State) -> (&'static str, String) {
    let pass = pass_count(s);
    let n = s.results.len();
    let sites = if n > 0 { format!(", {pass} of {n} test sites open") } else { String::new() };
    let bypass_icon = match &s.phase {
        Phase::Off => "off",
        Phase::Starting | Phase::Stopping => "working",
        Phase::Failed(_) => "error",
        Phase::On if n == 0 => "working",
        Phase::On if pass == n => "on",
        Phase::On if pass == 0 => "error",
        Phase::On => "partial",
    };
    let bypass = match &s.phase {
        Phase::Off => "bypass is off",
        Phase::Starting => "bypass is turning on…",
        Phase::Stopping => "bypass is turning off…",
        Phase::Failed(_) => "bypass stopped",
        Phase::On => "bypass is on",
    };
    let bypass = if s.check_path == Some(CheckPath::Bypass) { format!("{bypass}{sites}") } else { bypass.to_string() };
    let w = &s.warp;
    let busy = w.activity.is_some() || w.status.as_deref() == Some("Connecting");
    let icon = if warp_connected(s) {
        if w.full_tunnel { "on" } else { "partial" }
    } else if busy {
        "working"
    } else {
        bypass_icon
    };
    let tip = if !w.installed {
        format!("Splitwire: {bypass}")
    } else {
        let warp = match warp_step(s) {
            Some(Step::Stopping) => "WARP is stopping".to_string(),
            Some(Step::TurningOff) => "WARP is turning off".to_string(),
            Some(Step::Trying { i, n, .. }) if i > 0 => format!("WARP connecting (address {i} of {n})"),
            Some(Step::Connecting { .. } | Step::Trying { .. }) => "WARP connecting".to_string(),
            Some(_) => "finishing WARP's setup".to_string(),
            // In the panel's order: not responding, then WARP's own setup, then the hotspot step.
            None if w.loaded && w.status.is_none() => "WARP isn't responding".to_string(),
            None if matches!(w.problem, Some(Problem::NotSetUp { .. }))
                || w.status.as_deref().is_some_and(splitwire_core::warp::status_needs_setup) => "finish WARP's setup first".to_string(),
            None if w.needs_hotspot && !warp_connected(s) => "WARP needs a one-time setup on a hotspot".to_string(),
            None if warp_connected(s) && !w.full_tunnel => "WARP is on, but only partly".to_string(),
            None if warp_connected(s) => {
                let sites = if s.check_path == Some(CheckPath::Warp) { sites.as_str() } else { "" };
                format!("WARP is on{sites}")
            }
            None if w.status.as_deref() == Some("Connecting") => "WARP is trying to connect".to_string(),
            None => "WARP is off".to_string(),
        };
        format!("Splitwire: {warp}; {bypass}")
    };
    (icon, tip)
}

fn tray_image(name: &str) -> Image<'static> {
    let bytes: &'static [u8] = match name {
        "on" => include_bytes!("../icons/tray-on.png"),
        "partial" => include_bytes!("../icons/tray-partial.png"),
        "error" => include_bytes!("../icons/tray-error.png"),
        "working" => include_bytes!("../icons/tray-working.png"),
        _ => include_bytes!("../icons/tray-off.png"),
    };
    Image::from_bytes(bytes).expect("tray icon PNG")
}

// MARK: - Panel

fn panel(app: &AppHandle) -> Option<WebviewWindow> { app.get_webview_window(PANEL) }

fn create_panel(app: &AppHandle, shell: &Shell) -> tauri::Result<WebviewWindow> {
    let w = WebviewWindowBuilder::new(app, PANEL, WebviewUrl::App("panel.html".into()))
        .title("Splitwire")
        .inner_size(PANEL_WIDTH, 420.0)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .shadow(true)
        .visible(false)
        .focused(!shell.opts.is_demo())
        .browser_accelerator_keys(false)
        .zoom_hotkeys_enabled(false)
        .initialization_script(shell.opts.init_script())
        .build()?;
    let h = app.clone();
    w.on_window_event(move |e| {
        if let WindowEvent::Focused(false) = e {
            // In demo mode the panel stays up: this Mac is in use, and a stray click
            // elsewhere would hide it before it can be looked at.
            if !h.state::<Shell>().opts.is_demo() { hide_panel_now(&h); }
        }
    });
    Ok(w)
}

fn show_panel(app: &AppHandle, anchor: Option<place::Anchor>) {
    let shell = app.state::<Shell>();
    let Some(w) = panel(app) else { return };
    let height = {
        let mut ui = shell.ui();
        if anchor.is_some() { ui.anchor = anchor; }
        match ui.height {
            Some(h) => h,
            None => { ui.show_pending = true; return; } // shown when the page reports its size
        }
    };
    place_panel(app, &w, height);
    reveal_panel(app, &w);
}

fn reveal_panel(app: &AppHandle, w: &WebviewWindow) {
    let shell = app.state::<Shell>();
    let _ = w.show();
    if !shell.opts.is_demo() {
        let _ = w.set_focus();
    }
    let was_open = std::mem::replace(&mut shell.ui().open, true);
    if !was_open { shell.send(Command::PanelVisible(true)); }
    let _ = w.emit("panel-shown", ());
}

fn hide_panel_now(app: &AppHandle) {
    let shell = app.state::<Shell>();
    let Some(w) = panel(app) else { return };
    let was_open = {
        let mut ui = shell.ui();
        ui.show_pending = false;
        let was = std::mem::replace(&mut ui.open, false);
        if was { ui.last_hide = Some(Instant::now()); }
        was
    };
    let _ = w.hide();
    if was_open { shell.send(Command::PanelVisible(false)); }
}

fn toggle_panel(app: &AppHandle, anchor: Option<place::Anchor>) {
    let shell = app.state::<Shell>();
    let (open, recently) = {
        let ui = shell.ui();
        (ui.open, ui.last_hide.is_some_and(|t| t.elapsed() < REOPEN_GUARD))
    };
    if open {
        hide_panel_now(app);
    } else if !recently {
        show_panel(app, anchor);
    }
}

fn place_panel(app: &AppHandle, w: &WebviewWindow, height: f64) {
    let anchor = app.state::<Shell>().ui().anchor;
    if let Some((pos, size)) = place::frame(app, anchor, PANEL_WIDTH, height) {
        let _ = w.set_position(pos);
        let _ = w.set_size(size);
        // A move to a monitor with another scale makes Windows rescale the window: once more.
        let _ = w.set_position(pos);
    }
}

// MARK: - Settings window

fn open_settings_window(app: &AppHandle) {
    hide_panel_now(app);
    if let Some(w) = app.get_webview_window(SETTINGS) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let shell = app.state::<Shell>();
    let built = WebviewWindowBuilder::new(app, SETTINGS, WebviewUrl::App("settings.html".into()))
        .title("Splitwire Settings")
        .inner_size(620.0, 640.0)
        .resizable(false)
        .maximizable(false)
        .center()
        .visible(false) // shown by the page once it has drawn, so there is no white flash
        .focused(shell.opts.screenshot.is_none())
        .browser_accelerator_keys(false)
        .zoom_hotkeys_enabled(false)
        .initialization_script(shell.opts.init_script())
        .build();
    if let Err(e) = built {
        eprintln!("Settings window: {e}");
    }
}

// MARK: - Commands

/// What the UI sends, as `{"cmd": "set_on", "arg": true}`.
#[derive(Deserialize, Debug)]
#[serde(tag = "cmd", content = "arg", rename_all = "snake_case")]
enum UiCommand {
    SetOn(bool),
    Toggle,
    CheckNow,
    SaveFlags(String),
    SaveSites(String),
    SaveRouted(String),
    SetOnlyRouted(bool),
    WarpConnect,
    WarpDisconnect,
    WarpStop,
    WarpFind,
    OpenInstaller,
    DismissNotice,
    SetLogin(bool),
    SetUpdateChecks(bool),
    DismissUpdate,
}

impl From<UiCommand> for Command {
    fn from(c: UiCommand) -> Command {
        match c {
            UiCommand::SetOn(on) => Command::SetOn(on),
            UiCommand::Toggle => Command::Toggle,
            UiCommand::CheckNow => Command::CheckNow,
            UiCommand::SaveFlags(s) => Command::SaveFlags(s),
            UiCommand::SaveSites(s) => Command::SaveSites(s),
            UiCommand::SaveRouted(s) => Command::SaveRouted(s),
            UiCommand::SetOnlyRouted(b) => Command::SetOnlyRouted(b),
            UiCommand::WarpConnect => Command::WarpConnect,
            UiCommand::WarpDisconnect => Command::WarpDisconnect,
            UiCommand::WarpStop => Command::WarpStop,
            UiCommand::WarpFind => Command::WarpFind,
            UiCommand::OpenInstaller => Command::OpenInstaller,
            UiCommand::DismissNotice => Command::DismissNotice,
            UiCommand::SetLogin(b) => Command::SetLogin(b),
            UiCommand::SetUpdateChecks(b) => Command::SetUpdateChecks(b),
            UiCommand::DismissUpdate => Command::DismissUpdate,
        }
    }
}

#[tauri::command]
fn get_state(shell: tauri::State<'_, Shell>) -> Result<State, String> {
    shell.backend.get().map(|b| b.state()).ok_or_else(|| "starting".into())
}

#[tauri::command]
fn send(shell: tauri::State<'_, Shell>, command: UiCommand) {
    shell.send(command.into());
}

/// Async on purpose: building a window inside a synchronous command deadlocks on Windows
/// (sync commands run on the main thread inside WebView2's message callback; see
/// `WebviewWindowBuilder::build`'s docs). An async command runs off the main thread.
#[tauri::command]
async fn open_settings(app: AppHandle) { open_settings_window(&app); }

#[tauri::command]
fn show_log(shell: tauri::State<'_, Shell>) {
    if let Some(b) = shell.backend.get() {
        let path = b.state().log_path;
        if !path.is_empty() { open_path(&path); }
    }
}

/// "Get Cloudflare WARP": downloads Cloudflare's installer and runs it (the controller's
/// `get_warp`).
#[tauri::command]
fn get_warp(shell: tauri::State<'_, Shell>) { shell.send(Command::GetWarp); }

/// "Help": the offline picture guide, "Start here.png" next to Splitwire.exe, in the system's
/// image viewer (the folder if it's missing). Offline on purpose: the networks where help is
/// needed often block GitHub.
#[tauri::command]
fn open_help(shell: tauri::State<'_, Shell>) { help(&shell); }

fn help(shell: &Shell) {
    let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) else { return };
    let png = dir.join("Start here.png");
    if shell.opts.is_demo() {
        eprintln!("demo: would open {}", png.display());
        return;
    }
    if png.is_file() {
        open_path(&png.to_string_lossy());
    } else {
        splitwire_core::log!("{} is missing; opening its folder", png.display());
        open_path(&dir.to_string_lossy());
    }
}

/// The update banner's link: the new release's page on GitHub (from the state, not the page).
#[tauri::command]
fn open_release(shell: tauri::State<'_, Shell>) {
    let Some(url) = shell.backend.get().and_then(|b| b.state().update).map(|u| u.url) else { return };
    if shell.opts.is_demo() {
        eprintln!("demo: would open {url}");
        return;
    }
    open_path(&url);
}

/// "Open WARP": the Cloudflare WARP app.
#[tauri::command]
fn open_warp_app(shell: tauri::State<'_, Shell>) {
    if shell.opts.is_demo() {
        eprintln!("demo: would open the Cloudflare WARP app");
        return;
    }
    splitwire_core::warp::open_app();
}

#[tauri::command]
fn quit(app: AppHandle) {
    // Hide first: the restore in shutdown can take a moment and the panel would look frozen.
    for w in app.webview_windows().values() { let _ = w.hide(); }
    app.exit(0);
}

#[tauri::command]
fn hide_panel(app: AppHandle) { hide_panel_now(&app); }

/// The panel's content height (CSS px). Sizes the window and keeps it anchored to the tray.
#[tauri::command]
fn resize_panel(app: AppHandle, height: f64) {
    let shell = app.state::<Shell>();
    let Some(w) = panel(&app) else { return };
    let height = height.clamp(80.0, 2000.0).ceil();
    let (open, pending) = {
        let mut ui = shell.ui();
        let changed = ui.height != Some(height);
        ui.height = Some(height);
        let pending = std::mem::take(&mut ui.show_pending);
        if !changed && !pending { return; }
        (ui.open, pending)
    };
    place_panel(&app, &w, height);
    if pending && !open { reveal_panel(&app, &w); }
}

/// A page has drawn: show its window if it was created hidden (Settings).
#[tauri::command]
fn window_ready(window: WebviewWindow) {
    if window.label() == SETTINGS && !window.is_visible().unwrap_or(true) {
        let _ = window.show();
        if window.app_handle().state::<Shell>().opts.screenshot.is_none() {
            let _ = window.set_focus();
        }
    }
}

/// --screenshot: saves the calling window as `<dir>/<name>.png`; exits after the last one.
#[tauri::command]
async fn snap(window: WebviewWindow, name: String) -> Result<String, String> {
    let app = window.app_handle().clone();
    let shell = app.state::<Shell>();
    let Some(dir) = shell.opts.screenshot.clone() else { return Err("not in --screenshot mode".into()) };
    let path = dir.join(format!("{name}.png"));
    let result = snap::capture(&window, &path);
    if let Err(e) = &result { eprintln!("snap {name}: {e}"); }
    if shell.snaps_left.fetch_sub(1, Ordering::SeqCst) <= 1 {
        let h = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            h.exit(0);
        });
    }
    result.map(|_| path.display().to_string())
}

fn open_path(path: &str) { splitwire_core::open_path(path) }

// MARK: - Tray

fn build_tray(app: &AppHandle) -> tauri::Result<TrayParts> {
    let warp = MenuItem::with_id(app, "warp", "Turn WARP on", false, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Turn the bypass on", true, None::<&str>)?;
    let check = MenuItem::with_id(app, "check", "Check test sites now", false, None::<&str>)?;
    let help_item = MenuItem::with_id(app, "help", "Help", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Settings…", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit Splitwire", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&warp, &toggle, &check, &sep, &help_item, &settings, &quit_item])?;
    let icon = TrayIconBuilder::with_id("splitwire")
        .icon(tray_image("off"))
        .tooltip("Splitwire")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| {
            let shell = app.state::<Shell>();
            match e.id().as_ref() {
                "warp" => {
                    let Some(s) = shell.backend.get().map(|b| b.state()) else { return };
                    if let Some(c) = warp_menu_command(&s) {
                        shell.send(c);
                    }
                }
                "toggle" => shell.send(Command::Toggle),
                "check" => shell.send(Command::CheckNow),
                "help" => help(&shell),
                "settings" => open_settings_window(app),
                "quit" => quit(app.clone()),
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, rect, .. } = e {
                toggle_panel(tray.app_handle(), Some(place::Anchor::from_rect(&rect)));
            }
        })
        .build(app)?;
    Ok(TrayParts { icon, warp, toggle, check })
}

// MARK: - Main

fn main() {
    let opts = Opts::parse();
    let demo = opts.is_demo();
    let quit_only = opts.quit && !demo;
    let snaps = match (&opts.screenshot, demo) {
        (Some(_), true) => 1 + 3, // the panel, and Settings' three tabs
        _ => 0,
    };
    let shell = Shell {
        opts: opts.clone(),
        backend: OnceLock::new(),
        ui: Mutex::new(Ui::default()),
        tray: OnceLock::new(),
        shut_down: AtomicBool::new(false),
        snaps_left: AtomicUsize::new(snaps),
    };

    let mut builder = tauri::Builder::default();
    if !demo {
        // Must be the first plugin. A second launch shows the first one's panel.
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if args.iter().any(|a| a == "--quit") {
                quit(app.clone());
                return;
            }
            let anchor = app.tray_by_id("splitwire").and_then(|t| t.rect().ok().flatten()).map(|r| place::Anchor::from_rect(&r));
            show_panel(app, anchor);
        }));
    }

    let app = builder
        .manage(shell)
        .invoke_handler(tauri::generate_handler![
            get_state, send, open_settings, show_log, get_warp, open_help, open_release, open_warp_app, quit, hide_panel, resize_panel,
            window_ready, snap
        ])
        .setup(move |app| {
            if quit_only {
                // --quit with no Splitwire running: nothing to do.
                std::process::exit(0);
            }
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let handle = app.handle().clone();
            let shell = handle.state::<Shell>();

            match &opts.demo {
                Some(name) => {
                    let d = demo::Demo::start(name, opts.demo_settings, on_change(handle.clone()));
                    let _ = shell.backend.set(Backend::Demo(d));
                }
                None => {
                    splitwire_core::log::init();
                    splitwire_core::log!("---- Splitwire started{}", if opts.autostart { " at login" } else { "" });
                    let ciadpi = std::env::current_exe()
                        .ok()
                        .and_then(|p| p.parent().map(|d| d.join("ciadpi.exe")))
                        .unwrap_or_else(|| PathBuf::from("ciadpi.exe"));
                    let c = Controller::start(ciadpi, on_change(handle.clone()));
                    let _ = shell.backend.set(Backend::Real(Mutex::new(c)));
                }
            }

            let parts = build_tray(&handle)?;
            let _ = shell.tray.set(parts);
            create_panel(&handle, &shell)?;
            if let Some(b) = shell.backend.get() { apply_state(&handle, &b.state()); }

            if demo {
                // Settings first: opening it hides the panel.
                if opts.demo_settings || opts.screenshot.is_some() { open_settings_window(&handle); }
                if !opts.demo_settings || opts.screenshot.is_some() { show_panel(&handle, None); }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Splitwire");

    app.run(|app, event| match event {
        // The last window closed (Settings, say): a tray app keeps running.
        RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
        RunEvent::Exit => shutdown_once(app),
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every shape the UI sends (`send(cmd, arg)` in ui/common.js) maps to a controller command.
    #[test]
    fn ui_commands_parse() {
        let cases = [
            r#"{"cmd":"set_on","arg":true}"#, r#"{"cmd":"set_on","arg":false}"#, r#"{"cmd":"toggle"}"#,
            r#"{"cmd":"check_now"}"#, r#"{"cmd":"save_flags","arg":"--split 1"}"#,
            r#"{"cmd":"save_sites","arg":"a.com\nb.com"}"#, r#"{"cmd":"save_routed","arg":"a.com"}"#,
            r#"{"cmd":"set_only_routed","arg":true}"#, r#"{"cmd":"warp_connect"}"#, r#"{"cmd":"warp_disconnect"}"#,
            r#"{"cmd":"warp_find"}"#, r#"{"cmd":"set_login","arg":false}"#, r#"{"cmd":"warp_stop"}"#,
            r#"{"cmd":"open_installer"}"#, r#"{"cmd":"dismiss_notice"}"#,
        ];
        for c in cases {
            let ui: UiCommand = serde_json::from_str(c).unwrap_or_else(|e| panic!("{c}: {e}"));
            let _: Command = ui.into();
        }
        assert!(matches!(Command::from(serde_json::from_str::<UiCommand>(r#"{"cmd":"set_on","arg":false}"#).unwrap()), Command::SetOn(false)));
        assert!(serde_json::from_str::<UiCommand>(r#"{"cmd":"nope"}"#).is_err());
    }

    /// WARP first, then the bypass; the site count goes with the path it was checked on.
    #[test]
    fn tray_warp_first() {
        let mut s = demo::sample_for_test("on-mixed");
        assert_eq!(tray_look(&s), ("partial", "Splitwire: WARP is off; bypass is on, 3 of 6 test sites open".to_string()));
        assert_eq!(warp_menu(&s), ("Turn WARP on", true));

        let s2 = demo::sample_for_test("warp-on");
        assert_eq!(tray_look(&s2), ("on", "Splitwire: WARP is on, 6 of 6 test sites open; bypass is off".to_string()));
        assert_eq!(warp_menu(&s2), ("Turn WARP off", true));
        assert!(matches!(warp_menu_command(&s2), Some(Command::WarpDisconnect)));

        let s3 = demo::sample_for_test("both-on");
        assert_eq!(tray_look(&s3).0, "on");

        let s4 = demo::sample_for_test("warp-trying");
        assert_eq!(tray_look(&s4), ("working", "Splitwire: WARP connecting (address 3 of 16); bypass is on, 3 of 6 test sites open".to_string()));
        assert_eq!(warp_menu(&s4), ("Stop connecting", true), "the only way to give up besides the panel's Stop");
        assert!(matches!(warp_menu_command(&s4), Some(Command::WarpStop)));

        let s5 = demo::sample_for_test("warp-missing");
        assert_eq!(tray_look(&s5), ("partial", "Splitwire: bypass is on, 3 of 6 test sites open".to_string()));
        assert_eq!(warp_menu(&s5), ("Get Cloudflare WARP…", true));

        let setup = demo::sample_for_test("warp-setup");
        assert_eq!(tray_look(&setup).1, "Splitwire: finishing WARP's setup; bypass is off");
        assert_eq!(warp_menu(&setup), ("Finishing WARP's setup…", false), "nothing to stop while WARP's setup changes");
        assert!(warp_menu_command(&setup).is_none());

        let hotspot = demo::sample_for_test("hotspot");
        assert_eq!(tray_look(&hotspot).1, "Splitwire: WARP needs a one-time setup on a hotspot; bypass is off");
        assert_eq!(warp_menu(&hotspot), ("Turn WARP on", true));

        // WARP's own setup comes before the hotspot step, as in the panel.
        for name in ["hotspot-not-set-up", "not-set-up", "setup-status"] {
            let not_set_up = demo::sample_for_test(name);
            assert_eq!(tray_look(&not_set_up).1, "Splitwire: finish WARP's setup first; bypass is off", "{name}");
        }

        let on_anyway = demo::sample_for_test("hotspot-connected");
        assert_eq!(tray_look(&on_anyway).1, "Splitwire: WARP is on, 6 of 6 test sites open; bypass is off", "the card replaces off, not on");
        assert_eq!(warp_menu(&on_anyway), ("Turn WARP off", true));

        let partly = demo::sample_for_test("warp-partly");
        assert_eq!(tray_look(&partly), ("partial", "Splitwire: WARP is on, but only partly; bypass is off".to_string()));

        let stopping = demo::sample_for_test("stopping");
        assert_eq!(warp_menu(&stopping), ("Stopping…", false));
        assert!(!warp_on(&stopping));

        let gone = demo::sample_for_test("not-responding");
        assert_eq!(tray_look(&gone).1, "Splitwire: WARP isn't responding; bypass is off");
        assert_eq!(warp_menu(&gone), ("Turn WARP on", false));

        s.phase = Phase::Off;
        s.results.clear();
        s.check_path = None;
        assert_eq!(tray_look(&s), ("off", "Splitwire: WARP is off; bypass is off".to_string()));
    }
}
