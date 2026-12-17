use super::io;
use crate::config::{AppConfig, ImageEditorLaunchMode, ScreenshotFormat};
use crate::ipc;
use crate::monitors::{get_monitor_at_cursor, get_primary_monitor};
use crate::ui_common::{
    apply_dark_dwm_frame_colors, color, create_ui_font, draw_icon_folder, draw_text_line,
    load_app_hicon, pt_in_rect, to_wide, ui_font_face, Canvas, COL_ACCENT, COL_BG, COL_BTN_BG,
    COL_BTN_BORDER, COL_BTN_BORDER_HOVER, COL_BTN_HOVER, COL_CARD, COL_CARD_BORDER, COL_DIVIDER,
    COL_PRIMARY_BG, COL_PRIMARY_HOVER, COL_SUCCESS_TEXT, COL_TEXT_DIM, COL_TEXT_MUTED,
    COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, DrawTextW,
    EndPaint, GdiFlush, InvalidateRect, ScreenToClient, SelectObject, SetBkMode, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBITMAP, HDC, HFONT, HGDIOBJ, PAINTSTRUCT,
    SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE,
    VK_LEFT, VK_OEM_MINUS, VK_OEM_PLUS, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, GetClientRect,
    GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassExW, SendMessageW,
    SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, TranslateMessage, CREATESTRUCTW, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, GWL_EXSTYLE, HICON, HTCLIENT, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST,
    ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_SIZEALL, IDC_SIZENESW,
    IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, MINMAXINFO, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SW_RESTORE, SW_SHOWNORMAL, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE,
    WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR, WM_SETICON,
    WM_SIZE, WM_TIMER, WM_ACTIVATE, WNDCLASSEXW, WS_CLIPCHILDREN, WS_EX_APPWINDOW,
    WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW,
};

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: i32) -> i32;
    fn BringWindowToTop(hwnd: *mut std::ffi::c_void) -> i32;
}

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn DragAcceptFiles(hwnd: *mut c_void, f_accept: i32);
    fn DragQueryFileW(hdrop: usize, i_file: u32, lpsz_file: *mut u16, cch: u32) -> u32;
    fn DragFinish(hdrop: usize);
}

const WM_DROPFILES_MSG: u32 = 0x0233;
const EDITOR_CLASS: PCWSTR = w!("EasilithAnnotationEditor");
const STATUS_TIMER_ID: usize = 1;
const STATUS_TOAST_MS: u32 = 2600;
const MAX_UNDO_DEPTH: usize = 64;

const HEADER_ROW1_DP: i32 = 46;
const HEADER_ROW2_DP: i32 = 34;
const HEADER_TOTAL_DP: i32 = HEADER_ROW1_DP + HEADER_ROW2_DP;
const STATUS_BAR_DP: i32 = 26;
const MIN_WIN_W_DP: i32 = 880;
const MIN_WIN_H_DP: i32 = 480;
const DEFAULT_BLANK_W: u32 = 1280;
const DEFAULT_BLANK_H: u32 = 720;

/// Palette swatches (8 vivid high-contrast annotation colors).
const PALETTE: [COLORREF; 8] = [
    color(239, 68, 68),   // Red
    color(249, 115, 22),  // Orange
    color(250, 204, 21),  // Yellow
    color(34, 197, 94),   // Green
    color(76, 194, 255),  // Cyan
    color(59, 130, 246),  // Blue
    color(255, 255, 255), // White
    color(17, 24, 39),    // Charcoal Black
];

const STROKE_SIZES: [f32; 3] = [2.6, 4.8, 8.0];
const HIGHLIGHTER_SIZES: [f32; 3] = [16.0, 24.0, 34.0];
const TEXT_PT_SIZES: [i32; 3] = [16, 24, 34];
const STEP_RADII: [i32; 3] = [13, 17, 22];
const BLUR_BLOCKS: [i32; 3] = [10, 16, 24];

/// Runs the standalone resizable Image Editor blocking on the current ephemeral child-process
/// thread, closing any previously open `EasilithAnnotationEditor` instance first.
pub(crate) fn run_editor_blocking_guarded(path: Option<PathBuf>, cfg: AppConfig, force_open: bool) {
    if !force_open && !cfg.enable_image_editor_module {
        return;
    }
    super::close_windows_by_class(EDITOR_CLASS);
    let mut guard = None;
    for _ in 0..40 {
        if let Some(g) = ipc::SecuredMutexGuard::acquire(super::SHOT_EDITOR_MUTEX) {
            guard = Some(g);
            break;
        }
        thread::sleep(std::time::Duration::from_millis(20));
    }
    let Some(_editor_guard) = guard else {
        return;
    };
    run_editor_window(path, cfg);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Select,
    Cutout,
    Arrow,
    Line,
    Rect,
    Ellipse,
    Text,
    Pen,
    Highlighter,
    Blur,
    Step,
}

impl Tool {
    const ALL: [Tool; 11] = [
        Tool::Select,
        Tool::Cutout,
        Tool::Arrow,
        Tool::Line,
        Tool::Rect,
        Tool::Ellipse,
        Tool::Text,
        Tool::Pen,
        Tool::Highlighter,
        Tool::Blur,
        Tool::Step,
    ];

    fn display_name(self) -> &'static str {
        match self {
            Tool::Select => "Выбор и правка (V)",
            Tool::Cutout => "Вырезать и перемещать фрагмент (M)",
            Tool::Arrow => "Стрелка (A)",
            Tool::Line => "Линия (L)",
            Tool::Rect => "Прямоугольник (R)",
            Tool::Ellipse => "Эллипс (E)",
            Tool::Text => "Текст (T)",
            Tool::Pen => "Карандаш (P)",
            Tool::Highlighter => "Маркер (H)",
            Tool::Blur => "Размытие / пикселизация (B)",
            Tool::Step => "Нумерация (N)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizeHandle {
    NW,
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndpointHandle {
    Start,
    End,
}

#[derive(Debug, Clone)]
enum Annotation {
    Arrow {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: COLORREF,
        thickness: f32,
    },
    Line {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: COLORREF,
        thickness: f32,
    },
    Rect {
        rect: RECT,
        color: COLORREF,
        thickness: f32,
    },
    Ellipse {
        rect: RECT,
        color: COLORREF,
        thickness: f32,
    },
    Blur {
        rect: RECT,
        block_size: i32,
    },
    Pen {
        points: Vec<(f32, f32)>,
        color: COLORREF,
        thickness: f32,
    },
    Highlighter {
        points: Vec<(f32, f32)>,
        color: COLORREF,
        thickness: f32,
    },
    Text {
        x: i32,
        y: i32,
        text: String,
        color: COLORREF,
        size_idx: usize,
        /// Cached 1:1 image-space pill rect updated during composition.
        cached_rect: RECT,
    },
    Step {
        cx: i32,
        cy: i32,
        number: u32,
        color: COLORREF,
        radius: i32,
    },
}

impl Annotation {
    fn type_label(&self) -> &'static str {
        match self {
            Annotation::Arrow { .. } => "Стрелка",
            Annotation::Line { .. } => "Линия",
            Annotation::Rect { .. } => "Прямоугольник",
            Annotation::Ellipse { .. } => "Эллипс",
            Annotation::Blur { .. } => "Размытие",
            Annotation::Pen { .. } => "Карандаш",
            Annotation::Highlighter { .. } => "Маркер",
            Annotation::Text { .. } => "Текст",
            Annotation::Step { .. } => "Номер",
        }
    }

    fn translate(&mut self, dx: f32, dy: f32, img_w: i32, img_h: i32) {
        let max_x = img_w.max(1) as f32;
        let max_y = img_h.max(1) as f32;
        match self {
            Annotation::Arrow { x0, y0, x1, y1, .. }
            | Annotation::Line { x0, y0, x1, y1, .. } => {
                *x0 = (*x0 + dx).clamp(0.0, max_x);
                *y0 = (*y0 + dy).clamp(0.0, max_y);
                *x1 = (*x1 + dx).clamp(0.0, max_x);
                *y1 = (*y1 + dy).clamp(0.0, max_y);
            }
            Annotation::Rect { rect, .. }
            | Annotation::Ellipse { rect, .. }
            | Annotation::Blur { rect, .. } => {
                let rw = rect.right - rect.left;
                let rh = rect.bottom - rect.top;
                let nl = (rect.left + dx.round() as i32).clamp(0, (img_w - rw).max(0));
                let nt = (rect.top + dy.round() as i32).clamp(0, (img_h - rh).max(0));
                *rect = RECT {
                    left: nl,
                    top: nt,
                    right: (nl + rw).min(img_w),
                    bottom: (nt + rh).min(img_h),
                };
            }
            Annotation::Pen { points, .. } | Annotation::Highlighter { points, .. } => {
                for p in points.iter_mut() {
                    p.0 = (p.0 + dx).clamp(0.0, max_x);
                    p.1 = (p.1 + dy).clamp(0.0, max_y);
                }
            }
            Annotation::Text {
                x,
                y,
                cached_rect,
                ..
            } => {
                let ix = dx.round() as i32;
                let iy = dy.round() as i32;
                *x = (*x + ix).clamp(4, (img_w - 12).max(4));
                *y = (*y + iy).clamp(10, (img_h - 10).max(10));
                *cached_rect = offset_rect(*cached_rect, ix, iy);
            }
            Annotation::Step { cx, cy, radius, .. } => {
                let r = *radius;
                *cx = (*cx + dx.round() as i32).clamp(r, (img_w - r).max(r));
                *cy = (*cy + dy.round() as i32).clamp(r, (img_h - r).max(r));
            }
        }
    }

    #[inline]
    fn uses_integer_coords(&self) -> bool {
        matches!(
            self,
            Annotation::Rect { .. }
                | Annotation::Ellipse { .. }
                | Annotation::Blur { .. }
                | Annotation::Text { .. }
                | Annotation::Step { .. }
        )
    }

    fn would_change_color(&self, col: COLORREF) -> bool {
        match self {
            Annotation::Arrow { color, .. }
            | Annotation::Line { color, .. }
            | Annotation::Rect { color, .. }
            | Annotation::Ellipse { color, .. }
            | Annotation::Pen { color, .. }
            | Annotation::Highlighter { color, .. }
            | Annotation::Text { color, .. }
            | Annotation::Step { color, .. } => *color != col,
            Annotation::Blur { .. } => false,
        }
    }

    fn set_color(&mut self, col: COLORREF) -> bool {
        if !self.would_change_color(col) {
            return false;
        }
        match self {
            Annotation::Arrow { color, .. }
            | Annotation::Line { color, .. }
            | Annotation::Rect { color, .. }
            | Annotation::Ellipse { color, .. }
            | Annotation::Pen { color, .. }
            | Annotation::Highlighter { color, .. }
            | Annotation::Text { color, .. }
            | Annotation::Step { color, .. } => {
                *color = col;
                true
            }
            Annotation::Blur { .. } => false,
        }
    }

    fn would_change_size_preset(&self, idx: usize) -> bool {
        let i = idx.min(2);
        match self {
            Annotation::Arrow { thickness, .. }
            | Annotation::Line { thickness, .. }
            | Annotation::Rect { thickness, .. }
            | Annotation::Ellipse { thickness, .. }
            | Annotation::Pen { thickness, .. } => (*thickness - STROKE_SIZES[i]).abs() > f32::EPSILON,
            Annotation::Highlighter { thickness, .. } => {
                (*thickness - HIGHLIGHTER_SIZES[i]).abs() > f32::EPSILON
            }
            Annotation::Text { size_idx, .. } => *size_idx != i,
            Annotation::Step { radius, .. } => *radius != STEP_RADII[i],
            Annotation::Blur { block_size, .. } => *block_size != BLUR_BLOCKS[i],
        }
    }

    fn set_size_preset(&mut self, idx: usize) -> bool {
        if !self.would_change_size_preset(idx) {
            return false;
        }
        let i = idx.min(2);
        match self {
            Annotation::Arrow { thickness, .. }
            | Annotation::Line { thickness, .. }
            | Annotation::Rect { thickness, .. }
            | Annotation::Ellipse { thickness, .. }
            | Annotation::Pen { thickness, .. } => {
                *thickness = STROKE_SIZES[i];
                true
            }
            Annotation::Highlighter { thickness, .. } => {
                *thickness = HIGHLIGHTER_SIZES[i];
                true
            }
            Annotation::Text { size_idx, .. } => {
                *size_idx = i;
                true
            }
            Annotation::Step { radius, .. } => {
                *radius = STEP_RADII[i];
                true
            }
            Annotation::Blur { block_size, .. } => {
                *block_size = BLUR_BLOCKS[i];
                true
            }
        }
    }

    fn bounding_rect(&self) -> RECT {
        match self {
            Annotation::Arrow { x0, y0, x1, y1, .. }
            | Annotation::Line { x0, y0, x1, y1, .. } => RECT {
                left: x0.min(*x1).floor() as i32 - 6,
                top: y0.min(*y1).floor() as i32 - 6,
                right: x0.max(*x1).ceil() as i32 + 6,
                bottom: y0.max(*y1).ceil() as i32 + 6,
            },
            Annotation::Rect { rect, .. }
            | Annotation::Ellipse { rect, .. }
            | Annotation::Blur { rect, .. } => *rect,
            Annotation::Pen {
                points, thickness, ..
            }
            | Annotation::Highlighter {
                points, thickness, ..
            } => {
                if points.is_empty() {
                    return RECT::default();
                }
                let mut min_x = f32::INFINITY;
                let mut min_y = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for &(px, py) in points {
                    min_x = min_x.min(px);
                    min_y = min_y.min(py);
                    max_x = max_x.max(px);
                    max_y = max_y.max(py);
                }
                let pad = (*thickness * 0.5).ceil() as i32 + 4;
                RECT {
                    left: min_x.floor() as i32 - pad,
                    top: min_y.floor() as i32 - pad,
                    right: max_x.ceil() as i32 + pad,
                    bottom: max_y.ceil() as i32 + pad,
                }
            }
            Annotation::Text {
                x,
                y,
                cached_rect,
                ..
            } => {
                if cached_rect.right > cached_rect.left && cached_rect.bottom > cached_rect.top {
                    *cached_rect
                } else {
                    RECT {
                        left: *x,
                        top: *y - 14,
                        right: *x + 80,
                        bottom: *y + 14,
                    }
                }
            }
            Annotation::Step { cx, cy, radius, .. } => {
                let r = *radius + 2;
                RECT {
                    left: cx - r,
                    top: cy - r,
                    right: cx + r,
                    bottom: cy + r,
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct ActiveTextDraft {
    x: i32,
    y: i32,
    text: String,
    color: COLORREF,
    size_idx: usize,
    /// When `Some(idx)`, editing an existing `Annotation::Text` in place.
    editing_index: Option<usize>,
    original_backup: Option<Annotation>,
}

#[derive(Debug, Clone)]
struct CropSession {
    rect: RECT,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CropDragMode {
    NewSelection { start_x: i32, start_y: i32 },
    Move { last_x: i32, last_y: i32 },
    Resize { handle: ResizeHandle, orig: RECT },
}

#[derive(Debug, Clone)]
struct FloatingLayer {
    pixels: Arc<Vec<u32>>,
    orig_w: i32,
    orig_h: i32,
    dest_rect: RECT,
}

#[derive(Debug, Clone)]
enum DragOp {
    None,
    Pan {
        last_x: i32,
        last_y: i32,
    },
    Drawing {
        start_x: f32,
        start_y: f32,
        draft: Annotation,
    },
    Marquee {
        start_x: i32,
        start_y: i32,
    },
    MoveFloating {
        last_img_x: i32,
        last_img_y: i32,
        snapshot_pushed: bool,
    },
    ResizeFloating {
        handle: ResizeHandle,
        orig_rect: RECT,
        snapshot_pushed: bool,
    },
    MoveSelected {
        index: usize,
        last_img_x: f32,
        last_img_y: f32,
        snapshot_pushed: bool,
    },
    ResizeRect {
        index: usize,
        handle: ResizeHandle,
        orig_rect: RECT,
        snapshot_pushed: bool,
    },
    MoveEndpoint {
        index: usize,
        endpoint: EndpointHandle,
        snapshot_pushed: bool,
    },
    CropDrag(CropDragMode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarHit {
    Tool(Tool),
    CropToggle,
    CropReset,
    CropCancel,
    CropApply,
    CutTransparentMode,
    CutColorMode,
    CutLiftSelection,
    FloatingCommit,
    Color(usize),
    Size(usize),
    OpenFile,
    PasteClipboard,
    Undo,
    Redo,
    Delete,
    Copy,
    Save,
    SaveAs,
    ZoomReset,
    WelcomeOpen,
    WelcomePaste,
    WelcomeBlank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeferredModalAction {
    None,
    OpenFile,
    SaveAs,
    Destroy,
}

#[derive(Default)]
struct ToolbarLayout {
    buttons: Vec<(RECT, ToolbarHit)>,
    header_rect: RECT,
    status_rect: RECT,
    crop_sep_x: i32,
    file_sep_x: i32,
    cut_sep_x: i32,
    cut_label_rect: RECT,
    crop_info_rect: RECT,
    crop_badge_rect: Option<RECT>,
    crop_badge_text: String,
    zoom_badge_rect: RECT,
    welcome_card_rect: Option<RECT>,
}

#[derive(Clone)]
struct UndoSnapshot {
    img_w: i32,
    img_h: i32,
    base_pixels: Arc<Vec<u32>>,
    annotations: Vec<Annotation>,
    floating: Option<FloatingLayer>,
}

struct EditorFonts {
    ui: HFONT,
    ui_bold: HFONT,
    small: HFONT,
    /// 1:1 image-space fonts (created at 96 DPI so exported PNG text is DPI-independent).
    img_text: [HFONT; 3],
    img_step: [HFONT; 3],
}

impl EditorFonts {
    unsafe fn new(dpi: i32) -> Self {
        let face = ui_font_face();
        Self {
            ui: create_ui_font(dpi, 9, 400, face),
            ui_bold: create_ui_font(dpi, 9, 600, face),
            small: create_ui_font(dpi, 8, 400, face),
            img_text: [
                create_ui_font(96, TEXT_PT_SIZES[0], 600, face),
                create_ui_font(96, TEXT_PT_SIZES[1], 600, face),
                create_ui_font(96, TEXT_PT_SIZES[2], 600, face),
            ],
            img_step: [
                create_ui_font(96, 12, 700, face),
                create_ui_font(96, 15, 700, face),
                create_ui_font(96, 19, 700, face),
            ],
        }
    }

    unsafe fn destroy(&mut self) {
        let del = |f: &mut HFONT| {
            if !f.0.is_null() {
                let _ = DeleteObject(*f);
                *f = HFONT::default();
            }
        };
        del(&mut self.ui);
        del(&mut self.ui_bold);
        del(&mut self.small);
        for f in &mut self.img_text {
            del(f);
        }
        for f in &mut self.img_step {
            del(f);
        }
    }
}

impl Drop for EditorFonts {
    fn drop(&mut self) {
        unsafe {
            self.destroy();
        }
    }
}

struct EditorState {
    source_path: Option<PathBuf>,
    file_name: String,
    cfg: AppConfig,

    img_w: i32,
    img_h: i32,
    base_pixels: Arc<Vec<u32>>,

    /// 1:1 composited image canvas (`base_pixels` + floating layer + annotations + text).
    comp_canvas: Canvas,
    comp_dirty: bool,

    /// Screen-space UI canvas & persistent backbuffer DIB.
    ui_canvas: Canvas,
    bb_dc: HDC,
    bb_bmp: HBITMAP,
    bb_old: HGDIOBJ,
    bb_bits: *mut u32,
    bb_w: i32,
    bb_h: i32,

    dpi: i32,
    client_w: i32,
    client_h: i32,
    viewport_rect: RECT,
    fit_rect: RECT,
    fit_mode: bool,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    space_down: bool,

    toolbar: ToolbarLayout,
    hovered_btn: Option<ToolbarHit>,
    mouse_x: i32,
    mouse_y: i32,

    tool: Tool,
    color_idx: usize,
    size_idx: usize,
    next_step_num: u32,
    cut_transparent: bool,
    show_checkerboard: bool,
    show_welcome: bool,
    started_blank: bool,

    annotations: Vec<Annotation>,
    selection_rect: Option<RECT>,
    floating: Option<FloatingLayer>,
    undo_stack: Vec<UndoSnapshot>,
    redo_stack: Vec<UndoSnapshot>,
    selected_idx: Option<usize>,
    active_text: Option<ActiveTextDraft>,
    crop: Option<CropSession>,
    drag: DragOp,

    status_message: Option<(String, bool)>,
    dirty_since_save: bool,

    fonts: EditorFonts,
    owned_icons: Vec<HICON>,
}

impl EditorState {
    fn new(
        path: Option<PathBuf>,
        display_name: String,
        cfg: AppConfig,
        surface: io::PixelSurface,
        dpi: i32,
        show_welcome: bool,
    ) -> Self {
        let (img_w, img_h, base_pixels) = surface_to_argb_vec(surface);
        ipc::trim_process_working_set();

        let cut_transparent = cfg.image_editor_cut_transparent;
        let show_checkerboard = cfg.image_editor_checkerboard;
        let initial_tool = if path.is_some() {
            Tool::Arrow
        } else {
            Tool::Cutout
        };
        let fonts = unsafe { EditorFonts::new(dpi) };

        Self {
            source_path: path,
            file_name: display_name,
            cfg,
            img_w,
            img_h,
            base_pixels: Arc::new(base_pixels),
            comp_canvas: Canvas::empty(),
            comp_dirty: true,
            ui_canvas: Canvas::empty(),
            bb_dc: HDC::default(),
            bb_bmp: HBITMAP::default(),
            bb_old: HGDIOBJ::default(),
            bb_bits: std::ptr::null_mut(),
            bb_w: 0,
            bb_h: 0,
            dpi,
            client_w: 0,
            client_h: 0,
            viewport_rect: RECT::default(),
            fit_rect: RECT::default(),
            fit_mode: true,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            space_down: false,
            toolbar: ToolbarLayout::default(),
            hovered_btn: None,
            mouse_x: -1,
            mouse_y: -1,
            tool: initial_tool,
            color_idx: 0,
            size_idx: 1,
            next_step_num: 1,
            cut_transparent,
            show_checkerboard,
            show_welcome,
            started_blank: show_welcome,
            annotations: Vec::new(),
            selection_rect: None,
            floating: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            selected_idx: None,
            active_text: None,
            crop: None,
            drag: DragOp::None,
            status_message: None,
            dirty_since_save: false,
            fonts,
            owned_icons: Vec::new(),
        }
    }

    #[inline]
    fn s(&self, dp: i32) -> i32 {
        (dp * self.dpi + 48) / 96
    }

    #[inline]
    fn sf(&self, dp: f32) -> f32 {
        dp * (self.dpi as f32 / 96.0)
    }

    #[inline]
    fn current_color(&self) -> COLORREF {
        PALETTE[self.color_idx.min(PALETTE.len() - 1)]
    }

    #[inline]
    fn cut_fill_argb(&self) -> u32 {
        if self.cut_transparent {
            0x0000_0000
        } else {
            let col = self.current_color();
            let r = col.0 & 0xFF;
            let g = (col.0 >> 8) & 0xFF;
            let b = (col.0 >> 16) & 0xFF;
            0xFF00_0000 | (r << 16) | (g << 8) | b
        }
    }

    fn push_undo_snapshot(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_DEPTH {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(UndoSnapshot {
            img_w: self.img_w,
            img_h: self.img_h,
            base_pixels: Arc::clone(&self.base_pixels),
            annotations: self.annotations.clone(),
            floating: self.floating.clone(),
        });
        self.redo_stack.clear();
        self.dirty_since_save = true;
        self.show_welcome = false;
    }

    fn restore_snapshot(&mut self, snap: UndoSnapshot) -> bool {
        let dims_changed = snap.img_w != self.img_w || snap.img_h != self.img_h;
        self.img_w = snap.img_w;
        self.img_h = snap.img_h;
        self.base_pixels = snap.base_pixels;
        self.annotations = snap.annotations;
        self.floating = snap.floating;
        self.selection_rect = None;
        if let Some(sel) = self.selected_idx {
            if sel >= self.annotations.len() {
                self.selected_idx = None;
            }
        }
        if dims_changed {
            let had_comp = !self.comp_canvas.pixels.is_empty();
            self.comp_canvas = Canvas::empty();
            if had_comp {
                ipc::trim_process_working_set();
            }
            self.crop = None;
            self.drag = DragOp::None;
            self.fit_mode = true;
            self.recompute_layout();
        } else if let Some(ref mut crop) = self.crop {
            crop.rect = clamp_crop_rect(crop.rect, self.img_w, self.img_h);
        }
        self.recompute_next_step_num();
        self.comp_dirty = true;
        self.dirty_since_save = true;
        self.show_welcome = false;
        true
    }

    fn undo(&mut self) -> bool {
        self.commit_active_text(false);
        if let Some(prev) = self.undo_stack.pop() {
            let cur = UndoSnapshot {
                img_w: self.img_w,
                img_h: self.img_h,
                base_pixels: Arc::clone(&self.base_pixels),
                annotations: std::mem::take(&mut self.annotations),
                floating: self.floating.take(),
            };
            self.redo_stack.push(cur);
            return self.restore_snapshot(prev);
        }
        false
    }

    fn redo(&mut self) -> bool {
        self.commit_active_text(false);
        if let Some(next) = self.redo_stack.pop() {
            let cur = UndoSnapshot {
                img_w: self.img_w,
                img_h: self.img_h,
                base_pixels: Arc::clone(&self.base_pixels),
                annotations: std::mem::take(&mut self.annotations),
                floating: self.floating.take(),
            };
            self.undo_stack.push(cur);
            return self.restore_snapshot(next);
        }
        false
    }

    fn commit_floating_layer(&mut self) -> bool {
        let Some(layer) = self.floating.take() else {
            return false;
        };
        // Push snapshot with `floating: Some(layer.clone())` so Ctrl+Z un-commits back into editable layer.
        self.floating = Some(layer.clone());
        self.push_undo_snapshot();
        self.floating = None;

        let mut next = (*self.base_pixels).clone();
        composite_floating_layer(&mut next, self.img_w, self.img_h, &layer);
        self.base_pixels = Arc::new(next);
        self.comp_dirty = true;
        self.recompute_layout();
        true
    }

    fn lift_selection_into_floating(&mut self) -> bool {
        let Some(sel) = self.selection_rect else {
            return false;
        };
        let r = clamp_crop_rect(sel, self.img_w, self.img_h);
        let sw = r.right - r.left;
        let sh = r.bottom - r.top;
        if sw < 2 || sh < 2 {
            self.selection_rect = None;
            return false;
        }
        self.selection_rect = None;
        self.commit_floating_layer();
        self.push_undo_snapshot();

        let img_w = self.img_w as usize;
        let mut cut_pixels = Vec::with_capacity((sw as usize).saturating_mul(sh as usize));
        let mut next_base = (*self.base_pixels).clone();
        let hole_argb = self.cut_fill_argb();

        for y in r.top..r.bottom {
            let row_off = (y as usize) * img_w;
            for x in r.left..r.right {
                let idx = row_off + (x as usize);
                cut_pixels.push(next_base[idx]);
                next_base[idx] = hole_argb;
            }
        }

        self.base_pixels = Arc::new(next_base);
        self.floating = Some(FloatingLayer {
            pixels: Arc::new(cut_pixels),
            orig_w: sw,
            orig_h: sh,
            dest_rect: r,
        });
        self.comp_dirty = true;
        self.recompute_layout();
        true
    }

    fn nudge_floating_layer(&mut self, dx: i32, dy: i32, push_undo: bool) -> bool {
        if self.floating.is_none() {
            return false;
        }
        if push_undo {
            self.push_undo_snapshot();
        }
        if let Some(ref mut layer) = self.floating {
            let lw = (layer.dest_rect.right - layer.dest_rect.left).max(1);
            let lh = (layer.dest_rect.bottom - layer.dest_rect.top).max(1);
            let overlap_x = 8.min(lw).min(self.img_w.max(1)).max(1);
            let overlap_y = 8.min(lh).min(self.img_h.max(1)).max(1);
            let min_l = -lw + overlap_x;
            let max_l = (self.img_w.max(1) - overlap_x).max(min_l);
            let min_t = -lh + overlap_y;
            let max_t = (self.img_h.max(1) - overlap_y).max(min_t);
            let nl = (layer.dest_rect.left + dx).clamp(min_l, max_l);
            let nt = (layer.dest_rect.top + dy).clamp(min_t, max_t);
            layer.dest_rect = RECT {
                left: nl,
                top: nt,
                right: nl + lw,
                bottom: nt + lh,
            };
            self.comp_dirty = true;
            true
        } else {
            false
        }
    }

    fn delete_selection_area(&mut self) -> bool {
        let Some(sel) = self.selection_rect.take() else {
            return false;
        };
        let r = clamp_crop_rect(sel, self.img_w, self.img_h);
        if r.right <= r.left || r.bottom <= r.top {
            return false;
        }
        self.push_undo_snapshot();
        let img_w = self.img_w as usize;
        let mut next_base = (*self.base_pixels).clone();
        let hole_argb = self.cut_fill_argb();
        for y in r.top..r.bottom {
            let row_off = (y as usize) * img_w;
            next_base[row_off + (r.left as usize)..row_off + (r.right as usize)].fill(hole_argb);
        }
        self.base_pixels = Arc::new(next_base);
        self.comp_dirty = true;
        true
    }

    fn load_surface_into_document(
        &mut self,
        hwnd: HWND,
        path: Option<PathBuf>,
        display_name: String,
        surface: io::PixelSurface,
        dirty: bool,
    ) {
        let (img_w, img_h, base_pixels) = surface_to_argb_vec(surface);
        self.source_path = path;
        self.file_name = display_name;
        self.img_w = img_w;
        self.img_h = img_h;
        self.base_pixels = Arc::new(base_pixels);
        self.comp_canvas = Canvas::empty();
        self.comp_dirty = true;
        self.annotations.clear();
        self.selection_rect = None;
        self.floating = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.selected_idx = None;
        self.active_text = None;
        self.crop = None;
        self.drag = DragOp::None;
        self.next_step_num = 1;
        self.fit_mode = true;
        self.show_welcome = false;
        self.started_blank = false;
        self.dirty_since_save = dirty;
        self.recompute_layout();
        ipc::trim_process_working_set();
        unsafe {
            let title = to_wide(&format!("Easilith — Редактор: {}", self.file_name));
            let _ = SetWindowTextW(hwnd, PCWSTR(title.as_ptr()));
        }
    }

    #[inline]
    fn is_blank_untouched(&self) -> bool {
        self.show_welcome
            || (self.started_blank
                && self.source_path.is_none()
                && !self.dirty_since_save
                && self.annotations.is_empty()
                && self.floating.is_none()
                && self.active_text.is_none()
                && self.undo_stack.is_empty())
    }

    fn insert_surface_as_floating(&mut self, hwnd: HWND, surface: io::PixelSurface) {
        if self.is_blank_untouched() {
            self.load_surface_into_document(hwnd, None, "Буфер обмена".into(), surface, true);
            self.set_status(hwnd, "Вставлено из буфера обмена", true);
            return;
        }
        self.commit_active_text(false);
        self.exit_crop_mode();
        self.drag = DragOp::None;
        self.selection_rect = None;
        self.selected_idx = None;
        self.commit_floating_layer();
        self.push_undo_snapshot();

        let (pw, ph, pixels) = surface_to_argb_vec(surface);
        // Center pasted fragment inside currently visible viewport region in image space.
        let vcx = (self.viewport_rect.left + self.viewport_rect.right) / 2;
        let vcy = (self.viewport_rect.top + self.viewport_rect.bottom) / 2;
        let (ix_f, iy_f) = self.view_to_img_unclamped(vcx, vcy);
        let cx = (ix_f.round() as i32).clamp(0, self.img_w);
        let cy = (iy_f.round() as i32).clamp(0, self.img_h);
        let left = cx - pw / 2;
        let top = cy - ph / 2;

        self.floating = Some(FloatingLayer {
            pixels: Arc::new(pixels),
            orig_w: pw,
            orig_h: ph,
            dest_rect: RECT {
                left,
                top,
                right: left + pw,
                bottom: top + ph,
            },
        });
        self.tool = Tool::Cutout;
        self.comp_dirty = true;
        self.recompute_layout();
        self.set_status(
            hwnd,
            format!("Вставлен слой {} × {} px · Enter — применить", pw, ph),
            true,
        );
    }

    fn action_paste_from_clipboard(&mut self, hwnd: HWND) {
        let Some(surf) = io::read_surface_from_clipboard() else {
            self.set_status(hwnd, "В буфере обмена нет изображения", false);
            return;
        };
        self.insert_surface_as_floating(hwnd, surf);
    }

    fn enter_crop_mode(&mut self) {
        self.commit_active_text(false);
        self.commit_floating_layer();
        self.selection_rect = None;
        self.selected_idx = None;
        self.drag = DragOp::None;
        self.crop = Some(CropSession {
            rect: RECT {
                left: 0,
                top: 0,
                right: self.img_w.max(1),
                bottom: self.img_h.max(1),
            },
        });
        self.recompute_layout();
    }

    fn exit_crop_mode(&mut self) {
        if self.crop.take().is_some() {
            self.drag = DragOp::None;
            self.recompute_layout();
        }
    }

    fn toggle_crop_mode(&mut self) {
        if self.crop.is_some() {
            self.exit_crop_mode();
        } else {
            self.enter_crop_mode();
        }
    }

    fn reset_crop_rect(&mut self) {
        if let Some(ref mut crop) = self.crop {
            crop.rect = RECT {
                left: 0,
                top: 0,
                right: self.img_w.max(1),
                bottom: self.img_h.max(1),
            };
        }
    }

    fn crop_is_subframe(&self) -> bool {
        let Some(ref crop) = self.crop else {
            return false;
        };
        let r = clamp_crop_rect(crop.rect, self.img_w, self.img_h);
        r.left > 0 || r.top > 0 || r.right < self.img_w || r.bottom < self.img_h
    }

    fn apply_crop(&mut self, hwnd: HWND) -> bool {
        let Some(crop) = self.crop.take() else {
            return false;
        };
        self.drag = DragOp::None;

        let r = clamp_crop_rect(crop.rect, self.img_w, self.img_h);
        let cw = r.right - r.left;
        let ch = r.bottom - r.top;
        if cw < 4 || ch < 4 {
            self.recompute_layout();
            self.set_status(hwnd, "Слишком маленькая область обрезки", false);
            return false;
        }
        if r.left == 0 && r.top == 0 && cw == self.img_w && ch == self.img_h {
            self.recompute_layout();
            self.set_status(hwnd, "Кадр остался без изменений", true);
            return false;
        }

        self.push_undo_snapshot();

        let src_w = self.img_w as usize;
        let dst_w = cw as usize;
        let dst_h = ch as usize;
        let mut next_pixels = Vec::with_capacity(dst_w.saturating_mul(dst_h));
        let x0 = r.left as usize;
        let y0 = r.top as usize;
        for row in 0..dst_h {
            let off = (y0 + row) * src_w + x0;
            next_pixels.extend_from_slice(&self.base_pixels[off..off + dst_w]);
        }

        crop_annotations_in_place(&mut self.annotations, r.left, r.top, cw, ch);

        self.img_w = cw;
        self.img_h = ch;
        self.base_pixels = Arc::new(next_pixels);
        self.comp_canvas = Canvas::empty();
        self.comp_dirty = true;
        self.selected_idx = None;
        self.fit_mode = true;
        self.recompute_next_step_num();
        self.recompute_layout();
        ipc::trim_process_working_set();
        self.set_status(hwnd, format!("Обрезано до {} × {} px", cw, ch), true);
        true
    }

    fn delete_selected(&mut self) -> bool {
        if self.floating.is_some() {
            self.push_undo_snapshot();
            self.floating = None;
            self.comp_dirty = true;
            self.recompute_layout();
            return true;
        }
        if self.selection_rect.is_some() {
            let ok = self.delete_selection_area();
            if ok {
                self.recompute_layout();
            }
            return ok;
        }
        if let Some(idx) = self.selected_idx.take() {
            if idx < self.annotations.len() {
                self.push_undo_snapshot();
                self.annotations.remove(idx);
                self.recompute_next_step_num();
                self.comp_dirty = true;
                return true;
            }
        }
        false
    }

    fn recompute_next_step_num(&mut self) {
        let max_num = self
            .annotations
            .iter()
            .filter_map(|a| match a {
                Annotation::Step { number, .. } => Some(*number),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        self.next_step_num = max_num.saturating_add(1).max(1);
    }

    fn commit_active_text(&mut self, select_after: bool) {
        let Some(draft) = self.active_text.take() else {
            return;
        };
        let trimmed = draft.text.trim();
        if let Some(edit_idx) = draft.editing_index {
            if edit_idx < self.annotations.len() {
                if trimmed.is_empty() {
                    if let Some(orig) = draft.original_backup {
                        self.annotations[edit_idx] = orig;
                    }
                    self.push_undo_snapshot();
                    self.annotations.remove(edit_idx);
                    self.selected_idx = None;
                } else {
                    if let Some(orig) = draft.original_backup {
                        self.annotations[edit_idx] = orig;
                    }
                    self.push_undo_snapshot();
                    self.annotations[edit_idx] = Annotation::Text {
                        x: draft.x,
                        y: draft.y,
                        text: trimmed.to_string(),
                        color: draft.color,
                        size_idx: draft.size_idx,
                        cached_rect: RECT::default(),
                    };
                    if select_after {
                        self.selected_idx = Some(edit_idx);
                    }
                }
                self.comp_dirty = true;
            }
        } else if !trimmed.is_empty() {
            self.push_undo_snapshot();
            self.annotations.push(Annotation::Text {
                x: draft.x,
                y: draft.y,
                text: trimmed.to_string(),
                color: draft.color,
                size_idx: draft.size_idx,
                cached_rect: RECT::default(),
            });
            if select_after {
                self.selected_idx = Some(self.annotations.len() - 1);
            }
            self.comp_dirty = true;
        }
    }

    fn cancel_active_text(&mut self) {
        if let Some(draft) = self.active_text.take() {
            if let (Some(idx), Some(orig)) = (draft.editing_index, draft.original_backup) {
                if idx < self.annotations.len() {
                    self.annotations[idx] = orig;
                }
            }
            self.comp_dirty = true;
        }
    }

    fn set_status(&mut self, hwnd: HWND, msg: impl Into<String>, is_ok: bool) {
        self.status_message = Some((msg.into(), is_ok));
        unsafe {
            let _ = KillTimer(hwnd, STATUS_TIMER_ID);
            let _ = SetTimer(hwnd, STATUS_TIMER_ID, STATUS_TOAST_MS, None);
        }
    }

    fn compute_fit_zoom(&self) -> f32 {
        let pad_v = self.s(14);
        let avail_w = (self.viewport_rect.right - self.viewport_rect.left - pad_v * 2).max(16);
        let avail_h = (self.viewport_rect.bottom - self.viewport_rect.top - pad_v * 2).max(16);
        let zx = avail_w as f32 / (self.img_w.max(1) as f32);
        let zy = avail_h as f32 / (self.img_h.max(1) as f32);
        zx.min(zy).min(2.5).max(0.05)
    }

    fn clamp_pan(&mut self) {
        let vw = (self.viewport_rect.right - self.viewport_rect.left) as f32;
        let vh = (self.viewport_rect.bottom - self.viewport_rect.top) as f32;
        let dw = (self.img_w.max(1) as f32) * self.zoom;
        let dh = (self.img_h.max(1) as f32) * self.zoom;
        let margin_x = 48.0_f32.min(dw * 0.5).max(16.0);
        let margin_y = 48.0_f32.min(dh * 0.5).max(16.0);
        let min_x = (-dw + margin_x).min(vw - margin_x);
        let max_x = (vw - margin_x).max(min_x);
        let min_y = (-dh + margin_y).min(vh - margin_y);
        let max_y = (vh - margin_y).max(min_y);
        self.pan_x = self.pan_x.clamp(min_x, max_x);
        self.pan_y = self.pan_y.clamp(min_y, max_y);
    }

    fn update_fit_rect(&mut self) {
        let disp_w = ((self.img_w.max(1) as f32) * self.zoom).round().max(1.0) as i32;
        let disp_h = ((self.img_h.max(1) as f32) * self.zoom).round().max(1.0) as i32;
        let l = self.viewport_rect.left + self.pan_x.round() as i32;
        let t = self.viewport_rect.top + self.pan_y.round() as i32;
        self.fit_rect = RECT {
            left: l,
            top: t,
            right: l + disp_w,
            bottom: t + disp_h,
        };
    }

    fn zoom_at_point(&mut self, cx: i32, cy: i32, new_zoom: f32) {
        let clamped = new_zoom.clamp(0.10, 8.0);
        let vx = cx.clamp(self.viewport_rect.left, self.viewport_rect.right);
        let vy = cy.clamp(self.viewport_rect.top, self.viewport_rect.bottom);
        let ix = ((vx - self.viewport_rect.left) as f32 - self.pan_x) / self.zoom.max(0.01);
        let iy = ((vy - self.viewport_rect.top) as f32 - self.pan_y) / self.zoom.max(0.01);
        self.fit_mode = false;
        self.zoom = clamped;
        self.pan_x = (vx - self.viewport_rect.left) as f32 - ix * self.zoom;
        self.pan_y = (vy - self.viewport_rect.top) as f32 - iy * self.zoom;
        self.clamp_pan();
        self.update_fit_rect();
    }

    fn reset_zoom_fit(&mut self) {
        self.fit_mode = true;
        self.recompute_layout();
    }

    fn recompute_layout(&mut self) {
        let w = self.client_w.max(1);
        let h = self.client_h.max(1);
        let header_h = self.s(HEADER_TOTAL_DP);
        let row1_h = self.s(HEADER_ROW1_DP);
        let status_h = self.s(STATUS_BAR_DP);

        self.toolbar.buttons.clear();
        self.toolbar.header_rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: header_h,
        };
        self.toolbar.status_rect = RECT {
            left: 0,
            top: (h - status_h).max(header_h),
            right: w,
            bottom: h,
        };

        // Row 1: 11 Tools + Crop tile on the left; Open / Paste / Undo / Redo / Del / Copy / Save / SaveAs on the right.
        let pad_x = self.s(12);
        let btn_h = self.s(28);
        let btn_w = self.s(28);
        let gap = self.s(4);
        let row1_y = (row1_h - btn_h) / 2;

        let mut x = pad_x;
        for tool in Tool::ALL {
            let r = RECT {
                left: x,
                top: row1_y,
                right: x + btn_w,
                bottom: row1_y + btn_h,
            };
            self.toolbar.buttons.push((r, ToolbarHit::Tool(tool)));
            x += btn_w + gap;
        }

        self.toolbar.crop_sep_x = x + self.s(2);
        let crop_x = self.toolbar.crop_sep_x + self.s(7);
        self.toolbar.buttons.push((
            RECT {
                left: crop_x,
                top: row1_y,
                right: crop_x + btn_w,
                bottom: row1_y + btn_h,
            },
            ToolbarHit::CropToggle,
        ));

        // Right-aligned action controls on Row 1.
        let save_w = self.s(86);
        let save_as_w = self.s(74);
        let copy_w = self.s(86);
        let icon_w = self.s(28);
        let mut rx = w - pad_x;

        let save_as_rect = RECT {
            left: rx - save_as_w,
            top: row1_y,
            right: rx,
            bottom: row1_y + btn_h,
        };
        self.toolbar.buttons.push((save_as_rect, ToolbarHit::SaveAs));
        rx = save_as_rect.left - gap;

        let save_rect = RECT {
            left: rx - save_w,
            top: row1_y,
            right: rx,
            bottom: row1_y + btn_h,
        };
        self.toolbar.buttons.push((save_rect, ToolbarHit::Save));
        rx = save_rect.left - gap;

        let copy_rect = RECT {
            left: rx - copy_w,
            top: row1_y,
            right: rx,
            bottom: row1_y + btn_h,
        };
        self.toolbar.buttons.push((copy_rect, ToolbarHit::Copy));
        rx = copy_rect.left - self.s(10);

        let del_rect = RECT {
            left: rx - icon_w,
            top: row1_y,
            right: rx,
            bottom: row1_y + btn_h,
        };
        self.toolbar.buttons.push((del_rect, ToolbarHit::Delete));
        rx = del_rect.left - gap;

        let redo_rect = RECT {
            left: rx - icon_w,
            top: row1_y,
            right: rx,
            bottom: row1_y + btn_h,
        };
        self.toolbar.buttons.push((redo_rect, ToolbarHit::Redo));
        rx = redo_rect.left - gap;

        let undo_rect = RECT {
            left: rx - icon_w,
            top: row1_y,
            right: rx,
            bottom: row1_y + btn_h,
        };
        self.toolbar.buttons.push((undo_rect, ToolbarHit::Undo));
        rx = undo_rect.left - self.s(3);
        self.toolbar.file_sep_x = rx;
        rx -= self.s(7);

        let paste_rect = RECT {
            left: rx - icon_w,
            top: row1_y,
            right: rx,
            bottom: row1_y + btn_h,
        };
        self.toolbar
            .buttons
            .push((paste_rect, ToolbarHit::PasteClipboard));
        rx = paste_rect.left - gap;

        let open_rect = RECT {
            left: rx - icon_w,
            top: row1_y,
            right: rx,
            bottom: row1_y + btn_h,
        };
        self.toolbar.buttons.push((open_rect, ToolbarHit::OpenFile));

        // Row 2: Contextual Crop controls OR Color swatches + Size presets + Cutout options.
        let row2_top = row1_h;
        let row2_h = self.s(HEADER_ROW2_DP);
        self.toolbar.cut_sep_x = 0;
        self.toolbar.cut_label_rect = RECT::default();
        if self.crop.is_some() {
            let act_h = self.s(24);
            let act_y = row2_top + (row2_h - act_h) / 2;
            let info_w = self.s(170);
            self.toolbar.crop_info_rect = RECT {
                left: pad_x,
                top: row2_top,
                right: pad_x + info_w,
                bottom: header_h,
            };
            let mut bx = self.toolbar.crop_info_rect.right + self.s(8);

            let apply_w = self.s(96);
            self.toolbar.buttons.push((
                RECT {
                    left: bx,
                    top: act_y,
                    right: bx + apply_w,
                    bottom: act_y + act_h,
                },
                ToolbarHit::CropApply,
            ));
            bx += apply_w + self.s(6);

            let reset_w = self.s(86);
            self.toolbar.buttons.push((
                RECT {
                    left: bx,
                    top: act_y,
                    right: bx + reset_w,
                    bottom: act_y + act_h,
                },
                ToolbarHit::CropReset,
            ));
            bx += reset_w + self.s(6);

            let cancel_w = self.s(76);
            self.toolbar.buttons.push((
                RECT {
                    left: bx,
                    top: act_y,
                    right: bx + cancel_w,
                    bottom: act_y + act_h,
                },
                ToolbarHit::CropCancel,
            ));
        } else {
            self.toolbar.crop_info_rect = RECT::default();
            let swatch_sz = self.s(22);
            let swatch_y = row2_top + (row2_h - swatch_sz) / 2;
            let mut cx = pad_x + self.s(44);
            for idx in 0..PALETTE.len() {
                let r = RECT {
                    left: cx,
                    top: swatch_y,
                    right: cx + swatch_sz,
                    bottom: swatch_y + swatch_sz,
                };
                self.toolbar.buttons.push((r, ToolbarHit::Color(idx)));
                cx += swatch_sz + self.s(5);
            }

            cx += self.s(62);
            let sz_w = self.s(24);
            let sz_h = self.s(22);
            let sz_y = row2_top + (row2_h - sz_h) / 2;
            for idx in 0..3 {
                let r = RECT {
                    left: cx,
                    top: sz_y,
                    right: cx + sz_w,
                    bottom: sz_y + sz_h,
                };
                self.toolbar.buttons.push((r, ToolbarHit::Size(idx)));
                cx += sz_w + self.s(4);
            }

            if self.tool == Tool::Cutout
                || self.selection_rect.is_some()
                || self.floating.is_some()
            {
                self.toolbar.cut_sep_x = cx + self.s(6);
                let mut fx = self.toolbar.cut_sep_x + self.s(10);
                let lbl_w = self.s(76);
                self.toolbar.cut_label_rect = RECT {
                    left: fx,
                    top: row2_top,
                    right: fx + lbl_w,
                    bottom: header_h,
                };
                fx += lbl_w + self.s(4);

                let act_h = self.s(22);
                let act_y = row2_top + (row2_h - act_h) / 2;
                let transp_w = self.s(86);
                let color_w = self.s(80);
                self.toolbar.buttons.push((
                    RECT {
                        left: fx,
                        top: act_y,
                        right: fx + transp_w,
                        bottom: act_y + act_h,
                    },
                    ToolbarHit::CutTransparentMode,
                ));
                fx += transp_w + self.s(3);
                self.toolbar.buttons.push((
                    RECT {
                        left: fx,
                        top: act_y,
                        right: fx + color_w,
                        bottom: act_y + act_h,
                    },
                    ToolbarHit::CutColorMode,
                ));
                fx += color_w + self.s(8);

                if self.selection_rect.is_some() && self.floating.is_none() {
                    let lift_w = self.s(102);
                    if fx + lift_w <= w - pad_x {
                        self.toolbar.buttons.push((
                            RECT {
                                left: fx,
                                top: act_y,
                                right: fx + lift_w,
                                bottom: act_y + act_h,
                            },
                            ToolbarHit::CutLiftSelection,
                        ));
                    }
                } else if self.floating.is_some() {
                    let commit_w = self.s(88);
                    if fx + commit_w <= w - pad_x {
                        self.toolbar.buttons.push((
                            RECT {
                                left: fx,
                                top: act_y,
                                right: fx + commit_w,
                                bottom: act_y + act_h,
                            },
                            ToolbarHit::FloatingCommit,
                        ));
                    }
                }
            }
        }

        // Viewport & zoom/pan fit rectangle.
        self.viewport_rect = RECT {
            left: 0,
            top: header_h,
            right: w,
            bottom: self.toolbar.status_rect.top,
        };

        // Status bar zoom pill (clickable Fit/100% toggle).
        let st_top = self.toolbar.status_rect.top;
        let st_bot = self.toolbar.status_rect.bottom;
        let z_pill_w = self.s(88);
        let z_pill_h = self.s(18);
        let z_pill_x = ((w * 11) / 20 - z_pill_w).max(self.s(260));
        let z_pill_y = st_top + ((st_bot - st_top - z_pill_h) / 2).max(1);
        self.toolbar.zoom_badge_rect = RECT {
            left: z_pill_x,
            top: z_pill_y,
            right: z_pill_x + z_pill_w,
            bottom: z_pill_y + z_pill_h,
        };
        self.toolbar
            .buttons
            .push((self.toolbar.zoom_badge_rect, ToolbarHit::ZoomReset));

        // Welcome quick action buttons if empty starter canvas.
        self.toolbar.welcome_card_rect = None;
        if self.show_welcome {
            let vw = (self.viewport_rect.right - self.viewport_rect.left).max(100);
            let vh = (self.viewport_rect.bottom - self.viewport_rect.top).max(100);
            let cw = self.s(420).min(vw - self.s(32));
            let ch = self.s(176).min(vh - self.s(32));
            let cl = self.viewport_rect.left + (vw - cw) / 2;
            let ct = self.viewport_rect.top + (vh - ch) / 2;
            let card = RECT {
                left: cl,
                top: ct,
                right: cl + cw,
                bottom: ct + ch,
            };
            self.toolbar.welcome_card_rect = Some(card);
            let wb_h = self.s(30);
            let wb_y = card.bottom - self.s(18) - wb_h;
            let wb_gap = self.s(8);
            let bw_open = self.s(118);
            let bw_paste = self.s(126);
            let bw_blank = self.s(118);
            let total_bw = bw_open + bw_paste + bw_blank + wb_gap * 2;
            let mut bx = cl + (cw - total_bw) / 2;
            self.toolbar.buttons.push((
                RECT {
                    left: bx,
                    top: wb_y,
                    right: bx + bw_open,
                    bottom: wb_y + wb_h,
                },
                ToolbarHit::WelcomeOpen,
            ));
            bx += bw_open + wb_gap;
            self.toolbar.buttons.push((
                RECT {
                    left: bx,
                    top: wb_y,
                    right: bx + bw_paste,
                    bottom: wb_y + wb_h,
                },
                ToolbarHit::WelcomePaste,
            ));
            bx += bw_paste + wb_gap;
            self.toolbar.buttons.push((
                RECT {
                    left: bx,
                    top: wb_y,
                    right: bx + bw_blank,
                    bottom: wb_y + wb_h,
                },
                ToolbarHit::WelcomeBlank,
            ));
        }

        if self.fit_mode {
            self.zoom = self.compute_fit_zoom();
            let vw = (self.viewport_rect.right - self.viewport_rect.left) as f32;
            let vh = (self.viewport_rect.bottom - self.viewport_rect.top) as f32;
            let disp_w = (self.img_w.max(1) as f32) * self.zoom;
            let disp_h = (self.img_h.max(1) as f32) * self.zoom;
            self.pan_x = (vw - disp_w) * 0.5;
            self.pan_y = (vh - disp_h) * 0.5;
        } else {
            self.clamp_pan();
        }
        self.update_fit_rect();
    }

    #[inline]
    fn view_to_img(&self, vx: i32, vy: i32) -> (f32, f32) {
        let ix = ((vx - self.fit_rect.left) as f32 / self.zoom).clamp(0.0, self.img_w as f32);
        let iy = ((vy - self.fit_rect.top) as f32 / self.zoom).clamp(0.0, self.img_h as f32);
        (ix, iy)
    }

    #[inline]
    fn view_to_img_unclamped(&self, vx: i32, vy: i32) -> (f32, f32) {
        let ix = (vx - self.fit_rect.left) as f32 / self.zoom.max(0.01);
        let iy = (vy - self.fit_rect.top) as f32 / self.zoom.max(0.01);
        (ix, iy)
    }

    #[inline]
    fn img_to_view(&self, ix: f32, iy: f32) -> (f32, f32) {
        (
            self.fit_rect.left as f32 + ix * self.zoom,
            self.fit_rect.top as f32 + iy * self.zoom,
        )
    }

    #[inline]
    fn img_rect_to_view(&self, r: RECT) -> RECT {
        let (l, t) = self.img_to_view(r.left as f32, r.top as f32);
        let (ri, b) = self.img_to_view(r.right as f32, r.bottom as f32);
        RECT {
            left: l.round() as i32,
            top: t.round() as i32,
            right: ri.round() as i32,
            bottom: b.round() as i32,
        }
    }

    unsafe fn ensure_backbuffer(&mut self, hdc: HDC, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if !self.bb_dc.0.is_null() && self.bb_w == w && self.bb_h == h && !self.bb_bits.is_null() {
            return true;
        }
        self.destroy_backbuffer();

        let dc = CreateCompatibleDC(hdc);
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
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(bmp) = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0)
        else {
            let _ = DeleteDC(dc);
            return false;
        };
        if bmp.0.is_null() || bits.is_null() {
            if !bmp.0.is_null() {
                let _ = DeleteObject(bmp);
            }
            let _ = DeleteDC(dc);
            return false;
        }
        let old = SelectObject(dc, bmp);
        let _ = SetBkMode(dc, TRANSPARENT);
        self.bb_dc = dc;
        self.bb_bmp = bmp;
        self.bb_old = old;
        self.bb_bits = bits.cast::<u32>();
        self.bb_w = w;
        self.bb_h = h;
        true
    }

    unsafe fn destroy_backbuffer(&mut self) {
        if !self.bb_dc.0.is_null() {
            if !self.bb_old.0.is_null() {
                SelectObject(self.bb_dc, self.bb_old);
                self.bb_old = HGDIOBJ::default();
            }
            if !self.bb_bmp.0.is_null() {
                let _ = DeleteObject(self.bb_bmp);
                self.bb_bmp = HBITMAP::default();
            }
            let _ = DeleteDC(self.bb_dc);
            self.bb_dc = HDC::default();
        }
        self.bb_bits = std::ptr::null_mut();
        self.bb_w = 0;
        self.bb_h = 0;
    }

    #[inline]
    fn needs_composite(&self, include_live_draft: bool) -> bool {
        self.floating.is_some()
            || !self.annotations.is_empty()
            || (include_live_draft
                && (matches!(self.drag, DragOp::Drawing { .. }) || self.active_text.is_some()))
    }

    /// Rebuilds the 1:1 image-space composited buffer (`comp_canvas`) with floating layer +
    /// all committed annotations + optional live drawing draft / text caret.
    unsafe fn rebuild_composite(&mut self, include_live_draft: bool) {
        if !self.needs_composite(include_live_draft) {
            let had_pixels = !self.comp_canvas.pixels.is_empty();
            self.comp_canvas = Canvas::empty();
            self.comp_dirty = false;
            if had_pixels {
                ipc::trim_process_working_set();
            }
            return;
        }
        let total = (self.img_w as usize).saturating_mul(self.img_h as usize);
        if self.comp_canvas.width != self.img_w
            || self.comp_canvas.height != self.img_h
            || self.comp_canvas.pixels.len() != total
        {
            self.comp_canvas.width = self.img_w;
            self.comp_canvas.height = self.img_h;
            self.comp_canvas.pixels = (*self.base_pixels).clone();
        } else {
            self.comp_canvas.pixels.copy_from_slice(&self.base_pixels);
        }

        // Composite floating layer above base pixels (before annotations).
        if let Some(ref layer) = self.floating {
            composite_floating_layer(&mut self.comp_canvas.pixels, self.img_w, self.img_h, layer);
        }

        // Pass 1: Vector shapes & mosaic blur.
        let editing_idx = if include_live_draft {
            self.active_text.as_ref().and_then(|d| d.editing_index)
        } else {
            None
        };
        for (idx, ann) in self.annotations.iter().enumerate() {
            if editing_idx == Some(idx) {
                continue;
            }
            rasterize_annotation_shapes(&mut self.comp_canvas, ann);
        }
        if include_live_draft {
            if let DragOp::Drawing { ref draft, .. } = self.drag {
                rasterize_annotation_shapes(&mut self.comp_canvas, draft);
            }
        }

        // Check if we need GDI ClearType text pass (for Text or Step annotations).
        let has_gdi_items = self
            .annotations
            .iter()
            .any(|a| matches!(a, Annotation::Text { .. } | Annotation::Step { .. }))
            || (include_live_draft && self.active_text.is_some());

        if !has_gdi_items {
            self.comp_dirty = false;
            return;
        }

        // Pass 2: 1:1 temporary DIBSection for crisp ClearType Text & Step labels.
        let mem_dc = CreateCompatibleDC(HDC::default());
        if mem_dc.0.is_null() {
            self.comp_dirty = false;
            return;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.img_w,
                biHeight: -self.img_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            HANDLE::default(),
            0,
        ) else {
            let _ = DeleteDC(mem_dc);
            self.comp_dirty = false;
            return;
        };
        if dib.0.is_null() || bits_ptr.is_null() {
            if !dib.0.is_null() {
                let _ = DeleteObject(dib);
            }
            let _ = DeleteDC(mem_dc);
            self.comp_dirty = false;
            return;
        }
        let old_obj = SelectObject(mem_dc, dib);
        let _ = SetBkMode(mem_dc, TRANSPARENT);

        let mut text_draws: Vec<(RECT, String, COLORREF, HFONT)> = Vec::new();
        for (idx, ann) in self.annotations.iter_mut().enumerate() {
            if editing_idx == Some(idx) {
                continue;
            }
            if let Annotation::Text {
                x,
                y,
                text,
                color: col,
                size_idx,
                cached_rect,
            } = ann
            {
                let font = self.fonts.img_text[(*size_idx).min(2)];
                let rect = measure_text_pill_rect_1x(mem_dc, font, *x, *y, text);
                *cached_rect = rect;
                self.comp_canvas.draw_rounded_box(
                    rect,
                    5.0,
                    color(18, 18, 22),
                    Some((color(68, 68, 76), 1.0)),
                );
                text_draws.push((rect, text.clone(), *col, font));
            }
        }
        if include_live_draft {
            if let Some(ref draft) = self.active_text {
                let font = self.fonts.img_text[draft.size_idx.min(2)];
                let display = format!("{}|", draft.text);
                let rect = measure_text_pill_rect_1x(mem_dc, font, draft.x, draft.y, &display);
                self.comp_canvas.draw_rounded_box(
                    rect,
                    5.0,
                    color(18, 18, 22),
                    Some((COL_ACCENT, 1.5)),
                );
                text_draws.push((rect, display, draft.color, font));
            }
        }

        let bits_u32 = bits_ptr.cast::<u32>();
        std::ptr::copy_nonoverlapping(self.comp_canvas.pixels.as_ptr(), bits_u32, total);

        for (rect, text, col, font) in text_draws {
            draw_text_line(
                mem_dc,
                font,
                col,
                RECT {
                    left: rect.left + 8,
                    top: rect.top,
                    right: rect.right - 8,
                    bottom: rect.bottom,
                },
                &text,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        for ann in &self.annotations {
            if let Annotation::Step {
                cx,
                cy,
                number,
                radius,
                ..
            } = ann
            {
                let font_idx = if *radius <= STEP_RADII[0] {
                    0
                } else if *radius <= STEP_RADII[1] {
                    1
                } else {
                    2
                };
                let r = *radius;
                let num_str = number.to_string();
                draw_text_line(
                    mem_dc,
                    self.fonts.img_step[font_idx],
                    color(255, 255, 255),
                    RECT {
                        left: cx - r,
                        top: cy - r,
                        right: cx + r,
                        bottom: cy + r,
                    },
                    &num_str,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
        }

        let _ = GdiFlush();
        let gdi_slice = std::slice::from_raw_parts(bits_u32, total);
        for (dst, &gdi_px) in self.comp_canvas.pixels.iter_mut().zip(gdi_slice.iter()) {
            if (gdi_px & 0x00FF_FFFF) != (*dst & 0x00FF_FFFF) {
                *dst = gdi_px | 0xFF00_0000;
            }
        }

        SelectObject(mem_dc, old_obj);
        let _ = DeleteObject(dib);
        let _ = DeleteDC(mem_dc);
        self.comp_dirty = false;
    }

    /// Produces a flattened `PixelSurface`, preserving alpha (`Bgra32`) whenever any pixel
    /// is translucent/transparent, or compact `Bgr24` when fully opaque.
    unsafe fn render_flattened_surface(&mut self) -> io::PixelSurface {
        self.commit_active_text(false);
        self.commit_floating_layer();
        self.rebuild_composite(false);
        let src_pixels: &[u32] =
            if self.needs_composite(false) && !self.comp_canvas.pixels.is_empty() {
                &self.comp_canvas.pixels
            } else {
                &self.base_pixels
            };
        let has_alpha = src_pixels.iter().any(|&px| (px >> 24) < 255);
        if has_alpha {
            let mut bgra = Vec::with_capacity(src_pixels.len() * 4);
            for &px in src_pixels {
                bgra.push((px & 0xFF) as u8);
                bgra.push(((px >> 8) & 0xFF) as u8);
                bgra.push(((px >> 16) & 0xFF) as u8);
                bgra.push(((px >> 24) & 0xFF) as u8);
            }
            io::PixelSurface {
                width: self.img_w as u32,
                height: self.img_h as u32,
                pixels: io::PixelBuffer::Bgra32(bgra),
            }
        } else {
            let mut bgr = Vec::with_capacity(src_pixels.len() * 3);
            for &px in src_pixels {
                bgr.push((px & 0xFF) as u8);
                bgr.push(((px >> 8) & 0xFF) as u8);
                bgr.push(((px >> 16) & 0xFF) as u8);
            }
            io::PixelSurface {
                width: self.img_w as u32,
                height: self.img_h as u32,
                pixels: io::PixelBuffer::Bgr24(bgr),
            }
        }
    }

    unsafe fn action_copy_to_clipboard(&mut self, hwnd: HWND) {
        if self.crop.is_some() {
            if self.crop_is_subframe() {
                let _ = self.apply_crop(hwnd);
            } else {
                self.exit_crop_mode();
            }
        }
        let surface = if let Some(ref layer) = self.floating {
            render_floating_surface(layer)
        } else if let Some(sel) = self.selection_rect {
            self.rebuild_composite(false);
            let src_pixels: &[u32] =
                if self.needs_composite(false) && !self.comp_canvas.pixels.is_empty() {
                    &self.comp_canvas.pixels
                } else {
                    &self.base_pixels
                };
            extract_rect_surface(src_pixels, self.img_w, self.img_h, sel)
                .unwrap_or_else(|| self.render_flattened_surface())
        } else {
            self.render_flattened_surface()
        };
        let copied = io::copy_surface_to_clipboard(&surface, None, None);
        drop(surface);
        ipc::trim_process_working_set();
        if copied {
            let msg = if self.floating.is_some() {
                "Слой скопирован в буфер обмена"
            } else if self.selection_rect.is_some() {
                "Фрагмент скопирован в буфер обмена"
            } else {
                "Скопировано в буфер обмена"
            };
            self.set_status(hwnd, msg, true);
        } else {
            self.set_status(hwnd, "Не удалось скопировать в буфер обмена", false);
        }
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn action_cut_to_clipboard(&mut self, hwnd: HWND) {
        if self.crop.is_some() {
            self.exit_crop_mode();
        }
        self.commit_active_text(false);
        if let Some(layer) = self.floating.take() {
            let surface = render_floating_surface(&layer);
            let copied = io::copy_surface_to_clipboard(&surface, None, None);
            drop(surface);
            self.floating = Some(layer);
            self.push_undo_snapshot();
            self.floating = None;
            self.comp_dirty = true;
            self.recompute_layout();
            ipc::trim_process_working_set();
            self.set_status(
                hwnd,
                if copied {
                    "Вырезано в буфер обмена"
                } else {
                    "Слой удалён (буфер недоступен)"
                },
                copied,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }
        if let Some(sel) = self.selection_rect {
            self.rebuild_composite(false);
            let src_pixels: &[u32] =
                if self.needs_composite(false) && !self.comp_canvas.pixels.is_empty() {
                    &self.comp_canvas.pixels
                } else {
                    &self.base_pixels
                };
            if let Some(surface) = extract_rect_surface(src_pixels, self.img_w, self.img_h, sel) {
                let copied = io::copy_surface_to_clipboard(&surface, None, None);
                drop(surface);
                let _ = self.delete_selection_area();
                self.recompute_layout();
                ipc::trim_process_working_set();
                self.set_status(
                    hwnd,
                    if copied {
                        "Фрагмент вырезан в буфер обмена"
                    } else {
                        "Не удалось скопировать при вырезании"
                    },
                    copied,
                );
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
    }

    unsafe fn action_save_overwrite(&mut self, hwnd: HWND) -> DeferredModalAction {
        let Some(target) = self.source_path.clone() else {
            return DeferredModalAction::SaveAs;
        };
        if !io::is_allowed_screenshot_extension(&target) {
            self.set_status(
                hwnd,
                "Выберите формат PNG, WebP или JPEG для сохранения",
                true,
            );
            return DeferredModalAction::SaveAs;
        }
        let fmt = io::format_from_path(&target, self.cfg.image_editor_default_format);
        self.action_save_to_path(hwnd, target, fmt);
        DeferredModalAction::None
    }

    unsafe fn action_save_to_path(
        &mut self,
        hwnd: HWND,
        target: PathBuf,
        fmt: ScreenshotFormat,
    ) {
        if self.crop.is_some() {
            if self.crop_is_subframe() {
                let _ = self.apply_crop(hwnd);
            } else {
                self.exit_crop_mode();
            }
        }
        let mut surface = self.render_flattened_surface();
        let quality = self.cfg.screenshots_quality.clamp(50, 100);
        let Some(bytes) = io::encode_surface(&mut surface, fmt, quality) else {
            drop(surface);
            ipc::trim_process_working_set();
            self.set_status(hwnd, "Ошибка кодирования изображения", false);
            let _ = InvalidateRect(hwnd, None, false);
            return;
        };

        let preencoded_png = if fmt == ScreenshotFormat::Png {
            Some(bytes.as_slice())
        } else {
            None
        };
        let _ = io::copy_surface_to_clipboard(&surface, None, preencoded_png);
        drop(surface);

        match io::save_image_atomic(&target, &bytes) {
            Ok(()) => {
                self.source_path = Some(target.clone());
                self.file_name = target
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("image.png")
                    .to_string();
                self.dirty_since_save = false;
                let title = to_wide(&format!("Easilith — Редактор: {}", self.file_name));
                let _ = SetWindowTextW(hwnd, PCWSTR(title.as_ptr()));
                super::notify_screenshots_history_changed();
                self.set_status(hwnd, "Сохранено и скопировано в буфер", true);
            }
            Err(_) => {
                self.set_status(hwnd, "Не удалось сохранить файл на диск", false);
            }
        }
        drop(bytes);
        ipc::trim_process_working_set();
        let _ = InvalidateRect(hwnd, None, false);
    }

    fn hit_test_crop_handle(&self, vx: i32, vy: i32) -> Option<ResizeHandle> {
        let crop = self.crop.as_ref()?;
        let vr = self.img_rect_to_view(crop.rect);
        let tol = self.s(8);
        let mx = (vr.left + vr.right) / 2;
        let my = (vr.top + vr.bottom) / 2;
        let handles = [
            (vr.left, vr.top, ResizeHandle::NW),
            (vr.right, vr.top, ResizeHandle::NE),
            (vr.right, vr.bottom, ResizeHandle::SE),
            (vr.left, vr.bottom, ResizeHandle::SW),
            (mx, vr.top, ResizeHandle::N),
            (vr.right, my, ResizeHandle::E),
            (mx, vr.bottom, ResizeHandle::S),
            (vr.left, my, ResizeHandle::W),
        ];
        for (hx, hy, h) in handles {
            if (vx - hx).abs() <= tol && (vy - hy).abs() <= tol {
                return Some(h);
            }
        }
        None
    }

    fn hit_test_floating_handle(&self, vx: i32, vy: i32) -> Option<ResizeHandle> {
        let layer = self.floating.as_ref()?;
        let vr = self.img_rect_to_view(layer.dest_rect);
        let tol = self.s(8);
        let mx = (vr.left + vr.right) / 2;
        let my = (vr.top + vr.bottom) / 2;
        let handles = [
            (vr.left, vr.top, ResizeHandle::NW),
            (mx, vr.top, ResizeHandle::N),
            (vr.right, vr.top, ResizeHandle::NE),
            (vr.right, my, ResizeHandle::E),
            (vr.right, vr.bottom, ResizeHandle::SE),
            (mx, vr.bottom, ResizeHandle::S),
            (vr.left, vr.bottom, ResizeHandle::SW),
            (vr.left, my, ResizeHandle::W),
        ];
        for (hx, hy, h) in handles {
            if (vx - hx).abs() <= tol && (vy - hy).abs() <= tol {
                return Some(h);
            }
        }
        None
    }

    fn hit_test_floating_body(&self, vx: i32, vy: i32) -> bool {
        let Some(ref layer) = self.floating else {
            return false;
        };
        let vr = self.img_rect_to_view(layer.dest_rect);
        pt_in_rect(vr, vx, vy)
    }

    fn hit_test_selection_body(&self, vx: i32, vy: i32) -> bool {
        let Some(sel) = self.selection_rect else {
            return false;
        };
        let vr = self.img_rect_to_view(sel);
        pt_in_rect(vr, vx, vy)
    }

    fn hit_test_toolbar(&self, x: i32, y: i32) -> Option<ToolbarHit> {
        for &(r, hit) in &self.toolbar.buttons {
            if pt_in_rect(r, x, y) {
                return Some(hit);
            }
        }
        None
    }

    fn hit_test_selected_endpoint(&self, vx: i32, vy: i32) -> Option<EndpointHandle> {
        let idx = self.selected_idx?;
        let ann = self.annotations.get(idx)?;
        let (x0, y0, x1, y1) = match ann {
            Annotation::Arrow { x0, y0, x1, y1, .. }
            | Annotation::Line { x0, y0, x1, y1, .. } => (*x0, *y0, *x1, *y1),
            _ => return None,
        };
        let tol = self.sf(9.0);
        let (sx, sy) = self.img_to_view(x0, y0);
        let (ex, ey) = self.img_to_view(x1, y1);
        if ((vx as f32) - ex).hypot((vy as f32) - ey) <= tol {
            return Some(EndpointHandle::End);
        }
        if ((vx as f32) - sx).hypot((vy as f32) - sy) <= tol {
            return Some(EndpointHandle::Start);
        }
        None
    }

    fn hit_test_selected_rect_handle(&self, vx: i32, vy: i32) -> Option<ResizeHandle> {
        let idx = self.selected_idx?;
        let ann = self.annotations.get(idx)?;
        let img_rect = match ann {
            Annotation::Rect { rect, .. }
            | Annotation::Ellipse { rect, .. }
            | Annotation::Blur { rect, .. } => *rect,
            _ => return None,
        };
        let vr = self.img_rect_to_view(img_rect);
        let tol = self.s(7);
        let mx = (vr.left + vr.right) / 2;
        let my = (vr.top + vr.bottom) / 2;
        let handles = [
            (vr.left, vr.top, ResizeHandle::NW),
            (mx, vr.top, ResizeHandle::N),
            (vr.right, vr.top, ResizeHandle::NE),
            (vr.right, my, ResizeHandle::E),
            (vr.right, vr.bottom, ResizeHandle::SE),
            (mx, vr.bottom, ResizeHandle::S),
            (vr.left, vr.bottom, ResizeHandle::SW),
            (vr.left, my, ResizeHandle::W),
        ];
        for (hx, hy, h) in handles {
            if (vx - hx).abs() <= tol && (vy - hy).abs() <= tol {
                return Some(h);
            }
        }
        None
    }

    fn hit_test_annotation(&self, ix: f32, iy: f32) -> Option<usize> {
        let tol = (self.sf(9.0) / self.zoom).clamp(6.0, 22.0);
        for (idx, ann) in self.annotations.iter().enumerate().rev() {
            let hit = match ann {
                Annotation::Arrow {
                    x0,
                    y0,
                    x1,
                    y1,
                    thickness,
                    ..
                }
                | Annotation::Line {
                    x0,
                    y0,
                    x1,
                    y1,
                    thickness,
                    ..
                } => point_to_segment_dist(ix, iy, *x0, *y0, *x1, *y1) <= (*thickness * 0.5 + tol),
                Annotation::Rect { rect, .. } | Annotation::Blur { rect, .. } => {
                    let expand = tol.round() as i32;
                    let ix_i = ix.round() as i32;
                    let iy_i = iy.round() as i32;
                    ix_i >= rect.left - expand
                        && ix_i <= rect.right + expand
                        && iy_i >= rect.top - expand
                        && iy_i <= rect.bottom + expand
                }
                Annotation::Ellipse { rect, .. } => {
                    let rx = ((rect.right - rect.left) as f32 * 0.5).max(2.0);
                    let ry = ((rect.bottom - rect.top) as f32 * 0.5).max(2.0);
                    let cx = (rect.left + rect.right) as f32 * 0.5;
                    let cy = (rect.top + rect.bottom) as f32 * 0.5;
                    let nx = (ix - cx) / (rx + tol);
                    let ny = (iy - cy) / (ry + tol);
                    nx * nx + ny * ny <= 1.0
                }
                Annotation::Text { cached_rect, .. } => {
                    let ix_i = ix.round() as i32;
                    let iy_i = iy.round() as i32;
                    let pad = (tol * 0.5).round() as i32;
                    ix_i >= cached_rect.left - pad
                        && ix_i <= cached_rect.right + pad
                        && iy_i >= cached_rect.top - pad
                        && iy_i <= cached_rect.bottom + pad
                }
                Annotation::Step { cx, cy, radius, .. } => {
                    (ix - *cx as f32).hypot(iy - *cy as f32) <= (*radius as f32 + tol * 0.6)
                }
                Annotation::Pen {
                    points, thickness, ..
                }
                | Annotation::Highlighter {
                    points, thickness, ..
                } => {
                    let max_d = *thickness * 0.5 + tol;
                    if points.len() == 1 {
                        (ix - points[0].0).hypot(iy - points[0].1) <= max_d
                    } else {
                        points.windows(2).any(|seg| {
                            point_to_segment_dist(ix, iy, seg[0].0, seg[0].1, seg[1].0, seg[1].1)
                                <= max_d
                        })
                    }
                }
            };
            if hit {
                return Some(idx);
            }
        }
        None
    }

    fn paint(&mut self, screen_dc: HDC) {
        let w = self.client_w;
        let h = self.client_h;
        if w <= 0 || h <= 0 {
            return;
        }
        unsafe {
            if !self.ensure_backbuffer(screen_dc, w, h) {
                return;
            }
            if self.comp_dirty || matches!(self.drag, DragOp::Drawing { .. }) {
                self.rebuild_composite(true);
            }
        }

        self.ui_canvas.reset(w, h, color(20, 20, 24));

        let header_h = self.toolbar.header_rect.bottom;
        let row1_h = self.s(HEADER_ROW1_DP);
        let scale_f = self.dpi as f32 / 96.0;

        // 1. Viewport pass FIRST so zoomed canvas & gizmos are cleanly occluded by header/status chrome.
        let frame_rect = RECT {
            left: (self.fit_rect.left - 1).max(self.viewport_rect.left),
            top: (self.fit_rect.top - 1).max(self.viewport_rect.top),
            right: (self.fit_rect.right + 1).min(self.viewport_rect.right),
            bottom: (self.fit_rect.bottom + 1).min(self.viewport_rect.bottom),
        };
        if frame_rect.right > frame_rect.left && frame_rect.bottom > frame_rect.top {
            self.ui_canvas
                .draw_rounded_box(frame_rect, 0.0, color(14, 14, 18), Some((COL_CARD_BORDER, 1.0)));
        }

        let display_pixels: &[u32] =
            if self.needs_composite(true) && !self.comp_canvas.pixels.is_empty() {
                &self.comp_canvas.pixels
            } else {
                &self.base_pixels
            };
        blit_scaled_image(
            &mut self.ui_canvas,
            display_pixels,
            self.img_w,
            self.img_h,
            self.fit_rect,
            self.viewport_rect,
            self.show_checkerboard,
        );

        // Crop overlay OR cutout marquee / floating layer gizmo / selected annotation gizmo
        self.toolbar.crop_badge_rect = None;
        self.toolbar.crop_badge_text.clear();
        if let Some(ref crop) = self.crop {
            let cr_img = clamp_crop_rect(crop.rect, self.img_w, self.img_h);
            let crop_vr = RECT {
                left: self.img_to_view(cr_img.left as f32, cr_img.top as f32).0.round() as i32,
                top: self.img_to_view(cr_img.left as f32, cr_img.top as f32).1.round() as i32,
                right: self.img_to_view(cr_img.right as f32, cr_img.bottom as f32).0.round() as i32,
                bottom: self.img_to_view(cr_img.right as f32, cr_img.bottom as f32).1.round() as i32,
            };
            let clip_fit = RECT {
                left: self.fit_rect.left.max(self.viewport_rect.left),
                top: self.fit_rect.top.max(self.viewport_rect.top),
                right: self.fit_rect.right.min(self.viewport_rect.right),
                bottom: self.fit_rect.bottom.min(self.viewport_rect.bottom),
            };
            draw_crop_overlay(&mut self.ui_canvas, clip_fit, crop_vr, self.dpi);

            let cw = (cr_img.right - cr_img.left).max(1);
            let ch = (cr_img.bottom - cr_img.top).max(1);
            let badge_txt = format!("{} × {}", cw, ch);
            let badge_w = self.s(100);
            let badge_h = self.s(22);
            let gap_y = self.s(6);
            let bx = ((crop_vr.left + crop_vr.right) / 2 - badge_w / 2).clamp(
                self.viewport_rect.left + 4,
                (self.viewport_rect.right - badge_w - 4).max(self.viewport_rect.left + 4),
            );
            let by = if crop_vr.top - gap_y - badge_h >= self.viewport_rect.top + 4 {
                crop_vr.top - gap_y - badge_h
            } else {
                (crop_vr.top + self.s(8))
                    .min(self.viewport_rect.bottom - badge_h - 4)
                    .max(self.viewport_rect.top + 4)
            };
            let badge_r = RECT {
                left: bx,
                top: by,
                right: bx + badge_w,
                bottom: by + badge_h,
            };
            self.ui_canvas.draw_rounded_box(
                badge_r,
                self.sf(5.0),
                color(22, 22, 28),
                Some((color(92, 92, 108), self.sf(1.0).max(1.0))),
            );
            self.toolbar.crop_badge_rect = Some(badge_r);
            self.toolbar.crop_badge_text = badge_txt;
        } else {
            if let Some(sel) = self.selection_rect {
                let svr = self.img_rect_to_view(sel);
                draw_selection_marquee(&mut self.ui_canvas, svr, self.viewport_rect, self.dpi);
            }
            if let Some(ref layer) = self.floating {
                let lvr = self.img_rect_to_view(layer.dest_rect);
                draw_floating_gizmo(&mut self.ui_canvas, lvr, self.viewport_rect, self.dpi);
            }
            if let Some(sel_idx) = self.selected_idx {
                if let Some(ann) = self.annotations.get(sel_idx) {
                    draw_selection_gizmo(
                        &mut self.ui_canvas,
                        self.fit_rect,
                        self.zoom,
                        self.dpi,
                        ann,
                    );
                }
            }
        }

        // Welcome card overlay when launched onto a blank canvas
        if let Some(card) = self.toolbar.welcome_card_rect {
            self.ui_canvas.draw_rounded_box(
                card,
                self.sf(10.0),
                color(26, 26, 32),
                Some((COL_CARD_BORDER, self.sf(1.0).max(1.0))),
            );
        }

        // 2. Chrome pass (Header + Status bar backgrounds & dividers cover anything outside viewport)
        self.ui_canvas
            .draw_rounded_box(self.toolbar.header_rect, 0.0, COL_BG, None);
        self.ui_canvas.draw_hline(0, w, row1_h, color(42, 42, 48));
        self.ui_canvas.draw_hline(0, w, header_h - 1, COL_DIVIDER);

        self.ui_canvas
            .draw_rounded_box(self.toolbar.status_rect, 0.0, COL_BG, None);
        self.ui_canvas
            .draw_hline(0, w, self.toolbar.status_rect.top, COL_DIVIDER);

        for sep_x in [self.toolbar.crop_sep_x, self.toolbar.file_sep_x] {
            if sep_x > 0 {
                let sep_r = RECT {
                    left: sep_x,
                    top: self.s(8),
                    right: sep_x + 1,
                    bottom: row1_h - self.s(8),
                };
                self.ui_canvas
                    .draw_rounded_box(sep_r, 0.0, color(54, 54, 62), None);
            }
        }
        if self.toolbar.cut_sep_x > 0 {
            let sep_r = RECT {
                left: self.toolbar.cut_sep_x,
                top: row1_h + self.s(6),
                right: self.toolbar.cut_sep_x + 1,
                bottom: header_h - self.s(6),
            };
            self.ui_canvas
                .draw_rounded_box(sep_r, 0.0, color(54, 54, 62), None);
        }

        // Toolbar buttons (vectors & backgrounds)
        let radius = self.sf(5.0);
        let bw = self.sf(1.0).max(1.0);
        let can_undo = !self.undo_stack.is_empty();
        let can_redo = !self.redo_stack.is_empty();
        let can_del = (self.selected_idx.is_some()
            || self.floating.is_some()
            || self.selection_rect.is_some())
            && self.crop.is_none();
        let crop_active = self.crop.is_some();

        for &(rect, hit) in &self.toolbar.buttons {
            let hovered = self.hovered_btn == Some(hit);
            match hit {
                ToolbarHit::Tool(tool) => {
                    let active = !crop_active && self.tool == tool;
                    let fill = if active {
                        COL_PRIMARY_BG
                    } else if hovered {
                        COL_BTN_HOVER
                    } else {
                        COL_CARD
                    };
                    let border = if active {
                        COL_ACCENT
                    } else if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((border, bw)));
                    let icon_col = if active {
                        color(255, 255, 255)
                    } else if crop_active {
                        COL_TEXT_MUTED
                    } else {
                        COL_TEXT_PRIMARY
                    };
                    draw_tool_glyph(&mut self.ui_canvas, rect, tool, scale_f, icon_col);
                }
                ToolbarHit::CropToggle => {
                    let fill = if crop_active {
                        COL_PRIMARY_BG
                    } else if hovered {
                        COL_BTN_HOVER
                    } else {
                        COL_CARD
                    };
                    let border = if crop_active {
                        COL_ACCENT
                    } else if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((border, bw)));
                    let icon_cx = (rect.left + rect.right) as f32 * 0.5;
                    let icon_cy = (rect.top + rect.bottom) as f32 * 0.5;
                    let icon_col = if crop_active || hovered {
                        color(255, 255, 255)
                    } else {
                        COL_TEXT_PRIMARY
                    };
                    draw_crop_glyph(&mut self.ui_canvas, icon_cx, icon_cy, scale_f, icon_col);
                }
                ToolbarHit::CropApply
                | ToolbarHit::CutLiftSelection
                | ToolbarHit::FloatingCommit
                | ToolbarHit::WelcomePaste => {
                    let fill = if hovered {
                        COL_PRIMARY_HOVER
                    } else {
                        COL_PRIMARY_BG
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((COL_ACCENT, bw)));
                }
                ToolbarHit::CutTransparentMode => {
                    let active = self.cut_transparent;
                    let fill = if active {
                        COL_PRIMARY_BG
                    } else if hovered {
                        COL_BTN_HOVER
                    } else {
                        COL_CARD
                    };
                    let border = if active {
                        COL_ACCENT
                    } else if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((border, bw)));
                }
                ToolbarHit::CutColorMode => {
                    let active = !self.cut_transparent;
                    let fill = if active {
                        COL_PRIMARY_BG
                    } else if hovered {
                        COL_BTN_HOVER
                    } else {
                        COL_CARD
                    };
                    let border = if active {
                        COL_ACCENT
                    } else if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((border, bw)));
                }
                ToolbarHit::CropReset
                | ToolbarHit::CropCancel
                | ToolbarHit::Copy
                | ToolbarHit::SaveAs
                | ToolbarHit::WelcomeOpen
                | ToolbarHit::WelcomeBlank => {
                    let fill = if hovered { COL_BTN_HOVER } else { COL_BTN_BG };
                    let border = if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_BTN_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((border, bw)));
                }
                ToolbarHit::OpenFile => {
                    let fill = if hovered { COL_BTN_HOVER } else { COL_CARD };
                    let border = if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((border, bw)));
                    let cx = (rect.left + rect.right) as f32 * 0.5;
                    let cy = (rect.top + rect.bottom) as f32 * 0.5;
                    draw_icon_folder(&mut self.ui_canvas, cx, cy, scale_f * 0.9, COL_TEXT_PRIMARY);
                }
                ToolbarHit::PasteClipboard => {
                    let fill = if hovered { COL_BTN_HOVER } else { COL_CARD };
                    let border = if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((border, bw)));
                    draw_paste_glyph(&mut self.ui_canvas, rect, scale_f, COL_TEXT_PRIMARY);
                }
                ToolbarHit::Color(idx) => {
                    let col = PALETTE[idx];
                    let active = self.color_idx == idx;
                    let cx = (rect.left + rect.right) as f32 * 0.5;
                    let cy = (rect.top + rect.bottom) as f32 * 0.5;
                    let r_outer = self.sf(9.0);
                    let r_inner = self.sf(6.5);
                    if active {
                        self.ui_canvas
                            .draw_circle(cx, cy, r_outer + self.sf(1.4), color(255, 255, 255));
                        self.ui_canvas.draw_circle(cx, cy, r_outer - 0.3, COL_BG);
                    } else if hovered {
                        self.ui_canvas
                            .draw_circle(cx, cy, r_outer, COL_BTN_BORDER_HOVER);
                    }
                    self.ui_canvas.draw_circle(cx, cy, r_inner + 0.6, color(72, 72, 80));
                    self.ui_canvas.draw_circle(cx, cy, r_inner, col);
                }
                ToolbarHit::Size(idx) => {
                    let active = self.size_idx == idx;
                    let fill = if active {
                        COL_PRIMARY_BG
                    } else if hovered {
                        COL_BTN_HOVER
                    } else {
                        COL_CARD
                    };
                    let border = if active {
                        COL_ACCENT
                    } else if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, self.sf(4.0), fill, Some((border, bw)));
                    let cx = (rect.left + rect.right) as f32 * 0.5;
                    let cy = (rect.top + rect.bottom) as f32 * 0.5;
                    let dot_r = self.sf(match idx {
                        0 => 2.2,
                        1 => 3.8,
                        _ => 5.6,
                    });
                    self.ui_canvas.draw_circle(
                        cx,
                        cy,
                        dot_r,
                        if active {
                            color(255, 255, 255)
                        } else {
                            COL_TEXT_PRIMARY
                        },
                    );
                }
                ToolbarHit::Undo => {
                    let fill = if hovered && can_undo {
                        COL_BTN_HOVER
                    } else {
                        COL_CARD
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((COL_CARD_BORDER, bw)));
                    draw_history_glyph(
                        &mut self.ui_canvas,
                        rect,
                        true,
                        scale_f,
                        if can_undo {
                            COL_TEXT_PRIMARY
                        } else {
                            COL_TEXT_DIM
                        },
                    );
                }
                ToolbarHit::Redo => {
                    let fill = if hovered && can_redo {
                        COL_BTN_HOVER
                    } else {
                        COL_CARD
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((COL_CARD_BORDER, bw)));
                    draw_history_glyph(
                        &mut self.ui_canvas,
                        rect,
                        false,
                        scale_f,
                        if can_redo {
                            COL_TEXT_PRIMARY
                        } else {
                            COL_TEXT_DIM
                        },
                    );
                }
                ToolbarHit::Delete => {
                    let fill = if hovered && can_del {
                        color(140, 42, 46)
                    } else {
                        COL_CARD
                    };
                    let border = if hovered && can_del {
                        color(220, 82, 86)
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((border, bw)));
                    draw_delete_glyph(
                        &mut self.ui_canvas,
                        rect,
                        scale_f,
                        if can_del {
                            color(248, 120, 120)
                        } else {
                            COL_TEXT_DIM
                        },
                    );
                }
                ToolbarHit::Save => {
                    let fill = if hovered {
                        COL_PRIMARY_HOVER
                    } else {
                        COL_PRIMARY_BG
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((COL_ACCENT, bw)));
                }
                ToolbarHit::ZoomReset => {
                    let fill = if hovered { COL_BTN_HOVER } else { COL_CARD };
                    let border = if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, self.sf(4.0), fill, Some((border, bw)));
                }
            }
        }

        // Copy `ui_canvas` into DIB backbuffer and render ClearType labels.
        unsafe {
            let total = (w as usize).saturating_mul(h as usize);
            if total == self.ui_canvas.pixels.len() && !self.bb_bits.is_null() {
                std::ptr::copy_nonoverlapping(self.ui_canvas.pixels.as_ptr(), self.bb_bits, total);
            }

            let mem_dc = self.bb_dc;
            let pad_x = self.s(12);

            if let Some(badge_r) = self.toolbar.crop_badge_rect {
                draw_text_line(
                    mem_dc,
                    self.fonts.small,
                    color(255, 255, 255),
                    badge_r,
                    &self.toolbar.crop_badge_text,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }

            if let Some(card) = self.toolbar.welcome_card_rect {
                draw_text_line(
                    mem_dc,
                    self.fonts.ui_bold,
                    COL_TEXT_PRIMARY,
                    RECT {
                        left: card.left + self.s(16),
                        top: card.top + self.s(18),
                        right: card.right - self.s(16),
                        bottom: card.top + self.s(44),
                    },
                    "Редактор изображений Easilith",
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                draw_text_line(
                    mem_dc,
                    self.fonts.small,
                    COL_TEXT_SECONDARY,
                    RECT {
                        left: card.left + self.s(16),
                        top: card.top + self.s(48),
                        right: card.right - self.s(16),
                        bottom: card.top + self.s(94),
                    },
                    "Перетащите файл сюда, нажмите Ctrl+V или начните рисовать на холсте",
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }

            if let Some(ref crop) = self.crop {
                let cr = clamp_crop_rect(crop.rect, self.img_w, self.img_h);
                let info_txt = format!(
                    "Область: {} × {} px",
                    (cr.right - cr.left).max(1),
                    (cr.bottom - cr.top).max(1)
                );
                draw_text_line(
                    mem_dc,
                    self.fonts.small,
                    COL_TEXT_PRIMARY,
                    self.toolbar.crop_info_rect,
                    &info_txt,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                let crop_controls_right = self
                    .toolbar
                    .buttons
                    .iter()
                    .filter(|(_, hit)| {
                        matches!(
                            hit,
                            ToolbarHit::CropApply | ToolbarHit::CropReset | ToolbarHit::CropCancel
                        )
                    })
                    .map(|(r, _)| r.right)
                    .max()
                    .unwrap_or(self.toolbar.crop_info_rect.right);
                let hint_left = crop_controls_right + self.s(12);
                if hint_left < w - pad_x {
                    draw_text_line(
                        mem_dc,
                        self.fonts.small,
                        COL_TEXT_SECONDARY,
                        RECT {
                            left: hint_left,
                            top: row1_h,
                            right: w - pad_x,
                            bottom: header_h,
                        },
                        "Shift — квадрат 1:1 · Enter — применить · Esc — отмена",
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
            } else {
                let row2_rect = RECT {
                    left: pad_x,
                    top: row1_h,
                    right: pad_x + self.s(44),
                    bottom: header_h,
                };
                draw_text_line(
                    mem_dc,
                    self.fonts.small,
                    COL_TEXT_MUTED,
                    row2_rect,
                    "Цвет",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                let size_label_x = pad_x
                    + self.s(46)
                    + (self.s(22) + self.s(5)) * (PALETTE.len() as i32)
                    + self.s(10);
                draw_text_line(
                    mem_dc,
                    self.fonts.small,
                    COL_TEXT_MUTED,
                    RECT {
                        left: size_label_x,
                        top: row1_h,
                        right: size_label_x + self.s(54),
                        bottom: header_h,
                    },
                    "Размер",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                if self.toolbar.cut_label_rect.right > self.toolbar.cut_label_rect.left {
                    draw_text_line(
                        mem_dc,
                        self.fonts.small,
                        COL_TEXT_MUTED,
                        self.toolbar.cut_label_rect,
                        "Фон выреза:",
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }

                // Contextual hint on the right side of Row 2 computed directly from rightmost Row 2 control
                let row2_controls_right = self
                    .toolbar
                    .buttons
                    .iter()
                    .filter(|(_, hit)| {
                        matches!(
                            hit,
                            ToolbarHit::Color(_)
                                | ToolbarHit::Size(_)
                                | ToolbarHit::CutTransparentMode
                                | ToolbarHit::CutColorMode
                                | ToolbarHit::CutLiftSelection
                                | ToolbarHit::FloatingCommit
                        )
                    })
                    .map(|(r, _)| r.right)
                    .max()
                    .unwrap_or(size_label_x + self.s(56));
                let min_hint_x = row2_controls_right + self.s(14);
                if min_hint_x < w - self.s(120) {
                    let ctx_text = if self.active_text.is_some() {
                        "Ввод текста · Enter — применить · Esc — отмена".to_string()
                    } else if let Some(ref layer) = self.floating {
                        let lw = (layer.dest_rect.right - layer.dest_rect.left).abs();
                        let lh = (layer.dest_rect.bottom - layer.dest_rect.top).abs();
                        format!(
                            "Слой {}×{} · Shift — пропорции · Enter — применить",
                            lw, lh
                        )
                    } else if let Some(sel) = self.selection_rect {
                        let sw = (sel.right - sel.left).abs();
                        let sh = (sel.bottom - sel.top).abs();
                        format!("Фрагмент {}×{} · тяните или Ctrl+X/C · Del — очистить", sw, sh)
                    } else if let Some(idx) = self.selected_idx {
                        let kind = self
                            .annotations
                            .get(idx)
                            .map(|a| a.type_label())
                            .unwrap_or("Элемент");
                        if matches!(self.annotations.get(idx), Some(Annotation::Text { .. })) {
                            format!("Выбран: {} · 2×клик — правка · Del — удалить", kind)
                        } else {
                            format!("Выбран: {} · тяните за маркеры · Del — удалить", kind)
                        }
                    } else {
                        format!("{} · C — обрезка · Пробел+ЛКМ — рука", self.tool.display_name())
                    };
                    draw_text_line(
                        mem_dc,
                        self.fonts.small,
                        COL_TEXT_SECONDARY,
                        RECT {
                            left: min_hint_x,
                            top: row1_h,
                            right: w - pad_x,
                            bottom: header_h,
                        },
                        &ctx_text,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
            }

            // Text labels for buttons
            for &(rect, hit) in &self.toolbar.buttons {
                match hit {
                    ToolbarHit::Tool(Tool::Text) => {
                        let col = if !crop_active && self.tool == Tool::Text {
                            color(255, 255, 255)
                        } else if crop_active {
                            COL_TEXT_MUTED
                        } else {
                            COL_TEXT_PRIMARY
                        };
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui_bold,
                            col,
                            rect,
                            "T",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::Tool(Tool::Step) => {
                        let col = if !crop_active && self.tool == Tool::Step {
                            color(255, 255, 255)
                        } else if crop_active {
                            COL_TEXT_MUTED
                        } else {
                            COL_TEXT_PRIMARY
                        };
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui_bold,
                            col,
                            rect,
                            "1",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::CropApply => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui_bold,
                            color(255, 255, 255),
                            rect,
                            "Применить",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::CropReset => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            "Весь кадр",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::CropCancel => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            "Отмена",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::CutTransparentMode => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            if self.cut_transparent {
                                color(255, 255, 255)
                            } else {
                                COL_TEXT_PRIMARY
                            },
                            rect,
                            "Прозрачный",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::CutColorMode => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            if !self.cut_transparent {
                                color(255, 255, 255)
                            } else {
                                COL_TEXT_PRIMARY
                            },
                            rect,
                            "Цвет",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::CutLiftSelection => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            color(255, 255, 255),
                            rect,
                            "Вырезать слой",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::FloatingCommit => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            color(255, 255, 255),
                            rect,
                            "Применить",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::Copy => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui,
                            COL_TEXT_PRIMARY,
                            rect,
                            "Копировать",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::Save => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui_bold,
                            color(255, 255, 255),
                            rect,
                            "Сохранить",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::SaveAs => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui,
                            COL_TEXT_PRIMARY,
                            rect,
                            "Как…",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::ZoomReset => {
                        let pct = (self.zoom * 100.0).round() as i32;
                        let z_label = if self.fit_mode {
                            format!("Впис. {}%", pct)
                        } else {
                            format!("{}%", pct)
                        };
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            &z_label,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::WelcomeOpen => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            "Открыть файл…",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::WelcomePaste => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            color(255, 255, 255),
                            rect,
                            "Из буфера (Ctrl+V)",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::WelcomeBlank => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            "Чистый холст",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    _ => {}
                }
            }

            // Status bar text
            let st_rect = self.toolbar.status_rect;
            let dirty_dot = if self.dirty_since_save { " •" } else { "" };
            let left_info = format!(
                "{}{}  ·  {} × {} px",
                self.file_name, dirty_dot, self.img_w, self.img_h,
            );
            draw_text_line(
                mem_dc,
                self.fonts.small,
                COL_TEXT_MUTED,
                RECT {
                    left: pad_x,
                    top: st_rect.top,
                    right: (self.toolbar.zoom_badge_rect.left - self.s(8)).max(pad_x),
                    bottom: st_rect.bottom,
                },
                &left_info,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            let right_msg_left = self.toolbar.zoom_badge_rect.right + self.s(10);
            if right_msg_left < w - pad_x {
                if let Some((ref msg, is_ok)) = self.status_message {
                    draw_text_line(
                        mem_dc,
                        self.fonts.small,
                        if is_ok {
                            COL_SUCCESS_TEXT
                        } else {
                            color(244, 118, 118)
                        },
                        RECT {
                            left: right_msg_left,
                            top: st_rect.top,
                            right: w - pad_x,
                            bottom: st_rect.bottom,
                        },
                        msg,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                } else {
                    draw_text_line(
                        mem_dc,
                        self.fonts.small,
                        COL_TEXT_DIM,
                        RECT {
                            left: right_msg_left,
                            top: st_rect.top,
                            right: w - pad_x,
                            bottom: st_rect.bottom,
                        },
                        "Колесо — зум · Пробел+ЛКМ — рука · Ctrl+V/X/C/S",
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
            }

            let _ = GdiFlush();
            let _ = BitBlt(screen_dc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        }
    }
}

fn draw_selection_gizmo(
    canvas: &mut Canvas,
    fit_rect: RECT,
    zoom: f32,
    dpi: i32,
    ann: &Annotation,
) {
    let scale_i = |dp: i32| (dp * dpi + 48) / 96;
    let scale_f = |dp: f32| dp * (dpi as f32) / 96.0;
    let img_to_view = |ix: f32, iy: f32| -> (f32, f32) {
        (
            fit_rect.left as f32 + ix * zoom,
            fit_rect.top as f32 + iy * zoom,
        )
    };
    let img_rect_to_view = |r: RECT| -> RECT {
        RECT {
            left: (fit_rect.left as f32 + r.left as f32 * zoom).round() as i32,
            top: (fit_rect.top as f32 + r.top as f32 * zoom).round() as i32,
            right: (fit_rect.left as f32 + r.right as f32 * zoom).round() as i32,
            bottom: (fit_rect.top as f32 + r.bottom as f32 * zoom).round() as i32,
        }
    };

    let handle_r = scale_f(5.0);
    let sq_half = scale_i(4);
    match ann {
        Annotation::Arrow { x0, y0, x1, y1, .. } | Annotation::Line { x0, y0, x1, y1, .. } => {
            let (sx, sy) = img_to_view(*x0, *y0);
            let (ex, ey) = img_to_view(*x1, *y1);
            draw_dashed_segment(canvas, sx, sy, ex, ey, COL_ACCENT);
            for (hx, hy) in [(sx, sy), (ex, ey)] {
                canvas.draw_circle(hx, hy, handle_r + scale_f(1.2), COL_ACCENT);
                canvas.draw_circle(hx, hy, handle_r - scale_f(0.5), color(255, 255, 255));
            }
        }
        Annotation::Rect { rect, .. }
        | Annotation::Ellipse { rect, .. }
        | Annotation::Blur { rect, .. } => {
            let vr = img_rect_to_view(*rect);
            draw_dashed_rect(canvas, vr, COL_ACCENT);
            let mx = (vr.left + vr.right) / 2;
            let my = (vr.top + vr.bottom) / 2;
            for (hx, hy) in [
                (vr.left, vr.top),
                (mx, vr.top),
                (vr.right, vr.top),
                (vr.right, my),
                (vr.right, vr.bottom),
                (mx, vr.bottom),
                (vr.left, vr.bottom),
                (vr.left, my),
            ] {
                let hr = RECT {
                    left: hx - sq_half,
                    top: hy - sq_half,
                    right: hx + sq_half + 1,
                    bottom: hy + sq_half + 1,
                };
                canvas.draw_rounded_box(
                    hr,
                    1.5,
                    color(255, 255, 255),
                    Some((COL_ACCENT, scale_f(1.4))),
                );
            }
        }
        _ => {
            let vr = img_rect_to_view(ann.bounding_rect());
            draw_dashed_rect(canvas, vr, COL_ACCENT);
        }
    }
}

impl Drop for EditorState {
    fn drop(&mut self) {
        unsafe {
            self.destroy_backbuffer();
            for hicon in self.owned_icons.drain(..) {
                if !hicon.0.is_null() {
                    let _ = DestroyIcon(hicon);
                }
            }
        }
    }
}

fn create_blank_surface() -> io::PixelSurface {
    let total = (DEFAULT_BLANK_W as usize)
        .saturating_mul(DEFAULT_BLANK_H as usize)
        .saturating_mul(4);
    io::PixelSurface {
        width: DEFAULT_BLANK_W,
        height: DEFAULT_BLANK_H,
        pixels: io::PixelBuffer::Bgra32(vec![0u8; total]),
    }
}

fn filename_or_default(path: &std::path::Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("image.png")
        .to_string()
}

unsafe fn execute_deferred_modal(hwnd: HWND, action: DeferredModalAction) {
    match action {
        DeferredModalAction::None => {}
        DeferredModalAction::Destroy => {
            let _ = DestroyWindow(hwnd);
        }
        DeferredModalAction::OpenFile => {
            let Some(picked) = crate::image_viewer::pick_image_file_dialog(hwnd) else {
                return;
            };
            let loaded = io::load_editor_surface(&picked);
            let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
            if !ptr_now.is_null() {
                let st = &mut *ptr_now;
                if let Some(surface) = loaded {
                    let name = filename_or_default(&picked);
                    st.load_surface_into_document(hwnd, Some(picked), name, surface, false);
                    st.set_status(hwnd, "Изображение загружено", true);
                } else {
                    st.set_status(hwnd, "Не удалось загрузить выбранный файл", false);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        DeferredModalAction::SaveAs => {
            let (stem, default_fmt) = {
                let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const EditorState;
                if ptr_now.is_null() {
                    return;
                }
                let st = &*ptr_now;
                let stem = st
                    .source_path
                    .as_ref()
                    .and_then(|p| p.file_stem())
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("easilith_edit")
                    .to_string();
                let fmt = st
                    .source_path
                    .as_ref()
                    .map(|p| io::format_from_path(p, st.cfg.image_editor_default_format))
                    .unwrap_or(st.cfg.image_editor_default_format);
                (stem, fmt)
            };
            let Some((target, fmt)) = io::pick_save_image_dialog(hwnd, &stem, default_fmt) else {
                return;
            };
            let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
            if !ptr_now.is_null() {
                let st = &mut *ptr_now;
                st.action_save_to_path(hwnd, target, fmt);
            }
        }
    }
}

fn run_editor_window(path: Option<PathBuf>, cfg: AppConfig) {
    let (resolved_path, display_name, surface, show_welcome) = if let Some(p) = path {
        let Some(surf) = io::load_editor_surface(&p) else {
            return;
        };
        let name = filename_or_default(&p);
        (Some(p), name, surf, false)
    } else {
        match cfg.image_editor_launch_mode {
            ImageEditorLaunchMode::ClipboardOrBlank => {
                if let Some(surf) = io::read_surface_from_clipboard() {
                    (None, "Буфер обмена".to_string(), surf, false)
                } else {
                    (None, "Новый холст".to_string(), create_blank_surface(), true)
                }
            }
            ImageEditorLaunchMode::FileDialog => {
                if let Some(picked) = crate::image_viewer::pick_image_file_dialog(HWND::default()) {
                    if let Some(surf) = io::load_editor_surface(&picked) {
                        let name = filename_or_default(&picked);
                        (Some(picked), name, surf, false)
                    } else {
                        (None, "Новый холст".to_string(), create_blank_surface(), true)
                    }
                } else {
                    (None, "Новый холст".to_string(), create_blank_surface(), true)
                }
            }
            ImageEditorLaunchMode::Blank => {
                (None, "Новый холст".to_string(), create_blank_surface(), true)
            }
        }
    };

    unsafe {
        let hinst = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(editor_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: EDITOR_CLASS,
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
                    bottom: 1040,
                },
                96,
            ));

        let scale_dp = |dp: i32| (dp * mon_dpi + 48) / 96;
        let work_w = (work.right - work.left).max(640);
        let work_h = (work.bottom - work.top).max(480);

        let chrome_h = scale_dp(HEADER_TOTAL_DP + STATUS_BAR_DP + 32);
        let chrome_w = scale_dp(32);
        let max_cw = ((work_w as f32) * 0.86) as i32;
        let min_cw = scale_dp(MIN_WIN_W_DP).min(max_cw);
        let max_ch = ((work_h as f32) * 0.86) as i32;
        let min_ch = scale_dp(MIN_WIN_H_DP).min(max_ch);
        let desired_client_w = (surface.width as i32 + chrome_w).clamp(min_cw, max_cw);
        let desired_client_h = (surface.height as i32 + chrome_h).clamp(min_ch, max_ch);

        let mut win_rect = RECT {
            left: 0,
            top: 0,
            right: desired_client_w,
            bottom: desired_client_h,
        };
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        let ex_style = WS_EX_APPWINDOW;
        let _ = AdjustWindowRectExForDpi(&mut win_rect, style, false, ex_style, mon_dpi as u32);
        let win_w = (win_rect.right - win_rect.left).min(work_w - scale_dp(24));
        let win_h = (win_rect.bottom - win_rect.top).min(work_h - scale_dp(24));
        let win_x = work.left + (work_w - win_w) / 2;
        let win_y = work.top + (work_h - win_h) / 2;

        let mut state = Box::new(EditorState::new(
            resolved_path,
            display_name,
            cfg,
            surface,
            mon_dpi,
            show_welcome,
        ));
        let title_wide = to_wide(&format!("Easilith — Редактор: {}", state.file_name));

        let (big_icon, big_owned) = load_app_hicon(hinst, 32);
        let (small_icon, small_owned) = load_app_hicon(hinst, 16);
        if !big_icon.0.is_null() && big_owned {
            state.owned_icons.push(big_icon);
        }
        if !small_icon.0.is_null() && small_owned {
            state.owned_icons.push(small_icon);
        }

        // Keep `state` owned by this stack frame so WM_NCDESTROY never double-frees if
        // CreateWindowExW fails after WM_NCCREATE.
        let state_ptr: *mut EditorState = &mut *state;
        let hwnd = match CreateWindowExW(
            ex_style,
            EDITOR_CLASS,
            PCWSTR(title_wide.as_ptr()),
            style,
            win_x,
            win_y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinst,
            Some(state_ptr.cast()),
        ) {
            Ok(h) if !h.0.is_null() => h,
            _ => return,
        };

        DragAcceptFiles(hwnd.0, 1);
        apply_dark_dwm_frame_colors(hwnd, COL_BG, COL_CARD_BORDER);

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

        bring_editor_to_front(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub(crate) unsafe fn bring_editor_to_front(hwnd: HWND) {
    if IsIconic(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_RESTORE);
    } else if !IsWindowVisible(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
    }
    let _ = SetWindowPos(
        hwnd,
        HWND_TOP,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
    );
    if SetForegroundWindow(hwnd).as_bool() {
        return;
    }

    let fg = GetForegroundWindow();
    let cur_tid = GetCurrentThreadId();
    let fg_tid = if !fg.0.is_null() {
        GetWindowThreadProcessId(fg, None)
    } else {
        0
    };
    let target_tid = GetWindowThreadProcessId(hwnd, None);

    let attach_fg = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;
    let attach_target = target_tid != 0
        && target_tid != cur_tid
        && target_tid != fg_tid
        && AttachThreadInput(target_tid, cur_tid, 1) != 0;

    let was_topmost = (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & (WS_EX_TOPMOST.0 as isize)) != 0;
    if !was_topmost {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetWindowPos(
            hwnd,
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
    }
    let _ = BringWindowToTop(hwnd.0);
    let _ = SetForegroundWindow(hwnd);

    if attach_target {
        let _ = AttachThreadInput(target_tid, cur_tid, 0);
    }
    if attach_fg {
        let _ = AttachThreadInput(fg_tid, cur_tid, 0);
    }
}

unsafe extern "system" fn editor_wnd_proc(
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

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),

        WM_GETMINMAXINFO => {
            let st = &*ptr;
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            mmi.ptMinTrackSize.x = st.s(MIN_WIN_W_DP);
            mmi.ptMinTrackSize.y = st.s(MIN_WIN_H_DP);
            LRESULT(0)
        }

        WM_DPICHANGED => {
            let suggested = *(lparam.0 as *const RECT);
            {
                let st = &mut *ptr;
                let new_dpi = ((wparam.0 & 0xFFFF) as i32).max(96);
                st.dpi = new_dpi;
                st.fonts = EditorFonts::new(new_dpi);
            }
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
            if !ptr_now.is_null() {
                let st = &mut *ptr_now;
                let mut cr = RECT::default();
                let _ = GetClientRect(hwnd, &mut cr);
                st.client_w = cr.right - cr.left;
                st.client_h = cr.bottom - cr.top;
                st.recompute_layout();
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_SIZE => {
            let st = &mut *ptr;
            st.dpi = (GetDpiForWindow(hwnd) as i32).max(96);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            st.client_w = cr.right - cr.left;
            st.client_h = cr.bottom - cr.top;
            st.recompute_layout();
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }

        WM_PAINT => {
            let st = &mut *ptr;
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.0.is_null() {
                if st.client_w <= 0 || st.client_h <= 0 {
                    let mut cr = RECT::default();
                    let _ = GetClientRect(hwnd, &mut cr);
                    st.client_w = cr.right - cr.left;
                    st.client_h = cr.bottom - cr.top;
                    st.recompute_layout();
                }
                st.paint(hdc);
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }

        WM_TIMER => {
            if wparam.0 == STATUS_TIMER_ID {
                let _ = KillTimer(hwnd, STATUS_TIMER_ID);
                (*ptr).status_message = None;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_DROPFILES_MSG => {
            let hdrop = wparam.0;
            let path = read_dropped_image_path(hdrop);
            if let Some(p) = path {
                if let Some(surface) = io::load_editor_surface(&p) {
                    let st = &mut *ptr;
                    if is_vk_down(VK_SHIFT.0) && !st.show_welcome {
                        st.insert_surface_as_floating(hwnd, surface);
                    } else {
                        let name = filename_or_default(&p);
                        st.load_surface_into_document(hwnd, Some(p), name, surface, false);
                        st.set_status(hwnd, "Изображение загружено", true);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                } else {
                    (*ptr).set_status(hwnd, "Формат перетащенного файла не поддерживается", false);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }

        WM_MOUSEWHEEL => {
            let st = &mut *ptr;
            let delta_raw = ((wparam.0 >> 16) & 0xFFFF) as i16;
            if delta_raw != 0 {
                let mut pt = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                let _ = ScreenToClient(hwnd, &mut pt);
                let (zx, zy) = if pt_in_rect(st.viewport_rect, pt.x, pt.y) {
                    (pt.x, pt.y)
                } else {
                    (
                        (st.viewport_rect.left + st.viewport_rect.right) / 2,
                        (st.viewport_rect.top + st.viewport_rect.bottom) / 2,
                    )
                };
                let steps = (delta_raw as f32) / 120.0;
                let factor = 1.15_f32.powf(steps);
                st.zoom_at_point(zx, zy, st.zoom * factor);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_MBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let cap = {
                let st = &mut *ptr;
                st.mouse_x = x;
                st.mouse_y = y;
                if pt_in_rect(st.viewport_rect, x, y) {
                    st.drag = DragOp::Pan {
                        last_x: x,
                        last_y: y,
                    };
                    true
                } else {
                    false
                }
            };
            if cap {
                SetCapture(hwnd);
            }
            LRESULT(0)
        }

        WM_MBUTTONUP => {
            let st = &mut *ptr;
            if matches!(st.drag, DragOp::Pan { .. }) {
                st.drag = DragOp::None;
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }

        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let st = &*ptr;
                let cursor_id = if st.hovered_btn.is_some() {
                    IDC_HAND
                } else if (st.space_down && pt_in_rect(st.viewport_rect, st.mouse_x, st.mouse_y))
                    || matches!(st.drag, DragOp::Pan { .. })
                {
                    IDC_SIZEALL
                } else if let Some(ref crop) = st.crop {
                    if let Some(h) = st.hit_test_crop_handle(st.mouse_x, st.mouse_y) {
                        match h {
                            ResizeHandle::NW | ResizeHandle::SE => IDC_SIZENWSE,
                            ResizeHandle::NE | ResizeHandle::SW => IDC_SIZENESW,
                            ResizeHandle::N | ResizeHandle::S => IDC_SIZENS,
                            ResizeHandle::E | ResizeHandle::W => IDC_SIZEWE,
                        }
                    } else {
                        let crop_vr = st.img_rect_to_view(crop.rect);
                        if pt_in_rect(crop_vr, st.mouse_x, st.mouse_y) && st.crop_is_subframe() {
                            IDC_SIZEALL
                        } else if pt_in_rect(st.viewport_rect, st.mouse_x, st.mouse_y) {
                            IDC_CROSS
                        } else {
                            IDC_ARROW
                        }
                    }
                } else if let Some(h) = st.hit_test_floating_handle(st.mouse_x, st.mouse_y) {
                    match h {
                        ResizeHandle::NW | ResizeHandle::SE => IDC_SIZENWSE,
                        ResizeHandle::NE | ResizeHandle::SW => IDC_SIZENESW,
                        ResizeHandle::N | ResizeHandle::S => IDC_SIZENS,
                        ResizeHandle::E | ResizeHandle::W => IDC_SIZEWE,
                    }
                } else if st.hit_test_floating_body(st.mouse_x, st.mouse_y) {
                    IDC_SIZEALL
                } else if pt_in_rect(st.fit_rect, st.mouse_x, st.mouse_y) {
                    if let Some(h) = st.hit_test_selected_rect_handle(st.mouse_x, st.mouse_y) {
                        match h {
                            ResizeHandle::NW | ResizeHandle::SE => IDC_SIZENWSE,
                            ResizeHandle::NE | ResizeHandle::SW => IDC_SIZENESW,
                            ResizeHandle::N | ResizeHandle::S => IDC_SIZENS,
                            ResizeHandle::E | ResizeHandle::W => IDC_SIZEWE,
                        }
                    } else if st
                        .hit_test_selected_endpoint(st.mouse_x, st.mouse_y)
                        .is_some()
                    {
                        IDC_SIZEALL
                    } else {
                        match st.tool {
                            Tool::Select => {
                                let (ix, iy) = st.view_to_img(st.mouse_x, st.mouse_y);
                                if st.hit_test_annotation(ix, iy).is_some() {
                                    IDC_SIZEALL
                                } else {
                                    IDC_ARROW
                                }
                            }
                            Tool::Cutout => {
                                if st.hit_test_selection_body(st.mouse_x, st.mouse_y) {
                                    IDC_SIZEALL
                                } else {
                                    IDC_CROSS
                                }
                            }
                            Tool::Text => IDC_IBEAM,
                            _ => IDC_CROSS,
                        }
                    }
                } else {
                    IDC_ARROW
                };
                if let Ok(c) = LoadCursorW(None, cursor_id) {
                    SetCursor(c);
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_MOUSEMOVE => {
            let st = &mut *ptr;
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            st.mouse_x = x;
            st.mouse_y = y;

            let mut drag = std::mem::replace(&mut st.drag, DragOp::None);
            match &mut drag {
                DragOp::None => {
                    let next_hover = st.hit_test_toolbar(x, y);
                    if next_hover != st.hovered_btn {
                        st.hovered_btn = next_hover;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::Pan { last_x, last_y } => {
                    let dx = x - *last_x;
                    let dy = y - *last_y;
                    if dx != 0 || dy != 0 {
                        *last_x = x;
                        *last_y = y;
                        st.fit_mode = false;
                        st.pan_x += dx as f32;
                        st.pan_y += dy as f32;
                        st.clamp_pan();
                        st.update_fit_rect();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::Marquee { start_x, start_y } => {
                    let mut ix = ((x - st.fit_rect.left) as f32 / st.zoom)
                        .round()
                        .clamp(0.0, st.img_w as f32) as i32;
                    let mut iy = ((y - st.fit_rect.top) as f32 / st.zoom)
                        .round()
                        .clamp(0.0, st.img_h as f32) as i32;
                    if is_vk_down(VK_SHIFT.0) {
                        let dx = ix - *start_x;
                        let dy = iy - *start_y;
                        let dir_x = if dx < 0 { -1 } else { 1 };
                        let dir_y = if dy < 0 { -1 } else { 1 };
                        let avail_x = if dir_x < 0 {
                            *start_x
                        } else {
                            st.img_w - *start_x
                        };
                        let avail_y = if dir_y < 0 {
                            *start_y
                        } else {
                            st.img_h - *start_y
                        };
                        let side = dx.abs().max(dy.abs()).min(avail_x).min(avail_y);
                        ix = *start_x + side * dir_x;
                        iy = *start_y + side * dir_y;
                    }
                    st.selection_rect = Some(normalize_rect(*start_x, *start_y, ix, iy));
                    let _ = InvalidateRect(hwnd, None, false);
                }
                DragOp::MoveFloating {
                    last_img_x,
                    last_img_y,
                    snapshot_pushed,
                } => {
                    let (ix_f, iy_f) = st.view_to_img_unclamped(x, y);
                    let ix = ix_f.round() as i32;
                    let iy = iy_f.round() as i32;
                    let dx = ix - *last_img_x;
                    let dy = iy - *last_img_y;
                    if dx != 0 || dy != 0 {
                        *last_img_x = ix;
                        *last_img_y = iy;
                        let push_undo = !*snapshot_pushed;
                        if push_undo {
                            *snapshot_pushed = true;
                        }
                        if st.nudge_floating_layer(dx, dy, push_undo) {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
                DragOp::ResizeFloating {
                    handle,
                    orig_rect,
                    snapshot_pushed,
                } => {
                    let (ix_f, iy_f) = st.view_to_img_unclamped(x, y);
                    let ix = ix_f.round() as i32;
                    let iy = iy_f.round() as i32;
                    let hnd = *handle;
                    let base = *orig_rect;
                    if !*snapshot_pushed {
                        *snapshot_pushed = true;
                        st.push_undo_snapshot();
                    }
                    let keep_aspect = is_vk_down(VK_SHIFT.0);
                    let next_r = apply_floating_resize_handle(base, hnd, ix, iy, keep_aspect);
                    if let Some(ref mut layer) = st.floating {
                        layer.dest_rect = next_r;
                        st.comp_dirty = true;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::Drawing {
                    start_x,
                    start_y,
                    draft,
                } => {
                    let (mut ix, mut iy) = (
                        ((x - st.fit_rect.left) as f32 / st.zoom).clamp(0.0, st.img_w as f32),
                        ((y - st.fit_rect.top) as f32 / st.zoom).clamp(0.0, st.img_h as f32),
                    );
                    let shift = is_vk_down(VK_SHIFT.0);
                    let sx = *start_x;
                    let sy = *start_y;
                    match draft {
                        Annotation::Arrow { x1, y1, .. } | Annotation::Line { x1, y1, .. } => {
                            if shift {
                                let (nx, ny) = snap_angle_45(sx, sy, ix, iy);
                                ix = nx.clamp(0.0, st.img_w as f32);
                                iy = ny.clamp(0.0, st.img_h as f32);
                            }
                            *x1 = ix;
                            *y1 = iy;
                        }
                        Annotation::Rect { rect, .. }
                        | Annotation::Ellipse { rect, .. }
                        | Annotation::Blur { rect, .. } => {
                            if shift {
                                let dx = ix - sx;
                                let dy = iy - sy;
                                let side = dx.abs().max(dy.abs());
                                ix = (sx + side * dx.signum()).clamp(0.0, st.img_w as f32);
                                iy = (sy + side * dy.signum()).clamp(0.0, st.img_h as f32);
                            }
                            *rect = normalize_rect(
                                sx.round() as i32,
                                sy.round() as i32,
                                ix.round() as i32,
                                iy.round() as i32,
                            );
                        }
                        Annotation::Pen { points, .. }
                        | Annotation::Highlighter { points, .. } => {
                            let push_pt = points
                                .last()
                                .map(|&(lx, ly)| (ix - lx).hypot(iy - ly) >= 1.5)
                                .unwrap_or(true);
                            if push_pt {
                                points.push((ix, iy));
                            }
                        }
                        _ => {}
                    }
                    st.comp_dirty = true;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                DragOp::MoveSelected {
                    index,
                    last_img_x,
                    last_img_y,
                    snapshot_pushed,
                } => {
                    let ix = ((x - st.fit_rect.left) as f32 / st.zoom).clamp(0.0, st.img_w as f32);
                    let iy = ((y - st.fit_rect.top) as f32 / st.zoom).clamp(0.0, st.img_h as f32);
                    let dx = ix - *last_img_x;
                    let dy = iy - *last_img_y;
                    let idx = *index;
                    let is_int = st
                        .annotations
                        .get(idx)
                        .map(|a| a.uses_integer_coords())
                        .unwrap_or(false);
                    let delta = if is_int {
                        let rx = dx.round();
                        let ry = dy.round();
                        if rx != 0.0 || ry != 0.0 {
                            *last_img_x += rx;
                            *last_img_y += ry;
                            Some((rx, ry))
                        } else {
                            None
                        }
                    } else if dx.abs() >= 0.25 || dy.abs() >= 0.25 {
                        *last_img_x = ix;
                        *last_img_y = iy;
                        Some((dx, dy))
                    } else {
                        None
                    };
                    if let Some((tx, ty)) = delta {
                        let need_snap = !*snapshot_pushed;
                        *snapshot_pushed = true;
                        if need_snap {
                            st.push_undo_snapshot();
                        }
                        if let Some(ann) = st.annotations.get_mut(idx) {
                            ann.translate(tx, ty, st.img_w, st.img_h);
                            st.comp_dirty = true;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
                DragOp::ResizeRect {
                    index,
                    handle,
                    orig_rect,
                    snapshot_pushed,
                } => {
                    let ix = ((x - st.fit_rect.left) as f32 / st.zoom)
                        .round()
                        .clamp(0.0, st.img_w as f32) as i32;
                    let iy = ((y - st.fit_rect.top) as f32 / st.zoom)
                        .round()
                        .clamp(0.0, st.img_h as f32) as i32;
                    let idx = *index;
                    let hnd = *handle;
                    let orig = *orig_rect;
                    let need_snap = !*snapshot_pushed;
                    *snapshot_pushed = true;
                    if need_snap {
                        st.push_undo_snapshot();
                    }
                    let next_r = apply_resize_handle(orig, hnd, ix, iy, st.img_w, st.img_h);
                    if let Some(ann) = st.annotations.get_mut(idx) {
                        match ann {
                            Annotation::Rect { rect, .. }
                            | Annotation::Ellipse { rect, .. }
                            | Annotation::Blur { rect, .. } => {
                                *rect = next_r;
                            }
                            _ => {}
                        }
                        st.comp_dirty = true;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::MoveEndpoint {
                    index,
                    endpoint,
                    snapshot_pushed,
                } => {
                    let mut ix =
                        ((x - st.fit_rect.left) as f32 / st.zoom).clamp(0.0, st.img_w as f32);
                    let mut iy =
                        ((y - st.fit_rect.top) as f32 / st.zoom).clamp(0.0, st.img_h as f32);
                    let idx = *index;
                    let ep = *endpoint;
                    let need_snap = !*snapshot_pushed;
                    *snapshot_pushed = true;
                    if need_snap {
                        st.push_undo_snapshot();
                    }
                    if let Some(ann) = st.annotations.get_mut(idx) {
                        match ann {
                            Annotation::Arrow { x0, y0, x1, y1, .. }
                            | Annotation::Line { x0, y0, x1, y1, .. } => {
                                if is_vk_down(VK_SHIFT.0) {
                                    let (ax, ay) = match ep {
                                        EndpointHandle::Start => (*x1, *y1),
                                        EndpointHandle::End => (*x0, *y0),
                                    };
                                    let (nx, ny) = snap_angle_45(ax, ay, ix, iy);
                                    ix = nx.clamp(0.0, st.img_w as f32);
                                    iy = ny.clamp(0.0, st.img_h as f32);
                                }
                                match ep {
                                    EndpointHandle::Start => {
                                        *x0 = ix;
                                        *y0 = iy;
                                    }
                                    EndpointHandle::End => {
                                        *x1 = ix;
                                        *y1 = iy;
                                    }
                                }
                            }
                            _ => {}
                        }
                        st.comp_dirty = true;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::CropDrag(ref mut mode) => {
                    let mut ix = ((x - st.fit_rect.left) as f32 / st.zoom)
                        .round()
                        .clamp(0.0, st.img_w as f32) as i32;
                    let mut iy = ((y - st.fit_rect.top) as f32 / st.zoom)
                        .round()
                        .clamp(0.0, st.img_h as f32) as i32;
                    let shift = is_vk_down(VK_SHIFT.0);
                    match mode {
                        CropDragMode::NewSelection { start_x, start_y } => {
                            let sx = *start_x;
                            let sy = *start_y;
                            if shift {
                                let dx = ix - sx;
                                let dy = iy - sy;
                                let dir_x = if dx < 0 { -1 } else { 1 };
                                let dir_y = if dy < 0 { -1 } else { 1 };
                                let avail_x = if dir_x < 0 { sx } else { st.img_w - sx };
                                let avail_y = if dir_y < 0 { sy } else { st.img_h - sy };
                                let side = dx.abs().max(dy.abs()).min(avail_x).min(avail_y);
                                ix = sx + side * dir_x;
                                iy = sy + side * dir_y;
                            }
                            if let Some(ref mut crop) = st.crop {
                                crop.rect = normalize_rect(sx, sy, ix, iy);
                            }
                        }
                        CropDragMode::Move { last_x, last_y } => {
                            let dx = ix - *last_x;
                            let dy = iy - *last_y;
                            if dx != 0 || dy != 0 {
                                *last_x = ix;
                                *last_y = iy;
                                if let Some(ref mut crop) = st.crop {
                                    let cw = (crop.rect.right - crop.rect.left).max(4);
                                    let ch = (crop.rect.bottom - crop.rect.top).max(4);
                                    let nl = (crop.rect.left + dx).clamp(0, (st.img_w - cw).max(0));
                                    let nt = (crop.rect.top + dy).clamp(0, (st.img_h - ch).max(0));
                                    crop.rect = RECT {
                                        left: nl,
                                        top: nt,
                                        right: (nl + cw).min(st.img_w),
                                        bottom: (nt + ch).min(st.img_h),
                                    };
                                }
                            }
                        }
                        CropDragMode::Resize { handle, orig } => {
                            let hnd = *handle;
                            let base = *orig;
                            if shift
                                && matches!(
                                    hnd,
                                    ResizeHandle::NW
                                        | ResizeHandle::NE
                                        | ResizeHandle::SE
                                        | ResizeHandle::SW
                                )
                            {
                                let (ax, ay) = match hnd {
                                    ResizeHandle::NW => (base.right, base.bottom),
                                    ResizeHandle::NE => (base.left, base.bottom),
                                    ResizeHandle::SE => (base.left, base.top),
                                    ResizeHandle::SW => (base.right, base.top),
                                    _ => (base.left, base.top),
                                };
                                let dx = ix - ax;
                                let dy = iy - ay;
                                let max_side = dx.abs().max(dy.abs());
                                let sx = if dx < 0 { -1 } else { 1 };
                                let sy = if dy < 0 { -1 } else { 1 };
                                let avail_x = if sx < 0 { ax } else { st.img_w - ax };
                                let avail_y = if sy < 0 { ay } else { st.img_h - ay };
                                let side = max_side.min(avail_x).min(avail_y).max(4);
                                ix = ax + sx * side;
                                iy = ay + sy * side;
                            }
                            if let Some(ref mut crop) = st.crop {
                                crop.rect = apply_resize_handle(base, hnd, ix, iy, st.img_w, st.img_h);
                            }
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            st.drag = drag;
            LRESULT(0)
        }

        WM_LBUTTONDOWN => {
            let (need_capture, need_invalidate, deferred) = {
                let st = &mut *ptr;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                st.mouse_x = x;
                st.mouse_y = y;

                // 1. Toolbar / welcome card / zoom pill click
                if let Some(hit) = st.hit_test_toolbar(x, y) {
                    let mut next_deferred = DeferredModalAction::None;
                    match hit {
                        ToolbarHit::Tool(t) => {
                            st.commit_active_text(true);
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.exit_crop_mode();
                            st.tool = t;
                            st.recompute_layout();
                        }
                        ToolbarHit::CropToggle => {
                            st.toggle_crop_mode();
                        }
                        ToolbarHit::CropReset => {
                            st.reset_crop_rect();
                        }
                        ToolbarHit::CropCancel => {
                            st.exit_crop_mode();
                        }
                        ToolbarHit::CropApply => {
                            st.apply_crop(hwnd);
                        }
                        ToolbarHit::CutTransparentMode => {
                            st.cut_transparent = true;
                        }
                        ToolbarHit::CutColorMode => {
                            st.cut_transparent = false;
                        }
                        ToolbarHit::CutLiftSelection => {
                            let _ = st.lift_selection_into_floating();
                        }
                        ToolbarHit::FloatingCommit => {
                            let _ = st.commit_floating_layer();
                        }
                        ToolbarHit::Color(idx) => {
                            st.color_idx = idx;
                            let col = st.current_color();
                            if let Some(ref mut draft) = st.active_text {
                                if draft.color != col {
                                    draft.color = col;
                                    st.comp_dirty = true;
                                }
                            } else if let Some(sel) = st.selected_idx {
                                let will_change = st
                                    .annotations
                                    .get(sel)
                                    .map(|ann| ann.would_change_color(col))
                                    .unwrap_or(false);
                                if will_change {
                                    st.push_undo_snapshot();
                                    if let Some(ann) = st.annotations.get_mut(sel) {
                                        if ann.set_color(col) {
                                            st.comp_dirty = true;
                                        }
                                    }
                                }
                            }
                        }
                        ToolbarHit::Size(idx) => {
                            st.size_idx = idx;
                            if let Some(ref mut draft) = st.active_text {
                                if draft.size_idx != idx {
                                    draft.size_idx = idx;
                                    st.comp_dirty = true;
                                }
                            } else if let Some(sel) = st.selected_idx {
                                let will_change = st
                                    .annotations
                                    .get(sel)
                                    .map(|ann| ann.would_change_size_preset(idx))
                                    .unwrap_or(false);
                                if will_change {
                                    st.push_undo_snapshot();
                                    if let Some(ann) = st.annotations.get_mut(sel) {
                                        if ann.set_size_preset(idx) {
                                            st.comp_dirty = true;
                                        }
                                    }
                                }
                            }
                        }
                        ToolbarHit::OpenFile | ToolbarHit::WelcomeOpen => {
                            next_deferred = DeferredModalAction::OpenFile;
                        }
                        ToolbarHit::PasteClipboard | ToolbarHit::WelcomePaste => {
                            st.action_paste_from_clipboard(hwnd);
                        }
                        ToolbarHit::WelcomeBlank => {
                            st.show_welcome = false;
                            st.recompute_layout();
                        }
                        ToolbarHit::Undo => {
                            st.undo();
                        }
                        ToolbarHit::Redo => {
                            st.redo();
                        }
                        ToolbarHit::Delete => {
                            st.delete_selected();
                        }
                        ToolbarHit::Copy => {
                            st.action_copy_to_clipboard(hwnd);
                        }
                        ToolbarHit::Save => {
                            next_deferred = st.action_save_overwrite(hwnd);
                        }
                        ToolbarHit::SaveAs => {
                            next_deferred = DeferredModalAction::SaveAs;
                        }
                        ToolbarHit::ZoomReset => {
                            if st.fit_mode {
                                let cx = (st.viewport_rect.left + st.viewport_rect.right) / 2;
                                let cy = (st.viewport_rect.top + st.viewport_rect.bottom) / 2;
                                st.zoom_at_point(cx, cy, 1.0);
                            } else {
                                st.reset_zoom_fit();
                            }
                        }
                    }
                    st.hovered_btn = st.hit_test_toolbar(x, y);
                    (false, true, next_deferred)
                } else if !pt_in_rect(st.viewport_rect, x, y) {
                    (false, false, DeferredModalAction::None)
                } else if st.space_down {
                    st.drag = DragOp::Pan {
                        last_x: x,
                        last_y: y,
                    };
                    (true, false, DeferredModalAction::None)
                } else if st.crop.is_some() {
                    let (ix_f, iy_f) = st.view_to_img(x, y);
                    let ix = ix_f.round() as i32;
                    let iy = iy_f.round() as i32;
                    if let Some(handle) = st.hit_test_crop_handle(x, y) {
                        let orig = st.crop.as_ref().map(|c| c.rect).unwrap_or_default();
                        st.drag = DragOp::CropDrag(CropDragMode::Resize { handle, orig });
                        (true, false, DeferredModalAction::None)
                    } else {
                        let crop_vr = st
                            .crop
                            .as_ref()
                            .map(|c| st.img_rect_to_view(c.rect))
                            .unwrap_or_default();
                        if pt_in_rect(crop_vr, x, y) && st.crop_is_subframe() {
                            st.drag = DragOp::CropDrag(CropDragMode::Move {
                                last_x: ix,
                                last_y: iy,
                            });
                            (true, false, DeferredModalAction::None)
                        } else {
                            if let Some(ref mut crop) = st.crop {
                                crop.rect = RECT {
                                    left: ix,
                                    top: iy,
                                    right: ix,
                                    bottom: iy,
                                };
                            }
                            st.drag = DragOp::CropDrag(CropDragMode::NewSelection {
                                start_x: ix,
                                start_y: iy,
                            });
                            (true, true, DeferredModalAction::None)
                        }
                    }
                } else {
                    st.commit_active_text(false);
                    if st.show_welcome {
                        st.show_welcome = false;
                        st.recompute_layout();
                    }

                    // Active floating layer handles/body take precedence before tools/annotations
                    if let Some(handle) = st.hit_test_floating_handle(x, y) {
                        let orig_rect = st
                            .floating
                            .as_ref()
                            .map(|l| l.dest_rect)
                            .unwrap_or_default();
                        st.drag = DragOp::ResizeFloating {
                            handle,
                            orig_rect,
                            snapshot_pushed: false,
                        };
                        (true, false, DeferredModalAction::None)
                    } else if st.hit_test_floating_body(x, y) {
                        let (ix_f, iy_f) = st.view_to_img_unclamped(x, y);
                        st.drag = DragOp::MoveFloating {
                            last_img_x: ix_f.round() as i32,
                            last_img_y: iy_f.round() as i32,
                            snapshot_pushed: false,
                        };
                        (true, false, DeferredModalAction::None)
                    } else {
                        // Clicking outside active floating layer commits it cleanly before proceeding
                        if st.floating.is_some() {
                            let _ = st.commit_floating_layer();
                        }

                        if let (Some(ep), Some(idx)) =
                            (st.hit_test_selected_endpoint(x, y), st.selected_idx)
                        {
                            st.drag = DragOp::MoveEndpoint {
                                index: idx,
                                endpoint: ep,
                                snapshot_pushed: false,
                            };
                            (true, false, DeferredModalAction::None)
                        } else if let (Some(handle), Some(idx)) =
                            (st.hit_test_selected_rect_handle(x, y), st.selected_idx)
                        {
                            let orig = match st.annotations.get(idx) {
                                Some(Annotation::Rect { rect, .. })
                                | Some(Annotation::Ellipse { rect, .. })
                                | Some(Annotation::Blur { rect, .. }) => *rect,
                                _ => RECT::default(),
                            };
                            st.drag = DragOp::ResizeRect {
                                index: idx,
                                handle,
                                orig_rect: orig,
                                snapshot_pushed: false,
                            };
                            (true, false, DeferredModalAction::None)
                        } else if !pt_in_rect(st.fit_rect, x, y) {
                            st.selected_idx = None;
                            st.selection_rect = None;
                            st.recompute_layout();
                            (false, true, DeferredModalAction::None)
                        } else {
                            let (ix, iy) = st.view_to_img(x, y);
                            match st.tool {
                                Tool::Cutout => {
                                    st.selected_idx = None;
                                    if st.hit_test_selection_body(x, y)
                                        && st.lift_selection_into_floating()
                                    {
                                        let (ix_u, iy_u) = st.view_to_img_unclamped(x, y);
                                        st.drag = DragOp::MoveFloating {
                                            last_img_x: ix_u.round() as i32,
                                            last_img_y: iy_u.round() as i32,
                                            snapshot_pushed: true,
                                        };
                                        (true, true, DeferredModalAction::None)
                                    } else {
                                        let ix_i = ix.round() as i32;
                                        let iy_i = iy.round() as i32;
                                        st.selection_rect = Some(RECT {
                                            left: ix_i,
                                            top: iy_i,
                                            right: ix_i,
                                            bottom: iy_i,
                                        });
                                        st.drag = DragOp::Marquee {
                                            start_x: ix_i,
                                            start_y: iy_i,
                                        };
                                        (true, true, DeferredModalAction::None)
                                    }
                                }
                                Tool::Select => {
                                    st.selection_rect = None;
                                    let cap = if let Some(idx) = st.hit_test_annotation(ix, iy) {
                                        st.selected_idx = Some(idx);
                                        st.drag = DragOp::MoveSelected {
                                            index: idx,
                                            last_img_x: ix,
                                            last_img_y: iy,
                                            snapshot_pushed: false,
                                        };
                                        true
                                    } else {
                                        st.selected_idx = None;
                                        false
                                    };
                                    (cap, true, DeferredModalAction::None)
                                }
                                Tool::Text => {
                                    st.selection_rect = None;
                                    let existing_text = st.hit_test_annotation(ix, iy).filter(|&idx| {
                                        matches!(st.annotations.get(idx), Some(Annotation::Text { .. }))
                                    });
                                    if let Some(idx) = existing_text {
                                        st.selected_idx = Some(idx);
                                        st.drag = DragOp::MoveSelected {
                                            index: idx,
                                            last_img_x: ix,
                                            last_img_y: iy,
                                            snapshot_pushed: false,
                                        };
                                        (true, true, DeferredModalAction::None)
                                    } else {
                                        st.selected_idx = None;
                                        st.active_text = Some(ActiveTextDraft {
                                            x: ix.round() as i32,
                                            y: iy.round() as i32,
                                            text: String::new(),
                                            color: st.current_color(),
                                            size_idx: st.size_idx,
                                            editing_index: None,
                                            original_backup: None,
                                        });
                                        st.comp_dirty = true;
                                        (false, true, DeferredModalAction::None)
                                    }
                                }
                                Tool::Step => {
                                    st.selection_rect = None;
                                    st.push_undo_snapshot();
                                    let num = st.next_step_num;
                                    st.next_step_num = st.next_step_num.saturating_add(1);
                                    st.annotations.push(Annotation::Step {
                                        cx: ix.round() as i32,
                                        cy: iy.round() as i32,
                                        number: num,
                                        color: st.current_color(),
                                        radius: STEP_RADII[st.size_idx.min(2)],
                                    });
                                    st.selected_idx = Some(st.annotations.len() - 1);
                                    st.comp_dirty = true;
                                    (false, true, DeferredModalAction::None)
                                }
                                Tool::Arrow
                                | Tool::Line
                                | Tool::Rect
                                | Tool::Ellipse
                                | Tool::Blur
                                | Tool::Pen
                                | Tool::Highlighter => {
                                    st.selection_rect = None;
                                    let col = st.current_color();
                                    let stroke = STROKE_SIZES[st.size_idx.min(2)];
                                    let draft = match st.tool {
                                        Tool::Arrow => Annotation::Arrow {
                                            x0: ix,
                                            y0: iy,
                                            x1: ix,
                                            y1: iy,
                                            color: col,
                                            thickness: stroke,
                                        },
                                        Tool::Line => Annotation::Line {
                                            x0: ix,
                                            y0: iy,
                                            x1: ix,
                                            y1: iy,
                                            color: col,
                                            thickness: stroke,
                                        },
                                        Tool::Rect => Annotation::Rect {
                                            rect: normalize_rect(
                                                ix.round() as i32,
                                                iy.round() as i32,
                                                ix.round() as i32,
                                                iy.round() as i32,
                                            ),
                                            color: col,
                                            thickness: stroke,
                                        },
                                        Tool::Ellipse => Annotation::Ellipse {
                                            rect: normalize_rect(
                                                ix.round() as i32,
                                                iy.round() as i32,
                                                ix.round() as i32,
                                                iy.round() as i32,
                                            ),
                                            color: col,
                                            thickness: stroke,
                                        },
                                        Tool::Blur => Annotation::Blur {
                                            rect: normalize_rect(
                                                ix.round() as i32,
                                                iy.round() as i32,
                                                ix.round() as i32,
                                                iy.round() as i32,
                                            ),
                                            block_size: BLUR_BLOCKS[st.size_idx.min(2)],
                                        },
                                        Tool::Pen => Annotation::Pen {
                                            points: vec![(ix, iy)],
                                            color: col,
                                            thickness: stroke,
                                        },
                                        Tool::Highlighter => Annotation::Highlighter {
                                            points: vec![(ix, iy)],
                                            color: col,
                                            thickness: HIGHLIGHTER_SIZES[st.size_idx.min(2)],
                                        },
                                        _ => unreachable!(),
                                    };
                                    st.selected_idx = None;
                                    st.drag = DragOp::Drawing {
                                        start_x: ix,
                                        start_y: iy,
                                        draft,
                                    };
                                    st.comp_dirty = true;
                                    (true, true, DeferredModalAction::None)
                                }
                            }
                        }
                    }
                }
            };
            if need_capture {
                SetCapture(hwnd);
            }
            if !matches!(deferred, DeferredModalAction::None | DeferredModalAction::Destroy) {
                (*ptr).space_down = false;
            }
            if need_invalidate {
                let _ = InvalidateRect(hwnd, None, false);
            }
            execute_deferred_modal(hwnd, deferred);
            LRESULT(0)
        }

        WM_LBUTTONDBLCLK => {
            let (need_release, need_invalidate) = {
                let st = &mut *ptr;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if let Some(ref crop) = st.crop {
                    let crop_vr = st.img_rect_to_view(crop.rect);
                    if pt_in_rect(crop_vr, x, y) {
                        st.apply_crop(hwnd);
                        (false, true)
                    } else {
                        (false, false)
                    }
                } else if st.floating.is_some() && st.hit_test_floating_body(x, y) {
                    let _ = st.commit_floating_layer();
                    (false, true)
                } else if pt_in_rect(st.fit_rect, x, y) {
                    let (ix, iy) = st.view_to_img(x, y);
                    if let Some(idx) = st.hit_test_annotation(ix, iy) {
                        if let Some(orig @ Annotation::Text { .. }) =
                            st.annotations.get(idx).cloned()
                        {
                            if let Annotation::Text {
                                x: tx,
                                y: ty,
                                ref text,
                                color: col,
                                size_idx,
                                ..
                            } = orig
                            {
                                st.drag = DragOp::None;
                                st.active_text = Some(ActiveTextDraft {
                                    x: tx,
                                    y: ty,
                                    text: text.clone(),
                                    color: col,
                                    size_idx,
                                    editing_index: Some(idx),
                                    original_backup: Some(orig),
                                });
                                st.selected_idx = Some(idx);
                                st.comp_dirty = true;
                                (true, true)
                            } else {
                                (false, false)
                            }
                        } else {
                            (false, false)
                        }
                    } else {
                        (false, false)
                    }
                } else {
                    (false, false)
                }
            };
            if need_release {
                let _ = ReleaseCapture();
            }
            if need_invalidate {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_LBUTTONUP => {
            let prev_drag = std::mem::replace(&mut (*ptr).drag, DragOp::None);
            if !matches!(prev_drag, DragOp::None) {
                let _ = ReleaseCapture();
            }
            match prev_drag {
                DragOp::Marquee { .. } => {
                    let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
                    if !ptr_now.is_null() {
                        let st = &mut *ptr_now;
                        if let Some(sel) = st.selection_rect {
                            let c = clamp_crop_rect(sel, st.img_w, st.img_h);
                            if (sel.right - sel.left) < 4 || (sel.bottom - sel.top) < 4 {
                                st.selection_rect = None;
                            } else {
                                st.selection_rect = Some(c);
                            }
                        }
                        st.recompute_layout();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::Drawing { draft, .. } => {
                    let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
                    if !ptr_now.is_null() {
                        let st = &mut *ptr_now;
                        let valid = match &draft {
                            Annotation::Arrow { x0, y0, x1, y1, .. }
                            | Annotation::Line { x0, y0, x1, y1, .. } => {
                                (x1 - x0).hypot(y1 - y0) >= 3.0
                            }
                            Annotation::Rect { rect, .. }
                            | Annotation::Ellipse { rect, .. }
                            | Annotation::Blur { rect, .. } => {
                                (rect.right - rect.left) >= 3 && (rect.bottom - rect.top) >= 3
                            }
                            Annotation::Pen { points, .. }
                            | Annotation::Highlighter { points, .. } => !points.is_empty(),
                            _ => true,
                        };
                        if valid {
                            st.push_undo_snapshot();
                            st.annotations.push(draft);
                            st.selected_idx = Some(st.annotations.len() - 1);
                        }
                        st.comp_dirty = true;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragOp::CropDrag(CropDragMode::NewSelection { .. }) => {
                    let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditorState;
                    if !ptr_now.is_null() {
                        let st = &mut *ptr_now;
                        let img_w = st.img_w;
                        let img_h = st.img_h;
                        if let Some(ref mut crop) = st.crop {
                            if (crop.rect.right - crop.rect.left) < 4
                                || (crop.rect.bottom - crop.rect.top) < 4
                            {
                                crop.rect = RECT {
                                    left: 0,
                                    top: 0,
                                    right: img_w.max(1),
                                    bottom: img_h.max(1),
                                };
                            } else {
                                crop.rect = clamp_crop_rect(crop.rect, img_w, img_h);
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }

        WM_RBUTTONDOWN => {
            let st = &mut *ptr;
            if st.crop.is_some() {
                st.exit_crop_mode();
            } else if st.active_text.is_some() {
                st.cancel_active_text();
            } else if st.floating.is_some() {
                let _ = st.commit_floating_layer();
            } else if st.selection_rect.take().is_some() {
                st.recompute_layout();
            } else if st.tool != Tool::Select {
                st.tool = Tool::Select;
                st.recompute_layout();
            } else {
                st.selected_idx = None;
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }

        WM_CHAR => {
            let st = &mut *ptr;
            if let Some(ref mut draft) = st.active_text {
                let code = wparam.0 as u32;
                if let Some(ch) = char::from_u32(code) {
                    if !ch.is_control() && draft.text.chars().count() < 160 {
                        draft.text.push(ch);
                        st.comp_dirty = true;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            LRESULT(0)
        }

        WM_KEYUP => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            if vk == VK_SPACE.0 {
                let st = &mut *ptr;
                st.space_down = false;
            }
            LRESULT(0)
        }

        WM_KEYDOWN => {
            let deferred = {
                let st = &mut *ptr;
                let vk = (wparam.0 & 0xFFFF) as u16;
                let ctrl = is_vk_down(VK_CONTROL.0);
                let shift = is_vk_down(VK_SHIFT.0);

                if st.active_text.is_some() {
                    if vk == VK_RETURN.0 {
                        st.commit_active_text(true);
                        let _ = InvalidateRect(hwnd, None, false);
                    } else if vk == VK_ESCAPE.0 {
                        st.cancel_active_text();
                        let _ = InvalidateRect(hwnd, None, false);
                    } else if vk == VK_BACK.0 {
                        if let Some(ref mut draft) = st.active_text {
                            draft.text.pop();
                            st.comp_dirty = true;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    DeferredModalAction::None
                } else if vk == VK_SPACE.0 && !ctrl {
                    st.space_down = true;
                    DeferredModalAction::None
                } else if ctrl {
                    match vk {
                        0x5A => {
                            if shift {
                                st.redo();
                            } else {
                                st.undo();
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x59 => {
                            st.redo();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x53 => {
                            if shift {
                                DeferredModalAction::SaveAs
                            } else {
                                st.action_save_overwrite(hwnd)
                            }
                        }
                        0x4F => DeferredModalAction::OpenFile,
                        0x43 => {
                            st.action_copy_to_clipboard(hwnd);
                            DeferredModalAction::None
                        }
                        0x58 => {
                            st.action_cut_to_clipboard(hwnd);
                            DeferredModalAction::None
                        }
                        0x56 => {
                            st.action_paste_from_clipboard(hwnd);
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x30 => {
                            st.reset_zoom_fit();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x31 => {
                            let cx = (st.viewport_rect.left + st.viewport_rect.right) / 2;
                            let cy = (st.viewport_rect.top + st.viewport_rect.bottom) / 2;
                            st.zoom_at_point(cx, cy, 1.0);
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        v if v == VK_OEM_PLUS.0 => {
                            let cx = (st.viewport_rect.left + st.viewport_rect.right) / 2;
                            let cy = (st.viewport_rect.top + st.viewport_rect.bottom) / 2;
                            st.zoom_at_point(cx, cy, st.zoom * 1.25);
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        v if v == VK_OEM_MINUS.0 => {
                            let cx = (st.viewport_rect.left + st.viewport_rect.right) / 2;
                            let cy = (st.viewport_rect.top + st.viewport_rect.bottom) / 2;
                            st.zoom_at_point(cx, cy, st.zoom / 1.25);
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        _ => DeferredModalAction::None,
                    }
                } else if st.crop.is_some() {
                    match vk {
                        v if v == VK_RETURN.0 => {
                            st.apply_crop(hwnd);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        v if v == VK_ESCAPE.0 || v == 0x43 => {
                            st.exit_crop_mode();
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        _ => {}
                    }
                    DeferredModalAction::None
                } else {
                    let step_px = if shift { 10 } else { 1 };
                    match vk {
                        v if v == VK_RETURN.0 => {
                            if st.floating.is_some() {
                                let _ = st.commit_floating_layer();
                                let _ = InvalidateRect(hwnd, None, false);
                            } else if st.selection_rect.is_some() {
                                let _ = st.lift_selection_into_floating();
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            DeferredModalAction::None
                        }
                        v if v == VK_LEFT.0 || v == VK_RIGHT.0 || v == VK_UP.0 || v == VK_DOWN.0 => {
                            let (dx, dy) = if v == VK_LEFT.0 {
                                (-step_px, 0)
                            } else if v == VK_RIGHT.0 {
                                (step_px, 0)
                            } else if v == VK_UP.0 {
                                (0, -step_px)
                            } else {
                                (0, step_px)
                            };
                            if st.floating.is_some() {
                                if st.nudge_floating_layer(dx, dy, true) {
                                    let _ = InvalidateRect(hwnd, None, false);
                                }
                            } else if st.selection_rect.is_some()
                                && st.lift_selection_into_floating()
                            {
                                let _ = st.nudge_floating_layer(dx, dy, false);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            DeferredModalAction::None
                        }
                        v if v == VK_DELETE.0 || v == VK_BACK.0 => {
                            if st.delete_selected() {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            DeferredModalAction::None
                        }
                        v if v == VK_ESCAPE.0 => {
                            if st.selection_rect.take().is_some() {
                                st.recompute_layout();
                                let _ = InvalidateRect(hwnd, None, false);
                                DeferredModalAction::None
                            } else if st.floating.is_some() {
                                let _ = st.commit_floating_layer();
                                let _ = InvalidateRect(hwnd, None, false);
                                DeferredModalAction::None
                            } else if st.selected_idx.is_some() {
                                st.selected_idx = None;
                                let _ = InvalidateRect(hwnd, None, false);
                                DeferredModalAction::None
                            } else if st.tool != Tool::Select {
                                st.tool = Tool::Select;
                                st.recompute_layout();
                                let _ = InvalidateRect(hwnd, None, false);
                                DeferredModalAction::None
                            } else {
                                DeferredModalAction::Destroy
                            }
                        }
                        0x43 => {
                            st.enter_crop_mode();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x4D => {
                            st.commit_floating_layer();
                            st.tool = Tool::Cutout;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x56 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Select;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x41 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Arrow;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x4C => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Line;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x52 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Rect;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x45 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Ellipse;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x54 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Text;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x50 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Pen;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x48 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Highlighter;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x42 => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Blur;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        0x4E => {
                            st.commit_floating_layer();
                            st.selection_rect = None;
                            st.tool = Tool::Step;
                            st.recompute_layout();
                            let _ = InvalidateRect(hwnd, None, false);
                            DeferredModalAction::None
                        }
                        _ => DeferredModalAction::None,
                    }
                }
            };
            if !matches!(deferred, DeferredModalAction::None | DeferredModalAction::Destroy) {
                (*ptr).space_down = false;
            }
            execute_deferred_modal(hwnd, deferred);
            LRESULT(0)
        }

        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                let had_drag = {
                    let st = &mut *ptr;
                    st.space_down = false;
                    st.hovered_btn = None;
                    let d = !matches!(st.drag, DragOp::None);
                    if d {
                        st.drag = DragOp::None;
                        st.comp_dirty = true;
                    }
                    d
                };
                if had_drag {
                    let _ = ReleaseCapture();
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_CAPTURECHANGED => {
            let st = &mut *ptr;
            if !matches!(st.drag, DragOp::None) {
                st.drag = DragOp::None;
                st.comp_dirty = true;
                let _ = InvalidateRect(hwnd, None, false);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }

        WM_DESTROY => {
            let _ = KillTimer(hwnd, STATUS_TIMER_ID);
            PostQuitMessage(0);
            LRESULT(0)
        }

        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            LRESULT(0)
        }

        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Blits `src_pixels` (`src_w × src_h`) into `dst_canvas` inside `dst_rect`, strictly clipped to
/// `clip_rect`, compositing alpha over either a dark transparency checkerboard or solid dark surface.
pub(super) fn blit_scaled_image(
    dst_canvas: &mut Canvas,
    src_pixels: &[u32],
    src_w: i32,
    src_h: i32,
    dst_rect: RECT,
    clip_rect: RECT,
    show_checkerboard: bool,
) {
    if src_w <= 0 || src_h <= 0 {
        return;
    }
    let Some(needed_px) = (src_w as usize).checked_mul(src_h as usize) else {
        return;
    };
    if src_pixels.len() < needed_px {
        return;
    }
    let dw = dst_rect.right - dst_rect.left;
    let dh = dst_rect.bottom - dst_rect.top;
    if dw <= 0 || dh <= 0 {
        return;
    }

    let cw = dst_canvas.width;
    let ch = dst_canvas.height;
    let x0 = dst_rect.left.max(clip_rect.left).max(0);
    let y0 = dst_rect.top.max(clip_rect.top).max(0);
    let x1 = dst_rect.right.min(clip_rect.right).min(cw);
    let y1 = dst_rect.bottom.min(clip_rect.bottom).min(ch);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw_u = dw as usize;
    let dh_u = dh as usize;
    let cw_u = cw as usize;
    let downscale = dw < src_w || dh < src_h;

    for dy in y0..y1 {
        let ly = (dy - dst_rect.top) as usize;
        let dst_row = (dy as usize) * cw_u;
        let tile_y = (dy / 10) & 1;

        if downscale {
            let sy0 = (ly * sh) / dh_u;
            let sy1 = (((ly + 1) * sh) / dh_u).max(sy0 + 1).min(sh);
            let y_step = ((sy1 - sy0) / 3).max(1);
            for dx in x0..x1 {
                let lx = (dx - dst_rect.left) as usize;
                let sx0 = (lx * sw) / dw_u;
                let sx1 = (((lx + 1) * sw) / dw_u).max(sx0 + 1).min(sw);
                let x_step = ((sx1 - sx0) / 3).max(1);

                let mut sb = 0u32;
                let mut sg = 0u32;
                let mut sr = 0u32;
                let mut sa = 0u32;
                let mut cnt = 0u32;
                let mut sy = sy0;
                while sy < sy1 {
                    let srow = sy * sw;
                    let mut sx = sx0;
                    while sx < sx1 {
                        let px = src_pixels[srow + sx];
                        let a = (px >> 24) & 0xFF;
                        sa += a;
                        sb += (px & 0xFF) * a;
                        sg += ((px >> 8) & 0xFF) * a;
                        sr += ((px >> 16) & 0xFF) * a;
                        cnt += 1;
                        sx += x_step;
                    }
                    sy += y_step;
                }
                if cnt > 0 {
                    let avg_a = sa / cnt;
                    let (fg_r, fg_g, fg_b) = if sa > 0 {
                        (sr / sa, sg / sa, sb / sa)
                    } else {
                        (0, 0, 0)
                    };
                    dst_canvas.pixels[dst_row + dx as usize] =
                        blend_over_backdrop(fg_r, fg_g, fg_b, avg_a, dx, tile_y, show_checkerboard);
                }
            }
        } else {
            let sy = ((ly * sh) / dh_u).min(sh - 1);
            let srow = sy * sw;
            for dx in x0..x1 {
                let lx = (dx - dst_rect.left) as usize;
                let sx = ((lx * sw) / dw_u).min(sw - 1);
                let px = src_pixels[srow + sx];
                let a = (px >> 24) & 0xFF;
                if a == 255 {
                    dst_canvas.pixels[dst_row + dx as usize] = px | 0xFF00_0000;
                } else {
                    let fg_b = px & 0xFF;
                    let fg_g = (px >> 8) & 0xFF;
                    let fg_r = (px >> 16) & 0xFF;
                    dst_canvas.pixels[dst_row + dx as usize] =
                        blend_over_backdrop(fg_r, fg_g, fg_b, a, dx, tile_y, show_checkerboard);
                }
            }
        }
    }
}

#[inline]
fn blend_over_backdrop(
    fg_r: u32,
    fg_g: u32,
    fg_b: u32,
    alpha: u32,
    dx: i32,
    tile_y: i32,
    show_checkerboard: bool,
) -> u32 {
    if alpha >= 255 {
        return 0xFF00_0000 | (fg_r << 16) | (fg_g << 8) | fg_b;
    }
    let (bg_r, bg_g, bg_b) = if show_checkerboard {
        if ((dx / 10) & 1) == tile_y {
            (36u32, 36u32, 42u32)
        } else {
            (50u32, 50u32, 58u32)
        }
    } else {
        (18u32, 18u32, 22u32)
    };
    if alpha == 0 {
        return 0xFF00_0000 | (bg_r << 16) | (bg_g << 8) | bg_b;
    }
    let inv = 255 - alpha;
    let r = (fg_r * alpha + bg_r * inv + 127) / 255;
    let g = (fg_g * alpha + bg_g * inv + 127) / 255;
    let b = (fg_b * alpha + bg_b * inv + 127) / 255;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

unsafe fn measure_text_size(hdc: HDC, font: HFONT, text: &str) -> (i32, i32) {
    let old = SelectObject(hdc, font);
    let mut calc = RECT::default();
    let sample = if text.is_empty() { " " } else { text };
    let mut wide: Vec<u16> = sample.encode_utf16().collect();
    let _ = DrawTextW(
        hdc,
        &mut wide,
        &mut calc,
        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
    );
    SelectObject(hdc, old);
    ((calc.right - calc.left).max(0), (calc.bottom - calc.top).max(0))
}

unsafe fn measure_text_pill_rect_1x(hdc: HDC, font: HFONT, x: i32, y: i32, text: &str) -> RECT {
    let (raw_w, raw_h) = measure_text_size(hdc, font, text);
    let pad_x = 8;
    let pad_y = 4;
    let tw = raw_w.max(16);
    let th = raw_h.max(20);
    RECT {
        left: x,
        top: y - th / 2 - pad_y,
        right: x + tw + pad_x * 2,
        bottom: y + th / 2 + pad_y,
    }
}

fn rasterize_annotation_shapes(canvas: &mut Canvas, ann: &Annotation) {
    match ann {
        Annotation::Pen {
            points,
            color: col,
            thickness,
        } => {
            if points.len() == 1 {
                canvas.draw_circle(points[0].0, points[0].1, *thickness * 0.5, *col);
            } else {
                for seg in points.windows(2) {
                    canvas.draw_segment(seg[0].0, seg[0].1, seg[1].0, seg[1].1, *thickness, *col);
                }
            }
        }
        Annotation::Highlighter {
            points,
            color: col,
            thickness,
        } => {
            draw_translucent_polyline(canvas, points, *thickness, *col, 0.36);
        }
        Annotation::Line {
            x0,
            y0,
            x1,
            y1,
            color: col,
            thickness,
        } => {
            canvas.draw_segment(*x0, *y0, *x1, *y1, *thickness, *col);
        }
        Annotation::Arrow {
            x0,
            y0,
            x1,
            y1,
            color: col,
            thickness,
        } => {
            draw_arrow(canvas, *x0, *y0, *x1, *y1, *thickness, *col);
        }
        Annotation::Rect {
            rect,
            color: col,
            thickness,
        } => {
            draw_stroke_rect(canvas, *rect, *thickness, *col);
        }
        Annotation::Ellipse {
            rect,
            color: col,
            thickness,
        } => {
            draw_stroke_ellipse(canvas, *rect, *thickness, *col);
        }
        Annotation::Blur { rect, block_size } => {
            draw_mosaic_rect(canvas, *rect, *block_size);
        }
        Annotation::Step {
            cx,
            cy,
            color: col,
            radius,
            ..
        } => {
            canvas.draw_circle(
                *cx as f32,
                *cy as f32,
                (*radius as f32) + 1.5,
                color(255, 255, 255),
            );
            canvas.draw_circle(*cx as f32, *cy as f32, *radius as f32, *col);
        }
        Annotation::Text { .. } => {}
    }
}

fn draw_arrow(
    canvas: &mut Canvas,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    thickness: f32,
    col: COLORREF,
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let head_len = (thickness * 3.8).clamp(12.0, 38.0).min(len * 0.65);
    let head_half_w = head_len * 0.48;

    let base_x = x1 - ux * head_len;
    let base_y = y1 - uy * head_len;
    canvas.draw_segment(x0, y0, base_x, base_y, thickness, col);

    let px = -uy;
    let py = ux;
    let lx = base_x + px * head_half_w;
    let ly = base_y + py * head_half_w;
    let rx = base_x - px * head_half_w;
    let ry = base_y - py * head_half_w;

    canvas.draw_segment(x1, y1, lx, ly, (thickness * 0.85).max(1.8), col);
    canvas.draw_segment(x1, y1, rx, ry, (thickness * 0.85).max(1.8), col);
    let mid_x = (lx + rx) * 0.5;
    let mid_y = (ly + ry) * 0.5;
    canvas.draw_segment(mid_x, mid_y, x1, y1, (thickness * 1.15).max(2.0), col);
}

fn draw_stroke_rect(canvas: &mut Canvas, rect: RECT, thickness: f32, col: COLORREF) {
    let l = rect.left as f32;
    let t = rect.top as f32;
    let r = rect.right as f32;
    let b = rect.bottom as f32;
    canvas.draw_segment(l, t, r, t, thickness, col);
    canvas.draw_segment(r, t, r, b, thickness, col);
    canvas.draw_segment(r, b, l, b, thickness, col);
    canvas.draw_segment(l, b, l, t, thickness, col);
}

fn draw_stroke_ellipse(canvas: &mut Canvas, rect: RECT, thickness: f32, col: COLORREF) {
    let rx = (rect.right - rect.left) as f32 * 0.5;
    let ry = (rect.bottom - rect.top) as f32 * 0.5;
    if rx < 1.5 || ry < 1.5 {
        return;
    }
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let steps = ((rx + ry) * 0.55).clamp(28.0, 140.0) as usize;
    let tau = std::f32::consts::TAU;
    for i in 0..steps {
        let a0 = (i as f32 / steps as f32) * tau;
        let a1 = ((i + 1) as f32 / steps as f32) * tau;
        canvas.draw_segment(
            cx + rx * a0.cos(),
            cy + ry * a0.sin(),
            cx + rx * a1.cos(),
            cy + ry * a1.sin(),
            thickness,
            col,
        );
    }
}

fn draw_translucent_polyline(
    canvas: &mut Canvas,
    points: &[(f32, f32)],
    thickness: f32,
    col: COLORREF,
    opacity: f32,
) {
    if points.is_empty() {
        return;
    }
    let half_w = (thickness * 0.5).max(1.0);
    let pad = half_w + 1.5;

    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(x, y) in points {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }

    let bx0 = ((min_x - pad).floor() as i32).max(0);
    let by0 = ((min_y - pad).floor() as i32).max(0);
    let bx1 = ((max_x + pad).ceil() as i32).min(canvas.width);
    let by1 = ((max_y + pad).ceil() as i32).min(canvas.height);
    if bx0 >= bx1 || by0 >= by1 {
        return;
    }

    let bw = (bx1 - bx0) as usize;
    let bh = (by1 - by0) as usize;
    let mut cov_buf = vec![0u8; bw.saturating_mul(bh)];

    let mut raster_seg = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let sx0 = ((x0.min(x1) - pad).floor() as i32).max(bx0);
        let sy0 = ((y0.min(y1) - pad).floor() as i32).max(by0);
        let sx1 = ((x0.max(x1) + pad).ceil() as i32).min(bx1);
        let sy1 = ((y0.max(y1) + pad).ceil() as i32).min(by1);
        if sx0 >= sx1 || sy0 >= sy1 {
            return;
        }
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len_sq = dx * dx + dy * dy;
        for y in sy0..sy1 {
            let py = y as f32 + 0.5;
            let local_row = ((y - by0) as usize) * bw;
            for x in sx0..sx1 {
                let px = x as f32 + 0.5;
                let wx = px - x0;
                let wy = py - y0;
                let t = if len_sq > 1e-6 {
                    ((wx * dx + wy * dy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cx = wx - dx * t;
                let cy = wy - dy * t;
                let dist = (cx * cx + cy * cy).sqrt() - half_w;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let cov_u8 = (cov * 255.0).round() as u8;
                let idx = local_row + (x - bx0) as usize;
                if cov_u8 > cov_buf[idx] {
                    cov_buf[idx] = cov_u8;
                }
            }
        }
    };

    if points.len() == 1 {
        raster_seg(points[0].0, points[0].1, points[0].0, points[0].1);
    } else {
        for seg in points.windows(2) {
            raster_seg(seg[0].0, seg[0].1, seg[1].0, seg[1].1);
        }
    }

    let sr = (col.0 & 0xFF) as f32;
    let sg = ((col.0 >> 8) & 0xFF) as f32;
    let sb = ((col.0 >> 16) & 0xFF) as f32;
    let stride = canvas.width as usize;

    for ly in 0..bh {
        let row_local = ly * bw;
        let row_canvas = ((by0 as usize) + ly) * stride + (bx0 as usize);
        for lx in 0..bw {
            let c = cov_buf[row_local + lx];
            if c == 0 {
                continue;
            }
            let cov = (c as f32 / 255.0) * opacity;
            let idx = row_canvas + lx;
            let dst = canvas.pixels[idx];
            let db = (dst & 0xFF) as f32;
            let dg = ((dst >> 8) & 0xFF) as f32;
            let dr = ((dst >> 16) & 0xFF) as f32;
            let inv = 1.0 - cov;
            let r = (dr * inv + sr * cov).round().clamp(0.0, 255.0) as u32;
            let g = (dg * inv + sg * cov).round().clamp(0.0, 255.0) as u32;
            let b = (db * inv + sb * cov).round().clamp(0.0, 255.0) as u32;
            canvas.pixels[idx] = b | (g << 8) | (r << 16) | 0xFF00_0000;
        }
    }
}

fn draw_mosaic_rect(canvas: &mut Canvas, rect: RECT, block_size: i32) {
    let x0 = rect.left.clamp(0, canvas.width);
    let y0 = rect.top.clamp(0, canvas.height);
    let x1 = rect.right.clamp(0, canvas.width);
    let y1 = rect.bottom.clamp(0, canvas.height);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let bs = block_size.max(4);
    let stride = canvas.width as usize;

    let mut by = y0;
    while by < y1 {
        let block_y1 = (by + bs).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let block_x1 = (bx + bs).min(x1);
            let mut sum_r: u64 = 0;
            let mut sum_g: u64 = 0;
            let mut sum_b: u64 = 0;
            let mut count: u64 = 0;

            for y in by..block_y1 {
                let row_off = (y as usize) * stride;
                for x in bx..block_x1 {
                    let px = canvas.pixels[row_off + x as usize];
                    sum_b += (px & 0xFF) as u64;
                    sum_g += ((px >> 8) & 0xFF) as u64;
                    sum_r += ((px >> 16) & 0xFF) as u64;
                    count += 1;
                }
            }

            if count > 0 {
                let avg = ((sum_b / count) as u32)
                    | (((sum_g / count) as u32) << 8)
                    | (((sum_r / count) as u32) << 16)
                    | 0xFF00_0000;
                for y in by..block_y1 {
                    let row_off = (y as usize) * stride;
                    for x in bx..block_x1 {
                        canvas.pixels[row_off + x as usize] = avg;
                    }
                }
            }
            bx = block_x1;
        }
        by = block_y1;
    }
}

fn draw_dashed_rect(canvas: &mut Canvas, rect: RECT, col: COLORREF) {
    let l = rect.left as f32;
    let t = rect.top as f32;
    let r = rect.right as f32;
    let b = rect.bottom as f32;
    draw_dashed_segment(canvas, l, t, r, t, col);
    draw_dashed_segment(canvas, r, t, r, b, col);
    draw_dashed_segment(canvas, r, b, l, b, col);
    draw_dashed_segment(canvas, l, b, l, t, col);
}

fn draw_dashed_segment(canvas: &mut Canvas, x0: f32, y0: f32, x1: f32, y1: f32, col: COLORREF) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let dash = 5.0;
    let gap = 4.0;
    let mut t = 0.0;
    while t < len {
        let t1 = (t + dash).min(len);
        canvas.draw_segment(x0 + ux * t, y0 + uy * t, x0 + ux * t1, y0 + uy * t1, 1.3, col);
        t += dash + gap;
    }
}

fn draw_tool_glyph(canvas: &mut Canvas, rect: RECT, tool: Tool, scale: f32, col: COLORREF) {
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let st = (1.5 * scale).max(1.2);
    let d = 5.5 * scale;
    match tool {
        Tool::Select => {
            // Classic pointer cursor triangle + tail
            let x0 = cx - d * 0.55;
            let y0 = cy - d * 0.85;
            let x1 = cx - d * 0.55;
            let y1 = cy + d * 0.75;
            let x2 = cx + d * 0.65;
            let y2 = cy + d * 0.15;
            canvas.draw_segment(x0, y0, x1, y1, st, col);
            canvas.draw_segment(x0, y0, x2, y2, st, col);
            canvas.draw_segment(x1, y1, cx - d * 0.05, cy + d * 0.35, st, col);
            canvas.draw_segment(cx - d * 0.05, cy + d * 0.35, x2, y2, st, col);
            canvas.draw_segment(
                cx + d * 0.05,
                cy + d * 0.42,
                cx + d * 0.48,
                cy + d * 0.95,
                st,
                col,
            );
        }
        Tool::Cutout => {
            let l = cx - d * 0.85;
            let t = cy - d * 0.78;
            let r = cx + d * 0.85;
            let b = cy + d * 0.78;
            draw_dashed_segment(canvas, l, t, r, t, col);
            draw_dashed_segment(canvas, r, t, r, b, col);
            draw_dashed_segment(canvas, r, b, l, b, col);
            draw_dashed_segment(canvas, l, b, l, t, col);
        }
        Tool::Pen => {
            canvas.draw_segment(cx - d, cy + d * 0.7, cx - d * 0.2, cy - d * 0.4, st, col);
            canvas.draw_segment(cx - d * 0.2, cy - d * 0.4, cx + d * 0.3, cy + d * 0.4, st, col);
            canvas.draw_segment(cx + d * 0.3, cy + d * 0.4, cx + d, cy - d * 0.7, st, col);
        }
        Tool::Highlighter => {
            canvas.draw_segment(cx - d, cy + d * 0.5, cx + d, cy - d * 0.5, st * 2.2, col);
        }
        Tool::Arrow => {
            draw_arrow(canvas, cx - d, cy + d, cx + d, cy - d, st, col);
        }
        Tool::Line => {
            canvas.draw_segment(cx - d, cy + d, cx + d, cy - d, st, col);
        }
        Tool::Rect => {
            let r = RECT {
                left: (cx - d) as i32,
                top: (cy - d * 0.78) as i32,
                right: (cx + d) as i32,
                bottom: (cy + d * 0.78) as i32,
            };
            draw_stroke_rect(canvas, r, st, col);
        }
        Tool::Ellipse => {
            let r = RECT {
                left: (cx - d) as i32,
                top: (cy - d * 0.8) as i32,
                right: (cx + d) as i32,
                bottom: (cy + d * 0.8) as i32,
            };
            draw_stroke_ellipse(canvas, r, st, col);
        }
        Tool::Blur => {
            let cell = (3.4 * scale).max(2.0);
            for (gx, gy) in [(-1.0, -1.0), (0.1, 0.1), (-1.0, 0.1), (0.1, -1.0)] {
                let c = if (gx < 0.0) == (gy < 0.0) {
                    col
                } else {
                    COL_TEXT_MUTED
                };
                let r = RECT {
                    left: (cx + gx * cell) as i32,
                    top: (cy + gy * cell) as i32,
                    right: (cx + (gx + 0.9) * cell) as i32,
                    bottom: (cy + (gy + 0.9) * cell) as i32,
                };
                canvas.draw_rounded_box(r, 0.5, c, None);
            }
        }
        Tool::Step => {
            let r = RECT {
                left: (cx - d * 1.15) as i32,
                top: (cy - d * 1.15) as i32,
                right: (cx + d * 1.15) as i32,
                bottom: (cy + d * 1.15) as i32,
            };
            draw_stroke_ellipse(canvas, r, st * 0.9, col);
        }
        Tool::Text => {}
    }
}

fn draw_history_glyph(canvas: &mut Canvas, rect: RECT, is_undo: bool, scale: f32, col: COLORREF) {
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let st = (1.5 * scale).max(1.2);
    let dir = if is_undo { -1.0 } else { 1.0 };
    let w = 4.6 * scale;
    let h = 2.6 * scale;
    canvas.draw_segment(cx - dir * w, cy - h * 0.5, cx + dir * w, cy - h * 0.5, st, col);
    canvas.draw_segment(
        cx + dir * w,
        cy - h * 0.5,
        cx + dir * w * 0.35,
        cy - h * 1.6,
        st,
        col,
    );
    canvas.draw_segment(
        cx + dir * w,
        cy - h * 0.5,
        cx + dir * w * 0.35,
        cy + h * 0.6,
        st,
        col,
    );
    canvas.draw_segment(cx - dir * w, cy - h * 0.5, cx - dir * w, cy + h * 1.2, st, col);
    canvas.draw_segment(cx - dir * w, cy + h * 1.2, cx, cy + h * 1.2, st, col);
}

fn draw_delete_glyph(canvas: &mut Canvas, rect: RECT, scale: f32, col: COLORREF) {
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let st = (1.45 * scale).max(1.2);
    let d = 4.4 * scale;
    canvas.draw_segment(cx - d, cy - d, cx + d, cy + d, st, col);
    canvas.draw_segment(cx + d, cy - d, cx - d, cy + d, st, col);
}

fn draw_crop_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let st = (1.45 * scale).max(1.2);
    let r = 4.2 * scale;
    let tail = 2.6 * scale;
    // Top-left L corner + horizontal/vertical overshoot tails
    canvas.draw_segment(cx - r - tail, cy - r, cx + r, cy - r, st, col);
    canvas.draw_segment(cx - r, cy - r - tail, cx - r, cy + r, st, col);
    // Bottom-right L corner + horizontal/vertical overshoot tails
    canvas.draw_segment(cx - r, cy + r, cx + r + tail, cy + r, st, col);
    canvas.draw_segment(cx + r, cy - r, cx + r, cy + r + tail, st, col);
}

fn draw_crop_overlay(canvas: &mut Canvas, fit_rect: RECT, crop_vr: RECT, dpi: i32) {
    let cw = canvas.width;
    let ch = canvas.height;
    let fl = fit_rect.left.clamp(0, cw);
    let ft = fit_rect.top.clamp(0, ch);
    let fr = fit_rect.right.clamp(fl, cw);
    let fb = fit_rect.bottom.clamp(ft, ch);
    let cl = crop_vr.left.clamp(fl, fr);
    let ct = crop_vr.top.clamp(ft, fb);
    let cr = crop_vr.right.clamp(cl, fr);
    let cb = crop_vr.bottom.clamp(ct, fb);

    // 55% dark scrim on the regions of `fit_rect` outside `crop_vr`
    for py in ft..fb {
        let row = (py as usize) * (cw as usize);
        let in_y = py >= ct && py < cb;
        for px in fl..fr {
            if in_y && px >= cl && px < cr {
                continue;
            }
            let idx = row + px as usize;
            let p = canvas.pixels[idx];
            let b = ((p & 0xFF) * 42) / 100;
            let g = (((p >> 8) & 0xFF) * 42) / 100;
            let r = (((p >> 16) & 0xFF) * 42) / 100;
            canvas.pixels[idx] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
        }
    }

    let box_w = cr - cl;
    let box_h = cb - ct;
    // Rule-of-thirds grid lines blended subtly over crop interior
    if box_w >= 24 && box_h >= 24 {
        let x1 = cl + box_w / 3;
        let x2 = cl + (box_w * 2) / 3;
        let y1 = ct + box_h / 3;
        let y2 = ct + (box_h * 2) / 3;
        let blend_grid = |canvas: &mut Canvas, px: i32, py: i32| {
            if px < 0 || px >= canvas.width || py < 0 || py >= canvas.height {
                return;
            }
            let idx = (py as usize) * (canvas.width as usize) + (px as usize);
            let p = canvas.pixels[idx];
            let b = (((p & 0xFF) * 70 + 255 * 30) / 100).min(255);
            let g = ((((p >> 8) & 0xFF) * 70 + 255 * 30) / 100).min(255);
            let r = ((((p >> 16) & 0xFF) * 70 + 255 * 30) / 100).min(255);
            canvas.pixels[idx] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
        };
        for gx in [x1, x2] {
            for py in ct..cb {
                blend_grid(canvas, gx, py);
            }
        }
        for gy in [y1, y2] {
            for px in cl..cr {
                blend_grid(canvas, px, gy);
            }
        }
    }

    let scale_f = dpi as f32 / 96.0;
    let border_col = color(255, 255, 255);
    let accent_col = color(184, 169, 255);
    let flf = cl as f32;
    let ftf = ct as f32;
    let frf = cr as f32;
    let fbf = cb as f32;
    let bw = (1.3 * scale_f).max(1.2);
    canvas.draw_segment(flf, ftf, frf, ftf, bw, border_col);
    canvas.draw_segment(frf, ftf, frf, fbf, bw, border_col);
    canvas.draw_segment(frf, fbf, flf, fbf, bw, border_col);
    canvas.draw_segment(flf, fbf, flf, ftf, bw, border_col);

    // 8 crisp corner brackets & side handles
    let arm = (11.0 * scale_f).min(box_w as f32 * 0.35).min(box_h as f32 * 0.35).max(4.0);
    let h_st = (2.8 * scale_f).max(2.2);
    // NW
    canvas.draw_segment(flf, ftf, flf + arm, ftf, h_st, accent_col);
    canvas.draw_segment(flf, ftf, flf, ftf + arm, h_st, accent_col);
    // NE
    canvas.draw_segment(frf - arm, ftf, frf, ftf, h_st, accent_col);
    canvas.draw_segment(frf, ftf, frf, ftf + arm, h_st, accent_col);
    // SE
    canvas.draw_segment(frf - arm, fbf, frf, fbf, h_st, accent_col);
    canvas.draw_segment(frf, fbf - arm, frf, fbf, h_st, accent_col);
    // SW
    canvas.draw_segment(flf, fbf, flf + arm, fbf, h_st, accent_col);
    canvas.draw_segment(flf, fbf - arm, flf, fbf, h_st, accent_col);

    // Side midpoint bars
    let mx = (flf + frf) * 0.5;
    let my = (ftf + fbf) * 0.5;
    let bar = (7.0 * scale_f).min(box_w as f32 * 0.25).min(box_h as f32 * 0.25).max(3.0);
    canvas.draw_segment(mx - bar, ftf, mx + bar, ftf, h_st, border_col);
    canvas.draw_segment(mx - bar, fbf, mx + bar, fbf, h_st, border_col);
    canvas.draw_segment(flf, my - bar, flf, my + bar, h_st, border_col);
    canvas.draw_segment(frf, my - bar, frf, my + bar, h_st, border_col);
}

#[inline]
fn clamp_crop_rect(r: RECT, img_w: i32, img_h: i32) -> RECT {
    let norm = normalize_rect(r.left, r.top, r.right, r.bottom);
    let max_l = (img_w - 4).max(0);
    let max_t = (img_h - 4).max(0);
    let left = norm.left.clamp(0, max_l);
    let top = norm.top.clamp(0, max_t);
    let min_r = (left + 4).min(img_w.max(0));
    let min_b = (top + 4).min(img_h.max(0));
    RECT {
        left,
        top,
        right: norm.right.clamp(min_r, img_w.max(min_r)),
        bottom: norm.bottom.clamp(min_b, img_h.max(min_b)),
    }
}

fn crop_annotations_in_place(
    annotations: &mut Vec<Annotation>,
    cl: i32,
    ct: i32,
    cw: i32,
    ch: i32,
) {
    let cl_f = cl as f32;
    let ct_f = ct as f32;
    annotations.retain_mut(|ann| {
        match ann {
            Annotation::Arrow { x0, y0, x1, y1, .. }
            | Annotation::Line { x0, y0, x1, y1, .. } => {
                *x0 -= cl_f;
                *y0 -= ct_f;
                *x1 -= cl_f;
                *y1 -= ct_f;
            }
            Annotation::Rect { rect, .. }
            | Annotation::Ellipse { rect, .. }
            | Annotation::Blur { rect, .. } => {
                *rect = offset_rect(*rect, -cl, -ct);
            }
            Annotation::Pen { points, .. } | Annotation::Highlighter { points, .. } => {
                for p in points.iter_mut() {
                    p.0 -= cl_f;
                    p.1 -= ct_f;
                }
            }
            Annotation::Text {
                x,
                y,
                cached_rect,
                ..
            } => {
                *x -= cl;
                *y -= ct;
                if cached_rect.right > cached_rect.left && cached_rect.bottom > cached_rect.top {
                    *cached_rect = offset_rect(*cached_rect, -cl, -ct);
                }
            }
            Annotation::Step { cx, cy, .. } => {
                *cx -= cl;
                *cy -= ct;
            }
        }
        let b = ann.bounding_rect();
        b.right > 0 && b.left < cw && b.bottom > 0 && b.top < ch
    });
}

#[inline]
fn point_to_segment_dist(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq > 1e-6 {
        (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (px - (x0 + dx * t)).hypot(py - (y0 + dy * t))
}

#[inline]
fn normalize_rect(x0: i32, y0: i32, x1: i32, y1: i32) -> RECT {
    RECT {
        left: x0.min(x1),
        top: y0.min(y1),
        right: x0.max(x1),
        bottom: y0.max(y1),
    }
}

#[inline]
fn offset_rect(r: RECT, dx: i32, dy: i32) -> RECT {
    RECT {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right + dx,
        bottom: r.bottom + dy,
    }
}

fn apply_resize_handle(
    orig: RECT,
    handle: ResizeHandle,
    x: i32,
    y: i32,
    max_w: i32,
    max_h: i32,
) -> RECT {
    let mut l = orig.left;
    let mut t = orig.top;
    let mut r = orig.right;
    let mut b = orig.bottom;
    match handle {
        ResizeHandle::NW => {
            l = x;
            t = y;
        }
        ResizeHandle::N => t = y,
        ResizeHandle::NE => {
            r = x;
            t = y;
        }
        ResizeHandle::E => r = x,
        ResizeHandle::SE => {
            r = x;
            b = y;
        }
        ResizeHandle::S => b = y,
        ResizeHandle::SW => {
            l = x;
            b = y;
        }
        ResizeHandle::W => l = x,
    }
    let norm = normalize_rect(l, t, r, b);
    let max_l = (max_w - 4).max(0);
    let max_t = (max_h - 4).max(0);
    let left = norm.left.clamp(0, max_l);
    let top = norm.top.clamp(0, max_t);
    let min_r = (left + 4).min(max_w.max(0));
    let min_b = (top + 4).min(max_h.max(0));
    RECT {
        left,
        top,
        right: norm.right.clamp(min_r, max_w.max(min_r)),
        bottom: norm.bottom.clamp(min_b, max_h.max(min_b)),
    }
}

fn snap_angle_45(x0: f32, y0: f32, x1: f32, y1: f32) -> (f32, f32) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let dist = dx.hypot(dy);
    if dist < 1.0 {
        return (x1, y1);
    }
    let angle = dy.atan2(dx);
    let step = std::f32::consts::FRAC_PI_4;
    let snapped = (angle / step).round() * step;
    (x0 + dist * snapped.cos(), y0 + dist * snapped.sin())
}

#[inline]
unsafe fn is_vk_down(vk: u16) -> bool {
    (GetKeyState(vk as i32) as u16 & 0x8000) != 0
}

fn surface_to_argb_vec(surface: io::PixelSurface) -> (i32, i32, Vec<u32>) {
    let w = surface.width.max(1) as i32;
    let h = surface.height.max(1) as i32;
    let total = (w as usize).saturating_mul(h as usize);
    let mut pixels = vec![0u32; total];
    match surface.pixels {
        io::PixelBuffer::Bgr24(buf) => {
            for (dst, chunk) in pixels.iter_mut().zip(buf.chunks_exact(3)) {
                *dst = 0xFF00_0000
                    | ((chunk[2] as u32) << 16)
                    | ((chunk[1] as u32) << 8)
                    | (chunk[0] as u32);
            }
        }
        io::PixelBuffer::Bgra32(buf) => {
            for (dst, chunk) in pixels.iter_mut().zip(buf.chunks_exact(4)) {
                *dst = ((chunk[3] as u32) << 24)
                    | ((chunk[2] as u32) << 16)
                    | ((chunk[1] as u32) << 8)
                    | (chunk[0] as u32);
            }
        }
    }
    (w, h, pixels)
}

fn argb_vec_to_surface(w: i32, h: i32, pixels: &[u32]) -> io::PixelSurface {
    let uw = w.max(1) as u32;
    let uh = h.max(1) as u32;
    let expected = (uw as usize).saturating_mul(uh as usize);
    let has_alpha = pixels.iter().take(expected).any(|&px| (px >> 24) != 0xFF);
    if has_alpha {
        let mut out = Vec::with_capacity(expected.saturating_mul(4));
        for &px in pixels.iter().take(expected) {
            out.push((px & 0xFF) as u8);
            out.push(((px >> 8) & 0xFF) as u8);
            out.push(((px >> 16) & 0xFF) as u8);
            out.push(((px >> 24) & 0xFF) as u8);
        }
        out.resize(expected.saturating_mul(4), 0);
        io::PixelSurface {
            width: uw,
            height: uh,
            pixels: io::PixelBuffer::Bgra32(out),
        }
    } else {
        let mut out = Vec::with_capacity(expected.saturating_mul(3));
        for &px in pixels.iter().take(expected) {
            out.push((px & 0xFF) as u8);
            out.push(((px >> 8) & 0xFF) as u8);
            out.push(((px >> 16) & 0xFF) as u8);
        }
        out.resize(expected.saturating_mul(3), 0);
        io::PixelSurface {
            width: uw,
            height: uh,
            pixels: io::PixelBuffer::Bgr24(out),
        }
    }
}

#[inline]
fn sample_argb_bilinear(src: &[u32], sw: i32, sh: i32, fx: f32, fy: f32) -> (u8, u8, u8, u8) {
    let x = fx.clamp(0.0, (sw - 1).max(0) as f32);
    let y = fy.clamp(0.0, (sh - 1).max(0) as f32);
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let x1 = (x0 + 1).min(sw - 1);
    let y1 = (y0 + 1).min(sh - 1);
    let tx = x - x0 as f32;
    let ty = y - y0 as f32;

    let sw_u = sw as usize;
    let p00 = src[(y0 as usize) * sw_u + (x0 as usize)];
    let p10 = src[(y0 as usize) * sw_u + (x1 as usize)];
    let p01 = src[(y1 as usize) * sw_u + (x0 as usize)];
    let p11 = src[(y1 as usize) * sw_u + (x1 as usize)];

    let w00 = (1.0 - tx) * (1.0 - ty);
    let w10 = tx * (1.0 - ty);
    let w01 = (1.0 - tx) * ty;
    let w11 = tx * ty;

    let a00 = ((p00 >> 24) & 0xFF) as f32 * w00;
    let a10 = ((p10 >> 24) & 0xFF) as f32 * w10;
    let a01 = ((p01 >> 24) & 0xFF) as f32 * w01;
    let a11 = ((p11 >> 24) & 0xFF) as f32 * w11;
    let sum_a = a00 + a10 + a01 + a11;
    if sum_a <= 1e-4 {
        return (0, 0, 0, 0);
    }

    let r = (((p00 >> 16) & 0xFF) as f32 * a00
        + ((p10 >> 16) & 0xFF) as f32 * a10
        + ((p01 >> 16) & 0xFF) as f32 * a01
        + ((p11 >> 16) & 0xFF) as f32 * a11)
        / sum_a;
    let g = (((p00 >> 8) & 0xFF) as f32 * a00
        + ((p10 >> 8) & 0xFF) as f32 * a10
        + ((p01 >> 8) & 0xFF) as f32 * a01
        + ((p11 >> 8) & 0xFF) as f32 * a11)
        / sum_a;
    let b = ((p00 & 0xFF) as f32 * a00
        + (p10 & 0xFF) as f32 * a10
        + (p01 & 0xFF) as f32 * a01
        + (p11 & 0xFF) as f32 * a11)
        / sum_a;

    (
        r.round().clamp(0.0, 255.0) as u8,
        g.round().clamp(0.0, 255.0) as u8,
        b.round().clamp(0.0, 255.0) as u8,
        sum_a.round().clamp(0.0, 255.0) as u8,
    )
}

#[inline]
fn porter_duff_over(dst: u32, sr: u8, sg: u8, sb: u8, sa: u8) -> u32 {
    if sa == 0 {
        return dst;
    }
    if sa == 255 {
        return 0xFF00_0000 | ((sr as u32) << 16) | ((sg as u32) << 8) | (sb as u32);
    }
    let da = (dst >> 24) & 0xFF;
    if da == 0 {
        return ((sa as u32) << 24) | ((sr as u32) << 16) | ((sg as u32) << 8) | (sb as u32);
    }
    let sa_f = sa as f32 / 255.0;
    let da_f = da as f32 / 255.0;
    let inv_sa = 1.0 - sa_f;
    let out_a = sa_f + da_f * inv_sa;
    if out_a <= 1e-6 {
        return 0;
    }
    let dr = ((dst >> 16) & 0xFF) as f32;
    let dg = ((dst >> 8) & 0xFF) as f32;
    let db = (dst & 0xFF) as f32;
    let r = ((sr as f32 * sa_f + dr * da_f * inv_sa) / out_a)
        .round()
        .clamp(0.0, 255.0) as u32;
    let g = ((sg as f32 * sa_f + dg * da_f * inv_sa) / out_a)
        .round()
        .clamp(0.0, 255.0) as u32;
    let b = ((sb as f32 * sa_f + db * da_f * inv_sa) / out_a)
        .round()
        .clamp(0.0, 255.0) as u32;
    let a = (out_a * 255.0).round().clamp(0.0, 255.0) as u32;
    (a << 24) | (r << 16) | (g << 8) | b
}

fn composite_floating_layer(dst: &mut [u32], dst_w: i32, dst_h: i32, layer: &FloatingLayer) {
    if dst_w <= 0 || dst_h <= 0 || layer.orig_w <= 0 || layer.orig_h <= 0 {
        return;
    }
    let dw = layer.dest_rect.right - layer.dest_rect.left;
    let dh = layer.dest_rect.bottom - layer.dest_rect.top;
    if dw <= 0 || dh <= 0 {
        return;
    }
    let Some(needed_src) = (layer.orig_w as usize).checked_mul(layer.orig_h as usize) else {
        return;
    };
    if layer.pixels.len() < needed_src {
        return;
    }
    let Some(needed_dst) = (dst_w as usize).checked_mul(dst_h as usize) else {
        return;
    };
    if dst.len() < needed_dst {
        return;
    }

    let x0 = layer.dest_rect.left.max(0);
    let y0 = layer.dest_rect.top.max(0);
    let x1 = layer.dest_rect.right.min(dst_w);
    let y1 = layer.dest_rect.bottom.min(dst_h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let exact_1to1 = dw == layer.orig_w && dh == layer.orig_h;
    let dst_w_u = dst_w as usize;
    let sw_u = layer.orig_w as usize;
    let sx_scale = layer.orig_w as f32 / dw as f32;
    let sy_scale = layer.orig_h as f32 / dh as f32;

    for dy in y0..y1 {
        let dst_row = (dy as usize) * dst_w_u;
        if exact_1to1 {
            let sy = (dy - layer.dest_rect.top) as usize;
            let src_row = sy * sw_u;
            for dx in x0..x1 {
                let sx = (dx - layer.dest_rect.left) as usize;
                let spx = layer.pixels[src_row + sx];
                let sa = ((spx >> 24) & 0xFF) as u8;
                let sr = ((spx >> 16) & 0xFF) as u8;
                let sg = ((spx >> 8) & 0xFF) as u8;
                let sb = (spx & 0xFF) as u8;
                let idx = dst_row + dx as usize;
                dst[idx] = porter_duff_over(dst[idx], sr, sg, sb, sa);
            }
        } else {
            let fy = ((dy - layer.dest_rect.top) as f32 + 0.5) * sy_scale - 0.5;
            for dx in x0..x1 {
                let fx = ((dx - layer.dest_rect.left) as f32 + 0.5) * sx_scale - 0.5;
                let (sr, sg, sb, sa) =
                    sample_argb_bilinear(&layer.pixels, layer.orig_w, layer.orig_h, fx, fy);
                let idx = dst_row + dx as usize;
                dst[idx] = porter_duff_over(dst[idx], sr, sg, sb, sa);
            }
        }
    }
}

fn render_floating_surface(layer: &FloatingLayer) -> io::PixelSurface {
    let w = (layer.dest_rect.right - layer.dest_rect.left).max(1);
    let h = (layer.dest_rect.bottom - layer.dest_rect.top).max(1);
    if w == layer.orig_w && h == layer.orig_h {
        return argb_vec_to_surface(w, h, &layer.pixels);
    }
    let total = (w as usize).saturating_mul(h as usize);
    let mut out = vec![0u32; total];
    let sx_scale = layer.orig_w.max(1) as f32 / w as f32;
    let sy_scale = layer.orig_h.max(1) as f32 / h as f32;
    for y in 0..h {
        let fy = (y as f32 + 0.5) * sy_scale - 0.5;
        let row = (y as usize) * (w as usize);
        for x in 0..w {
            let fx = (x as f32 + 0.5) * sx_scale - 0.5;
            let (r, g, b, a) =
                sample_argb_bilinear(&layer.pixels, layer.orig_w.max(1), layer.orig_h.max(1), fx, fy);
            out[row + x as usize] =
                ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
        }
    }
    argb_vec_to_surface(w, h, &out)
}

fn extract_rect_surface(
    src_pixels: &[u32],
    img_w: i32,
    img_h: i32,
    rect: RECT,
) -> Option<io::PixelSurface> {
    let x0 = rect.left.clamp(0, img_w);
    let y0 = rect.top.clamp(0, img_h);
    let x1 = rect.right.clamp(x0, img_w);
    let y1 = rect.bottom.clamp(y0, img_h);
    let rw = x1 - x0;
    let rh = y1 - y0;
    if rw <= 0 || rh <= 0 {
        return None;
    }
    let needed = (img_w as usize).checked_mul(img_h as usize)?;
    if src_pixels.len() < needed {
        return None;
    }
    let mut sub = Vec::with_capacity((rw as usize).saturating_mul(rh as usize));
    let stride = img_w as usize;
    for y in y0..y1 {
        let off = (y as usize) * stride;
        sub.extend_from_slice(&src_pixels[off + x0 as usize..off + x1 as usize]);
    }
    Some(argb_vec_to_surface(rw, rh, &sub))
}

fn apply_floating_resize_handle(
    orig: RECT,
    handle: ResizeHandle,
    ix: i32,
    iy: i32,
    keep_aspect: bool,
) -> RECT {
    const MIN_SIZE: i32 = 8;
    let mut l = orig.left;
    let mut t = orig.top;
    let mut r = orig.right;
    let mut b = orig.bottom;

    match handle {
        ResizeHandle::NW => {
            l = ix.min(orig.right - MIN_SIZE);
            t = iy.min(orig.bottom - MIN_SIZE);
        }
        ResizeHandle::N => {
            t = iy.min(orig.bottom - MIN_SIZE);
        }
        ResizeHandle::NE => {
            r = ix.max(orig.left + MIN_SIZE);
            t = iy.min(orig.bottom - MIN_SIZE);
        }
        ResizeHandle::E => {
            r = ix.max(orig.left + MIN_SIZE);
        }
        ResizeHandle::SE => {
            r = ix.max(orig.left + MIN_SIZE);
            b = iy.max(orig.top + MIN_SIZE);
        }
        ResizeHandle::S => {
            b = iy.max(orig.top + MIN_SIZE);
        }
        ResizeHandle::SW => {
            l = ix.min(orig.right - MIN_SIZE);
            b = iy.max(orig.top + MIN_SIZE);
        }
        ResizeHandle::W => {
            l = ix.min(orig.right - MIN_SIZE);
        }
    }

    if keep_aspect {
        let orig_w = (orig.right - orig.left).max(1) as f32;
        let orig_h = (orig.bottom - orig.top).max(1) as f32;
        let aspect = orig_w / orig_h;
        let cur_w = (r - l).max(MIN_SIZE) as f32;
        let cur_h = (b - t).max(MIN_SIZE) as f32;

        match handle {
            ResizeHandle::N | ResizeHandle::S => {
                let target_w = (cur_h * aspect).round().max(MIN_SIZE as f32) as i32;
                let cx = (orig.left + orig.right) / 2;
                l = cx - target_w / 2;
                r = l + target_w;
            }
            ResizeHandle::E | ResizeHandle::W => {
                let target_h = (cur_w / aspect).round().max(MIN_SIZE as f32) as i32;
                let cy = (orig.top + orig.bottom) / 2;
                t = cy - target_h / 2;
                b = t + target_h;
            }
            ResizeHandle::NW | ResizeHandle::NE | ResizeHandle::SE | ResizeHandle::SW => {
                let sx = (cur_w / orig_w - 1.0).abs();
                let sy = (cur_h / orig_h - 1.0).abs();
                let (tw, th) = if sx >= sy {
                    let tw = cur_w.round().max(MIN_SIZE as f32) as i32;
                    let th = (tw as f32 / aspect).round().max(MIN_SIZE as f32) as i32;
                    (tw, th)
                } else {
                    let th = cur_h.round().max(MIN_SIZE as f32) as i32;
                    let tw = (th as f32 * aspect).round().max(MIN_SIZE as f32) as i32;
                    (tw, th)
                };
                match handle {
                    ResizeHandle::NW => {
                        l = orig.right - tw;
                        t = orig.bottom - th;
                    }
                    ResizeHandle::NE => {
                        r = orig.left + tw;
                        t = orig.bottom - th;
                    }
                    ResizeHandle::SE => {
                        r = orig.left + tw;
                        b = orig.top + th;
                    }
                    ResizeHandle::SW => {
                        l = orig.right - tw;
                        b = orig.top + th;
                    }
                    _ => {}
                }
            }
        }
    }

    RECT {
        left: l,
        top: t,
        right: r,
        bottom: b,
    }
}

fn draw_clipped_dashed_segment(
    canvas: &mut Canvas,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    clip_rect: RECT,
    col: COLORREF,
) {
    if x0 == x1 {
        if x0 < clip_rect.left || x0 > clip_rect.right {
            return;
        }
        let ya = y0.min(y1).max(clip_rect.top);
        let yb = y0.max(y1).min(clip_rect.bottom);
        if ya < yb {
            draw_dashed_segment(canvas, x0 as f32, ya as f32, x0 as f32, yb as f32, col);
        }
    } else if y0 == y1 {
        if y0 < clip_rect.top || y0 > clip_rect.bottom {
            return;
        }
        let xa = x0.min(x1).max(clip_rect.left);
        let xb = x0.max(x1).min(clip_rect.right);
        if xa < xb {
            draw_dashed_segment(canvas, xa as f32, y0 as f32, xb as f32, y0 as f32, col);
        }
    }
}

fn draw_selection_marquee(canvas: &mut Canvas, vr: RECT, clip_rect: RECT, dpi: i32) {
    if vr.right <= clip_rect.left
        || vr.left >= clip_rect.right
        || vr.bottom <= clip_rect.top
        || vr.top >= clip_rect.bottom
    {
        return;
    }
    let scale_f = dpi as f32 / 96.0;
    let l = vr.left.clamp(clip_rect.left, clip_rect.right) as f32;
    let t = vr.top.clamp(clip_rect.top, clip_rect.bottom) as f32;
    let r = vr.right.clamp(clip_rect.left, clip_rect.right) as f32;
    let b = vr.bottom.clamp(clip_rect.top, clip_rect.bottom) as f32;
    let bg_col = color(18, 22, 30);
    let bw = (1.1 * scale_f).max(1.0);
    if vr.top >= clip_rect.top && vr.top <= clip_rect.bottom {
        canvas.draw_segment(l, t, r, t, bw, bg_col);
    }
    if vr.bottom >= clip_rect.top && vr.bottom <= clip_rect.bottom {
        canvas.draw_segment(l, b, r, b, bw, bg_col);
    }
    if vr.left >= clip_rect.left && vr.left <= clip_rect.right {
        canvas.draw_segment(l, t, l, b, bw, bg_col);
    }
    if vr.right >= clip_rect.left && vr.right <= clip_rect.right {
        canvas.draw_segment(r, t, r, b, bw, bg_col);
    }

    let fg_col = color(255, 255, 255);
    draw_clipped_dashed_segment(canvas, vr.left, vr.top, vr.right, vr.top, clip_rect, fg_col);
    draw_clipped_dashed_segment(canvas, vr.right, vr.top, vr.right, vr.bottom, clip_rect, fg_col);
    draw_clipped_dashed_segment(canvas, vr.right, vr.bottom, vr.left, vr.bottom, clip_rect, fg_col);
    draw_clipped_dashed_segment(canvas, vr.left, vr.bottom, vr.left, vr.top, clip_rect, fg_col);
}

fn draw_floating_gizmo(canvas: &mut Canvas, vr: RECT, clip_rect: RECT, dpi: i32) {
    if vr.right <= clip_rect.left
        || vr.left >= clip_rect.right
        || vr.bottom <= clip_rect.top
        || vr.top >= clip_rect.bottom
    {
        return;
    }
    let scale_f = dpi as f32 / 96.0;
    let sq_half = ((4 * dpi + 48) / 96).max(3);
    draw_clipped_dashed_segment(canvas, vr.left, vr.top, vr.right, vr.top, clip_rect, COL_ACCENT);
    draw_clipped_dashed_segment(canvas, vr.right, vr.top, vr.right, vr.bottom, clip_rect, COL_ACCENT);
    draw_clipped_dashed_segment(canvas, vr.right, vr.bottom, vr.left, vr.bottom, clip_rect, COL_ACCENT);
    draw_clipped_dashed_segment(canvas, vr.left, vr.bottom, vr.left, vr.top, clip_rect, COL_ACCENT);

    let mx = (vr.left + vr.right) / 2;
    let my = (vr.top + vr.bottom) / 2;
    for (hx, hy) in [
        (vr.left, vr.top),
        (mx, vr.top),
        (vr.right, vr.top),
        (vr.right, my),
        (vr.right, vr.bottom),
        (mx, vr.bottom),
        (vr.left, vr.bottom),
        (vr.left, my),
    ] {
        if hx < clip_rect.left
            || hx > clip_rect.right
            || hy < clip_rect.top
            || hy > clip_rect.bottom
        {
            continue;
        }
        let hr = RECT {
            left: (hx - sq_half).max(clip_rect.left),
            top: (hy - sq_half).max(clip_rect.top),
            right: (hx + sq_half + 1).min(clip_rect.right),
            bottom: (hy + sq_half + 1).min(clip_rect.bottom),
        };
        if hr.right > hr.left && hr.bottom > hr.top {
            canvas.draw_rounded_box(
                hr,
                1.5,
                color(255, 255, 255),
                Some((COL_ACCENT, scale_f * 1.4)),
            );
        }
    }
}

fn draw_paste_glyph(canvas: &mut Canvas, rect: RECT, scale: f32, col: COLORREF) {
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let st = (1.4 * scale).max(1.2);
    let w = 4.5 * scale;
    let h = 5.4 * scale;
    let board = RECT {
        left: (cx - w) as i32,
        top: (cy - h * 0.72) as i32,
        right: (cx + w) as i32,
        bottom: (cy + h) as i32,
    };
    draw_stroke_rect(canvas, board, st, col);
    let clip = RECT {
        left: (cx - w * 0.45) as i32,
        top: (cy - h * 1.0) as i32,
        right: (cx + w * 0.45) as i32,
        bottom: (cy - h * 0.5) as i32,
    };
    draw_stroke_rect(canvas, clip, st, col);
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
