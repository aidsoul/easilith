use super::history;
use crate::config::AppConfig;
use crate::ui_common::{
    color, create_ui_font, draw_close_x, draw_icon_copy, draw_icon_history, draw_icon_ocr,
    draw_icon_pencil, draw_icon_pin, draw_text_line, pt_in_rect, ui_font_face,
    unpack_lparam_coords, Canvas, COL_ACCENT, COL_BG, COL_BTN_BG, COL_BTN_BORDER,
    COL_BTN_BORDER_HOVER, COL_BTN_HOVER, COL_CARD, COL_CARD_BORDER, COL_SUCCESS_TEXT,
    COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY, COL_WARNING_TEXT,
};
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, InvalidateRect, SelectObject, SetBkMode, SetDIBitsToDevice, BITMAPINFO,
    BITMAPINFOHEADER, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, HFONT, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, IsWindow, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    CREATESTRUCTW, GWLP_USERDATA, HWND_TOPMOST, IDC_HAND, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_SHOWNOACTIVATE, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCCREATE, WM_PAINT, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const PREVIEW_TIMER_ID: usize = 1;
const PREVIEW_TICK_MS: u32 = 50;
const MA_NOACTIVATE_VAL: isize = 3;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_PREVIEW_OCR_DONE: u32 = 0x8000 + 41;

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
    );
}

#[inline]
fn s(px: i32, dpi: i32) -> i32 {
    ((px as i64 * dpi.max(96) as i64) + 48) as i32 / 96
}

struct OwnedFont(HFONT);
impl Drop for OwnedFont {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewHover {
    None,
    Close,
    Copy,
    Pin,
    Ocr,
    Edit,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewCloseAction {
    None,
    OpenEditor,
    OpenHistory,
    PinToScreen,
}

struct PreviewState {
    width: i32,
    height: i32,
    dpi: i32,
    thumb_w: u32,
    thumb_h: u32,
    thumb_pixels: Vec<u32>,
    title_label: String,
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
    close_rect: RECT,
    copy_rect: RECT,
    pin_rect: RECT,
    ocr_rect: RECT,
    edit_rect: RECT,
    history_rect: RECT,
    close_action: PreviewCloseAction,
    font_title: OwnedFont,
    font_sub: OwnedFont,
    canvas: Canvas,
}

impl PreviewState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        width: i32,
        height: i32,
        dpi: i32,
        thumb_w: u32,
        thumb_h: u32,
        thumb_pixels: Vec<u32>,
        orig_w: u32,
        orig_h: u32,
        file_path: PathBuf,
        cfg: AppConfig,
    ) -> Self {
        let file_name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Скриншот")
            .to_string();
        let subtitle_label = if cfg.screenshots_copy_to_clipboard {
            format!("{} × {} · В буфере", orig_w, orig_h)
        } else {
            format!("{} × {}", orig_w, orig_h)
        };
        let duration_ms = (cfg.screenshots_preview_duration_sec.clamp(2, 15) as u32) * 1000;
        let close_sz = s(22, dpi);
        let pad = s(8, dpi);
        let close_rect = RECT {
            left: width - pad - close_sz,
            top: s(5, dpi),
            right: width - pad,
            bottom: s(5, dpi) + close_sz,
        };

        // Compact action buttons on the bottom bar right side: [Copy] [Pin] [OCR] [Edit] [History]
        let btn_sz = s(24, dpi);
        let btn_gap = s(4, dpi);
        let bar_h = s(3, dpi).max(2);
        let bottom_bar_h = s(38, dpi);
        let well_bottom = (height - bottom_bar_h).max(s(30, dpi) + 32);
        let btn_top = well_bottom + ((height - bar_h - 1 - well_bottom - btn_sz) / 2).max(s(3, dpi));
        let mut right_edge = width - s(10, dpi);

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
            width,
            height,
            dpi,
            thumb_w,
            thumb_h,
            thumb_pixels,
            title_label: file_name,
            subtitle_label,
            status_feedback: None,
            file_path,
            cfg,
            duration_ms,
            elapsed_ms: 0,
            hovered: false,
            tracking_mouse: false,
            ocr_in_progress: false,
            hover_target: PreviewHover::None,
            pressed_target: None,
            close_rect,
            copy_rect,
            pin_rect,
            ocr_rect,
            edit_rect,
            history_rect,
            close_action: PreviewCloseAction::None,
            font_title: OwnedFont(unsafe { create_ui_font(dpi, 9, 600, face) }),
            font_sub: OwnedFont(unsafe { create_ui_font(dpi, 8, 400, face) }),
            canvas: Canvas::empty(),
        }
    }

    fn hit_test(&self, mx: i32, my: i32) -> PreviewHover {
        if pt_in_rect(self.close_rect, mx, my) {
            PreviewHover::Close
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
        } else {
            PreviewHover::None
        }
    }

    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }

        let w = self.width;
        let h = self.height;
        let dpi = self.dpi;
        let scale = (dpi as f32 / 96.0).max(1.0);
        let border_w = scale.round().max(1.0);

        self.canvas.reset(w, h, COL_BG);

        let border_col = if self.hovered {
            COL_ACCENT
        } else {
            COL_CARD_BORDER
        };
        self.canvas.draw_rounded_box(
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            s(8, dpi) as f32,
            COL_CARD,
            Some((border_col, border_w)),
        );

        // Close button pill
        let cr = self.close_rect;
        let close_hov = self.hover_target == PreviewHover::Close;
        if close_hov {
            self.canvas.draw_rounded_box(
                cr,
                s(5, dpi) as f32,
                COL_BTN_HOVER,
                Some((COL_CARD_BORDER, border_w)),
            );
        }
        let cx = (cr.left + cr.right) as f32 * 0.5;
        let cy = (cr.top + cr.bottom) as f32 * 0.5;
        let x_col = if close_hov {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        };
        draw_close_x(&mut self.canvas, cx, cy, scale * 0.9, x_col);

        // Thumbnail container well
        let pad = s(10, dpi);
        let top_bar_h = s(30, dpi);
        let bottom_bar_h = s(38, dpi);
        let well_rect = RECT {
            left: pad,
            top: top_bar_h,
            right: (w - pad).max(pad + 32),
            bottom: (h - bottom_bar_h).max(top_bar_h + 32),
        };
        self.canvas.draw_rounded_box(
            well_rect,
            s(6, dpi) as f32,
            color(18, 20, 24),
            Some((color(46, 50, 58), border_w)),
        );

        // Aspect-fitted thumbnail centered inside the well
        let inner_x = well_rect.left + 2;
        let inner_y = well_rect.top + 2;
        let inner_w = (well_rect.right - well_rect.left - 4).max(1);
        let inner_h = (well_rect.bottom - well_rect.top - 4).max(1);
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

        // Compact action buttons on bottom bar: Copy, Pin, OCR, (Edit), History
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
            let is_hov = self.hover_target == kind;
            let (bg, bcol, icol) = if is_hov {
                (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
            } else {
                (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
            };
            self.canvas.draw_rounded_box(
                btn_rect,
                s(5, dpi) as f32,
                bg,
                Some((bcol, border_w)),
            );
            let bcx = (btn_rect.left + btn_rect.right) as f32 * 0.5;
            let bcy = (btn_rect.top + btn_rect.bottom) as f32 * 0.5;
            match kind {
                PreviewHover::Copy => draw_icon_copy(&mut self.canvas, bcx, bcy, scale * 0.92, icol),
                PreviewHover::Pin => draw_icon_pin(&mut self.canvas, bcx, bcy, scale * 0.92, icol),
                PreviewHover::Ocr => draw_icon_ocr(&mut self.canvas, bcx, bcy, scale * 0.92, icol),
                PreviewHover::Edit => {
                    draw_icon_pencil(&mut self.canvas, bcx, bcy, scale * 0.92, icol);
                }
                PreviewHover::History => {
                    draw_icon_history(&mut self.canvas, bcx, bcy, scale * 0.92, icol);
                }
                _ => {}
            }
        }

        // Auto-hide progress bar at bottom edge
        let bar_h = s(3, dpi).max(2);
        let bar_y = h - bar_h - 1;
        let remaining_frac =
            1.0 - (self.elapsed_ms as f32 / self.duration_ms.max(1) as f32).clamp(0.0, 1.0);
        let bar_w = ((w - 4) as f32 * remaining_frac).round() as i32;
        if bar_w > 0 {
            self.canvas.draw_rounded_box(
                RECT {
                    left: 2,
                    top: bar_y,
                    right: 2 + bar_w,
                    bottom: bar_y + bar_h,
                },
                1.0,
                COL_ACCENT,
                None,
            );
        }

        // Double-buffered GDI text composite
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

                SetBkMode(mem_dc, TRANSPARENT);
                draw_text_line(
                    mem_dc,
                    self.font_title.0,
                    COL_TEXT_PRIMARY,
                    RECT {
                        left: pad,
                        top: s(4, dpi),
                        right: cr.left - s(6, dpi),
                        bottom: top_bar_h - s(2, dpi),
                    },
                    &self.title_label,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                let (sub_text, sub_col): (&str, COLORREF) = match self.hover_target {
                    PreviewHover::Copy => ("Копировать в буфер", COL_TEXT_SECONDARY),
                    PreviewHover::Pin => ("Закрепить поверх окон", COL_TEXT_SECONDARY),
                    PreviewHover::Ocr => ("Распознать текст (OCR)", COL_TEXT_SECONDARY),
                    PreviewHover::Edit => ("Редактировать", COL_TEXT_SECONDARY),
                    PreviewHover::History => ("История скриншотов", COL_TEXT_SECONDARY),
                    _ => {
                        if let Some((ref msg, col)) = self.status_feedback {
                            (msg.as_str(), col)
                        } else {
                            (&self.subtitle_label, COL_TEXT_MUTED)
                        }
                    }
                };
                draw_text_line(
                    mem_dc,
                    self.font_sub.0,
                    sub_col,
                    RECT {
                        left: pad,
                        top: well_rect.bottom + s(2, dpi),
                        right: (self.copy_rect.left - s(6, dpi)).max(pad + s(40, dpi)),
                        bottom: h - bar_h - s(2, dpi),
                    },
                    sub_text,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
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
) {
    let win_w = s(336, dpi);
    let win_h = s(228, dpi);
    let margin = s(16, dpi);

    let x = (monitor_work_rect.right - win_w - margin).max(monitor_work_rect.left + margin);
    let y = (monitor_work_rect.bottom - win_h - margin).max(monitor_work_rect.top + margin);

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
        win_w,
        win_h,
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
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_HAND).unwrap_or_default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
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

        let corner: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const u32).cast(),
            size_of::<u32>() as u32,
        );

        let _ = SetTimer(hwnd, PREVIEW_TIMER_ID, PREVIEW_TICK_MS, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            win_w,
            win_h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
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
            let cfg = boxed.cfg.clone();
            drop(boxed);
            super::editor::run_editor_blocking_guarded(Some(path), cfg, true);
        }
        PreviewCloseAction::OpenHistory => {
            drop(boxed);
            super::open_or_spawn_history();
        }
        PreviewCloseAction::PinToScreen => {
            let path = boxed.file_path.clone();
            drop(boxed);
            crate::ipc::trim_process_working_set();
            super::pin::run_pin_from_path(path);
        }
        PreviewCloseAction::None => {}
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
            (&mut *ptr).paint(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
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
            let changed = !state.hovered || next_target != state.hover_target;
            state.hovered = true;
            state.hover_target = next_target;
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let state = &mut *ptr;
            state.hovered = false;
            state.tracking_mouse = false;
            state.hover_target = PreviewHover::None;
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            {
                let state = &mut *ptr;
                let (mx, my) = unpack_lparam_coords(lparam);
                state.pressed_target = Some(state.hit_test(mx, my));
            }
            SetCapture(hwnd);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            (*ptr).pressed_target = None;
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
            let should_destroy = {
                let state = &mut *ptr;
                let (mx, my) = unpack_lparam_coords(lparam);
                let inside = mx >= 0 && mx < state.width && my >= 0 && my < state.height;
                if !inside {
                    false
                } else {
                    let release_target = state.hit_test(mx, my);
                    state.hover_target = release_target;
                    if pressed != Some(release_target) {
                        false
                    } else {
                        match release_target {
                            PreviewHover::Close => {
                                state.close_action = PreviewCloseAction::None;
                                true
                            }
                            PreviewHover::Copy => {
                                let ok = history::copy_screenshot_file_to_clipboard(&state.file_path);
                                if ok {
                                    state.status_feedback =
                                        Some(("Скопировано в буфер".into(), COL_SUCCESS_TEXT));
                                    state.hover_target = PreviewHover::None;
                                    state.elapsed_ms = 0;
                                }
                                let _ = InvalidateRect(hwnd, None, false);
                                false
                            }
                            PreviewHover::Pin => {
                                state.close_action = PreviewCloseAction::PinToScreen;
                                true
                            }
                            PreviewHover::Ocr => {
                                if !state.ocr_in_progress {
                                    state.ocr_in_progress = true;
                                    state.status_feedback =
                                        Some(("Распознавание текста…".into(), COL_ACCENT));
                                    state.hover_target = PreviewHover::None;
                                    state.elapsed_ms = 0;
                                    let _ = InvalidateRect(hwnd, None, false);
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
                                                let target =
                                                    HWND(hwnd_raw as *mut std::ffi::c_void);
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
                                        let _ = InvalidateRect(hwnd, None, false);
                                    }
                                }
                                false
                            }
                            PreviewHover::History => {
                                state.close_action = PreviewCloseAction::OpenHistory;
                                true
                            }
                            PreviewHover::Edit | PreviewHover::None => {
                                state.close_action = if state.cfg.enable_image_editor_module {
                                    PreviewCloseAction::OpenEditor
                                } else {
                                    PreviewCloseAction::OpenHistory
                                };
                                true
                            }
                        }
                    }
                }
            };
            if should_destroy {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            (*ptr).close_action = PreviewCloseAction::None;
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_APP_PREVIEW_OCR_DONE => {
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
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_TIMER => {
            let should_destroy = {
                let state = &mut *ptr;
                if wparam.0 == PREVIEW_TIMER_ID && !state.hovered && !state.ocr_in_progress {
                    state.elapsed_ms = state.elapsed_ms.saturating_add(PREVIEW_TICK_MS);
                    if state.elapsed_ms >= state.duration_ms {
                        true
                    } else {
                        let _ = InvalidateRect(hwnd, None, false);
                        false
                    }
                } else {
                    false
                }
            };
            if should_destroy {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, PREVIEW_TIMER_ID);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            PostQuitMessage(0);
            LRESULT(0)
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
