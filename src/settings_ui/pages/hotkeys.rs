use super::super::layout::{CONTENT_LEFT, CONTENT_RIGHT, HOTKEYS_GROUP_WINDOWS};
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{SharedSettingsCore, UiFonts};
use super::{draw_hotkey_rows_shapes, draw_hotkey_rows_text};
use crate::ui_common::{
    draw_text_line, pt_in_rect, Canvas, COL_TEXT_MUTED, COL_TEXT_SECONDARY,
};
use windows::Win32::Graphics::Gdi::{
    DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
};
use windows::Win32::Foundation::RECT;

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
    None
}

pub(in crate::settings_ui) fn draw_shapes(
    canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    border_w: f32,
) {
    let lay = &view.layout;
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
}
