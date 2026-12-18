use super::calc;
use super::commands;
#[cfg(windows)]
use super::crawler::ComStaGuard;
use super::db::{LauncherDbCmd, LauncherDbWorker};
use super::icons::IconCache;
use super::index::{
    fold_lower, parse_search_filter, ItemKind, RamIndex, ResultSection, SearchFilter, SearchResult,
};
use super::windows_search::{
    activate_open_window, collect_open_windows, search_open_windows, OpenWindowEntry,
};
use crate::storage::now_unix_secs;
use crate::ui_common::{
    create_ui_font, draw_icon_folder, draw_icon_search, draw_icon_windows, draw_text_line,
    measure_text_width, rgb, to_wide, ui_display_font_face, ui_font_face, Canvas, COL_ACCENT,
    COL_BG, COL_CARD_ROW_HOVER, COL_DIVIDER, COL_MENU_BG, COL_MENU_BORDER, COL_ROW_HOVER,
    COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY, COL_WARNING_TEXT,
};
use std::cell::RefCell;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering},
    Arc, RwLock,
};
use std::thread::{self, JoinHandle};

const WM_APP_OVERLAY_TOGGLE: u32 = 0x8021;
const WM_APP_OVERLAY_QUIT: u32 = 0x8022;
const MAX_QUERY_CHARS: usize = 128;

/// Logical (96-DPI) layout metrics for the Spotlight-style search overlay.
const OVERLAY_WIDTH_DIP: i32 = 620;
const WINDOW_RADIUS_DIP: f32 = 18.0;
const SEARCH_BAR_H_DIP: i32 = 54;
const SECTION_HDR_H_DIP: i32 = 24;
const ROW_H_DIP: i32 = 46;
const NOTICE_H_DIP: i32 = 26;
const FOOTER_H_DIP: i32 = 30;
const LIST_PAD_Y_DIP: i32 = 6;
const EMPTY_HINT_H_DIP: i32 = 58;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchMode {
    Normal,
    OpenContainingFolder,
    RunAsAdmin,
}

/// Manages the dedicated `easilith-launcher-ui` Win32 message-loop thread for the Win+F overlay.
/// 0.0% idle CPU when hidden (pure blocking `GetMessageW` loop with zero timers).
pub struct LauncherOverlay {
    hwnd_raw: Arc<AtomicIsize>,
    max_results: Arc<AtomicU8>,
    index_recent: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LauncherOverlay {
    pub fn start(
        ram_index: Arc<RwLock<RamIndex>>,
        db_worker: Arc<LauncherDbWorker>,
        indexing_flag: Arc<AtomicBool>,
        max_results: u8,
        index_recent: bool,
    ) -> Option<Self> {
        let hwnd_raw = Arc::new(AtomicIsize::new(0));
        let max_results_atom = Arc::new(AtomicU8::new(max_results.clamp(5, 10)));
        let index_recent_atom = Arc::new(AtomicBool::new(index_recent));

        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<bool>(1);
        let t_hwnd = Arc::clone(&hwnd_raw);
        let t_max = Arc::clone(&max_results_atom);
        let t_recent = Arc::clone(&index_recent_atom);

        let handle = thread::Builder::new()
            .name("easilith-launcher-ui".into())
            .spawn(move || {
                #[cfg(windows)]
                run_overlay_thread(
                    t_hwnd,
                    ram_index,
                    db_worker,
                    indexing_flag,
                    t_max,
                    t_recent,
                    ready_tx,
                );
                #[cfg(not(windows))]
                {
                    let _ = (t_hwnd, ram_index, db_worker, indexing_flag, t_max, t_recent);
                    let _ = ready_tx.send(true);
                }
            })
            .ok()?;

        let ok = ready_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap_or(false);
        if !ok {
            let _ = handle.join();
            return None;
        }

        Some(Self {
            hwnd_raw,
            max_results: max_results_atom,
            index_recent: index_recent_atom,
            handle: Some(handle),
        })
    }

    /// Toggles overlay visibility (opens if hidden, hides + On-Demand Drop if already visible).
    pub fn toggle(&self) {
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
                    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
                    let _ = PostMessageW(
                        HWND(raw as *mut _),
                        WM_APP_OVERLAY_TOGGLE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }

    pub fn update_config(&self, max_results: u8, index_recent: bool) {
        self.max_results
            .store(max_results.clamp(5, 10), Ordering::Relaxed);
        self.index_recent.store(index_recent, Ordering::Relaxed);
    }
}

impl Drop for LauncherOverlay {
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
                        WM_APP_OVERLAY_QUIT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

// ============================================================================
// Pure Text-Editing Cursor / Word-Boundary Helpers
// ============================================================================

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Punct,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn char_class(ch: char) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Space
    } else if ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn prev_word_boundary(s: &str, caret: usize) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let mut i = caret.min(chars.len());
    while i > 0 && char_class(chars[i - 1]) == CharClass::Space {
        i -= 1;
    }
    if i == 0 {
        return 0;
    }
    let cls = char_class(chars[i - 1]);
    while i > 0 && char_class(chars[i - 1]) == cls {
        i -= 1;
    }
    i
}

#[cfg_attr(not(windows), allow(dead_code))]
fn next_word_boundary(s: &str, caret: usize) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len();
    let mut i = caret.min(len);
    if i >= len {
        return len;
    }
    let cls = char_class(chars[i]);
    if cls == CharClass::Space {
        while i < len && char_class(chars[i]) == CharClass::Space {
            i += 1;
        }
        return i;
    }
    while i < len && char_class(chars[i]) == cls {
        i += 1;
    }
    while i < len && char_class(chars[i]) == CharClass::Space {
        i += 1;
    }
    i
}

#[cfg_attr(not(windows), allow(dead_code))]
fn word_bounds_at(s: &str, char_idx: usize) -> (usize, usize) {
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len();
    if len == 0 {
        return (0, 0);
    }
    let mut idx = char_idx.min(len - 1);
    if char_idx < len
        && char_class(chars[idx]) == CharClass::Space
        && idx > 0
        && char_class(chars[idx - 1]) != CharClass::Space
    {
        idx -= 1;
    }
    let cls = char_class(chars[idx]);
    let mut start = idx;
    while start > 0 && char_class(chars[start - 1]) == cls {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < len && char_class(chars[end]) == cls {
        end += 1;
    }
    (start, end)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn build_help_prefix_results() -> Vec<SearchResult> {
    vec![
        SearchResult {
            path_key: "Расчёт".into(),
            path_orig: "= ".into(),
            name_orig: "=".into(),
            subtitle: "Калькулятор и быстрые расчёты (пример: = 2 + 2 * 10)".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Команды".into(),
            path_orig: "> ".into(),
            name_orig: ">".into(),
            subtitle: "Системные команды (сон, блокировка, очистка корзины, настройки)".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Приложения".into(),
            path_orig: "app:".into(),
            name_orig: "app:".into(),
            subtitle: "Поиск только среди приложений".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Файлы".into(),
            path_orig: "file:".into(),
            name_orig: "file:".into(),
            subtitle: "Поиск только по файлам".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Папки".into(),
            path_orig: "dir:".into(),
            name_orig: "dir:".into(),
            subtitle: "Поиск только по папкам".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Окна".into(),
            path_orig: "win:".into(),
            name_orig: "win:".into(),
            subtitle: "Поиск и переключение между открытыми окнами".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
    ]
}

// ============================================================================
// Native Win32 Overlay Implementation
// ============================================================================

#[cfg(windows)]
mod win32_overlay {
    use super::*;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::OnceLock;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{
        COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint,
        GdiFlush, GetMonitorInfoW, IntersectClipRect, MonitorFromPoint, RestoreDC, SaveDC,
        ScreenToClient, SelectObject, SetBkMode, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        BLENDFUNCTION, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
        DT_PATH_ELLIPSIS, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC, HFONT, MONITORINFO,
        MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, TRANSPARENT,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_LOCAL_SERVER};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_A, VK_BACK, VK_C, VK_CONTROL,
        VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT,
        VK_SHIFT, VK_TAB, VK_UP, VK_V, VK_X,
    };
    use windows::Win32::UI::Shell::{
        ApplicationActivationManager, IApplicationActivationManager, ILFree,
        SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteExW, AO_NONE,
        SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, BringWindowToTop, CreateWindowExW, DefWindowProcW,
        DestroyWindow, DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW,
        GetWindowLongPtrW, GetWindowThreadProcessId, IsWindow, LoadCursorW, PostQuitMessage,
        RegisterClassW, SetCursor, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, TranslateMessage, UpdateLayeredWindow, ASFW_ANY, CS_DBLCLKS, CS_HREDRAW,
        CS_VREDRAW, GWLP_USERDATA, HTCLIENT, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_IBEAM, MSG,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE,
        SW_SHOWNORMAL, ULW_ALPHA, WM_CAPTURECHANGED, WM_CHAR, WM_DESTROY, WM_DPICHANGED,
        WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
        WM_MOUSEWHEEL, WM_PAINT, WM_SETCURSOR, WNDCLASSW, WS_CLIPCHILDREN, WS_EX_LAYERED,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    #[link(name = "user32")]
    extern "system" {
        fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: i32) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalFree(hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    }

    const OVERLAY_CLASS: PCWSTR = w!("EasilithLauncherOverlay");
    const CF_UNICODETEXT: u32 = 13;

    #[inline]
    fn scale(px: i32, dpi: i32) -> i32 {
        (px * dpi + 48) / 96
    }

    #[inline]
    fn scalef(px: f32, dpi: i32) -> f32 {
        (px * dpi as f32) / 96.0
    }

    struct OverlayFonts {
        search: HFONT,
        section: HFONT,
        item_name: HFONT,
        item_name_bold: HFONT,
        item_sub: HFONT,
        footer: HFONT,
    }

    impl OverlayFonts {
        unsafe fn create(dpi: i32) -> Self {
            let body = ui_font_face();
            let display = ui_display_font_face();
            Self {
                search: create_ui_font(dpi, 13, 400, display),
                section: create_ui_font(dpi, 8, 600, body),
                item_name: create_ui_font(dpi, 10, 500, body),
                item_name_bold: create_ui_font(dpi, 10, 700, body),
                item_sub: create_ui_font(dpi, 8, 400, body),
                footer: create_ui_font(dpi, 8, 400, body),
            }
        }

        unsafe fn destroy(&mut self) {
            for f in [
                &mut self.search,
                &mut self.section,
                &mut self.item_name,
                &mut self.item_name_bold,
                &mut self.item_sub,
                &mut self.footer,
            ] {
                if !f.0.is_null() {
                    let _ = DeleteObject(*f);
                    *f = HFONT::default();
                }
            }
        }
    }

    impl Drop for OverlayFonts {
        fn drop(&mut self) {
            unsafe {
                self.destroy();
            }
        }
    }

    struct RowVisualSlot {
        result_idx: usize,
        rect: RECT,
    }

    struct OverlayState {
        ram_index: Arc<RwLock<RamIndex>>,
        db_worker: Arc<LauncherDbWorker>,
        indexing_flag: Arc<AtomicBool>,
        max_results: Arc<AtomicU8>,
        index_recent: Arc<AtomicBool>,
        dpi: i32,
        fonts: OverlayFonts,
        canvas: Canvas,
        icon_cache: IconCache,
        visible: bool,
        drag_pending: bool,
        dragging: bool,
        drag_moved: bool,
        drag_start_cursor: POINT,
        drag_offset_x: i32,
        drag_offset_y: i32,
        query: String,
        caret_char: usize,
        sel_anchor: Option<usize>,
        text_selecting: bool,
        query_scroll_x: i32,
        high_surrogate: Option<u16>,
        open_windows: Vec<OpenWindowEntry>,
        results: Vec<SearchResult>,
        row_slots: Vec<RowVisualSlot>,
        selected_idx: usize,
        hovered_idx: Option<usize>,
        help_mode: bool,
        help_btn_hovered: bool,
        help_btn_pressed: bool,
        status_notice: Option<String>,
        work_area: RECT,
        anchor_x: i32,
        anchor_y: i32,
        cur_w: i32,
        cur_h: i32,
    }

    impl OverlayState {
        unsafe fn new(
            ram_index: Arc<RwLock<RamIndex>>,
            db_worker: Arc<LauncherDbWorker>,
            indexing_flag: Arc<AtomicBool>,
            max_results: Arc<AtomicU8>,
            index_recent: Arc<AtomicBool>,
            dpi: i32,
        ) -> Self {
            Self {
                ram_index,
                db_worker,
                indexing_flag,
                max_results,
                index_recent,
                dpi,
                fonts: OverlayFonts::create(dpi),
                canvas: Canvas::empty(),
                icon_cache: IconCache::new(scale(24, dpi)),
                visible: false,
                drag_pending: false,
                dragging: false,
                drag_moved: false,
                drag_start_cursor: POINT::default(),
                drag_offset_x: 0,
                drag_offset_y: 0,
                query: String::new(),
                caret_char: 0,
                sel_anchor: None,
                text_selecting: false,
                query_scroll_x: 0,
                high_surrogate: None,
                open_windows: Vec::new(),
                results: Vec::new(),
                row_slots: Vec::new(),
                selected_idx: 0,
                hovered_idx: None,
                help_mode: false,
                help_btn_hovered: false,
                help_btn_pressed: false,
                status_notice: None,
                work_area: RECT::default(),
                anchor_x: 0,
                anchor_y: 0,
                cur_w: scale(OVERLAY_WIDTH_DIP, dpi),
                cur_h: scale(SEARCH_BAR_H_DIP + FOOTER_H_DIP, dpi),
            }
        }

        unsafe fn update_dpi(&mut self, new_dpi: i32) {
            let clamped = new_dpi.clamp(96, 384);
            if self.dpi != clamped {
                self.dpi = clamped;
                self.fonts.destroy();
                self.fonts = OverlayFonts::create(clamped);
                self.icon_cache.set_target_px(scale(24, clamped));
            }
        }

        fn help_button_rect(&self) -> RECT {
            let dpi = self.dpi;
            let w = self.cur_w.max(scale(OVERLAY_WIDTH_DIP, dpi));
            let search_h = scale(SEARCH_BAR_H_DIP, dpi);
            let btn_sz = scale(28, dpi);
            let margin_r = scale(14, dpi);
            let right = w - margin_r;
            let top = (search_h - btn_sz) / 2;
            RECT {
                left: right - btn_sz,
                top,
                right,
                bottom: top + btn_sz,
            }
        }

        #[inline]
        fn is_help_active(&self) -> bool {
            self.help_mode || self.query.trim() == "?"
        }

        fn toggle_help_mode(&mut self) {
            if self.is_help_active() {
                self.help_mode = false;
                if self.query.trim() == "?" {
                    self.query.clear();
                    self.caret_char = 0;
                    self.sel_anchor = None;
                    self.query_scroll_x = 0;
                }
            } else {
                self.help_mode = true;
            }
            self.status_notice = None;
            self.selected_idx = 0;
            self.refresh_results();
        }

        fn query_rect(&self) -> RECT {
            let dpi = self.dpi;
            let search_h = scale(SEARCH_BAR_H_DIP, dpi);
            let text_left = scale(50, dpi);
            let help_btn = self.help_button_rect();
            let right_limit = if self.indexing_flag.load(Ordering::Relaxed) {
                help_btn.left - scale(98, dpi)
            } else {
                help_btn.left - scale(10, dpi)
            };
            RECT {
                left: text_left,
                top: 0,
                right: right_limit.max(text_left + 16),
                bottom: search_h,
            }
        }

        fn query_char_len(&self) -> usize {
            self.query.chars().count()
        }

        fn clamp_cursor(&mut self) {
            let len = self.query_char_len();
            if self.caret_char > len {
                self.caret_char = len;
            }
            if let Some(a) = self.sel_anchor {
                if a > len {
                    self.sel_anchor = Some(len);
                }
                if self.sel_anchor == Some(self.caret_char) {
                    self.sel_anchor = None;
                }
            }
        }

        fn selection_range(&self) -> Option<(usize, usize)> {
            let len = self.query_char_len();
            let caret = self.caret_char.min(len);
            let anchor = self.sel_anchor?.min(len);
            if anchor == caret {
                None
            } else if anchor < caret {
                Some((anchor, caret))
            } else {
                Some((caret, anchor))
            }
        }

        fn selected_text(&self) -> Option<String> {
            let (s, e) = self.selection_range()?;
            let b0 = char_to_byte_idx(&self.query, s);
            let b1 = char_to_byte_idx(&self.query, e);
            Some(self.query[b0..b1].to_string())
        }

        fn delete_selection(&mut self) -> bool {
            let Some((s, e)) = self.selection_range() else {
                self.sel_anchor = None;
                return false;
            };
            let b0 = char_to_byte_idx(&self.query, s);
            let b1 = char_to_byte_idx(&self.query, e);
            self.query.drain(b0..b1);
            self.caret_char = s;
            self.sel_anchor = None;
            true
        }

        fn move_caret_to(&mut self, next_pos: usize, extend_sel: bool) -> bool {
            let len = self.query_char_len();
            let target = next_pos.min(len);
            let prev_caret = self.caret_char;
            let prev_anchor = self.sel_anchor;
            if extend_sel {
                if self.sel_anchor.is_none() {
                    self.sel_anchor = Some(self.caret_char.min(len));
                }
                self.caret_char = target;
                if self.sel_anchor == Some(self.caret_char) {
                    self.sel_anchor = None;
                }
            } else {
                self.caret_char = target;
                self.sel_anchor = None;
            }
            self.caret_char != prev_caret || self.sel_anchor != prev_anchor
        }

        fn insert_char_at_caret(&mut self, ch: char) -> bool {
            self.delete_selection();
            if self.query_char_len() >= MAX_QUERY_CHARS {
                return false;
            }
            let b = char_to_byte_idx(&self.query, self.caret_char);
            self.query.insert(b, ch);
            self.caret_char += 1;
            true
        }

        fn insert_str_at_caret(&mut self, text: &str) -> bool {
            let had_sel = self.delete_selection();
            let mut cur_len = self.query_char_len();
            let mut inserted = false;
            for ch in text.chars() {
                if cur_len >= MAX_QUERY_CHARS {
                    break;
                }
                let b = char_to_byte_idx(&self.query, self.caret_char);
                self.query.insert(b, ch);
                self.caret_char += 1;
                cur_len += 1;
                inserted = true;
            }
            had_sel || inserted
        }

        fn backspace(&mut self, by_word: bool) -> bool {
            if self.delete_selection() {
                return true;
            }
            self.clamp_cursor();
            if self.caret_char == 0 {
                return false;
            }
            let start = if by_word {
                prev_word_boundary(&self.query, self.caret_char)
            } else {
                self.caret_char - 1
            };
            let b0 = char_to_byte_idx(&self.query, start);
            let b1 = char_to_byte_idx(&self.query, self.caret_char);
            self.query.drain(b0..b1);
            self.caret_char = start;
            true
        }

        fn delete_forward(&mut self, by_word: bool) -> bool {
            if self.delete_selection() {
                return true;
            }
            self.clamp_cursor();
            let len = self.query_char_len();
            if self.caret_char >= len {
                return false;
            }
            let end = if by_word {
                next_word_boundary(&self.query, self.caret_char)
            } else {
                self.caret_char + 1
            };
            let b0 = char_to_byte_idx(&self.query, self.caret_char);
            let b1 = char_to_byte_idx(&self.query, end);
            self.query.drain(b0..b1);
            true
        }

        fn refresh_results(&mut self) {
            let limit = (self.max_results.load(Ordering::Relaxed) as usize).clamp(5, 10);
            let show_recent = self.index_recent.load(Ordering::Relaxed);
            let now = now_unix_secs();
            let trimmed = self.query.trim();

            if self.is_help_active() {
                self.results = build_help_prefix_results();
            } else if trimmed.is_empty() {
                if let Ok(guard) = self.ram_index.read() {
                    self.results = guard.query_zero_state(limit, show_recent, now);
                } else {
                    self.results.clear();
                }
            } else if let Some(cmd_results) = commands::match_system_commands(trimmed, limit) {
                self.results = cmd_results;
            } else {
                let (calc_exclusive, calc_results) = calc::evaluate_query(trimmed);
                if calc_exclusive {
                    self.results = calc_results;
                } else {
                    let (filter, clean_query) = parse_search_filter(trimmed);
                    match filter {
                        SearchFilter::Windows => {
                            self.results =
                                search_open_windows(&self.open_windows, clean_query, limit, true);
                        }
                        SearchFilter::Apps | SearchFilter::Files | SearchFilter::Dirs => {
                            if let Ok(guard) = self.ram_index.read() {
                                self.results =
                                    guard.search_filtered(clean_query, filter, limit, now);
                            } else {
                                self.results.clear();
                            }
                        }
                        SearchFilter::All => {
                            let mut merged: Vec<SearchResult> = Vec::with_capacity(limit + 4);
                            merged.extend(calc_results);
                            if let Some(url_res) = commands::detect_url_result(trimmed) {
                                merged.push(url_res);
                            }

                            let mut ranked: Vec<SearchResult> = Vec::with_capacity(limit + 4);
                            if let Ok(guard) = self.ram_index.read() {
                                ranked.extend(guard.search_filtered(
                                    clean_query,
                                    SearchFilter::All,
                                    limit,
                                    now,
                                ));
                            }
                            let win_cap = limit.min(4);
                            ranked.extend(search_open_windows(
                                &self.open_windows,
                                clean_query,
                                win_cap,
                                false,
                            ));
                            ranked.sort_by(|a, b| b.score.cmp(&a.score));

                            let remaining = limit.saturating_sub(merged.len());
                            merged.extend(ranked.into_iter().take(remaining));
                            merged.truncate(limit);
                            self.results = merged;
                        }
                    }
                }
            }

            if self.results.is_empty() {
                self.selected_idx = 0;
            } else if self.selected_idx >= self.results.len() {
                self.selected_idx = self.results.len() - 1;
            }
            self.hovered_idx = None;
        }

        /// Computes exact logical-to-physical window dimensions and row hitboxes.
        fn compute_height_and_slots(&mut self) -> (i32, i32) {
            let dpi = self.dpi;
            let w = scale(OVERLAY_WIDTH_DIP, dpi);
            let pad_x = scale(10, dpi);
            let mut y = scale(SEARCH_BAR_H_DIP, dpi) + 1;

            self.row_slots.clear();
            if self.results.is_empty() {
                y += scale(EMPTY_HINT_H_DIP, dpi);
            } else {
                y += scale(LIST_PAD_Y_DIP, dpi);
                let mut prev_section: Option<ResultSection> = None;
                for (idx, item) in self.results.iter().enumerate() {
                    if item.section != ResultSection::None
                        && prev_section != Some(item.section)
                    {
                        y += scale(SECTION_HDR_H_DIP, dpi);
                        prev_section = Some(item.section);
                    }
                    let row_h = scale(ROW_H_DIP, dpi);
                    self.row_slots.push(RowVisualSlot {
                        result_idx: idx,
                        rect: RECT {
                            left: pad_x,
                            top: y,
                            right: w - pad_x,
                            bottom: y + row_h,
                        },
                    });
                    y += row_h;
                }
                y += scale(LIST_PAD_Y_DIP, dpi);
            }

            if self.status_notice.is_some() {
                y += scale(NOTICE_H_DIP, dpi);
            }
            y += 1 + scale(FOOTER_H_DIP, dpi);

            let max_h = ((self.work_area.bottom - self.work_area.top) - scale(48, dpi))
                .max(scale(220, dpi));
            (w, y.min(max_h))
        }
    }

    pub fn run_overlay_thread(
        hwnd_raw: Arc<AtomicIsize>,
        ram_index: Arc<RwLock<RamIndex>>,
        db_worker: Arc<LauncherDbWorker>,
        indexing_flag: Arc<AtomicBool>,
        max_results: Arc<AtomicU8>,
        index_recent: Arc<AtomicBool>,
        ready_tx: crossbeam_channel::Sender<bool>,
    ) {
        let _com = ComStaGuard::init();

        unsafe {
            let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
            register_overlay_class(hinst);

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                OVERLAY_CLASS,
                w!("Easilith Quick Search"),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                OVERLAY_WIDTH_DIP,
                SEARCH_BAR_H_DIP + FOOTER_H_DIP,
                HWND::default(),
                None,
                hinst,
                None,
            );

            let Ok(hwnd) = hwnd else {
                let _ = ready_tx.send(false);
                return;
            };

            let dpi = (GetDpiForWindow(hwnd) as i32).max(96);
            let state = Box::new(RefCell::new(OverlayState::new(
                ram_index,
                db_worker,
                indexing_flag,
                max_results,
                index_recent,
                dpi,
            )));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
            hwnd_raw.store(hwnd.0 as isize, Ordering::Release);
            let _ = ready_tx.send(true);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            hwnd_raw.store(0, Ordering::Release);
        }
    }

    unsafe fn register_overlay_class(hinst: HINSTANCE) {
        static REGISTERED: OnceLock<()> = OnceLock::new();
        REGISTERED.get_or_init(|| {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinst,
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
                lpszClassName: OVERLAY_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        });
    }

    unsafe fn show_overlay(hwnd: HWND, cell: &RefCell<OverlayState>) {
        // Detect active monitor under cursor + Per-Monitor DPI before mutating state.
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let hmon = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };

        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let mon_dpi = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x >= 96
        {
            dpi_x as i32
        } else {
            (GetDpiForWindow(hwnd) as i32).max(96)
        };

        // Collect open top-level windows strictly on demand while overlay is shown (zero background RAM).
        let open_windows = collect_open_windows(hwnd.0 as isize);

        let (x, y, w, h) = {
            let mut state = cell.borrow_mut();
            state.query.clear();
            state.caret_char = 0;
            state.sel_anchor = None;
            state.text_selecting = false;
            state.query_scroll_x = 0;
            state.high_surrogate = None;
            state.status_notice = None;
            state.selected_idx = 0;
            state.hovered_idx = None;
            state.help_mode = false;
            state.help_btn_hovered = false;
            state.help_btn_pressed = false;
            state.open_windows = open_windows;
            state.work_area = work;
            state.update_dpi(mon_dpi);
            state.refresh_results();
            let (w, h) = state.compute_height_and_slots();

            let work_w = (work.right - work.left).max(w);
            let work_h = (work.bottom - work.top).max(h);
            let x = work.left + (work_w - w) / 2;
            // Position in upper third of active monitor (~20% from top, clamped inside work area).
            let desired_y = work.top + (work_h as f32 * 0.20) as i32;
            let max_y = (work.bottom - h - scale(16, state.dpi)).max(work.top);
            let y = desired_y.clamp(work.top + scale(12, state.dpi), max_y);

            state.anchor_x = x;
            state.anchor_y = y;
            state.cur_w = w;
            state.cur_h = h;
            state.drag_pending = false;
            state.dragging = false;
            state.drag_moved = false;
            state.visible = true;
            (x, y, w, h)
        };

        // Render first anti-aliased rounded frame via UpdateLayeredWindow BEFORE revealing
        // so there is zero blank flash, with RefCell borrow dropped across all Win32 calls.
        present_layered(hwnd, cell);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            w,
            h,
            SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
        force_foreground_focus(hwnd);
    }

    unsafe fn force_foreground_focus(hwnd: HWND) {
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };

        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let attached =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;

        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);

        if attached {
            let _ = AttachThreadInput(fg_tid, cur_tid, 0);
        }
    }

    /// Hides the overlay immediately and drops all transient buffers (On-Demand Drop).
    unsafe fn hide_and_drop(hwnd: HWND, cell: &RefCell<OverlayState>) {
        let had_capture = {
            let mut state = cell.borrow_mut();
            if !state.visible {
                return;
            }
            let cap = state.dragging
                || state.drag_pending
                || state.text_selecting
                || state.help_btn_pressed;
            state.visible = false;
            state.drag_pending = false;
            state.dragging = false;
            state.drag_moved = false;
            state.text_selecting = false;
            state.help_btn_pressed = false;
            cap
        };

        // Drop borrow before ReleaseCapture / ShowWindow (dispatch synchronous window messages).
        if had_capture {
            let _ = ReleaseCapture();
        }
        let _ = ShowWindow(hwnd, SW_HIDE);

        {
            let mut state = cell.borrow_mut();
            state.query.clear();
            state.query.shrink_to_fit();
            state.caret_char = 0;
            state.sel_anchor = None;
            state.text_selecting = false;
            state.query_scroll_x = 0;
            state.high_surrogate = None;
            state.open_windows.clear();
            state.open_windows.shrink_to_fit();
            state.results.clear();
            state.results.shrink_to_fit();
            state.row_slots.clear();
            state.row_slots.shrink_to_fit();
            state.hovered_idx = None;
            state.help_mode = false;
            state.help_btn_hovered = false;
            state.help_btn_pressed = false;
            state.selected_idx = 0;
            state.status_notice = None;
            state.icon_cache.clear_and_shrink();
            state.canvas = Canvas::empty();
        }

        crate::ipc::trim_process_working_set();
    }

    unsafe fn resize_to_content(hwnd: HWND, cell: &RefCell<OverlayState>) {
        {
            let mut state = cell.borrow_mut();
            let (w, h) = state.compute_height_and_slots();
            state.cur_w = w;
            state.cur_h = h;
        }
        present_layered(hwnd, cell);
    }

    unsafe fn execute_selected(hwnd: HWND, cell: &RefCell<OverlayState>, mode: LaunchMode) {
        let (item, query_snapshot) = {
            let mut state = cell.borrow_mut();
            let Some(item) = state.results.get(state.selected_idx).cloned() else {
                return;
            };
            let query_snapshot = state.query.clone();
            if item.kind == ItemKind::UwpApp && mode == LaunchMode::OpenContainingFolder {
                state.status_notice = Some("UWP-приложение не имеет папки на диске".to_string());
                drop(state);
                resize_to_content(hwnd, cell);
                return;
            }
            (item, query_snapshot)
        };

        match item.kind {
            ItemKind::HelpPrefix => {
                {
                    let mut state = cell.borrow_mut();
                    state.query = item.path_orig;
                    state.caret_char = state.query.chars().count();
                    state.sel_anchor = None;
                    state.query_scroll_x = 0;
                    state.help_mode = false;
                    state.status_notice = None;
                    state.selected_idx = 0;
                    state.refresh_results();
                }
                resize_to_content(hwnd, cell);
                return;
            }
            ItemKind::Calculator | ItemKind::Color => {
                if item.path_orig.is_empty() {
                    return;
                }
                if copy_text_to_clipboard(hwnd, &item.path_orig) {
                    hide_and_drop(hwnd, cell);
                } else {
                    {
                        let mut state = cell.borrow_mut();
                        state.status_notice =
                            Some("Не удалось скопировать результат в буфер обмена".to_string());
                    }
                    resize_to_content(hwnd, cell);
                }
                return;
            }
            ItemKind::Command => {
                hide_and_drop(hwnd, cell);
                let _ = commands::execute_system_command(&item.path_orig);
                return;
            }
            ItemKind::Url => {
                let launched = shell_execute_path(&item.path_orig, Some("open"), None);
                if launched {
                    hide_and_drop(hwnd, cell);
                } else {
                    {
                        let mut state = cell.borrow_mut();
                        state.status_notice = Some("Не удалось открыть ссылку".to_string());
                    }
                    resize_to_content(hwnd, cell);
                }
                return;
            }
            ItemKind::OpenWindow => {
                let target_alive = item.window_hwnd != 0
                    && IsWindow(HWND(item.window_hwnd as *mut _)).as_bool();
                if !target_alive {
                    let refreshed = collect_open_windows(hwnd.0 as isize);
                    {
                        let mut state = cell.borrow_mut();
                        state.open_windows = refreshed;
                        state.refresh_results();
                        state.status_notice = Some("Окно уже закрыто".to_string());
                    }
                    resize_to_content(hwnd, cell);
                    return;
                }
                hide_and_drop(hwnd, cell);
                let _ = activate_open_window(item.window_hwnd);
                return;
            }
            ItemKind::UwpApp => {
                let launched = launch_uwp_app(&item.path_orig);
                if launched {
                    {
                        let state = cell.borrow();
                        record_successful_launch(&state, &item.path_key, &query_snapshot);
                    }
                    hide_and_drop(hwnd, cell);
                } else {
                    {
                        let mut state = cell.borrow_mut();
                        state.status_notice =
                            Some("Не удалось запустить UWP-приложение".to_string());
                    }
                    resize_to_content(hwnd, cell);
                }
                return;
            }
            ItemKind::File | ItemKind::Folder | ItemKind::DesktopApp => {}
        }

        // Lazy cleanup: verify file/folder still exists on disk before launching.
        if !Path::new(&item.path_orig).exists() {
            {
                let mut state = cell.borrow_mut();
                if let Ok(mut guard) = state.ram_index.write() {
                    guard.remove_path_or_subtree(&item.path_key);
                }
                state.db_worker.try_send(LauncherDbCmd::RemoveSubtree {
                    path_key: item.path_key,
                });
                state.refresh_results();
                state.status_notice = Some("Файл не найден — удалён из индекса".to_string());
            }
            resize_to_content(hwnd, cell);
            return;
        }

        let launched = match mode {
            LaunchMode::OpenContainingFolder => open_and_select_in_explorer(&item.path_orig),
            LaunchMode::RunAsAdmin => shell_execute_path(&item.path_orig, Some("runas"), None),
            LaunchMode::Normal => shell_execute_path(&item.path_orig, Some("open"), None),
        };

        if launched {
            if mode != LaunchMode::OpenContainingFolder {
                let state = cell.borrow();
                record_successful_launch(&state, &item.path_key, &query_snapshot);
            }
            hide_and_drop(hwnd, cell);
        } else {
            {
                let mut state = cell.borrow_mut();
                state.status_notice = Some("Не удалось открыть выбранный элемент".to_string());
            }
            resize_to_content(hwnd, cell);
        }
    }

    fn record_successful_launch(state: &OverlayState, path_key: &str, query: &str) {
        let now = now_unix_secs();
        let (_, clean_q) = parse_search_filter(query);
        let trimmed = clean_q.trim();
        let query_fold = if !trimmed.is_empty() && trimmed.chars().count() <= 32 {
            Some(fold_lower(trimmed))
        } else {
            None
        };

        if let Ok(mut guard) = state.ram_index.write() {
            guard.record_launch_in_ram(path_key, query_fold.as_deref(), now);
        }
        state.db_worker.try_send(LauncherDbCmd::RecordLaunch {
            path_key: path_key.to_string(),
            query_norm: query_fold,
            now_secs: now,
        });
    }

    unsafe fn launch_uwp_app(aumid: &str) -> bool {
        let wide: Vec<u16> = std::ffi::OsStr::new(aumid)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        if let Ok(mgr) = CoCreateInstance::<_, IApplicationActivationManager>(
            &ApplicationActivationManager,
            None,
            CLSCTX_LOCAL_SERVER,
        ) {
            if mgr
                .ActivateApplication(PCWSTR(wide.as_ptr()), PCWSTR::null(), AO_NONE)
                .is_ok()
            {
                return true;
            }
        }

        // Fallback via Shell AppsFolder URI.
        let shell_uri = format!("shell:AppsFolder\\{}", aumid);
        shell_execute_path(&shell_uri, Some("open"), None)
    }

    unsafe fn shell_execute_path(
        file: &str,
        verb: Option<&str>,
        params: Option<&str>,
    ) -> bool {
        let file_w: Vec<u16> = std::ffi::OsStr::new(file)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let verb_w: Option<Vec<u16>> = verb.map(|v| {
            std::ffi::OsStr::new(v)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        });
        let params_w: Option<Vec<u16>> = params.map(|p| {
            std::ffi::OsStr::new(p)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        });

        let mut sei = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            lpVerb: verb_w
                .as_ref()
                .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
            lpFile: PCWSTR(file_w.as_ptr()),
            lpParameters: params_w
                .as_ref()
                .map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut sei).is_ok()
    }

    unsafe fn open_and_select_in_explorer(path: &str) -> bool {
        let wide: Vec<u16> = std::ffi::OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut pidl = std::ptr::null_mut();
        if SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None).is_ok()
            && !pidl.is_null()
        {
            let res = SHOpenFolderAndSelectItems(pidl.cast_const(), None, 0).is_ok();
            ILFree(Some(pidl.cast_const()));
            if res {
                return true;
            }
        }
        // Fallback via explorer.exe /select,"<path>".
        let arg = format!("/select,\"{}\"", path);
        shell_execute_path("explorer.exe", Some("open"), Some(&arg))
    }

    unsafe fn read_clipboard_text(hwnd: HWND) -> Option<String> {
        if OpenClipboard(hwnd).is_err() {
            return None;
        }
        let mut out = None;
        if let Ok(handle) = GetClipboardData(CF_UNICODETEXT) {
            if !handle.0.is_null() {
                let hmem = windows::Win32::Foundation::HGLOBAL(handle.0);
                let ptr = GlobalLock(hmem) as *const u16;
                if !ptr.is_null() {
                    let mut len = 0usize;
                    while len < MAX_QUERY_CHARS * 2 && *ptr.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(ptr, len);
                    let raw = String::from_utf16_lossy(slice);
                    let clean: String = raw
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(MAX_QUERY_CHARS)
                        .collect();
                    if !clean.is_empty() {
                        out = Some(clean);
                    }
                    let _ = GlobalUnlock(hmem);
                }
            }
        }
        let _ = CloseClipboard();
        out
    }

    unsafe fn copy_text_to_clipboard(hwnd: HWND, text: &str) -> bool {
        let wide = to_wide(text);
        let byte_len = wide.len().saturating_mul(size_of::<u16>());
        if byte_len == 0 {
            return false;
        }

        let Ok(hglobal) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
            return false;
        };
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            if !hglobal.0.is_null() {
                let _ = GlobalFree(hglobal.0);
            }
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
        let _ = GlobalUnlock(hglobal);

        if OpenClipboard(hwnd).is_err() {
            if !hglobal.0.is_null() {
                let _ = GlobalFree(hglobal.0);
            }
            return false;
        }

        let mut ok = false;
        if EmptyClipboard().is_ok() {
            if SetClipboardData(CF_UNICODETEXT, HANDLE(hglobal.0)).is_ok() {
                ok = true;
            } else if !hglobal.0.is_null() {
                let _ = GlobalFree(hglobal.0);
            }
        } else if !hglobal.0.is_null() {
            let _ = GlobalFree(hglobal.0);
        }

        let _ = CloseClipboard();
        ok
    }

    unsafe fn key_down(vk: u16) -> bool {
        (GetKeyState(vk as i32) & (0x8000u16 as i16)) != 0
    }

    /// Maps a client-space horizontal coordinate `mx` to the nearest Unicode character boundary
    /// inside `query`, accounting for horizontal scroll offset `scroll_x`.
    unsafe fn hit_test_query_char(
        font: HFONT,
        query: &str,
        query_left: i32,
        scroll_x: i32,
        mx: i32,
    ) -> usize {
        if query.is_empty() {
            return 0;
        }
        let rel_x = mx - query_left + scroll_x;
        if rel_x <= 0 {
            return 0;
        }
        let dc = CreateCompatibleDC(HDC::default());
        if dc.0.is_null() {
            return query.chars().count();
        }
        let mut prev_w = 0i32;
        let mut hit = query.chars().count();
        for (char_idx, (byte_idx, ch)) in query.char_indices().enumerate() {
            let next_byte = byte_idx + ch.len_utf8();
            let cur_w = measure_text_width(dc, font, &query[..next_byte]);
            let mid = prev_w + (cur_w - prev_w) / 2;
            if rel_x < mid {
                hit = char_idx;
                break;
            }
            prev_w = cur_w;
        }
        let _ = DeleteDC(dc);
        hit
    }

    unsafe extern "system" fn overlay_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let cell_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<OverlayState>;
        if cell_ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        if msg == WM_DESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(cell_ptr));
            PostQuitMessage(0);
            return LRESULT(0);
        }
        let cell: &RefCell<OverlayState> = &*cell_ptr;

        match msg {
            WM_APP_OVERLAY_TOGGLE => {
                let is_visible = cell.borrow().visible;
                if is_visible {
                    hide_and_drop(hwnd, cell);
                } else {
                    show_overlay(hwnd, cell);
                }
                LRESULT(0)
            }
            WM_APP_OVERLAY_QUIT => {
                hide_and_drop(hwnd, cell);
                // No RefCell borrow is held here, so synchronous WM_DESTROY safely frees `cell_ptr`.
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let new_dpi = (wparam.0 & 0xFFFF) as i32;
                let suggested = if lparam.0 != 0 {
                    Some(*(lparam.0 as *const RECT))
                } else {
                    None
                };
                let should_resize = {
                    let Ok(mut state) = cell.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    if let Some(sr) = suggested {
                        if !state.dragging {
                            state.anchor_x = sr.left;
                            state.anchor_y = sr.top;
                        }
                    }
                    state.update_dpi(new_dpi);
                    state.visible
                };
                if should_resize {
                    resize_to_content(hwnd, cell);
                }
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                if let Ok(mut state) = cell.try_borrow_mut() {
                    state.drag_pending = false;
                    state.dragging = false;
                    state.text_selecting = false;
                    state.help_btn_pressed = false;
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                    let mut pt = POINT::default();
                    if GetCursorPos(&mut pt).is_ok() && ScreenToClient(hwnd, &mut pt).as_bool() {
                        let (over_help, over_input) =
                            cell.try_borrow().map_or((false, false), |st| {
                                let hb = st.help_button_rect();
                                let in_help = pt.x >= hb.left
                                    && pt.x < hb.right
                                    && pt.y >= hb.top
                                    && pt.y < hb.bottom;
                                let qr = st.query_rect();
                                let in_input = pt.x >= qr.left
                                    && pt.x < qr.right
                                    && pt.y >= qr.top
                                    && pt.y < qr.bottom;
                                (in_help, in_input)
                            });
                        let cur_id = if over_help {
                            IDC_HAND
                        } else if over_input {
                            IDC_IBEAM
                        } else {
                            IDC_ARROW
                        };
                        if let Ok(hcur) = LoadCursorW(HINSTANCE::default(), cur_id) {
                            SetCursor(hcur);
                            return LRESULT(1);
                        }
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_KEYDOWN => {
                let vk = (wparam.0 & 0xFFFF) as u16;
                let ctrl = key_down(VK_CONTROL.0);
                let shift = key_down(VK_SHIFT.0);
                let alt = key_down(VK_MENU.0);
                let ctrl_only = ctrl && !alt;

                if vk == VK_ESCAPE.0 {
                    hide_and_drop(hwnd, cell);
                    return LRESULT(0);
                }
                if vk == VK_RETURN.0 {
                    let mode = if ctrl && shift {
                        LaunchMode::RunAsAdmin
                    } else if ctrl {
                        LaunchMode::OpenContainingFolder
                    } else {
                        LaunchMode::Normal
                    };
                    execute_selected(hwnd, cell, mode);
                    return LRESULT(0);
                }
                if vk == VK_DOWN.0 || (vk == VK_TAB.0 && !shift) {
                    let changed = {
                        let mut state = cell.borrow_mut();
                        if !state.results.is_empty() {
                            state.selected_idx = (state.selected_idx + 1) % state.results.len();
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        present_layered(hwnd, cell);
                    }
                    return LRESULT(0);
                }
                if vk == VK_UP.0 || (vk == VK_TAB.0 && shift) {
                    let changed = {
                        let mut state = cell.borrow_mut();
                        if !state.results.is_empty() {
                            state.selected_idx = if state.selected_idx == 0 {
                                state.results.len() - 1
                            } else {
                                state.selected_idx - 1
                            };
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        present_layered(hwnd, cell);
                    }
                    return LRESULT(0);
                }
                if vk == VK_LEFT.0 {
                    let changed = {
                        let mut state = cell.borrow_mut();
                        state.clamp_cursor();
                        let target = if !shift && !ctrl {
                            if let Some((s, _)) = state.selection_range() {
                                s
                            } else {
                                state.caret_char.saturating_sub(1)
                            }
                        } else if ctrl {
                            prev_word_boundary(&state.query, state.caret_char)
                        } else {
                            state.caret_char.saturating_sub(1)
                        };
                        state.move_caret_to(target, shift)
                    };
                    if changed {
                        present_layered(hwnd, cell);
                    }
                    return LRESULT(0);
                }
                if vk == VK_RIGHT.0 {
                    let changed = {
                        let mut state = cell.borrow_mut();
                        state.clamp_cursor();
                        let len = state.query_char_len();
                        let target = if !shift && !ctrl {
                            if let Some((_, e)) = state.selection_range() {
                                e
                            } else {
                                (state.caret_char + 1).min(len)
                            }
                        } else if ctrl {
                            next_word_boundary(&state.query, state.caret_char)
                        } else {
                            (state.caret_char + 1).min(len)
                        };
                        state.move_caret_to(target, shift)
                    };
                    if changed {
                        present_layered(hwnd, cell);
                    }
                    return LRESULT(0);
                }
                if vk == VK_HOME.0 {
                    let changed = {
                        let mut state = cell.borrow_mut();
                        state.clamp_cursor();
                        state.move_caret_to(0, shift)
                    };
                    if changed {
                        present_layered(hwnd, cell);
                    }
                    return LRESULT(0);
                }
                if vk == VK_END.0 {
                    let changed = {
                        let mut state = cell.borrow_mut();
                        state.clamp_cursor();
                        let len = state.query_char_len();
                        state.move_caret_to(len, shift)
                    };
                    if changed {
                        present_layered(hwnd, cell);
                    }
                    return LRESULT(0);
                }
                if vk == VK_BACK.0 {
                    let changed = {
                        let mut state = cell.borrow_mut();
                        state.status_notice = None;
                        let was_help = state.help_mode;
                        state.help_mode = false;
                        if state.backspace(ctrl) || was_help {
                            state.selected_idx = 0;
                            state.refresh_results();
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        resize_to_content(hwnd, cell);
                    }
                    return LRESULT(0);
                }
                if vk == VK_DELETE.0 {
                    let changed = {
                        let mut state = cell.borrow_mut();
                        state.status_notice = None;
                        let was_help = state.help_mode;
                        state.help_mode = false;
                        if state.delete_forward(ctrl) || was_help {
                            state.selected_idx = 0;
                            state.refresh_results();
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        resize_to_content(hwnd, cell);
                    }
                    return LRESULT(0);
                }
                if ctrl_only && vk == VK_A.0 {
                    let changed = {
                        let mut state = cell.borrow_mut();
                        let len = state.query_char_len();
                        if len > 0 {
                            state.sel_anchor = Some(0);
                            state.caret_char = len;
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        present_layered(hwnd, cell);
                    }
                    return LRESULT(0);
                }
                if ctrl_only && vk == VK_X.0 {
                    let selected = cell.borrow().selected_text();
                    if let Some(sel) = selected {
                        let _ = copy_text_to_clipboard(hwnd, &sel);
                        {
                            let mut state = cell.borrow_mut();
                            state.status_notice = None;
                            state.help_mode = false;
                            state.delete_selection();
                            state.selected_idx = 0;
                            state.refresh_results();
                        }
                        resize_to_content(hwnd, cell);
                    }
                    return LRESULT(0);
                }
                if ctrl_only && vk == VK_C.0 {
                    let (selected_q, calc_payload) = {
                        let state = cell.borrow();
                        let sel = state.selected_text();
                        let calc_val = state
                            .results
                            .get(state.selected_idx)
                            .filter(|r| {
                                matches!(r.kind, ItemKind::Calculator | ItemKind::Color)
                                    && !r.path_orig.is_empty()
                            })
                            .map(|r| r.path_orig.clone());
                        (sel, calc_val)
                    };
                    if let Some(sel) = selected_q {
                        let _ = copy_text_to_clipboard(hwnd, &sel);
                    } else if let Some(val) = calc_payload {
                        let ok = copy_text_to_clipboard(hwnd, &val);
                        {
                            let mut state = cell.borrow_mut();
                            state.status_notice = Some(if ok {
                                format!("Скопировано: {}", val)
                            } else {
                                "Не удалось скопировать в буфер обмена".to_string()
                            });
                        }
                        resize_to_content(hwnd, cell);
                    }
                    return LRESULT(0);
                }
                if ctrl_only && vk == VK_V.0 {
                    if let Some(pasted) = read_clipboard_text(hwnd) {
                        let changed = {
                            let mut state = cell.borrow_mut();
                            state.status_notice = None;
                            state.help_mode = false;
                            if state.insert_str_at_caret(&pasted) {
                                state.selected_idx = 0;
                                state.refresh_results();
                                true
                            } else {
                                false
                            }
                        };
                        if changed {
                            resize_to_content(hwnd, cell);
                        }
                    }
                    return LRESULT(0);
                }
                LRESULT(0)
            }
            WM_CHAR => {
                let unit = (wparam.0 & 0xFFFF) as u16;
                if unit < 0x20 || unit == 0x7F {
                    return LRESULT(0);
                }
                let updated = {
                    let mut state = cell.borrow_mut();
                    let decoded_char = if (0xD800..=0xDBFF).contains(&unit) {
                        state.high_surrogate = Some(unit);
                        None
                    } else if (0xDC00..=0xDFFF).contains(&unit) {
                        let hi = state.high_surrogate.take();
                        hi.and_then(|h| {
                            let cp = 0x10000
                                + (((h as u32 - 0xD800) << 10) | (unit as u32 - 0xDC00));
                            char::from_u32(cp)
                        })
                    } else {
                        state.high_surrogate = None;
                        char::from_u32(unit as u32)
                    };

                    if let Some(ch) = decoded_char {
                        state.status_notice = None;
                        state.help_mode = false;
                        if state.insert_char_at_caret(ch) {
                            state.selected_idx = 0;
                            state.refresh_results();
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if updated {
                    resize_to_content(hwnd, cell);
                }
                LRESULT(0)
            }
            WM_LBUTTONDBLCLK => {
                let mx = (lparam.0 & 0xFFFF) as i16 as i32;
                let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let (on_help, query_hit) = {
                    let state = cell.borrow();
                    let hb = state.help_button_rect();
                    if mx >= hb.left && mx < hb.right && my >= hb.top && my < hb.bottom {
                        (true, None)
                    } else {
                        let qr = state.query_rect();
                        let qh = if !state.query.is_empty()
                            && mx >= qr.left
                            && mx < qr.right
                            && my >= qr.top
                            && my < qr.bottom
                        {
                            Some((
                                state.fonts.search,
                                state.query.clone(),
                                qr.left,
                                state.query_scroll_x,
                            ))
                        } else {
                            None
                        };
                        (false, qh)
                    }
                };
                if on_help {
                    {
                        let mut state = cell.borrow_mut();
                        state.help_btn_pressed = true;
                        state.help_btn_hovered = true;
                        state.text_selecting = false;
                        state.drag_pending = false;
                        state.dragging = false;
                    }
                    SetCapture(hwnd);
                    let _ = SetFocus(hwnd);
                } else if let Some((font, q, q_left, scroll_x)) = query_hit {
                    let idx = hit_test_query_char(font, &q, q_left, scroll_x, mx);
                    let (start, end) = word_bounds_at(&q, idx);
                    {
                        let mut state = cell.borrow_mut();
                        state.sel_anchor = if start != end { Some(start) } else { None };
                        state.caret_char = end;
                        state.text_selecting = false;
                        state.drag_pending = false;
                        state.dragging = false;
                    }
                    present_layered(hwnd, cell);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let mx = (lparam.0 & 0xFFFF) as i16 as i32;
                let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let shift = key_down(VK_SHIFT.0);
                let mut cursor = POINT::default();
                let _ = GetCursorPos(&mut cursor);

                let (on_help, query_hit) = {
                    let state = cell.borrow();
                    let hb = state.help_button_rect();
                    if mx >= hb.left && mx < hb.right && my >= hb.top && my < hb.bottom {
                        (true, None)
                    } else {
                        let qr = state.query_rect();
                        let qh = if !state.query.is_empty()
                            && mx >= qr.left
                            && mx < qr.right
                            && my >= qr.top
                            && my < qr.bottom
                        {
                            Some((
                                state.fonts.search,
                                state.query.clone(),
                                qr.left,
                                state.query_scroll_x,
                            ))
                        } else {
                            None
                        };
                        (false, qh)
                    }
                };

                let needs_repaint = if on_help {
                    let mut state = cell.borrow_mut();
                    state.help_btn_pressed = true;
                    state.help_btn_hovered = true;
                    state.drag_pending = false;
                    state.dragging = false;
                    state.drag_moved = false;
                    state.text_selecting = false;
                    state.hovered_idx.take().is_some()
                } else if let Some((font, q, q_left, scroll_x)) = query_hit {
                    let char_idx = hit_test_query_char(font, &q, q_left, scroll_x, mx);
                    let mut state = cell.borrow_mut();
                    state.help_btn_pressed = false;
                    state.drag_pending = false;
                    state.dragging = false;
                    state.drag_moved = false;
                    state.text_selecting = true;
                    let moved = state.move_caret_to(char_idx, shift);
                    let hov = state.hovered_idx.take().is_some();
                    moved || hov
                } else {
                    let mut state = cell.borrow_mut();
                    state.help_btn_pressed = false;
                    state.text_selecting = false;
                    let on_row = state.row_slots.iter().any(|slot| {
                        mx >= slot.rect.left
                            && mx < slot.rect.right
                            && my >= slot.rect.top
                            && my < slot.rect.bottom
                    });
                    state.drag_start_cursor = cursor;
                    state.drag_offset_x = cursor.x - state.anchor_x;
                    state.drag_offset_y = cursor.y - state.anchor_y;
                    state.drag_moved = false;
                    if on_row {
                        state.drag_pending = true;
                        state.dragging = false;
                        false
                    } else {
                        state.drag_pending = false;
                        state.dragging = true;
                        state.hovered_idx.take().is_some()
                    }
                };
                // Drop RefCell borrow before SetCapture / SetFocus / UpdateLayeredWindow.
                SetCapture(hwnd);
                let _ = SetFocus(hwnd);
                if needs_repaint {
                    present_layered(hwnd, cell);
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let mx = (lparam.0 & 0xFFFF) as i16 as i32;
                let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

                let (help_pressed, help_hover_changed) = {
                    let mut state = cell.borrow_mut();
                    if state.help_btn_pressed {
                        let hb = state.help_button_rect();
                        let over = mx >= hb.left
                            && mx < hb.right
                            && my >= hb.top
                            && my < hb.bottom;
                        let chg = over != state.help_btn_hovered;
                        state.help_btn_hovered = over;
                        (true, chg)
                    } else {
                        (false, false)
                    }
                };
                if help_pressed {
                    if help_hover_changed {
                        present_layered(hwnd, cell);
                    }
                    return LRESULT(0);
                }

                let sel_drag = {
                    let state = cell.borrow();
                    if state.text_selecting {
                        let qr = state.query_rect();
                        Some((state.fonts.search, state.query.clone(), qr.left, state.query_scroll_x))
                    } else {
                        None
                    }
                };
                if let Some((font, q, q_left, scroll_x)) = sel_drag {
                    let char_idx = hit_test_query_char(font, &q, q_left, scroll_x, mx);
                    let changed = {
                        let mut state = cell.borrow_mut();
                        state.move_caret_to(char_idx, true)
                    };
                    if changed {
                        present_layered(hwnd, cell);
                    }
                    return LRESULT(0);
                }

                let mut cursor = POINT::default();
                let _ = GetCursorPos(&mut cursor);
                let (is_dragging, is_pending, hover_cleared, drag_pos) = {
                    let mut state = cell.borrow_mut();
                    let mut cleared = false;
                    if state.drag_pending {
                        let threshold = scale(4, state.dpi);
                        let dx = (cursor.x - state.drag_start_cursor.x).abs();
                        let dy = (cursor.y - state.drag_start_cursor.y).abs();
                        if dx + dy > threshold {
                            state.drag_pending = false;
                            state.dragging = true;
                            state.drag_moved = true;
                            cleared = state.hovered_idx.take().is_some();
                        }
                    }
                    if state.dragging {
                        let nx = cursor.x - state.drag_offset_x;
                        let ny = cursor.y - state.drag_offset_y;
                        if nx != state.anchor_x || ny != state.anchor_y {
                            state.anchor_x = nx;
                            state.anchor_y = ny;
                            state.drag_moved = true;
                        }
                        (true, false, cleared, (nx, ny))
                    } else {
                        (false, state.drag_pending, false, (0, 0))
                    }
                };
                if is_dragging {
                    if hover_cleared {
                        present_layered(hwnd, cell);
                    } else {
                        let _ = SetWindowPos(
                            hwnd,
                            HWND::default(),
                            drag_pos.0,
                            drag_pos.1,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    return LRESULT(0);
                }
                if is_pending {
                    return LRESULT(0);
                }

                let changed = {
                    let mut state = cell.borrow_mut();
                    let hb = state.help_button_rect();
                    let over_help =
                        mx >= hb.left && mx < hb.right && my >= hb.top && my < hb.bottom;
                    let hit = if over_help {
                        None
                    } else {
                        state
                            .row_slots
                            .iter()
                            .find(|slot| {
                                mx >= slot.rect.left
                                    && mx < slot.rect.right
                                    && my >= slot.rect.top
                                    && my < slot.rect.bottom
                            })
                            .map(|slot| slot.result_idx)
                    };
                    if hit != state.hovered_idx || over_help != state.help_btn_hovered {
                        state.hovered_idx = hit;
                        state.help_btn_hovered = over_help;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    present_layered(hwnd, cell);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let mx = (lparam.0 & 0xFFFF) as i16 as i32;
                let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let (toggled_help, clicked_row) = {
                    let mut state = cell.borrow_mut();
                    let was_help_pressed = state.help_btn_pressed;
                    let was_selecting = state.text_selecting;
                    let moved = state.drag_moved;
                    state.help_btn_pressed = false;
                    state.text_selecting = false;
                    state.drag_pending = false;
                    state.dragging = false;
                    state.drag_moved = false;
                    if was_help_pressed {
                        let hb = state.help_button_rect();
                        let inside =
                            mx >= hb.left && mx < hb.right && my >= hb.top && my < hb.bottom;
                        state.help_btn_hovered = inside;
                        if inside {
                            state.toggle_help_mode();
                        }
                        (inside, false)
                    } else if was_selecting || moved {
                        (false, false)
                    } else if let Some(slot) = state.row_slots.iter().find(|slot| {
                        mx >= slot.rect.left
                            && mx < slot.rect.right
                            && my >= slot.rect.top
                            && my < slot.rect.bottom
                    }) {
                        state.selected_idx = slot.result_idx;
                        (false, true)
                    } else {
                        (false, false)
                    }
                };
                let _ = ReleaseCapture();
                if toggled_help {
                    resize_to_content(hwnd, cell);
                } else if clicked_row {
                    let ctrl = key_down(VK_CONTROL.0);
                    let shift = key_down(VK_SHIFT.0);
                    let mode = if ctrl && shift {
                        LaunchMode::RunAsAdmin
                    } else if ctrl {
                        LaunchMode::OpenContainingFolder
                    } else {
                        LaunchMode::Normal
                    };
                    execute_selected(hwnd, cell, mode);
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let changed = {
                    let mut state = cell.borrow_mut();
                    if !state.results.is_empty() {
                        let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                        if delta < 0 {
                            state.selected_idx = (state.selected_idx + 1) % state.results.len();
                        } else if delta > 0 {
                            state.selected_idx = if state.selected_idx == 0 {
                                state.results.len() - 1
                            } else {
                                state.selected_idx - 1
                            };
                        }
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    present_layered(hwnd, cell);
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                // Surface is owned by UpdateLayeredWindow; validate region without GDI BitBlt.
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &mut ps);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    /// Renders the overlay into a 32-bit top-down DIB with an anti-aliased 18 DIP rounded contour
    /// and commits position, size, and premultiplied alpha pixels atomically via `UpdateLayeredWindow`.
    unsafe fn present_layered(hwnd: HWND, cell: &RefCell<OverlayState>) {
        let mem_dc = CreateCompatibleDC(HDC::default());
        if mem_dc.0.is_null() {
            return;
        }

        let Some((anchor_x, anchor_y, w, h, mem_bmp, old_bmp)) = ({
            let Ok(mut state) = cell.try_borrow_mut() else {
                let _ = DeleteDC(mem_dc);
                return;
            };
            render_to_layered_dib(mem_dc, &mut state)
        }) else {
            let _ = DeleteDC(mem_dc);
            return;
        };

        let pt_dst = POINT {
            x: anchor_x,
            y: anchor_y,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let wnd_size = SIZE { cx: w, cy: h };
        let blend = BLENDFUNCTION {
            BlendOp: 0, // AC_SRC_OVER
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: 1, // AC_SRC_ALPHA
        };

        let _ = UpdateLayeredWindow(
            hwnd,
            HDC::default(),
            Some(&pt_dst as *const _),
            Some(&wnd_size as *const _),
            mem_dc,
            Some(&pt_src as *const _),
            COLORREF(0),
            Some(&blend as *const _),
            ULW_ALPHA,
        );

        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(mem_bmp);
        let _ = DeleteDC(mem_dc);
    }

    unsafe fn render_to_layered_dib(
        mem_dc: HDC,
        state: &mut OverlayState,
    ) -> Option<(
        i32,
        i32,
        i32,
        i32,
        windows::Win32::Graphics::Gdi::HBITMAP,
        windows::Win32::Graphics::Gdi::HGDIOBJ,
    )> {
        let w = state.cur_w.max(1);
        let h = state.cur_h.max(1);
        let dpi = state.dpi;

        state.canvas.reset(w, h, COL_MENU_BG);

        let search_h = scale(SEARCH_BAR_H_DIP, dpi);
        let footer_h = scale(FOOTER_H_DIP, dpi);
        let footer_top = h - footer_h;

        // Subtle footer surface strip (clipped to the outer 18 DIP rounded corners in the alpha pass)
        state.canvas.fill_rect(
            RECT {
                left: 0,
                top: footer_top,
                right: w,
                bottom: h,
            },
            COL_BG,
        );

        // Search icon in top-left
        let icon_cx = scale(28, dpi) as f32;
        let icon_cy = (search_h as f32) * 0.5;
        draw_icon_search(
            &mut state.canvas,
            icon_cx,
            icon_cy,
            scalef(1.05, dpi),
            COL_ACCENT,
        );

        // Help '?' button in top-right (mirrors left search-icon margin)
        let help_btn = state.help_button_rect();
        let help_active = state.is_help_active();
        if help_active {
            state.canvas.draw_rounded_box(
                help_btn,
                scalef(7.0, dpi),
                COL_ROW_HOVER,
                Some((COL_ACCENT, scalef(1.15, dpi).max(1.0))),
            );
        } else if state.help_btn_hovered {
            state
                .canvas
                .draw_rounded_box(help_btn, scalef(7.0, dpi), COL_CARD_ROW_HOVER, None);
        }

        // Hairline dividers
        state.canvas.draw_hline(0, w, search_h, COL_DIVIDER);
        state.canvas.draw_hline(0, w, footer_top - 1, COL_DIVIDER);

        // Draw result rows (shapes + lazily extracted icons)
        let icon_px = scale(24, dpi);
        let icon_pad_l = scale(14, dpi);
        let row_radius = scalef(10.0, dpi);
        let accent_bar_w = scale(3, dpi).max(2);

        for slot in &state.row_slots {
            let idx = slot.result_idx;
            let is_selected = idx == state.selected_idx;
            let is_hovered = state.hovered_idx == Some(idx);

            if is_selected {
                state
                    .canvas
                    .draw_rounded_box(slot.rect, row_radius, COL_ROW_HOVER, None);
                let pill_pad_y = scale(10, dpi);
                state.canvas.draw_rounded_box(
                    RECT {
                        left: slot.rect.left + scale(2, dpi),
                        top: slot.rect.top + pill_pad_y,
                        right: slot.rect.left + scale(2, dpi) + accent_bar_w,
                        bottom: slot.rect.bottom - pill_pad_y,
                    },
                    scalef(1.5, dpi),
                    COL_ACCENT,
                    None,
                );
            } else if is_hovered {
                state
                    .canvas
                    .draw_rounded_box(slot.rect, row_radius, COL_CARD_ROW_HOVER, None);
            }

            if let Some(item) = state.results.get(idx) {
                let ix = slot.rect.left + icon_pad_l;
                let iy = slot.rect.top + (slot.rect.bottom - slot.rect.top - icon_px) / 2;
                let cx = (ix + icon_px / 2) as f32;
                let cy = (iy + icon_px / 2) as f32;
                match item.kind {
                    ItemKind::Color => {
                        let c = item.color_swatch.unwrap_or(0x808080);
                        let swatch_col = COLORREF(rgb(
                            ((c >> 16) & 0xFF) as u8,
                            ((c >> 8) & 0xFF) as u8,
                            (c & 0xFF) as u8,
                        ));
                        state.canvas.draw_rounded_box(
                            RECT {
                                left: ix + scale(2, dpi),
                                top: iy + scale(2, dpi),
                                right: ix + icon_px - scale(2, dpi),
                                bottom: iy + icon_px - scale(2, dpi),
                            },
                            scalef(5.0, dpi),
                            swatch_col,
                            Some((COL_MENU_BORDER, scalef(1.1, dpi).max(1.0))),
                        );
                    }
                    ItemKind::Calculator => {
                        draw_icon_calc(&mut state.canvas, ix, iy, icon_px, dpi);
                    }
                    ItemKind::Command => {
                        draw_icon_command(&mut state.canvas, ix, iy, icon_px, dpi);
                    }
                    ItemKind::Url => {
                        draw_icon_globe(&mut state.canvas, cx, cy, scalef(1.05, dpi), COL_ACCENT);
                    }
                    ItemKind::HelpPrefix => match item.path_orig.as_str() {
                        "= " => draw_icon_calc(&mut state.canvas, ix, iy, icon_px, dpi),
                        "> " => draw_icon_command(&mut state.canvas, ix, iy, icon_px, dpi),
                        "app:" => draw_icon_apps(&mut state.canvas, ix, iy, icon_px, dpi),
                        "file:" => draw_icon_file(&mut state.canvas, ix, iy, icon_px, dpi),
                        "dir:" => draw_icon_folder(
                            &mut state.canvas,
                            cx,
                            cy,
                            scalef(1.15, dpi),
                            COL_ACCENT,
                        ),
                        "win:" => draw_icon_windows(
                            &mut state.canvas,
                            cx,
                            cy,
                            scalef(1.15, dpi),
                            COL_ACCENT,
                        ),
                        _ => draw_icon_search(
                            &mut state.canvas,
                            cx,
                            cy,
                            scalef(1.0, dpi),
                            COL_ACCENT,
                        ),
                    },
                    _ => {
                        if let Some(icon) =
                            state.icon_cache.get_or_load(&item.path_orig, item.kind)
                        {
                            state
                                .canvas
                                .draw_rgba(ix, iy, icon.width, icon.height, &icon.rgba);
                        } else {
                            // Fallback vector glyph when Shell icon is unavailable.
                            match item.kind {
                                ItemKind::Folder => {
                                    draw_icon_folder(
                                        &mut state.canvas,
                                        cx,
                                        cy,
                                        scalef(1.15, dpi),
                                        COL_ACCENT,
                                    );
                                }
                                ItemKind::OpenWindow => {
                                    draw_icon_windows(
                                        &mut state.canvas,
                                        cx,
                                        cy,
                                        scalef(1.15, dpi),
                                        COL_ACCENT,
                                    );
                                }
                                _ => {
                                    state.canvas.draw_rounded_box(
                                        RECT {
                                            left: ix + scale(2, dpi),
                                            top: iy + scale(2, dpi),
                                            right: ix + icon_px - scale(2, dpi),
                                            bottom: iy + icon_px - scale(2, dpi),
                                        },
                                        scalef(4.0, dpi),
                                        COL_MENU_BORDER,
                                        None,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        // Create a 32-bit top-down DIB section for GDI ClearType text + per-pixel alpha rounding
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(mem_bmp) = CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            HANDLE::default(),
            0,
        ) else {
            return None;
        };
        if mem_bmp.0.is_null() || bits_ptr.is_null() {
            if !mem_bmp.0.is_null() {
                let _ = DeleteObject(mem_bmp);
            }
            return None;
        }
        let old_bmp = SelectObject(mem_dc, mem_bmp);
        let _ = SetBkMode(mem_dc, TRANSPARENT);

        let pixel_count = (w as usize) * (h as usize);
        std::ptr::copy_nonoverlapping(
            state.canvas.pixels.as_ptr(),
            bits_ptr.cast::<u32>(),
            pixel_count.min(state.canvas.pixels.len()),
        );

        // 1. Search query text, selection highlight & static caret (zero timer -> 0.0% idle CPU)
        state.clamp_cursor();
        let query_rect = state.query_rect();
        let text_left = query_rect.left;

        if state.query.is_empty() {
            state.query_scroll_x = 0;
            draw_text_line(
                mem_dc,
                state.fonts.search,
                COL_TEXT_DIM,
                query_rect,
                "Поиск приложений и файлов...",
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            // Caret at start of placeholder
            let caret_y0 = scale(14, dpi);
            let caret_y1 = search_h - scale(14, dpi);
            draw_caret_rect(mem_dc, text_left, caret_y0, scale(2, dpi).max(2), caret_y1 - caret_y0);
        } else {
            let total_w = measure_text_width(mem_dc, state.fonts.search, &state.query);
            let caret_byte = char_to_byte_idx(&state.query, state.caret_char);
            let caret_w = measure_text_width(mem_dc, state.fonts.search, &state.query[..caret_byte]);
            let avail_w = (query_rect.right - query_rect.left).max(16);
            let caret_margin = scale(4, dpi).max(4);
            let max_vis = (avail_w - caret_margin).max(8);

            if total_w <= max_vis {
                state.query_scroll_x = 0;
            } else {
                if caret_w - state.query_scroll_x > max_vis {
                    state.query_scroll_x = caret_w - max_vis;
                } else if caret_w - state.query_scroll_x < 0 {
                    state.query_scroll_x = caret_w;
                }
                let max_scroll = (total_w - max_vis).max(0);
                state.query_scroll_x = state.query_scroll_x.clamp(0, max_scroll);
            }
            let scroll_x = state.query_scroll_x;

            let saved_dc = SaveDC(mem_dc);
            let _ = IntersectClipRect(
                mem_dc,
                query_rect.left,
                query_rect.top,
                query_rect.right,
                query_rect.bottom,
            );

            if let Some((sel_s, sel_e)) = state.selection_range() {
                let b0 = char_to_byte_idx(&state.query, sel_s);
                let b1 = char_to_byte_idx(&state.query, sel_e);
                let w0 = measure_text_width(mem_dc, state.fonts.search, &state.query[..b0]);
                let w1 = measure_text_width(mem_dc, state.fonts.search, &state.query[..b1]);
                let sx0 = (query_rect.left - scroll_x + w0).max(query_rect.left);
                let sx1 = (query_rect.left - scroll_x + w1).min(query_rect.right);
                if sx1 > sx0 {
                    draw_selection_bg(
                        mem_dc,
                        sx0,
                        scale(12, dpi),
                        sx1 - sx0,
                        search_h - scale(24, dpi),
                    );
                }
            }

            let draw_rect = RECT {
                left: query_rect.left - scroll_x,
                top: query_rect.top,
                right: query_rect.left - scroll_x + total_w + scale(12, dpi),
                bottom: query_rect.bottom,
            };
            draw_text_line(
                mem_dc,
                state.fonts.search,
                COL_TEXT_PRIMARY,
                draw_rect,
                &state.query,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );

            if state.selection_range().is_none() {
                let caret_x = (query_rect.left - scroll_x + caret_w)
                    .clamp(query_rect.left, query_rect.right - scale(2, dpi).max(2));
                let caret_y0 = scale(14, dpi);
                let caret_y1 = search_h - scale(14, dpi);
                draw_caret_rect(
                    mem_dc,
                    caret_x,
                    caret_y0,
                    scale(2, dpi).max(2),
                    caret_y1 - caret_y0,
                );
            }

            if saved_dc != 0 {
                let _ = RestoreDC(mem_dc, saved_dc);
            }
        }

        if state.indexing_flag.load(Ordering::Relaxed) {
            draw_text_line(
                mem_dc,
                state.fonts.footer,
                COL_TEXT_MUTED,
                RECT {
                    left: help_btn.left - scale(96, dpi),
                    top: 0,
                    right: help_btn.left - scale(8, dpi),
                    bottom: search_h,
                },
                "Индексация...",
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        // '?' glyph inside the help button
        draw_text_line(
            mem_dc,
            state.fonts.item_name_bold,
            if help_active {
                COL_ACCENT
            } else if state.help_btn_hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            help_btn,
            "?",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        // 2. Results list or empty hint
        if state.results.is_empty() {
            let trimmed_q = state.query.trim();
            let empty_msg = if trimmed_q.is_empty() {
                if state.indexing_flag.load(Ordering::Relaxed) {
                    "Индексация приложений и файлов..."
                } else {
                    "Начните вводить название или нажмите ? для списка префиксов"
                }
            } else if trimmed_q.starts_with('>') {
                "Команда не найдена (lock, sleep, settings, shot, restart explorer, empty bin)"
            } else if trimmed_q == "=" {
                "Введите выражение, например: = 2 + 2 * 10"
            } else if trimmed_q.starts_with('=') {
                "Не удалось вычислить выражение"
            } else if parse_search_filter(trimmed_q).0 == SearchFilter::Windows {
                "Открытые окна не найдены"
            } else {
                "Ничего не найдено"
            };
            draw_text_line(
                mem_dc,
                state.fonts.item_name,
                COL_TEXT_MUTED,
                RECT {
                    left: scale(20, dpi),
                    top: search_h + 1,
                    right: w - scale(20, dpi),
                    bottom: search_h + 1 + scale(EMPTY_HINT_H_DIP, dpi),
                },
                empty_msg,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        } else {
            let mut prev_section: Option<ResultSection> = None;
            for slot in &state.row_slots {
                let Some(item) = state.results.get(slot.result_idx) else {
                    continue;
                };
                if item.section != ResultSection::None && prev_section != Some(item.section) {
                    let hdr_label = match item.section {
                        ResultSection::FrequentApps => "ЧАСТЫЕ ПРИЛОЖЕНИЯ",
                        ResultSection::RecentFiles => "НЕДАВНИЕ ФАЙЛЫ",
                        ResultSection::HelpPrefixes => "РЕЖИМЫ И ПРЕФИКСЫ",
                        ResultSection::None => "",
                    };
                    let hdr_h = scale(SECTION_HDR_H_DIP, dpi);
                    draw_text_line(
                        mem_dc,
                        state.fonts.section,
                        COL_TEXT_MUTED,
                        RECT {
                            left: scale(18, dpi),
                            top: slot.rect.top - hdr_h,
                            right: w - scale(18, dpi),
                            bottom: slot.rect.top,
                        },
                        hdr_label,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    prev_section = Some(item.section);
                }

                let is_selected = slot.result_idx == state.selected_idx;
                let text_x = slot.rect.left + icon_pad_l + icon_px + scale(12, dpi);
                let badge_w = if is_selected { scale(96, dpi) } else { scale(12, dpi) };
                let text_right = slot.rect.right - badge_w;
                let mid_y = slot.rect.top + scale(24, dpi);

                let name_rect = RECT {
                    left: text_x,
                    top: slot.rect.top + scale(4, dpi),
                    right: text_right,
                    bottom: mid_y,
                };
                draw_highlighted_name(
                    mem_dc,
                    state.fonts.item_name,
                    state.fonts.item_name_bold,
                    name_rect,
                    &item.name_orig,
                    &item.match_positions,
                    if is_selected {
                        COL_TEXT_PRIMARY
                    } else {
                        COL_TEXT_SECONDARY
                    },
                    COL_ACCENT,
                );

                draw_text_line(
                    mem_dc,
                    state.fonts.item_sub,
                    COL_TEXT_MUTED,
                    RECT {
                        left: text_x,
                        top: mid_y - scale(1, dpi),
                        right: text_right,
                        bottom: slot.rect.bottom - scale(4, dpi),
                    },
                    &item.subtitle,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_PATH_ELLIPSIS,
                );

                if is_selected {
                    let kind_label =
                        if item.kind == ItemKind::HelpPrefix && !item.path_key.is_empty() {
                            item.path_key.as_str()
                        } else {
                            item.kind.display_label()
                        };
                    draw_text_line(
                        mem_dc,
                        state.fonts.footer,
                        COL_TEXT_DIM,
                        RECT {
                            left: text_right + scale(4, dpi),
                            top: slot.rect.top,
                            right: slot.rect.right - scale(12, dpi),
                            bottom: slot.rect.bottom,
                        },
                        kind_label,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
            }
        }

        // 3. Optional inline status notice (e.g., lazy deletion of stale file)
        if let Some(ref notice) = state.status_notice {
            let notice_h = scale(NOTICE_H_DIP, dpi);
            draw_text_line(
                mem_dc,
                state.fonts.item_sub,
                COL_WARNING_TEXT,
                RECT {
                    left: scale(18, dpi),
                    top: footer_top - 1 - notice_h,
                    right: w - scale(18, dpi),
                    bottom: footer_top - 1,
                },
                notice,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }

        // 4. Context-aware footer keyboard shortcut legend
        let footer_hint = if help_active {
            "Enter  Выбрать префикс   ·   Esc  Закрыть"
        } else {
            match state.results.get(state.selected_idx).map(|r| r.kind) {
                Some(ItemKind::Calculator | ItemKind::Color) => {
                    "Enter  Копировать   ·   Ctrl+C  Копировать без закрытия   ·   Esc  Закрыть"
                }
                Some(ItemKind::Command) => "Enter  Выполнить команду   ·   Esc  Закрыть",
                Some(ItemKind::Url) => "Enter  Открыть в браузере   ·   Esc  Закрыть",
                Some(ItemKind::OpenWindow) => "Enter  Переключиться на окно   ·   Esc  Закрыть",
                _ => "Enter  Открыть   ·   Ctrl+Enter  Папка   ·   Ctrl+Shift+Enter  От администратора   ·   Esc  Закрыть",
            }
        };
        draw_text_line(
            mem_dc,
            state.fonts.footer,
            COL_TEXT_MUTED,
            RECT {
                left: scale(18, dpi),
                top: footer_top,
                right: w - scale(18, dpi),
                bottom: h,
            },
            footer_hint,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        let _ = GdiFlush();

        // Apply smooth anti-aliased rounded window mask + crisp rounded border and premultiply alpha.
        let dib_pixels = std::slice::from_raw_parts_mut(bits_ptr.cast::<u32>(), pixel_count);
        let radius = scalef(WINDOW_RADIUS_DIP, dpi);
        let border_w = scalef(1.15, dpi).max(1.0);
        apply_rounded_window_mask(dib_pixels, w, h, radius, border_w, COL_MENU_BORDER);

        Some((state.anchor_x, state.anchor_y, w, h, mem_bmp, old_bmp))
    }

    /// Applies an anti-aliased rounded-rectangle SDF mask with a crisp outer border and
    /// premultiplied BGRA alpha directly onto the 32-bit top-down DIB pixels.
    fn apply_rounded_window_mask(
        pixels: &mut [u32],
        w: i32,
        h: i32,
        radius: f32,
        border_w: f32,
        border_col: COLORREF,
    ) {
        let half_w = w as f32 * 0.5;
        let half_h = h as f32 * 0.5;
        let r = radius.min(half_w).min(half_h).max(1.0);
        let inner_x = (half_w - r).max(0.0);
        let inner_y = (half_h - r).max(0.0);
        let inner_solid_thresh = -(border_w + 0.75);

        let br = (border_col.0 & 0xFF) as f32;
        let bg = ((border_col.0 >> 8) & 0xFF) as f32;
        let bb = ((border_col.0 >> 16) & 0xFF) as f32;

        for y in 0..h {
            let py = (y as f32 + 0.5 - half_h).abs() - inner_y;
            let row = &mut pixels[(y as usize) * (w as usize)..((y + 1) as usize) * (w as usize)];
            for (x, px_slot) in row.iter_mut().enumerate() {
                let px = (x as f32 + 0.5 - half_w).abs() - inner_x;
                let d = (px.max(0.0).hypot(py.max(0.0)) + px.max(py).min(0.0)) - r;

                if d <= inner_solid_thresh {
                    // Fast path: opaque interior (also restores alpha byte cleared by GDI DrawTextW).
                    *px_slot = (*px_slot & 0x00FF_FFFF) | 0xFF00_0000;
                } else if d >= 0.5 {
                    // Outside rounded corners: fully transparent and click-through.
                    *px_slot = 0;
                } else {
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    let border_t = (d + border_w + 0.5).clamp(0.0, 1.0);
                    let raw = *px_slot;
                    let src_r = ((raw >> 16) & 0xFF) as f32;
                    let src_g = ((raw >> 8) & 0xFF) as f32;
                    let src_b = (raw & 0xFF) as f32;

                    let inv_bt = 1.0 - border_t;
                    let r_out = (src_r * inv_bt + br * border_t) * cov;
                    let g_out = (src_g * inv_bt + bg * border_t) * cov;
                    let b_out = (src_b * inv_bt + bb * border_t) * cov;
                    let a_u8 = (cov * 255.0 + 0.5) as u32;
                    let r_u8 = (r_out + 0.5).clamp(0.0, 255.0) as u32;
                    let g_u8 = (g_out + 0.5).clamp(0.0, 255.0) as u32;
                    let b_u8 = (b_out + 0.5).clamp(0.0, 255.0) as u32;

                    *px_slot = (a_u8 << 24) | (r_u8 << 16) | (g_u8 << 8) | b_u8;
                }
            }
        }
    }

    unsafe fn draw_caret_rect(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) {
        use windows::Win32::Graphics::Gdi::{CreateSolidBrush, FillRect};
        let brush = CreateSolidBrush(COL_ACCENT);
        if !brush.0.is_null() {
            let r = RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            let _ = FillRect(hdc, &r, brush);
            let _ = DeleteObject(brush);
        }
    }

    unsafe fn draw_selection_bg(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) {
        use windows::Win32::Graphics::Gdi::{CreateSolidBrush, FillRect};
        let brush = CreateSolidBrush(COLORREF(crate::ui_common::rgb(36, 78, 112)));
        if !brush.0.is_null() {
            let r = RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            let _ = FillRect(hdc, &r, brush);
            let _ = DeleteObject(brush);
        }
    }

    fn draw_icon_calc(canvas: &mut Canvas, ix: i32, iy: i32, icon_px: i32, dpi: i32) {
        let pad = scale(1, dpi);
        canvas.draw_rounded_box(
            RECT {
                left: ix + pad,
                top: iy + pad,
                right: ix + icon_px - pad,
                bottom: iy + icon_px - pad,
            },
            scalef(5.0, dpi),
            COL_BG,
            Some((COL_MENU_BORDER, scalef(1.0, dpi).max(1.0))),
        );
        let cx = (ix + icon_px / 2) as f32;
        let cy = (iy + icon_px / 2) as f32;
        let half_w = scalef(4.5, dpi);
        let off_y = scalef(2.4, dpi);
        let stroke = scalef(1.6, dpi).max(1.2);
        canvas.draw_segment(cx - half_w, cy - off_y, cx + half_w, cy - off_y, stroke, COL_ACCENT);
        canvas.draw_segment(cx - half_w, cy + off_y, cx + half_w, cy + off_y, stroke, COL_ACCENT);
    }

    fn draw_icon_command(canvas: &mut Canvas, ix: i32, iy: i32, icon_px: i32, dpi: i32) {
        let pad = scale(1, dpi);
        canvas.draw_rounded_box(
            RECT {
                left: ix + pad,
                top: iy + pad,
                right: ix + icon_px - pad,
                bottom: iy + icon_px - pad,
            },
            scalef(5.0, dpi),
            COL_BG,
            Some((COL_MENU_BORDER, scalef(1.0, dpi).max(1.0))),
        );
        let cx = (ix + icon_px / 2) as f32;
        let cy = (iy + icon_px / 2) as f32;
        let sc = scalef(1.0, dpi);
        let stroke = (1.5 * sc).max(1.2);
        // `>` prompt glyph
        canvas.draw_segment(cx - 4.4 * sc, cy - 3.2 * sc, cx - 0.8 * sc, cy, stroke, COL_ACCENT);
        canvas.draw_segment(cx - 0.8 * sc, cy, cx - 4.4 * sc, cy + 3.2 * sc, stroke, COL_ACCENT);
        // `_` cursor glyph
        canvas.draw_segment(cx + 0.8 * sc, cy + 3.2 * sc, cx + 4.8 * sc, cy + 3.2 * sc, stroke, COL_ACCENT);
    }

    fn draw_icon_globe(canvas: &mut Canvas, cx: f32, cy: f32, sc: f32, col: COLORREF) {
        let r = 7.4 * sc;
        let stroke = (1.25 * sc).max(1.05);
        canvas.draw_circle_ring(cx, cy, r, stroke, col);
        // Equator + vertical meridian + latitude lines
        canvas.draw_segment(cx - r + 0.8 * sc, cy, cx + r - 0.8 * sc, cy, stroke * 0.9, col);
        canvas.draw_segment(cx, cy - r + 0.8 * sc, cx, cy + r - 0.8 * sc, stroke * 0.9, col);
        canvas.draw_segment(
            cx - r * 0.72,
            cy - r * 0.45,
            cx + r * 0.72,
            cy - r * 0.45,
            stroke * 0.8,
            col,
        );
        canvas.draw_segment(
            cx - r * 0.72,
            cy + r * 0.45,
            cx + r * 0.72,
            cy + r * 0.45,
            stroke * 0.8,
            col,
        );
    }

    fn draw_icon_apps(canvas: &mut Canvas, ix: i32, iy: i32, icon_px: i32, dpi: i32) {
        let pad = scale(1, dpi);
        canvas.draw_rounded_box(
            RECT {
                left: ix + pad,
                top: iy + pad,
                right: ix + icon_px - pad,
                bottom: iy + icon_px - pad,
            },
            scalef(5.0, dpi),
            COL_BG,
            Some((COL_MENU_BORDER, scalef(1.0, dpi).max(1.0))),
        );
        let cell = scale(5, dpi).max(4);
        let gap = scale(2, dpi).max(2);
        let grid_w = cell * 2 + gap;
        let ox = ix + (icon_px - grid_w) / 2;
        let oy = iy + (icon_px - grid_w) / 2;
        let rad = scalef(1.4, dpi);
        for row in 0..2 {
            for col in 0..2 {
                let x0 = ox + col * (cell + gap);
                let y0 = oy + row * (cell + gap);
                canvas.draw_rounded_box(
                    RECT {
                        left: x0,
                        top: y0,
                        right: x0 + cell,
                        bottom: y0 + cell,
                    },
                    rad,
                    COL_ACCENT,
                    None,
                );
            }
        }
    }

    fn draw_icon_file(canvas: &mut Canvas, ix: i32, iy: i32, icon_px: i32, dpi: i32) {
        let pad = scale(1, dpi);
        canvas.draw_rounded_box(
            RECT {
                left: ix + pad,
                top: iy + pad,
                right: ix + icon_px - pad,
                bottom: iy + icon_px - pad,
            },
            scalef(5.0, dpi),
            COL_BG,
            Some((COL_MENU_BORDER, scalef(1.0, dpi).max(1.0))),
        );
        let cx = (ix + icon_px / 2) as f32;
        let cy = (iy + icon_px / 2) as f32;
        let sc = scalef(1.0, dpi);
        let stroke = (1.4 * sc).max(1.1);
        canvas.draw_segment(cx - 4.2 * sc, cy - 3.2 * sc, cx + 4.2 * sc, cy - 3.2 * sc, stroke, COL_ACCENT);
        canvas.draw_segment(cx - 4.2 * sc, cy, cx + 4.2 * sc, cy, stroke, COL_ACCENT);
        canvas.draw_segment(cx - 4.2 * sc, cy + 3.2 * sc, cx + 1.6 * sc, cy + 3.2 * sc, stroke, COL_ACCENT);
    }

    /// Renders `name` with fuzzy-matched character indices highlighted in `accent_col`.
    unsafe fn draw_highlighted_name(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        normal_font: HFONT,
        bold_font: HFONT,
        rect: RECT,
        name: &str,
        match_positions: &[u16],
        normal_col: COLORREF,
        accent_col: COLORREF,
    ) {
        if match_positions.is_empty() {
            draw_text_line(
                hdc,
                normal_font,
                normal_col,
                rect,
                name,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            return;
        }

        // Partition `name` into contiguous runs of matched vs unmatched characters.
        let mut cursor_x = rect.left;
        let mut chars = name.char_indices().enumerate().peekable();
        let mut pos_idx = 0usize;

        while let Some((char_i, (byte_start, _))) = chars.next() {
            while pos_idx < match_positions.len() && (match_positions[pos_idx] as usize) < char_i {
                pos_idx += 1;
            }
            let is_hit = pos_idx < match_positions.len()
                && (match_positions[pos_idx] as usize) == char_i;
            if is_hit {
                pos_idx += 1;
            }

            let mut byte_end = name.len();
            while let Some(&(next_char_i, (next_byte, _))) = chars.peek() {
                let next_hit = pos_idx < match_positions.len()
                    && (match_positions[pos_idx] as usize) == next_char_i;
                if next_hit != is_hit {
                    byte_end = next_byte;
                    break;
                }
                if next_hit {
                    pos_idx += 1;
                }
                chars.next();
            }

            if cursor_x >= rect.right {
                break;
            }
            let seg = &name[byte_start..byte_end];
            let font = if is_hit { bold_font } else { normal_font };
            let col = if is_hit { accent_col } else { normal_col };
            let seg_w = measure_text_width(hdc, font, seg);
            let seg_rect = RECT {
                left: cursor_x,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            };
            draw_text_line(
                hdc,
                font,
                col,
                seg_rect,
                seg,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            cursor_x += seg_w;
        }
    }
}

#[cfg(windows)]
use win32_overlay::run_overlay_thread;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn char_to_byte_idx_handles_ascii_and_cyrillic() {
        let s = "= привет + 12";
        assert_eq!(char_to_byte_idx(s, 0), 0);
        assert_eq!(char_to_byte_idx(s, 2), 2);
        // "привет" is 6 Cyrillic chars (2 bytes each -> 12 bytes)
        assert_eq!(char_to_byte_idx(s, 8), 14);
        assert_eq!(char_to_byte_idx(s, 99), s.len());
        assert_eq!(&s[char_to_byte_idx(s, 2)..char_to_byte_idx(s, 8)], "привет");
    }

    #[test]
    fn word_navigation_on_math_expression() {
        let expr = "= 1920*9/16 + 100";
        // Backward steps from end (17)
        assert_eq!(prev_word_boundary(expr, 17), 14); // before "100"
        assert_eq!(prev_word_boundary(expr, 14), 12); // before "+"
        assert_eq!(prev_word_boundary(expr, 12), 9); // before "16"
        assert_eq!(prev_word_boundary(expr, 9), 8); // before "/"
        assert_eq!(prev_word_boundary(expr, 8), 7); // before "9"
        assert_eq!(prev_word_boundary(expr, 7), 6); // before "*"
        assert_eq!(prev_word_boundary(expr, 6), 2); // before "1920"
        assert_eq!(prev_word_boundary(expr, 2), 0); // before "="
        assert_eq!(prev_word_boundary(expr, 0), 0);

        // Forward steps from start (0)
        assert_eq!(next_word_boundary(expr, 0), 2); // start of "1920"
        assert_eq!(next_word_boundary(expr, 2), 6); // start of "*"
        assert_eq!(next_word_boundary(expr, 6), 7); // start of "9"
        assert_eq!(next_word_boundary(expr, 7), 8); // start of "/"
        assert_eq!(next_word_boundary(expr, 8), 9); // start of "16"
        assert_eq!(next_word_boundary(expr, 9), 12); // start of "+"
        assert_eq!(next_word_boundary(expr, 12), 14); // start of "100"
        assert_eq!(next_word_boundary(expr, 14), 17); // end
    }

    #[test]
    fn word_bounds_at_selects_token_under_cursor() {
        let expr = "= 1920*9/16 + 100";
        assert_eq!(word_bounds_at(expr, 3), (2, 6)); // "1920"
        assert_eq!(word_bounds_at(expr, 6), (6, 7)); // "*"
        assert_eq!(word_bounds_at(expr, 11), (9, 11)); // space right after "16" -> selects "16"
        assert_eq!(word_bounds_at(expr, 17), (14, 17)); // past end -> selects "100"
        assert_eq!(word_bounds_at("", 0), (0, 0));
    }

    #[test]
    fn help_prefix_results_contain_all_six_prefixes() {
        let items = build_help_prefix_results();
        assert_eq!(items.len(), 6);
        let prefixes: Vec<&str> = items.iter().map(|i| i.path_orig.as_str()).collect();
        assert_eq!(prefixes, vec!["= ", "> ", "app:", "file:", "dir:", "win:"]);
        assert!(items.iter().all(|i| i.kind == ItemKind::HelpPrefix));
        assert!(items.iter().all(|i| i.section == ResultSection::HelpPrefixes));
    }
}

