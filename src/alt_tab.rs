use crate::config::{query_window_exe_name, AltTabPositionMode, AppConfig};
use crate::monitors::{
    enumerate_monitors_fast, get_monitor_at_cursor, get_monitor_by_device_id, get_primary_monitor,
    MonitorDescriptor,
};
use crate::window_filter::{
    hwnd_matches_class_list, post_dispatcher_message, WinEventSubscription,
    IGNORED_SWITCHER_CLASSES, SUB_ALT_TAB, SYSTEM_ALT_TAB_CLASSES,
};
use std::cell::RefCell;
use std::mem::size_of;
use std::sync::{
    atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
    Arc, RwLock,
};
use windows::core::{w, Error, HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_BORDER_COLOR, DWMWA_CLOAKED,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect,
    RoundRect, SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, HFONT, PAINTSTRUCT, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DrawIconEx, EnumWindows, GetAncestor,
    GetClientRect, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, IsIconic, IsWindow,
    IsWindowVisible, KillTimer, LoadCursorW, RegisterClassW, SendMessageTimeoutW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, DI_NORMAL,
    EVENT_OBJECT_SHOW, GA_ROOTOWNER, GWL_EXSTYLE, GWL_STYLE, GWLP_HWNDPARENT, GWLP_USERDATA,
    HICON, ICON_BIG, ICON_SMALL, IDC_ARROW, OBJID_WINDOW, SMTO_ABORTIFHUNG, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOWNOACTIVATE, WM_DESTROY, WM_ERASEBKGND,
    WM_GETICON, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_TIMER, WNDCLASSW, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
#[cfg(target_pointer_width = "64")]
use windows::Win32::UI::WindowsAndMessaging::{GetClassLongPtrW, GCLP_HICON, GCLP_HICONSM};

pub const WM_APP_ALTTAB_STEP: u32 = 0x8101;
pub const WM_APP_ALTTAB_COMMIT: u32 = 0x8102;
pub const WM_APP_ALTTAB_CANCEL: u32 = 0x8103;

pub const ALTTAB_STEP_NEXT: usize = 0;
pub const ALTTAB_STEP_PREV: usize = 1;
pub const ALTTAB_STEP_LEFT: usize = 2;
pub const ALTTAB_STEP_RIGHT: usize = 3;
pub const ALTTAB_STEP_UP: usize = 4;
pub const ALTTAB_STEP_DOWN: usize = 5;

const MODE_SYSTEM: u8 = 0;
const MODE_CURSOR: u8 = 1;
const MODE_ALL_MONITORS: u8 = 2;
const MODE_SPECIFIC: u8 = 3;

const WATCHDOG_TIMER_ID: usize = 1;
const ICON_SMALL2_PARAM: usize = 2;
const MAX_OVERLAY_COLS: usize = 5;
const MAX_OVERLAY_ROWS: usize = 3;
const MAX_VISIBLE_TILES: usize = MAX_OVERLAY_COLS * MAX_OVERLAY_ROWS;

static ALT_TAB_MODE: AtomicU8 = AtomicU8::new(MODE_SYSTEM);
static OVERLAY_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Synchronously armed on the hook thread when All-Monitors Alt+Tab triggers so rapid Esc/Alt-up
/// cannot race ahead of `easilith-winevent` setting `OVERLAY_ACTIVE`.
static SESSION_ARMED: AtomicBool = AtomicBool::new(false);
static OVERLAY_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
static ALT_TAB_OVERLAY_HEAP_BYTES: AtomicUsize = AtomicUsize::new(0);

const COL_OVERLAY_BG: COLORREF = COLORREF(0x0024_2424); // #242424
const COL_OVERLAY_BORDER: COLORREF = COLORREF(0x003D_3D3D); // #3D3D3D
const COL_TILE_BG: COLORREF = COLORREF(0x002E_2E2E); // #2E2E2E
const COL_TILE_HOVER: COLORREF = COLORREF(0x0038_3838); // #383838
const COL_TILE_SELECTED_BG: COLORREF = COLORREF(0x003A_3228); // subtle accent tint
const COL_ACCENT: COLORREF = COLORREF(0x00FF_C24C); // #4CC2FF in COLORREF (0x00BBGGRR)
const COL_TEXT_PRIMARY: COLORREF = COLORREF(0x00F3_F3F3); // #F3F3F3
const COL_TEXT_MUTED: COLORREF = COLORREF(0x009E_9E9E); // #9E9E9E

#[inline]
const fn mode_to_u8(mode: AltTabPositionMode) -> u8 {
    match mode {
        AltTabPositionMode::System => MODE_SYSTEM,
        AltTabPositionMode::CursorMonitor => MODE_CURSOR,
        AltTabPositionMode::AllMonitors => MODE_ALL_MONITORS,
        AltTabPositionMode::SpecificMonitor => MODE_SPECIFIC,
    }
}

/// Synchronizes the Alt+Tab mode into lock-free atomics for both WinEvent and WH_KEYBOARD_LL hooks.
pub fn sync_alt_tab_config(cfg: &AppConfig) {
    let next = mode_to_u8(cfg.effective_alt_tab_mode());
    let prev = ALT_TAB_MODE.swap(next, Ordering::SeqCst);
    if prev == MODE_ALL_MONITORS && next != MODE_ALL_MONITORS {
        let was_armed = SESSION_ARMED.swap(false, Ordering::AcqRel);
        if OVERLAY_ACTIVE.load(Ordering::Acquire) || was_armed {
            post_cancel();
        }
    }
}

#[inline]
pub fn is_all_monitors_mode() -> bool {
    ALT_TAB_MODE.load(Ordering::Relaxed) == MODE_ALL_MONITORS
}

#[inline]
pub fn is_custom_overlay_active() -> bool {
    OVERLAY_ACTIVE.load(Ordering::Acquire)
}

#[inline]
pub fn arm_session() {
    SESSION_ARMED.store(true, Ordering::Release);
}

#[inline]
pub fn disarm_session() {
    SESSION_ARMED.store(false, Ordering::Release);
}

#[inline]
pub fn is_session_armed() -> bool {
    SESSION_ARMED.load(Ordering::Acquire)
}

#[inline]
pub fn take_session_armed() -> bool {
    SESSION_ARMED.swap(false, Ordering::AcqRel)
}

#[inline]
pub fn overlay_heap_bytes() -> u64 {
    ALT_TAB_OVERLAY_HEAP_BYTES.load(Ordering::Relaxed) as u64
}

pub fn post_step(direction: usize) -> bool {
    post_dispatcher_message(WM_APP_ALTTAB_STEP, WPARAM(direction), LPARAM(0))
}

pub fn post_commit() {
    let _ = post_dispatcher_message(WM_APP_ALTTAB_COMMIT, WPARAM(0), LPARAM(0));
}

pub fn post_cancel() {
    let _ = post_dispatcher_message(WM_APP_ALTTAB_CANCEL, WPARAM(0), LPARAM(0));
}

#[derive(Clone)]
struct SwitcherItem {
    hwnd: HWND,
    title: String,
    exe_name: String,
    /// Borrowed icon handle from target window (must NOT be destroyed).
    hicon: HICON,
}

struct OverlayInstance {
    hwnd: HWND,
    dpi: i32,
    tile_rects: Vec<RECT>,
    hovered_slot: Option<usize>,
    font_header: HFONT,
    font_tile: HFONT,
}

impl Drop for OverlayInstance {
    fn drop(&mut self) {
        // SAFETY: Frees cached GDI font handles owned by this overlay instance.
        unsafe {
            if !self.font_header.0.is_null() {
                let _ = DeleteObject(self.font_header);
                self.font_header = HFONT::default();
            }
            if !self.font_tile.0.is_null() {
                let _ = DeleteObject(self.font_tile);
                self.font_tile = HFONT::default();
            }
        }
    }
}

#[derive(Default)]
struct AltTabThreadState {
    items: Vec<SwitcherItem>,
    selected_idx: usize,
    overlays: Vec<OverlayInstance>,
}

impl AltTabThreadState {
    fn compute_heap_bytes(&self) -> usize {
        const PER_OVERLAY_SURFACE_BYTES: usize = 64 * 1024;
        let items_bytes = self.items.capacity() * size_of::<SwitcherItem>()
            + self
                .items
                .iter()
                .map(|i| i.title.capacity() + i.exe_name.capacity())
                .sum::<usize>();
        let overlays_bytes = self.overlays.capacity() * size_of::<OverlayInstance>()
            + self
                .overlays
                .iter()
                .map(|o| o.tile_rects.capacity() * size_of::<RECT>() + PER_OVERLAY_SURFACE_BYTES)
                .sum::<usize>();
        items_bytes + overlays_bytes
    }

    /// Detaches all active overlay instances without calling Win32 window destruction while
    /// `ALT_TAB_STATE` is mutably borrowed (preventing re-entrant `RefCell` borrow panics).
    fn take_overlays_for_close(&mut self) -> Vec<OverlayInstance> {
        OVERLAY_ACTIVE.store(false, Ordering::SeqCst);
        SESSION_ARMED.store(false, Ordering::Release);
        self.items.clear();
        self.items.shrink_to_fit();
        self.selected_idx = 0;
        let overlays = std::mem::take(&mut self.overlays);
        ALT_TAB_OVERLAY_HEAP_BYTES.store(0, Ordering::Relaxed);
        overlays
    }

    fn take_commit_selection(&mut self) -> (Vec<OverlayInstance>, Option<HWND>) {
        let target = self.items.get(self.selected_idx).map(|item| item.hwnd);
        let overlays = self.take_overlays_for_close();
        (overlays, target)
    }

    fn take_commit_slot(&mut self, slot: usize) -> (Vec<OverlayInstance>, Option<HWND>) {
        let page_start = (self.selected_idx / MAX_VISIBLE_TILES) * MAX_VISIBLE_TILES;
        let absolute_idx = page_start + slot;
        let target = self.items.get(absolute_idx).map(|item| item.hwnd);
        let overlays = self.take_overlays_for_close();
        (overlays, target)
    }

    fn step_existing(&mut self, direction: usize) -> Vec<HWND> {
        let len = self.items.len();
        if len == 0 {
            return Vec::new();
        }

        let cols = len.min(MAX_OVERLAY_COLS).max(1);
        self.selected_idx = match direction {
            ALTTAB_STEP_PREV | ALTTAB_STEP_LEFT => {
                if self.selected_idx == 0 {
                    len - 1
                } else {
                    self.selected_idx - 1
                }
            }
            ALTTAB_STEP_UP => {
                if self.selected_idx >= cols {
                    self.selected_idx - cols
                } else {
                    len - 1
                }
            }
            ALTTAB_STEP_DOWN => {
                if self.selected_idx + cols < len {
                    self.selected_idx + cols
                } else {
                    0
                }
            }
            _ => (self.selected_idx + 1) % len,
        };

        self.overlays.iter().map(|inst| inst.hwnd).collect()
    }
}

/// Destroys detached overlay windows AFTER releasing any `ALT_TAB_STATE` RefCell borrow.
unsafe fn destroy_overlay_instances(instances: Vec<OverlayInstance>) {
    for inst in &instances {
        if !inst.hwnd.0.is_null() && IsWindow(inst.hwnd).as_bool() {
            let _ = KillTimer(inst.hwnd, WATCHDOG_TIMER_ID);
            let _ = DestroyWindow(inst.hwnd);
        }
    }
    drop(instances);
}

/// Creates per-monitor overlay windows without holding any `ALT_TAB_STATE` borrow across
/// synchronous Win32 window-creation messages.
unsafe fn create_monitor_overlay_instances(visible_count: usize) -> Vec<OverlayInstance> {
    let monitors = enumerate_monitors_fast();
    if monitors.is_empty() || visible_count == 0 {
        return Vec::new();
    }

    let cols = visible_count.min(MAX_OVERLAY_COLS).max(1);
    let rows = ((visible_count + cols - 1) / cols).max(1);

    let Ok(hmod) = GetModuleHandleW(None) else {
        return Vec::new();
    };
    let hinstance = HINSTANCE(hmod.0);
    let class_name = w!("EasilithAltTabOverlay");

    if !OVERLAY_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance,
            hCursor: cursor,
            hbrBackground: HBRUSH::default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }

    let mut instances = Vec::with_capacity(monitors.len());
    for mon in monitors {
        let dpi = (mon.dpi as i32).max(96);
        let s = |px: i32| -> i32 { (px * dpi) / 96 };

        let pad = s(16);
        let header_h = s(36);
        let gap = s(10);
        let work_w = (mon.rc_work.right - mon.rc_work.left).max(200);
        let work_h = (mon.rc_work.bottom - mon.rc_work.top).max(160);
        let max_win_w = (work_w - s(24)).max(s(120));
        let max_content_w = (max_win_w - pad * 2).max(s(80));
        let base_tile_w = s(156);
        let total_gaps_w = ((cols as i32 - 1).max(0)) * gap;
        let tile_w = if cols > 0 {
            ((max_content_w - total_gaps_w) / (cols as i32))
                .min(base_tile_w)
                .max(s(72))
        } else {
            base_tile_w
        };
        let tile_h = s(92);

        let content_w = (cols as i32) * tile_w + total_gaps_w;
        let content_h = (rows as i32) * tile_h + ((rows as i32 - 1).max(0)) * gap;
        let win_w = (content_w + pad * 2).min(max_win_w);
        let win_h = (header_h + content_h + pad * 2).min(work_h - s(24));

        let x = mon.rc_work.left + (work_w - win_w) / 2;
        let y = mon.rc_work.top + (work_h - win_h) / 2;

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!(""),
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance,
            None,
        ) else {
            continue;
        };

        apply_overlay_dwm_style(hwnd);

        let mut tile_rects = Vec::with_capacity(visible_count);
        let grid_x0 = ((win_w - content_w) / 2).max(pad);
        let grid_y0 = pad + header_h;
        for slot in 0..visible_count {
            let c = (slot % cols) as i32;
            let r = (slot / cols) as i32;
            let left = grid_x0 + c * (tile_w + gap);
            let top = grid_y0 + r * (tile_h + gap);
            tile_rects.push(RECT {
                left,
                top,
                right: left + tile_w,
                bottom: top + tile_h,
            });
        }

        // Store `instances.len() + 1` so `0` cleanly distinguishes an uninitialized overlay HWND
        // and skipped monitors never desynchronize indices from `instances`.
        let slot_idx = instances.len();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (slot_idx + 1) as isize);

        instances.push(OverlayInstance {
            hwnd,
            dpi,
            tile_rects,
            hovered_slot: None,
            font_header: create_overlay_font(dpi, 10, 600),
            font_tile: create_overlay_font(dpi, 9, 400),
        });
    }

    instances
}

unsafe fn handle_alttab_step(direction: usize) {
    let has_overlays = ALT_TAB_STATE.with(|cell| {
        cell.try_borrow()
            .map(|s| !s.overlays.is_empty())
            .unwrap_or(false)
    });

    if !has_overlays {
        // Mask the held Alt key with a harmless VK_NONAME tap so releasing Alt after
        // swallowing Tab does not activate the previously focused app's menu bar.
        let mask_inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0xFC),
                        wScan: 0,
                        dwFlags: KEYBD_EVENT_FLAGS(0),
                        time: 0,
                        dwExtraInfo: crate::hooks::EASILITH_WIN_MASK_EXTRA,
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0xFC),
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: crate::hooks::EASILITH_WIN_MASK_EXTRA,
                    },
                },
            },
        ];
        let _ = SendInput(&mask_inputs, std::mem::size_of::<INPUT>() as i32);

        let items = collect_switchable_windows();
        if items.is_empty() {
            disarm_session();
            return;
        }
        let initial_idx = if items.len() > 1 {
            if direction == ALTTAB_STEP_PREV || direction == ALTTAB_STEP_LEFT {
                items.len() - 1
            } else {
                1
            }
        } else {
            0
        };

        // Fast-path: if Alt was already released during a quick Alt+Tab tap, switch immediately
        // without spawning and flashing overlay windows.
        if !is_alt_key_down() {
            disarm_session();
            activate_window(items[initial_idx].hwnd);
            return;
        }

        let visible_count = items.len().min(MAX_VISIBLE_TILES);
        let instances = create_monitor_overlay_instances(visible_count);
        if instances.is_empty() {
            disarm_session();
            return;
        }

        let hwnds: Vec<HWND> = instances.iter().map(|i| i.hwnd).collect();
        let mut instances_opt = Some(instances);
        let mut stored = false;
        ALT_TAB_STATE.with(|cell| {
            if let Ok(mut state) = cell.try_borrow_mut() {
                if let Some(inst) = instances_opt.take() {
                    state.items = items;
                    state.selected_idx = initial_idx;
                    state.overlays = inst;
                    ALT_TAB_OVERLAY_HEAP_BYTES.store(state.compute_heap_bytes(), Ordering::Relaxed);
                    OVERLAY_ACTIVE.store(true, Ordering::SeqCst);
                    SESSION_ARMED.store(false, Ordering::Release);
                    stored = true;
                }
            }
        });
        if !stored {
            if let Some(leaked) = instances_opt {
                destroy_overlay_instances(leaked);
            }
            disarm_session();
            return;
        }

        // Show & arm watchdog AFTER releasing ALT_TAB_STATE borrow so synchronous WM_PAINT is safe.
        for (idx, hwnd) in hwnds.into_iter().enumerate() {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(hwnd, None, false);
            if idx == 0 {
                let _ = SetTimer(hwnd, WATCHDOG_TIMER_ID, 40, None);
            }
        }
        return;
    }

    let hwnds_to_repaint = ALT_TAB_STATE.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| s.step_existing(direction))
            .unwrap_or_default()
    });

    if hwnds_to_repaint.is_empty() {
        handle_alttab_cancel();
        return;
    }

    for hwnd in hwnds_to_repaint {
        if !hwnd.0.is_null() && IsWindow(hwnd).as_bool() {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

unsafe fn handle_alttab_commit() {
    disarm_session();
    let (overlays, target) = ALT_TAB_STATE.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| s.take_commit_selection())
            .unwrap_or_else(|_| (Vec::new(), None))
    });
    destroy_overlay_instances(overlays);
    if let Some(hwnd) = target {
        activate_window(hwnd);
    }
}

unsafe fn handle_alttab_commit_slot(slot: usize) {
    disarm_session();
    let (overlays, target) = ALT_TAB_STATE.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| s.take_commit_slot(slot))
            .unwrap_or_else(|_| (Vec::new(), None))
    });
    destroy_overlay_instances(overlays);
    if let Some(hwnd) = target {
        activate_window(hwnd);
    }
}

unsafe fn handle_alttab_cancel() {
    disarm_session();
    let overlays = ALT_TAB_STATE.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| s.take_overlays_for_close())
            .unwrap_or_default()
    });
    destroy_overlay_instances(overlays);
}

/// Deterministically tears down any open All-Monitors overlays, timers, and `OVERLAY_ACTIVE`
/// directly on the owning `easilith-winevent` thread during module unload or thread exit.
pub(crate) unsafe fn cleanup_overlays_on_dispatcher_thread() {
    handle_alttab_cancel();
}

thread_local! {
    static ALT_TAB_STATE: RefCell<AltTabThreadState> = RefCell::new(AltTabThreadState::default());
}

/// Manages the Alt+Tab positioning subscription on the unified `WinEventDispatcher` thread.
pub struct AltTabController {
    _sub: WinEventSubscription,
}

impl AltTabController {
    pub fn start(shared_cfg: Arc<RwLock<AppConfig>>) -> windows::core::Result<Self> {
        ALT_TAB_OVERLAY_HEAP_BYTES.store(0, Ordering::Relaxed);
        if let Ok(cfg) = shared_cfg.read() {
            sync_alt_tab_config(&cfg);
        }

        let event_cfg = Arc::clone(&shared_cfg);
        let sub = WinEventSubscription::subscribe(
            SUB_ALT_TAB,
            Arc::new(move |event, hwnd, id_object, id_child| unsafe {
                handle_alt_tab_win_event(event, hwnd, id_object, id_child, &event_cfg);
            }),
            Some(Arc::new(|message, wparam, _lparam| unsafe {
                match message {
                    WM_APP_ALTTAB_STEP => {
                        handle_alttab_step(wparam.0);
                        true
                    }
                    WM_APP_ALTTAB_COMMIT => {
                        handle_alttab_commit();
                        true
                    }
                    WM_APP_ALTTAB_CANCEL => {
                        handle_alttab_cancel();
                        true
                    }
                    _ => false,
                }
            })),
        )
        .ok_or_else(|| {
            Error::new(
                HRESULT(0x8000_4005u32 as i32),
                "Failed to subscribe Alt+Tab to WinEventDispatcher",
            )
        })?;

        Ok(Self { _sub: sub })
    }
}

impl Drop for AltTabController {
    fn drop(&mut self) {
        SESSION_ARMED.store(false, Ordering::Release);
        // `WinEventSubscription::drop` sets `pending_cleanup_mask |= SUB_ALT_TAB` and posts
        // `WM_APP_WINEVENT_RECONCILE`, guaranteeing `cleanup_overlays_on_dispatcher_thread()` runs
        // even when other subscribers keep `easilith-winevent` alive.
        ALT_TAB_OVERLAY_HEAP_BYTES.store(0, Ordering::Relaxed);
    }
}

unsafe fn handle_alt_tab_win_event(
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    shared_cfg: &Arc<RwLock<AppConfig>>,
) {
    if hwnd.0.is_null() {
        return;
    }

    if event == EVENT_OBJECT_SHOW && (id_object != OBJID_WINDOW.0 || id_child != 0) {
        return;
    }

    let mode = ALT_TAB_MODE.load(Ordering::Relaxed);
    if mode == MODE_SYSTEM {
        return;
    }

    // Fast pre-filter BEFORE GetClassNameW / heap allocation: confirms VK_MENU (Alt) is held
    // so 99.9% of foreground/show events return in O(1) with zero allocations.
    if !is_alt_key_down() {
        return;
    }

    // Verify target class name matches Windows 10/11 system Alt+Tab switcher overlays (zero allocations).
    if !hwnd_matches_class_list(hwnd, SYSTEM_ALT_TAB_CLASSES) {
        return;
    }

    if mode == MODE_ALL_MONITORS {
        // Suppress the single-monitor native Alt+Tab window if it appeared while custom overlays are active.
        if OVERLAY_ACTIVE.load(Ordering::Acquire) {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        return;
    }

    let target_mon: Option<MonitorDescriptor> = match mode {
        MODE_CURSOR => get_monitor_at_cursor(),
        MODE_SPECIFIC => {
            let saved_id = shared_cfg
                .read()
                .ok()
                .map(|c| c.alt_tab_monitor_id.clone())
                .unwrap_or_default();
            get_monitor_by_device_id(&saved_id).or_else(get_primary_monitor)
        }
        _ => None,
    };

    let Some(mon) = target_mon else {
        return;
    };

    reposition_system_alt_tab(hwnd, &mon);
}

unsafe fn reposition_system_alt_tab(hwnd: HWND, mon: &MonitorDescriptor) {
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return;
    }

    let win_w = rect.right - rect.left;
    let win_h = rect.bottom - rect.top;
    if win_w <= 16 || win_h <= 16 {
        return;
    }

    let work_w = mon.rc_work.right - mon.rc_work.left;
    let work_h = mon.rc_work.bottom - mon.rc_work.top;
    let target_x = mon.rc_work.left + (work_w - win_w) / 2;
    let target_y = mon.rc_work.top + (work_h - win_h) / 2;

    let _ = SetWindowPos(
        hwnd,
        HWND::default(),
        target_x,
        target_y,
        0,
        0,
        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
}

#[inline]
unsafe fn is_alt_key_down() -> bool {
    (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0
}

unsafe fn activate_window(hwnd: HWND) {
    if hwnd.0.is_null() || !IsWindow(hwnd).as_bool() {
        return;
    }
    if IsIconic(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_RESTORE);
    }
    let _ = SetForegroundWindow(hwnd);
}

fn collect_switchable_windows() -> Vec<SwitcherItem> {
    let mut items: Vec<SwitcherItem> = Vec::with_capacity(16);
    // SAFETY: EnumWindows invokes `switcher_enum_proc` synchronously with valid pointer to `items`.
    unsafe {
        let _ = EnumWindows(
            Some(switcher_enum_proc),
            LPARAM(&mut items as *mut Vec<SwitcherItem> as isize),
        );
    }
    items
}

unsafe extern "system" fn switcher_enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 == 0 || hwnd.0.is_null() {
        return BOOL::from(true);
    }

    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL::from(true);
    }

    let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    if (style & (WS_CHILD.0 as isize)) != 0 {
        return BOOL::from(true);
    }

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    let has_app_window = (ex_style & (WS_EX_APPWINDOW.0 as isize)) != 0;
    if !has_app_window
        && (ex_style & ((WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize)) != 0
    {
        return BOOL::from(true);
    }

    // Skip owned popup/dialog windows unless explicitly marked WS_EX_APPWINDOW.
    if !has_app_window {
        let owner_ptr = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT);
        let root_owner = GetAncestor(hwnd, GA_ROOTOWNER);
        if owner_ptr != 0 || (!root_owner.0.is_null() && root_owner != hwnd) {
            return BOOL::from(true);
        }
    }

    if hwnd_matches_class_list(hwnd, IGNORED_SWITCHER_CLASSES) {
        return BOOL::from(true);
    }

    let mut title_buf = [0u16; 256];
    let title_len = GetWindowTextW(hwnd, &mut title_buf) as usize;
    if title_len == 0 {
        return BOOL::from(true);
    }
    let title = String::from_utf16_lossy(&title_buf[..title_len]);
    if title.trim().is_empty() {
        return BOOL::from(true);
    }

    // Filter out background / suspended UWP apps and windows on other virtual desktops via DWMWA_CLOAKED.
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

    let exe_name = query_window_exe_name(hwnd).unwrap_or_default();
    let hicon = query_window_icon(hwnd);

    let items = &mut *(lparam.0 as *mut Vec<SwitcherItem>);
    items.push(SwitcherItem {
        hwnd,
        title,
        exe_name,
        hicon,
    });

    BOOL::from(true)
}

unsafe fn query_window_icon(hwnd: HWND) -> HICON {
    for icon_param in [ICON_BIG as usize, ICON_SMALL2_PARAM, ICON_SMALL as usize] {
        let mut res: usize = 0;
        let ok = SendMessageTimeoutW(
            hwnd,
            WM_GETICON,
            WPARAM(icon_param),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            8,
            Some(&mut res),
        );
        if ok.0 == 0 {
            // Window timed out or is hung; stop probing WM_GETICON to keep switcher snappy.
            break;
        }
        if res != 0 {
            return HICON(res as *mut _);
        }
    }

    #[cfg(target_pointer_width = "64")]
    {
        let cls_big = GetClassLongPtrW(hwnd, GCLP_HICON);
        if cls_big != 0 {
            return HICON(cls_big as *mut _);
        }
        let cls_small = GetClassLongPtrW(hwnd, GCLP_HICONSM);
        if cls_small != 0 {
            return HICON(cls_small as *mut _);
        }
    }

    HICON::default()
}

unsafe fn apply_overlay_dwm_style(hwnd: HWND) {
    let dark: u32 = 1;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark as *const u32 as *const _,
        size_of::<u32>() as u32,
    );
    let corner = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner as *const _ as *const _,
        size_of::<u32>() as u32,
    );
    let border = COL_OVERLAY_BORDER.0;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_BORDER_COLOR,
        &border as *const u32 as *const _,
        size_of::<u32>() as u32,
    );
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_TIMER => {
            if wparam.0 == WATCHDOG_TIMER_ID && !is_alt_key_down() {
                handle_alttab_commit();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
            let raw_idx = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if let Some(mon_idx) = (raw_idx as usize).checked_sub(1) {
                let mut changed = false;
                ALT_TAB_STATE.with(|cell| {
                    if let Ok(mut state) = cell.try_borrow_mut() {
                        if let Some(inst) = state.overlays.get_mut(mon_idx) {
                            let next_hover = inst.tile_rects.iter().position(|r| {
                                x >= r.left && x < r.right && y >= r.top && y < r.bottom
                            });
                            if next_hover != inst.hovered_slot {
                                inst.hovered_slot = next_hover;
                                changed = true;
                            }
                        }
                    }
                });
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
            let raw_idx = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if let Some(mon_idx) = (raw_idx as usize).checked_sub(1) {
                let clicked_slot = ALT_TAB_STATE.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|state| {
                            state.overlays.get(mon_idx).and_then(|inst| {
                                inst.tile_rects.iter().position(|r| {
                                    x >= r.left && x < r.right && y >= r.top && y < r.bottom
                                })
                            })
                        })
                });
                if let Some(slot) = clicked_slot {
                    handle_alttab_commit_slot(slot);
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.0.is_null() {
                let raw_idx = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                if let Some(mon_idx) = (raw_idx as usize).checked_sub(1) {
                    ALT_TAB_STATE.with(|cell| {
                        if let Ok(state) = cell.try_borrow() {
                            if let Some(inst) = state.overlays.get(mon_idx) {
                                paint_overlay(hwnd, hdc, &state, inst);
                            }
                        }
                    });
                }
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_overlay(
    hwnd: HWND,
    screen_dc: HDC,
    state: &AltTabThreadState,
    inst: &OverlayInstance,
) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let width = (client.right - client.left).max(1);
    let height = (client.bottom - client.top).max(1);
    let s = |px: i32| -> i32 { (px * inst.dpi) / 96 };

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

    let bg_brush = CreateSolidBrush(COL_OVERLAY_BG);
    if !bg_brush.0.is_null() {
        let _ = FillRect(mem_dc, &client, bg_brush);
        let _ = DeleteObject(bg_brush);
    }

    // Header showing active selected window title and process name.
    if let Some(sel) = state.items.get(state.selected_idx) {
        let header_rect = RECT {
            left: s(18),
            top: s(12),
            right: width - s(18),
            bottom: s(42),
        };
        if sel.exe_name.is_empty() {
            draw_gdi_text(
                mem_dc,
                inst.font_header,
                COL_TEXT_PRIMARY,
                header_rect,
                &sel.title,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        } else {
            let header_text = format!("{}  —  {}", sel.title, sel.exe_name);
            draw_gdi_text(
                mem_dc,
                inst.font_header,
                COL_TEXT_PRIMARY,
                header_rect,
                &header_text,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }

    let page_start = (state.selected_idx / MAX_VISIBLE_TILES) * MAX_VISIBLE_TILES;
    let corner = s(8);
    let icon_dim = s(32);

    // Pre-create reusable GDI brushes/pens once per frame rather than per tile.
    let brush_normal = CreateSolidBrush(COL_TILE_BG);
    let brush_hover = CreateSolidBrush(COL_TILE_HOVER);
    let brush_selected = CreateSolidBrush(COL_TILE_SELECTED_BG);
    let pen_normal = CreatePen(PS_SOLID, 1, COL_OVERLAY_BORDER);
    let pen_selected = CreatePen(PS_SOLID, s(2).max(2), COL_ACCENT);

    for (slot, tile_rect) in inst.tile_rects.iter().enumerate() {
        let abs_idx = page_start + slot;
        let Some(item) = state.items.get(abs_idx) else {
            break;
        };

        let is_selected = abs_idx == state.selected_idx;
        let is_hovered = inst.hovered_slot == Some(slot);

        let tile_brush = if is_selected {
            brush_selected
        } else if is_hovered {
            brush_hover
        } else {
            brush_normal
        };
        let tile_pen = if is_selected { pen_selected } else { pen_normal };

        let old_brush = SelectObject(mem_dc, tile_brush);
        let old_pen = SelectObject(mem_dc, tile_pen);
        let _ = RoundRect(
            mem_dc,
            tile_rect.left,
            tile_rect.top,
            tile_rect.right,
            tile_rect.bottom,
            corner,
            corner,
        );
        SelectObject(mem_dc, old_pen);
        SelectObject(mem_dc, old_brush);

        // Draw window icon centered in upper half of tile.
        let icon_x = tile_rect.left + ((tile_rect.right - tile_rect.left) - icon_dim) / 2;
        let icon_y = tile_rect.top + s(14);
        if !item.hicon.0.is_null() {
            let _ = DrawIconEx(
                mem_dc,
                icon_x,
                icon_y,
                item.hicon,
                icon_dim,
                icon_dim,
                0,
                HBRUSH::default(),
                DI_NORMAL,
            );
        }

        // Draw truncated title in lower half of tile.
        let text_rect = RECT {
            left: tile_rect.left + s(8),
            top: tile_rect.top + s(54),
            right: tile_rect.right - s(8),
            bottom: tile_rect.bottom - s(8),
        };
        draw_gdi_text(
            mem_dc,
            inst.font_tile,
            if is_selected {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            text_rect,
            &item.title,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    if !brush_normal.0.is_null() {
        let _ = DeleteObject(brush_normal);
    }
    if !brush_hover.0.is_null() {
        let _ = DeleteObject(brush_hover);
    }
    if !brush_selected.0.is_null() {
        let _ = DeleteObject(brush_selected);
    }
    if !pen_normal.0.is_null() {
        let _ = DeleteObject(pen_normal);
    }
    if !pen_selected.0.is_null() {
        let _ = DeleteObject(pen_selected);
    }

    let _ = BitBlt(screen_dc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(mem_bmp);
    let _ = DeleteDC(mem_dc);
}

unsafe fn create_overlay_font(dpi: i32, pt: i32, weight: i32) -> HFONT {
    let height = -((pt * dpi) / 72);
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        1,
        0,
        0,
        5, // CLEARTYPE_QUALITY
        0,
        PCWSTR(w!("Segoe UI").as_ptr()),
    )
}

unsafe fn draw_gdi_text(
    hdc: HDC,
    font: HFONT,
    col: COLORREF,
    mut rect: RECT,
    text: &str,
    format: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
) {
    let old_font = if !font.0.is_null() {
        Some(SelectObject(hdc, font))
    } else {
        None
    };
    let _ = SetTextColor(hdc, col);
    let mut stack_buf = [0u16; 128];
    let mut len = 0usize;
    let mut overflow = false;
    for unit in text.encode_utf16() {
        if len < stack_buf.len() {
            stack_buf[len] = unit;
            len += 1;
        } else {
            overflow = true;
            break;
        }
    }
    if !overflow {
        let _ = DrawTextW(hdc, &mut stack_buf[..len], &mut rect, format);
    } else {
        let mut heap_buf: Vec<u16> = text.encode_utf16().collect();
        let _ = DrawTextW(hdc, &mut heap_buf, &mut rect, format);
    }
    if let Some(prev) = old_font {
        SelectObject(hdc, prev);
    }
}
