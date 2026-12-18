use super::layout::{shift_rect_y, HistoryWindowLayout};
use super::state::{cursor_inside_client_rect, StatusKind, UiFonts};
use crate::config::AppConfig;
use crate::icon::render_rgba;
use crate::ipc::SecuredMutexGuard;
use crate::screenshots::history::{
    copy_screenshot_file_to_clipboard, delete_screenshot_with_fallback, open_folder_in_explorer,
    open_screenshot_default, reveal_in_explorer, scan_screenshots_history, DeleteScreenshotOutcome,
    HistoryEntry, ThumbRequest, ThumbnailLoader, WM_APP_HISTORY_REFRESH,
    WM_APP_HISTORY_THUMB_READY,
};
use crate::ui_common::{
    apply_dark_dwm_frame_colors, color, draw_close_x, draw_icon_copy, draw_icon_folder,
    draw_icon_pencil, draw_icon_search, draw_subtle_button_shape, draw_text_line,
    draw_tooltip_overlay, load_app_hicon, load_shared_app_hicon, pt_in_rect, to_wide,
    unpack_lparam_coords, Canvas, COL_ACCENT, COL_BG, COL_BTN_BG, COL_BTN_BORDER,
    COL_BTN_BORDER_HOVER, COL_BTN_PRESS, COL_CARD, COL_CARD_BORDER, COL_DIVIDER, COL_ERROR_TEXT,
    COL_ROW_HOVER, COL_SEGMENT_WELL, COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
    COL_TEXT_SECONDARY,
};
use std::collections::HashMap;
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
    VK_CONTROL, VK_ESCAPE, VK_F5, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect, GetCursorPos, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, IsWindow, KillTimer, LoadCursorW, PostQuitMessage,
    RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, TrackPopupMenu, TranslateMessage, GWLP_USERDATA, HCURSOR, HICON, HTCLIENT,
    ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, IDC_IBEAM, MF_SEPARATOR, MF_STRING, MSG, SM_CXICON,
    SM_CXSCREEN, SM_CXSMICON, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_RBUTTONUP, WM_SETCURSOR, WM_SETICON, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_CLIPCHILDREN,
    WS_EX_APPWINDOW, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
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
                    let d_low = e.date_label.to_lowercase();
                    let t_low = e.time_label.to_lowercase();
                    let matches_all = tokens.iter().all(|tok| {
                        f_low.contains(tok)
                            || p_low.contains(tok)
                            || d_low.contains(tok)
                            || t_low.contains(tok)
                    });
                    matches_all.then_some(idx)
                })
                .collect();
        }
        if reset_scroll {
            self.scroll_y = 0;
        }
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
    let scrollbar_reserve = s(10);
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

/// Zero-allocation content height calculation matching `compute_history_grid` exactly.
fn compute_history_content_height(
    all_entries: &[HistoryEntry],
    filtered_indices: &[usize],
    lay: &HistoryWindowLayout,
) -> i32 {
    let s = |px: i32| lay.scale(px);
    let gap_y = s(10);
    let card_h = s(178);
    let header_h = s(24);
    let mut y = 0i32;

    let mut pos = 0usize;
    while pos < filtered_indices.len() {
        let first_idx = filtered_indices[pos];
        let Some(first_entry) = all_entries.get(first_idx) else {
            pos += 1;
            continue;
        };
        let group_key = first_entry.date_key;
        y += header_h + s(4);

        let mut count = 0i32;
        while pos < filtered_indices.len() {
            let entry_idx = filtered_indices[pos];
            let Some(entry) = all_entries.get(entry_idx) else {
                pos += 1;
                continue;
            };
            if entry.date_key != group_key {
                break;
            }
            count += 1;
            pos += 1;
        }
        let rows = (count + 1) / 2;
        y += rows * (card_h + gap_y);
        y += s(4);
    }

    y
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
    hovered: Option<HistoryHitTarget>,
    pressed: Option<HistoryHitTarget>,
    dragging_scrollbar: bool,
    scrollbar_drag_offset: i32,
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
            hovered: None,
            pressed: None,
            dragging_scrollbar: false,
            scrollbar_drag_offset: 0,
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

    fn reload_from_disk(&mut self) {
        self.cfg = AppConfig::load_or_default("config.toml");
        let root_dir = self.cfg.effective_screenshots_dir();
        self.history.reload(&root_dir);
        let content_h = compute_history_content_height(
            &self.history.all_entries,
            &self.history.filtered_indices,
            &self.layout,
        );
        let vp_h = (self.layout.viewport.bottom - self.layout.viewport.top).max(1);
        self.history.scroll_y = self.history.scroll_y.min((content_h - vp_h).max(0));
    }

    fn card_index_at(&self, x: i32, y: i32) -> Option<usize> {
        let vp = self.layout.viewport;
        if !pt_in_rect(vp, x, y) {
            return None;
        }
        let (_, cards, _) = compute_history_grid(
            &self.history.all_entries,
            &self.history.filtered_indices,
            &self.layout,
            self.cfg.enable_image_editor_module,
        );
        let dy = vp.top - self.history.scroll_y;
        for c in cards {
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

    fn scrollbar_metrics(&self) -> Option<HistoryScrollbarMetrics> {
        let total_h = compute_history_content_height(
            &self.history.all_entries,
            &self.history.filtered_indices,
            &self.layout,
        );
        self.scrollbar_metrics_for_height(total_h)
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

    fn hit_test(&self, x: i32, y: i32) -> Option<HistoryHitTarget> {
        let lay = &self.layout;
        if !self.history.search_query.is_empty() && pt_in_rect(lay.btn_search_clear, x, y) {
            return Some(HistoryHitTarget::SearchClear);
        }
        if pt_in_rect(lay.search_box, x, y) {
            return Some(HistoryHitTarget::SearchBox);
        }
        if pt_in_rect(lay.btn_refresh, x, y) {
            return Some(HistoryHitTarget::Refresh);
        }
        if pt_in_rect(lay.btn_open_dir, x, y) {
            return Some(HistoryHitTarget::OpenFolder);
        }

        if let Some(sb) = self.scrollbar_metrics() {
            if pt_in_rect(sb.track_hit, x, y) {
                return Some(HistoryHitTarget::Scrollbar);
            }
        }

        let vp = lay.viewport;
        if pt_in_rect(vp, x, y) {
            let (_, cards, _) = compute_history_grid(
                &self.history.all_entries,
                &self.history.filtered_indices,
                lay,
                self.cfg.enable_image_editor_module,
            );
            let dy = vp.top - self.history.scroll_y;
            for c in cards {
                let card_r = shift_rect_y(c.card, dy);
                if card_r.bottom <= vp.top || card_r.top >= vp.bottom {
                    continue;
                }
                if !pt_in_rect(card_r, x, y) {
                    continue;
                }
                if self.cfg.enable_image_editor_module
                    && pt_in_rect(shift_rect_y(c.btn_edit, dy), x, y)
                {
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

    fn tooltip_at(&self, x: i32, y: i32) -> Option<(&'static str, RECT)> {
        let lay = &self.layout;
        if !self.history.search_query.is_empty() && pt_in_rect(lay.btn_search_clear, x, y) {
            return Some(("Очистить поиск", lay.btn_search_clear));
        }
        if let Some(sb) = self.scrollbar_metrics() {
            if pt_in_rect(sb.track_hit, x, y) {
                return None;
            }
        }
        let vp = lay.viewport;
        if pt_in_rect(vp, x, y) {
            let (_, cards, _) = compute_history_grid(
                &self.history.all_entries,
                &self.history.filtered_indices,
                lay,
                self.cfg.enable_image_editor_module,
            );
            let dy = vp.top - self.history.scroll_y;
            for c in cards {
                let card_r = shift_rect_y(c.card, dy);
                if card_r.bottom <= vp.top || card_r.top >= vp.bottom {
                    continue;
                }
                if !pt_in_rect(card_r, x, y) {
                    continue;
                }
                let btn_edit = shift_rect_y(c.btn_edit, dy);
                if self.cfg.enable_image_editor_module && pt_in_rect(btn_edit, x, y) {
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
            let wc = WNDCLASSW {
                lpfnWndProc: Some(history_wnd_proc),
                hInstance: hinstance,
                hIcon: class_icon,
                hCursor: cursor,
                hbrBackground: HBRUSH::default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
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
                let content_h = compute_history_content_height(
                    &state.history.all_entries,
                    &state.history.filtered_indices,
                    &state.layout,
                );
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
                let needs_capture = {
                    let state = &mut *state_ptr;
                    state.pending_tooltip = None;
                    state.tooltip_text = None;
                    let (x, y) = unpack_lparam_coords(lparam);
                    let target = state.hit_test(x, y);
                    state.pressed = target;
                    state.hovered = target;
                    state.history.search_focused = matches!(
                        target,
                        Some(HistoryHitTarget::SearchBox | HistoryHitTarget::SearchClear)
                    );
                    if target == Some(HistoryHitTarget::Scrollbar) {
                        if let Some(sb) = state.scrollbar_metrics() {
                            state.dragging_scrollbar = true;
                            if y >= sb.thumb_draw.top && y < sb.thumb_draw.bottom {
                                state.scrollbar_drag_offset = y - sb.thumb_draw.top;
                            } else {
                                let desired_top = y - sb.thumb_h / 2;
                                state.set_scroll_from_thumb_top(desired_top, &sb);
                                if let Some(updated_sb) = state.scrollbar_metrics() {
                                    state.scrollbar_drag_offset =
                                        (y - updated_sb.thumb_draw.top).clamp(0, updated_sb.thumb_h);
                                } else {
                                    state.scrollbar_drag_offset = sb.thumb_h / 2;
                                }
                            }
                        }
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
                let (was_dragging_sb, was_pressed, released_on) = {
                    let state = &mut *state_ptr;
                    let (x, y) = unpack_lparam_coords(lparam);
                    let was_dragging_sb = state.dragging_scrollbar;
                    state.dragging_scrollbar = false;
                    let released_on = state.hit_test(x, y);
                    let was_pressed = state.pressed.take();
                    state.hovered = released_on;
                    (was_dragging_sb, was_pressed, released_on)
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
                    let state = &*state_ptr;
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
                let had_drag = state.dragging_scrollbar;
                state.dragging_scrollbar = false;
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
                    | state.dragging_scrollbar;
                state.dragging_scrollbar = false;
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
                } else if vk == VK_ESCAPE.0 {
                    if !state.history.search_query.is_empty() {
                        state.history.search_query.clear();
                        state.history.rebuild_filter();
                        let _ = InvalidateRect(hwnd, None, false);
                    } else {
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

unsafe fn handle_history_click(
    hwnd: HWND,
    state: &mut HistoryWindowState,
    target: HistoryHitTarget,
) {
    match target {
        HistoryHitTarget::SearchBox => {
            state.history.search_focused = true;
        }
        HistoryHitTarget::SearchClear => {
            state.history.search_query.clear();
            state.history.search_focused = true;
            state.history.rebuild_filter();
        }
        HistoryHitTarget::Refresh => {
            state.reload_from_disk();
            state.set_status(hwnd, StatusKind::Notice, "Список скриншотов обновлён.");
        }
        HistoryHitTarget::OpenFolder => {
            let dir = state.cfg.effective_screenshots_dir();
            open_folder_in_explorer(&dir);
        }
        HistoryHitTarget::CardOpen(idx) => {
            if let Some(entry) = state.history.all_entries.get(idx) {
                crate::image_viewer::spawn_viewer_or_default(entry.path.clone(), &state.cfg);
            }
        }
        HistoryHitTarget::CardEdit(idx) => {
            state.cfg.enable_image_editor_module =
                AppConfig::load_or_default("config.toml").enable_image_editor_module;
            if state.cfg.enable_image_editor_module {
                if let Some(entry) = state.history.all_entries.get(idx) {
                    crate::screenshots::spawn_editor_for_file(
                        entry.path.clone(),
                        state.cfg.clone(),
                    );
                }
            } else {
                state.set_status(
                    hwnd,
                    StatusKind::Notice,
                    "Модуль «Редактор изображений» отключён в настройках.",
                );
            }
        }
        HistoryHitTarget::CardCopy(idx) => {
            if let Some(path) = state
                .history
                .all_entries
                .get(idx)
                .map(|e| e.path.clone())
            {
                if copy_screenshot_file_to_clipboard(&path) {
                    state.set_status(
                        hwnd,
                        StatusKind::Notice,
                        "Скриншот скопирован в буфер обмена.",
                    );
                } else {
                    state.set_status(
                        hwnd,
                        StatusKind::Error,
                        "Не удалось скопировать скриншот.",
                    );
                }
            }
        }
        HistoryHitTarget::CardReveal(idx) => {
            if let Some(entry) = state.history.all_entries.get(idx) {
                reveal_in_explorer(&entry.path);
            }
        }
        HistoryHitTarget::Scrollbar | HistoryHitTarget::CardDelete(_) => {}
    }
}

unsafe fn apply_history_delete_outcome(
    hwnd: HWND,
    state: &mut HistoryWindowState,
    outcome: DeleteScreenshotOutcome,
) {
    match outcome {
        DeleteScreenshotOutcome::MovedToRecycleBin => {
            state.reload_from_disk();
            state.set_status(hwnd, StatusKind::Notice, "Скриншот перемещён в Корзину.");
        }
        DeleteScreenshotOutcome::DeletedPermanently => {
            state.reload_from_disk();
            state.set_status(hwnd, StatusKind::Notice, "Скриншот удалён безвозвратно.");
        }
        DeleteScreenshotOutcome::Canceled => {}
        DeleteScreenshotOutcome::NotAllowed => {
            state.set_status(
                hwnd,
                StatusKind::Error,
                "Удаление доступно только для папки скриншотов.",
            );
        }
        DeleteScreenshotOutcome::Failed => {
            state.set_status(hwnd, StatusKind::Error, "Не удалось удалить файл.");
        }
    }
}

unsafe fn show_history_context_menu(hwnd: HWND, path: PathBuf, client_x: i32, client_y: i32) {
    let Ok(hmenu) = CreatePopupMenu() else {
        return;
    };
    let editor_enabled = {
        let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;
        !fresh_ptr.is_null() && (&*fresh_ptr).cfg.enable_image_editor_module
    };
    let _ = AppendMenuW(hmenu, MF_STRING, 1, w!("Просмотр"));
    if editor_enabled {
        let _ = AppendMenuW(hmenu, MF_STRING, 2, w!("Открыть в редакторе"));
    }
    let _ = AppendMenuW(hmenu, MF_STRING, 3, w!("Открыть внешним приложением"));
    let _ = AppendMenuW(hmenu, MF_STRING, 4, w!("Копировать в буфер обмена"));
    let _ = AppendMenuW(hmenu, MF_STRING, 7, w!("Закрепить на экране"));
    let _ = AppendMenuW(hmenu, MF_STRING, 5, w!("Показать в Проводнике"));
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(hmenu, MF_STRING, 6, w!("Удалить в Корзину"));

    let mut pt = POINT {
        x: client_x,
        y: client_y,
    };
    let _ = ClientToScreen(hwnd, &mut pt);
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        hmenu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(hmenu);

    let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;
    if fresh_ptr.is_null() {
        return;
    }
    if cmd.0 == 6 {
        let root_dir = (&*fresh_ptr).cfg.effective_screenshots_dir();
        let outcome = delete_screenshot_with_fallback(hwnd, &root_dir, &path);
        let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;
        if !fresh_ptr.is_null() {
            apply_history_delete_outcome(hwnd, &mut *fresh_ptr, outcome);
        }
        return;
    }

    let state = &mut *fresh_ptr;

    match cmd.0 {
        1 => crate::image_viewer::spawn_viewer_or_default(path, &state.cfg),
        2 => {
            if state.cfg.enable_image_editor_module {
                crate::screenshots::spawn_editor_for_file(path, state.cfg.clone());
            }
        }
        3 => open_screenshot_default(&path),
        4 => {
            if copy_screenshot_file_to_clipboard(&path) {
                state.set_status(
                    hwnd,
                    StatusKind::Notice,
                    "Скриншот скопирован в буфер обмена.",
                );
            } else {
                state.set_status(hwnd, StatusKind::Error, "Не удалось скопировать скриншот.");
            }
        }
        5 => reveal_in_explorer(&path),
        7 => crate::screenshots::spawn_pin_for_file(path),
        _ => {}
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

fn ensure_visible_history_thumbs(state: &mut HistoryWindowState) {
    let hist = &mut state.history;
    let lay = &state.layout;
    let vp = lay.viewport;
    let vp_h = (vp.bottom - vp.top).max(1);
    let (_, cards, total_h) = compute_history_grid(
        &hist.all_entries,
        &hist.filtered_indices,
        lay,
        state.cfg.enable_image_editor_module,
    );
    let max_scroll = (total_h - vp_h).max(0);
    let clamped_scroll = hist.scroll_y.clamp(0, max_scroll);
    if clamped_scroll != hist.scroll_y {
        hist.scroll_y = clamped_scroll;
        hist.bump_scroll_epoch();
    }

    if hist.synced_epoch == hist.scroll_epoch {
        return;
    }

    let prefetch = lay.scale(200);
    let dy = vp.top - hist.scroll_y;
    let mut requests = Vec::new();
    for card in &cards {
        let card_top = card.card.top + dy;
        let card_bot = card.card.bottom + dy;
        if card_bot < vp.top - prefetch || card_top > vp.bottom + prefetch {
            continue;
        }
        let thumb_w = ((card.thumb_well.right - card.thumb_well.left) - lay.scale(4))
            .clamp(32, 320) as u32;
        let thumb_h = ((card.thumb_well.bottom - card.thumb_well.top) - lay.scale(4))
            .clamp(32, 320) as u32;
        if let Some(entry) = hist.all_entries.get(card.entry_idx) {
            if let Some(cached) = hist.cache.get_mut(&entry.path) {
                hist.use_clock = hist.use_clock.wrapping_add(1);
                cached.last_used = hist.use_clock;
            } else {
                requests.push(ThumbRequest {
                    path: entry.path.clone(),
                    max_w: thumb_w,
                    max_h: thumb_h,
                    generation: hist.generation,
                    scroll_epoch: hist.scroll_epoch,
                });
            }
        }
    }

    if let Some(loader) = hist.loader.as_ref() {
        if requests.is_empty() {
            loader.cancel_pending(hist.scroll_epoch);
        } else {
            loader.sync_desired(requests, hist.scroll_epoch);
        }
    }
    hist.synced_epoch = hist.scroll_epoch;
}

fn clear_canvas_outside_viewport(
    canvas: &mut Canvas,
    vp: RECT,
    bg: windows::Win32::Foundation::COLORREF,
) {
    let r = (bg.0 & 0xFF) as u32;
    let g = ((bg.0 >> 8) & 0xFF) as u32;
    let b = ((bg.0 >> 16) & 0xFF) as u32;
    let packed = 0xFF00_0000 | (r << 16) | (g << 8) | b;
    let w = canvas.width.max(0) as usize;
    let h = canvas.height.max(0) as usize;
    let top_end = vp.top.clamp(0, canvas.height) as usize;
    let bot_start = vp.bottom.clamp(0, canvas.height) as usize;

    if top_end > 0 {
        let end_idx = (top_end * w).min(canvas.pixels.len());
        canvas.pixels[..end_idx].fill(packed);
    }
    if bot_start < h {
        let start_idx = (bot_start * w).min(canvas.pixels.len());
        canvas.pixels[start_idx..].fill(packed);
    }
}

fn blit_thumb_centered(canvas: &mut Canvas, well: RECT, thumb: &CachedThumb) {
    let tw = thumb.width as i32;
    let th = thumb.height as i32;
    if tw <= 0 || th <= 0 || thumb.pixels.len() < (tw as usize).saturating_mul(th as usize) {
        return;
    }
    let well_w = well.right - well.left;
    let well_h = well.bottom - well.top;
    if well_w <= 2 || well_h <= 2 {
        return;
    }

    let dst_x = well.left + (well_w - tw) / 2;
    let dst_y = well.top + (well_h - th) / 2;
    let clip_l = well.left.max(0);
    let clip_t = well.top.max(0);
    let clip_r = well.right.min(canvas.width);
    let clip_b = well.bottom.min(canvas.height);
    if clip_l >= clip_r || clip_t >= clip_b {
        return;
    }

    let stride = canvas.width as usize;
    let src_stride = tw as usize;
    for sy in 0..th {
        let dy = dst_y + sy;
        if dy < clip_t || dy >= clip_b {
            continue;
        }
        let sx_start = (clip_l - dst_x).max(0);
        let sx_end = (clip_r - dst_x).min(tw);
        if sx_start >= sx_end {
            continue;
        }
        let src_off = (sy as usize) * src_stride + (sx_start as usize);
        let dst_off = (dy as usize) * stride + ((dst_x + sx_start) as usize);
        let count = (sx_end - sx_start) as usize;
        canvas.pixels[dst_off..dst_off + count]
            .copy_from_slice(&thumb.pixels[src_off..src_off + count]);
    }
}

unsafe fn paint_history_window(hwnd: HWND, screen_dc: HDC, state: &mut HistoryWindowState) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let width = (client.right - client.left).max(1);
    let height = (client.bottom - client.top).max(1);

    ensure_visible_history_thumbs(state);

    let lay = &state.layout;
    let dpi = lay.dpi;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let border_w = sf(1.0).round().max(1.0);

    // Pass 1: Render scrolled grid first, mask outside viewport, then draw header & toolbar on top.
    let mut canvas = std::mem::replace(&mut state.canvas, Canvas::empty());
    canvas.reset(width, height, COL_BG);

    draw_history_grid_shapes(&mut canvas, state, border_w);
    clear_canvas_outside_viewport(&mut canvas, lay.viewport, COL_BG);

    // Header app icon + divider
    canvas.draw_rgba(
        s(20),
        s(14),
        state.header_icon_size,
        state.header_icon_size,
        &state.header_icon_rgba,
    );
    canvas.draw_hline(s(20), s(540), s(52), COL_DIVIDER);

    // Toolbar: search input + refresh + open folder
    let search_focused = state.history.search_focused;
    let search_hovered = state.hovered == Some(HistoryHitTarget::SearchBox)
        || state.hovered == Some(HistoryHitTarget::SearchClear);
    let has_query = !state.history.search_query.is_empty();
    let search_border = if search_focused {
        COL_ACCENT
    } else if search_hovered {
        COL_BTN_BORDER_HOVER
    } else {
        COL_CARD_BORDER
    };
    canvas.draw_rounded_box(
        lay.search_box,
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((search_border, border_w)),
    );
    draw_icon_search(
        &mut canvas,
        (lay.search_box.left + s(13)) as f32,
        (lay.search_box.top + lay.search_box.bottom) as f32 * 0.5,
        sf(0.92),
        if search_focused {
            COL_ACCENT
        } else {
            COL_TEXT_MUTED
        },
    );
    if has_query {
        let clr = lay.btn_search_clear;
        let clr_hov = state.hovered == Some(HistoryHitTarget::SearchClear);
        let clr_prs = state.pressed == Some(HistoryHitTarget::SearchClear);
        if clr_prs {
            canvas.draw_rounded_box(clr, sf(3.0), COL_BTN_PRESS, None);
        } else if clr_hov {
            canvas.draw_rounded_box(clr, sf(3.0), COL_ROW_HOVER, None);
        }
        draw_close_x(
            &mut canvas,
            (clr.left + clr.right) as f32 * 0.5,
            (clr.top + clr.bottom) as f32 * 0.5,
            sf(0.78),
            if clr_hov || clr_prs {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
        );
    }

    draw_subtle_button_shape(
        &mut canvas,
        lay.btn_refresh,
        sf(4.0),
        border_w,
        state.hovered == Some(HistoryHitTarget::Refresh),
        state.pressed == Some(HistoryHitTarget::Refresh),
    );
    draw_subtle_button_shape(
        &mut canvas,
        lay.btn_open_dir,
        sf(4.0),
        border_w,
        state.hovered == Some(HistoryHitTarget::OpenFolder),
        state.pressed == Some(HistoryHitTarget::OpenFolder),
    );

    // Pass 2: Upload BGRA buffer and draw ClearType text.
    let mem_dc = CreateCompatibleDC(screen_dc);
    if mem_dc.0.is_null() {
        state.canvas = canvas;
        return;
    }
    let mem_bmp = CreateCompatibleBitmap(screen_dc, width, height);
    if mem_bmp.0.is_null() {
        let _ = DeleteDC(mem_dc);
        state.canvas = canvas;
        return;
    }
    let old_bmp = SelectObject(mem_dc, mem_bmp);
    let _ = SetBkMode(mem_dc, TRANSPARENT);

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    let _ = SetDIBitsToDevice(
        mem_dc,
        0,
        0,
        width as u32,
        height as u32,
        0,
        0,
        0,
        height as u32,
        canvas.pixels.as_ptr().cast(),
        &bmi,
        DIB_RGB_COLORS,
    );

    // Header text
    draw_text_line(
        mem_dc,
        state.fonts.title,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(54),
            top: s(10),
            right: s(390),
            bottom: s(30),
        },
        "История скриншотов",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let dir_display = state
        .cfg
        .effective_screenshots_dir()
        .to_string_lossy()
        .into_owned();
    draw_text_line(
        mem_dc,
        state.fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(54),
            top: s(29),
            right: s(390),
            bottom: s(45),
        },
        &dir_display,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS | DT_NOPREFIX,
    );

    let count_label = if state.history.all_entries.is_empty() {
        "Нет снимков".to_string()
    } else if state.history.search_query.trim().is_empty() {
        format!("Снимков: {}", state.history.all_entries.len())
    } else {
        format!(
            "Найдено: {} из {}",
            state.history.filtered_indices.len(),
            state.history.all_entries.len()
        )
    };
    draw_text_line(
        mem_dc,
        state.fonts.small,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(394),
            top: s(14),
            right: s(540),
            bottom: s(38),
        },
        &count_label,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Toolbar + grid text
    draw_history_body_text(mem_dc, state);

    // Status bar text
    if state.status_kind != StatusKind::Idle && !state.status_text.is_empty() {
        let status_col = match state.status_kind {
            StatusKind::Idle => COL_TEXT_MUTED,
            StatusKind::Capturing => COL_ACCENT,
            StatusKind::Notice => COL_TEXT_SECONDARY,
            StatusKind::Error => COL_ERROR_TEXT,
        };
        draw_text_line(
            mem_dc,
            state.fonts.small,
            status_col,
            lay.status_rect,
            &state.status_text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_DIM,
            lay.status_rect,
            "ЛКМ по миниатюре — просмотр · ПКМ — меню · Ctrl+F — поиск · Esc — закрыть",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    // Pass 3: Contextual hover tooltip flyout
    if let Some(tip) = state.tooltip_text {
        draw_tooltip_overlay(
            mem_dc,
            &mut canvas,
            &bmi,
            old_bmp,
            mem_bmp,
            width,
            height,
            state.fonts.small,
            dpi,
            state.tooltip_anchor,
            tip,
        );
    }

    let _ = BitBlt(screen_dc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(mem_bmp);
    let _ = DeleteDC(mem_dc);
    state.canvas = canvas;
}

fn draw_history_grid_shapes(canvas: &mut Canvas, state: &HistoryWindowState, border_w: f32) {
    let hist = &state.history;
    let lay = &state.layout;
    let vp = lay.viewport;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);

    if hist.filtered_indices.is_empty() {
        canvas.draw_rounded_box(
            RECT {
                left: vp.left,
                top: vp.top,
                right: vp.right,
                bottom: vp.top + s(84),
            },
            sf(8.0),
            COL_CARD,
            Some((COL_CARD_BORDER, border_w)),
        );
        return;
    }

    let (_, cards, total_h) = compute_history_grid(
        &hist.all_entries,
        &hist.filtered_indices,
        lay,
        state.cfg.enable_image_editor_module,
    );
    let dy = vp.top - hist.scroll_y;

    for c in &cards {
        let card = shift_rect_y(c.card, dy);
        if card.bottom <= vp.top || card.top >= vp.bottom {
            continue;
        }
        let thumb_well = shift_rect_y(c.thumb_well, dy);
        let btn_edit = shift_rect_y(c.btn_edit, dy);
        let btn_copy = shift_rect_y(c.btn_copy, dy);
        let btn_folder = shift_rect_y(c.btn_folder, dy);
        let btn_delete = shift_rect_y(c.btn_delete, dy);

        let card_hovered = matches!(
            state.hovered,
            Some(
                HistoryHitTarget::CardOpen(i)
                    | HistoryHitTarget::CardEdit(i)
                    | HistoryHitTarget::CardCopy(i)
                    | HistoryHitTarget::CardReveal(i)
                    | HistoryHitTarget::CardDelete(i)
            ) if i == c.entry_idx
        );

        canvas.draw_rounded_box(
            card,
            sf(7.0),
            COL_CARD,
            Some((
                if card_hovered {
                    COL_BTN_BORDER_HOVER
                } else {
                    COL_CARD_BORDER
                },
                border_w,
            )),
        );

        let thumb_hovered = state.hovered == Some(HistoryHitTarget::CardOpen(c.entry_idx));
        canvas.draw_rounded_box(
            thumb_well,
            sf(5.0),
            COL_SEGMENT_WELL,
            Some((
                if thumb_hovered {
                    COL_ACCENT
                } else {
                    COL_CARD_BORDER
                },
                border_w,
            )),
        );

        if let Some(entry) = hist.all_entries.get(c.entry_idx) {
            if let Some(thumb) = hist.cache.get(&entry.path) {
                let inner_well = RECT {
                    left: thumb_well.left + s(2),
                    top: thumb_well.top + s(2),
                    right: thumb_well.right - s(2),
                    bottom: thumb_well.bottom - s(2),
                };
                blit_thumb_centered(canvas, inner_well, thumb);
            }
        }

        if state.cfg.enable_image_editor_module && btn_edit.right > btn_edit.left {
            let edit_hov = state.hovered == Some(HistoryHitTarget::CardEdit(c.entry_idx));
            let edit_prs = state.pressed == Some(HistoryHitTarget::CardEdit(c.entry_idx));
            draw_subtle_button_shape(canvas, btn_edit, sf(4.0), border_w, edit_hov, edit_prs);
            draw_icon_pencil(
                canvas,
                (btn_edit.left + btn_edit.right) as f32 * 0.5,
                (btn_edit.top + btn_edit.bottom) as f32 * 0.5,
                sf(0.92),
                if edit_hov || edit_prs {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_SECONDARY
                },
            );
        }

        let copy_hov = state.hovered == Some(HistoryHitTarget::CardCopy(c.entry_idx));
        let copy_prs = state.pressed == Some(HistoryHitTarget::CardCopy(c.entry_idx));
        draw_subtle_button_shape(canvas, btn_copy, sf(4.0), border_w, copy_hov, copy_prs);
        draw_icon_copy(
            canvas,
            (btn_copy.left + btn_copy.right) as f32 * 0.5,
            (btn_copy.top + btn_copy.bottom) as f32 * 0.5,
            sf(0.92),
            if copy_hov || copy_prs {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            },
        );

        let fold_hov = state.hovered == Some(HistoryHitTarget::CardReveal(c.entry_idx));
        let fold_prs = state.pressed == Some(HistoryHitTarget::CardReveal(c.entry_idx));
        draw_subtle_button_shape(canvas, btn_folder, sf(4.0), border_w, fold_hov, fold_prs);
        draw_icon_folder(
            canvas,
            (btn_folder.left + btn_folder.right) as f32 * 0.5,
            (btn_folder.top + btn_folder.bottom) as f32 * 0.5,
            sf(0.92),
            if fold_hov || fold_prs {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            },
        );

        let del_hov = state.hovered == Some(HistoryHitTarget::CardDelete(c.entry_idx));
        let del_prs = state.pressed == Some(HistoryHitTarget::CardDelete(c.entry_idx));
        let (del_fill, del_border) = if del_prs {
            (color(88, 34, 34), COL_ERROR_TEXT)
        } else if del_hov {
            (color(74, 34, 34), COL_ERROR_TEXT)
        } else {
            (COL_BTN_BG, COL_BTN_BORDER)
        };
        canvas.draw_rounded_box(btn_delete, sf(4.0), del_fill, Some((del_border, border_w)));
        draw_close_x(
            canvas,
            (btn_delete.left + btn_delete.right) as f32 * 0.5,
            (btn_delete.top + btn_delete.bottom) as f32 * 0.5,
            sf(0.85),
            if del_hov || del_prs {
                COL_ERROR_TEXT
            } else {
                COL_TEXT_MUTED
            },
        );
    }

    // Interactive vertical scrollbar when content exceeds viewport height
    if let Some(sb) = state.scrollbar_metrics_for_height(total_h) {
        let sb_active = state.dragging_scrollbar
            || state.hovered == Some(HistoryHitTarget::Scrollbar);
        if sb_active {
            let track_vis = RECT {
                left: sb.thumb_draw.left,
                top: vp.top,
                right: sb.thumb_draw.right,
                bottom: vp.bottom,
            };
            canvas.draw_rounded_box(track_vis, sf(3.0), color(36, 40, 48), None);
        }
        let thumb_col = if state.dragging_scrollbar {
            color(164, 172, 184)
        } else if state.hovered == Some(HistoryHitTarget::Scrollbar) {
            color(132, 140, 152)
        } else {
            color(96, 96, 96)
        };
        canvas.draw_rounded_box(sb.thumb_draw, sf(3.0), thumb_col, None);
    }
}

unsafe fn draw_history_body_text(mem_dc: HDC, state: &HistoryWindowState) {
    let lay = &state.layout;
    let s = |px: i32| lay.scale(px);
    let vp = lay.viewport;
    let hist = &state.history;
    let query = hist.search_query.as_str();

    let search_text_rect = RECT {
        left: lay.search_box.left + s(24),
        top: lay.search_box.top,
        right: if query.is_empty() {
            lay.search_box.right - s(8)
        } else {
            lay.btn_search_clear.left - s(4)
        },
        bottom: lay.search_box.bottom,
    };
    if query.is_empty() {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            if hist.search_focused {
                COL_TEXT_MUTED
            } else {
                COL_TEXT_DIM
            },
            search_text_rect,
            "Поиск по файлу, дате или процессу...",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_PRIMARY,
            search_text_rect,
            query,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    draw_text_line(
        mem_dc,
        state.fonts.small,
        if state.hovered == Some(HistoryHitTarget::Refresh) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        lay.btn_refresh,
        "Обновить",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        state.fonts.small,
        if state.hovered == Some(HistoryHitTarget::OpenFolder) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        lay.btn_open_dir,
        "Открыть папку",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    if hist.all_entries.is_empty() {
        draw_text_line(
            mem_dc,
            state.fonts.body,
            COL_TEXT_MUTED,
            RECT {
                left: vp.left + s(16),
                top: vp.top + s(18),
                right: vp.right - s(16),
                bottom: vp.top + s(44),
            },
            "Скриншоты пока не найдены",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_DIM,
            RECT {
                left: vp.left + s(16),
                top: vp.top + s(44),
                right: vp.right - s(16),
                bottom: vp.top + s(66),
            },
            "Нажмите PrintScreen, чтобы сделать снимок и увидеть его здесь.",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        return;
    }

    if hist.filtered_indices.is_empty() {
        draw_text_line(
            mem_dc,
            state.fonts.body,
            COL_TEXT_MUTED,
            RECT {
                left: vp.left + s(16),
                top: vp.top + s(18),
                right: vp.right - s(16),
                bottom: vp.top + s(44),
            },
            "Ничего не найдено",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_DIM,
            RECT {
                left: vp.left + s(16),
                top: vp.top + s(44),
                right: vp.right - s(16),
                bottom: vp.top + s(66),
            },
            "Измените запрос или нажмите Esc для сброса поиска.",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        return;
    }

    let (headers, cards, _) = compute_history_grid(
        &hist.all_entries,
        &hist.filtered_indices,
        lay,
        state.cfg.enable_image_editor_module,
    );
    let dy = vp.top - hist.scroll_y;

    let saved = SaveDC(mem_dc);
    let _ = IntersectClipRect(mem_dc, vp.left, vp.top, vp.right, vp.bottom);

    for hdr in &headers {
        let r = RECT {
            left: vp.left + s(2),
            top: hdr.y + dy,
            right: vp.right - s(12),
            bottom: hdr.y + hdr.h + dy,
        };
        if r.bottom <= vp.top || r.top >= vp.bottom {
            continue;
        }
        draw_text_line(
            mem_dc,
            state.fonts.section,
            COL_TEXT_SECONDARY,
            r,
            &hdr.label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    for c in &cards {
        let card = shift_rect_y(c.card, dy);
        if card.bottom <= vp.top || card.top >= vp.bottom {
            continue;
        }
        let Some(entry) = hist.all_entries.get(c.entry_idx) else {
            continue;
        };

        let title = shift_rect_y(c.title, dy);
        let thumb_well = shift_rect_y(c.thumb_well, dy);

        let caption = if entry.process_label.is_empty() {
            entry.file_name.clone()
        } else {
            format!("{} · {}", entry.time_label, entry.process_label)
        };
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_PRIMARY,
            title,
            &caption,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        if !hist.cache.contains_key(&entry.path) {
            draw_text_line(
                mem_dc,
                state.fonts.small,
                COL_TEXT_DIM,
                thumb_well,
                "Загрузка…",
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }

    let _ = RestoreDC(mem_dc, saved);
}
