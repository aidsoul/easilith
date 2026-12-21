use super::io;
use crate::ipc;
use crate::ui_common::{dialog::confirm_destructive, to_wide};
use crossbeam_channel::{bounded, Receiver};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::UNIX_EPOCH;
use windows::Win32::Foundation::{HWND, LPARAM, SYSTEMTIME, WPARAM};
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SW_SHOWNORMAL};

/// Posted to the History host window whenever a background thumbnail decode finishes.
pub const WM_APP_HISTORY_THUMB_READY: u32 = 0x8035;

/// Posted to the Screenshots module window when the daemon signals a new/edited screenshot.
pub const WM_APP_HISTORY_REFRESH: u32 = 0x8036;

const RUSSIAN_MONTHS_GENITIVE: [&str; 12] = [
    "января",
    "февраля",
    "марта",
    "апреля",
    "мая",
    "июня",
    "июля",
    "августа",
    "сентября",
    "октября",
    "ноября",
    "декабря",
];

const FO_DELETE: u32 = 0x0003;
const FOF_SILENT: u16 = 0x0004;
const FOF_NOCONFIRMATION: u16 = 0x0010;
const FOF_ALLOWUNDO: u16 = 0x0040;
const FOF_NOERRORUI: u16 = 0x0400;

#[cfg(windows)]
#[repr(C)]
struct ShFileOpStructW {
    hwnd: isize,
    w_func: u32,
    p_from: *const u16,
    p_to: *const u16,
    f_flags: u16,
    f_any_operations_aborted: i32,
    h_name_mappings: *mut c_void,
    lpsz_progress_title: *const u16,
}

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: isize,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
    fn ILCreateFromPathW(psz_path: *const u16) -> *mut c_void;
    fn SHOpenFolderAndSelectItems(
        pidl_folder: *const c_void,
        cidl: u32,
        apidl: *const *const c_void,
        dw_flags: u32,
    ) -> i32;
    fn ILFree(pidl: *mut c_void);
    fn SHFileOperationW(lp_file_op: *mut ShFileOpStructW) -> i32;
}

/// Metadata for a single screenshot discovered directly from the filesystem (no database).
#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub path: PathBuf,
    pub file_name: String,
    pub date_key: (u16, u8, u8),
    pub date_label: String,
    pub time_label: String,
    pub process_label: String,
    pub sort_key: u64,
}

/// Decoded aspect-fitted thumbnail payload returned by `ThumbnailLoader`.
pub struct ThumbResult {
    pub path: PathBuf,
    pub generation: u64,
    pub scroll_epoch: u64,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

pub struct ThumbRequest {
    pub path: PathBuf,
    pub max_w: u32,
    pub max_h: u32,
    pub generation: u64,
    pub scroll_epoch: u64,
}

struct ActiveThumbJob {
    path: PathBuf,
    generation: u64,
    latest_epoch: u64,
    canceled: Arc<AtomicBool>,
}

struct LoaderState {
    stop: bool,
    active: Option<ActiveThumbJob>,
    requests: Vec<ThumbRequest>,
}

struct LoaderShared {
    state: Mutex<LoaderState>,
    cv: Condvar,
}

/// On-demand background thumbnail worker spawned ONLY while the History tab is open.
/// Uses blocking `Condvar::wait()` (`0.0%` idle CPU), cancels stale queued/in-flight requests
/// on fast scroll, and joins cleanly on `Drop`.
pub struct ThumbnailLoader {
    shared: Arc<LoaderShared>,
    res_rx: Receiver<ThumbResult>,
    worker: Option<JoinHandle<()>>,
}

impl ThumbnailLoader {
    pub fn spawn(notify_hwnd: HWND) -> Self {
        let shared = Arc::new(LoaderShared {
            state: Mutex::new(LoaderState {
                stop: false,
                active: None,
                requests: Vec::new(),
            }),
            cv: Condvar::new(),
        });
        let (res_tx, res_rx) = bounded::<ThumbResult>(64);
        let hwnd_raw = notify_hwnd.0 as isize;
        let worker_shared = Arc::clone(&shared);

        let worker = thread::Builder::new()
            .name("easilith-thumbs".into())
            .spawn(move || {
                loop {
                    let (req, cancel_flag) = {
                        let mut guard = match worker_shared.state.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        while !guard.stop && guard.requests.is_empty() {
                            guard = match worker_shared.cv.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if guard.stop {
                            break;
                        }
                        let Some(req) = guard.requests.pop() else {
                            continue;
                        };
                        let cancel_flag = Arc::new(AtomicBool::new(false));
                        guard.active = Some(ActiveThumbJob {
                            path: req.path.clone(),
                            generation: req.generation,
                            latest_epoch: req.scroll_epoch,
                            canceled: Arc::clone(&cancel_flag),
                        });
                        (req, cancel_flag)
                    };

                    let is_canceled = || cancel_flag.load(Ordering::Acquire);
                    let mut decoded_payload: Option<(u32, u32, Vec<u32>)> = None;

                    if !is_canceled() {
                        decoded_payload =
                            io::load_screenshot_thumbnail(&req.path, req.max_w, req.max_h);
                    }

                    let (delivery_epoch, should_trim) = match worker_shared.state.lock() {
                        Ok(mut guard) => {
                            let active = guard.active.take();
                            let trim = !guard.stop && guard.requests.is_empty();
                            let epoch = if guard.stop || is_canceled() {
                                None
                            } else {
                                active.map(|a| a.latest_epoch)
                            };
                            (epoch, trim)
                        }
                        Err(_) => (None, false),
                    };
                    if should_trim {
                        ipc::trim_process_working_set();
                    }

                    if let (Some(epoch), Some((width, height, pixels))) =
                        (delivery_epoch, decoded_payload)
                    {
                        let _ = res_tx.try_send(ThumbResult {
                            path: req.path,
                            generation: req.generation,
                            scroll_epoch: epoch,
                            width,
                            height,
                            pixels,
                        });
                        if hwnd_raw != 0 {
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(hwnd_raw as *mut _),
                                    WM_APP_HISTORY_THUMB_READY,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                }
            })
            .ok();

        Self {
            shared,
            res_rx,
            worker,
        }
    }

    /// Replaces the pending decode queue with only the currently visible/prefetch cards,
    /// cancelling any stale off-screen requests from previous scroll positions while preserving
    /// an in-flight decode if its card is still visible.
    pub fn sync_desired(&self, mut requests: Vec<ThumbRequest>, scroll_epoch: u64) {
        if let Ok(mut guard) = self.shared.state.lock() {
            if let Some(active) = guard.active.as_mut() {
                let still_desired = requests
                    .iter()
                    .any(|r| r.generation == active.generation && r.path == active.path);
                if still_desired {
                    active.latest_epoch = scroll_epoch;
                    requests.retain(|r| !(r.generation == active.generation && r.path == active.path));
                } else {
                    active.canceled.store(true, Ordering::Release);
                }
            }
            // Reverse so `Vec::pop()` decodes top-to-bottom visible order first.
            requests.reverse();
            guard.requests = requests;
            if !guard.requests.is_empty() {
                self.shared.cv.notify_one();
            }
        }
    }

    pub fn cancel_pending(&self, _scroll_epoch: u64) {
        if let Ok(mut guard) = self.shared.state.lock() {
            if let Some(active) = guard.active.as_ref() {
                active.canceled.store(true, Ordering::Release);
            }
            guard.requests.clear();
        }
    }

    pub fn drain_ready(&self) -> Vec<ThumbResult> {
        let mut out = Vec::new();
        while let Ok(item) = self.res_rx.try_recv() {
            out.push(item);
        }
        out
    }
}

impl Drop for ThumbnailLoader {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.shared.state.lock() {
            guard.stop = true;
            if let Some(active) = guard.active.as_ref() {
                active.canceled.store(true, Ordering::Release);
            }
            guard.requests.clear();
        }
        self.shared.cv.notify_all();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

/// Scans `root_dir` up to depth 2 (direct files, legacy 1st-level folders, and
/// `<root_dir>\<Процесс>\<ГГГГ-ММ>` folders — skipping symlinks/reparse points) for
/// PNG/WebP/JPEG screenshots, grouped by local date and sorted newest-first.
pub fn scan_screenshots_history(root_dir: &Path) -> Vec<HistoryEntry> {
    if !root_dir.exists() || io::is_dangerous_reparse_path(root_dir) {
        return Vec::new();
    }

    let now = unsafe { GetLocalTime() };
    let today = (now.wYear, now.wMonth as u8, now.wDay as u8);
    let yesterday = previous_calendar_day(today);

    let mut entries = Vec::new();
    scan_screenshots_dir_bounded(root_dir, 0, None, today, yesterday, &mut entries);

    entries.sort_by(|a, b| {
        b.sort_key
            .cmp(&a.sort_key)
            .then_with(|| b.file_name.cmp(&a.file_name))
    });
    entries
}

fn scan_screenshots_dir_bounded(
    dir: &Path,
    depth: u8,
    fallback_proc: Option<&str>,
    today: (u16, u8, u8),
    yesterday: (u16, u8, u8),
    entries: &mut Vec<HistoryEntry>,
) {
    let Ok(read_iter) = fs::read_dir(dir) else {
        return;
    };

    for item in read_iter.flatten() {
        let path = item.path();
        if io::is_dangerous_reparse_path(&path) {
            continue;
        }
        let Ok(ft) = item.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_file() {
            if let Some(entry) = build_history_entry(&path, fallback_proc, today, yesterday) {
                entries.push(entry);
            }
        } else if ft.is_dir() && depth < 2 {
            // Depth 0 -> Depth 1: `<root_dir>\<Процесс>` (or legacy `<Месяц.Год>`).
            // Depth 1 -> Depth 2: `<root_dir>\<Процесс>\<ГГГГ-ММ>` — pass Depth-1 folder name
            // as fallback process label when filenames omit `_<proc>`.
            if depth == 0 {
                scan_screenshots_dir_bounded(&path, 1, None, today, yesterday, entries);
            } else {
                let proc_from_dir = dir.file_name().and_then(|n| n.to_str());
                scan_screenshots_dir_bounded(&path, 2, proc_from_dir, today, yesterday, entries);
            }
        }
    }
}

fn build_history_entry(
    path: &Path,
    fallback_proc: Option<&str>,
    today: (u16, u8, u8),
    yesterday: (u16, u8, u8),
) -> Option<HistoryEntry> {
    let file_name = path.file_name()?.to_str()?.to_string();
    if file_name.starts_with(".easilith_") || file_name.starts_with('.') {
        return None;
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(ext.as_str(), "png" | "webp" | "jpg" | "jpeg") {
        return None;
    }

    let stem = path.file_stem()?.to_str()?;
    let (date_key, h, m, s, mut process_label) = parse_filename_timestamp_and_proc(stem)
        .unwrap_or_else(|| fallback_file_timestamp(path, today));
    if process_label.is_empty() {
        if let Some(folder_proc) = fallback_proc {
            process_label = folder_proc.to_string();
        }
    }

    let date_label = format_date_group_label(date_key, today, yesterday);
    let time_label = format!("{:02}:{:02}:{:02}", h, m, s);
    let sort_key = (date_key.0 as u64) * 10_000_000_000
        + (date_key.1 as u64) * 100_000_000
        + (date_key.2 as u64) * 1_000_000
        + (h as u64) * 10_000
        + (m as u64) * 100
        + (s as u64);

    Some(HistoryEntry {
        path: path.to_path_buf(),
        file_name,
        date_key,
        date_label,
        time_label,
        process_label,
        sort_key,
    })
}

/// Parses `<YYYY>-<MM>-<DD>_<HH>-<MM>-<SS>_<proc>` as well as legacy
/// `<MM>-<DD>-<YYYY>_<HH>-<MM>-<SS>_<proc>` and `Screenshot_<YYYY>-<MM>-<DD>_<HH>-<MM>-<SS>`.
fn parse_filename_timestamp_and_proc(stem: &str) -> Option<((u16, u8, u8), u8, u8, u8, String)> {
    let body = stem
        .strip_prefix("Screenshot_")
        .or_else(|| stem.strip_prefix("screenshot_"))
        .unwrap_or(stem);

    if body.len() < 19 {
        return None;
    }
    let b = body.as_bytes();
    if b[10] != b'_' || b[13] != b'-' || b[16] != b'-' {
        return None;
    }

    let parse_u8_2 = |i: usize| -> Option<u8> {
        let (d0, d1) = (b[i], b[i + 1]);
        if !d0.is_ascii_digit() || !d1.is_ascii_digit() {
            return None;
        }
        Some((d0 - b'0') * 10 + (d1 - b'0'))
    };
    let parse_u16_4 = |i: usize| -> Option<u16> {
        let mut v = 0u16;
        for &ch in &b[i..i + 4] {
            if !ch.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (ch - b'0') as u16;
        }
        Some(v)
    };

    let (year, month, day): (u16, u8, u8) = if b[4] == b'-' && b[7] == b'-' {
        (parse_u16_4(0)?, parse_u8_2(5)?, parse_u8_2(8)?)
    } else if b[2] == b'-' && b[5] == b'-' {
        (parse_u16_4(6)?, parse_u8_2(0)?, parse_u8_2(3)?)
    } else {
        return None;
    };

    let hour = parse_u8_2(11)?;
    let min = parse_u8_2(14)?;
    let sec = parse_u8_2(17)?;

    let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap {
                29
            } else {
                28
            }
        }
        _ => return None,
    };

    if !(1970..=9999).contains(&year)
        || !(1..=max_day).contains(&day)
        || hour > 23
        || min > 59
        || sec > 59
    {
        return None;
    }

    let proc_label = if body.len() > 20 && b[19] == b'_' && body.is_char_boundary(20) {
        body[20..].to_string()
    } else {
        String::new()
    };

    Some(((year, month, day), hour, min, sec, proc_label))
}

fn fallback_file_timestamp(path: &Path, today: (u16, u8, u8)) -> ((u16, u8, u8), u8, u8, u8, String) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if let Ok(modified) = meta.modified() {
            if let Ok(dur) = modified.duration_since(UNIX_EPOCH) {
                let secs = dur.as_secs();
                let (y, mo, d, h, mi, s) = unix_secs_to_approx_local_ymd_hms(secs);
                return ((y, mo, d), h, mi, s, String::new());
            }
        }
    }
    (today, 0, 0, 0, String::new())
}

fn unix_secs_to_approx_local_ymd_hms(unix_secs: u64) -> (u16, u8, u8, u8, u8, u8) {
    // Civil-from-days algorithm (Howard Hinnant), UTC-based fallback for non-standard filenames.
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let h = (rem / 3600) as u8;
    let mi = ((rem % 3600) / 60) as u8;
    let s = (rem % 60) as u8;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let mo = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
    let year = (y + if mo <= 2 { 1 } else { 0 }).clamp(1970, 9999) as u16;
    (year, mo, d, h, mi, s)
}

fn format_date_group_label(
    date: (u16, u8, u8),
    today: (u16, u8, u8),
    yesterday: (u16, u8, u8),
) -> String {
    if date == today {
        "Сегодня".into()
    } else if date == yesterday {
        "Вчера".into()
    } else {
        let m_idx = (date.1.clamp(1, 12) - 1) as usize;
        format!("{} {} {}", date.2, RUSSIAN_MONTHS_GENITIVE[m_idx], date.0)
    }
}

fn previous_calendar_day((y, m, d): (u16, u8, u8)) -> (u16, u8, u8) {
    if d > 1 {
        return (y, m, d - 1);
    }
    let (py, pm) = if m > 1 {
        (y, m - 1)
    } else {
        (y.saturating_sub(1), 12)
    };
    let days_in_prev = match pm {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (py % 4 == 0 && py % 100 != 0) || (py % 400 == 0) {
                29
            } else {
                28
            }
        }
        _ => 30,
    };
    (py, pm, days_in_prev)
}

/// Opens a screenshot file in the user's default Windows image viewer.
pub fn open_screenshot_default(path: &Path) {
    if io::verify_safe_screenshot_file(path).is_err() {
        return;
    }
    open_image_default_unchecked(path);
}

/// Opens any verified local image file in the user's default Windows viewer.
pub(crate) fn open_image_default(path: &Path) {
    if io::verify_safe_image_file(path).is_err() {
        return;
    }
    open_image_default_unchecked(path);
}

fn open_image_default_unchecked(path: &Path) {
    #[cfg(windows)]
    {
        let op = to_wide("open");
        let file = to_wide(&path.to_string_lossy());
        unsafe {
            let _ = ShellExecuteW(
                0,
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL.0,
            );
        }
    }
}

/// Opens the screenshots root folder in Windows Explorer.
pub fn open_folder_in_explorer(dir: &Path) {
    if io::validate_or_create_safe_dir(dir).is_err() {
        return;
    }
    #[cfg(windows)]
    {
        let op = to_wide("open");
        let target = to_wide(&dir.to_string_lossy());
        unsafe {
            let _ = ShellExecuteW(
                0,
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL.0,
            );
        }
    }
}

/// Opens Windows Explorer with `path` selected via `SHOpenFolderAndSelectItems`.
pub fn reveal_in_explorer(path: &Path) {
    if io::verify_safe_screenshot_file(path).is_err() {
        return;
    }
    reveal_path_in_explorer_unchecked(path);
}

/// Opens Windows Explorer with any verified image file selected.
pub(crate) fn reveal_image_in_explorer(path: &Path) {
    if io::verify_safe_image_file(path).is_err() {
        return;
    }
    reveal_path_in_explorer_unchecked(path);
}

fn reveal_path_in_explorer_unchecked(path: &Path) {
    #[cfg(windows)]
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let should_uninit = hr.is_ok();
        let wide = to_wide(&path.to_string_lossy());
        let pidl = ILCreateFromPathW(wide.as_ptr());
        if !pidl.is_null() {
            let _ = SHOpenFolderAndSelectItems(pidl, 0, std::ptr::null(), 0);
            ILFree(pidl);
        } else if let Some(parent) = path.parent() {
            open_folder_in_explorer(parent);
        }
        if should_uninit {
            CoUninitialize();
        }
    }
}

/// Decodes a saved screenshot file and copies it to the Windows clipboard (`PNG` + `CF_DIB`).
pub fn copy_screenshot_file_to_clipboard(path: &Path) -> bool {
    let Some(surface) = io::load_screenshot_surface(path) else {
        return false;
    };
    let ok = io::copy_surface_to_clipboard(&surface, None, None);
    drop(surface);
    ipc::trim_process_working_set();
    ok
}

pub(crate) fn is_screenshot_within_root(root_dir: &Path, path: &Path) -> bool {
    if io::verify_real_non_reparse_dir(root_dir).is_err() {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    let within_depth = if parent == root_dir {
        true
    } else if parent.parent() == Some(root_dir) {
        io::verify_real_non_reparse_dir(parent).is_ok()
    } else if let Some(grandparent) = parent.parent() {
        grandparent.parent() == Some(root_dir)
            && io::verify_real_non_reparse_dir(grandparent).is_ok()
            && io::verify_real_non_reparse_dir(parent).is_ok()
    } else {
        false
    };
    if !within_depth {
        return false;
    }
    match (fs::canonicalize(root_dir), fs::canonicalize(path)) {
        (Ok(canon_root), Ok(canon_path)) => canon_path.starts_with(&canon_root),
        _ => false,
    }
}

fn normalize_shell_path(path: &Path) -> String {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw_str = canonical.to_string_lossy();
    if let Some(rest) = raw_str.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{}", rest)
    } else {
        raw_str.strip_prefix(r"\\?\").unwrap_or(&raw_str).to_string()
    }
}

fn move_path_to_recycle_bin(path: &Path) -> bool {
    #[cfg(windows)]
    {
        // `SHFileOperationW` requires a full path (relative paths bypass Recycle Bin) and does not
        // accept `\\?\` extended-length verbatim prefixes, so normalize cleanly first.
        let shell_path = normalize_shell_path(path);
        // `SHFileOperationW` requires a double-NUL-terminated UTF-16 path string.
        let mut wide: Vec<u16> = shell_path.encode_utf16().collect();
        wide.push(0);
        wide.push(0);

        let mut op = ShFileOpStructW {
            hwnd: 0,
            w_func: FO_DELETE,
            p_from: wide.as_ptr(),
            p_to: std::ptr::null(),
            f_flags: FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI,
            f_any_operations_aborted: 0,
            h_name_mappings: std::ptr::null_mut(),
            lpsz_progress_title: std::ptr::null(),
        };

        let rc = unsafe { SHFileOperationW(&mut op) };
        rc == 0 && op.f_any_operations_aborted == 0 && !path.exists()
    }

    #[cfg(not(windows))]
    {
        fs::remove_file(path).is_ok()
    }
}

#[cfg(windows)]
fn move_paths_to_recycle_bin_batch(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return true;
    }
    let mut wide: Vec<u16> = Vec::with_capacity(paths.len() * 64 + 1);
    for p in paths {
        let shell_path = normalize_shell_path(p);
        wide.extend(shell_path.encode_utf16());
        wide.push(0);
    }
    wide.push(0);

    let mut op = ShFileOpStructW {
        hwnd: 0,
        w_func: FO_DELETE,
        p_from: wide.as_ptr(),
        p_to: std::ptr::null(),
        f_flags: FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI,
        f_any_operations_aborted: 0,
        h_name_mappings: std::ptr::null_mut(),
        lpsz_progress_title: std::ptr::null(),
    };

    let rc = unsafe { SHFileOperationW(&mut op) };
    rc == 0 && op.f_any_operations_aborted == 0
}

/// Moves a screenshot file into the Windows Recycle Bin (`SHFileOperationW` with `FOF_ALLOWUNDO`).
/// If its direct monthly subfolder under `root_dir` becomes empty, removes that empty subfolder too.
pub fn delete_screenshot_to_recycle_bin(root_dir: &Path, path: &Path) -> bool {
    if io::verify_safe_screenshot_file(path).is_err() || !is_screenshot_within_root(root_dir, path)
    {
        return false;
    }

    let deleted = move_path_to_recycle_bin(path);
    if deleted {
        cleanup_empty_subfolders(root_dir, path);
    }
    deleted
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteScreenshotOutcome {
    MovedToRecycleBin,
    DeletedPermanently,
    Canceled,
    NotAllowed,
    Failed,
}

/// Permanently deletes a verified screenshot file strictly inside `root_dir` (bypassing
/// the Windows Recycle Bin) and cleans up its empty monthly subfolder.
pub fn delete_screenshot_permanently(root_dir: &Path, path: &Path) -> bool {
    if io::verify_safe_screenshot_file(path).is_err() || !is_screenshot_within_root(root_dir, path)
    {
        return false;
    }
    let deleted = fs::remove_file(path).is_ok();
    if deleted {
        cleanup_empty_subfolders(root_dir, path);
    }
    deleted
}

/// Unified screenshot deletion flow shared across History and Photo Viewer:
/// 1. Tries to move the file to the Windows Recycle Bin immediately (no confirmation dialog).
/// 2. If Recycle Bin fails and the file still exists, asks explicit destructive confirmation
///    via Easilith's dark modal dialog before permanently deleting the file.
///
/// IMPORTANT: Callers MUST NOT hold any `&mut` window state borrow across this call.
pub fn delete_screenshot_with_fallback(
    owner: HWND,
    root_dir: &Path,
    path: &Path,
) -> DeleteScreenshotOutcome {
    if io::verify_safe_screenshot_file(path).is_err() || !is_screenshot_within_root(root_dir, path)
    {
        return DeleteScreenshotOutcome::NotAllowed;
    }

    if delete_screenshot_to_recycle_bin(root_dir, path) {
        return DeleteScreenshotOutcome::MovedToRecycleBin;
    }

    if !path.exists() {
        return DeleteScreenshotOutcome::Failed;
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("скриншот");
    let msg = format!(
        "Windows не удалось переместить «{}» в Корзину.\n\nУдалить файл безвозвратно? Восстановить его после удаления будет невозможно.",
        file_name
    );
    if !confirm_destructive(owner, "Удалить безвозвратно", &msg, "Удалить навсегда") {
        return DeleteScreenshotOutcome::Canceled;
    }

    if delete_screenshot_permanently(root_dir, path) {
        DeleteScreenshotOutcome::DeletedPermanently
    } else {
        DeleteScreenshotOutcome::Failed
    }
}

#[derive(Debug, Default, Clone)]
pub struct BulkDeleteOutcome {
    pub deleted_recycle: usize,
    pub deleted_permanent: usize,
    pub failed: usize,
    pub canceled: bool,
    pub deleted_paths: Vec<PathBuf>,
}

/// Bulk-deletes verified screenshots inside `root_dir`:
/// 1. Attempts a single multi-path `SHFileOperationW` (`FOF_ALLOWUNDO`) move to Recycle Bin.
/// 2. If any verified files remain, prompts once via Easilith's dark confirmation modal before
///    permanently deleting those remaining files.
///
/// IMPORTANT: Callers MUST NOT hold any `&mut` window state borrow across this call.
pub fn delete_screenshots_bulk_with_fallback(
    owner: HWND,
    root_dir: &Path,
    paths: &[PathBuf],
) -> BulkDeleteOutcome {
    let mut outcome = BulkDeleteOutcome::default();
    let mut seen = std::collections::HashSet::with_capacity(paths.len());
    let mut valid: Vec<PathBuf> = Vec::with_capacity(paths.len());
    for p in paths {
        if !seen.insert(p.clone()) {
            continue;
        }
        if io::verify_safe_screenshot_file(p).is_ok() && is_screenshot_within_root(root_dir, p) {
            valid.push(p.clone());
        } else {
            outcome.failed += 1;
        }
    }
    if valid.is_empty() {
        return outcome;
    }

    #[cfg(windows)]
    {
        let _ = move_paths_to_recycle_bin_batch(&valid);
    }
    #[cfg(not(windows))]
    {
        for p in &valid {
            let _ = fs::remove_file(p);
        }
    }

    let mut remaining: Vec<PathBuf> = Vec::new();
    for p in &valid {
        if !p.exists() {
            cleanup_empty_subfolders(root_dir, p);
            outcome.deleted_recycle += 1;
            outcome.deleted_paths.push(p.clone());
        } else {
            remaining.push(p.clone());
        }
    }

    if remaining.is_empty() {
        return outcome;
    }

    let msg = format!(
        "Windows не удалось переместить {} файл(ов) в Корзину.\n\nУдалить оставшиеся файлы безвозвратно? Восстановить их после удаления будет невозможно.",
        remaining.len()
    );
    if !confirm_destructive(owner, "Удалить безвозвратно", &msg, "Удалить навсегда") {
        outcome.canceled = true;
        return outcome;
    }

    for p in &remaining {
        if delete_screenshot_permanently(root_dir, p) {
            outcome.deleted_permanent += 1;
            outcome.deleted_paths.push(p.clone());
        } else {
            outcome.failed += 1;
        }
    }
    outcome
}

// --- OLE CF_HDROP Drag-Out (zero extra Cargo feature flags) ---

#[cfg(windows)]
mod drag_out {
    use super::normalize_shell_path;
    use crate::screenshots::io;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;
    const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
    const E_POINTER: i32 = 0x8000_4003u32 as i32;
    const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
    const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
    const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
    const DV_E_FORMATETC: i32 = 0x8004_0064u32 as i32;
    const OLE_E_ADVISENOTSUPPORTED: i32 = 0x8004_0003u32 as i32;
    const DATA_S_SAMEFORMATETC: i32 = 0x0004_0130;
    const DRAGDROP_S_DROP: i32 = 0x0004_0100;
    const DRAGDROP_S_CANCEL: i32 = 0x0004_0101;
    const DRAGDROP_S_USEDEFAULTCURSORS: i32 = 0x0004_0102;

    const CF_HDROP: u16 = 15;
    const DVASPECT_CONTENT: u32 = 1;
    const TYMED_HGLOBAL: u32 = 1;
    const DATADIR_GET: u32 = 1;
    const MK_LBUTTON: u32 = 0x0001;
    const DROPEFFECT_COPY: u32 = 1;
    const GMEM_MOVEABLE: u32 = 0x0002;
    const GMEM_ZEROINIT: u32 = 0x0040;

    #[repr(C)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct RawGuid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const IID_IUNKNOWN: RawGuid = RawGuid {
        data1: 0x0000_0000,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };
    const IID_IDATAOBJECT: RawGuid = RawGuid {
        data1: 0x0000_010E,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };
    const IID_IDROPSOURCE: RawGuid = RawGuid {
        data1: 0x0000_0121,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };
    const IID_IENUMFORMATETC: RawGuid = RawGuid {
        data1: 0x0000_0103,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RawFormatEtc {
        cf_format: u16,
        ptd: *mut c_void,
        dw_aspect: u32,
        lindex: i32,
        tymed: u32,
    }

    #[repr(C)]
    struct RawStgMedium {
        tymed: u32,
        h_global: *mut c_void,
        p_unk_for_release: *mut c_void,
    }

    #[repr(C)]
    struct DropFiles {
        p_files: u32,
        pt_x: i32,
        pt_y: i32,
        f_nc: i32,
        f_wide: i32,
    }

    #[link(name = "ole32")]
    extern "system" {
        fn OleInitialize(pv_reserved: *mut c_void) -> i32;
        fn OleUninitialize();
        fn DoDragDrop(
            p_data_obj: *mut c_void,
            p_drop_source: *mut c_void,
            dw_ok_effects: u32,
            pdw_effect: *mut u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> *mut c_void;
        fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h_mem: *mut c_void) -> i32;
        fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    fn hdrop_format() -> RawFormatEtc {
        RawFormatEtc {
            cf_format: CF_HDROP,
            ptd: std::ptr::null_mut(),
            dw_aspect: DVASPECT_CONTENT,
            lindex: -1,
            tymed: TYMED_HGLOBAL,
        }
    }

    fn is_hdrop_query(fmt: &RawFormatEtc) -> bool {
        fmt.cf_format == CF_HDROP
            && (fmt.tymed & TYMED_HGLOBAL) != 0
            && (fmt.dw_aspect & DVASPECT_CONTENT) != 0
            && (fmt.lindex == -1 || fmt.lindex == 0)
    }

    fn build_hdrop_bytes(paths: &[PathBuf]) -> Option<Vec<u8>> {
        let mut wide: Vec<u16> = Vec::with_capacity(paths.len() * 64 + 1);
        let mut count = 0usize;
        for p in paths {
            if io::verify_safe_screenshot_file(p).is_err() {
                continue;
            }
            let s = normalize_shell_path(p);
            if s.is_empty() {
                continue;
            }
            wide.extend(s.encode_utf16());
            wide.push(0);
            count += 1;
        }
        if count == 0 {
            return None;
        }
        wide.push(0);

        let header = DropFiles {
            p_files: size_of::<DropFiles>() as u32,
            pt_x: 0,
            pt_y: 0,
            f_nc: 0,
            f_wide: 1,
        };
        let byte_len = size_of::<DropFiles>() + wide.len() * size_of::<u16>();
        let mut out = Vec::with_capacity(byte_len);
        unsafe {
            let hdr_bytes = std::slice::from_raw_parts(
                (&header as *const DropFiles).cast::<u8>(),
                size_of::<DropFiles>(),
            );
            out.extend_from_slice(hdr_bytes);
            let str_bytes = std::slice::from_raw_parts(
                wide.as_ptr().cast::<u8>(),
                wide.len() * size_of::<u16>(),
            );
            out.extend_from_slice(str_bytes);
        }
        Some(out)
    }

    fn alloc_hglobal_copy(bytes: &[u8]) -> *mut c_void {
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len());
            if h.is_null() {
                return std::ptr::null_mut();
            }
            let dst = GlobalLock(h);
            if dst.is_null() {
                let _ = GlobalFree(h);
                return std::ptr::null_mut();
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast::<u8>(), bytes.len());
            let _ = GlobalUnlock(h);
            h
        }
    }

    #[repr(C)]
    struct EnumFormatEtcVtbl {
        query_interface:
            unsafe extern "system" fn(*mut RawEnumFormatEtc, *const RawGuid, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut RawEnumFormatEtc) -> u32,
        release: unsafe extern "system" fn(*mut RawEnumFormatEtc) -> u32,
        next: unsafe extern "system" fn(*mut RawEnumFormatEtc, u32, *mut RawFormatEtc, *mut u32) -> i32,
        skip: unsafe extern "system" fn(*mut RawEnumFormatEtc, u32) -> i32,
        reset: unsafe extern "system" fn(*mut RawEnumFormatEtc) -> i32,
        clone: unsafe extern "system" fn(*mut RawEnumFormatEtc, *mut *mut c_void) -> i32,
    }

    #[repr(C)]
    struct RawEnumFormatEtc {
        vtbl: *const EnumFormatEtcVtbl,
        ref_count: AtomicU32,
        index: u32,
    }

    static ENUM_FORMATETC_VTBL: EnumFormatEtcVtbl = EnumFormatEtcVtbl {
        query_interface: enum_qi,
        add_ref: enum_add_ref,
        release: enum_release,
        next: enum_next,
        skip: enum_skip,
        reset: enum_reset,
        clone: enum_clone,
    };

    unsafe extern "system" fn enum_qi(
        this: *mut RawEnumFormatEtc,
        riid: *const RawGuid,
        ppv: *mut *mut c_void,
    ) -> i32 {
        if ppv.is_null() {
            return E_POINTER;
        }
        if riid.is_null() {
            *ppv = std::ptr::null_mut();
            return E_INVALIDARG;
        }
        let id = *riid;
        if id == IID_IUNKNOWN || id == IID_IENUMFORMATETC {
            *ppv = this.cast::<c_void>();
            enum_add_ref(this);
            S_OK
        } else {
            *ppv = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn enum_add_ref(this: *mut RawEnumFormatEtc) -> u32 {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn enum_release(this: *mut RawEnumFormatEtc) -> u32 {
        let prev = (*this).ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "system" fn enum_next(
        this: *mut RawEnumFormatEtc,
        celt: u32,
        rgelt: *mut RawFormatEtc,
        pcelt_fetched: *mut u32,
    ) -> i32 {
        if rgelt.is_null() {
            return E_POINTER;
        }
        if !pcelt_fetched.is_null() {
            *pcelt_fetched = 0;
        }
        if celt == 0 {
            return S_OK;
        }
        if (*this).index == 0 {
            *rgelt = hdrop_format();
            (*this).index = 1;
            if !pcelt_fetched.is_null() {
                *pcelt_fetched = 1;
            }
            if celt == 1 {
                S_OK
            } else {
                S_FALSE
            }
        } else {
            S_FALSE
        }
    }

    unsafe extern "system" fn enum_skip(this: *mut RawEnumFormatEtc, celt: u32) -> i32 {
        let next = (*this).index.saturating_add(celt);
        if next <= 1 {
            (*this).index = next;
            S_OK
        } else {
            (*this).index = 1;
            S_FALSE
        }
    }

    unsafe extern "system" fn enum_reset(this: *mut RawEnumFormatEtc) -> i32 {
        (*this).index = 0;
        S_OK
    }

    unsafe extern "system" fn enum_clone(
        this: *mut RawEnumFormatEtc,
        ppenum: *mut *mut c_void,
    ) -> i32 {
        if ppenum.is_null() {
            return E_POINTER;
        }
        let cloned = Box::new(RawEnumFormatEtc {
            vtbl: &ENUM_FORMATETC_VTBL,
            ref_count: AtomicU32::new(1),
            index: (*this).index,
        });
        *ppenum = Box::into_raw(cloned).cast::<c_void>();
        S_OK
    }

    #[repr(C)]
    struct DataObjectVtbl {
        query_interface:
            unsafe extern "system" fn(*mut RawDataObject, *const RawGuid, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut RawDataObject) -> u32,
        release: unsafe extern "system" fn(*mut RawDataObject) -> u32,
        get_data:
            unsafe extern "system" fn(*mut RawDataObject, *const RawFormatEtc, *mut RawStgMedium) -> i32,
        get_data_here:
            unsafe extern "system" fn(*mut RawDataObject, *const RawFormatEtc, *mut RawStgMedium) -> i32,
        query_get_data: unsafe extern "system" fn(*mut RawDataObject, *const RawFormatEtc) -> i32,
        get_canonical_format_etc:
            unsafe extern "system" fn(*mut RawDataObject, *const RawFormatEtc, *mut RawFormatEtc) -> i32,
        set_data: unsafe extern "system" fn(
            *mut RawDataObject,
            *const RawFormatEtc,
            *mut RawStgMedium,
            i32,
        ) -> i32,
        enum_format_etc:
            unsafe extern "system" fn(*mut RawDataObject, u32, *mut *mut c_void) -> i32,
        d_advise: unsafe extern "system" fn(
            *mut RawDataObject,
            *const RawFormatEtc,
            u32,
            *mut c_void,
            *mut u32,
        ) -> i32,
        d_unadvise: unsafe extern "system" fn(*mut RawDataObject, u32) -> i32,
        enum_d_advise: unsafe extern "system" fn(*mut RawDataObject, *mut *mut c_void) -> i32,
    }

    #[repr(C)]
    struct RawDataObject {
        vtbl: *const DataObjectVtbl,
        ref_count: AtomicU32,
        hdrop_bytes: Vec<u8>,
    }

    static DATA_OBJECT_VTBL: DataObjectVtbl = DataObjectVtbl {
        query_interface: data_qi,
        add_ref: data_add_ref,
        release: data_release,
        get_data: data_get_data,
        get_data_here: data_get_data_here,
        query_get_data: data_query_get_data,
        get_canonical_format_etc: data_get_canonical,
        set_data: data_set_data,
        enum_format_etc: data_enum_format_etc,
        d_advise: data_d_advise,
        d_unadvise: data_d_unadvise,
        enum_d_advise: data_enum_d_advise,
    };

    unsafe extern "system" fn data_qi(
        this: *mut RawDataObject,
        riid: *const RawGuid,
        ppv: *mut *mut c_void,
    ) -> i32 {
        if ppv.is_null() {
            return E_POINTER;
        }
        if riid.is_null() {
            *ppv = std::ptr::null_mut();
            return E_INVALIDARG;
        }
        let id = *riid;
        if id == IID_IUNKNOWN || id == IID_IDATAOBJECT {
            *ppv = this.cast::<c_void>();
            data_add_ref(this);
            S_OK
        } else {
            *ppv = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn data_add_ref(this: *mut RawDataObject) -> u32 {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn data_release(this: *mut RawDataObject) -> u32 {
        let prev = (*this).ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "system" fn data_get_data(
        this: *mut RawDataObject,
        pformatetc_in: *const RawFormatEtc,
        pmedium: *mut RawStgMedium,
    ) -> i32 {
        if pformatetc_in.is_null() || pmedium.is_null() {
            return E_POINTER;
        }
        *pmedium = RawStgMedium {
            tymed: 0,
            h_global: std::ptr::null_mut(),
            p_unk_for_release: std::ptr::null_mut(),
        };
        if !is_hdrop_query(&*pformatetc_in) {
            return DV_E_FORMATETC;
        }
        let h = alloc_hglobal_copy(&(*this).hdrop_bytes);
        if h.is_null() {
            return E_OUTOFMEMORY;
        }
        (*pmedium).tymed = TYMED_HGLOBAL;
        (*pmedium).h_global = h;
        (*pmedium).p_unk_for_release = std::ptr::null_mut();
        S_OK
    }

    unsafe extern "system" fn data_get_data_here(
        _this: *mut RawDataObject,
        _pformatetc: *const RawFormatEtc,
        _pmedium: *mut RawStgMedium,
    ) -> i32 {
        E_NOTIMPL
    }

    unsafe extern "system" fn data_query_get_data(
        _this: *mut RawDataObject,
        pformatetc: *const RawFormatEtc,
    ) -> i32 {
        if pformatetc.is_null() {
            return E_POINTER;
        }
        if is_hdrop_query(&*pformatetc) {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    unsafe extern "system" fn data_get_canonical(
        _this: *mut RawDataObject,
        _pformatect_in: *const RawFormatEtc,
        pformatetc_out: *mut RawFormatEtc,
    ) -> i32 {
        if !pformatetc_out.is_null() {
            (*pformatetc_out).ptd = std::ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    unsafe extern "system" fn data_set_data(
        _this: *mut RawDataObject,
        _pformatetc: *const RawFormatEtc,
        _pmedium: *mut RawStgMedium,
        _f_release: i32,
    ) -> i32 {
        E_NOTIMPL
    }

    unsafe extern "system" fn data_enum_format_etc(
        _this: *mut RawDataObject,
        dw_direction: u32,
        ppenum_formatetc: *mut *mut c_void,
    ) -> i32 {
        if ppenum_formatetc.is_null() {
            return E_POINTER;
        }
        if dw_direction != DATADIR_GET {
            *ppenum_formatetc = std::ptr::null_mut();
            return E_NOTIMPL;
        }
        let en = Box::new(RawEnumFormatEtc {
            vtbl: &ENUM_FORMATETC_VTBL,
            ref_count: AtomicU32::new(1),
            index: 0,
        });
        *ppenum_formatetc = Box::into_raw(en).cast::<c_void>();
        S_OK
    }

    unsafe extern "system" fn data_d_advise(
        _this: *mut RawDataObject,
        _pformatetc: *const RawFormatEtc,
        _advf: u32,
        _p_adv_sink: *mut c_void,
        _pdw_connection: *mut u32,
    ) -> i32 {
        OLE_E_ADVISENOTSUPPORTED
    }

    unsafe extern "system" fn data_d_unadvise(_this: *mut RawDataObject, _conn: u32) -> i32 {
        OLE_E_ADVISENOTSUPPORTED
    }

    unsafe extern "system" fn data_enum_d_advise(
        _this: *mut RawDataObject,
        ppenum: *mut *mut c_void,
    ) -> i32 {
        if !ppenum.is_null() {
            *ppenum = std::ptr::null_mut();
        }
        OLE_E_ADVISENOTSUPPORTED
    }

    #[repr(C)]
    struct DropSourceVtbl {
        query_interface:
            unsafe extern "system" fn(*mut RawDropSource, *const RawGuid, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut RawDropSource) -> u32,
        release: unsafe extern "system" fn(*mut RawDropSource) -> u32,
        query_continue_drag: unsafe extern "system" fn(*mut RawDropSource, i32, u32) -> i32,
        give_feedback: unsafe extern "system" fn(*mut RawDropSource, u32) -> i32,
    }

    #[repr(C)]
    struct RawDropSource {
        vtbl: *const DropSourceVtbl,
        ref_count: AtomicU32,
    }

    static DROP_SOURCE_VTBL: DropSourceVtbl = DropSourceVtbl {
        query_interface: src_qi,
        add_ref: src_add_ref,
        release: src_release,
        query_continue_drag: src_query_continue,
        give_feedback: src_give_feedback,
    };

    unsafe extern "system" fn src_qi(
        this: *mut RawDropSource,
        riid: *const RawGuid,
        ppv: *mut *mut c_void,
    ) -> i32 {
        if ppv.is_null() {
            return E_POINTER;
        }
        if riid.is_null() {
            *ppv = std::ptr::null_mut();
            return E_INVALIDARG;
        }
        let id = *riid;
        if id == IID_IUNKNOWN || id == IID_IDROPSOURCE {
            *ppv = this.cast::<c_void>();
            src_add_ref(this);
            S_OK
        } else {
            *ppv = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn src_add_ref(this: *mut RawDropSource) -> u32 {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn src_release(this: *mut RawDropSource) -> u32 {
        let prev = (*this).ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "system" fn src_query_continue(
        _this: *mut RawDropSource,
        f_escape_pressed: i32,
        grf_key_state: u32,
    ) -> i32 {
        if f_escape_pressed != 0 {
            return DRAGDROP_S_CANCEL;
        }
        if (grf_key_state & MK_LBUTTON) == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    unsafe extern "system" fn src_give_feedback(
        _this: *mut RawDropSource,
        _dw_effect: u32,
    ) -> i32 {
        DRAGDROP_S_USEDEFAULTCURSORS
    }

    pub(super) fn run_drag_drop(paths: &[PathBuf]) -> bool {
        let Some(hdrop_bytes) = build_hdrop_bytes(paths) else {
            return false;
        };
        unsafe {
            let hr_init = OleInitialize(std::ptr::null_mut());
            let should_uninit = hr_init == S_OK || hr_init == S_FALSE;
            if hr_init < 0 {
                return false;
            }
            let data_obj = Box::into_raw(Box::new(RawDataObject {
                vtbl: &DATA_OBJECT_VTBL,
                ref_count: AtomicU32::new(1),
                hdrop_bytes,
            }));
            let drop_src = Box::into_raw(Box::new(RawDropSource {
                vtbl: &DROP_SOURCE_VTBL,
                ref_count: AtomicU32::new(1),
            }));
            let mut effect = 0u32;
            let hr = DoDragDrop(
                data_obj.cast::<c_void>(),
                drop_src.cast::<c_void>(),
                DROPEFFECT_COPY,
                &mut effect,
            );
            data_release(data_obj);
            src_release(drop_src);
            if should_uninit {
                OleUninitialize();
            }
            hr == DRAGDROP_S_DROP
        }
    }
}

/// Initiates an OLE `CF_HDROP` drag-out operation so users can drag screenshot files directly into
/// browsers, messengers, Explorer, or any drop target accepting files.
///
/// IMPORTANT: Callers MUST NOT hold any `&mut` window state borrow or mouse capture across this call.
pub fn start_drag_out_files(paths: &[PathBuf]) -> bool {
    #[cfg(windows)]
    {
        drag_out::run_drag_drop(paths)
    }
    #[cfg(not(windows))]
    {
        let _ = paths;
        false
    }
}

/// General image deletion flow for the standalone Image Viewer module:
/// 1. Asks explicit confirmation via Easilith's dark modal dialog before deleting.
/// 2. Moves any verified non-symlink local image file into the Windows Recycle Bin.
/// 3. If Recycle Bin fails and the file still exists, asks explicit destructive confirmation
///    before permanently deleting the file.
/// If the file happens to live inside `screenshots_root`, also cleans up an emptied monthly
/// subfolder and returns `true` as the second tuple element so callers can refresh Screenshot History.
///
/// IMPORTANT: Callers MUST NOT hold any `&mut` window state borrow across this call.
pub(crate) fn delete_image_with_fallback(
    owner: HWND,
    screenshots_root: &Path,
    path: &Path,
) -> (DeleteScreenshotOutcome, bool) {
    if io::verify_safe_image_file(path).is_err() {
        return (DeleteScreenshotOutcome::NotAllowed, false);
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("изображение");
    let confirm_msg = format!("Переместить изображение «{}» в Корзину?", file_name);
    if !confirm_destructive(owner, "Удалить изображение", &confirm_msg, "Удалить") {
        return (DeleteScreenshotOutcome::Canceled, false);
    }

    // Re-verify after modal confirmation to guard against symlink/reparse swaps while the dialog was open.
    if io::verify_safe_image_file(path).is_err() {
        return (DeleteScreenshotOutcome::NotAllowed, false);
    }
    let in_screenshots = is_screenshot_within_root(screenshots_root, path);

    if move_path_to_recycle_bin(path) {
        if in_screenshots {
            cleanup_empty_subfolders(screenshots_root, path);
        }
        return (DeleteScreenshotOutcome::MovedToRecycleBin, in_screenshots);
    }

    if !path.exists() {
        return (DeleteScreenshotOutcome::Failed, false);
    }

    let msg = format!(
        "Windows не удалось переместить «{}» в Корзину.\n\nУдалить файл безвозвратно? Восстановить его после удаления будет невозможно.",
        file_name
    );
    if !confirm_destructive(owner, "Удалить безвозвратно", &msg, "Удалить навсегда") {
        return (DeleteScreenshotOutcome::Canceled, false);
    }

    if io::verify_safe_image_file(path).is_err() {
        return (DeleteScreenshotOutcome::NotAllowed, false);
    }
    if fs::remove_file(path).is_ok() {
        if in_screenshots {
            cleanup_empty_subfolders(screenshots_root, path);
        }
        (DeleteScreenshotOutcome::DeletedPermanently, in_screenshots)
    } else {
        (DeleteScreenshotOutcome::Failed, false)
    }
}

/// Removes up to 2 emptied non-symlink subfolders (`<ГГГГ-ММ>` and `<Процесс>`, or legacy
/// `<Месяц.Год>`) strictly inside `root_dir` after deleting `deleted_file`.
fn cleanup_empty_subfolders(root_dir: &Path, deleted_file: &Path) {
    let Some(p1) = deleted_file.parent() else {
        return;
    };
    let chain: [&Path; 2];
    let count = if p1 == root_dir {
        return;
    } else if p1.parent() == Some(root_dir) {
        chain = [p1, p1];
        1
    } else if let Some(p2) = p1.parent() {
        if p2.parent() == Some(root_dir) {
            chain = [p1, p2];
            2
        } else {
            return;
        }
    } else {
        return;
    };

    for &dir in &chain[..count] {
        if io::verify_real_non_reparse_dir(dir).is_err() {
            break;
        }
        let is_empty = match fs::read_dir(dir) {
            Ok(mut iter) => iter.next().is_none(),
            Err(_) => false,
        };
        if !is_empty || fs::remove_dir(dir).is_err() {
            break;
        }
    }
}

#[allow(dead_code)]
fn _assert_systemtime_used(_: SYSTEMTIME) {}

#[cfg(test)]
mod tests {
    use super::parse_filename_timestamp_and_proc;

    #[test]
    fn parses_iso_and_legacy_screenshot_filenames() {
        assert_eq!(
            parse_filename_timestamp_and_proc("2026-12-18_13-46-42_firefox"),
            Some(((2026, 12, 18), 13, 46, 42, "firefox".to_string()))
        );
        assert_eq!(
            parse_filename_timestamp_and_proc("2026-12-18_13-46-42_firefox_01"),
            Some(((2026, 12, 18), 13, 46, 42, "firefox_01".to_string()))
        );
        assert_eq!(
            parse_filename_timestamp_and_proc("12-18-2026_13-46-42_firefox"),
            Some(((2026, 12, 18), 13, 46, 42, "firefox".to_string()))
        );
        assert_eq!(
            parse_filename_timestamp_and_proc("Screenshot_2026-12-18_09-05-01"),
            Some(((2026, 12, 18), 9, 5, 1, String::new()))
        );
        assert_eq!(parse_filename_timestamp_and_proc("random_image"), None);
    }
}
