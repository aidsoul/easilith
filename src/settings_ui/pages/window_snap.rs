use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT, CONTENT_RIGHT,
    HOTKEYS_GROUP_WINDOW_SNAP, SNAP_DISTANCE_PRESETS, SNAP_MODIFIER_PRESETS,
};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{SharedSettingsCore, UiFonts};
use super::{draw_hotkey_rows_shapes, draw_hotkey_rows_text};
use crate::config::SnapMouseAction;
use crate::ui_common::{
    draw_bind_button_shape, draw_text_line, draw_toggle_row_shapes, pt_in_rect, Canvas,
    COL_BTN_PRESS, COL_CARD, COL_CARD_BORDER, COL_DIVIDER, COL_SEGMENT_ACTIVE, COL_SEGMENT_WELL,
    COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT};

pub(in crate::settings_ui) fn hit_test(
    view: &InlineModuleView,
    x: i32,
    y: i32,
) -> Option<ModuleHitTarget> {
    let lay = &view.layout;
    if pt_in_rect(lay.row_snap_enabled, x, y) {
        return Some(ModuleHitTarget::ToggleSnapEnabled);
    }
    if pt_in_rect(lay.row_snap_to_screen, x, y) {
        return Some(ModuleHitTarget::ToggleSnapToScreen);
    }
    if pt_in_rect(lay.row_snap_to_windows, x, y) {
        return Some(ModuleHitTarget::ToggleSnapToWindows);
    }
    if pt_in_rect(lay.row_snap_shift_bypass, x, y) {
        return Some(ModuleHitTarget::ToggleSnapShiftBypass);
    }
    for (idx, r) in lay.btn_snap_distances.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectSnapDistance(idx));
        }
    }
    for (idx, r) in lay.btn_snap_modifiers.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectSnapModifier(idx));
        }
    }
    for (idx, r) in lay.btn_snap_mouse.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::CycleSnapMouseAction(idx));
        }
    }
    for (idx, &action) in HOTKEYS_GROUP_WINDOW_SNAP.iter().enumerate() {
        if pt_in_rect(lay.btn_snap_hotkeys[idx], x, y) {
            return Some(ModuleHitTarget::BindHotkey(action.index()));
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
    if pt_in_rect(lay.row_snap_enabled, x, y) {
        return out(
            "Работает событийно без фонового опроса. При выключении хуки полностью освобождаются.",
            lay.row_snap_enabled,
        );
    }
    if pt_in_rect(lay.row_snap_to_screen, x, y) {
        return out(
            "Учитывает рабочую область монитора (rcWork) и реальные видимые границы без теней DWM.",
            lay.row_snap_to_screen,
        );
    }
    if pt_in_rect(lay.row_snap_to_windows, x, y) {
        return out(
            "Снимок видимых окон собирается однократно в начале перетаскивания и сразу удаляется после.",
            lay.row_snap_to_windows,
        );
    }
    if pt_in_rect(lay.row_snap_shift_bypass, x, y) {
        return out(
            "Удерживайте Shift во время перетаскивания для точного позиционирования без прилипания.",
            lay.row_snap_shift_bypass,
        );
    }
    if pt_in_rect(lay.row_snap_modifier, x, y) {
        return out(
            "Зажмите выбранный модификатор и нажмите кнопку мыши над любым окном (Esc отменяет перетаскивание).",
            lay.row_snap_modifier,
        );
    }
    for (idx, r) in lay.btn_snap_mouse.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return out(
                "Клик — следующее действие, Shift+клик — предыдущее.",
                lay.btn_snap_mouse[idx],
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
        ModuleHitTarget::ToggleSnapEnabled => {
            core.draft_cfg.window_snap_enabled = !core.draft_cfg.window_snap_enabled;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::ToggleSnapToScreen => {
            core.draft_cfg.window_snap_to_screen = !core.draft_cfg.window_snap_to_screen;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::ToggleSnapToWindows => {
            core.draft_cfg.window_snap_to_windows = !core.draft_cfg.window_snap_to_windows;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::ToggleSnapShiftBypass => {
            core.draft_cfg.window_snap_shift_bypass = !core.draft_cfg.window_snap_shift_bypass;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::SelectSnapDistance(idx) => {
            if let Some(&px) = SNAP_DISTANCE_PRESETS.get(idx) {
                if core.draft_cfg.window_snap_distance_px != px {
                    core.draft_cfg.window_snap_distance_px = px;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::SelectSnapModifier(idx) => {
            if let Some(&modifier) = SNAP_MODIFIER_PRESETS.get(idx) {
                if core.draft_cfg.window_snap_modifier != modifier {
                    core.draft_cfg.window_snap_modifier = modifier;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::CycleSnapMouseAction(slot) => {
            let reverse = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
            let field = match slot {
                0 => &mut core.draft_cfg.window_snap_lmb_action,
                1 => &mut core.draft_cfg.window_snap_rmb_action,
                2 => &mut core.draft_cfg.window_snap_mmb_action,
                3 => &mut core.draft_cfg.window_snap_x1_action,
                _ => &mut core.draft_cfg.window_snap_x2_action,
            };
            let all = SnapMouseAction::ALL;
            let cur_idx = all.iter().position(|&a| a == *field).unwrap_or(0);
            let next_idx = if reverse {
                (cur_idx + all.len() - 1) % all.len()
            } else {
                (cur_idx + 1) % all.len()
            };
            *field = all[next_idx];
            core.apply_config_immediately("Сохранение...", None);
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
    let mod_on = core.draft_cfg.enable_window_snap_module;
    let snap_on = mod_on && core.draft_cfg.window_snap_enabled;

    // Card 1: AutoSnap settings
    canvas.draw_rounded_box(
        sr(lay.card_snap_autosnap),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_snap_enabled),
        core.draft_cfg.window_snap_enabled && mod_on,
        view.hovered == Some(ModuleHitTarget::ToggleSnapEnabled),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(203), COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_snap_to_screen),
        core.draft_cfg.window_snap_to_screen && snap_on,
        view.hovered == Some(ModuleHitTarget::ToggleSnapToScreen),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(240), COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_snap_to_windows),
        core.draft_cfg.window_snap_to_windows && snap_on,
        view.hovered == Some(ModuleHitTarget::ToggleSnapToWindows),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(277), COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_snap_shift_bypass),
        core.draft_cfg.window_snap_shift_bypass && snap_on,
        view.hovered == Some(ModuleHitTarget::ToggleSnapShiftBypass),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(314), COL_DIVIDER);

    // Snap distance segmented well
    canvas.draw_rounded_box(
        sr(lay.snap_distance_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &px) in SNAP_DISTANCE_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.window_snap_distance_px == px;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectSnapDistance(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectSnapDistance(idx));
        let btn = sr(lay.btn_snap_distances[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if snap_on {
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

    // Card 2: AltSnap-style modifier + mouse actions
    canvas.draw_rounded_box(
        sr(lay.card_snap_mouse),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    canvas.draw_rounded_box(
        sr(lay.snap_modifier_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &modifier) in SNAP_MODIFIER_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.window_snap_modifier == modifier;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectSnapModifier(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectSnapModifier(idx));
        let btn = sr(lay.btn_snap_modifiers[idx]);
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
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(429), COL_DIVIDER);

    for idx in 0..5 {
        let row = sr(lay.snap_mouse_rows[idx]);
        let btn = sr(lay.btn_snap_mouse[idx]);
        if idx > 0 {
            canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row.top, COL_DIVIDER);
        }
        draw_bind_button_shape(
            canvas,
            btn,
            sf(4.0),
            border_w,
            mod_on,
            false,
            view.hovered == Some(ModuleHitTarget::CycleSnapMouseAction(idx)),
            view.pressed == Some(ModuleHitTarget::CycleSnapMouseAction(idx)),
        );
    }

    // Card 3: Action hotkeys
    draw_hotkey_rows_shapes(
        canvas,
        view,
        core,
        lay.card_snap_hotkeys,
        &lay.snap_hotkey_rows,
        &lay.btn_snap_hotkeys,
        &HOTKEYS_GROUP_WINDOW_SNAP,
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
    let sy = |px: i32| lay.scale(px) + dy;
    let mod_on = core.draft_cfg.enable_window_snap_module;
    let snap_on = mod_on && core.draft_cfg.window_snap_enabled;

    // Section 1: AutoSnap
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        "Умное прилипание (AutoSnap)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let toggle_rows = [
        (
            lay.row_snap_enabled,
            "Магнитное прилипание при перетаскивании",
            mod_on,
        ),
        (
            lay.row_snap_to_screen,
            "К краям монитора и панели задач",
            snap_on,
        ),
        (
            lay.row_snap_to_windows,
            "К границам других видимых окон",
            snap_on,
        ),
        (
            lay.row_snap_shift_bypass,
            "Временно отключать при зажатом Shift",
            snap_on,
        ),
    ];
    for (row_rect, label, active) in toggle_rows {
        let r = sr(row_rect);
        draw_text_line(
            mem_dc,
            fonts.body,
            if active {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            RECT {
                left: s(CARD_INNER_LEFT),
                top: r.top,
                right: r.right - s(64),
                bottom: r.bottom,
            },
            label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    let r_dist = sr(lay.row_snap_distance);
    draw_text_line(
        mem_dc,
        fonts.body,
        if snap_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: r_dist.top,
            right: s(506),
            bottom: r_dist.bottom,
        },
        "Дистанция прилипания",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &px) in SNAP_DISTANCE_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.window_snap_distance_px == px;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectSnapDistance(idx));
        let label = format!("{} px", px);
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !snap_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_snap_distances[idx]),
            &label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Section 2: Mouse controls with modifier
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(366),
            right: s(520),
            bottom: sy(384),
        },
        "Управление мышью с модификатором",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(520),
            top: sy(366),
            right: s(CONTENT_RIGHT),
            bottom: sy(384),
        },
        "Клик меняет действие",
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let r_mod = sr(lay.row_snap_modifier);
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
            top: r_mod.top,
            right: s(470),
            bottom: r_mod.bottom,
        },
        "Клавиша-модификатор",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &modifier) in SNAP_MODIFIER_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.window_snap_modifier == modifier;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectSnapModifier(idx));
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
            sr(lay.btn_snap_modifiers[idx]),
            modifier.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let mouse_bindings: [(&str, SnapMouseAction); 5] = [
        ("Левая кнопка (ЛКМ)", core.draft_cfg.window_snap_lmb_action),
        ("Правая кнопка (ПКМ)", core.draft_cfg.window_snap_rmb_action),
        ("Средняя кнопка (СКМ)", core.draft_cfg.window_snap_mmb_action),
        ("Боковая кнопка (X1)", core.draft_cfg.window_snap_x1_action),
        ("Боковая кнопка (X2)", core.draft_cfg.window_snap_x2_action),
    ];
    for (idx, (label, action)) in mouse_bindings.iter().enumerate() {
        let row = sr(lay.snap_mouse_rows[idx]);
        let btn = sr(lay.btn_snap_mouse[idx]);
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
                top: row.top,
                right: btn.left - s(10),
                bottom: row.bottom,
            },
            label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        let btn_col = if !mod_on {
            COL_TEXT_DIM
        } else if *action == SnapMouseAction::None {
            COL_TEXT_MUTED
        } else {
            COL_TEXT_PRIMARY
        };
        draw_text_line(
            mem_dc,
            fonts.keycap,
            btn_col,
            btn,
            action.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    // Section 3: Hotkeys
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(618),
            right: s(480),
            bottom: sy(636),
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
            top: sy(618),
            right: s(CONTENT_RIGHT),
            bottom: sy(636),
        },
        if mod_on {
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
        &lay.snap_hotkey_rows,
        &lay.btn_snap_hotkeys,
        &HOTKEYS_GROUP_WINDOW_SNAP,
    );
}
