use crate::config::AppConfig;
use crate::launcher::index::{fold_lower, fuzzy_score, ItemKind, ResultSection, SearchResult};
use crate::storage::now_unix_secs;
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, AtomicU16, AtomicU32, Ordering},
    Arc, Mutex,
};
use std::thread::{self, JoinHandle};

const WM_CLIPBOARDUPDATE: u32 = 0x031D;
const WM_APP_CLIP_QUIT: u32 = 0x8031;

#[derive(Clone)]
pub struct ClipboardEntry {
    pub id: u64,
    pub text: String,
    pub captured_at_secs: u64,
}

impl ClipboardEntry {
    fn wipe(&mut self) {
        // Zero buffer bytes before releasing heap allocation so evicted secrets/text do not linger.
        // SAFETY: we immediately call `clear()` after overwriting bytes with 0x00 (valid UTF-8).
        unsafe {
            let bytes = self.text.as_bytes_mut();
            for b in bytes.iter_mut() {
                std::ptr::write_volatile(b, 0);
            }
        }
        self.text.clear();
        self.text.shrink_to_fit();
    }
}

struct StoreInner {
    next_id: u64,
    last_seq: u32,
    entries: VecDeque<ClipboardEntry>,
}

/// Pure in-RAM, bounded, TTL-expiring clipboard history buffer (zero disk/SQLite writes).
/// Automatically ignores sensitive/password formats via Win32 clipboard format metadata.
pub struct ClipboardHistoryStore {
    inner: Mutex<StoreInner>,
    max_items: AtomicU16,
    ttl_secs: AtomicU32,
    max_entry_bytes: AtomicU32,
}

impl ClipboardHistoryStore {
    pub fn new(max_items: u16, ttl_minutes: u32, max_entry_bytes: u32) -> Self {
        Self {
            inner: Mutex::new(StoreInner {
                next_id: 1,
                last_seq: 0,
                entries: VecDeque::new(),
            }),
            max_items: AtomicU16::new(max_items.clamp(5, 100)),
            ttl_secs: AtomicU32::new(ttl_minutes.clamp(1, 1440).saturating_mul(60)),
            max_entry_bytes: AtomicU32::new(max_entry_bytes.clamp(256, 65_536)),
        }
    }

    pub fn update_limits(&self, max_items: u16, ttl_minutes: u32, max_entry_bytes: u32) {
        self.max_items.store(max_items.clamp(5, 100), Ordering::Relaxed);
        self.ttl_secs
            .store(ttl_minutes.clamp(1, 1440).saturating_mul(60), Ordering::Relaxed);
        self.max_entry_bytes
            .store(max_entry_bytes.clamp(256, 65_536), Ordering::Relaxed);
        let now = now_unix_secs();
        if let Ok(mut guard) = self.inner.lock() {
            self.prune_locked(&mut guard, now);
        }
    }

    #[inline]
    pub fn max_entry_bytes(&self) -> usize {
        self.max_entry_bytes.load(Ordering::Relaxed) as usize
    }

    fn prune_locked(&self, guard: &mut StoreInner, now_secs: u64) {
        let ttl = self.ttl_secs.load(Ordering::Relaxed) as u64;
        let max_items = self.max_items.load(Ordering::Relaxed) as usize;

        guard.entries.retain_mut(|entry| {
            let expired = now_secs.saturating_sub(entry.captured_at_secs) >= ttl;
            if expired {
                entry.wipe();
                false
            } else {
                true
            }
        });

        while guard.entries.len() > max_items {
            if let Some(mut old) = guard.entries.pop_back() {
                old.wipe();
            }
        }
    }

    pub fn push_text(&self, text: String, seq_num: u32, now_secs: u64) {
        if text.trim().is_empty() || text.len() > self.max_entry_bytes() {
            return;
        }
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        if seq_num != 0 && guard.last_seq == seq_num {
            return;
        }
        guard.last_seq = seq_num;
        self.prune_locked(&mut guard, now_secs);

        // Deduplicate: if identical entry already exists, move it to front and refresh timestamp.
        if let Some(pos) = guard.entries.iter().position(|e| e.text == text) {
            if let Some(mut existing) = guard.entries.remove(pos) {
                existing.captured_at_secs = now_secs;
                guard.entries.push_front(existing);
                return;
            }
        }

        let id = guard.next_id;
        guard.next_id = guard.next_id.wrapping_add(1).max(1);
        guard.entries.push_front(ClipboardEntry {
            id,
            text,
            captured_at_secs: now_secs,
        });
        self.prune_locked(&mut guard, now_secs);
    }

    pub fn clear(&self) -> usize {
        let Ok(mut guard) = self.inner.lock() else {
            return 0;
        };
        let count = guard.entries.len();
        for mut entry in guard.entries.drain(..) {
            entry.wipe();
        }
        guard.entries.shrink_to_fit();
        count
    }

    pub fn remove_by_key(&self, path_key: &str) -> bool {
        let Some(id_str) = path_key.strip_prefix("clip::") else {
            return false;
        };
        let Ok(id) = id_str.parse::<u64>() else {
            return false;
        };
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        if let Some(pos) = guard.entries.iter().position(|e| e.id == id) {
            if let Some(mut entry) = guard.entries.remove(pos) {
                entry.wipe();
                return true;
            }
        }
        false
    }

    pub fn len(&self) -> usize {
        let now = now_unix_secs();
        let Ok(mut guard) = self.inner.lock() else {
            return 0;
        };
        self.prune_locked(&mut guard, now);
        guard.entries.len()
    }

    pub fn estimated_ram_bytes(&self) -> u64 {
        let Ok(guard) = self.inner.lock() else {
            return 0;
        };
        let mut total = std::mem::size_of::<StoreInner>() as u64;
        for entry in &guard.entries {
            total = total.saturating_add(
                (std::mem::size_of::<ClipboardEntry>() + entry.text.capacity()) as u64,
            );
        }
        total
    }

    pub fn query_results(&self, raw_filter: &str, max_results: usize) -> Vec<SearchResult> {
        self.query_results_at(raw_filter, max_results, now_unix_secs())
    }

    pub(crate) fn query_results_at(
        &self,
        raw_filter: &str,
        max_results: usize,
        now: u64,
    ) -> Vec<SearchResult> {
        let Ok(mut guard) = self.inner.lock() else {
            return Vec::new();
        };
        self.prune_locked(&mut guard, now);
        if guard.entries.is_empty() {
            return Vec::new();
        }

        let trimmed = raw_filter.trim();
        let q_fold = fold_lower(trimmed);
        let q_chars: Vec<char> = q_fold.chars().collect();
        let max_out = max_results.clamp(1, 12);

        let mut results = Vec::new();
        let mut pos_buf = Vec::with_capacity(16);

        for (idx, entry) in guard.entries.iter().enumerate() {
            let preview_raw = format_preview_line(&entry.text);

            if q_chars.is_empty() {
                let age = format_age_short(now.saturating_sub(entry.captured_at_secs));
                let chars_len = entry.text.chars().count();
                let subtitle = format!("{} · {} симв. · Enter — копировать", age, chars_len);
                results.push(SearchResult {
                    path_key: format!("clip::{}", entry.id),
                    path_orig: entry.text.clone(),
                    name_orig: preview_raw,
                    subtitle,
                    kind: ItemKind::Clipboard,
                    section: ResultSection::None,
                    match_positions: Vec::new(),
                    score: 10_000 - (idx as i32),
                    color_swatch: None,
                    window_hwnd: 0,
                });
                if results.len() >= max_out {
                    break;
                }
            } else {
                let preview_fold = fold_lower(&preview_raw);
                let preview_chars: Vec<char> = preview_fold.chars().collect();
                pos_buf.clear();
                let score_preview =
                    fuzzy_score(&q_chars, &preview_chars, &preview_raw, &mut pos_buf)
                        .map(|s| (s + 200, pos_buf.clone()));
                let best = if let Some(pair) = score_preview {
                    Some(pair)
                } else if fold_lower(&entry.text).contains(&q_fold) {
                    Some((150 - (idx as i32), Vec::new()))
                } else {
                    None
                };

                if let Some((score, positions)) = best {
                    let age = format_age_short(now.saturating_sub(entry.captured_at_secs));
                    let chars_len = entry.text.chars().count();
                    let subtitle = format!("{} · {} симв. · Enter — копировать", age, chars_len);
                    results.push(SearchResult {
                        path_key: format!("clip::{}", entry.id),
                        path_orig: entry.text.clone(),
                        name_orig: preview_raw,
                        subtitle,
                        kind: ItemKind::Clipboard,
                        section: ResultSection::None,
                        match_positions: positions,
                        score,
                        color_swatch: None,
                        window_hwnd: 0,
                    });
                }
            }
        }

        if !q_chars.is_empty() {
            results.sort_by(|a, b| b.score.cmp(&a.score));
            results.truncate(max_out);
        }
        results
    }
}

fn format_preview_line(text: &str) -> String {
    const MAX_PREVIEW_CHARS: usize = 96;
    let mut out = String::with_capacity(MAX_PREVIEW_CHARS);
    let mut count = 0usize;
    let mut leading = true;
    for ch in text.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            if !leading && count < MAX_PREVIEW_CHARS {
                out.push(' ');
                count += 1;
            }
            if count < MAX_PREVIEW_CHARS {
                out.push('↵');
                count += 1;
                leading = false;
            }
            if count < MAX_PREVIEW_CHARS {
                out.push(' ');
                count += 1;
            }
        } else {
            let mapped = if ch == '\t' { ' ' } else { ch };
            if leading && mapped.is_whitespace() {
                continue;
            }
            leading = false;
            if count < MAX_PREVIEW_CHARS {
                out.push(mapped);
                count += 1;
            }
        }
        if count >= MAX_PREVIEW_CHARS {
            break;
        }
    }
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    if out.is_empty() {
        "(пустая строка)".into()
    } else {
        out
    }
}

fn format_age_short(elapsed_secs: u64) -> String {
    if elapsed_secs < 60 {
        "только что".into()
    } else if elapsed_secs < 3_600 {
        format!("{} мин назад", elapsed_secs / 60)
    } else {
        format!("{} ч назад", elapsed_secs / 3_600)
    }
}

/// Runtime controller for the optional ephemeral Clipboard History module.
/// Stored as `Option<ClipboardHistoryController>` inside `ModuleRegistry`.
/// Uses a hidden `HWND_MESSAGE` window + `AddClipboardFormatListener` (0.0% idle CPU).
pub struct ClipboardHistoryController {
    store: Arc<ClipboardHistoryStore>,
    hwnd_raw: Arc<AtomicIsize>,
    handle: Option<JoinHandle<()>>,
}

impl ClipboardHistoryController {
    pub fn start(cfg: &AppConfig) -> Option<Self> {
        let store = Arc::new(ClipboardHistoryStore::new(
            cfg.clipboard_history_max_items,
            cfg.clipboard_history_ttl_minutes,
            cfg.clipboard_history_max_entry_bytes,
        ));
        let hwnd_raw = Arc::new(AtomicIsize::new(0));
        let cancelled = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<bool>(1);

        let t_store = Arc::clone(&store);
        let t_hwnd = Arc::clone(&hwnd_raw);
        let t_cancelled = Arc::clone(&cancelled);

        let handle = thread::Builder::new()
            .name("easilith-clipboard-history".into())
            .spawn(move || {
                #[cfg(windows)]
                run_listener_thread(t_store, t_hwnd, t_cancelled, ready_tx);
                #[cfg(not(windows))]
                {
                    let _ = (t_store, t_hwnd, t_cancelled);
                    let _ = ready_tx.send(true);
                }
            })
            .ok()?;

        let ok = ready_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap_or(false);
        if !ok {
            cancelled.store(true, Ordering::SeqCst);
            #[cfg(windows)]
            {
                let raw = hwnd_raw.swap(0, Ordering::SeqCst);
                if raw != 0 {
                    unsafe {
                        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
                        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
                        let _ = PostMessageW(
                            HWND(raw as *mut _),
                            WM_APP_CLIP_QUIT,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
            let _ = handle.join();
            return None;
        }

        Some(Self {
            store,
            hwnd_raw,
            handle: Some(handle),
        })
    }

    #[inline]
    pub fn store(&self) -> Arc<ClipboardHistoryStore> {
        Arc::clone(&self.store)
    }

    pub fn update_config(&self, cfg: &AppConfig) {
        self.store.update_limits(
            cfg.clipboard_history_max_items,
            cfg.clipboard_history_ttl_minutes,
            cfg.clipboard_history_max_entry_bytes,
        );
    }

    pub fn clear(&self) -> usize {
        self.store.clear()
    }

    pub fn entry_count(&self) -> usize {
        self.store.len()
    }

    pub fn estimated_ram_bytes(&self) -> u64 {
        self.store.estimated_ram_bytes()
    }
}

impl Drop for ClipboardHistoryController {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.swap(0, Ordering::AcqRel);
            if raw != 0 {
                unsafe {
                    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
                    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
                    let _ = PostMessageW(
                        HWND(raw as *mut _),
                        WM_APP_CLIP_QUIT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let _ = self.store.clear();
    }
}

#[cfg(windows)]
mod win32_listener {
    use super::*;
    use std::cell::RefCell;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::DataExchange::{
        AddClipboardFormatListener, CloseClipboard, GetClipboardData, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
        RemoveClipboardFormatListener,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        PostQuitMessage, RegisterClassW, TranslateMessage, HWND_MESSAGE, MSG, WINDOW_EX_STYLE,
        WINDOW_STYLE, WM_DESTROY, WNDCLASSW,
    };

    const CF_UNICODETEXT: u32 = 13;

    struct SensitiveFormats {
        exclude_monitor: u32,
        viewer_ignore: u32,
        can_include_history: u32,
        can_upload_cloud: u32,
    }

    impl SensitiveFormats {
        unsafe fn register() -> Self {
            Self {
                exclude_monitor: RegisterClipboardFormatW(w!(
                    "ExcludeClipboardContentFromMonitorProcessing"
                )),
                viewer_ignore: RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")),
                can_include_history: RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
                can_upload_cloud: RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")),
            }
        }

        /// Returns `true` if clipboard metadata marks the current content as sensitive/secret
        /// (e.g., set by password managers such as KeePass, Bitwarden, 1Password, Windows Hello).
        unsafe fn should_exclude_current(&self) -> bool {
            if self.exclude_monitor != 0 && IsClipboardFormatAvailable(self.exclude_monitor).is_ok()
            {
                return true;
            }
            if self.viewer_ignore != 0 && IsClipboardFormatAvailable(self.viewer_ignore).is_ok() {
                return true;
            }
            if self.can_include_history != 0
                && IsClipboardFormatAvailable(self.can_include_history).is_ok()
                && matches!(read_clipboard_dword(self.can_include_history), None | Some(0))
            {
                return true;
            }
            if self.can_upload_cloud != 0
                && IsClipboardFormatAvailable(self.can_upload_cloud).is_ok()
                && matches!(read_clipboard_dword(self.can_upload_cloud), None | Some(0))
            {
                return true;
            }
            false
        }
    }

    unsafe fn read_clipboard_dword(format: u32) -> Option<u32> {
        let handle = GetClipboardData(format).ok()?;
        if handle.0.is_null() {
            return None;
        }
        let hmem = HGLOBAL(handle.0);
        let size = GlobalSize(hmem);
        if size < 4 {
            return None;
        }
        let ptr = GlobalLock(hmem) as *const u32;
        if ptr.is_null() {
            return None;
        }
        let val = std::ptr::read_unaligned(ptr);
        let _ = GlobalUnlock(hmem);
        Some(val)
    }

    unsafe fn capture_current_clipboard(
        hwnd: HWND,
        store: &ClipboardHistoryStore,
        formats: &SensitiveFormats,
    ) {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() {
            return;
        }
        let seq = GetClipboardSequenceNumber();
        let mut opened = false;
        for attempt in 0..5 {
            if OpenClipboard(hwnd).is_ok() {
                opened = true;
                break;
            }
            if attempt < 4 {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
        }
        if !opened {
            return;
        }

        let mut captured: Option<String> = None;
        if !formats.should_exclude_current() {
            if let Ok(handle) = GetClipboardData(CF_UNICODETEXT) {
                if !handle.0.is_null() {
                    let hmem = HGLOBAL(handle.0);
                    let max_bytes = store.max_entry_bytes();
                    let alloc_bytes = GlobalSize(hmem);
                    if alloc_bytes >= 2 {
                        let ptr = GlobalLock(hmem) as *const u16;
                        if !ptr.is_null() {
                            let max_u16 = (alloc_bytes / 2).min(max_bytes + 1);
                            let mut len = 0usize;
                            while len < max_u16 && *ptr.add(len) != 0 {
                                len += 1;
                            }
                            if len > 0 && len < max_u16 {
                                let slice = std::slice::from_raw_parts(ptr, len);
                                let s = String::from_utf16_lossy(slice);
                                if s.len() <= max_bytes {
                                    captured = Some(s);
                                }
                            }
                            let _ = GlobalUnlock(hmem);
                        }
                    }
                }
            }
        }
        let _ = CloseClipboard();

        if let Some(text) = captured {
            store.push_text(text, seq, now_unix_secs());
        }
    }

    struct ListenerState {
        store: Arc<ClipboardHistoryStore>,
        formats: SensitiveFormats,
    }

    thread_local! {
        static LISTENER_STATE: RefCell<Option<ListenerState>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn listener_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_CLIPBOARDUPDATE => {
                LISTENER_STATE.with(|cell| {
                    if let Ok(borrow) = cell.try_borrow() {
                        if let Some(ref st) = *borrow {
                            capture_current_clipboard(hwnd, &st.store, &st.formats);
                        }
                    }
                });
                LRESULT(0)
            }
            WM_APP_CLIP_QUIT => {
                let _ = RemoveClipboardFormatListener(hwnd);
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub(super) fn run_listener_thread(
        store: Arc<ClipboardHistoryStore>,
        hwnd_out: Arc<AtomicIsize>,
        cancelled: Arc<AtomicBool>,
        ready_tx: crossbeam_channel::Sender<bool>,
    ) {
        unsafe {
            let hinst = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
            let class_name = w!("EasilithClipboardHistoryListener");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(listener_wndproc),
                hInstance: hinst.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                None,
                hinst,
                None,
            ) else {
                let _ = ready_tx.send(false);
                return;
            };

            if AddClipboardFormatListener(hwnd).is_err() {
                let _ = DestroyWindow(hwnd);
                let _ = ready_tx.send(false);
                return;
            }

            let formats = SensitiveFormats::register();
            LISTENER_STATE.with(|cell| {
                *cell.borrow_mut() = Some(ListenerState { store, formats });
            });

            hwnd_out.store(hwnd.0 as isize, Ordering::SeqCst);
            if cancelled.load(Ordering::SeqCst) {
                hwnd_out.swap(0, Ordering::SeqCst);
                LISTENER_STATE.with(|cell| {
                    *cell.borrow_mut() = None;
                });
                let _ = RemoveClipboardFormatListener(hwnd);
                let _ = DestroyWindow(hwnd);
                let _ = ready_tx.send(false);
                return;
            }
            let _ = ready_tx.send(true);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            LISTENER_STATE.with(|cell| {
                *cell.borrow_mut() = None;
            });
            hwnd_out.store(0, Ordering::SeqCst);
        }
    }
}

#[cfg(windows)]
use win32_listener::run_listener_thread;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_caps_and_expires_entries() {
        let store = ClipboardHistoryStore::new(5, 1, 1024);
        store.push_text("alpha".into(), 1, 100);
        store.push_text("beta".into(), 2, 110);
        store.push_text("alpha".into(), 3, 120); // moves alpha to front

        let res = store.query_results_at("", 10, 125);
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].path_orig, "alpha");
        assert_eq!(res[1].path_orig, "beta");

        // Exceed cap of 5
        for i in 0..6 {
            store.push_text(format!("item-{i}"), 10 + i as u32, 130 + i as u64);
        }
        assert_eq!(store.inner.lock().unwrap().entries.len(), 5);

        // TTL expiry (1 min = 60s)
        {
            let mut g = store.inner.lock().unwrap();
            store.prune_locked(&mut g, 300);
            assert!(g.entries.is_empty());
        }
    }

    #[test]
    fn rejects_empty_and_oversized_entries() {
        let store = ClipboardHistoryStore::new(5, 60, 256);
        store.push_text("   \n\t ".into(), 1, 100);
        store.push_text("x".repeat(300), 2, 101);
        assert_eq!(store.inner.lock().unwrap().entries.len(), 0);
    }
}
