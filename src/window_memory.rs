use crate::config::{query_window_exe_name, AppConfig};
use crate::monitors::{
    compute_monitor_topology, enumerate_monitors_with_ids, get_primary_monitor,
    get_primary_workspace_offset, hmonitor_for_rect, hmonitor_for_window, MonitorDescriptor,
};
use crate::storage::{
    clear_window_history_offline, now_unix_secs, StorageCommand, StorageWorker,
    WindowStorageRecord, MAX_WINDOW_ENTRIES,
};
use crate::window_filter::{
    is_candidate_main_window, matches_class_list, post_dispatcher_message, WinEventSubscription,
    IGNORED_CLASSES, SUB_WINDOW_MEMORY,
};
use crate::window_ops::{get_shadow_border_margins, is_window_responsive};
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    Arc, Mutex, RwLock,
};
use windows::core::{Error, HRESULT};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, IsZoomed, SetWindowPlacement, ShowWindow,
    EVENT_OBJECT_DESTROY, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MOVESIZEEND,
    OBJID_WINDOW, SW_MAXIMIZE, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SW_SHOWNORMAL, WINDOWPLACEMENT,
    WPF_ASYNCWINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
};

const MAX_TRACKED_HWNDS: usize = 256;
const MAX_PENDING_RESTORES: usize = 64;
const MAX_COORD_ABS: i32 = 65_536;

const WM_APP_WINMEM_CLEAR: u32 = 0x8201;
const WM_APP_WINMEM_HYDRATE: u32 = 0x8202;
const WM_APP_WINMEM_SYNC_EXCLUSIONS: u32 = 0x8203;
const WM_APP_WINMEM_RECORD: u32 = 0x8204;
const WM_APP_WINMEM_TOPOLOGY_CHANGE: u32 = 0x8205;

static WINDOW_MEMORY_ENABLED: AtomicBool = AtomicBool::new(true);
static WINDOW_MEMORY_RESTORE_AFTER_WAKE: AtomicBool = AtomicBool::new(true);
static WINDOW_MEMORY_RUNNING: AtomicBool = AtomicBool::new(false);
static SAVED_ENTRY_COUNT: AtomicUsize = AtomicUsize::new(0);
static WINDOW_MEMORY_HEAP_BYTES: AtomicUsize = AtomicUsize::new(0);
static CLEAR_GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn sync_window_memory_config(cfg: &AppConfig) {
    WINDOW_MEMORY_ENABLED.store(cfg.remember_window_positions, Ordering::SeqCst);
    WINDOW_MEMORY_RESTORE_AFTER_WAKE.store(cfg.window_memory_restore_after_wake, Ordering::SeqCst);
    if WINDOW_MEMORY_RUNNING.load(Ordering::Acquire) {
        let _ = post_dispatcher_message(WM_APP_WINMEM_SYNC_EXCLUSIONS, WPARAM(0), LPARAM(0));
    }
}

/// Requests an asynchronous re-evaluation of cached window exclusion flags (e.g. after
/// updating `app_profiles` or toggling `enable_app_profiles_module`).
pub fn notify_exclusions_changed() {
    if !WINDOW_MEMORY_RUNNING.load(Ordering::Acquire) {
        return;
    }
    let _ = post_dispatcher_message(WM_APP_WINMEM_SYNC_EXCLUSIONS, WPARAM(0), LPARAM(0));
}

/// Requests an asynchronous snapshot of `hwnd` after programmatic moves (hotkeys, titlebar
/// gestures, or modifier drag/resize) that do not emit `EVENT_SYSTEM_MOVESIZEEND`.
pub fn notify_window_moved(hwnd: HWND) {
    if hwnd.0.is_null()
        || !WINDOW_MEMORY_RUNNING.load(Ordering::Acquire)
        || !WINDOW_MEMORY_ENABLED.load(Ordering::Relaxed)
    {
        return;
    }
    let _ = post_dispatcher_message(WM_APP_WINMEM_RECORD, WPARAM(hwnd.0 as usize), LPARAM(0));
}

/// Requests a non-destructive off-screen window check after monitor hotplug or RDP resize.
pub fn notify_topology_changed() {
    if !WINDOW_MEMORY_RUNNING.load(Ordering::Acquire)
        || !WINDOW_MEMORY_ENABLED.load(Ordering::Relaxed)
    {
        return;
    }
    let _ = post_dispatcher_message(WM_APP_WINMEM_TOPOLOGY_CHANGE, WPARAM(0), LPARAM(0));
}

/// Requests an off-screen rescue check plus re-restoring saved window positions for the
/// current topology (used after waking from sleep or settling after monitor/RDP reconnect).
pub fn notify_topology_restore() {
    if !WINDOW_MEMORY_RUNNING.load(Ordering::Acquire)
        || !WINDOW_MEMORY_ENABLED.load(Ordering::Relaxed)
    {
        return;
    }
    let _ = post_dispatcher_message(WM_APP_WINMEM_TOPOLOGY_CHANGE, WPARAM(1), LPARAM(0));
}

pub fn saved_entries_count() -> usize {
    SAVED_ENTRY_COUNT.load(Ordering::Relaxed)
}

#[inline]
pub fn estimated_heap_bytes() -> u64 {
    WINDOW_MEMORY_HEAP_BYTES.load(Ordering::Relaxed) as u64
}

/// Clears all persisted non-excluded window positions in memory and in SQLite (`windows.db`),
/// returning the number of cleared records even when the controller is currently unloaded.
pub fn clear_saved_history_and_count() -> usize {
    CLEAR_GENERATION.fetch_add(1, Ordering::AcqRel);
    if WINDOW_MEMORY_RUNNING.load(Ordering::Acquire)
        && post_dispatcher_message(WM_APP_WINMEM_CLEAR, WPARAM(0), LPARAM(0))
    {
        SAVED_ENTRY_COUNT.swap(0, Ordering::SeqCst)
    } else {
        SAVED_ENTRY_COUNT.store(0, Ordering::SeqCst);
        clear_window_history_offline()
    }
}

/// Returns a sorted, deduplicated list of `.exe` names of currently visible top-level windows
/// suitable for one-click exclusion in the Settings UI (with `easilith.exe` placed last).
pub fn list_running_window_exes() -> Vec<String> {
    let mut exes: Vec<String> = Vec::new();
    // SAFETY: EnumWindows invokes `running_exes_enum_proc` synchronously with a valid pointer.
    unsafe {
        let _ = EnumWindows(
            Some(running_exes_enum_proc),
            LPARAM(&mut exes as *mut Vec<String> as isize),
        );
    }
    let self_exe = crate::process_killer::current_exe_filename();
    exes.sort_by_key(|s| {
        let is_self = s.eq_ignore_ascii_case("easilith.exe")
            || s.eq_ignore_ascii_case("easilith-editor.exe")
            || s.eq_ignore_ascii_case("easilith-viewer.exe")
            || self_exe.is_some_and(|cur| s.eq_ignore_ascii_case(cur));
        (is_self, s.to_ascii_lowercase())
    });
    exes.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    exes
}

unsafe extern "system" fn running_exes_enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 == 0 || hwnd.0.is_null() {
        return BOOL::from(true);
    }
    if !is_candidate_main_window(hwnd, false) {
        return BOOL::from(true);
    }
    if let Some(exe) = query_window_exe_name(hwnd) {
        if !exe.is_empty() {
            let out = &mut *(lparam.0 as *mut Vec<String>);
            out.push(exe);
        }
    }
    BOOL::from(true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SavedRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl SavedRect {
    fn from_xywh(x: i32, y: i32, width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let right = x.checked_add(width)?;
        let bottom = y.checked_add(height)?;
        let rect = Self {
            left: x,
            top: y,
            right,
            bottom,
        };
        if rect.is_sane() {
            Some(rect)
        } else {
            None
        }
    }

    fn is_sane(self) -> bool {
        self.left.abs() <= MAX_COORD_ABS
            && self.top.abs() <= MAX_COORD_ABS
            && self.right.abs() <= MAX_COORD_ABS
            && self.bottom.abs() <= MAX_COORD_ABS
            && self.right > self.left
            && self.bottom > self.top
    }
}

impl From<RECT> for SavedRect {
    fn from(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

impl From<SavedRect> for RECT {
    fn from(r: SavedRect) -> Self {
        RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    app_key: String,
    monitor_topology: String,
}

#[derive(Debug, Clone)]
struct SavedWindowEntry {
    app_key: String,
    monitor_topology: String,
    exe_name: String,
    class_name: String,
    /// Stable hardware monitor DeviceID (`DISPLAY_DEVICEW.DeviceID`), never an index or `\\.\DISPLAY1`.
    monitor_id: String,
    saved_work_area: Option<SavedRect>,
    saved_dpi: u32,
    /// Saved normal (restored) window rectangle in screen coordinates.
    normal_screen_rect: SavedRect,
    /// Whether the window was maximized (or minimized with `WPF_RESTORETOMAXIMIZED`).
    is_maximized: bool,
    is_excluded: bool,
    last_used: u64,
}

impl SavedWindowEntry {
    fn cache_key(&self) -> CacheKey {
        CacheKey {
            app_key: self.app_key.clone(),
            monitor_topology: self.monitor_topology.clone(),
        }
    }

    fn to_storage_record(&self) -> WindowStorageRecord {
        let width = self
            .normal_screen_rect
            .right
            .saturating_sub(self.normal_screen_rect.left);
        let height = self
            .normal_screen_rect
            .bottom
            .saturating_sub(self.normal_screen_rect.top);
        let (work_left, work_top, work_right, work_bottom) = match self.saved_work_area {
            Some(w) => (w.left, w.top, w.right, w.bottom),
            None => (0, 0, 0, 0),
        };
        WindowStorageRecord {
            app_key: self.app_key.clone(),
            monitor_topology: self.monitor_topology.clone(),
            monitor_id: self.monitor_id.clone(),
            x: self.normal_screen_rect.left,
            y: self.normal_screen_rect.top,
            width,
            height,
            work_left,
            work_top,
            work_right,
            work_bottom,
            saved_dpi: self.saved_dpi.clamp(96, 480),
            is_maximized: self.is_maximized,
            is_excluded: self.is_excluded,
            last_used: self.last_used,
        }
    }

    fn from_storage_record(rec: WindowStorageRecord) -> Option<Self> {
        let (exe_name_part, class_name_part) = split_app_key(&rec.app_key)?;
        let normal_screen_rect = SavedRect::from_xywh(rec.x, rec.y, rec.width, rec.height)?;
        let work_rect = SavedRect {
            left: rec.work_left,
            top: rec.work_top,
            right: rec.work_right,
            bottom: rec.work_bottom,
        };
        let saved_work_area = if work_rect.is_sane() {
            Some(work_rect)
        } else {
            None
        };
        Some(Self {
            exe_name: exe_name_part.to_string(),
            class_name: class_name_part.to_string(),
            app_key: rec.app_key,
            monitor_topology: rec.monitor_topology,
            monitor_id: rec.monitor_id,
            saved_work_area,
            saved_dpi: rec.saved_dpi.clamp(96, 480),
            normal_screen_rect,
            is_maximized: rec.is_maximized,
            is_excluded: rec.is_excluded,
            last_used: rec.last_used,
        })
    }
}

struct HydrationUpdate {
    generation: u64,
    entries: HashMap<CacheKey, SavedWindowEntry>,
    replace_older_than_unix: Option<u64>,
}

struct TrackedWindow {
    pid: u32,
    entry: SavedWindowEntry,
}

struct WindowMemoryState {
    shared_cfg: Arc<RwLock<AppConfig>>,
    last_config_exclusions: Vec<String>,
    cache: HashMap<CacheKey, SavedWindowEntry>,
    /// Lowercased `app_key` set for O(1) excluded-entry checks without scanning `cache`.
    excluded_app_keys: HashSet<String>,
    storage: Option<StorageWorker>,
    hydration_slot: Arc<Mutex<Option<HydrationUpdate>>>,
    /// Tracks already-restored HWNDs tagged with PID to prevent HWND ABA reuse
    /// so each window instance is restored at most once during its lifetime.
    restored_hwnds: HashMap<isize, u32>,
    /// Bounded cache of the last known valid snapshot per HWND (tagged with PID to prevent
    /// HWND ABA reuse) so `EVENT_OBJECT_DESTROY` can still persist after handle teardown.
    tracked_hwnds: HashMap<isize, TrackedWindow>,
    /// Becomes `true` once the initial SQLite hydration snapshot has been applied.
    hydrated_once: bool,
    /// Windows shown before initial SQLite hydration finishes, replayed once cache is loaded.
    pending_restore_hwnds: Vec<(isize, u32)>,
    /// Previously focused top-level window so non-drag moves/maximize changes are captured on focus loss.
    last_fg: Option<(isize, u32)>,
    /// Last observed monitor topology string used to detect reconnects vs. same-topology resizes.
    last_topology: String,
    /// Set once `WindowMemoryController::drop` tears down the module so any in-flight WinEvents
    /// queued on `easilith-winevent` cannot repopulate memory or non-zero RAM telemetry counters.
    closed: bool,
}

impl WindowMemoryState {
    fn new(
        shared_cfg: Arc<RwLock<AppConfig>>,
        storage: Option<StorageWorker>,
        hydration_slot: Arc<Mutex<Option<HydrationUpdate>>>,
    ) -> Self {
        let mut restored_hwnds: HashMap<isize, u32> = HashMap::new();
        // Seed currently open windows so existing windows are not moved on Easilith startup.
        // SAFETY: EnumWindows invokes `seed_existing_windows_proc` synchronously.
        unsafe {
            let _ = EnumWindows(
                Some(seed_existing_windows_proc),
                LPARAM(&mut restored_hwnds as *mut HashMap<isize, u32> as isize),
            );
        }

        let last_config_exclusions = collect_config_exclusions(&shared_cfg);
        let initial_topology = compute_monitor_topology(&enumerate_monitors_with_ids());
        let state = Self {
            shared_cfg,
            last_config_exclusions,
            cache: HashMap::new(),
            excluded_app_keys: HashSet::new(),
            storage,
            hydration_slot,
            restored_hwnds,
            tracked_hwnds: HashMap::new(),
            hydrated_once: false,
            pending_restore_hwnds: Vec::new(),
            last_fg: None,
            last_topology: initial_topology,
            closed: false,
        };
        state.refresh_saved_count();
        state
    }

    fn send_storage(&self, cmd: StorageCommand) {
        if let Some(storage) = self.storage.as_ref() {
            storage.try_send(cmd);
        }
    }

    fn shutdown_storage(&mut self) {
        self.closed = true;
        if let Some(storage) = self.storage.take() {
            storage.shutdown();
        }
        if let Ok(mut slot) = self.hydration_slot.lock() {
            *slot = None;
        }
        self.cache.clear();
        self.cache.shrink_to_fit();
        self.excluded_app_keys.clear();
        self.excluded_app_keys.shrink_to_fit();
        self.tracked_hwnds.clear();
        self.tracked_hwnds.shrink_to_fit();
        self.restored_hwnds.clear();
        self.restored_hwnds.shrink_to_fit();
        self.pending_restore_hwnds.clear();
        self.pending_restore_hwnds.shrink_to_fit();
        self.hydrated_once = false;
        self.last_fg = None;
        self.last_config_exclusions.clear();
        self.last_config_exclusions.shrink_to_fit();
        SAVED_ENTRY_COUNT.store(0, Ordering::Relaxed);
        WINDOW_MEMORY_HEAP_BYTES.store(0, Ordering::Relaxed);
    }

    fn rebuild_excluded_app_keys(&mut self) {
        self.excluded_app_keys.clear();
        for entry in self.cache.values() {
            if entry.is_excluded {
                self.excluded_app_keys
                    .insert(entry.app_key.to_ascii_lowercase());
            }
        }
        if self.excluded_app_keys.is_empty() && self.excluded_app_keys.capacity() > 0 {
            self.excluded_app_keys.shrink_to_fit();
        }
    }

    fn active_entry_count(&self) -> usize {
        self.cache.values().filter(|e| !e.is_excluded).count()
    }

    fn compute_heap_bytes(&self) -> usize {
        let cache_buckets = self.cache.capacity()
            * (size_of::<CacheKey>() + size_of::<SavedWindowEntry>() + 1);
        let cache_strings: usize = self
            .cache
            .iter()
            .map(|(k, v)| {
                k.app_key.capacity()
                    + k.monitor_topology.capacity()
                    + v.app_key.capacity()
                    + v.monitor_topology.capacity()
                    + v.exe_name.capacity()
                    + v.class_name.capacity()
                    + v.monitor_id.capacity()
            })
            .sum();

        let tracked_buckets = self.tracked_hwnds.capacity()
            * (size_of::<isize>() + size_of::<TrackedWindow>() + 1);
        let tracked_strings: usize = self
            .tracked_hwnds
            .values()
            .map(|t| {
                t.entry.app_key.capacity()
                    + t.entry.monitor_topology.capacity()
                    + t.entry.exe_name.capacity()
                    + t.entry.class_name.capacity()
                    + t.entry.monitor_id.capacity()
            })
            .sum();

        let restored_buckets =
            self.restored_hwnds.capacity() * (size_of::<isize>() + size_of::<u32>() + 1);
        let pending_bytes = self.pending_restore_hwnds.capacity() * size_of::<(isize, u32)>();
        let exclusions_bytes = self.last_config_exclusions.capacity() * size_of::<String>()
            + self
                .last_config_exclusions
                .iter()
                .map(String::capacity)
                .sum::<usize>();

        size_of::<Self>()
            + cache_buckets
            + cache_strings
            + tracked_buckets
            + tracked_strings
            + restored_buckets
            + pending_bytes
            + exclusions_bytes
    }

    fn refresh_saved_count(&self) {
        SAVED_ENTRY_COUNT.store(self.active_entry_count(), Ordering::Relaxed);
        WINDOW_MEMORY_HEAP_BYTES.store(self.compute_heap_bytes(), Ordering::Relaxed);
    }

    fn apply_hydration(&mut self) {
        let update = self
            .hydration_slot
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let Some(update) = update else {
            return;
        };
        if update.generation != CLEAR_GENERATION.load(Ordering::Acquire) {
            return;
        }

        if let Some(cutoff_ts) = update.replace_older_than_unix {
            self.cache
                .retain(|k, v| v.last_used > cutoff_ts || update.entries.contains_key(k));
        }

        for (key, db_entry) in update.entries {
            match self.cache.get(&key) {
                Some(live) if live.last_used > db_entry.last_used => {
                    if db_entry.is_excluded && !live.is_excluded {
                        if let Some(entry_mut) = self.cache.get_mut(&key) {
                            entry_mut.is_excluded = true;
                        }
                    }
                }
                _ => {
                    self.cache.insert(key, db_entry);
                }
            }
        }

        self.hydrated_once = true;
        self.rebuild_excluded_app_keys();
        self.refresh_saved_count();

        if !self.pending_restore_hwnds.is_empty() {
            let pending = std::mem::take(&mut self.pending_restore_hwnds);
            for (raw_hwnd, expected_pid) in pending {
                let hwnd = HWND(raw_hwnd as *mut _);
                // SAFETY: Verify handle validity and PID match before replaying deferred restore.
                let still_same = unsafe {
                    if !IsWindow(hwnd).as_bool() {
                        false
                    } else {
                        let mut cur_pid = 0u32;
                        GetWindowThreadProcessId(hwnd, Some(&mut cur_pid));
                        cur_pid != 0 && cur_pid == expected_pid
                    }
                };
                if still_same {
                    self.handle_window_show(hwnd);
                }
            }
        }
    }

    fn sync_exclusions_from_config(&mut self) {
        let current = collect_config_exclusions(&self.shared_cfg);
        let removed: Vec<String> = self
            .last_config_exclusions
            .iter()
            .filter(|prev| !current.iter().any(|cur| cur.eq_ignore_ascii_case(prev)))
            .cloned()
            .collect();
        let config_changed = !removed.is_empty()
            || current.len() != self.last_config_exclusions.len()
            || !current.iter().all(|cur| {
                self.last_config_exclusions
                    .iter()
                    .any(|prev| prev.eq_ignore_ascii_case(cur))
            });
        if config_changed {
            self.last_config_exclusions = current.clone();
        }

        let mut any_entry_changed = false;
        for entry in self.cache.values_mut() {
            let next_excluded =
                matches_exclusion_list(&current, &entry.exe_name, &entry.class_name)
                    || crate::app_profiles::is_exe_memory_excluded(&entry.exe_name);
            if entry.is_excluded != next_excluded {
                entry.is_excluded = next_excluded;
                any_entry_changed = true;
            }
        }
        if any_entry_changed {
            self.rebuild_excluded_app_keys();
        }
        if config_changed || any_entry_changed {
            self.refresh_saved_count();
        }
        if config_changed {
            self.send_storage(StorageCommand::SyncWindowExclusions {
                added_or_current: current,
                removed,
            });
        }
    }

    fn clear_all(&mut self) {
        if let Ok(mut slot) = self.hydration_slot.lock() {
            *slot = None;
        }
        self.cache.retain(|_, entry| entry.is_excluded);
        self.cache.shrink_to_fit();
        self.rebuild_excluded_app_keys();
        self.tracked_hwnds.clear();
        self.tracked_hwnds.shrink_to_fit();
        self.pending_restore_hwnds.clear();
        self.pending_restore_hwnds.shrink_to_fit();
        self.last_fg = None;
        self.hydrated_once = true;
        self.refresh_saved_count();
        self.send_storage(StorageCommand::ClearWindowHistory);
    }

    fn is_excluded(&self, exe_name: &str, class_name: &str, app_key: &str) -> bool {
        let excluded_in_cfg = self
            .shared_cfg
            .read()
            .map(|c| c.is_window_memory_excluded(exe_name, class_name))
            .unwrap_or(false);
        if excluded_in_cfg || crate::app_profiles::is_exe_memory_excluded(exe_name) {
            return true;
        }
        if self.excluded_app_keys.is_empty() {
            return false;
        }
        self.excluded_app_keys.contains(&app_key.to_ascii_lowercase())
    }

    fn upsert_cache_and_persist(&mut self, entry: SavedWindowEntry) {
        let key = entry.cache_key();
        if let Some(existing) = self.cache.get(&key) {
            if existing.is_excluded {
                return;
            }
        }
        let record = entry.to_storage_record();
        self.cache.insert(key, entry);

        if self.active_entry_count() > MAX_WINDOW_ENTRIES {
            if let Some(oldest_key) = self
                .cache
                .iter()
                .filter(|(_, v)| !v.is_excluded)
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            {
                self.cache.remove(&oldest_key);
            }
        }

        self.refresh_saved_count();
        self.send_storage(StorageCommand::UpsertWindow(record));
    }

    fn track_window(&mut self, raw_hwnd: isize, pid: u32, entry: SavedWindowEntry) {
        if self.tracked_hwnds.len() >= MAX_TRACKED_HWNDS
            && !self.tracked_hwnds.contains_key(&raw_hwnd)
        {
            // Prune destroyed or PID-reused HWNDs so crashed/killed apps never leak memory.
            // SAFETY: Read-only handle & PID validation.
            unsafe {
                self.tracked_hwnds.retain(|&h, tracked| {
                    let hwnd = HWND(h as *mut _);
                    if !IsWindow(hwnd).as_bool() {
                        return false;
                    }
                    let mut cur_pid = 0u32;
                    GetWindowThreadProcessId(hwnd, Some(&mut cur_pid));
                    cur_pid != 0 && cur_pid == tracked.pid
                });
            }
            // Enforce hard cap even when more than `MAX_TRACKED_HWNDS` live windows are open.
            while self.tracked_hwnds.len() >= MAX_TRACKED_HWNDS {
                if let Some(oldest_hwnd) = self
                    .tracked_hwnds
                    .iter()
                    .min_by_key(|(_, t)| t.entry.last_used)
                    .map(|(&h, _)| h)
                {
                    self.tracked_hwnds.remove(&oldest_hwnd);
                } else {
                    break;
                }
            }
        }
        let was_present = self.tracked_hwnds.contains_key(&raw_hwnd);
        self.tracked_hwnds
            .insert(raw_hwnd, TrackedWindow { pid, entry });
        if !was_present {
            WINDOW_MEMORY_HEAP_BYTES.store(self.compute_heap_bytes(), Ordering::Relaxed);
        }
    }

    fn has_other_live_window_for_app_key(&self, exclude_raw: isize, app_key: &str) -> bool {
        self.tracked_hwnds.iter().any(|(&h, tracked)| {
            if h == exclude_raw || !tracked.entry.app_key.eq_ignore_ascii_case(app_key) {
                return false;
            }
            let hwnd = HWND(h as *mut _);
            // SAFETY: Read-only validity, visibility, and PID checks to avoid HWND ABA collisions.
            unsafe {
                if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
                    return false;
                }
                let mut cur_pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut cur_pid));
                cur_pid != 0 && cur_pid == tracked.pid
            }
        })
    }

    fn handle_foreground_change(&mut self, new_fg: HWND) {
        if !WINDOW_MEMORY_ENABLED.load(Ordering::Relaxed) {
            self.last_fg = None;
            return;
        }
        let new_raw = new_fg.0 as isize;
        if let Some((prev_raw, prev_pid)) = self.last_fg {
            if prev_raw != new_raw {
                let prev_hwnd = HWND(prev_raw as *mut _);
                // SAFETY: Validates previous foreground HWND/PID and records only real placement changes.
                unsafe {
                    let valid_prev = IsWindow(prev_hwnd).as_bool() && {
                        let mut cur_pid = 0u32;
                        GetWindowThreadProcessId(prev_hwnd, Some(&mut cur_pid));
                        cur_pid != 0 && cur_pid == prev_pid
                    };
                    if valid_prev && is_candidate_main_window(prev_hwnd, true) {
                        // Fast path: if this window is already tracked and its placement/state
                        // has not changed under the current monitor topology, skip OpenProcess and
                        // monitor enumeration completely.
                        let unchanged_tracked = self
                            .tracked_hwnds
                            .get(&prev_raw)
                            .filter(|prev| {
                                prev.pid == prev_pid
                                    && prev.entry.monitor_topology == self.last_topology
                            })
                            .map(|prev| {
                                let mut wp = WINDOWPLACEMENT {
                                    length: size_of::<WINDOWPLACEMENT>() as u32,
                                    ..Default::default()
                                };
                                if GetWindowPlacement(prev_hwnd, &mut wp).is_err() {
                                    return false;
                                }
                                let (off_x, off_y) = get_primary_workspace_offset();
                                let normal_saved = SavedRect::from(RECT {
                                    left: wp.rcNormalPosition.left.saturating_add(off_x),
                                    top: wp.rcNormalPosition.top.saturating_add(off_y),
                                    right: wp.rcNormalPosition.right.saturating_add(off_x),
                                    bottom: wp.rcNormalPosition.bottom.saturating_add(off_y),
                                });
                                let is_max = wp.showCmd == SW_SHOWMAXIMIZED.0 as u32
                                    || (wp.showCmd == SW_SHOWMINIMIZED.0 as u32
                                        && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0);
                                prev.entry.normal_screen_rect == normal_saved
                                    && prev.entry.is_maximized == is_max
                            })
                            .unwrap_or(false);

                        if !unchanged_tracked {
                            if let Some((exe_name, class_name)) = identify_window(prev_hwnd) {
                                let app_key = build_app_key(&exe_name, &class_name);
                                if !self.is_excluded(&exe_name, &class_name, &app_key) {
                                    let monitors = enumerate_monitors_with_ids();
                                    let topology = compute_monitor_topology(&monitors);
                                    if let Some(entry) = capture_window_entry_with_info(
                                        prev_hwnd,
                                        exe_name,
                                        class_name,
                                        &monitors,
                                        topology,
                                    ) {
                                        let changed = match self.tracked_hwnds.get(&prev_raw) {
                                            Some(prev) if prev.pid == prev_pid => {
                                                prev.entry.normal_screen_rect
                                                    != entry.normal_screen_rect
                                                    || prev.entry.is_maximized != entry.is_maximized
                                                    || prev.entry.monitor_id != entry.monitor_id
                                                    || prev.entry.monitor_topology
                                                        != entry.monitor_topology
                                            }
                                            _ => false,
                                        };
                                        self.track_window(prev_raw, prev_pid, entry.clone());
                                        if changed {
                                            self.upsert_cache_and_persist(entry);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // SAFETY: Stores current foreground window handle/PID if it is a candidate app window.
        unsafe {
            if !new_fg.0.is_null() && is_candidate_main_window(new_fg, false) {
                let mut pid = 0u32;
                GetWindowThreadProcessId(new_fg, Some(&mut pid));
                self.last_fg = if pid != 0 { Some((new_raw, pid)) } else { None };
            } else {
                self.last_fg = None;
            }
        }
    }

    fn handle_move_size_end(&mut self, hwnd: HWND) {
        if !WINDOW_MEMORY_ENABLED.load(Ordering::Relaxed) {
            return;
        }
        // SAFETY: Reads placement, executable name, class name, and monitor hardware IDs.
        unsafe {
            if !is_candidate_main_window(hwnd, true) {
                return;
            }
            let Some((exe_name, class_name)) = identify_window(hwnd) else {
                return;
            };
            let app_key = build_app_key(&exe_name, &class_name);
            if self.is_excluded(&exe_name, &class_name, &app_key) {
                return;
            }
            let monitors = enumerate_monitors_with_ids();
            let topology = compute_monitor_topology(&monitors);
            if let Some(entry) =
                capture_window_entry_with_info(hwnd, exe_name, class_name, &monitors, topology)
            {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                self.track_window(hwnd.0 as isize, pid, entry.clone());
                self.upsert_cache_and_persist(entry);
            }
        }
    }

    fn handle_window_destroy(&mut self, hwnd: HWND) {
        let raw = hwnd.0 as isize;
        let was_restored = self.restored_hwnds.remove(&raw).is_some();
        let pending_before = self.pending_restore_hwnds.len();
        self.pending_restore_hwnds.retain(|&(h, _)| h != raw);
        let pending_changed = self.pending_restore_hwnds.len() != pending_before;
        if matches!(self.last_fg, Some((h, _)) if h == raw) {
            self.last_fg = None;
        }

        if !WINDOW_MEMORY_ENABLED.load(Ordering::Relaxed) {
            let was_tracked = self.tracked_hwnds.remove(&raw).is_some();
            if was_restored || pending_changed || was_tracked {
                WINDOW_MEMORY_HEAP_BYTES.store(self.compute_heap_bytes(), Ordering::Relaxed);
            }
            return;
        }

        let cached = self.tracked_hwnds.remove(&raw);
        let was_tracked = cached.is_some();

        let live_id = unsafe {
            if is_candidate_main_window(hwnd, true) {
                identify_window(hwnd).filter(|(exe_name, class_name)| {
                    let app_key = build_app_key(exe_name, class_name);
                    !self.is_excluded(exe_name, class_name, &app_key)
                })
            } else {
                None
            }
        };

        if live_id.is_none() && cached.is_none() {
            if was_restored || pending_changed {
                WINDOW_MEMORY_HEAP_BYTES.store(self.compute_heap_bytes(), Ordering::Relaxed);
            }
            return;
        }

        let monitors = enumerate_monitors_with_ids();
        let current_topology = compute_monitor_topology(&monitors);

        let live_entry = live_id.and_then(|(exe_name, class_name)| unsafe {
            capture_window_entry_with_info(
                hwnd,
                exe_name,
                class_name,
                &monitors,
                current_topology.clone(),
            )
        });

        let cached_entry = cached
            .map(|t| t.entry)
            .filter(|e| e.monitor_topology == current_topology);

        if let Some(mut entry) = live_entry.or(cached_entry) {
            if !self.is_excluded(&entry.exe_name, &entry.class_name, &entry.app_key)
                && !self.has_other_live_window_for_app_key(raw, &entry.app_key)
            {
                entry.last_used = now_unix_secs();
                self.upsert_cache_and_persist(entry);
                return;
            }
        }
        if was_restored || pending_changed || was_tracked {
            WINDOW_MEMORY_HEAP_BYTES.store(self.compute_heap_bytes(), Ordering::Relaxed);
        }
    }

    fn handle_window_show(&mut self, hwnd: HWND) {
        if !WINDOW_MEMORY_ENABLED.load(Ordering::Relaxed) {
            return;
        }

        let raw = hwnd.0 as isize;
        // SAFETY: Validates candidate top-level app window once before restoring placement.
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if self.restored_hwnds.get(&raw) == Some(&pid) {
                return;
            }

            if !is_candidate_main_window(hwnd, false) {
                return;
            }

            let Some((exe_name, class_name)) = identify_window(hwnd) else {
                return;
            };
            let app_key = build_app_key(&exe_name, &class_name);
            if self.is_excluded(&exe_name, &class_name, &app_key) {
                return;
            }

            if !self.hydrated_once {
                if !self
                    .pending_restore_hwnds
                    .iter()
                    .any(|&(h, p)| h == raw && p == pid)
                    && self.pending_restore_hwnds.len() < MAX_PENDING_RESTORES
                {
                    self.pending_restore_hwnds.push((raw, pid));
                    WINDOW_MEMORY_HEAP_BYTES.store(self.compute_heap_bytes(), Ordering::Relaxed);
                }
                return;
            }

            if self.restored_hwnds.len() > 1024 {
                self.restored_hwnds.retain(|&h, &mut stored_pid| {
                    let h_win = HWND(h as *mut _);
                    if !IsWindow(h_win).as_bool() {
                        return false;
                    }
                    let mut cur_pid = 0u32;
                    GetWindowThreadProcessId(h_win, Some(&mut cur_pid));
                    cur_pid == stored_pid
                });
            }
            self.restored_hwnds.insert(raw, pid);

            let monitors = enumerate_monitors_with_ids();
            let topology = compute_monitor_topology(&monitors);
            let lookup_key = CacheKey {
                app_key: app_key.clone(),
                monitor_topology: topology.clone(),
            };

            let has_sibling = self.has_other_live_window_for_app_key(raw, &app_key);
            let mut restored_entry: Option<SavedWindowEntry> = None;
            if !has_sibling {
                if let Some(mut saved) = self.cache.get(&lookup_key).cloned() {
                    if !saved.is_excluded {
                        apply_saved_window_entry(hwnd, &saved, &monitors);
                        let touched_at = now_unix_secs();
                        saved.last_used = touched_at;
                        if let Some(entry_mut) = self.cache.get_mut(&lookup_key) {
                            entry_mut.last_used = touched_at;
                        }
                        self.send_storage(StorageCommand::TouchWindowLastUsed {
                            app_key,
                            monitor_topology: topology.clone(),
                            last_used: touched_at,
                        });
                        restored_entry = Some(saved);
                    }
                }
            }

            if let Some(entry) = restored_entry.or_else(|| {
                capture_window_entry_with_info(hwnd, exe_name, class_name, &monitors, topology)
            }) {
                self.track_window(raw, pid, entry);
            } else {
                WINDOW_MEMORY_HEAP_BYTES.store(self.compute_heap_bytes(), Ordering::Relaxed);
            }
        }
    }

    fn handle_topology_changed(&mut self, force_restore: bool) {
        if !WINDOW_MEMORY_ENABLED.load(Ordering::Relaxed) {
            return;
        }
        let monitors = enumerate_monitors_with_ids();
        if monitors.is_empty() {
            return;
        }
        let topology = compute_monitor_topology(&monitors);
        let topology_switched = !self.last_topology.is_empty() && self.last_topology != topology;
        self.last_topology = topology.clone();

        let allow_restore_after_wake =
            WINDOW_MEMORY_RESTORE_AFTER_WAKE.load(Ordering::Relaxed);
        let should_restore_known = allow_restore_after_wake && (force_restore || topology_switched);

        let primary = monitors
            .iter()
            .find(|m| m.is_primary)
            .cloned()
            .or_else(get_primary_monitor)
            .unwrap_or_else(|| monitors[0].clone());

        let mut visible_hwnds: Vec<HWND> = Vec::new();
        // SAFETY: EnumWindows invokes `collect_visible_windows_proc` synchronously with valid pointer.
        unsafe {
            let _ = EnumWindows(
                Some(collect_visible_windows_proc),
                LPARAM(&mut visible_hwnds as *mut Vec<HWND> as isize),
            );
        }

        for hwnd in visible_hwnds {
            // SAFETY: Rescues stranded windows and optionally re-restores saved positions on wake/reconnect
            // without overwriting DB entries belonging to other monitor topologies.
            unsafe {
                if IsIconic(hwnd).as_bool() || !is_candidate_main_window(hwnd, false) {
                    continue;
                }
                let mut cur_rect = RECT::default();
                if GetWindowRect(hwnd, &mut cur_rect).is_err() {
                    continue;
                }
                let is_zoomed = IsZoomed(hwnd).as_bool();
                let reachable = monitors
                    .iter()
                    .any(|m| is_window_reachable_on_monitor(cur_rect, m.rc_work, is_zoomed));

                if reachable && !should_restore_known {
                    continue;
                }

                let Some((exe_name, class_name)) = identify_window(hwnd) else {
                    continue;
                };
                let app_key = build_app_key(&exe_name, &class_name);
                if self.is_excluded(&exe_name, &class_name, &app_key) {
                    continue;
                }

                let lookup_key = CacheKey {
                    app_key,
                    monitor_topology: topology.clone(),
                };
                if let Some(saved) = self.cache.get(&lookup_key).cloned() {
                    if !saved.is_excluded {
                        if !reachable {
                            apply_saved_window_entry(hwnd, &saved, &monitors);
                            continue;
                        }
                        if should_restore_known {
                            // Only re-restore onto a monitor that is currently connected.
                            if let Some(target_mon) = monitors
                                .iter()
                                .find(|m| m.device_id.eq_ignore_ascii_case(&saved.monitor_id))
                            {
                                if saved.is_maximized {
                                    let on_target_mon =
                                        hmonitor_for_window(hwnd) == Some(target_mon.handle);
                                    if !is_zoomed || !on_target_mon {
                                        apply_saved_window_entry(hwnd, &saved, &monitors);
                                    }
                                } else {
                                    let margins = get_shadow_border_margins(hwnd).unwrap_or_default();
                                    let target =
                                        compute_rect_on_connected_monitor(&saved, target_mon, margins);
                                    if is_zoomed || rects_differ_significantly(cur_rect, target, 24) {
                                        apply_screen_rect_to_window(hwnd, target, false);
                                    }
                                }
                            }
                            continue;
                        }
                    }
                }

                if reachable {
                    continue;
                }

                // Stranded window with no saved record for the active topology: move to the
                // nearest connected monitor (or primary fallback), keeping size when it fits.
                let target_mon = hmonitor_for_rect(&cur_rect)
                    .and_then(|hm| monitors.iter().find(|m| m.handle == hm))
                    .unwrap_or(&primary);
                if let Some(fallback) = capture_window_entry_with_info(
                    hwnd,
                    exe_name,
                    class_name,
                    &monitors,
                    topology.clone(),
                ) {
                    let margins = get_shadow_border_margins(hwnd).unwrap_or_default();
                    let target = compute_centered_rect_on_monitor(&fallback, target_mon, margins);
                    apply_screen_rect_to_window(hwnd, target, fallback.is_maximized);
                }
            }
        }
    }
}

fn collect_config_exclusions(shared_cfg: &Arc<RwLock<AppConfig>>) -> Vec<String> {
    shared_cfg
        .read()
        .map(|c| {
            c.window_memory_exclusions
                .iter()
                .chain(c.excluded_classes.iter())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn matches_exclusion_list(exclusions: &[String], exe_name: &str, class_name: &str) -> bool {
    exclusions.iter().any(|item| {
        item.eq_ignore_ascii_case(exe_name) || item.eq_ignore_ascii_case(class_name)
    })
}

fn split_app_key(app_key: &str) -> Option<(&str, &str)> {
    let (exe, class) = app_key.split_once("::")?;
    if exe.is_empty() || class.is_empty() {
        return None;
    }
    Some((exe, class))
}

fn publish_hydration(
    hydration_slot: &Arc<Mutex<Option<HydrationUpdate>>>,
    records: Vec<WindowStorageRecord>,
    replace_older_than_unix: Option<u64>,
    generation: u64,
) {
    if generation != CLEAR_GENERATION.load(Ordering::Acquire) {
        return;
    }

    let mut entries = HashMap::with_capacity(records.len());
    for rec in records {
        if let Some(entry) = SavedWindowEntry::from_storage_record(rec) {
            entries.insert(entry.cache_key(), entry);
        }
    }

    if generation != CLEAR_GENERATION.load(Ordering::Acquire) {
        return;
    }

    if let Ok(mut slot) = hydration_slot.lock() {
        *slot = Some(HydrationUpdate {
            generation,
            entries,
            replace_older_than_unix,
        });
    }

    let _ = post_dispatcher_message(WM_APP_WINMEM_HYDRATE, WPARAM(0), LPARAM(0));
}

unsafe extern "system" fn seed_existing_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 != 0 && !hwnd.0.is_null() && IsWindowVisible(hwnd).as_bool() {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let map = &mut *(lparam.0 as *mut HashMap<isize, u32>);
        map.insert(hwnd.0 as isize, pid);
    }
    BOOL::from(true)
}

unsafe extern "system" fn collect_visible_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 != 0 && !hwnd.0.is_null() && IsWindowVisible(hwnd).as_bool() {
        let out = &mut *(lparam.0 as *mut Vec<HWND>);
        out.push(hwnd);
    }
    BOOL::from(true)
}

/// Manages the Window Memory subscription on the unified `WinEventDispatcher` thread
/// and its lazily-owned `StorageWorker`.
pub struct WindowMemoryController {
    state: Arc<Mutex<WindowMemoryState>>,
    _sub: Option<WinEventSubscription>,
}

impl WindowMemoryController {
    pub fn start(shared_cfg: Arc<RwLock<AppConfig>>) -> windows::core::Result<Self> {
        if let Ok(cfg) = shared_cfg.read() {
            WINDOW_MEMORY_ENABLED.store(cfg.remember_window_positions, Ordering::SeqCst);
            WINDOW_MEMORY_RESTORE_AFTER_WAKE
                .store(cfg.window_memory_restore_after_wake, Ordering::SeqCst);
        }

        let hydration_slot = Arc::new(Mutex::new(None));
        let worker_hydration = Arc::clone(&hydration_slot);
        let initial_exclusions = collect_config_exclusions(&shared_cfg);

        // Initialize state and subscribe to WinEventDispatcher BEFORE starting StorageWorker
        // so `DISPATCHER_TID` is live and `SAVED_ENTRY_COUNT` cannot be overwritten back to 0
        // by a startup race with `publish_hydration`.
        let state = Arc::new(Mutex::new(WindowMemoryState::new(
            shared_cfg,
            None,
            hydration_slot,
        )));

        let event_state = Arc::clone(&state);
        let msg_state = Arc::clone(&state);

        let sub = WinEventSubscription::subscribe(
            SUB_WINDOW_MEMORY,
            Arc::new(move |event, hwnd, id_object, id_child| {
                if hwnd.0.is_null() || id_object != OBJID_WINDOW.0 || id_child != 0 {
                    return;
                }
                if let Ok(mut guard) = event_state.lock() {
                    if guard.closed {
                        return;
                    }
                    guard.apply_hydration();
                    match event {
                        EVENT_SYSTEM_FOREGROUND => guard.handle_foreground_change(hwnd),
                        EVENT_SYSTEM_MOVESIZEEND => guard.handle_move_size_end(hwnd),
                        EVENT_OBJECT_DESTROY => guard.handle_window_destroy(hwnd),
                        EVENT_OBJECT_SHOW => guard.handle_window_show(hwnd),
                        _ => {}
                    }
                }
            }),
            Some(Arc::new(move |message, _wparam, _lparam| {
                match message {
                    WM_APP_WINMEM_HYDRATE => {
                        if let Ok(mut guard) = msg_state.lock() {
                            if !guard.closed {
                                guard.apply_hydration();
                            }
                        }
                        true
                    }
                    WM_APP_WINMEM_CLEAR => {
                        if let Ok(mut guard) = msg_state.lock() {
                            if !guard.closed {
                                guard.clear_all();
                            }
                        }
                        true
                    }
                    WM_APP_WINMEM_SYNC_EXCLUSIONS => {
                        if let Ok(mut guard) = msg_state.lock() {
                            if !guard.closed {
                                guard.sync_exclusions_from_config();
                            }
                        }
                        true
                    }
                    WM_APP_WINMEM_RECORD => {
                        let raw_hwnd = _wparam.0;
                        if raw_hwnd != 0 {
                            if let Ok(mut guard) = msg_state.lock() {
                                if !guard.closed {
                                    guard.apply_hydration();
                                    guard.handle_move_size_end(HWND(raw_hwnd as *mut _));
                                }
                            }
                        }
                        true
                    }
                    WM_APP_WINMEM_TOPOLOGY_CHANGE => {
                        let force_restore = _wparam.0 != 0;
                        if let Ok(mut guard) = msg_state.lock() {
                            if !guard.closed {
                                guard.apply_hydration();
                                guard.handle_topology_changed(force_restore);
                            }
                        }
                        true
                    }
                    _ => false,
                }
            })),
        )
        .ok_or_else(|| {
            Error::new(
                HRESULT(0x8000_4005u32 as i32),
                "Failed to subscribe Window Memory to WinEventDispatcher",
            )
        })?;

        let start_gen = CLEAR_GENERATION.load(Ordering::Acquire);
        let storage = StorageWorker::start(
            initial_exclusions,
            Box::new(move |records, replace_older_than| {
                publish_hydration(&worker_hydration, records, replace_older_than, start_gen);
            }),
        );
        if let Ok(mut guard) = state.lock() {
            guard.storage = storage;
            if guard.storage.is_none() {
                guard.hydrated_once = true;
            }
        }
        WINDOW_MEMORY_RUNNING.store(true, Ordering::Release);

        Ok(Self {
            state,
            _sub: Some(sub),
        })
    }
}

impl Drop for WindowMemoryController {
    fn drop(&mut self) {
        WINDOW_MEMORY_RUNNING.store(false, Ordering::Release);
        self._sub = None;
        if let Ok(mut guard) = self.state.lock() {
            guard.shutdown_storage();
        }
    }
}

#[inline]
fn build_app_key(exe_name: &str, class_name: &str) -> String {
    format!("{}::{}", exe_name.to_ascii_lowercase(), class_name)
}

unsafe fn identify_window(hwnd: HWND) -> Option<(String, String)> {
    let mut class_buf = [0u16; 256];
    let class_len = GetClassNameW(hwnd, &mut class_buf) as usize;
    if class_len == 0 {
        return None;
    }
    let wide = &class_buf[..class_len];

    // Zero-allocation pre-filter for standard Win32 dialogs, menus, shell chrome, and Easilith windows.
    if matches_class_list(wide, IGNORED_CLASSES) {
        return None;
    }

    let exe_name = query_window_exe_name(hwnd)?;
    if exe_name.is_empty() {
        return None;
    }

    let class_name = String::from_utf16_lossy(wide);
    Some((exe_name, class_name))
}

unsafe fn capture_window_entry_with_info(
    hwnd: HWND,
    exe_name: String,
    class_name: String,
    monitors: &[MonitorDescriptor],
    monitor_topology: String,
) -> Option<SavedWindowEntry> {
    let mut wp = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    GetWindowPlacement(hwnd, &mut wp).ok()?;

    let normal_w = wp.rcNormalPosition.right.saturating_sub(wp.rcNormalPosition.left);
    let normal_h = wp.rcNormalPosition.bottom.saturating_sub(wp.rcNormalPosition.top);
    if normal_w < 100 || normal_h < 60 {
        return None;
    }

    let (off_x, off_y) = get_primary_workspace_offset();
    let normal_screen = RECT {
        left: wp.rcNormalPosition.left.saturating_add(off_x),
        top: wp.rcNormalPosition.top.saturating_add(off_y),
        right: wp.rcNormalPosition.right.saturating_add(off_x),
        bottom: wp.rcNormalPosition.bottom.saturating_add(off_y),
    };
    let normal_saved = SavedRect::from(normal_screen);
    if !normal_saved.is_sane() {
        return None;
    }

    let target_hmon = if IsIconic(hwnd).as_bool() {
        hmonitor_for_rect(&normal_screen)
    } else {
        hmonitor_for_window(hwnd).or_else(|| hmonitor_for_rect(&normal_screen))
    }?;
    let mon = monitors.iter().find(|m| m.handle == target_hmon)?;

    let is_maximized = wp.showCmd == SW_SHOWMAXIMIZED.0 as u32
        || (wp.showCmd == SW_SHOWMINIMIZED.0 as u32
            && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0);

    let app_key = build_app_key(&exe_name, &class_name);
    Some(SavedWindowEntry {
        app_key,
        monitor_topology,
        exe_name,
        class_name,
        monitor_id: mon.device_id.clone(),
        saved_work_area: Some(SavedRect::from(mon.rc_work)),
        saved_dpi: mon.dpi.clamp(96, 480),
        normal_screen_rect: normal_saved,
        is_maximized,
        is_excluded: false,
        last_used: now_unix_secs(),
    })
}

unsafe fn apply_saved_window_entry(
    hwnd: HWND,
    entry: &SavedWindowEntry,
    monitors: &[MonitorDescriptor],
) {
    let margins = if !IsIconic(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool() {
        get_shadow_border_margins(hwnd).unwrap_or_default()
    } else {
        RECT::default()
    };

    let target_screen_rect = if let Some(mon) = monitors
        .iter()
        .find(|m| m.device_id.eq_ignore_ascii_case(&entry.monitor_id))
    {
        compute_rect_on_connected_monitor(entry, mon, margins)
    } else if let Some(primary) = monitors
        .iter()
        .find(|m| m.is_primary)
        .cloned()
        .or_else(get_primary_monitor)
    {
        compute_centered_rect_on_monitor(entry, &primary, margins)
    } else {
        return;
    };

    apply_screen_rect_to_window(hwnd, target_screen_rect, entry.is_maximized);
}

unsafe fn apply_screen_rect_to_window(hwnd: HWND, target_screen_rect: RECT, maximize: bool) {
    let (off_x, off_y) = get_primary_workspace_offset();
    let workspace_rect = RECT {
        left: target_screen_rect.left.saturating_sub(off_x),
        top: target_screen_rect.top.saturating_sub(off_y),
        right: target_screen_rect.right.saturating_sub(off_x),
        bottom: target_screen_rect.bottom.saturating_sub(off_y),
    };

    // For maximized windows on secondary/mixed-DPI monitors, move normally first (without
    // WPF_ASYNCWINDOWPLACEMENT) and then call SW_MAXIMIZE so Windows latches onto the target monitor.
    if maximize && !IsIconic(hwnd).as_bool() && is_window_responsive(hwnd) {
        let wp_normal = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            showCmd: SW_SHOWNORMAL.0 as u32,
            ptMinPosition: POINT { x: -1, y: -1 },
            ptMaxPosition: POINT { x: -1, y: -1 },
            rcNormalPosition: workspace_rect,
            ..Default::default()
        };
        let _ = SetWindowPlacement(hwnd, &wp_normal);
        if !IsZoomed(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }
        return;
    }

    let wp = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        flags: WPF_ASYNCWINDOWPLACEMENT,
        showCmd: if maximize {
            SW_SHOWMAXIMIZED.0 as u32
        } else {
            SW_SHOWNORMAL.0 as u32
        },
        ptMinPosition: POINT { x: -1, y: -1 },
        ptMaxPosition: POINT { x: -1, y: -1 },
        rcNormalPosition: workspace_rect,
        ..Default::default()
    };

    let _ = SetWindowPlacement(hwnd, &wp);
}

fn rect_has_visible_overlap(rect: RECT, work: RECT, min_w: i32, min_h: i32) -> bool {
    let overlap_w = rect.right.min(work.right).saturating_sub(rect.left.max(work.left));
    let overlap_h = rect.bottom.min(work.bottom).saturating_sub(rect.top.max(work.top));
    overlap_w >= min_w && overlap_h >= min_h
}

/// Ensures a window is not just slightly overlapping a monitor edge, and that normal windows
/// have a grabbable portion of their titlebar inside `work`.
fn is_window_reachable_on_monitor(rect: RECT, work: RECT, is_maximized: bool) -> bool {
    if is_maximized {
        return rect_has_visible_overlap(rect, work, 120, 80);
    }
    if !rect_has_visible_overlap(rect, work, 80, 40) {
        return false;
    }
    let caption_band = RECT {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.top.saturating_add(36).min(rect.bottom),
    };
    rect_has_visible_overlap(caption_band, work, 80, 20)
}

fn rects_differ_significantly(a: RECT, b: RECT, tol: i32) -> bool {
    a.left.saturating_sub(b.left).abs() > tol
        || a.top.saturating_sub(b.top).abs() > tol
        || a.right.saturating_sub(b.right).abs() > tol
        || a.bottom.saturating_sub(b.bottom).abs() > tol
}

fn expanded_work_area(work: RECT, margins: RECT) -> RECT {
    RECT {
        left: work.left.saturating_sub(margins.left.max(0)),
        top: work.top.saturating_sub(margins.top.max(0)),
        right: work.right.saturating_add(margins.right.max(0)),
        bottom: work.bottom.saturating_add(margins.bottom.max(0)),
    }
}

fn compute_rect_on_connected_monitor(
    entry: &SavedWindowEntry,
    mon: &MonitorDescriptor,
    margins: RECT,
) -> RECT {
    let cur_work = mon.rc_work;
    let cur_w = cur_work.right.saturating_sub(cur_work.left).max(160);
    let cur_h = cur_work.bottom.saturating_sub(cur_work.top).max(120);
    let bounds = expanded_work_area(cur_work, margins);
    let max_w = bounds.right.saturating_sub(bounds.left).max(160);
    let max_h = bounds.bottom.saturating_sub(bounds.top).max(120);

    let saved_work = entry
        .saved_work_area
        .unwrap_or_else(|| SavedRect::from(cur_work));
    let saved_w = saved_work.right.saturating_sub(saved_work.left).max(1);
    let saved_h = saved_work.bottom.saturating_sub(saved_work.top).max(1);

    let orig_w = entry
        .normal_screen_rect
        .right
        .saturating_sub(entry.normal_screen_rect.left)
        .max(100);
    let orig_h = entry
        .normal_screen_rect
        .bottom
        .saturating_sub(entry.normal_screen_rect.top)
        .max(60);

    let saved_dpi = entry.saved_dpi.clamp(96, 480) as f64;
    let cur_dpi = mon.dpi.clamp(96, 480) as f64;

    if cur_work.left == saved_work.left
        && cur_work.top == saved_work.top
        && cur_work.right == saved_work.right
        && cur_work.bottom == saved_work.bottom
        && entry.saved_dpi == mon.dpi
    {
        return clamp_rect_to_work_area(RECT::from(entry.normal_screen_rect), cur_work, margins);
    }

    let dpi_ratio = cur_dpi / saved_dpi;
    let res_ratio_x = cur_w as f64 / saved_w as f64;
    let res_ratio_y = cur_h as f64 / saved_h as f64;
    let dpi_changed = (dpi_ratio - 1.0).abs() > 0.01;
    let res_changed_x = (res_ratio_x - 1.0).abs() > 0.01;
    let res_changed_y = (res_ratio_y - 1.0).abs() > 0.01;

    // When both DPI and resolution change, keep screen-share proportionality for large windows
    // (>= 60% of the saved work area) and preserve logical DPI size for smaller windows.
    let scale_x = if dpi_changed && res_changed_x {
        if (orig_w as f64 / saved_w as f64) >= 0.6 {
            res_ratio_x
        } else {
            dpi_ratio
        }
    } else if dpi_changed {
        dpi_ratio
    } else {
        res_ratio_x
    };
    let scale_y = if dpi_changed && res_changed_y {
        if (orig_h as f64 / saved_h as f64) >= 0.6 {
            res_ratio_y
        } else {
            dpi_ratio
        }
    } else if dpi_changed {
        dpi_ratio
    } else {
        res_ratio_y
    };

    let new_w = ((orig_w as f64 * scale_x).round() as i32).clamp(160, max_w);
    let new_h = ((orig_h as f64 * scale_y).round() as i32).clamp(100, max_h);

    let rel_x = (entry.normal_screen_rect.left.saturating_sub(saved_work.left)) as f64
        / saved_w as f64;
    let rel_y = (entry.normal_screen_rect.top.saturating_sub(saved_work.top)) as f64
        / saved_h as f64;

    let new_left = cur_work
        .left
        .saturating_add((rel_x * cur_w as f64).round() as i32)
        .clamp(
            bounds.left,
            bounds.right.saturating_sub(new_w).max(bounds.left),
        );
    let new_top = cur_work
        .top
        .saturating_add((rel_y * cur_h as f64).round() as i32)
        .clamp(
            bounds.top,
            bounds.bottom.saturating_sub(new_h).max(bounds.top),
        );

    RECT {
        left: new_left,
        top: new_top,
        right: new_left.saturating_add(new_w),
        bottom: new_top.saturating_add(new_h),
    }
}

fn compute_centered_rect_on_monitor(
    entry: &SavedWindowEntry,
    mon: &MonitorDescriptor,
    margins: RECT,
) -> RECT {
    let bounds = expanded_work_area(mon.rc_work, margins);
    let work_w = bounds.right.saturating_sub(bounds.left).max(160);
    let work_h = bounds.bottom.saturating_sub(bounds.top).max(120);

    let saved_dpi = entry.saved_dpi.clamp(96, 480) as f64;
    let cur_dpi = mon.dpi.clamp(96, 480) as f64;
    let ratio = cur_dpi / saved_dpi;

    let orig_w = entry
        .normal_screen_rect
        .right
        .saturating_sub(entry.normal_screen_rect.left)
        .max(200);
    let orig_h = entry
        .normal_screen_rect
        .bottom
        .saturating_sub(entry.normal_screen_rect.top)
        .max(140);

    let min_w = 200.min(work_w);
    let min_h = 140.min(work_h);
    let target_w = ((orig_w as f64 * ratio).round() as i32).clamp(min_w, work_w);
    let target_h = ((orig_h as f64 * ratio).round() as i32).clamp(min_h, work_h);

    let left = bounds.left.saturating_add((work_w - target_w) / 2);
    let top = bounds.top.saturating_add((work_h - target_h) / 2);

    RECT {
        left,
        top,
        right: left.saturating_add(target_w),
        bottom: top.saturating_add(target_h),
    }
}

fn clamp_rect_to_work_area(rect: RECT, work: RECT, margins: RECT) -> RECT {
    let bounds = expanded_work_area(work, margins);
    let work_w = bounds.right.saturating_sub(bounds.left).max(160);
    let work_h = bounds.bottom.saturating_sub(bounds.top).max(120);
    let w = rect.right.saturating_sub(rect.left).clamp(160, work_w);
    let h = rect.bottom.saturating_sub(rect.top).clamp(100, work_h);

    let left = rect
        .left
        .clamp(bounds.left, bounds.right.saturating_sub(w).max(bounds.left));
    let top = rect
        .top
        .clamp(bounds.top, bounds.bottom.saturating_sub(h).max(bounds.top));

    RECT {
        left,
        top,
        right: left.saturating_add(w),
        bottom: top.saturating_add(h),
    }
}
