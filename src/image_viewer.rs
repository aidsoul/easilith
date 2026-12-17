use crate::config::{AppConfig, ImageViewerWheelMode};
use crate::ipc;
use crate::monitors::{get_monitor_at_cursor, get_primary_monitor, MonitorDescriptor};
use crate::screenshots::io::{self, PixelBuffer, PixelSurface, ViewerLoadedImage};
use crate::screenshots::{self, editor, history};
use crate::ui_common::{
    apply_dark_dwm_frame_colors, color, create_ui_font, draw_icon_copy, draw_icon_folder,
    draw_icon_pencil, draw_text_line, load_app_hicon, pt_in_rect, to_wide, ui_font_face,
    unpack_lparam_coords, Canvas, COL_ACCENT, COL_BTN_BG, COL_BTN_BORDER, COL_BTN_BORDER_HOVER,
    COL_BTN_HOVER, COL_CARD, COL_CARD_BORDER, COL_DIVIDER, COL_PRIMARY_BG, COL_PRIMARY_HOVER,
    COL_PRIMARY_PRESS, COL_SUCCESS_TEXT, COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
    COL_TEXT_SECONDARY,
};
use std::cmp::Ordering as CmpOrdering;
use std::ffi::{c_void, OsStr};
use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint,
    GdiFlush, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, ScreenToClient, SelectObject,
    SetBkMode, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBITMAP, HDC, HFONT, HGDIOBJ,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK,
    VK_CONTROL, VK_DELETE, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_OEM_MINUS, VK_OEM_PLUS,
    VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, FindWindowW,
    GetClientRect, GetCursorPos, GetMessageW, GetWindowLongPtrW, GetWindowRect, IsZoomed,
    KillTimer, LoadCursorW, PostQuitMessage, RegisterClassExW, SendMessageW, SetCursor, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_DBLCLKS,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, GWL_STYLE, HCURSOR, HICON, HTCLIENT, HWND_TOP,
    ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, IDC_SIZEALL, MINMAXINFO, MSG, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SWP_SHOWWINDOW, SW_MAXIMIZE, SW_RESTORE,
    SW_SHOWNORMAL, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WM_SETICON,
    WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WS_CLIPCHILDREN, WS_EX_APPWINDOW,
    WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

// ============================================================================
// Part A: Module Lifecycle, Windows File Associations & File Picker
// ============================================================================

const VIEWER_CLASS: PCWSTR = w!("EasilithPhotoViewer");
const VIEWER_MUTEX: &str = "Local\\EasilithImageViewerMutex";
const VIEWER_STATUS_TIMER_ID: usize = 2;
const VIEWER_ZOOM_TIMER_ID: usize = 3;
const VIEWER_TOAST_MS: u32 = 2400;
const VIEWER_ZOOM_TICK_MS: u32 = 15;
const VIEWER_TOPBAR_DP: i32 = 46;
const VIEWER_STATUS_DP: i32 = 26;
const VIEWER_MIN_W_DP: i32 = 560;
const VIEWER_MIN_H_DP: i32 = 420;
const VIEWER_PROXY_MIN_DIM: u32 = 1920;
const VIEWER_PROXY_MAX_DIM: u32 = 2560;
const VIEWER_PROXY_MAX_PIXELS: usize = 4_096_000;

const WM_SETTEXT_MSG: u32 = 0x000C;
const WM_DROPFILES_MSG: u32 = 0x0233;
const WM_MOUSELEAVE: u32 = 0x02A3;
const VK_F11_CODE: u16 = 0x7A;
const VK_NUMPAD0_CODE: u16 = 0x60;
const VK_ADD_CODE: u16 = 0x6B;
const VK_SUBTRACT_CODE: u16 = 0x6D;

/// Image extensions registered by Easilith for Windows "Open with" and Default Apps integration.
pub const IMAGE_ASSOC_EXTENSIONS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".jfif", ".webp", ".bmp", ".dib", ".gif", ".tif", ".tiff", ".ico",
];

const PROG_ID: &str = "Easilith.ImageViewer";
const REGISTERED_APP_NAME: &str = "Easilith";
const CAPABILITIES_SUBKEY: &str = r"Software\Easilith\Capabilities";
const DEFAULT_APP_CLASSES_SUBKEY: &str = r"Software\Classes\Applications\easilith.exe";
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

#[cfg(windows)]
#[link(name = "shlwapi")]
extern "system" {
    fn StrCmpLogicalW(psz1: *const u16, psz2: *const u16) -> i32;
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
        .unwrap_or("easilith.exe");
    format!(r"Software\Classes\Applications\{}", exe_name)
}

/// Converts a CLI or dropped relative path into an absolute path without resolving symlinks
/// (preserving `io::verify_safe_existing_file` symlink/reparse checks while ensuring sibling
/// directory enumeration and Explorer reveal work reliably).
fn resolve_viewer_input_path(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path
    }
}

fn expected_viewer_command() -> std::io::Result<(String, String, String)> {
    let exe = std::env::current_exe()?;
    io::verify_safe_existing_file(&exe)?;
    let exe_str = normalize_exe_path_for_registry(&exe);
    if exe_str.is_empty() || exe_str.contains('"') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Некорректный путь к исполняемому файлу Easilith",
        ));
    }
    let open_cmd = format!("\"{}\" --viewer \"%1\"", exe_str);
    let icon_val = format!("\"{}\",0", exe_str);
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
            Ok((expected_cmd, _, app_subkey)) => {
                let file_assoc_key = format!(r"{}\FileAssociations", CAPABILITIES_SUBKEY);
                let has_png_assoc = reg_query_sz(&file_assoc_key, Some(".png"))
                    .is_some_and(|v| v.eq_ignore_ascii_case(PROG_ID));
                let app_cmd = reg_query_sz(&format!(r"{}\shell\open\command", app_subkey), None);
                if registered_cmd.eq_ignore_ascii_case(&expected_cmd)
                    && has_png_assoc
                    && app_cmd.is_some_and(|c| c.eq_ignore_ascii_case(&expected_cmd))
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
        ] {
            if let Err(err) = res {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            let dyn_subkey = app_classes_subkey_for_exe(&exe);
            if !dyn_subkey.eq_ignore_ascii_case(DEFAULT_APP_CLASSES_SUBKEY) {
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
                pszName: w!("Изображения (PNG, JPEG, WebP, BMP, GIF, TIFF, ICO)"),
                pszSpec: w!("*.png;*.jpg;*.jpeg;*.jfif;*.webp;*.bmp;*.dib;*.gif;*.tif;*.tiff;*.ico"),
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

/// Returns `true` if at least one `EasilithPhotoViewer` window is currently open.
#[inline]
pub fn is_viewer_open() -> bool {
    unsafe {
        !FindWindowW(VIEWER_CLASS, PCWSTR::null())
            .unwrap_or_default()
            .0
            .is_null()
    }
}

/// Posts a non-blocking `WM_CLOSE` to all open `EasilithPhotoViewer` windows.
pub fn close_active_windows_async() {
    let _ = screenshots::close_windows_by_class(VIEWER_CLASS);
}

/// Spawns an isolated ephemeral child process (`easilith.exe --viewer <path>`) so decoded images
/// and GDI+ codecs never enter the resident daemon's working set.
pub fn spawn_viewer_for_file(path: PathBuf) {
    let Ok(exe_path) = std::env::current_exe() else {
        return;
    };
    let mut cmd = Command::new(exe_path);
    cmd.args([OsStr::new("--viewer"), path.as_os_str()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(child) = cmd.spawn() {
        ipc::allow_foreground_for_pid(child.id());
    }
}

/// Opens `path` in Easilith's Image Viewer when the module is enabled, or falls back to the
/// user's default Windows image viewer when disabled.
pub fn spawn_viewer_or_default(path: PathBuf, cfg: &AppConfig) {
    if cfg.enable_image_viewer_module {
        spawn_viewer_for_file(path);
    } else {
        history::open_image_default(&path);
    }
}

fn monitor_proxy_max_dim(mon: Option<MonitorDescriptor>) -> u32 {
    mon.map(|m| {
        let w = (m.rc_monitor.right - m.rc_monitor.left).max(0) as u32;
        let h = (m.rc_monitor.bottom - m.rc_monitor.top).max(0) as u32;
        w.max(h).clamp(VIEWER_PROXY_MIN_DIM, VIEWER_PROXY_MAX_DIM)
    })
    .unwrap_or(VIEWER_PROXY_MIN_DIM)
}

fn default_proxy_max_dim() -> u32 {
    monitor_proxy_max_dim(get_monitor_at_cursor().or_else(get_primary_monitor))
}

unsafe fn window_proxy_max_dim(hwnd: HWND) -> u32 {
    let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    if !hmon.is_invalid() {
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let w = (mi.rcMonitor.right - mi.rcMonitor.left).max(0) as u32;
            let h = (mi.rcMonitor.bottom - mi.rcMonitor.top).max(0) as u32;
            return w.max(h).clamp(VIEWER_PROXY_MIN_DIM, VIEWER_PROXY_MAX_DIM);
        }
    }
    default_proxy_max_dim()
}

/// Entry point for the isolated ephemeral Image Viewer child process (`--viewer <path>`,
/// `--shot-viewer <path>`, or direct positional image file path from Windows Explorer).
pub fn run_viewer_process(path: PathBuf) -> windows::core::Result<()> {
    let path = resolve_viewer_input_path(path);
    let cfg = AppConfig::load_or_default("config.toml");

    // Validate and decode the bounded display proxy BEFORE closing any existing single-instance
    // viewer window or acquiring the mutex, so a corrupt/missing file never disrupts an open photo.
    let Some(loaded) =
        io::load_viewer_image_proxy(&path, default_proxy_max_dim(), VIEWER_PROXY_MAX_PIXELS)
    else {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("файл");
        crate::ui_common::toast::run_toast_blocking(crate::ui_common::toast::toast_error(
            "Не удалось открыть изображение",
            format!(
                "Файл «{}» повреждён, недоступен или имеет неподдерживаемый формат.",
                name
            ),
        ));
        return Ok(());
    };
    ipc::trim_process_working_set();

    let viewer_guard = if cfg.image_viewer_single_instance {
        screenshots::close_windows_by_class(VIEWER_CLASS);
        let mut guard = None;
        for _ in 0..40 {
            if let Some(g) = ipc::SecuredMutexGuard::acquire(VIEWER_MUTEX) {
                guard = Some(g);
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        guard
    } else {
        None
    };

    let edit_handoff = run_viewer_window(path, loaded, cfg);
    drop(viewer_guard);

    if let Some((edit_path, next_cfg)) = edit_handoff {
        editor::run_editor_blocking_guarded(Some(edit_path), next_cfg, true);
    }
    Ok(())
}

// ============================================================================
// Part B: Native Win32 Photo Viewer Window (`EasilithPhotoViewer`)
// ============================================================================

#[inline]
fn s(px: i32, dpi: i32) -> i32 {
    ((px as i64 * dpi.max(96) as i64) + 48) as i32 / 96
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewerHit {
    Prev,
    Next,
    ZoomOut,
    ZoomFit,
    ZoomIn,
    RotateCw,
    Fullscreen,
    Edit,
    Copy,
    Reveal,
    Delete,
}

#[derive(Default)]
struct ViewerToolbar {
    buttons: Vec<(RECT, ViewerHit)>,
    topbar_rect: RECT,
    status_rect: RECT,
    counter_rect: RECT,
    sep1_x: i32,
    sep2_x: i32,
}

struct ViewerFonts {
    small: HFONT,
}

impl ViewerFonts {
    unsafe fn new(dpi: i32) -> Self {
        let face = ui_font_face();
        Self {
            small: create_ui_font(dpi, 8, 400, face),
        }
    }

    unsafe fn destroy(&mut self) {
        if !self.small.0.is_null() {
            let _ = DeleteObject(self.small);
            self.small = HFONT::default();
        }
    }
}

impl Drop for ViewerFonts {
    fn drop(&mut self) {
        unsafe {
            self.destroy();
        }
    }
}

struct ViewerMips {
    levels: Vec<PixelSurface>,
}

fn downsample_surface_2x(src: &PixelSurface) -> Option<PixelSurface> {
    let w = src.width as usize;
    let h = src.height as usize;
    if w < 16 || h < 16 || (w < 128 && h < 128) || !src.is_valid() {
        return None;
    }
    let nw = w / 2;
    let nh = h / 2;
    match &src.pixels {
        PixelBuffer::Bgr24(data) => {
            let row_bytes = w * 3;
            let mut out = vec![0u8; nw.checked_mul(nh)?.checked_mul(3)?];
            for dy in 0..nh {
                let r0 = (dy * 2) * row_bytes;
                let r1 = r0 + row_bytes;
                let dst_row = &mut out[dy * nw * 3..(dy + 1) * nw * 3];
                for dx in 0..nw {
                    let c0 = dx * 6;
                    let c1 = c0 + 3;
                    let o00 = r0 + c0;
                    let o10 = r0 + c1;
                    let o01 = r1 + c0;
                    let o11 = r1 + c1;
                    let d = dx * 3;
                    dst_row[d] = ((data[o00] as u32
                        + data[o10] as u32
                        + data[o01] as u32
                        + data[o11] as u32
                        + 2)
                        >> 2) as u8;
                    dst_row[d + 1] = ((data[o00 + 1] as u32
                        + data[o10 + 1] as u32
                        + data[o01 + 1] as u32
                        + data[o11 + 1] as u32
                        + 2)
                        >> 2) as u8;
                    dst_row[d + 2] = ((data[o00 + 2] as u32
                        + data[o10 + 2] as u32
                        + data[o01 + 2] as u32
                        + data[o11 + 2] as u32
                        + 2)
                        >> 2) as u8;
                }
            }
            Some(PixelSurface {
                width: nw as u32,
                height: nh as u32,
                pixels: PixelBuffer::Bgr24(out),
            })
        }
        PixelBuffer::Bgra32(data) => {
            let row_bytes = w * 4;
            let mut out = vec![0u8; nw.checked_mul(nh)?.checked_mul(4)?];
            for dy in 0..nh {
                let r0 = (dy * 2) * row_bytes;
                let r1 = r0 + row_bytes;
                let dst_row = &mut out[dy * nw * 4..(dy + 1) * nw * 4];
                for dx in 0..nw {
                    let c0 = dx * 8;
                    let c1 = c0 + 4;
                    let o00 = r0 + c0;
                    let o10 = r0 + c1;
                    let o01 = r1 + c0;
                    let o11 = r1 + c1;
                    let a0 = data[o00 + 3] as u32;
                    let a1 = data[o10 + 3] as u32;
                    let a2 = data[o01 + 3] as u32;
                    let a3 = data[o11 + 3] as u32;
                    let d = dx * 4;
                    if a0 == 255 && a1 == 255 && a2 == 255 && a3 == 255 {
                        dst_row[d] = ((data[o00] as u32
                            + data[o10] as u32
                            + data[o01] as u32
                            + data[o11] as u32
                            + 2)
                            >> 2) as u8;
                        dst_row[d + 1] = ((data[o00 + 1] as u32
                            + data[o10 + 1] as u32
                            + data[o01 + 1] as u32
                            + data[o11 + 1] as u32
                            + 2)
                            >> 2) as u8;
                        dst_row[d + 2] = ((data[o00 + 2] as u32
                            + data[o10 + 2] as u32
                            + data[o01 + 2] as u32
                            + data[o11 + 2] as u32
                            + 2)
                            >> 2) as u8;
                        dst_row[d + 3] = 255;
                    } else {
                        let sum_a = a0 + a1 + a2 + a3;
                        let avg_a = (sum_a + 2) >> 2;
                        if sum_a == 0 {
                            dst_row[d] = 0;
                            dst_row[d + 1] = 0;
                            dst_row[d + 2] = 0;
                            dst_row[d + 3] = 0;
                        } else {
                            let half = sum_a >> 1;
                            dst_row[d] = ((data[o00] as u32 * a0
                                + data[o10] as u32 * a1
                                + data[o01] as u32 * a2
                                + data[o11] as u32 * a3
                                + half)
                                / sum_a)
                                .min(255) as u8;
                            dst_row[d + 1] = ((data[o00 + 1] as u32 * a0
                                + data[o10 + 1] as u32 * a1
                                + data[o01 + 1] as u32 * a2
                                + data[o11 + 1] as u32 * a3
                                + half)
                                / sum_a)
                                .min(255) as u8;
                            dst_row[d + 2] = ((data[o00 + 2] as u32 * a0
                                + data[o10 + 2] as u32 * a1
                                + data[o01 + 2] as u32 * a2
                                + data[o11 + 2] as u32 * a3
                                + half)
                                / sum_a)
                                .min(255) as u8;
                            dst_row[d + 3] = avg_a as u8;
                        }
                    }
                }
            }
            Some(PixelSurface {
                width: nw as u32,
                height: nh as u32,
                pixels: PixelBuffer::Bgra32(out),
            })
        }
    }
}

impl ViewerMips {
    fn build(proxy: &PixelSurface) -> Self {
        let mut levels = Vec::new();
        if let Some(first) = downsample_surface_2x(proxy) {
            levels.push(first);
            while let Some(next) = levels.last().and_then(downsample_surface_2x) {
                levels.push(next);
            }
        }
        Self { levels }
    }
}

struct ViewerState {
    items: Vec<PathBuf>,
    current_index: usize,
    /// True source dimensions (reflecting current `rotation_quarters`), used for status bar & zoom %.
    orig_width: u32,
    orig_height: u32,
    /// Screen-bounded display proxy (`<= 2560px` / `<= 4 MP`) or full native surface for smaller files.
    proxy: PixelSurface,
    /// `true` when `proxy` already holds the native full-resolution image (no lazy full-res needed).
    proxy_is_native: bool,
    /// Compact mipmap pyramid built ONLY from `proxy` (~2–3.6 MB instead of 20–44 MB on 5K/8K).
    mips: ViewerMips,
    /// Full native surface loaded lazily only when zoomed beyond proxy dimensions, and released on fit/zoom-out.
    full_res: Option<PixelSurface>,
    full_res_failed: bool,
    /// Clockwise 90° rotation count (`0..4`) applied lazily when loading full-res or copying.
    rotation_quarters: u8,
    current_file_bytes: u64,
    cfg: AppConfig,
    dpi: i32,
    client_w: i32,
    client_h: i32,
    viewport_rect: RECT,
    /// `true` keeps the image auto-fitted to the viewport when resizing or switching photos.
    fit_mode: bool,
    /// Current scale factor (`1.0` = 100% native pixels).
    zoom: f64,
    zoom_anim_active: bool,
    zoom_target: f64,
    zoom_anchor: Option<(i32, i32)>,
    zoom_last_tick: Instant,
    /// Center of the image relative to the center of `viewport_rect` in client pixels.
    pan_x: f64,
    pan_y: f64,
    panning: bool,
    pan_last_x: i32,
    pan_last_y: i32,
    is_fullscreen: bool,
    saved_window_style: isize,
    saved_window_rect: RECT,
    saved_was_maximized: bool,
    toolbar: ViewerToolbar,
    hovered_btn: Option<ViewerHit>,
    pressed_btn: Option<ViewerHit>,
    tracking_mouse: bool,
    status_msg: Option<(String, bool)>,
    edit_handoff: Option<(PathBuf, AppConfig)>,
    /// Cached reusable DIB backbuffer so panning/zooming never reallocates per frame.
    backbuf_w: i32,
    backbuf_h: i32,
    backbuf_dc: HDC,
    backbuf_bmp: HBITMAP,
    backbuf_old: HGDIOBJ,
    backbuf_ptr: *mut u32,
    /// Small topbar-only SDF canvas (~0.3 MB) — viewport and statusbar render straight into `backbuf_ptr`.
    topbar_canvas: Canvas,
    x_lut: Vec<(usize, usize, u32)>,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
    cursor_move: HCURSOR,
    fonts: ViewerFonts,
    owned_icons: Vec<HICON>,
}

impl ViewerState {
    fn new(
        items: Vec<PathBuf>,
        current_index: usize,
        loaded: ViewerLoadedImage,
        cfg: AppConfig,
        dpi: i32,
    ) -> Self {
        let cursor_arrow =
            unsafe { LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default() };
        let cursor_hand =
            unsafe { LoadCursorW(HINSTANCE::default(), IDC_HAND).unwrap_or_default() };
        let cursor_move =
            unsafe { LoadCursorW(HINSTANCE::default(), IDC_SIZEALL).unwrap_or_default() };
        let fonts = unsafe { ViewerFonts::new(dpi) };
        let mips = ViewerMips::build(&loaded.surface);
        let current_file_bytes = items
            .get(current_index)
            .and_then(|p| fs::symlink_metadata(p).ok())
            .map(|m| m.len())
            .unwrap_or(0);

        Self {
            items,
            current_index,
            orig_width: loaded.orig_width,
            orig_height: loaded.orig_height,
            proxy: loaded.surface,
            proxy_is_native: loaded.is_full_res,
            mips,
            full_res: None,
            full_res_failed: false,
            rotation_quarters: 0,
            current_file_bytes,
            cfg,
            dpi,
            client_w: 1,
            client_h: 1,
            viewport_rect: RECT::default(),
            fit_mode: true,
            zoom: 1.0,
            zoom_anim_active: false,
            zoom_target: 1.0,
            zoom_anchor: None,
            zoom_last_tick: Instant::now(),
            pan_x: 0.0,
            pan_y: 0.0,
            panning: false,
            pan_last_x: 0,
            pan_last_y: 0,
            is_fullscreen: false,
            saved_window_style: 0,
            saved_window_rect: RECT::default(),
            saved_was_maximized: false,
            toolbar: ViewerToolbar::default(),
            hovered_btn: None,
            pressed_btn: None,
            tracking_mouse: false,
            status_msg: None,
            edit_handoff: None,
            backbuf_w: 0,
            backbuf_h: 0,
            backbuf_dc: HDC::default(),
            backbuf_bmp: HBITMAP::default(),
            backbuf_old: HGDIOBJ::default(),
            backbuf_ptr: std::ptr::null_mut(),
            topbar_canvas: Canvas::empty(),
            x_lut: Vec::new(),
            cursor_arrow,
            cursor_hand,
            cursor_move,
            fonts,
            owned_icons: Vec::new(),
        }
    }

    fn set_loaded_image(&mut self, loaded: ViewerLoadedImage) {
        self.full_res = None;
        self.full_res_failed = false;
        self.rotation_quarters = 0;
        self.mips.levels.clear();
        self.orig_width = loaded.orig_width;
        self.orig_height = loaded.orig_height;
        self.proxy_is_native = loaded.is_full_res;
        self.mips = ViewerMips::build(&loaded.surface);
        self.proxy = loaded.surface;
    }

    fn release_full_res(&mut self) {
        if self.full_res.take().is_some() {
            ipc::trim_process_working_set();
        }
    }

    /// Promotes to full native resolution lazily when zoomed past proxy dimensions (after zoom
    /// animation settles), and immediately releases full-res when zoomed back within proxy bounds.
    fn sync_full_res_for_rect(&mut self, img_rect: RECT) {
        if self.proxy_is_native {
            return;
        }
        let dst_w = img_rect.right - img_rect.left;
        let dst_h = img_rect.bottom - img_rect.top;
        let needs_full = !self.fit_mode
            && (dst_w > self.proxy.width as i32 || dst_h > self.proxy.height as i32);

        if needs_full {
            if !self.zoom_anim_active && self.full_res.is_none() && !self.full_res_failed {
                if let Some(path) = self.current_path().map(Path::to_path_buf) {
                    let loaded = io::load_viewer_image_full(&path)
                        .and_then(|s| s.rotate_quarters(self.rotation_quarters));
                    if let Some(surface) = loaded {
                        if surface.is_valid() {
                            self.full_res = Some(surface);
                            ipc::trim_process_working_set();
                            return;
                        }
                    }
                    self.full_res_failed = true;
                }
            }
        } else if !self.zoom_anim_active {
            self.release_full_res();
        }
    }

    #[inline]
    fn current_path(&self) -> Option<&Path> {
        self.items.get(self.current_index).map(PathBuf::as_path)
    }

    #[inline]
    fn current_is_editable(&self) -> bool {
        self.cfg.enable_image_editor_module
            && self
                .current_path()
                .is_some_and(io::is_supported_image_extension)
    }

    #[inline]
    fn scale_px(&self, dp: i32) -> i32 {
        s(dp, self.dpi)
    }

    #[inline]
    fn can_navigate(&self) -> bool {
        self.items.len() > 1
    }

    fn refresh_current_file_size(&mut self) {
        self.current_file_bytes = self
            .current_path()
            .and_then(|p| fs::symlink_metadata(p).ok())
            .map(|m| m.len())
            .unwrap_or(0);
    }

    fn compute_fit_zoom(&self) -> f64 {
        let pad = if self.is_fullscreen { 8 } else { 24 };
        let vw = (self.viewport_rect.right - self.viewport_rect.left - self.scale_px(pad)).max(16);
        let vh = (self.viewport_rect.bottom - self.viewport_rect.top - self.scale_px(pad)).max(16);
        let iw = self.orig_width.max(1) as f64;
        let ih = self.orig_height.max(1) as f64;
        (vw as f64 / iw).min(vh as f64 / ih).min(1.0).max(0.05)
    }

    fn relayout(&mut self) {
        let w = self.client_w.max(1);
        let h = self.client_h.max(1);
        let top_h = self.scale_px(VIEWER_TOPBAR_DP);
        let status_h = self.scale_px(VIEWER_STATUS_DP);

        self.toolbar.buttons.clear();
        self.toolbar.topbar_rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: top_h,
        };
        self.toolbar.status_rect = RECT {
            left: 0,
            top: (h - status_h).max(top_h),
            right: w,
            bottom: h,
        };
        self.viewport_rect = RECT {
            left: 0,
            top: top_h,
            right: w,
            bottom: self.toolbar.status_rect.top,
        };

        let pad = self.scale_px(12);
        let gap = self.scale_px(6);
        let btn_h = self.scale_px(28);
        let btn_y = (top_h - btn_h) / 2;

        // Left cluster: [Prev] [1 / N] [Next] | [-] [100%] [+] | [↻] [⛶]
        let mut x = pad;
        let nav_w = self.scale_px(28);
        self.toolbar.buttons.push((
            RECT {
                left: x,
                top: btn_y,
                right: x + nav_w,
                bottom: btn_y + btn_h,
            },
            ViewerHit::Prev,
        ));
        x += nav_w + self.scale_px(4);

        let counter_w = self.scale_px(58);
        self.toolbar.counter_rect = RECT {
            left: x,
            top: btn_y,
            right: x + counter_w,
            bottom: btn_y + btn_h,
        };
        x += counter_w + self.scale_px(4);

        self.toolbar.buttons.push((
            RECT {
                left: x,
                top: btn_y,
                right: x + nav_w,
                bottom: btn_y + btn_h,
            },
            ViewerHit::Next,
        ));
        x += nav_w + self.scale_px(8);

        self.toolbar.sep1_x = x;
        x += self.scale_px(8);

        let zbtn_w = self.scale_px(28);
        self.toolbar.buttons.push((
            RECT {
                left: x,
                top: btn_y,
                right: x + zbtn_w,
                bottom: btn_y + btn_h,
            },
            ViewerHit::ZoomOut,
        ));
        x += zbtn_w + self.scale_px(4);

        let fit_w = self.scale_px(58);
        self.toolbar.buttons.push((
            RECT {
                left: x,
                top: btn_y,
                right: x + fit_w,
                bottom: btn_y + btn_h,
            },
            ViewerHit::ZoomFit,
        ));
        x += fit_w + self.scale_px(4);

        self.toolbar.buttons.push((
            RECT {
                left: x,
                top: btn_y,
                right: x + zbtn_w,
                bottom: btn_y + btn_h,
            },
            ViewerHit::ZoomIn,
        ));
        x += zbtn_w + self.scale_px(8);

        self.toolbar.sep2_x = x;
        x += self.scale_px(8);

        self.toolbar.buttons.push((
            RECT {
                left: x,
                top: btn_y,
                right: x + zbtn_w,
                bottom: btn_y + btn_h,
            },
            ViewerHit::RotateCw,
        ));
        x += zbtn_w + self.scale_px(4);

        self.toolbar.buttons.push((
            RECT {
                left: x,
                top: btn_y,
                right: x + zbtn_w,
                bottom: btn_y + btn_h,
            },
            ViewerHit::Fullscreen,
        ));
        x += zbtn_w;

        // Right cluster (right-to-left, compact icon-only buttons):
        // [Удалить] [Папка] [Копировать] [Редактировать]
        let mut rx = w - pad;
        let icon_w = self.scale_px(30);

        for hit in [
            ViewerHit::Delete,
            ViewerHit::Reveal,
            ViewerHit::Copy,
            ViewerHit::Edit,
        ] {
            if rx - icon_w <= x + self.scale_px(8) {
                break;
            }
            self.toolbar.buttons.push((
                RECT {
                    left: rx - icon_w,
                    top: btn_y,
                    right: rx,
                    bottom: btn_y + btn_h,
                },
                hit,
            ));
            rx -= icon_w + gap;
        }

        if self.fit_mode {
            self.zoom = self.compute_fit_zoom();
            self.zoom_target = self.zoom;
            self.pan_x = 0.0;
            self.pan_y = 0.0;
        } else {
            self.clamp_pan();
        }
    }

    fn clamp_pan(&mut self) {
        let vw = (self.viewport_rect.right - self.viewport_rect.left).max(1) as f64;
        let vh = (self.viewport_rect.bottom - self.viewport_rect.top).max(1) as f64;
        let dw = self.orig_width as f64 * self.zoom;
        let dh = self.orig_height as f64 * self.zoom;

        if dw <= vw {
            self.pan_x = 0.0;
        } else {
            let max_x = (dw - vw) * 0.5 + self.scale_px(24) as f64;
            self.pan_x = self.pan_x.clamp(-max_x, max_x);
        }

        if dh <= vh {
            self.pan_y = 0.0;
        } else {
            let max_y = (dh - vh) * 0.5 + self.scale_px(24) as f64;
            self.pan_y = self.pan_y.clamp(-max_y, max_y);
        }
    }

    fn image_draw_rect(&self) -> RECT {
        let vcx = (self.viewport_rect.left + self.viewport_rect.right) as f64 * 0.5;
        let vcy = (self.viewport_rect.top + self.viewport_rect.bottom) as f64 * 0.5;
        let dw = (self.orig_width as f64 * self.zoom).round().max(1.0);
        let dh = (self.orig_height as f64 * self.zoom).round().max(1.0);
        let left = (vcx + self.pan_x - dw * 0.5).round() as i32;
        let top = (vcy + self.pan_y - dh * 0.5).round() as i32;
        RECT {
            left,
            top,
            right: left + dw as i32,
            bottom: top + dh as i32,
        }
    }

    fn can_pan(&self) -> bool {
        let vw = (self.viewport_rect.right - self.viewport_rect.left).max(1) as f64;
        let vh = (self.viewport_rect.bottom - self.viewport_rect.top).max(1) as f64;
        (self.orig_width as f64 * self.zoom) > vw + 1.0
            || (self.orig_height as f64 * self.zoom) > vh + 1.0
    }

    fn reset_to_fit(&mut self) {
        self.zoom_anim_active = false;
        self.fit_mode = true;
        self.zoom = self.compute_fit_zoom();
        self.zoom_target = self.zoom;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.release_full_res();
    }

    fn stop_zoom_anim(&mut self, hwnd: HWND) {
        if self.zoom_anim_active {
            self.zoom_anim_active = false;
            unsafe {
                let _ = KillTimer(hwnd, VIEWER_ZOOM_TIMER_ID);
            }
        }
    }

    fn animate_zoom_by(&mut self, hwnd: HWND, factor: f64, anchor_client: Option<(i32, i32)>) {
        let fit = self.compute_fit_zoom();
        let min_zoom = (fit * 0.35).min(0.1).max(0.05);
        let base = if self.zoom_anim_active {
            self.zoom_target
        } else {
            self.zoom
        };
        let mut next_target = (base * factor).clamp(min_zoom, 12.0);
        if (next_target - fit).abs() < 0.008 && anchor_client.is_none() {
            next_target = fit;
        }
        if !self.zoom_anim_active && (next_target / self.zoom.max(0.01) - 1.0).abs() < 0.001 {
            return;
        }
        self.zoom_target = next_target;
        self.zoom_anchor = anchor_client;
        self.fit_mode = false;

        let just_started = !self.zoom_anim_active;
        if just_started {
            self.zoom_anim_active = true;
            self.zoom_last_tick = Instant::now();
            unsafe {
                let _ = SetTimer(hwnd, VIEWER_ZOOM_TIMER_ID, VIEWER_ZOOM_TICK_MS, None);
            }
            self.step_zoom_anim(hwnd, Some(0.30));
        } else {
            self.step_zoom_anim(hwnd, None);
        }
    }

    fn step_zoom_anim(&mut self, hwnd: HWND, force_alpha: Option<f64>) {
        if !self.zoom_anim_active {
            unsafe {
                let _ = KillTimer(hwnd, VIEWER_ZOOM_TIMER_ID);
            }
            return;
        }
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.zoom_last_tick)
            .as_secs_f64()
            .clamp(0.001, 0.05);
        self.zoom_last_tick = now;

        let ratio_err = (self.zoom / self.zoom_target.max(0.01) - 1.0).abs();
        if ratio_err < 0.002 {
            let target = self.zoom_target;
            let anchor = self.zoom_anchor;
            self.stop_zoom_anim(hwnd);
            self.set_zoom_at(target, anchor);
        } else {
            let alpha = force_alpha.unwrap_or_else(|| 1.0 - (-dt / 0.042).exp());
            let ln_cur = self.zoom.max(0.01).ln();
            let ln_tgt = self.zoom_target.max(0.01).ln();
            let next_zoom = (ln_cur + (ln_tgt - ln_cur) * alpha).exp();
            self.set_zoom_at(next_zoom, self.zoom_anchor);
        }
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    fn set_zoom_at(&mut self, next_zoom: f64, anchor_client: Option<(i32, i32)>) {
        let fit = self.compute_fit_zoom();
        let min_zoom = (fit * 0.35).min(0.1).max(0.05);
        let clamped = next_zoom.clamp(min_zoom, 12.0);
        let prev_zoom = self.zoom.max(0.01);

        if (clamped - fit).abs() < 0.008 && anchor_client.is_none() && !self.zoom_anim_active {
            self.reset_to_fit();
            return;
        }

        let vcx = (self.viewport_rect.left + self.viewport_rect.right) as f64 * 0.5;
        let vcy = (self.viewport_rect.top + self.viewport_rect.bottom) as f64 * 0.5;
        let (ax, ay) = anchor_client
            .map(|(x, y)| (x as f64, y as f64))
            .unwrap_or((vcx, vcy));

        let ratio = clamped / prev_zoom;
        let dx = ax - vcx;
        let dy = ay - vcy;
        self.pan_x = dx - (dx - self.pan_x) * ratio;
        self.pan_y = dy - (dy - self.pan_y) * ratio;
        self.zoom = clamped;
        self.fit_mode = false;
        self.clamp_pan();
    }

    fn toggle_fit_or_100(&mut self, anchor_client: Option<(i32, i32)>) {
        self.zoom_anim_active = false;
        let fit = self.compute_fit_zoom();
        if self.fit_mode || (self.zoom - fit).abs() < 0.02 {
            if (fit - 1.0).abs() < 0.02 {
                self.set_zoom_at(2.0, anchor_client);
            } else {
                self.set_zoom_at(1.0, anchor_client);
            }
        } else {
            self.reset_to_fit();
        }
        self.zoom_target = self.zoom;
    }

    fn rotate_90(&mut self, hwnd: HWND, clockwise: bool) {
        self.stop_zoom_anim(hwnd);
        self.full_res = None;
        self.full_res_failed = false;
        if let Some(rotated) = self.proxy.rotate_90(clockwise) {
            std::mem::swap(&mut self.orig_width, &mut self.orig_height);
            self.rotation_quarters = (self.rotation_quarters + if clockwise { 1 } else { 3 }) & 3;
            self.mips.levels.clear();
            self.proxy = rotated;
            self.mips = ViewerMips::build(&self.proxy);
            self.reset_to_fit();
            ipc::trim_process_working_set();
            let msg = if clockwise {
                "Поворот на 90° по часовой."
            } else {
                "Поворот на 90° против часовой."
            };
            self.set_status(hwnd, msg, false);
        }
    }

    fn hit_test_toolbar(&self, x: i32, y: i32) -> Option<ViewerHit> {
        for &(r, hit) in &self.toolbar.buttons {
            if pt_in_rect(r, x, y) {
                return Some(hit);
            }
        }
        None
    }

    fn set_status(&mut self, hwnd: HWND, msg: impl Into<String>, is_error: bool) {
        self.status_msg = Some((msg.into(), is_error));
        unsafe {
            let _ = SetTimer(hwnd, VIEWER_STATUS_TIMER_ID, VIEWER_TOAST_MS, None);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    fn build_window_title_wide(&self) -> Vec<u16> {
        let name = self
            .current_path()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Просмотр изображений");
        to_wide(&format!("{} — Easilith", name))
    }

    /// Loads `path` into the viewer and returns `true` if the active file (and window title) changed.
    fn open_new_file(&mut self, hwnd: HWND, path: PathBuf) -> bool {
        let path = resolve_viewer_input_path(path);
        self.release_full_res();
        let max_dim = unsafe { window_proxy_max_dim(hwnd) };
        let Some(loaded) = io::load_viewer_image_proxy(&path, max_dim, VIEWER_PROXY_MAX_PIXELS)
        else {
            self.set_status(hwnd, "Не удалось открыть выбранный файл изображения.", true);
            return false;
        };
        self.stop_zoom_anim(hwnd);
        let (items, cur_idx) = collect_viewer_items(&path, &self.cfg);
        self.items = items;
        self.current_index = cur_idx;
        self.set_loaded_image(loaded);
        self.refresh_current_file_size();
        self.reset_to_fit();
        self.status_msg = None;
        ipc::trim_process_working_set();
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
        true
    }

    /// Navigates to `target_idx` and returns `true` if the active file (and window title) changed.
    fn navigate_to_index(&mut self, hwnd: HWND, target_idx: usize) -> bool {
        if target_idx >= self.items.len() || target_idx == self.current_index {
            return false;
        }
        self.release_full_res();
        let max_dim = unsafe { window_proxy_max_dim(hwnd) };
        if let Some(loaded) =
            io::load_viewer_image_proxy(&self.items[target_idx], max_dim, VIEWER_PROXY_MAX_PIXELS)
        {
            self.stop_zoom_anim(hwnd);
            self.current_index = target_idx;
            self.set_loaded_image(loaded);
            self.refresh_current_file_size();
            self.reset_to_fit();
            self.status_msg = None;
            ipc::trim_process_working_set();
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            true
        } else {
            self.set_status(hwnd, "Не удалось открыть изображение.", true);
            false
        }
    }

    /// Navigates relative to the current index and returns `true` if the active file changed.
    fn navigate_by(&mut self, hwnd: HWND, delta: isize) -> bool {
        let len = self.items.len();
        if len <= 1 {
            return false;
        }
        self.release_full_res();
        let max_dim = unsafe { window_proxy_max_dim(hwnd) };
        let step = if delta >= 0 { 1isize } else { -1isize };
        let mut idx = self.current_index;
        for _ in 0..(len - 1) {
            idx = ((idx as isize + step).rem_euclid(len as isize)) as usize;
            if let Some(loaded) =
                io::load_viewer_image_proxy(&self.items[idx], max_dim, VIEWER_PROXY_MAX_PIXELS)
            {
                self.stop_zoom_anim(hwnd);
                self.current_index = idx;
                self.set_loaded_image(loaded);
                self.refresh_current_file_size();
                self.reset_to_fit();
                self.status_msg = None;
                ipc::trim_process_working_set();
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return true;
            }
        }
        self.set_status(hwnd, "Не удалось открыть следующее изображение.", true);
        false
    }

    fn action_copy_current(&mut self, hwnd: HWND) {
        let bg = Some((20, 23, 29));
        let ok = if self.proxy_is_native {
            io::copy_surface_to_clipboard(&self.proxy, bg, None)
        } else if let Some(ref full) = self.full_res {
            io::copy_surface_to_clipboard(full, bg, None)
        } else {
            let full_opt = self
                .current_path()
                .and_then(io::load_viewer_image_full)
                .and_then(|s| s.rotate_quarters(self.rotation_quarters));
            let res = if let Some(ref full) = full_opt {
                io::copy_surface_to_clipboard(full, bg, None)
            } else {
                io::copy_surface_to_clipboard(&self.proxy, bg, None)
            };
            drop(full_opt);
            ipc::trim_process_working_set();
            res
        };
        if ok {
            self.set_status(hwnd, "Изображение скопировано в буфер обмена.", false);
        } else {
            self.set_status(hwnd, "Не удалось скопировать изображение.", true);
        }
    }

    fn action_request_edit(&mut self, hwnd: HWND) -> bool {
        self.cfg.enable_image_editor_module =
            AppConfig::load_or_default("config.toml").enable_image_editor_module;
        if !self.cfg.enable_image_editor_module {
            self.set_status(
                hwnd,
                "Модуль «Редактор изображений» отключён в настройках.",
                true,
            );
            return false;
        }
        let Some(path) = self.current_path().map(Path::to_path_buf) else {
            return false;
        };
        if !io::is_supported_image_extension(&path) {
            self.set_status(
                hwnd,
                "Формат текущего файла не поддерживается редактором.",
                true,
            );
            return false;
        }
        self.edit_handoff = Some((path, self.cfg.clone()));
        true
    }

    /// Applies the result of `history::delete_image_with_fallback` after the modal flow completes
    /// (no `&mut` borrow was held across the Win32 dialog).
    /// Returns `(should_close, title_changed)`.
    fn apply_delete_outcome(
        &mut self,
        hwnd: HWND,
        outcome: history::DeleteScreenshotOutcome,
        in_screenshots: bool,
    ) -> (bool, bool) {
        match outcome {
            history::DeleteScreenshotOutcome::MovedToRecycleBin
            | history::DeleteScreenshotOutcome::DeletedPermanently => {
                if in_screenshots {
                    screenshots::notify_screenshots_history_changed();
                }
                self.release_full_res();
                if self.current_index < self.items.len() {
                    self.items.remove(self.current_index);
                }
                if self.items.is_empty() {
                    return (true, false);
                }
                if self.current_index >= self.items.len() {
                    self.current_index = self.items.len() - 1;
                }

                self.stop_zoom_anim(hwnd);
                let max_dim = unsafe { window_proxy_max_dim(hwnd) };
                let mut loaded_next = false;
                while !self.items.is_empty() {
                    let idx = self.current_index.min(self.items.len() - 1);
                    if let Some(loaded) =
                        io::load_viewer_image_proxy(&self.items[idx], max_dim, VIEWER_PROXY_MAX_PIXELS)
                    {
                        self.current_index = idx;
                        self.set_loaded_image(loaded);
                        self.refresh_current_file_size();
                        self.reset_to_fit();
                        loaded_next = true;
                        break;
                    }
                    self.items.remove(idx);
                    if self.current_index >= self.items.len() && !self.items.is_empty() {
                        self.current_index = self.items.len() - 1;
                    }
                }
                if !loaded_next {
                    return (true, false);
                }
                ipc::trim_process_working_set();
                let toast = if outcome == history::DeleteScreenshotOutcome::DeletedPermanently {
                    "Файл удалён безвозвратно."
                } else {
                    "Файл перемещён в Корзину."
                };
                self.set_status(hwnd, toast, false);
                (false, true)
            }
            history::DeleteScreenshotOutcome::Canceled => (false, false),
            history::DeleteScreenshotOutcome::NotAllowed => {
                self.set_status(hwnd, "Удаление недоступно для данного файла.", true);
                (false, false)
            }
            history::DeleteScreenshotOutcome::Failed => {
                self.set_status(hwnd, "Не удалось удалить файл.", true);
                (false, false)
            }
        }
    }

    unsafe fn destroy_backbuffer(&mut self) {
        if !self.backbuf_dc.0.is_null() {
            if !self.backbuf_old.0.is_null() {
                SelectObject(self.backbuf_dc, self.backbuf_old);
                self.backbuf_old = HGDIOBJ::default();
            }
            if !self.backbuf_bmp.0.is_null() {
                let _ = DeleteObject(self.backbuf_bmp);
                self.backbuf_bmp = HBITMAP::default();
            }
            let _ = DeleteDC(self.backbuf_dc);
            self.backbuf_dc = HDC::default();
        }
        self.backbuf_ptr = std::ptr::null_mut();
        self.backbuf_w = 0;
        self.backbuf_h = 0;
    }

    unsafe fn ensure_backbuffer(&mut self, screen_dc: HDC, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if !self.backbuf_dc.0.is_null()
            && !self.backbuf_ptr.is_null()
            && self.backbuf_w == w
            && self.backbuf_h == h
        {
            return true;
        }

        self.destroy_backbuffer();

        let dc = CreateCompatibleDC(screen_dc);
        if dc.0.is_null() {
            return false;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let Ok(bmp) =
            CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0)
        else {
            let _ = DeleteDC(dc);
            return false;
        };
        if bmp.0.is_null() || bits_ptr.is_null() {
            if !bmp.0.is_null() {
                let _ = DeleteObject(bmp);
            }
            let _ = DeleteDC(dc);
            return false;
        }

        let old = SelectObject(dc, bmp);
        let _ = SetBkMode(dc, TRANSPARENT);
        self.backbuf_dc = dc;
        self.backbuf_bmp = bmp;
        self.backbuf_old = old;
        self.backbuf_ptr = bits_ptr.cast::<u32>();
        self.backbuf_w = w;
        self.backbuf_h = h;
        true
    }

    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }

        let w = self.client_w.max(1);
        let h = self.client_h.max(1);
        let dpi = self.dpi;
        let scale = (dpi as f32 / 96.0).max(1.0);
        let border_w = scale.round().max(1.0);

        if !self.ensure_backbuffer(hdc, w, h) {
            let _ = EndPaint(hwnd, &ps);
            return;
        }

        let img_rect = self.image_draw_rect();
        self.sync_full_res_for_rect(img_rect);

        let total_px = (w as usize).saturating_mul(h as usize);
        if self.backbuf_ptr.is_null() || total_px == 0 {
            let _ = EndPaint(hwnd, &ps);
            return;
        }
        let backbuf = std::slice::from_raw_parts_mut(self.backbuf_ptr, total_px);

        // 1. Render topbar chrome into compact topbar-only canvas (~0.3 MB) and upload its rows.
        let top_h = (self.toolbar.topbar_rect.bottom - self.toolbar.topbar_rect.top)
            .max(1)
            .min(h);
        let mut topbar = std::mem::replace(&mut self.topbar_canvas, Canvas::empty());
        topbar.reset(w, top_h, COL_CARD);
        topbar.draw_hline(0, w, top_h - 1, COL_DIVIDER);

        let sep_y0 = self.scale_px(10);
        let sep_y1 = top_h - self.scale_px(10);
        topbar.draw_vline(self.toolbar.sep1_x, sep_y0, sep_y1, COL_DIVIDER);
        topbar.draw_vline(self.toolbar.sep2_x, sep_y0, sep_y1, COL_DIVIDER);

        let nav_enabled = self.can_navigate();
        let edit_enabled = self.current_is_editable();
        for &(r, hit) in &self.toolbar.buttons {
            let is_hov = self.hovered_btn == Some(hit);
            let is_prs = self.pressed_btn == Some(hit);
            let cx = (r.left + r.right) as f32 * 0.5;
            let cy = (r.top + r.bottom) as f32 * 0.5;

            match hit {
                ViewerHit::Prev | ViewerHit::Next => {
                    let (bg, bcol, icol) = if !nav_enabled {
                        (COL_CARD, COL_CARD_BORDER, COL_TEXT_DIM)
                    } else if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    let dir = if hit == ViewerHit::Prev { -1.0 } else { 1.0 };
                    let a = 3.5 * scale;
                    topbar.draw_segment(
                        cx - dir * a * 0.4,
                        cy - a,
                        cx + dir * a * 0.55,
                        cy,
                        1.5 * scale,
                        icol,
                    );
                    topbar.draw_segment(
                        cx + dir * a * 0.55,
                        cy,
                        cx - dir * a * 0.4,
                        cy + a,
                        1.5 * scale,
                        icol,
                    );
                }
                ViewerHit::ZoomOut | ViewerHit::ZoomIn => {
                    let (bg, bcol, icol) = if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    let a = 4.2 * scale;
                    topbar.draw_segment(cx - a, cy, cx + a, cy, 1.5 * scale, icol);
                    if hit == ViewerHit::ZoomIn {
                        topbar.draw_segment(cx, cy - a, cx, cy + a, 1.5 * scale, icol);
                    }
                }
                ViewerHit::ZoomFit => {
                    let (bg, bcol) = if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                }
                ViewerHit::RotateCw => {
                    let (bg, bcol, icol) = if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_viewer_rotate_icon(&mut topbar, cx, cy, scale, icol);
                }
                ViewerHit::Fullscreen => {
                    let (bg, bcol, icol) = if self.is_fullscreen {
                        (color(36, 62, 86), COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_viewer_fullscreen_icon(&mut topbar, cx, cy, scale, self.is_fullscreen, icol);
                }
                ViewerHit::Edit => {
                    if edit_enabled {
                        let bg = if is_prs {
                            COL_PRIMARY_PRESS
                        } else if is_hov {
                            COL_PRIMARY_HOVER
                        } else {
                            COL_PRIMARY_BG
                        };
                        topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, None);
                        draw_icon_pencil(&mut topbar, cx, cy, scale, COL_TEXT_PRIMARY);
                    } else {
                        topbar.draw_rounded_box(
                            r,
                            self.scale_px(5) as f32,
                            COL_CARD,
                            Some((COL_CARD_BORDER, border_w)),
                        );
                        draw_icon_pencil(&mut topbar, cx, cy, scale, COL_TEXT_DIM);
                    }
                }
                ViewerHit::Copy => {
                    let (bg, bcol, icol) = if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_icon_copy(&mut topbar, cx, cy, scale, icol);
                }
                ViewerHit::Reveal => {
                    let (bg, bcol, icol) = if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_icon_folder(&mut topbar, cx, cy, scale, icol);
                }
                ViewerHit::Delete => {
                    let (bg, bcol, icol) = if is_prs {
                        (color(92, 34, 38), color(220, 86, 86), color(255, 224, 224))
                    } else if is_hov {
                        (color(74, 34, 38), color(200, 82, 82), color(255, 196, 196))
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_viewer_trash_icon(&mut topbar, cx, cy, scale * 0.95, icol);
                }
            }
        }

        let topbar_px = (w as usize).saturating_mul(top_h as usize);
        if topbar.pixels.len() >= topbar_px && backbuf.len() >= topbar_px {
            backbuf[..topbar_px].copy_from_slice(&topbar.pixels[..topbar_px]);
        }

        // 2. Render viewport & statusbar directly into the DIB backbuffer (zero full-window Canvas)
        let clip_rect = self.viewport_rect;
        let vp_y0 = clip_rect.top.max(top_h).min(h) as usize;
        let vp_y1 = clip_rect.bottom.max(vp_y0 as i32).min(h) as usize;
        let vp_bg = pack_colorref(color(20, 23, 29));
        let stride = w as usize;
        for py in vp_y0..vp_y1 {
            let row = py * stride;
            backbuf[row..row + stride].fill(vp_bg);
        }

        let frame_rect = RECT {
            left: img_rect.left - 1,
            top: img_rect.top - 1,
            right: img_rect.right + 1,
            bottom: img_rect.bottom + 1,
        };
        draw_clipped_frame_buf(backbuf, w, h, frame_rect, clip_rect, color(48, 54, 66));

        let mut x_lut = std::mem::take(&mut self.x_lut);
        blit_scaled_viewport(
            backbuf,
            w,
            h,
            &self.proxy,
            self.full_res.as_ref(),
            self.proxy_is_native,
            &self.mips,
            &mut x_lut,
            img_rect,
            clip_rect,
            self.cfg.image_viewer_checkerboard,
            dpi,
        );
        self.x_lut = x_lut;

        let sr = self.toolbar.status_rect;
        let st_y0 = sr.top.max(top_h).min(h);
        let st_y1 = sr.bottom.max(st_y0).min(h);
        let card_bg = pack_colorref(COL_CARD);
        for py in st_y0..st_y1 {
            let row = (py as usize) * stride;
            backbuf[row..row + stride].fill(card_bg);
        }
        if sr.top >= 0 && sr.top < h {
            let row = (sr.top as usize) * stride;
            backbuf[row..row + stride].fill(pack_colorref(COL_DIVIDER));
        }

        let _ = GdiFlush();

        // 3. Draw crisp ClearType toolbar & status text on top
        let counter_text = format!(
            "{} / {}",
            self.current_index.saturating_add(1),
            self.items.len().max(1)
        );
        draw_text_line(
            self.backbuf_dc,
            self.fonts.small,
            COL_TEXT_SECONDARY,
            self.toolbar.counter_rect,
            &counter_text,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        let zoom_pct = (self.zoom * 100.0).round() as i32;
        let zoom_label = format!("{}%", zoom_pct);

        for &(r, hit) in &self.toolbar.buttons {
            if hit == ViewerHit::ZoomFit {
                let is_hov = self.hovered_btn == Some(hit);
                draw_text_line(
                    self.backbuf_dc,
                    self.fonts.small,
                    if is_hov {
                        COL_TEXT_PRIMARY
                    } else {
                        COL_TEXT_SECONDARY
                    },
                    r,
                    &zoom_label,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
        }

        // Status bar text: left = image dimensions + size + format + filename; right = status toast or shortcuts
        let pad = self.scale_px(12);
        let file_name = self
            .current_path()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Изображение");
        let ext_upper = self
            .current_path()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_uppercase())
            .unwrap_or_default();
        let size_str = format_file_size(self.current_file_bytes);
        let left_info = if ext_upper.is_empty() {
            format!(
                "{} × {}  •  {}  •  {}  •  {}%",
                self.orig_width, self.orig_height, size_str, file_name, zoom_pct
            )
        } else {
            format!(
                "{} × {}  •  {}  •  {}  •  {}",
                self.orig_width, self.orig_height, size_str, ext_upper, file_name
            )
        };
        let split_x = (w * 54) / 100;
        draw_text_line(
            self.backbuf_dc,
            self.fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: sr.left + pad,
                top: sr.top,
                right: split_x,
                bottom: sr.bottom,
            },
            &left_info,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let (right_text, right_col) = if let Some((msg, is_err)) = &self.status_msg {
            (
                msg.as_str(),
                if *is_err {
                    color(248, 113, 113)
                } else {
                    COL_SUCCESS_TEXT
                },
            )
        } else if let Some(hov) = self.hovered_btn {
            let hint = match hov {
                ViewerHit::Prev => "Предыдущее изображение (←)",
                ViewerHit::Next => "Следующее изображение (→)",
                ViewerHit::ZoomOut => "Уменьшить (-)",
                ViewerHit::ZoomFit => "Вписать в окно / 100% (0)",
                ViewerHit::ZoomIn => "Увеличить (+)",
                ViewerHit::RotateCw => "Повернуть на 90° по часовой (R)",
                ViewerHit::Fullscreen => {
                    if self.is_fullscreen {
                        "Выйти из полноэкранного режима (F11)"
                    } else {
                        "Во весь экран (F11)"
                    }
                }
                ViewerHit::Edit => {
                    if !self.cfg.enable_image_editor_module {
                        "Модуль «Редактор изображений» отключён в настройках"
                    } else if edit_enabled {
                        "Открыть в редакторе изображений (E)"
                    } else {
                        "Неподдерживаемый формат файла для редактора"
                    }
                }
                ViewerHit::Copy => "Копировать в буфер обмена (Ctrl+C)",
                ViewerHit::Reveal => "Показать файл в Проводнике",
                ViewerHit::Delete => "Удалить в Корзину (Delete)",
            };
            (hint, COL_TEXT_SECONDARY)
        } else {
            (
                "←/→ листать  •  R поворот  •  F11 экран  •  Ctrl+O открыть  •  Esc выход",
                COL_TEXT_DIM,
            )
        };
        draw_text_line(
            self.backbuf_dc,
            self.fonts.small,
            right_col,
            RECT {
                left: split_x + self.scale_px(8),
                top: sr.top,
                right: sr.right - pad,
                bottom: sr.bottom,
            },
            right_text,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let _ = BitBlt(hdc, 0, 0, w, h, self.backbuf_dc, 0, 0, SRCCOPY);
        self.topbar_canvas = topbar;
        let _ = EndPaint(hwnd, &ps);
    }
}

impl Drop for ViewerState {
    fn drop(&mut self) {
        unsafe {
            self.destroy_backbuffer();
            for icon in self.owned_icons.drain(..) {
                if !icon.0.is_null() {
                    let _ = DestroyIcon(icon);
                }
            }
        }
    }
}

fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} Б", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} КБ", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} МБ", bytes as f64 / (1024.0 * 1024.0))
    }
}


fn canonical_eq(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn compare_names_natural(a: &Path, b: &Path) -> CmpOrdering {
    let na = a.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let nb = b.file_name().and_then(|s| s.to_str()).unwrap_or("");
    #[cfg(windows)]
    {
        let wa = to_wide(na);
        let wb = to_wide(nb);
        let rc = unsafe { StrCmpLogicalW(wa.as_ptr(), wb.as_ptr()) };
        if rc < 0 {
            CmpOrdering::Less
        } else if rc > 0 {
            CmpOrdering::Greater
        } else {
            na.cmp(nb)
        }
    }
    #[cfg(not(windows))]
    {
        na.to_lowercase().cmp(&nb.to_lowercase())
    }
}

fn collect_viewer_items(target: &Path, cfg: &AppConfig) -> (Vec<PathBuf>, usize) {
    let root_dir = cfg.effective_screenshots_dir();
    if history::is_screenshot_within_root(&root_dir, target) {
        let entries = history::scan_screenshots_history(&root_dir);
        if !entries.is_empty() {
            if let Some(pos) = entries.iter().position(|e| canonical_eq(&e.path, target)) {
                let paths = entries.into_iter().map(|e| e.path).collect();
                return (paths, pos);
            }
        }
    }

    // Collect all supported sibling image files in the target's folder, sorted naturally
    // (matching Windows Explorer order: photo2.jpg before photo10.jpg).
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Some(parent) = target.parent() {
        if io::verify_real_non_reparse_dir(parent).is_ok() {
            if let Ok(rd) = fs::read_dir(parent) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if !io::is_supported_image_extension(&p) {
                        continue;
                    }
                    if let Ok(meta) = fs::symlink_metadata(&p) {
                        if meta.is_file()
                            && !meta.file_type().is_symlink()
                            && !io::is_dangerous_reparse_path(&p)
                        {
                            paths.push(p);
                        }
                    }
                }
            }
        }
    }
    paths.sort_by(|a, b| compare_names_natural(a, b));
    if let Some(pos) = paths.iter().position(|p| canonical_eq(p, target)) {
        (paths, pos)
    } else {
        paths.insert(0, target.to_path_buf());
        (paths, 0)
    }
}

fn draw_viewer_trash_icon(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let t = (1.35 * scale).max(1.0);
    let w = 4.6 * scale;
    let h = 5.2 * scale;
    canvas.draw_segment(
        cx - w - 1.2 * scale,
        cy - h * 0.65,
        cx + w + 1.2 * scale,
        cy - h * 0.65,
        t,
        col,
    );
    canvas.draw_segment(
        cx - w * 0.42,
        cy - h * 1.0,
        cx + w * 0.42,
        cy - h * 1.0,
        t,
        col,
    );
    canvas.draw_segment(
        cx - w * 0.85,
        cy - h * 0.45,
        cx - w * 0.65,
        cy + h,
        t,
        col,
    );
    canvas.draw_segment(
        cx + w * 0.85,
        cy - h * 0.45,
        cx + w * 0.65,
        cy + h,
        t,
        col,
    );
    canvas.draw_segment(cx - w * 0.65, cy + h, cx + w * 0.65, cy + h, t, col);
    canvas.draw_segment(
        cx - w * 0.25,
        cy - h * 0.2,
        cx - w * 0.2,
        cy + h * 0.72,
        (1.1 * scale).max(1.0),
        col,
    );
    canvas.draw_segment(
        cx + w * 0.25,
        cy - h * 0.2,
        cx + w * 0.2,
        cy + h * 0.72,
        (1.1 * scale).max(1.0),
        col,
    );
}

fn draw_viewer_rotate_icon(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let t = (1.35 * scale).max(1.15);
    let r = 4.6 * scale;
    let arc_cy = cy + 0.3 * scale;
    // Exact SDF circular arc from +38° (bottom-right) sweeping 292° clockwise to 330° (top-right).
    let start_rad = 38.0_f32.to_radians();
    let sweep_rad = 292.0_f32.to_radians();
    canvas.draw_arc(cx, arc_cy, r, start_rad, sweep_rad, t, col);

    // Crisp pixel-aligned 90° clockwise arrowhead right at the 330° arc endpoint.
    let end_rad = start_rad + sweep_rad;
    let ax = cx + end_rad.cos() * r;
    let ay = arc_cy + end_rad.sin() * r;
    let barb = 2.85 * scale;
    canvas.draw_segment(ax, ay, ax - barb, ay, t, col);
    canvas.draw_segment(ax, ay, ax, ay - barb, t, col);
}

fn draw_viewer_fullscreen_icon(
    canvas: &mut Canvas,
    cx: f32,
    cy: f32,
    scale: f32,
    active: bool,
    col: COLORREF,
) {
    let t = (1.4 * scale).max(1.0);
    let r = 4.6 * scale;
    let arm = 2.6 * scale;
    if !active {
        // Outward corner brackets
        for &(sx, sy) in &[(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let x = cx + sx * r;
            let y = cy + sy * r;
            canvas.draw_segment(x, y, x - sx * arm, y, t, col);
            canvas.draw_segment(x, y, x, y - sy * arm, t, col);
        }
    } else {
        // Inward exit-fullscreen brackets
        let ir = 2.0 * scale;
        for &(sx, sy) in &[(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let x = cx + sx * ir;
            let y = cy + sy * ir;
            canvas.draw_segment(x, y, x + sx * arm, y, t, col);
            canvas.draw_segment(x, y, x, y + sy * arm, t, col);
        }
    }
}

/// Updates the window caption from `ViewerState` without holding any `&mut ViewerState`
/// borrow across the synchronous `SendMessageW(WM_SETTEXT)` dispatch.
unsafe fn sync_viewer_window_title(hwnd: HWND, ptr: *mut ViewerState) {
    if ptr.is_null() {
        return;
    }
    let title = (&*ptr).build_window_title_wide();
    let _ = SendMessageW(
        hwnd,
        WM_SETTEXT_MSG,
        WPARAM(0),
        LPARAM(title.as_ptr() as isize),
    );
}

/// Toggles borderless fullscreen mode without holding any `&mut ViewerState` borrow across
/// `SetWindowPos` / `ShowWindow` (which synchronously re-enter `viewer_wnd_proc`).
unsafe fn toggle_fullscreen_window(hwnd: HWND, ptr: *mut ViewerState) {
    if ptr.is_null() {
        return;
    }
    let entering = {
        let st = &mut *ptr;
        st.stop_zoom_anim(hwnd);
        !st.is_fullscreen
    };
    if entering {
        let saved_style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let saved_max = IsZoomed(hwnd).as_bool();
        let mut wr = RECT::default();
        let has_wr = GetWindowRect(hwnd, &mut wr).is_ok();

        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !hmon.is_invalid() && GetMonitorInfoW(hmon, &mut mi).as_bool() {
            {
                let st = &mut *ptr;
                st.saved_window_style = saved_style;
                st.saved_was_maximized = saved_max;
                if has_wr {
                    st.saved_window_rect = wr;
                }
                st.is_fullscreen = true;
            }
            let fs_style = (WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN).0 as isize;
            SetWindowLongPtrW(hwnd, GWL_STYLE, fs_style);
            let mr = mi.rcMonitor;
            let _ = SetWindowPos(
                hwnd,
                HWND_TOP,
                mr.left,
                mr.top,
                mr.right - mr.left,
                mr.bottom - mr.top,
                SWP_NOOWNERZORDER | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            );
        }
    } else {
        let (restore_style, saved_rect, was_maximized) = {
            let st = &mut *ptr;
            st.is_fullscreen = false;
            let style = if st.saved_window_style != 0 {
                st.saved_window_style
            } else {
                (WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN).0 as isize
            };
            (style, st.saved_window_rect, st.saved_was_maximized)
        };
        SetWindowLongPtrW(hwnd, GWL_STYLE, restore_style);
        if saved_rect.right > saved_rect.left && saved_rect.bottom > saved_rect.top {
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                saved_rect.left,
                saved_rect.top,
                saved_rect.right - saved_rect.left,
                saved_rect.bottom - saved_rect.top,
                SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
            );
        }
        if was_maximized {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        } else {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
    }
}

fn run_viewer_window(
    path: PathBuf,
    loaded: ViewerLoadedImage,
    cfg: AppConfig,
) -> Option<(PathBuf, AppConfig)> {
    let (items, cur_idx) = collect_viewer_items(&path, &cfg);

    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            return None;
        };
        let hinstance = HINSTANCE(hmod.0);

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(viewer_wnd_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
            lpszClassName: VIEWER_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let mon = get_monitor_at_cursor().or_else(get_primary_monitor);
        let (work, mon_dpi) = mon
            .map(|m| (m.rc_work, (m.dpi as i32).max(96)))
            .unwrap_or((
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1080,
                },
                96,
            ));

        let work_w = (work.right - work.left).max(800);
        let work_h = (work.bottom - work.top).max(600);
        let top_h = s(VIEWER_TOPBAR_DP, mon_dpi);
        let status_h = s(VIEWER_STATUS_DP, mon_dpi);
        let pad_px = s(48, mon_dpi);
        let min_w = s(VIEWER_MIN_W_DP, mon_dpi);
        let min_h = s(VIEWER_MIN_H_DP, mon_dpi);

        let max_client_w = ((work_w as f32 * 0.88).round() as i32).max(min_w);
        let max_client_h = ((work_h as f32 * 0.88).round() as i32).max(min_h);
        let desired_client_w = (loaded.orig_width as i32 + pad_px).clamp(min_w, max_client_w);
        let desired_client_h =
            (loaded.orig_height as i32 + top_h + status_h + pad_px).clamp(min_h, max_client_h);

        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        let ex_style = WS_EX_APPWINDOW;
        let mut adj = RECT {
            left: 0,
            top: 0,
            right: desired_client_w,
            bottom: desired_client_h,
        };
        let _ = AdjustWindowRectExForDpi(&mut adj, style, false, ex_style, mon_dpi as u32);
        let win_w = (adj.right - adj.left).min(work_w);
        let win_h = (adj.bottom - adj.top).min(work_h);
        let win_x = work.left + (work_w - win_w) / 2;
        let win_y = work.top + (work_h - win_h) / 2;

        let mut initial_state = Box::new(ViewerState::new(items, cur_idx, loaded, cfg.clone(), mon_dpi));
        ipc::trim_process_working_set();
        let title_wide = initial_state.build_window_title_wide();

        let big_dim = s(32, mon_dpi);
        let small_dim = s(16, mon_dpi);
        let (big_icon, big_owned) = load_app_hicon(hinstance, big_dim);
        let (small_icon, small_owned) = load_app_hicon(hinstance, small_dim);
        if big_owned && !big_icon.0.is_null() {
            initial_state.owned_icons.push(big_icon);
        }
        if small_owned && !small_icon.0.is_null() {
            initial_state.owned_icons.push(small_icon);
        }

        // Transfer ownership to a raw pointer before CreateWindowExW so re-entrant Win32
        // callbacks never alias a live Box<ViewerState> on this stack frame.
        let state_ptr: *mut ViewerState = Box::into_raw(initial_state);

        let Ok(hwnd) = CreateWindowExW(
            ex_style,
            VIEWER_CLASS,
            PCWSTR(title_wide.as_ptr()),
            style,
            win_x,
            win_y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance,
            Some(state_ptr.cast()),
        ) else {
            drop(Box::from_raw(state_ptr));
            return None;
        };

        apply_dark_dwm_frame_colors(hwnd, COL_CARD, COL_CARD_BORDER);
        #[cfg(windows)]
        DragAcceptFiles(hwnd.0, 1);

        if !big_icon.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(big_icon.0 as isize),
            );
        }
        if !small_icon.0.is_null() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(small_icon.0 as isize),
            );
        }

        let mut client = RECT::default();
        let has_client = GetClientRect(hwnd, &mut client).is_ok();
        let actual_dpi = (GetDpiForWindow(hwnd) as i32).max(96);
        {
            let st = &mut *state_ptr;
            if has_client {
                st.client_w = (client.right - client.left).max(1);
                st.client_h = (client.bottom - client.top).max(1);
            }
            if actual_dpi != st.dpi {
                st.dpi = actual_dpi;
                st.fonts = ViewerFonts::new(actual_dpi);
            }
            st.relayout();
        }

        editor::bring_editor_to_front(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let mut state = Box::from_raw(state_ptr);
        state.edit_handoff.take()
    }
}

#[cfg(windows)]
unsafe fn read_dropped_image_path(hdrop: usize) -> Option<PathBuf> {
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

unsafe extern "system" fn viewer_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_GETMINMAXINFO => {
            let st = &*ptr;
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            mmi.ptMinTrackSize.x = s(VIEWER_MIN_W_DP, st.dpi);
            mmi.ptMinTrackSize.y = s(VIEWER_MIN_H_DP, st.dpi);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (((wparam.0 >> 16) & 0xFFFF) as i32).max(96);
            {
                let st = &mut *ptr;
                st.stop_zoom_anim(hwnd);
                st.dpi = new_dpi;
                st.fonts = ViewerFonts::new(new_dpi);
            }
            if lparam.0 != 0 {
                let suggested = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
            if !ptr_now.is_null() {
                let st = &mut *ptr_now;
                let mut client = RECT::default();
                if GetClientRect(hwnd, &mut client).is_ok() {
                    st.client_w = (client.right - client.left).max(1);
                    st.client_h = (client.bottom - client.top).max(1);
                }
                st.relayout();
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let st = &mut *ptr;
            let w = (lparam.0 & 0xFFFF) as i16 as i32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if w > 0 && h > 0 {
                st.stop_zoom_anim(hwnd);
                st.client_w = w;
                st.client_h = h;
                st.relayout();
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_DROPFILES_MSG => {
            #[cfg(windows)]
            if let Some(dropped) = read_dropped_image_path(wparam.0) {
                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                if !fresh_ptr.is_null() {
                    let changed = (&mut *fresh_ptr).open_new_file(hwnd, dropped);
                    if changed {
                        sync_viewer_window_title(hwnd, fresh_ptr);
                    }
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            (&mut *ptr).paint(hwnd);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                let st = &*ptr;
                let mut cur = POINT::default();
                let in_viewport = GetCursorPos(&mut cur).is_ok()
                    && ScreenToClient(hwnd, &mut cur).as_bool()
                    && pt_in_rect(st.viewport_rect, cur.x, cur.y);

                let cursor_id = if st.panning {
                    st.cursor_move
                } else if st.hovered_btn.is_some() {
                    if (matches!(st.hovered_btn, Some(ViewerHit::Prev | ViewerHit::Next))
                        && !st.can_navigate())
                        || (st.hovered_btn == Some(ViewerHit::Edit) && !st.current_is_editable())
                    {
                        st.cursor_arrow
                    } else {
                        st.cursor_hand
                    }
                } else if in_viewport && st.can_pan() {
                    st.cursor_move
                } else {
                    st.cursor_arrow
                };
                if !cursor_id.0.is_null() {
                    SetCursor(cursor_id);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let st = &mut *ptr;
            if !st.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                st.tracking_mouse = true;
            }
            let (mx, my) = unpack_lparam_coords(lparam);
            if st.panning {
                let dx = (mx - st.pan_last_x) as f64;
                let dy = (my - st.pan_last_y) as f64;
                st.pan_last_x = mx;
                st.pan_last_y = my;
                st.pan_x += dx;
                st.pan_y += dy;
                st.clamp_pan();
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            let next_hov = st.hit_test_toolbar(mx, my);
            if next_hov != st.hovered_btn {
                st.hovered_btn = next_hov;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let st = &mut *ptr;
            st.tracking_mouse = false;
            if st.hovered_btn.take().is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (needs_capture, needs_repaint) = {
                let st = &mut *ptr;
                let (mx, my) = unpack_lparam_coords(lparam);
                if let Some(hit) = st.hit_test_toolbar(mx, my) {
                    st.pressed_btn = Some(hit);
                    st.hovered_btn = Some(hit);
                    (true, true)
                } else if pt_in_rect(st.viewport_rect, mx, my) && st.can_pan() {
                    st.stop_zoom_anim(hwnd);
                    st.panning = true;
                    st.pan_last_x = mx;
                    st.pan_last_y = my;
                    (true, false)
                } else {
                    (false, false)
                }
            };
            if needs_capture {
                SetCapture(hwnd);
            }
            if needs_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let st = &mut *ptr;
            let (mx, my) = unpack_lparam_coords(lparam);
            if pt_in_rect(st.viewport_rect, mx, my) {
                st.stop_zoom_anim(hwnd);
                st.toggle_fit_or_100(Some((mx, my)));
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let st = &mut *ptr;
            st.panning = false;
            if st.pressed_btn.take().is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONUP => {
            let (was_panning, pressed, released) = {
                let st = &mut *ptr;
                let (mx, my) = unpack_lparam_coords(lparam);
                let was_pan = st.panning;
                st.panning = false;
                let prs = st.pressed_btn.take();
                let rel = st.hit_test_toolbar(mx, my);
                st.hovered_btn = rel;
                (was_pan, prs, rel)
            };
            if was_panning || pressed.is_some() {
                let _ = ReleaseCapture();
            }
            let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
            if ptr_now.is_null() {
                return LRESULT(0);
            }
            let mut should_close = false;
            let mut title_changed = false;
            if let Some(hit) = pressed {
                if released == Some(hit) {
                    if hit == ViewerHit::Delete {
                        let delete_args = {
                            let st = &*ptr_now;
                            st.current_path()
                                .map(|p| (st.cfg.effective_screenshots_dir(), p.to_path_buf()))
                        };
                        if let Some((root_dir, target_path)) = delete_args {
                            let (outcome, in_shots) =
                                history::delete_image_with_fallback(hwnd, &root_dir, &target_path);
                            let fresh_ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                            if !fresh_ptr.is_null() {
                                (should_close, title_changed) = (&mut *fresh_ptr)
                                    .apply_delete_outcome(hwnd, outcome, in_shots);
                            }
                        }
                    } else if hit == ViewerHit::Fullscreen {
                        toggle_fullscreen_window(hwnd, ptr_now);
                    } else if hit == ViewerHit::Reveal {
                        let reveal_path = {
                            let st = &*ptr_now;
                            st.current_path().map(Path::to_path_buf)
                        };
                        if let Some(path) = reveal_path {
                            history::reveal_image_in_explorer(&path);
                        }
                    } else {
                        let st = &mut *ptr_now;
                        match hit {
                            ViewerHit::Prev => {
                                title_changed = st.navigate_by(hwnd, -1);
                            }
                            ViewerHit::Next => {
                                title_changed = st.navigate_by(hwnd, 1);
                            }
                            ViewerHit::ZoomOut => st.animate_zoom_by(hwnd, 1.0 / 1.25, None),
                            ViewerHit::ZoomFit => {
                                st.stop_zoom_anim(hwnd);
                                st.toggle_fit_or_100(None);
                            }
                            ViewerHit::ZoomIn => st.animate_zoom_by(hwnd, 1.25, None),
                            ViewerHit::RotateCw => st.rotate_90(hwnd, true),
                            ViewerHit::Edit => {
                                should_close = st.action_request_edit(hwnd);
                            }
                            ViewerHit::Copy => st.action_copy_current(hwnd),
                            ViewerHit::Reveal | ViewerHit::Delete | ViewerHit::Fullscreen => {}
                        }
                    }
                }
            }
            if title_changed && !should_close {
                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                sync_viewer_window_title(hwnd, fresh_ptr);
            }
            if should_close {
                let _ = DestroyWindow(hwnd);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let mut title_changed = false;
            {
                let st = &mut *ptr;
                let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                if delta != 0 {
                    let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                    let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                    let do_navigate = match st.cfg.image_viewer_wheel_mode {
                        ImageViewerWheelMode::Zoom => shift && !ctrl,
                        ImageViewerWheelMode::Navigate => !ctrl,
                    };
                    if do_navigate {
                        title_changed = st.navigate_by(hwnd, if delta > 0 { -1 } else { 1 });
                    } else {
                        let (sx, sy) = unpack_lparam_coords(lparam);
                        let mut pt = POINT { x: sx, y: sy };
                        let anchor = if ScreenToClient(hwnd, &mut pt).as_bool()
                            && pt_in_rect(st.viewport_rect, pt.x, pt.y)
                        {
                            Some((pt.x, pt.y))
                        } else {
                            None
                        };
                        let steps = delta as f64 / 120.0;
                        let factor = 1.18_f64.powf(steps);
                        st.animate_zoom_by(hwnd, factor, anchor);
                    }
                }
            }
            if title_changed {
                sync_viewer_window_title(hwnd, ptr);
            }
            LRESULT(0)
        }
        WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            let alt = (lparam.0 & (1 << 29)) != 0;
            let is_repeat = (lparam.0 & (1 << 30)) != 0;
            if alt && vk == VK_RETURN.0 {
                if !is_repeat {
                    toggle_fullscreen_window(hwnd, ptr);
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                let st = &mut *ptr;
                st.tracking_mouse = false;
                st.panning = false;
                let changed = st.hovered_btn.take().is_some() | st.pressed_btn.take().is_some();
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let is_repeat = (lparam.0 & (1 << 30)) != 0;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let mut should_close = false;
            let mut title_changed = false;

            if vk == VK_DELETE.0 && !is_repeat {
                let delete_args = {
                    let st = &*ptr;
                    st.current_path()
                        .map(|p| (st.cfg.effective_screenshots_dir(), p.to_path_buf()))
                };
                if let Some((root_dir, target_path)) = delete_args {
                    let (outcome, in_shots) =
                        history::delete_image_with_fallback(hwnd, &root_dir, &target_path);
                    let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                    if !fresh_ptr.is_null() {
                        (should_close, title_changed) =
                            (&mut *fresh_ptr).apply_delete_outcome(hwnd, outcome, in_shots);
                    }
                }
            } else if ctrl && vk == b'O' as u16 && !is_repeat {
                if let Some(picked) = pick_image_file_dialog(hwnd) {
                    let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                    if !fresh_ptr.is_null() {
                        title_changed = (&mut *fresh_ptr).open_new_file(hwnd, picked);
                    }
                }
            } else if vk == VK_F11_CODE && !is_repeat {
                toggle_fullscreen_window(hwnd, ptr);
            } else if vk == VK_ESCAPE.0 && !is_repeat {
                if (&*ptr).is_fullscreen {
                    toggle_fullscreen_window(hwnd, ptr);
                } else {
                    should_close = true;
                }
            } else {
                let st = &mut *ptr;
                match vk {
                    x if !ctrl && (x == VK_LEFT.0 || x == VK_PRIOR.0 || x == VK_BACK.0) => {
                        title_changed = st.navigate_by(hwnd, -1);
                    }
                    x if !ctrl && (x == VK_RIGHT.0 || x == VK_NEXT.0 || x == VK_SPACE.0) => {
                        title_changed = st.navigate_by(hwnd, 1);
                    }
                    x if !ctrl && x == VK_HOME.0 => {
                        title_changed = st.navigate_to_index(hwnd, 0);
                    }
                    x if !ctrl && x == VK_END.0 => {
                        let last = st.items.len().saturating_sub(1);
                        title_changed = st.navigate_to_index(hwnd, last);
                    }
                    x if x == VK_OEM_PLUS.0 || x == VK_ADD_CODE => {
                        st.animate_zoom_by(hwnd, 1.25, None);
                    }
                    x if x == VK_OEM_MINUS.0 || x == VK_SUBTRACT_CODE => {
                        st.animate_zoom_by(hwnd, 1.0 / 1.25, None);
                    }
                    x if x == b'0' as u16 || x == VK_NUMPAD0_CODE => {
                        st.stop_zoom_anim(hwnd);
                        st.reset_to_fit();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    x if !ctrl && x == b'R' as u16 => {
                        st.rotate_90(hwnd, !shift);
                    }
                    x if !ctrl && x == b'L' as u16 => {
                        st.rotate_90(hwnd, false);
                    }
                    x if !ctrl && !is_repeat && (x == b'E' as u16 || x == VK_RETURN.0) => {
                        should_close = st.action_request_edit(hwnd);
                    }
                    x if ctrl && x == b'C' as u16 => {
                        st.action_copy_current(hwnd);
                    }
                    _ => {}
                }
            }
            if title_changed && !should_close {
                let fresh_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ViewerState;
                sync_viewer_window_title(hwnd, fresh_ptr);
            }
            if should_close {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == VIEWER_STATUS_TIMER_ID {
                let _ = KillTimer(hwnd, VIEWER_STATUS_TIMER_ID);
                let st = &mut *ptr;
                if st.status_msg.take().is_some() {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            } else if wparam.0 == VIEWER_ZOOM_TIMER_ID {
                (&mut *ptr).step_zoom_anim(hwnd, None);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, VIEWER_STATUS_TIMER_ID);
            let _ = KillTimer(hwnd, VIEWER_ZOOM_TIMER_ID);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[inline(always)]
const fn pack_colorref(c: COLORREF) -> u32 {
    let v = c.0;
    0xFF00_0000 | ((v & 0xFF) << 16) | (v & 0xFF00) | ((v >> 16) & 0xFF)
}

fn draw_clipped_frame_buf(
    buf: &mut [u32],
    buf_w: i32,
    buf_h: i32,
    frame_rect: RECT,
    clip: RECT,
    col: COLORREF,
) {
    let l = frame_rect.left.max(clip.left).max(0);
    let r = frame_rect.right.min(clip.right).min(buf_w);
    let t = frame_rect.top.max(clip.top).max(0);
    let b = frame_rect.bottom.min(clip.bottom).min(buf_h);
    if l >= r || t >= b {
        return;
    }
    let packed = pack_colorref(col);
    let stride = buf_w as usize;
    let lu = l as usize;
    let ru = r as usize;
    if frame_rect.top >= clip.top && frame_rect.top < clip.bottom && frame_rect.top >= 0 && frame_rect.top < buf_h {
        let row = (frame_rect.top as usize) * stride;
        buf[row + lu..row + ru].fill(packed);
    }
    let bot_y = frame_rect.bottom - 1;
    if bot_y >= clip.top && bot_y < clip.bottom && bot_y >= 0 && bot_y < buf_h {
        let row = (bot_y as usize) * stride;
        buf[row + lu..row + ru].fill(packed);
    }
    if frame_rect.left >= clip.left && frame_rect.left < clip.right && frame_rect.left >= 0 && frame_rect.left < buf_w {
        let lx = frame_rect.left as usize;
        for py in t..b {
            buf[(py as usize) * stride + lx] = packed;
        }
    }
    let right_x = frame_rect.right - 1;
    if right_x >= clip.left && right_x < clip.right && right_x >= 0 && right_x < buf_w {
        let rx = right_x as usize;
        for py in t..b {
            buf[(py as usize) * stride + rx] = packed;
        }
    }
}

#[inline]
fn bg_pixel_rgb(checkerboard: bool, rel_x: i32, rel_y: i32, tile: i32) -> (u32, u32, u32) {
    if !checkerboard {
        (20, 23, 29)
    } else if (((rel_x / tile) + (rel_y / tile)) & 1) == 0 {
        (32, 37, 45)
    } else {
        (44, 51, 62)
    }
}

#[inline(always)]
fn read_bgr24_px(row: &[u8], sx: usize) -> u32 {
    let off = sx * 3;
    0xFF00_0000
        | ((row[off + 2] as u32) << 16)
        | ((row[off + 1] as u32) << 8)
        | (row[off] as u32)
}

#[inline(always)]
fn read_bgra32_px(row: &[u8], sx: usize) -> u32 {
    let off = sx * 4;
    u32::from_le_bytes([row[off], row[off + 1], row[off + 2], row[off + 3]])
}

#[inline(always)]
fn composite_or_opaque(
    r: u32,
    g: u32,
    b: u32,
    a: u32,
    checkerboard: bool,
    rel_x: i32,
    rel_y: i32,
    tile: i32,
) -> u32 {
    if a >= 255 {
        0xFF00_0000 | (r << 16) | (g << 8) | b
    } else {
        let (bg_r, bg_g, bg_b) = bg_pixel_rgb(checkerboard, rel_x, rel_y, tile);
        if a == 0 {
            0xFF00_0000 | (bg_r << 16) | (bg_g << 8) | bg_b
        } else {
            let inv = 255 - a;
            let cr = (r * a + bg_r * inv + 127) / 255;
            let cg = (g * a + bg_g * inv + 127) / 255;
            let cb = (b * a + bg_b * inv + 127) / 255;
            0xFF00_0000 | (cr << 16) | (cg << 8) | cb
        }
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn bilinear_blend_u32(
    p00: u32,
    p10: u32,
    p01: u32,
    p11: u32,
    wx: u32,
    wy: u32,
    has_alpha: bool,
    checkerboard: bool,
    rel_x: i32,
    rel_y: i32,
    tile: i32,
) -> u32 {
    let inv_wx = 256 - wx;
    let inv_wy = 256 - wy;
    let w00 = inv_wx * inv_wy;
    let w10 = wx * inv_wy;
    let w01 = inv_wx * wy;
    let w11 = wx * wy;

    if has_alpha {
        let a0 = (p00 >> 24) & 0xFF;
        let a1 = (p10 >> 24) & 0xFF;
        let a2 = (p01 >> 24) & 0xFF;
        let a3 = (p11 >> 24) & 0xFF;
        if (a0 & a1 & a2 & a3) != 255 {
            let wa00 = (w00 * a0) as u64;
            let wa10 = (w10 * a1) as u64;
            let wa01 = (w01 * a2) as u64;
            let wa11 = (w11 * a3) as u64;
            let sum_wa = wa00 + wa10 + wa01 + wa11;
            let (bg_r, bg_g, bg_b) = bg_pixel_rgb(checkerboard, rel_x, rel_y, tile);
            if sum_wa == 0 {
                return 0xFF00_0000 | (bg_r << 16) | (bg_g << 8) | bg_b;
            }
            const DENOM: u64 = 255 * 65_536;
            const HALF: u64 = DENOM / 2;
            let inv_wa = DENOM - sum_wa;
            let cr = ((((p00 >> 16) & 0xFF) as u64 * wa00
                + ((p10 >> 16) & 0xFF) as u64 * wa10
                + ((p01 >> 16) & 0xFF) as u64 * wa01
                + ((p11 >> 16) & 0xFF) as u64 * wa11
                + bg_r as u64 * inv_wa
                + HALF)
                / DENOM) as u32;
            let cg = ((((p00 >> 8) & 0xFF) as u64 * wa00
                + ((p10 >> 8) & 0xFF) as u64 * wa10
                + ((p01 >> 8) & 0xFF) as u64 * wa01
                + ((p11 >> 8) & 0xFF) as u64 * wa11
                + bg_g as u64 * inv_wa
                + HALF)
                / DENOM) as u32;
            let cb = (((p00 & 0xFF) as u64 * wa00
                + (p10 & 0xFF) as u64 * wa10
                + (p01 & 0xFF) as u64 * wa01
                + (p11 & 0xFF) as u64 * wa11
                + bg_b as u64 * inv_wa
                + HALF)
                / DENOM) as u32;
            return 0xFF00_0000 | (cr << 16) | (cg << 8) | cb;
        }
    }

    let r = ((((p00 >> 16) & 0xFF) * w00
        + ((p10 >> 16) & 0xFF) * w10
        + ((p01 >> 16) & 0xFF) * w01
        + ((p11 >> 16) & 0xFF) * w11
        + 32_768)
        >> 16)
        .min(255);
    let g = ((((p00 >> 8) & 0xFF) * w00
        + ((p10 >> 8) & 0xFF) * w10
        + ((p01 >> 8) & 0xFF) * w01
        + ((p11 >> 8) & 0xFF) * w11
        + 32_768)
        >> 16)
        .min(255);
    let b = (((p00 & 0xFF) * w00
        + (p10 & 0xFF) * w10
        + (p01 & 0xFF) * w01
        + (p11 & 0xFF) * w11
        + 32_768)
        >> 16)
        .min(255);

    0xFF00_0000 | (r << 16) | (g << 8) | b
}

fn fill_bilinear_x_lut(
    x_lut: &mut Vec<(usize, usize, u32)>,
    x0: i32,
    x1: i32,
    dst_left: i32,
    dst_w: i32,
    sw: usize,
) {
    x_lut.clear();
    x_lut.reserve((x1 - x0) as usize);
    let sw_i = sw as i64;
    let dw_i = dst_w as i64;
    let max_u = (sw_i - 1) << 16;
    for px in x0..x1 {
        let dx = (px - dst_left) as i64;
        let u = ((((dx * 2 + 1) * sw_i) << 15) / dw_i - 32_768).clamp(0, max_u);
        let sx0 = (u >> 16) as usize;
        let sx1 = (sx0 + 1).min(sw - 1);
        let wx = (((u & 0xFFFF) + 128) >> 8).min(256) as u32;
        x_lut.push((sx0, sx1, wx));
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_surface_bilinear(
    dst: &mut [u32],
    cw: usize,
    src: &PixelSurface,
    x_lut: &mut Vec<(usize, usize, u32)>,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    dst_rect: RECT,
    dst_w: i32,
    dst_h: i32,
    checkerboard: bool,
    tile: i32,
) {
    let sw = src.width as usize;
    let sh = src.height as usize;
    fill_bilinear_x_lut(x_lut, x0, x1, dst_rect.left, dst_w, sw);
    let sh_i = sh as i64;
    let dh_i = dst_h as i64;
    let max_v = (sh_i - 1) << 16;

    match &src.pixels {
        PixelBuffer::Bgr24(data) => {
            let row_bytes = sw * 3;
            for py in y0..y1 {
                let dy = (py - dst_rect.top) as i64;
                let v = ((((dy * 2 + 1) * sh_i) << 15) / dh_i - 32_768).clamp(0, max_v);
                let sy0 = (v >> 16) as usize;
                let sy1 = (sy0 + 1).min(sh - 1);
                let wy = (((v & 0xFFFF) + 128) >> 8).min(256) as u32;
                let row0 = &data[sy0 * row_bytes..(sy0 + 1) * row_bytes];
                let row1 = &data[sy1 * row_bytes..(sy1 + 1) * row_bytes];
                let dst_row = (py as usize) * cw + (x0 as usize);
                for (i, &(sx0, sx1, wx)) in x_lut.iter().enumerate() {
                    dst[dst_row + i] = bilinear_blend_u32(
                        read_bgr24_px(row0, sx0),
                        read_bgr24_px(row0, sx1),
                        read_bgr24_px(row1, sx0),
                        read_bgr24_px(row1, sx1),
                        wx,
                        wy,
                        false,
                        false,
                        0,
                        0,
                        tile,
                    );
                }
            }
        }
        PixelBuffer::Bgra32(data) => {
            let row_bytes = sw * 4;
            for py in y0..y1 {
                let dy = (py - dst_rect.top) as i64;
                let v = ((((dy * 2 + 1) * sh_i) << 15) / dh_i - 32_768).clamp(0, max_v);
                let sy0 = (v >> 16) as usize;
                let sy1 = (sy0 + 1).min(sh - 1);
                let wy = (((v & 0xFFFF) + 128) >> 8).min(256) as u32;
                let row0 = &data[sy0 * row_bytes..(sy0 + 1) * row_bytes];
                let row1 = &data[sy1 * row_bytes..(sy1 + 1) * row_bytes];
                let dst_row = (py as usize) * cw + (x0 as usize);
                let rel_y = py - dst_rect.top;
                for (i, &(sx0, sx1, wx)) in x_lut.iter().enumerate() {
                    let rel_x = (x0 + i as i32) - dst_rect.left;
                    dst[dst_row + i] = bilinear_blend_u32(
                        read_bgra32_px(row0, sx0),
                        read_bgra32_px(row0, sx1),
                        read_bgra32_px(row1, sx0),
                        read_bgra32_px(row1, sx1),
                        wx,
                        wy,
                        true,
                        checkerboard,
                        rel_x,
                        rel_y,
                        tile,
                    );
                }
            }
        }
    }
}

/// High-speed mipmapped viewport blitter writing directly into the DIB backbuffer clipped to
/// `clip_rect`, selecting between proxy mipmaps, bounded proxy, or lazy full-res `PixelSurface`.
#[allow(clippy::too_many_arguments)]
fn blit_scaled_viewport(
    dst: &mut [u32],
    dst_buf_w: i32,
    dst_buf_h: i32,
    proxy: &PixelSurface,
    full_res: Option<&PixelSurface>,
    proxy_is_native: bool,
    mips: &ViewerMips,
    x_lut: &mut Vec<(usize, usize, u32)>,
    dst_rect: RECT,
    clip_rect: RECT,
    checkerboard: bool,
    dpi: i32,
) {
    if !proxy.is_valid() || dst_buf_w <= 0 || dst_buf_h <= 0 {
        return;
    }
    let dst_w = dst_rect.right - dst_rect.left;
    let dst_h = dst_rect.bottom - dst_rect.top;
    if dst_w <= 0 || dst_h <= 0 {
        return;
    }

    let x0 = dst_rect.left.max(clip_rect.left).max(0);
    let y0 = dst_rect.top.max(clip_rect.top).max(0);
    let x1 = dst_rect.right.min(clip_rect.right).min(dst_buf_w);
    let y1 = dst_rect.bottom.min(clip_rect.bottom).min(dst_buf_h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let (src, src_is_full) = match full_res {
        Some(full)
            if full.is_valid()
                && (dst_w > proxy.width as i32 || dst_h > proxy.height as i32) =>
        {
            (full, true)
        }
        _ => (proxy, proxy_is_native),
    };

    let src_w = src.width as usize;
    let src_h = src.height as usize;
    let cw = dst_buf_w as usize;
    let tile = s(10, dpi).max(6);

    if dst_w == src.width as i32 && dst_h == src.height as i32 {
        let sx_start = (x0 - dst_rect.left) as usize;
        let count = (x1 - x0) as usize;
        match &src.pixels {
            PixelBuffer::Bgr24(data) => {
                let row_bytes = src_w * 3;
                for py in y0..y1 {
                    let sy = (py - dst_rect.top) as usize;
                    let src_row = &data[sy * row_bytes..(sy + 1) * row_bytes];
                    let dst_row_off = (py as usize) * cw + (x0 as usize);
                    for i in 0..count {
                        dst[dst_row_off + i] = read_bgr24_px(src_row, sx_start + i);
                    }
                }
            }
            PixelBuffer::Bgra32(data) => {
                let row_bytes = src_w * 4;
                for py in y0..y1 {
                    let sy = (py - dst_rect.top) as usize;
                    let src_row = &data[sy * row_bytes..(sy + 1) * row_bytes];
                    let dst_row_off = (py as usize) * cw + (x0 as usize);
                    let rel_y = py - dst_rect.top;
                    for i in 0..count {
                        let px = read_bgra32_px(src_row, sx_start + i);
                        let a = (px >> 24) & 0xFF;
                        if a == 255 {
                            dst[dst_row_off + i] = px;
                        } else {
                            dst[dst_row_off + i] = composite_or_opaque(
                                (px >> 16) & 0xFF,
                                (px >> 8) & 0xFF,
                                px & 0xFF,
                                a,
                                checkerboard,
                                (sx_start + i) as i32,
                                rel_y,
                                tile,
                            );
                        }
                    }
                }
            }
        }
        return;
    }

    let downscaling = dst_w < src.width as i32 || dst_h < src.height as i32;
    if downscaling {
        let chosen_mip = if !src_is_full || (dst_w <= proxy.width as i32 && dst_h <= proxy.height as i32)
        {
            mips.levels
                .iter()
                .rev()
                .find(|lvl| lvl.width as i32 >= dst_w && lvl.height as i32 >= dst_h)
        } else {
            None
        };
        let active_src = chosen_mip.unwrap_or(src);
        blit_surface_bilinear(
            dst,
            cw,
            active_src,
            x_lut,
            x0,
            y0,
            x1,
            y1,
            dst_rect,
            dst_w,
            dst_h,
            checkerboard,
            tile,
        );
    } else if !src_is_full {
        // Smooth bilinear upscale while zooming a bounded proxy before full-res loads.
        blit_surface_bilinear(
            dst,
            cw,
            src,
            x_lut,
            x0,
            y0,
            x1,
            y1,
            dst_rect,
            dst_w,
            dst_h,
            checkerboard,
            tile,
        );
    } else {
        // Crisp nearest-neighbor magnification once at full native resolution.
        x_lut.clear();
        x_lut.reserve((x1 - x0) as usize);
        let sw_i = src_w as i64;
        let dw_i = dst_w as i64;
        for px in x0..x1 {
            let dx = (px - dst_rect.left) as i64;
            let sx = ((dx * sw_i) / dw_i).clamp(0, sw_i - 1) as usize;
            x_lut.push((sx, 0, 0));
        }

        let sh_i = src_h as i64;
        let dh_i = dst_h as i64;
        match &src.pixels {
            PixelBuffer::Bgr24(data) => {
                let row_bytes = src_w * 3;
                for py in y0..y1 {
                    let dy = (py - dst_rect.top) as i64;
                    let sy = ((dy * sh_i) / dh_i).clamp(0, sh_i - 1) as usize;
                    let src_row = &data[sy * row_bytes..(sy + 1) * row_bytes];
                    let dst_row = (py as usize) * cw + (x0 as usize);
                    for (i, &(sx, _, _)) in x_lut.iter().enumerate() {
                        dst[dst_row + i] = read_bgr24_px(src_row, sx);
                    }
                }
            }
            PixelBuffer::Bgra32(data) => {
                let row_bytes = src_w * 4;
                for py in y0..y1 {
                    let dy = (py - dst_rect.top) as i64;
                    let sy = ((dy * sh_i) / dh_i).clamp(0, sh_i - 1) as usize;
                    let src_row = &data[sy * row_bytes..(sy + 1) * row_bytes];
                    let dst_row = (py as usize) * cw + (x0 as usize);
                    let rel_y = py - dst_rect.top;
                    for (i, &(sx, _, _)) in x_lut.iter().enumerate() {
                        let px_val = read_bgra32_px(src_row, sx);
                        let a = (px_val >> 24) & 0xFF;
                        if a == 255 {
                            dst[dst_row + i] = px_val;
                        } else {
                            dst[dst_row + i] = composite_or_opaque(
                                (px_val >> 16) & 0xFF,
                                (px_val >> 8) & 0xFF,
                                px_val & 0xFF,
                                a,
                                checkerboard,
                                (x0 + i as i32) - dst_rect.left,
                                rel_y,
                                tile,
                            );
                        }
                    }
                }
            }
        }
    }
}
