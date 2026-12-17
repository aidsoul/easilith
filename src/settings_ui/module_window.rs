use super::layout::{
    shift_rect_y, HistoryWindowLayout, ModuleWindowLayout, ShellLayout, CARD_INNER_LEFT,
    CARD_INNER_RIGHT, CONTENT_LEFT, CONTENT_RIGHT, CURSOR_INTERVAL_PRESETS,
    HOTKEYS_GROUP_SCREENSHOTS, HOTKEYS_GROUP_WINDOWS, HOTKEYS_GROUP_WINDOW_SNAP,
    IMAGE_EDITOR_LAUNCH_MODE_PRESETS, IMAGE_VIEWER_WHEEL_PRESETS, LAUNCHER_FOLDERS_VISIBLE_ROWS,
    LAUNCHER_MAX_RESULTS_PRESETS, LAUNCHER_PATTERNS_VISIBLE_ROWS, MODULE_EXCLUSIONS_VISIBLE_ROWS,
    RUNNING_EXE_CHIP_SLOTS, SCREENSHOT_FOLDER_MODE_PRESETS, SCREENSHOT_FORMAT_PRESETS,
    SCREENSHOT_PREVIEW_PRESETS, SCREENSHOT_QUALITY_PRESETS, SECONDARY_TASKBAR_ALPHA_PRESETS,
    SECONDARY_TASKBAR_DELAY_PRESETS, SNAP_DISTANCE_PRESETS, SNAP_MODIFIER_PRESETS,
};
use super::state::{
    build_alt_tab_options, build_taskbar_monitor_options, cursor_inside_client_rect,
    format_taskbar_delay_ms, invalidate_all_windows, step_taskbar_alpha, step_taskbar_delay,
    taskbar_alpha_to_percent, CaptureTarget, ModuleId, SharedSettingsCore, StatusKind, UiFonts,
};
use crate::config::{
    sanitize_single_launcher_pattern, AppConfig, SnapMouseAction, MAX_LAUNCHER_EXCLUDED_PATTERNS,
};
use crate::hotkeys::CommandAction;
use crate::icon::render_rgba;
use crate::image_viewer::AssociationStatus;
use crate::ipc::{InputCaptureKind, SecuredMutexGuard};
use crate::shortcuts::{ShortcutLocation, ShortcutStatus};
use crate::screenshots::history::{
    copy_screenshot_file_to_clipboard, delete_screenshot_with_fallback, open_folder_in_explorer,
    open_screenshot_default, reveal_in_explorer, scan_screenshots_history, DeleteScreenshotOutcome,
    HistoryEntry, ThumbRequest, ThumbnailLoader, WM_APP_HISTORY_REFRESH,
    WM_APP_HISTORY_THUMB_READY,
};
use crate::ui_common::{
    apply_dark_dwm_frame_colors, color, draw_action_button_shape, draw_bind_button_shape,
    draw_chevron_down, draw_chevron_left, draw_close_x, draw_icon_copy, draw_icon_folder,
    draw_icon_history, draw_icon_pencil, draw_icon_search, draw_subtle_button_shape,
    draw_text_line, draw_toggle_row_shapes, draw_tooltip_overlay, load_app_hicon,
    load_shared_app_hicon, measure_text_width, pt_in_rect, to_wide, unpack_lparam_coords, Canvas,
    COL_ACCENT, COL_BG, COL_BTN_BG, COL_BTN_BORDER, COL_BTN_BORDER_HOVER, COL_BTN_PRESS, COL_CARD,
    COL_CARD_BORDER, COL_DIVIDER, COL_ERROR_TEXT, COL_MENU_BG, COL_MENU_BORDER, COL_ROW_HOVER,
    COL_SEGMENT_ACTIVE, COL_SEGMENT_WELL, COL_SUCCESS_TEXT, COL_TEXT_DIM, COL_TEXT_MUTED,
    COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use crate::window_memory::list_running_window_exes;
use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateSolidBrush, DeleteDC, DeleteObject, EndPaint, FillRect, GetDIBits, GetMonitorInfoW,
    IntersectClipRect, InvalidateRect, MonitorFromPoint, RestoreDC, SaveDC, ScreenToClient,
    SelectObject, SetBkMode, SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_PATH_ELLIPSIS, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, HBITMAP, HBRUSH, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
    SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK,
    VK_CONTROL, VK_ESCAPE, VK_F5, VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect, GetCursorPos, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, IsWindow, KillTimer, LoadCursorW, PostQuitMessage,
    RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, TrackPopupMenu, TranslateMessage, GWLP_USERDATA, HCURSOR,
    HICON, HTCLIENT, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, IDC_IBEAM, MF_SEPARATOR,
    MF_STRING, MSG, SM_CXICON, SM_CXSCREEN, SM_CXSMICON, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOZORDER, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CHAR,
    WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SETICON, WM_TIMER,
    WNDCLASSW, WS_CAPTION, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_MINIMIZEBOX, WS_OVERLAPPED,
    WS_SYSMENU,
};

const HISTORY_TOOLTIP_TIMER_ID: usize = 10;
const HISTORY_STATUS_TIMER_ID: usize = 11;
const HISTORY_TOOLTIP_DELAY_MS: u32 = 450;
const HISTORY_TOOLTIP_WATCH_MS: u32 = 200;
const HISTORY_STATUS_CLEAR_DELAY_MS: u32 = 2200;
const HISTORY_THUMB_CACHE_MAX: usize = 36;
const WM_MOUSELEAVE: u32 = 0x02A3;

static HISTORY_WIN_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

// ============================================================================
// Part A: Inline Module Settings View (hosted inside `EasilithSettingsWindow`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ModuleHitTarget {
    BreadcrumbParent,
    ToggleModuleEnable,
    ToggleMiddleClick,
    ToggleWheelOpacity,
    BindTransfer,
    BindOpacityUp,
    BindOpacityDown,
    CursorInterval(usize),
    BindHotkey(usize),
    AltTabDropdownToggle,
    AltTabOption(usize),
    ClearWindowHistory,
    RemoveExclusion(usize),
    AddRunningExclusion(usize),
    RefreshRunningExes,
    ToggleScreenshotsClipboard,
    SelectScreenshotPreview(usize),
    SelectScreenshotFormat(usize),
    SelectScreenshotQuality(usize),
    SelectScreenshotFolderMode(usize),
    BrowseScreenshotsDir,
    OpenScreenshotHistory,
    TaskbarMonitorDropdownToggle,
    TaskbarMonitorOption(usize),
    SecondaryTaskbarAlphaMinus,
    SecondaryTaskbarAlphaPlus,
    SecondaryTaskbarAlphaPreset(usize),
    SecondaryTaskbarDelayMinus,
    SecondaryTaskbarDelayPlus,
    SecondaryTaskbarDelayPreset(usize),
    ToggleViewerSingleInstance,
    ToggleViewerCheckerboard,
    SelectViewerWheelMode(usize),
    ToggleWindowsImageAssoc,
    OpenWindowsDefaultApps,
    OpenImageFileInViewer,
    ToggleLauncherRecent,
    ToggleLauncherGitignore,
    SelectLauncherMaxResults(usize),
    SelectLauncherTab(usize),
    AddLauncherFolder,
    RemoveLauncherFolder(usize),
    AddLauncherExcludedFolder,
    RemoveLauncherExcludedFolder(usize),
    FocusLauncherPatternInput,
    AddLauncherPattern,
    RemoveLauncherPattern(usize),
    ClearLauncherPatterns,
    RebuildLauncherIndex,
    SelectEditorCutTransparent(bool),
    ToggleEditorCheckerboard,
    SelectEditorLaunchMode(usize),
    SelectEditorDefaultFormat(usize),
    ToggleEditorShortcut(ShortcutLocation),
    OpenStandaloneImageEditor,
    ToggleSnapEnabled,
    ToggleSnapToScreen,
    ToggleSnapToWindows,
    ToggleSnapShiftBypass,
    SelectSnapDistance(usize),
    SelectSnapModifier(usize),
    CycleSnapMouseAction(usize),
    ResetModule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LauncherListTab {
    IncludedFolders,
    ExcludedFolders,
    ExcludedPatterns,
}

impl LauncherListTab {
    fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::ExcludedFolders,
            2 => Self::ExcludedPatterns,
            _ => Self::IncludedFolders,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::IncludedFolders => 0,
            Self::ExcludedFolders => 1,
            Self::ExcludedPatterns => 2,
        }
    }
}

pub(super) struct InlineModuleView {
    pub(super) module: ModuleId,
    pub(super) layout: ModuleWindowLayout,
    pub(super) scroll_y: i32,
    pub(super) hovered: Option<ModuleHitTarget>,
    pub(super) pressed: Option<ModuleHitTarget>,
    pub(super) alt_tab_dropdown_open: bool,
    pub(super) taskbar_monitor_dropdown_open: bool,
    pub(super) exclusions_scroll: usize,
    pub(super) launcher_tab: LauncherListTab,
    pub(super) launcher_folders_scroll: usize,
    pub(super) launcher_excluded_folders_scroll: usize,
    pub(super) launcher_patterns_scroll: usize,
    pub(super) launcher_pattern_input: String,
    pub(super) launcher_pattern_focused: bool,
}

impl InlineModuleView {
    pub(super) fn new(module: ModuleId, dpi: i32) -> Self {
        Self {
            module,
            layout: ModuleWindowLayout::new(module, dpi),
            scroll_y: 0,
            hovered: None,
            pressed: None,
            alt_tab_dropdown_open: false,
            taskbar_monitor_dropdown_open: false,
            exclusions_scroll: 0,
            launcher_tab: LauncherListTab::IncludedFolders,
            launcher_folders_scroll: 0,
            launcher_excluded_folders_scroll: 0,
            launcher_patterns_scroll: 0,
            launcher_pattern_input: String::new(),
            launcher_pattern_focused: false,
        }
    }

    /// Parses and adds comma/semicolon/whitespace-separated exclusion patterns from the inline
    /// text input box into `core.draft_cfg.launcher_excluded_patterns` with instant-apply.
    pub(super) fn commit_launcher_pattern_input(&mut self, core: &mut SharedSettingsCore) {
        let raw = self.launcher_pattern_input.trim().to_string();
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
            self.launcher_pattern_input.clear();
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
            self.launcher_pattern_input.clear();
            core.set_status(
                StatusKind::Notice,
                "Указанная маска уже есть в списке исключений.",
            );
        }
    }

    pub(super) fn apply_dpi(&mut self, new_dpi: i32) {
        self.layout = ModuleWindowLayout::new(self.module, new_dpi);
        self.hovered = None;
        self.pressed = None;
    }

    #[inline]
    pub(super) fn has_open_dropdown(&self) -> bool {
        self.alt_tab_dropdown_open || self.taskbar_monitor_dropdown_open
    }

    pub(super) fn close_dropdowns(&mut self) -> bool {
        let was_open = self.alt_tab_dropdown_open || self.taskbar_monitor_dropdown_open;
        if was_open {
            self.alt_tab_dropdown_open = false;
            self.taskbar_monitor_dropdown_open = false;
            self.hovered = None;
            self.pressed = None;
        }
        was_open
    }

    pub(super) fn hit_test(
        &self,
        core: &SharedSettingsCore,
        shell: &ShellLayout,
        x: i32,
        y: i32,
    ) -> Option<ModuleHitTarget> {
        let lay = &self.layout;

        if self.module == ModuleId::AltTab && self.alt_tab_dropdown_open {
            let count = core.alt_tab_options.len();
            for idx in 0..count {
                if pt_in_rect(lay.alt_tab_popup_item_rect(count, idx, self.scroll_y), x, y) {
                    return Some(ModuleHitTarget::AltTabOption(idx));
                }
            }
            if pt_in_rect(shift_rect_y(lay.btn_alt_tab_dropdown, -self.scroll_y), x, y) {
                return Some(ModuleHitTarget::AltTabDropdownToggle);
            }
            return None;
        }

        if self.module == ModuleId::SecondaryTaskbar && self.taskbar_monitor_dropdown_open {
            let count = core.taskbar_monitor_options.len();
            for idx in 0..count {
                if pt_in_rect(
                    lay.taskbar_monitor_popup_item_rect(count, idx, self.scroll_y),
                    x,
                    y,
                ) {
                    return Some(ModuleHitTarget::TaskbarMonitorOption(idx));
                }
            }
            if pt_in_rect(
                shift_rect_y(lay.btn_taskbar_monitor_dropdown, -self.scroll_y),
                x,
                y,
            ) {
                return Some(ModuleHitTarget::TaskbarMonitorDropdownToggle);
            }
            return None;
        }

        // Sticky top header breadcrumb link
        if y <= shell.header_divider_y {
            if pt_in_rect(lay.btn_breadcrumb_parent, x, y) {
                return Some(ModuleHitTarget::BreadcrumbParent);
            }
            return None;
        }

        // All body controls live in un-scrolled content coordinates
        let y = y + self.scroll_y;

        if pt_in_rect(lay.row_enable, x, y) {
            return Some(ModuleHitTarget::ToggleModuleEnable);
        }

        match self.module {
            ModuleId::TitlebarGestures => {
                if pt_in_rect(lay.btn_transfer, x, y) {
                    return Some(ModuleHitTarget::BindTransfer);
                }
                if pt_in_rect(lay.btn_opacity_up, x, y) {
                    return Some(ModuleHitTarget::BindOpacityUp);
                }
                if pt_in_rect(lay.btn_opacity_down, x, y) {
                    return Some(ModuleHitTarget::BindOpacityDown);
                }
                if pt_in_rect(lay.row_middle_click, x, y) {
                    return Some(ModuleHitTarget::ToggleMiddleClick);
                }
                if pt_in_rect(lay.row_wheel_opacity, x, y) {
                    return Some(ModuleHitTarget::ToggleWheelOpacity);
                }
            }
            ModuleId::Hotkeys => {
                for (idx, &action) in HOTKEYS_GROUP_WINDOWS.iter().enumerate() {
                    if pt_in_rect(lay.btn_window_hotkeys[idx], x, y) {
                        return Some(ModuleHitTarget::BindHotkey(action.index()));
                    }
                }
            }
            ModuleId::FreeCursor => {
                for (idx, r) in lay.btn_intervals.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return Some(ModuleHitTarget::CursorInterval(idx));
                    }
                }
                if pt_in_rect(lay.btn_fc_hotkey, x, y) {
                    return Some(ModuleHitTarget::BindHotkey(
                        CommandAction::ToggleFreeCursor.index(),
                    ));
                }
            }
            ModuleId::AltTab => {
                if pt_in_rect(lay.btn_alt_tab_dropdown, x, y) {
                    return Some(ModuleHitTarget::AltTabDropdownToggle);
                }
            }
            ModuleId::WindowMemory => {
                if pt_in_rect(lay.btn_clear_history, x, y) {
                    return Some(ModuleHitTarget::ClearWindowHistory);
                }
                if pt_in_rect(lay.btn_refresh_exes, x, y) {
                    return Some(ModuleHitTarget::RefreshRunningExes);
                }
                let total = core.draft_cfg.window_memory_exclusions.len();
                let max_scroll = total.saturating_sub(MODULE_EXCLUSIONS_VISIBLE_ROWS);
                let scroll = self.exclusions_scroll.min(max_scroll);
                let visible = total
                    .saturating_sub(scroll)
                    .min(MODULE_EXCLUSIONS_VISIBLE_ROWS);
                for vis_idx in 0..visible {
                    if pt_in_rect(lay.exclusion_remove_rect(vis_idx), x, y) {
                        return Some(ModuleHitTarget::RemoveExclusion(scroll + vis_idx));
                    }
                }
                let avail_count = core.available_running_exes_count().min(RUNNING_EXE_CHIP_SLOTS);
                for chip_idx in 0..avail_count {
                    if pt_in_rect(lay.running_chip_rect(chip_idx), x, y) {
                        return Some(ModuleHitTarget::AddRunningExclusion(chip_idx));
                    }
                }
            }
            ModuleId::Screenshots => {
                if pt_in_rect(lay.row_shots_clipboard, x, y) {
                    return Some(ModuleHitTarget::ToggleScreenshotsClipboard);
                }
                for (idx, r) in lay.btn_shots_previews.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return Some(ModuleHitTarget::SelectScreenshotPreview(idx));
                    }
                }
                for (idx, r) in lay.btn_shots_formats.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return Some(ModuleHitTarget::SelectScreenshotFormat(idx));
                    }
                }
                if core.draft_cfg.screenshots_format.supports_quality() {
                    for (idx, r) in lay.btn_shots_qualities.iter().enumerate() {
                        if pt_in_rect(*r, x, y) {
                            return Some(ModuleHitTarget::SelectScreenshotQuality(idx));
                        }
                    }
                }
                for (idx, r) in lay.btn_shots_folder_modes.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return Some(ModuleHitTarget::SelectScreenshotFolderMode(idx));
                    }
                }
                if pt_in_rect(lay.btn_shots_browse, x, y) {
                    return Some(ModuleHitTarget::BrowseScreenshotsDir);
                }
                for (idx, &action) in HOTKEYS_GROUP_SCREENSHOTS.iter().enumerate() {
                    if pt_in_rect(lay.btn_shots_hotkeys[idx], x, y) {
                        return Some(ModuleHitTarget::BindHotkey(action.index()));
                    }
                }
                if pt_in_rect(lay.btn_open_history, x, y) {
                    return Some(ModuleHitTarget::OpenScreenshotHistory);
                }
            }
            ModuleId::SecondaryTaskbar => {
                if pt_in_rect(lay.btn_taskbar_monitor_dropdown, x, y) {
                    return Some(ModuleHitTarget::TaskbarMonitorDropdownToggle);
                }
                if pt_in_rect(lay.btn_taskbar_alpha_minus, x, y) {
                    return Some(ModuleHitTarget::SecondaryTaskbarAlphaMinus);
                }
                if pt_in_rect(lay.btn_taskbar_alpha_plus, x, y) {
                    return Some(ModuleHitTarget::SecondaryTaskbarAlphaPlus);
                }
                for (idx, r) in lay.btn_taskbar_alphas.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return Some(ModuleHitTarget::SecondaryTaskbarAlphaPreset(idx));
                    }
                }
                if pt_in_rect(lay.btn_taskbar_delay_minus, x, y) {
                    return Some(ModuleHitTarget::SecondaryTaskbarDelayMinus);
                }
                if pt_in_rect(lay.btn_taskbar_delay_plus, x, y) {
                    return Some(ModuleHitTarget::SecondaryTaskbarDelayPlus);
                }
                for (idx, r) in lay.btn_taskbar_delays.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return Some(ModuleHitTarget::SecondaryTaskbarDelayPreset(idx));
                    }
                }
            }
            ModuleId::ImageViewer => {
                if pt_in_rect(lay.row_viewer_single_instance, x, y) {
                    return Some(ModuleHitTarget::ToggleViewerSingleInstance);
                }
                if pt_in_rect(lay.row_viewer_checkerboard, x, y) {
                    return Some(ModuleHitTarget::ToggleViewerCheckerboard);
                }
                for (idx, r) in lay.btn_viewer_wheels.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return Some(ModuleHitTarget::SelectViewerWheelMode(idx));
                    }
                }
                if pt_in_rect(lay.btn_viewer_assoc_toggle, x, y) {
                    return Some(ModuleHitTarget::ToggleWindowsImageAssoc);
                }
                if pt_in_rect(lay.btn_viewer_default_apps, x, y) {
                    return Some(ModuleHitTarget::OpenWindowsDefaultApps);
                }
                if pt_in_rect(lay.btn_open_image_file, x, y) {
                    return Some(ModuleHitTarget::OpenImageFileInViewer);
                }
            }
            ModuleId::Launcher => {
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
                match self.launcher_tab {
                    LauncherListTab::IncludedFolders => {
                        if pt_in_rect(lay.btn_launcher_add_folder, x, y) {
                            return Some(ModuleHitTarget::AddLauncherFolder);
                        }
                        let total = core.draft_cfg.launcher_folders.len();
                        let max_scroll = total.saturating_sub(LAUNCHER_FOLDERS_VISIBLE_ROWS);
                        let scroll = self.launcher_folders_scroll.min(max_scroll);
                        let visible = total
                            .saturating_sub(scroll)
                            .min(LAUNCHER_FOLDERS_VISIBLE_ROWS);
                        for vis_idx in 0..visible {
                            if pt_in_rect(lay.launcher_folder_remove_rect(vis_idx), x, y) {
                                return Some(ModuleHitTarget::RemoveLauncherFolder(
                                    scroll + vis_idx,
                                ));
                            }
                        }
                    }
                    LauncherListTab::ExcludedFolders => {
                        if pt_in_rect(lay.btn_launcher_add_folder, x, y) {
                            return Some(ModuleHitTarget::AddLauncherExcludedFolder);
                        }
                        let total = core.draft_cfg.launcher_excluded_folders.len();
                        let max_scroll = total.saturating_sub(LAUNCHER_FOLDERS_VISIBLE_ROWS);
                        let scroll = self.launcher_excluded_folders_scroll.min(max_scroll);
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
                        let scroll = self.launcher_patterns_scroll.min(max_scroll);
                        let visible = total
                            .saturating_sub(scroll)
                            .min(LAUNCHER_PATTERNS_VISIBLE_ROWS);
                        for vis_idx in 0..visible {
                            if pt_in_rect(lay.launcher_pattern_remove_rect(vis_idx), x, y) {
                                return Some(ModuleHitTarget::RemoveLauncherPattern(
                                    scroll + vis_idx,
                                ));
                            }
                        }
                    }
                }
            }
            ModuleId::ImageEditor => {
                if pt_in_rect(lay.btn_editor_hotkey, x, y) {
                    return Some(ModuleHitTarget::BindHotkey(
                        CommandAction::OpenImageEditor.index(),
                    ));
                }
                if pt_in_rect(lay.btn_editor_cut_fills[0], x, y) {
                    return Some(ModuleHitTarget::SelectEditorCutTransparent(true));
                }
                if pt_in_rect(lay.btn_editor_cut_fills[1], x, y) {
                    return Some(ModuleHitTarget::SelectEditorCutTransparent(false));
                }
                if pt_in_rect(lay.row_editor_checkerboard, x, y) {
                    return Some(ModuleHitTarget::ToggleEditorCheckerboard);
                }
                for (idx, r) in lay.btn_editor_launch_modes.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return Some(ModuleHitTarget::SelectEditorLaunchMode(idx));
                    }
                }
                for (idx, r) in lay.btn_editor_formats.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return Some(ModuleHitTarget::SelectEditorDefaultFormat(idx));
                    }
                }
                if pt_in_rect(lay.btn_editor_shortcut_start, x, y) {
                    return Some(ModuleHitTarget::ToggleEditorShortcut(
                        ShortcutLocation::StartMenu,
                    ));
                }
                if pt_in_rect(lay.btn_editor_shortcut_desktop, x, y) {
                    return Some(ModuleHitTarget::ToggleEditorShortcut(
                        ShortcutLocation::Desktop,
                    ));
                }
                if core.draft_cfg.enable_image_editor_module
                    && pt_in_rect(lay.btn_open_image_editor, x, y)
                {
                    return Some(ModuleHitTarget::OpenStandaloneImageEditor);
                }
            }
            ModuleId::WindowSnap => {
                if pt_in_rect(lay.row_snap_enabled, x, y) {
                    return Some(ModuleHitTarget::ToggleSnapEnabled);
                }
                if pt_in_rect(lay.row_snap_to_screen, x, y) {
                    return Some(ModuleHitTarget::ToggleSnapToScreen);
                }
                if pt_in_rect(lay.row_snap_to_windows, x, y) {
                    return Some(ModuleHitTarget::ToggleSnapToWindows);
                }
                if pt_in_rect(lay.row_snap_shift_bypass, x, y) {
                    return Some(ModuleHitTarget::ToggleSnapShiftBypass);
                }
                for (idx, r) in lay.btn_snap_distances.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return Some(ModuleHitTarget::SelectSnapDistance(idx));
                    }
                }
                for (idx, r) in lay.btn_snap_modifiers.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return Some(ModuleHitTarget::SelectSnapModifier(idx));
                    }
                }
                for (idx, r) in lay.btn_snap_mouse.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return Some(ModuleHitTarget::CycleSnapMouseAction(idx));
                    }
                }
                for (idx, &action) in HOTKEYS_GROUP_WINDOW_SNAP.iter().enumerate() {
                    if pt_in_rect(lay.btn_snap_hotkeys[idx], x, y) {
                        return Some(ModuleHitTarget::BindHotkey(action.index()));
                    }
                }
            }
        }

        if pt_in_rect(lay.btn_reset, x, y) {
            return Some(ModuleHitTarget::ResetModule);
        }
        None
    }

    pub(super) fn tooltip_at(
        &self,
        shell: &ShellLayout,
        x: i32,
        y: i32,
    ) -> Option<(&'static str, RECT)> {
        if self.has_open_dropdown() || y <= shell.header_divider_y {
            return None;
        }
        let y = y + self.scroll_y;
        let lay = &self.layout;
        let out = |tip: &'static str, anchor: RECT| Some((tip, shift_rect_y(anchor, -self.scroll_y)));
        match self.module {
            ModuleId::TitlebarGestures => {
                if pt_in_rect(lay.rect_titlebar_hint, x, y) {
                    return out(
                        "Определяется через системный хит-тест заголовка окна (HTCAPTION).",
                        lay.rect_titlebar_hint,
                    );
                }
            }
            ModuleId::FreeCursor => {
                if pt_in_rect(lay.row_fc_interval, x, y) {
                    return out(
                        "Периодически снимает ограничение курсора (ClipCursor) в активных 3D-играх.",
                        lay.row_fc_interval,
                    );
                }
            }
            ModuleId::WindowMemory => {
                if pt_in_rect(lay.rect_winmem_history_header, x, y)
                    || (pt_in_rect(lay.card_winmem_history, x, y)
                        && !pt_in_rect(lay.btn_clear_history, x, y))
                {
                    return out(
                        "Хранится локально в компактной базе SQLite с автоматической очисткой старых записей.",
                        lay.card_winmem_history,
                    );
                }
            }
            ModuleId::Screenshots => {
                if pt_in_rect(lay.row_enable, x, y) {
                    return out(
                        "Одноразовый захват кадра через DXGI / WGC без фоновой GPU-сессии и влияния на G-Sync.",
                        lay.row_enable,
                    );
                }
                if pt_in_rect(lay.row_shots_clipboard, x, y) {
                    return out(
                        "Копирует изображение в форматах PNG и DIB для совместимости со всеми приложениями.",
                        lay.row_shots_clipboard,
                    );
                }
                if pt_in_rect(lay.row_shots_preview, x, y) {
                    return out(
                        "Всплывающая миниатюра в правом нижнем углу без перехвата фокуса с быстрыми кнопками копирования, редактора и истории.",
                        lay.row_shots_preview,
                    );
                }
                if pt_in_rect(lay.btn_open_history, x, y) {
                    return out(
                        "Открывает отдельное окно галереи истории скриншотов (выгружает память при закрытии).",
                        lay.btn_open_history,
                    );
                }
            }
            ModuleId::Hotkeys | ModuleId::AltTab => {}
            ModuleId::SecondaryTaskbar => {
                if pt_in_rect(lay.row_taskbar_monitor, x, y) {
                    return out(
                        "Только доп. экраны, все экраны сразу (включая основной) или конкретный монитор.",
                        lay.row_taskbar_monitor,
                    );
                }
                if pt_in_rect(lay.row_taskbar_alpha, x, y) || pt_in_rect(lay.taskbar_alpha_well, x, y)
                {
                    return out(
                        "Клик −/+: ±5%. Shift+клик или колесо мыши: ±1% (0% = α 1/255, клики работают).",
                        lay.row_taskbar_alpha,
                    );
                }
                if pt_in_rect(lay.row_taskbar_delay, x, y) || pt_in_rect(lay.taskbar_delay_well, x, y)
                {
                    return out(
                        "Пауза перед скрытием после ухода курсора. Клик: ±50 мс · Shift или колесо: ±10 мс.",
                        lay.row_taskbar_delay,
                    );
                }
            }
            ModuleId::ImageViewer => {
                if pt_in_rect(lay.row_viewer_single_instance, x, y) {
                    return out(
                        "Если включено, открытие нового изображения заменяет уже открытое окно просмотра.",
                        lay.row_viewer_single_instance,
                    );
                }
                if pt_in_rect(lay.row_viewer_checkerboard, x, y) {
                    return out(
                        "Показывает тёмную шахматную сетку под полупрозрачными областями PNG, WebP, GIF и ICO.",
                        lay.row_viewer_checkerboard,
                    );
                }
                if pt_in_rect(lay.row_viewer_wheel, x, y) {
                    return out(
                        "Ctrl + колесо мыши всегда изменяет масштаб изображения независимо от выбранного режима.",
                        lay.row_viewer_wheel,
                    );
                }
                if pt_in_rect(lay.btn_viewer_assoc_toggle, x, y) {
                    return out(
                        "Добавляет или удаляет запись Easilith в HKCU\\Software\\Classes для меню «Открыть с помощью» и «Приложения по умолчанию» (без прав администратора).",
                        lay.btn_viewer_assoc_toggle,
                    );
                }
                if pt_in_rect(lay.btn_viewer_default_apps, x, y) {
                    return out(
                        "Открывает параметры Windows «Приложения по умолчанию», где можно назначить Easilith для нужных форматов изображений.",
                        lay.btn_viewer_default_apps,
                    );
                }
                if pt_in_rect(lay.btn_open_image_file, x, y) {
                    return out(
                        "Выбрать локальное изображение и открыть его в окне просмотра Easilith.",
                        lay.btn_open_image_file,
                    );
                }
            }
            ModuleId::Launcher => {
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
                    let tip = match self.launcher_tab {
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
            }
            ModuleId::ImageEditor => {
                if pt_in_rect(lay.row_enable, x, y) {
                    return out(
                        "При выключении модуля скрываются кнопки правки, хоткей не срабатывает, а открытые окна редактора закрываются.",
                        lay.row_enable,
                    );
                }
                if pt_in_rect(lay.row_editor_cut_fill, x, y) {
                    return out(
                        "Что оставлять на месте вырезанного фрагмента (Cutout / Delete): прозрачность (α=0) или текущий цвет кисти.",
                        lay.row_editor_cut_fill,
                    );
                }
                if pt_in_rect(lay.row_editor_checkerboard, x, y) {
                    return out(
                        "Отображать тёмную шахматную сетку под прозрачными областями при вырезании и редактировании PNG/WebP.",
                        lay.row_editor_checkerboard,
                    );
                }
                if pt_in_rect(lay.row_editor_launch_mode, x, y) {
                    return out(
                        "Что делать при запуске без файла (по горячей клавише, из трея или кнопкой ниже).",
                        lay.row_editor_launch_mode,
                    );
                }
                if pt_in_rect(lay.row_editor_format, x, y) {
                    return out(
                        "Формат файла по умолчанию в диалоге «Сохранить как» для нового холста или буфера обмена.",
                        lay.row_editor_format,
                    );
                }
                if pt_in_rect(lay.btn_editor_shortcut_start, x, y) {
                    return out(
                        "Создаёт, обновляет или удаляет ярлык «Редактор изображений Easilith» (--editor) в меню «Пуск».",
                        lay.btn_editor_shortcut_start,
                    );
                }
                if pt_in_rect(lay.btn_editor_shortcut_desktop, x, y) {
                    return out(
                        "Создаёт, обновляет или удаляет ярлык «Редактор изображений Easilith» (--editor) на Рабочем столе.",
                        lay.btn_editor_shortcut_desktop,
                    );
                }
                if pt_in_rect(lay.btn_open_image_editor, x, y) {
                    return out(
                        "Запустить отдельный процесс редактора изображений согласно выбранному режиму старта.",
                        lay.btn_open_image_editor,
                    );
                }
            }
            ModuleId::WindowSnap => {
                if pt_in_rect(lay.row_snap_enabled, x, y) {
                    return out(
                        "Работает событийно без фонового опроса. При выключении хуки полностью освобождаются.",
                        lay.row_snap_enabled,
                    );
                }
                if pt_in_rect(lay.row_snap_to_screen, x, y) {
                    return out(
                        "Учитывает рабочую область монитора (rcWork) и реальные видимые границы без теней DWM.",
                        lay.row_snap_to_screen,
                    );
                }
                if pt_in_rect(lay.row_snap_to_windows, x, y) {
                    return out(
                        "Снимок видимых окон собирается однократно в начале перетаскивания и сразу удаляется после.",
                        lay.row_snap_to_windows,
                    );
                }
                if pt_in_rect(lay.row_snap_shift_bypass, x, y) {
                    return out(
                        "Удерживайте Shift во время перетаскивания для точного позиционирования без прилипания.",
                        lay.row_snap_shift_bypass,
                    );
                }
                if pt_in_rect(lay.row_snap_modifier, x, y) {
                    return out(
                        "Зажмите выбранный модификатор и нажмите кнопку мыши над любым окном (Esc отменяет перетаскивание).",
                        lay.row_snap_modifier,
                    );
                }
                for (idx, r) in lay.btn_snap_mouse.iter().enumerate() {
                    if pt_in_rect(*r, x, y) {
                        return out(
                            "Клик — следующее действие, Shift+клик — предыдущее.",
                            lay.btn_snap_mouse[idx],
                        );
                    }
                }
            }
        }
        None
    }

    /// Handles `WM_MOUSEWHEEL` for inner module lists or steppers when the cursor hovers them.
    /// Returns `true` if consumed; returns `false` so the outer right pane can scroll.
    pub(super) unsafe fn handle_wheel(
        &mut self,
        hwnd: HWND,
        core: &Rc<RefCell<SharedSettingsCore>>,
        delta: i16,
        lparam: LPARAM,
    ) -> bool {
        let (sx, sy) = unpack_lparam_coords(lparam);
        let mut pt = POINT { x: sx, y: sy };
        if !ScreenToClient(hwnd, &mut pt).as_bool() {
            return false;
        }
        let ux = pt.x;
        let uy = pt.y + self.scroll_y;

        if self.module == ModuleId::WindowMemory {
            if !pt_in_rect(self.layout.card_winmem_exclusions, ux, uy) {
                return false;
            }
            let max_scroll = core
                .borrow()
                .draft_cfg
                .window_memory_exclusions
                .len()
                .saturating_sub(MODULE_EXCLUSIONS_VISIBLE_ROWS);
            if max_scroll == 0 {
                return false;
            }
            let mut changed = false;
            if self.exclusions_scroll > max_scroll {
                self.exclusions_scroll = max_scroll;
                changed = true;
            }
            if delta < 0 && self.exclusions_scroll < max_scroll {
                self.exclusions_scroll += 1;
                changed = true;
            } else if delta > 0 && self.exclusions_scroll > 0 {
                self.exclusions_scroll -= 1;
                changed = true;
            }
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
                return true;
            }
            return false;
        }

        if self.module == ModuleId::Launcher {
            if !pt_in_rect(self.layout.card_launcher_folders, ux, uy) {
                return false;
            }
            let (total, visible_cap, scroll_ref) = {
                let c = core.borrow();
                match self.launcher_tab {
                    LauncherListTab::IncludedFolders => (
                        c.draft_cfg.launcher_folders.len(),
                        LAUNCHER_FOLDERS_VISIBLE_ROWS,
                        &mut self.launcher_folders_scroll,
                    ),
                    LauncherListTab::ExcludedFolders => (
                        c.draft_cfg.launcher_excluded_folders.len(),
                        LAUNCHER_FOLDERS_VISIBLE_ROWS,
                        &mut self.launcher_excluded_folders_scroll,
                    ),
                    LauncherListTab::ExcludedPatterns => (
                        c.draft_cfg.launcher_excluded_patterns.len(),
                        LAUNCHER_PATTERNS_VISIBLE_ROWS,
                        &mut self.launcher_patterns_scroll,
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
            return false;
        }

        if self.module == ModuleId::SecondaryTaskbar
            && !self.taskbar_monitor_dropdown_open
            && delta != 0
        {
            let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let dir = if delta > 0 { 1 } else { -1 };
            let lay = &self.layout;
            let over_alpha = pt_in_rect(lay.row_taskbar_alpha, ux, uy)
                || pt_in_rect(lay.taskbar_alpha_well, ux, uy)
                || pt_in_rect(lay.rect_taskbar_alpha_val, ux, uy);
            let over_delay = pt_in_rect(lay.row_taskbar_delay, ux, uy)
                || pt_in_rect(lay.taskbar_delay_well, ux, uy)
                || pt_in_rect(lay.rect_taskbar_delay_val, ux, uy);
            if !over_alpha && !over_delay {
                return false;
            }

            let mut changed = false;
            if over_alpha {
                let mut c = core.borrow_mut();
                let next = step_taskbar_alpha(
                    c.draft_cfg.secondary_taskbar_idle_alpha,
                    dir,
                    shift,
                );
                if next != c.draft_cfg.secondary_taskbar_idle_alpha {
                    c.draft_cfg.secondary_taskbar_idle_alpha = next;
                    c.apply_config_immediately("Применение...", None);
                    changed = true;
                }
            } else if over_delay {
                let mut c = core.borrow_mut();
                let next = step_taskbar_delay(
                    c.draft_cfg.secondary_taskbar_leave_delay_ms,
                    dir,
                    shift,
                );
                if next != c.draft_cfg.secondary_taskbar_leave_delay_ms {
                    c.draft_cfg.secondary_taskbar_leave_delay_ms = next;
                    c.apply_config_immediately("Применение...", None);
                    changed = true;
                }
            }
            if changed {
                invalidate_all_windows(core);
            }
            return true;
        }

        false
    }

    /// Handles an instant-apply click on a module control (navigation / modal dialog / child process
    /// targets are handled by the caller with `RefCell` borrows dropped).
    pub(super) fn handle_click(&mut self, core: &mut SharedSettingsCore, target: ModuleHitTarget) {
        if !matches!(
            target,
            ModuleHitTarget::FocusLauncherPatternInput | ModuleHitTarget::AddLauncherPattern
        ) {
            self.launcher_pattern_focused = false;
        }
        if !matches!(
            target,
            ModuleHitTarget::BindTransfer
                | ModuleHitTarget::BindOpacityUp
                | ModuleHitTarget::BindOpacityDown
                | ModuleHitTarget::BindHotkey(_)
        ) {
            core.cancel_capture();
        }
        match target {
            ModuleHitTarget::ToggleModuleEnable => {
                core.toggle_module(self.module);
                core.apply_config_immediately("Применение...", None);
            }
            ModuleHitTarget::ToggleMiddleClick => {
                core.draft_cfg.enable_middle_click_transfer =
                    !core.draft_cfg.enable_middle_click_transfer;
                core.apply_config_immediately("Сохранение...", None);
            }
            ModuleHitTarget::ToggleWheelOpacity => {
                core.draft_cfg.enable_wheel_opacity = !core.draft_cfg.enable_wheel_opacity;
                core.apply_config_immediately("Сохранение...", None);
            }
            ModuleHitTarget::BindTransfer => {
                core.begin_capture(
                    CaptureTarget::Transfer,
                    InputCaptureKind::Trigger,
                    "Нажмите кнопку мыши, колесо или клавишу (Esc — отмена)".into(),
                );
            }
            ModuleHitTarget::BindOpacityUp => {
                core.begin_capture(
                    CaptureTarget::OpacityUp,
                    InputCaptureKind::Trigger,
                    "Нажмите кнопку мыши, прокрутите колесо или клавишу (Esc — отмена)".into(),
                );
            }
            ModuleHitTarget::BindOpacityDown => {
                core.begin_capture(
                    CaptureTarget::OpacityDown,
                    InputCaptureKind::Trigger,
                    "Нажмите кнопку мыши, прокрутите колесо или клавишу (Esc — отмена)".into(),
                );
            }
            ModuleHitTarget::CursorInterval(idx) => {
                if let Some(&ms) = CURSOR_INTERVAL_PRESETS.get(idx) {
                    if core.draft_cfg.free_cursor_interval_ms != ms {
                        core.draft_cfg.free_cursor_interval_ms = ms;
                        core.apply_config_immediately("Сохранение...", None);
                    }
                }
            }
            ModuleHitTarget::BindHotkey(idx) => {
                if let Some(&action) = CommandAction::ALL.get(idx) {
                    core.begin_capture(
                        CaptureTarget::Hotkey(idx),
                        InputCaptureKind::Hotkey,
                        format!(
                            "Нажмите новую комбинацию для «{}» (Esc — отмена)",
                            action.display_name()
                        ),
                    );
                }
            }
            ModuleHitTarget::AltTabDropdownToggle => {
                if !self.alt_tab_dropdown_open {
                    core.alt_tab_options = build_alt_tab_options(&core.draft_cfg);
                    self.alt_tab_dropdown_open = true;
                } else {
                    self.alt_tab_dropdown_open = false;
                }
                self.hovered = None;
            }
            ModuleHitTarget::AltTabOption(idx) => {
                let mut changed = false;
                if let Some(opt) = core.alt_tab_options.get(idx).cloned() {
                    if core.draft_cfg.alt_tab_mode != opt.mode
                        || core.draft_cfg.alt_tab_monitor_id != opt.monitor_id
                    {
                        core.draft_cfg.alt_tab_mode = opt.mode;
                        core.draft_cfg.alt_tab_monitor_id = opt.monitor_id;
                        changed = true;
                    }
                }
                self.alt_tab_dropdown_open = false;
                self.hovered = None;
                if changed {
                    core.apply_config_immediately("Применение...", None);
                }
            }
            ModuleHitTarget::RemoveExclusion(idx) => {
                if idx < core.draft_cfg.window_memory_exclusions.len() {
                    core.draft_cfg.window_memory_exclusions.remove(idx);
                    let max_scroll = core
                        .draft_cfg
                        .window_memory_exclusions
                        .len()
                        .saturating_sub(MODULE_EXCLUSIONS_VISIBLE_ROWS);
                    self.exclusions_scroll = self.exclusions_scroll.min(max_scroll);
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            ModuleHitTarget::AddRunningExclusion(chip_idx) => {
                if core.draft_cfg.window_memory_exclusions.len() < 256 {
                    let selected = core
                        .running_exes
                        .iter()
                        .filter(|exe| {
                            !core
                                .draft_cfg
                                .window_memory_exclusions
                                .iter()
                                .any(|ex| ex.eq_ignore_ascii_case(exe))
                        })
                        .nth(chip_idx)
                        .cloned();
                    if let Some(exe) = selected {
                        core.draft_cfg.window_memory_exclusions.push(exe);
                        core.apply_config_immediately("Сохранение...", None);
                    }
                }
            }
            ModuleHitTarget::RefreshRunningExes => {
                core.running_exes = list_running_window_exes();
                core.set_status(StatusKind::Notice, "Список открытых окон обновлён.");
            }
            ModuleHitTarget::ToggleScreenshotsClipboard => {
                core.draft_cfg.screenshots_copy_to_clipboard =
                    !core.draft_cfg.screenshots_copy_to_clipboard;
                core.apply_config_immediately("Сохранение...", None);
            }
            ModuleHitTarget::SelectScreenshotPreview(idx) => {
                if let Some(&sec) = SCREENSHOT_PREVIEW_PRESETS.get(idx) {
                    if core.draft_cfg.screenshots_preview_duration_sec != sec {
                        core.draft_cfg.screenshots_preview_duration_sec = sec;
                        core.apply_config_immediately("Сохранение...", None);
                    }
                }
            }
            ModuleHitTarget::SelectScreenshotFormat(idx) => {
                if let Some(&fmt) = SCREENSHOT_FORMAT_PRESETS.get(idx) {
                    if core.draft_cfg.screenshots_format != fmt {
                        core.draft_cfg.screenshots_format = fmt;
                        core.apply_config_immediately("Сохранение...", None);
                    }
                }
            }
            ModuleHitTarget::SelectScreenshotQuality(idx) => {
                if let Some(&q) = SCREENSHOT_QUALITY_PRESETS.get(idx) {
                    if core.draft_cfg.screenshots_quality != q {
                        core.draft_cfg.screenshots_quality = q;
                        core.apply_config_immediately("Сохранение...", None);
                    }
                }
            }
            ModuleHitTarget::SelectScreenshotFolderMode(idx) => {
                if let Some(&mode) = SCREENSHOT_FOLDER_MODE_PRESETS.get(idx) {
                    if core.draft_cfg.screenshots_folder_mode != mode {
                        core.draft_cfg.screenshots_folder_mode = mode;
                        core.apply_config_immediately("Сохранение...", None);
                    }
                }
            }
            ModuleHitTarget::TaskbarMonitorDropdownToggle => {
                if !self.taskbar_monitor_dropdown_open {
                    core.taskbar_monitor_options = build_taskbar_monitor_options(&core.draft_cfg);
                    self.taskbar_monitor_dropdown_open = true;
                } else {
                    self.taskbar_monitor_dropdown_open = false;
                }
                self.hovered = None;
            }
            ModuleHitTarget::TaskbarMonitorOption(idx) => {
                let mut changed = false;
                if let Some(opt) = core.taskbar_monitor_options.get(idx).cloned() {
                    if core.draft_cfg.secondary_taskbar_monitor_mode != opt.mode
                        || core.draft_cfg.secondary_taskbar_monitor_id != opt.monitor_id
                    {
                        core.draft_cfg.secondary_taskbar_monitor_mode = opt.mode;
                        core.draft_cfg.secondary_taskbar_monitor_id = opt.monitor_id;
                        changed = true;
                    }
                }
                self.taskbar_monitor_dropdown_open = false;
                self.hovered = None;
                if changed {
                    core.apply_config_immediately("Применение...", None);
                }
            }
            ModuleHitTarget::SecondaryTaskbarAlphaMinus
            | ModuleHitTarget::SecondaryTaskbarAlphaPlus => {
                let fine = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
                let dir = if target == ModuleHitTarget::SecondaryTaskbarAlphaPlus {
                    1
                } else {
                    -1
                };
                let next =
                    step_taskbar_alpha(core.draft_cfg.secondary_taskbar_idle_alpha, dir, fine);
                if core.draft_cfg.secondary_taskbar_idle_alpha != next {
                    core.draft_cfg.secondary_taskbar_idle_alpha = next;
                    core.apply_config_immediately("Применение...", None);
                }
            }
            ModuleHitTarget::SecondaryTaskbarAlphaPreset(idx) => {
                if let Some(&(alpha, _, _)) = SECONDARY_TASKBAR_ALPHA_PRESETS.get(idx) {
                    if core.draft_cfg.secondary_taskbar_idle_alpha != alpha {
                        core.draft_cfg.secondary_taskbar_idle_alpha = alpha;
                        core.apply_config_immediately("Применение...", None);
                    }
                }
            }
            ModuleHitTarget::SecondaryTaskbarDelayMinus
            | ModuleHitTarget::SecondaryTaskbarDelayPlus => {
                let fine = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
                let dir = if target == ModuleHitTarget::SecondaryTaskbarDelayPlus {
                    1
                } else {
                    -1
                };
                let next =
                    step_taskbar_delay(core.draft_cfg.secondary_taskbar_leave_delay_ms, dir, fine);
                if core.draft_cfg.secondary_taskbar_leave_delay_ms != next {
                    core.draft_cfg.secondary_taskbar_leave_delay_ms = next;
                    core.apply_config_immediately("Применение...", None);
                }
            }
            ModuleHitTarget::SecondaryTaskbarDelayPreset(idx) => {
                if let Some(&(delay_ms, _)) = SECONDARY_TASKBAR_DELAY_PRESETS.get(idx) {
                    if core.draft_cfg.secondary_taskbar_leave_delay_ms != delay_ms {
                        core.draft_cfg.secondary_taskbar_leave_delay_ms = delay_ms;
                        core.apply_config_immediately("Применение...", None);
                    }
                }
            }
            ModuleHitTarget::ToggleViewerSingleInstance => {
                core.draft_cfg.image_viewer_single_instance =
                    !core.draft_cfg.image_viewer_single_instance;
                core.apply_config_immediately("Сохранение...", None);
            }
            ModuleHitTarget::ToggleViewerCheckerboard => {
                core.draft_cfg.image_viewer_checkerboard =
                    !core.draft_cfg.image_viewer_checkerboard;
                core.apply_config_immediately("Сохранение...", None);
            }
            ModuleHitTarget::SelectViewerWheelMode(idx) => {
                if let Some(&mode) = IMAGE_VIEWER_WHEEL_PRESETS.get(idx) {
                    if core.draft_cfg.image_viewer_wheel_mode != mode {
                        core.draft_cfg.image_viewer_wheel_mode = mode;
                        core.apply_config_immediately("Сохранение...", None);
                    }
                }
            }
            ModuleHitTarget::ToggleLauncherRecent => {
                core.draft_cfg.launcher_index_recent = !core.draft_cfg.launcher_index_recent;
                core.apply_config_immediately("Сохранение...", None);
            }
            ModuleHitTarget::ToggleLauncherGitignore => {
                core.draft_cfg.launcher_respect_gitignore =
                    !core.draft_cfg.launcher_respect_gitignore;
                core.apply_config_immediately("Обновление фильтра индексации...", None);
            }
            ModuleHitTarget::SelectLauncherMaxResults(idx) => {
                if let Some(&val) = LAUNCHER_MAX_RESULTS_PRESETS.get(idx) {
                    if core.draft_cfg.launcher_max_results != val {
                        core.draft_cfg.launcher_max_results = val;
                        core.apply_config_immediately("Сохранение...", None);
                    }
                }
            }
            ModuleHitTarget::SelectLauncherTab(idx) => {
                let next = LauncherListTab::from_index(idx);
                if self.launcher_tab != next {
                    self.launcher_tab = next;
                    self.launcher_pattern_focused = false;
                    self.hovered = None;
                }
            }
            ModuleHitTarget::RemoveLauncherFolder(idx) => {
                if idx < core.draft_cfg.launcher_folders.len() {
                    core.draft_cfg.launcher_folders.remove(idx);
                    let max_scroll = core
                        .draft_cfg
                        .launcher_folders
                        .len()
                        .saturating_sub(LAUNCHER_FOLDERS_VISIBLE_ROWS);
                    self.launcher_folders_scroll = self.launcher_folders_scroll.min(max_scroll);
                    core.apply_config_immediately("Обновление списка папок...", None);
                }
            }
            ModuleHitTarget::RemoveLauncherExcludedFolder(idx) => {
                if idx < core.draft_cfg.launcher_excluded_folders.len() {
                    core.draft_cfg.launcher_excluded_folders.remove(idx);
                    let max_scroll = core
                        .draft_cfg
                        .launcher_excluded_folders
                        .len()
                        .saturating_sub(LAUNCHER_FOLDERS_VISIBLE_ROWS);
                    self.launcher_excluded_folders_scroll =
                        self.launcher_excluded_folders_scroll.min(max_scroll);
                    core.apply_config_immediately("Обновление исключений...", None);
                }
            }
            ModuleHitTarget::FocusLauncherPatternInput => {
                self.launcher_pattern_focused = true;
            }
            ModuleHitTarget::AddLauncherPattern => {
                self.launcher_pattern_focused = true;
                self.commit_launcher_pattern_input(core);
            }
            ModuleHitTarget::RemoveLauncherPattern(idx) => {
                if idx < core.draft_cfg.launcher_excluded_patterns.len() {
                    core.draft_cfg.launcher_excluded_patterns.remove(idx);
                    let max_scroll = core
                        .draft_cfg
                        .launcher_excluded_patterns
                        .len()
                        .saturating_sub(LAUNCHER_PATTERNS_VISIBLE_ROWS);
                    self.launcher_patterns_scroll = self.launcher_patterns_scroll.min(max_scroll);
                    core.apply_config_immediately("Обновление масок исключений...", None);
                }
            }
            ModuleHitTarget::ClearLauncherPatterns => {
                if !core.draft_cfg.launcher_excluded_patterns.is_empty() {
                    core.draft_cfg.launcher_excluded_patterns.clear();
                    self.launcher_patterns_scroll = 0;
                    core.apply_config_immediately("Очистка пользовательских масок...", None);
                }
            }
            ModuleHitTarget::SelectEditorCutTransparent(transparent) => {
                if core.draft_cfg.image_editor_cut_transparent != transparent {
                    core.draft_cfg.image_editor_cut_transparent = transparent;
                    core.apply_config_immediately("Сохранение...", None);
                }
            }
            ModuleHitTarget::ToggleEditorCheckerboard => {
                core.draft_cfg.image_editor_checkerboard =
                    !core.draft_cfg.image_editor_checkerboard;
                core.apply_config_immediately("Сохранение...", None);
            }
            ModuleHitTarget::SelectEditorLaunchMode(idx) => {
                if let Some(&mode) = IMAGE_EDITOR_LAUNCH_MODE_PRESETS.get(idx) {
                    if core.draft_cfg.image_editor_launch_mode != mode {
                        core.draft_cfg.image_editor_launch_mode = mode;
                        core.apply_config_immediately("Сохранение...", None);
                    }
                }
            }
            ModuleHitTarget::SelectEditorDefaultFormat(idx) => {
                if let Some(&fmt) = SCREENSHOT_FORMAT_PRESETS.get(idx) {
                    if core.draft_cfg.image_editor_default_format != fmt {
                        core.draft_cfg.image_editor_default_format = fmt;
                        core.apply_config_immediately("Сохранение...", None);
                    }
                }
            }
            ModuleHitTarget::ToggleSnapEnabled => {
                core.draft_cfg.window_snap_enabled = !core.draft_cfg.window_snap_enabled;
                core.apply_config_immediately("Сохранение...", None);
            }
            ModuleHitTarget::ToggleSnapToScreen => {
                core.draft_cfg.window_snap_to_screen = !core.draft_cfg.window_snap_to_screen;
                core.apply_config_immediately("Сохранение...", None);
            }
            ModuleHitTarget::ToggleSnapToWindows => {
                core.draft_cfg.window_snap_to_windows = !core.draft_cfg.window_snap_to_windows;
                core.apply_config_immediately("Сохранение...", None);
            }
            ModuleHitTarget::ToggleSnapShiftBypass => {
                core.draft_cfg.window_snap_shift_bypass = !core.draft_cfg.window_snap_shift_bypass;
                core.apply_config_immediately("Сохранение...", None);
            }
            ModuleHitTarget::SelectSnapDistance(idx) => {
                if let Some(&px) = SNAP_DISTANCE_PRESETS.get(idx) {
                    if core.draft_cfg.window_snap_distance_px != px {
                        core.draft_cfg.window_snap_distance_px = px;
                        core.apply_config_immediately("Сохранение...", None);
                    }
                }
            }
            ModuleHitTarget::SelectSnapModifier(idx) => {
                if let Some(&modifier) = SNAP_MODIFIER_PRESETS.get(idx) {
                    if core.draft_cfg.window_snap_modifier != modifier {
                        core.draft_cfg.window_snap_modifier = modifier;
                        core.apply_config_immediately("Сохранение...", None);
                    }
                }
            }
            ModuleHitTarget::CycleSnapMouseAction(slot) => {
                let reverse = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
                let field = match slot {
                    0 => &mut core.draft_cfg.window_snap_lmb_action,
                    1 => &mut core.draft_cfg.window_snap_rmb_action,
                    2 => &mut core.draft_cfg.window_snap_mmb_action,
                    3 => &mut core.draft_cfg.window_snap_x1_action,
                    _ => &mut core.draft_cfg.window_snap_x2_action,
                };
                let all = SnapMouseAction::ALL;
                let cur_idx = all.iter().position(|&a| a == *field).unwrap_or(0);
                let next_idx = if reverse {
                    (cur_idx + all.len() - 1) % all.len()
                } else {
                    (cur_idx + 1) % all.len()
                };
                *field = all[next_idx];
                core.apply_config_immediately("Сохранение...", None);
            }
            ModuleHitTarget::ResetModule => {
                self.alt_tab_dropdown_open = false;
                self.taskbar_monitor_dropdown_open = false;
                self.exclusions_scroll = 0;
                self.launcher_tab = LauncherListTab::IncludedFolders;
                self.launcher_folders_scroll = 0;
                self.launcher_excluded_folders_scroll = 0;
                self.launcher_patterns_scroll = 0;
                self.launcher_pattern_input.clear();
                self.launcher_pattern_focused = false;
                core.reset_module_to_default(self.module);
                core.apply_config_immediately(
                    "Сброс...",
                    Some(format!(
                        "Параметры «{}» сброшены к значениям по умолчанию.",
                        self.module.display_name()
                    )),
                );
            }
            ModuleHitTarget::BreadcrumbParent
            | ModuleHitTarget::BrowseScreenshotsDir
            | ModuleHitTarget::ClearWindowHistory
            | ModuleHitTarget::OpenScreenshotHistory
            | ModuleHitTarget::ToggleWindowsImageAssoc
            | ModuleHitTarget::OpenWindowsDefaultApps
            | ModuleHitTarget::OpenImageFileInViewer
            | ModuleHitTarget::AddLauncherFolder
            | ModuleHitTarget::AddLauncherExcludedFolder
            | ModuleHitTarget::RebuildLauncherIndex
            | ModuleHitTarget::ToggleEditorShortcut(_)
            | ModuleHitTarget::OpenStandaloneImageEditor => {}
        }
    }
}

/// Draws the sticky top header vector shapes for an inline module page (breadcrumb back chevron).
/// Intentionally draws NO hover box around the breadcrumb link (cursor + text/icon highlight only).
pub(super) fn draw_inline_module_header_shapes(canvas: &mut Canvas, view: &InlineModuleView) {
    let lay = &view.layout;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let back_active = view.hovered == Some(ModuleHitTarget::BreadcrumbParent)
        || view.pressed == Some(ModuleHitTarget::BreadcrumbParent);

    draw_chevron_left(
        canvas,
        s(CONTENT_LEFT + 5) as f32,
        s(23) as f32,
        sf(0.88),
        if back_active {
            COL_ACCENT
        } else {
            COL_TEXT_MUTED
        },
    );
}

/// Draws the sticky top header text for an inline module page (`< Category / Module` + subtitle).
pub(super) unsafe fn draw_inline_module_header_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
) {
    let lay = &view.layout;
    let s = |px: i32| lay.scale(px);
    let back_active = view.hovered == Some(ModuleHitTarget::BreadcrumbParent)
        || view.pressed == Some(ModuleHitTarget::BreadcrumbParent);

    let parent_label = view.module.category().display_name();
    let parent_left = s(CONTENT_LEFT + 14);
    let parent_w = measure_text_width(mem_dc, fonts.body, parent_label);
    let sep_w = measure_text_width(mem_dc, fonts.body, "/");
    let gap = s(7);

    draw_text_line(
        mem_dc,
        fonts.body,
        if back_active {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        RECT {
            left: parent_left,
            top: s(11),
            right: parent_left + parent_w + s(4),
            bottom: s(35),
        },
        parent_label,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let sep_left = parent_left + parent_w + gap;
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_DIM,
        RECT {
            left: sep_left,
            top: s(11),
            right: sep_left + sep_w + s(2),
            bottom: s(35),
        },
        "/",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let title_left = sep_left + sep_w + gap;
    draw_text_line(
        mem_dc,
        fonts.title,
        COL_TEXT_PRIMARY,
        RECT {
            left: title_left,
            top: s(10),
            right: s(CONTENT_RIGHT),
            bottom: s(35),
        },
        view.module.display_name(),
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CONTENT_LEFT),
            top: s(36),
            right: s(CONTENT_RIGHT),
            bottom: s(54),
        },
        view.module.subtitle(),
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

/// Draws scrollable SDF shapes for the active inline module page (shifted by `-view.scroll_y`).
pub(super) fn draw_inline_module_content_shapes(
    canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    avail_running: &[String],
    border_w: f32,
) {
    let lay = &view.layout;
    let dpi = lay.dpi;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);

    // Master enable card
    canvas.draw_rounded_box(
        sr(lay.card_enable),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_enable),
        core.module_enabled(view.module),
        view.hovered == Some(ModuleHitTarget::ToggleModuleEnable),
        border_w,
    );

    // Module-specific body shapes
    match view.module {
        ModuleId::TitlebarGestures => {
            draw_titlebar_shapes(canvas, view, core, border_w);
        }
        ModuleId::Hotkeys => {
            draw_window_hotkeys_shapes(canvas, view, core, border_w);
        }
        ModuleId::FreeCursor => {
            draw_free_cursor_shapes(canvas, view, core, border_w);
        }
        ModuleId::AltTab => {
            draw_alt_tab_shapes(canvas, view, core, border_w);
        }
        ModuleId::WindowMemory => {
            draw_window_memory_shapes(canvas, view, core, avail_running, border_w);
        }
        ModuleId::Screenshots => {
            draw_screenshots_shapes(canvas, view, core, border_w);
        }
        ModuleId::SecondaryTaskbar => {
            draw_secondary_taskbar_shapes(canvas, view, core, border_w);
        }
        ModuleId::ImageViewer => {
            draw_image_viewer_shapes(canvas, view, core, border_w);
        }
        ModuleId::Launcher => {
            draw_launcher_shapes(canvas, view, core, border_w);
        }
        ModuleId::ImageEditor => {
            draw_image_editor_shapes(canvas, view, core, border_w);
        }
        ModuleId::WindowSnap => {
            draw_window_snap_shapes(canvas, view, core, border_w);
        }
    }

    // Footer reset button (inside scroll flow with BOTTOM_SCROLL_PAD below)
    draw_action_button_shape(
        canvas,
        sr(lay.btn_reset),
        sf(4.0),
        border_w,
        false,
        view.hovered == Some(ModuleHitTarget::ResetModule),
        view.pressed == Some(ModuleHitTarget::ResetModule),
    );

    // Footer "Открыть историю" launcher button for Screenshots module
    if view.module == ModuleId::Screenshots {
        let btn = sr(lay.btn_open_history);
        let hist_hov = view.hovered == Some(ModuleHitTarget::OpenScreenshotHistory);
        let hist_prs = view.pressed == Some(ModuleHitTarget::OpenScreenshotHistory);
        draw_action_button_shape(
            canvas,
            btn,
            sf(4.0),
            border_w,
            false,
            hist_hov,
            hist_prs,
        );
        draw_icon_history(
            canvas,
            (btn.left + s(18)) as f32,
            (btn.top + btn.bottom) as f32 * 0.5,
            sf(0.92),
            if hist_hov || hist_prs {
                COL_ACCENT
            } else {
                COL_TEXT_SECONDARY
            },
        );
    }

    // Footer "Открыть файл…" launcher button for Image Viewer module
    if view.module == ModuleId::ImageViewer {
        let btn = sr(lay.btn_open_image_file);
        let open_hov = view.hovered == Some(ModuleHitTarget::OpenImageFileInViewer);
        let open_prs = view.pressed == Some(ModuleHitTarget::OpenImageFileInViewer);
        draw_action_button_shape(
            canvas,
            btn,
            sf(4.0),
            border_w,
            false,
            open_hov,
            open_prs,
        );
        draw_icon_folder(
            canvas,
            (btn.left + s(18)) as f32,
            (btn.top + btn.bottom) as f32 * 0.5,
            sf(0.92),
            if open_hov || open_prs {
                COL_ACCENT
            } else {
                COL_TEXT_SECONDARY
            },
        );
    }

    // Footer "Открыть редактор" launcher button for Image Editor module
    if view.module == ModuleId::ImageEditor {
        let btn = sr(lay.btn_open_image_editor);
        let ed_on = core.draft_cfg.enable_image_editor_module;
        let ed_hov = ed_on && view.hovered == Some(ModuleHitTarget::OpenStandaloneImageEditor);
        let ed_prs = ed_on && view.pressed == Some(ModuleHitTarget::OpenStandaloneImageEditor);
        draw_action_button_shape(
            canvas,
            btn,
            sf(4.0),
            border_w,
            false,
            ed_hov,
            ed_prs,
        );
        draw_icon_pencil(
            canvas,
            (btn.left + s(18)) as f32,
            (btn.top + btn.bottom) as f32 * 0.5,
            sf(0.92),
            if !ed_on {
                COL_TEXT_DIM
            } else if ed_hov || ed_prs {
                COL_ACCENT
            } else {
                COL_TEXT_SECONDARY
            },
        );
    }
}

/// Draws scrollable ClearType text for the active inline module page (shifted by `-view.scroll_y`).
pub(super) unsafe fn draw_inline_module_content_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
    avail_running: &[String],
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sr = |r: RECT| shift_rect_y(r, dy);
    let (badge_text, badge_col) = core.module_status_badge(view.module);

    // Master enable row text + live badge
    let row_en = sr(lay.row_enable);
    draw_text_line(
        mem_dc,
        fonts.body_semi,
        if core.module_enabled(view.module) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_en.top,
            right: row_en.right - s(210),
            bottom: row_en.bottom,
        },
        view.module.enable_label(),
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        badge_col,
        RECT {
            left: row_en.right - s(206),
            top: row_en.top,
            right: row_en.right - s(56),
            bottom: row_en.bottom,
        },
        &badge_text,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Module-specific body text
    match view.module {
        ModuleId::TitlebarGestures => draw_titlebar_text(mem_dc, view, fonts, core),
        ModuleId::Hotkeys => draw_window_hotkeys_text(mem_dc, view, fonts, core),
        ModuleId::FreeCursor => draw_free_cursor_text(mem_dc, view, fonts, core),
        ModuleId::AltTab => draw_alt_tab_text(mem_dc, view, fonts, core),
        ModuleId::WindowMemory => {
            draw_window_memory_text(mem_dc, view, fonts, core, avail_running);
        }
        ModuleId::Screenshots => draw_screenshots_text(mem_dc, view, fonts, core),
        ModuleId::SecondaryTaskbar => {
            draw_secondary_taskbar_text(mem_dc, view, fonts, core);
        }
        ModuleId::ImageViewer => {
            draw_image_viewer_text(mem_dc, view, fonts, core);
        }
        ModuleId::Launcher => {
            draw_launcher_text(mem_dc, view, fonts, core);
        }
        ModuleId::ImageEditor => {
            draw_image_editor_text(mem_dc, view, fonts, core);
        }
        ModuleId::WindowSnap => {
            draw_window_snap_text(mem_dc, view, fonts, core);
        }
    }

    // Footer button labels & transient feedback text
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        sr(lay.btn_reset),
        "По умолчанию",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    if view.module == ModuleId::Screenshots {
        let btn = sr(lay.btn_open_history);
        draw_text_line(
            mem_dc,
            fonts.body,
            COL_TEXT_PRIMARY,
            RECT {
                left: btn.left + s(26),
                top: btn.top,
                right: btn.right - s(6),
                bottom: btn.bottom,
            },
            "Открыть историю",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    if view.module == ModuleId::ImageViewer {
        let btn = sr(lay.btn_open_image_file);
        draw_text_line(
            mem_dc,
            fonts.body,
            COL_TEXT_PRIMARY,
            RECT {
                left: btn.left + s(24),
                top: btn.top,
                right: btn.right - s(6),
                bottom: btn.bottom,
            },
            "Открыть файл…",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    if view.module == ModuleId::ImageEditor {
        let btn = sr(lay.btn_open_image_editor);
        draw_text_line(
            mem_dc,
            fonts.body,
            if core.draft_cfg.enable_image_editor_module {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_DIM
            },
            RECT {
                left: btn.left + s(24),
                top: btn.top,
                right: btn.right - s(6),
                bottom: btn.bottom,
            },
            "Открыть редактор",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    if core.status_kind != StatusKind::Idle && !core.status_text.is_empty() {
        let status_col = match core.status_kind {
            StatusKind::Idle => COL_TEXT_MUTED,
            StatusKind::Capturing => COL_ACCENT,
            StatusKind::Notice => COL_TEXT_SECONDARY,
            StatusKind::Error => COL_ERROR_TEXT,
        };
        draw_text_line(
            mem_dc,
            fonts.small,
            status_col,
            sr(lay.status_rect),
            &core.status_text,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}

/// Renders an open Alt+Tab or SecondaryTaskbar dropdown flyout over the off-screen buffer in Pass 3.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn draw_inline_module_dropdown_overlay(
    mem_dc: HDC,
    canvas: &mut Canvas,
    bmi: &BITMAPINFO,
    old_bmp: HGDIOBJ,
    mem_bmp: HBITMAP,
    width: i32,
    height: i32,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
    border_w: f32,
) {
    let mut readback_bmi = *bmi;
    SelectObject(mem_dc, old_bmp);
    let _ = GetDIBits(
        mem_dc,
        mem_bmp,
        0,
        height as u32,
        Some(canvas.pixels.as_mut_ptr().cast()),
        &mut readback_bmi,
        DIB_RGB_COLORS,
    );
    SelectObject(mem_dc, mem_bmp);

    let selected_alt_tab_idx = if view.module == ModuleId::AltTab {
        core.selected_alt_tab_index()
    } else {
        0
    };
    let selected_taskbar_mon_idx = if view.module == ModuleId::SecondaryTaskbar {
        core.selected_taskbar_monitor_index()
    } else {
        0
    };

    let item_rects = if view.module == ModuleId::AltTab {
        let (_popup_rect, item_rects) = draw_alt_tab_dropdown_shapes(
            canvas,
            view,
            core,
            selected_alt_tab_idx,
            border_w,
        );
        item_rects
    } else {
        let (_popup_rect, item_rects) = draw_taskbar_monitor_dropdown_shapes(
            canvas,
            view,
            core,
            selected_taskbar_mon_idx,
            border_w,
        );
        item_rects
    };

    let _ = SetDIBitsToDevice(
        mem_dc,
        0,
        0,
        width as u32,
        height as u32,
        0,
        0,
        0,
        height as u32,
        canvas.pixels.as_ptr().cast(),
        bmi,
        DIB_RGB_COLORS,
    );

    if view.module == ModuleId::AltTab {
        draw_alt_tab_dropdown_text(
            mem_dc,
            view,
            fonts,
            core,
            &item_rects,
            selected_alt_tab_idx,
        );
    } else {
        draw_taskbar_monitor_dropdown_text(
            mem_dc,
            view,
            fonts,
            core,
            &item_rects,
            selected_taskbar_mon_idx,
        );
    }
}

// ============================================================================
// Module 0: Titlebar Gestures
// ============================================================================

fn draw_titlebar_shapes(
    canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    border_w: f32,
) {
    let lay = &view.layout;
    let dpi = lay.dpi;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);
    let enabled = core.draft_cfg.enable_titlebar_gestures;

    canvas.draw_rounded_box(
        sr(lay.card_titlebar),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_middle_click),
        core.draft_cfg.enable_middle_click_transfer && enabled,
        view.hovered == Some(ModuleHitTarget::ToggleMiddleClick),
        border_w,
    );
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_transfer),
        sf(4.0),
        border_w,
        core.draft_cfg.enable_middle_click_transfer && enabled,
        core.capturing == Some(CaptureTarget::Transfer),
        view.hovered == Some(ModuleHitTarget::BindTransfer),
        view.pressed == Some(ModuleHitTarget::BindTransfer),
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(209), COL_DIVIDER);

    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_wheel_opacity),
        core.draft_cfg.enable_wheel_opacity && enabled,
        view.hovered == Some(ModuleHitTarget::ToggleWheelOpacity),
        border_w,
    );
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_opacity_up),
        sf(4.0),
        border_w,
        core.draft_cfg.enable_wheel_opacity && enabled,
        core.capturing == Some(CaptureTarget::OpacityUp),
        view.hovered == Some(ModuleHitTarget::BindOpacityUp),
        view.pressed == Some(ModuleHitTarget::BindOpacityUp),
    );
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_opacity_down),
        sf(4.0),
        border_w,
        core.draft_cfg.enable_wheel_opacity && enabled,
        core.capturing == Some(CaptureTarget::OpacityDown),
        view.hovered == Some(ModuleHitTarget::BindOpacityDown),
        view.pressed == Some(ModuleHitTarget::BindOpacityDown),
    );
}

unsafe fn draw_titlebar_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sr = |r: RECT| shift_rect_y(r, dy);
    let enabled = core.draft_cfg.enable_titlebar_gestures;

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(520),
            bottom: sy(160),
        },
        "Действия мышью по заголовку",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(520),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        "Нажмите на кнопку для смены",
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let transfer_cap = core.capturing == Some(CaptureTarget::Transfer);
    let transfer_on = core.draft_cfg.enable_middle_click_transfer && enabled;
    let row_mid = sr(lay.row_middle_click);
    let btn_tr = sr(lay.btn_transfer);
    draw_text_line(
        mem_dc,
        fonts.body,
        if transfer_cap {
            COL_ACCENT
        } else if transfer_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_mid.top,
            right: btn_tr.left - s(8),
            bottom: row_mid.bottom,
        },
        "Перенос окна на другой монитор",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let transfer_label = if transfer_cap {
        "Нажмите кнопку...".to_string()
    } else {
        core.draft_cfg.parsed_transfer_trigger().format_display()
    };
    draw_text_line(
        mem_dc,
        if transfer_cap {
            fonts.small
        } else {
            fonts.keycap
        },
        if transfer_cap {
            COL_ACCENT
        } else if transfer_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        btn_tr,
        &transfer_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let op_up_cap = core.capturing == Some(CaptureTarget::OpacityUp);
    let op_dn_cap = core.capturing == Some(CaptureTarget::OpacityDown);
    let opacity_on = core.draft_cfg.enable_wheel_opacity && enabled;
    let row_op = sr(lay.row_wheel_opacity);
    let btn_up = sr(lay.btn_opacity_up);
    let btn_dn = sr(lay.btn_opacity_down);
    draw_text_line(
        mem_dc,
        fonts.body,
        if op_up_cap || op_dn_cap {
            COL_ACCENT
        } else if opacity_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_op.top,
            right: btn_up.left - s(8),
            bottom: row_op.bottom,
        },
        "Прозрачность окна",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let op_up_label = if op_up_cap {
        "Нажмите...".to_string()
    } else {
        format!(
            "+ {}",
            core.draft_cfg.parsed_opacity_up_trigger().format_display()
        )
    };
    draw_text_line(
        mem_dc,
        if op_up_cap { fonts.small } else { fonts.keycap },
        if op_up_cap {
            COL_ACCENT
        } else if opacity_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        btn_up,
        &op_up_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let op_dn_label = if op_dn_cap {
        "Нажмите...".to_string()
    } else {
        format!(
            "− {}",
            core.draft_cfg
                .parsed_opacity_down_trigger()
                .format_display()
        )
    };
    draw_text_line(
        mem_dc,
        if op_dn_cap { fonts.small } else { fonts.keycap },
        if op_dn_cap {
            COL_ACCENT
        } else if opacity_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        btn_dn,
        &op_dn_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        sr(lay.rect_titlebar_hint),
        "Срабатывает при наведении курсора на заголовок окна.",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

// ============================================================================
// Shared Hotkey Rows Helper + Module 1: Window Management Hotkeys
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn draw_hotkey_rows_shapes(
    canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    card_rect: RECT,
    rows: &[RECT],
    buttons: &[RECT],
    actions: &[CommandAction],
    border_w: f32,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);

    canvas.draw_rounded_box(
        sr(card_rect),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    for (pos, &action) in actions.iter().enumerate() {
        let row = sr(rows[pos]);
        let btn = sr(buttons[pos]);
        let idx = action.index();
        let enabled = core.draft_cfg.is_hotkey_action_enabled(action);

        if pos > 0 {
            canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row.top, COL_DIVIDER);
        }

        draw_bind_button_shape(
            canvas,
            btn,
            sf(4.0),
            border_w,
            enabled,
            core.capturing == Some(CaptureTarget::Hotkey(idx)),
            view.hovered == Some(ModuleHitTarget::BindHotkey(idx)),
            view.pressed == Some(ModuleHitTarget::BindHotkey(idx)),
        );
    }
}

unsafe fn draw_hotkey_rows_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
    rows: &[RECT],
    buttons: &[RECT],
    actions: &[CommandAction],
) {
    let dy = -view.scroll_y;
    let s = |px: i32| view.layout.scale(px);
    let sr = |r: RECT| shift_rect_y(r, dy);

    for (pos, &action) in actions.iter().enumerate() {
        let row = sr(rows[pos]);
        let btn = sr(buttons[pos]);
        let idx = action.index();
        let is_capturing = core.capturing == Some(CaptureTarget::Hotkey(idx));
        let enabled = core.draft_cfg.is_hotkey_action_enabled(action);

        draw_text_line(
            mem_dc,
            fonts.body,
            if is_capturing {
                COL_ACCENT
            } else if enabled {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            RECT {
                left: s(CARD_INNER_LEFT),
                top: row.top,
                right: btn.left - s(10),
                bottom: row.bottom,
            },
            action.display_name(),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let (text_col, label) = if is_capturing {
            (COL_ACCENT, "Нажмите клавиши...".to_string())
        } else {
            (
                if enabled {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_DIM
                },
                core.draft_cfg.hotkey_label_for_action(action),
            )
        };

        draw_text_line(
            mem_dc,
            if is_capturing {
                fonts.small
            } else {
                fonts.keycap
            },
            text_col,
            btn,
            &label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}

fn draw_window_hotkeys_shapes(
    canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    border_w: f32,
) {
    let lay = &view.layout;
    draw_hotkey_rows_shapes(
        canvas,
        view,
        core,
        lay.card_window_hotkeys,
        &lay.window_hotkey_rows,
        &lay.btn_window_hotkeys,
        &HOTKEYS_GROUP_WINDOWS,
        border_w,
    );
}

unsafe fn draw_window_hotkeys_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(480),
            bottom: sy(160),
        },
        "Горячие клавиши",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(480),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        if core.draft_cfg.enable_hotkeys {
            "Нажмите на комбинацию для смены"
        } else {
            "Отключаются вместе с модулем"
        },
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_hotkey_rows_text(
        mem_dc,
        view,
        fonts,
        core,
        &lay.window_hotkey_rows,
        &lay.btn_window_hotkeys,
        &HOTKEYS_GROUP_WINDOWS,
    );
}

// ============================================================================
// Module 2: Free Cursor
// ============================================================================

fn draw_free_cursor_shapes(
    canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    border_w: f32,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);
    let fc_mod = core.draft_cfg.enable_free_cursor_module;
    let hk_idx = CommandAction::ToggleFreeCursor.index();

    canvas.draw_rounded_box(
        sr(lay.card_cursor),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    canvas.draw_rounded_box(
        sr(lay.interval_well),
        sf(6.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &ms) in CURSOR_INTERVAL_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.free_cursor_interval_ms == ms;
        let hovered = view.hovered == Some(ModuleHitTarget::CursorInterval(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::CursorInterval(idx));
        let btn = sr(lay.btn_intervals[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if fc_mod { COL_SEGMENT_ACTIVE } else { COL_CARD },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(211), COL_DIVIDER);

    draw_bind_button_shape(
        canvas,
        sr(lay.btn_fc_hotkey),
        sf(4.0),
        border_w,
        core.draft_cfg
            .is_hotkey_action_enabled(CommandAction::ToggleFreeCursor),
        core.capturing == Some(CaptureTarget::Hotkey(hk_idx)),
        view.hovered == Some(ModuleHitTarget::BindHotkey(hk_idx)),
        view.pressed == Some(ModuleHitTarget::BindHotkey(hk_idx)),
    );
}

unsafe fn draw_free_cursor_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sr = |r: RECT| shift_rect_y(r, dy);
    let fc_mod = core.draft_cfg.enable_free_cursor_module;
    let hk_idx = CommandAction::ToggleFreeCursor.index();

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(480),
            bottom: sy(160),
        },
        "Параметры работы",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(480),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        if fc_mod {
            "Нажмите на клавишу для смены"
        } else {
            "Отключается вместе с модулем"
        },
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let row_int = sr(lay.row_fc_interval);
    let well = sr(lay.interval_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if fc_mod {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_int.top,
            right: well.left - s(8),
            bottom: row_int.bottom,
        },
        "Интервал проверки курсора",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for (idx, &ms) in CURSOR_INTERVAL_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.free_cursor_interval_ms == ms;
        let hovered = view.hovered == Some(ModuleHitTarget::CursorInterval(idx));
        let label = format!("{} мс", ms);
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !fc_mod {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_intervals[idx]),
            &label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let is_capturing = core.capturing == Some(CaptureTarget::Hotkey(hk_idx));
    let hotkey_enabled = core
        .draft_cfg
        .is_hotkey_action_enabled(CommandAction::ToggleFreeCursor);
    let row_hk = sr(lay.row_fc_hotkey);
    let btn_hk = sr(lay.btn_fc_hotkey);
    draw_text_line(
        mem_dc,
        fonts.body,
        if is_capturing {
            COL_ACCENT
        } else if hotkey_enabled {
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
        "Горячая клавиша",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let (hk_col, hk_label) = if is_capturing {
        (COL_ACCENT, "Нажмите клавиши...".to_string())
    } else {
        (
            if hotkey_enabled {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_DIM
            },
            core.draft_cfg
                .hotkey_label_for_action(CommandAction::ToggleFreeCursor),
        )
    };
    draw_text_line(
        mem_dc,
        if is_capturing {
            fonts.small
        } else {
            fonts.keycap
        },
        hk_col,
        btn_hk,
        &hk_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CONTENT_LEFT + 2),
            top: sy(264),
            right: s(CONTENT_RIGHT - 2),
            bottom: sy(282),
        },
        "Меньший интервал — быстрее реакция в играх. В выключенном состоянии — 0% CPU.",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

// ============================================================================
// Module 3: Alt+Tab Switcher
// ============================================================================

fn draw_alt_tab_shapes(
    canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    border_w: f32,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);
    let alttab_mod = core.draft_cfg.enable_alt_tab_module;

    canvas.draw_rounded_box(
        sr(lay.card_alt_tab),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    let dd = sr(lay.btn_alt_tab_dropdown);
    draw_bind_button_shape(
        canvas,
        dd,
        sf(4.0),
        border_w,
        alttab_mod,
        view.alt_tab_dropdown_open,
        view.hovered == Some(ModuleHitTarget::AltTabDropdownToggle),
        view.pressed == Some(ModuleHitTarget::AltTabDropdownToggle),
    );
    draw_chevron_down(
        canvas,
        (dd.right - s(14)) as f32,
        (dd.top + dd.bottom) as f32 * 0.5,
        sf(1.0),
        if view.alt_tab_dropdown_open {
            COL_ACCENT
        } else if alttab_mod {
            COL_TEXT_MUTED
        } else {
            COL_TEXT_DIM
        },
    );

    canvas.draw_rounded_box(
        sr(lay.card_alt_tab_info),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
}

unsafe fn draw_alt_tab_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sr = |r: RECT| shift_rect_y(r, dy);
    let alttab_mod = core.draft_cfg.enable_alt_tab_module;

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        "Позиция окна Alt+Tab",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let row_at = sr(lay.row_alt_tab);
    let dd = sr(lay.btn_alt_tab_dropdown);
    draw_text_line(
        mem_dc,
        fonts.body,
        if alttab_mod {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_at.top,
            right: dd.left - s(10),
            bottom: row_at.bottom,
        },
        "Режим отображения",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.alt_tab_dropdown_open {
            COL_ACCENT
        } else if alttab_mod {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        RECT {
            left: dd.left + s(10),
            top: dd.top,
            right: dd.right - s(24),
            bottom: dd.bottom,
        },
        core.selected_alt_tab_label(),
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let info_lines = [
        "Системный — стандартное поведение Windows без расхода памяти.",
        "На экране с курсором — переносит Alt+Tab на монитор под курсором.",
        "На всех экранах — дублирует переключение на каждый монитор.",
    ];
    for (idx, line) in info_lines.iter().enumerate() {
        let y = 234 + (idx as i32) * 24;
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(y),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(y + 20),
            },
            line,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}

fn draw_alt_tab_dropdown_shapes(
    overlay_canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    selected_idx: usize,
    border_w: f32,
) -> (RECT, Vec<RECT>) {
    let lay = &view.layout;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);

    let (popup_rect, item_rects) =
        lay.alt_tab_popup_geometry(core.alt_tab_options.len(), view.scroll_y);
    overlay_canvas.draw_rounded_box(
        popup_rect,
        sf(6.0),
        COL_MENU_BG,
        Some((COL_MENU_BORDER, border_w)),
    );
    for (idx, r) in item_rects.iter().enumerate() {
        let is_sel = idx == selected_idx;
        let is_hov = view.hovered == Some(ModuleHitTarget::AltTabOption(idx));
        let is_prs = view.pressed == Some(ModuleHitTarget::AltTabOption(idx));
        if is_prs {
            overlay_canvas.draw_rounded_box(*r, sf(4.0), COL_BTN_PRESS, None);
        } else if is_hov || is_sel {
            overlay_canvas.draw_rounded_box(*r, sf(4.0), COL_ROW_HOVER, None);
        }
        if is_sel {
            let bar = RECT {
                left: r.left + s(3),
                top: r.top + s(6),
                right: r.left + s(6),
                bottom: r.bottom - s(6),
            };
            overlay_canvas.draw_rounded_box(bar, sf(1.5), COL_ACCENT, None);
        }
    }
    (popup_rect, item_rects)
}

unsafe fn draw_alt_tab_dropdown_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
    item_rects: &[RECT],
    selected_idx: usize,
) {
    let s = |px: i32| view.layout.scale(px);
    for (idx, r) in item_rects.iter().enumerate() {
        if let Some(opt) = core.alt_tab_options.get(idx) {
            let is_sel = idx == selected_idx;
            draw_text_line(
                mem_dc,
                if is_sel { fonts.keycap } else { fonts.small },
                COL_TEXT_PRIMARY,
                RECT {
                    left: r.left + s(12),
                    top: r.top,
                    right: r.right - s(8),
                    bottom: r.bottom,
                },
                &opt.label,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }
}

// ============================================================================
// Module 4: Window Memory
// ============================================================================

fn draw_window_memory_shapes(
    canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    avail_running: &[String],
    border_w: f32,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sf = |px: f32| lay.scale_f32(px);
    let sr = |r: RECT| shift_rect_y(r, dy);

    // History card
    canvas.draw_rounded_box(
        sr(lay.card_winmem_history),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_clear_history),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::ClearWindowHistory),
        view.pressed == Some(ModuleHitTarget::ClearWindowHistory),
    );

    // Exclusions card
    canvas.draw_rounded_box(
        sr(lay.card_winmem_exclusions),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    let total = core.draft_cfg.window_memory_exclusions.len();
    let max_scroll = total.saturating_sub(MODULE_EXCLUSIONS_VISIBLE_ROWS);
    let scroll = view.exclusions_scroll.min(max_scroll);
    let visible = total
        .saturating_sub(scroll)
        .min(MODULE_EXCLUSIONS_VISIBLE_ROWS);
    for vis_idx in 0..visible {
        let abs_idx = scroll + vis_idx;
        let row = sr(lay.exclusion_row_rect(vis_idx));
        let rm_rect = sr(lay.exclusion_remove_rect(vis_idx));
        let rm_hov = view.hovered == Some(ModuleHitTarget::RemoveExclusion(abs_idx));
        canvas.draw_rounded_box(
            row,
            sf(4.0),
            COL_SEGMENT_WELL,
            Some((COL_CARD_BORDER, border_w)),
        );
        if rm_hov {
            canvas.draw_rounded_box(rm_rect, sf(4.0), COL_ROW_HOVER, None);
        }
        draw_close_x(
            canvas,
            (rm_rect.left + rm_rect.right) as f32 * 0.5,
            (rm_rect.top + rm_rect.bottom) as f32 * 0.5,
            sf(0.85),
            if rm_hov {
                COL_ERROR_TEXT
            } else {
                COL_TEXT_MUTED
            },
        );
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(413), COL_DIVIDER);

    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_refresh_exes),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::RefreshRunningExes),
        view.pressed == Some(ModuleHitTarget::RefreshRunningExes),
    );

    for chip_idx in 0..avail_running.len().min(RUNNING_EXE_CHIP_SLOTS) {
        let chip_rect = sr(lay.running_chip_rect(chip_idx));
        draw_bind_button_shape(
            canvas,
            chip_rect,
            sf(4.0),
            border_w,
            true,
            false,
            view.hovered == Some(ModuleHitTarget::AddRunningExclusion(chip_idx)),
            view.pressed == Some(ModuleHitTarget::AddRunningExclusion(chip_idx)),
        );
    }
}

unsafe fn draw_window_memory_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
    avail_running: &[String],
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sr = |r: RECT| shift_rect_y(r, dy);

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        sr(lay.rect_winmem_history_header),
        "История позиций",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let history_label = if core.runtime_synced {
        format!(
            "Сохранённых записей окон: {}",
            core.runtime_modules.saved_window_entries
        )
    } else {
        "История сохранённых позиций окон".into()
    };
    let card_hist = sr(lay.card_winmem_history);
    let btn_clr = sr(lay.btn_clear_history);
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: card_hist.top,
            right: btn_clr.left - s(10),
            bottom: card_hist.bottom,
        },
        &history_label,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.hovered == Some(ModuleHitTarget::ClearWindowHistory) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_clr,
        "Очистить",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Exclusions header
    let total = core.draft_cfg.window_memory_exclusions.len();
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(224),
            right: s(560),
            bottom: sy(242),
        },
        "Исключения запоминания окон",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let max_scroll = total.saturating_sub(MODULE_EXCLUSIONS_VISIBLE_ROWS);
    let scroll = view.exclusions_scroll.min(max_scroll);
    if total > MODULE_EXCLUSIONS_VISIBLE_ROWS {
        let visible = total
            .saturating_sub(scroll)
            .min(MODULE_EXCLUSIONS_VISIBLE_ROWS);
        let hint = format!(
            "{}–{} из {} (колесо)",
            scroll + 1,
            (scroll + visible).min(total),
            total
        );
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(560),
                top: sy(224),
                right: s(CONTENT_RIGHT),
                bottom: sy(242),
            },
            &hint,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    if total == 0 {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(260),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(286),
            },
            "Список исключений пуст.",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    } else {
        let visible = total
            .saturating_sub(scroll)
            .min(MODULE_EXCLUSIONS_VISIBLE_ROWS);
        for vis_idx in 0..visible {
            let abs_idx = scroll + vis_idx;
            let row = sr(lay.exclusion_row_rect(vis_idx));
            let rm = sr(lay.exclusion_remove_rect(vis_idx));
            if let Some(name) = core.draft_cfg.window_memory_exclusions.get(abs_idx) {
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
                    name,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
        }
    }

    let btn_ref = sr(lay.btn_refresh_exes);
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: btn_ref.top,
            right: btn_ref.left - s(8),
            bottom: btn_ref.bottom,
        },
        "Добавить из открытых окон",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.hovered == Some(ModuleHitTarget::RefreshRunningExes) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_ref,
        "Обновить",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    if avail_running.is_empty() {
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(454),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(480),
            },
            "Нет новых открытых приложений для добавления.",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    } else {
        for (chip_idx, exe) in avail_running
            .iter()
            .take(RUNNING_EXE_CHIP_SLOTS)
            .enumerate()
        {
            let chip_rect = sr(lay.running_chip_rect(chip_idx));
            let label = format!("+ {}", exe);
            draw_text_line(
                mem_dc,
                fonts.small,
                COL_TEXT_PRIMARY,
                RECT {
                    left: chip_rect.left + s(8),
                    top: chip_rect.top,
                    right: chip_rect.right - s(8),
                    bottom: chip_rect.bottom,
                },
                &label,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }
}

// ============================================================================
// Module 5: Screenshots (Parameters Only — History lives in standalone window)
// ============================================================================

fn draw_screenshots_shapes(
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
    let shots_on = core.draft_cfg.enable_screenshots_module;

    // Options card
    canvas.draw_rounded_box(
        sr(lay.card_shots_opts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_shots_clipboard),
        core.draft_cfg.screenshots_copy_to_clipboard && shots_on,
        view.hovered == Some(ModuleHitTarget::ToggleScreenshotsClipboard),
        border_w,
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(204), COL_DIVIDER);

    // Floating preview duration segmented well
    canvas.draw_rounded_box(
        sr(lay.shots_preview_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &sec) in SCREENSHOT_PREVIEW_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_preview_duration_sec == sec;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotPreview(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectScreenshotPreview(idx));
        let btn = sr(lay.btn_shots_previews[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if shots_on {
                    COL_SEGMENT_ACTIVE
                } else {
                    COL_CARD
                },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(242), COL_DIVIDER);

    // Format segmented well
    canvas.draw_rounded_box(
        sr(lay.shots_format_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &fmt) in SCREENSHOT_FORMAT_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_format == fmt;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotFormat(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectScreenshotFormat(idx));
        let btn = sr(lay.btn_shots_formats[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if shots_on {
                    COL_SEGMENT_ACTIVE
                } else {
                    COL_CARD
                },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    // Quality segmented well (hidden for lossless PNG)
    if core.draft_cfg.screenshots_format.supports_quality() {
        canvas.draw_rounded_box(
            sr(lay.shots_quality_well),
            sf(5.0),
            COL_SEGMENT_WELL,
            Some((COL_CARD_BORDER, border_w)),
        );
        for (idx, &q) in SCREENSHOT_QUALITY_PRESETS.iter().enumerate() {
            let selected = core.draft_cfg.screenshots_quality == q;
            let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotQuality(idx));
            let pressed = view.pressed == Some(ModuleHitTarget::SelectScreenshotQuality(idx));
            let btn = sr(lay.btn_shots_qualities[idx]);
            if selected {
                canvas.draw_rounded_box(
                    btn,
                    sf(4.0),
                    if shots_on {
                        COL_SEGMENT_ACTIVE
                    } else {
                        COL_CARD
                    },
                    None,
                );
            } else if pressed {
                canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
            } else if hovered {
                canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
            }
        }
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(280), COL_DIVIDER);

    // Folder organization segmented well
    canvas.draw_rounded_box(
        sr(lay.shots_folder_mode_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &mode) in SCREENSHOT_FOLDER_MODE_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_folder_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotFolderMode(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectScreenshotFolderMode(idx));
        let btn = sr(lay.btn_shots_folder_modes[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if shots_on {
                    COL_SEGMENT_ACTIVE
                } else {
                    COL_CARD
                },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(318), COL_DIVIDER);

    // Save directory path well + Browse button
    canvas.draw_rounded_box(
        sr(lay.rect_shots_dir),
        sf(4.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_shots_browse),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::BrowseScreenshotsDir),
        view.pressed == Some(ModuleHitTarget::BrowseScreenshotsDir),
    );

    // Interactive hotkey bindings card for all 4 screenshot actions (applies -view.scroll_y internally)
    draw_hotkey_rows_shapes(
        canvas,
        view,
        core,
        lay.card_shots_hotkeys,
        &lay.shots_hotkey_rows,
        &lay.btn_shots_hotkeys,
        &HOTKEYS_GROUP_SCREENSHOTS,
        border_w,
    );
}

unsafe fn draw_screenshots_text(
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
    let shots_on = core.draft_cfg.enable_screenshots_module;

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        "Формат и сохранение",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let row_clip = sr(lay.row_shots_clipboard);
    draw_text_line(
        mem_dc,
        fonts.body,
        if shots_on && core.draft_cfg.screenshots_copy_to_clipboard {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_clip.top,
            right: row_clip.right - s(56),
            bottom: row_clip.bottom,
        },
        "Копировать скриншот в буфер обмена",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let row_prev = sr(lay.row_shots_preview);
    let well_prev = sr(lay.shots_preview_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if shots_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_prev.top,
            right: well_prev.left - s(8),
            bottom: row_prev.bottom,
        },
        "Миниатюра после снимка",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for (idx, &sec) in SCREENSHOT_PREVIEW_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_preview_duration_sec == sec;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotPreview(idx));
        let label = if sec == 0 {
            "Выкл".to_string()
        } else {
            format!("{} с", sec)
        };
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !shots_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_shots_previews[idx]),
            &label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let row_fmt = sr(lay.row_shots_format);
    let well_fmt = sr(lay.shots_format_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if shots_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_fmt.top,
            right: well_fmt.left - s(8),
            bottom: row_fmt.bottom,
        },
        "Формат",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for (idx, &fmt) in SCREENSHOT_FORMAT_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_format == fmt;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotFormat(idx));
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !shots_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_shots_formats[idx]),
            fmt.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    if core.draft_cfg.screenshots_format.supports_quality() {
        for (idx, &q) in SCREENSHOT_QUALITY_PRESETS.iter().enumerate() {
            let selected = core.draft_cfg.screenshots_quality == q;
            let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotQuality(idx));
            let label = format!("{}%", q);
            draw_text_line(
                mem_dc,
                if selected { fonts.keycap } else { fonts.small },
                if !shots_on {
                    COL_TEXT_DIM
                } else if selected || hovered {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_MUTED
                },
                sr(lay.btn_shots_qualities[idx]),
                &label,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    } else {
        let well_q = sr(lay.shots_quality_well);
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_DIM,
            RECT {
                left: well_q.left + s(6),
                top: well_q.top,
                right: well_q.right,
                bottom: well_q.bottom,
            },
            "Сжатие без потерь",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let row_fmode = sr(lay.row_shots_folder_mode);
    let well_fmode = sr(lay.shots_folder_mode_well);
    draw_text_line(
        mem_dc,
        fonts.body,
        if shots_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_fmode.top,
            right: well_fmode.left - s(8),
            bottom: row_fmode.bottom,
        },
        "Сортировка папок",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for (idx, &mode) in SCREENSHOT_FOLDER_MODE_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.screenshots_folder_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectScreenshotFolderMode(idx));
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !shots_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_shots_folder_modes[idx]),
            mode.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let row_dir = sr(lay.row_shots_dir);
    let rect_dir = sr(lay.rect_shots_dir);
    draw_text_line(
        mem_dc,
        fonts.body,
        if shots_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_dir.top,
            right: rect_dir.left - s(8),
            bottom: row_dir.bottom,
        },
        "Папка",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let dir_display = core
        .draft_cfg
        .effective_screenshots_dir()
        .to_string_lossy()
        .into_owned();
    draw_text_line(
        mem_dc,
        fonts.small,
        if shots_on {
            COL_TEXT_SECONDARY
        } else {
            COL_TEXT_DIM
        },
        RECT {
            left: rect_dir.left + s(8),
            top: rect_dir.top,
            right: rect_dir.right - s(8),
            bottom: rect_dir.bottom,
        },
        &dir_display,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.hovered == Some(ModuleHitTarget::BrowseScreenshotsDir) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        sr(lay.btn_shots_browse),
        "Обзор…",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(368),
            right: s(480),
            bottom: sy(386),
        },
        "Горячие клавиши",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(480),
            top: sy(368),
            right: s(CONTENT_RIGHT),
            bottom: sy(386),
        },
        if shots_on {
            "Нажмите на комбинацию для смены"
        } else {
            "Отключаются вместе с модулем"
        },
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_hotkey_rows_text(
        mem_dc,
        view,
        fonts,
        core,
        &lay.shots_hotkey_rows,
        &lay.btn_shots_hotkeys,
        &HOTKEYS_GROUP_SCREENSHOTS,
    );
}

// ============================================================================
// Module 6: Secondary / Multi-Monitor Taskbar Auto-Transparency
// ============================================================================

fn draw_taskbar_monitor_dropdown_shapes(
    overlay_canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    selected_idx: usize,
    border_w: f32,
) -> (RECT, Vec<RECT>) {
    let lay = &view.layout;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);

    let (popup_rect, item_rects) =
        lay.taskbar_monitor_popup_geometry(core.taskbar_monitor_options.len(), view.scroll_y);
    overlay_canvas.draw_rounded_box(
        popup_rect,
        sf(6.0),
        COL_MENU_BG,
        Some((COL_MENU_BORDER, border_w)),
    );
    for (idx, r) in item_rects.iter().enumerate() {
        let is_sel = idx == selected_idx;
        let is_hov = view.hovered == Some(ModuleHitTarget::TaskbarMonitorOption(idx));
        let is_prs = view.pressed == Some(ModuleHitTarget::TaskbarMonitorOption(idx));
        if is_prs {
            overlay_canvas.draw_rounded_box(*r, sf(4.0), COL_BTN_PRESS, None);
        } else if is_hov || is_sel {
            overlay_canvas.draw_rounded_box(*r, sf(4.0), COL_ROW_HOVER, None);
        }
        if is_sel {
            let bar = RECT {
                left: r.left + s(3),
                top: r.top + s(6),
                right: r.left + s(6),
                bottom: r.bottom - s(6),
            };
            overlay_canvas.draw_rounded_box(bar, sf(1.5), COL_ACCENT, None);
        }
    }
    (popup_rect, item_rects)
}

unsafe fn draw_taskbar_monitor_dropdown_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
    item_rects: &[RECT],
    selected_idx: usize,
) {
    let s = |px: i32| view.layout.scale(px);
    for (idx, r) in item_rects.iter().enumerate() {
        if let Some(opt) = core.taskbar_monitor_options.get(idx) {
            let is_sel = idx == selected_idx;
            draw_text_line(
                mem_dc,
                if is_sel { fonts.keycap } else { fonts.small },
                COL_TEXT_PRIMARY,
                RECT {
                    left: r.left + s(12),
                    top: r.top,
                    right: r.right - s(8),
                    bottom: r.bottom,
                },
                &opt.label,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }
}

fn draw_secondary_taskbar_shapes(
    canvas: &mut Canvas,
    view: &InlineModuleView,
    core: &SharedSettingsCore,
    border_w: f32,
) {
    let lay = &view.layout;
    let dy = -view.scroll_y;
    let sr = |r: RECT| shift_rect_y(r, dy);
    let s = |px: i32| lay.scale(px);
    let sy = |px: i32| lay.scale(px) + dy;
    let sf = |px: f32| lay.scale_f32(px);
    let mod_on = core.draft_cfg.enable_secondary_taskbar_fade;

    canvas.draw_rounded_box(
        sr(lay.card_taskbar),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    // 1. Monitor selector dropdown
    let btn_mon = sr(lay.btn_taskbar_monitor_dropdown);
    draw_bind_button_shape(
        canvas,
        btn_mon,
        sf(4.0),
        border_w,
        mod_on,
        view.taskbar_monitor_dropdown_open,
        view.hovered == Some(ModuleHitTarget::TaskbarMonitorDropdownToggle),
        view.pressed == Some(ModuleHitTarget::TaskbarMonitorDropdownToggle),
    );
    draw_chevron_down(
        canvas,
        (btn_mon.right - s(14)) as f32,
        (btn_mon.top + btn_mon.bottom) as f32 * 0.5,
        sf(1.0),
        if view.taskbar_monitor_dropdown_open {
            COL_ACCENT
        } else if mod_on {
            COL_TEXT_MUTED
        } else {
            COL_TEXT_DIM
        },
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(211), COL_DIVIDER);

    // 2. Idle opacity stepper (- [val] +) + 5 quick presets
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_taskbar_alpha_minus),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::SecondaryTaskbarAlphaMinus),
        view.pressed == Some(ModuleHitTarget::SecondaryTaskbarAlphaMinus),
    );
    canvas.draw_rounded_box(
        sr(lay.rect_taskbar_alpha_val),
        sf(4.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_taskbar_alpha_plus),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::SecondaryTaskbarAlphaPlus),
        view.pressed == Some(ModuleHitTarget::SecondaryTaskbarAlphaPlus),
    );

    canvas.draw_rounded_box(
        sr(lay.taskbar_alpha_well),
        sf(6.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &(alpha, _, _)) in SECONDARY_TASKBAR_ALPHA_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.secondary_taskbar_idle_alpha == alpha;
        let hovered = view.hovered == Some(ModuleHitTarget::SecondaryTaskbarAlphaPreset(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SecondaryTaskbarAlphaPreset(idx));
        let btn = sr(lay.btn_taskbar_alphas[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if mod_on { COL_SEGMENT_ACTIVE } else { COL_CARD },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(286), COL_DIVIDER);

    // 3. Leave delay stepper (- [val] +) + 4 quick presets
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_taskbar_delay_minus),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::SecondaryTaskbarDelayMinus),
        view.pressed == Some(ModuleHitTarget::SecondaryTaskbarDelayMinus),
    );
    canvas.draw_rounded_box(
        sr(lay.rect_taskbar_delay_val),
        sf(4.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_taskbar_delay_plus),
        sf(4.0),
        border_w,
        view.hovered == Some(ModuleHitTarget::SecondaryTaskbarDelayPlus),
        view.pressed == Some(ModuleHitTarget::SecondaryTaskbarDelayPlus),
    );

    canvas.draw_rounded_box(
        sr(lay.taskbar_delay_well),
        sf(6.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &(delay_ms, _)) in SECONDARY_TASKBAR_DELAY_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.secondary_taskbar_leave_delay_ms == delay_ms;
        let hovered = view.hovered == Some(ModuleHitTarget::SecondaryTaskbarDelayPreset(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SecondaryTaskbarDelayPreset(idx));
        let btn = sr(lay.btn_taskbar_delays[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if mod_on { COL_SEGMENT_ACTIVE } else { COL_CARD },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    canvas.draw_rounded_box(
        sr(lay.card_taskbar_info),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
}

unsafe fn draw_secondary_taskbar_text(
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
    let mod_on = core.draft_cfg.enable_secondary_taskbar_fade;

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        "Параметры панелей задач",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // 1. Monitor selector row
    let row_mon = sr(lay.row_taskbar_monitor);
    let btn_mon = sr(lay.btn_taskbar_monitor_dropdown);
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
            top: row_mon.top,
            right: btn_mon.left - s(10),
            bottom: row_mon.bottom,
        },
        "Целевые мониторы",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        if view.taskbar_monitor_dropdown_open {
            COL_ACCENT
        } else if mod_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        RECT {
            left: btn_mon.left + s(10),
            top: btn_mon.top,
            right: btn_mon.right - s(24),
            bottom: btn_mon.bottom,
        },
        core.selected_taskbar_monitor_label(),
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // 2. Idle opacity stepper + presets
    let row_alpha = sr(lay.row_taskbar_alpha);
    let btn_alpha_minus = sr(lay.btn_taskbar_alpha_minus);
    let rect_alpha_val = sr(lay.rect_taskbar_alpha_val);
    let btn_alpha_plus = sr(lay.btn_taskbar_alpha_plus);
    let well_alpha = sr(lay.taskbar_alpha_well);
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
            top: row_alpha.top,
            right: btn_alpha_minus.left - s(8),
            bottom: row_alpha.bottom,
        },
        "Непрозрачность без наведения",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body_semi,
        if !mod_on {
            COL_TEXT_DIM
        } else if view.hovered == Some(ModuleHitTarget::SecondaryTaskbarAlphaMinus) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_alpha_minus,
        "−",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let alpha = core.draft_cfg.secondary_taskbar_idle_alpha;
    let pct = taskbar_alpha_to_percent(alpha);
    let alpha_val_label = format!("{}% (α {})", pct, alpha);
    draw_text_line(
        mem_dc,
        fonts.keycap,
        if mod_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        rect_alpha_val,
        &alpha_val_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body_semi,
        if !mod_on {
            COL_TEXT_DIM
        } else if view.hovered == Some(ModuleHitTarget::SecondaryTaskbarAlphaPlus) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_alpha_plus,
        "+",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: well_alpha.top,
            right: well_alpha.left - s(8),
            bottom: well_alpha.bottom,
        },
        "Быстрые пресеты",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &(preset_alpha, short_label, _)) in SECONDARY_TASKBAR_ALPHA_PRESETS.iter().enumerate()
    {
        let selected = alpha == preset_alpha;
        let hovered = view.hovered == Some(ModuleHitTarget::SecondaryTaskbarAlphaPreset(idx));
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
            sr(lay.btn_taskbar_alphas[idx]),
            short_label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // 3. Leave delay stepper + presets
    let row_delay = sr(lay.row_taskbar_delay);
    let btn_delay_minus = sr(lay.btn_taskbar_delay_minus);
    let rect_delay_val = sr(lay.rect_taskbar_delay_val);
    let btn_delay_plus = sr(lay.btn_taskbar_delay_plus);
    let well_delay = sr(lay.taskbar_delay_well);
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
            top: row_delay.top,
            right: btn_delay_minus.left - s(8),
            bottom: row_delay.bottom,
        },
        "Задержка скрытия",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body_semi,
        if !mod_on {
            COL_TEXT_DIM
        } else if view.hovered == Some(ModuleHitTarget::SecondaryTaskbarDelayMinus) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_delay_minus,
        "−",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let delay_ms = core.draft_cfg.secondary_taskbar_leave_delay_ms;
    let delay_val_label = format_taskbar_delay_ms(delay_ms);
    draw_text_line(
        mem_dc,
        fonts.keycap,
        if mod_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_DIM
        },
        rect_delay_val,
        &delay_val_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body_semi,
        if !mod_on {
            COL_TEXT_DIM
        } else if view.hovered == Some(ModuleHitTarget::SecondaryTaskbarDelayPlus) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        btn_delay_plus,
        "+",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: well_delay.top,
            right: well_delay.left - s(8),
            bottom: well_delay.bottom,
        },
        "Быстрые пресеты",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &(preset_ms, short_label)) in SECONDARY_TASKBAR_DELAY_PRESETS.iter().enumerate() {
        let selected = delay_ms == preset_ms;
        let hovered = view.hovered == Some(ModuleHitTarget::SecondaryTaskbarDelayPreset(idx));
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
            sr(lay.btn_taskbar_delays[idx]),
            short_label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let info_lines = [
        "Прозрачность применяется только к выбранным мониторам; клики сохраняются.",
        "При открытии меню «Пуск», трея или контекстного меню панель не скрывается.",
        "Поверх полноэкранных игр и видео на мониторе панель остаётся скрытой.",
    ];
    for (idx, line) in info_lines.iter().enumerate() {
        let y = 382 + (idx as i32) * 23;
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top: sy(y),
                right: s(CARD_INNER_RIGHT),
                bottom: sy(y + 20),
            },
            line,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}

// ============================================================================
// Module 7: Standalone Image Viewer (Windows Standard Photo Viewer Replacement)
// ============================================================================

fn draw_image_viewer_shapes(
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
    let mod_on = core.draft_cfg.enable_image_viewer_module;
    let assoc_status = core.image_viewer_assoc();

    // Card 1: Viewer options
    canvas.draw_rounded_box(
        sr(lay.card_viewer_opts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_viewer_single_instance),
        core.draft_cfg.image_viewer_single_instance && mod_on,
        view.hovered == Some(ModuleHitTarget::ToggleViewerSingleInstance),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(205), COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_viewer_checkerboard),
        core.draft_cfg.image_viewer_checkerboard && mod_on,
        view.hovered == Some(ModuleHitTarget::ToggleViewerCheckerboard),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(243), COL_DIVIDER);

    // Wheel action segmented well
    canvas.draw_rounded_box(
        sr(lay.viewer_wheel_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &mode) in IMAGE_VIEWER_WHEEL_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.image_viewer_wheel_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectViewerWheelMode(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectViewerWheelMode(idx));
        let btn = sr(lay.btn_viewer_wheels[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if mod_on {
                    COL_SEGMENT_ACTIVE
                } else {
                    COL_CARD
                },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    // Card 2: Windows File Associations & Default Apps
    canvas.draw_rounded_box(
        sr(lay.card_viewer_windows),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    let dot_col = match assoc_status {
        AssociationStatus::Registered => COL_SUCCESS_TEXT,
        AssociationStatus::OutdatedPath => COL_ACCENT,
        AssociationStatus::NotRegistered => COL_TEXT_DIM,
    };
    canvas.draw_circle(
        s(CARD_INNER_LEFT + 4) as f32,
        sy(339) as f32,
        sf(3.2).max(2.5),
        dot_col,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(374), COL_DIVIDER);

    let assoc_primary = assoc_status != AssociationStatus::Registered;
    draw_action_button_shape(
        canvas,
        sr(lay.btn_viewer_assoc_toggle),
        sf(4.0),
        border_w,
        assoc_primary,
        view.hovered == Some(ModuleHitTarget::ToggleWindowsImageAssoc),
        view.pressed == Some(ModuleHitTarget::ToggleWindowsImageAssoc),
    );
    draw_action_button_shape(
        canvas,
        sr(lay.btn_viewer_default_apps),
        sf(4.0),
        border_w,
        false,
        view.hovered == Some(ModuleHitTarget::OpenWindowsDefaultApps),
        view.pressed == Some(ModuleHitTarget::OpenWindowsDefaultApps),
    );
}

unsafe fn draw_image_viewer_text(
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
    let mod_on = core.draft_cfg.enable_image_viewer_module;
    let assoc_status = core.image_viewer_assoc();

    // Section 1: Viewer parameters
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        "Параметры просмотра",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let row_single = sr(lay.row_viewer_single_instance);
    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on && core.draft_cfg.image_viewer_single_instance {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_single.top,
            right: row_single.right - s(56),
            bottom: row_single.bottom,
        },
        "Открывать новые файлы в одном окне",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let row_check = sr(lay.row_viewer_checkerboard);
    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on && core.draft_cfg.image_viewer_checkerboard {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_check.top,
            right: row_check.right - s(56),
            bottom: row_check.bottom,
        },
        "Шахматный фон для прозрачности",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let row_wheel = sr(lay.row_viewer_wheel);
    let well_wheel = sr(lay.viewer_wheel_well);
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
            top: row_wheel.top,
            right: well_wheel.left - s(8),
            bottom: row_wheel.bottom,
        },
        "Колесо мыши",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for (idx, &mode) in IMAGE_VIEWER_WHEEL_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.image_viewer_wheel_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectViewerWheelMode(idx));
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
            sr(lay.btn_viewer_wheels[idx]),
            mode.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Section 2: Windows Integration
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(298),
            right: s(CONTENT_RIGHT),
            bottom: sy(316),
        },
        "Интеграция с Windows",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT + 14),
            top: sy(329),
            right: s(560),
            bottom: sy(349),
        },
        "Ассоциации файлов Windows",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let (assoc_status_label, assoc_status_col) = match assoc_status {
        AssociationStatus::Registered => ("Зарегистрирован", COL_SUCCESS_TEXT),
        AssociationStatus::OutdatedPath => ("Путь устарел", COL_ACCENT),
        AssociationStatus::NotRegistered => ("Не зарегистрирован", COL_TEXT_MUTED),
    };
    draw_text_line(
        mem_dc,
        fonts.small,
        assoc_status_col,
        RECT {
            left: s(564),
            top: sy(329),
            right: s(CARD_INNER_RIGHT),
            bottom: sy(349),
        },
        assoc_status_label,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: sy(350),
            right: s(CARD_INNER_RIGHT),
            bottom: sy(369),
        },
        "PNG, JPG, WebP, BMP, GIF, TIFF, ICO · Регистрация в профиле пользователя (без UAC)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let assoc_btn_label = match assoc_status {
        AssociationStatus::NotRegistered => "Зарегистрировать в Windows",
        AssociationStatus::OutdatedPath => "Обновить регистрацию",
        AssociationStatus::Registered => "Удалить регистрацию",
    };
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        sr(lay.btn_viewer_assoc_toggle),
        assoc_btn_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        sr(lay.btn_viewer_default_apps),
        "Приложения по умолчанию…",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

fn draw_launcher_shapes(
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
                draw_launcher_list_row_shape(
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
                draw_launcher_list_row_shape(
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
                draw_launcher_list_row_shape(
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
}

fn draw_launcher_list_row_shape(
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

unsafe fn draw_launcher_text(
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
}

// ============================================================================
// Module 9: Image Editor
// ============================================================================

fn draw_image_editor_shapes(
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
    let mod_on = core.draft_cfg.enable_image_editor_module;

    canvas.draw_rounded_box(
        sr(lay.card_editor_opts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );

    // Row 1: Hotkey
    let hk_idx = CommandAction::OpenImageEditor.index();
    let hk_capturing = core.capturing == Some(CaptureTarget::Hotkey(hk_idx));
    let hk_target = ModuleHitTarget::BindHotkey(hk_idx);
    draw_bind_button_shape(
        canvas,
        sr(lay.btn_editor_hotkey),
        sf(4.0),
        border_w,
        mod_on,
        hk_capturing,
        view.hovered == Some(hk_target),
        view.pressed == Some(hk_target),
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(205), COL_DIVIDER);

    // Row 2: Cut-hole fill segmented well
    canvas.draw_rounded_box(
        sr(lay.editor_cut_fill_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, transparent) in [true, false].iter().enumerate() {
        let selected = core.draft_cfg.image_editor_cut_transparent == *transparent;
        let target = ModuleHitTarget::SelectEditorCutTransparent(*transparent);
        let hovered = view.hovered == Some(target);
        let pressed = view.pressed == Some(target);
        let btn = sr(lay.btn_editor_cut_fills[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if mod_on { COL_SEGMENT_ACTIVE } else { COL_CARD },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(243), COL_DIVIDER);

    // Row 3: Checkerboard toggle
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_editor_checkerboard),
        core.draft_cfg.image_editor_checkerboard && mod_on,
        view.hovered == Some(ModuleHitTarget::ToggleEditorCheckerboard),
        border_w,
    );

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(281), COL_DIVIDER);

    // Row 4: Launch mode segmented well
    canvas.draw_rounded_box(
        sr(lay.editor_launch_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &mode) in IMAGE_EDITOR_LAUNCH_MODE_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.image_editor_launch_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectEditorLaunchMode(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectEditorLaunchMode(idx));
        let btn = sr(lay.btn_editor_launch_modes[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if mod_on { COL_SEGMENT_ACTIVE } else { COL_CARD },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(319), COL_DIVIDER);

    // Row 5: Default save format segmented well
    canvas.draw_rounded_box(
        sr(lay.editor_format_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &fmt) in SCREENSHOT_FORMAT_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.image_editor_default_format == fmt;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectEditorDefaultFormat(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectEditorDefaultFormat(idx));
        let btn = sr(lay.btn_editor_formats[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if mod_on { COL_SEGMENT_ACTIVE } else { COL_CARD },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    // Card 2: Launch shortcuts (Start Menu & Desktop)
    canvas.draw_rounded_box(
        sr(lay.card_editor_shortcuts),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    let sc = core.shortcuts_matrix();
    let start_st = sc.editor_start_menu;
    let desktop_st = sc.editor_desktop;
    let dot_col = if start_st == ShortcutStatus::OutdatedPath
        || desktop_st == ShortcutStatus::OutdatedPath
    {
        COL_ACCENT
    } else if start_st == ShortcutStatus::Installed || desktop_st == ShortcutStatus::Installed {
        COL_SUCCESS_TEXT
    } else {
        COL_TEXT_DIM
    };
    canvas.draw_circle(
        s(CARD_INNER_LEFT + 4) as f32,
        sy(417) as f32,
        sf(3.2).max(2.5),
        dot_col,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(452), COL_DIVIDER);

    draw_action_button_shape(
        canvas,
        sr(lay.btn_editor_shortcut_start),
        sf(4.0),
        border_w,
        start_st != ShortcutStatus::Installed,
        view.hovered == Some(ModuleHitTarget::ToggleEditorShortcut(ShortcutLocation::StartMenu)),
        view.pressed == Some(ModuleHitTarget::ToggleEditorShortcut(ShortcutLocation::StartMenu)),
    );
    draw_action_button_shape(
        canvas,
        sr(lay.btn_editor_shortcut_desktop),
        sf(4.0),
        border_w,
        desktop_st == ShortcutStatus::OutdatedPath,
        view.hovered == Some(ModuleHitTarget::ToggleEditorShortcut(ShortcutLocation::Desktop)),
        view.pressed == Some(ModuleHitTarget::ToggleEditorShortcut(ShortcutLocation::Desktop)),
    );

    // Card 3: Shortcuts info card
    canvas.draw_rounded_box(
        sr(lay.card_editor_info),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
}

unsafe fn draw_image_editor_text(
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
    let mod_on = core.draft_cfg.enable_image_editor_module;

    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(480),
            bottom: sy(160),
        },
        "Параметры редактора",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(480),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        if mod_on {
            "Нажмите на комбинацию для смены"
        } else {
            "Отключается вместе с модулем"
        },
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Row 1: Hotkey
    let row_hk = sr(lay.row_editor_hotkey);
    let btn_hk = sr(lay.btn_editor_hotkey);
    let hk_idx = CommandAction::OpenImageEditor.index();
    let hk_capturing = core.capturing == Some(CaptureTarget::Hotkey(hk_idx));
    draw_text_line(
        mem_dc,
        fonts.body,
        if hk_capturing {
            COL_ACCENT
        } else if mod_on {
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
        "Открыть редактор",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let hk_label = if hk_capturing {
        "Нажмите клавиши…".to_string()
    } else {
        core.draft_cfg
            .hotkey_label_for_action(CommandAction::OpenImageEditor)
    };
    draw_text_line(
        mem_dc,
        if hk_capturing { fonts.small } else { fonts.keycap },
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

    // Row 2: Cut-hole fill
    let row_cut = sr(lay.row_editor_cut_fill);
    let well_cut = sr(lay.editor_cut_fill_well);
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
            top: row_cut.top,
            right: well_cut.left - s(8),
            bottom: row_cut.bottom,
        },
        "Фон при вырезании",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, (transparent, label)) in [(true, "Прозрачный"), (false, "Цвет")].iter().enumerate() {
        let selected = core.draft_cfg.image_editor_cut_transparent == *transparent;
        let hovered =
            view.hovered == Some(ModuleHitTarget::SelectEditorCutTransparent(*transparent));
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
            sr(lay.btn_editor_cut_fills[idx]),
            label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Row 3: Checkerboard
    let row_check = sr(lay.row_editor_checkerboard);
    draw_text_line(
        mem_dc,
        fonts.body,
        if mod_on && core.draft_cfg.image_editor_checkerboard {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: row_check.top,
            right: row_check.right - s(56),
            bottom: row_check.bottom,
        },
        "Шахматный фон для прозрачности",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Row 4: Launch mode
    let row_launch = sr(lay.row_editor_launch_mode);
    let well_launch = sr(lay.editor_launch_well);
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
            top: row_launch.top,
            right: well_launch.left - s(8),
            bottom: row_launch.bottom,
        },
        "При пустом запуске",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &mode) in IMAGE_EDITOR_LAUNCH_MODE_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.image_editor_launch_mode == mode;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectEditorLaunchMode(idx));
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
            sr(lay.btn_editor_launch_modes[idx]),
            mode.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Row 5: Default save format
    let row_fmt = sr(lay.row_editor_format);
    let well_fmt = sr(lay.editor_format_well);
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
            top: row_fmt.top,
            right: well_fmt.left - s(8),
            bottom: row_fmt.bottom,
        },
        "Формат сохранения",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &fmt) in SCREENSHOT_FORMAT_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.image_editor_default_format == fmt;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectEditorDefaultFormat(idx));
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
            sr(lay.btn_editor_formats[idx]),
            fmt.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Section 2: Launch Shortcuts
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(376),
            right: s(CONTENT_RIGHT),
            bottom: sy(394),
        },
        "Ярлыки запуска",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(CARD_INNER_LEFT + 14),
            top: sy(407),
            right: s(560),
            bottom: sy(427),
        },
        "Редактор изображений Easilith",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let sc = core.shortcuts_matrix();
    let start_st = sc.editor_start_menu;
    let desktop_st = sc.editor_desktop;
    let status_word = |st: ShortcutStatus| match st {
        ShortcutStatus::Installed => "создан",
        ShortcutStatus::OutdatedPath => "обновить",
        ShortcutStatus::NotInstalled => "нет",
    };
    let status_summary = format!(
        "Пуск: {} · Стол: {}",
        status_word(start_st),
        status_word(desktop_st)
    );
    let status_summary_col = if start_st == ShortcutStatus::OutdatedPath
        || desktop_st == ShortcutStatus::OutdatedPath
    {
        COL_ACCENT
    } else if start_st == ShortcutStatus::Installed || desktop_st == ShortcutStatus::Installed {
        COL_SUCCESS_TEXT
    } else {
        COL_TEXT_MUTED
    };
    draw_text_line(
        mem_dc,
        fonts.small,
        status_summary_col,
        RECT {
            left: s(564),
            top: sy(407),
            right: s(CARD_INNER_RIGHT),
            bottom: sy(427),
        },
        &status_summary,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(CARD_INNER_LEFT),
            top: sy(428),
            right: s(CARD_INNER_RIGHT),
            bottom: sy(447),
        },
        "Быстрый запуск редактора из меню «Пуск» или с Рабочего стола (авто-вставка из буфера)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let start_btn_label = match start_st {
        ShortcutStatus::NotInstalled => "Создать в меню «Пуск»",
        ShortcutStatus::OutdatedPath => "Обновить в меню «Пуск»",
        ShortcutStatus::Installed => "Удалить из меню «Пуск»",
    };
    let desktop_btn_label = match desktop_st {
        ShortcutStatus::NotInstalled => "Создать на Рабочем столе",
        ShortcutStatus::OutdatedPath => "Обновить на Рабочем столе",
        ShortcutStatus::Installed => "Удалить с Рабочего стола",
    };
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        sr(lay.btn_editor_shortcut_start),
        start_btn_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.body,
        COL_TEXT_PRIMARY,
        sr(lay.btn_editor_shortcut_desktop),
        desktop_btn_label,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Info card lines
    let card_info = sr(lay.card_editor_info);
    let info_lines = [
        "Вырезание (M): выделите область, перетащите или масштабируйте рамкой.",
        "Enter — закрепить слой · Delete — вырезать · Ctrl+V / перетаскивание — вставить.",
        "Колесо мыши — зум к курсору (10%–800%) · Пробел или СКМ — панорамирование.",
    ];
    for (idx, line) in info_lines.iter().enumerate() {
        let top = card_info.top + s(8 + (idx as i32) * 23);
        draw_text_line(
            mem_dc,
            fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: s(CARD_INNER_LEFT),
                top,
                right: s(CARD_INNER_RIGHT),
                bottom: top + s(20),
            },
            line,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}

// ============================================================================
// Module 11: WindowSnap (AutoSnap, AltSnap Mouse Controls & Window Actions)
// ============================================================================

fn draw_window_snap_shapes(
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
    let mod_on = core.draft_cfg.enable_window_snap_module;
    let snap_on = mod_on && core.draft_cfg.window_snap_enabled;

    // Card 1: AutoSnap settings
    canvas.draw_rounded_box(
        sr(lay.card_snap_autosnap),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_snap_enabled),
        core.draft_cfg.window_snap_enabled && mod_on,
        view.hovered == Some(ModuleHitTarget::ToggleSnapEnabled),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(203), COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_snap_to_screen),
        core.draft_cfg.window_snap_to_screen && snap_on,
        view.hovered == Some(ModuleHitTarget::ToggleSnapToScreen),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(240), COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_snap_to_windows),
        core.draft_cfg.window_snap_to_windows && snap_on,
        view.hovered == Some(ModuleHitTarget::ToggleSnapToWindows),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(277), COL_DIVIDER);
    draw_toggle_row_shapes(
        canvas,
        dpi,
        sr(lay.row_snap_shift_bypass),
        core.draft_cfg.window_snap_shift_bypass && snap_on,
        view.hovered == Some(ModuleHitTarget::ToggleSnapShiftBypass),
        border_w,
    );
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(314), COL_DIVIDER);

    // Snap distance segmented well
    canvas.draw_rounded_box(
        sr(lay.snap_distance_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &px) in SNAP_DISTANCE_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.window_snap_distance_px == px;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectSnapDistance(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectSnapDistance(idx));
        let btn = sr(lay.btn_snap_distances[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if snap_on {
                    COL_SEGMENT_ACTIVE
                } else {
                    COL_CARD
                },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }

    // Card 2: AltSnap-style modifier + mouse actions
    canvas.draw_rounded_box(
        sr(lay.card_snap_mouse),
        sf(8.0),
        COL_CARD,
        Some((COL_CARD_BORDER, border_w)),
    );
    canvas.draw_rounded_box(
        sr(lay.snap_modifier_well),
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((COL_CARD_BORDER, border_w)),
    );
    for (idx, &modifier) in SNAP_MODIFIER_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.window_snap_modifier == modifier;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectSnapModifier(idx));
        let pressed = view.pressed == Some(ModuleHitTarget::SelectSnapModifier(idx));
        let btn = sr(lay.btn_snap_modifiers[idx]);
        if selected {
            canvas.draw_rounded_box(
                btn,
                sf(4.0),
                if mod_on {
                    COL_SEGMENT_ACTIVE
                } else {
                    COL_CARD
                },
                None,
            );
        } else if pressed {
            canvas.draw_rounded_box(btn, sf(4.0), COL_BTN_PRESS, None);
        } else if hovered {
            canvas.draw_rounded_box(btn, sf(4.0), COL_CARD, None);
        }
    }
    canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), sy(429), COL_DIVIDER);

    for idx in 0..5 {
        let row = sr(lay.snap_mouse_rows[idx]);
        let btn = sr(lay.btn_snap_mouse[idx]);
        if idx > 0 {
            canvas.draw_hline(s(CARD_INNER_LEFT), s(CARD_INNER_RIGHT), row.top, COL_DIVIDER);
        }
        draw_bind_button_shape(
            canvas,
            btn,
            sf(4.0),
            border_w,
            mod_on,
            false,
            view.hovered == Some(ModuleHitTarget::CycleSnapMouseAction(idx)),
            view.pressed == Some(ModuleHitTarget::CycleSnapMouseAction(idx)),
        );
    }

    // Card 3: Action hotkeys
    draw_hotkey_rows_shapes(
        canvas,
        view,
        core,
        lay.card_snap_hotkeys,
        &lay.snap_hotkey_rows,
        &lay.btn_snap_hotkeys,
        &HOTKEYS_GROUP_WINDOW_SNAP,
        border_w,
    );
}

unsafe fn draw_window_snap_text(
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
    let mod_on = core.draft_cfg.enable_window_snap_module;
    let snap_on = mod_on && core.draft_cfg.window_snap_enabled;

    // Section 1: AutoSnap
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(142),
            right: s(CONTENT_RIGHT),
            bottom: sy(160),
        },
        "Умное прилипание (AutoSnap)",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let toggle_rows = [
        (lay.row_snap_enabled, "Магнитное прилипание при перетаскивании", mod_on),
        (lay.row_snap_to_screen, "К краям монитора и панели задач", snap_on),
        (lay.row_snap_to_windows, "К границам других видимых окон", snap_on),
        (lay.row_snap_shift_bypass, "Временно отключать при зажатом Shift", snap_on),
    ];
    for (row_rect, label, active) in toggle_rows {
        let r = sr(row_rect);
        draw_text_line(
            mem_dc,
            fonts.body,
            if active {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            RECT {
                left: s(CARD_INNER_LEFT),
                top: r.top,
                right: r.right - s(64),
                bottom: r.bottom,
            },
            label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    let r_dist = sr(lay.row_snap_distance);
    draw_text_line(
        mem_dc,
        fonts.body,
        if snap_on {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        RECT {
            left: s(CARD_INNER_LEFT),
            top: r_dist.top,
            right: s(506),
            bottom: r_dist.bottom,
        },
        "Дистанция прилипания",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &px) in SNAP_DISTANCE_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.window_snap_distance_px == px;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectSnapDistance(idx));
        let label = format!("{} px", px);
        draw_text_line(
            mem_dc,
            if selected { fonts.keycap } else { fonts.small },
            if !snap_on {
                COL_TEXT_DIM
            } else if selected || hovered {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
            sr(lay.btn_snap_distances[idx]),
            &label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Section 2: Mouse controls with modifier
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(366),
            right: s(520),
            bottom: sy(384),
        },
        "Управление мышью с модификатором",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(520),
            top: sy(366),
            right: s(CONTENT_RIGHT),
            bottom: sy(384),
        },
        "Клик меняет действие",
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let r_mod = sr(lay.row_snap_modifier);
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
            top: r_mod.top,
            right: s(470),
            bottom: r_mod.bottom,
        },
        "Клавиша-модификатор",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    for (idx, &modifier) in SNAP_MODIFIER_PRESETS.iter().enumerate() {
        let selected = core.draft_cfg.window_snap_modifier == modifier;
        let hovered = view.hovered == Some(ModuleHitTarget::SelectSnapModifier(idx));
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
            sr(lay.btn_snap_modifiers[idx]),
            modifier.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let mouse_bindings: [(&str, SnapMouseAction); 5] = [
        ("Левая кнопка (ЛКМ)", core.draft_cfg.window_snap_lmb_action),
        ("Правая кнопка (ПКМ)", core.draft_cfg.window_snap_rmb_action),
        ("Средняя кнопка (СКМ)", core.draft_cfg.window_snap_mmb_action),
        ("Боковая кнопка (X1)", core.draft_cfg.window_snap_x1_action),
        ("Боковая кнопка (X2)", core.draft_cfg.window_snap_x2_action),
    ];
    for (idx, (label, action)) in mouse_bindings.iter().enumerate() {
        let row = sr(lay.snap_mouse_rows[idx]);
        let btn = sr(lay.btn_snap_mouse[idx]);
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
                top: row.top,
                right: btn.left - s(10),
                bottom: row.bottom,
            },
            label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        let btn_col = if !mod_on {
            COL_TEXT_DIM
        } else if *action == SnapMouseAction::None {
            COL_TEXT_MUTED
        } else {
            COL_TEXT_PRIMARY
        };
        draw_text_line(
            mem_dc,
            fonts.keycap,
            btn_col,
            btn,
            action.display_name(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    // Section 3: Hotkeys
    draw_text_line(
        mem_dc,
        fonts.section,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(CONTENT_LEFT),
            top: sy(618),
            right: s(480),
            bottom: sy(636),
        },
        "Горячие клавиши",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(480),
            top: sy(618),
            right: s(CONTENT_RIGHT),
            bottom: sy(636),
        },
        if mod_on {
            "Нажмите на комбинацию для смены"
        } else {
            "Отключаются вместе с модулем"
        },
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    draw_hotkey_rows_text(
        mem_dc,
        view,
        fonts,
        core,
        &lay.snap_hotkey_rows,
        &lay.btn_snap_hotkeys,
        &HOTKEYS_GROUP_WINDOW_SNAP,
    );
}

// ============================================================================
// Part B: Standalone Screenshot History Gallery (`Easilith.exe --history`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistoryHitTarget {
    SearchBox,
    SearchClear,
    Refresh,
    OpenFolder,
    Scrollbar,
    CardOpen(usize),
    CardEdit(usize),
    CardCopy(usize),
    CardReveal(usize),
    CardDelete(usize),
}

struct CachedThumb {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
    last_used: u64,
}

struct ScreenshotsHistoryView {
    all_entries: Vec<HistoryEntry>,
    filtered_indices: Vec<usize>,
    search_query: String,
    search_focused: bool,
    scroll_y: i32,
    generation: u64,
    scroll_epoch: u64,
    synced_epoch: u64,
    use_clock: u64,
    cache: HashMap<PathBuf, CachedThumb>,
    loader: Option<ThumbnailLoader>,
}

impl ScreenshotsHistoryView {
    fn open(hwnd: HWND, root_dir: &Path) -> Self {
        let all_entries = scan_screenshots_history(root_dir);
        let filtered_indices = (0..all_entries.len()).collect();
        Self {
            all_entries,
            filtered_indices,
            search_query: String::new(),
            search_focused: false,
            scroll_y: 0,
            generation: 1,
            scroll_epoch: 1,
            synced_epoch: 0,
            use_clock: 1,
            cache: HashMap::new(),
            loader: Some(ThumbnailLoader::spawn(hwnd)),
        }
    }

    #[inline]
    fn bump_scroll_epoch(&mut self) {
        self.scroll_epoch = self.scroll_epoch.wrapping_add(1).max(1);
    }

    fn rebuild_filter_internal(&mut self, reset_scroll: bool) {
        let tokens: Vec<String> = self
            .search_query
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .collect();
        if tokens.is_empty() {
            self.filtered_indices = (0..self.all_entries.len()).collect();
        } else {
            self.filtered_indices = self
                .all_entries
                .iter()
                .enumerate()
                .filter_map(|(idx, e)| {
                    let f_low = e.file_name.to_lowercase();
                    let p_low = e.process_label.to_lowercase();
                    let d_low = e.date_label.to_lowercase();
                    let t_low = e.time_label.to_lowercase();
                    let matches_all = tokens.iter().all(|tok| {
                        f_low.contains(tok)
                            || p_low.contains(tok)
                            || d_low.contains(tok)
                            || t_low.contains(tok)
                    });
                    matches_all.then_some(idx)
                })
                .collect();
        }
        if reset_scroll {
            self.scroll_y = 0;
        }
        self.bump_scroll_epoch();
    }

    fn rebuild_filter(&mut self) {
        self.rebuild_filter_internal(true);
    }

    fn reload(&mut self, root_dir: &Path) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.cache.clear();
        self.cache.shrink_to_fit();
        self.all_entries = scan_screenshots_history(root_dir);
        self.rebuild_filter_internal(false);
    }

    fn drain_decoded_thumbs(&mut self) -> bool {
        let Some(loader) = self.loader.as_ref() else {
            return false;
        };
        let ready = loader.drain_ready();
        if ready.is_empty() {
            return false;
        }
        let mut updated = false;
        for item in ready {
            if item.generation != self.generation || item.scroll_epoch != self.scroll_epoch {
                continue;
            }
            self.use_clock = self.use_clock.wrapping_add(1);
            self.cache.insert(
                item.path,
                CachedThumb {
                    width: item.width,
                    height: item.height,
                    pixels: item.pixels,
                    last_used: self.use_clock,
                },
            );
            updated = true;
        }
        if updated {
            self.evict_lru_if_needed();
        }
        updated
    }

    fn evict_lru_if_needed(&mut self) {
        while self.cache.len() > HISTORY_THUMB_CACHE_MAX {
            let oldest = self
                .cache
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone());
            if let Some(key) = oldest {
                self.cache.remove(&key);
            } else {
                break;
            }
        }
    }
}

struct HistoryGroupHeader {
    y: i32,
    h: i32,
    label: String,
}

#[derive(Clone, Copy)]
struct HistoryCardLayout {
    entry_idx: usize,
    card: RECT,
    title: RECT,
    thumb_well: RECT,
    btn_edit: RECT,
    btn_copy: RECT,
    btn_folder: RECT,
    btn_delete: RECT,
}

fn compute_history_grid(
    all_entries: &[HistoryEntry],
    filtered_indices: &[usize],
    lay: &HistoryWindowLayout,
    editor_enabled: bool,
) -> (Vec<HistoryGroupHeader>, Vec<HistoryCardLayout>, i32) {
    let vp = lay.viewport;
    let s = |px: i32| lay.scale(px);
    let scrollbar_reserve = s(10);
    let inner_w = (vp.right - vp.left - scrollbar_reserve).max(s(240));
    let gap_x = s(10);
    let gap_y = s(10);
    let card_w = (inner_w - gap_x) / 2;
    let card_h = s(178);
    let header_h = s(24);
    let title_h = s(24);
    let actions_h = s(28);
    let pad = s(6);

    let mut headers = Vec::new();
    let mut cards = Vec::new();
    let mut y = 0i32;

    let mut pos = 0usize;
    while pos < filtered_indices.len() {
        let first_idx = filtered_indices[pos];
        let Some(first_entry) = all_entries.get(first_idx) else {
            pos += 1;
            continue;
        };
        let group_key = first_entry.date_key;
        headers.push(HistoryGroupHeader {
            y,
            h: header_h,
            label: first_entry.date_label.clone(),
        });
        y += header_h + s(4);

        let mut col = 0i32;
        while pos < filtered_indices.len() {
            let entry_idx = filtered_indices[pos];
            let Some(entry) = all_entries.get(entry_idx) else {
                pos += 1;
                continue;
            };
            if entry.date_key != group_key {
                break;
            }
            let cx = vp.left + col * (card_w + gap_x);
            let cy = y;
            let card = RECT {
                left: cx,
                top: cy,
                right: cx + card_w,
                bottom: cy + card_h,
            };
            let title = RECT {
                left: card.left + pad,
                top: card.top + s(2),
                right: card.right - pad,
                bottom: card.top + title_h,
            };
            let thumb_well = RECT {
                left: card.left + pad,
                top: title.bottom + s(2),
                right: card.right - pad,
                bottom: card.bottom - actions_h - s(4),
            };

            let act_top = card.bottom - actions_h + s(2);
            let act_bot = card.bottom - s(5);
            let del_w = s(28);
            let icon_w = s(36);
            let btn_gap = s(6);

            let mut ax = card.left + pad;
            let btn_edit = if editor_enabled {
                let r = RECT {
                    left: ax,
                    top: act_top,
                    right: ax + icon_w,
                    bottom: act_bot,
                };
                ax = r.right + btn_gap;
                r
            } else {
                RECT::default()
            };
            let btn_copy = RECT {
                left: ax,
                top: act_top,
                right: ax + icon_w,
                bottom: act_bot,
            };
            ax = btn_copy.right + btn_gap;
            let btn_folder = RECT {
                left: ax,
                top: act_top,
                right: ax + icon_w,
                bottom: act_bot,
            };
            let btn_delete = RECT {
                left: card.right - pad - del_w,
                top: act_top,
                right: card.right - pad,
                bottom: act_bot,
            };

            cards.push(HistoryCardLayout {
                entry_idx,
                card,
                title,
                thumb_well,
                btn_edit,
                btn_copy,
                btn_folder,
                btn_delete,
            });

            col += 1;
            if col == 2 {
                col = 0;
                y += card_h + gap_y;
            }
            pos += 1;
        }
        if col != 0 {
            y += card_h + gap_y;
        }
        y += s(4);
    }

    (headers, cards, y)
}

/// Zero-allocation content height calculation matching `compute_history_grid` exactly.
fn compute_history_content_height(
    all_entries: &[HistoryEntry],
    filtered_indices: &[usize],
    lay: &HistoryWindowLayout,
) -> i32 {
    let s = |px: i32| lay.scale(px);
    let gap_y = s(10);
    let card_h = s(178);
    let header_h = s(24);
    let mut y = 0i32;

    let mut pos = 0usize;
    while pos < filtered_indices.len() {
        let first_idx = filtered_indices[pos];
        let Some(first_entry) = all_entries.get(first_idx) else {
            pos += 1;
            continue;
        };
        let group_key = first_entry.date_key;
        y += header_h + s(4);

        let mut count = 0i32;
        while pos < filtered_indices.len() {
            let entry_idx = filtered_indices[pos];
            let Some(entry) = all_entries.get(entry_idx) else {
                pos += 1;
                continue;
            };
            if entry.date_key != group_key {
                break;
            }
            count += 1;
            pos += 1;
        }
        let rows = (count + 1) / 2;
        y += rows * (card_h + gap_y);
        y += s(4);
    }

    y
}

#[derive(Clone, Copy)]
struct HistoryScrollbarMetrics {
    track_hit: RECT,
    thumb_draw: RECT,
    thumb_h: i32,
    max_scroll: i32,
}

struct HistoryWindowState {
    cfg: AppConfig,
    layout: HistoryWindowLayout,
    canvas: Canvas,
    history: ScreenshotsHistoryView,
    hovered: Option<HistoryHitTarget>,
    pressed: Option<HistoryHitTarget>,
    dragging_scrollbar: bool,
    scrollbar_drag_offset: i32,
    tracking_mouse: bool,
    pending_tooltip: Option<(&'static str, RECT)>,
    tooltip_text: Option<&'static str>,
    tooltip_anchor: RECT,
    status_text: String,
    status_kind: StatusKind,
    header_icon_rgba: Vec<u8>,
    header_icon_size: i32,
    owned_icons: Vec<HICON>,
    fonts: UiFonts,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
    cursor_ibeam: HCURSOR,
}

impl HistoryWindowState {
    unsafe fn new(hwnd: HWND, dpi: i32, cfg: AppConfig, owned_icons: Vec<HICON>) -> Self {
        let layout = HistoryWindowLayout::new(dpi);
        let root_dir = cfg.effective_screenshots_dir();
        let history = ScreenshotsHistoryView::open(hwnd, &root_dir);
        let header_icon_size = layout.scale(26).max(16);
        let header_icon_rgba = render_rgba(header_icon_size as u32);
        let fonts = UiFonts::new(dpi);
        Self {
            cfg,
            layout,
            canvas: Canvas::empty(),
            history,
            hovered: None,
            pressed: None,
            dragging_scrollbar: false,
            scrollbar_drag_offset: 0,
            tracking_mouse: false,
            pending_tooltip: None,
            tooltip_text: None,
            tooltip_anchor: RECT::default(),
            status_text: String::new(),
            status_kind: StatusKind::Idle,
            header_icon_rgba,
            header_icon_size,
            owned_icons,
            fonts,
            cursor_arrow: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            cursor_hand: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            cursor_ibeam: LoadCursorW(None, IDC_IBEAM).unwrap_or_default(),
        }
    }

    unsafe fn set_status(&mut self, hwnd: HWND, kind: StatusKind, text: impl Into<String>) {
        self.status_kind = kind;
        self.status_text = text.into();
        let _ = KillTimer(hwnd, HISTORY_STATUS_TIMER_ID);
        if kind == StatusKind::Notice && !self.status_text.is_empty() {
            let _ = SetTimer(
                hwnd,
                HISTORY_STATUS_TIMER_ID,
                HISTORY_STATUS_CLEAR_DELAY_MS,
                None,
            );
        }
    }

    unsafe fn apply_dpi(&mut self, new_dpi: i32) {
        let new_dpi = new_dpi.max(96);
        if self.layout.dpi == new_dpi {
            return;
        }
        self.layout = HistoryWindowLayout::new(new_dpi);
        self.header_icon_size = self.layout.scale(26).max(16);
        self.header_icon_rgba = render_rgba(self.header_icon_size as u32);
        self.hovered = None;
        self.pressed = None;
        self.dragging_scrollbar = false;
        self.pending_tooltip = None;
        self.tooltip_text = None;
        self.fonts.recreate(new_dpi);
        self.history.generation = self.history.generation.wrapping_add(1).max(1);
        self.history.cache.clear();
        self.history.bump_scroll_epoch();
    }

    fn reload_from_disk(&mut self) {
        self.cfg = AppConfig::load_or_default("config.toml");
        let root_dir = self.cfg.effective_screenshots_dir();
        self.history.reload(&root_dir);
        let content_h = compute_history_content_height(
            &self.history.all_entries,
            &self.history.filtered_indices,
            &self.layout,
        );
        let vp_h = (self.layout.viewport.bottom - self.layout.viewport.top).max(1);
        self.history.scroll_y = self.history.scroll_y.min((content_h - vp_h).max(0));
    }

    fn card_index_at(&self, x: i32, y: i32) -> Option<usize> {
        let vp = self.layout.viewport;
        if !pt_in_rect(vp, x, y) {
            return None;
        }
        let (_, cards, _) = compute_history_grid(
            &self.history.all_entries,
            &self.history.filtered_indices,
            &self.layout,
            self.cfg.enable_image_editor_module,
        );
        let dy = vp.top - self.history.scroll_y;
        for c in cards {
            let card_r = shift_rect_y(c.card, dy);
            if card_r.bottom <= vp.top || card_r.top >= vp.bottom {
                continue;
            }
            if pt_in_rect(card_r, x, y) {
                return Some(c.entry_idx);
            }
        }
        None
    }

    fn scrollbar_metrics(&self) -> Option<HistoryScrollbarMetrics> {
        let total_h = compute_history_content_height(
            &self.history.all_entries,
            &self.history.filtered_indices,
            &self.layout,
        );
        self.scrollbar_metrics_for_height(total_h)
    }

    fn scrollbar_metrics_for_height(&self, total_h: i32) -> Option<HistoryScrollbarMetrics> {
        let vp = self.layout.viewport;
        let vp_h = vp.bottom - vp.top;
        if vp_h <= 0 || total_h <= vp_h {
            return None;
        }
        let s = |px: i32| self.layout.scale(px);
        let max_scroll = (total_h - vp_h).max(1);
        let thumb_h = ((vp_h as f64 / total_h as f64) * vp_h as f64)
            .round()
            .max(s(24) as f64)
            .min(vp_h as f64) as i32;
        let travel = (vp_h - thumb_h).max(1);
        let frac = (self.history.scroll_y as f64 / max_scroll as f64).clamp(0.0, 1.0);
        let thumb_top = vp.top + (travel as f64 * frac).round() as i32;
        let thumb_w = s(6).max(4);
        let track_hit = RECT {
            left: vp.right - s(10),
            top: vp.top,
            right: vp.right,
            bottom: vp.bottom,
        };
        let thumb_draw = RECT {
            left: vp.right - thumb_w,
            top: thumb_top,
            right: vp.right,
            bottom: (thumb_top + thumb_h).min(vp.bottom),
        };
        Some(HistoryScrollbarMetrics {
            track_hit,
            thumb_draw,
            thumb_h,
            max_scroll,
        })
    }

    fn set_scroll_from_thumb_top(&mut self, thumb_top: i32, sb: &HistoryScrollbarMetrics) {
        let vp = self.layout.viewport;
        let vp_h = (vp.bottom - vp.top).max(1);
        let travel = (vp_h - sb.thumb_h).max(1);
        let clamped_top = (thumb_top - vp.top).clamp(0, travel);
        let next_scroll = ((clamped_top as f64 / travel as f64) * sb.max_scroll as f64)
            .round() as i32;
        let next_scroll = next_scroll.clamp(0, sb.max_scroll);
        if next_scroll != self.history.scroll_y {
            self.history.scroll_y = next_scroll;
            self.history.bump_scroll_epoch();
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> Option<HistoryHitTarget> {
        let lay = &self.layout;
        if !self.history.search_query.is_empty() && pt_in_rect(lay.btn_search_clear, x, y) {
            return Some(HistoryHitTarget::SearchClear);
        }
        if pt_in_rect(lay.search_box, x, y) {
            return Some(HistoryHitTarget::SearchBox);
        }
        if pt_in_rect(lay.btn_refresh, x, y) {
            return Some(HistoryHitTarget::Refresh);
        }
        if pt_in_rect(lay.btn_open_dir, x, y) {
            return Some(HistoryHitTarget::OpenFolder);
        }

        if let Some(sb) = self.scrollbar_metrics() {
            if pt_in_rect(sb.track_hit, x, y) {
                return Some(HistoryHitTarget::Scrollbar);
            }
        }

        let vp = lay.viewport;
        if pt_in_rect(vp, x, y) {
            let (_, cards, _) = compute_history_grid(
                &self.history.all_entries,
                &self.history.filtered_indices,
                lay,
                self.cfg.enable_image_editor_module,
            );
            let dy = vp.top - self.history.scroll_y;
            for c in cards {
                let card_r = shift_rect_y(c.card, dy);
                if card_r.bottom <= vp.top || card_r.top >= vp.bottom {
                    continue;
                }
                if !pt_in_rect(card_r, x, y) {
                    continue;
                }
                if self.cfg.enable_image_editor_module
                    && pt_in_rect(shift_rect_y(c.btn_edit, dy), x, y)
                {
                    return Some(HistoryHitTarget::CardEdit(c.entry_idx));
                }
                if pt_in_rect(shift_rect_y(c.btn_copy, dy), x, y) {
                    return Some(HistoryHitTarget::CardCopy(c.entry_idx));
                }
                if pt_in_rect(shift_rect_y(c.btn_folder, dy), x, y) {
                    return Some(HistoryHitTarget::CardReveal(c.entry_idx));
                }
                if pt_in_rect(shift_rect_y(c.btn_delete, dy), x, y) {
                    return Some(HistoryHitTarget::CardDelete(c.entry_idx));
                }
                if pt_in_rect(shift_rect_y(c.thumb_well, dy), x, y)
                    || pt_in_rect(shift_rect_y(c.title, dy), x, y)
                {
                    return Some(HistoryHitTarget::CardOpen(c.entry_idx));
                }
            }
        }
        None
    }

    fn tooltip_at(&self, x: i32, y: i32) -> Option<(&'static str, RECT)> {
        let lay = &self.layout;
        if !self.history.search_query.is_empty() && pt_in_rect(lay.btn_search_clear, x, y) {
            return Some(("Очистить поиск", lay.btn_search_clear));
        }
        if let Some(sb) = self.scrollbar_metrics() {
            if pt_in_rect(sb.track_hit, x, y) {
                return None;
            }
        }
        let vp = lay.viewport;
        if pt_in_rect(vp, x, y) {
            let (_, cards, _) = compute_history_grid(
                &self.history.all_entries,
                &self.history.filtered_indices,
                lay,
                self.cfg.enable_image_editor_module,
            );
            let dy = vp.top - self.history.scroll_y;
            for c in cards {
                let card_r = shift_rect_y(c.card, dy);
                if card_r.bottom <= vp.top || card_r.top >= vp.bottom {
                    continue;
                }
                if !pt_in_rect(card_r, x, y) {
                    continue;
                }
                let btn_edit = shift_rect_y(c.btn_edit, dy);
                if self.cfg.enable_image_editor_module && pt_in_rect(btn_edit, x, y) {
                    return Some(("Открыть в редакторе изображений", btn_edit));
                }
                let btn_copy = shift_rect_y(c.btn_copy, dy);
                if pt_in_rect(btn_copy, x, y) {
                    return Some(("Копировать в буфер обмена", btn_copy));
                }
                let btn_folder = shift_rect_y(c.btn_folder, dy);
                if pt_in_rect(btn_folder, x, y) {
                    return Some(("Показать в Проводнике", btn_folder));
                }
                let btn_delete = shift_rect_y(c.btn_delete, dy);
                if pt_in_rect(btn_delete, x, y) {
                    return Some(("Удалить в Корзину", btn_delete));
                }
                let thumb_well = shift_rect_y(c.thumb_well, dy);
                if pt_in_rect(thumb_well, x, y) {
                    return Some(("Просмотр фото", thumb_well));
                }
            }
        }
        None
    }
}

impl Drop for HistoryWindowState {
    fn drop(&mut self) {
        // SAFETY: Frees non-shared HICON handles owned by this standalone window.
        unsafe {
            for hicon in self.owned_icons.drain(..) {
                if !hicon.0.is_null() {
                    let _ = DestroyIcon(hicon);
                }
            }
        }
    }
}

/// Entry point for the standalone ephemeral Screenshot History window (`Easilith.exe --history`).
/// Opens directly to the searchable screenshot gallery without loading Settings, and exits
/// completely on close so Windows reclaims 100% of thumbnail cache & GDI memory.
pub fn run_history_process() -> windows::core::Result<()> {
    let Some(_instance_guard) = SecuredMutexGuard::acquire("Local\\EasilithHistoryInstanceMutex")
    else {
        unsafe {
            if let Ok(existing) =
                FindWindowW(w!("EasilithScreenshotHistoryWindow"), PCWSTR::null())
            {
                if !existing.0.is_null() && IsWindow(existing).as_bool() {
                    crate::screenshots::focus_existing_history_window(existing);
                }
            }
        }
        return Ok(());
    };

    let initial_cfg = AppConfig::load_or_default("config.toml");

    // SAFETY: Creates the standalone History window and pumps its message loop until WM_QUIT.
    unsafe {
        let hmod = GetModuleHandleW(None)?;
        let hinstance = HINSTANCE(hmod.0);
        let class_name = w!("EasilithScreenshotHistoryWindow");

        let big_dim = GetSystemMetrics(SM_CXICON).max(32);
        let small_dim = GetSystemMetrics(SM_CXSMICON).max(16);

        if !HISTORY_WIN_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let class_icon = load_shared_app_hicon(hinstance, big_dim);
            let wc = WNDCLASSW {
                lpfnWndProc: Some(history_wnd_proc),
                hInstance: hinstance,
                hIcon: class_icon,
                hCursor: cursor,
                hbrBackground: HBRUSH::default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let sys_dpi = {
            let d = GetDpiForSystem();
            if d > 0 {
                d as i32
            } else {
                96
            }
        };
        let init_layout = HistoryWindowLayout::new(sys_dpi);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let ex_style = WS_EX_APPWINDOW;
        let mut win_rect = RECT {
            left: 0,
            top: 0,
            right: init_layout.client_w,
            bottom: init_layout.client_h,
        };
        let _ =
            AdjustWindowRectExForDpi(&mut win_rect, style, false, ex_style, sys_dpi.max(96) as u32);
        let win_w = win_rect.right - win_rect.left;
        let win_h = win_rect.bottom - win_rect.top;

        let work = active_cursor_monitor_work_rect();
        let win_x = ((work.left + work.right - win_w) / 2).clamp(work.left, (work.right - win_w).max(work.left));
        let win_y = ((work.top + work.bottom - win_h) / 2).clamp(work.top, (work.bottom - win_h).max(work.top));

        let title_wide = to_wide("Easilith — История скриншотов");
        let hwnd = CreateWindowExW(
            ex_style,
            class_name,
            PCWSTR(title_wide.as_ptr()),
            style,
            win_x,
            win_y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance,
            None,
        )?;

        let win_dpi = {
            let d = GetDpiForWindow(hwnd);
            if d > 0 {
                d as i32
            } else {
                sys_dpi
            }
        };
        if win_dpi != sys_dpi {
            let dpi_layout = HistoryWindowLayout::new(win_dpi);
            let mut dpi_rect = RECT {
                left: 0,
                top: 0,
                right: dpi_layout.client_w,
                bottom: dpi_layout.client_h,
            };
            let _ = AdjustWindowRectExForDpi(
                &mut dpi_rect,
                style,
                false,
                ex_style,
                win_dpi.max(96) as u32,
            );
            let target_w = dpi_rect.right - dpi_rect.left;
            let target_h = dpi_rect.bottom - dpi_rect.top;
            let cx = ((work.left + work.right - target_w) / 2)
                .clamp(work.left, (work.right - target_w).max(work.left));
            let cy = ((work.top + work.bottom - target_h) / 2)
                .clamp(work.top, (work.bottom - target_h).max(work.top));
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                cx,
                cy,
                target_w,
                target_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        apply_dark_dwm_frame_colors(hwnd, COL_BG, COL_CARD_BORDER);

        let mut owned_icons = Vec::new();
        let (big_icon, big_owned) = load_app_hicon(hinstance, big_dim);
        if !big_icon.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(big_icon.0 as isize),
            );
            if big_owned {
                owned_icons.push(big_icon);
            }
        }
        let (small_icon, small_owned) = load_app_hicon(hinstance, small_dim);
        if !small_icon.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(small_icon.0 as isize),
            );
            if small_owned {
                owned_icons.push(small_icon);
            }
        }

        let state = Box::new(HistoryWindowState::new(
            hwnd,
            win_dpi,
            initial_cfg,
            owned_icons,
        ));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

        crate::screenshots::editor::bring_editor_to_front(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    Ok(())
}

unsafe fn active_cursor_monitor_work_rect() -> RECT {
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_ok() {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_invalid() {
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                return mi.rcWork;
            }
        }
    }
    RECT {
        left: 0,
        top: 0,
        right: GetSystemMetrics(SM_CXSCREEN),
        bottom: GetSystemMetrics(SM_CYSCREEN),
    }
}

unsafe extern "system" fn history_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as i32;
            let new_dpi = if new_dpi > 0 {
                new_dpi
            } else {
                let d = GetDpiForWindow(hwnd);
                if d > 0 {
                    d as i32
                } else {
                    96
                }
            };
            if !state_ptr.is_null() {
                let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                let (had_capture, client_w, client_h) = {
                    let state = &mut *state_ptr;
                    let had_capture = state.dragging_scrollbar || state.pressed.is_some();
                    state.apply_dpi(new_dpi);
                    (had_capture, state.layout.client_w, state.layout.client_h)
                };
                if had_capture {
                    let _ = ReleaseCapture();
                }
                let style =
                    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
                let ex_style = WS_EX_APPWINDOW;
                let mut adj = RECT {
                    left: 0,
                    top: 0,
                    right: client_w,
                    bottom: client_h,
                };
                let _ = AdjustWindowRectExForDpi(
                    &mut adj,
                    style,
                    false,
                    ex_style,
                    new_dpi.max(96) as u32,
                );
                let target_w = adj.right - adj.left;
                let target_h = adj.bottom - adj.top;

                if lparam.0 != 0 {
                    let suggested = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        suggested.left,
                        suggested.top,
                        target_w,
                        target_h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                } else {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        0,
                        0,
                        target_w,
                        target_h,
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !state_ptr.is_null() && !hdc.0.is_null() {
                paint_history_window(hwnd, hdc, &mut *state_ptr);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if !state.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    state.tracking_mouse = true;
                }
                let (x, y) = unpack_lparam_coords(lparam);
                if state.dragging_scrollbar {
                    let prev_scroll = state.history.scroll_y;
                    let prev_hover = state.hovered;
                    if let Some(sb) = state.scrollbar_metrics() {
                        let desired_top = y - state.scrollbar_drag_offset;
                        state.set_scroll_from_thumb_top(desired_top, &sb);
                    }
                    state.hovered = Some(HistoryHitTarget::Scrollbar);
                    if state.history.scroll_y != prev_scroll || state.hovered != prev_hover {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }

                let mut need_repaint = false;

                let new_hover = state.hit_test(x, y);
                if new_hover != state.hovered {
                    state.hovered = new_hover;
                    need_repaint = true;
                }

                let next_tip = state.tooltip_at(x, y);
                if next_tip != state.pending_tooltip {
                    state.pending_tooltip = next_tip;
                    if state.tooltip_text.take().is_some() {
                        need_repaint = true;
                    }
                    let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                    if next_tip.is_some() {
                        let _ = SetTimer(
                            hwnd,
                            HISTORY_TOOLTIP_TIMER_ID,
                            HISTORY_TOOLTIP_DELAY_MS,
                            None,
                        );
                    }
                }

                if need_repaint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if !state_ptr.is_null() {
                let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                let state = &mut *state_ptr;
                state.tracking_mouse = false;
                state.pending_tooltip = None;
                let changed = state.hovered.take().is_some() | state.tooltip_text.take().is_some();
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if !state_ptr.is_null() && ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                let state = &*state_ptr;
                let cursor = match state.hovered {
                    Some(HistoryHitTarget::SearchBox) => state.cursor_ibeam,
                    Some(_) => state.cursor_hand,
                    None => state.cursor_arrow,
                };
                if !cursor.0.is_null() {
                    SetCursor(cursor);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEWHEEL => {
            if !state_ptr.is_null() {
                let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                let state = &mut *state_ptr;
                if state.dragging_scrollbar {
                    return LRESULT(0);
                }
                state.pending_tooltip = None;
                state.tooltip_text = None;
                let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                let content_h = compute_history_content_height(
                    &state.history.all_entries,
                    &state.history.filtered_indices,
                    &state.layout,
                );
                let vp_h = (state.layout.viewport.bottom - state.layout.viewport.top).max(1);
                let max_scroll = (content_h - vp_h).max(0);
                let step = state.layout.scale(54);
                let next = if delta < 0 {
                    (state.history.scroll_y + step).min(max_scroll)
                } else {
                    (state.history.scroll_y - step).max(0)
                };
                if next != state.history.scroll_y {
                    state.history.scroll_y = next;
                    state.history.bump_scroll_epoch();
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if !state_ptr.is_null() {
                let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                let needs_capture = {
                    let state = &mut *state_ptr;
                    state.pending_tooltip = None;
                    state.tooltip_text = None;
                    let (x, y) = unpack_lparam_coords(lparam);
                    let target = state.hit_test(x, y);
                    state.pressed = target;
                    state.hovered = target;
                    state.history.search_focused = matches!(
                        target,
                        Some(HistoryHitTarget::SearchBox | HistoryHitTarget::SearchClear)
                    );
                    if target == Some(HistoryHitTarget::Scrollbar) {
                        if let Some(sb) = state.scrollbar_metrics() {
                            state.dragging_scrollbar = true;
                            if y >= sb.thumb_draw.top && y < sb.thumb_draw.bottom {
                                state.scrollbar_drag_offset = y - sb.thumb_draw.top;
                            } else {
                                let desired_top = y - sb.thumb_h / 2;
                                state.set_scroll_from_thumb_top(desired_top, &sb);
                                if let Some(updated_sb) = state.scrollbar_metrics() {
                                    state.scrollbar_drag_offset =
                                        (y - updated_sb.thumb_draw.top).clamp(0, updated_sb.thumb_h);
                                } else {
                                    state.scrollbar_drag_offset = sb.thumb_h / 2;
                                }
                            }
                        }
                    }
                    target.is_some()
                };
                if needs_capture {
                    SetCapture(hwnd);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if !state_ptr.is_null() {
                let (was_dragging_sb, was_pressed, released_on) = {
                    let state = &mut *state_ptr;
                    let (x, y) = unpack_lparam_coords(lparam);
                    let was_dragging_sb = state.dragging_scrollbar;
                    state.dragging_scrollbar = false;
                    let released_on = state.hit_test(x, y);
                    let was_pressed = state.pressed.take();
                    state.hovered = released_on;
                    (was_dragging_sb, was_pressed, released_on)
                };

                if was_dragging_sb || was_pressed.is_some() {
                    let _ = ReleaseCapture();
                }

                if was_dragging_sb {
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }

                if let Some(target) = was_pressed {
                    if released_on == Some(target) {
                        if let HistoryHitTarget::CardDelete(idx) = target {
                            let target_file = {
                                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA)
                                    as *mut HistoryWindowState;
                                if !fresh_ptr.is_null() {
                                    let state = &*fresh_ptr;
                                    state
                                        .history
                                        .all_entries
                                        .get(idx)
                                        .map(|e| (state.cfg.effective_screenshots_dir(), e.path.clone()))
                                } else {
                                    None
                                }
                            };
                            if let Some((root_dir, path)) = target_file {
                                let outcome =
                                    delete_screenshot_with_fallback(hwnd, &root_dir, &path);
                                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA)
                                    as *mut HistoryWindowState;
                                if !fresh_ptr.is_null() {
                                    apply_history_delete_outcome(hwnd, &mut *fresh_ptr, outcome);
                                }
                            }
                        } else {
                            let fresh_ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;
                            if !fresh_ptr.is_null() {
                                handle_history_click(hwnd, &mut *fresh_ptr, target);
                            }
                        }
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if !state_ptr.is_null() {
                let (x, y) = unpack_lparam_coords(lparam);
                let path = {
                    let state = &*state_ptr;
                    state
                        .card_index_at(x, y)
                        .and_then(|idx| state.history.all_entries.get(idx))
                        .map(|e| e.path.clone())
                };
                if let Some(path) = path {
                    let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                    {
                        let state = &mut *state_ptr;
                        state.pending_tooltip = None;
                        state.tooltip_text = None;
                        state.hovered = None;
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    show_history_context_menu(hwnd, path, x, y);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_APP_HISTORY_THUMB_READY => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if state.history.drain_decoded_thumbs() {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_APP_HISTORY_REFRESH => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                state.reload_from_disk();
                let _ = InvalidateRect(hwnd, None, false);
            }
            if wparam.0 != 0 {
                crate::screenshots::editor::bring_editor_to_front(hwnd);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                let had_drag = state.dragging_scrollbar;
                state.dragging_scrollbar = false;
                if state.pressed.take().is_some() || had_drag {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            if !state_ptr.is_null() && (wparam.0 & 0xFFFF) == 0 {
                let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                let state = &mut *state_ptr;
                state.tracking_mouse = false;
                let mut changed = state.hovered.take().is_some()
                    | state.pressed.take().is_some()
                    | state.tooltip_text.take().is_some()
                    | state.dragging_scrollbar;
                state.dragging_scrollbar = false;
                state.pending_tooltip = None;
                if state.history.search_focused {
                    state.history.search_focused = false;
                    changed = true;
                }
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CHAR => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if state.history.search_focused {
                    if let Some(ch) = char::from_u32(wparam.0 as u32) {
                        if !ch.is_control() && state.history.search_query.chars().count() < 80 {
                            state.history.search_query.push(ch);
                            state.history.rebuild_filter();
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
            if !state_ptr.is_null() {
                let vk = (wparam.0 & 0xFFFF) as u16;
                let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                let state = &mut *state_ptr;

                if ctrl && vk == 0x46 {
                    // Ctrl+F focuses search bar
                    state.history.search_focused = true;
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if vk == VK_F5.0 {
                    state.reload_from_disk();
                    state.set_status(hwnd, StatusKind::Notice, "Список скриншотов обновлён.");
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if state.history.search_focused {
                    if vk == VK_BACK.0 {
                        if ctrl {
                            state.history.search_query.clear();
                        } else {
                            state.history.search_query.pop();
                        }
                        state.history.rebuild_filter();
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if ctrl && vk == 0x56 {
                        if let Some(text) = read_clipboard_text(hwnd) {
                            let mut changed = false;
                            for ch in text.chars() {
                                if !ch.is_control()
                                    && state.history.search_query.chars().count() < 80
                                {
                                    state.history.search_query.push(ch);
                                    changed = true;
                                }
                            }
                            if changed {
                                state.history.rebuild_filter();
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        return LRESULT(0);
                    }
                    if vk == VK_RETURN.0 {
                        state.history.search_focused = false;
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if vk == VK_ESCAPE.0 {
                        if !state.history.search_query.is_empty() {
                            state.history.search_query.clear();
                            state.history.rebuild_filter();
                        } else {
                            state.history.search_focused = false;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                } else if vk == VK_ESCAPE.0 {
                    if !state.history.search_query.is_empty() {
                        state.history.search_query.clear();
                        state.history.rebuild_filter();
                        let _ = InvalidateRect(hwnd, None, false);
                    } else {
                        let _ = DestroyWindow(hwnd);
                    }
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            if !state_ptr.is_null() {
                if wparam.0 == HISTORY_TOOLTIP_TIMER_ID {
                    let state = &mut *state_ptr;
                    if state.tooltip_text.is_some() {
                        if !cursor_inside_client_rect(hwnd, state.tooltip_anchor) {
                            let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                            state.pending_tooltip = None;
                            state.tooltip_text = None;
                            state.hovered = None;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    } else if let Some((text, anchor)) = state.pending_tooltip {
                        if cursor_inside_client_rect(hwnd, anchor) {
                            state.tooltip_text = Some(text);
                            state.tooltip_anchor = anchor;
                            let _ = SetTimer(
                                hwnd,
                                HISTORY_TOOLTIP_TIMER_ID,
                                HISTORY_TOOLTIP_WATCH_MS,
                                None,
                            );
                            let _ = InvalidateRect(hwnd, None, false);
                        } else {
                            let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                            state.pending_tooltip = None;
                        }
                    } else {
                        let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
                    }
                    return LRESULT(0);
                }

                if wparam.0 == HISTORY_STATUS_TIMER_ID {
                    let _ = KillTimer(hwnd, HISTORY_STATUS_TIMER_ID);
                    let state = &mut *state_ptr;
                    if state.status_kind == StatusKind::Notice {
                        state.status_kind = StatusKind::Idle;
                        state.status_text.clear();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, HISTORY_TOOLTIP_TIMER_ID);
            let _ = KillTimer(hwnd, HISTORY_STATUS_TIMER_ID);
            if !state_ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let state = Box::from_raw(state_ptr);
                drop(state);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn handle_history_click(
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
        HistoryHitTarget::Scrollbar | HistoryHitTarget::CardDelete(_) => {}
    }
}

unsafe fn apply_history_delete_outcome(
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

unsafe fn show_history_context_menu(hwnd: HWND, path: PathBuf, client_x: i32, client_y: i32) {
    let Ok(hmenu) = CreatePopupMenu() else {
        return;
    };
    let editor_enabled = {
        let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HistoryWindowState;
        !fresh_ptr.is_null() && (&*fresh_ptr).cfg.enable_image_editor_module
    };
    let _ = AppendMenuW(hmenu, MF_STRING, 1, w!("Просмотр"));
    if editor_enabled {
        let _ = AppendMenuW(hmenu, MF_STRING, 2, w!("Открыть в редакторе"));
    }
    let _ = AppendMenuW(hmenu, MF_STRING, 3, w!("Открыть внешним приложением"));
    let _ = AppendMenuW(hmenu, MF_STRING, 4, w!("Копировать в буфер обмена"));
    let _ = AppendMenuW(hmenu, MF_STRING, 5, w!("Показать в Проводнике"));
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(hmenu, MF_STRING, 6, w!("Удалить в Корзину"));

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
        _ => {}
    }
}

pub(super) unsafe fn read_clipboard_text(hwnd: HWND) -> Option<String> {
    const CF_UNICODETEXT_FMT: u32 = 13;
    if OpenClipboard(hwnd).is_err() {
        return None;
    }
    let mut out = None;
    if let Ok(handle) = GetClipboardData(CF_UNICODETEXT_FMT) {
        if !handle.0.is_null() {
            let hglobal = HGLOBAL(handle.0);
            let max_units = (GlobalSize(hglobal) / size_of::<u16>()).min(512);
            let ptr = GlobalLock(hglobal) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while len < max_units && *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                out = Some(String::from_utf16_lossy(slice));
                let _ = GlobalUnlock(hglobal);
            }
        }
    }
    let _ = CloseClipboard();
    out
}

fn ensure_visible_history_thumbs(state: &mut HistoryWindowState) {
    let hist = &mut state.history;
    let lay = &state.layout;
    let vp = lay.viewport;
    let vp_h = (vp.bottom - vp.top).max(1);
    let (_, cards, total_h) = compute_history_grid(
        &hist.all_entries,
        &hist.filtered_indices,
        lay,
        state.cfg.enable_image_editor_module,
    );
    let max_scroll = (total_h - vp_h).max(0);
    let clamped_scroll = hist.scroll_y.clamp(0, max_scroll);
    if clamped_scroll != hist.scroll_y {
        hist.scroll_y = clamped_scroll;
        hist.bump_scroll_epoch();
    }

    if hist.synced_epoch == hist.scroll_epoch {
        return;
    }

    let prefetch = lay.scale(200);
    let dy = vp.top - hist.scroll_y;
    let mut requests = Vec::new();
    for card in &cards {
        let card_top = card.card.top + dy;
        let card_bot = card.card.bottom + dy;
        if card_bot < vp.top - prefetch || card_top > vp.bottom + prefetch {
            continue;
        }
        let thumb_w = ((card.thumb_well.right - card.thumb_well.left) - lay.scale(4))
            .clamp(32, 320) as u32;
        let thumb_h = ((card.thumb_well.bottom - card.thumb_well.top) - lay.scale(4))
            .clamp(32, 320) as u32;
        if let Some(entry) = hist.all_entries.get(card.entry_idx) {
            if let Some(cached) = hist.cache.get_mut(&entry.path) {
                hist.use_clock = hist.use_clock.wrapping_add(1);
                cached.last_used = hist.use_clock;
            } else {
                requests.push(ThumbRequest {
                    path: entry.path.clone(),
                    max_w: thumb_w,
                    max_h: thumb_h,
                    generation: hist.generation,
                    scroll_epoch: hist.scroll_epoch,
                });
            }
        }
    }

    if let Some(loader) = hist.loader.as_ref() {
        if requests.is_empty() {
            loader.cancel_pending(hist.scroll_epoch);
        } else {
            loader.sync_desired(requests, hist.scroll_epoch);
        }
    }
    hist.synced_epoch = hist.scroll_epoch;
}

fn clear_canvas_outside_viewport(
    canvas: &mut Canvas,
    vp: RECT,
    bg: windows::Win32::Foundation::COLORREF,
) {
    let r = (bg.0 & 0xFF) as u32;
    let g = ((bg.0 >> 8) & 0xFF) as u32;
    let b = ((bg.0 >> 16) & 0xFF) as u32;
    let packed = 0xFF00_0000 | (r << 16) | (g << 8) | b;
    let w = canvas.width.max(0) as usize;
    let h = canvas.height.max(0) as usize;
    let top_end = vp.top.clamp(0, canvas.height) as usize;
    let bot_start = vp.bottom.clamp(0, canvas.height) as usize;

    if top_end > 0 {
        let end_idx = (top_end * w).min(canvas.pixels.len());
        canvas.pixels[..end_idx].fill(packed);
    }
    if bot_start < h {
        let start_idx = (bot_start * w).min(canvas.pixels.len());
        canvas.pixels[start_idx..].fill(packed);
    }
}

fn blit_thumb_centered(canvas: &mut Canvas, well: RECT, thumb: &CachedThumb) {
    let tw = thumb.width as i32;
    let th = thumb.height as i32;
    if tw <= 0 || th <= 0 || thumb.pixels.len() < (tw as usize).saturating_mul(th as usize) {
        return;
    }
    let well_w = well.right - well.left;
    let well_h = well.bottom - well.top;
    if well_w <= 2 || well_h <= 2 {
        return;
    }

    let dst_x = well.left + (well_w - tw) / 2;
    let dst_y = well.top + (well_h - th) / 2;
    let clip_l = well.left.max(0);
    let clip_t = well.top.max(0);
    let clip_r = well.right.min(canvas.width);
    let clip_b = well.bottom.min(canvas.height);
    if clip_l >= clip_r || clip_t >= clip_b {
        return;
    }

    let stride = canvas.width as usize;
    let src_stride = tw as usize;
    for sy in 0..th {
        let dy = dst_y + sy;
        if dy < clip_t || dy >= clip_b {
            continue;
        }
        let sx_start = (clip_l - dst_x).max(0);
        let sx_end = (clip_r - dst_x).min(tw);
        if sx_start >= sx_end {
            continue;
        }
        let src_off = (sy as usize) * src_stride + (sx_start as usize);
        let dst_off = (dy as usize) * stride + ((dst_x + sx_start) as usize);
        let count = (sx_end - sx_start) as usize;
        canvas.pixels[dst_off..dst_off + count]
            .copy_from_slice(&thumb.pixels[src_off..src_off + count]);
    }
}

unsafe fn paint_history_window(hwnd: HWND, screen_dc: HDC, state: &mut HistoryWindowState) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let width = (client.right - client.left).max(1);
    let height = (client.bottom - client.top).max(1);

    ensure_visible_history_thumbs(state);

    let lay = &state.layout;
    let dpi = lay.dpi;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let border_w = sf(1.0).round().max(1.0);

    // Pass 1: Render scrolled grid first, mask outside viewport, then draw header & toolbar on top.
    let mut canvas = std::mem::replace(&mut state.canvas, Canvas::empty());
    canvas.reset(width, height, COL_BG);

    draw_history_grid_shapes(&mut canvas, state, border_w);
    clear_canvas_outside_viewport(&mut canvas, lay.viewport, COL_BG);

    // Header app icon + divider
    canvas.draw_rgba(
        s(20),
        s(14),
        state.header_icon_size,
        state.header_icon_size,
        &state.header_icon_rgba,
    );
    canvas.draw_hline(s(20), s(540), s(52), COL_DIVIDER);

    // Toolbar: search input + refresh + open folder
    let search_focused = state.history.search_focused;
    let search_hovered = state.hovered == Some(HistoryHitTarget::SearchBox)
        || state.hovered == Some(HistoryHitTarget::SearchClear);
    let has_query = !state.history.search_query.is_empty();
    let search_border = if search_focused {
        COL_ACCENT
    } else if search_hovered {
        COL_BTN_BORDER_HOVER
    } else {
        COL_CARD_BORDER
    };
    canvas.draw_rounded_box(
        lay.search_box,
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((search_border, border_w)),
    );
    draw_icon_search(
        &mut canvas,
        (lay.search_box.left + s(13)) as f32,
        (lay.search_box.top + lay.search_box.bottom) as f32 * 0.5,
        sf(0.92),
        if search_focused {
            COL_ACCENT
        } else {
            COL_TEXT_MUTED
        },
    );
    if has_query {
        let clr = lay.btn_search_clear;
        let clr_hov = state.hovered == Some(HistoryHitTarget::SearchClear);
        let clr_prs = state.pressed == Some(HistoryHitTarget::SearchClear);
        if clr_prs {
            canvas.draw_rounded_box(clr, sf(3.0), COL_BTN_PRESS, None);
        } else if clr_hov {
            canvas.draw_rounded_box(clr, sf(3.0), COL_ROW_HOVER, None);
        }
        draw_close_x(
            &mut canvas,
            (clr.left + clr.right) as f32 * 0.5,
            (clr.top + clr.bottom) as f32 * 0.5,
            sf(0.78),
            if clr_hov || clr_prs {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
        );
    }

    draw_subtle_button_shape(
        &mut canvas,
        lay.btn_refresh,
        sf(4.0),
        border_w,
        state.hovered == Some(HistoryHitTarget::Refresh),
        state.pressed == Some(HistoryHitTarget::Refresh),
    );
    draw_subtle_button_shape(
        &mut canvas,
        lay.btn_open_dir,
        sf(4.0),
        border_w,
        state.hovered == Some(HistoryHitTarget::OpenFolder),
        state.pressed == Some(HistoryHitTarget::OpenFolder),
    );

    // Pass 2: Upload BGRA buffer and draw ClearType text.
    let mem_dc = CreateCompatibleDC(screen_dc);
    if mem_dc.0.is_null() {
        state.canvas = canvas;
        return;
    }
    let mem_bmp = CreateCompatibleBitmap(screen_dc, width, height);
    if mem_bmp.0.is_null() {
        let _ = DeleteDC(mem_dc);
        state.canvas = canvas;
        return;
    }
    let old_bmp = SelectObject(mem_dc, mem_bmp);
    let _ = SetBkMode(mem_dc, TRANSPARENT);

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    let _ = SetDIBitsToDevice(
        mem_dc,
        0,
        0,
        width as u32,
        height as u32,
        0,
        0,
        0,
        height as u32,
        canvas.pixels.as_ptr().cast(),
        &bmi,
        DIB_RGB_COLORS,
    );

    // Header text
    draw_text_line(
        mem_dc,
        state.fonts.title,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(54),
            top: s(10),
            right: s(390),
            bottom: s(30),
        },
        "История скриншотов",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let dir_display = state
        .cfg
        .effective_screenshots_dir()
        .to_string_lossy()
        .into_owned();
    draw_text_line(
        mem_dc,
        state.fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(54),
            top: s(29),
            right: s(390),
            bottom: s(45),
        },
        &dir_display,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS | DT_NOPREFIX,
    );

    let count_label = if state.history.all_entries.is_empty() {
        "Нет снимков".to_string()
    } else if state.history.search_query.trim().is_empty() {
        format!("Снимков: {}", state.history.all_entries.len())
    } else {
        format!(
            "Найдено: {} из {}",
            state.history.filtered_indices.len(),
            state.history.all_entries.len()
        )
    };
    draw_text_line(
        mem_dc,
        state.fonts.small,
        COL_TEXT_SECONDARY,
        RECT {
            left: s(394),
            top: s(14),
            right: s(540),
            bottom: s(38),
        },
        &count_label,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Toolbar + grid text
    draw_history_body_text(mem_dc, state);

    // Status bar text
    if state.status_kind != StatusKind::Idle && !state.status_text.is_empty() {
        let status_col = match state.status_kind {
            StatusKind::Idle => COL_TEXT_MUTED,
            StatusKind::Capturing => COL_ACCENT,
            StatusKind::Notice => COL_TEXT_SECONDARY,
            StatusKind::Error => COL_ERROR_TEXT,
        };
        draw_text_line(
            mem_dc,
            state.fonts.small,
            status_col,
            lay.status_rect,
            &state.status_text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_DIM,
            lay.status_rect,
            "ЛКМ по миниатюре — просмотр · ПКМ — меню · Ctrl+F — поиск · Esc — закрыть",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    // Pass 3: Contextual hover tooltip flyout
    if let Some(tip) = state.tooltip_text {
        draw_tooltip_overlay(
            mem_dc,
            &mut canvas,
            &bmi,
            old_bmp,
            mem_bmp,
            width,
            height,
            state.fonts.small,
            dpi,
            state.tooltip_anchor,
            tip,
        );
    }

    let _ = BitBlt(screen_dc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(mem_bmp);
    let _ = DeleteDC(mem_dc);
    state.canvas = canvas;
}

fn draw_history_grid_shapes(canvas: &mut Canvas, state: &HistoryWindowState, border_w: f32) {
    let hist = &state.history;
    let lay = &state.layout;
    let vp = lay.viewport;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);

    if hist.filtered_indices.is_empty() {
        canvas.draw_rounded_box(
            RECT {
                left: vp.left,
                top: vp.top,
                right: vp.right,
                bottom: vp.top + s(84),
            },
            sf(8.0),
            COL_CARD,
            Some((COL_CARD_BORDER, border_w)),
        );
        return;
    }

    let (_, cards, total_h) = compute_history_grid(
        &hist.all_entries,
        &hist.filtered_indices,
        lay,
        state.cfg.enable_image_editor_module,
    );
    let dy = vp.top - hist.scroll_y;

    for c in &cards {
        let card = shift_rect_y(c.card, dy);
        if card.bottom <= vp.top || card.top >= vp.bottom {
            continue;
        }
        let thumb_well = shift_rect_y(c.thumb_well, dy);
        let btn_edit = shift_rect_y(c.btn_edit, dy);
        let btn_copy = shift_rect_y(c.btn_copy, dy);
        let btn_folder = shift_rect_y(c.btn_folder, dy);
        let btn_delete = shift_rect_y(c.btn_delete, dy);

        let card_hovered = matches!(
            state.hovered,
            Some(
                HistoryHitTarget::CardOpen(i)
                    | HistoryHitTarget::CardEdit(i)
                    | HistoryHitTarget::CardCopy(i)
                    | HistoryHitTarget::CardReveal(i)
                    | HistoryHitTarget::CardDelete(i)
            ) if i == c.entry_idx
        );

        canvas.draw_rounded_box(
            card,
            sf(7.0),
            COL_CARD,
            Some((
                if card_hovered {
                    COL_BTN_BORDER_HOVER
                } else {
                    COL_CARD_BORDER
                },
                border_w,
            )),
        );

        let thumb_hovered = state.hovered == Some(HistoryHitTarget::CardOpen(c.entry_idx));
        canvas.draw_rounded_box(
            thumb_well,
            sf(5.0),
            COL_SEGMENT_WELL,
            Some((
                if thumb_hovered {
                    COL_ACCENT
                } else {
                    COL_CARD_BORDER
                },
                border_w,
            )),
        );

        if let Some(entry) = hist.all_entries.get(c.entry_idx) {
            if let Some(thumb) = hist.cache.get(&entry.path) {
                let inner_well = RECT {
                    left: thumb_well.left + s(2),
                    top: thumb_well.top + s(2),
                    right: thumb_well.right - s(2),
                    bottom: thumb_well.bottom - s(2),
                };
                blit_thumb_centered(canvas, inner_well, thumb);
            }
        }

        if state.cfg.enable_image_editor_module && btn_edit.right > btn_edit.left {
            let edit_hov = state.hovered == Some(HistoryHitTarget::CardEdit(c.entry_idx));
            let edit_prs = state.pressed == Some(HistoryHitTarget::CardEdit(c.entry_idx));
            draw_subtle_button_shape(canvas, btn_edit, sf(4.0), border_w, edit_hov, edit_prs);
            draw_icon_pencil(
                canvas,
                (btn_edit.left + btn_edit.right) as f32 * 0.5,
                (btn_edit.top + btn_edit.bottom) as f32 * 0.5,
                sf(0.92),
                if edit_hov || edit_prs {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_SECONDARY
                },
            );
        }

        let copy_hov = state.hovered == Some(HistoryHitTarget::CardCopy(c.entry_idx));
        let copy_prs = state.pressed == Some(HistoryHitTarget::CardCopy(c.entry_idx));
        draw_subtle_button_shape(canvas, btn_copy, sf(4.0), border_w, copy_hov, copy_prs);
        draw_icon_copy(
            canvas,
            (btn_copy.left + btn_copy.right) as f32 * 0.5,
            (btn_copy.top + btn_copy.bottom) as f32 * 0.5,
            sf(0.92),
            if copy_hov || copy_prs {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            },
        );

        let fold_hov = state.hovered == Some(HistoryHitTarget::CardReveal(c.entry_idx));
        let fold_prs = state.pressed == Some(HistoryHitTarget::CardReveal(c.entry_idx));
        draw_subtle_button_shape(canvas, btn_folder, sf(4.0), border_w, fold_hov, fold_prs);
        draw_icon_folder(
            canvas,
            (btn_folder.left + btn_folder.right) as f32 * 0.5,
            (btn_folder.top + btn_folder.bottom) as f32 * 0.5,
            sf(0.92),
            if fold_hov || fold_prs {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            },
        );

        let del_hov = state.hovered == Some(HistoryHitTarget::CardDelete(c.entry_idx));
        let del_prs = state.pressed == Some(HistoryHitTarget::CardDelete(c.entry_idx));
        let (del_fill, del_border) = if del_prs {
            (color(88, 34, 34), COL_ERROR_TEXT)
        } else if del_hov {
            (color(74, 34, 34), COL_ERROR_TEXT)
        } else {
            (COL_BTN_BG, COL_BTN_BORDER)
        };
        canvas.draw_rounded_box(btn_delete, sf(4.0), del_fill, Some((del_border, border_w)));
        draw_close_x(
            canvas,
            (btn_delete.left + btn_delete.right) as f32 * 0.5,
            (btn_delete.top + btn_delete.bottom) as f32 * 0.5,
            sf(0.85),
            if del_hov || del_prs {
                COL_ERROR_TEXT
            } else {
                COL_TEXT_MUTED
            },
        );
    }

    // Interactive vertical scrollbar when content exceeds viewport height
    if let Some(sb) = state.scrollbar_metrics_for_height(total_h) {
        let sb_active = state.dragging_scrollbar
            || state.hovered == Some(HistoryHitTarget::Scrollbar);
        if sb_active {
            let track_vis = RECT {
                left: sb.thumb_draw.left,
                top: vp.top,
                right: sb.thumb_draw.right,
                bottom: vp.bottom,
            };
            canvas.draw_rounded_box(track_vis, sf(3.0), color(36, 40, 48), None);
        }
        let thumb_col = if state.dragging_scrollbar {
            color(164, 172, 184)
        } else if state.hovered == Some(HistoryHitTarget::Scrollbar) {
            color(132, 140, 152)
        } else {
            color(96, 96, 96)
        };
        canvas.draw_rounded_box(sb.thumb_draw, sf(3.0), thumb_col, None);
    }
}

unsafe fn draw_history_body_text(mem_dc: HDC, state: &HistoryWindowState) {
    let lay = &state.layout;
    let s = |px: i32| lay.scale(px);
    let vp = lay.viewport;
    let hist = &state.history;
    let query = hist.search_query.as_str();

    let search_text_rect = RECT {
        left: lay.search_box.left + s(24),
        top: lay.search_box.top,
        right: if query.is_empty() {
            lay.search_box.right - s(8)
        } else {
            lay.btn_search_clear.left - s(4)
        },
        bottom: lay.search_box.bottom,
    };
    if query.is_empty() {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            if hist.search_focused {
                COL_TEXT_MUTED
            } else {
                COL_TEXT_DIM
            },
            search_text_rect,
            "Поиск по файлу, дате или процессу...",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_PRIMARY,
            search_text_rect,
            query,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    draw_text_line(
        mem_dc,
        state.fonts.small,
        if state.hovered == Some(HistoryHitTarget::Refresh) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        lay.btn_refresh,
        "Обновить",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text_line(
        mem_dc,
        state.fonts.small,
        if state.hovered == Some(HistoryHitTarget::OpenFolder) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        lay.btn_open_dir,
        "Открыть папку",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    if hist.all_entries.is_empty() {
        draw_text_line(
            mem_dc,
            state.fonts.body,
            COL_TEXT_MUTED,
            RECT {
                left: vp.left + s(16),
                top: vp.top + s(18),
                right: vp.right - s(16),
                bottom: vp.top + s(44),
            },
            "Скриншоты пока не найдены",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_DIM,
            RECT {
                left: vp.left + s(16),
                top: vp.top + s(44),
                right: vp.right - s(16),
                bottom: vp.top + s(66),
            },
            "Нажмите PrintScreen, чтобы сделать снимок и увидеть его здесь.",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        return;
    }

    if hist.filtered_indices.is_empty() {
        draw_text_line(
            mem_dc,
            state.fonts.body,
            COL_TEXT_MUTED,
            RECT {
                left: vp.left + s(16),
                top: vp.top + s(18),
                right: vp.right - s(16),
                bottom: vp.top + s(44),
            },
            "Ничего не найдено",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_DIM,
            RECT {
                left: vp.left + s(16),
                top: vp.top + s(44),
                right: vp.right - s(16),
                bottom: vp.top + s(66),
            },
            "Измените запрос или нажмите Esc для сброса поиска.",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        return;
    }

    let (headers, cards, _) = compute_history_grid(
        &hist.all_entries,
        &hist.filtered_indices,
        lay,
        state.cfg.enable_image_editor_module,
    );
    let dy = vp.top - hist.scroll_y;

    let saved = SaveDC(mem_dc);
    let _ = IntersectClipRect(mem_dc, vp.left, vp.top, vp.right, vp.bottom);

    for hdr in &headers {
        let r = RECT {
            left: vp.left + s(2),
            top: hdr.y + dy,
            right: vp.right - s(12),
            bottom: hdr.y + hdr.h + dy,
        };
        if r.bottom <= vp.top || r.top >= vp.bottom {
            continue;
        }
        draw_text_line(
            mem_dc,
            state.fonts.section,
            COL_TEXT_SECONDARY,
            r,
            &hdr.label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    for c in &cards {
        let card = shift_rect_y(c.card, dy);
        if card.bottom <= vp.top || card.top >= vp.bottom {
            continue;
        }
        let Some(entry) = hist.all_entries.get(c.entry_idx) else {
            continue;
        };

        let title = shift_rect_y(c.title, dy);
        let thumb_well = shift_rect_y(c.thumb_well, dy);

        let caption = if entry.process_label.is_empty() {
            entry.file_name.clone()
        } else {
            format!("{} · {}", entry.time_label, entry.process_label)
        };
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_PRIMARY,
            title,
            &caption,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        if !hist.cache.contains_key(&entry.path) {
            draw_text_line(
                mem_dc,
                state.fonts.small,
                COL_TEXT_DIM,
                thumb_well,
                "Загрузка…",
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }

    let _ = RestoreDC(mem_dc, saved);
}
