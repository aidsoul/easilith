use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CHORD_TIMEOUT_PRESETS, CONTENT_LEFT,
    CONTENT_RIGHT, HOTKEYS_GROUP_CHORDS, HOTKEYS_GROUP_TILING, HOTKEYS_GROUP_WINDOWS,
};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{CaptureTarget, SharedSettingsCore, UiFonts};
use super::{draw_hotkey_rows_shapes, draw_hotkey_rows_text};
use crate::ui_common::{
    draw_bind_button_shape, draw_text_line, draw_toggle_row_shapes, pt_in_rect, Canvas, COL_ACCENT,
    COL_BTN_PRESS, COL_CARD, COL_CARD_BORDER, COL_DIVIDER, COL_SEGMENT_ACTIVE, COL_SEGMENT_WELL,
    COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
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
    for (idx, &action) in HOTKEYS_GROUP_WINDOWS.iter().enumerate() {
        if pt_in_rect(lay.btn_window_hotkeys[idx], x, y) {
            return Some(ModuleHitTarget::BindHotkey(action.index()));
        }
    }
    for (idx, &action) in HOTKEYS_GROUP_TILING.iter().enumerate() {
        if pt_in_rect(lay.btn_window_tiling[idx], x, y) {
            return Some(ModuleHitTarget::BindHotkey(action.index()));
        }
    }
    if pt_in_rect(lay.row_chord_enabled, x, y) {
        return Some(ModuleHitTarget::ToggleChordsEnabled);
    }
    if pt_in_rect(lay.btn_chord_prefix, x, y) {
        return Some(ModuleHitTarget::BindChordPrefix);
    }
    for (idx, r) in lay.btn_chord_timeouts.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectChordTimeout(idx));
        }
    }
    for (idx, &action) in HOTKEYS_GROUP_CHORDS.iter().enumerate() {
        if pt_in_rect(lay.btn_window_chords[idx], x, y) {
            return Some(ModuleHitTarget::BindChordKey(action.index()));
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
    let out = |tip: &'static str, anchor: RECT| Some((tip, shift_rect_y(anchor, -view.scroll_y)));
    if pt_in_rect(lay.row_chord_enabled, x, y) {
        return out(
            "Нажмите префикс, затем вторую клавишу для выполнения оконного действия без занятия системных хоткеев.",
            lay.row_chord_enabled,
        );
    }
    if pt_in_rect(lay.btn_chord_prefix, x, y) {
        return out(
            "Требует модификатор (Ctrl, Alt, Shift, Win), F1–F24 или PrintScreen.",
            lay.btn_chord_prefix,
        );
    }
    for r in &lay.btn_window_chords {
        if pt_in_rect(*r, x, y) {
            return out(
                "Можно назначить обычную клавишу (T, C, M…). Del/Backspace снимает назначение.",
                *r,
            );
        }
    }
    None
}

pub(in crate::settings_ui) fn handle_click(
    core: &mut SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    match target {
        ModuleHitTarget::ToggleChordsEnabled => {
            core.draft_cfg.enable_hotkey_chords = !core.draft_cfg.enable_hotkey_chords;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::SelectChordTimeout(idx) => {
            if let Some(&(ms, _)) = CHORD_TIMEOUT_PRESETS.get(idx) {
                core.draft_cfg.chord_timeout_ms = ms;
                core.apply_config_immediately("Сохранение...", None);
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
    let sy = |px: i32| lay.scale(px) + dy;

    draw_hotkey_rows_shapes(
        canvas,
        view,
        core,
        lay.card_window_hotkeys,
        &lay.window_hotkey_rows,
        &lay.btn_window_hotkeys,
        &HOTKEYS_GROUP_WINDOWS,
        border_w,
    );
    draw_hotkey_rows_shapes(
        canvas,
        view,
        core,
        lay.card_window_tiling,
        &lay.window_tiling_rows,
        &lay.btn_window_tiling,
        &HOTKEYS_GROUP_TILING,
        border_w,
    );

    let mod_on = core.draft_cfg.enable_hotkeys;
    let chords_on = mod_on && core.draft_cfg.enable_hotkey_chords;

    // Card 3: Chord prefix options
    canvas.draw_rounded_box(
        sr(lay.card_window_chords_opts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_toggle_row_shapes(
        canvas,
        lay.dpi,
        sr(lay.row_chord_enabled),
        core.draft_cfg.enable_hotkey_chords && mod_on,
        view.hovered == Some(ModuleHitTarget::ToggleChordsEnabled),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(1017), COL_DIVIDER);
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_chord_prefix),
        sf(4.0),
        border_w,
        chords_on,
        core.capturing == Some(CaptureTarget::ChordPrefix),
        view.hovered == Some(ModuleHitTarget::BindChordPrefix),
        view.pressed == Some(ModuleHitTarget::BindChordPrefix),
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(1057), COL_DIVIDER);
    canvas.draw_rounded_box(
        sr(lay.chord_timeout_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &(ms, _)) in CHORD_TIMEOUT_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.chord_timeout_ms == ms;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectChordTimeout(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectChordTimeout(idx));
        let btn = sr(lay.btn_chord_timeouts[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if chords_on {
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

    // Card 4: Chord second-step bindings
    canvas.draw_rounded_box(
        sr(lay.card_window_chords_keys),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (pos, &action) in HOTKEYS_GROUP_CHORDS.iter().enumerate() {
        let row = sr(lay.window_chord_rows[pos]);
        let btn = sr(lay.btn_window_chords[pos]);
        let idx = action.index();
        let enabled = chords_on && core.draft_cfg.is_hotkey_action_enabled(action);

        if pos > 0 {
            canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row.top, COL_DIVIDER);
        }

        draw_bind_button_shape(
            canvas,
            btn,
            sf(4.0),
            border_w,
            enabled,
            core.capturing == Some(CaptureTarget::ChordKey(idx)),
            view.hovered == Some(ModuleHitTarget::BindChordKey(idx)),
            view.pressed == Some(ModuleHitTarget::BindChordKey(idx)),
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
    let sy = |px: i32| lay.scale(px) + dy;
    let sr = |r: RECT| shift_rect_y(r, dy);

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(480),
            bottom: sy(160),
        },
        "Горячие клавиши",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(480),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        if core.draft_cfg.enable_hotkeys {
            "Нажмите на комбинацию для смены"
        } else {
            "Отключаются вместе с модулем"
        },
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_hotkey_rows_text(
        mem_dc,
        view,
        fonts,
        core,
        &lay.window_hotkey_rows,
        &lay.btn_window_hotkeys,
        &HOTKEYS_GROUP_WINDOWS,
    );

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(428),
            right: s(480),
            bottom: sy(446),
        },
        "Размещение окон по сетке",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(480),
            top: sy(428),
            right: s(CONTENT_RIGHT),
            bottom: sy(446),
        },
        "Половины, четверти, трети и цикл пресетов",
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_hotkey_rows_text(
        mem_dc,
        view,
        fonts,
        core,
        &lay.window_tiling_rows,
        &lay.btn_window_tiling,
        &HOTKEYS_GROUP_TILING,
    );

    // Section 3: Chords (prefix hotkey)
    let mod_on = core.draft_cfg.enable_hotkeys;
    let chords_on = mod_on && core.draft_cfg.enable_hotkey_chords;

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(952),
            right: s(480),
            bottom: sy(970),
        },
        "Аккорды (префиксная клавиша)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(480),
            top: sy(952),
            right: s(CONTENT_RIGHT),
            bottom: sy(970),
        },
        "Префикс → вторая клавиша (Del — снять)",
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let r_en = sr(lay.row_chord_enabled);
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
            top: r_en.top,
            right: r_en.right - s(64),
            bottom: r_en.bottom,
        },
        "Включить режим аккордов",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let r_pref = sr(lay.row_chord_prefix);
    let b_pref = sr(lay.btn_chord_prefix);
    let pref_cap = core.capturing == Some(CaptureTarget::ChordPrefix);
    draw_text_line(
        mem_dc,
        fonts.body,
        if pref_cap {
            COL_ACCENT
        } else if chords_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: r_pref.top,
            right: b_pref.left - s(10),
            bottom: r_pref.bottom,
        },
        "Входной префикс",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let (pref_col, pref_lbl) = if pref_cap {
        (COL_ACCENT, "Нажмите клавиши...".to_string())
    } else {
        (
            if chords_on {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_DIM
            },
            core.draft_cfg.chord_prefix_label(),
        )
    };
    draw_text_line(
        mem_dc,
        if pref_cap { fonts.small } else { fonts.keycap },
        pref_col,
        b_pref,
        &pref_lbl,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let r_to = sr(lay.row_chord_timeout);
    draw_text_line(
        mem_dc,
        fonts.body,
        if chords_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: r_to.top,
            right: s(530),
            bottom: r_to.bottom,
        },
        "Ожидание второй клавиши",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &(ms, lbl)) in CHORD_TIMEOUT_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.chord_timeout_ms == ms;
        let col = if !chords_on {
            COL_TEXT_DIM
        } else if selected {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        };
        draw_text_line(
            mem_dc,
            fonts.small,
            col,
            sr(lay.btn_chord_timeouts[idx]),
            lbl,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    for (pos, &action) in HOTKEYS_GROUP_CHORDS.iter().enumerate() {
        let row = sr(lay.window_chord_rows[pos]);
        let btn = sr(lay.btn_window_chords[pos]);
        let idx = action.index();
        let is_capturing = core.capturing == Some(CaptureTarget::ChordKey(idx));
        let enabled = chords_on && core.draft_cfg.is_hotkey_action_enabled(action);

        draw_text_line(
            mem_dc,
            fonts.body,
            if is_capturing {
                COL_ACCENT
            } else if enabled {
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
            (COL_ACCENT, "Нажмите клавишу...".to_string())
        } else {
            (
                if enabled {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_DIM
                },
                core.draft_cfg.chord_label_for_action(action),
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
}
