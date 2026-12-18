#![windows_subsystem = "windows"]

mod alt_tab;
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
mod screenshots;
mod secondary_taskbar;
mod settings_ui;
mod shortcuts;
mod storage;
mod tray;
mod ui_common;
mod window_filter;
mod window_memory;
mod window_ops;
mod window_snap;

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};
use hooks::{
    HookEvent, WM_APP_CAPTURED_HOTKEY, WM_APP_CAPTURED_TRIGGER, WM_APP_DAEMON_QUIT,
    WM_APP_IMAGE_EDITOR_OPEN, WM_APP_LAUNCHER_TOGGLE, WM_APP_OPEN_TRAY_MENU,
    WM_APP_SCREENSHOTS_CHANGED, WM_APP_SNAP_OPEN_MENU, WM_APP_SYNC_FOCUS_PROXY,
};
use ipc::{IpcRequest, IpcResponse, IpcServer, SecuredMutexGuard, WM_APP_IPC_DISPATCH};
use modules::ModuleRegistry;
use secondary_taskbar::WM_APP_SECONDARY_TASKBAR_TOPOLOGY;
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    Arc, RwLock,
};
use std::thread;
use std::time::{Duration, Instant};
use tray::{WM_APP_OPEN_HISTORY, WM_APP_OPEN_SETTINGS};
use windows::core::{w, Error, HRESULT};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetForegroundWindow, GetMessageW, IsWindow, KillTimer, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SetTimer, TranslateMessage, MSG, WM_HOTKEY, WM_TIMER,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

/// Bounded capacity prevents unbounded heap growth if high-polling-rate mouse events spike.
const HOOK_CHANNEL_CAPACITY: usize = 64;
const TIMER_RETRY_TRAY: usize = 1;
const TIMER_POST_SHELL_HOOK_REFRESH: usize = 2;
const TRAY_RETRY_FAST_MS: u32 = 1_000;
const TRAY_RETRY_SLOW_MS: u32 = 3_000;
const TRAY_RETRY_SLOWDOWN_AFTER: u32 = 15;
const POST_SHELL_HOOK_SETTLE_MS: u32 = 4_000;
const BROADCAST_HOOK_SETTLE_MS: u32 = 1_000;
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

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount64() -> u64;
}

static DAEMON_MSG_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static END_SESSION_PENDING: AtomicBool = AtomicBool::new(false);

enum LaunchMode {
    Daemon { autostart: bool },
    Settings,
    History,
    ImageViewer(std::path::PathBuf),
    Shot(screenshots::ShotCommand),
    Toast(ui_common::toast::ToastSpec),
}

fn parse_launch_mode() -> LaunchMode {
    let mut autostart = false;
    let mut log_enabled = false;
    let mut mode: Option<LaunchMode> = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if let Some(s) = arg.to_str() {
            if s.eq_ignore_ascii_case("--log") {
                log_enabled = true;
                continue;
            }
            if s.eq_ignore_ascii_case("--autostart") {
                autostart = true;
                continue;
            }
            if mode.is_none() {
                if s.eq_ignore_ascii_case("--settings") {
                    mode = Some(LaunchMode::Settings);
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
                    let fg_hwnd = args
                        .next()
                        .and_then(|v| v.to_str()?.parse::<isize>().ok())
                        .unwrap_or(0);
                    mode = Some(LaunchMode::Shot(
                        screenshots::ShotCommand::CaptureActiveWindow { fg_hwnd },
                    ));
                    continue;
                }
                if s.eq_ignore_ascii_case("--shot-pin") {
                    let path = match args.next() {
                        Some(v) if v.to_str().is_some_and(|t| t.eq_ignore_ascii_case("--log")) => {
                            log_enabled = true;
                            None
                        }
                        Some(v)
                            if !v.is_empty()
                                && !v.to_str().is_some_and(|t| t.starts_with('-')) =>
                        {
                            Some(std::path::PathBuf::from(v))
                        }
                        _ => None,
                    };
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
                if s.eq_ignore_ascii_case("--editor") {
                    let path = args
                        .next()
                        .filter(|v| !v.is_empty() && !v.to_str().is_some_and(|t| t.starts_with('-')))
                        .map(std::path::PathBuf::from);
                    mode = Some(LaunchMode::Shot(screenshots::ShotCommand::OpenEditor {
                        path,
                        force_open: true,
                    }));
                    continue;
                }
                if s.eq_ignore_ascii_case("--shot-editor") {
                    if let Some(path) = args.next() {
                        mode = Some(LaunchMode::Shot(screenshots::ShotCommand::OpenEditor {
                            path: Some(std::path::PathBuf::from(path)),
                            force_open: false,
                        }));
                    }
                    continue;
                }
                if s.eq_ignore_ascii_case("--viewer") || s.eq_ignore_ascii_case("--shot-viewer") {
                    if let Some(path) = args.next() {
                        mode = Some(LaunchMode::ImageViewer(std::path::PathBuf::from(path)));
                    }
                    continue;
                }
                if s.eq_ignore_ascii_case("--toast") {
                    let severity = args
                        .next()
                        .and_then(|v| v.to_str().map(ui_common::toast::ToastSeverity::from_arg))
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
                    }));
                    continue;
                }
            }
            if s.starts_with('-') {
                continue;
            }
        }
        // Positional file path (e.g. Windows Explorer "Open with", Default Apps, or drag-onto-exe).
        if mode.is_none() && !arg.is_empty() {
            mode = Some(LaunchMode::ImageViewer(std::path::PathBuf::from(arg)));
        }
    }
    if log_enabled {
        diag_log::enable_file_logging();
    }
    mode.unwrap_or(LaunchMode::Daemon { autostart })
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
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(daemon_msg_wnd_proc),
                    hInstance: hinstance,
                    lpszClassName: class_name,
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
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
    tray: Option<tray::TrayController>,
    ipc_server: Option<IpcServer>,
    modules: Option<ModuleRegistry>,
    worker_handle: Option<thread::JoinHandle<()>>,
    running: Arc<AtomicBool>,
    hook_tx: Sender<HookEvent>,
    shutdown_done: bool,
}

impl DaemonRuntime {
    /// Idempotent synchronous shutdown used both on normal exit and inside `WM_ENDSESSION`
    /// so Windows never terminates the daemon before hidden/rolled/borderless windows are
    /// restored and SQLite WAL checkpoints (`windows.db`, `launcher.db`) complete.
    fn shutdown_all(&mut self) {
        if self.shutdown_done {
            return;
        }
        self.shutdown_done = true;

        // SAFETY: Runs on the daemon main UI thread that owns `daemon_hwnd` and popup HWNDs.
        unsafe {
            let _ = KillTimer(self.daemon_hwnd, TIMER_RETRY_TRAY);
            let _ = KillTimer(self.daemon_hwnd, TIMER_POST_SHELL_HOOK_REFRESH);
        }
        tray::close_open_windows();
        window_snap::close_open_menu();
        ui_common::toast::close_active_toast();
        screenshots::shutdown_active_capture();
        screenshots::close_editor_windows_async();
        image_viewer::close_active_windows_async();
        let _ = self.tray.take();
        let _ = self.ipc_server.take();
        self.running.store(false, Ordering::SeqCst);
        // Wake the worker if blocked in `rx.recv()` so it runs full window restoration and exits.
        let _ = self
            .hook_tx
            .send_timeout(HookEvent::QuitRequested, Duration::from_millis(200));
        if let Some(handle) = self.worker_handle.take() {
            let _ = handle.join();
        }
        // Dropping `ModuleRegistry` unloads active modules, restores secondary taskbar alpha,
        // and joins SQLite workers (flushing pending writes + `PRAGMA wal_checkpoint(TRUNCATE)`).
        let _ = self.modules.take();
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
                    if let Ok(mut slot) = cell.try_borrow_mut() {
                        if let Some(rt) = slot.as_mut() {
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

fn main() -> windows::core::Result<()> {
    // SAFETY: Must be called before any HWND creation or monitor queries in all launch modes
    // so Windows does not virtualize DPI coordinates across heterogeneous monitors.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Single binary, multi-mode architecture:
    // - `Easilith.exe --settings`: Ephemeral Settings UI process that exits completely when closed.
    // - `Easilith.exe --shot-*`: Ephemeral screenshot capture/overlay/editor/viewer process so
    //   D3D11/DXGI/WinRT/GPU driver DLLs and GDI+ never stay loaded in the background daemon.
    // - `Easilith.exe`: Ultra-lightweight pure Win32 background daemon (target 3–6 MB RAM, 0% CPU).
    let autostart_launch = match parse_launch_mode() {
        LaunchMode::Settings => {
            ui_common::enable_dark_menus_for_process();
            return settings_ui::run_settings_process();
        }
        LaunchMode::History => {
            ui_common::enable_dark_menus_for_process();
            return settings_ui::run_history_process();
        }
        LaunchMode::ImageViewer(path) => {
            ui_common::enable_dark_menus_for_process();
            return image_viewer::run_viewer_process(path);
        }
        LaunchMode::Shot(cmd) => {
            ui_common::enable_dark_menus_for_process();
            return screenshots::run_shot_process(cmd);
        }
        LaunchMode::Toast(spec) => {
            ui_common::toast::run_toast_blocking(spec);
            return Ok(());
        }
        LaunchMode::Daemon { autostart } => autostart,
    };
    let launched_at_logon = autostart_launch || is_early_boot_session();

    let Some(_instance_guard) = SecuredMutexGuard::acquire("Local\\EasilithSingleInstanceMutex")
    else {
        return Ok(());
    };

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
    let borderless_windows = Arc::new(RwLock::new(HashSet::<isize>::new()));
    let compact_borderless_windows = Arc::new(RwLock::new(HashSet::<isize>::new()));
    let rolled_windows = Arc::new(RwLock::new(HashSet::<isize>::new()));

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

    END_SESSION_PENDING.store(false, Ordering::SeqCst);
    DAEMON_RUNTIME.with(|cell| {
        *cell.borrow_mut() = Some(DaemonRuntime {
            daemon_hwnd,
            tray,
            ipc_server: Some(ipc_server),
            modules: Some(modules),
            worker_handle: Some(worker_handle),
            running: Arc::clone(&running),
            hook_tx: hook_tx.clone(),
            shutdown_done: false,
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
                        tray::open_tray_menu(
                            anchor_x,
                            anchor_y,
                            daemon_hwnd,
                            &shared_cfg,
                            &free_cursor_active,
                            &borderless_windows,
                            &hidden_window_count,
                            &hook_tx,
                        );
                    }
                    WM_APP_OPEN_SETTINGS => {
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow().as_ref() {
                                if let Some(ipc_server) = rt.ipc_server.as_ref() {
                                    tray::open_or_spawn_settings(ipc_server);
                                }
                            }
                        });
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
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow_mut().as_mut() {
                                if let (Some(ipc_server), Some(modules)) =
                                    (rt.ipc_server.as_ref(), rt.modules.as_mut())
                                {
                                    handle_ipc_requests(
                                        ipc_server,
                                        modules,
                                        &shared_cfg,
                                        &free_cursor_active,
                                        &hidden_window_count,
                                        &borderless_windows,
                                    );
                                }
                            }
                        });
                    }
                    WM_APP_CAPTURED_HOTKEY => {
                        let modifiers = (msg.wParam.0 & 0xFF) as u8;
                        let vk = (msg.lParam.0 & 0xFFFF) as u16;
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow_mut().as_mut() {
                                if let Some(ipc_server) = rt.ipc_server.as_ref() {
                                    let _ = ipc_server
                                        .send(IpcResponse::InputCapturedHotkey { modifiers, vk });
                                }
                                if let Some(modules) = rt.modules.as_mut() {
                                    modules.reconcile_hooks_only(&shared_cfg);
                                }
                            }
                        });
                    }
                    WM_APP_CAPTURED_TRIGGER => {
                        let packed = msg.wParam.0 as u32;
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow_mut().as_mut() {
                                if let Some(ipc_server) = rt.ipc_server.as_ref() {
                                    let _ = ipc_server
                                        .send(IpcResponse::InputCapturedTrigger { packed });
                                }
                                if let Some(modules) = rt.modules.as_mut() {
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
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow_mut().as_mut() {
                                if let Some(modules) = rt.modules.as_mut() {
                                    modules.sync_focus_proxy(active, module_enabled);
                                }
                            }
                        });
                    }
                    WM_HOTKEY => {
                        let hotkey_id = msg.wParam.0 as i32;
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow().as_ref() {
                                if let Some(modules) = rt.modules.as_ref() {
                                    modules.dispatch_wm_hotkey(hotkey_id, &shared_cfg);
                                }
                            }
                        });
                    }
                    WM_APP_SCREENSHOTS_CHANGED => {
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow().as_ref() {
                                if let Some(ipc_server) = rt.ipc_server.as_ref() {
                                    let _ = ipc_server.send(IpcResponse::ScreenshotsHistoryChanged);
                                }
                            }
                        });
                    }
                    WM_APP_LAUNCHER_TOGGLE => {
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow().as_ref() {
                                if let Some(modules) = rt.modules.as_ref() {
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
                    WM_APP_SECONDARY_TASKBAR_TOPOLOGY => {
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow_mut().as_mut() {
                                if let Some(modules) = rt.modules.as_mut() {
                                    modules.reconcile_hooks_only(&shared_cfg);
                                    if let Some(ipc_server) = rt.ipc_server.as_ref() {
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
                    WM_APP_TASKBAR_CREATED => {
                        // Explorer restarted: close stale tray popup, recreate tray icon,
                        // invalidate monitor topology cache, and reinstall low-level hooks.
                        tray::close_tray_popup();
                        DAEMON_RUNTIME.with(|cell| {
                            if let Some(rt) = cell.borrow_mut().as_mut() {
                                let _ = rt.tray.take();
                            }
                        });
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
                                if let Some(rt) = cell.borrow_mut().as_mut() {
                                    rt.tray = Some(ctrl);
                                }
                            });
                            true
                        } else {
                            false
                        };

                        if tray_ok {
                            let _ = KillTimer(daemon_hwnd, TIMER_RETRY_TRAY);
                            tray_retry_attempts = 0;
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
                            if let Some(rt) = cell.borrow_mut().as_mut() {
                                if let Some(modules) = rt.modules.as_mut() {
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

                        if is_power_resume {
                            let need_tray_retry = DAEMON_RUNTIME.with(|cell| {
                                cell.borrow()
                                    .as_ref()
                                    .is_some_and(|rt| rt.tray.is_none() && !rt.shutdown_done)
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
                                if let Some(rt) = cell.borrow_mut().as_mut() {
                                    if let Some(modules) = rt.modules.as_mut() {
                                        modules.reinstall_hooks_after_shell_ready(&shared_cfg);
                                        return modules.has_missing_hooks(&shared_cfg);
                                    }
                                }
                                false
                            });
                            last_hook_recovery = Some(now);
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
                                cell.borrow()
                                    .as_ref()
                                    .is_some_and(|rt| rt.tray.is_none() && !rt.shutdown_done)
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
                                            if let Some(rt) = cell.borrow_mut().as_mut() {
                                                rt.tray = Some(ctrl);
                                            }
                                        });
                                        let _ = KillTimer(daemon_hwnd, TIMER_RETRY_TRAY);
                                        tray_retry_attempts = 0;
                                        hook_refresh_retries = 0;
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
                                if let Some(rt) = cell.borrow_mut().as_mut() {
                                    if let Some(modules) = rt.modules.as_mut() {
                                        modules.reinstall_hooks_after_shell_ready(&shared_cfg);
                                        return modules.has_missing_hooks(&shared_cfg);
                                    }
                                }
                                false
                            });
                            last_hook_recovery = Some(Instant::now());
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
                    DAEMON_RUNTIME.with(|cell| {
                        if let Some(rt) = cell.borrow_mut().as_mut() {
                            rt.shutdown_all();
                        }
                    });
                    PostQuitMessage(0);
                    break;
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if END_SESSION_PENDING.load(Ordering::SeqCst) {
                DAEMON_RUNTIME.with(|cell| {
                    if let Some(rt) = cell.borrow_mut().as_mut() {
                        rt.shutdown_all();
                    }
                });
                PostQuitMessage(0);
                break;
            }
        }
    }

    DAEMON_RUNTIME.with(|cell| {
        if let Some(mut rt) = cell.borrow_mut().take() {
            rt.shutdown_all();
        }
    });
    drop(control_window);

    Ok(())
}

fn handle_ipc_requests(
    ipc_server: &IpcServer,
    modules: &mut ModuleRegistry,
    shared_cfg: &Arc<RwLock<config::AppConfig>>,
    free_cursor_active: &Arc<AtomicBool>,
    hidden_window_count: &Arc<AtomicUsize>,
    borderless_windows: &Arc<RwLock<HashSet<isize>>>,
) {
    let take_snapshot = |modules: &ModuleRegistry, cfg: &config::AppConfig| {
        let borderless_count = borderless_windows.read().map(|s| s.len()).unwrap_or(0);
        modules.snapshot(
            cfg,
            free_cursor_active.load(Ordering::Relaxed),
            hidden_window_count.load(Ordering::Relaxed),
            borderless_count,
        )
    };

    for req in ipc_server.drain_requests() {
        match req {
            IpcRequest::GetRuntimeState => {
                let config = shared_cfg
                    .read()
                    .map(|c| c.clone())
                    .unwrap_or_default();
                let snapshot = take_snapshot(modules, &config);
                let _ = ipc_server.send(IpcResponse::RuntimeState {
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

                let autostart_changed = new_cfg.run_at_startup != prev_cfg.run_at_startup;
                let elevated = ipc::is_process_elevated();
                if autostart_changed {
                    if new_cfg.run_at_startup {
                        if let Err(err) = config::validate_autostart_location() {
                            let snapshot = take_snapshot(modules, &prev_cfg);
                            let _ = ipc_server.send(IpcResponse::ApplyResult {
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
                            let snapshot = take_snapshot(modules, &prev_cfg);
                            let _ = ipc_server.send(IpcResponse::ApplyResult {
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
                    let snapshot = take_snapshot(modules, &prev_cfg);
                    let _ = ipc_server.send(IpcResponse::ApplyResult {
                        ok: false,
                        error: Some(format!("Ошибка сохранения config.toml: {}", err)),
                        modules: snapshot,
                    });
                    continue;
                }

                if let Ok(mut guard) = shared_cfg.write() {
                    *guard = new_cfg.clone();
                }
                modules.reconcile(shared_cfg, free_cursor_active);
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

                let snapshot = take_snapshot(modules, &new_cfg);
                let _ = ipc_server.send(IpcResponse::ApplyResult {
                    ok: true,
                    error: None,
                    modules: snapshot,
                });
            }
            IpcRequest::BeginInputCapture(kind) => {
                hooks::begin_input_capture(kind);
                modules.reconcile_hooks_only(shared_cfg);
            }
            IpcRequest::CancelInputCapture => {
                hooks::cancel_input_capture();
                modules.reconcile_hooks_only(shared_cfg);
            }
            IpcRequest::ClientDisconnected => {
                hooks::cancel_input_capture();
                modules.reconcile_hooks_only(shared_cfg);
                ipc::trim_process_working_set();
            }
            IpcRequest::ClearWindowMemory => {
                let cleared_count = window_memory::clear_saved_history_and_count();
                let _ = ipc_server.send(IpcResponse::WindowHistoryCleared { cleared_count });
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
                let indexed_count = modules.rebuild_launcher_index();
                let _ = ipc_server.send(IpcResponse::LauncherIndexRebuilt { indexed_count });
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
                        hidden_window_count.store(state.hidden_count(), Ordering::Relaxed);
                    } else if cmd == hotkeys::CommandAction::ToggleBorderlessFullscreen {
                        sync_state_sets(&mut state);
                    }
                }
                HookEvent::ToggleBorderlessWindow(raw_hwnd) => {
                    if raw_hwnd != 0 {
                        let _ = state.toggle_borderless(HWND(raw_hwnd as *mut _));
                        sync_state_sets(&mut state);
                    }
                }
                HookEvent::RestoreHiddenWindows => {
                    state.restore_all_hidden_windows();
                    hidden_window_count.store(0, Ordering::Relaxed);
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
                                window_snap::request_open_action_menu(
                                    daemon_hwnd_raw,
                                    target,
                                    x,
                                    y,
                                );
                            }
                        }
                        other => {
                            if let Some(target) = window_snap::target_window_at_point(x, y) {
                                execute_snap_action(other, target, &mut state);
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
                    }
                }
                HookEvent::SnapDragCancel => {
                    if let Some(sess) = active_snap_drag.take() {
                        sess.cancel();
                    }
                }
                HookEvent::SnapActionOnWindow { action, hwnd_raw } => {
                    if hwnd_raw != 0 {
                        let act = config::SnapMouseAction::from_u8(action);
                        execute_snap_action(act, HWND(hwnd_raw as *mut _), &mut state);
                    }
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
        }
    }

    // Unconditional cleanup on any exit path (tray exit, WM_ENDSESSION, or channel disconnect):
    // cancel any active drag and restore rolled, borderless, and tray-hidden windows.
    drop(active_snap_drag.take());
    state.restore_all_rolled_windows();
    state.restore_all_borderless_windows();
    state.restore_all_hidden_windows();
    sync_state_sets(&mut state);
    hidden_window_count.store(0, Ordering::Relaxed);
}
