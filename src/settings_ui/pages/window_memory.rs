use super::super::layout::{shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{SharedSettingsCore, StatusKind, UiFonts};
use super::super::virtual_list::{row_delete_btn_rect, InnerListId};
use super::{
    draw_clean_list_row_shapes, draw_refresh_icon_button, draw_row_delete_button,
    draw_section_header, running_picker,
};
use crate::ui_common::{
    draw_subtle_button_shape, draw_text_line, draw_toggle_row_shapes, pt_in_rect, Canvas,
    COL_CARD, COL_CARD_BORDER, COL_DANGER_HOVER_ALPHA, COL_DANGER_TINT, COL_DIVIDER,
    COL_ERROR_TEXT, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use crate::window_memory::list_running_window_exes;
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
    if pt_in_rect(lay.btn_clear_history, x, y) {
        return Some(ModuleHitTarget::ClearWindowHistory);
    }
    if pt_in_rect(lay.row_winmem_restore_wake, x, y) {
        return Some(ModuleHitTarget::ToggleWindowMemoryRestoreOnWake);
    }
    if pt_in_rect(lay.btn_refresh_exes, x, y) {
        return Some(ModuleHitTarget::RefreshRunningExes);
    }
    if view.list_exclusions.hit_test_scrollbar(x, y) {
        return Some(ModuleHitTarget::InnerListScrollbar(
            InnerListId::WindowMemoryExclusions,
        ));
    }
    if let Some((abs_idx, row_rect)) = view.list_exclusions.hit_test_row(x, y) {
        if pt_in_rect(row_delete_btn_rect(row_rect, lay.dpi), x, y) {
            return Some(ModuleHitTarget::RemoveExclusion(abs_idx));
        }
        return Some(ModuleHitTarget::HoverExclusionRow(abs_idx));
    }
    running_picker::hit_test(view, x, y, ModuleHitTarget::AddRunningExclusion)
}

pub(in crate::settings_ui) fn tooltip_at(
    view: &InlineModuleView,
    x: i32,
    y: i32,
) -> Option<(&'static str, RECT)> {
    let lay = &view.layout;
    if pt_in_rect(lay.row_winmem_restore_wake, x, y) {
        return Some((
            "Повторно применяет сохранённые позиции окон после выхода из сна или переподключения мониторов/RDP.",
            shift_rect_y(lay.row_winmem_restore_wake, -view.scroll_y),
        ));
    }
    if pt_in_rect(lay.btn_refresh_exes, x, y) {
        return Some(("Обновить", shift_rect_y(lay.btn_refresh_exes, -view.scroll_y)));
    }
    if pt_in_rect(lay.rect_winmem_history_header, x, y)
        || (pt_in_rect(lay.card_winmem_history, x, y) && !pt_in_rect(lay.btn_clear_history, x, y))
    {
        return Some((
            "Хранится локально в компактной базе SQLite с автоматической очисткой старых записей.",
            shift_rect_y(lay.card_winmem_history, -view.scroll_y),
        ));
    }
    None
}

pub(in crate::settings_ui) fn handle_wheel(
    view: &mut InlineModuleView,
    delta: i16,
    ux: i32,
    uy: i32,
) -> bool {
    if view.list_exclusions.contains_point(ux, uy) {
        return view.list_exclusions.scroll_by_wheel(delta);
    }
    running_picker::handle_wheel(view, delta, ux, uy)
}

pub(in crate::settings_ui) fn handle_click(
    view: &mut InlineModuleView,
    core: &mut SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    if running_picker::handle_click(view, core, target) {
        return true;
    }
    match target {
        ModuleHitTarget::RemoveExclusion(idx) => {
            if idx < core.draft_cfg.window_memory_exclusions.len() {
                core.draft_cfg.window_memory_exclusions.remove(idx);
                view.list_exclusions
                    .recalculate(core.draft_cfg.window_memory_exclusions.len());
                view.rebuild_running_windows(core, false);
                core.apply_config_immediately("Сохранение...", None);
            }
            true
        }
        ModuleHitTarget::AddRunningExclusion(chip_idx) => {
            if core.draft_cfg.window_memory_exclusions.len() >= 256 {
                core.set_status(
                    StatusKind::Notice,
                    "Достигнут лимит: максимум 256 исключений.",
                );
                return true;
            }
            let selected = view.running_filtered.get(chip_idx).cloned();
            if let Some(exe) = selected {
                if !core
                    .draft_cfg
                    .window_memory_exclusions
                    .iter()
                    .any(|ex| ex.eq_ignore_ascii_case(&exe))
                {
                    core.draft_cfg.window_memory_exclusions.push(exe);
                    view.list_exclusions
                        .recalculate(core.draft_cfg.window_memory_exclusions.len());
                    view.list_exclusions.scroll_to_end();
                    view.rebuild_running_windows(core, false);
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::ToggleWindowMemoryRestoreOnWake => {
            core.draft_cfg.window_memory_restore_after_wake =
                !core.draft_cfg.window_memory_restore_after_wake;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::RefreshRunningExes => {
            core.running_exes = list_running_window_exes();
            view.rebuild_running_windows(core, false);
            core.set_status(StatusKind::Notice, "Список открытых окон обновлён.");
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

    // History card
    canvas.draw_rounded_box(
        sr(lay.card_winmem_history),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    let clr_hov = view.hovered == Some(ModuleHitTarget::ClearWindowHistory);
    let clr_prs = view.pressed == Some(ModuleHitTarget::ClearWindowHistory);
    let btn_clr = sr(lay.btn_clear_history);
    draw_subtle_button_shape(canvas, btn_clr, sf(4.0), border_w, clr_hov, clr_prs);
    if clr_hov || clr_prs {
        canvas.draw_rounded_box_alpha(
            btn_clr,
            sf(4.0),
            COL_DANGER_TINT,
            if clr_prs {
                COL_DANGER_HOVER_ALPHA + 0.08
            } else {
                COL_DANGER_HOVER_ALPHA
            },
        );
    }
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(209), COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        lay.dpi,
        sr(lay.row_winmem_restore_wake),
        core.draft_cfg.window_memory_restore_after_wake,
        view.hovered == Some(ModuleHitTarget::ToggleWindowMemoryRestoreOnWake),
        border_w,
    );

    // Exclusions card
    canvas.draw_rounded_box(
        sr(lay.card_winmem_exclusions),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    let first_vis = view.list_exclusions.first_visible();
    for abs_idx in view.list_exclusions.visible_range() {
        let row = sr(view.list_exclusions.row_rect(abs_idx));
        let rm_rect = row_delete_btn_rect(row, lay.dpi);
        let rm_hov = view.hovered == Some(ModuleHitTarget::RemoveExclusion(abs_idx));
        let row_hov = rm_hov || view.hovered == Some(ModuleHitTarget::HoverExclusionRow(abs_idx));
        let div_y = (abs_idx > first_vis).then_some(row.top - s(1));
        draw_clean_list_row_shapes(canvas, row, div_y, sf(4.0), row_hov, false);
        draw_row_delete_button(canvas, rm_rect, sf(4.0), sf(0.85), rm_hov);
    }
    view.list_exclusions.draw_scrollbar(
        canvas,
        dy,
        lay.dpi,
        view.hovered
            == Some(ModuleHitTarget::InnerListScrollbar(
                InnerListId::WindowMemoryExclusions,
            )),
        view.dragging_inner_scrollbar == Some(InnerListId::WindowMemoryExclusions),
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(453), COL_DIVIDER);

    draw_refresh_icon_button(
        canvas,
        sr(lay.btn_refresh_exes),
        sf(4.0),
        sf(0.95),
        border_w,
        view.hovered == Some(ModuleHitTarget::RefreshRunningExes),
        view.pressed == Some(ModuleHitTarget::RefreshRunningExes),
    );

    running_picker::draw_shapes(
        canvas,
        view,
        border_w,
        ModuleHitTarget::AddRunningExclusion,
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

    draw_section_header(
        mem_dc,
        lay,
        fonts,
        dy,
        142,
        160,
        "История позиций",
        None,
    );

    let history_label = if core.runtime_synced {
        format!(
            "Сохранённых записей окон: {}",
            core.runtime_modules.saved_window_entries
        )
    } else {
        "История сохранённых позиций окон".into()
    };
    let btn_clr = sr(lay.btn_clear_history);
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: sy(164),
            right: btn_clr.left - s(10),
            bottom: sy(206),
        },
        &history_label,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.hovered == Some(ModuleHitTarget::ClearWindowHistory)
            || view.pressed == Some(ModuleHitTarget::ClearWindowHistory)
        {
            COL_ERROR_TEXT
        } else {
            COL_TEXT_SECONDARY
        },
        btn_clr,
        "Очистить",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let row_wake = sr(lay.row_winmem_restore_wake);
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_wake.top,
            right: s(CARD_INNER_RIGHT - 56),
            bottom: row_wake.bottom,
        },
        "Восстанавливать позиции после сна / RDP",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Exclusions header
    let total = core.draft_cfg.window_memory_exclusions.len();
    let count_label = format!("{}", total);
    draw_section_header(
        mem_dc,
        lay,
        fonts,
        dy,
        264,
        282,
        "Исключения запоминания окон",
        Some(&count_label),
    );

    if total == 0 {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(300),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(326),
            },
            "Список исключений пуст.",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    } else {
        for abs_idx in view.list_exclusions.visible_range() {
            let row = sr(view.list_exclusions.row_rect(abs_idx));
            let rm = row_delete_btn_rect(row, lay.dpi);
            if let Some(name) = core.draft_cfg.window_memory_exclusions.get(abs_idx) {
                draw_text_line(
                    mem_dc,
                    fonts.small,
                    COL_TEXT_PRIMARY,
                    RECT {
                        left: row.left + s(10),
                        top: row.top,
                        right: rm.left - s(8),
                        bottom: row.bottom,
                    },
                    name,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
        }
    }

    let btn_ref = sr(lay.btn_refresh_exes);
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: btn_ref.top,
            right: s(556),
            bottom: btn_ref.bottom,
        },
        "Добавить из открытых окон",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let count_rect = RECT {
        left: s(560),
        top: lay.btn_refresh_exes.top,
        right: lay.btn_refresh_exes.left - s(10),
        bottom: lay.btn_refresh_exes.bottom,
    };
    running_picker::draw_text(
        mem_dc,
        view,
        fonts,
        "Нет новых открытых приложений для добавления.",
        "Нажмите на приложение, чтобы добавить в исключения",
        Some(count_rect),
    );
}
