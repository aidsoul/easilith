use crate::hotkeys::{
    CommandAction, HotkeyBinding, TitlebarTrigger, TriggerInput, MOD_ALT, MOD_CTRL, MOD_WIN,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex, OnceLock,
};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::{
    GetSystemDirectoryW, GetSystemWindowsDirectoryW,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    SHGetKnownFolderPath, FOLDERID_Documents, FOLDERID_Pictures, FOLDERID_RoamingAppData,
    KNOWN_FOLDER_FLAG,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowThreadProcessId};

const MAX_CONFIG_FILE_BYTES: u64 = 256 * 1024; // 256 KB limit matching MAX_IPC_FRAME_BYTES
const APPDATA_SUBDIR: &str = "Easilith";
const MAX_EXCLUSION_ITEMS: usize = 256;
const MAX_IDENTIFIER_LEN: usize = 260;
const AUTOSTART_TASK_NAME: &str = "Easilith";
const AUTOSTART_ARG: &str = "--autostart";
const AUTOSTART_TASK_DELAY: &str = "PT3S";

#[cfg(windows)]
const HKEY_CURRENT_USER: isize = -2_147_483_647isize; // 0x80000001
#[cfg(windows)]
const KEY_SET_VALUE: u32 = 0x0002;
#[cfg(windows)]
const REG_SZ: u32 = 1;
#[cfg(windows)]
const HKCU_RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
#[cfg(windows)]
const HKCU_STARTUP_APPROVED_RUN_SUBKEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
const CP_ACP: u32 = 0;
const CP_OEMCP: u32 = 1;

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    fn RegCreateKeyExW(
        h_key: isize,
        lp_sub_key: *const u16,
        reserved: u32,
        lp_class: *mut u16,
        dw_options: u32,
        sam_desired: u32,
        lp_security_attributes: *const std::ffi::c_void,
        phk_result: *mut isize,
        lpdw_disposition: *mut u32,
    ) -> i32;
    fn RegOpenKeyExW(
        h_key: isize,
        lp_sub_key: *const u16,
        ul_options: u32,
        sam_desired: u32,
        phk_result: *mut isize,
    ) -> i32;
    fn RegSetValueExW(
        h_key: isize,
        lp_value_name: *const u16,
        reserved: u32,
        dw_type: u32,
        lp_data: *const u8,
        cb_data: u32,
    ) -> i32;
    fn RegDeleteValueW(h_key: isize, lp_value_name: *const u16) -> i32;
    fn RegCloseKey(h_key: isize) -> i32;
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn MultiByteToWideChar(
        code_page: u32,
        dw_flags: u32,
        lp_multi_byte_str: *const u8,
        cb_multi_byte: i32,
        lp_wide_char_str: *mut u16,
        cch_wide_char: i32,
    ) -> i32;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *const crate::ipc::SecurityAttributes,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: isize,
    ) -> isize;
    fn GetFileInformationByHandleEx(
        h_file: isize,
        file_information_class: i32,
        lp_file_information: *mut std::ffi::c_void,
        dw_buffer_size: u32,
    ) -> i32;
}

#[cfg(windows)]
#[repr(C)]
struct FileAttributeTagInfo {
    file_attributes: u32,
    reparse_tag: u32,
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const FILE_SHARE_READ: u32 = 0x0000_0001;
#[cfg(windows)]
const FILE_SHARE_ALL: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0004;
#[cfg(windows)]
const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;
#[cfg(windows)]
const OPEN_EXISTING: u32 = 3;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
#[cfg(windows)]
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
#[cfg(windows)]
const FILE_ATTRIBUTE_TEMPORARY: u32 = 0x0000_0100;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_ATTRIBUTE_TAG_INFO_CLASS: i32 = 9;
#[cfg(windows)]
const INVALID_HANDLE_VAL: isize = -1;
/// Bit 29 (`IsReparseTagNameSurrogate`) marks symlinks, junctions, and mount points.
#[cfg(windows)]
const REPARSE_TAG_NAME_SURROGATE_BIT: u32 = 0x2000_0000;
#[cfg(windows)]
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
#[cfg(windows)]
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

fn default_true() -> bool {
    true
}

fn default_launcher_max_results() -> u8 {
    8
}

fn default_transfer_trigger() -> String {
    "MiddleClick".into()
}

fn default_opacity_up_trigger() -> String {
    "WheelUp".into()
}

fn default_opacity_down_trigger() -> String {
    "WheelDown".into()
}

fn default_alt_tab_mode() -> AltTabPositionMode {
    AltTabPositionMode::System
}

fn default_screenshot_format() -> ScreenshotFormat {
    ScreenshotFormat::Png
}

fn default_screenshot_folder_mode() -> ScreenshotFolderMode {
    ScreenshotFolderMode::ByProcessAndMonth
}

fn default_screenshot_quality() -> u8 {
    90
}

fn default_screenshots_preview_duration_sec() -> u8 {
    5
}

fn default_secondary_taskbar_idle_alpha() -> u8 {
    1
}

fn default_secondary_taskbar_leave_delay_ms() -> u32 {
    200
}

fn default_taskbar_monitor_mode() -> TaskbarMonitorMode {
    TaskbarMonitorMode::AllSecondary
}

fn default_free_cursor_interval_ms() -> u64 {
    16
}

fn default_excluded_classes() -> Vec<String> {
    vec![
        "Shell_TrayWnd".into(),
        "Shell_SecondaryTrayWnd".into(),
        "Progman".into(),
        "WorkerW".into(),
    ]
}

fn default_window_memory_exclusions() -> Vec<String> {
    vec![
        "explorer.exe".into(),
        "ApplicationFrameHost.exe".into(),
        "SearchHost.exe".into(),
        "ShellExperienceHost.exe".into(),
        "StartMenuExperienceHost.exe".into(),
        "TextInputHost.exe".into(),
    ]
}

fn default_hotkeys() -> HashMap<String, CommandAction> {
    let mut hotkeys = HashMap::new();
    hotkeys.insert("Alt+Backquote".into(), CommandAction::ToggleFreeCursor);
    hotkeys.insert("Win+Shift+X".into(), CommandAction::MoveToNextMonitor);
    hotkeys.insert("Win+Shift+Z".into(), CommandAction::MoveToPrevMonitor);
    hotkeys.insert("Win+Shift+S".into(), CommandAction::SwapMonitorWindows);
    hotkeys.insert("Win+Shift+T".into(), CommandAction::ToggleAlwaysOnTop);
    hotkeys.insert(
        "Win+Shift+B".into(),
        CommandAction::ToggleBorderlessFullscreen,
    );
    hotkeys.insert("Win+Shift+M".into(), CommandAction::MinimizeToTray);
    hotkeys.insert("Win+Shift+C".into(), CommandAction::CenterWindow);
    hotkeys.insert("PrintScreen".into(), CommandAction::CaptureRegion);
    hotkeys.insert("Shift+PrintScreen".into(), CommandAction::CaptureScreen);
    hotkeys.insert("Alt+PrintScreen".into(), CommandAction::CaptureActiveWindow);
    hotkeys.insert(
        "Ctrl+Shift+PrintScreen".into(),
        CommandAction::CapturePin,
    );
    hotkeys.insert(
        "Alt+Shift+PrintScreen".into(),
        CommandAction::CaptureOcr,
    );
    hotkeys.insert(
        "Ctrl+PrintScreen".into(),
        CommandAction::OpenScreenshotHistory,
    );
    hotkeys.insert("Win+F".into(), CommandAction::ToggleLauncher);
    hotkeys.insert("Win+Shift+E".into(), CommandAction::OpenImageEditor);
    hotkeys.insert("Win+Shift+A".into(), CommandAction::OpenWindowActionMenu);
    hotkeys.insert("Win+Shift+R".into(), CommandAction::ToggleRollWindow);
    hotkeys
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AltTabPositionMode {
    System,
    CursorMonitor,
    AllMonitors,
    SpecificMonitor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskbarMonitorMode {
    AllSecondary,
    AllMonitors,
    SpecificMonitor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenshotFormat {
    WebP,
    Png,
    Jpeg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenshotFolderMode {
    /// `<root>\<Процесс>\<ГГГГ-ММ>\<файл>`
    ByProcessAndMonth,
    /// `<root>\<Месяц.Год>\<файл>`
    ByMonth,
}

impl ScreenshotFolderMode {
    pub const ALL: [ScreenshotFolderMode; 2] = [
        ScreenshotFolderMode::ByProcessAndMonth,
        ScreenshotFolderMode::ByMonth,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            ScreenshotFolderMode::ByProcessAndMonth => "Процесс \\ ГГГГ-ММ",
            ScreenshotFolderMode::ByMonth => "Месяц.Год",
        }
    }
}

impl ScreenshotFormat {
    pub const ALL: [ScreenshotFormat; 3] = [
        ScreenshotFormat::Png,
        ScreenshotFormat::WebP,
        ScreenshotFormat::Jpeg,
    ];

    #[inline]
    pub const fn extension(self) -> &'static str {
        match self {
            ScreenshotFormat::WebP => "webp",
            ScreenshotFormat::Png => "png",
            ScreenshotFormat::Jpeg => "jpg",
        }
    }

    #[inline]
    pub const fn display_name(self) -> &'static str {
        match self {
            ScreenshotFormat::WebP => "WebP",
            ScreenshotFormat::Png => "PNG",
            ScreenshotFormat::Jpeg => "JPEG",
        }
    }

    #[inline]
    pub const fn supports_quality(self) -> bool {
        matches!(self, ScreenshotFormat::WebP | ScreenshotFormat::Jpeg)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageViewerWheelMode {
    Zoom,
    Navigate,
}

impl ImageViewerWheelMode {
    pub const ALL: [ImageViewerWheelMode; 2] = [
        ImageViewerWheelMode::Zoom,
        ImageViewerWheelMode::Navigate,
    ];

    #[inline]
    pub const fn display_name(self) -> &'static str {
        match self {
            ImageViewerWheelMode::Zoom => "Масштаб",
            ImageViewerWheelMode::Navigate => "Листать",
        }
    }
}

fn default_image_viewer_wheel_mode() -> ImageViewerWheelMode {
    ImageViewerWheelMode::Zoom
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageEditorLaunchMode {
    ClipboardOrBlank,
    FileDialog,
    Blank,
}

impl ImageEditorLaunchMode {
    pub const ALL: [ImageEditorLaunchMode; 3] = [
        ImageEditorLaunchMode::ClipboardOrBlank,
        ImageEditorLaunchMode::FileDialog,
        ImageEditorLaunchMode::Blank,
    ];

    #[inline]
    pub const fn display_name(self) -> &'static str {
        match self {
            ImageEditorLaunchMode::ClipboardOrBlank => "Буфер / холст",
            ImageEditorLaunchMode::FileDialog => "Выбор файла",
            ImageEditorLaunchMode::Blank => "Чистый холст",
        }
    }
}

fn default_image_editor_launch_mode() -> ImageEditorLaunchMode {
    ImageEditorLaunchMode::ClipboardOrBlank
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapModifier {
    Alt,
    Win,
    CtrlAlt,
    WinAlt,
}

impl SnapModifier {
    pub const ALL: [SnapModifier; 4] = [
        SnapModifier::Alt,
        SnapModifier::Win,
        SnapModifier::CtrlAlt,
        SnapModifier::WinAlt,
    ];

    #[inline]
    pub const fn display_name(self) -> &'static str {
        match self {
            SnapModifier::Alt => "Alt",
            SnapModifier::Win => "Win",
            SnapModifier::CtrlAlt => "Ctrl+Alt",
            SnapModifier::WinAlt => "Win+Alt",
        }
    }

    #[inline]
    pub const fn to_mod_mask(self) -> u8 {
        match self {
            SnapModifier::Alt => MOD_ALT,
            SnapModifier::Win => MOD_WIN,
            SnapModifier::CtrlAlt => MOD_CTRL | MOD_ALT,
            SnapModifier::WinAlt => MOD_WIN | MOD_ALT,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapMouseAction {
    None,
    DragWindow,
    ResizeWindow,
    OpenActionMenu,
    ToggleAlwaysOnTop,
    ToggleCompactBorderless,
    CenterWindow,
    LowerWindow,
    ToggleRollWindow,
    MinimizeOtherWindows,
}

impl SnapMouseAction {
    pub const ALL: [SnapMouseAction; 10] = [
        SnapMouseAction::None,
        SnapMouseAction::DragWindow,
        SnapMouseAction::ResizeWindow,
        SnapMouseAction::OpenActionMenu,
        SnapMouseAction::ToggleAlwaysOnTop,
        SnapMouseAction::ToggleCompactBorderless,
        SnapMouseAction::CenterWindow,
        SnapMouseAction::LowerWindow,
        SnapMouseAction::ToggleRollWindow,
        SnapMouseAction::MinimizeOtherWindows,
    ];

    #[inline]
    pub const fn display_name(self) -> &'static str {
        match self {
            SnapMouseAction::None => "Отключено",
            SnapMouseAction::DragWindow => "Перетаскивать окно",
            SnapMouseAction::ResizeWindow => "Изменять размер",
            SnapMouseAction::OpenActionMenu => "Меню действий",
            SnapMouseAction::ToggleAlwaysOnTop => "Поверх всех окон",
            SnapMouseAction::ToggleCompactBorderless => "Без рамки (компактно)",
            SnapMouseAction::CenterWindow => "Центрировать окно",
            SnapMouseAction::LowerWindow => "На задний план",
            SnapMouseAction::ToggleRollWindow => "Свернуть в заголовок",
            SnapMouseAction::MinimizeOtherWindows => "Свернуть остальные",
        }
    }

    #[inline]
    pub const fn to_u8(self) -> u8 {
        match self {
            SnapMouseAction::None => 0,
            SnapMouseAction::DragWindow => 1,
            SnapMouseAction::ResizeWindow => 2,
            SnapMouseAction::OpenActionMenu => 3,
            SnapMouseAction::ToggleAlwaysOnTop => 4,
            SnapMouseAction::ToggleCompactBorderless => 5,
            SnapMouseAction::CenterWindow => 6,
            SnapMouseAction::LowerWindow => 7,
            SnapMouseAction::ToggleRollWindow => 8,
            SnapMouseAction::MinimizeOtherWindows => 9,
        }
    }

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => SnapMouseAction::DragWindow,
            2 => SnapMouseAction::ResizeWindow,
            3 => SnapMouseAction::OpenActionMenu,
            4 => SnapMouseAction::ToggleAlwaysOnTop,
            5 => SnapMouseAction::ToggleCompactBorderless,
            6 => SnapMouseAction::CenterWindow,
            7 => SnapMouseAction::LowerWindow,
            8 => SnapMouseAction::ToggleRollWindow,
            9 => SnapMouseAction::MinimizeOtherWindows,
            _ => SnapMouseAction::None,
        }
    }
}

fn default_window_snap_distance_px() -> u8 {
    10
}

fn default_window_snap_modifier() -> SnapModifier {
    SnapModifier::Alt
}

fn default_window_snap_lmb() -> SnapMouseAction {
    SnapMouseAction::DragWindow
}

fn default_window_snap_rmb() -> SnapMouseAction {
    SnapMouseAction::ResizeWindow
}

fn default_window_snap_mmb() -> SnapMouseAction {
    SnapMouseAction::OpenActionMenu
}

fn default_window_snap_none() -> SnapMouseAction {
    SnapMouseAction::None
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    // Dynamic module master switches — when `false`, the daemon physically unloads the
    // corresponding threads, Win32 hooks, SQLite handles, and proxy windows (0 RAM / 0 CPU).
    #[serde(default = "default_true")]
    pub enable_titlebar_gestures: bool,
    #[serde(default = "default_true")]
    pub enable_hotkeys: bool,
    #[serde(default = "default_true")]
    pub enable_free_cursor_module: bool,
    #[serde(default = "default_true")]
    pub enable_alt_tab_module: bool,
    #[serde(default = "default_true")]
    pub enable_screenshots_module: bool,
    #[serde(default = "default_true")]
    pub enable_image_viewer_module: bool,
    #[serde(default = "default_true")]
    pub enable_image_editor_module: bool,
    #[serde(default = "default_true")]
    pub enable_launcher_module: bool,
    #[serde(default)]
    pub launcher_folders: Vec<String>,
    #[serde(default)]
    pub launcher_excluded_folders: Vec<String>,
    #[serde(default)]
    pub launcher_excluded_patterns: Vec<String>,
    #[serde(default = "default_true")]
    pub launcher_respect_gitignore: bool,
    #[serde(default = "default_launcher_max_results")]
    pub launcher_max_results: u8,
    #[serde(default = "default_true")]
    pub launcher_index_recent: bool,
    #[serde(default = "default_true")]
    pub image_viewer_single_instance: bool,
    #[serde(default = "default_image_viewer_wheel_mode")]
    pub image_viewer_wheel_mode: ImageViewerWheelMode,
    #[serde(default = "default_true")]
    pub image_viewer_checkerboard: bool,
    #[serde(default = "default_true")]
    pub image_editor_cut_transparent: bool,
    #[serde(default = "default_true")]
    pub image_editor_checkerboard: bool,
    #[serde(default = "default_image_editor_launch_mode")]
    pub image_editor_launch_mode: ImageEditorLaunchMode,
    #[serde(default = "default_screenshot_format")]
    pub image_editor_default_format: ScreenshotFormat,
    #[serde(default)]
    pub enable_secondary_taskbar_fade: bool,
    #[serde(default = "default_secondary_taskbar_idle_alpha")]
    pub secondary_taskbar_idle_alpha: u8,
    #[serde(default = "default_secondary_taskbar_leave_delay_ms")]
    pub secondary_taskbar_leave_delay_ms: u32,
    #[serde(default = "default_taskbar_monitor_mode")]
    pub secondary_taskbar_monitor_mode: TaskbarMonitorMode,
    #[serde(default)]
    pub secondary_taskbar_monitor_id: String,
    #[serde(default)]
    pub screenshots_dir: String,
    #[serde(default = "default_screenshot_folder_mode")]
    pub screenshots_folder_mode: ScreenshotFolderMode,
    #[serde(default = "default_true")]
    pub screenshots_copy_to_clipboard: bool,
    #[serde(default = "default_screenshot_format")]
    pub screenshots_format: ScreenshotFormat,
    #[serde(default = "default_screenshot_quality")]
    pub screenshots_quality: u8,
    #[serde(default = "default_screenshots_preview_duration_sec")]
    pub screenshots_preview_duration_sec: u8,
    #[serde(default)]
    pub screenshots_delay_sec: u8,

    #[serde(default = "default_true")]
    pub enable_middle_click_transfer: bool,
    #[serde(default = "default_true")]
    pub enable_wheel_opacity: bool,
    #[serde(default = "default_transfer_trigger")]
    pub transfer_trigger: String,
    #[serde(default = "default_opacity_up_trigger")]
    pub opacity_up_trigger: String,
    #[serde(default = "default_opacity_down_trigger")]
    pub opacity_down_trigger: String,
    #[serde(default = "default_free_cursor_interval_ms")]
    pub free_cursor_interval_ms: u64,
    #[serde(default = "default_true")]
    pub run_at_startup: bool,
    #[serde(default = "default_true")]
    pub auto_create_start_menu_shortcuts: bool,
    #[serde(default = "default_alt_tab_mode")]
    pub alt_tab_mode: AltTabPositionMode,
    #[serde(default)]
    pub alt_tab_monitor_id: String,
    #[serde(default = "default_true")]
    pub remember_window_positions: bool,
    #[serde(default = "default_true")]
    pub enable_window_snap_module: bool,
    #[serde(default = "default_true")]
    pub window_snap_enabled: bool,
    #[serde(default = "default_window_snap_distance_px")]
    pub window_snap_distance_px: u8,
    #[serde(default = "default_true")]
    pub window_snap_to_screen: bool,
    #[serde(default = "default_true")]
    pub window_snap_to_windows: bool,
    #[serde(default = "default_true")]
    pub window_snap_shift_bypass: bool,
    #[serde(default = "default_window_snap_modifier")]
    pub window_snap_modifier: SnapModifier,
    #[serde(default = "default_window_snap_lmb")]
    pub window_snap_lmb_action: SnapMouseAction,
    #[serde(default = "default_window_snap_rmb")]
    pub window_snap_rmb_action: SnapMouseAction,
    #[serde(default = "default_window_snap_mmb")]
    pub window_snap_mmb_action: SnapMouseAction,
    #[serde(default = "default_window_snap_none")]
    pub window_snap_x1_action: SnapMouseAction,
    #[serde(default = "default_window_snap_none")]
    pub window_snap_x2_action: SnapMouseAction,
    #[serde(default = "default_excluded_classes")]
    pub excluded_classes: Vec<String>,
    #[serde(default = "default_window_memory_exclusions")]
    pub window_memory_exclusions: Vec<String>,
    #[serde(default = "default_hotkeys")]
    pub hotkeys: HashMap<String, CommandAction>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            enable_titlebar_gestures: true,
            enable_hotkeys: true,
            enable_free_cursor_module: true,
            enable_alt_tab_module: true,
            enable_screenshots_module: true,
            enable_image_viewer_module: true,
            enable_image_editor_module: true,
            enable_launcher_module: true,
            launcher_folders: Vec::new(),
            launcher_excluded_folders: Vec::new(),
            launcher_excluded_patterns: Vec::new(),
            launcher_respect_gitignore: true,
            launcher_max_results: default_launcher_max_results(),
            launcher_index_recent: true,
            image_viewer_single_instance: true,
            image_viewer_wheel_mode: default_image_viewer_wheel_mode(),
            image_viewer_checkerboard: true,
            image_editor_cut_transparent: true,
            image_editor_checkerboard: true,
            image_editor_launch_mode: default_image_editor_launch_mode(),
            image_editor_default_format: default_screenshot_format(),
            enable_secondary_taskbar_fade: false,
            secondary_taskbar_idle_alpha: default_secondary_taskbar_idle_alpha(),
            secondary_taskbar_leave_delay_ms: default_secondary_taskbar_leave_delay_ms(),
            secondary_taskbar_monitor_mode: default_taskbar_monitor_mode(),
            secondary_taskbar_monitor_id: String::new(),
            screenshots_dir: String::new(),
            screenshots_folder_mode: default_screenshot_folder_mode(),
            screenshots_copy_to_clipboard: true,
            screenshots_format: default_screenshot_format(),
            screenshots_quality: default_screenshot_quality(),
            screenshots_preview_duration_sec: default_screenshots_preview_duration_sec(),
            screenshots_delay_sec: 0,
            enable_middle_click_transfer: true,
            enable_wheel_opacity: true,
            transfer_trigger: default_transfer_trigger(),
            opacity_up_trigger: default_opacity_up_trigger(),
            opacity_down_trigger: default_opacity_down_trigger(),
            free_cursor_interval_ms: default_free_cursor_interval_ms(),
            run_at_startup: true,
            auto_create_start_menu_shortcuts: true,
            alt_tab_mode: default_alt_tab_mode(),
            alt_tab_monitor_id: String::new(),
            remember_window_positions: true,
            enable_window_snap_module: true,
            window_snap_enabled: true,
            window_snap_distance_px: default_window_snap_distance_px(),
            window_snap_to_screen: true,
            window_snap_to_windows: true,
            window_snap_shift_bypass: true,
            window_snap_modifier: default_window_snap_modifier(),
            window_snap_lmb_action: default_window_snap_lmb(),
            window_snap_rmb_action: default_window_snap_rmb(),
            window_snap_mmb_action: default_window_snap_mmb(),
            window_snap_x1_action: default_window_snap_none(),
            window_snap_x2_action: default_window_snap_none(),
            excluded_classes: default_excluded_classes(),
            window_memory_exclusions: default_window_memory_exclusions(),
            hotkeys: default_hotkeys(),
        }
    }
}

impl AppConfig {
    /// Resolves `file_name` next to the executable image (with fallback to
    /// `%APPDATA%\Easilith\<file_name>` when `<exe_dir>` is read-only), rejects symlink targets,
    /// enforces a 256 KB cap, and avoids clobbering malformed user configs.
    pub fn load_or_default(file_name: &str) -> Self {
        Self::load_or_default_with_warning(file_name).0
    }

    /// Loads configuration with the same portable-first / AppData-fallback rules as `windows.db`
    /// and `launcher.db`, returning an optional user-facing warning message if an existing
    /// `config.toml` failed validation or TOML parsing.
    pub fn load_or_default_with_warning(file_name: &str) -> (Self, Option<String>) {
        let portable_path = resolve_config_path(file_name);
        let appdata_path = resolve_appdata_config_path(file_name);

        let portable_exists = fs::symlink_metadata(&portable_path).is_ok();
        let appdata_exists = appdata_path
            .as_ref()
            .is_some_and(|p| fs::symlink_metadata(p).is_ok());

        let target_path = match (portable_exists, appdata_exists, appdata_path.as_ref()) {
            (true, true, Some(ap)) if !is_existing_file_writable(&portable_path) => ap.clone(),
            (true, _, _) => portable_path,
            (false, true, Some(ap)) => ap.clone(),
            (false, false, _) => {
                let default_cfg = Self::default();
                let _ = default_cfg.save(file_name);
                return (default_cfg, None);
            }
            (false, true, None) => portable_path,
        };

        Self::load_from_checked_path(&target_path)
    }

    fn load_from_checked_path(path: &Path) -> (Self, Option<String>) {
        if reject_symlink_path(path, "Refusing to read config through a symbolic link").is_err() {
            return (
                Self::default(),
                Some(
                    "Файл config.toml является символической ссылкой или расположен в небезопасном каталоге. Используются настройки по умолчанию."
                        .into(),
                ),
            );
        }

        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return (
                        Self::default(),
                        Some(
                            "Некорректный тип файла config.toml. Используются настройки по умолчанию."
                                .into(),
                        ),
                    );
                }
                if meta.len() > MAX_CONFIG_FILE_BYTES {
                    return (
                        Self::default(),
                        Some(
                            "Файл config.toml превышает лимит 256 КБ. Используются настройки по умолчанию; исходный файл сохранён."
                                .into(),
                        ),
                    );
                }
                match fs::read_to_string(path) {
                    Ok(raw) => match toml::from_str::<Self>(&raw) {
                        Ok(mut parsed) => {
                            parsed.sanitize();
                            (parsed, None)
                        }
                        Err(err) => {
                            // Preserve an existing malformed config instead of silently overwriting it.
                            let detail = format_toml_parse_error(&err);
                            (
                                Self::default(),
                                Some(format!(
                                    "Ошибка разбора config.toml ({}). Используются настройки по умолчанию; исходный файл не перезаписан.",
                                    detail
                                )),
                            )
                        }
                    },
                    Err(err) => (
                        Self::default(),
                        Some(format!(
                            "Не удалось прочитать config.toml ({}). Используются настройки по умолчанию.",
                            err
                        )),
                    ),
                }
            }
            Err(err) => (
                Self::default(),
                Some(format!(
                    "Не удалось открыть config.toml ({}). Используются настройки по умолчанию.",
                    err
                )),
            ),
        }
    }

    #[inline]
    pub fn effective_middle_click_transfer(&self) -> bool {
        self.enable_titlebar_gestures && self.enable_middle_click_transfer
    }

    #[inline]
    pub fn effective_wheel_opacity(&self) -> bool {
        self.enable_titlebar_gestures && self.enable_wheel_opacity
    }

    #[inline]
    pub fn effective_alt_tab_mode(&self) -> AltTabPositionMode {
        if self.enable_alt_tab_module {
            self.alt_tab_mode
        } else {
            AltTabPositionMode::System
        }
    }

    /// Returns `true` only when at least one active titlebar gesture uses a mouse trigger.
    pub fn titlebar_needs_mouse_hook(&self) -> bool {
        let mut needed = false;
        if self.effective_middle_click_transfer() {
            needed |= !matches!(self.parsed_transfer_trigger().input, TriggerInput::Key(_));
        }
        if self.effective_wheel_opacity() {
            needed |= !matches!(self.parsed_opacity_up_trigger().input, TriggerInput::Key(_));
            needed |= !matches!(
                self.parsed_opacity_down_trigger().input,
                TriggerInput::Key(_)
            );
        }
        needed
    }

    /// Returns `true` when the WindowSnap module has at least one modifier+mouse action bound.
    #[inline]
    pub fn window_snap_needs_mouse_hook(&self) -> bool {
        self.enable_window_snap_module
            && (self.window_snap_lmb_action != SnapMouseAction::None
                || self.window_snap_rmb_action != SnapMouseAction::None
                || self.window_snap_mmb_action != SnapMouseAction::None
                || self.window_snap_x1_action != SnapMouseAction::None
                || self.window_snap_x2_action != SnapMouseAction::None)
    }

    /// Returns `true` only when at least one active gesture, secondary taskbar fade, or
    /// WindowSnap mouse binding needs `WH_MOUSE_LL`.
    pub fn needs_mouse_hook(&self) -> bool {
        self.titlebar_needs_mouse_hook()
            || self.window_snap_needs_mouse_hook()
            || (self.enable_secondary_taskbar_fade
                && crate::secondary_taskbar::needs_mouse_hook())
    }

    /// Returns `true` if `action` is currently permitted by its owning feature module switch.
    #[inline]
    pub fn is_hotkey_action_enabled(&self, action: CommandAction) -> bool {
        if action == CommandAction::ToggleFreeCursor {
            return self.enable_free_cursor_module;
        }
        if action == CommandAction::ToggleLauncher {
            return self.enable_launcher_module;
        }
        if action == CommandAction::OpenImageEditor {
            return self.enable_image_editor_module;
        }
        if action.is_screenshot_action() {
            return self.enable_screenshots_module;
        }
        if action.is_window_snap_action() {
            return self.enable_window_snap_module;
        }
        self.enable_hotkeys
    }

    /// Returns `true` when window-management hotkeys are enabled and at least one is bound.
    pub fn has_active_window_hotkeys(&self) -> bool {
        self.enable_hotkeys
            && CommandAction::ALL
                .iter()
                .any(|&action| action.is_window_action() && self.hotkey_for_action(action).is_some())
    }

    /// Returns `true` when WindowSnap hotkeys are enabled and at least one is bound.
    pub fn has_active_window_snap_hotkeys(&self) -> bool {
        self.enable_window_snap_module
            && CommandAction::ALL.iter().any(|&action| {
                action.is_window_snap_action() && self.hotkey_for_action(action).is_some()
            })
    }

    /// Returns `true` when screenshot hotkeys are enabled and at least one is bound.
    pub fn has_active_screenshot_hotkeys(&self) -> bool {
        self.enable_screenshots_module
            && CommandAction::ALL
                .iter()
                .any(|&action| action.is_screenshot_action() && self.hotkey_for_action(action).is_some())
    }

    /// Returns `true` when at least one non-disabled hotkey action needs `WH_KEYBOARD_LL`
    /// (excluding screenshot hotkeys already registered via native Win32 `RegisterHotKey`).
    pub fn has_active_hook_hotkeys(&self, native_screenshot_mask: u8) -> bool {
        CommandAction::ALL.iter().any(|&action| {
            if !self.is_hotkey_action_enabled(action) || self.hotkey_for_action(action).is_none() {
                return false;
            }
            if let Some(bit) = action.screenshot_bit() {
                if (native_screenshot_mask & bit) != 0 {
                    return false;
                }
            }
            true
        })
    }

    /// Resolves the effective screenshots output directory: configured custom path if non-empty,
    /// otherwise the portable `Screenshots` folder next to the executable (`<exe_dir>\Screenshots`).
    pub fn effective_screenshots_dir(&self) -> PathBuf {
        let trimmed = self.screenshots_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
        default_screenshots_dir()
    }

    /// Returns `true` when at least one active titlebar gesture is bound to a keyboard key.
    pub fn titlebar_needs_keyboard_hook(&self) -> bool {
        (self.effective_middle_click_transfer()
            && matches!(self.parsed_transfer_trigger().input, TriggerInput::Key(_)))
            || (self.effective_wheel_opacity()
                && (matches!(self.parsed_opacity_up_trigger().input, TriggerInput::Key(_))
                    || matches!(
                        self.parsed_opacity_down_trigger().input,
                        TriggerInput::Key(_)
                    )))
    }

    /// Returns `true` only when active hook-backed hotkeys, All-Monitors Alt+Tab,
    /// or keyboard titlebar triggers need `WH_KEYBOARD_LL`.
    pub fn needs_keyboard_hook_for_mask(&self, native_screenshot_mask: u8) -> bool {
        self.has_active_hook_hotkeys(native_screenshot_mask)
            || self.effective_alt_tab_mode() == AltTabPositionMode::AllMonitors
            || self.titlebar_needs_keyboard_hook()
    }

    #[inline]
    pub fn needs_alt_tab_controller(&self) -> bool {
        self.enable_alt_tab_module && self.alt_tab_mode != AltTabPositionMode::System
    }

    #[inline]
    pub fn needs_window_memory_controller(&self) -> bool {
        self.remember_window_positions
    }

    #[inline]
    pub fn needs_window_snap_controller(&self) -> bool {
        self.enable_window_snap_module
            && self.window_snap_enabled
            && (self.window_snap_to_screen || self.window_snap_to_windows)
    }

    /// Validates, bounds, and canonicalizes all fields (including untrusted TOML/IPC inputs).
    pub fn sanitize(&mut self) {
        self.free_cursor_interval_ms = self.free_cursor_interval_ms.clamp(8, 250);
        self.window_snap_distance_px = self.window_snap_distance_px.clamp(4, 32);
        self.secondary_taskbar_idle_alpha = self.secondary_taskbar_idle_alpha.clamp(1, 255);
        self.secondary_taskbar_leave_delay_ms = self.secondary_taskbar_leave_delay_ms.min(5000);
        self.screenshots_quality = self.screenshots_quality.clamp(50, 100);
        if self.screenshots_preview_duration_sec != 0 {
            self.screenshots_preview_duration_sec = self.screenshots_preview_duration_sec.clamp(2, 15);
        }
        self.screenshots_delay_sec = self.screenshots_delay_sec.min(10);

        let trimmed_shots_dir = self.screenshots_dir.trim();
        if trimmed_shots_dir.len() > 1024
            || trimmed_shots_dir.chars().any(|c| c.is_control())
        {
            self.screenshots_dir.clear();
        } else if trimmed_shots_dir.len() != self.screenshots_dir.len() {
            self.screenshots_dir = trimmed_shots_dir.to_string();
        }

        self.transfer_trigger = TitlebarTrigger::parse(&self.transfer_trigger)
            .map(TitlebarTrigger::format_canonical)
            .unwrap_or_else(default_transfer_trigger);
        self.opacity_up_trigger = TitlebarTrigger::parse(&self.opacity_up_trigger)
            .map(TitlebarTrigger::format_canonical)
            .unwrap_or_else(default_opacity_up_trigger);
        self.opacity_down_trigger = TitlebarTrigger::parse(&self.opacity_down_trigger)
            .map(TitlebarTrigger::format_canonical)
            .unwrap_or_else(default_opacity_down_trigger);

        let trimmed_mon = self.alt_tab_monitor_id.trim();
        if trimmed_mon.len() > MAX_IDENTIFIER_LEN
            || trimmed_mon.chars().any(|c| c.is_control())
        {
            self.alt_tab_monitor_id.clear();
            if self.alt_tab_mode == AltTabPositionMode::SpecificMonitor {
                self.alt_tab_mode = AltTabPositionMode::System;
            }
        } else if trimmed_mon.len() != self.alt_tab_monitor_id.len() {
            self.alt_tab_monitor_id = trimmed_mon.to_string();
        }

        let trimmed_tb_mon = self.secondary_taskbar_monitor_id.trim();
        if trimmed_tb_mon.len() > MAX_IDENTIFIER_LEN
            || trimmed_tb_mon.chars().any(|c| c.is_control())
            || (self.secondary_taskbar_monitor_mode == TaskbarMonitorMode::SpecificMonitor
                && trimmed_tb_mon.is_empty())
        {
            self.secondary_taskbar_monitor_id.clear();
            if self.secondary_taskbar_monitor_mode == TaskbarMonitorMode::SpecificMonitor {
                self.secondary_taskbar_monitor_mode = TaskbarMonitorMode::AllSecondary;
            }
        } else if trimmed_tb_mon.len() != self.secondary_taskbar_monitor_id.len() {
            self.secondary_taskbar_monitor_id = trimmed_tb_mon.to_string();
        }

        sanitize_string_list(&mut self.excluded_classes);
        sanitize_string_list(&mut self.window_memory_exclusions);
        self.launcher_max_results = self.launcher_max_results.clamp(5, 10);
        sanitize_folder_list(&mut self.launcher_folders);
        sanitize_folder_list(&mut self.launcher_excluded_folders);
        sanitize_pattern_list(&mut self.launcher_excluded_patterns);

        // Validate and canonicalize hotkeys: reject unparseable/bare keys, deduplicate actions and key combos.
        let mut clean_hotkeys: HashMap<String, CommandAction> =
            HashMap::with_capacity(CommandAction::ALL.len());
        let mut seen_actions = [false; CommandAction::ALL.len()];
        let mut seen_packed: Vec<u32> = Vec::with_capacity(CommandAction::ALL.len());
        for (spec, action) in self.hotkeys.drain() {
            if spec.len() > 64 {
                continue;
            }
            let Some(binding) = HotkeyBinding::parse(&spec) else {
                continue;
            };
            let packed = binding.pack();
            let idx = action.index();
            if seen_actions[idx] || seen_packed.contains(&packed) {
                continue;
            }
            seen_actions[idx] = true;
            seen_packed.push(packed);
            clean_hotkeys.insert(binding.format_canonical(), action);
        }
        self.hotkeys = clean_hotkeys;
    }

    pub fn save(&self, file_name: &str) -> std::io::Result<()> {
        let serialized = toml::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let portable_path = resolve_config_path(file_name);

        match try_save_config_bytes(&portable_path, serialized.as_bytes()) {
            Ok(()) => Ok(()),
            Err(SaveAttemptError::Symlink(err)) => Err(err),
            Err(SaveAttemptError::Io(err)) if is_readonly_or_access_denied(&err) => {
                let Some(appdata_path) = resolve_appdata_config_path(file_name) else {
                    return Err(err);
                };
                if let Some(app_dir) = appdata_path.parent() {
                    reject_symlink_path(
                        app_dir,
                        "Refusing to create AppData config directory through a symbolic link",
                    )?;
                    fs::create_dir_all(app_dir)?;
                    reject_symlink_path(
                        app_dir,
                        "Refusing to write config into a symlinked AppData directory",
                    )?;
                }
                try_save_config_bytes(&appdata_path, serialized.as_bytes()).map_err(|e| match e {
                    SaveAttemptError::Symlink(io_err) | SaveAttemptError::Io(io_err) => io_err,
                })
            }
            Err(SaveAttemptError::Io(err)) => Err(err),
        }
    }

    pub fn hotkey_for_action(&self, target: CommandAction) -> Option<HotkeyBinding> {
        self.hotkeys
            .iter()
            .find(|(_, &action)| action == target)
            .and_then(|(spec, _)| HotkeyBinding::parse(spec))
    }

    pub fn hotkey_label_for_action(&self, target: CommandAction) -> String {
        self.hotkey_for_action(target)
            .map(|b| b.format_display())
            .unwrap_or_else(|| "Не назначено".into())
    }

    pub fn parsed_transfer_trigger(&self) -> TitlebarTrigger {
        TitlebarTrigger::parse(&self.transfer_trigger)
            .unwrap_or_else(|| TitlebarTrigger::new(0, TriggerInput::MouseMiddle))
    }

    pub fn parsed_opacity_up_trigger(&self) -> TitlebarTrigger {
        TitlebarTrigger::parse(&self.opacity_up_trigger)
            .unwrap_or_else(|| TitlebarTrigger::new(0, TriggerInput::WheelUp))
    }

    pub fn parsed_opacity_down_trigger(&self) -> TitlebarTrigger {
        TitlebarTrigger::parse(&self.opacity_down_trigger)
            .unwrap_or_else(|| TitlebarTrigger::new(0, TriggerInput::WheelDown))
    }

    /// Assigns `binding` to `target` and removes any previous binding for `target`
    /// or any duplicate key combination assigned to another action.
    /// Returns `Some(conflicting_action)` if another action was unbound due to conflict.
    pub fn set_hotkey_for_action(
        &mut self,
        target: CommandAction,
        binding: HotkeyBinding,
    ) -> Option<CommandAction> {
        let mut displaced: Option<CommandAction> = None;

        self.hotkeys.retain(|spec, &mut act| {
            if act == target {
                return false;
            }
            if HotkeyBinding::parse(spec) == Some(binding) {
                displaced = Some(act);
                return false;
            }
            true
        });

        self.hotkeys.insert(binding.format_canonical(), target);
        displaced
    }

    /// Resets hotkey bindings for `actions` back to factory defaults without affecting unrelated
    /// modules' bindings (resolving any duplicate key conflict cleanly).
    pub fn reset_hotkeys_for_actions(&mut self, actions: &[CommandAction]) {
        let def = Self::default();
        for &action in actions {
            if let Some(binding) = def.hotkey_for_action(action) {
                let _ = self.set_hotkey_for_action(action, binding);
            } else {
                self.hotkeys.retain(|_, &mut act| act != action);
            }
        }
    }

    /// Checks whether `hwnd` matches any excluded Win32 class name or executable name.
    pub fn is_excluded(&self, hwnd: HWND) -> bool {
        if hwnd.0.is_null() {
            return true;
        }

        // SAFETY: Reads the window class name into a bounded stack array with zero heap allocation.
        unsafe {
            let mut class_buf = [0u16; 256];
            let len = GetClassNameW(hwnd, &mut class_buf) as usize;
            if len > 0 {
                let wide = &class_buf[..len];
                if self
                    .excluded_classes
                    .iter()
                    .any(|c| utf16_eq_ascii_ignore_case(wide, c))
                {
                    return true;
                }
            }
        }

        let has_exe_exclusions = self.excluded_classes.iter().any(|c| {
            let b = c.as_bytes();
            b.len() >= 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".exe")
        });
        if has_exe_exclusions {
            if let Some(exe_name) = query_window_exe_name(hwnd) {
                if self
                    .excluded_classes
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(&exe_name))
                {
                    return true;
                }
            }
        }

        false
    }

    /// Checks whether a window's `.exe` name or Win32 class name is excluded from
    /// automatic window position persistence/restoration.
    pub fn is_window_memory_excluded(&self, exe_name: &str, class_name: &str) -> bool {
        self.window_memory_exclusions
            .iter()
            .chain(self.excluded_classes.iter())
            .any(|entry| {
                entry.eq_ignore_ascii_case(exe_name) || entry.eq_ignore_ascii_case(class_name)
            })
    }
}

/// Zero-allocation exact comparison between a UTF-16 slice and an ASCII string literal.
#[inline]
pub fn utf16_eq_ascii(wide: &[u16], ascii: &str) -> bool {
    let bytes = ascii.as_bytes();
    if wide.len() != bytes.len() {
        return false;
    }
    wide.iter()
        .zip(bytes.iter())
        .all(|(&w, &b)| w == b as u16)
}

/// Zero-allocation ASCII case-insensitive comparison between a UTF-16 slice and a `&str`.
/// Falls back to exact UTF-16 code-unit matching for any non-ASCII codepoints.
#[inline]
pub fn utf16_eq_ascii_ignore_case(wide: &[u16], other: &str) -> bool {
    if other.is_ascii() {
        let bytes = other.as_bytes();
        if wide.len() != bytes.len() {
            return false;
        }
        return wide.iter().zip(bytes.iter()).all(|(&w, &b)| {
            w <= 0x7F && (w as u8).eq_ignore_ascii_case(&b)
        });
    }
    let mut it = other.encode_utf16();
    for &w in wide {
        let Some(o) = it.next() else {
            return false;
        };
        if w <= 0x7F && o <= 0x7F {
            if !(w as u8).eq_ignore_ascii_case(&(o as u8)) {
                return false;
            }
        } else if w != o {
            return false;
        }
    }
    it.next().is_none()
}

fn sanitize_string_list(list: &mut Vec<String>) {
    let mut clean: Vec<String> = Vec::with_capacity(list.len().min(MAX_EXCLUSION_ITEMS));
    for entry in list.drain(..) {
        let trimmed = entry.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_IDENTIFIER_LEN
            || trimmed
                .chars()
                .any(|c| c.is_control() || c == '\\' || c == '/')
        {
            continue;
        }
        if clean.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
            continue;
        }
        clean.push(trimmed.to_string());
        if clean.len() >= MAX_EXCLUSION_ITEMS {
            break;
        }
    }
    *list = clean;
}

pub(crate) const MAX_LAUNCHER_FOLDERS: usize = 32;
const MAX_LAUNCHER_FOLDER_LEN: usize = 512;
pub(crate) const MAX_LAUNCHER_EXCLUDED_PATTERNS: usize = 64;
pub(crate) const MAX_LAUNCHER_PATTERN_LEN: usize = 64;

fn sanitize_folder_list(list: &mut Vec<String>) {
    let mut clean: Vec<String> = Vec::with_capacity(list.len().min(MAX_LAUNCHER_FOLDERS));
    for entry in list.drain(..) {
        let trimmed = entry.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_LAUNCHER_FOLDER_LEN
            || trimmed.chars().any(|c| c.is_control())
            || trimmed.starts_with(r"\\")
        {
            continue;
        }
        // Normalize trailing backslashes except for drive roots like `C:\`.
        let mut normalized = trimmed.replace('/', "\\");
        while normalized.len() > 3 && normalized.ends_with('\\') {
            normalized.pop();
        }
        if normalized.len() == 2 && normalized.as_bytes()[1] == b':' {
            normalized.push('\\');
        }
        if normalized.is_empty() {
            continue;
        }
        let norm_lower = normalized.to_lowercase();
        if clean
            .iter()
            .any(|existing| existing.to_lowercase() == norm_lower)
        {
            continue;
        }
        clean.push(normalized);
        if clean.len() >= MAX_LAUNCHER_FOLDERS {
            break;
        }
    }
    *list = clean;
}

/// Validates and normalizes a single user-supplied launcher exclusion pattern
/// (e.g. `*.iso`, `.psd`, `temp_*`, `backup`). Rejects overly broad catch-alls like `*` or `*.*`.
pub(crate) fn sanitize_single_launcher_pattern(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_LAUNCHER_PATTERN_LEN {
        return None;
    }
    if trimmed.chars().any(|c| {
        c.is_control() || matches!(c, '\\' | '/' | ':' | '"' | '<' | '>' | '|')
    }) {
        return None;
    }
    // Reject catch-all wildcards that would wipe out the entire index.
    let has_literal = trimmed.chars().any(|c| !matches!(c, '*' | '?' | '.'));
    if !has_literal {
        return None;
    }
    Some(trimmed.to_string())
}

fn sanitize_pattern_list(list: &mut Vec<String>) {
    let mut clean: Vec<String> =
        Vec::with_capacity(list.len().min(MAX_LAUNCHER_EXCLUDED_PATTERNS));
    for entry in list.drain(..) {
        let Some(norm) = sanitize_single_launcher_pattern(&entry) else {
            continue;
        };
        let norm_lower = norm.to_lowercase();
        if clean
            .iter()
            .any(|existing| existing.to_lowercase() == norm_lower)
        {
            continue;
        }
        clean.push(norm);
        if clean.len() >= MAX_LAUNCHER_EXCLUDED_PATTERNS {
            break;
        }
    }
    *list = clean;
}

pub(crate) fn reject_symlink_path(path: &Path, err_msg: &str) -> std::io::Result<()> {
    let mut cur: Option<&Path> = Some(path);
    while let Some(p) = cur {
        if p.as_os_str().is_empty() {
            break;
        }
        if is_dangerous_reparse_point(p) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                err_msg,
            ));
        }
        if p.parent().is_none() {
            break;
        }
        cur = p.parent();
    }
    Ok(())
}

enum SaveAttemptError {
    Symlink(std::io::Error),
    Io(std::io::Error),
}

fn is_readonly_or_access_denied(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        return true;
    }
    // Windows ERROR_ACCESS_DENIED (5) or ERROR_WRITE_PROTECT (19).
    matches!(err.raw_os_error(), Some(5) | Some(19))
}

fn is_existing_file_writable(path: &Path) -> bool {
    if reject_symlink_path(path, "Refusing symlink config").is_err() {
        return false;
    }
    let mut opts = OpenOptions::new();
    opts.write(true);
    #[cfg(windows)]
    opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    opts.open(path).is_ok()
}

fn format_toml_parse_error(err: &toml::de::Error) -> String {
    let raw = err.to_string();
    let first_line = raw
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("синтаксическая ошибка")
        .trim();
    first_line.chars().take(140).collect()
}

fn try_save_config_bytes(target_path: &Path, bytes: &[u8]) -> Result<(), SaveAttemptError> {
    reject_symlink_path(target_path, "Refusing to write config through a symbolic link")
        .map_err(SaveAttemptError::Symlink)?;

    let tmp_path = write_atomic_temp_config(target_path, bytes).map_err(SaveAttemptError::Io)?;
    // Re-check target immediately before rename to narrow TOCTOU window.
    if let Err(err) =
        reject_symlink_path(target_path, "Refusing to overwrite symbolic link config")
    {
        let _ = fs::remove_file(&tmp_path);
        return Err(SaveAttemptError::Symlink(err));
    }
    if let Err(err) = fs::rename(&tmp_path, target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(SaveAttemptError::Io(err));
    }
    Ok(())
}

pub(crate) fn resolve_config_path(file_name: &str) -> PathBuf {
    let clean_name = Path::new(file_name)
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("config.toml"));

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            return parent.join(clean_name);
        }
    }
    PathBuf::from(clean_name)
}

pub(crate) fn resolve_roaming_appdata_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(path) = query_known_folder_path(&FOLDERID_RoamingAppData) {
            return Some(path);
        }
    }
    std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn resolve_appdata_config_path(file_name: &str) -> Option<PathBuf> {
    let clean_name = Path::new(file_name)
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("config.toml"));
    resolve_roaming_appdata_dir().map(|dir| dir.join(APPDATA_SUBDIR).join(clean_name))
}

/// Resolves the default screenshots root folder next to the executable (`<exe_dir>\Screenshots`).
/// Process and monthly `<ИмяПроцесса>\<ГГГГ-ММ>` subfolders are created automatically on capture.
pub fn default_screenshots_dir() -> PathBuf {
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            return parent.join("Screenshots");
        }
    }
    PathBuf::from("Screenshots")
}

/// Fallback writable screenshots folder used only if saving into `<exe_dir>\Screenshots` fails
/// (for example, when the binary is placed in a read-only directory such as `Program Files`).
pub fn fallback_screenshots_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(path) = query_known_folder_path(&FOLDERID_Pictures) {
            return Some(path.join("Screenshots"));
        }
        if let Some(path) = query_known_folder_path(&FOLDERID_Documents) {
            return Some(path.join("Screenshots"));
        }
    }
    None
}

#[cfg(windows)]
pub(crate) fn query_known_folder_path(folder_id: &windows::core::GUID) -> Option<PathBuf> {
    // SAFETY: SHGetKnownFolderPath allocates a null-terminated UTF-16 string via CoTaskMemAlloc
    // which is always freed via CoTaskMemFree before returning.
    unsafe {
        let pwstr =
            SHGetKnownFolderPath(folder_id, KNOWN_FOLDER_FLAG(0), HANDLE::default()).ok()?;
        let result = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        let text = result?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    }
}

pub(crate) fn write_atomic_temp_config(target_path: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    reject_symlink_path(target_path, "Refusing to stage temp file in symlinked path")?;
    let parent = target_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    for attempt in 0u32..8 {
        let candidate = parent.join(format!("{}.{}_{:x}_{}.tmp", stem, pid, nanos, attempt));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(windows)]
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);

        match opts.open(&candidate) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&candidate);
                    return Err(err);
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Не удалось создать временный файл конфигурации",
    ))
}

/// Resolves only the executable file name (e.g. `"code.exe"`) for `hwnd` in a single Win32 syscall,
/// extracting the final path segment directly from the stack UTF-16 buffer without retaining full paths.
pub fn query_window_exe_name(hwnd: HWND) -> Option<String> {
    // SAFETY: Uses least-privilege PROCESS_QUERY_LIMITED_INFORMATION and closes handle via CloseHandle.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }

        let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;

        let ok = QueryFullProcessImageNameW(
            hproc,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(hproc);

        if !ok || size == 0 {
            return None;
        }

        let wide = &buf[..(size as usize).min(buf.len())];
        let name_start = wide
            .iter()
            .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)
            .map(|idx| idx + 1)
            .unwrap_or(0);
        let name_wide = &wide[name_start..];
        if name_wide.is_empty() {
            return None;
        }
        let exe_name = String::from_utf16_lossy(name_wide);
        if exe_name.is_empty() {
            return None;
        }
        Some(exe_name)
    }
}

fn autostart_sync_mutex() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Fast synchronous pre-check for autostart location validity (used before offloading
/// elevated `schtasks.exe` execution off UI threads).
pub fn validate_autostart_location() -> std::io::Result<()> {
    let exe_path = std::env::current_exe()?;
    verify_autostart_binary_location(&exe_path)
}

static AUTOSTART_SYNC_GEN: AtomicU64 = AtomicU64::new(0);

/// Non-blocking autostart synchronization for UI threads:
/// - Under standard user (`asInvoker`), updates `HKCU\...\Run` inline (~0.05 ms, zero subprocess).
/// - Under elevated Admin, validates location synchronously and executes `schtasks.exe` on a
///   short-lived background thread so neither the daemon nor Settings UI thread stalls.
pub fn sync_autostart_nonblocking(enabled: bool) -> std::io::Result<()> {
    sync_autostart_nonblocking_inner(enabled, false)
}

/// Same as `sync_autostart_nonblocking`, additionally surfacing a background warning toast
/// if elevated `schtasks.exe` execution fails after returning to the caller.
pub fn sync_autostart_nonblocking_notify(enabled: bool) -> std::io::Result<()> {
    sync_autostart_nonblocking_inner(enabled, true)
}

fn sync_autostart_nonblocking_inner(enabled: bool, notify_on_error: bool) -> std::io::Result<()> {
    if enabled {
        validate_autostart_location()?;
    }
    let sync_gen = AUTOSTART_SYNC_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    if !crate::ipc::is_process_elevated() {
        return sync_autostart(enabled);
    }
    let _ = std::thread::Builder::new()
        .name("easilith-autostart".into())
        .spawn(move || {
            if AUTOSTART_SYNC_GEN.load(Ordering::SeqCst) != sync_gen {
                return;
            }
            if let Err(err) = sync_autostart(enabled) {
                if notify_on_error && AUTOSTART_SYNC_GEN.load(Ordering::SeqCst) == sync_gen {
                    crate::ui_common::toast::notify_background_toast(
                        &crate::ui_common::toast::toast_warning(
                            "Ошибка автозагрузки",
                            format!("{}", err),
                        ),
                    );
                }
            }
        });
    Ok(())
}

/// Synchronizes Windows autostart:
/// - Elevated process: Task Scheduler (`HighestAvailable` logon trigger) + removes any stale `HKCU\...\Run`.
/// - Standard user (`asInvoker`): native `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` registry key
///   (avoids `Access Denied` from Task Scheduler `<LogonTrigger>` under standard privileges).
pub fn sync_autostart(enabled: bool) -> std::io::Result<()> {
    let _guard = autostart_sync_mutex().lock();
    let elevated = crate::ipc::is_process_elevated();
    let schtasks = schtasks_path();

    if !enabled {
        // Always clean up the per-user HKCU Run key first (instant, works for both standard & admin).
        let _ = remove_hkcu_run_autostart();

        // Only query/delete Task Scheduler entry when elevated (standard users cannot delete
        // elevated logon tasks and running schtasks.exe needlessly would fail with Access Denied).
        if !elevated {
            return Ok(());
        }

        // Idempotent check: skip `/Delete` if the task does not exist.
        let mut query_cmd = Command::new(&schtasks);
        query_cmd
            .args(["/Query", "/TN", AUTOSTART_TASK_NAME])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        query_cmd.creation_flags(CREATE_NO_WINDOW);

        if let Ok(status) = query_cmd.status() {
            if !status.success() {
                return Ok(());
            }
        }

        let mut delete_cmd = Command::new(&schtasks);
        delete_cmd
            .args(["/Delete", "/TN", AUTOSTART_TASK_NAME, "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        delete_cmd.creation_flags(CREATE_NO_WINDOW);

        let output = delete_cmd.output()?;
        if output.status.success() {
            return Ok(());
        }
        let detail = format_schtasks_error_detail(&output);
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("Не удалось удалить задачу автозагрузки ({})", detail),
        ));
    }

    let exe_path = std::env::current_exe()?;
    verify_autostart_binary_location(&exe_path)?;
    let exe_str = normalize_autostart_exe_str(&exe_path);

    if !elevated {
        return set_hkcu_run_autostart(&exe_str);
    }

    // Elevated mode uses Task Scheduler; remove any legacy HKCU\...\Run entry to avoid double launch.
    let _ = remove_hkcu_run_autostart();

    let work_dir = Path::new(&exe_str)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    // Idempotent check: if the task already exists with matching RunLevel and exact executable path,
    // skip writing a temporary XML file and avoid spawning `schtasks.exe /Create /F`.
    if is_autostart_task_up_to_date(&schtasks, &exe_str, elevated) {
        return Ok(());
    }

    // Prefer the canonical kernel token SID (`S-1-5-21-...`) so Task Scheduler never fails LSA
    // name translation on Microsoft Accounts, Entra ID / Azure AD, or localized usernames.
    let user_id = crate::ipc::current_user_sid_string().or_else(current_windows_user_id);

    let xml = build_autostart_task_xml(&exe_str, &work_dir, user_id.as_deref(), elevated);
    let utf16_bom = encode_utf16le_with_bom(&xml);

    // Write XML exclusively, then re-open strictly read-only (`FILE_SHARE_READ`) so `schtasks.exe`
    // can open it with deny-write sharing (no `ERROR_SHARING_VIOLATION`) while preventing tampering.
    let (xml_path, xml_file) = create_locked_temp_xml(&utf16_bom)?;

    let mut create_cmd = Command::new(&schtasks);
    create_cmd
        .args(["/Create", "/TN", AUTOSTART_TASK_NAME, "/XML"])
        .arg(&xml_path)
        .arg("/F")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    create_cmd.creation_flags(CREATE_NO_WINDOW);

    let run_result = create_cmd.output();
    drop(xml_file);
    let _ = fs::remove_file(&xml_path);

    let output = run_result?;
    if output.status.success() {
        Ok(())
    } else {
        let detail = format_schtasks_error_detail(&output);
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "Не удалось создать задачу автозагрузки в планировщике Windows ({})",
                detail
            ),
        ))
    }
}

fn normalize_autostart_exe_str(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        if !stripped.starts_with("UNC\\") {
            return stripped.to_owned();
        }
    }
    raw.into_owned()
}

#[cfg(windows)]
fn clear_hkcu_startup_approved() {
    let subkey: Vec<u16> = HKCU_STARTUP_APPROVED_RUN_SUBKEY
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let val_name: Vec<u16> = AUTOSTART_TASK_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: Best-effort removal of any stale Task Manager "Disabled" override under
    // `HKCU\...\Explorer\StartupApproved\Run` so Windows actually launches Easilith at logon.
    unsafe {
        let mut hkey: isize = 0;
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if rc == 0 && hkey != 0 {
            let _ = RegDeleteValueW(hkey, val_name.as_ptr());
            let _ = RegCloseKey(hkey);
        }
    }
}

#[cfg(windows)]
fn set_hkcu_run_autostart(exe_str: &str) -> std::io::Result<()> {
    let subkey: Vec<u16> = HKCU_RUN_SUBKEY
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let val_name: Vec<u16> = AUTOSTART_TASK_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let quoted = format!("\"{}\" {}", exe_str, AUTOSTART_ARG);
    let val_data: Vec<u16> = quoted.encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let mut hkey: isize = 0;
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            std::ptr::null_mut(),
            0, // REG_OPTION_NON_VOLATILE
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        );
        if rc != 0 || hkey == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "Не удалось открыть раздел автозагрузки HKCU\\...\\Run (код {})",
                    rc
                ),
            ));
        }
        let set_rc = RegSetValueExW(
            hkey,
            val_name.as_ptr(),
            0,
            REG_SZ,
            val_data.as_ptr().cast(),
            (val_data.len() * std::mem::size_of::<u16>()) as u32,
        );
        let _ = RegCloseKey(hkey);
        if set_rc == 0 {
            clear_hkcu_startup_approved();
            Ok(())
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "Не удалось записать параметр автозагрузки в реестр (код {})",
                    set_rc
                ),
            ))
        }
    }
}

#[cfg(not(windows))]
fn set_hkcu_run_autostart(_exe_str: &str) -> std::io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn remove_hkcu_run_autostart() -> std::io::Result<()> {
    let subkey: Vec<u16> = HKCU_RUN_SUBKEY
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let val_name: Vec<u16> = AUTOSTART_TASK_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut hkey: isize = 0;
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if rc == 0 && hkey != 0 {
            let _ = RegDeleteValueW(hkey, val_name.as_ptr());
            let _ = RegCloseKey(hkey);
        }
    }
    clear_hkcu_startup_approved();
    Ok(())
}

#[cfg(not(windows))]
fn remove_hkcu_run_autostart() -> std::io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn is_dangerous_reparse_point(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;

    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) == 0 {
        return false;
    }

    // Allow non-surrogate reparse points such as Windows 10/11 OneDrive Cloud Files
    // (`IO_REPARSE_TAG_CLOUD*`), WOF compression, or NTFS dedup, while strictly rejecting
    // name-surrogate redirections (symlinks, junctions, mount points).
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: Opens metadata-only handle (`FILE_READ_ATTRIBUTES`) without traversing reparse
    // points, queries `FileAttributeTagInfo`, and unconditionally closes the handle.
    let reparse_tag = unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            0,
        );
        if handle == INVALID_HANDLE_VAL || handle == 0 {
            None
        } else {
            let mut info = FileAttributeTagInfo {
                file_attributes: 0,
                reparse_tag: 0,
            };
            let ok = GetFileInformationByHandleEx(
                handle,
                FILE_ATTRIBUTE_TAG_INFO_CLASS,
                (&mut info as *mut FileAttributeTagInfo).cast(),
                std::mem::size_of::<FileAttributeTagInfo>() as u32,
            ) != 0;
            let _ = CloseHandle(HANDLE(handle as *mut std::ffi::c_void));
            if ok {
                Some(info.reparse_tag)
            } else {
                None
            }
        }
    };

    match reparse_tag {
        Some(tag) => {
            tag == 0
                || (tag & REPARSE_TAG_NAME_SURROGATE_BIT) != 0
                || tag == IO_REPARSE_TAG_SYMLINK
                || tag == IO_REPARSE_TAG_MOUNT_POINT
        }
        None => true,
    }
}

#[cfg(not(windows))]
fn is_dangerous_reparse_point(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

/// Validates that the binary is not running from a temporary, world-writable, or symlink/junction
/// directory before registering autostart.
fn verify_autostart_binary_location(exe_path: &Path) -> std::io::Result<()> {
    let parent = exe_path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Некорректный путь к исполняемому файлу для автозагрузки",
        )
    })?;

    let normalized_exe = normalize_autostart_exe_str(exe_path)
        .replace('/', "\\")
        .to_ascii_lowercase();
    let normalized_temp = {
        let mut t = normalize_autostart_exe_str(&std::env::temp_dir())
            .replace('/', "\\")
            .to_ascii_lowercase();
        if !t.ends_with('\\') {
            t.push('\\');
        }
        t
    };

    // 1. Reject execution from the user/system temporary directory (case-insensitive on Windows).
    if normalized_exe.starts_with(&normalized_temp) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Автозапуск запрещён из временной папки Temp. Переместите Easilith.exe в постоянную папку (например, Program Files).",
        ));
    }

    let normalized = normalize_autostart_exe_str(parent)
        .replace('/', "\\")
        .to_ascii_lowercase();
    let with_trailing = if normalized.ends_with('\\') {
        normalized.clone()
    } else {
        format!("{}\\", normalized)
    };

    // 2. Reject untrusted/transient locations (Temp, Downloads, Public writable folders).
    if with_trailing.contains("\\appdata\\local\\temp\\")
        || with_trailing.contains("\\windows\\temp\\")
        || with_trailing.contains("\\downloads\\")
        || with_trailing.contains("\\users\\public\\")
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Автозапуск запрещён из папки загрузок или общедоступного каталога. Переместите Easilith.exe в защищённый каталог.",
        ));
    }

    // 3. Reject if the binary or any ancestor directory is a symlink/junction (name-surrogate reparse point).
    #[cfg(windows)]
    {
        if is_dangerous_reparse_point(exe_path) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Автозапуск запрещён: исполняемый файл является символической ссылкой или точкой соединения (reparse point).",
            ));
        }
        let mut cur = Some(parent);
        while let Some(dir) = cur {
            if is_dangerous_reparse_point(dir) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Автозапуск запрещён: каталог приложения содержит точку перенаправления (junction / reparse point).",
                ));
            }
            cur = dir.parent();
        }
    }

    Ok(())
}

/// Queries Task Scheduler (`schtasks /Query /TN Easilith /XML`) to verify whether the existing
/// logon task already points to `exe_str` with the expected RunLevel.
fn is_autostart_task_up_to_date(schtasks: &Path, exe_str: &str, elevated: bool) -> bool {
    let mut query_cmd = Command::new(schtasks);
    query_cmd
        .args(["/Query", "/TN", AUTOSTART_TASK_NAME, "/XML"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    query_cmd.creation_flags(CREATE_NO_WINDOW);

    let Ok(output) = query_cmd.output() else {
        return false;
    };
    if !output.status.success() || output.stdout.is_empty() {
        return false;
    }

    let xml_text = decode_schtasks_output(&output.stdout, CP_ACP);
    let escaped_exe = escape_xml(exe_str);
    let expected_quoted_escaped = format!("<Command>&quot;{}&quot;</Command>", escaped_exe);
    let expected_quoted_raw = format!("<Command>\"{}\"</Command>", escaped_exe);
    let expected_unquoted = format!("<Command>{}</Command>", escaped_exe);

    let has_matching_cmd = xml_text.contains(&expected_quoted_escaped)
        || xml_text.contains(&expected_quoted_raw)
        || xml_text.contains(&expected_unquoted);
    let expected_args = format!("<Arguments>{}</Arguments>", AUTOSTART_ARG);
    let has_matching_args = xml_text.contains(&expected_args);
    let expected_delay = format!("<Delay>{}</Delay>", AUTOSTART_TASK_DELAY);
    let has_expected_delay = xml_text.contains(&expected_delay);
    let expected_runlevel = if elevated {
        "<RunLevel>HighestAvailable</RunLevel>"
    } else {
        "<RunLevel>LeastPrivilege</RunLevel>"
    };
    let has_expected_runlevel = xml_text.contains(expected_runlevel);
    // Both <LogonTrigger> and <Settings> carry <Enabled>; reject if either is disabled.
    let is_enabled =
        xml_text.contains("<Enabled>true</Enabled>") && !xml_text.contains("<Enabled>false</Enabled>");

    has_matching_cmd
        && has_matching_args
        && has_expected_delay
        && has_expected_runlevel
        && is_enabled
}

fn format_schtasks_error_detail(output: &std::process::Output) -> String {
    let stderr = decode_schtasks_output(&output.stderr, CP_OEMCP);
    let stdout = decode_schtasks_output(&output.stdout, CP_OEMCP);
    let raw = if !stderr.trim().is_empty() {
        stderr
    } else {
        stdout
    };
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if !cleaned.is_empty() {
        return cleaned.chars().take(120).collect();
    }
    match output.status.code() {
        Some(code) => format!("код {}", code),
        None => "неизвестная ошибка".to_string(),
    }
}

fn decode_schtasks_output(bytes: &[u8], code_page: u32) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_owned();
    }
    // Fallback for localized Windows builds where schtasks emits local ANSI/OEM codepages (e.g. CP1251/CP866).
    #[cfg(windows)]
    if !bytes.is_empty() && bytes.len() <= i32::MAX as usize {
        unsafe {
            let needed = MultiByteToWideChar(
                code_page,
                0,
                bytes.as_ptr(),
                bytes.len() as i32,
                std::ptr::null_mut(),
                0,
            );
            if needed > 0 {
                let mut wide = vec![0u16; needed as usize];
                let written = MultiByteToWideChar(
                    code_page,
                    0,
                    bytes.as_ptr(),
                    bytes.len() as i32,
                    wide.as_mut_ptr(),
                    needed,
                );
                if written > 0 {
                    return String::from_utf16_lossy(&wide[..written as usize]);
                }
            }
        }
    }
    #[cfg(not(windows))]
    let _ = code_page;
    String::from_utf8_lossy(bytes).into_owned()
}

fn create_locked_temp_xml(bytes: &[u8]) -> std::io::Result<(PathBuf, fs::File)> {
    let temp_dir = std::env::temp_dir();
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    for attempt in 0u32..8 {
        let candidate = temp_dir.join(format!(
            "easilith_task_{}_{:x}_{}.xml",
            pid, nanos, attempt
        ));
        let mut write_opts = OpenOptions::new();
        write_opts.write(true).create_new(true);
        #[cfg(windows)]
        write_opts
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_ATTRIBUTE_TEMPORARY);

        match write_opts.open(&candidate) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|_| file.flush()) {
                    drop(file);
                    let _ = fs::remove_file(&candidate);
                    return Err(err);
                }
                // Release the exclusive write handle before spawning `schtasks.exe`: MSXML opens
                // the XML file with `FILE_SHARE_READ` (deny-write), which fails with
                // `ERROR_SHARING_VIOLATION` (32) if a write handle is still open.
                drop(file);

                // Re-open strictly read-only with `FILE_SHARE_READ` (blocking external writes and
                // deletion while `schtasks.exe` reads the file) and verify exact contents.
                let mut read_opts = OpenOptions::new();
                read_opts.read(true);
                #[cfg(windows)]
                read_opts
                    .share_mode(FILE_SHARE_READ)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);

                let mut read_file = match read_opts.open(&candidate) {
                    Ok(f) => f,
                    Err(err) => {
                        let _ = fs::remove_file(&candidate);
                        return Err(err);
                    }
                };

                let mut verify_buf = Vec::with_capacity(bytes.len());
                if let Err(err) = read_file.read_to_end(&mut verify_buf) {
                    drop(read_file);
                    let _ = fs::remove_file(&candidate);
                    return Err(err);
                }
                if verify_buf != bytes {
                    drop(read_file);
                    let _ = fs::remove_file(&candidate);
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "Временный XML-файл задачи автозагрузки был изменён извне",
                    ));
                }

                return Ok((candidate, read_file));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Не удалось создать временный XML-файл задачи автозагрузки",
    ))
}

fn is_valid_account_component(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '\'' | '&' | '/' | '\\'))
}

#[cfg(windows)]
#[link(name = "secur32")]
extern "system" {
    // EXTENDED_NAME_FORMAT::NameSamCompatible = 2 ("DOMAIN\\User"); returns Win32 BOOLEAN (u8).
    fn GetUserNameExW(name_format: i32, lp_name_buffer: *mut u16, n_size: *mut u32) -> u8;
}

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    fn GetUserNameW(lp_buffer: *mut u16, pcb_buffer: *mut u32) -> i32;
}

fn current_windows_user_id() -> Option<String> {
    #[cfg(windows)]
    {
        const NAME_SAM_COMPATIBLE: i32 = 2;

        // 1. Prefer kernel-backed DOMAIN\User via GetUserNameExW (never trusts mutable env vars).
        let mut sam_buf = [0u16; 514];
        let mut sam_len = sam_buf.len() as u32;
        // SAFETY: Valid stack UTF-16 buffer with matching length passed to GetUserNameExW.
        let sam_ok = unsafe { GetUserNameExW(NAME_SAM_COMPATIBLE, sam_buf.as_mut_ptr(), &mut sam_len) };
        if sam_ok != 0 && sam_len > 0 && (sam_len as usize) <= sam_buf.len() {
            let raw = String::from_utf16_lossy(&sam_buf[..(sam_len as usize)]);
            let trimmed = raw.trim_end_matches('\0').trim();
            if let Some((domain, user)) = trimmed.split_once('\\') {
                if is_valid_account_component(domain) && is_valid_account_component(user) {
                    return Some(format!("{}\\{}", domain, user));
                }
            } else if is_valid_account_component(trimmed) {
                return Some(trimmed.to_string());
            }
        }

        // 2. Fallback to kernel-backed GetUserNameW (account name only, still zero env-var trust).
        let mut buf = [0u16; 257];
        let mut len = buf.len() as u32;
        // SAFETY: Valid stack UTF-16 buffer with matching length passed to GetUserNameW.
        let ok = unsafe { GetUserNameW(buf.as_mut_ptr(), &mut len) };
        if ok != 0 && len > 1 && (len as usize) <= buf.len() {
            let raw = String::from_utf16_lossy(&buf[..(len as usize - 1)]);
            let trimmed = raw.trim_end_matches('\0').trim();
            if is_valid_account_component(trimmed) {
                return Some(trimmed.to_string());
            }
        }
    }

    None
}

/// Returns the kernel-verified Windows directory via `GetSystemWindowsDirectoryW`,
/// never trusting the caller-controllable `SystemRoot` environment variable.
pub(crate) fn windows_directory() -> PathBuf {
    let mut buf = [0u16; 260];
    // SAFETY: GetSystemWindowsDirectoryW writes at most `buf.len()` UTF-16 units.
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
    if len > 0 && len < buf.len() {
        return PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    }
    PathBuf::from(r"C:\Windows")
}

/// Resolves `schtasks.exe` strictly inside the kernel-verified System32 directory
/// via `GetSystemDirectoryW` to prevent elevated `SystemRoot` environment hijacking.
fn schtasks_path() -> PathBuf {
    let mut buf = [0u16; 260];
    // SAFETY: GetSystemDirectoryW writes at most `buf.len()` UTF-16 units.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    let sys_dir = if len > 0 && len < buf.len() {
        PathBuf::from(String::from_utf16_lossy(&buf[..len]))
    } else {
        PathBuf::from(r"C:\Windows\System32")
    };
    sys_dir.join("schtasks.exe")
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn build_autostart_task_xml(
    exe_path: &str,
    work_dir: &str,
    user_id: Option<&str>,
    elevated: bool,
) -> String {
    let escaped_exe = escape_xml(exe_path);
    let working_dir_tag = if work_dir.is_empty() {
        String::new()
    } else {
        format!(
            "\n      <WorkingDirectory>{}</WorkingDirectory>",
            escape_xml(work_dir)
        )
    };
    let (trigger_user_tag, principal_user_tag) = match user_id {
        Some(uid) => {
            let escaped_uid = escape_xml(uid);
            (
                format!("\n      <UserId>{}</UserId>", escaped_uid),
                format!("\n      <UserId>{}</UserId>", escaped_uid),
            )
        }
        None => (String::new(), String::new()),
    };
    let run_level = if elevated {
        "HighestAvailable"
    } else {
        "LeastPrivilege"
    };

    let autostart_delay = AUTOSTART_TASK_DELAY;
    let autostart_arg = AUTOSTART_ARG;

    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Easilith autostart</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>{trigger_user_tag}
      <Delay>{autostart_delay}</Delay>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">{principal_user_tag}
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>{run_level}</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>&quot;{escaped_exe}&quot;</Command>
      <Arguments>{autostart_arg}</Arguments>{working_dir_tag}
    </Exec>
  </Actions>
</Task>
"#
    )
}

fn encode_utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.push(0xFF);
    bytes.push(0xFE);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_config_serde_defaults_preserve_omitted_fields() {
        let def = AppConfig::default();

        // Empty TOML must deserialize cleanly to all default values.
        let from_empty: AppConfig = toml::from_str("").expect("empty TOML must parse");
        assert_eq!(from_empty, def);

        // Partial TOML with only one field overridden must keep P0 default fields intact.
        let partial = r#"
enable_hotkeys = false
free_cursor_interval_ms = 24
"#;
        let parsed: AppConfig = toml::from_str(partial).expect("partial TOML must parse");
        assert!(!parsed.enable_hotkeys);
        assert_eq!(parsed.free_cursor_interval_ms, 24);
        assert_eq!(parsed.enable_middle_click_transfer, def.enable_middle_click_transfer);
        assert_eq!(parsed.enable_wheel_opacity, def.enable_wheel_opacity);
        assert_eq!(parsed.excluded_classes, def.excluded_classes);
        assert_eq!(parsed.hotkeys, def.hotkeys);
    }

    #[test]
    fn app_config_toml_roundtrip_without_value_after_table() {
        let mut cfg = AppConfig::default();
        cfg.launcher_folders.push(r"C:\Tools".into());
        cfg.launcher_excluded_patterns.push("*.tmp".into());
        cfg.screenshots_dir = r"D:\Shots".into();
        cfg.alt_tab_mode = AltTabPositionMode::SpecificMonitor;
        cfg.alt_tab_monitor_id = "DISPLAY1".into();
        cfg.secondary_taskbar_monitor_mode = TaskbarMonitorMode::SpecificMonitor;
        cfg.secondary_taskbar_monitor_id = "DISPLAY2".into();
        cfg.window_snap_x1_action = SnapMouseAction::CenterWindow;
        cfg.sanitize();

        let pretty = toml::to_string_pretty(&cfg).expect("pretty TOML serialize must succeed");
        let compact = toml::to_string(&cfg).expect("compact TOML serialize must succeed");

        let roundtrip_pretty: AppConfig =
            toml::from_str(&pretty).expect("pretty TOML deserialize must succeed");
        let roundtrip_compact: AppConfig =
            toml::from_str(&compact).expect("compact TOML deserialize must succeed");

        assert_eq!(roundtrip_pretty, cfg);
        assert_eq!(roundtrip_compact, cfg);
    }

    #[test]
    fn app_config_sanitize_clamps_cleans_and_deduplicates() {
        let mut cfg = AppConfig::default();
        cfg.free_cursor_interval_ms = 1;
        cfg.window_snap_distance_px = 99;
        cfg.secondary_taskbar_idle_alpha = 0;
        cfg.secondary_taskbar_leave_delay_ms = 99_999;
        cfg.screenshots_quality = 10;
        cfg.screenshots_preview_duration_sec = 1;
        cfg.screenshots_delay_sec = 99;
        cfg.launcher_max_results = 42;
        cfg.screenshots_dir = "C:\\Bad\nPath".into();
        cfg.transfer_trigger = "LeftClick".into(); // bare LMB disallowed -> default
        cfg.opacity_up_trigger = "invalid_trigger".into();
        cfg.alt_tab_mode = AltTabPositionMode::SpecificMonitor;
        cfg.alt_tab_monitor_id = "bad\0id".into();
        cfg.secondary_taskbar_monitor_mode = TaskbarMonitorMode::SpecificMonitor;
        cfg.secondary_taskbar_monitor_id = "   ".into();
        cfg.excluded_classes = vec![
            " Shell_TrayWnd ".into(),
            "shell_traywnd".into(),
            "bad/slash".into(),
            "".into(),
        ];
        cfg.launcher_folders = vec![r"C:/Work/".into(), r"c:\work".into(), r"\\unc\share".into()];
        cfg.launcher_excluded_patterns = vec!["*".into(), "*.*".into(), " *.iso ".into(), "*.ISO".into()];

        cfg.hotkeys.clear();
        cfg.hotkeys.insert("A".into(), CommandAction::CenterWindow);
        cfg.hotkeys
            .insert("ctrl + shift + c".into(), CommandAction::CenterWindow);

        cfg.sanitize();

        assert_eq!(cfg.free_cursor_interval_ms, 8);
        assert_eq!(cfg.window_snap_distance_px, 32);
        assert_eq!(cfg.secondary_taskbar_idle_alpha, 1);
        assert_eq!(cfg.secondary_taskbar_leave_delay_ms, 5000);
        assert_eq!(cfg.screenshots_quality, 50);
        assert_eq!(cfg.screenshots_preview_duration_sec, 2);
        assert_eq!(cfg.screenshots_delay_sec, 10);
        assert_eq!(cfg.launcher_max_results, 10);
        assert!(cfg.screenshots_dir.is_empty());
        assert_eq!(cfg.transfer_trigger, "MiddleClick");
        assert_eq!(cfg.opacity_up_trigger, "WheelUp");
        assert_eq!(cfg.alt_tab_mode, AltTabPositionMode::System);
        assert_eq!(
            cfg.secondary_taskbar_monitor_mode,
            TaskbarMonitorMode::AllSecondary
        );
        assert_eq!(cfg.excluded_classes, vec!["Shell_TrayWnd"]);
        assert_eq!(cfg.launcher_folders, vec![r"C:\Work"]);
        assert_eq!(cfg.launcher_excluded_patterns, vec!["*.iso"]);
        assert_eq!(cfg.hotkeys.len(), 1);
        assert_eq!(
            cfg.hotkeys.get("Ctrl+Shift+C"),
            Some(&CommandAction::CenterWindow)
        );
    }
}

