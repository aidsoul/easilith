use crate::config::AppConfig;
use crate::hotkeys::CommandAction;
use crate::monitors::{get_monitor_at_cursor, get_primary_monitor};
use crate::ui_common::{
    create_ui_font, draw_text_line, measure_text_width, ui_font_face, Canvas, OwnedFont,
    COL_ACCENT, COL_BTN_BG, COL_BTN_BORDER, COL_CARD, COL_DIVIDER, COL_MENU_BORDER, COL_TEXT_MUTED,
    COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use std::cell::Cell;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, GetDC, ReleaseDC, SelectObject, SetBkMode, SetDIBitsToDevice, BITMAPINFO,
    BITMAPINFOHEADER, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
    DT_SINGLELINE, DT_VCENTER, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, IsWindow, LoadCursorW,
    RegisterClassW, SetWindowLongPtrW, ShowWindow, CREATESTRUCTW, GWLP_USERDATA, IDC_ARROW,
    SW_SHOWNOACTIVATE, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const CHORD_HUD_CLASS: PCWSTR = w!("EasilithChordHud");
const MA_NOACTIVATE_VAL: isize = 3;
const MAX_VISIBLE_ENTRIES: usize = 16;

static CHORD_HUD_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Owned strictly on the daemon main UI thread; destroyed immediately on disarm/timeout.
    static ACTIVE_HUD_HWND: Cell<isize> = const { Cell::new(0) };
}

struct ChordHudState {
    dpi: i32,
    width: i32,
    height: i32,
    cols: usize,
    rows: usize,
    col_w: i32,
    key_w: i32,
    title_w: i32,
    prefix_pill_w: i32,
    esc_w: i32,
    prefix_label: String,
    entries: Vec<(String, &'static str)>,
    font_title: OwnedFont,
    font_key: OwnedFont,
    font_body: OwnedFont,
    font_small: OwnedFont,
    canvas: Canvas,
}

#[inline]
fn scale_px(px: i32, dpi: i32) -> i32 {
    (px * dpi) / 96
}

fn short_action_label(action: CommandAction) -> &'static str {
    match action {
        CommandAction::ToggleAlwaysOnTop => "Поверх всех окон",
        CommandAction::ToggleBorderlessFullscreen => "Без рамок",
        CommandAction::ToggleCompactBorderless => "Без рамок (комп.)",
        CommandAction::CenterWindow => "Центрировать",
        CommandAction::MinimizeToTray => "Скрыть в трей",
        CommandAction::SwapMonitorWindows => "Обмен мониторами",
        CommandAction::MoveToNextMonitor => "След. монитор",
        CommandAction::MoveToPrevMonitor => "Пред. монитор",
        CommandAction::ToggleRollWindow => "В заголовок",
        CommandAction::LowerWindow => "На задний план",
        CommandAction::MinimizeOtherWindows => "Свернуть остальные",
        CommandAction::TileCyclePreset => "Сетка: пресет",
        other => other.display_name(),
    }
}

impl ChordHudState {
    unsafe fn new(dpi: i32, prefix_label: String, entries: Vec<(String, &'static str)>) -> Self {
        let s = |px: i32| scale_px(px, dpi);
        let face = ui_font_face();
        let font_title = OwnedFont(create_ui_font(dpi, 9, 600, face));
        let font_key = OwnedFont(create_ui_font(dpi, 8, 600, face));
        let font_body = OwnedFont(create_ui_font(dpi, 9, 400, face));
        let font_small = OwnedFont(create_ui_font(dpi, 8, 400, face));

        let cols = if entries.len() <= 4 { 1 } else { 2 };
        let rows = (entries.len() + cols - 1) / cols;

        let mut key_w = s(22);
        let mut max_label_w = s(120);
        let mut title_w = s(52);
        let mut prefix_pill_w = s(88);
        let mut esc_w = s(84);
        let screen_dc = GetDC(HWND::default());
        if !screen_dc.0.is_null() {
            for (k, lbl) in &entries {
                let kw = measure_text_width(screen_dc, font_key.0, k) + s(12);
                let lw = measure_text_width(screen_dc, font_body.0, lbl);
                if kw > key_w {
                    key_w = kw;
                }
                if lw > max_label_w {
                    max_label_w = lw;
                }
            }
            title_w = measure_text_width(screen_dc, font_title.0, "Аккорд");
            prefix_pill_w = measure_text_width(screen_dc, font_key.0, &prefix_label) + s(14);
            esc_w = measure_text_width(screen_dc, font_small.0, "Esc — отмена");
            let _ = ReleaseDC(HWND::default(), screen_dc);
        }
        key_w = key_w.clamp(s(24), s(92));
        max_label_w = max_label_w.clamp(s(120), s(210));
        prefix_pill_w = prefix_pill_w.clamp(s(44), s(210));

        let pad_x = s(14);
        let col_gap = s(18);
        let base_col_w = key_w + s(8) + max_label_w;
        let dot_d = s(3).max(2) * 2;
        let header_min_w = dot_d + s(6) + title_w + s(8) + prefix_pill_w + s(12) + esc_w;
        let grid_w = if cols == 1 {
            base_col_w.max(s(260))
        } else {
            base_col_w * 2 + col_gap
        };
        let content_w = grid_w.max(header_min_w);
        let col_w = if cols == 1 {
            content_w
        } else {
            (content_w - col_gap) / 2
        };
        let width = content_w + pad_x * 2;
        let header_h = s(34);
        let row_h = s(24);
        let height = header_h + s(8) + (rows.max(1) as i32) * row_h + s(10);

        Self {
            dpi,
            width,
            height,
            cols,
            rows: rows.max(1),
            col_w,
            key_w,
            title_w,
            prefix_pill_w,
            esc_w,
            prefix_label,
            entries,
            font_title,
            font_key,
            font_body,
            font_small,
            canvas: Canvas::empty(),
        }
    }

    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }
        let w = self.width;
        let h = self.height;
        let dpi = self.dpi;
        let s = |px: i32| scale_px(px, dpi);
        let border_w = (dpi as f32 / 96.0).round().max(1.0);

        let cols = self.cols;
        let rows = self.rows;
        let pad_x = s(14);
        let header_h = s(34);
        let row_h = s(24);
        let col_gap = s(18);
        let col_w = self.col_w;
        let key_w = self.key_w;

        self.canvas.reset(w, h, COL_CARD);
        self.canvas.draw_rounded_box(
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            s(8) as f32,
            COL_CARD,
            Some((COL_MENU_BORDER, border_w)),
        );

        // Subtle left accent indicator in header
        let dot_d = s(3).max(2) * 2;
        let dot_r = dot_d as f32 * 0.5;
        self.canvas
            .draw_circle(pad_x as f32 + dot_r, header_h as f32 * 0.5, dot_r, COL_ACCENT);

        self.canvas.draw_hline(pad_x, w - pad_x, header_h, COL_DIVIDER);

        let title_left = pad_x + dot_d + s(6);
        let prefix_left = title_left + self.title_w + s(8);
        let prefix_rect = RECT {
            left: prefix_left,
            top: s(7),
            right: (prefix_left + self.prefix_pill_w).min(w - pad_x - self.esc_w - s(8)),
            bottom: header_h - s(7),
        };
        self.canvas.draw_rounded_box(
            prefix_rect,
            s(4) as f32,
            COL_BTN_BG,
            Some((COL_ACCENT, border_w)),
        );

        let grid_top = header_h + s(8);
        let mut key_rects: Vec<RECT> = Vec::with_capacity(self.entries.len());
        let mut label_rects: Vec<RECT> = Vec::with_capacity(self.entries.len());
        for idx in 0..self.entries.len() {
            let col = if cols == 1 { 0 } else { idx / rows };
            let row = if cols == 1 { idx } else { idx % rows };
            let x = pad_x + (col as i32) * (col_w + col_gap);
            let y = grid_top + (row as i32) * row_h;
            let kr = RECT {
                left: x,
                top: y + s(2),
                right: x + key_w,
                bottom: y + row_h - s(2),
            };
            let lr = RECT {
                left: kr.right + s(8),
                top: y,
                right: x + col_w,
                bottom: y + row_h,
            };
            self.canvas.draw_rounded_box(
                kr,
                s(4) as f32,
                COL_BTN_BG,
                Some((COL_BTN_BORDER, border_w)),
            );
            key_rects.push(kr);
            label_rects.push(lr);
        }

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

                let _ = SetBkMode(mem_dc, TRANSPARENT);
                draw_text_line(
                    mem_dc,
                    self.font_title.0,
                    COL_TEXT_PRIMARY,
                    RECT {
                        left: title_left,
                        top: 0,
                        right: prefix_rect.left - s(6),
                        bottom: header_h,
                    },
                    "Аккорд",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                draw_text_line(
                    mem_dc,
                    self.font_key.0,
                    COL_ACCENT,
                    prefix_rect,
                    &self.prefix_label,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                draw_text_line(
                    mem_dc,
                    self.font_small.0,
                    COL_TEXT_MUTED,
                    RECT {
                        left: prefix_rect.right + s(8),
                        top: 0,
                        right: w - pad_x,
                        bottom: header_h,
                    },
                    "Esc — отмена",
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                for (idx, (k, lbl)) in self.entries.iter().enumerate() {
                    draw_text_line(
                        mem_dc,
                        self.font_key.0,
                        COL_TEXT_PRIMARY,
                        key_rects[idx],
                        k,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                    draw_text_line(
                        mem_dc,
                        self.font_body.0,
                        COL_TEXT_SECONDARY,
                        label_rects[idx],
                        lbl,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }

                let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(mem_bmp);
            }
            let _ = DeleteDC(mem_dc);
        }

        let _ = EndPaint(hwnd, &ps);
    }
}

struct ChordHudCreateParams {
    state: Option<Box<ChordHudState>>,
}

unsafe extern "system" fn chord_hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let cs = lparam.0 as *const CREATESTRUCTW;
            if !cs.is_null() {
                let params = (*cs).lpCreateParams as *mut ChordHudCreateParams;
                if !params.is_null() {
                    if let Some(boxed_state) = (*params).state.take() {
                        SetWindowLongPtrW(
                            hwnd,
                            GWLP_USERDATA,
                            Box::into_raw(boxed_state) as isize,
                        );
                    }
                }
            }
            LRESULT(1)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE_VAL),
        WM_PAINT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ChordHudState;
            if !ptr.is_null() {
                (*ptr).paint(hwnd);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut ChordHudState;
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
            ACTIVE_HUD_HWND.with(|cell| {
                if cell.get() == hwnd.0 as isize {
                    cell.set(0);
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Displays a transient non-activating HUD hint listing available second-step chord keys.
/// Must be called strictly from the daemon main UI thread.
pub fn show(cfg: &AppConfig) {
    hide();
    if !cfg.enable_hotkeys || !cfg.enable_hotkey_chords {
        return;
    }

    let prefix = cfg.parsed_chord_prefix();
    let mut raw_entries: Vec<(bool, String, &'static str)> = cfg
        .chord_bindings
        .iter()
        .filter(|(_, &a)| cfg.is_hotkey_action_enabled(a))
        .filter_map(|(spec, &a)| {
            let b = crate::hotkeys::HotkeyBinding::parse_chord_key(spec)?;
            if prefix == Some(b) {
                return None;
            }
            Some((b.modifiers != 0, b.format_display(), short_action_label(a)))
        })
        .collect();
    if raw_entries.is_empty() {
        return;
    }
    raw_entries.sort_by(|a, b| {
        (a.0, a.1.chars().count(), &a.1).cmp(&(b.0, b.1.chars().count(), &b.1))
    });
    raw_entries.truncate(MAX_VISIBLE_ENTRIES);
    let entries: Vec<(String, &'static str)> = raw_entries
        .into_iter()
        .map(|(_, k, lbl)| (k, lbl))
        .collect();

    let mon = get_monitor_at_cursor().or_else(get_primary_monitor);
    let (work_rect, dpi) = mon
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

    let prefix_label = cfg.chord_prefix_label();
    let boxed = unsafe { Box::new(ChordHudState::new(dpi, prefix_label, entries)) };
    let win_w = boxed.width;
    let win_h = boxed.height;
    let margin = scale_px(28, dpi);
    let x = work_rect.left + ((work_rect.right - work_rect.left - win_w) / 2).max(0);
    let y = (work_rect.bottom - win_h - margin).max(work_rect.top + margin);

    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            drop(boxed);
            return;
        };
        let hinstance = HINSTANCE(hmod.0);
        if !CHORD_HUD_CLASS_REGISTERED.load(Ordering::Acquire) {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(chord_hud_wnd_proc),
                hInstance: hinstance,
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
                lpszClassName: CHORD_HUD_CLASS,
                ..Default::default()
            };
            if RegisterClassW(&wc) != 0 {
                CHORD_HUD_CLASS_REGISTERED.store(true, Ordering::Release);
            }
        }

        let mut create_params = ChordHudCreateParams { state: Some(boxed) };
        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CHORD_HUD_CLASS,
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinstance,
            Some((&mut create_params as *mut ChordHudCreateParams).cast()),
        ) {
            Ok(h) => h,
            Err(_) => {
                // If WM_NCCREATE never ran, `create_params.state` still holds the Box and drops
                // cleanly here; if WM_NCCREATE transferred ownership, WM_NCDESTROY already freed it.
                return;
            }
        };

        let round_pref: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&round_pref as *const u32).cast(),
            size_of::<u32>() as u32,
        );

        ACTIVE_HUD_HWND.with(|cell| cell.set(hwnd.0 as isize));
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

/// Immediately destroys the chord HUD hint window, reclaiming all GDI/USER handles and memory.
/// Must be called strictly from the daemon main UI thread.
pub fn hide() {
    let hwnd_raw = ACTIVE_HUD_HWND.with(|cell| cell.replace(0));
    if hwnd_raw != 0 {
        unsafe {
            let hwnd = HWND(hwnd_raw as *mut _);
            if IsWindow(hwnd).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}
