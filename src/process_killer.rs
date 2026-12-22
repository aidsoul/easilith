use crate::config::{utf16_eq_ascii, AppConfig};
use crate::diag_log;
use crate::ipc;
use crate::monitors::{get_monitor_at_cursor, get_monitor_for_window, get_primary_monitor};
use crate::ui_common::toast::{
    notify_background_toast, toast_error, toast_info, toast_warning,
};
use crate::ui_common::{
    color, create_ui_font, draw_text_line, ui_font_face, Canvas, OwnedFont, COL_CARD,
    COL_CARD_BORDER, COL_ERROR_TEXT, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_WARNING_TEXT,
};
use std::ffi::{c_void, OsStr};
use std::mem::size_of;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use windows::core::{s, w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC,
    DeleteObject, EndPaint, FillRect, GetWindowRgnBox, InvalidateRect, SelectObject, SetBkMode,
    SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, GDI_REGION_TYPE, HBRUSH, PAINTSTRUCT, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumChildWindows,
    EnumWindows, FindWindowW, GetAncestor, GetClassNameW, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetLayeredWindowAttributes, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowThreadProcessId,
    IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible, IsZoomed, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetCursor, SetForegroundWindow, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, GA_ROOT,
    GWLP_USERDATA, GWL_EXSTYLE, GWL_STYLE, HCURSOR, HWND_TOPMOST, IDC_CROSS,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, MSG, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, WM_CANCELMODE, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT,
    WM_RBUTTONDOWN, WM_SETCURSOR, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const WS_EX_NOREDIRECTIONBITMAP_FLAG: isize = 0x0020_0000;
const GDI_NULLREGION: GDI_REGION_TYPE = GDI_REGION_TYPE(1);

pub const PICKER_CLASS: PCWSTR = w!("EasilithProcessKillerPicker");
const PICKER_BORDER_CLASS: PCWSTR = w!("EasilithProcessKillerBorder");
const PICKER_HUD_CLASS: PCWSTR = w!("EasilithProcessKillerHud");

const HUD_LOGICAL_W: i32 = 332;
const HUD_LOGICAL_H: i32 = 54;
const BORDER_THICKNESS_DP: i32 = 3;

const COL_KILL_FRAME: COLORREF = color(224, 82, 82);
const COL_PROTECTED_FRAME: COLORREF = color(232, 168, 56);

static PICKER_CLASSES_REGISTERED: AtomicBool = AtomicBool::new(false);

/// Critical Windows shell, session, and self executable names that are NEVER terminated
/// (checked strictly before any `OpenProcess(PROCESS_TERMINATE)` call).
const BUILT_IN_PROTECTED_EXES: &[&str] = &[
    "easilith.exe",
    "explorer.exe",
    "dwm.exe",
    "csrss.exe",
    "winlogon.exe",
    "wininit.exe",
    "lsass.exe",
    "lsaiso.exe",
    "smss.exe",
    "services.exe",
    "svchost.exe",
    "taskmgr.exe",
    "sihost.exe",
    "fontdrvhost.exe",
    "audiodg.exe",
    "searchhost.exe",
    "startmenuexperiencehost.exe",
    "shellexperiencehost.exe",
    "textinputhost.exe",
    "ctfmon.exe",
    "conhost.exe",
    "runtimebroker.exe",
    "applicationframehost.exe",
    "lockapp.exe",
    "logonui.exe",
    "system",
    "registry",
    "memory compression",
];

pub(crate) fn current_exe_filename() -> Option<&'static str> {
    static CURRENT_EXE: OnceLock<Option<String>> = OnceLock::new();
    CURRENT_EXE
        .get_or_init(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .filter(|s| !s.is_empty())
        })
        .as_deref()
}

/// Returns `true` if `exe_name` belongs to the built-in critical Windows/Easilith stop-list.
#[inline]
pub fn is_builtin_protected_exe(exe_name: &str) -> bool {
    let trimmed = exe_name.trim();
    if trimmed.is_empty() {
        return true;
    }
    if let Some(self_exe) = current_exe_filename() {
        if trimmed.eq_ignore_ascii_case(self_exe) {
            return true;
        }
    }
    BUILT_IN_PROTECTED_EXES
        .iter()
        .any(|&p| trimmed.eq_ignore_ascii_case(p))
}

#[inline]
pub fn is_user_protected_exe(exe_name: &str, cfg: &AppConfig) -> bool {
    let trimmed = exe_name.trim();
    if trimmed.is_empty() {
        return false;
    }
    cfg.process_killer_protected_exes
        .iter()
        .any(|p| p.eq_ignore_ascii_case(trimmed))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetProcess {
    pub hwnd: HWND,
    pub pid: u32,
    pub exe_name: String,
    pub rect: RECT,
    pub is_hung: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillOutcome {
    Terminated {
        exe_name: String,
        pid: u32,
        was_hung: bool,
    },
    ProtectedSystem(String),
    ProtectedUser(String),
    AccessDenied(String),
    AlreadyExited(String),
    Failed(String, u32),
}

/// Dynamically resolves `user32!HungWindowFromGhostWindow` (present since Vista, not exported
/// by standard static `user32.lib`) so hung DWM Ghost windows map back to their real app HWND.
fn hung_window_from_ghost_window(ghost: HWND) -> Option<HWND> {
    type HungFromGhostFn = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
    static PROC: OnceLock<Option<HungFromGhostFn>> = OnceLock::new();
    let func = (*PROC.get_or_init(|| unsafe {
        let hmod = GetModuleHandleW(w!("user32.dll")).ok()?;
        let proc = GetProcAddress(hmod, s!("HungWindowFromGhostWindow"))?;
        Some(std::mem::transmute::<_, HungFromGhostFn>(proc))
    }))?;
    let raw = unsafe { func(ghost.0) };
    if raw.is_null() {
        None
    } else {
        Some(HWND(raw))
    }
}

unsafe fn query_window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = GetClassNameW(hwnd, &mut buf) as usize;
    if len == 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len.min(buf.len())])
}

const NON_TARGET_WINDOW_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "TaskListThumbnailWnd",
    "TaskSwitcherWnd",
    "XamlExplorerHostIslandWindow",
    "MultitaskingViewFrame",
    "NotifyIconOverflowWindow",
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
];

fn is_non_target_window_class(class_name: &str) -> bool {
    NON_TARGET_WINDOW_CLASSES
        .iter()
        .any(|&c| class_name.eq_ignore_ascii_case(c))
}

#[inline]
fn is_non_target_window_class_utf16(class_utf16: &[u16]) -> bool {
    NON_TARGET_WINDOW_CLASSES
        .iter()
        .any(|&c| utf16_eq_ascii(class_utf16, c))
}

/// Queries executable file name using least-privilege `PROCESS_QUERY_LIMITED_INFORMATION`.
fn query_pid_exe_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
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
        let exe = String::from_utf16_lossy(name_wide);
        if exe.is_empty() {
            None
        } else {
            Some(exe)
        }
    }
}

struct UwpChildTargetCtx {
    host_pid: u32,
    found: Option<(u32, String)>,
}

unsafe extern "system" fn enum_uwp_child_target_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 == 0 || hwnd.0.is_null() {
        return BOOL(0);
    }
    let ctx = &mut *(lparam.0 as *mut UwpChildTargetCtx);
    let mut child_pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut child_pid));
    if child_pid != 0 && child_pid != ctx.host_pid {
        if let Some(exe) = query_pid_exe_name(child_pid) {
            if !exe.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
                ctx.found = Some((child_pid, exe));
                return BOOL(0);
            }
        }
    }
    BOOL(1)
}

fn resolve_uwp_child_pid(host_hwnd: HWND, host_pid: u32) -> Option<(u32, String)> {
    let mut ctx = UwpChildTargetCtx {
        host_pid,
        found: None,
    };
    unsafe {
        let _ = EnumChildWindows(
            host_hwnd,
            Some(enum_uwp_child_target_proc),
            LPARAM((&mut ctx as *mut UwpChildTargetCtx) as isize),
        );
    }
    ctx.found
}

#[inline]
fn intersect_rect(a: RECT, b: RECT) -> RECT {
    let left = a.left.max(b.left);
    let top = a.top.max(b.top);
    let right = a.right.min(b.right);
    let bottom = a.bottom.min(b.bottom);
    if right <= left || bottom <= top {
        RECT::default()
    } else {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }
}

unsafe fn query_visual_window_rect(hwnd: HWND) -> RECT {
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
    if !got_dwm {
        let _ = GetWindowRect(hwnd, &mut rect);
    }
    if IsZoomed(hwnd).as_bool() {
        if let Some(mon) = get_monitor_for_window(hwnd) {
            rect = intersect_rect(rect, mon.rc_monitor);
        }
    }
    rect
}

/// Resolves any window handle (including DWM Ghost windows for hung apps and UWP
/// `ApplicationFrameHost.exe` wrappers) into the actual target `TargetProcess`.
pub fn resolve_target_process(hwnd: HWND) -> Option<TargetProcess> {
    if hwnd.0.is_null() {
        return None;
    }
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return None;
        }
        let root = {
            let r = GetAncestor(hwnd, GA_ROOT);
            if r.0.is_null() {
                hwnd
            } else {
                r
            }
        };
        let class_name = query_window_class_name(root);
        if is_non_target_window_class(&class_name) {
            return None;
        }

        let visual_rect = query_visual_window_rect(root);
        let mut is_hung = false;
        let mut resolved_hwnd = root;

        // When an application stops pumping messages, DWM replaces its top-level window with a
        // `"Ghost"` placeholder owned by `dwm.exe`. Unwrap it to target the real frozen process.
        if class_name.eq_ignore_ascii_case("Ghost") {
            is_hung = true;
            if let Some(real_hung) = hung_window_from_ghost_window(root) {
                if IsWindow(real_hung).as_bool() {
                    resolved_hwnd = real_hung;
                }
            }
        }

        let mut pid = 0u32;
        GetWindowThreadProcessId(resolved_hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }

        let mut exe_name = query_pid_exe_name(pid).unwrap_or_else(|| format!("PID {}", pid));

        // UWP windows are hosted inside `ApplicationFrameHost.exe`; unwrap to the child app PID.
        if exe_name.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
            if let Some((child_pid, child_exe)) = resolve_uwp_child_pid(resolved_hwnd, pid) {
                pid = child_pid;
                exe_name = child_exe;
            }
        }

        if !is_hung {
            is_hung = IsHungAppWindow(resolved_hwnd).as_bool();
        }

        Some(TargetProcess {
            hwnd: resolved_hwnd,
            pid,
            exe_name,
            rect: visual_rect,
            is_hung,
        })
    }
}

/// Terminates `target` using strictly minimal `PROCESS_TERMINATE` rights after verifying the
/// built-in critical stop-list and user-configured protected executables.
pub fn terminate_target(target: &TargetProcess, cfg: &AppConfig) -> KillOutcome {
    let self_pid = unsafe { GetCurrentProcessId() };
    if target.pid == 0 || target.pid == self_pid || is_builtin_protected_exe(&target.exe_name) {
        let outcome = KillOutcome::ProtectedSystem(target.exe_name.clone());
        notify_kill_outcome(&outcome, cfg);
        return outcome;
    }

    if is_user_protected_exe(&target.exe_name, cfg) {
        let outcome = KillOutcome::ProtectedUser(target.exe_name.clone());
        notify_kill_outcome(&outcome, cfg);
        return outcome;
    }

    let outcome = unsafe {
        match OpenProcess(PROCESS_TERMINATE, false, target.pid) {
            Ok(hproc) => {
                let res = TerminateProcess(hproc, 1);
                let _ = CloseHandle(hproc);
                match res {
                    Ok(()) => {
                        diag_log::log_info(
                            "process_killer",
                            format!(
                                "Terminated {} (PID {}, hung={})",
                                target.exe_name, target.pid, target.is_hung
                            ),
                        );
                        KillOutcome::Terminated {
                            exe_name: target.exe_name.clone(),
                            pid: target.pid,
                            was_hung: target.is_hung,
                        }
                    }
                    Err(err) => {
                        let code = extract_win32_error(err.code().0 as u32);
                        diag_log::log_warn(
                            "process_killer",
                            format!(
                                "TerminateProcess failed for {} (PID {}): code {}",
                                target.exe_name, target.pid, code
                            ),
                        );
                        if code == 5 {
                            KillOutcome::AccessDenied(target.exe_name.clone())
                        } else {
                            KillOutcome::Failed(target.exe_name.clone(), code)
                        }
                    }
                }
            }
            Err(err) => {
                let code = extract_win32_error(err.code().0 as u32);
                diag_log::log_warn(
                    "process_killer",
                    format!(
                        "OpenProcess(PROCESS_TERMINATE) denied/failed for {} (PID {}): code {}",
                        target.exe_name, target.pid, code
                    ),
                );
                match code {
                    5 => KillOutcome::AccessDenied(target.exe_name.clone()),
                    87 => KillOutcome::AlreadyExited(target.exe_name.clone()),
                    _ => KillOutcome::Failed(target.exe_name.clone(), code),
                }
            }
        }
    };

    notify_kill_outcome(&outcome, cfg);
    outcome
}

#[inline]
fn extract_win32_error(hresult_bits: u32) -> u32 {
    if (hresult_bits >> 16) == 0x8007 {
        hresult_bits & 0xFFFF
    } else {
        hresult_bits
    }
}

fn notify_kill_outcome(outcome: &KillOutcome, cfg: &AppConfig) {
    if !cfg.process_killer_show_toast {
        return;
    }
    match outcome {
        KillOutcome::Terminated {
            exe_name,
            pid,
            was_hung,
        } => {
            let msg = if *was_hung {
                format!("{} (PID {}) — зависший процесс закрыт", exe_name, pid)
            } else {
                format!("{} (PID {}) принудительно закрыт", exe_name, pid)
            };
            notify_background_toast(
                &toast_info("Процесс завершён", msg).with_duration_ms(2800),
            );
        }
        KillOutcome::ProtectedSystem(exe) => {
            notify_background_toast(
                &toast_warning(
                    "Системный процесс защищён",
                    format!("{} нельзя завершить этим модулем.", exe),
                )
                .with_duration_ms(3200),
            );
        }
        KillOutcome::ProtectedUser(exe) => {
            notify_background_toast(
                &toast_warning(
                    "Процесс в списке защиты",
                    format!("{} защищён в настройках модуля.", exe),
                )
                .with_duration_ms(3200),
            );
        }
        KillOutcome::AccessDenied(exe) => {
            notify_background_toast(
                &toast_error(
                    "Нет прав доступа",
                    format!(
                        "Не удалось завершить {} (процесс с правами администратора или защищён античитом).",
                        exe
                    ),
                )
                .with_duration_ms(4200),
            );
        }
        KillOutcome::AlreadyExited(exe) => {
            notify_background_toast(
                &toast_info("Процесс уже закрыт", format!("{} больше не запущен.", exe))
                    .with_duration_ms(2400),
            );
        }
        KillOutcome::Failed(exe, code) => {
            notify_background_toast(
                &toast_error(
                    "Ошибка завершения",
                    format!("Не удалось завершить {} (код {}).", exe, code),
                )
                .with_duration_ms(3800),
            );
        }
    }
}

/// Immediately terminates the process owning the current foreground window.
pub fn kill_foreground_process(cfg: &AppConfig) {
    if !cfg.enable_process_killer_module {
        return;
    }
    let fg = unsafe { GetForegroundWindow() };
    let Some(target) = resolve_target_process(fg) else {
        if cfg.process_killer_show_toast {
            notify_background_toast(
                &toast_warning("Нет активного окна", "Не выбрано приложение для завершения.")
                    .with_duration_ms(2400),
            );
        }
        return;
    };
    let _ = terminate_target(&target, cfg);
    ipc::trim_process_working_set();
}

/// Returns `true` if the ephemeral `--kill-pick` crosshair picker window is currently open.
pub fn is_picker_open() -> bool {
    unsafe {
        !FindWindowW(PICKER_CLASS, None)
            .unwrap_or_default()
            .0
            .is_null()
    }
}

/// Posts a non-blocking `WM_CLOSE` to an active `--kill-pick` window if open.
pub fn close_picker_windows_async() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(PICKER_CLASS, None) {
            if !hwnd.0.is_null() {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Launches the ephemeral click-to-kill crosshair overlay in a dedicated child process (`--kill-pick`).
pub fn spawn_click_picker(cfg: &AppConfig) {
    if !cfg.enable_process_killer_module {
        return;
    }
    unsafe {
        if let Ok(existing) = FindWindowW(PICKER_CLASS, None) {
            if !existing.0.is_null() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(existing, Some(&mut pid));
                if pid != 0 {
                    ipc::allow_foreground_for_pid(pid);
                }
                let _ = ShowWindow(existing, SW_SHOW);
                let _ = SetForegroundWindow(existing);
                return;
            }
        }
    }

    let Ok(exe_path) = std::env::current_exe() else {
        return;
    };
    let mut cmd = Command::new(exe_path);
    cmd.arg(OsStr::new("--kill-pick"));
    if diag_log::is_file_logging_enabled() {
        cmd.arg("--log");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(child) = cmd.spawn() {
        ipc::allow_foreground_for_pid(child.id());
    }
}

// ============================================================================
// Ephemeral Click-Picker Overlay (`--kill-pick`)
// ============================================================================

struct PickerFindCtx {
    pt: POINT,
    ignore_pid: u32,
    found: Option<HWND>,
}

unsafe extern "system" fn enum_window_under_point_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 == 0 {
        return BOOL(0);
    }
    if hwnd.0.is_null() {
        return BOOL(1);
    }
    let ctx = &mut *(lparam.0 as *mut PickerFindCtx);

    if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }

    // Cheap outer-rect pre-filter (with 16 px margin for DWM frame differences) so windows
    // far from the cursor skip GetWindowThreadProcessId, GetClassNameW, GetWindowRgnBox, and DWM.
    let mut raw_rect = RECT::default();
    if GetWindowRect(hwnd, &mut raw_rect).is_ok()
        && (raw_rect.right <= raw_rect.left
            || raw_rect.bottom <= raw_rect.top
            || ctx.pt.x < raw_rect.left.saturating_sub(16)
            || ctx.pt.x >= raw_rect.right.saturating_add(16)
            || ctx.pt.y < raw_rect.top.saturating_sub(16)
            || ctx.pt.y >= raw_rect.bottom.saturating_add(16))
    {
        return BOOL(1);
    }

    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == ctx.ignore_pid {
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

    // Skip completely invisible layered windows (bAlpha == 0) such as Discord/Steam/NVIDIA overlays.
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

    let mut class_buf = [0u16; 128];
    let class_len = (GetClassNameW(hwnd, &mut class_buf) as usize).min(class_buf.len());
    if is_non_target_window_class_utf16(&class_buf[..class_len]) {
        return BOOL(1);
    }

    // Skip phantom untitled system/helper surfaces without a frame (Win11 XAML/DirectComposition sinks).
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

    let rect = query_visual_window_rect(hwnd);
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return BOOL(1);
    }
    if ctx.pt.x < rect.left
        || ctx.pt.x >= rect.right
        || ctx.pt.y < rect.top
        || ctx.pt.y >= rect.bottom
    {
        return BOOL(1);
    }

    ctx.found = Some(hwnd);
    BOOL(0)
}

fn find_hwnd_under_point(pt: POINT, self_pid: u32) -> Option<HWND> {
    let mut ctx = PickerFindCtx {
        pt,
        ignore_pid: self_pid,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_window_under_point_proc),
            LPARAM((&mut ctx as *mut PickerFindCtx) as isize),
        );
    }
    ctx.found
}

struct PickerState {
    cfg: AppConfig,
    self_pid: u32,
    cross_cursor: HCURSOR,
    catcher_hwnd: HWND,
    border_hwnds: [HWND; 4],
    hud_hwnd: HWND,
    brush_catcher: HBRUSH,
    brush_kill: HBRUSH,
    brush_protected: HBRUSH,
    active_border_protected: bool,
    hovered_raw_hwnd: isize,
    hovered_target: Option<TargetProcess>,
    hovered_protected_reason: Option<&'static str>,
    selected_target: Option<TargetProcess>,
    hud_canvas: Canvas,
    hud_dpi: i32,
    font_title: OwnedFont,
    font_sub: OwnedFont,
    last_cursor: POINT,
}

impl PickerState {
    fn new(cfg: AppConfig, init_dpi: i32, cross_cursor: HCURSOR) -> Self {
        let self_pid = unsafe { GetCurrentProcessId() };
        let dpi = init_dpi.max(96);
        let face = ui_font_face();
        let font_title = OwnedFont(unsafe { create_ui_font(dpi, 10, 600, face) });
        let font_sub = OwnedFont(unsafe { create_ui_font(dpi, 9, 400, face) });
        let brush_catcher = unsafe { CreateSolidBrush(COLORREF(0)) };
        let brush_kill = unsafe { CreateSolidBrush(COL_KILL_FRAME) };
        let brush_protected = unsafe { CreateSolidBrush(COL_PROTECTED_FRAME) };
        Self {
            cfg,
            self_pid,
            cross_cursor,
            catcher_hwnd: HWND::default(),
            border_hwnds: [HWND::default(); 4],
            hud_hwnd: HWND::default(),
            brush_catcher,
            brush_kill,
            brush_protected,
            active_border_protected: false,
            hovered_raw_hwnd: 0,
            hovered_target: None,
            hovered_protected_reason: None,
            selected_target: None,
            hud_canvas: Canvas::empty(),
            hud_dpi: dpi,
            font_title,
            font_sub,
            last_cursor: POINT::default(),
        }
    }

    fn ensure_hud_dpi(&mut self, dpi: i32) -> bool {
        let dpi = dpi.max(96);
        if self.hud_dpi != dpi {
            self.hud_dpi = dpi;
            let face = ui_font_face();
            self.font_title = OwnedFont(unsafe { create_ui_font(dpi, 10, 600, face) });
            self.font_sub = OwnedFont(unsafe { create_ui_font(dpi, 9, 400, face) });
            true
        } else {
            false
        }
    }

    #[inline]
    fn scale(&self, px: i32) -> i32 {
        (px * self.hud_dpi) / 96
    }

    #[inline]
    fn scale_f32(&self, px: f32) -> f32 {
        (px * self.hud_dpi as f32) / 96.0
    }

    unsafe fn hide_borders_ptr(state_ptr: *mut PickerState) {
        let border_hwnds = (*state_ptr).border_hwnds;
        for bh in border_hwnds {
            if !bh.0.is_null() {
                let _ = ShowWindow(bh, SW_HIDE);
            }
        }
    }

    unsafe fn update_borders_ptr(
        state_ptr: *mut PickerState,
        target_rect: Option<RECT>,
        is_protected: bool,
    ) {
        let Some(r) = target_rect else {
            Self::hide_borders_ptr(state_ptr);
            return;
        };
        if r.right <= r.left || r.bottom <= r.top {
            Self::hide_borders_ptr(state_ptr);
            return;
        }
        let (t, border_hwnds, color_changed) = {
            let st = &mut *state_ptr;
            let t = st.scale(BORDER_THICKNESS_DP).max(2);
            let changed = st.active_border_protected != is_protected;
            st.active_border_protected = is_protected;
            (t, st.border_hwnds, changed)
        };
        let w = (r.right - r.left).max(t * 2);
        let h = (r.bottom - r.top).max(t * 2);
        let strips = [
            (r.left, r.top, w, t),                           // top
            (r.left, r.bottom - t, w, t),                    // bottom
            (r.left, r.top + t, t, (h - t * 2).max(1)),      // left
            (r.right - t, r.top + t, t, (h - t * 2).max(1)), // right
        ];

        for (idx, &(x, y, sw, sh)) in strips.iter().enumerate() {
            let bh = border_hwnds[idx];
            if bh.0.is_null() {
                continue;
            }
            let _ = SetWindowPos(
                bh,
                HWND_TOPMOST,
                x,
                y,
                sw,
                sh,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            if color_changed {
                let _ = InvalidateRect(bh, None, true);
            }
        }
    }

    unsafe fn update_hud_position_ptr(
        state_ptr: *mut PickerState,
        cursor: POINT,
        mon_rc: RECT,
        force_repaint: bool,
    ) {
        let (hud_hwnd, hud_w, hud_h, off, margin) = {
            let st = &*state_ptr;
            if st.hud_hwnd.0.is_null() {
                return;
            }
            (
                st.hud_hwnd,
                st.scale(HUD_LOGICAL_W),
                st.scale(HUD_LOGICAL_H),
                st.scale(18),
                st.scale(10),
            )
        };

        let mut x = cursor.x + off;
        let mut y = cursor.y + off;
        if x + hud_w > mon_rc.right - margin {
            x = cursor.x - hud_w - off;
        }
        if y + hud_h > mon_rc.bottom - margin {
            y = cursor.y - hud_h - off;
        }
        x = x.clamp(mon_rc.left + margin, (mon_rc.right - hud_w - margin).max(mon_rc.left));
        y = y.clamp(mon_rc.top + margin, (mon_rc.bottom - hud_h - margin).max(mon_rc.top));

        let _ = SetWindowPos(
            hud_hwnd,
            HWND_TOPMOST,
            x,
            y,
            hud_w,
            hud_h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        if force_repaint {
            let _ = InvalidateRect(hud_hwnd, None, false);
        }
    }

    unsafe fn refresh_at_cursor_ptr(state_ptr: *mut PickerState, pt: POINT, force: bool) {
        let (self_pid, prev_raw_hwnd, cur_hud_dpi) = {
            let st = &mut *state_ptr;
            if !force && pt.x == st.last_cursor.x && pt.y == st.last_cursor.y {
                return;
            }
            st.last_cursor = pt;
            (st.self_pid, st.hovered_raw_hwnd, st.hud_dpi)
        };

        let mon = get_monitor_at_cursor().or_else(get_primary_monitor);
        let mon_dpi = mon.as_ref().map(|m| m.dpi as i32).unwrap_or(cur_hud_dpi);
        let mon_rc = mon.map(|m| m.rc_work).unwrap_or(RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        });
        let dpi_changed = (*state_ptr).ensure_hud_dpi(mon_dpi);

        // Identify the hovered top-level HWND first; skip expensive OpenProcess/DWM resolution
        // while the cursor remains over the same window.
        let found_hwnd = find_hwnd_under_point(pt, self_pid);
        let raw_hwnd = found_hwnd.map(|h| h.0 as isize).unwrap_or(0);
        let target_changed = force || raw_hwnd != prev_raw_hwnd;

        let border_update = if target_changed {
            let target = found_hwnd.and_then(resolve_target_process);
            let st = &mut *state_ptr;
            st.hovered_raw_hwnd = raw_hwnd;
            st.hovered_protected_reason = target.as_ref().and_then(|t| {
                if is_builtin_protected_exe(&t.exe_name) {
                    Some("Системный процесс (защищён)")
                } else if is_user_protected_exe(&t.exe_name, &st.cfg) {
                    Some("В списке защиты")
                } else {
                    None
                }
            });
            st.hovered_target = target;
            Some((
                st.hovered_target.as_ref().map(|t| t.rect),
                st.hovered_protected_reason.is_some(),
            ))
        } else if dpi_changed {
            let st = &*state_ptr;
            Some((
                st.hovered_target.as_ref().map(|t| t.rect),
                st.hovered_protected_reason.is_some(),
            ))
        } else {
            None
        };

        if let Some((hovered_rect, is_protected)) = border_update {
            Self::update_borders_ptr(state_ptr, hovered_rect, is_protected);
        }

        Self::update_hud_position_ptr(state_ptr, pt, mon_rc, target_changed || dpi_changed);
    }

    unsafe fn paint_hud(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_err() {
            let _ = EndPaint(hwnd, &ps);
            return;
        }
        let w = (client.right - client.left).max(1);
        let h = (client.bottom - client.top).max(1);
        let border_w = self.scale_f32(1.0).round().max(1.0);
        let is_protected = self.hovered_protected_reason.is_some();
        let accent = if self.hovered_target.is_none() {
            COL_CARD_BORDER
        } else if is_protected {
            COL_PROTECTED_FRAME
        } else {
            COL_KILL_FRAME
        };

        self.hud_canvas.reset(w, h, COL_CARD);
        self.hud_canvas.draw_rounded_box(
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            self.scale_f32(8.0),
            COL_CARD,
            Some((accent, border_w)),
        );
        // Left accent status dot
        self.hud_canvas.draw_circle(
            self.scale(16) as f32,
            self.scale(18) as f32,
            self.scale_f32(4.0).max(3.0),
            if self.hovered_target.is_none() {
                COL_TEXT_MUTED
            } else {
                accent
            },
        );

        let mem_dc = CreateCompatibleDC(hdc);
        if mem_dc.0.is_null() {
            let _ = EndPaint(hwnd, &ps);
            return;
        }
        let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
        if mem_bmp.0.is_null() {
            let _ = DeleteDC(mem_dc);
            let _ = EndPaint(hwnd, &ps);
            return;
        }
        let old_bmp = SelectObject(mem_dc, mem_bmp);
        SetBkMode(mem_dc, TRANSPARENT);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                ..Default::default()
            },
            ..Default::default()
        };
        let _ = SetDIBitsToDevice(
            mem_dc,
            0,
            0,
            w as u32,
            h as u32,
            0,
            0,
            0,
            h as u32,
            self.hud_canvas.pixels.as_ptr().cast(),
            &bmi,
            DIB_RGB_COLORS,
        );

        let (line1, line1_col, line2) = match &self.hovered_target {
            Some(t) => {
                if let Some(reason) = self.hovered_protected_reason {
                    (
                        format!("{} (PID {})", t.exe_name, t.pid),
                        COL_WARNING_TEXT,
                        format!("{} · ПКМ / Esc — отмена", reason),
                    )
                } else if t.is_hung {
                    (
                        format!("{} (PID {}) · Не отвечает", t.exe_name, t.pid),
                        COL_ERROR_TEXT,
                        "ЛКМ — принудительно завершить · ПКМ / Esc — отмена".into(),
                    )
                } else {
                    (
                        format!("{} (PID {})", t.exe_name, t.pid),
                        COL_TEXT_PRIMARY,
                        "ЛКМ — завершить процесс · ПКМ / Esc — отмена".into(),
                    )
                }
            }
            None => (
                "Наведите на зависшее окно".into(),
                COL_TEXT_PRIMARY,
                "ПКМ или Esc — отмена".into(),
            ),
        };

        draw_text_line(
            mem_dc,
            self.font_title.0,
            line1_col,
            RECT {
                left: self.scale(28),
                top: self.scale(7),
                right: w - self.scale(12),
                bottom: self.scale(29),
            },
            &line1,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            self.font_sub.0,
            COL_TEXT_MUTED,
            RECT {
                left: self.scale(12),
                top: self.scale(29),
                right: w - self.scale(12),
                bottom: h - self.scale(6),
            },
            &line2,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(mem_bmp);
        let _ = DeleteDC(mem_dc);
        let _ = EndPaint(hwnd, &ps);
    }

    unsafe fn destroy_aux_windows_ptr(state_ptr: *mut PickerState) {
        let (border_hwnds, hud_hwnd) = {
            let st = &mut *state_ptr;
            let borders = st.border_hwnds;
            st.border_hwnds = [HWND::default(); 4];
            let hud = st.hud_hwnd;
            st.hud_hwnd = HWND::default();
            (borders, hud)
        };
        for bh in border_hwnds {
            if !bh.0.is_null() && IsWindow(bh).as_bool() {
                let _ = DestroyWindow(bh);
            }
        }
        if !hud_hwnd.0.is_null() && IsWindow(hud_hwnd).as_bool() {
            let _ = DestroyWindow(hud_hwnd);
        }
    }
}

impl Drop for PickerState {
    fn drop(&mut self) {
        unsafe {
            for bh in &mut self.border_hwnds {
                if !bh.0.is_null() {
                    if IsWindow(*bh).as_bool() {
                        let _ = DestroyWindow(*bh);
                    }
                    *bh = HWND::default();
                }
            }
            if !self.hud_hwnd.0.is_null() {
                if IsWindow(self.hud_hwnd).as_bool() {
                    let _ = DestroyWindow(self.hud_hwnd);
                }
                self.hud_hwnd = HWND::default();
            }
            if !self.catcher_hwnd.0.is_null() {
                if IsWindow(self.catcher_hwnd).as_bool() {
                    let _ = DestroyWindow(self.catcher_hwnd);
                }
                self.catcher_hwnd = HWND::default();
            }
            if !self.brush_catcher.0.is_null() {
                let _ = DeleteObject(self.brush_catcher);
                self.brush_catcher = HBRUSH::default();
            }
            if !self.brush_kill.0.is_null() {
                let _ = DeleteObject(self.brush_kill);
                self.brush_kill = HBRUSH::default();
            }
            if !self.brush_protected.0.is_null() {
                let _ = DeleteObject(self.brush_protected);
                self.brush_protected = HBRUSH::default();
            }
        }
    }
}

struct RawPickerGuard(*mut PickerState);

impl Drop for RawPickerGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Destroys any remaining picker windows while GWLP_USERDATA is cleared in
            // WM_NCDESTROY, then reclaims the Box allocated via Box::into_raw.
            unsafe {
                PickerState::destroy_aux_windows_ptr(self.0);
                let catcher = (*self.0).catcher_hwnd;
                (*self.0).catcher_hwnd = HWND::default();
                if !catcher.0.is_null() && IsWindow(catcher).as_bool() {
                    let _ = DestroyWindow(catcher);
                }
                drop(Box::from_raw(self.0));
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

unsafe extern "system" fn picker_catcher_wnd_proc(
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

    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PickerState;
    if state_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let brush = (*state_ptr).brush_catcher;
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.0.is_null() {
                let _ = FillRect(hdc, &ps.rcPaint, brush);
                let _ = EndPaint(hwnd, &ps);
            }
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            let cross = (*state_ptr).cross_cursor;
            let cur = if !cross.0.is_null() {
                cross
            } else {
                LoadCursorW(HINSTANCE::default(), IDC_CROSS).unwrap_or_default()
            };
            if !cur.0.is_null() {
                SetCursor(cur);
                return LRESULT(1);
            }
        }
        WM_MOUSEMOVE => {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() {
                PickerState::refresh_at_cursor_ptr(state_ptr, pt, false);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() {
                PickerState::refresh_at_cursor_ptr(state_ptr, pt, true);
            }
            {
                let st = &mut *state_ptr;
                st.selected_target = st.hovered_target.clone();
            }
            let _ = ReleaseCapture();
            PickerState::destroy_aux_windows_ptr(state_ptr);
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_CANCELMODE => {
            (*state_ptr).selected_target = None;
            let _ = ReleaseCapture();
            PickerState::destroy_aux_windows_ptr(state_ptr);
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                (*state_ptr).selected_target = None;
                let _ = ReleaseCapture();
                PickerState::destroy_aux_windows_ptr(state_ptr);
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
        }
        WM_CLOSE => {
            let _ = ReleaseCapture();
            PickerState::destroy_aux_windows_ptr(state_ptr);
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        WM_DESTROY => {
            let _ = ReleaseCapture();
            PickerState::destroy_aux_windows_ptr(state_ptr);
            (*state_ptr).catcher_hwnd = HWND::default();
            PostQuitMessage(0);
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn picker_border_wnd_proc(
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

    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PickerState;
    if !state_ptr.is_null() {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let brush = {
                    let state = &*state_ptr;
                    if state.active_border_protected {
                        state.brush_protected
                    } else {
                        state.brush_kill
                    }
                };
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.0.is_null() {
                    let _ = FillRect(hdc, &ps.rcPaint, brush);
                    let _ = EndPaint(hwnd, &ps);
                }
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn picker_hud_wnd_proc(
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

    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PickerState;
    if !state_ptr.is_null() {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                (*state_ptr).paint_hud(hwnd);
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Entry point for the ephemeral `--kill-pick` child process.
/// Displays a lightweight crosshair overlay across all monitors, kills the clicked window's
/// process, trims working set, and exits cleanly so 100% of resources are reclaimed by Windows.
pub fn run_click_picker_process() -> windows::core::Result<()> {
    let cfg = AppConfig::load_or_default("config.toml");
    if !cfg.enable_process_killer_module {
        return Ok(());
    }

    unsafe {
        if let Ok(existing) = FindWindowW(PICKER_CLASS, None) {
            if !existing.0.is_null() {
                let _ = SetForegroundWindow(existing);
                return Ok(());
            }
        }

        let hmod = GetModuleHandleW(None)?;
        let hinstance = HINSTANCE(hmod.0);
        let cross_cursor = LoadCursorW(HINSTANCE::default(), IDC_CROSS).unwrap_or_default();

        if !PICKER_CLASSES_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc_catcher = WNDCLASSW {
                lpfnWndProc: Some(picker_catcher_wnd_proc),
                hInstance: hinstance,
                hCursor: cross_cursor,
                lpszClassName: PICKER_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc_catcher);

            let wc_border = WNDCLASSW {
                lpfnWndProc: Some(picker_border_wnd_proc),
                hInstance: hinstance,
                lpszClassName: PICKER_BORDER_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc_border);

            let wc_hud = WNDCLASSW {
                lpfnWndProc: Some(picker_hud_wnd_proc),
                hInstance: hinstance,
                lpszClassName: PICKER_HUD_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc_hud);
        }

        let init_dpi = get_monitor_at_cursor()
            .or_else(get_primary_monitor)
            .map(|m| m.dpi as i32)
            .unwrap_or(96);
        let state_ptr = Box::into_raw(Box::new(PickerState::new(
            cfg.clone(),
            init_dpi,
            cross_cursor,
        )));
        let _state_guard = RawPickerGuard(state_ptr);

        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);

        let catcher = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            PICKER_CLASS,
            w!("Easilith Process Killer"),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            hinstance,
            Some(state_ptr.cast()),
        )?;
        (*state_ptr).catcher_hwnd = catcher;
        // Alpha = 1/255 catches all mouse clicks across the entire virtual screen with zero pixel buffer.
        let _ = SetLayeredWindowAttributes(catcher, COLORREF(0), 1, LWA_ALPHA);

        for idx in 0..4 {
            let bh = CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_LAYERED,
                PICKER_BORDER_CLASS,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                hinstance,
                Some(state_ptr.cast()),
            )?;
            let _ = SetLayeredWindowAttributes(bh, COLORREF(0), 255, LWA_ALPHA);
            (*state_ptr).border_hwnds[idx] = bh;
        }

        let (init_hud_w, init_hud_h) = {
            let st = &*state_ptr;
            (st.scale(HUD_LOGICAL_W), st.scale(HUD_LOGICAL_H))
        };
        let hud = CreateWindowExW(
            WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_TRANSPARENT
                | WS_EX_LAYERED,
            PICKER_HUD_CLASS,
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            init_hud_w,
            init_hud_h,
            None,
            None,
            hinstance,
            Some(state_ptr.cast()),
        )?;
        let _ = SetLayeredWindowAttributes(hud, COLORREF(0), 248, LWA_ALPHA);
        (*state_ptr).hud_hwnd = hud;
        let corner_pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hud,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner_pref as *const _) as *const c_void,
            size_of::<u32>() as u32,
        );

        let _ = ShowWindow(catcher, SW_SHOW);
        let _ = SetWindowPos(
            catcher,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(catcher);
        let _ = SetFocus(catcher);
        let _ = SetCapture(catcher);
        let _ = ShowWindow(hud, SW_SHOWNOACTIVATE);

        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            PickerState::refresh_at_cursor_ptr(state_ptr, pt, true);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let selected = (*state_ptr).selected_target.take();
        drop(_state_guard);

        if let Some(target) = selected {
            let _ = terminate_target(&target, &cfg);
        }
    }

    ipc::trim_process_working_set();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_protection_covers_critical_processes_case_insensitively() {
        assert!(is_builtin_protected_exe("easilith.exe"));
        assert!(is_builtin_protected_exe("EASILITH.EXE"));
        assert!(is_builtin_protected_exe("Explorer.exe"));
        assert!(is_builtin_protected_exe("dwm.exe"));
        assert!(is_builtin_protected_exe("csrss.exe"));
        assert!(is_builtin_protected_exe("lsass.exe"));
        assert!(is_builtin_protected_exe("lockapp.exe"));
        assert!(is_builtin_protected_exe("logonui.exe"));
        assert!(is_builtin_protected_exe(""));
        assert!(!is_builtin_protected_exe("notepad.exe"));
        assert!(!is_builtin_protected_exe("game.exe"));
    }

    #[test]
    fn non_target_window_classes_skip_overlays_and_keep_apps() {
        assert!(is_non_target_window_class("Progman"));
        assert!(is_non_target_window_class("Shell_TrayWnd"));
        assert!(is_non_target_window_class("SysShadow"));
        assert!(is_non_target_window_class("Windows.UI.Input.InputSite.WindowClass"));
        assert!(!is_non_target_window_class("Notepad"));
        assert!(!is_non_target_window_class("Ghost"));
        assert!(!is_non_target_window_class("#32770"));
    }

    #[test]
    fn intersect_rect_clips_overlapping_and_zeros_disjoint() {
        let a = RECT {
            left: -8,
            top: -8,
            right: 1928,
            bottom: 1088,
        };
        let b = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert_eq!(intersect_rect(a, b), b);

        let disjoint = RECT {
            left: 2000,
            top: 0,
            right: 2500,
            bottom: 500,
        };
        assert_eq!(intersect_rect(disjoint, b), RECT::default());
    }

    #[test]
    fn user_protection_matches_config_case_insensitively() {
        let mut cfg = AppConfig::default();
        cfg.process_killer_protected_exes = vec!["Discord.exe".into(), "code.exe".into()];
        assert!(is_user_protected_exe("discord.exe", &cfg));
        assert!(is_user_protected_exe("CODE.EXE", &cfg));
        assert!(!is_user_protected_exe("notepad.exe", &cfg));
    }

    #[test]
    fn extract_win32_error_unwraps_hresult() {
        assert_eq!(extract_win32_error(0x8007_0005), 5);
        assert_eq!(extract_win32_error(0x8007_0057), 87);
    }
}
