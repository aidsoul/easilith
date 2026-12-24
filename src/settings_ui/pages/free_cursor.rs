use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT, CONTENT_W,
    CURSOR_INTERVAL_PRESETS,
};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{CaptureTarget, SharedSettingsCore, UiFonts};
use super::{draw_info_note_icon, draw_info_note_text, draw_section_header};
use crate::hotkeys::CommandAction;
use crate::ui_common::{
    draw_bind_button_shape_ex, draw_text_line, draw_toggle_row_shapes, pt_in_rect, Canvas,
    COL_ACCENT, COL_BTN_PRESS, COL_CARD, COL_CARD_BORDER, COL_DIVIDER, COL_SEGMENT_ACTIVE,
    COL_SEGMENT_WELL, COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HDC,
};

pub(in crate::settings_ui) fn hit_test(
    view: &InlineModuleView,
    x: i32,
    y: i32,
) -> Option<ModuleHitTarget> {
    let lay = &view.layout;
    for (idx, r) in lay.btn_intervals.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::CursorInterval(idx));
        }
    }
    if pt_in_rect(lay.btn_fc_hotkey, x, y) {
        return Some(ModuleHitTarget::BindHotkey(
            CommandAction::ToggleFreeCursor.index(),
        ));
    }
    if pt_in_rect(lay.row_fc_edge_smooth, x, y) {
        return Some(ModuleHitTarget::ToggleCursorEdgeSmoothing);
    }
    None
}

pub(in crate::settings_ui) fn tooltip_at(
    view: &InlineModuleView,
    x: i32,
    y: i32,
) -> Option<(&'static str, RECT)> {
    let lay = &view.layout;
    if pt_in_rect(lay.row_fc_interval, x, y) {
        return Some((
            "Периодически снимает ограничение курсора (ClipCursor) в активных 3D-играх.",
            shift_rect_y(lay.row_fc_interval, -view.scroll_y),
        ));
    }
    if pt_in_rect(lay.row_fc_edge_smooth, x, y) {
        return Some((
            "Переносит курсор через перепад высот между мониторами с разным DPI без «застревания» в углу.",
            shift_rect_y(lay.row_fc_edge_smooth, -view.scroll_y),
        ));
    }
    None
}

pub(in crate::settings_ui) fn handle_click(
    core: &mut SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    match target {
        ModuleHitTarget::CursorInterval(idx) => {
            if let Some(&ms) = CURSOR_INTERVAL_PRESETS.get(idx) {
                if core.draft_cfg.free_cursor_interval_ms != ms {
                    core.draft_cfg.free_cursor_interval_ms = ms;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::ToggleCursorEdgeSmoothing => {
            core.draft_cfg.enable_cursor_edge_smoothing =
                !core.draft_cfg.enable_cursor_edge_smoothing;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        _ => false,
    }
}

pub(in crate::settings_ui) fn draw_shapes(
    canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    border_w: f32,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);
    let fc_mod = core.draft_cfg.enable_free_cursor_module;
    let hk_idx = CommandAction::ToggleFreeCursor.index();

    canvas.draw_rounded_box(
        sr(lay.card_cursor),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    canvas.draw_rounded_box(
        sr(lay.interval_well),
        sf(6.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &ms) in CURSOR_INTERVAL_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.free_cursor_interval_ms == ms;
        let hovered = view.hovered == Some(ModuleHitTarget::CursorInterval(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::CursorInterval(idx));
        let btn = sr(lay.btn_intervals[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if fc_mod { COL_SEGMENT_ACTIVE } else { COL_CARD },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(211), COL_DIVIDER);

    let fc_assigned = core
        .draft_cfg
        .hotkey_for_action(CommandAction::ToggleFreeCursor)
        .is_some();
    draw_bind_button_shape_ex(
        canvas,
        sr(lay.btn_fc_hotkey),
        sf(4.0),
        border_w,
        core.draft_cfg
            .is_hotkey_action_enabled(CommandAction::ToggleFreeCursor),
        fc_assigned,
        core.capturing == Some(CaptureTarget::Hotkey(hk_idx)),
        view.hovered == Some(ModuleHitTarget::BindHotkey(hk_idx)),
        view.pressed == Some(ModuleHitTarget::BindHotkey(hk_idx)),
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(257), COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        lay.dpi,
        sr(lay.row_fc_edge_smooth),
        core.draft_cfg.enable_cursor_edge_smoothing,
        view.hovered == Some(ModuleHitTarget::ToggleCursorEdgeSmoothing),
        border_w,
    );

    let note_rect = RECT {
        left: s(CONTENT_LEFT),
        top: s(304),
        right: s(CONTENT_LEFT + CONTENT_W),
        bottom: s(324),
    };
    draw_info_note_icon(canvas, lay, dy, note_rect);
}

pub(in crate::settings_ui) unsafe fn draw_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sr = |r: RECT| shift_rect_y(r, dy);
    let fc_mod = core.draft_cfg.enable_free_cursor_module;
    let hk_idx = CommandAction::ToggleFreeCursor.index();

    draw_section_header(
        mem_dc,
        lay,
        fonts,
        dy,
        142,
        160,
        "Параметры работы",
        Some("Нажмите для смены"),
    );

    let row_int = sr(lay.row_fc_interval);
    let well = sr(lay.interval_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if fc_mod {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_int.top,
            right: well.left - s(8),
            bottom: row_int.bottom,
        },
        "Интервал проверки курсора",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for (idx, &ms) in CURSOR_INTERVAL_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.free_cursor_interval_ms == ms;
        let hovered = view.hovered == Some(ModuleHitTarget::CursorInterval(idx));
        let label = format!("{} мс", ms);
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !fc_mod {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_intervals[idx]),
            &label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let is_capturing = core.capturing == Some(CaptureTarget::Hotkey(hk_idx));
    let hotkey_enabled = core
        .draft_cfg
        .is_hotkey_action_enabled(CommandAction::ToggleFreeCursor);
    let row_hk = sr(lay.row_fc_hotkey);
    let btn_hk = sr(lay.btn_fc_hotkey);
    draw_text_line(
        mem_dc,
        fonts.body,
        if is_capturing {
            COL_ACCENT
        } else if hotkey_enabled {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_hk.top,
            right: btn_hk.left - s(10),
            bottom: row_hk.bottom,
        },
        "Горячая клавиша",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let fc_assigned = core
        .draft_cfg
        .hotkey_for_action(CommandAction::ToggleFreeCursor)
        .is_some();
    let (hk_font, hk_col, hk_label) = if is_capturing {
        (fonts.small, COL_ACCENT, "Нажмите клавиши…".to_string())
    } else if !fc_assigned {
        (
            fonts.small,
            COL_TEXT_MUTED,
            core.draft_cfg
                .hotkey_label_for_action(CommandAction::ToggleFreeCursor),
        )
    } else {
        (
            fonts.keycap,
            if hotkey_enabled {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_DIM
            },
            core.draft_cfg
                .hotkey_label_for_action(CommandAction::ToggleFreeCursor),
        )
    };
    draw_text_line(
        mem_dc,
        hk_font,
        hk_col,
        btn_hk,
        &hk_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let row_edge = sr(lay.row_fc_edge_smooth);
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_edge.top,
            right: s(CARD_INNER_RIGHT - 56),
            bottom: row_edge.bottom,
        },
        "Сглаживать стыки мониторов с разным DPI",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let note_rect = RECT {
        left: s(CONTENT_LEFT),
        top: s(304),
        right: s(CONTENT_LEFT + CONTENT_W),
        bottom: s(324),
    };
    draw_info_note_text(
        mem_dc,
        lay,
        fonts,
        dy,
        note_rect,
        "Меньший интервал — быстрее реакция в играх. В выключенном состоянии — 0% CPU.",
    );
}
