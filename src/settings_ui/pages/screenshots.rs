use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, HOTKEYS_GROUP_SCREENSHOTS,
    SCREENSHOT_AUTO_QR_PRESETS, SCREENSHOT_COMPRESSION_PRESETS, SCREENSHOT_DELAY_PRESETS,
    SCREENSHOT_FOLDER_MODE_PRESETS, SCREENSHOT_FORMAT_PRESETS, SCREENSHOT_PREVIEW_PRESETS,
    SCREENSHOT_QUALITY_PRESETS,
};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{SharedSettingsCore, UiFonts};
use super::{draw_hotkey_rows_shapes, draw_hotkey_rows_text, draw_section_header};
use crate::ui_common::{
    draw_subtle_button_shape, draw_text_line, draw_toggle_row_shapes, pt_in_rect, Canvas,
    COL_BTN_PRESS, COL_CARD, COL_CARD_BORDER, COL_DIVIDER, COL_SEGMENT_ACTIVE, COL_SEGMENT_WELL,
    COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_PATH_ELLIPSIS, DT_SINGLELINE, DT_VCENTER,
    HDC,
};

pub(in crate::settings_ui) fn hit_test(
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    x: i32,
    y: i32,
) -> Option<ModuleHitTarget> {
    let lay = &view.layout;
    if pt_in_rect(lay.row_shots_clipboard, x, y) {
        return Some(ModuleHitTarget::ToggleScreenshotsClipboard);
    }
    for (idx, r) in lay.btn_shots_auto_qrs.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectScreenshotAutoQrMode(idx));
        }
    }
    for (idx, r) in lay.btn_shots_previews.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectScreenshotPreview(idx));
        }
    }
    for (idx, r) in lay.btn_shots_delays.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectScreenshotDelay(idx));
        }
    }
    for (idx, r) in lay.btn_shots_formats.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectScreenshotFormat(idx));
        }
    }
    if core.draft_cfg.screenshots_format.supports_quality() {
        for (idx, r) in lay.btn_shots_qualities.iter().enumerate() {
            if pt_in_rect(*r, x, y) {
                return Some(ModuleHitTarget::SelectScreenshotQuality(idx));
            }
        }
    }
    for (idx, r) in lay.btn_shots_compressions.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectScreenshotCompression(idx));
        }
    }
    for (idx, r) in lay.btn_shots_folder_modes.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectScreenshotFolderMode(idx));
        }
    }
    if pt_in_rect(lay.btn_shots_browse, x, y) {
        return Some(ModuleHitTarget::BrowseScreenshotsDir);
    }
    for (idx, &action) in HOTKEYS_GROUP_SCREENSHOTS.iter().enumerate() {
        if pt_in_rect(lay.btn_shots_hotkeys[idx], x, y) {
            return Some(ModuleHitTarget::BindHotkey(action.index()));
        }
    }
    if pt_in_rect(lay.btn_open_history, x, y) {
        return Some(ModuleHitTarget::OpenScreenshotHistory);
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
            "Одноразовый захват кадра через DXGI / WGC без фоновой GPU-сессии и влияния на G-Sync.",
            lay.row_enable,
        );
    }
    if pt_in_rect(lay.row_shots_clipboard, x, y) {
        return out(
            "Копирует изображение в форматах PNG и DIB для совместимости со всеми приложениями.",
            lay.row_shots_clipboard,
        );
    }
    if pt_in_rect(lay.row_shots_preview, x, y) {
        return out(
            "Всплывающая миниатюра в правом нижнем углу без перехвата фокуса с быстрыми кнопками копирования, редактора, Pin, OCR и истории.",
            lay.row_shots_preview,
        );
    }
    if pt_in_rect(lay.row_shots_auto_qr, x, y) {
        return out(
            "Ищет QR-код в фоне миниатюры. «Кнопка» — показать плашку в превью. «Автокопировать» — сразу положить текст/ссылку в буфер (ссылка открывается только по клику).",
            lay.row_shots_auto_qr,
        );
    }
    if pt_in_rect(lay.row_shots_delay, x, y) {
        return out(
            "Обратный отсчёт перед захватом без перехвата фокуса: позволяет открыть контекстные меню и подсказки. Отмена — Esc.",
            lay.row_shots_delay,
        );
    }
    if pt_in_rect(lay.row_shots_compression, x, y) {
        return out(
            "Уровень сжатия файла без потери качества: адаптивные фильтры и палитра для PNG, метод сжатия и Sharp YUV для WebP, оптимизированные таблицы Хаффмана для JPEG.",
            lay.row_shots_compression,
        );
    }
    if pt_in_rect(lay.btn_open_history, x, y) {
        return out(
            "Открывает отдельное окно галереи истории скриншотов (выгружает память при закрытии).",
            lay.btn_open_history,
        );
    }
    None
}

pub(in crate::settings_ui) fn handle_click(
    core: &mut SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    match target {
        ModuleHitTarget::ToggleScreenshotsClipboard => {
            core.draft_cfg.screenshots_copy_to_clipboard =
                !core.draft_cfg.screenshots_copy_to_clipboard;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::SelectScreenshotAutoQrMode(idx) => {
            if let Some(&mode) = SCREENSHOT_AUTO_QR_PRESETS.get(idx) {
                if core.draft_cfg.screenshots_auto_qr_mode != mode {
                    core.draft_cfg.screenshots_auto_qr_mode = mode;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::SelectScreenshotPreview(idx) => {
            if let Some(&sec) = SCREENSHOT_PREVIEW_PRESETS.get(idx) {
                if core.draft_cfg.screenshots_preview_duration_sec != sec {
                    core.draft_cfg.screenshots_preview_duration_sec = sec;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::SelectScreenshotDelay(idx) => {
            if let Some(&sec) = SCREENSHOT_DELAY_PRESETS.get(idx) {
                if core.draft_cfg.screenshots_delay_sec != sec {
                    core.draft_cfg.screenshots_delay_sec = sec;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::SelectScreenshotFormat(idx) => {
            if let Some(&fmt) = SCREENSHOT_FORMAT_PRESETS.get(idx) {
                if core.draft_cfg.screenshots_format != fmt {
                    core.draft_cfg.screenshots_format = fmt;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::SelectScreenshotQuality(idx) => {
            if let Some(&q) = SCREENSHOT_QUALITY_PRESETS.get(idx) {
                if core.draft_cfg.screenshots_quality != q {
                    core.draft_cfg.screenshots_quality = q;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::SelectScreenshotCompression(idx) => {
            if let Some(&comp) = SCREENSHOT_COMPRESSION_PRESETS.get(idx) {
                if core.draft_cfg.screenshots_compression != comp {
                    core.draft_cfg.screenshots_compression = comp;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::SelectScreenshotFolderMode(idx) => {
            if let Some(&mode) = SCREENSHOT_FOLDER_MODE_PRESETS.get(idx) {
                if core.draft_cfg.screenshots_folder_mode != mode {
                    core.draft_cfg.screenshots_folder_mode = mode;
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
    let shots_on = core.draft_cfg.enable_screenshots_module;

    // Options card
    canvas.draw_rounded_box(
        sr(lay.card_shots_opts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_shots_clipboard),
        core.draft_cfg.screenshots_copy_to_clipboard && shots_on,
        view.hovered == Some(ModuleHitTarget::ToggleScreenshotsClipboard),
        border_w,
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(204), COL_DIVIDER);

    // Floating preview duration segmented well
    canvas.draw_rounded_box(
        sr(lay.shots_preview_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &sec) in SCREENSHOT_PREVIEW_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_preview_duration_sec == sec;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotPreview(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectScreenshotPreview(idx));
        let btn = sr(lay.btn_shots_previews[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if shots_on {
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

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(242), COL_DIVIDER);

    let preview_active = shots_on && core.draft_cfg.screenshots_preview_duration_sec > 0;
    canvas.draw_rounded_box(
        sr(lay.shots_auto_qr_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &mode) in SCREENSHOT_AUTO_QR_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_auto_qr_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotAutoQrMode(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectScreenshotAutoQrMode(idx));
        let btn = sr(lay.btn_shots_auto_qrs[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if preview_active {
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

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(280), COL_DIVIDER);

    // Delayed capture timer segmented well
    canvas.draw_rounded_box(
        sr(lay.shots_delay_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &sec) in SCREENSHOT_DELAY_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_delay_sec == sec;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotDelay(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectScreenshotDelay(idx));
        let btn = sr(lay.btn_shots_delays[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if shots_on {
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

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(318), COL_DIVIDER);

    // Format segmented well
    canvas.draw_rounded_box(
        sr(lay.shots_format_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &fmt) in SCREENSHOT_FORMAT_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_format == fmt;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotFormat(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectScreenshotFormat(idx));
        let btn = sr(lay.btn_shots_formats[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if shots_on {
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

    // Quality segmented well (hidden for lossless PNG)
    if core.draft_cfg.screenshots_format.supports_quality() {
        canvas.draw_rounded_box(
            sr(lay.shots_quality_well),
            sf(5.0),
            COL_SEGMENT_WELL,
            Some((COL_CARD_BORDER, border_w)),
        );
        for (idx, &q) in SCREENSHOT_QUALITY_PRESETS.iter().enumerate() {
            let selected = core.draft_cfg.screenshots_quality == q;
            let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotQuality(idx));
            let pressed = view.pressed == Some(ModuleHitTarget::SelectScreenshotQuality(idx));
            let btn = sr(lay.btn_shots_qualities[idx]);
            if selected {
                canvas.draw_rounded_box(
                    btn,
                    sf(4.0),
                    if shots_on {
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
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(356), COL_DIVIDER);

    // Compression level segmented well
    canvas.draw_rounded_box(
        sr(lay.shots_compression_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &comp) in SCREENSHOT_COMPRESSION_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_compression == comp;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotCompression(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectScreenshotCompression(idx));
        let btn = sr(lay.btn_shots_compressions[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if shots_on {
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

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(394), COL_DIVIDER);

    // Folder organization segmented well
    canvas.draw_rounded_box(
        sr(lay.shots_folder_mode_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &mode) in SCREENSHOT_FOLDER_MODE_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_folder_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotFolderMode(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectScreenshotFolderMode(idx));
        let btn = sr(lay.btn_shots_folder_modes[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if shots_on {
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

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(432), COL_DIVIDER);

    // Save directory path well + Browse button
    canvas.draw_rounded_box(
        sr(lay.rect_shots_dir),
        sf(4.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_shots_browse),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::BrowseScreenshotsDir),
        view.pressed == Some(ModuleHitTarget::BrowseScreenshotsDir),
    );

    // Interactive hotkey bindings card for all 9 screenshot actions
    draw_hotkey_rows_shapes(
        canvas,
        view,
        core,
        lay.card_shots_hotkeys,
        &lay.shots_hotkey_rows,
        &lay.btn_shots_hotkeys,
        &HOTKEYS_GROUP_SCREENSHOTS,
        border_w,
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
    let shots_on = core.draft_cfg.enable_screenshots_module;

    draw_section_header(
        mem_dc,
        lay,
        fonts,
        dy,
        142,
        160,
        "Формат и сохранение",
        None,
    );

    let row_clip = sr(lay.row_shots_clipboard);
    draw_text_line(
        mem_dc,
        fonts.body,
        if shots_on && core.draft_cfg.screenshots_copy_to_clipboard {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_clip.top,
            right: row_clip.right - s(56),
            bottom: row_clip.bottom,
        },
        "Копировать скриншот в буфер обмена",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let row_prev = sr(lay.row_shots_preview);
    let well_prev = sr(lay.shots_preview_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if shots_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_prev.top,
            right: well_prev.left - s(8),
            bottom: row_prev.bottom,
        },
        "Миниатюра после снимка",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for (idx, &sec) in SCREENSHOT_PREVIEW_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_preview_duration_sec == sec;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotPreview(idx));
        let label = if sec == 0 {
            "Выкл".to_string()
        } else {
            format!("{} с", sec)
        };
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !shots_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_shots_previews[idx]),
            &label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let row_qr = sr(lay.row_shots_auto_qr);
    let well_qr = sr(lay.shots_auto_qr_well);
    let preview_active = shots_on && core.draft_cfg.screenshots_preview_duration_sec > 0;
    draw_text_line(
        mem_dc,
        fonts.body,
        if preview_active {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_qr.top,
            right: well_qr.left - s(8),
            bottom: row_qr.bottom,
        },
        "Автопоиск QR в превью",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &mode) in SCREENSHOT_AUTO_QR_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_auto_qr_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotAutoQrMode(idx));
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !preview_active {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_shots_auto_qrs[idx]),
            mode.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let row_delay = sr(lay.row_shots_delay);
    let well_delay = sr(lay.shots_delay_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if shots_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_delay.top,
            right: well_delay.left - s(8),
            bottom: row_delay.bottom,
        },
        "Задержка захвата (таймер)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for (idx, &sec) in SCREENSHOT_DELAY_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_delay_sec == sec;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotDelay(idx));
        let label = if sec == 0 {
            "Выкл".to_string()
        } else {
            format!("{} с", sec)
        };
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !shots_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_shots_delays[idx]),
            &label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let row_fmt = sr(lay.row_shots_format);
    let well_fmt = sr(lay.shots_format_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if shots_on {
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
        "Формат",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for (idx, &fmt) in SCREENSHOT_FORMAT_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_format == fmt;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotFormat(idx));
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !shots_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_shots_formats[idx]),
            fmt.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    if core.draft_cfg.screenshots_format.supports_quality() {
        for (idx, &q) in SCREENSHOT_QUALITY_PRESETS.iter().enumerate() {
            let selected = core.draft_cfg.screenshots_quality == q;
            let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotQuality(idx));
            let label = format!("{}%", q);
            draw_text_line(
                mem_dc,
                if selected { fonts.keycap } else { fonts.small },
                if !shots_on {
                    COL_TEXT_DIM
                } else if selected || hovered {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_MUTED
                },
                sr(lay.btn_shots_qualities[idx]),
                &label,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    } else {
        let well_q = sr(lay.shots_quality_well);
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_DIM,
            RECT {
                left: well_q.left + s(6),
                top: well_q.top,
                right: well_q.right,
                bottom: well_q.bottom,
            },
            "Сжатие без потерь",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let row_comp = sr(lay.row_shots_compression);
    let well_comp = sr(lay.shots_compression_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if shots_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_comp.top,
            right: well_comp.left - s(8),
            bottom: row_comp.bottom,
        },
        "Сжатие файла",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for (idx, &comp) in SCREENSHOT_COMPRESSION_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_compression == comp;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotCompression(idx));
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !shots_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_shots_compressions[idx]),
            comp.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let row_fmode = sr(lay.row_shots_folder_mode);
    let well_fmode = sr(lay.shots_folder_mode_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if shots_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_fmode.top,
            right: well_fmode.left - s(8),
            bottom: row_fmode.bottom,
        },
        "Сортировка папок",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for (idx, &mode) in SCREENSHOT_FOLDER_MODE_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_folder_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotFolderMode(idx));
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !shots_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_shots_folder_modes[idx]),
            mode.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let row_dir = sr(lay.row_shots_dir);
    let rect_dir = sr(lay.rect_shots_dir);
    draw_text_line(
        mem_dc,
        fonts.body,
        if shots_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_dir.top,
            right: rect_dir.left - s(8),
            bottom: row_dir.bottom,
        },
        "Папка",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let dir_display = core
        .draft_cfg
        .effective_screenshots_dir()
        .to_string_lossy()
        .into_owned();
    draw_text_line(
        mem_dc,
        fonts.small,
        if shots_on {
            COL_TEXT_SECONDARY
        } else {
            COL_TEXT_DIM
        },
        RECT {
            left: rect_dir.left + s(8),
            top: rect_dir.top,
            right: rect_dir.right - s(8),
            bottom: rect_dir.bottom,
        },
        &dir_display,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.hovered == Some(ModuleHitTarget::BrowseScreenshotsDir) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        sr(lay.btn_shots_browse),
        "Обзор…",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_section_header(
        mem_dc,
        lay,
        fonts,
        dy,
        482,
        500,
        "Горячие клавиши",
        Some(if shots_on {
            "Нажмите на комбинацию для смены"
        } else {
            "Отключаются вместе с модулем"
        }),
    );

    draw_hotkey_rows_text(
        mem_dc,
        view,
        fonts,
        core,
        &lay.shots_hotkey_rows,
        &lay.btn_shots_hotkeys,
        &HOTKEYS_GROUP_SCREENSHOTS,
    );
}
