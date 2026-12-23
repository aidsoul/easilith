use super::{
    apply_dark_dwm_frame_colors, create_ui_font, draw_icon_error, draw_icon_info,
    draw_icon_warning, draw_styled_button_shape, draw_text_line, load_app_hicon,
    measure_text_width, measure_wrapped_text_height, pt_in_rect, to_wide, ui_font_face,
    unpack_lparam_coords, ButtonStyle, Canvas, OwnedFont, COL_ACCENT, COL_BG, COL_CARD,
    COL_CARD_BORDER, COL_DIVIDER, COL_ERROR_TEXT, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
    COL_WARNING_TEXT, DT_EDITCONTROL_FLAG,
};
use crate::ipc;
use crate::monitors::get_primary_monitor;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, GetDC, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, ReleaseDC, SelectObject,
    SetBkMode, SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DT_CENTER, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_LEFT,
    VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindow, LoadCursorW,
    PostQuitMessage, RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HICON, HTCLIENT, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, MSG,
    SWP_NOMOVE, SWP_NOZORDER, SW_SHOW, WINDOW_EX_STYLE, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY,
    WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WM_SETICON, WNDCLASSW, WS_CAPTION,
    WS_CLIPCHILDREN, WS_OVERLAPPED, WS_SYSMENU,
};

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn EnableWindow(hwnd: isize, b_enable: i32) -> i32;
    fn IsWindowEnabled(hwnd: isize) -> i32;
}

const DIALOG_CLASS: PCWSTR = w!("EasilithModalDialog");
const WM_MOUSELEAVE: u32 = 0x02A3;
const DIALOG_WIDTH_DP: i32 = 416;
const FOOTER_HEIGHT_DP: i32 = 54;

static DIALOG_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogTone {
    Info,
    Warning,
    Danger,
}

#[derive(Debug, Clone, Copy)]
pub struct DialogButtonSpec<'a> {
    pub label: &'a str,
    pub style: ButtonStyle,
}

#[derive(Debug, Clone, Copy)]
pub struct DialogSpec<'a> {
    pub title: &'a str,
    pub message: &'a str,
    pub tone: DialogTone,
    pub confirm: DialogButtonSpec<'a>,
    pub cancel: Option<DialogButtonSpec<'a>>,
    /// When `false` and `cancel` is present, keyboard focus starts on the safe Cancel button.
    pub default_confirm: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogResult {
    Confirmed,
    Canceled,
}

/// Template factory for irreversible / destructive confirmations (red Danger button,
/// safe default keyboard focus on "Отмена").
pub fn confirm_destructive(
    owner: HWND,
    title: &str,
    message: &str,
    confirm_label: &str,
) -> bool {
    let spec = DialogSpec {
        title,
        message,
        tone: DialogTone::Danger,
        confirm: DialogButtonSpec {
            label: confirm_label,
            style: ButtonStyle::Danger,
        },
        cancel: Some(DialogButtonSpec {
            label: "Отмена",
            style: ButtonStyle::Secondary,
        }),
        default_confirm: false,
    };
    show_dialog(owner, &spec) == DialogResult::Confirmed
}

/// Template factory for standard two-button confirmations (blue Primary confirm button).
#[allow(dead_code)]
pub fn confirm_action(
    owner: HWND,
    title: &str,
    message: &str,
    confirm_label: &str,
) -> bool {
    let spec = DialogSpec {
        title,
        message,
        tone: DialogTone::Warning,
        confirm: DialogButtonSpec {
            label: confirm_label,
            style: ButtonStyle::Primary,
        },
        cancel: Some(DialogButtonSpec {
            label: "Отмена",
            style: ButtonStyle::Secondary,
        }),
        default_confirm: false,
    };
    show_dialog(owner, &spec) == DialogResult::Confirmed
}

/// Template factory for compact single-button dark notice/error dialogs.
#[allow(dead_code)]
pub fn show_notice(owner: HWND, title: &str, message: &str, tone: DialogTone) {
    let spec = DialogSpec {
        title,
        message,
        tone,
        confirm: DialogButtonSpec {
            label: "ОК",
            style: ButtonStyle::Primary,
        },
        cancel: None,
        default_confirm: true,
    };
    let _ = show_dialog(owner, &spec);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DialogBtn {
    Confirm,
    Cancel,
}

#[inline]
fn scale_px(px: i32, dpi: i32) -> i32 {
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

struct DialogLayout {
    client_w: i32,
    client_h: i32,
    footer_top: i32,
    icon_cx: f32,
    icon_cy: f32,
    text_rect: RECT,
    btn_confirm: RECT,
    btn_cancel: Option<RECT>,
}

struct DialogState {
    dpi: i32,
    tone: DialogTone,
    message: String,
    confirm_label: String,
    confirm_style: ButtonStyle,
    cancel_label: Option<String>,
    cancel_style: ButtonStyle,
    font_body: OwnedFont,
    font_btn: OwnedFont,
    layout: DialogLayout,
    focused: DialogBtn,
    hovered: Option<DialogBtn>,
    pressed: Option<DialogBtn>,
    tracking_mouse: bool,
    result: DialogResult,
    done: bool,
    canvas: Canvas,
}

impl DialogState {
    unsafe fn new(dpi: i32, spec: &DialogSpec<'_>) -> Self {
        let dpi = dpi.max(96);
        let face = ui_font_face();
        let font_body = OwnedFont(create_ui_font(dpi, 10, 400, face));
        let font_btn = OwnedFont(create_ui_font(dpi, 9, 600, face));
        let cancel_label = spec.cancel.map(|b| b.label.to_string());
        let cancel_style = spec
            .cancel
            .map(|b| b.style)
            .unwrap_or(ButtonStyle::Secondary);

        let layout = Self::compute_layout(
            dpi,
            font_body.0,
            font_btn.0,
            spec.message,
            spec.confirm.label,
            cancel_label.as_deref(),
        );
        let focused = if cancel_label.is_some() && !spec.default_confirm {
            DialogBtn::Cancel
        } else {
            DialogBtn::Confirm
        };

        Self {
            dpi,
            tone: spec.tone,
            message: spec.message.to_string(),
            confirm_label: spec.confirm.label.to_string(),
            confirm_style: spec.confirm.style,
            cancel_label,
            cancel_style,
            font_body,
            font_btn,
            layout,
            focused,
            hovered: None,
            pressed: None,
            tracking_mouse: false,
            result: DialogResult::Canceled,
            done: false,
            canvas: Canvas::empty(),
        }
    }

    unsafe fn apply_dpi(&mut self, new_dpi: i32) {
        let new_dpi = new_dpi.max(96);
        if self.dpi == new_dpi {
            return;
        }
        self.dpi = new_dpi;
        let face = ui_font_face();
        self.font_body = OwnedFont(create_ui_font(new_dpi, 10, 400, face));
        self.font_btn = OwnedFont(create_ui_font(new_dpi, 9, 600, face));
        self.layout = Self::compute_layout(
            new_dpi,
            self.font_body.0,
            self.font_btn.0,
            &self.message,
            &self.confirm_label,
            self.cancel_label.as_deref(),
        );
        self.hovered = None;
        self.pressed = None;
    }

    unsafe fn compute_layout(
        dpi: i32,
        font_body: windows::Win32::Graphics::Gdi::HFONT,
        font_btn: windows::Win32::Graphics::Gdi::HFONT,
        message: &str,
        confirm_label: &str,
        cancel_label: Option<&str>,
    ) -> DialogLayout {
        let s = |px: i32| scale_px(px, dpi);
        let client_w = s(DIALOG_WIDTH_DP);
        let pad_x = s(20);
        let pad_top = s(20);
        let pad_bottom = s(20);
        let icon_col_w = s(36);
        let text_left = pad_x + icon_col_w;
        let text_right = client_w - pad_x;
        let text_w = (text_right - text_left).max(s(120));

        let screen_dc = GetDC(HWND::default());
        let (measured_h, confirm_tw, cancel_tw) = if !screen_dc.0.is_null() {
            let h = measure_wrapped_text_height(screen_dc, font_body, message, text_w);
            let cw = measure_text_width(screen_dc, font_btn, confirm_label);
            let xw = cancel_label
                .map(|lbl| measure_text_width(screen_dc, font_btn, lbl))
                .unwrap_or(0);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            (h, cw, xw)
        } else {
            (s(40), s(72), s(64))
        };

        let body_content_h = measured_h.clamp(s(26), s(260));
        let footer_top = pad_top + body_content_h + pad_bottom;
        let footer_h = s(FOOTER_HEIGHT_DP);
        let client_h = footer_top + footer_h;

        let btn_h = s(30);
        let btn_y = footer_top + (footer_h - btn_h) / 2;
        let btn_pad_x = s(28);
        let min_btn_w = s(92);
        let max_btn_w = s(176);
        let confirm_w = (confirm_tw + btn_pad_x).clamp(min_btn_w, max_btn_w);
        let gap = s(8);

        // Standard Windows button order: [Confirm] [Cancel] on right when Cancel exists,
        // keeping the safe Cancel button at the far right edge and focused by default.
        let (btn_confirm, btn_cancel) = if cancel_label.is_some() {
            let cancel_w = (cancel_tw + btn_pad_x).clamp(min_btn_w, max_btn_w);
            let cancel_rect = RECT {
                left: client_w - pad_x - cancel_w,
                top: btn_y,
                right: client_w - pad_x,
                bottom: btn_y + btn_h,
            };
            let confirm_rect = RECT {
                left: cancel_rect.left - gap - confirm_w,
                top: btn_y,
                right: cancel_rect.left - gap,
                bottom: btn_y + btn_h,
            };
            (confirm_rect, Some(cancel_rect))
        } else {
            let confirm_rect = RECT {
                left: client_w - pad_x - confirm_w,
                top: btn_y,
                right: client_w - pad_x,
                bottom: btn_y + btn_h,
            };
            (confirm_rect, None)
        };

        DialogLayout {
            client_w,
            client_h,
            footer_top,
            icon_cx: (pad_x + s(12)) as f32,
            icon_cy: (pad_top + s(12)) as f32,
            text_rect: RECT {
                left: text_left,
                top: pad_top,
                right: text_right,
                bottom: pad_top + body_content_h,
            },
            btn_confirm,
            btn_cancel,
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> Option<DialogBtn> {
        if pt_in_rect(self.layout.btn_confirm, x, y) {
            return Some(DialogBtn::Confirm);
        }
        if let Some(cancel_rect) = self.layout.btn_cancel {
            if pt_in_rect(cancel_rect, x, y) {
                return Some(DialogBtn::Cancel);
            }
        }
        None
    }

    fn mark_finished(&mut self, result: DialogResult) {
        self.result = result;
        self.done = true;
    }

    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);
        let sf = |px: f32| (px * self.dpi.max(96) as f32) / 96.0;
        let border_w = sf(1.0).round().max(1.0);
        let radius = sf(5.0);

        self.canvas.reset(w, h, COL_BG);

        // Footer surface & divider
        self.canvas.draw_rounded_box(
            RECT {
                left: 0,
                top: self.layout.footer_top,
                right: w,
                bottom: h,
            },
            0.0,
            COL_CARD,
            None,
        );
        self.canvas
            .draw_hline(0, w, self.layout.footer_top, COL_DIVIDER);

        // Tone icon
        let icon_scale = self.dpi.max(96) as f32 / 96.0;
        match self.tone {
            DialogTone::Info => {
                draw_icon_info(
                    &mut self.canvas,
                    self.layout.icon_cx,
                    self.layout.icon_cy,
                    icon_scale,
                    COL_ACCENT,
                );
            }
            DialogTone::Warning => {
                draw_icon_warning(
                    &mut self.canvas,
                    self.layout.icon_cx,
                    self.layout.icon_cy,
                    icon_scale,
                    COL_WARNING_TEXT,
                );
            }
            DialogTone::Danger => {
                draw_icon_error(
                    &mut self.canvas,
                    self.layout.icon_cx,
                    self.layout.icon_cy,
                    icon_scale,
                    COL_ERROR_TEXT,
                );
            }
        }

        // Confirm button shape
        draw_styled_button_shape(
            &mut self.canvas,
            self.layout.btn_confirm,
            radius,
            border_w,
            self.confirm_style,
            self.hovered == Some(DialogBtn::Confirm),
            self.pressed == Some(DialogBtn::Confirm),
            self.focused == DialogBtn::Confirm,
        );

        // Optional Cancel button shape
        if let Some(cancel_rect) = self.layout.btn_cancel {
            draw_styled_button_shape(
                &mut self.canvas,
                cancel_rect,
                radius,
                border_w,
                self.cancel_style,
                self.hovered == Some(DialogBtn::Cancel),
                self.pressed == Some(DialogBtn::Cancel),
                self.focused == DialogBtn::Cancel,
            );
        }

        // Composite canvas + ClearType text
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
                    self.font_body.0,
                    COL_TEXT_SECONDARY,
                    self.layout.text_rect,
                    &self.message,
                    DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL_FLAG | DT_NOPREFIX,
                );

                let confirm_text_col: COLORREF = match self.confirm_style {
                    ButtonStyle::Primary | ButtonStyle::Danger => COL_TEXT_PRIMARY,
                    ButtonStyle::Secondary => {
                        if self.hovered == Some(DialogBtn::Confirm)
                            || self.focused == DialogBtn::Confirm
                        {
                            COL_TEXT_PRIMARY
                        } else {
                            COL_TEXT_SECONDARY
                        }
                    }
                };
                draw_text_line(
                    mem_dc,
                    self.font_btn.0,
                    confirm_text_col,
                    self.layout.btn_confirm,
                    &self.confirm_label,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                if let (Some(cancel_rect), Some(cancel_label)) =
                    (self.layout.btn_cancel, self.cancel_label.as_deref())
                {
                    let cancel_text_col = if self.hovered == Some(DialogBtn::Cancel)
                        || self.focused == DialogBtn::Cancel
                    {
                        COL_TEXT_PRIMARY
                    } else {
                        COL_TEXT_SECONDARY
                    };
                    draw_text_line(
                        mem_dc,
                        self.font_btn.0,
                        cancel_text_col,
                        cancel_rect,
                        cancel_label,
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

struct OwnedIcons(Vec<HICON>);

impl Drop for OwnedIcons {
    fn drop(&mut self) {
        unsafe {
            for icon in self.0.drain(..) {
                if !icon.0.is_null() {
                    let _ = DestroyIcon(icon);
                }
            }
        }
    }
}

/// Shows an on-demand dark modal Win32 dialog owned by `owner`.
///
/// IMPORTANT: Callers MUST NOT hold any `RefCell` borrow or `&mut` window state reference
/// across this call, because the modal message loop dispatches messages (such as `WM_PAINT`)
/// to `owner` while the dialog is visible.
pub fn show_dialog(owner: HWND, spec: &DialogSpec<'_>) -> DialogResult {
    let result = unsafe { show_dialog_inner(owner, spec) };
    ipc::trim_process_working_set();
    result
}

unsafe fn show_dialog_inner(owner: HWND, spec: &DialogSpec<'_>) -> DialogResult {
    let Ok(hmod) = GetModuleHandleW(None) else {
        return DialogResult::Canceled;
    };
    let hinstance = HINSTANCE(hmod.0);

    if !DIALOG_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(dialog_wnd_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
            lpszClassName: DIALOG_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }

    let has_valid_owner = !owner.0.is_null() && IsWindow(owner).as_bool();
    let initial_dpi = if has_valid_owner {
        let d = GetDpiForWindow(owner) as i32;
        if d > 0 {
            d
        } else {
            96
        }
    } else {
        get_primary_monitor().map(|m| m.dpi as i32).unwrap_or(96)
    };

    let boxed = Box::new(DialogState::new(initial_dpi, spec));
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WINDOW_EX_STYLE(0);
    let mut adj = RECT {
        left: 0,
        top: 0,
        right: boxed.layout.client_w,
        bottom: boxed.layout.client_h,
    };
    let _ = AdjustWindowRectExForDpi(&mut adj, style, false, ex_style, initial_dpi as u32);
    let win_w = adj.right - adj.left;
    let win_h = adj.bottom - adj.top;

    let work_rect = if has_valid_owner {
        let hmon = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !hmon.is_invalid() && GetMonitorInfoW(hmon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            get_primary_monitor().map(|m| m.rc_work).unwrap_or(RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            })
        }
    } else {
        get_primary_monitor().map(|m| m.rc_work).unwrap_or(RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        })
    };

    let (x, y) = if has_valid_owner && !IsIconic(owner).as_bool() {
        let mut owner_rc = RECT::default();
        if GetWindowRect(owner, &mut owner_rc).is_ok()
            && owner_rc.right > owner_rc.left
            && owner_rc.bottom > owner_rc.top
        {
            let cx = (owner_rc.left + owner_rc.right - win_w) / 2;
            let cy = (owner_rc.top + owner_rc.bottom - win_h) / 2;
            (
                cx.clamp(work_rect.left, (work_rect.right - win_w).max(work_rect.left)),
                cy.clamp(work_rect.top, (work_rect.bottom - win_h).max(work_rect.top)),
            )
        } else {
            (
                (work_rect.left + work_rect.right - win_w) / 2,
                (work_rect.top + work_rect.bottom - win_h) / 2,
            )
        }
    } else {
        (
            (work_rect.left + work_rect.right - win_w) / 2,
            (work_rect.top + work_rect.bottom - win_h) / 2,
        )
    };

    let _owner_guard = OwnerModalGuard::enter(if has_valid_owner {
        owner
    } else {
        HWND::default()
    });

    let title_wide = to_wide(spec.title);
    let raw_state = Box::into_raw(boxed);
    let Ok(hwnd) = CreateWindowExW(
        ex_style,
        DIALOG_CLASS,
        PCWSTR(title_wide.as_ptr()),
        style,
        x,
        y,
        win_w,
        win_h,
        if has_valid_owner {
            owner
        } else {
            HWND::default()
        },
        None,
        hinstance,
        Some(raw_state.cast()),
    ) else {
        drop(Box::from_raw(raw_state));
        return DialogResult::Canceled;
    };

    apply_dark_dwm_frame_colors(hwnd, COL_BG, COL_CARD_BORDER);

    let mut owned_icons = OwnedIcons(Vec::new());
    let (small_icon, small_owned) = load_app_hicon(hinstance, 16);
    if !small_icon.0.is_null() {
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            WPARAM(ICON_SMALL as usize),
            LPARAM(small_icon.0 as isize),
        );
        if small_owned {
            owned_icons.0.push(small_icon);
        }
    }
    let (big_icon, big_owned) = load_app_hicon(hinstance, 32);
    if !big_icon.0.is_null() {
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            WPARAM(ICON_BIG as usize),
            LPARAM(big_icon.0 as isize),
        );
        if big_owned {
            owned_icons.0.push(big_icon);
        }
    }

    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    let _ = InvalidateRect(hwnd, None, false);

    let mut msg = MSG::default();
    let mut external_quit: Option<i32> = None;
    loop {
        if (*raw_state).done {
            break;
        }
        let ret = GetMessageW(&mut msg, HWND::default(), 0, 0).0;
        if ret <= 0 {
            if ret == 0 {
                external_quit = Some(msg.wParam.0 as i32);
            }
            break;
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    // Re-enable owner BEFORE destroying the modal HWND so Windows returns activation
    // cleanly to the owner instead of falling through to a background application.
    drop(_owner_guard);
    if IsWindow(hwnd).as_bool() {
        let _ = DestroyWindow(hwnd);
    }
    let boxed = Box::from_raw(raw_state);
    let result = boxed.result;
    drop(boxed);
    drop(owned_icons);

    if let Some(code) = external_quit {
        PostQuitMessage(code);
    }
    result
}

unsafe extern "system" fn dialog_wnd_proc(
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

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            (&mut *ptr).paint(hwnd);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as i32;
            let new_dpi = if new_dpi > 0 {
                new_dpi
            } else {
                (GetDpiForWindow(hwnd) as i32).max(96)
            };
            let (client_w, client_h) = {
                let state = &mut *ptr;
                state.apply_dpi(new_dpi);
                (state.layout.client_w, state.layout.client_h)
            };
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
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
                WINDOW_EX_STYLE(0),
                new_dpi as u32,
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
                    SWP_NOZORDER,
                );
            } else {
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    0,
                    0,
                    target_w,
                    target_h,
                    SWP_NOMOVE | SWP_NOZORDER,
                );
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let state = &*ptr;
                let cur_id = if state.hovered.is_some() {
                    IDC_HAND
                } else {
                    IDC_ARROW
                };
                if let Ok(cur) = LoadCursorW(HINSTANCE::default(), cur_id) {
                    SetCursor(cur);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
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
            let (x, y) = unpack_lparam_coords(lparam);
            let next = state.hit_test(x, y);
            if next != state.hovered {
                state.hovered = next;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let state = &mut *ptr;
            state.tracking_mouse = false;
            if state.hovered.take().is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let hit = {
                let state = &mut *ptr;
                let (x, y) = unpack_lparam_coords(lparam);
                let hit = state.hit_test(x, y);
                state.pressed = hit;
                if let Some(btn) = hit {
                    state.focused = btn;
                }
                hit
            };
            if hit.is_some() {
                SetCapture(hwnd);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let was_pressed = {
                let state = &mut *ptr;
                state.pressed.take()
            };
            if was_pressed.is_some() {
                let _ = ReleaseCapture();
            }
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
            if ptr.is_null() {
                return LRESULT(0);
            }
            let finish_res = {
                let state = &mut *ptr;
                let (x, y) = unpack_lparam_coords(lparam);
                let released_on = state.hit_test(x, y);
                state.hovered = released_on;
                if let Some(btn) = was_pressed {
                    if released_on == Some(btn) {
                        let res = match btn {
                            DialogBtn::Confirm => DialogResult::Confirmed,
                            DialogBtn::Cancel => DialogResult::Canceled,
                        };
                        state.mark_finished(res);
                        Some(res)
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if finish_res.is_none() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let state = &mut *ptr;
            if state.pressed.take().is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let is_repeat = (lparam.0 & (1 << 30)) != 0;
            if vk == VK_ESCAPE.0 {
                if !is_repeat {
                    (&mut *ptr).mark_finished(DialogResult::Canceled);
                }
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 || vk == VK_SPACE.0 {
                if !is_repeat {
                    let state = &mut *ptr;
                    let res = match state.focused {
                        DialogBtn::Confirm => DialogResult::Confirmed,
                        DialogBtn::Cancel => DialogResult::Canceled,
                    };
                    state.mark_finished(res);
                }
                return LRESULT(0);
            }
            if vk == VK_TAB.0 || vk == VK_LEFT.0 || vk == VK_RIGHT.0 {
                let toggled = {
                    let state = &mut *ptr;
                    if state.layout.btn_cancel.is_some() {
                        state.focused = match state.focused {
                            DialogBtn::Confirm => DialogBtn::Cancel,
                            DialogBtn::Cancel => DialogBtn::Confirm,
                        };
                        true
                    } else {
                        false
                    }
                };
                if toggled {
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            (&mut *ptr).mark_finished(DialogResult::Canceled);
            LRESULT(0)
        }
        WM_DESTROY => {
            (&mut *ptr).done = true;
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
