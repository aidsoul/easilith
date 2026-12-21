use super::canvas::Canvas;
use super::controls::{draw_text_line, measure_text_width};
use super::theme::{
    apply_dark_dwm_frame_colors, create_ui_font, pt_in_rect, ui_font_face, unpack_lparam_coords,
    OwnedFont, COL_BTN_PRESS, COL_MENU_BG, COL_MENU_BORDER, COL_ROW_HOVER, COL_TEXT_MUTED,
    COL_TEXT_PRIMARY,
};
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, SelectObject, SetBkMode,
    SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN,
    VK_ESCAPE, VK_RETURN, VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, IsWindow, LoadCursorW, PostQuitMessage, RegisterClassW, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, HCURSOR, HTCLIENT, IDC_ARROW, IDC_HAND, MSG, SW_SHOW, WM_ACTIVATE,
    WM_CAPTURECHANGED, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_QUIT, WM_RBUTTONUP, WM_SETCURSOR,
    WNDCLASSW, WNDCLASS_STYLES, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

static POPUP_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const CS_DROPSHADOW_STYLE: WNDCLASS_STYLES = WNDCLASS_STYLES(0x0002_0000);

#[derive(Debug, Clone, Copy)]
pub struct PopupMenuItem<'a> {
    pub id: u32,
    pub label: &'a str,
    pub shortcut: &'a str,
}

struct OwnedMenuItem {
    id: u32,
    label: String,
    shortcut: String,
    rect: RECT,
}

struct PopupMenuState {
    dpi: i32,
    items: Vec<OwnedMenuItem>,
    hovered: Option<usize>,
    pressed: Option<usize>,
    tracking_leave: bool,
    selected: Option<u32>,
    done: bool,
    canvas: Canvas,
    font_label: OwnedFont,
    font_shortcut: OwnedFont,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
}

impl PopupMenuState {
    #[inline]
    fn s(&self, px: i32) -> i32 {
        (px * self.dpi + 48) / 96
    }

    #[inline]
    fn sf(&self, px: f32) -> f32 {
        (px * self.dpi as f32) / 96.0
    }

    fn hit_test(&self, x: i32, y: i32) -> Option<usize> {
        self.items
            .iter()
            .position(|item| pt_in_rect(item.rect, x, y))
    }

    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }

        let mut cr = RECT::default();
        let _ = GetClientRect(hwnd, &mut cr);
        let w = (cr.right - cr.left).max(1);
        let h = (cr.bottom - cr.top).max(1);

        self.canvas.reset(w, h, COL_MENU_BG);

        let border_w = self.sf(1.0).max(1.0);
        self.canvas.draw_rounded_box(
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            self.sf(6.0),
            COL_MENU_BG,
            Some((COL_MENU_BORDER, border_w)),
        );

        let row_radius = self.sf(4.0);
        for (idx, item) in self.items.iter().enumerate() {
            let fill = if self.pressed == Some(idx) {
                Some(COL_BTN_PRESS)
            } else if self.hovered == Some(idx) {
                Some(COL_ROW_HOVER)
            } else {
                None
            };
            if let Some(bg) = fill {
                self.canvas.draw_rounded_box(item.rect, row_radius, bg, None);
            }
        }

        let mem_dc = CreateCompatibleDC(hdc);
        let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
        if !mem_dc.0.is_null() && !mem_bmp.0.is_null() {
            let prev_bmp = SelectObject(mem_dc, mem_bmp);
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
            let _ = SetBkMode(mem_dc, TRANSPARENT);

            let text_pad_x = self.s(12);
            for item in &self.items {
                let text_rc = RECT {
                    left: item.rect.left + text_pad_x,
                    top: item.rect.top,
                    right: item.rect.right - text_pad_x,
                    bottom: item.rect.bottom,
                };
                draw_text_line(
                    mem_dc,
                    self.font_label.0,
                    COL_TEXT_PRIMARY,
                    text_rc,
                    &item.label,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                if !item.shortcut.is_empty() {
                    draw_text_line(
                        mem_dc,
                        self.font_shortcut.0,
                        COL_TEXT_MUTED,
                        text_rc,
                        &item.shortcut,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
            }

            let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
            SelectObject(mem_dc, prev_bmp);
        }

        if !mem_bmp.0.is_null() {
            let _ = DeleteObject(mem_bmp);
        }
        if !mem_dc.0.is_null() {
            let _ = DeleteDC(mem_dc);
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

/// Displays a native Win11-styled dark popup menu anchored at screen coordinates `anchor_screen`
/// and blocks in a local modal message loop until the user chooses an item or dismisses the menu.
/// All GDI/USER resources are released immediately before returning.
pub unsafe fn show_dark_popup_menu(
    owner: HWND,
    anchor_screen: POINT,
    align_right: bool,
    items: &[PopupMenuItem<'_>],
) -> Option<u32> {
    if items.is_empty() {
        return None;
    }

    let Ok(hmod) = GetModuleHandleW(None) else {
        return None;
    };
    let hinstance = HINSTANCE(hmod.0);
    let class_name = w!("EasilithDarkPopupMenu");

    if !POPUP_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW_STYLE,
            lpfnWndProc: Some(popup_menu_wnd_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH::default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }

    let dpi = if !owner.0.is_null() {
        (GetDpiForWindow(owner) as i32).max(96)
    } else {
        96
    };
    let s = |px: i32| -> i32 { (px * dpi + 48) / 96 };

    let face = ui_font_face();
    let font_label = OwnedFont(create_ui_font(dpi, 9, 400, face));
    let font_shortcut = OwnedFont(create_ui_font(dpi, 8, 400, face));

    let mut max_label_w = 0i32;
    let mut max_shortcut_w = 0i32;
    let measure_dc = CreateCompatibleDC(HDC::default());
    if !measure_dc.0.is_null() {
        for item in items {
            max_label_w = max_label_w.max(measure_text_width(measure_dc, font_label.0, item.label));
            if !item.shortcut.is_empty() {
                max_shortcut_w = max_shortcut_w.max(measure_text_width(
                    measure_dc,
                    font_shortcut.0,
                    item.shortcut,
                ));
            }
        }
        let _ = DeleteDC(measure_dc);
    } else {
        max_label_w = s(120);
        max_shortcut_w = s(64);
    }

    let pad_x = s(5);
    let pad_y = s(5);
    let row_h = s(32);
    let row_gap = s(2);
    let inner_pad_x = s(12);
    let shortcut_gap = if max_shortcut_w > 0 { s(24) } else { 0 };

    let win_w = (pad_x * 2 + inner_pad_x * 2 + max_label_w + shortcut_gap + max_shortcut_w)
        .max(s(196));
    let win_h = pad_y * 2
        + (items.len() as i32) * row_h
        + ((items.len().saturating_sub(1)) as i32) * row_gap;

    let mut work = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    let hmon = MonitorFromPoint(anchor_screen, MONITOR_DEFAULTTONEAREST);
    if !hmon.is_invalid() {
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            work = mi.rcWork;
        }
    }

    let margin = s(6);
    let raw_x = if align_right {
        anchor_screen.x - win_w
    } else {
        anchor_screen.x
    };
    let max_x = (work.right - win_w - margin).max(work.left + margin);
    let win_x = raw_x.clamp(work.left + margin, max_x);

    let raw_y = if anchor_screen.y + win_h + margin <= work.bottom {
        anchor_screen.y
    } else {
        anchor_screen.y - win_h - s(4)
    };
    let max_y = (work.bottom - win_h - margin).max(work.top + margin);
    let win_y = raw_y.clamp(work.top + margin, max_y);

    let mut owned_items = Vec::with_capacity(items.len());
    let mut y_cur = pad_y;
    for item in items {
        owned_items.push(OwnedMenuItem {
            id: item.id,
            label: item.label.to_string(),
            shortcut: item.shortcut.to_string(),
            rect: RECT {
                left: pad_x,
                top: y_cur,
                right: win_w - pad_x,
                bottom: y_cur + row_h,
            },
        });
        y_cur += row_h + row_gap;
    }

    let state = Box::new(PopupMenuState {
        dpi,
        items: owned_items,
        hovered: None,
        pressed: None,
        tracking_leave: false,
        selected: None,
        done: false,
        canvas: Canvas::empty(),
        font_label,
        font_shortcut,
        cursor_arrow: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        cursor_hand: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
    });

    let Ok(popup_hwnd) = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class_name,
        w!(""),
        WS_POPUP | WS_CLIPCHILDREN,
        win_x,
        win_y,
        win_w,
        win_h,
        owner,
        None,
        hinstance,
        None,
    ) else {
        return None;
    };
    if popup_hwnd.0.is_null() {
        return None;
    }

    apply_dark_dwm_frame_colors(popup_hwnd, COL_MENU_BG, COL_MENU_BORDER);
    let state_ptr: *mut PopupMenuState = Box::into_raw(state);
    SetWindowLongPtrW(popup_hwnd, GWLP_USERDATA, state_ptr as isize);

    let _ = ShowWindow(popup_hwnd, SW_SHOW);
    let _ = SetForegroundWindow(popup_hwnd);
    let _ = SetFocus(popup_hwnd);
    let _ = InvalidateRect(popup_hwnd, None, false);

    let mut msg = MSG::default();
    while !(*state_ptr).done && IsWindow(popup_hwnd).as_bool() {
        let ret = GetMessageW(&mut msg, HWND::default(), 0, 0).0;
        if ret <= 0 {
            if ret == 0 && msg.message == WM_QUIT {
                PostQuitMessage(msg.wParam.0 as i32);
            }
            break;
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    if IsWindow(popup_hwnd).as_bool() {
        let _ = DestroyWindow(popup_hwnd);
    }

    let state = Box::from_raw(state_ptr);
    state.selected
}

unsafe extern "system" fn popup_menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupMenuState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),

        WM_PAINT => {
            (&mut *ptr).paint(hwnd);
            LRESULT(0)
        }

        WM_SETCURSOR => {
            if ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                let st = &*ptr;
                let cursor = if st.hovered.is_some() {
                    st.cursor_hand
                } else {
                    st.cursor_arrow
                };
                if !cursor.0.is_null() {
                    let _ = SetCursor(cursor);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_MOUSEMOVE => {
            let (x, y) = unpack_lparam_coords(lparam);
            let (changed, need_track) = {
                let st = &mut *ptr;
                let hit = st.hit_test(x, y);
                let changed = st.hovered != hit;
                st.hovered = hit;
                let need_track = !st.tracking_leave;
                if need_track {
                    st.tracking_leave = true;
                }
                (changed, need_track)
            };
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_MOUSELEAVE_MSG => {
            let changed = {
                let st = &mut *ptr;
                st.tracking_leave = false;
                let c = st.hovered.is_some() || st.pressed.is_some();
                st.hovered = None;
                st.pressed = None;
                c
            };
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_LBUTTONDOWN => {
            let (x, y) = unpack_lparam_coords(lparam);
            let hit = {
                let st = &mut *ptr;
                let hit = st.hit_test(x, y);
                st.hovered = hit;
                st.pressed = hit;
                hit
            };
            if hit.is_some() {
                let _ = SetCapture(hwnd);
                let _ = InvalidateRect(hwnd, None, false);
            } else {
                (&mut *ptr).done = true;
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }

        WM_LBUTTONUP => {
            let (x, y) = unpack_lparam_coords(lparam);
            let chosen = {
                let st = &mut *ptr;
                let hit = st.hit_test(x, y);
                let pressed = st.pressed.take();
                if let (Some(p), Some(h)) = (pressed, hit) {
                    if p == h {
                        st.items.get(h).map(|item| item.id)
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            let _ = ReleaseCapture();
            let fresh = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupMenuState;
            if !fresh.is_null() {
                if let Some(id) = chosen {
                    {
                        let st = &mut *fresh;
                        st.selected = Some(id);
                        st.done = true;
                    }
                    let _ = DestroyWindow(hwnd);
                } else {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }

        WM_RBUTTONUP => {
            (&mut *ptr).done = true;
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }

        WM_CAPTURECHANGED => {
            let st = &mut *ptr;
            if st.pressed.take().is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_KEYDOWN => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            if vk == VK_ESCAPE.0 {
                (&mut *ptr).done = true;
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            if vk == VK_DOWN.0 || vk == VK_UP.0 {
                let st = &mut *ptr;
                let len = st.items.len();
                if len > 0 {
                    st.hovered = Some(match st.hovered {
                        Some(cur) if vk == VK_DOWN.0 => (cur + 1) % len,
                        Some(cur) => (cur + len - 1) % len,
                        None if vk == VK_DOWN.0 => 0,
                        None => len - 1,
                    });
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 || vk == VK_SPACE.0 {
                let chosen = {
                    let st = &*ptr;
                    st.hovered.and_then(|i| st.items.get(i).map(|item| item.id))
                };
                if let Some(id) = chosen {
                    {
                        let st = &mut *ptr;
                        st.selected = Some(id);
                        st.done = true;
                    }
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            LRESULT(0)
        }

        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                let already_done = {
                    let st = &mut *ptr;
                    let prev = st.done;
                    st.done = true;
                    prev
                };
                if !already_done {
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }

        WM_KILLFOCUS => {
            let already_done = {
                let st = &mut *ptr;
                let prev = st.done;
                st.done = true;
                prev
            };
            if !already_done {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }

        WM_DESTROY => {
            (&mut *ptr).done = true;
            LRESULT(0)
        }

        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            LRESULT(0)
        }

        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
