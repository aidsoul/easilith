mod autostart;
mod fs_io;

pub use fs_io::utf16_eq_ascii;
pub use fs_io::utf16_eq_ascii_ignore_case;
use fs_io::sanitize_string_list;
pub(crate) use fs_io::MAX_LAUNCHER_FOLDERS;
pub(crate) use fs_io::MAX_LAUNCHER_EXCLUDED_PATTERNS;
pub(crate) use fs_io::MAX_LAUNCHER_PATTERN_LEN;
use fs_io::sanitize_folder_list;
pub(crate) use fs_io::sanitize_single_launcher_pattern;
use fs_io::sanitize_pattern_list;
pub(crate) use fs_io::reject_symlink_path;
use fs_io::SaveAttemptError;
use fs_io::is_readonly_or_access_denied;
use fs_io::is_transient_sharing_lock;
use fs_io::is_existing_file_writable;
use fs_io::format_toml_parse_error;
use fs_io::audit_raw_hotkeys_toml;
use fs_io::try_save_config_bytes;
pub(crate) use fs_io::resolve_config_path;
pub(crate) use fs_io::resolve_roaming_appdata_dir;
pub(crate) use fs_io::resolve_appdata_config_path;
pub use fs_io::default_screenshots_dir;
pub use fs_io::fallback_screenshots_dir;
#[cfg(windows)]
pub(crate) use fs_io::query_known_folder_path;
pub use fs_io::query_pid_exe_name;
pub use fs_io::query_window_exe_name;
pub use autostart::validate_autostart_location;
pub use autostart::sync_autostart_nonblocking;
pub use autostart::sync_autostart_nonblocking_notify;
pub use autostart::sync_autostart;
use autostart::is_dangerous_reparse_point;
pub(crate) use autostart::windows_directory;
pub(crate) use autostart::system32_directory;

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

fn default_clipboard_history_max_items() -> u16 {
    25
}

fn default_clipboard_history_ttl_minutes() -> u32 {
    60
}

fn default_clipboard_history_max_entry_bytes() -> u32 {
    16_384
}

pub const MAX_LAUNCHER_ALIASES: usize = 64;
pub const MAX_LAUNCHER_ALIAS_NAME_CHARS: usize = 32;
pub const MAX_LAUNCHER_ALIAS_VALUE_CHARS: usize = 2048;
pub const MAX_LAUNCHER_ALIAS_DESC_CHARS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LauncherAliasKind {
    #[default]
    Auto,
    Url,
    Path,
    Command,
    Snippet,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherAlias {
    pub name: String,
    pub value: String,
    pub kind: LauncherAliasKind,
    pub description: String,
}

impl LauncherAlias {
    /// Resolves `Auto` into a concrete target kind without any filesystem I/O.
    pub fn resolved_kind(&self) -> LauncherAliasKind {
        if self.kind != LauncherAliasKind::Auto {
            return self.kind;
        }
        let v = self.value.trim();
        let lower = v.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            LauncherAliasKind::Url
        } else if v.starts_with('>') {
            LauncherAliasKind::Command
        } else if looks_like_windows_path(v) {
            LauncherAliasKind::Path
        } else {
            LauncherAliasKind::Snippet
        }
    }
}

fn looks_like_windows_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    s.starts_with("\\\\") || s.starts_with("%")
}

fn sanitize_launcher_aliases(aliases: &mut Vec<LauncherAlias>) {
    let mut clean = Vec::with_capacity(aliases.len().min(MAX_LAUNCHER_ALIASES));
    let mut seen_names: Vec<String> = Vec::with_capacity(aliases.len().min(MAX_LAUNCHER_ALIASES));
    for mut item in aliases.drain(..) {
        if clean.len() >= MAX_LAUNCHER_ALIASES {
            break;
        }
        let name = item.name.trim();
        if name.is_empty()
            || name.chars().count() > MAX_LAUNCHER_ALIAS_NAME_CHARS
            || name.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            continue;
        }
        let name_fold = name.to_lowercase();
        if seen_names.iter().any(|existing| existing == &name_fold) {
            continue;
        }
        let value = item.value.trim();
        if value.is_empty()
            || value.chars().count() > MAX_LAUNCHER_ALIAS_VALUE_CHARS
            || value
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            continue;
        }
        let desc = item.description.trim();
        let clean_desc = if desc.chars().any(|c| c.is_control()) {
            String::new()
        } else {
            desc.chars().take(MAX_LAUNCHER_ALIAS_DESC_CHARS).collect()
        };

        // For explicit URL aliases, enforce safe http(s) scheme.
        if item.kind == LauncherAliasKind::Url {
            let vl = value.to_ascii_lowercase();
            if !vl.starts_with("http://") && !vl.starts_with("https://") {
                continue;
            }
        }
        // Reject newlines in URL/Path/Command targets (allowed only in multi-line text snippets).
        item.name = name.to_string();
        item.value = value.to_string();
        item.description = clean_desc;
        let resolved = item.resolved_kind();
        if resolved != LauncherAliasKind::Snippet
            && item.value.chars().any(|c| matches!(c, '\n' | '\r'))
        {
            continue;
        }

        seen_names.push(name_fold);
        clean.push(item);
    }
    *aliases = clean;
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

fn default_screenshot_auto_qr_mode() -> ScreenshotAutoQrMode {
    ScreenshotAutoQrMode::Suggest
}

fn default_screenshot_quality() -> u8 {
    90
}

fn default_screenshot_compression() -> ScreenshotCompression {
    ScreenshotCompression::Balanced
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
    hotkeys.insert("Ctrl+Alt+Shift+Q".into(), CommandAction::CaptureQr);
    hotkeys.insert(
        "Ctrl+Alt+PrintScreen".into(),
        CommandAction::CaptureScrolling,
    );
    hotkeys.insert(
        "Ctrl+Alt+Shift+T".into(),
        CommandAction::TogglePinClickThrough,
    );
    hotkeys.insert(
        "Ctrl+PrintScreen".into(),
        CommandAction::OpenScreenshotHistory,
    );
    hotkeys.insert("Win+F".into(), CommandAction::ToggleLauncher);
    hotkeys.insert("Win+Shift+E".into(), CommandAction::OpenImageEditor);
    hotkeys.insert("Win+Shift+A".into(), CommandAction::OpenWindowActionMenu);
    hotkeys.insert("Win+Shift+R".into(), CommandAction::ToggleRollWindow);
    hotkeys.insert("Ctrl+Alt+F4".into(), CommandAction::KillActiveProcess);
    hotkeys.insert("Win+Alt+F4".into(), CommandAction::KillProcessByClick);
    hotkeys
}

fn default_chord_prefix_hotkey() -> String {
    "Ctrl+Alt+Space".into()
}

fn default_chord_timeout_ms() -> u32 {
    1500
}

fn default_chord_bindings() -> HashMap<String, CommandAction> {
    let mut chords = HashMap::new();
    chords.insert("T".into(), CommandAction::ToggleAlwaysOnTop);
    chords.insert("B".into(), CommandAction::ToggleBorderlessFullscreen);
    chords.insert("F".into(), CommandAction::ToggleCompactBorderless);
    chords.insert("C".into(), CommandAction::CenterWindow);
    chords.insert("M".into(), CommandAction::MinimizeToTray);
    chords.insert("S".into(), CommandAction::SwapMonitorWindows);
    chords.insert("N".into(), CommandAction::MoveToNextMonitor);
    chords.insert("P".into(), CommandAction::MoveToPrevMonitor);
    chords.insert("R".into(), CommandAction::ToggleRollWindow);
    chords.insert("L".into(), CommandAction::LowerWindow);
    chords.insert("O".into(), CommandAction::MinimizeOtherWindows);
    chords.insert("G".into(), CommandAction::TileCyclePreset);
    chords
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
pub enum ScreenshotCompression {
    Fast,
    Balanced,
    Max,
}

impl ScreenshotCompression {
    pub const ALL: [ScreenshotCompression; 3] = [
        ScreenshotCompression::Fast,
        ScreenshotCompression::Balanced,
        ScreenshotCompression::Max,
    ];

    #[inline]
    pub const fn display_name(self) -> &'static str {
        match self {
            ScreenshotCompression::Fast => "Быстрое",
            ScreenshotCompression::Balanced => "Баланс",
            ScreenshotCompression::Max => "Макс.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenshotFolderMode {
    /// `<root>\<Процесс>\<ГГГГ-ММ>\<файл>`
    ByProcessAndMonth,
    /// `<root>\<Месяц.Год>\<файл>`
    ByMonth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenshotAutoQrMode {
    Off,
    Suggest,
    AutoCopy,
}

impl ScreenshotAutoQrMode {
    pub const ALL: [ScreenshotAutoQrMode; 3] = [
        ScreenshotAutoQrMode::Off,
        ScreenshotAutoQrMode::Suggest,
        ScreenshotAutoQrMode::AutoCopy,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            ScreenshotAutoQrMode::Off => "Выкл",
            ScreenshotAutoQrMode::Suggest => "Кнопка",
            ScreenshotAutoQrMode::AutoCopy => "Автокопировать",
        }
    }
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
    pub enable_cursor_edge_smoothing: bool,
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
    // Optional ephemeral RAM-only clipboard history module (OFF by default; zero disk writes).
    #[serde(default)]
    pub enable_clipboard_history: bool,
    #[serde(default = "default_clipboard_history_max_items")]
    pub clipboard_history_max_items: u16,
    #[serde(default = "default_clipboard_history_ttl_minutes")]
    pub clipboard_history_ttl_minutes: u32,
    #[serde(default = "default_clipboard_history_max_entry_bytes")]
    pub clipboard_history_max_entry_bytes: u32,
    #[serde(default = "default_true")]
    pub enable_process_killer_module: bool,
    #[serde(default = "default_true")]
    pub process_killer_show_toast: bool,
    #[serde(default = "default_true")]
    pub image_viewer_single_instance: bool,
    #[serde(default = "default_image_viewer_wheel_mode")]
    pub image_viewer_wheel_mode: ImageViewerWheelMode,
    #[serde(default = "default_true")]
    pub image_viewer_checkerboard: bool,
    #[serde(default = "default_true")]
    pub image_viewer_gpu_accel: bool,
    #[serde(default = "default_true")]
    pub image_editor_cut_transparent: bool,
    #[serde(default = "default_true")]
    pub image_editor_checkerboard: bool,
    #[serde(default = "default_true")]
    pub image_editor_gpu_accel: bool,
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
    #[serde(default = "default_screenshot_compression")]
    pub screenshots_compression: ScreenshotCompression,
    #[serde(default = "default_screenshots_preview_duration_sec")]
    pub screenshots_preview_duration_sec: u8,
    #[serde(default)]
    pub screenshots_delay_sec: u8,
    #[serde(default = "default_screenshot_auto_qr_mode")]
    pub screenshots_auto_qr_mode: ScreenshotAutoQrMode,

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
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub last_update_check_unix: u64,
    #[serde(default)]
    pub skipped_update_version: String,
    #[serde(default = "default_alt_tab_mode")]
    pub alt_tab_mode: AltTabPositionMode,
    #[serde(default)]
    pub alt_tab_monitor_id: String,
    #[serde(default = "default_true")]
    pub remember_window_positions: bool,
    #[serde(default = "default_true")]
    pub window_memory_restore_after_wake: bool,
    #[serde(default = "default_true")]
    pub enable_window_snap_module: bool,
    #[serde(default = "default_true")]
    pub enable_app_profiles_module: bool,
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
    #[serde(default)]
    pub enable_hotkey_chords: bool,
    #[serde(default = "default_chord_prefix_hotkey")]
    pub chord_prefix_hotkey: String,
    #[serde(default = "default_chord_timeout_ms")]
    pub chord_timeout_ms: u32,
    #[serde(default = "default_excluded_classes")]
    pub excluded_classes: Vec<String>,
    #[serde(default = "default_window_memory_exclusions")]
    pub window_memory_exclusions: Vec<String>,
    #[serde(default)]
    pub process_killer_protected_exes: Vec<String>,
    #[serde(default = "default_hotkeys")]
    pub hotkeys: HashMap<String, CommandAction>,
    #[serde(default = "default_chord_bindings")]
    pub chord_bindings: HashMap<String, CommandAction>,
    // Array-of-tables MUST stay after all scalar fields for valid TOML serialization.
    #[serde(default)]
    pub launcher_aliases: Vec<LauncherAlias>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            enable_titlebar_gestures: true,
            enable_hotkeys: true,
            enable_free_cursor_module: true,
            enable_cursor_edge_smoothing: true,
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
            enable_clipboard_history: false,
            clipboard_history_max_items: default_clipboard_history_max_items(),
            clipboard_history_ttl_minutes: default_clipboard_history_ttl_minutes(),
            clipboard_history_max_entry_bytes: default_clipboard_history_max_entry_bytes(),
            enable_process_killer_module: true,
            process_killer_show_toast: true,
            image_viewer_single_instance: true,
            image_viewer_wheel_mode: default_image_viewer_wheel_mode(),
            image_viewer_checkerboard: true,
            image_viewer_gpu_accel: true,
            image_editor_cut_transparent: true,
            image_editor_checkerboard: true,
            image_editor_gpu_accel: true,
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
            screenshots_compression: default_screenshot_compression(),
            screenshots_preview_duration_sec: default_screenshots_preview_duration_sec(),
            screenshots_delay_sec: 0,
            screenshots_auto_qr_mode: default_screenshot_auto_qr_mode(),
            enable_middle_click_transfer: true,
            enable_wheel_opacity: true,
            transfer_trigger: default_transfer_trigger(),
            opacity_up_trigger: default_opacity_up_trigger(),
            opacity_down_trigger: default_opacity_down_trigger(),
            free_cursor_interval_ms: default_free_cursor_interval_ms(),
            run_at_startup: true,
            auto_create_start_menu_shortcuts: true,
            auto_check_updates: true,
            last_update_check_unix: 0,
            skipped_update_version: String::new(),
            alt_tab_mode: default_alt_tab_mode(),
            alt_tab_monitor_id: String::new(),
            remember_window_positions: true,
            window_memory_restore_after_wake: true,
            enable_window_snap_module: true,
            enable_app_profiles_module: true,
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
            enable_hotkey_chords: false,
            chord_prefix_hotkey: default_chord_prefix_hotkey(),
            chord_timeout_ms: default_chord_timeout_ms(),
            excluded_classes: default_excluded_classes(),
            window_memory_exclusions: default_window_memory_exclusions(),
            process_killer_protected_exes: Vec::new(),
            hotkeys: default_hotkeys(),
            chord_bindings: default_chord_bindings(),
            launcher_aliases: Vec::new(),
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
            (true, true, Some(ap)) => {
                let portable_writable = is_existing_file_writable(&portable_path);
                let appdata_newer = match (
                    fs::symlink_metadata(&portable_path).and_then(|m| m.modified()),
                    fs::symlink_metadata(ap).and_then(|m| m.modified()),
                ) {
                    (Ok(pt), Ok(at)) => at > pt,
                    _ => false,
                };
                if !portable_writable || appdata_newer {
                    ap.clone()
                } else {
                    portable_path
                }
            }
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
                let mut read_res = fs::read_to_string(path);
                for attempt in 0..2 {
                    match &read_res {
                        Err(err) if is_transient_sharing_lock(err) => {
                            let _ = attempt;
                            std::thread::sleep(std::time::Duration::from_millis(40));
                            read_res = fs::read_to_string(path);
                        }
                        _ => break,
                    }
                }
                match read_res {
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

    /// Returns `true` only when at least one active gesture, secondary taskbar fade,
    /// WindowSnap mouse binding, or multi-monitor cursor edge smoothing needs `WH_MOUSE_LL`.
    pub fn needs_mouse_hook(&self) -> bool {
        self.titlebar_needs_mouse_hook()
            || self.window_snap_needs_mouse_hook()
            || (self.enable_secondary_taskbar_fade
                && crate::secondary_taskbar::needs_mouse_hook())
            || (self.enable_cursor_edge_smoothing
                && crate::cursor_guard::edge_smoothing_needs_mouse_hook())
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
        if action.is_process_killer_action() {
            return self.enable_process_killer_module;
        }
        self.enable_hotkeys
    }

    /// Returns `true` when prefix-hotkey chords are enabled with a valid prefix and at least one
    /// binding whose owning module is enabled.
    #[inline]
    pub fn has_active_chord_hotkeys(&self) -> bool {
        if !self.enable_hotkeys || !self.enable_hotkey_chords {
            return false;
        }
        let Some(prefix) = self.parsed_chord_prefix() else {
            return false;
        };
        self.chord_bindings.iter().any(|(spec, &action)| {
            self.is_hotkey_action_enabled(action)
                && HotkeyBinding::parse_chord_key(spec).is_some_and(|b| b != prefix)
        })
    }

    /// Returns `true` when window-management, tiling, or chord hotkeys are enabled and at least one is bound.
    pub fn has_active_window_hotkeys(&self) -> bool {
        self.has_active_chord_hotkeys()
            || (self.enable_hotkeys
                && CommandAction::ALL.iter().any(|&action| {
                    (action.is_window_action() || action.is_tiling_action())
                        && self.hotkey_for_action(action).is_some()
                }))
    }

    /// Returns `true` when WindowSnap hotkeys are enabled and at least one is bound.
    pub fn has_active_window_snap_hotkeys(&self) -> bool {
        self.enable_window_snap_module
            && CommandAction::ALL.iter().any(|&action| {
                action.is_window_snap_action() && self.hotkey_for_action(action).is_some()
            })
    }

    /// Returns `true` when Process Killer hotkeys are enabled and at least one is bound.
    pub fn has_active_process_killer_hotkeys(&self) -> bool {
        self.enable_process_killer_module
            && CommandAction::ALL.iter().any(|&action| {
                action.is_process_killer_action() && self.hotkey_for_action(action).is_some()
            })
    }

    /// Returns `true` when at least one non-disabled hotkey action (or chord prefix) needs `WH_KEYBOARD_LL`
    /// (excluding screenshot hotkeys already registered via native Win32 `RegisterHotKey`).
    pub fn has_active_hook_hotkeys(&self, native_screenshot_mask: u16) -> bool {
        if self.has_active_chord_hotkeys() {
            return true;
        }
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
    pub fn needs_keyboard_hook_for_mask(&self, native_screenshot_mask: u16) -> bool {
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

    #[inline]
    pub fn needs_app_profiles_controller(&self) -> bool {
        self.enable_app_profiles_module && crate::app_profiles::needs_foreground_tracking()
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

        let trimmed_skip_ver = self.skipped_update_version.trim();
        if trimmed_skip_ver.len() > 64 || trimmed_skip_ver.chars().any(|c| c.is_control()) {
            self.skipped_update_version.clear();
        } else if trimmed_skip_ver.len() != self.skipped_update_version.len() {
            self.skipped_update_version = trimmed_skip_ver.to_string();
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
            || (self.alt_tab_mode == AltTabPositionMode::SpecificMonitor
                && trimmed_mon.is_empty())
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
        sanitize_string_list(&mut self.process_killer_protected_exes);
        self.launcher_max_results = self.launcher_max_results.clamp(5, 10);
        self.clipboard_history_max_items = self.clipboard_history_max_items.clamp(5, 100);
        self.clipboard_history_ttl_minutes = self.clipboard_history_ttl_minutes.clamp(1, 1440);
        self.clipboard_history_max_entry_bytes =
            self.clipboard_history_max_entry_bytes.clamp(256, 65_536);
        sanitize_folder_list(&mut self.launcher_folders);
        sanitize_folder_list(&mut self.launcher_excluded_folders);
        sanitize_pattern_list(&mut self.launcher_excluded_patterns);
        sanitize_launcher_aliases(&mut self.launcher_aliases);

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

        self.chord_timeout_ms = self.chord_timeout_ms.clamp(500, 5000);
        self.chord_prefix_hotkey = HotkeyBinding::parse(&self.chord_prefix_hotkey)
            .map(HotkeyBinding::format_canonical)
            .unwrap_or_else(default_chord_prefix_hotkey);

        // Validate and canonicalize chord second-step keys (allows bare typing keys, rejects Escape).
        let mut clean_chords: HashMap<String, CommandAction> =
            HashMap::with_capacity(CommandAction::ALL.len());
        let mut seen_chord_actions = [false; CommandAction::ALL.len()];
        let mut seen_chord_packed: Vec<u32> = Vec::with_capacity(CommandAction::ALL.len());
        for (spec, action) in self.chord_bindings.drain() {
            if spec.len() > 64 {
                continue;
            }
            let Some(binding) = HotkeyBinding::parse_chord_key(&spec) else {
                continue;
            };
            let packed = binding.pack();
            let idx = action.index();
            if seen_chord_actions[idx] || seen_chord_packed.contains(&packed) {
                continue;
            }
            seen_chord_actions[idx] = true;
            seen_chord_packed.push(packed);
            clean_chords.insert(binding.format_canonical(), action);
        }
        self.chord_bindings = clean_chords;
    }

    pub fn save(&self, file_name: &str) -> std::io::Result<()> {
        let serialized = toml::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let portable_path = resolve_config_path(file_name);

        // Retry briefly on transient AV/sharing locks before falling back to %APPDATA%.
        let mut last_err = None;
        for attempt in 0..3 {
            match try_save_config_bytes(&portable_path, serialized.as_bytes()) {
                Ok(()) => {
                    // If an AppData fallback copy already exists, keep it synchronized so a stale
                    // or clock-skewed AppData copy can never override portable config on next boot.
                    if let Some(appdata_path) = resolve_appdata_config_path(file_name) {
                        if appdata_path != portable_path
                            && fs::symlink_metadata(&appdata_path).is_ok()
                        {
                            let _ = try_save_config_bytes(&appdata_path, serialized.as_bytes());
                        }
                    }
                    return Ok(());
                }
                Err(SaveAttemptError::Symlink(err)) => return Err(err),
                Err(SaveAttemptError::Io(err)) => {
                    let retryable =
                        is_readonly_or_access_denied(&err) || is_transient_sharing_lock(&err);
                    if retryable && attempt < 2 {
                        std::thread::sleep(std::time::Duration::from_millis(40));
                        last_err = Some(err);
                        continue;
                    }
                    last_err = Some(err);
                    break;
                }
            }
        }

        let err = last_err.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::Other, "Failed to save config.toml")
        });
        if is_readonly_or_access_denied(&err) {
            let Some(appdata_path) = resolve_appdata_config_path(file_name) else {
                return Err(err);
            };
            crate::diag_log::log_warn(
                "config",
                format!(
                    "Portable config.toml write denied ({}); falling back to AppData",
                    err
                ),
            );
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
        } else {
            Err(err)
        }
    }

    /// Exports the current configuration atomically to a user-selected file path.
    /// Rejects symlinks/reparse points along every directory level before writing.
    pub fn export_to_path(&self, path: &Path) -> std::io::Result<()> {
        let serialized = toml::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                reject_symlink_path(
                    parent,
                    "Отказ экспорта: каталог содержит символическую ссылку",
                )?;
            }
        }
        try_save_config_bytes(path, serialized.as_bytes()).map_err(|e| match e {
            SaveAttemptError::Symlink(io_err) | SaveAttemptError::Io(io_err) => io_err,
        })
    }

    /// Safely imports and validates a configuration TOML file from a user-selected path.
    /// Returns `(sanitized_config, warnings)` where `warnings` lists invalid/duplicate hotkeys if any.
    pub fn import_from_path(path: &Path) -> Result<(Self, Vec<String>), String> {
        reject_symlink_path(path, "Отказ импорта: файл или каталог является ссылкой")
            .map_err(|e| e.to_string())?;
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(windows)]
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        let mut file = opts
            .open(path)
            .map_err(|e| format!("Не удалось открыть файл: {}", e))?;
        let meta = file
            .metadata()
            .map_err(|e| format!("Не удалось прочитать метаданные: {}", e))?;
        if !meta.is_file() {
            return Err("Выбранный путь не является обычным файлом.".into());
        }
        if meta.len() > MAX_CONFIG_FILE_BYTES {
            return Err(format!(
                "Файл превышает лимит {} КБ.",
                MAX_CONFIG_FILE_BYTES / 1024
            ));
        }
        let mut content = String::new();
        file.read_to_string(&mut content)
            .map_err(|e| format!("Ошибка чтения UTF-8: {}", e))?;
        let warnings = audit_raw_hotkeys_toml(&content);
        let mut parsed: AppConfig = toml::from_str(&content)
            .map_err(|e| format!("Ошибка разбора TOML: {}", format_toml_parse_error(&e)))?;
        parsed.sanitize();
        Ok((parsed, warnings))
    }

    /// Audits both in-memory bindings and raw `config.toml` `[hotkeys]` for duplicates/invalid entries.
    pub fn audit_hotkeys(&self, file_name: &str) -> Vec<String> {
        let mut issues = Vec::new();
        let mut by_canonical: HashMap<String, Vec<CommandAction>> = HashMap::new();
        let mut by_action: HashMap<CommandAction, Vec<String>> = HashMap::new();

        let mut sorted_entries: Vec<(&String, &CommandAction)> = self.hotkeys.iter().collect();
        sorted_entries.sort_by(|a, b| a.0.cmp(b.0));

        for (raw_key, &action) in sorted_entries {
            match HotkeyBinding::parse(raw_key) {
                Some(binding) => {
                    let canon = binding.format_display();
                    by_canonical.entry(canon.clone()).or_default().push(action);
                    by_action.entry(action).or_default().push(canon);
                }
                None => {
                    issues.push(format!(
                        "Некорректная комбинация «{}» для «{}»",
                        raw_key,
                        action.display_name()
                    ));
                }
            }
        }

        for (canon, actions) in by_canonical {
            if actions.len() > 1 {
                let names: Vec<&str> = actions.iter().map(|a| a.display_name()).collect();
                issues.push(format!("Дубликат {} — {}", canon, names.join(", ")));
            }
        }
        for (action, keys) in by_action {
            if keys.len() > 1 {
                issues.push(format!(
                    "Действие «{}» назначено несколько раз: {}",
                    action.display_name(),
                    keys.join(", ")
                ));
            }
        }

        if self.enable_hotkey_chords {
            if let Some(prefix) = self.parsed_chord_prefix() {
                let prefix_disp = prefix.format_display();
                for (raw_key, &action) in &self.hotkeys {
                    if HotkeyBinding::parse(raw_key) == Some(prefix) {
                        issues.push(format!(
                            "Префикс аккордов {} совпадает с «{}»",
                            prefix_disp,
                            action.display_name()
                        ));
                    }
                }
                for (raw_key, &action) in &self.chord_bindings {
                    if HotkeyBinding::parse_chord_key(raw_key) == Some(prefix) {
                        issues.push(format!(
                            "Клавиша аккорда {} для «{}» совпадает с префиксом (служит для отмены)",
                            prefix_disp,
                            action.display_name()
                        ));
                    }
                }
            }
        }

        let portable = resolve_config_path(file_name);
        let raw_path = if portable.exists() {
            Some(portable)
        } else {
            resolve_appdata_config_path(file_name).filter(|p| p.exists())
        };
        if let Some(path) = raw_path {
            if reject_symlink_path(&path, "symlink").is_ok() {
                let mut opts = OpenOptions::new();
                opts.read(true);
                #[cfg(windows)]
                opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
                if let Ok(mut file) = opts.open(&path) {
                    if let Ok(meta) = file.metadata() {
                        if meta.is_file() && meta.len() <= MAX_CONFIG_FILE_BYTES {
                            let mut text = String::new();
                            if file.read_to_string(&mut text).is_ok() {
                                for raw_issue in audit_raw_hotkeys_toml(&text) {
                                    if !issues.contains(&raw_issue) {
                                        issues.push(raw_issue);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        issues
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

    pub fn parsed_chord_prefix(&self) -> Option<HotkeyBinding> {
        HotkeyBinding::parse(&self.chord_prefix_hotkey)
    }

    pub fn chord_prefix_label(&self) -> String {
        self.parsed_chord_prefix()
            .map(HotkeyBinding::format_display)
            .unwrap_or_else(|| "Не назначено".into())
    }

    pub fn chord_key_for_action(&self, target: CommandAction) -> Option<HotkeyBinding> {
        self.chord_bindings
            .iter()
            .find(|(_, &action)| action == target)
            .and_then(|(spec, _)| HotkeyBinding::parse_chord_key(spec))
    }

    pub fn chord_label_for_action(&self, target: CommandAction) -> String {
        self.chord_key_for_action(target)
            .map(HotkeyBinding::format_display)
            .unwrap_or_else(|| "Не назначено".into())
    }

    /// Sets the global chord prefix hotkey. If a regular global hotkey already uses the exact
    /// same combination, it is displaced and returned for user feedback.
    pub fn set_chord_prefix(&mut self, binding: HotkeyBinding) -> Option<CommandAction> {
        let mut displaced: Option<CommandAction> = None;
        self.hotkeys.retain(|spec, &mut act| {
            if HotkeyBinding::parse(spec) == Some(binding) {
                displaced = Some(act);
                return false;
            }
            true
        });
        self.chord_prefix_hotkey = binding.format_canonical();
        displaced
    }

    /// Assigns the second-step chord key for `target`, displacing any conflicting chord action.
    pub fn set_chord_key_for_action(
        &mut self,
        target: CommandAction,
        binding: HotkeyBinding,
    ) -> Option<CommandAction> {
        let mut displaced: Option<CommandAction> = None;
        self.chord_bindings.retain(|spec, &mut act| {
            if act == target {
                return false;
            }
            if HotkeyBinding::parse_chord_key(spec) == Some(binding) {
                displaced = Some(act);
                return false;
            }
            true
        });
        self.chord_bindings
            .insert(binding.format_canonical(), target);
        displaced
    }

    pub fn clear_chord_key_for_action(&mut self, target: CommandAction) {
        self.chord_bindings.retain(|_, &mut act| act != target);
    }

    pub fn reset_chords_to_default(&mut self) {
        let def = Self::default();
        self.enable_hotkey_chords = def.enable_hotkey_chords;
        self.chord_prefix_hotkey = def.chord_prefix_hotkey;
        self.chord_timeout_ms = def.chord_timeout_ms;
        self.chord_bindings = def.chord_bindings;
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

#[cfg(test)]
mod tests;
