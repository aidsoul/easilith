use super::super::layout::shift_rect_y;
use super::super::module_window::{InlineModuleView, ModuleHitTarget};
use super::super::state::{SharedSettingsCore, UiFonts};
use super::super::virtual_list::InnerListId;
use super::draw_inline_input_text;
use crate::ui_common::{
    draw_close_x, draw_icon_plus, draw_icon_search, draw_text_line, pt_in_rect, Canvas,
    COL_ACCENT, COL_ACCENT_HOVER, COL_BTN_BG, COL_BTN_BORDER, COL_BTN_BORDER_HOVER,
    COL_BTN_PRESS, COL_CAPTURE_BG, COL_CARD_BORDER, COL_ROW_HOVER, COL_SEGMENT_WELL,
    COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
};

/// Computes column `col` (`0` or `1`) chip rect inside a row plate of `list_running_windows`.
#[inline]
pub(super) fn grid_chip_rect(row_rect: RECT, col: usize, dpi: i32) -> RECT {
    let sc = |px: i32| (px * dpi.max(96)) / 96;
    let gap_x = sc(10);
    let total_w = (row_rect.right - row_rect.left).max(gap_x + 2);
    let col_w = (total_w - gap_x) / 2;
    if col == 0 {
        RECT {
            left: row_rect.left,
            top: row_rect.top,
            right: row_rect.left + col_w,
            bottom: row_rect.bottom,
        }
    } else {
        RECT {
            left: row_rect.left + col_w + gap_x,
            top: row_rect.top,
            right: row_rect.right,
            bottom: row_rect.bottom,
        }
    }
}

/// O(1) visible-only hit-testing for the compact filter bar, slim scrollbar, and 2-column grid.
pub(in crate::settings_ui) fn hit_test(
    view: &InlineModuleView,
    x: i32,
    y: i32,
    make_add_target: fn(usize) -> ModuleHitTarget,
) -> Option<ModuleHitTarget> {
    let lay = &view.layout;
    if view.running_filter_visible() {
        if !view.running_filter.is_empty() && pt_in_rect(lay.btn_running_filter_clear, x, y) {
            return Some(ModuleHitTarget::ClearRunningExeFilter);
        }
        if pt_in_rect(lay.rect_running_filter, x, y) {
            return Some(ModuleHitTarget::FocusRunningExeFilter);
        }
    }
    if view.list_running_windows.hit_test_scrollbar(x, y) {
        return Some(ModuleHitTarget::InnerListScrollbar(
            InnerListId::RunningWindows,
        ));
    }
    let (row_idx, row_rect) = view.list_running_windows.hit_test_row(x, y)?;
    for col in 0..2 {
        let item_idx = row_idx * 2 + col;
        if item_idx >= view.running_filtered.len() {
            break;
        }
        if pt_in_rect(grid_chip_rect(row_rect, col, lay.dpi), x, y) {
            return Some(make_add_target(item_idx));
        }
    }
    None
}

pub(in crate::settings_ui) fn handle_wheel(
    view: &mut InlineModuleView,
    delta: i16,
    ux: i32,
    uy: i32,
) -> bool {
    if !view.list_running_windows.contains_point(ux, uy) {
        return false;
    }
    view.list_running_windows.scroll_by_wheel(delta)
}

pub(in crate::settings_ui) fn handle_click(
    view: &mut InlineModuleView,
    core: &SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    match target {
        ModuleHitTarget::FocusRunningExeFilter => true,
        ModuleHitTarget::ClearRunningExeFilter => {
            view.running_filter.clear();
            view.rebuild_running_windows(core, true);
            true
        }
        _ => false,
    }
}

pub(in crate::settings_ui) fn draw_shapes(
    canvas: &mut Canvas,
    view: &InlineModuleView,
    border_w: f32,
    make_add_target: fn(usize) -> ModuleHitTarget,
) {
    let lay = &view.layout;
    let dpi = lay.dpi;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);

    if view.running_filter_visible() {
        let f_rect = sr(lay.rect_running_filter);
        let f_hov = view.hovered == Some(ModuleHitTarget::FocusRunningExeFilter);
        let f_border = if view.running_filter_focused {
            COL_ACCENT
        } else if f_hov {
            COL_BTN_BORDER_HOVER
        } else {
            COL_CARD_BORDER
        };
        canvas.draw_rounded_box(
            f_rect,
            sf(4.0),
            COL_SEGMENT_WELL,
            Some((f_border, border_w)),
        );
        draw_icon_search(
            canvas,
            (f_rect.left + s(13)) as f32,
            (f_rect.top + f_rect.bottom) as f32 * 0.5,
            sf(0.80),
            if view.running_filter_focused {
                COL_ACCENT
            } else {
                COL_TEXT_MUTED
            },
        );
        if !view.running_filter.is_empty() {
            let clr = sr(lay.btn_running_filter_clear);
            let clr_hov = view.hovered == Some(ModuleHitTarget::ClearRunningExeFilter);
            if clr_hov {
                canvas.draw_rounded_box(clr, sf(3.0), COL_ROW_HOVER, None);
            }
            draw_close_x(
                canvas,
                (clr.left + clr.right) as f32 * 0.5,
                (clr.top + clr.bottom) as f32 * 0.5,
                sf(0.75),
                if clr_hov {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_MUTED
                },
            );
        }
    }

    for row_idx in view.list_running_windows.visible_range() {
        let row_rect = sr(view.list_running_windows.row_rect(row_idx));
        for col in 0..2 {
            let item_idx = row_idx * 2 + col;
            if item_idx >= view.running_filtered.len() {
                break;
            }
            let chip = grid_chip_rect(row_rect, col, dpi);
            let target = make_add_target(item_idx);
            let hov = view.hovered == Some(target);
            let prs = view.pressed == Some(target);
            let (fill, border, plus_col) = if prs {
                (COL_BTN_PRESS, COL_ACCENT_HOVER, COL_ACCENT_HOVER)
            } else if hov {
                (COL_CAPTURE_BG, COL_ACCENT, COL_ACCENT)
            } else {
                (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
            };
            canvas.draw_rounded_box(chip, sf(4.0), fill, Some((border, border_w)));
            draw_icon_plus(
                canvas,
                (chip.left + s(13)) as f32,
                (chip.top + chip.bottom) as f32 * 0.5,
                sf(0.85),
                plus_col,
            );
        }
    }

    view.list_running_windows.draw_scrollbar(
        canvas,
        dy,
        dpi,
        view.hovered == Some(ModuleHitTarget::InnerListScrollbar(InnerListId::RunningWindows)),
        view.dragging_inner_scrollbar == Some(InnerListId::RunningWindows),
    );
}

#[allow(clippy::too_many_arguments)]
pub(in crate::settings_ui) unsafe fn draw_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    empty_msg: &str,
    hint_when_no_filter: &str,
    count_rect: Option<RECT>,
) {
    let lay = &view.layout;
    let dpi = lay.dpi;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sr = |r: RECT| shift_rect_y(r, dy);

    if let Some(c_rect) = count_rect {
        if view.running_avail_total > 0 {
            let count_label = if view.running_filter_active() {
                format!("{} из {}", view.running_filtered.len(), view.running_avail_total)
            } else {
                format!("{}", view.running_avail_total)
            };
            draw_text_line(
                mem_dc,
                fonts.small,
                COL_TEXT_MUTED,
                sr(c_rect),
                &count_label,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }

    if view.running_filter_visible() {
        let f_rect = sr(lay.rect_running_filter);
        let right_bound = if view.running_filter.is_empty() {
            f_rect.right
        } else {
            sr(lay.btn_running_filter_clear).left
        };
        let f_text_box = RECT {
            left: f_rect.left + s(18),
            top: f_rect.top,
            right: right_bound,
            bottom: f_rect.bottom,
        };
        draw_inline_input_text(
            mem_dc,
            fonts,
            f_text_box,
            &view.running_filter,
            "Фильтр по имени процесса (.exe)…",
            view.running_filter_focused,
            s(6),
            s(1).max(1),
            s(4),
        );
    } else if view.running_avail_total > 0 {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            sr(lay.rect_running_filter),
            hint_when_no_filter,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    let vp = sr(view.list_running_windows.viewport_rect);
    if view.running_avail_total == 0 {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: vp.left,
                top: vp.top,
                right: vp.right,
                bottom: vp.top + s(28),
            },
            empty_msg,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else if view.running_filtered.is_empty() {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_DIM,
            RECT {
                left: vp.left,
                top: vp.top,
                right: vp.right,
                bottom: vp.top + s(28),
            },
            "По фильтру ничего не найдено.",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        for row_idx in view.list_running_windows.visible_range() {
            let row_rect = sr(view.list_running_windows.row_rect(row_idx));
            for col in 0..2 {
                let item_idx = row_idx * 2 + col;
                let Some(exe) = view.running_filtered.get(item_idx) else {
                    break;
                };
                let chip = grid_chip_rect(row_rect, col, dpi);
                draw_text_line(
                    mem_dc,
                    fonts.small,
                    COL_TEXT_PRIMARY,
                    RECT {
                        left: chip.left + s(25),
                        top: chip.top,
                        right: chip.right - s(8),
                        bottom: chip.bottom,
                    },
                    exe,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
        }
    }
}
