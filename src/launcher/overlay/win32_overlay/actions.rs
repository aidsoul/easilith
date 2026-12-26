use super::*;

pub(super) fn format_copy_preview(val: &str) -> String {
    let mut preview = String::with_capacity(64);
    let mut count = 0usize;
    for ch in val.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            for sub in [' ', '↵', ' '] {
                if count >= 60 {
                    break;
                }
                preview.push(sub);
                count += 1;
            }
        } else {
            preview.push(ch);
            count += 1;
        }
        if count >= 60 {
            break;
        }
    }
    preview
}

pub(super) unsafe fn execute_selected(hwnd: HWND, cell: &RefCell<OverlayState>, mode: LaunchMode) {
    let (item, query_snapshot) = {
        let state = cell.borrow();
        let Some(item) = state.results.get(state.selected_idx).cloned() else {
            return;
        };
        (item, state.query.clone())
    };

    if item.kind == ItemKind::Action {
        let target_opt = {
            let mut state = cell.borrow_mut();
            state.action_target.take()
        };
        let Some(target) = target_opt else {
            {
                let mut state = cell.borrow_mut();
                state.refresh_results();
            }
            resize_to_content(hwnd, cell);
            return;
        };
        if item.path_orig == "act::clip_del" {
            {
                let mut state = cell.borrow_mut();
                let store_opt = state
                    .clipboard_store
                    .read()
                    .ok()
                    .and_then(|g| g.clone());
                if let Some(store) = store_opt {
                    if store.remove_by_key(&target.path_key) {
                        state.status_notice =
                            Some("Запись удалена из истории буфера".to_string());
                    }
                }
                state.refresh_results();
            }
            resize_to_content(hwnd, cell);
            return;
        }
        let mapped_mode = match item.path_orig.as_str() {
            "act::open" => LaunchMode::Normal,
            "act::folder" => LaunchMode::OpenContainingFolder,
            "act::terminal" => LaunchMode::OpenInTerminal,
            "act::copy" => LaunchMode::CopyPath,
            "act::admin" => LaunchMode::RunAsAdmin,
            "act::kill" => LaunchMode::KillProcess,
            "act::browse" => LaunchMode::BrowseFolder,
            "act::forget" => LaunchMode::ResetFrecency,
            _ => LaunchMode::Normal,
        };
        execute_item(hwnd, cell, target, mapped_mode, query_snapshot);
        return;
    }

    execute_item(hwnd, cell, item, mode, query_snapshot);
}

unsafe fn execute_item(
    hwnd: HWND,
    cell: &RefCell<OverlayState>,
    item: SearchResult,
    mode: LaunchMode,
    query_snapshot: String,
) {
    if mode == LaunchMode::CopyPath {
        if item.path_orig.is_empty() {
            return;
        }
        let ok = copy_text_to_clipboard(hwnd, &item.path_orig);
        {
            let mut state = cell.borrow_mut();
            state.status_notice = Some(if ok {
                format!("Скопировано: {}", format_copy_preview(&item.path_orig))
            } else {
                "Не удалось скопировать в буфер обмена".to_string()
            });
            state.refresh_results();
        }
        resize_to_content(hwnd, cell);
        return;
    }

    if mode == LaunchMode::BrowseFolder {
        if item.kind == ItemKind::Folder && !item.path_orig.is_empty() {
            {
                let mut state = cell.borrow_mut();
                state.query = path_browser::folder_to_browse_query(&item.path_orig);
                state.caret_char = state.query.chars().count();
                state.sel_anchor = None;
                state.query_scroll_x = 0;
                state.help_mode = false;
                state.action_target = None;
                state.history_cursor = None;
                state.status_notice = None;
                state.selected_idx = 0;
                state.refresh_results();
            }
            resize_to_content(hwnd, cell);
        }
        return;
    }

    if mode == LaunchMode::ResetFrecency {
        if matches!(
            item.kind,
            ItemKind::File | ItemKind::Folder | ItemKind::DesktopApp | ItemKind::UwpApp
        ) {
            {
                let mut state = cell.borrow_mut();
                let reset_ok = state
                    .ram_index
                    .write()
                    .ok()
                    .is_some_and(|mut g| g.reset_frecency_in_ram(&item.path_key));
                state.db_worker.try_send(LauncherDbCmd::ResetFrecency {
                    path_key: item.path_key.clone(),
                });
                state.status_notice = Some(if reset_ok {
                    format!("Рейтинг «{}» сброшен", item.name_orig)
                } else {
                    "Элемент не найден в статистике выдачи".to_string()
                });
                state.refresh_results();
            }
            resize_to_content(hwnd, cell);
        }
        return;
    }

    if mode == LaunchMode::OpenInTerminal {
        let dir_opt: Option<String> = match item.kind {
            ItemKind::Folder => Some(item.path_orig.clone()),
            ItemKind::File | ItemKind::DesktopApp | ItemKind::OpenWindow
                if !item.path_orig.is_empty() =>
            {
                Path::new(&item.path_orig)
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
            }
            _ => None,
        };
        if let Some(dir) = dir_opt {
            if !dir.is_empty() && Path::new(&dir).is_dir() && open_in_terminal(&dir) {
                {
                    let mut state = cell.borrow_mut();
                    state.push_query_history(&query_snapshot);
                }
                hide_and_drop(hwnd, cell);
                return;
            }
        }
        {
            let mut state = cell.borrow_mut();
            state.status_notice =
                Some("Не удалось открыть терминал для выбранного элемента".to_string());
            state.refresh_results();
        }
        resize_to_content(hwnd, cell);
        return;
    }

    if item.kind == ItemKind::UwpApp && mode == LaunchMode::OpenContainingFolder {
        {
            let mut state = cell.borrow_mut();
            state.status_notice = Some("UWP-приложение не имеет папки на диске".to_string());
            state.refresh_results();
        }
        resize_to_content(hwnd, cell);
        return;
    }

    match item.kind {
        ItemKind::HelpPrefix => {
            {
                let mut state = cell.borrow_mut();
                state.query = item.path_orig;
                state.caret_char = state.query.chars().count();
                state.sel_anchor = None;
                state.query_scroll_x = 0;
                state.help_mode = false;
                state.action_target = None;
                state.history_cursor = None;
                state.status_notice = None;
                state.selected_idx = 0;
                state.refresh_results();
            }
            resize_to_content(hwnd, cell);
            return;
        }
        ItemKind::Action => return,
        ItemKind::Calculator | ItemKind::Color | ItemKind::Snippet | ItemKind::Clipboard => {
            if item.path_orig.is_empty() {
                return;
            }
            if copy_text_to_clipboard(hwnd, &item.path_orig) {
                {
                    let mut state = cell.borrow_mut();
                    state.push_query_history(&query_snapshot);
                }
                hide_and_drop(hwnd, cell);
            } else {
                {
                    let mut state = cell.borrow_mut();
                    state.status_notice =
                        Some("Не удалось скопировать результат в буфер обмена".to_string());
                }
                resize_to_content(hwnd, cell);
            }
            return;
        }
        ItemKind::Command => {
            if item.path_orig == "kill_hint" {
                {
                    let mut state = cell.borrow_mut();
                    state.query = "> kill ".to_string();
                    state.caret_char = state.query.chars().count();
                    state.sel_anchor = None;
                    state.query_scroll_x = 0;
                    state.help_mode = false;
                    state.action_target = None;
                    state.history_cursor = None;
                    state.status_notice = None;
                    state.selected_idx = 0;
                    state.refresh_results();
                }
                resize_to_content(hwnd, cell);
                return;
            }
            if let Some(raw_cmd) = item.path_orig.strip_prefix("alias_exec::") {
                let (exe, args) = commands::split_alias_command(raw_cmd);
                let launched = !exe.is_empty() && shell_execute_path(exe, Some("open"), args);
                if launched {
                    {
                        let mut state = cell.borrow_mut();
                        state.push_query_history(&query_snapshot);
                    }
                    hide_and_drop(hwnd, cell);
                } else {
                    {
                        let mut state = cell.borrow_mut();
                        state.status_notice =
                            Some("Не удалось выполнить команду алиаса".to_string());
                    }
                    resize_to_content(hwnd, cell);
                }
                return;
            }
            {
                let mut state = cell.borrow_mut();
                state.push_query_history(&query_snapshot);
            }
            hide_and_drop(hwnd, cell);
            let _ = commands::execute_system_command(&item.path_orig);
            return;
        }
        ItemKind::Url | ItemKind::Bookmark => {
            let launched = shell_execute_path(&item.path_orig, Some("open"), None);
            if launched {
                {
                    let mut state = cell.borrow_mut();
                    state.push_query_history(&query_snapshot);
                }
                hide_and_drop(hwnd, cell);
            } else {
                {
                    let mut state = cell.borrow_mut();
                    state.status_notice = Some("Не удалось открыть ссылку".to_string());
                }
                resize_to_content(hwnd, cell);
            }
            return;
        }
        ItemKind::OpenWindow => {
            match mode {
                LaunchMode::OpenContainingFolder => {
                    if !item.path_orig.is_empty() && Path::new(&item.path_orig).exists() {
                        if open_and_select_in_explorer(&item.path_orig) {
                            {
                                let mut state = cell.borrow_mut();
                                state.push_query_history(&query_snapshot);
                            }
                            hide_and_drop(hwnd, cell);
                            return;
                        }
                    }
                    {
                        let mut state = cell.borrow_mut();
                        state.status_notice =
                            Some("Не удалось определить расположение процесса".to_string());
                    }
                    resize_to_content(hwnd, cell);
                    return;
                }
                LaunchMode::RunAsAdmin => {
                    if !item.path_orig.is_empty() && Path::new(&item.path_orig).exists() {
                        if shell_execute_path(&item.path_orig, Some("runas"), None) {
                            {
                                let mut state = cell.borrow_mut();
                                state.push_query_history(&query_snapshot);
                            }
                            hide_and_drop(hwnd, cell);
                            return;
                        }
                    }
                    {
                        let mut state = cell.borrow_mut();
                        state.status_notice =
                            Some("Не удалось запустить процесс от имени администратора".to_string());
                    }
                    resize_to_content(hwnd, cell);
                    return;
                }
                LaunchMode::KillProcess => {
                    let res = commands::execute_kill_window_process(item.window_hwnd);
                    let refreshed = collect_open_windows(hwnd.0 as isize);
                    {
                        let mut state = cell.borrow_mut();
                        state.open_windows = refreshed;
                        state.status_notice = Some(match res {
                            Ok(exe) => format!("Завершение процесса {}...", exe),
                            Err(msg) => msg.to_string(),
                        });
                        state.refresh_results();
                    }
                    resize_to_content(hwnd, cell);
                    return;
                }
                _ => {}
            }

            let target_alive = item.window_hwnd != 0
                && IsWindow(HWND(item.window_hwnd as *mut _)).as_bool();
            if !target_alive {
                let refreshed = collect_open_windows(hwnd.0 as isize);
                {
                    let mut state = cell.borrow_mut();
                    state.open_windows = refreshed;
                    state.refresh_results();
                    state.status_notice = Some("Окно уже закрыто".to_string());
                }
                resize_to_content(hwnd, cell);
                return;
            }
            {
                let mut state = cell.borrow_mut();
                state.push_query_history(&query_snapshot);
            }
            hide_and_drop(hwnd, cell);
            let _ = activate_open_window(item.window_hwnd);
            return;
        }
        ItemKind::UwpApp => {
            let launched = launch_uwp_app(&item.path_orig);
            if launched {
                {
                    let mut state = cell.borrow_mut();
                    record_successful_launch(&state, &item.path_key, &query_snapshot);
                    state.push_query_history(&query_snapshot);
                }
                hide_and_drop(hwnd, cell);
            } else {
                {
                    let mut state = cell.borrow_mut();
                    state.status_notice =
                        Some("Не удалось запустить UWP-приложение".to_string());
                }
                resize_to_content(hwnd, cell);
            }
            return;
        }
        ItemKind::File | ItemKind::Folder | ItemKind::DesktopApp => {}
    }

    if item.kind == ItemKind::DesktopApp && mode == LaunchMode::KillProcess {
        let lower_path = item.path_orig.to_ascii_lowercase();
        let target_exe = if lower_path.ends_with(".exe") {
            Path::new(&item.path_orig)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
        } else if lower_path.ends_with(".lnk") {
            crate::launcher::crawler::read_lnk_target_no_resolve(Path::new(&item.path_orig))
                .and_then(|t| {
                    if t.to_ascii_lowercase().ends_with(".exe") {
                        Path::new(&t)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                    } else {
                        None
                    }
                })
        } else {
            None
        };

        let notice = match target_exe {
            Some(exe) => match commands::execute_system_command(&format!("kill::{}", exe)) {
                Ok(()) => format!("Завершение процесса {}...", exe),
                Err(msg) => msg.to_string(),
            },
            None => "Не удалось определить .exe для завершения".to_string(),
        };
        {
            let mut state = cell.borrow_mut();
            state.status_notice = Some(notice);
            state.refresh_results();
        }
        resize_to_content(hwnd, cell);
        return;
    }

    // Lazy cleanup: verify file/folder still exists on disk before launching.
    if !Path::new(&item.path_orig).exists() {
        {
            let mut state = cell.borrow_mut();
            if let Ok(mut guard) = state.ram_index.write() {
                guard.remove_path_or_subtree(&item.path_key);
            }
            state.db_worker.try_send(LauncherDbCmd::RemoveSubtree {
                path_key: item.path_key,
            });
            state.refresh_results();
            state.status_notice = Some("Файл не найден — удалён из индекса".to_string());
        }
        resize_to_content(hwnd, cell);
        return;
    }

    let launched = match mode {
        LaunchMode::OpenContainingFolder => open_and_select_in_explorer(&item.path_orig),
        LaunchMode::RunAsAdmin => shell_execute_path(&item.path_orig, Some("runas"), None),
        _ => shell_execute_path(&item.path_orig, Some("open"), None),
    };

    if launched {
        {
            let mut state = cell.borrow_mut();
            if mode != LaunchMode::OpenContainingFolder
                && item.section != ResultSection::PathBrowse
            {
                record_successful_launch(&state, &item.path_key, &query_snapshot);
            }
            state.push_query_history(&query_snapshot);
        }
        hide_and_drop(hwnd, cell);
    } else {
        {
            let mut state = cell.borrow_mut();
            state.status_notice = Some("Не удалось открыть выбранный элемент".to_string());
        }
        resize_to_content(hwnd, cell);
    }
}

pub(super) fn record_successful_launch(state: &OverlayState, path_key: &str, query: &str) {
    let now = now_unix_secs();
    let (_, clean_q) = parse_search_filter(query);
    let trimmed = clean_q.trim();
    let query_fold = if !trimmed.is_empty() && trimmed.chars().count() <= 32 {
        Some(fold_lower(trimmed))
    } else {
        None
    };

    if let Ok(mut guard) = state.ram_index.write() {
        guard.record_launch_in_ram(path_key, query_fold.as_deref(), now);
    }
    state.db_worker.try_send(LauncherDbCmd::RecordLaunch {
        path_key: path_key.to_string(),
        query_norm: query_fold,
        now_secs: now,
    });
}

pub(super) unsafe fn launch_uwp_app(aumid: &str) -> bool {
    let wide: Vec<u16> = std::ffi::OsStr::new(aumid)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    if let Ok(mgr) = CoCreateInstance::<_, IApplicationActivationManager>(
        &ApplicationActivationManager,
        None,
        CLSCTX_LOCAL_SERVER,
    ) {
        if mgr
            .ActivateApplication(PCWSTR(wide.as_ptr()), PCWSTR::null(), AO_NONE)
            .is_ok()
        {
            return true;
        }
    }

    // Fallback via Shell AppsFolder URI.
    let shell_uri = format!("shell:AppsFolder\\{}", aumid);
    shell_execute_path(&shell_uri, Some("open"), None)
}

pub(super) unsafe fn shell_execute_path_flags(
    file: &str,
    verb: Option<&str>,
    params: Option<&str>,
    flags: u32,
) -> bool {
    let file_w: Vec<u16> = std::ffi::OsStr::new(file)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let verb_w: Option<Vec<u16>> = verb.map(|v| {
        std::ffi::OsStr::new(v)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    });
    let params_w: Option<Vec<u16>> = params.map(|p| {
        std::ffi::OsStr::new(p)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    });

    let mut sei = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: flags,
        lpVerb: verb_w
            .as_ref()
            .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: params_w
            .as_ref()
            .map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    ShellExecuteExW(&mut sei).is_ok()
}

pub(super) unsafe fn shell_execute_path(
    file: &str,
    verb: Option<&str>,
    params: Option<&str>,
) -> bool {
    shell_execute_path_flags(file, verb, params, 0)
}

/// Opens `dir` in Windows Terminal (`wt.exe`), silently falling back to Windows PowerShell
/// if Windows Terminal is not installed.
pub(super) unsafe fn open_in_terminal(dir: &str) -> bool {
    const SEE_MASK_FLAG_NO_UI: u32 = 0x0000_0400;

    // Avoid trailing backslash right before closing quote (`"C:\"` -> escaped quote in MSVC argv)
    // and reject quotes/control characters for strict argument safety.
    let trimmed = dir.trim();
    if trimmed.is_empty() || trimmed.contains('"') || trimmed.chars().any(|c| c.is_control()) {
        return false;
    }
    let wt_dir = if trimmed.ends_with('\\') {
        format!("{}.", trimmed)
    } else {
        trimmed.to_string()
    };
    let wt_params = format!("-d \"{}\"", wt_dir);
    if shell_execute_path_flags("wt.exe", Some("open"), Some(&wt_params), SEE_MASK_FLAG_NO_UI) {
        return true;
    }

    let ps_exe = crate::config::system32_directory()
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    std::process::Command::new(&ps_exe)
        .env("EASILITH_TERM_DIR", trimmed)
        .args([
            "-NoExit",
            "-Command",
            "Set-Location -LiteralPath $env:EASILITH_TERM_DIR",
        ])
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .is_ok()
}

pub(super) unsafe fn open_and_select_in_explorer(path: &str) -> bool {
    let wide: Vec<u16> = std::ffi::OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut pidl = std::ptr::null_mut();
    if SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None).is_ok()
        && !pidl.is_null()
    {
        let res = SHOpenFolderAndSelectItems(pidl.cast_const(), None, 0).is_ok();
        ILFree(Some(pidl.cast_const()));
        if res {
            return true;
        }
    }
    // Fallback via kernel-verified %SystemRoot%\explorer.exe /select,"<path>".
    if path.is_empty() || path.contains('"') || path.chars().any(|c| c.is_control()) {
        return false;
    }
    let explorer_path = crate::config::windows_directory().join("explorer.exe");
    let arg = format!("/select,\"{}\"", path);
    shell_execute_path(
        explorer_path.to_string_lossy().as_ref(),
        Some("open"),
        Some(&arg),
    )
}

pub(super) unsafe fn read_clipboard_text(hwnd: HWND) -> Option<String> {
    if OpenClipboard(hwnd).is_err() {
        return None;
    }
    let mut out = None;
    if let Ok(handle) = GetClipboardData(CF_UNICODETEXT) {
        if !handle.0.is_null() {
            let hmem = windows::Win32::Foundation::HGLOBAL(handle.0);
            let max_u16 = (GlobalSize(hmem) / size_of::<u16>()).min(MAX_QUERY_CHARS * 2);
            if max_u16 > 0 {
                let ptr = GlobalLock(hmem) as *const u16;
                if !ptr.is_null() {
                    let mut len = 0usize;
                    while len < max_u16 && *ptr.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(ptr, len);
                    let raw = String::from_utf16_lossy(slice);
                    let clean: String = raw
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(MAX_QUERY_CHARS)
                        .collect();
                    if !clean.is_empty() {
                        out = Some(clean);
                    }
                    let _ = GlobalUnlock(hmem);
                }
            }
        }
    }
    let _ = CloseClipboard();
    out
}

pub(super) unsafe fn copy_text_to_clipboard(hwnd: HWND, text: &str) -> bool {
    let wide = to_wide(text);
    let byte_len = wide.len().saturating_mul(size_of::<u16>());
    if byte_len == 0 {
        return false;
    }

    let Ok(hglobal) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
        return false;
    };
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        if !hglobal.0.is_null() {
            let _ = GlobalFree(hglobal.0);
        }
        return false;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
    let _ = GlobalUnlock(hglobal);

    if OpenClipboard(hwnd).is_err() {
        if !hglobal.0.is_null() {
            let _ = GlobalFree(hglobal.0);
        }
        return false;
    }

    let mut ok = false;
    if EmptyClipboard().is_ok() {
        if SetClipboardData(CF_UNICODETEXT, HANDLE(hglobal.0)).is_ok() {
            ok = true;
        } else if !hglobal.0.is_null() {
            let _ = GlobalFree(hglobal.0);
        }
    } else if !hglobal.0.is_null() {
        let _ = GlobalFree(hglobal.0);
    }

    let _ = CloseClipboard();
    ok
}

pub(super) unsafe fn key_down(vk: u16) -> bool {
    (GetKeyState(vk as i32) & (0x8000u16 as i16)) != 0
}

