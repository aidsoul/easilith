mod actions;
mod render;

use actions::handle_history_click;
use actions::apply_history_bulk_delete_outcome;
use actions::apply_history_delete_outcome;
use actions::show_history_context_menu;
use render::paint_history_window;

use super::layout::{shift_rect_y, HistoryWindowLayout};
use super::state::{cursor_inside_client_rect, StatusKind, UiFonts};
use crate::config::AppConfig;
use crate::icon::render_rgba;
use crate::ipc::SecuredMutexGuard;
use crate::screenshots::history::{
    copy_screenshot_file_to_clipboard, delete_screenshot_with_fallback,
    delete_screenshots_bulk_with_fallback, open_folder_in_explorer, open_screenshot_default,
    reveal_in_explorer, scan_screenshots_history, start_drag_out_files, BulkDeleteOutcome,
    DeleteScreenshotOutcome, HistoryEntry, ThumbRequest, ThumbnailLoader, WM_APP_HISTORY_REFRESH,
    WM_APP_HISTORY_THUMB_READY,
};
use crate::ui_common::{
    apply_dark_dwm_frame_colors, clear_window_app_user_model_id, color, draw_close_x,
    draw_icon_copy, draw_icon_folder, draw_icon_pencil, draw_icon_refresh, draw_icon_search,
    draw_subtle_button_shape, draw_text_line, draw_tooltip_overlay, load_app_hicon,
    load_shared_app_hicon, measure_text_width, pt_in_rect, set_window_app_user_model_id, to_wide,
    unpack_lparam_coords, Canvas, COL_ACCENT, COL_BG, COL_BTN_BORDER_HOVER, COL_BTN_PRESS,
    COL_CAPTURE_BG, COL_CARD, COL_CARD_BORDER, COL_DANGER_TINT, COL_DIVIDER, COL_ERROR_TEXT,
    COL_OVERLAY_LIGHT, COL_ROW_HOVER, COL_SEGMENT_WELL, COL_TEXT_DIM, COL_TEXT_MUTED,
    COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC,
    DeleteObject, EndPaint, GetMonitorInfoW, IntersectClipRect, InvalidateRect, MonitorFromPoint,
    RestoreDC, SaveDC, SelectObject, SetBkMode, SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER,
    DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_PATH_ELLIPSIS, DT_RIGHT,
    DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
    SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK,
    VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_F5, VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect, GetCursorPos, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, IsWindow, KillTimer, LoadCursorW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, TrackPopupMenu, TranslateMessage, GWLP_USERDATA, HCURSOR, HICON, HTCLIENT,
    ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, IDC_IBEAM, MF_SEPARATOR, MF_STRING, MSG, SM_CXDRAG,
    SM_CXICON, SM_CXSCREEN, SM_CXSMICON, SM_CYDRAG, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOZORDER, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CHAR,
    WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SETICON, WM_TIMER,
    WNDCLASSEXW, WS_CAPTION, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_MINIMIZEBOX, WS_OVERLAPPED,
    WS_SYSMENU,
};

const HISTORY_TOOLTIP_TIMER_ID: usize = 10;
const HISTORY_STATUS_TIMER_ID: usize = 11;
const HISTORY_TOOLTIP_DELAY_MS: u32 = 450;
const HISTORY_TOOLTIP_WATCH_MS: u32 = 200;
const HISTORY_STATUS_CLEAR_DELAY_MS: u32 = 2200;
const HISTORY_THUMB_CACHE_MAX: usize = 36;
const WM_MOUSELEAVE: u32 = 0x02A3;

static HISTORY_WIN_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistoryHitTarget {
    BulkDelete,
    SearchBox,
    SearchClear,
    Refresh,
    OpenFolder,
    Scrollbar,
    CardOpen(usize),
    CardEdit(usize),
    CardCopy(usize),
    CardReveal(usize),
    CardDelete(usize),
}

struct CachedThumb {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
    last_used: u64,
}

struct ScreenshotsHistoryView {
    all_entries: Vec<HistoryEntry>,
    filtered_indices: Vec<usize>,
    search_query: String,
    search_focused: bool,
    scroll_y: i32,
    generation: u64,
    filter_epoch: u64,
    scroll_epoch: u64,
    synced_epoch: u64,
    use_clock: u64,
    cache: HashMap<PathBuf, CachedThumb>,
    loader: Option<ThumbnailLoader>,
}

impl ScreenshotsHistoryView {
    fn open(hwnd: HWND, root_dir: &Path) -> Self {
        let all_entries = scan_screenshots_history(root_dir);
        let filtered_indices = (0..all_entries.len()).collect();
        Self {
            all_entries,
            filtered_indices,
            search_query: String::new(),
            search_focused: false,
            scroll_y: 0,
            generation: 1,
            filter_epoch: 1,
            scroll_epoch: 1,
            synced_epoch: 0,
            use_clock: 1,
            cache: HashMap::new(),
            loader: Some(ThumbnailLoader::spawn(hwnd)),
        }
    }

    #[inline]
    fn bump_scroll_epoch(&mut self) {
        self.scroll_epoch = self.scroll_epoch.wrapping_add(1).max(1);
    }

    fn rebuild_filter_internal(&mut self, reset_scroll: bool) {
        let tokens: Vec<String> = self
            .search_query
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .collect();
        if tokens.is_empty() {
            self.filtered_indices = (0..self.all_entries.len()).collect();
        } else {
            self.filtered_indices = self
                .all_entries
                .iter()
                .enumerate()
                .filter_map(|(idx, e)| {
                    let f_low = e.file_name.to_lowercase();
                    let p_low = e.process_label.to_lowercase();
                    let p_disp_low = if p_low == "unknown" {
                        "рабочий стол"
                    } else {
                        p_low.as_str()
                    };
                    let d_low = e.date_label.to_lowercase();
                    let t_low = e.time_label.to_lowercase();
                    let iso_date = format!("{:04}-{:02}-{:02}", e.date_key.0, e.date_key.1, e.date_key.2);
                    let ru_date = format!("{:02}.{:02}.{:04}", e.date_key.2, e.date_key.1, e.date_key.0);
                    let matches_all = tokens.iter().all(|tok| {
                        f_low.contains(tok)
                            || p_low.contains(tok)
                            || p_disp_low.contains(tok)
                            || d_low.contains(tok)
                            || t_low.contains(tok)
                            || iso_date.contains(tok)
                            || ru_date.contains(tok)
                    });
                    matches_all.then_some(idx)
                })
                .collect();
        }
        if reset_scroll {
            self.scroll_y = 0;
        }
        self.filter_epoch = self.filter_epoch.wrapping_add(1).max(1);
        self.bump_scroll_epoch();
    }

    fn rebuild_filter(&mut self) {
        self.rebuild_filter_internal(true);
    }

    fn reload(&mut self, root_dir: &Path) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.cache.clear();
        self.cache.shrink_to_fit();
        self.all_entries = scan_screenshots_history(root_dir);
        self.rebuild_filter_internal(false);
    }

    fn drain_decoded_thumbs(&mut self) -> bool {
        let Some(loader) = self.loader.as_ref() else {
            return false;
        };
        let ready = loader.drain_ready();
        if ready.is_empty() {
            return false;
        }
        let mut updated = false;
        for item in ready {
            if item.generation != self.generation || item.scroll_epoch != self.scroll_epoch {
                continue;
            }
            self.use_clock = self.use_clock.wrapping_add(1);
            self.cache.insert(
                item.path,
                CachedThumb {
                    width: item.width,
                    height: item.height,
                    pixels: item.pixels,
                    last_used: self.use_clock,
                },
            );
            updated = true;
        }
        if updated {
            self.evict_lru_if_needed();
        }
        updated
    }

    fn evict_lru_if_needed(&mut self) {
        while self.cache.len() > HISTORY_THUMB_CACHE_MAX {
            let oldest = self
                .cache
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone());
            if let Some(key) = oldest {
                self.cache.remove(&key);
            } else {
                break;
            }
        }
    }
}

struct HistoryGroupHeader {
    y: i32,
    h: i32,
    label: String,
}

#[derive(Clone, Copy)]
struct HistoryCardLayout {
    entry_idx: usize,
    card: RECT,
    title: RECT,
    thumb_well: RECT,
    btn_edit: RECT,
    btn_copy: RECT,
    btn_folder: RECT,
    btn_delete: RECT,
}

fn compute_history_grid(
    all_entries: &[HistoryEntry],
    filtered_indices: &[usize],
    lay: &HistoryWindowLayout,
    editor_enabled: bool,
) -> (Vec<HistoryGroupHeader>, Vec<HistoryCardLayout>, i32) {
    let vp = lay.viewport;
    let s = |px: i32| lay.scale(px);
    let scrollbar_reserve = s(14);
    let inner_w = (vp.right - vp.left - scrollbar_reserve).max(s(240));
    let gap_x = s(10);
    let gap_y = s(10);
    let card_w = (inner_w - gap_x) / 2;
    let card_h = s(178);
    let header_h = s(24);
    let title_h = s(24);
    let actions_h = s(28);
    let pad = s(6);

    let mut headers = Vec::new();
    let mut cards = Vec::new();
    let mut y = 0i32;

    let mut pos = 0usize;
    while pos < filtered_indices.len() {
        let first_idx = filtered_indices[pos];
        let Some(first_entry) = all_entries.get(first_idx) else {
            pos += 1;
            continue;
        };
        let group_key = first_entry.date_key;
        headers.push(HistoryGroupHeader {
            y,
            h: header_h,
            label: first_entry.date_label.clone(),
        });
        y += header_h + s(4);

        let mut col = 0i32;
        while pos < filtered_indices.len() {
            let entry_idx = filtered_indices[pos];
            let Some(entry) = all_entries.get(entry_idx) else {
                pos += 1;
                continue;
            };
            if entry.date_key != group_key {
                break;
            }
            let cx = vp.left + col * (card_w + gap_x);
            let cy = y;
            let card = RECT {
                left: cx,
                top: cy,
                right: cx + card_w,
                bottom: cy + card_h,
            };
            let title = RECT {
                left: card.left + pad,
                top: card.top + s(2),
                right: card.right - pad,
                bottom: card.top + title_h,
            };
            let thumb_well = RECT {
                left: card.left + pad,
                top: title.bottom + s(2),
                right: card.right - pad,
                bottom: card.bottom - actions_h - s(4),
            };

            let act_top = card.bottom - actions_h + s(2);
            let act_bot = card.bottom - s(5);
            let del_w = s(28);
            let icon_w = s(36);
            let btn_gap = s(6);

            let mut ax = card.left + pad;
            let btn_edit = if editor_enabled {
                let r = RECT {
                    left: ax,
                    top: act_top,
                    right: ax + icon_w,
                    bottom: act_bot,
                };
                ax = r.right + btn_gap;
                r
            } else {
                RECT::default()
            };
            let btn_copy = RECT {
                left: ax,
                top: act_top,
                right: ax + icon_w,
                bottom: act_bot,
            };
            ax = btn_copy.right + btn_gap;
            let btn_folder = RECT {
                left: ax,
                top: act_top,
                right: ax + icon_w,
                bottom: act_bot,
            };
            let btn_delete = RECT {
                left: card.right - pad - del_w,
                top: act_top,
                right: card.right - pad,
                bottom: act_bot,
            };

            cards.push(HistoryCardLayout {
                entry_idx,
                card,
                title,
                thumb_well,
                btn_edit,
                btn_copy,
                btn_folder,
                btn_delete,
            });

            col += 1;
            if col == 2 {
                col = 0;
                y += card_h + gap_y;
            }
            pos += 1;
        }
        if col != 0 {
            y += card_h + gap_y;
        }
        y += s(4);
    }

    (headers, cards, y)
}

#[derive(Default)]
struct CachedHistoryGrid {
    headers: Vec<HistoryGroupHeader>,
    cards: Vec<HistoryCardLayout>,
    total_h: i32,
    dpi: i32,
    editor_enabled: bool,
    generation: u64,
    filter_epoch: u64,
    valid: bool,
}

#[derive(Clone, Copy)]
struct HistoryScrollbarMetrics {
    track_hit: RECT,
    thumb_draw: RECT,
    thumb_h: i32,
    max_scroll: i32,
}

struct HistoryWindowState {
    cfg: AppConfig,
    layout: HistoryWindowLayout,
    canvas: Canvas,
    history: ScreenshotsHistoryView,
    grid_cache: CachedHistoryGrid,
    hovered: Option<HistoryHitTarget>,
    pressed: Option<HistoryHitTarget>,
    dragging_scrollbar: bool,
    scrollbar_drag_offset: i32,
    selected_paths: HashSet<PathBuf>,
    selection_anchor: Option<usize>,
    drag_pending: Option<(usize, i32, i32)>,
    suppress_open_click: bool,
    tracking_mouse: bool,
    pending_tooltip: Option<(&'static str, RECT)>,
    tooltip_text: Option<&'static str>,
    tooltip_anchor: RECT,
    status_text: String,
    status_kind: StatusKind,
    header_icon_rgba: Vec<u8>,
    header_icon_size: i32,
    owned_icons: Vec<HICON>,
    fonts: UiFonts,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
    cursor_ibeam: HCURSOR,
}

impl HistoryWindowState {
    unsafe fn new(hwnd: HWND, dpi: i32, cfg: AppConfig, owned_icons: Vec<HICON>) -> Self {
        let layout = HistoryWindowLayout::new(dpi);
        let root_dir = cfg.effective_screenshots_dir();
        let history = ScreenshotsHistoryView::open(hwnd, &root_dir);
        let header_icon_size = layout.scale(26).max(16);
        let header_icon_rgba = render_rgba(header_icon_size as u32);
        let fonts = UiFonts::new(dpi);
        Self {
            cfg,
            layout,
            canvas: Canvas::empty(),
            history,
            grid_cache: CachedHistoryGrid::default(),
            hovered: None,
            pressed: None,
            dragging_scrollbar: false,
            scrollbar_drag_offset: 0,
            selected_paths: HashSet::new(),
            selection_anchor: None,
            drag_pending: None,
            suppress_open_click: false,
            tracking_mouse: false,
            pending_tooltip: None,
            tooltip_text: None,
            tooltip_anchor: RECT::default(),
            status_text: String::new(),
            status_kind: StatusKind::Idle,
            header_icon_rgba,
            header_icon_size,
            owned_icons,
            fonts,
            cursor_arrow: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            cursor_hand: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            cursor_ibeam: LoadCursorW(None, IDC_IBEAM).unwrap_or_default(),
        }
    }

    unsafe fn set_status(&mut self, hwnd: HWND, kind: StatusKind, text: impl Into<String>) {
        self.status_kind = kind;
        self.status_text = text.into();
        let _ = KillTimer(hwnd, HISTORY_STATUS_TIMER_ID);
        if kind == StatusKind::Notice && !self.status_text.is_empty() {
            let _ = SetTimer(
                hwnd,
                HISTORY_STATUS_TIMER_ID,
                HISTORY_STATUS_CLEAR_DELAY_MS,
                None,
            );
        }
    }

    unsafe fn apply_dpi(&mut self, new_dpi: i32) {
        let new_dpi = new_dpi.max(96);
        if self.layout.dpi == new_dpi {
            return;
        }
        self.layout = HistoryWindowLayout::new(new_dpi);
        self.header_icon_size = self.layout.scale(26).max(16);
        self.header_icon_rgba = render_rgba(self.header_icon_size as u32);
        self.hovered = None;
        self.pressed = None;
        self.dragging_scrollbar = false;
        self.pending_tooltip = None;
        self.tooltip_text = None;
        self.fonts.recreate(new_dpi);
        self.history.generation = self.history.generation.wrapping_add(1).max(1);
        self.history.cache.clear();
        self.history.bump_scroll_epoch();
    }

    fn ensure_grid_cache(&mut self) {
        let dpi = self.layout.dpi;
        let editor_enabled = self.cfg.enable_image_editor_module;
        let generation = self.history.generation;
        let filter_epoch = self.history.filter_epoch;
        if self.grid_cache.valid
            && self.grid_cache.dpi == dpi
            && self.grid_cache.editor_enabled == editor_enabled
            && self.grid_cache.generation == generation
            && self.grid_cache.filter_epoch == filter_epoch
        {
            return;
        }
        let (headers, cards, total_h) = compute_history_grid(
            &self.history.all_entries,
            &self.history.filtered_indices,
            &self.layout,
            editor_enabled,
        );
        self.grid_cache = CachedHistoryGrid {
            headers,
            cards,
            total_h,
            dpi,
            editor_enabled,
            generation,
            filter_epoch,
            valid: true,
        };
    }

    fn reload_from_disk(&mut self) {
        self.cfg = AppConfig::load_or_default("config.toml");
        let root_dir = self.cfg.effective_screenshots_dir();
        self.history.reload(&root_dir);
        self.prune_selection();
        self.ensure_grid_cache();
        let content_h = self.grid_cache.total_h;
        let vp_h = (self.layout.viewport.bottom - self.layout.viewport.top).max(1);
        self.history.scroll_y = self.history.scroll_y.min((content_h - vp_h).max(0));
    }

    fn clear_selection(&mut self) {
        self.selected_paths.clear();
        self.selection_anchor = None;
    }

    fn prune_selection(&mut self) {
        if self.selected_paths.is_empty() {
            return;
        }
        let existing: HashSet<&PathBuf> =
            self.history.all_entries.iter().map(|e| &e.path).collect();
        self.selected_paths.retain(|p| existing.contains(p));
        if self.selected_paths.is_empty() {
            self.selection_anchor = None;
        }
    }

    fn select_range_in_filtered(&mut self, anchor_idx: usize, target_idx: usize) {
        let a_pos = self
            .history
            .filtered_indices
            .iter()
            .position(|&i| i == anchor_idx);
        let t_pos = self
            .history
            .filtered_indices
            .iter()
            .position(|&i| i == target_idx);
        if let (Some(a), Some(t)) = (a_pos, t_pos) {
            let (lo, hi) = if a <= t { (a, t) } else { (t, a) };
            for &entry_idx in &self.history.filtered_indices[lo..=hi] {
                if let Some(e) = self.history.all_entries.get(entry_idx) {
                    self.selected_paths.insert(e.path.clone());
                }
            }
        } else if let Some(e) = self.history.all_entries.get(target_idx) {
            self.selected_paths.insert(e.path.clone());
        }
    }

    fn selected_existing_paths(&self) -> Vec<PathBuf> {
        self.history
            .all_entries
            .iter()
            .filter(|e| self.selected_paths.contains(&e.path))
            .map(|e| e.path.clone())
            .collect()
    }

    fn card_index_at(&mut self, x: i32, y: i32) -> Option<usize> {
        let vp = self.layout.viewport;
        if !pt_in_rect(vp, x, y) {
            return None;
        }
        self.ensure_grid_cache();
        let dy = vp.top - self.history.scroll_y;
        for c in &self.grid_cache.cards {
            let card_r = shift_rect_y(c.card, dy);
            if card_r.bottom <= vp.top || card_r.top >= vp.bottom {
                continue;
            }
            if pt_in_rect(card_r, x, y) {
                return Some(c.entry_idx);
            }
        }
        None
    }

    fn scrollbar_metrics(&mut self) -> Option<HistoryScrollbarMetrics> {
        self.ensure_grid_cache();
        self.scrollbar_metrics_for_height(self.grid_cache.total_h)
    }

    fn scrollbar_metrics_for_height(&self, total_h: i32) -> Option<HistoryScrollbarMetrics> {
        let vp = self.layout.viewport;
        let vp_h = vp.bottom - vp.top;
        if vp_h <= 0 || total_h <= vp_h {
            return None;
        }
        let s = |px: i32| self.layout.scale(px);
        let max_scroll = (total_h - vp_h).max(1);
        let thumb_h = ((vp_h as f64 / total_h as f64) * vp_h as f64)
            .round()
            .max(s(24) as f64)
            .min(vp_h as f64) as i32;
        let travel = (vp_h - thumb_h).max(1);
        let frac = (self.history.scroll_y as f64 / max_scroll as f64).clamp(0.0, 1.0);
        let thumb_top = vp.top + (travel as f64 * frac).round() as i32;
        let thumb_w = s(6).max(4);
        let track_hit = RECT {
            left: vp.right - s(10),
            top: vp.top,
            right: vp.right,
            bottom: vp.bottom,
        };
        let thumb_draw = RECT {
            left: vp.right - thumb_w,
            top: thumb_top,
            right: vp.right,
            bottom: (thumb_top + thumb_h).min(vp.bottom),
        };
        Some(HistoryScrollbarMetrics {
            track_hit,
            thumb_draw,
            thumb_h,
            max_scroll,
        })
    }

    fn set_scroll_from_thumb_top(&mut self, thumb_top: i32, sb: &HistoryScrollbarMetrics) {
        let vp = self.layout.viewport;
        let vp_h = (vp.bottom - vp.top).max(1);
        let travel = (vp_h - sb.thumb_h).max(1);
        let clamped_top = (thumb_top - vp.top).clamp(0, travel);
        let next_scroll = ((clamped_top as f64 / travel as f64) * sb.max_scroll as f64)
            .round() as i32;
        let next_scroll = next_scroll.clamp(0, sb.max_scroll);
        if next_scroll != self.history.scroll_y {
            self.history.scroll_y = next_scroll;
            self.history.bump_scroll_epoch();
        }
    }

    fn hit_test(&mut self, x: i32, y: i32) -> Option<HistoryHitTarget> {
        if !self.selected_paths.is_empty() && pt_in_rect(self.layout.btn_bulk_delete, x, y) {
            return Some(HistoryHitTarget::BulkDelete);
        }
        if !self.history.search_query.is_empty() && pt_in_rect(self.layout.btn_search_clear, x, y)
        {
            return Some(HistoryHitTarget::SearchClear);
        }
        if pt_in_rect(self.layout.search_box, x, y) {
            return Some(HistoryHitTarget::SearchBox);
        }
        if pt_in_rect(self.layout.btn_refresh, x, y) {
            return Some(HistoryHitTarget::Refresh);
        }
        if pt_in_rect(self.layout.btn_open_dir, x, y) {
            return Some(HistoryHitTarget::OpenFolder);
        }

        self.ensure_grid_cache();
        if let Some(sb) = self.scrollbar_metrics_for_height(self.grid_cache.total_h) {
            if pt_in_rect(sb.track_hit, x, y) {
                return Some(HistoryHitTarget::Scrollbar);
            }
        }

        let vp = self.layout.viewport;
        if pt_in_rect(vp, x, y) {
            let dy = vp.top - self.history.scroll_y;
            let editor_enabled = self.cfg.enable_image_editor_module;
            for c in &self.grid_cache.cards {
                let card_r = shift_rect_y(c.card, dy);
                if card_r.bottom <= vp.top || card_r.top >= vp.bottom {
                    continue;
                }
                if !pt_in_rect(card_r, x, y) {
                    continue;
                }
                if editor_enabled && pt_in_rect(shift_rect_y(c.btn_edit, dy), x, y) {
                    return Some(HistoryHitTarget::CardEdit(c.entry_idx));
                }
                if pt_in_rect(shift_rect_y(c.btn_copy, dy), x, y) {
                    return Some(HistoryHitTarget::CardCopy(c.entry_idx));
                }
                if pt_in_rect(shift_rect_y(c.btn_folder, dy), x, y) {
                    return Some(HistoryHitTarget::CardReveal(c.entry_idx));
                }
                if pt_in_rect(shift_rect_y(c.btn_delete, dy), x, y) {
                    return Some(HistoryHitTarget::CardDelete(c.entry_idx));
                }
                if pt_in_rect(shift_rect_y(c.thumb_well, dy), x, y)
                    || pt_in_rect(shift_rect_y(c.title, dy), x, y)
                {
                    return Some(HistoryHitTarget::CardOpen(c.entry_idx));
                }
            }
        }
        None
    }

    fn tooltip_at(&mut self, x: i32, y: i32) -> Option<(&'static str, RECT)> {
        if !self.history.search_query.is_empty() && pt_in_rect(self.layout.btn_search_clear, x, y)
        {
            return Some(("Очистить поиск", self.layout.btn_search_clear));
        }
        if pt_in_rect(self.layout.btn_refresh, x, y) {
            return Some(("Обновить", self.layout.btn_refresh));
        }
        self.ensure_grid_cache();
        if let Some(sb) = self.scrollbar_metrics_for_height(self.grid_cache.total_h) {
            if pt_in_rect(sb.track_hit, x, y) {
                return None;
            }
        }
        let vp = self.layout.viewport;
        if pt_in_rect(vp, x, y) {
            let dy = vp.top - self.history.scroll_y;
            let editor_enabled = self.cfg.enable_image_editor_module;
            for c in &self.grid_cache.cards {
                let card_r = shift_rect_y(c.card, dy);
                if card_r.bottom <= vp.top || card_r.top >= vp.bottom {
                    continue;
                }
                if !pt_in_rect(card_r, x, y) {
                    continue;
                }
                let btn_edit = shift_rect_y(c.btn_edit, dy);
                if editor_enabled && pt_in_rect(btn_edit, x, y) {
                    return Some(("Открыть в редакторе изображений", btn_edit));
                }
                let btn_copy = shift_rect_y(c.btn_copy, dy);
                if pt_in_rect(btn_copy, x, y) {
                    return Some(("Копировать в буфер обмена", btn_copy));
                }
                let btn_folder = shift_rect_y(c.btn_folder, dy);
                if pt_in_rect(btn_folder, x, y) {
                    return Some(("Показать в Проводнике", btn_folder));
                }
                let btn_delete = shift_rect_y(c.btn_delete, dy);
                if pt_in_rect(btn_delete, x, y) {
                    return Some(("Удалить в Корзину", btn_delete));
                }
                let thumb_well = shift_rect_y(c.thumb_well, dy);
                if pt_in_rect(thumb_well, x, y) {
                    return Some(("Просмотр фото", thumb_well));
                }
            }
        }
        None
    }
}

impl Drop for HistoryWindowState {
    fn drop(&mut self) {
        // SAFETY: Frees non-shared HICON handles owned by this standalone window.
        unsafe {
            for hicon in self.owned_icons.drain(..) {
                if !hicon.0.is_null() {
                    let _ = DestroyIcon(hicon);
                }
            }
        }
    }
}

/// Entry point for the standalone ephemeral Screenshot History window (`Easilith.exe --history`).
/// Opens directly to the searchable screenshot gallery without loading Settings, and exits
/// completely on close so Windows reclaims 100% of thumbnail cache & GDI memory.
pub fn run_history_process() -> windows::core::Result<()> {
    let Some(_instance_guard) = SecuredMutexGuard::acquire("Local\\EasilithHistoryInstanceMutex")
    else {
        unsafe {
            if let Ok(existing) =
                FindWindowW(w!("EasilithScreenshotHistoryWindow"), PCWSTR::null())
            {
                if !existing.0.is_null() && IsWindow(existing).as_bool() {
                    crate::screenshots::focus_existing_history_window(existing);
                }
            }
        }
        return Ok(());
    };

    let initial_cfg = AppConfig::load_or_default("config.toml");

    // SAFETY: Creates the standalone History window and pumps its message loop until WM_QUIT.
    unsafe {
        let hmod = GetModuleHandleW(None)?;
        let hinstance = HINSTANCE(hmod.0);
        let class_name = w!("EasilithScreenshotHistoryWindow");

        let big_dim = GetSystemMetrics(SM_CXICON).max(32);
        let small_dim = GetSystemMetrics(SM_CXSMICON).max(16);

        if !HISTORY_WIN_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let class_icon = load_shared_app_hicon(hinstance, big_dim);
            let class_small_icon = load_shared_app_hicon(hinstance, small_dim);
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(history_wnd_proc),
                hInstance: hinstance,
                hIcon: class_icon,
                hIconSm: class_small_icon,
                hCursor: cursor,
                hbrBackground: HBRUSH::default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        }

        let sys_dpi = {
            let d = GetDpiForSystem();
            if d > 0 {
                d as i32
            } else {
                96
            }
        };
        let init_layout = HistoryWindowLayout::new(sys_dpi);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let ex_style = WS_EX_APPWINDOW;
        let mut win_rect = RECT {
            left: 0,
            top: 0,
            right: init_layout.client_w,
            bottom: init_layout.client_h,
        };
        let _ =
            AdjustWindowRectExForDpi(&mut win_rect, style, false, ex_style, sys_dpi.max(96) as u32);
        let win_w = win_rect.right - win_rect.left;
        let win_h = win_rect.bottom - win_rect.top;

        let work = active_cursor_monitor_work_rect();
        let win_x = ((work.left + work.right - win_w) / 2).clamp(work.left, (work.right - win_w).max(work.left));
        let win_y = ((work.top + work.bottom - win_h) / 2).clamp(work.top, (work.bottom - win_h).max(work.top));

        let title_wide = to_wide("Easilith — История скриншотов");
        let hwnd = CreateWindowExW(
            ex_style,
            class_name,
            PCWSTR(title_wide.as_ptr()),
            style,
            win_x,
            win_y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance,
            None,
        )?;

        let win_dpi = {
            let d = GetDpiForWindow(hwnd);
            if d > 0 {
                d as i32
            } else {
                sys_dpi
            }
        };
        if win_dpi != sys_dpi {
            let dpi_layout = HistoryWindowLayout::new(win_dpi);
            let mut dpi_rect = RECT {
                left: 0,
                top: 0,
                right: dpi_layout.client_w,
                bottom: dpi_layout.client_h,
            };
            let _ = AdjustWindowRectExForDpi(
                &mut dpi_rect,
                style,
                false,
                ex_style,
                win_dpi.max(96) as u32,
            );
            let target_w = dpi_rect.right - dpi_rect.left;
            let target_h = dpi_rect.bottom - dpi_rect.top;
            let cx = ((work.left + work.right - target_w) / 2)
                .clamp(work.left, (work.right - target_w).max(work.left));
            let cy = ((work.top + work.bottom - target_h) / 2)
                .clamp(work.top, (work.bottom - target_h).max(work.top));
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                cx,
                cy,
                target_w,
                target_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        set_window_app_user_model_id(hwnd, "Easilith.App");
        apply_dark_dwm_frame_colors(hwnd, COL_BG, COL_CARD_BORDER);

        let mut owned_icons = Vec::new();
        let (big_icon, big_owned) = load_app_hicon(hinstance, big_dim);
        if !big_icon.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(big_icon.0 as isize),
            );
            if big_owned {
                owned_icons.push(big_icon);
            }
        }
        let (small_icon, small_owned) = load_app_hicon(hinstance, small_dim);
        if !small_icon.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(small_icon.0 as isize),
            );
            if small_owned {
                owned_icons.push(small_icon);
            }
        }

        let state = Box::new(HistoryWindowState::new(
            hwnd,
            win_dpi,
            initial_cfg,
            owned_icons,
        ));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

        crate::screenshots::editor::bring_editor_to_front(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    Ok(())
}

unsafe fn active_cursor_monitor_work_rect() -> RECT {
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_ok() {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_invalid() {
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                return mi.rcWork;
            }
        }
    }
    RECT {
        left: 0,
        top: 0,
        right: GetSystemMetrics(SM_CXSCREEN),
        bottom: GetSystemMetrics(SM_CYSCREEN),
    }
}

unsafe extern "system" fn history_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as i32;
            let new_dpi = if new_dpi > 0 {
                new_dpi
            } else {
                let d = GetDpiForWindow(hwnd);
                if d > 0 {
                    d as i32
                } else {
                    96
                }
            };
            if !state_ptr.is_null() {
                let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                let (had_capture, client_w, client_h) = {
                    let state = &mut *state_ptr;
                    let had_capture = state.dragging_scrollbar || state.pressed.is_some();
                    state.apply_dpi(new_dpi);
                    (had_capture, state.layout.client_w, state.layout.client_h)
                };
                if had_capture {
                    let _ = ReleaseCapture();
                }
                let style =
                    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
                let ex_style = WS_EX_APPWINDOW;
                let mut adj = RECT {
                    left: 0,
                    top: 0,
                    right: client_w,
                    bottom: client_h,
                };
                let _ = AdjustWindowRectExForDpi(
                    &mut adj,
                    style,
                    false,
                    ex_style,
                    new_dpi.max(96) as u32,
                );
                let target_w = adj.right - adj.left;
                let target_h = adj.bottom - adj.top;

                if lparam.0 != 0 {
                    let suggested = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        suggested.left,
                        suggested.top,
                        target_w,
                        target_h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                } else {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        0,
                        0,
                        target_w,
                        target_h,
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !state_ptr.is_null() && !hdc.0.is_null() {
                paint_history_window(hwnd, hdc, &mut *state_ptr);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if !state.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    state.tracking_mouse = true;
                }
                let (x, y) = unpack_lparam_coords(lparam);
                if let Some((drag_idx, sx, sy)) = state.drag_pending {
                    let dx = (x - sx).abs();
                    let dy = (y - sy).abs();
                    let tx = GetSystemMetrics(SM_CXDRAG).max(4);
                    let ty = GetSystemMetrics(SM_CYDRAG).max(4);
                    if dx >= tx || dy >= ty {
                        let drag_paths = if let Some(entry) = state.history.all_entries.get(drag_idx)
                        {
                            if state.selected_paths.contains(&entry.path) {
                                state.selected_existing_paths()
                            } else {
                                vec![entry.path.clone()]
                            }
                        } else {
                            Vec::new()
                        };
                        state.drag_pending = None;
                        state.pressed = None;
                        state.suppress_open_click = false;
                        // Drop `&mut HistoryWindowState` before `ReleaseCapture` / modal OLE `DoDragDrop`.
                        let _ = state;
                        let _ = ReleaseCapture();
                        if !drag_paths.is_empty() {
                            let _ = start_drag_out_files(&drag_paths);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                }
                if state.dragging_scrollbar {
                    let prev_scroll = state.history.scroll_y;
                    let prev_hover = state.hovered;
                    if let Some(sb) = state.scrollbar_metrics() {
                        let desired_top = y - state.scrollbar_drag_offset;
                        state.set_scroll_from_thumb_top(desired_top, &sb);
                    }
                    state.hovered = Some(HistoryHitTarget::Scrollbar);
                    if state.history.scroll_y != prev_scroll || state.hovered != prev_hover {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }

                let mut need_repaint = false;

                let new_hover = state.hit_test(x, y);
                if new_hover != state.hovered {
                    state.hovered = new_hover;
                    need_repaint = true;
                }

                let next_tip = state.tooltip_at(x, y);
                if next_tip != state.pending_tooltip {
                    state.pending_tooltip = next_tip;
                    if state.tooltip_text.take().is_some() {
                        need_repaint = true;
                    }
                    let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                    if next_tip.is_some() {
                        let _ = SetTimer(
                            hwnd,
                            HISTORY_TOOLTIP_TIMER_ID,
                            HISTORY_TOOLTIP_DELAY_MS,
                            None,
                        );
                    }
                }

                if need_repaint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if !state_ptr.is_null() {
                let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                let state = &mut *state_ptr;
                state.tracking_mouse = false;
                state.pending_tooltip = None;
                let changed = state.hovered.take().is_some() | state.tooltip_text.take().is_some();
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if !state_ptr.is_null() && ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                let state = &*state_ptr;
                let cursor = match state.hovered {
                    Some(HistoryHitTarget::SearchBox) => state.cursor_ibeam,
                    Some(_) => state.cursor_hand,
                    None => state.cursor_arrow,
                };
                if !cursor.0.is_null() {
                    SetCursor(cursor);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEWHEEL => {
            if !state_ptr.is_null() {
                let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                let state = &mut *state_ptr;
                if state.dragging_scrollbar {
                    return LRESULT(0);
                }
                state.pending_tooltip = None;
                state.tooltip_text = None;
                let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                state.ensure_grid_cache();
                let content_h = state.grid_cache.total_h;
                let vp_h = (state.layout.viewport.bottom - state.layout.viewport.top).max(1);
                let max_scroll = (content_h - vp_h).max(0);
                let step = state.layout.scale(54);
                let next = if delta < 0 {
                    (state.history.scroll_y + step).min(max_scroll)
                } else {
                    (state.history.scroll_y - step).max(0)
                };
                if next != state.history.scroll_y {
                    state.history.scroll_y = next;
                    state.history.bump_scroll_epoch();
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if !state_ptr.is_null() {
                let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                let needs_capture = {
                    let state = &mut *state_ptr;
                    state.pending_tooltip = None;
                    state.tooltip_text = None;
                    state.drag_pending = None;
                    state.suppress_open_click = false;
                    let (x, y) = unpack_lparam_coords(lparam);
                    let target = state.hit_test(x, y);
                    state.pressed = target;
                    state.hovered = target;
                    state.history.search_focused = matches!(
                        target,
                        Some(HistoryHitTarget::SearchBox | HistoryHitTarget::SearchClear)
                    );
                    match target {
                        Some(HistoryHitTarget::CardOpen(idx)) => {
                            state.drag_pending = Some((idx, x, y));
                            if shift {
                                let anchor = state.selection_anchor.unwrap_or(idx);
                                if !ctrl {
                                    state.selected_paths.clear();
                                }
                                state.select_range_in_filtered(anchor, idx);
                                state.selection_anchor = Some(anchor);
                                state.suppress_open_click = true;
                            } else if ctrl {
                                if let Some(path) =
                                    state.history.all_entries.get(idx).map(|e| e.path.clone())
                                {
                                    if !state.selected_paths.remove(&path) {
                                        state.selected_paths.insert(path);
                                    }
                                    state.selection_anchor = Some(idx);
                                }
                                state.suppress_open_click = true;
                            }
                        }
                        None => {
                            if pt_in_rect(state.layout.viewport, x, y) && !ctrl && !shift {
                                state.clear_selection();
                            }
                        }
                        Some(HistoryHitTarget::Scrollbar) => {
                            if let Some(sb) = state.scrollbar_metrics() {
                                state.dragging_scrollbar = true;
                                if y >= sb.thumb_draw.top && y < sb.thumb_draw.bottom {
                                    state.scrollbar_drag_offset = y - sb.thumb_draw.top;
                                } else {
                                    let desired_top = y - sb.thumb_h / 2;
                                    state.set_scroll_from_thumb_top(desired_top, &sb);
                                    if let Some(updated_sb) = state.scrollbar_metrics() {
                                        state.scrollbar_drag_offset =
                                            (y - updated_sb.thumb_draw.top)
                                                .clamp(0, updated_sb.thumb_h);
                                    } else {
                                        state.scrollbar_drag_offset = sb.thumb_h / 2;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                    target.is_some()
                };
                if needs_capture {
                    SetCapture(hwnd);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if !state_ptr.is_null() {
                let (was_dragging_sb, was_pressed, released_on, suppress_open) = {
                    let state = &mut *state_ptr;
                    let (x, y) = unpack_lparam_coords(lparam);
                    let was_dragging_sb = state.dragging_scrollbar;
                    state.dragging_scrollbar = false;
                    state.drag_pending = None;
                    let suppress_open = state.suppress_open_click;
                    state.suppress_open_click = false;
                    let released_on = state.hit_test(x, y);
                    let was_pressed = state.pressed.take();
                    state.hovered = released_on;
                    (was_dragging_sb, was_pressed, released_on, suppress_open)
                };

                if was_dragging_sb || was_pressed.is_some() {
                    let _ = ReleaseCapture();
                }

                if was_dragging_sb {
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }

                if let Some(target) = was_pressed {
                    if released_on == Some(target) {
                        if let HistoryHitTarget::CardDelete(idx) = target {
                            let target_file = {
                                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA)
                                    as *mut HistoryWindowState;
                                if !fresh_ptr.is_null() {
                                    let state = &*fresh_ptr;
                                    state
                                        .history
                                        .all_entries
                                        .get(idx)
                                        .map(|e| (state.cfg.effective_screenshots_dir(), e.path.clone()))
                                } else {
                                    None
                                }
                            };
                            if let Some((root_dir, path)) = target_file {
                                let outcome =
                                    delete_screenshot_with_fallback(hwnd, &root_dir, &path);
                                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA)
                                    as *mut HistoryWindowState;
                                if !fresh_ptr.is_null() {
                                    apply_history_delete_outcome(hwnd, &mut *fresh_ptr, outcome);
                                }
                            }
                        } else if target == HistoryHitTarget::BulkDelete {
                            let bulk_req = {
                                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA)
                                    as *mut HistoryWindowState;
                                if !fresh_ptr.is_null() {
                                    let state = &*fresh_ptr;
                                    let paths = state.selected_existing_paths();
                                    if paths.is_empty() {
                                        None
                                    } else {
                                        Some((state.cfg.effective_screenshots_dir(), paths))
                                    }
                                } else {
                                    None
                                }
                            };
                            if let Some((root_dir, paths)) = bulk_req {
                                let outcome =
                                    delete_screenshots_bulk_with_fallback(hwnd, &root_dir, &paths);
                                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA)
                                    as *mut HistoryWindowState;
                                if !fresh_ptr.is_null() {
                                    apply_history_bulk_delete_outcome(
                                        hwnd,
                                        &mut *fresh_ptr,
                                        outcome,
                                    );
                                }
                            }
                        } else if matches!(target, HistoryHitTarget::CardOpen(_)) && suppress_open {
                            // Selection already updated on WM_LBUTTONDOWN.
                        } else {
                            let fresh_ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;
                            if !fresh_ptr.is_null() {
                                handle_history_click(hwnd, &mut *fresh_ptr, target);
                            }
                        }
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if !state_ptr.is_null() {
                let (x, y) = unpack_lparam_coords(lparam);
                let path = {
                    let state = &mut *state_ptr;
                    state
                        .card_index_at(x, y)
                        .and_then(|idx| state.history.all_entries.get(idx))
                        .map(|e| e.path.clone())
                };
                if let Some(path) = path {
                    let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                    {
                        let state = &mut *state_ptr;
                        state.pending_tooltip = None;
                        state.tooltip_text = None;
                        state.hovered = None;
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    show_history_context_menu(hwnd, path, x, y);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_APP_HISTORY_THUMB_READY => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if state.history.drain_decoded_thumbs() {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_APP_HISTORY_REFRESH => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                state.reload_from_disk();
                let _ = InvalidateRect(hwnd, None, false);
            }
            if wparam.0 != 0 {
                crate::screenshots::editor::bring_editor_to_front(hwnd);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                let had_drag = state.dragging_scrollbar || state.drag_pending.is_some();
                state.dragging_scrollbar = false;
                state.drag_pending = None;
                state.suppress_open_click = false;
                if state.pressed.take().is_some() || had_drag {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            if !state_ptr.is_null() && (wparam.0 & 0xFFFF) == 0 {
                let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                let state = &mut *state_ptr;
                state.tracking_mouse = false;
                let mut changed = state.hovered.take().is_some()
                    | state.pressed.take().is_some()
                    | state.tooltip_text.take().is_some()
                    | state.dragging_scrollbar
                    | state.drag_pending.take().is_some();
                state.dragging_scrollbar = false;
                state.suppress_open_click = false;
                state.pending_tooltip = None;
                if state.history.search_focused {
                    state.history.search_focused = false;
                    changed = true;
                }
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CHAR => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if state.history.search_focused {
                    if let Some(ch) = char::from_u32(wparam.0 as u32) {
                        if !ch.is_control() && state.history.search_query.chars().count() < 80 {
                            state.history.search_query.push(ch);
                            state.history.rebuild_filter();
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
            if !state_ptr.is_null() {
                let vk = (wparam.0 & 0xFFFF) as u16;
                let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                let state = &mut *state_ptr;

                if ctrl && vk == 0x46 {
                    // Ctrl+F focuses search bar
                    state.history.search_focused = true;
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if vk == VK_F5.0 {
                    state.reload_from_disk();
                    state.set_status(hwnd, StatusKind::Notice, "Список скриншотов обновлён.");
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if state.history.search_focused {
                    if vk == VK_BACK.0 {
                        if ctrl {
                            state.history.search_query.clear();
                        } else {
                            state.history.search_query.pop();
                        }
                        state.history.rebuild_filter();
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if ctrl && vk == 0x56 {
                        if let Some(text) = read_clipboard_text(hwnd) {
                            let mut changed = false;
                            for ch in text.chars() {
                                if !ch.is_control()
                                    && state.history.search_query.chars().count() < 80
                                {
                                    state.history.search_query.push(ch);
                                    changed = true;
                                }
                            }
                            if changed {
                                state.history.rebuild_filter();
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        return LRESULT(0);
                    }
                    if vk == VK_RETURN.0 {
                        state.history.search_focused = false;
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if vk == VK_ESCAPE.0 {
                        if !state.history.search_query.is_empty() {
                            state.history.search_query.clear();
                            state.history.rebuild_filter();
                        } else {
                            state.history.search_focused = false;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                } else if ctrl && vk == 0x41 {
                    // Ctrl+A selects all currently filtered screenshots
                    state.selected_paths.clear();
                    for &entry_idx in &state.history.filtered_indices {
                        if let Some(e) = state.history.all_entries.get(entry_idx) {
                            state.selected_paths.insert(e.path.clone());
                        }
                    }
                    state.selection_anchor = state.history.filtered_indices.first().copied();
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                } else if vk == VK_DELETE.0 && !state.selected_paths.is_empty() {
                    let root_dir = state.cfg.effective_screenshots_dir();
                    let paths = state.selected_existing_paths();
                    // Drop `&mut HistoryWindowState` before modal delete call.
                    let _ = state;
                    if !paths.is_empty() {
                        let outcome = delete_screenshots_bulk_with_fallback(hwnd, &root_dir, &paths);
                        let fresh_ptr =
                            GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;
                        if !fresh_ptr.is_null() {
                            apply_history_bulk_delete_outcome(hwnd, &mut *fresh_ptr, outcome);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    return LRESULT(0);
                } else if vk == VK_ESCAPE.0 {
                    let should_destroy = if !state.selected_paths.is_empty() {
                        state.clear_selection();
                        let _ = InvalidateRect(hwnd, None, false);
                        false
                    } else if !state.history.search_query.is_empty() {
                        state.history.search_query.clear();
                        state.history.rebuild_filter();
                        let _ = InvalidateRect(hwnd, None, false);
                        false
                    } else {
                        true
                    };
                    if should_destroy {
                        // Drop `&mut HistoryWindowState` before `DestroyWindow` synchronously dispatches `WM_DESTROY`.
                        let _ = state;
                        let _ = DestroyWindow(hwnd);
                    }
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            if !state_ptr.is_null() {
                if wparam.0 == HISTORY_TOOLTIP_TIMER_ID {
                    let state = &mut *state_ptr;
                    if state.tooltip_text.is_some() {
                        if !cursor_inside_client_rect(hwnd, state.tooltip_anchor) {
                            let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                            state.pending_tooltip = None;
                            state.tooltip_text = None;
                            state.hovered = None;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    } else if let Some((text, anchor)) = state.pending_tooltip {
                        if cursor_inside_client_rect(hwnd, anchor) {
                            state.tooltip_text = Some(text);
                            state.tooltip_anchor = anchor;
                            let _ = SetTimer(
                                hwnd,
                                HISTORY_TOOLTIP_TIMER_ID,
                                HISTORY_TOOLTIP_WATCH_MS,
                                None,
                            );
                            let _ = InvalidateRect(hwnd, None, false);
                        } else {
                            let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                            state.pending_tooltip = None;
                        }
                    } else {
                        let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                    }
                    return LRESULT(0);
                }

                if wparam.0 == HISTORY_STATUS_TIMER_ID {
                    let _ = KillTimer(hwnd, HISTORY_STATUS_TIMER_ID);
                    let state = &mut *state_ptr;
                    if state.status_kind == StatusKind::Notice {
                        state.status_kind = StatusKind::Idle;
                        state.status_text.clear();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            clear_window_app_user_model_id(hwnd);
            let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
            let _ = KillTimer(hwnd, HISTORY_STATUS_TIMER_ID);
            if !state_ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let state = Box::from_raw(state_ptr);
                drop(state);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}


pub(super) unsafe fn read_clipboard_text(hwnd: HWND) -> Option<String> {
    const CF_UNICODETEXT_FMT: u32 = 13;
    if OpenClipboard(hwnd).is_err() {
        return None;
    }
    let mut out = None;
    if let Ok(handle) = GetClipboardData(CF_UNICODETEXT_FMT) {
        if !handle.0.is_null() {
            let hglobal = HGLOBAL(handle.0);
            let max_units = (GlobalSize(hglobal) / size_of::<u16>()).min(512);
            let ptr = GlobalLock(hglobal) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while len < max_units && *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                out = Some(String::from_utf16_lossy(slice));
                let _ = GlobalUnlock(hglobal);
            }
        }
    }
    let _ = CloseClipboard();
    out
}

