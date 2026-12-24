use crate::settings_ui::layout::{
    ACTIVE_MODULE_COUNT, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT, CONTENT_RIGHT,
    MODULE_CHEVRON_CX, MODULE_DOT_CX, MODULE_TEXT_LEFT, MODULE_TOGGLE_RIGHT,
};
use crate::settings_ui::state::{
    list_modules_for_category, ActivePage, ModuleCategory, ModuleDotState, ModuleListBuf,
    SettingsDialogState, SharedSettingsCore, ShellHitTarget,
};
use crate::ui_common::{
    draw_chevron_right, draw_text_line, draw_toggle_row_shapes_with_track, Canvas, COL_ACCENT,
    COL_ACCENT_HOVER, COL_BTN_BORDER_HOVER, COL_BTN_HOVER, COL_CARD, COL_CARD_BORDER,
    COL_CARD_ROW_HOVER, COL_DIVIDER, COL_SEGMENT_WELL, COL_TEXT_DIM, COL_TEXT_MUTED,
    COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
};

fn active_module_list(
    state: &SettingsDialogState,
    core: &SharedSettingsCore,
) -> (ModuleListBuf, i32) {
    match &state.active_page {
        ActivePage::Category(p) => (
            list_modules_for_category(core, p.category, p.only_active),
            p.scroll_y,
        ),
        ActivePage::Search(p) => (p.matched, p.scroll_y),
        _ => (ModuleListBuf::empty(), 0),
    }
}

pub(in crate::settings_ui) fn draw_category_header_shapes(
    canvas: &mut Canvas,
    state: &SettingsDialogState,
    border_w: f32,
) {
    let sh = &state.shell;
    let sf = |px: f32| sh.scale_f32(px);

    if let ActivePage::Category(p) = &state.active_page {
        if p.category == ModuleCategory::All {
            // Compact segmented filter ("Все" / "Активные") aligned to CONTENT_RIGHT (796)
            canvas.draw_rounded_box(
                sh.filter_well,
                sf(6.0),
                COL_SEGMENT_WELL,
                Some((COL_CARD_BORDER, border_w)),
            );

            let filter_active_bg = COL_BTN_HOVER;
            let filter_active_border = COL_BTN_BORDER_HOVER;

            let all_selected = !p.only_active;
            let all_hovered = state.hovered == Some(ShellHitTarget::FilterAll);
            if all_selected {
                canvas.draw_rounded_box(
                    sh.btn_filter_all,
                    sf(4.0),
                    filter_active_bg,
                    Some((filter_active_border, border_w)),
                );
            } else if all_hovered {
                canvas.draw_rounded_box(sh.btn_filter_all, sf(4.0), COL_CARD_ROW_HOVER, None);
            }

            let act_selected = p.only_active;
            let act_hovered = state.hovered == Some(ShellHitTarget::FilterActive);
            if act_selected {
                canvas.draw_rounded_box(
                    sh.btn_filter_active,
                    sf(4.0),
                    filter_active_bg,
                    Some((filter_active_border, border_w)),
                );
            } else if act_hovered {
                canvas.draw_rounded_box(sh.btn_filter_active, sf(4.0), COL_CARD_ROW_HOVER, None);
            }
        }
    }
}

pub(in crate::settings_ui) unsafe fn draw_category_header_text(
    mem_dc: HDC,
    state: &SettingsDialogState,
    core: &SharedSettingsCore,
) {
    let sh = &state.shell;
    let s = |px: i32| sh.scale(px);

    match &state.active_page {
        ActivePage::Category(p) => {
            let title_right = if p.category == ModuleCategory::All {
                sh.filter_well.left - s(12)
            } else {
                s(CONTENT_RIGHT)
            };
            draw_text_line(
                mem_dc,
                state.fonts.title,
                COL_TEXT_PRIMARY,
                RECT {
                    left: s(CONTENT_LEFT),
                    top: s(11),
                    right: title_right,
                    bottom: s(35),
                },
                p.category.display_name(),
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            let subtitle = if p.category == ModuleCategory::All {
                format!(
                    "Включено {} из {} модулей",
                    core.enabled_modules_count(),
                    ACTIVE_MODULE_COUNT
                )
            } else {
                p.category.description().to_string()
            };
            draw_text_line(
                mem_dc,
                state.fonts.small,
                COL_TEXT_MUTED,
                RECT {
                    left: s(CONTENT_LEFT),
                    top: s(36),
                    right: title_right,
                    bottom: s(54),
                },
                &subtitle,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            if p.category == ModuleCategory::All {
                let all_col = if !p.only_active {
                    COL_TEXT_PRIMARY
                } else if state.hovered == Some(ShellHitTarget::FilterAll) {
                    COL_TEXT_SECONDARY
                } else {
                    COL_TEXT_DIM
                };
                draw_text_line(
                    mem_dc,
                    state.fonts.small,
                    all_col,
                    sh.btn_filter_all,
                    "Все",
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                let act_col = if p.only_active {
                    COL_TEXT_PRIMARY
                } else if state.hovered == Some(ShellHitTarget::FilterActive) {
                    COL_TEXT_SECONDARY
                } else {
                    COL_TEXT_DIM
                };
                draw_text_line(
                    mem_dc,
                    state.fonts.small,
                    act_col,
                    sh.btn_filter_active,
                    "Активные",
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
        }
        ActivePage::Search(p) => {
            let title_right = sh.btn_header_clear_search.left - s(10);
            draw_text_line(
                mem_dc,
                state.fonts.title,
                COL_TEXT_PRIMARY,
                RECT {
                    left: s(CONTENT_LEFT),
                    top: s(11),
                    right: title_right,
                    bottom: s(35),
                },
                "Результаты поиска",
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            let sub = format!(
                "«{}» · найдено: {}",
                state.search_query.trim(),
                p.matched.len()
            );
            draw_text_line(
                mem_dc,
                state.fonts.small,
                COL_TEXT_MUTED,
                RECT {
                    left: s(CONTENT_LEFT),
                    top: s(36),
                    right: title_right,
                    bottom: s(54),
                },
                &sub,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            // Clean text-only reset link (no hover box)
            let clear_active = state.hovered == Some(ShellHitTarget::HeaderClearSearch)
                || state.pressed == Some(ShellHitTarget::HeaderClearSearch);
            draw_text_line(
                mem_dc,
                if clear_active {
                    state.fonts.small_underline
                } else {
                    state.fonts.small
                },
                if clear_active {
                    COL_ACCENT_HOVER
                } else {
                    COL_ACCENT
                },
                sh.btn_header_clear_search,
                "Сбросить поиск",
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        _ => {}
    }
}

pub(in crate::settings_ui) fn draw_category_content_shapes(
    canvas: &mut Canvas,
    state: &SettingsDialogState,
    core: &SharedSettingsCore,
    border_w: f32,
) {
    let sh = &state.shell;
    let dpi = sh.dpi;
    let s = |px: i32| sh.scale(px);
    let sf = |px: f32| sh.scale_f32(px);

    let (list, scroll_y) = active_module_list(state, core);
    let card_r = sh.category_card_rect(list.len(), scroll_y);
    canvas.draw_rounded_box(
        card_r,
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    for (idx, &module) in list.as_slice().iter().enumerate() {
        let row = sh.category_row_rect(idx, scroll_y);
        if row.bottom < sh.viewport_rect.top || row.top > sh.category_viewport_bottom {
            continue;
        }
        let row_hovered = state.hovered == Some(ShellHitTarget::OpenModuleSettings(module));
        let toggle_hovered = state.hovered == Some(ShellHitTarget::ToggleModule(module));
        let dot_state = core.module_row_dot_state(module);

        if idx > 0 {
            canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row.top, COL_DIVIDER);
        }
        if row_hovered {
            canvas.draw_rounded_box(row, sf(4.0), COL_CARD_ROW_HOVER, None);
        }

        // Toggle right edge pinned at MODULE_TOGGLE_RIGHT (760)
        draw_toggle_row_shapes_with_track(
            canvas,
            dpi,
            row,
            core.module_enabled(module),
            toggle_hovered,
            border_w,
            s(MODULE_TOGGLE_RIGHT),
        );

        // Status indicator vertically centered on line 1 (title center row.top + 16)
        let dot_cx = s(MODULE_DOT_CX) as f32;
        let dot_cy = (row.top + s(16)) as f32;
        match dot_state {
            ModuleDotState::ActiveInMemory(col) => {
                canvas.draw_circle(dot_cx, dot_cy, sf(3.2), col);
            }
            ModuleDotState::OnDemand(col) => {
                canvas.draw_circle_ring(dot_cx, dot_cy, sf(3.0), sf(1.3).max(1.0), col);
            }
            ModuleDotState::Disabled => {
                canvas.draw_circle(dot_cx, dot_cy, sf(3.0), COL_TEXT_DIM);
            }
        }

        // Right chevron at MODULE_CHEVRON_CX (776)
        let chevron_col = if row_hovered || toggle_hovered {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        };
        draw_chevron_right(
            canvas,
            s(MODULE_CHEVRON_CX) as f32,
            (row.top + row.bottom) as f32 * 0.5,
            sf(0.9),
            chevron_col,
        );
    }
}

pub(in crate::settings_ui) unsafe fn draw_category_content_text(
    mem_dc: HDC,
    state: &SettingsDialogState,
    core: &SharedSettingsCore,
) {
    let sh = &state.shell;
    let s = |px: i32| sh.scale(px);

    let (list, scroll_y) = active_module_list(state, core);
    if list.is_empty() {
        let card_r = sh.category_card_rect(0, scroll_y);
        let (title, hint) = match &state.active_page {
            ActivePage::Search(_) => (
                "Модули по запросу не найдены",
                "Попробуйте ввести название, категорию или горячую клавишу",
            ),
            _ => (
                "Нет активных модулей",
                "Переключите фильтр на «Все», чтобы включить нужные модули",
            ),
        };
        draw_text_line(
            mem_dc,
            state.fonts.body,
            COL_TEXT_SECONDARY,
            RECT {
                left: card_r.left + s(16),
                top: card_r.top + s(20),
                right: card_r.right - s(16),
                bottom: card_r.top + s(42),
            },
            title,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: card_r.left + s(16),
                top: card_r.top + s(44),
                right: card_r.right - s(16),
                bottom: card_r.top + s(66),
            },
            hint,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        return;
    }

    let text_right = s(MODULE_TOGGLE_RIGHT - 50); // 12px buffer before 38px toggle track
    for (idx, &module) in list.as_slice().iter().enumerate() {
        let row = sh.category_row_rect(idx, scroll_y);
        if row.bottom < sh.viewport_rect.top || row.top > sh.category_viewport_bottom {
            continue;
        }
        let enabled = core.module_enabled(module);
        let subtitle = core.module_row_subtitle(module);

        // Line 1: module title (top + 6 .. top + 26, center top + 16 matching status dot)
        draw_text_line(
            mem_dc,
            state.fonts.body,
            if enabled {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            RECT {
                left: s(MODULE_TEXT_LEFT),
                top: row.top + s(6),
                right: text_right,
                bottom: row.top + s(26),
            },
            module.display_name(),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        // Line 2: short 1-2 parameter subtitle strictly left-aligned with title
        draw_text_line(
            mem_dc,
            state.fonts.small,
            if enabled {
                COL_TEXT_MUTED
            } else {
                COL_TEXT_DIM
            },
            RECT {
                left: s(MODULE_TEXT_LEFT),
                top: row.top + s(26),
                right: text_right,
                bottom: row.bottom - s(6),
            },
            &subtitle,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}
