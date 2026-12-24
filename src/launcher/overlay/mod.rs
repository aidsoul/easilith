#[cfg(windows)]
use super::bookmarks::BookmarkSessionCache;
#[cfg(windows)]
use super::calc;
#[cfg(windows)]
use super::commands::{self, RunningProcessEntry};
#[cfg(windows)]
use super::crawler::ComStaGuard;
#[cfg(windows)]
use super::db::LauncherDbCmd;
use super::db::LauncherDbWorker;
#[cfg(windows)]
use super::icons::IconCache;
#[cfg(windows)]
use super::index::{fold_lower, parse_search_filter, SearchFilter};
use super::index::{ItemKind, RamIndex, ResultSection, SearchResult};
#[cfg(windows)]
use super::path_browser;
use crate::clipboard_history::ClipboardHistoryStore;
use crate::config::LauncherAlias;
#[cfg(windows)]
use super::windows_search::{
    activate_open_window, collect_open_windows, search_open_windows, OpenWindowEntry,
};
#[cfg(windows)]
use crate::storage::now_unix_secs;
#[cfg(windows)]
use crate::ui_common::{
    create_ui_font, draw_icon_folder, draw_icon_search, draw_icon_windows, draw_text_line,
    measure_text_width, rgb, to_wide, ui_display_font_face, ui_font_face, Canvas, COL_ACCENT,
    COL_BG, COL_BTN_BORDER, COL_BTN_BORDER_HOVER, COL_CAPTURE_BG, COL_CARD, COL_CARD_ROW_HOVER,
    COL_DIVIDER, COL_MENU_BORDER, COL_ROW_HOVER, COL_SIDEBAR_BG, COL_SUCCESS_TEXT, COL_TEXT_DIM,
    COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY, COL_WARNING_TEXT,
};
#[cfg(windows)]
use std::cell::RefCell;
#[cfg(windows)]
use std::collections::{HashMap, VecDeque};
#[cfg(windows)]
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering},
    Arc, RwLock,
};
use std::thread::{self, JoinHandle};

#[cfg(windows)]
const WM_APP_OVERLAY_TOGGLE: u32 = 0x8021;
#[cfg(windows)]
const WM_APP_OVERLAY_QUIT: u32 = 0x8022;
#[cfg(windows)]
const MAX_QUERY_CHARS: usize = 128;

/// Logical (96-DPI) layout metrics for the Spotlight-style search overlay.
#[cfg(windows)]
const OVERLAY_WIDTH_DIP: i32 = 620;
#[cfg(windows)]
const WINDOW_RADIUS_DIP: f32 = 18.0;
#[cfg(windows)]
const SEARCH_BAR_H_DIP: i32 = 54;
#[cfg(windows)]
const SECTION_HDR_H_DIP: i32 = 24;
#[cfg(windows)]
const ROW_H_DIP: i32 = 46;
#[cfg(windows)]
const NOTICE_H_DIP: i32 = 26;
#[cfg(windows)]
const FOOTER_H_DIP: i32 = 30;
#[cfg(windows)]
const LIST_PAD_Y_DIP: i32 = 6;
#[cfg(windows)]
const EMPTY_HINT_H_DIP: i32 = 58;
/// Transparent layered-window margins around the card so the soft drop shadow never clips.
#[cfg(windows)]
const SHADOW_PAD_X_DIP: i32 = 28;
#[cfg(windows)]
const SHADOW_PAD_TOP_DIP: i32 = 18;
#[cfg(windows)]
const SHADOW_PAD_BOTTOM_DIP: i32 = 38;

#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchMode {
    Normal,
    OpenContainingFolder,
    OpenInTerminal,
    RunAsAdmin,
    KillProcess,
    CopyPath,
    ResetFrecency,
    BrowseFolder,
}

/// Manages the dedicated `easilith-launcher-ui` Win32 message-loop thread for the Win+F overlay.
/// 0.0% idle CPU when hidden (pure blocking `GetMessageW` loop with zero timers).
pub struct LauncherOverlay {
    hwnd_raw: Arc<AtomicIsize>,
    max_results: Arc<AtomicU8>,
    index_recent: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LauncherOverlay {
    pub fn start(
        ram_index: Arc<RwLock<RamIndex>>,
        db_worker: Arc<LauncherDbWorker>,
        indexing_flag: Arc<AtomicBool>,
        aliases: Arc<RwLock<Vec<LauncherAlias>>>,
        clipboard_store: Arc<RwLock<Option<Arc<ClipboardHistoryStore>>>>,
        max_results: u8,
        index_recent: bool,
    ) -> Option<Self> {
        let hwnd_raw = Arc::new(AtomicIsize::new(0));
        let max_results_atom = Arc::new(AtomicU8::new(max_results.clamp(5, 10)));
        let index_recent_atom = Arc::new(AtomicBool::new(index_recent));

        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<bool>(1);
        let t_hwnd = Arc::clone(&hwnd_raw);
        let t_max = Arc::clone(&max_results_atom);
        let t_recent = Arc::clone(&index_recent_atom);

        let handle = thread::Builder::new()
            .name("easilith-launcher-ui".into())
            .spawn(move || {
                #[cfg(windows)]
                run_overlay_thread(
                    t_hwnd,
                    ram_index,
                    db_worker,
                    indexing_flag,
                    aliases,
                    clipboard_store,
                    t_max,
                    t_recent,
                    ready_tx,
                );
                #[cfg(not(windows))]
                {
                    let _ = (
                        t_hwnd,
                        ram_index,
                        db_worker,
                        indexing_flag,
                        aliases,
                        clipboard_store,
                        t_max,
                        t_recent,
                    );
                    let _ = ready_tx.send(true);
                }
            })
            .ok()?;

        let ok = ready_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap_or(false);
        if !ok {
            let _ = handle.join();
            return None;
        }

        Some(Self {
            hwnd_raw,
            max_results: max_results_atom,
            index_recent: index_recent_atom,
            handle: Some(handle),
        })
    }

    /// Toggles overlay visibility (opens if hidden, hides + On-Demand Drop if already visible).
    pub fn toggle(&self) {
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
                    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
                    let _ = PostMessageW(
                        HWND(raw as *mut _),
                        WM_APP_OVERLAY_TOGGLE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }

    pub fn update_config(&self, max_results: u8, index_recent: bool) {
        self.max_results
            .store(max_results.clamp(5, 10), Ordering::Relaxed);
        self.index_recent.store(index_recent, Ordering::Relaxed);
    }
}

impl Drop for LauncherOverlay {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.swap(0, Ordering::AcqRel);
            if raw != 0 {
                unsafe {
                    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
                    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
                    let _ = PostMessageW(
                        HWND(raw as *mut _),
                        WM_APP_OVERLAY_QUIT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

// ============================================================================
// Pure Text-Editing Cursor / Word-Boundary Helpers
// ============================================================================

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Punct,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn char_class(ch: char) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Space
    } else if ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn prev_word_boundary(s: &str, caret: usize) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let mut i = caret.min(chars.len());
    while i > 0 && char_class(chars[i - 1]) == CharClass::Space {
        i -= 1;
    }
    if i == 0 {
        return 0;
    }
    let cls = char_class(chars[i - 1]);
    while i > 0 && char_class(chars[i - 1]) == cls {
        i -= 1;
    }
    i
}

#[cfg_attr(not(windows), allow(dead_code))]
fn next_word_boundary(s: &str, caret: usize) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len();
    let mut i = caret.min(len);
    if i >= len {
        return len;
    }
    let cls = char_class(chars[i]);
    if cls == CharClass::Space {
        while i < len && char_class(chars[i]) == CharClass::Space {
            i += 1;
        }
        return i;
    }
    while i < len && char_class(chars[i]) == cls {
        i += 1;
    }
    while i < len && char_class(chars[i]) == CharClass::Space {
        i += 1;
    }
    i
}

#[cfg_attr(not(windows), allow(dead_code))]
fn word_bounds_at(s: &str, char_idx: usize) -> (usize, usize) {
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len();
    if len == 0 {
        return (0, 0);
    }
    let mut idx = char_idx.min(len - 1);
    if char_idx < len
        && char_class(chars[idx]) == CharClass::Space
        && idx > 0
        && char_class(chars[idx - 1]) != CharClass::Space
    {
        idx -= 1;
    }
    let cls = char_class(chars[idx]);
    let mut start = idx;
    while start > 0 && char_class(chars[start - 1]) == cls {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < len && char_class(chars[end]) == cls {
        end += 1;
    }
    (start, end)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn build_help_prefix_results() -> Vec<SearchResult> {
    vec![
        SearchResult {
            path_key: "Расчёт".into(),
            path_orig: "= ".into(),
            name_orig: "=".into(),
            subtitle: "Калькулятор, единицы (°C/км/ч/px), цвета и dev (uuid, ts, b64, sha256)".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Команды".into(),
            path_orig: "> ".into(),
            name_orig: ">".into(),
            subtitle: "Команды (lock, sleep, kill, history, ocr, play/next, reboot, shutdown)".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Приложения".into(),
            path_orig: "app:".into(),
            name_orig: "app:".into(),
            subtitle: "Поиск только среди приложений".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Файлы".into(),
            path_orig: "file:".into(),
            name_orig: "file:".into(),
            subtitle: "Поиск только по файлам (поддерживает ext:rs, *.pdf)".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Папки".into(),
            path_orig: "dir:".into(),
            name_orig: "dir:".into(),
            subtitle: "Поиск только по папкам (Tab — обзор содержимого)".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Окна".into(),
            path_orig: "win:".into(),
            name_orig: "win:".into(),
            subtitle: "Поиск и переключение между открытыми окнами".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Закладки".into(),
            path_orig: "bm:".into(),
            name_orig: "bm:".into(),
            subtitle: "Закладки браузеров (Chrome, Edge, Brave, Opera, Vivaldi, Яндекс)".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Буфер".into(),
            path_orig: "cb:".into(),
            name_orig: "cb:".into(),
            subtitle: "История буфера обмена (если включён модуль, только в ОЗУ)".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "Обзор".into(),
            path_orig: r"~\".into(),
            name_orig: r"~\".into(),
            subtitle: r"Обзор папок и файлов напрямую (C:\, ~\, %APPDATA%\)".into(),
            kind: ItemKind::HelpPrefix,
            section: ResultSection::HelpPrefixes,
            match_positions: Vec::new(),
            score: 0,
            color_swatch: None,
            window_hwnd: 0,
        },
    ]
}

#[cfg_attr(not(windows), allow(dead_code))]
fn can_open_action_menu(item: &SearchResult) -> bool {
    !matches!(item.kind, ItemKind::HelpPrefix | ItemKind::Action)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn make_action_row(action_id: &str, title: &str, subtitle: String, shortcut: &str) -> SearchResult {
    SearchResult {
        path_key: shortcut.to_string(),
        path_orig: action_id.to_string(),
        name_orig: title.to_string(),
        subtitle,
        kind: ItemKind::Action,
        section: ResultSection::Actions,
        match_positions: Vec::new(),
        score: 0,
        color_swatch: None,
        window_hwnd: 0,
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn build_action_menu_results(target: &SearchResult, target_killable: bool) -> Vec<SearchResult> {
    let mut actions = Vec::with_capacity(8);
    match target.kind {
        ItemKind::File => {
            actions.push(make_action_row(
                "act::open",
                "Открыть файл",
                target.path_orig.clone(),
                "Enter",
            ));
            actions.push(make_action_row(
                "act::folder",
                "Показать в Проводнике",
                "Выделить файл в родительской папке".into(),
                "Ctrl+Enter",
            ));
            actions.push(make_action_row(
                "act::terminal",
                "Открыть папку в терминале",
                "Windows Terminal или PowerShell".into(),
                "Ctrl+T",
            ));
            actions.push(make_action_row(
                "act::copy",
                "Копировать путь",
                target.path_orig.clone(),
                "Ctrl+C",
            ));
            actions.push(make_action_row(
                "act::admin",
                "Запустить от имени администратора",
                "Запросить повышение прав (UAC)".into(),
                "Ctrl+Shift+Enter",
            ));
            actions.push(make_action_row(
                "act::forget",
                "Сбросить рейтинг выдачи",
                "Обнулить счётчик запусков и привязку запросов".into(),
                "Shift+Del",
            ));
        }
        ItemKind::Folder => {
            actions.push(make_action_row(
                "act::open",
                "Открыть в Проводнике",
                target.path_orig.clone(),
                "Enter",
            ));
            actions.push(make_action_row(
                "act::browse",
                "Обзор содержимого в поиске",
                "Перейти внутрь папки без открытия Проводника".into(),
                "Tab",
            ));
            actions.push(make_action_row(
                "act::terminal",
                "Открыть в терминале",
                "Windows Terminal или PowerShell".into(),
                "Ctrl+T",
            ));
            actions.push(make_action_row(
                "act::copy",
                "Копировать путь",
                target.path_orig.clone(),
                "Ctrl+C",
            ));
            actions.push(make_action_row(
                "act::forget",
                "Сбросить рейтинг выдачи",
                "Обнулить счётчик открытий и привязку запросов".into(),
                "Shift+Del",
            ));
        }
        ItemKind::DesktopApp => {
            actions.push(make_action_row(
                "act::open",
                "Запустить приложение",
                target.path_orig.clone(),
                "Enter",
            ));
            actions.push(make_action_row(
                "act::admin",
                "Запустить от имени администратора",
                "Запросить повышение прав (UAC)".into(),
                "Ctrl+Shift+Enter",
            ));
            actions.push(make_action_row(
                "act::folder",
                "Показать расположение",
                "Открыть папку приложения в Проводнике".into(),
                "Ctrl+Enter",
            ));
            actions.push(make_action_row(
                "act::terminal",
                "Открыть папку в терминале",
                "Windows Terminal или PowerShell".into(),
                "Ctrl+T",
            ));
            actions.push(make_action_row(
                "act::copy",
                "Копировать путь",
                target.path_orig.clone(),
                "Ctrl+C",
            ));
            if target_killable {
                actions.push(make_action_row(
                    "act::kill",
                    "Завершить процесс",
                    "Принудительно остановить исполняемый файл".into(),
                    "Ctrl+K",
                ));
            }
            actions.push(make_action_row(
                "act::forget",
                "Сбросить рейтинг выдачи",
                "Обнулить счётчик запусков и привязку запросов".into(),
                "Shift+Del",
            ));
        }
        ItemKind::UwpApp => {
            actions.push(make_action_row(
                "act::open",
                "Запустить приложение",
                target.subtitle.clone(),
                "Enter",
            ));
            actions.push(make_action_row(
                "act::copy",
                "Копировать AUMID",
                target.path_orig.clone(),
                "Ctrl+C",
            ));
            actions.push(make_action_row(
                "act::forget",
                "Сбросить рейтинг выдачи",
                "Обнулить счётчик запусков и привязку запросов".into(),
                "Shift+Del",
            ));
        }
        ItemKind::OpenWindow => {
            actions.push(make_action_row(
                "act::open",
                "Переключиться на окно",
                target.name_orig.clone(),
                "Enter",
            ));
            actions.push(make_action_row(
                "act::kill",
                "Завершить процесс окна",
                "Принудительно закрыть процесс (taskkill /f)".into(),
                "Ctrl+K",
            ));
            if !target.path_orig.is_empty() {
                actions.push(make_action_row(
                    "act::folder",
                    "Показать исполняемый файл",
                    target.path_orig.clone(),
                    "Ctrl+Enter",
                ));
                actions.push(make_action_row(
                    "act::terminal",
                    "Открыть папку процесса в терминале",
                    "Windows Terminal или PowerShell".into(),
                    "Ctrl+T",
                ));
                actions.push(make_action_row(
                    "act::admin",
                    "Запустить экземпляр от админа",
                    target.path_orig.clone(),
                    "Ctrl+Shift+Enter",
                ));
                actions.push(make_action_row(
                    "act::copy",
                    "Копировать путь процесса",
                    target.path_orig.clone(),
                    "Ctrl+C",
                ));
            }
        }
        ItemKind::Url | ItemKind::Bookmark => {
            actions.push(make_action_row(
                "act::open",
                "Открыть в браузере",
                target.path_orig.clone(),
                "Enter",
            ));
            actions.push(make_action_row(
                "act::copy",
                "Копировать ссылку",
                target.path_orig.clone(),
                "Ctrl+C",
            ));
        }
        ItemKind::Calculator | ItemKind::Color | ItemKind::Snippet => {
            actions.push(make_action_row(
                "act::copy",
                "Копировать в буфер обмена",
                target.path_orig.clone(),
                "Enter",
            ));
        }
        ItemKind::Clipboard => {
            actions.push(make_action_row(
                "act::copy",
                "Копировать в буфер обмена",
                target.subtitle.clone(),
                "Enter",
            ));
            actions.push(make_action_row(
                "act::clip_del",
                "Удалить из истории буфера",
                "Удалить выбранную запись из ОЗУ".into(),
                "Shift+Del",
            ));
        }
        ItemKind::Command => {
            actions.push(make_action_row(
                "act::open",
                "Выполнить команду",
                target.subtitle.clone(),
                "Enter",
            ));
        }
        ItemKind::HelpPrefix | ItemKind::Action => {}
    }
    actions
}

// ============================================================================
// Native Win32 Overlay Implementation
// ============================================================================


#[cfg(windows)]
mod win32_overlay;

#[cfg(windows)]
use win32_overlay::run_overlay_thread;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn char_to_byte_idx_handles_ascii_and_cyrillic() {
        let s = "= привет + 12";
        assert_eq!(char_to_byte_idx(s, 0), 0);
        assert_eq!(char_to_byte_idx(s, 2), 2);
        // "привет" is 6 Cyrillic chars (2 bytes each -> 12 bytes)
        assert_eq!(char_to_byte_idx(s, 8), 14);
        assert_eq!(char_to_byte_idx(s, 99), s.len());
        assert_eq!(&s[char_to_byte_idx(s, 2)..char_to_byte_idx(s, 8)], "привет");
    }

    #[test]
    fn word_navigation_on_math_expression() {
        let expr = "= 1920*9/16 + 100";
        // Backward steps from end (17)
        assert_eq!(prev_word_boundary(expr, 17), 14); // before "100"
        assert_eq!(prev_word_boundary(expr, 14), 12); // before "+"
        assert_eq!(prev_word_boundary(expr, 12), 9); // before "16"
        assert_eq!(prev_word_boundary(expr, 9), 8); // before "/"
        assert_eq!(prev_word_boundary(expr, 8), 7); // before "9"
        assert_eq!(prev_word_boundary(expr, 7), 6); // before "*"
        assert_eq!(prev_word_boundary(expr, 6), 2); // before "1920"
        assert_eq!(prev_word_boundary(expr, 2), 0); // before "="
        assert_eq!(prev_word_boundary(expr, 0), 0);

        // Forward steps from start (0)
        assert_eq!(next_word_boundary(expr, 0), 2); // start of "1920"
        assert_eq!(next_word_boundary(expr, 2), 6); // start of "*"
        assert_eq!(next_word_boundary(expr, 6), 7); // start of "9"
        assert_eq!(next_word_boundary(expr, 7), 8); // start of "/"
        assert_eq!(next_word_boundary(expr, 8), 9); // start of "16"
        assert_eq!(next_word_boundary(expr, 9), 12); // start of "+"
        assert_eq!(next_word_boundary(expr, 12), 14); // start of "100"
        assert_eq!(next_word_boundary(expr, 14), 17); // end
    }

    #[test]
    fn word_bounds_at_selects_token_under_cursor() {
        let expr = "= 1920*9/16 + 100";
        assert_eq!(word_bounds_at(expr, 3), (2, 6)); // "1920"
        assert_eq!(word_bounds_at(expr, 6), (6, 7)); // "*"
        assert_eq!(word_bounds_at(expr, 11), (9, 11)); // space right after "16" -> selects "16"
        assert_eq!(word_bounds_at(expr, 17), (14, 17)); // past end -> selects "100"
        assert_eq!(word_bounds_at("", 0), (0, 0));
    }

    #[test]
    fn help_prefix_results_contain_all_prefixes() {
        let items = build_help_prefix_results();
        assert_eq!(items.len(), 9);
        let prefixes: Vec<&str> = items.iter().map(|i| i.path_orig.as_str()).collect();
        assert_eq!(
            prefixes,
            vec!["= ", "> ", "app:", "file:", "dir:", "win:", "bm:", "cb:", r"~\"]
        );
        assert!(items.iter().all(|i| i.kind == ItemKind::HelpPrefix));
        assert!(items.iter().all(|i| i.section == ResultSection::HelpPrefixes));
    }

    #[test]
    fn action_menu_builds_contextual_actions() {
        let folder = SearchResult {
            path_key: r"c:\projects".into(),
            path_orig: r"C:\Projects".into(),
            name_orig: "Projects".into(),
            subtitle: r"C:\".into(),
            kind: ItemKind::Folder,
            section: ResultSection::None,
            match_positions: Vec::new(),
            score: 100,
            color_swatch: None,
            window_hwnd: 0,
        };
        assert!(can_open_action_menu(&folder));
        let actions = build_action_menu_results(&folder, false);
        let ids: Vec<&str> = actions.iter().map(|a| a.path_orig.as_str()).collect();
        assert!(ids.contains(&"act::open"));
        assert!(ids.contains(&"act::browse"));
        assert!(ids.contains(&"act::terminal"));
        assert!(ids.contains(&"act::copy"));
        assert!(ids.contains(&"act::forget"));
    }
}

