use crate::settings_ui::layout::{
    shift_rect_y, ACTIVE_MODULE_COUNT, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT,
    CONTENT_RIGHT,
};
use crate::settings_ui::state::{
    ActivePage, SettingsDialogState, SharedSettingsCore, ShellHitTarget, StatusKind,
};
use crate::shortcuts::{ShortcutLocation, ShortcutStatus, ShortcutTarget};
use crate::ui_common::{
    draw_bind_button_shape, draw_text_line, draw_toggle_row_shapes, measure_text_width, Canvas,
    COL_ACCENT, COL_ACCENT_HOVER, COL_CARD, COL_CARD_BORDER, COL_CARD_ROW_HOVER, COL_DIVIDER,
    COL_ERROR_TEXT, COL_SUCCESS_TEXT, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
};

fn shortcut_status_word(st: ShortcutStatus) -> &'static str {
    match st {
        ShortcutStatus::Installed => "создан",
        ShortcutStatus::OutdatedPath => "обновить",
        ShortcutStatus::NotInstalled => "нет",
    }
}

pub(in crate::settings_ui) unsafe fn draw_system_header_text(
    mem_dc: HDC,
    state: &SettingsDialogState,
    core: &SharedSettingsCore,
) {
    let sh = &state.shell;
    let s = |px: i32| sh.scale(px);

    let priv_label = if crate::ipc::is_process_elevated() {
        "Запуск от имени администратора"
    } else {
        "Запуск с правами пользователя"
    };
    let priv_w = measure_text_width(mem_dc, state.fonts.small, priv_label);
    let priv_left = (s(CONTENT_RIGHT) - priv_w).max(s(500));

    draw_text_line(
        mem_dc,
        state.fonts.title,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: s(11),
            right: priv_left - s(12),
            bottom: s(35),
        },
        "Система",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    if core.status_kind != StatusKind::Idle && !core.status_text.is_empty() {
        let status_col = match core.status_kind {
            StatusKind::Idle => COL_TEXT_MUTED,
            StatusKind::Capturing => COL_ACCENT,
            StatusKind::Notice => COL_TEXT_SECONDARY,
            StatusKind::Error => COL_ERROR_TEXT,
        };
        draw_text_line(
            mem_dc,
            state.fonts.small,
            status_col,
            RECT {
                left: s(CONTENT_LEFT),
                top: s(36),
                right: s(CONTENT_RIGHT),
                bottom: s(54),
            },
            &core.status_text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CONTENT_LEFT),
                top: s(36),
                right: s(CONTENT_RIGHT),
                bottom: s(54),
            },
            "Автозапуск, ярлыки Windows, ресурсы процесса и сведения о программе",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    draw_text_line(
        mem_dc,
        state.fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: priv_left,
            top: s(15),
            right: s(CONTENT_RIGHT),
            bottom: s(33),
        },
        priv_label,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

pub(in crate::settings_ui) fn draw_system_content_shapes(
    canvas: &mut Canvas,
    state: &SettingsDialogState,
    core: &SharedSettingsCore,
    border_w: f32,
) {
    let ActivePage::System(page) = &state.active_page else {
        return;
    };
    let lay = &page.layout;
    let dy = -page.scroll_y;
    let dpi = lay.dpi;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);

    // Card 1: Autostart
    canvas.draw_rounded_box(
        sr(lay.card_autostart),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_autostart),
        core.draft_cfg.run_at_startup,
        state.hovered == Some(ShellHitTarget::ToggleAutostart),
        border_w,
    );

    // Card 2: Shortcuts (open layout, no accordion)
    canvas.draw_rounded_box(
        sr(lay.card_shortcuts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_auto_shortcuts),
        core.draft_cfg.auto_create_start_menu_shortcuts,
        state.hovered == Some(ShellHitTarget::ToggleAutoShortcuts),
        border_w,
    );

    let row_start = sr(lay.row_shortcut_start);
    let btn_start = sr(lay.btn_shortcut_start);
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row_start.top - s(2), COL_DIVIDER);

    let row_desktop = sr(lay.row_shortcut_desktop);
    let btn_desktop = sr(lay.btn_shortcut_desktop);
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row_desktop.top - s(2), COL_DIVIDER);

    for (row, btn, loc) in [
        (row_start, btn_start, ShortcutLocation::StartMenu),
        (row_desktop, btn_desktop, ShortcutLocation::Desktop),
    ] {
        let target = ShellHitTarget::ToggleShortcut(ShortcutTarget::Settings, loc);
        let hovered = state.hovered == Some(target);
        let pressed = state.pressed == Some(target);
        if hovered || pressed {
            canvas.draw_rounded_box(row, sf(4.0), COL_CARD_ROW_HOVER, None);
        }
        draw_bind_button_shape(
            canvas,
            btn,
            sf(4.0),
            border_w,
            true,
            false,
            hovered,
            pressed,
        );
    }

    // Card 3: Process Resources (always open)
    canvas.draw_rounded_box(
        sr(lay.card_resources),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    for row in lay.summary_rows.iter().skip(1) {
        let r = sr(*row);
        canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), r.top, COL_DIVIDER);
    }

    // Card 4: Reset all settings
    canvas.draw_rounded_box(
        sr(lay.card_reset),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    let reset_hovered = state.hovered == Some(ShellHitTarget::ResetAllSettings);
    let reset_pressed = state.pressed == Some(ShellHitTarget::ResetAllSettings);
    if reset_hovered || reset_pressed {
        canvas.draw_rounded_box(sr(lay.row_reset), sf(4.0), COL_CARD_ROW_HOVER, None);
    }
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_reset_all),
        sf(4.0),
        border_w,
        true,
        false,
        reset_hovered,
        reset_pressed,
    );

    // Card 5: About (version + links)
    canvas.draw_rounded_box(
        sr(lay.card_about),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
}

pub(in crate::settings_ui) unsafe fn draw_system_content_text(
    mem_dc: HDC,
    state: &SettingsDialogState,
    core: &SharedSettingsCore,
) {
    let ActivePage::System(page) = &state.active_page else {
        return;
    };
    let lay = &page.layout;
    let dy = -page.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sr = |r: RECT| shift_rect_y(r, dy);

    // Section 1: Autostart
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sr(RECT {
            left: s(CONTENT_LEFT),
            top: s(80),
            right: s(CONTENT_RIGHT),
            bottom: s(96),
        }),
        "Запуск",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let row_auto = sr(lay.row_autostart);
    draw_text_line(
        mem_dc,
        state.fonts.body,
        if core.draft_cfg.run_at_startup {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_auto.top,
            right: row_auto.right - s(54),
            bottom: row_auto.bottom,
        },
        "Запускать вместе с Windows",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Section 2: Shortcuts
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sr(RECT {
            left: s(CONTENT_LEFT),
            top: s(162),
            right: s(CONTENT_RIGHT),
            bottom: s(178),
        }),
        "Ярлыки Windows",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let row_auto_sc = sr(lay.row_auto_shortcuts);
    draw_text_line(
        mem_dc,
        state.fonts.body,
        if core.draft_cfg.auto_create_start_menu_shortcuts {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_auto_sc.top,
            right: row_auto_sc.right - s(54),
            bottom: row_auto_sc.bottom,
        },
        "Автосоздание ярлыков в меню «Пуск»",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let sc = core.shortcuts_matrix();
    let shortcut_rows = [
        (
            sr(lay.row_shortcut_start),
            sr(lay.btn_shortcut_start),
            ShortcutLocation::StartMenu,
            "Пуск",
            "Ярлык «Easilith» · Пуск",
            sc.settings_start_menu,
        ),
        (
            sr(lay.row_shortcut_desktop),
            sr(lay.btn_shortcut_desktop),
            ShortcutLocation::Desktop,
            "Стол",
            "Ярлык «Easilith» · Рабочий стол",
            sc.settings_desktop,
        ),
    ];
    for (row, btn, loc, prefix, title, status) in shortcut_rows {
        let target = ShellHitTarget::ToggleShortcut(ShortcutTarget::Settings, loc);
        let active = state.hovered == Some(target) || state.pressed == Some(target);
        draw_text_line(
            mem_dc,
            state.fonts.body,
            if active {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            },
            RECT {
                left: s(CARD_INNER_LEFT),
                top: row.top + s(2),
                right: btn.left - s(12),
                bottom: row.top + s(21),
            },
            title,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            state.fonts.small,
            match status {
                ShortcutStatus::OutdatedPath => COL_ACCENT,
                ShortcutStatus::Installed => COL_SUCCESS_TEXT,
                ShortcutStatus::NotInstalled => COL_TEXT_MUTED,
            },
            RECT {
                left: s(CARD_INNER_LEFT),
                top: row.top + s(21),
                right: btn.left - s(12),
                bottom: row.bottom - s(2),
            },
            shortcut_status_word(status),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        let btn_label = match status {
            ShortcutStatus::NotInstalled => format!("{prefix}: создать"),
            ShortcutStatus::OutdatedPath => format!("{prefix}: обновить"),
            ShortcutStatus::Installed => format!("{prefix}: удалить"),
        };
        draw_text_line(
            mem_dc,
            state.fonts.small,
            if active {
                COL_TEXT_PRIMARY
            } else if status == ShortcutStatus::OutdatedPath {
                COL_ACCENT
            } else {
                COL_TEXT_SECONDARY
            },
            btn,
            &btn_label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Section 3: Process Resources (always open, live-updated while System page is open)
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sr(RECT {
            left: s(CONTENT_LEFT),
            top: s(332),
            right: s(480),
            bottom: s(348),
        }),
        "Ресурсы процесса",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let daemon_badge = if core.runtime_synced {
        "Фоновый процесс активен"
    } else {
        "Фоновый процесс не запущен"
    };
    draw_text_line(
        mem_dc,
        state.fonts.small,
        if core.runtime_synced {
            COL_SUCCESS_TEXT
        } else {
            COL_TEXT_MUTED
        },
        sr(RECT {
            left: s(480),
            top: s(332),
            right: s(CONTENT_RIGHT),
            bottom: s(348),
        }),
        daemon_badge,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let m = &core.runtime_modules;
    let active_count = core.active_modules_count();
    let modules_total = core.total_modules_ram_bytes();
    let (ws_value, modules_value, core_value) = if core.runtime_synced {
        let ws_text = if m.daemon_working_set_bytes > 0 {
            let ws = SharedSettingsCore::format_size_bytes(m.daemon_working_set_bytes, false);
            if m.daemon_private_bytes > 0 {
                format!(
                    "{} (приватн. {})",
                    ws,
                    SharedSettingsCore::format_size_bytes(m.daemon_private_bytes, false)
                )
            } else {
                ws
            }
        } else {
            "нет данных".into()
        };

        let mod_text = SharedSettingsCore::format_size_bytes(modules_total, modules_total > 0);

        let core_text = if m.daemon_working_set_bytes > modules_total {
            let core_bytes = m.daemon_working_set_bytes - modules_total;
            SharedSettingsCore::format_size_bytes(core_bytes, true)
        } else if m.daemon_working_set_bytes > 0 {
            "сжато системой".into()
        } else {
            "нет данных".into()
        };

        (ws_text, mod_text, core_text)
    } else {
        ("—".into(), "—".into(), "—".into())
    };

    let active_label = if core.runtime_synced {
        format!("Активных в памяти: {} из {}", active_count, ACTIVE_MODULE_COUNT)
    } else {
        "Активных модулей в памяти".into()
    };

    let summary_items: [(&str, &str, COLORREF); 3] = [
        (
            "Память процесса",
            &ws_value,
            if core.runtime_synced {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
        ),
        (&active_label, &modules_value, COL_TEXT_SECONDARY),
        ("Ядро и системные службы", &core_value, COL_TEXT_MUTED),
    ];

    for (idx, (label, value, val_col)) in summary_items.iter().enumerate() {
        let row = sr(lay.summary_rows[idx]);
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_SECONDARY,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: row.top,
                right: s(CARD_INNER_RIGHT - 210),
                bottom: row.bottom,
            },
            label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            state.fonts.small,
            *val_col,
            RECT {
                left: s(CARD_INNER_RIGHT - 204),
                top: row.top,
                right: s(CARD_INNER_RIGHT),
                bottom: row.bottom,
            },
            value,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    // Section 4: Reset all settings
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sr(RECT {
            left: s(CONTENT_LEFT),
            top: s(472),
            right: s(CONTENT_RIGHT),
            bottom: s(488),
        }),
        "Сброс настроек",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let row_reset = sr(lay.row_reset);
    let btn_reset = sr(lay.btn_reset_all);
    let reset_active = state.hovered == Some(ShellHitTarget::ResetAllSettings)
        || state.pressed == Some(ShellHitTarget::ResetAllSettings);
    draw_text_line(
        mem_dc,
        state.fonts.body,
        if reset_active {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_reset.top + s(3),
            right: btn_reset.left - s(12),
            bottom: row_reset.top + s(22),
        },
        "Сбросить все настройки",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        state.fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_reset.top + s(23),
            right: btn_reset.left - s(12),
            bottom: row_reset.bottom - s(2),
        },
        "Вернуть все модули и системные параметры к значениям по умолчанию",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        state.fonts.small,
        if reset_active {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_reset,
        "Сбросить всё",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Section 5: About
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sr(RECT {
            left: s(CONTENT_LEFT),
            top: s(562),
            right: s(CONTENT_RIGHT),
            bottom: s(578),
        }),
        "О программе",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let card_about = sr(lay.card_about);
    let version = format!("Easilith v{}", env!("CARGO_PKG_VERSION"));
    draw_text_line(
        mem_dc,
        state.fonts.body_semi,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: card_about.top + s(9),
            right: s(640),
            bottom: card_about.top + s(28),
        },
        &version,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        state.fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: card_about.top + s(30),
            right: s(640),
            bottom: card_about.bottom - s(8),
        },
        "Нативная утилита для Windows · Rust + Win32",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let github_active = state.hovered == Some(ShellHitTarget::OpenAuthorGithub)
        || state.pressed == Some(ShellHitTarget::OpenAuthorGithub);
    let email_active = state.hovered == Some(ShellHitTarget::OpenAuthorEmail)
        || state.pressed == Some(ShellHitTarget::OpenAuthorEmail);

    let right_edge = s(CARD_INNER_RIGHT);
    let gap = s(7);
    let gw = measure_text_width(mem_dc, state.fonts.small, "GitHub");
    let dotw = measure_text_width(mem_dc, state.fonts.small, "·");
    let ew = measure_text_width(mem_dc, state.fonts.small, "Почта");
    let total = gw + dotw + ew + gap * 2;
    let mut x = right_edge - total;
    let link_top = card_about.top + s(18);
    let link_h = s(20);

    draw_text_line(
        mem_dc,
        if github_active {
            state.fonts.small_underline
        } else {
            state.fonts.small
        },
        if github_active {
            COL_ACCENT_HOVER
        } else {
            COL_ACCENT
        },
        RECT {
            left: x,
            top: link_top,
            right: x + gw,
            bottom: link_top + link_h,
        },
        "GitHub",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    x += gw + gap;

    draw_text_line(
        mem_dc,
        state.fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: x,
            top: link_top,
            right: x + dotw,
            bottom: link_top + link_h,
        },
        "·",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    x += dotw + gap;

    draw_text_line(
        mem_dc,
        if email_active {
            state.fonts.small_underline
        } else {
            state.fonts.small
        },
        if email_active {
            COL_ACCENT_HOVER
        } else {
            COL_ACCENT
        },
        RECT {
            left: x,
            top: link_top,
            right: x + ew,
            bottom: link_top + link_h,
        },
        "Почта",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}
