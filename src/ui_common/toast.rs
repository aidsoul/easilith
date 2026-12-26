use super::{
    draw_close_x, draw_icon_error, draw_icon_info, draw_icon_success, draw_icon_update,
    draw_icon_warning, draw_text_line, measure_text_width, pt_in_rect, to_wide, ui_font_face,
    unpack_lparam_coords, Canvas, OwnedFont, COL_ACCENT, COL_BTN_HOVER, COL_CARD, COL_CARD_BORDER,
    COL_ERROR_TEXT, COL_MENU_BORDER, COL_SUCCESS_TEXT, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
    COL_WARNING_TEXT, DT_EDITCONTROL_FLAG,
};
use crate::ipc;
use crate::monitors::{get_monitor_at_cursor, get_primary_monitor};
use std::ffi::{c_void, OsStr};
use std::mem::size_of;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, GdiFlush, GetDC, ReleaseDC, SelectObject, SetBkMode, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, DT_CALCRECT, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, HBITMAP, HDC, HFONT, HGDIOBJ,
    PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, FindWindowW,
    GetMessageW, GetWindowLongPtrW, GetWindowRect, IsWindow, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow, CREATESTRUCTW, GWLP_USERDATA,
    HTCLIENT, HWND_TOPMOST, IDC_ARROW, IDC_HAND, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_RESTORE,
    SW_SHOWNORMAL, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCCREATE,
    WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: isize,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

pub const TOAST_CLASS: PCWSTR = w!("EasilithNotificationToast");
pub const WM_APP_OPEN_SYSTEM_TAB: u32 = 0x8026;
const TOAST_TIMER_ID: usize = 1;
const TOAST_TICK_MS: u32 = 50;
const MA_NOACTIVATE_VAL: isize = 3;
const WM_MOUSELEAVE: u32 = 0x02A3;

const TOAST_WIDTH_DP: i32 = 360;
const TOAST_MAX_WIDTH_DP: i32 = 408;
pub(crate) const TOAST_RADIUS_DP: i32 = 8;
pub(crate) const SHADOW_PAD_LEFT_DP: i32 = 18;
pub(crate) const SHADOW_PAD_RIGHT_DP: i32 = 18;
pub(crate) const SHADOW_PAD_TOP_DP: i32 = 14;
pub(crate) const SHADOW_PAD_BOTTOM_DP: i32 = 22;

static TOAST_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastSeverity {
    Info,
    Success,
    Warning,
    Error,
    Update,
}

impl ToastSeverity {
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Success => "success",
            Self::Warning => "warning",
            Self::Error => "error",
            Self::Update => "update",
        }
    }

    pub fn from_arg(s: &str) -> Self {
        match s {
            "success" => Self::Success,
            "warning" => Self::Warning,
            "error" => Self::Error,
            "update" => Self::Update,
            _ => Self::Info,
        }
    }

    fn accent_color(self) -> COLORREF {
        match self {
            Self::Info => COL_ACCENT,
            Self::Success => COL_SUCCESS_TEXT,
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

/// Returns `true` only for well-formed `http://` or `https://` URLs with no whitespace,
/// control characters, shell-ambiguous punctuation, or embedded userinfo (`@`).
pub fn is_safe_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '"' | '\'' | '<' | '>' | '\\' | '`')
        })
    {
        return false;
    }
    let rest = if trimmed.len() > 8 && trimmed.as_bytes()[..8].eq_ignore_ascii_case(b"https://") {
        &trimmed[8..]
    } else if trimmed.len() > 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"http://") {
        &trimmed[7..]
    } else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
        && !host.starts_with('.')
        && !host.starts_with(':')
        && !host.contains('@')
}

pub(crate) fn open_safe_http_url(url: &str) {
    if !is_safe_http_url(url) {
        return;
    }
    #[cfg(windows)]
    {
        let op = to_wide("open");
        let target = to_wide(url.trim());
        unsafe {
            let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
                .is_ok();
            let _ = ShellExecuteW(
                0,
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL.0,
            );
            if com_ok {
                CoUninitialize();
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = url;
    }
}

#[derive(Debug, Clone)]
pub struct ToastSpec {
    pub title: String,
    pub message: String,
    pub severity: ToastSeverity,
    pub duration_ms: u32,
    pub action: ToastAction,
    /// Optional validated `http://` / `https://` URL opened when an in-process toast body is clicked.
    /// Never populated from `--toast` CLI arguments.
    pub click_url: Option<String>,
}

impl ToastSpec {
    pub fn with_action(mut self, action: ToastAction) -> Self {
        self.action = action;
        self
    }

    /// Attaches a validated `http://` or `https://` URL to open when the in-process toast is clicked.
    pub fn with_click_url(mut self, url: impl Into<String>) -> Self {
        let candidate = url.into();
        let trimmed = candidate.trim();
        if is_safe_http_url(trimmed) {
            self.click_url = Some(trimmed.to_string());
        }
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
        click_url: None,
    }
}

pub fn toast_warning(title: impl Into<String>, message: impl Into<String>) -> ToastSpec {
    ToastSpec {
        title: title.into(),
        message: message.into(),
        severity: ToastSeverity::Warning,
        duration_ms: 4200,
        action: ToastAction::None,
        click_url: None,
    }
}

pub fn toast_success(title: impl Into<String>, message: impl Into<String>) -> ToastSpec {
    ToastSpec {
        title: title.into(),
        message: message.into(),
        severity: ToastSeverity::Success,
        duration_ms: 3400,
        action: ToastAction::None,
        click_url: None,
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
        click_url: None,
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
        click_url: None,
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
    let Ok(exe_path) = crate::ui_common::resolve_app_exe() else {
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

#[inline]
pub(crate) fn blend_colorref(bg: COLORREF, fg: COLORREF, alpha: f32) -> COLORREF {
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    let br = (bg.0 & 0xFF) as f32;
    let bg_g = ((bg.0 >> 8) & 0xFF) as f32;
    let bb = ((bg.0 >> 16) & 0xFF) as f32;
    let fr = (fg.0 & 0xFF) as f32;
    let fg_g = ((fg.0 >> 8) & 0xFF) as f32;
    let fb = ((fg.0 >> 16) & 0xFF) as f32;
    let r = (br * inv + fr * a).round().clamp(0.0, 255.0) as u32;
    let g = (bg_g * inv + fg_g * a).round().clamp(0.0, 255.0) as u32;
    let b = (bb * inv + fb * a).round().clamp(0.0, 255.0) as u32;
    COLORREF(r | (g << 8) | (b << 16))
}

unsafe fn create_toast_font(dpi: i32, px_at_96: i32, weight: i32, face: PCWSTR) -> HFONT {
    let height = -scale_px(px_at_96, dpi).max(8);
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        1, // DEFAULT_CHARSET
        0, // OUT_DEFAULT_PRECIS
        0, // CLIP_DEFAULT_PRECIS
        5, // CLEARTYPE_QUALITY
        0, // DEFAULT_PITCH | FF_DONTCARE
        face,
    )
}

unsafe fn measure_single_line_height(hdc: HDC, font: HFONT, fallback: i32) -> i32 {
    if hdc.0.is_null() {
        return fallback;
    }
    let old_font = if !font.0.is_null() {
        Some(SelectObject(hdc, font))
    } else {
        None
    };
    let mut rect = RECT::default();
    let mut sample: [u16; 2] = [b'A' as u16, b'g' as u16];
    let _ = DrawTextW(
        hdc,
        &mut sample,
        &mut rect,
        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
    );
    if let Some(prev) = old_font {
        SelectObject(hdc, prev);
    }
    (rect.bottom - rect.top).max(fallback)
}

unsafe fn measure_wrapped_height_bounded(
    hdc: HDC,
    font: HFONT,
    text: &str,
    max_width: i32,
) -> i32 {
    if text.is_empty() || hdc.0.is_null() {
        return 0;
    }
    let old_font = if !font.0.is_null() {
        Some(SelectObject(hdc, font))
    } else {
        None
    };
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: max_width.max(40),
        bottom: 0,
    };
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let _ = DrawTextW(
        hdc,
        &mut wide,
        &mut rect,
        DT_CALCRECT | DT_WORDBREAK | DT_EDITCONTROL_FLAG | DT_LEFT | DT_NOPREFIX,
    );
    if let Some(prev) = old_font {
        SelectObject(hdc, prev);
    }
    (rect.bottom - rect.top).max(0)
}

/// Returns `true` if removing only the final word makes the remaining prefix fit in `max_w`
/// (meaning wrapping would strand a single orphan word on the second line).
unsafe fn has_single_word_orphan(hdc: HDC, font: HFONT, text: &str, max_w: i32) -> bool {
    let Some(last_ws) = text.rfind(|c: char| c.is_whitespace()) else {
        return false;
    };
    let prefix = text[..last_ws].trim_end();
    if prefix.is_empty() {
        return false;
    }
    measure_text_width(hdc, font, prefix) <= max_w
}

/// Reusable 32-bit top-down DIB surface for `UpdateLayeredWindow` per-pixel alpha rendering.
pub(crate) struct ToastSurface {
    pub(crate) mem_dc: HDC,
    dib_bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    pub(crate) bits_ptr: *mut c_void,
    w: i32,
    h: i32,
}

impl Default for ToastSurface {
    fn default() -> Self {
        Self {
            mem_dc: HDC::default(),
            dib_bmp: HBITMAP::default(),
            old_bmp: HGDIOBJ::default(),
            bits_ptr: std::ptr::null_mut(),
            w: 0,
            h: 0,
        }
    }
}

impl ToastSurface {
    pub(crate) unsafe fn ensure(&mut self, w: i32, h: i32) -> bool {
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
        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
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
}

impl Drop for ToastSurface {
    fn drop(&mut self) {
        unsafe {
            self.release_dib();
            if !self.mem_dc.0.is_null() {
                let _ = DeleteDC(self.mem_dc);
                self.mem_dc = HDC::default();
            }
        }
    }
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
fn compute_shadow_alpha(
    px: f32,
    py: f32,
    x: i32,
    y: i32,
    win_w: i32,
    win_h: i32,
    card_cx: f32,
    card_cy: f32,
    card_hx: f32,
    card_hy: f32,
    card_r: f32,
    scale: f32,
) -> f32 {
    let edge_dist = x.min(win_w - 1 - x).min(y).min(win_h - 1 - y).max(0) as f32;
    let fade_w = (4.0 * scale).max(2.0);
    let edge_fade = (edge_dist / fade_w).clamp(0.0, 1.0);
    let edge_fade = edge_fade * edge_fade * (3.0 - 2.0 * edge_fade);
    if edge_fade <= 0.0 {
        return 0.0;
    }

    // Soft downward key shadow + centered ambient halo (Win11 elevation feel).
    let d_key =
        sd_rounded_box(px - card_cx, py - (card_cy + 4.0 * scale), card_hx, card_hy, card_r)
            .max(0.0);
    let inv_key = 1.0 / (5.2 * scale * std::f32::consts::SQRT_2).max(1.0);
    let tk = d_key * inv_key;
    let a_key = 0.34 * (-tk * tk).exp();

    let d_amb =
        sd_rounded_box(px - card_cx, py - (card_cy + 0.8 * scale), card_hx, card_hy, card_r)
            .max(0.0);
    let inv_amb = 1.0 / (3.6 * scale * std::f32::consts::SQRT_2).max(1.0);
    let ta = d_amb * inv_amb;
    let a_amb = 0.18 * (-ta * ta).exp();

    ((1.0 - (1.0 - a_key) * (1.0 - a_amb)) * edge_fade).clamp(0.0, 1.0)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_card_mask_and_shadow(
    pixels: &mut [u32],
    win_w: i32,
    win_h: i32,
    card_rect: RECT,
    radius: f32,
    border_w: f32,
    border_col: COLORREF,
    bar_active_right: i32,
    bar_y0: i32,
    scale: f32,
) {
    if win_w <= 0 || win_h <= 0 {
        return;
    }
    let w_usize = win_w as usize;
    let card_w = (card_rect.right - card_rect.left).max(1) as f32;
    let card_h = (card_rect.bottom - card_rect.top).max(1) as f32;
    let card_cx = (card_rect.left + card_rect.right) as f32 * 0.5;
    let card_cy = (card_rect.top + card_rect.bottom) as f32 * 0.5;
    let card_hx = card_w * 0.5;
    let card_hy = card_h * 0.5;
    let r = radius.min(card_hx).min(card_hy).max(1.0);
    let inner_solid_thresh = -(border_w + 0.75);

    let br = (border_col.0 & 0xFF) as f32;
    let bg = ((border_col.0 >> 8) & 0xFF) as f32;
    let bb = ((border_col.0 >> 16) & 0xFF) as f32;

    for y in 0..win_h {
        let py = y as f32 + 0.5;
        let row = &mut pixels[(y as usize) * w_usize..((y + 1) as usize) * w_usize];
        let in_bar_y = bar_active_right > card_rect.left && y >= bar_y0 && y < card_rect.bottom;

        for (x, px_slot) in row.iter_mut().enumerate() {
            let xi = x as i32;
            let px = xi as f32 + 0.5;
            let d_card = sd_rounded_box(px - card_cx, py - card_cy, card_hx, card_hy, r);

            if d_card <= inner_solid_thresh {
                *px_slot = (*px_slot & 0x00FF_FFFF) | 0xFF00_0000;
            } else if d_card >= 0.5 {
                let a_sh = compute_shadow_alpha(
                    px, py, xi, y, win_w, win_h, card_cx, card_cy, card_hx, card_hy, r, scale,
                );
                let a_u8 = (a_sh * 255.0 + 0.5).clamp(0.0, 255.0) as u32;
                *px_slot = a_u8 << 24;
            } else {
                let cov_card = (0.5 - d_card).clamp(0.0, 1.0);
                let in_active_bar =
                    in_bar_y && xi >= card_rect.left && xi < bar_active_right;
                let border_t = if in_active_bar {
                    0.0
                } else {
                    (d_card + border_w + 0.5).clamp(0.0, 1.0)
                };
                let raw = *px_slot;
                let src_r = ((raw >> 16) & 0xFF) as f32;
                let src_g = ((raw >> 8) & 0xFF) as f32;
                let src_b = (raw & 0xFF) as f32;
                let inv_bt = 1.0 - border_t;
                let cr = src_r * inv_bt + br * border_t;
                let cg = src_g * inv_bt + bg * border_t;
                let cb = src_b * inv_bt + bb * border_t;

                let a_sh = if cov_card >= 0.999 {
                    0.0
                } else {
                    compute_shadow_alpha(
                        px, py, xi, y, win_w, win_h, card_cx, card_cy, card_hx, card_hy, r, scale,
                    )
                };
                // Porter-Duff card OVER black shadow, premultiplied BGRA.
                let out_a = (cov_card + a_sh * (1.0 - cov_card)).clamp(0.0, 1.0);
                let a_u8 = (out_a * 255.0 + 0.5).clamp(0.0, 255.0) as u32;
                let r_u8 = (cr * cov_card + 0.5).clamp(0.0, 255.0) as u32;
                let g_u8 = (cg * cov_card + 0.5).clamp(0.0, 255.0) as u32;
                let b_u8 = (cb * cov_card + 0.5).clamp(0.0, 255.0) as u32;
                *px_slot = (a_u8 << 24) | (r_u8 << 16) | (g_u8 << 8) | b_u8;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToastHit {
    None,
    Close,
    Body,
}

struct ToastState {
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    pad_l: i32,
    pad_t: i32,
    card_w: i32,
    card_h: i32,
    card_rect: RECT,
    dpi: i32,
    title: String,
    message: String,
    body_is_multiline: bool,
    severity: ToastSeverity,
    action: ToastAction,
    click_url: Option<String>,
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
    surface: Option<ToastSurface>,
}

impl ToastState {
    unsafe fn new(dpi: i32, spec: ToastSpec) -> Self {
        let dpi = dpi.max(96);
        let s = |px: i32| scale_px(px, dpi);
        let scale = dpi as f32 / 96.0;
        let face = ui_font_face();
        let font_title = OwnedFont(create_toast_font(dpi, 14, 600, face));
        let font_body = OwnedFont(create_toast_font(dpi, 12, 400, face));

        let pad_l = s(SHADOW_PAD_LEFT_DP);
        let pad_r = s(SHADOW_PAD_RIGHT_DP);
        let pad_t = s(SHADOW_PAD_TOP_DP);
        let pad_b = s(SHADOW_PAD_BOTTOM_DP);

        let base_card_w = s(TOAST_WIDTH_DP);
        let max_card_w = s(TOAST_MAX_WIDTH_DP);
        let icon_pad_l = s(14);
        let icon_sz = s(18);
        let icon_text_gap = s(12);
        let text_offset_l = icon_pad_l + icon_sz + icon_text_gap;
        let close_sz = s(22);
        let close_right_pad = s(10);
        let close_top_pad = s(9);
        let text_close_gap = s(10);
        let reserved_right = close_right_pad + close_sz + text_close_gap;

        let base_text_w = (base_card_w - text_offset_l - reserved_right).max(s(140));
        let max_text_w = (max_card_w - text_offset_l - reserved_right).max(base_text_w);

        let screen_dc = GetDC(HWND::default());
        let title_line_h = measure_single_line_height(screen_dc, font_title.0, s(18));
        let body_line_h = measure_single_line_height(screen_dc, font_body.0, s(16));

        let has_title = !spec.title.is_empty();
        let has_body = !spec.message.is_empty();
        let mut card_w = base_card_w;
        let mut body_is_multiline = false;
        let mut body_h = 0;

        if has_body {
            let has_newline = spec.message.contains('\n');
            let is_compact_meta = spec.message.contains(" · ")
                || !spec.message.chars().any(char::is_whitespace);

            if !has_newline && !screen_dc.0.is_null() {
                let single_w = measure_text_width(screen_dc, font_body.0, &spec.message);
                if single_w <= base_text_w {
                    body_h = body_line_h;
                } else {
                    let orphan = has_single_word_orphan(
                        screen_dc,
                        font_body.0,
                        &spec.message,
                        base_text_w,
                    );
                    if is_compact_meta || orphan {
                        let extra = (single_w - base_text_w + s(4)).min(max_text_w - base_text_w);
                        card_w = (base_card_w + extra).min(max_card_w);
                        body_h = body_line_h;
                    } else {
                        let wrapped = measure_wrapped_height_bounded(
                            screen_dc,
                            font_body.0,
                            &spec.message,
                            base_text_w,
                        );
                        let max_body_h = body_line_h * 4;
                        body_h = wrapped.clamp(body_line_h, max_body_h);
                        body_is_multiline = body_h > body_line_h + s(2);
                    }
                }
            } else if !screen_dc.0.is_null() {
                let wrapped = measure_wrapped_height_bounded(
                    screen_dc,
                    font_body.0,
                    &spec.message,
                    base_text_w,
                );
                let max_body_h = body_line_h * 4;
                body_h = wrapped.clamp(body_line_h, max_body_h);
                body_is_multiline = body_h > body_line_h + s(2);
            } else {
                body_h = body_line_h;
            }
        }

        if !screen_dc.0.is_null() {
            let _ = ReleaseDC(HWND::default(), screen_dc);
        }

        let bar_h = s(2).max(2);
        let text_gap = if has_title && has_body { s(2) } else { 0 };
        let pad_top_card = if has_title && has_body { s(12) } else { s(14) };
        let pad_bot_card = if has_title && has_body { s(12) } else { s(14) };
        let title_h = if has_title { title_line_h } else { 0 };
        let text_block_h = title_h + text_gap + body_h;
        let card_h = (pad_top_card + text_block_h + pad_bot_card + bar_h).max(s(54));

        let win_w = pad_l + card_w + pad_r;
        let win_h = pad_t + card_h + pad_b;
        let card_rect = RECT {
            left: pad_l,
            top: pad_t,
            right: pad_l + card_w,
            bottom: pad_t + card_h,
        };

        let close_rect = RECT {
            left: card_rect.right - close_right_pad - close_sz,
            top: card_rect.top + close_top_pad,
            right: card_rect.right - close_right_pad,
            bottom: card_rect.top + close_top_pad + close_sz,
        };
        let text_left = card_rect.left + text_offset_l;
        let text_right = (close_rect.left - text_close_gap).max(text_left + s(60));
        let title_top = card_rect.top + pad_top_card;
        let title_rect = RECT {
            left: text_left,
            top: title_top,
            right: text_right,
            bottom: title_top + title_h,
        };
        let body_top = if has_title {
            title_rect.bottom + text_gap
        } else {
            title_top
        };
        let body_rect = RECT {
            left: text_left,
            top: body_top,
            right: text_right,
            bottom: body_top + body_h,
        };

        // Compact (1-line or title-only): center icon on the whole text block.
        // Multiline (2+ description lines): center icon on the first line (title).
        let icon_cx = (card_rect.left + icon_pad_l) as f32 + 9.0 * scale;
        let icon_cy = if body_is_multiline && has_title {
            (title_rect.top + title_rect.bottom) as f32 * 0.5
        } else if has_title && has_body {
            (title_rect.top + body_rect.bottom) as f32 * 0.5
        } else if has_title {
            (title_rect.top + title_rect.bottom) as f32 * 0.5
        } else {
            (body_rect.top + body_rect.bottom) as f32 * 0.5
        };

        Self {
            win_x: 0,
            win_y: 0,
            win_w,
            win_h,
            pad_l,
            pad_t,
            card_w,
            card_h,
            card_rect,
            dpi,
            title: spec.title,
            message: spec.message,
            body_is_multiline,
            severity: spec.severity,
            action: spec.action,
            click_url: spec.click_url.filter(|u| is_safe_http_url(u)),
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
            icon_cx,
            icon_cy,
            font_title,
            font_body,
            canvas: Canvas::empty(),
            surface: Some(ToastSurface::default()),
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> ToastHit {
        if pt_in_rect(self.close_rect, x, y) {
            ToastHit::Close
        } else if pt_in_rect(self.card_rect, x, y) {
            ToastHit::Body
        } else {
            ToastHit::None
        }
    }

    unsafe fn present(&mut self, hwnd: HWND) {
        let w = self.win_w;
        let h = self.win_h;
        let dpi = self.dpi;
        let scale = dpi as f32 / 96.0;
        let border_w = scale.round().max(1.0);
        let radius = scale_px(TOAST_RADIUS_DP, dpi) as f32;
        let accent = self.severity.accent_color();
        let bar_color = blend_colorref(COL_CARD, accent, 0.62);

        self.canvas.reset(w, h, COL_CARD);

        // Bottom auto-hide progress bar, flush against the card's bottom edge.
        // Outer rounded clipping & corner anti-aliasing happen in `apply_card_mask_and_shadow`.
        let bar_h = scale_px(2, dpi).max(2);
        let bar_y0 = self.card_rect.bottom - bar_h;
        let remaining =
            1.0 - (self.elapsed_ms as f32 / self.duration_ms.max(1) as f32).clamp(0.0, 1.0);
        let bar_w = (self.card_w as f32 * remaining).round() as i32;
        let bar_active_right = self.card_rect.left + bar_w.clamp(0, self.card_w);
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

        // Semantic icon
        match self.severity {
            ToastSeverity::Info => {
                draw_icon_info(
                    &mut self.canvas,
                    self.icon_cx,
                    self.icon_cy,
                    scale,
                    accent,
                );
            }
            ToastSeverity::Success => {
                draw_icon_success(
                    &mut self.canvas,
                    self.icon_cx,
                    self.icon_cy,
                    scale,
                    accent,
                );
            }
            ToastSeverity::Update => {
                draw_icon_update(
                    &mut self.canvas,
                    self.icon_cx,
                    self.icon_cy,
                    scale * 1.05,
                    accent,
                );
            }
            ToastSeverity::Warning => {
                draw_icon_warning(
                    &mut self.canvas,
                    self.icon_cx,
                    self.icon_cy,
                    scale,
                    accent,
                );
            }
            ToastSeverity::Error => {
                draw_icon_error(
                    &mut self.canvas,
                    self.icon_cx,
                    self.icon_cy,
                    scale,
                    accent,
                );
            }
        }

        // Close button in upper-right corner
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

        let Some(mut surface) = self.surface.take() else {
            return;
        };
        if !surface.ensure(w, h) {
            self.surface = Some(surface);
            return;
        }

        let pixel_count = (w as usize).saturating_mul(h as usize);
        std::ptr::copy_nonoverlapping(
            self.canvas.pixels.as_ptr(),
            surface.bits_ptr.cast::<u32>(),
            pixel_count.min(self.canvas.pixels.len()),
        );

        if !self.title.is_empty() {
            draw_text_line(
                surface.mem_dc,
                self.font_title.0,
                COL_TEXT_PRIMARY,
                self.title_rect,
                &self.title,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
        if !self.message.is_empty() {
            let body_flags = if self.body_is_multiline {
                DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL_FLAG | DT_END_ELLIPSIS | DT_NOPREFIX
            } else {
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX
            };
            draw_text_line(
                surface.mem_dc,
                self.font_body.0,
                COL_TEXT_MUTED,
                self.body_rect,
                &self.message,
                body_flags,
            );
        }

        let _ = GdiFlush();

        let has_click = self.action != ToastAction::None || self.click_url.is_some();
        let card_border = if has_click && self.hover_target == ToastHit::Body {
            accent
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

    let mut boxed = unsafe { Box::new(ToastState::new(dpi, spec)) };
    let card_w = boxed.card_w;
    let card_h = boxed.card_h;
    let margin = scale_px(16, dpi);
    // Position by the visible card bounds so invisible shadow padding never shifts the card.
    let card_x = (work_rect.right - card_w - margin).max(work_rect.left + margin);
    let mut card_y = (work_rect.bottom - card_h - margin).max(work_rect.top + margin);

    // Avoid overlapping an active screenshot preview thumbnail if one is open on the same monitor corner.
    unsafe {
        if let Ok(prev_hwnd) = FindWindowW(w!("EasilithScreenshotPreview"), PCWSTR::null()) {
            if !prev_hwnd.0.is_null() {
                let mut prev_rc = RECT::default();
                if GetWindowRect(prev_hwnd, &mut prev_rc).is_ok() {
                    let prev_dpi = (GetDpiForWindow(prev_hwnd) as i32).max(96);
                    let prev_card_rc = RECT {
                        left: prev_rc.left + scale_px(SHADOW_PAD_LEFT_DP, prev_dpi),
                        top: prev_rc.top + scale_px(SHADOW_PAD_TOP_DP, prev_dpi),
                        right: prev_rc.right - scale_px(SHADOW_PAD_RIGHT_DP, prev_dpi),
                        bottom: prev_rc.bottom - scale_px(SHADOW_PAD_BOTTOM_DP, prev_dpi),
                    };
                    if prev_card_rc.left < card_x + card_w
                        && prev_card_rc.right > card_x
                        && prev_card_rc.top < card_y + card_h
                        && prev_card_rc.bottom > card_y
                    {
                        let shifted = prev_card_rc.top - card_h - scale_px(10, dpi);
                        if shifted >= work_rect.top + margin {
                            card_y = shifted;
                        }
                    }
                }
            }
        }
    }

    let win_x = card_x - boxed.pad_l;
    let win_y = card_y - boxed.pad_t;
    let win_w = boxed.win_w;
    let win_h = boxed.win_h;
    boxed.win_x = win_x;
    boxed.win_y = win_y;

    let (action_to_run, url_to_open) = unsafe {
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
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            TOAST_CLASS,
            PCWSTR::null(),
            WS_POPUP,
            win_x,
            win_y,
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

        // Render first anti-aliased frame with shadow BEFORE revealing the window.
        (&mut *raw_state).present(hwnd);

        let _ = SetTimer(hwnd, TOAST_TIMER_ID, TOAST_TICK_MS, None);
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

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if IsWindow(hwnd).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
        let mut boxed = Box::from_raw(raw_state);
        let result = if boxed.clicked_action {
            (boxed.action, boxed.click_url.take())
        } else {
            (ToastAction::None, None)
        };
        drop(boxed);
        result
    };
    ipc::trim_process_working_set();

    if let Some(url) = url_to_open {
        open_safe_http_url(&url);
        return;
    }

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
            if let Ok(exe_path) = crate::ui_common::resolve_app_exe() {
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
            // Surface is owned by UpdateLayeredWindow; validate region without GDI BitBlt.
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let state = &*ptr;
                let hand = state.hover_target == ToastHit::Close
                    || (state.hover_target == ToastHit::Body
                        && (state.action != ToastAction::None || state.click_url.is_some()));
                let cur_id = if hand { IDC_HAND } else { IDC_ARROW };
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
                let (x, y) = unpack_lparam_coords(lparam);
                let next = state.hit_test(x, y);
                let next_hovered = next != ToastHit::None;
                let changed = next_hovered != state.hovered || next != state.hover_target;
                state.hovered = next_hovered;
                state.hover_target = next;
                changed
            };
            if needs_present {
                (&mut *ptr).present(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let needs_present = {
                let state = &mut *ptr;
                let changed = state.hovered || state.hover_target != ToastHit::None;
                state.hovered = false;
                state.tracking_mouse = false;
                state.hover_target = ToastHit::None;
                changed
            };
            if needs_present {
                (&mut *ptr).present(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let hit = {
                let state = &mut *ptr;
                let (x, y) = unpack_lparam_coords(lparam);
                let h = state.hit_test(x, y);
                if h != ToastHit::None {
                    state.pressed_target = Some(h);
                }
                h
            };
            if hit != ToastHit::None {
                SetCapture(hwnd);
            }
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
                    if state.action != ToastAction::None || state.click_url.is_some() {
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

#[cfg(test)]
mod tests {
    use super::is_safe_http_url;

    #[test]
    fn validates_safe_http_urls_and_rejects_unsafe_inputs() {
        assert!(is_safe_http_url("https://example.com"));
        assert!(is_safe_http_url("http://localhost:8080/test?a=1&b=2#frag"));
        assert!(is_safe_http_url("  https://rust-lang.org/learn  "));

        assert!(!is_safe_http_url(""));
        assert!(!is_safe_http_url("https://"));
        assert!(!is_safe_http_url("https://.evil.com"));
        assert!(!is_safe_http_url("https://google.com@evil.com/login"));
        assert!(!is_safe_http_url("https://example.com\\path"));
        assert!(!is_safe_http_url("https://example.com/\"foo\""));
        assert!(!is_safe_http_url("javascript:void(0)"));
        assert!(!is_safe_http_url("file:///C:/Temp/readme.txt"));
        assert!(!is_safe_http_url("ftp://example.com/archive.zip"));
        assert!(!is_safe_http_url("custom-scheme:open"));
    }
}
