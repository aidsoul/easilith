mod history_window;
mod layout;
mod module_window;
mod pages;
mod state;
mod tabs;
mod virtual_list;

use crate::config::{AppConfig, MAX_LAUNCHER_FOLDERS, MAX_LAUNCHER_PATTERN_LEN};
use crate::hotkeys::{CommandAction, HotkeyBinding, TitlebarTrigger};
use crate::ipc::{
    ActiveModulesSnapshot, IpcClient, IpcRequest, IpcResponse, SecuredMutexGuard, UpdatePhase,
    WM_APP_IPC_EVENT,
};
use crate::shortcuts::{
    create_or_update_shortcut, query_shortcut_status, remove_shortcut, sync_start_menu_shortcuts,
    ShortcutLocation, ShortcutStatus, ShortcutTarget,
};
use crate::icon::AppIconKind;
use crate::ui_common::{
    apply_dark_dwm_frame_colors, clear_window_app_user_model_id, dialog::confirm_destructive,
    draw_tooltip_overlay, load_app_hicon, load_shared_app_hicon, set_window_app_user_model_id,
    set_window_app_user_model_relaunch, to_wide, toast::WM_APP_OPEN_SYSTEM_TAB,
    unpack_lparam_coords, Canvas, COL_BG, COL_BTN_BORDER_HOVER, COL_CARD_BORDER, COL_DIVIDER,
};
use crate::window_memory::clear_saved_history_and_count;
use history_window::read_clipboard_text;
pub use history_window::run_history_process;
use layout::ShellLayout;
use module_window::{
    draw_inline_module_content_shapes, draw_inline_module_content_text,
    draw_inline_module_dropdown_overlay, draw_inline_module_header_shapes,
    draw_inline_module_header_text, ModuleHitTarget, MAX_LAUNCHER_ALIAS_FILTER_CHARS,
    MAX_RUNNING_EXE_FILTER_CHARS,
};
use state::{
    build_alt_tab_options, build_taskbar_monitor_options, cursor_inside_client_rect,
    filter_modules_by_query, invalidate_all_windows, ActivePage, CaptureTarget, ModuleId,
    SettingsDialogState, SharedSettingsCore, ShellHitTarget, StatusKind, AUTHOR_EMAIL,
    AUTHOR_EMAIL_MAILTO, AUTHOR_GITHUB_URL, MAX_SEARCH_QUERY_CHARS, STATUS_CLEAR_TIMER_ID,
};
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use tabs::category::{
    draw_category_content_shapes, draw_category_content_text, draw_category_header_shapes,
    draw_category_header_text,
};
use tabs::sidebar::{draw_sidebar_shapes, draw_sidebar_text};
use tabs::system::{draw_system_content_shapes, draw_system_content_text, draw_system_header_text};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, GetDIBits, IntersectClipRect, InvalidateRect, RestoreDC, SaveDC, ScreenToClient,
    SelectObject, SetBkMode, SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    HBRUSH, HDC, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK,
    VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect,
    GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, IsWindow, KillTimer,
    LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    GWLP_USERDATA, HTCLIENT, ICON_BIG, ICON_SMALL, IDC_ARROW, MSG, SM_CXICON, SM_CXSCREEN,
    SM_CXSMICON, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_RESTORE, SW_SHOW,
    SW_SHOWNORMAL, WINDOW_EX_STYLE, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DESTROY,
    WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_SETCURSOR, WM_SETICON, WM_TIMER, WM_XBUTTONUP, WNDCLASSEXW,
    WS_CAPTION, WS_CLIPCHILDREN, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: isize,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GlobalFree(hmem: *mut c_void) -> *mut c_void;
}

const MODULES_REFRESH_TIMER_ID: usize = 1;
const MODULES_REFRESH_INTERVAL_MS: u32 = 1500;
const TOOLTIP_TIMER_ID: usize = 2;
const TOOLTIP_DELAY_MS: u32 = 450;
const TOOLTIP_WATCH_MS: u32 = 200;
const WM_MOUSELEAVE: u32 = 0x02A3;

static SETTINGS_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

/// Entry point for the ephemeral Settings UI child process (`Easilith.exe --settings [--system]`).
/// Runs a single unified two-column Win32 Settings window (single `HWND` + single render context)
/// and exits completely on close so Windows reclaims 100% of its memory.
/// Optionally jumps straight to the `Система` section when `open_system` is true.
pub fn run_settings_process_with_options(open_system: bool) -> windows::core::Result<()> {
    let Some(_instance_guard) = SecuredMutexGuard::acquire("Local\\EasilithSettingsInstanceMutex")
    else {
        // Another `--settings` instance is already open: restore and focus it.
        unsafe {
            if let Ok(existing) = FindWindowW(w!("EasilithSettingsWindow"), PCWSTR::null()) {
                if !existing.0.is_null() && IsWindow(existing).as_bool() {
                    let _ = ShowWindow(existing, SW_RESTORE);
                    let _ = SetForegroundWindow(existing);
                    if open_system {
                        let _ = PostMessageW(existing, WM_APP_OPEN_SYSTEM_TAB, WPARAM(0), LPARAM(0));
                    }
                }
            }
        }
        return Ok(());
    };

    let ipc_client = IpcClient::connect();
    let initial_cfg = AppConfig::load_or_default("config.toml");

    // SAFETY: Creates the standalone Settings window and pumps its message loop until WM_QUIT.
    unsafe {
        let hmod = GetModuleHandleW(None)?;
        let hinstance = HINSTANCE(hmod.0);
        let class_name = w!("EasilithSettingsWindow");

        let big_dim = GetSystemMetrics(SM_CXICON).max(32);
        let small_dim = GetSystemMetrics(SM_CXSMICON).max(16);

        if !SETTINGS_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let class_icon = load_shared_app_hicon(hinstance, big_dim);
            let class_small_icon = load_shared_app_hicon(hinstance, small_dim);
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(settings_wnd_proc),
                hInstance: hinstance,
                hIcon: class_icon,
                hIconSm: class_small_icon,
                hCursor: cursor,
                hbrBackground: HBRUSH::default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        }

        let sys_dpi = {
            let d = GetDpiForSystem();
            if d > 0 {
                d as i32
            } else {
                96
            }
        };
        let initial_shell = ShellLayout::new(sys_dpi);

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let ex_style = WINDOW_EX_STYLE(0);
        let mut win_rect = RECT {
            left: 0,
            top: 0,
            right: initial_shell.client_w,
            bottom: initial_shell.client_h,
        };
        let _ = AdjustWindowRectExForDpi(
            &mut win_rect,
            style,
            false,
            ex_style,
            sys_dpi.max(96) as u32,
        );

        let win_w = win_rect.right - win_rect.left;
        let win_h = win_rect.bottom - win_rect.top;
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let win_x = ((screen_w - win_w) / 2).max(0);
        let win_y = ((screen_h - win_h) / 2).max(0);

        let title_wide = to_wide("Easilith — Настройки");
        let hwnd = CreateWindowExW(
            ex_style,
            class_name,
            PCWSTR(title_wide.as_ptr()),
            style,
            win_x,
            win_y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance,
            None,
        )?;

        // Query the actual per-monitor DPI for `hwnd` via GetDpiForWindow and resize if needed.
        let win_dpi = {
            let d = GetDpiForWindow(hwnd);
            if d > 0 {
                d as i32
            } else {
                sys_dpi
            }
        };
        if win_dpi != sys_dpi {
            let dpi_shell = ShellLayout::new(win_dpi);
            let mut dpi_rect = RECT {
                left: 0,
                top: 0,
                right: dpi_shell.client_w,
                bottom: dpi_shell.client_h,
            };
            let _ = AdjustWindowRectExForDpi(
                &mut dpi_rect,
                style,
                false,
                ex_style,
                win_dpi.max(96) as u32,
            );
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                0,
                0,
                dpi_rect.right - dpi_rect.left,
                dpi_rect.bottom - dpi_rect.top,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        apply_settings_app_user_model(hwnd);
        apply_dark_dwm_frame_colors(hwnd, COL_BG, COL_CARD_BORDER);

        let mut owned_icons = Vec::new();
        let (big_icon, big_owned) = load_app_hicon(hinstance, big_dim);
        if !big_icon.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(big_icon.0 as isize),
            );
            if big_owned {
                owned_icons.push(big_icon);
            }
        }
        let (small_icon, small_owned) = load_app_hicon(hinstance, small_dim);
        if !small_icon.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(small_icon.0 as isize),
            );
            if small_owned {
                owned_icons.push(small_icon);
            }
        }

        if let Some(client) = ipc_client.as_ref() {
            client.set_notify_hwnd(hwnd);
            let _ = client.send(IpcRequest::GetRuntimeState);
            let _ = client.send(IpcRequest::GetUpdateStatus);
        }

        let core = Rc::new(RefCell::new(SharedSettingsCore::new(
            initial_cfg,
            ipc_client,
        )));
        core.borrow_mut().main_hwnd = hwnd;

        // Transfer sole ownership of `core` into `SettingsDialogState` so WM_DESTROY drops it immediately.
        let mut state = Box::new(SettingsDialogState::new(win_dpi, core, owned_icons));
        if open_system {
            state.enter_system();
        }
        sync_modules_refresh_timer(hwnd, &state);

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    crate::ipc::trim_process_working_set();
    Ok(())
}

#[inline]
fn sync_module_view_interaction(state: &mut SettingsDialogState) {
    if let ActivePage::Module { view, .. } = &mut state.active_page {
        view.hovered = match state.hovered {
            Some(ShellHitTarget::Module(t)) => Some(t),
            _ => None,
        };
        view.pressed = match state.pressed {
            Some(ShellHitTarget::Module(t)) => Some(t),
            _ => None,
        };
        view.dragging_inner_scrollbar = state.dragging_inner_scrollbar;
    }
}

unsafe fn update_hover_from_cursor(hwnd: HWND, state: &mut SettingsDialogState) {
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_ok() && ScreenToClient(hwnd, &mut pt).as_bool() {
        let next = {
            let core = state.core.borrow();
            state.hit_test(&core, pt.x, pt.y)
        };
        state.hovered = next;
        sync_module_view_interaction(state);
    }
}

fn update_scrollbar_drag(state: &mut SettingsDialogState, y: i32) -> bool {
    let content_h = {
        let core = state.core.borrow();
        state.active_content_height(&core)
    };
    let max_scroll = state.shell.max_scroll(content_h);
    if max_scroll <= 0 {
        return false;
    }
    let Some(thumb) = state
        .shell
        .scrollbar_thumb_rect(content_h, state.active_page.scroll_y())
    else {
        return false;
    };
    let track = state.shell.scrollbar_track;
    let thumb_h = (thumb.bottom - thumb.top).max(1);
    let travel = ((track.bottom - track.top) - thumb_h).max(1);
    let desired_top = (y - state.scrollbar_drag_offset).clamp(track.top, track.top + travel);
    let next_scroll =
        (((desired_top - track.top) as i64 * max_scroll as i64) / travel as i64) as i32;
    let next_scroll = next_scroll.clamp(0, max_scroll);
    if next_scroll != state.active_page.scroll_y() {
        state.active_page.set_scroll_y(next_scroll);
        true
    } else {
        false
    }
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsDialogState;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as i32;
            let new_dpi = if new_dpi > 0 {
                new_dpi
            } else {
                let d = GetDpiForWindow(hwnd);
                if d > 0 {
                    d as i32
                } else {
                    96
                }
            };
            if !state_ptr.is_null() {
                let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                let (client_w, client_h) = {
                    let state = &mut *state_ptr;
                    state.apply_dpi(new_dpi);
                    state.client_size()
                };
                let style =
                    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
                let ex_style = WINDOW_EX_STYLE(0);
                let mut adj = RECT {
                    left: 0,
                    top: 0,
                    right: client_w,
                    bottom: client_h,
                };
                let _ = AdjustWindowRectExForDpi(
                    &mut adj,
                    style,
                    false,
                    ex_style,
                    new_dpi.max(96) as u32,
                );
                let target_w = adj.right - adj.left;
                let target_h = adj.bottom - adj.top;

                if lparam.0 != 0 {
                    let suggested = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        suggested.left,
                        suggested.top,
                        target_w,
                        target_h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                } else {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        0,
                        0,
                        target_w,
                        target_h,
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
            } else if lparam.0 != 0 {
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
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !state_ptr.is_null() && !hdc.0.is_null() {
                let state = &mut *state_ptr;
                paint_settings_window(hwnd, hdc, state);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if !state.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    state.tracking_mouse = true;
                }
                let (x, y) = unpack_lparam_coords(lparam);

                if state.dragging_scrollbar {
                    if update_scrollbar_drag(state, y) {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }

                if let Some(list_id) = state.dragging_inner_scrollbar {
                    let changed = if let ActivePage::Module { view, .. } = &mut state.active_page {
                        view.update_inner_scrollbar_drag(
                            list_id,
                            y + view.scroll_y,
                            state.inner_scrollbar_drag_offset,
                        )
                    } else {
                        false
                    };
                    if changed {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }

                let mut need_repaint = false;
                let (new_hover, next_tip) = {
                    let core = state.core.borrow();
                    (state.hit_test(&core, x, y), state.tooltip_at(&core, x, y))
                };

                if new_hover != state.hovered {
                    state.hovered = new_hover;
                    sync_module_view_interaction(state);
                    need_repaint = true;
                }

                if next_tip != state.pending_tooltip {
                    state.pending_tooltip = next_tip;
                    if state.tooltip_text.take().is_some() {
                        need_repaint = true;
                    }
                    let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                    if next_tip.is_some() {
                        let _ = SetTimer(hwnd, TOOLTIP_TIMER_ID, TOOLTIP_DELAY_MS, None);
                    }
                }

                if need_repaint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if !state_ptr.is_null() {
                let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                let state = &mut *state_ptr;
                state.tracking_mouse = false;
                state.pending_tooltip = None;
                let changed =
                    state.hovered.take().is_some() | state.tooltip_text.take().is_some();
                sync_module_view_interaction(state);
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if !state_ptr.is_null() {
                let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                let state = &mut *state_ptr;
                state.pending_tooltip = None;
                let tip_cleared = state.tooltip_text.take().is_some();

                if state.dragging_scrollbar || state.dragging_inner_scrollbar.is_some() {
                    return LRESULT(0);
                }

                // 1. Give active inline module inner lists / steppers first crack at wheel events.
                let (block_outer, consumed_inner, sync_inner_hover) =
                    if let ActivePage::Module { view, .. } = &mut state.active_page {
                        if view.has_open_dropdown() {
                            (true, false, false)
                        } else {
                            let core_clone = Rc::clone(&state.core);
                            let consumed = view.handle_wheel(hwnd, &core_clone, delta, lparam);
                            let is_list_module = view.module != ModuleId::SecondaryTaskbar;
                            (false, consumed, consumed && is_list_module)
                        }
                    } else {
                        (false, false, false)
                    };
                if block_outer {
                    if tip_cleared {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
                if consumed_inner {
                    if sync_inner_hover {
                        update_hover_from_cursor(hwnd, state);
                        let _ = InvalidateRect(hwnd, None, false);
                    } else if tip_cleared {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }

                // 2. Scroll the right pane content viewport.
                let content_h = {
                    let core = state.core.borrow();
                    state.active_content_height(&core)
                };
                let max_scroll = state.shell.max_scroll(content_h);
                if max_scroll > 0 {
                    let raw_step = -((delta as i32 * state.shell.scale(52)) / 120);
                    let step = if raw_step != 0 {
                        raw_step
                    } else if delta > 0 {
                        -state.shell.scale(24)
                    } else {
                        state.shell.scale(24)
                    };
                    let cur = state.active_page.scroll_y();
                    let next = (cur + step).clamp(0, max_scroll);
                    if next != cur {
                        state.active_page.set_scroll_y(next);
                        update_hover_from_cursor(hwnd, state);
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                }

                if tip_cleared {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_XBUTTONUP => {
            if !state_ptr.is_null() && ((wparam.0 >> 16) & 0xFFFF) == 1 {
                let left_core = {
                    let state = &mut *state_ptr;
                    if state.active_page.active_module().is_some() {
                        let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                        state.leave_module_to_origin();
                        sync_modules_refresh_timer(hwnd, state);
                        Some(Rc::clone(&state.core))
                    } else {
                        None
                    }
                };
                if let Some(core_clone) = left_core {
                    invalidate_all_windows(&core_clone);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SETCURSOR => {
            if !state_ptr.is_null() && ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                let state = &*state_ptr;
                let cursor = if state.dragging_scrollbar || state.dragging_inner_scrollbar.is_some()
                {
                    state.cursor_hand
                } else {
                    match state.hovered {
                        Some(ShellHitTarget::SearchBox)
                        | Some(ShellHitTarget::Module(
                            ModuleHitTarget::FocusLauncherPatternInput,
                        ))
                        | Some(ShellHitTarget::Module(
                            ModuleHitTarget::FocusLauncherAliasField(_),
                        ))
                        | Some(ShellHitTarget::Module(
                            ModuleHitTarget::FocusLauncherAliasFilter,
                        ))
                        | Some(ShellHitTarget::Module(
                            ModuleHitTarget::FocusRunningExeFilter,
                        )) => state.cursor_ibeam,
                        Some(ShellHitTarget::Module(t)) if t.is_passive_hover() => {
                            state.cursor_arrow
                        }
                        Some(_) => state.cursor_hand,
                        None => state.cursor_arrow,
                    }
                };
                if !cursor.0.is_null() {
                    SetCursor(cursor);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            if !state_ptr.is_null() {
                let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                let (needs_capture, core_clone) = {
                    let state = &mut *state_ptr;
                    state.pending_tooltip = None;
                    state.tooltip_text = None;
                    let (x, y) = unpack_lparam_coords(lparam);

                    let target = {
                        let core = state.core.borrow();
                        state.hit_test(&core, x, y)
                    };

                    // Focus management for sidebar search box & launcher inline inputs
                    if target == Some(ShellHitTarget::SearchBox) {
                        state.search_focused = true;
                        if let ActivePage::Module { view, .. } = &mut state.active_page {
                            view.launcher_pattern_focused = false;
                            view.launcher_alias_field = None;
                            view.launcher_alias_filter_focused = false;
                            view.running_filter_focused = false;
                        }
                    } else if target != Some(ShellHitTarget::SearchClear) {
                        state.search_focused = false;
                    }

                    if let ActivePage::Module { view, .. } = &mut state.active_page {
                        if target
                            == Some(ShellHitTarget::Module(
                                ModuleHitTarget::FocusLauncherPatternInput,
                            ))
                        {
                            view.launcher_pattern_focused = true;
                        } else if target
                            != Some(ShellHitTarget::Module(ModuleHitTarget::AddLauncherPattern))
                        {
                            view.launcher_pattern_focused = false;
                        }

                        if target
                            == Some(ShellHitTarget::Module(
                                ModuleHitTarget::FocusLauncherAliasFilter,
                            ))
                        {
                            view.launcher_alias_filter_focused = true;
                        } else if target
                            != Some(ShellHitTarget::Module(
                                ModuleHitTarget::ClearLauncherAliasFilter,
                            ))
                        {
                            view.launcher_alias_filter_focused = false;
                        }

                        if target
                            == Some(ShellHitTarget::Module(
                                ModuleHitTarget::FocusRunningExeFilter,
                            ))
                        {
                            view.running_filter_focused = true;
                        } else if target
                            != Some(ShellHitTarget::Module(
                                ModuleHitTarget::ClearRunningExeFilter,
                            ))
                        {
                            view.running_filter_focused = false;
                        }

                        match target {
                            Some(ShellHitTarget::Module(
                                ModuleHitTarget::FocusLauncherAliasField(field),
                            )) => {
                                view.launcher_alias_field = Some(field);
                            }
                            Some(ShellHitTarget::Module(
                                ModuleHitTarget::SelectLauncherAliasKind(_)
                                | ModuleHitTarget::SaveLauncherAlias
                                | ModuleHitTarget::CancelLauncherAliasEdit
                                | ModuleHitTarget::EditLauncherAlias(_)
                                | ModuleHitTarget::EditLauncherAliasBtn(_),
                            )) => {}
                            _ => {
                                view.launcher_alias_field = None;
                            }
                        }
                    }

                    if target == Some(ShellHitTarget::Scrollbar) {
                        let content_h = {
                            let core = state.core.borrow();
                            state.active_content_height(&core)
                        };
                        let cur_scroll = state.active_page.scroll_y();
                        if let Some(thumb) = state.shell.scrollbar_thumb_rect(content_h, cur_scroll)
                        {
                            let thumb_h = (thumb.bottom - thumb.top).max(1);
                            state.dragging_scrollbar = true;
                            if y >= thumb.top && y <= thumb.bottom {
                                state.scrollbar_drag_offset = y - thumb.top;
                            } else {
                                state.scrollbar_drag_offset = thumb_h / 2;
                                let _ = update_scrollbar_drag(state, y);
                            }
                        }
                        state.pressed = target;
                        state.hovered = target;
                        sync_module_view_interaction(state);
                        (true, Rc::clone(&state.core))
                    } else if let Some(ShellHitTarget::Module(
                        ModuleHitTarget::InnerListScrollbar(list_id),
                    )) = target
                    {
                        let mut started = false;
                        if let ActivePage::Module { view, .. } = &mut state.active_page {
                            if let Some((offset, _changed)) =
                                view.begin_inner_scrollbar_drag(list_id, y + view.scroll_y)
                            {
                                state.dragging_inner_scrollbar = Some(list_id);
                                state.inner_scrollbar_drag_offset = offset;
                                started = true;
                            }
                        }
                        state.pressed = if started { target } else { None };
                        state.hovered = target;
                        sync_module_view_interaction(state);
                        (started, Rc::clone(&state.core))
                    } else {
                        let is_passive = matches!(
                            target,
                            Some(ShellHitTarget::Module(t)) if t.is_passive_hover()
                        );
                        state.pressed = if is_passive { None } else { target };
                        state.hovered = target;
                        sync_module_view_interaction(state);
                        if target.is_none() || is_passive {
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                view.close_dropdowns();
                            }
                            let mut core = state.core.borrow_mut();
                            if core.capturing.is_some() {
                                core.cancel_capture();
                                core.clear_status();
                            }
                        }
                        (target.is_some() && !is_passive, Rc::clone(&state.core))
                    }
                };

                if needs_capture {
                    SetCapture(hwnd);
                }
                invalidate_all_windows(&core_clone);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if !state_ptr.is_null() {
                let (was_dragging, was_pressed, released_on, core_clone) = {
                    let state = &mut *state_ptr;
                    let (x, y) = unpack_lparam_coords(lparam);
                    let was_dragging = std::mem::take(&mut state.dragging_scrollbar)
                        | state.dragging_inner_scrollbar.take().is_some();
                    let was_pressed = state.pressed.take();
                    let released_on = {
                        let core = state.core.borrow();
                        state.hit_test(&core, x, y)
                    };
                    state.hovered = released_on;
                    sync_module_view_interaction(state);
                    (was_dragging, was_pressed, released_on, Rc::clone(&state.core))
                };

                if was_dragging || was_pressed.is_some() {
                    let _ = ReleaseCapture();
                }

                if !was_dragging {
                    if let Some(target) = was_pressed {
                        if released_on == Some(target) {
                            dispatch_shell_click(hwnd, &core_clone, target);
                            if IsWindow(hwnd).as_bool() {
                                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA)
                                    as *mut SettingsDialogState;
                                if !ptr.is_null() {
                                    update_hover_from_cursor(hwnd, &mut *ptr);
                                }
                            }
                        }
                    }
                }

                invalidate_all_windows(&core_clone);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                let changed = state.pressed.take().is_some()
                    | std::mem::take(&mut state.dragging_scrollbar)
                    | state.dragging_inner_scrollbar.take().is_some();
                sync_module_view_interaction(state);
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            if !state_ptr.is_null() {
                if (wparam.0 & 0xFFFF) == 0 {
                    let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                    let (changed, core_clone) = {
                        let state = &mut *state_ptr;
                        state.tracking_mouse = false;
                        state.pending_tooltip = None;
                        let mut changed = state.hovered.take().is_some()
                            | state.pressed.take().is_some()
                            | state.tooltip_text.take().is_some()
                            | std::mem::take(&mut state.dragging_scrollbar)
                            | state.dragging_inner_scrollbar.take().is_some()
                            | std::mem::take(&mut state.search_focused);
                        if let ActivePage::Module { view, .. } = &mut state.active_page {
                            changed |= view.hovered.take().is_some()
                                | view.pressed.take().is_some()
                                | view.dragging_inner_scrollbar.take().is_some()
                                | view.close_dropdowns()
                                | std::mem::take(&mut view.launcher_pattern_focused)
                                | std::mem::take(&mut view.launcher_alias_filter_focused)
                                | std::mem::take(&mut view.running_filter_focused);
                        }
                        if let Ok(mut core) = state.core.try_borrow_mut() {
                            if core.capturing.is_some() {
                                core.cancel_capture();
                                core.clear_status();
                                changed = true;
                            }
                        }
                        (changed, Rc::clone(&state.core))
                    };
                    if changed {
                        invalidate_all_windows(&core_clone);
                    }
                } else {
                    // Lazy refresh ONLY for the currently active section (no eager disk/registry work).
                    let (changed, core_clone) = {
                        let state = &*state_ptr;
                        let need_shortcuts = state.active_page.is_system()
                            || state.active_page.active_module() == Some(ModuleId::ImageEditor);
                        let need_assoc =
                            state.active_page.active_module() == Some(ModuleId::ImageViewer);
                        let mut changed = false;
                        if need_shortcuts || need_assoc {
                            if let Ok(mut core) = state.core.try_borrow_mut() {
                                if need_shortcuts {
                                    let prev_shortcuts = core.shortcut_statuses;
                                    core.refresh_shortcut_statuses();
                                    if core.shortcut_statuses != prev_shortcuts {
                                        changed = true;
                                    }
                                }
                                if need_assoc {
                                    let prev_assoc = core.image_viewer_assoc_status;
                                    core.refresh_image_viewer_assoc_status();
                                    if core.image_viewer_assoc_status != prev_assoc {
                                        changed = true;
                                    }
                                }
                            }
                        }
                        (changed, Rc::clone(&state.core))
                    };
                    if changed {
                        invalidate_all_windows(&core_clone);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CHAR => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if state.search_focused {
                    if let Some(ch) = char::from_u32(wparam.0 as u32) {
                        if !ch.is_control()
                            && state.search_query.chars().count() < MAX_SEARCH_QUERY_CHARS
                        {
                            state.search_query.push(ch);
                            state.refresh_search_view();
                            sync_modules_refresh_timer(hwnd, state);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    return LRESULT(0);
                }
                if let ActivePage::Module { view, .. } = &mut state.active_page {
                    if view.launcher_pattern_focused {
                        if let Some(ch) = char::from_u32(wparam.0 as u32) {
                            if !ch.is_control()
                                && view.launcher_pattern_input.chars().count()
                                    < MAX_LAUNCHER_PATTERN_LEN * 2
                            {
                                view.launcher_pattern_input.push(ch);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        return LRESULT(0);
                    }
                    if view.launcher_alias_filter_focused {
                        if let Some(ch) = char::from_u32(wparam.0 as u32) {
                            if !ch.is_control()
                                && view.launcher_alias_filter.chars().count()
                                    < MAX_LAUNCHER_ALIAS_FILTER_CHARS
                            {
                                let prev_had_len = view.launcher_alias_filter.trim().len();
                                view.launcher_alias_filter.push(ch);
                                let query_changed =
                                    !ch.is_whitespace() || view.launcher_alias_filter.trim().len() != prev_had_len;
                                if query_changed {
                                    let core = state.core.borrow();
                                    view.rebuild_alias_filter(
                                        &core.draft_cfg.launcher_aliases,
                                        true,
                                    );
                                }
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        return LRESULT(0);
                    }
                    if view.running_filter_focused {
                        let mut rebuilt = false;
                        if let Some(ch) = char::from_u32(wparam.0 as u32) {
                            if !ch.is_control()
                                && view.running_filter.chars().count() < MAX_RUNNING_EXE_FILTER_CHARS
                            {
                                let prev_had_len = view.running_filter.trim().len();
                                view.running_filter.push(ch);
                                let query_changed =
                                    !ch.is_whitespace() || view.running_filter.trim().len() != prev_had_len;
                                if query_changed {
                                    let core = state.core.borrow();
                                    view.rebuild_running_windows(&core, true);
                                    rebuilt = true;
                                }
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        if rebuilt {
                            update_hover_from_cursor(hwnd, state);
                        }
                        return LRESULT(0);
                    }
                    if view.launcher_alias_field.is_some() {
                        if let Some(ch) = char::from_u32(wparam.0 as u32) {
                            if !ch.is_control() {
                                if let Some((buf, max_chars)) = view.active_alias_input_mut() {
                                    if buf.chars().count() < max_chars {
                                        buf.push(ch);
                                        let _ = InvalidateRect(hwnd, None, false);
                                    }
                                }
                            }
                        }
                        return LRESULT(0);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
            if !state_ptr.is_null() {
                let vk = (wparam.0 & 0xFFFF) as u16;
                let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;

                // Ctrl+F focuses sidebar quick search from anywhere in the Settings window.
                if ctrl && vk == 0x46 {
                    let state = &mut *state_ptr;
                    state.core.borrow_mut().cancel_capture();
                    if let ActivePage::Module { view, .. } = &mut state.active_page {
                        view.launcher_pattern_focused = false;
                        view.launcher_alias_field = None;
                        view.launcher_alias_filter_focused = false;
                        view.running_filter_focused = false;
                        view.close_dropdowns();
                    }
                    state.search_focused = true;
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }

                // 1. Sidebar search box keyboard handling
                if (*state_ptr).search_focused {
                    if vk == VK_BACK.0 {
                        let state = &mut *state_ptr;
                        if ctrl {
                            state.search_query.clear();
                        } else {
                            state.search_query.pop();
                        }
                        state.refresh_search_view();
                        sync_modules_refresh_timer(hwnd, state);
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if ctrl && vk == 0x56 {
                        if let Some(text) = read_clipboard_text(hwnd) {
                            let state = &mut *state_ptr;
                            let mut cur_len = state.search_query.chars().count();
                            let mut changed = false;
                            for ch in text.chars() {
                                if cur_len >= MAX_SEARCH_QUERY_CHARS {
                                    break;
                                }
                                if matches!(ch, '\r' | '\n' | '\t') {
                                    break;
                                }
                                if !ch.is_control() {
                                    state.search_query.push(ch);
                                    cur_len += 1;
                                    changed = true;
                                }
                            }
                            if changed {
                                state.refresh_search_view();
                                sync_modules_refresh_timer(hwnd, state);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        return LRESULT(0);
                    }
                    if vk == VK_RETURN.0 {
                        let state = &mut *state_ptr;
                        let single_match = match &state.active_page {
                            ActivePage::Search(p) if p.matched.len() == 1 => {
                                Some(p.matched.as_slice()[0])
                            }
                            _ => None,
                        };
                        if let Some(module) = single_match {
                            let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                            state.enter_module(module);
                            sync_modules_refresh_timer(hwnd, state);
                        } else {
                            state.search_focused = false;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if vk == VK_ESCAPE.0 {
                        let state = &mut *state_ptr;
                        if !state.search_query.is_empty() {
                            state.search_query.clear();
                            state.refresh_search_view();
                            sync_modules_refresh_timer(hwnd, state);
                        }
                        state.search_focused = false;
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                }

                // 2. Launcher exclusion pattern inline input handling
                let pattern_focused = matches!(
                    &(*state_ptr).active_page,
                    ActivePage::Module { view, .. } if view.launcher_pattern_focused
                );
                if pattern_focused {
                    if vk == VK_BACK.0 {
                        let state = &mut *state_ptr;
                        if let ActivePage::Module { view, .. } = &mut state.active_page {
                            if ctrl {
                                view.launcher_pattern_input.clear();
                            } else {
                                view.launcher_pattern_input.pop();
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if ctrl && vk == 0x56 {
                        if let Some(text) = read_clipboard_text(hwnd) {
                            let state = &mut *state_ptr;
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                let mut changed = false;
                                let max_chars = MAX_LAUNCHER_PATTERN_LEN * 2;
                                let mut cur_len = view.launcher_pattern_input.chars().count();
                                let mut prev_sep =
                                    view.launcher_pattern_input.ends_with([',', ';', ' ']);
                                for ch in text.chars() {
                                    if cur_len >= max_chars {
                                        break;
                                    }
                                    if matches!(ch, '\r' | '\n' | '\t') {
                                        if !prev_sep && !view.launcher_pattern_input.is_empty() {
                                            view.launcher_pattern_input.push(',');
                                            cur_len += 1;
                                            prev_sep = true;
                                            changed = true;
                                        }
                                        continue;
                                    }
                                    if !ch.is_control() {
                                        view.launcher_pattern_input.push(ch);
                                        cur_len += 1;
                                        prev_sep = matches!(ch, ',' | ';' | ' ');
                                        changed = true;
                                    }
                                }
                                if changed {
                                    let _ = InvalidateRect(hwnd, None, false);
                                }
                            }
                        }
                        return LRESULT(0);
                    }
                    if vk == VK_RETURN.0 {
                        let core_clone = {
                            let state = &mut *state_ptr;
                            let core_clone = Rc::clone(&state.core);
                            let mut core = state.core.borrow_mut();
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                view.commit_launcher_pattern_input(&mut core);
                            }
                            core_clone
                        };
                        invalidate_all_windows(&core_clone);
                        return LRESULT(0);
                    }
                    if vk == VK_ESCAPE.0 {
                        let state = &mut *state_ptr;
                        if let ActivePage::Module { view, .. } = &mut state.active_page {
                            view.launcher_pattern_focused = false;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                }

                // 2b. Launcher alias/snippet editor inline inputs handling
                let alias_field = match &(*state_ptr).active_page {
                    ActivePage::Module { view, .. } => view.launcher_alias_field,
                    _ => None,
                };
                if let Some(active_field) = alias_field {
                    if vk == VK_BACK.0 {
                        let state = &mut *state_ptr;
                        if let ActivePage::Module { view, .. } = &mut state.active_page {
                            if let Some((buf, _)) = view.active_alias_input_mut() {
                                if ctrl {
                                    buf.clear();
                                } else {
                                    buf.pop();
                                }
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if vk == VK_TAB.0 {
                        let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                        let state = &mut *state_ptr;
                        if let ActivePage::Module { view, .. } = &mut state.active_page {
                            view.launcher_alias_field = Some(active_field.cycle(shift));
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if ctrl && vk == 0x56 {
                        if let Some(raw_text) = read_clipboard_text(hwnd) {
                            let text = raw_text.trim_end_matches(['\r', '\n']);
                            let state = &mut *state_ptr;
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                let is_name =
                                    active_field == module_window::LauncherAliasField::Name;
                                let is_value =
                                    active_field == module_window::LauncherAliasField::Value;
                                let has_nl = text.contains(['\r', '\n']);
                                let alias_kind = view.launcher_alias_kind;
                                let is_snippet = is_value
                                    && (alias_kind == crate::config::LauncherAliasKind::Snippet
                                        || (alias_kind == crate::config::LauncherAliasKind::Auto
                                            && has_nl
                                            && !{
                                                let t = text.trim_start();
                                                let l = t.to_ascii_lowercase();
                                                l.starts_with("http://")
                                                    || l.starts_with("https://")
                                                    || t.starts_with('>')
                                            }));
                                if let Some((buf, max_chars)) = view.active_alias_input_mut() {
                                    let mut cur_len = buf.chars().count();
                                    let mut changed = false;
                                    let mut prev_cr = false;
                                    for ch in text.chars() {
                                        if cur_len >= max_chars {
                                            break;
                                        }
                                        if ch == '\r' || ch == '\n' {
                                            if !is_snippet {
                                                break;
                                            }
                                            if ch == '\n' && prev_cr {
                                                prev_cr = false;
                                                continue;
                                            }
                                            prev_cr = ch == '\r';
                                            if cur_len + 2 <= max_chars {
                                                buf.push_str("\\n");
                                                cur_len += 2;
                                                changed = true;
                                            }
                                            continue;
                                        }
                                        prev_cr = false;
                                        if ch == '\\' && is_snippet {
                                            if cur_len + 2 <= max_chars {
                                                buf.push_str("\\\\");
                                                cur_len += 2;
                                                changed = true;
                                            }
                                            continue;
                                        }
                                        if is_name && ch.is_whitespace() {
                                            continue;
                                        }
                                        if !ch.is_control() {
                                            buf.push(ch);
                                            cur_len += 1;
                                            changed = true;
                                        }
                                    }
                                    if changed {
                                        let _ = InvalidateRect(hwnd, None, false);
                                    }
                                }
                            }
                        }
                        return LRESULT(0);
                    }
                    if vk == VK_RETURN.0 {
                        let core_clone = {
                            let state = &mut *state_ptr;
                            let core_clone = Rc::clone(&state.core);
                            let mut core = state.core.borrow_mut();
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                view.commit_launcher_alias(&mut core);
                            }
                            core_clone
                        };
                        invalidate_all_windows(&core_clone);
                        return LRESULT(0);
                    }
                    if vk == VK_ESCAPE.0 {
                        let state = &mut *state_ptr;
                        if let ActivePage::Module { view, .. } = &mut state.active_page {
                            view.launcher_alias_field = None;
                            if view.launcher_alias_editing.is_some() {
                                view.clear_launcher_alias_form();
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                }

                // 2c. Launcher alias quick-filter inline input handling
                let alias_filter_focused = matches!(
                    &(*state_ptr).active_page,
                    ActivePage::Module { view, .. } if view.launcher_alias_filter_focused
                );
                if alias_filter_focused {
                    if vk == VK_BACK.0 {
                        let changed = {
                            let state = &mut *state_ptr;
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                let had_text = !view.launcher_alias_filter.is_empty();
                                let prev_trim_len = view.launcher_alias_filter.trim().len();
                                if ctrl {
                                    view.launcher_alias_filter.clear();
                                } else {
                                    view.launcher_alias_filter.pop();
                                }
                                if had_text {
                                    let query_changed =
                                        view.launcher_alias_filter.trim().len() != prev_trim_len;
                                    if query_changed {
                                        let core = state.core.borrow();
                                        view.rebuild_alias_filter(
                                            &core.draft_cfg.launcher_aliases,
                                            true,
                                        );
                                    }
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        };
                        if changed {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        return LRESULT(0);
                    }
                    if ctrl && vk == 0x56 {
                        if let Some(text) = read_clipboard_text(hwnd) {
                            let changed = {
                                let state = &mut *state_ptr;
                                if let ActivePage::Module { view, .. } = &mut state.active_page {
                                    let prev_trim_len = view.launcher_alias_filter.trim().len();
                                    let mut cur_len = view.launcher_alias_filter.chars().count();
                                    let mut modified = false;
                                    for ch in text.chars() {
                                        if cur_len >= MAX_LAUNCHER_ALIAS_FILTER_CHARS {
                                            break;
                                        }
                                        if matches!(ch, '\r' | '\n' | '\t') {
                                            break;
                                        }
                                        if !ch.is_control() {
                                            view.launcher_alias_filter.push(ch);
                                            cur_len += 1;
                                            modified = true;
                                        }
                                    }
                                    if modified
                                        && view.launcher_alias_filter.trim().len() != prev_trim_len
                                    {
                                        let core = state.core.borrow();
                                        view.rebuild_alias_filter(
                                            &core.draft_cfg.launcher_aliases,
                                            true,
                                        );
                                    }
                                    modified
                                } else {
                                    false
                                }
                            };
                            if changed {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        return LRESULT(0);
                    }
                    if vk == VK_RETURN.0 {
                        let state = &mut *state_ptr;
                        if let ActivePage::Module { view, .. } = &mut state.active_page {
                            view.launcher_alias_filter_focused = false;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if vk == VK_ESCAPE.0 {
                        {
                            let state = &mut *state_ptr;
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                if !view.launcher_alias_filter.is_empty() {
                                    view.launcher_alias_filter.clear();
                                    let core = state.core.borrow();
                                    view.rebuild_alias_filter(
                                        &core.draft_cfg.launcher_aliases,
                                        true,
                                    );
                                }
                                view.launcher_alias_filter_focused = false;
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                }

                // 2d. Running windows quick-filter inline input handling
                let running_filter_focused = matches!(
                    &(*state_ptr).active_page,
                    ActivePage::Module { view, .. } if view.running_filter_focused
                );
                if running_filter_focused {
                    if vk == VK_BACK.0 {
                        let (changed, rebuilt) = {
                            let state = &mut *state_ptr;
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                let had_text = !view.running_filter.is_empty();
                                let prev_trim_len = view.running_filter.trim().len();
                                if ctrl {
                                    view.running_filter.clear();
                                } else {
                                    view.running_filter.pop();
                                }
                                if had_text {
                                    let query_changed =
                                        view.running_filter.trim().len() != prev_trim_len;
                                    if query_changed {
                                        let core = state.core.borrow();
                                        view.rebuild_running_windows(&core, true);
                                    }
                                    (true, query_changed)
                                } else {
                                    (false, false)
                                }
                            } else {
                                (false, false)
                            }
                        };
                        if rebuilt {
                            update_hover_from_cursor(hwnd, &mut *state_ptr);
                        }
                        if changed {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        return LRESULT(0);
                    }
                    if ctrl && vk == 0x56 {
                        if let Some(text) = read_clipboard_text(hwnd) {
                            let (changed, rebuilt) = {
                                let state = &mut *state_ptr;
                                if let ActivePage::Module { view, .. } = &mut state.active_page {
                                    let prev_trim_len = view.running_filter.trim().len();
                                    let mut cur_len = view.running_filter.chars().count();
                                    let mut modified = false;
                                    for ch in text.chars() {
                                        if cur_len >= MAX_RUNNING_EXE_FILTER_CHARS {
                                            break;
                                        }
                                        if matches!(ch, '\r' | '\n' | '\t') {
                                            break;
                                        }
                                        if !ch.is_control() {
                                            view.running_filter.push(ch);
                                            cur_len += 1;
                                            modified = true;
                                        }
                                    }
                                    let query_changed = modified
                                        && view.running_filter.trim().len() != prev_trim_len;
                                    if query_changed {
                                        let core = state.core.borrow();
                                        view.rebuild_running_windows(&core, true);
                                    }
                                    (modified, query_changed)
                                } else {
                                    (false, false)
                                }
                            };
                            if rebuilt {
                                update_hover_from_cursor(hwnd, &mut *state_ptr);
                            }
                            if changed {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        return LRESULT(0);
                    }
                    if vk == VK_RETURN.0 {
                        let state = &mut *state_ptr;
                        if let ActivePage::Module { view, .. } = &mut state.active_page {
                            view.running_filter_focused = false;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if vk == VK_ESCAPE.0 {
                        let rebuilt = {
                            let state = &mut *state_ptr;
                            let mut rebuilt = false;
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                if !view.running_filter.is_empty() {
                                    view.running_filter.clear();
                                    let core = state.core.borrow();
                                    view.rebuild_running_windows(&core, true);
                                    rebuilt = true;
                                }
                                view.running_filter_focused = false;
                            }
                            rebuilt
                        };
                        if rebuilt {
                            update_hover_from_cursor(hwnd, &mut *state_ptr);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                }

                // 3. Global Escape navigation: dropdown -> leave module -> clear search -> close
                if vk == VK_ESCAPE.0 {
                    let close_window = {
                        let state = &mut *state_ptr;
                        let is_capturing = state.core.borrow().capturing.is_some();
                        let closed_dropdown =
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                view.close_dropdowns()
                            } else {
                                false
                            };
                        if closed_dropdown {
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        }
                        if state.active_page.active_module().is_some() {
                            if !is_capturing {
                                let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                                state.leave_module_to_origin();
                                sync_modules_refresh_timer(hwnd, state);
                                let _ = InvalidateRect(hwnd, None, false);
                                return LRESULT(0);
                            }
                            false
                        } else if !state.search_query.is_empty() {
                            state.search_query.clear();
                            state.refresh_search_view();
                            sync_modules_refresh_timer(hwnd, state);
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        } else {
                            !is_capturing
                        }
                    };
                    if close_window {
                        let _ = DestroyWindow(hwnd);
                        return LRESULT(0);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_APP_IPC_EVENT => {
            if !state_ptr.is_null() {
                let mut should_close = false;
                let mut should_focus = false;
                let mut should_open_system = false;
                let mut needs_repaint = false;
                let mut lists_need_sync = false;
                let core_clone = {
                    let state = &mut *state_ptr;
                    let core_clone = Rc::clone(&state.core);
                    let active_mod = state.active_page.active_module();
                    {
                        let mut core = state.core.borrow_mut();
                        let responses = core
                            .ipc_client
                            .as_ref()
                            .map(IpcClient::drain_responses)
                            .unwrap_or_default();

                        for resp in responses {
                            match resp {
                                IpcResponse::RuntimeState { config, modules } => {
                                    if !core.runtime_synced {
                                        core.initial_autostart = config.run_at_startup;
                                        if core.pending_applies.is_empty() {
                                            core.draft_cfg = config.clone();
                                            lists_need_sync = true;
                                            if active_mod == Some(ModuleId::AltTab) {
                                                core.alt_tab_options =
                                                    build_alt_tab_options(&core.draft_cfg);
                                            }
                                            if active_mod == Some(ModuleId::SecondaryTaskbar) {
                                                core.taskbar_monitor_options =
                                                    build_taskbar_monitor_options(&core.draft_cfg);
                                            }
                                        }
                                        core.runtime_synced = true;
                                        needs_repaint = true;
                                    }
                                    if core.pending_applies.is_empty() && core.applied_cfg != config
                                    {
                                        core.draft_cfg.last_update_check_unix = core
                                            .draft_cfg
                                            .last_update_check_unix
                                            .max(config.last_update_check_unix);
                                        if core.applied_cfg.skipped_update_version
                                            != config.skipped_update_version
                                        {
                                            core.draft_cfg.skipped_update_version =
                                                config.skipped_update_version.clone();
                                        }
                                        core.applied_cfg = config;
                                        needs_repaint = true;
                                    }
                                    if core.runtime_modules != modules {
                                        core.runtime_modules = modules;
                                        needs_repaint = true;
                                    }
                                }
                                IpcResponse::ApplyResult { ok, error, modules } => {
                                    needs_repaint = true;
                                    let entry = core.pending_applies.pop_front();
                                    core.runtime_modules = modules;
                                    if ok {
                                        if let Some((applied_cfg, notice)) = entry {
                                            core.initial_autostart = applied_cfg.run_at_startup;
                                            core.applied_cfg = applied_cfg;
                                            if let Some(msg) = notice {
                                                core.set_status(StatusKind::Notice, msg);
                                            } else if core.pending_applies.is_empty() {
                                                core.set_status(StatusKind::Notice, "Сохранено.");
                                            }
                                        } else if core.pending_applies.is_empty() {
                                            core.set_status(StatusKind::Notice, "Сохранено.");
                                        }
                                    } else {
                                        if core.pending_applies.is_empty() {
                                            core.draft_cfg = core.applied_cfg.clone();
                                            lists_need_sync = true;
                                            if active_mod == Some(ModuleId::AltTab) {
                                                core.alt_tab_options =
                                                    build_alt_tab_options(&core.draft_cfg);
                                            }
                                            if active_mod == Some(ModuleId::SecondaryTaskbar) {
                                                core.taskbar_monitor_options =
                                                    build_taskbar_monitor_options(&core.draft_cfg);
                                            }
                                        }
                                        let err_msg = error.unwrap_or_else(|| {
                                            "Не удалось применить настройки.".into()
                                        });
                                        core.set_status(StatusKind::Error, err_msg);
                                    }
                                }
                                IpcResponse::WindowHistoryCleared { cleared_count } => {
                                    needs_repaint = true;
                                    core.runtime_modules.saved_window_entries = 0;
                                    if let Some(client) = core.ipc_client.as_ref() {
                                        if client.is_connected() {
                                            let _ = client.send(IpcRequest::GetRuntimeState);
                                        }
                                    }
                                    let msg = if cleared_count > 0 {
                                        format!("История позиций окон очищена ({}).", cleared_count)
                                    } else {
                                        "История позиций окон уже пуста.".into()
                                    };
                                    core.set_status(StatusKind::Notice, msg);
                                }
                                IpcResponse::ClipboardHistoryCleared { cleared_count } => {
                                    needs_repaint = true;
                                    core.runtime_modules.clipboard_history_count = 0;
                                    core.runtime_modules.clipboard_history_ram_bytes = 0;
                                    if let Some(client) = core.ipc_client.as_ref() {
                                        if client.is_connected() {
                                            let _ = client.send(IpcRequest::GetRuntimeState);
                                        }
                                    }
                                    let msg = if cleared_count > 0 {
                                        format!("История буфера обмена очищена ({}).", cleared_count)
                                    } else {
                                        "История буфера обмена уже пуста.".into()
                                    };
                                    core.set_status(StatusKind::Notice, msg);
                                }
                                IpcResponse::InputCapturedHotkey { modifiers, vk } => {
                                    needs_repaint = true;
                                    apply_captured_hotkey(&mut core, modifiers, vk);
                                }
                                IpcResponse::InputCapturedTrigger { packed } => {
                                    needs_repaint = true;
                                    apply_captured_trigger(&mut core, packed);
                                }
                                IpcResponse::FocusWindow => {
                                    let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                                    should_focus = true;
                                }
                                IpcResponse::ScreenshotsHistoryChanged => {}
                                IpcResponse::LauncherIndexRebuilt { indexed_count } => {
                                    needs_repaint = true;
                                    core.runtime_modules.launcher_indexed_count = indexed_count;
                                    core.runtime_modules.launcher_indexing = true;
                                    if let Some(client) = core.ipc_client.as_ref() {
                                        if client.is_connected() {
                                            let _ = client.send(IpcRequest::GetRuntimeState);
                                        }
                                    }
                                    core.set_status(
                                        StatusKind::Notice,
                                        "Переиндексация быстрого поиска запущена.",
                                    );
                                }
                                IpcResponse::DiagLogs { entries } => {
                                    needs_repaint = true;
                                    core.diag_logs = entries;
                                }
                                IpcResponse::AppProfiles { profiles } => {
                                    needs_repaint = true;
                                    lists_need_sync = true;
                                    core.app_profiles = profiles;
                                    if core.status_kind == StatusKind::Notice
                                        && matches!(
                                            core.status_text.as_str(),
                                            "Сохранение профиля..."
                                                | "Добавление профиля..."
                                                | "Удаление профиля..."
                                        )
                                    {
                                        core.set_status(StatusKind::Notice, "Профили обновлены.");
                                    }
                                }
                                IpcResponse::UpdateStatus(status) => {
                                    if core.update_status != status {
                                        core.update_status = status;
                                        needs_repaint = true;
                                    }
                                }
                                IpcResponse::FocusSystemTab => {
                                    let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                                    should_focus = true;
                                    should_open_system = true;
                                    needs_repaint = true;
                                }
                                IpcResponse::DaemonExiting => {
                                    should_close = true;
                                }
                            }
                        }

                        if !should_close
                            && core
                                .ipc_client
                                .as_ref()
                                .is_some_and(|c| !c.is_connected())
                        {
                            needs_repaint = true;
                            core.ipc_client = None;
                            core.runtime_synced = false;
                            core.runtime_modules = ActiveModulesSnapshot::default();
                            if core.capturing.take().is_some() {
                                core.set_status(
                                    StatusKind::Error,
                                    "Связь с фоновым процессом потеряна. Захват отменён.",
                                );
                            }
                            if !core.pending_applies.is_empty() {
                                let last_notice = core
                                    .pending_applies
                                    .drain(..)
                                    .filter_map(|(_, notice)| notice)
                                    .last();
                                if core.save_config_standalone() {
                                    let msg = last_notice.unwrap_or_else(|| "Сохранено.".into());
                                    core.set_status(StatusKind::Notice, msg);
                                }
                            }
                        }
                    }

                    if !should_close {
                        if should_open_system {
                            state.enter_system();
                        }
                        if lists_need_sync {
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                let core = state.core.borrow();
                                view.sync_lists(&core);
                            }
                        }
                        if let ActivePage::Search(p) = &mut state.active_page {
                            let core = state.core.borrow();
                            p.matched = filter_modules_by_query(&core.draft_cfg, &state.search_query);
                        }
                        state.clamp_scroll();
                        sync_modules_refresh_timer(hwnd, state);
                    }
                    core_clone
                };

                if should_close {
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                if should_focus {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                }
                if needs_repaint {
                    invalidate_all_windows(&core_clone);
                }
            }
            LRESULT(0)
        }
        WM_APP_OPEN_SYSTEM_TAB => {
            if !state_ptr.is_null() {
                let core_clone = {
                    let state = &mut *state_ptr;
                    let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                    state.enter_system();
                    sync_modules_refresh_timer(hwnd, state);
                    Rc::clone(&state.core)
                };
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
                invalidate_all_windows(&core_clone);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if !state_ptr.is_null() {
                if wparam.0 == TOOLTIP_TIMER_ID {
                    let state = &mut *state_ptr;
                    let dropdown_open = matches!(
                        &state.active_page,
                        ActivePage::Module { view, .. } if view.has_open_dropdown()
                    );
                    if dropdown_open
                        || state.dragging_scrollbar
                        || state.dragging_inner_scrollbar.is_some()
                    {
                        let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                        state.pending_tooltip = None;
                        if state.tooltip_text.take().is_some() {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    } else if state.tooltip_text.is_some() {
                        if !cursor_inside_client_rect(hwnd, state.tooltip_anchor) {
                            let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                            state.pending_tooltip = None;
                            state.tooltip_text = None;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    } else if let Some((text, anchor)) = state.pending_tooltip {
                        if cursor_inside_client_rect(hwnd, anchor) {
                            state.tooltip_text = Some(text);
                            state.tooltip_anchor = anchor;
                            let _ = SetTimer(hwnd, TOOLTIP_TIMER_ID, TOOLTIP_WATCH_MS, None);
                            let _ = InvalidateRect(hwnd, None, false);
                        } else {
                            let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                            state.pending_tooltip = None;
                        }
                    } else {
                        let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                    }
                    return LRESULT(0);
                }

                if wparam.0 == STATUS_CLEAR_TIMER_ID {
                    let _ = KillTimer(hwnd, STATUS_CLEAR_TIMER_ID);
                    let core_clone = {
                        let state = &*state_ptr;
                        let mut core = state.core.borrow_mut();
                        if core.status_kind == StatusKind::Notice
                            && core.pending_applies.is_empty()
                            && core.capturing.is_none()
                        {
                            core.clear_status();
                        }
                        Rc::clone(&state.core)
                    };
                    invalidate_all_windows(&core_clone);
                    return LRESULT(0);
                }

                if wparam.0 == MODULES_REFRESH_TIMER_ID {
                    let state = &*state_ptr;
                    if !state.active_page.is_system() {
                        sync_modules_refresh_timer(hwnd, state);
                        return LRESULT(0);
                    }
                    let need_refresh = {
                        let core = state.core.borrow();
                        core.pending_applies.is_empty()
                    };
                    if need_refresh {
                        let sent = {
                            let core = state.core.borrow();
                            core.ipc_client.as_ref().is_some_and(|client| {
                                client.is_connected() && client.send(IpcRequest::GetRuntimeState)
                            })
                        };
                        if !sent {
                            sync_modules_refresh_timer(hwnd, state);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, MODULES_REFRESH_TIMER_ID);
            let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
            let _ = KillTimer(hwnd, STATUS_CLEAR_TIMER_ID);
            clear_window_app_user_model_id(hwnd);
            if !state_ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let state = Box::from_raw(state_ptr);
                state.core.borrow_mut().main_hwnd = HWND::default();
                drop(state);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Manages the 1.5s live process metrics polling timer strictly on demand:
/// active ONLY while viewing the `Система` section AND connected to the daemon;
/// immediately destroyed via `KillTimer` upon leaving `Система` or disconnecting.
unsafe fn sync_modules_refresh_timer(hwnd: HWND, state: &SettingsDialogState) {
    let mut core = state.core.borrow_mut();
    let want_timer = state.active_page.is_system()
        && core
            .ipc_client
            .as_ref()
            .is_some_and(IpcClient::is_connected);
    if want_timer && !core.modules_timer_active {
        if SetTimer(
            hwnd,
            MODULES_REFRESH_TIMER_ID,
            MODULES_REFRESH_INTERVAL_MS,
            None,
        ) != 0
        {
            core.modules_timer_active = true;
        }
    } else if !want_timer && core.modules_timer_active {
        let _ = KillTimer(hwnd, MODULES_REFRESH_TIMER_ID);
        core.modules_timer_active = false;
    }
}

/// Executes a confirmed click on any `ShellHitTarget`, strictly dropping all `RefCell` borrows
/// before invoking modal dialogs, shell launches, clipboard ops, or re-entrant Win32 calls.
unsafe fn dispatch_shell_click(
    hwnd: HWND,
    core_clone: &Rc<RefCell<SharedSettingsCore>>,
    target: ShellHitTarget,
) {
    let get_state = || -> Option<&mut SettingsDialogState> {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsDialogState;
        if ptr.is_null() {
            None
        } else {
            Some(&mut *ptr)
        }
    };

    match target {
        ShellHitTarget::SearchBox | ShellHitTarget::Scrollbar => {}
        ShellHitTarget::SearchClear | ShellHitTarget::HeaderClearSearch => {
            let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
            if let Some(state) = get_state() {
                state.search_query.clear();
                state.refresh_search_view();
                if target == ShellHitTarget::HeaderClearSearch {
                    state.search_focused = false;
                }
                sync_modules_refresh_timer(hwnd, state);
            }
        }
        ShellHitTarget::NavCategory(cat) => {
            let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
            if let Some(state) = get_state() {
                state.select_category(cat, true);
                sync_modules_refresh_timer(hwnd, state);
            }
        }
        ShellHitTarget::NavSystem => {
            let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
            if let Some(state) = get_state() {
                state.enter_system();
                sync_modules_refresh_timer(hwnd, state);
            }
        }
        ShellHitTarget::FilterAll => {
            if let Some(state) = get_state() {
                if let ActivePage::Category(p) = &mut state.active_page {
                    if p.only_active {
                        p.only_active = false;
                        p.scroll_y = 0;
                    }
                }
            }
        }
        ShellHitTarget::FilterActive => {
            if let Some(state) = get_state() {
                if let ActivePage::Category(p) = &mut state.active_page {
                    if !p.only_active {
                        p.only_active = true;
                        p.scroll_y = 0;
                    }
                }
            }
        }
        ShellHitTarget::OpenModuleSettings(module) => {
            let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
            if let Some(state) = get_state() {
                state.enter_module(module);
                sync_modules_refresh_timer(hwnd, state);
            }
        }
        ShellHitTarget::ToggleModule(module) => {
            {
                let mut core = core_clone.borrow_mut();
                core.cancel_capture();
                core.toggle_module(module);
                core.apply_config_immediately("Применение...", None);
            }
            if let Some(state) = get_state() {
                state.clamp_scroll();
            }
        }
        ShellHitTarget::ToggleAutostart => {
            let mut core = core_clone.borrow_mut();
            core.cancel_capture();
            core.draft_cfg.run_at_startup = !core.draft_cfg.run_at_startup;
            core.apply_config_immediately("Обновление автозапуска...", None);
        }
        ShellHitTarget::ToggleAutoUpdates => {
            let mut core = core_clone.borrow_mut();
            core.cancel_capture();
            core.draft_cfg.auto_check_updates = !core.draft_cfg.auto_check_updates;
            core.apply_config_immediately("Сохранение параметров обновлений...", None);
        }
        ShellHitTarget::CheckUpdates => {
            let mut core = core_clone.borrow_mut();
            core.cancel_capture();
            if matches!(
                core.update_status.phase,
                UpdatePhase::Checking
                    | UpdatePhase::Downloading
                    | UpdatePhase::Verifying
                    | UpdatePhase::ReadyToApply
            ) {
                return;
            }
            let sent = core
                .ipc_client
                .as_ref()
                .is_some_and(|c| c.is_connected() && c.send(IpcRequest::CheckForUpdates));
            if sent {
                core.update_status.phase = UpdatePhase::Checking;
                core.update_status.error.clear();
            } else {
                core.set_status(
                    StatusKind::Notice,
                    "Для проверки обновлений запустите фоновый процесс Easilith.",
                );
            }
        }
        ShellHitTarget::InstallUpdate => {
            let mut core = core_clone.borrow_mut();
            core.cancel_capture();
            if core.update_status.phase != UpdatePhase::Available {
                return;
            }
            let sent = core
                .ipc_client
                .as_ref()
                .is_some_and(|c| c.is_connected() && c.send(IpcRequest::InstallUpdate));
            if sent {
                core.update_status.phase = UpdatePhase::Downloading;
                core.update_status.downloaded_bytes = 0;
                core.update_status.error.clear();
            } else {
                core.set_status(
                    StatusKind::Notice,
                    "Для установки обновления запустите фоновый процесс Easilith.",
                );
            }
        }
        ShellHitTarget::SkipUpdate => {
            let mut core = core_clone.borrow_mut();
            core.cancel_capture();
            let ver = core
                .update_status
                .available_version
                .trim()
                .trim_start_matches(['v', 'V'])
                .to_string();
            if ver.is_empty() {
                return;
            }
            core.draft_cfg.skipped_update_version = ver.clone();
            core.update_status.phase = UpdatePhase::UpToDate;
            core.update_status.available_version.clear();
            core.update_status.error.clear();
            let sent = core
                .ipc_client
                .as_ref()
                .is_some_and(|c| c.is_connected() && c.send(IpcRequest::SkipUpdateVersion(ver)));
            if sent {
                core.set_status(StatusKind::Notice, "Версия пропущена.");
            } else {
                core.apply_config_immediately(
                    "Пропуск версии...",
                    Some("Версия пропущена.".into()),
                );
            }
        }
        ShellHitTarget::OpenReleaseNotes => {
            let raw_url = {
                let mut core = core_clone.borrow_mut();
                core.cancel_capture();
                core.update_status.release_url.clone()
            };
            let url = if crate::updater::parse_allowed_https_url(&raw_url).is_ok() {
                raw_url
            } else {
                crate::updater::GITHUB_RELEASES_URL.to_string()
            };
            if !open_external_uri(&url) {
                let copied = copy_text_to_clipboard(hwnd, &url);
                let mut core = core_clone.borrow_mut();
                if copied {
                    core.set_status(StatusKind::Notice, "Ссылка на релиз скопирована.");
                } else {
                    core.set_status(StatusKind::Error, "Не удалось открыть страницу релиза.");
                }
            }
        }
        ShellHitTarget::ToggleAutoShortcuts => {
            let enabled = {
                let mut core = core_clone.borrow_mut();
                core.cancel_capture();
                core.draft_cfg.auto_create_start_menu_shortcuts =
                    !core.draft_cfg.auto_create_start_menu_shortcuts;
                let enabled = core.draft_cfg.auto_create_start_menu_shortcuts;
                let pending = if enabled {
                    "Включение автосоздания ярлыков..."
                } else {
                    "Отключение автосоздания ярлыков..."
                };
                core.apply_config_immediately(pending, None);
                enabled
            };
            if enabled {
                let sync_res = sync_start_menu_shortcuts();
                let mut core = core_clone.borrow_mut();
                core.refresh_shortcut_statuses();
                match sync_res {
                    Ok(true) => {
                        if let Some(client) = core.ipc_client.as_ref() {
                            if client.is_connected() {
                                let _ = client.send(IpcRequest::RebuildLauncherIndex);
                            }
                        }
                        core.set_status(
                            StatusKind::Notice,
                            "Ярлыки в меню «Пуск» созданы и обновлены.",
                        );
                    }
                    Ok(false) => {}
                    Err(err) => {
                        core.set_status(StatusKind::Error, format!("Ошибка ярлыков: {}", err));
                    }
                }
            }
        }
        ShellHitTarget::ToggleShortcut(sc_target, location) => {
            toggle_windows_shortcut(core_clone, sc_target, location);
        }
        ShellHitTarget::ExportConfig => {
            let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
            if let Some(state) = get_state() {
                state.hovered = None;
                state.pending_tooltip = None;
                state.tooltip_text = None;
            }
            let cfg_snapshot = {
                let mut core = core_clone.borrow_mut();
                core.cancel_capture();
                core.draft_cfg.clone()
            };
            let _ = InvalidateRect(hwnd, None, false);
            if let Some(path) = tabs::system::pick_toml_save_dialog(hwnd) {
                let res = cfg_snapshot.export_to_path(&path);
                let mut core = core_clone.borrow_mut();
                match res {
                    Ok(()) => {
                        core.set_status(
                            StatusKind::Notice,
                            format!("Конфигурация экспортирована: {}", path.display()),
                        );
                    }
                    Err(err) => {
                        core.set_status(
                            StatusKind::Error,
                            format!("Ошибка экспорта config.toml: {}", err),
                        );
                    }
                }
            }
        }
        ShellHitTarget::ImportConfig => {
            let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
            if let Some(state) = get_state() {
                state.hovered = None;
                state.pending_tooltip = None;
                state.tooltip_text = None;
            }
            {
                let mut core = core_clone.borrow_mut();
                core.cancel_capture();
            }
            let _ = InvalidateRect(hwnd, None, false);
            if let Some(path) = tabs::system::pick_toml_open_dialog(hwnd) {
                let imported = crate::config::AppConfig::import_from_path(&path);
                let mut core = core_clone.borrow_mut();
                match imported {
                    Ok((new_cfg, warnings)) => {
                        core.draft_cfg = new_cfg;
                        core.refresh_hotkey_audit();
                        let notice = if warnings.is_empty() {
                            format!("Конфигурация импортирована: {}", path.display())
                        } else {
                            format!(
                                "Импортировано с замечаниями по хоткеям ({}).",
                                warnings.len()
                            )
                        };
                        core.apply_config_immediately("Импорт config.toml...", Some(notice));
                    }
                    Err(err) => {
                        core.set_status(StatusKind::Error, format!("Ошибка импорта: {}", err));
                    }
                }
            }
        }
        ShellHitTarget::ResetAllSettings => {
            // Never hold a RefCell borrow across a modal Win32 dialog.
            let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
            if let Some(state) = get_state() {
                state.hovered = None;
                state.pending_tooltip = None;
                state.tooltip_text = None;
            }
            {
                let mut core = core_clone.borrow_mut();
                core.cancel_capture();
            }
            let _ = InvalidateRect(hwnd, None, false);
            let confirmed = confirm_destructive(
                hwnd,
                "Сбросить все настройки",
                "Все параметры модулей, горячие клавиши и списки исключений вернутся к значениям по умолчанию.\n\nСохранённые скриншоты на диске затронуты не будут.",
                "Сбросить всё",
            );
            if confirmed {
                let mut core = core_clone.borrow_mut();
                core.reset_all_to_default();
                core.refresh_hotkey_audit();
                core.apply_config_immediately(
                    "Сброс всех настроек...",
                    Some("Все настройки сброшены к значениям по умолчанию.".into()),
                );
            }
        }
        ShellHitTarget::RefreshDiagLogs => {
            let mut core = core_clone.borrow_mut();
            core.cancel_capture();
            core.refresh_hotkey_audit();
            if let Some(client) = core.ipc_client.as_ref() {
                if client.is_connected() {
                    let _ = client.send(IpcRequest::GetRuntimeState);
                    let _ = client.send(IpcRequest::GetDiagLogs);
                    core.set_status(StatusKind::Notice, "Журнал и проверка хоткеев обновлены.");
                } else {
                    core.set_status(
                        StatusKind::Notice,
                        "Демон не подключён: показаны только локальные записи.",
                    );
                }
            } else {
                core.set_status(
                    StatusKind::Notice,
                    "Демон не подключён: показаны только локальные записи.",
                );
            }
        }
        ShellHitTarget::CopyDiagLogs => {
            let text = {
                let core = core_clone.borrow();
                let entries = core.merged_diag_logs();
                if entries.is_empty() {
                    None
                } else {
                    let mut out = String::new();
                    for e in entries {
                        let line = format!(
                            "[{}][pid:{}][{}][{}] {}\n",
                            e.unix_secs,
                            e.pid,
                            e.level,
                            e.component,
                            e.message.replace(['\r', '\n'], " "),
                        );
                        out.push_str(&line);
                    }
                    Some(out)
                }
            };
            match text {
                Some(payload) => {
                    let copied = copy_text_to_clipboard(hwnd, &payload);
                    let mut core = core_clone.borrow_mut();
                    if copied {
                        core.set_status(
                            StatusKind::Notice,
                            "Журнал диагностики скопирован в буфер обмена.",
                        );
                    } else {
                        core.set_status(
                            StatusKind::Error,
                            "Не удалось скопировать журнал в буфер обмена.",
                        );
                    }
                }
                None => {
                    let mut core = core_clone.borrow_mut();
                    core.set_status(StatusKind::Notice, "Журнал диагностики пуст.");
                }
            }
        }
        ShellHitTarget::ClearDiagLogs => {
            crate::diag_log::clear_entries();
            let mut core = core_clone.borrow_mut();
            core.diag_logs.clear();
            if let Some(client) = core.ipc_client.as_ref() {
                if client.is_connected() {
                    let _ = client.send(IpcRequest::ClearDiagLogs);
                }
            }
            core.set_status(StatusKind::Notice, "Журнал диагностики в памяти очищен.");
        }
        ShellHitTarget::OpenAuthorGithub => {
            {
                let mut core = core_clone.borrow_mut();
                core.cancel_capture();
            }
            if !open_external_uri(AUTHOR_GITHUB_URL) {
                let copied = copy_text_to_clipboard(hwnd, AUTHOR_GITHUB_URL);
                let mut core = core_clone.borrow_mut();
                if copied {
                    core.set_status(StatusKind::Notice, "Ссылка GitHub скопирована.");
                } else {
                    core.set_status(StatusKind::Error, "Не удалось открыть ссылку GitHub.");
                }
            }
        }
        ShellHitTarget::OpenAuthorEmail => {
            {
                let mut core = core_clone.borrow_mut();
                core.cancel_capture();
            }
            if !open_external_uri(AUTHOR_EMAIL_MAILTO) {
                let copied = copy_text_to_clipboard(hwnd, AUTHOR_EMAIL);
                let mut core = core_clone.borrow_mut();
                if copied {
                    core.set_status(StatusKind::Notice, "Адрес почты скопирован.");
                } else {
                    core.set_status(StatusKind::Error, "Не удалось открыть почтовый клиент.");
                }
            }
        }
        ShellHitTarget::Module(mod_target) => match mod_target {
            ModuleHitTarget::BreadcrumbParent => {
                let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                if let Some(state) = get_state() {
                    if let Some(module) = state.active_page.active_module() {
                        state.select_category(module.category(), false);
                        sync_modules_refresh_timer(hwnd, state);
                    }
                }
            }
            ModuleHitTarget::BrowseScreenshotsDir => {
                // Never hold a RefCell borrow across a modal Win32 dialog.
                {
                    let mut core = core_clone.borrow_mut();
                    core.cancel_capture();
                }
                if let Some(picked_dir) = crate::screenshots::pick_screenshots_folder_dialog(hwnd) {
                    let mut core = core_clone.borrow_mut();
                    core.draft_cfg.screenshots_dir = picked_dir;
                    core.apply_config_immediately("Сохранение папки скриншотов...", None);
                }
            }
            ModuleHitTarget::AddLauncherFolder => {
                // Never hold a RefCell borrow across a modal Win32 dialog.
                {
                    let mut core = core_clone.borrow_mut();
                    core.cancel_capture();
                }
                let picked_dirs = crate::screenshots::pick_multiple_folders_dialog(hwnd);
                if !picked_dirs.is_empty() {
                    let added_new_len = {
                        let mut core = core_clone.borrow_mut();
                        let mut added_count = 0usize;
                        let mut dup_count = 0usize;
                        let mut limit_hit = false;

                        for dir in picked_dirs {
                            let dir_lower = dir.to_lowercase();
                            if core
                                .draft_cfg
                                .launcher_folders
                                .iter()
                                .any(|f| f.to_lowercase() == dir_lower)
                            {
                                dup_count += 1;
                                continue;
                            }
                            if core.draft_cfg.launcher_folders.len() >= MAX_LAUNCHER_FOLDERS {
                                limit_hit = true;
                                break;
                            }
                            core.draft_cfg.launcher_folders.push(dir);
                            added_count += 1;
                        }

                        if added_count > 0 {
                            let msg = if limit_hit {
                                "Добавлено с учётом лимита (макс. 32), сохранение..."
                            } else {
                                "Сохранение списка индексации..."
                            };
                            core.apply_config_immediately(msg, None);
                            Some(core.draft_cfg.launcher_folders.len())
                        } else {
                            if limit_hit {
                                core.set_status(
                                    StatusKind::Notice,
                                    "Достигнут лимит: максимум 32 пути для индексации.",
                                );
                            } else if dup_count == 1 {
                                core.set_status(
                                    StatusKind::Notice,
                                    "Этот путь уже есть в списке индексации.",
                                );
                            } else if dup_count > 1 {
                                core.set_status(
                                    StatusKind::Notice,
                                    "Выбранные папки или диски уже есть в списке.",
                                );
                            }
                            None
                        }
                    };
                    if let Some(new_len) = added_new_len {
                        if let Some(state) = get_state() {
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                view.list_launcher_folders.recalculate(new_len);
                                view.list_launcher_folders.scroll_to_end();
                            }
                        }
                    }
                }
            }
            ModuleHitTarget::AddLauncherExcludedFolder => {
                // Never hold a RefCell borrow across a modal Win32 dialog.
                {
                    let mut core = core_clone.borrow_mut();
                    core.cancel_capture();
                }
                let picked_dirs = crate::screenshots::pick_multiple_folders_dialog(hwnd);
                if !picked_dirs.is_empty() {
                    let added_new_len = {
                        let mut core = core_clone.borrow_mut();
                        let mut added_count = 0usize;
                        let mut dup_count = 0usize;
                        let mut limit_hit = false;

                        for dir in picked_dirs {
                            let dir_lower = dir.to_lowercase();
                            if core
                                .draft_cfg
                                .launcher_excluded_folders
                                .iter()
                                .any(|f| f.to_lowercase() == dir_lower)
                            {
                                dup_count += 1;
                                continue;
                            }
                            if core.draft_cfg.launcher_excluded_folders.len() >= MAX_LAUNCHER_FOLDERS
                            {
                                limit_hit = true;
                                break;
                            }
                            core.draft_cfg.launcher_excluded_folders.push(dir);
                            added_count += 1;
                        }

                        if added_count > 0 {
                            let msg = if limit_hit {
                                "Добавлено с учётом лимита (макс. 32), сохранение..."
                            } else {
                                "Сохранение исключённых папок..."
                            };
                            core.apply_config_immediately(msg, None);
                            Some(core.draft_cfg.launcher_excluded_folders.len())
                        } else {
                            if limit_hit {
                                core.set_status(
                                    StatusKind::Notice,
                                    "Достигнут лимит: максимум 32 исключённые папки.",
                                );
                            } else if dup_count == 1 {
                                core.set_status(
                                    StatusKind::Notice,
                                    "Эта папка уже есть в списке исключений.",
                                );
                            } else if dup_count > 1 {
                                core.set_status(
                                    StatusKind::Notice,
                                    "Выбранные папки уже есть в списке исключений.",
                                );
                            }
                            None
                        }
                    };
                    if let Some(new_len) = added_new_len {
                        if let Some(state) = get_state() {
                            if let ActivePage::Module { view, .. } = &mut state.active_page {
                                view.list_launcher_excluded_folders.recalculate(new_len);
                                view.list_launcher_excluded_folders.scroll_to_end();
                            }
                        }
                    }
                }
            }
            ModuleHitTarget::RebuildLauncherIndex => {
                let mut core = core_clone.borrow_mut();
                core.cancel_capture();
                let sent = core.ipc_client.as_ref().is_some_and(|c| {
                    c.is_connected() && c.send(IpcRequest::RebuildLauncherIndex)
                });
                if sent {
                    core.runtime_modules.launcher_indexing = true;
                    core.set_status(StatusKind::Notice, "Переиндексация быстрого поиска…");
                } else {
                    core.set_status(
                        StatusKind::Notice,
                        "Для переиндексации запустите фоновый процесс Easilith.",
                    );
                }
            }
            ModuleHitTarget::ClearClipboardHistory => {
                let mut core = core_clone.borrow_mut();
                core.cancel_capture();
                let sent = core.ipc_client.as_ref().is_some_and(|c| {
                    c.is_connected() && c.send(IpcRequest::ClearClipboardHistory)
                });
                if sent {
                    core.set_status(StatusKind::Notice, "Очистка истории буфера обмена...");
                } else {
                    core.set_status(
                        StatusKind::Notice,
                        "Для очистки истории буфера запустите фоновый процесс Easilith.",
                    );
                }
            }
            ModuleHitTarget::ClearWindowHistory => {
                // Never hold a RefCell borrow across a modal Win32 dialog.
                let (is_synced, saved_count) = {
                    let mut core = core_clone.borrow_mut();
                    core.cancel_capture();
                    (
                        core.runtime_synced,
                        core.runtime_modules.saved_window_entries,
                    )
                };
                if is_synced && saved_count == 0 {
                    let mut core = core_clone.borrow_mut();
                    core.set_status(StatusKind::Notice, "История позиций окон уже пуста.");
                } else {
                    let msg = if is_synced && saved_count > 0 {
                        format!(
                            "Удалить все сохранённые позиции окон ({})?\nЭто действие нельзя отменить.",
                            saved_count
                        )
                    } else {
                        "Удалить всю сохранённую историю позиций окон?\nЭто действие нельзя отменить."
                            .into()
                    };
                    let _ = KillTimer(hwnd, TOOLTIP_TIMER_ID);
                    if let Some(state) = get_state() {
                        state.hovered = None;
                        state.pending_tooltip = None;
                        state.tooltip_text = None;
                        sync_module_view_interaction(state);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    if confirm_destructive(hwnd, "Очистить историю окон", &msg, "Очистить") {
                        let mut core = core_clone.borrow_mut();
                        let sent = core.ipc_client.as_ref().is_some_and(|c| {
                            c.is_connected() && c.send(IpcRequest::ClearWindowMemory)
                        });
                        if sent {
                            core.set_status(
                                StatusKind::Notice,
                                "Очистка истории позиций окон...",
                            );
                        } else {
                            let cleared = clear_saved_history_and_count();
                            core.runtime_modules.saved_window_entries = 0;
                            let notice = if cleared > 0 {
                                format!("История позиций окон очищена ({}).", cleared)
                            } else {
                                "История позиций окон уже пуста.".into()
                            };
                            core.set_status(StatusKind::Notice, notice);
                        }
                    }
                }
            }
            ModuleHitTarget::OpenScreenshotHistory => {
                {
                    let mut core = core_clone.borrow_mut();
                    core.cancel_capture();
                }
                crate::screenshots::open_or_spawn_history();
            }
            ModuleHitTarget::ToggleWindowsImageAssoc => {
                let current_status = {
                    let mut core = core_clone.borrow_mut();
                    core.cancel_capture();
                    core.image_viewer_assoc()
                };
                let result = if current_status == crate::image_viewer::AssociationStatus::Registered
                {
                    crate::image_viewer::unregister_windows_image_associations()
                        .map(|()| "Регистрация в Windows удалена.")
                } else {
                    crate::image_viewer::register_windows_image_associations().map(|()| {
                        "Зарегистрировано. Выберите Easilith в «Приложениях по умолчанию»."
                    })
                };
                let mut core = core_clone.borrow_mut();
                core.refresh_image_viewer_assoc_status();
                match result {
                    Ok(msg) => core.set_status(StatusKind::Notice, msg),
                    Err(err) => {
                        core.set_status(StatusKind::Error, format!("Ошибка реестра: {}", err))
                    }
                }
            }
            ModuleHitTarget::OpenWindowsDefaultApps => {
                {
                    let mut core = core_clone.borrow_mut();
                    core.cancel_capture();
                }
                let opened = crate::image_viewer::open_windows_default_apps_settings();
                let mut core = core_clone.borrow_mut();
                if opened {
                    core.set_status(
                        StatusKind::Notice,
                        "Открыты «Приложения по умолчанию» Windows.",
                    );
                } else {
                    core.set_status(
                        StatusKind::Error,
                        "Не удалось открыть параметры Windows.",
                    );
                }
            }
            ModuleHitTarget::OpenImageFileInViewer => {
                // Never hold a RefCell borrow across a modal Win32 dialog.
                {
                    let mut core = core_clone.borrow_mut();
                    core.cancel_capture();
                }
                if let Some(picked_path) = crate::image_viewer::pick_image_file_dialog(hwnd) {
                    crate::image_viewer::spawn_viewer_for_file(picked_path);
                }
            }
            ModuleHitTarget::ToggleViewerShortcut(location) => {
                toggle_windows_shortcut(core_clone, ShortcutTarget::ImageViewer, location);
            }
            ModuleHitTarget::ToggleEditorShortcut(location) => {
                toggle_windows_shortcut(core_clone, ShortcutTarget::ImageEditor, location);
            }
            ModuleHitTarget::OpenStandaloneImageEditor => {
                enum LaunchAction {
                    Disabled,
                    IpcSent,
                    LocalSpawn(AppConfig),
                }
                let action = {
                    let mut core = core_clone.borrow_mut();
                    core.cancel_capture();
                    if !core.draft_cfg.enable_image_editor_module {
                        core.set_status(
                            StatusKind::Notice,
                            "Сначала включите модуль «Редактор изображений».",
                        );
                        LaunchAction::Disabled
                    } else {
                        let sent = core.ipc_client.as_ref().is_some_and(|c| {
                            c.is_connected() && c.send(IpcRequest::OpenImageEditor(None))
                        });
                        if sent {
                            LaunchAction::IpcSent
                        } else {
                            LaunchAction::LocalSpawn(core.draft_cfg.clone())
                        }
                    }
                };
                if let LaunchAction::LocalSpawn(cfg) = action {
                    crate::screenshots::spawn_editor_standalone(&cfg);
                }
            }
            ModuleHitTarget::LaunchProcessKillerPicker => {
                let spawn_cfg = {
                    let mut core = core_clone.borrow_mut();
                    core.cancel_capture();
                    if !core.draft_cfg.enable_process_killer_module {
                        core.set_status(
                            StatusKind::Notice,
                            "Сначала включите модуль «Завершение процессов».",
                        );
                        None
                    } else {
                        Some(core.draft_cfg.clone())
                    }
                };
                if let Some(cfg) = spawn_cfg {
                    crate::process_killer::spawn_click_picker(&cfg);
                }
            }
            ModuleHitTarget::InnerListScrollbar(_) => {}
            t if t.is_passive_hover() => {}
            _ => {
                if let Some(state) = get_state() {
                    if let ActivePage::Module { view, .. } = &mut state.active_page {
                        let mut core = state.core.borrow_mut();
                        view.handle_click(&mut core, mod_target);
                    }
                }
            }
        },
    }
}

fn apply_captured_hotkey(core: &mut SharedSettingsCore, modifiers: u8, vk: u16) {
    let Some(target) = core.capturing.take() else {
        return;
    };

    if modifiers == 0 && vk == VK_ESCAPE.0 {
        core.clear_status();
        return;
    }

    match target {
        CaptureTarget::Hotkey(idx) => {
            let action = CommandAction::ALL[idx];
            let binding = HotkeyBinding { modifiers, vk };
            if !binding.is_allowed_global() {
                core.set_status(
                    StatusKind::Notice,
                    "Для обычных клавиш нужен модификатор (Ctrl, Alt, Shift, Win), F1–F24 или PrintScreen.",
                );
            } else {
                let displaced = core.draft_cfg.set_hotkey_for_action(action, binding);
                let mut notice_parts: Vec<String> = Vec::new();
                if let Some(other_action) = displaced {
                    notice_parts.push(format!(
                        "Назначено {} для «{}» (снято с «{}»).",
                        binding.format_display(),
                        action.display_name(),
                        other_action.display_name()
                    ));
                }
                if core.draft_cfg.enable_hotkey_chords
                    && core.draft_cfg.parsed_chord_prefix() == Some(binding)
                {
                    notice_parts.push(format!(
                        "Совпадает с префиксом аккордов {} (прямой хоткей имеет приоритет).",
                        binding.format_display()
                    ));
                }
                let notice = (!notice_parts.is_empty()).then(|| notice_parts.join(" "));
                core.apply_config_immediately("Сохранение...", notice);
            }
        }
        CaptureTarget::ChordPrefix => {
            let binding = HotkeyBinding { modifiers, vk };
            if !binding.is_allowed_global() {
                core.set_status(
                    StatusKind::Notice,
                    "Для префикса нужен модификатор (Ctrl, Alt, Shift, Win), F1–F24 или PrintScreen.",
                );
            } else {
                let displaced = core.draft_cfg.set_chord_prefix(binding);
                let shadowed_chord = core
                    .draft_cfg
                    .chord_bindings
                    .iter()
                    .find(|(spec, _)| HotkeyBinding::parse_chord_key(spec) == Some(binding))
                    .map(|(_, &act)| act);
                let mut notice_parts: Vec<String> = Vec::new();
                if let Some(other_action) = displaced {
                    notice_parts.push(format!(
                        "Префикс {} назначен (снято с «{}»).",
                        binding.format_display(),
                        other_action.display_name()
                    ));
                }
                if let Some(chord_act) = shadowed_chord {
                    notice_parts.push(format!(
                        "Клавиша аккорда для «{}» совпадает с префиксом и не сработает (повтор префикса отменяет аккорд).",
                        chord_act.display_name()
                    ));
                }
                let notice = (!notice_parts.is_empty()).then(|| notice_parts.join(" "));
                core.apply_config_immediately("Сохранение...", notice);
            }
        }
        CaptureTarget::ChordKey(idx) => {
            let action = CommandAction::ALL[idx];
            if modifiers == 0 && (vk == VK_DELETE.0 || vk == VK_BACK.0) {
                core.draft_cfg.clear_chord_key_for_action(action);
                core.apply_config_immediately(
                    "Сохранение...",
                    Some(format!("Клавиша аккорда для «{}» снята.", action.display_name())),
                );
                return;
            }
            let binding = HotkeyBinding { modifiers, vk };
            if !binding.is_allowed_chord_key() {
                core.clear_status();
            } else if core.draft_cfg.parsed_chord_prefix() == Some(binding) {
                core.set_status(
                    StatusKind::Notice,
                    "Клавиша аккорда не может совпадать с входным префиксом.",
                );
            } else {
                let displaced = core.draft_cfg.set_chord_key_for_action(action, binding);
                let notice = displaced.map(|other_action| {
                    format!(
                        "Назначено {} для «{}» (снято с «{}»).",
                        binding.format_display(),
                        action.display_name(),
                        other_action.display_name()
                    )
                });
                core.apply_config_immediately("Сохранение...", notice);
            }
        }
        CaptureTarget::Transfer | CaptureTarget::OpacityUp | CaptureTarget::OpacityDown => {
            core.clear_status();
        }
    }
}

fn apply_captured_trigger(core: &mut SharedSettingsCore, packed: u32) {
    if let Some(target) = core.capturing.take() {
        if packed != 0 {
            if let Some(trigger) = TitlebarTrigger::unpack(packed) {
                let canonical = trigger.format_canonical();
                let changed = match target {
                    CaptureTarget::Transfer => {
                        core.draft_cfg.transfer_trigger = canonical;
                        true
                    }
                    CaptureTarget::OpacityUp => {
                        core.draft_cfg.opacity_up_trigger = canonical;
                        true
                    }
                    CaptureTarget::OpacityDown => {
                        core.draft_cfg.opacity_down_trigger = canonical;
                        true
                    }
                    CaptureTarget::Hotkey(_)
                    | CaptureTarget::ChordPrefix
                    | CaptureTarget::ChordKey(_) => false,
                };
                if changed {
                    core.apply_config_immediately("Сохранение...", None);
                    return;
                }
            }
        }
        core.clear_status();
    }
}

fn toggle_windows_shortcut(
    core_clone: &Rc<RefCell<SharedSettingsCore>>,
    target: ShortcutTarget,
    location: ShortcutLocation,
) {
    {
        let mut core = core_clone.borrow_mut();
        core.cancel_capture();
    }
    let prev_status = query_shortcut_status(target, location);
    let result = if prev_status == ShortcutStatus::Installed {
        remove_shortcut(target, location).map(|()| {
            format!(
                "Ярлык «{}» удалён ({}).",
                target.display_name(),
                location.display_name()
            )
        })
    } else {
        create_or_update_shortcut(target, location).map(|()| {
            let verb = if prev_status == ShortcutStatus::OutdatedPath {
                "обновлён"
            } else {
                "создан"
            };
            format!(
                "Ярлык «{}» {} ({}).",
                target.display_name(),
                verb,
                location.display_name()
            )
        })
    };

    let mut core = core_clone.borrow_mut();
    core.refresh_shortcut_statuses();
    match result {
        Ok(msg) => {
            if location == ShortcutLocation::StartMenu {
                if let Some(client) = core.ipc_client.as_ref() {
                    if client.is_connected() {
                        let _ = client.send(IpcRequest::RebuildLauncherIndex);
                    }
                }
            }
            core.set_status(StatusKind::Notice, msg);
        }
        Err(err) => {
            core.set_status(StatusKind::Error, format!("Ошибка ярлыка: {}", err));
        }
    }
}

unsafe fn apply_settings_app_user_model(hwnd: HWND) {
    const APP_ID: &str = "Easilith.App";
    if let Ok(exe) = crate::ui_common::resolve_app_exe() {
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
            let relaunch_cmd = format!("\"{}\" --settings", exe_str);
            // MSDN System.AppUserModel.RelaunchIconResource format: unquoted `<path>,-<resource_id>`.
            let icon_res = format!("{},-{}", exe_str, AppIconKind::Main.resource_id());
            set_window_app_user_model_relaunch(
                hwnd,
                APP_ID,
                &relaunch_cmd,
                "Easilith",
                &icon_res,
            );
            return;
        }
    }
    set_window_app_user_model_id(hwnd, APP_ID);
}

#[inline]
unsafe fn free_hglobal(h: HGLOBAL) {
    if !h.0.is_null() {
        #[cfg(windows)]
        {
            let _ = GlobalFree(h.0);
        }
    }
}

fn is_safe_external_uri(uri: &str) -> bool {
    if uri.chars().any(|c| c.is_control()) {
        return false;
    }
    let trimmed = uri.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return false;
    }
    let has_https = trimmed.len() > 8 && trimmed.as_bytes()[..8].eq_ignore_ascii_case(b"https://");
    let has_mailto = trimmed.len() > 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"mailto:");
    has_https || has_mailto
}

/// Launches an external `https://` or `mailto:` URI via `ShellExecuteW`.
/// Must be called with NO active `RefCell` borrow on `SharedSettingsCore`.
fn open_external_uri(uri: &str) -> bool {
    if !is_safe_external_uri(uri) {
        return false;
    }
    let trimmed = uri.trim();
    #[cfg(windows)]
    {
        let op = to_wide("open");
        let target = to_wide(trimmed);
        // SAFETY: `op` and `target` are NUL-terminated UTF-16 slices alive for the duration of the call.
        let res = unsafe {
            ShellExecuteW(
                0,
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL.0,
            )
        };
        res > 32
    }
    #[cfg(not(windows))]
    {
        let _ = trimmed;
        false
    }
}

/// Copies UTF-8 `text` as `CF_UNICODETEXT` into the Windows clipboard.
/// Must be called with NO active `RefCell` borrow on `SharedSettingsCore`.
unsafe fn copy_text_to_clipboard(hwnd: HWND, text: &str) -> bool {
    const CF_UNICODETEXT_FMT: u32 = 13;
    let wide = to_wide(text);
    let byte_len = wide.len().saturating_mul(size_of::<u16>());
    if byte_len == 0 {
        return false;
    }

    let Ok(hglobal) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
        return false;
    };
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        free_hglobal(hglobal);
        return false;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
    let _ = GlobalUnlock(hglobal);

    if OpenClipboard(hwnd).is_err() {
        free_hglobal(hglobal);
        return false;
    }

    let mut ok = false;
    if EmptyClipboard().is_ok() {
        if SetClipboardData(CF_UNICODETEXT_FMT, HANDLE(hglobal.0)).is_ok() {
            ok = true;
        } else {
            free_hglobal(hglobal);
        }
    } else {
        free_hglobal(hglobal);
    }

    let _ = CloseClipboard();
    ok
}

/// Unified single-HWND 3-pass renderer for the two-column Easilith Settings window:
/// - Pass 1: SDF vector shapes (scrollable content -> opaque sticky header -> opaque sidebar -> slim scrollbar).
/// - Pass 2: GDI ClearType text (clipped scrollable viewport -> sticky header -> sidebar).
/// - Pass 3: Open dropdown flyout or contextual hover tooltip overlay.
unsafe fn paint_settings_window(hwnd: HWND, screen_dc: HDC, state: &mut SettingsDialogState) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let width = (client.right - client.left).max(1);
    let height = (client.bottom - client.top).max(1);

    let core_rc = Rc::clone(&state.core);
    let core = core_rc.borrow();
    let border_w = state.shell.scale_f32(1.0).round().max(1.0);

    // Pass 1: Render anti-aliased SDF vector shapes into reusable off-screen 32-bit BGRA canvas.
    let mut canvas = std::mem::replace(&mut state.canvas, Canvas::empty());
    canvas.reset(width, height, COL_BG);

    // 1a. Active right-pane scrollable content shapes
    match &state.active_page {
        ActivePage::Category(_) | ActivePage::Search(_) => {
            draw_category_content_shapes(&mut canvas, state, &core, border_w);
        }
        ActivePage::System(_) => {
            draw_system_content_shapes(&mut canvas, state, &core, border_w);
        }
        ActivePage::Module { view, .. } => {
            draw_inline_module_content_shapes(&mut canvas, view, &core, border_w);
        }
    }

    // 1b. Opaque sticky top header over top-scrolled content shapes
    canvas.fill_rect(state.shell.header_rect, COL_BG);
    canvas.draw_hline(
        state.shell.sidebar_divider_x + 1,
        width,
        state.shell.header_divider_y,
        COL_DIVIDER,
    );
    match &state.active_page {
        ActivePage::Category(_) | ActivePage::Search(_) => {
            canvas.fill_rect(
                RECT {
                    left: state.shell.sidebar_divider_x + 1,
                    top: state.shell.category_viewport_bottom,
                    right: width,
                    bottom: height,
                },
                COL_BG,
            );
            draw_category_header_shapes(&mut canvas, state, border_w);
        }
        ActivePage::Module { view, .. } => {
            draw_inline_module_header_shapes(&mut canvas, view);
        }
        ActivePage::System(_) => {}
    }

    // 1c. Opaque fixed left sidebar (never scrolled)
    draw_sidebar_shapes(&mut canvas, state, &core, border_w);

    // 1d. Slim right-edge scrollbar thumb when active page overflows the viewport
    let content_h = state.active_content_height(&core);
    if let Some(thumb) = state
        .shell
        .scrollbar_thumb_rect(content_h, state.active_page.scroll_y())
    {
        let thumb_col = if state.dragging_scrollbar
            || state.hovered == Some(ShellHitTarget::Scrollbar)
        {
            COL_BTN_BORDER_HOVER
        } else {
            COL_CARD_BORDER
        };
        canvas.draw_rounded_box(thumb, state.shell.scale_f32(3.0), thumb_col, None);
    }

    // Pass 2: Upload base pixel buffer and draw ClearType text.
    let mem_dc = CreateCompatibleDC(screen_dc);
    if mem_dc.0.is_null() {
        state.canvas = canvas;
        return;
    }
    let mem_bmp = CreateCompatibleBitmap(screen_dc, width, height);
    if mem_bmp.0.is_null() {
        let _ = DeleteDC(mem_dc);
        state.canvas = canvas;
        return;
    }
    let old_bmp = SelectObject(mem_dc, mem_bmp);
    let _ = SetBkMode(mem_dc, TRANSPARENT);

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    let _ = SetDIBitsToDevice(
        mem_dc,
        0,
        0,
        width as u32,
        height as u32,
        0,
        0,
        0,
        height as u32,
        canvas.pixels.as_ptr().cast(),
        &bmi,
        DIB_RGB_COLORS,
    );

    // 2a. Scrollable right-pane ClearType text strictly clipped to `viewport_rect`
    let saved_dc = SaveDC(mem_dc);
    let vp = state.shell.viewport_rect;
    let clip_bottom = match &state.active_page {
        ActivePage::Category(_) | ActivePage::Search(_) => state.shell.category_viewport_bottom,
        _ => vp.bottom,
    };
    let _ = IntersectClipRect(mem_dc, vp.left, vp.top, vp.right, clip_bottom);
    match &state.active_page {
        ActivePage::Category(_) | ActivePage::Search(_) => {
            draw_category_content_text(mem_dc, state, &core);
        }
        ActivePage::System(_) => {
            draw_system_content_text(mem_dc, state, &core);
        }
        ActivePage::Module { view, .. } => {
            draw_inline_module_content_text(mem_dc, view, &state.fonts, &core);
        }
    }
    if saved_dc != 0 {
        let _ = RestoreDC(mem_dc, saved_dc);
    }

    // 2b. Sticky top header text (unclipped above viewport)
    match &state.active_page {
        ActivePage::Category(_) | ActivePage::Search(_) => {
            draw_category_header_text(mem_dc, state, &core);
        }
        ActivePage::System(_) => {
            draw_system_header_text(mem_dc, state, &core);
        }
        ActivePage::Module { view, .. } => {
            draw_inline_module_header_text(mem_dc, view, &state.fonts);
        }
    }

    // 2c. Left sidebar text
    draw_sidebar_text(mem_dc, state, &core);

    // 2d. Uniformly dim settings cards & text below the Hero enable card when a module is disabled
    if let ActivePage::Module { view, .. } = &state.active_page {
        if !core.module_enabled(view.module) {
            let vp = state.shell.viewport_rect;
            let dy = -view.scroll_y;
            let pad = state.shell.scale(4);
            let dim_top = (view.layout.card_enable.bottom + dy + pad).max(vp.top);
            let dim_bottom = (view.layout.btn_reset.top + dy - pad).min(vp.bottom);
            if dim_top < dim_bottom {
                let dim_rect = RECT {
                    left: vp.left,
                    top: dim_top,
                    right: (state.shell.scrollbar_track.left - state.shell.scale(2)).max(vp.left),
                    bottom: dim_bottom,
                };
                let mut readback_bmi = bmi;
                SelectObject(mem_dc, old_bmp);
                let _ = GetDIBits(
                    mem_dc,
                    mem_bmp,
                    0,
                    height as u32,
                    Some(canvas.pixels.as_mut_ptr().cast()),
                    &mut readback_bmi,
                    DIB_RGB_COLORS,
                );
                SelectObject(mem_dc, mem_bmp);
                canvas.dim_rect(dim_rect, COL_BG, 0.44);
                let _ = SetDIBitsToDevice(
                    mem_dc,
                    0,
                    0,
                    width as u32,
                    height as u32,
                    0,
                    0,
                    0,
                    height as u32,
                    canvas.pixels.as_ptr().cast(),
                    &bmi,
                    DIB_RGB_COLORS,
                );
            }
        }
    }

    // Pass 3: Open dropdown flyout OR contextual hover tooltip
    if let ActivePage::Module { view, .. } = &state.active_page {
        if view.has_open_dropdown() {
            draw_inline_module_dropdown_overlay(
                mem_dc,
                &mut canvas,
                &bmi,
                old_bmp,
                mem_bmp,
                width,
                height,
                view,
                &state.fonts,
                &core,
                border_w,
            );
        } else if let Some(tip) = state.tooltip_text {
            draw_tooltip_overlay(
                mem_dc,
                &mut canvas,
                &bmi,
                old_bmp,
                mem_bmp,
                width,
                height,
                state.fonts.small,
                state.shell.dpi,
                state.tooltip_anchor,
                tip,
            );
        }
    } else if let Some(tip) = state.tooltip_text {
        draw_tooltip_overlay(
            mem_dc,
            &mut canvas,
            &bmi,
            old_bmp,
            mem_bmp,
            width,
            height,
            state.fonts.small,
            state.shell.dpi,
            state.tooltip_anchor,
            tip,
        );
    }

    let _ = BitBlt(screen_dc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(mem_bmp);
    let _ = DeleteDC(mem_dc);
    state.canvas = canvas;
}

#[cfg(test)]
mod tests {
    use super::is_safe_external_uri;

    #[test]
    fn external_uri_filter_allows_only_https_and_mailto() {
        assert!(is_safe_external_uri("https://github.com/aidsoul/easilith/releases"));
        assert!(is_safe_external_uri("mailto:work-aidsoul@outlook.com"));
        assert!(!is_safe_external_uri("http://example.com"));
        assert!(!is_safe_external_uri("file:///C:/Windows/System32/cmd.exe"));
        assert!(!is_safe_external_uri(r"C:\Windows\System32\calc.exe"));
        assert!(!is_safe_external_uri("https://github.com/aidsoul\n"));
        assert!(!is_safe_external_uri("https://"));
        assert!(!is_safe_external_uri("mailto:"));
    }
}
