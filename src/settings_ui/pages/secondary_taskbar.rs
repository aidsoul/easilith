use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT, CONTENT_RIGHT,
    SECONDARY_TASKBAR_ALPHA_PRESETS, SECONDARY_TASKBAR_DELAY_PRESETS,
};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{
    build_taskbar_monitor_options, format_taskbar_delay_ms, invalidate_all_windows,
    step_taskbar_alpha, step_taskbar_delay, taskbar_alpha_to_percent, SharedSettingsCore, UiFonts,
};
use crate::ui_common::{
    draw_bind_button_shape, draw_chevron_down, draw_subtle_button_shape, draw_text_line,
    pt_in_rect, Canvas, COL_ACCENT, COL_BTN_PRESS, COL_CARD, COL_CARD_BORDER, COL_DIVIDER,
    COL_MENU_BG, COL_MENU_BORDER, COL_ROW_HOVER, COL_SEGMENT_ACTIVE, COL_SEGMENT_WELL,
    COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use std::cell::RefCell;
use std::rc::Rc;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HDC,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT};

pub(in crate::settings_ui) fn hit_test_dropdown(
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    x: i32,
    y: i32,
) -> Option<ModuleHitTarget> {
    let lay = &view.layout;
    let count = core.taskbar_monitor_options.len();
    for idx in 0..count {
        if pt_in_rect(
            lay.taskbar_monitor_popup_item_rect(count, idx, view.scroll_y),
            x,
            y,
        ) {
            return Some(ModuleHitTarget::TaskbarMonitorOption(idx));
        }
    }
    if pt_in_rect(
        shift_rect_y(lay.btn_taskbar_monitor_dropdown, -view.scroll_y),
        x,
        y,
    ) {
        return Some(ModuleHitTarget::TaskbarMonitorDropdownToggle);
    }
    None
}

pub(in crate::settings_ui) fn hit_test(
    view: &InlineModuleView,
    x: i32,
    y: i32,
) -> Option<ModuleHitTarget> {
    let lay = &view.layout;
    if pt_in_rect(lay.btn_taskbar_monitor_dropdown, x, y) {
        return Some(ModuleHitTarget::TaskbarMonitorDropdownToggle);
    }
    if pt_in_rect(lay.btn_taskbar_alpha_minus, x, y) {
        return Some(ModuleHitTarget::SecondaryTaskbarAlphaMinus);
    }
    if pt_in_rect(lay.btn_taskbar_alpha_plus, x, y) {
        return Some(ModuleHitTarget::SecondaryTaskbarAlphaPlus);
    }
    for (idx, r) in lay.btn_taskbar_alphas.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SecondaryTaskbarAlphaPreset(idx));
        }
    }
    if pt_in_rect(lay.btn_taskbar_delay_minus, x, y) {
        return Some(ModuleHitTarget::SecondaryTaskbarDelayMinus);
    }
    if pt_in_rect(lay.btn_taskbar_delay_plus, x, y) {
        return Some(ModuleHitTarget::SecondaryTaskbarDelayPlus);
    }
    for (idx, r) in lay.btn_taskbar_delays.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SecondaryTaskbarDelayPreset(idx));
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
    if pt_in_rect(lay.row_taskbar_monitor, x, y) {
        return out(
            "Только доп. экраны, все экраны сразу (включая основной) или конкретный монитор.",
            lay.row_taskbar_monitor,
        );
    }
    if pt_in_rect(lay.row_taskbar_alpha, x, y) || pt_in_rect(lay.taskbar_alpha_well, x, y) {
        return out(
            "Клик −/+: ±5%. Shift+клик или колесо мыши: ±1% (0% = α 1/255, клики работают).",
            lay.row_taskbar_alpha,
        );
    }
    if pt_in_rect(lay.row_taskbar_delay, x, y) || pt_in_rect(lay.taskbar_delay_well, x, y) {
        return out(
            "Пауза перед скрытием после ухода курсора. Клик: ±50 мс · Shift или колесо: ±10 мс.",
            lay.row_taskbar_delay,
        );
    }
    None
}

pub(in crate::settings_ui) unsafe fn handle_wheel(
    view: &InlineModuleView,
    core: &Rc<RefCell<SharedSettingsCore>>,
    delta: i16,
    ux: i32,
    uy: i32,
) -> bool {
    if view.taskbar_monitor_dropdown_open || delta == 0 {
        return false;
    }
    let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
    let dir = if delta > 0 { 1 } else { -1 };
    let lay = &view.layout;
    let over_alpha = pt_in_rect(lay.row_taskbar_alpha, ux, uy)
        || pt_in_rect(lay.taskbar_alpha_well, ux, uy)
        || pt_in_rect(lay.rect_taskbar_alpha_val, ux, uy);
    let over_delay = pt_in_rect(lay.row_taskbar_delay, ux, uy)
        || pt_in_rect(lay.taskbar_delay_well, ux, uy)
        || pt_in_rect(lay.rect_taskbar_delay_val, ux, uy);
    if !over_alpha && !over_delay {
        return false;
    }

    let mut changed = false;
    if over_alpha {
        let mut c = core.borrow_mut();
        let next = step_taskbar_alpha(c.draft_cfg.secondary_taskbar_idle_alpha, dir, shift);
        if next != c.draft_cfg.secondary_taskbar_idle_alpha {
            c.draft_cfg.secondary_taskbar_idle_alpha = next;
            c.apply_config_immediately("Применение...", None);
            changed = true;
        }
    } else if over_delay {
        let mut c = core.borrow_mut();
        let next = step_taskbar_delay(
            c.draft_cfg.secondary_taskbar_leave_delay_ms,
            dir,
            shift,
        );
        if next != c.draft_cfg.secondary_taskbar_leave_delay_ms {
            c.draft_cfg.secondary_taskbar_leave_delay_ms = next;
            c.apply_config_immediately("Применение...", None);
            changed = true;
        }
    }
    if changed {
        invalidate_all_windows(core);
    }
    true
}

pub(in crate::settings_ui) fn handle_click(
    view: &mut InlineModuleView,
    core: &mut SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    match target {
        ModuleHitTarget::TaskbarMonitorDropdownToggle => {
            if !view.taskbar_monitor_dropdown_open {
                core.taskbar_monitor_options = build_taskbar_monitor_options(&core.draft_cfg);
                view.taskbar_monitor_dropdown_open = true;
            } else {
                view.taskbar_monitor_dropdown_open = false;
            }
            view.hovered = None;
            true
        }
        ModuleHitTarget::TaskbarMonitorOption(idx) => {
            let mut changed = false;
            if let Some(opt) = core.taskbar_monitor_options.get(idx).cloned() {
                if core.draft_cfg.secondary_taskbar_monitor_mode != opt.mode
                    || core.draft_cfg.secondary_taskbar_monitor_id != opt.monitor_id
                {
                    core.draft_cfg.secondary_taskbar_monitor_mode = opt.mode;
                    core.draft_cfg.secondary_taskbar_monitor_id = opt.monitor_id;
                    changed = true;
                }
            }
            view.taskbar_monitor_dropdown_open = false;
            view.hovered = None;
            if changed {
                core.apply_config_immediately("Применение...", None);
            }
            true
        }
        ModuleHitTarget::SecondaryTaskbarAlphaMinus
        | ModuleHitTarget::SecondaryTaskbarAlphaPlus => {
            let fine = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
            let dir = if target == ModuleHitTarget::SecondaryTaskbarAlphaPlus {
                1
            } else {
                -1
            };
            let next = step_taskbar_alpha(core.draft_cfg.secondary_taskbar_idle_alpha, dir, fine);
            if core.draft_cfg.secondary_taskbar_idle_alpha != next {
                core.draft_cfg.secondary_taskbar_idle_alpha = next;
                core.apply_config_immediately("Применение...", None);
            }
            true
        }
        ModuleHitTarget::SecondaryTaskbarAlphaPreset(idx) => {
            if let Some(&(alpha, _, _)) = SECONDARY_TASKBAR_ALPHA_PRESETS.get(idx) {
                if core.draft_cfg.secondary_taskbar_idle_alpha != alpha {
                    core.draft_cfg.secondary_taskbar_idle_alpha = alpha;
                    core.apply_config_immediately("Применение...", None);
                }
            }
            true
        }
        ModuleHitTarget::SecondaryTaskbarDelayMinus
        | ModuleHitTarget::SecondaryTaskbarDelayPlus => {
            let fine = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
            let dir = if target == ModuleHitTarget::SecondaryTaskbarDelayPlus {
                1
            } else {
                -1
            };
            let next =
                step_taskbar_delay(core.draft_cfg.secondary_taskbar_leave_delay_ms, dir, fine);
            if core.draft_cfg.secondary_taskbar_leave_delay_ms != next {
                core.draft_cfg.secondary_taskbar_leave_delay_ms = next;
                core.apply_config_immediately("Применение...", None);
            }
            true
        }
        ModuleHitTarget::SecondaryTaskbarDelayPreset(idx) => {
            if let Some(&(delay_ms, _)) = SECONDARY_TASKBAR_DELAY_PRESETS.get(idx) {
                if core.draft_cfg.secondary_taskbar_leave_delay_ms != delay_ms {
                    core.draft_cfg.secondary_taskbar_leave_delay_ms = delay_ms;
                    core.apply_config_immediately("Применение...", None);
                }
            }
            true
        }
        _ => false,
    }
}

pub(in crate::settings_ui) fn draw_dropdown_shapes(
    overlay_canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    selected_idx: usize,
    border_w: f32,
) -> (RECT, Vec<RECT>) {
    let lay = &view.layout;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);

    let (popup_rect, item_rects) =
        lay.taskbar_monitor_popup_geometry(core.taskbar_monitor_options.len(), view.scroll_y);
    overlay_canvas.draw_rounded_box(
        popup_rect,
        sf(6.0),
        COL_MENU_BG,
        Some((COL_MENU_BORDER, border_w)),
    );
    for (idx, r) in item_rects.iter().enumerate() {
        let is_sel = idx == selected_idx;
        let is_hov = view.hovered == Some(ModuleHitTarget::TaskbarMonitorOption(idx));
        let is_prs = view.pressed == Some(ModuleHitTarget::TaskbarMonitorOption(idx));
        if is_prs {
            overlay_canvas.draw_rounded_box(*r, sf(4.0), COL_BTN_PRESS, None);
        } else if is_hov || is_sel {
            overlay_canvas.draw_rounded_box(*r, sf(4.0), COL_ROW_HOVER, None);
        }
        if is_sel {
            let bar = RECT {
                left: r.left + s(3),
                top: r.top + s(6),
                right: r.left + s(6),
                bottom: r.bottom - s(6),
            };
            overlay_canvas.draw_rounded_box(bar, sf(1.5), COL_ACCENT, None);
        }
    }
    (popup_rect, item_rects)
}

pub(in crate::settings_ui) unsafe fn draw_dropdown_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
    item_rects: &[RECT],
    selected_idx: usize,
) {
    let s = |px: i32| view.layout.scale(px);
    for (idx, r) in item_rects.iter().enumerate() {
        if let Some(opt) = core.taskbar_monitor_options.get(idx) {
            let is_sel = idx == selected_idx;
            draw_text_line(
                mem_dc,
                if is_sel { fonts.keycap } else { fonts.small },
                COL_TEXT_PRIMARY,
                RECT {
                    left: r.left + s(12),
                    top: r.top,
                    right: r.right - s(8),
                    bottom: r.bottom,
                },
                &opt.label,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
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
    let sr = |r: RECT| shift_rect_y(r, dy);
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sf = |px: f32| lay.scale_f32(px);
    let mod_on = core.draft_cfg.enable_secondary_taskbar_fade;

    canvas.draw_rounded_box(
        sr(lay.card_taskbar),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    // 1. Monitor selector dropdown
    let btn_mon = sr(lay.btn_taskbar_monitor_dropdown);
    draw_bind_button_shape(
        canvas,
        btn_mon,
        sf(4.0),
        border_w,
        mod_on,
        view.taskbar_monitor_dropdown_open,
        view.hovered == Some(ModuleHitTarget::TaskbarMonitorDropdownToggle),
        view.pressed == Some(ModuleHitTarget::TaskbarMonitorDropdownToggle),
    );
    draw_chevron_down(
        canvas,
        (btn_mon.right - s(14)) as f32,
        (btn_mon.top + btn_mon.bottom) as f32 * 0.5,
        sf(1.0),
        if view.taskbar_monitor_dropdown_open {
            COL_ACCENT
        } else if mod_on {
            COL_TEXT_MUTED
        } else {
            COL_TEXT_DIM
        },
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(211), COL_DIVIDER);

    // 2. Idle opacity stepper (- [val] +) + 5 quick presets
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_taskbar_alpha_minus),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::SecondaryTaskbarAlphaMinus),
        view.pressed == Some(ModuleHitTarget::SecondaryTaskbarAlphaMinus),
    );
    canvas.draw_rounded_box(
        sr(lay.rect_taskbar_alpha_val),
        sf(4.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_taskbar_alpha_plus),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::SecondaryTaskbarAlphaPlus),
        view.pressed == Some(ModuleHitTarget::SecondaryTaskbarAlphaPlus),
    );

    canvas.draw_rounded_box(
        sr(lay.taskbar_alpha_well),
        sf(6.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &(alpha, _, _)) in SECONDARY_TASKBAR_ALPHA_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.secondary_taskbar_idle_alpha == alpha;
        let hovered = view.hovered == Some(ModuleHitTarget::SecondaryTaskbarAlphaPreset(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SecondaryTaskbarAlphaPreset(idx));
        let btn = sr(lay.btn_taskbar_alphas[idx]);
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

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(286), COL_DIVIDER);

    // 3. Leave delay stepper (- [val] +) + 4 quick presets
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_taskbar_delay_minus),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::SecondaryTaskbarDelayMinus),
        view.pressed == Some(ModuleHitTarget::SecondaryTaskbarDelayMinus),
    );
    canvas.draw_rounded_box(
        sr(lay.rect_taskbar_delay_val),
        sf(4.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_taskbar_delay_plus),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::SecondaryTaskbarDelayPlus),
        view.pressed == Some(ModuleHitTarget::SecondaryTaskbarDelayPlus),
    );

    canvas.draw_rounded_box(
        sr(lay.taskbar_delay_well),
        sf(6.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &(delay_ms, _)) in SECONDARY_TASKBAR_DELAY_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.secondary_taskbar_leave_delay_ms == delay_ms;
        let hovered = view.hovered == Some(ModuleHitTarget::SecondaryTaskbarDelayPreset(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SecondaryTaskbarDelayPreset(idx));
        let btn = sr(lay.btn_taskbar_delays[idx]);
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

    canvas.draw_rounded_box(
        sr(lay.card_taskbar_info),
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
    let sr = |r: RECT| shift_rect_y(r, dy);
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let mod_on = core.draft_cfg.enable_secondary_taskbar_fade;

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
        "Параметры панелей задач",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // 1. Monitor selector row
    let row_mon = sr(lay.row_taskbar_monitor);
    let btn_mon = sr(lay.btn_taskbar_monitor_dropdown);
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
            top: row_mon.top,
            right: btn_mon.left - s(10),
            bottom: row_mon.bottom,
        },
        "Целевые мониторы",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.taskbar_monitor_dropdown_open {
            COL_ACCENT
        } else if mod_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        RECT {
            left: btn_mon.left + s(10),
            top: btn_mon.top,
            right: btn_mon.right - s(24),
            bottom: btn_mon.bottom,
        },
        core.selected_taskbar_monitor_label(),
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // 2. Idle opacity stepper + presets
    let row_alpha = sr(lay.row_taskbar_alpha);
    let btn_alpha_minus = sr(lay.btn_taskbar_alpha_minus);
    let rect_alpha_val = sr(lay.rect_taskbar_alpha_val);
    let btn_alpha_plus = sr(lay.btn_taskbar_alpha_plus);
    let well_alpha = sr(lay.taskbar_alpha_well);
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
            top: row_alpha.top,
            right: btn_alpha_minus.left - s(8),
            bottom: row_alpha.bottom,
        },
        "Непрозрачность без наведения",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body_semi,
        if !mod_on {
            COL_TEXT_DIM
        } else if view.hovered == Some(ModuleHitTarget::SecondaryTaskbarAlphaMinus) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_alpha_minus,
        "−",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let alpha = core.draft_cfg.secondary_taskbar_idle_alpha;
    let pct = taskbar_alpha_to_percent(alpha);
    let alpha_val_label = format!("{}% (α {})", pct, alpha);
    draw_text_line(
        mem_dc,
        fonts.keycap,
        if mod_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        rect_alpha_val,
        &alpha_val_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body_semi,
        if !mod_on {
            COL_TEXT_DIM
        } else if view.hovered == Some(ModuleHitTarget::SecondaryTaskbarAlphaPlus) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_alpha_plus,
        "+",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: well_alpha.top,
            right: well_alpha.left - s(8),
            bottom: well_alpha.bottom,
        },
        "Быстрые пресеты",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &(preset_alpha, short_label, _)) in SECONDARY_TASKBAR_ALPHA_PRESETS.iter().enumerate()
    {
        let selected = alpha == preset_alpha;
        let hovered = view.hovered == Some(ModuleHitTarget::SecondaryTaskbarAlphaPreset(idx));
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
            sr(lay.btn_taskbar_alphas[idx]),
            short_label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // 3. Leave delay stepper + presets
    let row_delay = sr(lay.row_taskbar_delay);
    let btn_delay_minus = sr(lay.btn_taskbar_delay_minus);
    let rect_delay_val = sr(lay.rect_taskbar_delay_val);
    let btn_delay_plus = sr(lay.btn_taskbar_delay_plus);
    let well_delay = sr(lay.taskbar_delay_well);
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
            top: row_delay.top,
            right: btn_delay_minus.left - s(8),
            bottom: row_delay.bottom,
        },
        "Задержка скрытия",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body_semi,
        if !mod_on {
            COL_TEXT_DIM
        } else if view.hovered == Some(ModuleHitTarget::SecondaryTaskbarDelayMinus) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_delay_minus,
        "−",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let delay_ms = core.draft_cfg.secondary_taskbar_leave_delay_ms;
    let delay_val_label = format_taskbar_delay_ms(delay_ms);
    draw_text_line(
        mem_dc,
        fonts.keycap,
        if mod_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        rect_delay_val,
        &delay_val_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body_semi,
        if !mod_on {
            COL_TEXT_DIM
        } else if view.hovered == Some(ModuleHitTarget::SecondaryTaskbarDelayPlus) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_delay_plus,
        "+",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: well_delay.top,
            right: well_delay.left - s(8),
            bottom: well_delay.bottom,
        },
        "Быстрые пресеты",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &(preset_ms, short_label)) in SECONDARY_TASKBAR_DELAY_PRESETS.iter().enumerate() {
        let selected = delay_ms == preset_ms;
        let hovered = view.hovered == Some(ModuleHitTarget::SecondaryTaskbarDelayPreset(idx));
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
            sr(lay.btn_taskbar_delays[idx]),
            short_label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let info_lines = [
        "Прозрачность применяется только к выбранным мониторам; клики сохраняются.",
        "При открытии меню «Пуск», трея или контекстного меню панель не скрывается.",
        "Поверх полноэкранных игр и видео на мониторе панель остаётся скрытой.",
    ];
    for (idx, line) in info_lines.iter().enumerate() {
        let y = 382 + (idx as i32) * 23;
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(y),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(y + 20),
            },
            line,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}
