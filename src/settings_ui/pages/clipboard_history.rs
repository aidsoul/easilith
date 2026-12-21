use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CLIPBOARD_MAX_ITEMS_PRESETS,
    CLIPBOARD_TTL_PRESETS, CONTENT_LEFT, CONTENT_RIGHT,
};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{SharedSettingsCore, UiFonts};
use crate::ui_common::{
    draw_bind_button_shape, draw_text_line, pt_in_rect, Canvas, COL_BTN_BG, COL_BTN_BORDER,
    COL_BTN_BORDER_HOVER, COL_BTN_PRESS, COL_CARD, COL_CARD_BORDER, COL_DIVIDER, COL_ERROR_TEXT,
    COL_SEGMENT_ACTIVE, COL_SEGMENT_WELL, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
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
    for (idx, &btn) in lay.btn_clip_max_items.iter().enumerate() {
        if pt_in_rect(btn, x, y) {
            return Some(ModuleHitTarget::SelectClipboardMaxItems(idx));
        }
    }
    for (idx, &btn) in lay.btn_clip_ttls.iter().enumerate() {
        if pt_in_rect(btn, x, y) {
            return Some(ModuleHitTarget::SelectClipboardTtl(idx));
        }
    }
    if pt_in_rect(lay.btn_clip_clear, x, y) {
        return Some(ModuleHitTarget::ClearClipboardHistory);
    }
    None
}

pub(in crate::settings_ui) fn tooltip_at(
    view: &InlineModuleView,
    x: i32,
    y: i32,
) -> Option<(&'static str, RECT)> {
    let lay = &view.layout;
    if pt_in_rect(lay.row_clip_max_items, x, y) {
        return Some((
            "Максимальное число текстовых записей в ОЗУ. Старые записи автоматически вытесняются и затираются нулями.",
            shift_rect_y(lay.row_clip_max_items, -view.scroll_y),
        ));
    }
    if pt_in_rect(lay.row_clip_ttl, x, y) {
        return Some((
            "Время жизни записи в оперативной памяти. По истечении срока запись удаляется автоматически.",
            shift_rect_y(lay.row_clip_ttl, -view.scroll_y),
        ));
    }
    None
}

pub(in crate::settings_ui) fn handle_click(
    core: &mut SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    match target {
        ModuleHitTarget::SelectClipboardMaxItems(idx) => {
            if let Some(&val) = CLIPBOARD_MAX_ITEMS_PRESETS.get(idx) {
                if core.draft_cfg.clipboard_history_max_items != val {
                    core.draft_cfg.clipboard_history_max_items = val;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::SelectClipboardTtl(idx) => {
            if let Some(&(mins, _)) = CLIPBOARD_TTL_PRESETS.get(idx) {
                if core.draft_cfg.clipboard_history_ttl_minutes != mins {
                    core.draft_cfg.clipboard_history_ttl_minutes = mins;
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
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);

    canvas.draw_rounded_box(
        sr(lay.card_clip_opts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    canvas.draw_hline(
        s(CARD_INNER_LEFT),
        s(CARD_INNER_RIGHT),
        sr(lay.row_clip_ttl).top,
        COL_DIVIDER,
    );

    canvas.draw_rounded_box(
        sr(lay.clip_max_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &val) in CLIPBOARD_MAX_ITEMS_PRESETS.iter().enumerate() {
        let active = core.draft_cfg.clipboard_history_max_items == val;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectClipboardMaxItems(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectClipboardMaxItems(idx));
        let fill = if active {
            COL_SEGMENT_ACTIVE
        } else if pressed {
            COL_BTN_PRESS
        } else if hovered {
            COL_BTN_BG
        } else {
            continue;
        };
        let border = if active {
            Some((
                if hovered {
                    COL_BTN_BORDER_HOVER
                } else {
                    COL_BTN_BORDER
                },
                border_w,
            ))
        } else {
            None
        };
        canvas.draw_rounded_box(sr(lay.btn_clip_max_items[idx]), sf(4.0), fill, border);
    }

    canvas.draw_rounded_box(
        sr(lay.clip_ttl_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &(mins, _)) in CLIPBOARD_TTL_PRESETS.iter().enumerate() {
        let active = core.draft_cfg.clipboard_history_ttl_minutes == mins;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectClipboardTtl(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectClipboardTtl(idx));
        let fill = if active {
            COL_SEGMENT_ACTIVE
        } else if pressed {
            COL_BTN_PRESS
        } else if hovered {
            COL_BTN_BG
        } else {
            continue;
        };
        let border = if active {
            Some((
                if hovered {
                    COL_BTN_BORDER_HOVER
                } else {
                    COL_BTN_BORDER
                },
                border_w,
            ))
        } else {
            None
        };
        canvas.draw_rounded_box(sr(lay.btn_clip_ttls[idx]), sf(4.0), fill, border);
    }

    // Security & ephemeral RAM info card
    canvas.draw_rounded_box(
        sr(lay.card_clip_security),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    let clear_hovered = view.hovered == Some(ModuleHitTarget::ClearClipboardHistory);
    let clear_pressed = view.pressed == Some(ModuleHitTarget::ClearClipboardHistory);
    let has_entries = core.runtime_synced && core.runtime_modules.clipboard_history_count > 0;
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_clip_clear),
        sf(4.0),
        border_w,
        has_entries,
        false,
        clear_hovered,
        clear_pressed,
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
    let sr = |r: RECT| shift_rect_y(r, dy);
    let sy = |y: i32| s(y) + dy;

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(136),
            right: s(CONTENT_RIGHT),
            bottom: sy(156),
        },
        "Лимиты и хранение",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: sr(lay.row_clip_max_items).top,
            right: sr(lay.clip_max_well).left - s(10),
            bottom: sr(lay.row_clip_max_items).bottom,
        },
        "Максимум записей в ОЗУ",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &val) in CLIPBOARD_MAX_ITEMS_PRESETS.iter().enumerate() {
        let active = core.draft_cfg.clipboard_history_max_items == val;
        draw_text_line(
            mem_dc,
            fonts.small,
            if active {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            },
            sr(lay.btn_clip_max_items[idx]),
            &val.to_string(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: sr(lay.row_clip_ttl).top,
            right: sr(lay.clip_ttl_well).left - s(10),
            bottom: sr(lay.row_clip_ttl).bottom,
        },
        "Время жизни (TTL)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &(mins, label)) in CLIPBOARD_TTL_PRESETS.iter().enumerate() {
        let active = core.draft_cfg.clipboard_history_ttl_minutes == mins;
        draw_text_line(
            mem_dc,
            fonts.small,
            if active {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            },
            sr(lay.btn_clip_ttls[idx]),
            label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(264),
            right: s(CONTENT_RIGHT),
            bottom: sy(284),
        },
        "Конфиденциальность и управление",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let count_line = if !core.draft_cfg.enable_clipboard_history {
        "Модуль выключен — буфер обмена не отслеживается (0 байт ОЗУ).".to_string()
    } else if core.runtime_synced {
        format!(
            "Записей в ОЗУ сейчас: {} · Доступ в Win+F по префиксу cb:",
            core.runtime_modules.clipboard_history_count
        )
    } else {
        "Хранится только в оперативной памяти (на диск и в SQLite не пишется).".to_string()
    };

    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: sy(298),
            right: sr(lay.btn_clip_clear).left - s(10),
            bottom: sy(320),
        },
        &count_line,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: sy(322),
            right: s(CARD_INNER_RIGHT),
            bottom: sy(342),
        },
        "Пароли исключаются (ExcludeClipboardContentFromMonitorProcessing, CanIncludeInClipboardHistory=0).",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: sy(342),
            right: s(CARD_INNER_RIGHT),
            bottom: sy(362),
        },
        "При отключении модуля или истечении TTL строки затираются нулями и освобождаются.",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let has_entries = core.runtime_synced && core.runtime_modules.clipboard_history_count > 0;
    draw_text_line(
        mem_dc,
        fonts.small,
        if has_entries {
            COL_ERROR_TEXT
        } else {
            COL_TEXT_MUTED
        },
        sr(lay.btn_clip_clear),
        "Очистить",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}
