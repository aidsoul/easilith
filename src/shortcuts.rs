use crate::config::{query_known_folder_path, reject_symlink_path, validate_autostart_location};
use crate::ui_common::to_wide;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutTarget {
    Settings,
    ImageEditor,
}

impl ShortcutTarget {
    pub const ALL: [ShortcutTarget; 2] = [ShortcutTarget::Settings, ShortcutTarget::ImageEditor];

    pub const fn file_name(self) -> &'static str {
        match self {
            ShortcutTarget::Settings => "Easilith.lnk",
            ShortcutTarget::ImageEditor => "Редактор изображений Easilith.lnk",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            ShortcutTarget::Settings => "Easilith",
            ShortcutTarget::ImageEditor => "Редактор изображений Easilith",
        }
    }

    pub const fn cli_arg(self) -> &'static str {
        match self {
            ShortcutTarget::Settings => "--settings",
            ShortcutTarget::ImageEditor => "--editor",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            ShortcutTarget::Settings => "Easilith — настройки и управление модулями",
            ShortcutTarget::ImageEditor => {
                "Редактор изображений Easilith — быстрая вставка и правка из буфера обмена"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutLocation {
    StartMenu,
    Desktop,
}

impl ShortcutLocation {
    pub const fn display_name(self) -> &'static str {
        match self {
            ShortcutLocation::StartMenu => "меню «Пуск»",
            ShortcutLocation::Desktop => "Рабочий стол",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutStatus {
    Installed,
    OutdatedPath,
    NotInstalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShortcutStatusMatrix {
    pub settings_start_menu: ShortcutStatus,
    pub settings_desktop: ShortcutStatus,
    pub editor_start_menu: ShortcutStatus,
    pub editor_desktop: ShortcutStatus,
}

impl Default for ShortcutStatusMatrix {
    fn default() -> Self {
        Self {
            settings_start_menu: ShortcutStatus::NotInstalled,
            settings_desktop: ShortcutStatus::NotInstalled,
            editor_start_menu: ShortcutStatus::NotInstalled,
            editor_desktop: ShortcutStatus::NotInstalled,
        }
    }
}

#[inline]
fn normalize_win_path_str(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = if let Some(s) = raw.strip_prefix(r"\\?\") {
        if !s.starts_with("UNC\\") {
            s
        } else {
            raw.as_ref()
        }
    } else {
        raw.as_ref()
    };
    stripped.replace('/', "\\")
}

#[cfg(windows)]
fn location_dir(location: ShortcutLocation) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs};
    match location {
        ShortcutLocation::StartMenu => {
            query_known_folder_path(&FOLDERID_Programs).map(|p| p.join("Easilith"))
        }
        ShortcutLocation::Desktop => query_known_folder_path(&FOLDERID_Desktop),
    }
}

#[cfg(not(windows))]
fn location_dir(_location: ShortcutLocation) -> Option<PathBuf> {
    None
}

fn shortcut_path(target: ShortcutTarget, location: ShortcutLocation) -> Option<PathBuf> {
    location_dir(location).map(|dir| dir.join(target.file_name()))
}

#[cfg(windows)]
struct ComGuard {
    should_uninit: bool,
}

#[cfg(windows)]
impl ComGuard {
    fn init() -> Result<Self, windows::core::Error> {
        use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
        use windows::Win32::System::Com::{
            CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        };
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr.is_ok() {
            Ok(Self { should_uninit: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(windows::core::Error::from(hr))
        }
    }
}

#[cfg(windows)]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(windows)]
fn read_lnk_target_and_args(lnk_path: &Path) -> Option<(String, String)> {
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};

    let _com = ComGuard::init().ok()?;
    let wide = to_wide(&lnk_path.to_string_lossy());
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        pf.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;

        let mut path_buf = [0u16; 1024];
        link.GetPath(&mut path_buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
            .ok()?;
        let path_len = path_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(path_buf.len());
        let target_path = String::from_utf16_lossy(&path_buf[..path_len])
            .trim()
            .to_string();

        let mut args_buf = [0u16; 512];
        let args = if link.GetArguments(&mut args_buf).is_ok() {
            let args_len = args_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(args_buf.len());
            String::from_utf16_lossy(&args_buf[..args_len])
                .trim()
                .to_string()
        } else {
            String::new()
        };

        Some((target_path, args))
    }
}

#[cfg(not(windows))]
fn read_lnk_target_and_args(_lnk_path: &Path) -> Option<(String, String)> {
    None
}

pub fn query_shortcut_status(target: ShortcutTarget, location: ShortcutLocation) -> ShortcutStatus {
    let Some(lnk_path) = shortcut_path(target, location) else {
        return ShortcutStatus::NotInstalled;
    };
    if fs::symlink_metadata(&lnk_path).is_err() {
        return ShortcutStatus::NotInstalled;
    }
    if reject_symlink_path(&lnk_path, "symlink").is_err() {
        return ShortcutStatus::OutdatedPath;
    }
    let Ok(exe_path) = std::env::current_exe() else {
        return ShortcutStatus::OutdatedPath;
    };
    let expected_exe = normalize_win_path_str(&exe_path);
    let Some((actual_exe, actual_args)) = read_lnk_target_and_args(&lnk_path) else {
        return ShortcutStatus::OutdatedPath;
    };
    let actual_norm = actual_exe.replace('/', "\\");
    if actual_norm.eq_ignore_ascii_case(&expected_exe)
        && actual_args.eq_ignore_ascii_case(target.cli_arg())
    {
        ShortcutStatus::Installed
    } else {
        ShortcutStatus::OutdatedPath
    }
}

pub fn query_all_shortcut_statuses() -> ShortcutStatusMatrix {
    ShortcutStatusMatrix {
        settings_start_menu: query_shortcut_status(
            ShortcutTarget::Settings,
            ShortcutLocation::StartMenu,
        ),
        settings_desktop: query_shortcut_status(
            ShortcutTarget::Settings,
            ShortcutLocation::Desktop,
        ),
        editor_start_menu: query_shortcut_status(
            ShortcutTarget::ImageEditor,
            ShortcutLocation::StartMenu,
        ),
        editor_desktop: query_shortcut_status(
            ShortcutTarget::ImageEditor,
            ShortcutLocation::Desktop,
        ),
    }
}

#[cfg(windows)]
pub fn create_or_update_shortcut(
    target: ShortcutTarget,
    location: ShortcutLocation,
) -> std::io::Result<()> {
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

    let exe_path = std::env::current_exe()?;
    reject_symlink_path(&exe_path, "Исполняемый файл является символической ссылкой")?;
    let exe_str = normalize_win_path_str(&exe_path);
    let work_dir = Path::new(&exe_str)
        .parent()
        .map(normalize_win_path_str)
        .unwrap_or_default();

    let dir = location_dir(location).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "Не удалось определить системную папку ярлыков",
        )
    })?;
    if fs::symlink_metadata(&dir).is_err() {
        fs::create_dir_all(&dir)?;
    }
    let lnk_path = dir.join(target.file_name());
    reject_symlink_path(&lnk_path, "Целевой путь ярлыка содержит символическую ссылку")?;

    let _com = ComGuard::init().map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("Не удалось инициализировать COM: {}", e),
        )
    })?;

    let exe_w = to_wide(&exe_str);
    let args_w = to_wide(target.cli_arg());
    let work_w = to_wide(&work_dir);
    let desc_w = to_wide(target.description());
    let lnk_w = to_wide(&lnk_path.to_string_lossy());

    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
        link.SetPath(PCWSTR(exe_w.as_ptr()))
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
        link.SetArguments(PCWSTR(args_w.as_ptr()))
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
        if !work_dir.is_empty() {
            let _ = link.SetWorkingDirectory(PCWSTR(work_w.as_ptr()));
        }
        let _ = link.SetIconLocation(PCWSTR(exe_w.as_ptr()), 0);
        let _ = link.SetDescription(PCWSTR(desc_w.as_ptr()));

        let pf: IPersistFile = link
            .cast()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
        pf.Save(PCWSTR(lnk_w.as_ptr()), true)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
    }

    Ok(())
}

#[cfg(not(windows))]
pub fn create_or_update_shortcut(
    _target: ShortcutTarget,
    _location: ShortcutLocation,
) -> std::io::Result<()> {
    Ok(())
}

pub fn remove_shortcut(target: ShortcutTarget, location: ShortcutLocation) -> std::io::Result<()> {
    let Some(lnk_path) = shortcut_path(target, location) else {
        return Ok(());
    };
    if fs::symlink_metadata(&lnk_path).is_ok() {
        reject_symlink_path(&lnk_path, "Отказ удаления символической ссылки вместо ярлыка")?;
        fs::remove_file(&lnk_path)?;
    }
    if location == ShortcutLocation::StartMenu {
        if let Some(dir) = location_dir(ShortcutLocation::StartMenu) {
            if let Ok(mut entries) = fs::read_dir(&dir) {
                if entries.next().is_none() {
                    let _ = fs::remove_dir(&dir);
                }
            }
        }
    }
    Ok(())
}

/// Ensures Start Menu shortcuts for both Easilith Settings and Image Editor exist and point
/// to the current executable (only writes `.lnk` files if missing or outdated).
pub fn sync_start_menu_shortcuts() -> std::io::Result<bool> {
    let mut changed = false;
    for target in ShortcutTarget::ALL {
        if query_shortcut_status(target, ShortcutLocation::StartMenu) != ShortcutStatus::Installed {
            create_or_update_shortcut(target, ShortcutLocation::StartMenu)?;
            changed = true;
        }
    }
    Ok(changed)
}

/// Non-blocking Start Menu shortcut synchronization on daemon startup.
/// Skips temporary/Downloads/symlinked binary locations just like Windows autostart.
pub fn sync_start_menu_shortcuts_nonblocking(enabled: bool) {
    if !enabled {
        return;
    }
    if validate_autostart_location().is_err() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("easilith-shortcuts".into())
        .spawn(|| {
            let _ = sync_start_menu_shortcuts();
        });
}
