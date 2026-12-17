use crate::config::windows_directory;
use crate::icon::build_dib_icon_payload;
use std::mem::size_of;
use std::sync::OnceLock;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR,
    DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{CreateFontW, DeleteObject, HFONT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, LoadImageW, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED,
};

#[inline]
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[inline]
pub const fn color(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(rgb(r, g, b))
}

// Windows 11 Native Dark Mode (Graphite) + System Blue accent
pub const COL_BG: COLORREF = color(32, 32, 32); // #202020 — standard Win11 dark window background
pub const COL_SIDEBAR_BG: COLORREF = color(27, 27, 27); // #1B1B1B — subtle darker left navigation rail
pub const COL_MENU_BG: COLORREF = color(44, 44, 44); // #2C2C2C — Win11 MenuFlyout surface
pub const COL_CARD: COLORREF = color(43, 43, 43); // #2B2B2B — settings card surface
pub const COL_CARD_BORDER: COLORREF = color(53, 53, 53); // #353535 — subtle 1px structural hairline
pub const COL_MENU_BORDER: COLORREF = color(61, 61, 61); // #3D3D3D — popup flyout border
pub const COL_CARD_ROW_HOVER: COLORREF = color(50, 50, 50); // #323232 — subtle row hover inside cards
pub const COL_ROW_HOVER: COLORREF = color(56, 56, 56); // #383838 — menu hover & active fill
pub const COL_DIVIDER: COLORREF = color(54, 54, 54); // #363636 — hairline divider

pub const COL_TEXT_PRIMARY: COLORREF = color(243, 243, 243); // #F3F3F3
pub const COL_TEXT_SECONDARY: COLORREF = color(206, 206, 206); // #CECECE
pub const COL_TEXT_MUTED: COLORREF = color(158, 158, 158); // #9E9E9E
pub const COL_TEXT_DIM: COLORREF = color(120, 120, 120); // #787878

pub const COL_ACCENT: COLORREF = color(76, 194, 255); // #4CC2FF — Win11 dark accent
pub const COL_ACCENT_HOVER: COLORREF = color(99, 204, 255); // #63CCFF
pub const COL_PRIMARY_BG: COLORREF = color(0, 120, 212); // #0078D4 — system blue for primary Save button
pub const COL_PRIMARY_HOVER: COLORREF = color(24, 136, 224); // #1888E0
pub const COL_PRIMARY_PRESS: COLORREF = color(0, 103, 184); // #0067B8

pub const COL_BTN_BG: COLORREF = color(51, 51, 51); // #333333
pub const COL_BTN_HOVER: COLORREF = color(60, 60, 60); // #3C3C3C
pub const COL_BTN_PRESS: COLORREF = color(44, 44, 44); // #2C2C2C
pub const COL_BTN_BORDER: COLORREF = color(66, 66, 66); // #424242
pub const COL_BTN_BORDER_HOVER: COLORREF = color(78, 78, 78); // #4E4E4E

pub const COL_SEGMENT_WELL: COLORREF = color(35, 35, 35); // #232323 — recessed interval track
pub const COL_SEGMENT_ACTIVE: COLORREF = color(56, 56, 56); // #383838 — selected interval fill

pub const COL_CAPTURE_BG: COLORREF = color(36, 50, 64); // #243240 — muted capture state fill
pub const COL_TOGGLE_OFF_BG: COLORREF = color(43, 43, 43); // #2B2B2B
pub const COL_TOGGLE_OFF_BORDER: COLORREF = color(138, 138, 138); // #8A8A8A
pub const COL_TOGGLE_OFF_KNOB: COLORREF = color(207, 207, 207); // #CFCFCF
pub const COL_TOGGLE_ON_KNOB: COLORREF = color(25, 25, 25); // #191919
pub const COL_ERROR_TEXT: COLORREF = color(244, 135, 113); // #F48771
pub const COL_WARNING_TEXT: COLORREF = color(240, 180, 41); // #F0B429 — Win11 dark amber warning
pub const COL_SUCCESS_TEXT: COLORREF = color(108, 203, 95); // #6CCB5F — Win11 dark green status

pub const COL_DANGER_BG: COLORREF = color(164, 38, 44); // #A4262C — destructive action button fill
pub const COL_DANGER_HOVER: COLORREF = color(196, 43, 28); // #C42B1C — destructive button hover
pub const COL_DANGER_PRESS: COLORREF = color(139, 30, 36); // #8B1E24 — destructive button press
pub const COL_BTN_FOCUS_BORDER: COLORREF = color(118, 206, 255); // #76CEFF — keyboard focus ring

fn has_segoe_ui_variable() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        windows_directory()
            .join("Fonts")
            .join("SegUIVar.ttf")
            .is_file()
    })
}

pub fn ui_font_face() -> PCWSTR {
    if has_segoe_ui_variable() {
        w!("Segoe UI Variable Text")
    } else {
        w!("Segoe UI")
    }
}

pub fn ui_display_font_face() -> PCWSTR {
    if has_segoe_ui_variable() {
        w!("Segoe UI Variable Display")
    } else {
        w!("Segoe UI")
    }
}

pub unsafe fn apply_dark_dwm_frame_colors(
    hwnd: HWND,
    caption_color: COLORREF,
    border_color: COLORREF,
) {
    let dark_mode: u32 = 1;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark_mode as *const _ as *const _,
        size_of::<u32>() as u32,
    );

    let corner_pref = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner_pref as *const _ as *const _,
        size_of::<u32>() as u32,
    );

    let caption_col: u32 = caption_color.0;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_CAPTION_COLOR,
        &caption_col as *const _ as *const _,
        size_of::<u32>() as u32,
    );

    let text_col: u32 = COL_TEXT_PRIMARY.0;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_TEXT_COLOR,
        &text_col as *const _ as *const _,
        size_of::<u32>() as u32,
    );

    let border_col: u32 = border_color.0;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_BORDER_COLOR,
        &border_col as *const _ as *const _,
        size_of::<u32>() as u32,
    );
}

unsafe fn create_ui_font_ex(
    dpi: i32,
    pt: i32,
    weight: i32,
    underline: bool,
    face: PCWSTR,
) -> HFONT {
    let height = -((pt * dpi) / 72);
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        if underline { 1 } else { 0 },
        0,
        1, // DEFAULT_CHARSET
        0, // OUT_DEFAULT_PRECIS
        0, // CLIP_DEFAULT_PRECIS
        5, // CLEARTYPE_QUALITY
        0, // DEFAULT_PITCH | FF_DONTCARE
        face,
    )
}

pub unsafe fn create_ui_font(dpi: i32, pt: i32, weight: i32, face: PCWSTR) -> HFONT {
    create_ui_font_ex(dpi, pt, weight, false, face)
}

pub unsafe fn create_ui_font_underlined(dpi: i32, pt: i32, weight: i32, face: PCWSTR) -> HFONT {
    create_ui_font_ex(dpi, pt, weight, true, face)
}

#[inline]
pub fn pt_in_rect(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

#[inline]
pub fn unpack_lparam_coords(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

/// Loads the shared Win32 `.exe` icon resource (ID = 1) at `size x size`.
/// Returned handle is shared (`LR_SHARED`) and must NOT be destroyed via `DestroyIcon`.
pub unsafe fn load_shared_app_hicon(hinstance: HINSTANCE, size: i32) -> HICON {
    if let Ok(handle) = LoadImageW(
        hinstance,
        PCWSTR(1 as *const u16),
        IMAGE_ICON,
        size,
        size,
        LR_SHARED,
    ) {
        if !handle.0.is_null() {
            return HICON(handle.0);
        }
    }
    HICON::default()
}

/// Loads the embedded Win32 `.exe` icon resource (ID = 1) at `size x size`,
/// falling back to runtime DIB icon creation if the resource is unavailable.
/// Returns `(hicon, is_owned)` where `is_owned == true` must be freed via `DestroyIcon`.
pub unsafe fn load_app_hicon(hinstance: HINSTANCE, size: i32) -> (HICON, bool) {
    let shared = load_shared_app_hicon(hinstance, size);
    if !shared.0.is_null() {
        return (shared, false);
    }

    let payload = build_dib_icon_payload(size.clamp(16, 128) as u32);
    match CreateIconFromResourceEx(&payload, true, 0x0003_0000, size, size, LR_DEFAULTCOLOR) {
        Ok(hicon) => (hicon, true),
        Err(_) => (HICON::default(), false),
    }
}

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// RAII wrapper around a Win32 GDI `HFONT` handle that releases it deterministically on `Drop`.
pub struct OwnedFont(pub HFONT);

impl Drop for OwnedFont {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: Releases the owned GDI font handle created via `create_ui_font`.
            unsafe {
                let _ = DeleteObject(self.0);
            }
            self.0 = HFONT::default();
        }
    }
}
