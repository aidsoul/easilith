mod capture;
mod countdown;
pub(crate) mod editor;
pub mod history;
pub(crate) mod io;
mod ocr;
mod overlay;
mod pin;
pub use pin::{query_pins_status, set_all_pins_click_through};
mod preview;
mod qr;
mod scrolling;
mod window_map;

use crate::config::AppConfig;
use crate::hooks::WM_APP_SCREENSHOTS_CHANGED;
use crate::hotkeys::CommandAction;
use crate::ipc;
use crate::monitors::{
    get_monitor_at_cursor, get_monitor_at_point, get_monitor_for_window, get_primary_monitor,
};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::thread;
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, IShellItemArray, FOS_ALLOWMULTISELECT,
    FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetForegroundWindow, GetWindowThreadProcessId, HWND_MESSAGE,
    PostMessageW, WM_CLOSE,
};

pub(super) const SHOT_CAPTURE_MUTEX: &str = "Local\\EasilithShotCaptureMutex";
pub(super) const SHOT_EDITOR_MUTEX: &str = "Local\\EasilithShotEditorMutex";

static ACTIVE_OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static DAEMON_NOTIFY_HWND: AtomicIsize = AtomicIsize::new(0);

pub enum ShotCommand {
    CaptureRegion,
    CaptureScreen,
    CaptureActiveWindow { fg_hwnd: isize },
    CapturePin,
    PinFile { path: PathBuf },
    CaptureOcr,
    CaptureQr,
    CaptureScrolling,
    ColorPicker,
    OpenEditor { path: Option<PathBuf>, force_open: bool },
}

#[inline]
pub fn set_daemon_notify_hwnd(raw: isize) {
    DAEMON_NOTIFY_HWND.store(raw, Ordering::Release);
}

#[inline]
pub(crate) fn find_history_window() -> HWND {
    unsafe {
        FindWindowW(w!("EasilithScreenshotHistoryWindow"), PCWSTR::null()).unwrap_or_default()
    }
}

#[inline]
pub fn notify_history_window_refresh() {
    let history_hwnd = find_history_window();
    if !history_hwnd.0.is_null() {
        unsafe {
            let _ = PostMessageW(
                history_hwnd,
                history::WM_APP_HISTORY_REFRESH,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

#[inline]
pub(crate) fn notify_screenshots_history_changed() {
    let raw = DAEMON_NOTIFY_HWND.load(Ordering::Acquire);
    let target = if raw != 0 {
        HWND(raw as *mut _)
    } else {
        unsafe {
            FindWindowExW(
                HWND::default(),
                HWND::default(),
                w!("EasilithDaemonMsgWindow"),
                PCWSTR::null(),
            )
            .ok()
            .filter(|h| !h.0.is_null())
            .or_else(|| {
                FindWindowExW(
                    HWND_MESSAGE,
                    HWND::default(),
                    w!("EasilithDaemonMsgWindow"),
                    PCWSTR::null(),
                )
                .ok()
                .filter(|h| !h.0.is_null())
            })
            .unwrap_or_default()
        }
    };
    if !target.0.is_null() {
        unsafe {
            let _ = PostMessageW(target, WM_APP_SCREENSHOTS_CHANGED, WPARAM(0), LPARAM(0));
        }
    }

    notify_history_window_refresh();
}

#[inline]
pub(crate) fn set_active_overlay_hwnd(raw: isize) {
    ACTIVE_OVERLAY_HWND.store(raw, Ordering::Release);
}

pub(crate) fn close_windows_by_class(class_name: PCWSTR) -> bool {
    let mut targets = Vec::new();
    let mut after = HWND::default();
    for _ in 0..128 {
        let Ok(hwnd) = (unsafe {
            FindWindowExW(HWND::default(), after, class_name, PCWSTR::null())
        }) else {
            break;
        };
        if hwnd.0.is_null() || hwnd == after {
            break;
        }
        targets.push(hwnd);
        after = hwnd;
    }
    let found_any = !targets.is_empty();
    for hwnd in targets {
        unsafe {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    found_any
}

/// Non-blocking close signal posted to any active overlay or preview popup across ephemeral
/// child processes when the screenshots module is toggled off or daemon shuts down.
pub fn close_active_windows_async() {
    let raw = ACTIVE_OVERLAY_HWND.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(raw as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    let _ = close_windows_by_class(w!("EasilithRegionOverlay"));
    let _ = close_windows_by_class(w!("EasilithScreenshotPreview"));
    let _ = close_windows_by_class(countdown::COUNTDOWN_WINDOW_CLASS);
    let _ = close_windows_by_class(scrolling::SCROLL_HUD_WINDOW_CLASS);
    let _ = close_windows_by_class(scrolling::SCROLL_FRAME_WINDOW_CLASS);
    let _ = close_windows_by_class(pin::PIN_WINDOW_CLASS);
}

/// Returns `true` if an `EasilithAnnotationEditor` window is currently open.
#[inline]
pub fn is_editor_open() -> bool {
    unsafe {
        !FindWindowW(w!("EasilithAnnotationEditor"), PCWSTR::null())
            .unwrap_or_default()
            .0
            .is_null()
    }
}

/// Posts a non-blocking `WM_CLOSE` to all open `EasilithAnnotationEditor` windows across
/// ephemeral child processes when the Image Editor module is disabled or daemon shuts down.
pub fn close_editor_windows_async() {
    let _ = close_windows_by_class(w!("EasilithAnnotationEditor"));
}

/// Cancels any open overlay or preview popup across child processes.
pub fn shutdown_active_capture() {
    close_active_windows_async();
}

fn spawn_shot_child(args: &[&OsStr]) {
    let Ok(exe_path) = crate::ui_common::resolve_app_exe() else {
        return;
    };
    let mut cmd = Command::new(exe_path);
    if crate::diag_log::is_file_logging_enabled() {
        cmd.arg("--log");
    }
    cmd.args(args);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(child) = cmd.spawn() {
        ipc::allow_foreground_for_pid(child.id());
    }
}

/// Attempts to spawn the dedicated `easilith-editor.exe` sibling binary so Task Manager
/// shows the Editor's own executable, title, and icon. Returns `false` if the sibling is missing.
pub fn try_spawn_editor_sibling(path: Option<&Path>, force_open: bool) -> bool {
    let Ok(editor_exe) = crate::ui_common::resolve_editor_exe() else {
        return false;
    };
    let mut cmd = Command::new(editor_exe);
    if !force_open {
        cmd.arg("--shot-editor");
    }
    if crate::diag_log::is_file_logging_enabled() {
        cmd.arg("--log");
    }
    if let Some(p) = path {
        cmd.arg("--").arg(p.as_os_str());
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(child) = cmd.spawn() {
        ipc::allow_foreground_for_pid(child.id());
        true
    } else {
        false
    }
}

/// Grants foreground permission to an existing Screenshot History window, raises it in front
/// of the current foreground window (e.g. Settings), and triggers a disk refresh.
pub(crate) unsafe fn focus_existing_history_window(existing: HWND) {
    if existing.0.is_null() {
        return;
    }
    let mut pid: u32 = 0;
    let _ = GetWindowThreadProcessId(existing, Some(&mut pid));
    if pid != 0 {
        ipc::allow_foreground_for_pid(pid);
    }
    editor::bring_editor_to_front(existing);
    let _ = PostMessageW(
        existing,
        history::WM_APP_HISTORY_REFRESH,
        WPARAM(1),
        LPARAM(0),
    );
}

/// Opens the standalone Screenshot History gallery inside an isolated ephemeral child process
/// (`--history`), or restores, focuses, and refreshes it if already open.
pub fn open_or_spawn_history() {
    let existing = find_history_window();
    if !existing.0.is_null() {
        unsafe {
            focus_existing_history_window(existing);
        }
        return;
    }
    spawn_shot_child(&[OsStr::new("--history")]);
}

/// Opens the standalone Image Editor for an existing image/screenshot file on disk
/// inside the dedicated `easilith-editor.exe` process (falling back to `easilith.exe --shot-editor`).
pub fn spawn_editor_for_file(path: PathBuf, cfg: AppConfig) {
    if !cfg.enable_image_editor_module {
        return;
    }
    if !try_spawn_editor_sibling(Some(&path), false) {
        spawn_shot_child(&[OsStr::new("--shot-editor"), OsStr::new("--"), path.as_os_str()]);
    }
}

/// Spawns the Image Editor for `path` in a fresh `easilith-editor.exe` process (bypassing the
/// module-enabled gate) so Task Manager & Shell display the Editor's own executable and icon.
pub fn spawn_editor_for_file_forced(path: PathBuf) {
    if !try_spawn_editor_sibling(Some(&path), true) {
        spawn_shot_child(&[OsStr::new("--editor"), OsStr::new("--"), path.as_os_str()]);
    }
}

/// Opens the standalone Image Editor without a pre-selected file (`easilith-editor.exe`), loading
/// from clipboard, file picker, or blank canvas according to `AppConfig::image_editor_launch_mode`.
pub fn spawn_editor_standalone(cfg: &AppConfig) {
    if !cfg.enable_image_editor_module {
        return;
    }
    if !try_spawn_editor_sibling(None, true) {
        spawn_shot_child(&[OsStr::new("--editor")]);
    }
}

/// Spawns an isolated ephemeral pinned screenshot window (`--shot-pin <path>`) so any number of
/// screenshots can be pinned on screen concurrently and release 100% RAM individually on close.
pub fn spawn_pin_for_file(path: PathBuf) {
    spawn_shot_child(&[OsStr::new("--shot-pin"), OsStr::new("--"), path.as_os_str()]);
}

/// Raw tightly-packed top-down 32-bit BGRA frame stored exclusively in CPU RAM.
/// All GPU / Direct3D11 / DXGI / WGC COM objects are guaranteed to be dropped before
/// a `CapturedFrame` is returned to the caller.
pub(crate) struct CapturedFrame {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Tightly-packed top-down BGRA bytes (`width * height * 4`), alpha = 255.
    pub(crate) bgra: Vec<u8>,
    /// Virtual desktop coordinates of the captured monitor/window.
    pub(crate) bounds: RECT,
    /// Effective DPI of the monitor where the frame was captured.
    pub(crate) dpi: i32,
}

impl CapturedFrame {
    #[inline]
    pub(crate) fn is_valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self.bgra.len()
                == (self.width as usize)
                    .saturating_mul(self.height as usize)
                    .saturating_mul(4)
    }

    /// Crops a sub-rectangle `(x, y, w, h)` in frame-local pixels strictly in CPU RAM.
    pub(crate) fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Option<Self> {
        if !self.is_valid() || w == 0 || h == 0 {
            return None;
        }
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let cw = w.min(self.width.saturating_sub(x0));
        let ch = h.min(self.height.saturating_sub(y0));
        if cw == 0 || ch == 0 {
            return None;
        }

        let src_stride = (self.width as usize) * 4;
        let dst_stride = (cw as usize) * 4;
        let mut out = vec![0u8; dst_stride * (ch as usize)];
        for row in 0..(ch as usize) {
            let src_off = ((y0 as usize) + row) * src_stride + (x0 as usize) * 4;
            let dst_off = row * dst_stride;
            out[dst_off..dst_off + dst_stride]
                .copy_from_slice(&self.bgra[src_off..src_off + dst_stride]);
        }

        Some(Self {
            width: cw,
            height: ch,
            bgra: out,
            bounds: RECT {
                left: self.bounds.left + x0 as i32,
                top: self.bounds.top + y0 as i32,
                right: self.bounds.left + (x0 + cw) as i32,
                bottom: self.bounds.top + (y0 + ch) as i32,
            },
            dpi: self.dpi,
        })
    }
}

/// Returns `true` while a one-shot screenshot capture or selection overlay process is active.
#[inline]
pub fn is_capture_busy() -> bool {
    ipc::is_named_mutex_held(SHOT_CAPTURE_MUTEX)
}

/// Spawns an isolated ephemeral child process (`--shot-region`, `--shot-screen`, or `--shot-window`)
/// so D3D11/DXGI/WinRT/GPU driver DLLs and capture buffers never load into the resident daemon process.
pub fn spawn_one_shot_capture(action: CommandAction, cfg: AppConfig) {
    if !action.is_screenshot_action() || !cfg.enable_screenshots_module || is_capture_busy() {
        return;
    }

    // Capture foreground HWND immediately before spawning the child process so focus cannot drift.
    let fg_hwnd_raw = unsafe { GetForegroundWindow().0 as isize };

    match action {
        CommandAction::CaptureRegion => {
            spawn_shot_child(&[OsStr::new("--shot-region")]);
        }
        CommandAction::CaptureScreen => {
            spawn_shot_child(&[OsStr::new("--shot-screen")]);
        }
        CommandAction::CaptureActiveWindow => {
            let hwnd_arg = fg_hwnd_raw.to_string();
            spawn_shot_child(&[OsStr::new("--shot-window"), OsStr::new(&hwnd_arg)]);
        }
        CommandAction::CapturePin => {
            spawn_shot_child(&[OsStr::new("--shot-pin")]);
        }
        CommandAction::CaptureOcr => {
            spawn_shot_child(&[OsStr::new("--shot-ocr")]);
        }
        CommandAction::CaptureQr => {
            spawn_shot_child(&[OsStr::new("--shot-qr")]);
        }
        CommandAction::CaptureScrolling => {
            spawn_shot_child(&[OsStr::new("--shot-scroll")]);
        }
        _ => {}
    }
}

struct PendingPreview {
    thumb_w: u32,
    thumb_h: u32,
    thumb_pixels: Vec<u32>,
    orig_w: u32,
    orig_h: u32,
    path: PathBuf,
    monitor_work_rect: RECT,
    monitor_dpi: i32,
    qr_input: Option<qr::QrGrayInput>,
}

enum CaptureOutcome {
    Preview(PendingPreview),
    SavedSilent,
    SaveError(String),
    Aborted,
}

/// Entry point for ephemeral screenshot child processes (`--shot-*`).
/// Captures/overlays/encodes/previews/edits in isolation and exits completely so Windows
/// reclaims 100% of GPU/D3D11/GDI+/RAM working set.
pub fn run_shot_process(cmd: ShotCommand) -> windows::core::Result<()> {
    let cfg = AppConfig::load_or_default("config.toml");

    match cmd {
        ShotCommand::CaptureRegion
        | ShotCommand::CaptureScreen
        | ShotCommand::CaptureActiveWindow { .. } => {
            if !cfg.enable_screenshots_module {
                return Ok(());
            }
            let Some(capture_guard) = ipc::SecuredMutexGuard::acquire(SHOT_CAPTURE_MUTEX) else {
                return Ok(());
            };

            // Dismiss any lingering preview popup from a previous shot before capturing.
            if close_windows_by_class(w!("EasilithScreenshotPreview")) {
                thread::sleep(Duration::from_millis(50));
            }

            let outcome = run_capture_command(cmd, &cfg);
            // Release capture lock and trim freed capture/overlay/D3D11 pages before showing the
            // floating preview or error toast so live Working Set drops immediately.
            drop(capture_guard);
            ipc::trim_process_working_set();

            match outcome {
                CaptureOutcome::Preview(prev) => {
                    preview::run_preview_blocking(
                        prev.thumb_w,
                        prev.thumb_h,
                        prev.thumb_pixels,
                        prev.orig_w,
                        prev.orig_h,
                        prev.path,
                        cfg,
                        prev.monitor_work_rect,
                        prev.monitor_dpi,
                        prev.qr_input,
                    );
                }
                CaptureOutcome::SaveError(err_msg) => {
                    crate::ui_common::toast::run_toast_blocking(
                        crate::ui_common::toast::toast_error(
                            "Ошибка сохранения скриншота",
                            err_msg,
                        )
                        .with_action(crate::ui_common::toast::ToastAction::OpenSettings),
                    );
                }
                CaptureOutcome::SavedSilent | CaptureOutcome::Aborted => {}
            }
            Ok(())
        }
        ShotCommand::CapturePin => {
            if !cfg.enable_screenshots_module {
                return Ok(());
            }
            let Some(capture_guard) = ipc::SecuredMutexGuard::acquire(SHOT_CAPTURE_MUTEX) else {
                return Ok(());
            };
            if close_windows_by_class(w!("EasilithScreenshotPreview")) {
                thread::sleep(Duration::from_millis(50));
            }
            if !countdown::run_capture_delay_countdown(cfg.screenshots_delay_sec) {
                return Ok(());
            }
            let fg_hwnd = unsafe { GetForegroundWindow() };
            let Some(frozen_frame) = capture::capture_virtual_desktop_one_shot() else {
                return Ok(());
            };
            let windows = window_map::collect_visible_windows(frozen_frame.bounds);
            let fallback_fg_stem = window_map::resolve_non_easilith_fg_stem(fg_hwnd);
            let selection = overlay::run_selection_overlay(frozen_frame, windows, fallback_fg_stem);
            drop(capture_guard);
            ipc::trim_process_working_set();

            if let overlay::OverlayResult::Captured { frame, .. } = selection {
                pin::run_pin_from_frame(frame);
            }
            Ok(())
        }
        ShotCommand::PinFile { path } => {
            if !cfg.enable_screenshots_module {
                return Ok(());
            }
            pin::run_pin_from_path(path);
            Ok(())
        }
        ShotCommand::CaptureOcr => {
            if !cfg.enable_screenshots_module {
                return Ok(());
            }
            let Some(capture_guard) = ipc::SecuredMutexGuard::acquire(SHOT_CAPTURE_MUTEX) else {
                return Ok(());
            };
            if close_windows_by_class(w!("EasilithScreenshotPreview")) {
                thread::sleep(Duration::from_millis(50));
            }
            if !countdown::run_capture_delay_countdown(cfg.screenshots_delay_sec) {
                return Ok(());
            }
            let fg_hwnd = unsafe { GetForegroundWindow() };
            let Some(frozen_frame) = capture::capture_virtual_desktop_one_shot() else {
                return Ok(());
            };
            let windows = window_map::collect_visible_windows(frozen_frame.bounds);
            let fallback_fg_stem = window_map::resolve_non_easilith_fg_stem(fg_hwnd);
            let selection = overlay::run_selection_overlay(frozen_frame, windows, fallback_fg_stem);

            let ocr_result = match selection {
                overlay::OverlayResult::Captured { frame, .. } => {
                    let res = ocr::recognize_frame_to_clipboard(&frame);
                    drop(frame);
                    Some(res)
                }
                overlay::OverlayResult::Cancelled => None,
            };
            drop(capture_guard);
            ipc::trim_process_working_set();

            if let Some(res) = ocr_result {
                match res {
                    Ok(0) => {
                        crate::ui_common::toast::run_toast_blocking(
                            crate::ui_common::toast::toast_warning(
                                "OCR: текст не найден",
                                "В выбранной области не удалось обнаружить читаемый текст.",
                            ),
                        );
                    }
                    Ok(chars) => {
                        crate::ui_common::toast::run_toast_blocking(
                            crate::ui_common::toast::toast_success(
                                "Текст скопирован (OCR)",
                                format!("{} симв.", chars),
                            ),
                        );
                    }
                    Err(err_msg) => {
                        crate::ui_common::toast::run_toast_blocking(
                            crate::ui_common::toast::toast_error(
                                "Ошибка распознавания текста",
                                err_msg,
                            ),
                        );
                    }
                }
            }
            Ok(())
        }
        ShotCommand::CaptureQr => {
            if !cfg.enable_screenshots_module {
                return Ok(());
            }
            let Some(capture_guard) = ipc::SecuredMutexGuard::acquire(SHOT_CAPTURE_MUTEX) else {
                return Ok(());
            };
            if close_windows_by_class(w!("EasilithScreenshotPreview")) {
                thread::sleep(Duration::from_millis(50));
            }
            if !countdown::run_capture_delay_countdown(cfg.screenshots_delay_sec) {
                return Ok(());
            }
            let fg_hwnd = unsafe { GetForegroundWindow() };
            let Some(frozen_frame) = capture::capture_virtual_desktop_one_shot() else {
                return Ok(());
            };
            let windows = window_map::collect_visible_windows(frozen_frame.bounds);
            let fallback_fg_stem = window_map::resolve_non_easilith_fg_stem(fg_hwnd);
            let selection = overlay::run_selection_overlay(frozen_frame, windows, fallback_fg_stem);

            let qr_result = match selection {
                overlay::OverlayResult::Captured { frame, .. } => {
                    let res = qr::recognize_frame_to_clipboard(&frame);
                    drop(frame);
                    Some(res)
                }
                overlay::OverlayResult::Cancelled => None,
            };
            drop(capture_guard);
            ipc::trim_process_working_set();

            if let Some(res) = qr_result {
                match res {
                    Ok(None) => {
                        crate::ui_common::toast::run_toast_blocking(
                            crate::ui_common::toast::toast_warning(
                                "QR-код не найден",
                                "В выбранной области не удалось обнаружить QR-код.",
                            ),
                        );
                    }
                    Ok(Some(outcome)) => {
                        let toast = if let Some(url) = outcome.primary_url() {
                            let url_preview = outcome.preview_text_with_limit(72);
                            crate::ui_common::toast::toast_success(
                                "QR-код скопирован",
                                format!("{}\nНажмите, чтобы открыть ссылку", url_preview),
                            )
                            .with_click_url(url)
                            .with_duration_ms(5500)
                        } else {
                            let title = if outcome.count() > 1 {
                                format!("QR-коды скопированы ({})", outcome.count())
                            } else {
                                "QR-код скопирован".to_string()
                            };
                            crate::ui_common::toast::toast_success(title, outcome.preview_text())
                        };
                        crate::ui_common::toast::run_toast_blocking(toast);
                    }
                    Err(err_msg) => {
                        crate::ui_common::toast::run_toast_blocking(
                            crate::ui_common::toast::toast_error(
                                "Ошибка распознавания QR",
                                err_msg,
                            ),
                        );
                    }
                }
            }
            Ok(())
        }
        ShotCommand::CaptureScrolling => {
            if !cfg.enable_screenshots_module {
                return Ok(());
            }
            let Some(capture_guard) = ipc::SecuredMutexGuard::acquire(SHOT_CAPTURE_MUTEX) else {
                return Ok(());
            };
            if close_windows_by_class(w!("EasilithScreenshotPreview")) {
                thread::sleep(Duration::from_millis(50));
            }
            if !countdown::run_capture_delay_countdown(cfg.screenshots_delay_sec) {
                return Ok(());
            }
            let fg_hwnd = unsafe { GetForegroundWindow() };
            let Some(frozen_frame) = capture::capture_virtual_desktop_one_shot() else {
                return Ok(());
            };
            let windows = window_map::collect_visible_windows(frozen_frame.bounds);
            let fallback_fg_stem = window_map::resolve_non_easilith_fg_stem(fg_hwnd);
            let selection = overlay::run_selection_overlay(frozen_frame, windows, fallback_fg_stem);

            let outcome = match selection {
                overlay::OverlayResult::Captured {
                    frame,
                    process_stem,
                    anchor_screen_pt,
                } => match scrolling::run_scrolling_capture(frame) {
                    Some(stitched) => {
                        let mon = get_monitor_at_point(anchor_screen_pt)
                            .or_else(get_monitor_at_cursor)
                            .or_else(get_primary_monitor);
                        let (work_rect, mon_dpi) = mon
                            .map(|m| (m.rc_work, m.dpi as i32))
                            .unwrap_or((stitched.bounds, stitched.dpi));
                        commit_captured_frame(stitched, &process_stem, &cfg, work_rect, mon_dpi)
                    }
                    None => CaptureOutcome::Aborted,
                },
                overlay::OverlayResult::Cancelled => CaptureOutcome::Aborted,
            };
            drop(capture_guard);
            ipc::trim_process_working_set();

            match outcome {
                CaptureOutcome::Preview(prev) => {
                    preview::run_preview_blocking(
                        prev.thumb_w,
                        prev.thumb_h,
                        prev.thumb_pixels,
                        prev.orig_w,
                        prev.orig_h,
                        prev.path,
                        cfg,
                        prev.monitor_work_rect,
                        prev.monitor_dpi,
                        prev.qr_input,
                    );
                }
                CaptureOutcome::SaveError(err_msg) => {
                    crate::ui_common::toast::run_toast_blocking(
                        crate::ui_common::toast::toast_error(
                            "Ошибка сохранения скриншота",
                            err_msg,
                        )
                        .with_action(crate::ui_common::toast::ToastAction::OpenSettings),
                    );
                }
                CaptureOutcome::SavedSilent | CaptureOutcome::Aborted => {}
            }
            Ok(())
        }
        ShotCommand::ColorPicker => {
            let Some(capture_guard) = ipc::SecuredMutexGuard::acquire(SHOT_CAPTURE_MUTEX) else {
                return Ok(());
            };
            if close_windows_by_class(w!("EasilithScreenshotPreview")) {
                thread::sleep(Duration::from_millis(50));
            }
            let Some(frozen_frame) = capture::capture_virtual_desktop_one_shot() else {
                return Ok(());
            };
            let picked = overlay::run_color_picker_overlay(frozen_frame);
            drop(capture_guard);
            ipc::trim_process_working_set();

            if let Some(color_text) = picked {
                crate::ui_common::toast::run_toast_blocking(
                    crate::ui_common::toast::toast_success("Цвет скопирован", color_text),
                );
            }
            Ok(())
        }
        ShotCommand::OpenEditor { path, force_open } => {
            if !force_open && !cfg.enable_image_editor_module {
                return Ok(());
            }
            editor::run_editor_blocking_guarded(path, cfg, force_open);
            Ok(())
        }
    }
}

fn run_capture_command(cmd: ShotCommand, cfg: &AppConfig) -> CaptureOutcome {
    if !countdown::run_capture_delay_countdown(cfg.screenshots_delay_sec) {
        return CaptureOutcome::Aborted;
    }

    match cmd {
        ShotCommand::CaptureScreen => {
            let fg_hwnd = unsafe { GetForegroundWindow() };
            let Some(mon) = get_monitor_at_cursor()
                .or_else(|| get_monitor_for_window(fg_hwnd))
                .or_else(get_primary_monitor)
            else {
                return CaptureOutcome::Aborted;
            };

            let mut cur = windows::Win32::Foundation::POINT::default();
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cur);
            }
            let process_stem = window_map::resolve_process_stem_at_point(cur.x, cur.y, fg_hwnd);

            let Some(frame) = capture::capture_monitor_one_shot(&mon) else {
                crate::diag_log::log_error("screenshots", "capture_monitor_one_shot failed");
                return CaptureOutcome::Aborted;
            };
            commit_captured_frame(frame, &process_stem, cfg, mon.rc_work, mon.dpi as i32)
        }
        ShotCommand::CaptureActiveWindow { fg_hwnd } => {
            let hwnd = if cfg.screenshots_delay_sec > 0 {
                let live_fg = unsafe { GetForegroundWindow() };
                if !live_fg.0.is_null() {
                    live_fg
                } else {
                    HWND(fg_hwnd as *mut _)
                }
            } else if fg_hwnd != 0 {
                HWND(fg_hwnd as *mut _)
            } else {
                unsafe { GetForegroundWindow() }
            };
            if hwnd.0.is_null() {
                return CaptureOutcome::Aborted;
            }
            let process_stem = window_map::resolve_process_stem_for_hwnd(hwnd);
            let mon = get_monitor_for_window(hwnd)
                .or_else(get_monitor_at_cursor)
                .or_else(get_primary_monitor);

            let Some(frame) = capture::capture_window_one_shot(hwnd) else {
                crate::diag_log::log_error("screenshots", "capture_window_one_shot failed");
                return CaptureOutcome::Aborted;
            };
            let (work_rect, mon_dpi) = mon
                .map(|m| (m.rc_work, m.dpi as i32))
                .unwrap_or((frame.bounds, frame.dpi));
            commit_captured_frame(frame, &process_stem, cfg, work_rect, mon_dpi)
        }
        ShotCommand::CaptureRegion => {
            let fg_hwnd = unsafe { GetForegroundWindow() };
            let Some(frozen_frame) = capture::capture_virtual_desktop_one_shot() else {
                crate::diag_log::log_error("screenshots", "capture_virtual_desktop_one_shot failed");
                return CaptureOutcome::Aborted;
            };
            let windows = window_map::collect_visible_windows(frozen_frame.bounds);
            let fallback_fg_stem = window_map::resolve_non_easilith_fg_stem(fg_hwnd);

            match overlay::run_selection_overlay(frozen_frame, windows, fallback_fg_stem) {
                overlay::OverlayResult::Captured {
                    frame,
                    process_stem,
                    anchor_screen_pt,
                } => {
                    let mon = get_monitor_at_point(anchor_screen_pt)
                        .or_else(get_monitor_at_cursor)
                        .or_else(get_primary_monitor);
                    let (work_rect, mon_dpi) = mon
                        .map(|m| (m.rc_work, m.dpi as i32))
                        .unwrap_or((frame.bounds, frame.dpi));
                    commit_captured_frame(frame, &process_stem, cfg, work_rect, mon_dpi)
                }
                overlay::OverlayResult::Cancelled => CaptureOutcome::Aborted,
            }
        }
        ShotCommand::CapturePin
        | ShotCommand::PinFile { .. }
        | ShotCommand::CaptureOcr
        | ShotCommand::CaptureQr
        | ShotCommand::CaptureScrolling
        | ShotCommand::ColorPicker
        | ShotCommand::OpenEditor { .. } => CaptureOutcome::Aborted,
    }
}

fn format_screenshot_save_error(err: &std::io::Error, clipboard_copied: bool) -> String {
    let base = match err.kind() {
        std::io::ErrorKind::PermissionDenied => {
            "Нет прав на запись в выбранную папку скриншотов."
        }
        std::io::ErrorKind::NotFound => "Папка для сохранения скриншотов недоступна.",
        _ => "Не удалось записать файл скриншота на диск. Проверьте папку и свободное место.",
    };
    if clipboard_copied {
        format!("{}\nСнимок скопирован в буфер обмена.", base)
    } else {
        base.into()
    }
}

fn commit_captured_frame(
    frame: CapturedFrame,
    process_stem: &str,
    cfg: &AppConfig,
    monitor_work_rect: RECT,
    monitor_dpi: i32,
) -> CaptureOutcome {
    if !frame.is_valid() {
        return CaptureOutcome::Aborted;
    }

    let orig_w = frame.width;
    let orig_h = frame.height;
    let mut effective_format = cfg.screenshots_format;
    let quality = cfg.screenshots_quality.clamp(50, 100);
    let compression = cfg.screenshots_compression;

    // Prepare compact downscaled thumbnail for the floating preview early (~150 KB).
    let preview_thumb = if cfg.screenshots_preview_duration_sec > 0 {
        let scale = (monitor_dpi.max(96) as f32) / 96.0;
        let max_w = (264.0 * scale).round().clamp(160.0, 640.0) as u32;
        let max_h = (154.0 * scale).round().clamp(100.0, 380.0) as u32;
        io::downscale_bgra_aspect_fit(&frame, max_w, max_h)
    } else {
        None
    };

    let qr_input = if cfg.screenshots_preview_duration_sec > 0
        && cfg.screenshots_auto_qr_mode != crate::config::ScreenshotAutoQrMode::Off
    {
        qr::prepare_bgra_qr_input(frame.width, frame.height, &frame.bgra)
    } else {
        None
    };

    let encoded_disk = match io::encode_frame(&frame, effective_format, quality, compression) {
        Some(bytes) => Some(bytes),
        None if effective_format != crate::config::ScreenshotFormat::Png => {
            effective_format = crate::config::ScreenshotFormat::Png;
            io::encode_png_with_compression(&frame, compression)
        }
        None => None,
    };

    let save_bytes = |bytes: &[u8]| -> std::io::Result<PathBuf> {
        let out_dir = cfg.effective_screenshots_dir();
        let folder_mode = cfg.screenshots_folder_mode;
        match io::save_screenshot_organized_atomic(
            &out_dir,
            effective_format,
            folder_mode,
            process_stem,
            bytes,
        ) {
            Ok(path) => Ok(path),
            Err(first_err) if cfg.screenshots_dir.trim().is_empty() => {
                if let Some(fallback_dir) = crate::config::fallback_screenshots_dir() {
                    if fallback_dir != out_dir {
                        return io::save_screenshot_organized_atomic(
                            &fallback_dir,
                            effective_format,
                            folder_mode,
                            process_stem,
                            bytes,
                        );
                    }
                }
                Err(first_err)
            }
            Err(err) => Err(err),
        }
    };

    let mut clipboard_copied = false;
    let save_result: Option<std::io::Result<PathBuf>>;

    if effective_format == crate::config::ScreenshotFormat::Png {
        if cfg.screenshots_copy_to_clipboard {
            clipboard_copied = io::copy_frame_to_clipboard(&frame, encoded_disk.as_deref());
        }
        // Release full-resolution BGRA frame before disk I/O to minimize peak RAM.
        drop(frame);
        save_result = encoded_disk.map(|bytes| save_bytes(&bytes));
    } else {
        // Save and drop non-PNG encoded buffer BEFORE encoding PNG + CF_DIB for clipboard.
        save_result = encoded_disk.map(|bytes| save_bytes(&bytes));
        if cfg.screenshots_copy_to_clipboard {
            clipboard_copied = io::copy_frame_to_clipboard(&frame, None);
        }
        drop(frame);
    }

    let path = match save_result {
        Some(Ok(path)) => path,
        Some(Err(err)) => {
            return CaptureOutcome::SaveError(format_screenshot_save_error(&err, clipboard_copied));
        }
        None => {
            let msg = if clipboard_copied {
                "Не удалось закодировать файл скриншота.\nСнимок скопирован в буфер обмена.".into()
            } else {
                "Не удалось закодировать изображение скриншота.".into()
            };
            return CaptureOutcome::SaveError(msg);
        }
    };

    notify_screenshots_history_changed();
    let Some((thumb_w, thumb_h, thumb_pixels)) = preview_thumb else {
        return CaptureOutcome::SavedSilent;
    };
    CaptureOutcome::Preview(PendingPreview {
        thumb_w,
        thumb_h,
        thumb_pixels,
        orig_w,
        orig_h,
        path,
        monitor_work_rect,
        monitor_dpi: monitor_dpi.max(96),
        qr_input,
    })
}

/// Opens the native Windows folder picker (`IFileOpenDialog` with `FOS_PICKFOLDERS`)
/// for the Settings UI process (`--settings`).
pub fn pick_screenshots_folder_dialog(owner: HWND) -> Option<String> {
    unsafe {
        let hr_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let should_uninit = hr_init.is_ok();

        struct ComUninitGuard(bool);
        impl Drop for ComUninitGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe {
                        CoUninitialize();
                    }
                }
            }
        }
        let _com_guard = ComUninitGuard(should_uninit);

        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_PICKFOLDERS | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM)
            .ok()?;

        if dialog.Show(owner).is_err() {
            return None;
        }

        let item: IShellItem = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));

        let text = path_str?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

/// Opens the native Windows multi-select folder/drive picker (`FOS_PICKFOLDERS | FOS_ALLOWMULTISELECT`)
/// for the Settings UI process (`--settings`). Allows choosing multiple folders at once and drive roots (`C:\`, `D:\`).
pub fn pick_multiple_folders_dialog(owner: HWND) -> Vec<String> {
    unsafe fn run_dialog(owner: HWND) -> Option<Vec<String>> {
        let hr_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let should_uninit = hr_init.is_ok();

        struct ComUninitGuard(bool);
        impl Drop for ComUninitGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe {
                        CoUninitialize();
                    }
                }
            }
        }
        let _com_guard = ComUninitGuard(should_uninit);

        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(
                opts | FOS_PICKFOLDERS
                    | FOS_ALLOWMULTISELECT
                    | FOS_PATHMUSTEXIST
                    | FOS_FORCEFILESYSTEM,
            )
            .ok()?;
        let _ = dialog.SetTitle(w!("Выберите папки или диски для индексации"));

        if dialog.Show(owner).is_err() {
            return None;
        }

        let array: IShellItemArray = dialog.GetResults().ok()?;
        let count = array.GetCount().ok()?;
        let mut out: Vec<String> = Vec::with_capacity(count as usize);

        for i in 0..count {
            let Ok(item) = array.GetItemAt(i) else {
                continue;
            };
            let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                continue;
            };
            let path_str = pwstr.to_string().ok();
            CoTaskMemFree(Some(pwstr.0.cast()));

            let Some(text) = path_str else {
                continue;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut normalized = trimmed.replace('/', "\\");
            if normalized.starts_with(r"\\") {
                continue;
            }
            while normalized.len() > 3 && normalized.ends_with('\\') {
                normalized.pop();
            }
            if normalized.len() == 2 && normalized.as_bytes()[1] == b':' {
                normalized.push('\\');
            }
            if normalized.is_empty()
                || out
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&normalized))
            {
                continue;
            }
            out.push(normalized);
        }

        Some(out)
    }

    unsafe { run_dialog(owner) }.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_frame(w: u32, h: u32) -> CapturedFrame {
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                bgra.push(x as u8);
                bgra.push(y as u8);
                bgra.push((x + y) as u8);
                bgra.push(255);
            }
        }
        CapturedFrame {
            width: w,
            height: h,
            bgra,
            bounds: RECT {
                left: 100,
                top: 200,
                right: 100 + w as i32,
                bottom: 200 + h as i32,
            },
            dpi: 120,
        }
    }

    #[test]
    fn captured_frame_crop_valid_clamped_and_invalid() {
        let frame = make_frame(4, 3);
        assert!(frame.is_valid());

        let cropped = frame.crop(1, 1, 2, 2).expect("valid subrect");
        assert_eq!(cropped.width, 2);
        assert_eq!(cropped.height, 2);
        assert_eq!(cropped.dpi, 120);
        assert_eq!(cropped.bounds.left, 101);
        assert_eq!(cropped.bounds.top, 201);
        assert_eq!(cropped.bounds.right, 103);
        assert_eq!(cropped.bounds.bottom, 203);
        // Pixel (0,0) of cropped corresponds to (1,1) -> B=1, G=1, R=2, A=255
        assert_eq!(&cropped.bgra[0..4], &[1, 1, 2, 255]);
        // Pixel (1,1) of cropped corresponds to (2,2) -> B=2, G=2, R=4, A=255
        assert_eq!(&cropped.bgra[12..16], &[2, 2, 4, 255]);

        // Clamped crop when requested size extends past edge
        let clamped = frame.crop(2, 1, 10, 10).expect("clamped crop");
        assert_eq!(clamped.width, 2);
        assert_eq!(clamped.height, 2);

        // Zero size or out-of-bounds origin returns None
        assert!(frame.crop(0, 0, 0, 2).is_none());
        assert!(frame.crop(4, 0, 1, 1).is_none());
        assert!(frame.crop(0, 3, 1, 1).is_none());
    }
}

