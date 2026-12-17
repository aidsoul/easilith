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
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, DrawTextW, GetDIBits, SelectObject, SetDIBitsToDevice, SetTextColor,
    BITMAPINFO, DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_WORDBREAK, HBITMAP, HDC, HFONT, HGDIOBJ,
};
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

pub fn draw_toggle_row_shapes(
    canvas: &mut Canvas,
    dpi: i32,
    row: RECT,
    checked: bool,
    hovered: bool,
    border_w: f32,
) {
    let s = |px: i32| -> i32 { (px * dpi) / 96 };
    draw_toggle_row_shapes_with_track(canvas, dpi, row, checked, hovered, border_w, row.right - s(10));
}

/// Toggle row whose switch right edge is pinned to an explicit x, leaving room for a
/// trailing chevron (used by overview module rows).
pub fn draw_toggle_row_shapes_with_track(
    canvas: &mut Canvas,
    dpi: i32,
    row: RECT,
    checked: bool,
    hovered: bool,
    border_w: f32,
    track_right: i32,
) {
    let s = |px: i32| -> i32 { (px * dpi) / 96 };
    let sf = |px: f32| -> f32 { (px * dpi as f32) / 96.0 };

    if hovered {
        canvas.draw_rounded_box(row, sf(4.0), COL_CARD_ROW_HOVER, None);
    }

    let track_w = s(38);
    let track_h = s(20);
    let track_left = track_right - track_w;
    let track_top = (row.top + row.bottom - track_h) / 2;
    let track_rect = RECT {
        left: track_left,
        top: track_top,
        right: track_right,
        bottom: track_top + track_h,
    };

    let track_r = (track_rect.bottom - track_rect.top) as f32 * 0.5;
    let (track_col, track_border) = if checked {
        (
            if hovered {
                COL_ACCENT_HOVER
            } else {
                COL_ACCENT
            },
            None,
        )
    } else {
        (
            if hovered {
                COL_BTN_HOVER
            } else {
                COL_TOGGLE_OFF_BG
            },
            Some((COL_TOGGLE_OFF_BORDER, border_w)),
        )
    };
    canvas.draw_rounded_box(track_rect, track_r, track_col, track_border);

    // Concentric WinUI 3 thumb centered in left/right semicircle.
    let pad = sf(4.0).max(3.0);
    let knob_r = (track_r - pad).max(3.5);
    let knob_cx = if checked {
        track_rect.right as f32 - track_r
    } else {
        track_rect.left as f32 + track_r
    };
    let knob_cy = (track_rect.top + track_rect.bottom) as f32 * 0.5;
    let knob_col = if checked {
        COL_TOGGLE_ON_KNOB
    } else if hovered {
        COL_TEXT_PRIMARY
    } else {
        COL_TOGGLE_OFF_KNOB
    };
    canvas.draw_circle(knob_cx, knob_cy, knob_r, knob_col);
}

#[allow(clippy::too_many_arguments)]
pub fn draw_bind_button_shape(
    canvas: &mut Canvas,
    rect: RECT,
    radius: f32,
    border_w: f32,
    enabled: bool,
    capturing: bool,
    hovered: bool,
    pressed: bool,
) {
    let (fill, border) = if capturing {
        (COL_CAPTURE_BG, COL_ACCENT)
    } else if pressed {
        (COL_BTN_PRESS, COL_BTN_BORDER_HOVER)
    } else if hovered {
        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER)
    } else if enabled {
        (COL_BTN_BG, COL_BTN_BORDER)
    } else {
        (COL_CARD, COL_DIVIDER)
    };

    canvas.draw_rounded_box(rect, radius, fill, Some((border, border_w)));
}

pub fn draw_action_button_shape(
    canvas: &mut Canvas,
    rect: RECT,
    radius: f32,
    border_w: f32,
    primary: bool,
    hovered: bool,
    pressed: bool,
) {
    let (fill, border) = if primary {
        let bg = if pressed {
            COL_PRIMARY_PRESS
        } else if hovered {
            COL_PRIMARY_HOVER
        } else {
            COL_PRIMARY_BG
        };
        (bg, None)
    } else {
        let bg = if pressed {
            COL_BTN_PRESS
        } else if hovered {
            COL_BTN_HOVER
        } else {
            COL_BTN_BG
        };
        let brd = if hovered || pressed {
            COL_BTN_BORDER_HOVER
        } else {
            COL_BTN_BORDER
        };
        (bg, Some((brd, border_w)))
    };

    canvas.draw_rounded_box(rect, radius, fill, border);
}

pub fn draw_subtle_button_shape(
    canvas: &mut Canvas,
    rect: RECT,
    radius: f32,
    border_w: f32,
    hovered: bool,
    pressed: bool,
) {
    if pressed {
        canvas.draw_rounded_box(
            rect,
            radius,
            COL_BTN_PRESS,
            Some((COL_BTN_BORDER_HOVER, border_w)),
        );
    } else if hovered {
        canvas.draw_rounded_box(
            rect,
            radius,
            COL_BTN_HOVER,
            Some((COL_BTN_BORDER, border_w)),
        );
    } else {
        canvas.draw_rounded_box(rect, radius, COL_BTN_BG, Some((COL_DIVIDER, border_w)));
    }
}

pub fn draw_chevron_down(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.3 * scale).max(1.1);
    let dx = 3.8 * scale;
    let dy = 2.0 * scale;
    canvas.draw_segment(cx - dx, cy - dy * 0.5, cx, cy + dy, stroke, col);
    canvas.draw_segment(cx, cy + dy, cx + dx, cy - dy * 0.5, stroke, col);
}

pub fn draw_chevron_left(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.4 * scale).max(1.15);
    let dx = 2.4 * scale;
    let dy = 4.2 * scale;
    canvas.draw_segment(cx + dx * 0.5, cy - dy, cx - dx, cy, stroke, col);
    canvas.draw_segment(cx - dx, cy, cx + dx * 0.5, cy + dy, stroke, col);
}

pub fn draw_chevron_right(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.4 * scale).max(1.15);
    let dx = 2.4 * scale;
    let dy = 4.2 * scale;
    canvas.draw_segment(cx - dx * 0.5, cy - dy, cx + dx, cy, stroke, col);
    canvas.draw_segment(cx + dx, cy, cx - dx * 0.5, cy + dy, stroke, col);
}

pub fn draw_close_x(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.35 * scale).max(1.1);
    let d = 3.8 * scale;
    canvas.draw_segment(cx - d, cy - d, cx + d, cy + d, stroke, col);
    canvas.draw_segment(cx + d, cy - d, cx - d, cy + d, stroke, col);
}

pub fn draw_icon_search(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.25 * scale).max(1.1);
    let r = 3.4 * scale;
    let ocx = cx - 1.1 * scale;
    let ocy = cy - 1.1 * scale;
    canvas.draw_circle_ring(ocx, ocy, r, stroke, col);
    let diag = r * 0.707;
    canvas.draw_segment(
        ocx + diag,
        ocy + diag,
        cx + 4.3 * scale,
        cy + 4.3 * scale,
        (1.35 * scale).max(1.15),
        col,
    );
}

pub fn draw_icon_pencil(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    let tip_x = cx - 4.1 * scale;
    let tip_y = cy + 4.1 * scale;
    let sh_lx = cx - 3.0 * scale;
    let sh_ly = cy + 1.4 * scale;
    let sh_rx = cx - 1.4 * scale;
    let sh_ry = cy + 3.0 * scale;
    let top_lx = cx + 1.9 * scale;
    let top_ly = cy - 3.5 * scale;
    let top_rx = cx + 3.5 * scale;
    let top_ry = cy - 1.9 * scale;

    canvas.draw_segment(sh_lx, sh_ly, top_lx, top_ly, stroke, col);
    canvas.draw_segment(sh_rx, sh_ry, top_rx, top_ry, stroke, col);
    canvas.draw_segment(top_lx, top_ly, top_rx, top_ry, stroke, col);
    canvas.draw_segment(sh_lx, sh_ly, tip_x, tip_y, stroke, col);
    canvas.draw_segment(sh_rx, sh_ry, tip_x, tip_y, stroke, col);
    canvas.draw_segment(
        cx + 0.6 * scale,
        cy - 2.2 * scale,
        cx + 2.2 * scale,
        cy - 0.6 * scale,
        stroke,
        col,
    );
}

pub fn draw_icon_copy(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    // Front sheet
    let fx0 = cx - 3.9 * scale;
    let fy0 = cy - 1.5 * scale;
    let fx1 = cx + 1.5 * scale;
    let fy1 = cy + 4.1 * scale;
    canvas.draw_segment(fx0, fy0, fx1, fy0, stroke, col);
    canvas.draw_segment(fx1, fy0, fx1, fy1, stroke, col);
    canvas.draw_segment(fx1, fy1, fx0, fy1, stroke, col);
    canvas.draw_segment(fx0, fy1, fx0, fy0, stroke, col);

    // Back sheet (offset top-right)
    let bx0 = cx - 1.5 * scale;
    let by0 = cy - 4.1 * scale;
    let bx1 = cx + 3.9 * scale;
    let by1 = cy + 1.5 * scale;
    canvas.draw_segment(bx0, by0, bx1, by0, stroke, col);
    canvas.draw_segment(bx1, by0, bx1, by1, stroke, col);
    canvas.draw_segment(bx0, by0, bx0, fy0 - 0.6 * scale, stroke, col);
    canvas.draw_segment(bx1, by1, fx1 + 0.6 * scale, by1, stroke, col);
}

pub fn draw_icon_folder(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    let x0 = cx - 4.6 * scale;
    let x1 = cx + 4.6 * scale;
    let y_top = cy - 3.6 * scale;
    let y_mid = cy - 2.2 * scale;
    let y_bot = cy + 3.6 * scale;
    let tab_x1 = cx - 1.2 * scale;
    let notch_x = cx - 0.2 * scale;

    canvas.draw_segment(x0, y_top, tab_x1, y_top, stroke, col);
    canvas.draw_segment(tab_x1, y_top, notch_x, y_mid, stroke, col);
    canvas.draw_segment(notch_x, y_mid, x1, y_mid, stroke, col);
    canvas.draw_segment(x1, y_mid, x1, y_bot, stroke, col);
    canvas.draw_segment(x1, y_bot, x0, y_bot, stroke, col);
    canvas.draw_segment(x0, y_bot, x0, y_top, stroke, col);
}

pub fn draw_icon_history(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    let x0 = cx - 4.8 * scale;
    let x1 = cx + 4.8 * scale;
    let y0 = cy - 3.8 * scale;
    let y1 = cy + 3.8 * scale;

    // Outer photo frame
    canvas.draw_segment(x0, y0, x1, y0, stroke, col);
    canvas.draw_segment(x1, y0, x1, y1, stroke, col);
    canvas.draw_segment(x1, y1, x0, y1, stroke, col);
    canvas.draw_segment(x0, y1, x0, y0, stroke, col);

    // Mountain silhouette inside frame
    canvas.draw_segment(
        x0 + 1.0 * scale,
        y1 - 1.0 * scale,
        cx - 1.2 * scale,
        cy + 0.2 * scale,
        stroke,
        col,
    );
    canvas.draw_segment(
        cx - 1.2 * scale,
        cy + 0.2 * scale,
        cx + 0.6 * scale,
        cy + 1.8 * scale,
        stroke,
        col,
    );
    canvas.draw_segment(
        cx + 0.6 * scale,
        cy + 1.8 * scale,
        cx + 2.1 * scale,
        cy + 0.3 * scale,
        stroke,
        col,
    );
    canvas.draw_segment(
        cx + 2.1 * scale,
        cy + 0.3 * scale,
        x1 - 0.9 * scale,
        y1 - 1.0 * scale,
        stroke,
        col,
    );

    // Sun dot in top-right quadrant
    canvas.draw_circle(
        cx + 2.0 * scale,
        cy - 1.6 * scale,
        (1.05 * scale).max(0.9),
        col,
    );
}

/// 2x2 grid icon representing "All Modules" in the settings sidebar.
pub fn draw_icon_grid(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    let gap = 1.2 * scale;
    let size = 3.4 * scale;
    let offsets = [
        (-gap - size, -gap - size),
        (gap, -gap - size),
        (-gap - size, gap),
        (gap, gap),
    ];
    for (ox, oy) in offsets {
        let x0 = cx + ox;
        let y0 = cy + oy;
        let x1 = x0 + size;
        let y1 = y0 + size;
        canvas.draw_segment(x0, y0, x1, y0, stroke, col);
        canvas.draw_segment(x1, y0, x1, y1, stroke, col);
        canvas.draw_segment(x1, y1, x0, y1, stroke, col);
        canvas.draw_segment(x0, y1, x0, y0, stroke, col);
    }
}

/// Monitor / window frame icon representing "Windows & Screen" in the settings sidebar.
pub fn draw_icon_windows(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    let x0 = cx - 4.8 * scale;
    let x1 = cx + 4.8 * scale;
    let y0 = cy - 4.0 * scale;
    let y1 = cy + 2.4 * scale;
    // Screen rectangle
    canvas.draw_segment(x0, y0, x1, y0, stroke, col);
    canvas.draw_segment(x1, y0, x1, y1, stroke, col);
    canvas.draw_segment(x1, y1, x0, y1, stroke, col);
    canvas.draw_segment(x0, y1, x0, y0, stroke, col);
    // Stand stem & base
    canvas.draw_segment(cx, y1, cx, cy + 4.4 * scale, stroke, col);
    canvas.draw_segment(
        cx - 2.6 * scale,
        cy + 4.4 * scale,
        cx + 2.6 * scale,
        cy + 4.4 * scale,
        stroke,
        col,
    );
}

/// Minimal sliders/gear icon representing "System" in the settings sidebar.
pub fn draw_icon_gear(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.2 * scale).max(1.05);
    let r_inner = 2.1 * scale;
    let r_outer = 4.2 * scale;
    canvas.draw_circle_ring(cx, cy, r_inner, stroke, col);
    canvas.draw_circle_ring(cx, cy, r_outer, stroke, col);
    let tooth_in = 4.2 * scale;
    let tooth_out = 5.5 * scale;
    for i in 0..4 {
        let ang = (i as f32) * std::f32::consts::FRAC_PI_2;
        let dx = ang.cos();
        let dy = ang.sin();
        canvas.draw_segment(
            cx + dx * tooth_in,
            cy + dy * tooth_in,
            cx + dx * tooth_out,
            cy + dy * tooth_out,
            stroke * 1.15,
            col,
        );
    }
}

/// Renders a Windows 11 dark rounded tooltip flyout over the current off-screen `mem_dc` buffer.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_tooltip_overlay(
    mem_dc: HDC,
    canvas: &mut Canvas,
    bmi: &BITMAPINFO,
    old_bmp: HGDIOBJ,
    mem_bmp: HBITMAP,
    width: i32,
    height: i32,
    font: HFONT,
    dpi: i32,
    anchor: RECT,
    text: &str,
) {
    if text.is_empty() || width <= 0 || height <= 0 {
        return;
    }
    let s = |px: i32| -> i32 { (px * dpi) / 96 };
    let sf = |px: f32| -> f32 { (px * dpi as f32) / 96.0 };

    let pad_x = s(10);
    let pad_y = s(6);
    let margin = s(10);
    let max_text_w = (width - margin * 2 - pad_x * 2).min(s(340)).max(s(120));

    let mut measure_rect = RECT {
        left: 0,
        top: 0,
        right: max_text_w,
        bottom: 0,
    };
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let old_font = SelectObject(mem_dc, font);
    let _ = DrawTextW(
        mem_dc,
        &mut wide,
        &mut measure_rect,
        DT_CALCRECT | DT_WORDBREAK | DT_LEFT | DT_NOPREFIX,
    );
    SelectObject(mem_dc, old_font);

    let text_w = ((measure_rect.right - measure_rect.left) + s(4)).clamp(s(40), max_text_w + s(4));
    let text_h = (measure_rect.bottom - measure_rect.top).max(s(14));
    let box_w = (text_w + pad_x * 2).min(width - margin * 2);
    let box_h = text_h + pad_y * 2;

    let anchor_cx = (anchor.left + anchor.right) / 2;
    let max_left = (width - margin - box_w).max(margin);
    let left = (anchor_cx - box_w / 2).clamp(margin, max_left);

    let gap = s(6);
    let top = if anchor.top - gap - box_h >= margin {
        anchor.top - gap - box_h
    } else if anchor.bottom + gap + box_h <= height - margin {
        anchor.bottom + gap
    } else {
        (height - margin - box_h).max(margin)
    };

    let box_rect = RECT {
        left,
        top,
        right: left + box_w,
        bottom: top + box_h,
    };
    let text_rect = RECT {
        left: box_rect.left + pad_x,
        top: box_rect.top + pad_y,
        right: box_rect.right - pad_x,
        bottom: box_rect.bottom - pad_y,
    };

    // Read back rendered scene + text into canvas so the rounded tooltip blends cleanly over it.
    let mut readback_bmi = *bmi;
    SelectObject(mem_dc, old_bmp);
    let _ = GetDIBits(
        mem_dc,
        mem_bmp,
        0,
        height as u32,
        Some(canvas.pixels.as_mut_ptr().cast()),
        &mut readback_bmi,
        DIB_RGB_COLORS,
    );
    SelectObject(mem_dc, mem_bmp);

    let border_w = sf(1.0).round().max(1.0);
    canvas.draw_rounded_box(
        box_rect,
        sf(6.0),
        COL_MENU_BG,
        Some((COL_MENU_BORDER, border_w)),
    );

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
        bmi,
        DIB_RGB_COLORS,
    );

    draw_text_line(
        mem_dc,
        font,
        COL_TEXT_SECONDARY,
        text_rect,
        text,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
    );
}

/// Off-screen 32-bit BGRA software canvas for sub-pixel anti-aliased SDF geometry.
pub struct Canvas {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

impl Canvas {
    pub fn empty() -> Self {
        Self {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        }
    }

    pub fn reset(&mut self, width: i32, height: i32, bg: COLORREF) {
        let w = width.max(1);
        let h = height.max(1);
        let len = (w as usize).saturating_mul(h as usize);
        let packed = colorref_to_bgra(bg);
        self.width = w;
        self.height = h;
        if self.pixels.len() == len {
            self.pixels.fill(packed);
        } else {
            self.pixels.clear();
            self.pixels.resize(len, packed);
        }
    }

    pub fn draw_rounded_box(
        &mut self,
        rect: RECT,
        radius: f32,
        fill: COLORREF,
        border: Option<(COLORREF, f32)>,
    ) {
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w <= 0 || h <= 0 {
            return;
        }

        let cx = (rect.left + rect.right) as f32 * 0.5;
        let cy = (rect.top + rect.bottom) as f32 * 0.5;
        let hx = w as f32 * 0.5;
        let hy = h as f32 * 0.5;
        let r = radius.min(hx).min(hy).max(0.0);

        let x0 = (rect.left - 1).max(0);
        let y0 = (rect.top - 1).max(0);
        let x1 = (rect.right + 1).min(self.width);
        let y1 = (rect.bottom + 1).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let fill_rgb = colorref_to_rgb(fill);
        let fill_packed = pack_bgra(fill_rgb.0, fill_rgb.1, fill_rgb.2);
        let stride = self.width as usize;

        if let Some((border_col, border_w)) = border {
            let bw = border_w.max(0.5);
            let border_rgb = colorref_to_rgb(border_col);
            let border_packed = pack_bgra(border_rgb.0, border_rgb.1, border_rgb.2);
            let ihx = (hx - bw).max(0.0);
            let ihy = (hy - bw).max(0.0);
            let ir = (r - bw).max(0.0);

            let inset_x = r.max(bw);
            let fast_x0 = (rect.left as f32 + inset_x).ceil() as i32;
            let fast_x1 = (rect.right as f32 - inset_x).floor() as i32;
            let fast_y0 = (rect.top as f32 + bw + 1.0).ceil() as i32;
            let fast_y1 = (rect.bottom as f32 - bw - 1.0).floor() as i32;

            for y in y0..y1 {
                let py = (y as f32 + 0.5) - cy;
                let row_off = (y as usize) * stride;
                let in_fast_y = y >= fast_y0 && y < fast_y1;

                for x in x0..x1 {
                    if in_fast_y && x >= fast_x0 && x < fast_x1 {
                        self.pixels[row_off + x as usize] = fill_packed;
                        continue;
                    }
                    let px = (x as f32 + 0.5) - cx;
                    let d_out = sd_rounded_box(px, py, hx, hy, r);
                    let outer_cov = (0.5 - d_out).clamp(0.0, 1.0);
                    if outer_cov <= 0.0 {
                        continue;
                    }
                    let d_in = sd_rounded_box(px, py, ihx, ihy, ir);
                    let inner_cov = (0.5 - d_in).clamp(0.0, 1.0);

                    let idx = row_off + x as usize;
                    if inner_cov >= 1.0 {
                        self.pixels[idx] = fill_packed;
                    } else if outer_cov >= 1.0 && inner_cov <= 0.0 {
                        self.pixels[idx] = border_packed;
                    } else {
                        let mut dst = if outer_cov >= 1.0 {
                            border_packed
                        } else {
                            blend_bgra(self.pixels[idx], border_rgb, outer_cov)
                        };
                        if inner_cov > 0.0 {
                            dst = blend_bgra(dst, fill_rgb, inner_cov);
                        }
                        self.pixels[idx] = dst;
                    }
                }
            }
        } else {
            let fast_x0 = (rect.left as f32 + r).ceil() as i32;
            let fast_x1 = (rect.right as f32 - r).floor() as i32;
            let fast_y0 = (rect.top as f32 + 1.0).ceil() as i32;
            let fast_y1 = (rect.bottom as f32 - 1.0).floor() as i32;

            for y in y0..y1 {
                let py = (y as f32 + 0.5) - cy;
                let row_off = (y as usize) * stride;
                let in_fast_y = y >= fast_y0 && y < fast_y1;

                for x in x0..x1 {
                    if in_fast_y && x >= fast_x0 && x < fast_x1 {
                        self.pixels[row_off + x as usize] = fill_packed;
                        continue;
                    }
                    let px = (x as f32 + 0.5) - cx;
                    let d_out = sd_rounded_box(px, py, hx, hy, r);
                    let cov = (0.5 - d_out).clamp(0.0, 1.0);
                    if cov <= 0.0 {
                        continue;
                    }
                    let idx = row_off + x as usize;
                    self.pixels[idx] = if cov >= 1.0 {
                        fill_packed
                    } else {
                        blend_bgra(self.pixels[idx], fill_rgb, cov)
                    };
                }
            }
        }
    }

    pub fn draw_circle(&mut self, cx: f32, cy: f32, radius: f32, fill: COLORREF) {
        if radius <= 0.0 {
            return;
        }
        let x0 = ((cx - radius - 1.0).floor() as i32).max(0);
        let y0 = ((cy - radius - 1.0).floor() as i32).max(0);
        let x1 = ((cx + radius + 1.0).ceil() as i32).min(self.width);
        let y1 = ((cy + radius + 1.0).ceil() as i32).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let fill_rgb = colorref_to_rgb(fill);
        let fill_packed = pack_bgra(fill_rgb.0, fill_rgb.1, fill_rgb.2);
        let stride = self.width as usize;

        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - cy;
            let dy2 = dy * dy;
            let row_off = (y as usize) * stride;
            for x in x0..x1 {
                let dx = (x as f32 + 0.5) - cx;
                let dist = (dx * dx + dy2).sqrt() - radius;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let idx = row_off + x as usize;
                self.pixels[idx] = if cov >= 1.0 {
                    fill_packed
                } else {
                    blend_bgra(self.pixels[idx], fill_rgb, cov)
                };
            }
        }
    }

    pub fn draw_circle_ring(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        thickness: f32,
        col: COLORREF,
    ) {
        if radius <= 0.0 || thickness <= 0.0 {
            return;
        }
        let half_w = (thickness * 0.5).max(0.45);
        let outer = radius + half_w;
        let x0 = ((cx - outer - 1.0).floor() as i32).max(0);
        let y0 = ((cy - outer - 1.0).floor() as i32).max(0);
        let x1 = ((cx + outer + 1.0).ceil() as i32).min(self.width);
        let y1 = ((cy + outer + 1.0).ceil() as i32).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let rgb = colorref_to_rgb(col);
        let packed = pack_bgra(rgb.0, rgb.1, rgb.2);
        let stride = self.width as usize;

        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - cy;
            let dy2 = dy * dy;
            let row_off = (y as usize) * stride;
            for x in x0..x1 {
                let dx = (x as f32 + 0.5) - cx;
                let dist = ((dx * dx + dy2).sqrt() - radius).abs() - half_w;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let idx = row_off + x as usize;
                self.pixels[idx] = if cov >= 1.0 {
                    packed
                } else {
                    blend_bgra(self.pixels[idx], rgb, cov)
                };
            }
        }
    }

    pub fn draw_arc(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        start_rad: f32,
        sweep_rad: f32,
        thickness: f32,
        col: COLORREF,
    ) {
        if radius <= 0.0 || thickness <= 0.0 || sweep_rad <= 0.0 {
            return;
        }
        let tau = std::f32::consts::TAU;
        if sweep_rad >= tau {
            self.draw_circle_ring(cx, cy, radius, thickness, col);
            return;
        }
        let half_w = (thickness * 0.5).max(0.45);
        let outer = radius + half_w;
        let x0 = ((cx - outer - 1.0).floor() as i32).max(0);
        let y0 = ((cy - outer - 1.0).floor() as i32).max(0);
        let x1 = ((cx + outer + 1.0).ceil() as i32).min(self.width);
        let y1 = ((cy + outer + 1.0).ceil() as i32).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let end_rad = start_rad + sweep_rad;
        let sx = start_rad.cos() * radius;
        let sy = start_rad.sin() * radius;
        let ex = end_rad.cos() * radius;
        let ey = end_rad.sin() * radius;

        let rgb = colorref_to_rgb(col);
        let packed = pack_bgra(rgb.0, rgb.1, rgb.2);
        let stride = self.width as usize;

        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - cy;
            let dy2 = dy * dy;
            let row_off = (y as usize) * stride;
            for x in x0..x1 {
                let dx = (x as f32 + 0.5) - cx;
                let rel = (dy.atan2(dx) - start_rad).rem_euclid(tau);
                let dist = if rel <= sweep_rad {
                    ((dx * dx + dy2).sqrt() - radius).abs() - half_w
                } else {
                    let ds2 = (dx - sx) * (dx - sx) + (dy - sy) * (dy - sy);
                    let de2 = (dx - ex) * (dx - ex) + (dy - ey) * (dy - ey);
                    ds2.min(de2).sqrt() - half_w
                };
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let idx = row_off + x as usize;
                self.pixels[idx] = if cov >= 1.0 {
                    packed
                } else {
                    blend_bgra(self.pixels[idx], rgb, cov)
                };
            }
        }
    }

    pub fn draw_segment(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        thickness: f32,
        col: COLORREF,
    ) {
        let half_w = (thickness * 0.5).max(0.5);
        let pad = half_w + 1.5;
        let bx0 = ((x0.min(x1) - pad).floor() as i32).max(0);
        let by0 = ((y0.min(y1) - pad).floor() as i32).max(0);
        let bx1 = ((x0.max(x1) + pad).ceil() as i32).min(self.width);
        let by1 = ((y0.max(y1) + pad).ceil() as i32).min(self.height);
        if bx0 >= bx1 || by0 >= by1 {
            return;
        }

        let dx = x1 - x0;
        let dy = y1 - y0;
        let len_sq = dx * dx + dy * dy;
        let rgb = colorref_to_rgb(col);
        let packed = pack_bgra(rgb.0, rgb.1, rgb.2);
        let stride = self.width as usize;

        for y in by0..by1 {
            let py = y as f32 + 0.5;
            let row_off = (y as usize) * stride;
            for x in bx0..bx1 {
                let px = x as f32 + 0.5;
                let wx = px - x0;
                let wy = py - y0;
                let t = if len_sq > 1e-6 {
                    ((wx * dx + wy * dy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cx = wx - dx * t;
                let cy = wy - dy * t;
                let dist = (cx * cx + cy * cy).sqrt() - half_w;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let idx = row_off + x as usize;
                self.pixels[idx] = if cov >= 1.0 {
                    packed
                } else {
                    blend_bgra(self.pixels[idx], rgb, cov)
                };
            }
        }
    }

    pub fn draw_hline(&mut self, x1: i32, x2: i32, y: i32, col: COLORREF) {
        if y < 0 || y >= self.height {
            return;
        }
        let start = x1.max(0);
        let end = x2.min(self.width);
        if start >= end {
            return;
        }
        let packed = colorref_to_bgra(col);
        let row_off = (y as usize) * (self.width as usize);
        for x in start..end {
            self.pixels[row_off + x as usize] = packed;
        }
    }

    pub fn draw_vline(&mut self, x: i32, y1: i32, y2: i32, col: COLORREF) {
        if x < 0 || x >= self.width {
            return;
        }
        let start = y1.max(0);
        let end = y2.min(self.height);
        if start >= end {
            return;
        }
        let packed = colorref_to_bgra(col);
        let stride = self.width as usize;
        let col_x = x as usize;
        for y in start..end {
            self.pixels[(y as usize) * stride + col_x] = packed;
        }
    }

    pub fn fill_rect(&mut self, rect: RECT, col: COLORREF) {
        let x0 = rect.left.max(0);
        let y0 = rect.top.max(0);
        let x1 = rect.right.min(self.width);
        let y1 = rect.bottom.min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let packed = colorref_to_bgra(col);
        let stride = self.width as usize;
        let xs = x0 as usize;
        let xe = x1 as usize;
        for y in y0..y1 {
            let row = (y as usize) * stride;
            self.pixels[row + xs..row + xe].fill(packed);
        }
    }

    pub fn draw_rgba(&mut self, dst_x: i32, dst_y: i32, w: i32, h: i32, rgba: &[u8]) {
        if w <= 0 || h <= 0 || rgba.len() < (w as usize) * (h as usize) * 4 {
            return;
        }
        let stride = self.width as usize;
        for sy in 0..h {
            let dy = dst_y + sy;
            if dy < 0 || dy >= self.height {
                continue;
            }
            let dst_row = (dy as usize) * stride;
            let src_row = (sy as usize) * (w as usize) * 4;
            for sx in 0..w {
                let dx = dst_x + sx;
                if dx < 0 || dx >= self.width {
                    continue;
                }
                let si = src_row + (sx as usize) * 4;
                let a = rgba[si + 3];
                if a == 0 {
                    continue;
                }
                let rgb = (rgba[si], rgba[si + 1], rgba[si + 2]);
                let di = dst_row + dx as usize;
                if a == 255 {
                    self.pixels[di] = pack_bgra(rgb.0, rgb.1, rgb.2);
                } else {
                    self.pixels[di] = blend_bgra(self.pixels[di], rgb, a as f32 / 255.0);
                }
            }
        }
    }

    #[allow(dead_code)]
    pub fn dim_all(&mut self, alpha: f32) {
        let backdrop = (16u8, 16u8, 16u8);
        for px in &mut self.pixels {
            *px = blend_bgra(*px, backdrop, alpha);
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
const fn colorref_to_rgb(c: COLORREF) -> (u8, u8, u8) {
    (
        (c.0 & 0xFF) as u8,
        ((c.0 >> 8) & 0xFF) as u8,
        ((c.0 >> 16) & 0xFF) as u8,
    )
}

#[inline]
const fn pack_bgra(r: u8, g: u8, b: u8) -> u32 {
    (b as u32) | ((g as u32) << 8) | ((r as u32) << 16) | 0xFF00_0000
}

#[inline]
const fn colorref_to_bgra(c: COLORREF) -> u32 {
    let (r, g, b) = colorref_to_rgb(c);
    pack_bgra(r, g, b)
}

/// Gamma-2.0 alpha blend keeps perceived stroke weight uniform across curved edges.
#[inline]
fn blend_bgra(dst: u32, src_rgb: (u8, u8, u8), alpha: f32) -> u32 {
    if alpha <= 0.0 {
        return dst;
    }
    if alpha >= 1.0 {
        return pack_bgra(src_rgb.0, src_rgb.1, src_rgb.2);
    }
    let inv = 1.0 - alpha;
    let db = (dst & 0xFF) as f32;
    let dg = ((dst >> 8) & 0xFF) as f32;
    let dr = ((dst >> 16) & 0xFF) as f32;

    let sr = src_rgb.0 as f32;
    let sg = src_rgb.1 as f32;
    let sb = src_rgb.2 as f32;

    let r = (dr * dr * inv + sr * sr * alpha)
        .sqrt()
        .round()
        .clamp(0.0, 255.0) as u8;
    let g = (dg * dg * inv + sg * sg * alpha)
        .sqrt()
        .round()
        .clamp(0.0, 255.0) as u8;
    let b = (db * db * inv + sb * sb * alpha)
        .sqrt()
        .round()
        .clamp(0.0, 255.0) as u8;
    pack_bgra(r, g, b)
}

pub unsafe fn draw_text_line(
    hdc: HDC,
    font: HFONT,
    col: COLORREF,
    mut rect: RECT,
    text: &str,
    format: DRAW_TEXT_FORMAT,
) {
    let old_font = if !font.0.is_null() {
        Some(SelectObject(hdc, font))
    } else {
        None
    };
    let _ = SetTextColor(hdc, col);
    let mut stack_buf = [0u16; 128];
    let mut len = 0usize;
    let mut overflow = false;
    for unit in text.encode_utf16() {
        if len < stack_buf.len() {
            stack_buf[len] = unit;
            len += 1;
        } else {
            overflow = true;
            break;
        }
    }
    if !overflow {
        let _ = DrawTextW(hdc, &mut stack_buf[..len], &mut rect, format);
    } else {
        let mut heap_buf: Vec<u16> = text.encode_utf16().collect();
        let _ = DrawTextW(hdc, &mut heap_buf, &mut rect, format);
    }
    if let Some(prev) = old_font {
        SelectObject(hdc, prev);
    }
}

pub unsafe fn measure_text_width(hdc: HDC, font: HFONT, text: &str) -> i32 {
    let old_font = if !font.0.is_null() {
        Some(SelectObject(hdc, font))
    } else {
        None
    };
    let mut rect = RECT::default();
    let mut stack_buf = [0u16; 128];
    let mut len = 0usize;
    let mut overflow = false;
    for unit in text.encode_utf16() {
        if len < stack_buf.len() {
            stack_buf[len] = unit;
            len += 1;
        } else {
            overflow = true;
            break;
        }
    }
    if !overflow {
        let _ = DrawTextW(
            hdc,
            &mut stack_buf[..len],
            &mut rect,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
    } else {
        let mut heap_buf: Vec<u16> = text.encode_utf16().collect();
        let _ = DrawTextW(
            hdc,
            &mut heap_buf,
            &mut rect,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    if let Some(prev) = old_font {
        SelectObject(hdc, prev);
    }
    (rect.right - rect.left).max(0)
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    Primary,
    Secondary,
    Danger,
}

/// Draws a rounded Win11 dark button in `Primary`, `Secondary`, or `Danger` visual style,
/// with an optional keyboard focus ring.
#[allow(clippy::too_many_arguments)]
pub fn draw_styled_button_shape(
    canvas: &mut Canvas,
    rect: RECT,
    radius: f32,
    border_w: f32,
    style: ButtonStyle,
    hovered: bool,
    pressed: bool,
    focused: bool,
) {
    let (fill, border) = match style {
        ButtonStyle::Primary => {
            let bg = if pressed {
                COL_PRIMARY_PRESS
            } else if hovered {
                COL_PRIMARY_HOVER
            } else {
                COL_PRIMARY_BG
            };
            let brd = if focused {
                Some((COL_BTN_FOCUS_BORDER, border_w.max(1.25)))
            } else {
                None
            };
            (bg, brd)
        }
        ButtonStyle::Secondary => {
            let bg = if pressed {
                COL_BTN_PRESS
            } else if hovered {
                COL_BTN_HOVER
            } else {
                COL_BTN_BG
            };
            let brd = if focused {
                COL_BTN_FOCUS_BORDER
            } else if hovered || pressed {
                COL_BTN_BORDER_HOVER
            } else {
                COL_BTN_BORDER
            };
            let bw = if focused { border_w.max(1.25) } else { border_w };
            (bg, Some((brd, bw)))
        }
        ButtonStyle::Danger => {
            let bg = if pressed {
                COL_DANGER_PRESS
            } else if hovered {
                COL_DANGER_HOVER
            } else {
                COL_DANGER_BG
            };
            let brd = if focused {
                Some((COL_BTN_FOCUS_BORDER, border_w.max(1.25)))
            } else {
                None
            };
            (bg, brd)
        }
    };

    canvas.draw_rounded_box(rect, radius, fill, border);
}

pub fn draw_icon_info(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let r = 8.5 * scale;
    let stroke = (1.45 * scale).max(1.2);
    canvas.draw_circle_ring(cx, cy, r, stroke, col);
    canvas.draw_circle(cx, cy - 3.6 * scale, (1.15 * scale).max(1.0), col);
    canvas.draw_segment(cx, cy - 0.8 * scale, cx, cy + 4.4 * scale, stroke, col);
}

pub fn draw_icon_warning(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.45 * scale).max(1.2);
    let top_y = cy - 7.6 * scale;
    let bot_y = cy + 6.8 * scale;
    let half_w = 8.4 * scale;
    canvas.draw_segment(cx, top_y, cx + half_w, bot_y, stroke, col);
    canvas.draw_segment(cx + half_w, bot_y, cx - half_w, bot_y, stroke, col);
    canvas.draw_segment(cx - half_w, bot_y, cx, top_y, stroke, col);
    canvas.draw_segment(cx, cy - 3.0 * scale, cx, cy + 1.8 * scale, stroke, col);
    canvas.draw_circle(cx, cy + 4.3 * scale, (1.05 * scale).max(0.95), col);
}

pub fn draw_icon_error(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let r = 8.5 * scale;
    let stroke = (1.45 * scale).max(1.2);
    canvas.draw_circle_ring(cx, cy, r, stroke, col);
    let d = 3.6 * scale;
    canvas.draw_segment(cx - d, cy - d, cx + d, cy + d, stroke, col);
    canvas.draw_segment(cx + d, cy - d, cx - d, cy + d, stroke, col);
}

const DT_EDITCONTROL_FLAG: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(0x0000_2000);

/// Measures the wrapped pixel height of `text` inside `max_width` using `DrawTextW(DT_CALCRECT)`.
pub unsafe fn measure_wrapped_text_height(
    hdc: HDC,
    font: HFONT,
    text: &str,
    max_width: i32,
) -> i32 {
    if text.is_empty() {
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

/// Reusable on-demand Win11 dark modal dialog template.
///
/// Created strictly on demand, runs an isolated modal message loop (without posting `WM_QUIT`
/// to the host thread), destroys its HWND and GDI resources immediately on close, and calls
/// `ipc::trim_process_working_set()` so zero UI memory stays resident at idle.
pub mod dialog {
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
        EndPaint, GetDC, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, ReleaseDC,
        SelectObject, SetBkMode, SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
        DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, MONITORINFO,
        MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
        VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW,
        GetClientRect, GetMessageW, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindow,
        LoadCursorW, PostQuitMessage, RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow,
        SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_HREDRAW,
        CS_VREDRAW, GWLP_USERDATA, HICON, HTCLIENT, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, MSG,
        SWP_NOMOVE, SWP_NOZORDER, SW_SHOW, WINDOW_EX_STYLE, WM_CAPTURECHANGED, WM_CLOSE,
        WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WM_SETICON, WNDCLASSW,
        WS_CAPTION, WS_CLIPCHILDREN, WS_OVERLAPPED, WS_SYSMENU,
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
                if self.disabled_owner && !self.owner.0.is_null() && IsWindow(self.owner).as_bool()
                {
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
        while !(*raw_state).done {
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
}

/// Reusable non-activating Win11 dark toast notification template (`WS_EX_NOACTIVATE`).
///
/// Designed for portable single-binary operation without registry `AppUserModelID` clutter:
/// - From the background daemon, `notify_background_toast()` spawns an ephemeral `--toast` child
///   process so the daemon keeps 3–6 MB working set and zero resident GDI resources.
/// - From an already-ephemeral child process (such as `--shot-*`), `run_toast_blocking()` can be
///   invoked directly before process exit.
pub mod toast {
    use super::{
        create_ui_font, draw_close_x, draw_icon_error, draw_icon_info, draw_icon_warning,
        draw_text_line, measure_wrapped_text_height, pt_in_rect, ui_font_face, unpack_lparam_coords,
        Canvas, OwnedFont, COL_ACCENT, COL_BTN_HOVER, COL_CARD, COL_CARD_BORDER, COL_ERROR_TEXT,
        COL_MENU_BORDER, COL_SUCCESS_TEXT, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
        COL_WARNING_TEXT, DT_EDITCONTROL_FLAG,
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
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW,
        FindWindowW, GetMessageW, GetWindowLongPtrW, GetWindowRect, IsWindow, KillTimer,
        LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW, SetCursor, SetForegroundWindow,
        SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW,
        GWLP_USERDATA, HWND_TOPMOST, HTCLIENT, IDC_ARROW, IDC_HAND, MSG, SWP_NOACTIVATE,
        SWP_SHOWWINDOW, SW_RESTORE, SW_SHOWNOACTIVATE, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY,
        WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCCREATE,
        WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    pub const TOAST_CLASS: PCWSTR = w!("EasilithNotificationToast");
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
    }

    impl ToastAction {
        pub fn as_arg(self) -> &'static str {
            match self {
                Self::None => "none",
                Self::OpenSettings => "open_settings",
            }
        }

        pub fn from_arg(s: &str) -> Self {
            match s {
                "open_settings" => Self::OpenSettings,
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
            self.duration_ms = duration_ms.clamp(2000, 12_000);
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
            duration_ms: 5000,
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
        let duration_str = spec.duration_ms.clamp(2000, 12_000).to_string();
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
                duration_ms: spec.duration_ms.clamp(2000, 12_000),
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

            // Subtle outer 1px border
            self.canvas.draw_rounded_box(
                RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                },
                scale_px(8, dpi) as f32,
                COL_CARD,
                Some((COL_MENU_BORDER, border_w)),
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
                ToastSeverity::Info | ToastSeverity::Update => {
                    draw_icon_info(
                        &mut self.canvas,
                        self.icon_cx,
                        self.icon_cy,
                        scale * 0.9,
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
        spec.duration_ms = spec.duration_ms.clamp(2000, 12_000);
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

        if action_to_run == ToastAction::OpenSettings {
            let focused_existing = unsafe {
                if let Ok(existing) = FindWindowW(w!("EasilithSettingsWindow"), PCWSTR::null()) {
                    if !existing.0.is_null() && IsWindow(existing).as_bool() {
                        let _ = ShowWindow(existing, SW_RESTORE);
                        let _ = SetForegroundWindow(existing);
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
                    if let Ok(child) = Command::new(exe_path)
                        .arg("--settings")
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
}

