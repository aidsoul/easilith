use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT, CONTENT_RIGHT,
    LAUNCHER_ALIAS_KIND_PRESETS, LAUNCHER_MAX_RESULTS_PRESETS,
};
use super::super::module_window::{
    InlineModuleView, LauncherAliasField, LauncherListTab, ModuleHitTarget,
};
use super::super::state::{CaptureTarget, SharedSettingsCore, StatusKind, UiFonts};
use super::super::virtual_list::{row_delete_btn_rect, row_edit_btn_rect, InnerListId};
use crate::config::{
    sanitize_single_launcher_pattern, LauncherAlias, LauncherAliasKind, MAX_LAUNCHER_ALIASES,
    MAX_LAUNCHER_ALIAS_DESC_CHARS, MAX_LAUNCHER_ALIAS_NAME_CHARS, MAX_LAUNCHER_ALIAS_VALUE_CHARS,
    MAX_LAUNCHER_EXCLUDED_PATTERNS, MAX_LAUNCHER_FOLDERS,
};
use crate::hotkeys::CommandAction;
use super::draw_inline_input_text;
use crate::ui_common::{
    draw_bind_button_shape, draw_close_x, draw_icon_pencil, draw_icon_search,
    draw_subtle_button_shape, draw_text_line, draw_toggle_row_shapes, pt_in_rect, Canvas,
    COL_ACCENT, COL_BTN_BG, COL_BTN_BORDER, COL_BTN_BORDER_HOVER, COL_BTN_HOVER, COL_BTN_PRESS,
    COL_CARD, COL_CARD_BORDER, COL_CARD_ROW_HOVER, COL_DANGER_BG, COL_DIVIDER, COL_ROW_HOVER,
    COL_SEGMENT_ACTIVE, COL_SEGMENT_WELL, COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
    COL_TEXT_SECONDARY,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_PATH_ELLIPSIS, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, HDC,
};

const LAUNCHER_PREFIX_HINTS: [(&str, &str); 8] = [
    ("=", "Калькулятор и конвертер"),
    ("file:", "Только файлы"),
    (">", "Системные команды"),
    ("dir:", "Только папки"),
    ("app:", "Только приложения"),
    ("win:", "Открытые окна"),
    ("cb:", "История буфера обмена"),
    ("?", "Список всех префиксов"),
];

/// Parses and adds comma/semicolon/whitespace-separated exclusion patterns from the inline
/// text input box into `core.draft_cfg.launcher_excluded_patterns` with instant-apply.
pub(in crate::settings_ui) fn commit_pattern_input(
    view: &mut InlineModuleView,
    core: &mut SharedSettingsCore,
) {
    let raw = view.launcher_pattern_input.trim().to_string();
    if raw.is_empty() {
        core.set_status(
            StatusKind::Notice,
            "Введите маску или расширение (например: *.iso, .psd, temp_*).",
        );
        return;
    }

    let mut added = 0usize;
    let mut dup = 0usize;
    let mut invalid = 0usize;
    let mut limit_hit = false;

    for token in raw.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(clean) = sanitize_single_launcher_pattern(trimmed) else {
            invalid += 1;
            continue;
        };
        let clean_lower = clean.to_lowercase();
        if core
            .draft_cfg
            .launcher_excluded_patterns
            .iter()
            .any(|p| p.to_lowercase() == clean_lower)
        {
            dup += 1;
            continue;
        }
        if core.draft_cfg.launcher_excluded_patterns.len() >= MAX_LAUNCHER_EXCLUDED_PATTERNS {
            limit_hit = true;
            break;
        }
        core.draft_cfg.launcher_excluded_patterns.push(clean);
        added += 1;
    }

    if added > 0 {
        view.launcher_pattern_input.clear();
        view.list_launcher_patterns
            .recalculate(core.draft_cfg.launcher_excluded_patterns.len());
        view.list_launcher_patterns.scroll_to_end();
        let msg = if limit_hit {
            "Добавлено с учётом лимита (макс. 64 маски), сохранение..."
        } else {
            "Сохранение масок исключений..."
        };
        core.apply_config_immediately(msg, None);
    } else if limit_hit {
        core.set_status(
            StatusKind::Notice,
            "Достигнут лимит: максимум 64 пользовательские маски.",
        );
    } else if invalid > 0 && dup == 0 {
        core.set_status(
            StatusKind::Error,
            "Некорректная маска (запрещены слеши, «*» без текста и спецсимволы).",
        );
    } else if dup > 0 {
        view.launcher_pattern_input.clear();
        core.set_status(
            StatusKind::Notice,
            "Указанная маска уже есть в списке исключений.",
        );
    }
}

fn escape_snippet_for_input(raw: &str) -> String {
    raw.replace('\r', "")
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
}

fn unescape_snippet_from_input(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.peek().copied() {
                Some('n') => {
                    chars.next();
                    out.push('\n');
                }
                Some('\\') => {
                    chars.next();
                    out.push('\\');
                }
                _ => out.push(c),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn alias_kind_badge(kind: LauncherAliasKind) -> &'static str {
    match kind {
        LauncherAliasKind::Url => "URL",
        LauncherAliasKind::Path => "Путь",
        LauncherAliasKind::Command => "Ком",
        LauncherAliasKind::Snippet | LauncherAliasKind::Auto => "Снип",
    }
}

/// Validates and saves (adds or updates) the alias/snippet currently loaded in the inline form.
pub(in crate::settings_ui) fn commit_alias_form(
    view: &mut InlineModuleView,
    core: &mut SharedSettingsCore,
) {
    let name = view.launcher_alias_name.trim().to_string();
    if name.is_empty() {
        core.set_status(
            StatusKind::Notice,
            "Введите короткое имя алиаса (например: gh, dl, sig).",
        );
        return;
    }
    if name.chars().count() > MAX_LAUNCHER_ALIAS_NAME_CHARS
        || name.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        core.set_status(
            StatusKind::Error,
            "Имя алиаса: до 32 символов, без пробелов и управляющих знаков.",
        );
        return;
    }
    let name_fold = name.to_lowercase();
    let editing_idx = view
        .launcher_alias_editing
        .filter(|&idx| idx < core.draft_cfg.launcher_aliases.len());
    let is_dup = core
        .draft_cfg
        .launcher_aliases
        .iter()
        .enumerate()
        .any(|(i, a)| Some(i) != editing_idx && a.name.trim().to_lowercase() == name_fold);
    if is_dup {
        core.set_status(
            StatusKind::Error,
            "Алиас с таким именем уже существует.",
        );
        return;
    }

    let raw_val = view.launcher_alias_value.trim();
    if raw_val.is_empty() {
        core.set_status(
            StatusKind::Notice,
            "Введите значение (URL, путь, команду или текст сниппета).",
        );
        return;
    }

    let kind = view.launcher_alias_kind;
    let probe = LauncherAlias {
        name: name.clone(),
        value: raw_val.to_string(),
        kind,
        description: String::new(),
    };
    let resolved = probe.resolved_kind();

    let value = if resolved == LauncherAliasKind::Snippet {
        unescape_snippet_from_input(raw_val)
    } else {
        raw_val.to_string()
    };
    if value.trim().is_empty() {
        core.set_status(StatusKind::Error, "Значение алиаса не может быть пустым.");
        return;
    }
    if value.chars().count() > MAX_LAUNCHER_ALIAS_VALUE_CHARS {
        core.set_status(
            StatusKind::Error,
            "Значение алиаса слишком длинное (максимум 2048 символов).",
        );
        return;
    }
    if resolved == LauncherAliasKind::Snippet {
        if value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            core.set_status(
                StatusKind::Error,
                "Сниппет содержит недопустимые управляющие символы.",
            );
            return;
        }
    } else if value.chars().any(|c| c.is_control()) {
        core.set_status(
            StatusKind::Error,
            "URL, путь и команда должны быть в одну строку без управляющих символов.",
        );
        return;
    }
    if resolved == LauncherAliasKind::Url
        && crate::launcher::commands::normalize_safe_url(&value).is_none()
    {
        core.set_status(
            StatusKind::Error,
            "Некорректный URL (нужен http:// или https:// и корректный хост, до 512 символов).",
        );
        return;
    }
    if resolved == LauncherAliasKind::Command {
        if let Some(rest) = value.strip_prefix('>') {
            if rest.trim().is_empty() {
                core.set_status(
                    StatusKind::Error,
                    "После «>» укажите системную команду (например: > lock).",
                );
                return;
            }
        } else if crate::launcher::commands::split_alias_command(&value)
            .0
            .is_empty()
        {
            core.set_status(
                StatusKind::Error,
                "Укажите исполняемый файл команды.",
            );
            return;
        }
    }

    let desc = view.launcher_alias_desc.trim().to_string();
    if desc.chars().count() > MAX_LAUNCHER_ALIAS_DESC_CHARS
        || desc.chars().any(|c| c.is_control())
    {
        core.set_status(
            StatusKind::Error,
            "Описание: до 128 символов, в одну строку.",
        );
        return;
    }

    let entry = LauncherAlias {
        name,
        value,
        kind,
        description: desc,
    };

    if let Some(idx) = editing_idx {
        core.draft_cfg.launcher_aliases[idx] = entry;
        view.clear_launcher_alias_form();
        view.launcher_alias_field = None;
        view.rebuild_alias_filter(&core.draft_cfg.launcher_aliases, false);
        core.apply_config_immediately("Сохранение алиаса...", None);
    } else {
        if core.draft_cfg.launcher_aliases.len() >= MAX_LAUNCHER_ALIASES {
            core.set_status(
                StatusKind::Notice,
                "Достигнут лимит: максимум 64 алиаса.",
            );
            return;
        }
        let new_idx = core.draft_cfg.launcher_aliases.len();
        core.draft_cfg.launcher_aliases.push(entry);
        view.clear_launcher_alias_form();
        view.launcher_alias_field = None;
        view.rebuild_alias_filter(&core.draft_cfg.launcher_aliases, false);
        if view.alias_filter_active() && !view.launcher_alias_filtered.contains(&new_idx) {
            view.clear_alias_filter(&core.draft_cfg.launcher_aliases);
        }
        view.list_launcher_aliases.scroll_to_end();
        core.apply_config_immediately("Добавление алиаса...", None);
    }
}

pub(in crate::settings_ui) fn hit_test(
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    x: i32,
    y: i32,
) -> Option<ModuleHitTarget> {
    let lay = &view.layout;
    if pt_in_rect(lay.btn_launcher_hotkey, x, y) {
        return Some(ModuleHitTarget::BindHotkey(
            CommandAction::ToggleLauncher.index(),
        ));
    }
    if pt_in_rect(lay.row_launcher_recent, x, y) {
        return Some(ModuleHitTarget::ToggleLauncherRecent);
    }
    if pt_in_rect(lay.row_launcher_gitignore, x, y) {
        return Some(ModuleHitTarget::ToggleLauncherGitignore);
    }
    for (idx, r) in lay.btn_launcher_max_results.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectLauncherMaxResults(idx));
        }
    }
    for (idx, r) in lay.btn_launcher_tabs.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectLauncherTab(idx));
        }
    }
    if pt_in_rect(lay.btn_launcher_rebuild, x, y) {
        return Some(ModuleHitTarget::RebuildLauncherIndex);
    }
    match view.launcher_tab {
        LauncherListTab::IncludedFolders => {
            if pt_in_rect(lay.btn_launcher_add_folder, x, y) {
                return Some(ModuleHitTarget::AddLauncherFolder);
            }
            if view.list_launcher_folders.hit_test_scrollbar(x, y) {
                return Some(ModuleHitTarget::InnerListScrollbar(
                    InnerListId::LauncherIncludedFolders,
                ));
            }
            if let Some((abs_idx, row_rect)) = view.list_launcher_folders.hit_test_row(x, y) {
                if pt_in_rect(row_delete_btn_rect(row_rect, lay.dpi), x, y) {
                    return Some(ModuleHitTarget::RemoveLauncherFolder(abs_idx));
                }
                return Some(ModuleHitTarget::HoverLauncherFolderRow(abs_idx));
            }
        }
        LauncherListTab::ExcludedFolders => {
            if pt_in_rect(lay.btn_launcher_add_folder, x, y) {
                return Some(ModuleHitTarget::AddLauncherExcludedFolder);
            }
            if view.list_launcher_excluded_folders.hit_test_scrollbar(x, y) {
                return Some(ModuleHitTarget::InnerListScrollbar(
                    InnerListId::LauncherExcludedFolders,
                ));
            }
            if let Some((abs_idx, row_rect)) = view.list_launcher_excluded_folders.hit_test_row(x, y)
            {
                if pt_in_rect(row_delete_btn_rect(row_rect, lay.dpi), x, y) {
                    return Some(ModuleHitTarget::RemoveLauncherExcludedFolder(abs_idx));
                }
                return Some(ModuleHitTarget::HoverLauncherExcludedFolderRow(abs_idx));
            }
        }
        LauncherListTab::ExcludedPatterns => {
            if pt_in_rect(lay.rect_launcher_pattern_input, x, y) {
                return Some(ModuleHitTarget::FocusLauncherPatternInput);
            }
            if pt_in_rect(lay.btn_launcher_add_pattern, x, y) {
                return Some(ModuleHitTarget::AddLauncherPattern);
            }
            if !core.draft_cfg.launcher_excluded_patterns.is_empty()
                && pt_in_rect(lay.btn_launcher_add_folder, x, y)
            {
                return Some(ModuleHitTarget::ClearLauncherPatterns);
            }
            if view.list_launcher_patterns.hit_test_scrollbar(x, y) {
                return Some(ModuleHitTarget::InnerListScrollbar(
                    InnerListId::LauncherExcludedPatterns,
                ));
            }
            if let Some((abs_idx, row_rect)) = view.list_launcher_patterns.hit_test_row(x, y) {
                if pt_in_rect(row_delete_btn_rect(row_rect, lay.dpi), x, y) {
                    return Some(ModuleHitTarget::RemoveLauncherPattern(abs_idx));
                }
                return Some(ModuleHitTarget::HoverLauncherPatternRow(abs_idx));
            }
        }
    }

    // Aliases & snippets editor card
    if pt_in_rect(lay.rect_alias_name_input, x, y) {
        return Some(ModuleHitTarget::FocusLauncherAliasField(
            LauncherAliasField::Name,
        ));
    }
    if pt_in_rect(lay.rect_alias_value_input, x, y) {
        return Some(ModuleHitTarget::FocusLauncherAliasField(
            LauncherAliasField::Value,
        ));
    }
    if pt_in_rect(lay.rect_alias_desc_input, x, y) {
        return Some(ModuleHitTarget::FocusLauncherAliasField(
            LauncherAliasField::Description,
        ));
    }
    for (idx, r) in lay.btn_alias_kinds.iter().enumerate() {
        if pt_in_rect(*r, x, y) {
            return Some(ModuleHitTarget::SelectLauncherAliasKind(idx));
        }
    }
    let is_editing = view
        .launcher_alias_editing
        .is_some_and(|i| i < core.draft_cfg.launcher_aliases.len());
    if pt_in_rect(lay.alias_save_rect(is_editing), x, y) {
        return Some(ModuleHitTarget::SaveLauncherAlias);
    }
    if is_editing && pt_in_rect(lay.btn_alias_cancel, x, y) {
        return Some(ModuleHitTarget::CancelLauncherAliasEdit);
    }
    let total_aliases = core.draft_cfg.launcher_aliases.len();
    if view.alias_filter_visible(total_aliases) {
        if !view.launcher_alias_filter.is_empty() && pt_in_rect(lay.btn_alias_filter_clear, x, y) {
            return Some(ModuleHitTarget::ClearLauncherAliasFilter);
        }
        if pt_in_rect(lay.rect_alias_filter_input, x, y) {
            return Some(ModuleHitTarget::FocusLauncherAliasFilter);
        }
    }
    if view.list_launcher_aliases.hit_test_scrollbar(x, y) {
        return Some(ModuleHitTarget::InnerListScrollbar(
            InnerListId::LauncherAliases,
        ));
    }
    if let Some((display_idx, row_rect)) = view.list_launcher_aliases.hit_test_row(x, y) {
        if let Some(real_idx) = view.alias_real_index(display_idx) {
            if pt_in_rect(row_delete_btn_rect(row_rect, lay.dpi), x, y) {
                return Some(ModuleHitTarget::RemoveLauncherAlias(real_idx));
            }
            if pt_in_rect(row_edit_btn_rect(row_rect, lay.dpi), x, y) {
                return Some(ModuleHitTarget::EditLauncherAliasBtn(real_idx));
            }
            return Some(ModuleHitTarget::EditLauncherAlias(real_idx));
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
    if pt_in_rect(lay.row_launcher_recent, x, y) {
        return out(
            "Объединяет собственную историю запусков с системной папкой «Недавние» Windows.",
            lay.row_launcher_recent,
        );
    }
    if pt_in_rect(lay.row_launcher_gitignore, x, y) {
        return out(
            "При обходе проектов пропускает файлы и папки, указанные во вложенных файлах .gitignore.",
            lay.row_launcher_gitignore,
        );
    }
    if view.launcher_tab == LauncherListTab::ExcludedPatterns
        && pt_in_rect(lay.rect_launcher_pattern_input, x, y)
    {
        return out(
            "Форматы: расширение (.iso, *.psd), имя или маска (*, ?) через запятую.",
            lay.rect_launcher_pattern_input,
        );
    }
    if pt_in_rect(lay.btn_launcher_add_folder, x, y) {
        let tip = match view.launcher_tab {
            LauncherListTab::IncludedFolders => {
                "Выбрать одну или несколько папок либо целый диск для фонового индексирования и отслеживания изменений."
            }
            LauncherListTab::ExcludedFolders => {
                "Выбрать папки, которые индексатор должен полностью пропускать (включая все подпапки)."
            }
            LauncherListTab::ExcludedPatterns => {
                "Удалить все пользовательские маски исключений (встроенный фильтр мусора продолжит работать)."
            }
        };
        return out(tip, lay.btn_launcher_add_folder);
    }
    if pt_in_rect(lay.btn_launcher_rebuild, x, y) {
        return out(
            "Пересканировать все индексируемые папки и UWP-приложения с сохранением статистики запусков.",
            lay.btn_launcher_rebuild,
        );
    }
    if pt_in_rect(lay.rect_alias_name_input, x, y) {
        return out(
            "Короткий триггер для Win+F без пробелов (например: gh, dl, sig).",
            lay.rect_alias_name_input,
        );
    }
    if pt_in_rect(lay.rect_alias_value_input, x, y) {
        return out(
            "URL (https://...), путь к файлу/папке, команда (> lock или exe) или текст сниппета (\\n — перенос строки).",
            lay.rect_alias_value_input,
        );
    }
    if pt_in_rect(lay.alias_kind_well, x, y) {
        return out(
            "Тип записи. «Авто» определяет URL, путь, команду (>) или сниппет автоматически.",
            lay.alias_kind_well,
        );
    }
    None
}

pub(in crate::settings_ui) fn handle_wheel(
    view: &mut InlineModuleView,
    delta: i16,
    ux: i32,
    uy: i32,
) -> bool {
    if view.list_launcher_aliases.contains_point(ux, uy) {
        return view.list_launcher_aliases.scroll_by_wheel(delta);
    }
    let tab_list = match view.launcher_tab {
        LauncherListTab::IncludedFolders => &mut view.list_launcher_folders,
        LauncherListTab::ExcludedFolders => &mut view.list_launcher_excluded_folders,
        LauncherListTab::ExcludedPatterns => &mut view.list_launcher_patterns,
    };
    if tab_list.contains_point(ux, uy) {
        return tab_list.scroll_by_wheel(delta);
    }
    false
}

pub(in crate::settings_ui) fn handle_click(
    view: &mut InlineModuleView,
    core: &mut SharedSettingsCore,
    target: ModuleHitTarget,
) -> bool {
    match target {
        ModuleHitTarget::ToggleLauncherRecent => {
            core.draft_cfg.launcher_index_recent = !core.draft_cfg.launcher_index_recent;
            core.apply_config_immediately("Сохранение...", None);
            true
        }
        ModuleHitTarget::ToggleLauncherGitignore => {
            core.draft_cfg.launcher_respect_gitignore = !core.draft_cfg.launcher_respect_gitignore;
            core.apply_config_immediately("Обновление фильтра индексации...", None);
            true
        }
        ModuleHitTarget::SelectLauncherMaxResults(idx) => {
            if let Some(&val) = LAUNCHER_MAX_RESULTS_PRESETS.get(idx) {
                if core.draft_cfg.launcher_max_results != val {
                    core.draft_cfg.launcher_max_results = val;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            true
        }
        ModuleHitTarget::SelectLauncherTab(idx) => {
            let next = LauncherListTab::from_index(idx);
            if view.launcher_tab != next {
                view.launcher_tab = next;
                view.launcher_pattern_focused = false;
                view.hovered = None;
                match next {
                    LauncherListTab::IncludedFolders => {
                        view.list_launcher_folders
                            .recalculate(core.draft_cfg.launcher_folders.len());
                    }
                    LauncherListTab::ExcludedFolders => {
                        view.list_launcher_excluded_folders
                            .recalculate(core.draft_cfg.launcher_excluded_folders.len());
                    }
                    LauncherListTab::ExcludedPatterns => {
                        view.list_launcher_patterns
                            .recalculate(core.draft_cfg.launcher_excluded_patterns.len());
                    }
                }
            }
            true
        }
        ModuleHitTarget::RemoveLauncherFolder(idx) => {
            if idx < core.draft_cfg.launcher_folders.len() {
                core.draft_cfg.launcher_folders.remove(idx);
                view.list_launcher_folders
                    .recalculate(core.draft_cfg.launcher_folders.len());
                core.apply_config_immediately("Обновление списка папок...", None);
            }
            true
        }
        ModuleHitTarget::RemoveLauncherExcludedFolder(idx) => {
            if idx < core.draft_cfg.launcher_excluded_folders.len() {
                core.draft_cfg.launcher_excluded_folders.remove(idx);
                view.list_launcher_excluded_folders
                    .recalculate(core.draft_cfg.launcher_excluded_folders.len());
                core.apply_config_immediately("Обновление исключений...", None);
            }
            true
        }
        ModuleHitTarget::FocusLauncherPatternInput => {
            view.launcher_pattern_focused = true;
            true
        }
        ModuleHitTarget::AddLauncherPattern => {
            view.launcher_pattern_focused = true;
            commit_pattern_input(view, core);
            true
        }
        ModuleHitTarget::RemoveLauncherPattern(idx) => {
            if idx < core.draft_cfg.launcher_excluded_patterns.len() {
                core.draft_cfg.launcher_excluded_patterns.remove(idx);
                view.list_launcher_patterns
                    .recalculate(core.draft_cfg.launcher_excluded_patterns.len());
                core.apply_config_immediately("Обновление масок исключений...", None);
            }
            true
        }
        ModuleHitTarget::ClearLauncherPatterns => {
            if !core.draft_cfg.launcher_excluded_patterns.is_empty() {
                core.draft_cfg.launcher_excluded_patterns.clear();
                view.list_launcher_patterns.reset_scroll();
                view.list_launcher_patterns.recalculate(0);
                core.apply_config_immediately("Очистка пользовательских масок...", None);
            }
            true
        }
        ModuleHitTarget::FocusLauncherAliasField(field) => {
            view.launcher_alias_field = Some(field);
            true
        }
        ModuleHitTarget::SelectLauncherAliasKind(idx) => {
            if let Some(&(kind, _)) = LAUNCHER_ALIAS_KIND_PRESETS.get(idx) {
                view.launcher_alias_kind = kind;
            }
            true
        }
        ModuleHitTarget::SaveLauncherAlias => {
            commit_alias_form(view, core);
            true
        }
        ModuleHitTarget::CancelLauncherAliasEdit => {
            view.clear_launcher_alias_form();
            view.launcher_alias_field = None;
            true
        }
        ModuleHitTarget::FocusLauncherAliasFilter => {
            view.launcher_alias_filter_focused = true;
            true
        }
        ModuleHitTarget::ClearLauncherAliasFilter => {
            view.clear_alias_filter(&core.draft_cfg.launcher_aliases);
            view.launcher_alias_filter_focused = true;
            true
        }
        ModuleHitTarget::EditLauncherAlias(idx) | ModuleHitTarget::EditLauncherAliasBtn(idx) => {
            if let Some(alias) = core.draft_cfg.launcher_aliases.get(idx) {
                view.launcher_alias_name = alias.name.clone();
                view.launcher_alias_value = if alias.resolved_kind() == LauncherAliasKind::Snippet {
                    escape_snippet_for_input(&alias.value)
                } else {
                    alias.value.clone()
                };
                view.launcher_alias_desc = alias.description.clone();
                view.launcher_alias_kind = alias.kind;
                view.launcher_alias_editing = Some(idx);
                view.launcher_alias_field = Some(LauncherAliasField::Value);
            }
            true
        }
        ModuleHitTarget::RemoveLauncherAlias(idx) => {
            if idx < core.draft_cfg.launcher_aliases.len() {
                core.draft_cfg.launcher_aliases.remove(idx);
                match view.launcher_alias_editing {
                    Some(ed) if ed == idx => view.clear_launcher_alias_form(),
                    Some(ed) if ed > idx => view.launcher_alias_editing = Some(ed - 1),
                    _ => {}
                }
                view.rebuild_alias_filter(&core.draft_cfg.launcher_aliases, false);
                core.apply_config_immediately("Удаление алиаса...", None);
            }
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
    let mod_on = core.draft_cfg.enable_launcher_module;

    // Card 1: Hotkey, Recent files toggle, .gitignore toggle, Max results presets
    canvas.draw_rounded_box(
        sr(lay.card_launcher_opts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    let hk_idx = CommandAction::ToggleLauncher.index();
    let hk_capturing = core.capturing == Some(CaptureTarget::Hotkey(hk_idx));
    let hk_target = ModuleHitTarget::BindHotkey(hk_idx);
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_launcher_hotkey),
        sf(4.0),
        border_w,
        mod_on,
        hk_capturing,
        view.hovered == Some(hk_target),
        view.pressed == Some(hk_target),
    );

    let row_recent = sr(lay.row_launcher_recent);
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row_recent.top, COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        dpi,
        row_recent,
        core.draft_cfg.launcher_index_recent,
        view.hovered == Some(ModuleHitTarget::ToggleLauncherRecent),
        border_w,
    );

    let row_git = sr(lay.row_launcher_gitignore);
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row_git.top, COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        dpi,
        row_git,
        core.draft_cfg.launcher_respect_gitignore,
        view.hovered == Some(ModuleHitTarget::ToggleLauncherGitignore),
        border_w,
    );

    let row_max = sr(lay.row_launcher_max_results);
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row_max.top, COL_DIVIDER);
    canvas.draw_rounded_box(
        sr(lay.launcher_max_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &val) in LAUNCHER_MAX_RESULTS_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.launcher_max_results == val;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectLauncherMaxResults(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectLauncherMaxResults(idx));
        let fill = if selected {
            COL_SEGMENT_ACTIVE
        } else if pressed {
            COL_BTN_PRESS
        } else if hovered {
            COL_BTN_BG
        } else {
            continue;
        };
        let border = if selected {
            Some((
                if hovered {
                    COL_BTN_BORDER_HOVER
                } else {
                    COL_BTN_BORDER
                },
                border_w,
            ))
        } else {
            None
        };
        canvas.draw_rounded_box(sr(lay.btn_launcher_max_results[idx]), sf(4.0), fill, border);
    }

    // Card 2: Indexed folders & Exclusions (3 segmented tabs + list + bottom action bar)
    canvas.draw_rounded_box(
        sr(lay.card_launcher_folders),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    canvas.draw_rounded_box(
        sr(lay.launcher_tabs_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    let active_tab_idx = view.launcher_tab.index();
    for idx in 0..3 {
        let selected = active_tab_idx == idx;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectLauncherTab(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectLauncherTab(idx));
        let fill = if selected {
            COL_SEGMENT_ACTIVE
        } else if pressed {
            COL_BTN_PRESS
        } else if hovered {
            COL_BTN_BG
        } else {
            continue;
        };
        let border = if selected {
            Some((
                if hovered {
                    COL_BTN_BORDER_HOVER
                } else {
                    COL_BTN_BORDER
                },
                border_w,
            ))
        } else {
            None
        };
        canvas.draw_rounded_box(sr(lay.btn_launcher_tabs[idx]), sf(4.0), fill, border);
    }

    match view.launcher_tab {
        LauncherListTab::IncludedFolders => {
            for abs_idx in view.list_launcher_folders.visible_range() {
                let row = sr(view.list_launcher_folders.row_rect(abs_idx));
                let rm_rect = row_delete_btn_rect(row, dpi);
                let rm_hov =
                    view.hovered == Some(ModuleHitTarget::RemoveLauncherFolder(abs_idx));
                let row_hov = rm_hov
                    || view.hovered == Some(ModuleHitTarget::HoverLauncherFolderRow(abs_idx));
                draw_list_row_shape(
                    canvas,
                    row,
                    rm_rect,
                    sf(4.0),
                    sf(0.85),
                    border_w,
                    row_hov,
                    rm_hov,
                );
            }
            view.list_launcher_folders.draw_scrollbar(
                canvas,
                dy,
                dpi,
                view.hovered
                    == Some(ModuleHitTarget::InnerListScrollbar(
                        InnerListId::LauncherIncludedFolders,
                    )),
                view.dragging_inner_scrollbar == Some(InnerListId::LauncherIncludedFolders),
            );
        }
        LauncherListTab::ExcludedFolders => {
            for abs_idx in view.list_launcher_excluded_folders.visible_range() {
                let row = sr(view.list_launcher_excluded_folders.row_rect(abs_idx));
                let rm_rect = row_delete_btn_rect(row, dpi);
                let rm_hov =
                    view.hovered == Some(ModuleHitTarget::RemoveLauncherExcludedFolder(abs_idx));
                let row_hov = rm_hov
                    || view.hovered
                        == Some(ModuleHitTarget::HoverLauncherExcludedFolderRow(abs_idx));
                draw_list_row_shape(
                    canvas,
                    row,
                    rm_rect,
                    sf(4.0),
                    sf(0.85),
                    border_w,
                    row_hov,
                    rm_hov,
                );
            }
            view.list_launcher_excluded_folders.draw_scrollbar(
                canvas,
                dy,
                dpi,
                view.hovered
                    == Some(ModuleHitTarget::InnerListScrollbar(
                        InnerListId::LauncherExcludedFolders,
                    )),
                view.dragging_inner_scrollbar == Some(InnerListId::LauncherExcludedFolders),
            );
        }
        LauncherListTab::ExcludedPatterns => {
            let input_hov = view.hovered == Some(ModuleHitTarget::FocusLauncherPatternInput);
            let input_border = if view.launcher_pattern_focused {
                COL_ACCENT
            } else if input_hov {
                COL_BTN_BORDER_HOVER
            } else {
                COL_CARD_BORDER
            };
            canvas.draw_rounded_box(
                sr(lay.rect_launcher_pattern_input),
                sf(4.0),
                COL_SEGMENT_WELL,
                Some((input_border, border_w)),
            );
            draw_subtle_button_shape(
                canvas,
                sr(lay.btn_launcher_add_pattern),
                sf(4.0),
                border_w,
                view.hovered == Some(ModuleHitTarget::AddLauncherPattern),
                view.pressed == Some(ModuleHitTarget::AddLauncherPattern),
            );

            for abs_idx in view.list_launcher_patterns.visible_range() {
                let row = sr(view.list_launcher_patterns.row_rect(abs_idx));
                let rm_rect = row_delete_btn_rect(row, dpi);
                let rm_hov =
                    view.hovered == Some(ModuleHitTarget::RemoveLauncherPattern(abs_idx));
                let row_hov = rm_hov
                    || view.hovered == Some(ModuleHitTarget::HoverLauncherPatternRow(abs_idx));
                draw_list_row_shape(
                    canvas,
                    row,
                    rm_rect,
                    sf(4.0),
                    sf(0.85),
                    border_w,
                    row_hov,
                    rm_hov,
                );
            }
            view.list_launcher_patterns.draw_scrollbar(
                canvas,
                dy,
                dpi,
                view.hovered
                    == Some(ModuleHitTarget::InnerListScrollbar(
                        InnerListId::LauncherExcludedPatterns,
                    )),
                view.dragging_inner_scrollbar == Some(InnerListId::LauncherExcludedPatterns),
            );
        }
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(556), COL_DIVIDER);
    let ctx_target = match view.launcher_tab {
        LauncherListTab::IncludedFolders => ModuleHitTarget::AddLauncherFolder,
        LauncherListTab::ExcludedFolders => ModuleHitTarget::AddLauncherExcludedFolder,
        LauncherListTab::ExcludedPatterns => ModuleHitTarget::ClearLauncherPatterns,
    };
    let ctx_enabled = view.launcher_tab != LauncherListTab::ExcludedPatterns
        || !core.draft_cfg.launcher_excluded_patterns.is_empty();
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_launcher_add_folder),
        sf(4.0),
        border_w,
        ctx_enabled && view.hovered == Some(ctx_target),
        ctx_enabled && view.pressed == Some(ctx_target),
    );
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_launcher_rebuild),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::RebuildLauncherIndex),
        view.pressed == Some(ModuleHitTarget::RebuildLauncherIndex),
    );

    // Card 3: Custom Aliases & Snippets inline editor
    canvas.draw_rounded_box(
        sr(lay.card_launcher_aliases),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    let draw_alias_input_box = |canvas: &mut Canvas, rect: RECT, field: LauncherAliasField| {
        let focused = view.launcher_alias_field == Some(field);
        let hovered = view.hovered == Some(ModuleHitTarget::FocusLauncherAliasField(field));
        let border = if focused {
            COL_ACCENT
        } else if hovered {
            COL_BTN_BORDER_HOVER
        } else {
            COL_CARD_BORDER
        };
        canvas.draw_rounded_box(
            sr(rect),
            sf(4.0),
            COL_SEGMENT_WELL,
            Some((border, border_w)),
        );
    };
    draw_alias_input_box(canvas, lay.rect_alias_name_input, LauncherAliasField::Name);
    draw_alias_input_box(
        canvas,
        lay.rect_alias_value_input,
        LauncherAliasField::Value,
    );
    draw_alias_input_box(
        canvas,
        lay.rect_alias_desc_input,
        LauncherAliasField::Description,
    );

    canvas.draw_rounded_box(
        sr(lay.alias_kind_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &(kind, _)) in LAUNCHER_ALIAS_KIND_PRESETS.iter().enumerate() {
        let selected = view.launcher_alias_kind == kind;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectLauncherAliasKind(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectLauncherAliasKind(idx));
        let fill = if selected {
            COL_SEGMENT_ACTIVE
        } else if pressed {
            COL_BTN_PRESS
        } else if hovered {
            COL_BTN_BG
        } else {
            continue;
        };
        let border = if selected {
            Some((
                if hovered {
                    COL_BTN_BORDER_HOVER
                } else {
                    COL_BTN_BORDER
                },
                border_w,
            ))
        } else {
            None
        };
        canvas.draw_rounded_box(sr(lay.btn_alias_kinds[idx]), sf(4.0), fill, border);
    }

    let is_editing = view
        .launcher_alias_editing
        .is_some_and(|i| i < core.draft_cfg.launcher_aliases.len());
    draw_subtle_button_shape(
        canvas,
        sr(lay.alias_save_rect(is_editing)),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::SaveLauncherAlias),
        view.pressed == Some(ModuleHitTarget::SaveLauncherAlias),
    );
    if is_editing {
        draw_subtle_button_shape(
            canvas,
            sr(lay.btn_alias_cancel),
            sf(4.0),
            border_w,
            view.hovered == Some(ModuleHitTarget::CancelLauncherAliasEdit),
            view.pressed == Some(ModuleHitTarget::CancelLauncherAliasEdit),
        );
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(745), COL_DIVIDER);

    let total_aliases = core.draft_cfg.launcher_aliases.len();
    if view.alias_filter_visible(total_aliases) {
        let f_rect = sr(lay.rect_alias_filter_input);
        let f_hov = view.hovered == Some(ModuleHitTarget::FocusLauncherAliasFilter);
        let f_border = if view.launcher_alias_filter_focused {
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
            if view.launcher_alias_filter_focused {
                COL_ACCENT
            } else {
                COL_TEXT_MUTED
            },
        );
        if !view.launcher_alias_filter.is_empty() {
            let clr = sr(lay.btn_alias_filter_clear);
            let clr_hov = view.hovered == Some(ModuleHitTarget::ClearLauncherAliasFilter);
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

    for display_idx in view.list_launcher_aliases.visible_range() {
        let Some(real_idx) = view.alias_real_index(display_idx) else {
            continue;
        };
        let row = sr(view.list_launcher_aliases.row_rect(display_idx));
        let editing_row = view.launcher_alias_editing == Some(real_idx);
        let edit_hov = view.hovered == Some(ModuleHitTarget::EditLauncherAliasBtn(real_idx));
        let rm_hov = view.hovered == Some(ModuleHitTarget::RemoveLauncherAlias(real_idx));
        let row_hov = edit_hov
            || rm_hov
            || view.hovered == Some(ModuleHitTarget::EditLauncherAlias(real_idx));
        let (fill, brd) = if editing_row {
            (COL_SEGMENT_ACTIVE, Some((COL_ACCENT, border_w)))
        } else if row_hov {
            (COL_ROW_HOVER, Some((COL_CARD_BORDER, border_w)))
        } else {
            (COL_SEGMENT_WELL, Some((COL_CARD_BORDER, border_w)))
        };
        canvas.draw_rounded_box(row, sf(4.0), fill, brd);

        // Compact kind badge well
        canvas.draw_rounded_box(
            RECT {
                left: row.left + s(6),
                top: row.top + s(4),
                right: row.left + s(50),
                bottom: row.bottom - s(4),
            },
            sf(3.0),
            COL_CARD,
            Some((COL_DIVIDER, border_w)),
        );

        if row_hov || editing_row {
            let edit_rect = row_edit_btn_rect(row, dpi);
            let rm_rect = row_delete_btn_rect(row, dpi);
            if edit_hov {
                canvas.draw_rounded_box(edit_rect, sf(4.0), COL_BTN_HOVER, None);
            }
            draw_icon_pencil(
                canvas,
                (edit_rect.left + edit_rect.right) as f32 * 0.5,
                (edit_rect.top + edit_rect.bottom) as f32 * 0.5,
                sf(0.82),
                if edit_hov || editing_row {
                    COL_ACCENT
                } else {
                    COL_TEXT_SECONDARY
                },
            );
            if rm_hov {
                canvas.draw_rounded_box(rm_rect, sf(4.0), COL_DANGER_BG, None);
            }
            draw_close_x(
                canvas,
                (rm_rect.left + rm_rect.right) as f32 * 0.5,
                (rm_rect.top + rm_rect.bottom) as f32 * 0.5,
                sf(0.85),
                if rm_hov {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_MUTED
                },
            );
        }
    }
    view.list_launcher_aliases.draw_scrollbar(
        canvas,
        dy,
        dpi,
        view.hovered
            == Some(ModuleHitTarget::InnerListScrollbar(
                InnerListId::LauncherAliases,
            )),
        view.dragging_inner_scrollbar == Some(InnerListId::LauncherAliases),
    );

    // Card 4: Read-only Search Prefixes reference card (2 columns x 4 rows)
    canvas.draw_rounded_box(
        sr(lay.card_launcher_prefixes),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    for idx in 0..LAUNCHER_PREFIX_HINTS.len() {
        let row = (idx / 2) as i32;
        let col = (idx % 2) as i32;
        let bx = if col == 0 { CARD_INNER_LEFT } else { 526 };
        let by = 1053 + row * 28;
        canvas.draw_rounded_box(
            RECT {
                left: s(bx),
                top: sy(by),
                right: s(bx + 46),
                bottom: sy(by + 20),
            },
            sf(4.0),
            COL_SEGMENT_WELL,
            Some((COL_CARD_BORDER, border_w)),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_list_row_shape(
    canvas: &mut Canvas,
    row: RECT,
    rm_rect: RECT,
    radius: f32,
    x_scale: f32,
    border_w: f32,
    row_hov: bool,
    rm_hov: bool,
) {
    canvas.draw_rounded_box(
        row,
        radius,
        if row_hov {
            COL_CARD_ROW_HOVER
        } else {
            COL_SEGMENT_WELL
        },
        Some((COL_CARD_BORDER, border_w)),
    );
    if rm_hov {
        canvas.draw_rounded_box(rm_rect, radius, COL_DANGER_BG, None);
    }
    draw_close_x(
        canvas,
        (rm_rect.left + rm_rect.right) as f32 * 0.5,
        (rm_rect.top + rm_rect.bottom) as f32 * 0.5,
        x_scale,
        if rm_hov {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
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
    let mod_on = core.draft_cfg.enable_launcher_module;

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(158),
        },
        "Параметры поиска",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Row 1: Hotkey
    let row_hk = sr(lay.row_launcher_hotkey);
    let btn_hk = sr(lay.btn_launcher_hotkey);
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
            top: row_hk.top,
            right: btn_hk.left - s(10),
            bottom: row_hk.bottom,
        },
        "Вызов быстрого поиска",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let hk_idx = CommandAction::ToggleLauncher.index();
    let hk_capturing = core.capturing == Some(CaptureTarget::Hotkey(hk_idx));
    let hk_label = if hk_capturing {
        "Нажмите клавиши…".to_string()
    } else {
        core.draft_cfg
            .hotkey_label_for_action(CommandAction::ToggleLauncher)
    };
    draw_text_line(
        mem_dc,
        fonts.keycap,
        if hk_capturing {
            COL_ACCENT
        } else if mod_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        btn_hk,
        &hk_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Row 2: Windows Recent toggle
    let row_recent = sr(lay.row_launcher_recent);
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
            top: row_recent.top,
            right: row_recent.right - s(56),
            bottom: row_recent.bottom,
        },
        "Показывать недавние файлы Windows",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Row 3: .gitignore toggle
    let row_git = sr(lay.row_launcher_gitignore);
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
            top: row_git.top,
            right: row_git.right - s(56),
            bottom: row_git.bottom,
        },
        "Учитывать .gitignore в проектах",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Row 4: Max results selector
    let row_max = sr(lay.row_launcher_max_results);
    let well_max = sr(lay.launcher_max_well);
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
            top: row_max.top,
            right: well_max.left - s(8),
            bottom: row_max.bottom,
        },
        "Результатов в списке",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &val) in LAUNCHER_MAX_RESULTS_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.launcher_max_results == val;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectLauncherMaxResults(idx));
        let label = val.to_string();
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
            sr(lay.btn_launcher_max_results[idx]),
            &label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Section 2 header: Indexing & Exclusions
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(328),
            right: s(560),
            bottom: sy(344),
        },
        "Индексация и исключения",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let (active_total, active_limit) = match view.launcher_tab {
        LauncherListTab::IncludedFolders => {
            (core.draft_cfg.launcher_folders.len(), MAX_LAUNCHER_FOLDERS)
        }
        LauncherListTab::ExcludedFolders => (
            core.draft_cfg.launcher_excluded_folders.len(),
            MAX_LAUNCHER_FOLDERS,
        ),
        LauncherListTab::ExcludedPatterns => (
            core.draft_cfg.launcher_excluded_patterns.len(),
            MAX_LAUNCHER_EXCLUDED_PATTERNS,
        ),
    };
    let count_meta = format!("{} / {}", active_total, active_limit);
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(560),
            top: sy(328),
            right: s(CONTENT_RIGHT),
            bottom: sy(344),
        },
        &count_meta,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Segmented tab labels
    let tab_labels = [
        if core.draft_cfg.launcher_folders.is_empty() {
            "Папки".to_string()
        } else {
            format!("Папки ({})", core.draft_cfg.launcher_folders.len())
        },
        if core.draft_cfg.launcher_excluded_folders.is_empty() {
            "Искл. папки".to_string()
        } else {
            format!(
                "Искл. папки ({})",
                core.draft_cfg.launcher_excluded_folders.len()
            )
        },
        if core.draft_cfg.launcher_excluded_patterns.is_empty() {
            "Маски".to_string()
        } else {
            format!("Маски ({})", core.draft_cfg.launcher_excluded_patterns.len())
        },
    ];
    let active_tab_idx = view.launcher_tab.index();
    for (idx, label) in tab_labels.iter().enumerate() {
        let selected = active_tab_idx == idx;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectLauncherTab(idx));
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_launcher_tabs[idx]),
            label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    // Tab body content (unified fixed list viewport y=428..548 across all 3 tabs)
    match view.launcher_tab {
        LauncherListTab::IncludedFolders => {
            draw_text_line(
                mem_dc,
                fonts.small,
                COL_TEXT_MUTED,
                RECT {
                    left: s(CARD_INNER_LEFT),
                    top: sy(394),
                    right: s(CARD_INNER_RIGHT),
                    bottom: sy(420),
                },
                "Базовые: Меню «Пуск», UWP-приложения, Рабочий стол, Документы, Загрузки",
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            if active_total == 0 {
                draw_text_line(
                    mem_dc,
                    fonts.small,
                    COL_TEXT_DIM,
                    RECT {
                        left: s(CARD_INNER_LEFT),
                        top: sy(430),
                        right: s(CARD_INNER_RIGHT),
                        bottom: sy(458),
                    },
                    "Дополнительные папки и диски не добавлены.",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            } else {
                for abs_idx in view.list_launcher_folders.visible_range() {
                    let row = sr(view.list_launcher_folders.row_rect(abs_idx));
                    let rm = row_delete_btn_rect(row, lay.dpi);
                    if let Some(folder) = core.draft_cfg.launcher_folders.get(abs_idx) {
                        draw_text_line(
                            mem_dc,
                            fonts.small,
                            COL_TEXT_PRIMARY,
                            RECT {
                                left: row.left + s(10),
                                top: row.top,
                                right: rm.left - s(8),
                                bottom: row.bottom,
                            },
                            folder,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS | DT_NOPREFIX,
                        );
                    }
                }
            }
        }
        LauncherListTab::ExcludedFolders => {
            draw_text_line(
                mem_dc,
                fonts.small,
                COL_TEXT_MUTED,
                RECT {
                    left: s(CARD_INNER_LEFT),
                    top: sy(394),
                    right: s(CARD_INNER_RIGHT),
                    bottom: sy(420),
                },
                "Системные, кэши, сборки, DLL/SYS и служебные .exe скрыты автоматически",
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            if active_total == 0 {
                draw_text_line(
                    mem_dc,
                    fonts.small,
                    COL_TEXT_DIM,
                    RECT {
                        left: s(CARD_INNER_LEFT),
                        top: sy(430),
                        right: s(CARD_INNER_RIGHT),
                        bottom: sy(458),
                    },
                    "Пользовательские исключённые папки не заданы.",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            } else {
                for abs_idx in view.list_launcher_excluded_folders.visible_range() {
                    let row = sr(view.list_launcher_excluded_folders.row_rect(abs_idx));
                    let rm = row_delete_btn_rect(row, lay.dpi);
                    if let Some(folder) = core.draft_cfg.launcher_excluded_folders.get(abs_idx) {
                        draw_text_line(
                            mem_dc,
                            fonts.small,
                            COL_TEXT_PRIMARY,
                            RECT {
                                left: row.left + s(10),
                                top: row.top,
                                right: rm.left - s(8),
                                bottom: row.bottom,
                            },
                            folder,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS | DT_NOPREFIX,
                        );
                    }
                }
            }
        }
        LauncherListTab::ExcludedPatterns => {
            draw_inline_input_text(
                mem_dc,
                fonts,
                sr(lay.rect_launcher_pattern_input),
                &view.launcher_pattern_input,
                "Маска (.iso, *.psd, temp_*) через запятую",
                view.launcher_pattern_focused,
                s(9),
                s(1).max(1),
                s(5),
            );

            draw_text_line(
                mem_dc,
                fonts.small,
                if view.hovered == Some(ModuleHitTarget::AddLauncherPattern) {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_SECONDARY
                },
                sr(lay.btn_launcher_add_pattern),
                "Добавить",
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );

            if active_total == 0 {
                draw_text_line(
                    mem_dc,
                    fonts.small,
                    COL_TEXT_DIM,
                    RECT {
                        left: s(CARD_INNER_LEFT),
                        top: sy(430),
                        right: s(CARD_INNER_RIGHT),
                        bottom: sy(458),
                    },
                    "Пользовательские маски не добавлены (встроенный фильтр активен).",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            } else {
                for abs_idx in view.list_launcher_patterns.visible_range() {
                    let row = sr(view.list_launcher_patterns.row_rect(abs_idx));
                    let rm = row_delete_btn_rect(row, lay.dpi);
                    if let Some(pat) = core.draft_cfg.launcher_excluded_patterns.get(abs_idx) {
                        draw_text_line(
                            mem_dc,
                            fonts.keycap,
                            COL_TEXT_PRIMARY,
                            RECT {
                                left: row.left + s(10),
                                top: row.top,
                                right: rm.left - s(8),
                                bottom: row.bottom,
                            },
                            pat,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );
                    }
                }
            }
        }
    }

    // Bottom bar inside card: live index stats + context action + Rebuild Index
    let stats_text = if !core.runtime_synced {
        "Фоновый процесс не запущен".to_string()
    } else if core.runtime_modules.launcher_indexing {
        format!(
            "Индексация… ({})",
            core.runtime_modules.launcher_indexed_count
        )
    } else if core.runtime_modules.launcher_running {
        format!(
            "В индексе: {} шт.",
            core.runtime_modules.launcher_indexed_count
        )
    } else {
        "Модуль выключен".to_string()
    };
    let btn_add = sr(lay.btn_launcher_add_folder);
    draw_text_line(
        mem_dc,
        fonts.small,
        if core.runtime_modules.launcher_indexing {
            COL_ACCENT
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: btn_add.top,
            right: btn_add.left - s(8),
            bottom: btn_add.bottom,
        },
        &stats_text,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let (ctx_label, ctx_target, ctx_enabled) = match view.launcher_tab {
        LauncherListTab::IncludedFolders => (
            "Добавить папки…",
            ModuleHitTarget::AddLauncherFolder,
            true,
        ),
        LauncherListTab::ExcludedFolders => (
            "Исключить папки…",
            ModuleHitTarget::AddLauncherExcludedFolder,
            true,
        ),
        LauncherListTab::ExcludedPatterns => (
            "Очистить маски",
            ModuleHitTarget::ClearLauncherPatterns,
            !core.draft_cfg.launcher_excluded_patterns.is_empty(),
        ),
    };
    draw_text_line(
        mem_dc,
        fonts.small,
        if !ctx_enabled {
            COL_TEXT_DIM
        } else if view.hovered == Some(ctx_target) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_add,
        ctx_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.hovered == Some(ModuleHitTarget::RebuildLauncherIndex) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        sr(lay.btn_launcher_rebuild),
        "Перестроить индекс",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Section 3: Custom Aliases & Snippets inline editor
    let total_aliases = core.draft_cfg.launcher_aliases.len();

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(612),
            right: s(560),
            bottom: sy(628),
        },
        "Алиасы и сниппеты",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let alias_meta = if view.alias_filter_visible(total_aliases) && view.alias_filter_active() {
        format!(
            "{} из {}",
            view.list_launcher_aliases.total_count, total_aliases
        )
    } else {
        format!("{} / {}", total_aliases, MAX_LAUNCHER_ALIASES)
    };
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(560),
            top: sy(612),
            right: s(CONTENT_RIGHT),
            bottom: sy(628),
        },
        &alias_meta,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let pad_x = s(9);
    let caret_w = s(1).max(1);
    let caret_pad_y = s(5);
    draw_inline_input_text(
        mem_dc,
        fonts,
        sr(lay.rect_alias_name_input),
        &view.launcher_alias_name,
        "Имя (напр. gh)",
        view.launcher_alias_field == Some(LauncherAliasField::Name),
        pad_x,
        caret_w,
        caret_pad_y,
    );
    for (idx, &(kind, label)) in LAUNCHER_ALIAS_KIND_PRESETS.iter().enumerate() {
        let selected = view.launcher_alias_kind == kind;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectLauncherAliasKind(idx));
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_alias_kinds[idx]),
            label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
    let val_placeholder = match view.launcher_alias_kind {
        LauncherAliasKind::Url => "https://example.com",
        LauncherAliasKind::Path => "C:\\Users\\Name\\Downloads\\",
        LauncherAliasKind::Command => "> lock или notepad.exe /arg",
        LauncherAliasKind::Snippet => "Текст сниппета (\\n — перенос строки)",
        LauncherAliasKind::Auto => "URL, путь, команда (> lock) или сниппет (\\n — перенос)",
    };
    draw_inline_input_text(
        mem_dc,
        fonts,
        sr(lay.rect_alias_value_input),
        &view.launcher_alias_value,
        val_placeholder,
        view.launcher_alias_field == Some(LauncherAliasField::Value),
        pad_x,
        caret_w,
        caret_pad_y,
    );
    draw_inline_input_text(
        mem_dc,
        fonts,
        sr(lay.rect_alias_desc_input),
        &view.launcher_alias_desc,
        "Описание (необязательно)",
        view.launcher_alias_field == Some(LauncherAliasField::Description),
        pad_x,
        caret_w,
        caret_pad_y,
    );

    let is_editing = view
        .launcher_alias_editing
        .is_some_and(|i| i < core.draft_cfg.launcher_aliases.len());
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.hovered == Some(ModuleHitTarget::SaveLauncherAlias) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        sr(lay.alias_save_rect(is_editing)),
        if is_editing {
            "Сохранить"
        } else {
            "Добавить"
        },
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    if is_editing {
        draw_text_line(
            mem_dc,
            fonts.small,
            if view.hovered == Some(ModuleHitTarget::CancelLauncherAliasEdit) {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            },
            sr(lay.btn_alias_cancel),
            "Отмена",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    if view.alias_filter_visible(total_aliases) {
        let f_rect = sr(lay.rect_alias_filter_input);
        let right_bound = if view.launcher_alias_filter.is_empty() {
            f_rect.right
        } else {
            sr(lay.btn_alias_filter_clear).left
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
            &view.launcher_alias_filter,
            "Фильтр по имени, значению или описанию…",
            view.launcher_alias_filter_focused,
            s(6),
            caret_w,
            s(4),
        );
    } else {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(752),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(776),
            },
            "Enter — сохранить · Tab — след. поле",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    if total_aliases == 0 {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_DIM,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(788),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(818),
            },
            "Алиасы не добавлены. Создайте первый выше — он сразу заработает в Win+F.",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else if view.list_launcher_aliases.total_count == 0 {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_DIM,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(788),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(818),
            },
            "По фильтру ничего не найдено.",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        for display_idx in view.list_launcher_aliases.visible_range() {
            let Some(real_idx) = view.alias_real_index(display_idx) else {
                continue;
            };
            let Some(alias) = core.draft_cfg.launcher_aliases.get(real_idx) else {
                continue;
            };
            let row = sr(view.list_launcher_aliases.row_rect(display_idx));
            let resolved = alias.resolved_kind();
            let editing_row = view.launcher_alias_editing == Some(real_idx);
            let show_actions = editing_row
                || matches!(
                    view.hovered,
                    Some(ModuleHitTarget::EditLauncherAlias(i))
                        | Some(ModuleHitTarget::EditLauncherAliasBtn(i))
                        | Some(ModuleHitTarget::RemoveLauncherAlias(i))
                        if i == real_idx
                );
            let preview_right = if show_actions {
                row_edit_btn_rect(row, lay.dpi).left - s(6)
            } else {
                row.right - s(10)
            };

            draw_text_line(
                mem_dc,
                fonts.small,
                COL_TEXT_SECONDARY,
                RECT {
                    left: row.left + s(6),
                    top: row.top + s(4),
                    right: row.left + s(50),
                    bottom: row.bottom - s(4),
                },
                alias_kind_badge(resolved),
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            draw_text_line(
                mem_dc,
                fonts.keycap,
                COL_ACCENT,
                RECT {
                    left: row.left + s(58),
                    top: row.top,
                    right: row.left + s(138),
                    bottom: row.bottom,
                },
                &alias.name,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            let preview_text: String = if !alias.description.is_empty() {
                format!(
                    "{} · {}",
                    alias.description,
                    alias.value.replace('\r', "").replace('\n', " ↵ ")
                )
            } else {
                alias.value.replace('\r', "").replace('\n', " ↵ ")
            };
            draw_text_line(
                mem_dc,
                fonts.small,
                COL_TEXT_PRIMARY,
                RECT {
                    left: row.left + s(146),
                    top: row.top,
                    right: preview_right,
                    bottom: row.bottom,
                },
                &preview_text,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }

    // Section 4: Read-only Search Prefixes reference card
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(1020),
            right: s(CONTENT_RIGHT),
            bottom: sy(1036),
        },
        "Префиксы поиска",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    for (idx, &(prefix, desc)) in LAUNCHER_PREFIX_HINTS.iter().enumerate() {
        let row = (idx / 2) as i32;
        let col = (idx % 2) as i32;
        let bx = if col == 0 { CARD_INNER_LEFT } else { 526 };
        let right_edge = if col == 0 { 512 } else { CARD_INNER_RIGHT };
        let by = 1053 + row * 28;
        draw_text_line(
            mem_dc,
            fonts.keycap,
            COL_ACCENT,
            RECT {
                left: s(bx),
                top: sy(by),
                right: s(bx + 46),
                bottom: sy(by + 20),
            },
            prefix,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_SECONDARY,
            RECT {
                left: s(bx + 56),
                top: sy(by - 2),
                right: s(right_edge),
                bottom: sy(by + 22),
            },
            desc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}
