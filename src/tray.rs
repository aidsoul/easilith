use crate::config::AppConfig;
use crate::hooks::{
    HookEvent, WM_APP_DAEMON_QUIT, WM_APP_IMAGE_EDITOR_OPEN, WM_APP_OPEN_TRAY_MENU,
};
use crate::hotkeys::CommandAction;
use crate::icon::{render_rgba, render_rgba_with_badge};
use crate::ipc;
use crate::ui_common::{
    apply_dark_dwm_frame_colors, color, create_ui_font, draw_chevron_right, draw_icon_history,
    draw_icon_pencil, draw_icon_pin, draw_icon_update, draw_text_line, load_app_hicon, pt_in_rect,
    ui_font_face, unpack_lparam_coords, Canvas, COL_BTN_PRESS, COL_DANGER_TINT, COL_ERROR_TEXT,
    COL_MENU_BG, COL_MENU_BORDER, COL_ROW_HOVER, COL_SUCCESS_TEXT, COL_TEXT_DIM, COL_TEXT_MUTED,
    COL_TEXT_PRIMARY,
};
use crate::window_ops::{find_topmost_valid_window, is_valid_target_window, HiddenWindowInfo};
use crossbeam_channel::{Sender, TrySendError};
use std::borrow::Cow;
use std::collections::HashSet;
use std::mem::size_of;
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering},
    Arc, OnceLock, RwLock,
};
use std::time::{Duration, Instant};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::core::{w, Error, HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, SelectObject, SetBkMode,
    SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, HFONT, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, EnumThreadWindows, FindWindowW,
    GetClientRect, GetForegroundWindow, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
    IsWindow, LoadCursorW, PostMessageW, RegisterClassW, SendMessageW, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, GWLP_USERDATA, HCURSOR, HICON, HTCLIENT,
    ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, SM_CXICON, SM_CXSCREEN, SM_CXSMICON, SM_CYSCREEN,
    SW_SHOW, SW_SHOWNOACTIVATE, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    WM_SETCURSOR, WM_SETICON, WNDCLASSW, WS_CLIPCHILDREN, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

/// Posted from the tray icon (LMB) or tray popup to the daemon's control window to launch or focus `--settings`.
pub const WM_APP_OPEN_SETTINGS: u32 = 0x8007;
/// Posted from the tray popup to launch or focus `--history`.
pub const WM_APP_OPEN_HISTORY: u32 = 0x8008;
/// Posted from the tray popup's update item to launch or focus `--settings --system`.
pub const WM_APP_OPEN_UPDATES: u32 = 0x8027;

static TRAY_MENU_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
static TRAY_SUBMENU_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
static ACTIVE_TRAY_MENU_HWND: AtomicIsize = AtomicIsize::new(0);
static ACTIVE_TRAY_SUBMENU_HWND: AtomicIsize = AtomicIsize::new(0);
static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static LAST_TRAY_MENU_CLOSE_MS: AtomicU64 = AtomicU64::new(0);
static SUPPRESS_NEXT_LMB_UP: AtomicBool = AtomicBool::new(false);

#[inline]
fn monotonic_ms() -> u64 {
    PROCESS_START
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// Returns `true` when Windows Explorer has created the primary taskbar (`Shell_TrayWnd`),
/// indicating the Shell notification area is ready for `Shell_NotifyIconW(NIM_ADD)`.
pub fn is_shell_taskbar_ready() -> bool {
    #[cfg(windows)]
    // SAFETY: Read-only top-level class lookup for Explorer's taskbar window.
    unsafe {
        FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
            .map(|h| !h.0.is_null())
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        true
    }
}

pub struct TrayController {
    _tray_icon: TrayIcon,
    owned_icons: Vec<HICON>,
    badge_active: bool,
    last_tooltip_version: Option<String>,
}

impl Drop for TrayController {
    fn drop(&mut self) {
        // SAFETY: Frees any non-shared runtime HICON handles owned by the tray controller.
        unsafe {
            for hicon in self.owned_icons.drain(..) {
                if !hicon.0.is_null() {
                    let _ = DestroyIcon(hicon);
                }
            }
        }
    }
}

impl TrayController {
    pub fn new(daemon_hwnd: HWND) -> windows::core::Result<Self> {
        let daemon_hwnd_raw = daemon_hwnd.0 as isize;
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            let TrayIconEvent::Click {
                button,
                button_state,
                position,
                ..
            } = event
            else {
                return;
            };
            match (button, button_state) {
                (MouseButton::Left, MouseButtonState::Down) => {
                    let now_ms = monotonic_ms();
                    let closed_ms = LAST_TRAY_MENU_CLOSE_MS.load(Ordering::Relaxed);
                    let menu_active = ACTIVE_TRAY_MENU_HWND.load(Ordering::SeqCst) != 0;
                    let just_closed = closed_ms > 0 && now_ms.saturating_sub(closed_ms) < 250;
                    SUPPRESS_NEXT_LMB_UP.store(menu_active || just_closed, Ordering::Relaxed);
                }
                (MouseButton::Left, MouseButtonState::Up) => {
                    let suppressed = SUPPRESS_NEXT_LMB_UP.swap(false, Ordering::Relaxed);
                    let now_ms = monotonic_ms();
                    let closed_ms = LAST_TRAY_MENU_CLOSE_MS.load(Ordering::Relaxed);
                    let menu_active = ACTIVE_TRAY_MENU_HWND.load(Ordering::SeqCst) != 0;
                    let just_closed = closed_ms > 0 && now_ms.saturating_sub(closed_ms) < 250;
                    if suppressed || menu_active || just_closed {
                        LAST_TRAY_MENU_CLOSE_MS.store(0, Ordering::Relaxed);
                        return;
                    }
                    // SAFETY: Posts custom message to the daemon's hidden control window.
                    unsafe {
                        if daemon_hwnd_raw != 0 {
                            let _ = PostMessageW(
                                HWND(daemon_hwnd_raw as *mut _),
                                WM_APP_OPEN_SETTINGS,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                }
                (MouseButton::Right, MouseButtonState::Up) => {
                    let x = position.x.round() as i32;
                    let y = position.y.round() as i32;
                    // SAFETY: Posts custom message to the daemon's hidden control window.
                    unsafe {
                        if daemon_hwnd_raw != 0 {
                            let _ = PostMessageW(
                                HWND(daemon_hwnd_raw as *mut _),
                                WM_APP_OPEN_TRAY_MENU,
                                WPARAM(x as isize as usize),
                                LPARAM(y as isize),
                            );
                        }
                    }
                }
                _ => {}
            }
        }));

        let rgba = render_rgba(32);
        let icon = Icon::from_rgba(rgba, 32, 32)
            .map_err(|_| Error::new(HRESULT(0x8000_4005u32 as i32), "Failed to build tray RGBA icon"))?;
        let tray_icon = TrayIconBuilder::new()
            .with_tooltip("Easilith — ЛКМ: настройки, ПКМ: меню")
            .with_icon(icon)
            .build()
            .map_err(|_| Error::new(HRESULT(0x8000_4005u32 as i32), "Failed to build system tray icon"))?;

        // Attach the app icon to the hidden tray window on the main thread as well so Task Manager
        // and Windows shell queries always resolve the Easilith process icon.
        let owned_icons = unsafe { attach_process_thread_icons(GetCurrentThreadId()) };

        Ok(Self {
            _tray_icon: tray_icon,
            owned_icons,
            badge_active: false,
            last_tooltip_version: None,
        })
    }

    pub fn set_update_available(&mut self, available_version: Option<&str>) {
        let clean_ver = available_version
            .map(|v| v.trim().trim_start_matches(['v', 'V']))
            .filter(|v| !v.is_empty());
        let next_ver = clean_ver.map(str::to_string);
        if next_ver != self.last_tooltip_version {
            let tooltip = match clean_ver {
                Some(ver) => format!(
                    "Easilith — Доступно обновление v{}! (ЛКМ: настройки, ПКМ: меню)",
                    ver
                ),
                None => "Easilith — ЛКМ: настройки, ПКМ: меню".to_string(),
            };
            let _ = self._tray_icon.set_tooltip(Some(tooltip));
            self.last_tooltip_version = next_ver;
        }
        let show_badge = clean_ver.is_some();
        if show_badge != self.badge_active {
            let rgba = render_rgba_with_badge(32, show_badge);
            if let Ok(icon) = Icon::from_rgba(rgba, 32, 32) {
                if self._tray_icon.set_icon(Some(icon)).is_ok() {
                    self.badge_active = show_badge;
                }
            }
        }
    }
}

/// Spawns a fresh ephemeral `Easilith.exe --settings` (optionally `--system`) child process.
/// Call outside any `RefCell` borrow on `DAEMON_RUNTIME`.
pub fn spawn_settings_process(open_system: bool) {
    if let Ok(exe_path) = crate::ui_common::resolve_app_exe() {
        let mut cmd = Command::new(exe_path);
        cmd.arg("--settings");
        if open_system {
            cmd.arg("--system");
        }
        if crate::diag_log::is_file_logging_enabled() {
            cmd.arg("--log");
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(child) = cmd.spawn() {
            crate::ipc::allow_foreground_for_pid(child.id());
        }
    }
}

struct ThreadIconPair {
    big: HICON,
    small: HICON,
}

unsafe fn attach_process_thread_icons(thread_id: u32) -> Vec<HICON> {
    let mut owned = Vec::new();
    let Ok(hmod) = GetModuleHandleW(None) else {
        return owned;
    };
    let hinstance = HINSTANCE(hmod.0);
    let big_dim = GetSystemMetrics(SM_CXICON).max(32);
    let small_dim = GetSystemMetrics(SM_CXSMICON).max(16);

    let (big, big_owned) = load_app_hicon(hinstance, big_dim);
    if big_owned && !big.0.is_null() {
        owned.push(big);
    }
    let (small, small_owned) = load_app_hicon(hinstance, small_dim);
    if small_owned && !small.0.is_null() {
        owned.push(small);
    }

    let pair = ThreadIconPair { big, small };
    let _ = EnumThreadWindows(
        thread_id,
        Some(apply_icon_to_thread_window),
        LPARAM(&pair as *const ThreadIconPair as isize),
    );
    owned
}

unsafe extern "system" fn apply_icon_to_thread_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if !hwnd.0.is_null() && lparam.0 != 0 {
        let icons = &*(lparam.0 as *const ThreadIconPair);
        if !icons.big.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(icons.big.0 as isize),
            );
        }
        if !icons.small.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(icons.small.0 as isize),
            );
        }
    }
    BOOL::from(true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayMenuItemKind {
    UpdateAvailable,
    Settings,
    ScreenshotHistory,
    ImageEditor,
    ToggleFreeCursor,
    ToggleBorderless,
    TogglePinClickThrough,
    HiddenWindowsSubmenu,
    Quit,
}

const MAX_HIDDEN_SUBMENU_ROWS: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubmenuHitTarget {
    RestoreOne(usize),
    RestoreAll,
}

struct TrayMenuLayout {
    width: i32,
    height: i32,
    dpi: i32,
    items: Vec<(TrayMenuItemKind, RECT)>,
    dividers_y: [i32; 3],
}

/// Subtle 1px hairline visible against `COL_MENU_BG` (#2C2C2C), matching `COL_DIVIDER` contrast on `COL_BG`.
const COL_MENU_DIVIDER: COLORREF = color(66, 66, 66);

impl TrayMenuLayout {
    fn new(
        dpi: i32,
        has_update: bool,
        has_hidden: bool,
        has_image_editor: bool,
        has_pins: bool,
    ) -> Self {
        let s = |px: i32| -> i32 { (px * dpi) / 96 };
        let width = s(236);
        let pad = s(5);
        let item_left = pad;
        let item_right = width - pad;
        let row_h = s(28);
        let row_gap = s(2);
        let row_step = row_h + row_gap;
        let div_gap = s(4);

        let push_row = |items: &mut Vec<(TrayMenuItemKind, RECT)>, kind: TrayMenuItemKind, y: i32| {
            items.push((
                kind,
                RECT {
                    left: item_left,
                    top: y,
                    right: item_right,
                    bottom: y + row_h,
                },
            ));
        };

        let mut items = Vec::with_capacity(
            5 + usize::from(has_update)
                + usize::from(has_hidden)
                + usize::from(has_image_editor)
                + usize::from(has_pins),
        );
        let div1_y = s(35);
        let mut y = div1_y + 1 + div_gap;
        if has_update {
            push_row(&mut items, TrayMenuItemKind::UpdateAvailable, y);
            y += row_step;
        }
        push_row(&mut items, TrayMenuItemKind::Settings, y);
        y += row_step;
        push_row(&mut items, TrayMenuItemKind::ScreenshotHistory, y);
        y += row_step;
        if has_image_editor {
            push_row(&mut items, TrayMenuItemKind::ImageEditor, y);
            y += row_step;
        }
        let div2_y = (y - row_gap) + div_gap;
        y = div2_y + 1 + div_gap;
        push_row(&mut items, TrayMenuItemKind::ToggleFreeCursor, y);
        y += row_step;
        push_row(&mut items, TrayMenuItemKind::ToggleBorderless, y);
        y += row_step;
        if has_pins {
            push_row(&mut items, TrayMenuItemKind::TogglePinClickThrough, y);
            y += row_step;
        }
        if has_hidden {
            push_row(&mut items, TrayMenuItemKind::HiddenWindowsSubmenu, y);
            y += row_step;
        }
        let div3_y = (y - row_gap) + div_gap;
        let quit_y = div3_y + 1 + div_gap;
        push_row(&mut items, TrayMenuItemKind::Quit, quit_y);
        let height = quit_y + row_h + pad;

        Self {
            width,
            height,
            dpi,
            items,
            dividers_y: [div1_y, div2_y, div3_y],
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

    fn hit_test(&self, x: i32, y: i32) -> Option<TrayMenuItemKind> {
        for (kind, r) in &self.items {
            if pt_in_rect(*r, x, y) {
                return Some(*kind);
            }
        }
        None
    }

    fn item_rect(&self, target: TrayMenuItemKind) -> Option<RECT> {
        self.items
            .iter()
            .find(|(kind, _)| *kind == target)
            .map(|(_, r)| *r)
    }
}

struct TraySubmenuLayout {
    width: i32,
    height: i32,
    dpi: i32,
    items: Vec<(SubmenuHitTarget, RECT)>,
    divider_y: i32,
}

impl TraySubmenuLayout {
    fn new(dpi: i32, hidden_count: usize) -> Self {
        let s = |px: i32| -> i32 { (px * dpi) / 96 };
        let rect = |x: i32, y: i32, w: i32, h: i32| RECT {
            left: s(x),
            top: s(y),
            right: s(x + w),
            bottom: s(y + h),
        };

        let shown = hidden_count.min(MAX_HIDDEN_SUBMENU_ROWS);
        let mut items = Vec::with_capacity(shown + 1);
        let mut y = 5;
        for idx in 0..shown {
            items.push((SubmenuHitTarget::RestoreOne(idx), rect(5, y, 262, 36)));
            y += 38;
        }
        let div_dp = y + 1;
        y += 6;
        items.push((SubmenuHitTarget::RestoreAll, rect(5, y, 262, 28)));
        y += 33;
        Self {
            width: s(272),
            height: s(y),
            dpi,
            items,
            divider_y: s(div_dp),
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

    fn hit_test(&self, x: i32, y: i32) -> Option<SubmenuHitTarget> {
        for (kind, r) in &self.items {
            if pt_in_rect(*r, x, y) {
                return Some(*kind);
            }
        }
        None
    }
}

struct TrayMenuState {
    daemon_hwnd: HWND,
    available_update_version: Option<String>,
    free_cursor_module_enabled: bool,
    free_cursor_active: Arc<AtomicBool>,
    borderless_active: bool,
    pin_total: usize,
    pin_click_through: usize,
    hidden_count: usize,
    hidden_windows: Vec<HiddenWindowInfo>,
    event_tx: Sender<HookEvent>,
    prev_foreground: HWND,
    monitor_bounds: RECT,
    target_dpi: i32,
    layout: TrayMenuLayout,
    canvas: Canvas,
    hovered: Option<TrayMenuItemKind>,
    pressed: Option<TrayMenuItemKind>,
    hidden_submenu_open: bool,
    icon_rgba: Vec<u8>,
    icon_size: i32,
    font_header: HFONT,
    font_version: HFONT,
    font_item: HFONT,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
}

impl Drop for TrayMenuState {
    fn drop(&mut self) {
        // SAFETY: Releases GDI font resources owned by the transient popup menu window.
        unsafe {
            for font in [self.font_header, self.font_version, self.font_item] {
                if !font.0.is_null() {
                    let _ = DeleteObject(font);
                }
            }
        }
    }
}

struct TraySubmenuState {
    parent_menu_hwnd: HWND,
    hidden_windows: Vec<HiddenWindowInfo>,
    hidden_count: usize,
    event_tx: Sender<HookEvent>,
    layout: TraySubmenuLayout,
    canvas: Canvas,
    hovered: Option<SubmenuHitTarget>,
    pressed: Option<SubmenuHitTarget>,
    font_item: HFONT,
    font_small: HFONT,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
}

impl Drop for TraySubmenuState {
    fn drop(&mut self) {
        // SAFETY: Releases GDI font resources owned by the transient submenu popup window.
        unsafe {
            for font in [self.font_item, self.font_small] {
                if !font.0.is_null() {
                    let _ = DeleteObject(font);
                }
            }
        }
    }
}

/// Opens the native Windows 11 dark popup tray menu anchored near `(anchor_x, anchor_y)`.
#[allow(clippy::too_many_arguments)]
pub fn open_tray_menu(
    anchor_x: i32,
    anchor_y: i32,
    daemon_hwnd: HWND,
    shared_cfg: &Arc<RwLock<AppConfig>>,
    free_cursor_active: &Arc<AtomicBool>,
    borderless_windows: &Arc<RwLock<HashSet<isize>>>,
    hidden_window_count: &Arc<AtomicUsize>,
    hidden_windows: &Arc<RwLock<Vec<HiddenWindowInfo>>>,
    event_tx: &Sender<HookEvent>,
    available_update_version: Option<&str>,
) {
    // SAFETY: Creates a borderless topmost Win32 popup window on the daemon main UI thread.
    unsafe {
        let existing_sub = ACTIVE_TRAY_SUBMENU_HWND.swap(0, Ordering::SeqCst);
        if existing_sub != 0 {
            let sub_hwnd = HWND(existing_sub as *mut _);
            if IsWindow(sub_hwnd).as_bool() {
                let _ = DestroyWindow(sub_hwnd);
            }
        }
        let existing_raw = ACTIVE_TRAY_MENU_HWND.swap(0, Ordering::SeqCst);
        if existing_raw != 0 {
            let existing_hwnd = HWND(existing_raw as *mut _);
            if IsWindow(existing_hwnd).as_bool() {
                let _ = DestroyWindow(existing_hwnd);
                return;
            }
        }

        // Prevent flicker-reopen when clicking the tray icon while the popup just closed on mouse-down.
        let now_ms = monotonic_ms();
        let closed_ms = LAST_TRAY_MENU_CLOSE_MS.load(Ordering::Relaxed);
        if closed_ms > 0 && now_ms.saturating_sub(closed_ms) < 180 {
            LAST_TRAY_MENU_CLOSE_MS.store(0, Ordering::Relaxed);
            return;
        }

        let fg = GetForegroundWindow();
        let prev_foreground = if is_valid_target_window(fg) {
            fg
        } else {
            find_topmost_valid_window().unwrap_or_default()
        };

        let Ok(hmod) = GetModuleHandleW(None) else {
            return;
        };
        let hinstance = HINSTANCE(hmod.0);
        let class_name = w!("EasilithTrayPopupMenu");

        if !TRAY_MENU_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(tray_menu_wnd_proc),
                hInstance: hinstance,
                hCursor: cursor,
                hbrBackground: HBRUSH::default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        // Query per-monitor DPI and bounds for the monitor containing the tray click anchor.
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
        if let Some(mon) = crate::monitors::get_monitor_at_point(POINT {
            x: anchor_x,
            y: anchor_y,
        }) {
            if mon.dpi > 0 {
                target_dpi = mon.dpi as i32;
            }
            bounds = mon.rc_monitor;
        } else {
            let hmon = MonitorFromPoint(
                POINT {
                    x: anchor_x,
                    y: anchor_y,
                },
                MONITOR_DEFAULTTONEAREST,
            );
            if !hmon.is_invalid() {
                let mut mi = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                    bounds = mi.rcMonitor;
                }
            }
        }

        let (free_cursor_module_enabled, image_editor_module_enabled) = shared_cfg
            .read()
            .map(|c| (c.enable_free_cursor_module, c.enable_image_editor_module))
            .unwrap_or((true, true));
        let hidden_snapshot = hidden_windows
            .read()
            .map(|list| list.clone())
            .unwrap_or_default();
        let hidden_count = hidden_snapshot
            .len()
            .max(hidden_window_count.load(Ordering::Relaxed));
        let (pin_total, pin_click_through) = crate::screenshots::query_pins_status();
        let clean_update_ver = available_update_version
            .map(|v| v.trim().trim_start_matches(['v', 'V']))
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        let layout = TrayMenuLayout::new(
            target_dpi,
            clean_update_ver.is_some(),
            hidden_count > 0,
            image_editor_module_enabled,
            pin_total > 0,
        );
        let win_w = layout.width;
        let win_h = layout.height;

        let margin = layout.scale(8);
        let desired_x = if anchor_x + win_w + margin <= bounds.right {
            anchor_x
        } else {
            anchor_x - win_w
        };
        let desired_y = if anchor_y - win_h - margin >= bounds.top {
            anchor_y - win_h - margin
        } else {
            anchor_y + margin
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

        let borderless_active = !prev_foreground.0.is_null()
            && borderless_windows
                .read()
                .map(|set| set.contains(&(prev_foreground.0 as isize)))
                .unwrap_or(false);

        let icon_size = layout.scale(16).max(16);
        let icon_rgba = render_rgba(icon_size as u32);
        let face_text = ui_font_face();
        let state = Box::new(TrayMenuState {
            daemon_hwnd,
            available_update_version: clean_update_ver,
            free_cursor_module_enabled,
            free_cursor_active: Arc::clone(free_cursor_active),
            borderless_active,
            pin_total,
            pin_click_through,
            hidden_count,
            hidden_windows: hidden_snapshot,
            event_tx: event_tx.clone(),
            prev_foreground,
            monitor_bounds: bounds,
            target_dpi,
            layout,
            canvas: Canvas::empty(),
            hovered: None,
            pressed: None,
            hidden_submenu_open: false,
            icon_rgba,
            icon_size,
            font_header: create_ui_font(target_dpi, 9, 600, face_text),
            font_version: create_ui_font(target_dpi, 8, 400, face_text),
            font_item: create_ui_font(target_dpi, 9, 400, face_text),
            cursor_arrow: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            cursor_hand: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
        });

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        ACTIVE_TRAY_MENU_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
    }
}

unsafe fn close_tray_submenu() {
    let sub_raw = ACTIVE_TRAY_SUBMENU_HWND.swap(0, Ordering::SeqCst);
    if sub_raw != 0 {
        let sub_hwnd = HWND(sub_raw as *mut _);
        if IsWindow(sub_hwnd).as_bool() {
            let _ = DestroyWindow(sub_hwnd);
        }
    }
}

/// Destroys only the transient tray popup window (and any open submenu) on the daemon main UI thread
/// (for example before recreating the tray icon on `TaskbarCreated`).
pub fn close_tray_popup() {
    // SAFETY: Must be called on the main UI thread that owns the tray popup HWNDs.
    unsafe {
        close_tray_submenu();
        let tray_raw = ACTIVE_TRAY_MENU_HWND.swap(0, Ordering::SeqCst);
        if tray_raw != 0 {
            let hwnd = HWND(tray_raw as *mut _);
            if IsWindow(hwnd).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

/// Destroys any open tray popup on the daemon main UI thread during shutdown
/// and closes any open standalone Screenshot History window.
pub fn close_open_windows() {
    close_tray_popup();
    // SAFETY: Closes any standalone Screenshot History top-level window asynchronously.
    unsafe {
        let history_hwnd = crate::screenshots::find_history_window();
        if !history_hwnd.0.is_null() {
            let _ = PostMessageW(history_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

#[inline]
unsafe fn close_tray_menu(hwnd: HWND, from_deactivate: bool) {
    close_tray_submenu();
    if ACTIVE_TRAY_MENU_HWND
        .compare_exchange(hwnd.0 as isize, 0, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        LAST_TRAY_MENU_CLOSE_MS.store(
            if from_deactivate { monotonic_ms() } else { 0 },
            Ordering::Relaxed,
        );
        let _ = DestroyWindow(hwnd);
    }
}

unsafe fn open_hidden_windows_submenu(parent_hwnd: HWND) {
    let parent_ptr = GetWindowLongPtrW(parent_hwnd, GWLP_USERDATA) as *mut TrayMenuState;
    if parent_ptr.is_null() {
        return;
    }

    // Extract all needed state before any Win32 call that could re-enter `parent_hwnd` and drop it.
    let (
        already_open,
        trigger_item_rect,
        target_dpi,
        monitor_bounds,
        hidden_windows,
        hidden_count,
        event_tx,
        cursor_arrow,
        cursor_hand,
    ) = {
        let state = &*parent_ptr;
        (
            state.hidden_submenu_open,
            state.layout.item_rect(TrayMenuItemKind::HiddenWindowsSubmenu),
            state.target_dpi,
            state.monitor_bounds,
            state.hidden_windows.clone(),
            state.hidden_count,
            state.event_tx.clone(),
            state.cursor_arrow,
            state.cursor_hand,
        )
    };

    if already_open {
        let sub_raw = ACTIVE_TRAY_SUBMENU_HWND.load(Ordering::SeqCst);
        if sub_raw != 0 && IsWindow(HWND(sub_raw as *mut _)).as_bool() {
            return;
        }
    }

    close_tray_submenu();

    let Some(item_rect) = trigger_item_rect else {
        return;
    };
    let mut parent_rect = RECT::default();
    if GetWindowRect(parent_hwnd, &mut parent_rect).is_err() {
        return;
    }

    let Ok(hmod) = GetModuleHandleW(None) else {
        return;
    };
    let hinstance = HINSTANCE(hmod.0);
    let class_name = w!("EasilithTraySubmenu");

    if !TRAY_SUBMENU_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_submenu_wnd_proc),
            hInstance: hinstance,
            hCursor: cursor,
            hbrBackground: HBRUSH::default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }

    let layout = TraySubmenuLayout::new(target_dpi, hidden_windows.len());
    let gap = layout.scale(2);
    let margin = layout.scale(6);

    let desired_x = if parent_rect.right + gap + layout.width + margin <= monitor_bounds.right {
        parent_rect.right + gap
    } else {
        parent_rect.left - gap - layout.width
    };
    let min_x = monitor_bounds.left + margin;
    let max_x = (monitor_bounds.right - layout.width - margin).max(min_x);
    let sub_x = desired_x.clamp(min_x, max_x);

    let anchor_y = parent_rect.top + item_rect.top - layout.scale(4);
    let min_y = monitor_bounds.top + margin;
    let max_y = (monitor_bounds.bottom - layout.height - margin).max(min_y);
    let sub_y = anchor_y.clamp(min_y, max_y);

    let Ok(sub_hwnd) = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class_name,
        w!(""),
        WS_POPUP | WS_CLIPCHILDREN,
        sub_x,
        sub_y,
        layout.width,
        layout.height,
        HWND::default(),
        None,
        hinstance,
        None,
    ) else {
        return;
    };

    if !IsWindow(parent_hwnd).as_bool() {
        let _ = DestroyWindow(sub_hwnd);
        return;
    }

    apply_dark_dwm_frame_colors(sub_hwnd, COL_MENU_BG, COL_MENU_BORDER);

    let face_text = ui_font_face();
    let sub_state = Box::new(TraySubmenuState {
        parent_menu_hwnd: parent_hwnd,
        hidden_windows,
        hidden_count,
        event_tx,
        layout,
        canvas: Canvas::empty(),
        hovered: None,
        pressed: None,
        font_item: create_ui_font(target_dpi, 9, 400, face_text),
        font_small: create_ui_font(target_dpi, 8, 400, face_text),
        cursor_arrow,
        cursor_hand,
    });

    SetWindowLongPtrW(sub_hwnd, GWLP_USERDATA, Box::into_raw(sub_state) as isize);
    ACTIVE_TRAY_SUBMENU_HWND.store(sub_hwnd.0 as isize, Ordering::SeqCst);

    let parent_ptr_after = GetWindowLongPtrW(parent_hwnd, GWLP_USERDATA) as *mut TrayMenuState;
    if !parent_ptr_after.is_null() {
        (*parent_ptr_after).hidden_submenu_open = true;
    }

    let _ = ShowWindow(sub_hwnd, SW_SHOWNOACTIVATE);
    let _ = InvalidateRect(sub_hwnd, None, false);
}

unsafe extern "system" fn tray_menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayMenuState;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !state_ptr.is_null() && !hdc.0.is_null() {
                paint_tray_menu(hwnd, hdc, &mut *state_ptr);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !state_ptr.is_null() {
                let (should_open_submenu, should_close_submenu) = {
                    let state = &mut *state_ptr;
                    let (x, y) = unpack_lparam_coords(lparam);
                    let next = state.layout.hit_test(x, y);
                    if next != state.hovered {
                        state.hovered = next;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    let over_hidden = matches!(next, Some(TrayMenuItemKind::HiddenWindowsSubmenu));
                    let close_sub = !over_hidden && state.hidden_submenu_open;
                    if close_sub {
                        state.hidden_submenu_open = false;
                    }
                    (over_hidden, close_sub)
                };
                if should_close_submenu {
                    close_tray_submenu();
                } else if should_open_submenu {
                    open_hidden_windows_submenu(hwnd);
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
                let (was_pressed, clicked, daemon_hwnd, fc_enabled, pin_ct, event_tx, prev_fg) = {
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
                        state.daemon_hwnd,
                        state.free_cursor_module_enabled,
                        state.pin_click_through,
                        state.event_tx.clone(),
                        state.prev_foreground,
                    )
                };

                if was_pressed {
                    let _ = ReleaseCapture();
                }

                // Clicking a submenu trigger opens/keeps the submenu instead of dismissing the popup.
                if let Some(TrayMenuItemKind::HiddenWindowsSubmenu) = clicked {
                    open_hidden_windows_submenu(hwnd);
                    return LRESULT(0);
                }

                close_tray_menu(hwnd, false);

                if let Some(item) = clicked {
                    match item {
                        TrayMenuItemKind::UpdateAvailable => {
                            let _ = PostMessageW(
                                daemon_hwnd,
                                WM_APP_OPEN_UPDATES,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                        TrayMenuItemKind::Settings => {
                            let _ = PostMessageW(
                                daemon_hwnd,
                                WM_APP_OPEN_SETTINGS,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                        TrayMenuItemKind::ScreenshotHistory => {
                            let _ = PostMessageW(
                                daemon_hwnd,
                                WM_APP_OPEN_HISTORY,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                        TrayMenuItemKind::ImageEditor => {
                            let _ = PostMessageW(
                                daemon_hwnd,
                                WM_APP_IMAGE_EDITOR_OPEN,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                        TrayMenuItemKind::HiddenWindowsSubmenu => {}
                        TrayMenuItemKind::ToggleFreeCursor => {
                            if fc_enabled {
                                let _ = send_tray_event(
                                    &event_tx,
                                    HookEvent::HotkeyCommand(CommandAction::ToggleFreeCursor),
                                );
                            } else {
                                let _ = PostMessageW(
                                    daemon_hwnd,
                                    WM_APP_OPEN_SETTINGS,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                        TrayMenuItemKind::ToggleBorderless => {
                            if is_valid_target_window(prev_fg) {
                                let _ = SetForegroundWindow(prev_fg);
                                let _ = send_tray_event(
                                    &event_tx,
                                    HookEvent::ToggleBorderlessWindow(prev_fg.0 as isize),
                                );
                            }
                        }
                        TrayMenuItemKind::TogglePinClickThrough => {
                            crate::screenshots::set_all_pins_click_through(if pin_ct > 0 {
                                0
                            } else {
                                1
                            });
                        }
                        TrayMenuItemKind::Quit => {
                            if !send_tray_event(&event_tx, HookEvent::QuitRequested) {
                                let _ = PostMessageW(
                                    daemon_hwnd,
                                    WM_APP_DAEMON_QUIT,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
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
            if (wparam.0 as u16) == VK_ESCAPE.0 {
                close_tray_menu(hwnd, false);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                let sub_raw = ACTIVE_TRAY_SUBMENU_HWND.load(Ordering::SeqCst);
                if sub_raw != 0 && lparam.0 == sub_raw {
                    return LRESULT(0);
                }
                close_tray_menu(hwnd, true);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KILLFOCUS => {
            let sub_raw = ACTIVE_TRAY_SUBMENU_HWND.load(Ordering::SeqCst);
            if sub_raw != 0 && wparam.0 as isize == sub_raw {
                return LRESULT(0);
            }
            close_tray_menu(hwnd, true);
            LRESULT(0)
        }
        WM_DESTROY => {
            close_tray_submenu();
            let _ = ACTIVE_TRAY_MENU_HWND.compare_exchange(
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

unsafe extern "system" fn tray_submenu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TraySubmenuState;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !state_ptr.is_null() && !hdc.0.is_null() {
                paint_tray_submenu(hwnd, hdc, &mut *state_ptr);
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
                let (was_pressed, clicked, target_win, parent_hwnd, event_tx) = {
                    let state = &mut *state_ptr;
                    let (x, y) = unpack_lparam_coords(lparam);
                    let released = state.layout.hit_test(x, y);
                    let pressed = state.pressed.take();
                    let clicked = match pressed {
                        Some(p) if released == Some(p) => Some(p),
                        None => released,
                        _ => None,
                    };
                    let target_win = match clicked {
                        Some(SubmenuHitTarget::RestoreOne(idx)) => state
                            .hidden_windows
                            .get(idx)
                            .map(|w| (w.hwnd_raw, w.pid)),
                        _ => None,
                    };
                    (
                        pressed.is_some(),
                        clicked,
                        target_win,
                        state.parent_menu_hwnd,
                        state.event_tx.clone(),
                    )
                };

                if was_pressed {
                    let _ = ReleaseCapture();
                }

                if let Some(target) = clicked {
                    match target {
                        SubmenuHitTarget::RestoreOne(_) => {
                            if !parent_hwnd.0.is_null() && IsWindow(parent_hwnd).as_bool() {
                                close_tray_menu(parent_hwnd, false);
                            } else {
                                close_tray_submenu();
                            }
                            if let Some((hwnd_raw, pid)) = target_win {
                                let _ = send_tray_event(
                                    &event_tx,
                                    HookEvent::RestoreHiddenWindow { hwnd_raw, pid },
                                );
                            }
                            return LRESULT(0);
                        }
                        SubmenuHitTarget::RestoreAll => {
                            if !parent_hwnd.0.is_null() && IsWindow(parent_hwnd).as_bool() {
                                close_tray_menu(parent_hwnd, false);
                            } else {
                                close_tray_submenu();
                            }
                            let _ = send_tray_event(&event_tx, HookEvent::RestoreHiddenWindows);
                            return LRESULT(0);
                        }
                    }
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
            if (wparam.0 as u16) == VK_ESCAPE.0 {
                let parent_raw = ACTIVE_TRAY_MENU_HWND.load(Ordering::SeqCst);
                if parent_raw != 0 && IsWindow(HWND(parent_raw as *mut _)).as_bool() {
                    close_tray_menu(HWND(parent_raw as *mut _), false);
                } else {
                    close_tray_submenu();
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                if ACTIVE_TRAY_SUBMENU_HWND.load(Ordering::SeqCst) != hwnd.0 as isize {
                    return LRESULT(0);
                }
                let parent_raw = ACTIVE_TRAY_MENU_HWND.load(Ordering::SeqCst);
                if parent_raw != 0 && lparam.0 == parent_raw {
                    return LRESULT(0);
                }
                if parent_raw != 0 && IsWindow(HWND(parent_raw as *mut _)).as_bool() {
                    close_tray_menu(HWND(parent_raw as *mut _), true);
                } else {
                    close_tray_submenu();
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KILLFOCUS => {
            if ACTIVE_TRAY_SUBMENU_HWND.load(Ordering::SeqCst) != hwnd.0 as isize {
                return LRESULT(0);
            }
            let parent_raw = ACTIVE_TRAY_MENU_HWND.load(Ordering::SeqCst);
            if parent_raw != 0 && wparam.0 as isize == parent_raw {
                return LRESULT(0);
            }
            if parent_raw != 0 && IsWindow(HWND(parent_raw as *mut _)).as_bool() {
                close_tray_menu(HWND(parent_raw as *mut _), true);
            } else {
                close_tray_submenu();
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = ACTIVE_TRAY_SUBMENU_HWND.compare_exchange(
                hwnd.0 as isize,
                0,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
            if !state_ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(state_ptr));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_tray_menu(hwnd: HWND, screen_dc: HDC, state: &mut TrayMenuState) {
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
    let fc_on = state.free_cursor_module_enabled && state.free_cursor_active.load(Ordering::Relaxed);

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

    let logo_y = (1 + lay.dividers_y[0] - state.icon_size) / 2;
    canvas.draw_rgba(
        s(12),
        logo_y,
        state.icon_size,
        state.icon_size,
        &state.icon_rgba,
    );

    for y in lay.dividers_y {
        canvas.draw_hline(s(10), width - s(10), y, COL_MENU_DIVIDER);
    }

    for (kind, r) in &lay.items {
        let is_hovered = state.hovered == Some(*kind);
        let is_pressed = state.pressed == Some(*kind);
        let row_bg = if *kind == TrayMenuItemKind::UpdateAvailable {
            if is_pressed {
                color(20, 40, 29)
            } else if is_hovered {
                color(32, 62, 44)
            } else {
                color(24, 46, 34)
            }
        } else if is_pressed {
            COL_BTN_PRESS
        } else if is_hovered {
            COL_ROW_HOVER
        } else {
            COL_MENU_BG
        };
        if *kind == TrayMenuItemKind::UpdateAvailable {
            canvas.draw_rounded_box(*r, sf(4.0), row_bg, Some((color(48, 96, 68), border_w)));
        } else if *kind == TrayMenuItemKind::Quit {
            if is_pressed {
                canvas.draw_rounded_box_alpha(*r, sf(4.0), COL_DANGER_TINT, 0.24);
            } else if is_hovered {
                canvas.draw_rounded_box_alpha(*r, sf(4.0), COL_DANGER_TINT, 0.16);
            }
        } else if is_hovered || is_pressed {
            canvas.draw_rounded_box(*r, sf(4.0), row_bg, None);
        }

        let glyph_cx = (r.left + s(15)) as f32;
        let glyph_cy = (r.top + r.bottom) as f32 * 0.5;
        let icon_col = if is_hovered {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        };

        match kind {
            TrayMenuItemKind::UpdateAvailable => {
                draw_icon_update(canvas, glyph_cx, glyph_cy, sf(0.95), COL_SUCCESS_TEXT);
                draw_chevron_right(
                    canvas,
                    (r.right - s(12)) as f32,
                    glyph_cy,
                    sf(0.82),
                    COL_SUCCESS_TEXT,
                );
            }
            TrayMenuItemKind::Settings => {
                draw_menu_settings_icon(canvas, glyph_cx, glyph_cy, sf(1.0), icon_col);
            }
            TrayMenuItemKind::ScreenshotHistory => {
                draw_icon_history(canvas, glyph_cx, glyph_cy, sf(1.0), icon_col);
            }
            TrayMenuItemKind::ImageEditor => {
                draw_icon_pencil(
                    canvas,
                    glyph_cx + sf(0.3),
                    glyph_cy - sf(0.3),
                    sf(1.06),
                    icon_col,
                );
            }
            TrayMenuItemKind::ToggleFreeCursor => {
                if fc_on {
                    draw_menu_checkmark(canvas, glyph_cx, glyph_cy, sf(1.0), COL_TEXT_PRIMARY);
                }
            }
            TrayMenuItemKind::ToggleBorderless => {
                if state.borderless_active {
                    draw_menu_checkmark(canvas, glyph_cx, glyph_cy, sf(1.0), COL_TEXT_PRIMARY);
                }
            }
            TrayMenuItemKind::TogglePinClickThrough => {
                if state.pin_click_through > 0 {
                    draw_menu_checkmark(canvas, glyph_cx, glyph_cy, sf(1.0), COL_TEXT_PRIMARY);
                } else {
                    draw_icon_pin(canvas, glyph_cx, glyph_cy, sf(0.9), icon_col);
                }
            }
            TrayMenuItemKind::HiddenWindowsSubmenu => {
                draw_menu_restore_icon(canvas, glyph_cx, glyph_cy, sf(1.0), row_bg, icon_col);
                draw_chevron_right(
                    canvas,
                    (r.right - s(12)) as f32,
                    glyph_cy,
                    sf(0.82),
                    icon_col,
                );
            }
            TrayMenuItemKind::Quit => {
                let quit_icon_col = if is_hovered || is_pressed {
                    COL_ERROR_TEXT
                } else {
                    COL_TEXT_MUTED
                };
                draw_menu_exit_icon(canvas, glyph_cx, glyph_cy, sf(1.0), quit_icon_col);
            }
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

    let header_rect = RECT {
        left: s(34),
        top: 1,
        right: width - s(12),
        bottom: lay.dividers_y[0],
    };
    draw_text_line(
        mem_dc,
        state.font_header,
        COL_TEXT_PRIMARY,
        header_rect,
        "Easilith",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        state.font_version,
        COL_TEXT_DIM,
        header_rect,
        concat!("v", env!("CARGO_PKG_VERSION")),
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    for (kind, r) in &lay.items {
        let is_hovered = state.hovered == Some(*kind);
        let is_pressed = state.pressed == Some(*kind);
        let (label, text_col): (Cow<'static, str>, COLORREF) = match kind {
            TrayMenuItemKind::UpdateAvailable => (
                Cow::Owned(format!(
                    "Доступна v{}",
                    state.available_update_version.as_deref().unwrap_or("")
                )),
                COL_SUCCESS_TEXT,
            ),
            TrayMenuItemKind::Settings => (Cow::Borrowed("Настройки"), COL_TEXT_PRIMARY),
            TrayMenuItemKind::ScreenshotHistory => {
                (Cow::Borrowed("История скриншотов"), COL_TEXT_PRIMARY)
            }
            TrayMenuItemKind::ImageEditor => {
                (Cow::Borrowed("Редактор изображений"), COL_TEXT_PRIMARY)
            }
            TrayMenuItemKind::ToggleFreeCursor => {
                if state.free_cursor_module_enabled {
                    (Cow::Borrowed("Свободный курсор"), COL_TEXT_PRIMARY)
                } else {
                    (Cow::Borrowed("Свободный курсор (выкл.)"), COL_TEXT_DIM)
                }
            }
            TrayMenuItemKind::ToggleBorderless => {
                (Cow::Borrowed("Безрамочный режим"), COL_TEXT_PRIMARY)
            }
            TrayMenuItemKind::TogglePinClickThrough => {
                if state.pin_click_through > 0 {
                    (Cow::Borrowed("Вернуть клики закреплённым"), COL_TEXT_PRIMARY)
                } else if state.pin_total > 1 {
                    (Cow::Borrowed("Сквозной режим закреплённых"), COL_TEXT_PRIMARY)
                } else {
                    (Cow::Borrowed("Сквозной режим (Pin)"), COL_TEXT_PRIMARY)
                }
            }
            TrayMenuItemKind::HiddenWindowsSubmenu => (
                Cow::Owned(format!("Скрытые окна ({})", state.hidden_count)),
                COL_TEXT_PRIMARY,
            ),
            TrayMenuItemKind::Quit => (
                Cow::Borrowed("Выход"),
                if is_hovered || is_pressed {
                    COL_ERROR_TEXT
                } else {
                    COL_TEXT_PRIMARY
                },
            ),
        };

        let right_pad = if matches!(
            kind,
            TrayMenuItemKind::HiddenWindowsSubmenu | TrayMenuItemKind::UpdateAvailable
        ) {
            s(24)
        } else {
            s(10)
        };
        draw_text_line(
            mem_dc,
            state.font_item,
            text_col,
            RECT {
                left: r.left + s(30),
                top: r.top,
                right: r.right - right_pad,
                bottom: r.bottom,
            },
            &label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    let _ = BitBlt(screen_dc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(mem_bmp);
    let _ = DeleteDC(mem_dc);
}

unsafe fn paint_tray_submenu(hwnd: HWND, screen_dc: HDC, state: &mut TraySubmenuState) {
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

    canvas.draw_hline(s(10), width - s(10), lay.divider_y, COL_MENU_DIVIDER);

    for (target, r) in &lay.items {
        let is_hovered = state.hovered == Some(*target);
        let is_pressed = state.pressed == Some(*target);
        match *target {
            SubmenuHitTarget::RestoreOne(_) | SubmenuHitTarget::RestoreAll => {
                if is_hovered || is_pressed {
                    let row_bg = if is_pressed {
                        COL_BTN_PRESS
                    } else {
                        COL_ROW_HOVER
                    };
                    canvas.draw_rounded_box(*r, sf(4.0), row_bg, None);
                }
            }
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

    for (target, r) in &lay.items {
        match *target {
            SubmenuHitTarget::RestoreOne(idx) => {
                if let Some(info) = state.hidden_windows.get(idx) {
                    draw_text_line(
                        mem_dc,
                        state.font_item,
                        COL_TEXT_PRIMARY,
                        RECT {
                            left: r.left + s(10),
                            top: r.top + s(2),
                            right: r.right - s(10),
                            bottom: r.top + s(20),
                        },
                        &info.title,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                    let subtitle = if !info.exe_name.is_empty() {
                        info.exe_name.as_str()
                    } else {
                        "Окно"
                    };
                    draw_text_line(
                        mem_dc,
                        state.font_small,
                        COL_TEXT_MUTED,
                        RECT {
                            left: r.left + s(10),
                            top: r.top + s(19),
                            right: r.right - s(10),
                            bottom: r.bottom - s(2),
                        },
                        subtitle,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
            }
            SubmenuHitTarget::RestoreAll => {
                let label = format!("Восстановить все ({})", state.hidden_count);
                draw_text_line(
                    mem_dc,
                    state.font_item,
                    COL_TEXT_PRIMARY,
                    RECT {
                        left: r.left + s(10),
                        top: r.top,
                        right: r.right - s(10),
                        bottom: r.bottom,
                    },
                    &label,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
        }
    }

    let _ = BitBlt(screen_dc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(mem_bmp);
    let _ = DeleteDC(mem_dc);
}

fn draw_menu_checkmark(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.5 * scale).max(1.25);
    let x0 = cx - 4.0 * scale;
    let y0 = cy + 0.2 * scale;
    let x1 = cx - 1.2 * scale;
    let y1 = cy + 3.2 * scale;
    let x2 = cx + 4.2 * scale;
    let y2 = cy - 3.0 * scale;
    canvas.draw_segment(x0, y0, x1, y1, stroke, col);
    canvas.draw_segment(x1, y1, x2, y2, stroke, col);
}

fn send_tray_event(event_tx: &Sender<HookEvent>, ev: HookEvent) -> bool {
    match event_tx.try_send(ev) {
        Ok(()) => true,
        Err(TrySendError::Full(ev)) => event_tx
            .send_timeout(ev, Duration::from_millis(150))
            .is_ok(),
        Err(TrySendError::Disconnected(_)) => false,
    }
}

fn draw_menu_settings_icon(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.0);
    let half_w = 4.6 * scale;
    let dy = 2.4 * scale;
    let knob_r = (1.65 * scale).max(1.4);
    canvas.draw_segment(cx - half_w, cy - dy, cx + half_w, cy - dy, stroke, col);
    canvas.draw_circle(cx + 1.8 * scale, cy - dy, knob_r, col);
    canvas.draw_segment(cx - half_w, cy + dy, cx + half_w, cy + dy, stroke, col);
    canvas.draw_circle(cx - 1.8 * scale, cy + dy, knob_r, col);
}

fn draw_menu_restore_icon(
    canvas: &mut Canvas,
    cx: f32,
    cy: f32,
    scale: f32,
    bg: COLORREF,
    col: COLORREF,
) {
    let stroke = (1.1 * scale).max(1.0);
    let hw = (4.8 * scale).round() as i32;
    let hh = (4.0 * scale).round() as i32;
    let icx = cx.round() as i32;
    let icy = cy.round() as i32;
    canvas.draw_rounded_box(
        RECT {
            left: icx - hw,
            top: icy - hh,
            right: icx + hw,
            bottom: icy + hh,
        },
        1.8 * scale,
        bg,
        Some((col, stroke)),
    );
    canvas.draw_segment(
        cx - 3.6 * scale,
        cy - 1.6 * scale,
        cx + 3.6 * scale,
        cy - 1.6 * scale,
        stroke,
        col,
    );
}

fn draw_menu_exit_icon(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    let x0 = cx - 4.4 * scale;
    let x1 = cx;
    let y0 = cy - 4.0 * scale;
    let y1 = cy + 4.0 * scale;
    // Door frame (open on the right)
    canvas.draw_segment(x0, y0, x1, y0, stroke, col);
    canvas.draw_segment(x0, y0, x0, y1, stroke, col);
    canvas.draw_segment(x0, y1, x1, y1, stroke, col);
    // Outgoing arrow
    let ax0 = cx - 1.6 * scale;
    let ax1 = cx + 4.4 * scale;
    let barb_x = cx + 2.0 * scale;
    let barb_dy = 2.4 * scale;
    canvas.draw_segment(ax0, cy, ax1, cy, stroke, col);
    canvas.draw_segment(ax1, cy, barb_x, cy - barb_dy, stroke, col);
    canvas.draw_segment(ax1, cy, barb_x, cy + barb_dy, stroke, col);
}
