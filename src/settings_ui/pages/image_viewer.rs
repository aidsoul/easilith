use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, IMAGE_VIEWER_WHEEL_PRESETS,
};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{SharedSettingsCore, UiFonts};
use super::draw_section_header;
use crate::image_viewer::AssociationStatus;
use crate::shortcuts::{ShortcutLocation, ShortcutStatus};
use crate::ui_common::{
    draw_action_button_shape, draw_text_line, draw_toggle_row_shapes, pt_in_rect, Canvas,
    COL_ACCENT, COL_BTN_PRESS, COL_CARD, COL_CARD_BORDER, COL_DIVIDER, COL_SEGMENT_ACTIVE,
    COL_SEGMENT_WELL, COL_SUCCESS_TEXT, COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
};

pub(in crate::settings_ui) fn hit_test(
    view: &InlineModuleView,
    x: i32,
    y: i32,
) -> Option<ModuleHitTarget> {
    let lay = &view.layout;
    if pt_in_rect(lay.row_viewer_single_instance, x, y) {
        return Some(ModuleHitTarget::ToggleViewerSingleInstance);
    }
    if pt_in_rect(lay.row_viewer_checkerboard, x, y) {
        return Some(ModuleHitTarget::ToggleViewerCheckerboard);
    }
    if pt_in_rect(lay.row_viewer_gpu_accel, x, y) {
        return Some(ModuleHitTarget::ToggleViewerGpuAccel);
    }
    for (idx, r) in lay.btn_viewer_wheels.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectViewerWheelMode(idx));
        }
    }
    if pt_in_rect(lay.btn_viewer_assoc_toggle, x, y) {
        return Some(ModuleHitTarget::ToggleWindowsImageAssoc);
    }
    if pt_in_rect(lay.btn_viewer_default_apps, x, y) {
        return Some(ModuleHitTarget::OpenWindowsDefaultApps);
    }
    if pt_in_rect(lay.btn_viewer_shortcut_start, x, y) {
        return Some(ModuleHitTarget::ToggleViewerShortcut(
            ShortcutLocation::StartMenu,
        ));
    }
    if pt_in_rect(lay.btn_viewer_shortcut_desktop, x, y) {
        return Some(ModuleHitTarget::ToggleViewerShortcut(
            ShortcutLocation::Desktop,
        ));
    }
    if pt_in_rect(lay.btn_open_image_file, x, y) {
        return Some(ModuleHitTarget::OpenImageFileInViewer);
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
    if pt_in_rect(lay.row_viewer_single_instance, x, y) {
        return out(
            "Если включено, открытие нового изображения заменяет уже открытое окно просмотра.",
            lay.row_viewer_single_instance,
        );
    }
    if pt_in_rect(lay.row_viewer_checkerboard, x, y) {
        return out(
            "Показывает тёмную шахматную сетку под полупрозрачными областями PNG, WebP, GIF и ICO.",
            lay.row_viewer_checkerboard,
        );
    }
    if pt_in_rect(lay.row_viewer_gpu_accel, x, y) {
        return out(
            "Аппаратный рендер Direct2D на GPU для плавного зума, панорамирования и мгновенного поворота. При отключении используется CPU (SSE2/GDI).",
            lay.row_viewer_gpu_accel,
        );
    }
    if pt_in_rect(lay.row_viewer_wheel, x, y) {
        return out(
            "Ctrl + колесо мыши всегда изменяет масштаб изображения независимо от выбранного режима.",
            lay.row_viewer_wheel,
        );
    }
    if pt_in_rect(lay.btn_viewer_assoc_toggle, x, y) {
        return out(
            "Добавляет или удаляет запись Easilith в HKCU\\Software\\Classes для меню «Открыть с помощью» и «Приложения по умолчанию» (без прав администратора).",
            lay.btn_viewer_assoc_toggle,
        );
    }
    if pt_in_rect(lay.btn_viewer_default_apps, x, y) {
        return out(
            "Открывает параметры Windows «Приложения по умолчанию», где можно назначить Easilith для нужных форматов изображений.",
            lay.btn_viewer_default_apps,
        );
    }
    if pt_in_rect(lay.btn_viewer_shortcut_start, x, y) {
        return out(
            "Создаёт, обновляет или удаляет ярлык «Просмотр изображений Easilith» в меню «Пуск».",
            lay.btn_viewer_shortcut_start,
        );
    }
    if pt_in_rect(lay.btn_viewer_shortcut_desktop, x, y) {
        return out(
            "Создаёт, обновляет или удаляет ярлык «Просмотр изображений Easilith» на Рабочем столе.",
            lay.btn_viewer_shortcut_desktop,
        );
    }
    if pt_in_rect(lay.btn_open_image_file, x, y) {
        return out(
            "Выбрать локальное изображение и открыть его в окне просмотра Easilith.",
            lay.btn_open_image_file,
        );
    }
    None
}

pub(in crate::settings_ui) fn handle_click(
    core: &mut SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    match target {
        ModuleHitTarget::ToggleViewerSingleInstance => {
            core.draft_cfg.image_viewer_single_instance =
                !core.draft_cfg.image_viewer_single_instance;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::ToggleViewerCheckerboard => {
            core.draft_cfg.image_viewer_checkerboard = !core.draft_cfg.image_viewer_checkerboard;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::ToggleViewerGpuAccel => {
            core.draft_cfg.image_viewer_gpu_accel = !core.draft_cfg.image_viewer_gpu_accel;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::SelectViewerWheelMode(idx) => {
            if let Some(&mode) = IMAGE_VIEWER_WHEEL_PRESETS.get(idx) {
                if core.draft_cfg.image_viewer_wheel_mode != mode {
                    core.draft_cfg.image_viewer_wheel_mode = mode;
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
    let mod_on = core.draft_cfg.enable_image_viewer_module;
    let assoc_status = core.image_viewer_assoc();

    // Card 1: Viewer options
    canvas.draw_rounded_box(
        sr(lay.card_viewer_opts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_viewer_single_instance),
        core.draft_cfg.image_viewer_single_instance && mod_on,
        view.hovered == Some(ModuleHitTarget::ToggleViewerSingleInstance),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(205), COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_viewer_checkerboard),
        core.draft_cfg.image_viewer_checkerboard && mod_on,
        view.hovered == Some(ModuleHitTarget::ToggleViewerCheckerboard),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(243), COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_viewer_gpu_accel),
        core.draft_cfg.image_viewer_gpu_accel && mod_on,
        view.hovered == Some(ModuleHitTarget::ToggleViewerGpuAccel),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(281), COL_DIVIDER);

    // Wheel action segmented well
    canvas.draw_rounded_box(
        sr(lay.viewer_wheel_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &mode) in IMAGE_VIEWER_WHEEL_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.image_viewer_wheel_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectViewerWheelMode(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectViewerWheelMode(idx));
        let btn = sr(lay.btn_viewer_wheels[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if mod_on {
                    COL_SEGMENT_ACTIVE
                } else {
                    COL_CARD
                },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    // Card 2: Windows File Associations & Default Apps
    canvas.draw_rounded_box(
        sr(lay.card_viewer_windows),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    let dot_col = match assoc_status {
        AssociationStatus::Registered => COL_SUCCESS_TEXT,
        AssociationStatus::OutdatedPath => COL_ACCENT,
        AssociationStatus::NotRegistered => COL_TEXT_DIM,
    };
    canvas.draw_circle(
        s(CARD_INNER_LEFT + 4) as f32,
        sy(377) as f32,
        sf(3.2).max(2.5),
        dot_col,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(412), COL_DIVIDER);

    let assoc_primary = assoc_status != AssociationStatus::Registered;
    draw_action_button_shape(
        canvas,
        sr(lay.btn_viewer_assoc_toggle),
        sf(4.0),
        border_w,
        assoc_primary,
        view.hovered == Some(ModuleHitTarget::ToggleWindowsImageAssoc),
        view.pressed == Some(ModuleHitTarget::ToggleWindowsImageAssoc),
    );
    draw_action_button_shape(
        canvas,
        sr(lay.btn_viewer_default_apps),
        sf(4.0),
        border_w,
        false,
        view.hovered == Some(ModuleHitTarget::OpenWindowsDefaultApps),
        view.pressed == Some(ModuleHitTarget::OpenWindowsDefaultApps),
    );

    // Card 3: Launch shortcuts (Start Menu & Desktop)
    canvas.draw_rounded_box(
        sr(lay.card_viewer_shortcuts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    let sc = core.shortcuts_matrix();
    let start_st = sc.viewer_start_menu;
    let desktop_st = sc.viewer_desktop;
    let sc_dot_col = if start_st == ShortcutStatus::OutdatedPath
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
            sy(521) - view.module_icon_size / 2,
            view.module_icon_size,
            view.module_icon_size,
            &view.module_icon_rgba,
        );
    }
    canvas.draw_circle(
        s(CARD_INNER_LEFT + 23) as f32,
        sy(521) as f32,
        sf(3.2).max(2.5),
        sc_dot_col,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(556), COL_DIVIDER);

    draw_action_button_shape(
        canvas,
        sr(lay.btn_viewer_shortcut_start),
        sf(4.0),
        border_w,
        start_st != ShortcutStatus::Installed,
        view.hovered == Some(ModuleHitTarget::ToggleViewerShortcut(ShortcutLocation::StartMenu)),
        view.pressed == Some(ModuleHitTarget::ToggleViewerShortcut(ShortcutLocation::StartMenu)),
    );
    draw_action_button_shape(
        canvas,
        sr(lay.btn_viewer_shortcut_desktop),
        sf(4.0),
        border_w,
        desktop_st == ShortcutStatus::OutdatedPath,
        view.hovered == Some(ModuleHitTarget::ToggleViewerShortcut(ShortcutLocation::Desktop)),
        view.pressed == Some(ModuleHitTarget::ToggleViewerShortcut(ShortcutLocation::Desktop)),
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
    let sr = |r: RECT| shift_rect_y(r, dy);
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let mod_on = core.draft_cfg.enable_image_viewer_module;
    let assoc_status = core.image_viewer_assoc();

    // Section 1: Viewer parameters
    draw_section_header(
        mem_dc,
        lay,
        fonts,
        dy,
        142,
        160,
        "Параметры просмотра",
        None,
    );

    let row_single = sr(lay.row_viewer_single_instance);
    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on && core.draft_cfg.image_viewer_single_instance {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_single.top,
            right: row_single.right - s(56),
            bottom: row_single.bottom,
        },
        "Открывать новые файлы в одном окне",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let row_check = sr(lay.row_viewer_checkerboard);
    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on && core.draft_cfg.image_viewer_checkerboard {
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

    let row_gpu = sr(lay.row_viewer_gpu_accel);
    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on && core.draft_cfg.image_viewer_gpu_accel {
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

    let row_wheel = sr(lay.row_viewer_wheel);
    let well_wheel = sr(lay.viewer_wheel_well);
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
            top: row_wheel.top,
            right: well_wheel.left - s(8),
            bottom: row_wheel.bottom,
        },
        "Колесо мыши",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for (idx, &mode) in IMAGE_VIEWER_WHEEL_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.image_viewer_wheel_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectViewerWheelMode(idx));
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
            sr(lay.btn_viewer_wheels[idx]),
            mode.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Section 2: Windows Integration
    draw_section_header(
        mem_dc,
        lay,
        fonts,
        dy,
        336,
        354,
        "Интеграция с Windows",
        None,
    );

    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT + 14),
            top: sy(367),
            right: s(560),
            bottom: sy(387),
        },
        "Ассоциации файлов Windows",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let (assoc_status_label, assoc_status_col) = match assoc_status {
        AssociationStatus::Registered => ("Зарегистрирован", COL_SUCCESS_TEXT),
        AssociationStatus::OutdatedPath => ("Путь устарел", COL_ACCENT),
        AssociationStatus::NotRegistered => ("Не зарегистрирован", COL_TEXT_MUTED),
    };
    draw_text_line(
        mem_dc,
        fonts.small,
        assoc_status_col,
        RECT {
            left: s(564),
            top: sy(367),
            right: s(CARD_INNER_RIGHT),
            bottom: sy(387),
        },
        assoc_status_label,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: sy(388),
            right: s(CARD_INNER_RIGHT),
            bottom: sy(407),
        },
        "PNG, JPG, WebP, BMP, GIF, TIFF, ICO · Регистрация в профиле пользователя (без UAC)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let assoc_btn_label = match assoc_status {
        AssociationStatus::NotRegistered => "Зарегистрировать в Windows",
        AssociationStatus::OutdatedPath => "Обновить регистрацию",
        AssociationStatus::Registered => "Удалить регистрацию",
    };
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        sr(lay.btn_viewer_assoc_toggle),
        assoc_btn_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        sr(lay.btn_viewer_default_apps),
        "Приложения по умолчанию…",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Section 3: Launch Shortcuts
    draw_section_header(mem_dc, lay, fonts, dy, 480, 498, "Ярлыки запуска", None);

    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT + 33),
            top: sy(511),
            right: s(560),
            bottom: sy(531),
        },
        "Просмотр изображений Easilith",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let sc = core.shortcuts_matrix();
    let start_st = sc.viewer_start_menu;
    let desktop_st = sc.viewer_desktop;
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
            top: sy(511),
            right: s(CARD_INNER_RIGHT),
            bottom: sy(531),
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
            top: sy(532),
            right: s(CARD_INNER_RIGHT),
            bottom: sy(551),
        },
        "Быстрый запуск просмотрщика с выбором файла из меню «Пуск» или с Рабочего стола",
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
        sr(lay.btn_viewer_shortcut_start),
        start_btn_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        sr(lay.btn_viewer_shortcut_desktop),
        desktop_btn_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}
