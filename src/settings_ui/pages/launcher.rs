use super::super::layout::{
    shift_rect_y, CARD_INNER_LEFT, CARD_INNER_RIGHT, CONTENT_LEFT, CONTENT_RIGHT,
    LAUNCHER_FOLDERS_VISIBLE_ROWS, LAUNCHER_MAX_RESULTS_PRESETS, LAUNCHER_PATTERNS_VISIBLE_ROWS,
};
use super::super::module_window::{InlineModuleView, LauncherListTab, ModuleHitTarget};
use super::super::state::{CaptureTarget, SharedSettingsCore, StatusKind, UiFonts};
use crate::config::{sanitize_single_launcher_pattern, MAX_LAUNCHER_EXCLUDED_PATTERNS};
use crate::hotkeys::CommandAction;
use crate::ui_common::{
    draw_bind_button_shape, draw_close_x, draw_subtle_button_shape, draw_text_line,
    draw_toggle_row_shapes, measure_text_width, pt_in_rect, Canvas, COL_ACCENT, COL_BTN_BG,
    COL_BTN_BORDER, COL_BTN_BORDER_HOVER, COL_BTN_PRESS, COL_CARD, COL_CARD_BORDER, COL_DIVIDER,
    COL_ERROR_TEXT, COL_ROW_HOVER, COL_SEGMENT_ACTIVE, COL_SEGMENT_WELL, COL_TEXT_DIM,
    COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use std::cell::RefCell;
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, InvalidateRect, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_PATH_ELLIPSIS, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
};

const LAUNCHER_PREFIX_HINTS: [(&str, &str); 6] = [
    ("=", "Калькулятор и расчёты"),
    ("file:", "Только файлы"),
    (">", "Системные команды"),
    ("dir:", "Только папки"),
    ("app:", "Только приложения"),
    ("win:", "Открытые окна"),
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
            let total = core.draft_cfg.launcher_folders.len();
            let max_scroll = total.saturating_sub(LAUNCHER_FOLDERS_VISIBLE_ROWS);
            let scroll = view.launcher_folders_scroll.min(max_scroll);
            let visible = total
                .saturating_sub(scroll)
                .min(LAUNCHER_FOLDERS_VISIBLE_ROWS);
            for vis_idx in 0..visible {
                if pt_in_rect(lay.launcher_folder_remove_rect(vis_idx), x, y) {
                    return Some(ModuleHitTarget::RemoveLauncherFolder(scroll + vis_idx));
                }
            }
        }
        LauncherListTab::ExcludedFolders => {
            if pt_in_rect(lay.btn_launcher_add_folder, x, y) {
                return Some(ModuleHitTarget::AddLauncherExcludedFolder);
            }
            let total = core.draft_cfg.launcher_excluded_folders.len();
            let max_scroll = total.saturating_sub(LAUNCHER_FOLDERS_VISIBLE_ROWS);
            let scroll = view.launcher_excluded_folders_scroll.min(max_scroll);
            let visible = total
                .saturating_sub(scroll)
                .min(LAUNCHER_FOLDERS_VISIBLE_ROWS);
            for vis_idx in 0..visible {
                if pt_in_rect(lay.launcher_folder_remove_rect(vis_idx), x, y) {
                    return Some(ModuleHitTarget::RemoveLauncherExcludedFolder(
                        scroll + vis_idx,
                    ));
                }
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
            let total = core.draft_cfg.launcher_excluded_patterns.len();
            let max_scroll = total.saturating_sub(LAUNCHER_PATTERNS_VISIBLE_ROWS);
            let scroll = view.launcher_patterns_scroll.min(max_scroll);
            let visible = total
                .saturating_sub(scroll)
                .min(LAUNCHER_PATTERNS_VISIBLE_ROWS);
            for vis_idx in 0..visible {
                if pt_in_rect(lay.launcher_pattern_remove_rect(vis_idx), x, y) {
                    return Some(ModuleHitTarget::RemoveLauncherPattern(scroll + vis_idx));
                }
            }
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
    None
}

pub(in crate::settings_ui) unsafe fn handle_wheel(
    view: &mut InlineModuleView,
    hwnd: HWND,
    core: &Rc<RefCell<SharedSettingsCore>>,
    delta: i16,
    ux: i32,
    uy: i32,
) -> bool {
    if !pt_in_rect(view.layout.card_launcher_folders, ux, uy) {
        return false;
    }
    let (total, visible_cap, scroll_ref) = {
        let c = core.borrow();
        match view.launcher_tab {
            LauncherListTab::IncludedFolders => (
                c.draft_cfg.launcher_folders.len(),
                LAUNCHER_FOLDERS_VISIBLE_ROWS,
                &mut view.launcher_folders_scroll,
            ),
            LauncherListTab::ExcludedFolders => (
                c.draft_cfg.launcher_excluded_folders.len(),
                LAUNCHER_FOLDERS_VISIBLE_ROWS,
                &mut view.launcher_excluded_folders_scroll,
            ),
            LauncherListTab::ExcludedPatterns => (
                c.draft_cfg.launcher_excluded_patterns.len(),
                LAUNCHER_PATTERNS_VISIBLE_ROWS,
                &mut view.launcher_patterns_scroll,
            ),
        }
    };
    let max_scroll = total.saturating_sub(visible_cap);
    if max_scroll == 0 {
        return false;
    }
    let mut changed = false;
    if *scroll_ref > max_scroll {
        *scroll_ref = max_scroll;
        changed = true;
    }
    if delta < 0 && *scroll_ref < max_scroll {
        *scroll_ref += 1;
        changed = true;
    } else if delta > 0 && *scroll_ref > 0 {
        *scroll_ref -= 1;
        changed = true;
    }
    if changed {
        let _ = InvalidateRect(hwnd, None, false);
        return true;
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
            }
            true
        }
        ModuleHitTarget::RemoveLauncherFolder(idx) => {
            if idx < core.draft_cfg.launcher_folders.len() {
                core.draft_cfg.launcher_folders.remove(idx);
                let max_scroll = core
                    .draft_cfg
                    .launcher_folders
                    .len()
                    .saturating_sub(LAUNCHER_FOLDERS_VISIBLE_ROWS);
                view.launcher_folders_scroll = view.launcher_folders_scroll.min(max_scroll);
                core.apply_config_immediately("Обновление списка папок...", None);
            }
            true
        }
        ModuleHitTarget::RemoveLauncherExcludedFolder(idx) => {
            if idx < core.draft_cfg.launcher_excluded_folders.len() {
                core.draft_cfg.launcher_excluded_folders.remove(idx);
                let max_scroll = core
                    .draft_cfg
                    .launcher_excluded_folders
                    .len()
                    .saturating_sub(LAUNCHER_FOLDERS_VISIBLE_ROWS);
                view.launcher_excluded_folders_scroll =
                    view.launcher_excluded_folders_scroll.min(max_scroll);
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
                let max_scroll = core
                    .draft_cfg
                    .launcher_excluded_patterns
                    .len()
                    .saturating_sub(LAUNCHER_PATTERNS_VISIBLE_ROWS);
                view.launcher_patterns_scroll = view.launcher_patterns_scroll.min(max_scroll);
                core.apply_config_immediately("Обновление масок исключений...", None);
            }
            true
        }
        ModuleHitTarget::ClearLauncherPatterns => {
            if !core.draft_cfg.launcher_excluded_patterns.is_empty() {
                core.draft_cfg.launcher_excluded_patterns.clear();
                view.launcher_patterns_scroll = 0;
                core.apply_config_immediately("Очистка пользовательских масок...", None);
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
            let total = core.draft_cfg.launcher_folders.len();
            let max_scroll = total.saturating_sub(LAUNCHER_FOLDERS_VISIBLE_ROWS);
            let scroll = view.launcher_folders_scroll.min(max_scroll);
            let visible = total
                .saturating_sub(scroll)
                .min(LAUNCHER_FOLDERS_VISIBLE_ROWS);
            for vis_idx in 0..visible {
                let abs_idx = scroll + vis_idx;
                let row = sr(lay.launcher_folder_row_rect(vis_idx));
                let rm_rect = sr(lay.launcher_folder_remove_rect(vis_idx));
                let rm_hov =
                    view.hovered == Some(ModuleHitTarget::RemoveLauncherFolder(abs_idx));
                draw_list_row_shape(
                    canvas,
                    row,
                    rm_rect,
                    sf(4.0),
                    sf(0.85),
                    border_w,
                    rm_hov,
                );
            }
        }
        LauncherListTab::ExcludedFolders => {
            let total = core.draft_cfg.launcher_excluded_folders.len();
            let max_scroll = total.saturating_sub(LAUNCHER_FOLDERS_VISIBLE_ROWS);
            let scroll = view.launcher_excluded_folders_scroll.min(max_scroll);
            let visible = total
                .saturating_sub(scroll)
                .min(LAUNCHER_FOLDERS_VISIBLE_ROWS);
            for vis_idx in 0..visible {
                let abs_idx = scroll + vis_idx;
                let row = sr(lay.launcher_folder_row_rect(vis_idx));
                let rm_rect = sr(lay.launcher_folder_remove_rect(vis_idx));
                let rm_hov =
                    view.hovered == Some(ModuleHitTarget::RemoveLauncherExcludedFolder(abs_idx));
                draw_list_row_shape(
                    canvas,
                    row,
                    rm_rect,
                    sf(4.0),
                    sf(0.85),
                    border_w,
                    rm_hov,
                );
            }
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

            let total = core.draft_cfg.launcher_excluded_patterns.len();
            let max_scroll = total.saturating_sub(LAUNCHER_PATTERNS_VISIBLE_ROWS);
            let scroll = view.launcher_patterns_scroll.min(max_scroll);
            let visible = total
                .saturating_sub(scroll)
                .min(LAUNCHER_PATTERNS_VISIBLE_ROWS);
            for vis_idx in 0..visible {
                let abs_idx = scroll + vis_idx;
                let row = sr(lay.launcher_pattern_row_rect(vis_idx));
                let rm_rect = sr(lay.launcher_pattern_remove_rect(vis_idx));
                let rm_hov =
                    view.hovered == Some(ModuleHitTarget::RemoveLauncherPattern(abs_idx));
                draw_list_row_shape(
                    canvas,
                    row,
                    rm_rect,
                    sf(4.0),
                    sf(0.85),
                    border_w,
                    rm_hov,
                );
            }
        }
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(536), COL_DIVIDER);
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

    // Card 3: Read-only Search Prefixes reference card (2 columns x 3 rows)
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
        let by = 625 + row * 28;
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

fn draw_list_row_shape(
    canvas: &mut Canvas,
    row: RECT,
    rm_rect: RECT,
    radius: f32,
    x_scale: f32,
    border_w: f32,
    rm_hov: bool,
) {
    canvas.draw_rounded_box(
        row,
        radius,
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    if rm_hov {
        canvas.draw_rounded_box(rm_rect, radius, COL_ROW_HOVER, None);
    }
    draw_close_x(
        canvas,
        (rm_rect.left + rm_rect.right) as f32 * 0.5,
        (rm_rect.top + rm_rect.bottom) as f32 * 0.5,
        x_scale,
        if rm_hov {
            COL_ERROR_TEXT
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

    let (active_total, active_scroll, active_vis_cap) = match view.launcher_tab {
        LauncherListTab::IncludedFolders => (
            core.draft_cfg.launcher_folders.len(),
            view.launcher_folders_scroll,
            LAUNCHER_FOLDERS_VISIBLE_ROWS,
        ),
        LauncherListTab::ExcludedFolders => (
            core.draft_cfg.launcher_excluded_folders.len(),
            view.launcher_excluded_folders_scroll,
            LAUNCHER_FOLDERS_VISIBLE_ROWS,
        ),
        LauncherListTab::ExcludedPatterns => (
            core.draft_cfg.launcher_excluded_patterns.len(),
            view.launcher_patterns_scroll,
            LAUNCHER_PATTERNS_VISIBLE_ROWS,
        ),
    };
    let max_scroll = active_total.saturating_sub(active_vis_cap);
    let scroll = active_scroll.min(max_scroll);
    if active_total > active_vis_cap {
        let visible = active_total.saturating_sub(scroll).min(active_vis_cap);
        let hint = format!(
            "{}–{} из {} (колесо)",
            scroll + 1,
            (scroll + visible).min(active_total),
            active_total
        );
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
            &hint,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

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

    // Tab body content
    match view.launcher_tab {
        LauncherListTab::IncludedFolders => {
            draw_text_line(
                mem_dc,
                fonts.small,
                COL_TEXT_MUTED,
                RECT {
                    left: s(CARD_INNER_LEFT),
                    top: sy(392),
                    right: s(CARD_INNER_RIGHT),
                    bottom: sy(410),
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
                        top: sy(420),
                        right: s(CARD_INNER_RIGHT),
                        bottom: sy(448),
                    },
                    "Дополнительные папки и диски не добавлены.",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            } else {
                let visible = active_total
                    .saturating_sub(scroll)
                    .min(LAUNCHER_FOLDERS_VISIBLE_ROWS);
                for vis_idx in 0..visible {
                    let abs_idx = scroll + vis_idx;
                    let row = sr(lay.launcher_folder_row_rect(vis_idx));
                    let rm = sr(lay.launcher_folder_remove_rect(vis_idx));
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
                    top: sy(392),
                    right: s(CARD_INNER_RIGHT),
                    bottom: sy(410),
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
                        top: sy(420),
                        right: s(CARD_INNER_RIGHT),
                        bottom: sy(448),
                    },
                    "Пользовательские исключённые папки не заданы.",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            } else {
                let visible = active_total
                    .saturating_sub(scroll)
                    .min(LAUNCHER_FOLDERS_VISIBLE_ROWS);
                for vis_idx in 0..visible {
                    let abs_idx = scroll + vis_idx;
                    let row = sr(lay.launcher_folder_row_rect(vis_idx));
                    let rm = sr(lay.launcher_folder_remove_rect(vis_idx));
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
            let input_rect = sr(lay.rect_launcher_pattern_input);
            let input_text_rect = RECT {
                left: input_rect.left + s(9),
                top: input_rect.top,
                right: input_rect.right - s(9),
                bottom: input_rect.bottom,
            };
            let text_w = if view.launcher_pattern_input.is_empty() {
                0
            } else {
                measure_text_width(mem_dc, fonts.small, &view.launcher_pattern_input)
            };
            let avail_w = (input_text_rect.right - input_text_rect.left).max(1);
            if view.launcher_pattern_input.is_empty() {
                draw_text_line(
                    mem_dc,
                    fonts.small,
                    if view.launcher_pattern_focused {
                        COL_TEXT_MUTED
                    } else {
                        COL_TEXT_DIM
                    },
                    input_text_rect,
                    "Например: *.iso, .psd, temp_*, backup",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            } else if view.launcher_pattern_focused && text_w > avail_w - s(4) {
                let tail_rect = RECT {
                    left: input_text_rect.left,
                    top: input_text_rect.top,
                    right: input_text_rect.right - s(4),
                    bottom: input_text_rect.bottom,
                };
                draw_text_line(
                    mem_dc,
                    fonts.small,
                    COL_TEXT_PRIMARY,
                    tail_rect,
                    &view.launcher_pattern_input,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            } else {
                draw_text_line(
                    mem_dc,
                    fonts.small,
                    COL_TEXT_PRIMARY,
                    input_text_rect,
                    &view.launcher_pattern_input,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
            if view.launcher_pattern_focused {
                let caret_x =
                    (input_text_rect.left + text_w + s(1)).min(input_text_rect.right - s(2));
                let caret_rect = RECT {
                    left: caret_x,
                    top: input_rect.top + s(5),
                    right: caret_x + s(1).max(1),
                    bottom: input_rect.bottom - s(5),
                };
                let brush = CreateSolidBrush(COL_ACCENT);
                if !brush.0.is_null() {
                    let _ = FillRect(mem_dc, &caret_rect, brush);
                    let _ = DeleteObject(brush);
                }
            }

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

            draw_text_line(
                mem_dc,
                fonts.small,
                COL_TEXT_MUTED,
                RECT {
                    left: s(CARD_INNER_LEFT),
                    top: sy(423),
                    right: s(CARD_INNER_RIGHT),
                    bottom: sy(439),
                },
                "Форматы: расширение (.iso, *.psd), имя или маска (*, ?) через запятую",
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            if active_total == 0 {
                draw_text_line(
                    mem_dc,
                    fonts.small,
                    COL_TEXT_DIM,
                    RECT {
                        left: s(CARD_INNER_LEFT),
                        top: sy(448),
                        right: s(CARD_INNER_RIGHT),
                        bottom: sy(476),
                    },
                    "Пользовательские маски не добавлены (встроенный фильтр активен).",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            } else {
                let visible = active_total
                    .saturating_sub(scroll)
                    .min(LAUNCHER_PATTERNS_VISIBLE_ROWS);
                for vis_idx in 0..visible {
                    let abs_idx = scroll + vis_idx;
                    let row = sr(lay.launcher_pattern_row_rect(vis_idx));
                    let rm = sr(lay.launcher_pattern_remove_rect(vis_idx));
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

    // Section 3: Read-only Search Prefixes reference card
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(592),
            right: s(CONTENT_RIGHT),
            bottom: sy(608),
        },
        "Префиксы поиска",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    for (idx, &(prefix, desc)) in LAUNCHER_PREFIX_HINTS.iter().enumerate() {
        let row = (idx / 2) as i32;
        let col = (idx % 2) as i32;
        let bx = if col == 0 { CARD_INNER_LEFT } else { 526 };
        let right_edge = if col == 0 { 512 } else { CARD_INNER_RIGHT };
        let by = 625 + row * 28;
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
