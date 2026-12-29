mod d2d;
mod ops;
mod render;
mod state;

use super::io;
use crate::config::{AppConfig, ImageEditorLaunchMode};
use crate::icon::AppIconKind;
use crate::ipc;
use crate::monitors::{get_monitor_at_cursor, get_primary_monitor};
use crate::ui_common::{
    apply_dark_dwm_frame_colors, clear_window_app_user_model_id, load_module_hicon,
    load_shared_module_hicon, pt_in_rect, set_window_app_user_model_id,
    set_window_app_user_model_relaunch, show_dark_popup_menu, PopupMenuItem, COL_BG,
    COL_CARD_BORDER,
};
use ops::{
    apply_floating_resize_handle, apply_resize_handle, clamp_crop_rect, create_blank_surface,
    filename_or_default, is_vk_down, normalize_rect, sample_argb_colorref, snap_angle_45,
};
use state::{
    ActiveTextDraft, Annotation, CropDragMode, DeferredModalAction, DragOp, EditorFonts,
    EditorState, EndpointHandle, ResizeField, ResizeHandle, Tool, ToolbarHit, TransformOp,
    BLUR_BLOCKS, HEADER_TOTAL_DP, HIGHLIGHTER_SIZES, MIN_WIN_H_DP, MIN_WIN_W_DP, STATUS_BAR_DP,
    STATUS_TIMER_ID, STEP_RADII, STROKE_SIZES, TEXT_FONT_FACES,
};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::thread;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, EndPaint, InvalidateRect, ScreenToClient, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LEFT,
    VK_MENU, VK_OEM_MINUS, VK_OEM_PLUS, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, GetClientRect,
    GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SendMessageW, SetCursor, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_DBLCLKS,
    CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, GWL_EXSTYLE, HICON, HTCLIENT, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, ICON_BIG,
    ICON_SMALL, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS,
    IDC_SIZENWSE, IDC_SIZEWE, MINMAXINFO, MSG, SM_CXICON, SM_CXSMICON, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_RESTORE, SW_SHOWNORMAL, WM_ACTIVATE,
    WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT,
    WM_RBUTTONDOWN, WM_SETCURSOR, WM_SETICON, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_CLIPCHILDREN,
    WS_EX_APPWINDOW, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW,
};

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: i32) -> i32;
    fn BringWindowToTop(hwnd: *mut std::ffi::c_void) -> i32;
}

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn DragAcceptFiles(hwnd: *mut c_void, f_accept: i32);
    fn DragQueryFileW(hdrop: usize, i_file: u32, lpsz_file: *mut u16, cch: u32) -> u32;
    fn DragFinish(hdrop: usize);
}

const WM_DROPFILES_MSG: u32 = 0x0233;
const EDITOR_CLASS: PCWSTR = w!("EasilithAnnotationEditor");

/// Runs the standalone resizable Image Editor blocking on the current ephemeral child-process
/// thread, closing any previously open `EasilithAnnotationEditor` instance first.
pub(crate) fn run_editor_blocking_guarded(path: Option<PathBuf>, cfg: AppConfig, force_open: bool) {
    if !force_open && !cfg.enable_image_editor_module {
        return;
    }
    super::close_windows_by_class(EDITOR_CLASS);
    let mut guard = None;
    for _ in 0..40 {
        if let Some(g) = ipc::SecuredMutexGuard::acquire(super::SHOT_EDITOR_MUTEX) {
            guard = Some(g);
            break;
        }
        thread::sleep(std::time::Duration::from_millis(20));
    }
    let Some(_editor_guard) = guard else {
        return;
    };
    run_editor_window(path, cfg);
}

/// Prompts for confirmation before replacing the current document if it has unsaved changes.
/// Safe to call without holding any `&mut EditorState` borrow.
unsafe fn confirm_replace_unsaved(hwnd: HWND) -> bool {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
    let prompt_name = if !ptr.is_null() {
        let st = &*ptr;
        if st.dirty_since_save && !st.show_welcome {
            Some(st.file_name.clone())
        } else {
            None
        }
    } else {
        None
    };
    match prompt_name {
        Some(name) => crate::ui_common::dialog::confirm_destructive(
            hwnd,
            "Несохранённые изменения",
            &format!(
                "В файле «{}» есть несохранённые изменения. Открыть другой файл без сохранения?",
                name
            ),
            "Открыть без сохранения",
        ),
        None => true,
    }
}

/// Cancels an active mouse drag, reverting any mid-drag undo snapshot without
/// polluting `redo_stack`. Returns `true` if a drag was active (caller must
/// drop `&mut EditorState` and call `ReleaseCapture()`).
fn cancel_active_drag(st: &mut EditorState) -> bool {
    let prev = std::mem::replace(&mut st.drag, DragOp::None);
    match prev {
        DragOp::None => false,
        DragOp::Pan { .. } => true,
        DragOp::Drawing { .. } => {
            if st.d2d_disabled {
                st.comp_dirty = true;
            }
            true
        }
        DragOp::Marquee { .. } => {
            st.selection_rect = None;
            st.recompute_layout();
            true
        }
        DragOp::MoveFloating {
            snapshot_pushed, ..
        }
        | DragOp::ResizeFloating {
            snapshot_pushed, ..
        }
        | DragOp::MoveSelected {
            snapshot_pushed, ..
        }
        | DragOp::ResizeRect {
            snapshot_pushed, ..
        }
        | DragOp::MoveEndpoint {
            snapshot_pushed, ..
        } => {
            if snapshot_pushed {
                let _ = st.restore_last_undo_discarding();
            }
            true
        }
        DragOp::CropDrag(mode) => {
            if let CropDragMode::NewSelection { .. } = mode {
                let img_w = st.img_w;
                let img_h = st.img_h;
                if let Some(ref mut crop) = st.crop {
                    if (crop.rect.right - crop.rect.left) < 4
                        || (crop.rect.bottom - crop.rect.top) < 4
                    {
                        crop.rect = RECT {
                            left: 0,
                            top: 0,
                            right: img_w.max(1),
                            bottom: img_h.max(1),
                        };
                    } else {
                        crop.rect = clamp_crop_rect(crop.rect, img_w, img_h);
                    }
                }
            } else if let CropDragMode::Resize { orig, .. } = mode {
                if let Some(ref mut crop) = st.crop {
                    crop.rect = orig;
                }
            }
            true
        }
    }
}

unsafe fn execute_deferred_modal(hwnd: HWND, action: DeferredModalAction) {
    match action {
        DeferredModalAction::None => {}
        DeferredModalAction::Destroy => {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        DeferredModalAction::OpenFile => {
            let Some(picked) = crate::image_viewer::pick_image_file_dialog(hwnd) else {
                return;
            };
            let Some(surface) = io::load_editor_surface(&picked) else {
                let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
                if !ptr_now.is_null() {
                    let st = &mut *ptr_now;
                    st.set_status(hwnd, "Не удалось загрузить выбранный файл", false);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return;
            };
            if !confirm_replace_unsaved(hwnd) {
                return;
            }
            let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
            if !ptr_now.is_null() {
                let st = &mut *ptr_now;
                let name = filename_or_default(&picked);
                st.load_surface_into_document(hwnd, Some(picked), name, surface, false);
                st.set_status(hwnd, "Изображение загружено", true);
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        DeferredModalAction::SaveMenu { x, y } => {
            let mut pt = POINT { x, y };
            let _ = ClientToScreen(hwnd, &mut pt);
            let menu_items = [
                PopupMenuItem {
                    id: 1,
                    label: "Сохранить",
                    shortcut: "Ctrl+S",
                },
                PopupMenuItem {
                    id: 2,
                    label: "Сохранить как…",
                    shortcut: "Ctrl+Shift+S",
                },
            ];
            let cmd = show_dark_popup_menu(hwnd, pt, true, &menu_items);

            let follow_up = match cmd {
                Some(1) => {
                    let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
                    if ptr_now.is_null() {
                        DeferredModalAction::None
                    } else {
                        let st = &mut *ptr_now;
                        let next = st.action_save_overwrite(hwnd);
                        let _ = InvalidateRect(hwnd, None, false);
                        next
                    }
                }
                Some(2) => DeferredModalAction::SaveAs,
                _ => DeferredModalAction::None,
            };
            if follow_up != DeferredModalAction::None {
                execute_deferred_modal(hwnd, follow_up);
            }
        }
        DeferredModalAction::SaveAs => {
            let (stem, default_fmt) = {
                let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const EditorState;
                if ptr_now.is_null() {
                    return;
                }
                let st = &*ptr_now;
                let stem = st
                    .source_path
                    .as_ref()
                    .and_then(|p| p.file_stem())
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("easilith_edit")
                    .to_string();
                let fmt = st
                    .source_path
                    .as_ref()
                    .map(|p| io::format_from_path(p, st.cfg.image_editor_default_format))
                    .unwrap_or(st.cfg.image_editor_default_format);
                (stem, fmt)
            };
            let Some((target, fmt)) = io::pick_save_image_dialog(hwnd, &stem, default_fmt) else {
                return;
            };
            let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
            if !ptr_now.is_null() {
                let st = &mut *ptr_now;
                st.action_save_to_path(hwnd, target, fmt);
            }
        }
    }
}

fn run_editor_window(path: Option<PathBuf>, cfg: AppConfig) {
    let (resolved_path, display_name, surface, show_welcome) = if let Some(p) = path {
        let Some(surf) = io::load_editor_surface(&p) else {
            return;
        };
        let name = filename_or_default(&p);
        (Some(p), name, surf, false)
    } else {
        match cfg.image_editor_launch_mode {
            ImageEditorLaunchMode::ClipboardOrBlank => {
                if let Some(surf) = io::read_surface_from_clipboard() {
                    (None, "Буфер обмена".to_string(), surf, false)
                } else {
                    (None, "Новый холст".to_string(), create_blank_surface(), true)
                }
            }
            ImageEditorLaunchMode::FileDialog => {
                if let Some(picked) = crate::image_viewer::pick_image_file_dialog(HWND::default()) {
                    if let Some(surf) = io::load_editor_surface(&picked) {
                        let name = filename_or_default(&picked);
                        (Some(picked), name, surf, false)
                    } else {
                        (None, "Новый холст".to_string(), create_blank_surface(), true)
                    }
                } else {
                    (None, "Новый холст".to_string(), create_blank_surface(), true)
                }
            }
            ImageEditorLaunchMode::Blank => {
                (None, "Новый холст".to_string(), create_blank_surface(), true)
            }
        }
    };

    unsafe {
        let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let class_big_icon =
            load_shared_module_hicon(hinst, AppIconKind::Editor, GetSystemMetrics(SM_CXICON).max(32));
        let class_small_icon = load_shared_module_hicon(
            hinst,
            AppIconKind::Editor,
            GetSystemMetrics(SM_CXSMICON).max(16),
        );
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(editor_wnd_proc),
            hInstance: hinst,
            hIcon: class_big_icon,
            hIconSm: class_small_icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: EDITOR_CLASS,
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
                    bottom: 1040,
                },
                96,
            ));

        let scale_dp = |dp: i32| (dp * mon_dpi + 48) / 96;
        let work_w = (work.right - work.left).max(640);
        let work_h = (work.bottom - work.top).max(480);

        let chrome_h = scale_dp(HEADER_TOTAL_DP + STATUS_BAR_DP + 32);
        let chrome_w = scale_dp(32);
        let max_cw = ((work_w as f32) * 0.86) as i32;
        let min_cw = scale_dp(MIN_WIN_W_DP).min(max_cw);
        let max_ch = ((work_h as f32) * 0.86) as i32;
        let min_ch = scale_dp(MIN_WIN_H_DP).min(max_ch);
        let desired_client_w = (surface.width as i32 + chrome_w).clamp(min_cw, max_cw);
        let desired_client_h = (surface.height as i32 + chrome_h).clamp(min_ch, max_ch);

        let mut win_rect = RECT {
            left: 0,
            top: 0,
            right: desired_client_w,
            bottom: desired_client_h,
        };
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        let ex_style = WS_EX_APPWINDOW;
        let _ = AdjustWindowRectExForDpi(&mut win_rect, style, false, ex_style, mon_dpi as u32);
        let win_w = (win_rect.right - win_rect.left).min(work_w - scale_dp(24));
        let win_h = (win_rect.bottom - win_rect.top).min(work_h - scale_dp(24));
        let win_x = work.left + (work_w - win_w) / 2;
        let win_y = work.top + (work_h - win_h) / 2;

        let mut state = Box::new(EditorState::new(
            resolved_path,
            display_name,
            cfg,
            surface,
            mon_dpi,
            show_welcome,
        ));
        let title_wide = state.build_window_title_wide();

        let big_dim = scale_dp(32);
        let small_dim = scale_dp(16);
        let (big_icon, big_owned) = load_module_hicon(hinst, AppIconKind::Editor, big_dim);
        let (small_icon, small_owned) = load_module_hicon(hinst, AppIconKind::Editor, small_dim);
        if !big_icon.0.is_null() && big_owned {
            state.owned_big_icon = big_icon;
        }
        if !small_icon.0.is_null() && small_owned {
            state.owned_small_icon = small_icon;
        }

        // Transfer Box ownership into a raw pointer while the Win32 window and message loop are active
        // so `editor_wnd_proc` never aliases a live stack `Box<EditorState>`. `WM_NCDESTROY` only clears
        // `GWLP_USERDATA` and we reclaim via `Box::from_raw` once the window/loop terminates.
        let state_ptr: *mut EditorState = Box::into_raw(state);
        let hwnd = match CreateWindowExW(
            ex_style,
            EDITOR_CLASS,
            PCWSTR(title_wide.as_ptr()),
            style,
            win_x,
            win_y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinst,
            Some(state_ptr.cast()),
        ) {
            Ok(h) if !h.0.is_null() => h,
            _ => {
                drop(Box::from_raw(state_ptr));
                return;
            }
        };

        apply_editor_app_user_model(hwnd);
        DragAcceptFiles(hwnd.0, 1);
        apply_dark_dwm_frame_colors(hwnd, COL_BG, COL_CARD_BORDER);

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

        bring_editor_to_front(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // SAFETY: Message loop exited after WM_DESTROY/WM_NCDESTROY cleared GWLP_USERDATA.
        drop(Box::from_raw(state_ptr));
        ipc::trim_process_working_set();
    }
}

unsafe fn apply_editor_app_user_model(hwnd: HWND) {
    const APP_ID: &str = "Easilith.Editor";
    if let Ok(exe) = crate::ui_common::resolve_editor_exe() {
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
            // MSDN System.AppUserModel.RelaunchIconResource format: unquoted `<path>,-<resource_id>`.
            let icon_res = format!("{},-1", exe_str);
            set_window_app_user_model_relaunch(
                hwnd,
                APP_ID,
                &relaunch_cmd,
                "Редактор изображений Easilith",
                &icon_res,
            );
            return;
        }
    }
    set_window_app_user_model_id(hwnd, APP_ID);
}

pub(crate) unsafe fn bring_editor_to_front(hwnd: HWND) {
    if IsIconic(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_RESTORE);
    } else if !IsWindowVisible(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
    }
    let _ = SetWindowPos(
        hwnd,
        HWND_TOP,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
    );
    if SetForegroundWindow(hwnd).as_bool() {
        return;
    }

    let fg = GetForegroundWindow();
    let cur_tid = GetCurrentThreadId();
    let fg_tid = if !fg.0.is_null() {
        GetWindowThreadProcessId(fg, None)
    } else {
        0
    };
    let target_tid = GetWindowThreadProcessId(hwnd, None);

    let attach_fg = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;
    let attach_target = target_tid != 0
        && target_tid != cur_tid
        && target_tid != fg_tid
        && AttachThreadInput(target_tid, cur_tid, 1) != 0;

    let was_topmost = (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & (WS_EX_TOPMOST.0 as isize)) != 0;
    if !was_topmost {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetWindowPos(
            hwnd,
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
    }
    let _ = BringWindowToTop(hwnd.0);
    let _ = SetForegroundWindow(hwnd);

    if attach_target {
        let _ = AttachThreadInput(target_tid, cur_tid, 0);
    }
    if attach_fg {
        let _ = AttachThreadInput(fg_tid, cur_tid, 0);
    }
}

unsafe extern "system" fn editor_wnd_proc(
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

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),

        WM_GETMINMAXINFO => {
            let st = &*ptr;
            let mut min_rc = RECT {
                left: 0,
                top: 0,
                right: st.s(MIN_WIN_W_DP),
                bottom: st.s(MIN_WIN_H_DP),
            };
            let _ = AdjustWindowRectExForDpi(
                &mut min_rc,
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                false,
                WS_EX_APPWINDOW,
                st.dpi.max(96) as u32,
            );
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            mmi.ptMinTrackSize.x = min_rc.right - min_rc.left;
            mmi.ptMinTrackSize.y = min_rc.bottom - min_rc.top;
            LRESULT(0)
        }

        WM_DPICHANGED => {
            let suggested = if lparam.0 != 0 {
                Some(*(lparam.0 as *const RECT))
            } else {
                None
            };
            let new_dpi = ((wparam.0 & 0xFFFF) as i32).max(96);
            {
                let st = &mut *ptr;
                st.dpi = new_dpi;
                st.fonts = EditorFonts::new(new_dpi);
                st.refresh_welcome_icon();
            }
            let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
            let big_dim = ((32 * new_dpi + 48) / 96).max(32);
            let small_dim = ((16 * new_dpi + 48) / 96).max(16);
            let (big_icon, big_owned) = load_module_hicon(hinst, AppIconKind::Editor, big_dim);
            let (small_icon, small_owned) = load_module_hicon(hinst, AppIconKind::Editor, small_dim);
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
            let ptr_icons = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
            let mut old_big = HICON::default();
            let mut old_small = HICON::default();
            if !ptr_icons.is_null() {
                let st = &mut *ptr_icons;
                if !big_icon.0.is_null() {
                    let next_big = if big_owned { big_icon } else { HICON::default() };
                    old_big = std::mem::replace(&mut st.owned_big_icon, next_big);
                }
                if !small_icon.0.is_null() {
                    let next_small = if small_owned {
                        small_icon
                    } else {
                        HICON::default()
                    };
                    old_small = std::mem::replace(&mut st.owned_small_icon, next_small);
                }
            } else {
                if !big_icon.0.is_null() && big_owned {
                    old_big = big_icon;
                }
                if !small_icon.0.is_null() && small_owned {
                    old_small = small_icon;
                }
            }
            for hicon in [old_big, old_small] {
                if !hicon.0.is_null() {
                    let _ = DestroyIcon(hicon);
                }
            }
            if let Some(suggested) = suggested {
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
            let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
            if !ptr_now.is_null() {
                let st = &mut *ptr_now;
                let mut cr = RECT::default();
                let _ = GetClientRect(hwnd, &mut cr);
                st.client_w = cr.right - cr.left;
                st.client_h = cr.bottom - cr.top;
                st.recompute_layout();
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_SIZE => {
            let st = &mut *ptr;
            st.dpi = (GetDpiForWindow(hwnd) as i32).max(96);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            st.client_w = cr.right - cr.left;
            st.client_h = cr.bottom - cr.top;
            if st.client_w > 0 && st.client_h > 0 {
                if let Some(ref mut d2d) = st.d2d {
                    d2d.resize_if_ready(st.client_w as u32, st.client_h as u32);
                }
            }
            st.recompute_layout();
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }

        WM_PAINT => {
            let st = &mut *ptr;
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.0.is_null() {
                if st.client_w <= 0 || st.client_h <= 0 {
                    let mut cr = RECT::default();
                    let _ = GetClientRect(hwnd, &mut cr);
                    st.client_w = cr.right - cr.left;
                    st.client_h = cr.bottom - cr.top;
                    st.recompute_layout();
                }
                st.paint(hwnd, hdc);
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }

        WM_TIMER => {
            if wparam.0 == STATUS_TIMER_ID {
                let _ = KillTimer(hwnd, STATUS_TIMER_ID);
                (*ptr).status_message = None;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_DROPFILES_MSG => {
            let hdrop = wparam.0;
            let path = read_dropped_image_path(hdrop);
            if let Some(p) = path {
                if let Some(surface) = io::load_editor_surface(&p) {
                    let insert_floating = {
                        let st = &*ptr;
                        is_vk_down(VK_SHIFT.0) && !st.show_welcome
                    };
                    if insert_floating {
                        let st = &mut *ptr;
                        st.insert_surface_as_floating(hwnd, surface);
                        let _ = InvalidateRect(hwnd, None, false);
                    } else if confirm_replace_unsaved(hwnd) {
                        let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
                        if !ptr_now.is_null() {
                            let st = &mut *ptr_now;
                            let name = filename_or_default(&p);
                            st.load_surface_into_document(hwnd, Some(p), name, surface, false);
                            st.set_status(hwnd, "Изображение загружено", true);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                } else {
                    (*ptr).set_status(hwnd, "Формат перетащенного файла не поддерживается", false);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }

        WM_MOUSEWHEEL => {
            let st = &mut *ptr;
            let delta_raw = ((wparam.0 >> 16) & 0xFFFF) as i16;
            if delta_raw != 0 {
                let mut pt = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                let _ = ScreenToClient(hwnd, &mut pt);
                let (zx, zy) = if pt_in_rect(st.viewport_rect, pt.x, pt.y) {
                    (pt.x, pt.y)
                } else {
                    (
                        (st.viewport_rect.left + st.viewport_rect.right) / 2,
                        (st.viewport_rect.top + st.viewport_rect.bottom) / 2,
                    )
                };
                let steps = (delta_raw as f32) / 120.0;
                let factor = 1.15_f32.powf(steps);
                st.zoom_at_point(zx, zy, st.zoom * factor);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_MBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let cap = {
                let st = &mut *ptr;
                st.mouse_x = x;
                st.mouse_y = y;
                if pt_in_rect(st.viewport_rect, x, y) {
                    st.drag = DragOp::Pan {
                        last_x: x,
                        last_y: y,
                    };
                    true
                } else {
                    false
                }
            };
            if cap {
                SetCapture(hwnd);
            }
            LRESULT(0)
        }

        WM_MBUTTONUP => {
            let release = {
                let st = &mut *ptr;
                if matches!(st.drag, DragOp::Pan { .. }) {
                    st.drag = DragOp::None;
                    true
                } else {
                    false
                }
            };
            if release {
                // Drop `&mut EditorState` before `ReleaseCapture` synchronously dispatches `WM_CAPTURECHANGED`.
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }

        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let st = &*ptr;
                let cursor_id = if st.hovered_btn.is_some() {
                    IDC_HAND
                } else if (st.space_down && pt_in_rect(st.viewport_rect, st.mouse_x, st.mouse_y))
                    || matches!(st.drag, DragOp::Pan { .. })
                {
                    IDC_SIZEALL
                } else if let Some(ref crop) = st.crop {
                    if let Some(h) = st.hit_test_crop_handle(st.mouse_x, st.mouse_y) {
                        match h {
                            ResizeHandle::NW | ResizeHandle::SE => IDC_SIZENWSE,
                            ResizeHandle::NE | ResizeHandle::SW => IDC_SIZENESW,
                            ResizeHandle::N | ResizeHandle::S => IDC_SIZENS,
                            ResizeHandle::E | ResizeHandle::W => IDC_SIZEWE,
                        }
                    } else {
                        let crop_vr = st.img_rect_to_view(crop.rect);
                        if pt_in_rect(crop_vr, st.mouse_x, st.mouse_y) && st.crop_is_subframe() {
                            IDC_SIZEALL
                        } else if pt_in_rect(st.viewport_rect, st.mouse_x, st.mouse_y) {
                            IDC_CROSS
                        } else {
                            IDC_ARROW
                        }
                    }
                } else if let Some(h) = st.hit_test_floating_handle(st.mouse_x, st.mouse_y) {
                    match h {
                        ResizeHandle::NW | ResizeHandle::SE => IDC_SIZENWSE,
                        ResizeHandle::NE | ResizeHandle::SW => IDC_SIZENESW,
                        ResizeHandle::N | ResizeHandle::S => IDC_SIZENS,
                        ResizeHandle::E | ResizeHandle::W => IDC_SIZEWE,
                    }
                } else if st.hit_test_floating_body(st.mouse_x, st.mouse_y) {
                    IDC_SIZEALL
                } else if let Some(h) = st.hit_test_selected_rect_handle(st.mouse_x, st.mouse_y) {
                    match h {
                        ResizeHandle::NW | ResizeHandle::SE => IDC_SIZENWSE,
                        ResizeHandle::NE | ResizeHandle::SW => IDC_SIZENESW,
                        ResizeHandle::N | ResizeHandle::S => IDC_SIZENS,
                        ResizeHandle::E | ResizeHandle::W => IDC_SIZEWE,
                    }
                } else if st
                    .hit_test_selected_endpoint(st.mouse_x, st.mouse_y)
                    .is_some()
                {
                    IDC_SIZEALL
                } else if pt_in_rect(st.fit_rect, st.mouse_x, st.mouse_y) {
                    match st.tool {
                        Tool::Select => {
                            let (ix, iy) = st.view_to_img(st.mouse_x, st.mouse_y);
                            if st.hit_test_annotation(ix, iy).is_some() {
                                IDC_SIZEALL
                            } else {
                                IDC_ARROW
                            }
                        }
                        Tool::Cutout => {
                            if st.hit_test_selection_body(st.mouse_x, st.mouse_y) {
                                IDC_SIZEALL
                            } else {
                                IDC_CROSS
                            }
                        }
                        Tool::Text => IDC_IBEAM,
                        Tool::Eyedropper => IDC_CROSS,
                        _ => IDC_CROSS,
                    }
                } else {
                    IDC_ARROW
                };
                if let Ok(c) = LoadCursorW(None, cursor_id) {
                    SetCursor(c);
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_MOUSEMOVE => {
            let st = &mut *ptr;
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            st.mouse_x = x;
            st.mouse_y = y;

            let mut drag = std::mem::replace(&mut st.drag, DragOp::None);
            match &mut drag {
                DragOp::None => {
                    let next_hover = st.hit_test_toolbar(x, y);
                    let need_eye_refresh =
                        st.tool == Tool::Eyedropper && pt_in_rect(st.fit_rect, x, y);
                    if next_hover != st.hovered_btn || need_eye_refresh {
                        st.hovered_btn = next_hover;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::Pan { last_x, last_y } => {
                    let dx = x - *last_x;
                    let dy = y - *last_y;
                    if dx != 0 || dy != 0 {
                        *last_x = x;
                        *last_y = y;
                        st.fit_mode = false;
                        st.pan_x += dx as f32;
                        st.pan_y += dy as f32;
                        st.clamp_pan();
                        st.update_fit_rect();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::Marquee { start_x, start_y } => {
                    let mut ix = ((x - st.fit_rect.left) as f32 / st.zoom)
                        .round()
                        .clamp(0.0, st.img_w as f32) as i32;
                    let mut iy = ((y - st.fit_rect.top) as f32 / st.zoom)
                        .round()
                        .clamp(0.0, st.img_h as f32) as i32;
                    if is_vk_down(VK_SHIFT.0) {
                        let dx = ix - *start_x;
                        let dy = iy - *start_y;
                        let dir_x = if dx < 0 { -1 } else { 1 };
                        let dir_y = if dy < 0 { -1 } else { 1 };
                        let avail_x = if dir_x < 0 {
                            *start_x
                        } else {
                            st.img_w - *start_x
                        };
                        let avail_y = if dir_y < 0 {
                            *start_y
                        } else {
                            st.img_h - *start_y
                        };
                        let side = dx.abs().max(dy.abs()).min(avail_x).min(avail_y);
                        ix = *start_x + side * dir_x;
                        iy = *start_y + side * dir_y;
                    }
                    st.selection_rect = Some(normalize_rect(*start_x, *start_y, ix, iy));
                    let _ = InvalidateRect(hwnd, None, false);
                }
                DragOp::MoveFloating {
                    last_img_x,
                    last_img_y,
                    snapshot_pushed,
                } => {
                    let (ix_f, iy_f) = st.view_to_img_unclamped(x, y);
                    let ix = ix_f.round() as i32;
                    let iy = iy_f.round() as i32;
                    let dx = ix - *last_img_x;
                    let dy = iy - *last_img_y;
                    if dx != 0 || dy != 0 {
                        *last_img_x = ix;
                        *last_img_y = iy;
                        let push_undo = !*snapshot_pushed;
                        if push_undo {
                            *snapshot_pushed = true;
                        }
                        if st.nudge_floating_layer(dx, dy, push_undo) {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
                DragOp::ResizeFloating {
                    handle,
                    orig_rect,
                    snapshot_pushed,
                } => {
                    let (ix_f, iy_f) = st.view_to_img_unclamped(x, y);
                    let ix = ix_f.round() as i32;
                    let iy = iy_f.round() as i32;
                    let hnd = *handle;
                    let base = *orig_rect;
                    if !*snapshot_pushed {
                        *snapshot_pushed = true;
                        st.push_undo_snapshot();
                    }
                    let keep_aspect = is_vk_down(VK_SHIFT.0);
                    let next_r = apply_floating_resize_handle(base, hnd, ix, iy, keep_aspect);
                    if let Some(ref mut layer) = st.floating {
                        layer.dest_rect = next_r;
                        st.comp_dirty = true;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::Drawing {
                    start_x,
                    start_y,
                    draft,
                } => {
                    let (mut ix, mut iy) = (
                        ((x - st.fit_rect.left) as f32 / st.zoom).clamp(0.0, st.img_w as f32),
                        ((y - st.fit_rect.top) as f32 / st.zoom).clamp(0.0, st.img_h as f32),
                    );
                    let shift = is_vk_down(VK_SHIFT.0);
                    let sx = *start_x;
                    let sy = *start_y;
                    match draft {
                        Annotation::Arrow { x1, y1, .. } | Annotation::Line { x1, y1, .. } => {
                            if shift {
                                let (nx, ny) = snap_angle_45(sx, sy, ix, iy);
                                ix = nx.clamp(0.0, st.img_w as f32);
                                iy = ny.clamp(0.0, st.img_h as f32);
                            }
                            *x1 = ix;
                            *y1 = iy;
                        }
                        Annotation::Rect { rect, .. }
                        | Annotation::Ellipse { rect, .. }
                        | Annotation::Blur { rect, .. } => {
                            if shift {
                                let dx = ix - sx;
                                let dy = iy - sy;
                                let dir_x = if dx < 0.0 { -1.0 } else { 1.0 };
                                let dir_y = if dy < 0.0 { -1.0 } else { 1.0 };
                                let avail_x = if dir_x < 0.0 {
                                    sx
                                } else {
                                    (st.img_w as f32 - sx).max(0.0)
                                };
                                let avail_y = if dir_y < 0.0 {
                                    sy
                                } else {
                                    (st.img_h as f32 - sy).max(0.0)
                                };
                                let side = dx.abs().max(dy.abs()).min(avail_x).min(avail_y);
                                ix = sx + side * dir_x;
                                iy = sy + side * dir_y;
                            }
                            *rect = normalize_rect(
                                sx.round() as i32,
                                sy.round() as i32,
                                ix.round() as i32,
                                iy.round() as i32,
                            );
                        }
                        Annotation::Pen { points, .. }
                        | Annotation::Highlighter { points, .. } => {
                            let push_pt = points
                                .last()
                                .map(|&(lx, ly)| (ix - lx).hypot(iy - ly) >= 1.5)
                                .unwrap_or(true);
                            if push_pt {
                                points.push((ix, iy));
                            }
                        }
                        _ => {}
                    }
                    if st.d2d_disabled {
                        st.comp_dirty = true;
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                DragOp::MoveSelected {
                    index,
                    last_img_x,
                    last_img_y,
                    snapshot_pushed,
                } => {
                    let ix = ((x - st.fit_rect.left) as f32 / st.zoom).clamp(0.0, st.img_w as f32);
                    let iy = ((y - st.fit_rect.top) as f32 / st.zoom).clamp(0.0, st.img_h as f32);
                    let dx = ix - *last_img_x;
                    let dy = iy - *last_img_y;
                    let idx = *index;
                    let is_int = st
                        .annotations
                        .get(idx)
                        .map(|a| a.uses_integer_coords())
                        .unwrap_or(false);
                    let delta = if is_int {
                        let rx = dx.round();
                        let ry = dy.round();
                        if rx != 0.0 || ry != 0.0 {
                            *last_img_x += rx;
                            *last_img_y += ry;
                            Some((rx, ry))
                        } else {
                            None
                        }
                    } else if dx.abs() >= 0.25 || dy.abs() >= 0.25 {
                        *last_img_x = ix;
                        *last_img_y = iy;
                        Some((dx, dy))
                    } else {
                        None
                    };
                    if let Some((tx, ty)) = delta {
                        let need_snap = !*snapshot_pushed;
                        *snapshot_pushed = true;
                        if need_snap {
                            st.push_undo_snapshot();
                        }
                        if let Some(ann) = st.annotations.get_mut(idx) {
                            ann.translate(tx, ty, st.img_w, st.img_h);
                            st.comp_dirty = true;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
                DragOp::ResizeRect {
                    index,
                    handle,
                    orig_rect,
                    snapshot_pushed,
                } => {
                    let ix = ((x - st.fit_rect.left) as f32 / st.zoom)
                        .round()
                        .clamp(0.0, st.img_w as f32) as i32;
                    let iy = ((y - st.fit_rect.top) as f32 / st.zoom)
                        .round()
                        .clamp(0.0, st.img_h as f32) as i32;
                    let idx = *index;
                    let hnd = *handle;
                    let orig = *orig_rect;
                    let need_snap = !*snapshot_pushed;
                    *snapshot_pushed = true;
                    if need_snap {
                        st.push_undo_snapshot();
                    }
                    let next_r = apply_resize_handle(orig, hnd, ix, iy, st.img_w, st.img_h);
                    if let Some(ann) = st.annotations.get_mut(idx) {
                        match ann {
                            Annotation::Rect { rect, .. }
                            | Annotation::Ellipse { rect, .. }
                            | Annotation::Blur { rect, .. } => {
                                *rect = next_r;
                            }
                            _ => {}
                        }
                        st.comp_dirty = true;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::MoveEndpoint {
                    index,
                    endpoint,
                    snapshot_pushed,
                } => {
                    let mut ix =
                        ((x - st.fit_rect.left) as f32 / st.zoom).clamp(0.0, st.img_w as f32);
                    let mut iy =
                        ((y - st.fit_rect.top) as f32 / st.zoom).clamp(0.0, st.img_h as f32);
                    let idx = *index;
                    let ep = *endpoint;
                    let need_snap = !*snapshot_pushed;
                    *snapshot_pushed = true;
                    if need_snap {
                        st.push_undo_snapshot();
                    }
                    if let Some(ann) = st.annotations.get_mut(idx) {
                        match ann {
                            Annotation::Arrow { x0, y0, x1, y1, .. }
                            | Annotation::Line { x0, y0, x1, y1, .. } => {
                                if is_vk_down(VK_SHIFT.0) {
                                    let (ax, ay) = match ep {
                                        EndpointHandle::Start => (*x1, *y1),
                                        EndpointHandle::End => (*x0, *y0),
                                    };
                                    let (nx, ny) = snap_angle_45(ax, ay, ix, iy);
                                    ix = nx.clamp(0.0, st.img_w as f32);
                                    iy = ny.clamp(0.0, st.img_h as f32);
                                }
                                match ep {
                                    EndpointHandle::Start => {
                                        *x0 = ix;
                                        *y0 = iy;
                                    }
                                    EndpointHandle::End => {
                                        *x1 = ix;
                                        *y1 = iy;
                                    }
                                }
                            }
                            _ => {}
                        }
                        st.comp_dirty = true;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::CropDrag(ref mut mode) => {
                    let mut ix = ((x - st.fit_rect.left) as f32 / st.zoom)
                        .round()
                        .clamp(0.0, st.img_w as f32) as i32;
                    let mut iy = ((y - st.fit_rect.top) as f32 / st.zoom)
                        .round()
                        .clamp(0.0, st.img_h as f32) as i32;
                    let shift = is_vk_down(VK_SHIFT.0);
                    match mode {
                        CropDragMode::NewSelection { start_x, start_y } => {
                            let sx = *start_x;
                            let sy = *start_y;
                            if shift {
                                let dx = ix - sx;
                                let dy = iy - sy;
                                let dir_x = if dx < 0 { -1 } else { 1 };
                                let dir_y = if dy < 0 { -1 } else { 1 };
                                let avail_x = if dir_x < 0 { sx } else { st.img_w - sx };
                                let avail_y = if dir_y < 0 { sy } else { st.img_h - sy };
                                let side = dx.abs().max(dy.abs()).min(avail_x).min(avail_y);
                                ix = sx + side * dir_x;
                                iy = sy + side * dir_y;
                            }
                            if let Some(ref mut crop) = st.crop {
                                crop.rect = normalize_rect(sx, sy, ix, iy);
                            }
                        }
                        CropDragMode::Move { last_x, last_y } => {
                            let dx = ix - *last_x;
                            let dy = iy - *last_y;
                            if dx != 0 || dy != 0 {
                                *last_x = ix;
                                *last_y = iy;
                                if let Some(ref mut crop) = st.crop {
                                    let cw = (crop.rect.right - crop.rect.left).max(4);
                                    let ch = (crop.rect.bottom - crop.rect.top).max(4);
                                    let nl = (crop.rect.left + dx).clamp(0, (st.img_w - cw).max(0));
                                    let nt = (crop.rect.top + dy).clamp(0, (st.img_h - ch).max(0));
                                    crop.rect = RECT {
                                        left: nl,
                                        top: nt,
                                        right: (nl + cw).min(st.img_w),
                                        bottom: (nt + ch).min(st.img_h),
                                    };
                                }
                            }
                        }
                        CropDragMode::Resize { handle, orig } => {
                            let hnd = *handle;
                            let base = *orig;
                            if shift
                                && matches!(
                                    hnd,
                                    ResizeHandle::NW
                                        | ResizeHandle::NE
                                        | ResizeHandle::SE
                                        | ResizeHandle::SW
                                )
                            {
                                let (ax, ay) = match hnd {
                                    ResizeHandle::NW => (base.right, base.bottom),
                                    ResizeHandle::NE => (base.left, base.bottom),
                                    ResizeHandle::SE => (base.left, base.top),
                                    ResizeHandle::SW => (base.right, base.top),
                                    _ => (base.left, base.top),
                                };
                                let dx = ix - ax;
                                let dy = iy - ay;
                                let max_side = dx.abs().max(dy.abs());
                                let sx = if dx < 0 { -1 } else { 1 };
                                let sy = if dy < 0 { -1 } else { 1 };
                                let avail_x = if sx < 0 { ax } else { st.img_w - ax };
                                let avail_y = if sy < 0 { ay } else { st.img_h - ay };
                                let side = max_side.min(avail_x).min(avail_y).max(4);
                                ix = ax + sx * side;
                                iy = ay + sy * side;
                            }
                            if let Some(ref mut crop) = st.crop {
                                crop.rect = apply_resize_handle(base, hnd, ix, iy, st.img_w, st.img_h);
                            }
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            st.drag = drag;
            LRESULT(0)
        }

        WM_LBUTTONDOWN => {
            let (need_capture, need_invalidate, deferred) = {
                let st = &mut *ptr;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                st.mouse_x = x;
                st.mouse_y = y;

                // 1. Toolbar / welcome card / zoom pill click
                if let Some(hit) = st.hit_test_toolbar(x, y) {
                    let mut next_deferred = DeferredModalAction::None;
                    match hit {
                        ToolbarHit::Tool(t) => {
                            st.commit_active_text(true);
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.exit_crop_mode();
                            st.exit_resize_bar();
                            st.tool = t;
                            st.recompute_layout();
                        }
                        ToolbarHit::CropToggle => {
                            st.exit_resize_bar();
                            st.toggle_crop_mode();
                        }
                        ToolbarHit::TransformToggle => {
                            st.toggle_resize_bar();
                        }
                        ToolbarHit::CropReset => {
                            st.reset_crop_rect();
                        }
                        ToolbarHit::CropCancel => {
                            st.exit_crop_mode();
                        }
                        ToolbarHit::CropApply => {
                            st.apply_crop(hwnd);
                        }
                        ToolbarHit::RotateCcw => {
                            st.apply_geometric_transform(hwnd, TransformOp::RotateCcw);
                        }
                        ToolbarHit::RotateCw => {
                            st.apply_geometric_transform(hwnd, TransformOp::RotateCw);
                        }
                        ToolbarHit::Rotate180 => {
                            st.apply_geometric_transform(hwnd, TransformOp::Rotate180);
                        }
                        ToolbarHit::FlipH => {
                            st.apply_geometric_transform(hwnd, TransformOp::FlipH);
                        }
                        ToolbarHit::FlipV => {
                            st.apply_geometric_transform(hwnd, TransformOp::FlipV);
                        }
                        ToolbarHit::ResizeWidthField => {
                            if let Some(ref mut rs) = st.resize {
                                rs.active_field = ResizeField::Width;
                            }
                        }
                        ToolbarHit::ResizeHeightField => {
                            if let Some(ref mut rs) = st.resize {
                                rs.active_field = ResizeField::Height;
                            }
                        }
                        ToolbarHit::ResizeLockAspect => {
                            if let Some(ref mut rs) = st.resize {
                                rs.lock_aspect = !rs.lock_aspect;
                                rs.sync_locked_counterpart();
                            }
                        }
                        ToolbarHit::ResizeScale(pct) => {
                            if let Some(ref mut rs) = st.resize {
                                rs.apply_scale_percent(pct);
                            }
                        }
                        ToolbarHit::ResizeApply => {
                            st.apply_resize_session(hwnd);
                        }
                        ToolbarHit::ResizeCancel => {
                            st.exit_resize_bar();
                        }
                        ToolbarHit::CutTransparentMode => {
                            st.cut_transparent = true;
                        }
                        ToolbarHit::CutColorMode => {
                            st.cut_transparent = false;
                        }
                        ToolbarHit::CutLiftSelection => {
                            let _ = st.lift_selection_into_floating();
                        }
                        ToolbarHit::FloatingCommit => {
                            let _ = st.commit_floating_layer();
                        }
                        ToolbarHit::Color(idx) => {
                            st.custom_color = None;
                            st.color_idx = idx;
                            let col = st.current_color();
                            if let Some(ref mut draft) = st.active_text {
                                if draft.color != col {
                                    draft.color = col;
                                    st.comp_dirty = true;
                                }
                            } else if let Some(sel) = st.selected_idx {
                                let will_change = st
                                    .annotations
                                    .get(sel)
                                    .map(|ann| ann.would_change_color(col))
                                    .unwrap_or(false);
                                if will_change {
                                    st.push_undo_snapshot();
                                    if let Some(ann) = st.annotations.get_mut(sel) {
                                        if ann.set_color(col) {
                                            st.comp_dirty = true;
                                        }
                                    }
                                }
                            }
                        }
                        ToolbarHit::Eyedropper => {
                            st.commit_active_text(true);
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.exit_crop_mode();
                            st.exit_resize_bar();
                            st.tool = Tool::Eyedropper;
                            st.recompute_layout();
                        }
                        ToolbarHit::ShapeFill => {
                            if let Some(sel) = st.selected_idx {
                                let next_fill = match st.annotations.get(sel) {
                                    Some(Annotation::Rect { fill, .. })
                                    | Some(Annotation::Ellipse { fill, .. }) => Some(fill.cycle()),
                                    _ => None,
                                };
                                if let Some(nf) = next_fill {
                                    st.push_undo_snapshot();
                                    if let Some(
                                        Annotation::Rect { fill, .. }
                                        | Annotation::Ellipse { fill, .. },
                                    ) = st.annotations.get_mut(sel)
                                    {
                                        *fill = nf;
                                    }
                                    st.shape_fill_mode = nf;
                                    st.comp_dirty = true;
                                } else {
                                    st.shape_fill_mode = st.shape_fill_mode.cycle();
                                }
                            } else {
                                st.shape_fill_mode = st.shape_fill_mode.cycle();
                            }
                        }
                        ToolbarHit::TextFont => {
                            let next_font = if let Some(ref mut draft) = st.active_text {
                                let nf = (draft.font_idx + 1) % TEXT_FONT_FACES.len();
                                draft.font_idx = nf;
                                st.comp_dirty = true;
                                nf
                            } else if let Some(sel) = st.selected_idx {
                                let cur = match st.annotations.get(sel) {
                                    Some(Annotation::Text { font_idx, .. }) => Some(*font_idx),
                                    _ => None,
                                };
                                if let Some(cf) = cur {
                                    let nf = (cf + 1) % TEXT_FONT_FACES.len();
                                    st.push_undo_snapshot();
                                    if let Some(Annotation::Text { font_idx, .. }) =
                                        st.annotations.get_mut(sel)
                                    {
                                        *font_idx = nf;
                                    }
                                    st.comp_dirty = true;
                                    nf
                                } else {
                                    (st.text_font_idx + 1) % TEXT_FONT_FACES.len()
                                }
                            } else {
                                (st.text_font_idx + 1) % TEXT_FONT_FACES.len()
                            };
                            st.text_font_idx = next_font;
                        }
                        ToolbarHit::TextBg => {
                            let next_bg = if let Some(ref mut draft) = st.active_text {
                                let nb = draft.bg_mode.cycle();
                                draft.bg_mode = nb;
                                st.comp_dirty = true;
                                nb
                            } else if let Some(sel) = st.selected_idx {
                                let cur = match st.annotations.get(sel) {
                                    Some(Annotation::Text { bg_mode, .. }) => Some(*bg_mode),
                                    _ => None,
                                };
                                if let Some(cb) = cur {
                                    let nb = cb.cycle();
                                    st.push_undo_snapshot();
                                    if let Some(Annotation::Text { bg_mode, .. }) =
                                        st.annotations.get_mut(sel)
                                    {
                                        *bg_mode = nb;
                                    }
                                    st.comp_dirty = true;
                                    nb
                                } else {
                                    st.text_bg_mode.cycle()
                                }
                            } else {
                                st.text_bg_mode.cycle()
                            };
                            st.text_bg_mode = next_bg;
                        }
                        ToolbarHit::Size(idx) => {
                            st.size_idx = idx;
                            if let Some(ref mut draft) = st.active_text {
                                if draft.size_idx != idx {
                                    draft.size_idx = idx;
                                    st.comp_dirty = true;
                                }
                            } else if let Some(sel) = st.selected_idx {
                                let will_change = st
                                    .annotations
                                    .get(sel)
                                    .map(|ann| ann.would_change_size_preset(idx))
                                    .unwrap_or(false);
                                if will_change {
                                    st.push_undo_snapshot();
                                    if let Some(ann) = st.annotations.get_mut(sel) {
                                        if ann.set_size_preset(idx) {
                                            st.comp_dirty = true;
                                        }
                                    }
                                }
                            }
                        }
                        ToolbarHit::OpenFile | ToolbarHit::WelcomeOpen => {
                            next_deferred = DeferredModalAction::OpenFile;
                        }
                        ToolbarHit::PasteClipboard | ToolbarHit::WelcomePaste => {
                            st.action_paste_from_clipboard(hwnd);
                        }
                        ToolbarHit::WelcomeBlank => {
                            st.dismiss_welcome();
                            st.recompute_layout();
                        }
                        ToolbarHit::Undo => {
                            st.undo();
                        }
                        ToolbarHit::Redo => {
                            st.redo();
                        }
                        ToolbarHit::Delete => {
                            st.delete_selected();
                        }
                        ToolbarHit::Copy => {
                            st.action_copy_to_clipboard(hwnd);
                        }
                        ToolbarHit::Save => {
                            next_deferred = st.action_save_overwrite(hwnd);
                        }
                        ToolbarHit::SaveAs => {
                            let sr = st.toolbar.save_split_rect;
                            next_deferred = DeferredModalAction::SaveMenu {
                                x: sr.right,
                                y: sr.bottom + st.s(2),
                            };
                        }
                        ToolbarHit::ZoomReset => {
                            if st.fit_mode {
                                let cx = (st.viewport_rect.left + st.viewport_rect.right) / 2;
                                let cy = (st.viewport_rect.top + st.viewport_rect.bottom) / 2;
                                st.zoom_at_point(cx, cy, 1.0);
                            } else {
                                st.reset_zoom_fit();
                            }
                        }
                    }
                    st.hovered_btn = st.hit_test_toolbar(x, y);
                    (false, true, next_deferred)
                } else if !pt_in_rect(st.viewport_rect, x, y) {
                    (false, false, DeferredModalAction::None)
                } else if st.space_down {
                    st.drag = DragOp::Pan {
                        last_x: x,
                        last_y: y,
                    };
                    (true, false, DeferredModalAction::None)
                } else if st.crop.is_some() {
                    let (ix_f, iy_f) = st.view_to_img(x, y);
                    let ix = ix_f.round() as i32;
                    let iy = iy_f.round() as i32;
                    if let Some(handle) = st.hit_test_crop_handle(x, y) {
                        let orig = st.crop.as_ref().map(|c| c.rect).unwrap_or_default();
                        st.drag = DragOp::CropDrag(CropDragMode::Resize { handle, orig });
                        (true, false, DeferredModalAction::None)
                    } else {
                        let crop_vr = st
                            .crop
                            .as_ref()
                            .map(|c| st.img_rect_to_view(c.rect))
                            .unwrap_or_default();
                        if pt_in_rect(crop_vr, x, y) && st.crop_is_subframe() {
                            st.drag = DragOp::CropDrag(CropDragMode::Move {
                                last_x: ix,
                                last_y: iy,
                            });
                            (true, false, DeferredModalAction::None)
                        } else {
                            if let Some(ref mut crop) = st.crop {
                                crop.rect = RECT {
                                    left: ix,
                                    top: iy,
                                    right: ix,
                                    bottom: iy,
                                };
                            }
                            st.drag = DragOp::CropDrag(CropDragMode::NewSelection {
                                start_x: ix,
                                start_y: iy,
                            });
                            (true, true, DeferredModalAction::None)
                        }
                    }
                } else {
                    st.commit_active_text(false);
                    st.exit_resize_bar();
                    if st.show_welcome {
                        st.dismiss_welcome();
                        st.recompute_layout();
                    }

                    // Active floating layer handles/body take precedence before tools/annotations
                    if let Some(handle) = st.hit_test_floating_handle(x, y) {
                        let orig_rect = st
                            .floating
                            .as_ref()
                            .map(|l| l.dest_rect)
                            .unwrap_or_default();
                        st.drag = DragOp::ResizeFloating {
                            handle,
                            orig_rect,
                            snapshot_pushed: false,
                        };
                        (true, false, DeferredModalAction::None)
                    } else if st.hit_test_floating_body(x, y) {
                        let (ix_f, iy_f) = st.view_to_img_unclamped(x, y);
                        st.drag = DragOp::MoveFloating {
                            last_img_x: ix_f.round() as i32,
                            last_img_y: iy_f.round() as i32,
                            snapshot_pushed: false,
                        };
                        (true, false, DeferredModalAction::None)
                    } else {
                        // Clicking outside active floating layer commits it cleanly before proceeding
                        if st.floating.is_some() {
                            let _ = st.commit_floating_layer();
                        }

                        if let (Some(ep), Some(idx)) =
                            (st.hit_test_selected_endpoint(x, y), st.selected_idx)
                        {
                            st.drag = DragOp::MoveEndpoint {
                                index: idx,
                                endpoint: ep,
                                snapshot_pushed: false,
                            };
                            (true, false, DeferredModalAction::None)
                        } else if let (Some(handle), Some(idx)) =
                            (st.hit_test_selected_rect_handle(x, y), st.selected_idx)
                        {
                            let orig = match st.annotations.get(idx) {
                                Some(Annotation::Rect { rect, .. })
                                | Some(Annotation::Ellipse { rect, .. })
                                | Some(Annotation::Blur { rect, .. }) => *rect,
                                _ => RECT::default(),
                            };
                            st.drag = DragOp::ResizeRect {
                                index: idx,
                                handle,
                                orig_rect: orig,
                                snapshot_pushed: false,
                            };
                            (true, false, DeferredModalAction::None)
                        } else if !pt_in_rect(st.fit_rect, x, y) {
                            st.selected_idx = None;
                            st.selection_rect = None;
                            st.recompute_layout();
                            (false, true, DeferredModalAction::None)
                        } else {
                            let (ix, iy) = st.view_to_img(x, y);
                            match st.tool {
                                Tool::Cutout => {
                                    st.selected_idx = None;
                                    if st.hit_test_selection_body(x, y)
                                        && st.lift_selection_into_floating()
                                    {
                                        let (ix_u, iy_u) = st.view_to_img_unclamped(x, y);
                                        st.drag = DragOp::MoveFloating {
                                            last_img_x: ix_u.round() as i32,
                                            last_img_y: iy_u.round() as i32,
                                            snapshot_pushed: true,
                                        };
                                        (true, true, DeferredModalAction::None)
                                    } else {
                                        let ix_i = ix.round() as i32;
                                        let iy_i = iy.round() as i32;
                                        st.selection_rect = Some(RECT {
                                            left: ix_i,
                                            top: iy_i,
                                            right: ix_i,
                                            bottom: iy_i,
                                        });
                                        st.drag = DragOp::Marquee {
                                            start_x: ix_i,
                                            start_y: iy_i,
                                        };
                                        (true, true, DeferredModalAction::None)
                                    }
                                }
                                Tool::Select => {
                                    st.selection_rect = None;
                                    let cap = if let Some(idx) = st.hit_test_annotation(ix, iy) {
                                        st.selected_idx = Some(idx);
                                        st.drag = DragOp::MoveSelected {
                                            index: idx,
                                            last_img_x: ix,
                                            last_img_y: iy,
                                            snapshot_pushed: false,
                                        };
                                        true
                                    } else {
                                        st.selected_idx = None;
                                        false
                                    };
                                    st.recompute_layout();
                                    (cap, true, DeferredModalAction::None)
                                }
                                Tool::Text => {
                                    st.selection_rect = None;
                                    let existing_text = st.hit_test_annotation(ix, iy).filter(|&idx| {
                                        matches!(st.annotations.get(idx), Some(Annotation::Text { .. }))
                                    });
                                    if let Some(idx) = existing_text {
                                        st.selected_idx = Some(idx);
                                        st.drag = DragOp::MoveSelected {
                                            index: idx,
                                            last_img_x: ix,
                                            last_img_y: iy,
                                            snapshot_pushed: false,
                                        };
                                        st.recompute_layout();
                                        (true, true, DeferredModalAction::None)
                                    } else {
                                        st.selected_idx = None;
                                        st.active_text = Some(ActiveTextDraft {
                                            x: ix.round() as i32,
                                            y: iy.round() as i32,
                                            text: String::new(),
                                            color: st.current_color(),
                                            size_idx: st.size_idx,
                                            font_idx: st.text_font_idx,
                                            bg_mode: st.text_bg_mode,
                                            editing_index: None,
                                            original_backup: None,
                                        });
                                        st.comp_dirty = true;
                                        st.recompute_layout();
                                        (false, true, DeferredModalAction::None)
                                    }
                                }
                                Tool::Step => {
                                    st.selection_rect = None;
                                    st.push_undo_snapshot();
                                    let num = st.next_step_num;
                                    st.next_step_num = st.next_step_num.saturating_add(1);
                                    st.annotations.push(Annotation::Step {
                                        cx: ix.round() as i32,
                                        cy: iy.round() as i32,
                                        number: num,
                                        color: st.current_color(),
                                        radius: STEP_RADII[st.size_idx.min(2)],
                                    });
                                    st.selected_idx = Some(st.annotations.len() - 1);
                                    st.comp_dirty = true;
                                    st.recompute_layout();
                                    (false, true, DeferredModalAction::None)
                                }
                                Tool::Eyedropper => {
                                    let px_x = (ix.floor() as i32).clamp(0, (st.img_w - 1).max(0));
                                    let px_y = (iy.floor() as i32).clamp(0, (st.img_h - 1).max(0));
                                    if st.comp_dirty && st.needs_composite(false) {
                                        st.rebuild_composite(false);
                                    }
                                    let use_comp = st.needs_composite(false)
                                        && st.comp_canvas.width == st.img_w
                                        && st.comp_canvas.height == st.img_h
                                        && st.comp_canvas.pixels.len()
                                            >= (st.img_w.max(0) as usize)
                                                .saturating_mul(st.img_h.max(0) as usize);
                                    let sampled = if use_comp {
                                        sample_argb_colorref(
                                            &st.comp_canvas.pixels,
                                            st.img_w,
                                            st.img_h,
                                            px_x,
                                            px_y,
                                        )
                                    } else {
                                        sample_argb_colorref(
                                            &st.base_pixels,
                                            st.img_w,
                                            st.img_h,
                                            px_x,
                                            px_y,
                                        )
                                    };
                                    if let Some(col) = sampled {
                                        st.custom_color = Some(col);
                                        if let Some(sel) = st.selected_idx {
                                            let will_change = st
                                                .annotations
                                                .get(sel)
                                                .map(|ann| ann.would_change_color(col))
                                                .unwrap_or(false);
                                            if will_change {
                                                st.push_undo_snapshot();
                                                if let Some(ann) = st.annotations.get_mut(sel) {
                                                    if ann.set_color(col) {
                                                        st.comp_dirty = true;
                                                    }
                                                }
                                            }
                                        }
                                        let r = col.0 & 0xFF;
                                        let g = (col.0 >> 8) & 0xFF;
                                        let b = (col.0 >> 16) & 0xFF;
                                        st.set_status(
                                            hwnd,
                                            format!("Выбран цвет #{r:02X}{g:02X}{b:02X}"),
                                            true,
                                        );
                                    }
                                    (false, true, DeferredModalAction::None)
                                }
                                Tool::Arrow
                                | Tool::Line
                                | Tool::Rect
                                | Tool::Ellipse
                                | Tool::Blur
                                | Tool::Pen
                                | Tool::Highlighter => {
                                    st.selection_rect = None;
                                    let col = st.current_color();
                                    let stroke = STROKE_SIZES[st.size_idx.min(2)];
                                    let draft = match st.tool {
                                        Tool::Arrow => Annotation::Arrow {
                                            x0: ix,
                                            y0: iy,
                                            x1: ix,
                                            y1: iy,
                                            color: col,
                                            thickness: stroke,
                                        },
                                        Tool::Line => Annotation::Line {
                                            x0: ix,
                                            y0: iy,
                                            x1: ix,
                                            y1: iy,
                                            color: col,
                                            thickness: stroke,
                                        },
                                        Tool::Rect => Annotation::Rect {
                                            rect: normalize_rect(
                                                ix.round() as i32,
                                                iy.round() as i32,
                                                ix.round() as i32,
                                                iy.round() as i32,
                                            ),
                                            color: col,
                                            thickness: stroke,
                                            fill: st.shape_fill_mode,
                                        },
                                        Tool::Ellipse => Annotation::Ellipse {
                                            rect: normalize_rect(
                                                ix.round() as i32,
                                                iy.round() as i32,
                                                ix.round() as i32,
                                                iy.round() as i32,
                                            ),
                                            color: col,
                                            thickness: stroke,
                                            fill: st.shape_fill_mode,
                                        },
                                        Tool::Blur => Annotation::Blur {
                                            rect: normalize_rect(
                                                ix.round() as i32,
                                                iy.round() as i32,
                                                ix.round() as i32,
                                                iy.round() as i32,
                                            ),
                                            block_size: BLUR_BLOCKS[st.size_idx.min(2)],
                                        },
                                        Tool::Pen => Annotation::Pen {
                                            points: vec![(ix, iy)],
                                            color: col,
                                            thickness: stroke,
                                        },
                                        Tool::Highlighter => Annotation::Highlighter {
                                            points: vec![(ix, iy)],
                                            color: col,
                                            thickness: HIGHLIGHTER_SIZES[st.size_idx.min(2)],
                                        },
                                        _ => unreachable!(),
                                    };
                                    st.selected_idx = None;
                                    st.drag = DragOp::Drawing {
                                        start_x: ix,
                                        start_y: iy,
                                        draft,
                                    };
                                    if st.d2d_disabled {
                                        st.comp_dirty = true;
                                    }
                                    st.recompute_layout();
                                    (true, true, DeferredModalAction::None)
                                }
                            }
                        }
                    }
                }
            };
            if need_capture {
                SetCapture(hwnd);
            }
            if !matches!(deferred, DeferredModalAction::None | DeferredModalAction::Destroy) {
                (*ptr).space_down = false;
            }
            if need_invalidate {
                let _ = InvalidateRect(hwnd, None, false);
            }
            execute_deferred_modal(hwnd, deferred);
            LRESULT(0)
        }

        WM_LBUTTONDBLCLK => {
            let (need_release, need_invalidate) = {
                let st = &mut *ptr;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if let Some(ref crop) = st.crop {
                    let crop_vr = st.img_rect_to_view(crop.rect);
                    if pt_in_rect(crop_vr, x, y) {
                        st.apply_crop(hwnd);
                        (false, true)
                    } else {
                        (false, false)
                    }
                } else if st.floating.is_some() && st.hit_test_floating_body(x, y) {
                    let _ = st.commit_floating_layer();
                    (false, true)
                } else if pt_in_rect(st.fit_rect, x, y) {
                    let (ix, iy) = st.view_to_img(x, y);
                    if let Some(idx) = st.hit_test_annotation(ix, iy) {
                        if let Some(orig @ Annotation::Text { .. }) =
                            st.annotations.get(idx).cloned()
                        {
                            if let Annotation::Text {
                                x: tx,
                                y: ty,
                                ref text,
                                color: col,
                                size_idx,
                                font_idx,
                                bg_mode,
                                ..
                            } = orig
                            {
                                st.drag = DragOp::None;
                                st.active_text = Some(ActiveTextDraft {
                                    x: tx,
                                    y: ty,
                                    text: text.clone(),
                                    color: col,
                                    size_idx,
                                    font_idx,
                                    bg_mode,
                                    editing_index: Some(idx),
                                    original_backup: Some(orig),
                                });
                                st.selected_idx = Some(idx);
                                st.comp_dirty = true;
                                st.recompute_layout();
                                (true, true)
                            } else {
                                (false, false)
                            }
                        } else {
                            (false, false)
                        }
                    } else {
                        (false, false)
                    }
                } else {
                    (false, false)
                }
            };
            if need_release {
                let _ = ReleaseCapture();
            }
            if need_invalidate {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_LBUTTONUP => {
            let prev_drag = std::mem::replace(&mut (*ptr).drag, DragOp::None);
            if !matches!(prev_drag, DragOp::None) {
                let _ = ReleaseCapture();
            }
            match prev_drag {
                DragOp::Marquee { .. } => {
                    let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
                    if !ptr_now.is_null() {
                        let st = &mut *ptr_now;
                        if let Some(sel) = st.selection_rect {
                            let c = clamp_crop_rect(sel, st.img_w, st.img_h);
                            if (sel.right - sel.left) < 4 || (sel.bottom - sel.top) < 4 {
                                st.selection_rect = None;
                            } else {
                                st.selection_rect = Some(c);
                            }
                        }
                        st.recompute_layout();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::Drawing { draft, .. } => {
                    let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
                    if !ptr_now.is_null() {
                        let st = &mut *ptr_now;
                        let valid = match &draft {
                            Annotation::Arrow { x0, y0, x1, y1, .. }
                            | Annotation::Line { x0, y0, x1, y1, .. } => {
                                (x1 - x0).hypot(y1 - y0) >= 3.0
                            }
                            Annotation::Rect { rect, .. }
                            | Annotation::Ellipse { rect, .. }
                            | Annotation::Blur { rect, .. } => {
                                (rect.right - rect.left) >= 3 && (rect.bottom - rect.top) >= 3
                            }
                            Annotation::Pen { points, .. }
                            | Annotation::Highlighter { points, .. } => !points.is_empty(),
                            _ => true,
                        };
                        if valid {
                            st.push_undo_snapshot();
                            st.annotations.push(draft);
                            st.selected_idx = Some(st.annotations.len() - 1);
                            st.recompute_layout();
                            st.comp_dirty = true;
                        } else if st.d2d_disabled {
                            st.comp_dirty = true;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::CropDrag(CropDragMode::NewSelection { .. }) => {
                    let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
                    if !ptr_now.is_null() {
                        let st = &mut *ptr_now;
                        let img_w = st.img_w;
                        let img_h = st.img_h;
                        if let Some(ref mut crop) = st.crop {
                            if (crop.rect.right - crop.rect.left) < 4
                                || (crop.rect.bottom - crop.rect.top) < 4
                            {
                                crop.rect = RECT {
                                    left: 0,
                                    top: 0,
                                    right: img_w.max(1),
                                    bottom: img_h.max(1),
                                };
                            } else {
                                crop.rect = clamp_crop_rect(crop.rect, img_w, img_h);
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }

        WM_RBUTTONDOWN => {
            let release_cap = {
                let st = &mut *ptr;
                if cancel_active_drag(st) {
                    true
                } else {
                    if st.crop.is_some() {
                        st.exit_crop_mode();
                    } else if st.resize.is_some() {
                        st.exit_resize_bar();
                    } else if st.active_text.is_some() {
                        st.cancel_active_text();
                    } else if st.floating.is_some() {
                        let _ = st.commit_floating_layer();
                    } else if st.selection_rect.take().is_some() {
                        st.recompute_layout();
                    } else if st.tool != Tool::Select {
                        st.tool = Tool::Select;
                        st.recompute_layout();
                    } else if st.selected_idx.take().is_some() {
                        st.recompute_layout();
                    }
                    false
                }
            };
            if release_cap {
                let _ = ReleaseCapture();
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }

        WM_CHAR => {
            let st = &mut *ptr;
            if let Some(ref mut draft) = st.active_text {
                let code = wparam.0 as u32;
                if let Some(ch) = char::from_u32(code) {
                    if !ch.is_control() && draft.text.chars().count() < 160 {
                        draft.text.push(ch);
                        st.comp_dirty = true;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            } else if let Some(ref mut rs) = st.resize {
                let code = wparam.0 as u32;
                if let Some(ch) = char::from_u32(code) {
                    if ch.is_ascii_digit() {
                        rs.push_digit(ch);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            LRESULT(0)
        }

        WM_KEYUP => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            if vk == VK_SPACE.0 {
                let st = &mut *ptr;
                st.space_down = false;
            }
            LRESULT(0)
        }

        WM_KEYDOWN => {
            let (need_release_cap, deferred) = {
                let st = &mut *ptr;
                let vk = (wparam.0 & 0xFFFF) as u16;
                let ctrl = is_vk_down(VK_CONTROL.0);
                let shift = is_vk_down(VK_SHIFT.0);

                if st.active_text.is_some() {
                    if vk == VK_RETURN.0 {
                        st.commit_active_text(true);
                        let _ = InvalidateRect(hwnd, None, false);
                    } else if vk == VK_ESCAPE.0 {
                        st.cancel_active_text();
                        let _ = InvalidateRect(hwnd, None, false);
                    } else if vk == VK_BACK.0 {
                        if let Some(ref mut draft) = st.active_text {
                            draft.text.pop();
                            st.comp_dirty = true;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    (false, DeferredModalAction::None)
                } else if vk == VK_ESCAPE.0 && cancel_active_drag(st) {
                    let _ = InvalidateRect(hwnd, None, false);
                    (true, DeferredModalAction::None)
                } else if vk == VK_SPACE.0 && !ctrl {
                    st.space_down = true;
                    (false, DeferredModalAction::None)
                } else if ctrl {
                    let d = match vk {
                        0x5A => {
                            if shift {
                                st.redo();
                            } else {
                                st.undo();
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x59 => {
                            st.redo();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x53 => {
                            if shift {
                                DeferredModalAction::SaveAs
                            } else {
                                st.action_save_overwrite(hwnd)
                            }
                        }
                        0x4F => DeferredModalAction::OpenFile,
                        0x43 => {
                            st.action_copy_to_clipboard(hwnd);
                            DeferredModalAction::None
                        }
                        0x58 => {
                            st.action_cut_to_clipboard(hwnd);
                            DeferredModalAction::None
                        }
                        0x56 => {
                            st.action_paste_from_clipboard(hwnd);
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x30 => {
                            st.reset_zoom_fit();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x31 => {
                            let cx = (st.viewport_rect.left + st.viewport_rect.right) / 2;
                            let cy = (st.viewport_rect.top + st.viewport_rect.bottom) / 2;
                            st.zoom_at_point(cx, cy, 1.0);
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        v if v == VK_OEM_PLUS.0 => {
                            let cx = (st.viewport_rect.left + st.viewport_rect.right) / 2;
                            let cy = (st.viewport_rect.top + st.viewport_rect.bottom) / 2;
                            st.zoom_at_point(cx, cy, st.zoom * 1.25);
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        v if v == VK_OEM_MINUS.0 => {
                            let cx = (st.viewport_rect.left + st.viewport_rect.right) / 2;
                            let cy = (st.viewport_rect.top + st.viewport_rect.bottom) / 2;
                            st.zoom_at_point(cx, cy, st.zoom / 1.25);
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x52 => {
                            // Ctrl+R: Rotate 90 CW; Ctrl+Shift+R: Rotate 90 CCW; Ctrl+Alt+R: Toggle Resize bar
                            let alt = is_vk_down(VK_MENU.0);
                            if alt {
                                st.toggle_resize_bar();
                            } else if shift {
                                st.apply_geometric_transform(hwnd, TransformOp::RotateCcw);
                            } else {
                                st.apply_geometric_transform(hwnd, TransformOp::RotateCw);
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        _ => DeferredModalAction::None,
                    };
                    (false, d)
                } else if st.resize.is_some() {
                    match vk {
                        v if v == VK_RETURN.0 => {
                            st.apply_resize_session(hwnd);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        v if v == VK_ESCAPE.0 => {
                            st.exit_resize_bar();
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        v if v == VK_BACK.0 => {
                            if let Some(ref mut rs) = st.resize {
                                rs.backspace();
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        v if v == VK_DELETE.0 => {
                            if let Some(ref mut rs) = st.resize {
                                rs.clear_active_field();
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        v if v == VK_TAB.0 => {
                            if let Some(ref mut rs) = st.resize {
                                rs.active_field = match rs.active_field {
                                    ResizeField::Width => ResizeField::Height,
                                    ResizeField::Height => ResizeField::Width,
                                };
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        _ => {}
                    }
                    (false, DeferredModalAction::None)
                } else if st.crop.is_some() {
                    let mut release = false;
                    match vk {
                        v if v == VK_RETURN.0 => {
                            release = !matches!(st.drag, DragOp::None);
                            st.apply_crop(hwnd);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        v if v == VK_ESCAPE.0 || v == 0x43 => {
                            release = !matches!(st.drag, DragOp::None);
                            st.exit_crop_mode();
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        _ => {}
                    }
                    (release, DeferredModalAction::None)
                } else {
                    let step_px = if shift { 10 } else { 1 };
                    let d = match vk {
                        v if v == VK_RETURN.0 => {
                            if st.floating.is_some() {
                                let _ = st.commit_floating_layer();
                                let _ = InvalidateRect(hwnd, None, false);
                            } else if st.selection_rect.is_some() {
                                let _ = st.lift_selection_into_floating();
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            DeferredModalAction::None
                        }
                        v if v == VK_LEFT.0 || v == VK_RIGHT.0 || v == VK_UP.0 || v == VK_DOWN.0 => {
                            let (dx, dy) = if v == VK_LEFT.0 {
                                (-step_px, 0)
                            } else if v == VK_RIGHT.0 {
                                (step_px, 0)
                            } else if v == VK_UP.0 {
                                (0, -step_px)
                            } else {
                                (0, step_px)
                            };
                            if st.floating.is_some() {
                                if st.nudge_floating_layer(dx, dy, true) {
                                    let _ = InvalidateRect(hwnd, None, false);
                                }
                            } else if st.selection_rect.is_some()
                                && st.lift_selection_into_floating()
                            {
                                let _ = st.nudge_floating_layer(dx, dy, false);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            DeferredModalAction::None
                        }
                        v if v == VK_DELETE.0 || v == VK_BACK.0 => {
                            if st.delete_selected() {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            DeferredModalAction::None
                        }
                        v if v == VK_ESCAPE.0 => {
                            if st.selection_rect.take().is_some() {
                                st.recompute_layout();
                                let _ = InvalidateRect(hwnd, None, false);
                                DeferredModalAction::None
                            } else if st.floating.is_some() {
                                let _ = st.commit_floating_layer();
                                let _ = InvalidateRect(hwnd, None, false);
                                DeferredModalAction::None
                            } else if st.selected_idx.take().is_some() {
                                st.recompute_layout();
                                let _ = InvalidateRect(hwnd, None, false);
                                DeferredModalAction::None
                            } else if st.tool != Tool::Select {
                                st.tool = Tool::Select;
                                st.recompute_layout();
                                let _ = InvalidateRect(hwnd, None, false);
                                DeferredModalAction::None
                            } else {
                                DeferredModalAction::Destroy
                            }
                        }
                        0x43 => {
                            st.enter_crop_mode();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x4D => {
                            st.commit_floating_layer();
                            st.tool = Tool::Cutout;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x56 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Select;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x41 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Arrow;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x4C => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Line;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x52 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Rect;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x45 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Ellipse;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x54 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Text;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x50 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Pen;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x48 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Highlighter;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x42 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Blur;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x4E => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Step;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x49 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Eyedropper;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        _ => DeferredModalAction::None,
                    };
                    (false, d)
                }
            };
            if need_release_cap {
                let _ = ReleaseCapture();
            }
            if !matches!(deferred, DeferredModalAction::None | DeferredModalAction::Destroy) {
                let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
                if !ptr_now.is_null() {
                    (*ptr_now).space_down = false;
                }
            }
            execute_deferred_modal(hwnd, deferred);
            LRESULT(0)
        }

        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                let had_drag = {
                    let st = &mut *ptr;
                    st.space_down = false;
                    st.hovered_btn = None;
                    let d = !matches!(st.drag, DragOp::None);
                    if d {
                        st.drag = DragOp::None;
                        st.comp_dirty = true;
                    }
                    d
                };
                if had_drag {
                    let _ = ReleaseCapture();
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_CAPTURECHANGED => {
            let st = &mut *ptr;
            if !matches!(st.drag, DragOp::None) {
                st.drag = DragOp::None;
                st.comp_dirty = true;
                let _ = InvalidateRect(hwnd, None, false);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_CLOSE => {
            let prompt_name = {
                let st = &*ptr;
                if st.dirty_since_save && !st.show_welcome {
                    Some(st.file_name.clone())
                } else {
                    None
                }
            };
            let should_close = match prompt_name {
                Some(name) => crate::ui_common::dialog::confirm_destructive(
                    hwnd,
                    "Несохранённые изменения",
                    &format!(
                        "В файле «{}» есть несохранённые изменения. Закрыть редактор без сохранения?",
                        name
                    ),
                    "Закрыть без сохранения",
                ),
                None => true,
            };
            if should_close {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }

        WM_DESTROY => {
            clear_window_app_user_model_id(hwnd);
            let _ = KillTimer(hwnd, STATUS_TIMER_ID);
            PostQuitMessage(0);
            LRESULT(0)
        }

        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            LRESULT(0)
        }

        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(windows)]
unsafe fn read_dropped_image_path(hdrop: usize) -> Option<PathBuf> {
    let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
    if count == 0 {
        DragFinish(hdrop);
        return None;
    }
    let limit = count.min(32);
    let mut first_path: Option<PathBuf> = None;
    let mut matched_image: Option<PathBuf> = None;
    for i in 0..limit {
        let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
        if len == 0 || len >= 32_768 {
            continue;
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
        if copied == 0 {
            continue;
        }
        let p = PathBuf::from(String::from_utf16_lossy(&buf[..copied as usize]));
        if io::is_supported_image_extension(&p) {
            matched_image = Some(p);
            break;
        }
        if first_path.is_none() {
            first_path = Some(p);
        }
    }
    DragFinish(hdrop);
    matched_image.or(first_path)
}
