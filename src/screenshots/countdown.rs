use crate::monitors::{get_monitor_at_cursor, get_primary_monitor};
use crate::ui_common::{
    create_ui_font, draw_text_line, ui_font_face, Canvas, OwnedFont, COL_ACCENT, COL_BG, COL_CARD,
    COL_TEXT_PRIMARY,
};
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, InvalidateRect, SelectObject, SetBkMode, SetDIBitsToDevice, BITMAPINFO,
    BITMAPINFOHEADER, DIB_RGB_COLORS, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, KillTimer, PostQuitMessage, RegisterClassW, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, GWLP_USERDATA, HWND_TOPMOST, MSG,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_SHOWNOACTIVATE, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_MOUSEACTIVATE, WM_NCCREATE, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

pub(crate) const COUNTDOWN_WINDOW_CLASS: PCWSTR = w!("EasilithCaptureCountdown");

const COUNTDOWN_TIMER_ID: usize = 1;
const COUNTDOWN_TICK_MS: u32 = 80;
const MA_NOACTIVATE_VAL: isize = 3;

static COUNTDOWN_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

#[inline]
fn s(px: i32, dpi: i32) -> i32 {
    ((px as i64 * dpi.max(96) as i64) + 48) as i32 / 96
}

struct CountdownState {
    width: i32,
    height: i32,
    dpi: i32,
    total_sec: u8,
    shown_sec: u8,
    started_at: Instant,
    cancelled: bool,
    font: OwnedFont,
    canvas: Canvas,
}

impl CountdownState {
    fn new(width: i32, height: i32, dpi: i32, total_sec: u8) -> Self {
        Self {
            width,
            height,
            dpi,
            total_sec,
            shown_sec: total_sec,
            started_at: Instant::now(),
            cancelled: true,
            font: OwnedFont(unsafe { create_ui_font(dpi, 10, 600, ui_font_face()) }),
            canvas: Canvas::empty(),
        }
    }

    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }

        let w = self.width.max(1);
        let h = self.height.max(1);
        let dpi = self.dpi.max(96);
        let scale = (dpi as f32 / 96.0).max(1.0);
        let border_w = scale.round().max(1.0);

        self.canvas.reset(w, h, COL_BG);
        self.canvas.draw_rounded_box(
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            s(8, dpi) as f32,
            COL_CARD,
            Some((COL_ACCENT, border_w)),
        );

        let label = format!("Снимок через {} с  ·  Esc — отмена", self.shown_sec);

        let mem_dc = CreateCompatibleDC(hdc);
        if !mem_dc.0.is_null() {
            let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
            if !mem_bmp.0.is_null() {
                let old_bmp = SelectObject(mem_dc, mem_bmp);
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
                    self.canvas.pixels.as_ptr().cast(),
                    &bmi,
                    DIB_RGB_COLORS,
                );

                SetBkMode(mem_dc, TRANSPARENT);
                draw_text_line(
                    mem_dc,
                    self.font.0,
                    COL_TEXT_PRIMARY,
                    RECT {
                        left: s(10, dpi),
                        top: 0,
                        right: w - s(10, dpi),
                        bottom: h,
                    },
                    &label,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(mem_bmp);
            }
            let _ = DeleteDC(mem_dc);
        }

        let _ = EndPaint(hwnd, &ps);
    }
}

/// Shows a non-activating topmost countdown pill for `delay_sec` seconds so open context menus
/// and tooltips remain undisturbed until capture begins.
/// Returns `true` when countdown completes normally, or `false` if cancelled via `Esc` / `RMB`.
pub(crate) fn run_capture_delay_countdown(delay_sec: u8) -> bool {
    if delay_sec == 0 {
        return true;
    }

    let (work_rect, dpi) = get_monitor_at_cursor()
        .or_else(get_primary_monitor)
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

    let win_w = s(272, dpi);
    let win_h = s(38, dpi);
    let x = work_rect.left + ((work_rect.right - work_rect.left - win_w) / 2).max(0);
    let y = work_rect.top + s(18, dpi);

    struct RawCountdownGuard(*mut CountdownState);
    impl Drop for RawCountdownGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    drop(Box::from_raw(self.0));
                }
            }
        }
    }

    let mut state_guard =
        RawCountdownGuard(Box::into_raw(Box::new(CountdownState::new(win_w, win_h, dpi, delay_sec))));
    let state_ptr = state_guard.0;

    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            return true;
        };
        let hinstance = HINSTANCE(hmod.0);

        if !COUNTDOWN_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(countdown_wnd_proc),
                hInstance: hinstance,
                lpszClassName: COUNTDOWN_WINDOW_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            COUNTDOWN_WINDOW_CLASS,
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance,
            Some(state_ptr.cast()),
        ) else {
            return true;
        };

        let corner: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const u32).cast(),
            size_of::<u32>() as u32,
        );

        let _ = SetTimer(hwnd, COUNTDOWN_TIMER_ID, COUNTDOWN_TICK_MS, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            win_w,
            win_h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = InvalidateRect(hwnd, None, false);
        // Clear any stale Esc latch bit from earlier interactions before polling in WM_TIMER.
        let _ = GetAsyncKeyState(VK_ESCAPE.0 as i32);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let boxed = unsafe {
        let p = state_guard.0;
        state_guard.0 = std::ptr::null_mut();
        Box::from_raw(p)
    };
    let ok = !boxed.cancelled;
    drop(boxed);
    if ok {
        // Give DWM a short compositor frame to fully hide the countdown pill before capture.
        thread::sleep(Duration::from_millis(45));
    }
    ok
}

unsafe extern "system" fn countdown_wnd_proc(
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

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CountdownState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE_VAL),
        WM_PAINT => {
            (&mut *ptr).paint(hwnd);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            (*ptr).cancelled = true;
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == COUNTDOWN_TIMER_ID {
                if (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8001) != 0 {
                    (*ptr).cancelled = true;
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                let (expired, should_repaint) = {
                    let state = &mut *ptr;
                    let elapsed = state.started_at.elapsed();
                    let total = Duration::from_secs(state.total_sec as u64);
                    if elapsed >= total {
                        state.cancelled = false;
                        (true, false)
                    } else {
                        let remaining_ms = total.saturating_sub(elapsed).as_millis();
                        let rem_sec =
                            ((remaining_ms + 999) / 1000).clamp(1, state.total_sec as u128) as u8;
                        if rem_sec != state.shown_sec {
                            state.shown_sec = rem_sec;
                            (false, true)
                        } else {
                            (false, false)
                        }
                    }
                };
                if expired {
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                if should_repaint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            (*ptr).cancelled = true;
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, COUNTDOWN_TIMER_ID);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
