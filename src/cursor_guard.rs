use std::sync::{
    atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU64, AtomicUsize, Ordering},
    Arc,
};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    ClipCursor, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClipCursor, GetForegroundWindow,
    GetSystemMetrics, GetWindowThreadProcessId, RegisterClassW, SetCursorPos, SetForegroundWindow,
    SetLayeredWindowAttributes, ShowWindow, LWA_ALPHA, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOWNOACTIVATE, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: i32) -> i32;
    fn BringWindowToTop(hwnd: *mut std::ffi::c_void) -> i32;
}

unsafe fn force_focus_shield(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    let fg = GetForegroundWindow();
    let cur_tid = GetCurrentThreadId();
    let fg_tid = if !fg.0.is_null() {
        GetWindowThreadProcessId(fg, None)
    } else {
        0
    };
    #[cfg(windows)]
    let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;
    #[cfg(windows)]
    let _ = BringWindowToTop(hwnd.0);
    let _ = SetForegroundWindow(hwnd);
    #[cfg(windows)]
    if attached {
        let _ = AttachThreadInput(fg_tid, cur_tid, 0);
    }
}

/// Owns the hidden 1x1 focus-proxy window on the main UI thread (which pumps Win32 messages)
/// so synchronous system broadcasts never stall waiting on a non-UI worker thread.
/// Created lazily only while Free Cursor mode is active and destroyed immediately on deactivation.
pub struct FocusProxyWindow {
    hwnd: HWND,
}

impl FocusProxyWindow {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: Creates a 1x1 transparent layered tool window on the main thread and makes it
        // visible (`SW_SHOWNOACTIVATE` with alpha=0) so `SetForegroundWindow` succeeds reliably on Win32.
        unsafe {
            let hmod = GetModuleHandleW(None)?;
            let class_name = w!("EasilithFocusProxy");

            let hinstance: windows::Win32::Foundation::HINSTANCE = hmod.into();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proxy_wnd_proc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED,
                class_name,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                HWND::default(),
                None,
                hinstance,
                None,
            )?;

            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            Ok(Self { hwnd })
        }
    }

    #[inline]
    pub fn hwnd_raw(&self) -> isize {
        self.hwnd.0 as isize
    }

    pub fn focus_shield_hwnd(hwnd_raw: isize) {
        if hwnd_raw == 0 {
            return;
        }
        // SAFETY: Releases ClipCursor and hands focus to the proxy window on the main thread.
        unsafe {
            let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
            let _ = ClipCursor(None);
            force_focus_shield(hwnd);
        }
    }
}

impl Drop for FocusProxyWindow {
    fn drop(&mut self) {
        // SAFETY: Destroys the proxy HWND on the owning main UI thread when deactivated or exiting.
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
        }
    }
}

/// Thread-safe handle used by the worker thread to release cursor confinement
/// and focus the lazily-created main-thread proxy window.
#[derive(Clone)]
pub struct CursorGuard {
    proxy_hwnd_raw: Arc<AtomicIsize>,
}

impl CursorGuard {
    pub fn new(proxy_hwnd_raw: Arc<AtomicIsize>) -> Self {
        Self { proxy_hwnd_raw }
    }

    /// Checks whether a game has restricted the cursor rectangle using `GetClipCursor`
    /// and only invokes `ClipCursor(None)` when a confining clip rect is actually detected.
    pub fn enforce_free_cursor(&self) {
        // SAFETY: Queries current cursor clip rect and compares against full virtual desktop bounds.
        unsafe {
            let mut current_clip = RECT::default();
            if GetClipCursor(&mut current_clip).is_ok() {
                let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
                let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);

                let is_confined = current_clip.left > vx
                    || current_clip.top > vy
                    || current_clip.right < (vx + vw)
                    || current_clip.bottom < (vy + vh);

                if is_confined {
                    let _ = ClipCursor(None);
                }
            } else {
                let _ = ClipCursor(None);
            }
        }
    }

    pub fn activate_focus_shield(&self) {
        // SAFETY: Releases ClipCursor immediately; if the main-thread proxy HWND already exists,
        // focuses it (otherwise `WM_APP_SYNC_FOCUS_PROXY` on the main thread creates and focuses it).
        unsafe {
            let _ = ClipCursor(None);
            let raw = self.proxy_hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                force_focus_shield(HWND(raw as *mut _));
            }
        }
    }
}

unsafe extern "system" fn proxy_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// ============================================================================
// Mixed-DPI Monitor Edge Smoothing (lock-free, zero-allocation WH_MOUSE_LL path)
// ============================================================================

const MAX_EDGE_MONITORS: usize = 8;
const EDGE_GAP_TOLERANCE_PX: i32 = 4;
const EDGE_ENTRY_INSET_PX: i32 = 2;
const EDGE_PUSH_COOLDOWN_MS: u64 = 120;
const EDGE_PUSH_STREAK_MIN: i32 = 4;
const EDGE_PUSH_STREAK_WINDOW_MS: u64 = 80;
const EDGE_CORNER_GUARD_PX: i32 = 24;

static EDGE_SMOOTH_ENABLED: AtomicBool = AtomicBool::new(true);
/// Odd value while writer updates monitor bounds; readers retry/skip cleanly with zero mutexes.
static EDGE_GEN: AtomicUsize = AtomicUsize::new(0);
static EDGE_MON_COUNT: AtomicUsize = AtomicUsize::new(0);
static EDGE_LEFT: [AtomicI32; MAX_EDGE_MONITORS] = [
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
];
static EDGE_TOP: [AtomicI32; MAX_EDGE_MONITORS] = [
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
];
static EDGE_RIGHT: [AtomicI32; MAX_EDGE_MONITORS] = [
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
];
static EDGE_BOTTOM: [AtomicI32; MAX_EDGE_MONITORS] = [
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
];

static EDGE_LAST_WARP_MS: AtomicU64 = AtomicU64::new(0);
static EDGE_LAST_PUSH_MS: AtomicU64 = AtomicU64::new(0);
static EDGE_PUSH_STREAK: AtomicI32 = AtomicI32::new(0);
/// 0 = none, 1 = right, 2 = left, 3 = bottom, 4 = top
static EDGE_PUSH_DIR: AtomicUsize = AtomicUsize::new(0);
static EDGE_LAST_X: AtomicI32 = AtomicI32::new(0);
static EDGE_LAST_Y: AtomicI32 = AtomicI32::new(0);
static EDGE_HAVE_LAST_POS: AtomicBool = AtomicBool::new(false);
static EDGE_LAST_MON_IDX: AtomicUsize = AtomicUsize::new(usize::MAX);

pub fn sync_edge_smoothing_config(enabled: bool) {
    EDGE_SMOOTH_ENABLED.store(enabled, Ordering::Release);
    if !enabled {
        EDGE_PUSH_STREAK.store(0, Ordering::Relaxed);
        EDGE_PUSH_DIR.store(0, Ordering::Relaxed);
        EDGE_HAVE_LAST_POS.store(false, Ordering::Relaxed);
        EDGE_LAST_MON_IDX.store(usize::MAX, Ordering::Relaxed);
    }
}

/// Refreshes the lock-free monitor rectangle snapshot off the hook thread
/// (call at daemon start, config toggle, display change, or power resume).
pub fn refresh_monitor_edges() {
    let monitors = crate::monitors::enumerate_monitors_fast();
    let count = monitors.len().min(MAX_EDGE_MONITORS);

    let g = EDGE_GEN.load(Ordering::Relaxed);
    // Begin odd write generation.
    let odd = if (g & 1) == 0 {
        g.wrapping_add(1)
    } else {
        g.wrapping_add(2)
    };
    EDGE_GEN.store(odd, Ordering::Release);
    std::sync::atomic::fence(Ordering::Release);

    for (i, mon) in monitors.iter().take(count).enumerate() {
        EDGE_LEFT[i].store(mon.rc_monitor.left, Ordering::Relaxed);
        EDGE_TOP[i].store(mon.rc_monitor.top, Ordering::Relaxed);
        EDGE_RIGHT[i].store(mon.rc_monitor.right, Ordering::Relaxed);
        EDGE_BOTTOM[i].store(mon.rc_monitor.bottom, Ordering::Relaxed);
    }
    EDGE_MON_COUNT.store(count, Ordering::Relaxed);

    std::sync::atomic::fence(Ordering::Release);
    EDGE_GEN.store(odd.wrapping_add(1), Ordering::Release);

    EDGE_PUSH_STREAK.store(0, Ordering::Relaxed);
    EDGE_PUSH_DIR.store(0, Ordering::Relaxed);
    EDGE_HAVE_LAST_POS.store(false, Ordering::Relaxed);
    EDGE_LAST_MON_IDX.store(usize::MAX, Ordering::Relaxed);
}

#[inline]
pub fn edge_smoothing_needs_mouse_hook() -> bool {
    EDGE_SMOOTH_ENABLED.load(Ordering::Acquire) && EDGE_MON_COUNT.load(Ordering::Acquire) > 1
}

#[inline]
fn reset_edge_push() {
    if EDGE_PUSH_STREAK.load(Ordering::Relaxed) != 0 {
        EDGE_PUSH_STREAK.store(0, Ordering::Relaxed);
    }
    if EDGE_PUSH_DIR.load(Ordering::Relaxed) != 0 {
        EDGE_PUSH_DIR.store(0, Ordering::Relaxed);
    }
}

/// Zero-allocation, lock-free mixed-DPI monitor seam smoother called from `WH_MOUSE_LL`.
/// Detects when the pointer hits or pushes against a non-overlapping overhang on a shared
/// monitor boundary and returns target physical coordinates on the adjacent monitor.
#[inline]
pub fn check_edge_warp(x: i32, y: i32, mut get_now_ms: impl FnMut() -> u64) -> Option<(i32, i32)> {
    if !EDGE_SMOOTH_ENABLED.load(Ordering::Relaxed) || EDGE_MON_COUNT.load(Ordering::Relaxed) < 2 {
        return None;
    }

    let have_last = EDGE_HAVE_LAST_POS.load(Ordering::Relaxed);
    let prev_x = EDGE_LAST_X.load(Ordering::Relaxed);
    let prev_y = EDGE_LAST_Y.load(Ordering::Relaxed);
    EDGE_HAVE_LAST_POS.store(true, Ordering::Relaxed);
    EDGE_LAST_X.store(x, Ordering::Relaxed);
    EDGE_LAST_Y.store(y, Ordering::Relaxed);
    if !have_last {
        return None;
    }

    let mut cached_now: Option<u64> = None;
    let mut now_ms = || *cached_now.get_or_insert_with(&mut get_now_ms);

    let last_warp = EDGE_LAST_WARP_MS.load(Ordering::Relaxed);
    if last_warp != 0 {
        if now_ms().saturating_sub(last_warp) < EDGE_PUSH_COOLDOWN_MS {
            return None;
        }
        EDGE_LAST_WARP_MS.store(0, Ordering::Relaxed);
    }

    // Seqlock read into stack array (zero heap allocation).
    let gen1 = EDGE_GEN.load(Ordering::Acquire);
    if (gen1 & 1) != 0 {
        return None;
    }
    let count = EDGE_MON_COUNT.load(Ordering::Relaxed).min(MAX_EDGE_MONITORS);
    if count < 2 {
        return None;
    }

    // Fast path for >99% of WM_MOUSEMOVE events: cursor stays strictly inside the interior
    // (>= 1 px from all four edges) of the last known monitor, so no edge warp can occur.
    let cached_idx = EDGE_LAST_MON_IDX.load(Ordering::Relaxed);
    if cached_idx < count {
        let al = EDGE_LEFT[cached_idx].load(Ordering::Relaxed);
        let at = EDGE_TOP[cached_idx].load(Ordering::Relaxed);
        let ar = EDGE_RIGHT[cached_idx].load(Ordering::Relaxed);
        let ab = EDGE_BOTTOM[cached_idx].load(Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Acquire);
        if EDGE_GEN.load(Ordering::Acquire) == gen1
            && prev_x >= al
            && prev_x < ar
            && prev_y >= at
            && prev_y < ab
            && x > al
            && x < ar.saturating_sub(1)
            && y > at
            && y < ab.saturating_sub(1)
        {
            reset_edge_push();
            return None;
        }
    }

    let mut rects = [(0i32, 0i32, 0i32, 0i32); MAX_EDGE_MONITORS];
    for i in 0..count {
        rects[i] = (
            EDGE_LEFT[i].load(Ordering::Relaxed),
            EDGE_TOP[i].load(Ordering::Relaxed),
            EDGE_RIGHT[i].load(Ordering::Relaxed),
            EDGE_BOTTOM[i].load(Ordering::Relaxed),
        );
    }
    std::sync::atomic::fence(Ordering::Acquire);
    if EDGE_GEN.load(Ordering::Acquire) != gen1 {
        return None;
    }

    // Identify the source monitor containing the previous cursor position (or current clamped).
    let mut src_idx: Option<usize> = None;
    for (i, &(l, t, r, b)) in rects.iter().take(count).enumerate() {
        if prev_x >= l && prev_x < r && prev_y >= t && prev_y < b {
            src_idx = Some(i);
            break;
        }
    }
    let Some(si) = src_idx else {
        reset_edge_push();
        return None;
    };
    EDGE_LAST_MON_IDX.store(si, Ordering::Relaxed);

    // If the cursor is already cleanly inside another monitor, no seam stick occurred.
    for (i, &(l, t, r, b)) in rects.iter().take(count).enumerate() {
        if i != si && x >= l && x < r && y >= t && y < b {
            EDGE_LAST_MON_IDX.store(i, Ordering::Relaxed);
            reset_edge_push();
            return None;
        }
    }

    let (al, at, ar, ab) = rects[si];
    let dx = x.saturating_sub(prev_x);
    let dy = y.saturating_sub(prev_y);

    // Determine whether the pointer crossed or pushed against a boundary of monitor `A`.
    // Preserve an active push streak when Windows clamps `mouse_info.pt` onto the boundary pixel.
    // `dir`: 1 = right, 2 = left, 3 = bottom, 4 = top.
    let active_dir = EDGE_PUSH_DIR.load(Ordering::Relaxed);
    let (dir, overshoot) = if x >= ar || (x == ar - 1 && (dx > 0 || (dx == 0 && active_dir == 1)))
    {
        (1usize, x >= ar)
    } else if x < al || (x == al && (dx < 0 || (dx == 0 && active_dir == 2))) {
        (2usize, x < al)
    } else if y >= ab || (y == ab - 1 && (dy > 0 || (dy == 0 && active_dir == 3))) {
        (3usize, y >= ab)
    } else if y < at || (y == at && (dy < 0 || (dy == 0 && active_dir == 4))) {
        (4usize, y < at)
    } else {
        reset_edge_push();
        return None;
    };

    // Guard the extreme outer corners of monitor A so clicking maximized window close `×` buttons
    // or the Start/corner hot targets never teleports unexpectedly across a height mismatch.
    let near_outer_corner = match dir {
        1 | 2 => y < at.saturating_add(EDGE_CORNER_GUARD_PX) || y >= ab.saturating_sub(EDGE_CORNER_GUARD_PX),
        3 | 4 => x < al.saturating_add(EDGE_CORNER_GUARD_PX) || x >= ar.saturating_sub(EDGE_CORNER_GUARD_PX),
        _ => false,
    };
    if near_outer_corner {
        reset_edge_push();
        return None;
    }

    // Require either an actual raw overshoot beyond monitor A's edge OR a brief rapid push streak
    // so gently hovering near a window's close `×` button in the corner never jumps unexpectedly.
    let ready_to_warp = if overshoot {
        true
    } else {
        let t = now_ms();
        let last_push = EDGE_LAST_PUSH_MS.load(Ordering::Relaxed);
        let prev_dir = EDGE_PUSH_DIR.load(Ordering::Relaxed);
        EDGE_LAST_PUSH_MS.store(t, Ordering::Relaxed);
        EDGE_PUSH_DIR.store(dir, Ordering::Relaxed);
        let next_streak = if prev_dir == dir && t.saturating_sub(last_push) <= EDGE_PUSH_STREAK_WINDOW_MS {
            EDGE_PUSH_STREAK.load(Ordering::Relaxed).saturating_add(1)
        } else {
            1
        };
        EDGE_PUSH_STREAK.store(next_streak, Ordering::Relaxed);
        next_streak >= EDGE_PUSH_STREAK_MIN
    };

    if !ready_to_warp {
        return None;
    }

    let mut best_target: Option<(i32, i32, i32)> = None; // (distance, target_x, target_y)

    for (j, &(bl, bt, br, bb)) in rects.iter().take(count).enumerate() {
        if j == si {
            continue;
        }
        let candidate = match dir {
            1 => {
                // Moving right from A -> B on A's right edge.
                let gap = (bl.saturating_sub(ar)).abs();
                if gap <= EDGE_GAP_TOLERANCE_PX && !(y >= bt && y < bb) {
                    // Only warp across a height mismatch (when B actually extends nearby vertically).
                    let overlap_top = at.max(bt);
                    let overlap_bottom = ab.min(bb);
                    if overlap_bottom > overlap_top && bb > bt + 1 {
                        // Avoid stealing clicks right inside the extreme outer corner if very far from overlap.
                        let dist = if y < bt { bt - y } else { y - (bb - 1) };
                        let min_y = bt.saturating_add(EDGE_ENTRY_INSET_PX);
                        let max_y = bb.saturating_sub(EDGE_ENTRY_INSET_PX + 1).max(min_y);
                        let ty = if y < bt {
                            min_y
                        } else {
                            max_y
                        };
                        let tx = bl.saturating_add(EDGE_ENTRY_INSET_PX).min(br - 1);
                        Some((dist, tx, ty))
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            2 => {
                // Moving left from A -> B on A's left edge.
                let gap = (al.saturating_sub(br)).abs();
                if gap <= EDGE_GAP_TOLERANCE_PX && !(y >= bt && y < bb) {
                    let overlap_top = at.max(bt);
                    let overlap_bottom = ab.min(bb);
                    if overlap_bottom > overlap_top && bb > bt + 1 {
                        let dist = if y < bt { bt - y } else { y - (bb - 1) };
                        let min_y = bt.saturating_add(EDGE_ENTRY_INSET_PX);
                        let max_y = bb.saturating_sub(EDGE_ENTRY_INSET_PX + 1).max(min_y);
                        let ty = if y < bt { min_y } else { max_y };
                        let tx = br.saturating_sub(EDGE_ENTRY_INSET_PX + 1).max(bl);
                        Some((dist, tx, ty))
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            3 => {
                // Moving down from A -> B on A's bottom edge.
                let gap = (bt.saturating_sub(ab)).abs();
                if gap <= EDGE_GAP_TOLERANCE_PX && !(x >= bl && x < br) {
                    let overlap_left = al.max(bl);
                    let overlap_right = ar.min(br);
                    if overlap_right > overlap_left && br > bl + 1 {
                        let dist = if x < bl { bl - x } else { x - (br - 1) };
                        let min_x = bl.saturating_add(EDGE_ENTRY_INSET_PX);
                        let max_x = br.saturating_sub(EDGE_ENTRY_INSET_PX + 1).max(min_x);
                        let tx = if x < bl { min_x } else { max_x };
                        let ty = bt.saturating_add(EDGE_ENTRY_INSET_PX).min(bb - 1);
                        Some((dist, tx, ty))
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            4 => {
                // Moving up from A -> B on A's top edge.
                let gap = (at.saturating_sub(bb)).abs();
                if gap <= EDGE_GAP_TOLERANCE_PX && !(x >= bl && x < br) {
                    let overlap_left = al.max(bl);
                    let overlap_right = ar.min(br);
                    if overlap_right > overlap_left && br > bl + 1 {
                        let dist = if x < bl { bl - x } else { x - (br - 1) };
                        let min_x = bl.saturating_add(EDGE_ENTRY_INSET_PX);
                        let max_x = br.saturating_sub(EDGE_ENTRY_INSET_PX + 1).max(min_x);
                        let tx = if x < bl { min_x } else { max_x };
                        let ty = bb.saturating_sub(EDGE_ENTRY_INSET_PX + 1).max(bt);
                        Some((dist, tx, ty))
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            _ => None,
        };

        if let Some(cand) = candidate {
            if best_target.map_or(true, |cur| cand.0 < cur.0) {
                best_target = Some(cand);
            }
        }
    }

    if let Some((_, tx, ty)) = best_target {
        EDGE_LAST_WARP_MS.store(now_ms(), Ordering::Relaxed);
        reset_edge_push();
        return Some((tx, ty));
    }

    None
}

/// Moves the cursor on the worker thread unless a game/app is actively confining it via
/// `ClipCursor` (ignored when Free Cursor mode is active).
pub fn warp_cursor_if_unconfined(x: i32, y: i32, free_cursor_active: bool) {
    // SAFETY: Read-only clip rect query followed by best-effort SetCursorPos.
    unsafe {
        if !free_cursor_active {
            let mut clip = RECT::default();
            if GetClipCursor(&mut clip).is_ok() {
                let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
                let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
                let is_confined = clip.left > vx
                    || clip.top > vy
                    || clip.right < (vx + vw)
                    || clip.bottom < (vy + vh);
                if is_confined {
                    return;
                }
            }
        }
        let _ = SetCursorPos(x, y);
    }
}
