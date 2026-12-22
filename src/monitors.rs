use std::collections::HashMap;
use std::mem::size_of;
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::PCWSTR;
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME,
    QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{BOOL, ERROR_SUCCESS, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, MonitorFromRect,
    MonitorFromWindow, DISPLAY_DEVICEW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

const MONITORINFOF_PRIMARY_FLAG: u32 = 0x0000_0001;
const DISPLAY_DEVICE_ACTIVE_FLAG: u32 = 0x0000_0001;
const EDD_GET_DEVICE_INTERFACE_NAME_FLAG: u32 = 0x0000_0001;

#[derive(Debug, Clone)]
pub struct MonitorDescriptor {
    pub handle: HMONITOR,
    pub rc_monitor: RECT,
    pub rc_work: RECT,
    pub is_primary: bool,
    /// Stable hardware PnP/EDID DeviceID from `DISPLAY_DEVICEW` (never just an index or `\\.\DISPLAY1`).
    pub device_id: String,
    /// Human-readable EDID monitor model (e.g. `"Dell U2723QE"`), falling back to `DeviceString`.
    pub friendly_name: String,
    /// Effective DPI for this monitor (default 96).
    pub dpi: u32,
}

impl MonitorDescriptor {
    /// Formats a user-facing label such as `"Экран 1 — Dell U2723QE"`.
    pub fn display_label(&self, index_one_based: usize) -> String {
        let trimmed = self.friendly_name.trim();
        if trimmed.is_empty() || is_generic_monitor_label(trimmed) {
            if self.is_primary {
                format!("Экран {} (основной)", index_one_based)
            } else {
                format!("Экран {}", index_one_based)
            }
        } else {
            format!("Экран {} — {}", index_one_based, trimmed)
        }
    }
}

fn is_generic_monitor_label(name: &str) -> bool {
    name.eq_ignore_ascii_case("Generic PnP Monitor")
        || name.eq_ignore_ascii_case("Generic Non-PnP Monitor")
        || name.eq_ignore_ascii_case("Универсальный монитор PnP")
        || name.eq_ignore_ascii_case("Универсальный монитор не PnP")
}

struct RawMonitorEntry {
    handle: HMONITOR,
    rc_monitor: RECT,
    rc_work: RECT,
    is_primary: bool,
    gdi_name: String,
    gdi_wide: [u16; 32],
    dpi: u32,
}

fn collect_raw_monitors() -> Vec<RawMonitorEntry> {
    let mut raw_list: Vec<RawMonitorEntry> = Vec::with_capacity(4);

    // SAFETY: Passes a valid mutable pointer to `raw_list`; callback runs synchronously.
    unsafe {
        let state_ptr = &mut raw_list as *mut Vec<RawMonitorEntry>;
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(monitor_enum_proc),
            LPARAM(state_ptr as isize),
        );
    }

    raw_list.sort_by(|a, b| {
        a.rc_monitor
            .left
            .cmp(&b.rc_monitor.left)
            .then_with(|| a.rc_monitor.top.cmp(&b.rc_monitor.top))
    });
    raw_list
}

/// Fast monitor enumeration using only `EnumDisplayMonitors` + `GetMonitorInfoW` + DPI.
/// Avoids `EnumDisplayDevicesW` and CCD display-driver round-trips on hot paths.
pub fn enumerate_monitors_fast() -> Vec<MonitorDescriptor> {
    collect_raw_monitors()
        .into_iter()
        .map(|raw| MonitorDescriptor {
            handle: raw.handle,
            rc_monitor: raw.rc_monitor,
            rc_work: raw.rc_work,
            is_primary: raw.is_primary,
            device_id: raw.gdi_name,
            friendly_name: String::new(),
            dpi: raw.dpi,
        })
        .collect()
}

struct CachedHwIds {
    signature: Vec<(isize, String)>,
    entries: Arc<HashMap<String, (String, String)>>,
}

fn hw_id_cache() -> &'static Mutex<Option<CachedHwIds>> {
    static CACHE: OnceLock<Mutex<Option<CachedHwIds>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// Drops cached `EnumDisplayDevicesW` hardware IDs so subsequent topology queries re-probe
/// active monitors after `WM_DISPLAYCHANGE`, `WM_POWERBROADCAST`, or `TaskbarCreated`.
pub fn invalidate_hw_id_cache() {
    if let Ok(mut guard) = hw_id_cache().lock() {
        *guard = None;
    }
}

/// Enumerates active monitors with stable hardware `DeviceID` (`EnumDisplayDevicesW`),
/// skipping expensive CCD EDID friendly-name queries (`QueryDisplayConfig`) and caching
/// `EnumDisplayDevicesW` lookups while the active `(HMONITOR, gdi_name)` set is unchanged.
pub fn enumerate_monitors_with_ids() -> Vec<MonitorDescriptor> {
    let raw_list = collect_raw_monitors();
    let signature: Vec<(isize, String)> = raw_list
        .iter()
        .map(|raw| (raw.handle.0 as isize, raw.gdi_name.clone()))
        .collect();

    let cached_map = hw_id_cache()
        .lock()
        .ok()
        .and_then(|guard| {
            guard
                .as_ref()
                .filter(|c| c.signature == signature)
                .map(|c| Arc::clone(&c.entries))
        });

    let entries = match cached_map {
        Some(map) => map,
        None => {
            let mut fresh = HashMap::with_capacity(raw_list.len());
            for raw in &raw_list {
                let hw = query_monitor_hardware_id(&raw.gdi_wide);
                fresh.insert(raw.gdi_name.clone(), hw);
            }
            let fresh = Arc::new(fresh);
            if let Ok(mut guard) = hw_id_cache().lock() {
                *guard = Some(CachedHwIds {
                    signature,
                    entries: Arc::clone(&fresh),
                });
            }
            fresh
        }
    };

    raw_list
        .into_iter()
        .map(|raw| {
            let (hw_device_id, device_string) = entries
                .get(&raw.gdi_name)
                .cloned()
                .unwrap_or_default();
            let device_id = if !hw_device_id.is_empty() {
                hw_device_id
            } else {
                raw.gdi_name
            };
            MonitorDescriptor {
                handle: raw.handle,
                rc_monitor: raw.rc_monitor,
                rc_work: raw.rc_work,
                is_primary: raw.is_primary,
                device_id,
                friendly_name: device_string,
                dpi: raw.dpi,
            }
        })
        .collect()
}

/// Computes a stable, deterministic topology key for the currently connected set of monitors.
/// Sorts normalized hardware `DeviceID`s lexicographically and hashes them with 128-bit FNV-1a
/// so monitor enumeration order changes after sleep/hotplug still produce the exact same key.
pub fn compute_monitor_topology(monitors: &[MonitorDescriptor]) -> String {
    const FNV_OFFSET_BASIS_128: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const FNV_PRIME_128: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

    let mut ids: Vec<String> = monitors
        .iter()
        .map(|m| m.device_id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect();
    ids.sort();
    ids.dedup();

    if ids.is_empty() {
        return "m0_default".into();
    }

    let mut hash = FNV_OFFSET_BASIS_128;
    for (idx, id) in ids.iter().enumerate() {
        if idx > 0 {
            hash ^= b'|' as u128;
            hash = hash.wrapping_mul(FNV_PRIME_128);
        }
        for &byte in id.as_bytes() {
            hash ^= byte as u128;
            hash = hash.wrapping_mul(FNV_PRIME_128);
        }
    }

    format!("m{}_{:032x}", ids.len(), hash)
}

/// Full monitor enumeration via `EnumDisplayMonitors` + `EnumDisplayDevicesW` + CCD EDID friendly names
/// (`QueryDisplayConfig` / `DisplayConfigGetDeviceInfo`). Use for UI settings dropdowns only.
pub fn enumerate_monitors() -> Vec<MonitorDescriptor> {
    let raw_list = collect_raw_monitors();
    let ccd_names = query_ccd_friendly_names();

    raw_list
        .into_iter()
        .map(|raw| {
            let (hw_device_id, device_string) = query_monitor_hardware_id(&raw.gdi_wide);
            let ccd_friendly = ccd_names
                .get(&raw.gdi_name.to_ascii_uppercase())
                .cloned()
                .unwrap_or_default();

            let device_id = if !hw_device_id.is_empty() {
                hw_device_id
            } else {
                raw.gdi_name
            };

            let friendly_name = if !ccd_friendly.is_empty() {
                ccd_friendly
            } else if !device_string.is_empty() {
                device_string
            } else {
                String::new()
            };

            MonitorDescriptor {
                handle: raw.handle,
                rc_monitor: raw.rc_monitor,
                rc_work: raw.rc_work,
                is_primary: raw.is_primary,
                device_id,
                friendly_name,
                dpi: raw.dpi,
            }
        })
        .collect()
}

unsafe extern "system" fn monitor_enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _lprc: *mut RECT,
    dwdata: LPARAM,
) -> BOOL {
    if hmonitor.is_invalid() || dwdata.0 == 0 {
        return BOOL::from(true);
    }

    let monitors = &mut *(dwdata.0 as *mut Vec<RawMonitorEntry>);

    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;

    // SAFETY: `info.monitorInfo.cbSize` is initialized to `size_of::<MONITORINFOEXW>()`.
    if GetMonitorInfoW(
        hmonitor,
        &mut info as *mut MONITORINFOEXW as *mut MONITORINFO,
    )
    .as_bool()
    {
        let gdi_name = wide_slice_to_string(&info.szDevice);
        let dpi = query_monitor_dpi(hmonitor);
        monitors.push(RawMonitorEntry {
            handle: hmonitor,
            rc_monitor: info.monitorInfo.rcMonitor,
            rc_work: info.monitorInfo.rcWork,
            is_primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0,
            gdi_name,
            gdi_wide: info.szDevice,
            dpi,
        });
    }

    BOOL::from(true)
}

/// Queries the hardware `DeviceID` (PnP/EDID interface path) and `DeviceString` for a GDI display
/// adapter name (`\\.\DISPLAY1`) via `EnumDisplayDevicesW`.
fn query_monitor_hardware_id(gdi_device_wide: &[u16; 32]) -> (String, String) {
    // SAFETY: Calls EnumDisplayDevicesW with properly initialized `cb` field and null-terminated wide string.
    unsafe {
        let mut fallback_id = String::new();
        let mut fallback_str = String::new();

        let mut dev_idx = 0u32;
        loop {
            let mut dd = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };

            let ok = EnumDisplayDevicesW(
                PCWSTR(gdi_device_wide.as_ptr()),
                dev_idx,
                &mut dd,
                EDD_GET_DEVICE_INTERFACE_NAME_FLAG,
            )
            .as_bool();
            if !ok {
                break;
            }

            let dev_id = wide_slice_to_string(&dd.DeviceID);
            let dev_str = wide_slice_to_string(&dd.DeviceString);

            if (dd.StateFlags & DISPLAY_DEVICE_ACTIVE_FLAG) != 0 && !dev_id.is_empty() {
                return (dev_id, dev_str);
            }

            if fallback_id.is_empty() && !dev_id.is_empty() {
                fallback_id = dev_id;
            }
            if fallback_str.is_empty() && !dev_str.is_empty() {
                fallback_str = dev_str;
            }

            dev_idx += 1;
            if dev_idx >= 16 {
                break;
            }
        }

        // Fallback without EDD_GET_DEVICE_INTERFACE_NAME if interface path was unavailable.
        if fallback_id.is_empty() {
            let mut dd = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if EnumDisplayDevicesW(PCWSTR(gdi_device_wide.as_ptr()), 0, &mut dd, 0).as_bool() {
                let dev_id = wide_slice_to_string(&dd.DeviceID);
                let dev_str = wide_slice_to_string(&dd.DeviceString);
                if !dev_id.is_empty() {
                    fallback_id = dev_id;
                }
                if fallback_str.is_empty() && !dev_str.is_empty() {
                    fallback_str = dev_str;
                }
            }
        }

        (fallback_id, fallback_str)
    }
}

/// Queries EDID friendly monitor names (e.g. `"Dell U2723QE"`) mapped by uppercase GDI device name
/// (`\\.\DISPLAY1`) using Windows CCD API (`QueryDisplayConfig` + `DisplayConfigGetDeviceInfo`).
fn query_ccd_friendly_names() -> HashMap<String, String> {
    let mut map = HashMap::new();

    // SAFETY: Standard CCD query with dynamic buffer sizing and bounded retry on topology change.
    unsafe {
        for _ in 0..3 {
            let mut path_count: u32 = 0;
            let mut mode_count: u32 = 0;
            if GetDisplayConfigBufferSizes(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                &mut mode_count,
            ) != ERROR_SUCCESS
            {
                return map;
            }

            if path_count == 0 {
                return map;
            }

            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];

            let status = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            );
            if status != ERROR_SUCCESS {
                continue;
            }

            paths.truncate(path_count as usize);

            for path in &paths {
                let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
                src_name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
                src_name.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
                src_name.header.adapterId = path.sourceInfo.adapterId;
                src_name.header.id = path.sourceInfo.id;

                if DisplayConfigGetDeviceInfo(&mut src_name.header) != 0 {
                    continue;
                }
                let gdi_name = wide_slice_to_string(&src_name.viewGdiDeviceName);
                if gdi_name.is_empty() {
                    continue;
                }

                let mut tgt_name = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
                tgt_name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
                tgt_name.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
                tgt_name.header.adapterId = path.targetInfo.adapterId;
                tgt_name.header.id = path.targetInfo.id;

                if DisplayConfigGetDeviceInfo(&mut tgt_name.header) != 0 {
                    continue;
                }
                let friendly = wide_slice_to_string(&tgt_name.monitorFriendlyDeviceName);
                if !friendly.is_empty() {
                    map.insert(gdi_name.to_ascii_uppercase(), friendly);
                }
            }

            break;
        }
    }

    map
}

/// Fast monitor query for hot window operations (does not invoke CCD/EnumDisplayDevicesW).
pub fn get_monitor_for_window(hwnd: HWND) -> Option<MonitorDescriptor> {
    if hwnd.0.is_null() {
        return None;
    }

    // SAFETY: MonitorFromWindow returns the nearest valid HMONITOR, and cbSize is initialized.
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        monitor_descriptor_from_hmonitor_fast(hmon)
    }
}

/// Returns the monitor containing the specified screen coordinates (`MonitorFromPoint` + `GetMonitorInfoW`).
pub fn get_monitor_at_point(pt: POINT) -> Option<MonitorDescriptor> {
    // SAFETY: MonitorFromPoint resolves the containing/nearest monitor for `pt`.
    unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        monitor_descriptor_from_hmonitor_fast(hmon)
    }
}

/// Returns the monitor containing the current cursor position (`GetCursorPos` + `MonitorFromPoint` + `GetMonitorInfoW`).
pub fn get_monitor_at_cursor() -> Option<MonitorDescriptor> {
    // SAFETY: Queries global cursor screen coordinates and resolves the containing monitor.
    unsafe {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt).ok()?;
        get_monitor_at_point(pt)
    }
}

/// Finds a currently connected monitor matching its stable hardware `device_id` without CCD queries.
pub fn get_monitor_by_device_id(device_id: &str) -> Option<MonitorDescriptor> {
    if device_id.is_empty() {
        return None;
    }
    enumerate_monitors_with_ids()
        .into_iter()
        .find(|m| m.device_id.eq_ignore_ascii_case(device_id))
}

/// Returns the current primary monitor in O(1) without enumerating all displays or querying CCD.
pub fn get_primary_monitor() -> Option<MonitorDescriptor> {
    // SAFETY: MONITOR_DEFAULTTOPRIMARY resolves the primary monitor handle directly.
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        monitor_descriptor_from_hmonitor_fast(hmon)
    }
    .or_else(|| enumerate_monitors_fast().into_iter().next())
}

/// Computes the primary monitor's workspace-to-screen coordinate offset `(dx, dy)` in a single
/// allocation-free syscall. `WINDOWPLACEMENT.rcNormalPosition` uses workspace coordinates shifted by this delta.
pub fn get_primary_workspace_offset() -> (i32, i32) {
    // SAFETY: MONITOR_DEFAULTTOPRIMARY + GetMonitorInfoW with initialized cbSize.
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if !hmon.is_invalid() {
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                return (
                    mi.rcWork.left.saturating_sub(mi.rcMonitor.left),
                    mi.rcWork.top.saturating_sub(mi.rcMonitor.top),
                );
            }
        }
    }
    (0, 0)
}

/// Returns the nearest `HMONITOR` for `hwnd` (fast single syscall).
pub fn hmonitor_for_window(hwnd: HWND) -> Option<HMONITOR> {
    if hwnd.0.is_null() {
        return None;
    }
    // SAFETY: Read-only handle query.
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if hmon.is_invalid() {
        None
    } else {
        Some(hmon)
    }
}

/// Returns the nearest `HMONITOR` intersecting `rect` (fast single syscall).
pub fn hmonitor_for_rect(rect: &RECT) -> Option<HMONITOR> {
    // SAFETY: Read-only rect query.
    let hmon = unsafe { MonitorFromRect(rect as *const RECT, MONITOR_DEFAULTTONEAREST) };
    if hmon.is_invalid() {
        None
    } else {
        Some(hmon)
    }
}

unsafe fn monitor_descriptor_from_hmonitor_fast(hmon: HMONITOR) -> Option<MonitorDescriptor> {
    if hmon.is_invalid() {
        return None;
    }

    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if !GetMonitorInfoW(
        hmon,
        &mut info as *mut MONITORINFOEXW as *mut MONITORINFO,
    )
    .as_bool()
    {
        return None;
    }

    let gdi_name = wide_slice_to_string(&info.szDevice);
    let dpi = query_monitor_dpi(hmon);
    Some(MonitorDescriptor {
        handle: hmon,
        rc_monitor: info.monitorInfo.rcMonitor,
        rc_work: info.monitorInfo.rcWork,
        is_primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0,
        device_id: gdi_name,
        friendly_name: String::new(),
        dpi,
    })
}

pub fn get_adjacent_monitor(current: HMONITOR, direction: isize) -> Option<MonitorDescriptor> {
    let list = enumerate_monitors_fast();
    if list.len() < 2 {
        return list.into_iter().next();
    }

    let idx = list.iter().position(|m| m.handle == current).unwrap_or(0);
    let len = list.len() as isize;
    let next_idx = ((idx as isize + direction).rem_euclid(len)) as usize;
    list.into_iter().nth(next_idx)
}

pub fn get_window_dpi(hwnd: HWND) -> u32 {
    if hwnd.0.is_null() {
        return 96;
    }
    // SAFETY: GetDpiForWindow returns 0 if `hwnd` is invalid; falls back to GetDpiForSystem.
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        if dpi > 0 {
            dpi
        } else {
            let sys_dpi = GetDpiForSystem();
            if sys_dpi > 0 { sys_dpi } else { 96 }
        }
    }
}

unsafe fn query_monitor_dpi(hmonitor: HMONITOR) -> u32 {
    let mut dpi_x: u32 = 96;
    let mut dpi_y: u32 = 96;
    if GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok() && dpi_x > 0 {
        dpi_x
    } else {
        let sys_dpi = GetDpiForSystem();
        if sys_dpi > 0 { sys_dpi } else { 96 }
    }
}

fn wide_slice_to_string(slice: &[u16]) -> String {
    let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..len])
}

#[repr(C)]
struct DisplayConfigGetAdvancedColorInfo {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    value: u32,
    color_encoding: i32,
    bits_per_color_channel: u32,
}

const DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_ID: DISPLAYCONFIG_DEVICE_INFO_TYPE =
    DISPLAYCONFIG_DEVICE_INFO_TYPE(9);
const ADVANCED_COLOR_ENABLED_BIT: u32 = 1 << 1;

unsafe fn query_target_hdr_enabled(path: &DISPLAYCONFIG_PATH_INFO) -> bool {
    let mut info = DisplayConfigGetAdvancedColorInfo {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_ID,
            size: size_of::<DisplayConfigGetAdvancedColorInfo>() as u32,
            adapterId: path.targetInfo.adapterId,
            id: path.targetInfo.id,
        },
        value: 0,
        color_encoding: 0,
        bits_per_color_channel: 0,
    };
    DisplayConfigGetDeviceInfo(&mut info.header) == 0
        && (info.value & ADVANCED_COLOR_ENABLED_BIT) != 0
}

unsafe fn query_active_display_paths() -> Vec<DISPLAYCONFIG_PATH_INFO> {
    for _ in 0..3 {
        let mut path_count: u32 = 0;
        let mut mode_count: u32 = 0;
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
            != ERROR_SUCCESS
            || path_count == 0
        {
            return Vec::new();
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        ) == ERROR_SUCCESS
        {
            paths.truncate(path_count as usize);
            return paths;
        }
    }
    Vec::new()
}

/// Returns `true` if any active display currently has Windows HDR (Advanced Color) enabled.
/// Uses `user32` CCD APIs without loading `dxgi.dll`, `d3d11.dll`, or GPU driver UMDs.
pub fn is_any_monitor_hdr_enabled() -> bool {
    unsafe {
        let paths = query_active_display_paths();
        paths.iter().any(|p| query_target_hdr_enabled(p))
    }
}

/// Returns `true` if `hmonitor` currently has Windows HDR (Advanced Color) enabled.
/// Uses `user32` CCD APIs without loading `dxgi.dll`, `d3d11.dll`, or GPU driver UMDs.
pub fn is_monitor_hdr_enabled(hmonitor: HMONITOR) -> bool {
    if hmonitor.is_invalid() {
        return false;
    }
    unsafe {
        let mut mon_info = MONITORINFOEXW::default();
        mon_info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(
            hmonitor,
            &mut mon_info as *mut MONITORINFOEXW as *mut MONITORINFO,
        )
        .as_bool()
        {
            return false;
        }
        let target_gdi = wide_slice_to_string(&mon_info.szDevice);
        if target_gdi.is_empty() {
            return false;
        }

        let paths = query_active_display_paths();
        for path in &paths {
            let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            src_name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            src_name.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            src_name.header.adapterId = path.sourceInfo.adapterId;
            src_name.header.id = path.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut src_name.header) != 0 {
                continue;
            }
            let src_gdi = wide_slice_to_string(&src_name.viewGdiDeviceName);
            if src_gdi.eq_ignore_ascii_case(&target_gdi) && query_target_hdr_enabled(path) {
                return true;
            }
        }
        false
    }
}
