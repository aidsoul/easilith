use crate::config::{AppConfig, SnapMouseAction};
use crate::hooks::{self, HookEvent, WM_APP_SNAP_OPEN_MENU};
use crate::ipc;
use crate::monitors::{
    enumerate_monitors_fast, get_monitor_at_point, get_window_dpi, hmonitor_for_window,
};
use crate::ui_common::{
    apply_dark_dwm_frame_colors, create_ui_font, draw_text_line, pt_in_rect, ui_font_face,
    unpack_lparam_coords, Canvas, COL_ACCENT, COL_BTN_PRESS, COL_DANGER_BG, COL_DIVIDER,
    COL_MENU_BG, COL_MENU_BORDER, COL_ROW_HOVER, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
};
use crate::window_filter::{
    self, is_valid_target_window, WinEventSubscription, SUB_WINDOW_SNAP,
};
use crate::window_ops::{
    find_topmost_valid_window, get_accurate_window_rect, get_shadow_border_margins,
    is_window_responsive, try_get_synced_shadow_margins,
};
use crossbeam_channel::Sender;
use std::cell::RefCell;
use std::collections::HashSet;
#[cfg(windows)]
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{
    atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU8, Ordering},
    Arc, RwLock,
};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{
    BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, InvalidateRect, SelectObject, SetBkMode, SetDIBitsToDevice, BITMAPINFO,
    BITMAPINFOHEADER, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, HBRUSH, HDC, HFONT, HMONITOR, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SHIFT,
    VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow,
    EnumWindows, GetAncestor, GetClientRect, GetForegroundWindow, GetLayeredWindowAttributes,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsZoomed, LoadCursorW, PostMessageW, RegisterClassW, SendMessageTimeoutW,
    SetCursor, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WindowFromPoint,
    ASFW_ANY, EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART,
    GA_ROOT, GWLP_USERDATA, GWL_EXSTYLE, GWL_STYLE, HCURSOR, HTCLIENT, IDC_ARROW, IDC_HAND,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, OBJID_WINDOW, SMTO_ABORTIFHUNG, SMTO_BLOCK,
    SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_MAXIMIZE, SW_RESTORE,
    SW_SHOW, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_PAINT, WM_SETCURSOR,
    WNDCLASSW, WS_CAPTION, WS_CLIPCHILDREN, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_THICKFRAME,
};

const WS_EX_NOREDIRECTIONBITMAP_FLAG: isize = 0x0020_0000;

#[cfg(windows)]
#[repr(C)]
struct RawGuiThreadInfo {
    cb_size: u32,
    flags: u32,
    hwnd_active: *mut c_void,
    hwnd_focus: *mut c_void,
    hwnd_capture: *mut c_void,
    hwnd_menu_owner: *mut c_void,
    hwnd_move_size: *mut c_void,
    hwnd_caret: *mut c_void,
    rc_caret: RECT,
}

#[cfg(windows)]
const GUI_INMOVESIZE_FLAG: u32 = 0x0000_0002;

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn GetGUIThreadInfo(id_thread: u32, pgui: *mut RawGuiThreadInfo) -> i32;
}

/// Returns `Some(true)` if `tid` is confirmed inside a native Win32 modal move/size loop,
/// `Some(false)` if confirmed NOT in a move/size loop, or `None` if unavailable.
fn is_thread_in_movesize(tid: u32) -> Option<bool> {
    if tid == 0 {
        return None;
    }
    #[cfg(windows)]
    unsafe {
        let mut gti = RawGuiThreadInfo {
            cb_size: size_of::<RawGuiThreadInfo>() as u32,
            flags: 0,
            hwnd_active: std::ptr::null_mut(),
            hwnd_focus: std::ptr::null_mut(),
            hwnd_capture: std::ptr::null_mut(),
            hwnd_menu_owner: std::ptr::null_mut(),
            hwnd_move_size: std::ptr::null_mut(),
            hwnd_caret: std::ptr::null_mut(),
            rc_caret: RECT::default(),
        };
        if GetGUIThreadInfo(tid, &mut gti) != 0 {
            return Some((gti.flags & GUI_INMOVESIZE_FLAG) != 0);
        }
    }
    None
}

const MAX_SNAP_SIBLINGS: usize = 64;

static SNAP_ENABLED: AtomicBool = AtomicBool::new(false);
static SNAP_DISTANCE_PX: AtomicU8 = AtomicU8::new(10);
static SNAP_TO_SCREEN: AtomicBool = AtomicBool::new(true);
static SNAP_TO_WINDOWS: AtomicBool = AtomicBool::new(true);
static SNAP_SHIFT_BYPASS: AtomicBool = AtomicBool::new(true);

static MENU_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
static ACTIVE_SNAP_MENU_HWND: AtomicIsize = AtomicIsize::new(0);
static PENDING_MENU_HWND: AtomicIsize = AtomicIsize::new(0);
static PENDING_MENU_X: AtomicI32 = AtomicI32::new(0);
static PENDING_MENU_Y: AtomicI32 = AtomicI32::new(0);

/// Synchronizes lock-free AutoSnap parameters from `AppConfig` (called on startup and reconcile).
pub fn sync_window_snap_config(cfg: &AppConfig) {
    SNAP_ENABLED.store(
        cfg.enable_window_snap_module && cfg.window_snap_enabled,
        Ordering::Release,
    );
    SNAP_DISTANCE_PX.store(cfg.window_snap_distance_px.clamp(4, 32), Ordering::Relaxed);
    SNAP_TO_SCREEN.store(cfg.window_snap_to_screen, Ordering::Relaxed);
    SNAP_TO_WINDOWS.store(cfg.window_snap_to_windows, Ordering::Relaxed);
    SNAP_SHIFT_BYPASS.store(cfg.window_snap_shift_bypass, Ordering::Relaxed);
}

#[inline]
pub fn is_auto_snap_enabled() -> bool {
    SNAP_ENABLED.load(Ordering::Acquire)
        && (SNAP_TO_SCREEN.load(Ordering::Relaxed) || SNAP_TO_WINDOWS.load(Ordering::Relaxed))
}

#[inline]
fn is_shift_bypass_active() -> bool {
    if !SNAP_SHIFT_BYPASS.load(Ordering::Relaxed) {
        return false;
    }
    // SAFETY: Read-only async key state check for VK_SHIFT.
    unsafe { (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 }
}

/// Resolves the validated top-level window directly beneath screen coordinates `(x, y)`.
pub fn target_window_at_point(x: i32, y: i32) -> Option<HWND> {
    // SAFETY: Queries top-level ancestor of the window at `(x, y)` and validates it.
    unsafe {
        let raw = WindowFromPoint(POINT { x, y });
        if raw.0.is_null() {
            return None;
        }
        let root = GetAncestor(raw, GA_ROOT);
        let target = if root.0.is_null() { raw } else { root };
        if is_valid_target_window(target) {
            Some(target)
        } else {
            None
        }
    }
}

/// Posts a request to the daemon's main UI thread to open the on-demand `EasilithSnapActionMenu`
/// for `target_hwnd` anchored at `(anchor_x, anchor_y)`.
pub fn request_open_action_menu(
    daemon_hwnd_raw: isize,
    target_hwnd: HWND,
    anchor_x: i32,
    anchor_y: i32,
) {
    if daemon_hwnd_raw == 0 || !is_valid_target_window(target_hwnd) {
        return;
    }
    PENDING_MENU_HWND.store(target_hwnd.0 as isize, Ordering::Release);
    PENDING_MENU_X.store(anchor_x, Ordering::Relaxed);
    PENDING_MENU_Y.store(anchor_y, Ordering::Relaxed);
    // SAFETY: Posts a custom WM_APP message to the daemon's HWND_MESSAGE window.
    unsafe {
        let _ = PostMessageW(
            HWND(daemon_hwnd_raw as *mut _),
            WM_APP_SNAP_OPEN_MENU,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

// ============================================================================
// Ephemeral SnapCache & Pure-Geometry Snap Engine
// ============================================================================

#[derive(Debug, Default)]
pub struct SnapCache {
    /// All active monitor work areas (always populated for off-screen reachability safety).
    all_work_rects: Vec<RECT>,
    /// Monitor work areas eligible for edge snapping (empty when `snap_to_screen == false`).
    work_rects: Vec<RECT>,
    sibling_rects: Vec<RECT>,
}

struct SiblingCollectCtx {
    target: HWND,
    rects: Vec<RECT>,
}

impl SnapCache {
    /// Collects monitor work areas and visible unoccluded sibling window rects once at move/resize
    /// start, using `DWMWA_EXTENDED_FRAME_BOUNDS` so invisible Windows 10/11 shadows never create gaps.
    pub fn collect(target: HWND, include_screen: bool, include_windows: bool) -> Self {
        let all_work_rects: Vec<RECT> = enumerate_monitors_fast()
            .into_iter()
            .map(|m| m.rc_work)
            .collect();
        let work_rects = if include_screen {
            all_work_rects.clone()
        } else {
            Vec::new()
        };

        let sibling_rects = if include_windows {
            let mut ctx = SiblingCollectCtx {
                target,
                rects: Vec::with_capacity(24),
            };
            // SAFETY: EnumWindows invokes `collect_sibling_enum_proc` synchronously in top-to-bottom Z-order.
            unsafe {
                let _ = EnumWindows(
                    Some(collect_sibling_enum_proc),
                    LPARAM(&mut ctx as *mut SiblingCollectCtx as isize),
                );
            }
            ctx.rects
        } else {
            Vec::new()
        };

        Self {
            all_work_rects,
            work_rects,
            sibling_rects,
        }
    }
}

unsafe extern "system" fn collect_sibling_enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 == 0 {
        return BOOL::from(false);
    }
    let ctx = &mut *(lparam.0 as *mut SiblingCollectCtx);
    if ctx.rects.len() >= MAX_SNAP_SIBLINGS {
        return BOOL::from(false);
    }

    if hwnd == ctx.target || !is_valid_target_window(hwnd) || IsIconic(hwnd).as_bool() {
        return BOOL::from(true);
    }

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (ex_style
        & ((WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0) as isize))
        != 0
    {
        return BOOL::from(true);
    }

    // Skip invisible layered windows (alpha == 0) such as NVIDIA/Discord/Steam overlays that
    // otherwise cover the entire monitor in Z-order and occlude every real window below them.
    if (ex_style & (WS_EX_LAYERED.0 as isize)) != 0 {
        let mut alpha: u8 = 255;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        if GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok()
            && (flags.0 & LWA_ALPHA.0) != 0
            && alpha == 0
        {
            return BOOL::from(true);
        }
    }

    // Skip phantom frameless DirectComposition/XAML background surfaces without caption or border.
    if (ex_style & WS_EX_NOREDIRECTIONBITMAP_FLAG) != 0 {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let has_frame = (style & ((WS_CAPTION.0 | WS_THICKFRAME.0) as isize)) != 0;
        if !has_frame {
            return BOOL::from(true);
        }
    }

    let mut cloaked: u32 = 0;
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut _,
        size_of::<u32>() as u32,
    )
    .is_ok()
        && cloaked != 0
    {
        return BOOL::from(true);
    }

    let Ok(vis) = get_accurate_window_rect(hwnd) else {
        return BOOL::from(true);
    };
    if !is_sane_window_rect(vis) || (vis.right - vis.left) < 40 || (vis.bottom - vis.top) < 40 {
        return BOOL::from(true);
    }

    // Z-order occlusion filter: skip windows completely buried behind an already-collected higher window.
    let fully_occluded = ctx.rects.iter().any(|higher| {
        higher.left <= vis.left
            && higher.top <= vis.top
            && higher.right >= vis.right
            && higher.bottom >= vis.bottom
    });
    if !fully_occluded {
        ctx.rects.push(vis);
    }

    BOOL::from(true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapOpMode {
    Move,
    Resize {
        left: bool,
        top: bool,
        right: bool,
        bottom: bool,
    },
}

#[inline]
fn consider_delta(best: &mut Option<i32>, candidate: i32, threshold: i32) {
    let abs_c = candidate.abs();
    if abs_c <= threshold {
        match *best {
            Some(prev) if prev.abs() <= abs_c => {}
            _ => *best = Some(candidate),
        }
    }
}

/// Computes a snapped visible `RECT` for `cur_vis` against `cache` if any active edge is within the
/// DPI-scaled snap threshold. Returns `None` when no adjustment is needed or Shift bypass is held.
fn compute_snapped_rect(
    cache: &SnapCache,
    cur_vis: RECT,
    mode: SnapOpMode,
    dpi: u32,
) -> Option<RECT> {
    if is_shift_bypass_active() {
        return None;
    }

    let base_px = SNAP_DISTANCE_PX.load(Ordering::Relaxed).clamp(4, 32) as i32;
    let threshold = ((base_px * dpi.max(96) as i32) / 96).max(3);

    match mode {
        SnapOpMode::Move => {
            let mut best_dx: Option<i32> = None;
            let mut best_dy: Option<i32> = None;

            for wr in &cache.work_rects {
                if cur_vis.bottom > wr.top - threshold && cur_vis.top < wr.bottom + threshold {
                    consider_delta(&mut best_dx, wr.left - cur_vis.left, threshold);
                    consider_delta(&mut best_dx, wr.right - cur_vis.right, threshold);
                }
                if cur_vis.right > wr.left - threshold && cur_vis.left < wr.right + threshold {
                    consider_delta(&mut best_dy, wr.top - cur_vis.top, threshold);
                    consider_delta(&mut best_dy, wr.bottom - cur_vis.bottom, threshold);
                }
            }

            for sib in &cache.sibling_rects {
                if cur_vis.bottom >= sib.top - threshold && cur_vis.top <= sib.bottom + threshold {
                    consider_delta(&mut best_dx, sib.right - cur_vis.left, threshold);
                    consider_delta(&mut best_dx, sib.left - cur_vis.right, threshold);
                    consider_delta(&mut best_dx, sib.left - cur_vis.left, threshold);
                    consider_delta(&mut best_dx, sib.right - cur_vis.right, threshold);
                }
                if cur_vis.right >= sib.left - threshold && cur_vis.left <= sib.right + threshold {
                    consider_delta(&mut best_dy, sib.bottom - cur_vis.top, threshold);
                    consider_delta(&mut best_dy, sib.top - cur_vis.bottom, threshold);
                    consider_delta(&mut best_dy, sib.top - cur_vis.top, threshold);
                    consider_delta(&mut best_dy, sib.bottom - cur_vis.bottom, threshold);
                }
            }

            let dx = best_dx.unwrap_or(0);
            let dy = best_dy.unwrap_or(0);
            if dx == 0 && dy == 0 {
                return None;
            }
            Some(RECT {
                left: cur_vis.left + dx,
                top: cur_vis.top + dy,
                right: cur_vis.right + dx,
                bottom: cur_vis.bottom + dy,
            })
        }
        SnapOpMode::Resize {
            left,
            top,
            right,
            bottom,
        } => {
            let mut out = cur_vis;
            let mut changed = false;

            if left {
                let mut best_dx: Option<i32> = None;
                for wr in &cache.work_rects {
                    if cur_vis.bottom > wr.top - threshold && cur_vis.top < wr.bottom + threshold {
                        consider_delta(&mut best_dx, wr.left - cur_vis.left, threshold);
                    }
                }
                for sib in &cache.sibling_rects {
                    if cur_vis.bottom >= sib.top - threshold && cur_vis.top <= sib.bottom + threshold
                    {
                        consider_delta(&mut best_dx, sib.right - cur_vis.left, threshold);
                        consider_delta(&mut best_dx, sib.left - cur_vis.left, threshold);
                    }
                }
                if let Some(dx) = best_dx {
                    if dx != 0 && (cur_vis.right - (cur_vis.left + dx)) >= 80 {
                        out.left += dx;
                        changed = true;
                    }
                }
            }

            if right {
                let mut best_dx: Option<i32> = None;
                for wr in &cache.work_rects {
                    if cur_vis.bottom > wr.top - threshold && cur_vis.top < wr.bottom + threshold {
                        consider_delta(&mut best_dx, wr.right - cur_vis.right, threshold);
                    }
                }
                for sib in &cache.sibling_rects {
                    if cur_vis.bottom >= sib.top - threshold && cur_vis.top <= sib.bottom + threshold
                    {
                        consider_delta(&mut best_dx, sib.left - cur_vis.right, threshold);
                        consider_delta(&mut best_dx, sib.right - cur_vis.right, threshold);
                    }
                }
                if let Some(dx) = best_dx {
                    if dx != 0 && ((cur_vis.right + dx) - out.left) >= 80 {
                        out.right += dx;
                        changed = true;
                    }
                }
            }

            if top {
                let mut best_dy: Option<i32> = None;
                for wr in &cache.work_rects {
                    if cur_vis.right > wr.left - threshold && cur_vis.left < wr.right + threshold {
                        consider_delta(&mut best_dy, wr.top - cur_vis.top, threshold);
                    }
                }
                for sib in &cache.sibling_rects {
                    if cur_vis.right >= sib.left - threshold && cur_vis.left <= sib.right + threshold
                    {
                        consider_delta(&mut best_dy, sib.bottom - cur_vis.top, threshold);
                        consider_delta(&mut best_dy, sib.top - cur_vis.top, threshold);
                    }
                }
                if let Some(dy) = best_dy {
                    if dy != 0 && (cur_vis.bottom - (cur_vis.top + dy)) >= 48 {
                        out.top += dy;
                        changed = true;
                    }
                }
            }

            if bottom {
                let mut best_dy: Option<i32> = None;
                for wr in &cache.work_rects {
                    if cur_vis.right > wr.left - threshold && cur_vis.left < wr.right + threshold {
                        consider_delta(&mut best_dy, wr.bottom - cur_vis.bottom, threshold);
                    }
                }
                for sib in &cache.sibling_rects {
                    if cur_vis.right >= sib.left - threshold && cur_vis.left <= sib.right + threshold
                    {
                        consider_delta(&mut best_dy, sib.top - cur_vis.bottom, threshold);
                        consider_delta(&mut best_dy, sib.bottom - cur_vis.bottom, threshold);
                    }
                }
                if let Some(dy) = best_dy {
                    if dy != 0 && ((cur_vis.bottom + dy) - out.top) >= 48 {
                        out.bottom += dy;
                        changed = true;
                    }
                }
            }

            if changed {
                Some(out)
            } else {
                None
            }
        }
    }
}

#[inline]
fn vis_to_raw_rect(vis: RECT, margins: RECT) -> RECT {
    RECT {
        left: vis.left - margins.left,
        top: vis.top - margins.top,
        right: vis.right + margins.right,
        bottom: vis.bottom + margins.bottom,
    }
}

#[inline]
fn raw_to_vis_rect(raw: RECT, margins: RECT) -> RECT {
    RECT {
        left: raw.left + margins.left,
        top: raw.top + margins.top,
        right: raw.right - margins.right,
        bottom: raw.bottom - margins.bottom,
    }
}

#[inline]
fn scale_margins_for_dpi(margins: RECT, old_dpi: u32, new_dpi: u32) -> RECT {
    let old_d = old_dpi.max(96) as i32;
    let new_d = new_dpi.max(96) as i32;
    if old_d == new_d {
        return margins;
    }
    let max_m = ((24 * new_d) / 96).max(24);
    let scale_side = |v: i32| ((v.max(0) * new_d + old_d / 2) / old_d).clamp(0, max_m);
    RECT {
        left: scale_side(margins.left),
        top: scale_side(margins.top),
        right: scale_side(margins.right),
        bottom: scale_side(margins.bottom),
    }
}

/// Rejects minimized sentinel rects (`-32000, -32000`), degenerate zero-sized rects,
/// and runaway coordinates so `SetWindowPos` can never teleport a window off-screen.
#[inline]
fn is_sane_window_rect(r: RECT) -> bool {
    let w = r.right.saturating_sub(r.left);
    let h = r.bottom.saturating_sub(r.top);
    r.left > -16_000
        && r.top > -16_000
        && r.right < 32_000
        && r.bottom < 32_000
        && (40..=16_384).contains(&w)
        && (20..=16_384).contains(&h)
}

/// Ensures that the window's top grab strip remains reachable on at least one monitor's work area.
/// Leaves normal on-screen and multi-monitor positions completely untouched, intervening ONLY when
/// a window would otherwise vanish off-screen or above the top monitor boundary.
fn ensure_rect_reachable_on_monitors(vis: RECT, monitors: &[RECT], dpi: u32) -> RECT {
    if monitors.is_empty() {
        return vis;
    }
    let w = (vis.right - vis.left).max(1);
    let h = (vis.bottom - vis.top).max(1);
    let dpi_i = dpi.max(96) as i32;
    let min_vis_w = ((48 * dpi_i) / 96).max(32).min(w);
    let min_vis_h = ((28 * dpi_i) / 96).max(20).min(h);
    let grab_h = ((44 * dpi_i) / 96).max(28).min(h);
    let grab_bottom = vis.top.saturating_add(grab_h);

    let is_reachable = monitors.iter().any(|m| {
        let ov_w = vis.right.min(m.right) - vis.left.max(m.left);
        let ov_h = grab_bottom.min(m.bottom) - vis.top.max(m.top);
        ov_w >= min_vis_w && ov_h >= min_vis_h.min(grab_h)
    });
    if is_reachable {
        return vis;
    }

    let cx = (vis.left as i64 + vis.right as i64) / 2;
    let cy = (vis.top as i64 + vis.bottom as i64) / 2;
    let mut best_mon = monitors[0];
    let mut best_dist = i64::MAX;
    for &m in monitors {
        let clamped_x = cx.clamp(m.left as i64, m.right as i64);
        let clamped_y = cy.clamp(m.top as i64, m.bottom as i64);
        let dx = cx - clamped_x;
        let dy = cy - clamped_y;
        let dist = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
        if dist < best_dist {
            best_dist = dist;
            best_mon = m;
        }
    }

    let min_left = best_mon.left - w + min_vis_w;
    let max_left = best_mon.right - min_vis_w;
    let clamped_left = if min_left <= max_left {
        vis.left.clamp(min_left, max_left)
    } else {
        best_mon.left
    };

    let min_top = best_mon.top;
    let max_top = (best_mon.bottom - min_vis_h).max(min_top);
    let clamped_top = vis.top.clamp(min_top, max_top);

    RECT {
        left: clamped_left,
        top: clamped_top,
        right: clamped_left + w,
        bottom: clamped_top + h,
    }
}

/// Classifies a native move/size delta into `Move` vs `Resize` without misclassifying
/// Aero-Snap un-snap restores or DPI scaling (where opposite edges move simultaneously) as Resize.
fn detect_move_or_resize_mode(
    prev_vis: RECT,
    cur_vis: RECT,
    existing: Option<SnapOpMode>,
    started_maximized: bool,
) -> Option<SnapOpMode> {
    if started_maximized {
        return Some(SnapOpMode::Move);
    }

    let prev_w = prev_vis.right - prev_vis.left;
    let prev_h = prev_vis.bottom - prev_vis.top;
    let cur_w = cur_vis.right - cur_vis.left;
    let cur_h = cur_vis.bottom - cur_vis.top;
    let size_changed = (cur_w - prev_w).abs() > 1 || (cur_h - prev_h).abs() > 1;
    let left_changed = (cur_vis.left - prev_vis.left).abs() > 1;
    let right_changed = (cur_vis.right - prev_vis.right).abs() > 1;
    let top_changed = (cur_vis.top - prev_vis.top).abs() > 1;
    let bottom_changed = (cur_vis.bottom - prev_vis.bottom).abs() > 1;
    let pos_changed = cur_vis.left != prev_vis.left || cur_vis.top != prev_vis.top;

    if !size_changed && !pos_changed {
        return existing;
    }

    // A genuine user border/corner resize can never move opposite edges simultaneously.
    // Simultaneous movement of both left & right (or both top & bottom) indicates a Move
    // (including Windows Aero-Snap tear-off restore or cross-DPI scaling during drag).
    let opposite_edges_moved = (left_changed && right_changed) || (top_changed && bottom_changed);

    match existing {
        Some(SnapOpMode::Move) => Some(SnapOpMode::Move),
        Some(SnapOpMode::Resize {
            mut left,
            mut top,
            mut right,
            mut bottom,
        }) => {
            if opposite_edges_moved {
                return Some(SnapOpMode::Move);
            }
            if size_changed {
                if left_changed && !right_changed && !right {
                    left = true;
                }
                if right_changed && !left_changed && !left {
                    right = true;
                }
                if top_changed && !bottom_changed && !bottom {
                    top = true;
                }
                if bottom_changed && !top_changed && !top {
                    bottom = true;
                }
            }
            Some(SnapOpMode::Resize {
                left,
                top,
                right,
                bottom,
            })
        }
        None => {
            if !size_changed || opposite_edges_moved {
                Some(SnapOpMode::Move)
            } else {
                Some(SnapOpMode::Resize {
                    left: left_changed && !right_changed,
                    top: top_changed && !bottom_changed,
                    right: right_changed && !left_changed,
                    bottom: bottom_changed && !top_changed,
                })
            }
        }
    }
}

// ============================================================================
// Stage 1: Native Move/Size AutoSnap Controller (on Unified WinEventDispatcher)
// ============================================================================

struct ActiveMoveSizeSession {
    hwnd: HWND,
    owner_tid: u32,
    cache: SnapCache,
    start_vis: RECT,
    prev_vis: RECT,
    last_applied_raw: RECT,
    last_hmon: Option<HMONITOR>,
    dpi: u32,
    margins: RECT,
    detected_mode: Option<SnapOpMode>,
    started_maximized: bool,
    is_applying: bool,
}

thread_local! {
    static NATIVE_SNAP_SESSION: RefCell<Option<ActiveMoveSizeSession>> = const { RefCell::new(None) };
}

/// Drops any active native move/size snap session on the `easilith-winevent` thread.
pub fn cleanup_on_dispatcher_thread() {
    NATIVE_SNAP_SESSION.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

/// RAII controller for event-driven AutoSnap on native window move/resize loops.
/// Shares the single `easilith-winevent` dispatcher thread via `SUB_WINDOW_SNAP` (0.0% idle CPU).
pub struct WindowSnapController {
    _sub: WinEventSubscription,
}

impl WindowSnapController {
    pub fn start() -> Option<Self> {
        let sub = WinEventSubscription::subscribe(
            SUB_WINDOW_SNAP,
            Arc::new(|event, hwnd, id_object, id_child| unsafe {
                handle_snap_win_event(event, hwnd, id_object, id_child);
            }),
            None,
        )?;
        Some(Self { _sub: sub })
    }
}

impl Drop for WindowSnapController {
    fn drop(&mut self) {
        window_filter::disarm_snap_location_hook();
    }
}

unsafe fn handle_snap_win_event(event: u32, hwnd: HWND, id_object: i32, id_child: i32) {
    if hwnd.0.is_null() || id_object != OBJID_WINDOW.0 || id_child != 0 {
        return;
    }

    match event {
        EVENT_SYSTEM_MOVESIZESTART => {
            if !is_auto_snap_enabled()
                || !is_valid_target_window(hwnd)
                || crate::app_profiles::is_hwnd_snap_excluded(hwnd)
                || IsIconic(hwnd).as_bool()
            {
                return;
            }
            let mut raw = RECT::default();
            if GetWindowRect(hwnd, &mut raw).is_err() || !is_sane_window_rect(raw) {
                return;
            }
            let started_maximized = IsZoomed(hwnd).as_bool();
            let dpi = get_window_dpi(hwnd).max(96);
            let margins = try_get_synced_shadow_margins(hwnd, dpi)
                .unwrap_or_else(|| get_shadow_border_margins(hwnd).unwrap_or_default());
            let vis = raw_to_vis_rect(raw, margins);
            let hmon = hmonitor_for_window(hwnd);
            let cache = SnapCache::collect(
                hwnd,
                SNAP_TO_SCREEN.load(Ordering::Relaxed),
                SNAP_TO_WINDOWS.load(Ordering::Relaxed),
            );
            let mut pid = 0u32;
            let tid = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            NATIVE_SNAP_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(ActiveMoveSizeSession {
                    hwnd,
                    owner_tid: tid,
                    cache,
                    start_vis: vis,
                    prev_vis: vis,
                    last_applied_raw: RECT::default(),
                    last_hmon: hmon,
                    dpi,
                    margins,
                    detected_mode: if started_maximized {
                        Some(SnapOpMode::Move)
                    } else {
                        None
                    },
                    started_maximized,
                    is_applying: false,
                });
            });
            window_filter::arm_snap_location_hook(pid, tid);
        }
        EVENT_OBJECT_LOCATIONCHANGE => {
            if !is_auto_snap_enabled() {
                return;
            }
            let mut apply_op: Option<(RECT, bool)> = None;
            let mut stale_session = false;

            NATIVE_SNAP_SESSION.with(|cell| {
                let mut guard = cell.borrow_mut();
                let Some(sess) = guard.as_mut() else {
                    return;
                };
                if sess.hwnd != hwnd || sess.is_applying {
                    return;
                }
                if !IsWindow(hwnd).as_bool() {
                    stale_session = true;
                    return;
                }
                // Guard against missed EVENT_SYSTEM_MOVESIZEEND: if the target thread is confirmed
                // no longer inside a modal move/size loop, abort and disarm cleanly.
                if is_thread_in_movesize(sess.owner_tid) == Some(false) {
                    stale_session = true;
                    return;
                }
                if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
                    return;
                }

                let mut cur_raw = RECT::default();
                if GetWindowRect(hwnd, &mut cur_raw).is_err() || !is_sane_window_rect(cur_raw) {
                    return;
                }
                if cur_raw == sess.last_applied_raw {
                    return;
                }

                // When tearing a maximized window off its titlebar, Windows transitions from
                // IsZoomed == true to restored right after MOVESIZESTART. Capture the restored
                // geometry and margins cleanly on that transition frame and lock mode to Move.
                if sess.started_maximized {
                    sess.started_maximized = false;
                    let new_dpi = get_window_dpi(hwnd).max(96);
                    sess.margins = try_get_synced_shadow_margins(hwnd, new_dpi).unwrap_or_else(|| {
                        let mut m = scale_margins_for_dpi(sess.margins, sess.dpi, new_dpi);
                        m.top = 0;
                        m
                    });
                    sess.dpi = new_dpi;
                    sess.last_hmon = hmonitor_for_window(hwnd);
                    let cur_vis = raw_to_vis_rect(cur_raw, sess.margins);
                    sess.start_vis = cur_vis;
                    sess.prev_vis = cur_vis;
                    sess.detected_mode = Some(SnapOpMode::Move);
                    return;
                }

                // Dynamically refresh DPI and shadow margins when crossing heterogeneous monitors
                // without ever reading lagging DWM rects as shadow borders.
                let cur_hmon = hmonitor_for_window(hwnd);
                if cur_hmon != sess.last_hmon {
                    sess.last_hmon = cur_hmon;
                    let new_dpi = get_window_dpi(hwnd).max(96);
                    if new_dpi != sess.dpi {
                        sess.margins = try_get_synced_shadow_margins(hwnd, new_dpi)
                            .unwrap_or_else(|| scale_margins_for_dpi(sess.margins, sess.dpi, new_dpi));
                        sess.dpi = new_dpi;
                        sess.prev_vis = raw_to_vis_rect(cur_raw, sess.margins);
                        return;
                    }
                }

                // Compute instantaneous visible bounds directly from synchronous GetWindowRect
                // + validated shadow margins (zero DWM frame lag).
                let cur_vis = raw_to_vis_rect(cur_raw, sess.margins);
                let Some(mode) = detect_move_or_resize_mode(
                    sess.prev_vis,
                    cur_vis,
                    sess.detected_mode,
                    sess.started_maximized,
                ) else {
                    return;
                };
                sess.detected_mode = Some(mode);
                sess.prev_vis = cur_vis;

                if let Some(snapped_vis) = compute_snapped_rect(&sess.cache, cur_vis, mode, sess.dpi)
                {
                    let safe_vis = ensure_rect_reachable_on_monitors(
                        snapped_vis,
                        &sess.cache.all_work_rects,
                        sess.dpi,
                    );
                    let target_raw = vis_to_raw_rect(safe_vis, sess.margins);
                    let is_move = mode == SnapOpMode::Move;
                    let needs_apply = if is_move {
                        target_raw.left != cur_raw.left || target_raw.top != cur_raw.top
                    } else {
                        target_raw != cur_raw
                    };
                    if needs_apply {
                        sess.last_applied_raw = target_raw;
                        sess.prev_vis = safe_vis;
                        sess.is_applying = true;
                        apply_op = Some((target_raw, is_move));
                    }
                }
            });

            if stale_session {
                window_filter::disarm_snap_location_hook();
                NATIVE_SNAP_SESSION.with(|cell| {
                    *cell.borrow_mut() = None;
                });
                return;
            }

            if let Some((raw, is_move)) = apply_op {
                if is_move {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        raw.left,
                        raw.top,
                        0,
                        0,
                        SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE,
                    );
                } else {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        raw.left,
                        raw.top,
                        (raw.right - raw.left).max(64),
                        (raw.bottom - raw.top).max(32),
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let mut after_raw = RECT::default();
                let got_after = GetWindowRect(hwnd, &mut after_raw).is_ok()
                    && is_sane_window_rect(after_raw);
                NATIVE_SNAP_SESSION.with(|cell| {
                    if let Some(sess) = cell.borrow_mut().as_mut() {
                        if got_after {
                            sess.last_applied_raw = after_raw;
                            sess.prev_vis = raw_to_vis_rect(after_raw, sess.margins);
                        }
                        sess.is_applying = false;
                    }
                });
            }
        }
        EVENT_SYSTEM_MOVESIZEEND => {
            window_filter::disarm_snap_location_hook();
            let finished = NATIVE_SNAP_SESSION.with(|cell| cell.borrow_mut().take());
            if let Some(mut sess) = finished {
                if sess.hwnd == hwnd
                    && is_auto_snap_enabled()
                    && IsWindow(hwnd).as_bool()
                    && !IsIconic(hwnd).as_bool()
                    && !IsZoomed(hwnd).as_bool()
                {
                    let mut cur_raw = RECT::default();
                    if GetWindowRect(hwnd, &mut cur_raw).is_ok() && is_sane_window_rect(cur_raw) {
                        let cur_hmon = hmonitor_for_window(hwnd);
                        if cur_hmon != sess.last_hmon {
                            let new_dpi = get_window_dpi(hwnd).max(96);
                            if new_dpi != sess.dpi {
                                sess.margins = try_get_synced_shadow_margins(hwnd, new_dpi)
                                    .unwrap_or_else(|| {
                                        scale_margins_for_dpi(sess.margins, sess.dpi, new_dpi)
                                    });
                                sess.dpi = new_dpi;
                            }
                        }
                        let cur_vis = raw_to_vis_rect(cur_raw, sess.margins);
                        let mode = sess.detected_mode.or_else(|| {
                            detect_move_or_resize_mode(
                                sess.start_vis,
                                cur_vis,
                                None,
                                sess.started_maximized,
                            )
                        });
                        if let Some(mode) = mode {
                            if let Some(snapped_vis) =
                                compute_snapped_rect(&sess.cache, cur_vis, mode, sess.dpi)
                            {
                                let safe_vis = ensure_rect_reachable_on_monitors(
                                    snapped_vis,
                                    &sess.cache.all_work_rects,
                                    sess.dpi,
                                );
                                let raw = vis_to_raw_rect(safe_vis, sess.margins);
                                if mode == SnapOpMode::Move {
                                    if raw.left != cur_raw.left || raw.top != cur_raw.top {
                                        let _ = SetWindowPos(
                                            hwnd,
                                            HWND::default(),
                                            raw.left,
                                            raw.top,
                                            0,
                                            0,
                                            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE,
                                        );
                                    }
                                } else if raw != cur_raw {
                                    let _ = SetWindowPos(
                                        hwnd,
                                        HWND::default(),
                                        raw.left,
                                        raw.top,
                                        (raw.right - raw.left).max(64),
                                        (raw.bottom - raw.top).max(32),
                                        SWP_NOZORDER | SWP_NOACTIVATE,
                                    );
                                }
                            }
                        }
                    }
                }
                // `sess` (and its `SnapCache`) is dropped right here.
            }
        }
        _ => {}
    }
}

// ============================================================================
// Stage 2: Modifier + Mouse Drag & 9-Zone Resize Session (on Worker Thread)
// ============================================================================

#[derive(Debug, Clone, Copy)]
enum DragResizeKind {
    Drag,
    Resize {
        left: bool,
        top: bool,
        right: bool,
        bottom: bool,
    },
}

pub struct DragResizeSession {
    hwnd: HWND,
    kind: DragResizeKind,
    start_cursor_x: i32,
    start_cursor_y: i32,
    start_vis: RECT,
    orig_vis: RECT,
    last_applied_raw: RECT,
    rel_anchor_x: f64,
    rel_anchor_y: f64,
    was_maximized: bool,
    last_hmon: Option<HMONITOR>,
    dpi: u32,
    margins: RECT,
    all_work_rects: Vec<RECT>,
    cache: Option<SnapCache>,
    slow_window: bool,
}

impl DragResizeSession {
    #[inline]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Initializes an AltSnap-style modifier+mouse drag or 9-zone resize session for the window
    /// under `(start_x, start_y)`. Returns `None` if no valid responsive window is under cursor
    /// and guarantees the low-level mouse hook drag latch is cleared on every rejection path.
    pub fn start(action: SnapMouseAction, start_x: i32, start_y: i32) -> Option<Self> {
        let sess = Self::start_inner(action, start_x, start_y);
        if sess.is_none() {
            hooks::clear_snap_drag_state();
        }
        sess
    }

    fn start_inner(action: SnapMouseAction, start_x: i32, start_y: i32) -> Option<Self> {
        let hwnd = target_window_at_point(start_x, start_y)?;
        if crate::app_profiles::is_hwnd_snap_excluded(hwnd) {
            return None;
        }
        // SAFETY: Validates responsiveness and queries window styles/geometry on worker thread.
        unsafe {
            if !is_window_responsive(hwnd) || IsIconic(hwnd).as_bool() {
                return None;
            }

            let mut init_raw = RECT::default();
            if GetWindowRect(hwnd, &mut init_raw).is_err() || !is_sane_window_rect(init_raw) {
                return None;
            }

            let was_maximized = IsZoomed(hwnd).as_bool();
            let mut dpi = get_window_dpi(hwnd).max(96);
            let mut margins = try_get_synced_shadow_margins(hwnd, dpi)
                .unwrap_or_else(|| get_shadow_border_margins(hwnd).unwrap_or_default());
            let mut vis = raw_to_vis_rect(init_raw, margins);
            let mut orig_vis = vis;

            let cache = if is_auto_snap_enabled() {
                Some(SnapCache::collect(
                    hwnd,
                    SNAP_TO_SCREEN.load(Ordering::Relaxed),
                    SNAP_TO_WINDOWS.load(Ordering::Relaxed),
                ))
            } else {
                None
            };
            let all_work_rects = cache
                .as_ref()
                .map(|c| c.all_work_rects.clone())
                .unwrap_or_else(|| {
                    enumerate_monitors_fast()
                        .into_iter()
                        .map(|m| m.rc_work)
                        .collect()
                });

            let kind = match action {
                SnapMouseAction::DragWindow => {
                    if was_maximized {
                        let max_w = (vis.right - vis.left).max(1);
                        let max_h = (vis.bottom - vis.top).max(1);
                        let rel_x = ((start_x - vis.left) as f64 / max_w as f64).clamp(0.1, 0.9);
                        let rel_y = ((start_y - vis.top) as f64 / max_h as f64).clamp(0.05, 0.85);
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                        let mut sync_res: usize = 0;
                        let _ = SendMessageTimeoutW(
                            hwnd,
                            WM_NULL,
                            WPARAM(0),
                            LPARAM(0),
                            SMTO_ABORTIFHUNG | SMTO_BLOCK,
                            80,
                            Some(&mut sync_res),
                        );
                        let mut restored_raw = RECT::default();
                        if GetWindowRect(hwnd, &mut restored_raw).is_ok()
                            && is_sane_window_rect(restored_raw)
                        {
                            let restored_dpi = get_window_dpi(hwnd).max(96);
                            margins = try_get_synced_shadow_margins(hwnd, restored_dpi)
                                .unwrap_or_else(|| {
                                    let mut m = scale_margins_for_dpi(margins, dpi, restored_dpi);
                                    m.top = 0;
                                    m
                                });
                            dpi = restored_dpi;
                            let restored_vis = raw_to_vis_rect(restored_raw, margins);
                            orig_vis = restored_vis;
                            let rw = (restored_vis.right - restored_vis.left).max(120);
                            let rh = (restored_vis.bottom - restored_vis.top).max(64);
                            let mon_top = get_monitor_at_point(POINT {
                                x: start_x,
                                y: start_y,
                            })
                            .map(|m| m.rc_work.top)
                            .unwrap_or(vis.top);
                            let new_left = start_x - ((rw as f64) * rel_x).round() as i32;
                            let new_top =
                                (start_y - ((rh as f64) * rel_y).round() as i32).max(mon_top);
                            vis = ensure_rect_reachable_on_monitors(
                                RECT {
                                    left: new_left,
                                    top: new_top,
                                    right: new_left + rw,
                                    bottom: new_top + rh,
                                },
                                &all_work_rects,
                                dpi,
                            );
                            let raw = vis_to_raw_rect(vis, margins);
                            let _ = SetWindowPos(
                                hwnd,
                                HWND::default(),
                                raw.left,
                                raw.top,
                                0,
                                0,
                                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE,
                            );
                        }
                    }
                    DragResizeKind::Drag
                }
                SnapMouseAction::ResizeWindow => {
                    let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                    if was_maximized || (style & (WS_THICKFRAME.0 as isize)) == 0 {
                        return None;
                    }
                    let w = (vis.right - vis.left).max(1);
                    let h = (vis.bottom - vis.top).max(1);
                    let third_x1 = vis.left + w / 3;
                    let third_x2 = vis.left + (w * 2) / 3;
                    let third_y1 = vis.top + h / 3;
                    let third_y2 = vis.top + (h * 2) / 3;

                    let left = start_x < third_x1;
                    let mut right = start_x >= third_x2;
                    let top = start_y < third_y1;
                    let mut bottom = start_y >= third_y2;

                    // Center cell (5th of 9 zones) defaults to bottom-right corner resize.
                    if !left && !right && !top && !bottom {
                        right = true;
                        bottom = true;
                    }

                    DragResizeKind::Resize {
                        left,
                        top,
                        right,
                        bottom,
                    }
                }
                _ => return None,
            };

            let vis_w = (vis.right - vis.left).max(1);
            let vis_h = (vis.bottom - vis.top).max(1);
            let rel_anchor_x = ((start_x - vis.left) as f64 / vis_w as f64).clamp(0.05, 0.95);
            let rel_anchor_y = ((start_y - vis.top) as f64 / vis_h as f64).clamp(0.05, 0.95);
            let last_hmon = hmonitor_for_window(hwnd);
            let last_applied_raw = vis_to_raw_rect(vis, margins);

            Some(Self {
                hwnd,
                kind,
                start_cursor_x: start_x,
                start_cursor_y: start_y,
                start_vis: vis,
                orig_vis,
                last_applied_raw,
                rel_anchor_x,
                rel_anchor_y,
                was_maximized,
                last_hmon,
                dpi,
                margins,
                all_work_rects,
                cache,
                slow_window: false,
            })
        }
    }

    /// Applies the latest coalesced cursor coordinates to the dragged/resized window.
    /// Uses synchronous `SetWindowPos` (with `SWP_NOSIZE` for drags) so high-polling mice never
    /// flood the target window's async message queue and cause rubber-band lag.
    /// Returns `false` if the target window no longer exists or became unresponsive.
    pub fn update(&mut self, cur_x: i32, cur_y: i32) -> bool {
        // SAFETY: Validates target HWND and positions it synchronously using validated shadow margins.
        unsafe {
            if !IsWindow(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool() {
                hooks::clear_snap_drag_state();
                return false;
            }
            if self.slow_window && !is_window_responsive(self.hwnd) {
                hooks::clear_snap_drag_state();
                return false;
            }

            let mut cur_raw = RECT::default();
            if GetWindowRect(self.hwnd, &mut cur_raw).is_err() || !is_sane_window_rect(cur_raw) {
                return true;
            }

            let cur_hmon = hmonitor_for_window(self.hwnd);
            if cur_hmon != self.last_hmon {
                self.last_hmon = cur_hmon;
                let new_dpi = get_window_dpi(self.hwnd).max(96);
                if new_dpi != self.dpi {
                    self.margins = try_get_synced_shadow_margins(self.hwnd, new_dpi)
                        .unwrap_or_else(|| scale_margins_for_dpi(self.margins, self.dpi, new_dpi));
                    self.dpi = new_dpi;
                }
            }

            // During Drag, if Windows rescaled the window across DPI boundaries via WM_DPICHANGED,
            // re-anchor `start_vis` smoothly around the cursor so the window never jumps or fights DPI.
            if matches!(self.kind, DragResizeKind::Drag) {
                let actual_vis = raw_to_vis_rect(cur_raw, self.margins);
                let actual_w = (actual_vis.right - actual_vis.left).max(40);
                let actual_h = (actual_vis.bottom - actual_vis.top).max(24);
                let start_w = self.start_vis.right - self.start_vis.left;
                let start_h = self.start_vis.bottom - self.start_vis.top;
                if (actual_w - start_w).abs() > 2 || (actual_h - start_h).abs() > 2 {
                    let new_left = cur_x - ((actual_w as f64) * self.rel_anchor_x).round() as i32;
                    let new_top = cur_y - ((actual_h as f64) * self.rel_anchor_y).round() as i32;
                    self.start_vis = RECT {
                        left: new_left,
                        top: new_top,
                        right: new_left + actual_w,
                        bottom: new_top + actual_h,
                    };
                    self.start_cursor_x = cur_x;
                    self.start_cursor_y = cur_y;
                }
            }

            let dx = cur_x - self.start_cursor_x;
            let dy = cur_y - self.start_cursor_y;

            let (mut target_vis, snap_mode, is_drag) = match self.kind {
                DragResizeKind::Drag => (
                    RECT {
                        left: self.start_vis.left + dx,
                        top: self.start_vis.top + dy,
                        right: self.start_vis.right + dx,
                        bottom: self.start_vis.bottom + dy,
                    },
                    SnapOpMode::Move,
                    true,
                ),
                DragResizeKind::Resize {
                    left,
                    top,
                    right,
                    bottom,
                } => {
                    let min_w = ((160 * self.dpi as i32) / 96).max(120);
                    let min_h = ((90 * self.dpi as i32) / 96).max(64);
                    let mut r = self.start_vis;
                    if left {
                        r.left = (self.start_vis.left + dx).min(self.start_vis.right - min_w);
                    }
                    if right {
                        r.right = (self.start_vis.right + dx).max(self.start_vis.left + min_w);
                    }
                    if top {
                        r.top = (self.start_vis.top + dy).min(self.start_vis.bottom - min_h);
                    }
                    if bottom {
                        r.bottom = (self.start_vis.bottom + dy).max(self.start_vis.top + min_h);
                    }
                    (
                        r,
                        SnapOpMode::Resize {
                            left,
                            top,
                            right,
                            bottom,
                        },
                        false,
                    )
                }
            };

            if let Some(ref cache) = self.cache {
                if is_auto_snap_enabled() {
                    if let Some(snapped) = compute_snapped_rect(cache, target_vis, snap_mode, self.dpi)
                    {
                        target_vis = snapped;
                    }
                }
            }

            target_vis =
                ensure_rect_reachable_on_monitors(target_vis, &self.all_work_rects, self.dpi);

            let raw = vis_to_raw_rect(target_vis, self.margins);
            let unchanged = if is_drag {
                raw.left == self.last_applied_raw.left && raw.top == self.last_applied_raw.top
            } else {
                raw == self.last_applied_raw
            };
            if unchanged {
                return true;
            }

            let t0 = Instant::now();
            if is_drag {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND::default(),
                    raw.left,
                    raw.top,
                    0,
                    0,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE,
                );
            } else {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND::default(),
                    raw.left,
                    raw.top,
                    (raw.right - raw.left).max(64),
                    (raw.bottom - raw.top).max(32),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            self.slow_window = t0.elapsed() > Duration::from_millis(120);
            self.last_applied_raw = raw;
            true
        }
    }

    /// Cancels an active drag/resize session (e.g. on `Esc`) and restores the window's
    /// pre-drag bounds and maximized state.
    pub fn cancel(&self) {
        // SAFETY: Validates target HWND before restoring its original position/size.
        unsafe {
            if !IsWindow(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool() {
                return;
            }
            let safe_orig =
                ensure_rect_reachable_on_monitors(self.orig_vis, &self.all_work_rects, self.dpi);
            let margins = try_get_synced_shadow_margins(self.hwnd, self.dpi).unwrap_or(self.margins);
            let raw = vis_to_raw_rect(safe_orig, margins);
            let _ = SetWindowPos(
                self.hwnd,
                HWND::default(),
                raw.left,
                raw.top,
                (raw.right - raw.left).max(64),
                (raw.bottom - raw.top).max(32),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            if self.was_maximized {
                let _ = ShowWindow(self.hwnd, SW_MAXIMIZE);
            }
        }
    }
}

// ============================================================================
// Stage 2: On-Demand Dark Borderless Popup Action Menu (EasilithSnapActionMenu)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapMenuItemKind {
    ToggleAlwaysOnTop,
    ToggleCompactBorderless,
    ToggleRollWindow,
    CenterWindow,
    LowerWindow,
    MinimizeOtherWindows,
    CloseWindow,
}

impl SnapMenuItemKind {
    const ALL_ORDERED: [SnapMenuItemKind; 7] = [
        SnapMenuItemKind::ToggleAlwaysOnTop,
        SnapMenuItemKind::ToggleCompactBorderless,
        SnapMenuItemKind::ToggleRollWindow,
        SnapMenuItemKind::CenterWindow,
        SnapMenuItemKind::LowerWindow,
        SnapMenuItemKind::MinimizeOtherWindows,
        SnapMenuItemKind::CloseWindow,
    ];

    fn is_destructive(self) -> bool {
        self == SnapMenuItemKind::CloseWindow
    }
}

struct SnapMenuLayout {
    width: i32,
    height: i32,
    dpi: i32,
    items: Vec<(SnapMenuItemKind, RECT)>,
    dividers_y: [i32; 3],
}

impl SnapMenuLayout {
    fn new(dpi: i32) -> Self {
        let s = |px: i32| -> i32 { (px * dpi) / 96 };
        let rect = |x: i32, y: i32, w: i32, h: i32| RECT {
            left: s(x),
            top: s(y),
            right: s(x + w),
            bottom: s(y + h),
        };

        let mut items = Vec::with_capacity(7);
        let mut y = 38;
        items.push((SnapMenuItemKind::ToggleAlwaysOnTop, rect(5, y, 246, 30)));
        y += 32;
        items.push((SnapMenuItemKind::ToggleCompactBorderless, rect(5, y, 246, 30)));
        y += 32;
        items.push((SnapMenuItemKind::ToggleRollWindow, rect(5, y, 246, 30)));
        y += 32;
        let div2_dp = y + 2;
        y += 7;
        items.push((SnapMenuItemKind::CenterWindow, rect(5, y, 246, 30)));
        y += 32;
        items.push((SnapMenuItemKind::LowerWindow, rect(5, y, 246, 30)));
        y += 32;
        items.push((SnapMenuItemKind::MinimizeOtherWindows, rect(5, y, 246, 30)));
        y += 32;
        let div3_dp = y + 2;
        y += 7;
        items.push((SnapMenuItemKind::CloseWindow, rect(5, y, 246, 30)));
        let height = s(y + 36);

        Self {
            width: s(256),
            height,
            dpi,
            items,
            dividers_y: [s(33), s(div2_dp), s(div3_dp)],
        }
    }

    #[inline]
    fn scale(&self, px: i32) -> i32 {
        (px * self.dpi) / 96
    }

    #[inline]
    fn scale_f32(&self, px: f32) -> f32 {
        (px * self.dpi as f32) / 96.0
    }

    fn hit_test(&self, x: i32, y: i32) -> Option<SnapMenuItemKind> {
        for (kind, r) in &self.items {
            if pt_in_rect(*r, x, y) {
                return Some(*kind);
            }
        }
        None
    }
}

struct SnapMenuState {
    target_hwnd: HWND,
    window_title: String,
    is_topmost: bool,
    is_compact_borderless: bool,
    is_rolled: bool,
    event_tx: Sender<HookEvent>,
    layout: SnapMenuLayout,
    canvas: Canvas,
    hovered: Option<SnapMenuItemKind>,
    pressed: Option<SnapMenuItemKind>,
    font_header: HFONT,
    font_item: HFONT,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
}

impl Drop for SnapMenuState {
    fn drop(&mut self) {
        // SAFETY: Releases GDI fonts owned by the ephemeral action popup.
        unsafe {
            for font in [self.font_header, self.font_item] {
                if !font.0.is_null() {
                    let _ = DeleteObject(font);
                }
            }
        }
    }
}

/// Opens the on-demand dark popup menu (`EasilithSnapActionMenu`) on the daemon main UI thread.
/// Created strictly on demand and destroyed immediately after action selection or dismissal.
pub fn open_action_menu_from_pending(
    compact_borderless_windows: &Arc<RwLock<HashSet<isize>>>,
    rolled_windows: &Arc<RwLock<HashSet<isize>>>,
    event_tx: &Sender<HookEvent>,
) {
    // SAFETY: Creates and shows a transient topmost borderless popup on the daemon UI thread.
    unsafe {
        let existing_raw = ACTIVE_SNAP_MENU_HWND.swap(0, Ordering::SeqCst);
        if existing_raw != 0 {
            let existing = HWND(existing_raw as *mut _);
            if IsWindow(existing).as_bool() {
                let _ = DestroyWindow(existing);
            }
        }

        let pending_raw = PENDING_MENU_HWND.swap(0, Ordering::AcqRel);
        let anchor_x = PENDING_MENU_X.load(Ordering::Relaxed);
        let anchor_y = PENDING_MENU_Y.load(Ordering::Relaxed);

        let target_hwnd = if pending_raw != 0 {
            let h = HWND(pending_raw as *mut _);
            if is_valid_target_window(h) {
                h
            } else {
                resolve_fallback_target_window()
            }
        } else {
            resolve_fallback_target_window()
        };

        if !is_valid_target_window(target_hwnd) {
            return;
        }

        let Ok(hmod) = GetModuleHandleW(None) else {
            return;
        };
        let hinstance = HINSTANCE(hmod.0);
        let class_name = w!("EasilithSnapActionMenu");

        if !MENU_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(snap_menu_wnd_proc),
                hInstance: hinstance,
                hCursor: cursor,
                hbrBackground: HBRUSH::default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let mut target_dpi = {
            let d = GetDpiForSystem();
            if d > 0 {
                d as i32
            } else {
                96
            }
        };
        let mut bounds = RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
        };
        if let Some(mon) = get_monitor_at_point(POINT {
            x: anchor_x,
            y: anchor_y,
        }) {
            if mon.dpi > 0 {
                target_dpi = mon.dpi as i32;
            }
            bounds = mon.rc_work;
        }

        let layout = SnapMenuLayout::new(target_dpi);
        let win_w = layout.width;
        let win_h = layout.height;
        let margin = layout.scale(8);

        let desired_x = if anchor_x + win_w + margin <= bounds.right {
            anchor_x
        } else {
            anchor_x - win_w
        };
        let desired_y = if anchor_y + win_h + margin <= bounds.bottom {
            anchor_y
        } else {
            anchor_y - win_h
        };
        let min_x = bounds.left + margin;
        let max_x = (bounds.right - win_w - margin).max(min_x);
        let min_y = bounds.top + margin;
        let max_y = (bounds.bottom - win_h - margin).max(min_y);
        let win_x = desired_x.clamp(min_x, max_x);
        let win_y = desired_y.clamp(min_y, max_y);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!(""),
            WS_POPUP | WS_CLIPCHILDREN,
            win_x,
            win_y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance,
            None,
        ) else {
            return;
        };

        apply_dark_dwm_frame_colors(hwnd, COL_MENU_BG, COL_MENU_BORDER);

        let target_raw = target_hwnd.0 as isize;
        let is_topmost = (GetWindowLongPtrW(target_hwnd, GWL_EXSTYLE) & (WS_EX_TOPMOST.0 as isize))
            != 0;
        let is_compact_borderless = compact_borderless_windows
            .read()
            .map(|s| s.contains(&target_raw))
            .unwrap_or(false);
        let is_rolled = rolled_windows
            .read()
            .map(|s| s.contains(&target_raw))
            .unwrap_or(false);

        let mut title_buf = [0u16; 128];
        let title_len = GetWindowTextW(target_hwnd, &mut title_buf) as usize;
        let raw_title = if title_len > 0 {
            String::from_utf16_lossy(&title_buf[..title_len.min(title_buf.len())])
        } else {
            String::new()
        };
        let window_title = if raw_title.trim().is_empty() {
            "Действия с окном".into()
        } else {
            raw_title.trim().to_string()
        };

        let face = ui_font_face();
        let state = Box::new(SnapMenuState {
            target_hwnd,
            window_title,
            is_topmost,
            is_compact_borderless,
            is_rolled,
            event_tx: event_tx.clone(),
            layout,
            canvas: Canvas::empty(),
            hovered: Some(SnapMenuItemKind::ToggleAlwaysOnTop),
            pressed: None,
            font_header: create_ui_font(target_dpi, 8, 600, face),
            font_item: create_ui_font(target_dpi, 9, 400, face),
            cursor_arrow: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            cursor_hand: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
        });

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        ACTIVE_SNAP_MENU_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
    }
}

/// Destroys any currently open `EasilithSnapActionMenu` safely from any thread.
pub fn close_open_menu() {
    // SAFETY: Uses DestroyWindow on the owning thread and PostMessageW(WM_CLOSE) cross-thread.
    unsafe {
        let raw = ACTIVE_SNAP_MENU_HWND.load(Ordering::SeqCst);
        if raw != 0 {
            let hwnd = HWND(raw as *mut _);
            if IsWindow(hwnd).as_bool() {
                let owner_tid = GetWindowThreadProcessId(hwnd, None);
                if owner_tid == GetCurrentThreadId() {
                    close_snap_menu(hwnd);
                } else {
                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            } else {
                let _ = ACTIVE_SNAP_MENU_HWND.compare_exchange(
                    raw,
                    0,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                );
            }
        }
    }
}

unsafe fn resolve_fallback_target_window() -> HWND {
    let fg = GetForegroundWindow();
    if is_valid_target_window(fg) {
        fg
    } else {
        find_topmost_valid_window().unwrap_or_default()
    }
}

#[inline]
unsafe fn close_snap_menu(hwnd: HWND) {
    if ACTIVE_SNAP_MENU_HWND
        .compare_exchange(hwnd.0 as isize, 0, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        let _ = DestroyWindow(hwnd);
    }
}

unsafe fn dispatch_menu_item(item: SnapMenuItemKind, target_hwnd: HWND, event_tx: &Sender<HookEvent>) {
    if !is_valid_target_window(target_hwnd) {
        return;
    }
    match item {
        SnapMenuItemKind::CloseWindow => {
            // Graceful standard WM_CLOSE request — zero TerminateProcess / OpenProcess calls.
            let _ = PostMessageW(target_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        _ => {
            let action = match item {
                SnapMenuItemKind::ToggleAlwaysOnTop => SnapMouseAction::ToggleAlwaysOnTop,
                SnapMenuItemKind::ToggleCompactBorderless => {
                    SnapMouseAction::ToggleCompactBorderless
                }
                SnapMenuItemKind::ToggleRollWindow => SnapMouseAction::ToggleRollWindow,
                SnapMenuItemKind::CenterWindow => SnapMouseAction::CenterWindow,
                SnapMenuItemKind::LowerWindow => SnapMouseAction::LowerWindow,
                SnapMenuItemKind::MinimizeOtherWindows => SnapMouseAction::MinimizeOtherWindows,
                SnapMenuItemKind::CloseWindow => SnapMouseAction::None,
            };
            if action != SnapMouseAction::None {
                let _ = event_tx.try_send(HookEvent::SnapActionOnWindow {
                    action: action.to_u8(),
                    hwnd_raw: target_hwnd.0 as isize,
                });
            }
        }
    }
}

unsafe extern "system" fn snap_menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SnapMenuState;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !state_ptr.is_null() && !hdc.0.is_null() {
                paint_snap_menu(hwnd, hdc, &mut *state_ptr);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                let (x, y) = unpack_lparam_coords(lparam);
                let next = state.layout.hit_test(x, y);
                if next != state.hovered {
                    state.hovered = next;
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if !state_ptr.is_null() && ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                let state = &*state_ptr;
                let cursor = if state.hovered.is_some() {
                    state.cursor_hand
                } else {
                    state.cursor_arrow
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
                let needs_capture = {
                    let state = &mut *state_ptr;
                    let (x, y) = unpack_lparam_coords(lparam);
                    let target = state.layout.hit_test(x, y);
                    state.pressed = target;
                    state.hovered = target;
                    target.is_some()
                };
                if needs_capture {
                    SetCapture(hwnd);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if !state_ptr.is_null() {
                let (was_pressed, clicked, target_hwnd, event_tx) = {
                    let state = &mut *state_ptr;
                    let (x, y) = unpack_lparam_coords(lparam);
                    let released = state.layout.hit_test(x, y);
                    let pressed = state.pressed.take();
                    let clicked = match pressed {
                        Some(p) if released == Some(p) => Some(p),
                        None => released,
                        _ => None,
                    };
                    (
                        pressed.is_some(),
                        clicked,
                        state.target_hwnd,
                        state.event_tx.clone(),
                    )
                };

                if was_pressed {
                    let _ = ReleaseCapture();
                }

                close_snap_menu(hwnd);

                if let Some(item) = clicked {
                    dispatch_menu_item(item, target_hwnd, &event_tx);
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if state.pressed.take().is_some() {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                close_snap_menu(hwnd);
                return LRESULT(0);
            }
            if !state_ptr.is_null() {
                let ordered = SnapMenuItemKind::ALL_ORDERED;
                if vk == VK_DOWN.0 || vk == VK_UP.0 {
                    let state = &mut *state_ptr;
                    let cur_idx = state
                        .hovered
                        .and_then(|h| ordered.iter().position(|&k| k == h));
                    let next_idx = match (cur_idx, vk == VK_DOWN.0) {
                        (Some(i), true) => (i + 1) % ordered.len(),
                        (Some(i), false) => (i + ordered.len() - 1) % ordered.len(),
                        (None, true) => 0,
                        (None, false) => ordered.len() - 1,
                    };
                    state.hovered = Some(ordered[next_idx]);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if vk == VK_RETURN.0 || vk == VK_SPACE.0 {
                    let (selected, target_hwnd, event_tx) = {
                        let state = &*state_ptr;
                        (state.hovered, state.target_hwnd, state.event_tx.clone())
                    };
                    close_snap_menu(hwnd);
                    if let Some(item) = selected {
                        dispatch_menu_item(item, target_hwnd, &event_tx);
                    }
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                close_snap_menu(hwnd);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KILLFOCUS | WM_CLOSE => {
            close_snap_menu(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = ACTIVE_SNAP_MENU_HWND.compare_exchange(
                hwnd.0 as isize,
                0,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
            if !state_ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(state_ptr));
            }
            ipc::trim_process_working_set();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_snap_menu(hwnd: HWND, screen_dc: HDC, state: &mut SnapMenuState) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let width = (client.right - client.left).max(1);
    let height = (client.bottom - client.top).max(1);
    let lay = &state.layout;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let border_w = sf(1.0).round().max(1.0);

    let canvas = &mut state.canvas;
    canvas.reset(width, height, COL_MENU_BG);
    canvas.draw_rounded_box(
        RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        },
        sf(8.0),
        COL_MENU_BG,
        Some((COL_MENU_BORDER, border_w)),
    );

    for y in lay.dividers_y {
        canvas.draw_hline(s(10), width - s(10), y, COL_DIVIDER);
    }

    for (kind, r) in &lay.items {
        let is_hovered = state.hovered == Some(*kind);
        let is_pressed = state.pressed == Some(*kind);
        if is_hovered || is_pressed {
            let row_bg = if kind.is_destructive() {
                COL_DANGER_BG
            } else if is_pressed {
                COL_BTN_PRESS
            } else {
                COL_ROW_HOVER
            };
            canvas.draw_rounded_box(*r, sf(4.0), row_bg, None);
        }

        let is_checked = match kind {
            SnapMenuItemKind::ToggleAlwaysOnTop => state.is_topmost,
            SnapMenuItemKind::ToggleCompactBorderless => state.is_compact_borderless,
            SnapMenuItemKind::ToggleRollWindow => state.is_rolled,
            _ => false,
        };
        if is_checked {
            let cx = (r.left + s(16)) as f32;
            let cy = ((r.top + r.bottom) / 2) as f32;
            canvas.draw_circle(cx, cy, sf(3.2), COL_ACCENT);
        }
    }

    let mem_dc = CreateCompatibleDC(screen_dc);
    if mem_dc.0.is_null() {
        return;
    }
    let mem_bmp = CreateCompatibleBitmap(screen_dc, width, height);
    if mem_bmp.0.is_null() {
        let _ = DeleteDC(mem_dc);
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

    draw_text_line(
        mem_dc,
        state.font_header,
        COL_TEXT_MUTED,
        RECT {
            left: s(14),
            top: s(6),
            right: width - s(14),
            bottom: s(28),
        },
        &state.window_title,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    for (kind, r) in &lay.items {
        let label = match kind {
            SnapMenuItemKind::ToggleAlwaysOnTop => "Поверх всех окон",
            SnapMenuItemKind::ToggleCompactBorderless => "Без рамки (компактно)",
            SnapMenuItemKind::ToggleRollWindow => {
                if state.is_rolled {
                    "Развернуть из заголовка"
                } else {
                    "Свернуть в заголовок"
                }
            }
            SnapMenuItemKind::CenterWindow => "Центрировать на мониторе",
            SnapMenuItemKind::LowerWindow => "Отправить на задний план",
            SnapMenuItemKind::MinimizeOtherWindows => "Свернуть остальные окна",
            SnapMenuItemKind::CloseWindow => "Закрыть окно",
        };
        let text_col: COLORREF = COL_TEXT_PRIMARY;
        let text_rect = RECT {
            left: r.left + s(28),
            top: r.top,
            right: r.right - s(10),
            bottom: r.bottom,
        };
        draw_text_line(
            mem_dc,
            state.font_item,
            text_col,
            text_rect,
            label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }

    let _ = BitBlt(screen_dc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
    let _ = SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(mem_bmp);
    let _ = DeleteDC(mem_dc);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window_ops::compute_validated_shadow_margins;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn shadow_margins_accept_synced_and_reject_dwm_lag() {
        // Standard stationary Win11 window at 96 DPI (7px left/right/bottom, 0px top)
        let raw = rect(100, 100, 914, 707);
        let vis = rect(107, 100, 907, 700);
        let m = compute_validated_shadow_margins(raw, vis, 96).expect("synced margins");
        assert_eq!(m, rect(7, 0, 7, 7));

        // Window moved right by 400px while DWMWA_EXTENDED_FRAME_BOUNDS lags behind
        let moved_raw = rect(500, 100, 1314, 707);
        assert!(compute_validated_shadow_margins(moved_raw, vis, 96).is_none());

        // Small horizontal DWM lag (6px) caught by symmetry guard
        let small_lag_raw = rect(106, 100, 920, 707);
        assert!(compute_validated_shadow_margins(small_lag_raw, vis, 96).is_none());
    }

    #[test]
    fn mode_detection_treats_aero_unsnap_and_maximized_tearoff_as_move() {
        let half_screen = rect(0, 0, 960, 1040);
        let restored_dragged = rect(180, 48, 980, 648);
        assert_eq!(
            detect_move_or_resize_mode(half_screen, restored_dragged, None, false),
            Some(SnapOpMode::Move)
        );
        assert_eq!(
            detect_move_or_resize_mode(half_screen, restored_dragged, None, true),
            Some(SnapOpMode::Move)
        );

        // Pure right-edge resize
        let start = rect(100, 100, 900, 700);
        let resized = rect(100, 100, 960, 700);
        assert_eq!(
            detect_move_or_resize_mode(start, resized, None, false),
            Some(SnapOpMode::Resize {
                left: false,
                top: false,
                right: true,
                bottom: false,
            })
        );
    }

    #[test]
    fn offscreen_reachability_clamps_lost_windows_without_affecting_normal_positions() {
        let monitors = [rect(0, 0, 1920, 1040), rect(1920, 0, 3840, 1040)];

        // Normal window partially straddling two monitors is left untouched
        let straddle = rect(1600, 120, 2400, 720);
        assert_eq!(
            ensure_rect_reachable_on_monitors(straddle, &monitors, 96),
            straddle
        );

        // Window launched far off-screen to the left is clamped back to remain grabbable
        let lost_left = rect(-3000, 100, -2200, 700);
        let clamped_left = ensure_rect_reachable_on_monitors(lost_left, &monitors, 96);
        assert!(clamped_left.right >= 48);
        assert_eq!(clamped_left.right - clamped_left.left, 800);

        // Window whose titlebar disappeared above top edge is clamped to monitor top
        let lost_top = rect(200, -400, 1000, 200);
        let clamped_top = ensure_rect_reachable_on_monitors(lost_top, &monitors, 96);
        assert_eq!(clamped_top.top, 0);
        assert_eq!(clamped_top.bottom - clamped_top.top, 600);
    }

    #[test]
    fn scale_margins_preserves_dpi_ratios() {
        let m96 = rect(7, 0, 7, 7);
        let m144 = scale_margins_for_dpi(m96, 96, 144);
        assert_eq!(m144, rect(11, 0, 11, 11));
    }
}
