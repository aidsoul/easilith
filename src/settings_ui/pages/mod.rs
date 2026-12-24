pub(super) mod alt_tab;
pub(super) mod app_profiles;
pub(super) mod clipboard_history;
pub(super) mod free_cursor;
pub(super) mod hotkeys;
pub(super) mod image_editor;
pub(super) mod image_viewer;
pub(super) mod launcher;
pub(super) mod process_killer;
pub(super) mod running_picker;
pub(super) mod screenshots;
pub(super) mod secondary_taskbar;
pub(super) mod titlebar_gestures;
pub(super) mod window_memory;
pub(super) mod window_snap;

use super::layout::{
    shift_rect_y, ModuleWindowLayout, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT,
    CONTENT_RIGHT,
};
use super::module_window::{InlineModuleView, ModuleHitTarget};
use super::state::{CaptureTarget, SharedSettingsCore, UiFonts};
use crate::hotkeys::CommandAction;
use crate::ui_common::{
    draw_bind_button_shape_ex, draw_close_x, draw_icon_info, draw_icon_refresh,
    draw_subtle_button_shape, draw_text_line, measure_text_width, Canvas, COL_ACCENT, COL_CARD,
    COL_CARD_BORDER, COL_CARD_ROW_HOVER, COL_DANGER_HOVER_ALPHA, COL_DANGER_TINT, COL_DIVIDER,
    COL_ERROR_TEXT, COL_SEGMENT_ACTIVE, COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
    COL_TEXT_SECONDARY,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, HDC,
};

/// Unified section header: left-aligned title + optional right-side counter/short hint.
/// Reserves safe right padding away from the page scrollbar and measures the right label so it
/// never clips at the edge of the window.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn draw_section_header(
    mem_dc: HDC,
    lay: &ModuleWindowLayout,
    fonts: &UiFonts,
    dy: i32,
    y_top: i32,
    y_bot: i32,
    title: &str,
    right_label: Option<&str>,
) {
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let right_edge = s(CONTENT_RIGHT - 4);
    let left_edge = s(CONTENT_LEFT);

    let title_right = if let Some(label) = right_label {
        let label_w = (measure_text_width(mem_dc, fonts.small, label) + s(6))
            .min(s(320))
            .max(s(40));
        let label_left = (right_edge - label_w).max(left_edge + s(120));
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: label_left,
                top: sy(y_top),
                right: right_edge,
                bottom: sy(y_bot),
            },
            label,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        label_left - s(12)
    } else {
        right_edge
    };

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: left_edge,
            top: sy(y_top),
            right: title_right,
            bottom: sy(y_bot),
        },
        title,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

/// Renders the small borderless info glyph for a quiet section note (no outer card border).
pub(super) fn draw_info_note_icon(
    canvas: &mut Canvas,
    lay: &ModuleWindowLayout,
    dy: i32,
    area: RECT,
) {
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let r = shift_rect_y(area, dy);
    draw_icon_info(
        canvas,
        (r.left + s(9)) as f32,
        (r.top + s(8)) as f32,
        sf(0.68),
        COL_TEXT_MUTED,
    );
}

/// Renders wrapped muted text next to `draw_info_note_icon` without any outer card border.
pub(super) unsafe fn draw_info_note_text(
    mem_dc: HDC,
    lay: &ModuleWindowLayout,
    fonts: &UiFonts,
    dy: i32,
    area: RECT,
    text: &str,
) {
    let s = |px: i32| lay.scale(px);
    let r = shift_rect_y(area, dy);
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: r.left + s(22),
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        },
        text,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
    );
}

/// Clean borderless list row (no nested rounded box frame): optional subtle top divider and soft
/// hover / active background highlight.
pub(super) fn draw_clean_list_row_shapes(
    canvas: &mut Canvas,
    row: RECT,
    divider_y: Option<i32>,
    radius: f32,
    hovered: bool,
    active: bool,
) {
    if let Some(y) = divider_y {
        canvas.draw_hline(row.left, row.right, y, COL_DIVIDER);
    }
    if active {
        canvas.draw_rounded_box(row, radius, COL_SEGMENT_ACTIVE, None);
    } else if hovered {
        canvas.draw_rounded_box(row, radius, COL_CARD_ROW_HOVER, None);
    }
}

/// Delete (`×`) action button inside a list row with a subtle reddish translucent hover tint.
pub(super) fn draw_row_delete_button(
    canvas: &mut Canvas,
    rm_rect: RECT,
    radius: f32,
    x_scale: f32,
    hovered: bool,
) {
    if hovered {
        canvas.draw_rounded_box_alpha(rm_rect, radius, COL_DANGER_TINT, COL_DANGER_HOVER_ALPHA);
    }
    draw_close_x(
        canvas,
        (rm_rect.left + rm_rect.right) as f32 * 0.5,
        (rm_rect.top + rm_rect.bottom) as f32 * 0.5,
        x_scale,
        if hovered {
            COL_ERROR_TEXT
        } else {
            COL_TEXT_MUTED
        },
    );
}

/// Compact square refresh button rendered with a circular arrow icon and paired with `"Обновить"` tooltip.
pub(super) fn draw_refresh_icon_button(
    canvas: &mut Canvas,
    rect: RECT,
    radius: f32,
    icon_scale: f32,
    border_w: f32,
    hovered: bool,
    pressed: bool,
) {
    draw_subtle_button_shape(canvas, rect, radius, border_w, hovered, pressed);
    draw_icon_refresh(
        canvas,
        (rect.left + rect.right) as f32 * 0.5,
        (rect.top + rect.bottom) as f32 * 0.5,
        icon_scale,
        if hovered || pressed {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_hotkey_rows_shapes(
    canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    card_rect: RECT,
    rows: &[RECT],
    buttons: &[RECT],
    actions: &[CommandAction],
    border_w: f32,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);

    canvas.draw_rounded_box(
        sr(card_rect),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    for (pos, &action) in actions.iter().enumerate() {
        let row = sr(rows[pos]);
        let btn = sr(buttons[pos]);
        let idx = action.index();
        let enabled = core.draft_cfg.is_hotkey_action_enabled(action);
        let assigned = core.draft_cfg.hotkey_for_action(action).is_some();

        if pos > 0 {
            canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row.top, COL_DIVIDER);
        }

        draw_bind_button_shape_ex(
            canvas,
            btn,
            sf(4.0),
            border_w,
            enabled,
            assigned,
            core.capturing == Some(CaptureTarget::Hotkey(idx)),
            view.hovered == Some(ModuleHitTarget::BindHotkey(idx)),
            view.pressed == Some(ModuleHitTarget::BindHotkey(idx)),
        );
    }
}

pub(super) unsafe fn draw_hotkey_rows_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
    rows: &[RECT],
    buttons: &[RECT],
    actions: &[CommandAction],
) {
    let dy = -view.scroll_y;
    let s = |px: i32| view.layout.scale(px);
    let sr = |r: RECT| shift_rect_y(r, dy);

    for (pos, &action) in actions.iter().enumerate() {
        let row = sr(rows[pos]);
        let btn = sr(buttons[pos]);
        let idx = action.index();
        let is_capturing = core.capturing == Some(CaptureTarget::Hotkey(idx));
        let enabled = core.draft_cfg.is_hotkey_action_enabled(action);
        let assigned = core.draft_cfg.hotkey_for_action(action).is_some();

        draw_text_line(
            mem_dc,
            fonts.body,
            if is_capturing {
                COL_ACCENT
            } else if enabled {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            RECT {
                left: s(CARD_INNER_LEFT),
                top: row.top,
                right: btn.left - s(10),
                bottom: row.bottom,
            },
            action.display_name(),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let (btn_font, text_col, label) = if is_capturing {
            (fonts.small, COL_ACCENT, "Нажмите клавиши…".to_string())
        } else if !assigned {
            (
                fonts.small,
                COL_TEXT_MUTED,
                core.draft_cfg.hotkey_label_for_action(action),
            )
        } else {
            (
                fonts.keycap,
                if enabled {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_DIM
                },
                core.draft_cfg.hotkey_label_for_action(action),
            )
        };

        draw_text_line(
            mem_dc,
            btn_font,
            text_col,
            btn,
            &label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn draw_inline_input_text(
    mem_dc: HDC,
    fonts: &UiFonts,
    input_rect: RECT,
    text: &str,
    placeholder: &str,
    focused: bool,
    pad_x: i32,
    caret_w: i32,
    caret_pad_y: i32,
) {
    let text_rect = RECT {
        left: input_rect.left + pad_x,
        top: input_rect.top,
        right: input_rect.right - pad_x,
        bottom: input_rect.bottom,
    };
    let text_w = if text.is_empty() {
        0
    } else {
        measure_text_width(mem_dc, fonts.small, text)
    };
    let avail_w = (text_rect.right - text_rect.left).max(1);
    if text.is_empty() {
        draw_text_line(
            mem_dc,
            fonts.small,
            if focused {
                COL_TEXT_MUTED
            } else {
                COL_TEXT_DIM
            },
            text_rect,
            placeholder,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else if focused && text_w > avail_w - caret_w * 4 {
        let tail_rect = RECT {
            left: text_rect.left,
            top: text_rect.top,
            right: text_rect.right - caret_w * 4,
            bottom: text_rect.bottom,
        };
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_PRIMARY,
            tail_rect,
            text,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    } else {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_PRIMARY,
            text_rect,
            text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
    if focused {
        let caret_x = (text_rect.left + text_w + caret_w).min(text_rect.right - caret_w * 2);
        let caret_rect = RECT {
            left: caret_x,
            top: input_rect.top + caret_pad_y,
            right: caret_x + caret_w,
            bottom: input_rect.bottom - caret_pad_y,
        };
        let brush = CreateSolidBrush(COL_ACCENT);
        if !brush.0.is_null() {
            let _ = FillRect(mem_dc, &caret_rect, brush);
            let _ = DeleteObject(brush);
        }
    }
}
