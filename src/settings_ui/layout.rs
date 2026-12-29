use super::state::{ModuleCategory, ModuleId};
use crate::config::{
    ImageEditorLaunchMode, ImageViewerWheelMode, ScreenshotAutoQrMode, ScreenshotCompression,
    ScreenshotFolderMode, ScreenshotFormat, SnapModifier,
};
use crate::hotkeys::CommandAction;
use windows::Win32::Foundation::RECT;

// Unified two-column Settings window logical geometry (820 x 620)
pub(super) const WINDOW_LOGICAL_W: i32 = 820;
pub(super) const WINDOW_LOGICAL_H: i32 = 620;
pub(super) const SIDEBAR_LOGICAL_W: i32 = 216;
pub(super) const HEADER_LOGICAL_H: i32 = 64;

// Right workspace unified content frame:
// Cards: 240..796 (width 556), inner labels: 256, inner controls/right edge: 780
pub(super) const CONTENT_LEFT: i32 = 240;
pub(super) const CONTENT_RIGHT: i32 = 796;
pub(super) const CONTENT_W: i32 = CONTENT_RIGHT - CONTENT_LEFT; // 556
pub(super) const CARD_INNER_LEFT: i32 = 256;
pub(super) const CARD_INNER_RIGHT: i32 = 780;
pub(super) const MODULE_ROW_LEFT: i32 = 246;
pub(super) const MODULE_ROW_RIGHT: i32 = 790;
pub(super) const MODULE_ROW_H: i32 = 48;
pub(super) const MODULE_DOT_CX: i32 = 261;
pub(super) const MODULE_TEXT_LEFT: i32 = 274;
pub(super) const MODULE_TOGGLE_RIGHT: i32 = 760;
pub(super) const MODULE_CHEVRON_CX: i32 = 776;
pub(super) const CATEGORY_TOP_PAD: i32 = 14;
pub(super) const CATEGORY_BOTTOM_PAD: i32 = 14;
pub(super) const BOTTOM_SCROLL_PAD: i32 = 24;

pub(super) const CURSOR_INTERVAL_PRESETS: [u64; 4] = [8, 16, 32, 64];
pub(super) const SECONDARY_TASKBAR_ALPHA_PRESETS: [(u8, &str, &str); 5] = [
    (1, "0%", "Невидимая (1/255)"),
    (26, "10%", "Едва заметная (10%)"),
    (64, "25%", "Полупрозрачная (25%)"),
    (128, "50%", "Умеренная (50%)"),
    (191, "75%", "Заметная (75%)"),
];
pub(super) const SECONDARY_TASKBAR_DELAY_PRESETS: [(u32, &str); 4] = [
    (0, "0 мс"),
    (200, "200 мс"),
    (500, "500 мс"),
    (1000, "1 с"),
];
pub(super) const MODULE_EXCLUSIONS_VISIBLE_ROWS: usize = 5;
pub(super) const APP_PROFILES_VISIBLE_ROWS: usize = 5;
pub(super) const LAUNCHER_LIST_VISIBLE_ROWS: usize = 4;
pub(super) const LAUNCHER_ALIASES_VISIBLE_ROWS: usize = 7;
pub(super) const LAUNCHER_ALIAS_FILTER_THRESHOLD: usize = 8;
pub(super) const LIST_ROW_STRIDE: i32 = 30;
pub(super) const LIST_ROW_INNER_H: i32 = 28;
pub(super) const PROFILE_ROW_STRIDE: i32 = 32;
pub(super) const LAUNCHER_ALIAS_KIND_PRESETS: [(crate::config::LauncherAliasKind, &str); 5] = [
    (crate::config::LauncherAliasKind::Auto, "Авто"),
    (crate::config::LauncherAliasKind::Url, "URL"),
    (crate::config::LauncherAliasKind::Path, "Путь"),
    (crate::config::LauncherAliasKind::Command, "Команда"),
    (crate::config::LauncherAliasKind::Snippet, "Сниппет"),
];
pub(super) const LAUNCHER_MAX_RESULTS_PRESETS: [u8; 4] = [6, 7, 8, 10];
pub(super) const CLIPBOARD_MAX_ITEMS_PRESETS: [u16; 4] = [15, 25, 50, 100];
pub(super) const CLIPBOARD_TTL_PRESETS: [(u32, &str); 4] = [
    (15, "15 мин"),
    (60, "1 ч"),
    (240, "4 ч"),
    (1440, "24 ч"),
];
pub(super) const RUNNING_EXE_VISIBLE_ROWS: usize = 4;
pub(super) const RUNNING_EXE_ROW_STRIDE: i32 = 34;
pub(super) const RUNNING_EXE_FILTER_THRESHOLD: usize = 8;
pub(super) const ACTIVE_MODULE_COUNT: usize = 14;
pub(super) const SCREENSHOT_FORMAT_PRESETS: [ScreenshotFormat; ScreenshotFormat::ALL.len()] =
    ScreenshotFormat::ALL;
pub(super) const SCREENSHOT_FOLDER_MODE_PRESETS: [ScreenshotFolderMode; ScreenshotFolderMode::ALL.len()] =
    ScreenshotFolderMode::ALL;
pub(super) const SCREENSHOT_QUALITY_PRESETS: [u8; 5] = [75, 85, 90, 95, 100];
pub(super) const SCREENSHOT_COMPRESSION_PRESETS: [ScreenshotCompression;
    ScreenshotCompression::ALL.len()] = ScreenshotCompression::ALL;
pub(super) const SCREENSHOT_PREVIEW_PRESETS: [u8; 5] = [0, 3, 5, 8, 10];
pub(super) const SCREENSHOT_AUTO_QR_PRESETS: [ScreenshotAutoQrMode; ScreenshotAutoQrMode::ALL.len()] =
    ScreenshotAutoQrMode::ALL;
pub(super) const SCREENSHOT_DELAY_PRESETS: [u8; 3] = [0, 3, 5];
pub(super) const IMAGE_VIEWER_WHEEL_PRESETS: [ImageViewerWheelMode; ImageViewerWheelMode::ALL.len()] =
    ImageViewerWheelMode::ALL;
pub(super) const IMAGE_EDITOR_LAUNCH_MODE_PRESETS: [ImageEditorLaunchMode; ImageEditorLaunchMode::ALL.len()] =
    ImageEditorLaunchMode::ALL;
pub(super) const SNAP_DISTANCE_PRESETS: [u8; 5] = [6, 8, 10, 12, 16];
pub(super) const SNAP_MODIFIER_PRESETS: [SnapModifier; SnapModifier::ALL.len()] = SnapModifier::ALL;
pub(super) const CHORD_TIMEOUT_PRESETS: [(u32, &str); 4] = [
    (800, "0.8 с"),
    (1500, "1.5 с"),
    (2500, "2.5 с"),
    (4000, "4 с"),
];

pub(super) const HOTKEYS_GROUP_WINDOWS: [CommandAction; 7] = [
    CommandAction::MoveToNextMonitor,
    CommandAction::MoveToPrevMonitor,
    CommandAction::SwapMonitorWindows,
    CommandAction::ToggleAlwaysOnTop,
    CommandAction::ToggleBorderlessFullscreen,
    CommandAction::MinimizeToTray,
    CommandAction::CenterWindow,
];
pub(super) const HOTKEYS_GROUP_TILING: [CommandAction; 14] = [
    CommandAction::TileLeftHalf,
    CommandAction::TileRightHalf,
    CommandAction::TileTopHalf,
    CommandAction::TileBottomHalf,
    CommandAction::TileTopLeftQuarter,
    CommandAction::TileTopRightQuarter,
    CommandAction::TileBottomLeftQuarter,
    CommandAction::TileBottomRightQuarter,
    CommandAction::TileLeftThird,
    CommandAction::TileCenterThird,
    CommandAction::TileRightThird,
    CommandAction::TileLeftTwoThirds,
    CommandAction::TileRightTwoThirds,
    CommandAction::TileCyclePreset,
];
pub(super) const HOTKEYS_GROUP_CHORDS: [CommandAction; 12] = [
    CommandAction::ToggleAlwaysOnTop,
    CommandAction::ToggleBorderlessFullscreen,
    CommandAction::ToggleCompactBorderless,
    CommandAction::CenterWindow,
    CommandAction::MinimizeToTray,
    CommandAction::SwapMonitorWindows,
    CommandAction::MoveToNextMonitor,
    CommandAction::MoveToPrevMonitor,
    CommandAction::ToggleRollWindow,
    CommandAction::LowerWindow,
    CommandAction::MinimizeOtherWindows,
    CommandAction::TileCyclePreset,
];
pub(super) const HOTKEYS_GROUP_WINDOW_SNAP: [CommandAction; 5] = [
    CommandAction::OpenWindowActionMenu,
    CommandAction::ToggleRollWindow,
    CommandAction::ToggleCompactBorderless,
    CommandAction::LowerWindow,
    CommandAction::MinimizeOtherWindows,
];
pub(super) const HOTKEYS_GROUP_CURSOR: [CommandAction; 1] = [CommandAction::ToggleFreeCursor];
pub(super) const HOTKEYS_GROUP_SCREENSHOTS: [CommandAction; 9] = [
    CommandAction::CaptureRegion,
    CommandAction::CaptureScreen,
    CommandAction::CaptureActiveWindow,
    CommandAction::CapturePin,
    CommandAction::CaptureOcr,
    CommandAction::CaptureQr,
    CommandAction::CaptureScrolling,
    CommandAction::TogglePinClickThrough,
    CommandAction::OpenScreenshotHistory,
];
pub(super) const HOTKEYS_GROUP_LAUNCHER: [CommandAction; 1] = [CommandAction::ToggleLauncher];
pub(super) const HOTKEYS_GROUP_EDITOR: [CommandAction; 1] = [CommandAction::OpenImageEditor];
pub(super) const HOTKEYS_GROUP_PROCESS_KILLER: [CommandAction; 2] = [
    CommandAction::KillActiveProcess,
    CommandAction::KillProcessByClick,
];

#[inline]
pub(super) fn shift_rect_y(r: RECT, dy: i32) -> RECT {
    RECT {
        left: r.left,
        top: r.top + dy,
        right: r.right,
        bottom: r.bottom + dy,
    }
}

/// Persistent two-column shell geometry for `EasilithSettingsWindow` (820 x 620 logical px).
pub(super) struct ShellLayout {
    pub(super) client_w: i32,
    pub(super) client_h: i32,
    pub(super) dpi: i32,
    pub(super) sidebar_rect: RECT,
    pub(super) sidebar_divider_x: i32,
    pub(super) header_rect: RECT,
    pub(super) header_divider_y: i32,
    pub(super) viewport_rect: RECT,
    pub(super) category_viewport_bottom: i32,
    // Sidebar controls
    pub(super) search_box: RECT,
    pub(super) btn_search_clear: RECT,
    pub(super) nav_categories: [RECT; 4],
    pub(super) sidebar_bottom_divider_y: i32,
    pub(super) nav_system: RECT,
    // Right header optional controls
    pub(super) filter_well: RECT,
    pub(super) btn_filter_all: RECT,
    pub(super) btn_filter_active: RECT,
    pub(super) btn_header_clear_search: RECT,
    // Slim right-edge scrollbar track
    pub(super) scrollbar_track: RECT,
}

impl ShellLayout {
    pub(super) fn new(dpi: i32) -> Self {
        let dpi = dpi.max(96);
        let s = |px: i32| -> i32 { (px * dpi) / 96 };
        let rect = |x: i32, y: i32, w: i32, h: i32| RECT {
            left: s(x),
            top: s(y),
            right: s(x + w),
            bottom: s(y + h),
        };

        let mut nav_categories = [RECT::default(); 4];
        for (idx, slot) in nav_categories.iter_mut().enumerate() {
            let y = 100 + (idx as i32) * 38;
            *slot = rect(10, y, 196, 34);
        }

        Self {
            client_w: s(WINDOW_LOGICAL_W),
            client_h: s(WINDOW_LOGICAL_H),
            dpi,
            sidebar_rect: rect(0, 0, SIDEBAR_LOGICAL_W, WINDOW_LOGICAL_H),
            sidebar_divider_x: s(SIDEBAR_LOGICAL_W),
            header_rect: rect(
                SIDEBAR_LOGICAL_W + 1,
                0,
                WINDOW_LOGICAL_W - SIDEBAR_LOGICAL_W - 1,
                HEADER_LOGICAL_H,
            ),
            header_divider_y: s(HEADER_LOGICAL_H),
            viewport_rect: rect(
                SIDEBAR_LOGICAL_W + 1,
                HEADER_LOGICAL_H + 1,
                WINDOW_LOGICAL_W - SIDEBAR_LOGICAL_W - 1,
                WINDOW_LOGICAL_H - HEADER_LOGICAL_H - 1,
            ),
            category_viewport_bottom: s(WINDOW_LOGICAL_H - CATEGORY_BOTTOM_PAD),
            search_box: rect(12, 56, 192, 30),
            btn_search_clear: rect(180, 60, 22, 22),
            nav_categories,
            sidebar_bottom_divider_y: s(566),
            nav_system: rect(10, 576, 196, 34),
            filter_well: rect(630, 18, 166, 28),
            btn_filter_all: rect(633, 21, 74, 22),
            btn_filter_active: rect(709, 21, 84, 22),
            btn_header_clear_search: rect(688, 20, 108, 24),
            scrollbar_track: rect(806, HEADER_LOGICAL_H + 8, 6, WINDOW_LOGICAL_H - HEADER_LOGICAL_H - 16),
        }
    }

    #[inline]
    pub(super) fn scale(&self, px: i32) -> i32 {
        (px * self.dpi) / 96
    }

    #[inline]
    pub(super) fn scale_f32(&self, px: f32) -> f32 {
        (px * self.dpi as f32) / 96.0
    }

    #[inline]
    pub(super) fn viewport_height(&self) -> i32 {
        (self.viewport_rect.bottom - self.viewport_rect.top).max(1)
    }

    #[inline]
    pub(super) fn max_scroll(&self, content_h: i32) -> i32 {
        (content_h - self.viewport_height()).max(0)
    }

    pub(super) fn scrollbar_thumb_rect(&self, content_h: i32, scroll_y: i32) -> Option<RECT> {
        let vp_h = self.viewport_height();
        if content_h <= vp_h {
            return None;
        }
        let track = self.scrollbar_track;
        let track_h = (track.bottom - track.top).max(1);
        let min_thumb_h = self.scale(28).min(track_h);
        let thumb_h = ((vp_h as i64 * track_h as i64) / content_h as i64)
            .clamp(min_thumb_h as i64, track_h as i64) as i32;
        let max_scroll = (content_h - vp_h).max(1);
        let travel = (track_h - thumb_h).max(0);
        let thumb_top = track.top + ((scroll_y.clamp(0, max_scroll) as i64 * travel as i64) / max_scroll as i64) as i32;
        Some(RECT {
            left: track.left,
            top: thumb_top,
            right: track.right,
            bottom: thumb_top + thumb_h,
        })
    }

    pub(super) fn category_content_height(&self, row_count: usize) -> i32 {
        let card_h = if row_count == 0 {
            88
        } else {
            6 + (row_count as i32) * MODULE_ROW_H + 6
        };
        // Leave 16px blank space below the rounded card bottom (inside the 14px viewport mask clearance).
        self.scale(CATEGORY_TOP_PAD + card_h + 16)
    }

    pub(super) fn category_card_rect(&self, row_count: usize, scroll_y: i32) -> RECT {
        let top = self.scale(HEADER_LOGICAL_H + CATEGORY_TOP_PAD) - scroll_y;
        let h = if row_count == 0 {
            self.scale(88)
        } else {
            self.scale(6 + (row_count as i32) * MODULE_ROW_H + 6)
        };
        RECT {
            left: self.scale(CONTENT_LEFT),
            top,
            right: self.scale(CONTENT_RIGHT),
            bottom: top + h,
        }
    }

    pub(super) fn category_row_rect(&self, idx: usize, scroll_y: i32) -> RECT {
        let top = self.scale(HEADER_LOGICAL_H + CATEGORY_TOP_PAD + 6 + (idx as i32) * MODULE_ROW_H)
            - scroll_y;
        RECT {
            left: self.scale(MODULE_ROW_LEFT),
            top,
            right: self.scale(MODULE_ROW_RIGHT),
            bottom: top + self.scale(MODULE_ROW_H),
        }
    }

    pub(super) fn category_row_toggle_rect(&self, row: RECT) -> RECT {
        let track_w = self.scale(38);
        let track_h = self.scale(20);
        let track_right = self.scale(MODULE_TOGGLE_RIGHT);
        let track_left = track_right - track_w;
        let track_top = (row.top + row.bottom - track_h) / 2;
        let pad = self.scale(4);
        RECT {
            left: track_left - pad,
            top: track_top - pad,
            right: track_right + pad,
            bottom: track_top + track_h + pad,
        }
    }

    /// Strict hit-box around the colored status dot (vertically centered with the module title line).
    pub(super) fn category_row_dot_rect(&self, row: RECT) -> RECT {
        let cx = self.scale(MODULE_DOT_CX);
        let cy = row.top + self.scale(16);
        let r = self.scale(10);
        RECT {
            left: cx - r,
            top: cy - r,
            right: cx + r,
            bottom: cy + r,
        }
    }
}

/// Open-layout geometry for the `Система` section (created ONLY when `ActivePage::System` is active).
/// All rects are computed in client coordinates at `scroll_y == 0` and shifted by `-scroll_y` on draw.
pub(super) struct SystemPageLayout {
    pub(super) dpi: i32,
    pub(super) total_content_h: i32,
    // Card 1: Autostart
    pub(super) card_autostart: RECT,
    pub(super) row_autostart: RECT,
    // Card 2: Updates (GitHub Releases)
    pub(super) card_updates: RECT,
    pub(super) row_auto_updates: RECT,
    pub(super) btn_check_updates: RECT,
    pub(super) btn_install_update: RECT,
    pub(super) btn_skip_update: RECT,
    pub(super) link_release_notes: RECT,
    pub(super) progress_bar_updates: RECT,
    // Card 3: Shortcuts
    pub(super) card_shortcuts: RECT,
    pub(super) row_auto_shortcuts: RECT,
    pub(super) row_shortcut_start: RECT,
    pub(super) btn_shortcut_start: RECT,
    pub(super) row_shortcut_desktop: RECT,
    pub(super) btn_shortcut_desktop: RECT,
    // Card 4: Process Resources (always open)
    pub(super) card_resources: RECT,
    pub(super) summary_rows: [RECT; 3],
    // Card 5: Configuration (export / import / reset)
    pub(super) card_reset: RECT,
    pub(super) row_backup: RECT,
    pub(super) btn_export_config: RECT,
    pub(super) btn_import_config: RECT,
    pub(super) row_reset: RECT,
    pub(super) btn_reset_all: RECT,
    // Card 6: Hotkey audit
    pub(super) card_hotkeys_audit: RECT,
    // Card 7: In-memory diagnostic log viewer
    pub(super) card_diag: RECT,
    pub(super) btn_diag_refresh: RECT,
    pub(super) btn_diag_copy: RECT,
    pub(super) btn_diag_clear: RECT,
    // Card 8: About
    pub(super) card_about: RECT,
    pub(super) link_github: RECT,
    pub(super) link_email: RECT,
}

impl SystemPageLayout {
    pub(super) fn new(dpi: i32) -> Self {
        let dpi = dpi.max(96);
        let s = |px: i32| -> i32 { (px * dpi) / 96 };
        let rect = |x: i32, y: i32, w: i32, h: i32| RECT {
            left: s(x),
            top: s(y),
            right: s(x + w),
            bottom: s(y + h),
        };

        let summary_rows = [
            rect(MODULE_ROW_LEFT, 502, 544, 30),
            rect(MODULE_ROW_LEFT, 534, 544, 30),
            rect(MODULE_ROW_LEFT, 566, 544, 30),
        ];

        Self {
            dpi,
            total_content_h: s(1158 + BOTTOM_SCROLL_PAD - HEADER_LOGICAL_H),
            card_autostart: rect(CONTENT_LEFT, 100, CONTENT_W, 46),
            row_autostart: rect(MODULE_ROW_LEFT, 105, 544, 36),
            card_updates: rect(CONTENT_LEFT, 182, CONTENT_W, 108),
            row_auto_updates: rect(MODULE_ROW_LEFT, 187, 544, 36),
            btn_check_updates: rect(662, 237, 118, 26),
            btn_install_update: rect(662, 237, 118, 26),
            btn_skip_update: rect(544, 237, 110, 26),
            link_release_notes: rect(CARD_INNER_LEFT, 267, 150, 18),
            progress_bar_updates: rect(CARD_INNER_LEFT, 272, 524, 6),
            card_shortcuts: rect(CONTENT_LEFT, 326, CONTENT_W, 134),
            row_auto_shortcuts: rect(MODULE_ROW_LEFT, 332, 544, 38),
            row_shortcut_start: rect(MODULE_ROW_LEFT, 374, 544, 40),
            btn_shortcut_start: rect(662, 382, 118, 24),
            row_shortcut_desktop: rect(MODULE_ROW_LEFT, 418, 544, 40),
            btn_shortcut_desktop: rect(662, 426, 118, 24),
            card_resources: rect(CONTENT_LEFT, 496, CONTENT_W, 104),
            summary_rows,
            card_reset: rect(CONTENT_LEFT, 636, CONTENT_W, 102),
            row_backup: rect(MODULE_ROW_LEFT, 642, 544, 44),
            btn_export_config: rect(576, 651, 98, 26),
            btn_import_config: rect(682, 651, 98, 26),
            row_reset: rect(MODULE_ROW_LEFT, 690, 544, 44),
            btn_reset_all: rect(662, 699, 118, 26),
            card_hotkeys_audit: rect(CONTENT_LEFT, 774, CONTENT_W, 108),
            card_diag: rect(CONTENT_LEFT, 918, CONTENT_W, 148),
            btn_diag_refresh: rect(490, 925, 88, 24),
            btn_diag_copy: rect(586, 925, 96, 24),
            btn_diag_clear: rect(690, 925, 90, 24),
            card_about: rect(CONTENT_LEFT, 1102, CONTENT_W, 56),
            link_github: rect(668, 1118, 50, 24),
            link_email: rect(734, 1118, 46, 24),
        }
    }

    #[inline]
    pub(super) fn scale(&self, px: i32) -> i32 {
        (px * self.dpi) / 96
    }

    #[inline]
    pub(super) fn scale_f32(&self, px: f32) -> f32 {
        (px * self.dpi as f32) / 96.0
    }
}

/// Layout geometry for an inline module settings page rendered inside the right workspace
/// (`CONTENT_LEFT = 240 .. CONTENT_RIGHT = 796`, unified right control edge `780`).
/// Created ONLY while `ActivePage::Module` is active and immediately dropped on exit.
pub(super) struct ModuleWindowLayout {
    pub(super) dpi: i32,
    pub(super) total_content_h: i32,
    // Sticky header breadcrumb parent link (e.g. "< Окна и экран")
    pub(super) btn_breadcrumb_parent: RECT,
    // Master enable card (content-space at scroll_y == 0)
    pub(super) card_enable: RECT,
    pub(super) row_enable: RECT,
    // TitlebarGestures
    pub(super) card_titlebar: RECT,
    pub(super) row_middle_click: RECT,
    pub(super) btn_transfer: RECT,
    pub(super) row_wheel_opacity: RECT,
    pub(super) btn_opacity_up: RECT,
    pub(super) btn_opacity_down: RECT,
    pub(super) rect_titlebar_hint: RECT,
    // Window Hotkeys (Управление окнами)
    pub(super) card_window_hotkeys: RECT,
    pub(super) window_hotkey_rows: [RECT; HOTKEYS_GROUP_WINDOWS.len()],
    pub(super) btn_window_hotkeys: [RECT; HOTKEYS_GROUP_WINDOWS.len()],
    pub(super) card_window_tiling: RECT,
    pub(super) window_tiling_rows: [RECT; HOTKEYS_GROUP_TILING.len()],
    pub(super) btn_window_tiling: [RECT; HOTKEYS_GROUP_TILING.len()],
    pub(super) card_window_chords_opts: RECT,
    pub(super) row_chord_enabled: RECT,
    pub(super) row_chord_prefix: RECT,
    pub(super) btn_chord_prefix: RECT,
    pub(super) row_chord_timeout: RECT,
    pub(super) chord_timeout_well: RECT,
    pub(super) btn_chord_timeouts: [RECT; CHORD_TIMEOUT_PRESETS.len()],
    pub(super) card_window_chords_keys: RECT,
    pub(super) window_chord_rows: [RECT; HOTKEYS_GROUP_CHORDS.len()],
    pub(super) btn_window_chords: [RECT; HOTKEYS_GROUP_CHORDS.len()],
    // FreeCursor
    pub(super) card_cursor: RECT,
    pub(super) row_fc_interval: RECT,
    pub(super) interval_well: RECT,
    pub(super) btn_intervals: [RECT; 4],
    pub(super) row_fc_hotkey: RECT,
    pub(super) btn_fc_hotkey: RECT,
    pub(super) row_fc_edge_smooth: RECT,
    // AltTab
    pub(super) card_alt_tab: RECT,
    pub(super) row_alt_tab: RECT,
    pub(super) btn_alt_tab_dropdown: RECT,
    pub(super) card_alt_tab_info: RECT,
    // WindowMemory
    pub(super) rect_winmem_history_header: RECT,
    pub(super) card_winmem_history: RECT,
    pub(super) btn_clear_history: RECT,
    pub(super) row_winmem_restore_wake: RECT,
    pub(super) card_winmem_exclusions: RECT,
    pub(super) winmem_exclusions_list: RECT,
    pub(super) btn_refresh_exes: RECT,
    // Screenshots — Settings
    pub(super) card_shots_opts: RECT,
    pub(super) row_shots_clipboard: RECT,
    pub(super) row_shots_preview: RECT,
    pub(super) shots_preview_well: RECT,
    pub(super) btn_shots_previews: [RECT; 5],
    pub(super) row_shots_auto_qr: RECT,
    pub(super) shots_auto_qr_well: RECT,
    pub(super) btn_shots_auto_qrs: [RECT; 3],
    pub(super) row_shots_delay: RECT,
    pub(super) shots_delay_well: RECT,
    pub(super) btn_shots_delays: [RECT; 3],
    pub(super) row_shots_format: RECT,
    pub(super) shots_format_well: RECT,
    pub(super) btn_shots_formats: [RECT; 3],
    pub(super) shots_quality_well: RECT,
    pub(super) btn_shots_qualities: [RECT; 5],
    pub(super) row_shots_compression: RECT,
    pub(super) shots_compression_well: RECT,
    pub(super) btn_shots_compressions: [RECT; 3],
    pub(super) row_shots_folder_mode: RECT,
    pub(super) shots_folder_mode_well: RECT,
    pub(super) btn_shots_folder_modes: [RECT; 2],
    pub(super) row_shots_dir: RECT,
    pub(super) rect_shots_dir: RECT,
    pub(super) btn_shots_browse: RECT,
    pub(super) card_shots_hotkeys: RECT,
    pub(super) shots_hotkey_rows: [RECT; HOTKEYS_GROUP_SCREENSHOTS.len()],
    pub(super) btn_shots_hotkeys: [RECT; HOTKEYS_GROUP_SCREENSHOTS.len()],
    pub(super) btn_open_history: RECT,
    // Secondary Taskbar / Multi-Monitor Taskbar Fade
    pub(super) card_taskbar: RECT,
    pub(super) row_taskbar_monitor: RECT,
    pub(super) btn_taskbar_monitor_dropdown: RECT,
    pub(super) row_taskbar_alpha: RECT,
    pub(super) btn_taskbar_alpha_minus: RECT,
    pub(super) rect_taskbar_alpha_val: RECT,
    pub(super) btn_taskbar_alpha_plus: RECT,
    pub(super) taskbar_alpha_well: RECT,
    pub(super) btn_taskbar_alphas: [RECT; 5],
    pub(super) row_taskbar_delay: RECT,
    pub(super) btn_taskbar_delay_minus: RECT,
    pub(super) rect_taskbar_delay_val: RECT,
    pub(super) btn_taskbar_delay_plus: RECT,
    pub(super) taskbar_delay_well: RECT,
    pub(super) btn_taskbar_delays: [RECT; 4],
    pub(super) card_taskbar_info: RECT,
    // Image Viewer
    pub(super) card_viewer_opts: RECT,
    pub(super) row_viewer_single_instance: RECT,
    pub(super) row_viewer_checkerboard: RECT,
    pub(super) row_viewer_gpu_accel: RECT,
    pub(super) row_viewer_wheel: RECT,
    pub(super) viewer_wheel_well: RECT,
    pub(super) btn_viewer_wheels: [RECT; 2],
    pub(super) card_viewer_windows: RECT,
    pub(super) btn_viewer_assoc_toggle: RECT,
    pub(super) btn_viewer_default_apps: RECT,
    pub(super) card_viewer_shortcuts: RECT,
    pub(super) btn_viewer_shortcut_start: RECT,
    pub(super) btn_viewer_shortcut_desktop: RECT,
    pub(super) btn_open_image_file: RECT,
    // Quick Search Launcher (Win+F)
    pub(super) card_launcher_opts: RECT,
    pub(super) row_launcher_hotkey: RECT,
    pub(super) btn_launcher_hotkey: RECT,
    pub(super) row_launcher_recent: RECT,
    pub(super) row_launcher_gitignore: RECT,
    pub(super) row_launcher_max_results: RECT,
    pub(super) launcher_max_well: RECT,
    pub(super) btn_launcher_max_results: [RECT; 4],
    pub(super) card_launcher_folders: RECT,
    pub(super) launcher_tabs_well: RECT,
    pub(super) btn_launcher_tabs: [RECT; 3],
    pub(super) rect_launcher_pattern_input: RECT,
    pub(super) btn_launcher_add_pattern: RECT,
    pub(super) launcher_folders_list: RECT,
    pub(super) btn_launcher_add_folder: RECT,
    pub(super) btn_launcher_rebuild: RECT,
    pub(super) card_launcher_aliases: RECT,
    pub(super) rect_alias_name_input: RECT,
    pub(super) alias_kind_well: RECT,
    pub(super) btn_alias_kinds: [RECT; LAUNCHER_ALIAS_KIND_PRESETS.len()],
    pub(super) rect_alias_value_input: RECT,
    pub(super) rect_alias_desc_input: RECT,
    pub(super) btn_alias_save_full: RECT,
    pub(super) btn_alias_save_edit: RECT,
    pub(super) btn_alias_cancel: RECT,
    pub(super) rect_alias_filter_input: RECT,
    pub(super) btn_alias_filter_clear: RECT,
    pub(super) launcher_aliases_list: RECT,
    pub(super) card_launcher_prefixes: RECT,
    // Image Editor
    pub(super) card_editor_opts: RECT,
    pub(super) row_editor_hotkey: RECT,
    pub(super) btn_editor_hotkey: RECT,
    pub(super) row_editor_cut_fill: RECT,
    pub(super) editor_cut_fill_well: RECT,
    pub(super) btn_editor_cut_fills: [RECT; 2],
    pub(super) row_editor_checkerboard: RECT,
    pub(super) row_editor_gpu_accel: RECT,
    pub(super) row_editor_launch_mode: RECT,
    pub(super) editor_launch_well: RECT,
    pub(super) btn_editor_launch_modes: [RECT; 3],
    pub(super) row_editor_format: RECT,
    pub(super) editor_format_well: RECT,
    pub(super) btn_editor_formats: [RECT; 3],
    pub(super) card_editor_shortcuts: RECT,
    pub(super) btn_editor_shortcut_start: RECT,
    pub(super) btn_editor_shortcut_desktop: RECT,
    pub(super) card_editor_info: RECT,
    pub(super) btn_open_image_editor: RECT,
    // WindowSnap (Умное прилипание и действия окон)
    pub(super) card_snap_autosnap: RECT,
    pub(super) row_snap_enabled: RECT,
    pub(super) row_snap_to_screen: RECT,
    pub(super) row_snap_to_windows: RECT,
    pub(super) row_snap_shift_bypass: RECT,
    pub(super) row_snap_distance: RECT,
    pub(super) snap_distance_well: RECT,
    pub(super) btn_snap_distances: [RECT; SNAP_DISTANCE_PRESETS.len()],
    pub(super) card_snap_mouse: RECT,
    pub(super) row_snap_modifier: RECT,
    pub(super) snap_modifier_well: RECT,
    pub(super) btn_snap_modifiers: [RECT; SNAP_MODIFIER_PRESETS.len()],
    pub(super) snap_mouse_rows: [RECT; 5],
    pub(super) btn_snap_mouse: [RECT; 5],
    pub(super) card_snap_hotkeys: RECT,
    pub(super) snap_hotkey_rows: [RECT; HOTKEYS_GROUP_WINDOW_SNAP.len()],
    pub(super) btn_snap_hotkeys: [RECT; HOTKEYS_GROUP_WINDOW_SNAP.len()],
    // AppProfiles
    pub(super) card_profiles_list: RECT,
    pub(super) profiles_list: RECT,
    pub(super) card_profiles_add: RECT,
    pub(super) btn_profiles_refresh: RECT,
    // ClipboardHistory
    pub(super) card_clip_opts: RECT,
    pub(super) row_clip_max_items: RECT,
    pub(super) clip_max_well: RECT,
    pub(super) btn_clip_max_items: [RECT; CLIPBOARD_MAX_ITEMS_PRESETS.len()],
    pub(super) row_clip_ttl: RECT,
    pub(super) clip_ttl_well: RECT,
    pub(super) btn_clip_ttls: [RECT; CLIPBOARD_TTL_PRESETS.len()],
    pub(super) card_clip_security: RECT,
    pub(super) btn_clip_clear: RECT,
    // ProcessKiller
    pub(super) card_pk_opts: RECT,
    pub(super) pk_hotkey_rows: [RECT; HOTKEYS_GROUP_PROCESS_KILLER.len()],
    pub(super) btn_pk_hotkeys: [RECT; HOTKEYS_GROUP_PROCESS_KILLER.len()],
    pub(super) row_pk_show_toast: RECT,
    pub(super) card_pk_protected: RECT,
    pub(super) pk_protected_list: RECT,
    pub(super) btn_pk_refresh_exes: RECT,
    pub(super) card_pk_info: RECT,
    pub(super) btn_pk_launch_picker: RECT,
    // Shared "Добавить из открытых окон" scrollable grid & filter (WindowMemory / AppProfiles / ProcessKiller)
    pub(super) rect_running_filter: RECT,
    pub(super) btn_running_filter_clear: RECT,
    pub(super) running_windows_list: RECT,
    // Instant-apply footer (lives inside scroll flow with BOTTOM_SCROLL_PAD below)
    pub(super) status_rect: RECT,
    pub(super) btn_reset: RECT,
}

impl ModuleWindowLayout {
    pub(super) fn new(module: ModuleId, dpi: i32) -> Self {
        let dpi = dpi.max(96);
        let s = |px: i32| -> i32 { (px * dpi) / 96 };
        let rect = |x: i32, y: i32, w: i32, h: i32| RECT {
            left: s(x),
            top: s(y),
            right: s(x + w),
            bottom: s(y + h),
        };

        // Breadcrumb parent width tuned to each category title so "/" and module name sit naturally.
        let parent_w = match module.category() {
            ModuleCategory::WindowsAndScreen => 104,
            ModuleCategory::Graphics => 72,
            ModuleCategory::SearchAndTools => 152,
            ModuleCategory::All => 94,
        };
        let btn_breadcrumb_parent = rect(CONTENT_LEFT, 12, parent_w, 22);

        let footer_y = match module {
            ModuleId::TitlebarGestures => 296,
            ModuleId::Hotkeys => 1546,
            ModuleId::FreeCursor => 338,
            ModuleId::AltTab => 330,
            ModuleId::WindowMemory => 685,
            ModuleId::Screenshots => 834,
            ModuleId::SecondaryTaskbar => 474,
            ModuleId::ImageViewer => 622,
            ModuleId::Launcher => 1184,
            ModuleId::ImageEditor => 650,
            ModuleId::WindowSnap => 834,
            ModuleId::AppProfiles => 634,
            ModuleId::ClipboardHistory => 390,
            ModuleId::ProcessKiller => 787,
        } + 12;
        let total_content_h = s(footer_y + 30 + BOTTOM_SCROLL_PAD - HEADER_LOGICAL_H);

        // Unified right control edge: CARD_INNER_RIGHT = 780
        let mut window_hotkey_rows = [RECT::default(); HOTKEYS_GROUP_WINDOWS.len()];
        let mut btn_window_hotkeys = [RECT::default(); HOTKEYS_GROUP_WINDOWS.len()];
        for idx in 0..HOTKEYS_GROUP_WINDOWS.len() {
            let y = 168 + (idx as i32) * 34;
            window_hotkey_rows[idx] = rect(MODULE_ROW_LEFT, y, 544, 34);
            btn_window_hotkeys[idx] = rect(610, y + 4, 170, 26); // 610 + 170 = 780
        }

        let mut window_tiling_rows = [RECT::default(); HOTKEYS_GROUP_TILING.len()];
        let mut btn_window_tiling = [RECT::default(); HOTKEYS_GROUP_TILING.len()];
        for idx in 0..HOTKEYS_GROUP_TILING.len() {
            let y = 454 + (idx as i32) * 34;
            window_tiling_rows[idx] = rect(MODULE_ROW_LEFT, y, 544, 34);
            btn_window_tiling[idx] = rect(610, y + 4, 170, 26); // 610 + 170 = 780
        }

        let mut btn_chord_timeouts = [RECT::default(); CHORD_TIMEOUT_PRESETS.len()];
        for idx in 0..CHORD_TIMEOUT_PRESETS.len() {
            let x = 543 + (idx as i32) * 59;
            btn_chord_timeouts[idx] = rect(x, 1063, 57, 24); // ends 777 inside well 540..780
        }

        let mut window_chord_rows = [RECT::default(); HOTKEYS_GROUP_CHORDS.len()];
        let mut btn_window_chords = [RECT::default(); HOTKEYS_GROUP_CHORDS.len()];
        for idx in 0..HOTKEYS_GROUP_CHORDS.len() {
            let y = 1116 + (idx as i32) * 34;
            window_chord_rows[idx] = rect(MODULE_ROW_LEFT, y, 544, 34);
            btn_window_chords[idx] = rect(610, y + 4, 170, 26); // 610 + 170 = 780
        }

        let mut btn_intervals = [RECT::default(); 4];
        for idx in 0..4 {
            let x = 543 + (idx as i32) * 59;
            btn_intervals[idx] = rect(x, 175, 57, 26); // ends 777 inside well 540..780
        }

        let mut btn_taskbar_alphas = [RECT::default(); 5];
        for idx in 0..5 {
            let x = 539 + (idx as i32) * 48;
            btn_taskbar_alphas[idx] = rect(x, 256, 46, 22); // ends 777 inside well 536..780
        }

        let mut btn_taskbar_delays = [RECT::default(); 4];
        for idx in 0..4 {
            let x = 539 + (idx as i32) * 60;
            btn_taskbar_delays[idx] = rect(x, 332, 58, 22); // ends 777 inside well 536..780
        }

        let mut btn_shots_previews = [RECT::default(); 5];
        for idx in 0..5 {
            let x = 515 + (idx as i32) * 53;
            btn_shots_previews[idx] = rect(x, 212, 51, 22); // ends 778 inside well 512..780
        }

        let btn_shots_auto_qrs = [
            rect(493, 250, 60, 22),  // Выкл
            rect(555, 250, 84, 22),  // Кнопка
            rect(641, 250, 136, 22), // Автокопировать (ends 777 inside well 490..780)
        ];

        let mut btn_shots_delays = [RECT::default(); 3];
        for idx in 0..3 {
            let x = 619 + (idx as i32) * 53;
            btn_shots_delays[idx] = rect(x, 288, 52, 22); // ends 777 inside well 616..780
        }

        let mut btn_shots_formats = [RECT::default(); 3];
        for idx in 0..3 {
            let x = 437 + (idx as i32) * 47;
            btn_shots_formats[idx] = rect(x, 326, 45, 22); // well 434..580
        }

        let mut btn_shots_qualities = [RECT::default(); 5];
        for idx in 0..5 {
            let x = 589 + (idx as i32) * 38;
            btn_shots_qualities[idx] = rect(x, 326, 36, 22); // ends 777 inside well 586..780
        }

        let mut btn_shots_compressions = [RECT::default(); 3];
        for idx in 0..3 {
            let x = 539 + (idx as i32) * 80;
            btn_shots_compressions[idx] = rect(x, 364, 78, 22); // ends 777 inside well 536..780
        }

        let btn_shots_folder_modes = [rect(495, 402, 150, 22), rect(647, 402, 130, 22)]; // well 492..780

        let mut shots_hotkey_rows = [RECT::default(); HOTKEYS_GROUP_SCREENSHOTS.len()];
        let mut btn_shots_hotkeys = [RECT::default(); HOTKEYS_GROUP_SCREENSHOTS.len()];
        for idx in 0..HOTKEYS_GROUP_SCREENSHOTS.len() {
            let y = 508 + (idx as i32) * 34;
            shots_hotkey_rows[idx] = rect(MODULE_ROW_LEFT, y, 544, 34);
            btn_shots_hotkeys[idx] = rect(610, y + 4, 170, 26); // ends 780
        }

        let mut btn_viewer_wheels = [RECT::default(); 2];
        for idx in 0..2 {
            let x = 595 + (idx as i32) * 92;
            btn_viewer_wheels[idx] = rect(x, 288, 90, 22); // well 592..780
        }

        let mut btn_launcher_max_results = [RECT::default(); 4];
        for idx in 0..4 {
            let x = 603 + (idx as i32) * 44;
            btn_launcher_max_results[idx] = rect(x, 280, 42, 22); // well 600..780
        }

        let btn_launcher_tabs = [
            rect(259, 361, 171, 22),
            rect(432, 361, 171, 22),
            rect(605, 361, 172, 22),
        ]; // inside well 256..780 (width 524)

        let btn_editor_cut_fills = [rect(567, 213, 104, 22), rect(673, 213, 104, 22)]; // well 564..780
        let btn_editor_launch_modes = [
            rect(455, 327, 106, 22),
            rect(563, 327, 106, 22),
            rect(671, 327, 106, 22),
        ]; // well 452..780
        let btn_editor_formats = [
            rect(587, 365, 62, 22),
            rect(651, 365, 62, 22),
            rect(715, 365, 62, 22),
        ]; // well 584..780

        let mut btn_snap_distances = [RECT::default(); SNAP_DISTANCE_PRESETS.len()];
        for idx in 0..SNAP_DISTANCE_PRESETS.len() {
            let x = 515 + (idx as i32) * 53;
            btn_snap_distances[idx] = rect(x, 321, 51, 22); // ends 778 inside well 512..780
        }

        let mut btn_snap_modifiers = [RECT::default(); SNAP_MODIFIER_PRESETS.len()];
        for idx in 0..SNAP_MODIFIER_PRESETS.len() {
            let x = 479 + (idx as i32) * 75;
            btn_snap_modifiers[idx] = rect(x, 399, 73, 22); // ends 777 inside well 476..780
        }

        let mut snap_mouse_rows = [RECT::default(); 5];
        let mut btn_snap_mouse = [RECT::default(); 5];
        for idx in 0..5 {
            let y = 431 + (idx as i32) * 34;
            snap_mouse_rows[idx] = rect(MODULE_ROW_LEFT, y, 544, 34);
            btn_snap_mouse[idx] = rect(556, y + 4, 224, 26); // ends 780
        }

        let mut snap_hotkey_rows = [RECT::default(); HOTKEYS_GROUP_WINDOW_SNAP.len()];
        let mut btn_snap_hotkeys = [RECT::default(); HOTKEYS_GROUP_WINDOW_SNAP.len()];
        for idx in 0..HOTKEYS_GROUP_WINDOW_SNAP.len() {
            let y = 644 + (idx as i32) * 34;
            snap_hotkey_rows[idx] = rect(MODULE_ROW_LEFT, y, 544, 34);
            btn_snap_hotkeys[idx] = rect(610, y + 4, 170, 26); // ends 780
        }

        let mut pk_hotkey_rows = [RECT::default(); HOTKEYS_GROUP_PROCESS_KILLER.len()];
        let mut btn_pk_hotkeys = [RECT::default(); HOTKEYS_GROUP_PROCESS_KILLER.len()];
        for idx in 0..HOTKEYS_GROUP_PROCESS_KILLER.len() {
            let y = 168 + (idx as i32) * 34;
            pk_hotkey_rows[idx] = rect(MODULE_ROW_LEFT, y, 544, 34);
            btn_pk_hotkeys[idx] = rect(610, y + 4, 170, 26); // ends 780
        }

        let (running_filter_y, running_grid_y) = match module {
            ModuleId::WindowMemory => (495, 527),
            ModuleId::AppProfiles => (444, 476),
            ModuleId::ProcessKiller => (523, 555),
            _ => (0, 0),
        };
        let (rect_running_filter, btn_running_filter_clear, running_windows_list) =
            if running_grid_y > 0 {
                (
                    rect(CARD_INNER_LEFT, running_filter_y, 524, 24),
                    rect(756, running_filter_y + 2, 22, 20),
                    rect(
                        CARD_INNER_LEFT,
                        running_grid_y,
                        524,
                        (RUNNING_EXE_VISIBLE_ROWS as i32) * RUNNING_EXE_ROW_STRIDE,
                    ),
                )
            } else {
                (RECT::default(), RECT::default(), RECT::default())
            };

        let status_rect = match module {
            ModuleId::Screenshots => rect(542, footer_y + 6, 254, 18),
            ModuleId::ImageViewer => rect(534, footer_y + 6, 262, 18),
            ModuleId::ImageEditor => rect(548, footer_y + 6, 248, 18),
            ModuleId::ProcessKiller => rect(544, footer_y + 6, 252, 18),
            _ => rect(380, footer_y + 6, 416, 18),
        };

        Self {
            dpi,
            total_content_h,
            btn_breadcrumb_parent,
            card_enable: rect(CONTENT_LEFT, 80, CONTENT_W, 48),
            row_enable: rect(MODULE_ROW_LEFT, 84, 544, 40),
            // TitlebarGestures
            card_titlebar: rect(CONTENT_LEFT, 164, CONTENT_W, 92),
            row_middle_click: rect(MODULE_ROW_LEFT, 168, 544, 38),
            btn_transfer: rect(566, 173, 160, 28), // leaves 54px for toggle ending at 780
            row_wheel_opacity: rect(MODULE_ROW_LEFT, 212, 544, 38),
            btn_opacity_up: rect(528, 217, 96, 28),
            btn_opacity_down: rect(630, 217, 96, 28),
            rect_titlebar_hint: rect(CONTENT_LEFT + 2, 264, CONTENT_W - 4, 18),
            // Window Hotkeys
            card_window_hotkeys: rect(CONTENT_LEFT, 164, CONTENT_W, 246),
            window_hotkey_rows,
            btn_window_hotkeys,
            card_window_tiling: rect(CONTENT_LEFT, 450, CONTENT_W, 484),
            window_tiling_rows,
            btn_window_tiling,
            card_window_chords_opts: rect(CONTENT_LEFT, 974, CONTENT_W, 122),
            row_chord_enabled: rect(MODULE_ROW_LEFT, 978, 544, 38),
            row_chord_prefix: rect(MODULE_ROW_LEFT, 1018, 544, 38),
            btn_chord_prefix: rect(610, 1024, 170, 26),
            row_chord_timeout: rect(MODULE_ROW_LEFT, 1058, 544, 34),
            chord_timeout_well: rect(540, 1060, 240, 30),
            btn_chord_timeouts,
            card_window_chords_keys: rect(CONTENT_LEFT, 1112, CONTENT_W, 416),
            window_chord_rows,
            btn_window_chords,
            // FreeCursor
            card_cursor: rect(CONTENT_LEFT, 164, CONTENT_W, 134),
            row_fc_interval: rect(MODULE_ROW_LEFT, 168, 544, 38),
            interval_well: rect(540, 172, 240, 32), // ends 780
            btn_intervals,
            row_fc_hotkey: rect(MODULE_ROW_LEFT, 216, 544, 38),
            btn_fc_hotkey: rect(610, 221, 170, 28), // ends 780
            row_fc_edge_smooth: rect(MODULE_ROW_LEFT, 260, 544, 34),
            // AltTab
            card_alt_tab: rect(CONTENT_LEFT, 164, CONTENT_W, 50),
            row_alt_tab: rect(MODULE_ROW_LEFT, 170, 544, 38),
            btn_alt_tab_dropdown: rect(516, 175, 264, 28), // ends 780
            card_alt_tab_info: rect(CONTENT_LEFT, 226, CONTENT_W, 88),
            // WindowMemory
            rect_winmem_history_header: rect(CONTENT_LEFT + 2, 142, CONTENT_W - 4, 18),
            card_winmem_history: rect(CONTENT_LEFT, 164, CONTENT_W, 86),
            btn_clear_history: rect(668, 174, 112, 26), // ends 780
            row_winmem_restore_wake: rect(MODULE_ROW_LEFT, 212, 544, 34),
            card_winmem_exclusions: rect(CONTENT_LEFT, 288, CONTENT_W, 381),
            winmem_exclusions_list: rect(
                CARD_INNER_LEFT,
                298,
                524,
                (MODULE_EXCLUSIONS_VISIBLE_ROWS as i32) * LIST_ROW_STRIDE,
            ),
            btn_refresh_exes: rect(756, 464, 24, 24), // square icon button, ends 780
            // Screenshots
            card_shots_opts: rect(CONTENT_LEFT, 164, CONTENT_W, 302),
            row_shots_clipboard: rect(MODULE_ROW_LEFT, 168, 544, 34),
            row_shots_preview: rect(MODULE_ROW_LEFT, 206, 544, 34),
            shots_preview_well: rect(512, 210, 268, 26), // ends 780
            btn_shots_previews,
            row_shots_auto_qr: rect(MODULE_ROW_LEFT, 244, 544, 34),
            shots_auto_qr_well: rect(490, 248, 290, 26), // ends 780
            btn_shots_auto_qrs,
            row_shots_delay: rect(MODULE_ROW_LEFT, 282, 544, 34),
            shots_delay_well: rect(616, 286, 164, 26), // ends 780
            btn_shots_delays,
            row_shots_format: rect(MODULE_ROW_LEFT, 320, 544, 34),
            shots_format_well: rect(434, 324, 146, 26),
            btn_shots_formats,
            shots_quality_well: rect(586, 324, 194, 26), // ends 780
            btn_shots_qualities,
            row_shots_compression: rect(MODULE_ROW_LEFT, 358, 544, 34),
            shots_compression_well: rect(536, 362, 244, 26), // ends 780
            btn_shots_compressions,
            row_shots_folder_mode: rect(MODULE_ROW_LEFT, 396, 544, 34),
            shots_folder_mode_well: rect(492, 400, 288, 26), // ends 780
            btn_shots_folder_modes,
            row_shots_dir: rect(MODULE_ROW_LEFT, 434, 544, 30),
            rect_shots_dir: rect(316, 436, 378, 26),
            btn_shots_browse: rect(700, 436, 80, 26), // ends 780
            card_shots_hotkeys: rect(CONTENT_LEFT, 504, CONTENT_W, 314),
            shots_hotkey_rows,
            btn_shots_hotkeys,
            btn_open_history: rect(378, footer_y, 154, 30),
            // Secondary Taskbar
            card_taskbar: rect(CONTENT_LEFT, 164, CONTENT_W, 198),
            row_taskbar_monitor: rect(MODULE_ROW_LEFT, 170, 544, 38),
            btn_taskbar_monitor_dropdown: rect(516, 175, 264, 28), // ends 780
            row_taskbar_alpha: rect(MODULE_ROW_LEFT, 215, 544, 36),
            btn_taskbar_alpha_minus: rect(634, 220, 28, 26),
            rect_taskbar_alpha_val: rect(666, 220, 82, 26),
            btn_taskbar_alpha_plus: rect(752, 220, 28, 26), // ends 780
            taskbar_alpha_well: rect(536, 253, 244, 28), // ends 780
            btn_taskbar_alphas,
            row_taskbar_delay: rect(MODULE_ROW_LEFT, 291, 544, 36),
            btn_taskbar_delay_minus: rect(634, 296, 28, 26),
            rect_taskbar_delay_val: rect(666, 296, 82, 26),
            btn_taskbar_delay_plus: rect(752, 296, 28, 26), // ends 780
            taskbar_delay_well: rect(536, 329, 244, 28), // ends 780
            btn_taskbar_delays,
            card_taskbar_info: rect(CONTENT_LEFT, 374, CONTENT_W, 84),
            // Image Viewer
            card_viewer_opts: rect(CONTENT_LEFT, 164, CONTENT_W, 156),
            row_viewer_single_instance: rect(MODULE_ROW_LEFT, 168, 544, 36),
            row_viewer_checkerboard: rect(MODULE_ROW_LEFT, 206, 544, 36),
            row_viewer_gpu_accel: rect(MODULE_ROW_LEFT, 244, 544, 36),
            row_viewer_wheel: rect(MODULE_ROW_LEFT, 282, 544, 34),
            viewer_wheel_well: rect(592, 286, 188, 26), // ends 780
            btn_viewer_wheels,
            card_viewer_windows: rect(CONTENT_LEFT, 358, CONTENT_W, 106),
            btn_viewer_assoc_toggle: rect(CARD_INNER_LEFT, 422, 256, 30),
            btn_viewer_default_apps: rect(522, 422, 258, 30), // ends 780
            card_viewer_shortcuts: rect(CONTENT_LEFT, 502, CONTENT_W, 104),
            btn_viewer_shortcut_start: rect(CARD_INNER_LEFT, 564, 256, 30),
            btn_viewer_shortcut_desktop: rect(522, 564, 258, 30), // ends 780
            btn_open_image_file: rect(378, footer_y, 146, 30),
            // Quick Search Launcher
            card_launcher_opts: rect(CONTENT_LEFT, 164, CONTENT_W, 148),
            row_launcher_hotkey: rect(MODULE_ROW_LEFT, 168, 544, 36),
            btn_launcher_hotkey: rect(610, 173, 170, 26), // ends 780
            row_launcher_recent: rect(MODULE_ROW_LEFT, 206, 544, 34),
            row_launcher_gitignore: rect(MODULE_ROW_LEFT, 240, 544, 34),
            row_launcher_max_results: rect(MODULE_ROW_LEFT, 274, 544, 34),
            launcher_max_well: rect(600, 278, 180, 26), // ends 780
            btn_launcher_max_results,
            card_launcher_folders: rect(CONTENT_LEFT, 350, CONTENT_W, 246),
            launcher_tabs_well: rect(CARD_INNER_LEFT, 358, 524, 28), // 256..780
            btn_launcher_tabs,
            rect_launcher_pattern_input: rect(CARD_INNER_LEFT, 394, 432, 26),
            btn_launcher_add_pattern: rect(694, 394, 86, 26), // ends 780
            launcher_folders_list: rect(
                CARD_INNER_LEFT,
                428,
                524,
                (LAUNCHER_LIST_VISIBLE_ROWS as i32) * LIST_ROW_STRIDE,
            ), // 428..548 — identical across all 3 tabs
            btn_launcher_add_folder: rect(504, 562, 138, 26),
            btn_launcher_rebuild: rect(650, 562, 130, 26), // ends 780
            card_launcher_aliases: rect(CONTENT_LEFT, 634, CONTENT_W, 370),
            rect_alias_name_input: rect(CARD_INNER_LEFT, 644, 134, 26),
            alias_kind_well: rect(398, 644, 382, 26), // ends 780
            btn_alias_kinds: [
                rect(400, 646, 74, 22),
                rect(476, 646, 74, 22),
                rect(552, 646, 74, 22),
                rect(628, 646, 74, 22),
                rect(704, 646, 74, 22),
            ],
            rect_alias_value_input: rect(CARD_INNER_LEFT, 678, 524, 26), // ends 780
            rect_alias_desc_input: rect(CARD_INNER_LEFT, 712, 344, 26), // ends 600
            btn_alias_save_full: rect(608, 712, 172, 26), // ends 780
            btn_alias_save_edit: rect(608, 712, 92, 26), // ends 700
            btn_alias_cancel: rect(708, 712, 72, 26), // ends 780
            rect_alias_filter_input: rect(CARD_INNER_LEFT, 752, 524, 24), // ends 780
            btn_alias_filter_clear: rect(756, 754, 22, 20),
            launcher_aliases_list: rect(
                CARD_INNER_LEFT,
                784,
                524,
                (LAUNCHER_ALIASES_VISIBLE_ROWS as i32) * LIST_ROW_STRIDE,
            ), // 784..994 (7 visible rows)
            card_launcher_prefixes: rect(CONTENT_LEFT, 1042, CONTENT_W, 126),
            // Image Editor
            card_editor_opts: rect(CONTENT_LEFT, 164, CONTENT_W, 234),
            row_editor_hotkey: rect(MODULE_ROW_LEFT, 168, 544, 36),
            btn_editor_hotkey: rect(610, 173, 170, 26), // ends 780
            row_editor_cut_fill: rect(MODULE_ROW_LEFT, 206, 544, 36),
            editor_cut_fill_well: rect(564, 211, 216, 26), // ends 780
            btn_editor_cut_fills,
            row_editor_checkerboard: rect(MODULE_ROW_LEFT, 244, 544, 36),
            row_editor_gpu_accel: rect(MODULE_ROW_LEFT, 282, 544, 36),
            row_editor_launch_mode: rect(MODULE_ROW_LEFT, 320, 544, 36),
            editor_launch_well: rect(452, 325, 328, 26), // ends 780
            btn_editor_launch_modes,
            row_editor_format: rect(MODULE_ROW_LEFT, 358, 544, 36),
            editor_format_well: rect(584, 363, 196, 26), // ends 780
            btn_editor_formats,
            card_editor_shortcuts: rect(CONTENT_LEFT, 436, CONTENT_W, 104),
            btn_editor_shortcut_start: rect(CARD_INNER_LEFT, 498, 256, 30),
            btn_editor_shortcut_desktop: rect(522, 498, 258, 30), // ends 780
            card_editor_info: rect(CONTENT_LEFT, 552, CONTENT_W, 82),
            btn_open_image_editor: rect(378, footer_y, 160, 30),
            // WindowSnap
            card_snap_autosnap: rect(CONTENT_LEFT, 164, CONTENT_W, 186),
            row_snap_enabled: rect(MODULE_ROW_LEFT, 168, 544, 34),
            row_snap_to_screen: rect(MODULE_ROW_LEFT, 205, 544, 34),
            row_snap_to_windows: rect(MODULE_ROW_LEFT, 242, 544, 34),
            row_snap_shift_bypass: rect(MODULE_ROW_LEFT, 279, 544, 34),
            row_snap_distance: rect(MODULE_ROW_LEFT, 316, 544, 32),
            snap_distance_well: rect(512, 319, 268, 26),
            btn_snap_distances,
            card_snap_mouse: rect(CONTENT_LEFT, 388, CONTENT_W, 214),
            row_snap_modifier: rect(MODULE_ROW_LEFT, 392, 544, 36),
            snap_modifier_well: rect(476, 397, 304, 26),
            btn_snap_modifiers,
            snap_mouse_rows,
            btn_snap_mouse,
            card_snap_hotkeys: rect(CONTENT_LEFT, 640, CONTENT_W, 178),
            snap_hotkey_rows,
            btn_snap_hotkeys,
            // AppProfiles
            card_profiles_list: rect(CONTENT_LEFT, 164, CONTENT_W, 198),
            profiles_list: rect(
                CARD_INNER_LEFT,
                196,
                524,
                (APP_PROFILES_VISIBLE_ROWS as i32) * PROFILE_ROW_STRIDE,
            ),
            card_profiles_add: rect(CONTENT_LEFT, 400, CONTENT_W, 218),
            btn_profiles_refresh: rect(756, 407, 24, 24), // square icon button, ends 780
            // ClipboardHistory
            card_clip_opts: rect(CONTENT_LEFT, 164, CONTENT_W, 78),
            row_clip_max_items: rect(MODULE_ROW_LEFT, 168, 544, 34),
            clip_max_well: rect(564, 172, 216, 26),
            btn_clip_max_items: [
                rect(567, 174, 51, 22),
                rect(620, 174, 51, 22),
                rect(673, 174, 51, 22),
                rect(726, 174, 51, 22),
            ],
            row_clip_ttl: rect(MODULE_ROW_LEFT, 203, 544, 34),
            clip_ttl_well: rect(532, 207, 248, 26),
            btn_clip_ttls: [
                rect(535, 209, 59, 22),
                rect(596, 209, 59, 22),
                rect(657, 209, 59, 22),
                rect(718, 209, 59, 22),
            ],
            card_clip_security: rect(CONTENT_LEFT, 288, CONTENT_W, 84),
            btn_clip_clear: rect(684, 297, 96, 24),
            // ProcessKiller
            card_pk_opts: rect(CONTENT_LEFT, 164, CONTENT_W, 112),
            pk_hotkey_rows,
            btn_pk_hotkeys,
            row_pk_show_toast: rect(MODULE_ROW_LEFT, 238, 544, 34),
            card_pk_protected: rect(CONTENT_LEFT, 316, CONTENT_W, 381),
            pk_protected_list: rect(
                CARD_INNER_LEFT,
                326,
                524,
                (MODULE_EXCLUSIONS_VISIBLE_ROWS as i32) * LIST_ROW_STRIDE,
            ),
            btn_pk_refresh_exes: rect(756, 492, 24, 24), // square icon button, ends 780
            card_pk_info: rect(CONTENT_LEFT, 709, CONTENT_W, 62),
            btn_pk_launch_picker: rect(378, footer_y, 156, 30),
            // Running windows picker
            rect_running_filter,
            btn_running_filter_clear,
            running_windows_list,
            // Footer
            status_rect,
            btn_reset: rect(CONTENT_LEFT, footer_y, 128, 30),
        }
    }

    #[inline]
    pub(super) fn scale(&self, px: i32) -> i32 {
        (px * self.dpi) / 96
    }

    #[inline]
    pub(super) fn scale_f32(&self, px: f32) -> f32 {
        (px * self.dpi as f32) / 96.0
    }

    #[inline]
    fn dropdown_popup_top(&self, anchor: RECT, item_count: usize) -> i32 {
        let pad = self.scale(4);
        let item_h = self.scale(28);
        let total_h = (item_count as i32) * item_h + pad * 2;
        let below_top = anchor.bottom + self.scale(4);
        let client_h = self.scale(WINDOW_LOGICAL_H);
        let min_top = self.scale(HEADER_LOGICAL_H + 6);
        if below_top + total_h <= client_h - self.scale(8) {
            below_top
        } else {
            (anchor.top - self.scale(4) - total_h).max(min_top)
        }
    }

    #[inline]
    fn popup_item_rect_for(&self, anchor: RECT, item_count: usize, idx: usize) -> RECT {
        let pad = self.scale(4);
        let item_h = self.scale(28);
        let top = self.dropdown_popup_top(anchor, item_count);
        let y = top + pad + (idx as i32) * item_h;
        RECT {
            left: anchor.left + pad,
            top: y,
            right: anchor.right - pad,
            bottom: y + item_h,
        }
    }

    fn popup_geometry_for(&self, anchor: RECT, item_count: usize) -> (RECT, Vec<RECT>) {
        let pad = self.scale(4);
        let item_h = self.scale(28);
        let total_h = (item_count as i32) * item_h + pad * 2;
        let top = self.dropdown_popup_top(anchor, item_count);
        let popup_rect = RECT {
            left: anchor.left,
            top,
            right: anchor.right,
            bottom: top + total_h,
        };
        let mut items = Vec::with_capacity(item_count);
        for idx in 0..item_count {
            let y = top + pad + (idx as i32) * item_h;
            items.push(RECT {
                left: popup_rect.left + pad,
                top: y,
                right: popup_rect.right - pad,
                bottom: y + item_h,
            });
        }
        (popup_rect, items)
    }

    #[inline]
    pub(super) fn alt_tab_popup_item_rect(
        &self,
        item_count: usize,
        idx: usize,
        scroll_y: i32,
    ) -> RECT {
        let anchor = shift_rect_y(self.btn_alt_tab_dropdown, -scroll_y);
        self.popup_item_rect_for(anchor, item_count, idx)
    }

    pub(super) fn alt_tab_popup_geometry(
        &self,
        item_count: usize,
        scroll_y: i32,
    ) -> (RECT, Vec<RECT>) {
        let anchor = shift_rect_y(self.btn_alt_tab_dropdown, -scroll_y);
        self.popup_geometry_for(anchor, item_count)
    }

    #[inline]
    pub(super) fn taskbar_monitor_popup_item_rect(
        &self,
        item_count: usize,
        idx: usize,
        scroll_y: i32,
    ) -> RECT {
        let anchor = shift_rect_y(self.btn_taskbar_monitor_dropdown, -scroll_y);
        self.popup_item_rect_for(anchor, item_count, idx)
    }

    pub(super) fn taskbar_monitor_popup_geometry(
        &self,
        item_count: usize,
        scroll_y: i32,
    ) -> (RECT, Vec<RECT>) {
        let anchor = shift_rect_y(self.btn_taskbar_monitor_dropdown, -scroll_y);
        self.popup_geometry_for(anchor, item_count)
    }

    /// Computes rule toggle rect (`0..4`) aligned horizontally inside a profile row plate.
    pub(super) fn profile_rule_rect_in_row(&self, row: RECT, rule: usize) -> RECT {
        let left = self.scale(414 + (rule as i32) * 80);
        RECT {
            left,
            top: row.top + self.scale(3),
            right: left + self.scale(76),
            bottom: row.bottom - self.scale(3),
        }
    }

    pub(super) fn alias_save_rect(&self, is_editing: bool) -> RECT {
        if is_editing {
            self.btn_alias_save_edit
        } else {
            self.btn_alias_save_full
        }
    }
}

/// Layout geometry for the standalone ephemeral Screenshot History window (`EasilithScreenshotHistoryWindow`).
pub(super) struct HistoryWindowLayout {
    pub(super) client_w: i32,
    pub(super) client_h: i32,
    pub(super) dpi: i32,
    pub(super) btn_bulk_delete: RECT,
    pub(super) search_box: RECT,
    pub(super) btn_search_clear: RECT,
    pub(super) btn_refresh: RECT,
    pub(super) btn_open_dir: RECT,
    pub(super) viewport: RECT,
    pub(super) status_rect: RECT,
}

impl HistoryWindowLayout {
    pub(super) fn new(dpi: i32) -> Self {
        let dpi = dpi.max(96);
        let s = |px: i32| -> i32 { (px * dpi) / 96 };
        let rect = |x: i32, y: i32, w: i32, h: i32| RECT {
            left: s(x),
            top: s(y),
            right: s(x + w),
            bottom: s(y + h),
        };

        Self {
            client_w: s(560),
            client_h: s(580),
            dpi,
            btn_bulk_delete: rect(422, 16, 118, 24),
            search_box: rect(20, 64, 380, 26),
            btn_search_clear: rect(378, 67, 20, 20),
            btn_refresh: rect(408, 64, 26, 26),
            btn_open_dir: rect(440, 64, 100, 26),
            viewport: rect(20, 100, 534, 440),
            status_rect: rect(20, 553, 520, 18),
        }
    }

    #[inline]
    pub(super) fn scale(&self, px: i32) -> i32 {
        (px * self.dpi) / 96
    }

    #[inline]
    pub(super) fn scale_f32(&self, px: f32) -> f32 {
        (px * self.dpi as f32) / 96.0
    }
}
