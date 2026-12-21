use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT, CONTENT_RIGHT,
};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{SharedSettingsCore, StatusKind, UiFonts};
use super::super::virtual_list::{row_delete_btn_rect, InnerListId};
use super::running_picker;
use crate::ui_common::{
    draw_close_x, draw_subtle_button_shape, draw_text_line, pt_in_rect, Canvas, COL_ACCENT,
    COL_CARD, COL_CARD_BORDER, COL_CARD_ROW_HOVER, COL_DANGER_BG, COL_DIVIDER, COL_ROW_HOVER,
    COL_SEGMENT_WELL, COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use crate::window_memory::list_running_window_exes;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
};

const RULE_LABELS: [&str; 4] = ["Рамка", "Курсор", "−Snap", "−Память"];

pub(in crate::settings_ui) fn hit_test(
    view: &InlineModuleView,
    x: i32,
    y: i32,
) -> Option<ModuleHitTarget> {
    let lay = &view.layout;
    if pt_in_rect(lay.btn_profiles_refresh, x, y) {
        return Some(ModuleHitTarget::RefreshProfileRunningExes);
    }
    if view.list_profiles.hit_test_scrollbar(x, y) {
        return Some(ModuleHitTarget::InnerListScrollbar(InnerListId::AppProfiles));
    }
    if let Some((abs_idx, row_rect)) = view.list_profiles.hit_test_row(x, y) {
        if pt_in_rect(row_delete_btn_rect(row_rect, lay.dpi), x, y) {
            return Some(ModuleHitTarget::DeleteProfile(abs_idx));
        }
        for rule in 0..4u8 {
            if pt_in_rect(lay.profile_rule_rect_in_row(row_rect, rule as usize), x, y) {
                return Some(ModuleHitTarget::ToggleProfileRule { idx: abs_idx, rule });
            }
        }
        return Some(ModuleHitTarget::HoverProfileRow(abs_idx));
    }
    running_picker::hit_test(view, x, y, ModuleHitTarget::AddRunningProfile)
}

pub(in crate::settings_ui) fn tooltip_at(
    view: &InlineModuleView,
    _core: &SharedSettingsCore,
    x: i32,
    y: i32,
) -> Option<(&'static str, RECT)> {
    let lay = &view.layout;
    if let Some((_abs_idx, row_rect)) = view.list_profiles.hit_test_row(x, y) {
        for rule in 0..4usize {
            let r = lay.profile_rule_rect_in_row(row_rect, rule);
            if pt_in_rect(r, x, y) {
                let text = match rule {
                    0 => "Автоматически переводит окно в безрамочный режим при активации.",
                    1 => "Автоматически включает «Свободный курсор» при фокусе на приложении.",
                    2 => "Исключает приложение из магнитного прилипания и действий WindowSnap.",
                    _ => "Не сохраняет и не восстанавливает позицию и размер окна в памяти окон.",
                };
                return Some((text, shift_rect_y(r, -view.scroll_y)));
            }
        }
    }
    None
}

pub(in crate::settings_ui) fn handle_wheel(
    view: &mut InlineModuleView,
    delta: i16,
    ux: i32,
    uy: i32,
) -> bool {
    if view.list_profiles.contains_point(ux, uy) {
        return view.list_profiles.scroll_by_wheel(delta);
    }
    running_picker::handle_wheel(view, delta, ux, uy)
}

pub(in crate::settings_ui) fn refresh_running_exes(core: &mut SharedSettingsCore) {
    core.running_exes = list_running_window_exes();
    core.set_status(StatusKind::Notice, "Список открытых окон обновлён.");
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
        ModuleHitTarget::RefreshProfileRunningExes => {
            refresh_running_exes(core);
            view.rebuild_running_windows(core, false);
            true
        }
        ModuleHitTarget::ToggleProfileRule { idx, rule } => {
            let Some(mut rec) = core.app_profiles.get(idx).cloned() else {
                return true;
            };
            match rule {
                0 => rec.force_borderless = !rec.force_borderless,
                1 => rec.auto_free_cursor = !rec.auto_free_cursor,
                2 => rec.exclude_window_snap = !rec.exclude_window_snap,
                _ => rec.exclude_window_memory = !rec.exclude_window_memory,
            }
            let sent = core.ipc_client.as_ref().is_some_and(|c| {
                c.is_connected()
                    && c.send(crate::ipc::IpcRequest::UpsertAppProfile(rec.clone()))
            });
            if sent {
                core.app_profiles[idx] = rec;
                core.set_status(StatusKind::Notice, "Сохранение профиля...");
            } else {
                match crate::app_profiles::upsert_and_reload(&rec) {
                    Ok(list) => {
                        core.app_profiles = list;
                        view.list_profiles.recalculate(core.app_profiles.len());
                        core.set_status(StatusKind::Notice, "Профиль сохранён.");
                    }
                    Err(err) => {
                        core.set_status(StatusKind::Error, err);
                    }
                }
            }
            true
        }
        ModuleHitTarget::DeleteProfile(idx) => {
            let Some(rec) = core.app_profiles.get(idx).cloned() else {
                return true;
            };
            let sent = core.ipc_client.as_ref().is_some_and(|c| {
                c.is_connected()
                    && c.send(crate::ipc::IpcRequest::DeleteAppProfile(
                        rec.exe_name.clone(),
                    ))
            });
            if sent {
                core.app_profiles.remove(idx);
                view.list_profiles.recalculate(core.app_profiles.len());
                view.rebuild_running_windows(core, false);
                core.set_status(StatusKind::Notice, "Удаление профиля...");
            } else {
                match crate::app_profiles::delete_and_reload(&rec.exe_name) {
                    Ok(list) => {
                        core.app_profiles = list;
                        view.list_profiles.recalculate(core.app_profiles.len());
                        view.rebuild_running_windows(core, false);
                        core.set_status(StatusKind::Notice, "Профиль удалён.");
                    }
                    Err(err) => {
                        core.set_status(StatusKind::Error, err);
                    }
                }
            }
            true
        }
        ModuleHitTarget::AddRunningProfile(chip_idx) => {
            if core.app_profiles.len() >= crate::storage::MAX_APP_PROFILES {
                core.set_status(
                    StatusKind::Notice,
                    "Достигнут лимит: максимум 500 профилей приложений.",
                );
                return true;
            }
            let selected = view.running_filtered.get(chip_idx).cloned();
            if let Some(exe_name) = selected {
                let rec = crate::storage::AppProfileRecord {
                    exe_name: exe_name.to_ascii_lowercase(),
                    force_borderless: false,
                    auto_free_cursor: false,
                    exclude_window_snap: false,
                    exclude_window_memory: false,
                    updated_at: 0,
                };
                let sent = core.ipc_client.as_ref().is_some_and(|c| {
                    c.is_connected()
                        && c.send(crate::ipc::IpcRequest::UpsertAppProfile(rec.clone()))
                });
                if sent {
                    if !core
                        .app_profiles
                        .iter()
                        .any(|p| p.exe_name.eq_ignore_ascii_case(&rec.exe_name))
                    {
                        core.app_profiles.push(rec);
                        core.app_profiles.sort_by(|a, b| a.exe_name.cmp(&b.exe_name));
                    }
                    view.list_profiles.recalculate(core.app_profiles.len());
                    view.rebuild_running_windows(core, false);
                    core.set_status(StatusKind::Notice, "Добавление профиля...");
                } else {
                    match crate::app_profiles::upsert_and_reload(&rec) {
                        Ok(list) => {
                            core.app_profiles = list;
                            view.list_profiles.recalculate(core.app_profiles.len());
                            view.rebuild_running_windows(core, false);
                            core.set_status(StatusKind::Notice, "Профиль добавлен.");
                        }
                        Err(err) => {
                            core.set_status(StatusKind::Error, err);
                        }
                    }
                }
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
    let sy = |px: i32| lay.scale(px) + dy;
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);

    // Profiles table card
    canvas.draw_rounded_box(
        sr(lay.card_profiles_list),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(190), COL_DIVIDER);

    for abs_idx in view.list_profiles.visible_range() {
        let Some(rec) = core.app_profiles.get(abs_idx) else {
            continue;
        };
        let row = sr(view.list_profiles.row_rect(abs_idx));
        let row_hov = matches!(
            view.hovered,
            Some(ModuleHitTarget::HoverProfileRow(i))
                | Some(ModuleHitTarget::DeleteProfile(i))
                | Some(ModuleHitTarget::ToggleProfileRule { idx: i, .. })
                if i == abs_idx
        );
        canvas.draw_rounded_box(
            row,
            sf(4.0),
            if row_hov {
                COL_CARD_ROW_HOVER
            } else {
                COL_SEGMENT_WELL
            },
            Some((COL_CARD_BORDER, border_w)),
        );

        let flags = [
            rec.force_borderless,
            rec.auto_free_cursor,
            rec.exclude_window_snap,
            rec.exclude_window_memory,
        ];
        for (rule, &active) in flags.iter().enumerate() {
            let btn = lay.profile_rule_rect_in_row(row, rule);
            let target = ModuleHitTarget::ToggleProfileRule {
                idx: abs_idx,
                rule: rule as u8,
            };
            let hov = view.hovered == Some(target);
            let prs = view.pressed == Some(target);
            let fill = if active {
                COL_ACCENT
            } else if hov || prs {
                COL_ROW_HOVER
            } else {
                COL_CARD
            };
            let border = if active {
                COL_ACCENT
            } else {
                COL_CARD_BORDER
            };
            canvas.draw_rounded_box(btn, sf(4.0), fill, Some((border, border_w)));
        }

        let rm_rect = row_delete_btn_rect(row, lay.dpi);
        let rm_hov = view.hovered == Some(ModuleHitTarget::DeleteProfile(abs_idx));
        if rm_hov {
            canvas.draw_rounded_box(rm_rect, sf(4.0), COL_DANGER_BG, None);
        }
        draw_close_x(
            canvas,
            (rm_rect.left + rm_rect.right) as f32 * 0.5,
            (rm_rect.top + rm_rect.bottom) as f32 * 0.5,
            sf(0.85),
            if rm_hov {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
        );
    }
    view.list_profiles.draw_scrollbar(
        canvas,
        dy,
        lay.dpi,
        view.hovered == Some(ModuleHitTarget::InnerListScrollbar(InnerListId::AppProfiles)),
        view.dragging_inner_scrollbar == Some(InnerListId::AppProfiles),
    );

    // Add from running windows card
    canvas.draw_rounded_box(
        sr(lay.card_profiles_add),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_profiles_refresh),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::RefreshProfileRunningExes),
        view.pressed == Some(ModuleHitTarget::RefreshProfileRunningExes),
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(436), COL_DIVIDER);

    running_picker::draw_shapes(canvas, view, border_w, ModuleHitTarget::AddRunningProfile);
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

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(520),
            bottom: sy(160),
        },
        "Правила по приложениям",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(520),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        &format!(
            "{} / {}",
            core.app_profiles.len(),
            crate::storage::MAX_APP_PROFILES
        ),
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Table headers
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_DIM,
        RECT {
            left: s(CARD_INNER_LEFT + 6),
            top: sy(169),
            right: s(406),
            bottom: sy(188),
        },
        "Процесс (.exe)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let vp_shifted = sr(view.list_profiles.viewport_rect);
    for (rule, label) in RULE_LABELS.iter().enumerate() {
        let col_rect = lay.profile_rule_rect_in_row(vp_shifted, rule);
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_DIM,
            RECT {
                left: col_rect.left,
                top: sy(169),
                right: col_rect.right,
                bottom: sy(188),
            },
            label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let total = core.app_profiles.len();
    if total == 0 {
        draw_text_line(
            mem_dc,
            fonts.body,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(220),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(320),
            },
            "Нет профилей. Выберите открытое окно ниже, чтобы задать правила.",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        for abs_idx in view.list_profiles.visible_range() {
            let Some(rec) = core.app_profiles.get(abs_idx) else {
                continue;
            };
            let row = sr(view.list_profiles.row_rect(abs_idx));
            draw_text_line(
                mem_dc,
                fonts.body,
                if core.draft_cfg.enable_app_profiles_module {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_MUTED
                },
                RECT {
                    left: row.left + s(6),
                    top: row.top,
                    right: s(406),
                    bottom: row.bottom,
                },
                &rec.exe_name,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            let flags = [
                rec.force_borderless,
                rec.auto_free_cursor,
                rec.exclude_window_snap,
                rec.exclude_window_memory,
            ];
            for (rule, &active) in flags.iter().enumerate() {
                let btn = lay.profile_rule_rect_in_row(row, rule);
                draw_text_line(
                    mem_dc,
                    fonts.small,
                    if active {
                        COL_CARD
                    } else {
                        COL_TEXT_SECONDARY
                    },
                    btn,
                    if active { "Вкл" } else { "Выкл" },
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
        }
    }

    // Add from running windows card
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(378),
            right: s(680),
            bottom: sy(396),
        },
        "Добавить из открытых окон",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let btn_ref = sr(lay.btn_profiles_refresh);
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: sy(408),
            right: btn_ref.left - s(10),
            bottom: sy(430),
        },
        "Быстрое добавление профилей (сохраняется локально в SQLite)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.hovered == Some(ModuleHitTarget::RefreshProfileRunningExes) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_ref,
        "Обновить",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let count_rect = RECT {
        left: s(680),
        top: s(378),
        right: s(CONTENT_RIGHT),
        bottom: s(396),
    };
    running_picker::draw_text(
        mem_dc,
        view,
        fonts,
        "Все открытые приложения уже добавлены или не найдены.",
        "Нажмите на процесс, чтобы сразу добавить его в таблицу выше",
        Some(count_rect),
    );
}
