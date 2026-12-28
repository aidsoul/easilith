use crate::alt_tab;
use crate::config::{AppConfig, SnapMouseAction};
use crate::hotkeys::{
    CommandAction, HotkeyBinding, TitlebarTrigger, TriggerInput, MOD_ALT, MOD_CTRL, MOD_SHIFT,
    MOD_WIN,
};
use crate::ipc::InputCaptureKind;
use crossbeam_channel::Sender;
use std::sync::{
    atomic::{
        AtomicBool, AtomicI32, AtomicI64, AtomicIsize, AtomicU16, AtomicU32, AtomicU64, AtomicU8,
        Ordering,
    },
    mpsc, Arc, Condvar, Mutex, OnceLock,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT,
    VK_LWIN, VK_MENU, VK_RCONTROL, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetMessageW, PeekMessageW, PostMessageW, PostThreadMessageW,
    SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT,
    PM_NOREMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

pub const WM_APP_CAPTURED_HOTKEY: u32 = 0x8001;
pub const WM_APP_CAPTURED_TRIGGER: u32 = 0x8003;
pub const WM_APP_OPEN_TRAY_MENU: u32 = 0x8004;
pub const WM_APP_SYNC_FOCUS_PROXY: u32 = 0x8006;
pub const WM_APP_DAEMON_QUIT: u32 = 0x8009;
pub const WM_APP_SCREENSHOTS_CHANGED: u32 = 0x800B;
pub const WM_APP_LAUNCHER_TOGGLE: u32 = 0x800E;
pub const WM_APP_IMAGE_EDITOR_OPEN: u32 = 0x800F;
pub const WM_APP_SNAP_OPEN_MENU: u32 = 0x8010;
pub const WM_APP_CHORD_HUD_SHOW: u32 = 0x8016;
pub const WM_APP_CHORD_HUD_HIDE: u32 = 0x8017;

const WM_APP_RECONCILE_HOOKS: u32 = 0x800A;
const WM_APP_REINSTALL_HOOKS: u32 = 0x800C;

const LLKHF_INJECTED_FLAG: u32 = 0x0000_0010;
const VK_NONAME_CODE: u16 = 0x00FC;
pub(crate) const EASILITH_WIN_MASK_EXTRA: usize = 0x4541_534C;

const CAPTURE_MODE_NONE: u8 = 0;
const CAPTURE_MODE_HOTKEY: u8 = 1;
const CAPTURE_MODE_TRIGGER: u8 = 2;
const SWALLOW_TIMEOUT_MS: u64 = 10_000;

#[derive(Debug, Clone)]
pub enum HookEvent {
    TitlebarTransferAt { x: i32, y: i32 },
    TitlebarOpacityAt { x: i32, y: i32, delta: i16 },
    HotkeyCommand(CommandAction),
    ChordArmed { timeout_ms: u32 },
    ChordDisarmed,
    ToggleBorderlessWindow(isize),
    RestoreHiddenWindows,
    RestoreHiddenWindow { hwnd_raw: isize, pid: u32 },
    WarpCursor { x: i32, y: i32 },
    SnapMouseDown { action: u8, x: i32, y: i32 },
    SnapDragUpdate,
    SnapDragEnd { final_pos: Option<(i32, i32)> },
    SnapDragCancel,
    SnapActionOnWindow { action: u8, hwnd_raw: isize },
    ForegroundWindowChanged(isize),
    AppProfilesUpdated,
    MaskWinKey,
    QuitRequested,
}

static HOOK_EVENT_SENDER: OnceLock<Sender<HookEvent>> = OnceLock::new();
static ENABLE_MIDDLE_CLICK: AtomicBool = AtomicBool::new(true);
static ENABLE_WHEEL_OPACITY: AtomicBool = AtomicBool::new(true);
static FREE_CURSOR_INTERVAL_MS: AtomicU64 = AtomicU64::new(16);
static TRANSFER_TRIGGER: AtomicU32 = AtomicU32::new(0);
static OPACITY_UP_TRIGGER: AtomicU32 = AtomicU32::new(0);
static OPACITY_DOWN_TRIGGER: AtomicU32 = AtomicU32::new(0);
static HAS_KB_TITLEBAR_TRIGGER: AtomicBool = AtomicBool::new(false);
/// Tracks currently held hotkey virtual-key code to suppress typematic auto-repeat floods.
static ACTIVE_HOTKEY_VK: AtomicU16 = AtomicU16::new(0);
/// Tracks a non-modifier hotkey VK whose `WM_KEYDOWN`/`WM_SYSKEYDOWN` was swallowed (`LRESULT(1)`),
/// so its matching `WM_KEYUP`/`WM_SYSKEYUP` is also swallowed (critical for `VK_SNAPSHOT` / Windows 11).
static SWALLOWED_HOTKEY_VK: AtomicU16 = AtomicU16::new(0);
static LAST_HOTKEY_TIME_MS: AtomicU32 = AtomicU32::new(0);
/// Lock-free packed `(modifiers << 16) | vk` slot for each `CommandAction::ALL` index.
static HOTKEY_TABLE: [AtomicU32; CommandAction::ALL.len()] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];
/// 256-bit presence bitmap of active virtual-key codes in `HOTKEY_TABLE` for O(1) rejection on typing.
static HOTKEY_VK_MASK: [AtomicU64; 4] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

#[inline(always)]
fn hotkey_vk_mask_contains(vk: u16) -> bool {
    if vk >= 256 {
        return true;
    }
    let word = (vk >> 6) as usize;
    let bit = 1u64 << (vk & 63);
    (HOTKEY_VK_MASK[word].load(Ordering::Acquire) & bit) != 0
}
/// Lock-free prefix-hotkey chord state machine (`CHORD_TABLE` holds packed second-step keys).
static CHORD_ENABLED: AtomicBool = AtomicBool::new(false);
static CHORD_PREFIX_PACKED: AtomicU32 = AtomicU32::new(0);
static CHORD_TIMEOUT_MS: AtomicU64 = AtomicU64::new(1500);
static CHORD_ARMED: AtomicBool = AtomicBool::new(false);
static CHORD_DEADLINE_MS: AtomicU64 = AtomicU64::new(0);
static CHORD_TABLE: [AtomicU32; CommandAction::ALL.len()] = [
    AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0),
    AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0),
    AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0),
    AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0),
    AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0),
    AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0),
    AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0),
    AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0),
];
/// Lock-free WindowSnap modifier + mouse button bindings and coalesced drag state.
static SNAP_MODULE_ENABLED: AtomicBool = AtomicBool::new(false);
static SNAP_MODIFIER_MASK: AtomicU8 = AtomicU8::new(MOD_ALT);
static SNAP_LMB_ACTION: AtomicU8 = AtomicU8::new(0);
static SNAP_RMB_ACTION: AtomicU8 = AtomicU8::new(0);
static SNAP_MMB_ACTION: AtomicU8 = AtomicU8::new(0);
static SNAP_X1_ACTION: AtomicU8 = AtomicU8::new(0);
static SNAP_X2_ACTION: AtomicU8 = AtomicU8::new(0);
static SNAP_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);
static SNAP_DRAG_BUTTON_UP_MSG: AtomicU32 = AtomicU32::new(0);
static SNAP_DRAG_LAST_POS: AtomicI64 = AtomicI64::new(0);
static SNAP_DRAG_DIRTY: AtomicBool = AtomicBool::new(false);
static SNAP_DRAG_DEADLINE_MS: AtomicU64 = AtomicU64::new(0);
const SNAP_DRAG_IDLE_TIMEOUT_MS: u64 = 12_000;
/// Daemon control HWND (`HWND_MESSAGE`) receiving captured hotkey/trigger messages to forward over Named Pipe IPC.
static CAPTURE_DAEMON_HWND: AtomicIsize = AtomicIsize::new(0);
static CAPTURE_MODE: AtomicU8 = AtomicU8::new(CAPTURE_MODE_NONE);
/// Bitmask of screenshot actions currently registered via native Win32 `RegisterHotKey`.
/// Any screenshot action whose bit is 0 falls back cleanly to `WH_KEYBOARD_LL`.
static SCREENSHOT_NATIVE_HOTKEY_MASK: AtomicU16 = AtomicU16::new(0);
/// Desired hook installation state communicated to the dedicated `easilith-llhooks` pure-pump thread.
static WANT_MOUSE_HOOK: AtomicBool = AtomicBool::new(false);
static WANT_KEYBOARD_HOOK: AtomicBool = AtomicBool::new(false);
static MOUSE_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);
static KEYBOARD_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);
/// Swallows the matching mouse-up event right after capturing a mouse-down trigger,
/// bounded by a short deadline so a missed mouse-up (e.g. under UAC) cannot get stuck.
static SWALLOW_NEXT_MOUSE_UP: AtomicU32 = AtomicU32::new(0);
static SWALLOW_NEXT_MOUSE_UP_DEADLINE_MS: AtomicU64 = AtomicU64::new(0);
static LAST_MOUSE_DOWN_KIND: AtomicU32 = AtomicU32::new(0);
static LAST_MOUSE_DOWN_X: AtomicI32 = AtomicI32::new(0);
static LAST_MOUSE_DOWN_Y: AtomicI32 = AtomicI32::new(0);
static HOOK_CLOCK: OnceLock<Instant> = OnceLock::new();

#[inline]
fn hook_now_ms() -> u64 {
    HOOK_CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u64
}

#[inline]
const fn pack_point(x: i32, y: i32) -> i64 {
    ((x as u32 as u64) | ((y as u32 as u64) << 32)) as i64
}

#[inline]
const fn unpack_point(packed: i64) -> (i32, i32) {
    let raw = packed as u64;
    let x = (raw & 0xFFFF_FFFF) as u32 as i32;
    let y = (raw >> 32) as u32 as i32;
    (x, y)
}

/// Reads and clears the latest coalesced cursor coordinates produced by `WH_MOUSE_LL` during an
/// active modifier+drag/resize session (prevents bounded channel overflow on 1000–8000 Hz mice).
#[inline]
pub fn take_snap_drag_pos() -> Option<(i32, i32)> {
    if SNAP_DRAG_DIRTY.swap(false, Ordering::AcqRel) {
        Some(unpack_point(SNAP_DRAG_LAST_POS.load(Ordering::Acquire)))
    } else {
        None
    }
}

/// Clears any in-flight WindowSnap drag/resize hook state cleanly.
#[inline]
pub fn clear_snap_drag_state() {
    SNAP_DRAG_ACTIVE.store(false, Ordering::Release);
    SNAP_DRAG_BUTTON_UP_MSG.store(0, Ordering::Relaxed);
    SNAP_DRAG_DIRTY.store(false, Ordering::Relaxed);
    SNAP_DRAG_DEADLINE_MS.store(0, Ordering::Relaxed);
}

/// Clears any in-flight WindowSnap drag/resize hook state and notifies the worker thread
/// to immediately drop any active `DragResizeSession` (and its `SnapCache`).
pub fn abort_snap_drag() {
    let was_active = SNAP_DRAG_ACTIVE.swap(false, Ordering::AcqRel);
    SNAP_DRAG_BUTTON_UP_MSG.store(0, Ordering::Relaxed);
    SNAP_DRAG_DIRTY.store(false, Ordering::Relaxed);
    SNAP_DRAG_DEADLINE_MS.store(0, Ordering::Relaxed);
    if was_active {
        if let Some(tx) = HOOK_EVENT_SENDER.get() {
            let _ = tx.try_send(HookEvent::SnapDragEnd { final_pos: None });
        }
    }
}

#[inline]
pub fn set_screenshot_native_hotkey_mask(mask: u16) {
    SCREENSHOT_NATIVE_HOTKEY_MASK.store(mask, Ordering::Release);
}

#[inline]
pub fn screenshot_native_hotkey_mask() -> u16 {
    SCREENSHOT_NATIVE_HOTKEY_MASK.load(Ordering::Acquire)
}

/// Updates lock-free L1 atomic tables read by `WH_MOUSE_LL` and `WH_KEYBOARD_LL`.
/// Note: Does NOT mutate `alt_tab` or `window_memory` configs (handled explicitly by `ModuleRegistry`).
pub fn apply_config_to_hooks(cfg: &AppConfig) {
    let transfer_on = cfg.effective_middle_click_transfer();
    let opacity_on = cfg.effective_wheel_opacity();
    let t_packed = cfg.parsed_transfer_trigger().pack();
    let u_packed = cfg.parsed_opacity_up_trigger().pack();
    let d_packed = cfg.parsed_opacity_down_trigger().pack();
    ENABLE_MIDDLE_CLICK.store(transfer_on, Ordering::Relaxed);
    ENABLE_WHEEL_OPACITY.store(opacity_on, Ordering::Relaxed);
    FREE_CURSOR_INTERVAL_MS.store(
        cfg.free_cursor_interval_ms.clamp(8, 250),
        Ordering::Relaxed,
    );
    TRANSFER_TRIGGER.store(t_packed, Ordering::Relaxed);
    OPACITY_UP_TRIGGER.store(u_packed, Ordering::Relaxed);
    OPACITY_DOWN_TRIGGER.store(d_packed, Ordering::Relaxed);
    let has_kb_titlebar = (transfer_on && (t_packed >> 24) == 8)
        || (opacity_on && ((u_packed >> 24) == 8 || (d_packed >> 24) == 8));
    HAS_KB_TITLEBAR_TRIGGER.store(has_kb_titlebar, Ordering::Release);

    let snap_mouse_on = cfg.window_snap_needs_mouse_hook();
    SNAP_MODULE_ENABLED.store(snap_mouse_on, Ordering::Release);
    SNAP_MODIFIER_MASK.store(cfg.window_snap_modifier.to_mod_mask(), Ordering::Relaxed);
    SNAP_LMB_ACTION.store(cfg.window_snap_lmb_action.to_u8(), Ordering::Relaxed);
    SNAP_RMB_ACTION.store(cfg.window_snap_rmb_action.to_u8(), Ordering::Relaxed);
    SNAP_MMB_ACTION.store(cfg.window_snap_mmb_action.to_u8(), Ordering::Relaxed);
    SNAP_X1_ACTION.store(cfg.window_snap_x1_action.to_u8(), Ordering::Relaxed);
    SNAP_X2_ACTION.store(cfg.window_snap_x2_action.to_u8(), Ordering::Relaxed);
    if !snap_mouse_on {
        abort_snap_drag();
    }

    let native_shot_mask = SCREENSHOT_NATIVE_HOTKEY_MASK.load(Ordering::Acquire);
    let mut vk_mask = [0u64; 4];
    for action in CommandAction::ALL {
        let handled_natively = action
            .screenshot_bit()
            .map(|bit| (native_shot_mask & bit) != 0)
            .unwrap_or(false);
        let packed = if !handled_natively && cfg.is_hotkey_action_enabled(action) {
            cfg.hotkey_for_action(action)
                .map(|b| b.pack())
                .unwrap_or(0)
        } else {
            0
        };
        if packed != 0 {
            let vk = (packed & 0xFFFF) as u16;
            if vk < 256 {
                vk_mask[(vk >> 6) as usize] |= 1u64 << (vk & 63);
            }
        }
        HOTKEY_TABLE[action.index()].store(packed, Ordering::Relaxed);
    }
    for (slot, bits) in HOTKEY_VK_MASK.iter().zip(vk_mask.iter()) {
        slot.store(*bits, Ordering::Release);
    }

    let chord_prefix = if cfg.enable_hotkeys && cfg.enable_hotkey_chords {
        cfg.parsed_chord_prefix().map(|b| b.pack()).unwrap_or(0)
    } else {
        0
    };
    let mut has_any_chord = false;
    for action in CommandAction::ALL {
        let packed = if chord_prefix != 0 && cfg.is_hotkey_action_enabled(action) {
            cfg.chord_key_for_action(action)
                .map(|b| b.pack())
                .filter(|&p| p != chord_prefix)
                .unwrap_or(0)
        } else {
            0
        };
        if packed != 0 {
            has_any_chord = true;
        }
        CHORD_TABLE[action.index()].store(packed, Ordering::Relaxed);
    }
    let chords_on = chord_prefix != 0 && has_any_chord;
    let prev_prefix = CHORD_PREFIX_PACKED.swap(chord_prefix, Ordering::Relaxed);
    CHORD_TIMEOUT_MS.store(cfg.chord_timeout_ms.clamp(500, 5000) as u64, Ordering::Relaxed);
    CHORD_ENABLED.store(chords_on, Ordering::Release);
    if !chords_on || prev_prefix != chord_prefix {
        disarm_chord_and_notify();
    }
}

#[inline]
pub fn is_chord_armed() -> bool {
    CHORD_ARMED.load(Ordering::Acquire) && hook_now_ms() <= CHORD_DEADLINE_MS.load(Ordering::Relaxed)
}

#[inline]
pub fn disarm_chord() {
    CHORD_ARMED.store(false, Ordering::Release);
    CHORD_DEADLINE_MS.store(0, Ordering::Relaxed);
}

#[inline]
fn disarm_chord_and_notify() {
    if CHORD_ARMED.swap(false, Ordering::AcqRel) {
        CHORD_DEADLINE_MS.store(0, Ordering::Relaxed);
        if let Some(tx) = HOOK_EVENT_SENDER.get() {
            let _ = tx.try_send(HookEvent::ChordDisarmed);
        }
    }
}

#[inline]
pub fn free_cursor_interval_ms() -> u64 {
    FREE_CURSOR_INTERVAL_MS.load(Ordering::Relaxed).clamp(8, 250)
}

#[inline]
pub fn is_transfer_enabled() -> bool {
    ENABLE_MIDDLE_CLICK.load(Ordering::Relaxed)
}

#[inline]
pub fn is_opacity_enabled() -> bool {
    ENABLE_WHEEL_OPACITY.load(Ordering::Relaxed)
}

pub fn begin_input_capture(kind: InputCaptureKind) {
    let mode = match kind {
        InputCaptureKind::Hotkey => CAPTURE_MODE_HOTKEY,
        InputCaptureKind::Trigger => CAPTURE_MODE_TRIGGER,
    };
    CAPTURE_MODE.store(mode, Ordering::SeqCst);
}

pub fn cancel_input_capture() {
    CAPTURE_MODE.store(CAPTURE_MODE_NONE, Ordering::SeqCst);
    SWALLOW_NEXT_MOUSE_UP.store(0, Ordering::Relaxed);
}

/// Manages a dedicated pure-pump thread (`easilith-llhooks`) that exclusively runs
/// `GetMessageW` and `SetWindowsHookExW`/`UnhookWindowsHookEx` with zero disk I/O,
/// zero process spawning, and zero blocking calls, eliminating any risk of Windows
/// silently detaching low-level input hooks under `LowLevelHooksTimeout`.
pub struct HookManager {
    pump_thread_id: u32,
    pump_handle: Option<JoinHandle<()>>,
    reconcile_gen: u64,
    reconcile_ack: Arc<(Mutex<u64>, Condvar)>,
}

impl HookManager {
    pub fn new(
        sender: Sender<HookEvent>,
        daemon_hwnd: HWND,
        cfg: &AppConfig,
    ) -> windows::core::Result<Self> {
        let _ = HOOK_EVENT_SENDER.set(sender);
        CAPTURE_DAEMON_HWND.store(daemon_hwnd.0 as isize, Ordering::SeqCst);
        apply_config_to_hooks(cfg);

        let capture_mode = CAPTURE_MODE.load(Ordering::Acquire);
        let native_shot_mask = SCREENSHOT_NATIVE_HOTKEY_MASK.load(Ordering::Acquire);
        WANT_MOUSE_HOOK.store(
            cfg.needs_mouse_hook() || capture_mode == CAPTURE_MODE_TRIGGER,
            Ordering::Release,
        );
        WANT_KEYBOARD_HOOK.store(
            cfg.needs_keyboard_hook_for_mask(native_shot_mask) || capture_mode != CAPTURE_MODE_NONE,
            Ordering::Release,
        );

        let reconcile_ack = Arc::new((Mutex::new(0u64), Condvar::new()));
        let worker_ack = Arc::clone(&reconcile_ack);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<u32>(1);
        let pump_handle = thread::Builder::new()
            .name("easilith-llhooks".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                run_ll_hook_pump_thread(ready_tx, worker_ack);
            })
            .ok();

        let pump_thread_id = ready_rx.recv().unwrap_or(0);

        Ok(Self {
            pump_thread_id,
            pump_handle,
            reconcile_gen: 0,
            reconcile_ack,
        })
    }

    /// Signals the dedicated `easilith-llhooks` thread to install or unhook `WH_MOUSE_LL`
    /// and `WH_KEYBOARD_LL` independently based on active modules and interactive capture state,
    /// waiting briefly (<= 50 ms) for completion so caller state & RAM trimming observe true hook status.
    pub fn reconcile(&mut self, cfg: &AppConfig) -> windows::core::Result<()> {
        self.send_pump_command(cfg, WM_APP_RECONCILE_HOOKS)
    }

    /// Signals the dedicated `easilith-llhooks` thread to atomically re-install active low-level
    /// hooks (installing fresh handles before unhooking the old ones) so Easilith sits at the top
    /// of the Win32 LIFO hook chain after Windows logon / Shell initialization.
    pub fn reinstall(&mut self, cfg: &AppConfig) -> windows::core::Result<()> {
        self.send_pump_command(cfg, WM_APP_REINSTALL_HOOKS)
    }

    fn send_pump_command(&mut self, cfg: &AppConfig, message: u32) -> windows::core::Result<()> {
        let capture_mode = CAPTURE_MODE.load(Ordering::Acquire);
        let native_shot_mask = SCREENSHOT_NATIVE_HOTKEY_MASK.load(Ordering::Acquire);
        let want_mouse = cfg.needs_mouse_hook() || capture_mode == CAPTURE_MODE_TRIGGER;
        let want_keyboard =
            cfg.needs_keyboard_hook_for_mask(native_shot_mask) || capture_mode != CAPTURE_MODE_NONE;

        WANT_MOUSE_HOOK.store(want_mouse, Ordering::Release);
        WANT_KEYBOARD_HOOK.store(want_keyboard, Ordering::Release);

        if self.pump_thread_id != 0 {
            self.reconcile_gen = self.reconcile_gen.wrapping_add(1);
            let target_gen = self.reconcile_gen;
            // SAFETY: The pump thread initialized its Win32 message queue prior to signaling `ready_tx`
            // and never enters modal window loops because it owns zero windows and performs zero I/O.
            let posted = unsafe {
                PostThreadMessageW(
                    self.pump_thread_id,
                    message,
                    WPARAM(target_gen as usize),
                    LPARAM(0),
                )
                .is_ok()
            };
            if posted {
                let (lock, cvar) = &*self.reconcile_ack;
                if let Ok(mut ack) = lock.lock() {
                    let deadline = Instant::now() + Duration::from_millis(50);
                    while *ack < target_gen {
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        match cvar.wait_timeout(ack, rem) {
                            Ok((guard, _)) => ack = guard,
                            Err(_) => break,
                        }
                    }
                }
            }
        }

        Ok(())
    }

    #[inline]
    pub fn is_mouse_hook_installed(&self) -> bool {
        MOUSE_HOOK_INSTALLED.load(Ordering::Acquire)
    }

    #[inline]
    pub fn is_keyboard_hook_installed(&self) -> bool {
        KEYBOARD_HOOK_INSTALLED.load(Ordering::Acquire)
    }
}

impl Drop for HookManager {
    fn drop(&mut self) {
        cancel_input_capture();
        WANT_MOUSE_HOOK.store(false, Ordering::Release);
        WANT_KEYBOARD_HOOK.store(false, Ordering::Release);
        if self.pump_thread_id != 0 {
            // SAFETY: Posts WM_QUIT to terminate the dedicated pure-pump thread cleanly.
            unsafe {
                let _ = PostThreadMessageW(self.pump_thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.pump_handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_ll_hook_pump_thread(
    ready_tx: mpsc::SyncSender<u32>,
    reconcile_ack: Arc<(Mutex<u64>, Condvar)>,
) {
    // SAFETY: Dedicated Win32 pure message-pump thread for low-level input hooks.
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_NOREMOVE);

        let tid = GetCurrentThreadId();
        let mut mouse_hook: Option<HHOOK> = None;
        let mut keyboard_hook: Option<HHOOK> = None;

        reconcile_hooks_on_pump_thread(&mut mouse_hook, &mut keyboard_hook);
        let _ = ready_tx.send(tid);

        // Check `.0 > 0` (NOT `.as_bool()`) because GetMessageW returns -1 on error.
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            if msg.message == WM_APP_RECONCILE_HOOKS || msg.message == WM_APP_REINSTALL_HOOKS {
                if msg.message == WM_APP_REINSTALL_HOOKS {
                    reinstall_hooks_on_pump_thread(&mut mouse_hook, &mut keyboard_hook);
                } else {
                    reconcile_hooks_on_pump_thread(&mut mouse_hook, &mut keyboard_hook);
                }
                let ack_gen = msg.wParam.0 as u64;
                let (lock, cvar) = &*reconcile_ack;
                if let Ok(mut guard) = lock.lock() {
                    if ack_gen > *guard {
                        *guard = ack_gen;
                    }
                    cvar.notify_all();
                }
            }
        }

        if let Some(hk) = mouse_hook.take() {
            if !hk.is_invalid() {
                let _ = UnhookWindowsHookEx(hk);
            }
        }
        if let Some(hk) = keyboard_hook.take() {
            if !hk.is_invalid() {
                let _ = UnhookWindowsHookEx(hk);
            }
        }
        MOUSE_HOOK_INSTALLED.store(false, Ordering::Release);
        KEYBOARD_HOOK_INSTALLED.store(false, Ordering::Release);
    }
}

unsafe fn reconcile_hooks_on_pump_thread(
    mouse_hook: &mut Option<HHOOK>,
    keyboard_hook: &mut Option<HHOOK>,
) {
    let want_mouse = WANT_MOUSE_HOOK.load(Ordering::Acquire);
    let want_keyboard = WANT_KEYBOARD_HOOK.load(Ordering::Acquire);

    let hmod = match GetModuleHandleW(None) {
        Ok(m) => m,
        Err(err) => {
            crate::diag_log::log_error("hooks", format!("GetModuleHandleW failed: {}", err));
            return;
        }
    };
    let hinstance = HINSTANCE(hmod.0);

    if want_mouse && mouse_hook.is_none() {
        match SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), hinstance, 0) {
            Ok(hk) => {
                *mouse_hook = Some(hk);
            }
            Err(err) => {
                crate::diag_log::log_error(
                    "hooks",
                    format!("SetWindowsHookExW(WH_MOUSE_LL) failed: {}", err),
                );
            }
        }
    } else if !want_mouse {
        if let Some(hk) = mouse_hook.take() {
            if !hk.is_invalid() {
                let _ = UnhookWindowsHookEx(hk);
            }
            SWALLOW_NEXT_MOUSE_UP.store(0, Ordering::Relaxed);
            LAST_MOUSE_DOWN_KIND.store(0, Ordering::Relaxed);
            clear_snap_drag_state();
        }
    }

    if want_keyboard && keyboard_hook.is_none() {
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), hinstance, 0) {
            Ok(hk) => {
                *keyboard_hook = Some(hk);
            }
            Err(err) => {
                crate::diag_log::log_error(
                    "hooks",
                    format!("SetWindowsHookExW(WH_KEYBOARD_LL) failed: {}", err),
                );
            }
        }
    } else if !want_keyboard {
        if let Some(hk) = keyboard_hook.take() {
            if !hk.is_invalid() {
                let _ = UnhookWindowsHookEx(hk);
            }
            ACTIVE_HOTKEY_VK.store(0, Ordering::Relaxed);
            SWALLOWED_HOTKEY_VK.store(0, Ordering::Relaxed);
            disarm_chord_and_notify();
        }
    }

    MOUSE_HOOK_INSTALLED.store(mouse_hook.is_some(), Ordering::Release);
    KEYBOARD_HOOK_INSTALLED.store(keyboard_hook.is_some(), Ordering::Release);
}

unsafe fn reinstall_hooks_on_pump_thread(
    mouse_hook: &mut Option<HHOOK>,
    keyboard_hook: &mut Option<HHOOK>,
) {
    let want_mouse = WANT_MOUSE_HOOK.load(Ordering::Acquire);
    let want_keyboard = WANT_KEYBOARD_HOOK.load(Ordering::Acquire);

    let hmod = match GetModuleHandleW(None) {
        Ok(m) => m,
        Err(err) => {
            crate::diag_log::log_error("hooks", format!("GetModuleHandleW failed: {}", err));
            return;
        }
    };
    let hinstance = HINSTANCE(hmod.0);

    if want_mouse {
        match SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), hinstance, 0) {
            Ok(new_hk) => {
                if let Some(old_hk) = mouse_hook.replace(new_hk) {
                    if !old_hk.is_invalid() {
                        let _ = UnhookWindowsHookEx(old_hk);
                    }
                }
            }
            Err(err) => {
                crate::diag_log::log_error(
                    "hooks",
                    format!("Reinstall WH_MOUSE_LL failed: {}", err),
                );
            }
        }
    } else if let Some(hk) = mouse_hook.take() {
        if !hk.is_invalid() {
            let _ = UnhookWindowsHookEx(hk);
        }
        SWALLOW_NEXT_MOUSE_UP.store(0, Ordering::Relaxed);
        LAST_MOUSE_DOWN_KIND.store(0, Ordering::Relaxed);
        clear_snap_drag_state();
    }

    if want_keyboard {
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), hinstance, 0) {
            Ok(new_hk) => {
                if let Some(old_hk) = keyboard_hook.replace(new_hk) {
                    if !old_hk.is_invalid() {
                        let _ = UnhookWindowsHookEx(old_hk);
                    }
                }
            }
            Err(err) => {
                crate::diag_log::log_error(
                    "hooks",
                    format!("Reinstall WH_KEYBOARD_LL failed: {}", err),
                );
            }
        }
    } else if let Some(hk) = keyboard_hook.take() {
        if !hk.is_invalid() {
            let _ = UnhookWindowsHookEx(hk);
        }
        ACTIVE_HOTKEY_VK.store(0, Ordering::Relaxed);
        SWALLOWED_HOTKEY_VK.store(0, Ordering::Relaxed);
        disarm_chord_and_notify();
    }

    MOUSE_HOOK_INSTALLED.store(mouse_hook.is_some(), Ordering::Release);
    KEYBOARD_HOOK_INSTALLED.store(keyboard_hook.is_some(), Ordering::Release);
}

/// `WH_MOUSE_LL` callback.
/// Zero allocations, zero blocking calls, lazy modifier queries, bounded channel `try_send`.
unsafe extern "system" fn low_level_mouse_proc(
    ncode: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if ncode == HC_ACTION as i32 && lparam.0 != 0 {
        let msg = wparam.0 as u32;
        let mouse_info = &*(lparam.0 as *const MSLLHOOKSTRUCT);

        // Ultra-fast dedicated path for 1000–8000 Hz WM_MOUSEMOVE events:
        // avoids button-swallow, capture-mode, and click-trigger atomic loads on every move.
        if msg == WM_MOUSEMOVE {
            if SNAP_DRAG_ACTIVE.load(Ordering::Acquire) {
                SNAP_DRAG_LAST_POS
                    .store(pack_point(mouse_info.pt.x, mouse_info.pt.y), Ordering::Release);
                if !SNAP_DRAG_DIRTY.swap(true, Ordering::AcqRel) {
                    SNAP_DRAG_DEADLINE_MS
                        .store(hook_now_ms() + SNAP_DRAG_IDLE_TIMEOUT_MS, Ordering::Relaxed);
                    let sent = HOOK_EVENT_SENDER
                        .get()
                        .map(|tx| tx.try_send(HookEvent::SnapDragUpdate).is_ok())
                        .unwrap_or(false);
                    if !sent {
                        SNAP_DRAG_DIRTY.store(false, Ordering::Release);
                    }
                }
            } else if crate::cursor_guard::edge_smoothing_needs_mouse_hook()
                && (mouse_info.flags & 0x03) == 0
                && CAPTURE_MODE.load(Ordering::Acquire) == CAPTURE_MODE_NONE
                && !alt_tab::is_custom_overlay_active()
                && !alt_tab::is_session_armed()
            {
                if let Some((wx, wy)) = crate::cursor_guard::check_edge_warp(
                    mouse_info.pt.x,
                    mouse_info.pt.y,
                    hook_now_ms,
                ) {
                    if let Some(tx) = HOOK_EVENT_SENDER.get() {
                        let _ = tx.try_send(HookEvent::WarpCursor { x: wx, y: wy });
                    }
                }
            }
            crate::secondary_taskbar::on_mouse_hook_event(msg, mouse_info.pt.x, mouse_info.pt.y);
            return CallNextHookEx(HHOOK::default(), ncode, wparam, lparam);
        }

        let swallow = SWALLOW_NEXT_MOUSE_UP.load(Ordering::Relaxed);
        if swallow != 0 {
            let now = hook_now_ms();
            let matching_down = match swallow {
                WM_LBUTTONUP => WM_LBUTTONDOWN,
                WM_RBUTTONUP => WM_RBUTTONDOWN,
                WM_MBUTTONUP => WM_MBUTTONDOWN,
                WM_XBUTTONUP => WM_XBUTTONDOWN,
                _ => 0,
            };
            if msg == swallow {
                SWALLOW_NEXT_MOUSE_UP.store(0, Ordering::Relaxed);
                if now <= SWALLOW_NEXT_MOUSE_UP_DEADLINE_MS.load(Ordering::Relaxed) {
                    return LRESULT(1);
                }
            } else if (matching_down != 0 && msg == matching_down)
                || now > SWALLOW_NEXT_MOUSE_UP_DEADLINE_MS.load(Ordering::Relaxed)
            {
                SWALLOW_NEXT_MOUSE_UP.store(0, Ordering::Relaxed);
            }
        }

        if SNAP_DRAG_ACTIVE.load(Ordering::Acquire) {
            let up_msg = SNAP_DRAG_BUTTON_UP_MSG.load(Ordering::Relaxed);
            if up_msg != 0 && msg == up_msg {
                let end_pos = (mouse_info.pt.x, mouse_info.pt.y);
                clear_snap_drag_state();
                if let Some(tx) = HOOK_EVENT_SENDER.get() {
                    let _ = tx.try_send(HookEvent::SnapDragEnd {
                        final_pos: Some(end_pos),
                    });
                }
                return LRESULT(1);
            } else if hook_now_ms() > SNAP_DRAG_DEADLINE_MS.load(Ordering::Relaxed) {
                clear_snap_drag_state();
                if let Some(tx) = HOOK_EVENT_SENDER.get() {
                    let _ = tx.try_send(HookEvent::SnapDragEnd { final_pos: None });
                }
            }
        }

        // Interactive trigger capture: filter msg BEFORE querying GetAsyncKeyState so WM_MOUSEMOVE is O(1).
        if CAPTURE_MODE.load(Ordering::Acquire) == CAPTURE_MODE_TRIGGER
            && matches!(
                msg,
                WM_MBUTTONDOWN | WM_RBUTTONDOWN | WM_LBUTTONDOWN | WM_XBUTTONDOWN | WM_MOUSEWHEEL
            )
        {
            let modifiers = current_modifiers();
            let (captured_input, swallow_up) = match msg {
                WM_MBUTTONDOWN => (Some(TriggerInput::MouseMiddle), WM_MBUTTONUP),
                WM_RBUTTONDOWN => (Some(TriggerInput::MouseRight), WM_RBUTTONUP),
                WM_LBUTTONDOWN if modifiers != 0 => (Some(TriggerInput::MouseLeft), WM_LBUTTONUP),
                WM_XBUTTONDOWN => match (mouse_info.mouseData >> 16) & 0xFFFF {
                    1 => (Some(TriggerInput::MouseX1), WM_XBUTTONUP),
                    2 => (Some(TriggerInput::MouseX2), WM_XBUTTONUP),
                    _ => (None, 0),
                },
                WM_MOUSEWHEEL => {
                    let delta = ((mouse_info.mouseData >> 16) & 0xFFFF) as i16;
                    if delta > 0 {
                        (Some(TriggerInput::WheelUp), 0)
                    } else if delta < 0 {
                        (Some(TriggerInput::WheelDown), 0)
                    } else {
                        (None, 0)
                    }
                }
                _ => (None, 0),
            };

            if let Some(input) = captured_input {
                if CAPTURE_MODE.swap(CAPTURE_MODE_NONE, Ordering::SeqCst) == CAPTURE_MODE_TRIGGER {
                    if swallow_up != 0 {
                        SWALLOW_NEXT_MOUSE_UP_DEADLINE_MS
                            .store(hook_now_ms() + SWALLOW_TIMEOUT_MS, Ordering::Relaxed);
                        SWALLOW_NEXT_MOUSE_UP.store(swallow_up, Ordering::Relaxed);
                    }
                    let daemon_hwnd = CAPTURE_DAEMON_HWND.load(Ordering::Acquire);
                    if daemon_hwnd != 0 {
                        let packed = TitlebarTrigger::new(modifiers, input).pack();
                        let _ = PostMessageW(
                            HWND(daemon_hwnd as *mut _),
                            WM_APP_CAPTURED_TRIGGER,
                            WPARAM(packed as usize),
                            LPARAM(0),
                        );
                    }
                    return LRESULT(1);
                }
            }
        }

        // WindowSnap modifier + mouse button interception (O(1) skip on WM_MOUSEMOVE / wheel).
        if SNAP_MODULE_ENABLED.load(Ordering::Acquire)
            && !SNAP_DRAG_ACTIVE.load(Ordering::Acquire)
            && CAPTURE_MODE.load(Ordering::Acquire) == CAPTURE_MODE_NONE
            && !alt_tab::is_custom_overlay_active()
            && !alt_tab::is_session_armed()
            && matches!(
                msg,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
            )
        {
            let (action_u8, up_msg) = match msg {
                WM_LBUTTONDOWN => (SNAP_LMB_ACTION.load(Ordering::Relaxed), WM_LBUTTONUP),
                WM_RBUTTONDOWN => (SNAP_RMB_ACTION.load(Ordering::Relaxed), WM_RBUTTONUP),
                WM_MBUTTONDOWN => (SNAP_MMB_ACTION.load(Ordering::Relaxed), WM_MBUTTONUP),
                WM_XBUTTONDOWN => match (mouse_info.mouseData >> 16) & 0xFFFF {
                    1 => (SNAP_X1_ACTION.load(Ordering::Relaxed), WM_XBUTTONUP),
                    2 => (SNAP_X2_ACTION.load(Ordering::Relaxed), WM_XBUTTONUP),
                    _ => (0, 0),
                },
                _ => (0, 0),
            };

            if action_u8 != SnapMouseAction::None.to_u8() && up_msg != 0 {
                let req_mask = SNAP_MODIFIER_MASK.load(Ordering::Relaxed);
                let modifiers = current_modifiers();
                // Allow Shift alongside modifier (used for temporary AutoSnap bypass while dragging).
                if req_mask != 0 && (modifiers & !MOD_SHIFT) == req_mask {
                    if (req_mask & MOD_WIN) != 0 {
                        if let Some(tx) = HOOK_EVENT_SENDER.get() {
                            let _ = tx.try_send(HookEvent::MaskWinKey);
                        }
                    }
                    let is_drag_op = action_u8 == SnapMouseAction::DragWindow.to_u8()
                        || action_u8 == SnapMouseAction::ResizeWindow.to_u8();
                    if is_drag_op {
                        SNAP_DRAG_LAST_POS.store(
                            pack_point(mouse_info.pt.x, mouse_info.pt.y),
                            Ordering::Release,
                        );
                        SNAP_DRAG_BUTTON_UP_MSG.store(up_msg, Ordering::Relaxed);
                        SNAP_DRAG_DIRTY.store(false, Ordering::Relaxed);
                        SNAP_DRAG_DEADLINE_MS.store(
                            hook_now_ms() + SNAP_DRAG_IDLE_TIMEOUT_MS,
                            Ordering::Relaxed,
                        );
                        SNAP_DRAG_ACTIVE.store(true, Ordering::Release);
                    } else {
                        SWALLOW_NEXT_MOUSE_UP_DEADLINE_MS
                            .store(hook_now_ms() + SWALLOW_TIMEOUT_MS, Ordering::Relaxed);
                        SWALLOW_NEXT_MOUSE_UP.store(up_msg, Ordering::Relaxed);
                    }
                    if let Some(tx) = HOOK_EVENT_SENDER.get() {
                        if tx
                            .try_send(HookEvent::SnapMouseDown {
                                action: action_u8,
                                x: mouse_info.pt.x,
                                y: mouse_info.pt.y,
                            })
                            .is_ok()
                        {
                            return LRESULT(1);
                        }
                    }
                    // Channel unavailable or full: roll back armed state and pass the click through.
                    if is_drag_op {
                        clear_snap_drag_state();
                    } else {
                        SWALLOW_NEXT_MOUSE_UP.store(0, Ordering::Relaxed);
                    }
                }
            }
        }

        let transfer_on = ENABLE_MIDDLE_CLICK.load(Ordering::Relaxed);
        let opacity_on = ENABLE_WHEEL_OPACITY.load(Ordering::Relaxed);
        if transfer_on || opacity_on {
            let down_input = match msg {
                WM_MBUTTONDOWN => Some(TriggerInput::MouseMiddle),
                WM_RBUTTONDOWN => Some(TriggerInput::MouseRight),
                WM_LBUTTONDOWN => Some(TriggerInput::MouseLeft),
                WM_XBUTTONDOWN => match (mouse_info.mouseData >> 16) & 0xFFFF {
                    1 => Some(TriggerInput::MouseX1),
                    2 => Some(TriggerInput::MouseX2),
                    _ => None,
                },
                _ => None,
            };

            if let Some(input) = down_input {
                let kind_bits = TitlebarTrigger::new(0, input).pack() & 0xFF00_0000;
                let t_slot = if transfer_on {
                    TRANSFER_TRIGGER.load(Ordering::Relaxed)
                } else {
                    0
                };
                let u_slot = if opacity_on {
                    OPACITY_UP_TRIGGER.load(Ordering::Relaxed)
                } else {
                    0
                };
                let d_slot = if opacity_on {
                    OPACITY_DOWN_TRIGGER.load(Ordering::Relaxed)
                } else {
                    0
                };
                if (t_slot & 0xFF00_0000) == kind_bits
                    || (u_slot & 0xFF00_0000) == kind_bits
                    || (d_slot & 0xFF00_0000) == kind_bits
                {
                    LAST_MOUSE_DOWN_X.store(mouse_info.pt.x, Ordering::Relaxed);
                    LAST_MOUSE_DOWN_Y.store(mouse_info.pt.y, Ordering::Relaxed);
                    LAST_MOUSE_DOWN_KIND.store(kind_bits, Ordering::Relaxed);
                }
            } else {
                let (event_input, is_button_release) = match msg {
                    WM_MBUTTONUP => (Some(TriggerInput::MouseMiddle), true),
                    WM_RBUTTONUP => (Some(TriggerInput::MouseRight), true),
                    WM_LBUTTONUP => (Some(TriggerInput::MouseLeft), true),
                    WM_XBUTTONUP => match (mouse_info.mouseData >> 16) & 0xFFFF {
                        1 => (Some(TriggerInput::MouseX1), true),
                        2 => (Some(TriggerInput::MouseX2), true),
                        _ => (None, false),
                    },
                    WM_MOUSEWHEEL => {
                        let delta = ((mouse_info.mouseData >> 16) & 0xFFFF) as i16;
                        if delta > 0 {
                            (Some(TriggerInput::WheelUp), false)
                        } else if delta < 0 {
                            (Some(TriggerInput::WheelDown), false)
                        } else {
                            (None, false)
                        }
                    }
                    _ => (None, false),
                };

                if let Some(input) = event_input {
                    let kind_bits = TitlebarTrigger::new(0, input).pack() & 0xFF00_0000;
                    let t_slot = if transfer_on {
                        TRANSFER_TRIGGER.load(Ordering::Relaxed)
                    } else {
                        0
                    };
                    let u_slot = if opacity_on {
                        OPACITY_UP_TRIGGER.load(Ordering::Relaxed)
                    } else {
                        0
                    };
                    let d_slot = if opacity_on {
                        OPACITY_DOWN_TRIGGER.load(Ordering::Relaxed)
                    } else {
                        0
                    };

                    // Skip GetAsyncKeyState syscalls completely unless a bound trigger uses this input kind.
                    let kind_matches = (t_slot & 0xFF00_0000) == kind_bits
                        || (u_slot & 0xFF00_0000) == kind_bits
                        || (d_slot & 0xFF00_0000) == kind_bits;

                    if kind_matches {
                        let (hit_x, hit_y, is_long_drag) = if is_button_release
                            && LAST_MOUSE_DOWN_KIND.swap(0, Ordering::Relaxed) == kind_bits
                        {
                            let down_x = LAST_MOUSE_DOWN_X.load(Ordering::Relaxed);
                            let down_y = LAST_MOUSE_DOWN_Y.load(Ordering::Relaxed);
                            let dx = mouse_info.pt.x.saturating_sub(down_x).unsigned_abs();
                            let dy = mouse_info.pt.y.saturating_sub(down_y).unsigned_abs();
                            if dx > 48 || dy > 48 {
                                (mouse_info.pt.x, mouse_info.pt.y, true)
                            } else if dx <= 16 && dy <= 16 {
                                // Use press coordinates so slight mouse jitter on release never misses a thin titlebar.
                                (down_x, down_y, false)
                            } else {
                                (mouse_info.pt.x, mouse_info.pt.y, false)
                            }
                        } else {
                            (mouse_info.pt.x, mouse_info.pt.y, false)
                        };

                        if !is_long_drag {
                            let modifiers = current_modifiers();
                            let packed = TitlebarTrigger::new(modifiers, input).pack();

                            if let Some(tx) = HOOK_EVENT_SENDER.get() {
                                if transfer_on && t_slot == packed {
                                    let _ = tx.try_send(HookEvent::TitlebarTransferAt {
                                        x: hit_x,
                                        y: hit_y,
                                    });
                                }
                                if opacity_on {
                                    if u_slot == packed {
                                        let _ = tx.try_send(HookEvent::TitlebarOpacityAt {
                                            x: hit_x,
                                            y: hit_y,
                                            delta: 1,
                                        });
                                    } else if d_slot == packed {
                                        let _ = tx.try_send(HookEvent::TitlebarOpacityAt {
                                            x: hit_x,
                                            y: hit_y,
                                            delta: -1,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        crate::secondary_taskbar::on_mouse_hook_event(msg, mouse_info.pt.x, mouse_info.pt.y);
    }

    CallNextHookEx(HHOOK::default(), ncode, wparam, lparam)
}

/// `WH_KEYBOARD_LL` callback with edge-triggered auto-repeat suppression (`ACTIVE_HOTKEY_VK`),
/// lazy modifier queries (0 syscalls on unbound keys), and interactive key/trigger capture.
unsafe extern "system" fn low_level_keyboard_proc(
    ncode: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if ncode == HC_ACTION as i32 && lparam.0 != 0 {
        let msg = wparam.0 as u32;
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        // Never intercept or latch our own benign Start Menu mask event (`VK_NONAME`).
        if (kb.flags.0 & LLKHF_INJECTED_FLAG) != 0 && kb.dwExtraInfo == EASILITH_WIN_MASK_EXTRA {
            return CallNextHookEx(HHOOK::default(), ncode, wparam, lparam);
        }
        let vk = (kb.vkCode & 0xFFFF) as u16;

        if msg == WM_KEYUP || msg == WM_SYSKEYUP {
            if ACTIVE_HOTKEY_VK.load(Ordering::Relaxed) == vk {
                ACTIVE_HOTKEY_VK.store(0, Ordering::Relaxed);
            }
            if (vk == VK_MENU.0 || vk == VK_LMENU.0 || vk == VK_RMENU.0)
                && (alt_tab::is_custom_overlay_active() || alt_tab::take_session_armed())
            {
                alt_tab::disarm_session();
                alt_tab::post_commit();
            }
            if vk != 0
                && SWALLOWED_HOTKEY_VK
                    .compare_exchange(vk, 0, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
            {
                return LRESULT(1);
            }
        } else if (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN) && !HotkeyBinding::is_modifier_vk(vk)
        {
            if vk == VK_ESCAPE.0 && SNAP_DRAG_ACTIVE.load(Ordering::Acquire) {
                let up_msg = SNAP_DRAG_BUTTON_UP_MSG.load(Ordering::Relaxed);
                clear_snap_drag_state();
                if up_msg != 0 {
                    SWALLOW_NEXT_MOUSE_UP_DEADLINE_MS
                        .store(hook_now_ms() + SWALLOW_TIMEOUT_MS, Ordering::Relaxed);
                    SWALLOW_NEXT_MOUSE_UP.store(up_msg, Ordering::Relaxed);
                }
                if let Some(tx) = HOOK_EVENT_SENDER.get() {
                    let _ = tx.try_send(HookEvent::SnapDragCancel);
                }
                return LRESULT(1);
            }
            // Clear stale hotkey latch if a previous WM_KEYUP was missed (e.g. UAC / elevated focus).
            let latched = ACTIVE_HOTKEY_VK.load(Ordering::Relaxed);
            if latched != 0 && latched != vk && !is_key_pressed(latched) {
                ACTIVE_HOTKEY_VK.store(0, Ordering::Relaxed);
            }
            let swallowed = SWALLOWED_HOTKEY_VK.load(Ordering::Relaxed);
            if swallowed != 0 && swallowed != vk && !is_key_pressed(swallowed) {
                SWALLOWED_HOTKEY_VK.store(0, Ordering::Relaxed);
            }

            // All-Monitors Alt+Tab switcher interception (skipped during Settings capture mode).
            let capture_mode = CAPTURE_MODE.load(Ordering::Acquire);
            if capture_mode == CAPTURE_MODE_NONE {
                let overlay_active = alt_tab::is_custom_overlay_active();
                let mut armed = alt_tab::is_session_armed();
                if !overlay_active && armed && !is_key_pressed(VK_MENU.0) {
                    // Recover immediately if an Alt key-up was missed (e.g. UAC / elevated window).
                    alt_tab::disarm_session();
                    armed = false;
                }
                let alttab_active = overlay_active || armed;
                if alttab_active {
                    disarm_chord_and_notify();
                    if vk == VK_ESCAPE.0 {
                        alt_tab::disarm_session();
                        alt_tab::post_cancel();
                        return LRESULT(1);
                    }
                    if vk == VK_TAB.0 {
                        let dir = if is_key_pressed(VK_SHIFT.0) {
                            alt_tab::ALTTAB_STEP_PREV
                        } else {
                            alt_tab::ALTTAB_STEP_NEXT
                        };
                        let _ = alt_tab::post_step(dir);
                        return LRESULT(1);
                    }
                    if vk == VK_LEFT.0 {
                        let _ = alt_tab::post_step(alt_tab::ALTTAB_STEP_LEFT);
                        return LRESULT(1);
                    }
                    if vk == VK_RIGHT.0 {
                        let _ = alt_tab::post_step(alt_tab::ALTTAB_STEP_RIGHT);
                        return LRESULT(1);
                    }
                    if vk == VK_UP.0 {
                        let _ = alt_tab::post_step(alt_tab::ALTTAB_STEP_UP);
                        return LRESULT(1);
                    }
                    if vk == VK_DOWN.0 {
                        let _ = alt_tab::post_step(alt_tab::ALTTAB_STEP_DOWN);
                        return LRESULT(1);
                    }
                } else if vk == VK_TAB.0
                    && alt_tab::is_all_monitors_mode()
                    && is_key_pressed(VK_MENU.0)
                    && !is_key_pressed(VK_CONTROL.0)
                    && !is_key_pressed(VK_LWIN.0)
                    && !is_key_pressed(VK_RWIN.0)
                {
                    let dir = if is_key_pressed(VK_SHIFT.0) {
                        alt_tab::ALTTAB_STEP_PREV
                    } else {
                        alt_tab::ALTTAB_STEP_NEXT
                    };
                    alt_tab::arm_session();
                    if alt_tab::post_step(dir) {
                        disarm_chord_and_notify();
                        return LRESULT(1);
                    }
                    alt_tab::disarm_session();
                }
            }
            // Route captured key press directly to the daemon control HWND for IPC forwarding.
            if capture_mode != CAPTURE_MODE_NONE {
                disarm_chord_and_notify();
                let claimed = CAPTURE_MODE.swap(CAPTURE_MODE_NONE, Ordering::SeqCst);
                let daemon_hwnd = CAPTURE_DAEMON_HWND.load(Ordering::Acquire);
                if daemon_hwnd != 0 {
                    let modifiers = current_modifiers();
                    if claimed == CAPTURE_MODE_HOTKEY {
                        SWALLOWED_HOTKEY_VK.store(vk, Ordering::Relaxed);
                        let _ = PostMessageW(
                            HWND(daemon_hwnd as *mut _),
                            WM_APP_CAPTURED_HOTKEY,
                            WPARAM(modifiers as usize),
                            LPARAM(vk as isize),
                        );
                        return LRESULT(1);
                    } else if claimed == CAPTURE_MODE_TRIGGER {
                        SWALLOWED_HOTKEY_VK.store(vk, Ordering::Relaxed);
                        let packed = if modifiers == 0 && vk == VK_ESCAPE.0 {
                            0u32
                        } else {
                            TitlebarTrigger::new(modifiers, TriggerInput::Key(vk)).pack()
                        };
                        let _ = PostMessageW(
                            HWND(daemon_hwnd as *mut _),
                            WM_APP_CAPTURED_TRIGGER,
                            WPARAM(packed as usize),
                            LPARAM(0),
                        );
                        return LRESULT(1);
                    }
                }
            }

            // Active prefix-hotkey chord second-step interception (zero allocations, lock-free).
            if CHORD_ARMED.load(Ordering::Acquire) {
                let now = hook_now_ms();
                if now > CHORD_DEADLINE_MS.load(Ordering::Relaxed) {
                    disarm_chord_and_notify();
                } else {
                    let modifiers = current_modifiers();
                    let pressed_packed = HotkeyBinding { modifiers, vk }.pack();
                    let prefix_packed = CHORD_PREFIX_PACKED.load(Ordering::Relaxed);
                    let prefix_vk = (prefix_packed & 0xFFFF) as u16;
                    let prev_vk = ACTIVE_HOTKEY_VK.load(Ordering::Relaxed);
                    let last_time = LAST_HOTKEY_TIME_MS.load(Ordering::Relaxed);
                    if prev_vk == vk
                        && vk == prefix_vk
                        && kb.time.wrapping_sub(last_time) <= 1_200
                    {
                        // Suppress typematic auto-repeat while the prefix key is still held down,
                        // even if modifiers were released slightly before the prefix key.
                        LAST_HOTKEY_TIME_MS.store(kb.time, Ordering::Relaxed);
                        SWALLOWED_HOTKEY_VK.store(vk, Ordering::Relaxed);
                        return LRESULT(1);
                    }

                    disarm_chord_and_notify();

                    if (vk == VK_ESCAPE.0 && modifiers == 0) || pressed_packed == prefix_packed {
                        ACTIVE_HOTKEY_VK.store(vk, Ordering::Relaxed);
                        LAST_HOTKEY_TIME_MS.store(kb.time, Ordering::Relaxed);
                        if pressed_packed == prefix_packed && (modifiers & MOD_WIN) != 0 {
                            if let Some(tx) = HOOK_EVENT_SENDER.get() {
                                let _ = tx.try_send(HookEvent::MaskWinKey);
                            }
                        }
                        SWALLOWED_HOTKEY_VK.store(vk, Ordering::Relaxed);
                        return LRESULT(1);
                    }

                    let mut matched_chord_cmd: Option<CommandAction> = None;
                    for action in CommandAction::ALL {
                        let slot = CHORD_TABLE[action.index()].load(Ordering::Relaxed);
                        if slot != 0 && slot == pressed_packed {
                            matched_chord_cmd = Some(action);
                            break;
                        }
                    }

                    if let Some(action) = matched_chord_cmd {
                        ACTIVE_HOTKEY_VK.store(vk, Ordering::Relaxed);
                        LAST_HOTKEY_TIME_MS.store(kb.time, Ordering::Relaxed);
                        if let Some(tx) = HOOK_EVENT_SENDER.get() {
                            if (modifiers & MOD_WIN) != 0 {
                                let _ = tx.try_send(HookEvent::MaskWinKey);
                            }
                            let _ = tx.try_send(HookEvent::HotkeyCommand(action));
                        }
                        SWALLOWED_HOTKEY_VK.store(vk, Ordering::Relaxed);
                        return LRESULT(1);
                    }
                    // Unmatched second key: disarmed above and passed through normally.
                }
            }

            // Fast O(1) VK bitmap pre-filter before calling GetAsyncKeyState or scanning HOTKEY_TABLE.
            let vk_u32 = vk as u32;
            let hotkey_vk_candidate = hotkey_vk_mask_contains(vk);
            let chord_prefix_packed = if CHORD_ENABLED.load(Ordering::Acquire) {
                CHORD_PREFIX_PACKED.load(Ordering::Relaxed)
            } else {
                0
            };
            let chord_prefix_candidate =
                chord_prefix_packed != 0 && (chord_prefix_packed & 0xFFFF) == vk_u32;

            let (transfer_on, opacity_on, t_slot, u_slot, d_slot, trigger_vk_candidate) =
                if HAS_KB_TITLEBAR_TRIGGER.load(Ordering::Acquire) {
                    let kb_key_mask = (8u32 << 24) | vk_u32;
                    let transfer_on = ENABLE_MIDDLE_CLICK.load(Ordering::Relaxed);
                    let opacity_on = ENABLE_WHEEL_OPACITY.load(Ordering::Relaxed);
                    let t_slot = if transfer_on {
                        TRANSFER_TRIGGER.load(Ordering::Relaxed)
                    } else {
                        0
                    };
                    let u_slot = if opacity_on {
                        OPACITY_UP_TRIGGER.load(Ordering::Relaxed)
                    } else {
                        0
                    };
                    let d_slot = if opacity_on {
                        OPACITY_DOWN_TRIGGER.load(Ordering::Relaxed)
                    } else {
                        0
                    };
                    let matched = (t_slot & 0xFF00_FFFF) == kb_key_mask
                        || (u_slot & 0xFF00_FFFF) == kb_key_mask
                        || (d_slot & 0xFF00_FFFF) == kb_key_mask;
                    (transfer_on, opacity_on, t_slot, u_slot, d_slot, matched)
                } else {
                    (false, false, 0, 0, 0, false)
                };

            if hotkey_vk_candidate || chord_prefix_candidate || trigger_vk_candidate {
                let modifiers = current_modifiers();

                if hotkey_vk_candidate {
                    let pressed_packed = HotkeyBinding { modifiers, vk }.pack();
                    let mut matched_cmd: Option<CommandAction> = None;

                    for action in CommandAction::ALL {
                        let slot_packed = HOTKEY_TABLE[action.index()].load(Ordering::Relaxed);
                        if slot_packed != 0 && slot_packed == pressed_packed {
                            matched_cmd = Some(action);
                            break;
                        }
                    }

                    if let Some(action) = matched_cmd {
                        // Edge-trigger check with stale-latch recovery (>1200 ms exceeds Windows
                        // max typematic repeat delay so a missed WM_KEYUP cannot permanently stick).
                        let prev_vk = ACTIVE_HOTKEY_VK.swap(vk, Ordering::Relaxed);
                        let prev_time = LAST_HOTKEY_TIME_MS.swap(kb.time, Ordering::Relaxed);
                        let stale_latch =
                            prev_vk == vk && kb.time.wrapping_sub(prev_time) > 1_200;
                        if prev_vk != vk || stale_latch {
                            if let Some(tx) = HOOK_EVENT_SENDER.get() {
                                // Suppress Windows Start Menu popup when releasing Win after a swallowed
                                // `Win+<Key>` shortcut (offloaded off the low-level hook thread).
                                if (modifiers & MOD_WIN) != 0 {
                                    let _ = tx.try_send(HookEvent::MaskWinKey);
                                }
                                let _ = tx.try_send(HookEvent::HotkeyCommand(action));
                            }
                        }
                        SWALLOWED_HOTKEY_VK.store(vk, Ordering::Relaxed);
                        return LRESULT(1);
                    }
                }

                if chord_prefix_candidate {
                    let pressed_packed = HotkeyBinding { modifiers, vk }.pack();
                    if pressed_packed == chord_prefix_packed {
                        let prev_vk = ACTIVE_HOTKEY_VK.swap(vk, Ordering::Relaxed);
                        let prev_time = LAST_HOTKEY_TIME_MS.swap(kb.time, Ordering::Relaxed);
                        let stale_latch =
                            prev_vk == vk && kb.time.wrapping_sub(prev_time) > 1_200;
                        if prev_vk != vk || stale_latch {
                            if let Some(tx) = HOOK_EVENT_SENDER.get() {
                                let timeout_ms = CHORD_TIMEOUT_MS.load(Ordering::Relaxed);
                                CHORD_DEADLINE_MS
                                    .store(hook_now_ms() + timeout_ms, Ordering::Relaxed);
                                CHORD_ARMED.store(true, Ordering::Release);
                                if tx
                                    .try_send(HookEvent::ChordArmed {
                                        timeout_ms: timeout_ms as u32,
                                    })
                                    .is_ok()
                                {
                                    if (modifiers & MOD_WIN) != 0 {
                                        let _ = tx.try_send(HookEvent::MaskWinKey);
                                    }
                                } else {
                                    // Do not leave the chord armed invisibly with no HUD or timeout timer.
                                    CHORD_ARMED.store(false, Ordering::Release);
                                    CHORD_DEADLINE_MS.store(0, Ordering::Relaxed);
                                }
                            }
                        }
                        SWALLOWED_HOTKEY_VK.store(vk, Ordering::Relaxed);
                        return LRESULT(1);
                    }
                }

                if trigger_vk_candidate {
                    let kb_trigger = TitlebarTrigger::new(modifiers, TriggerInput::Key(vk)).pack();
                    let transfer_match = transfer_on && t_slot == kb_trigger;
                    let opacity_up_match = opacity_on && u_slot == kb_trigger;
                    let opacity_down_match = opacity_on && d_slot == kb_trigger;

                    if transfer_match || opacity_up_match || opacity_down_match {
                        let mut pt = POINT::default();
                        if GetCursorPos(&mut pt).is_ok() {
                            if let Some(tx) = HOOK_EVENT_SENDER.get() {
                                if transfer_match {
                                    let prev_vk = ACTIVE_HOTKEY_VK.swap(vk, Ordering::Relaxed);
                                    let prev_time =
                                        LAST_HOTKEY_TIME_MS.swap(kb.time, Ordering::Relaxed);
                                    let stale_latch = prev_vk == vk
                                        && kb.time.wrapping_sub(prev_time) > 1_200;
                                    if prev_vk != vk || stale_latch {
                                        let _ = tx.try_send(HookEvent::TitlebarTransferAt {
                                            x: pt.x,
                                            y: pt.y,
                                        });
                                    }
                                }
                                if opacity_up_match {
                                    let _ = tx.try_send(HookEvent::TitlebarOpacityAt {
                                        x: pt.x,
                                        y: pt.y,
                                        delta: 1,
                                    });
                                } else if opacity_down_match {
                                    let _ = tx.try_send(HookEvent::TitlebarOpacityAt {
                                        x: pt.x,
                                        y: pt.y,
                                        delta: -1,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    CallNextHookEx(HHOOK::default(), ncode, wparam, lparam)
}

#[inline]
unsafe fn current_modifiers() -> u8 {
    let mut modifiers = 0u8;
    if is_key_pressed(VK_CONTROL.0)
        || is_key_pressed(VK_LCONTROL.0)
        || is_key_pressed(VK_RCONTROL.0)
    {
        modifiers |= MOD_CTRL;
    }
    if is_key_pressed(VK_MENU.0) || is_key_pressed(VK_LMENU.0) || is_key_pressed(VK_RMENU.0) {
        modifiers |= MOD_ALT;
    }
    if is_key_pressed(VK_SHIFT.0) || is_key_pressed(VK_LSHIFT.0) || is_key_pressed(VK_RSHIFT.0) {
        modifiers |= MOD_SHIFT;
    }
    if is_key_pressed(VK_LWIN.0) || is_key_pressed(VK_RWIN.0) {
        modifiers |= MOD_WIN;
    }
    modifiers
}

#[inline(always)]
unsafe fn is_key_pressed(vk: u16) -> bool {
    (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0
}

/// Injects a single unassigned virtual key-up (`VK_NONAME`, 0xFC) tagged with
/// `EASILITH_WIN_MASK_EXTRA` so Windows Shell clears its solo-Win Start Menu latch
/// without triggering any application shortcut or re-entering Easilith's hook logic.
/// Must be called from the daemon worker thread (never synchronously inside a low-level hook).
pub fn inject_win_key_mask() {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(VK_NONAME_CODE),
                wScan: 0,
                dwFlags: KEYEVENTF_KEYUP,
                time: 0,
                dwExtraInfo: EASILITH_WIN_MASK_EXTRA,
            },
        },
    };
    // SAFETY: Passes a single valid KEYBDINPUT struct to SendInput off the hook thread.
    unsafe {
        let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}
