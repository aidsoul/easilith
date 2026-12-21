use super::io::sanitize_process_stem;
use crate::config::query_window_exe_name;
use crate::monitors::get_monitor_for_window;
use crate::window_filter::hwnd_matches_class_list;
use std::mem::size_of;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{GetWindowRgnBox, GDI_REGION_TYPE};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetAncestor, GetLayeredWindowAttributes, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, WindowFromPoint, GA_ROOT, GWL_EXSTYLE, GWL_STYLE,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, WS_CAPTION, WS_CHILD, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

const WS_EX_NOREDIRECTIONBITMAP_FLAG: isize = 0x0020_0000;
const GDI_NULLREGION: GDI_REGION_TYPE = GDI_REGION_TYPE(1);

/// Classes excluded from ShareX-style hover auto-detection (desktop backdrop, invisible shell/input
/// sinks, drop-shadow helpers, and all Easilith windows).
/// Note: `#32770` dialogs and uncloaked `Windows.UI.Core.CoreWindow` UWP surfaces remain capturable.
const OVERLAY_SKIP_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "TaskSwitcherWnd",
    "XamlExplorerHostIslandWindow",
    "MultitaskingViewFrame",
    "NotifyIconOverflowWindow",
    "TaskListThumbnailWnd",
    "EdgeUiInputTopWndClass",
    "EdgeUiInputWndClass",
    "ForegroundStaging",
    "ApplicationManager_DesktopShellWindow",
    "ApplicationManager_ImmersiveShellWindow",
    "Shell_InputSwitchTopLevelWindow",
    "Shell_LightDismissOverlay",
    "DummyDWMListenerWindow",
    "Windows.UI.Input.InputSite.WindowClass",
    "SysShadow",
    "MozillaDropShadowWindowClass",
    "CEF-OSC-WIDGET",
    "EasilithDaemonMsgWindow",
    "EasilithFocusProxy",
    "EasilithSettingsWindow",
    "EasilithScreenshotHistoryWindow",
    "EasilithTrayPopupMenu",
    "EasilithAltTabOverlay",
    "EasilithRegionOverlay",
    "EasilithScreenshotPreview",
    "EasilithAnnotationEditor",
    "EasilithPhotoViewer",
    "EasilithModalDialog",
    "EasilithNotificationToast",
    "EasilithSecondaryTaskbarCtrl",
    "EasilithPinnedScreenshot",
    "EasilithCaptureCountdown",
    "EasilithScrollingCaptureHud",
    "EasilithScrollingCaptureFrame",
    "EasilithLauncherOverlay",
];

#[derive(Debug, Clone)]
pub(crate) struct WindowSnap {
    /// Visual bounding box in virtual desktop screen coordinates (clipped to virtual bounds).
    pub(crate) rect: RECT,
    /// Sanitized executable stem (without `.exe`), e.g. `"chrome"`, `"firefox"`, `"unknown"`.
    pub(crate) exe_stem: String,
}

struct EnumCtx {
    own_pid: u32,
    virtual_bounds: RECT,
    out: Vec<WindowSnap>,
}

/// Captures a Z-ordered snapshot (front-to-back) of all visible, uncloaked application windows
/// across the virtual desktop BEFORE the selection overlay window is created.
pub(crate) fn collect_visible_windows(virtual_bounds: RECT) -> Vec<WindowSnap> {
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut ctx = EnumCtx {
        own_pid,
        virtual_bounds,
        out: Vec::with_capacity(48),
    };

    // SAFETY: `EnumWindows` invokes `enum_visible_window_proc` synchronously on this thread
    // with a valid pointer to `ctx`.
    unsafe {
        let _ = EnumWindows(
            Some(enum_visible_window_proc),
            LPARAM((&mut ctx as *mut EnumCtx) as isize),
        );
    }
    ctx.out
}

/// Returns the topmost visible window in Z-order containing virtual screen point `(x, y)`.
pub(crate) fn hit_test_window(windows: &[WindowSnap], screen_x: i32, screen_y: i32) -> Option<&WindowSnap> {
    windows.iter().find(|w| {
        screen_x >= w.rect.left
            && screen_x < w.rect.right
            && screen_y >= w.rect.top
            && screen_y < w.rect.bottom
    })
}

/// Resolves the sanitized process stem (without `.exe`) for `hwnd`, returning `"unknown"` on failure.
/// For UWP hosts (`ApplicationFrameHost`), probes child windows to resolve the real app process name.
pub(crate) fn resolve_process_stem_for_hwnd(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return "unknown".into();
    }
    let stem = match query_window_exe_name(hwnd) {
        Some(exe) => sanitize_process_stem(&exe),
        None => return "unknown".into(),
    };
    if stem.eq_ignore_ascii_case("applicationframehost") {
        if let Some(real_uwp) = resolve_uwp_child_process_stem(hwnd) {
            return real_uwp;
        }
    }
    stem
}

struct UwpChildCtx {
    host_pid: u32,
    found_stem: Option<String>,
}

fn resolve_uwp_child_process_stem(host_hwnd: HWND) -> Option<String> {
    let mut host_pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(host_hwnd, Some(&mut host_pid));
    }
    if host_pid == 0 {
        return None;
    }
    let mut ctx = UwpChildCtx {
        host_pid,
        found_stem: None,
    };
    unsafe {
        let _ = EnumChildWindows(
            host_hwnd,
            Some(enum_uwp_child_proc),
            LPARAM((&mut ctx as *mut UwpChildCtx) as isize),
        );
    }
    ctx.found_stem
}

unsafe extern "system" fn enum_uwp_child_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 == 0 || hwnd.0.is_null() {
        return BOOL(0);
    }
    let ctx = &mut *(lparam.0 as *mut UwpChildCtx);
    let mut child_pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut child_pid));
    if child_pid != 0 && child_pid != ctx.host_pid {
        if let Some(exe) = query_window_exe_name(hwnd) {
            let stem = sanitize_process_stem(&exe);
            if stem != "unknown" && !stem.eq_ignore_ascii_case("applicationframehost") {
                ctx.found_stem = Some(stem);
                return BOOL(0);
            }
        }
    }
    BOOL(1)
}

/// Resolves the sanitized process stem for the window under screen point `(x, y)` (excluding Easilith),
/// falling back to `fallback_fg` and then `"unknown"`.
pub(crate) fn resolve_process_stem_at_point(
    screen_x: i32,
    screen_y: i32,
    fallback_fg: HWND,
) -> String {
    let own_pid = unsafe { GetCurrentProcessId() };
    let candidate = unsafe {
        let raw = WindowFromPoint(POINT {
            x: screen_x,
            y: screen_y,
        });
        if raw.0.is_null() {
            HWND::default()
        } else {
            let root = GetAncestor(raw, GA_ROOT);
            let target = if root.0.is_null() { raw } else { root };
            let mut pid = 0u32;
            GetWindowThreadProcessId(target, Some(&mut pid));
            if pid != 0
                && pid != own_pid
                && !hwnd_matches_class_list(target, OVERLAY_SKIP_CLASSES)
            {
                target
            } else {
                HWND::default()
            }
        }
    };

    if !candidate.0.is_null() {
        let stem = resolve_process_stem_for_hwnd(candidate);
        if stem != "unknown" {
            return stem;
        }
    }

    resolve_non_easilith_fg_stem(fallback_fg)
}

/// Resolves the process stem for `fg_hwnd` only when it belongs to a non-Easilith window.
pub(crate) fn resolve_non_easilith_fg_stem(fg_hwnd: HWND) -> String {
    if fg_hwnd.0.is_null() {
        return "unknown".into();
    }
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut fg_pid = 0u32;
    let is_skipped_class = unsafe {
        GetWindowThreadProcessId(fg_hwnd, Some(&mut fg_pid));
        hwnd_matches_class_list(fg_hwnd, OVERLAY_SKIP_CLASSES)
    };
    if fg_pid != 0 && fg_pid != own_pid && !is_skipped_class {
        resolve_process_stem_for_hwnd(fg_hwnd)
    } else {
        "unknown".into()
    }
}

unsafe extern "system" fn enum_visible_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 == 0 || hwnd.0.is_null() {
        return BOOL(1);
    }
    let ctx = &mut *(lparam.0 as *mut EnumCtx);

    if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }

    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == ctx.own_pid {
        return BOOL(1);
    }

    let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    if (style & (WS_CHILD.0 as isize)) != 0 {
        return BOOL(1);
    }

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    let is_layered = (ex_style & (WS_EX_LAYERED.0 as isize)) != 0;
    let is_transparent = (ex_style & (WS_EX_TRANSPARENT.0 as isize)) != 0;
    let is_tool = (ex_style & (WS_EX_TOOLWINDOW.0 as isize)) != 0;
    let is_noactivate = (ex_style & (WS_EX_NOACTIVATE.0 as isize)) != 0;
    let is_noredir = (ex_style & WS_EX_NOREDIRECTIONBITMAP_FLAG) != 0;

    // Skip click-through layered overlays (e.g. FPS HUDs / transparent overlays).
    if is_transparent && is_layered {
        return BOOL(1);
    }

    // Skip completely invisible layered windows (bAlpha == 0), which otherwise cover the whole
    // screen in Z-order and block hover detection of real windows underneath (e.g. NVIDIA/Discord/Steam).
    if is_layered {
        let mut alpha: u8 = 255;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        if GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok()
            && (flags.0 & LWA_ALPHA.0) != 0
            && alpha == 0
        {
            return BOOL(1);
        }
    }

    if hwnd_matches_class_list(hwnd, OVERLAY_SKIP_CLASSES) {
        return BOOL(1);
    }

    // Skip phantom untitled system/helper surfaces without a window frame (e.g. invisible Chromium
    // helper hosts or Windows 11 XAML/DirectComposition background input sinks).
    let has_caption = (style & (WS_CAPTION.0 as isize)) != 0;
    let has_title = GetWindowTextLengthW(hwnd) > 0;
    if !has_caption && !has_title && ((is_tool && is_noactivate) || is_noredir) {
        return BOOL(1);
    }

    // Skip windows explicitly clipped to an empty region (NULLREGION).
    let mut rgn_rect = RECT::default();
    if GetWindowRgnBox(hwnd, &mut rgn_rect) == GDI_NULLREGION {
        return BOOL(1);
    }

    // Skip cloaked UWP / virtual desktop / hidden system windows.
    let mut cloaked: u32 = 0;
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        (&mut cloaked as *mut u32).cast(),
        size_of::<u32>() as u32,
    )
    .is_ok()
        && cloaked != 0
    {
        return BOOL(1);
    }

    // Query real visual frame bounds via DWM (excludes invisible Win10/11 resize shadow borders),
    // falling back to GetWindowRect.
    let mut rect = RECT::default();
    let got_dwm = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        (&mut rect as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    )
    .is_ok()
        && rect.right > rect.left
        && rect.bottom > rect.top;
    if !got_dwm && GetWindowRect(hwnd, &mut rect).is_err() {
        return BOOL(1);
    }

    // Clip maximized windows to their own monitor so invisible frame overhangs don't spill across monitors.
    if IsZoomed(hwnd).as_bool() {
        if let Some(mon) = get_monitor_for_window(hwnd) {
            rect = intersect_rect(rect, mon.rc_monitor);
        }
    }

    let clipped = intersect_rect(rect, ctx.virtual_bounds);
    let w = clipped.right - clipped.left;
    let h = clipped.bottom - clipped.top;
    if w < 24 || h < 24 {
        return BOOL(1);
    }

    // Skip tiny floating tool badges/remnants while keeping compact utility palettes capturable.
    if is_tool && (w < 36 || h < 24) {
        return BOOL(1);
    }

    let exe_stem = resolve_process_stem_for_hwnd(hwnd);
    ctx.out.push(WindowSnap {
        rect: clipped,
        exe_stem,
    });

    BOOL(1)
}

#[inline]
fn intersect_rect(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}
