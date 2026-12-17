use super::super::layout::{shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT, CONTENT_RIGHT};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{build_alt_tab_options, SharedSettingsCore, UiFonts};
use crate::ui_common::{
    draw_bind_button_shape, draw_chevron_down, draw_text_line, pt_in_rect, Canvas, COL_ACCENT,
    COL_BTN_PRESS, COL_CARD, COL_CARD_BORDER, COL_MENU_BG, COL_MENU_BORDER, COL_ROW_HOVER,
    COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HDC,
};

pub(in crate::settings_ui) fn hit_test_dropdown(
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    x: i32,
    y: i32,
) -> Option<ModuleHitTarget> {
    let lay = &view.layout;
    let count = core.alt_tab_options.len();
    for idx in 0..count {
        if pt_in_rect(lay.alt_tab_popup_item_rect(count, idx, view.scroll_y), x, y) {
            return Some(ModuleHitTarget::AltTabOption(idx));
        }
    }
    if pt_in_rect(shift_rect_y(lay.btn_alt_tab_dropdown, -view.scroll_y), x, y) {
        return Some(ModuleHitTarget::AltTabDropdownToggle);
    }
    None
}

pub(in crate::settings_ui) fn hit_test(
    view: &InlineModuleView,
    x: i32,
    y: i32,
) -> Option<ModuleHitTarget> {
    if pt_in_rect(view.layout.btn_alt_tab_dropdown, x, y) {
        return Some(ModuleHitTarget::AltTabDropdownToggle);
    }
    None
}

pub(in crate::settings_ui) fn handle_click(
    view: &mut InlineModuleView,
    core: &mut SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    match target {
        ModuleHitTarget::AltTabDropdownToggle => {
            if !view.alt_tab_dropdown_open {
                core.alt_tab_options = build_alt_tab_options(&core.draft_cfg);
                view.alt_tab_dropdown_open = true;
            } else {
                view.alt_tab_dropdown_open = false;
            }
            view.hovered = None;
            true
        }
        ModuleHitTarget::AltTabOption(idx) => {
            let mut changed = false;
            if let Some(opt) = core.alt_tab_options.get(idx).cloned() {
                if core.draft_cfg.alt_tab_mode != opt.mode
                    || core.draft_cfg.alt_tab_monitor_id != opt.monitor_id
                {
                    core.draft_cfg.alt_tab_mode = opt.mode;
                    core.draft_cfg.alt_tab_monitor_id = opt.monitor_id;
                    changed = true;
                }
            }
            view.alt_tab_dropdown_open = false;
            view.hovered = None;
            if changed {
                core.apply_config_immediately("Применение...", None);
            }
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
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);
    let alttab_mod = core.draft_cfg.enable_alt_tab_module;

    canvas.draw_rounded_box(
        sr(lay.card_alt_tab),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    let dd = sr(lay.btn_alt_tab_dropdown);
    draw_bind_button_shape(
        canvas,
        dd,
        sf(4.0),
        border_w,
        alttab_mod,
        view.alt_tab_dropdown_open,
        view.hovered == Some(ModuleHitTarget::AltTabDropdownToggle),
        view.pressed == Some(ModuleHitTarget::AltTabDropdownToggle),
    );
    draw_chevron_down(
        canvas,
        (dd.right - s(14)) as f32,
        (dd.top + dd.bottom) as f32 * 0.5,
        sf(1.0),
        if view.alt_tab_dropdown_open {
            COL_ACCENT
        } else if alttab_mod {
            COL_TEXT_MUTED
        } else {
            COL_TEXT_DIM
        },
    );

    canvas.draw_rounded_box(
        sr(lay.card_alt_tab_info),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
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
    let sy = |px: i32| lay.scale(px) + dy;
    let sr = |r: RECT| shift_rect_y(r, dy);
    let alttab_mod = core.draft_cfg.enable_alt_tab_module;

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        "Позиция окна Alt+Tab",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let row_at = sr(lay.row_alt_tab);
    let dd = sr(lay.btn_alt_tab_dropdown);
    draw_text_line(
        mem_dc,
        fonts.body,
        if alttab_mod {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_at.top,
            right: dd.left - s(10),
            bottom: row_at.bottom,
        },
        "Режим отображения",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.alt_tab_dropdown_open {
            COL_ACCENT
        } else if alttab_mod {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        RECT {
            left: dd.left + s(10),
            top: dd.top,
            right: dd.right - s(24),
            bottom: dd.bottom,
        },
        core.selected_alt_tab_label(),
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let info_lines = [
        "Системный — стандартное поведение Windows без расхода памяти.",
        "На экране с курсором — переносит Alt+Tab на монитор под курсором.",
        "На всех экранах — дублирует переключение на каждый монитор.",
    ];
    for (idx, line) in info_lines.iter().enumerate() {
        let y = 234 + (idx as i32) * 24;
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(y),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(y + 20),
            },
            line,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}

pub(in crate::settings_ui) fn draw_dropdown_shapes(
    overlay_canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    selected_idx: usize,
    border_w: f32,
) -> (RECT, Vec<RECT>) {
    let lay = &view.layout;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);

    let (popup_rect, item_rects) =
        lay.alt_tab_popup_geometry(core.alt_tab_options.len(), view.scroll_y);
    overlay_canvas.draw_rounded_box(
        popup_rect,
        sf(6.0),
        COL_MENU_BG,
        Some((COL_MENU_BORDER, border_w)),
    );
    for (idx, r) in item_rects.iter().enumerate() {
        let is_sel = idx == selected_idx;
        let is_hov = view.hovered == Some(ModuleHitTarget::AltTabOption(idx));
        let is_prs = view.pressed == Some(ModuleHitTarget::AltTabOption(idx));
        if is_prs {
            overlay_canvas.draw_rounded_box(*r, sf(4.0), COL_BTN_PRESS, None);
        } else if is_hov || is_sel {
            overlay_canvas.draw_rounded_box(*r, sf(4.0), COL_ROW_HOVER, None);
        }
        if is_sel {
            let bar = RECT {
                left: r.left + s(3),
                top: r.top + s(6),
                right: r.left + s(6),
                bottom: r.bottom - s(6),
            };
            overlay_canvas.draw_rounded_box(bar, sf(1.5), COL_ACCENT, None);
        }
    }
    (popup_rect, item_rects)
}

pub(in crate::settings_ui) unsafe fn draw_dropdown_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
    item_rects: &[RECT],
    selected_idx: usize,
) {
    let s = |px: i32| view.layout.scale(px);
    for (idx, r) in item_rects.iter().enumerate() {
        if let Some(opt) = core.alt_tab_options.get(idx) {
            let is_sel = idx == selected_idx;
            draw_text_line(
                mem_dc,
                if is_sel { fonts.keycap } else { fonts.small },
                COL_TEXT_PRIMARY,
                RECT {
                    left: r.left + s(12),
                    top: r.top,
                    right: r.right - s(8),
                    bottom: r.bottom,
                },
                &opt.label,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }
}
