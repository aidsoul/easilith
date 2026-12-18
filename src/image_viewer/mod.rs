mod assoc;
mod render;
mod state;

pub use assoc::{
    open_windows_default_apps_settings, pick_image_file_dialog, query_windows_association_status,
    register_windows_image_associations, unregister_windows_image_associations, AssociationStatus,
};

use assoc::resolve_viewer_input_path;
#[cfg(windows)]
use assoc::{enable_drag_accept_files, read_dropped_image_path};
use state::{
    collect_viewer_items, default_proxy_max_dim, ViewerFonts, ViewerHit, ViewerState,
};

use crate::config::{AppConfig, ImageViewerWheelMode};
use crate::icon::AppIconKind;
use crate::ipc;
use crate::monitors::{get_monitor_at_cursor, get_primary_monitor};
use crate::screenshots::io::{self, ViewerLoadedImage};
use crate::screenshots::{self, editor, history};
use crate::ui_common::{
    apply_dark_dwm_frame_colors, clear_window_app_user_model_id, load_module_hicon, pt_in_rect,
    set_window_app_user_model_id, unpack_lparam_coords, COL_CARD, COL_CARD_BORDER,
};
use std::ffi::OsStr;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromWindow, ScreenToClient, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK,
    VK_CONTROL, VK_DELETE, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_OEM_MINUS, VK_OEM_PLUS,
    VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect,
    GetCursorPos, GetMessageW, GetWindowLongPtrW, GetWindowRect, IsZoomed, KillTimer, LoadCursorW,
    PostQuitMessage, RegisterClassExW, SendMessageW, SetCursor, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TranslateMessage, CREATESTRUCTW, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, GWL_STYLE, HTCLIENT, HWND_TOP, ICON_BIG, ICON_SMALL, IDC_ARROW, MINMAXINFO, MSG,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SWP_SHOWWINDOW, SW_MAXIMIZE,
    SW_RESTORE, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WM_SETICON,
    WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WS_CLIPCHILDREN, WS_EX_APPWINDOW,
    WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

const VIEWER_CLASS: PCWSTR = w!("EasilithPhotoViewer");
const VIEWER_MUTEX: &str = "Local\\EasilithImageViewerMutex";
const VIEWER_STATUS_TIMER_ID: usize = 2;
const VIEWER_ZOOM_TIMER_ID: usize = 3;
const VIEWER_TOAST_MS: u32 = 2400;
const VIEWER_ZOOM_TICK_MS: u32 = 15;
const VIEWER_TOPBAR_DP: i32 = 46;
const VIEWER_STATUS_DP: i32 = 26;
const VIEWER_MIN_W_DP: i32 = 560;
const VIEWER_MIN_H_DP: i32 = 420;
const VIEWER_PROXY_MIN_DIM: u32 = 1920;
const VIEWER_PROXY_MAX_DIM: u32 = 2560;
const VIEWER_PROXY_MAX_PIXELS: usize = 4_096_000;

const WM_SETTEXT_MSG: u32 = 0x000C;
const WM_DROPFILES_MSG: u32 = 0x0233;
const WM_MOUSELEAVE: u32 = 0x02A3;
const VK_F11_CODE: u16 = 0x7A;
const VK_NUMPAD0_CODE: u16 = 0x60;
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

/// Spawns an isolated ephemeral child process (`easilith.exe --viewer <path>`) so decoded images
/// and GDI+ codecs never enter the resident daemon's working set.
pub fn spawn_viewer_for_file(path: PathBuf) {
    let Ok(exe_path) = std::env::current_exe() else {
        return;
    };
    let mut cmd = Command::new(exe_path);
    cmd.args([OsStr::new("--viewer"), path.as_os_str()])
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

/// Entry point for the isolated ephemeral Image Viewer child process (`--viewer <path>`,
/// `--shot-viewer <path>`, or direct positional image file path from Windows Explorer).
pub fn run_viewer_process(path: PathBuf) -> windows::core::Result<()> {
    let path = resolve_viewer_input_path(path);
    let cfg = AppConfig::load_or_default("config.toml");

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

    if let Some((edit_path, next_cfg)) = edit_handoff {
        editor::run_editor_blocking_guarded(Some(edit_path), next_cfg, true);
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
            }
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
            let style = if st.saved_window_style != 0 {
                st.saved_window_style
            } else {
                (WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN).0 as isize
            };
            (style, st.saved_window_rect, st.saved_was_maximized)
        };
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

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(viewer_wnd_proc),
            hInstance: hinstance,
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

        set_window_app_user_model_id(hwnd, "Easilith.Viewer");
        apply_dark_dwm_frame_colors(hwnd, COL_CARD, COL_CARD_BORDER);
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
                st.dpi = new_dpi;
                st.fonts = ViewerFonts::new(new_dpi);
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
                    st.client_w = (client.right - client.left).max(1);
                    st.client_h = (client.bottom - client.top).max(1);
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
                st.client_w = w;
                st.client_h = h;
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
                    && pt_in_rect(st.viewport_rect, cur.x, cur.y);

                let cursor_id = if st.panning {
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
            if st.panning {
                let dx = (mx - st.pan_last_x) as f64;
                let dy = (my - st.pan_last_y) as f64;
                st.pan_last_x = mx;
                st.pan_last_y = my;
                st.pan_x += dx;
                st.pan_y += dy;
                st.clamp_pan();
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            let next_hov = st.hit_test_toolbar(mx, my);
            if next_hov != st.hovered_btn {
                st.hovered_btn = next_hov;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let st = &mut *ptr;
            st.tracking_mouse = false;
            if st.hovered_btn.take().is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (needs_capture, needs_repaint) = {
                let st = &mut *ptr;
                let (mx, my) = unpack_lparam_coords(lparam);
                if let Some(hit) = st.hit_test_toolbar(mx, my) {
                    st.pressed_btn = Some(hit);
                    st.hovered_btn = Some(hit);
                    (true, true)
                } else if pt_in_rect(st.viewport_rect, mx, my) && st.can_pan() {
                    st.stop_zoom_anim(hwnd);
                    st.panning = true;
                    st.pan_last_x = mx;
                    st.pan_last_y = my;
                    (true, false)
                } else {
                    (false, false)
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
            if pt_in_rect(st.viewport_rect, mx, my) {
                st.stop_zoom_anim(hwnd);
                st.toggle_fit_or_100(Some((mx, my)));
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let st = &mut *ptr;
            st.panning = false;
            if st.pressed_btn.take().is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONUP => {
            let (was_panning, pressed, released) = {
                let st = &mut *ptr;
                let (mx, my) = unpack_lparam_coords(lparam);
                let was_pan = st.panning;
                st.panning = false;
                let prs = st.pressed_btn.take();
                let rel = st.hit_test_toolbar(mx, my);
                st.hovered_btn = rel;
                (was_pan, prs, rel)
            };
            if was_panning || pressed.is_some() {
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
                            ViewerHit::Edit => {
                                should_close = st.action_request_edit(hwnd);
                            }
                            ViewerHit::Copy => st.action_copy_current(hwnd),
                            ViewerHit::Reveal | ViewerHit::Delete | ViewerHit::Fullscreen => {}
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
                let changed = st.hovered_btn.take().is_some() | st.pressed_btn.take().is_some();
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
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
            } else if vk == VK_F11_CODE && !is_repeat {
                toggle_fullscreen_window(hwnd, ptr);
            } else if vk == VK_ESCAPE.0 && !is_repeat {
                if (&*ptr).is_fullscreen {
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
                    x if !ctrl && x == b'R' as u16 => {
                        st.rotate_90(hwnd, !shift);
                    }
                    x if !ctrl && x == b'L' as u16 => {
                        st.rotate_90(hwnd, false);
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
                    let _ = InvalidateRect(hwnd, None, false);
                }
            } else if wparam.0 == VIEWER_ZOOM_TIMER_ID {
                (&mut *ptr).step_zoom_anim(hwnd, None);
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
            let _ = KillTimer(hwnd, VIEWER_ZOOM_TIMER_ID);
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
