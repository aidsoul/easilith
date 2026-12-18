use super::io::{self, PixelBuffer, PixelSurface};
use super::CapturedFrame;
use crate::ipc;
use crate::monitors::{get_monitor_at_cursor, get_monitor_at_point, get_primary_monitor};
use crate::ui_common::{
    color, create_ui_font, draw_close_x, draw_text_line, pt_in_rect, ui_font_face,
    unpack_lparam_coords, Canvas, OwnedFont, COL_ACCENT, COL_CARD, COL_CARD_BORDER,
    COL_SUCCESS_TEXT, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUNDSMALL, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, InvalidateRect, SelectObject, SetBkMode, SetDIBitsToDevice, BITMAPINFO,
    BITMAPINFOHEADER, DIB_RGB_COLORS, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ADD,
    VK_CONTROL, VK_ESCAPE, VK_MENU, VK_NUMPAD0, VK_OEM_MINUS, VK_OEM_PLUS, VK_SHIFT, VK_SUBTRACT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, GetWindowRect, KillTimer, LoadCursorW, PostQuitMessage,
    RegisterClassW, SetCursor, SetForegroundWindow, SetLayeredWindowAttributes, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_DBLCLKS,
    GWLP_USERDATA, HWND_TOPMOST, IDC_HAND, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE,
    IDC_SIZEWE, LWA_ALPHA, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_SHOW, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCCREATE, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

pub(crate) const PIN_WINDOW_CLASS: PCWSTR = w!("EasilithPinnedScreenshot");

const PIN_COPY_TIMER_ID: usize = 1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const MIN_ZOOM: f32 = 0.10;
const MAX_ZOOM: f32 = 5.00;
const ZOOM_STEP_FACTOR: f32 = 1.12;
const MIN_PIN_EDGE_PX: i32 = 48;
const MAX_PIN_EDGE_PX: i32 = 3840;
const MIN_ALPHA: u8 = 64; // ~25%
const MAX_ALPHA: u8 = 255; // 100%
const ALPHA_STEP: i32 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizeEdge {
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
}

impl ResizeEdge {
    #[inline]
    fn cursor_id(self) -> PCWSTR {
        match self {
            ResizeEdge::NW | ResizeEdge::SE => IDC_SIZENWSE,
            ResizeEdge::NE | ResizeEdge::SW => IDC_SIZENESW,
            ResizeEdge::N | ResizeEdge::S => IDC_SIZENS,
            ResizeEdge::E | ResizeEdge::W => IDC_SIZEWE,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PinDragMode {
    None,
    Move {
        start_cursor: POINT,
        start_win: POINT,
    },
    Resize {
        edge: ResizeEdge,
        start_cursor: POINT,
        start_rect: RECT,
    },
}

static PIN_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

#[inline]
fn s(px: i32, dpi: i32) -> i32 {
    ((px as i64 * dpi.max(96) as i64) + 48) as i32 / 96
}

/// Opens an ephemeral always-on-top pinned window displaying the image at `path`.
/// Blocks until closed (`Esc`, double-click, RMB, or close button), releasing 100% RAM on exit.
pub(crate) fn run_pin_from_path(path: PathBuf) {
    let Some(surface) = io::load_editor_surface(&path) else {
        crate::ui_common::toast::run_toast_blocking(crate::ui_common::toast::toast_error(
            "Не удалось закрепить изображение",
            "Файл скриншота недоступен или повреждён.",
        ));
        return;
    };
    let mon = get_monitor_at_cursor()
        .or_else(get_primary_monitor)
        .map(|m| (m.rc_work, (m.dpi as i32).max(96)))
        .unwrap_or((
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            96,
        ));
    run_pin_window(surface, None, mon.0, mon.1);
}

/// Opens an ephemeral always-on-top pinned window directly from a captured screen fragment,
/// anchored at the exact screen bounds where the fragment was captured.
pub(crate) fn run_pin_from_frame(frame: CapturedFrame) {
    if !frame.is_valid() {
        return;
    }
    let anchor = frame.bounds;
    let cx = (anchor.left + anchor.right) / 2;
    let cy = (anchor.top + anchor.bottom) / 2;
    let mon = get_monitor_at_point(POINT { x: cx, y: cy })
        .or_else(get_monitor_at_cursor)
        .or_else(get_primary_monitor)
        .map(|m| (m.rc_work, (m.dpi as i32).max(96)))
        .unwrap_or((anchor, frame.dpi.max(96)));

    let surface = PixelSurface {
        width: frame.width,
        height: frame.height,
        pixels: PixelBuffer::Bgra32(frame.bgra),
    };
    run_pin_window(surface, Some(anchor), mon.0, mon.1);
}

struct PinState {
    surface: PixelSurface,
    zoom: f32,
    alpha: u8,
    win_w: i32,
    win_h: i32,
    dpi: i32,
    hovered: bool,
    hover_close: bool,
    hover_edge: Option<ResizeEdge>,
    tracking_mouse: bool,
    drag_mode: PinDragMode,
    close_rect: RECT,
    copied_until: Option<Instant>,
    scaled_cache: Vec<u32>,
    scaled_cache_w: i32,
    scaled_cache_h: i32,
    scaled_cache_hq: bool,
    canvas: Canvas,
    font_hud: OwnedFont,
}

impl PinState {
    fn new(surface: PixelSurface, initial_w: i32, initial_h: i32, zoom: f32, dpi: i32) -> Self {
        let mut st = Self {
            surface,
            zoom,
            alpha: MAX_ALPHA,
            win_w: initial_w,
            win_h: initial_h,
            dpi: dpi.max(96),
            hovered: false,
            hover_close: false,
            hover_edge: None,
            tracking_mouse: false,
            drag_mode: PinDragMode::None,
            close_rect: RECT::default(),
            copied_until: None,
            scaled_cache: Vec::new(),
            scaled_cache_w: 0,
            scaled_cache_h: 0,
            scaled_cache_hq: false,
            canvas: Canvas::empty(),
            font_hud: OwnedFont(unsafe { create_ui_font(dpi.max(96), 8, 600, ui_font_face()) }),
        };
        st.update_layout_rects();
        st
    }

    fn update_layout_rects(&mut self) {
        let btn_sz = s(22, self.dpi);
        let pad = s(6, self.dpi);
        self.close_rect = RECT {
            left: (self.win_w - pad - btn_sz).max(pad),
            top: pad,
            right: (self.win_w - pad).max(pad + btn_sz),
            bottom: pad + btn_sz,
        };
    }

    #[inline]
    fn hit_test_close(&self, mx: i32, my: i32) -> bool {
        self.win_w >= s(56, self.dpi)
            && self.win_h >= s(44, self.dpi)
            && pt_in_rect(self.close_rect, mx, my)
    }

    fn hit_test_resize_edge(&self, mx: i32, my: i32) -> Option<ResizeEdge> {
        if mx < 0 || my < 0 || mx >= self.win_w || my >= self.win_h {
            return None;
        }
        if self.hit_test_close(mx, my) {
            return None;
        }
        let w = self.win_w;
        let h = self.win_h;
        let edge = s(7, self.dpi)
            .clamp(5, 14)
            .min((w / 4).max(2))
            .min((h / 4).max(2));
        let corner = s(14, self.dpi)
            .clamp(10, 24)
            .min((w / 3).max(4))
            .min((h / 3).max(4));

        let near_l = mx < corner;
        let near_r = mx >= w - corner;
        let near_t = my < corner;
        let near_b = my >= h - corner;

        if near_l && near_t {
            return Some(ResizeEdge::NW);
        }
        if near_r && near_t {
            return Some(ResizeEdge::NE);
        }
        if near_l && near_b {
            return Some(ResizeEdge::SW);
        }
        if near_r && near_b {
            return Some(ResizeEdge::SE);
        }
        if mx < edge {
            return Some(ResizeEdge::W);
        }
        if mx >= w - edge {
            return Some(ResizeEdge::E);
        }
        if my < edge {
            return Some(ResizeEdge::N);
        }
        if my >= h - edge {
            return Some(ResizeEdge::S);
        }
        None
    }

    #[inline]
    fn is_resizing(&self) -> bool {
        matches!(self.drag_mode, PinDragMode::Resize { .. })
    }

    #[inline]
    fn is_aspect_stretched(&self) -> bool {
        let orig_ratio = self.surface.width.max(1) as f32 / self.surface.height.max(1) as f32;
        let cur_ratio = self.win_w.max(1) as f32 / self.win_h.max(1) as f32;
        ((cur_ratio - orig_ratio) / orig_ratio).abs() > 0.025
    }

    fn ensure_scaled_cache(&mut self) {
        let dst_w = self.win_w.max(1);
        let dst_h = self.win_h.max(1);
        let want_hq = !self.is_resizing();
        if self.scaled_cache_w == dst_w
            && self.scaled_cache_h == dst_h
            && self.scaled_cache.len() == (dst_w as usize) * (dst_h as usize)
            && (!want_hq || self.scaled_cache_hq)
        {
            return;
        }
        self.scaled_cache = if want_hq {
            resample_surface_to_u32(&self.surface, dst_w as u32, dst_h as u32)
        } else {
            resample_surface_fast_u32(&self.surface, dst_w as u32, dst_h as u32)
        };
        self.scaled_cache_w = dst_w;
        self.scaled_cache_h = dst_h;
        self.scaled_cache_hq = want_hq;
    }

    fn apply_zoom(
        &mut self,
        hwnd: HWND,
        next_zoom: f32,
        anchor_cursor: Option<POINT>,
        reset_aspect: bool,
    ) {
        let clamped_zoom = next_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let orig_w = self.surface.width.max(1) as f32;
        let orig_h = self.surface.height.max(1) as f32;

        let (mut new_w, mut new_h) = if reset_aspect || !self.is_aspect_stretched() {
            (
                (orig_w * clamped_zoom).round() as i32,
                (orig_h * clamped_zoom).round() as i32,
            )
        } else {
            let ratio = clamped_zoom / self.zoom.max(MIN_ZOOM);
            (
                (self.win_w as f32 * ratio).round() as i32,
                (self.win_h as f32 * ratio).round() as i32,
            )
        };

        // Enforce min/max window bounds while preserving aspect ratio.
        let max_side = new_w.max(new_h);
        if max_side > MAX_PIN_EDGE_PX {
            let k = MAX_PIN_EDGE_PX as f32 / max_side as f32;
            new_w = ((new_w as f32 * k).round() as i32).max(24);
            new_h = ((new_h as f32 * k).round() as i32).max(24);
        }
        let min_side = new_w.min(new_h);
        if min_side < MIN_PIN_EDGE_PX
            && (orig_w as i32) >= MIN_PIN_EDGE_PX
            && (orig_h as i32) >= MIN_PIN_EDGE_PX
        {
            let k = MIN_PIN_EDGE_PX as f32 / min_side.max(1) as f32;
            new_w = ((new_w as f32 * k).round() as i32).min(MAX_PIN_EDGE_PX);
            new_h = ((new_h as f32 * k).round() as i32).min(MAX_PIN_EDGE_PX);
        }
        new_w = new_w.clamp(24, MAX_PIN_EDGE_PX);
        new_h = new_h.clamp(24, MAX_PIN_EDGE_PX);

        if new_w == self.win_w && new_h == self.win_h {
            return;
        }

        let mut rc = RECT::default();
        unsafe {
            let _ = GetWindowRect(hwnd, &mut rc);
        }
        let old_w = (rc.right - rc.left).max(1);
        let old_h = (rc.bottom - rc.top).max(1);

        let (nx, ny) = if let Some(cur) = anchor_cursor {
            let fx = ((cur.x - rc.left) as f32 / old_w as f32).clamp(0.0, 1.0);
            let fy = ((cur.y - rc.top) as f32 / old_h as f32).clamp(0.0, 1.0);
            (
                cur.x - (fx * new_w as f32).round() as i32,
                cur.y - (fy * new_h as f32).round() as i32,
            )
        } else {
            (
                rc.left + (old_w - new_w) / 2,
                rc.top + (old_h - new_h) / 2,
            )
        };

        self.zoom = (new_w as f32 / orig_w).clamp(MIN_ZOOM, MAX_ZOOM);
        self.win_w = new_w;
        self.win_h = new_h;
        self.update_layout_rects();

        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                nx,
                ny,
                new_w,
                new_h,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    fn apply_drag_resize(
        &mut self,
        hwnd: HWND,
        edge: ResizeEdge,
        start_cursor: POINT,
        start_rect: RECT,
        cur: POINT,
        free_aspect: bool,
    ) {
        let dx = cur.x - start_cursor.x;
        let dy = cur.y - start_cursor.y;
        let start_w = (start_rect.right - start_rect.left).max(1);
        let start_h = (start_rect.bottom - start_rect.top).max(1);
        let orig_w = self.surface.width.max(1) as f32;
        let orig_h = self.surface.height.max(1) as f32;
        let min_edge = MIN_PIN_EDGE_PX.min(self.surface.width.min(self.surface.height).max(24) as i32);

        let (new_w, new_h) = if free_aspect {
            let w = match edge {
                ResizeEdge::E | ResizeEdge::NE | ResizeEdge::SE => {
                    (start_w + dx).clamp(min_edge, MAX_PIN_EDGE_PX)
                }
                ResizeEdge::W | ResizeEdge::NW | ResizeEdge::SW => {
                    (start_w - dx).clamp(min_edge, MAX_PIN_EDGE_PX)
                }
                ResizeEdge::N | ResizeEdge::S => start_w,
            };
            let h = match edge {
                ResizeEdge::S | ResizeEdge::SE | ResizeEdge::SW => {
                    (start_h + dy).clamp(min_edge, MAX_PIN_EDGE_PX)
                }
                ResizeEdge::N | ResizeEdge::NW | ResizeEdge::NE => {
                    (start_h - dy).clamp(min_edge, MAX_PIN_EDGE_PX)
                }
                ResizeEdge::E | ResizeEdge::W => start_h,
            };
            (w, h)
        } else {
            let raw_scale = match edge {
                ResizeEdge::E => (start_w + dx) as f32 / orig_w,
                ResizeEdge::W => (start_w - dx) as f32 / orig_w,
                ResizeEdge::S => (start_h + dy) as f32 / orig_h,
                ResizeEdge::N => (start_h - dy) as f32 / orig_h,
                ResizeEdge::NE | ResizeEdge::NW | ResizeEdge::SE | ResizeEdge::SW => {
                    let sdx = if matches!(edge, ResizeEdge::NE | ResizeEdge::SE) {
                        dx
                    } else {
                        -dx
                    };
                    let sdy = if matches!(edge, ResizeEdge::SE | ResizeEdge::SW) {
                        dy
                    } else {
                        -dy
                    };
                    if (sdx as f32 / orig_w).abs() >= (sdy as f32 / orig_h).abs() {
                        (start_w + sdx) as f32 / orig_w
                    } else {
                        (start_h + sdy) as f32 / orig_h
                    }
                }
            };
            let min_scale = (24.0 / orig_w).max(24.0 / orig_h).max(MIN_ZOOM);
            let max_scale = (MAX_PIN_EDGE_PX as f32 / orig_w)
                .min(MAX_PIN_EDGE_PX as f32 / orig_h)
                .min(MAX_ZOOM);
            let clamped = if min_scale <= max_scale {
                raw_scale.clamp(min_scale, max_scale)
            } else {
                raw_scale.clamp(0.05, MAX_ZOOM)
            };
            (
                ((orig_w * clamped).round() as i32).clamp(24, MAX_PIN_EDGE_PX),
                ((orig_h * clamped).round() as i32).clamp(24, MAX_PIN_EDGE_PX),
            )
        };

        let nx = if matches!(edge, ResizeEdge::W | ResizeEdge::NW | ResizeEdge::SW) {
            start_rect.right - new_w
        } else {
            start_rect.left
        };
        let ny = if matches!(edge, ResizeEdge::N | ResizeEdge::NW | ResizeEdge::NE) {
            start_rect.bottom - new_h
        } else {
            start_rect.top
        };

        let mut cur_rc = RECT::default();
        unsafe {
            let _ = GetWindowRect(hwnd, &mut cur_rc);
        }
        if new_w == self.win_w && new_h == self.win_h && nx == cur_rc.left && ny == cur_rc.top {
            return;
        }

        self.zoom = (new_w as f32 / orig_w).clamp(MIN_ZOOM, MAX_ZOOM);
        self.win_w = new_w;
        self.win_h = new_h;
        self.update_layout_rects();

        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                nx,
                ny,
                new_w,
                new_h,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    fn apply_alpha(&mut self, hwnd: HWND, next_alpha: u8) {
        let clamped = next_alpha.clamp(MIN_ALPHA, MAX_ALPHA);
        if clamped == self.alpha {
            return;
        }
        self.alpha = clamped;
        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), self.alpha, LWA_ALPHA);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }

        let w = self.win_w.max(1);
        let h = self.win_h.max(1);
        let dpi = self.dpi.max(96);

        self.ensure_scaled_cache();
        self.canvas.reset(w, h, color(24, 24, 28));
        let expected = (w as usize) * (h as usize);
        if expected > 0 && self.canvas.pixels.capacity() > expected.saturating_mul(2) {
            self.canvas.pixels.shrink_to_fit();
            ipc::trim_process_working_set();
        }
        if self.scaled_cache.len() == expected && self.canvas.pixels.len() == expected {
            self.canvas.pixels.copy_from_slice(&self.scaled_cache);
        }

        // Crisp 1px border (accent on hover/resize, dark slate at rest) so pinned fragments stay
        // clearly delineated over identically colored backgrounds.
        let resizing = self.is_resizing();
        let border_col = if self.hovered || resizing {
            0xFF00_0000
                | ((COL_ACCENT.0 & 0xFF) << 16)
                | (COL_ACCENT.0 & 0x0000_FF00)
                | ((COL_ACCENT.0 >> 16) & 0xFF)
        } else {
            0xFF00_0000
                | ((COL_CARD_BORDER.0 & 0xFF) << 16)
                | (COL_CARD_BORDER.0 & 0x0000_FF00)
                | ((COL_CARD_BORDER.0 >> 16) & 0xFF)
        };
        let w_u = w as usize;
        for x in 0..w_u {
            self.canvas.pixels[x] = border_col;
            self.canvas.pixels[(h as usize - 1) * w_u + x] = border_col;
        }
        for y in 0..(h as usize) {
            self.canvas.pixels[y * w_u] = border_col;
            self.canvas.pixels[y * w_u + (w_u - 1)] = border_col;
        }

        let show_copied = self
            .copied_until
            .is_some_and(|until| Instant::now() < until);
        if !show_copied {
            self.copied_until = None;
        }

        let mut hud_pill: Option<(RECT, String, COLORREF)> = None;
        if self.hovered || resizing || show_copied {
            let scale_f = dpi as f32 / 96.0;
            // Close pill in top-right when window is large enough
            if w >= s(56, dpi) && h >= s(44, dpi) {
                let bg = if self.hover_close {
                    color(196, 43, 28)
                } else {
                    COL_CARD
                };
                self.canvas
                    .draw_rounded_box(self.close_rect, 5.0 * scale_f, bg, Some((COL_CARD_BORDER, 1.0)));
                let cx = (self.close_rect.left + self.close_rect.right) as f32 * 0.5;
                let cy = (self.close_rect.top + self.close_rect.bottom) as f32 * 0.5;
                let x_col = if self.hover_close {
                    color(255, 255, 255)
                } else {
                    COL_TEXT_PRIMARY
                };
                draw_close_x(&mut self.canvas, cx, cy, scale_f * 0.85, x_col);
            }

            // Subtle bottom-right diagonal corner resize grip indicator
            if w >= s(72, dpi) && h >= s(48, dpi) {
                let grip_col = if resizing || self.hover_edge == Some(ResizeEdge::SE) {
                    COL_ACCENT
                } else {
                    COL_TEXT_SECONDARY
                };
                let grip_argb = 0xFF00_0000
                    | ((grip_col.0 & 0xFF) << 16)
                    | (grip_col.0 & 0x0000_FF00)
                    | ((grip_col.0 >> 16) & 0xFF);
                let pad = s(4, dpi);
                let l1 = s(9, dpi);
                let l2 = s(5, dpi);
                for d in 0..=l1 {
                    let gx = w - pad - d;
                    let gy = h - pad - (l1 - d);
                    if gx > 1 && gy > 1 && gx < w - 1 && gy < h - 1 {
                        self.canvas.pixels[gy as usize * w_u + gx as usize] = grip_argb;
                    }
                }
                for d in 0..=l2 {
                    let gx = w - pad - d;
                    let gy = h - pad - (l2 - d);
                    if gx > 1 && gy > 1 && gx < w - 1 && gy < h - 1 {
                        self.canvas.pixels[gy as usize * w_u + gx as usize] = grip_argb;
                    }
                }
            }

            // Bottom-left compact status pill (live WxH while resizing, zoom % · opacity %, or copied feedback)
            if w >= s(110, dpi) && h >= s(56, dpi) {
                let (label, text_col) = if show_copied {
                    ("Скопировано".to_string(), COL_SUCCESS_TEXT)
                } else if resizing {
                    let zoom_pct = (self.zoom * 100.0).round() as i32;
                    (format!("{} × {} ({}%)", w, h, zoom_pct), COL_TEXT_PRIMARY)
                } else if self.is_aspect_stretched() {
                    let alpha_pct = ((self.alpha as i32) * 100 + 127) / 255;
                    (format!("{}×{} · {}%", w, h, alpha_pct), COL_TEXT_SECONDARY)
                } else {
                    let zoom_pct = (self.zoom * 100.0).round() as i32;
                    let alpha_pct = ((self.alpha as i32) * 100 + 127) / 255;
                    (format!("{}% · {}%", zoom_pct, alpha_pct), COL_TEXT_SECONDARY)
                };
                let pill_h = s(20, dpi);
                let pill_w = ((label.chars().count() as i32) * s(6, dpi) + s(16, dpi))
                    .clamp(s(64, dpi), (w - s(24, dpi)).max(s(64, dpi)));
                let pad = s(6, dpi);
                let pr = RECT {
                    left: pad,
                    top: (h - pad - pill_h).max(pad),
                    right: (pad + pill_w).min(w - pad),
                    bottom: h - pad,
                };
                self.canvas
                    .draw_rounded_box(pr, 5.0 * scale_f, COL_CARD, Some((COL_CARD_BORDER, 1.0)));
                hud_pill = Some((pr, label, text_col));
            }
        }

        let mem_dc = CreateCompatibleDC(hdc);
        if !mem_dc.0.is_null() {
            let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
            if !mem_bmp.0.is_null() {
                let old_bmp = SelectObject(mem_dc, mem_bmp);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h,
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
                    w as u32,
                    h as u32,
                    0,
                    0,
                    0,
                    h as u32,
                    self.canvas.pixels.as_ptr().cast(),
                    &bmi,
                    DIB_RGB_COLORS,
                );

                if let Some((pr, ref label, col)) = hud_pill {
                    SetBkMode(mem_dc, TRANSPARENT);
                    draw_text_line(
                        mem_dc,
                        self.font_hud.0,
                        col,
                        pr,
                        label,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }

                let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(mem_bmp);
            }
            let _ = DeleteDC(mem_dc);
        }

        let _ = EndPaint(hwnd, &ps);
    }
}

fn run_pin_window(
    surface: PixelSurface,
    anchor_rect: Option<RECT>,
    work_rect: RECT,
    dpi: i32,
) {
    if !surface.is_valid() {
        return;
    }

    let work_w = (work_rect.right - work_rect.left).max(320);
    let work_h = (work_rect.bottom - work_rect.top).max(240);

    // Keep initial pinned window within 80% of monitor work area if the image is huge.
    let max_init_w = (work_w * 4 / 5).max(200);
    let max_init_h = (work_h * 4 / 5).max(160);
    let orig_w = surface.width as i32;
    let orig_h = surface.height as i32;
    let init_scale = if orig_w > max_init_w || orig_h > max_init_h {
        (max_init_w as f32 / orig_w as f32).min(max_init_h as f32 / orig_h as f32)
    } else {
        1.0
    };
    let win_w = ((orig_w as f32 * init_scale).round() as i32).clamp(24, MAX_PIN_EDGE_PX);
    let win_h = ((orig_h as f32 * init_scale).round() as i32).clamp(24, MAX_PIN_EDGE_PX);

    let (base_x, base_y) = if let Some(anchor) = anchor_rect {
        let ax = anchor.left.clamp(
            work_rect.left,
            (work_rect.right - win_w).max(work_rect.left),
        );
        let ay = anchor.top.clamp(
            work_rect.top,
            (work_rect.bottom - win_h).max(work_rect.top),
        );
        (ax, ay)
    } else {
        (
            work_rect.left + (work_w - win_w) / 2,
            work_rect.top + (work_h - win_h) / 2,
        )
    };
    let (x, y) = find_non_overlapping_pin_origin(base_x, base_y, win_w, win_h, work_rect, dpi);

    let mut boxed = Box::new(PinState::new(surface, win_w, win_h, init_scale, dpi));
    let state_ptr: *mut PinState = &mut *boxed;

    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            return;
        };
        let hinstance = HINSTANCE(hmod.0);

        if !PIN_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(pin_wnd_proc),
                hInstance: hinstance,
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_SIZEALL).unwrap_or_default(),
                lpszClassName: PIN_WINDOW_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            PIN_WINDOW_CLASS,
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance,
            Some(state_ptr.cast()),
        ) else {
            return;
        };

        let real_dpi = GetDpiForWindow(hwnd) as i32;
        if real_dpi >= 96 && real_dpi != boxed.dpi {
            boxed.dpi = real_dpi;
            boxed.font_hud = OwnedFont(create_ui_font(real_dpi, 8, 600, ui_font_face()));
            boxed.update_layout_rects();
        }

        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), MAX_ALPHA, LWA_ALPHA);
        let corner: u32 = DWMWCP_ROUNDSMALL.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const u32).cast(),
            size_of::<u32>() as u32,
        );

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            win_w,
            win_h,
            SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        ipc::trim_process_working_set();

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    drop(boxed);
    ipc::trim_process_working_set();
}

unsafe extern "system" fn pin_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PinState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) == 1 {
                let state = &*ptr;
                let id = match state.drag_mode {
                    PinDragMode::Resize { edge, .. } => edge.cursor_id(),
                    PinDragMode::Move { .. } => IDC_SIZEALL,
                    PinDragMode::None => {
                        let mut cur = POINT::default();
                        let mut rc = RECT::default();
                        if GetCursorPos(&mut cur).is_ok() && GetWindowRect(hwnd, &mut rc).is_ok() {
                            let mx = cur.x - rc.left;
                            let my = cur.y - rc.top;
                            if state.hit_test_close(mx, my) {
                                IDC_HAND
                            } else if let Some(edge) = state.hit_test_resize_edge(mx, my) {
                                edge.cursor_id()
                            } else {
                                IDC_SIZEALL
                            }
                        } else if state.hover_close {
                            IDC_HAND
                        } else if let Some(edge) = state.hover_edge {
                            edge.cursor_id()
                        } else {
                            IDC_SIZEALL
                        }
                    }
                };
                if let Ok(cur) = LoadCursorW(HINSTANCE::default(), id) {
                    SetCursor(cur);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xFFFF) as i32).max(96);
            let state = &mut *ptr;
            if new_dpi != state.dpi {
                state.dpi = new_dpi;
                state.font_hud = OwnedFont(create_ui_font(new_dpi, 8, 600, ui_font_face()));
                state.update_layout_rects();
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == PIN_COPY_TIMER_ID {
                let _ = KillTimer(hwnd, PIN_COPY_TIMER_ID);
                (*ptr).copied_until = None;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            (&mut *ptr).paint(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let state = &mut *ptr;
            match state.drag_mode {
                PinDragMode::Move {
                    start_cursor,
                    start_win,
                } => {
                    let mut cur = POINT::default();
                    let _ = GetCursorPos(&mut cur);
                    let nx = start_win.x + (cur.x - start_cursor.x);
                    let ny = start_win.y + (cur.y - start_cursor.y);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        nx,
                        ny,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    return LRESULT(0);
                }
                PinDragMode::Resize {
                    edge,
                    start_cursor,
                    start_rect,
                } => {
                    let mut cur = POINT::default();
                    let _ = GetCursorPos(&mut cur);
                    let free_aspect = GetKeyState(VK_SHIFT.0 as i32) < 0;
                    state.apply_drag_resize(hwnd, edge, start_cursor, start_rect, cur, free_aspect);
                    return LRESULT(0);
                }
                PinDragMode::None => {}
            }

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
            let (mx, my) = unpack_lparam_coords(lparam);
            let close_hit = state.hit_test_close(mx, my);
            let edge_hit = if close_hit {
                None
            } else {
                state.hit_test_resize_edge(mx, my)
            };
            let changed =
                !state.hovered || close_hit != state.hover_close || edge_hit != state.hover_edge;
            state.hovered = true;
            state.hover_close = close_hit;
            state.hover_edge = edge_hit;
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let state = &mut *ptr;
            state.hovered = false;
            state.hover_close = false;
            state.hover_edge = None;
            state.tracking_mouse = false;
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (mx, my) = unpack_lparam_coords(lparam);
            let (hit_close, hit_edge) = {
                let state = &*ptr;
                let hc = state.hit_test_close(mx, my);
                let he = if hc {
                    None
                } else {
                    state.hit_test_resize_edge(mx, my)
                };
                (hc, he)
            };
            if hit_close {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }

            // Raise and activate the clicked pin above all other pinned screenshots so multi-pin
            // Z-order and keyboard shortcuts (Esc, Ctrl+C, 0, +/-) always target the clicked pin.
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            let _ = SetForegroundWindow(hwnd);

            let mut cur = POINT::default();
            let _ = GetCursorPos(&mut cur);
            let mut rc = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rc);
            {
                let state = &mut *ptr;
                state.drag_mode = if let Some(edge) = hit_edge {
                    PinDragMode::Resize {
                        edge,
                        start_cursor: cur,
                        start_rect: rc,
                    }
                } else {
                    PinDragMode::Move {
                        start_cursor: cur,
                        start_win: POINT {
                            x: rc.left,
                            y: rc.top,
                        },
                    }
                };
            }
            SetCapture(hwnd);
            if hit_edge.is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let prev_mode = {
                let state = &mut *ptr;
                let m = state.drag_mode;
                state.drag_mode = PinDragMode::None;
                m
            };
            if prev_mode != PinDragMode::None {
                let _ = ReleaseCapture();
            }
            if matches!(prev_mode, PinDragMode::Resize { .. }) {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let prev_mode = {
                let state = &mut *ptr;
                let m = state.drag_mode;
                state.drag_mode = PinDragMode::None;
                m
            };
            if matches!(prev_mode, PinDragMode::Resize { .. }) {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let (mx, my) = unpack_lparam_coords(lparam);
            let on_edge = (&*ptr).hit_test_resize_edge(mx, my).is_some();
            if !on_edge {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16) as i16;
            if delta == 0 {
                return LRESULT(0);
            }
            let ctrl_or_alt = GetKeyState(VK_CONTROL.0 as i32) < 0
                || GetKeyState(VK_MENU.0 as i32) < 0;
            let steps = (delta as f32 / 120.0).clamp(-4.0, 4.0);
            let state = &mut *ptr;
            if ctrl_or_alt {
                let delta_alpha = (steps * ALPHA_STEP as f32).round() as i32;
                let next = (state.alpha as i32 + delta_alpha)
                    .clamp(MIN_ALPHA as i32, MAX_ALPHA as i32) as u8;
                state.apply_alpha(hwnd, next);
            } else {
                let mut cur = POINT::default();
                let _ = GetCursorPos(&mut cur);
                let factor = ZOOM_STEP_FACTOR.powf(steps);
                let next_zoom = state.zoom * factor;
                state.apply_zoom(hwnd, next_zoom, Some(cur), false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            if vk == VK_ESCAPE.0 {
                if shift {
                    let _ = super::close_windows_by_class(PIN_WINDOW_CLASS);
                } else {
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            if ctrl && shift && vk == b'W' as u16 {
                let _ = super::close_windows_by_class(PIN_WINDOW_CLASS);
                return LRESULT(0);
            }
            let state = &mut *ptr;
            if vk == b'0' as u16 || vk == VK_NUMPAD0.0 {
                state.apply_alpha(hwnd, MAX_ALPHA);
                state.apply_zoom(hwnd, 1.0, None, true);
            } else if vk == VK_OEM_PLUS.0 || vk == VK_ADD.0 {
                if ctrl {
                    let next = (state.alpha as i32 + ALPHA_STEP)
                        .clamp(MIN_ALPHA as i32, MAX_ALPHA as i32) as u8;
                    state.apply_alpha(hwnd, next);
                } else {
                    let next_zoom = state.zoom * ZOOM_STEP_FACTOR;
                    state.apply_zoom(hwnd, next_zoom, None, false);
                }
            } else if vk == VK_OEM_MINUS.0 || vk == VK_SUBTRACT.0 {
                if ctrl {
                    let next = (state.alpha as i32 - ALPHA_STEP)
                        .clamp(MIN_ALPHA as i32, MAX_ALPHA as i32) as u8;
                    state.apply_alpha(hwnd, next);
                } else {
                    let next_zoom = state.zoom / ZOOM_STEP_FACTOR;
                    state.apply_zoom(hwnd, next_zoom, None, false);
                }
            } else if ctrl && vk == b'C' as u16 {
                if io::copy_surface_to_clipboard(&state.surface, Some((24, 24, 28)), None) {
                    state.copied_until = Some(Instant::now() + std::time::Duration::from_millis(1500));
                    let _ = SetTimer(hwnd, PIN_COPY_TIMER_ID, 1550, None);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, PIN_COPY_TIMER_ID);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Cascades a newly spawned pinned window if another `EasilithPinnedScreenshot` already sits at
/// nearly the exact same top-left coordinates, so multiple pinned screenshots stay clearly visible.
fn find_non_overlapping_pin_origin(
    base_x: i32,
    base_y: i32,
    win_w: i32,
    win_h: i32,
    work_rect: RECT,
    dpi: i32,
) -> (i32, i32) {
    let mut existing = Vec::new();
    unsafe {
        let mut after = HWND::default();
        for _ in 0..128 {
            let Ok(hwnd) = FindWindowExW(HWND::default(), after, PIN_WINDOW_CLASS, PCWSTR::null())
            else {
                break;
            };
            if hwnd.0.is_null() || hwnd == after {
                break;
            }
            let mut rc = RECT::default();
            if GetWindowRect(hwnd, &mut rc).is_ok() {
                existing.push(POINT {
                    x: rc.left,
                    y: rc.top,
                });
            }
            after = hwnd;
        }
    }
    if existing.is_empty() {
        return (base_x, base_y);
    }

    let step = s(28, dpi).max(16);
    let tol = s(14, dpi).max(8);
    let max_x = (work_rect.right - win_w).max(work_rect.left);
    let max_y = (work_rect.bottom - win_h).max(work_rect.top);
    let span_x = (max_x - work_rect.left).max(1);
    let span_y = (max_y - work_rect.top).max(1);

    let mut x = base_x;
    let mut y = base_y;
    for _ in 0..32 {
        let collides = existing
            .iter()
            .any(|p| (p.x - x).abs() <= tol && (p.y - y).abs() <= tol);
        if !collides {
            break;
        }
        x = work_rect.left + ((x - work_rect.left + step) % span_x);
        y = work_rect.top + ((y - work_rect.top + step) % span_y);
    }
    (x.clamp(work_rect.left, max_x), y.clamp(work_rect.top, max_y))
}

/// Fast nearest-neighbor resampler used strictly during live drag-resize for 120+ FPS smoothness;
/// upgraded to bilinear `resample_surface_to_u32` as soon as the mouse button is released.
fn resample_surface_fast_u32(surface: &PixelSurface, dst_w: u32, dst_h: u32) -> Vec<u32> {
    let dw = dst_w.max(1) as usize;
    let dh = dst_h.max(1) as usize;
    let mut out = vec![0xFF18_181Cu32; dw.saturating_mul(dh)];
    if !surface.is_valid() {
        return out;
    }
    let sw = surface.width as usize;
    let sh = surface.height as usize;
    let bpp = surface.bytes_per_pixel();
    let bytes = surface.as_bytes();

    for y in 0..dh {
        let sy = (y * sh) / dh;
        let src_row = sy * sw * bpp;
        let dst_row = y * dw;
        if bpp == 4 {
            for x in 0..dw {
                let sx = (x * sw) / dw;
                let off = src_row + sx * 4;
                let a = bytes[off + 3] as u32;
                out[dst_row + x] = if a == 255 {
                    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], 0xFF])
                } else {
                    let inv = 255 - a;
                    let b = (bytes[off] as u32 * a + 28 * inv + 127) / 255;
                    let g = (bytes[off + 1] as u32 * a + 24 * inv + 127) / 255;
                    let r = (bytes[off + 2] as u32 * a + 24 * inv + 127) / 255;
                    0xFF00_0000 | (r << 16) | (g << 8) | b
                };
            }
        } else {
            for x in 0..dw {
                let sx = (x * sw) / dw;
                let off = src_row + sx * 3;
                out[dst_row + x] =
                    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], 0xFF]);
            }
        }
    }
    out
}

/// Resamples `surface` (`Bgr24` or `Bgra32`) to packed `0xFFRRGGBB` `Vec<u32>` for top-down DIB display.
fn resample_surface_to_u32(surface: &PixelSurface, dst_w: u32, dst_h: u32) -> Vec<u32> {
    let w = dst_w.max(1) as usize;
    let h = dst_h.max(1) as usize;
    let mut out = vec![0xFF18_181Cu32; w.saturating_mul(h)];
    if !surface.is_valid() {
        return out;
    }

    if let Some(resized) = surface.resize_bilinear(dst_w, dst_h) {
        let bpp = resized.bytes_per_pixel();
        let bytes = resized.as_bytes();
        if bpp == 4 {
            for (src, dst) in bytes.chunks_exact(4).zip(out.iter_mut()) {
                let a = src[3] as u32;
                if a == 255 {
                    *dst = u32::from_le_bytes([src[0], src[1], src[2], 0xFF]);
                } else {
                    let inv = 255 - a;
                    let b = (src[0] as u32 * a + 28 * inv + 127) / 255;
                    let g = (src[1] as u32 * a + 24 * inv + 127) / 255;
                    let r = (src[2] as u32 * a + 24 * inv + 127) / 255;
                    *dst = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                }
            }
        } else {
            for (src, dst) in bytes.chunks_exact(3).zip(out.iter_mut()) {
                *dst = u32::from_le_bytes([src[0], src[1], src[2], 0xFF]);
            }
        }
    }
    out
}
