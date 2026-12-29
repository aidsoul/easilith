use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, IMAGE_EDITOR_LAUNCH_MODE_PRESETS,
    SCREENSHOT_FORMAT_PRESETS,
};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{CaptureTarget, SharedSettingsCore, UiFonts};
use super::{draw_info_note_icon, draw_info_note_text, draw_section_header};
use crate::hotkeys::CommandAction;
use crate::shortcuts::{ShortcutLocation, ShortcutStatus};
use crate::ui_common::{
    draw_action_button_shape, draw_bind_button_shape_ex, draw_text_line, draw_toggle_row_shapes,
    pt_in_rect, Canvas, COL_ACCENT, COL_BTN_PRESS, COL_CARD, COL_CARD_BORDER, COL_DIVIDER,
    COL_SEGMENT_ACTIVE, COL_SEGMENT_WELL, COL_SUCCESS_TEXT, COL_TEXT_DIM, COL_TEXT_MUTED,
    COL_TEXT_PRIMARY,
};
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
    if pt_in_rect(lay.btn_editor_hotkey, x, y) {
        return Some(ModuleHitTarget::BindHotkey(
            CommandAction::OpenImageEditor.index(),
        ));
    }
    if pt_in_rect(lay.btn_editor_cut_fills[0], x, y) {
        return Some(ModuleHitTarget::SelectEditorCutTransparent(true));
    }
    if pt_in_rect(lay.btn_editor_cut_fills[1], x, y) {
        return Some(ModuleHitTarget::SelectEditorCutTransparent(false));
    }
    if pt_in_rect(lay.row_editor_checkerboard, x, y) {
        return Some(ModuleHitTarget::ToggleEditorCheckerboard);
    }
    if pt_in_rect(lay.row_editor_gpu_accel, x, y) {
        return Some(ModuleHitTarget::ToggleEditorGpuAccel);
    }
    for (idx, r) in lay.btn_editor_launch_modes.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectEditorLaunchMode(idx));
        }
    }
    for (idx, r) in lay.btn_editor_formats.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectEditorDefaultFormat(idx));
        }
    }
    if pt_in_rect(lay.btn_editor_shortcut_start, x, y) {
        return Some(ModuleHitTarget::ToggleEditorShortcut(
            ShortcutLocation::StartMenu,
        ));
    }
    if pt_in_rect(lay.btn_editor_shortcut_desktop, x, y) {
        return Some(ModuleHitTarget::ToggleEditorShortcut(
            ShortcutLocation::Desktop,
        ));
    }
    if core.draft_cfg.enable_image_editor_module && pt_in_rect(lay.btn_open_image_editor, x, y) {
        return Some(ModuleHitTarget::OpenStandaloneImageEditor);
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
            "При выключении модуля скрываются кнопки правки, хоткей не срабатывает, а открытые окна редактора закрываются.",
            lay.row_enable,
        );
    }
    if pt_in_rect(lay.row_editor_cut_fill, x, y) {
        return out(
            "Что оставлять на месте вырезанного фрагмента (Cutout / Delete): прозрачность (α=0) или текущий цвет кисти.",
            lay.row_editor_cut_fill,
        );
    }
    if pt_in_rect(lay.row_editor_checkerboard, x, y) {
        return out(
            "Отображать тёмную шахматную сетку под прозрачными областями при вырезании и редактировании PNG/WebP.",
            lay.row_editor_checkerboard,
        );
    }
    if pt_in_rect(lay.row_editor_gpu_accel, x, y) {
        return out(
            "Аппаратный рендер Direct2D на GPU для плавного зума, панорамирования и рисования. При отключении используется CPU (GDI). Применяется к новым окнам редактора.",
            lay.row_editor_gpu_accel,
        );
    }
    if pt_in_rect(lay.row_editor_launch_mode, x, y) {
        return out(
            "Что делать при запуске без файла (по горячей клавише, из трея или кнопкой ниже).",
            lay.row_editor_launch_mode,
        );
    }
    if pt_in_rect(lay.row_editor_format, x, y) {
        return out(
            "Формат файла по умолчанию в диалоге «Сохранить как» для нового холста или буфера обмена.",
            lay.row_editor_format,
        );
    }
    if pt_in_rect(lay.btn_editor_shortcut_start, x, y) {
        return out(
            "Создаёт, обновляет или удаляет ярлык «Редактор изображений Easilith» в меню «Пуск».",
            lay.btn_editor_shortcut_start,
        );
    }
    if pt_in_rect(lay.btn_editor_shortcut_desktop, x, y) {
        return out(
            "Создаёт, обновляет или удаляет ярлык «Редактор изображений Easilith» на Рабочем столе.",
            lay.btn_editor_shortcut_desktop,
        );
    }
    if pt_in_rect(lay.btn_open_image_editor, x, y) {
        return out(
            "Запустить отдельный процесс редактора изображений согласно выбранному режиму старта.",
            lay.btn_open_image_editor,
        );
    }
    None
}

pub(in crate::settings_ui) fn handle_click(
    core: &mut SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    match target {
        ModuleHitTarget::SelectEditorCutTransparent(transparent) => {
            if core.draft_cfg.image_editor_cut_transparent != transparent {
                core.draft_cfg.image_editor_cut_transparent = transparent;
                core.apply_config_immediately("Сохранение...", None);
            }
            true
        }
        ModuleHitTarget::ToggleEditorCheckerboard => {
            core.draft_cfg.image_editor_checkerboard = !core.draft_cfg.image_editor_checkerboard;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::ToggleEditorGpuAccel => {
            core.draft_cfg.image_editor_gpu_accel = !core.draft_cfg.image_editor_gpu_accel;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::SelectEditorLaunchMode(idx) => {
            if let Some(&mode) = IMAGE_EDITOR_LAUNCH_MODE_PRESETS.get(idx) {
                if core.draft_cfg.image_editor_launch_mode != mode {
                    core.draft_cfg.image_editor_launch_mode = mode;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::SelectEditorDefaultFormat(idx) => {
            if let Some(&fmt) = SCREENSHOT_FORMAT_PRESETS.get(idx) {
                if core.draft_cfg.image_editor_default_format != fmt {
                    core.draft_cfg.image_editor_default_format = fmt;
                    core.apply_config_immediately("Сохранение...", None);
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
    let dpi = lay.dpi;
    let dy = -view.scroll_y;
    let sr = |r: RECT| shift_rect_y(r, dy);
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sf = |px: f32| lay.scale_f32(px);
    let mod_on = core.draft_cfg.enable_image_editor_module;

    canvas.draw_rounded_box(
        sr(lay.card_editor_opts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    // Row 1: Hotkey
    let hk_idx = CommandAction::OpenImageEditor.index();
    let hk_capturing = core.capturing == Some(CaptureTarget::Hotkey(hk_idx));
    let hk_assigned = core
        .draft_cfg
        .hotkey_for_action(CommandAction::OpenImageEditor)
        .is_some();
    let hk_target = ModuleHitTarget::BindHotkey(hk_idx);
    draw_bind_button_shape_ex(
        canvas,
        sr(lay.btn_editor_hotkey),
        sf(4.0),
        border_w,
        mod_on,
        hk_assigned,
        hk_capturing,
        view.hovered == Some(hk_target),
        view.pressed == Some(hk_target),
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(205), COL_DIVIDER);

    // Row 2: Cut-hole fill segmented well
    canvas.draw_rounded_box(
        sr(lay.editor_cut_fill_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, transparent) in [true, false].iter().enumerate() {
        let selected = core.draft_cfg.image_editor_cut_transparent == *transparent;
        let target = ModuleHitTarget::SelectEditorCutTransparent(*transparent);
        let hovered = view.hovered == Some(target);
        let pressed = view.pressed == Some(target);
        let btn = sr(lay.btn_editor_cut_fills[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if mod_on { COL_SEGMENT_ACTIVE } else { COL_CARD },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(243), COL_DIVIDER);

    // Row 3: Checkerboard toggle
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_editor_checkerboard),
        core.draft_cfg.image_editor_checkerboard && mod_on,
        view.hovered == Some(ModuleHitTarget::ToggleEditorCheckerboard),
        border_w,
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(281), COL_DIVIDER);

    // Row 4: GPU acceleration toggle
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_editor_gpu_accel),
        core.draft_cfg.image_editor_gpu_accel && mod_on,
        view.hovered == Some(ModuleHitTarget::ToggleEditorGpuAccel),
        border_w,
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(319), COL_DIVIDER);

    // Row 5: Launch mode segmented well
    canvas.draw_rounded_box(
        sr(lay.editor_launch_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &mode) in IMAGE_EDITOR_LAUNCH_MODE_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.image_editor_launch_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectEditorLaunchMode(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectEditorLaunchMode(idx));
        let btn = sr(lay.btn_editor_launch_modes[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if mod_on { COL_SEGMENT_ACTIVE } else { COL_CARD },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(357), COL_DIVIDER);

    // Row 6: Default save format segmented well
    canvas.draw_rounded_box(
        sr(lay.editor_format_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &fmt) in SCREENSHOT_FORMAT_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.image_editor_default_format == fmt;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectEditorDefaultFormat(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectEditorDefaultFormat(idx));
        let btn = sr(lay.btn_editor_formats[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if mod_on { COL_SEGMENT_ACTIVE } else { COL_CARD },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    // Card 2: Launch shortcuts (Start Menu & Desktop)
    canvas.draw_rounded_box(
        sr(lay.card_editor_shortcuts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    let sc = core.shortcuts_matrix();
    let start_st = sc.editor_start_menu;
    let desktop_st = sc.editor_desktop;
    let dot_col = if start_st == ShortcutStatus::OutdatedPath
        || desktop_st == ShortcutStatus::OutdatedPath
    {
        COL_ACCENT
    } else if start_st == ShortcutStatus::Installed || desktop_st == ShortcutStatus::Installed {
        COL_SUCCESS_TEXT
    } else {
        COL_TEXT_DIM
    };
    if !view.module_icon_rgba.is_empty() && view.module_icon_size > 0 {
        canvas.draw_rgba(
            s(CARD_INNER_LEFT),
            sy(455) - view.module_icon_size / 2,
            view.module_icon_size,
            view.module_icon_size,
            &view.module_icon_rgba,
        );
    }
    canvas.draw_circle(
        s(CARD_INNER_LEFT + 23) as f32,
        sy(455) as f32,
        sf(3.2).max(2.5),
        dot_col,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(490), COL_DIVIDER);

    draw_action_button_shape(
        canvas,
        sr(lay.btn_editor_shortcut_start),
        sf(4.0),
        border_w,
        start_st != ShortcutStatus::Installed,
        view.hovered == Some(ModuleHitTarget::ToggleEditorShortcut(ShortcutLocation::StartMenu)),
        view.pressed == Some(ModuleHitTarget::ToggleEditorShortcut(ShortcutLocation::StartMenu)),
    );
    draw_action_button_shape(
        canvas,
        sr(lay.btn_editor_shortcut_desktop),
        sf(4.0),
        border_w,
        desktop_st == ShortcutStatus::OutdatedPath,
        view.hovered == Some(ModuleHitTarget::ToggleEditorShortcut(ShortcutLocation::Desktop)),
        view.pressed == Some(ModuleHitTarget::ToggleEditorShortcut(ShortcutLocation::Desktop)),
    );

    // Section note (borderless info icon + muted text)
    draw_info_note_icon(canvas, lay, dy, lay.card_editor_info);
}

pub(in crate::settings_ui) unsafe fn draw_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let sr = |r: RECT| shift_rect_y(r, dy);
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let mod_on = core.draft_cfg.enable_image_editor_module;

    draw_section_header(
        mem_dc,
        lay,
        fonts,
        dy,
        142,
        160,
        "Параметры редактора",
        Some(if mod_on {
            "Нажмите на комбинацию для смены"
        } else {
            "Отключается вместе с модулем"
        }),
    );

    // Row 1: Hotkey
    let row_hk = sr(lay.row_editor_hotkey);
    let btn_hk = sr(lay.btn_editor_hotkey);
    let hk_idx = CommandAction::OpenImageEditor.index();
    let hk_capturing = core.capturing == Some(CaptureTarget::Hotkey(hk_idx));
    let hk_assigned = core
        .draft_cfg
        .hotkey_for_action(CommandAction::OpenImageEditor)
        .is_some();
    draw_text_line(
        mem_dc,
        fonts.body,
        if hk_capturing {
            COL_ACCENT
        } else if mod_on {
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
        "Открыть редактор",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let (hk_font, hk_col, hk_label) = if hk_capturing {
        (fonts.small, COL_ACCENT, "Нажмите клавиши…".to_string())
    } else if !hk_assigned {
        (
            fonts.small,
            COL_TEXT_MUTED,
            core.draft_cfg
                .hotkey_label_for_action(CommandAction::OpenImageEditor),
        )
    } else {
        (
            fonts.keycap,
            if mod_on {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_DIM
            },
            core.draft_cfg
                .hotkey_label_for_action(CommandAction::OpenImageEditor),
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

    // Row 2: Cut-hole fill
    let row_cut = sr(lay.row_editor_cut_fill);
    let well_cut = sr(lay.editor_cut_fill_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_cut.top,
            right: well_cut.left - s(8),
            bottom: row_cut.bottom,
        },
        "Фон при вырезании",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, (transparent, label)) in [(true, "Прозрачный"), (false, "Цвет")].iter().enumerate() {
        let selected = core.draft_cfg.image_editor_cut_transparent == *transparent;
        let hovered =
            view.hovered == Some(ModuleHitTarget::SelectEditorCutTransparent(*transparent));
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !mod_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_editor_cut_fills[idx]),
            label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Row 3: Checkerboard
    let row_check = sr(lay.row_editor_checkerboard);
    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on && core.draft_cfg.image_editor_checkerboard {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_check.top,
            right: row_check.right - s(56),
            bottom: row_check.bottom,
        },
        "Шахматный фон для прозрачности",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Row 4: GPU acceleration
    let row_gpu = sr(lay.row_editor_gpu_accel);
    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on && core.draft_cfg.image_editor_gpu_accel {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_gpu.top,
            right: row_gpu.right - s(56),
            bottom: row_gpu.bottom,
        },
        "Аппаратное ускорение (GPU)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Row 5: Launch mode
    let row_launch = sr(lay.row_editor_launch_mode);
    let well_launch = sr(lay.editor_launch_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_launch.top,
            right: well_launch.left - s(8),
            bottom: row_launch.bottom,
        },
        "При пустом запуске",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &mode) in IMAGE_EDITOR_LAUNCH_MODE_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.image_editor_launch_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectEditorLaunchMode(idx));
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !mod_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_editor_launch_modes[idx]),
            mode.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Row 5: Default save format
    let row_fmt = sr(lay.row_editor_format);
    let well_fmt = sr(lay.editor_format_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_fmt.top,
            right: well_fmt.left - s(8),
            bottom: row_fmt.bottom,
        },
        "Формат сохранения",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &fmt) in SCREENSHOT_FORMAT_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.image_editor_default_format == fmt;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectEditorDefaultFormat(idx));
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !mod_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_editor_formats[idx]),
            fmt.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Section 2: Launch Shortcuts
    draw_section_header(mem_dc, lay, fonts, dy, 414, 432, "Ярлыки запуска", None);

    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT + 33),
            top: sy(445),
            right: s(560),
            bottom: sy(465),
        },
        "Редактор изображений Easilith",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let sc = core.shortcuts_matrix();
    let start_st = sc.editor_start_menu;
    let desktop_st = sc.editor_desktop;
    let status_word = |st: ShortcutStatus| match st {
        ShortcutStatus::Installed => "создан",
        ShortcutStatus::OutdatedPath => "обновить",
        ShortcutStatus::NotInstalled => "нет",
    };
    let status_summary = format!(
        "Пуск: {} · Стол: {}",
        status_word(start_st),
        status_word(desktop_st)
    );
    let status_summary_col = if start_st == ShortcutStatus::OutdatedPath
        || desktop_st == ShortcutStatus::OutdatedPath
    {
        COL_ACCENT
    } else if start_st == ShortcutStatus::Installed || desktop_st == ShortcutStatus::Installed {
        COL_SUCCESS_TEXT
    } else {
        COL_TEXT_MUTED
    };
    draw_text_line(
        mem_dc,
        fonts.small,
        status_summary_col,
        RECT {
            left: s(564),
            top: sy(445),
            right: s(CARD_INNER_RIGHT),
            bottom: sy(465),
        },
        &status_summary,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: sy(466),
            right: s(CARD_INNER_RIGHT),
            bottom: sy(485),
        },
        "Быстрый запуск редактора из меню «Пуск» или с Рабочего стола (авто-вставка из буфера)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let start_btn_label = match start_st {
        ShortcutStatus::NotInstalled => "Создать в меню «Пуск»",
        ShortcutStatus::OutdatedPath => "Обновить в меню «Пуск»",
        ShortcutStatus::Installed => "Удалить из меню «Пуск»",
    };
    let desktop_btn_label = match desktop_st {
        ShortcutStatus::NotInstalled => "Создать на Рабочем столе",
        ShortcutStatus::OutdatedPath => "Обновить на Рабочем столе",
        ShortcutStatus::Installed => "Удалить с Рабочего стола",
    };
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        sr(lay.btn_editor_shortcut_start),
        start_btn_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        sr(lay.btn_editor_shortcut_desktop),
        desktop_btn_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Borderless section note
    draw_info_note_text(
        mem_dc,
        lay,
        fonts,
        dy,
        lay.card_editor_info,
        "Вырезание (M): выделите область, перетащите или масштабируйте рамкой.\nEnter — закрепить слой · Delete — вырезать · Ctrl+V / перетаскивание — вставить.\nКолесо мыши — зум к курсору (10%–800%) · Пробел или СКМ — панорамирование.",
    );
}
