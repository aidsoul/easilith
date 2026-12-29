use crate::screenshots::io;
use crate::ui_common::{resolve_viewer_exe, to_wide};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use windows::core::w;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Image extensions registered by Easilith for Windows "Open with" and Default Apps integration.
pub const IMAGE_ASSOC_EXTENSIONS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".jfif", ".webp", ".bmp", ".dib", ".gif", ".tif", ".tiff", ".ico",
    ".avif", ".jxl", ".heic", ".heif",
];

const PROG_ID: &str = "Easilith.ImageViewer";
const REGISTERED_APP_NAME: &str = "Easilith";
const CAPABILITIES_SUBKEY: &str = r"Software\Easilith\Capabilities";
const LEGACY_APP_CLASSES_SUBKEY: &str = r"Software\Classes\Applications\easilith.exe";
const DEFAULT_APP_CLASSES_SUBKEY: &str = r"Software\Classes\Applications\easilith-viewer.exe";
const PROGID_SUBKEY: &str = r"Software\Classes\Easilith.ImageViewer";

#[cfg(windows)]
const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
#[cfg(windows)]
const KEY_READ: u32 = 0x20019;
#[cfg(windows)]
const KEY_WRITE: u32 = 0x20006;
#[cfg(windows)]
const REG_SZ: u32 = 1;
#[cfg(windows)]
const ERROR_SUCCESS: i32 = 0;
#[cfg(windows)]
const ERROR_FILE_NOT_FOUND: i32 = 2;
#[cfg(windows)]
const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
#[cfg(windows)]
const SHCNF_IDLIST: u32 = 0x0000;

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    fn RegCreateKeyExW(
        hkey: isize,
        lp_sub_key: *const u16,
        reserved: u32,
        lp_class: *mut u16,
        dw_options: u32,
        sam_desired: u32,
        lp_security_attributes: *const c_void,
        phk_result: *mut isize,
        lpdw_disposition: *mut u32,
    ) -> i32;
    fn RegOpenKeyExW(
        hkey: isize,
        lp_sub_key: *const u16,
        ul_options: u32,
        sam_desired: u32,
        phk_result: *mut isize,
    ) -> i32;
    fn RegQueryValueExW(
        hkey: isize,
        lp_value_name: *const u16,
        lp_reserved: *mut u32,
        lp_type: *mut u32,
        lp_data: *mut u8,
        lpcb_data: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        hkey: isize,
        lp_value_name: *const u16,
        reserved: u32,
        dw_type: u32,
        lp_data: *const u8,
        cb_data: u32,
    ) -> i32;
    fn RegDeleteValueW(hkey: isize, lp_value_name: *const u16) -> i32;
    fn RegDeleteTreeW(hkey: isize, lp_sub_key: *const u16) -> i32;
    fn RegCloseKey(hkey: isize) -> i32;
}

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn SHChangeNotify(
        w_event_id: i32,
        u_flags: u32,
        dw_item1: *const c_void,
        dw_item2: *const c_void,
    );
    fn ShellExecuteW(
        hwnd: isize,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
    fn DragAcceptFiles(hwnd: *mut c_void, f_accept: i32);
    fn DragQueryFileW(hdrop: usize, i_file: u32, lpsz_file: *mut u16, cch: u32) -> u32;
    fn DragFinish(hdrop: usize);
}

/// Registration state of Easilith as a per-user Windows image viewer (`HKCU`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssociationStatus {
    NotRegistered,
    Registered,
    OutdatedPath,
}

#[cfg(windows)]
struct RegKeyGuard(isize);

#[cfg(windows)]
impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn normalize_exe_path_for_registry(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{}", rest)
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    }
}

fn app_classes_subkey_for_exe(exe: &Path) -> String {
    let exe_name = exe
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && !n.contains('\\') && !n.contains('/'))
        .unwrap_or("easilith-viewer.exe");
    format!(r"Software\Classes\Applications\{}", exe_name)
}

/// Converts a CLI or dropped relative path into an absolute path without resolving symlinks
/// (preserving `io::verify_safe_existing_file` symlink/reparse checks while ensuring sibling
/// directory enumeration and Explorer reveal work reliably).
pub(super) fn resolve_viewer_input_path(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path
    }
}

fn expected_viewer_command() -> std::io::Result<(String, String, String)> {
    let exe = resolve_viewer_exe()?;
    io::verify_safe_existing_file(&exe)?;
    let exe_str = normalize_exe_path_for_registry(&exe);
    if exe_str.is_empty() || exe_str.contains('"') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Некорректный путь к исполняемому файлу Easilith",
        ));
    }
    let open_cmd = format!("\"{}\" \"%1\"", exe_str);
    // Negative value instructs Windows Shell to load the icon by explicit Win32 resource ID (ID 1 in easilith-viewer.exe).
    let icon_val = format!("\"{}\",-1", exe_str);
    let app_subkey = app_classes_subkey_for_exe(&exe);
    Ok((open_cmd, icon_val, app_subkey))
}

#[cfg(windows)]
fn reg_set_sz(subkey: &str, value_name: Option<&str>, data: &str) -> std::io::Result<()> {
    let subkey_w = to_wide(subkey);
    let name_w = value_name.map(to_wide);
    let data_w = to_wide(data);
    let mut hkey: isize = 0;
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            std::ptr::null_mut(),
            0,
            KEY_WRITE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        )
    };
    if rc != ERROR_SUCCESS || hkey == 0 {
        return Err(std::io::Error::from_raw_os_error(rc));
    }
    let _guard = RegKeyGuard(hkey);

    let byte_len = (data_w.len() * size_of::<u16>()) as u32;
    let rc = unsafe {
        RegSetValueExW(
            hkey,
            name_w
                .as_ref()
                .map_or(std::ptr::null(), |v| v.as_ptr()),
            0,
            REG_SZ,
            data_w.as_ptr().cast::<u8>(),
            byte_len,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(std::io::Error::from_raw_os_error(rc));
    }
    Ok(())
}

#[cfg(windows)]
fn reg_query_sz(subkey: &str, value_name: Option<&str>) -> Option<String> {
    let subkey_w = to_wide(subkey);
    let name_w = value_name.map(to_wide);
    let name_ptr = name_w
        .as_ref()
        .map_or(std::ptr::null(), |v| v.as_ptr());

    let mut hkey: isize = 0;
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if rc != ERROR_SUCCESS || hkey == 0 {
        return None;
    }
    let _guard = RegKeyGuard(hkey);

    let mut value_type: u32 = 0;
    let mut cb_data: u32 = 0;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            name_ptr,
            std::ptr::null_mut(),
            &mut value_type,
            std::ptr::null_mut(),
            &mut cb_data,
        )
    };
    if rc != ERROR_SUCCESS || value_type != REG_SZ || cb_data == 0 || cb_data > 65_536 {
        return None;
    }

    let units = ((cb_data as usize) + 1) / 2;
    let mut buf = vec![0u16; units];
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            name_ptr,
            std::ptr::null_mut(),
            &mut value_type,
            buf.as_mut_ptr().cast::<u8>(),
            &mut cb_data,
        )
    };
    if rc != ERROR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

#[cfg(windows)]
fn reg_delete_value_ignore_missing(subkey: &str, value_name: &str) {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(value_name);
    let mut hkey: isize = 0;
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            KEY_WRITE,
            &mut hkey,
        )
    };
    if rc != ERROR_SUCCESS || hkey == 0 {
        return;
    }
    let _guard = RegKeyGuard(hkey);
    unsafe {
        let _ = RegDeleteValueW(hkey, name_w.as_ptr());
    }
}

#[cfg(windows)]
fn reg_delete_tree_ignore_missing(subkey: &str) -> std::io::Result<()> {
    let subkey_w = to_wide(subkey);
    let rc = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, subkey_w.as_ptr()) };
    if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(rc))
    }
}

#[cfg(windows)]
fn notify_shell_assoc_changed() {
    unsafe {
        SHChangeNotify(
            SHCNE_ASSOCCHANGED,
            SHCNF_IDLIST,
            std::ptr::null(),
            std::ptr::null(),
        );
    }
}

/// Checks whether Easilith is registered in `HKCU` as a Windows Default Apps image viewer
/// and whether the registered executable path matches the current `easilith.exe`.
pub fn query_windows_association_status() -> AssociationStatus {
    #[cfg(windows)]
    {
        let cmd_subkey = format!(r"{}\shell\open\command", PROGID_SUBKEY);
        let Some(registered_cmd) = reg_query_sz(&cmd_subkey, None) else {
            return AssociationStatus::NotRegistered;
        };
        let Some(cap_path) =
            reg_query_sz(r"Software\RegisteredApplications", Some(REGISTERED_APP_NAME))
        else {
            return AssociationStatus::NotRegistered;
        };
        if !cap_path.eq_ignore_ascii_case(CAPABILITIES_SUBKEY) {
            return AssociationStatus::NotRegistered;
        }
        match expected_viewer_command() {
            Ok((expected_cmd, expected_icon, app_subkey)) => {
                let file_assoc_key = format!(r"{}\FileAssociations", CAPABILITIES_SUBKEY);
                let has_png_assoc = reg_query_sz(&file_assoc_key, Some(".png"))
                    .is_some_and(|v| v.eq_ignore_ascii_case(PROG_ID));
                let app_cmd = reg_query_sz(&format!(r"{}\shell\open\command", app_subkey), None);
                let prog_icon = reg_query_sz(&format!(r"{}\DefaultIcon", PROGID_SUBKEY), None);
                if registered_cmd.eq_ignore_ascii_case(&expected_cmd)
                    && has_png_assoc
                    && app_cmd.is_some_and(|c| c.eq_ignore_ascii_case(&expected_cmd))
                    && prog_icon.is_some_and(|i| i.eq_ignore_ascii_case(&expected_icon))
                {
                    AssociationStatus::Registered
                } else {
                    AssociationStatus::OutdatedPath
                }
            }
            Err(_) => AssociationStatus::OutdatedPath,
        }
    }
    #[cfg(not(windows))]
    {
        AssociationStatus::NotRegistered
    }
}

/// Registers Easilith in `HKCU\Software\Classes` and `HKCU\Software\RegisteredApplications`
/// (no administrator privileges required) so Windows 10/11 lists Easilith in "Открыть с помощью"
/// and "Приложения по умолчанию" for all supported image formats.
pub fn register_windows_image_associations() -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let (open_cmd, icon_val, app_subkey) = expected_viewer_command()?;

        // 1. ProgID: HKCU\Software\Classes\Easilith.ImageViewer
        reg_set_sz(PROGID_SUBKEY, None, "Изображение (Easilith)")?;
        reg_set_sz(PROGID_SUBKEY, Some("FriendlyTypeName"), "Изображение (Easilith)")?;
        reg_set_sz(&format!(r"{}\DefaultIcon", PROGID_SUBKEY), None, &icon_val)?;
        reg_set_sz(
            &format!(r"{}\shell\open", PROGID_SUBKEY),
            Some("FriendlyAppName"),
            "Easilith — Просмотр изображений",
        )?;
        reg_set_sz(
            &format!(r"{}\shell\open\command", PROGID_SUBKEY),
            None,
            &open_cmd,
        )?;

        // 2. Application entry: HKCU\Software\Classes\Applications\<exe_name>
        reg_set_sz(
            &app_subkey,
            Some("FriendlyAppName"),
            "Easilith — Просмотр изображений",
        )?;
        reg_set_sz(&format!(r"{}\DefaultIcon", app_subkey), None, &icon_val)?;
        reg_set_sz(
            &format!(r"{}\shell\open\command", app_subkey),
            None,
            &open_cmd,
        )?;

        // 3. Capabilities & per-extension OpenWithProgids + FileAssociations
        reg_set_sz(
            CAPABILITIES_SUBKEY,
            Some("ApplicationName"),
            "Easilith — Просмотр изображений",
        )?;
        reg_set_sz(
            CAPABILITIES_SUBKEY,
            Some("ApplicationDescription"),
            "Быстрый просмотр изображений PNG, JPEG, WebP, BMP, GIF, TIFF и ICO.",
        )?;
        reg_set_sz(CAPABILITIES_SUBKEY, Some("ApplicationIcon"), &icon_val)?;

        let supported_types_key = format!(r"{}\SupportedTypes", app_subkey);
        let file_assoc_key = format!(r"{}\FileAssociations", CAPABILITIES_SUBKEY);

        for &ext in IMAGE_ASSOC_EXTENSIONS {
            reg_set_sz(&supported_types_key, Some(ext), "")?;
            reg_set_sz(
                &format!(r"Software\Classes\{}\OpenWithProgids", ext),
                Some(PROG_ID),
                "",
            )?;
            reg_set_sz(&file_assoc_key, Some(ext), PROG_ID)?;
        }

        // 4. Register Capabilities under HKCU\Software\RegisteredApplications
        reg_set_sz(
            r"Software\RegisteredApplications",
            Some(REGISTERED_APP_NAME),
            CAPABILITIES_SUBKEY,
        )?;

        notify_shell_assoc_changed();
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Регистрация ассоциаций поддерживается только в Windows",
        ))
    }
}

/// Removes Easilith's per-user image viewer registration from `HKCU` and notifies Windows Shell.
pub fn unregister_windows_image_associations() -> std::io::Result<()> {
    #[cfg(windows)]
    {
        reg_delete_value_ignore_missing(r"Software\RegisteredApplications", REGISTERED_APP_NAME);
        for &ext in IMAGE_ASSOC_EXTENSIONS {
            reg_delete_value_ignore_missing(
                &format!(r"Software\Classes\{}\OpenWithProgids", ext),
                PROG_ID,
            );
        }
        let mut first_err: Option<std::io::Error> = None;
        for res in [
            reg_delete_tree_ignore_missing(CAPABILITIES_SUBKEY),
            reg_delete_tree_ignore_missing(PROGID_SUBKEY),
            reg_delete_tree_ignore_missing(DEFAULT_APP_CLASSES_SUBKEY),
            reg_delete_tree_ignore_missing(LEGACY_APP_CLASSES_SUBKEY),
        ] {
            if let Err(err) = res {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
        if let Ok(exe) = resolve_viewer_exe() {
            let dyn_subkey = app_classes_subkey_for_exe(&exe);
            if !dyn_subkey.eq_ignore_ascii_case(DEFAULT_APP_CLASSES_SUBKEY)
                && !dyn_subkey.eq_ignore_ascii_case(LEGACY_APP_CLASSES_SUBKEY)
            {
                if let Err(err) = reg_delete_tree_ignore_missing(&dyn_subkey) {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        notify_shell_assoc_changed();
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// Opens Windows 10/11 "Приложения по умолчанию" (`ms-settings:defaultapps`) so the user can
/// assign Easilith as their default image viewer for desired file formats.
pub fn open_windows_default_apps_settings() -> bool {
    #[cfg(windows)]
    {
        let op = to_wide("open");
        let uri = to_wide("ms-settings:defaultapps");
        let rc = unsafe {
            ShellExecuteW(
                0,
                op.as_ptr(),
                uri.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL.0,
            )
        };
        rc > 32
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Opens a native Windows file picker (`IFileOpenDialog`) filtered to supported image formats.
/// Callers MUST NOT hold any `RefCell` or `&mut` window state borrow across this modal call.
pub fn pick_image_file_dialog(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let hr_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let should_uninit = hr_init.is_ok();

        struct ComUninitGuard(bool);
        impl Drop for ComUninitGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe {
                        CoUninitialize();
                    }
                }
            }
        }
        let _com_guard = ComUninitGuard(should_uninit);

        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM)
            .ok()?;

        let filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("Изображения (PNG, JPEG, WebP, AVIF, HEIC, JXL, BMP, GIF, TIFF, ICO)"),
                pszSpec: w!("*.png;*.jpg;*.jpeg;*.jfif;*.webp;*.avif;*.heic;*.heif;*.jxl;*.bmp;*.dib;*.gif;*.tif;*.tiff;*.ico"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("Все файлы (*.*)"),
                pszSpec: w!("*.*"),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);
        let _ = dialog.SetFileTypeIndex(1);

        if dialog.Show(owner).is_err() {
            return None;
        }

        let item: IShellItem = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));

        let text = path_str?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    }
}

#[cfg(windows)]
pub(super) unsafe fn enable_drag_accept_files(hwnd: HWND) {
    DragAcceptFiles(hwnd.0, 1);
}

#[cfg(windows)]
pub(super) unsafe fn read_dropped_image_path(hdrop: usize) -> Option<PathBuf> {
    let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
    if count == 0 {
        DragFinish(hdrop);
        return None;
    }
    let limit = count.min(32);
    let mut first_path: Option<PathBuf> = None;
    let mut matched_image: Option<PathBuf> = None;
    for i in 0..limit {
        let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
        if len == 0 || len >= 32_768 {
            continue;
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
        if copied == 0 {
            continue;
        }
        let p = PathBuf::from(String::from_utf16_lossy(&buf[..copied as usize]));
        if io::is_supported_image_extension(&p) {
            matched_image = Some(p);
            break;
        }
        if first_path.is_none() {
            first_path = Some(p);
        }
    }
    DragFinish(hdrop);
    matched_image.or(first_path)
}
