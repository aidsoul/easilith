use crate::ipc::UpdatePhase;
use crate::settings_ui::state::{
    ModuleCategory, SettingsDialogState, SharedSettingsCore, ShellHitTarget,
};
use crate::ui_common::{
    color, draw_close_x, draw_icon_gear, draw_icon_grid, draw_icon_history, draw_icon_search,
    draw_icon_windows, draw_text_line, measure_text_width, Canvas, COL_ACCENT,
    COL_BTN_BORDER_HOVER, COL_BTN_HOVER, COL_CARD_BORDER, COL_CARD_ROW_HOVER, COL_DIVIDER,
    COL_ROW_HOVER, COL_SEGMENT_WELL, COL_SIDEBAR_BG, COL_SUCCESS_TEXT, COL_TEXT_DIM,
    COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
};

fn active_update_badge_label(core: &SharedSettingsCore) -> Option<String> {
    if !matches!(
        core.update_status.phase,
        UpdatePhase::Available | UpdatePhase::ReadyToApply
    ) {
        return None;
    }
    let ver = core
        .update_status
        .available_version
        .trim()
        .trim_start_matches(['v', 'V']);
    if ver.is_empty() {
        return None;
    }
    let skipped = core
        .draft_cfg
        .skipped_update_version
        .trim()
        .trim_start_matches(['v', 'V']);
    if !skipped.is_empty() && ver.eq_ignore_ascii_case(skipped) {
        return None;
    }
    Some(format!("v{}", ver))
}

fn draw_nav_active_indicator(canvas: &mut Canvas, item_r: RECT, s: impl Fn(i32) -> i32) {
    let bar_w = s(3).max(2);
    let bar_h = s(16).min((item_r.bottom - item_r.top).max(bar_w));
    let bar_top = (item_r.top + item_r.bottom - bar_h) / 2;
    let bar_left = item_r.left + s(4);
    let bar = RECT {
        left: bar_left,
        top: bar_top,
        right: bar_left + bar_w,
        bottom: bar_top + bar_h,
    };
    canvas.draw_rounded_box(bar, bar_w as f32 * 0.5, COL_ACCENT, None);
}

pub(in crate::settings_ui) fn draw_sidebar_shapes(
    canvas: &mut Canvas,
    state: &SettingsDialogState,
    core: &SharedSettingsCore,
    border_w: f32,
) {
    let sh = &state.shell;
    let s = |px: i32| sh.scale(px);
    let sf = |px: f32| sh.scale_f32(px);

    // Opaque sidebar background + vertical hairline divider
    canvas.fill_rect(sh.sidebar_rect, COL_SIDEBAR_BG);
    canvas.draw_vline(sh.sidebar_divider_x, 0, sh.client_h, COL_DIVIDER);

    // Top brand icon (24x24 scaled)
    canvas.draw_rgba(
        s(16),
        s(16),
        state.header_icon_size,
        state.header_icon_size,
        &state.header_icon_rgba,
    );

    // Search input box
    let sb = sh.search_box;
    let search_hovered = state.hovered == Some(ShellHitTarget::SearchBox)
        || state.hovered == Some(ShellHitTarget::SearchClear);
    let search_border = if state.search_focused {
        COL_ACCENT
    } else if search_hovered {
        COL_BTN_BORDER_HOVER
    } else {
        COL_CARD_BORDER
    };
    canvas.draw_rounded_box(sb, sf(6.0), COL_SEGMENT_WELL, Some((search_border, border_w)));

    let icon_cy = (sb.top + sb.bottom) as f32 * 0.5;
    draw_icon_search(
        canvas,
        (sb.left + s(13)) as f32,
        icon_cy,
        sf(0.82),
        if state.search_focused || !state.search_query.is_empty() {
            COL_ACCENT
        } else {
            COL_TEXT_MUTED
        },
    );

    if !state.search_query.is_empty() {
        let clear_r = sh.btn_search_clear;
        let clear_hovered = state.hovered == Some(ShellHitTarget::SearchClear)
            || state.pressed == Some(ShellHitTarget::SearchClear);
        if clear_hovered {
            canvas.draw_rounded_box(clear_r, sf(4.0), COL_BTN_HOVER, None);
        }
        draw_close_x(
            canvas,
            (clear_r.left + clear_r.right) as f32 * 0.5,
            (clear_r.top + clear_r.bottom) as f32 * 0.5,
            sf(0.75),
            if clear_hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
        );
    }

    // Category navigation rail (4 fixed categories, never scrolls)
    let active_cat = state.active_page.active_sidebar_category();
    for (idx, &cat) in ModuleCategory::NAV_ITEMS.iter().enumerate() {
        let item_r = sh.nav_categories[idx];
        let is_active = active_cat == Some(cat);
        let is_hovered = state.hovered == Some(ShellHitTarget::NavCategory(cat));

        if is_active {
            canvas.draw_rounded_box(item_r, sf(6.0), COL_ROW_HOVER, None);
            draw_nav_active_indicator(canvas, item_r, s);
        } else if is_hovered {
            canvas.draw_rounded_box(item_r, sf(6.0), COL_CARD_ROW_HOVER, None);
        }

        let icon_cx = (item_r.left + s(18)) as f32;
        let icon_cy = (item_r.top + item_r.bottom) as f32 * 0.5;
        let icon_col = if is_active {
            COL_ACCENT
        } else if is_hovered {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        };
        let icon_scale = sf(0.88);
        match cat {
            ModuleCategory::All => draw_icon_grid(canvas, icon_cx, icon_cy, icon_scale, icon_col),
            ModuleCategory::WindowsAndScreen => {
                draw_icon_windows(canvas, icon_cx, icon_cy, icon_scale, icon_col);
            }
            ModuleCategory::Graphics => {
                draw_icon_history(canvas, icon_cx, icon_cy, icon_scale, icon_col);
            }
            ModuleCategory::SearchAndTools => {
                draw_icon_search(canvas, icon_cx, icon_cy, icon_scale, icon_col);
            }
        }
    }

    // Bottom pinned separator + System nav item
    canvas.draw_hline(
        s(14),
        sh.sidebar_divider_x - s(14),
        sh.sidebar_bottom_divider_y,
        COL_DIVIDER,
    );

    let sys_r = sh.nav_system;
    let sys_active = state.active_page.is_system();
    let sys_hovered = state.hovered == Some(ShellHitTarget::NavSystem);
    if sys_active {
        canvas.draw_rounded_box(sys_r, sf(6.0), COL_ROW_HOVER, None);
        draw_nav_active_indicator(canvas, sys_r, s);
    } else if sys_hovered {
        canvas.draw_rounded_box(sys_r, sf(6.0), COL_CARD_ROW_HOVER, None);
    }

    let gear_col = if sys_active {
        COL_ACCENT
    } else if sys_hovered {
        COL_TEXT_PRIMARY
    } else {
        COL_TEXT_MUTED
    };
    draw_icon_gear(
        canvas,
        (sys_r.left + s(18)) as f32,
        (sys_r.top + sys_r.bottom) as f32 * 0.5,
        sf(0.9),
        gear_col,
    );
    if active_update_badge_label(core).is_some() {
        let badge_r = RECT {
            left: sys_r.right - s(68),
            top: sys_r.top + s(7),
            right: sys_r.right - s(8),
            bottom: sys_r.bottom - s(7),
        };
        canvas.draw_rounded_box(
            badge_r,
            sf(5.0),
            color(24, 46, 34),
            Some((color(48, 96, 68), border_w)),
        );
    }
}

pub(in crate::settings_ui) unsafe fn draw_sidebar_text(
    mem_dc: HDC,
    state: &SettingsDialogState,
    core: &SharedSettingsCore,
) {
    let sh = &state.shell;
    let s = |px: i32| sh.scale(px);

    // Top brand title
    draw_text_line(
        mem_dc,
        state.fonts.title,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(48),
            top: s(14),
            right: sh.sidebar_divider_x - s(12),
            bottom: s(42),
        },
        "Easilith",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Search input text / placeholder + focus caret
    let sb = sh.search_box;
    let text_left = sb.left + s(26);
    let text_right = if state.search_query.is_empty() {
        sb.right - s(8)
    } else {
        sh.btn_search_clear.left - s(4)
    };
    let text_rect = RECT {
        left: text_left,
        top: sb.top,
        right: text_right,
        bottom: sb.bottom,
    };

    if state.search_query.is_empty() {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            if state.search_focused {
                COL_TEXT_MUTED
            } else {
                COL_TEXT_DIM
            },
            text_rect,
            "Поиск модулей...",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_PRIMARY,
            text_rect,
            &state.search_query,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    if state.search_focused {
        let query_w = if state.search_query.is_empty() {
            0
        } else {
            measure_text_width(mem_dc, state.fonts.small, &state.search_query)
        };
        let caret_x = (text_left + query_w + s(1)).min(text_right - s(1));
        let caret_r = RECT {
            left: caret_x,
            top: sb.top + s(7),
            right: caret_x + s(1).max(1),
            bottom: sb.bottom - s(7),
        };
        let brush = CreateSolidBrush(COL_ACCENT);
        if !brush.0.is_null() {
            let _ = FillRect(mem_dc, &caret_r, brush);
            let _ = DeleteObject(brush);
        }
    }

    // Category labels & static module counts
    let active_cat = state.active_page.active_sidebar_category();
    for (idx, &cat) in ModuleCategory::NAV_ITEMS.iter().enumerate() {
        let item_r = sh.nav_categories[idx];
        let is_active = active_cat == Some(cat);
        let is_hovered = state.hovered == Some(ShellHitTarget::NavCategory(cat));

        draw_text_line(
            mem_dc,
            if is_active {
                state.fonts.body_semi
            } else {
                state.fonts.body
            },
            if is_active || is_hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            },
            RECT {
                left: item_r.left + s(34),
                top: item_r.top,
                right: item_r.right - s(26),
                bottom: item_r.bottom,
            },
            cat.display_name(),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let count_str = match cat.module_count() {
            1 => "1",
            3 => "3",
            6 => "6",
            10 => "10",
            n => {
                let _ = n;
                ""
            }
        };
        let count_fallback;
        let count_label = if count_str.is_empty() {
            count_fallback = cat.module_count().to_string();
            count_fallback.as_str()
        } else {
            count_str
        };
        draw_text_line(
            mem_dc,
            state.fonts.small,
            if is_active {
                COL_TEXT_SECONDARY
            } else {
                COL_TEXT_DIM
            },
            RECT {
                left: item_r.right - s(28),
                top: item_r.top,
                right: item_r.right - s(10),
                bottom: item_r.bottom,
            },
            count_label,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Pinned bottom "Система" label + optional new-version badge
    let sys_r = sh.nav_system;
    let sys_active = state.active_page.is_system();
    let sys_hovered = state.hovered == Some(ShellHitTarget::NavSystem);
    let badge_label = active_update_badge_label(core);
    let sys_text_right = if badge_label.is_some() {
        sys_r.right - s(72)
    } else {
        sys_r.right - s(12)
    };
    draw_text_line(
        mem_dc,
        if sys_active {
            state.fonts.body_semi
        } else {
            state.fonts.body
        },
        if sys_active || sys_hovered {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        RECT {
            left: sys_r.left + s(34),
            top: sys_r.top,
            right: sys_text_right,
            bottom: sys_r.bottom,
        },
        "Система",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    if let Some(badge) = badge_label {
        let badge_r = RECT {
            left: sys_r.right - s(68),
            top: sys_r.top + s(7),
            right: sys_r.right - s(8),
            bottom: sys_r.bottom - s(7),
        };
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_SUCCESS_TEXT,
            badge_r,
            &badge,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}
