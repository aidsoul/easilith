mod assoc;
mod compare;
mod convert;
pub(crate) mod d2d;
mod render;
mod state;
mod worker;

pub use assoc::{
    open_windows_default_apps_settings, pick_image_file_dialog, query_windows_association_status,
    register_windows_image_associations, unregister_windows_image_associations, AssociationStatus,
};

use assoc::resolve_viewer_input_path;
#[cfg(windows)]
use assoc::{enable_drag_accept_files, read_dropped_image_path};
use compare::CompareMode;
use state::{
    canonical_eq, collect_viewer_items, default_proxy_max_dim, format_file_size, ViewerFonts,
    ViewerHit, ViewerState,
};

use crate::config::{AppConfig, ImageViewerWheelMode, ScreenshotFormat};
use crate::icon::AppIconKind;
use crate::ipc;
use crate::monitors::{get_monitor_at_cursor, get_primary_monitor};
use crate::screenshots::io::{self, ViewerLoadedImage};
use crate::screenshots::{self, editor, history};
use crate::ui_common::{
    apply_dark_dwm_frame_colors, clear_window_app_user_model_id, load_module_hicon,
    load_shared_module_hicon, pt_in_rect, set_window_app_user_model_id,
    set_window_app_user_model_relaunch, show_dark_popup_menu, unpack_lparam_coords, PopupMenuItem,
    COL_BG, COL_CARD_BORDER,
};
use std::ffi::{c_void, OsStr};
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, ScreenToClient,
    MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, IsWindowEnabled, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DELETE, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT,
    VK_OEM_MINUS, VK_OEM_PLUS, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, FindWindowW,
    GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsZoomed, KillTimer, LoadCursorW, PostQuitMessage,
    RegisterClassExW, SendMessageTimeoutW, SendMessageW, SetCursor, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_DBLCLKS,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, GWL_STYLE, HTCLIENT, HWND_TOP, ICON_BIG, ICON_SMALL,
    IDC_ARROW, MINMAXINFO, MSG, SMTO_ABORTIFHUNG, SM_CXICON, SM_CXSMICON, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SWP_SHOWWINDOW, SW_MAXIMIZE, SW_RESTORE,
    WM_ACTIVATE, WM_CAPTURECHANGED, WM_CLOSE, WM_COPYDATA, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR,
    WM_SETICON, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WS_CLIPCHILDREN, WS_EX_APPWINDOW,
    WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

const VIEWER_CLASS: PCWSTR = w!("EasilithPhotoViewer");
const VIEWER_MUTEX: &str = "Local\\EasilithImageViewerMutex";
const VIEWER_STATUS_TIMER_ID: usize = 2;
const VIEWER_ZOOM_TIMER_ID: usize = 3;
const VIEWER_ANIM_TIMER_ID: usize = 4;
pub(super) const VIEWER_TOOLTIP_TIMER_ID: usize = 5;
pub(super) const VIEWER_TRIM_TIMER_ID: usize = 6;
pub(super) const VIEWER_FS_HIDE_TIMER_ID: usize = 7;
const VIEWER_TOAST_MS: u32 = 2400;
const VIEWER_ZOOM_TICK_MS: u32 = 15;
const VIEWER_TOOLTIP_DELAY_MS: u32 = 420;
pub(super) const VIEWER_TRIM_DELAY_MS: u32 = 4000;
pub(super) const VIEWER_FS_HIDE_MS: u32 = 1200;
const VIEWER_TOPBAR_DP: i32 = 46;
const VIEWER_STATUS_DP: i32 = 26;
const VIEWER_MIN_W_DP: i32 = 660;
const VIEWER_MIN_H_DP: i32 = 420;
const VIEWER_PROXY_MIN_DIM: u32 = 1920;
const VIEWER_PROXY_MAX_DIM: u32 = 2560;
const VIEWER_PROXY_MAX_PIXELS: usize = 4_096_000;

pub(super) const WM_APP_WORKER_READY: u32 = 0x8000 + 42;
const VIEWER_COPYDATA_OPEN_MAGIC: usize = 0x4541_5356;
const WM_SETTEXT_MSG: u32 = 0x000C;
const WM_DROPFILES_MSG: u32 = 0x0233;
const WM_MOUSELEAVE: u32 = 0x02A3;
const VK_F11_CODE: u16 = 0x7A;
const VK_NUMPAD0_CODE: u16 = 0x60;
const VK_NUMPAD1_CODE: u16 = 0x61;
const VK_ADD_CODE: u16 = 0x6B;
const VK_SUBTRACT_CODE: u16 = 0x6D;

#[inline]
pub(super) fn s(px: i32, dpi: i32) -> i32 {
    ((px as i64 * dpi.max(96) as i64) + 48) as i32 / 96
}

/// Returns `true` if at least one `EasilithPhotoViewer` window is currently open.
#[inline]
pub fn is_viewer_open() -> bool {
    unsafe {
        !FindWindowW(VIEWER_CLASS, PCWSTR::null())
            .unwrap_or_default()
            .0
            .is_null()
    }
}

/// Posts a non-blocking `WM_CLOSE` to all open `EasilithPhotoViewer` windows.
pub fn close_active_windows_async() {
    let _ = screenshots::close_windows_by_class(VIEWER_CLASS);
}

/// Attempts to spawn the dedicated `easilith-viewer.exe` sibling binary so Task Manager
/// shows the Viewer's own executable, title, and icon. Returns `false` if the sibling is missing.
pub fn try_spawn_viewer_sibling(path: Option<&std::path::Path>) -> bool {
    let Ok(viewer_exe) = crate::ui_common::resolve_viewer_exe() else {
        return false;
    };
    let mut cmd = Command::new(viewer_exe);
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

/// Spawns the dedicated `easilith-viewer.exe` process (falling back to `easilith.exe --viewer`).
pub fn spawn_viewer_for_file(path: PathBuf) {
    if try_spawn_viewer_sibling(Some(&path)) {
        return;
    }
    let Ok(exe_path) = crate::ui_common::resolve_app_exe() else {
        return;
    };
    let mut cmd = Command::new(exe_path);
    if crate::diag_log::is_file_logging_enabled() {
        cmd.arg(OsStr::new("--log"));
    }
    cmd.args([OsStr::new("--viewer"), OsStr::new("--"), path.as_os_str()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(child) = cmd.spawn() {
        ipc::allow_foreground_for_pid(child.id());
    }
}

/// Opens `path` in Easilith's Image Viewer when the module is enabled, or falls back to the
/// user's default Windows image viewer when disabled.
pub fn spawn_viewer_or_default(path: PathBuf, cfg: &AppConfig) {
    if cfg.enable_image_viewer_module {
        spawn_viewer_for_file(path);
    } else {
        history::open_image_default(&path);
    }
}

/// Entry point for launching the Image Viewer without a file path (e.g. from Start Menu / Desktop
/// shortcut `--viewer`): prompts with the native image file picker, then opens the selected image.
pub fn run_viewer_picker_process() -> windows::core::Result<()> {
    let Some(picked) = pick_image_file_dialog(HWND::default()) else {
        return Ok(());
    };
    run_viewer_process(picked)
}

/// Attempts an instant single-instance handoff via `WM_COPYDATA` to an already running
/// `EasilithPhotoViewer` window before spawning/decoding a new window.
fn try_handoff_to_existing_viewer(path: &Path) -> bool {
    let Some(path_str) = path.to_str() else {
        return false;
    };
    let bytes = path_str.as_bytes();
    if bytes.is_empty() || bytes.len() > 32768 {
        return false;
    }
    unsafe {
        let existing = FindWindowW(VIEWER_CLASS, PCWSTR::null()).unwrap_or_default();
        if existing.0.is_null() || !IsWindowEnabled(existing).as_bool() {
            return false;
        }
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(existing, Some(&mut pid));
        if pid != 0 {
            ipc::allow_foreground_for_pid(pid);
        }
        let cds = COPYDATASTRUCT {
            dwData: VIEWER_COPYDATA_OPEN_MAGIC,
            cbData: bytes.len() as u32,
            lpData: bytes.as_ptr() as *mut c_void,
        };
        let mut out_res: usize = 0;
        let sent = SendMessageTimeoutW(
            existing,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&cds as *const COPYDATASTRUCT as isize),
            SMTO_ABORTIFHUNG,
            1500,
            Some(&mut out_res),
        );
        sent.0 != 0 && out_res != 0
    }
}

/// Entry point for the isolated ephemeral Image Viewer child process (`--viewer <path>`,
/// `--shot-viewer <path>`, or direct positional image file path from Windows Explorer).
pub fn run_viewer_process(path: PathBuf) -> windows::core::Result<()> {
    let path = resolve_viewer_input_path(path);
    let cfg = AppConfig::load_or_default("config.toml");

    // Single-instance fast path: hand off the path to an already open viewer window via
    // WM_COPYDATA without closing or restarting the process.
    if cfg.image_viewer_single_instance && try_handoff_to_existing_viewer(&path) {
        return Ok(());
    }

    // Validate and decode the bounded display proxy BEFORE closing any existing single-instance
    // viewer window or acquiring the mutex, so a corrupt/missing file never disrupts an open photo.
    let Some(loaded) =
        io::load_viewer_image_proxy(&path, default_proxy_max_dim(), VIEWER_PROXY_MAX_PIXELS)
    else {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("файл");
        crate::ui_common::toast::run_toast_blocking(crate::ui_common::toast::toast_error(
            "Не удалось открыть изображение",
            format!(
                "Файл «{}» повреждён, недоступен или имеет неподдерживаемый формат.",
                name
            ),
        ));
        return Ok(());
    };
    ipc::trim_process_working_set();

    let viewer_guard = if cfg.image_viewer_single_instance {
        screenshots::close_windows_by_class(VIEWER_CLASS);
        let mut guard = None;
        for _ in 0..40 {
            if let Some(g) = ipc::SecuredMutexGuard::acquire(VIEWER_MUTEX) {
                guard = Some(g);
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        guard
    } else {
        None
    };

    let edit_handoff = run_viewer_window(path, loaded, cfg);
    drop(viewer_guard);
    ipc::trim_process_working_set();

    if let Some((edit_path, _next_cfg)) = edit_handoff {
        screenshots::spawn_editor_for_file_forced(edit_path);
    }
    Ok(())
}

/// Updates the window caption from `ViewerState` without holding any `&mut ViewerState`
/// borrow across the synchronous `SendMessageW(WM_SETTEXT)` dispatch.
unsafe fn sync_viewer_window_title(hwnd: HWND, ptr: *mut ViewerState) {
    if ptr.is_null() {
        return;
    }
    let title = (&*ptr).build_window_title_wide();
    let _ = SendMessageW(
        hwnd,
        WM_SETTEXT_MSG,
        WPARAM(0),
        LPARAM(title.as_ptr() as isize),
    );
}

/// Opens the dark A/B compare popup menu without holding any `&mut ViewerState` borrow across
/// the nested modal menu loop or `IFileOpenDialog`.
unsafe fn open_compare_menu(hwnd: HWND, ptr: *mut ViewerState, anchor_rect: RECT) {
    if ptr.is_null() {
        return;
    }
    let (has_cmp, cur_mode, has_siblings) = {
        let st = &*ptr;
        (
            st.compare.is_some(),
            st.compare.as_ref().map(|c| c.mode),
            st.items.len() > 1,
        )
    };
    let mut pt = POINT {
        x: anchor_rect.right,
        y: anchor_rect.bottom + 2,
    };
    let _ = ClientToScreen(hwnd, &mut pt);

    let mode_label = match cur_mode {
        Some(CompareMode::Split) => "Режим: Рядом (Side-by-side)",
        Some(CompareMode::SideBySide) => "Режим: Шторка (Split)",
        None => "Режим: Шторка (Split)",
    };

    let mut items: Vec<PopupMenuItem<'_>> = Vec::with_capacity(6);
    items.push(PopupMenuItem {
        id: 1,
        label: "Выбрать файл B…",
        shortcut: if has_cmp { "" } else { "C" },
    });
    if has_siblings {
        items.push(PopupMenuItem {
            id: 2,
            label: "Следующий в папке как B",
            shortcut: "",
        });
        items.push(PopupMenuItem {
            id: 3,
            label: "Предыдущий в папке как B",
            shortcut: "",
        });
    }
    if has_cmp {
        items.push(PopupMenuItem {
            id: 4,
            label: mode_label,
            shortcut: "C",
        });
        items.push(PopupMenuItem {
            id: 5,
            label: "Поменять A и B местами",
            shortcut: "X",
        });
        items.push(PopupMenuItem {
            id: 6,
            label: "Закрыть сравнение",
            shortcut: "Esc",
        });
    }

    let Some(choice) = show_dark_popup_menu(hwnd, pt, true, &items) else {
        return;
    };
    let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
    if fresh_ptr.is_null() {
        return;
    }
    let mut title_changed = false;
    match choice {
        1 => {
            if let Some(picked) = pick_image_file_dialog(hwnd) {
                let fp = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                if !fp.is_null() {
                    let st = &mut *fp;
                    let mode = cur_mode.unwrap_or(CompareMode::Split);
                    st.load_compare_file_async(hwnd, picked, mode);
                }
            }
        }
        2 => {
            (&mut *fresh_ptr).compare_sibling(hwnd, 1);
        }
        3 => {
            (&mut *fresh_ptr).compare_sibling(hwnd, -1);
        }
        4 => {
            (&mut *fresh_ptr).toggle_compare_mode(hwnd);
        }
        5 => {
            title_changed = (&mut *fresh_ptr).swap_compare_ab(hwnd);
        }
        6 => {
            (&mut *fresh_ptr).exit_compare(hwnd);
        }
        _ => {}
    }
    if title_changed {
        let fp = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
        sync_viewer_window_title(hwnd, fp);
    }
}

/// Opens the dark right-click context menu without holding any `&mut ViewerState` borrow across
/// the nested modal menu loop or file/delete dialogs.
unsafe fn open_context_menu(hwnd: HWND, ptr: *mut ViewerState, client_x: i32, client_y: i32) {
    if ptr.is_null() {
        return;
    }
    let (can_save_rot, can_edit, has_cmp, show_meta, in_viewport) = {
        let st = &*ptr;
        (
            st.can_save_rotation(),
            st.current_is_editable(),
            st.compare.is_some(),
            st.show_metadata,
            pt_in_rect(st.viewport_rect, client_x, client_y)
                && !st.is_in_overlay_chrome(client_y),
        )
    };
    let mut pt = POINT {
        x: client_x,
        y: client_y,
    };
    let _ = ClientToScreen(hwnd, &mut pt);

    let mut items: Vec<PopupMenuItem<'_>> = Vec::with_capacity(11);
    items.push(PopupMenuItem {
        id: 1,
        label: "Масштаб 100% / По окну",
        shortcut: "1",
    });
    items.push(PopupMenuItem {
        id: 2,
        label: "Повернуть по часовой",
        shortcut: "R",
    });
    items.push(PopupMenuItem {
        id: 3,
        label: "Повернуть против часовой",
        shortcut: "Shift+R",
    });
    if can_save_rot {
        items.push(PopupMenuItem {
            id: 4,
            label: "Сохранить поворот на диск",
            shortcut: "Ctrl+Shift+S",
        });
    }
    items.push(PopupMenuItem {
        id: 5,
        label: "Копировать изображение",
        shortcut: "Ctrl+C",
    });
    items.push(PopupMenuItem {
        id: 6,
        label: "Экспорт / Конвертировать…",
        shortcut: "Ctrl+S",
    });
    if can_edit {
        items.push(PopupMenuItem {
            id: 7,
            label: "Редактировать",
            shortcut: "E",
        });
    }
    items.push(PopupMenuItem {
        id: 8,
        label: if has_cmp {
            "Закрыть сравнение"
        } else {
            "Сравнить с файлом B…"
        },
        shortcut: if has_cmp { "Esc" } else { "C" },
    });
    items.push(PopupMenuItem {
        id: 9,
        label: if show_meta {
            "Скрыть сведения"
        } else {
            "Сведения о файле"
        },
        shortcut: "I",
    });
    items.push(PopupMenuItem {
        id: 10,
        label: "Открыть в проводнике",
        shortcut: "",
    });
    items.push(PopupMenuItem {
        id: 11,
        label: "Удалить в корзину",
        shortcut: "Del",
    });

    let Some(choice) = show_dark_popup_menu(hwnd, pt, false, &items) else {
        return;
    };
    let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
    if fresh_ptr.is_null() {
        return;
    }
    let mut should_close = false;
    let mut title_changed = false;
    match choice {
        1 => {
            let st = &mut *fresh_ptr;
            st.stop_zoom_anim(hwnd);
            let anchor = if in_viewport {
                Some((client_x, client_y))
            } else {
                None
            };
            st.zoom_to_100_or_fit(anchor);
            let _ = InvalidateRect(hwnd, None, false);
        }
        2 => (&mut *fresh_ptr).rotate_90(hwnd, true),
        3 => (&mut *fresh_ptr).rotate_90(hwnd, false),
        4 => (&mut *fresh_ptr).save_current_rotation(hwnd),
        5 => (&mut *fresh_ptr).action_copy_current(hwnd),
        6 => run_quick_convert_flow(hwnd, fresh_ptr),
        7 => {
            should_close = (&mut *fresh_ptr).action_request_edit(hwnd);
        }
        8 => {
            if (&*fresh_ptr).compare.is_some() {
                (&mut *fresh_ptr).exit_compare(hwnd);
            } else if let Some(picked) = pick_image_file_dialog(hwnd) {
                let fp = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                if !fp.is_null() {
                    (&mut *fp).load_compare_file_async(hwnd, picked, CompareMode::Split);
                }
            }
        }
        9 => (&mut *fresh_ptr).toggle_metadata_panel(hwnd),
        10 => {
            let reveal_path = (&*fresh_ptr).current_path().map(Path::to_path_buf);
            if let Some(p) = reveal_path {
                history::reveal_image_in_explorer(&p);
            }
        }
        11 => {
            let delete_args = {
                let st = &*fresh_ptr;
                st.current_path()
                    .map(|p| (st.cfg.effective_screenshots_dir(), p.to_path_buf()))
            };
            if let Some((root_dir, target_path)) = delete_args {
                let (outcome, in_shots) =
                    history::delete_image_with_fallback(hwnd, &root_dir, &target_path);
                let fp = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                if !fp.is_null() {
                    (should_close, title_changed) =
                        (&mut *fp).apply_delete_outcome(hwnd, outcome, in_shots);
                }
            }
        }
        _ => {}
    }
    if title_changed && !should_close {
        let fp = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
        sync_viewer_window_title(hwnd, fp);
    }
    if should_close {
        let _ = DestroyWindow(hwnd);
    }
}

/// Runs the native dark Quick Convert dialog and save flow without holding any `&mut ViewerState`
/// borrow across modal windows.
unsafe fn run_quick_convert_flow(hwnd: HWND, ptr: *mut ViewerState) {
    if ptr.is_null() {
        return;
    }
    let args = {
        let st = &*ptr;
        st.current_path().map(|p| {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Изображение")
                .to_string();
            let cur_fmt = io::format_from_path(p, st.cfg.screenshots_format);
            let default_fmt = if cur_fmt == ScreenshotFormat::Png {
                ScreenshotFormat::WebP
            } else {
                ScreenshotFormat::Png
            };
            (
                p.to_path_buf(),
                name,
                st.orig_width,
                st.orig_height,
                st.current_file_bytes,
                st.rotation_quarters,
                default_fmt,
                st.cfg.screenshots_quality.clamp(50, 100),
                st.cfg.screenshots_compression,
            )
        })
    };
    let Some((
        src_path,
        file_name,
        orig_w,
        orig_h,
        orig_bytes,
        rot_q,
        default_fmt,
        default_q,
        compression,
    )) = args
    else {
        return;
    };

    let Some(opts) = convert::show_convert_dialog(
        hwnd,
        &file_name,
        orig_w,
        orig_h,
        orig_bytes,
        default_fmt,
        default_q,
    ) else {
        return;
    };

    let outcome =
        convert::execute_quick_convert(hwnd, &src_path, rot_q, orig_bytes, &opts, compression);
    let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
    if fresh_ptr.is_null() {
        return;
    }
    match outcome {
        convert::ConvertOutcome::Saved {
            path,
            format,
            bytes,
            delta,
        } => {
            let fmt_name = match format {
                ScreenshotFormat::Png => "PNG",
                ScreenshotFormat::WebP => "WebP",
                ScreenshotFormat::Jpeg => "JPEG",
            };
            let size_str = format_file_size(bytes);
            let overwrote_current = canonical_eq(&src_path, &path);
            if overwrote_current {
                let changed = (&mut *fresh_ptr).open_new_file(hwnd, path.clone());
                if changed {
                    sync_viewer_window_title(hwnd, fresh_ptr);
                }
                let fp = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                if !fp.is_null() {
                    let msg = match delta {
                        Some(d) => format!("Файл обновлён: {fmt_name} • {size_str} ({d})"),
                        None => format!("Файл обновлён: {fmt_name} • {size_str}"),
                    };
                    (&mut *fp).set_status(hwnd, msg, false);
                }
            } else if opts.open_in_compare {
                let st = &mut *fresh_ptr;
                if st.load_compare_file_with_rot(hwnd, path, CompareMode::Split, false) {
                    let msg = match delta {
                        Some(d) => format!("Сохранено: {fmt_name} • {size_str} ({d}) — открыто в B"),
                        None => format!("Сохранено: {fmt_name} • {size_str} — открыто в B"),
                    };
                    st.set_status(hwnd, msg, false);
                } else {
                    let msg = match delta {
                        Some(d) => format!(
                            "Сохранено: {fmt_name} • {size_str} ({d}), но не удалось открыть в B"
                        ),
                        None => {
                            format!("Сохранено: {fmt_name} • {size_str}, но не удалось открыть в B")
                        }
                    };
                    st.set_status(hwnd, msg, true);
                }
            } else {
                let msg = match delta {
                    Some(d) => format!("Сохранено: {fmt_name} • {size_str} ({d})"),
                    None => format!("Сохранено: {fmt_name} • {size_str}"),
                };
                (&mut *fresh_ptr).set_status(hwnd, msg, false);
            }
        }
        convert::ConvertOutcome::Canceled => {}
        convert::ConvertOutcome::Failed(msg) => {
            (&mut *fresh_ptr).set_status(hwnd, msg, true);
        }
    }
}

/// Toggles borderless fullscreen mode without holding any `&mut ViewerState` borrow across
/// `SetWindowPos` / `ShowWindow` (which synchronously re-enter `viewer_wnd_proc`).
unsafe fn toggle_fullscreen_window(hwnd: HWND, ptr: *mut ViewerState) {
    if ptr.is_null() {
        return;
    }
    let entering = {
        let st = &mut *ptr;
        st.stop_zoom_anim(hwnd);
        !st.is_fullscreen
    };
    if entering {
        let saved_style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let saved_max = IsZoomed(hwnd).as_bool();
        let mut wr = RECT::default();
        let has_wr = GetWindowRect(hwnd, &mut wr).is_ok();

        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !hmon.is_invalid() && GetMonitorInfoW(hmon, &mut mi).as_bool() {
            {
                let st = &mut *ptr;
                st.saved_window_style = saved_style;
                st.saved_was_maximized = saved_max;
                if has_wr {
                    st.saved_window_rect = wr;
                }
                st.is_fullscreen = true;
                st.fs_chrome_visible = false;
                st.hovered_btn = None;
                st.pressed_btn = None;
                let _ = st.clear_tooltip(hwnd);
                st.mark_viewport_dirty();
            }
            let _ = KillTimer(hwnd, VIEWER_FS_HIDE_TIMER_ID);
            let fs_style = (WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN).0 as isize;
            SetWindowLongPtrW(hwnd, GWL_STYLE, fs_style);
            let mr = mi.rcMonitor;
            let _ = SetWindowPos(
                hwnd,
                HWND_TOP,
                mr.left,
                mr.top,
                mr.right - mr.left,
                mr.bottom - mr.top,
                SWP_NOOWNERZORDER | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            );
        }
    } else {
        let (restore_style, saved_rect, was_maximized) = {
            let st = &mut *ptr;
            st.is_fullscreen = false;
            st.fs_chrome_visible = false;
            st.mark_viewport_dirty();
            let style = if st.saved_window_style != 0 {
                st.saved_window_style
            } else {
                (WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN).0 as isize
            };
            (style, st.saved_window_rect, st.saved_was_maximized)
        };
        let _ = KillTimer(hwnd, VIEWER_FS_HIDE_TIMER_ID);
        SetWindowLongPtrW(hwnd, GWL_STYLE, restore_style);
        if saved_rect.right > saved_rect.left && saved_rect.bottom > saved_rect.top {
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                saved_rect.left,
                saved_rect.top,
                saved_rect.right - saved_rect.left,
                saved_rect.bottom - saved_rect.top,
                SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
            );
        }
        if was_maximized {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        } else {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
    }
}

fn run_viewer_window(
    path: PathBuf,
    loaded: ViewerLoadedImage,
    cfg: AppConfig,
) -> Option<(PathBuf, AppConfig)> {
    let (items, cur_idx) = collect_viewer_items(&path, &cfg);

    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            return None;
        };
        let hinstance = HINSTANCE(hmod.0);

        let class_big_icon = load_shared_module_hicon(
            hinstance,
            AppIconKind::Viewer,
            GetSystemMetrics(SM_CXICON).max(32),
        );
        let class_small_icon = load_shared_module_hicon(
            hinstance,
            AppIconKind::Viewer,
            GetSystemMetrics(SM_CXSMICON).max(16),
        );
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(viewer_wnd_proc),
            hInstance: hinstance,
            hIcon: class_big_icon,
            hIconSm: class_small_icon,
            hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
            lpszClassName: VIEWER_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let mon = get_monitor_at_cursor().or_else(get_primary_monitor);
        let (work, mon_dpi) = mon
            .map(|m| (m.rc_work, (m.dpi as i32).max(96)))
            .unwrap_or((
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1080,
                },
                96,
            ));

        let work_w = (work.right - work.left).max(800);
        let work_h = (work.bottom - work.top).max(600);
        let top_h = s(VIEWER_TOPBAR_DP, mon_dpi);
        let status_h = s(VIEWER_STATUS_DP, mon_dpi);
        let pad_px = s(48, mon_dpi);
        let min_w = s(VIEWER_MIN_W_DP, mon_dpi);
        let min_h = s(VIEWER_MIN_H_DP, mon_dpi);

        let max_client_w = ((work_w as f32 * 0.88).round() as i32).max(min_w);
        let max_client_h = ((work_h as f32 * 0.88).round() as i32).max(min_h);
        let desired_client_w = (loaded.orig_width as i32 + pad_px).clamp(min_w, max_client_w);
        let desired_client_h =
            (loaded.orig_height as i32 + top_h + status_h + pad_px).clamp(min_h, max_client_h);

        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        let ex_style = WS_EX_APPWINDOW;
        let mut adj = RECT {
            left: 0,
            top: 0,
            right: desired_client_w,
            bottom: desired_client_h,
        };
        let _ = AdjustWindowRectExForDpi(&mut adj, style, false, ex_style, mon_dpi as u32);
        let win_w = (adj.right - adj.left).min(work_w);
        let win_h = (adj.bottom - adj.top).min(work_h);
        let win_x = work.left + (work_w - win_w) / 2;
        let win_y = work.top + (work_h - win_h) / 2;

        let mut initial_state = Box::new(ViewerState::new(items, cur_idx, loaded, cfg.clone(), mon_dpi));
        ipc::trim_process_working_set();
        let title_wide = initial_state.build_window_title_wide();

        let big_dim = s(32, mon_dpi);
        let small_dim = s(16, mon_dpi);
        let (big_icon, big_owned) = load_module_hicon(hinstance, AppIconKind::Viewer, big_dim);
        let (small_icon, small_owned) = load_module_hicon(hinstance, AppIconKind::Viewer, small_dim);
        if big_owned && !big_icon.0.is_null() {
            initial_state.owned_icons.push(big_icon);
        }
        if small_owned && !small_icon.0.is_null() {
            initial_state.owned_icons.push(small_icon);
        }

        // Transfer ownership to a raw pointer before CreateWindowExW so re-entrant Win32
        // callbacks never alias a live Box<ViewerState> on this stack frame.
        let state_ptr: *mut ViewerState = Box::into_raw(initial_state);

        let Ok(hwnd) = CreateWindowExW(
            ex_style,
            VIEWER_CLASS,
            PCWSTR(title_wide.as_ptr()),
            style,
            win_x,
            win_y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance,
            Some(state_ptr.cast()),
        ) else {
            drop(Box::from_raw(state_ptr));
            return None;
        };

        apply_viewer_app_user_model(hwnd);
        apply_dark_dwm_frame_colors(hwnd, COL_BG, COL_CARD_BORDER);
        #[cfg(windows)]
        enable_drag_accept_files(hwnd);

        if !big_icon.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(big_icon.0 as isize),
            );
        }
        if !small_icon.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(small_icon.0 as isize),
            );
        }

        let mut client = RECT::default();
        let has_client = GetClientRect(hwnd, &mut client).is_ok();
        let actual_dpi = (GetDpiForWindow(hwnd) as i32).max(96);
        {
            let st = &mut *state_ptr;
            if has_client {
                st.client_w = (client.right - client.left).max(1);
                st.client_h = (client.bottom - client.top).max(1);
            }
            if actual_dpi != st.dpi {
                st.dpi = actual_dpi;
                st.fonts = ViewerFonts::new(actual_dpi);
            }
            st.relayout();
            st.start_worker(hwnd);
        }

        editor::bring_editor_to_front(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let mut state = Box::from_raw(state_ptr);
        state.edit_handoff.take()
    }
}

unsafe fn apply_viewer_app_user_model(hwnd: HWND) {
    const APP_ID: &str = "Easilith.Viewer";
    if let Ok(exe) = crate::ui_common::resolve_viewer_exe() {
        let raw = exe.to_string_lossy();
        let exe_str = if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            if !stripped.starts_with("UNC\\") {
                stripped
            } else {
                raw.as_ref()
            }
        } else {
            raw.as_ref()
        };
        if !exe_str.is_empty() {
            let relaunch_cmd = format!("\"{}\"", exe_str);
            let icon_res = format!("{},-1", exe_str);
            set_window_app_user_model_relaunch(
                hwnd,
                APP_ID,
                &relaunch_cmd,
                "Просмотр изображений Easilith",
                &icon_res,
            );
            return;
        }
    }
    set_window_app_user_model_id(hwnd, APP_ID);
}

unsafe extern "system" fn viewer_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_GETMINMAXINFO => {
            let st = &*ptr;
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            mmi.ptMinTrackSize.x = s(VIEWER_MIN_W_DP, st.dpi);
            mmi.ptMinTrackSize.y = s(VIEWER_MIN_H_DP, st.dpi);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (((wparam.0 >> 16) & 0xFFFF) as i32).max(96);
            {
                let st = &mut *ptr;
                st.stop_zoom_anim(hwnd);
                st.clear_tooltip(hwnd);
                st.dpi = new_dpi;
                st.fonts = ViewerFonts::new(new_dpi);
            }
            let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
            let big_dim = s(32, new_dpi).max(32);
            let small_dim = s(16, new_dpi).max(16);
            let (big_icon, big_owned) = load_module_hicon(hinst, AppIconKind::Viewer, big_dim);
            let (small_icon, small_owned) =
                load_module_hicon(hinst, AppIconKind::Viewer, small_dim);
            if !big_icon.0.is_null() {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    WPARAM(ICON_BIG as usize),
                    LPARAM(big_icon.0 as isize),
                );
            }
            if !small_icon.0.is_null() {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    WPARAM(ICON_SMALL as usize),
                    LPARAM(small_icon.0 as isize),
                );
            }
            let mut old_icons = Vec::new();
            let ptr_icons = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
            if !ptr_icons.is_null() {
                let st = &mut *ptr_icons;
                old_icons = std::mem::take(&mut st.owned_icons);
                if big_owned && !big_icon.0.is_null() {
                    st.owned_icons.push(big_icon);
                }
                if small_owned && !small_icon.0.is_null() {
                    st.owned_icons.push(small_icon);
                }
            } else {
                if big_owned && !big_icon.0.is_null() {
                    let _ = DestroyIcon(big_icon);
                }
                if small_owned && !small_icon.0.is_null() {
                    let _ = DestroyIcon(small_icon);
                }
            }
            for old in old_icons {
                if !old.0.is_null() {
                    let _ = DestroyIcon(old);
                }
            }
            if lparam.0 != 0 {
                let suggested = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
            if !ptr_now.is_null() {
                let st = &mut *ptr_now;
                let mut client = RECT::default();
                if GetClientRect(hwnd, &mut client).is_ok() {
                    let cw = client.right - client.left;
                    let ch = client.bottom - client.top;
                    if cw > 0 && ch > 0 {
                        st.client_w = cw;
                        st.client_h = ch;
                        if let Some(ref mut d2d) = st.d2d {
                            d2d.resize_if_ready(cw as u32, ch as u32);
                        }
                    }
                }
                st.relayout();
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let st = &mut *ptr;
            let w = (lparam.0 & 0xFFFF) as i16 as i32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if w > 0 && h > 0 {
                st.stop_zoom_anim(hwnd);
                st.clear_tooltip(hwnd);
                st.client_w = w;
                st.client_h = h;
                if let Some(ref mut d2d) = st.d2d {
                    d2d.resize_if_ready(w as u32, h as u32);
                }
                st.relayout();
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_DROPFILES_MSG => {
            #[cfg(windows)]
            if let Some(dropped) = read_dropped_image_path(wparam.0) {
                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                if !fresh_ptr.is_null() {
                    let changed = (&mut *fresh_ptr).open_new_file(hwnd, dropped);
                    if changed {
                        sync_viewer_window_title(hwnd, fresh_ptr);
                    }
                }
            }
            LRESULT(0)
        }
        WM_COPYDATA => {
            if lparam.0 == 0 || !IsWindowEnabled(hwnd).as_bool() {
                return LRESULT(0);
            }
            let cds = &*(lparam.0 as *const COPYDATASTRUCT);
            if cds.dwData != VIEWER_COPYDATA_OPEN_MAGIC
                || cds.lpData.is_null()
                || cds.cbData == 0
                || cds.cbData > 32768
            {
                return LRESULT(0);
            }
            let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
            let Ok(path_str) = std::str::from_utf8(bytes) else {
                return LRESULT(0);
            };
            if path_str.is_empty() || path_str.contains('\0') {
                return LRESULT(0);
            }
            let target = PathBuf::from(path_str);
            let st = &mut *ptr;
            st.sync_live_viewer_prefs();
            let changed = st.open_new_file(hwnd, target);
            if changed {
                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                sync_viewer_window_title(hwnd, fresh_ptr);
            }
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
            LRESULT(1)
        }
        WM_APP_WORKER_READY => {
            let title_changed = (&mut *ptr).handle_worker_results(hwnd);
            if title_changed {
                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                sync_viewer_window_title(hwnd, fresh_ptr);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let busy = {
                let st = &*ptr;
                st.panning || st.dragging_split || st.pressed_btn.is_some()
            };
            if busy {
                return LRESULT(0);
            }
            let (mx, my) = unpack_lparam_coords(lparam);
            if (&mut *ptr).clear_tooltip(hwnd) {
                let _ = InvalidateRect(hwnd, None, false);
            }
            open_context_menu(hwnd, ptr, mx, my);
            LRESULT(0)
        }
        WM_PAINT => {
            (&mut *ptr).paint(hwnd);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                let st = &*ptr;
                let mut cur = POINT::default();
                let in_viewport = GetCursorPos(&mut cur).is_ok()
                    && ScreenToClient(hwnd, &mut cur).as_bool()
                    && pt_in_rect(st.viewport_rect, cur.x, cur.y)
                    && !st.is_in_overlay_chrome(cur.y);

                let cursor_id = if st.dragging_split {
                    st.cursor_sizewe
                } else if st.panning {
                    st.cursor_move
                } else if st.hovered_btn.is_some() {
                    if (matches!(st.hovered_btn, Some(ViewerHit::Prev | ViewerHit::Next))
                        && !st.can_navigate())
                        || (st.hovered_btn == Some(ViewerHit::Edit) && !st.current_is_editable())
                    {
                        st.cursor_arrow
                    } else {
                        st.cursor_hand
                    }
                } else if in_viewport && st.hit_test_split_divider(cur.x, cur.y) {
                    st.cursor_sizewe
                } else if in_viewport && st.can_pan() {
                    st.cursor_move
                } else {
                    st.cursor_arrow
                };
                if !cursor_id.0.is_null() {
                    SetCursor(cursor_id);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let st = &mut *ptr;
            if !st.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                st.tracking_mouse = true;
            }
            let (mx, my) = unpack_lparam_coords(lparam);
            if st.dragging_split {
                let vp = st.viewport_rect;
                let mut moved = None;
                if let Some(ref mut cmp) = st.compare {
                    let old_x = cmp.split_x_in_rect(vp);
                    cmp.set_split_from_x(mx, vp);
                    let new_x = cmp.split_x_in_rect(vp);
                    moved = Some((old_x, new_x));
                }
                if let Some((old_x, new_x)) = moved {
                    st.mark_split_moved(old_x, new_x);
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if st.panning {
                let dx = (mx - st.pan_last_x) as f64;
                let dy = (my - st.pan_last_y) as f64;
                st.pan_last_x = mx;
                st.pan_last_y = my;
                st.pan_x += dx;
                st.pan_y += dy;
                st.clamp_pan();
                st.mark_viewport_dirty();
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if st.is_fullscreen {
                let in_edge =
                    my <= st.toolbar.topbar_rect.bottom || my >= st.toolbar.status_rect.top;
                if in_edge {
                    st.reveal_fs_chrome(hwnd, true);
                } else if st.fs_chrome_visible {
                    st.reveal_fs_chrome(hwnd, false);
                }
            }
            let next_hov = st.hit_test_toolbar(mx, my);
            let mut need_repaint = false;
            if next_hov != st.hovered_btn {
                st.hovered_btn = next_hov;
                need_repaint = true;
            }
            let next_pending = next_hov.and_then(|hit| st.toolbar_button_rect(hit).map(|r| (hit, r)));
            if next_pending != st.pending_tooltip {
                if st.clear_tooltip(hwnd) {
                    need_repaint = true;
                }
                if let Some((hit, rect)) = next_pending {
                    st.pending_tooltip = Some((hit, rect));
                    let _ = SetTimer(hwnd, VIEWER_TOOLTIP_TIMER_ID, VIEWER_TOOLTIP_DELAY_MS, None);
                }
            }
            if need_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let st = &mut *ptr;
            st.tracking_mouse = false;
            if st.is_fullscreen && st.fs_chrome_visible {
                st.reveal_fs_chrome(hwnd, false);
            }
            let changed = st.hovered_btn.take().is_some() | st.clear_tooltip(hwnd);
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (needs_capture, needs_repaint) = {
                let st = &mut *ptr;
                let tip_cleared = st.clear_tooltip(hwnd);
                let (mx, my) = unpack_lparam_coords(lparam);
                if let Some(hit) = st.hit_test_toolbar(mx, my) {
                    st.pressed_btn = Some(hit);
                    st.hovered_btn = Some(hit);
                    (true, true)
                } else if st.hit_test_split_divider(mx, my) {
                    st.dragging_split = true;
                    if let Some(ref cmp) = st.compare {
                        let sx = cmp.split_x_in_rect(st.viewport_rect);
                        st.mark_split_moved(sx, sx);
                    }
                    (true, true)
                } else if pt_in_rect(st.viewport_rect, mx, my)
                    && !st.is_in_overlay_chrome(my)
                    && st.can_pan()
                {
                    st.stop_zoom_anim(hwnd);
                    st.panning = true;
                    st.pan_last_x = mx;
                    st.pan_last_y = my;
                    (true, tip_cleared)
                } else {
                    (false, tip_cleared)
                }
            };
            if needs_capture {
                SetCapture(hwnd);
            }
            if needs_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let st = &mut *ptr;
            let (mx, my) = unpack_lparam_coords(lparam);
            if st.hit_test_split_divider(mx, my) {
                let vp = st.viewport_rect;
                let mut moved = None;
                if let Some(ref mut cmp) = st.compare {
                    let old_x = cmp.split_x_in_rect(vp);
                    cmp.split_pos = 0.5;
                    let new_x = cmp.split_x_in_rect(vp);
                    moved = Some((old_x, new_x));
                }
                if let Some((old_x, new_x)) = moved {
                    st.mark_split_moved(old_x, new_x);
                }
                let _ = InvalidateRect(hwnd, None, false);
            } else if pt_in_rect(st.viewport_rect, mx, my) && !st.is_in_overlay_chrome(my) {
                st.stop_zoom_anim(hwnd);
                st.toggle_fit_or_100(Some((mx, my)));
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let st = &mut *ptr;
            st.panning = false;
            let was_split = st.dragging_split;
            st.dragging_split = false;
            if was_split {
                if let Some(ref cmp) = st.compare {
                    let sx = cmp.split_x_in_rect(st.viewport_rect);
                    st.mark_split_moved(sx, sx);
                }
            }
            if st.pressed_btn.take().is_some() || was_split {
                let _ = InvalidateRect(hwnd, None, false);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONUP => {
            let (was_panning, was_split, pressed, released) = {
                let st = &mut *ptr;
                let (mx, my) = unpack_lparam_coords(lparam);
                let was_pan = st.panning;
                st.panning = false;
                let was_sp = st.dragging_split;
                st.dragging_split = false;
                if was_sp {
                    if let Some(ref cmp) = st.compare {
                        let sx = cmp.split_x_in_rect(st.viewport_rect);
                        st.mark_split_moved(sx, sx);
                    }
                }
                let prs = st.pressed_btn.take();
                let rel = st.hit_test_toolbar(mx, my);
                st.hovered_btn = rel;
                (was_pan, was_sp, prs, rel)
            };
            if was_panning || was_split || pressed.is_some() {
                let _ = ReleaseCapture();
            }
            let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
            if ptr_now.is_null() {
                return LRESULT(0);
            }
            let mut should_close = false;
            let mut title_changed = false;
            if let Some(hit) = pressed {
                if released == Some(hit) {
                    if hit == ViewerHit::Delete {
                        let delete_args = {
                            let st = &*ptr_now;
                            st.current_path()
                                .map(|p| (st.cfg.effective_screenshots_dir(), p.to_path_buf()))
                        };
                        if let Some((root_dir, target_path)) = delete_args {
                            let (outcome, in_shots) =
                                history::delete_image_with_fallback(hwnd, &root_dir, &target_path);
                            let fresh_ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                            if !fresh_ptr.is_null() {
                                (should_close, title_changed) = (&mut *fresh_ptr)
                                    .apply_delete_outcome(hwnd, outcome, in_shots);
                            }
                        }
                    } else if hit == ViewerHit::Compare {
                        let btn_rect = {
                            let st = &*ptr_now;
                            st.toolbar
                                .buttons
                                .iter()
                                .find(|(_, h)| *h == ViewerHit::Compare)
                                .map(|(r, _)| *r)
                                .unwrap_or(st.toolbar.topbar_rect)
                        };
                        open_compare_menu(hwnd, ptr_now, btn_rect);
                    } else if hit == ViewerHit::Convert {
                        run_quick_convert_flow(hwnd, ptr_now);
                    } else if hit == ViewerHit::Fullscreen {
                        toggle_fullscreen_window(hwnd, ptr_now);
                    } else if hit == ViewerHit::Reveal {
                        let reveal_path = {
                            let st = &*ptr_now;
                            st.current_path().map(Path::to_path_buf)
                        };
                        if let Some(path) = reveal_path {
                            history::reveal_image_in_explorer(&path);
                        }
                    } else {
                        let st = &mut *ptr_now;
                        match hit {
                            ViewerHit::Prev => {
                                title_changed = st.navigate_by(hwnd, -1);
                            }
                            ViewerHit::Next => {
                                title_changed = st.navigate_by(hwnd, 1);
                            }
                            ViewerHit::ZoomOut => st.animate_zoom_by(hwnd, 1.0 / 1.25, None),
                            ViewerHit::ZoomFit => {
                                st.stop_zoom_anim(hwnd);
                                st.toggle_fit_or_100(None);
                            }
                            ViewerHit::ZoomIn => st.animate_zoom_by(hwnd, 1.25, None),
                            ViewerHit::RotateCw => st.rotate_90(hwnd, true),
                            ViewerHit::AnimToggle => st.toggle_anim_playback(hwnd),
                            ViewerHit::Info => st.toggle_metadata_panel(hwnd),
                            ViewerHit::Edit => {
                                should_close = st.action_request_edit(hwnd);
                            }
                            ViewerHit::Copy => st.action_copy_current(hwnd),
                            ViewerHit::Compare
                            | ViewerHit::Convert
                            | ViewerHit::Reveal
                            | ViewerHit::Delete
                            | ViewerHit::Fullscreen => {}
                        }
                    }
                }
            }
            if title_changed && !should_close {
                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                sync_viewer_window_title(hwnd, fresh_ptr);
            }
            if should_close {
                let _ = DestroyWindow(hwnd);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let mut title_changed = false;
            {
                let st = &mut *ptr;
                if st.clear_tooltip(hwnd) {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                if delta != 0 {
                    let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                    let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                    let do_navigate = match st.cfg.image_viewer_wheel_mode {
                        ImageViewerWheelMode::Zoom => shift && !ctrl,
                        ImageViewerWheelMode::Navigate => !ctrl,
                    };
                    if do_navigate {
                        title_changed = st.navigate_by(hwnd, if delta > 0 { -1 } else { 1 });
                    } else {
                        let (sx, sy) = unpack_lparam_coords(lparam);
                        let mut pt = POINT { x: sx, y: sy };
                        let anchor = if ScreenToClient(hwnd, &mut pt).as_bool()
                            && pt_in_rect(st.viewport_rect, pt.x, pt.y)
                        {
                            Some((pt.x, pt.y))
                        } else {
                            None
                        };
                        let steps = delta as f64 / 120.0;
                        let factor = 1.18_f64.powf(steps);
                        st.animate_zoom_by(hwnd, factor, anchor);
                    }
                }
            }
            if title_changed {
                sync_viewer_window_title(hwnd, ptr);
            }
            LRESULT(0)
        }
        WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            let alt = (lparam.0 & (1 << 29)) != 0;
            let is_repeat = (lparam.0 & (1 << 30)) != 0;
            if alt && vk == VK_RETURN.0 {
                if !is_repeat {
                    toggle_fullscreen_window(hwnd, ptr);
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                let st = &mut *ptr;
                st.tracking_mouse = false;
                st.panning = false;
                let was_split = st.dragging_split;
                st.dragging_split = false;
                if was_split {
                    if let Some(ref cmp) = st.compare {
                        let sx = cmp.split_x_in_rect(st.viewport_rect);
                        st.mark_split_moved(sx, sx);
                    }
                }
                if st.is_fullscreen && st.fs_chrome_visible {
                    st.reveal_fs_chrome(hwnd, false);
                }
                let changed = st.hovered_btn.take().is_some()
                    | st.pressed_btn.take().is_some()
                    | st.clear_tooltip(hwnd)
                    | was_split;
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
            if (&mut *ptr).clear_tooltip(hwnd) {
                let _ = InvalidateRect(hwnd, None, false);
            }
            let vk = wparam.0 as u16;
            let is_repeat = (lparam.0 & (1 << 30)) != 0;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let mut should_close = false;
            let mut title_changed = false;

            if vk == VK_DELETE.0 && !is_repeat {
                let delete_args = {
                    let st = &*ptr;
                    st.current_path()
                        .map(|p| (st.cfg.effective_screenshots_dir(), p.to_path_buf()))
                };
                if let Some((root_dir, target_path)) = delete_args {
                    let (outcome, in_shots) =
                        history::delete_image_with_fallback(hwnd, &root_dir, &target_path);
                    let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                    if !fresh_ptr.is_null() {
                        (should_close, title_changed) =
                            (&mut *fresh_ptr).apply_delete_outcome(hwnd, outcome, in_shots);
                    }
                }
            } else if ctrl && vk == b'O' as u16 && !is_repeat {
                if let Some(picked) = pick_image_file_dialog(hwnd) {
                    let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                    if !fresh_ptr.is_null() {
                        title_changed = (&mut *fresh_ptr).open_new_file(hwnd, picked);
                    }
                }
            } else if ctrl && shift && vk == b'S' as u16 && !is_repeat {
                (&mut *ptr).save_current_rotation(hwnd);
            } else if ctrl && vk == b'S' as u16 && !is_repeat {
                run_quick_convert_flow(hwnd, ptr);
            } else if !ctrl && vk == b'C' as u16 && !is_repeat {
                let has_cmp = (&*ptr).compare.is_some();
                if has_cmp {
                    (&mut *ptr).toggle_compare_mode(hwnd);
                } else if let Some(picked) = pick_image_file_dialog(hwnd) {
                    let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                    if !fresh_ptr.is_null() {
                        let mode = if shift {
                            CompareMode::SideBySide
                        } else {
                            CompareMode::Split
                        };
                        (&mut *fresh_ptr).load_compare_file_async(hwnd, picked, mode);
                    }
                }
            } else if vk == VK_F11_CODE && !is_repeat {
                toggle_fullscreen_window(hwnd, ptr);
            } else if vk == VK_ESCAPE.0 && !is_repeat {
                if (&*ptr).compare.is_some() {
                    (&mut *ptr).exit_compare(hwnd);
                } else if (&*ptr).is_fullscreen {
                    toggle_fullscreen_window(hwnd, ptr);
                } else {
                    should_close = true;
                }
            } else {
                let st = &mut *ptr;
                match vk {
                    x if !ctrl && (x == VK_LEFT.0 || x == VK_PRIOR.0 || x == VK_BACK.0) => {
                        title_changed = st.navigate_by(hwnd, -1);
                    }
                    x if !ctrl && (x == VK_RIGHT.0 || x == VK_NEXT.0 || x == VK_SPACE.0) => {
                        title_changed = st.navigate_by(hwnd, 1);
                    }
                    x if !ctrl && x == VK_HOME.0 => {
                        title_changed = st.navigate_to_index(hwnd, 0);
                    }
                    x if !ctrl && x == VK_END.0 => {
                        let last = st.items.len().saturating_sub(1);
                        title_changed = st.navigate_to_index(hwnd, last);
                    }
                    x if x == VK_OEM_PLUS.0 || x == VK_ADD_CODE => {
                        st.animate_zoom_by(hwnd, 1.25, None);
                    }
                    x if x == VK_OEM_MINUS.0 || x == VK_SUBTRACT_CODE => {
                        st.animate_zoom_by(hwnd, 1.0 / 1.25, None);
                    }
                    x if x == b'0' as u16 || x == VK_NUMPAD0_CODE => {
                        st.stop_zoom_anim(hwnd);
                        st.reset_to_fit();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    x if x == b'1' as u16 || x == VK_NUMPAD1_CODE => {
                        st.stop_zoom_anim(hwnd);
                        st.zoom_to_100_or_fit(None);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    x if !ctrl && x == b'R' as u16 => {
                        st.rotate_90(hwnd, !shift);
                    }
                    x if !ctrl && x == b'L' as u16 => {
                        st.rotate_90(hwnd, false);
                    }
                    x if !ctrl && !is_repeat && x == b'X' as u16 => {
                        title_changed = st.swap_compare_ab(hwnd);
                    }
                    x if !ctrl && !is_repeat && x == b'I' as u16 => {
                        st.toggle_metadata_panel(hwnd);
                    }
                    x if !ctrl && !is_repeat && x == b'P' as u16 => {
                        st.toggle_anim_playback(hwnd);
                    }
                    x if !ctrl && x == 0xBC => {
                        st.step_anim_by(hwnd, -1);
                    }
                    x if !ctrl && x == 0xBE => {
                        st.step_anim_by(hwnd, 1);
                    }
                    x if !ctrl && !is_repeat && (x == b'E' as u16 || x == VK_RETURN.0) => {
                        should_close = st.action_request_edit(hwnd);
                    }
                    x if ctrl && x == b'C' as u16 => {
                        st.action_copy_current(hwnd);
                    }
                    _ => {}
                }
            }
            if title_changed && !should_close {
                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                sync_viewer_window_title(hwnd, fresh_ptr);
            }
            if should_close {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == VIEWER_STATUS_TIMER_ID {
                let _ = KillTimer(hwnd, VIEWER_STATUS_TIMER_ID);
                let st = &mut *ptr;
                if st.status_msg.take().is_some() {
                    if st.is_fullscreen && !st.fs_chrome_visible {
                        st.mark_viewport_dirty();
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            } else if wparam.0 == VIEWER_TOOLTIP_TIMER_ID {
                let _ = KillTimer(hwnd, VIEWER_TOOLTIP_TIMER_ID);
                let st = &mut *ptr;
                if let Some((hit, anchor)) = st.pending_tooltip {
                    let mut cur = POINT::default();
                    let still_inside = GetCursorPos(&mut cur).is_ok()
                        && ScreenToClient(hwnd, &mut cur).as_bool()
                        && pt_in_rect(anchor, cur.x, cur.y);
                    if still_inside && st.hovered_btn == Some(hit) && st.pressed_btn.is_none() {
                        st.tooltip_hit = Some(hit);
                        st.tooltip_anchor = anchor;
                        let _ = InvalidateRect(hwnd, None, false);
                    } else {
                        st.pending_tooltip = None;
                    }
                }
            } else if wparam.0 == VIEWER_ZOOM_TIMER_ID {
                (&mut *ptr).step_zoom_anim(hwnd, None);
            } else if wparam.0 == VIEWER_ANIM_TIMER_ID {
                (&mut *ptr).step_anim_frame(hwnd);
            } else if wparam.0 == VIEWER_TRIM_TIMER_ID {
                let _ = KillTimer(hwnd, VIEWER_TRIM_TIMER_ID);
                if let Some(ref mut d2d) = (&mut *ptr).d2d {
                    d2d.trim_transient_buffers();
                }
                ipc::trim_process_working_set();
            } else if wparam.0 == VIEWER_FS_HIDE_TIMER_ID {
                (&mut *ptr).hide_fs_chrome(hwnd);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            clear_window_app_user_model_id(hwnd);
            let _ = KillTimer(hwnd, VIEWER_STATUS_TIMER_ID);
            let _ = KillTimer(hwnd, VIEWER_TOOLTIP_TIMER_ID);
            let _ = KillTimer(hwnd, VIEWER_ZOOM_TIMER_ID);
            let _ = KillTimer(hwnd, VIEWER_ANIM_TIMER_ID);
            let _ = KillTimer(hwnd, VIEWER_TRIM_TIMER_ID);
            let _ = KillTimer(hwnd, VIEWER_FS_HIDE_TIMER_ID);
            // Release ID2D1HwndRenderTarget while hwnd is still valid (before WM_NCDESTROY).
            (&mut *ptr).d2d = None;
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
