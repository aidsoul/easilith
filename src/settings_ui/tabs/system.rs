use crate::ipc::UpdatePhase;
use crate::settings_ui::layout::{
    shift_rect_y, ACTIVE_MODULE_COUNT, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT,
    CONTENT_RIGHT,
};
use crate::settings_ui::state::{
    ActivePage, SettingsDialogState, SharedSettingsCore, ShellHitTarget, StatusKind,
};
use crate::shortcuts::{ShortcutLocation, ShortcutStatus, ShortcutTarget};
use crate::ui_common::{
    draw_action_button_shape, draw_bind_button_shape, draw_text_line, draw_toggle_row_shapes,
    measure_text_width, Canvas, COL_ACCENT, COL_ACCENT_HOVER, COL_CARD, COL_CARD_BORDER,
    COL_CARD_ROW_HOVER, COL_DIVIDER, COL_ERROR_TEXT, COL_SEGMENT_WELL, COL_SUCCESS_TEXT,
    COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog, IShellItem,
    FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST,
    SIGDN_FILESYSPATH,
};

fn shortcut_status_word(st: ShortcutStatus) -> &'static str {
    match st {
        ShortcutStatus::Installed => "создан",
        ShortcutStatus::OutdatedPath => "обновить",
        ShortcutStatus::NotInstalled => "нет",
    }
}

fn format_last_check_relative(checked_at_unix: u64) -> String {
    if checked_at_unix == 0 {
        return "Автопроверка раз в 24 ч · ещё не проверялось".into();
    }
    let now = crate::updater::unix_secs_now();
    if now < checked_at_unix {
        return "Последняя проверка: недавно".into();
    }
    let diff = now - checked_at_unix;
    if diff < 60 {
        "Последняя проверка: только что".into()
    } else if diff < 3600 {
        format!("Последняя проверка: {} мин назад", diff / 60)
    } else if diff < 86_400 {
        format!("Последняя проверка: {} ч назад", diff / 3600)
    } else {
        format!("Последняя проверка: {} дн назад", diff / 86_400)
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
            "Автозапуск, обновления, ярлыки Windows, ресурсы процесса и о программе",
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

    // Card 2: Updates (GitHub Releases)
    canvas.draw_rounded_box(
        sr(lay.card_updates),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    let row_auto_upd = sr(lay.row_auto_updates);
    draw_toggle_row_shapes(
        canvas,
        dpi,
        row_auto_upd,
        core.draft_cfg.auto_check_updates,
        state.hovered == Some(ShellHitTarget::ToggleAutoUpdates),
        border_w,
    );
    canvas.draw_hline(
        s(CARD_INNER_LEFT),
        s(CARD_INNER_RIGHT),
        row_auto_upd.bottom + s(2),
        COL_DIVIDER,
    );
    match core.update_status.phase {
        UpdatePhase::Available => {
            draw_bind_button_shape(
                canvas,
                sr(lay.btn_skip_update),
                sf(4.0),
                border_w,
                true,
                false,
                state.hovered == Some(ShellHitTarget::SkipUpdate),
                state.pressed == Some(ShellHitTarget::SkipUpdate),
            );
            draw_action_button_shape(
                canvas,
                sr(lay.btn_install_update),
                sf(4.0),
                border_w,
                true,
                state.hovered == Some(ShellHitTarget::InstallUpdate),
                state.pressed == Some(ShellHitTarget::InstallUpdate),
            );
        }
        UpdatePhase::Idle | UpdatePhase::UpToDate | UpdatePhase::Error => {
            draw_bind_button_shape(
                canvas,
                sr(lay.btn_check_updates),
                sf(4.0),
                border_w,
                true,
                false,
                state.hovered == Some(ShellHitTarget::CheckUpdates),
                state.pressed == Some(ShellHitTarget::CheckUpdates),
            );
        }
        UpdatePhase::Checking => {
            draw_bind_button_shape(
                canvas,
                sr(lay.btn_check_updates),
                sf(4.0),
                border_w,
                false,
                false,
                false,
                false,
            );
        }
        UpdatePhase::Downloading | UpdatePhase::Verifying | UpdatePhase::ReadyToApply => {
            let bar = sr(lay.progress_bar_updates);
            canvas.draw_rounded_box(bar, sf(3.0), COL_SEGMENT_WELL, None);
            let bar_w = (bar.right - bar.left).max(0);
            let fill_w = if core.update_status.phase == UpdatePhase::Downloading {
                let total = core.update_status.total_bytes;
                let done = core.update_status.downloaded_bytes;
                if total > 0 && done > 0 {
                    let ratio = (done.min(total) as f64) / (total as f64);
                    ((ratio * bar_w as f64).round() as i32).clamp(s(6).min(bar_w), bar_w)
                } else if done > 0 {
                    (bar_w / 3).max(s(8)).min(bar_w)
                } else {
                    0
                }
            } else {
                bar_w
            };
            if fill_w > 0 {
                let fill_col = if core.update_status.phase == UpdatePhase::ReadyToApply {
                    COL_SUCCESS_TEXT
                } else {
                    COL_ACCENT
                };
                canvas.draw_rounded_box(
                    RECT {
                        left: bar.left,
                        top: bar.top,
                        right: bar.left + fill_w,
                        bottom: bar.bottom,
                    },
                    sf(3.0),
                    fill_col,
                    None,
                );
            }
        }
    }

    // Card 3: Shortcuts (open layout, no accordion)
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

    // Card 4: Configuration (export / import / reset)
    canvas.draw_rounded_box(
        sr(lay.card_reset),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    let exp_hovered = state.hovered == Some(ShellHitTarget::ExportConfig);
    let exp_pressed = state.pressed == Some(ShellHitTarget::ExportConfig);
    let imp_hovered = state.hovered == Some(ShellHitTarget::ImportConfig);
    let imp_pressed = state.pressed == Some(ShellHitTarget::ImportConfig);
    if exp_hovered || exp_pressed || imp_hovered || imp_pressed {
        canvas.draw_rounded_box(sr(lay.row_backup), sf(4.0), COL_CARD_ROW_HOVER, None);
    }
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_export_config),
        sf(4.0),
        border_w,
        true,
        false,
        exp_hovered,
        exp_pressed,
    );
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_import_config),
        sf(4.0),
        border_w,
        true,
        false,
        imp_hovered,
        imp_pressed,
    );

    let row_reset = sr(lay.row_reset);
    canvas.draw_hline(
        s(CARD_INNER_LEFT),
        s(CARD_INNER_RIGHT),
        row_reset.top - s(2),
        COL_DIVIDER,
    );
    let reset_hovered = state.hovered == Some(ShellHitTarget::ResetAllSettings);
    let reset_pressed = state.pressed == Some(ShellHitTarget::ResetAllSettings);
    if reset_hovered || reset_pressed {
        canvas.draw_rounded_box(row_reset, sf(4.0), COL_CARD_ROW_HOVER, None);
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

    // Card 5: Hotkey audit
    canvas.draw_rounded_box(
        sr(lay.card_hotkeys_audit),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    // Card 6: Diagnostic log viewer (in-memory ring buffer)
    let card_diag = sr(lay.card_diag);
    canvas.draw_rounded_box(
        card_diag,
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (btn, target) in [
        (lay.btn_diag_refresh, ShellHitTarget::RefreshDiagLogs),
        (lay.btn_diag_copy, ShellHitTarget::CopyDiagLogs),
        (lay.btn_diag_clear, ShellHitTarget::ClearDiagLogs),
    ] {
        draw_bind_button_shape(
            canvas,
            sr(btn),
            sf(4.0),
            border_w,
            true,
            false,
            state.hovered == Some(target),
            state.pressed == Some(target),
        );
    }
    canvas.draw_hline(
        s(CARD_INNER_LEFT),
        s(CARD_INNER_RIGHT),
        card_diag.top + s(36),
        COL_DIVIDER,
    );

    // Card 7: About (version + links)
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

    let card_auto = sr(lay.card_autostart);
    let sec_rect = |card: RECT, left_px: i32, right_px: i32| RECT {
        left: s(left_px),
        top: card.top - s(20),
        right: s(right_px),
        bottom: card.top - s(4),
    };

    // Section 1: Autostart
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sec_rect(card_auto, CONTENT_LEFT, CONTENT_RIGHT),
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

    // Section 2: Updates
    let card_upd = sr(lay.card_updates);
    let upd = &core.update_status;
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sec_rect(card_upd, CONTENT_LEFT, 520),
        "Обновления",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let (upd_badge, upd_badge_col): (String, COLORREF) = match upd.phase {
        UpdatePhase::Idle => (format!("v{}", env!("CARGO_PKG_VERSION")), COL_TEXT_MUTED),
        UpdatePhase::Checking => ("Проверка…".into(), COL_ACCENT),
        UpdatePhase::UpToDate => ("Актуальная версия".into(), COL_SUCCESS_TEXT),
        UpdatePhase::Available => (format!("Доступна v{}", upd.available_version), COL_SUCCESS_TEXT),
        UpdatePhase::Downloading => ("Загрузка…".into(), COL_ACCENT),
        UpdatePhase::Verifying => ("Проверка SHA-256…".into(), COL_ACCENT),
        UpdatePhase::ReadyToApply => ("Установка…".into(), COL_SUCCESS_TEXT),
        UpdatePhase::Error => ("Ошибка обновления".into(), COL_ERROR_TEXT),
    };
    draw_text_line(
        mem_dc,
        state.fonts.small,
        upd_badge_col,
        sec_rect(card_upd, 520, CONTENT_RIGHT),
        &upd_badge,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let row_auto_upd = sr(lay.row_auto_updates);
    draw_text_line(
        mem_dc,
        state.fonts.body,
        if core.draft_cfg.auto_check_updates {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_auto_upd.top,
            right: row_auto_upd.right - s(54),
            bottom: row_auto_upd.bottom,
        },
        "Проверять обновления раз в сутки (GitHub)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let last_check = core.draft_cfg.last_update_check_unix.max(upd.checked_at_unix);
    let btn_chk = sr(lay.btn_check_updates);
    let btn_skip = sr(lay.btn_skip_update);
    let btn_inst = sr(lay.btn_install_update);

    let (title_line, title_col, sub_line, sub_col, text_right) = match upd.phase {
        UpdatePhase::Idle | UpdatePhase::UpToDate => (
            if upd.phase == UpdatePhase::UpToDate {
                format!("Установлена актуальная версия v{}", env!("CARGO_PKG_VERSION"))
            } else {
                format!("Текущая версия: v{}", env!("CARGO_PKG_VERSION"))
            },
            COL_TEXT_PRIMARY,
            format_last_check_relative(last_check),
            COL_TEXT_MUTED,
            btn_chk.left - s(12),
        ),
        UpdatePhase::Checking => (
            "Поиск нового релиза на GitHub...".into(),
            COL_TEXT_PRIMARY,
            "Учитываются только стабильные релизы aidsoul/easilith".into(),
            COL_TEXT_MUTED,
            btn_chk.left - s(12),
        ),
        UpdatePhase::Available => {
            let size_label = if upd.exe_size > 0 {
                format!(" · {}", SharedSettingsCore::format_size_bytes(upd.exe_size, false))
            } else {
                String::new()
            };
            let sha_label = if upd.has_sha256 {
                " · SHA-256"
            } else {
                ""
            };
            let date_part = upd
                .published_at
                .split('T')
                .next()
                .filter(|d| !d.is_empty())
                .map(|d| format!(" · {}", d))
                .unwrap_or_default();
            let exe_part = if !upd.exe_name.is_empty() {
                upd.exe_name.as_str()
            } else {
                "easilith.exe"
            };
            (
                format!("Доступна v{}{}", upd.available_version, size_label),
                COL_TEXT_PRIMARY,
                format!("{}{}{}", exe_part, sha_label, date_part),
                COL_TEXT_SECONDARY,
                btn_skip.left - s(12),
            )
        }
        UpdatePhase::Downloading => {
            let pct = if upd.total_bytes > 0 {
                ((upd.downloaded_bytes.min(upd.total_bytes) * 100) / upd.total_bytes).min(100)
            } else {
                0
            };
            let progress_sub = if upd.total_bytes > 0 {
                format!(
                    "{} из {} ({}%)",
                    SharedSettingsCore::format_size_bytes(upd.downloaded_bytes, false),
                    SharedSettingsCore::format_size_bytes(upd.total_bytes, false),
                    pct
                )
            } else {
                SharedSettingsCore::format_size_bytes(upd.downloaded_bytes, false)
            };
            (
                format!("Загрузка обновления v{}...", upd.available_version),
                COL_TEXT_PRIMARY,
                progress_sub,
                COL_TEXT_SECONDARY,
                s(CARD_INNER_RIGHT),
            )
        }
        UpdatePhase::Verifying => (
            format!("Проверка файла v{}...", upd.available_version),
            COL_TEXT_PRIMARY,
            if upd.has_sha256 {
                "Проверка контрольной суммы SHA-256 и заголовка PE64".into()
            } else {
                "Проверка заголовка PE64".into()
            },
            COL_TEXT_SECONDARY,
            s(CARD_INNER_RIGHT),
        ),
        UpdatePhase::ReadyToApply => (
            format!("Обновление v{} готово", upd.available_version),
            COL_SUCCESS_TEXT,
            "Перезапуск Easilith и замена исполняемого файла...".into(),
            COL_TEXT_SECONDARY,
            s(CARD_INNER_RIGHT),
        ),
        UpdatePhase::Error => (
            "Не удалось выполнить обновление".into(),
            COL_ERROR_TEXT,
            if upd.error.is_empty() {
                "Проверьте подключение к сети и попробуйте снова.".into()
            } else {
                upd.error.clone()
            },
            COL_TEXT_MUTED,
            btn_chk.left - s(12),
        ),
    };

    let info_top = row_auto_upd.bottom + s(4);
    draw_text_line(
        mem_dc,
        state.fonts.body,
        title_col,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: info_top,
            right: text_right,
            bottom: info_top + s(19),
        },
        &title_line,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        state.fonts.small,
        sub_col,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: info_top + s(19),
            right: text_right,
            bottom: info_top + s(37),
        },
        &sub_line,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    match upd.phase {
        UpdatePhase::Available => {
            let link_active = state.hovered == Some(ShellHitTarget::OpenReleaseNotes)
                || state.pressed == Some(ShellHitTarget::OpenReleaseNotes);
            draw_text_line(
                mem_dc,
                if link_active {
                    state.fonts.small_underline
                } else {
                    state.fonts.small
                },
                if link_active {
                    COL_ACCENT_HOVER
                } else {
                    COL_ACCENT
                },
                sr(lay.link_release_notes),
                "Страница релиза →",
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            let skip_active = state.hovered == Some(ShellHitTarget::SkipUpdate)
                || state.pressed == Some(ShellHitTarget::SkipUpdate);
            draw_text_line(
                mem_dc,
                state.fonts.small,
                if skip_active {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_SECONDARY
                },
                btn_skip,
                "Пропустить",
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            draw_text_line(
                mem_dc,
                state.fonts.small,
                COL_TEXT_PRIMARY,
                btn_inst,
                "Обновить",
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        UpdatePhase::Idle | UpdatePhase::UpToDate | UpdatePhase::Error => {
            let chk_active = state.hovered == Some(ShellHitTarget::CheckUpdates)
                || state.pressed == Some(ShellHitTarget::CheckUpdates);
            let chk_label = if upd.phase == UpdatePhase::Error {
                "Повторить"
            } else {
                "Проверить"
            };
            draw_text_line(
                mem_dc,
                state.fonts.small,
                if chk_active {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_SECONDARY
                },
                btn_chk,
                chk_label,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        UpdatePhase::Checking => {
            draw_text_line(
                mem_dc,
                state.fonts.small,
                COL_TEXT_DIM,
                btn_chk,
                "Проверка…",
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        UpdatePhase::Downloading | UpdatePhase::Verifying | UpdatePhase::ReadyToApply => {}
    }

    // Section 3: Shortcuts
    let card_sc = sr(lay.card_shortcuts);
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sec_rect(card_sc, CONTENT_LEFT, CONTENT_RIGHT),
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

    // Section 4: Process Resources (always open, live-updated while System page is open)
    let card_res = sr(lay.card_resources);
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sec_rect(card_res, CONTENT_LEFT, 480),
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
        sec_rect(card_res, 480, CONTENT_RIGHT),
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

    // Section 5: Configuration (export / import / reset)
    let card_cfg = sr(lay.card_reset);
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sec_rect(card_cfg, CONTENT_LEFT, CONTENT_RIGHT),
        "Конфигурация",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let row_backup = sr(lay.row_backup);
    let btn_exp = sr(lay.btn_export_config);
    let btn_imp = sr(lay.btn_import_config);
    let exp_active = state.hovered == Some(ShellHitTarget::ExportConfig)
        || state.pressed == Some(ShellHitTarget::ExportConfig);
    let imp_active = state.hovered == Some(ShellHitTarget::ImportConfig)
        || state.pressed == Some(ShellHitTarget::ImportConfig);
    draw_text_line(
        mem_dc,
        state.fonts.body,
        if exp_active || imp_active {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_backup.top + s(3),
            right: btn_exp.left - s(12),
            bottom: row_backup.top + s(22),
        },
        "Резервная копия config.toml",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        state.fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_backup.top + s(23),
            right: btn_exp.left - s(12),
            bottom: row_backup.bottom - s(2),
        },
        "Перенос и восстановление настроек (с проверкой TOML)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        state.fonts.small,
        if exp_active {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_exp,
        "Экспорт...",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        state.fonts.small,
        if imp_active {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_imp,
        "Импорт...",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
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

    // Section 6: Hotkey audit
    let hotkey_issues = core.merged_hotkey_issues();
    let card_hk = sr(lay.card_hotkeys_audit);
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sec_rect(card_hk, CONTENT_LEFT, 560),
        "Проверка горячих клавиш",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let hk_badge = if hotkey_issues.is_empty() {
        "Ошибок нет".to_string()
    } else {
        format!("Замечаний: {}", hotkey_issues.len())
    };
    draw_text_line(
        mem_dc,
        state.fonts.small,
        if hotkey_issues.is_empty() {
            COL_SUCCESS_TEXT
        } else {
            COL_ERROR_TEXT
        },
        sec_rect(card_hk, 560, CONTENT_RIGHT),
        &hk_badge,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    if hotkey_issues.is_empty() {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_SUCCESS_TEXT,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: card_hk.top,
                right: s(CARD_INNER_RIGHT),
                bottom: card_hk.bottom,
            },
            "Дубликатов, битых записей в config.toml и конфликтов с ОС не обнаружено.",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        let max_show = 4usize;
        for (idx, issue) in hotkey_issues.iter().take(max_show).enumerate() {
            let line_top = card_hk.top + s(10 + idx as i32 * 22);
            draw_text_line(
                mem_dc,
                state.fonts.small,
                COL_TEXT_SECONDARY,
                RECT {
                    left: s(CARD_INNER_LEFT),
                    top: line_top,
                    right: s(CARD_INNER_RIGHT),
                    bottom: line_top + s(20),
                },
                issue,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
        if hotkey_issues.len() > max_show {
            let more = format!("…и ещё {} замечан.", hotkey_issues.len() - max_show);
            draw_text_line(
                mem_dc,
                state.fonts.small,
                COL_TEXT_MUTED,
                RECT {
                    left: s(CARD_INNER_LEFT),
                    top: card_hk.bottom - s(20),
                    right: s(CARD_INNER_RIGHT),
                    bottom: card_hk.bottom - s(4),
                },
                &more,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }

    // Section 7: In-memory diagnostic log viewer
    let diag_entries = core.merged_diag_logs();
    let card_diag = sr(lay.card_diag);
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sec_rect(card_diag, CONTENT_LEFT, 560),
        "Журнал диагностики (в памяти)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        state.fonts.small,
        COL_TEXT_MUTED,
        sec_rect(card_diag, 560, CONTENT_RIGHT),
        "0 байт записи на диск",
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let diag_summary = if diag_entries.is_empty() {
        "Записей: 0".to_string()
    } else {
        format!("Записей: {} (до 64)", diag_entries.len())
    };
    draw_text_line(
        mem_dc,
        state.fonts.small,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: card_diag.top + s(6),
            right: sr(lay.btn_diag_refresh).left - s(8),
            bottom: card_diag.top + s(30),
        },
        &diag_summary,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (btn, target, label) in [
        (lay.btn_diag_refresh, ShellHitTarget::RefreshDiagLogs, "Обновить"),
        (lay.btn_diag_copy, ShellHitTarget::CopyDiagLogs, "Копировать"),
        (lay.btn_diag_clear, ShellHitTarget::ClearDiagLogs, "Очистить"),
    ] {
        let active = state.hovered == Some(target) || state.pressed == Some(target);
        draw_text_line(
            mem_dc,
            state.fonts.small,
            if active {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            },
            sr(btn),
            label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    if diag_entries.is_empty() {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: card_diag.top + s(44),
                right: s(CARD_INNER_RIGHT),
                bottom: card_diag.bottom - s(10),
            },
            "Ошибок и предупреждений в текущем сеансе не зафиксировано.",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        let visible_start = diag_entries.len().saturating_sub(4);
        for (idx, entry) in diag_entries[visible_start..].iter().rev().enumerate() {
            let line_top = card_diag.top + s(44 + idx as i32 * 24);
            let line_col = if entry.level == "ERROR" {
                COL_ERROR_TEXT
            } else {
                COL_TEXT_SECONDARY
            };
            let clean_msg = entry.message.replace(['\r', '\n'], " ");
            let line = format!("[{}][{}] {}", entry.level, entry.component, clean_msg);
            draw_text_line(
                mem_dc,
                state.fonts.small,
                line_col,
                RECT {
                    left: s(CARD_INNER_LEFT),
                    top: line_top,
                    right: s(CARD_INNER_RIGHT),
                    bottom: line_top + s(21),
                },
                &line,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }

    // Section 8: About
    let card_about = sr(lay.card_about);
    draw_text_line(
        mem_dc,
        state.fonts.section,
        COL_TEXT_SECONDARY,
        sec_rect(card_about, CONTENT_LEFT, CONTENT_RIGHT),
        "О программе",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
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

struct ComUninitGuard(bool);
impl Drop for ComUninitGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Opens a native Windows Save File dialog filtered to `*.toml` for exporting `config.toml`.
/// Callers MUST NOT hold any `RefCell` borrow across this modal dialog call.
pub(in crate::settings_ui) fn pick_toml_save_dialog(owner: HWND) -> Option<std::path::PathBuf> {
    unsafe {
        let hr_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let _com_guard = ComUninitGuard(hr_init.is_ok());

        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST)
            .ok()?;

        let filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("Конфигурация TOML (*.toml)"),
                pszSpec: w!("*.toml"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("Все файлы (*.*)"),
                pszSpec: w!("*.*"),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);
        let _ = dialog.SetFileTypeIndex(1);
        let _ = dialog.SetDefaultExtension(w!("toml"));
        let _ = dialog.SetFileName(w!("easilith-backup.toml"));

        if dialog.Show(owner).is_err() {
            return None;
        }

        let item: IShellItem = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        path_str
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
    }
}

/// Opens a native Windows Open File dialog filtered to `*.toml` for importing `config.toml`.
/// Callers MUST NOT hold any `RefCell` borrow across this modal dialog call.
pub(in crate::settings_ui) fn pick_toml_open_dialog(owner: HWND) -> Option<std::path::PathBuf> {
    unsafe {
        let hr_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let _com_guard = ComUninitGuard(hr_init.is_ok());

        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM)
            .ok()?;

        let filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("Конфигурация TOML (*.toml)"),
                pszSpec: w!("*.toml"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("Все файлы (*.*)"),
                pszSpec: w!("*.*"),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);
        let _ = dialog.SetFileTypeIndex(1);

        if dialog.Show(owner).is_err() {
            return None;
        }

        let item: IShellItem = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        path_str
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
    }
}
