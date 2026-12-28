use super::compare::format_delta_badge;
use super::state::format_file_size;
use crate::config::{ScreenshotCompression, ScreenshotFormat};
use crate::icon::AppIconKind;
use crate::ipc;
use crate::monitors::get_primary_monitor;
use crate::screenshots::io;
use crate::ui_common::{
    apply_dark_dwm_frame_colors, create_ui_font, draw_styled_button_shape, draw_text_line,
    draw_toggle_row_shapes, load_module_hicon, load_shared_module_hicon, pt_in_rect, to_wide,
    ui_font_face, unpack_lparam_coords, ButtonStyle, Canvas, OwnedFont, COL_ACCENT, COL_BG,
    COL_BTN_BG, COL_BTN_BORDER, COL_BTN_BORDER_HOVER, COL_BTN_HOVER, COL_CARD, COL_CARD_BORDER,
    COL_DIVIDER, COL_SEGMENT_ACTIVE, COL_SEGMENT_WELL, COL_TEXT_DIM, COL_TEXT_MUTED,
    COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, SelectObject, SetBkMode,
    SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindow,
    LoadCursorW, PostQuitMessage, RegisterClassExW, SendMessageW, SetCursor, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HICON, HTCLIENT, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, MSG,
    SM_CXICON, SM_CXSMICON, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOW, WINDOW_EX_STYLE,
    WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SETCURSOR,
    WM_SETICON, WNDCLASSEXW, WS_CAPTION, WS_CLIPCHILDREN, WS_OVERLAPPED, WS_SYSMENU,
};

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn EnableWindow(hwnd: isize, b_enable: i32) -> i32;
    fn IsWindowEnabled(hwnd: isize) -> i32;
}

const CONVERT_CLASS: PCWSTR = w!("EasilithQuickConvertDialog");
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const DLG_W_DP: i32 = 420;
const DLG_H_DP: i32 = 408;
const QUALITY_MIN: u8 = 50;
const QUALITY_MAX: u8 = 100;
const QUALITY_PRESETS: [u8; 5] = [70, 80, 90, 95, 100];

static CONVERT_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResizePreset {
    Original,
    Pct75,
    Pct50,
    Pct25,
    Max1920,
    Max1280,
}

impl ResizePreset {
    const ALL: [ResizePreset; 6] = [
        ResizePreset::Original,
        ResizePreset::Pct75,
        ResizePreset::Pct50,
        ResizePreset::Pct25,
        ResizePreset::Max1920,
        ResizePreset::Max1280,
    ];

    fn label(self) -> &'static str {
        match self {
            ResizePreset::Original => "100%",
            ResizePreset::Pct75 => "75%",
            ResizePreset::Pct50 => "50%",
            ResizePreset::Pct25 => "25%",
            ResizePreset::Max1920 => "≤ 1920 px",
            ResizePreset::Max1280 => "≤ 1280 px",
        }
    }

    pub(super) fn target_dims(self, orig_w: u32, orig_h: u32) -> (u32, u32) {
        let w = orig_w.max(1);
        let h = orig_h.max(1);
        match self {
            ResizePreset::Original => (w, h),
            ResizePreset::Pct75 => (
                ((w as f64 * 0.75).round() as u32).max(1),
                ((h as f64 * 0.75).round() as u32).max(1),
            ),
            ResizePreset::Pct50 => (
                ((w as f64 * 0.50).round() as u32).max(1),
                ((h as f64 * 0.50).round() as u32).max(1),
            ),
            ResizePreset::Pct25 => (
                ((w as f64 * 0.25).round() as u32).max(1),
                ((h as f64 * 0.25).round() as u32).max(1),
            ),
            ResizePreset::Max1920 => fit_max_side(w, h, 1920),
            ResizePreset::Max1280 => fit_max_side(w, h, 1280),
        }
    }
}

fn fit_max_side(w: u32, h: u32, max_side: u32) -> (u32, u32) {
    let largest = w.max(h);
    if largest <= max_side {
        return (w, h);
    }
    let scale = max_side as f64 / largest as f64;
    let nw = ((w as f64 * scale).round() as u32).clamp(1, max_side);
    let nh = ((h as f64 * scale).round() as u32).clamp(1, max_side);
    (nw, nh)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ConvertOptions {
    pub(super) format: ScreenshotFormat,
    pub(super) quality: u8,
    pub(super) resize: ResizePreset,
    pub(super) open_in_compare: bool,
}

pub(super) enum ConvertOutcome {
    Saved {
        path: PathBuf,
        format: ScreenshotFormat,
        bytes: u64,
        delta: Option<String>,
    },
    Canceled,
    Failed(&'static str),
}

/// Executes the full quick-conversion pipeline after the user confirms options in the modal dialog.
/// Must be called without holding any `&mut ViewerState` borrow across `IFileSaveDialog`.
pub(super) fn execute_quick_convert(
    owner: HWND,
    src_path: &Path,
    rotation_quarters: u8,
    orig_bytes: u64,
    opts: &ConvertOptions,
    compression: ScreenshotCompression,
) -> ConvertOutcome {
    let stem = src_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("image");
    let default_stem = format!("{stem}_conv");

    let Some((save_path, chosen_format)) =
        io::pick_save_image_dialog(owner, &default_stem, opts.format)
    else {
        return ConvertOutcome::Canceled;
    };

    let Some(mut surface) =
        io::load_viewer_image_full(src_path).and_then(|s| s.rotate_quarters(rotation_quarters))
    else {
        ipc::trim_process_working_set();
        return ConvertOutcome::Failed("Не удалось декодировать исходное изображение.");
    };

    let (tw, th) = opts.resize.target_dims(surface.width, surface.height);
    if tw != surface.width || th != surface.height {
        let Some(resized) = surface.resize_bilinear(tw, th) else {
            drop(surface);
            ipc::trim_process_working_set();
            return ConvertOutcome::Failed("Не удалось изменить размер изображения.");
        };
        surface = resized;
    }

    let encoded = io::encode_surface(
        &mut surface,
        chosen_format,
        opts.quality.clamp(50, 100),
        compression,
    );
    drop(surface);

    let Some(bytes) = encoded else {
        ipc::trim_process_working_set();
        return ConvertOutcome::Failed("Не удалось закодировать изображение в выбранный формат.");
    };

    let byte_len = bytes.len() as u64;
    let write_res = io::save_image_atomic(&save_path, &bytes);
    drop(bytes);
    ipc::trim_process_working_set();

    match write_res {
        Ok(()) => ConvertOutcome::Saved {
            path: save_path,
            format: chosen_format,
            bytes: byte_len,
            delta: format_delta_badge(orig_bytes, byte_len),
        },
        Err(_) => ConvertOutcome::Failed("Не удалось сохранить файл на диск."),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConvertHit {
    Format(usize),
    QualityTrack,
    QualityPreset(usize),
    Resize(usize),
    CompareToggle,
    Save,
    Cancel,
}

#[inline]
fn s(px: i32, dpi: i32) -> i32 {
    ((px as i64 * dpi.max(96) as i64) + 48) as i32 / 96
}

struct OwnerModalGuard {
    owner: HWND,
    disabled_owner: bool,
}

impl OwnerModalGuard {
    unsafe fn enter(owner: HWND) -> Self {
        #[cfg(windows)]
        let disabled_owner = if !owner.0.is_null()
            && IsWindow(owner).as_bool()
            && IsWindowEnabled(owner.0 as isize) != 0
        {
            let _ = EnableWindow(owner.0 as isize, 0);
            true
        } else {
            false
        };
        #[cfg(not(windows))]
        let disabled_owner = false;

        Self {
            owner,
            disabled_owner,
        }
    }
}

impl Drop for OwnerModalGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if self.disabled_owner && !self.owner.0.is_null() && IsWindow(self.owner).as_bool() {
                let _ = EnableWindow(self.owner.0 as isize, 1);
                let _ = SetForegroundWindow(self.owner);
            }
        }
    }
}

struct ConvertLayout {
    client_w: i32,
    client_h: i32,
    header_rect: RECT,
    sub_rect: RECT,
    fmt_label_rect: RECT,
    fmt_well_rect: RECT,
    fmt_rects: [RECT; 3],
    qual_label_rect: RECT,
    qual_value_rect: RECT,
    qual_track_rect: RECT,
    qual_hit_rect: RECT,
    qual_preset_rects: [RECT; 5],
    resize_label_rect: RECT,
    resize_out_rect: RECT,
    resize_rects: [RECT; 6],
    compare_row_rect: RECT,
    compare_text_rect: RECT,
    footer_top: i32,
    btn_cancel: RECT,
    btn_save: RECT,
}

impl ConvertLayout {
    fn compute(dpi: i32, w: i32, h: i32) -> Self {
        let pad = s(20, dpi);
        let inner_w = (w - pad * 2).max(200);
        let mut y = s(16, dpi);

        let header_rect = RECT {
            left: pad,
            top: y,
            right: pad + inner_w,
            bottom: y + s(20, dpi),
        };
        y += s(20, dpi);
        let sub_rect = RECT {
            left: pad,
            top: y,
            right: pad + inner_w,
            bottom: y + s(18, dpi),
        };
        y += s(28, dpi);

        let fmt_label_rect = RECT {
            left: pad,
            top: y,
            right: pad + inner_w,
            bottom: y + s(18, dpi),
        };
        y += s(21, dpi);

        let seg_h = s(32, dpi);
        let fmt_well_rect = RECT {
            left: pad,
            top: y,
            right: pad + inner_w,
            bottom: y + seg_h,
        };
        let seg_pad = s(3, dpi);
        let seg_w = (inner_w - seg_pad * 2) / 3;
        let fmt_rects = [
            RECT {
                left: fmt_well_rect.left + seg_pad,
                top: fmt_well_rect.top + seg_pad,
                right: fmt_well_rect.left + seg_pad + seg_w,
                bottom: fmt_well_rect.bottom - seg_pad,
            },
            RECT {
                left: fmt_well_rect.left + seg_pad + seg_w,
                top: fmt_well_rect.top + seg_pad,
                right: fmt_well_rect.left + seg_pad + seg_w * 2,
                bottom: fmt_well_rect.bottom - seg_pad,
            },
            RECT {
                left: fmt_well_rect.left + seg_pad + seg_w * 2,
                top: fmt_well_rect.top + seg_pad,
                right: fmt_well_rect.right - seg_pad,
                bottom: fmt_well_rect.bottom - seg_pad,
            },
        ];
        y += seg_h + s(14, dpi);

        let qual_label_rect = RECT {
            left: pad,
            top: y,
            right: pad + inner_w / 2,
            bottom: y + s(18, dpi),
        };
        let qual_value_rect = RECT {
            left: pad + inner_w / 2,
            top: y,
            right: pad + inner_w,
            bottom: y + s(18, dpi),
        };
        y += s(22, dpi);

        let track_h = s(6, dpi).max(4);
        let track_cy = y + s(9, dpi);
        let qual_track_rect = RECT {
            left: pad,
            top: track_cy - track_h / 2,
            right: pad + inner_w,
            bottom: track_cy + (track_h - track_h / 2),
        };
        let qual_hit_rect = RECT {
            left: pad - s(6, dpi),
            top: track_cy - s(11, dpi),
            right: pad + inner_w + s(6, dpi),
            bottom: track_cy + s(11, dpi),
        };
        y += s(22, dpi);

        let qp_gap = s(6, dpi);
        let qp_w = (inner_w - qp_gap * 4) / 5;
        let qp_h = s(24, dpi);
        let mut qual_preset_rects = [RECT::default(); 5];
        for (i, slot) in qual_preset_rects.iter_mut().enumerate() {
            let l = pad + i as i32 * (qp_w + qp_gap);
            let r = if i == 4 { pad + inner_w } else { l + qp_w };
            *slot = RECT {
                left: l,
                top: y,
                right: r,
                bottom: y + qp_h,
            };
        }
        y += qp_h + s(14, dpi);

        let resize_label_rect = RECT {
            left: pad,
            top: y,
            right: pad + (inner_w * 58) / 100,
            bottom: y + s(18, dpi),
        };
        let resize_out_rect = RECT {
            left: pad + (inner_w * 58) / 100,
            top: y,
            right: pad + inner_w,
            bottom: y + s(18, dpi),
        };
        y += s(22, dpi);

        let rp_gap = s(6, dpi);
        let rp_w = (inner_w - rp_gap * 2) / 3;
        let rp_h = s(28, dpi);
        let mut resize_rects = [RECT::default(); 6];
        for (i, slot) in resize_rects.iter_mut().enumerate() {
            let col = (i % 3) as i32;
            let row = (i / 3) as i32;
            let l = pad + col * (rp_w + rp_gap);
            let r = if col == 2 { pad + inner_w } else { l + rp_w };
            let t = y + row * (rp_h + rp_gap);
            *slot = RECT {
                left: l,
                top: t,
                right: r,
                bottom: t + rp_h,
            };
        }
        y += rp_h * 2 + rp_gap + s(12, dpi);

        let row_h = s(32, dpi);
        let compare_row_rect = RECT {
            left: pad - s(6, dpi),
            top: y,
            right: pad + inner_w + s(6, dpi),
            bottom: y + row_h,
        };
        let compare_text_rect = RECT {
            left: pad,
            top: y,
            right: pad + inner_w - s(52, dpi),
            bottom: y + row_h,
        };

        let footer_h = s(54, dpi);
        let footer_top = (h - footer_h).max(compare_row_rect.bottom + s(8, dpi));
        let btn_h = s(32, dpi);
        let btn_y = footer_top + (footer_h - btn_h) / 2;
        let save_w = s(134, dpi);
        let cancel_w = s(86, dpi);
        let btn_save = RECT {
            left: w - pad - save_w,
            top: btn_y,
            right: w - pad,
            bottom: btn_y + btn_h,
        };
        let btn_cancel = RECT {
            left: btn_save.left - s(8, dpi) - cancel_w,
            top: btn_y,
            right: btn_save.left - s(8, dpi),
            bottom: btn_y + btn_h,
        };

        Self {
            client_w: w,
            client_h: h,
            header_rect,
            sub_rect,
            fmt_label_rect,
            fmt_well_rect,
            fmt_rects,
            qual_label_rect,
            qual_value_rect,
            qual_track_rect,
            qual_hit_rect,
            qual_preset_rects,
            resize_label_rect,
            resize_out_rect,
            resize_rects,
            compare_row_rect,
            compare_text_rect,
            footer_top,
            btn_cancel,
            btn_save,
        }
    }
}

struct ConvertDialogState {
    dpi: i32,
    file_name: String,
    orig_w: u32,
    orig_h: u32,
    orig_bytes: u64,
    opts: ConvertOptions,
    layout: ConvertLayout,
    hovered: Option<ConvertHit>,
    pressed: Option<ConvertHit>,
    dragging_quality: bool,
    tracking_mouse: bool,
    confirmed: bool,
    done: bool,
    font_title: OwnedFont,
    font_body: OwnedFont,
    font_small: OwnedFont,
    font_btn: OwnedFont,
    canvas: Canvas,
}

impl ConvertDialogState {
    unsafe fn new(
        dpi: i32,
        file_name: String,
        orig_w: u32,
        orig_h: u32,
        orig_bytes: u64,
        default_format: ScreenshotFormat,
        default_quality: u8,
    ) -> Self {
        let dpi = dpi.max(96);
        let face = ui_font_face();
        let w = s(DLG_W_DP, dpi);
        let h = s(DLG_H_DP, dpi);
        Self {
            dpi,
            file_name,
            orig_w,
            orig_h,
            orig_bytes,
            opts: ConvertOptions {
                format: default_format,
                quality: default_quality.clamp(QUALITY_MIN, QUALITY_MAX),
                resize: ResizePreset::Original,
                open_in_compare: true,
            },
            layout: ConvertLayout::compute(dpi, w, h),
            hovered: None,
            pressed: None,
            dragging_quality: false,
            tracking_mouse: false,
            confirmed: false,
            done: false,
            font_title: OwnedFont(create_ui_font(dpi, 10, 600, face)),
            font_body: OwnedFont(create_ui_font(dpi, 9, 400, face)),
            font_small: OwnedFont(create_ui_font(dpi, 8, 400, face)),
            font_btn: OwnedFont(create_ui_font(dpi, 9, 600, face)),
            canvas: Canvas::empty(),
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> Option<ConvertHit> {
        let l = &self.layout;
        for (i, &r) in l.fmt_rects.iter().enumerate() {
            if pt_in_rect(r, x, y) {
                return Some(ConvertHit::Format(i));
            }
        }
        if self.opts.format != ScreenshotFormat::Png {
            if pt_in_rect(l.qual_hit_rect, x, y) {
                return Some(ConvertHit::QualityTrack);
            }
            for (i, &r) in l.qual_preset_rects.iter().enumerate() {
                if pt_in_rect(r, x, y) {
                    return Some(ConvertHit::QualityPreset(i));
                }
            }
        }
        for (i, &r) in l.resize_rects.iter().enumerate() {
            if pt_in_rect(r, x, y) {
                return Some(ConvertHit::Resize(i));
            }
        }
        if pt_in_rect(l.compare_row_rect, x, y) {
            return Some(ConvertHit::CompareToggle);
        }
        if pt_in_rect(l.btn_save, x, y) {
            return Some(ConvertHit::Save);
        }
        if pt_in_rect(l.btn_cancel, x, y) {
            return Some(ConvertHit::Cancel);
        }
        None
    }

    fn update_quality_from_x(&mut self, mx: i32) {
        let tr = self.layout.qual_track_rect;
        let tw = (tr.right - tr.left).max(1) as f64;
        let t = ((mx - tr.left) as f64 / tw).clamp(0.0, 1.0);
        let q = (QUALITY_MIN as f64 + t * (QUALITY_MAX - QUALITY_MIN) as f64).round() as u8;
        self.opts.quality = q.clamp(QUALITY_MIN, QUALITY_MAX);
    }

    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }

        let mut cr = RECT::default();
        let _ = GetClientRect(hwnd, &mut cr);
        let w = (cr.right - cr.left).max(1);
        let h = (cr.bottom - cr.top).max(1);
        if w != self.layout.client_w || h != self.layout.client_h {
            self.layout = ConvertLayout::compute(self.dpi, w, h);
        }

        let border_w = (self.dpi as f32 / 96.0).max(1.0);
        let r_btn = s(5, self.dpi) as f32;
        let r_small = s(4, self.dpi) as f32;
        let l = &self.layout;

        self.canvas.reset(w, h, COL_BG);

        // Footer panel
        self.canvas.fill_rect(
            RECT {
                left: 0,
                top: l.footer_top,
                right: w,
                bottom: h,
            },
            COL_CARD,
        );
        self.canvas.draw_hline(0, w, l.footer_top, COL_DIVIDER);

        // Format segmented control
        self.canvas.draw_rounded_box(
            l.fmt_well_rect,
            s(6, self.dpi) as f32,
            COL_SEGMENT_WELL,
            Some((COL_CARD_BORDER, border_w)),
        );
        for (i, &fmt) in ScreenshotFormat::ALL.iter().enumerate() {
            let active = self.opts.format == fmt;
            let hov = self.hovered == Some(ConvertHit::Format(i));
            if active {
                self.canvas.draw_rounded_box(
                    l.fmt_rects[i],
                    r_small,
                    COL_SEGMENT_ACTIVE,
                    Some((COL_ACCENT, border_w)),
                );
            } else if hov {
                self.canvas
                    .draw_rounded_box(l.fmt_rects[i], r_small, COL_BTN_HOVER, None);
            }
        }

        // Quality slider track + presets
        let qual_enabled = self.opts.format != ScreenshotFormat::Png;
        let tr = l.qual_track_rect;
        let tr_r = (tr.bottom - tr.top) as f32 * 0.5;
        self.canvas
            .draw_rounded_box(tr, tr_r, COL_SEGMENT_WELL, Some((COL_CARD_BORDER, border_w)));
        if qual_enabled {
            let frac =
                (self.opts.quality - QUALITY_MIN) as f32 / (QUALITY_MAX - QUALITY_MIN) as f32;
            let knob_x = tr.left as f32 + frac * (tr.right - tr.left) as f32;
            let fill_r = RECT {
                left: tr.left,
                top: tr.top,
                right: (knob_x.round() as i32).clamp(tr.left, tr.right),
                bottom: tr.bottom,
            };
            if fill_r.right > fill_r.left {
                self.canvas
                    .draw_rounded_box(fill_r, tr_r, COL_ACCENT, None);
            }
            let knob_cy = (tr.top + tr.bottom) as f32 * 0.5;
            let knob_r = s(7, self.dpi) as f32;
            let ring_col = if self.dragging_quality || self.hovered == Some(ConvertHit::QualityTrack)
            {
                COL_TEXT_PRIMARY
            } else {
                COL_ACCENT
            };
            self.canvas.draw_circle(knob_x, knob_cy, knob_r, ring_col);
            self.canvas
                .draw_circle(knob_x, knob_cy, (knob_r - border_w * 2.0).max(2.0), COL_BG);
        }
        for (i, &q) in QUALITY_PRESETS.iter().enumerate() {
            let active = qual_enabled && self.opts.quality == q;
            let hov = qual_enabled && self.hovered == Some(ConvertHit::QualityPreset(i));
            let (bg, bcol) = if !qual_enabled {
                (COL_CARD, COL_CARD_BORDER)
            } else if active {
                (COL_SEGMENT_ACTIVE, COL_ACCENT)
            } else if hov {
                (COL_BTN_HOVER, COL_BTN_BORDER_HOVER)
            } else {
                (COL_BTN_BG, COL_BTN_BORDER)
            };
            self.canvas
                .draw_rounded_box(l.qual_preset_rects[i], r_small, bg, Some((bcol, border_w)));
        }

        // Resize preset buttons
        for (i, &rp) in ResizePreset::ALL.iter().enumerate() {
            let active = self.opts.resize == rp;
            let hov = self.hovered == Some(ConvertHit::Resize(i));
            let (bg, bcol) = if active {
                (COL_SEGMENT_ACTIVE, COL_ACCENT)
            } else if hov {
                (COL_BTN_HOVER, COL_BTN_BORDER_HOVER)
            } else {
                (COL_BTN_BG, COL_BTN_BORDER)
            };
            self.canvas
                .draw_rounded_box(l.resize_rects[i], r_small, bg, Some((bcol, border_w)));
        }

        // Compare toggle switch
        draw_toggle_row_shapes(
            &mut self.canvas,
            self.dpi,
            l.compare_row_rect,
            self.opts.open_in_compare,
            self.hovered == Some(ConvertHit::CompareToggle),
            border_w,
        );

        // Footer buttons
        draw_styled_button_shape(
            &mut self.canvas,
            l.btn_cancel,
            r_btn,
            border_w,
            ButtonStyle::Secondary,
            self.hovered == Some(ConvertHit::Cancel),
            self.pressed == Some(ConvertHit::Cancel),
            false,
        );
        draw_styled_button_shape(
            &mut self.canvas,
            l.btn_save,
            r_btn,
            border_w,
            ButtonStyle::Primary,
            self.hovered == Some(ConvertHit::Save),
            self.pressed == Some(ConvertHit::Save),
            true,
        );

        // Blit canvas + ClearType text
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
                let _ = SetBkMode(mem_dc, TRANSPARENT);

                draw_text_line(
                    mem_dc,
                    self.font_title.0,
                    COL_TEXT_PRIMARY,
                    l.header_rect,
                    &self.file_name,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                let sub_str = format!(
                    "{} × {} px  •  {}",
                    self.orig_w,
                    self.orig_h,
                    format_file_size(self.orig_bytes)
                );
                draw_text_line(
                    mem_dc,
                    self.font_small.0,
                    COL_TEXT_MUTED,
                    l.sub_rect,
                    &sub_str,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );

                draw_text_line(
                    mem_dc,
                    self.font_small.0,
                    COL_TEXT_MUTED,
                    l.fmt_label_rect,
                    "Формат файла",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                for (i, &fmt) in ScreenshotFormat::ALL.iter().enumerate() {
                    let active = self.opts.format == fmt;
                    let txt = match fmt {
                        ScreenshotFormat::Png => "PNG",
                        ScreenshotFormat::WebP => "WebP",
                        ScreenshotFormat::Jpeg => "JPEG",
                    };
                    draw_text_line(
                        mem_dc,
                        if active {
                            self.font_btn.0
                        } else {
                            self.font_body.0
                        },
                        if active {
                            COL_TEXT_PRIMARY
                        } else {
                            COL_TEXT_SECONDARY
                        },
                        l.fmt_rects[i],
                        txt,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }

                draw_text_line(
                    mem_dc,
                    self.font_small.0,
                    if qual_enabled {
                        COL_TEXT_MUTED
                    } else {
                        COL_TEXT_DIM
                    },
                    l.qual_label_rect,
                    "Качество сжатия",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                let q_text = if !qual_enabled {
                    "Без потерь (PNG)".to_string()
                } else if self.opts.format == ScreenshotFormat::WebP && self.opts.quality == 100 {
                    "100% (без потерь)".to_string()
                } else {
                    format!("{}%", self.opts.quality)
                };
                draw_text_line(
                    mem_dc,
                    self.font_small.0,
                    if qual_enabled {
                        COL_TEXT_PRIMARY
                    } else {
                        COL_TEXT_DIM
                    },
                    l.qual_value_rect,
                    &q_text,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                for (i, &q) in QUALITY_PRESETS.iter().enumerate() {
                    let active = qual_enabled && self.opts.quality == q;
                    let lbl = format!("{q}");
                    draw_text_line(
                        mem_dc,
                        self.font_small.0,
                        if !qual_enabled {
                            COL_TEXT_DIM
                        } else if active {
                            COL_TEXT_PRIMARY
                        } else {
                            COL_TEXT_SECONDARY
                        },
                        l.qual_preset_rects[i],
                        &lbl,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }

                draw_text_line(
                    mem_dc,
                    self.font_small.0,
                    COL_TEXT_MUTED,
                    l.resize_label_rect,
                    "Размер изображения",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                let (tw, th) = self.opts.resize.target_dims(self.orig_w, self.orig_h);
                let out_str = format!("{tw} × {th} px");
                draw_text_line(
                    mem_dc,
                    self.font_small.0,
                    COL_TEXT_PRIMARY,
                    l.resize_out_rect,
                    &out_str,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                for (i, &rp) in ResizePreset::ALL.iter().enumerate() {
                    let active = self.opts.resize == rp;
                    draw_text_line(
                        mem_dc,
                        self.font_small.0,
                        if active {
                            COL_TEXT_PRIMARY
                        } else {
                            COL_TEXT_SECONDARY
                        },
                        l.resize_rects[i],
                        rp.label(),
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }

                draw_text_line(
                    mem_dc,
                    self.font_body.0,
                    COL_TEXT_SECONDARY,
                    l.compare_text_rect,
                    "Открыть результат в сравнении (A/B)",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );

                draw_text_line(
                    mem_dc,
                    self.font_btn.0,
                    if self.hovered == Some(ConvertHit::Cancel) {
                        COL_TEXT_PRIMARY
                    } else {
                        COL_TEXT_SECONDARY
                    },
                    l.btn_cancel,
                    "Отмена",
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                draw_text_line(
                    mem_dc,
                    self.font_btn.0,
                    COL_TEXT_PRIMARY,
                    l.btn_save,
                    "Сохранить как…",
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(mem_bmp);
            }
            let _ = DeleteDC(mem_dc);
        }

        let _ = EndPaint(hwnd, &ps);
    }
}

/// Shows the dark native modal Quick Convert dialog centered over `owner`.
/// Callers MUST NOT hold any `&mut ViewerState` / `RefCell` borrow across this call.
pub(super) fn show_convert_dialog(
    owner: HWND,
    file_name: &str,
    orig_w: u32,
    orig_h: u32,
    orig_bytes: u64,
    default_format: ScreenshotFormat,
    default_quality: u8,
) -> Option<ConvertOptions> {
    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            return None;
        };
        let hinstance = HINSTANCE(hmod.0);

        if !CONVERT_CLASS_REGISTERED.swap(true, Ordering::AcqRel) {
            let class_big_icon = load_shared_module_hicon(
                hinstance,
                AppIconKind::Viewer,
                GetSystemMetrics(SM_CXICON).max(32),
            );
            let class_small_icon = load_shared_module_hicon(
                hinstance,
                AppIconKind::Viewer,
                GetSystemMetrics(SM_CXSMICON).max(16),
            );
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(convert_wnd_proc),
                hInstance: hinstance,
                hIcon: class_big_icon,
                hIconSm: class_small_icon,
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
                lpszClassName: CONVERT_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        }

        let dpi = if !owner.0.is_null() && IsWindow(owner).as_bool() {
            (GetDpiForWindow(owner) as i32).max(96)
        } else {
            get_primary_monitor()
                .map(|m| (m.dpi as i32).max(96))
                .unwrap_or(96)
        };

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let ex_style = WINDOW_EX_STYLE(0);
        let client_w = s(DLG_W_DP, dpi);
        let client_h = s(DLG_H_DP, dpi);
        let mut adj = RECT {
            left: 0,
            top: 0,
            right: client_w,
            bottom: client_h,
        };
        let _ = AdjustWindowRectExForDpi(&mut adj, style, false, ex_style, dpi as u32);
        let win_w = adj.right - adj.left;
        let win_h = adj.bottom - adj.top;

        let (win_x, win_y) = center_over_owner(owner, win_w, win_h);

        let initial = Box::new(ConvertDialogState::new(
            dpi,
            file_name.to_string(),
            orig_w,
            orig_h,
            orig_bytes,
            default_format,
            default_quality,
        ));
        let state_ptr = Box::into_raw(initial);
        let title_w = to_wide("Быстрая конвертация");

        let Ok(hwnd) = CreateWindowExW(
            ex_style,
            CONVERT_CLASS,
            PCWSTR(title_w.as_ptr()),
            style,
            win_x,
            win_y,
            win_w,
            win_h,
            owner,
            None,
            hinstance,
            Some(state_ptr.cast()),
        ) else {
            drop(Box::from_raw(state_ptr));
            return None;
        };

        let _modal_guard = OwnerModalGuard::enter(owner);
        apply_dark_dwm_frame_colors(hwnd, COL_BG, COL_CARD_BORDER);

        let (big_icon, big_owned) = load_module_hicon(hinstance, AppIconKind::Viewer, s(32, dpi));
        let (small_icon, small_owned) =
            load_module_hicon(hinstance, AppIconKind::Viewer, s(16, dpi));
        if !big_icon.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(big_icon.0 as isize),
            );
        }
        if !small_icon.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(small_icon.0 as isize),
            );
        }

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while !(*state_ptr).done && IsWindow(hwnd).as_bool() {
            let gm = GetMessageW(&mut msg, HWND::default(), 0, 0).0;
            if gm <= 0 {
                if gm == 0 {
                    // Forward external WM_QUIT to the parent viewer message loop.
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if IsWindow(hwnd).as_bool() {
            let _ = DestroyWindow(hwnd);
        }

        if big_owned {
            destroy_icon_if_valid(big_icon);
        }
        if small_owned {
            destroy_icon_if_valid(small_icon);
        }

        let state = Box::from_raw(state_ptr);
        if state.confirmed {
            Some(state.opts)
        } else {
            None
        }
    }
}

unsafe fn destroy_icon_if_valid(icon: HICON) {
    if !icon.0.is_null() {
        let _ = DestroyIcon(icon);
    }
}

unsafe fn center_over_owner(owner: HWND, win_w: i32, win_h: i32) -> (i32, i32) {
    let mut work = get_primary_monitor()
        .map(|m| m.rc_work)
        .unwrap_or(RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        });
    if !owner.0.is_null() && IsWindow(owner).as_bool() {
        let hmon = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_invalid() {
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                work = mi.rcWork;
            }
        }
        if !IsIconic(owner).as_bool() {
            let mut wr = RECT::default();
            if GetWindowRect(owner, &mut wr).is_ok() {
                let x = wr.left + ((wr.right - wr.left) - win_w) / 2;
                let y = wr.top + ((wr.bottom - wr.top) - win_h) / 2;
                return (
                    x.clamp(work.left, (work.right - win_w).max(work.left)),
                    y.clamp(work.top, (work.bottom - win_h).max(work.top)),
                );
            }
        }
    }
    let x = work.left + ((work.right - work.left) - win_w) / 2;
    let y = work.top + ((work.bottom - work.top) - win_h) / 2;
    (x, y)
}

unsafe extern "system" fn convert_wnd_proc(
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

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ConvertDialogState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_DPICHANGED => {
            let new_dpi = (((wparam.0 >> 16) & 0xFFFF) as i32).max(96);
            let face = ui_font_face();
            {
                let st = &mut *ptr;
                st.dpi = new_dpi;
                st.font_title = OwnedFont(create_ui_font(new_dpi, 10, 600, face));
                st.font_body = OwnedFont(create_ui_font(new_dpi, 9, 400, face));
                st.font_small = OwnedFont(create_ui_font(new_dpi, 8, 400, face));
                st.font_btn = OwnedFont(create_ui_font(new_dpi, 9, 600, face));
            }
            if lparam.0 != 0 {
                let sug = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    sug.left,
                    sug.top,
                    sug.right - sug.left,
                    sug.bottom - sug.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_PAINT => {
            (&mut *ptr).paint(hwnd);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                let st = &*ptr;
                let cur = if st.hovered.is_some() || st.dragging_quality {
                    LoadCursorW(HINSTANCE::default(), IDC_HAND)
                } else {
                    LoadCursorW(HINSTANCE::default(), IDC_ARROW)
                };
                if let Ok(c) = cur {
                    SetCursor(c);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let st = &mut *ptr;
            if !st.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                st.tracking_mouse = true;
            }
            let (mx, my) = unpack_lparam_coords(lparam);
            if st.dragging_quality {
                let prev = st.opts.quality;
                st.update_quality_from_x(mx);
                if st.opts.quality != prev {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            let next_hov = st.hit_test(mx, my);
            if next_hov != st.hovered {
                st.hovered = next_hov;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            let st = &mut *ptr;
            st.tracking_mouse = false;
            if st.hovered.take().is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (capture, repaint) = {
                let st = &mut *ptr;
                let (mx, my) = unpack_lparam_coords(lparam);
                if let Some(hit) = st.hit_test(mx, my) {
                    if hit == ConvertHit::QualityTrack {
                        st.dragging_quality = true;
                        st.update_quality_from_x(mx);
                        (true, true)
                    } else {
                        st.pressed = Some(hit);
                        st.hovered = Some(hit);
                        (true, true)
                    }
                } else {
                    (false, false)
                }
            };
            if capture {
                SetCapture(hwnd);
            }
            if repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let st = &mut *ptr;
            st.dragging_quality = false;
            if st.pressed.take().is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONUP => {
            let (was_drag, pressed, released) = {
                let st = &mut *ptr;
                let (mx, my) = unpack_lparam_coords(lparam);
                let drag = st.dragging_quality;
                st.dragging_quality = false;
                let prs = st.pressed.take();
                let rel = st.hit_test(mx, my);
                st.hovered = rel;
                (drag, prs, rel)
            };
            if was_drag || pressed.is_some() {
                let _ = ReleaseCapture();
            }
            let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ConvertDialogState;
            if ptr_now.is_null() {
                return LRESULT(0);
            }
            let mut close_now = false;
            if let Some(hit) = pressed {
                if released == Some(hit) {
                    let st = &mut *ptr_now;
                    match hit {
                        ConvertHit::Format(i) => {
                            if let Some(&fmt) = ScreenshotFormat::ALL.get(i) {
                                st.opts.format = fmt;
                            }
                        }
                        ConvertHit::QualityPreset(i) => {
                            if let Some(&q) = QUALITY_PRESETS.get(i) {
                                st.opts.quality = q;
                            }
                        }
                        ConvertHit::Resize(i) => {
                            if let Some(&rp) = ResizePreset::ALL.get(i) {
                                st.opts.resize = rp;
                            }
                        }
                        ConvertHit::CompareToggle => {
                            st.opts.open_in_compare = !st.opts.open_in_compare;
                        }
                        ConvertHit::Save => {
                            st.confirmed = true;
                            st.done = true;
                            close_now = true;
                        }
                        ConvertHit::Cancel => {
                            st.confirmed = false;
                            st.done = true;
                            close_now = true;
                        }
                        ConvertHit::QualityTrack => {}
                    }
                }
            }
            if close_now {
                let _ = DestroyWindow(hwnd);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                {
                    let st = &mut *ptr;
                    st.confirmed = false;
                    st.done = true;
                }
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 {
                {
                    let st = &mut *ptr;
                    st.confirmed = true;
                    st.done = true;
                }
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            {
                let st = &mut *ptr;
                if !st.done {
                    st.confirmed = false;
                    st.done = true;
                }
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            (*ptr).done = true;
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
