use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CLIPBOARD_MAX_ITEMS_PRESETS,
    CLIPBOARD_TTL_PRESETS,
};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{SharedSettingsCore, UiFonts};
use super::draw_section_header;
use crate::ui_common::{
    draw_subtle_button_shape, draw_text_line, pt_in_rect, Canvas, COL_BTN_PRESS, COL_CARD,
    COL_CARD_BORDER, COL_DANGER_HOVER_ALPHA, COL_DANGER_TINT, COL_DIVIDER, COL_ERROR_TEXT,
    COL_SEGMENT_ACTIVE, COL_SEGMENT_WELL, COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
    COL_TEXT_SECONDARY,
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

    let mod_on = core.draft_cfg.enable_clipboard_history;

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
        let btn = sr(lay.btn_clip_max_items[idx]);
        if active {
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
        let btn = sr(lay.btn_clip_ttls[idx]);
        if active {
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
    let btn_clr = sr(lay.btn_clip_clear);
    draw_subtle_button_shape(
        canvas,
        btn_clr,
        sf(4.0),
        border_w,
        clear_hovered && has_entries,
        clear_pressed && has_entries,
    );
    if has_entries && (clear_hovered || clear_pressed) {
        canvas.draw_rounded_box_alpha(
            btn_clr,
            sf(4.0),
            COL_DANGER_TINT,
            if clear_pressed {
                COL_DANGER_HOVER_ALPHA + 0.08
            } else {
                COL_DANGER_HOVER_ALPHA
            },
        );
    }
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

    let mod_on = core.draft_cfg.enable_clipboard_history;

    draw_section_header(
        mem_dc,
        lay,
        fonts,
        dy,
        142,
        160,
        "Лимиты и хранение",
        None,
    );

    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on { COL_TEXT_PRIMARY } else { COL_TEXT_MUTED },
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
        let hovered = view.hovered == Some(ModuleHitTarget::SelectClipboardMaxItems(idx));
        draw_text_line(
            mem_dc,
            if active { fonts.keycap } else { fonts.small },
            if !mod_on {
                COL_TEXT_DIM
            } else if active || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_clip_max_items[idx]),
            &val.to_string(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on { COL_TEXT_PRIMARY } else { COL_TEXT_MUTED },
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
        let hovered = view.hovered == Some(ModuleHitTarget::SelectClipboardTtl(idx));
        draw_text_line(
            mem_dc,
            if active { fonts.keycap } else { fonts.small },
            if !mod_on {
                COL_TEXT_DIM
            } else if active || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_clip_ttls[idx]),
            label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    draw_section_header(
        mem_dc,
        lay,
        fonts,
        dy,
        266,
        284,
        "Конфиденциальность и управление",
        None,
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
    let clear_active = view.hovered == Some(ModuleHitTarget::ClearClipboardHistory)
        || view.pressed == Some(ModuleHitTarget::ClearClipboardHistory);
    draw_text_line(
        mem_dc,
        fonts.small,
        if !has_entries {
            COL_TEXT_DIM
        } else if clear_active {
            COL_ERROR_TEXT
        } else {
            COL_TEXT_SECONDARY
        },
        sr(lay.btn_clip_clear),
        "Очистить",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}
