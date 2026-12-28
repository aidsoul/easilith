use crate::config::{query_window_exe_name, utf16_eq_ascii};
use crate::monitors::{
    get_adjacent_monitor, get_monitor_for_window, get_window_dpi, MonitorDescriptor,
};
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Mutex, OnceLock,
};
use windows::Win32::Foundation::{
    GetLastError, SetLastError, BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WIN32_ERROR,
    WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetClassNameW, GetLayeredWindowAttributes, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    IsZoomed, SendMessageTimeoutW, SetForegroundWindow, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, ShowWindowAsync, WindowFromPoint, GA_ROOT,
    GA_ROOTOWNER, GWLP_HWNDPARENT, GWL_EXSTYLE, GWL_STYLE, HTCAPTION, HTCLIENT, HTTRANSPARENT,
    HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, LAYERED_WINDOW_ATTRIBUTES_FLAGS,
    LWA_ALPHA, LWA_COLORKEY, SMTO_ABORTIFHUNG, SMTO_BLOCK, SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE,
    SW_RESTORE, SW_SHOW, WM_NCHITTEST, WM_NULL,
    WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_MAXIMIZE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
    WS_THICKFRAME,
};

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn GetSystemMetricsForDpi(nindex: i32, dpi: u32) -> i32;
}

const SM_CYCAPTION_ID: i32 = 4;
const SM_CYFRAME_ID: i32 = 33;
const SM_CXPADDEDBORDER_ID: i32 = 92;

static ROLLED_WINDOW_COUNT: AtomicUsize = AtomicUsize::new(0);
static ROLLED_HWNDS: OnceLock<Mutex<HashSet<isize>>> = OnceLock::new();

/// Fast-path check indicating whether `hwnd` is currently rolled up to its titlebar height.
/// Zero lock overhead when no windows are rolled.
#[inline]
pub fn is_window_rolled(hwnd: HWND) -> bool {
    if ROLLED_WINDOW_COUNT.load(Ordering::Relaxed) == 0 || hwnd.0.is_null() {
        return false;
    }
    ROLLED_HWNDS
        .get()
        .and_then(|m| m.lock().ok())
        .map(|set| set.contains(&(hwnd.0 as isize)))
        .unwrap_or(false)
}

fn sync_rolled_registry(rolled_map: &HashMap<isize, RolledWindowState>) {
    let count = rolled_map.len();
    if count == 0 && ROLLED_WINDOW_COUNT.load(Ordering::Relaxed) == 0 {
        return;
    }
    let lock = ROLLED_HWNDS.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(mut set) = lock.lock() {
        set.clear();
        set.extend(rolled_map.keys().copied());
        ROLLED_WINDOW_COUNT.store(set.len(), Ordering::Release);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderlessMode {
    Fullscreen,
    Compact,
}

#[derive(Debug, Clone)]
pub struct SavedWindowState {
    pub process_id: u32,
    pub style: isize,
    pub ex_style: isize,
    pub rect: RECT,
    pub was_maximized: bool,
    pub mode: BorderlessMode,
}

#[derive(Debug, Clone)]
pub struct RolledWindowState {
    pub process_id: u32,
    pub original_raw_height: i32,
    pub was_maximized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollOutcome {
    Rolled,
    Unrolled,
    UnsupportedMinHeight,
    NoOp,
}

#[derive(Debug, Clone)]
pub struct HiddenWindowInfo {
    pub hwnd_raw: isize,
    pub pid: u32,
    pub title: String,
    pub exe_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridSlot {
    LeftHalf,
    RightHalf,
    TopHalf,
    BottomHalf,
    TopLeftQuarter,
    TopRightQuarter,
    BottomLeftQuarter,
    BottomRightQuarter,
    LeftThird,
    CenterThird,
    RightThird,
    LeftTwoThirds,
    RightTwoThirds,
}

pub const GRID_CYCLE_PRESETS: [GridSlot; 9] = [
    GridSlot::LeftHalf,
    GridSlot::RightHalf,
    GridSlot::LeftTwoThirds,
    GridSlot::CenterThird,
    GridSlot::RightTwoThirds,
    GridSlot::TopLeftQuarter,
    GridSlot::TopRightQuarter,
    GridSlot::BottomLeftQuarter,
    GridSlot::BottomRightQuarter,
];

/// Computes a seamless pixel-aligned destination rect inside `work` for a tiling slot.
#[inline]
pub fn compute_grid_rect(work: RECT, slot: GridSlot) -> RECT {
    let w = (work.right - work.left).max(0) as i64;
    let h = (work.bottom - work.top).max(0) as i64;
    let mid_x = work.left + (w / 2) as i32;
    let mid_y = work.top + (h / 2) as i32;
    let third_x1 = work.left + (w / 3) as i32;
    let third_x2 = work.left + ((w * 2) / 3) as i32;

    match slot {
        GridSlot::LeftHalf => RECT {
            left: work.left,
            top: work.top,
            right: mid_x,
            bottom: work.bottom,
        },
        GridSlot::RightHalf => RECT {
            left: mid_x,
            top: work.top,
            right: work.right,
            bottom: work.bottom,
        },
        GridSlot::TopHalf => RECT {
            left: work.left,
            top: work.top,
            right: work.right,
            bottom: mid_y,
        },
        GridSlot::BottomHalf => RECT {
            left: work.left,
            top: mid_y,
            right: work.right,
            bottom: work.bottom,
        },
        GridSlot::TopLeftQuarter => RECT {
            left: work.left,
            top: work.top,
            right: mid_x,
            bottom: mid_y,
        },
        GridSlot::TopRightQuarter => RECT {
            left: mid_x,
            top: work.top,
            right: work.right,
            bottom: mid_y,
        },
        GridSlot::BottomLeftQuarter => RECT {
            left: work.left,
            top: mid_y,
            right: mid_x,
            bottom: work.bottom,
        },
        GridSlot::BottomRightQuarter => RECT {
            left: mid_x,
            top: mid_y,
            right: work.right,
            bottom: work.bottom,
        },
        GridSlot::LeftThird => RECT {
            left: work.left,
            top: work.top,
            right: third_x1,
            bottom: work.bottom,
        },
        GridSlot::CenterThird => RECT {
            left: third_x1,
            top: work.top,
            right: third_x2,
            bottom: work.bottom,
        },
        GridSlot::RightThird => RECT {
            left: third_x2,
            top: work.top,
            right: work.right,
            bottom: work.bottom,
        },
        GridSlot::LeftTwoThirds => RECT {
            left: work.left,
            top: work.top,
            right: third_x2,
            bottom: work.bottom,
        },
        GridSlot::RightTwoThirds => RECT {
            left: third_x1,
            top: work.top,
            right: work.right,
            bottom: work.bottom,
        },
    }
}

pub struct WindowStateTracker {
    borderless_map: HashMap<isize, SavedWindowState>,
    rolled_map: HashMap<isize, RolledWindowState>,
    grid_cycle_map: HashMap<isize, (u32, usize)>,
    hidden_to_tray: Vec<HiddenWindowInfo>,
}

impl WindowStateTracker {
    pub fn new() -> Self {
        Self {
            borderless_map: HashMap::new(),
            rolled_map: HashMap::new(),
            grid_cycle_map: HashMap::new(),
            hidden_to_tray: Vec::new(),
        }
    }

    /// Periodically purges stale HWND entries to prevent memory leaks and ABA handle reuse bugs.
    fn prune_closed_windows(&mut self) {
        self.borderless_map.retain(|&raw_hwnd, saved| {
            let hwnd = HWND(raw_hwnd as *mut _);
            // SAFETY: IsWindow and GetWindowThreadProcessId are safe read-only handle checks.
            unsafe {
                if !IsWindow(hwnd).as_bool() {
                    return false;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                pid == saved.process_id
            }
        });
        self.rolled_map.retain(|&raw_hwnd, saved| {
            let hwnd = HWND(raw_hwnd as *mut _);
            // SAFETY: IsWindow and GetWindowThreadProcessId are safe read-only handle checks.
            unsafe {
                if !IsWindow(hwnd).as_bool() {
                    return false;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                pid == saved.process_id
            }
        });
        self.grid_cycle_map.retain(|&raw_hwnd, (saved_pid, _)| {
            let hwnd = HWND(raw_hwnd as *mut _);
            // SAFETY: IsWindow and GetWindowThreadProcessId are safe read-only handle checks.
            unsafe {
                if !IsWindow(hwnd).as_bool() {
                    return false;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                pid == *saved_pid
            }
        });
        sync_rolled_registry(&self.rolled_map);
    }

    pub fn prune_hidden_windows(&mut self) {
        self.hidden_to_tray.retain(|info| {
            let hwnd = HWND(info.hwnd_raw as *mut _);
            // SAFETY: Read-only window validity and PID verification.
            unsafe {
                if !IsWindow(hwnd).as_bool() {
                    return false;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                pid == info.pid
            }
        });
    }

    pub fn hidden_windows_snapshot(&mut self) -> Vec<HiddenWindowInfo> {
        self.prune_hidden_windows();
        self.hidden_to_tray.clone()
    }

    pub fn borderless_handles(&mut self) -> Vec<isize> {
        self.prune_closed_windows();
        self.borderless_map.keys().copied().collect()
    }

    pub fn compact_borderless_handles(&mut self) -> Vec<isize> {
        self.prune_closed_windows();
        self.borderless_map
            .iter()
            .filter(|(_, s)| s.mode == BorderlessMode::Compact)
            .map(|(&h, _)| h)
            .collect()
    }

    pub fn rolled_handles(&mut self) -> Vec<isize> {
        self.prune_closed_windows();
        self.rolled_map.keys().copied().collect()
    }

    pub fn hide_window_to_tray(&mut self, hwnd: HWND) {
        self.prune_hidden_windows();
        if !is_valid_target_window(hwnd) {
            return;
        }
        // SAFETY: Querying owning PID, caption, exe name, and hiding validated responsive top-level window.
        unsafe {
            if !is_window_responsive(hwnd) {
                return;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let mut title_buf = [0u16; 128];
            let title_len = GetWindowTextW(hwnd, &mut title_buf);
            let title = if title_len > 0 {
                String::from_utf16_lossy(&title_buf[..title_len as usize])
                    .trim()
                    .to_string()
            } else {
                String::new()
            };
            let exe_name = query_window_exe_name(hwnd).unwrap_or_default();

            let _ = ShowWindow(hwnd, SW_HIDE);
            // Verify the window actually became hidden (UIPI-protected windows stay visible).
            if !IsWindowVisible(hwnd).as_bool() {
                let raw = hwnd.0 as isize;
                if !self
                    .hidden_to_tray
                    .iter()
                    .any(|info| info.hwnd_raw == raw && info.pid == pid)
                {
                    let display_title = if !title.is_empty() {
                        title
                    } else if !exe_name.is_empty() {
                        exe_name.clone()
                    } else {
                        "Без заголовка".into()
                    };
                    self.hidden_to_tray.push(HiddenWindowInfo {
                        hwnd_raw: raw,
                        pid,
                        title: display_title,
                        exe_name,
                    });
                }
            }
        }
    }

    pub fn restore_hidden_window(&mut self, raw_hwnd: isize, expected_pid: u32) -> bool {
        let Some(pos) = self
            .hidden_to_tray
            .iter()
            .position(|info| info.hwnd_raw == raw_hwnd && info.pid == expected_pid)
        else {
            return false;
        };
        let info = self.hidden_to_tray.remove(pos);
        let hwnd = HWND(info.hwnd_raw as *mut _);
        // SAFETY: Verifies handle validity and PID match before restoring visibility and focus.
        unsafe {
            if IsWindow(hwnd).as_bool() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == info.pid {
                    let _ = ShowWindowAsync(hwnd, SW_SHOW);
                    if is_window_responsive(hwnd) {
                        let _ = SetForegroundWindow(hwnd);
                    }
                    return true;
                }
            }
        }
        false
    }

    pub fn restore_all_hidden_windows(&mut self) {
        for info in self.hidden_to_tray.drain(..) {
            let hwnd = HWND(info.hwnd_raw as *mut _);
            // SAFETY: Verifies handle validity and PID match before restoring visibility.
            unsafe {
                if IsWindow(hwnd).as_bool() {
                    let mut pid = 0u32;
                    GetWindowThreadProcessId(hwnd, Some(&mut pid));
                    if pid == info.pid {
                        let _ = ShowWindow(hwnd, SW_SHOW);
                    }
                }
            }
        }
    }

    pub fn restore_all_borderless_windows(&mut self) {
        for (raw_hwnd, saved) in self.borderless_map.drain() {
            let hwnd = HWND(raw_hwnd as *mut _);
            // SAFETY: Verifies handle validity, PID match, and responsiveness before restoring frame.
            unsafe {
                if !IsWindow(hwnd).as_bool() || !is_window_responsive(hwnd) {
                    continue;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid != saved.process_id {
                    continue;
                }
                SetWindowLongPtrW(hwnd, GWL_STYLE, saved.style);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, saved.ex_style);
                let swp_flags = if saved.was_maximized {
                    SWP_FRAMECHANGED | SWP_NOZORDER
                } else {
                    SWP_FRAMECHANGED | SWP_NOZORDER | SWP_ASYNCWINDOWPOS
                };
                let _ = SetWindowPos(
                    hwnd,
                    HWND_NOTOPMOST,
                    saved.rect.left,
                    saved.rect.top,
                    saved.rect.right - saved.rect.left,
                    saved.rect.bottom - saved.rect.top,
                    swp_flags,
                );
                if saved.was_maximized {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            }
        }
    }

    pub fn toggle_borderless(&mut self, hwnd: HWND) -> windows::core::Result<()> {
        self.prune_closed_windows();

        if !is_valid_target_window(hwnd) || !unsafe { is_window_responsive(hwnd) } {
            return Ok(());
        }

        let mut current_pid = 0u32;
        // SAFETY: GetWindowThreadProcessId safely retrieves the process ID of `hwnd`.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut current_pid));
        }

        let key = hwnd.0 as isize;
        if let Some(saved) = self.borderless_map.remove(&key) {
            if saved.process_id == current_pid {
                // SAFETY: Restoring saved style bits and geometry on a PID-verified HWND.
                // Avoid SWP_ASYNCWINDOWPOS when re-maximizing so SW_MAXIMIZE applies after geometry update.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWL_STYLE, saved.style);
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, saved.ex_style);
                    let swp_flags = if saved.was_maximized {
                        SWP_FRAMECHANGED | SWP_NOZORDER
                    } else {
                        SWP_FRAMECHANGED | SWP_NOZORDER | SWP_ASYNCWINDOWPOS
                    };
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_NOTOPMOST,
                        saved.rect.left,
                        saved.rect.top,
                        saved.rect.right - saved.rect.left,
                        saved.rect.bottom - saved.rect.top,
                        swp_flags,
                    );
                    if saved.was_maximized {
                        let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    }
                }
                if self.rolled_map.remove(&key).is_some() {
                    sync_rolled_registry(&self.rolled_map);
                }
                return Ok(());
            }
        }

        // SAFETY: Do not enter borderless mode for minimized windows (which report off-screen rects).
        if unsafe { IsIconic(hwnd).as_bool() } {
            return Ok(());
        }

        if self.rolled_map.contains_key(&key) {
            self.unroll_window_sync(hwnd, current_pid);
        }

        let Some(mon) = get_monitor_for_window(hwnd) else {
            return Ok(());
        };

        // SAFETY: Stripping WS_CAPTION / WS_THICKFRAME with UIPI access-denied error check.
        unsafe {
            let was_maximized = IsZoomed(hwnd).as_bool();
            if was_maximized {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                // Synchronize with target window thread so SW_RESTORE updates normal rect/style
                // before GetWindowRect captures it.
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
            }

            // Read style/ex_style/rect AFTER restoring from maximized state and clear WS_MAXIMIZE
            // so neither the saved normal style nor the new borderless style retains WS_MAXIMIZE.
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) & !(WS_MAXIMIZE.0 as isize);
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);

            let mut rect = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rect);

            let chrome_bits = (WS_CAPTION.0
                | WS_THICKFRAME.0
                | WS_BORDER.0
                | WS_DLGFRAME.0
                | WS_SYSMENU.0
                | WS_MAXIMIZE.0) as isize;
            let new_style = (style & !chrome_bits) | (WS_POPUP.0 as isize);

            SetLastError(WIN32_ERROR(0));
            let prev = SetWindowLongPtrW(hwnd, GWL_STYLE, new_style);
            if prev == 0 && GetLastError() != WIN32_ERROR(0) {
                // Blocked by UIPI (target window belongs to an elevated process)
                if was_maximized {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
                return Ok(());
            }

            self.borderless_map.insert(
                key,
                SavedWindowState {
                    process_id: current_pid,
                    style,
                    ex_style,
                    rect,
                    was_maximized,
                    mode: BorderlessMode::Fullscreen,
                },
            );

            let width = mon.rc_monitor.right - mon.rc_monitor.left;
            let height = mon.rc_monitor.bottom - mon.rc_monitor.top;

            let _ = SetWindowPos(
                hwnd,
                HWND_TOP,
                mon.rc_monitor.left,
                mon.rc_monitor.top,
                width,
                height,
                SWP_FRAMECHANGED | SWP_ASYNCWINDOWPOS,
            );
        }

        Ok(())
    }

    /// Applies fullscreen borderless mode only if `hwnd` is not already tracked in `borderless_map`.
    /// Returns `Ok(true)` when newly applied (caller owns auto-restore tracking).
    pub fn ensure_borderless(&mut self, hwnd: HWND) -> windows::core::Result<bool> {
        self.prune_closed_windows();
        if !is_valid_target_window(hwnd) || !unsafe { is_window_responsive(hwnd) } {
            return Ok(false);
        }
        let mut current_pid = 0u32;
        // SAFETY: Read-only PID query on a validated window handle.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut current_pid));
        }
        if current_pid == 0 {
            return Ok(false);
        }
        let key = hwnd.0 as isize;
        if self
            .borderless_map
            .get(&key)
            .map(|s| s.process_id == current_pid)
            .unwrap_or(false)
        {
            return Ok(false);
        }
        self.toggle_borderless(hwnd)?;
        Ok(self
            .borderless_map
            .get(&key)
            .map(|s| s.process_id == current_pid)
            .unwrap_or(false))
    }

    /// Returns `true` if `raw_hwnd` is currently tracked in `borderless_map` for `expected_pid`.
    pub fn has_borderless_pid(&self, raw_hwnd: isize, expected_pid: u32) -> bool {
        self.borderless_map
            .get(&raw_hwnd)
            .map(|s| s.process_id == expected_pid)
            .unwrap_or(false)
    }

    /// Restores a previously borderless window only if it is still valid and belongs to `expected_pid`.
    /// Leaves the saved state intact if the window is alive with matching PID but temporarily hung.
    pub fn restore_borderless_if_pid(&mut self, raw_hwnd: isize, expected_pid: u32) -> bool {
        if !self.has_borderless_pid(raw_hwnd, expected_pid) {
            return false;
        }
        let hwnd = HWND(raw_hwnd as *mut _);
        // SAFETY: Validates HWND liveness, PID ownership, and responsiveness before removing/restoring.
        unsafe {
            if !IsWindow(hwnd).as_bool() {
                self.borderless_map.remove(&raw_hwnd);
                return false;
            }
            let mut cur_pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut cur_pid));
            if cur_pid != expected_pid {
                self.borderless_map.remove(&raw_hwnd);
                return false;
            }
            if !is_window_responsive(hwnd) {
                return false;
            }
        }
        let Some(saved) = self.borderless_map.remove(&raw_hwnd) else {
            return false;
        };
        // SAFETY: Window was validated alive, responsive, and PID-matched above.
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_STYLE, saved.style);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, saved.ex_style);
            let swp_flags = if saved.was_maximized {
                SWP_FRAMECHANGED | SWP_NOZORDER
            } else {
                SWP_FRAMECHANGED | SWP_NOZORDER | SWP_ASYNCWINDOWPOS
            };
            let _ = SetWindowPos(
                hwnd,
                HWND_NOTOPMOST,
                saved.rect.left,
                saved.rect.top,
                saved.rect.right - saved.rect.left,
                saved.rect.bottom - saved.rect.top,
                swp_flags,
            );
            if saved.was_maximized {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
        }
        if self.rolled_map.remove(&raw_hwnd).is_some() {
            sync_rolled_registry(&self.rolled_map);
        }
        true
    }

    /// Places `hwnd` into the requested grid slot on its current monitor's work area.
    pub fn tile_window(&mut self, hwnd: HWND, slot: GridSlot) -> windows::core::Result<()> {
        self.prune_closed_windows();
        if !is_valid_target_window(hwnd) || !unsafe { is_window_responsive(hwnd) } {
            return Ok(());
        }
        let Some(mon) = get_monitor_for_window(hwnd) else {
            return Ok(());
        };
        if mon.rc_work.right <= mon.rc_work.left || mon.rc_work.bottom <= mon.rc_work.top {
            return Ok(());
        }
        let key = hwnd.0 as isize;
        let mut current_pid = 0u32;
        // SAFETY: Validated window handle queries and restoration before grid positioning.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut current_pid));
            if self.rolled_map.contains_key(&key) {
                self.unroll_window_sync(hwnd, current_pid);
            }
            if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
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
            }
        }

        let target_vis = compute_grid_rect(mon.rc_work, slot);
        let margins = get_shadow_border_margins(hwnd).unwrap_or_default();
        let raw_x = target_vis.left - margins.left;
        let raw_y = target_vis.top - margins.top;
        let raw_w = (target_vis.right - target_vis.left + margins.left + margins.right).max(64);
        let raw_h = (target_vis.bottom - target_vis.top + margins.top + margins.bottom).max(48);

        // SAFETY: Repositioning validated responsive top-level window with DWM shadow compensation.
        unsafe {
            SetWindowPos(
                hwnd,
                HWND::default(),
                raw_x,
                raw_y,
                raw_w,
                raw_h,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            )?;
        }

        if let Some(pos) = GRID_CYCLE_PRESETS.iter().position(|&s| s == slot) {
            if current_pid != 0 {
                self.grid_cycle_map.insert(key, (current_pid, pos));
            }
        }
        crate::window_memory::notify_window_moved(hwnd);
        Ok(())
    }

    /// Cycles `hwnd` through `GRID_CYCLE_PRESETS` (halves, thirds/two-thirds, quarters).
    pub fn cycle_window_grid(&mut self, hwnd: HWND) -> windows::core::Result<()> {
        self.prune_closed_windows();
        if !is_valid_target_window(hwnd) {
            return Ok(());
        }
        let mut current_pid = 0u32;
        // SAFETY: Read-only PID query on a validated window handle.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut current_pid));
        }
        if current_pid == 0 {
            return Ok(());
        }
        let key = hwnd.0 as isize;
        let next_idx = match self.grid_cycle_map.get(&key).copied() {
            Some((pid, idx)) if pid == current_pid => (idx + 1) % GRID_CYCLE_PRESETS.len(),
            _ => 0,
        };
        self.tile_window(hwnd, GRID_CYCLE_PRESETS[next_idx])
    }

    /// Toggles compact borderless mode: strips window frame/caption (`WS_CAPTION | WS_THICKFRAME |
    /// WS_BORDER | WS_DLGFRAME`) while preserving the window's current visible size and position.
    /// Shares `borderless_map` with `toggle_borderless` so original styles are never lost.
    pub fn toggle_compact_borderless(&mut self, hwnd: HWND) -> windows::core::Result<bool> {
        self.prune_closed_windows();

        if !is_valid_target_window(hwnd) || !unsafe { is_window_responsive(hwnd) } {
            return Ok(false);
        }

        let mut current_pid = 0u32;
        // SAFETY: Read-only PID query on a validated window handle.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut current_pid));
        }

        let key = hwnd.0 as isize;
        if let Some(saved) = self.borderless_map.remove(&key) {
            if saved.process_id == current_pid {
                // SAFETY: Restoring original saved style bits and geometry on a PID-verified HWND.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWL_STYLE, saved.style);
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, saved.ex_style);
                    let swp_flags = if saved.was_maximized {
                        SWP_FRAMECHANGED | SWP_NOZORDER
                    } else {
                        SWP_FRAMECHANGED | SWP_NOZORDER | SWP_ASYNCWINDOWPOS
                    };
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_NOTOPMOST,
                        saved.rect.left,
                        saved.rect.top,
                        saved.rect.right - saved.rect.left,
                        saved.rect.bottom - saved.rect.top,
                        swp_flags,
                    );
                    if saved.was_maximized {
                        let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    }
                }
                if self.rolled_map.remove(&key).is_some() {
                    sync_rolled_registry(&self.rolled_map);
                }
                return Ok(false);
            }
        }

        // SAFETY: Never enter compact borderless for minimized windows.
        if unsafe { IsIconic(hwnd).as_bool() } {
            return Ok(false);
        }

        // If the window is currently rolled up to its titlebar, unroll it synchronously first
        // so `borderless_map` captures its true unrolled bounds rather than a 36px strip.
        if self.rolled_map.contains_key(&key) {
            self.unroll_window_sync(hwnd, current_pid);
        }

        // SAFETY: Strips frame chrome while preserving current visible bounds and checking UIPI.
        unsafe {
            let vis_rect = get_accurate_window_rect(hwnd)?;
            let was_maximized = IsZoomed(hwnd).as_bool();
            if was_maximized {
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
            }

            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) & !(WS_MAXIMIZE.0 as isize);
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let mut raw_rect = RECT::default();
            let _ = GetWindowRect(hwnd, &mut raw_rect);

            let chrome_bits =
                (WS_CAPTION.0 | WS_THICKFRAME.0 | WS_BORDER.0 | WS_DLGFRAME.0 | WS_MAXIMIZE.0)
                    as isize;
            let new_style = style & !chrome_bits;

            SetLastError(WIN32_ERROR(0));
            let prev = SetWindowLongPtrW(hwnd, GWL_STYLE, new_style);
            if prev == 0 && GetLastError() != WIN32_ERROR(0) {
                if was_maximized {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
                return Ok(false);
            }

            self.borderless_map.insert(
                key,
                SavedWindowState {
                    process_id: current_pid,
                    style,
                    ex_style,
                    rect: raw_rect,
                    was_maximized,
                    mode: BorderlessMode::Compact,
                },
            );

            let width = (vis_rect.right - vis_rect.left).max(64);
            let height = (vis_rect.bottom - vis_rect.top).max(32);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOP,
                vis_rect.left,
                vis_rect.top,
                width,
                height,
                SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            );
        }

        Ok(true)
    }

    /// Restores all windows currently rolled up to their titlebar height.
    pub fn restore_all_rolled_windows(&mut self) {
        for (raw_hwnd, saved) in self.rolled_map.drain() {
            let hwnd = HWND(raw_hwnd as *mut _);
            // SAFETY: Verifies handle validity, PID match, and responsiveness before restoring height.
            unsafe {
                if !IsWindow(hwnd).as_bool() || !is_window_responsive(hwnd) {
                    continue;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid != saved.process_id {
                    continue;
                }
                let mut cur_rect = RECT::default();
                if GetWindowRect(hwnd, &mut cur_rect).is_ok() {
                    let width = (cur_rect.right - cur_rect.left).max(64);
                    let swp_flags = if saved.was_maximized {
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE
                    } else {
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS
                    };
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        0,
                        0,
                        width,
                        saved.original_raw_height.max(64),
                        swp_flags,
                    );
                }
                if saved.was_maximized {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            }
        }
        sync_rolled_registry(&self.rolled_map);
    }

    /// Synchronously unrolls a rolled window so subsequent geometry queries observe its full height.
    fn unroll_window_sync(&mut self, hwnd: HWND, current_pid: u32) {
        let key = hwnd.0 as isize;
        if let Some(saved) = self.rolled_map.remove(&key) {
            sync_rolled_registry(&self.rolled_map);
            if saved.process_id == current_pid {
                // SAFETY: Restores original height synchronously on a PID-verified window.
                unsafe {
                    let mut cur_rect = RECT::default();
                    if GetWindowRect(hwnd, &mut cur_rect).is_ok() {
                        let width = (cur_rect.right - cur_rect.left).max(64);
                        let _ = SetWindowPos(
                            hwnd,
                            HWND::default(),
                            0,
                            0,
                            width,
                            saved.original_raw_height.max(64),
                            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    if saved.was_maximized {
                        let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    }
                }
            }
        }
    }

    /// Toggles rolling a window up to its DPI-scaled titlebar height (Roll / Unroll).
    /// Verifies post-resize height so apps enforcing a large `WM_GETMINMAXINFO` floor
    /// (such as Electron, Chromium, or UWP apps) roll back cleanly and report `UnsupportedMinHeight`.
    pub fn toggle_roll_window(&mut self, hwnd: HWND) -> RollOutcome {
        self.prune_closed_windows();

        if hwnd.0.is_null()
            || !unsafe { IsWindow(hwnd).as_bool() }
            || !unsafe { is_window_responsive(hwnd) }
        {
            return RollOutcome::NoOp;
        }
        // SAFETY: Do not roll minimized windows.
        if unsafe { IsIconic(hwnd).as_bool() } {
            return RollOutcome::NoOp;
        }

        let mut current_pid = 0u32;
        // SAFETY: Read-only PID query on a validated window handle.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut current_pid));
        }

        let key = hwnd.0 as isize;
        if let Some(saved) = self.rolled_map.remove(&key) {
            sync_rolled_registry(&self.rolled_map);
            if saved.process_id == current_pid {
                // SAFETY: Restores original height on a PID-verified window.
                unsafe {
                    let mut cur_rect = RECT::default();
                    if GetWindowRect(hwnd, &mut cur_rect).is_ok() {
                        let width = (cur_rect.right - cur_rect.left).max(64);
                        let swp_flags = if saved.was_maximized {
                            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE
                        } else {
                            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS
                        };
                        let _ = SetWindowPos(
                            hwnd,
                            HWND::default(),
                            0,
                            0,
                            width,
                            saved.original_raw_height.max(64),
                            swp_flags,
                        );
                    }
                    if saved.was_maximized {
                        let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    }
                }
                return RollOutcome::Unrolled;
            }
        }

        if !is_valid_target_window(hwnd) {
            return RollOutcome::NoOp;
        }

        // SAFETY: Performs synchronous resize to titlebar height and checks `WM_GETMINMAXINFO` clamping.
        unsafe {
            let was_maximized = IsZoomed(hwnd).as_bool();
            if was_maximized {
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
            }

            let mut raw_rect = RECT::default();
            if GetWindowRect(hwnd, &mut raw_rect).is_err() {
                if was_maximized {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
                return RollOutcome::NoOp;
            }
            let Ok(vis_rect) = get_accurate_window_rect(hwnd) else {
                if was_maximized {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
                return RollOutcome::NoOp;
            };
            let margins = get_shadow_border_margins(hwnd).unwrap_or_default();
            let dpi = get_window_dpi(hwnd).max(96);

            let caption_vis_h = compute_caption_bar_height(dpi);
            let orig_vis_h = vis_rect.bottom - vis_rect.top;
            let orig_raw_h = raw_rect.bottom - raw_rect.top;
            let raw_w = (raw_rect.right - raw_rect.left).max(64);

            if orig_vis_h <= caption_vis_h + ((16 * dpi as i32) / 96) {
                if was_maximized {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
                return RollOutcome::NoOp;
            }

            let target_raw_h = caption_vis_h + margins.top + margins.bottom;
            if SetWindowPos(
                hwnd,
                HWND::default(),
                0,
                0,
                raw_w,
                target_raw_h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .is_err()
            {
                if was_maximized {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
                return RollOutcome::NoOp;
            }

            let after_vis_h = get_accurate_window_rect(hwnd)
                .map(|r| r.bottom - r.top)
                .unwrap_or(orig_vis_h);
            let tolerance = (28 * dpi as i32) / 96;
            if after_vis_h > caption_vis_h + tolerance && after_vis_h >= (orig_vis_h * 2) / 3 {
                // Target application enforced a large minimum height via WM_GETMINMAXINFO.
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    0,
                    0,
                    raw_w,
                    orig_raw_h,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                if was_maximized {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
                return RollOutcome::UnsupportedMinHeight;
            }

            self.rolled_map.insert(
                key,
                RolledWindowState {
                    process_id: current_pid,
                    original_raw_height: orig_raw_h,
                    was_maximized,
                },
            );
            sync_rolled_registry(&self.rolled_map);
            RollOutcome::Rolled
        }
    }
}

impl Drop for WindowStateTracker {
    fn drop(&mut self) {
        self.restore_all_rolled_windows();
        self.restore_all_borderless_windows();
        self.restore_all_hidden_windows();
        restore_all_modified_opacity_windows();
    }
}

#[inline]
fn compute_caption_bar_height(dpi: u32) -> i32 {
    let fallback = (34 * dpi as i32) / 96;
    #[cfg(windows)]
    let metrics_h = unsafe {
        let cap = GetSystemMetricsForDpi(SM_CYCAPTION_ID, dpi);
        let frame = GetSystemMetricsForDpi(SM_CYFRAME_ID, dpi);
        let pad = GetSystemMetricsForDpi(SM_CXPADDEDBORDER_ID, dpi);
        if cap > 0 {
            cap + frame.max(0) + pad.max(0)
        } else {
            fallback
        }
    };
    #[cfg(not(windows))]
    let metrics_h = fallback;

    let min_h = (28 * dpi as i32) / 96;
    metrics_h.max(min_h)
}

/// Fast non-blocking responsiveness probe so cross-process `ShowWindow` / `SetWindowPos` calls
/// never stall `easilith-worker` on a hung target application.
#[inline]
pub(crate) unsafe fn is_window_responsive(hwnd: HWND) -> bool {
    let mut res: usize = 0;
    SendMessageTimeoutW(
        hwnd,
        WM_NULL,
        WPARAM(0),
        LPARAM(0),
        SMTO_ABORTIFHUNG | SMTO_BLOCK,
        100,
        Some(&mut res),
    )
    .0 != 0
}

unsafe fn query_nchittest(hwnd: HWND, lparam_coords: isize) -> Option<isize> {
    let mut hit_result: usize = 0;
    let res: LRESULT = SendMessageTimeoutW(
        hwnd,
        WM_NCHITTEST,
        WPARAM(0),
        LPARAM(lparam_coords),
        SMTO_ABORTIFHUNG,
        100,
        Some(&mut hit_result),
    );
    if res.0 != 0 {
        Some(hit_result as isize)
    } else {
        None
    }
}

/// Returns `true` for Client-Side Decorated (CSD) / frameless windows whose client area extends
/// to the top window edge (so `WM_NCHITTEST` returns `HTCLIENT` across the custom titlebar),
/// excluding top-tabbed windows (where middle-click closes tabs) and fullscreen games.
unsafe fn is_csd_non_tabbed_window(hwnd: HWND, vis_rect: &RECT, dpi: i32) -> bool {
    // Reject tiny popups, tool windows, and non-activating overlays/widgets.
    let min_w = (240 * dpi) / 96;
    let min_h = (100 * dpi) / 96;
    if (vis_rect.right - vis_rect.left) < min_w || (vis_rect.bottom - vis_rect.top) < min_h {
        return false;
    }

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (ex_style & ((WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize)) != 0 {
        return false;
    }

    let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    let app_window_bits =
        (WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0 | WS_THICKFRAME.0 | WS_SYSMENU.0) as isize;
    if (style & app_window_bits) == 0 {
        return false;
    }

    let mut origin = POINT { x: 0, y: 0 };
    if !ClientToScreen(hwnd, &mut origin).as_bool() {
        return false;
    }

    // Standard Win32 titlebar has a non-client top inset (~24..32 scaled px).
    // If the client area starts well below `vis_rect.top`, `HTCLIENT` is genuinely inside the body.
    let non_client_top = origin.y - vis_rect.top;
    let csd_top_threshold = (14 * dpi) / 96;
    if non_client_top > csd_top_threshold {
        return false;
    }

    // Exclude fullscreen / borderless-fullscreen non-maximized windows (e.g. games).
    if !IsZoomed(hwnd).as_bool() {
        if let Some(mon) = get_monitor_for_window(hwnd) {
            if vis_rect.left <= mon.rc_monitor.left
                && vis_rect.top <= mon.rc_monitor.top
                && vis_rect.right >= mon.rc_monitor.right
                && vis_rect.bottom >= mon.rc_monitor.bottom
            {
                return false;
            }
        }
    }

    // Exclude window classes with middle-clickable top tab strips; they already report HTCAPTION
    // on empty titlebar areas and HTCLIENT on individual tabs (zero heap allocations).
    const TABBED_CLASSES: &[&str] = &[
        "Chrome_WidgetWin_0",
        "Chrome_WidgetWin_1",
        "MozillaWindowClass",
        "CabinetWClass",
        "CASCADIA_HOSTING_WINDOW_CLASS",
        "Notepad",
        "OperaWindowClass",
    ];
    let mut class_buf = [0u16; 256];
    let len = GetClassNameW(hwnd, &mut class_buf) as usize;
    if len > 0 {
        let wide = &class_buf[..len];
        if TABBED_CLASSES.iter().any(|cls| utf16_eq_ascii(wide, cls)) {
            return false;
        }
    }

    true
}

pub fn window_if_caption_hit(x: i32, y: i32) -> Option<HWND> {
    // SAFETY: Executed on the worker thread using SendMessageTimeoutW with SMTO_ABORTIFHUNG (100ms).
    unsafe {
        let pt = POINT { x, y };
        let child_hwnd = WindowFromPoint(pt);
        if child_hwnd.0.is_null() {
            return None;
        }

        let root_hwnd = GetAncestor(child_hwnd, GA_ROOT);
        let target = if root_hwnd.0.is_null() {
            child_hwnd
        } else {
            root_hwnd
        };

        if !is_valid_target_window(target) {
            return None;
        }

        // Fast geometry pre-filter: allow taller modern/ribbon/WinUI headers (up to 80 logical px)
        // while still skipping IPC for clicks deep inside the window body.
        let vis_rect = get_accurate_window_rect(target).ok()?;
        let dpi = get_window_dpi(target) as i32;
        let max_caption_band = (80 * dpi) / 96;
        if y < vis_rect.top || y > vis_rect.top + max_caption_band {
            return None;
        }

        // Pack signed 16-bit virtual screen coordinates into 32-bit LPARAM without sign-extension corruption.
        let x_word = (x.clamp(i16::MIN as i32, i16::MAX as i32) as i16) as u16 as u32;
        let y_word = (y.clamp(i16::MIN as i32, i16::MAX as i32) as i16) as u16 as u32;
        let lparam_coords = ((y_word << 16) | x_word) as usize as isize;

        // 1. Query WM_NCHITTEST on root window.
        let root_hit = query_nchittest(target, lparam_coords);
        if root_hit == Some(HTCAPTION as isize) {
            return Some(target);
        }

        // 2. Also query the child HWND directly under the cursor (handles UWP CoreWindow,
        // WinUI 3 InputSite, and embedded titlebar bridges that respond to WM_NCHITTEST themselves).
        let child_hit = if child_hwnd != target {
            let hit = query_nchittest(child_hwnd, lparam_coords);
            if hit == Some(HTCAPTION as isize) {
                return Some(target);
            }
            hit
        } else {
            None
        };

        // Never treat explicit window control buttons or resize borders from EITHER root or child
        // as a caption hit (e.g., HTCLOSE, HTMAXBUTTON, HTMINBUTTON, HTSYSMENU, HTTOP).
        let is_non_caption_chrome = |hit: Option<isize>| {
            matches!(hit, Some(code) if code != (HTCLIENT as isize) && code != (HTTRANSPARENT as isize))
        };
        if is_non_caption_chrome(root_hit) || is_non_caption_chrome(child_hit) {
            return None;
        }

        // 3. Geometric caption fallback for hung/UIPI windows (where WM_NCHITTEST failed/timed out)
        // or non-tabbed Client-Side Decorated windows (Telegram, Steam, JetBrains, custom Qt/WPF/SDL).
        let allow_fallback = (root_hit.is_none() && child_hit.is_none())
            || is_csd_non_tabbed_window(target, &vis_rect, dpi);
        if !allow_fallback {
            return None;
        }

        let caption_height = (38 * dpi) / 96;
        let right_buttons_reserve = (140 * dpi) / 96;

        if y >= vis_rect.top
            && y <= vis_rect.top + caption_height
            && x >= vis_rect.left
            && x <= (vis_rect.right - right_buttons_reserve)
        {
            return Some(target);
        }

        None
    }
}

pub fn get_accurate_window_rect(hwnd: HWND) -> windows::core::Result<RECT> {
    let mut extended_rect = RECT::default();
    // SAFETY: `extended_rect` is a stack-allocated RECT with exact byte size `size_of::<RECT>()`.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut extended_rect as *mut RECT as *mut _,
            size_of::<RECT>() as u32,
        )
    };

    if hr.is_ok() {
        Ok(extended_rect)
    } else {
        let mut fallback = RECT::default();
        // SAFETY: Fallback to standard GetWindowRect if DWM composition is unavailable.
        unsafe { GetWindowRect(hwnd, &mut fallback)? };
        Ok(fallback)
    }
}

/// Computes DWM invisible shadow/resize border margins from a `(GetWindowRect, DWMWA_EXTENDED_FRAME_BOUNDS)`
/// pair, returning `None` if DWM's last composed frame is out of sync with `GetWindowRect` (e.g. mid-drag
/// or immediately after `ShowWindow(SW_RESTORE)` / `SetWindowPos`).
pub fn compute_validated_shadow_margins(raw_rect: RECT, vis_rect: RECT, dpi: u32) -> Option<RECT> {
    let raw_w = raw_rect.right - raw_rect.left;
    let raw_h = raw_rect.bottom - raw_rect.top;
    let vis_w = vis_rect.right - vis_rect.left;
    let vis_h = vis_rect.bottom - vis_rect.top;
    if raw_w < 16 || raw_h < 16 || vis_w < 16 || vis_h < 16 {
        return None;
    }

    let max_margin = ((24 * dpi.max(96) as i32) / 96).max(24);
    let ml = vis_rect.left - raw_rect.left;
    let mt = vis_rect.top - raw_rect.top;
    let mr = raw_rect.right - vis_rect.right;
    let mb = raw_rect.bottom - vis_rect.bottom;

    // Any large negative side, oversized margin, or strong left/right asymmetry indicates
    // that DWMWA_EXTENDED_FRAME_BOUNDS is lagging behind GetWindowRect by 1+ frames.
    if ml < -2
        || mt < -2
        || mr < -2
        || mb < -2
        || ml > max_margin
        || mt > max_margin
        || mr > max_margin
        || mb > max_margin
        || (ml - mr).abs() > 4
    {
        return None;
    }

    Some(RECT {
        left: ml.max(0),
        top: mt.max(0),
        right: mr.max(0),
        bottom: mb.max(0),
    })
}

/// Queries DWM shadow border margins only when `GetWindowRect` and `DWMWA_EXTENDED_FRAME_BOUNDS`
/// are mutually consistent. Returns `None` if DWM is lagging behind a moving/restoring window.
pub fn try_get_synced_shadow_margins(hwnd: HWND, dpi: u32) -> Option<RECT> {
    let mut raw_rect = RECT::default();
    // SAFETY: `hwnd` is validated prior to invocation.
    unsafe { GetWindowRect(hwnd, &mut raw_rect).ok()? };
    let vis_rect = get_accurate_window_rect(hwnd).ok()?;
    compute_validated_shadow_margins(raw_rect, vis_rect, dpi)
}

pub fn get_shadow_border_margins(hwnd: HWND) -> windows::core::Result<RECT> {
    let mut raw_rect = RECT::default();
    // SAFETY: `hwnd` is validated prior to invocation.
    unsafe { GetWindowRect(hwnd, &mut raw_rect)? };
    let vis_rect = get_accurate_window_rect(hwnd)?;
    let dpi = get_window_dpi(hwnd).max(96);

    if let Some(validated) = compute_validated_shadow_margins(raw_rect, vis_rect, dpi) {
        return Ok(validated);
    }

    // Position-lag fallback: during pure movement without resize, `raw_w - vis_w` and `raw_h - vis_h`
    // remain invariant even when DWM's rect lags behind `GetWindowRect`.
    let max_margin = ((24 * dpi as i32) / 96).max(24);
    let dw = (raw_rect.right - raw_rect.left) - (vis_rect.right - vis_rect.left);
    let dh = (raw_rect.bottom - raw_rect.top) - (vis_rect.bottom - vis_rect.top);
    if dw >= 0 && dw <= max_margin * 2 && dh >= 0 && dh <= max_margin * 2 {
        let side = dw / 2;
        Ok(RECT {
            left: side,
            top: 0,
            right: dw - side,
            bottom: dh.min(max_margin),
        })
    } else {
        Ok(RECT::default())
    }
}

pub fn move_window_to_adjacent_monitor(hwnd: HWND, direction: isize) -> windows::core::Result<()> {
    if !is_valid_target_window(hwnd) {
        return Ok(());
    }

    let Some(src_mon) = get_monitor_for_window(hwnd) else {
        return Ok(());
    };
    let Some(dst_mon) = get_adjacent_monitor(src_mon.handle, direction) else {
        return Ok(());
    };

    if src_mon.handle == dst_mon.handle {
        return Ok(());
    }

    move_window_between_monitors(hwnd, &src_mon, &dst_mon)
}

pub fn move_window_between_monitors(
    hwnd: HWND,
    src_mon: &MonitorDescriptor,
    dst_mon: &MonitorDescriptor,
) -> windows::core::Result<()> {
    // SAFETY: Checking maximized/minimized states of `hwnd`.
    let (was_maximized, was_minimized) =
        unsafe { (IsZoomed(hwnd).as_bool(), IsIconic(hwnd).as_bool()) };

    if was_minimized {
        return Ok(());
    }

    // Fast hung-window check: abort before synchronous SetWindowPos if target window's thread is unresponsive.
    unsafe {
        let mut probe_res: usize = 0;
        let alive = SendMessageTimeoutW(
            hwnd,
            0, // WM_NULL
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            60,
            Some(&mut probe_res),
        );
        if alive.0 == 0 {
            return Ok(());
        }
    }

    if was_maximized {
        // SAFETY: Restore before moving across monitors, then re-maximize on destination.
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
    }

    let src_dpi = get_window_dpi(hwnd) as f64;
    let vis_rect = get_accurate_window_rect(hwnd)?;

    let src_work_w = (src_mon.rc_work.right - src_mon.rc_work.left).max(1);
    let src_work_h = (src_mon.rc_work.bottom - src_mon.rc_work.top).max(1);

    let dst_work_w = (dst_mon.rc_work.right - dst_mon.rc_work.left).max(1);
    let dst_work_h = (dst_mon.rc_work.bottom - dst_mon.rc_work.top).max(1);

    // For asynchronously restoring maximized windows, keep a safe inner size on the target
    // monitor so the subsequent SW_MAXIMIZE always latches onto `dst_mon` instead of `src_mon`.
    let raw_vis_w = (vis_rect.right - vis_rect.left).max(100);
    let raw_vis_h = (vis_rect.bottom - vis_rect.top).max(80);
    let used_synthetic_rect = was_maximized && raw_vis_w >= src_work_w - 8;
    let (vis_w, vis_h, rel_x, rel_y) = if used_synthetic_rect {
        (
            ((dst_work_w * 3) / 4).max(200).min(dst_work_w),
            ((dst_work_h * 3) / 4).max(150).min(dst_work_h),
            0.125,
            0.125,
        )
    } else {
        (
            raw_vis_w,
            raw_vis_h,
            ((vis_rect.left - src_mon.rc_work.left) as f64 / src_work_w as f64).clamp(0.0, 1.0),
            ((vis_rect.top - src_mon.rc_work.top) as f64 / src_work_h as f64).clamp(0.0, 1.0),
        )
    };

    let prelim_x = dst_mon.rc_work.left + (rel_x * dst_work_w as f64).round() as i32;
    let prelim_y = dst_mon.rc_work.top + (rel_y * dst_work_h as f64).round() as i32;

    // SAFETY: Stage 1 move triggers Per-Monitor DPI update on destination monitor.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            prelim_x,
            prelim_y,
            vis_w,
            vis_h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }

    let dst_dpi = get_window_dpi(hwnd) as f64;
    let dpi_ratio = if src_dpi > 0.0 && !used_synthetic_rect {
        dst_dpi / src_dpi
    } else {
        1.0
    };

    let target_vis_w = ((vis_w as f64 * dpi_ratio).round() as i32).min(dst_work_w);
    let target_vis_h = ((vis_h as f64 * dpi_ratio).round() as i32).min(dst_work_h);

    let target_vis_left = (dst_mon.rc_work.left + (rel_x * dst_work_w as f64).round() as i32)
        .clamp(
            dst_mon.rc_work.left,
            (dst_mon.rc_work.right - target_vis_w).max(dst_mon.rc_work.left),
        );
    let target_vis_top = (dst_mon.rc_work.top + (rel_y * dst_work_h as f64).round() as i32).clamp(
        dst_mon.rc_work.top,
        (dst_mon.rc_work.bottom - target_vis_h).max(dst_mon.rc_work.top),
    );

    let margins = get_shadow_border_margins(hwnd).unwrap_or_default();
    let final_raw_x = target_vis_left - margins.left;
    let final_raw_y = target_vis_top - margins.top;
    let final_raw_w = target_vis_w + margins.left + margins.right;
    let final_raw_h = target_vis_h + margins.top + margins.bottom;

    // SAFETY: Stage 2 positioning with exact destination DPI & DWM shadow compensation.
    unsafe {
        let final_flags = if was_maximized {
            SWP_NOZORDER | SWP_NOACTIVATE
        } else {
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS
        };
        SetWindowPos(
            hwnd,
            HWND::default(),
            final_raw_x,
            final_raw_y,
            final_raw_w,
            final_raw_h,
            final_flags,
        )?;

        if was_maximized {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }
    }

    crate::window_memory::notify_window_moved(hwnd);
    Ok(())
}

pub fn center_window_on_current_monitor(hwnd: HWND) -> windows::core::Result<()> {
    if !is_valid_target_window(hwnd) || !unsafe { is_window_responsive(hwnd) } {
        return Ok(());
    }
    // SAFETY: Avoid repositioning minimized or maximized windows.
    if unsafe { IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() } {
        return Ok(());
    }
    let Some(mon) = get_monitor_for_window(hwnd) else {
        return Ok(());
    };

    let vis = get_accurate_window_rect(hwnd)?;
    let vis_w = vis.right - vis.left;
    let vis_h = vis.bottom - vis.top;

    let work_w = mon.rc_work.right - mon.rc_work.left;
    let work_h = mon.rc_work.bottom - mon.rc_work.top;

    let target_vis_x = mon.rc_work.left + (work_w - vis_w) / 2;
    let target_vis_y = mon.rc_work.top + (work_h - vis_h) / 2;

    let margins = get_shadow_border_margins(hwnd).unwrap_or_default();

    // SAFETY: Centering window inside current monitor's rcWork.
    unsafe {
        SetWindowPos(
            hwnd,
            HWND::default(),
            target_vis_x - margins.left,
            target_vis_y - margins.top,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
        )?;
    }

    crate::window_memory::notify_window_moved(hwnd);
    Ok(())
}

pub fn toggle_always_on_top(hwnd: HWND) -> windows::core::Result<bool> {
    if !is_valid_target_window(hwnd) || !unsafe { is_window_responsive(hwnd) } {
        return Ok(false);
    }

    // SAFETY: Toggles WS_EX_TOPMOST via SetWindowPos.
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let is_topmost = (ex_style & (WS_EX_TOPMOST.0 as isize)) != 0;
        let insert_after = if is_topmost {
            HWND_NOTOPMOST
        } else {
            HWND_TOPMOST
        };

        SetWindowPos(
            hwnd,
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_ASYNCWINDOWPOS,
        )?;

        Ok(!is_topmost)
    }
}

/// Sends `hwnd` to the bottom of the Z-order without activating it.
pub fn lower_window(hwnd: HWND) -> windows::core::Result<()> {
    if !is_valid_target_window(hwnd) || !unsafe { is_window_responsive(hwnd) } {
        return Ok(());
    }
    // SAFETY: Moves validated responsive window to HWND_BOTTOM without stealing focus.
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_BOTTOM,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )?;
    }
    Ok(())
}

struct MinimizeOthersCollect {
    active: HWND,
    targets: Vec<HWND>,
}

/// Minimizes all visible top-level application windows except `active_hwnd`, its owned dialogs,
/// Windows shell/system windows, and Easilith windows.
pub fn minimize_other_windows(active_hwnd: HWND) {
    let mut ctx = MinimizeOthersCollect {
        active: active_hwnd,
        targets: Vec::with_capacity(16),
    };
    // SAFETY: EnumWindows invokes callback synchronously with valid mutable pointer.
    unsafe {
        let _ = EnumWindows(
            Some(minimize_others_enum_proc),
            LPARAM(&mut ctx as *mut MinimizeOthersCollect as isize),
        );
        for target in ctx.targets {
            let _ = ShowWindowAsync(target, SW_MINIMIZE);
        }
    }
}

unsafe extern "system" fn minimize_others_enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 == 0 {
        return BOOL::from(false);
    }
    let ctx = &mut *(lparam.0 as *mut MinimizeOthersCollect);

    if hwnd == ctx.active || !is_valid_target_window(hwnd) || IsIconic(hwnd).as_bool() {
        return BOOL::from(true);
    }

    let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    if (style & (WS_MINIMIZEBOX.0 as isize)) == 0 {
        return BOOL::from(true);
    }

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (ex_style & ((WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize)) != 0 {
        return BOOL::from(true);
    }

    let owner_ptr = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT);
    if owner_ptr != 0 {
        return BOOL::from(true);
    }
    let root_owner = GetAncestor(hwnd, GA_ROOTOWNER);
    if !root_owner.0.is_null() && (root_owner == ctx.active || root_owner != hwnd) {
        return BOOL::from(true);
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

    ctx.targets.push(hwnd);
    BOOL::from(true)
}

struct ModifiedOpacityWindow {
    pid: u32,
    was_layered: bool,
    orig_alpha: u8,
    orig_color_key: COLORREF,
    orig_flags: u32,
}

fn modified_opacity_registry() -> &'static Mutex<HashMap<isize, ModifiedOpacityWindow>> {
    static REGISTRY: OnceLock<Mutex<HashMap<isize, ModifiedOpacityWindow>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Restores original `WS_EX_LAYERED` / alpha attributes for all windows whose opacity was adjusted
/// by Easilith during this session (validated by `IsWindow` + PID to prevent HWND ABA reuse).
pub fn restore_all_modified_opacity_windows() {
    let entries: Vec<(isize, ModifiedOpacityWindow)> = match modified_opacity_registry().lock() {
        Ok(mut map) => map.drain().collect(),
        Err(_) => return,
    };
    for (raw, saved) in entries {
        let hwnd = HWND(raw as *mut _);
        // SAFETY: Validates HWND liveness, PID ownership, and responsiveness before restoring styles.
        unsafe {
            if !IsWindow(hwnd).as_bool() {
                continue;
            }
            let mut cur_pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut cur_pid));
            if cur_pid == 0 || cur_pid != saved.pid || !is_window_responsive(hwnd) {
                continue;
            }
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if saved.was_layered {
                let flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(saved.orig_flags);
                let _ = SetLayeredWindowAttributes(hwnd, saved.orig_color_key, saved.orig_alpha, flags);
            } else {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
                let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style & !(WS_EX_LAYERED.0 as isize));
            }
        }
    }
}

pub fn adjust_window_opacity(hwnd: HWND, delta_alpha: i16) -> windows::core::Result<u8> {
    if !is_valid_target_window(hwnd) || !unsafe { is_window_responsive(hwnd) } {
        return Ok(255);
    }

    // SAFETY: Applies WS_EX_LAYERED with UIPI error check and updates window alpha channel
    // while preserving any pre-existing LWA_COLORKEY configuration and refusing to corrupt
    // per-pixel UpdateLayeredWindow surfaces.
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let mut current_alpha: u8 = 255;
        let mut color_key = COLORREF(0);
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        let was_layered = (ex_style & (WS_EX_LAYERED.0 as isize)) != 0;

        if !was_layered {
            if delta_alpha >= 0 {
                return Ok(255);
            }
            SetLastError(WIN32_ERROR(0));
            let prev = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style | (WS_EX_LAYERED.0 as isize));
            if prev == 0 && GetLastError() != WIN32_ERROR(0) {
                return Ok(255);
            }
        } else {
            let ok = GetLayeredWindowAttributes(
                hwnd,
                Some(&mut color_key),
                Some(&mut current_alpha),
                Some(&mut flags),
            )
            .is_ok();
            if !ok {
                // Window uses UpdateLayeredWindow (per-pixel alpha); calling
                // SetLayeredWindowAttributes would corrupt its rendering surface.
                return Ok(255);
            }
            if (flags.0 & LWA_ALPHA.0) == 0 || current_alpha == 0 {
                current_alpha = 255;
            }
        }

        let new_alpha = (current_alpha as i16 + delta_alpha).clamp(64, 255) as u8;
        if new_alpha == 255 && (flags.0 & LWA_COLORKEY.0) == 0 {
            let _ = SetLayeredWindowAttributes(hwnd, color_key, 255, LWA_ALPHA);
            let saved = modified_opacity_registry()
                .lock()
                .ok()
                .and_then(|mut map| map.remove(&(hwnd.0 as isize)));
            let should_strip_layered = saved.map(|s| !s.was_layered).unwrap_or(!was_layered);
            if should_strip_layered {
                // Release DWM layered redirection surface once returned to full opacity.
                let _ =
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style & !(WS_EX_LAYERED.0 as isize));
            }
            return Ok(255);
        }

        let set_flags = if (flags.0 & LWA_COLORKEY.0) != 0 {
            LWA_ALPHA | LWA_COLORKEY
        } else {
            LWA_ALPHA
        };
        SetLayeredWindowAttributes(hwnd, color_key, new_alpha, set_flags)?;

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != 0 {
            if let Ok(mut map) = modified_opacity_registry().lock() {
                if map.len() >= 256 {
                    map.retain(|&raw, _| IsWindow(HWND(raw as *mut _)).as_bool());
                }
                if map.len() < 256 {
                    map.entry(hwnd.0 as isize).or_insert(ModifiedOpacityWindow {
                        pid,
                        was_layered,
                        orig_alpha: current_alpha,
                        orig_color_key: color_key,
                        orig_flags: flags.0,
                    });
                }
            }
        }
        Ok(new_alpha)
    }
}

#[inline]
pub fn is_valid_target_window(hwnd: HWND) -> bool {
    crate::window_filter::is_valid_target_window(hwnd)
}

struct TopmostWindowSearch {
    target_monitor: Option<HMONITOR>,
    found: Option<HWND>,
}

/// Finds the topmost visible, uncloaked, non-minimized application window in Z-order.
pub fn find_topmost_valid_window() -> Option<HWND> {
    let mut search = TopmostWindowSearch {
        target_monitor: None,
        found: None,
    };
    // SAFETY: EnumWindows invokes `topmost_window_enum_proc` synchronously with valid pointer.
    unsafe {
        let _ = EnumWindows(
            Some(topmost_window_enum_proc),
            LPARAM(&mut search as *mut TopmostWindowSearch as isize),
        );
    }
    search.found
}

/// Finds the topmost visible, uncloaked, non-minimized application window on `target_mon`.
pub fn find_topmost_window_on_monitor(target_mon: HMONITOR) -> Option<HWND> {
    let mut search = TopmostWindowSearch {
        target_monitor: Some(target_mon),
        found: None,
    };
    // SAFETY: EnumWindows invokes `topmost_window_enum_proc` synchronously with valid pointer.
    unsafe {
        let _ = EnumWindows(
            Some(topmost_window_enum_proc),
            LPARAM(&mut search as *mut TopmostWindowSearch as isize),
        );
    }
    search.found
}

unsafe extern "system" fn topmost_window_enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 == 0 {
        return BOOL::from(false);
    }
    let search = &mut *(lparam.0 as *mut TopmostWindowSearch);

    if !is_valid_target_window(hwnd) || IsIconic(hwnd).as_bool() {
        return BOOL::from(true);
    }

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (ex_style & ((WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize)) != 0 {
        return BOOL::from(true);
    }

    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err()
        || (rect.right - rect.left) <= 1
        || (rect.bottom - rect.top) <= 1
    {
        return BOOL::from(true);
    }

    if let Some(expected_mon) = search.target_monitor {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if hmon != expected_mon {
            return BOOL::from(true);
        }
    }

    // Skip DWM-cloaked UWP/WinUI windows (e.g. suspended Store apps or windows on other virtual desktops).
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

    search.found = Some(hwnd);
    BOOL::from(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn compute_grid_rect_halves_and_quarters_seamless() {
        let work = rect(100, 50, 2021, 1131); // odd size: 1921x1081
        let l = compute_grid_rect(work, GridSlot::LeftHalf);
        let r = compute_grid_rect(work, GridSlot::RightHalf);
        assert_eq!(l.left, work.left);
        assert_eq!(l.right, r.left);
        assert_eq!(r.right, work.right);
        assert_eq!(l.top, work.top);
        assert_eq!(l.bottom, work.bottom);

        let tl = compute_grid_rect(work, GridSlot::TopLeftQuarter);
        let tr = compute_grid_rect(work, GridSlot::TopRightQuarter);
        let bl = compute_grid_rect(work, GridSlot::BottomLeftQuarter);
        let br = compute_grid_rect(work, GridSlot::BottomRightQuarter);
        assert_eq!(tl.right, tr.left);
        assert_eq!(tl.bottom, bl.top);
        assert_eq!(tr.bottom, br.top);
        assert_eq!(bl.right, br.left);
        assert_eq!(br.right, work.right);
        assert_eq!(br.bottom, work.bottom);
    }

    #[test]
    fn compute_grid_rect_thirds_and_two_thirds_seamless() {
        let work = rect(-1920, 0, 0, 1080); // secondary monitor on left
        let t1 = compute_grid_rect(work, GridSlot::LeftThird);
        let t2 = compute_grid_rect(work, GridSlot::CenterThird);
        let t3 = compute_grid_rect(work, GridSlot::RightThird);
        let l23 = compute_grid_rect(work, GridSlot::LeftTwoThirds);
        let r23 = compute_grid_rect(work, GridSlot::RightTwoThirds);

        assert_eq!(t1.left, -1920);
        assert_eq!(t1.right, t2.left);
        assert_eq!(t2.right, t3.left);
        assert_eq!(t3.right, 0);
        assert_eq!(l23.left, t1.left);
        assert_eq!(l23.right, t2.right);
        assert_eq!(r23.left, t2.left);
        assert_eq!(r23.right, t3.right);
    }
}
