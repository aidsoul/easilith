use crate::alt_tab::AltTabController;
use crate::app_profiles::{self, AppProfilesController};
use crate::clipboard_history::ClipboardHistoryController;
use crate::config::AppConfig;
use crate::cursor_guard::{CursorGuard, FocusProxyWindow};
use crate::hooks::{self, HookEvent, HookManager};
use crate::hotkeys::{CommandAction, HotkeyBinding};
use crate::image_viewer;
use crate::ipc::{self, ActiveModulesSnapshot};
use crate::launcher::LauncherController;
use crate::screenshots;
use crate::secondary_taskbar::{self, SecondaryTaskbarController};
use crate::ui_common::toast::{notify_background_toast, toast_warning, ToastAction};
use crate::window_memory::{self, WindowMemoryController};
use crate::window_snap::{self, WindowSnapController};
use crossbeam_channel::Sender;
use std::mem::size_of;
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, Ordering},
    Arc, RwLock,
};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_SNAPSHOT;

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn RegisterHotKey(hwnd: isize, id: i32, fs_modifiers: u32, vk: u32) -> i32;
    fn UnregisterHotKey(hwnd: isize, id: i32) -> i32;
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetLastError() -> u32;
}

const SCREENSHOT_HOTKEY_ID_BASE: i32 = 0x5348; // 'SH'
const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;

/// RAII controller for native Win32 `RegisterHotKey` screenshot bindings on `daemon_hwnd`.
/// Any hotkey that fails registration (e.g. already claimed by another app with
/// `ERROR_HOTKEY_ALREADY_REGISTERED`) leaves its bit unset in
/// `hooks::SCREENSHOT_NATIVE_HOTKEY_MASK`, falling back to `WH_KEYBOARD_LL` and recording the
/// conflict so the daemon can surface a background warning toast once.
struct ScreenshotHotkeysController {
    daemon_hwnd: HWND,
    attempted: [(CommandAction, Option<u32>); 9],
    registered: Vec<(i32, CommandAction, u32)>,
    conflicts: Vec<(CommandAction, HotkeyBinding)>,
    native_mask: u16,
}

impl ScreenshotHotkeysController {
    fn register_for_config(daemon_hwnd: HWND, cfg: &AppConfig) -> Self {
        let actions = [
            CommandAction::CaptureRegion,
            CommandAction::CaptureScreen,
            CommandAction::CaptureActiveWindow,
            CommandAction::CapturePin,
            CommandAction::CaptureOcr,
            CommandAction::CaptureQr,
            CommandAction::CaptureScrolling,
            CommandAction::TogglePinClickThrough,
            CommandAction::OpenScreenshotHistory,
        ];
        let attempted = [
            (actions[0], cfg.hotkey_for_action(actions[0]).map(|b| b.pack())),
            (actions[1], cfg.hotkey_for_action(actions[1]).map(|b| b.pack())),
            (actions[2], cfg.hotkey_for_action(actions[2]).map(|b| b.pack())),
            (actions[3], cfg.hotkey_for_action(actions[3]).map(|b| b.pack())),
            (actions[4], cfg.hotkey_for_action(actions[4]).map(|b| b.pack())),
            (actions[5], cfg.hotkey_for_action(actions[5]).map(|b| b.pack())),
            (actions[6], cfg.hotkey_for_action(actions[6]).map(|b| b.pack())),
            (actions[7], cfg.hotkey_for_action(actions[7]).map(|b| b.pack())),
            (actions[8], cfg.hotkey_for_action(actions[8]).map(|b| b.pack())),
        ];
        let mut ctrl = Self {
            daemon_hwnd,
            attempted,
            registered: Vec::with_capacity(9),
            conflicts: Vec::new(),
            native_mask: 0,
        };
        if !cfg.enable_screenshots_module || daemon_hwnd.0.is_null() {
            hooks::set_screenshot_native_hotkey_mask(0);
            return ctrl;
        }

        for (idx, action) in actions.iter().copied().enumerate() {
            let Some(binding) = cfg.hotkey_for_action(action) else {
                continue;
            };
            // Never register `PrintScreen` (`VK_SNAPSHOT`) via `RegisterHotKey`: at Windows logon,
            // `RegisterHotKey` can succeed before `explorer.exe` / Snipping Tool finishes startup,
            // disabling `WH_KEYBOARD_LL` interception before the Shell reclaims PrintScreen.
            // Routing `VK_SNAPSHOT` exclusively through `WH_KEYBOARD_LL` intercepts and swallows
            // both key-down and key-up deterministically in all boot and manual launch scenarios.
            if binding.vk == VK_SNAPSHOT.0 {
                continue;
            }
            let id = SCREENSHOT_HOTKEY_ID_BASE + idx as i32;
            let mods = binding.to_win32_register_modifiers();
            let vk = binding.vk as u32;
            #[cfg(windows)]
            let (ok, err_code) = unsafe {
                let res = RegisterHotKey(daemon_hwnd.0 as isize, id, mods, vk) != 0;
                let err = if res { 0 } else { GetLastError() };
                (res, err)
            };
            #[cfg(not(windows))]
            let (ok, err_code) = (false, 0u32);

            if ok {
                ctrl.registered.push((id, action, binding.pack()));
                if let Some(bit) = action.screenshot_bit() {
                    ctrl.native_mask |= bit;
                }
            } else if err_code == ERROR_HOTKEY_ALREADY_REGISTERED {
                ctrl.conflicts.push((action, binding));
            }
        }
        hooks::set_screenshot_native_hotkey_mask(ctrl.native_mask);
        ctrl
    }

    fn conflict_signature(&self) -> Vec<(u8, u32)> {
        self.conflicts
            .iter()
            .map(|(action, binding)| (*action as u8, binding.pack()))
            .collect()
    }

    fn format_conflict_labels(&self) -> Vec<String> {
        self.conflicts
            .iter()
            .map(|(action, binding)| {
                format!(
                    "{} («{}») — занято другой программой",
                    binding.format_display(),
                    action.display_name()
                )
            })
            .collect()
    }

    fn format_conflict_message(&self) -> Option<String> {
        if self.conflicts.is_empty() {
            return None;
        }
        if self.conflicts.len() == 1 {
            let (action, binding) = self.conflicts[0];
            Some(format!(
                "Комбинация {} («{}») занята другим приложением. Нажмите, чтобы изменить её в настройках.",
                binding.format_display(),
                action.display_name()
            ))
        } else {
            let list: Vec<String> = self
                .conflicts
                .iter()
                .map(|(_, binding)| binding.format_display())
                .collect();
            Some(format!(
                "Глобальные клавиши {} заняты другими приложениями. Нажмите, чтобы изменить их в настройках.",
                list.join(", ")
            ))
        }
    }

    fn matches_config(&self, cfg: &AppConfig) -> bool {
        if !cfg.enable_screenshots_module {
            return false;
        }
        for &(action, prev_packed) in &self.attempted {
            let expected = cfg.hotkey_for_action(action).map(|b| b.pack());
            if expected != prev_packed {
                return false;
            }
        }
        true
    }

    fn action_for_id(&self, id: i32) -> Option<CommandAction> {
        self.registered
            .iter()
            .find(|&&(reg_id, _, _)| reg_id == id)
            .map(|&(_, action, _)| action)
    }
}

impl Drop for ScreenshotHotkeysController {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.daemon_hwnd.0.is_null() {
            unsafe {
                for &(id, _, _) in &self.registered {
                    let _ = UnregisterHotKey(self.daemon_hwnd.0 as isize, id);
                }
            }
        }
        self.registered.clear();
        self.native_mask = 0;
        hooks::set_screenshot_native_hotkey_mask(0);
    }
}

/// Central runtime manager for all dynamically loadable/unloadable daemon modules.
///
/// Any disabled module has its `Option<Handle>` dropped on the spot—stopping OS threads,
/// removing `WH_MOUSE_LL` / `WH_KEYBOARD_LL` / `SetWinEventHook` / `RegisterHotKey` hooks,
/// closing SQLite connections, and destroying helper HWNDs—followed by a working-set trim
/// so disabled modules consume 0% CPU and 0 extra RAM.
pub struct ModuleRegistry {
    daemon_hwnd: HWND,
    hook_manager: HookManager,
    screenshot_hotkeys: Option<ScreenshotHotkeysController>,
    secondary_taskbar: Option<SecondaryTaskbarController>,
    alt_tab: Option<AltTabController>,
    window_memory: Option<WindowMemoryController>,
    window_snap: Option<WindowSnapController>,
    app_profiles: Option<AppProfilesController>,
    clipboard_history: Option<ClipboardHistoryController>,
    launcher: Option<LauncherController>,
    hook_tx: Sender<HookEvent>,
    focus_proxy: Option<FocusProxyWindow>,
    proxy_hwnd_atomic: Arc<AtomicIsize>,
    last_reported_hotkey_conflicts: Vec<(u8, u32)>,
}

/// Deferred Win32 cleanup returned by [`ModuleRegistry::reconcile`].
/// Call [`ReconcileSideEffects::finish`] strictly AFTER dropping any `RefCell` borrow on
/// `ModuleRegistry` / `DAEMON_RUNTIME` so synchronous `DestroyWindow` messages cannot re-enter.
#[must_use]
#[derive(Default)]
pub struct ReconcileSideEffects {
    removed_focus_proxy: Option<FocusProxyWindow>,
    close_snap_menu: bool,
    trim_working_set: bool,
}

impl ReconcileSideEffects {
    pub fn finish(self) {
        drop(self.removed_focus_proxy);
        if self.close_snap_menu {
            window_snap::close_open_menu();
        }
        if self.trim_working_set {
            ipc::trim_process_working_set();
        }
    }
}

impl ModuleRegistry {
    pub fn start(
        hook_tx: Sender<HookEvent>,
        daemon_hwnd: HWND,
        shared_cfg: Arc<RwLock<AppConfig>>,
    ) -> windows::core::Result<Self> {
        let initial_cfg = shared_cfg
            .read()
            .map(|c| c.clone())
            .unwrap_or_default();

        let screenshot_hotkeys = if initial_cfg.enable_screenshots_module {
            Some(ScreenshotHotkeysController::register_for_config(
                daemon_hwnd,
                &initial_cfg,
            ))
        } else {
            hooks::set_screenshot_native_hotkey_mask(0);
            None
        };

        crate::cursor_guard::sync_edge_smoothing_config(initial_cfg.enable_cursor_edge_smoothing);
        crate::cursor_guard::refresh_monitor_edges();
        hooks::apply_config_to_hooks(&initial_cfg);
        crate::alt_tab::sync_alt_tab_config(&initial_cfg);
        crate::window_memory::sync_window_memory_config(&initial_cfg);
        window_snap::sync_window_snap_config(&initial_cfg);

        let secondary_taskbar = if initial_cfg.enable_secondary_taskbar_fade {
            SecondaryTaskbarController::start(
                initial_cfg.secondary_taskbar_idle_alpha,
                initial_cfg.secondary_taskbar_leave_delay_ms,
                initial_cfg.secondary_taskbar_monitor_mode,
                &initial_cfg.secondary_taskbar_monitor_id,
                daemon_hwnd,
            )
            .ok()
        } else {
            None
        };
        let hook_manager = HookManager::new(hook_tx.clone(), daemon_hwnd, &initial_cfg)?;
        let alt_tab = if initial_cfg.needs_alt_tab_controller() {
            AltTabController::start(Arc::clone(&shared_cfg)).ok()
        } else {
            None
        };
        let window_memory = if initial_cfg.needs_window_memory_controller() {
            WindowMemoryController::start(Arc::clone(&shared_cfg)).ok()
        } else {
            None
        };
        let window_snap = if initial_cfg.needs_window_snap_controller() {
            WindowSnapController::start()
        } else {
            None
        };
        app_profiles::set_enabled(initial_cfg.enable_app_profiles_module);
        let app_profiles = if initial_cfg.needs_app_profiles_controller() {
            AppProfilesController::start(hook_tx.clone())
        } else {
            None
        };
        let clipboard_history = if initial_cfg.enable_clipboard_history {
            ClipboardHistoryController::start(&initial_cfg)
        } else {
            None
        };
        let initial_clip_store = clipboard_history.as_ref().map(|c| c.store());
        let launcher = if initial_cfg.enable_launcher_module {
            LauncherController::start(&initial_cfg, initial_clip_store)
        } else {
            None
        };
        let mut registry = Self {
            daemon_hwnd,
            hook_manager,
            screenshot_hotkeys,
            secondary_taskbar,
            alt_tab,
            window_memory,
            window_snap,
            app_profiles,
            clipboard_history,
            launcher,
            hook_tx,
            focus_proxy: None,
            proxy_hwnd_atomic: Arc::new(AtomicIsize::new(0)),
            last_reported_hotkey_conflicts: Vec::new(),
        };
        registry.report_hotkey_conflicts_if_changed();
        Ok(registry)
    }

    fn report_hotkey_conflicts_if_changed(&mut self) {
        let Some(ctrl) = self.screenshot_hotkeys.as_ref() else {
            self.last_reported_hotkey_conflicts.clear();
            return;
        };
        let sig = ctrl.conflict_signature();
        if sig.is_empty() {
            self.last_reported_hotkey_conflicts.clear();
            return;
        }
        if sig != self.last_reported_hotkey_conflicts {
            self.last_reported_hotkey_conflicts = sig;
            if let Some(msg) = ctrl.format_conflict_message() {
                notify_background_toast(
                    &toast_warning("Конфликт горячей клавиши", msg)
                        .with_action(ToastAction::OpenSettings),
                );
            }
        }
    }

    pub fn cursor_guard(&self) -> CursorGuard {
        CursorGuard::new(Arc::clone(&self.proxy_hwnd_atomic))
    }

    /// Resolves a native `WM_HOTKEY` ID to its `CommandAction` without invoking Win32 side effects
    /// so the caller can drop any `RefCell` borrow before dispatching screenshot capture.
    pub fn hotkey_action_for_id(&self, id: i32) -> Option<CommandAction> {
        self.screenshot_hotkeys
            .as_ref()
            .and_then(|ctrl| ctrl.action_for_id(id))
    }

    pub fn toggle_launcher(&self) {
        if let Some(ref ctrl) = self.launcher {
            ctrl.toggle_overlay();
        }
    }

    pub fn rebuild_launcher_index(&self) -> usize {
        if let Some(ref ctrl) = self.launcher {
            ctrl.rebuild_index();
            ctrl.indexed_count()
        } else {
            0
        }
    }

    pub fn clear_clipboard_history(&self) -> usize {
        if let Some(ref ctrl) = self.clipboard_history {
            ctrl.clear()
        } else {
            0
        }
    }

    /// Reconciles all dynamic subsystems against the latest `AppConfig`.
    /// Must be called on the daemon's main Win32 UI thread.
    /// Returns [`ReconcileSideEffects`] whose `.finish()` MUST be called after dropping any
    /// `RefCell` borrow on `ModuleRegistry` / `DAEMON_RUNTIME`.
    #[must_use]
    pub fn reconcile(
        &mut self,
        shared_cfg: &Arc<RwLock<AppConfig>>,
        free_cursor_active: &Arc<AtomicBool>,
    ) -> ReconcileSideEffects {
        let mut side_effects = ReconcileSideEffects::default();
        let cfg = match shared_cfg.read() {
            Ok(guard) => guard.clone(),
            Err(_) => return side_effects,
        };

        let mut unloaded_any = false;

        if cfg.enable_screenshots_module {
            let need_reregister = self
                .screenshot_hotkeys
                .as_ref()
                .map(|ctrl| !ctrl.matches_config(&cfg))
                .unwrap_or(true);
            if need_reregister {
                self.screenshot_hotkeys = None;
                self.screenshot_hotkeys = Some(ScreenshotHotkeysController::register_for_config(
                    self.daemon_hwnd,
                    &cfg,
                ));
            }
        } else {
            if self.screenshot_hotkeys.take().is_some() {
                unloaded_any = true;
            }
            hooks::set_screenshot_native_hotkey_mask(0);
            screenshots::close_active_windows_async();
        }
        if !cfg.enable_image_viewer_module {
            image_viewer::close_active_windows_async();
        }
        if !cfg.enable_image_editor_module {
            screenshots::close_editor_windows_async();
        }
        self.report_hotkey_conflicts_if_changed();

        crate::cursor_guard::sync_edge_smoothing_config(cfg.enable_cursor_edge_smoothing);
        if cfg.enable_cursor_edge_smoothing {
            crate::cursor_guard::refresh_monitor_edges();
        }
        hooks::apply_config_to_hooks(&cfg);
        crate::alt_tab::sync_alt_tab_config(&cfg);
        crate::window_memory::sync_window_memory_config(&cfg);
        window_snap::sync_window_snap_config(&cfg);
        if !cfg.enable_window_snap_module {
            side_effects.close_snap_menu = true;
            hooks::abort_snap_drag();
        }
        if !cfg.enable_process_killer_module {
            crate::process_killer::close_picker_windows_async();
        }

        if cfg.enable_secondary_taskbar_fade {
            if let Some(ctrl) = self.secondary_taskbar.as_ref() {
                ctrl.update_config(
                    cfg.secondary_taskbar_idle_alpha,
                    cfg.secondary_taskbar_leave_delay_ms,
                    cfg.secondary_taskbar_monitor_mode,
                    &cfg.secondary_taskbar_monitor_id,
                );
            } else {
                self.secondary_taskbar = SecondaryTaskbarController::start(
                    cfg.secondary_taskbar_idle_alpha,
                    cfg.secondary_taskbar_leave_delay_ms,
                    cfg.secondary_taskbar_monitor_mode,
                    &cfg.secondary_taskbar_monitor_id,
                    self.daemon_hwnd,
                )
                .ok();
            }
        } else if self.secondary_taskbar.take().is_some() {
            unloaded_any = true;
        }

        let prev_mouse = self.hook_manager.is_mouse_hook_installed();
        let prev_kbd = self.hook_manager.is_keyboard_hook_installed();
        let _ = self.hook_manager.reconcile(&cfg);

        if (prev_mouse && !self.hook_manager.is_mouse_hook_installed())
            || (prev_kbd && !self.hook_manager.is_keyboard_hook_installed())
        {
            unloaded_any = true;
        }

        if cfg.needs_alt_tab_controller() {
            if self.alt_tab.is_none() {
                self.alt_tab = AltTabController::start(Arc::clone(shared_cfg)).ok();
            }
        } else if self.alt_tab.take().is_some() {
            unloaded_any = true;
        }

        if cfg.needs_window_memory_controller() {
            if self.window_memory.is_none() {
                self.window_memory = WindowMemoryController::start(Arc::clone(shared_cfg)).ok();
            }
        } else if self.window_memory.take().is_some() {
            unloaded_any = true;
        }

        if cfg.needs_window_snap_controller() {
            if self.window_snap.is_none() {
                self.window_snap = WindowSnapController::start();
            }
        } else if self.window_snap.take().is_some() {
            unloaded_any = true;
        }

        app_profiles::set_enabled(cfg.enable_app_profiles_module);
        if cfg.needs_app_profiles_controller() {
            if self.app_profiles.is_none() {
                self.app_profiles = AppProfilesController::start(self.hook_tx.clone());
            }
        } else if self.app_profiles.take().is_some() {
            unloaded_any = true;
        }

        if cfg.enable_clipboard_history {
            if let Some(ctrl) = self.clipboard_history.as_ref() {
                ctrl.update_config(&cfg);
            } else {
                self.clipboard_history = ClipboardHistoryController::start(&cfg);
            }
        } else {
            if let Some(ref launcher) = self.launcher {
                launcher.set_clipboard_store(None);
            }
            if self.clipboard_history.take().is_some() {
                unloaded_any = true;
            }
        }

        let active_clip_store = self.clipboard_history.as_ref().map(|c| c.store());
        if cfg.enable_launcher_module {
            if let Some(ctrl) = self.launcher.as_ref() {
                ctrl.set_clipboard_store(active_clip_store);
                ctrl.update_config(&cfg);
            } else {
                self.launcher = LauncherController::start(&cfg, active_clip_store);
            }
        } else if self.launcher.take().is_some() {
            unloaded_any = true;
        }

        if !cfg.enable_free_cursor_module {
            free_cursor_active.store(false, Ordering::SeqCst);
            self.proxy_hwnd_atomic.store(0, Ordering::Release);
            side_effects.removed_focus_proxy = self.focus_proxy.take();
            if side_effects.removed_focus_proxy.is_some() {
                unloaded_any = true;
            }
        }

        side_effects.trim_working_set = unloaded_any;
        side_effects
    }

    /// Reconciles only `WH_MOUSE_LL` / `WH_KEYBOARD_LL` hooks (used when interactive capture
    /// starts, finishes, or is canceled on IPC disconnect, or when secondary monitors change).
    pub fn reconcile_hooks_only(&mut self, shared_cfg: &Arc<RwLock<AppConfig>>) {
        let Ok(cfg) = shared_cfg.read() else {
            return;
        };
        let prev_mouse = self.hook_manager.is_mouse_hook_installed();
        let prev_kbd = self.hook_manager.is_keyboard_hook_installed();
        let _ = self.hook_manager.reconcile(&cfg);
        if (prev_mouse && !self.hook_manager.is_mouse_hook_installed())
            || (prev_kbd && !self.hook_manager.is_keyboard_hook_installed())
        {
            ipc::trim_process_working_set();
        }
    }

    /// Returns `true` if any currently required low-level hook failed initial installation
    /// (for example during early Windows logon before the interactive desktop was ready).
    pub fn has_missing_hooks(&self, shared_cfg: &Arc<RwLock<AppConfig>>) -> bool {
        let Ok(cfg) = shared_cfg.read() else {
            return false;
        };
        let native_mask = hooks::screenshot_native_hotkey_mask();
        let need_mouse = cfg.needs_mouse_hook();
        let need_kbd = cfg.needs_keyboard_hook_for_mask(native_mask);
        (need_mouse && !self.hook_manager.is_mouse_hook_installed())
            || (need_kbd && !self.hook_manager.is_keyboard_hook_installed())
    }

    /// Atomically refreshes active `WH_MOUSE_LL` / `WH_KEYBOARD_LL` hooks once the Windows Shell
    /// settles after logon so Easilith sits at the top of the LIFO hook chain and recovers from
    /// any early-boot hook installation failure.
    pub fn reinstall_hooks_after_shell_ready(&mut self, shared_cfg: &Arc<RwLock<AppConfig>>) {
        let Ok(cfg) = shared_cfg.read() else {
            return;
        };
        crate::cursor_guard::sync_edge_smoothing_config(cfg.enable_cursor_edge_smoothing);
        crate::cursor_guard::refresh_monitor_edges();
        hooks::apply_config_to_hooks(&cfg);
        if let Some(ctrl) = self.secondary_taskbar.as_ref() {
            ctrl.request_refresh();
        }
        let _ = self.hook_manager.reinstall(&cfg);
    }

    /// Checks if the 1x1 `FocusProxyWindow` is currently installed without invoking Win32.
    pub fn focus_proxy_hwnd_raw(&self) -> isize {
        self.focus_proxy
            .as_ref()
            .map(|p| p.hwnd_raw())
            .unwrap_or(0)
    }

    /// Installs a newly created `FocusProxyWindow`, returning any previous instance to be dropped
    /// outside any `RefCell` borrow.
    pub fn install_focus_proxy(&mut self, proxy: FocusProxyWindow) -> Option<FocusProxyWindow> {
        self.proxy_hwnd_atomic
            .store(proxy.hwnd_raw(), Ordering::Release);
        self.focus_proxy.replace(proxy)
    }

    /// Removes the installed `FocusProxyWindow` so the caller can drop (`DestroyWindow`) it
    /// outside any `RefCell` borrow.
    pub fn take_focus_proxy(&mut self) -> Option<FocusProxyWindow> {
        self.proxy_hwnd_atomic.store(0, Ordering::Release);
        self.focus_proxy.take()
    }

    pub fn snapshot(
        &self,
        cfg: &AppConfig,
        free_cursor_active: bool,
        hidden_windows_count: usize,
        borderless_windows_count: usize,
    ) -> ActiveModulesSnapshot {
        let (daemon_working_set_bytes, daemon_private_bytes) = ipc::query_process_memory_bytes();

        let mouse_hook_active = self.hook_manager.is_mouse_hook_installed();
        let keyboard_hook_active = self.hook_manager.is_keyboard_hook_installed();
        let secondary_taskbar_running = self.secondary_taskbar.is_some();
        let secondary_taskbar_count = if secondary_taskbar_running {
            secondary_taskbar::active_taskbar_count()
        } else {
            0
        };
        let alt_tab_running = self.alt_tab.is_some();
        let window_memory_running = self.window_memory.is_some();
        let window_snap_winevent_running = self.window_snap.is_some();
        let window_snap_running = cfg.enable_window_snap_module
            && (window_snap_winevent_running
                || cfg.window_snap_needs_mouse_hook()
                || cfg.has_active_window_snap_hotkeys());
        let app_profiles_running = self.app_profiles.is_some();
        let app_profiles_count = app_profiles::count();
        let launcher_running = self.launcher.is_some();
        let launcher_indexing = self
            .launcher
            .as_ref()
            .map(|c| c.is_indexing())
            .unwrap_or(false);
        let launcher_indexed_count = self
            .launcher
            .as_ref()
            .map(|c| c.indexed_count())
            .unwrap_or(0);
        let screenshots_busy = screenshots::is_capture_busy();

        // Low-level hook pump thread (`easilith-llhooks`, 64 KiB reserved stack -> ~32 KiB committed).
        const LL_HOOK_THREAD_COMMITTED_BYTES: u64 = 32 * 1024;
        const LL_HOOK_HANDLE_BYTES: u64 = 4 * 1024;

        let titlebar_uses_mouse = cfg.titlebar_needs_mouse_hook() && mouse_hook_active;
        let window_snap_uses_mouse = cfg.window_snap_needs_mouse_hook() && mouse_hook_active;
        let secondary_taskbar_uses_mouse =
            secondary_taskbar_running && secondary_taskbar::needs_mouse_hook() && mouse_hook_active;
        let edge_smooth_uses_mouse = cfg.enable_cursor_edge_smoothing
            && crate::cursor_guard::edge_smoothing_needs_mouse_hook()
            && mouse_hook_active;
        let titlebar_uses_kb = cfg.titlebar_needs_keyboard_hook() && keyboard_hook_active;
        let titlebar_uses_ll = titlebar_uses_mouse || titlebar_uses_kb;
        let window_snap_uses_kb = cfg.has_active_window_snap_hotkeys() && keyboard_hook_active;
        let window_snap_uses_ll = window_snap_uses_mouse || window_snap_uses_kb;
        let hotkeys_uses_kb = cfg.has_active_window_hotkeys() && keyboard_hook_active;
        let free_cursor_uses_kb = cfg.enable_free_cursor_module
            && cfg.hotkey_for_action(CommandAction::ToggleFreeCursor).is_some()
            && keyboard_hook_active;
        let launcher_uses_kb = cfg.enable_launcher_module
            && cfg.hotkey_for_action(CommandAction::ToggleLauncher).is_some()
            && keyboard_hook_active;
        let alt_tab_uses_kb = alt_tab_running
            && cfg.effective_alt_tab_mode() == crate::config::AltTabPositionMode::AllMonitors
            && keyboard_hook_active;
        let native_shot_mask = hooks::screenshot_native_hotkey_mask();
        let screenshots_uses_kb = screenshots_busy
            && cfg.enable_screenshots_module
            && CommandAction::ALL.iter().any(|&a| {
                a.screenshot_bit()
                    .map(|bit| (native_shot_mask & bit) == 0)
                    .unwrap_or(false)
                    && cfg.hotkey_for_action(a).is_some()
            })
            && keyboard_hook_active;

        let image_editor_open = cfg.enable_image_editor_module && screenshots::is_editor_open();
        let editor_uses_kb = image_editor_open
            && cfg.hotkey_for_action(CommandAction::OpenImageEditor).is_some()
            && keyboard_hook_active;

        let process_killer_picker_open =
            cfg.enable_process_killer_module && crate::process_killer::is_picker_open();
        let process_killer_uses_kb = process_killer_picker_open
            && cfg.has_active_process_killer_hotkeys()
            && keyboard_hook_active;

        let free_cursor_uses_ll = free_cursor_uses_kb || edge_smooth_uses_mouse;
        let ll_subscribers = u64::from(titlebar_uses_ll)
            + u64::from(window_snap_uses_ll)
            + u64::from(secondary_taskbar_uses_mouse)
            + u64::from(hotkeys_uses_kb)
            + u64::from(free_cursor_uses_ll)
            + u64::from(launcher_uses_kb)
            + u64::from(alt_tab_uses_kb)
            + u64::from(screenshots_uses_kb)
            + u64::from(editor_uses_kb)
            + u64::from(process_killer_uses_kb);
        let ll_thread_share = if ll_subscribers > 0 {
            LL_HOOK_THREAD_COMMITTED_BYTES / ll_subscribers
        } else {
            0
        };

        let mouse_consumers = u64::from(titlebar_uses_mouse)
            + u64::from(window_snap_uses_mouse)
            + u64::from(secondary_taskbar_uses_mouse)
            + u64::from(edge_smooth_uses_mouse);
        let mouse_hook_share = if mouse_consumers > 0 {
            LL_HOOK_HANDLE_BYTES / mouse_consumers
        } else {
            0
        };

        let kb_consumers = u64::from(titlebar_uses_kb)
            + u64::from(window_snap_uses_kb)
            + u64::from(hotkeys_uses_kb)
            + u64::from(free_cursor_uses_kb)
            + u64::from(launcher_uses_kb)
            + u64::from(alt_tab_uses_kb)
            + u64::from(screenshots_uses_kb)
            + u64::from(editor_uses_kb)
            + u64::from(process_killer_uses_kb);
        let kb_hook_share = if kb_consumers > 0 {
            LL_HOOK_HANDLE_BYTES / kb_consumers
        } else {
            0
        };

        let titlebar_ram_bytes = if cfg.enable_titlebar_gestures {
            let config_bytes = (cfg.transfer_trigger.capacity()
                + cfg.opacity_up_trigger.capacity()
                + cfg.opacity_down_trigger.capacity()
                + cfg.excluded_classes.capacity() * size_of::<String>()
                + cfg
                    .excluded_classes
                    .iter()
                    .map(String::capacity)
                    .sum::<usize>()) as u64;
            let mut hook_bytes = 0u64;
            if titlebar_uses_ll {
                hook_bytes = hook_bytes.saturating_add(ll_thread_share);
            }
            if titlebar_uses_mouse {
                hook_bytes = hook_bytes.saturating_add(mouse_hook_share);
            }
            if titlebar_uses_kb {
                hook_bytes = hook_bytes.saturating_add(kb_hook_share);
            }
            config_bytes.saturating_add(hook_bytes)
        } else {
            0
        };

        let hotkeys_ram_bytes = if cfg.enable_hotkeys {
            let map_bytes = (cfg.hotkeys.capacity()
                * (size_of::<String>() + size_of::<crate::hotkeys::CommandAction>() + 1)
                + cfg.hotkeys.keys().map(String::capacity).sum::<usize>())
                as u64;
            let tracker_bytes = (hidden_windows_count * (size_of::<isize>() + size_of::<u32>())
                + borderless_windows_count
                    * (size_of::<isize>() + size_of::<crate::window_ops::SavedWindowState>()))
                as u64;
            let hook_bytes = if hotkeys_uses_kb {
                ll_thread_share.saturating_add(kb_hook_share)
            } else {
                0
            };
            map_bytes
                .saturating_add(tracker_bytes)
                .saturating_add(hook_bytes)
        } else {
            0
        };

        let free_cursor_ram_bytes = if cfg.enable_free_cursor_module || edge_smooth_uses_mouse {
            const FOCUS_PROXY_WINDOW_BYTES: u64 = 48 * 1024;
            let base_state = if cfg.enable_free_cursor_module {
                (size_of::<CursorGuard>() + size_of::<AtomicIsize>() + size_of::<u64>()) as u64
            } else {
                0
            };
            let thread_bytes = if free_cursor_uses_ll {
                ll_thread_share
            } else {
                0
            };
            let hook_bytes = thread_bytes
                .saturating_add(if free_cursor_uses_kb {
                    kb_hook_share
                } else {
                    0
                })
                .saturating_add(if edge_smooth_uses_mouse {
                    mouse_hook_share
                } else {
                    0
                });
            let total = base_state.saturating_add(hook_bytes);
            if cfg.enable_free_cursor_module && (self.focus_proxy.is_some() || free_cursor_active) {
                total.saturating_add(FOCUS_PROXY_WINDOW_BYTES)
            } else {
                total
            }
        } else {
            0
        };

        // Unified `WinEventDispatcher` thread shared between Alt+Tab, Window Memory, and WindowSnap.
        const WINEVENT_THREAD_COMMITTED_BYTES: u64 = 40 * 1024;
        const WINEVENT_HOOK_BYTES: u64 = 4 * 1024;
        let active_winevent_subs = u64::from(alt_tab_running)
            + u64::from(window_memory_running)
            + u64::from(window_snap_winevent_running)
            + u64::from(app_profiles_running);
        let winevent_thread_share = if active_winevent_subs > 0 {
            WINEVENT_THREAD_COMMITTED_BYTES / active_winevent_subs
        } else {
            0
        };
        let show_subs = u64::from(alt_tab_running) + u64::from(window_memory_running);
        let show_hook_share = if show_subs > 0 {
            WINEVENT_HOOK_BYTES / show_subs
        } else {
            0
        };
        let movesize_end_subs =
            u64::from(window_memory_running) + u64::from(window_snap_winevent_running);
        let movesize_end_hook_share = if movesize_end_subs > 0 {
            WINEVENT_HOOK_BYTES / movesize_end_subs
        } else {
            0
        };

        let alt_tab_ram_bytes = if alt_tab_running {
            let kb_bytes = if alt_tab_uses_kb {
                ll_thread_share.saturating_add(kb_hook_share)
            } else {
                0
            };
            winevent_thread_share
                .saturating_add(WINEVENT_HOOK_BYTES) // EVENT_SYSTEM_FOREGROUND
                .saturating_add(show_hook_share) // shared EVENT_OBJECT_SHOW
                .saturating_add(kb_bytes)
                .saturating_add(cfg.alt_tab_monitor_id.capacity() as u64)
                .saturating_add(crate::alt_tab::overlay_heap_bytes())
        } else {
            0
        };

        let window_memory_ram_bytes = if window_memory_running {
            winevent_thread_share
                .saturating_add(WINEVENT_HOOK_BYTES) // DESTROY
                .saturating_add(movesize_end_hook_share) // shared MOVESIZEEND
                .saturating_add(show_hook_share) // shared EVENT_OBJECT_SHOW
                .saturating_add(window_memory::estimated_heap_bytes())
                .saturating_add(crate::storage::storage_worker_overhead_bytes())
        } else {
            0
        };

        let window_snap_ram_bytes = if window_snap_running {
            let mut total = 0u64;
            if window_snap_winevent_running {
                total = total
                    .saturating_add(winevent_thread_share)
                    .saturating_add(WINEVENT_HOOK_BYTES) // MOVESIZESTART
                    .saturating_add(movesize_end_hook_share); // shared MOVESIZEEND
            }
            if window_snap_uses_ll {
                total = total.saturating_add(ll_thread_share);
            }
            if window_snap_uses_mouse {
                total = total.saturating_add(mouse_hook_share);
            }
            if window_snap_uses_kb {
                total = total.saturating_add(kb_hook_share);
            }
            total
        } else {
            0
        };

        let screenshots_ram_bytes = if cfg.enable_screenshots_module && screenshots_busy {
            const ACTIVE_CAPTURE_BASE_BYTES: u64 = 64 * 1024;
            let hook_bytes = if screenshots_uses_kb {
                ll_thread_share.saturating_add(kb_hook_share)
            } else {
                0
            };
            ACTIVE_CAPTURE_BASE_BYTES
                .saturating_add(cfg.screenshots_dir.capacity() as u64)
                .saturating_add(hook_bytes)
        } else {
            0
        };

        let secondary_taskbar_ram_bytes = if secondary_taskbar_running {
            const TASKBAR_CTRL_THREAD_BYTES: u64 = 32 * 1024;
            const TASKBAR_WINEVENT_HOOKS_BYTES: u64 = 2 * WINEVENT_HOOK_BYTES;
            let mut total = TASKBAR_CTRL_THREAD_BYTES
                .saturating_add(cfg.secondary_taskbar_monitor_id.capacity() as u64)
                .saturating_add((secondary_taskbar_count as u64) * 144);
            if secondary_taskbar_count > 0 {
                total = total.saturating_add(TASKBAR_WINEVENT_HOOKS_BYTES);
            }
            if secondary_taskbar_uses_mouse {
                total = total
                    .saturating_add(ll_thread_share)
                    .saturating_add(mouse_hook_share);
            }
            total
        } else {
            0
        };

        let launcher_ram_bytes = if let Some(ref ctrl) = self.launcher {
            const LAUNCHER_THREADS_AND_DB_BYTES: u64 = 160 * 1024;
            let hook_bytes = if launcher_uses_kb {
                ll_thread_share.saturating_add(kb_hook_share)
            } else {
                0
            };
            (ctrl.estimated_ram_bytes() as u64)
                .saturating_add(LAUNCHER_THREADS_AND_DB_BYTES)
                .saturating_add(hook_bytes)
        } else {
            0
        };

        let image_editor_ram_bytes = if image_editor_open && editor_uses_kb {
            ll_thread_share.saturating_add(kb_hook_share)
        } else {
            0
        };

        let process_killer_ram_bytes = if process_killer_picker_open && process_killer_uses_kb {
            ll_thread_share.saturating_add(kb_hook_share)
        } else {
            0
        };

        let app_profiles_ram_bytes = if cfg.enable_app_profiles_module {
            let mut total = app_profiles::estimated_ram_bytes();
            if app_profiles_running {
                total = total
                    .saturating_add(winevent_thread_share)
                    .saturating_add(WINEVENT_HOOK_BYTES);
            }
            total
        } else {
            0
        };

        ActiveModulesSnapshot {
            mouse_hook_active,
            keyboard_hook_active,
            free_cursor_running: free_cursor_active,
            alt_tab_running,
            window_memory_running,
            saved_window_entries: window_memory::saved_entries_count(),
            hidden_windows_count,
            daemon_working_set_bytes,
            daemon_private_bytes,
            titlebar_ram_bytes,
            hotkeys_ram_bytes,
            free_cursor_ram_bytes,
            alt_tab_ram_bytes,
            window_memory_ram_bytes,
            screenshots_busy,
            screenshots_ram_bytes,
            secondary_taskbar_running,
            secondary_taskbar_count,
            secondary_taskbar_ram_bytes,
            image_viewer_open: image_viewer::is_viewer_open(),
            image_viewer_ram_bytes: 0,
            image_editor_open,
            image_editor_ram_bytes,
            launcher_running,
            launcher_indexing,
            launcher_indexed_count,
            launcher_ram_bytes,
            window_snap_running,
            window_snap_ram_bytes,
            app_profiles_running,
            app_profiles_count,
            app_profiles_ram_bytes,
            clipboard_history_running: self.clipboard_history.is_some(),
            clipboard_history_count: self
                .clipboard_history
                .as_ref()
                .map(|c| c.entry_count())
                .unwrap_or(0),
            clipboard_history_ram_bytes: self
                .clipboard_history
                .as_ref()
                .map(|c| c.estimated_ram_bytes())
                .unwrap_or(0),
            process_killer_picker_open,
            process_killer_ram_bytes,
            hotkey_conflicts: self
                .screenshot_hotkeys
                .as_ref()
                .map(ScreenshotHotkeysController::format_conflict_labels)
                .unwrap_or_default(),
        }
    }
}

/// Stateless on-demand entry point invoked from the worker loop on screenshot hotkeys.
/// Checks the live `enable_screenshots_module` flag and launches an isolated short-lived
/// thread so other daemon commands are never blocked.
pub fn dispatch_screenshot_if_enabled(action: CommandAction, shared_cfg: &Arc<RwLock<AppConfig>>) {
    if !action.is_screenshot_action() {
        return;
    }
    let cfg = match shared_cfg.read() {
        Ok(guard) => guard.clone(),
        Err(_) => return,
    };
    if !cfg.enable_screenshots_module {
        return;
    }
    if action == CommandAction::OpenScreenshotHistory {
        screenshots::open_or_spawn_history();
        return;
    }
    if action == CommandAction::TogglePinClickThrough {
        screenshots::set_all_pins_click_through(2);
        return;
    }
    screenshots::spawn_one_shot_capture(action, cfg);
}

impl Drop for ModuleRegistry {
    fn drop(&mut self) {
        self.proxy_hwnd_atomic.store(0, Ordering::Release);
        crate::process_killer::close_picker_windows_async();
        self.launcher = None;
        self.clipboard_history = None;
        self.screenshot_hotkeys = None;
        self.secondary_taskbar = None;
        self.window_snap = None;
        self.app_profiles = None;
        self.window_memory = None;
        self.alt_tab = None;
        self.focus_proxy = None;
    }
}
