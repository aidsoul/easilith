use super::history;
use crate::config::AppConfig;
use crate::ui_common::toast::{
    apply_card_mask_and_shadow, blend_colorref, ToastSurface, SHADOW_PAD_BOTTOM_DP,
    SHADOW_PAD_LEFT_DP, SHADOW_PAD_RIGHT_DP, SHADOW_PAD_TOP_DP, TOAST_RADIUS_DP,
};
use crate::ui_common::{
    color, create_ui_font, draw_close_x, draw_icon_copy, draw_icon_history, draw_icon_ocr,
    draw_icon_pencil, draw_icon_pin, draw_icon_qr, draw_text_line, pt_in_rect, ui_font_face,
    unpack_lparam_coords, Canvas, OwnedFont, COL_ACCENT, COL_CARD, COL_MENU_BG, COL_MENU_BORDER,
    COL_SIDEBAR_BG, COL_SUCCESS_TEXT, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
    COL_WARNING_TEXT,
};
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, DrawTextW, EndPaint, GdiFlush, SelectObject, BLENDFUNCTION, DT_CALCRECT,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HDC, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, IsWindow, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassW, SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, UpdateLayeredWindow, CREATESTRUCTW, GWLP_USERDATA, HTCLIENT, HWND_TOPMOST,
    IDC_ARROW, IDC_HAND, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP,
    WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const PREVIEW_TIMER_ID: usize = 1;
const PREVIEW_TICK_MS: u32 = 50;
const TOOLTIP_DELAY_MS: u32 = 300;
const MA_NOACTIVATE_VAL: isize = 3;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_PREVIEW_OCR_DONE: u32 = 0x8000 + 41;
const WM_APP_PREVIEW_QR_DONE: u32 = 0x8000 + 42;

const PREVIEW_CLASS: PCWSTR = w!("EasilithScreenshotPreview");

static PREVIEW_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

/// Shows the non-activating bottom-right floating thumbnail preview blocking on the current
/// ephemeral child-process thread, handing off directly to the Annotation Editor if clicked.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_preview_blocking(
    thumb_w: u32,
    thumb_h: u32,
    thumb_pixels: Vec<u32>,
    orig_w: u32,
    orig_h: u32,
    file_path: PathBuf,
    cfg: AppConfig,
    monitor_work_rect: RECT,
    dpi: i32,
    qr_input: Option<super::qr::QrGrayInput>,
) {
    if cfg.screenshots_preview_duration_sec == 0 || thumb_w == 0 || thumb_h == 0 {
        return;
    }
    super::close_windows_by_class(PREVIEW_CLASS);
    run_preview_window(
        thumb_w,
        thumb_h,
        thumb_pixels,
        orig_w,
        orig_h,
        file_path,
        cfg,
        monitor_work_rect,
        dpi,
        qr_input,
    );
}

#[inline]
fn s(px: i32, dpi: i32) -> i32 {
    ((px as i64 * dpi.max(96) as i64) + 48) as i32 / 96
}

fn strip_collision_suffix(proc_label: &str) -> &str {
    if let Some((prefix, suffix)) = proc_label.rsplit_once('_') {
        if !prefix.is_empty() && !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
            return prefix;
        }
    }
    proc_label
}

fn build_preview_title(stem: &str) -> String {
    if let Some((_, _, _, _, proc_label)) = history::parse_filename_timestamp_and_proc(stem) {
        let clean = strip_collision_suffix(proc_label.trim());
        if !clean.is_empty() && !clean.eq_ignore_ascii_case("unknown") {
            return format!("Скриншот сохранён · {}", clean);
        }
    }
    "Скриншот сохранён".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewHover {
    Outside,
    CardBody,
    Title,
    Thumb,
    Close,
    Copy,
    Pin,
    Ocr,
    Edit,
    History,
    QrPrimary,
    QrCopy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewCloseAction {
    None,
    OpenEditor,
    OpenHistory,
    PinToScreen,
    OpenQrUrl,
}

struct PreviewState {
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    card_w: i32,
    card_rect: RECT,
    well_rect: RECT,
    title_rect: RECT,
    dpi: i32,
    thumb_w: u32,
    thumb_h: u32,
    thumb_pixels: Vec<u32>,
    title_label: String,
    file_name: String,
    subtitle_label: String,
    status_feedback: Option<(String, COLORREF)>,
    file_path: PathBuf,
    cfg: AppConfig,
    duration_ms: u32,
    elapsed_ms: u32,
    hovered: bool,
    tracking_mouse: bool,
    ocr_in_progress: bool,
    hover_target: PreviewHover,
    pressed_target: Option<PreviewHover>,
    tooltip_target: Option<PreviewHover>,
    tooltip_hover_ms: u32,
    tooltip_visible: bool,
    close_rect: RECT,
    copy_rect: RECT,
    pin_rect: RECT,
    ocr_rect: RECT,
    edit_rect: RECT,
    history_rect: RECT,
    qr_outcome: Option<super::qr::QrDecodeOutcome>,
    qr_slot: Option<Arc<Mutex<Option<super::qr::QrDecodeOutcome>>>>,
    qr_cancelled: Arc<AtomicBool>,
    skip_auto_qr_copy: bool,
    qr_tooltip: String,
    qr_label: String,
    qr_pill_rect: RECT,
    qr_primary_rect: RECT,
    qr_copy_rect: RECT,
    pending_open_url: Option<String>,
    close_action: PreviewCloseAction,
    font_title: OwnedFont,
    font_sub: OwnedFont,
    canvas: Canvas,
    surface: Option<ToastSurface>,
}

impl PreviewState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        win_x: i32,
        win_y: i32,
        win_w: i32,
        win_h: i32,
        card_rect: RECT,
        dpi: i32,
        thumb_w: u32,
        thumb_h: u32,
        thumb_pixels: Vec<u32>,
        orig_w: u32,
        orig_h: u32,
        file_path: PathBuf,
        cfg: AppConfig,
    ) -> Self {
        let card_w = (card_rect.right - card_rect.left).max(1);
        let card_h = (card_rect.bottom - card_rect.top).max(1);

        let file_name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Скриншот")
            .to_string();
        let stem = file_path.file_stem().and_then(|n| n.to_str()).unwrap_or("");
        let title_label = build_preview_title(stem);
        let subtitle_label = if cfg.screenshots_copy_to_clipboard {
            format!("{} × {} · В буфере", orig_w, orig_h)
        } else {
            format!("{} × {}", orig_w, orig_h)
        };
        let duration_ms = (cfg.screenshots_preview_duration_sec.clamp(2, 15) as u32) * 1000;

        let pad = s(10, dpi);
        let top_bar_h = s(30, dpi);
        let bottom_bar_h = s(38, dpi);
        let bar_h = s(2, dpi).max(2);

        let close_sz = s(22, dpi);
        let close_right_pad = s(8, dpi);
        let close_rect = RECT {
            left: card_rect.right - close_right_pad - close_sz,
            top: card_rect.top + s(4, dpi),
            right: card_rect.right - close_right_pad,
            bottom: card_rect.top + s(4, dpi) + close_sz,
        };

        let title_rect = RECT {
            left: card_rect.left + pad,
            top: card_rect.top + s(4, dpi),
            right: (close_rect.left - s(6, dpi)).max(card_rect.left + pad + s(40, dpi)),
            bottom: card_rect.top + top_bar_h - s(2, dpi),
        };

        let well_rect = RECT {
            left: card_rect.left + pad,
            top: card_rect.top + top_bar_h,
            right: (card_rect.right - pad).max(card_rect.left + pad + 32),
            bottom: (card_rect.bottom - bottom_bar_h)
                .max(card_rect.top + top_bar_h + 32)
                .min(card_rect.top + card_h),
        };

        // Compact ghost action buttons on the bottom bar right side: [Copy] [Pin] [OCR] [Edit] [History]
        let btn_sz = s(26, dpi);
        let btn_gap = s(2, dpi);
        let btn_top = well_rect.bottom
            + ((card_rect.bottom - bar_h - well_rect.bottom - btn_sz) / 2).max(s(2, dpi));
        let mut right_edge = card_rect.right - s(10, dpi);

        let mut push_btn = || {
            let r = RECT {
                left: right_edge - btn_sz,
                top: btn_top,
                right: right_edge,
                bottom: btn_top + btn_sz,
            };
            right_edge = r.left - btn_gap;
            r
        };

        let history_rect = push_btn();
        let edit_rect = if cfg.enable_image_editor_module {
            push_btn()
        } else {
            RECT::default()
        };
        let ocr_rect = push_btn();
        let pin_rect = push_btn();
        let copy_rect = push_btn();

        let face = ui_font_face();

        Self {
            win_x,
            win_y,
            win_w,
            win_h,
            card_w,
            card_rect,
            well_rect,
            title_rect,
            dpi,
            thumb_w,
            thumb_h,
            thumb_pixels,
            title_label,
            file_name,
            subtitle_label,
            status_feedback: None,
            file_path,
            cfg,
            duration_ms,
            elapsed_ms: 0,
            hovered: false,
            tracking_mouse: false,
            ocr_in_progress: false,
            hover_target: PreviewHover::Outside,
            pressed_target: None,
            tooltip_target: None,
            tooltip_hover_ms: 0,
            tooltip_visible: false,
            close_rect,
            copy_rect,
            pin_rect,
            ocr_rect,
            edit_rect,
            history_rect,
            qr_outcome: None,
            qr_slot: None,
            qr_cancelled: Arc::new(AtomicBool::new(false)),
            skip_auto_qr_copy: false,
            qr_tooltip: String::new(),
            qr_label: String::new(),
            qr_pill_rect: RECT::default(),
            qr_primary_rect: RECT::default(),
            qr_copy_rect: RECT::default(),
            pending_open_url: None,
            close_action: PreviewCloseAction::None,
            font_title: OwnedFont(unsafe { create_ui_font(dpi, 9, 600, face) }),
            font_sub: OwnedFont(unsafe { create_ui_font(dpi, 8, 400, face) }),
            canvas: Canvas::empty(),
            surface: Some(ToastSurface::default()),
        }
    }

    fn set_qr_outcome(&mut self, outcome: super::qr::QrDecodeOutcome, auto_copied: bool) {
        let is_url = outcome.primary_url().is_some();
        self.qr_label = if is_url {
            "QR · Открыть".to_string()
        } else if auto_copied {
            if outcome.count() > 1 {
                format!("QR ({}) · Скопировано", outcome.count())
            } else {
                "QR · Скопировано".to_string()
            }
        } else if outcome.count() > 1 {
            format!("QR ({}) · Копировать", outcome.count())
        } else {
            "QR · Копировать".to_string()
        };
        self.qr_tooltip = if is_url {
            if auto_copied {
                format!(
                    "Скопировано · {} — открыть ссылку",
                    outcome.preview_text_with_limit(58)
                )
            } else {
                format!("{} — открыть ссылку", outcome.preview_text_with_limit(68))
            }
        } else if auto_copied {
            format!(
                "Скопировано · {} — повторить",
                outcome.preview_text_with_limit(58)
            )
        } else {
            format!("{} — копировать", outcome.preview_text_with_limit(68))
        };

        let dpi = self.dpi;
        // Fallback width until `present()` refines bounds with `DrawTextW(DT_CALCRECT)`.
        let fallback_text_w = if is_url {
            s(82, dpi)
        } else if auto_copied {
            if outcome.count() > 1 {
                s(134, dpi)
            } else {
                s(110, dpi)
            }
        } else if outcome.count() > 1 {
            s(122, dpi)
        } else {
            s(98, dpi)
        };
        self.update_qr_pill_rects(fallback_text_w, is_url);
        self.qr_outcome = Some(outcome);
    }

    fn update_qr_pill_rects(&mut self, text_w: i32, is_url: bool) {
        let dpi = self.dpi;
        let pill_h = s(24, dpi);
        let margin = s(6, dpi);
        let icon_zone = s(23, dpi);
        let text_right_pad = s(8, dpi);
        let copy_zone = if is_url { s(24, dpi) } else { 0 };
        let max_w = (self.well_rect.right - self.well_rect.left - margin * 2).max(s(80, dpi));
        let pill_w = (icon_zone + text_w.max(s(32, dpi)) + text_right_pad + copy_zone).min(max_w);
        let left = self.well_rect.left + margin;
        let bottom = self.well_rect.bottom - margin;
        let top = (bottom - pill_h).max(self.well_rect.top + margin);
        let pill = RECT {
            left,
            top,
            right: left + pill_w,
            bottom,
        };
        self.qr_pill_rect = pill;
        if is_url {
            self.qr_copy_rect = RECT {
                left: pill.right - copy_zone,
                top: pill.top,
                right: pill.right,
                bottom: pill.bottom,
            };
            self.qr_primary_rect = RECT {
                left: pill.left,
                top: pill.top,
                right: self.qr_copy_rect.left,
                bottom: pill.bottom,
            };
        } else {
            self.qr_primary_rect = pill;
            self.qr_copy_rect = RECT::default();
        }
    }

    fn copy_qr_to_clipboard(&mut self, outcome: &super::qr::QrDecodeOutcome) -> bool {
        let joined = outcome.joined_text();
        if super::io::copy_text_to_clipboard(&joined) {
            let msg = if outcome.count() > 1 {
                format!("QR скопированы ({})", outcome.count())
            } else {
                "QR-код скопирован".into()
            };
            self.status_feedback = Some((msg, COL_SUCCESS_TEXT));
            self.elapsed_ms = 0;
            true
        } else {
            self.status_feedback = Some(("Ошибка буфера обмена".into(), COL_WARNING_TEXT));
            false
        }
    }

    fn hit_test(&self, mx: i32, my: i32) -> PreviewHover {
        if !pt_in_rect(self.card_rect, mx, my) {
            PreviewHover::Outside
        } else if pt_in_rect(self.close_rect, mx, my) {
            PreviewHover::Close
        } else if self.qr_outcome.is_some()
            && self.qr_copy_rect.right > self.qr_copy_rect.left
            && pt_in_rect(self.qr_copy_rect, mx, my)
        {
            PreviewHover::QrCopy
        } else if self.qr_outcome.is_some() && pt_in_rect(self.qr_primary_rect, mx, my) {
            PreviewHover::QrPrimary
        } else if pt_in_rect(self.copy_rect, mx, my) {
            PreviewHover::Copy
        } else if pt_in_rect(self.pin_rect, mx, my) {
            PreviewHover::Pin
        } else if pt_in_rect(self.ocr_rect, mx, my) {
            PreviewHover::Ocr
        } else if self.cfg.enable_image_editor_module && pt_in_rect(self.edit_rect, mx, my) {
            PreviewHover::Edit
        } else if pt_in_rect(self.history_rect, mx, my) {
            PreviewHover::History
        } else if pt_in_rect(self.title_rect, mx, my) {
            PreviewHover::Title
        } else if pt_in_rect(self.well_rect, mx, my) {
            PreviewHover::Thumb
        } else {
            PreviewHover::CardBody
        }
    }

    fn tooltip_for(&self, target: PreviewHover) -> Option<(&str, RECT, bool)> {
        match target {
            PreviewHover::Copy => {
                let text = if self.cfg.screenshots_copy_to_clipboard {
                    "Повторно скопировать"
                } else {
                    "Копировать"
                };
                Some((text, self.copy_rect, true))
            }
            PreviewHover::Pin => Some(("Закрепить поверх окон", self.pin_rect, true)),
            PreviewHover::Ocr => Some(("Распознать текст (OCR)", self.ocr_rect, true)),
            PreviewHover::Edit if self.cfg.enable_image_editor_module => {
                Some(("Редактировать", self.edit_rect, true))
            }
            PreviewHover::History => Some(("История скриншотов", self.history_rect, true)),
            PreviewHover::QrPrimary if self.qr_outcome.is_some() => {
                Some((self.qr_tooltip.as_str(), self.qr_pill_rect, true))
            }
            PreviewHover::QrCopy if self.qr_outcome.is_some() => {
                Some(("Скопировать ссылку из QR", self.qr_copy_rect, true))
            }
            PreviewHover::Close => Some(("Закрыть", self.close_rect, false)),
            PreviewHover::Title => Some((self.file_name.as_str(), self.title_rect, false)),
            PreviewHover::Thumb => Some((self.file_name.as_str(), self.well_rect, true)),
            _ => None,
        }
    }

    fn reset_tooltip(&mut self) {
        self.tooltip_target = None;
        self.tooltip_hover_ms = 0;
        self.tooltip_visible = false;
    }

    fn sync_tooltip_target(&mut self, target: PreviewHover) -> bool {
        let next = self.tooltip_for(target).map(|_| target);
        if next != self.tooltip_target {
            let was_visible = self.tooltip_visible;
            self.tooltip_target = next;
            self.tooltip_hover_ms = 0;
            self.tooltip_visible = false;
            return was_visible;
        }
        false
    }

    unsafe fn draw_ghost_button(&mut self, rect: RECT, target: PreviewHover) {
        let is_hov = self.hover_target == target;
        let is_press = is_hov && self.pressed_target == Some(target);
        if is_press {
            self.canvas.draw_rounded_box_alpha(
                rect,
                s(5, self.dpi) as f32,
                color(255, 255, 255),
                0.14,
            );
        } else if is_hov {
            self.canvas.draw_rounded_box_alpha(
                rect,
                s(5, self.dpi) as f32,
                color(255, 255, 255),
                0.08,
            );
        }
    }

    unsafe fn present(&mut self, hwnd: HWND) {
        let w = self.win_w;
        let h = self.win_h;
        let dpi = self.dpi;
        let scale = (dpi as f32 / 96.0).max(1.0);
        let border_w = scale.round().max(1.0);
        let radius = s(TOAST_RADIUS_DP, dpi) as f32;

        let Some(mut surface) = self.surface.take() else {
            return;
        };
        if !surface.ensure(w, h) {
            self.surface = Some(surface);
            return;
        }

        // Fill base surface with card color; `apply_card_mask_and_shadow` masks outer shadow area.
        self.canvas.reset(w, h, COL_CARD);

        // Close button in top-right (ghost style, no border)
        self.draw_ghost_button(self.close_rect, PreviewHover::Close);
        let cr = self.close_rect;
        let close_active = self.hover_target == PreviewHover::Close;
        let cx = (cr.left + cr.right) as f32 * 0.5;
        let cy = (cr.top + cr.bottom) as f32 * 0.5;
        draw_close_x(
            &mut self.canvas,
            cx,
            cy,
            scale * 0.85,
            if close_active {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
        );

        // Thumbnail container well — darker rounded rectangle without inner border
        self.canvas.draw_rounded_box(
            self.well_rect,
            s(6, dpi) as f32,
            COL_SIDEBAR_BG,
            None,
        );

        // Aspect-fitted thumbnail centered inside the well
        let inner_x = self.well_rect.left + 2;
        let inner_y = self.well_rect.top + 2;
        let inner_w = (self.well_rect.right - self.well_rect.left - 4).max(1);
        let inner_h = (self.well_rect.bottom - self.well_rect.top - 4).max(1);
        let fit = (inner_w as f32 / self.thumb_w as f32)
            .min(inner_h as f32 / self.thumb_h as f32)
            .min(1.0);
        let draw_w = ((self.thumb_w as f32 * fit).round() as i32).clamp(1, inner_w);
        let draw_h = ((self.thumb_h as f32 * fit).round() as i32).clamp(1, inner_h);
        let ox = inner_x + (inner_w - draw_w) / 2;
        let oy = inner_y + (inner_h - draw_h) / 2;
        blit_scaled_u32(
            &mut self.canvas,
            &self.thumb_pixels,
            self.thumb_w as i32,
            self.thumb_h as i32,
            ox,
            oy,
            draw_w,
            draw_h,
        );

        // Floating QR detection pill pinned inside bottom-left of the thumbnail well.
        // Measure the real label width via DrawTextW so hit-testing matches rendered pixels at any DPI.
        let qr_is_url = self.qr_outcome.as_ref().map(|o| o.primary_url().is_some());
        let qr_draw_layout = if let Some(is_url) = qr_is_url {
            let mut mr = RECT::default();
            let mut wide: Vec<u16> = self.qr_label.encode_utf16().collect();
            let old_font = SelectObject(surface.mem_dc, self.font_sub.0);
            let _ = DrawTextW(
                surface.mem_dc,
                &mut wide,
                &mut mr,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(surface.mem_dc, old_font);
            let measured_w = (mr.right - mr.left).max(s(32, dpi));
            self.update_qr_pill_rects(measured_w, is_url);

            let pill = self.qr_pill_rect;
            let shadow_off = s(2, dpi).max(1);
            self.canvas.draw_rounded_box_alpha(
                RECT {
                    left: pill.left - s(1, dpi),
                    top: pill.top + shadow_off - s(1, dpi),
                    right: pill.right + s(1, dpi),
                    bottom: pill.bottom + shadow_off,
                },
                s(6, dpi) as f32,
                color(0, 0, 0),
                0.42,
            );
            let pill_hov = matches!(
                self.hover_target,
                PreviewHover::QrPrimary | PreviewHover::QrCopy
            );
            let pill_border = if pill_hov {
                blend_colorref(COL_MENU_BORDER, COL_ACCENT, 0.72)
            } else {
                blend_colorref(COL_MENU_BORDER, COL_ACCENT, 0.45)
            };
            self.canvas.draw_rounded_box(
                pill,
                s(5, dpi) as f32,
                COL_MENU_BG,
                Some((pill_border, border_w)),
            );

            // Highlight hovered segment inside the pill
            if self.hover_target == PreviewHover::QrPrimary {
                let alpha = if self.pressed_target == Some(PreviewHover::QrPrimary) {
                    0.18
                } else {
                    0.11
                };
                self.canvas.draw_rounded_box_alpha(
                    RECT {
                        left: pill.left + 1,
                        top: pill.top + 1,
                        right: self.qr_primary_rect.right - 1,
                        bottom: pill.bottom - 1,
                    },
                    s(4, dpi) as f32,
                    COL_ACCENT,
                    alpha,
                );
            } else if self.hover_target == PreviewHover::QrCopy
                && self.qr_copy_rect.right > self.qr_copy_rect.left
            {
                let alpha = if self.pressed_target == Some(PreviewHover::QrCopy) {
                    0.18
                } else {
                    0.10
                };
                self.canvas.draw_rounded_box_alpha(
                    RECT {
                        left: self.qr_copy_rect.left + 1,
                        top: pill.top + 1,
                        right: pill.right - 1,
                        bottom: pill.bottom - 1,
                    },
                    s(4, dpi) as f32,
                    color(255, 255, 255),
                    alpha,
                );
            }

            let qr_cx = (pill.left + s(13, dpi)) as f32;
            let qr_cy = (pill.top + pill.bottom) as f32 * 0.5;
            let qr_col = if self.hover_target == PreviewHover::QrPrimary {
                COL_TEXT_PRIMARY
            } else {
                COL_ACCENT
            };
            draw_icon_qr(&mut self.canvas, qr_cx, qr_cy, scale * 0.88, qr_col);

            if self.qr_copy_rect.right > self.qr_copy_rect.left {
                self.canvas.draw_vline(
                    self.qr_copy_rect.left,
                    pill.top + s(5, dpi),
                    pill.bottom - s(5, dpi),
                    COL_MENU_BORDER,
                );
                let ccx = (self.qr_copy_rect.left + self.qr_copy_rect.right) as f32 * 0.5;
                let ccy = (self.qr_copy_rect.top + self.qr_copy_rect.bottom) as f32 * 0.5;
                let ccol = if self.hover_target == PreviewHover::QrCopy {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_SECONDARY
                };
                draw_icon_copy(&mut self.canvas, ccx, ccy, scale * 0.86, ccol);
            }

            Some(RECT {
                left: pill.left + s(23, dpi),
                top: pill.top,
                right: self.qr_primary_rect.right - s(6, dpi),
                bottom: pill.bottom,
            })
        } else {
            None
        };

        // Ghost action buttons on bottom bar: Copy, Pin, OCR, (Edit), History
        let action_buttons = [
            (self.copy_rect, PreviewHover::Copy, true),
            (self.pin_rect, PreviewHover::Pin, true),
            (self.ocr_rect, PreviewHover::Ocr, true),
            (
                self.edit_rect,
                PreviewHover::Edit,
                self.cfg.enable_image_editor_module,
            ),
            (self.history_rect, PreviewHover::History, true),
        ];
        for (btn_rect, kind, visible) in action_buttons {
            if !visible {
                continue;
            }
            self.draw_ghost_button(btn_rect, kind);
            let active = self.hover_target == kind;
            let icol = if active {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            };
            let bcx = (btn_rect.left + btn_rect.right) as f32 * 0.5;
            let bcy = (btn_rect.top + btn_rect.bottom) as f32 * 0.5;
            // Optical scale/center adjustments matching unified 1.15 stroke weight across icons.rs
            match kind {
                PreviewHover::Copy => {
                    draw_icon_copy(&mut self.canvas, bcx, bcy, scale * 1.06, icol);
                }
                PreviewHover::Pin => {
                    draw_icon_pin(
                        &mut self.canvas,
                        bcx,
                        bcy - 0.3 * scale,
                        scale * 0.96,
                        icol,
                    );
                }
                PreviewHover::Ocr => {
                    draw_icon_ocr(&mut self.canvas, bcx, bcy, scale * 0.92, icol);
                }
                PreviewHover::Edit => {
                    draw_icon_pencil(
                        &mut self.canvas,
                        bcx + 0.3 * scale,
                        bcy - 0.3 * scale,
                        scale * 1.12,
                        icol,
                    );
                }
                PreviewHover::History => {
                    draw_icon_history(&mut self.canvas, bcx, bcy, scale * 0.96, icol);
                }
                _ => {}
            }
        }

        // Thin 2px auto-hide progress bar flush against the card's bottom edge.
        // Outer rounded corner clipping & anti-aliasing happen in `apply_card_mask_and_shadow`.
        let bar_h = s(2, dpi).max(2);
        let bar_y0 = self.card_rect.bottom - bar_h;
        let remaining_frac =
            1.0 - (self.elapsed_ms as f32 / self.duration_ms.max(1) as f32).clamp(0.0, 1.0);
        let bar_w = (self.card_w as f32 * remaining_frac).round() as i32;
        let bar_active_right = self.card_rect.left + bar_w.clamp(0, self.card_w);
        let bar_color = blend_colorref(COL_CARD, COL_ACCENT, 0.62);
        if bar_active_right > self.card_rect.left {
            self.canvas.fill_rect(
                RECT {
                    left: self.card_rect.left,
                    top: bar_y0,
                    right: bar_active_right,
                    bottom: self.card_rect.bottom,
                },
                bar_color,
            );
        }

        // Compute optional hover tooltip box (drawn over thumbnail well, strictly inside card_rect)
        let tooltip_layout = if self.tooltip_visible && self.pressed_target.is_none() {
            self.tooltip_target
                .and_then(|t| self.tooltip_for(t))
                .map(|(text, anchor, place_above)| {
                    let tip_pad_x = s(8, dpi);
                    let tip_pad_y = s(4, dpi);
                    let tip_margin = s(8, dpi);
                    let max_text_w = (self.card_w - tip_margin * 2 - tip_pad_x * 2).max(s(60, dpi));
                    let mut mr = RECT {
                        left: 0,
                        top: 0,
                        right: max_text_w,
                        bottom: 0,
                    };
                    let mut wide: Vec<u16> = text.encode_utf16().collect();
                    let old_font = SelectObject(surface.mem_dc, self.font_sub.0);
                    let _ = DrawTextW(
                        surface.mem_dc,
                        &mut wide,
                        &mut mr,
                        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    SelectObject(surface.mem_dc, old_font);

                    let text_w = (mr.right - mr.left).clamp(s(24, dpi), max_text_w);
                    let text_h = (mr.bottom - mr.top).max(s(14, dpi));
                    let box_w = text_w + tip_pad_x * 2;
                    let box_h = text_h + tip_pad_y * 2;
                    let anchor_cx = (anchor.left + anchor.right) / 2;
                    let max_left = (self.card_rect.right - tip_margin - box_w)
                        .max(self.card_rect.left + tip_margin);
                    let left = (anchor_cx - box_w / 2).clamp(self.card_rect.left + tip_margin, max_left);
                    let top = if self.tooltip_target == Some(PreviewHover::Thumb) {
                        (self.well_rect.bottom - box_h - s(6, dpi))
                            .max(self.well_rect.top + s(4, dpi))
                    } else if place_above {
                        (anchor.top - s(6, dpi) - box_h).max(self.well_rect.top + s(4, dpi))
                    } else {
                        self.well_rect.top + s(6, dpi)
                    };
                    let box_rect = RECT {
                        left,
                        top,
                        right: left + box_w,
                        bottom: top + box_h,
                    };
                    let text_rect = RECT {
                        left: box_rect.left + tip_pad_x,
                        top: box_rect.top + tip_pad_y,
                        right: box_rect.right - tip_pad_x,
                        bottom: box_rect.bottom - tip_pad_y,
                    };
                    (text.to_string(), box_rect, text_rect)
                })
        } else {
            None
        };

        if let Some((_, box_rect, _)) = &tooltip_layout {
            let shadow_off = s(2, dpi).max(1);
            let shadow_rect = RECT {
                left: box_rect.left - s(1, dpi),
                top: box_rect.top + shadow_off - s(1, dpi),
                right: box_rect.right + s(1, dpi),
                bottom: box_rect.bottom + shadow_off,
            };
            self.canvas.draw_rounded_box_alpha(
                shadow_rect,
                s(6, dpi) as f32,
                color(0, 0, 0),
                0.35,
            );
            self.canvas.draw_rounded_box(
                *box_rect,
                s(5, dpi) as f32,
                COL_MENU_BG,
                Some((COL_MENU_BORDER, border_w)),
            );
        }

        let pixel_count = (w as usize).saturating_mul(h as usize);
        std::ptr::copy_nonoverlapping(
            self.canvas.pixels.as_ptr(),
            surface.bits_ptr.cast::<u32>(),
            pixel_count.min(self.canvas.pixels.len()),
        );

        draw_text_line(
            surface.mem_dc,
            self.font_title.0,
            COL_TEXT_PRIMARY,
            self.title_rect,
            &self.title_label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let (sub_text, sub_col): (&str, COLORREF) = if let Some((ref msg, col)) = self.status_feedback
        {
            (msg.as_str(), col)
        } else {
            (&self.subtitle_label, COL_TEXT_MUTED)
        };
        let pad = s(10, dpi);
        draw_text_line(
            surface.mem_dc,
            self.font_sub.0,
            sub_col,
            RECT {
                left: self.card_rect.left + pad,
                top: self.well_rect.bottom + s(1, dpi),
                right: (self.copy_rect.left - s(6, dpi)).max(self.card_rect.left + pad + s(40, dpi)),
                bottom: self.card_rect.bottom - bar_h - s(1, dpi),
            },
            sub_text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        if let Some(qr_text_rect) = qr_draw_layout {
            draw_text_line(
                surface.mem_dc,
                self.font_sub.0,
                if self.hover_target == PreviewHover::QrPrimary {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_SECONDARY
                },
                qr_text_rect,
                &self.qr_label,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }

        if let Some((ref tip_text, _, text_rect)) = tooltip_layout {
            draw_text_line(
                surface.mem_dc,
                self.font_sub.0,
                COL_TEXT_PRIMARY,
                text_rect,
                tip_text,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }

        let _ = GdiFlush();

        let body_hovered = matches!(
            self.hover_target,
            PreviewHover::CardBody | PreviewHover::Title | PreviewHover::Thumb
        );
        let card_border = if body_hovered {
            blend_colorref(COL_MENU_BORDER, COL_ACCENT, 0.55)
        } else {
            COL_MENU_BORDER
        };
        let dib_pixels = std::slice::from_raw_parts_mut(surface.bits_ptr.cast::<u32>(), pixel_count);
        apply_card_mask_and_shadow(
            dib_pixels,
            w,
            h,
            self.card_rect,
            radius,
            border_w,
            card_border,
            bar_active_right,
            bar_y0,
            scale,
        );

        let pt_dst = POINT {
            x: self.win_x,
            y: self.win_y,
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
            surface.mem_dc,
            Some(&pt_src as *const _),
            COLORREF(0),
            Some(&blend as *const _),
            ULW_ALPHA,
        );

        self.surface = Some(surface);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_preview_window(
    thumb_w: u32,
    thumb_h: u32,
    thumb_pixels: Vec<u32>,
    orig_w: u32,
    orig_h: u32,
    file_path: PathBuf,
    cfg: AppConfig,
    monitor_work_rect: RECT,
    dpi: i32,
    qr_input: Option<super::qr::QrGrayInput>,
) {
    let dpi = dpi.max(96);
    let card_w = s(336, dpi);
    let card_h = s(228, dpi);
    let pad_l = s(SHADOW_PAD_LEFT_DP, dpi);
    let pad_r = s(SHADOW_PAD_RIGHT_DP, dpi);
    let pad_t = s(SHADOW_PAD_TOP_DP, dpi);
    let pad_b = s(SHADOW_PAD_BOTTOM_DP, dpi);
    let win_w = pad_l + card_w + pad_r;
    let win_h = pad_t + card_h + pad_b;
    let margin = s(16, dpi);

    // Position by visible card bounds so invisible shadow padding never shifts the card.
    let card_x = (monitor_work_rect.right - card_w - margin).max(monitor_work_rect.left + margin);
    let card_y = (monitor_work_rect.bottom - card_h - margin).max(monitor_work_rect.top + margin);
    let win_x = card_x - pad_l;
    let win_y = card_y - pad_t;
    let card_rect = RECT {
        left: pad_l,
        top: pad_t,
        right: pad_l + card_w,
        bottom: pad_t + card_h,
    };

    struct RawPreviewGuard(*mut PreviewState);
    impl Drop for RawPreviewGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    drop(Box::from_raw(self.0));
                }
            }
        }
    }

    let mut state_guard = RawPreviewGuard(Box::into_raw(Box::new(PreviewState::new(
        win_x,
        win_y,
        win_w,
        win_h,
        card_rect,
        dpi,
        thumb_w,
        thumb_h,
        thumb_pixels,
        orig_w,
        orig_h,
        file_path,
        cfg,
    ))));
    let state_ptr = state_guard.0;

    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            return;
        };
        let hinstance = HINSTANCE(hmod.0);
        let class_name = PREVIEW_CLASS;

        if !PREVIEW_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(preview_wnd_proc),
                hInstance: hinstance,
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            class_name,
            PCWSTR::null(),
            WS_POPUP,
            win_x,
            win_y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance,
            Some(state_ptr.cast()),
        ) else {
            return;
        };

        // Render initial anti-aliased frame with soft shadow BEFORE showing the window.
        (&mut *state_ptr).present(hwnd);

        let _ = SetTimer(hwnd, PREVIEW_TIMER_ID, PREVIEW_TICK_MS, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            win_x,
            win_y,
            win_w,
            win_h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );

        // Kick off ephemeral QR detection off the UI thread so preview appears with 0 ms delay.
        if let Some(input) = qr_input {
            let slot: Arc<Mutex<Option<super::qr::QrDecodeOutcome>>> =
                Arc::new(Mutex::new(None));
            let cancelled = Arc::clone(&(&*state_ptr).qr_cancelled);
            (&mut *state_ptr).qr_slot = Some(Arc::clone(&slot));
            let hwnd_raw = hwnd.0 as isize;
            let _ = std::thread::Builder::new()
                .name("easilith-preview-qr".into())
                .spawn(move || {
                    if cancelled.load(Ordering::Acquire) {
                        return;
                    }
                    let found = super::qr::decode_qr_input(input);
                    crate::ipc::trim_process_working_set();
                    if cancelled.load(Ordering::Acquire) {
                        return;
                    }
                    if let Some(outcome) = found {
                        if let Ok(mut guard) = slot.lock() {
                            *guard = Some(outcome);
                        }
                        let target = HWND(hwnd_raw as *mut std::ffi::c_void);
                        if !cancelled.load(Ordering::Acquire) && IsWindow(target).as_bool() {
                            let _ = PostMessageW(
                                target,
                                WM_APP_PREVIEW_QR_DONE,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                });
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if IsWindow(hwnd).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
    }

    let boxed = unsafe {
        let p = state_guard.0;
        state_guard.0 = std::ptr::null_mut();
        Box::from_raw(p)
    };

    match boxed.close_action {
        PreviewCloseAction::OpenEditor => {
            let path = boxed.file_path.clone();
            drop(boxed);
            crate::ipc::trim_process_working_set();
            super::spawn_editor_for_file_forced(path);
        }
        PreviewCloseAction::OpenHistory => {
            drop(boxed);
            crate::ipc::trim_process_working_set();
            super::open_or_spawn_history();
        }
        PreviewCloseAction::PinToScreen => {
            let path = boxed.file_path.clone();
            drop(boxed);
            crate::ipc::trim_process_working_set();
            super::pin::run_pin_from_path(path);
        }
        PreviewCloseAction::OpenQrUrl => {
            let url = boxed.pending_open_url.clone();
            drop(boxed);
            crate::ipc::trim_process_working_set();
            if let Some(url) = url {
                crate::ui_common::toast::open_safe_http_url(&url);
            }
        }
        PreviewCloseAction::None => {
            drop(boxed);
            crate::ipc::trim_process_working_set();
        }
    }
}

unsafe extern "system" fn preview_wnd_proc(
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

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PreviewState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE_VAL),
        WM_PAINT => {
            // Surface is owned by UpdateLayeredWindow; validate region without GDI BitBlt.
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let state = &*ptr;
                let cur_id = if state.hover_target == PreviewHover::Outside {
                    IDC_ARROW
                } else {
                    IDC_HAND
                };
                if let Ok(cur) = LoadCursorW(HINSTANCE::default(), cur_id) {
                    SetCursor(cur);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let needs_present = {
                let state = &mut *ptr;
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
                let next_target = state.hit_test(mx, my);
                let next_hovered = next_target != PreviewHover::Outside;
                let changed = next_hovered != state.hovered || next_target != state.hover_target;
                state.hovered = next_hovered;
                state.hover_target = next_target;
                let tip_cleared = state.sync_tooltip_target(next_target);
                changed || tip_cleared
            };
            if needs_present {
                (&mut *ptr).present(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let needs_present = {
                let state = &mut *ptr;
                let changed = state.hovered
                    || state.hover_target != PreviewHover::Outside
                    || state.tooltip_visible;
                state.hovered = false;
                state.tracking_mouse = false;
                state.hover_target = PreviewHover::Outside;
                state.reset_tooltip();
                changed
            };
            if needs_present {
                (&mut *ptr).present(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (hit, needs_present) = {
                let state = &mut *ptr;
                let (mx, my) = unpack_lparam_coords(lparam);
                let h = state.hit_test(mx, my);
                if h != PreviewHover::Outside {
                    state.pressed_target = Some(h);
                    let was_tip = state.tooltip_visible;
                    state.reset_tooltip();
                    let is_btn = matches!(
                        h,
                        PreviewHover::Close
                            | PreviewHover::Copy
                            | PreviewHover::Pin
                            | PreviewHover::Ocr
                            | PreviewHover::Edit
                            | PreviewHover::History
                            | PreviewHover::QrPrimary
                            | PreviewHover::QrCopy
                    );
                    (h, was_tip || is_btn)
                } else {
                    (h, false)
                }
            };
            if hit != PreviewHover::Outside {
                SetCapture(hwnd);
            }
            if needs_present {
                (&mut *ptr).present(hwnd);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let needs_present = {
                let state = &mut *ptr;
                state.pressed_target.take().is_some()
            };
            if needs_present {
                (&mut *ptr).present(hwnd);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONUP => {
            let pressed = {
                let state = &mut *ptr;
                state.pressed_target.take()
            };
            if pressed.is_some() {
                let _ = ReleaseCapture();
            }
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PreviewState;
            if ptr.is_null() {
                return LRESULT(0);
            }
            let (should_destroy, needs_present) = {
                let state = &mut *ptr;
                let (mx, my) = unpack_lparam_coords(lparam);
                let release_target = state.hit_test(mx, my);
                state.hovered = release_target != PreviewHover::Outside;
                state.hover_target = release_target;
                if release_target == PreviewHover::Outside || pressed != Some(release_target) {
                    (false, pressed.is_some())
                } else {
                    match release_target {
                        PreviewHover::Close => {
                            state.close_action = PreviewCloseAction::None;
                            (true, false)
                        }
                        PreviewHover::Copy => {
                            let ok = history::copy_screenshot_file_to_clipboard(&state.file_path);
                            if ok {
                                state.skip_auto_qr_copy = true;
                                state.status_feedback =
                                    Some(("Скопировано в буфер".into(), COL_SUCCESS_TEXT));
                                state.elapsed_ms = 0;
                            }
                            state.reset_tooltip();
                            (false, true)
                        }
                        PreviewHover::QrCopy => {
                            if let Some(outcome) = state.qr_outcome.take() {
                                state.skip_auto_qr_copy = true;
                                let _ = state.copy_qr_to_clipboard(&outcome);
                                state.qr_outcome = Some(outcome);
                            }
                            state.reset_tooltip();
                            (false, true)
                        }
                        PreviewHover::QrPrimary => {
                            let url_to_open = state
                                .qr_outcome
                                .as_ref()
                                .and_then(|o| o.primary_url().map(str::to_string));
                            if let Some(url) = url_to_open {
                                state.pending_open_url = Some(url);
                                state.close_action = PreviewCloseAction::OpenQrUrl;
                                (true, false)
                            } else if let Some(outcome) = state.qr_outcome.take() {
                                state.skip_auto_qr_copy = true;
                                let _ = state.copy_qr_to_clipboard(&outcome);
                                state.qr_outcome = Some(outcome);
                                state.reset_tooltip();
                                (false, true)
                            } else {
                                (false, false)
                            }
                        }
                        PreviewHover::Pin => {
                            state.close_action = PreviewCloseAction::PinToScreen;
                            (true, false)
                        }
                        PreviewHover::Ocr => {
                            if !state.ocr_in_progress {
                                state.ocr_in_progress = true;
                                state.skip_auto_qr_copy = true;
                                state.status_feedback =
                                    Some(("Распознавание текста…".into(), COL_ACCENT));
                                state.elapsed_ms = 0;
                                state.reset_tooltip();
                                let path = state.file_path.clone();
                                let hwnd_raw = hwnd.0 as isize;
                                if std::thread::Builder::new()
                                    .name("easilith-preview-ocr".into())
                                    .spawn(move || {
                                        let res = super::ocr::recognize_file_to_clipboard(&path);
                                        crate::ipc::trim_process_working_set();
                                        let (wp, lp) = match res {
                                            Ok(chars) => (WPARAM(1), LPARAM(chars as isize)),
                                            Err(_) => (WPARAM(0), LPARAM(0)),
                                        };
                                        unsafe {
                                            let target = HWND(hwnd_raw as *mut std::ffi::c_void);
                                            if IsWindow(target).as_bool() {
                                                let _ = PostMessageW(
                                                    target,
                                                    WM_APP_PREVIEW_OCR_DONE,
                                                    wp,
                                                    lp,
                                                );
                                            }
                                        }
                                    })
                                    .is_err()
                                {
                                    state.ocr_in_progress = false;
                                    state.status_feedback =
                                        Some(("OCR недоступен".into(), COL_WARNING_TEXT));
                                }
                            }
                            (false, true)
                        }
                        PreviewHover::History => {
                            state.close_action = PreviewCloseAction::OpenHistory;
                            (true, false)
                        }
                        PreviewHover::Edit
                        | PreviewHover::Title
                        | PreviewHover::Thumb
                        | PreviewHover::CardBody => {
                            state.close_action = if state.cfg.enable_image_editor_module {
                                PreviewCloseAction::OpenEditor
                            } else {
                                PreviewCloseAction::OpenHistory
                            };
                            (true, false)
                        }
                        PreviewHover::Outside => (false, false),
                    }
                }
            };
            if should_destroy {
                let _ = DestroyWindow(hwnd);
            } else if needs_present {
                (&mut *ptr).present(hwnd);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let should_destroy = {
                let state = &mut *ptr;
                let (mx, my) = unpack_lparam_coords(lparam);
                if pt_in_rect(state.card_rect, mx, my) {
                    state.close_action = PreviewCloseAction::None;
                    true
                } else {
                    false
                }
            };
            if should_destroy {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_PREVIEW_OCR_DONE => {
            {
                let state = &mut *ptr;
                state.ocr_in_progress = false;
                if wparam.0 == 1 {
                    let chars = lparam.0.max(0) as usize;
                    if chars == 0 {
                        state.status_feedback = Some(("Текст не найден".into(), COL_WARNING_TEXT));
                    } else {
                        state.status_feedback = Some((
                            format!("Текст скопирован ({})", chars),
                            COL_SUCCESS_TEXT,
                        ));
                    }
                } else {
                    state.status_feedback = Some(("OCR недоступен".into(), COL_WARNING_TEXT));
                }
                state.elapsed_ms = 0;
            }
            (&mut *ptr).present(hwnd);
            LRESULT(0)
        }
        WM_APP_PREVIEW_QR_DONE => {
            let needs_present = {
                let state = &mut *ptr;
                let found = state
                    .qr_slot
                    .as_ref()
                    .and_then(|slot| slot.lock().ok().and_then(|mut g| g.take()));
                if let Some(outcome) = found {
                    let allow_auto_copy = state.cfg.screenshots_auto_qr_mode
                        == crate::config::ScreenshotAutoQrMode::AutoCopy
                        && !state.ocr_in_progress
                        && !state.skip_auto_qr_copy;
                    let auto_copied = if allow_auto_copy {
                        state.copy_qr_to_clipboard(&outcome)
                    } else {
                        false
                    };
                    state.set_qr_outcome(outcome, auto_copied);
                    state.elapsed_ms = 0;
                    true
                } else {
                    false
                }
            };
            if needs_present {
                (&mut *ptr).present(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == PREVIEW_TIMER_ID {
                let (should_destroy, needs_present) = {
                    let state = &mut *ptr;
                    if state.hovered {
                        if state.tooltip_target.is_some()
                            && !state.tooltip_visible
                            && state.pressed_target.is_none()
                        {
                            state.tooltip_hover_ms =
                                state.tooltip_hover_ms.saturating_add(PREVIEW_TICK_MS);
                            if state.tooltip_hover_ms >= TOOLTIP_DELAY_MS {
                                state.tooltip_visible = true;
                                (false, true)
                            } else {
                                (false, false)
                            }
                        } else {
                            (false, false)
                        }
                    } else if !state.ocr_in_progress {
                        state.elapsed_ms = state.elapsed_ms.saturating_add(PREVIEW_TICK_MS);
                        if state.elapsed_ms >= state.duration_ms {
                            (true, false)
                        } else {
                            (false, true)
                        }
                    } else {
                        (false, false)
                    }
                };
                if should_destroy {
                    let _ = KillTimer(hwnd, PREVIEW_TIMER_ID);
                    let _ = DestroyWindow(hwnd);
                } else if needs_present {
                    (&mut *ptr).present(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            (&*ptr).qr_cancelled.store(true, Ordering::Release);
            let _ = KillTimer(hwnd, PREVIEW_TIMER_ID);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn blit_scaled_u32(
    canvas: &mut Canvas,
    src: &[u32],
    src_w: i32,
    src_h: i32,
    dst_x: i32,
    dst_y: i32,
    dst_w: i32,
    dst_h: i32,
) {
    if src_w <= 0 || src_h <= 0 || dst_w <= 0 || dst_h <= 0 {
        return;
    }
    let cw = canvas.width;
    let ch = canvas.height;
    let dst = &mut canvas.pixels;
    for dy in 0..dst_h {
        let py = dst_y + dy;
        if py < 0 || py >= ch {
            continue;
        }
        let sy = ((dy as i64 * src_h as i64) / dst_h as i64).clamp(0, (src_h - 1) as i64) as usize;
        let src_row = sy * (src_w as usize);
        let dst_row = (py as usize) * (cw as usize);
        for dx in 0..dst_w {
            let px = dst_x + dx;
            if px < 0 || px >= cw {
                continue;
            }
            let sx = ((dx as i64 * src_w as i64) / dst_w as i64).clamp(0, (src_w - 1) as i64) as usize;
            dst[dst_row + px as usize] = src[src_row + sx];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::build_preview_title;

    #[test]
    fn builds_human_readable_preview_titles() {
        assert_eq!(
            build_preview_title("2026-12-24_22-21-32_chrome"),
            "Скриншот сохранён · chrome"
        );
        assert_eq!(
            build_preview_title("2026-12-24_22-21-32_firefox_01"),
            "Скриншот сохранён · firefox"
        );
        assert_eq!(
            build_preview_title("2026-12-24_22-21-32_unknown"),
            "Скриншот сохранён"
        );
        assert_eq!(
            build_preview_title("Screenshot_2026-12-24_22-21-32"),
            "Скриншот сохранён"
        );
    }
}
