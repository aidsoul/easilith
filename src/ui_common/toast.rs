use super::{
    create_ui_font, draw_close_x, draw_icon_error, draw_icon_info, draw_icon_update,
    draw_icon_warning, draw_text_line, measure_wrapped_text_height, pt_in_rect, ui_font_face,
    unpack_lparam_coords, Canvas, OwnedFont, COL_ACCENT, COL_BTN_HOVER, COL_CARD, COL_CARD_BORDER,
    COL_ERROR_TEXT, COL_MENU_BORDER, COL_SUCCESS_TEXT, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
    COL_TEXT_SECONDARY, COL_WARNING_TEXT, DT_EDITCONTROL_FLAG,
};
use crate::ipc;
use crate::monitors::{get_monitor_at_cursor, get_primary_monitor};
use std::ffi::OsStr;
use std::mem::size_of;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, GetDC, InvalidateRect, ReleaseDC, SelectObject, SetBkMode, SetDIBitsToDevice,
    BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, FindWindowW,
    GetMessageW, GetWindowLongPtrW, GetWindowRect, IsWindow, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, GWLP_USERDATA, HWND_TOPMOST,
    HTCLIENT, IDC_ARROW, IDC_HAND, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_RESTORE,
    SW_SHOWNOACTIVATE, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT,
    WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

pub const TOAST_CLASS: PCWSTR = w!("EasilithNotificationToast");
pub const WM_APP_OPEN_SYSTEM_TAB: u32 = 0x8026;
const TOAST_TIMER_ID: usize = 1;
const TOAST_TICK_MS: u32 = 50;
const MA_NOACTIVATE_VAL: isize = 3;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TOAST_WIDTH_DP: i32 = 348;

static TOAST_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastSeverity {
    Info,
    Warning,
    Error,
    Update,
}

impl ToastSeverity {
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
            Self::Update => "update",
        }
    }

    pub fn from_arg(s: &str) -> Self {
        match s {
            "warning" => Self::Warning,
            "error" => Self::Error,
            "update" => Self::Update,
            _ => Self::Info,
        }
    }

    fn accent_color(self) -> COLORREF {
        match self {
            Self::Info => COL_ACCENT,
            Self::Warning => COL_WARNING_TEXT,
            Self::Error => COL_ERROR_TEXT,
            Self::Update => COL_SUCCESS_TEXT,
        }
    }
}

/// Safe, whitelisted click action for background toasts (never executes arbitrary commands).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastAction {
    None,
    OpenSettings,
    OpenUpdates,
}

impl ToastAction {
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::OpenSettings => "open_settings",
            Self::OpenUpdates => "open_updates",
        }
    }

    pub fn from_arg(s: &str) -> Self {
        match s {
            "open_settings" => Self::OpenSettings,
            "open_updates" => Self::OpenUpdates,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToastSpec {
    pub title: String,
    pub message: String,
    pub severity: ToastSeverity,
    pub duration_ms: u32,
    pub action: ToastAction,
}

impl ToastSpec {
    pub fn with_action(mut self, action: ToastAction) -> Self {
        self.action = action;
        self
    }

    #[allow(dead_code)]
    pub fn with_duration_ms(mut self, duration_ms: u32) -> Self {
        self.duration_ms = duration_ms.clamp(2000, 15_000);
        self
    }
}

pub fn toast_error(title: impl Into<String>, message: impl Into<String>) -> ToastSpec {
    ToastSpec {
        title: title.into(),
        message: message.into(),
        severity: ToastSeverity::Error,
        duration_ms: 4800,
        action: ToastAction::None,
    }
}

pub fn toast_warning(title: impl Into<String>, message: impl Into<String>) -> ToastSpec {
    ToastSpec {
        title: title.into(),
        message: message.into(),
        severity: ToastSeverity::Warning,
        duration_ms: 4200,
        action: ToastAction::None,
    }
}

#[allow(dead_code)]
pub fn toast_info(title: impl Into<String>, message: impl Into<String>) -> ToastSpec {
    ToastSpec {
        title: title.into(),
        message: message.into(),
        severity: ToastSeverity::Info,
        duration_ms: 3600,
        action: ToastAction::None,
    }
}

#[allow(dead_code)]
pub fn toast_update(version: &str, details: impl Into<String>) -> ToastSpec {
    ToastSpec {
        title: format!("Доступно обновление {}", version),
        message: details.into(),
        severity: ToastSeverity::Update,
        duration_ms: 9500,
        action: ToastAction::OpenSettings,
    }
}

fn sanitize_arg_text(input: &str, max_chars: usize, allow_newline: bool) -> String {
    let mut out = String::with_capacity(input.len().min(max_chars));
    let mut count = 0usize;
    for ch in input.chars() {
        if count >= max_chars {
            break;
        }
        if ch == '\n' && allow_newline {
            out.push('\n');
        } else if ch.is_control() {
            out.push(' ');
        } else {
            out.push(ch);
        }
        count += 1;
    }
    out.trim().to_string()
}

fn close_toast_windows_except(skip_hwnd: HWND) {
    unsafe {
        let mut after = HWND::default();
        for _ in 0..8 {
            let Ok(existing) =
                FindWindowExW(HWND::default(), after, TOAST_CLASS, PCWSTR::null())
            else {
                break;
            };
            if existing.0.is_null() || existing == after {
                break;
            }
            if existing != skip_hwnd {
                let _ = PostMessageW(existing, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            after = existing;
        }
    }
}

/// Closes any currently open `EasilithNotificationToast` window so toasts never stack.
pub fn close_active_toast() {
    close_toast_windows_except(HWND::default());
}

/// Spawns an isolated ephemeral `--toast` child process from the daemon so zero UI/GDI
/// pages are allocated in the resident background process.
pub fn notify_background_toast(spec: &ToastSpec) {
    let Ok(exe_path) = std::env::current_exe() else {
        return;
    };
    let title = sanitize_arg_text(&spec.title, 120, false);
    let message = sanitize_arg_text(&spec.message, 360, true);
    if title.is_empty() && message.is_empty() {
        return;
    }
    let duration_str = spec.duration_ms.clamp(2000, 15_000).to_string();
    let mut cmd = Command::new(exe_path);
    cmd.args([
        OsStr::new("--toast"),
        OsStr::new(spec.severity.as_arg()),
        OsStr::new(&duration_str),
        OsStr::new(spec.action.as_arg()),
        OsStr::new(&title),
        OsStr::new(&message),
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    let _ = cmd.spawn();
}

#[inline]
fn scale_px(px: i32, dpi: i32) -> i32 {
    ((px as i64 * dpi.max(96) as i64) + 48) as i32 / 96
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToastHit {
    None,
    Close,
    Body,
}

struct ToastState {
    width: i32,
    height: i32,
    dpi: i32,
    title: String,
    message: String,
    severity: ToastSeverity,
    action: ToastAction,
    duration_ms: u32,
    elapsed_ms: u32,
    hovered: bool,
    tracking_mouse: bool,
    hover_target: ToastHit,
    pressed_target: Option<ToastHit>,
    clicked_action: bool,
    close_rect: RECT,
    title_rect: RECT,
    body_rect: RECT,
    icon_cx: f32,
    icon_cy: f32,
    font_title: OwnedFont,
    font_body: OwnedFont,
    canvas: Canvas,
}

impl ToastState {
    unsafe fn new(dpi: i32, spec: ToastSpec) -> Self {
        let dpi = dpi.max(96);
        let s = |px: i32| scale_px(px, dpi);
        let face = ui_font_face();
        let font_title = OwnedFont(create_ui_font(dpi, 10, 600, face));
        let font_body = OwnedFont(create_ui_font(dpi, 9, 400, face));

        let width = s(TOAST_WIDTH_DP);
        let pad_left = s(44);
        let pad_right = s(14);
        let close_sz = s(22);
        let close_rect = RECT {
            left: width - s(8) - close_sz,
            top: s(8),
            right: width - s(8),
            bottom: s(8) + close_sz,
        };

        let title_rect = RECT {
            left: pad_left,
            top: s(10),
            right: close_rect.left - s(6),
            bottom: s(28),
        };
        let body_w = (width - pad_left - pad_right).max(s(120));
        let screen_dc = GetDC(HWND::default());
        let body_h = if !screen_dc.0.is_null() {
            let h = measure_wrapped_text_height(screen_dc, font_body.0, &spec.message, body_w);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            h
        } else {
            s(32)
        };
        let body_h = body_h.clamp(s(16), s(140));
        let body_top = s(31);
        let body_rect = RECT {
            left: pad_left,
            top: body_top,
            right: width - pad_right,
            bottom: body_top + body_h,
        };
        let bar_h = s(3).max(2);
        let height = (body_rect.bottom + s(13) + bar_h).max(s(74));

        Self {
            width,
            height,
            dpi,
            title: spec.title,
            message: spec.message,
            severity: spec.severity,
            action: spec.action,
            duration_ms: spec.duration_ms.clamp(2000, 15_000),
            elapsed_ms: 0,
            hovered: false,
            tracking_mouse: false,
            hover_target: ToastHit::None,
            pressed_target: None,
            clicked_action: false,
            close_rect,
            title_rect,
            body_rect,
            icon_cx: s(23) as f32,
            icon_cy: s(24) as f32,
            font_title,
            font_body,
            canvas: Canvas::empty(),
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> ToastHit {
        if pt_in_rect(self.close_rect, x, y) {
            ToastHit::Close
        } else if x >= 0 && x < self.width && y >= 0 && y < self.height {
            ToastHit::Body
        } else {
            ToastHit::None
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
        let scale = dpi as f32 / 96.0;
        let border_w = scale.round().max(1.0);
        let accent = self.severity.accent_color();

        self.canvas.reset(w, h, COL_CARD);

        // Subtle outer 1px border (accent-tinted when hovering a clickable toast)
        let card_border = if self.action != ToastAction::None && self.hover_target == ToastHit::Body
        {
            accent
        } else {
            COL_MENU_BORDER
        };
        self.canvas.draw_rounded_box(
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            scale_px(8, dpi) as f32,
            COL_CARD,
            Some((card_border, border_w)),
        );

        // Left severity accent strip
        let strip_w = scale_px(3, dpi).max(2);
        self.canvas.draw_rounded_box(
            RECT {
                left: scale_px(1, dpi),
                top: scale_px(10, dpi),
                right: scale_px(1, dpi) + strip_w,
                bottom: h - scale_px(10, dpi),
            },
            strip_w as f32 * 0.5,
            accent,
            None,
        );

        // Semantic icon
        match self.severity {
            ToastSeverity::Info => {
                draw_icon_info(
                    &mut self.canvas,
                    self.icon_cx,
                    self.icon_cy,
                    scale * 0.9,
                    accent,
                );
            }
            ToastSeverity::Update => {
                draw_icon_update(
                    &mut self.canvas,
                    self.icon_cx,
                    self.icon_cy,
                    scale * 0.95,
                    accent,
                );
            }
            ToastSeverity::Warning => {
                draw_icon_warning(
                    &mut self.canvas,
                    self.icon_cx,
                    self.icon_cy,
                    scale * 0.9,
                    accent,
                );
            }
            ToastSeverity::Error => {
                draw_icon_error(
                    &mut self.canvas,
                    self.icon_cx,
                    self.icon_cy,
                    scale * 0.9,
                    accent,
                );
            }
        }

        // Close button
        let close_hov = self.hover_target == ToastHit::Close;
        if close_hov {
            self.canvas.draw_rounded_box(
                self.close_rect,
                scale_px(4, dpi) as f32,
                COL_BTN_HOVER,
                Some((COL_CARD_BORDER, border_w)),
            );
        }
        let cx = (self.close_rect.left + self.close_rect.right) as f32 * 0.5;
        let cy = (self.close_rect.top + self.close_rect.bottom) as f32 * 0.5;
        draw_close_x(
            &mut self.canvas,
            cx,
            cy,
            scale * 0.85,
            if close_hov {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
        );

        // Bottom auto-hide progress bar (inset from Win11 rounded corners)
        let bar_h = scale_px(3, dpi).max(2);
        let bar_inset_x = scale_px(8, dpi);
        let bar_y = h - bar_h - scale_px(2, dpi);
        let remaining =
            1.0 - (self.elapsed_ms as f32 / self.duration_ms.max(1) as f32).clamp(0.0, 1.0);
        let bar_w = ((w - bar_inset_x * 2).max(0) as f32 * remaining).round() as i32;
        if bar_w > 0 {
            self.canvas.draw_rounded_box(
                RECT {
                    left: bar_inset_x,
                    top: bar_y,
                    right: bar_inset_x + bar_w,
                    bottom: bar_y + bar_h,
                },
                bar_h as f32 * 0.5,
                accent,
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

                let _ = SetBkMode(mem_dc, TRANSPARENT);
                draw_text_line(
                    mem_dc,
                    self.font_title.0,
                    COL_TEXT_PRIMARY,
                    self.title_rect,
                    &self.title,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                draw_text_line(
                    mem_dc,
                    self.font_body.0,
                    COL_TEXT_SECONDARY,
                    self.body_rect,
                    &self.message,
                    DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL_FLAG | DT_NOPREFIX,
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

/// Displays a non-activating dark toast in the bottom-right corner of the monitor work area
/// and blocks on its message loop until auto-hide or dismissal.
pub fn run_toast_blocking(mut spec: ToastSpec) {
    spec.title = sanitize_arg_text(&spec.title, 120, false);
    spec.message = sanitize_arg_text(&spec.message, 360, true);
    spec.duration_ms = spec.duration_ms.clamp(2000, 15_000);
    if spec.title.is_empty() && spec.message.is_empty() {
        return;
    }
    close_active_toast();

    let mon = get_monitor_at_cursor().or_else(get_primary_monitor);
    let (work_rect, dpi) = mon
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

    let boxed = unsafe { Box::new(ToastState::new(dpi, spec)) };
    let win_w = boxed.width;
    let win_h = boxed.height;
    let margin = scale_px(16, dpi);
    let x = (work_rect.right - win_w - margin).max(work_rect.left + margin);
    let mut y = (work_rect.bottom - win_h - margin).max(work_rect.top + margin);

    // Avoid overlapping an active screenshot preview thumbnail if one is open on the same monitor corner.
    unsafe {
        if let Ok(prev_hwnd) = FindWindowW(w!("EasilithScreenshotPreview"), PCWSTR::null()) {
            if !prev_hwnd.0.is_null() {
                let mut prev_rc = RECT::default();
                if GetWindowRect(prev_hwnd, &mut prev_rc).is_ok()
                    && prev_rc.left < x + win_w
                    && prev_rc.right > x
                    && prev_rc.top < y + win_h
                    && prev_rc.bottom > y
                {
                    let shifted = prev_rc.top - win_h - scale_px(10, dpi);
                    if shifted >= work_rect.top + margin {
                        y = shifted;
                    }
                }
            }
        }
    }

    let action_to_run = unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            drop(boxed);
            return;
        };
        let hinstance = HINSTANCE(hmod.0);

        if !TOAST_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(toast_wnd_proc),
                hInstance: hinstance,
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
                lpszClassName: TOAST_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let raw_state = Box::into_raw(boxed);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            TOAST_CLASS,
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance,
            Some(raw_state.cast()),
        ) else {
            drop(Box::from_raw(raw_state));
            return;
        };

        // Close any concurrently spawned toast so two toasts never overlap on screen.
        close_toast_windows_except(hwnd);

        let corner: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const u32).cast(),
            size_of::<u32>() as u32,
        );

        let _ = SetTimer(hwnd, TOAST_TIMER_ID, TOAST_TICK_MS, None);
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

        if IsWindow(hwnd).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
        let boxed = Box::from_raw(raw_state);
        let action = if boxed.clicked_action {
            boxed.action
        } else {
            ToastAction::None
        };
        drop(boxed);
        action
    };
    ipc::trim_process_working_set();

    if matches!(
        action_to_run,
        ToastAction::OpenSettings | ToastAction::OpenUpdates
    ) {
        let open_updates = action_to_run == ToastAction::OpenUpdates;
        let focused_existing = unsafe {
            if let Ok(existing) = FindWindowW(w!("EasilithSettingsWindow"), PCWSTR::null()) {
                if !existing.0.is_null() && IsWindow(existing).as_bool() {
                    let _ = ShowWindow(existing, SW_RESTORE);
                    let _ = SetForegroundWindow(existing);
                    if open_updates {
                        let _ = PostMessageW(existing, WM_APP_OPEN_SYSTEM_TAB, WPARAM(0), LPARAM(0));
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if !focused_existing {
            if let Ok(exe_path) = std::env::current_exe() {
                let mut cmd = Command::new(exe_path);
                cmd.arg("--settings");
                if open_updates {
                    cmd.arg("--system");
                }
                if let Ok(child) = cmd
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    ipc::allow_foreground_for_pid(child.id());
                }
            }
        }
    }
}

unsafe extern "system" fn toast_wnd_proc(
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

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToastState;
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
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let state = &*ptr;
                let hand = state.hover_target == ToastHit::Close
                    || (state.hover_target == ToastHit::Body
                        && state.action != ToastAction::None);
                let cur_id = if hand { IDC_HAND } else { IDC_ARROW };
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
            let changed = !state.hovered || next != state.hover_target;
            state.hovered = true;
            state.hover_target = next;
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let state = &mut *ptr;
            state.hovered = false;
            state.tracking_mouse = false;
            state.hover_target = ToastHit::None;
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            {
                let state = &mut *ptr;
                let (x, y) = unpack_lparam_coords(lparam);
                state.pressed_target = Some(state.hit_test(x, y));
            }
            SetCapture(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let pressed = {
                let state = &mut *ptr;
                state.pressed_target.take()
            };
            if pressed.is_some() {
                let _ = ReleaseCapture();
            }
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToastState;
            if ptr.is_null() {
                return LRESULT(0);
            }
            let should_destroy = {
                let state = &mut *ptr;
                let (x, y) = unpack_lparam_coords(lparam);
                let released = state.hit_test(x, y);
                if pressed == Some(ToastHit::Close) && released == ToastHit::Close {
                    true
                } else if pressed == Some(ToastHit::Body) && released == ToastHit::Body {
                    if state.action != ToastAction::None {
                        state.clicked_action = true;
                    }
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
        WM_CAPTURECHANGED => {
            let state = &mut *ptr;
            state.pressed_target = None;
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            if wparam.0 == TOAST_TIMER_ID {
                let (expired, repaint) = {
                    let state = &mut *ptr;
                    if !state.hovered {
                        state.elapsed_ms = state.elapsed_ms.saturating_add(TOAST_TICK_MS);
                        if state.elapsed_ms >= state.duration_ms {
                            (true, false)
                        } else {
                            (false, true)
                        }
                    } else {
                        (false, false)
                    }
                };
                if expired {
                    let _ = KillTimer(hwnd, TOAST_TIMER_ID);
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                if repaint {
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
            let _ = KillTimer(hwnd, TOAST_TIMER_ID);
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
