use super::canvas::Canvas;
use super::theme::{
    COL_ACCENT, COL_ACCENT_HOVER, COL_BTN_BG, COL_BTN_BORDER, COL_BTN_BORDER_HOVER,
    COL_BTN_FOCUS_BORDER, COL_BTN_HOVER, COL_BTN_PRESS, COL_CAPTURE_BG, COL_CARD,
    COL_CARD_ROW_HOVER, COL_DANGER_BG, COL_DANGER_HOVER, COL_DANGER_PRESS, COL_DIVIDER,
    COL_MENU_BG, COL_MENU_BORDER, COL_PRIMARY_BG, COL_PRIMARY_HOVER, COL_PRIMARY_PRESS,
    COL_SEGMENT_WELL, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY, COL_TOGGLE_OFF_BG,
    COL_TOGGLE_OFF_BORDER, COL_TOGGLE_OFF_KNOB, COL_TOGGLE_ON_KNOB,
};
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    DrawTextW, GetDIBits, SelectObject, SetDIBitsToDevice, SetTextColor, BITMAPINFO,
    DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_WORDBREAK, HBITMAP, HDC, HFONT, HGDIOBJ,
};

pub(crate) const DT_EDITCONTROL_FLAG: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(0x0000_2000);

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
    draw_bind_button_shape_ex(
        canvas, rect, radius, border_w, enabled, enabled, capturing, hovered, pressed,
    );
}

/// Renders a hotkey / gesture bind button with 3 distinct visual states:
/// - **Capturing**: blue accent border (`COL_ACCENT`) + subtle accent fill (`COL_CAPTURE_BG`).
/// - **Assigned**: calm backing (`COL_BTN_BG`) + standard border (`COL_BTN_BORDER`).
/// - **Empty ("Не назначено")**: quiet recessed fill (`COL_SEGMENT_WELL`) + softer border (`COL_DIVIDER`).
#[allow(clippy::too_many_arguments)]
pub fn draw_bind_button_shape_ex(
    canvas: &mut Canvas,
    rect: RECT,
    radius: f32,
    border_w: f32,
    enabled: bool,
    assigned: bool,
    capturing: bool,
    hovered: bool,
    pressed: bool,
) {
    let (fill, border, bw) = if capturing {
        (COL_CAPTURE_BG, COL_ACCENT, border_w.max(1.25))
    } else if pressed {
        (COL_BTN_PRESS, COL_BTN_BORDER_HOVER, border_w)
    } else if hovered {
        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, border_w)
    } else if assigned && enabled {
        (COL_BTN_BG, COL_BTN_BORDER, border_w)
    } else if !assigned {
        (COL_SEGMENT_WELL, COL_DIVIDER, border_w)
    } else {
        (COL_CARD, COL_DIVIDER, border_w)
    };

    canvas.draw_rounded_box(rect, radius, fill, Some((border, bw)));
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
