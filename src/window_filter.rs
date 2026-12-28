use crate::config::utf16_eq_ascii;
use crossbeam_channel::bounded;
use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc, Mutex, OnceLock,
};
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetAncestor, GetClassNameW, GetMessageW, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextLengthW, IsIconic, IsWindow, IsWindowVisible, PeekMessageW, PostThreadMessageW,
    TranslateMessage, EVENT_OBJECT_DESTROY, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW,
    EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART, GA_ROOT,
    GA_ROOTOWNER, GWL_EXSTYLE, GWL_STYLE, GWLP_HWNDPARENT, MSG, OBJID_WINDOW, PM_NOREMOVE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT, WM_USER, WS_CHILD, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

/// Unified canonical list of Windows shell, desktop, popup, and Easilith internal window classes
/// that must never be targeted by window operations or position memory.
pub const IGNORED_CLASSES: &[&str] = &[
    "#32770",
    "#32768",
    "tooltips_class32",
    "ComboLBox",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Progman",
    "WorkerW",
    "TaskSwitcherWnd",
    "XamlExplorerHostIslandWindow",
    "MultitaskingViewFrame",
    "Xaml_WindowedPopupClass",
    "NotifyIconOverflowWindow",
    "TaskListThumbnailWnd",
    "EasilithDaemonMsgWindow",
    "EasilithFocusProxy",
    "EasilithSettingsWindow",
    "EasilithScreenshotHistoryWindow",
    "EasilithTrayPopupMenu",
    "EasilithAltTabOverlay",
    "EasilithRegionOverlay",
    "EasilithScreenshotPreview",
    "EasilithAnnotationEditor",
    "EasilithPhotoViewer",
    "EasilithModalDialog",
    "EasilithNotificationToast",
    "EasilithSecondaryTaskbarCtrl",
    "EasilithSnapActionMenu",
    "EasilithLauncherOverlay",
    "EasilithPinnedScreenshot",
    "EasilithCaptureCountdown",
    "EasilithChordHud",
    "EasilithClipboardHistoryListener",
    "EasilithTraySubmenu",
    "EasilithDarkPopupMenu",
    "EasilithQuickConvertDialog",
    "EasilithScrollingCaptureHud",
    "EasilithScrollingCaptureFrame",
    "EasilithProcessKillerPicker",
    "EasilithProcessKillerBorder",
    "EasilithProcessKillerHud",
];

/// Classes belonging to Windows 10/11 system Alt+Tab switcher overlays.
pub const SYSTEM_ALT_TAB_CLASSES: &[&str] = &[
    "XamlExplorerHostIslandWindow",
    "TaskSwitcherWnd",
    "MultitaskingViewFrame",
];

/// Classes excluded from the custom All-Monitors Alt+Tab switcher list.
pub const IGNORED_SWITCHER_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Progman",
    "WorkerW",
    "TaskSwitcherWnd",
    "XamlExplorerHostIslandWindow",
    "MultitaskingViewFrame",
    "EasilithDaemonMsgWindow",
    "EasilithAltTabOverlay",
    "EasilithFocusProxy",
    "EasilithTrayPopupMenu",
    "EasilithRegionOverlay",
    "EasilithScreenshotPreview",
    "EasilithAnnotationEditor",
    "EasilithPhotoViewer",
    "EasilithNotificationToast",
    "EasilithSecondaryTaskbarCtrl",
    "EasilithSnapActionMenu",
    "EasilithLauncherOverlay",
    "EasilithPinnedScreenshot",
    "EasilithCaptureCountdown",
    "EasilithModalDialog",
    "EasilithChordHud",
    "EasilithClipboardHistoryListener",
    "EasilithTraySubmenu",
    "EasilithDarkPopupMenu",
    "EasilithQuickConvertDialog",
    "EasilithScrollingCaptureHud",
    "EasilithScrollingCaptureFrame",
    "EasilithProcessKillerPicker",
    "EasilithProcessKillerBorder",
    "EasilithProcessKillerHud",
];

/// Zero-allocation check whether `wide` UTF-16 class name matches any entry in `list`.
#[inline]
pub fn matches_class_list(wide: &[u16], list: &[&str]) -> bool {
    list.iter().any(|cls| utf16_eq_ascii(wide, cls))
}

/// Zero-allocation check whether `hwnd`'s class name matches any entry in `list`.
#[inline]
pub unsafe fn hwnd_matches_class_list(hwnd: HWND, list: &[&str]) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let mut class_buf = [0u16; 256];
    let len = GetClassNameW(hwnd, &mut class_buf) as usize;
    if len == 0 {
        return false;
    }
    matches_class_list(&class_buf[..len], list)
}

/// Checks whether `hwnd` is a valid visible top-level target window for window operations.
pub fn is_valid_target_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    // SAFETY: Filters out invalid handles and Windows shell/internal classes with zero allocations.
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        if hwnd_matches_class_list(hwnd, IGNORED_CLASSES) {
            return false;
        }
        true
    }
}

/// Checks whether `hwnd` is a top-level titled application window eligible for position saving/restoration.
pub unsafe fn is_candidate_main_window(hwnd: HWND, allow_hidden_or_minimized: bool) -> bool {
    if hwnd.0.is_null() || !IsWindow(hwnd).as_bool() {
        return false;
    }

    if !allow_hidden_or_minimized && !IsWindowVisible(hwnd).as_bool() {
        return false;
    }

    let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    if (style & (WS_CHILD.0 as isize)) != 0 {
        return false;
    }

    let root = GetAncestor(hwnd, GA_ROOT);
    if !root.0.is_null() && root != hwnd {
        return false;
    }

    let owner_ptr = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT);
    if owner_ptr != 0 {
        return false;
    }
    let root_owner = GetAncestor(hwnd, GA_ROOTOWNER);
    if !root_owner.0.is_null() && root_owner != hwnd {
        return false;
    }

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (ex_style & ((WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize)) != 0 {
        return false;
    }

    if GetWindowTextLengthW(hwnd) <= 0 {
        return false;
    }

    if !allow_hidden_or_minimized {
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
            return false;
        }
    }

    if !IsIconic(hwnd).as_bool() {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        let min_h = if crate::window_ops::is_window_rolled(hwnd) {
            24
        } else {
            60
        };
        if w < 100 || h < min_h {
            return false;
        }
    }

    true
}

// ============================================================================
// Unified WinEventDispatcher (1 Thread for Alt+Tab, Window Memory, WindowSnap)
// ============================================================================

const WM_APP_WINEVENT_RECONCILE: u32 = 0x8300;
const WM_APP_SNAP_ARM_LOC: u32 = 0x8301;
const WM_APP_SNAP_DISARM_LOC: u32 = 0x8302;

pub const SUB_ALT_TAB: u8 = 1 << 0;
pub const SUB_WINDOW_MEMORY: u8 = 1 << 1;
pub const SUB_WINDOW_SNAP: u8 = 1 << 2;
pub const SUB_APP_PROFILES: u8 = 1 << 3;

type WinEventCallback = Arc<dyn Fn(u32, HWND, i32, i32) + Send + Sync + 'static>;
type MessageCallback = Arc<dyn Fn(u32, WPARAM, LPARAM) -> bool + Send + Sync + 'static>;

struct DispatcherRegistration {
    active_mask: u8,
    alt_tab_event: Option<WinEventCallback>,
    alt_tab_msg: Option<MessageCallback>,
    winmem_event: Option<WinEventCallback>,
    winmem_msg: Option<MessageCallback>,
    snap_event: Option<WinEventCallback>,
    snap_msg: Option<MessageCallback>,
    profiles_event: Option<WinEventCallback>,
}

impl Default for DispatcherRegistration {
    fn default() -> Self {
        Self {
            active_mask: 0,
            alt_tab_event: None,
            alt_tab_msg: None,
            winmem_event: None,
            winmem_msg: None,
            snap_event: None,
            snap_msg: None,
            profiles_event: None,
        }
    }
}

struct DispatcherCoordinator {
    reg: DispatcherRegistration,
    pending_cleanup_mask: u8,
    thread_id: u32,
    handle: Option<JoinHandle<()>>,
}

static DISPATCHER: OnceLock<Mutex<DispatcherCoordinator>> = OnceLock::new();
static DISPATCHER_TID: AtomicU32 = AtomicU32::new(0);

fn coordinator() -> &'static Mutex<DispatcherCoordinator> {
    DISPATCHER.get_or_init(|| {
        Mutex::new(DispatcherCoordinator {
            reg: DispatcherRegistration::default(),
            pending_cleanup_mask: 0,
            thread_id: 0,
            handle: None,
        })
    })
}

/// Posts a custom `WM_APP_*` or `WM_TIMER` message directly to the unified `WinEventDispatcher` thread.
pub fn post_dispatcher_message(msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
    let tid = DISPATCHER_TID.load(Ordering::Acquire);
    if tid == 0 {
        return false;
    }
    // SAFETY: The dispatcher thread creates its message queue via `PeekMessageW` before publishing `tid`.
    unsafe { PostThreadMessageW(tid, msg, wparam, lparam).is_ok() }
}

thread_local! {
    static SNAP_LOCATION_HOOK_RAW: Cell<isize> = const { Cell::new(0) };
}

unsafe fn arm_location_hook_on_current_thread(pid: u32, tid: u32) {
    disarm_location_hook_on_current_thread();
    if pid == 0 {
        return;
    }
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    let hk = SetWinEventHook(
        EVENT_OBJECT_LOCATIONCHANGE,
        EVENT_OBJECT_LOCATIONCHANGE,
        HMODULE::default(),
        Some(unified_win_event_proc),
        pid,
        tid,
        flags,
    );
    if !hk.is_invalid() {
        SNAP_LOCATION_HOOK_RAW.with(|c| c.set(hk.0 as isize));
    }
}

unsafe fn disarm_location_hook_on_current_thread() {
    let raw = SNAP_LOCATION_HOOK_RAW.with(|c| c.replace(0));
    if raw != 0 {
        let hk = HWINEVENTHOOK(raw as *mut _);
        if !hk.is_invalid() {
            let _ = UnhookWinEvent(hk);
        }
    }
}

/// Dynamically arms a scoped `EVENT_OBJECT_LOCATIONCHANGE` hook for `(pid, tid)` during an active
/// window move/resize session so idle systems incur zero `LOCATIONCHANGE` event traffic.
/// Executes synchronously when already on the `easilith-winevent` thread (zero missed initial moves).
pub fn arm_snap_location_hook(pid: u32, tid: u32) {
    if pid == 0 {
        return;
    }
    let dispatcher_tid = DISPATCHER_TID.load(Ordering::Acquire);
    // SAFETY: GetCurrentThreadId is always safe; synchronous hook installation runs strictly on dispatcher thread.
    if dispatcher_tid != 0 && unsafe { GetCurrentThreadId() } == dispatcher_tid {
        unsafe { arm_location_hook_on_current_thread(pid, tid) };
    } else {
        let _ = post_dispatcher_message(
            WM_APP_SNAP_ARM_LOC,
            WPARAM(pid as usize),
            LPARAM(tid as isize),
        );
    }
}

/// Disarms the temporary scoped `EVENT_OBJECT_LOCATIONCHANGE` hook once move/resize ends.
/// Executes synchronously when already on the `easilith-winevent` thread.
pub fn disarm_snap_location_hook() {
    let dispatcher_tid = DISPATCHER_TID.load(Ordering::Acquire);
    // SAFETY: Synchronous unhook runs strictly on the thread that installed the WinEvent hook.
    if dispatcher_tid != 0 && unsafe { GetCurrentThreadId() } == dispatcher_tid {
        unsafe { disarm_location_hook_on_current_thread() };
    } else {
        let _ = post_dispatcher_message(WM_APP_SNAP_DISARM_LOC, WPARAM(0), LPARAM(0));
    }
}

/// RAII subscription token for `WinEventDispatcher`.
/// When all tokens are dropped, the dispatcher thread unhooks all WinEvents and exits completely (0 RAM / 0 threads).
pub struct WinEventSubscription {
    sub_bit: u8,
}

impl WinEventSubscription {
    pub fn subscribe(
        sub_bit: u8,
        on_win_event: WinEventCallback,
        on_thread_msg: Option<MessageCallback>,
    ) -> Option<Self> {
        let mut guard = coordinator().lock().ok()?;
        match sub_bit {
            SUB_ALT_TAB => {
                guard.reg.alt_tab_event = Some(on_win_event);
                guard.reg.alt_tab_msg = on_thread_msg;
            }
            SUB_WINDOW_MEMORY => {
                guard.reg.winmem_event = Some(on_win_event);
                guard.reg.winmem_msg = on_thread_msg;
            }
            SUB_WINDOW_SNAP => {
                guard.reg.snap_event = Some(on_win_event);
                guard.reg.snap_msg = on_thread_msg;
            }
            SUB_APP_PROFILES => {
                guard.reg.profiles_event = Some(on_win_event);
            }
            _ => return None,
        }
        guard.reg.active_mask |= sub_bit;

        if guard.thread_id == 0 {
            let (tid_tx, tid_rx) = bounded::<u32>(1);
            let spawn_res = thread::Builder::new()
                .name("easilith-winevent".into())
                .spawn(move || {
                    run_dispatcher_thread(tid_tx);
                });
            let handle = match spawn_res {
                Ok(h) => h,
                Err(_) => {
                    guard.reg.active_mask &= !sub_bit;
                    match sub_bit {
                        SUB_ALT_TAB => {
                            guard.reg.alt_tab_event = None;
                            guard.reg.alt_tab_msg = None;
                        }
                        SUB_WINDOW_MEMORY => {
                            guard.reg.winmem_event = None;
                            guard.reg.winmem_msg = None;
                        }
                        SUB_WINDOW_SNAP => {
                            guard.reg.snap_event = None;
                            guard.reg.snap_msg = None;
                        }
                        SUB_APP_PROFILES => {
                            guard.reg.profiles_event = None;
                        }
                        _ => {}
                    }
                    return None;
                }
            };
            let tid = tid_rx.recv().unwrap_or(0);
            if tid == 0 {
                let _ = handle.join();
                guard.reg.active_mask &= !sub_bit;
                match sub_bit {
                    SUB_ALT_TAB => {
                        guard.reg.alt_tab_event = None;
                        guard.reg.alt_tab_msg = None;
                    }
                    SUB_WINDOW_MEMORY => {
                        guard.reg.winmem_event = None;
                        guard.reg.winmem_msg = None;
                    }
                    SUB_WINDOW_SNAP => {
                        guard.reg.snap_event = None;
                        guard.reg.snap_msg = None;
                    }
                    SUB_APP_PROFILES => {
                        guard.reg.profiles_event = None;
                    }
                    _ => {}
                }
                return None;
            }
            guard.thread_id = tid;
            guard.handle = Some(handle);
        } else {
            let tid = guard.thread_id;
            unsafe {
                let _ =
                    PostThreadMessageW(tid, WM_APP_WINEVENT_RECONCILE, WPARAM(0), LPARAM(0));
            }
        }

        Some(Self { sub_bit })
    }
}

impl Drop for WinEventSubscription {
    fn drop(&mut self) {
        let mut join_handle: Option<JoinHandle<()>> = None;
        if let Ok(mut guard) = coordinator().lock() {
            guard.reg.active_mask &= !self.sub_bit;
            guard.pending_cleanup_mask |= self.sub_bit;
            match self.sub_bit {
                SUB_ALT_TAB => {
                    guard.reg.alt_tab_event = None;
                    guard.reg.alt_tab_msg = None;
                }
                SUB_WINDOW_MEMORY => {
                    guard.reg.winmem_event = None;
                    guard.reg.winmem_msg = None;
                }
                SUB_WINDOW_SNAP => {
                    guard.reg.snap_event = None;
                    guard.reg.snap_msg = None;
                }
                SUB_APP_PROFILES => {
                    guard.reg.profiles_event = None;
                }
                _ => {}
            }

            if guard.reg.active_mask == 0 {
                let tid = guard.thread_id;
                guard.thread_id = 0;
                DISPATCHER_TID.store(0, Ordering::Release);
                if tid != 0 {
                    unsafe {
                        let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                    }
                }
                join_handle = guard.handle.take();
            } else {
                let tid = guard.thread_id;
                if tid != 0 {
                    unsafe {
                        let _ = PostThreadMessageW(
                            tid,
                            WM_APP_WINEVENT_RECONCILE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
        }
        if let Some(h) = join_handle {
            let _ = h.join();
        }
    }
}

struct ThreadHooks {
    fg_hook: HWINEVENTHOOK,
    show_hook: HWINEVENTHOOK,
    movesize_start_hook: HWINEVENTHOOK,
    move_hook: HWINEVENTHOOK,
    destroy_hook: HWINEVENTHOOK,
}

impl ThreadHooks {
    fn new() -> Self {
        Self {
            fg_hook: HWINEVENTHOOK::default(),
            show_hook: HWINEVENTHOOK::default(),
            movesize_start_hook: HWINEVENTHOOK::default(),
            move_hook: HWINEVENTHOOK::default(),
            destroy_hook: HWINEVENTHOOK::default(),
        }
    }

    unsafe fn arm_location_hook(&mut self, pid: u32, tid: u32) {
        arm_location_hook_on_current_thread(pid, tid);
    }

    unsafe fn disarm_location_hook(&mut self) {
        disarm_location_hook_on_current_thread();
    }

    unsafe fn reconcile(&mut self, mask: u8) {
        let want_fg = (mask & (SUB_ALT_TAB | SUB_WINDOW_MEMORY | SUB_APP_PROFILES)) != 0;
        let want_show = (mask & (SUB_ALT_TAB | SUB_WINDOW_MEMORY)) != 0;
        let want_movesize_start = (mask & SUB_WINDOW_SNAP) != 0;
        let want_move = (mask & (SUB_WINDOW_MEMORY | SUB_WINDOW_SNAP)) != 0;
        let want_destroy = (mask & SUB_WINDOW_MEMORY) != 0;
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;

        if !want_movesize_start {
            self.disarm_location_hook();
        }

        if want_fg && self.fg_hook.is_invalid() {
            self.fg_hook = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                HMODULE::default(),
                Some(unified_win_event_proc),
                0,
                0,
                flags,
            );
        } else if !want_fg && !self.fg_hook.is_invalid() {
            let _ = UnhookWinEvent(self.fg_hook);
            self.fg_hook = HWINEVENTHOOK::default();
        }

        if want_show && self.show_hook.is_invalid() {
            self.show_hook = SetWinEventHook(
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_SHOW,
                HMODULE::default(),
                Some(unified_win_event_proc),
                0,
                0,
                flags,
            );
        } else if !want_show && !self.show_hook.is_invalid() {
            let _ = UnhookWinEvent(self.show_hook);
            self.show_hook = HWINEVENTHOOK::default();
        }

        if want_movesize_start && self.movesize_start_hook.is_invalid() {
            self.movesize_start_hook = SetWinEventHook(
                EVENT_SYSTEM_MOVESIZESTART,
                EVENT_SYSTEM_MOVESIZESTART,
                HMODULE::default(),
                Some(unified_win_event_proc),
                0,
                0,
                flags,
            );
        } else if !want_movesize_start && !self.movesize_start_hook.is_invalid() {
            let _ = UnhookWinEvent(self.movesize_start_hook);
            self.movesize_start_hook = HWINEVENTHOOK::default();
        }

        if want_move && self.move_hook.is_invalid() {
            self.move_hook = SetWinEventHook(
                EVENT_SYSTEM_MOVESIZEEND,
                EVENT_SYSTEM_MOVESIZEEND,
                HMODULE::default(),
                Some(unified_win_event_proc),
                0,
                0,
                flags,
            );
        } else if !want_move && !self.move_hook.is_invalid() {
            let _ = UnhookWinEvent(self.move_hook);
            self.move_hook = HWINEVENTHOOK::default();
        }

        if want_destroy && self.destroy_hook.is_invalid() {
            self.destroy_hook = SetWinEventHook(
                EVENT_OBJECT_DESTROY,
                EVENT_OBJECT_DESTROY,
                HMODULE::default(),
                Some(unified_win_event_proc),
                0,
                0,
                flags,
            );
        } else if !want_destroy && !self.destroy_hook.is_invalid() {
            let _ = UnhookWinEvent(self.destroy_hook);
            self.destroy_hook = HWINEVENTHOOK::default();
        }
    }

    unsafe fn unhook_all(&mut self) {
        self.disarm_location_hook();
        self.reconcile(0);
    }
}

#[derive(Clone, Default)]
struct CachedSnapshot {
    mask: u8,
    alt_tab_event: Option<WinEventCallback>,
    alt_tab_msg: Option<MessageCallback>,
    winmem_event: Option<WinEventCallback>,
    winmem_msg: Option<MessageCallback>,
    snap_event: Option<WinEventCallback>,
    snap_msg: Option<MessageCallback>,
    profiles_event: Option<WinEventCallback>,
}

thread_local! {
    static LOCAL_SNAPSHOT: RefCell<CachedSnapshot> = RefCell::new(CachedSnapshot::default());
}

fn refresh_local_snapshot_with_cleanup() -> (u8, u8) {
    let (snap, cleanup_mask) = if let Ok(mut guard) = coordinator().lock() {
        let cleanup = std::mem::replace(&mut guard.pending_cleanup_mask, 0);
        let snap = CachedSnapshot {
            mask: guard.reg.active_mask,
            alt_tab_event: guard.reg.alt_tab_event.clone(),
            alt_tab_msg: guard.reg.alt_tab_msg.clone(),
            winmem_event: guard.reg.winmem_event.clone(),
            winmem_msg: guard.reg.winmem_msg.clone(),
            snap_event: guard.reg.snap_event.clone(),
            snap_msg: guard.reg.snap_msg.clone(),
            profiles_event: guard.reg.profiles_event.clone(),
        };
        (snap, cleanup)
    } else {
        (CachedSnapshot::default(), 0)
    };
    let mask = snap.mask;
    LOCAL_SNAPSHOT.with(|cell| {
        *cell.borrow_mut() = snap;
    });
    (mask, cleanup_mask)
}

fn run_dispatcher_thread(tid_tx: crossbeam_channel::Sender<u32>) {
    // SAFETY: Initializes thread message queue before publishing `tid`, reconciles SetWinEventHook
    // handles on demand, and runs a blocking GetMessageW loop (0.0% idle CPU).
    unsafe {
        let mut init_msg = MSG::default();
        let _ = PeekMessageW(&mut init_msg, HWND::default(), WM_USER, WM_USER, PM_NOREMOVE);

        let tid = GetCurrentThreadId();
        DISPATCHER_TID.store(tid, Ordering::Release);
        let _ = tid_tx.send(tid);

        let mut hooks = ThreadHooks::new();
        let (mut prev_mask, _) = refresh_local_snapshot_with_cleanup();
        hooks.reconcile(prev_mask);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            if msg.hwnd.0.is_null() {
                if msg.message == WM_APP_WINEVENT_RECONCILE {
                    let (mask, cleanup_mask) = refresh_local_snapshot_with_cleanup();
                    if ((prev_mask & SUB_ALT_TAB) != 0 && (mask & SUB_ALT_TAB) == 0)
                        || (cleanup_mask & SUB_ALT_TAB) != 0
                    {
                        crate::alt_tab::cleanup_overlays_on_dispatcher_thread();
                    }
                    if ((prev_mask & SUB_WINDOW_SNAP) != 0 && (mask & SUB_WINDOW_SNAP) == 0)
                        || (cleanup_mask & SUB_WINDOW_SNAP) != 0
                    {
                        crate::window_snap::cleanup_on_dispatcher_thread();
                    }
                    prev_mask = mask;
                    hooks.reconcile(mask);
                    continue;
                }
                if msg.message == WM_APP_SNAP_ARM_LOC {
                    if (prev_mask & SUB_WINDOW_SNAP) != 0 {
                        hooks.arm_location_hook(msg.wParam.0 as u32, msg.lParam.0 as u32);
                    }
                    continue;
                }
                if msg.message == WM_APP_SNAP_DISARM_LOC {
                    hooks.disarm_location_hook();
                    continue;
                }

                let snap = LOCAL_SNAPSHOT.with(|cell| cell.borrow().clone());
                let mut handled = false;
                if let Some(ref cb) = snap.alt_tab_msg {
                    if cb(msg.message, msg.wParam, msg.lParam) {
                        handled = true;
                    }
                }
                if !handled {
                    if let Some(ref cb) = snap.winmem_msg {
                        if cb(msg.message, msg.wParam, msg.lParam) {
                            handled = true;
                        }
                    }
                }
                if !handled {
                    if let Some(ref cb) = snap.snap_msg {
                        if cb(msg.message, msg.wParam, msg.lParam) {
                            handled = true;
                        }
                    }
                }
                if handled {
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        crate::alt_tab::cleanup_overlays_on_dispatcher_thread();
        crate::window_snap::cleanup_on_dispatcher_thread();
        hooks.unhook_all();
        LOCAL_SNAPSHOT.with(|cell| {
            *cell.borrow_mut() = CachedSnapshot::default();
        });
    }
}

unsafe extern "system" fn unified_win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if hwnd.0.is_null() {
        return;
    }
    if event != EVENT_SYSTEM_FOREGROUND && (id_object != OBJID_WINDOW.0 || id_child != 0) {
        return;
    }

    match event {
        EVENT_SYSTEM_FOREGROUND => {
            let (alt_tab, winmem, profiles) = LOCAL_SNAPSHOT.with(|cell| {
                let s = cell.borrow();
                (
                    s.alt_tab_event.clone(),
                    s.winmem_event.clone(),
                    s.profiles_event.clone(),
                )
            });
            if let Some(ref cb) = alt_tab {
                cb(event, hwnd, id_object, id_child);
            }
            if let Some(ref cb) = winmem {
                cb(event, hwnd, id_object, id_child);
            }
            if let Some(ref cb) = profiles {
                cb(event, hwnd, id_object, id_child);
            }
        }
        EVENT_OBJECT_SHOW => {
            let (alt_tab, winmem) = LOCAL_SNAPSHOT.with(|cell| {
                let s = cell.borrow();
                (s.alt_tab_event.clone(), s.winmem_event.clone())
            });
            if let Some(ref cb) = alt_tab {
                cb(event, hwnd, id_object, id_child);
            }
            if let Some(ref cb) = winmem {
                cb(event, hwnd, id_object, id_child);
            }
        }
        EVENT_SYSTEM_MOVESIZESTART | EVENT_OBJECT_LOCATIONCHANGE => {
            let snap_cb = LOCAL_SNAPSHOT.with(|cell| cell.borrow().snap_event.clone());
            if let Some(ref cb) = snap_cb {
                cb(event, hwnd, id_object, id_child);
            }
        }
        EVENT_SYSTEM_MOVESIZEEND => {
            // Dispatch WindowSnap BEFORE WindowMemory so saved positions reflect snapped coordinates.
            let (snap_cb, winmem) = LOCAL_SNAPSHOT.with(|cell| {
                let s = cell.borrow();
                (s.snap_event.clone(), s.winmem_event.clone())
            });
            if let Some(ref cb) = snap_cb {
                cb(event, hwnd, id_object, id_child);
            }
            if let Some(ref cb) = winmem {
                cb(event, hwnd, id_object, id_child);
            }
        }
        EVENT_OBJECT_DESTROY => {
            let winmem = LOCAL_SNAPSHOT.with(|cell| cell.borrow().winmem_event.clone());
            if let Some(ref cb) = winmem {
                cb(event, hwnd, id_object, id_child);
            }
        }
        _ => {}
    }
}
