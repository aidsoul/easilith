use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT, CONTENT_RIGHT,
    HOTKEYS_GROUP_PROCESS_KILLER,
};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{CaptureTarget, SharedSettingsCore, StatusKind, UiFonts};
use super::super::virtual_list::{row_delete_btn_rect, InnerListId};
use super::running_picker;
use crate::ui_common::{
    draw_bind_button_shape, draw_close_x, draw_subtle_button_shape, draw_text_line,
    draw_toggle_row_shapes, pt_in_rect, Canvas, COL_ACCENT, COL_CARD, COL_CARD_BORDER,
    COL_CARD_ROW_HOVER, COL_DANGER_BG, COL_DIVIDER, COL_SEGMENT_WELL, COL_TEXT_DIM,
    COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use crate::window_memory::list_running_window_exes;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
};

pub(in crate::settings_ui) fn hit_test(
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    x: i32,
    y: i32,
) -> Option<ModuleHitTarget> {
    let lay = &view.layout;
    for (pos, &action) in HOTKEYS_GROUP_PROCESS_KILLER.iter().enumerate() {
        if pt_in_rect(lay.btn_pk_hotkeys[pos], x, y) {
            return Some(ModuleHitTarget::BindHotkey(action.index()));
        }
    }
    if pt_in_rect(lay.row_pk_show_toast, x, y) {
        return Some(ModuleHitTarget::ToggleProcessKillerToast);
    }
    if pt_in_rect(lay.btn_pk_refresh_exes, x, y) {
        return Some(ModuleHitTarget::RefreshPkRunningExes);
    }
    if view.list_pk_protected.hit_test_scrollbar(x, y) {
        return Some(ModuleHitTarget::InnerListScrollbar(
            InnerListId::ProcessKillerProtected,
        ));
    }
    if let Some((abs_idx, row_rect)) = view.list_pk_protected.hit_test_row(x, y) {
        if pt_in_rect(row_delete_btn_rect(row_rect, lay.dpi), x, y) {
            return Some(ModuleHitTarget::RemovePkProtected(abs_idx));
        }
        return Some(ModuleHitTarget::HoverPkProtectedRow(abs_idx));
    }
    if let Some(hit) = running_picker::hit_test(view, x, y, ModuleHitTarget::AddPkRunningProtected)
    {
        return Some(hit);
    }
    if core.draft_cfg.enable_process_killer_module && pt_in_rect(lay.btn_pk_launch_picker, x, y) {
        return Some(ModuleHitTarget::LaunchProcessKillerPicker);
    }
    None
}

pub(in crate::settings_ui) fn tooltip_at(
    view: &InlineModuleView,
    x: i32,
    y: i32,
) -> Option<(&'static str, RECT)> {
    let lay = &view.layout;
    let out = |tip: &'static str, anchor: RECT| Some((tip, shift_rect_y(anchor, -view.scroll_y)));
    if pt_in_rect(lay.row_enable, x, y) {
        return out(
            "При выключении горячие клавиши не срабатывают, а активный оверлей выбора окна сразу закрывается.",
            lay.row_enable,
        );
    }
    if pt_in_rect(lay.pk_hotkey_rows[0], x, y) {
        return out(
            "Немедленно завершает процесс активного окна через TerminateProcess (работает даже для зависших окон).",
            lay.pk_hotkey_rows[0],
        );
    }
    if pt_in_rect(lay.pk_hotkey_rows[1], x, y) {
        return out(
            "Открывает лёгкий оверлей-прицел: клик ЛКМ по любому окну завершает его процесс, ПКМ или Esc отменяет.",
            lay.pk_hotkey_rows[1],
        );
    }
    if pt_in_rect(lay.row_pk_show_toast, x, y) {
        return out(
            "Показывать короткое уведомление после завершения процесса или при отказе в доступе.",
            lay.row_pk_show_toast,
        );
    }
    if pt_in_rect(lay.btn_pk_launch_picker, x, y) {
        return out(
            "Запустить режим прицела сейчас, чтобы кликнуть и закрыть зависшее окно.",
            lay.btn_pk_launch_picker,
        );
    }
    None
}

pub(in crate::settings_ui) fn handle_wheel(
    view: &mut InlineModuleView,
    delta: i16,
    ux: i32,
    uy: i32,
) -> bool {
    if view.list_pk_protected.contains_point(ux, uy) {
        return view.list_pk_protected.scroll_by_wheel(delta);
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
        ModuleHitTarget::ToggleProcessKillerToast => {
            core.draft_cfg.process_killer_show_toast = !core.draft_cfg.process_killer_show_toast;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::RemovePkProtected(idx) => {
            if idx < core.draft_cfg.process_killer_protected_exes.len() {
                core.draft_cfg.process_killer_protected_exes.remove(idx);
                view.list_pk_protected
                    .recalculate(core.draft_cfg.process_killer_protected_exes.len());
                view.rebuild_running_windows(core, false);
                core.apply_config_immediately("Сохранение...", None);
            }
            true
        }
        ModuleHitTarget::AddPkRunningProtected(chip_idx) => {
            if core.draft_cfg.process_killer_protected_exes.len() >= 256 {
                core.set_status(
                    StatusKind::Notice,
                    "Достигнут лимит: максимум 256 защищённых процессов.",
                );
                return true;
            }
            let selected = view.running_filtered.get(chip_idx).cloned();
            if let Some(exe) = selected {
                if !core
                    .draft_cfg
                    .process_killer_protected_exes
                    .iter()
                    .any(|ex| ex.eq_ignore_ascii_case(&exe))
                {
                    core.draft_cfg.process_killer_protected_exes.push(exe);
                    view.list_pk_protected
                        .recalculate(core.draft_cfg.process_killer_protected_exes.len());
                    view.list_pk_protected.scroll_to_end();
                    view.rebuild_running_windows(core, false);
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::RefreshPkRunningExes => {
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
    let dpi = lay.dpi;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);
    let mod_on = core.draft_cfg.enable_process_killer_module;

    // Card 1: Hotkeys + toast option
    canvas.draw_rounded_box(
        sr(lay.card_pk_opts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    for (pos, &action) in HOTKEYS_GROUP_PROCESS_KILLER.iter().enumerate() {
        let row = sr(lay.pk_hotkey_rows[pos]);
        let btn = sr(lay.btn_pk_hotkeys[pos]);
        let idx = action.index();
        if pos > 0 {
            canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row.top, COL_DIVIDER);
        }
        draw_bind_button_shape(
            canvas,
            btn,
            sf(4.0),
            border_w,
            mod_on,
            core.capturing == Some(CaptureTarget::Hotkey(idx)),
            view.hovered == Some(ModuleHitTarget::BindHotkey(idx)),
            view.pressed == Some(ModuleHitTarget::BindHotkey(idx)),
        );
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(236), COL_DIVIDER);

    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_pk_show_toast),
        core.draft_cfg.process_killer_show_toast && mod_on,
        view.hovered == Some(ModuleHitTarget::ToggleProcessKillerToast),
        border_w,
    );

    // Card 2: Protected processes list
    canvas.draw_rounded_box(
        sr(lay.card_pk_protected),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    for abs_idx in view.list_pk_protected.visible_range() {
        let row = sr(view.list_pk_protected.row_rect(abs_idx));
        let rm_rect = row_delete_btn_rect(row, dpi);
        let rm_hov = view.hovered == Some(ModuleHitTarget::RemovePkProtected(abs_idx));
        let row_hov =
            rm_hov || view.hovered == Some(ModuleHitTarget::HoverPkProtectedRow(abs_idx));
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
    view.list_pk_protected.draw_scrollbar(
        canvas,
        dy,
        dpi,
        view.hovered
            == Some(ModuleHitTarget::InnerListScrollbar(
                InnerListId::ProcessKillerProtected,
            )),
        view.dragging_inner_scrollbar == Some(InnerListId::ProcessKillerProtected),
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(481), COL_DIVIDER);

    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_pk_refresh_exes),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::RefreshPkRunningExes),
        view.pressed == Some(ModuleHitTarget::RefreshPkRunningExes),
    );

    running_picker::draw_shapes(
        canvas,
        view,
        border_w,
        ModuleHitTarget::AddPkRunningProtected,
    );

    // Card 3: Built-in safety note
    canvas.draw_rounded_box(
        sr(lay.card_pk_info),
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
    let mod_on = core.draft_cfg.enable_process_killer_module;

    // Section 1 header
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(510),
            bottom: sy(160),
        },
        "Горячие клавиши и уведомления",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(510),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        if mod_on {
            "Нажмите на комбинацию для смены"
        } else {
            "Отключается вместе с модулем"
        },
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Hotkey rows
    for (pos, &action) in HOTKEYS_GROUP_PROCESS_KILLER.iter().enumerate() {
        let row = sr(lay.pk_hotkey_rows[pos]);
        let btn = sr(lay.btn_pk_hotkeys[pos]);
        let idx = action.index();
        let is_capturing = core.capturing == Some(CaptureTarget::Hotkey(idx));

        draw_text_line(
            mem_dc,
            fonts.body,
            if is_capturing {
                COL_ACCENT
            } else if mod_on {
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
            (COL_ACCENT, "Нажмите клавиши…".to_string())
        } else {
            (
                if mod_on {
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

    // Toast toggle row
    let row_toast = sr(lay.row_pk_show_toast);
    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on && core.draft_cfg.process_killer_show_toast {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_toast.top,
            right: row_toast.right - s(56),
            bottom: row_toast.bottom,
        },
        "Показывать уведомления о завершении",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Section 2 header: Protected processes
    let total = core.draft_cfg.process_killer_protected_exes.len();
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(292),
            right: s(560),
            bottom: sy(310),
        },
        "Защищённые процессы",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let count_label = format!("{}", total);
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(560),
            top: sy(292),
            right: s(CONTENT_RIGHT),
            bottom: sy(310),
        },
        &count_label,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    if total == 0 {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(328),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(354),
            },
            "Пользовательский список защиты пуст (системные процессы защищены всегда).",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        for abs_idx in view.list_pk_protected.visible_range() {
            let row = sr(view.list_pk_protected.row_rect(abs_idx));
            let rm = row_delete_btn_rect(row, lay.dpi);
            if let Some(name) = core.draft_cfg.process_killer_protected_exes.get(abs_idx) {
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

    let btn_ref = sr(lay.btn_pk_refresh_exes);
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
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.hovered == Some(ModuleHitTarget::RefreshPkRunningExes) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_ref,
        "Обновить",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let count_rect = RECT {
        left: s(560),
        top: lay.btn_pk_refresh_exes.top,
        right: lay.btn_pk_refresh_exes.left - s(10),
        bottom: lay.btn_pk_refresh_exes.bottom,
    };
    running_picker::draw_text(
        mem_dc,
        view,
        fonts,
        "Нет новых открытых приложений для добавления.",
        "Нажмите на приложение, чтобы добавить в список защиты",
        Some(count_rect),
    );

    // Card 3: Built-in safety note
    let card_info = sr(lay.card_pk_info);
    let info_lines = [
        "Системные процессы (explorer.exe, dwm.exe, easilith.exe и др.) защищены автоматически.",
        "Зависшие окна (DWM Ghost) и UWP-приложения распознаются без сканирования системы.",
    ];
    for (idx, line) in info_lines.iter().enumerate() {
        let top = card_info.top + s(10 + (idx as i32) * 22);
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top,
                right: s(CARD_INNER_RIGHT),
                bottom: top + s(20),
            },
            line,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}
