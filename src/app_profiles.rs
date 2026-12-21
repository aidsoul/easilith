use crate::config::query_window_exe_name;
use crate::hooks::HookEvent;
use crate::storage::{
    delete_app_profile_offline, load_app_profiles_offline, upsert_app_profile_offline,
    AppProfileRecord,
};
use crate::window_filter::{WinEventSubscription, SUB_APP_PROFILES};
use crossbeam_channel::Sender;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    OnceLock, RwLock,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{EVENT_SYSTEM_FOREGROUND, OBJID_WINDOW};

static PROFILES: OnceLock<RwLock<HashMap<String, AppProfileRecord>>> = OnceLock::new();
static PROFILE_COUNT: AtomicUsize = AtomicUsize::new(0);
static SNAP_EXCLUDED_COUNT: AtomicUsize = AtomicUsize::new(0);
static MEM_EXCLUDED_COUNT: AtomicUsize = AtomicUsize::new(0);
static NEED_FG_TRACKING: AtomicBool = AtomicBool::new(false);
static MODULE_ENABLED: AtomicBool = AtomicBool::new(true);

#[inline]
pub fn set_enabled(enabled: bool) {
    MODULE_ENABLED.store(enabled, Ordering::Release);
}

fn map() -> &'static RwLock<HashMap<String, AppProfileRecord>> {
    PROFILES.get_or_init(|| RwLock::new(HashMap::new()))
}

fn rebuild_counters(profiles: &HashMap<String, AppProfileRecord>) {
    let mut snap_excl = 0usize;
    let mut mem_excl = 0usize;
    let mut need_fg = false;
    for rec in profiles.values() {
        if rec.exclude_window_snap {
            snap_excl += 1;
        }
        if rec.exclude_window_memory {
            mem_excl += 1;
        }
        if rec.needs_foreground_tracking() {
            need_fg = true;
        }
    }
    PROFILE_COUNT.store(profiles.len(), Ordering::Release);
    SNAP_EXCLUDED_COUNT.store(snap_excl, Ordering::Release);
    MEM_EXCLUDED_COUNT.store(mem_excl, Ordering::Release);
    NEED_FG_TRACKING.store(need_fg, Ordering::Release);
}

pub fn replace_all(records: &[AppProfileRecord]) {
    if let Ok(mut guard) = map().write() {
        guard.clear();
        for rec in records {
            if let Some(exe) = AppProfileRecord::normalize_exe_name(&rec.exe_name) {
                let mut normalized = rec.clone();
                normalized.exe_name = exe.clone();
                guard.insert(exe, normalized);
            }
        }
        rebuild_counters(&guard);
    }
}

pub fn init_from_disk() {
    let records = load_app_profiles_offline();
    replace_all(&records);
}

pub fn snapshot_sorted() -> Vec<AppProfileRecord> {
    let Ok(guard) = map().read() else {
        return Vec::new();
    };
    let mut list: Vec<AppProfileRecord> = guard.values().cloned().collect();
    list.sort_by(|a, b| a.exe_name.cmp(&b.exe_name));
    list
}

pub fn upsert_and_reload(profile: &AppProfileRecord) -> Result<Vec<AppProfileRecord>, String> {
    let list = upsert_app_profile_offline(profile)?;
    replace_all(&list);
    Ok(list)
}

pub fn delete_and_reload(exe_name: &str) -> Result<Vec<AppProfileRecord>, String> {
    let list = delete_app_profile_offline(exe_name)?;
    replace_all(&list);
    Ok(list)
}

#[inline]
pub fn count() -> usize {
    PROFILE_COUNT.load(Ordering::Acquire)
}

#[inline]
pub fn needs_foreground_tracking() -> bool {
    MODULE_ENABLED.load(Ordering::Acquire) && NEED_FG_TRACKING.load(Ordering::Acquire)
}

#[inline]
pub fn is_exe_snap_excluded(exe_name: &str) -> bool {
    if !MODULE_ENABLED.load(Ordering::Acquire)
        || SNAP_EXCLUDED_COUNT.load(Ordering::Acquire) == 0
        || exe_name.is_empty()
    {
        return false;
    }
    let key = exe_name.to_ascii_lowercase();
    map()
        .read()
        .ok()
        .and_then(|g| g.get(&key).map(|r| r.exclude_window_snap))
        .unwrap_or(false)
}

#[inline]
pub fn is_hwnd_snap_excluded(hwnd: HWND) -> bool {
    if !MODULE_ENABLED.load(Ordering::Acquire)
        || SNAP_EXCLUDED_COUNT.load(Ordering::Acquire) == 0
        || hwnd.0.is_null()
    {
        return false;
    }
    let Some(exe_name) = query_window_exe_name(hwnd) else {
        return false;
    };
    is_exe_snap_excluded(&exe_name)
}

#[inline]
pub fn is_exe_memory_excluded(exe_name: &str) -> bool {
    if !MODULE_ENABLED.load(Ordering::Acquire)
        || MEM_EXCLUDED_COUNT.load(Ordering::Acquire) == 0
        || exe_name.is_empty()
    {
        return false;
    }
    let key = exe_name.to_ascii_lowercase();
    map()
        .read()
        .ok()
        .and_then(|g| g.get(&key).map(|r| r.exclude_window_memory))
        .unwrap_or(false)
}

#[inline]
pub fn get_profile_for_exe(exe_name: &str) -> Option<AppProfileRecord> {
    if !MODULE_ENABLED.load(Ordering::Acquire)
        || PROFILE_COUNT.load(Ordering::Acquire) == 0
        || exe_name.is_empty()
    {
        return None;
    }
    let key = exe_name.to_ascii_lowercase();
    map().read().ok()?.get(&key).cloned()
}

pub fn estimated_ram_bytes() -> u64 {
    let n = PROFILE_COUNT.load(Ordering::Acquire) as u64;
    if n == 0 {
        0
    } else {
        n.saturating_mul(std::mem::size_of::<AppProfileRecord>() as u64 + 48)
    }
}

/// Lightweight RAII controller that attaches to the unified `WinEventDispatcher`
/// strictly when `enable_app_profiles_module` is ON and at least one profile uses
/// `force_borderless` or `auto_free_cursor`.
pub struct AppProfilesController {
    _sub: WinEventSubscription,
}

impl AppProfilesController {
    pub fn start(hook_tx: Sender<HookEvent>) -> Option<Self> {
        let on_event = std::sync::Arc::new(move |event: u32, hwnd: HWND, id_object: i32, id_child: i32| {
            if event == EVENT_SYSTEM_FOREGROUND
                && !hwnd.0.is_null()
                && id_object == OBJID_WINDOW.0
                && id_child == 0
            {
                let _ = hook_tx.try_send(HookEvent::ForegroundWindowChanged(hwnd.0 as isize));
            }
        });
        let sub = WinEventSubscription::subscribe(SUB_APP_PROFILES, on_event, None)?;
        Some(Self { _sub: sub })
    }
}
