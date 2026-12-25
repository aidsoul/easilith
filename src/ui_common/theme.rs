use crate::config::windows_directory;
use crate::icon::{build_dib_icon_payload_for, AppIconKind};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::OnceLock;
use windows::core::{w, GUID, PCSTR, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR,
    DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{CreateFontW, DeleteObject, HFONT};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, LoadImageW, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED,
};

#[inline]
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[inline]
pub const fn color(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(rgb(r, g, b))
}

// Windows 11 Native Dark Mode (Neutral Graphite) + System Blue accent
pub const COL_BG: COLORREF = color(32, 32, 32); // #202020 — standard Win11 dark window/chrome background
pub const COL_CANVAS_BG: COLORREF = color(20, 20, 20); // #141414 — deep neutral dark canvas for Viewer & Editor
pub const COL_CHECKER_A: COLORREF = color(32, 32, 32); // #202020 — neutral transparency checkerboard (dark cell)
pub const COL_CHECKER_B: COLORREF = color(44, 44, 44); // #2C2C2C — neutral transparency checkerboard (light cell)
pub const COL_SIDEBAR_BG: COLORREF = color(27, 27, 27); // #1B1B1B — subtle darker left navigation rail / footer
pub const COL_MENU_BG: COLORREF = color(44, 44, 44); // #2C2C2C — Win11 MenuFlyout surface
pub const COL_CARD: COLORREF = color(43, 43, 43); // #2B2B2B — settings card & element backing surface
pub const COL_CARD_BORDER: COLORREF = color(53, 53, 53); // #353535 — subtle 1px structural hairline
pub const COL_IMAGE_BORDER: COLORREF = color(56, 56, 56); // #383838 — subtle neutral 1px border around image on dark canvas
pub const COL_MENU_BORDER: COLORREF = color(61, 61, 61); // #3D3D3D — popup flyout border
pub const COL_CARD_ROW_HOVER: COLORREF = color(50, 50, 50); // #323232 — subtle row hover inside cards
pub const COL_ROW_HOVER: COLORREF = color(56, 56, 56); // #383838 — menu hover & active fill
pub const COL_DIVIDER: COLORREF = color(54, 54, 54); // #363636 — hairline divider
pub const COL_OVERLAY_LIGHT: COLORREF = color(255, 255, 255); // #FFFFFF — tint for translucent hover/press overlays
pub const COL_HOVER_ALPHA: f32 = 0.085; // soft translucent hover wash alpha
pub const COL_PRESS_ALPHA: f32 = 0.145; // soft translucent press wash alpha
pub const COL_DANGER_TINT: COLORREF = color(220, 72, 72); // #DC4848 — tint for destructive hover/press overlays
pub const COL_DANGER_HOVER_ALPHA: f32 = 0.22; // subtle reddish hover wash for list delete buttons

pub const COL_TEXT_PRIMARY: COLORREF = color(243, 243, 243); // #F3F3F3
pub const COL_TEXT_SECONDARY: COLORREF = color(206, 206, 206); // #CECECE
pub const COL_TEXT_MUTED: COLORREF = color(158, 158, 158); // #9E9E9E
pub const COL_TEXT_DIM: COLORREF = color(120, 120, 120); // #787878

pub const COL_ACCENT: COLORREF = color(76, 194, 255); // #4CC2FF — Win11 dark accent
pub const COL_ACCENT_HOVER: COLORREF = color(99, 204, 255); // #63CCFF
pub const COL_PRIMARY_BG: COLORREF = color(0, 120, 212); // #0078D4 — system blue for primary Save button
pub const COL_PRIMARY_HOVER: COLORREF = color(24, 136, 224); // #1888E0
pub const COL_PRIMARY_PRESS: COLORREF = color(0, 103, 184); // #0067B8

pub const COL_BTN_BG: COLORREF = color(51, 51, 51); // #333333
pub const COL_BTN_HOVER: COLORREF = color(60, 60, 60); // #3C3C3C
pub const COL_BTN_PRESS: COLORREF = color(44, 44, 44); // #2C2C2C
pub const COL_BTN_BORDER: COLORREF = color(66, 66, 66); // #424242
pub const COL_BTN_BORDER_HOVER: COLORREF = color(78, 78, 78); // #4E4E4E

pub const COL_SEGMENT_WELL: COLORREF = color(35, 35, 35); // #232323 — recessed interval track
pub const COL_SEGMENT_ACTIVE: COLORREF = color(56, 56, 56); // #383838 — selected interval fill

pub const COL_CAPTURE_BG: COLORREF = color(36, 50, 64); // #243240 — muted capture state fill
pub const COL_TOGGLE_OFF_BG: COLORREF = color(43, 43, 43); // #2B2B2B
pub const COL_TOGGLE_OFF_BORDER: COLORREF = color(138, 138, 138); // #8A8A8A
pub const COL_TOGGLE_OFF_KNOB: COLORREF = color(207, 207, 207); // #CFCFCF
pub const COL_TOGGLE_ON_KNOB: COLORREF = color(25, 25, 25); // #191919
pub const COL_ERROR_TEXT: COLORREF = color(244, 135, 113); // #F48771
pub const COL_WARNING_TEXT: COLORREF = color(240, 180, 41); // #F0B429 — Win11 dark amber warning
pub const COL_SUCCESS_TEXT: COLORREF = color(108, 203, 95); // #6CCB5F — Win11 dark green status

pub const COL_DANGER_BG: COLORREF = color(164, 38, 44); // #A4262C — destructive action button fill
pub const COL_DANGER_HOVER: COLORREF = color(196, 43, 28); // #C42B1C — destructive button hover
pub const COL_DANGER_PRESS: COLORREF = color(139, 30, 36); // #8B1E24 — destructive button press
pub const COL_BTN_FOCUS_BORDER: COLORREF = color(118, 206, 255); // #76CEFF — keyboard focus ring

fn has_segoe_ui_variable() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        windows_directory()
            .join("Fonts")
            .join("SegUIVar.ttf")
            .is_file()
    })
}

pub fn ui_font_face() -> PCWSTR {
    if has_segoe_ui_variable() {
        w!("Segoe UI Variable Text")
    } else {
        w!("Segoe UI")
    }
}

pub fn ui_display_font_face() -> PCWSTR {
    if has_segoe_ui_variable() {
        w!("Segoe UI Variable Display")
    } else {
        w!("Segoe UI")
    }
}

struct UxThemeProcs {
    allow_dark_for_window: Option<unsafe extern "system" fn(*mut c_void, i32) -> i32>,
}

fn uxtheme_procs() -> &'static UxThemeProcs {
    static UXTHEME: OnceLock<UxThemeProcs> = OnceLock::new();
    UXTHEME.get_or_init(|| unsafe {
        // Keep `uxtheme.dll` resident for the lifetime of this UI process (no `FreeLibrary`),
        // otherwise unloading it before window creation resets `g_preferredAppMode` back to 0.
        let Ok(hmod) = LoadLibraryExW(
            w!("uxtheme.dll"),
            HANDLE::default(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        ) else {
            return UxThemeProcs {
                allow_dark_for_window: None,
            };
        };
        // Ordinal 135: SetPreferredAppMode(ForceDark = 2) on Win10 1903+/Win11
        // (and AllowDarkModeForApp(TRUE) on Win10 1809; 2 is non-zero truthy on both).
        if let Some(proc_135) = GetProcAddress(hmod, PCSTR(135usize as *const u8)) {
            let set_preferred_app_mode: unsafe extern "system" fn(i32) -> i32 =
                std::mem::transmute(proc_135);
            let _ = set_preferred_app_mode(2);
        }
        // Ordinal 104: RefreshImmersiveColorPolicyState()
        if let Some(proc_104) = GetProcAddress(hmod, PCSTR(104usize as *const u8)) {
            let refresh_policy: unsafe extern "system" fn() = std::mem::transmute(proc_104);
            refresh_policy();
        }
        // Ordinal 136: FlushMenuThemes()
        if let Some(proc_136) = GetProcAddress(hmod, PCSTR(136usize as *const u8)) {
            let flush_menu_themes: unsafe extern "system" fn() = std::mem::transmute(proc_136);
            flush_menu_themes();
        }
        // Ordinal 133: AllowDarkModeForWindow(HWND, BOOL)
        let allow_dark_for_window = GetProcAddress(hmod, PCSTR(133usize as *const u8)).map(
            |proc_133| {
                std::mem::transmute::<_, unsafe extern "system" fn(*mut c_void, i32) -> i32>(
                    proc_133,
                )
            },
        );
        UxThemeProcs {
            allow_dark_for_window,
        }
    })
}

/// Enables native Windows 10/11 dark mode for Win32 `TrackPopupMenu` context menus and
/// titlebar system menus (`uxtheme.dll` ordinals 135 `SetPreferredAppMode(ForceDark)` and
/// 136 `FlushMenuThemes`). Must be called early before creating UI windows.
pub fn enable_dark_menus_for_process() {
    let _ = uxtheme_procs();
}

unsafe fn allow_dark_mode_for_window(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    if let Some(allow_fn) = uxtheme_procs().allow_dark_for_window {
        let _ = allow_fn(hwnd.0, 1);
    }
}

pub unsafe fn apply_dark_dwm_frame_colors(
    hwnd: HWND,
    caption_color: COLORREF,
    border_color: COLORREF,
) {
    enable_dark_menus_for_process();
    allow_dark_mode_for_window(hwnd);

    let dark_mode: u32 = 1;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark_mode as *const _ as *const _,
        size_of::<u32>() as u32,
    );

    let corner_pref = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner_pref as *const _ as *const _,
        size_of::<u32>() as u32,
    );

    let caption_col: u32 = caption_color.0;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_CAPTION_COLOR,
        &caption_col as *const _ as *const _,
        size_of::<u32>() as u32,
    );

    let text_col: u32 = COL_TEXT_PRIMARY.0;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_TEXT_COLOR,
        &text_col as *const _ as *const _,
        size_of::<u32>() as u32,
    );

    let border_col: u32 = border_color.0;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_BORDER_COLOR,
        &border_col as *const _ as *const _,
        size_of::<u32>() as u32,
    );
}

unsafe fn create_ui_font_ex(
    dpi: i32,
    pt: i32,
    weight: i32,
    underline: bool,
    face: PCWSTR,
) -> HFONT {
    let height = -((pt * dpi) / 72);
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        if underline { 1 } else { 0 },
        0,
        1, // DEFAULT_CHARSET
        0, // OUT_DEFAULT_PRECIS
        0, // CLIP_DEFAULT_PRECIS
        5, // CLEARTYPE_QUALITY
        0, // DEFAULT_PITCH | FF_DONTCARE
        face,
    )
}

pub unsafe fn create_ui_font(dpi: i32, pt: i32, weight: i32, face: PCWSTR) -> HFONT {
    create_ui_font_ex(dpi, pt, weight, false, face)
}

pub unsafe fn create_ui_font_underlined(dpi: i32, pt: i32, weight: i32, face: PCWSTR) -> HFONT {
    create_ui_font_ex(dpi, pt, weight, true, face)
}

#[inline]
pub fn pt_in_rect(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

#[inline]
pub fn unpack_lparam_coords(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

pub const APP_EXE_NAME: &str = "easilith.exe";
pub const EDITOR_EXE_NAME: &str = "easilith-editor.exe";
pub const VIEWER_EXE_NAME: &str = "easilith-viewer.exe";

/// Resolves a sibling executable (`easilith.exe`, `easilith-editor.exe`, `easilith-viewer.exe`)
/// inside the same directory as the currently running process executable, verifying the target
/// is not a symlink or reparse point. Falls back to `std::env::current_exe()` only when resolving
/// `APP_EXE_NAME` fails to locate the sibling.
pub fn resolve_sibling_exe(file_name: &str) -> std::io::Result<std::path::PathBuf> {
    let cur = std::env::current_exe()?;
    let cur_is_same = cur
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(file_name));
    if cur_is_same {
        crate::config::reject_symlink_path(&cur, "Исполняемый файл является символической ссылкой")?;
        return Ok(cur);
    }
    if let Some(dir) = cur.parent() {
        let candidate = dir.join(file_name);
        if std::fs::symlink_metadata(&candidate).is_ok() {
            crate::config::reject_symlink_path(
                &candidate,
                "Исполняемый файл является символической ссылкой",
            )?;
            return Ok(candidate);
        }
    }
    if file_name.eq_ignore_ascii_case(APP_EXE_NAME) {
        let is_other_sibling = cur
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| {
                n.eq_ignore_ascii_case(EDITOR_EXE_NAME) || n.eq_ignore_ascii_case(VIEWER_EXE_NAME)
            });
        if !is_other_sibling {
            crate::config::reject_symlink_path(
                &cur,
                "Исполняемый файл является символической ссылкой",
            )?;
            return Ok(cur);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("Не найден файл {} рядом с программой", file_name),
    ))
}

pub fn resolve_app_exe() -> std::io::Result<std::path::PathBuf> {
    resolve_sibling_exe(APP_EXE_NAME)
}

pub fn resolve_editor_exe() -> std::io::Result<std::path::PathBuf> {
    resolve_sibling_exe(EDITOR_EXE_NAME)
}

pub fn resolve_viewer_exe() -> std::io::Result<std::path::PathBuf> {
    resolve_sibling_exe(VIEWER_EXE_NAME)
}

/// Maps `kind` to the PE `RT_GROUP_ICON` resource ID embedded in the currently running binary:
/// - `easilith-editor.exe`: ID `1` is `AppIconKind::Editor`
/// - `easilith-viewer.exe`: ID `1` is `AppIconKind::Viewer`
/// - `easilith.exe`: ID `1` = Main, `2` = Editor, `3` = Viewer
pub fn process_icon_resource_id(kind: AppIconKind) -> u16 {
    if let Ok(cur) = std::env::current_exe() {
        if let Some(name) = cur.file_name().and_then(|n| n.to_str()) {
            if name.eq_ignore_ascii_case(EDITOR_EXE_NAME) && kind == AppIconKind::Editor {
                return 1;
            }
            if name.eq_ignore_ascii_case(VIEWER_EXE_NAME) && kind == AppIconKind::Viewer {
                return 1;
            }
        }
    }
    kind.resource_id()
}

/// Loads the shared Win32 `.exe` icon resource for `kind` at `size x size`.
/// Returned handle is shared (`LR_SHARED`) and must NOT be destroyed via `DestroyIcon`.
pub unsafe fn load_shared_module_hicon(
    hinstance: HINSTANCE,
    kind: AppIconKind,
    size: i32,
) -> HICON {
    let res_id = process_icon_resource_id(kind) as usize;
    if let Ok(handle) = LoadImageW(
        hinstance,
        PCWSTR(res_id as *const u16),
        IMAGE_ICON,
        size,
        size,
        LR_SHARED,
    ) {
        if !handle.0.is_null() {
            return HICON(handle.0);
        }
    }
    HICON::default()
}

/// Loads the embedded Win32 `.exe` icon resource for `kind` at `size x size`,
/// falling back to runtime DIB icon creation if the resource is unavailable.
/// Returns `(hicon, is_owned)` where `is_owned == true` must be freed via `DestroyIcon`.
pub unsafe fn load_module_hicon(
    hinstance: HINSTANCE,
    kind: AppIconKind,
    size: i32,
) -> (HICON, bool) {
    let shared = load_shared_module_hicon(hinstance, kind, size);
    if !shared.0.is_null() {
        return (shared, false);
    }

    let payload = build_dib_icon_payload_for(kind, size.clamp(16, 256) as u32);
    match CreateIconFromResourceEx(&payload, true, 0x0003_0000, size, size, LR_DEFAULTCOLOR) {
        Ok(hicon) => (hicon, true),
        Err(_) => (HICON::default(), false),
    }
}

/// Loads the shared Win32 `.exe` primary icon resource (ID = 1) at `size x size`.
/// Returned handle is shared (`LR_SHARED`) and must NOT be destroyed via `DestroyIcon`.
pub unsafe fn load_shared_app_hicon(hinstance: HINSTANCE, size: i32) -> HICON {
    load_shared_module_hicon(hinstance, AppIconKind::Main, size)
}

/// Loads the embedded Win32 `.exe` primary icon resource (ID = 1) at `size x size`,
/// falling back to runtime DIB icon creation if the resource is unavailable.
/// Returns `(hicon, is_owned)` where `is_owned == true` must be freed via `DestroyIcon`.
pub unsafe fn load_app_hicon(hinstance: HINSTANCE, size: i32) -> (HICON, bool) {
    load_module_hicon(hinstance, AppIconKind::Main, size)
}

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn SHGetPropertyStoreForWindow(
        hwnd: *mut c_void,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> i32;
    fn SetCurrentProcessExplicitAppUserModelID(app_id: *const u16) -> i32;
}

const IID_IPROPERTY_STORE: GUID = GUID::from_u128(0x886D_8EEB_8CF2_4446_8D02_CDBA_1DBD_CF99);
const PKEY_APP_USER_MODEL_RELAUNCH_COMMAND: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C_2855_9F79_4B39_A8D0_E1D4_2DE1_D5F3),
    pid: 2,
};
const PKEY_APP_USER_MODEL_RELAUNCH_ICON: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C_2855_9F79_4B39_A8D0_E1D4_2DE1_D5F3),
    pid: 3,
};
const PKEY_APP_USER_MODEL_RELAUNCH_DISPLAY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C_2855_9F79_4B39_A8D0_E1D4_2DE1_D5F3),
    pid: 4,
};
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C_2855_9F79_4B39_A8D0_E1D4_2DE1_D5F3),
    pid: 5,
};
const VT_EMPTY_RAW: u16 = 0;
const VT_LPWSTR_RAW: u16 = 31;

#[allow(dead_code)]
#[repr(C)]
struct RawPropVariant {
    vt: u16,
    w_reserved1: u16,
    w_reserved2: u16,
    w_reserved3: u16,
    pwsz_val: *const u16,
    _pad: usize,
}

#[allow(dead_code)]
#[repr(C)]
struct IUnknownVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[allow(dead_code)]
#[repr(C)]
struct IPropertyStoreVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
    get_at: unsafe extern "system" fn(*mut c_void, u32, *mut PROPERTYKEY) -> i32,
    get_value:
        unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut RawPropVariant) -> i32,
    set_value:
        unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *const RawPropVariant) -> i32,
    commit: unsafe extern "system" fn(*mut c_void) -> i32,
}

struct PropertyStoreGuard(*mut c_void);

impl Drop for PropertyStoreGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Releases the COM `IPropertyStore` interface obtained from `SHGetPropertyStoreForWindow` / `QueryInterface`.
            unsafe {
                let vtbl = &**(self.0 as *const *const IPropertyStoreVtbl);
                let _ = (vtbl.release)(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

#[cfg(windows)]
unsafe fn set_property_store_lpwstr(
    store: *mut c_void,
    key: &PROPERTYKEY,
    value: &str,
) -> bool {
    let wide = to_wide(value);
    let propvar = RawPropVariant {
        vt: VT_LPWSTR_RAW,
        w_reserved1: 0,
        w_reserved2: 0,
        w_reserved3: 0,
        pwsz_val: wide.as_ptr(),
        _pad: 0,
    };
    let vtbl = &**(store as *const *const IPropertyStoreVtbl);
    (vtbl.set_value)(store, key, &propvar) >= 0
}

/// Assigns an explicit process-wide `AppUserModelID` so Windows Shell and Task Manager match
/// the running process with its corresponding Start Menu shortcut and icon resource.
pub fn set_current_process_app_user_model_id(app_id: &str) {
    if app_id.is_empty() {
        return;
    }
    #[cfg(windows)]
    {
        let wide = to_wide(app_id);
        unsafe {
            let _ = SetCurrentProcessExplicitAppUserModelID(wide.as_ptr());
        }
    }
}

/// Assigns a distinct per-window `AppUserModelID` (`PKEY_AppUserModel_ID`) via
/// `SHGetPropertyStoreForWindow` so Windows taskbar separates the window and displays its own icon.
/// Must be called after `CreateWindowExW` and BEFORE the first `ShowWindow`.
pub unsafe fn set_window_app_user_model_id(hwnd: HWND, app_id: &str) {
    if hwnd.0.is_null() || app_id.is_empty() {
        return;
    }
    #[cfg(windows)]
    {
        let mut raw_store: *mut c_void = std::ptr::null_mut();
        let hr = SHGetPropertyStoreForWindow(hwnd.0, &IID_IPROPERTY_STORE, &mut raw_store);
        if hr < 0 || raw_store.is_null() {
            return;
        }
        let store = PropertyStoreGuard(raw_store);
        if set_property_store_lpwstr(store.0, &PKEY_APP_USER_MODEL_ID, app_id) {
            let vtbl = &**(store.0 as *const *const IPropertyStoreVtbl);
            let _ = (vtbl.commit)(store.0);
        }
    }
}

/// Assigns `AppUserModelID` plus taskbar relaunch metadata (`RelaunchCommand`,
/// `RelaunchDisplayNameResource`, `RelaunchIconResource`) on a window's `IPropertyStore`
/// so Windows taskbar grouping and "Pin to taskbar" preserve the dedicated module icon & launch args.
/// Must be called after `CreateWindowExW` and BEFORE the first `ShowWindow`.
pub unsafe fn set_window_app_user_model_relaunch(
    hwnd: HWND,
    app_id: &str,
    relaunch_cmd: &str,
    display_name: &str,
    icon_resource: &str,
) {
    if hwnd.0.is_null() || app_id.is_empty() {
        return;
    }
    #[cfg(windows)]
    {
        let mut raw_store: *mut c_void = std::ptr::null_mut();
        let hr = SHGetPropertyStoreForWindow(hwnd.0, &IID_IPROPERTY_STORE, &mut raw_store);
        if hr < 0 || raw_store.is_null() {
            return;
        }
        let store = PropertyStoreGuard(raw_store);
        let mut any_set = set_property_store_lpwstr(store.0, &PKEY_APP_USER_MODEL_ID, app_id);
        if !relaunch_cmd.is_empty() {
            any_set |=
                set_property_store_lpwstr(store.0, &PKEY_APP_USER_MODEL_RELAUNCH_COMMAND, relaunch_cmd);
        }
        if !display_name.is_empty() {
            any_set |= set_property_store_lpwstr(
                store.0,
                &PKEY_APP_USER_MODEL_RELAUNCH_DISPLAY_NAME,
                display_name,
            );
        }
        if !icon_resource.is_empty() {
            any_set |=
                set_property_store_lpwstr(store.0, &PKEY_APP_USER_MODEL_RELAUNCH_ICON, icon_resource);
        }
        if any_set {
            let vtbl = &**(store.0 as *const *const IPropertyStoreVtbl);
            let _ = (vtbl.commit)(store.0);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (relaunch_cmd, display_name, icon_resource);
    }
}

/// Sets `PKEY_AppUserModel_ID` on a Shell link COM object (`IShellLinkW::as_raw()`) via
/// `IPropertyStore` before `IPersistFile::Save`, ensuring Start Menu / Desktop / pinned
/// taskbar shortcuts match the window's `AppUserModelID` and dedicated icon.
pub unsafe fn set_shell_link_app_user_model_id(raw_link: *mut c_void, app_id: &str) {
    if raw_link.is_null() || app_id.is_empty() {
        return;
    }
    #[cfg(windows)]
    {
        let mut raw_store: *mut c_void = std::ptr::null_mut();
        let unk_vtbl = &**(raw_link as *const *const IUnknownVtbl);
        let hr = (unk_vtbl.query_interface)(raw_link, &IID_IPROPERTY_STORE, &mut raw_store);
        if hr < 0 || raw_store.is_null() {
            return;
        }
        let store = PropertyStoreGuard(raw_store);
        if set_property_store_lpwstr(store.0, &PKEY_APP_USER_MODEL_ID, app_id) {
            let vtbl = &**(store.0 as *const *const IPropertyStoreVtbl);
            let _ = (vtbl.commit)(store.0);
        }
    }
}

/// Clears `PKEY_AppUserModel_*` (`VT_EMPTY`) before window destruction (`WM_DESTROY`),
/// as required by MSDN for `SHGetPropertyStoreForWindow` to release Shell property memory.
pub unsafe fn clear_window_app_user_model_id(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    #[cfg(windows)]
    {
        let mut raw_store: *mut c_void = std::ptr::null_mut();
        let hr = SHGetPropertyStoreForWindow(hwnd.0, &IID_IPROPERTY_STORE, &mut raw_store);
        if hr < 0 || raw_store.is_null() {
            return;
        }
        let store = PropertyStoreGuard(raw_store);
        let propvar = RawPropVariant {
            vt: VT_EMPTY_RAW,
            w_reserved1: 0,
            w_reserved2: 0,
            w_reserved3: 0,
            pwsz_val: std::ptr::null(),
            _pad: 0,
        };
        let vtbl = &**(store.0 as *const *const IPropertyStoreVtbl);
        for key in [
            &PKEY_APP_USER_MODEL_ID,
            &PKEY_APP_USER_MODEL_RELAUNCH_COMMAND,
            &PKEY_APP_USER_MODEL_RELAUNCH_ICON,
            &PKEY_APP_USER_MODEL_RELAUNCH_DISPLAY_NAME,
        ] {
            let _ = (vtbl.set_value)(store.0, key, &propvar);
        }
        let _ = (vtbl.commit)(store.0);
    }
}

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// RAII wrapper around a Win32 GDI `HFONT` handle that releases it deterministically on `Drop`.
pub struct OwnedFont(pub HFONT);

impl Drop for OwnedFont {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: Releases the owned GDI font handle created via `create_ui_font`.
            unsafe {
                let _ = DeleteObject(self.0);
            }
            self.0 = HFONT::default();
        }
    }
}
