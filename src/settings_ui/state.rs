use super::layout::{
    ShellLayout, SystemPageLayout, ACTIVE_MODULE_COUNT, HOTKEYS_GROUP_CURSOR,
    HOTKEYS_GROUP_EDITOR, HOTKEYS_GROUP_LAUNCHER, HOTKEYS_GROUP_PROCESS_KILLER,
    HOTKEYS_GROUP_SCREENSHOTS, HOTKEYS_GROUP_TILING, HOTKEYS_GROUP_WINDOWS,
    HOTKEYS_GROUP_WINDOW_SNAP,
};
use super::module_window::InlineModuleView;
use super::virtual_list::InnerListId;
use crate::config::{
    sync_autostart, AltTabPositionMode, AppConfig, ImageViewerWheelMode, TaskbarMonitorMode,
};
use crate::hotkeys::CommandAction;
use crate::storage::AppProfileRecord;
use crate::icon::render_rgba;
use crate::image_viewer::{query_windows_association_status, AssociationStatus};
use crate::ipc::{
    ActiveModulesSnapshot, DiagLogEntryWire, InputCaptureKind, IpcClient, IpcRequest, UpdatePhase,
    UpdateStatusSnapshot,
};
use crate::monitors::enumerate_monitors;
use crate::shortcuts::{
    query_all_shortcut_statuses, ShortcutLocation, ShortcutStatusMatrix, ShortcutTarget,
};
use crate::ui_common::{
    create_ui_font, create_ui_font_underlined, pt_in_rect, ui_display_font_face, ui_font_face,
    Canvas, COL_ACCENT, COL_SUCCESS_TEXT, COL_TEXT_DIM, COL_TEXT_MUTED,
};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, DeleteObject, InvalidateRect, HFONT};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetCursorPos, IsWindow, LoadCursorW, SetTimer, HCURSOR, HICON, IDC_ARROW,
    IDC_HAND, IDC_IBEAM,
};

pub(super) const STATUS_CLEAR_TIMER_ID: usize = 3;
pub(super) const STATUS_CLEAR_DELAY_MS: u32 = 2200;

pub(super) const AUTHOR_GITHUB_URL: &str = "https://github.com/aidsoul";
pub(super) const AUTHOR_EMAIL: &str = "work-aidsoul@outlook.com";
pub(super) const AUTHOR_EMAIL_MAILTO: &str = "mailto:work-aidsoul@outlook.com";

pub(super) const MAX_SEARCH_QUERY_CHARS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ModuleCategory {
    All = 0,
    WindowsAndScreen = 1,
    Graphics = 2,
    SearchAndTools = 3,
}

impl ModuleCategory {
    pub(super) const NAV_ITEMS: [ModuleCategory; 4] = [
        ModuleCategory::All,
        ModuleCategory::WindowsAndScreen,
        ModuleCategory::Graphics,
        ModuleCategory::SearchAndTools,
    ];

    pub(super) const fn display_name(self) -> &'static str {
        match self {
            ModuleCategory::All => "Все модули",
            ModuleCategory::WindowsAndScreen => "Окна и экран",
            ModuleCategory::Graphics => "Графика",
            ModuleCategory::SearchAndTools => "Поиск и инструменты",
        }
    }

    pub(super) const fn description(self) -> &'static str {
        match self {
            ModuleCategory::All => "Обзор всех модулей с быстрым переключением",
            ModuleCategory::WindowsAndScreen => "Жесты, окна, Alt+Tab, панели задач и курсор",
            ModuleCategory::Graphics => "Скриншоты, просмотр и редактирование изображений",
            ModuleCategory::SearchAndTools => "Быстрый поиск приложений, файлов и утилиты",
        }
    }

    /// Static count of modules belonging to this category (zero allocations).
    pub(super) const fn module_count(self) -> usize {
        match self {
            ModuleCategory::All => ACTIVE_MODULE_COUNT,
            ModuleCategory::WindowsAndScreen => 8,
            ModuleCategory::Graphics => 3,
            ModuleCategory::SearchAndTools => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ModuleId {
    TitlebarGestures = 0,
    Hotkeys = 1,
    FreeCursor = 2,
    AltTab = 3,
    WindowMemory = 4,
    Screenshots = 5,
    SecondaryTaskbar = 6,
    ImageViewer = 7,
    Launcher = 8,
    ImageEditor = 9,
    WindowSnap = 10,
    AppProfiles = 11,
    ClipboardHistory = 12,
    ProcessKiller = 13,
}

/// Static compile-time module metadata for instant sidebar search and category grouping
/// with zero heap allocations and zero disk I/O.
#[derive(Debug, Clone, Copy)]
pub(super) struct ModuleMeta {
    pub(super) id: ModuleId,
    pub(super) category: ModuleCategory,
    pub(super) name: &'static str,
    pub(super) subtitle: &'static str,
    pub(super) keywords: &'static str,
    pub(super) actions: &'static [CommandAction],
    pub(super) on_demand: bool,
}

/// Ordered static registry grouped cleanly by category for predictable, scalable presentation
/// (10..30+ modules without sidebar scrolling).
pub(super) const MODULE_REGISTRY: [ModuleMeta; ACTIVE_MODULE_COUNT] = [
    // Category: Окна и экран
    ModuleMeta {
        id: ModuleId::TitlebarGestures,
        category: ModuleCategory::WindowsAndScreen,
        name: "Жесты заголовка окна",
        subtitle: "Перенос окон и прозрачность действиями по заголовку",
        keywords: "жесты заголовок окна перенос монитор прозрачность колесо пкм скм titlebar gestures opacity transfer mouse",
        actions: &[],
        on_demand: false,
    },
    ModuleMeta {
        id: ModuleId::Hotkeys,
        category: ModuleCategory::WindowsAndScreen,
        name: "Управление окнами",
        subtitle: "Горячие клавиши для перемещения, сетки, закрепления и скрытия окон",
        keywords: "управление окнами горячие клавиши хоткеи аккорд префикс перемещение закрепление поверх всех трей центр без рамок сетка половины четверти трети пресет tiling grid hotkeys chords prefix windows pin tray fullscreen",
        actions: &HOTKEYS_GROUP_WINDOWS,
        on_demand: false,
    },
    ModuleMeta {
        id: ModuleId::WindowMemory,
        category: ModuleCategory::WindowsAndScreen,
        name: "Память позиций окон",
        subtitle: "Запоминание позиций окон и список исключений",
        keywords: "память позиций окон запоминание восстановление исключения история sqlite window memory positions exclusions",
        actions: &[],
        on_demand: false,
    },
    ModuleMeta {
        id: ModuleId::AltTab,
        category: ModuleCategory::WindowsAndScreen,
        name: "Переключатель Alt+Tab",
        subtitle: "Выбор монитора для системного переключателя Alt+Tab",
        keywords: "переключатель alt+tab alttab монитор экран курсор окна switcher monitor",
        actions: &[],
        on_demand: false,
    },
    ModuleMeta {
        id: ModuleId::SecondaryTaskbar,
        category: ModuleCategory::WindowsAndScreen,
        name: "Панели задач",
        subtitle: "Автопрозрачность панелей задач и плавное появление при наведении",
        keywords: "панели задач таскбар автопрозрачность скрытие наведение мониторы taskbar fade transparency",
        actions: &[],
        on_demand: false,
    },
    ModuleMeta {
        id: ModuleId::WindowSnap,
        category: ModuleCategory::WindowsAndScreen,
        name: "Умное прилипание и действия",
        subtitle: "Магнитное прилипание окон, перетаскивание Alt+мышь, меню и свертывание",
        keywords: "прилипание магнит окна altsnap snap autosnap перетаскивание ресайз заголовок roll меню задний план без рамки",
        actions: &HOTKEYS_GROUP_WINDOW_SNAP,
        on_demand: false,
    },
    ModuleMeta {
        id: ModuleId::AppProfiles,
        category: ModuleCategory::WindowsAndScreen,
        name: "Профили приложений",
        subtitle: "Правила для .exe: безрамочный режим, свободный курсор и исключения",
        keywords: "профили приложений правила exe borderless рамка свободный курсор исключения snap память sqlite app_profiles",
        actions: &[],
        on_demand: false,
    },
    ModuleMeta {
        id: ModuleId::FreeCursor,
        category: ModuleCategory::WindowsAndScreen,
        name: "Свободный курсор",
        subtitle: "Свободный выход курсора за пределы окна в 3D-играх",
        keywords: "свободный курсор игры 3d clipcursor выход монитор free cursor mouse games",
        actions: &HOTKEYS_GROUP_CURSOR,
        on_demand: false,
    },
    // Category: Графика
    ModuleMeta {
        id: ModuleId::Screenshots,
        category: ModuleCategory::Graphics,
        name: "Скриншоты",
        subtitle: "Снимки экрана, окон и области без нагрузки в простое",
        keywords: "скриншоты снимки экрана область окно история галерея буфер png webp jpeg dxgi wgc screenshots capture закрепить pin ocr текст лупа пипетка цвет таймер задержка прокрутка scrolling длинный склейка",
        actions: &HOTKEYS_GROUP_SCREENSHOTS,
        on_demand: true,
    },
    ModuleMeta {
        id: ModuleId::ImageViewer,
        category: ModuleCategory::Graphics,
        name: "Просмотр изображений",
        subtitle: "Быстрый просмотр фото и замена стандартного средства Windows",
        keywords: "просмотр изображений фото картинки ассоциации windows png jpg webp gif ico viewer photo",
        actions: &[],
        on_demand: true,
    },
    ModuleMeta {
        id: ModuleId::ImageEditor,
        category: ModuleCategory::Graphics,
        name: "Редактор изображений",
        subtitle: "Обрезка, вырезание и перемещение фрагментов, аннотации и зум/пан",
        keywords: "редактор изображений аннотации обрезка вырезание кисть рисование зум ярлык поворот отразить размер editor paint crop draw rotate flip resize",
        actions: &HOTKEYS_GROUP_EDITOR,
        on_demand: true,
    },
    // Category: Поиск и инструменты
    ModuleMeta {
        id: ModuleId::Launcher,
        category: ModuleCategory::SearchAndTools,
        name: "Быстрый поиск",
        subtitle: "Мгновенный поиск приложений и файлов по Win+F без нагрузки в простое",
        keywords: "быстрый поиск лаунчер запуск приложения файлы индекс gitignore win+f launcher search files apps алиасы сниппеты конвертер",
        actions: &HOTKEYS_GROUP_LAUNCHER,
        on_demand: false,
    },
    ModuleMeta {
        id: ModuleId::ClipboardHistory,
        category: ModuleCategory::SearchAndTools,
        name: "История буфера обмена",
        subtitle: "Опциональная буферизация текста только в ОЗУ без паролей и записи на диск",
        keywords: "буфер обмена история clipboard history ttl cb: озу ram пароли исключения",
        actions: &[],
        on_demand: false,
    },
    ModuleMeta {
        id: ModuleId::ProcessKiller,
        category: ModuleCategory::SearchAndTools,
        name: "Завершение процессов",
        subtitle: "Принудительное закрытие зависших приложений по хоткею или клику",
        keywords: "завершение процессов убить процесс закрыть зависло зависшее окно прицел kill process terminate hung ghost taskkiller xkill",
        actions: &HOTKEYS_GROUP_PROCESS_KILLER,
        on_demand: true,
    },
];

impl ModuleId {
    pub(super) const ALL: [ModuleId; ACTIVE_MODULE_COUNT] = [
        ModuleId::TitlebarGestures,
        ModuleId::Hotkeys,
        ModuleId::WindowMemory,
        ModuleId::AltTab,
        ModuleId::SecondaryTaskbar,
        ModuleId::WindowSnap,
        ModuleId::AppProfiles,
        ModuleId::FreeCursor,
        ModuleId::Screenshots,
        ModuleId::ImageViewer,
        ModuleId::ImageEditor,
        ModuleId::Launcher,
        ModuleId::ClipboardHistory,
        ModuleId::ProcessKiller,
    ];

    pub(super) const fn meta(self) -> &'static ModuleMeta {
        let mut i = 0;
        while i < MODULE_REGISTRY.len() {
            if MODULE_REGISTRY[i].id as usize == self as usize {
                return &MODULE_REGISTRY[i];
            }
            i += 1;
        }
        &MODULE_REGISTRY[0]
    }

    pub(super) const fn category(self) -> ModuleCategory {
        self.meta().category
    }

    pub(super) const fn display_name(self) -> &'static str {
        self.meta().name
    }

    pub(super) const fn subtitle(self) -> &'static str {
        self.meta().subtitle
    }

    pub(super) const fn on_demand(self) -> bool {
        self.meta().on_demand
    }

    pub(super) const fn enable_label(self) -> &'static str {
        "Включить модуль"
    }
}

/// Fixed-capacity list of module IDs (zero heap allocation for category / search filtering).
#[derive(Debug, Clone, Copy)]
pub(super) struct ModuleListBuf {
    items: [ModuleId; ACTIVE_MODULE_COUNT],
    len: usize,
}

impl ModuleListBuf {
    pub(super) const fn empty() -> Self {
        Self {
            items: [ModuleId::TitlebarGestures; ACTIVE_MODULE_COUNT],
            len: 0,
        }
    }

    #[inline]
    pub(super) fn push(&mut self, id: ModuleId) {
        if self.len < ACTIVE_MODULE_COUNT {
            self.items[self.len] = id;
            self.len += 1;
        }
    }

    #[inline]
    pub(super) fn as_slice(&self) -> &[ModuleId] {
        &self.items[..self.len]
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Checks if `haystack` contains `needle_lower` case-insensitively (supports ASCII and Cyrillic).
fn contains_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        if n.len() > h.len() {
            return false;
        }
        return h.windows(n.len()).any(|w| {
            w.iter()
                .zip(n.iter())
                .all(|(&a, &b)| a.to_ascii_lowercase() == b)
        });
    }
    haystack.to_lowercase().contains(needle_lower)
}

/// Instant filter over the static `MODULE_REGISTRY` by module name, category, keywords,
/// and live configured hotkeys/triggers from `cfg`.
pub(super) fn filter_modules_by_query(cfg: &AppConfig, query: &str) -> ModuleListBuf {
    let mut out = ModuleListBuf::empty();
    let trimmed = query.trim();
    if trimmed.is_empty() {
        for meta in &MODULE_REGISTRY {
            out.push(meta.id);
        }
        return out;
    }

    let query_lower = trimmed.to_lowercase();
    for meta in &MODULE_REGISTRY {
        let mut all_tokens_match = true;
        for token in query_lower.split_whitespace() {
            if token.is_empty() {
                continue;
            }
            let mut token_hit = contains_case_insensitive(meta.name, token)
                || contains_case_insensitive(meta.category.display_name(), token)
                || contains_case_insensitive(meta.keywords, token);

            if !token_hit && !meta.actions.is_empty() {
                for &action in meta.actions {
                    if let Some(binding) = cfg.hotkey_for_action(action) {
                        let label = binding.format_display();
                        if contains_case_insensitive(&label, token) {
                            token_hit = true;
                            break;
                        }
                    }
                }
            }

            if !token_hit && meta.id == ModuleId::TitlebarGestures {
                let triggers = [
                    cfg.parsed_transfer_trigger().format_display(),
                    cfg.parsed_opacity_up_trigger().format_display(),
                    cfg.parsed_opacity_down_trigger().format_display(),
                ];
                if triggers.iter().any(|t| contains_case_insensitive(t, token)) {
                    token_hit = true;
                }
            }

            if !token_hit {
                all_tokens_match = false;
                break;
            }
        }
        if all_tokens_match {
            out.push(meta.id);
        }
    }

    out
}

pub(super) fn list_modules_for_category(
    core: &SharedSettingsCore,
    category: ModuleCategory,
    only_active: bool,
) -> ModuleListBuf {
    let mut out = ModuleListBuf::empty();
    for meta in &MODULE_REGISTRY {
        if category != ModuleCategory::All && meta.category != category {
            continue;
        }
        if only_active && !core.module_enabled(meta.id) {
            continue;
        }
        out.push(meta.id);
    }
    out
}

#[derive(Debug, Clone)]
pub(super) struct AltTabDropdownOption {
    pub(super) mode: AltTabPositionMode,
    pub(super) monitor_id: String,
    pub(super) label: String,
}

pub(super) fn build_alt_tab_options(cfg: &AppConfig) -> Vec<AltTabDropdownOption> {
    let mut opts = vec![
        AltTabDropdownOption {
            mode: AltTabPositionMode::System,
            monitor_id: String::new(),
            label: "Системный (по умолчанию)".into(),
        },
        AltTabDropdownOption {
            mode: AltTabPositionMode::CursorMonitor,
            monitor_id: String::new(),
            label: "На экране с курсором".into(),
        },
        AltTabDropdownOption {
            mode: AltTabPositionMode::AllMonitors,
            monitor_id: String::new(),
            label: "На всех экранах".into(),
        },
    ];

    let monitors = enumerate_monitors();
    let mut matched_saved_monitor = false;
    for (idx, mon) in monitors.iter().enumerate() {
        if cfg.alt_tab_mode == AltTabPositionMode::SpecificMonitor
            && !cfg.alt_tab_monitor_id.is_empty()
            && mon.device_id.eq_ignore_ascii_case(&cfg.alt_tab_monitor_id)
        {
            matched_saved_monitor = true;
        }
        opts.push(AltTabDropdownOption {
            mode: AltTabPositionMode::SpecificMonitor,
            monitor_id: mon.device_id.clone(),
            label: mon.display_label(idx + 1),
        });
    }

    if cfg.alt_tab_mode == AltTabPositionMode::SpecificMonitor
        && !cfg.alt_tab_monitor_id.is_empty()
        && !matched_saved_monitor
    {
        opts.push(AltTabDropdownOption {
            mode: AltTabPositionMode::SpecificMonitor,
            monitor_id: cfg.alt_tab_monitor_id.clone(),
            label: "Отключённый экран".into(),
        });
    }

    opts
}

#[derive(Debug, Clone)]
pub(super) struct TaskbarMonitorDropdownOption {
    pub(super) mode: TaskbarMonitorMode,
    pub(super) monitor_id: String,
    pub(super) label: String,
}

pub(super) fn build_taskbar_monitor_options(cfg: &AppConfig) -> Vec<TaskbarMonitorDropdownOption> {
    let mut opts = vec![
        TaskbarMonitorDropdownOption {
            mode: TaskbarMonitorMode::AllSecondary,
            monitor_id: String::new(),
            label: "Только доп. экраны (по умолчанию)".into(),
        },
        TaskbarMonitorDropdownOption {
            mode: TaskbarMonitorMode::AllMonitors,
            monitor_id: String::new(),
            label: "На всех экранах".into(),
        },
    ];

    let monitors = enumerate_monitors();
    let mut matched_saved_monitor = false;
    for (idx, mon) in monitors.iter().enumerate() {
        if cfg.secondary_taskbar_monitor_mode == TaskbarMonitorMode::SpecificMonitor
            && !cfg.secondary_taskbar_monitor_id.is_empty()
            && mon
                .device_id
                .eq_ignore_ascii_case(&cfg.secondary_taskbar_monitor_id)
        {
            matched_saved_monitor = true;
        }
        let mut label = mon.display_label(idx + 1);
        if mon.is_primary && !label.contains("(основной)") {
            label.push_str(" (основной)");
        }
        opts.push(TaskbarMonitorDropdownOption {
            mode: TaskbarMonitorMode::SpecificMonitor,
            monitor_id: mon.device_id.clone(),
            label,
        });
    }

    if cfg.secondary_taskbar_monitor_mode == TaskbarMonitorMode::SpecificMonitor
        && !cfg.secondary_taskbar_monitor_id.is_empty()
        && !matched_saved_monitor
    {
        opts.push(TaskbarMonitorDropdownOption {
            mode: TaskbarMonitorMode::SpecificMonitor,
            monitor_id: cfg.secondary_taskbar_monitor_id.clone(),
            label: "Отключённый экран".into(),
        });
    }

    opts
}

#[inline]
pub(super) fn taskbar_alpha_to_percent(alpha: u8) -> u8 {
    if alpha <= 1 {
        0
    } else if alpha >= 255 {
        100
    } else {
        (((alpha as u16) * 100 + 127) / 255).clamp(1, 99) as u8
    }
}

#[inline]
pub(super) fn taskbar_percent_to_alpha(pct: u8) -> u8 {
    if pct == 0 {
        1
    } else if pct >= 100 {
        255
    } else {
        (((pct as u16) * 255 + 50) / 100).clamp(1, 255) as u8
    }
}

pub(super) fn step_taskbar_alpha(current_alpha: u8, delta_steps: i32, fine: bool) -> u8 {
    let step = if fine { 1 } else { 5 };
    let cur_pct = taskbar_alpha_to_percent(current_alpha) as i32;
    let next_pct = (cur_pct + delta_steps * step).clamp(0, 95) as u8;
    taskbar_percent_to_alpha(next_pct)
}

pub(super) fn step_taskbar_delay(current_ms: u32, delta_steps: i32, fine: bool) -> u32 {
    let step = if fine { 10 } else { 50 };
    ((current_ms as i32) + delta_steps * step).clamp(0, 5000) as u32
}

pub(super) fn format_taskbar_delay_ms(ms: u32) -> String {
    if ms >= 1000 && ms % 1000 == 0 {
        format!("{} с", ms / 1000)
    } else if ms >= 1000 {
        let secs = format!("{:.2}", ms as f32 / 1000.0);
        let trimmed = secs.trim_end_matches('0').trim_end_matches('.');
        format!("{} с", trimmed)
    } else {
        format!("{} мс", ms)
    }
}

/// Unified hit target for the two-column shell (sidebar, category/search lists, system page,
/// scrollbar, and delegated inline module controls).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ShellHitTarget {
    // Sidebar
    SearchBox,
    SearchClear,
    NavCategory(ModuleCategory),
    NavSystem,
    // Right pane scrollbar
    Scrollbar,
    // Category / Search header & rows
    FilterAll,
    FilterActive,
    HeaderClearSearch,
    OpenModuleSettings(ModuleId),
    ToggleModule(ModuleId),
    // System page controls
    ToggleAutostart,
    ToggleAutoUpdates,
    CheckUpdates,
    InstallUpdate,
    SkipUpdate,
    OpenReleaseNotes,
    ToggleAutoShortcuts,
    ToggleShortcut(ShortcutTarget, ShortcutLocation),
    ExportConfig,
    ImportConfig,
    ResetAllSettings,
    RefreshDiagLogs,
    CopyDiagLogs,
    ClearDiagLogs,
    OpenAuthorGithub,
    OpenAuthorEmail,
    // Active module detail page controls
    Module(super::module_window::ModuleHitTarget),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CaptureTarget {
    Transfer,
    OpacityUp,
    OpacityDown,
    Hotkey(usize),
    ChordPrefix,
    ChordKey(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StatusKind {
    Idle,
    Capturing,
    Notice,
    Error,
}

/// Ephemeral state held ONLY while viewing a category list (`ActivePage::Category`).
pub(super) struct CategoryPageState {
    pub(super) category: ModuleCategory,
    pub(super) only_active: bool,
    pub(super) scroll_y: i32,
}

/// Ephemeral state held ONLY while sidebar search is active (`ActivePage::Search`).
pub(super) struct SearchPageState {
    pub(super) matched: ModuleListBuf,
    pub(super) scroll_y: i32,
}

/// Ephemeral state held ONLY while viewing the System section (`ActivePage::System`).
pub(super) struct SystemPageState {
    pub(super) layout: SystemPageLayout,
    pub(super) scroll_y: i32,
}

/// Origin remembered when opening a module page so `Esc` / Mouse Back returns naturally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReturnTarget {
    Category {
        category: ModuleCategory,
        only_active: bool,
    },
    Search,
}

/// Strict single-active-page state machine: only the currently displayed page exists in memory.
/// Switching pages immediately drops the previous page's layout, scroll state, and transient buffers.
pub(super) enum ActivePage {
    Category(CategoryPageState),
    Search(SearchPageState),
    Module {
        view: Box<InlineModuleView>,
        return_to: ReturnTarget,
    },
    System(SystemPageState),
}

impl ActivePage {
    pub(super) fn scroll_y(&self) -> i32 {
        match self {
            ActivePage::Category(p) => p.scroll_y,
            ActivePage::Search(p) => p.scroll_y,
            ActivePage::Module { view, .. } => view.scroll_y,
            ActivePage::System(p) => p.scroll_y,
        }
    }

    pub(super) fn set_scroll_y(&mut self, next: i32) {
        match self {
            ActivePage::Category(p) => p.scroll_y = next,
            ActivePage::Search(p) => p.scroll_y = next,
            ActivePage::Module { view, .. } => view.scroll_y = next,
            ActivePage::System(p) => p.scroll_y = next,
        }
    }

    pub(super) fn active_module(&self) -> Option<ModuleId> {
        match self {
            ActivePage::Module { view, .. } => Some(view.module),
            _ => None,
        }
    }

    pub(super) fn is_system(&self) -> bool {
        matches!(self, ActivePage::System(_))
    }

    pub(super) fn active_sidebar_category(&self) -> Option<ModuleCategory> {
        match self {
            ActivePage::Category(p) => Some(p.category),
            ActivePage::Module { view, .. } => Some(view.module.category()),
            ActivePage::Search(_) | ActivePage::System(_) => None,
        }
    }
}

/// Reusable RAII bundle of DPI-scaled GDI fonts shared across the Settings window.
pub(super) struct UiFonts {
    pub(super) title: HFONT,
    pub(super) section: HFONT,
    pub(super) body: HFONT,
    pub(super) body_semi: HFONT,
    pub(super) keycap: HFONT,
    pub(super) small: HFONT,
    pub(super) small_underline: HFONT,
}

impl UiFonts {
    pub(super) unsafe fn new(dpi: i32) -> Self {
        let face_text = ui_font_face();
        let face_display = ui_display_font_face();
        Self {
            title: create_ui_font(dpi, 14, 600, face_display),
            section: create_ui_font(dpi, 9, 600, face_text),
            body: create_ui_font(dpi, 10, 400, face_text),
            body_semi: create_ui_font(dpi, 10, 600, face_text),
            keycap: create_ui_font(dpi, 9, 600, face_text),
            small: create_ui_font(dpi, 9, 400, face_text),
            small_underline: create_ui_font_underlined(dpi, 9, 400, face_text),
        }
    }

    pub(super) unsafe fn recreate(&mut self, dpi: i32) {
        self.destroy_fonts();
        *self = Self::new(dpi);
    }

    unsafe fn destroy_fonts(&mut self) {
        for font in [
            &mut self.title,
            &mut self.section,
            &mut self.body,
            &mut self.body_semi,
            &mut self.keycap,
            &mut self.small,
            &mut self.small_underline,
        ] {
            if !font.0.is_null() {
                let _ = DeleteObject(*font);
                *font = HFONT::default();
            }
        }
    }
}

impl Drop for UiFonts {
    fn drop(&mut self) {
        // SAFETY: Frees all GDI font objects owned by this window.
        unsafe {
            self.destroy_fonts();
        }
    }
}

/// Single-threaded shared state for `EasilithSettingsWindow` inside `--settings`.
/// All heavy OS queries (monitors, running EXEs, registry file associations, `.lnk` shortcuts)
/// are loaded strictly on demand when their owning section is opened.
pub(super) struct SharedSettingsCore {
    pub(super) main_hwnd: HWND,
    pub(super) ipc_client: Option<IpcClient>,
    pub(super) runtime_modules: ActiveModulesSnapshot,
    pub(super) runtime_synced: bool,
    pub(super) modules_timer_active: bool,
    pub(super) pending_applies: VecDeque<(AppConfig, Option<String>)>,
    pub(super) initial_autostart: bool,
    pub(super) applied_cfg: AppConfig,
    pub(super) draft_cfg: AppConfig,
    // Lazily populated caches (empty/None on startup; populated only on entering the owning view)
    pub(super) alt_tab_options: Vec<AltTabDropdownOption>,
    pub(super) taskbar_monitor_options: Vec<TaskbarMonitorDropdownOption>,
    pub(super) running_exes: Vec<String>,
    pub(super) app_profiles: Vec<AppProfileRecord>,
    pub(super) image_viewer_assoc_status: Option<AssociationStatus>,
    pub(super) shortcut_statuses: Option<ShortcutStatusMatrix>,
    pub(super) diag_logs: Vec<DiagLogEntryWire>,
    pub(super) hotkey_audit_issues: Vec<String>,
    pub(super) update_status: UpdateStatusSnapshot,
    pub(super) capturing: Option<CaptureTarget>,
    pub(super) status_text: String,
    pub(super) status_kind: StatusKind,
    pub(super) status_generation: u64,
    pub(super) status_timer_gen: u64,
}

impl SharedSettingsCore {
    pub(super) fn new(initial_cfg: AppConfig, ipc_client: Option<IpcClient>) -> Self {
        let initial_autostart = initial_cfg.run_at_startup;
        Self {
            main_hwnd: HWND::default(),
            ipc_client,
            runtime_modules: ActiveModulesSnapshot::default(),
            runtime_synced: false,
            modules_timer_active: false,
            pending_applies: VecDeque::new(),
            initial_autostart,
            applied_cfg: initial_cfg.clone(),
            draft_cfg: initial_cfg,
            alt_tab_options: Vec::new(),
            taskbar_monitor_options: Vec::new(),
            running_exes: Vec::new(),
            app_profiles: Vec::new(),
            image_viewer_assoc_status: None,
            shortcut_statuses: None,
            diag_logs: Vec::new(),
            hotkey_audit_issues: Vec::new(),
            update_status: UpdateStatusSnapshot::default(),
            capturing: None,
            status_text: String::new(),
            status_kind: StatusKind::Idle,
            status_generation: 0,
            status_timer_gen: 0,
        }
    }

    pub(super) fn refresh_image_viewer_assoc_status(&mut self) {
        self.image_viewer_assoc_status = Some(query_windows_association_status());
    }

    pub(super) fn image_viewer_assoc(&self) -> AssociationStatus {
        self.image_viewer_assoc_status
            .unwrap_or(AssociationStatus::NotRegistered)
    }

    pub(super) fn refresh_shortcut_statuses(&mut self) {
        self.shortcut_statuses = Some(query_all_shortcut_statuses());
    }

    pub(super) fn shortcuts_matrix(&self) -> ShortcutStatusMatrix {
        self.shortcut_statuses.unwrap_or_default()
    }

    /// Releases lazily-loaded transient OS query buffers when leaving a section.
    pub(super) fn release_page_caches(&mut self) {
        if !self.alt_tab_options.is_empty() {
            self.alt_tab_options.clear();
            self.alt_tab_options.shrink_to_fit();
        }
        if !self.taskbar_monitor_options.is_empty() {
            self.taskbar_monitor_options.clear();
            self.taskbar_monitor_options.shrink_to_fit();
        }
        if !self.running_exes.is_empty() {
            self.running_exes.clear();
            self.running_exes.shrink_to_fit();
        }
        if !self.app_profiles.is_empty() {
            self.app_profiles.clear();
            self.app_profiles.shrink_to_fit();
        }
        if !self.diag_logs.is_empty() {
            self.diag_logs.clear();
            self.diag_logs.shrink_to_fit();
        }
        if !self.hotkey_audit_issues.is_empty() {
            self.hotkey_audit_issues.clear();
            self.hotkey_audit_issues.shrink_to_fit();
        }
    }

    pub(super) fn refresh_hotkey_audit(&mut self) {
        self.hotkey_audit_issues = self.draft_cfg.audit_hotkeys("config.toml");
    }

    pub(super) fn merged_diag_logs(&self) -> Vec<DiagLogEntryWire> {
        let mut merged = self.diag_logs.clone();
        for e in crate::diag_log::recent_entries() {
            merged.push(DiagLogEntryWire {
                unix_secs: e.unix_secs,
                pid: e.pid,
                level: e.level.as_str().to_string(),
                component: e.component.to_string(),
                message: e.message,
            });
        }
        merged.sort_by_key(|e| e.unix_secs);
        if merged.len() > 64 {
            let drain = merged.len() - 64;
            merged.drain(..drain);
        }
        merged
    }

    pub(super) fn merged_hotkey_issues(&self) -> Vec<String> {
        let mut combined = self.runtime_modules.hotkey_conflicts.clone();
        for item in &self.hotkey_audit_issues {
            if !combined.contains(item) {
                combined.push(item.clone());
            }
        }
        combined
    }

    pub(super) fn set_status(&mut self, kind: StatusKind, text: impl Into<String>) {
        self.status_kind = kind;
        self.status_text = text.into();
        self.status_generation = self.status_generation.wrapping_add(1);
    }

    pub(super) fn clear_status(&mut self) {
        self.status_kind = StatusKind::Idle;
        self.status_text.clear();
        self.status_generation = self.status_generation.wrapping_add(1);
    }

    pub(super) fn all_open_hwnds(&self) -> Vec<HWND> {
        if !self.main_hwnd.0.is_null() {
            vec![self.main_hwnd]
        } else {
            Vec::new()
        }
    }

    pub(super) fn cancel_capture(&mut self) {
        if self.capturing.take().is_some() {
            if let Some(client) = self.ipc_client.as_ref() {
                let _ = client.send(IpcRequest::CancelInputCapture);
            }
            if self.status_kind == StatusKind::Capturing {
                self.clear_status();
            }
        }
    }

    pub(super) fn begin_capture(
        &mut self,
        target: CaptureTarget,
        kind: InputCaptureKind,
        prompt: String,
    ) {
        if let Some(client) = self.ipc_client.as_ref() {
            if client.is_connected() && client.send(IpcRequest::BeginInputCapture(kind)) {
                self.capturing = Some(target);
                self.set_status(StatusKind::Capturing, prompt);
                return;
            }
        }
        self.capturing = None;
        self.set_status(
            StatusKind::Notice,
            "Для перехвата клавиш и кнопок мыши запустите фоновый процесс Easilith.",
        );
    }

    pub(super) fn module_enabled(&self, module: ModuleId) -> bool {
        match module {
            ModuleId::TitlebarGestures => self.draft_cfg.enable_titlebar_gestures,
            ModuleId::Hotkeys => self.draft_cfg.enable_hotkeys,
            ModuleId::FreeCursor => self.draft_cfg.enable_free_cursor_module,
            ModuleId::AltTab => self.draft_cfg.enable_alt_tab_module,
            ModuleId::WindowMemory => self.draft_cfg.remember_window_positions,
            ModuleId::Screenshots => self.draft_cfg.enable_screenshots_module,
            ModuleId::SecondaryTaskbar => self.draft_cfg.enable_secondary_taskbar_fade,
            ModuleId::ImageViewer => self.draft_cfg.enable_image_viewer_module,
            ModuleId::Launcher => self.draft_cfg.enable_launcher_module,
            ModuleId::ImageEditor => self.draft_cfg.enable_image_editor_module,
            ModuleId::WindowSnap => self.draft_cfg.enable_window_snap_module,
            ModuleId::AppProfiles => self.draft_cfg.enable_app_profiles_module,
            ModuleId::ClipboardHistory => self.draft_cfg.enable_clipboard_history,
            ModuleId::ProcessKiller => self.draft_cfg.enable_process_killer_module,
        }
    }

    pub(super) fn enabled_modules_count(&self) -> usize {
        ModuleId::ALL
            .iter()
            .filter(|&&m| self.module_enabled(m))
            .count()
    }

    pub(super) fn toggle_module(&mut self, module: ModuleId) {
        match module {
            ModuleId::TitlebarGestures => {
                self.draft_cfg.enable_titlebar_gestures = !self.draft_cfg.enable_titlebar_gestures;
            }
            ModuleId::Hotkeys => {
                self.draft_cfg.enable_hotkeys = !self.draft_cfg.enable_hotkeys;
            }
            ModuleId::FreeCursor => {
                self.draft_cfg.enable_free_cursor_module =
                    !self.draft_cfg.enable_free_cursor_module;
            }
            ModuleId::AltTab => {
                self.draft_cfg.enable_alt_tab_module = !self.draft_cfg.enable_alt_tab_module;
            }
            ModuleId::WindowMemory => {
                self.draft_cfg.remember_window_positions =
                    !self.draft_cfg.remember_window_positions;
            }
            ModuleId::Screenshots => {
                self.draft_cfg.enable_screenshots_module =
                    !self.draft_cfg.enable_screenshots_module;
            }
            ModuleId::SecondaryTaskbar => {
                self.draft_cfg.enable_secondary_taskbar_fade =
                    !self.draft_cfg.enable_secondary_taskbar_fade;
            }
            ModuleId::ImageViewer => {
                self.draft_cfg.enable_image_viewer_module =
                    !self.draft_cfg.enable_image_viewer_module;
            }
            ModuleId::Launcher => {
                self.draft_cfg.enable_launcher_module = !self.draft_cfg.enable_launcher_module;
            }
            ModuleId::ImageEditor => {
                self.draft_cfg.enable_image_editor_module =
                    !self.draft_cfg.enable_image_editor_module;
            }
            ModuleId::WindowSnap => {
                self.draft_cfg.enable_window_snap_module =
                    !self.draft_cfg.enable_window_snap_module;
            }
            ModuleId::AppProfiles => {
                self.draft_cfg.enable_app_profiles_module =
                    !self.draft_cfg.enable_app_profiles_module;
            }
            ModuleId::ClipboardHistory => {
                self.draft_cfg.enable_clipboard_history =
                    !self.draft_cfg.enable_clipboard_history;
            }
            ModuleId::ProcessKiller => {
                self.draft_cfg.enable_process_killer_module =
                    !self.draft_cfg.enable_process_killer_module;
            }
        }
    }

    pub(super) fn applied_module_enabled(&self, module: ModuleId) -> bool {
        match module {
            ModuleId::TitlebarGestures => self.applied_cfg.enable_titlebar_gestures,
            ModuleId::Hotkeys => self.applied_cfg.enable_hotkeys,
            ModuleId::FreeCursor => self.applied_cfg.enable_free_cursor_module,
            ModuleId::AltTab => self.applied_cfg.enable_alt_tab_module,
            ModuleId::WindowMemory => self.applied_cfg.remember_window_positions,
            ModuleId::Screenshots => self.applied_cfg.enable_screenshots_module,
            ModuleId::SecondaryTaskbar => self.applied_cfg.enable_secondary_taskbar_fade,
            ModuleId::ImageViewer => self.applied_cfg.enable_image_viewer_module,
            ModuleId::Launcher => self.applied_cfg.enable_launcher_module,
            ModuleId::ImageEditor => self.applied_cfg.enable_image_editor_module,
            ModuleId::WindowSnap => self.applied_cfg.enable_window_snap_module,
            ModuleId::AppProfiles => self.applied_cfg.enable_app_profiles_module,
            ModuleId::ClipboardHistory => self.applied_cfg.enable_clipboard_history,
            ModuleId::ProcessKiller => self.applied_cfg.enable_process_killer_module,
        }
    }

    /// Resets only the configuration fields owned by `module` back to factory defaults.
    pub(super) fn reset_module_to_default(&mut self, module: ModuleId) {
        let def = AppConfig::default();
        match module {
            ModuleId::TitlebarGestures => {
                self.draft_cfg.enable_titlebar_gestures = def.enable_titlebar_gestures;
                self.draft_cfg.enable_middle_click_transfer = def.enable_middle_click_transfer;
                self.draft_cfg.enable_wheel_opacity = def.enable_wheel_opacity;
                self.draft_cfg.transfer_trigger = def.transfer_trigger;
                self.draft_cfg.opacity_up_trigger = def.opacity_up_trigger;
                self.draft_cfg.opacity_down_trigger = def.opacity_down_trigger;
            }
            ModuleId::Hotkeys => {
                self.draft_cfg.enable_hotkeys = def.enable_hotkeys;
                self.draft_cfg
                    .reset_hotkeys_for_actions(&HOTKEYS_GROUP_WINDOWS);
                self.draft_cfg
                    .reset_hotkeys_for_actions(&HOTKEYS_GROUP_TILING);
                self.draft_cfg.reset_chords_to_default();
            }
            ModuleId::FreeCursor => {
                self.draft_cfg.enable_free_cursor_module = def.enable_free_cursor_module;
                self.draft_cfg.enable_cursor_edge_smoothing = def.enable_cursor_edge_smoothing;
                self.draft_cfg.free_cursor_interval_ms = def.free_cursor_interval_ms;
                self.draft_cfg
                    .reset_hotkeys_for_actions(&HOTKEYS_GROUP_CURSOR);
            }
            ModuleId::AltTab => {
                self.draft_cfg.enable_alt_tab_module = def.enable_alt_tab_module;
                self.draft_cfg.alt_tab_mode = def.alt_tab_mode;
                self.draft_cfg.alt_tab_monitor_id = def.alt_tab_monitor_id;
                self.alt_tab_options = build_alt_tab_options(&self.draft_cfg);
            }
            ModuleId::WindowMemory => {
                self.draft_cfg.remember_window_positions = def.remember_window_positions;
                self.draft_cfg.window_memory_restore_after_wake =
                    def.window_memory_restore_after_wake;
                self.draft_cfg.window_memory_exclusions = def.window_memory_exclusions;
            }
            ModuleId::Screenshots => {
                self.draft_cfg.enable_screenshots_module = def.enable_screenshots_module;
                self.draft_cfg.screenshots_copy_to_clipboard = def.screenshots_copy_to_clipboard;
                self.draft_cfg.screenshots_format = def.screenshots_format;
                self.draft_cfg.screenshots_quality = def.screenshots_quality;
                self.draft_cfg.screenshots_dir = def.screenshots_dir;
                self.draft_cfg.screenshots_folder_mode = def.screenshots_folder_mode;
                self.draft_cfg.screenshots_preview_duration_sec =
                    def.screenshots_preview_duration_sec;
                self.draft_cfg.screenshots_delay_sec = def.screenshots_delay_sec;
                self.draft_cfg
                    .reset_hotkeys_for_actions(&HOTKEYS_GROUP_SCREENSHOTS);
            }
            ModuleId::SecondaryTaskbar => {
                self.draft_cfg.enable_secondary_taskbar_fade = def.enable_secondary_taskbar_fade;
                self.draft_cfg.secondary_taskbar_idle_alpha = def.secondary_taskbar_idle_alpha;
                self.draft_cfg.secondary_taskbar_leave_delay_ms =
                    def.secondary_taskbar_leave_delay_ms;
                self.draft_cfg.secondary_taskbar_monitor_mode = def.secondary_taskbar_monitor_mode;
                self.draft_cfg.secondary_taskbar_monitor_id = def.secondary_taskbar_monitor_id;
                self.taskbar_monitor_options = build_taskbar_monitor_options(&self.draft_cfg);
            }
            ModuleId::ImageViewer => {
                self.draft_cfg.enable_image_viewer_module = def.enable_image_viewer_module;
                self.draft_cfg.image_viewer_single_instance = def.image_viewer_single_instance;
                self.draft_cfg.image_viewer_wheel_mode = def.image_viewer_wheel_mode;
                self.draft_cfg.image_viewer_checkerboard = def.image_viewer_checkerboard;
            }
            ModuleId::Launcher => {
                self.draft_cfg.enable_launcher_module = def.enable_launcher_module;
                self.draft_cfg.launcher_folders = def.launcher_folders;
                self.draft_cfg.launcher_excluded_folders = def.launcher_excluded_folders;
                self.draft_cfg.launcher_excluded_patterns = def.launcher_excluded_patterns;
                self.draft_cfg.launcher_respect_gitignore = def.launcher_respect_gitignore;
                self.draft_cfg.launcher_max_results = def.launcher_max_results;
                self.draft_cfg.launcher_index_recent = def.launcher_index_recent;
                self.draft_cfg
                    .reset_hotkeys_for_actions(&HOTKEYS_GROUP_LAUNCHER);
            }
            ModuleId::ImageEditor => {
                self.draft_cfg.enable_image_editor_module = def.enable_image_editor_module;
                self.draft_cfg.image_editor_cut_transparent = def.image_editor_cut_transparent;
                self.draft_cfg.image_editor_checkerboard = def.image_editor_checkerboard;
                self.draft_cfg.image_editor_launch_mode = def.image_editor_launch_mode;
                self.draft_cfg.image_editor_default_format = def.image_editor_default_format;
                self.draft_cfg
                    .reset_hotkeys_for_actions(&HOTKEYS_GROUP_EDITOR);
            }
            ModuleId::WindowSnap => {
                self.draft_cfg.enable_window_snap_module = def.enable_window_snap_module;
                self.draft_cfg.window_snap_enabled = def.window_snap_enabled;
                self.draft_cfg.window_snap_to_screen = def.window_snap_to_screen;
                self.draft_cfg.window_snap_to_windows = def.window_snap_to_windows;
                self.draft_cfg.window_snap_distance_px = def.window_snap_distance_px;
                self.draft_cfg.window_snap_shift_bypass = def.window_snap_shift_bypass;
                self.draft_cfg.window_snap_modifier = def.window_snap_modifier;
                self.draft_cfg.window_snap_lmb_action = def.window_snap_lmb_action;
                self.draft_cfg.window_snap_rmb_action = def.window_snap_rmb_action;
                self.draft_cfg.window_snap_mmb_action = def.window_snap_mmb_action;
                self.draft_cfg.window_snap_x1_action = def.window_snap_x1_action;
                self.draft_cfg.window_snap_x2_action = def.window_snap_x2_action;
                self.draft_cfg
                    .reset_hotkeys_for_actions(&HOTKEYS_GROUP_WINDOW_SNAP);
            }
            ModuleId::AppProfiles => {
                self.draft_cfg.enable_app_profiles_module = def.enable_app_profiles_module;
            }
            ModuleId::ClipboardHistory => {
                self.draft_cfg.enable_clipboard_history = def.enable_clipboard_history;
                self.draft_cfg.clipboard_history_max_items = def.clipboard_history_max_items;
                self.draft_cfg.clipboard_history_ttl_minutes = def.clipboard_history_ttl_minutes;
                self.draft_cfg.clipboard_history_max_entry_bytes =
                    def.clipboard_history_max_entry_bytes;
            }
            ModuleId::ProcessKiller => {
                self.draft_cfg.enable_process_killer_module = def.enable_process_killer_module;
                self.draft_cfg.process_killer_show_toast = def.process_killer_show_toast;
                self.draft_cfg.process_killer_protected_exes = def.process_killer_protected_exes;
                self.draft_cfg
                    .reset_hotkeys_for_actions(&HOTKEYS_GROUP_PROCESS_KILLER);
            }
        }
    }

    /// Resets the entire application configuration across all modules back to factory defaults.
    pub(super) fn reset_all_to_default(&mut self) {
        self.draft_cfg = AppConfig::default();
        self.release_page_caches();
    }

    /// Allocation-free status dot color for Pass 1 canvas drawing.
    pub(super) fn module_row_dot_color(&self, module: ModuleId) -> COLORREF {
        if !self.module_enabled(module) {
            return COL_TEXT_DIM;
        }
        if !self.runtime_synced {
            return COL_TEXT_MUTED;
        }
        if self.module_enabled(module) != self.applied_module_enabled(module) {
            return COL_ACCENT;
        }
        let m = &self.runtime_modules;
        match module {
            ModuleId::TitlebarGestures => {
                let active = (self.applied_cfg.titlebar_needs_mouse_hook() && m.mouse_hook_active)
                    || (self.applied_cfg.titlebar_needs_keyboard_hook() && m.keyboard_hook_active);
                if active {
                    COL_SUCCESS_TEXT
                } else {
                    COL_TEXT_MUTED
                }
            }
            ModuleId::Hotkeys => {
                if self.applied_cfg.has_active_window_hotkeys() && m.keyboard_hook_active {
                    COL_SUCCESS_TEXT
                } else {
                    COL_TEXT_MUTED
                }
            }
            ModuleId::FreeCursor => {
                if m.free_cursor_running {
                    COL_ACCENT
                } else {
                    COL_SUCCESS_TEXT
                }
            }
            ModuleId::AltTab => {
                if m.alt_tab_running {
                    COL_SUCCESS_TEXT
                } else {
                    COL_TEXT_MUTED
                }
            }
            ModuleId::WindowMemory => {
                if m.window_memory_running {
                    COL_SUCCESS_TEXT
                } else {
                    COL_TEXT_MUTED
                }
            }
            ModuleId::Screenshots => {
                if m.screenshots_busy {
                    COL_ACCENT
                } else {
                    COL_TEXT_MUTED
                }
            }
            ModuleId::SecondaryTaskbar => {
                if m.secondary_taskbar_running
                    && m.secondary_taskbar_count > 0
                    && m.mouse_hook_active
                {
                    COL_SUCCESS_TEXT
                } else {
                    COL_TEXT_MUTED
                }
            }
            ModuleId::ImageViewer => {
                if m.image_viewer_open {
                    COL_ACCENT
                } else if self.image_viewer_assoc_status == Some(AssociationStatus::Registered) {
                    COL_SUCCESS_TEXT
                } else {
                    COL_TEXT_MUTED
                }
            }
            ModuleId::Launcher => {
                if m.launcher_indexing {
                    COL_ACCENT
                } else if m.launcher_running && m.keyboard_hook_active {
                    COL_SUCCESS_TEXT
                } else {
                    COL_TEXT_MUTED
                }
            }
            ModuleId::ImageEditor => {
                if m.image_editor_open {
                    COL_ACCENT
                } else {
                    COL_TEXT_MUTED
                }
            }
            ModuleId::WindowSnap => {
                let active = m.window_snap_running
                    || (self.applied_cfg.window_snap_needs_mouse_hook() && m.mouse_hook_active)
                    || (self.applied_cfg.has_active_window_snap_hotkeys() && m.keyboard_hook_active);
                if active {
                    COL_SUCCESS_TEXT
                } else {
                    COL_TEXT_MUTED
                }
            }
            ModuleId::AppProfiles => {
                if m.app_profiles_running || m.app_profiles_count > 0 {
                    COL_SUCCESS_TEXT
                } else {
                    COL_TEXT_MUTED
                }
            }
            ModuleId::ClipboardHistory => {
                if m.clipboard_history_running {
                    COL_SUCCESS_TEXT
                } else {
                    COL_TEXT_MUTED
                }
            }
            ModuleId::ProcessKiller => {
                if m.process_killer_picker_open {
                    COL_ACCENT
                } else {
                    COL_TEXT_MUTED
                }
            }
        }
    }

    /// Short 1–2 parameter subtitle shown directly beneath the module name in category/search rows.
    /// Never triggers disk I/O or OS monitor enumeration.
    pub(super) fn module_row_subtitle(&self, module: ModuleId) -> String {
        if !self.module_enabled(module) {
            return "Выключен".into();
        }

        match module {
            ModuleId::TitlebarGestures => {
                let tr_on = self.draft_cfg.enable_middle_click_transfer;
                let op_on = self.draft_cfg.enable_wheel_opacity;
                match (tr_on, op_on) {
                    (true, true) => format!(
                        "{} · Прозрачность колесом",
                        self.draft_cfg.parsed_transfer_trigger().format_display()
                    ),
                    (true, false) => self.draft_cfg.parsed_transfer_trigger().format_display(),
                    (false, true) => "Прозрачность колесом".to_string(),
                    (false, false) => "Жесты выключены".to_string(),
                }
            }
            ModuleId::Hotkeys => {
                let active = HOTKEYS_GROUP_WINDOWS
                    .iter()
                    .chain(HOTKEYS_GROUP_TILING.iter())
                    .filter(|&&a| self.draft_cfg.hotkey_for_action(a).is_some())
                    .count();
                let total = HOTKEYS_GROUP_WINDOWS.len() + HOTKEYS_GROUP_TILING.len();
                if self.draft_cfg.enable_hotkey_chords {
                    format!(
                        "Комбинаций: {} из {} · Аккорды ({})",
                        active,
                        total,
                        self.draft_cfg.chord_prefix_label()
                    )
                } else {
                    format!("Комбинаций: {} из {}", active, total)
                }
            }
            ModuleId::FreeCursor => format!(
                "{} мс · {}",
                self.draft_cfg.free_cursor_interval_ms,
                self.draft_cfg
                    .hotkey_label_for_action(CommandAction::ToggleFreeCursor)
            ),
            ModuleId::AltTab => match self.draft_cfg.alt_tab_mode {
                AltTabPositionMode::System => "Системный".into(),
                AltTabPositionMode::CursorMonitor => "На экране с курсором".into(),
                AltTabPositionMode::AllMonitors => "На всех экранах".into(),
                AltTabPositionMode::SpecificMonitor => "Выбранный экран".into(),
            },
            ModuleId::WindowMemory => {
                let excl = self.draft_cfg.window_memory_exclusions.len();
                if self.runtime_synced {
                    format!(
                        "Записей: {} · Исключений: {}",
                        self.runtime_modules.saved_window_entries, excl
                    )
                } else {
                    format!("Исключений: {}", excl)
                }
            }
            ModuleId::Screenshots => {
                let fmt = if self.draft_cfg.screenshots_format.supports_quality() {
                    format!(
                        "{} {}%",
                        self.draft_cfg.screenshots_format.display_name(),
                        self.draft_cfg.screenshots_quality
                    )
                } else {
                    "PNG".into()
                };
                let clip = if self.draft_cfg.screenshots_copy_to_clipboard {
                    "Буфер"
                } else {
                    "Файл"
                };
                if self.draft_cfg.screenshots_delay_sec > 0 {
                    format!(
                        "{} · {} · {} с",
                        fmt, clip, self.draft_cfg.screenshots_delay_sec
                    )
                } else {
                    format!("{} · {}", fmt, clip)
                }
            }
            ModuleId::SecondaryTaskbar => {
                let pct = taskbar_alpha_to_percent(self.draft_cfg.secondary_taskbar_idle_alpha);
                let delay =
                    format_taskbar_delay_ms(self.draft_cfg.secondary_taskbar_leave_delay_ms);
                format!("Непрозрачность {}% · {}", pct, delay)
            }
            ModuleId::ImageViewer => {
                let wheel_label = match self.draft_cfg.image_viewer_wheel_mode {
                    ImageViewerWheelMode::Zoom => "Колесо: масштаб",
                    ImageViewerWheelMode::Navigate => "Колесо: листать",
                };
                let win_mode = if self.draft_cfg.image_viewer_single_instance {
                    "Одно окно"
                } else {
                    "Несколько окон"
                };
                format!("{} · {}", wheel_label, win_mode)
            }
            ModuleId::Launcher => {
                let hk = self
                    .draft_cfg
                    .hotkey_label_for_action(CommandAction::ToggleLauncher);
                if self.runtime_synced && self.runtime_modules.launcher_indexed_count > 0 {
                    format!(
                        "{} · В индексе: {}",
                        hk, self.runtime_modules.launcher_indexed_count
                    )
                } else {
                    format!(
                        "{} · Доп. папок: {}",
                        hk,
                        self.draft_cfg.launcher_folders.len()
                    )
                }
            }
            ModuleId::ImageEditor => {
                let hk = self
                    .draft_cfg
                    .hotkey_label_for_action(CommandAction::OpenImageEditor);
                let cut_mode = if self.draft_cfg.image_editor_cut_transparent {
                    "Прозрачный фон"
                } else {
                    "Заливка цветом"
                };
                format!("{} · {}", hk, cut_mode)
            }
            ModuleId::WindowSnap => {
                let mod_label = self.draft_cfg.window_snap_modifier.display_name();
                if self.draft_cfg.window_snap_enabled {
                    format!(
                        "{} px · {}+мышь",
                        self.draft_cfg.window_snap_distance_px, mod_label
                    )
                } else {
                    format!("Прилипание выкл. · {}+мышь", mod_label)
                }
            }
            ModuleId::AppProfiles => {
                if self.runtime_synced {
                    format!("Профилей: {}", self.runtime_modules.app_profiles_count)
                } else {
                    "Правила по процессам".into()
                }
            }
            ModuleId::ClipboardHistory => {
                if self.runtime_synced {
                    format!(
                        "В ОЗУ: {} · {} мин · cb:",
                        self.runtime_modules.clipboard_history_count,
                        self.draft_cfg.clipboard_history_ttl_minutes
                    )
                } else {
                    format!(
                        "Лимит {} · TTL {} мин",
                        self.draft_cfg.clipboard_history_max_items,
                        self.draft_cfg.clipboard_history_ttl_minutes
                    )
                }
            }
            ModuleId::ProcessKiller => {
                let hk_active = self
                    .draft_cfg
                    .hotkey_label_for_action(CommandAction::KillActiveProcess);
                let hk_pick = self
                    .draft_cfg
                    .hotkey_label_for_action(CommandAction::KillProcessByClick);
                format!("{} · Прицел: {}", hk_active, hk_pick)
            }
        }
    }

    pub(super) fn module_dot_tooltip(&self, module: ModuleId) -> &'static str {
        if !self.module_enabled(module) {
            return "Выключен";
        }
        if !self.runtime_synced {
            return "Обновление состояния…";
        }
        let in_memory = self.module_ram_bytes(module) > 0;
        if module.on_demand() {
            if in_memory {
                "Активен в памяти"
            } else {
                "По запросу"
            }
        } else if in_memory {
            "Активен в памяти"
        } else {
            "По запросу"
        }
    }

    pub(super) fn module_ram_bytes(&self, module: ModuleId) -> u64 {
        let m = &self.runtime_modules;
        match module {
            ModuleId::TitlebarGestures => m.titlebar_ram_bytes,
            ModuleId::Hotkeys => m.hotkeys_ram_bytes,
            ModuleId::FreeCursor => m.free_cursor_ram_bytes,
            ModuleId::AltTab => m.alt_tab_ram_bytes,
            ModuleId::WindowMemory => m.window_memory_ram_bytes,
            ModuleId::Screenshots => m.screenshots_ram_bytes,
            ModuleId::SecondaryTaskbar => m.secondary_taskbar_ram_bytes,
            ModuleId::ImageViewer => m.image_viewer_ram_bytes,
            ModuleId::Launcher => m.launcher_ram_bytes,
            ModuleId::ImageEditor => m.image_editor_ram_bytes,
            ModuleId::WindowSnap => m.window_snap_ram_bytes,
            ModuleId::AppProfiles => m.app_profiles_ram_bytes,
            ModuleId::ClipboardHistory => m.clipboard_history_ram_bytes,
            ModuleId::ProcessKiller => m.process_killer_ram_bytes,
        }
    }

    pub(super) fn total_modules_ram_bytes(&self) -> u64 {
        let m = &self.runtime_modules;
        m.titlebar_ram_bytes
            .saturating_add(m.hotkeys_ram_bytes)
            .saturating_add(m.free_cursor_ram_bytes)
            .saturating_add(m.alt_tab_ram_bytes)
            .saturating_add(m.window_memory_ram_bytes)
            .saturating_add(m.screenshots_ram_bytes)
            .saturating_add(m.secondary_taskbar_ram_bytes)
            .saturating_add(m.image_viewer_ram_bytes)
            .saturating_add(m.launcher_ram_bytes)
            .saturating_add(m.image_editor_ram_bytes)
            .saturating_add(m.window_snap_ram_bytes)
            .saturating_add(m.app_profiles_ram_bytes)
            .saturating_add(m.clipboard_history_ram_bytes)
            .saturating_add(m.process_killer_ram_bytes)
    }

    pub(super) fn active_modules_count(&self) -> usize {
        ModuleId::ALL
            .iter()
            .filter(|&&m| self.module_ram_bytes(m) > 0)
            .count()
    }

    pub(super) fn format_size_bytes(bytes: u64, approx: bool) -> String {
        let prefix = if approx { "~" } else { "" };
        if bytes == 0 {
            "0 KB".into()
        } else if bytes < 1024 {
            "< 1 KB".into()
        } else if bytes < 102_400 {
            let kib = (bytes + 512) / 1024;
            format!("{}{} KB", prefix, kib.max(1))
        } else {
            let mib = bytes as f64 / (1024.0 * 1024.0);
            format!("{}{:.1} MB", prefix, mib)
        }
    }

    pub(super) fn module_status_badge(&self, module: ModuleId) -> (String, COLORREF) {
        let draft_on = self.module_enabled(module);
        if !self.runtime_synced {
            return if draft_on {
                ("Включён".into(), COL_TEXT_MUTED)
            } else {
                ("Выключен".into(), COL_TEXT_DIM)
            };
        }

        let applied_on = self.applied_module_enabled(module);

        if draft_on != applied_on {
            return ("Обновление…".into(), COL_ACCENT);
        }

        if !applied_on {
            return ("Выключен".into(), COL_TEXT_DIM);
        }

        let m = &self.runtime_modules;
        match module {
            ModuleId::TitlebarGestures => {
                let hook_active = (self.applied_cfg.titlebar_needs_mouse_hook()
                    && m.mouse_hook_active)
                    || (self.applied_cfg.titlebar_needs_keyboard_hook() && m.keyboard_hook_active);
                if hook_active {
                    ("Активен".into(), COL_SUCCESS_TEXT)
                } else {
                    ("Ожидание".into(), COL_TEXT_MUTED)
                }
            }
            ModuleId::Hotkeys => {
                if self.applied_cfg.has_active_window_hotkeys() && m.keyboard_hook_active {
                    ("Активен".into(), COL_SUCCESS_TEXT)
                } else {
                    ("Ожидание".into(), COL_TEXT_MUTED)
                }
            }
            ModuleId::FreeCursor => {
                if m.free_cursor_running {
                    ("Активен".into(), COL_ACCENT)
                } else {
                    ("Ожидание".into(), COL_SUCCESS_TEXT)
                }
            }
            ModuleId::AltTab => {
                if m.alt_tab_running {
                    ("Активен".into(), COL_SUCCESS_TEXT)
                } else if self.applied_cfg.alt_tab_mode == AltTabPositionMode::System {
                    ("Системный".into(), COL_TEXT_MUTED)
                } else {
                    ("Ожидание".into(), COL_TEXT_MUTED)
                }
            }
            ModuleId::WindowMemory => {
                if m.window_memory_running {
                    if m.saved_window_entries > 0 {
                        (
                            format!("Активен ({})", m.saved_window_entries),
                            COL_SUCCESS_TEXT,
                        )
                    } else {
                        ("Активен".into(), COL_SUCCESS_TEXT)
                    }
                } else {
                    ("Ожидание".into(), COL_TEXT_MUTED)
                }
            }
            ModuleId::Screenshots => {
                if m.screenshots_busy {
                    ("Захват…".into(), COL_ACCENT)
                } else if self.applied_cfg.has_active_screenshot_hotkeys() {
                    ("По запросу".into(), COL_TEXT_MUTED)
                } else {
                    ("Без клавиш".into(), COL_TEXT_MUTED)
                }
            }
            ModuleId::SecondaryTaskbar => {
                if m.secondary_taskbar_running {
                    if m.secondary_taskbar_count > 0 && m.mouse_hook_active {
                        (
                            format!("Активен ({})", m.secondary_taskbar_count),
                            COL_SUCCESS_TEXT,
                        )
                    } else if m.secondary_taskbar_count == 0 {
                        ("Ожидание (нет панелей)".into(), COL_TEXT_MUTED)
                    } else {
                        ("Ожидание".into(), COL_TEXT_MUTED)
                    }
                } else {
                    ("Ожидание".into(), COL_TEXT_MUTED)
                }
            }
            ModuleId::ImageViewer => {
                if m.image_viewer_open {
                    ("Открыто".into(), COL_ACCENT)
                } else if self.image_viewer_assoc_status == Some(AssociationStatus::Registered) {
                    ("Зарегистрирован".into(), COL_SUCCESS_TEXT)
                } else {
                    ("По запросу".into(), COL_TEXT_MUTED)
                }
            }
            ModuleId::Launcher => {
                if m.launcher_indexing {
                    ("Индексация…".into(), COL_ACCENT)
                } else if m.launcher_running {
                    if m.launcher_indexed_count > 0 {
                        (
                            format!("Активен ({})", m.launcher_indexed_count),
                            COL_SUCCESS_TEXT,
                        )
                    } else {
                        ("Активен".into(), COL_SUCCESS_TEXT)
                    }
                } else {
                    ("Ожидание".into(), COL_TEXT_MUTED)
                }
            }
            ModuleId::ImageEditor => {
                if m.image_editor_open {
                    ("Открыт".into(), COL_ACCENT)
                } else if self
                    .applied_cfg
                    .hotkey_for_action(CommandAction::OpenImageEditor)
                    .is_some()
                {
                    ("По запросу".into(), COL_TEXT_MUTED)
                } else {
                    ("Без клавиши".into(), COL_TEXT_MUTED)
                }
            }
            ModuleId::WindowSnap => {
                let active = m.window_snap_running
                    || (self.applied_cfg.window_snap_needs_mouse_hook() && m.mouse_hook_active)
                    || (self.applied_cfg.has_active_window_snap_hotkeys() && m.keyboard_hook_active);
                if active {
                    ("Активен".into(), COL_SUCCESS_TEXT)
                } else {
                    ("Ожидание".into(), COL_TEXT_MUTED)
                }
            }
            ModuleId::AppProfiles => {
                if m.app_profiles_running {
                    (format!("Активен · {}", m.app_profiles_count), COL_SUCCESS_TEXT)
                } else if m.app_profiles_count > 0 {
                    (format!("Правил: {}", m.app_profiles_count), COL_SUCCESS_TEXT)
                } else {
                    ("Ожидание".into(), COL_TEXT_MUTED)
                }
            }
            ModuleId::ClipboardHistory => {
                if m.clipboard_history_running {
                    (
                        format!("Активен ({})", m.clipboard_history_count),
                        COL_SUCCESS_TEXT,
                    )
                } else {
                    ("Ожидание".into(), COL_TEXT_MUTED)
                }
            }
            ModuleId::ProcessKiller => {
                if m.process_killer_picker_open {
                    ("Прицел…".into(), COL_ACCENT)
                } else if self.applied_cfg.has_active_process_killer_hotkeys() {
                    ("По запросу".into(), COL_TEXT_MUTED)
                } else {
                    ("Без клавиш".into(), COL_TEXT_MUTED)
                }
            }
        }
    }

    pub(super) fn selected_alt_tab_index(&self) -> usize {
        self.alt_tab_options
            .iter()
            .position(|opt| {
                opt.mode == self.draft_cfg.alt_tab_mode
                    && (opt.mode != AltTabPositionMode::SpecificMonitor
                        || opt
                            .monitor_id
                            .eq_ignore_ascii_case(&self.draft_cfg.alt_tab_monitor_id))
            })
            .unwrap_or(0)
    }

    pub(super) fn selected_alt_tab_label(&self) -> &str {
        self.alt_tab_options
            .get(self.selected_alt_tab_index())
            .map(|o| o.label.as_str())
            .unwrap_or("Системный (по умолчанию)")
    }

    pub(super) fn selected_taskbar_monitor_index(&self) -> usize {
        self.taskbar_monitor_options
            .iter()
            .position(|opt| {
                opt.mode == self.draft_cfg.secondary_taskbar_monitor_mode
                    && (opt.mode != TaskbarMonitorMode::SpecificMonitor
                        || opt
                            .monitor_id
                            .eq_ignore_ascii_case(&self.draft_cfg.secondary_taskbar_monitor_id))
            })
            .unwrap_or(0)
    }

    pub(super) fn selected_taskbar_monitor_label(&self) -> &str {
        self.taskbar_monitor_options
            .get(self.selected_taskbar_monitor_index())
            .map(|o| o.label.as_str())
            .unwrap_or("Только доп. экраны (по умолчанию)")
    }


    pub(super) fn apply_config_immediately(
        &mut self,
        pending_status: &str,
        success_notice: Option<String>,
    ) {
        self.cancel_capture();
        self.draft_cfg.sanitize();
        if let Some(client) = self.ipc_client.as_ref() {
            if client.is_connected()
                && client.send(IpcRequest::ApplyConfig(self.draft_cfg.clone()))
            {
                self.pending_applies
                    .push_back((self.draft_cfg.clone(), success_notice));
                if !pending_status.is_empty() {
                    self.set_status(StatusKind::Notice, pending_status);
                }
                return;
            }
        }

        if self.save_config_standalone() {
            let msg = success_notice.unwrap_or_else(|| "Сохранено.".into());
            self.set_status(StatusKind::Notice, msg);
        }
    }

    pub(super) fn save_config_standalone(&mut self) -> bool {
        let prev_autostart = self.initial_autostart;
        let autostart_changed = self.draft_cfg.run_at_startup != prev_autostart;
        if autostart_changed {
            if let Err(err) = sync_autostart(self.draft_cfg.run_at_startup) {
                self.draft_cfg.run_at_startup = prev_autostart;
                self.set_status(
                    StatusKind::Error,
                    format!("Ошибка обновления автозагрузки: {}", err),
                );
                return false;
            }
            self.initial_autostart = self.draft_cfg.run_at_startup;
        }
        if let Err(err) = self.draft_cfg.save("config.toml") {
            if autostart_changed {
                let _ = sync_autostart(prev_autostart);
                self.draft_cfg.run_at_startup = prev_autostart;
                self.initial_autostart = prev_autostart;
            }
            self.set_status(
                StatusKind::Error,
                format!("Ошибка сохранения config.toml: {}", err),
            );
            return false;
        }
        self.applied_cfg = self.draft_cfg.clone();
        true
    }
}

/// Invalidates the Settings window and arms the notice auto-clear timer when needed.
/// Must be called with NO active `RefCell` borrow on `core`.
pub(super) unsafe fn invalidate_all_windows(core: &Rc<RefCell<SharedSettingsCore>>) {
    let (hwnds, arm_clear_timer, main_hwnd) = {
        let mut c = core.borrow_mut();
        let should_arm = c.status_kind == StatusKind::Notice
            && !c.status_text.is_empty()
            && c.pending_applies.is_empty()
            && c.capturing.is_none()
            && c.status_timer_gen != c.status_generation;
        if should_arm {
            c.status_timer_gen = c.status_generation;
        }
        (
            c.all_open_hwnds(),
            should_arm && !c.main_hwnd.0.is_null(),
            c.main_hwnd,
        )
    };
    if arm_clear_timer && IsWindow(main_hwnd).as_bool() {
        let _ = SetTimer(main_hwnd, STATUS_CLEAR_TIMER_ID, STATUS_CLEAR_DELAY_MS, None);
    }
    for hwnd in hwnds {
        if IsWindow(hwnd).as_bool() {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

/// Returns `true` if the current screen cursor position lies inside `client_rect` of `hwnd`.
pub(super) unsafe fn cursor_inside_client_rect(hwnd: HWND, client_rect: RECT) -> bool {
    let mut pt = POINT::default();
    let mut origin = POINT::default();
    if GetCursorPos(&mut pt).is_err() || !ClientToScreen(hwnd, &mut origin).as_bool() {
        return false;
    }
    let screen_rect = RECT {
        left: origin.x + client_rect.left,
        top: origin.y + client_rect.top,
        right: origin.x + client_rect.right,
        bottom: origin.y + client_rect.bottom,
    };
    pt_in_rect(screen_rect, pt.x, pt.y)
}

pub(super) struct SettingsDialogState {
    pub(super) core: Rc<RefCell<SharedSettingsCore>>,
    pub(super) shell: ShellLayout,
    pub(super) active_page: ActivePage,
    pub(super) last_category: ModuleCategory,
    pub(super) search_query: String,
    pub(super) search_focused: bool,
    pub(super) canvas: Canvas,
    pub(super) hovered: Option<ShellHitTarget>,
    pub(super) pressed: Option<ShellHitTarget>,
    pub(super) dragging_scrollbar: bool,
    pub(super) scrollbar_drag_offset: i32,
    pub(super) dragging_inner_scrollbar: Option<InnerListId>,
    pub(super) inner_scrollbar_drag_offset: i32,
    pub(super) tracking_mouse: bool,
    pub(super) pending_tooltip: Option<(&'static str, RECT)>,
    pub(super) tooltip_text: Option<&'static str>,
    pub(super) tooltip_anchor: RECT,
    pub(super) header_icon_rgba: Vec<u8>,
    pub(super) header_icon_size: i32,
    pub(super) owned_icons: Vec<HICON>,
    pub(super) fonts: UiFonts,
    pub(super) cursor_arrow: HCURSOR,
    pub(super) cursor_hand: HCURSOR,
    pub(super) cursor_ibeam: HCURSOR,
}

impl SettingsDialogState {
    pub(super) unsafe fn new(
        dpi: i32,
        core: Rc<RefCell<SharedSettingsCore>>,
        owned_icons: Vec<HICON>,
    ) -> Self {
        let shell = ShellLayout::new(dpi);
        let header_icon_size = shell.scale(24).max(16);
        let header_icon_rgba = render_rgba(header_icon_size as u32);
        let fonts = UiFonts::new(dpi);

        Self {
            core,
            shell,
            active_page: ActivePage::Category(CategoryPageState {
                category: ModuleCategory::All,
                only_active: false,
                scroll_y: 0,
            }),
            last_category: ModuleCategory::All,
            search_query: String::new(),
            search_focused: false,
            canvas: Canvas::empty(),
            hovered: None,
            pressed: None,
            dragging_scrollbar: false,
            scrollbar_drag_offset: 0,
            dragging_inner_scrollbar: None,
            inner_scrollbar_drag_offset: 0,
            tracking_mouse: false,
            pending_tooltip: None,
            tooltip_text: None,
            tooltip_anchor: RECT::default(),
            header_icon_rgba,
            header_icon_size,
            owned_icons,
            fonts,
            cursor_arrow: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            cursor_hand: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            cursor_ibeam: LoadCursorW(None, IDC_IBEAM).unwrap_or_default(),
        }
    }

    #[inline]
    pub(super) fn client_size(&self) -> (i32, i32) {
        (self.shell.client_w, self.shell.client_h)
    }

    pub(super) fn clear_transient_ui(&mut self) {
        self.hovered = None;
        self.pressed = None;
        self.dragging_scrollbar = false;
        self.dragging_inner_scrollbar = None;
        self.pending_tooltip = None;
        self.tooltip_text = None;
    }

    /// Switches to a sidebar category, dropping the previous active page immediately.
    pub(super) fn select_category(&mut self, category: ModuleCategory, keep_only_active: bool) {
        let prev_only_active = match &self.active_page {
            ActivePage::Category(p) if p.category == category => p.only_active,
            _ => false,
        };
        {
            let mut core = self.core.borrow_mut();
            core.cancel_capture();
            core.release_page_caches();
        }
        self.search_query.clear();
        self.search_focused = false;
        self.last_category = category;
        self.active_page = ActivePage::Category(CategoryPageState {
            category,
            only_active: if category == ModuleCategory::All && keep_only_active {
                prev_only_active
            } else {
                false
            },
            scroll_y: 0,
        });
        self.clear_transient_ui();
    }

    /// Switches to the dedicated inline settings page of `module`, lazily loading ONLY the
    /// OS data required by that module and immediately dropping the previous page state.
    pub(super) fn enter_module(&mut self, module: ModuleId) {
        let return_to = match &self.active_page {
            ActivePage::Category(p) => ReturnTarget::Category {
                category: p.category,
                only_active: p.only_active,
            },
            ActivePage::Search(_) => ReturnTarget::Search,
            ActivePage::Module { return_to, .. } => *return_to,
            ActivePage::System(_) => ReturnTarget::Category {
                category: module.category(),
                only_active: false,
            },
        };
        {
            let mut core = self.core.borrow_mut();
            core.cancel_capture();
            core.release_page_caches();
            match module {
                ModuleId::AltTab => {
                    core.alt_tab_options = build_alt_tab_options(&core.draft_cfg);
                }
                ModuleId::SecondaryTaskbar => {
                    core.taskbar_monitor_options = build_taskbar_monitor_options(&core.draft_cfg);
                }
                ModuleId::WindowMemory | ModuleId::ProcessKiller => {
                    core.running_exes = crate::window_memory::list_running_window_exes();
                }
                ModuleId::AppProfiles => {
                    core.running_exes = crate::window_memory::list_running_window_exes();
                    let sent = core
                        .ipc_client
                        .as_ref()
                        .is_some_and(|c| c.is_connected() && c.send(IpcRequest::GetAppProfiles));
                    if !sent {
                        core.app_profiles = crate::storage::load_app_profiles_offline();
                    }
                }
                ModuleId::ImageViewer => {
                    core.refresh_image_viewer_assoc_status();
                    core.refresh_shortcut_statuses();
                }
                ModuleId::ImageEditor => {
                    core.refresh_shortcut_statuses();
                }
                _ => {}
            }
        }
        self.search_focused = false;
        self.last_category = module.category();
        let mut view = InlineModuleView::new(module, self.shell.dpi);
        {
            let core = self.core.borrow();
            view.sync_lists(&core);
        }
        self.active_page = ActivePage::Module {
            view: Box::new(view),
            return_to,
        };
        self.clear_transient_ui();
    }

    /// Leaves the currently open module page back to its return origin (Esc / Mouse Back).
    pub(super) fn leave_module_to_origin(&mut self) -> bool {
        let return_to = match &self.active_page {
            ActivePage::Module { return_to, .. } => *return_to,
            _ => return false,
        };
        {
            let mut core = self.core.borrow_mut();
            core.cancel_capture();
            core.release_page_caches();
        }
        match return_to {
            ReturnTarget::Category {
                category,
                only_active,
            } => {
                self.last_category = category;
                self.active_page = ActivePage::Category(CategoryPageState {
                    category,
                    only_active,
                    scroll_y: 0,
                });
            }
            ReturnTarget::Search => {
                if self.search_query.trim().is_empty() {
                    self.active_page = ActivePage::Category(CategoryPageState {
                        category: self.last_category,
                        only_active: false,
                        scroll_y: 0,
                    });
                } else {
                    let matched = {
                        let core = self.core.borrow();
                        filter_modules_by_query(&core.draft_cfg, &self.search_query)
                    };
                    self.active_page = ActivePage::Search(SearchPageState {
                        matched,
                        scroll_y: 0,
                    });
                }
            }
        }
        self.clear_transient_ui();
        true
    }

    /// Enters the System section, lazily loading shortcut statuses and requesting fresh RAM stats.
    pub(super) fn enter_system(&mut self) {
        {
            let mut core = self.core.borrow_mut();
            core.cancel_capture();
            core.release_page_caches();
            core.refresh_shortcut_statuses();
            core.refresh_hotkey_audit();
            if let Some(client) = core.ipc_client.as_ref() {
                if client.is_connected() {
                    let _ = client.send(IpcRequest::GetRuntimeState);
                    let _ = client.send(IpcRequest::GetDiagLogs);
                    let _ = client.send(IpcRequest::GetUpdateStatus);
                }
            }
        }
        self.search_query.clear();
        self.search_focused = false;
        self.active_page = ActivePage::System(SystemPageState {
            layout: SystemPageLayout::new(self.shell.dpi),
            scroll_y: 0,
        });
        self.clear_transient_ui();
    }

    /// Updates the sidebar search view in real time against `MODULE_REGISTRY` and `draft_cfg`.
    pub(super) fn refresh_search_view(&mut self) {
        if self.search_query.trim().is_empty() {
            if matches!(self.active_page, ActivePage::Search(_)) {
                self.active_page = ActivePage::Category(CategoryPageState {
                    category: self.last_category,
                    only_active: false,
                    scroll_y: 0,
                });
                self.clear_transient_ui();
            }
            return;
        }
        let matched = {
            let mut core = self.core.borrow_mut();
            core.cancel_capture();
            core.release_page_caches();
            filter_modules_by_query(&core.draft_cfg, &self.search_query)
        };
        self.active_page = ActivePage::Search(SearchPageState {
            matched,
            scroll_y: 0,
        });
        self.clear_transient_ui();
    }

    pub(super) fn active_content_height(&self, core: &SharedSettingsCore) -> i32 {
        match &self.active_page {
            ActivePage::Category(p) => {
                let list = list_modules_for_category(core, p.category, p.only_active);
                self.shell.category_content_height(list.len())
            }
            ActivePage::Search(p) => self.shell.category_content_height(p.matched.len()),
            ActivePage::Module { view, .. } => view.layout.total_content_h,
            ActivePage::System(p) => p.layout.total_content_h,
        }
    }

    pub(super) fn clamp_scroll(&mut self) {
        let content_h = {
            let core = self.core.borrow();
            self.active_content_height(&core)
        };
        let max_s = self.shell.max_scroll(content_h);
        let cur = self.active_page.scroll_y().clamp(0, max_s);
        self.active_page.set_scroll_y(cur);
    }

    /// Recomputes layout metrics, regenerates DPI-scaled GDI fonts, and re-renders the header icon
    /// when the Settings window moves across mixed-DPI monitors (`WM_DPICHANGED`).
    pub(super) unsafe fn apply_dpi(&mut self, new_dpi: i32) {
        let new_dpi = new_dpi.max(96);
        if self.shell.dpi == new_dpi {
            return;
        }

        self.shell = ShellLayout::new(new_dpi);
        match &mut self.active_page {
            ActivePage::Module { view, .. } => {
                view.apply_dpi(new_dpi);
                view.scroll_y = 0;
            }
            ActivePage::System(p) => {
                p.layout = SystemPageLayout::new(new_dpi);
                p.scroll_y = 0;
            }
            ActivePage::Category(p) => {
                p.scroll_y = 0;
            }
            ActivePage::Search(p) => {
                p.scroll_y = 0;
            }
        }
        self.header_icon_size = self.shell.scale(24).max(16);
        self.header_icon_rgba = render_rgba(self.header_icon_size as u32);
        self.clear_transient_ui();
        self.fonts.recreate(new_dpi);
    }

    /// Unified hit-test across the sidebar, scrollbar, and active right-pane screen.
    pub(super) fn hit_test(&self, core: &SharedSettingsCore, x: i32, y: i32) -> Option<ShellHitTarget> {
        let sh = &self.shell;

        // 0. Open module dropdown popup always captures top-level hits first.
        if let ActivePage::Module { view, .. } = &self.active_page {
            if view.has_open_dropdown() {
                return view
                    .hit_test(core, sh, x, y)
                    .map(ShellHitTarget::Module);
            }
        }

        // 1. Left sidebar controls
        if x <= sh.sidebar_divider_x {
            if !self.search_query.is_empty() && pt_in_rect(sh.btn_search_clear, x, y) {
                return Some(ShellHitTarget::SearchClear);
            }
            if pt_in_rect(sh.search_box, x, y) {
                return Some(ShellHitTarget::SearchBox);
            }
            for (idx, &cat) in ModuleCategory::NAV_ITEMS.iter().enumerate() {
                if pt_in_rect(sh.nav_categories[idx], x, y) {
                    return Some(ShellHitTarget::NavCategory(cat));
                }
            }
            if pt_in_rect(sh.nav_system, x, y) {
                return Some(ShellHitTarget::NavSystem);
            }
            return None;
        }

        // 2. Right pane scrollbar thumb
        let content_h = self.active_content_height(core);
        if let Some(thumb) = sh.scrollbar_thumb_rect(content_h, self.active_page.scroll_y()) {
            let expanded = RECT {
                left: thumb.left - sh.scale(4),
                top: sh.scrollbar_track.top,
                right: thumb.right + sh.scale(4),
                bottom: sh.scrollbar_track.bottom,
            };
            if pt_in_rect(expanded, x, y) {
                return Some(ShellHitTarget::Scrollbar);
            }
        }

        // 3. Active page header + scrollable viewport
        match &self.active_page {
            ActivePage::Category(p) => {
                if p.category == ModuleCategory::All && y <= sh.header_divider_y {
                    if pt_in_rect(sh.btn_filter_all, x, y) {
                        return Some(ShellHitTarget::FilterAll);
                    }
                    if pt_in_rect(sh.btn_filter_active, x, y) {
                        return Some(ShellHitTarget::FilterActive);
                    }
                    return None;
                }
                if y <= sh.header_divider_y {
                    return None;
                }
                let list = list_modules_for_category(core, p.category, p.only_active);
                for (idx, &module) in list.as_slice().iter().enumerate() {
                    let row = sh.category_row_rect(idx, p.scroll_y);
                    if pt_in_rect(row, x, y) {
                        let toggle_r = sh.category_row_toggle_rect(row);
                        if pt_in_rect(toggle_r, x, y) {
                            return Some(ShellHitTarget::ToggleModule(module));
                        }
                        return Some(ShellHitTarget::OpenModuleSettings(module));
                    }
                }
                None
            }
            ActivePage::Search(p) => {
                if y <= sh.header_divider_y {
                    if pt_in_rect(sh.btn_header_clear_search, x, y) {
                        return Some(ShellHitTarget::HeaderClearSearch);
                    }
                    return None;
                }
                for (idx, &module) in p.matched.as_slice().iter().enumerate() {
                    let row = sh.category_row_rect(idx, p.scroll_y);
                    if pt_in_rect(row, x, y) {
                        let toggle_r = sh.category_row_toggle_rect(row);
                        if pt_in_rect(toggle_r, x, y) {
                            return Some(ShellHitTarget::ToggleModule(module));
                        }
                        return Some(ShellHitTarget::OpenModuleSettings(module));
                    }
                }
                None
            }
            ActivePage::Module { view, .. } => {
                view.hit_test(core, sh, x, y).map(ShellHitTarget::Module)
            }
            ActivePage::System(p) => {
                if y <= sh.header_divider_y {
                    return None;
                }
                let y_unscrolled = y + p.scroll_y;
                let lay = &p.layout;
                if pt_in_rect(lay.row_autostart, x, y_unscrolled) {
                    return Some(ShellHitTarget::ToggleAutostart);
                }
                if pt_in_rect(lay.row_auto_updates, x, y_unscrolled) {
                    return Some(ShellHitTarget::ToggleAutoUpdates);
                }
                match core.update_status.phase {
                    UpdatePhase::Available => {
                        if pt_in_rect(lay.btn_install_update, x, y_unscrolled) {
                            return Some(ShellHitTarget::InstallUpdate);
                        }
                        if pt_in_rect(lay.btn_skip_update, x, y_unscrolled) {
                            return Some(ShellHitTarget::SkipUpdate);
                        }
                        if pt_in_rect(lay.link_release_notes, x, y_unscrolled) {
                            return Some(ShellHitTarget::OpenReleaseNotes);
                        }
                    }
                    UpdatePhase::Idle | UpdatePhase::UpToDate | UpdatePhase::Error => {
                        if pt_in_rect(lay.btn_check_updates, x, y_unscrolled) {
                            return Some(ShellHitTarget::CheckUpdates);
                        }
                    }
                    UpdatePhase::Checking
                    | UpdatePhase::Downloading
                    | UpdatePhase::Verifying
                    | UpdatePhase::ReadyToApply => {}
                }
                if pt_in_rect(lay.row_auto_shortcuts, x, y_unscrolled) {
                    return Some(ShellHitTarget::ToggleAutoShortcuts);
                }
                if pt_in_rect(lay.row_shortcut_start, x, y_unscrolled) {
                    return Some(ShellHitTarget::ToggleShortcut(
                        ShortcutTarget::Settings,
                        ShortcutLocation::StartMenu,
                    ));
                }
                if pt_in_rect(lay.row_shortcut_desktop, x, y_unscrolled) {
                    return Some(ShellHitTarget::ToggleShortcut(
                        ShortcutTarget::Settings,
                        ShortcutLocation::Desktop,
                    ));
                }
                if pt_in_rect(lay.btn_export_config, x, y_unscrolled) {
                    return Some(ShellHitTarget::ExportConfig);
                }
                if pt_in_rect(lay.btn_import_config, x, y_unscrolled) {
                    return Some(ShellHitTarget::ImportConfig);
                }
                if pt_in_rect(lay.row_reset, x, y_unscrolled) {
                    return Some(ShellHitTarget::ResetAllSettings);
                }
                if pt_in_rect(lay.btn_diag_refresh, x, y_unscrolled) {
                    return Some(ShellHitTarget::RefreshDiagLogs);
                }
                if pt_in_rect(lay.btn_diag_copy, x, y_unscrolled) {
                    return Some(ShellHitTarget::CopyDiagLogs);
                }
                if pt_in_rect(lay.btn_diag_clear, x, y_unscrolled) {
                    return Some(ShellHitTarget::ClearDiagLogs);
                }
                if pt_in_rect(lay.link_github, x, y_unscrolled) {
                    return Some(ShellHitTarget::OpenAuthorGithub);
                }
                if pt_in_rect(lay.link_email, x, y_unscrolled) {
                    return Some(ShellHitTarget::OpenAuthorEmail);
                }
                None
            }
        }
    }

    /// Returns a contextual tooltip `(text, anchor_rect)` ONLY where appropriate:
    /// - Module rows: ONLY on the colored status dot (`Активен в памяти` / `По запросу` / `Выключен`),
    ///   NEVER across the whole row.
    /// - Module detail pages: module-specific help tooltips.
    /// - System page: process resource rows and About links.
    pub(super) fn tooltip_at(
        &self,
        core: &SharedSettingsCore,
        x: i32,
        y: i32,
    ) -> Option<(&'static str, RECT)> {
        let sh = &self.shell;
        if x <= sh.sidebar_divider_x {
            return None;
        }
        match &self.active_page {
            ActivePage::Category(p) => {
                if y <= sh.header_divider_y {
                    return None;
                }
                let list = list_modules_for_category(core, p.category, p.only_active);
                for (idx, &module) in list.as_slice().iter().enumerate() {
                    let row = sh.category_row_rect(idx, p.scroll_y);
                    let dot_r = sh.category_row_dot_rect(row);
                    if pt_in_rect(dot_r, x, y) {
                        return Some((core.module_dot_tooltip(module), dot_r));
                    }
                }
                None
            }
            ActivePage::Search(p) => {
                if y <= sh.header_divider_y {
                    return None;
                }
                for (idx, &module) in p.matched.as_slice().iter().enumerate() {
                    let row = sh.category_row_rect(idx, p.scroll_y);
                    let dot_r = sh.category_row_dot_rect(row);
                    if pt_in_rect(dot_r, x, y) {
                        return Some((core.module_dot_tooltip(module), dot_r));
                    }
                }
                None
            }
            ActivePage::Module { view, .. } => view.tooltip_at(core, sh, x, y),
            ActivePage::System(p) => {
                if y <= sh.header_divider_y {
                    return None;
                }
                let y_unscrolled = y + p.scroll_y;
                let lay = &p.layout;
                if pt_in_rect(lay.summary_rows[0], x, y_unscrolled) {
                    return Some((
                        "Общий Working Set процесса easilith.exe и выделенная приватная память (данные ОС).",
                        super::layout::shift_rect_y(lay.summary_rows[0], -p.scroll_y),
                    ));
                }
                if pt_in_rect(lay.summary_rows[1], x, y_unscrolled) {
                    return Some((
                        "Память активных модулей (кэши, фоновые потоки и хуки). Модули «По запросу» не удерживают память в простое.",
                        super::layout::shift_rect_y(lay.summary_rows[1], -p.scroll_y),
                    ));
                }
                if pt_in_rect(lay.summary_rows[2], x, y_unscrolled) {
                    return Some((
                        "Базовая память приложения, значок в трее, канал IPC и системные DLL Windows.",
                        super::layout::shift_rect_y(lay.summary_rows[2], -p.scroll_y),
                    ));
                }
                if core.update_status.phase == UpdatePhase::Available
                    && pt_in_rect(lay.link_release_notes, x, y_unscrolled)
                {
                    return Some((
                        "Открыть страницу релиза на GitHub в браузере",
                        super::layout::shift_rect_y(lay.link_release_notes, -p.scroll_y),
                    ));
                }
                if pt_in_rect(lay.link_github, x, y_unscrolled) {
                    return Some((
                        "Открыть профиль GitHub в браузере",
                        super::layout::shift_rect_y(lay.link_github, -p.scroll_y),
                    ));
                }
                if pt_in_rect(lay.link_email, x, y_unscrolled) {
                    return Some((
                        "Открыть почтовый клиент для work-aidsoul@outlook.com",
                        super::layout::shift_rect_y(lay.link_email, -p.scroll_y),
                    ));
                }
                None
            }
        }
    }
}

impl Drop for SettingsDialogState {
    fn drop(&mut self) {
        self.core.borrow_mut().cancel_capture();
        self.core.borrow_mut().release_page_caches();
        // SAFETY: Frees non-shared HICON handles owned by the window (`UiFonts` drops itself).
        unsafe {
            for hicon in self.owned_icons.drain(..) {
                if !hicon.0.is_null() {
                    let _ = DestroyIcon(hicon);
                }
            }
        }
    }
}
