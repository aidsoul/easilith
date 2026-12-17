#![windows_subsystem = "windows"]

mod alt_tab;
mod config;
mod cursor_guard;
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

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError};
use hooks::{
    HookEvent, WM_APP_CAPTURED_HOTKEY, WM_APP_CAPTURED_TRIGGER, WM_APP_DAEMON_QUIT,
    WM_APP_IMAGE_EDITOR_OPEN, WM_APP_LAUNCHER_TOGGLE, WM_APP_OPEN_TRAY_MENU,
    WM_APP_SCREENSHOTS_CHANGED, WM_APP_SNAP_OPEN_MENU, WM_APP_SYNC_FOCUS_PROXY,
};
use ipc::{IpcRequest, IpcResponse, IpcServer, SecuredMutexGuard, WM_APP_IPC_DISPATCH};
use modules::ModuleRegistry;
use secondary_taskbar::WM_APP_SECONDARY_TASKBAR_TOPOLOGY;
use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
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
    RegisterClassW, SetTimer, TranslateMessage, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_HOTKEY, WM_TIMER, WNDCLASSW,
};

/// Bounded capacity prevents unbounded heap growth if high-polling-rate mouse events spike.
const HOOK_CHANNEL_CAPACITY: usize = 64;
const TIMER_RETRY_TRAY: usize = 1;
const TIMER_POST_SHELL_HOOK_REFRESH: usize = 2;
const TRAY_RETRY_FAST_MS: u32 = 1_000;
const TRAY_RETRY_SLOW_MS: u32 = 3_000;
const TRAY_RETRY_SLOWDOWN_AFTER: u32 = 15;
const POST_SHELL_HOOK_SETTLE_MS: u32 = 4_000;
const HOOK_RETRY_BACKOFF_MS: u32 = 3_000;
const MAX_HOOK_REFRESH_RETRIES: u32 = 5;
const EARLY_BOOT_UPTIME_THRESHOLD_MS: u64 = 120_000;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount64() -> u64;
}

static DAEMON_MSG_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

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
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if let Some(s) = arg.to_str() {
            if s.eq_ignore_ascii_case("--settings") {
                return LaunchMode::Settings;
            }
            if s.eq_ignore_ascii_case("--history") {
                return LaunchMode::History;
            }
            if s.eq_ignore_ascii_case("--shot-region") {
                return LaunchMode::Shot(screenshots::ShotCommand::CaptureRegion);
            }
            if s.eq_ignore_ascii_case("--shot-screen") {
                return LaunchMode::Shot(screenshots::ShotCommand::CaptureScreen);
            }
            if s.eq_ignore_ascii_case("--shot-window") {
                let fg_hwnd = args
                    .next()
                    .and_then(|v| v.to_str()?.parse::<isize>().ok())
                    .unwrap_or(0);
                return LaunchMode::Shot(screenshots::ShotCommand::CaptureActiveWindow {
                    fg_hwnd,
                });
            }
            if s.eq_ignore_ascii_case("--editor") {
                let path = args
                    .next()
                    .filter(|v| !v.is_empty() && !v.to_str().is_some_and(|t| t.starts_with('-')))
                    .map(std::path::PathBuf::from);
                return LaunchMode::Shot(screenshots::ShotCommand::OpenEditor {
                    path,
                    force_open: true,
                });
            }
            if s.eq_ignore_ascii_case("--shot-editor") {
                if let Some(path) = args.next() {
                    return LaunchMode::Shot(screenshots::ShotCommand::OpenEditor {
                        path: Some(std::path::PathBuf::from(path)),
                        force_open: false,
                    });
                }
                continue;
            }
            if s.eq_ignore_ascii_case("--viewer") || s.eq_ignore_ascii_case("--shot-viewer") {
                if let Some(path) = args.next() {
                    return LaunchMode::ImageViewer(std::path::PathBuf::from(path));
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
                return LaunchMode::Toast(ui_common::toast::ToastSpec {
                    title,
                    message,
                    severity,
                    duration_ms,
                    action,
                });
            }
            if s.eq_ignore_ascii_case("--autostart") {
                autostart = true;
                continue;
            }
            if s.starts_with('-') {
                continue;
            }
        }
        // Positional file path (e.g. Windows Explorer "Open with", Default Apps, or drag-onto-exe).
        if !arg.is_empty() {
            return LaunchMode::ImageViewer(std::path::PathBuf::from(arg));
        }
    }
    LaunchMode::Daemon { autostart }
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

/// Hidden `HWND_MESSAGE` control window created on the daemon main thread before any worker,
/// IPC, or hook threads start. Replacing `PostThreadMessageW` with `PostMessageW(daemon_hwnd, ...)`
/// eliminates startup message-queue race conditions and prevents dropped control messages during
/// Win32 modal loops.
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

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("EasilithDaemonMsgWindow"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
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

unsafe extern "system" fn daemon_msg_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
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
        LaunchMode::Settings => return settings_ui::run_settings_process(),
        LaunchMode::History => return settings_ui::run_history_process(),
        LaunchMode::ImageViewer(path) => return image_viewer::run_viewer_process(path),
        LaunchMode::Shot(cmd) => return screenshots::run_shot_process(cmd),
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

    let initial_cfg = config::AppConfig::load_or_default("config.toml");
    let shared_cfg = Arc::new(RwLock::new(initial_cfg));

    // Create the hidden HWND_MESSAGE control window on the main thread first so the thread message
    // queue is guaranteed to exist before any worker/IPC/hook threads post control messages.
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
    let mut modules = ModuleRegistry::start(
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

    // At Windows logon (`HKCU\...\Run` or Task Scheduler `<LogonTrigger>`), `explorer.exe` may
    // not have created `Shell_TrayWnd` yet. Never fail daemon startup if tray registration fails;
    // retry via a temporary timer until Explorer is ready, then stop the timer (0.0% idle CPU).
    let mut tray = if tray::is_shell_taskbar_ready() {
        tray::TrayController::new(daemon_hwnd).ok()
    } else {
        None
    };
    let mut tray_retry_attempts: u32 = 0;
    let mut hook_refresh_retries: u32 = 0;

    unsafe {
        if tray.is_none() {
            let _ = SetTimer(daemon_hwnd, TIMER_RETRY_TRAY, TRAY_RETRY_FAST_MS, None);
        } else if launched_at_logon || modules.has_missing_hooks(&shared_cfg) {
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
                        continue;
                    }
                    WM_APP_OPEN_SETTINGS => {
                        tray::open_or_spawn_settings(&ipc_server);
                        continue;
                    }
                    WM_APP_OPEN_HISTORY => {
                        screenshots::open_or_spawn_history();
                        continue;
                    }
                    WM_APP_IMAGE_EDITOR_OPEN => {
                        if let Ok(cfg) = shared_cfg.read().map(|c| c.clone()) {
                            if cfg.enable_image_editor_module {
                                screenshots::spawn_editor_standalone(&cfg);
                            }
                        }
                        continue;
                    }
                    WM_APP_IPC_DISPATCH => {
                        handle_ipc_requests(
                            &ipc_server,
                            &mut modules,
                            &shared_cfg,
                            &free_cursor_active,
                            &hidden_window_count,
                            &borderless_windows,
                        );
                        continue;
                    }
                    WM_APP_CAPTURED_HOTKEY => {
                        let modifiers = (msg.wParam.0 & 0xFF) as u8;
                        let vk = (msg.lParam.0 & 0xFFFF) as u16;
                        let _ = ipc_server.send(IpcResponse::InputCapturedHotkey { modifiers, vk });
                        modules.reconcile_hooks_only(&shared_cfg);
                        continue;
                    }
                    WM_APP_CAPTURED_TRIGGER => {
                        let packed = msg.wParam.0 as u32;
                        let _ = ipc_server.send(IpcResponse::InputCapturedTrigger { packed });
                        modules.reconcile_hooks_only(&shared_cfg);
                        continue;
                    }
                    WM_APP_SYNC_FOCUS_PROXY => {
                        let active = msg.wParam.0 != 0;
                        let module_enabled = shared_cfg
                            .read()
                            .map(|c| c.enable_free_cursor_module)
                            .unwrap_or(true);
                        modules.sync_focus_proxy(active, module_enabled);
                        continue;
                    }
                    WM_HOTKEY => {
                        modules.dispatch_wm_hotkey(msg.wParam.0 as i32, &shared_cfg);
                        continue;
                    }
                    WM_APP_SCREENSHOTS_CHANGED => {
                        let _ = ipc_server.send(IpcResponse::ScreenshotsHistoryChanged);
                        continue;
                    }
                    WM_APP_LAUNCHER_TOGGLE => {
                        modules.toggle_launcher();
                        continue;
                    }
                    WM_APP_SNAP_OPEN_MENU => {
                        window_snap::open_action_menu_from_pending(
                            &compact_borderless_windows,
                            &rolled_windows,
                            &hook_tx,
                        );
                        continue;
                    }
                    WM_APP_SECONDARY_TASKBAR_TOPOLOGY => {
                        modules.reconcile_hooks_only(&shared_cfg);
                        if ipc_server.is_client_connected() {
                            if let Ok(cfg) = shared_cfg.read().map(|c| c.clone()) {
                                let borderless_count =
                                    borderless_windows.read().map(|s| s.len()).unwrap_or(0);
                                let snapshot = modules.snapshot(
                                    &cfg,
                                    free_cursor_active.load(Ordering::Relaxed),
                                    hidden_window_count.load(Ordering::Relaxed),
                                    borderless_count,
                                );
                                let _ = ipc_server.send(IpcResponse::RuntimeState {
                                    config: cfg,
                                    modules: snapshot,
                                });
                            }
                        }
                        continue;
                    }
                    WM_TIMER => {
                        match msg.wParam.0 {
                            TIMER_RETRY_TRAY => {
                                if tray.is_none() {
                                    if tray::is_shell_taskbar_ready() {
                                        if let Ok(ctrl) = tray::TrayController::new(daemon_hwnd) {
                                            tray = Some(ctrl);
                                            let _ = KillTimer(daemon_hwnd, TIMER_RETRY_TRAY);
                                            hook_refresh_retries = 0;
                                            let _ = SetTimer(
                                                daemon_hwnd,
                                                TIMER_POST_SHELL_HOOK_REFRESH,
                                                POST_SHELL_HOOK_SETTLE_MS,
                                                None,
                                            );
                                            ipc::trim_process_working_set();
                                            continue;
                                        }
                                    }
                                    tray_retry_attempts = tray_retry_attempts.saturating_add(1);
                                    if tray_retry_attempts == TRAY_RETRY_SLOWDOWN_AFTER {
                                        let _ = SetTimer(
                                            daemon_hwnd,
                                            TIMER_RETRY_TRAY,
                                            TRAY_RETRY_SLOW_MS,
                                            None,
                                        );
                                    }
                                } else {
                                    let _ = KillTimer(daemon_hwnd, TIMER_RETRY_TRAY);
                                }
                            }
                            TIMER_POST_SHELL_HOOK_REFRESH => {
                                let _ = KillTimer(daemon_hwnd, TIMER_POST_SHELL_HOOK_REFRESH);
                                modules.reinstall_hooks_after_shell_ready(&shared_cfg);
                                if modules.has_missing_hooks(&shared_cfg)
                                    && hook_refresh_retries < MAX_HOOK_REFRESH_RETRIES
                                {
                                    hook_refresh_retries += 1;
                                    let _ = SetTimer(
                                        daemon_hwnd,
                                        TIMER_POST_SHELL_HOOK_REFRESH,
                                        HOOK_RETRY_BACKOFF_MS,
                                        None,
                                    );
                                } else {
                                    ipc::trim_process_working_set();
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }
                    WM_APP_DAEMON_QUIT => {
                        PostQuitMessage(0);
                        continue;
                    }
                    _ => {}
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe {
        let _ = KillTimer(daemon_hwnd, TIMER_RETRY_TRAY);
        let _ = KillTimer(daemon_hwnd, TIMER_POST_SHELL_HOOK_REFRESH);
    }
    tray::close_open_windows();
    window_snap::close_open_menu();
    ui_common::toast::close_active_toast();
    screenshots::shutdown_active_capture();
    screenshots::close_editor_windows_async();
    image_viewer::close_active_windows_async();
    drop(tray);
    drop(ipc_server);
    running.store(false, Ordering::SeqCst);
    // Wake the worker if it is blocked in `rx.recv()` (e.g. external WM_QUIT on Windows logoff).
    let _ = hook_tx.send_timeout(HookEvent::QuitRequested, Duration::from_millis(200));
    let _ = worker_handle.join();
    drop(modules);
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
                if autostart_changed {
                    if let Err(err) = config::sync_autostart(new_cfg.run_at_startup) {
                        let snapshot = take_snapshot(modules, &prev_cfg);
                        let _ = ipc_server.send(IpcResponse::ApplyResult {
                            ok: false,
                            error: Some(format!("Ошибка обновления автозагрузки: {}", err)),
                            modules: snapshot,
                        });
                        continue;
                    }
                }

                if let Err(err) = new_cfg.save("config.toml") {
                    if autostart_changed {
                        let _ = config::sync_autostart(prev_cfg.run_at_startup);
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
                HookEvent::SnapDragEnd => {
                    active_snap_drag = None;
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
                    drop(active_snap_drag.take());
                    let was_running = running.swap(false, Ordering::SeqCst);
                    state.restore_all_rolled_windows();
                    state.restore_all_hidden_windows();
                    hidden_window_count.store(0, Ordering::Relaxed);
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
}
