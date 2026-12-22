use super::crawler::{
    build_item_from_path, collect_index_roots, crawl_all, crawl_subtree, file_mtime_unix,
    is_hidden_system_or_reparse, resolve_recent_folder, scan_windows_recent_files, IndexRoot,
    LauncherIgnoreFilter,
};
use super::db::{LauncherDbCmd, LauncherDbWorker};
use super::index::{normalize_path_key, RamIndex};
use std::fs;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, RwLock,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const WATCH_BUFFER_U32S: usize = 16_384; // 64 KiB 4-byte-aligned buffer per watched root
const OVERFLOW_RESCAN_DEBOUNCE_MS: u64 = 2000;
const RECENT_DEBOUNCE_MS: u64 = 800;
const MAX_OVERFLOW_SUBTREE_ITEMS: usize = 25_000;
const MAX_NEW_SUBFOLDER_ITEMS: usize = 2_000;
const MAX_WATCHED_ROOTS: usize = 58; // Leaves room for stop + control events inside MAXIMUM_WAIT_OBJECTS (64)

/// Event-driven filesystem watcher & background indexer (`easilith-launcher-watch`).
/// Uses overlapped `ReadDirectoryChangesW` + `WaitForMultipleObjects` for 0.0% idle CPU.
pub struct LauncherWatcher {
    stop_flag: Arc<AtomicBool>,
    indexing_flag: Arc<AtomicBool>,
    pending_rebuild: Arc<AtomicBool>,
    custom_folders: Arc<Mutex<Vec<String>>>,
    ignore_filter: Arc<Mutex<Arc<LauncherIgnoreFilter>>>,
    index_recent: Arc<AtomicBool>,
    #[cfg(windows)]
    stop_event: isize,
    #[cfg(windows)]
    wakeup_event: isize,
    handle: Option<JoinHandle<()>>,
}

impl LauncherWatcher {
    pub fn start(
        ram_index: Arc<RwLock<RamIndex>>,
        db_worker: Arc<LauncherDbWorker>,
        initial_folders: Vec<String>,
        initial_filter: LauncherIgnoreFilter,
        initial_index_recent: bool,
        indexing_flag: Arc<AtomicBool>,
    ) -> Option<Self> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let pending_rebuild = Arc::new(AtomicBool::new(true));
        let custom_folders = Arc::new(Mutex::new(initial_folders));
        let ignore_filter = Arc::new(Mutex::new(Arc::new(initial_filter)));
        let index_recent = Arc::new(AtomicBool::new(initial_index_recent));

        #[cfg(windows)]
        let (stop_event, wakeup_event) = unsafe {
            let stop_ev = create_manual_event();
            let wake_ev = create_auto_event();
            if stop_ev == 0 || wake_ev == 0 {
                if stop_ev != 0 {
                    close_raw_handle(stop_ev);
                }
                if wake_ev != 0 {
                    close_raw_handle(wake_ev);
                }
                return None;
            }
            (stop_ev, wake_ev)
        };

        let t_stop = Arc::clone(&stop_flag);
        let t_indexing = Arc::clone(&indexing_flag);
        let t_rebuild = Arc::clone(&pending_rebuild);
        let t_folders = Arc::clone(&custom_folders);
        let t_filter = Arc::clone(&ignore_filter);
        let t_recent = Arc::clone(&index_recent);

        let handle = match thread::Builder::new()
            .name("easilith-launcher-watch".into())
            .spawn(move || {
                #[cfg(windows)]
                run_watcher_loop(
                    t_stop,
                    t_indexing,
                    t_rebuild,
                    t_folders,
                    t_filter,
                    t_recent,
                    ram_index,
                    db_worker,
                    stop_event,
                    wakeup_event,
                );
                #[cfg(not(windows))]
                {
                    let _ = (
                        t_stop,
                        t_indexing,
                        t_rebuild,
                        t_folders,
                        t_filter,
                        t_recent,
                        ram_index,
                        db_worker,
                    );
                }
            }) {
            Ok(h) => h,
            Err(_) => {
                #[cfg(windows)]
                unsafe {
                    close_raw_handle(stop_event);
                    close_raw_handle(wakeup_event);
                }
                return None;
            }
        };

        Some(Self {
            stop_flag,
            indexing_flag,
            pending_rebuild,
            custom_folders,
            ignore_filter,
            index_recent,
            #[cfg(windows)]
            stop_event,
            #[cfg(windows)]
            wakeup_event,
            handle: Some(handle),
        })
    }

    pub fn request_rebuild(&self) {
        self.pending_rebuild.store(true, Ordering::SeqCst);
        self.signal_wakeup();
    }

    pub fn update_config(
        &self,
        folders: Vec<String>,
        new_filter: LauncherIgnoreFilter,
        index_recent: bool,
    ) {
        let folders_changed = if let Ok(mut guard) = self.custom_folders.lock() {
            if *guard != folders {
                *guard = folders;
                true
            } else {
                false
            }
        } else {
            false
        };
        let filter_changed = if let Ok(mut guard) = self.ignore_filter.lock() {
            if **guard != new_filter {
                *guard = Arc::new(new_filter);
                true
            } else {
                false
            }
        } else {
            false
        };
        let prev_recent = self.index_recent.swap(index_recent, Ordering::SeqCst);
        if folders_changed || filter_changed || prev_recent != index_recent {
            self.pending_rebuild.store(true, Ordering::SeqCst);
            self.signal_wakeup();
        }
    }

    pub fn is_indexing(&self) -> bool {
        self.indexing_flag.load(Ordering::Relaxed)
    }

    fn signal_wakeup(&self) {
        #[cfg(windows)]
        unsafe {
            if self.wakeup_event != 0 {
                let _ = SetEvent(self.wakeup_event);
            }
        }
    }
}

impl Drop for LauncherWatcher {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        unsafe {
            if self.stop_event != 0 {
                let _ = SetEvent(self.stop_event);
            }
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        #[cfg(windows)]
        unsafe {
            if self.stop_event != 0 {
                close_raw_handle(self.stop_event);
                self.stop_event = 0;
            }
            if self.wakeup_event != 0 {
                close_raw_handle(self.wakeup_event);
                self.wakeup_event = 0;
            }
        }
    }
}

// ============================================================================
// Raw Win32 Overlapped Directory Watch Engine (0.0% Idle CPU)
// ============================================================================

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn CreateEventW(
        lp_event_attributes: *const std::ffi::c_void,
        b_manual_reset: i32,
        b_initial_state: i32,
        lp_name: *const u16,
    ) -> isize;
    fn SetEvent(h_event: isize) -> i32;
    fn ResetEvent(h_event: isize) -> i32;
    fn CloseHandle(h_object: isize) -> i32;
    fn CancelIoEx(h_file: isize, lp_overlapped: *mut RawOverlapped) -> i32;
    fn WaitForMultipleObjects(
        n_count: u32,
        lp_handles: *const isize,
        b_wait_all: i32,
        dw_milliseconds: u32,
    ) -> u32;
    fn GetOverlappedResult(
        h_file: isize,
        lp_overlapped: *mut RawOverlapped,
        lp_number_of_bytes_transferred: *mut u32,
        b_wait: i32,
    ) -> i32;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *const crate::ipc::SecurityAttributes,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: isize,
    ) -> isize;
    fn ReadDirectoryChangesW(
        h_directory: isize,
        lp_buffer: *mut std::ffi::c_void,
        n_buffer_length: u32,
        b_watch_subtree: i32,
        dw_notify_filter: u32,
        lp_bytes_returned: *mut u32,
        lp_overlapped: *mut RawOverlapped,
        lp_completion_routine: *const std::ffi::c_void,
    ) -> i32;
    fn GetLastError() -> u32;
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct RawOverlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    h_event: isize,
}

#[cfg(windows)]
const INVALID_HANDLE_VAL: isize = -1;
#[cfg(windows)]
const FILE_LIST_DIRECTORY: u32 = 0x0001;
#[cfg(windows)]
const FILE_SHARE_ALL: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0004;
#[cfg(windows)]
const OPEN_EXISTING: u32 = 3;
#[cfg(windows)]
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
#[cfg(windows)]
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
#[cfg(windows)]
const FILE_NOTIFY_FILTER: u32 = 0x0000_0001 // FILE_NOTIFY_CHANGE_FILE_NAME
    | 0x0000_0002 // FILE_NOTIFY_CHANGE_DIR_NAME
    | 0x0000_0010; // FILE_NOTIFY_CHANGE_LAST_WRITE
#[cfg(windows)]
const FILE_ACTION_ADDED: u32 = 1;
#[cfg(windows)]
const FILE_ACTION_REMOVED: u32 = 2;
#[cfg(windows)]
const FILE_ACTION_MODIFIED: u32 = 3;
#[cfg(windows)]
const FILE_ACTION_RENAMED_OLD_NAME: u32 = 4;
#[cfg(windows)]
const FILE_ACTION_RENAMED_NEW_NAME: u32 = 5;
#[cfg(windows)]
const ERROR_NOTIFY_ENUM_DIR: u32 = 1022;
#[cfg(windows)]
const WAIT_OBJECT_0: u32 = 0;
#[cfg(windows)]
const WAIT_TIMEOUT: u32 = 0x0000_0102;
#[cfg(windows)]
const WAIT_FAILED: u32 = 0xFFFF_FFFF;
#[cfg(windows)]
const INFINITE: u32 = 0xFFFF_FFFF;

#[cfg(windows)]
unsafe fn create_manual_event() -> isize {
    CreateEventW(std::ptr::null(), 1, 0, std::ptr::null())
}

#[cfg(windows)]
unsafe fn create_auto_event() -> isize {
    CreateEventW(std::ptr::null(), 0, 0, std::ptr::null())
}

#[cfg(windows)]
unsafe fn close_raw_handle(h: isize) {
    if h != 0 && h != INVALID_HANDLE_VAL {
        let _ = CloseHandle(h);
    }
}

#[cfg(windows)]
struct ActiveWatch {
    root: IndexRoot,
    is_recent_dir: bool,
    dir_handle: isize,
    event_handle: isize,
    overlapped: Box<RawOverlapped>,
    buffer: Vec<u32>,
    armed: bool,
    overflow_rescan_at: Option<Instant>,
}

#[cfg(windows)]
impl ActiveWatch {
    fn open(root: IndexRoot, is_recent_dir: bool) -> Option<Self> {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = root
            .path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let dir_handle = CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_ALL,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                0,
            );
            if dir_handle == 0 || dir_handle == INVALID_HANDLE_VAL {
                return None;
            }
            let event_handle = create_manual_event();
            if event_handle == 0 {
                close_raw_handle(dir_handle);
                return None;
            }
            let mut watch = Self {
                root,
                is_recent_dir,
                dir_handle,
                event_handle,
                overlapped: Box::new(RawOverlapped {
                    h_event: event_handle,
                    ..Default::default()
                }),
                buffer: vec![0u32; WATCH_BUFFER_U32S],
                armed: false,
                overflow_rescan_at: None,
            };
            if !watch.rearm() {
                return None;
            }
            Some(watch)
        }
    }

    fn rearm(&mut self) -> bool {
        unsafe {
            let _ = ResetEvent(self.event_handle);
            self.overlapped.internal = 0;
            self.overlapped.internal_high = 0;
            self.overlapped.offset = 0;
            self.overlapped.offset_high = 0;
            self.overlapped.h_event = self.event_handle;

            let ok = ReadDirectoryChangesW(
                self.dir_handle,
                self.buffer.as_mut_ptr().cast(),
                (self.buffer.len() * std::mem::size_of::<u32>()) as u32,
                if self.root.recursive { 1 } else { 0 },
                FILE_NOTIFY_FILTER,
                std::ptr::null_mut(),
                self.overlapped.as_mut(),
                std::ptr::null(),
            );
            self.armed = ok != 0;
            self.armed
        }
    }
}

#[cfg(windows)]
impl Drop for ActiveWatch {
    fn drop(&mut self) {
        unsafe {
            if self.armed && self.dir_handle != 0 && self.dir_handle != INVALID_HANDLE_VAL {
                let _ = CancelIoEx(self.dir_handle, self.overlapped.as_mut());
                let mut transferred = 0u32;
                let _ = GetOverlappedResult(
                    self.dir_handle,
                    self.overlapped.as_mut(),
                    &mut transferred,
                    1,
                );
                self.armed = false;
            }
            close_raw_handle(self.dir_handle);
            close_raw_handle(self.event_handle);
        }
    }
}

#[cfg(windows)]
fn parse_notify_events(buf: &[u32], bytes_returned: usize) -> Vec<(u32, String)> {
    let mut events = Vec::new();
    let byte_slice: &[u8] = unsafe {
        std::slice::from_raw_parts(
            buf.as_ptr().cast::<u8>(),
            bytes_returned.min(buf.len() * 4),
        )
    };
    let mut offset = 0usize;
    let mut wide: Vec<u16> = Vec::with_capacity(260);
    while offset.checked_add(12).is_some_and(|end| end <= byte_slice.len()) {
        let next_offset = u32::from_le_bytes([
            byte_slice[offset],
            byte_slice[offset + 1],
            byte_slice[offset + 2],
            byte_slice[offset + 3],
        ]) as usize;
        let action = u32::from_le_bytes([
            byte_slice[offset + 4],
            byte_slice[offset + 5],
            byte_slice[offset + 6],
            byte_slice[offset + 7],
        ]);
        let name_bytes = u32::from_le_bytes([
            byte_slice[offset + 8],
            byte_slice[offset + 9],
            byte_slice[offset + 10],
            byte_slice[offset + 11],
        ]) as usize;

        let name_start = offset + 12;
        let name_end = name_start.saturating_add(name_bytes).min(byte_slice.len());
        let units = (name_end - name_start) / 2;
        if units > 0 {
            wide.clear();
            wide.reserve(units);
            for i in 0..units {
                let lo = byte_slice[name_start + i * 2];
                let hi = byte_slice[name_start + i * 2 + 1];
                wide.push(u16::from_le_bytes([lo, hi]));
            }
            events.push((action, String::from_utf16_lossy(&wide)));
        }

        if next_offset == 0 {
            break;
        }
        let Some(next) = offset.checked_add(next_offset) else {
            break;
        };
        offset = next;
    }
    events
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn run_watcher_loop(
    stop_flag: Arc<AtomicBool>,
    indexing_flag: Arc<AtomicBool>,
    pending_rebuild: Arc<AtomicBool>,
    custom_folders: Arc<Mutex<Vec<String>>>,
    ignore_filter: Arc<Mutex<Arc<LauncherIgnoreFilter>>>,
    index_recent: Arc<AtomicBool>,
    ram_index: Arc<RwLock<RamIndex>>,
    db_worker: Arc<LauncherDbWorker>,
    stop_event: isize,
    wakeup_event: isize,
) {
    let _com = super::crawler::ComStaGuard::init();
    let mut watches: Vec<ActiveWatch> = Vec::new();
    let mut wait_handles: Vec<isize> = Vec::with_capacity(2 + MAX_WATCHED_ROOTS);
    let mut recent_refresh_at: Option<Instant> = None;

    let load_filter = |slot: &Arc<Mutex<Arc<LauncherIgnoreFilter>>>| -> Arc<LauncherIgnoreFilter> {
        slot.lock()
            .map(|g| Arc::clone(&g))
            .unwrap_or_else(|_| Arc::new(LauncherIgnoreFilter::from_config(&[], &[], true)))
    };

    while !stop_flag.load(Ordering::Relaxed) {
        if pending_rebuild.swap(false, Ordering::SeqCst) {
            // Drop old watches before re-opening for potentially updated folder list.
            watches.clear();

            let folders = custom_folders
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let active_filter = load_filter(&ignore_filter);
            let roots = collect_index_roots(&folders);

            // Open ReadDirectoryChangesW handles BEFORE crawling so no changes during crawl are missed.
            for root in roots
                .iter()
                .filter(|r| r.is_start_menu || !active_filter.is_excluded_folder_path(&r.path))
                .take(MAX_WATCHED_ROOTS)
            {
                if let Some(w) = ActiveWatch::open(root.clone(), false) {
                    watches.push(w);
                }
            }
            if index_recent.load(Ordering::Relaxed) {
                if let Some(recent_path) = resolve_recent_folder() {
                    let key = normalize_path_key(&recent_path.to_string_lossy());
                    let recent_root = IndexRoot {
                        id: 0,
                        path: recent_path,
                        path_key: key,
                        is_start_menu: false,
                        is_drive_root: false,
                        recursive: false,
                    };
                    if let Some(w) = ActiveWatch::open(recent_root, true) {
                        watches.push(w);
                    }
                }
            }

            // Run full background startup reconcile / manual rebuild.
            indexing_flag.store(true, Ordering::SeqCst);
            let scanned = crawl_all(&roots, &stop_flag, &active_filter);
            if !stop_flag.load(Ordering::Relaxed) {
                db_worker.send_blocking(LauncherDbCmd::CommitFullScan {
                    items: scanned,
                    prune_missing: true,
                });
                if index_recent.load(Ordering::Relaxed) {
                    let recents = scan_windows_recent_files(&active_filter);
                    if let Ok(mut guard) = ram_index.write() {
                        guard.set_recent_files(recents);
                    }
                } else if let Ok(mut guard) = ram_index.write() {
                    guard.set_recent_files(Vec::new());
                }
            }
            indexing_flag.store(false, Ordering::SeqCst);
            crate::ipc::trim_process_working_set();
            continue;
        }

        // Compute nearest debounce deadline (overflow rescan or FOLDERID_Recent refresh) or INFINITE.
        let now = Instant::now();
        let mut next_deadline: Option<Instant> = recent_refresh_at;
        for w in &watches {
            if let Some(dl) = w.overflow_rescan_at {
                next_deadline = Some(match next_deadline {
                    Some(cur) => cur.min(dl),
                    None => dl,
                });
            }
        }
        let wait_ms = match next_deadline {
            None => INFINITE,
            Some(dl) => dl
                .saturating_duration_since(now)
                .as_millis()
                .min((INFINITE - 1) as u128) as u32,
        };

        wait_handles.clear();
        wait_handles.push(stop_event);
        wait_handles.push(wakeup_event);
        for w in &watches {
            wait_handles.push(w.event_handle);
        }

        let wait_rc = unsafe {
            WaitForMultipleObjects(
                wait_handles.len() as u32,
                wait_handles.as_ptr(),
                0,
                wait_ms,
            )
        };

        if wait_rc == WAIT_OBJECT_0 || wait_rc == WAIT_FAILED || stop_flag.load(Ordering::Relaxed) {
            break;
        }

        if wait_rc == WAIT_OBJECT_0 + 1 {
            // Wakeup requested (rebuild / config update).
            continue;
        }

        if wait_rc == WAIT_TIMEOUT {
            let now_t = Instant::now();
            let active_filter = load_filter(&ignore_filter);
            if let Some(dl) = recent_refresh_at {
                if now_t >= dl {
                    recent_refresh_at = None;
                    if index_recent.load(Ordering::Relaxed) {
                        let recents = scan_windows_recent_files(&active_filter);
                        if let Ok(mut guard) = ram_index.write() {
                            guard.set_recent_files(recents);
                        }
                    }
                }
            }
            for w in &mut watches {
                if let Some(dl) = w.overflow_rescan_at {
                    if now_t >= dl {
                        w.overflow_rescan_at = None;
                        if !w.is_recent_dir {
                            let items = crawl_subtree(
                                &w.root,
                                &w.root.path,
                                &stop_flag,
                                &active_filter,
                                MAX_OVERFLOW_SUBTREE_ITEMS,
                            );
                            if !stop_flag.load(Ordering::Relaxed) {
                                db_worker.try_send(LauncherDbCmd::CommitRootRescan {
                                    root_prefix_key: w.root.path_key.clone(),
                                    items,
                                });
                            }
                        }
                    }
                }
            }
            continue;
        }

        if wait_rc >= WAIT_OBJECT_0 + 2 {
            let watch_idx = (wait_rc - (WAIT_OBJECT_0 + 2)) as usize;
            if watch_idx < watches.len() {
                let mut bytes_transferred = 0u32;
                let (ok, err, parsed_events, root_snapshot, is_recent, rearmed) = {
                    let watch = &mut watches[watch_idx];
                    let ok = unsafe {
                        GetOverlappedResult(
                            watch.dir_handle,
                            watch.overlapped.as_mut(),
                            &mut bytes_transferred,
                            0,
                        )
                    };
                    let err = if ok == 0 {
                        unsafe { GetLastError() }
                    } else {
                        0
                    };
                    let parsed_events = if ok != 0 && bytes_transferred > 0 {
                        parse_notify_events(&watch.buffer, bytes_transferred as usize)
                    } else {
                        Vec::new()
                    };
                    let root_snapshot = watch.root.clone();
                    let is_recent = watch.is_recent_dir;
                    let rearmed = watch.rearm();
                    (ok, err, parsed_events, root_snapshot, is_recent, rearmed)
                };

                if !rearmed {
                    // Watched folder became inaccessible/deleted; drop watch immediately so
                    // WaitForMultipleObjects never spins on a dead handle.
                    watches.remove(watch_idx);
                    continue;
                }

                // Copy raw events out, then handle recent/overflow/delta.
                let overflowed =
                    (ok == 0 && err == ERROR_NOTIFY_ENUM_DIR) || (ok != 0 && bytes_transferred == 0);

                if is_recent {
                    recent_refresh_at =
                        Some(Instant::now() + Duration::from_millis(RECENT_DEBOUNCE_MS));
                    continue;
                }

                if overflowed {
                    watches[watch_idx].overflow_rescan_at =
                        Some(Instant::now() + Duration::from_millis(OVERFLOW_RESCAN_DEBOUNCE_MS));
                    continue;
                }

                let active_filter = load_filter(&ignore_filter);
                let gitignore_changed = process_fs_delta_events(
                    &root_snapshot,
                    &parsed_events,
                    &stop_flag,
                    &active_filter,
                    &ram_index,
                    &db_worker,
                );
                if gitignore_changed {
                    watches[watch_idx].overflow_rescan_at =
                        Some(Instant::now() + Duration::from_millis(OVERFLOW_RESCAN_DEBOUNCE_MS));
                }
            }
        }
    }

    watches.clear();
}

#[cfg(windows)]
fn is_gitignore_rel_path(rel_path: &str) -> bool {
    rel_path
        .rsplit(['\\', '/'])
        .next()
        .is_some_and(|leaf| leaf.eq_ignore_ascii_case(".gitignore"))
}

#[cfg(windows)]
fn process_fs_delta_events(
    root: &IndexRoot,
    events: &[(u32, String)],
    stop_flag: &AtomicBool,
    filter: &LauncherIgnoreFilter,
    ram_index: &Arc<RwLock<RamIndex>>,
    db_worker: &Arc<LauncherDbWorker>,
) -> bool {
    let mut gitignore_changed = false;
    let mut i = 0usize;
    while i < events.len() {
        let (action, ref rel_path) = events[i];

        if filter.respect_gitignore() && !root.is_start_menu && is_gitignore_rel_path(rel_path) {
            gitignore_changed = true;
        }

        // Pair atomic renames (RENAMED_OLD_NAME immediately followed by RENAMED_NEW_NAME).
        if action == FILE_ACTION_RENAMED_OLD_NAME {
            let old_full = root.path.join(rel_path);
            let old_key = normalize_path_key(&old_full.to_string_lossy());
            let old_ignored =
                filter.is_ignored_relative_path(&root.path, rel_path, root.is_start_menu, false);

            if let Some(&(FILE_ACTION_RENAMED_NEW_NAME, ref new_rel)) = events.get(i + 1) {
                i += 2;
                if filter.respect_gitignore()
                    && !root.is_start_menu
                    && is_gitignore_rel_path(new_rel)
                {
                    gitignore_changed = true;
                }
                let new_full = root.path.join(new_rel);
                let new_ignored = filter.is_ignored_relative_path(
                    &root.path,
                    new_rel,
                    root.is_start_menu,
                    true,
                ) || is_hidden_system_or_reparse(&new_full);

                if !old_ignored && !new_ignored {
                    let new_orig = new_full.to_string_lossy().into_owned();
                    let new_name = display_name_for_renamed_path(&new_full);
                    let renamed_in_ram = ram_index
                        .write()
                        .map(|mut g| g.rename_path(&old_key, &new_orig, &new_name))
                        .unwrap_or(false);
                    if renamed_in_ram {
                        db_worker.try_send(LauncherDbCmd::RenamePath {
                            old_path_key: old_key,
                            new_path_orig: new_orig,
                            new_name_orig: new_name,
                        });
                    } else {
                        handle_added_path(
                            root,
                            &new_full,
                            stop_flag,
                            filter,
                            ram_index,
                            db_worker,
                        );
                    }
                } else if !old_ignored && new_ignored {
                    handle_removed_path(&old_key, ram_index, db_worker);
                } else if old_ignored && !new_ignored {
                    handle_added_path(root, &new_full, stop_flag, filter, ram_index, db_worker);
                }
                continue;
            } else {
                i += 1;
                if !old_ignored {
                    handle_removed_path(&old_key, ram_index, db_worker);
                }
                continue;
            }
        }

        i += 1;
        let check_gi = action != FILE_ACTION_REMOVED;
        if filter.is_ignored_relative_path(&root.path, rel_path, root.is_start_menu, check_gi) {
            continue;
        }
        let full_path = root.path.join(rel_path);

        match action {
            FILE_ACTION_ADDED | FILE_ACTION_RENAMED_NEW_NAME => {
                handle_added_path(root, &full_path, stop_flag, filter, ram_index, db_worker);
            }
            FILE_ACTION_REMOVED => {
                let path_key = normalize_path_key(&full_path.to_string_lossy());
                handle_removed_path(&path_key, ram_index, db_worker);
            }
            FILE_ACTION_MODIFIED => {
                if let Ok(meta) = fs::symlink_metadata(&full_path) {
                    if meta.is_file() {
                        let mtime = file_mtime_unix(&meta);
                        let path_key = normalize_path_key(&full_path.to_string_lossy());
                        let mtime_changed = ram_index
                            .write()
                            .map(|mut guard| guard.update_mtime(&path_key, mtime))
                            .unwrap_or(true);
                        if mtime_changed {
                            db_worker.try_send(LauncherDbCmd::UpdateMtime {
                                path_key,
                                mtime_unix: mtime,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }
    gitignore_changed
}

#[cfg(windows)]
fn display_name_for_renamed_path(path: &std::path::Path) -> String {
    let ext_is_shortcut = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            e.eq_ignore_ascii_case("lnk")
                || e.eq_ignore_ascii_case("appref-ms")
                || e.eq_ignore_ascii_case("url")
        })
        .unwrap_or(false);
    if ext_is_shortcut {
        path.file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| path.to_string_lossy().into_owned())
    } else {
        path.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned())
    }
}

#[cfg(windows)]
fn handle_added_path(
    root: &IndexRoot,
    full_path: &PathBuf,
    stop_flag: &AtomicBool,
    filter: &LauncherIgnoreFilter,
    ram_index: &Arc<RwLock<RamIndex>>,
    db_worker: &Arc<LauncherDbWorker>,
) {
    if is_hidden_system_or_reparse(full_path) {
        return;
    }
    if let Some(item) =
        build_item_from_path(full_path, root.id, root.is_start_menu, true, filter)
    {
        if let Ok(mut guard) = ram_index.write() {
            guard.upsert_live(item.clone());
        }
        db_worker.try_send(LauncherDbCmd::UpsertItem(item));
    }

    // If a newly created/copied directory appeared, index its immediate/nested contents boundedly.
    if full_path.is_dir() && root.recursive {
        let nested = crawl_subtree(root, full_path, stop_flag, filter, MAX_NEW_SUBFOLDER_ITEMS);
        if !nested.is_empty() {
            if let Ok(mut guard) = ram_index.write() {
                for item in &nested {
                    guard.upsert_live(item.clone());
                }
            }
            for item in nested {
                db_worker.try_send(LauncherDbCmd::UpsertItem(item));
            }
        }
    }
}

#[cfg(windows)]
fn handle_removed_path(
    path_key: &str,
    ram_index: &Arc<RwLock<RamIndex>>,
    db_worker: &Arc<LauncherDbWorker>,
) {
    if let Ok(mut guard) = ram_index.write() {
        guard.remove_path_or_subtree(path_key);
    }
    db_worker.try_send(LauncherDbCmd::RemoveSubtree {
        path_key: path_key.to_string(),
    });
}
