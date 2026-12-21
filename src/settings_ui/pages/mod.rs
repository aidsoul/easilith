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

use super::layout::{shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT};
use super::module_window::{InlineModuleView, ModuleHitTarget};
use super::state::{CaptureTarget, SharedSettingsCore, UiFonts};
use crate::hotkeys::CommandAction;
use crate::ui_common::{
    draw_bind_button_shape, draw_text_line, measure_text_width, Canvas, COL_ACCENT, COL_CARD,
    COL_CARD_BORDER, COL_DIVIDER, COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
};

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

        if pos > 0 {
            canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row.top, COL_DIVIDER);
        }

        draw_bind_button_shape(
            canvas,
            btn,
            sf(4.0),
            border_w,
            enabled,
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

        let (text_col, label) = if is_capturing {
            (COL_ACCENT, "Нажмите клавиши...".to_string())
        } else {
            (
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
            if is_capturing {
                fonts.small
            } else {
                fonts.keycap
            },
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
