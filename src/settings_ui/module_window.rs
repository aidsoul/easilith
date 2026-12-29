use super::layout::{
    shift_rect_y, ModuleWindowLayout, ShellLayout, APP_PROFILES_VISIBLE_ROWS, CARD_INNER_LEFT,
    CONTENT_LEFT, CONTENT_RIGHT, LAUNCHER_ALIASES_VISIBLE_ROWS, LAUNCHER_ALIAS_FILTER_THRESHOLD,
    LAUNCHER_LIST_VISIBLE_ROWS, LIST_ROW_INNER_H, LIST_ROW_STRIDE,
    MODULE_EXCLUSIONS_VISIBLE_ROWS, PROFILE_ROW_STRIDE, RUNNING_EXE_FILTER_THRESHOLD,
    RUNNING_EXE_ROW_STRIDE, RUNNING_EXE_VISIBLE_ROWS,
};
use super::pages;
use super::state::{
    CaptureTarget, ModuleId, SharedSettingsCore, StatusKind, UiFonts,
};
use super::virtual_list::{InnerListId, VirtualListState};
use crate::hotkeys::CommandAction;
use crate::icon::{render_rgba_for, AppIconKind};
use crate::ipc::InputCaptureKind;
use crate::shortcuts::ShortcutLocation;
use crate::ui_common::{
    draw_action_button_shape, draw_chevron_left, draw_icon_folder, draw_icon_history,
    draw_subtle_button_shape, draw_text_line, draw_toggle_row_shapes, measure_text_width,
    pt_in_rect, Canvas, COL_ACCENT, COL_CARD, COL_CARD_BORDER, COL_ERROR_TEXT, COL_TEXT_DIM,
    COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use std::cell::RefCell;
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetDIBits, ScreenToClient, SelectObject, SetDIBitsToDevice, BITMAPINFO, DIB_RGB_COLORS,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBITMAP,
    HDC, HGDIOBJ,
};

pub(super) const MAX_LAUNCHER_ALIAS_FILTER_CHARS: usize = 64;
pub(super) const MAX_RUNNING_EXE_FILTER_CHARS: usize = 64;

// ============================================================================
// Inline Module Settings View (hosted inside `EasilithSettingsWindow`)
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
    ToggleCursorEdgeSmoothing,
    BindHotkey(usize),
    ToggleChordsEnabled,
    BindChordPrefix,
    SelectChordTimeout(usize),
    BindChordKey(usize),
    AltTabDropdownToggle,
    AltTabOption(usize),
    ToggleWindowMemoryRestoreOnWake,
    ClearWindowHistory,
    HoverExclusionRow(usize),
    RemoveExclusion(usize),
    AddRunningExclusion(usize),
    RefreshRunningExes,
    ToggleScreenshotsClipboard,
    SelectScreenshotAutoQrMode(usize),
    SelectScreenshotPreview(usize),
    SelectScreenshotDelay(usize),
    SelectScreenshotFormat(usize),
    SelectScreenshotQuality(usize),
    SelectScreenshotCompression(usize),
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
    ToggleViewerGpuAccel,
    SelectViewerWheelMode(usize),
    ToggleWindowsImageAssoc,
    OpenWindowsDefaultApps,
    ToggleViewerShortcut(ShortcutLocation),
    OpenImageFileInViewer,
    ToggleLauncherRecent,
    ToggleLauncherGitignore,
    SelectLauncherMaxResults(usize),
    SelectLauncherTab(usize),
    AddLauncherFolder,
    HoverLauncherFolderRow(usize),
    RemoveLauncherFolder(usize),
    AddLauncherExcludedFolder,
    HoverLauncherExcludedFolderRow(usize),
    RemoveLauncherExcludedFolder(usize),
    FocusLauncherPatternInput,
    AddLauncherPattern,
    HoverLauncherPatternRow(usize),
    RemoveLauncherPattern(usize),
    ClearLauncherPatterns,
    RebuildLauncherIndex,
    FocusLauncherAliasField(LauncherAliasField),
    SelectLauncherAliasKind(usize),
    SaveLauncherAlias,
    CancelLauncherAliasEdit,
    FocusLauncherAliasFilter,
    ClearLauncherAliasFilter,
    EditLauncherAlias(usize),
    EditLauncherAliasBtn(usize),
    RemoveLauncherAlias(usize),
    SelectEditorCutTransparent(bool),
    ToggleEditorCheckerboard,
    ToggleEditorGpuAccel,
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
    HoverProfileRow(usize),
    ToggleProfileRule { idx: usize, rule: u8 },
    DeleteProfile(usize),
    AddRunningProfile(usize),
    RefreshProfileRunningExes,
    SelectClipboardMaxItems(usize),
    SelectClipboardTtl(usize),
    ClearClipboardHistory,
    ToggleProcessKillerToast,
    HoverPkProtectedRow(usize),
    RemovePkProtected(usize),
    AddPkRunningProtected(usize),
    RefreshPkRunningExes,
    LaunchProcessKillerPicker,
    FocusRunningExeFilter,
    ClearRunningExeFilter,
    InnerListScrollbar(InnerListId),
    ResetModule,
}

impl ModuleHitTarget {
    /// Passive hover-only targets that highlight a list row without a click action or hand cursor.
    #[inline]
    pub(super) fn is_passive_hover(self) -> bool {
        matches!(
            self,
            Self::HoverExclusionRow(_)
                | Self::HoverLauncherFolderRow(_)
                | Self::HoverLauncherExcludedFolderRow(_)
                | Self::HoverLauncherPatternRow(_)
                | Self::HoverProfileRow(_)
                | Self::HoverPkProtectedRow(_)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LauncherListTab {
    IncludedFolders,
    ExcludedFolders,
    ExcludedPatterns,
}

impl LauncherListTab {
    pub(super) fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::ExcludedFolders,
            2 => Self::ExcludedPatterns,
            _ => Self::IncludedFolders,
        }
    }

    pub(super) fn index(self) -> usize {
        match self {
            Self::IncludedFolders => 0,
            Self::ExcludedFolders => 1,
            Self::ExcludedPatterns => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LauncherAliasField {
    Name,
    Value,
    Description,
}

impl LauncherAliasField {
    pub(super) fn cycle(self, reverse: bool) -> Self {
        match (self, reverse) {
            (Self::Name, false) | (Self::Description, true) => Self::Value,
            (Self::Value, false) | (Self::Name, true) => Self::Description,
            (Self::Description, false) | (Self::Value, true) => Self::Name,
        }
    }
}

pub(super) struct InlineModuleView {
    pub(super) module: ModuleId,
    pub(super) layout: ModuleWindowLayout,
    pub(super) scroll_y: i32,
    pub(super) hovered: Option<ModuleHitTarget>,
    pub(super) pressed: Option<ModuleHitTarget>,
    pub(super) dragging_inner_scrollbar: Option<InnerListId>,
    pub(super) alt_tab_dropdown_open: bool,
    pub(super) taskbar_monitor_dropdown_open: bool,
    pub(super) list_exclusions: VirtualListState,
    pub(super) list_pk_protected: VirtualListState,
    pub(super) list_profiles: VirtualListState,
    pub(super) list_running_windows: VirtualListState,
    pub(super) running_avail_total: usize,
    pub(super) running_filtered: Vec<String>,
    pub(super) running_filter: String,
    pub(super) running_filter_focused: bool,
    pub(super) launcher_tab: LauncherListTab,
    pub(super) list_launcher_folders: VirtualListState,
    pub(super) list_launcher_excluded_folders: VirtualListState,
    pub(super) list_launcher_patterns: VirtualListState,
    pub(super) launcher_pattern_input: String,
    pub(super) launcher_pattern_focused: bool,
    pub(super) list_launcher_aliases: VirtualListState,
    pub(super) launcher_alias_filter: String,
    pub(super) launcher_alias_filter_focused: bool,
    pub(super) launcher_alias_filtered: Vec<usize>,
    pub(super) launcher_alias_name: String,
    pub(super) launcher_alias_value: String,
    pub(super) launcher_alias_desc: String,
    pub(super) launcher_alias_kind: crate::config::LauncherAliasKind,
    pub(super) launcher_alias_field: Option<LauncherAliasField>,
    pub(super) launcher_alias_editing: Option<usize>,
    pub(super) module_icon_rgba: Vec<u8>,
    pub(super) module_icon_size: i32,
}

fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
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

impl Drop for InlineModuleView {
    fn drop(&mut self) {
        self.running_filter.clear();
        self.running_filtered.clear();
        self.running_filtered.shrink_to_fit();
        self.launcher_pattern_input.clear();
        self.launcher_alias_filter.clear();
        self.launcher_alias_filtered.clear();
        self.clear_launcher_alias_form();
    }
}

impl InlineModuleView {
    pub(super) fn new(module: ModuleId, dpi: i32) -> Self {
        let layout = ModuleWindowLayout::new(module, dpi);
        let row_stride = layout.scale(LIST_ROW_STRIDE).max(1);
        let row_inner_h = layout.scale(LIST_ROW_INNER_H).max(1);
        let profile_stride = layout.scale(PROFILE_ROW_STRIDE).max(1);

        let list_exclusions = VirtualListState::new(
            layout.winmem_exclusions_list,
            row_stride,
            row_inner_h,
            MODULE_EXCLUSIONS_VISIBLE_ROWS,
            dpi,
        );
        let list_pk_protected = VirtualListState::new(
            layout.pk_protected_list,
            row_stride,
            row_inner_h,
            MODULE_EXCLUSIONS_VISIBLE_ROWS,
            dpi,
        );
        let list_profiles = VirtualListState::new(
            layout.profiles_list,
            profile_stride,
            row_inner_h,
            APP_PROFILES_VISIBLE_ROWS,
            dpi,
        );
        let list_launcher_folders = VirtualListState::new(
            layout.launcher_folders_list,
            row_stride,
            row_inner_h,
            LAUNCHER_LIST_VISIBLE_ROWS,
            dpi,
        );
        let list_launcher_excluded_folders = VirtualListState::new(
            layout.launcher_folders_list,
            row_stride,
            row_inner_h,
            LAUNCHER_LIST_VISIBLE_ROWS,
            dpi,
        );
        let list_launcher_patterns = VirtualListState::new(
            layout.launcher_folders_list,
            row_stride,
            row_inner_h,
            LAUNCHER_LIST_VISIBLE_ROWS,
            dpi,
        );
        let list_launcher_aliases = VirtualListState::new(
            layout.launcher_aliases_list,
            row_stride,
            row_inner_h,
            LAUNCHER_ALIASES_VISIBLE_ROWS,
            dpi,
        );

        let running_stride = layout.scale(RUNNING_EXE_ROW_STRIDE).max(1);
        let list_running_windows = VirtualListState::new(
            layout.running_windows_list,
            running_stride,
            row_inner_h,
            RUNNING_EXE_VISIBLE_ROWS,
            dpi,
        );

        let icon_kind = match module {
            ModuleId::ImageEditor => Some(AppIconKind::Editor),
            ModuleId::ImageViewer => Some(AppIconKind::Viewer),
            _ => None,
        };
        let (module_icon_rgba, module_icon_size) = if let Some(kind) = icon_kind {
            let sz = layout.scale(16).max(16);
            (render_rgba_for(kind, sz as u32), sz)
        } else {
            (Vec::new(), 0)
        };
        Self {
            module,
            layout,
            scroll_y: 0,
            hovered: None,
            pressed: None,
            dragging_inner_scrollbar: None,
            alt_tab_dropdown_open: false,
            taskbar_monitor_dropdown_open: false,
            list_exclusions,
            list_pk_protected,
            list_profiles,
            list_running_windows,
            running_avail_total: 0,
            running_filtered: Vec::new(),
            running_filter: String::new(),
            running_filter_focused: false,
            launcher_tab: LauncherListTab::IncludedFolders,
            list_launcher_folders,
            list_launcher_excluded_folders,
            list_launcher_patterns,
            launcher_pattern_input: String::new(),
            launcher_pattern_focused: false,
            list_launcher_aliases,
            launcher_alias_filter: String::new(),
            launcher_alias_filter_focused: false,
            launcher_alias_filtered: Vec::new(),
            launcher_alias_name: String::new(),
            launcher_alias_value: String::new(),
            launcher_alias_desc: String::new(),
            launcher_alias_kind: crate::config::LauncherAliasKind::Auto,
            launcher_alias_field: None,
            launcher_alias_editing: None,
            module_icon_rgba,
            module_icon_size,
        }
    }

    /// Synchronizes cached virtual list metrics with the current `core` dataset.
    /// Called strictly on page entry, IPC config/profile updates, and list mutations.
    pub(super) fn sync_lists(&mut self, core: &SharedSettingsCore) {
        match self.module {
            ModuleId::WindowMemory => {
                self.list_exclusions
                    .recalculate(core.draft_cfg.window_memory_exclusions.len());
                self.rebuild_running_windows(core, false);
            }
            ModuleId::ProcessKiller => {
                self.list_pk_protected
                    .recalculate(core.draft_cfg.process_killer_protected_exes.len());
                self.rebuild_running_windows(core, false);
            }
            ModuleId::AppProfiles => {
                self.list_profiles.recalculate(core.app_profiles.len());
                self.rebuild_running_windows(core, false);
            }
            ModuleId::Launcher => {
                self.list_launcher_folders
                    .recalculate(core.draft_cfg.launcher_folders.len());
                self.list_launcher_excluded_folders
                    .recalculate(core.draft_cfg.launcher_excluded_folders.len());
                self.list_launcher_patterns
                    .recalculate(core.draft_cfg.launcher_excluded_patterns.len());
                if self
                    .launcher_alias_editing
                    .is_some_and(|i| i >= core.draft_cfg.launcher_aliases.len())
                {
                    self.launcher_alias_editing = None;
                }
                self.rebuild_alias_filter(&core.draft_cfg.launcher_aliases, false);
            }
            _ => {}
        }
    }

    #[inline]
    pub(super) fn running_filter_visible(&self) -> bool {
        self.running_avail_total > RUNNING_EXE_FILTER_THRESHOLD
    }

    #[inline]
    pub(super) fn running_filter_active(&self) -> bool {
        !self.running_filter.trim().is_empty()
    }

    /// Recomputes cached available open windows (excluding already-added items and applying any
    /// active process-name filter) and updates `list_running_windows` 2-column row metrics.
    pub(super) fn rebuild_running_windows(
        &mut self,
        core: &SharedSettingsCore,
        reset_scroll: bool,
    ) {
        self.running_filtered.clear();
        let mut avail_total = 0usize;
        let query = self.running_filter.trim();
        let q_lower = if query.is_empty() {
            String::new()
        } else {
            query.to_lowercase()
        };

        let is_eligible = |exe: &str| -> bool {
            match self.module {
                ModuleId::WindowMemory => !core
                    .draft_cfg
                    .window_memory_exclusions
                    .iter()
                    .any(|ex| ex.eq_ignore_ascii_case(exe)),
                ModuleId::AppProfiles => !core
                    .app_profiles
                    .iter()
                    .any(|p| p.exe_name.eq_ignore_ascii_case(exe)),
                ModuleId::ProcessKiller => {
                    !crate::process_killer::is_builtin_protected_exe(exe)
                        && !core
                            .draft_cfg
                            .process_killer_protected_exes
                            .iter()
                            .any(|ex| ex.eq_ignore_ascii_case(exe))
                }
                _ => false,
            }
        };

        if matches!(
            self.module,
            ModuleId::WindowMemory | ModuleId::AppProfiles | ModuleId::ProcessKiller
        ) {
            for exe in &core.running_exes {
                if !is_eligible(exe) {
                    continue;
                }
                avail_total += 1;
                self.running_filtered.push(exe.clone());
            }
        }

        self.running_avail_total = avail_total;
        if avail_total <= RUNNING_EXE_FILTER_THRESHOLD {
            self.running_filter.clear();
            self.running_filter_focused = false;
        } else if !q_lower.is_empty() {
            self.running_filtered
                .retain(|exe| contains_ci(exe, &q_lower));
        }

        if reset_scroll {
            self.list_running_windows.reset_scroll();
        }
        let row_count = self.running_filtered.len().div_ceil(2);
        self.list_running_windows.recalculate(row_count);
    }

    #[inline]
    pub(super) fn inner_list_mut(&mut self, id: InnerListId) -> &mut VirtualListState {
        match id {
            InnerListId::WindowMemoryExclusions => &mut self.list_exclusions,
            InnerListId::ProcessKillerProtected => &mut self.list_pk_protected,
            InnerListId::AppProfiles => &mut self.list_profiles,
            InnerListId::LauncherIncludedFolders => &mut self.list_launcher_folders,
            InnerListId::LauncherExcludedFolders => &mut self.list_launcher_excluded_folders,
            InnerListId::LauncherExcludedPatterns => &mut self.list_launcher_patterns,
            InnerListId::LauncherAliases => &mut self.list_launcher_aliases,
            InnerListId::RunningWindows => &mut self.list_running_windows,
        }
    }

    pub(super) fn begin_inner_scrollbar_drag(
        &mut self,
        id: InnerListId,
        uy: i32,
    ) -> Option<(i32, bool)> {
        self.inner_list_mut(id).begin_drag(uy)
    }

    pub(super) fn update_inner_scrollbar_drag(
        &mut self,
        id: InnerListId,
        uy: i32,
        drag_offset: i32,
    ) -> bool {
        self.inner_list_mut(id).update_drag(uy, drag_offset)
    }

    #[inline]
    pub(super) fn alias_filter_visible(&self, total_aliases: usize) -> bool {
        total_aliases > LAUNCHER_ALIAS_FILTER_THRESHOLD
    }

    #[inline]
    pub(super) fn alias_filter_active(&self) -> bool {
        !self.launcher_alias_filter.trim().is_empty()
    }

    #[inline]
    pub(super) fn alias_real_index(&self, display_idx: usize) -> Option<usize> {
        if self.alias_filter_active() {
            self.launcher_alias_filtered.get(display_idx).copied()
        } else {
            Some(display_idx)
        }
    }

    /// Recomputes filtered alias indices and updates `list_launcher_aliases` geometry.
    pub(super) fn rebuild_alias_filter(
        &mut self,
        aliases: &[crate::config::LauncherAlias],
        reset_scroll: bool,
    ) {
        if !self.alias_filter_visible(aliases.len()) {
            self.launcher_alias_filter.clear();
            self.launcher_alias_filter_focused = false;
            self.launcher_alias_filtered.clear();
            if reset_scroll {
                self.list_launcher_aliases.reset_scroll();
            }
            self.list_launcher_aliases.recalculate(aliases.len());
            return;
        }
        let query = self.launcher_alias_filter.trim();
        if query.is_empty() {
            self.launcher_alias_filtered.clear();
            if reset_scroll {
                self.list_launcher_aliases.reset_scroll();
            }
            self.list_launcher_aliases.recalculate(aliases.len());
            return;
        }
        let q_lower = query.to_lowercase();
        self.launcher_alias_filtered.clear();
        for (idx, alias) in aliases.iter().enumerate() {
            if contains_ci(&alias.name, &q_lower)
                || contains_ci(&alias.value, &q_lower)
                || contains_ci(&alias.description, &q_lower)
            {
                self.launcher_alias_filtered.push(idx);
            }
        }
        if reset_scroll {
            self.list_launcher_aliases.reset_scroll();
        }
        let count = self.launcher_alias_filtered.len();
        self.list_launcher_aliases.recalculate(count);
    }

    pub(super) fn clear_alias_filter(&mut self, aliases: &[crate::config::LauncherAlias]) {
        self.launcher_alias_filter.clear();
        self.rebuild_alias_filter(aliases, true);
    }

    /// Parses and adds comma/semicolon/whitespace-separated exclusion patterns from the inline
    /// text input box into `core.draft_cfg.launcher_excluded_patterns` with instant-apply.
    pub(super) fn commit_launcher_pattern_input(&mut self, core: &mut SharedSettingsCore) {
        pages::launcher::commit_pattern_input(self, core);
    }

    pub(super) fn commit_launcher_alias(&mut self, core: &mut SharedSettingsCore) {
        pages::launcher::commit_alias_form(self, core);
    }

    pub(super) fn clear_launcher_alias_form(&mut self) {
        self.launcher_alias_name.clear();
        self.launcher_alias_value.clear();
        self.launcher_alias_desc.clear();
        self.launcher_alias_kind = crate::config::LauncherAliasKind::Auto;
        self.launcher_alias_editing = None;
    }

    pub(super) fn active_alias_input_mut(&mut self) -> Option<(&mut String, usize)> {
        match self.launcher_alias_field? {
            LauncherAliasField::Name => Some((
                &mut self.launcher_alias_name,
                crate::config::MAX_LAUNCHER_ALIAS_NAME_CHARS,
            )),
            LauncherAliasField::Value => Some((
                &mut self.launcher_alias_value,
                crate::config::MAX_LAUNCHER_ALIAS_VALUE_CHARS + 256,
            )),
            LauncherAliasField::Description => Some((
                &mut self.launcher_alias_desc,
                crate::config::MAX_LAUNCHER_ALIAS_DESC_CHARS,
            )),
        }
    }

    pub(super) fn apply_dpi(&mut self, new_dpi: i32) {
        self.layout = ModuleWindowLayout::new(self.module, new_dpi);
        let row_stride = self.layout.scale(LIST_ROW_STRIDE).max(1);
        let row_inner_h = self.layout.scale(LIST_ROW_INNER_H).max(1);
        let profile_stride = self.layout.scale(PROFILE_ROW_STRIDE).max(1);
        self.list_exclusions.reconfigure_geometry(
            self.layout.winmem_exclusions_list,
            row_stride,
            row_inner_h,
            MODULE_EXCLUSIONS_VISIBLE_ROWS,
            new_dpi,
        );
        self.list_pk_protected.reconfigure_geometry(
            self.layout.pk_protected_list,
            row_stride,
            row_inner_h,
            MODULE_EXCLUSIONS_VISIBLE_ROWS,
            new_dpi,
        );
        self.list_profiles.reconfigure_geometry(
            self.layout.profiles_list,
            profile_stride,
            row_inner_h,
            APP_PROFILES_VISIBLE_ROWS,
            new_dpi,
        );
        self.list_launcher_folders.reconfigure_geometry(
            self.layout.launcher_folders_list,
            row_stride,
            row_inner_h,
            LAUNCHER_LIST_VISIBLE_ROWS,
            new_dpi,
        );
        self.list_launcher_excluded_folders.reconfigure_geometry(
            self.layout.launcher_folders_list,
            row_stride,
            row_inner_h,
            LAUNCHER_LIST_VISIBLE_ROWS,
            new_dpi,
        );
        self.list_launcher_patterns.reconfigure_geometry(
            self.layout.launcher_folders_list,
            row_stride,
            row_inner_h,
            LAUNCHER_LIST_VISIBLE_ROWS,
            new_dpi,
        );
        let running_stride = self.layout.scale(RUNNING_EXE_ROW_STRIDE).max(1);
        self.list_launcher_aliases.reconfigure_geometry(
            self.layout.launcher_aliases_list,
            row_stride,
            row_inner_h,
            LAUNCHER_ALIASES_VISIBLE_ROWS,
            new_dpi,
        );
        self.list_running_windows.reconfigure_geometry(
            self.layout.running_windows_list,
            running_stride,
            row_inner_h,
            RUNNING_EXE_VISIBLE_ROWS,
            new_dpi,
        );
        let icon_kind = match self.module {
            ModuleId::ImageEditor => Some(AppIconKind::Editor),
            ModuleId::ImageViewer => Some(AppIconKind::Viewer),
            _ => None,
        };
        if let Some(kind) = icon_kind {
            let sz = self.layout.scale(16).max(16);
            if self.module_icon_size != sz || self.module_icon_rgba.is_empty() {
                self.module_icon_size = sz;
                self.module_icon_rgba = render_rgba_for(kind, sz as u32);
            }
        }
        self.hovered = None;
        self.pressed = None;
        self.dragging_inner_scrollbar = None;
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
            return pages::alt_tab::hit_test_dropdown(self, core, x, y);
        }

        if self.module == ModuleId::SecondaryTaskbar && self.taskbar_monitor_dropdown_open {
            return pages::secondary_taskbar::hit_test_dropdown(self, core, x, y);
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

        let module_hit = match self.module {
            ModuleId::TitlebarGestures => pages::titlebar_gestures::hit_test(self, x, y),
            ModuleId::Hotkeys => pages::hotkeys::hit_test(self, x, y),
            ModuleId::FreeCursor => pages::free_cursor::hit_test(self, x, y),
            ModuleId::AltTab => pages::alt_tab::hit_test(self, x, y),
            ModuleId::WindowMemory => pages::window_memory::hit_test(self, x, y),
            ModuleId::Screenshots => pages::screenshots::hit_test(self, core, x, y),
            ModuleId::SecondaryTaskbar => pages::secondary_taskbar::hit_test(self, x, y),
            ModuleId::ImageViewer => pages::image_viewer::hit_test(self, x, y),
            ModuleId::Launcher => pages::launcher::hit_test(self, core, x, y),
            ModuleId::ImageEditor => pages::image_editor::hit_test(self, core, x, y),
            ModuleId::WindowSnap => pages::window_snap::hit_test(self, x, y),
            ModuleId::AppProfiles => pages::app_profiles::hit_test(self, x, y),
            ModuleId::ClipboardHistory => pages::clipboard_history::hit_test(self, x, y),
            ModuleId::ProcessKiller => pages::process_killer::hit_test(self, core, x, y),
        };
        if module_hit.is_some() {
            return module_hit;
        }

        if pt_in_rect(lay.btn_reset, x, y) {
            return Some(ModuleHitTarget::ResetModule);
        }
        None
    }

    pub(super) fn tooltip_at(
        &self,
        core: &SharedSettingsCore,
        shell: &ShellLayout,
        x: i32,
        y: i32,
    ) -> Option<(&'static str, RECT)> {
        if self.has_open_dropdown() || y <= shell.header_divider_y {
            return None;
        }
        let y = y + self.scroll_y;
        match self.module {
            ModuleId::TitlebarGestures => pages::titlebar_gestures::tooltip_at(self, x, y),
            ModuleId::FreeCursor => pages::free_cursor::tooltip_at(self, x, y),
            ModuleId::WindowMemory => pages::window_memory::tooltip_at(self, x, y),
            ModuleId::Screenshots => pages::screenshots::tooltip_at(self, x, y),
            ModuleId::Hotkeys => pages::hotkeys::tooltip_at(self, x, y),
            ModuleId::AltTab => None,
            ModuleId::SecondaryTaskbar => pages::secondary_taskbar::tooltip_at(self, x, y),
            ModuleId::ImageViewer => pages::image_viewer::tooltip_at(self, x, y),
            ModuleId::Launcher => pages::launcher::tooltip_at(self, x, y),
            ModuleId::ImageEditor => pages::image_editor::tooltip_at(self, x, y),
            ModuleId::WindowSnap => pages::window_snap::tooltip_at(self, x, y),
            ModuleId::AppProfiles => pages::app_profiles::tooltip_at(self, core, x, y),
            ModuleId::ClipboardHistory => pages::clipboard_history::tooltip_at(self, x, y),
            ModuleId::ProcessKiller => pages::process_killer::tooltip_at(self, x, y),
        }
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
        let (sx, sy) = crate::ui_common::unpack_lparam_coords(lparam);
        let mut pt = POINT { x: sx, y: sy };
        if !ScreenToClient(hwnd, &mut pt).as_bool() {
            return false;
        }
        let ux = pt.x;
        let uy = pt.y + self.scroll_y;

        match self.module {
            ModuleId::WindowMemory => pages::window_memory::handle_wheel(self, delta, ux, uy),
            ModuleId::ProcessKiller => pages::process_killer::handle_wheel(self, delta, ux, uy),
            ModuleId::AppProfiles => pages::app_profiles::handle_wheel(self, delta, ux, uy),
            ModuleId::Launcher => pages::launcher::handle_wheel(self, delta, ux, uy),
            ModuleId::SecondaryTaskbar => {
                pages::secondary_taskbar::handle_wheel(self, core, delta, ux, uy)
            }
            _ => false,
        }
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
            ModuleHitTarget::FocusLauncherAliasField(_)
                | ModuleHitTarget::SelectLauncherAliasKind(_)
                | ModuleHitTarget::SaveLauncherAlias
                | ModuleHitTarget::CancelLauncherAliasEdit
                | ModuleHitTarget::EditLauncherAlias(_)
                | ModuleHitTarget::EditLauncherAliasBtn(_)
        ) {
            self.launcher_alias_field = None;
        }
        if !matches!(
            target,
            ModuleHitTarget::FocusLauncherAliasFilter | ModuleHitTarget::ClearLauncherAliasFilter
        ) {
            self.launcher_alias_filter_focused = false;
        }
        if !matches!(
            target,
            ModuleHitTarget::FocusRunningExeFilter | ModuleHitTarget::ClearRunningExeFilter
        ) {
            self.running_filter_focused = false;
        }
        if !matches!(
            target,
            ModuleHitTarget::BindTransfer
                | ModuleHitTarget::BindOpacityUp
                | ModuleHitTarget::BindOpacityDown
                | ModuleHitTarget::BindHotkey(_)
                | ModuleHitTarget::BindChordPrefix
                | ModuleHitTarget::BindChordKey(_)
        ) {
            core.cancel_capture();
        }

        match target {
            ModuleHitTarget::ToggleModuleEnable => {
                core.toggle_module(self.module);
                core.apply_config_immediately("Применение...", None);
                return;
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
                return;
            }
            ModuleHitTarget::BindChordPrefix => {
                core.begin_capture(
                    CaptureTarget::ChordPrefix,
                    InputCaptureKind::Hotkey,
                    "Нажмите префиксную комбинацию для аккордов (Esc — отмена)".to_string(),
                );
                return;
            }
            ModuleHitTarget::BindChordKey(idx) => {
                if let Some(&action) = CommandAction::ALL.get(idx) {
                    core.begin_capture(
                        CaptureTarget::ChordKey(idx),
                        InputCaptureKind::Hotkey,
                        format!(
                            "Нажмите клавишу аккорда для «{}» (Del — снять, Esc — отмена)",
                            action.display_name()
                        ),
                    );
                }
                return;
            }
            ModuleHitTarget::ResetModule => {
                self.alt_tab_dropdown_open = false;
                self.taskbar_monitor_dropdown_open = false;
                self.list_exclusions.reset_scroll();
                self.list_pk_protected.reset_scroll();
                self.list_profiles.reset_scroll();
                self.launcher_tab = LauncherListTab::IncludedFolders;
                self.list_launcher_folders.reset_scroll();
                self.list_launcher_excluded_folders.reset_scroll();
                self.list_launcher_patterns.reset_scroll();
                self.launcher_pattern_input.clear();
                self.launcher_pattern_focused = false;
                self.list_launcher_aliases.reset_scroll();
                self.launcher_alias_filter.clear();
                self.launcher_alias_filter_focused = false;
                self.launcher_alias_filtered.clear();
                self.list_running_windows.reset_scroll();
                self.running_filter.clear();
                self.running_filter_focused = false;
                self.running_filtered.clear();
                self.running_avail_total = 0;
                self.launcher_alias_field = None;
                self.clear_launcher_alias_form();
                core.reset_module_to_default(self.module);
                self.sync_lists(core);
                core.apply_config_immediately(
                    "Сброс...",
                    Some(format!(
                        "Параметры «{}» сброшены к значениям по умолчанию.",
                        self.module.display_name()
                    )),
                );
                return;
            }
            _ => {}
        }

        let handled = pages::titlebar_gestures::handle_click(core, target)
            || pages::hotkeys::handle_click(core, target)
            || pages::free_cursor::handle_click(core, target)
            || pages::alt_tab::handle_click(self, core, target)
            || pages::window_memory::handle_click(self, core, target)
            || pages::screenshots::handle_click(core, target)
            || pages::secondary_taskbar::handle_click(self, core, target)
            || pages::image_viewer::handle_click(core, target)
            || pages::launcher::handle_click(self, core, target)
            || pages::image_editor::handle_click(core, target)
            || pages::window_snap::handle_click(core, target)
            || pages::app_profiles::handle_click(self, core, target)
            || pages::clipboard_history::handle_click(core, target)
            || pages::process_killer::handle_click(self, core, target);
        let _ = handled;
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
            pages::titlebar_gestures::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::Hotkeys => {
            pages::hotkeys::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::FreeCursor => {
            pages::free_cursor::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::AltTab => {
            pages::alt_tab::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::WindowMemory => {
            pages::window_memory::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::Screenshots => {
            pages::screenshots::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::SecondaryTaskbar => {
            pages::secondary_taskbar::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::ImageViewer => {
            pages::image_viewer::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::Launcher => {
            pages::launcher::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::ImageEditor => {
            pages::image_editor::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::WindowSnap => {
            pages::window_snap::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::AppProfiles => {
            pages::app_profiles::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::ClipboardHistory => {
            pages::clipboard_history::draw_shapes(canvas, view, core, border_w);
        }
        ModuleId::ProcessKiller => {
            pages::process_killer::draw_shapes(canvas, view, core, border_w);
        }
    }

    // Footer reset button (quiet secondary style inside scroll flow with increased top spacing)
    draw_subtle_button_shape(
        canvas,
        sr(lay.btn_reset),
        sf(4.0),
        border_w,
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
        if !view.module_icon_rgba.is_empty() && view.module_icon_size > 0 {
            let ix = btn.left + s(16) - view.module_icon_size / 2;
            let iy = (btn.top + btn.bottom - view.module_icon_size) / 2;
            canvas.draw_rgba_alpha(
                ix,
                iy,
                view.module_icon_size,
                view.module_icon_size,
                &view.module_icon_rgba,
                if ed_on { 1.0 } else { 0.42 },
            );
        }
    }

    // Footer "Запустить прицел" launcher button for Process Killer module
    if view.module == ModuleId::ProcessKiller {
        let btn = sr(lay.btn_pk_launch_picker);
        let pk_on = core.draft_cfg.enable_process_killer_module;
        let pk_hov = pk_on && view.hovered == Some(ModuleHitTarget::LaunchProcessKillerPicker);
        let pk_prs = pk_on && view.pressed == Some(ModuleHitTarget::LaunchProcessKillerPicker);
        draw_action_button_shape(
            canvas,
            btn,
            sf(4.0),
            border_w,
            false,
            pk_hov,
            pk_prs,
        );
    }
}

/// Draws scrollable ClearType text for the active inline module page (shifted by `-view.scroll_y`).
pub(super) unsafe fn draw_inline_module_content_text(
    mem_dc: HDC,
    view: &InlineModuleView,
    fonts: &UiFonts,
    core: &SharedSettingsCore,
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
        ModuleId::TitlebarGestures => pages::titlebar_gestures::draw_text(mem_dc, view, fonts, core),
        ModuleId::Hotkeys => pages::hotkeys::draw_text(mem_dc, view, fonts, core),
        ModuleId::FreeCursor => pages::free_cursor::draw_text(mem_dc, view, fonts, core),
        ModuleId::AltTab => pages::alt_tab::draw_text(mem_dc, view, fonts, core),
        ModuleId::WindowMemory => pages::window_memory::draw_text(mem_dc, view, fonts, core),
        ModuleId::Screenshots => pages::screenshots::draw_text(mem_dc, view, fonts, core),
        ModuleId::SecondaryTaskbar => {
            pages::secondary_taskbar::draw_text(mem_dc, view, fonts, core);
        }
        ModuleId::ImageViewer => {
            pages::image_viewer::draw_text(mem_dc, view, fonts, core);
        }
        ModuleId::Launcher => {
            pages::launcher::draw_text(mem_dc, view, fonts, core);
        }
        ModuleId::ImageEditor => {
            pages::image_editor::draw_text(mem_dc, view, fonts, core);
        }
        ModuleId::WindowSnap => {
            pages::window_snap::draw_text(mem_dc, view, fonts, core);
        }
        ModuleId::AppProfiles => pages::app_profiles::draw_text(mem_dc, view, fonts, core),
        ModuleId::ClipboardHistory => {
            pages::clipboard_history::draw_text(mem_dc, view, fonts, core);
        }
        ModuleId::ProcessKiller => pages::process_killer::draw_text(mem_dc, view, fonts, core),
    }

    // Footer button labels & transient feedback text
    draw_text_line(
        mem_dc,
        fonts.body,
        if view.hovered == Some(ModuleHitTarget::ResetModule) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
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
                left: btn.left + s(28),
                top: btn.top,
                right: btn.right - s(6),
                bottom: btn.bottom,
            },
            "Открыть редактор",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    if view.module == ModuleId::ProcessKiller {
        let btn = sr(lay.btn_pk_launch_picker);
        draw_text_line(
            mem_dc,
            fonts.body,
            if core.draft_cfg.enable_process_killer_module {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_DIM
            },
            btn,
            "Запустить прицел",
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
        let (_popup_rect, item_rects) = pages::alt_tab::draw_dropdown_shapes(
            canvas,
            view,
            core,
            selected_alt_tab_idx,
            border_w,
        );
        item_rects
    } else {
        let (_popup_rect, item_rects) = pages::secondary_taskbar::draw_dropdown_shapes(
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
        pages::alt_tab::draw_dropdown_text(
            mem_dc,
            view,
            fonts,
            core,
            &item_rects,
            selected_alt_tab_idx,
        );
    } else {
        pages::secondary_taskbar::draw_dropdown_text(
            mem_dc,
            view,
            fonts,
            core,
            &item_rects,
            selected_taskbar_mon_idx,
        );
    }
}
