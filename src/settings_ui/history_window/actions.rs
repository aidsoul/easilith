use super::*;

pub(super) unsafe fn handle_history_click(
    hwnd: HWND,
    state: &mut HistoryWindowState,
    target: HistoryHitTarget,
) {
    match target {
        HistoryHitTarget::SearchBox => {
            state.history.search_focused = true;
        }
        HistoryHitTarget::SearchClear => {
            state.history.search_query.clear();
            state.history.search_focused = true;
            state.history.rebuild_filter();
        }
        HistoryHitTarget::Refresh => {
            state.reload_from_disk();
            state.set_status(hwnd, StatusKind::Notice, "Список скриншотов обновлён.");
        }
        HistoryHitTarget::OpenFolder => {
            let dir = state.cfg.effective_screenshots_dir();
            open_folder_in_explorer(&dir);
        }
        HistoryHitTarget::CardOpen(idx) => {
            if let Some(entry) = state.history.all_entries.get(idx) {
                crate::image_viewer::spawn_viewer_or_default(entry.path.clone(), &state.cfg);
            }
        }
        HistoryHitTarget::CardEdit(idx) => {
            state.cfg.enable_image_editor_module =
                AppConfig::load_or_default("config.toml").enable_image_editor_module;
            if state.cfg.enable_image_editor_module {
                if let Some(entry) = state.history.all_entries.get(idx) {
                    crate::screenshots::spawn_editor_for_file(
                        entry.path.clone(),
                        state.cfg.clone(),
                    );
                }
            } else {
                state.set_status(
                    hwnd,
                    StatusKind::Notice,
                    "Модуль «Редактор изображений» отключён в настройках.",
                );
            }
        }
        HistoryHitTarget::CardCopy(idx) => {
            if let Some(path) = state
                .history
                .all_entries
                .get(idx)
                .map(|e| e.path.clone())
            {
                if copy_screenshot_file_to_clipboard(&path) {
                    state.set_status(
                        hwnd,
                        StatusKind::Notice,
                        "Скриншот скопирован в буфер обмена.",
                    );
                } else {
                    state.set_status(
                        hwnd,
                        StatusKind::Error,
                        "Не удалось скопировать скриншот.",
                    );
                }
            }
        }
        HistoryHitTarget::CardReveal(idx) => {
            if let Some(entry) = state.history.all_entries.get(idx) {
                reveal_in_explorer(&entry.path);
            }
        }
        HistoryHitTarget::Scrollbar
        | HistoryHitTarget::CardDelete(_)
        | HistoryHitTarget::BulkDelete => {}
    }
}

pub(super) unsafe fn apply_history_delete_outcome(
    hwnd: HWND,
    state: &mut HistoryWindowState,
    outcome: DeleteScreenshotOutcome,
) {
    match outcome {
        DeleteScreenshotOutcome::MovedToRecycleBin => {
            state.reload_from_disk();
            state.set_status(hwnd, StatusKind::Notice, "Скриншот перемещён в Корзину.");
        }
        DeleteScreenshotOutcome::DeletedPermanently => {
            state.reload_from_disk();
            state.set_status(hwnd, StatusKind::Notice, "Скриншот удалён безвозвратно.");
        }
        DeleteScreenshotOutcome::Canceled => {}
        DeleteScreenshotOutcome::NotAllowed => {
            state.set_status(
                hwnd,
                StatusKind::Error,
                "Удаление доступно только для папки скриншотов.",
            );
        }
        DeleteScreenshotOutcome::Failed => {
            state.set_status(hwnd, StatusKind::Error, "Не удалось удалить файл.");
        }
    }
}

pub(super) unsafe fn apply_history_bulk_delete_outcome(
    hwnd: HWND,
    state: &mut HistoryWindowState,
    outcome: BulkDeleteOutcome,
) {
    let total_deleted = outcome.deleted_recycle + outcome.deleted_permanent;
    if total_deleted > 0 {
        for p in &outcome.deleted_paths {
            state.selected_paths.remove(p);
        }
        state.reload_from_disk();
    }
    if total_deleted > 0 && outcome.failed == 0 {
        if outcome.deleted_permanent > 0 && outcome.deleted_recycle > 0 {
            state.set_status(
                hwnd,
                StatusKind::Notice,
                format!(
                    "В Корзину: {}, удалено навсегда: {}.",
                    outcome.deleted_recycle, outcome.deleted_permanent
                ),
            );
        } else if outcome.deleted_permanent > 0 {
            state.set_status(
                hwnd,
                StatusKind::Notice,
                format!("Удалено навсегда: {}.", outcome.deleted_permanent),
            );
        } else {
            state.set_status(
                hwnd,
                StatusKind::Notice,
                format!("Перемещено в Корзину: {}.", outcome.deleted_recycle),
            );
        }
    } else if total_deleted > 0 && outcome.failed > 0 {
        state.set_status(
            hwnd,
            StatusKind::Notice,
            format!("Удалено: {}, ошибок: {}.", total_deleted, outcome.failed),
        );
    } else if outcome.failed > 0 && !outcome.canceled {
        state.set_status(hwnd, StatusKind::Error, "Не удалось удалить выбранные файлы.");
    }
}

pub(super) unsafe fn show_history_context_menu(hwnd: HWND, path: PathBuf, client_x: i32, client_y: i32) {
    let Ok(hmenu) = CreatePopupMenu() else {
        return;
    };
    let (editor_enabled, multi_count) = {
        let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;
        if fresh_ptr.is_null() {
            (false, 0usize)
        } else {
            let st = &*fresh_ptr;
            let mc = if st.selected_paths.contains(&path) && st.selected_paths.len() > 1 {
                st.selected_paths.len()
            } else {
                0
            };
            (st.cfg.enable_image_editor_module, mc)
        }
    };
    let _ = AppendMenuW(hmenu, MF_STRING, 1, w!("Просмотр"));
    if editor_enabled {
        let _ = AppendMenuW(hmenu, MF_STRING, 2, w!("Открыть в редакторе"));
    }
    let _ = AppendMenuW(hmenu, MF_STRING, 3, w!("Открыть внешним приложением"));
    let _ = AppendMenuW(hmenu, MF_STRING, 4, w!("Копировать в буфер обмена"));
    let _ = AppendMenuW(hmenu, MF_STRING, 7, w!("Закрепить на экране"));
    let _ = AppendMenuW(hmenu, MF_STRING, 5, w!("Показать в Проводнике"));
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    if multi_count > 1 {
        let label = to_wide(&format!("Удалить выбранные ({}) в Корзину", multi_count));
        let _ = AppendMenuW(hmenu, MF_STRING, 8, PCWSTR(label.as_ptr()));
    } else {
        let _ = AppendMenuW(hmenu, MF_STRING, 6, w!("Удалить в Корзину"));
    }

    let mut pt = POINT {
        x: client_x,
        y: client_y,
    };
    let _ = ClientToScreen(hwnd, &mut pt);
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        hmenu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(hmenu);

    let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;
    if fresh_ptr.is_null() {
        return;
    }
    if cmd.0 == 6 {
        let root_dir = (&*fresh_ptr).cfg.effective_screenshots_dir();
        let outcome = delete_screenshot_with_fallback(hwnd, &root_dir, &path);
        let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;
        if !fresh_ptr.is_null() {
            apply_history_delete_outcome(hwnd, &mut *fresh_ptr, outcome);
        }
        return;
    }
    if cmd.0 == 8 {
        let (root_dir, paths) = {
            let st = &*fresh_ptr;
            (st.cfg.effective_screenshots_dir(), st.selected_existing_paths())
        };
        let outcome = delete_screenshots_bulk_with_fallback(hwnd, &root_dir, &paths);
        let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;
        if !fresh_ptr.is_null() {
            apply_history_bulk_delete_outcome(hwnd, &mut *fresh_ptr, outcome);
        }
        return;
    }

    let state = &mut *fresh_ptr;

    match cmd.0 {
        1 => crate::image_viewer::spawn_viewer_or_default(path, &state.cfg),
        2 => {
            if state.cfg.enable_image_editor_module {
                crate::screenshots::spawn_editor_for_file(path, state.cfg.clone());
            }
        }
        3 => open_screenshot_default(&path),
        4 => {
            if copy_screenshot_file_to_clipboard(&path) {
                state.set_status(
                    hwnd,
                    StatusKind::Notice,
                    "Скриншот скопирован в буфер обмена.",
                );
            } else {
                state.set_status(hwnd, StatusKind::Error, "Не удалось скопировать скриншот.");
            }
        }
        5 => reveal_in_explorer(&path),
        7 => crate::screenshots::spawn_pin_for_file(path),
        _ => {}
    }
}

