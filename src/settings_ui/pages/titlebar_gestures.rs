use super::super::layout::{shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT, CONTENT_RIGHT};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{CaptureTarget, SharedSettingsCore, UiFonts};
use crate::ipc::InputCaptureKind;
use crate::ui_common::{
    draw_bind_button_shape, draw_text_line, draw_toggle_row_shapes, pt_in_rect, Canvas,
    COL_ACCENT, COL_CARD, COL_CARD_BORDER, COL_DIVIDER, COL_TEXT_DIM, COL_TEXT_MUTED,
    COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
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
    if pt_in_rect(lay.btn_transfer, x, y) {
        return Some(ModuleHitTarget::BindTransfer);
    }
    if pt_in_rect(lay.btn_opacity_up, x, y) {
        return Some(ModuleHitTarget::BindOpacityUp);
    }
    if pt_in_rect(lay.btn_opacity_down, x, y) {
        return Some(ModuleHitTarget::BindOpacityDown);
    }
    if pt_in_rect(lay.row_middle_click, x, y) {
        return Some(ModuleHitTarget::ToggleMiddleClick);
    }
    if pt_in_rect(lay.row_wheel_opacity, x, y) {
        return Some(ModuleHitTarget::ToggleWheelOpacity);
    }
    None
}

pub(in crate::settings_ui) fn tooltip_at(
    view: &InlineModuleView,
    x: i32,
    y: i32,
) -> Option<(&'static str, RECT)> {
    let lay = &view.layout;
    if pt_in_rect(lay.rect_titlebar_hint, x, y) {
        return Some((
            "Определяется через системный хит-тест заголовка окна (HTCAPTION).",
            shift_rect_y(lay.rect_titlebar_hint, -view.scroll_y),
        ));
    }
    None
}

pub(in crate::settings_ui) fn handle_click(
    core: &mut SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    match target {
        ModuleHitTarget::ToggleMiddleClick => {
            core.draft_cfg.enable_middle_click_transfer =
                !core.draft_cfg.enable_middle_click_transfer;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::ToggleWheelOpacity => {
            core.draft_cfg.enable_wheel_opacity = !core.draft_cfg.enable_wheel_opacity;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::BindTransfer => {
            core.begin_capture(
                CaptureTarget::Transfer,
                InputCaptureKind::Trigger,
                "Нажмите кнопку мыши, колесо или клавишу (Esc — отмена)".into(),
            );
            true
        }
        ModuleHitTarget::BindOpacityUp => {
            core.begin_capture(
                CaptureTarget::OpacityUp,
                InputCaptureKind::Trigger,
                "Нажмите кнопку мыши, прокрутите колесо или клавишу (Esc — отмена)".into(),
            );
            true
        }
        ModuleHitTarget::BindOpacityDown => {
            core.begin_capture(
                CaptureTarget::OpacityDown,
                InputCaptureKind::Trigger,
                "Нажмите кнопку мыши, прокрутите колесо или клавишу (Esc — отмена)".into(),
            );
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
    let enabled = core.draft_cfg.enable_titlebar_gestures;

    canvas.draw_rounded_box(
        sr(lay.card_titlebar),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_middle_click),
        core.draft_cfg.enable_middle_click_transfer && enabled,
        view.hovered == Some(ModuleHitTarget::ToggleMiddleClick),
        border_w,
    );
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_transfer),
        sf(4.0),
        border_w,
        core.draft_cfg.enable_middle_click_transfer && enabled,
        core.capturing == Some(CaptureTarget::Transfer),
        view.hovered == Some(ModuleHitTarget::BindTransfer),
        view.pressed == Some(ModuleHitTarget::BindTransfer),
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(209), COL_DIVIDER);

    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_wheel_opacity),
        core.draft_cfg.enable_wheel_opacity && enabled,
        view.hovered == Some(ModuleHitTarget::ToggleWheelOpacity),
        border_w,
    );
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_opacity_up),
        sf(4.0),
        border_w,
        core.draft_cfg.enable_wheel_opacity && enabled,
        core.capturing == Some(CaptureTarget::OpacityUp),
        view.hovered == Some(ModuleHitTarget::BindOpacityUp),
        view.pressed == Some(ModuleHitTarget::BindOpacityUp),
    );
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_opacity_down),
        sf(4.0),
        border_w,
        core.draft_cfg.enable_wheel_opacity && enabled,
        core.capturing == Some(CaptureTarget::OpacityDown),
        view.hovered == Some(ModuleHitTarget::BindOpacityDown),
        view.pressed == Some(ModuleHitTarget::BindOpacityDown),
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
    let enabled = core.draft_cfg.enable_titlebar_gestures;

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
        "Действия мышью по заголовку",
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
        "Нажмите на кнопку для смены",
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let transfer_cap = core.capturing == Some(CaptureTarget::Transfer);
    let transfer_on = core.draft_cfg.enable_middle_click_transfer && enabled;
    let row_mid = sr(lay.row_middle_click);
    let btn_tr = sr(lay.btn_transfer);
    draw_text_line(
        mem_dc,
        fonts.body,
        if transfer_cap {
            COL_ACCENT
        } else if transfer_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_mid.top,
            right: btn_tr.left - s(8),
            bottom: row_mid.bottom,
        },
        "Перенос окна на другой монитор",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let transfer_label = if transfer_cap {
        "Нажмите кнопку...".to_string()
    } else {
        core.draft_cfg.parsed_transfer_trigger().format_display()
    };
    draw_text_line(
        mem_dc,
        if transfer_cap {
            fonts.small
        } else {
            fonts.keycap
        },
        if transfer_cap {
            COL_ACCENT
        } else if transfer_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        btn_tr,
        &transfer_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let op_up_cap = core.capturing == Some(CaptureTarget::OpacityUp);
    let op_dn_cap = core.capturing == Some(CaptureTarget::OpacityDown);
    let opacity_on = core.draft_cfg.enable_wheel_opacity && enabled;
    let row_op = sr(lay.row_wheel_opacity);
    let btn_up = sr(lay.btn_opacity_up);
    let btn_dn = sr(lay.btn_opacity_down);
    draw_text_line(
        mem_dc,
        fonts.body,
        if op_up_cap || op_dn_cap {
            COL_ACCENT
        } else if opacity_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_op.top,
            right: btn_up.left - s(8),
            bottom: row_op.bottom,
        },
        "Прозрачность окна",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let op_up_label = if op_up_cap {
        "Нажмите...".to_string()
    } else {
        format!(
            "+ {}",
            core.draft_cfg.parsed_opacity_up_trigger().format_display()
        )
    };
    draw_text_line(
        mem_dc,
        if op_up_cap { fonts.small } else { fonts.keycap },
        if op_up_cap {
            COL_ACCENT
        } else if opacity_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        btn_up,
        &op_up_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let op_dn_label = if op_dn_cap {
        "Нажмите...".to_string()
    } else {
        format!(
            "− {}",
            core.draft_cfg
                .parsed_opacity_down_trigger()
                .format_display()
        )
    };
    draw_text_line(
        mem_dc,
        if op_dn_cap { fonts.small } else { fonts.keycap },
        if op_dn_cap {
            COL_ACCENT
        } else if opacity_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        btn_dn,
        &op_dn_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        sr(lay.rect_titlebar_hint),
        "Срабатывает при наведении курсора на заголовок окна.",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}
