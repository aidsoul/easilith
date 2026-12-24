mod actions;
mod render;

use actions::copy_text_to_clipboard;
use actions::execute_selected;
use actions::format_copy_preview;
use actions::key_down;
use actions::read_clipboard_text;
use render::present_layered;

use super::*;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC, DeleteObject,
    EndPaint, FillRect, GdiFlush, GetMonitorInfoW, IntersectClipRect, MonitorFromPoint, RestoreDC,
    SaveDC, ScreenToClient, SelectObject, SetBkMode, SetViewportOrgEx, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_PATH_ELLIPSIS, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBITMAP, HBRUSH, HDC, HFONT,
    HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_LOCAL_SERVER};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_A, VK_APPS, VK_BACK, VK_C, VK_CONTROL,
    VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F4, VK_HOME, VK_K, VK_LEFT, VK_MENU, VK_OEM_PERIOD,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_T, VK_TAB, VK_UP, VK_V, VK_X,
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
    WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SYSCHAR,
    WM_SYSKEYDOWN, WNDCLASSW, WS_CLIPCHILDREN, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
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
    footer_key: HFONT,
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
            footer_key: create_ui_font(dpi, 8, 600, body),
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
            &mut self.footer_key,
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

/// Reusable 32-bit top-down layered DIB + cached GDI brushes held ONLY while the overlay is open.
/// Dropped deterministically in `hide_and_drop` (On-Demand Drop) and on `Drop`.
pub(super) struct OverlayLayeredSurface {
    pub(super) mem_dc: HDC,
    dib_bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    pub(super) bits_ptr: *mut std::ffi::c_void,
    pub(super) caret_brush: HBRUSH,
    pub(super) sel_brush: HBRUSH,
    w: i32,
    h: i32,
}

impl Default for OverlayLayeredSurface {
    fn default() -> Self {
        Self {
            mem_dc: HDC::default(),
            dib_bmp: HBITMAP::default(),
            old_bmp: HGDIOBJ::default(),
            bits_ptr: std::ptr::null_mut(),
            caret_brush: HBRUSH::default(),
            sel_brush: HBRUSH::default(),
            w: 0,
            h: 0,
        }
    }
}

impl OverlayLayeredSurface {
    pub(super) unsafe fn ensure(&mut self, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if self.mem_dc.0.is_null() {
            self.mem_dc = CreateCompatibleDC(HDC::default());
            if self.mem_dc.0.is_null() {
                return false;
            }
            let _ = SetBkMode(self.mem_dc, TRANSPARENT);
        }
        if self.caret_brush.0.is_null() {
            self.caret_brush = CreateSolidBrush(COL_ACCENT);
        }
        if self.sel_brush.0.is_null() {
            self.sel_brush = CreateSolidBrush(COL_CAPTURE_BG);
        }
        if self.w == w && self.h == h && !self.dib_bmp.0.is_null() && !self.bits_ptr.is_null() {
            return true;
        }

        self.release_dib();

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
        let Ok(dib_bmp) = CreateDIBSection(
            self.mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            HANDLE::default(),
            0,
        ) else {
            return false;
        };
        if dib_bmp.0.is_null() || bits_ptr.is_null() {
            if !dib_bmp.0.is_null() {
                let _ = DeleteObject(dib_bmp);
            }
            return false;
        }
        self.old_bmp = SelectObject(self.mem_dc, dib_bmp);
        self.dib_bmp = dib_bmp;
        self.bits_ptr = bits_ptr;
        self.w = w;
        self.h = h;
        true
    }

    unsafe fn release_dib(&mut self) {
        if !self.mem_dc.0.is_null() && !self.old_bmp.0.is_null() {
            SelectObject(self.mem_dc, self.old_bmp);
            self.old_bmp = HGDIOBJ::default();
        }
        if !self.dib_bmp.0.is_null() {
            let _ = DeleteObject(self.dib_bmp);
            self.dib_bmp = HBITMAP::default();
        }
        self.bits_ptr = std::ptr::null_mut();
        self.w = 0;
        self.h = 0;
    }

    unsafe fn destroy(&mut self) {
        self.release_dib();
        if !self.caret_brush.0.is_null() {
            let _ = DeleteObject(self.caret_brush);
            self.caret_brush = HBRUSH::default();
        }
        if !self.sel_brush.0.is_null() {
            let _ = DeleteObject(self.sel_brush);
            self.sel_brush = HBRUSH::default();
        }
        if !self.mem_dc.0.is_null() {
            let _ = DeleteDC(self.mem_dc);
            self.mem_dc = HDC::default();
        }
    }
}

impl Drop for OverlayLayeredSurface {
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
    aliases: Arc<RwLock<Vec<LauncherAlias>>>,
    clipboard_store: Arc<RwLock<Option<Arc<ClipboardHistoryStore>>>>,
    max_results: Arc<AtomicU8>,
    index_recent: Arc<AtomicBool>,
    dpi: i32,
    fonts: OverlayFonts,
    canvas: Canvas,
    layered_surface: Option<OverlayLayeredSurface>,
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
    bookmark_cache: BookmarkSessionCache,
    running_procs: Option<Vec<RunningProcessEntry>>,
    app_exe_cache: HashMap<String, Option<String>>,
    /// Per-visible-row `(is_running, can_kill)` snapshot computed in `refresh_results()`.
    row_run_states: Vec<(bool, bool)>,
    query_history: VecDeque<String>,
    history_cursor: Option<usize>,
    history_draft: String,
    action_target: Option<SearchResult>,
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
        aliases: Arc<RwLock<Vec<LauncherAlias>>>,
        clipboard_store: Arc<RwLock<Option<Arc<ClipboardHistoryStore>>>>,
        max_results: Arc<AtomicU8>,
        index_recent: Arc<AtomicBool>,
        dpi: i32,
    ) -> Self {
        Self {
            ram_index,
            db_worker,
            indexing_flag,
            aliases,
            clipboard_store,
            max_results,
            index_recent,
            dpi,
            fonts: OverlayFonts::create(dpi),
            canvas: Canvas::empty(),
            layered_surface: None,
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
            bookmark_cache: BookmarkSessionCache::new(),
            running_procs: None,
            app_exe_cache: HashMap::new(),
            row_run_states: Vec::new(),
            query_history: VecDeque::with_capacity(16),
            history_cursor: None,
            history_draft: String::new(),
            action_target: None,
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

    #[inline]
    fn shadow_margins(&self) -> (i32, i32, i32) {
        let dpi = self.dpi;
        (
            scale(SHADOW_PAD_X_DIP, dpi),
            scale(SHADOW_PAD_TOP_DIP, dpi),
            scale(SHADOW_PAD_BOTTOM_DIP, dpi),
        )
    }

    #[inline]
    fn pt_in_card(&self, mx: i32, my: i32) -> bool {
        mx >= 0 && my >= 0 && mx < self.cur_w && my < self.cur_h
    }

    fn resolve_desktop_app_exe_fold(&mut self, path_orig: &str) -> Option<String> {
        if let Some(cached) = self.app_exe_cache.get(path_orig) {
            return cached.clone();
        }
        const MAX_APP_EXE_CACHE: usize = 32;
        if self.app_exe_cache.len() >= MAX_APP_EXE_CACHE {
            self.app_exe_cache.clear();
        }
        let p = Path::new(path_orig);
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        let resolved = if ext.eq_ignore_ascii_case("exe") {
            p.file_name().map(|n| fold_lower(&n.to_string_lossy()))
        } else if ext.eq_ignore_ascii_case("lnk") {
            crate::launcher::crawler::read_lnk_target_no_resolve(p).and_then(|t| {
                let tp = Path::new(&t);
                if tp
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                {
                    tp.file_name().map(|n| fold_lower(&n.to_string_lossy()))
                } else {
                    None
                }
            })
        } else {
            None
        };
        self.app_exe_cache
            .insert(path_orig.to_string(), resolved.clone());
        resolved
    }

    fn can_kill_selected(&self) -> bool {
        if self.action_target.is_some() {
            return false;
        }
        self.row_run_states
            .get(self.selected_idx)
            .is_some_and(|&(_, can_kill)| can_kill)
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
        self.action_target = None;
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

    pub(super) fn push_query_history(&mut self, raw: &str) {
        const MAX_HISTORY: usize = 15;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "?" {
            return;
        }
        if let Some(pos) = self.query_history.iter().position(|q| q == trimmed) {
            self.query_history.remove(pos);
        }
        self.query_history.push_front(trimmed.to_string());
        while self.query_history.len() > MAX_HISTORY {
            self.query_history.pop_back();
        }
    }

    fn navigate_history(&mut self, older: bool) -> bool {
        if self.query_history.is_empty() {
            return false;
        }
        let next_query = if older {
            match self.history_cursor {
                None => {
                    self.history_draft = self.query.clone();
                    self.history_cursor = Some(0);
                    self.query_history[0].clone()
                }
                Some(idx) if idx + 1 < self.query_history.len() => {
                    self.history_cursor = Some(idx + 1);
                    self.query_history[idx + 1].clone()
                }
                Some(_) => return false,
            }
        } else {
            match self.history_cursor {
                None => return false,
                Some(0) => {
                    self.history_cursor = None;
                    std::mem::take(&mut self.history_draft)
                }
                Some(idx) => {
                    self.history_cursor = Some(idx - 1);
                    self.query_history[idx - 1].clone()
                }
            }
        };

        self.query = next_query;
        self.caret_char = self.query.chars().count();
        self.sel_anchor = None;
        self.query_scroll_x = 0;
        self.help_mode = false;
        self.action_target = None;
        self.status_notice = None;
        self.selected_idx = 0;
        self.refresh_results();
        true
    }

    fn open_action_menu(&mut self) -> bool {
        let Some(item) = self.results.get(self.selected_idx).cloned() else {
            return false;
        };
        if !can_open_action_menu(&item) {
            return false;
        }
        self.action_target = Some(item);
        self.help_mode = false;
        self.status_notice = None;
        self.selected_idx = 0;
        self.refresh_results();
        true
    }

    fn close_action_menu(&mut self) -> bool {
        if self.action_target.take().is_some() {
            self.status_notice = None;
            self.selected_idx = 0;
            self.refresh_results();
            true
        } else {
            false
        }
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

        let action_target_opt = self.action_target.clone();
        if let Some(ref target) = action_target_opt {
            let killable = match target.kind {
                ItemKind::OpenWindow => target.window_hwnd != 0,
                ItemKind::DesktopApp => self
                    .resolve_desktop_app_exe_fold(&target.path_orig)
                    .is_some_and(|exe_fold| {
                        self.running_procs
                            .as_deref()
                            .is_some_and(|procs| procs.iter().any(|p| p.exe_fold == exe_fold))
                    }),
                _ => false,
            };
            self.results = build_action_menu_results(target, killable);
        } else if self.is_help_active() {
            self.results = build_help_prefix_results();
        } else if trimmed.is_empty() {
            if let Ok(guard) = self.ram_index.read() {
                self.results = guard.query_zero_state(limit, show_recent, now);
            } else {
                self.results.clear();
            }
        } else if path_browser::is_path_query(trimmed) {
            self.results = path_browser::browse_path(trimmed, limit).unwrap_or_default();
        } else if trimmed.starts_with('>') {
            if commands::is_kill_command_query(&self.query) && self.running_procs.is_none() {
                self.running_procs = Some(commands::collect_running_processes());
            }
            let procs = self.running_procs.as_deref().unwrap_or(&[]);
            if let Some(cmd_results) =
                commands::match_system_commands_with_procs(&self.query, procs, limit)
            {
                self.results = cmd_results;
            } else {
                self.results.clear();
            }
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
                    SearchFilter::Bookmarks => {
                        self.results = self.bookmark_cache.search(clean_query, limit);
                    }
                    SearchFilter::Clipboard => {
                        let store_opt = self
                            .clipboard_store
                            .read()
                            .ok()
                            .and_then(|g| g.clone());
                        if let Some(store) = store_opt {
                            self.results = store.query_results(clean_query, limit);
                        } else {
                            self.results.clear();
                        }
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

                        let mut ranked: Vec<SearchResult> = Vec::with_capacity(limit + 6);
                        if let Ok(alias_guard) = self.aliases.read() {
                            ranked.extend(commands::match_launcher_aliases(
                                trimmed,
                                &alias_guard,
                                limit.min(4),
                            ));
                        }
                        if let Some(url_res) = commands::detect_url_result(trimmed) {
                            merged.push(url_res);
                        }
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
                        if merged.is_empty() {
                            if let Some(web_fb) = commands::build_web_search_fallback(trimmed) {
                                merged.push(web_fb);
                            }
                        }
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
        self.row_run_states.clear();
        let n = self.results.len();
        self.row_run_states.reserve(n);
        for i in 0..n {
            let st = match self.results[i].kind {
                ItemKind::OpenWindow => (true, self.results[i].window_hwnd != 0),
                ItemKind::DesktopApp => {
                    let path = self.results[i].path_orig.clone();
                    match self.resolve_desktop_app_exe_fold(&path) {
                        Some(exe_fold) => {
                            let in_procs = self
                                .running_procs
                                .as_deref()
                                .is_some_and(|procs| procs.iter().any(|p| p.exe_fold == exe_fold));
                            let in_wins =
                                self.open_windows.iter().any(|w| w.exe_fold == exe_fold);
                            (in_procs || in_wins, in_procs)
                        }
                        None => (false, false),
                    }
                }
                _ => (false, false),
            };
            self.row_run_states.push(st);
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
    aliases: Arc<RwLock<Vec<LauncherAlias>>>,
    clipboard_store: Arc<RwLock<Option<Arc<ClipboardHistoryStore>>>>,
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
            OVERLAY_WIDTH_DIP + SHADOW_PAD_X_DIP * 2,
            SEARCH_BAR_H_DIP + FOOTER_H_DIP + SHADOW_PAD_TOP_DIP + SHADOW_PAD_BOTTOM_DIP,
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
            aliases,
            clipboard_store,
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

    // Collect open windows & running processes strictly on demand (zero background RAM).
    let open_windows = collect_open_windows(hwnd.0 as isize);
    let running_procs = commands::collect_running_processes();

    let (win_x, win_y, win_w, win_h) = {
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
        state.action_target = None;
        state.running_procs = Some(running_procs);
        state.app_exe_cache.clear();
        state.history_cursor = None;
        state.history_draft.clear();
        state.open_windows = open_windows;
        state.work_area = work;
        state.update_dpi(mon_dpi);
        state.refresh_results();
        let (w, h) = state.compute_height_and_slots();
        let (pad_x, pad_top, pad_bottom) = state.shadow_margins();

        let work_w = (work.right - work.left).max(w);
        let work_h = (work.bottom - work.top).max(h);
        let x = work.left + (work_w - w) / 2;
        // Position in upper third of active monitor (~20% from top, clamped inside work area).
        let desired_y = work.top + (work_h as f32 * 0.20) as i32;
        let min_y = work.top + scale(12, state.dpi);
        let max_y = (work.bottom - h - scale(16, state.dpi)).max(min_y);
        let y = desired_y.clamp(min_y, max_y);

        state.anchor_x = x;
        state.anchor_y = y;
        state.cur_w = w;
        state.cur_h = h;
        state.drag_pending = false;
        state.dragging = false;
        state.drag_moved = false;
        state.visible = true;
        (x - pad_x, y - pad_top, w + pad_x * 2, h + pad_top + pad_bottom)
    };

    // Render first anti-aliased rounded frame + soft shadow via UpdateLayeredWindow BEFORE revealing
    // so there is zero blank flash, with RefCell borrow dropped across all Win32 calls.
    present_layered(hwnd, cell);
    let _ = SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        win_x,
        win_y,
        win_w,
        win_h,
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
        state.bookmark_cache.clear_and_shrink();
        state.running_procs = None;
        state.app_exe_cache.clear();
        state.app_exe_cache.shrink_to_fit();
        state.row_run_states.clear();
        state.row_run_states.shrink_to_fit();
        state.action_target = None;
        state.history_cursor = None;
        state.history_draft.clear();
        state.history_draft.shrink_to_fit();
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
        state.layered_surface = None;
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
    if msg == WM_APP_OVERLAY_QUIT {
        {
            hide_and_drop(hwnd, &*cell_ptr);
        }
        // Drop `&RefCell<OverlayState>` before synchronous WM_DESTROY frees `cell_ptr`.
        let _ = DestroyWindow(hwnd);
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
                        let dpi_for_pad = new_dpi.clamp(96, 384);
                        state.anchor_x = sr.left + scale(SHADOW_PAD_X_DIP, dpi_for_pad);
                        state.anchor_y = sr.top + scale(SHADOW_PAD_TOP_DIP, dpi_for_pad);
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
                            let (pad_x, pad_top, _) = st.shadow_margins();
                            let mx = pt.x - pad_x;
                            let my = pt.y - pad_top;
                            if !st.pt_in_card(mx, my) {
                                return (false, false);
                            }
                            let hb = st.help_button_rect();
                            let in_help = mx >= hb.left
                                && mx < hb.right
                                && my >= hb.top
                                && my < hb.bottom;
                            let qr = st.query_rect();
                            let in_input = mx >= qr.left
                                && mx < qr.right
                                && my >= qr.top
                                && my < qr.bottom;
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
        WM_SYSKEYDOWN => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            let ctrl = key_down(VK_CONTROL.0);
            let shift = key_down(VK_SHIFT.0);

            if vk == VK_F4.0 {
                hide_and_drop(hwnd, cell);
                return LRESULT(0);
            }
            if !ctrl && !shift && (0x31..=0x39).contains(&vk) {
                let target_idx = (vk - 0x31) as usize;
                let valid = {
                    let mut state = cell.borrow_mut();
                    if target_idx < state.results.len() {
                        state.selected_idx = target_idx;
                        true
                    } else {
                        false
                    }
                };
                if valid {
                    execute_selected(hwnd, cell, LaunchMode::Normal);
                }
                return LRESULT(0);
            }
            if !ctrl && !shift && vk == VK_RETURN.0 {
                if cell.borrow().action_target.is_none() {
                    execute_selected(hwnd, cell, LaunchMode::OpenInTerminal);
                }
                return LRESULT(0);
            }
            if !ctrl && !shift && (vk == VK_UP.0 || vk == VK_DOWN.0) {
                let older = vk == VK_UP.0;
                let changed = {
                    let mut state = cell.borrow_mut();
                    state.navigate_history(older)
                };
                if changed {
                    resize_to_content(hwnd, cell);
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SYSCHAR => {
            let unit = (wparam.0 & 0xFFFF) as u16;
            // Suppress Windows system menu beep for Alt+1..9 and Alt+Enter.
            if (0x31..=0x39).contains(&unit) || unit == 0x0D {
                return LRESULT(0);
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
                let backed_out = {
                    let mut state = cell.borrow_mut();
                    if state.close_action_menu() {
                        true
                    } else if state.help_mode {
                        state.toggle_help_mode();
                        true
                    } else {
                        false
                    }
                };
                if backed_out {
                    resize_to_content(hwnd, cell);
                } else {
                    hide_and_drop(hwnd, cell);
                }
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 {
                let mode = if ctrl && shift {
                    LaunchMode::RunAsAdmin
                } else if ctrl {
                    LaunchMode::OpenContainingFolder
                } else if alt {
                    LaunchMode::OpenInTerminal
                } else {
                    LaunchMode::Normal
                };
                execute_selected(hwnd, cell, mode);
                return LRESULT(0);
            }
            if ctrl_only && vk == VK_T.0 {
                if cell.borrow().action_target.is_none() {
                    execute_selected(hwnd, cell, LaunchMode::OpenInTerminal);
                }
                return LRESULT(0);
            }
            if (ctrl_only && vk == VK_OEM_PERIOD.0) || (!ctrl && !alt && vk == VK_APPS.0) {
                let changed = {
                    let mut state = cell.borrow_mut();
                    if state.action_target.is_some() {
                        state.close_action_menu()
                    } else {
                        state.open_action_menu()
                    }
                };
                if changed {
                    resize_to_content(hwnd, cell);
                }
                return LRESULT(0);
            }
            if ctrl_only && vk == VK_K.0 {
                let can_kill = cell.borrow().can_kill_selected();
                if can_kill {
                    execute_selected(hwnd, cell, LaunchMode::KillProcess);
                    return LRESULT(0);
                }
            }
            if shift && !ctrl && !alt && vk == VK_DELETE.0 {
                enum DelAction {
                    None,
                    ClipboardRemoved,
                    ResetFrecency,
                }
                let action = {
                    let mut state = cell.borrow_mut();
                    let sel_kind_key = state
                        .results
                        .get(state.selected_idx)
                        .map(|r| (r.kind, r.path_key.clone()));
                    match sel_kind_key {
                        Some((ItemKind::Clipboard, key)) => {
                            let store_opt = state
                                .clipboard_store
                                .read()
                                .ok()
                                .and_then(|g| g.clone());
                            if let Some(store) = store_opt {
                                if store.remove_by_key(&key) {
                                    state.status_notice =
                                        Some("Запись удалена из истории буфера".to_string());
                                    state.refresh_results();
                                    DelAction::ClipboardRemoved
                                } else {
                                    DelAction::None
                                }
                            } else {
                                DelAction::None
                            }
                        }
                        Some((
                            ItemKind::File
                            | ItemKind::Folder
                            | ItemKind::DesktopApp
                            | ItemKind::UwpApp,
                            _,
                        )) => DelAction::ResetFrecency,
                        _ => DelAction::None,
                    }
                };
                match action {
                    DelAction::ClipboardRemoved => {
                        resize_to_content(hwnd, cell);
                        return LRESULT(0);
                    }
                    DelAction::ResetFrecency => {
                        execute_selected(hwnd, cell, LaunchMode::ResetFrecency);
                        return LRESULT(0);
                    }
                    DelAction::None => {}
                }
            }
            if vk == VK_TAB.0 && !shift && !ctrl && !alt {
                let tab_special = {
                    let state = cell.borrow();
                    if state.action_target.is_none() {
                        state.results.get(state.selected_idx).map(|r| r.kind)
                    } else {
                        None
                    }
                };
                if tab_special == Some(ItemKind::Folder) {
                    execute_selected(hwnd, cell, LaunchMode::BrowseFolder);
                    return LRESULT(0);
                }
                if tab_special == Some(ItemKind::HelpPrefix) {
                    execute_selected(hwnd, cell, LaunchMode::Normal);
                    return LRESULT(0);
                }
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
                    if state.close_action_menu() {
                        true
                    } else {
                        state.status_notice = None;
                        state.history_cursor = None;
                        let was_help = state.help_mode;
                        state.help_mode = false;
                        let stepped_up = if !ctrl
                            && state.selection_range().is_none()
                            && state.caret_char == state.query_char_len()
                        {
                            if let Some(parent) = path_browser::parent_path_for_backspace(&state.query) {
                                state.query = parent;
                                state.caret_char = state.query.chars().count();
                                state.query_scroll_x = 0;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if stepped_up || state.backspace(ctrl) || was_help {
                            state.selected_idx = 0;
                            state.refresh_results();
                            true
                        } else {
                            false
                        }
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
                    state.history_cursor = None;
                    let was_action = state.action_target.take().is_some();
                    let was_help = state.help_mode;
                    state.help_mode = false;
                    if state.delete_forward(ctrl) || was_help || was_action {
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
                        state.history_cursor = None;
                        state.action_target = None;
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
                let (selected_q, copy_payload) = {
                    let state = cell.borrow();
                    let sel = state.selected_text();
                    let target = if let Some(ref act_target) = state.action_target {
                        Some(act_target)
                    } else {
                        state.results.get(state.selected_idx)
                    };
                    let val = target
                        .filter(|r| {
                            matches!(
                                r.kind,
                                ItemKind::Calculator
                                    | ItemKind::Color
                                    | ItemKind::Snippet
                                    | ItemKind::Clipboard
                                    | ItemKind::File
                                    | ItemKind::Folder
                                    | ItemKind::DesktopApp
                                    | ItemKind::UwpApp
                                    | ItemKind::Url
                                    | ItemKind::Bookmark
                                    | ItemKind::OpenWindow
                            ) && !r.path_orig.is_empty()
                        })
                        .map(|r| r.path_orig.clone());
                    (sel, val)
                };
                if let Some(sel) = selected_q {
                    let _ = copy_text_to_clipboard(hwnd, &sel);
                } else if let Some(val) = copy_payload {
                    let ok = copy_text_to_clipboard(hwnd, &val);
                    {
                        let mut state = cell.borrow_mut();
                        state.status_notice = Some(if ok {
                            format!("Скопировано: {}", format_copy_preview(&val))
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
                        state.history_cursor = None;
                        state.action_target = None;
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
                    state.history_cursor = None;
                    state.action_target = None;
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
            let raw_mx = (lparam.0 & 0xFFFF) as i16 as i32;
            let raw_my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let (mx, on_help, query_hit) = {
                let state = cell.borrow();
                let (pad_x, pad_top, _) = state.shadow_margins();
                let mx = raw_mx - pad_x;
                let my = raw_my - pad_top;
                if !state.pt_in_card(mx, my) {
                    return LRESULT(0);
                }
                let hb = state.help_button_rect();
                if mx >= hb.left && mx < hb.right && my >= hb.top && my < hb.bottom {
                    (mx, true, None)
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
                    (mx, false, qh)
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
            let raw_mx = (lparam.0 & 0xFFFF) as i16 as i32;
            let raw_my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let shift = key_down(VK_SHIFT.0);
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);

            let (mx, my, on_help, query_hit) = {
                let state = cell.borrow();
                let (pad_x, pad_top, _) = state.shadow_margins();
                let mx = raw_mx - pad_x;
                let my = raw_my - pad_top;
                if !state.pt_in_card(mx, my) {
                    return LRESULT(0);
                }
                let hb = state.help_button_rect();
                if mx >= hb.left && mx < hb.right && my >= hb.top && my < hb.bottom {
                    (mx, my, true, None)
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
                    (mx, my, false, qh)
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
            let raw_mx = (lparam.0 & 0xFFFF) as i16 as i32;
            let raw_my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let (pad_x, pad_top) = {
                let state = cell.borrow();
                let (px, pt, _) = state.shadow_margins();
                (px, pt)
            };
            let mx = raw_mx - pad_x;
            let my = raw_my - pad_top;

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
                        drag_pos.0 - pad_x,
                        drag_pos.1 - pad_top,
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
                let in_card = state.pt_in_card(mx, my);
                let hb = state.help_button_rect();
                let over_help =
                    in_card && mx >= hb.left && mx < hb.right && my >= hb.top && my < hb.bottom;
                let hit = if !in_card || over_help {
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
            let raw_mx = (lparam.0 & 0xFFFF) as i16 as i32;
            let raw_my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let (toggled_help, clicked_row) = {
                let mut state = cell.borrow_mut();
                let (pad_x, pad_top, _) = state.shadow_margins();
                let mx = raw_mx - pad_x;
                let my = raw_my - pad_top;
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
                let alt = key_down(VK_MENU.0);
                let mode = if ctrl && shift {
                    LaunchMode::RunAsAdmin
                } else if ctrl {
                    LaunchMode::OpenContainingFolder
                } else if alt {
                    LaunchMode::OpenInTerminal
                } else {
                    LaunchMode::Normal
                };
                execute_selected(hwnd, cell, mode);
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let _ = SetFocus(hwnd);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let raw_mx = (lparam.0 & 0xFFFF) as i16 as i32;
            let raw_my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let changed = {
                let mut state = cell.borrow_mut();
                let (pad_x, pad_top, _) = state.shadow_margins();
                let mx = raw_mx - pad_x;
                let my = raw_my - pad_top;
                if !state.pt_in_card(mx, my) {
                    false
                } else if state.action_target.is_some() {
                    state.close_action_menu()
                } else if let Some(slot) = state.row_slots.iter().find(|slot| {
                    mx >= slot.rect.left
                        && mx < slot.rect.right
                        && my >= slot.rect.top
                        && my < slot.rect.bottom
                }) {
                    state.selected_idx = slot.result_idx;
                    state.open_action_menu()
                } else {
                    false
                }
            };
            if changed {
                resize_to_content(hwnd, cell);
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

