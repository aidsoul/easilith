use std::sync::{
    atomic::{AtomicIsize, Ordering},
    Arc,
};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    ClipCursor, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClipCursor, GetForegroundWindow,
    GetSystemMetrics, GetWindowThreadProcessId, RegisterClassW, SetForegroundWindow,
    SetLayeredWindowAttributes, ShowWindow, LWA_ALPHA, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOWNOACTIVATE, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: i32) -> i32;
    fn BringWindowToTop(hwnd: *mut std::ffi::c_void) -> i32;
}

unsafe fn force_focus_shield(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    let fg = GetForegroundWindow();
    let cur_tid = GetCurrentThreadId();
    let fg_tid = if !fg.0.is_null() {
        GetWindowThreadProcessId(fg, None)
    } else {
        0
    };
    #[cfg(windows)]
    let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;
    #[cfg(windows)]
    let _ = BringWindowToTop(hwnd.0);
    let _ = SetForegroundWindow(hwnd);
    #[cfg(windows)]
    if attached {
        let _ = AttachThreadInput(fg_tid, cur_tid, 0);
    }
}

/// Owns the hidden 1x1 focus-proxy window on the main UI thread (which pumps Win32 messages)
/// so synchronous system broadcasts never stall waiting on a non-UI worker thread.
/// Created lazily only while Free Cursor mode is active and destroyed immediately on deactivation.
pub struct FocusProxyWindow {
    hwnd: HWND,
}

impl FocusProxyWindow {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: Creates a 1x1 transparent layered tool window on the main thread and makes it
        // visible (`SW_SHOWNOACTIVATE` with alpha=0) so `SetForegroundWindow` succeeds reliably on Win32.
        unsafe {
            let hmod = GetModuleHandleW(None)?;
            let class_name = w!("EasilithFocusProxy");

            let hinstance: windows::Win32::Foundation::HINSTANCE = hmod.into();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proxy_wnd_proc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED,
                class_name,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                HWND::default(),
                None,
                hinstance,
                None,
            )?;

            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            Ok(Self { hwnd })
        }
    }

    #[inline]
    pub fn hwnd_raw(&self) -> isize {
        self.hwnd.0 as isize
    }

    pub fn focus_shield_now(&self) {
        // SAFETY: Releases ClipCursor and hands focus to this proxy window on the main thread.
        unsafe {
            let _ = ClipCursor(None);
            force_focus_shield(self.hwnd);
        }
    }
}

impl Drop for FocusProxyWindow {
    fn drop(&mut self) {
        // SAFETY: Destroys the proxy HWND on the owning main UI thread when deactivated or exiting.
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
        }
    }
}

/// Thread-safe handle used by the worker thread to release cursor confinement
/// and focus the lazily-created main-thread proxy window.
#[derive(Clone)]
pub struct CursorGuard {
    proxy_hwnd_raw: Arc<AtomicIsize>,
}

impl CursorGuard {
    pub fn new(proxy_hwnd_raw: Arc<AtomicIsize>) -> Self {
        Self { proxy_hwnd_raw }
    }

    /// Checks whether a game has restricted the cursor rectangle using `GetClipCursor`
    /// and only invokes `ClipCursor(None)` when a confining clip rect is actually detected.
    pub fn enforce_free_cursor(&self) {
        // SAFETY: Queries current cursor clip rect and compares against full virtual desktop bounds.
        unsafe {
            let mut current_clip = RECT::default();
            if GetClipCursor(&mut current_clip).is_ok() {
                let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
                let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);

                let is_confined = current_clip.left > vx
                    || current_clip.top > vy
                    || current_clip.right < (vx + vw)
                    || current_clip.bottom < (vy + vh);

                if is_confined {
                    let _ = ClipCursor(None);
                }
            } else {
                let _ = ClipCursor(None);
            }
        }
    }

    pub fn activate_focus_shield(&self) {
        // SAFETY: Releases ClipCursor immediately; if the main-thread proxy HWND already exists,
        // focuses it (otherwise `WM_APP_SYNC_FOCUS_PROXY` on the main thread creates and focuses it).
        unsafe {
            let _ = ClipCursor(None);
            let raw = self.proxy_hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                force_focus_shield(HWND(raw as *mut _));
            }
        }
    }
}

unsafe extern "system" fn proxy_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
