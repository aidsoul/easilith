mod alt_tab;
mod app_profiles;
mod chord_hud;
mod clipboard_history;
mod config;
mod cursor_guard;
mod diag_log;
mod hooks;
mod hotkeys;
mod icon;
mod image_viewer;
mod ipc;
mod launcher;
mod modules;
mod monitors;
mod process_killer;
mod screenshots;
mod secondary_taskbar;
mod settings_ui;
mod shortcuts;
mod storage;
mod tray;
mod ui_common;
mod updater;
mod window_filter;
mod window_memory;
mod window_ops;
mod window_snap;

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};
use hooks::{
    HookEvent, WM_APP_CAPTURED_HOTKEY, WM_APP_CAPTURED_TRIGGER, WM_APP_CHORD_HUD_HIDE,
    WM_APP_CHORD_HUD_SHOW, WM_APP_DAEMON_QUIT, WM_APP_IMAGE_EDITOR_OPEN, WM_APP_LAUNCHER_TOGGLE,
    WM_APP_OPEN_TRAY_MENU, WM_APP_SCREENSHOTS_CHANGED, WM_APP_SNAP_OPEN_MENU,
    WM_APP_SYNC_FOCUS_PROXY,
};
use ipc::{IpcRequest, IpcResponse, IpcServer, SecuredMutexGuard, WM_APP_IPC_DISPATCH};
use modules::ModuleRegistry;
use secondary_taskbar::WM_APP_SECONDARY_TASKBAR_TOPOLOGY;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    Arc, RwLock,
};
use std::thread;
use std::time::{Duration, Instant};
use tray::{WM_APP_OPEN_HISTORY, WM_APP_OPEN_SETTINGS, WM_APP_OPEN_UPDATES};
use windows::core::{w, Error, HRESULT};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowThreadProcessId, IsWindow,
    KillTimer, PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetTimer,
    TranslateMessage, MSG, SM_CXICON, SM_CXSMICON, WM_HOTKEY, WM_TIMER, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

/// Bounded capacity prevents unbounded heap growth if high-polling-rate mouse events spike.
const HOOK_CHANNEL_CAPACITY: usize = 64;
const TIMER_RETRY_TRAY: usize = 1;
const TIMER_POST_SHELL_HOOK_REFRESH: usize = 2;
const TIMER_TOPOLOGY_SETTLE: usize = 3;
const TIMER_CHORD_TIMEOUT: usize = 4;
const TIMER_UPDATE_INITIAL_CHECK: usize = 5;
const TIMER_UPDATE_HOURLY_CHECK: usize = 6;
const TRAY_RETRY_FAST_MS: u32 = 1_000;
const TRAY_RETRY_SLOW_MS: u32 = 3_000;
const TRAY_RETRY_SLOWDOWN_AFTER: u32 = 15;
const POST_SHELL_HOOK_SETTLE_MS: u32 = 4_000;
const UPDATE_INITIAL_DELAY_MS: u32 = 20_000;
const UPDATE_HOURLY_TICK_MS: u32 = 3_600_000;
const BROADCAST_HOOK_SETTLE_MS: u32 = 1_000;
const DISPLAY_TOPOLOGY_SETTLE_MS: u32 = 1_200;
const POWER_RESUME_SETTLE_MS: u32 = 2_200;
const HOOK_RETRY_BACKOFF_MS: u32 = 3_000;
const MAX_HOOK_REFRESH_RETRIES: u32 = 5;
const EARLY_BOOT_UPTIME_THRESHOLD_MS: u64 = 120_000;
const HOOK_RECOVERY_COOLDOWN: Duration = Duration::from_millis(800);

// System broadcast messages delivered to hidden top-level windows (not HWND_MESSAGE).
const WM_QUERYENDSESSION_MSG: u32 = 0x0011;
const WM_ENDSESSION_MSG: u32 = 0x0016;
const WM_DISPLAYCHANGE_MSG: u32 = 0x007E;
const WM_POWERBROADCAST_MSG: u32 = 0x0218;
const PBT_APMRESUMECRITICAL_PARAM: usize = 0x0006;
const PBT_APMRESUMESUSPEND_PARAM: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC_PARAM: usize = 0x0012;

// Internal messages posted from `daemon_msg_wnd_proc` to the main `GetMessageW` loop.
const WM_APP_TASKBAR_CREATED: u32 = 0x8011;
const WM_APP_DISPLAY_CHANGE: u32 = 0x8012;
const WM_APP_POWER_RESUME: u32 = 0x8013;
pub(crate) const WM_APP_RELOAD_CONFIG: u32 = 0x8014;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount64() -> u64;
}

static DAEMON_MSG_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static END_SESSION_PENDING: AtomicBool = AtomicBool::new(false);

enum LaunchMode {
    Daemon {
        autostart: bool,
        post_update: bool,
        open_settings_system: bool,
    },
    Settings {
        open_system: bool,
    },
    History,
    ImageViewer(Option<std::path::PathBuf>),
    Shot(screenshots::ShotCommand),
    KillPicker,
    Toast(ui_common::toast::ToastSpec),
    ApplyUpdate(Result<updater::ApplyUpdateArgs, String>),
    InvalidArgs,
}

fn is_known_cli_flag(s: &str) -> bool {
    s.eq_ignore_ascii_case("--log")
        || s.eq_ignore_ascii_case("--autostart")
        || s.eq_ignore_ascii_case("--post-update")
        || s.eq_ignore_ascii_case("--post-update-settings")
        || s.eq_ignore_ascii_case("--settings")
        || s.eq_ignore_ascii_case("--system")
        || s.eq_ignore_ascii_case("--history")
        || s.eq_ignore_ascii_case("--shot-region")
        || s.eq_ignore_ascii_case("--shot-screen")
        || s.eq_ignore_ascii_case("--shot-window")
        || s.eq_ignore_ascii_case("--shot-pin")
        || s.eq_ignore_ascii_case("--shot-ocr")
        || s.eq_ignore_ascii_case("--shot-qr")
        || s.eq_ignore_ascii_case("--shot-scroll")
        || s.eq_ignore_ascii_case("--color-picker")
        || s.eq_ignore_ascii_case("--editor")
        || s.eq_ignore_ascii_case("--shot-editor")
        || s.eq_ignore_ascii_case("--viewer")
        || s.eq_ignore_ascii_case("--shot-viewer")
        || s.eq_ignore_ascii_case("--kill-pick")
        || s.eq_ignore_ascii_case("--toast")
        || s.eq_ignore_ascii_case("--apply-update")
        || s.eq_ignore_ascii_case("--wait-pid")
        || s.eq_ignore_ascii_case("--staged")
        || s.eq_ignore_ascii_case("--target")
        || s.eq_ignore_ascii_case("--sha256")
        || s.eq_ignore_ascii_case("--relaunch-settings")
        || s.eq_ignore_ascii_case("--de-elevate")
        || s == "--"
}

fn parse_launch_mode() -> LaunchMode {
    let mut autostart = false;
    let mut post_update = false;
    let mut post_update_settings = false;
    let mut settings_open_system = false;
    let mut log_enabled = false;
    let mut mode: Option<LaunchMode> = None;
    let mut after_double_dash = false;
    let mut args = std::env::args_os().skip(1).peekable();

    let take_optional_path =
        |args: &mut std::iter::Peekable<std::iter::Skip<std::env::ArgsOs>>| -> Option<std::path::PathBuf> {
            if args.peek().and_then(|v| v.to_str()) == Some("--") {
                args.next();
                return args
                    .next()
                    .filter(|v| !v.is_empty())
                    .map(std::path::PathBuf::from);
            }
            let next_is_flag = args
                .peek()
                .and_then(|v| v.to_str())
                .is_some_and(is_known_cli_flag);
            if next_is_flag {
                return None;
            }
            args.next()
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from)
        };

    while let Some(arg) = args.next() {
        if !after_double_dash {
            if let Some(s) = arg.to_str() {
                if s == "--" {
                    after_double_dash = true;
                    continue;
                }
                if s.eq_ignore_ascii_case("--log") {
                    log_enabled = true;
                    continue;
                }
                if s.eq_ignore_ascii_case("--autostart") {
                    autostart = true;
                    continue;
                }
                if s.eq_ignore_ascii_case("--post-update") {
                    post_update = true;
                    continue;
                }
                if s.eq_ignore_ascii_case("--post-update-settings") {
                    post_update = true;
                    post_update_settings = true;
                    continue;
                }
                if s.eq_ignore_ascii_case("--system") {
                    settings_open_system = true;
                    if let Some(LaunchMode::Settings { open_system }) = mode.as_mut() {
                        *open_system = true;
                    }
                    continue;
                }
                if mode.is_none() {
                    if s.eq_ignore_ascii_case("--settings") {
                        mode = Some(LaunchMode::Settings {
                            open_system: settings_open_system,
                        });
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--apply-update") {
                        mode = Some(LaunchMode::ApplyUpdate(
                            updater::parse_apply_update_cli(&mut args).ok_or_else(|| {
                                "Переданы некорректные параметры запуска установщика обновления."
                                    .to_string()
                            }),
                        ));
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--history") {
                        mode = Some(LaunchMode::History);
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--shot-region") {
                        mode = Some(LaunchMode::Shot(screenshots::ShotCommand::CaptureRegion));
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--shot-screen") {
                        mode = Some(LaunchMode::Shot(screenshots::ShotCommand::CaptureScreen));
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--shot-window") {
                        let fg_hwnd = if args
                            .peek()
                            .and_then(|v| v.to_str())
                            .and_then(|t| t.parse::<isize>().ok())
                            .is_some()
                        {
                            args.next()
                                .and_then(|v| v.to_str()?.parse::<isize>().ok())
                                .unwrap_or(0)
                        } else {
                            0
                        };
                        mode = Some(LaunchMode::Shot(
                            screenshots::ShotCommand::CaptureActiveWindow { fg_hwnd },
                        ));
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--shot-pin") {
                        let path = take_optional_path(&mut args);
                        mode = Some(LaunchMode::Shot(match path {
                            Some(path) => screenshots::ShotCommand::PinFile { path },
                            None => screenshots::ShotCommand::CapturePin,
                        }));
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--shot-ocr") {
                        mode = Some(LaunchMode::Shot(screenshots::ShotCommand::CaptureOcr));
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--shot-qr") {
                        mode = Some(LaunchMode::Shot(screenshots::ShotCommand::CaptureQr));
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--shot-scroll") {
                        mode = Some(LaunchMode::Shot(screenshots::ShotCommand::CaptureScrolling));
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--color-picker") {
                        mode = Some(LaunchMode::Shot(screenshots::ShotCommand::ColorPicker));
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--editor") {
                        let path = take_optional_path(&mut args);
                        mode = Some(LaunchMode::Shot(screenshots::ShotCommand::OpenEditor {
                            path,
                            force_open: true,
                        }));
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--shot-editor") {
                        if let Some(path) = take_optional_path(&mut args) {
                            mode = Some(LaunchMode::Shot(screenshots::ShotCommand::OpenEditor {
                                path: Some(path),
                                force_open: false,
                            }));
                        } else {
                            mode = Some(LaunchMode::InvalidArgs);
                        }
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--viewer") {
                        let path = take_optional_path(&mut args);
                        mode = Some(LaunchMode::ImageViewer(path));
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--shot-viewer") {
                        if let Some(path) = take_optional_path(&mut args) {
                            mode = Some(LaunchMode::ImageViewer(Some(path)));
                        } else {
                            mode = Some(LaunchMode::InvalidArgs);
                        }
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--kill-pick") {
                        mode = Some(LaunchMode::KillPicker);
                        continue;
                    }
                    if s.eq_ignore_ascii_case("--toast") {
                        let severity = args
                            .next()
                            .and_then(|v| {
                                v.to_str().map(ui_common::toast::ToastSeverity::from_arg)
                            })
                            .unwrap_or(ui_common::toast::ToastSeverity::Info);
                        let duration_ms = args
                            .next()
                            .and_then(|v| v.to_str()?.parse::<u32>().ok())
                            .unwrap_or(4000)
                            .clamp(2000, 12_000);
                        let action = args
                            .next()
                            .and_then(|v| v.to_str().map(ui_common::toast::ToastAction::from_arg))
                            .unwrap_or(ui_common::toast::ToastAction::None);
                        let title = args
                            .next()
                            .map(|v| v.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let message = args
                            .next()
                            .map(|v| v.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        mode = Some(LaunchMode::Toast(ui_common::toast::ToastSpec {
                            title,
                            message,
                            severity,
                            duration_ms,
                            action,
                            click_url: None,
                        }));
                        continue;
                    }
                }
                if is_known_cli_flag(s) {
                    continue;
                }
            }
        }
        // Positional file path (e.g. Windows Explorer "Open with", Default Apps, or drag-onto-exe),
        // including valid filenames that begin with '-'.
        if mode.is_none() && !arg.is_empty() {
            mode = Some(LaunchMode::ImageViewer(Some(std::path::PathBuf::from(arg))));
        }
    }
    if log_enabled {
        diag_log::enable_file_logging();
    }
    mode.unwrap_or(LaunchMode::Daemon {
        autostart,
        post_update,
        open_settings_system: post_update_settings,
    })
}

fn is_early_boot_session() -> bool {
    #[cfg(windows)]
    // SAFETY: GetTickCount64 is an infallible kernel uptime query.
    unsafe {
        GetTickCount64() < EARLY_BOOT_UPTIME_THRESHOLD_MS
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Hidden top-level (`WS_POPUP`, `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`) daemon control window
/// created on the main thread before any worker, IPC, or hook threads start.
/// Using a hidden top-level window instead of `HWND_MESSAGE` ensures Windows delivers system
/// broadcasts (`TaskbarCreated`, `WM_DISPLAYCHANGE`, `WM_POWERBROADCAST`, `WM_QUERYENDSESSION`,
/// `WM_ENDSESSION`) directly to the daemon regardless of which optional modules are enabled.
struct DaemonControlWindow(HWND);

impl DaemonControlWindow {
    fn new() -> windows::core::Result<Self> {
        unsafe {
            let hmod = GetModuleHandleW(None)?;
            let hinstance = HINSTANCE(hmod.0);
            let class_name = w!("EasilithDaemonMsgWindow");

            if !DAEMON_MSG_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
                let big_icon = ui_common::load_shared_app_hicon(
                    hinstance,
                    GetSystemMetrics(SM_CXICON).max(32),
                );
                let small_icon = ui_common::load_shared_app_hicon(
                    hinstance,
                    GetSystemMetrics(SM_CXSMICON).max(16),
                );
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(daemon_msg_wnd_proc),
                    hInstance: hinstance,
                    hIcon: big_icon,
                    hIconSm: small_icon,
                    lpszClassName: class_name,
                    ..Default::default()
                };
                let _ = RegisterClassExW(&wc);
            }

            let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
            TASKBAR_CREATED_MSG.store(taskbar_created, Ordering::Release);

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class_name,
                w!("EasilithDaemonMsgWindow"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                HWND::default(),
                None,
                hinstance,
                None,
            )?;

            Ok(Self(hwnd))
        }
    }

    #[inline]
    fn hwnd(&self) -> HWND {
        self.0
    }
}

impl Drop for DaemonControlWindow {
    fn drop(&mut self) {
        unsafe {
            if !self.0.0.is_null() && IsWindow(self.0).as_bool() {
                let _ = DestroyWindow(self.0);
            }
        }
    }
}

struct DaemonRuntime {
    daemon_hwnd: HWND,
    tray: RefCell<Option<tray::TrayController>>,
    ipc_server: RefCell<Option<IpcServer>>,
    modules: RefCell<Option<ModuleRegistry>>,
    updater: updater::UpdateManager,
    worker_handle: RefCell<Option<thread::JoinHandle<()>>>,
    running: Arc<AtomicBool>,
    hook_tx: Sender<HookEvent>,
    shutdown_started: Cell<bool>,
}

impl DaemonRuntime {
    /// Idempotent synchronous shutdown used both on normal exit and inside `WM_ENDSESSION`
    /// so Windows never terminates the daemon before hidden/rolled/borderless windows are
    /// restored and SQLite WAL checkpoints (`windows.db`, `launcher.db`) complete.
    fn shutdown_all(&self) {
        if !self.shutdown_started.replace(true) {
            // SAFETY: Runs on the daemon main UI thread that owns `daemon_hwnd` and popup HWNDs.
            unsafe {
                let _ = KillTimer(self.daemon_hwnd, TIMER_RETRY_TRAY);
                let _ = KillTimer(self.daemon_hwnd, TIMER_POST_SHELL_HOOK_REFRESH);
                let _ = KillTimer(self.daemon_hwnd, TIMER_TOPOLOGY_SETTLE);
                let _ = KillTimer(self.daemon_hwnd, TIMER_CHORD_TIMEOUT);
                let _ = KillTimer(self.daemon_hwnd, TIMER_UPDATE_INITIAL_CHECK);
                let _ = KillTimer(self.daemon_hwnd, TIMER_UPDATE_HOURLY_CHECK);
            }
            chord_hud::hide();
            hooks::disarm_chord();
            tray::close_open_windows();
            window_snap::close_open_menu();
            ui_common::toast::close_active_toast();
            screenshots::shutdown_active_capture();
            screenshots::close_editor_windows_async();
            image_viewer::close_active_windows_async();
        }
        // Extract each owned controller into a local BEFORE dropping/joining so no `RefMut`
        // borrow is ever held across `DestroyWindow` or blocking thread joins.
        let tray = self.tray.try_borrow_mut().ok().and_then(|mut g| g.take());
        drop(tray);
        let ipc_server = self
            .ipc_server
            .try_borrow_mut()
            .ok()
            .and_then(|mut g| g.take());
        drop(ipc_server);
        self.running.store(false, Ordering::SeqCst);
        // Wake the worker if blocked in `rx.recv()` so it runs full window restoration and exits.
        let worker_handle = self
            .worker_handle
            .try_borrow_mut()
            .ok()
            .and_then(|mut g| g.take());
        if let Some(handle) = worker_handle {
            let _ = self
                .hook_tx
                .send_timeout(HookEvent::QuitRequested, Duration::from_millis(200));
            let _ = handle.join();
        }
        // Dropping `ModuleRegistry` unloads active modules, restores secondary taskbar alpha,
        // and joins SQLite workers (flushing pending writes + `PRAGMA wal_checkpoint(TRUNCATE)`).
        let modules = self
            .modules
            .try_borrow_mut()
            .ok()
            .and_then(|mut g| g.take());
        drop(modules);
    }
}

thread_local! {
    static DAEMON_RUNTIME: RefCell<Option<DaemonRuntime>> = const { RefCell::new(None) };
}

unsafe extern "system" fn daemon_msg_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_created = TASKBAR_CREATED_MSG.load(Ordering::Acquire);
    if taskbar_created != 0 && msg == taskbar_created {
        let _ = PostMessageW(hwnd, WM_APP_TASKBAR_CREATED, WPARAM(0), LPARAM(0));
        return LRESULT(0);
    }

    match msg {
        WM_DISPLAYCHANGE_MSG => {
            let _ = PostMessageW(hwnd, WM_APP_DISPLAY_CHANGE, wparam, lparam);
            return LRESULT(0);
        }
        WM_POWERBROADCAST_MSG => {
            if matches!(
                wparam.0,
                PBT_APMRESUMECRITICAL_PARAM
                    | PBT_APMRESUMESUSPEND_PARAM
                    | PBT_APMRESUMEAUTOMATIC_PARAM
            ) {
                let _ = PostMessageW(hwnd, WM_APP_POWER_RESUME, wparam, lparam);
            }
            return LRESULT(1);
        }
        WM_QUERYENDSESSION_MSG => {
            return LRESULT(1);
        }
        WM_ENDSESSION_MSG => {
            if wparam.0 != 0 {
                END_SESSION_PENDING.store(true, Ordering::SeqCst);
                DAEMON_RUNTIME.with(|cell| {
                    if let Ok(slot) = cell.try_borrow() {
                        if let Some(rt) = slot.as_ref() {
                            rt.shutdown_all();
                        }
                    }
                });
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[no_mangle]
pub extern "C" fn easilith_run_app() -> i32 {
    match run_main_app() {
        Ok(()) => 0,
        Err(err) => {
            diag_log::log_error("core", format!("easilith_run_app failed: {err}"));
            1
        }
    }
}

#[no_mangle]
pub extern "C" fn easilith_run_editor() -> i32 {
    match run_editor_bin() {
        Ok(()) => 0,
        Err(err) => {
            diag_log::log_error("editor", format!("easilith_run_editor failed: {err}"));
            1
        }
    }
}

#[no_mangle]
pub extern "C" fn easilith_run_viewer() -> i32 {
    match run_viewer_bin() {
        Ok(()) => 0,
        Err(err) => {
            diag_log::log_error("viewer", format!("easilith_run_viewer failed: {err}"));
            1
        }
    }
}

fn parse_tool_path_cli(primary_flag: &str, alt_flag: &str) -> (Option<std::path::PathBuf>, bool, bool) {
    let mut path: Option<std::path::PathBuf> = None;
    let mut used_alt_flag = false;
    let mut after_double_dash = false;
    for arg in std::env::args_os().skip(1) {
        if !after_double_dash {
            if let Some(s) = arg.to_str() {
                if s == "--" {
                    after_double_dash = true;
                    continue;
                }
                if s.eq_ignore_ascii_case("--log") {
                    diag_log::enable_file_logging();
                    continue;
                }
                if s.eq_ignore_ascii_case(primary_flag) {
                    continue;
                }
                if s.eq_ignore_ascii_case(alt_flag) {
                    used_alt_flag = true;
                    continue;
                }
                if is_known_cli_flag(s) {
                    continue;
                }
            }
        }
        if path.is_none() && !arg.is_empty() {
            path = Some(std::path::PathBuf::from(arg));
        }
    }
    (path, used_alt_flag, after_double_dash)
}

fn run_editor_bin() -> windows::core::Result<()> {
    // SAFETY: Must be called before any HWND creation or monitor queries.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    ui_common::set_current_process_app_user_model_id("Easilith.Editor");
    ui_common::enable_dark_menus_for_process();
    let (path, used_shot_flag, _) = parse_tool_path_cli("--editor", "--shot-editor");
    if used_shot_flag && path.is_none() {
        diag_log::log_warn("cli", "Missing required path argument for --shot-editor");
        return Ok(());
    }
    screenshots::run_shot_process(screenshots::ShotCommand::OpenEditor {
        path,
        force_open: !used_shot_flag,
    })
}

fn run_viewer_bin() -> windows::core::Result<()> {
    // SAFETY: Must be called before any HWND creation or monitor queries.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    ui_common::set_current_process_app_user_model_id("Easilith.Viewer");
    ui_common::enable_dark_menus_for_process();
    let (path, used_shot_flag, _) = parse_tool_path_cli("--viewer", "--shot-viewer");
    if used_shot_flag && path.is_none() {
        diag_log::log_warn("cli", "Missing required path argument for --shot-viewer");
        return Ok(());
    }
    match path {
        Some(p) => image_viewer::run_viewer_process(p),
        None => image_viewer::run_viewer_picker_process(),
    }
}

fn run_main_app() -> windows::core::Result<()> {
    // SAFETY: Must be called before any HWND creation or monitor queries in all launch modes
    // so Windows does not virtualize DPI coordinates across heterogeneous monitors.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Multi-process architecture:
    // - `easilith.exe`: Ultra-lightweight pure Win32 background daemon + ephemeral UI modes
    //   (`--settings`, `--history`, `--shot-*`, `--color-picker`, `--kill-pick`, `--toast`).
    // - `easilith-editor.exe`: Dedicated live Image Editor process (its own PE icon & identity).
    // - `easilith-viewer.exe`: Dedicated live Image Viewer process (its own PE icon & identity).
    let (autostart_launch, post_update_launch, post_update_open_settings) = match parse_launch_mode() {
        LaunchMode::Settings { open_system } => {
            ui_common::set_current_process_app_user_model_id("Easilith.App");
            ui_common::enable_dark_menus_for_process();
            return settings_ui::run_settings_process_with_options(open_system);
        }
        LaunchMode::History => {
            ui_common::set_current_process_app_user_model_id("Easilith.App");
            ui_common::enable_dark_menus_for_process();
            return settings_ui::run_history_process();
        }
        LaunchMode::ImageViewer(Some(path)) => {
            if image_viewer::try_spawn_viewer_sibling(Some(&path)) {
                return Ok(());
            }
            ui_common::set_current_process_app_user_model_id("Easilith.Viewer");
            ui_common::enable_dark_menus_for_process();
            return image_viewer::run_viewer_process(path);
        }
        LaunchMode::ImageViewer(None) => {
            if image_viewer::try_spawn_viewer_sibling(None) {
                return Ok(());
            }
            ui_common::set_current_process_app_user_model_id("Easilith.Viewer");
            ui_common::enable_dark_menus_for_process();
            return image_viewer::run_viewer_picker_process();
        }
        LaunchMode::Shot(cmd) => {
            if let screenshots::ShotCommand::OpenEditor { ref path, force_open } = cmd {
                if screenshots::try_spawn_editor_sibling(path.as_deref(), force_open) {
                    return Ok(());
                }
            }
            let app_id = if matches!(cmd, screenshots::ShotCommand::OpenEditor { .. }) {
                "Easilith.Editor"
            } else {
                "Easilith.App"
            };
            ui_common::set_current_process_app_user_model_id(app_id);
            ui_common::enable_dark_menus_for_process();
            return screenshots::run_shot_process(cmd);
        }
        LaunchMode::KillPicker => {
            ui_common::set_current_process_app_user_model_id("Easilith.App");
            return process_killer::run_click_picker_process();
        }
        LaunchMode::Toast(spec) => {
            ui_common::set_current_process_app_user_model_id("Easilith.App");
            ui_common::toast::run_toast_blocking(spec);
            return Ok(());
        }
        LaunchMode::ApplyUpdate(Ok(args)) => {
            ui_common::set_current_process_app_user_model_id("Easilith.App");
            ui_common::enable_dark_menus_for_process();
            return updater::run_apply_update_process(args);
        }
        LaunchMode::ApplyUpdate(Err(err)) => {
            ui_common::set_current_process_app_user_model_id("Easilith.App");
            ui_common::enable_dark_menus_for_process();
            updater::report_apply_update_error(&err);
            return Ok(());
        }
        LaunchMode::InvalidArgs => {
            diag_log::log_warn("cli", "Missing required path argument for viewer/editor mode");
            return Ok(());
        }
        LaunchMode::Daemon {
            autostart,
            post_update,
            open_settings_system,
        } => (autostart, post_update, open_settings_system),
    };
    ui_common::set_current_process_app_user_model_id("Easilith.App");
    let launched_at_logon = autostart_launch || is_early_boot_session();

    let instance_guard = if post_update_launch {
        let mut guard = None;
        for attempt in 0..30 {
            if let Some(g) = SecuredMutexGuard::acquire("Local\\EasilithSingleInstanceMutex") {
                guard = Some(g);
                break;
            }
            if attempt < 29 {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        guard
    } else {
        SecuredMutexGuard::acquire("Local\\EasilithSingleInstanceMutex")
    };
    let Some(_instance_guard) = instance_guard else {
        return Ok(());
    };

    updater::cleanup_stale_update_artifacts();

    let (initial_cfg, config_warning) =
        config::AppConfig::load_or_default_with_warning("config.toml");
    let shared_cfg = Arc::new(RwLock::new(initial_cfg));

    // Create the hidden top-level control window on the main thread first so the thread message
    // queue exists before any worker/IPC/hook threads post control messages and so system
    // broadcasts (`TaskbarCreated`, `WM_DISPLAYCHANGE`, `WM_POWERBROADCAST`, `WM_ENDSESSION`) work.
    let control_window = DaemonControlWindow::new()?;
    let daemon_hwnd = control_window.hwnd();
    let daemon_hwnd_raw = daemon_hwnd.0 as isize;
    screenshots::set_daemon_notify_hwnd(daemon_hwnd_raw);

    let (hook_tx, hook_rx) = bounded::<HookEvent>(HOOK_CHANNEL_CAPACITY);
    let running = Arc::new(AtomicBool::new(true));
    let free_cursor_active = Arc::new(AtomicBool::new(false));
    let hidden_window_count = Arc::new(AtomicUsize::new(0));
    let hidden_windows = Arc::new(RwLock::new(Vec::<window_ops::HiddenWindowInfo>::new()));
    let borderless_windows = Arc::new(RwLock::new(HashSet::<isize>::new()));
    let compact_borderless_windows = Arc::new(RwLock::new(HashSet::<isize>::new()));
    let rolled_windows = Arc::new(RwLock::new(HashSet::<isize>::new()));

    // Load per-exe app profiles from SQLite (v3+) before starting WinEvent subscriptions.
    app_profiles::init_from_disk();

    // Start only currently enabled modules; disabled modules remain physically unloaded.
    let modules = ModuleRegistry::start(
        hook_tx.clone(),
        daemon_hwnd,
        Arc::clone(&shared_cfg),
    )?;
    let worker_guard = modules.cursor_guard();

    let worker_running = Arc::clone(&running);
    let worker_free_cursor = Arc::clone(&free_cursor_active);
    let worker_hidden_count = Arc::clone(&hidden_window_count);
    let worker_hidden_windows = Arc::clone(&hidden_windows);
    let worker_borderless = Arc::clone(&borderless_windows);
    let worker_compact_borderless = Arc::clone(&compact_borderless_windows);
    let worker_rolled = Arc::clone(&rolled_windows);
    let worker_cfg = Arc::clone(&shared_cfg);

    let worker_handle = thread::Builder::new()
        .name("easilith-worker".into())
        .spawn(move || {
            run_worker_loop(
                hook_rx,
                worker_running,
                worker_free_cursor,
                worker_hidden_count,
                worker_hidden_windows,
                worker_borderless,
                worker_compact_borderless,
                worker_rolled,
                worker_cfg,
                worker_guard,
                daemon_hwnd_raw,
            );
        })
        .map_err(|_| Error::new(HRESULT(0x8000_4005u32 as i32), "Failed to spawn worker thread"))?;

    let ipc_server = IpcServer::start(daemon_hwnd);

    if let Some(warning) = config_warning {
        diag_log::log_warn("config", format!("Config load warning: {}", warning));
        ui_common::toast::notify_background_toast(
            &ui_common::toast::toast_warning("Ошибка config.toml", warning)
                .with_action(ui_common::toast::ToastAction::OpenSettings)
                .with_duration_ms(8_000),
        );
    }

    // At Windows logon (`HKCU\...\Run` or Task Scheduler `<LogonTrigger>`), `explorer.exe` may
    // not have created `Shell_TrayWnd` yet. Never fail daemon startup if tray registration fails;
    // retry via a temporary timer until Explorer is ready, then stop the timer (0.0% idle CPU).
    let tray = if tray::is_shell_taskbar_ready() {
        tray::TrayController::new(daemon_hwnd).ok()
    } else {
        None
    };
    let tray_is_none = tray.is_none();
    let has_missing_initial_hooks = modules.has_missing_hooks(&shared_cfg);
    let mut tray_retry_attempts: u32 = 0;
    let mut hook_refresh_retries: u32 = 0;
    let mut last_hook_recovery: Option<Instant> = None;
    let mut pending_topology_restore = false;

    let updater = updater::UpdateManager::new(daemon_hwnd);

    END_SESSION_PENDING.store(false, Ordering::SeqCst);
    DAEMON_RUNTIME.with(|cell| {
        *cell.borrow_mut() = Some(DaemonRuntime {
            daemon_hwnd,
            tray: RefCell::new(tray),
            ipc_server: RefCell::new(Some(ipc_server)),
            modules: RefCell::new(Some(modules)),
            updater,
            worker_handle: RefCell::new(Some(worker_handle)),
            running: Arc::clone(&running),
            hook_tx: hook_tx.clone(),
            shutdown_started: Cell::new(false),
        });
    });

    unsafe {
        if tray_is_none {
            let _ = SetTimer(daemon_hwnd, TIMER_RETRY_TRAY, TRAY_RETRY_FAST_MS, None);
        } else if launched_at_logon || has_missing_initial_hooks {
            let _ = SetTimer(
                daemon_hwnd,
                TIMER_POST_SHELL_HOOK_REFRESH,
                POST_SHELL_HOOK_SETTLE_MS,
                None,
            );
        }
        let _ = SetTimer(
            daemon_hwnd,
            TIMER_UPDATE_INITIAL_CHECK,
            UPDATE_INITIAL_DELAY_MS,
            None,
        );
        let _ = SetTimer(
            daemon_hwnd,
            TIMER_UPDATE_HOURLY_CHECK,
            UPDATE_HOURLY_TICK_MS,
            None,
        );
    }

    if post_update_launch {
        ui_common::toast::notify_background_toast(
            &ui_common::toast::toast_success(
                "Easilith обновлён",
                format!("Версия v{}", env!("CARGO_PKG_VERSION")),
            )
            .with_action(ui_common::toast::ToastAction::OpenUpdates)
            .with_duration_ms(4_500),
        );
        if post_update_open_settings {
            tray::spawn_settings_process(true);
        }
    }

    // Trim startup initialization pages once all active modules are settled.
    ipc::trim_process_working_set();

    let mut msg = MSG::default();
    // SAFETY: Strict event-driven blocking GetMessageW loop (0.0% CPU while idle).
    unsafe {
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            if msg.hwnd == daemon_hwnd || msg.hwnd.0.is_null() {
                match msg.message {
                    WM_APP_OPEN_TRAY_MENU => {
                        let anchor_x = msg.wParam.0 as isize as i32;
                        let anchor_y = msg.lParam.0 as i32;
                        let avail_ver = DAEMON_RUNTIME.with(|cell| {
                            cell.borrow().as_ref().and_then(|rt| {
                                available_update_version_for_ui(&rt.updater, &shared_cfg)
                            })
                        });
                        tray::open_tray_menu(
                            anchor_x,
                            anchor_y,
                            daemon_hwnd,
                            &shared_cfg,
                            &free_cursor_active,
                            &borderless_windows,
                            &hidden_window_count,
                            &hidden_windows,
                            &hook_tx,
                            avail_ver.as_deref(),
                        );
                    }
                    WM_APP_OPEN_SETTINGS => {
                        let focused = DAEMON_RUNTIME.with(|cell| {
                            cell.borrow()
                                .as_ref()
                                .and_then(|rt| {
                                    rt.ipc_server.borrow().as_ref().map(|s| {
                                        s.is_client_connected() && s.send(IpcResponse::FocusWindow)
                                    })
                                })
                                .unwrap_or(false)
                        });
                        if !focused {
                            tray::spawn_settings_process(false);
                        }
                    }
                    WM_APP_OPEN_UPDATES => {
                        let focused = DAEMON_RUNTIME.with(|cell| {
                            cell.borrow()
                                .as_ref()
                                .and_then(|rt| {
                                    rt.ipc_server.borrow().as_ref().map(|s| {
                                        s.is_client_connected()
                                            && s.send(IpcResponse::FocusSystemTab)
                                    })
                                })
                                .unwrap_or(false)
                        });
                        if !focused {
                            tray::spawn_settings_process(true);
                        }
                    }
                    WM_APP_OPEN_HISTORY => {
                        screenshots::open_or_spawn_history();
                    }
                    WM_APP_IMAGE_EDITOR_OPEN => {
                        if let Ok(cfg) = shared_cfg.read().map(|c| c.clone()) {
                            if cfg.enable_image_editor_module {
                                screenshots::spawn_editor_standalone(&cfg);
                            }
                        }
                    }
                    WM_APP_IPC_DISPATCH => {
                        let requests = DAEMON_RUNTIME.with(|cell| {
                            cell.borrow()
                                .as_ref()
                                .and_then(|rt| {
                                    rt.ipc_server.borrow().as_ref().map(|s| s.drain_requests())
                                })
                                .unwrap_or_default()
                        });
                        if !requests.is_empty() {
                            handle_ipc_requests(
                                requests,
                                &shared_cfg,
                                &free_cursor_active,
                                &hidden_window_count,
                                &borderless_windows,
                                &hook_tx,
                            );
                        }
                        sync_tray_update_indicator(&shared_cfg);
                    }
                    updater::WM_APP_UPDATE_STATE => {
                        let pending_ts = DAEMON_RUNTIME.with(|cell| {
                            cell.borrow()
                                .as_ref()
                                .and_then(|rt| rt.updater.take_pending_check_timestamp())
                        });
                        if let Some(ts) = pending_ts {
                            let mut saved_cfg = None;
                            if let Ok(mut guard) = shared_cfg.write() {
                                guard.last_update_check_unix = ts;
                                saved_cfg = Some(guard.clone());
                            }
                            if let Some(cfg) = saved_cfg {
                                let _ = cfg.save("config.toml");
                            }
                        }
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow().as_ref() {
                                if let Some(ipc_server) = rt.ipc_server.borrow().as_ref() {
                                    if ipc_server.is_client_connected() {
                                        let _ = ipc_server.send(IpcResponse::UpdateStatus(
                                            rt.updater.snapshot(),
                                        ));
                                    }
                                }
                            }
                        });
                        sync_tray_update_indicator(&shared_cfg);
                        ipc::trim_process_working_set();
                    }
                    updater::WM_APP_UPDATE_APPLY_NOW => {
                        let ready = DAEMON_RUNTIME.with(|cell| {
                            cell.borrow()
                                .as_ref()
                                .and_then(|rt| rt.updater.take_ready_to_apply())
                        });
                        if let Some((staged_path, expected_sha256, relaunch_settings)) = ready {
                            let apply_res = ui_common::resolve_app_exe()
                                .map_err(|e| format!("Не удалось определить путь программы: {}", e))
                                .and_then(|target_exe| {
                                    updater::spawn_apply_update(
                                        &staged_path,
                                        &target_exe,
                                        &expected_sha256,
                                        std::process::id(),
                                        relaunch_settings,
                                    )
                                });
                            match apply_res {
                                Ok(()) => {
                                    let rt_opt =
                                        DAEMON_RUNTIME.with(|cell| cell.borrow_mut().take());
                                    if let Some(rt) = rt_opt {
                                        rt.shutdown_all();
                                    }
                                    PostQuitMessage(0);
                                    break;
                                }
                                Err(err) => {
                                    DAEMON_RUNTIME.with(|cell| {
                                        if let Some(rt) = cell.borrow().as_ref() {
                                            rt.updater.revert_apply_error(err);
                                        }
                                    });
                                }
                            }
                        }
                    }
                    WM_APP_CAPTURED_HOTKEY => {
                        let modifiers = (msg.wParam.0 & 0xFF) as u8;
                        let vk = (msg.lParam.0 & 0xFFFF) as u16;
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow().as_ref() {
                                if let Some(ipc_server) = rt.ipc_server.borrow().as_ref() {
                                    let _ = ipc_server
                                        .send(IpcResponse::InputCapturedHotkey { modifiers, vk });
                                }
                                if let Some(modules) = rt.modules.borrow_mut().as_mut() {
                                    modules.reconcile_hooks_only(&shared_cfg);
                                }
                            }
                        });
                    }
                    WM_APP_CAPTURED_TRIGGER => {
                        let packed = msg.wParam.0 as u32;
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow().as_ref() {
                                if let Some(ipc_server) = rt.ipc_server.borrow().as_ref() {
                                    let _ = ipc_server
                                        .send(IpcResponse::InputCapturedTrigger { packed });
                                }
                                if let Some(modules) = rt.modules.borrow_mut().as_mut() {
                                    modules.reconcile_hooks_only(&shared_cfg);
                                }
                            }
                        });
                    }
                    WM_APP_SYNC_FOCUS_PROXY => {
                        let active = msg.wParam.0 != 0;
                        let module_enabled = shared_cfg
                            .read()
                            .map(|c| c.enable_free_cursor_module)
                            .unwrap_or(true);
                        if active && module_enabled {
                            let existing_hwnd = DAEMON_RUNTIME.with(|cell| {
                                cell.borrow()
                                    .as_ref()
                                    .and_then(|rt| {
                                        rt.modules
                                            .borrow()
                                            .as_ref()
                                            .map(|m| m.focus_proxy_hwnd_raw())
                                    })
                                    .unwrap_or(0)
                            });
                            let target_hwnd = if existing_hwnd != 0 {
                                existing_hwnd
                            } else if let Ok(proxy) = cursor_guard::FocusProxyWindow::new() {
                                let hwnd_raw = proxy.hwnd_raw();
                                let replaced = DAEMON_RUNTIME.with(|cell| {
                                    cell.borrow()
                                        .as_ref()
                                        .and_then(|rt| {
                                            rt.modules
                                                .borrow_mut()
                                                .as_mut()
                                                .and_then(|m| m.install_focus_proxy(proxy))
                                        })
                                });
                                drop(replaced);
                                hwnd_raw
                            } else {
                                0
                            };
                            cursor_guard::FocusProxyWindow::focus_shield_hwnd(target_hwnd);
                        } else {
                            let old_proxy = DAEMON_RUNTIME.with(|cell| {
                                cell.borrow()
                                    .as_ref()
                                    .and_then(|rt| {
                                        rt.modules
                                            .borrow_mut()
                                            .as_mut()
                                            .and_then(|m| m.take_focus_proxy())
                                    })
                            });
                            if old_proxy.is_some() {
                                drop(old_proxy);
                                ipc::trim_process_working_set();
                            }
                        }
                    }
                    WM_HOTKEY => {
                        let hotkey_id = msg.wParam.0 as i32;
                        let action = DAEMON_RUNTIME.with(|cell| {
                            cell.borrow().as_ref().and_then(|rt| {
                                rt.modules
                                    .borrow()
                                    .as_ref()
                                    .and_then(|m| m.hotkey_action_for_id(hotkey_id))
                            })
                        });
                        if let Some(action) = action {
                            modules::dispatch_screenshot_if_enabled(action, &shared_cfg);
                        }
                    }
                    WM_APP_SCREENSHOTS_CHANGED => {
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow().as_ref() {
                                if let Some(ipc_server) = rt.ipc_server.borrow().as_ref() {
                                    let _ = ipc_server.send(IpcResponse::ScreenshotsHistoryChanged);
                                }
                            }
                        });
                    }
                    WM_APP_LAUNCHER_TOGGLE => {
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow().as_ref() {
                                if let Some(modules) = rt.modules.borrow().as_ref() {
                                    modules.toggle_launcher();
                                }
                            }
                        });
                    }
                    WM_APP_SNAP_OPEN_MENU => {
                        window_snap::open_action_menu_from_pending(
                            &compact_borderless_windows,
                            &rolled_windows,
                            &hook_tx,
                        );
                    }
                    WM_APP_CHORD_HUD_SHOW => {
                        if hooks::is_chord_armed() {
                            let timeout_ms = (msg.wParam.0 as u32).clamp(500, 5000);
                            let _ = SetTimer(daemon_hwnd, TIMER_CHORD_TIMEOUT, timeout_ms, None);
                            if let Ok(cfg) = shared_cfg.read().map(|c| c.clone()) {
                                chord_hud::show(&cfg);
                            }
                        }
                    }
                    WM_APP_CHORD_HUD_HIDE => {
                        let _ = KillTimer(daemon_hwnd, TIMER_CHORD_TIMEOUT);
                        chord_hud::hide();
                    }
                    WM_APP_SECONDARY_TASKBAR_TOPOLOGY => {
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow().as_ref() {
                                let mut mod_guard = rt.modules.borrow_mut();
                                if let Some(modules) = mod_guard.as_mut() {
                                    modules.reconcile_hooks_only(&shared_cfg);
                                    if let Some(ipc_server) = rt.ipc_server.borrow().as_ref() {
                                        if ipc_server.is_client_connected() {
                                            if let Ok(cfg) = shared_cfg.read().map(|c| c.clone()) {
                                                let borderless_count = borderless_windows
                                                    .read()
                                                    .map(|s| s.len())
                                                    .unwrap_or(0);
                                                let snapshot = modules.snapshot(
                                                    &cfg,
                                                    free_cursor_active.load(Ordering::Relaxed),
                                                    hidden_window_count.load(Ordering::Relaxed),
                                                    borderless_count,
                                                );
                                                let _ = ipc_server.send(
                                                    IpcResponse::RuntimeState {
                                                        config: cfg,
                                                        modules: snapshot,
                                                    },
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        });
                    }
                    WM_APP_RELOAD_CONFIG => {
                        let (mut new_cfg, warning) =
                            config::AppConfig::load_or_default_with_warning("config.toml");
                        new_cfg.sanitize();
                        if let Ok(mut guard) = shared_cfg.write() {
                            *guard = new_cfg.clone();
                        }
                        let side_effects = DAEMON_RUNTIME.with(|cell| {
                            cell.borrow()
                                .as_ref()
                                .and_then(|rt| {
                                    rt.modules
                                        .borrow_mut()
                                        .as_mut()
                                        .map(|m| m.reconcile(&shared_cfg, &free_cursor_active))
                                })
                                .unwrap_or_default()
                        });
                        side_effects.finish();
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow().as_ref() {
                                if let Some(ipc_server) = rt.ipc_server.borrow().as_ref() {
                                    if ipc_server.is_client_connected() {
                                        if let Some(modules) = rt.modules.borrow().as_ref() {
                                            let borderless_count = borderless_windows
                                                .read()
                                                .map(|s| s.len())
                                                .unwrap_or(0);
                                            let snapshot = modules.snapshot(
                                                &new_cfg,
                                                free_cursor_active.load(Ordering::Relaxed),
                                                hidden_window_count.load(Ordering::Relaxed),
                                                borderless_count,
                                            );
                                            let _ = ipc_server.send(IpcResponse::RuntimeState {
                                                config: new_cfg.clone(),
                                                modules: snapshot,
                                            });
                                        }
                                    }
                                }
                            }
                        });
                        if let Some(warn) = warning {
                            diag_log::log_warn(
                                "config",
                                format!("Reload config warning: {}", warn),
                            );
                            ui_common::toast::notify_background_toast(
                                &ui_common::toast::toast_warning("Перезагрузка config.toml", warn),
                            );
                        } else {
                            ui_common::toast::notify_background_toast(
                                &ui_common::toast::toast_success(
                                    "Конфигурация перезагружена",
                                    "config.toml",
                                ),
                            );
                        }
                    }
                    WM_APP_TASKBAR_CREATED => {
                        // Explorer restarted: close stale tray popup, recreate tray icon,
                        // invalidate monitor topology cache, and reinstall low-level hooks.
                        tray::close_tray_popup();
                        let old_tray = DAEMON_RUNTIME.with(|cell| {
                            cell.borrow()
                                .as_ref()
                                .and_then(|rt| rt.tray.borrow_mut().take())
                        });
                        drop(old_tray);
                        let rebuilt_tray = if tray::is_shell_taskbar_ready() {
                            tray::TrayController::new(daemon_hwnd).ok()
                        } else {
                            None
                        };
                        let tray_ok = if END_SESSION_PENDING.load(Ordering::SeqCst) {
                            drop(rebuilt_tray);
                            false
                        } else if let Some(ctrl) = rebuilt_tray {
                            DAEMON_RUNTIME.with(|cell| {
                                if let Some(rt) = cell.borrow().as_ref() {
                                    *rt.tray.borrow_mut() = Some(ctrl);
                                }
                            });
                            true
                        } else {
                            false
                        };

                        if tray_ok {
                            let _ = KillTimer(daemon_hwnd, TIMER_RETRY_TRAY);
                            tray_retry_attempts = 0;
                            sync_tray_update_indicator(&shared_cfg);
                        } else {
                            tray_retry_attempts = 0;
                            let _ = SetTimer(
                                daemon_hwnd,
                                TIMER_RETRY_TRAY,
                                TRAY_RETRY_FAST_MS,
                                None,
                            );
                        }

                        monitors::invalidate_hw_id_cache();
                        let missing_hooks = DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow().as_ref() {
                                if let Some(modules) = rt.modules.borrow_mut().as_mut() {
                                    modules.reinstall_hooks_after_shell_ready(&shared_cfg);
                                    return modules.has_missing_hooks(&shared_cfg);
                                }
                            }
                            false
                        });
                        last_hook_recovery = Some(Instant::now());
                        hook_refresh_retries = 0;
                        if missing_hooks {
                            let _ = SetTimer(
                                daemon_hwnd,
                                TIMER_POST_SHELL_HOOK_REFRESH,
                                HOOK_RETRY_BACKOFF_MS,
                                None,
                            );
                        } else {
                            let _ = KillTimer(daemon_hwnd, TIMER_POST_SHELL_HOOK_REFRESH);
                            ipc::trim_process_working_set();
                        }
                    }
                    WM_APP_DISPLAY_CHANGE | WM_APP_POWER_RESUME => {
                        let is_power_resume = msg.message == WM_APP_POWER_RESUME;
                        monitors::invalidate_hw_id_cache();
                        cursor_guard::refresh_monitor_edges();
                        if is_power_resume {
                            pending_topology_restore = true;
                        }
                        let settle_ms = if is_power_resume {
                            POWER_RESUME_SETTLE_MS
                        } else {
                            DISPLAY_TOPOLOGY_SETTLE_MS
                        };
                        let _ = SetTimer(daemon_hwnd, TIMER_TOPOLOGY_SETTLE, settle_ms, None);

                        if is_power_resume {
                            let need_tray_retry = DAEMON_RUNTIME.with(|cell| {
                                cell.borrow().as_ref().is_some_and(|rt| {
                                    rt.tray.borrow().is_none() && !rt.shutdown_started.get()
                                })
                            });
                            if need_tray_retry {
                                tray_retry_attempts = 0;
                                let _ = SetTimer(
                                    daemon_hwnd,
                                    TIMER_RETRY_TRAY,
                                    TRAY_RETRY_FAST_MS,
                                    None,
                                );
                            }
                        }

                        let now = Instant::now();
                        let within_cooldown = last_hook_recovery
                            .is_some_and(|prev| now.duration_since(prev) < HOOK_RECOVERY_COOLDOWN);
                        hook_refresh_retries = 0;
                        if within_cooldown {
                            // Collapse burst broadcasts (e.g. dock/undock or PBT_APMRESUMEAUTOMATIC
                            // + PBT_APMRESUMESUSPEND) into one settle-time hook refresh.
                            let _ = SetTimer(
                                daemon_hwnd,
                                TIMER_POST_SHELL_HOOK_REFRESH,
                                BROADCAST_HOOK_SETTLE_MS,
                                None,
                            );
                        } else {
                            let missing_hooks = DAEMON_RUNTIME.with(|cell| {
                                if let Some(rt) = cell.borrow().as_ref() {
                                    if let Some(modules) = rt.modules.borrow_mut().as_mut() {
                                        modules.reinstall_hooks_after_shell_ready(&shared_cfg);
                                        return modules.has_missing_hooks(&shared_cfg);
                                    }
                                }
                                false
                            });
                            last_hook_recovery = Some(now);
                            if !is_power_resume {
                                window_memory::notify_topology_changed();
                            }
                            if missing_hooks {
                                let _ = SetTimer(
                                    daemon_hwnd,
                                    TIMER_POST_SHELL_HOOK_REFRESH,
                                    HOOK_RETRY_BACKOFF_MS,
                                    None,
                                );
                            } else {
                                let _ = KillTimer(daemon_hwnd, TIMER_POST_SHELL_HOOK_REFRESH);
                                ipc::trim_process_working_set();
                            }
                        }
                    }
                    WM_TIMER => match msg.wParam.0 {
                        TIMER_RETRY_TRAY => {
                            let need_tray = DAEMON_RUNTIME.with(|cell| {
                                cell.borrow().as_ref().is_some_and(|rt| {
                                    rt.tray.borrow().is_none() && !rt.shutdown_started.get()
                                })
                            });
                            if need_tray {
                                let created = if tray::is_shell_taskbar_ready() {
                                    tray::TrayController::new(daemon_hwnd).ok()
                                } else {
                                    None
                                };
                                if let Some(ctrl) = created {
                                    if END_SESSION_PENDING.load(Ordering::SeqCst) {
                                        drop(ctrl);
                                    } else {
                                        DAEMON_RUNTIME.with(|cell| {
                                            if let Some(rt) = cell.borrow().as_ref() {
                                                *rt.tray.borrow_mut() = Some(ctrl);
                                            }
                                        });
                                        let _ = KillTimer(daemon_hwnd, TIMER_RETRY_TRAY);
                                        tray_retry_attempts = 0;
                                        hook_refresh_retries = 0;
                                        sync_tray_update_indicator(&shared_cfg);
                                        let _ = SetTimer(
                                            daemon_hwnd,
                                            TIMER_POST_SHELL_HOOK_REFRESH,
                                            POST_SHELL_HOOK_SETTLE_MS,
                                            None,
                                        );
                                        ipc::trim_process_working_set();
                                    }
                                } else {
                                    tray_retry_attempts = tray_retry_attempts.saturating_add(1);
                                    if tray_retry_attempts == TRAY_RETRY_SLOWDOWN_AFTER {
                                        let _ = SetTimer(
                                            daemon_hwnd,
                                            TIMER_RETRY_TRAY,
                                            TRAY_RETRY_SLOW_MS,
                                            None,
                                        );
                                    }
                                }
                            } else {
                                let _ = KillTimer(daemon_hwnd, TIMER_RETRY_TRAY);
                            }
                        }
                        TIMER_POST_SHELL_HOOK_REFRESH => {
                            let _ = KillTimer(daemon_hwnd, TIMER_POST_SHELL_HOOK_REFRESH);
                            monitors::invalidate_hw_id_cache();
                            let missing_hooks = DAEMON_RUNTIME.with(|cell| {
                                if let Some(rt) = cell.borrow().as_ref() {
                                    if let Some(modules) = rt.modules.borrow_mut().as_mut() {
                                        modules.reinstall_hooks_after_shell_ready(&shared_cfg);
                                        return modules.has_missing_hooks(&shared_cfg);
                                    }
                                }
                                false
                            });
                            last_hook_recovery = Some(Instant::now());
                            window_memory::notify_topology_changed();
                            if missing_hooks && hook_refresh_retries < MAX_HOOK_REFRESH_RETRIES {
                                hook_refresh_retries += 1;
                                let _ = SetTimer(
                                    daemon_hwnd,
                                    TIMER_POST_SHELL_HOOK_REFRESH,
                                    HOOK_RETRY_BACKOFF_MS,
                                    None,
                                );
                            } else {
                                if missing_hooks {
                                    diag_log::log_error(
                                        "hooks",
                                        "Low-level hooks still missing after max post-shell retries",
                                    );
                                }
                                ipc::trim_process_working_set();
                            }
                        }
                        TIMER_TOPOLOGY_SETTLE => {
                            let _ = KillTimer(daemon_hwnd, TIMER_TOPOLOGY_SETTLE);
                            let do_restore = pending_topology_restore;
                            pending_topology_restore = false;
                            monitors::invalidate_hw_id_cache();
                            cursor_guard::refresh_monitor_edges();
                            DAEMON_RUNTIME.with(|cell| {
                                if let Some(rt) = cell.borrow().as_ref() {
                                    if let Some(modules) = rt.modules.borrow_mut().as_mut() {
                                        modules.reconcile_hooks_only(&shared_cfg);
                                    }
                                }
                            });
                            if do_restore {
                                window_memory::notify_topology_restore();
                                trigger_scheduled_update_check_if_due(&shared_cfg);
                            } else {
                                window_memory::notify_topology_changed();
                            }
                            ipc::trim_process_working_set();
                        }
                        TIMER_CHORD_TIMEOUT => {
                            let _ = KillTimer(daemon_hwnd, TIMER_CHORD_TIMEOUT);
                            hooks::disarm_chord();
                            chord_hud::hide();
                        }
                        TIMER_UPDATE_INITIAL_CHECK | TIMER_UPDATE_HOURLY_CHECK => {
                            if msg.wParam.0 == TIMER_UPDATE_INITIAL_CHECK {
                                let _ = KillTimer(daemon_hwnd, TIMER_UPDATE_INITIAL_CHECK);
                                updater::cleanup_stale_update_artifacts();
                            }
                            trigger_scheduled_update_check_if_due(&shared_cfg);
                        }
                        _ => {}
                    },
                    WM_APP_DAEMON_QUIT => {
                        PostQuitMessage(0);
                    }
                    _ => {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                if END_SESSION_PENDING.load(Ordering::SeqCst) {
                    let rt_opt = DAEMON_RUNTIME.with(|cell| cell.borrow_mut().take());
                    if let Some(rt) = rt_opt {
                        rt.shutdown_all();
                    }
                    PostQuitMessage(0);
                    break;
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if END_SESSION_PENDING.load(Ordering::SeqCst) {
                let rt_opt = DAEMON_RUNTIME.with(|cell| cell.borrow_mut().take());
                if let Some(rt) = rt_opt {
                    rt.shutdown_all();
                }
                PostQuitMessage(0);
                break;
            }
        }
    }

    let rt_opt = DAEMON_RUNTIME.with(|cell| cell.borrow_mut().take());
    if let Some(rt) = rt_opt {
        rt.shutdown_all();
    }
    drop(control_window);

    Ok(())
}

fn available_update_version_for_ui(
    updater: &updater::UpdateManager,
    shared_cfg: &Arc<RwLock<config::AppConfig>>,
) -> Option<String> {
    let snap = updater.snapshot();
    if !matches!(
        snap.phase,
        ipc::UpdatePhase::Available | ipc::UpdatePhase::ReadyToApply
    ) {
        return None;
    }
    let ver = snap
        .available_version
        .trim()
        .trim_start_matches(['v', 'V']);
    if ver.is_empty() {
        return None;
    }
    let skipped = shared_cfg
        .read()
        .map(|c| c.skipped_update_version.trim().trim_start_matches(['v', 'V']).to_string())
        .unwrap_or_default();
    if !skipped.is_empty() && ver.eq_ignore_ascii_case(&skipped) {
        return None;
    }
    Some(ver.to_string())
}

fn sync_tray_update_indicator(shared_cfg: &Arc<RwLock<config::AppConfig>>) {
    DAEMON_RUNTIME.with(|cell| {
        if let Some(rt) = cell.borrow().as_ref() {
            let ver = available_update_version_for_ui(&rt.updater, shared_cfg);
            if let Some(tray_ctrl) = rt.tray.borrow_mut().as_mut() {
                tray_ctrl.set_update_available(ver.as_deref());
            }
        }
    });
}

fn trigger_scheduled_update_check_if_due(shared_cfg: &Arc<RwLock<config::AppConfig>>) {
    let (auto_check, last_check, skipped) = shared_cfg
        .read()
        .map(|c| {
            (
                c.auto_check_updates,
                c.last_update_check_unix,
                c.skipped_update_version.clone(),
            )
        })
        .unwrap_or((false, 0, String::new()));

    let now = updater::unix_secs_now();
    if updater::should_run_daily_check(auto_check, last_check, now) {
        DAEMON_RUNTIME.with(|cell| {
            if let Some(rt) = cell.borrow().as_ref() {
                rt.updater
                    .start_check(env!("CARGO_PKG_VERSION"), &skipped, true);
            }
        });
    }
}

fn send_ipc_response(resp: IpcResponse) {
    DAEMON_RUNTIME.with(|cell| {
        if let Some(rt) = cell.borrow().as_ref() {
            if let Some(ipc_server) = rt.ipc_server.borrow().as_ref() {
                let _ = ipc_server.send(resp);
            }
        }
    });
}

fn reconcile_daemon_modules(
    shared_cfg: &Arc<RwLock<config::AppConfig>>,
    free_cursor_active: &Arc<AtomicBool>,
) {
    let side_effects = DAEMON_RUNTIME.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|rt| {
                rt.modules
                    .borrow_mut()
                    .as_mut()
                    .map(|m| m.reconcile(shared_cfg, free_cursor_active))
            })
            .unwrap_or_default()
    });
    // Always execute `DestroyWindow` / menu cleanup / working-set trim strictly outside borrows.
    side_effects.finish();
}

#[allow(clippy::too_many_arguments)]
fn handle_ipc_requests(
    requests: Vec<IpcRequest>,
    shared_cfg: &Arc<RwLock<config::AppConfig>>,
    free_cursor_active: &Arc<AtomicBool>,
    hidden_window_count: &Arc<AtomicUsize>,
    borderless_windows: &Arc<RwLock<HashSet<isize>>>,
    hook_tx: &Sender<HookEvent>,
) {
    let take_snapshot = |cfg: &config::AppConfig| {
        let borderless_count = borderless_windows.read().map(|s| s.len()).unwrap_or(0);
        DAEMON_RUNTIME.with(|cell| {
            cell.borrow()
                .as_ref()
                .and_then(|rt| {
                    rt.modules.borrow().as_ref().map(|modules| {
                        modules.snapshot(
                            cfg,
                            free_cursor_active.load(Ordering::Relaxed),
                            hidden_window_count.load(Ordering::Relaxed),
                            borderless_count,
                        )
                    })
                })
                .unwrap_or_default()
        })
    };

    for req in requests {
        match req {
            IpcRequest::GetRuntimeState => {
                let config = shared_cfg
                    .read()
                    .map(|c| c.clone())
                    .unwrap_or_default();
                let snapshot = take_snapshot(&config);
                send_ipc_response(IpcResponse::RuntimeState {
                    config,
                    modules: snapshot,
                });
            }
            IpcRequest::ApplyConfig(mut new_cfg) => {
                new_cfg.sanitize();
                let prev_cfg = shared_cfg
                    .read()
                    .map(|c| c.clone())
                    .unwrap_or_default();
                new_cfg.last_update_check_unix = new_cfg
                    .last_update_check_unix
                    .max(prev_cfg.last_update_check_unix);

                let autostart_changed = new_cfg.run_at_startup != prev_cfg.run_at_startup;
                let elevated = ipc::is_process_elevated();
                if autostart_changed {
                    if new_cfg.run_at_startup {
                        if let Err(err) = config::validate_autostart_location() {
                            let snapshot = take_snapshot(&prev_cfg);
                            send_ipc_response(IpcResponse::ApplyResult {
                                ok: false,
                                error: Some(format!("Ошибка обновления автозагрузки: {}", err)),
                                modules: snapshot,
                            });
                            continue;
                        }
                    }
                    // Non-elevated mode updates `HKCU\...\Run` inline (~0.05 ms); elevated mode
                    // offloads `schtasks.exe` to a background thread after saving `config.toml`
                    // so the daemon main loop (`tray`, IPC, `WM_HOTKEY`) never stalls.
                    if !elevated {
                        if let Err(err) =
                            config::sync_autostart_nonblocking_notify(new_cfg.run_at_startup)
                        {
                            let snapshot = take_snapshot(&prev_cfg);
                            send_ipc_response(IpcResponse::ApplyResult {
                                ok: false,
                                error: Some(format!("Ошибка обновления автозагрузки: {}", err)),
                                modules: snapshot,
                            });
                            continue;
                        }
                    }
                }

                if let Err(err) = new_cfg.save("config.toml") {
                    diag_log::log_error("config", format!("Failed to save config.toml: {}", err));
                    if autostart_changed && !elevated {
                        let _ = config::sync_autostart_nonblocking(prev_cfg.run_at_startup);
                    }
                    let snapshot = take_snapshot(&prev_cfg);
                    send_ipc_response(IpcResponse::ApplyResult {
                        ok: false,
                        error: Some(format!("Ошибка сохранения config.toml: {}", err)),
                        modules: snapshot,
                    });
                    continue;
                }

                if let Ok(mut guard) = shared_cfg.write() {
                    *guard = new_cfg.clone();
                }
                reconcile_daemon_modules(shared_cfg, free_cursor_active);
                if autostart_changed && elevated {
                    let _ = config::sync_autostart_nonblocking_notify(new_cfg.run_at_startup);
                }
                if new_cfg.auto_create_start_menu_shortcuts
                    && !prev_cfg.auto_create_start_menu_shortcuts
                {
                    shortcuts::sync_start_menu_shortcuts_nonblocking(true);
                }
                if new_cfg.screenshots_dir != prev_cfg.screenshots_dir {
                    screenshots::notify_history_window_refresh();
                }
                if new_cfg.enable_app_profiles_module != prev_cfg.enable_app_profiles_module
                    || new_cfg.enable_free_cursor_module != prev_cfg.enable_free_cursor_module
                {
                    let _ = hook_tx.try_send(HookEvent::AppProfilesUpdated);
                }
                if new_cfg.enable_app_profiles_module != prev_cfg.enable_app_profiles_module {
                    window_memory::notify_exclusions_changed();
                }

                let snapshot = take_snapshot(&new_cfg);
                send_ipc_response(IpcResponse::ApplyResult {
                    ok: true,
                    error: None,
                    modules: snapshot,
                });
            }
            IpcRequest::BeginInputCapture(kind) => {
                hooks::begin_input_capture(kind);
                DAEMON_RUNTIME.with(|cell| {
                    if let Some(rt) = cell.borrow().as_ref() {
                        if let Some(modules) = rt.modules.borrow_mut().as_mut() {
                            modules.reconcile_hooks_only(shared_cfg);
                        }
                    }
                });
            }
            IpcRequest::CancelInputCapture => {
                hooks::cancel_input_capture();
                DAEMON_RUNTIME.with(|cell| {
                    if let Some(rt) = cell.borrow().as_ref() {
                        if let Some(modules) = rt.modules.borrow_mut().as_mut() {
                            modules.reconcile_hooks_only(shared_cfg);
                        }
                    }
                });
            }
            IpcRequest::ClientDisconnected => {
                hooks::cancel_input_capture();
                DAEMON_RUNTIME.with(|cell| {
                    if let Some(rt) = cell.borrow().as_ref() {
                        if let Some(modules) = rt.modules.borrow_mut().as_mut() {
                            modules.reconcile_hooks_only(shared_cfg);
                        }
                    }
                });
                ipc::trim_process_working_set();
            }
            IpcRequest::ClearWindowMemory => {
                let cleared_count = window_memory::clear_saved_history_and_count();
                send_ipc_response(IpcResponse::WindowHistoryCleared { cleared_count });
            }
            IpcRequest::ClearClipboardHistory => {
                let cleared_count = DAEMON_RUNTIME.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .and_then(|rt| {
                            rt.modules
                                .borrow()
                                .as_ref()
                                .map(|m| m.clear_clipboard_history())
                        })
                        .unwrap_or(0)
                });
                send_ipc_response(IpcResponse::ClipboardHistoryCleared { cleared_count });
            }
            IpcRequest::OpenScreenshotEditor(path) => {
                let cfg = shared_cfg
                    .read()
                    .map(|c| c.clone())
                    .unwrap_or_default();
                if cfg.enable_image_editor_module {
                    screenshots::spawn_editor_for_file(std::path::PathBuf::from(path), cfg);
                }
            }
            IpcRequest::OpenImageEditor(opt_path) => {
                let cfg = shared_cfg
                    .read()
                    .map(|c| c.clone())
                    .unwrap_or_default();
                if cfg.enable_image_editor_module {
                    match opt_path {
                        Some(p) if !p.is_empty() => {
                            screenshots::spawn_editor_for_file(std::path::PathBuf::from(p), cfg);
                        }
                        _ => {
                            screenshots::spawn_editor_standalone(&cfg);
                        }
                    }
                }
            }
            IpcRequest::OpenScreenshotViewer(path) => {
                let cfg = shared_cfg
                    .read()
                    .map(|c| c.clone())
                    .unwrap_or_default();
                image_viewer::spawn_viewer_or_default(std::path::PathBuf::from(path), &cfg);
            }
            IpcRequest::RebuildLauncherIndex => {
                let indexed_count = DAEMON_RUNTIME.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .and_then(|rt| {
                            rt.modules
                                .borrow()
                                .as_ref()
                                .map(|m| m.rebuild_launcher_index())
                        })
                        .unwrap_or(0)
                });
                send_ipc_response(IpcResponse::LauncherIndexRebuilt { indexed_count });
            }
            IpcRequest::GetDiagLogs => {
                let entries = diag_log::recent_entries()
                    .into_iter()
                    .map(|e| ipc::DiagLogEntryWire {
                        unix_secs: e.unix_secs,
                        pid: e.pid,
                        level: e.level.as_str().to_string(),
                        component: e.component.to_string(),
                        message: e.message,
                    })
                    .collect();
                send_ipc_response(IpcResponse::DiagLogs { entries });
            }
            IpcRequest::ClearDiagLogs => {
                diag_log::clear_entries();
                send_ipc_response(IpcResponse::DiagLogs {
                    entries: Vec::new(),
                });
            }
            IpcRequest::GetAppProfiles => {
                let profiles = app_profiles::snapshot_sorted();
                send_ipc_response(IpcResponse::AppProfiles { profiles });
            }
            IpcRequest::UpsertAppProfile(profile) => {
                let profiles = match app_profiles::upsert_and_reload(&profile) {
                    Ok(list) => list,
                    Err(err) => {
                        diag_log::log_warn(
                            "app_profiles",
                            format!("Failed to upsert profile '{}': {}", profile.exe_name, err),
                        );
                        app_profiles::snapshot_sorted()
                    }
                };
                reconcile_daemon_modules(shared_cfg, free_cursor_active);
                window_memory::notify_exclusions_changed();
                let _ = hook_tx.try_send(HookEvent::AppProfilesUpdated);
                send_ipc_response(IpcResponse::AppProfiles { profiles });
                let cfg = shared_cfg
                    .read()
                    .map(|c| c.clone())
                    .unwrap_or_default();
                let snapshot = take_snapshot(&cfg);
                send_ipc_response(IpcResponse::RuntimeState {
                    config: cfg,
                    modules: snapshot,
                });
            }
            IpcRequest::DeleteAppProfile(exe_name) => {
                let profiles = match app_profiles::delete_and_reload(&exe_name) {
                    Ok(list) => list,
                    Err(err) => {
                        diag_log::log_warn(
                            "app_profiles",
                            format!("Failed to delete profile '{}': {}", exe_name, err),
                        );
                        app_profiles::snapshot_sorted()
                    }
                };
                reconcile_daemon_modules(shared_cfg, free_cursor_active);
                window_memory::notify_exclusions_changed();
                let _ = hook_tx.try_send(HookEvent::AppProfilesUpdated);
                send_ipc_response(IpcResponse::AppProfiles { profiles });
                let cfg = shared_cfg
                    .read()
                    .map(|c| c.clone())
                    .unwrap_or_default();
                let snapshot = take_snapshot(&cfg);
                send_ipc_response(IpcResponse::RuntimeState {
                    config: cfg,
                    modules: snapshot,
                });
            }
            IpcRequest::GetUpdateStatus => {
                let snap = DAEMON_RUNTIME.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .map(|rt| rt.updater.snapshot())
                        .unwrap_or_default()
                });
                send_ipc_response(IpcResponse::UpdateStatus(snap));
            }
            IpcRequest::CheckForUpdates => {
                let skipped = shared_cfg
                    .read()
                    .map(|c| c.skipped_update_version.clone())
                    .unwrap_or_default();
                DAEMON_RUNTIME.with(|cell| {
                    if let Some(rt) = cell.borrow().as_ref() {
                        rt.updater
                            .start_check(env!("CARGO_PKG_VERSION"), &skipped, false);
                    }
                });
            }
            IpcRequest::InstallUpdate => {
                DAEMON_RUNTIME.with(|cell| {
                    if let Some(rt) = cell.borrow().as_ref() {
                        rt.updater.start_install(true);
                    }
                });
            }
            IpcRequest::SkipUpdateVersion(ver) => {
                let trimmed = ver.trim().trim_start_matches(['v', 'V']).to_string();
                let mut saved_cfg = None;
                if let Ok(mut guard) = shared_cfg.write() {
                    guard.skipped_update_version = trimmed.clone();
                    guard.sanitize();
                    saved_cfg = Some(guard.clone());
                }
                if let Some(cfg) = saved_cfg {
                    let _ = cfg.save("config.toml");
                    let snapshot = take_snapshot(&cfg);
                    send_ipc_response(IpcResponse::RuntimeState {
                        config: cfg,
                        modules: snapshot,
                    });
                }
                let upd_snap = DAEMON_RUNTIME.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .map(|rt| rt.updater.mark_skip_version(&trimmed))
                        .unwrap_or_default()
                });
                send_ipc_response(IpcResponse::UpdateStatus(upd_snap));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_worker_loop(
    rx: Receiver<HookEvent>,
    running: Arc<AtomicBool>,
    free_cursor_active: Arc<AtomicBool>,
    hidden_window_count: Arc<AtomicUsize>,
    hidden_windows: Arc<RwLock<Vec<window_ops::HiddenWindowInfo>>>,
    borderless_windows: Arc<RwLock<HashSet<isize>>>,
    compact_borderless_windows: Arc<RwLock<HashSet<isize>>>,
    rolled_windows: Arc<RwLock<HashSet<isize>>>,
    shared_cfg: Arc<RwLock<config::AppConfig>>,
    mut guard: cursor_guard::CursorGuard,
    daemon_hwnd_raw: isize,
) {
    let mut state = window_ops::WindowStateTracker::new();
    let mut active_snap_drag: Option<window_snap::DragResizeSession> = None;
    let mut next_enforce: Option<Instant> = None;
    let mut auto_free_cursor_active = false;
    let mut auto_borderless_hwnds: HashSet<(isize, u32)> = HashSet::new();

    let sync_hidden_windows = |state: &mut window_ops::WindowStateTracker| {
        let snapshot = state.hidden_windows_snapshot();
        hidden_window_count.store(snapshot.len(), Ordering::Relaxed);
        if let Ok(mut hw) = hidden_windows.write() {
            *hw = snapshot;
        }
    };

    let sync_state_sets = |state: &mut window_ops::WindowStateTracker| {
        if let Ok(mut bl) = borderless_windows.write() {
            bl.clear();
            bl.extend(state.borderless_handles());
        }
        if let Ok(mut cbl) = compact_borderless_windows.write() {
            cbl.clear();
            cbl.extend(state.compact_borderless_handles());
        }
        if let Ok(mut rl) = rolled_windows.write() {
            rl.clear();
            rl.extend(state.rolled_handles());
        }
    };

    let execute_snap_action = |act: config::SnapMouseAction,
                               target: HWND,
                               state: &mut window_ops::WindowStateTracker| {
        match act {
            config::SnapMouseAction::ToggleAlwaysOnTop => {
                let _ = window_ops::toggle_always_on_top(target);
            }
            config::SnapMouseAction::ToggleCompactBorderless => {
                let _ = state.toggle_compact_borderless(target);
                sync_state_sets(state);
            }
            config::SnapMouseAction::CenterWindow => {
                let _ = window_ops::center_window_on_current_monitor(target);
            }
            config::SnapMouseAction::LowerWindow => {
                let _ = window_ops::lower_window(target);
            }
            config::SnapMouseAction::ToggleRollWindow => {
                let outcome = state.toggle_roll_window(target);
                sync_state_sets(state);
                if outcome == window_ops::RollOutcome::UnsupportedMinHeight {
                    ui_common::toast::notify_background_toast(&ui_common::toast::toast_warning(
                        "Сворачивание в заголовок",
                        "Это приложение ограничивает минимальную высоту окна и не сворачивается в заголовок.",
                    ));
                }
            }
            config::SnapMouseAction::MinimizeOtherWindows => {
                window_ops::minimize_other_windows(target);
            }
            _ => {}
        }
    };

    // Synchronize Windows autostart and Start Menu shortcuts non-blockingly on startup.
    let (initial_autostart, initial_shortcuts) = shared_cfg
        .read()
        .map(|c| (c.run_at_startup, c.auto_create_start_menu_shortcuts))
        .unwrap_or((true, true));
    let _ = config::sync_autostart_nonblocking(initial_autostart);
    shortcuts::sync_start_menu_shortcuts_nonblocking(initial_shortcuts);

    while running.load(Ordering::Relaxed) {
        // Zero-CPU idle wait when Free Cursor mode is OFF; deadline-driven wakeup when Free Cursor
        // is ON so continuous HookEvent traffic never starves `guard.enforce_free_cursor()`.
        let recv_result = if free_cursor_active.load(Ordering::Relaxed) {
            let poll_interval = Duration::from_millis(hooks::free_cursor_interval_ms());
            let now = Instant::now();
            let deadline = *next_enforce.get_or_insert_with(|| now + poll_interval);
            let wait_dur = deadline.saturating_duration_since(now);
            rx.recv_timeout(wait_dur)
        } else {
            next_enforce = None;
            auto_free_cursor_active = false;
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };

        match recv_result {
            Ok(event) => match event {
                HookEvent::TitlebarTransferAt { x, y } => {
                    if hooks::is_transfer_enabled() {
                        if let Some(hwnd) = window_ops::window_if_caption_hit(x, y) {
                            let excluded = shared_cfg
                                .read()
                                .map(|c| c.is_excluded(hwnd))
                                .unwrap_or(false);
                            if !excluded {
                                let _ = window_ops::move_window_to_adjacent_monitor(hwnd, 1);
                            }
                        }
                    }
                }
                HookEvent::TitlebarOpacityAt { x, y, delta } => {
                    if hooks::is_opacity_enabled() {
                        if let Some(hwnd) = window_ops::window_if_caption_hit(x, y) {
                            let excluded = shared_cfg
                                .read()
                                .map(|c| c.is_excluded(hwnd))
                                .unwrap_or(false);
                            if !excluded {
                                let step = if delta > 0 { 15i16 } else { -15i16 };
                                let _ = window_ops::adjust_window_opacity(hwnd, step);
                            }
                        }
                    }
                }
                HookEvent::HotkeyCommand(cmd) => {
                    if cmd == hotkeys::CommandAction::ToggleLauncher {
                        unsafe {
                            if daemon_hwnd_raw != 0 {
                                let _ = PostMessageW(
                                    HWND(daemon_hwnd_raw as *mut _),
                                    WM_APP_LAUNCHER_TOGGLE,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                        continue;
                    }
                    if cmd == hotkeys::CommandAction::OpenImageEditor {
                        let enabled = shared_cfg
                            .read()
                            .map(|c| c.enable_image_editor_module)
                            .unwrap_or(false);
                        if enabled {
                            unsafe {
                                if daemon_hwnd_raw != 0 {
                                    let _ = PostMessageW(
                                        HWND(daemon_hwnd_raw as *mut _),
                                        WM_APP_IMAGE_EDITOR_OPEN,
                                        WPARAM(0),
                                        LPARAM(0),
                                    );
                                }
                            }
                        }
                        continue;
                    }
                    if cmd == hotkeys::CommandAction::KillActiveProcess {
                        if let Ok(cfg) = shared_cfg.read().map(|c| c.clone()) {
                            if cfg.enable_process_killer_module {
                                process_killer::kill_foreground_process(&cfg);
                            }
                        }
                        continue;
                    }
                    if cmd == hotkeys::CommandAction::KillProcessByClick {
                        if let Ok(cfg) = shared_cfg.read().map(|c| c.clone()) {
                            if cfg.enable_process_killer_module {
                                process_killer::spawn_click_picker(&cfg);
                            }
                        }
                        continue;
                    }
                    if cmd == hotkeys::CommandAction::OpenWindowActionMenu {
                        let enabled = shared_cfg
                            .read()
                            .map(|c| c.enable_window_snap_module)
                            .unwrap_or(false);
                        if enabled {
                            unsafe {
                                let fg = GetForegroundWindow();
                                let target = if window_ops::is_valid_target_window(fg) {
                                    fg
                                } else {
                                    window_ops::find_topmost_valid_window().unwrap_or_default()
                                };
                                let mut pt = POINT::default();
                                let _ = GetCursorPos(&mut pt);
                                window_snap::request_open_action_menu(
                                    daemon_hwnd_raw,
                                    target,
                                    pt.x,
                                    pt.y,
                                );
                            }
                        }
                        continue;
                    }
                    if cmd == hotkeys::CommandAction::ToggleRollWindow {
                        let enabled = shared_cfg
                            .read()
                            .map(|c| c.enable_window_snap_module)
                            .unwrap_or(false);
                        if enabled {
                            let fg = unsafe { GetForegroundWindow() };
                            execute_snap_action(
                                config::SnapMouseAction::ToggleRollWindow,
                                fg,
                                &mut state,
                            );
                        }
                        continue;
                    }
                    if cmd == hotkeys::CommandAction::ToggleCompactBorderless {
                        let enabled = shared_cfg
                            .read()
                            .map(|c| c.enable_window_snap_module)
                            .unwrap_or(false);
                        if enabled {
                            let fg = unsafe { GetForegroundWindow() };
                            auto_borderless_hwnds.retain(|&(h, _)| h != fg.0 as isize);
                            execute_snap_action(
                                config::SnapMouseAction::ToggleCompactBorderless,
                                fg,
                                &mut state,
                            );
                        }
                        continue;
                    }
                    if cmd.is_screenshot_action() {
                        modules::dispatch_screenshot_if_enabled(cmd, &shared_cfg);
                        continue;
                    }
                    let fc_enabled = shared_cfg
                        .read()
                        .map(|c| c.enable_free_cursor_module)
                        .unwrap_or(true);
                    let prev_fc = free_cursor_active.load(Ordering::Relaxed);
                    hotkeys::execute_command(
                        cmd,
                        &mut state,
                        &free_cursor_active,
                        fc_enabled,
                        Some(&mut guard),
                    );
                    if cmd == hotkeys::CommandAction::ToggleFreeCursor {
                        auto_free_cursor_active = false;
                        let now_fc = free_cursor_active.load(Ordering::Relaxed);
                        if now_fc != prev_fc {
                            next_enforce = if now_fc {
                                Some(
                                    Instant::now()
                                        + Duration::from_millis(hooks::free_cursor_interval_ms()),
                                )
                            } else {
                                None
                            };
                            // Lazily create/destroy the 1x1 FocusProxyWindow on the main UI thread.
                            unsafe {
                                if daemon_hwnd_raw != 0 {
                                    let _ = PostMessageW(
                                        HWND(daemon_hwnd_raw as *mut _),
                                        WM_APP_SYNC_FOCUS_PROXY,
                                        WPARAM(usize::from(now_fc)),
                                        LPARAM(0),
                                    );
                                }
                            }
                        }
                    } else if cmd == hotkeys::CommandAction::MinimizeToTray {
                        sync_hidden_windows(&mut state);
                    } else if cmd == hotkeys::CommandAction::ToggleBorderlessFullscreen {
                        let fg_raw = unsafe { GetForegroundWindow().0 as isize };
                        auto_borderless_hwnds.retain(|&(h, _)| h != fg_raw);
                        sync_state_sets(&mut state);
                    }
                }
                HookEvent::ToggleBorderlessWindow(raw_hwnd) => {
                    if raw_hwnd != 0 {
                        auto_borderless_hwnds.retain(|&(h, _)| h != raw_hwnd);
                        let _ = state.toggle_borderless(HWND(raw_hwnd as *mut _));
                        sync_state_sets(&mut state);
                    }
                }
                HookEvent::RestoreHiddenWindows => {
                    state.restore_all_hidden_windows();
                    sync_hidden_windows(&mut state);
                }
                HookEvent::RestoreHiddenWindow { hwnd_raw, pid } => {
                    let _ = state.restore_hidden_window(hwnd_raw, pid);
                    sync_hidden_windows(&mut state);
                }
                HookEvent::WarpCursor { x, y } => {
                    cursor_guard::warp_cursor_if_unconfined(
                        x,
                        y,
                        free_cursor_active.load(Ordering::Relaxed),
                    );
                }
                HookEvent::SnapMouseDown { action, x, y } => {
                    let enabled = shared_cfg
                        .read()
                        .map(|c| c.enable_window_snap_module)
                        .unwrap_or(false);
                    if !enabled {
                        active_snap_drag = None;
                        hooks::clear_snap_drag_state();
                        continue;
                    }
                    let act = config::SnapMouseAction::from_u8(action);
                    match act {
                        config::SnapMouseAction::DragWindow
                        | config::SnapMouseAction::ResizeWindow => {
                            active_snap_drag = window_snap::DragResizeSession::start(act, x, y);
                        }
                        config::SnapMouseAction::OpenActionMenu => {
                            if let Some(target) = window_snap::target_window_at_point(x, y) {
                                if !app_profiles::is_hwnd_snap_excluded(target) {
                                    window_snap::request_open_action_menu(
                                        daemon_hwnd_raw,
                                        target,
                                        x,
                                        y,
                                    );
                                }
                            }
                        }
                        other => {
                            if let Some(target) = window_snap::target_window_at_point(x, y) {
                                if !app_profiles::is_hwnd_snap_excluded(target) {
                                    execute_snap_action(other, target, &mut state);
                                }
                            }
                        }
                    }
                }
                HookEvent::SnapDragUpdate => {
                    if let Some((cx, cy)) = hooks::take_snap_drag_pos() {
                        if let Some(ref mut sess) = active_snap_drag {
                            if !sess.update(cx, cy) {
                                active_snap_drag = None;
                            }
                        }
                    }
                }
                HookEvent::SnapDragEnd { final_pos } => {
                    if let Some(mut sess) = active_snap_drag.take() {
                        if let Some((fx, fy)) = final_pos {
                            let _ = sess.update(fx, fy);
                        }
                        window_memory::notify_window_moved(sess.hwnd());
                    }
                }
                HookEvent::SnapDragCancel => {
                    if let Some(sess) = active_snap_drag.take() {
                        sess.cancel();
                    }
                }
                HookEvent::SnapActionOnWindow { action, hwnd_raw } => {
                    if hwnd_raw != 0 {
                        let target = HWND(hwnd_raw as *mut _);
                        if !app_profiles::is_hwnd_snap_excluded(target) {
                            let act = config::SnapMouseAction::from_u8(action);
                            execute_snap_action(act, target, &mut state);
                        }
                    }
                }
                HookEvent::ForegroundWindowChanged(raw_hwnd) => {
                    let (profiles_enabled, fc_enabled) = shared_cfg
                        .read()
                        .map(|c| (c.enable_app_profiles_module, c.enable_free_cursor_module))
                        .unwrap_or((false, false));
                    let hwnd = HWND(raw_hwnd as *mut _);
                    let profile = if profiles_enabled && !hwnd.0.is_null() {
                        config::query_window_exe_name(hwnd)
                            .and_then(|exe| app_profiles::get_profile_for_exe(&exe))
                    } else {
                        None
                    };
                    if let Some(ref prof) = profile {
                        if prof.force_borderless {
                            let mut pid = 0u32;
                            unsafe {
                                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                            }
                            if pid != 0 && state.ensure_borderless(hwnd).unwrap_or(false) {
                                auto_borderless_hwnds.insert((raw_hwnd, pid));
                                sync_state_sets(&mut state);
                            }
                        }
                    }
                    let want_auto_fc = profiles_enabled
                        && fc_enabled
                        && profile.as_ref().map(|p| p.auto_free_cursor).unwrap_or(false);
                    if want_auto_fc && !free_cursor_active.load(Ordering::Relaxed) {
                        free_cursor_active.store(true, Ordering::SeqCst);
                        auto_free_cursor_active = true;
                        guard.activate_focus_shield();
                        next_enforce = Some(
                            Instant::now() + Duration::from_millis(hooks::free_cursor_interval_ms()),
                        );
                        unsafe {
                            if daemon_hwnd_raw != 0 {
                                let _ = PostMessageW(
                                    HWND(daemon_hwnd_raw as *mut _),
                                    WM_APP_SYNC_FOCUS_PROXY,
                                    WPARAM(1),
                                    LPARAM(0),
                                );
                            }
                        }
                    } else if !want_auto_fc && auto_free_cursor_active {
                        free_cursor_active.store(false, Ordering::SeqCst);
                        auto_free_cursor_active = false;
                        next_enforce = None;
                        unsafe {
                            if daemon_hwnd_raw != 0 {
                                let _ = PostMessageW(
                                    HWND(daemon_hwnd_raw as *mut _),
                                    WM_APP_SYNC_FOCUS_PROXY,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                }
                HookEvent::AppProfilesUpdated => {
                    let (profiles_enabled, fc_enabled) = shared_cfg
                        .read()
                        .map(|c| (c.enable_app_profiles_module, c.enable_free_cursor_module))
                        .unwrap_or((false, false));
                    let mut restored_any = false;
                    auto_borderless_hwnds.retain(|&(raw, expected_pid)| {
                        let hwnd = HWND(raw as *mut _);
                        let alive = unsafe {
                            if !IsWindow(hwnd).as_bool() {
                                return false;
                            }
                            let mut pid = 0u32;
                            GetWindowThreadProcessId(hwnd, Some(&mut pid));
                            pid == expected_pid
                        };
                        if !alive {
                            return false;
                        }
                        let still_forced = profiles_enabled
                            && config::query_window_exe_name(hwnd)
                                .and_then(|exe| app_profiles::get_profile_for_exe(&exe))
                                .map(|p| p.force_borderless)
                                .unwrap_or(false);
                        if !still_forced {
                            if state.restore_borderless_if_pid(raw, expected_pid) {
                                restored_any = true;
                                return false;
                            }
                            return state.has_borderless_pid(raw, expected_pid);
                        }
                        true
                    });
                    if restored_any {
                        sync_state_sets(&mut state);
                    }
                    let fg = unsafe { GetForegroundWindow() };
                    let profile = if profiles_enabled && !fg.0.is_null() {
                        config::query_window_exe_name(fg)
                            .and_then(|exe| app_profiles::get_profile_for_exe(&exe))
                    } else {
                        None
                    };
                    if let Some(ref prof) = profile {
                        if prof.force_borderless {
                            let mut pid = 0u32;
                            unsafe {
                                GetWindowThreadProcessId(fg, Some(&mut pid));
                            }
                            if pid != 0 && state.ensure_borderless(fg).unwrap_or(false) {
                                auto_borderless_hwnds.insert((fg.0 as isize, pid));
                                sync_state_sets(&mut state);
                            }
                        }
                    }
                    let want_auto_fc = profiles_enabled
                        && fc_enabled
                        && profile.as_ref().map(|p| p.auto_free_cursor).unwrap_or(false);
                    if want_auto_fc && !free_cursor_active.load(Ordering::Relaxed) {
                        free_cursor_active.store(true, Ordering::SeqCst);
                        auto_free_cursor_active = true;
                        guard.activate_focus_shield();
                        next_enforce = Some(
                            Instant::now() + Duration::from_millis(hooks::free_cursor_interval_ms()),
                        );
                        unsafe {
                            if daemon_hwnd_raw != 0 {
                                let _ = PostMessageW(
                                    HWND(daemon_hwnd_raw as *mut _),
                                    WM_APP_SYNC_FOCUS_PROXY,
                                    WPARAM(1),
                                    LPARAM(0),
                                );
                            }
                        }
                    } else if !want_auto_fc && auto_free_cursor_active {
                        free_cursor_active.store(false, Ordering::SeqCst);
                        auto_free_cursor_active = false;
                        next_enforce = None;
                        unsafe {
                            if daemon_hwnd_raw != 0 {
                                let _ = PostMessageW(
                                    HWND(daemon_hwnd_raw as *mut _),
                                    WM_APP_SYNC_FOCUS_PROXY,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                }
                HookEvent::ChordArmed { timeout_ms } => {
                    unsafe {
                        if daemon_hwnd_raw != 0 {
                            let _ = PostMessageW(
                                HWND(daemon_hwnd_raw as *mut _),
                                WM_APP_CHORD_HUD_SHOW,
                                WPARAM(timeout_ms as usize),
                                LPARAM(0),
                            );
                        }
                    }
                }
                HookEvent::ChordDisarmed => {
                    unsafe {
                        if daemon_hwnd_raw != 0 {
                            let _ = PostMessageW(
                                HWND(daemon_hwnd_raw as *mut _),
                                WM_APP_CHORD_HUD_HIDE,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                }
                HookEvent::MaskWinKey => {
                    hooks::inject_win_key_mask();
                }
                HookEvent::QuitRequested => {
                    let was_running = running.swap(false, Ordering::SeqCst);
                    if was_running {
                        // SAFETY: Posts WM_APP_DAEMON_QUIT to the daemon control window.
                        unsafe {
                            if daemon_hwnd_raw != 0 {
                                let _ = PostMessageW(
                                    HWND(daemon_hwnd_raw as *mut _),
                                    WM_APP_DAEMON_QUIT,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                    break;
                }
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        // Enforce Free Cursor whenever the deadline has elapsed, regardless of whether we woke up
        // via timeout or after processing one or more incoming HookEvents.
        if free_cursor_active.load(Ordering::Relaxed) {
            let now = Instant::now();
            if next_enforce.map(|deadline| now >= deadline).unwrap_or(true) {
                guard.enforce_free_cursor();
                next_enforce =
                    Some(now + Duration::from_millis(hooks::free_cursor_interval_ms()));
            }
        } else {
            next_enforce = None;
            auto_free_cursor_active = false;
        }
    }

    // Unconditional cleanup on any exit path (tray exit, WM_ENDSESSION, or channel disconnect):
    // cancel any active drag and restore rolled, borderless, and tray-hidden windows.
    if let Some(sess) = active_snap_drag.take() {
        sess.cancel();
        hooks::clear_snap_drag_state();
    }
    state.restore_all_rolled_windows();
    state.restore_all_borderless_windows();
    state.restore_all_hidden_windows();
    sync_state_sets(&mut state);
    sync_hidden_windows(&mut state);
}

#[cfg(test)]
mod tests {
    use super::is_known_cli_flag;

    #[test]
    fn known_cli_flags_include_hardened_updater_options() {
        for flag in [
            "--settings",
            "--system",
            "--autostart",
            "--apply-update",
            "--wait-pid",
            "--staged",
            "--target",
            "--sha256",
            "--relaunch-settings",
            "--de-elevate",
            "--",
        ] {
            assert!(is_known_cli_flag(flag), "expected known flag: {flag}");
        }
        assert!(is_known_cli_flag("--SHA256"));
        assert!(!is_known_cli_flag("--unknown-flag"));
        assert!(!is_known_cli_flag(r"C:\path\to\image.png"));
    }
}
