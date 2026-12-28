use crate::config::{query_window_exe_name, utf16_eq_ascii, TaskbarMonitorMode};
use crate::monitors::enumerate_monitors_with_ids;
use std::cell::RefCell;
use std::mem::size_of;
use std::sync::{
    atomic::{fence, AtomicBool, AtomicI32, AtomicI8, AtomicIsize, AtomicU32, AtomicUsize, Ordering},
    mpsc, Mutex, OnceLock,
};
use std::thread::{self, JoinHandle};
use std::time::Instant;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, SetLastError, BOOL, COLORREF, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, POINT,
    RECT, WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowW,
    GetClassNameW, GetCursorPos, GetForegroundWindow, GetLayeredWindowAttributes, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, KillTimer, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW,
    TranslateMessage, EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE, GWL_STYLE, GWLP_USERDATA,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, LWA_COLORKEY, MSG, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_CREATE, WM_DESTROY, WM_DISPLAYCHANGE, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_TIMER, WNDCLASSW, WS_CAPTION, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const MAX_TRACKED_TASKBARS: usize = 8;
const FADE_TICK_MS: u32 = 16;
const FADE_DURATION_MS: f32 = 130.0;
const VERIFY_STYLES_DELAYS_MS: [u32; 4] = [250, 700, 1_500, 3_000];
const INTERACTION_WATCH_MS: u32 = 250;

const TIMER_FADE: usize = 100;
const TIMER_VERIFY_STYLES: usize = 101;
const TIMER_INTERACTION_WATCH: usize = 102;
const TIMER_LEAVE_BASE: usize = 200;

const WM_APP_HOVER_UPDATE: u32 = 0x8201;
const WM_APP_CONFIG_UPDATED: u32 = 0x8202;
const WM_APP_WIN_EVENT: u32 = 0x8203;
const WM_APP_SHUTDOWN: u32 = 0x8204;
const WM_APP_REFRESH_TOPOLOGY: u32 = 0x8205;
const WM_APP_SHELL_TASKBAR_EVENT: u32 = 0x8206;

const BUTTON_ACTION_NONE: isize = 0;
const BUTTON_ACTION_DOWN: isize = 1;
const BUTTON_ACTION_UP: isize = 2;

/// Posted to `daemon_hwnd` when tracked taskbar count changes (e.g. monitor plug/unplug,
/// mode change, or Explorer restart) so `ModuleRegistry` can attach/detach `WH_MOUSE_LL`.
pub const WM_APP_SECONDARY_TASKBAR_TOPOLOGY: u32 = 0x800D;

const WM_QUERYENDSESSION_MSG: u32 = 0x0011;
const WM_ENDSESSION_MSG: u32 = 0x0016;
const WM_SETTINGCHANGE_MSG: u32 = 0x001A;
const WM_POWERBROADCAST_MSG: u32 = 0x0218;
const WM_THEMECHANGED_MSG: u32 = 0x031A;
const WM_DWMCOMPOSITIONCHANGED_MSG: u32 = 0x031E;
const WM_DWMCOLORIZATIONCOLORIZATIONCHANGE_MSG: u32 = 0x0320;

const PBT_APMRESUMECRITICAL_PARAM: usize = 0x0006;
const PBT_APMRESUMESUSPEND_PARAM: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC_PARAM: usize = 0x0012;

const EVENT_SYSTEM_MENUPOPUPSTART_ID: u32 = 0x0006;
const EVENT_SYSTEM_CAPTURESTART_ID: u32 = 0x0008;
const EVENT_SYSTEM_CAPTUREEND_ID: u32 = 0x0009;
const EVENT_SYSTEM_DESKTOPSWITCH_ID: u32 = 0x0020;
const EVENT_OBJECT_DESTROY_ID: u32 = 0x8001;
const EVENT_OBJECT_SHOW_ID: u32 = 0x8002;
const OBJID_WINDOW_ID: i32 = 0;
const CHILDID_SELF_ID: i32 = 0;

const MONITORINFOF_PRIMARY_FLAG: u32 = 0x0000_0001;
const VK_LBUTTON_CODE: i32 = 0x01;
const VK_RBUTTON_CODE: i32 = 0x02;
const VK_MBUTTON_CODE: i32 = 0x04;

#[derive(Debug, Clone, PartialEq, Eq)]
struct RuntimeTaskbarConfig {
    idle_alpha: u8,
    leave_delay_ms: u32,
    monitor_mode: TaskbarMonitorMode,
    monitor_id: String,
}

impl Default for RuntimeTaskbarConfig {
    fn default() -> Self {
        Self {
            idle_alpha: 1,
            leave_delay_ms: 200,
            monitor_mode: TaskbarMonitorMode::AllSecondary,
            monitor_id: String::new(),
        }
    }
}

fn desired_config_slot() -> &'static Mutex<RuntimeTaskbarConfig> {
    static SLOT: OnceLock<Mutex<RuntimeTaskbarConfig>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(RuntimeTaskbarConfig::default()))
}

static CTRL_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
static TRACKING_ENABLED: AtomicBool = AtomicBool::new(false);
static CONTROLLER_HWND: AtomicIsize = AtomicIsize::new(0);
static DAEMON_NOTIFY_HWND: AtomicIsize = AtomicIsize::new(0);

static RECT_SEQ: AtomicU32 = AtomicU32::new(0);
static PRIMARY_VALID: AtomicBool = AtomicBool::new(false);
static PRIMARY_TRACKED: AtomicBool = AtomicBool::new(false);
static PRIMARY_RECT: [AtomicI32; 4] = [
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
];
static TASKBAR_COUNT: AtomicUsize = AtomicUsize::new(0);
static TASKBAR_RECTS: [[AtomicI32; 4]; MAX_TRACKED_TASKBARS] = [
    [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)],
    [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)],
    [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)],
    [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)],
    [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)],
    [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)],
    [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)],
    [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)],
];
static TRACKED_HWNDS: [AtomicIsize; MAX_TRACKED_TASKBARS] = [
    AtomicIsize::new(0),
    AtomicIsize::new(0),
    AtomicIsize::new(0),
    AtomicIsize::new(0),
    AtomicIsize::new(0),
    AtomicIsize::new(0),
    AtomicIsize::new(0),
    AtomicIsize::new(0),
];
static LAST_HOVER_INDEX: AtomicI8 = AtomicI8::new(-1);
static LAST_BUTTON_ENGAGED: AtomicBool = AtomicBool::new(false);
static ANY_TASKBAR_ENGAGED_OR_VISIBLE: AtomicBool = AtomicBool::new(false);
static WIN_EVENT_PENDING: AtomicBool = AtomicBool::new(false);
static SHELL_EVENT_PENDING: AtomicBool = AtomicBool::new(false);
static WATCH_PRIMARY_CLASS: AtomicBool = AtomicBool::new(false);

/// Returns `true` when the module is active and at least one matching taskbar is tracked.
#[inline]
pub fn needs_mouse_hook() -> bool {
    TRACKING_ENABLED.load(Ordering::Acquire) && TASKBAR_COUNT.load(Ordering::Acquire) > 0
}

#[inline]
pub fn active_taskbar_count() -> usize {
    if TRACKING_ENABLED.load(Ordering::Acquire) {
        TASKBAR_COUNT.load(Ordering::Acquire)
    } else {
        0
    }
}

/// Lock-free, zero-allocation hot-path hook filter invoked from `WH_MOUSE_LL`.
/// Cuts off immediately on the primary monitor (when primary taskbar isn't tracked) and posts
/// `WM_APP_HOVER_UPDATE` strictly on hover-state transitions or mouse button interaction changes.
#[inline]
pub fn on_mouse_hook_event(msg: u32, x: i32, y: i32) {
    if !TRACKING_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let count = TASKBAR_COUNT.load(Ordering::Acquire).min(MAX_TRACKED_TASKBARS);
    if count == 0 {
        return;
    }

    let is_move = msg == WM_MOUSEMOVE;
    let is_down = matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN);
    let is_up = matches!(msg, WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP);
    if !is_move && !is_down && !is_up {
        return;
    }

    let prev_idx = LAST_HOVER_INDEX.load(Ordering::Relaxed);

    // Lock-free seqlock snapshot so WH_MOUSE_LL never observes torn RECT coordinates across threads.
    let mut hovered_idx: i8 = -1;
    let mut snapshot_ok = false;
    for _ in 0..3 {
        let seq1 = RECT_SEQ.load(Ordering::Acquire);
        if (seq1 & 1) != 0 {
            continue;
        }
        let primary_skip = is_move
            && prev_idx < 0
            && !PRIMARY_TRACKED.load(Ordering::Relaxed)
            && PRIMARY_VALID.load(Ordering::Relaxed)
            && {
                let pl = PRIMARY_RECT[0].load(Ordering::Relaxed);
                let pt = PRIMARY_RECT[1].load(Ordering::Relaxed);
                let pr = PRIMARY_RECT[2].load(Ordering::Relaxed);
                let pb = PRIMARY_RECT[3].load(Ordering::Relaxed);
                x >= pl && x < pr && y >= pt && y < pb
            };

        let mut candidate: i8 = -1;
        if !primary_skip {
            let cur_count = TASKBAR_COUNT
                .load(Ordering::Relaxed)
                .min(MAX_TRACKED_TASKBARS);
            for (idx, rect) in TASKBAR_RECTS.iter().take(cur_count).enumerate() {
                let l = rect[0].load(Ordering::Relaxed);
                let t = rect[1].load(Ordering::Relaxed);
                let r = rect[2].load(Ordering::Relaxed);
                let b = rect[3].load(Ordering::Relaxed);
                if x >= l && x < r && y >= t && y < b {
                    candidate = idx as i8;
                    break;
                }
            }
        }

        fence(Ordering::Acquire);
        if RECT_SEQ.load(Ordering::Relaxed) == seq1 {
            if primary_skip {
                return;
            }
            hovered_idx = candidate;
            snapshot_ok = true;
            break;
        }
    }
    if !snapshot_ok {
        return;
    }

    let hover_changed = hovered_idx != prev_idx;
    let mut button_action = BUTTON_ACTION_NONE;

    if is_down && hovered_idx >= 0 {
        if !LAST_BUTTON_ENGAGED.swap(true, Ordering::Relaxed) {
            button_action = BUTTON_ACTION_DOWN;
        }
    } else if is_up && LAST_BUTTON_ENGAGED.swap(false, Ordering::Relaxed) {
        button_action = BUTTON_ACTION_UP;
    }

    if !hover_changed && button_action == BUTTON_ACTION_NONE {
        return;
    }

    LAST_HOVER_INDEX.store(hovered_idx, Ordering::Relaxed);
    let ctrl_raw = CONTROLLER_HWND.load(Ordering::Acquire);
    if ctrl_raw != 0 {
        // SAFETY: Posts a single edge-triggered notification to our dedicated controller window.
        unsafe {
            let _ = PostMessageW(
                HWND(ctrl_raw as *mut _),
                WM_APP_HOVER_UPDATE,
                WPARAM((hovered_idx as isize) as usize),
                LPARAM(button_action),
            );
        }
    }
}

pub struct SecondaryTaskbarController {
    ctrl_hwnd_raw: isize,
    handle: Option<JoinHandle<()>>,
}

impl SecondaryTaskbarController {
    pub fn start(
        idle_alpha: u8,
        leave_delay_ms: u32,
        monitor_mode: TaskbarMonitorMode,
        monitor_id: &str,
        daemon_hwnd: HWND,
    ) -> windows::core::Result<Self> {
        let next_cfg = RuntimeTaskbarConfig {
            idle_alpha: idle_alpha.clamp(1, 255),
            leave_delay_ms: leave_delay_ms.min(5000),
            monitor_mode,
            monitor_id: monitor_id.trim().to_string(),
        };
        if let Ok(mut slot) = desired_config_slot().lock() {
            *slot = next_cfg;
        }

        DAEMON_NOTIFY_HWND.store(daemon_hwnd.0 as isize, Ordering::Release);
        LAST_HOVER_INDEX.store(-1, Ordering::Release);
        LAST_BUTTON_ENGAGED.store(false, Ordering::Release);
        PRIMARY_TRACKED.store(false, Ordering::Release);
        ANY_TASKBAR_ENGAGED_OR_VISIBLE.store(false, Ordering::Release);
        WIN_EVENT_PENDING.store(false, Ordering::Release);
        SHELL_EVENT_PENDING.store(false, Ordering::Release);
        WATCH_PRIMARY_CLASS.store(
            monitor_mode != TaskbarMonitorMode::AllSecondary,
            Ordering::Release,
        );
        TRACKING_ENABLED.store(true, Ordering::Release);

        let (ready_tx, ready_rx) = mpsc::sync_channel::<isize>(1);
        let handle = thread::Builder::new()
            .name("easilith-taskbar".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                run_controller_thread(ready_tx);
            })
            .map_err(|_| {
                TRACKING_ENABLED.store(false, Ordering::Release);
                windows::core::Error::new(
                    windows::core::HRESULT(0x8000_4005u32 as i32),
                    "Failed to spawn secondary taskbar controller thread",
                )
            })?;

        let ctrl_hwnd_raw = ready_rx.recv().unwrap_or(0);
        if ctrl_hwnd_raw == 0 {
            TRACKING_ENABLED.store(false, Ordering::Release);
            let _ = handle.join();
            return Err(windows::core::Error::new(
                windows::core::HRESULT(0x8000_4005u32 as i32),
                "Failed to initialize secondary taskbar controller window",
            ));
        }

        Ok(Self {
            ctrl_hwnd_raw,
            handle: Some(handle),
        })
    }

    pub fn update_config(
        &self,
        idle_alpha: u8,
        leave_delay_ms: u32,
        monitor_mode: TaskbarMonitorMode,
        monitor_id: &str,
    ) {
        let next_cfg = RuntimeTaskbarConfig {
            idle_alpha: idle_alpha.clamp(1, 255),
            leave_delay_ms: leave_delay_ms.min(5000),
            monitor_mode,
            monitor_id: monitor_id.trim().to_string(),
        };
        let changed = if let Ok(mut slot) = desired_config_slot().lock() {
            if *slot != next_cfg {
                *slot = next_cfg;
                true
            } else {
                false
            }
        } else {
            false
        };

        if changed && self.ctrl_hwnd_raw != 0 {
            // SAFETY: Notifies controller window to apply updated alpha/delay/monitor filter.
            unsafe {
                let _ = PostMessageW(
                    HWND(self.ctrl_hwnd_raw as *mut _),
                    WM_APP_CONFIG_UPDATED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    /// Requests a one-shot topology re-scan (e.g. after Explorer finishes settling at Windows logon).
    pub fn request_refresh(&self) {
        if self.ctrl_hwnd_raw != 0 {
            // SAFETY: Posts an asynchronous refresh message to the live controller window.
            unsafe {
                let _ = PostMessageW(
                    HWND(self.ctrl_hwnd_raw as *mut _),
                    WM_APP_REFRESH_TOPOLOGY,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

impl Drop for SecondaryTaskbarController {
    fn drop(&mut self) {
        TRACKING_ENABLED.store(false, Ordering::SeqCst);
        TASKBAR_COUNT.store(0, Ordering::Release);
        PRIMARY_TRACKED.store(false, Ordering::Release);
        LAST_HOVER_INDEX.store(-1, Ordering::Release);
        LAST_BUTTON_ENGAGED.store(false, Ordering::Release);
        ANY_TASKBAR_ENGAGED_OR_VISIBLE.store(false, Ordering::Release);
        WIN_EVENT_PENDING.store(false, Ordering::Release);
        SHELL_EVENT_PENDING.store(false, Ordering::Release);
        WATCH_PRIMARY_CLASS.store(false, Ordering::Release);
        clear_tracked_hwnds();

        let hwnd_raw = CONTROLLER_HWND.swap(0, Ordering::AcqRel);
        if hwnd_raw != 0 {
            // SAFETY: Requests deterministic controller shutdown and alpha=255 restoration.
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut _),
                    WM_APP_SHUTDOWN,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        DAEMON_NOTIFY_HWND.store(0, Ordering::Release);
    }
}

struct TrackedTaskbar {
    hwnd: HWND,
    hmon: HMONITOR,
    is_primary: bool,
    rect: RECT,
    monitor_rect: RECT,
    work_rect: RECT,
    had_layered_originally: bool,
    current_alpha: u8,
    start_alpha: u8,
    target_alpha: u8,
    anim_start: Option<Instant>,
    hovered: bool,
    leave_timer_armed: bool,
    mouse_engaged: bool,
    holding_for_interaction: bool,
}

impl TrackedTaskbar {
    #[inline]
    fn is_animating(&self) -> bool {
        self.current_alpha != self.target_alpha
    }
}

struct ControllerState {
    hwnd: HWND,
    taskbar_created_msg: u32,
    cfg: RuntimeTaskbarConfig,
    taskbars: Vec<TrackedTaskbar>,
    /// Tracks every `(hwnd, had_layered_originally)` whose layered style/alpha was modified
    /// by Easilith so shutdown never touches unmanaged taskbars (e.g. primary in `AllSecondary`).
    modified_taskbars: Vec<(HWND, bool)>,
    fg_hook: HWINEVENTHOOK,
    popup_hook: HWINEVENTHOOK,
    shell_hook: HWINEVENTHOOK,
    desktop_hook: HWINEVENTHOOK,
    shell_hook_pid: u32,
    fade_timer_active: bool,
    interaction_watch_active: bool,
    pending_topology_verify: bool,
    verify_step: u8,
    restored_on_shutdown: bool,
}

impl ControllerState {
    fn new(hwnd: HWND, taskbar_created_msg: u32) -> Self {
        let cfg = desired_config_slot()
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        Self {
            hwnd,
            taskbar_created_msg,
            cfg,
            taskbars: Vec::with_capacity(4),
            modified_taskbars: Vec::with_capacity(4),
            fg_hook: HWINEVENTHOOK::default(),
            popup_hook: HWINEVENTHOOK::default(),
            shell_hook: HWINEVENTHOOK::default(),
            desktop_hook: HWINEVENTHOOK::default(),
            shell_hook_pid: 0,
            fade_timer_active: false,
            interaction_watch_active: false,
            pending_topology_verify: false,
            verify_step: 0,
            restored_on_shutdown: false,
        }
    }

    unsafe fn resolve_shell_pid(&self) -> u32 {
        for tb in &self.taskbars {
            if IsWindow(tb.hwnd).as_bool() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(tb.hwnd, Some(&mut pid));
                if pid != 0 {
                    return pid;
                }
            }
        }
        if let Ok(primary) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
            if !primary.0.is_null() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(primary, Some(&mut pid));
                if pid != 0 {
                    return pid;
                }
            }
        }
        0
    }

    unsafe fn sync_win_events(&mut self) {
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        if self.desktop_hook.is_invalid() {
            self.desktop_hook = SetWinEventHook(
                EVENT_SYSTEM_DESKTOPSWITCH_ID,
                EVENT_SYSTEM_DESKTOPSWITCH_ID,
                HMODULE::default(),
                Some(taskbar_desktop_win_event_proc),
                0,
                0,
                flags,
            );
        }

        let shell_pid = self.resolve_shell_pid();
        if shell_pid != self.shell_hook_pid {
            if !self.shell_hook.is_invalid() {
                let _ = UnhookWinEvent(self.shell_hook);
                self.shell_hook = HWINEVENTHOOK::default();
            }
            self.shell_hook_pid = shell_pid;
        }
        if shell_pid != 0 && self.shell_hook.is_invalid() {
            // Track DESTROY and SHOW only (skip HIDE to avoid stripping WS_EX_LAYERED / flashing
            // opaque during transient Explorer hide/show transitions).
            self.shell_hook = SetWinEventHook(
                EVENT_OBJECT_DESTROY_ID,
                EVENT_OBJECT_SHOW_ID,
                HMODULE::default(),
                Some(taskbar_shell_win_event_proc),
                shell_pid,
                0,
                flags,
            );
        }

        if self.taskbars.is_empty() {
            self.unhook_activity_win_events();
            return;
        }
        if self.fg_hook.is_invalid() {
            self.fg_hook = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                HMODULE::default(),
                Some(taskbar_win_event_proc),
                0,
                0,
                flags,
            );
        }
        if self.popup_hook.is_invalid() {
            self.popup_hook = SetWinEventHook(
                EVENT_SYSTEM_MENUPOPUPSTART_ID,
                EVENT_SYSTEM_CAPTUREEND_ID,
                HMODULE::default(),
                Some(taskbar_win_event_proc),
                0,
                0,
                flags,
            );
        }
    }

    unsafe fn unhook_activity_win_events(&mut self) {
        if !self.fg_hook.is_invalid() {
            let _ = UnhookWinEvent(self.fg_hook);
            self.fg_hook = HWINEVENTHOOK::default();
        }
        if !self.popup_hook.is_invalid() {
            let _ = UnhookWinEvent(self.popup_hook);
            self.popup_hook = HWINEVENTHOOK::default();
        }
    }

    unsafe fn unhook_all_win_events(&mut self) {
        self.unhook_activity_win_events();
        if !self.shell_hook.is_invalid() {
            let _ = UnhookWinEvent(self.shell_hook);
            self.shell_hook = HWINEVENTHOOK::default();
        }
        self.shell_hook_pid = 0;
        if !self.desktop_hook.is_invalid() {
            let _ = UnhookWinEvent(self.desktop_hook);
            self.desktop_hook = HWINEVENTHOOK::default();
        }
    }

    unsafe fn stop_all_timers(&mut self) {
        self.stop_all_timers_inner(false);
    }

    unsafe fn stop_all_timers_inner(&mut self, preserve_verify_timer: bool) {
        if self.fade_timer_active {
            let _ = KillTimer(self.hwnd, TIMER_FADE);
            self.fade_timer_active = false;
        }
        if self.interaction_watch_active {
            let _ = KillTimer(self.hwnd, TIMER_INTERACTION_WATCH);
            self.interaction_watch_active = false;
        }
        if !preserve_verify_timer {
            let _ = KillTimer(self.hwnd, TIMER_VERIFY_STYLES);
            self.pending_topology_verify = false;
            self.verify_step = 0;
        }
        for idx in 0..MAX_TRACKED_TASKBARS {
            let _ = KillTimer(self.hwnd, TIMER_LEAVE_BASE + idx);
        }
        for tb in &mut self.taskbars {
            tb.leave_timer_armed = false;
        }
    }

    unsafe fn schedule_verify_styles(&mut self, force_topology: bool) {
        if force_topology {
            self.pending_topology_verify = true;
        }
        self.verify_step = 0;
        let _ = SetTimer(
            self.hwnd,
            TIMER_VERIFY_STYLES,
            VERIFY_STYLES_DELAYS_MS[0],
            None,
        );
    }

    unsafe fn sync_timers_and_activity_flag(&mut self) {
        let any_animating = self.taskbars.iter().any(TrackedTaskbar::is_animating);
        if any_animating && !self.fade_timer_active {
            if SetTimer(self.hwnd, TIMER_FADE, FADE_TICK_MS, None) != 0 {
                self.fade_timer_active = true;
            }
        } else if !any_animating && self.fade_timer_active {
            let _ = KillTimer(self.hwnd, TIMER_FADE);
            self.fade_timer_active = false;
        }

        // Low-frequency watchdog strictly while a shell popup / thumbnail preview / drag holds
        // a taskbar visible (Windows 11 TaskListThumbnailWnd / XAML popups can close without
        // firing FOREGROUND or MENUPOPUPEND). Killed immediately once idle (0.0% idle CPU).
        let any_holding = self.taskbars.iter().any(|tb| tb.holding_for_interaction);
        if any_holding && !self.interaction_watch_active {
            if SetTimer(self.hwnd, TIMER_INTERACTION_WATCH, INTERACTION_WATCH_MS, None) != 0 {
                self.interaction_watch_active = true;
            }
        } else if !any_holding && self.interaction_watch_active {
            let _ = KillTimer(self.hwnd, TIMER_INTERACTION_WATCH);
            self.interaction_watch_active = false;
        }

        let idle_alpha = self.cfg.idle_alpha;
        let any_engaged = self.taskbars.iter().any(|tb| {
            tb.hovered
                || tb.holding_for_interaction
                || tb.mouse_engaged
                || tb.leave_timer_armed
                || tb.current_alpha != idle_alpha
                || tb.target_alpha != idle_alpha
        });
        ANY_TASKBAR_ENGAGED_OR_VISIBLE.store(any_engaged, Ordering::Release);
    }

    unsafe fn refresh_topology(&mut self, notify_daemon_if_changed: bool) {
        let discovered =
            discover_matching_taskbars(self.cfg.monitor_mode, &self.cfg.monitor_id);
        self.refresh_topology_with_discovered(notify_daemon_if_changed, false, discovered);
    }

    fn matches_current_taskbars(
        &self,
        discovered: &[(HWND, HMONITOR, bool, RECT, RECT, RECT)],
    ) -> bool {
        self.taskbars.len() == discovered.len()
            && self.taskbars.iter().all(|tb| {
                discovered.iter().any(|&(hwnd, hmon, is_primary, _, _, _)| {
                    tb.hwnd == hwnd && tb.hmon == hmon && tb.is_primary == is_primary
                })
            })
    }

    unsafe fn refresh_topology_with_discovered(
        &mut self,
        notify_daemon_if_changed: bool,
        preserve_verify_timer: bool,
        discovered: Vec<(HWND, HMONITOR, bool, RECT, RECT, RECT)>,
    ) {
        WATCH_PRIMARY_CLASS.store(
            self.cfg.monitor_mode != TaskbarMonitorMode::AllSecondary,
            Ordering::Release,
        );
        let prev_count = self.taskbars.len();
        self.stop_all_timers_inner(preserve_verify_timer);
        update_primary_monitor_atomic_rect();

        let mut next_list: Vec<TrackedTaskbar> = Vec::with_capacity(discovered.len());
        let cursor_pt = current_cursor_point();
        let mut initial_hover_idx: i8 = -1;

        for (hwnd, hmon, is_primary, rect, monitor_rect, work_rect) in discovered {
            let existing = self.taskbars.iter().find(|t| t.hwnd == hwnd);
            let had_layered_originally = existing
                .map(|t| t.had_layered_originally)
                .unwrap_or_else(|| window_has_layered_style(hwnd));

            let is_hovered = cursor_pt
                .map(|pt| pt_in_rect(rect, pt.x, pt.y))
                .unwrap_or(false);
            if is_hovered && initial_hover_idx < 0 && next_list.len() < MAX_TRACKED_TASKBARS {
                initial_hover_idx = next_list.len() as i8;
            }

            let mouse_engaged = existing
                .map(|t| t.mouse_engaged && is_any_mouse_button_down())
                .unwrap_or(false);
            let (interacting, _reason) =
                check_taskbar_interaction_active(hmon, is_primary, mouse_engaged, cursor_pt, false);
            let fullscreen = if is_hovered && !interacting {
                is_monitor_fullscreen(hmon, monitor_rect, work_rect)
            } else {
                false
            };

            let desired_alpha = if (is_hovered && !fullscreen) || interacting {
                255
            } else {
                self.cfg.idle_alpha
            };

            let current_alpha = existing.map(|t| t.current_alpha).unwrap_or(desired_alpha);
            ensure_layered_alpha(hwnd, current_alpha);
            if !self.modified_taskbars.iter().any(|(h, _)| *h == hwnd) {
                self.modified_taskbars.push((hwnd, had_layered_originally));
            }

            next_list.push(TrackedTaskbar {
                hwnd,
                hmon,
                is_primary,
                rect,
                monitor_rect,
                work_rect,
                had_layered_originally,
                current_alpha,
                start_alpha: current_alpha,
                target_alpha: desired_alpha,
                anim_start: if current_alpha != desired_alpha {
                    Some(Instant::now())
                } else {
                    None
                },
                hovered: is_hovered,
                leave_timer_armed: false,
                mouse_engaged,
                holding_for_interaction: interacting,
            });
        }

        // Restore any taskbars that disappeared or were excluded by updated monitor selection.
        for old in &self.taskbars {
            if !next_list.iter().any(|n| n.hwnd == old.hwnd) {
                if IsWindow(old.hwnd).as_bool() {
                    restore_single_taskbar(old.hwnd, old.had_layered_originally);
                }
                self.modified_taskbars.retain(|(h, _)| *h != old.hwnd);
            }
        }

        let any_primary = next_list.iter().any(|tb| tb.is_primary);
        PRIMARY_TRACKED.store(any_primary, Ordering::Release);

        self.taskbars = next_list;
        publish_taskbar_rects(&self.taskbars);
        LAST_HOVER_INDEX.store(initial_hover_idx, Ordering::Release);
        self.sync_win_events();
        self.sync_timers_and_activity_flag();

        let now_count = self.taskbars.len();
        if crate::diag_log::is_file_logging_enabled() {
            crate::diag_log::log_info(
                "taskbar",
                format!(
                    "refresh count={} mode={:?} idle={} delay={}ms hover_idx={}",
                    now_count,
                    self.cfg.monitor_mode,
                    self.cfg.idle_alpha,
                    self.cfg.leave_delay_ms,
                    initial_hover_idx
                ),
            );
        }
        if notify_daemon_if_changed && prev_count != now_count {
            let daemon_raw = DAEMON_NOTIFY_HWND.load(Ordering::Acquire);
            if daemon_raw != 0 {
                let _ = PostMessageW(
                    HWND(daemon_raw as *mut _),
                    WM_APP_SECONDARY_TASKBAR_TOPOLOGY,
                    WPARAM(now_count),
                    LPARAM(0),
                );
            }
        }
    }

    unsafe fn handle_topology_event(&mut self) {
        if crate::diag_log::is_file_logging_enabled() {
            crate::diag_log::log_info("taskbar", "topology_event");
        }
        crate::monitors::invalidate_hw_id_cache();
        let discovered =
            discover_matching_taskbars(self.cfg.monitor_mode, &self.cfg.monitor_id);
        let any_dead = self
            .taskbars
            .iter()
            .any(|tb| !IsWindow(tb.hwnd).as_bool());
        if !self.taskbars.is_empty() && !any_dead && self.matches_current_taskbars(&discovered) {
            if self.reverify_existing_styles_in_place() {
                self.sync_win_events();
                self.schedule_verify_styles(true);
                return;
            }
        }
        self.refresh_topology_with_discovered(true, false, discovered);
        self.schedule_verify_styles(true);
    }

    unsafe fn handle_style_change_event(&mut self) {
        if self.taskbars.is_empty()
            || self
                .taskbars
                .iter()
                .any(|tb| !IsWindow(tb.hwnd).as_bool())
        {
            self.handle_topology_event();
            return;
        }
        if !self.reverify_existing_styles_in_place() {
            self.handle_topology_event();
            return;
        }
        self.schedule_verify_styles(false);
    }

    unsafe fn reverify_existing_styles_in_place(&mut self) -> bool {
        update_primary_monitor_atomic_rect();
        let mut rects_dirty = false;
        let mut all_valid = true;
        for tb in &mut self.taskbars {
            if !IsWindow(tb.hwnd).as_bool() {
                all_valid = false;
                continue;
            }
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(tb.hmon, &mut mi).as_bool() {
                tb.monitor_rect = mi.rcMonitor;
                tb.work_rect = mi.rcWork;
            }
            let mut fresh_rect = tb.rect;
            if GetWindowRect(tb.hwnd, &mut fresh_rect).is_ok() && fresh_rect != tb.rect {
                tb.rect = fresh_rect;
                rects_dirty = true;
            }
            ensure_layered_alpha(tb.hwnd, tb.current_alpha);
        }
        if rects_dirty {
            publish_taskbar_rects(&self.taskbars);
        }
        all_valid
    }

    unsafe fn handle_verify_styles_timer(&mut self) {
        let _ = KillTimer(self.hwnd, TIMER_VERIFY_STYLES);
        let any_dead = self
            .taskbars
            .iter()
            .any(|tb| !IsWindow(tb.hwnd).as_bool());
        if self.pending_topology_verify || self.taskbars.is_empty() || any_dead {
            let discovered =
                discover_matching_taskbars(self.cfg.monitor_mode, &self.cfg.monitor_id);
            if !self.taskbars.is_empty() && !any_dead && self.matches_current_taskbars(&discovered) {
                if !self.reverify_existing_styles_in_place() {
                    self.handle_topology_event();
                    return;
                }
                self.sync_win_events();
            } else {
                self.refresh_topology_with_discovered(true, true, discovered);
            }
        } else if !self.reverify_existing_styles_in_place() {
            self.handle_topology_event();
            return;
        }

        let next_step = self.verify_step.saturating_add(1) as usize;
        if let Some(&delay_ms) = VERIFY_STYLES_DELAYS_MS.get(next_step) {
            self.verify_step = next_step as u8;
            let _ = SetTimer(self.hwnd, TIMER_VERIFY_STYLES, delay_ms, None);
        } else {
            self.verify_step = 0;
            self.pending_topology_verify = false;
        }
    }

    unsafe fn handle_hover_update(&mut self, hovered_idx: isize, button_action: isize) {
        let cursor_pt = current_cursor_point();
        let any_mouse_down = is_any_mouse_button_down();
        let mut rects_dirty = false;
        let mut any_dead = false;

        for (idx, tb) in self.taskbars.iter_mut().enumerate() {
            if !IsWindow(tb.hwnd).as_bool() {
                any_dead = true;
                continue;
            }
            let mut fresh_rect = tb.rect;
            if GetWindowRect(tb.hwnd, &mut fresh_rect).is_ok() && fresh_rect != tb.rect {
                tb.rect = fresh_rect;
                rects_dirty = true;
            }

            // WH_MOUSE_LL runs before Windows updates GetCursorPos(), so GetCursorPos() can lag
            // by 1 event across taskbar edges (leaving tb.hovered=true while LAST_HOVER_INDEX=-1).
            // Trust the hook snapshot for edge transitions; handle_leave_timer re-validates with
            // up-to-date GetCursorPos() (also filtering unclamped bottom-edge overshoot like y=1080).
            let inside_now = hovered_idx == idx as isize;
            let cursor_inside = cursor_pt
                .map(|pt| pt_in_rect(tb.rect, pt.x, pt.y))
                .unwrap_or(false);

            match button_action {
                BUTTON_ACTION_DOWN => {
                    if inside_now || cursor_inside {
                        tb.mouse_engaged = true;
                    }
                }
                BUTTON_ACTION_UP => {
                    tb.mouse_engaged = false;
                }
                _ => {
                    if !any_mouse_down {
                        tb.mouse_engaged = false;
                    }
                }
            }

            tb.hovered = inside_now;
            let reason = Self::evaluate_taskbar_state(
                self.hwnd,
                idx,
                tb,
                self.cfg.idle_alpha,
                self.cfg.leave_delay_ms,
                false,
                cursor_pt,
            );
            if crate::diag_log::is_file_logging_enabled() {
                crate::diag_log::log_info(
                    "taskbar",
                    format!(
                        "hover idx={} h_idx={} btn={} cur={:?} rect=({},{},{},{}) inside={} engaged={} hold={} alpha={}->{} leave={} reason={}",
                        idx,
                        hovered_idx,
                        button_action,
                        cursor_pt.map(|p| (p.x, p.y)),
                        tb.rect.left,
                        tb.rect.top,
                        tb.rect.right,
                        tb.rect.bottom,
                        inside_now,
                        tb.mouse_engaged,
                        tb.holding_for_interaction,
                        tb.current_alpha,
                        tb.target_alpha,
                        tb.leave_timer_armed,
                        reason.as_deref().unwrap_or("-")
                    ),
                );
            }
        }

        if any_dead {
            self.handle_topology_event();
            return;
        }
        if rects_dirty {
            publish_taskbar_rects(&self.taskbars);
        }
        self.sync_timers_and_activity_flag();
    }

    unsafe fn handle_win_event(&mut self, source: &'static str) {
        WIN_EVENT_PENDING.store(false, Ordering::Release);
        let log_on = crate::diag_log::is_file_logging_enabled();
        let cursor_pt = current_cursor_point();
        let any_mouse_down = is_any_mouse_button_down();
        let mut live_hover_idx: i8 = -1;
        let mut any_dead = false;

        for (idx, tb) in self.taskbars.iter_mut().enumerate() {
            if !IsWindow(tb.hwnd).as_bool() {
                any_dead = true;
                continue;
            }
            let prev = (
                tb.hovered,
                tb.mouse_engaged,
                tb.holding_for_interaction,
                tb.leave_timer_armed,
                tb.current_alpha,
                tb.target_alpha,
            );
            if !any_mouse_down {
                tb.mouse_engaged = false;
            }
            let inside_now = cursor_pt
                .map(|pt| pt_in_rect(tb.rect, pt.x, pt.y))
                .unwrap_or(false);
            if inside_now && live_hover_idx < 0 && idx < MAX_TRACKED_TASKBARS {
                live_hover_idx = idx as i8;
            }
            tb.hovered = inside_now;
            let reason = Self::evaluate_taskbar_state(
                self.hwnd,
                idx,
                tb,
                self.cfg.idle_alpha,
                self.cfg.leave_delay_ms,
                false,
                cursor_pt,
            );
            if log_on {
                let now = (
                    tb.hovered,
                    tb.mouse_engaged,
                    tb.holding_for_interaction,
                    tb.leave_timer_armed,
                    tb.current_alpha,
                    tb.target_alpha,
                );
                if now != prev || (source == "win_event" && (tb.holding_for_interaction || tb.current_alpha != self.cfg.idle_alpha)) {
                    let fg = GetForegroundWindow().0 as isize;
                    crate::diag_log::log_info(
                        "taskbar",
                        format!(
                            "{} idx={} cur={:?} inside={} engaged={} hold={} alpha={}->{} leave={} fg=0x{:x} reason={}",
                            source,
                            idx,
                            cursor_pt.map(|p| (p.x, p.y)),
                            inside_now,
                            tb.mouse_engaged,
                            tb.holding_for_interaction,
                            tb.current_alpha,
                            tb.target_alpha,
                            tb.leave_timer_armed,
                            fg,
                            reason.as_deref().unwrap_or("-")
                        ),
                    );
                }
            }
        }

        if any_dead {
            self.handle_topology_event();
            return;
        }
        LAST_HOVER_INDEX.store(live_hover_idx, Ordering::Relaxed);
        self.sync_timers_and_activity_flag();
    }

    unsafe fn evaluate_taskbar_state(
        ctrl_hwnd: HWND,
        idx: usize,
        tb: &mut TrackedTaskbar,
        idle_alpha: u8,
        leave_delay_ms: u32,
        immediate_idle_update: bool,
        cursor_pt: Option<POINT>,
    ) -> Option<String> {
        let log_reason = crate::diag_log::is_file_logging_enabled();
        let (interacting, reason) = check_taskbar_interaction_active(
            tb.hmon,
            tb.is_primary,
            tb.mouse_engaged,
            cursor_pt,
            log_reason,
        );
        tb.holding_for_interaction = interacting;

        if interacting {
            if tb.leave_timer_armed {
                let _ = KillTimer(ctrl_hwnd, TIMER_LEAVE_BASE + idx);
                tb.leave_timer_armed = false;
            }
            Self::begin_fade_to(tb, 255);
            return reason;
        }

        if tb.hovered {
            if is_monitor_fullscreen(tb.hmon, tb.monitor_rect, tb.work_rect) {
                if tb.leave_timer_armed {
                    let _ = KillTimer(ctrl_hwnd, TIMER_LEAVE_BASE + idx);
                    tb.leave_timer_armed = false;
                }
                Self::begin_fade_to(tb, idle_alpha);
            } else {
                if tb.leave_timer_armed {
                    let _ = KillTimer(ctrl_hwnd, TIMER_LEAVE_BASE + idx);
                    tb.leave_timer_armed = false;
                }
                Self::begin_fade_to(tb, 255);
            }
            return None;
        }

        if tb.target_alpha != idle_alpha || tb.current_alpha != idle_alpha {
            let cursor_still_inside = cursor_pt
                .map(|pt| pt_in_rect(tb.rect, pt.x, pt.y))
                .unwrap_or(false);
            let deferred_delay_ms = if leave_delay_ms > 0 {
                Some(leave_delay_ms)
            } else if cursor_still_inside {
                // One-shot guard against bottom-edge WH_MOUSE_LL overshoot when leave_delay_ms == 0.
                Some(20)
            } else {
                None
            };
            if immediate_idle_update
                || deferred_delay_ms.is_none()
                || is_monitor_fullscreen(tb.hmon, tb.monitor_rect, tb.work_rect)
            {
                if tb.leave_timer_armed {
                    let _ = KillTimer(ctrl_hwnd, TIMER_LEAVE_BASE + idx);
                    tb.leave_timer_armed = false;
                }
                Self::begin_fade_to(tb, idle_alpha);
            } else if !tb.leave_timer_armed && idx < MAX_TRACKED_TASKBARS {
                let delay = deferred_delay_ms.unwrap_or(20);
                if SetTimer(ctrl_hwnd, TIMER_LEAVE_BASE + idx, delay, None) != 0 {
                    tb.leave_timer_armed = true;
                } else {
                    crate::diag_log::log_warn(
                        "taskbar",
                        format!("SetTimer leave failed idx={} delay={}ms", idx, delay),
                    );
                    Self::begin_fade_to(tb, idle_alpha);
                }
            }
        } else {
            // Repair WS_EX_LAYERED / LWA_ALPHA immediately if Explorer stripped or reset it while idle.
            ensure_layered_alpha(tb.hwnd, tb.current_alpha);
        }
        None
    }

    unsafe fn begin_fade_to(tb: &mut TrackedTaskbar, target: u8) {
        ensure_layered_alpha(tb.hwnd, tb.current_alpha);
        if tb.target_alpha == target && (tb.current_alpha == target || tb.anim_start.is_some()) {
            return;
        }
        tb.target_alpha = target;
        if tb.current_alpha == target {
            tb.anim_start = None;
        } else {
            tb.start_alpha = tb.current_alpha;
            tb.anim_start = Some(Instant::now());
        }
    }

    unsafe fn handle_leave_timer(&mut self, idx: usize) {
        let _ = KillTimer(self.hwnd, TIMER_LEAVE_BASE + idx);
        let Some(tb_hwnd) = self.taskbars.get(idx).map(|t| t.hwnd) else {
            return;
        };
        if !IsWindow(tb_hwnd).as_bool() {
            self.handle_topology_event();
            return;
        }
        let Some(tb) = self.taskbars.get_mut(idx) else {
            return;
        };
        tb.leave_timer_armed = false;

        let mut fresh_rect = tb.rect;
        let rect_changed =
            GetWindowRect(tb.hwnd, &mut fresh_rect).is_ok() && fresh_rect != tb.rect;
        if rect_changed {
            tb.rect = fresh_rect;
        }
        let cursor_pt = current_cursor_point();
        let inside_now = cursor_pt
            .map(|pt| pt_in_rect(tb.rect, pt.x, pt.y))
            .unwrap_or(false);
        tb.hovered = inside_now;
        if idx < MAX_TRACKED_TASKBARS {
            if inside_now {
                let _ = LAST_HOVER_INDEX.compare_exchange(
                    -1,
                    idx as i8,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                );
            } else {
                let _ = LAST_HOVER_INDEX.compare_exchange(
                    idx as i8,
                    -1,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                );
            }
        }

        if !is_any_mouse_button_down() {
            tb.mouse_engaged = false;
        }

        let log_reason = crate::diag_log::is_file_logging_enabled();
        let (interacting, reason) = check_taskbar_interaction_active(
            tb.hmon,
            tb.is_primary,
            tb.mouse_engaged,
            cursor_pt,
            log_reason,
        );
        if interacting {
            tb.holding_for_interaction = true;
            Self::begin_fade_to(tb, 255);
        } else if inside_now && !is_monitor_fullscreen(tb.hmon, tb.monitor_rect, tb.work_rect) {
            Self::begin_fade_to(tb, 255);
        } else {
            tb.holding_for_interaction = false;
            Self::begin_fade_to(tb, self.cfg.idle_alpha);
        }
        if log_reason {
            crate::diag_log::log_info(
                "taskbar",
                format!(
                    "leave_timer idx={} cur={:?} inside={} rect_chg={} hold={} alpha={}->{} reason={}",
                    idx,
                    cursor_pt.map(|p| (p.x, p.y)),
                    inside_now,
                    rect_changed,
                    tb.holding_for_interaction,
                    tb.current_alpha,
                    tb.target_alpha,
                    reason.as_deref().unwrap_or("-")
                ),
            );
        }
        if rect_changed {
            publish_taskbar_rects(&self.taskbars);
        }
        self.sync_timers_and_activity_flag();
    }

    unsafe fn step_fade_animation(&mut self) {
        let now = Instant::now();
        let mut any_still_animating = false;
        let mut any_dead = false;

        for tb in &mut self.taskbars {
            if tb.current_alpha == tb.target_alpha {
                tb.anim_start = None;
                continue;
            }
            if !IsWindow(tb.hwnd).as_bool() {
                tb.current_alpha = tb.target_alpha;
                tb.anim_start = None;
                any_dead = true;
                continue;
            }

            let started = tb.anim_start.get_or_insert(now);
            let elapsed_ms = now.duration_since(*started).as_secs_f32() * 1000.0;
            let t = (elapsed_ms / FADE_DURATION_MS).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t);

            let next_alpha = if t >= 1.0 {
                tb.anim_start = None;
                tb.target_alpha
            } else {
                let delta = tb.target_alpha as f32 - tb.start_alpha as f32;
                let v = (tb.start_alpha as f32 + delta * eased).round() as i32;
                v.clamp(1, 255) as u8
            };

            if next_alpha != tb.current_alpha {
                tb.current_alpha = next_alpha;
                ensure_layered_alpha(tb.hwnd, next_alpha);
            }

            if tb.current_alpha != tb.target_alpha {
                any_still_animating = true;
            }
        }

        if any_dead {
            self.handle_topology_event();
            return;
        }
        if !any_still_animating && self.fade_timer_active {
            let _ = KillTimer(self.hwnd, TIMER_FADE);
            self.fade_timer_active = false;
        }
        self.sync_timers_and_activity_flag();
    }

    unsafe fn apply_new_config(&mut self) {
        let next_cfg = desired_config_slot()
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| self.cfg.clone());

        let monitor_changed = next_cfg.monitor_mode != self.cfg.monitor_mode
            || !next_cfg
                .monitor_id
                .eq_ignore_ascii_case(&self.cfg.monitor_id);
        let alpha_changed = next_cfg.idle_alpha != self.cfg.idle_alpha;
        let delay_changed = next_cfg.leave_delay_ms != self.cfg.leave_delay_ms;

        self.cfg = next_cfg;

        if monitor_changed {
            self.refresh_topology(true);
            return;
        }

        if alpha_changed || delay_changed {
            let cursor_pt = current_cursor_point();
            let mut any_dead = false;
            for (idx, tb) in self.taskbars.iter_mut().enumerate() {
                if !IsWindow(tb.hwnd).as_bool() {
                    any_dead = true;
                    continue;
                }
                if delay_changed && tb.leave_timer_armed && idx < MAX_TRACKED_TASKBARS {
                    if self.cfg.leave_delay_ms == 0 {
                        let _ = KillTimer(self.hwnd, TIMER_LEAVE_BASE + idx);
                        tb.leave_timer_armed = false;
                    } else {
                        let _ = SetTimer(
                            self.hwnd,
                            TIMER_LEAVE_BASE + idx,
                            self.cfg.leave_delay_ms,
                            None,
                        );
                    }
                }
                let _ = Self::evaluate_taskbar_state(
                    self.hwnd,
                    idx,
                    tb,
                    self.cfg.idle_alpha,
                    self.cfg.leave_delay_ms,
                    alpha_changed && !tb.leave_timer_armed,
                    cursor_pt,
                );
            }
            if any_dead {
                self.handle_topology_event();
                return;
            }
            self.sync_timers_and_activity_flag();
        }
    }

    unsafe fn restore_all_and_cleanup(&mut self) {
        if self.restored_on_shutdown {
            return;
        }
        self.restored_on_shutdown = true;
        self.stop_all_timers();
        self.unhook_all_win_events();

        for tb in &self.taskbars {
            if IsWindow(tb.hwnd).as_bool() {
                restore_single_taskbar(tb.hwnd, tb.had_layered_originally);
            }
        }
        // Restore any previously modified taskbar that is no longer in `self.taskbars`,
        // without touching unmanaged taskbars (such as the primary taskbar in `AllSecondary`).
        for &(hwnd, had_layered_originally) in &self.modified_taskbars {
            if !self.taskbars.iter().any(|t| t.hwnd == hwnd) && IsWindow(hwnd).as_bool() {
                restore_single_taskbar(hwnd, had_layered_originally);
            }
        }
        self.modified_taskbars.clear();
        self.taskbars.clear();
        TASKBAR_COUNT.store(0, Ordering::Release);
        clear_tracked_hwnds();
        PRIMARY_TRACKED.store(false, Ordering::Release);
        LAST_HOVER_INDEX.store(-1, Ordering::Release);
        ANY_TASKBAR_ENGAGED_OR_VISIBLE.store(false, Ordering::Release);
        WIN_EVENT_PENDING.store(false, Ordering::Release);
        SHELL_EVENT_PENDING.store(false, Ordering::Release);
        WATCH_PRIMARY_CLASS.store(false, Ordering::Release);
    }
}

fn run_controller_thread(ready_tx: mpsc::SyncSender<isize>) {
    // SAFETY: Creates a hidden top-level WS_POPUP window (never HWND_MESSAGE) so it receives
    // WM_DISPLAYCHANGE, TaskbarCreated, WM_SETTINGCHANGE, WM_THEMECHANGED, and WM_ENDSESSION.
    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            let _ = ready_tx.send(0);
            return;
        };
        let hinstance = HINSTANCE(hmod.0);
        let class_name = w!("EasilithSecondaryTaskbarCtrl");

        if !CTRL_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(controller_wnd_proc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarCreated"));

        let hwnd = match CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("EasilithSecondaryTaskbarCtrl"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinstance,
            None,
        ) {
            Ok(h) => h,
            Err(_) => {
                let _ = ready_tx.send(0);
                return;
            }
        };

        let mut state = ControllerState::new(hwnd, taskbar_created_msg);
        state.refresh_topology(false);
        state.schedule_verify_styles(true);

        let state_ptr = Box::into_raw(Box::new(RefCell::new(state)));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        CONTROLLER_HWND.store(hwnd.0 as isize, Ordering::Release);

        let _ = ready_tx.send(hwnd.0 as isize);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        CONTROLLER_HWND.store(0, Ordering::Release);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<ControllerState>;
        if !ptr.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let boxed = Box::from_raw(ptr);
            boxed.borrow_mut().restore_all_and_cleanup();
        }
        if IsWindow(hwnd).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
    }
}

unsafe extern "system" fn controller_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<ControllerState>;

    if !state_ptr.is_null() {
        if msg == WM_DESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let boxed = Box::from_raw(state_ptr);
            if let Ok(mut st) = boxed.try_borrow_mut() {
                st.restore_all_and_cleanup();
            }
            drop(boxed);
            PostQuitMessage(0);
            return LRESULT(0);
        }
        if msg == WM_APP_SHUTDOWN {
            {
                let state_cell = &*state_ptr;
                if let Ok(mut st) = state_cell.try_borrow_mut() {
                    st.restore_all_and_cleanup();
                }
            }
            // Drop both RefMut and &RefCell before DestroyWindow synchronously dispatches WM_DESTROY.
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        let state_cell = &*state_ptr;
        let taskbar_created = state_cell
            .try_borrow()
            .map(|s| s.taskbar_created_msg)
            .unwrap_or(0);
        if taskbar_created != 0 && msg == taskbar_created {
            if let Ok(mut st) = state_cell.try_borrow_mut() {
                st.handle_topology_event();
            }
            return LRESULT(0);
        }

        match msg {
            WM_APP_HOVER_UPDATE => {
                if let Ok(mut st) = state_cell.try_borrow_mut() {
                    st.handle_hover_update(wparam.0 as isize, lparam.0);
                }
                return LRESULT(0);
            }
            WM_APP_CONFIG_UPDATED => {
                if let Ok(mut st) = state_cell.try_borrow_mut() {
                    st.apply_new_config();
                }
                return LRESULT(0);
            }
            WM_APP_WIN_EVENT => {
                WIN_EVENT_PENDING.store(false, Ordering::Release);
                if let Ok(mut st) = state_cell.try_borrow_mut() {
                    st.handle_win_event("win_event");
                }
                return LRESULT(0);
            }
            WM_APP_REFRESH_TOPOLOGY => {
                if let Ok(mut st) = state_cell.try_borrow_mut() {
                    st.handle_topology_event();
                }
                return LRESULT(0);
            }
            WM_APP_SHELL_TASKBAR_EVENT => {
                SHELL_EVENT_PENDING.store(false, Ordering::Release);
                if let Ok(mut st) = state_cell.try_borrow_mut() {
                    st.handle_topology_event();
                }
                return LRESULT(0);
            }
            WM_DISPLAYCHANGE => {
                if let Ok(mut st) = state_cell.try_borrow_mut() {
                    st.handle_topology_event();
                }
                return LRESULT(0);
            }
            WM_POWERBROADCAST_MSG => {
                if wparam.0 == PBT_APMRESUMECRITICAL_PARAM
                    || wparam.0 == PBT_APMRESUMESUSPEND_PARAM
                    || wparam.0 == PBT_APMRESUMEAUTOMATIC_PARAM
                {
                    if let Ok(mut st) = state_cell.try_borrow_mut() {
                        st.handle_topology_event();
                    }
                }
            }
            WM_SETTINGCHANGE_MSG
            | WM_THEMECHANGED_MSG
            | WM_DWMCOMPOSITIONCHANGED_MSG
            | WM_DWMCOLORIZATIONCOLORIZATIONCHANGE_MSG => {
                if let Ok(mut st) = state_cell.try_borrow_mut() {
                    st.handle_style_change_event();
                }
                return LRESULT(0);
            }
            WM_TIMER => {
                let timer_id = wparam.0;
                if timer_id == TIMER_FADE {
                    if let Ok(mut st) = state_cell.try_borrow_mut() {
                        st.step_fade_animation();
                    }
                    return LRESULT(0);
                }
                if timer_id == TIMER_VERIFY_STYLES {
                    if let Ok(mut st) = state_cell.try_borrow_mut() {
                        st.handle_verify_styles_timer();
                    }
                    return LRESULT(0);
                }
                if timer_id == TIMER_INTERACTION_WATCH {
                    if let Ok(mut st) = state_cell.try_borrow_mut() {
                        st.handle_win_event("watch_timer");
                    }
                    return LRESULT(0);
                }
                if timer_id >= TIMER_LEAVE_BASE
                    && timer_id < TIMER_LEAVE_BASE + MAX_TRACKED_TASKBARS
                {
                    if let Ok(mut st) = state_cell.try_borrow_mut() {
                        st.handle_leave_timer(timer_id - TIMER_LEAVE_BASE);
                    }
                    return LRESULT(0);
                }
            }
            WM_QUERYENDSESSION_MSG => {
                return LRESULT(1);
            }
            WM_ENDSESSION_MSG => {
                if wparam.0 != 0 {
                    if let Ok(mut st) = state_cell.try_borrow_mut() {
                        st.restore_all_and_cleanup();
                    }
                }
                return LRESULT(0);
            }
            _ => {}
        }
    } else if msg == WM_CREATE {
        return LRESULT(0);
    } else if msg == WM_QUERYENDSESSION_MSG {
        return LRESULT(1);
    } else if msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn taskbar_win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    let any_engaged = ANY_TASKBAR_ENGAGED_OR_VISIBLE.load(Ordering::Acquire);

    if (event == EVENT_SYSTEM_CAPTURESTART_ID || event == EVENT_SYSTEM_CAPTUREEND_ID)
        && !any_engaged
    {
        return;
    }

    if !any_engaged && !PRIMARY_TRACKED.load(Ordering::Acquire) && !hwnd.0.is_null() {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        if !hmon.is_invalid() {
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut mi).as_bool()
                && (mi.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0
            {
                return;
            }
        }
    }

    if WIN_EVENT_PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    let ctrl_raw = CONTROLLER_HWND.load(Ordering::Acquire);
    if ctrl_raw != 0 {
        if PostMessageW(
            HWND(ctrl_raw as *mut _),
            WM_APP_WIN_EVENT,
            WPARAM(0),
            LPARAM(0),
        )
        .is_err()
        {
            WIN_EVENT_PENDING.store(false, Ordering::Release);
        }
    } else {
        WIN_EVENT_PENDING.store(false, Ordering::Release);
    }
}

unsafe extern "system" fn taskbar_shell_win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if id_object != OBJID_WINDOW_ID || id_child != CHILDID_SELF_ID || hwnd.0.is_null() {
        return;
    }

    let hwnd_raw = hwnd.0 as isize;
    let relevant = if event == EVENT_OBJECT_SHOW_ID {
        let mut class_buf = [0u16; 32];
        let len = GetClassNameW(hwnd, &mut class_buf) as usize;
        if len == 0 {
            false
        } else {
            let cls = &class_buf[..len];
            utf16_eq_ascii(cls, "Shell_SecondaryTrayWnd")
                || (WATCH_PRIMARY_CLASS.load(Ordering::Relaxed)
                    && utf16_eq_ascii(cls, "Shell_TrayWnd"))
        }
    } else {
        is_tracked_hwnd(hwnd_raw)
    };
    if !relevant {
        return;
    }

    post_shell_taskbar_event();
}

unsafe extern "system" fn taskbar_desktop_win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    post_shell_taskbar_event();
}

#[inline]
unsafe fn post_shell_taskbar_event() {
    if SHELL_EVENT_PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    let ctrl_raw = CONTROLLER_HWND.load(Ordering::Acquire);
    if ctrl_raw != 0 {
        if PostMessageW(
            HWND(ctrl_raw as *mut _),
            WM_APP_SHELL_TASKBAR_EVENT,
            WPARAM(0),
            LPARAM(0),
        )
        .is_err()
        {
            SHELL_EVENT_PENDING.store(false, Ordering::Release);
        }
    } else {
        SHELL_EVENT_PENDING.store(false, Ordering::Release);
    }
}

#[inline]
fn is_tracked_hwnd(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    TRACKED_HWNDS
        .iter()
        .any(|slot| slot.load(Ordering::Relaxed) == hwnd_raw)
}

#[inline]
fn clear_tracked_hwnds() {
    for slot in &TRACKED_HWNDS {
        slot.store(0, Ordering::Relaxed);
    }
}

// ============================================================================
// Win32 Helpers: Discovery, Layered Styles, Fullscreen & Interaction Checks
// ============================================================================

#[inline]
fn pt_in_rect(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn current_cursor_point() -> Option<POINT> {
    let mut pt = POINT::default();
    GetCursorPos(&mut pt).ok().map(|()| pt)
}

#[inline]
unsafe fn is_any_mouse_button_down() -> bool {
    ((GetAsyncKeyState(VK_LBUTTON_CODE)
        | GetAsyncKeyState(VK_RBUTTON_CODE)
        | GetAsyncKeyState(VK_MBUTTON_CODE)) as u16
        & 0x8000)
        != 0
}

unsafe fn update_primary_monitor_atomic_rect() {
    let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
    if hmon.is_invalid() {
        PRIMARY_VALID.store(false, Ordering::Release);
        return;
    }
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(hmon, &mut mi).as_bool() {
        RECT_SEQ.fetch_add(1, Ordering::AcqRel);
        PRIMARY_RECT[0].store(mi.rcMonitor.left, Ordering::Relaxed);
        PRIMARY_RECT[1].store(mi.rcMonitor.top, Ordering::Relaxed);
        PRIMARY_RECT[2].store(mi.rcMonitor.right, Ordering::Relaxed);
        PRIMARY_RECT[3].store(mi.rcMonitor.bottom, Ordering::Relaxed);
        PRIMARY_VALID.store(true, Ordering::Relaxed);
        RECT_SEQ.fetch_add(1, Ordering::Release);
    } else {
        RECT_SEQ.fetch_add(1, Ordering::AcqRel);
        PRIMARY_VALID.store(false, Ordering::Relaxed);
        RECT_SEQ.fetch_add(1, Ordering::Release);
    }
}

fn publish_taskbar_rects(taskbars: &[TrackedTaskbar]) {
    let count = taskbars.len().min(MAX_TRACKED_TASKBARS);
    RECT_SEQ.fetch_add(1, Ordering::AcqRel);
    for (idx, tb) in taskbars.iter().take(count).enumerate() {
        TASKBAR_RECTS[idx][0].store(tb.rect.left, Ordering::Relaxed);
        TASKBAR_RECTS[idx][1].store(tb.rect.top, Ordering::Relaxed);
        TASKBAR_RECTS[idx][2].store(tb.rect.right, Ordering::Relaxed);
        TASKBAR_RECTS[idx][3].store(tb.rect.bottom, Ordering::Relaxed);
        TRACKED_HWNDS[idx].store(tb.hwnd.0 as isize, Ordering::Relaxed);
    }
    for slot in TRACKED_HWNDS.iter().skip(count) {
        slot.store(0, Ordering::Relaxed);
    }
    TASKBAR_COUNT.store(count, Ordering::Relaxed);
    RECT_SEQ.fetch_add(1, Ordering::Release);
}

struct TaskbarEnumCtx {
    mode: TaskbarMonitorMode,
    target_hmon: Option<HMONITOR>,
    results: Vec<(HWND, HMONITOR, bool, RECT, RECT, RECT)>,
}

unsafe fn discover_matching_taskbars(
    mode: TaskbarMonitorMode,
    monitor_id: &str,
) -> Vec<(HWND, HMONITOR, bool, RECT, RECT, RECT)> {
    let target_hmon = if mode == TaskbarMonitorMode::SpecificMonitor {
        if monitor_id.is_empty() {
            return Vec::new();
        }
        let monitors = enumerate_monitors_with_ids();
        let found = monitors
            .into_iter()
            .find(|m| m.device_id.eq_ignore_ascii_case(monitor_id))
            .map(|m| m.handle);
        if found.is_none() {
            return Vec::new();
        }
        found
    } else {
        None
    };

    let mut ctx = TaskbarEnumCtx {
        mode,
        target_hmon,
        results: Vec::with_capacity(4),
    };
    let _ = EnumWindows(
        Some(enum_taskbar_proc),
        LPARAM(&mut ctx as *mut TaskbarEnumCtx as isize),
    );
    ctx.results
}

unsafe extern "system" fn enum_taskbar_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if hwnd.0.is_null() || lparam.0 == 0 {
        return BOOL::from(true);
    }
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL::from(true);
    }

    let mut class_buf = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut class_buf) as usize;
    if len == 0 {
        return BOOL::from(true);
    }
    let cls = &class_buf[..len];
    let is_secondary_cls = utf16_eq_ascii(cls, "Shell_SecondaryTrayWnd");
    let is_primary_cls = !is_secondary_cls && utf16_eq_ascii(cls, "Shell_TrayWnd");
    if !is_secondary_cls && !is_primary_cls {
        return BOOL::from(true);
    }

    let ctx = &mut *(lparam.0 as *mut TaskbarEnumCtx);
    let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
    if hmon.is_invalid() {
        return BOOL::from(true);
    }
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
        return BOOL::from(true);
    }
    let is_primary_mon = (mi.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0;

    let matches_filter = match ctx.mode {
        TaskbarMonitorMode::AllSecondary => is_secondary_cls && !is_primary_mon,
        TaskbarMonitorMode::AllMonitors => is_secondary_cls || is_primary_cls,
        TaskbarMonitorMode::SpecificMonitor => {
            ctx.target_hmon.is_some_and(|target| target == hmon)
                && (is_secondary_cls || is_primary_cls)
        }
    };
    if !matches_filter {
        return BOOL::from(true);
    }

    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err()
        || rect.right <= rect.left
        || rect.bottom <= rect.top
    {
        return BOOL::from(true);
    }

    ctx.results
        .push((hwnd, hmon, is_primary_mon, rect, mi.rcMonitor, mi.rcWork));
    BOOL::from(true)
}

#[inline]
unsafe fn window_has_layered_style(hwnd: HWND) -> bool {
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    (ex & (WS_EX_LAYERED.0 as isize)) != 0
}

#[inline]
unsafe fn is_zero_alpha_layered(hwnd: HWND, ex: isize) -> bool {
    if (ex & (WS_EX_LAYERED.0 as isize)) == 0 {
        return false;
    }
    let mut alpha = 255u8;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok()
        && (flags.0 & LWA_ALPHA.0) != 0
        && alpha == 0
}

unsafe fn ensure_layered_alpha(hwnd: HWND, alpha: u8) {
    if hwnd.0.is_null() || !IsWindow(hwnd).as_bool() {
        return;
    }

    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    let has_layered = (ex & (WS_EX_LAYERED.0 as isize)) != 0;
    if !has_layered {
        if crate::diag_log::is_file_logging_enabled() {
            crate::diag_log::log_info(
                "taskbar",
                format!(
                    "reapply WS_EX_LAYERED hwnd=0x{:x} ex=0x{:x} alpha={}",
                    hwnd.0 as isize, ex, alpha
                ),
            );
        }
        SetLastError(WIN32_ERROR(0));
        // Never set WS_EX_TRANSPARENT so clicks and hover hit-testing remain intact.
        let desired_ex = (ex | (WS_EX_LAYERED.0 as isize)) & !(WS_EX_TRANSPARENT.0 as isize);
        let prev = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, desired_ex);
        if prev == 0 && GetLastError() != WIN32_ERROR(0) {
            return;
        }
    }

    let mut color_key = COLORREF(0);
    let mut current_alpha = 0u8;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    let got_attrs = GetLayeredWindowAttributes(
        hwnd,
        Some(&mut color_key),
        Some(&mut current_alpha),
        Some(&mut flags),
    )
    .is_ok();

    if has_layered && got_attrs && (flags.0 & LWA_ALPHA.0) != 0 && current_alpha == alpha {
        return;
    }

    let set_flags = if got_attrs && (flags.0 & LWA_COLORKEY.0) != 0 {
        LWA_ALPHA | LWA_COLORKEY
    } else {
        LWA_ALPHA
    };
    let _ = SetLayeredWindowAttributes(hwnd, color_key, alpha, set_flags);
}

unsafe fn restore_single_taskbar(hwnd: HWND, had_layered_originally: bool) {
    if hwnd.0.is_null() || !IsWindow(hwnd).as_bool() {
        return;
    }

    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (ex & (WS_EX_LAYERED.0 as isize)) == 0 {
        return;
    }

    let mut color_key = COLORREF(0);
    let mut current_alpha = 255u8;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    let got_attrs = GetLayeredWindowAttributes(
        hwnd,
        Some(&mut color_key),
        Some(&mut current_alpha),
        Some(&mut flags),
    )
    .is_ok();

    let set_flags = if got_attrs && (flags.0 & LWA_COLORKEY.0) != 0 {
        LWA_ALPHA | LWA_COLORKEY
    } else {
        LWA_ALPHA
    };
    let _ = SetLayeredWindowAttributes(hwnd, color_key, 255, set_flags);

    if !had_layered_originally {
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_LAYERED.0 as isize));
    }
}

#[inline]
unsafe fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut _,
        size_of::<u32>() as u32,
    )
    .is_ok()
        && cloaked != 0
}

#[inline]
unsafe fn visible_window_bounds(hwnd: HWND) -> Option<RECT> {
    let mut bounds = RECT::default();
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut bounds as *mut RECT as *mut _,
        size_of::<RECT>() as u32,
    )
    .is_ok()
        && bounds.right > bounds.left
        && bounds.bottom > bounds.top
    {
        return Some(bounds);
    }
    let mut wr = RECT::default();
    if GetWindowRect(hwnd, &mut wr).is_ok() && wr.right > wr.left && wr.bottom > wr.top {
        Some(wr)
    } else {
        None
    }
}

struct FullscreenSearch {
    hmon: HMONITOR,
    monitor_rect: RECT,
    work_rect: RECT,
    found: bool,
}

unsafe fn is_monitor_fullscreen(hmon: HMONITOR, monitor_rect: RECT, work_rect: RECT) -> bool {
    let mut search = FullscreenSearch {
        hmon,
        monitor_rect,
        work_rect,
        found: false,
    };
    let _ = EnumWindows(
        Some(fullscreen_enum_proc),
        LPARAM(&mut search as *mut FullscreenSearch as isize),
    );
    search.found
}

unsafe extern "system" fn fullscreen_enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if hwnd.0.is_null() || lparam.0 == 0 {
        return BOOL::from(true);
    }
    let search = &mut *(lparam.0 as *mut FullscreenSearch);

    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL::from(true);
    }

    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (ex & ((WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0) as isize)) != 0
        || is_zero_alpha_layered(hwnd, ex)
    {
        return BOOL::from(true);
    }

    let mut class_buf = [0u16; 128];
    let len = GetClassNameW(hwnd, &mut class_buf) as usize;
    if len == 0 {
        return BOOL::from(true);
    }
    let cls = &class_buf[..len];
    if utf16_eq_ascii(cls, "Shell_TrayWnd")
        || utf16_eq_ascii(cls, "Shell_SecondaryTrayWnd")
        || utf16_eq_ascii(cls, "Progman")
        || utf16_eq_ascii(cls, "WorkerW")
        || utf16_eq_ascii(cls, "TaskSwitcherWnd")
        || utf16_eq_ascii(cls, "MultitaskingViewFrame")
        || utf16_eq_ascii(cls, "XamlExplorerHostIslandWindow")
        || utf16_eq_ascii(cls, "Xaml_WindowedPopupClass")
        || utf16_eq_ascii(cls, "NotifyIconOverflowWindow")
        || utf16_eq_ascii(cls, "TopLevelWindowForOverflowXamlIsland")
        || utf16_eq_ascii(cls, "TaskListThumbnailWnd")
        || utf16_eq_ascii(cls, "#32768")
    {
        return BOOL::from(true);
    }

    if MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) != search.hmon {
        return BOOL::from(true);
    }

    if is_window_cloaked(hwnd) {
        return BOOL::from(true);
    }

    let Some(wr) = visible_window_bounds(hwnd) else {
        return BOOL::from(true);
    };

    let m = search.monitor_rect;
    let covers_monitor = wr.left <= m.left + 2
        && wr.top <= m.top + 2
        && wr.right >= m.right - 2
        && wr.bottom >= m.bottom - 2;

    // Z-order occlusion: if a substantial normal (non-topmost) application window is above
    // everything else on this monitor and does NOT cover the full monitor, any fullscreen window
    // underneath is occluded and should not block hovering the taskbar.
    let is_topmost = (ex & (WS_EX_TOPMOST.0 as isize)) != 0;
    let occludes_below =
        !is_topmost && (wr.right - wr.left) >= 120 && (wr.bottom - wr.top) >= 80;

    if !covers_monitor && !occludes_below {
        return BOOL::from(true);
    }

    if let Some(exe) = query_window_exe_name(hwnd) {
        if exe.eq_ignore_ascii_case("explorer.exe")
            || exe.eq_ignore_ascii_case("StartMenuExperienceHost.exe")
            || exe.eq_ignore_ascii_case("SearchHost.exe")
            || exe.eq_ignore_ascii_case("ShellExperienceHost.exe")
            || exe.eq_ignore_ascii_case("ShellHost.exe")
            || exe.eq_ignore_ascii_case("TextInputHost.exe")
        {
            return BOOL::from(true);
        }
    }

    if covers_monitor {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let has_caption = (style & (WS_CAPTION.0 as isize)) == (WS_CAPTION.0 as isize);
        let work_equals_monitor = search.work_rect == m;
        if !(has_caption && IsZoomed(hwnd).as_bool() && work_equals_monitor) {
            search.found = true;
            return BOOL::from(false);
        }
    }

    if occludes_below {
        return BOOL::from(false);
    }

    BOOL::from(true)
}

#[inline]
fn pt_in_rect_margin(r: RECT, x: i32, y: i32, margin: i32) -> bool {
    x >= r.left.saturating_sub(margin)
        && x < r.right.saturating_add(margin)
        && y >= r.top.saturating_sub(margin)
        && y < r.bottom.saturating_add(margin)
}

struct InteractionSearch {
    hmon: HMONITOR,
    fg_hwnd: HWND,
    is_primary: bool,
    cursor_pt: Option<POINT>,
    active: bool,
    log_reason: bool,
    reason: Option<String>,
}

#[inline]
unsafe fn is_shell_process_window(hwnd: HWND) -> bool {
    query_window_exe_name(hwnd).is_some_and(|exe| {
        exe.eq_ignore_ascii_case("explorer.exe")
            || exe.eq_ignore_ascii_case("StartMenuExperienceHost.exe")
            || exe.eq_ignore_ascii_case("ShellExperienceHost.exe")
            || exe.eq_ignore_ascii_case("ShellHost.exe")
    })
}

unsafe fn check_taskbar_interaction_active(
    hmon: HMONITOR,
    is_primary: bool,
    mouse_engaged: bool,
    cursor_pt: Option<POINT>,
    log_reason: bool,
) -> (bool, Option<String>) {
    if mouse_engaged && is_any_mouse_button_down() {
        let reason = if log_reason {
            Some("mouse_engaged".to_string())
        } else {
            None
        };
        return (true, reason);
    }
    let fg_hwnd = GetForegroundWindow();

    let mut search = InteractionSearch {
        hmon,
        fg_hwnd,
        is_primary,
        cursor_pt,
        active: false,
        log_reason,
        reason: None,
    };
    let _ = EnumWindows(
        Some(interaction_enum_proc),
        LPARAM(&mut search as *mut InteractionSearch as isize),
    );
    (search.active, search.reason)
}

unsafe extern "system" fn interaction_enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if hwnd.0.is_null() || lparam.0 == 0 {
        return BOOL::from(true);
    }
    let search = &mut *(lparam.0 as *mut InteractionSearch);

    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL::from(true);
    }
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (ex & (WS_EX_TRANSPARENT.0 as isize)) != 0 || is_zero_alpha_layered(hwnd, ex) {
        return BOOL::from(true);
    }

    let mut class_buf = [0u16; 128];
    let len = GetClassNameW(hwnd, &mut class_buf) as usize;
    if len == 0 {
        return BOOL::from(true);
    }
    let cls = &class_buf[..len];

    let is_thumbnail_popup = utf16_eq_ascii(cls, "TaskListThumbnailWnd");
    let is_popup_class = is_thumbnail_popup
        || utf16_eq_ascii(cls, "NotifyIconOverflowWindow")
        || utf16_eq_ascii(cls, "TopLevelWindowForOverflowXamlIsland")
        || utf16_eq_ascii(cls, "Shell_InputSwitchTopLevelWindow")
        || (utf16_eq_ascii(cls, "#32768")
            && (search.is_primary || is_shell_process_window(hwnd)));

    let is_xaml_popup_class = utf16_eq_ascii(cls, "Xaml_WindowedPopupClass");
    let is_shell_xaml_popup = !is_popup_class
        && (is_xaml_popup_class || utf16_eq_ascii(cls, "DV2ControlHost"))
        && is_shell_process_window(hwnd);

    let is_active_shell_flyout = !is_popup_class
        && !is_shell_xaml_popup
        && hwnd == search.fg_hwnd
        && (utf16_eq_ascii(cls, "Windows.UI.Core.CoreWindow")
            || utf16_eq_ascii(cls, "ApplicationFrameWindow")
            || utf16_eq_ascii(cls, "XamlExplorerHostIslandWindow"))
        && query_window_exe_name(hwnd).is_some_and(|exe| {
            exe.eq_ignore_ascii_case("StartMenuExperienceHost.exe")
                || exe.eq_ignore_ascii_case("SearchHost.exe")
                || exe.eq_ignore_ascii_case("ShellExperienceHost.exe")
                || exe.eq_ignore_ascii_case("ShellHost.exe")
        });

    if !is_popup_class && !is_shell_xaml_popup && !is_active_shell_flyout {
        return BOOL::from(true);
    }

    let mut wr = RECT::default();
    if GetWindowRect(hwnd, &mut wr).is_err()
        || (wr.right - wr.left) <= 4
        || (wr.bottom - wr.top) <= 4
    {
        return BOOL::from(true);
    }

    if is_thumbnail_popup || is_xaml_popup_class {
        // Windows 11 DirectComposition popups/tooltips can stay IsWindowVisible=TRUE with
        // LWA_ALPHA=255 after dismissal; only hold taskbar visible while focused or hovered.
        let margin = if is_thumbnail_popup { 12 } else { 8 };
        let hovered_popup = search
            .cursor_pt
            .is_some_and(|pt| pt_in_rect_margin(wr, pt.x, pt.y, margin));
        if hwnd != search.fg_hwnd && !hovered_popup {
            return BOOL::from(true);
        }
    }

    if MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) == search.hmon && !is_window_cloaked(hwnd) {
        if search.log_reason {
            let kind = if is_popup_class {
                "popup"
            } else if is_shell_xaml_popup {
                "xaml_popup"
            } else {
                "flyout"
            };
            let cls_name = String::from_utf16_lossy(cls);
            let exe_name = query_window_exe_name(hwnd).unwrap_or_default();
            search.reason = Some(format!(
                "{}:{} hwnd=0x{:x} exe={} fg={} wr=({},{},{},{})",
                kind,
                cls_name,
                hwnd.0 as isize,
                exe_name,
                hwnd == search.fg_hwnd,
                wr.left,
                wr.top,
                wr.right,
                wr.bottom
            ));
        }
        search.active = true;
        return BOOL::from(false);
    }

    BOOL::from(true)
}
