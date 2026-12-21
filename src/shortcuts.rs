use crate::config::{query_known_folder_path, reject_symlink_path, validate_autostart_location};
use crate::icon::AppIconKind;
use crate::ui_common::to_wide;
#[cfg(windows)]
use crate::ui_common::set_shell_link_app_user_model_id;
#[cfg(windows)]
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(windows)]
const SHCNE_UPDATEITEM: i32 = 0x0000_2000;
#[cfg(windows)]
const SHCNF_PATHW: u32 = 0x0005;

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn SHChangeNotify(
        w_event_id: i32,
        u_flags: u32,
        dw_item1: *const c_void,
        dw_item2: *const c_void,
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutTarget {
    Settings,
    ImageEditor,
    ImageViewer,
}

impl ShortcutTarget {
    pub const ALL: [ShortcutTarget; 3] = [
        ShortcutTarget::Settings,
        ShortcutTarget::ImageEditor,
        ShortcutTarget::ImageViewer,
    ];

    pub const fn file_name(self) -> &'static str {
        match self {
            ShortcutTarget::Settings => "Easilith.lnk",
            ShortcutTarget::ImageEditor => "Редактор изображений Easilith.lnk",
            ShortcutTarget::ImageViewer => "Просмотр изображений Easilith.lnk",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            ShortcutTarget::Settings => "Easilith",
            ShortcutTarget::ImageEditor => "Редактор изображений Easilith",
            ShortcutTarget::ImageViewer => "Просмотр изображений Easilith",
        }
    }

    pub const fn cli_arg(self) -> &'static str {
        match self {
            ShortcutTarget::Settings => "--settings",
            ShortcutTarget::ImageEditor => "--editor",
            ShortcutTarget::ImageViewer => "--viewer",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            ShortcutTarget::Settings => "Easilith — настройки и управление модулями",
            ShortcutTarget::ImageEditor => {
                "Редактор изображений Easilith — быстрая вставка и правка из буфера обмена"
            }
            ShortcutTarget::ImageViewer => {
                "Просмотр изображений Easilith — лёгкий просмотрщик изображений"
            }
        }
    }

    /// Win32 `IShellLinkW::SetIconLocation` icon index for `easilith.exe`:
    /// negative `-N` selects explicit PE resource ID `N` (`1` = Main, `2` = Editor, `3` = Viewer).
    pub const fn icon_index(self) -> i32 {
        match self {
            ShortcutTarget::Settings => -(AppIconKind::Main.resource_id() as i32),
            ShortcutTarget::ImageEditor => -(AppIconKind::Editor.resource_id() as i32),
            ShortcutTarget::ImageViewer => -(AppIconKind::Viewer.resource_id() as i32),
        }
    }

    /// `System.AppUserModel.ID` stored inside the `.lnk` property store so Windows
    /// Task Manager, taskbar grouping, and pinning match each mode's dedicated icon & identity.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub const fn app_user_model_id(self) -> Option<&'static str> {
        match self {
            ShortcutTarget::Settings => Some("Easilith.App"),
            ShortcutTarget::ImageEditor => Some("Easilith.Editor"),
            ShortcutTarget::ImageViewer => Some("Easilith.Viewer"),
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
    pub viewer_start_menu: ShortcutStatus,
    pub viewer_desktop: ShortcutStatus,
}

impl Default for ShortcutStatusMatrix {
    fn default() -> Self {
        Self {
            settings_start_menu: ShortcutStatus::NotInstalled,
            settings_desktop: ShortcutStatus::NotInstalled,
            editor_start_menu: ShortcutStatus::NotInstalled,
            editor_desktop: ShortcutStatus::NotInstalled,
            viewer_start_menu: ShortcutStatus::NotInstalled,
            viewer_desktop: ShortcutStatus::NotInstalled,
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
fn read_lnk_metadata(lnk_path: &Path) -> Option<(String, String, String, i32)> {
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

        let mut icon_buf = [0u16; 1024];
        let mut icon_idx = 0i32;
        let icon_path = if link.GetIconLocation(&mut icon_buf, &mut icon_idx).is_ok() {
            let icon_len = icon_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(icon_buf.len());
            String::from_utf16_lossy(&icon_buf[..icon_len])
                .trim()
                .to_string()
        } else {
            String::new()
        };

        Some((target_path, args, icon_path, icon_idx))
    }
}

#[cfg(not(windows))]
fn read_lnk_metadata(_lnk_path: &Path) -> Option<(String, String, String, i32)> {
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
    let Some((actual_exe, actual_args, actual_icon_path, actual_icon_idx)) =
        read_lnk_metadata(&lnk_path)
    else {
        return ShortcutStatus::OutdatedPath;
    };
    let actual_norm = actual_exe.replace('/', "\\");
    let icon_norm = actual_icon_path.replace('/', "\\");
    let expected_icon_idx = target.icon_index();
    let icon_matches = if expected_icon_idx == 0 {
        actual_icon_idx == 0
            && (icon_norm.is_empty() || icon_norm.eq_ignore_ascii_case(&expected_exe))
    } else {
        actual_icon_idx == expected_icon_idx && icon_norm.eq_ignore_ascii_case(&expected_exe)
    };
    if actual_norm.eq_ignore_ascii_case(&expected_exe)
        && actual_args.eq_ignore_ascii_case(target.cli_arg())
        && icon_matches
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
        viewer_start_menu: query_shortcut_status(
            ShortcutTarget::ImageViewer,
            ShortcutLocation::StartMenu,
        ),
        viewer_desktop: query_shortcut_status(
            ShortcutTarget::ImageViewer,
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
    reject_symlink_path(&dir, "Целевая папка ярлыка содержит символическую ссылку")?;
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
        let _ = link.SetIconLocation(PCWSTR(exe_w.as_ptr()), target.icon_index());
        let _ = link.SetDescription(PCWSTR(desc_w.as_ptr()));
        if let Some(aumid) = target.app_user_model_id() {
            set_shell_link_app_user_model_id(link.as_raw(), aumid);
        }

        let pf: IPersistFile = link
            .cast()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
        pf.Save(PCWSTR(lnk_w.as_ptr()), true)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
        SHChangeNotify(
            SHCNE_UPDATEITEM,
            SHCNF_PATHW,
            lnk_w.as_ptr().cast(),
            std::ptr::null(),
        );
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

/// Ensures Start Menu shortcuts for Easilith Settings, Image Editor, and Image Viewer exist and
/// point to the current executable (only writes `.lnk` files if missing or outdated).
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

/// Refreshes any already-existing outdated shortcuts at `location` (for example after moving
/// `easilith.exe` or upgrading an embedded module icon) without creating missing shortcuts.
fn refresh_existing_outdated_shortcuts(location: ShortcutLocation) {
    for target in ShortcutTarget::ALL {
        if query_shortcut_status(target, location) == ShortcutStatus::OutdatedPath {
            let _ = create_or_update_shortcut(target, location);
        }
    }
}

/// Non-blocking shortcut synchronization on daemon startup.
/// Creates/updates Start Menu shortcuts when `enabled` is true, and refreshes any already-existing
/// outdated Desktop/Start Menu shortcuts so updated paths & module icons apply automatically.
/// Skips temporary/Downloads/symlinked binary locations just like Windows autostart.
pub fn sync_start_menu_shortcuts_nonblocking(enabled: bool) {
    if validate_autostart_location().is_err() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("easilith-shortcuts".into())
        .spawn(move || {
            if enabled {
                let _ = sync_start_menu_shortcuts();
            } else {
                refresh_existing_outdated_shortcuts(ShortcutLocation::StartMenu);
            }
            refresh_existing_outdated_shortcuts(ShortcutLocation::Desktop);
        });
}
