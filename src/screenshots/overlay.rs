use super::io;
use super::window_map::{hit_test_window, WindowSnap};
use super::{set_active_overlay_hwnd, CapturedFrame};
use crate::monitors::enumerate_monitors_fast;
use crate::ui_common::{
    color, create_ui_font, draw_text_line, measure_text_width, ui_font_face, unpack_lparam_coords,
    COL_CARD, COL_MENU_BORDER, COL_SUCCESS_TEXT, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
    COL_TEXT_SECONDARY,
};
use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint,
    GdiFlush, InvalidateRect, SelectObject, SetBkMode, BITMAPINFO, BITMAPINFOHEADER,
    DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBITMAP,
    HDC, HFONT, HGDIOBJ, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId,
    KillTimer, LoadCursorW, PostQuitMessage, RegisterClassW, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, GWLP_USERDATA,
    HCURSOR, HWND_TOPMOST, IDC_CROSS, MSG, SWP_SHOWWINDOW, SW_SHOW, WM_CAPTURECHANGED, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCCREATE, WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

#[link(name = "user32")]
extern "system" {
    fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: i32) -> i32;
}

unsafe fn force_overlay_foreground(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW);
    let _ = ShowWindow(hwnd, SW_SHOW);
    if SetForegroundWindow(hwnd).as_bool() {
        let _ = SetFocus(hwnd);
        return;
    }

    let fg = GetForegroundWindow();
    let cur_tid = GetCurrentThreadId();
    let fg_tid = if !fg.0.is_null() {
        GetWindowThreadProcessId(fg, None)
    } else {
        0
    };
    let attached =
        fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;

    let _ = BringWindowToTop(hwnd);
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(hwnd);

    if attached {
        let _ = AttachThreadInput(fg_tid, cur_tid, 0);
    }
}

#[inline]
const fn colorref_to_argb(c: COLORREF) -> u32 {
    let r = c.0 & 0xFF;
    let g = (c.0 >> 8) & 0xFF;
    let b = (c.0 >> 16) & 0xFF;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

const DRAG_THRESHOLD_PX: i32 = 4;
const OVERLAY_BAND_HEIGHT: i32 = 128;
const COL_BORDER_ACCENT: u32 = 0xFF4C_C2FF;
const COL_BORDER_WINDOW: u32 = 0xFF60_CDFF;
const COL_BORDER_OUTLINE: u32 = 0xFF0A_0E14;
const COL_BADGE_BG: u32 = colorref_to_argb(COL_CARD); // #2B2B2B neutral graphite
const COL_BADGE_BORDER: u32 = colorref_to_argb(COL_MENU_BORDER); // #3D3D3D delicate hairline
const COL_LOUPE_GRID_BG: u32 = 0xFF14_1414; // matches COL_CANVAS_BG
const COL_LOUPE_GRID_BORDER: u32 = 0xFF44_4444;
const COL_LOUPE_SWATCH_BORDER: u32 = 0xFF5A_5A5A;
const COL_RETICLE_OUTER: u32 = 0xFF00_0000;
const COL_RETICLE_INNER: u32 = 0xFFFF_FFFF;
const COL_HINT_DESC: COLORREF = color(138, 138, 138); // #8A8A8A neutral muted hint text
const COL_CROSSHAIR: u32 = 0xFF4C_C2FF;
const LOUPE_GRID_COLS: i32 = 19; // odd count so exact center pixel is highlighted
const LOUPE_GRID_ROWS: i32 = 11; // odd count so exact center pixel is highlighted
const LOUPE_HALF_COLS: i32 = LOUPE_GRID_COLS / 2;
const LOUPE_HALF_ROWS: i32 = LOUPE_GRID_ROWS / 2;
const LOUPE_CARD_ALPHA: u32 = 246;
const TIMER_COPIED_FEEDBACK: usize = 1;
const COPIED_FEEDBACK_MS: u64 = 1600;

static OVERLAY_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

pub(crate) enum OverlayResult {
    Captured {
        frame: CapturedFrame,
        process_stem: String,
        anchor_screen_pt: POINT,
    },
    Cancelled,
}

struct OverlayBackbuffer {
    dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u32,
    width: i32,
    height: i32,
}

impl OverlayBackbuffer {
    unsafe fn new(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let dc = CreateCompatibleDC(HDC::default());
        if dc.0.is_null() {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0, // BI_RGB
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(
            dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            HANDLE::default(),
            0,
        ) else {
            let _ = DeleteDC(dc);
            return None;
        };
        if bitmap.0.is_null() || bits_ptr.is_null() {
            if !bitmap.0.is_null() {
                let _ = DeleteObject(bitmap);
            }
            let _ = DeleteDC(dc);
            return None;
        }
        let old_obj = SelectObject(dc, bitmap);
        Some(Self {
            dc,
            bitmap,
            old_obj,
            bits: bits_ptr.cast::<u32>(),
            width,
            height,
        })
    }

    #[inline]
    unsafe fn pixels_mut(&mut self) -> &mut [u32] {
        std::slice::from_raw_parts_mut(self.bits, (self.width as usize) * (self.height as usize))
    }
}

impl Drop for OverlayBackbuffer {
    fn drop(&mut self) {
        unsafe {
            if !self.dc.0.is_null() {
                if !self.old_obj.0.is_null() {
                    SelectObject(self.dc, self.old_obj);
                }
                if !self.bitmap.0.is_null() {
                    let _ = DeleteObject(self.bitmap);
                }
                let _ = DeleteDC(self.dc);
            }
        }
    }
}

struct OverlayFont(HFONT);

impl OverlayFont {
    fn new(dpi: i32, pt: i32, weight: i32) -> Self {
        Self(unsafe { create_ui_font(dpi, pt, weight, ui_font_face()) })
    }

    fn new_face(dpi: i32, pt: i32, weight: i32, face: PCWSTR) -> Self {
        Self(unsafe { create_ui_font(dpi, pt, weight, face) })
    }
}

impl Drop for OverlayFont {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

struct MonitorRectDpi {
    rect: RECT,
    dpi: i32,
}

struct OverlayState {
    width: i32,
    height: i32,
    bounds: RECT,
    orig_bgra: Vec<u8>,
    windows: Vec<WindowSnap>,
    monitors: Vec<MonitorRectDpi>,
    fallback_fg_stem: String,
    backbuffer: Option<OverlayBackbuffer>,
    font_badge: OverlayFont,
    font_loupe_code: OverlayFont,
    font_loupe_key: OverlayFont,
    font_loupe_small: OverlayFont,
    badge_dpi: i32,
    cursor_cross: HCURSOR,

    mouse_x: i32,
    mouse_y: i32,
    lmb_down: bool,
    press_x: i32,
    press_y: i32,
    dragging: bool,
    hovered_window_idx: Option<usize>,

    show_loupe: bool,
    prefer_rgb_format: bool,
    last_loupe_rect: Option<RECT>,
    color_copied_feedback: Option<(String, Instant)>,

    color_picker_only: bool,
    picked_color: Option<String>,
    committed_rect: Option<RECT>,
    committed_process: String,
    committed_anchor: POINT,
    cancelled: bool,
}

impl OverlayState {
    fn from_frame(
        frozen: CapturedFrame,
        windows: Vec<WindowSnap>,
        fallback_fg_stem: String,
    ) -> Option<Self> {
        if !frozen.is_valid() {
            return None;
        }
        let width = frozen.width as i32;
        let height = frozen.height as i32;
        let bounds = frozen.bounds;
        // Move frozen.bgra directly with zero duplicate full-frame allocation.
        let orig_bgra = frozen.bgra;

        let monitors = enumerate_monitors_fast()
            .into_iter()
            .map(|m| MonitorRectDpi {
                rect: m.rc_monitor,
                dpi: (m.dpi as i32).max(96),
            })
            .collect::<Vec<_>>();

        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let mouse_x = (pt.x - bounds.left).clamp(0, width.saturating_sub(1));
        let mouse_y = (pt.y - bounds.top).clamp(0, height.saturating_sub(1));
        let hovered_window_idx =
            find_hovered_window_index(&windows, bounds.left + mouse_x, bounds.top + mouse_y);

        let primary_dpi = monitors.first().map(|m| m.dpi).unwrap_or(96);
        let backbuffer = unsafe { OverlayBackbuffer::new(width, height.min(OVERLAY_BAND_HEIGHT)) };
        let cursor_cross = unsafe { LoadCursorW(HINSTANCE::default(), IDC_CROSS).unwrap_or_default() };

        Some(Self {
            width,
            height,
            bounds,
            orig_bgra,
            windows,
            monitors,
            fallback_fg_stem,
            backbuffer,
            font_badge: OverlayFont::new(primary_dpi, 10, 600),
            font_loupe_code: OverlayFont::new_face(primary_dpi, 9, 600, w!("Consolas")),
            font_loupe_key: OverlayFont::new(primary_dpi, 8, 600),
            font_loupe_small: OverlayFont::new(primary_dpi, 8, 400),
            badge_dpi: primary_dpi,
            cursor_cross,
            mouse_x,
            mouse_y,
            lmb_down: false,
            press_x: mouse_x,
            press_y: mouse_y,
            dragging: false,
            hovered_window_idx,
            show_loupe: true,
            prefer_rgb_format: false,
            last_loupe_rect: None,
            color_copied_feedback: None,
            color_picker_only: false,
            picked_color: None,
            committed_rect: None,
            committed_process: String::new(),
            committed_anchor: pt,
            cancelled: true,
        })
    }

    #[inline]
    fn sample_rgb(&self, local_x: i32, local_y: i32) -> (u8, u8, u8) {
        if self.width <= 0 || self.height <= 0 {
            return (0, 0, 0);
        }
        let x = local_x.clamp(0, self.width - 1) as usize;
        let y = local_y.clamp(0, self.height - 1) as usize;
        let off = (y * (self.width as usize) + x) * 4;
        if off + 4 <= self.orig_bgra.len() {
            (self.orig_bgra[off + 2], self.orig_bgra[off + 1], self.orig_bgra[off])
        } else {
            (0, 0, 0)
        }
    }

    fn compute_badge_box(
        &self,
        active: Option<(RECT, bool)>,
        mon_r: RECT,
        dpi: i32,
    ) -> Option<(RECT, String)> {
        let (sel, dragging) = active?;
        let hovered_exe = self
            .hovered_window_idx
            .and_then(|i| self.windows.get(i))
            .map(|w| w.exe_stem.as_str())
            .unwrap_or("");
        let sel_w = sel.right - sel.left;
        let sel_h = sel.bottom - sel.top;
        let label = if dragging || hovered_exe.is_empty() {
            format!("{} × {}", sel_w, sel_h)
        } else {
            format!("{} × {}  ·  {}", sel_w, sel_h, hovered_exe)
        };

        let s = |px: i32| ((px * dpi) + 48) / 96;
        let badge_w = ((label.chars().count() as i32) * s(8) + s(20)).clamp(s(84), s(360));
        let badge_h = s(26);
        let pad_edge = s(8);

        let (bx, by) = if dragging {
            let mut x = self.mouse_x + s(16);
            let mut y = self.mouse_y + s(18);
            if x + badge_w > mon_r.right - pad_edge {
                x = (self.mouse_x - badge_w - s(14)).max(mon_r.left + pad_edge);
            }
            if y + badge_h > mon_r.bottom - pad_edge {
                y = (self.mouse_y - badge_h - s(14)).max(mon_r.top + pad_edge);
            }
            (x, y)
        } else {
            let x = sel.left.clamp(
                mon_r.left + pad_edge,
                (mon_r.right - badge_w - pad_edge).max(mon_r.left + pad_edge),
            );
            let y = if sel.top - badge_h - pad_edge >= mon_r.top + s(4) {
                sel.top - badge_h - pad_edge
            } else {
                (sel.top + s(10)).min(mon_r.bottom - badge_h - pad_edge)
            };
            (x, y)
        };

        Some((
            RECT {
                left: bx,
                top: by,
                right: bx + badge_w,
                bottom: by + badge_h,
            },
            label,
        ))
    }

    fn compute_loupe_layout(
        &self,
        mon_r: RECT,
        dpi: i32,
        badge_rect: Option<RECT>,
    ) -> LoupeLayout {
        let s = |px: i32| ((px * dpi) + 48) / 96;
        let cell = s(12).clamp(8, 28);
        let grid_w = cell * LOUPE_GRID_COLS;
        let grid_h = cell * LOUPE_GRID_ROWS;
        let pad = s(10);
        let gap_grid_info = s(9);
        let info_row_h = s(20);
        let gap_info_hint = s(6);
        let hint_row_h = s(16);
        let pad_bottom = s(9);

        let card_w = grid_w + pad * 2;
        let card_h = pad + grid_h + gap_grid_info + info_row_h + gap_info_hint + hint_row_h + pad_bottom;
        let offset = s(22);
        let edge_pad = s(12);
        let shadow_pad = s(16);
        let shadow_offset_y = s(3);

        let mut x = self.mouse_x + offset;
        let mut y = self.mouse_y + offset;
        if x + card_w > mon_r.right - edge_pad {
            x = (self.mouse_x - card_w - offset).max(mon_r.left + edge_pad);
        }
        if y + card_h > mon_r.bottom - edge_pad {
            y = (self.mouse_y - card_h - offset).max(mon_r.top + edge_pad);
        }

        let mut card = RECT {
            left: x,
            top: y,
            right: x + card_w,
            bottom: y + card_h,
        };

        // Avoid overlapping the dragging size badge when both sit near the cursor.
        if let Some(br) = badge_rect {
            if rects_intersect(card, br) {
                let alt_y = br.bottom + s(8);
                if alt_y + card_h <= mon_r.bottom - edge_pad {
                    card.top = alt_y;
                    card.bottom = alt_y + card_h;
                } else {
                    let alt_above = br.top - s(8) - card_h;
                    if alt_above >= mon_r.top + edge_pad {
                        card.top = alt_above;
                        card.bottom = alt_above + card_h;
                    }
                }
            }
        }

        let paint_bounds = RECT {
            left: (card.left - shadow_pad).clamp(0, self.width),
            top: (card.top - shadow_pad).clamp(0, self.height),
            right: (card.right + shadow_pad).clamp(0, self.width),
            bottom: (card.bottom + shadow_pad + shadow_offset_y).clamp(0, self.height),
        };

        let grid_rect = RECT {
            left: card.left + pad,
            top: card.top + pad,
            right: card.right - pad,
            bottom: card.top + pad + grid_h,
        };
        let swatch_sz = s(18);
        let info_top = grid_rect.bottom + gap_grid_info;
        let swatch_top = info_top + (info_row_h - swatch_sz) / 2;
        let swatch_rect = RECT {
            left: card.left + pad,
            top: swatch_top,
            right: card.left + pad + swatch_sz,
            bottom: swatch_top + swatch_sz,
        };
        let code_text_rect = RECT {
            left: swatch_rect.right + s(8),
            top: info_top,
            right: card.right - pad,
            bottom: info_top + info_row_h,
        };
        let coords_text_rect = RECT {
            left: swatch_rect.right + s(8),
            top: info_top,
            right: card.right - pad,
            bottom: info_top + info_row_h,
        };
        let hint_top = info_top + info_row_h + gap_info_hint;
        let hint_text_rect = RECT {
            left: card.left + pad,
            top: hint_top,
            right: card.right - pad,
            bottom: hint_top + hint_row_h,
        };

        LoupeLayout {
            card,
            paint_bounds,
            grid_rect,
            swatch_rect,
            code_text_rect,
            coords_text_rect,
            hint_text_rect,
            cell,
            card_radius: s(8) as f32,
            grid_radius: s(4) as f32,
            swatch_radius: s(4) as f32,
            shadow_scale: (dpi as f32) / 96.0,
            hint_gap_key: s(3),
            hint_gap_dot: s(4),
        }
    }

    fn active_local_rect(&self) -> Option<(RECT, bool)> {
        if self.dragging {
            let x0 = self.press_x.min(self.mouse_x).clamp(0, self.width);
            let y0 = self.press_y.min(self.mouse_y).clamp(0, self.height);
            let x1 = self.press_x.max(self.mouse_x).clamp(0, self.width);
            let y1 = self.press_y.max(self.mouse_y).clamp(0, self.height);
            if x1 > x0 && y1 > y0 {
                return Some((
                    RECT {
                        left: x0,
                        top: y0,
                        right: x1,
                        bottom: y1,
                    },
                    true,
                ));
            }
            return None;
        }
        if let Some(idx) = self.hovered_window_idx {
            if let Some(win) = self.windows.get(idx) {
                let r = RECT {
                    left: (win.rect.left - self.bounds.left).clamp(0, self.width),
                    top: (win.rect.top - self.bounds.top).clamp(0, self.height),
                    right: (win.rect.right - self.bounds.left).clamp(0, self.width),
                    bottom: (win.rect.bottom - self.bounds.top).clamp(0, self.height),
                };
                if r.right > r.left && r.bottom > r.top {
                    return Some((r, false));
                }
            }
        }
        // Default selection on empty desktop: the entire active monitor under the cursor.
        self.monitor_at_local(self.mouse_x, self.mouse_y)
            .and_then(|(r, _)| (r.right > r.left && r.bottom > r.top).then_some((r, false)))
    }

    fn monitor_at_local(&self, local_x: i32, local_y: i32) -> Option<(RECT, i32)> {
        let sx = self.bounds.left + local_x;
        let sy = self.bounds.top + local_y;
        self.monitors
            .iter()
            .find(|m| sx >= m.rect.left && sx < m.rect.right && sy >= m.rect.top && sy < m.rect.bottom)
            .or_else(|| self.monitors.first())
            .map(|m| {
                (
                    RECT {
                        left: (m.rect.left - self.bounds.left).clamp(0, self.width),
                        top: (m.rect.top - self.bounds.top).clamp(0, self.height),
                        right: (m.rect.right - self.bounds.left).clamp(0, self.width),
                        bottom: (m.rect.bottom - self.bounds.top).clamp(0, self.height),
                    },
                    m.dpi,
                )
            })
    }

    fn extract_cropped_frame(&mut self, local_rect: RECT) -> Option<CapturedFrame> {
        let x0 = local_rect.left.clamp(0, self.width) as usize;
        let y0 = local_rect.top.clamp(0, self.height) as usize;
        let x1 = local_rect.right.clamp(0, self.width) as usize;
        let y1 = local_rect.bottom.clamp(0, self.height) as usize;
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let cw = x1 - x0;
        let ch = y1 - y0;
        let src_w = self.width as usize;
        let src_h = self.height as usize;

        let bgra = if x0 == 0 && y0 == 0 && cw == src_w && ch == src_h {
            std::mem::take(&mut self.orig_bgra)
        } else {
            let src_stride = src_w.checked_mul(4)?;
            let dst_stride = cw.checked_mul(4)?;
            let mut out = vec![0u8; dst_stride.checked_mul(ch)?];
            for row in 0..ch {
                let src_off = (y0 + row) * src_stride + x0 * 4;
                let dst_off = row * dst_stride;
                out[dst_off..dst_off + dst_stride]
                    .copy_from_slice(&self.orig_bgra[src_off..src_off + dst_stride]);
            }
            self.orig_bgra = Vec::new();
            out
        };

        let dpi = self
            .monitor_at_local((local_rect.left + local_rect.right) / 2, (local_rect.top + local_rect.bottom) / 2)
            .map(|(_, d)| d)
            .unwrap_or(96);

        Some(CapturedFrame {
            width: cw as u32,
            height: ch as u32,
            bgra,
            bounds: RECT {
                left: self.bounds.left + local_rect.left,
                top: self.bounds.top + local_rect.top,
                right: self.bounds.left + local_rect.right,
                bottom: self.bounds.top + local_rect.bottom,
            },
            dpi,
        })
    }

    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }

        let active = self.active_local_rect();
        let width = self.width;
        let height = self.height;
        let mouse_x = self.mouse_x;
        let mouse_y = self.mouse_y;
        let is_dragging = self.dragging;
        let mon_info = self.monitor_at_local(mouse_x, mouse_y);
        let active_dpi = mon_info
            .map(|(_, d)| d.max(96))
            .unwrap_or_else(|| self.badge_dpi.max(96));
        if active_dpi != self.badge_dpi {
            self.font_badge = OverlayFont::new(active_dpi, 10, 600);
            self.font_loupe_code = OverlayFont::new_face(active_dpi, 9, 600, w!("Consolas"));
            self.font_loupe_key = OverlayFont::new(active_dpi, 8, 600);
            self.font_loupe_small = OverlayFont::new(active_dpi, 8, 400);
            self.badge_dpi = active_dpi;
        }

        let mon_r_effective = mon_info.map(|(r, _)| r).unwrap_or(RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        });

        let badge_box = self.compute_badge_box(active, mon_r_effective, active_dpi);

        // Expire transient copy toast feedback after 1.6 s.
        if let Some((_, until)) = &self.color_copied_feedback {
            if Instant::now() >= *until {
                self.color_copied_feedback = None;
            }
        }

        let loupe_data = if self.show_loupe {
            let layout = self.compute_loupe_layout(
                mon_r_effective,
                active_dpi,
                badge_box.as_ref().map(|(r, _)| *r),
            );
            let (r, g, b) = self.sample_rgb(mouse_x, mouse_y);
            let color_str = if self.prefer_rgb_format {
                format!("rgb({}, {}, {})", r, g, b)
            } else {
                format!("#{:02X}{:02X}{:02X}", r, g, b)
            };
            let coords_str = format!("{}, {}", mouse_x, mouse_y);
            let copied_label = self
                .color_copied_feedback
                .as_ref()
                .map(|(copied, _)| format!("Скопировано: {}", copied));
            self.last_loupe_rect = Some(layout.paint_bounds);
            Some((layout, (r, g, b), color_str, coords_str, copied_label))
        } else {
            self.last_loupe_rect = None;
            None
        };

        let paint_y0 = if ps.rcPaint.bottom > ps.rcPaint.top {
            ps.rcPaint.top.clamp(0, height)
        } else {
            0
        };
        let paint_y1 = if ps.rcPaint.bottom > ps.rcPaint.top {
            ps.rcPaint.bottom.clamp(paint_y0, height)
        } else {
            height
        };

        if let Some(bb) = self.backbuffer.as_mut() {
            let band_cap = bb.height.max(1);
            let w_usize = width.max(0) as usize;
            let src_stride = w_usize.saturating_mul(4);
            let expected_bytes = src_stride.saturating_mul(height.max(0) as usize);

            if self.orig_bgra.len() == expected_bytes && w_usize > 0 {
                let mut band_y0 = paint_y0;
                while band_y0 < paint_y1 {
                    let band_h = (paint_y1 - band_y0).min(band_cap);
                    let band_y1 = band_y0 + band_h;
                    let band_pixels_len = w_usize.saturating_mul(band_h as usize);
                    let dst_all = bb.pixels_mut();
                    if dst_all.len() < band_pixels_len {
                        break;
                    }
                    let dst = &mut dst_all[..band_pixels_len];

                    // Step 1: Fast inline dim of outside area, crisp 1:1 copy inside active rect.
                    if self.color_picker_only {
                        for y in band_y0..band_y1 {
                            let local_y = (y - band_y0) as usize;
                            let row_off = local_y * w_usize;
                            let src_byte_off = (y as usize) * src_stride;
                            let src_row =
                                &self.orig_bgra[src_byte_off..src_byte_off + src_stride];
                            let dst_row = &mut dst[row_off..row_off + w_usize];
                            copy_row_bgra_u32(src_row, dst_row);
                        }
                        if let Some((mon_r, _)) = mon_info {
                            draw_crosshair_guides_band(
                                dst, width, band_y0, band_h, mouse_x, mouse_y, mon_r,
                            );
                        }
                    } else {
                        match active {
                            Some((sel, _)) => {
                                let sy0 = sel.top.clamp(0, height);
                                let sy1 = sel.bottom.clamp(0, height);
                                let sx0 = sel.left.clamp(0, width) as usize;
                                let sx1 = sel.right.clamp(0, width) as usize;

                                for y in band_y0..band_y1 {
                                    let local_y = (y - band_y0) as usize;
                                    let row_off = local_y * w_usize;
                                    let src_byte_off = (y as usize) * src_stride;
                                    let src_row =
                                        &self.orig_bgra[src_byte_off..src_byte_off + src_stride];
                                    let dst_row = &mut dst[row_off..row_off + w_usize];
                                    if y < sy0 || y >= sy1 {
                                        dim_row_fast(src_row, dst_row);
                                    } else {
                                        if sx0 > 0 {
                                            dim_row_fast(&src_row[..sx0 * 4], &mut dst_row[..sx0]);
                                        }
                                        if sx1 > sx0 {
                                            copy_row_bgra_u32(
                                                &src_row[sx0 * 4..sx1 * 4],
                                                &mut dst_row[sx0..sx1],
                                            );
                                        }
                                        if sx1 < w_usize {
                                            dim_row_fast(&src_row[sx1 * 4..], &mut dst_row[sx1..]);
                                        }
                                    }
                                }
                            }
                            None => {
                                for y in band_y0..band_y1 {
                                    let local_y = (y - band_y0) as usize;
                                    let row_off = local_y * w_usize;
                                    let src_byte_off = (y as usize) * src_stride;
                                    let src_row =
                                        &self.orig_bgra[src_byte_off..src_byte_off + src_stride];
                                    let dst_row = &mut dst[row_off..row_off + w_usize];
                                    dim_row_fast(src_row, dst_row);
                                }
                            }
                        }

                        // Step 2: Subtle full-monitor crosshair guides when dragging or over empty desktop.
                        if is_dragging || self.hovered_window_idx.is_none() {
                            if let Some((mon_r, _)) = mon_info {
                                draw_crosshair_guides_band(
                                    dst, width, band_y0, band_h, mouse_x, mouse_y, mon_r,
                                );
                            }
                        }
                    }

                    // Step 3: Draw ShareX-style frame around active window, active monitor, or dragged region.
                    if let Some((sel, dragging)) = active.filter(|_| !self.color_picker_only) {
                        let border_col = if dragging {
                            COL_BORDER_ACCENT
                        } else {
                            COL_BORDER_WINDOW
                        };
                        draw_selection_border_band(
                            dst,
                            width,
                            height,
                            band_y0,
                            band_h,
                            sel,
                            border_col,
                            !dragging,
                        );
                    }

                    // Step 4: CPU-rendered HUD surfaces (badge pill + pixel magnifier loupe) before GDI text.
                    if let Some((br, _)) = badge_box {
                        if br.bottom > band_y0 && br.top < band_y1 {
                            draw_pill_box_band(
                                dst,
                                width,
                                band_y0,
                                band_h,
                                br,
                                COL_BADGE_BG,
                                COL_BADGE_BORDER,
                            );
                        }
                    }

                    if let Some((ref layout, swatch_rgb, _, _, _)) = loupe_data {
                        if layout.paint_bounds.bottom > band_y0 && layout.paint_bounds.top < band_y1
                        {
                            draw_loupe_band(
                                dst,
                                width,
                                height,
                                band_y0,
                                band_h,
                                &self.orig_bgra,
                                mouse_x,
                                mouse_y,
                                layout,
                                swatch_rgb,
                            );
                        }
                    }

                    // Step 5: GDI text overlays (borrow of `bb.pixels_mut()` ended above).
                    if let Some((br, ref text)) = badge_box {
                        if br.bottom > band_y0 && br.top < band_y1 {
                            let pad_x = ((8 * active_dpi) + 48) / 96;
                            SetBkMode(bb.dc, TRANSPARENT);
                            draw_text_line(
                                bb.dc,
                                self.font_badge.0,
                                COL_TEXT_PRIMARY,
                                RECT {
                                    left: br.left + pad_x,
                                    top: br.top - band_y0,
                                    right: br.right - pad_x,
                                    bottom: br.bottom - band_y0,
                                },
                                text,
                                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                            );
                        }
                    }

                    if let Some((
                        ref layout,
                        _,
                        ref color_str,
                        ref coords_str,
                        ref copied_label,
                    )) = loupe_data
                    {
                        if layout.card.bottom > band_y0 && layout.card.top < band_y1 {
                            SetBkMode(bb.dc, TRANSPARENT);
                            if layout.code_text_rect.bottom > band_y0
                                && layout.code_text_rect.top < band_y1
                            {
                                draw_text_line(
                                    bb.dc,
                                    self.font_loupe_code.0,
                                    COL_TEXT_PRIMARY,
                                    RECT {
                                        left: layout.code_text_rect.left,
                                        top: layout.code_text_rect.top - band_y0,
                                        right: layout.code_text_rect.right,
                                        bottom: layout.code_text_rect.bottom - band_y0,
                                    },
                                    color_str,
                                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                                );
                                draw_text_line(
                                    bb.dc,
                                    self.font_loupe_small.0,
                                    COL_TEXT_MUTED,
                                    RECT {
                                        left: layout.coords_text_rect.left,
                                        top: layout.coords_text_rect.top - band_y0,
                                        right: layout.coords_text_rect.right,
                                        bottom: layout.coords_text_rect.bottom - band_y0,
                                    },
                                    coords_str,
                                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                                );
                            }
                            if layout.hint_text_rect.bottom > band_y0
                                && layout.hint_text_rect.top < band_y1
                            {
                                let hint_rect = RECT {
                                    left: layout.hint_text_rect.left,
                                    top: layout.hint_text_rect.top - band_y0,
                                    right: layout.hint_text_rect.right,
                                    bottom: layout.hint_text_rect.bottom - band_y0,
                                };
                                if let Some(ref copied) = copied_label {
                                    draw_text_line(
                                        bb.dc,
                                        self.font_loupe_small.0,
                                        COL_SUCCESS_TEXT,
                                        hint_rect,
                                        copied,
                                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                                    );
                                } else if self.color_picker_only {
                                    draw_loupe_hint_segments(
                                        bb.dc,
                                        self.font_loupe_key.0,
                                        self.font_loupe_small.0,
                                        hint_rect,
                                        layout.hint_gap_key,
                                        layout.hint_gap_dot,
                                        &[
                                            ("ЛКМ/Enter", true),
                                            ("копировать", false),
                                            ("·", false),
                                            ("Tab", true),
                                            ("формат", false),
                                            ("·", false),
                                            ("Esc", true),
                                        ],
                                    );
                                } else {
                                    draw_loupe_hint_segments(
                                        bb.dc,
                                        self.font_loupe_key.0,
                                        self.font_loupe_small.0,
                                        hint_rect,
                                        layout.hint_gap_key,
                                        layout.hint_gap_dot,
                                        &[
                                            ("C", true),
                                            ("копировать", false),
                                            ("·", false),
                                            ("Tab", true),
                                            ("формат", false),
                                            ("·", false),
                                            ("L", true),
                                            ("лупа", false),
                                        ],
                                    );
                                }
                            }
                        }
                    }

                    let _ = BitBlt(hdc, 0, band_y0, width, band_h, bb.dc, 0, 0, SRCCOPY);
                    let _ = GdiFlush();
                    band_y0 = band_y1;
                }
            }
        }

        let _ = EndPaint(hwnd, &ps);
    }
}

/// Runs the fullscreen ShareX-style selection overlay over the frozen virtual desktop frame.
/// Blocks until the user clicks a window, drags a region, or cancels via `Esc` / `RMB`.
/// Frees the full-screen pixel buffers and destroys all GDI resources before returning.
pub(crate) fn run_selection_overlay(
    frozen_frame: CapturedFrame,
    windows: Vec<WindowSnap>,
    fallback_fg_stem: String,
) -> OverlayResult {
    let Some(state) = OverlayState::from_frame(frozen_frame, windows, fallback_fg_stem) else {
        return OverlayResult::Cancelled;
    };

    let x = state.bounds.left;
    let y = state.bounds.top;
    let w = state.width;
    let h = state.height;

    let mut state = unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            return OverlayResult::Cancelled;
        };
        let hinstance = HINSTANCE(hmod.0);
        let class_name = w!("EasilithRegionOverlay");

        if !OVERLAY_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinstance,
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_CROSS).unwrap_or_default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let state_ptr = Box::into_raw(Box::new(RefCell::new(state)));
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            HWND::default(),
            None,
            hinstance,
            Some(state_ptr.cast()),
        ) else {
            drop(Box::from_raw(state_ptr));
            return OverlayResult::Cancelled;
        };

        set_active_overlay_hwnd(hwnd.0 as isize);
        force_overlay_foreground(hwnd, x, y, w, h);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        set_active_overlay_hwnd(0);
        Box::from_raw(state_ptr).into_inner()
    };

    // Release backbuffer GDI handles immediately before cropping and returning.
    state.backbuffer = None;

    if state.cancelled {
        return OverlayResult::Cancelled;
    }

    let Some(local_rect) = state.committed_rect else {
        return OverlayResult::Cancelled;
    };
    let Some(cropped) = state.extract_cropped_frame(local_rect) else {
        return OverlayResult::Cancelled;
    };

    OverlayResult::Captured {
        frame: cropped,
        process_stem: state.committed_process.clone(),
        anchor_screen_pt: state.committed_anchor,
    }
}

/// Runs the standalone fullscreen Color Picker overlay reusing the loupe/sampling pipeline.
/// Copies the selected pixel color (`HEX` or `RGB`) to clipboard and returns it, or `None` on cancel.
pub(crate) fn run_color_picker_overlay(frozen_frame: CapturedFrame) -> Option<String> {
    let mut state = OverlayState::from_frame(frozen_frame, Vec::new(), String::new())?;
    state.color_picker_only = true;
    state.show_loupe = true;

    let x = state.bounds.left;
    let y = state.bounds.top;
    let w = state.width;
    let h = state.height;

    let mut state = unsafe {
        let hmod = GetModuleHandleW(None).ok()?;
        let hinstance = HINSTANCE(hmod.0);
        let class_name = w!("EasilithRegionOverlay");

        if !OVERLAY_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinstance,
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_CROSS).unwrap_or_default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let state_ptr = Box::into_raw(Box::new(RefCell::new(state)));
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            HWND::default(),
            None,
            hinstance,
            Some(state_ptr.cast()),
        ) else {
            drop(Box::from_raw(state_ptr));
            return None;
        };

        set_active_overlay_hwnd(hwnd.0 as isize);
        force_overlay_foreground(hwnd, x, y, w, h);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        set_active_overlay_hwnd(0);
        Box::from_raw(state_ptr).into_inner()
    };

    state.backbuffer = None;
    if state.cancelled {
        None
    } else {
        state.picked_color.clone()
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<OverlayState>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state_cell = &*ptr;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            let cursor = state_cell
                .try_borrow()
                .map(|s| s.cursor_cross)
                .unwrap_or_default();
            if !cursor.0.is_null() {
                windows::Win32::UI::WindowsAndMessaging::SetCursor(cursor);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_PAINT => {
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                state.paint(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (full_repaint, dirty_rects) = if let Ok(mut state) = state_cell.try_borrow_mut() {
                let (mx, my) = unpack_lparam_coords(lparam);
                state.mouse_x = mx.clamp(0, state.width.saturating_sub(1));
                state.mouse_y = my.clamp(0, state.height.saturating_sub(1));

                if state.lmb_down {
                    if !state.dragging
                        && ((state.mouse_x - state.press_x).abs() > DRAG_THRESHOLD_PX
                            || (state.mouse_y - state.press_y).abs() > DRAG_THRESHOLD_PX)
                    {
                        state.dragging = true;
                    }
                    (true, (None, None))
                } else {
                    let new_hover = find_hovered_window_index(
                        &state.windows,
                        state.bounds.left + state.mouse_x,
                        state.bounds.top + state.mouse_y,
                    );
                    if new_hover != state.hovered_window_idx || new_hover.is_none() {
                        state.hovered_window_idx = new_hover;
                        (true, (None, None))
                    } else if state.show_loupe {
                        // Dirty-rect invalidation for smooth loupe tracking without repainting the full 4K desktop.
                        let inflate = |r: RECT, w: i32, h: i32| RECT {
                            left: (r.left - 1).clamp(0, w),
                            top: (r.top - 1).clamp(0, h),
                            right: (r.right + 1).clamp(0, w),
                            bottom: (r.bottom + 1).clamp(0, h),
                        };
                        let dirty_old = state
                            .last_loupe_rect
                            .map(|old_r| inflate(old_r, state.width, state.height));
                        let mon_info = state.monitor_at_local(state.mouse_x, state.mouse_y);
                        let (mon_r, dpi) = mon_info.unwrap_or((
                            RECT {
                                left: 0,
                                top: 0,
                                right: state.width,
                                bottom: state.height,
                            },
                            state.badge_dpi.max(96),
                        ));
                        let badge_rect = state
                            .compute_badge_box(state.active_local_rect(), mon_r, dpi)
                            .map(|(r, _)| r);
                        let next_r = state.compute_loupe_layout(mon_r, dpi, badge_rect).paint_bounds;
                        let dirty_next = Some(inflate(next_r, state.width, state.height));
                        (false, (dirty_old, dirty_next))
                    } else {
                        (false, (None, None))
                    }
                }
            } else {
                (false, (None, None))
            };
            if full_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            } else {
                if let Some(r) = dirty_rects.0 {
                    let _ = InvalidateRect(hwnd, Some(&r), false);
                }
                if let Some(r) = dirty_rects.1 {
                    let _ = InvalidateRect(hwnd, Some(&r), false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (copy_text, should_capture) = if let Ok(mut state) = state_cell.try_borrow_mut() {
                let (mx, my) = unpack_lparam_coords(lparam);
                state.mouse_x = mx.clamp(0, state.width.saturating_sub(1));
                state.mouse_y = my.clamp(0, state.height.saturating_sub(1));
                if state.color_picker_only {
                    let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                    let (r, g, b) = state.sample_rgb(state.mouse_x, state.mouse_y);
                    let use_rgb = state.prefer_rgb_format ^ shift;
                    let text = if use_rgb {
                        format!("rgb({}, {}, {})", r, g, b)
                    } else {
                        format!("#{:02X}{:02X}{:02X}", r, g, b)
                    };
                    (Some(text), false)
                } else {
                    state.press_x = state.mouse_x;
                    state.press_y = state.mouse_y;
                    state.lmb_down = true;
                    state.dragging = false;
                    (None, true)
                }
            } else {
                (None, false)
            };
            if let Some(text) = copy_text {
                if io::copy_text_to_clipboard(&text) {
                    let ptr_now =
                        GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<OverlayState>;
                    if !ptr_now.is_null() {
                        if let Ok(mut state) = (*ptr_now).try_borrow_mut() {
                            state.picked_color = Some(text);
                            state.cancelled = false;
                        }
                    }
                }
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            if should_capture {
                SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let had_press = state_cell
                .try_borrow_mut()
                .ok()
                .map(|mut state| {
                    if state.lmb_down {
                        state.lmb_down = false;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !had_press {
                return LRESULT(0);
            }
            let _ = ReleaseCapture();

            let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<OverlayState>;
            if ptr_now.is_null() {
                return LRESULT(0);
            }
            let (should_destroy, need_repaint) =
                if let Ok(mut state) = (*ptr_now).try_borrow_mut() {
                    if state.color_picker_only {
                        (false, false)
                    } else {
                    let (mx, my) = unpack_lparam_coords(lparam);
                    state.mouse_x = mx.clamp(0, state.width.saturating_sub(1));
                    state.mouse_y = my.clamp(0, state.height.saturating_sub(1));

                    if state.dragging {
                        let x0 = state.press_x.min(state.mouse_x).clamp(0, state.width);
                        let y0 = state.press_y.min(state.mouse_y).clamp(0, state.height);
                        let x1 = state.press_x.max(state.mouse_x).clamp(0, state.width);
                        let y1 = state.press_y.max(state.mouse_y).clamp(0, state.height);
                        if (x1 - x0) >= 2 && (y1 - y0) >= 2 {
                            let cx_screen = state.bounds.left + (x0 + x1) / 2;
                            let cy_screen = state.bounds.top + (y0 + y1) / 2;
                            let px_screen = state.bounds.left + state.press_x;
                            let py_screen = state.bounds.top + state.press_y;
                            let proc_stem = hit_test_window(&state.windows, cx_screen, cy_screen)
                                .or_else(|| hit_test_window(&state.windows, px_screen, py_screen))
                                .map(|w| w.exe_stem.clone())
                                .unwrap_or_else(|| state.fallback_fg_stem.clone());

                            state.committed_rect = Some(RECT {
                                left: x0,
                                top: y0,
                                right: x1,
                                bottom: y1,
                            });
                            state.committed_process = proc_stem;
                            state.committed_anchor = POINT {
                                x: cx_screen,
                                y: cy_screen,
                            };
                            state.cancelled = false;
                            (true, false)
                        } else {
                            state.dragging = false;
                            (false, true)
                        }
                    } else {
                        // Single click without drag: capture hovered window (or cursor monitor on empty desktop).
                        let screen_x = state.bounds.left + state.mouse_x;
                        let screen_y = state.bounds.top + state.mouse_y;
                        if let Some((win_rect, win_exe_stem)) =
                            hit_test_window(&state.windows, screen_x, screen_y)
                                .map(|win| (win.rect, win.exe_stem.clone()))
                        {
                            let local = RECT {
                                left: (win_rect.left - state.bounds.left).clamp(0, state.width),
                                top: (win_rect.top - state.bounds.top).clamp(0, state.height),
                                right: (win_rect.right - state.bounds.left).clamp(0, state.width),
                                bottom: (win_rect.bottom - state.bounds.top).clamp(0, state.height),
                            };
                            if (local.right - local.left) >= 2 && (local.bottom - local.top) >= 2 {
                                state.committed_rect = Some(local);
                                state.committed_process = win_exe_stem;
                                state.committed_anchor = POINT {
                                    x: screen_x,
                                    y: screen_y,
                                };
                                state.cancelled = false;
                                (true, false)
                            } else {
                                (false, false)
                            }
                        } else if let Some((mon_local, _)) =
                            state.monitor_at_local(state.mouse_x, state.mouse_y)
                        {
                            if (mon_local.right - mon_local.left) >= 2
                                && (mon_local.bottom - mon_local.top) >= 2
                            {
                                state.committed_rect = Some(mon_local);
                                state.committed_process = "unknown".into();
                                state.committed_anchor = POINT {
                                    x: screen_x,
                                    y: screen_y,
                                };
                                state.cancelled = false;
                                (true, false)
                            } else {
                                (false, false)
                            }
                        } else {
                            (false, false)
                        }
                    }
                    }
                } else {
                    (false, false)
                };
            if should_destroy {
                let _ = DestroyWindow(hwnd);
            } else if need_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let release_capture = state_cell
                .try_borrow_mut()
                .ok()
                .map(|mut state| {
                    state.cancelled = true;
                    if state.lmb_down {
                        state.lmb_down = false;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if release_capture {
                let _ = ReleaseCapture();
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                let release_capture = state_cell
                    .try_borrow_mut()
                    .ok()
                    .map(|mut state| {
                        state.cancelled = true;
                        if state.lmb_down {
                            state.lmb_down = false;
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if release_capture {
                    let _ = ReleaseCapture();
                }
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            let mut copy_req: Option<(String, bool)> = None;
            let need_repaint = if let Ok(mut state) = state_cell.try_borrow_mut() {
                let is_repeat = (lparam.0 & (1 << 30)) != 0;
                if vk == b'C' as u16 || (state.color_picker_only && vk == 0x0D /* VK_RETURN */) {
                    let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                    let (r, g, b) = state.sample_rgb(state.mouse_x, state.mouse_y);
                    let use_rgb = state.prefer_rgb_format ^ shift;
                    let text = if use_rgb {
                        format!("rgb({}, {}, {})", r, g, b)
                    } else {
                        format!("#{:02X}{:02X}{:02X}", r, g, b)
                    };
                    copy_req = Some((text, state.color_picker_only));
                    false
                } else if vk == VK_TAB.0 && !is_repeat {
                    state.prefer_rgb_format = !state.prefer_rgb_format;
                    true
                } else if vk == b'L' as u16 && !state.color_picker_only && !is_repeat {
                    state.show_loupe = !state.show_loupe;
                    true
                } else {
                    false
                }
            } else {
                false
            };

            if let Some((text, picker_only)) = copy_req {
                if io::copy_text_to_clipboard(&text) {
                    let ptr_now =
                        GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<OverlayState>;
                    if !ptr_now.is_null() {
                        let (should_destroy, repaint_after) =
                            if let Ok(mut state) = (*ptr_now).try_borrow_mut() {
                                if picker_only {
                                    state.picked_color = Some(text);
                                    state.cancelled = false;
                                    (true, false)
                                } else {
                                    state.color_copied_feedback = Some((
                                        text,
                                        Instant::now() + Duration::from_millis(COPIED_FEEDBACK_MS),
                                    ));
                                    state.show_loupe = true;
                                    (false, true)
                                }
                            } else {
                                (false, false)
                            };
                        if should_destroy {
                            let _ = DestroyWindow(hwnd);
                        } else if repaint_after {
                            let _ = SetTimer(
                                hwnd,
                                TIMER_COPIED_FEEDBACK,
                                (COPIED_FEEDBACK_MS as u32) + 50,
                                None,
                            );
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
            } else if need_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_COPIED_FEEDBACK {
                let _ = KillTimer(hwnd, TIMER_COPIED_FEEDBACK);
                let dirty = if let Ok(mut state) = state_cell.try_borrow_mut() {
                    if state.color_copied_feedback.is_some() {
                        state.color_copied_feedback = None;
                        Some(state.last_loupe_rect.map(|r| RECT {
                            left: (r.left - 1).clamp(0, state.width),
                            top: (r.top - 1).clamp(0, state.height),
                            right: (r.right + 1).clamp(0, state.width),
                            bottom: (r.bottom + 1).clamp(0, state.height),
                        }))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(opt_r) = dirty {
                    match opt_r {
                        Some(r) => {
                            let _ = InvalidateRect(hwnd, Some(&r), false);
                        }
                        None => {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let need_repaint = if let Ok(mut state) = state_cell.try_borrow_mut() {
                if state.lmb_down {
                    state.lmb_down = false;
                    let was_dragging = state.dragging;
                    state.dragging = false;
                    was_dragging
                } else {
                    false
                }
            } else {
                false
            };
            if need_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                state.cancelled = true;
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_COPIED_FEEDBACK);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[inline]
fn find_hovered_window_index(windows: &[WindowSnap], screen_x: i32, screen_y: i32) -> Option<usize> {
    windows.iter().position(|w| {
        screen_x >= w.rect.left
            && screen_x < w.rect.right
            && screen_y >= w.rect.top
            && screen_y < w.rect.bottom
    })
}

/// Fast branchless ~48% darken for dimmed regions outside the active selection.
#[inline]
fn dim_row_fast(src_bgra: &[u8], dst: &mut [u32]) {
    for (s, d) in src_bgra.chunks_exact(4).zip(dst.iter_mut()) {
        let px = u32::from_le_bytes([s[0], s[1], s[2], 0xFF]);
        // Mask out bit 0 of each channel, shift right by 1 (~50% brightness), force alpha 0xFF.
        *d = 0xFF00_0000 | ((px & 0x00FE_FEFE) >> 1);
    }
}

/// Fast 1:1 copy from BGRA bytes into packed top-down 32bpp DIB pixels (`0xFFRRGGBB`).
#[inline]
fn copy_row_bgra_u32(src_bgra: &[u8], dst: &mut [u32]) {
    for (s, d) in src_bgra.chunks_exact(4).zip(dst.iter_mut()) {
        *d = u32::from_le_bytes([s[0], s[1], s[2], 0xFF]);
    }
}

fn draw_crosshair_guides_band(
    dst: &mut [u32],
    width: i32,
    band_y0: i32,
    band_h: i32,
    mx: i32,
    my: i32,
    mon_r: RECT,
) {
    let w_usize = width as usize;
    let band_y1 = band_y0 + band_h;
    let x0 = mon_r.left.clamp(0, width);
    let x1 = mon_r.right.clamp(0, width);
    let y0 = mon_r.top.clamp(band_y0, band_y1);
    let y1 = mon_r.bottom.clamp(band_y0, band_y1);

    if my >= y0 && my < y1 {
        let row = ((my - band_y0) as usize) * w_usize;
        for x in x0..x1 {
            if (x & 3) < 2 {
                dst[row + x as usize] = blend_u32(dst[row + x as usize], COL_CROSSHAIR, 110);
            }
        }
    }
    if mx >= x0 && mx < x1 {
        let xu = mx as usize;
        for y in y0..y1 {
            if (y & 3) < 2 {
                let idx = ((y - band_y0) as usize) * w_usize + xu;
                dst[idx] = blend_u32(dst[idx], COL_CROSSHAIR, 110);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_selection_border_band(
    dst: &mut [u32],
    width: i32,
    total_height: i32,
    band_y0: i32,
    band_h: i32,
    r: RECT,
    accent: u32,
    dashed: bool,
) {
    let w_usize = width as usize;
    let band_y1 = band_y0 + band_h;
    let x0 = r.left.clamp(0, width - 1);
    let y0 = r.top.clamp(0, total_height - 1);
    let x1 = (r.right - 1).clamp(x0, width - 1);
    let y1 = (r.bottom - 1).clamp(y0, total_height - 1);

    if y1 + 1 < band_y0 || y0 - 1 >= band_y1 {
        return;
    }

    let set_px = |buf: &mut [u32], px: i32, py: i32, col: u32| {
        if px >= 0 && px < width && py >= band_y0 && py < band_y1 {
            buf[((py - band_y0) as usize) * w_usize + px as usize] = col;
        }
    };

    // Outer 1px dark contrast halo
    if (y0 - 1 >= band_y0 && y0 - 1 < band_y1) || (y1 + 1 >= band_y0 && y1 + 1 < band_y1) {
        for x in (x0 - 1)..=(x1 + 1) {
            set_px(dst, x, y0 - 1, COL_BORDER_OUTLINE);
            set_px(dst, x, y1 + 1, COL_BORDER_OUTLINE);
        }
    }
    let halo_y_start = (y0 - 1).max(band_y0);
    let halo_y_end = (y1 + 1).min(band_y1 - 1);
    for y in halo_y_start..=halo_y_end {
        set_px(dst, x0 - 1, y, COL_BORDER_OUTLINE);
        set_px(dst, x1 + 1, y, COL_BORDER_OUTLINE);
    }

    // 2px accent border (ShareX-style dashed for window hover, solid for dragged region)
    let top_in_band = (y0 >= band_y0 && y0 < band_y1) || (y0 + 1 >= band_y0 && y0 + 1 < band_y1);
    let bot_in_band = (y1 >= band_y0 && y1 < band_y1) || (y1 - 1 >= band_y0 && y1 - 1 < band_y1);
    if top_in_band || bot_in_band {
        for x in x0..=x1 {
            let col = if !dashed || ((x / 6) & 1) == 0 {
                accent
            } else {
                COL_BORDER_OUTLINE
            };
            set_px(dst, x, y0, col);
            set_px(dst, x, (y0 + 1).min(y1), col);
            set_px(dst, x, y1, col);
            set_px(dst, x, (y1 - 1).max(y0), col);
        }
    }
    let body_y_start = y0.max(band_y0);
    let body_y_end = y1.min(band_y1 - 1);
    for y in body_y_start..=body_y_end {
        let col = if !dashed || ((y / 6) & 1) == 0 {
            accent
        } else {
            COL_BORDER_OUTLINE
        };
        set_px(dst, x0, y, col);
        set_px(dst, (x0 + 1).min(x1), y, col);
        set_px(dst, x1, y, col);
        set_px(dst, (x1 - 1).max(x0), y, col);
    }
}

fn draw_pill_box_band(
    dst: &mut [u32],
    width: i32,
    band_y0: i32,
    band_h: i32,
    r: RECT,
    fill: u32,
    border: u32,
) {
    let w_usize = width as usize;
    let band_y1 = band_y0 + band_h;
    let x0 = r.left.clamp(0, width);
    let x1 = r.right.clamp(0, width);
    let y0 = r.top.max(band_y0);
    let y1 = r.bottom.min(band_y1);
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    for y in y0..y1 {
        let row = ((y - band_y0) as usize) * w_usize;
        let is_y_edge = y == r.top || y == r.bottom - 1;
        for x in x0..x1 {
            let is_x_edge = x == r.left || x == r.right - 1;
            // Subtle 1px corner softening
            if is_y_edge && is_x_edge {
                continue;
            }
            let idx = row + x as usize;
            if is_y_edge || is_x_edge {
                dst[idx] = border;
            } else {
                dst[idx] = blend_u32(dst[idx], fill, 232);
            }
        }
    }
}

#[inline]
fn blend_u32(dst: u32, src: u32, alpha: u32) -> u32 {
    let inv = 255 - alpha;
    let sr = (src >> 16) & 0xFF;
    let sg = (src >> 8) & 0xFF;
    let sb = src & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let r = (sr * alpha + dr * inv) / 255;
    let g = (sg * alpha + dg * inv) / 255;
    let b = (sb * alpha + db * inv) / 255;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

struct LoupeLayout {
    card: RECT,
    paint_bounds: RECT,
    grid_rect: RECT,
    swatch_rect: RECT,
    code_text_rect: RECT,
    coords_text_rect: RECT,
    hint_text_rect: RECT,
    cell: i32,
    card_radius: f32,
    grid_radius: f32,
    swatch_radius: f32,
    shadow_scale: f32,
    hint_gap_key: i32,
    hint_gap_dot: i32,
}

#[inline]
fn rects_intersect(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

#[inline]
fn sd_rounded_box(px: f32, py: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = px.abs() - hx + r;
    let qy = py.abs() - hy + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

#[inline]
fn blend_u32_f(dst: u32, src: u32, alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    if a == 0 {
        return dst;
    }
    if a >= 255 {
        return src;
    }
    blend_u32(dst, src, a)
}

#[allow(clippy::too_many_arguments)]
fn draw_loupe_band(
    dst: &mut [u32],
    width: i32,
    height: i32,
    band_y0: i32,
    band_h: i32,
    orig_bgra: &[u8],
    mouse_x: i32,
    mouse_y: i32,
    layout: &LoupeLayout,
    swatch_rgb: (u8, u8, u8),
) {
    let w_usize = width as usize;
    let band_y1 = band_y0 + band_h;

    // 1. Rounded card with neutral dark surface, hairline border, and soft outer shadow.
    let card = layout.card;
    let card_hx = (card.right - card.left).max(1) as f32 * 0.5;
    let card_hy = (card.bottom - card.top).max(1) as f32 * 0.5;
    let card_cx = (card.left + card.right) as f32 * 0.5;
    let card_cy = (card.top + card.bottom) as f32 * 0.5;
    let card_r = layout.card_radius.min(card_hx).min(card_hy).max(1.0);
    let sc = layout.shadow_scale.max(1.0);
    let inv_key = 1.0 / (5.2 * sc * std::f32::consts::SQRT_2).max(1.0);
    let inv_amb = 1.0 / (3.4 * sc * std::f32::consts::SQRT_2).max(1.0);
    let fade_w = (3.5 * sc).max(2.0);
    let key_off_y = 3.0 * sc;
    let amb_off_y = 0.6 * sc;

    let pb = layout.paint_bounds;
    let py0 = pb.top.max(band_y0);
    let py1 = pb.bottom.min(band_y1);
    let px0 = pb.left.clamp(0, width);
    let px1 = pb.right.clamp(0, width);

    for y in py0..py1 {
        let py = y as f32 + 0.5;
        let row = ((y - band_y0) as usize) * w_usize;
        let ey = (y - pb.top).min(pb.bottom - 1 - y).max(0) as f32;
        for x in px0..px1 {
            let px = x as f32 + 0.5;
            let idx = row + x as usize;
            let d = sd_rounded_box(px - card_cx, py - card_cy, card_hx, card_hy, card_r);

            if d <= -1.5 {
                dst[idx] = blend_u32(dst[idx], COL_BADGE_BG, LOUPE_CARD_ALPHA);
                continue;
            }

            let base_dst = dst[idx];
            let shadowed_dst = if d > -0.5 {
                let ex = (x - pb.left).min(pb.right - 1 - x).max(0) as f32;
                let edge_dist = ex.min(ey);
                let ef = (edge_dist / fade_w).clamp(0.0, 1.0);
                let edge_fade = ef * ef * (3.0 - 2.0 * ef);
                if edge_fade > 0.0 {
                    let dk = sd_rounded_box(
                        px - card_cx,
                        py - (card_cy + key_off_y),
                        card_hx,
                        card_hy,
                        card_r,
                    )
                    .max(0.0);
                    let tk = dk * inv_key;
                    let a_key = 0.34 * (-tk * tk).exp();

                    let da = sd_rounded_box(
                        px - card_cx,
                        py - (card_cy + amb_off_y),
                        card_hx,
                        card_hy,
                        card_r,
                    )
                    .max(0.0);
                    let ta = da * inv_amb;
                    let a_amb = 0.18 * (-ta * ta).exp();

                    let a_sh = (1.0 - (1.0 - a_key) * (1.0 - a_amb)) * edge_fade;
                    blend_u32_f(base_dst, 0xFF00_0000, a_sh)
                } else {
                    base_dst
                }
            } else {
                base_dst
            };

            let card_alpha = (0.5 - d).clamp(0.0, 1.0);
            if card_alpha > 0.0 {
                let inner_alpha = (-0.5 - d).clamp(0.0, 1.0);
                let fill_col = blend_u32(base_dst, COL_BADGE_BG, LOUPE_CARD_ALPHA);
                let surface_col = blend_u32_f(COL_BADGE_BORDER, fill_col, inner_alpha);
                dst[idx] = blend_u32_f(shadowed_dst, surface_col, card_alpha);
            } else {
                dst[idx] = shadowed_dst;
            }
        }
    }

    // 2. Full-width magnified pixel grid with rounded corners and calm 1px neutral border.
    let gr = layout.grid_rect;
    let cell = layout.cell.max(1);
    let gr_hx = (gr.right - gr.left).max(1) as f32 * 0.5;
    let gr_hy = (gr.bottom - gr.top).max(1) as f32 * 0.5;
    let gr_cx = (gr.left + gr.right) as f32 * 0.5;
    let gr_cy = (gr.top + gr.bottom) as f32 * 0.5;
    let gr_r = layout.grid_radius.min(gr_hx).min(gr_hy).max(1.0);
    let corner_margin = gr_r as i32 + 2;

    let gy0 = gr.top.max(band_y0);
    let gy1 = gr.bottom.min(band_y1);
    let gx0 = gr.left.clamp(0, width);
    let gx1 = gr.right.clamp(0, width);
    let show_gridlines = cell >= 7;

    for y in gy0..gy1 {
        let local_y = y - gr.top;
        let cy = local_y / cell;
        let sy = mouse_y + cy - LOUPE_HALF_ROWS;
        let in_y_gridline = show_gridlines && (local_y % cell == 0) && local_y > 0;
        let near_y_edge = local_y < corner_margin || local_y >= (gr.bottom - gr.top - corner_margin);
        let py = y as f32 + 0.5;
        let dst_row = ((y - band_y0) as usize) * w_usize;

        for x in gx0..gx1 {
            let local_x = x - gr.left;
            let cx = local_x / cell;
            let sx = mouse_x + cx - LOUPE_HALF_COLS;
            let in_x_gridline = show_gridlines && (local_x % cell == 0) && local_x > 0;

            let mut px_col = if sx >= 0 && sx < width && sy >= 0 && sy < height {
                let off = ((sy as usize) * w_usize + (sx as usize)) * 4;
                if off + 4 <= orig_bgra.len() {
                    u32::from_le_bytes([orig_bgra[off], orig_bgra[off + 1], orig_bgra[off + 2], 0xFF])
                } else {
                    COL_LOUPE_GRID_BG
                }
            } else {
                COL_LOUPE_GRID_BG
            };

            if in_x_gridline || in_y_gridline {
                px_col = blend_u32(px_col, 0xFF00_0000, 56);
            }

            let near_x_edge =
                local_x < corner_margin || local_x >= (gr.right - gr.left - corner_margin);
            let idx = dst_row + x as usize;
            if near_y_edge || near_x_edge {
                let px = x as f32 + 0.5;
                let d = sd_rounded_box(px - gr_cx, py - gr_cy, gr_hx, gr_hy, gr_r);
                if d >= 0.5 {
                    continue;
                }
                let outer_a = (0.5 - d).clamp(0.0, 1.0);
                let inner_a = (-0.5 - d).clamp(0.0, 1.0);
                let bordered = blend_u32_f(COL_LOUPE_GRID_BORDER, px_col, inner_a);
                dst[idx] = blend_u32_f(dst[idx], bordered, outer_a);
            } else {
                dst[idx] = px_col;
            }
        }
    }

    // 3. Dual-contrast center pixel reticle (1px dark outer + 1px white inner outline).
    let center_rect = RECT {
        left: gr.left + LOUPE_HALF_COLS * cell,
        top: gr.top + LOUPE_HALF_ROWS * cell,
        right: gr.left + (LOUPE_HALF_COLS + 1) * cell,
        bottom: gr.top + (LOUPE_HALF_ROWS + 1) * cell,
    };
    let outer_reticle = RECT {
        left: center_rect.left - 1,
        top: center_rect.top - 1,
        right: center_rect.right + 1,
        bottom: center_rect.bottom + 1,
    };
    draw_rect_outline_band(dst, width, band_y0, band_h, outer_reticle, COL_RETICLE_OUTER);
    draw_rect_outline_band(dst, width, band_y0, band_h, center_rect, COL_RETICLE_INNER);

    // 4. Slightly rounded color swatch with crisp neutral hairline border.
    let sw = layout.swatch_rect;
    let swatch_u32 = 0xFF00_0000
        | ((swatch_rgb.0 as u32) << 16)
        | ((swatch_rgb.1 as u32) << 8)
        | (swatch_rgb.2 as u32);
    let sw_hx = (sw.right - sw.left).max(1) as f32 * 0.5;
    let sw_hy = (sw.bottom - sw.top).max(1) as f32 * 0.5;
    let sw_cx = (sw.left + sw.right) as f32 * 0.5;
    let sw_cy = (sw.top + sw.bottom) as f32 * 0.5;
    let sw_r = layout.swatch_radius.min(sw_hx).min(sw_hy).max(1.0);

    let sy0 = sw.top.max(band_y0);
    let sy1 = sw.bottom.min(band_y1);
    let sx0 = sw.left.clamp(0, width);
    let sx1 = sw.right.clamp(0, width);
    for y in sy0..sy1 {
        let py = y as f32 + 0.5;
        let row = ((y - band_y0) as usize) * w_usize;
        for x in sx0..sx1 {
            let px = x as f32 + 0.5;
            let d = sd_rounded_box(px - sw_cx, py - sw_cy, sw_hx, sw_hy, sw_r);
            if d >= 0.5 {
                continue;
            }
            let outer_a = (0.5 - d).clamp(0.0, 1.0);
            let inner_a = (-0.5 - d).clamp(0.0, 1.0);
            let bordered = blend_u32_f(COL_LOUPE_SWATCH_BORDER, swatch_u32, inner_a);
            let idx = row + x as usize;
            dst[idx] = blend_u32_f(dst[idx], bordered, outer_a);
        }
    }
}

unsafe fn draw_loupe_hint_segments(
    hdc: HDC,
    font_key: HFONT,
    font_desc: HFONT,
    rect: RECT,
    gap_key: i32,
    gap_dot: i32,
    segments: &[(&str, bool)],
) {
    let mut x = rect.left;
    let mut prev_was_dot = false;
    for (idx, &(text, is_key)) in segments.iter().enumerate() {
        let is_dot = text == "·";
        if idx > 0 {
            x += if is_dot || prev_was_dot {
                gap_dot
            } else {
                gap_key
            };
        }
        if x >= rect.right {
            break;
        }
        let font = if is_key { font_key } else { font_desc };
        let col = if is_key {
            COL_TEXT_SECONDARY
        } else {
            COL_HINT_DESC
        };
        let seg_w = measure_text_width(hdc, font, text);
        let seg_r = (x + seg_w + 2).min(rect.right);
        draw_text_line(
            hdc,
            font,
            col,
            RECT {
                left: x,
                top: rect.top,
                right: seg_r,
                bottom: rect.bottom,
            },
            text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        x += seg_w;
        prev_was_dot = is_dot;
    }
}

fn draw_rect_outline_band(
    dst: &mut [u32],
    width: i32,
    band_y0: i32,
    band_h: i32,
    r: RECT,
    col: u32,
) {
    let band_y1 = band_y0 + band_h;
    if r.right <= r.left || r.bottom <= r.top || r.bottom <= band_y0 || r.top >= band_y1 {
        return;
    }
    let w_usize = width as usize;
    let x0 = r.left.clamp(0, width - 1);
    let x1 = (r.right - 1).clamp(x0, width - 1);
    let y0 = r.top;
    let y1 = r.bottom - 1;

    if y0 >= band_y0 && y0 < band_y1 {
        let row = ((y0 - band_y0) as usize) * w_usize;
        for x in x0..=x1 {
            dst[row + x as usize] = col;
        }
    }
    if y1 >= band_y0 && y1 < band_y1 {
        let row = ((y1 - band_y0) as usize) * w_usize;
        for x in x0..=x1 {
            dst[row + x as usize] = col;
        }
    }
    let vy0 = y0.max(band_y0);
    let vy1 = y1.min(band_y1 - 1);
    for y in vy0..=vy1 {
        let row = ((y - band_y0) as usize) * w_usize;
        if r.left >= 0 && r.left < width {
            dst[row + r.left as usize] = col;
        }
        if x1 >= 0 && x1 < width {
            dst[row + x1 as usize] = col;
        }
    }
}

