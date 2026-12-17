use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT, CONTENT_RIGHT,
    MODULE_EXCLUSIONS_VISIBLE_ROWS, RUNNING_EXE_CHIP_SLOTS,
};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{SharedSettingsCore, StatusKind, UiFonts};
use crate::ui_common::{
    draw_bind_button_shape, draw_close_x, draw_subtle_button_shape, draw_text_line, pt_in_rect,
    Canvas, COL_CARD, COL_CARD_BORDER, COL_DIVIDER, COL_ERROR_TEXT, COL_ROW_HOVER,
    COL_SEGMENT_WELL, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use crate::window_memory::list_running_window_exes;
use std::cell::RefCell;
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    InvalidateRect, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, HDC,
};

pub(in crate::settings_ui) fn hit_test(
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    x: i32,
    y: i32,
) -> Option<ModuleHitTarget> {
    let lay = &view.layout;
    if pt_in_rect(lay.btn_clear_history, x, y) {
        return Some(ModuleHitTarget::ClearWindowHistory);
    }
    if pt_in_rect(lay.btn_refresh_exes, x, y) {
        return Some(ModuleHitTarget::RefreshRunningExes);
    }
    let total = core.draft_cfg.window_memory_exclusions.len();
    let max_scroll = total.saturating_sub(MODULE_EXCLUSIONS_VISIBLE_ROWS);
    let scroll = view.exclusions_scroll.min(max_scroll);
    let visible = total
        .saturating_sub(scroll)
        .min(MODULE_EXCLUSIONS_VISIBLE_ROWS);
    for vis_idx in 0..visible {
        if pt_in_rect(lay.exclusion_remove_rect(vis_idx), x, y) {
            return Some(ModuleHitTarget::RemoveExclusion(scroll + vis_idx));
        }
    }
    let avail_count = core.available_running_exes_count().min(RUNNING_EXE_CHIP_SLOTS);
    for chip_idx in 0..avail_count {
        if pt_in_rect(lay.running_chip_rect(chip_idx), x, y) {
            return Some(ModuleHitTarget::AddRunningExclusion(chip_idx));
        }
    }
    None
}

pub(in crate::settings_ui) fn tooltip_at(
    view: &InlineModuleView,
    x: i32,
    y: i32,
) -> Option<(&'static str, RECT)> {
    let lay = &view.layout;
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

pub(in crate::settings_ui) unsafe fn handle_wheel(
    view: &mut InlineModuleView,
    hwnd: HWND,
    core: &Rc<RefCell<SharedSettingsCore>>,
    delta: i16,
    ux: i32,
    uy: i32,
) -> bool {
    if !pt_in_rect(view.layout.card_winmem_exclusions, ux, uy) {
        return false;
    }
    let max_scroll = core
        .borrow()
        .draft_cfg
        .window_memory_exclusions
        .len()
        .saturating_sub(MODULE_EXCLUSIONS_VISIBLE_ROWS);
    if max_scroll == 0 {
        return false;
    }
    let mut changed = false;
    if view.exclusions_scroll > max_scroll {
        view.exclusions_scroll = max_scroll;
        changed = true;
    }
    if delta < 0 && view.exclusions_scroll < max_scroll {
        view.exclusions_scroll += 1;
        changed = true;
    } else if delta > 0 && view.exclusions_scroll > 0 {
        view.exclusions_scroll -= 1;
        changed = true;
    }
    if changed {
        let _ = InvalidateRect(hwnd, None, false);
        return true;
    }
    false
}

pub(in crate::settings_ui) fn handle_click(
    view: &mut InlineModuleView,
    core: &mut SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    match target {
        ModuleHitTarget::RemoveExclusion(idx) => {
            if idx < core.draft_cfg.window_memory_exclusions.len() {
                core.draft_cfg.window_memory_exclusions.remove(idx);
                let max_scroll = core
                    .draft_cfg
                    .window_memory_exclusions
                    .len()
                    .saturating_sub(MODULE_EXCLUSIONS_VISIBLE_ROWS);
                view.exclusions_scroll = view.exclusions_scroll.min(max_scroll);
                core.apply_config_immediately("Сохранение...", None);
            }
            true
        }
        ModuleHitTarget::AddRunningExclusion(chip_idx) => {
            if core.draft_cfg.window_memory_exclusions.len() < 256 {
                let selected = core
                    .running_exes
                    .iter()
                    .filter(|exe| {
                        !core
                            .draft_cfg
                            .window_memory_exclusions
                            .iter()
                            .any(|ex| ex.eq_ignore_ascii_case(exe))
                    })
                    .nth(chip_idx)
                    .cloned();
                if let Some(exe) = selected {
                    core.draft_cfg.window_memory_exclusions.push(exe);
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::RefreshRunningExes => {
            core.running_exes = list_running_window_exes();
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
    avail_running: &[String],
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
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_clear_history),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::ClearWindowHistory),
        view.pressed == Some(ModuleHitTarget::ClearWindowHistory),
    );

    // Exclusions card
    canvas.draw_rounded_box(
        sr(lay.card_winmem_exclusions),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    let total = core.draft_cfg.window_memory_exclusions.len();
    let max_scroll = total.saturating_sub(MODULE_EXCLUSIONS_VISIBLE_ROWS);
    let scroll = view.exclusions_scroll.min(max_scroll);
    let visible = total
        .saturating_sub(scroll)
        .min(MODULE_EXCLUSIONS_VISIBLE_ROWS);
    for vis_idx in 0..visible {
        let abs_idx = scroll + vis_idx;
        let row = sr(lay.exclusion_row_rect(vis_idx));
        let rm_rect = sr(lay.exclusion_remove_rect(vis_idx));
        let rm_hov = view.hovered == Some(ModuleHitTarget::RemoveExclusion(abs_idx));
        canvas.draw_rounded_box(
            row,
            sf(4.0),
            COL_SEGMENT_WELL,
            Some((COL_CARD_BORDER, border_w)),
        );
        if rm_hov {
            canvas.draw_rounded_box(rm_rect, sf(4.0), COL_ROW_HOVER, None);
        }
        draw_close_x(
            canvas,
            (rm_rect.left + rm_rect.right) as f32 * 0.5,
            (rm_rect.top + rm_rect.bottom) as f32 * 0.5,
            sf(0.85),
            if rm_hov {
                COL_ERROR_TEXT
            } else {
                COL_TEXT_MUTED
            },
        );
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(413), COL_DIVIDER);

    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_refresh_exes),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::RefreshRunningExes),
        view.pressed == Some(ModuleHitTarget::RefreshRunningExes),
    );

    for chip_idx in 0..avail_running.len().min(RUNNING_EXE_CHIP_SLOTS) {
        let chip_rect = sr(lay.running_chip_rect(chip_idx));
        draw_bind_button_shape(
            canvas,
            chip_rect,
            sf(4.0),
            border_w,
            true,
            false,
            view.hovered == Some(ModuleHitTarget::AddRunningExclusion(chip_idx)),
            view.pressed == Some(ModuleHitTarget::AddRunningExclusion(chip_idx)),
        );
    }
}

pub(in crate::settings_ui) unsafe fn draw_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
    avail_running: &[String],
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sr = |r: RECT| shift_rect_y(r, dy);

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        sr(lay.rect_winmem_history_header),
        "История позиций",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let history_label = if core.runtime_synced {
        format!(
            "Сохранённых записей окон: {}",
            core.runtime_modules.saved_window_entries
        )
    } else {
        "История сохранённых позиций окон".into()
    };
    let card_hist = sr(lay.card_winmem_history);
    let btn_clr = sr(lay.btn_clear_history);
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: card_hist.top,
            right: btn_clr.left - s(10),
            bottom: card_hist.bottom,
        },
        &history_label,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.hovered == Some(ModuleHitTarget::ClearWindowHistory) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_clr,
        "Очистить",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Exclusions header
    let total = core.draft_cfg.window_memory_exclusions.len();
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(224),
            right: s(560),
            bottom: sy(242),
        },
        "Исключения запоминания окон",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let max_scroll = total.saturating_sub(MODULE_EXCLUSIONS_VISIBLE_ROWS);
    let scroll = view.exclusions_scroll.min(max_scroll);
    if total > MODULE_EXCLUSIONS_VISIBLE_ROWS {
        let visible = total
            .saturating_sub(scroll)
            .min(MODULE_EXCLUSIONS_VISIBLE_ROWS);
        let hint = format!(
            "{}–{} из {} (колесо)",
            scroll + 1,
            (scroll + visible).min(total),
            total
        );
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(560),
                top: sy(224),
                right: s(CONTENT_RIGHT),
                bottom: sy(242),
            },
            &hint,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    if total == 0 {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(260),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(286),
            },
            "Список исключений пуст.",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    } else {
        let visible = total
            .saturating_sub(scroll)
            .min(MODULE_EXCLUSIONS_VISIBLE_ROWS);
        for vis_idx in 0..visible {
            let abs_idx = scroll + vis_idx;
            let row = sr(lay.exclusion_row_rect(vis_idx));
            let rm = sr(lay.exclusion_remove_rect(vis_idx));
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
            right: btn_ref.left - s(8),
            bottom: btn_ref.bottom,
        },
        "Добавить из открытых окон",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.hovered == Some(ModuleHitTarget::RefreshRunningExes) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_ref,
        "Обновить",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    if avail_running.is_empty() {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(454),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(480),
            },
            "Нет новых открытых приложений для добавления.",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    } else {
        for (chip_idx, exe) in avail_running
            .iter()
            .take(RUNNING_EXE_CHIP_SLOTS)
            .enumerate()
        {
            let chip_rect = sr(lay.running_chip_rect(chip_idx));
            let label = format!("+ {}", exe);
            draw_text_line(
                mem_dc,
                fonts.small,
                COL_TEXT_PRIMARY,
                RECT {
                    left: chip_rect.left + s(8),
                    top: chip_rect.top,
                    right: chip_rect.right - s(8),
                    bottom: chip_rect.bottom,
                },
                &label,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }
}
