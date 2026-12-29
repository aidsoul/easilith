use super::d2d::EditorD2dRenderer;
use super::ops::{
    clamp_crop_rect, composite_floating_layer, crop_annotations_in_place, extract_rect_surface,
    offset_rect, point_to_segment_dist, render_floating_surface, surface_to_argb_vec,
};
use crate::config::{AppConfig, ScreenshotFormat};
use crate::icon::{render_rgba_for, AppIconKind};
use crate::ipc;
use crate::screenshots::{io, notify_screenshots_history_changed};
use crate::ui_common::{color, create_ui_font, pt_in_rect, to_wide, ui_font_face, Canvas};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, InvalidateRect, SelectObject,
    SetBkMode, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HFONT, HGDIOBJ,
    TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, KillTimer, SetTimer, SetWindowTextW, HICON,
};

pub(super) const STATUS_TIMER_ID: usize = 1;
pub(super) const STATUS_TOAST_MS: u32 = 2600;
pub(super) const MAX_UNDO_DEPTH: usize = 64;
/// Maximum RAM retained across distinct pixel buffers in undo/redo stacks (excluding active canvas).
pub(super) const MAX_UNDO_PIXEL_BYTES: usize = 256 * 1024 * 1024;

pub(super) const HEADER_ROW1_DP: i32 = 46;
pub(super) const HEADER_ROW2_DP: i32 = 34;
pub(super) const HEADER_TOTAL_DP: i32 = HEADER_ROW1_DP + HEADER_ROW2_DP;
pub(super) const STATUS_BAR_DP: i32 = 26;
pub(super) const MIN_WIN_W_DP: i32 = 900;
pub(super) const MIN_WIN_H_DP: i32 = 480;
pub(super) const DEFAULT_BLANK_W: u32 = 1280;
pub(super) const DEFAULT_BLANK_H: u32 = 720;

/// Palette swatches (8 vivid high-contrast annotation colors).
pub(super) const PALETTE: [COLORREF; 8] = [
    color(239, 68, 68),   // Red
    color(249, 115, 22),  // Orange
    color(250, 204, 21),  // Yellow
    color(34, 197, 94),   // Green
    color(76, 194, 255),  // Cyan
    color(59, 130, 246),  // Blue
    color(255, 255, 255), // White
    color(17, 24, 39),    // Charcoal Black
];

pub(super) const STROKE_SIZES: [f32; 3] = [2.6, 4.8, 8.0];
pub(super) const HIGHLIGHTER_SIZES: [f32; 3] = [16.0, 24.0, 34.0];
pub(super) const TEXT_PT_SIZES: [i32; 3] = [16, 24, 34];
pub(super) const STEP_RADII: [i32; 3] = [13, 17, 22];
pub(super) const BLUR_BLOCKS: [i32; 3] = [10, 16, 24];

pub(super) const TEXT_FONT_FACES: [&str; 4] = ["Segoe UI", "Consolas", "Georgia", "Arial"];
pub(super) const TEXT_FONT_LABELS: [&str; 4] = ["Sans", "Mono", "Serif", "Arial"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FillMode {
    None,
    Translucent,
    Solid,
}

impl FillMode {
    pub(super) fn cycle(self) -> Self {
        match self {
            Self::None => Self::Translucent,
            Self::Translucent => Self::Solid,
            Self::Solid => Self::None,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::None => "Контур",
            Self::Translucent => "Полупрозр.",
            Self::Solid => "Заливка",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TextBgMode {
    Dark,
    Light,
    Accent,
    None,
}

impl TextBgMode {
    pub(super) fn cycle(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Accent,
            Self::Accent => Self::None,
            Self::None => Self::Dark,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Dark => "Фон: Тёмн.",
            Self::Light => "Фон: Светл.",
            Self::Accent => "Фон: Цвет",
            Self::None => "Фон: Нет",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Tool {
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
    Eyedropper,
}

impl Tool {
    pub(super) const ALL: [Tool; 12] = [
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
        Tool::Eyedropper,
    ];

    pub(super) fn display_name(self) -> &'static str {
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
            Tool::Eyedropper => "Пипетка цвета (I)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResizeHandle {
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
pub(super) enum EndpointHandle {
    Start,
    End,
}

#[derive(Debug, Clone)]
pub(super) enum Annotation {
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
        fill: FillMode,
    },
    Ellipse {
        rect: RECT,
        color: COLORREF,
        thickness: f32,
        fill: FillMode,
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
        font_idx: usize,
        bg_mode: TextBgMode,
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
    pub(super) fn type_label(&self) -> &'static str {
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

    pub(super) fn translate(&mut self, dx: f32, dy: f32, img_w: i32, img_h: i32) {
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
                let nx = (*x + ix).clamp(4, (img_w - 12).max(4));
                let ny = (*y + iy).clamp(10, (img_h - 10).max(10));
                let adx = nx - *x;
                let ady = ny - *y;
                *x = nx;
                *y = ny;
                if cached_rect.right > cached_rect.left && cached_rect.bottom > cached_rect.top {
                    *cached_rect = offset_rect(*cached_rect, adx, ady);
                }
            }
            Annotation::Step { cx, cy, radius, .. } => {
                let r = *radius;
                *cx = (*cx + dx.round() as i32).clamp(r, (img_w - r).max(r));
                *cy = (*cy + dy.round() as i32).clamp(r, (img_h - r).max(r));
            }
        }
    }

    #[inline]
    pub(super) fn uses_integer_coords(&self) -> bool {
        matches!(
            self,
            Annotation::Rect { .. }
                | Annotation::Ellipse { .. }
                | Annotation::Blur { .. }
                | Annotation::Text { .. }
                | Annotation::Step { .. }
        )
    }

    pub(super) fn would_change_color(&self, col: COLORREF) -> bool {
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

    pub(super) fn set_color(&mut self, col: COLORREF) -> bool {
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

    pub(super) fn would_change_size_preset(&self, idx: usize) -> bool {
        let i = idx.min(2);
        match self {
            Annotation::Arrow { thickness, .. }
            | Annotation::Line { thickness, .. }
            | Annotation::Rect { thickness, .. }
            | Annotation::Ellipse { thickness, .. }
            | Annotation::Pen { thickness, .. } => {
                (*thickness - STROKE_SIZES[i]).abs() > f32::EPSILON
            }
            Annotation::Highlighter { thickness, .. } => {
                (*thickness - HIGHLIGHTER_SIZES[i]).abs() > f32::EPSILON
            }
            Annotation::Text { size_idx, .. } => *size_idx != i,
            Annotation::Step { radius, .. } => *radius != STEP_RADII[i],
            Annotation::Blur { block_size, .. } => *block_size != BLUR_BLOCKS[i],
        }
    }

    pub(super) fn set_size_preset(&mut self, idx: usize) -> bool {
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

    pub(super) fn bounding_rect(&self) -> RECT {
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
pub(super) struct ActiveTextDraft {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) text: String,
    pub(super) color: COLORREF,
    pub(super) size_idx: usize,
    pub(super) font_idx: usize,
    pub(super) bg_mode: TextBgMode,
    /// When `Some(idx)`, editing an existing `Annotation::Text` in place.
    pub(super) editing_index: Option<usize>,
    pub(super) original_backup: Option<Annotation>,
}

#[derive(Debug, Clone)]
pub(super) struct CropSession {
    pub(super) rect: RECT,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum ResizeField {
    Width,
    Height,
}

#[derive(Debug, Clone)]
pub(super) struct ResizeSession {
    pub(super) width_buf: String,
    pub(super) height_buf: String,
    pub(super) active_field: ResizeField,
    pub(super) lock_aspect: bool,
    pub(super) orig_w: u32,
    pub(super) orig_h: u32,
}

impl ResizeSession {
    pub(super) fn new(w: u32, h: u32) -> Self {
        let orig_w = w.max(1);
        let orig_h = h.max(1);
        Self {
            width_buf: orig_w.to_string(),
            height_buf: orig_h.to_string(),
            active_field: ResizeField::Width,
            lock_aspect: true,
            orig_w,
            orig_h,
        }
    }

    pub(super) fn sync_to_image(&mut self, w: u32, h: u32) {
        self.orig_w = w.max(1);
        self.orig_h = h.max(1);
        self.width_buf = self.orig_w.to_string();
        self.height_buf = self.orig_h.to_string();
    }

    pub(super) fn push_digit(&mut self, ch: char) {
        if !ch.is_ascii_digit() {
            return;
        }
        let buf = match self.active_field {
            ResizeField::Width => &mut self.width_buf,
            ResizeField::Height => &mut self.height_buf,
        };
        if buf == "0" {
            buf.clear();
        }
        if buf.len() < 4 {
            buf.push(ch);
            self.sync_locked_counterpart();
        }
    }

    pub(super) fn backspace(&mut self) {
        let buf = match self.active_field {
            ResizeField::Width => &mut self.width_buf,
            ResizeField::Height => &mut self.height_buf,
        };
        buf.pop();
        self.sync_locked_counterpart();
    }

    pub(super) fn clear_active_field(&mut self) {
        let buf = match self.active_field {
            ResizeField::Width => &mut self.width_buf,
            ResizeField::Height => &mut self.height_buf,
        };
        buf.clear();
    }

    pub(super) fn sync_locked_counterpart(&mut self) {
        if !self.lock_aspect {
            return;
        }
        match self.active_field {
            ResizeField::Width => {
                if let Ok(w) = self.width_buf.parse::<u32>() {
                    if w > 0 {
                        let h = ((w as u64 * self.orig_h as u64 + (self.orig_w as u64 / 2))
                            / self.orig_w.max(1) as u64)
                            .clamp(1, 8192) as u32;
                        self.height_buf = h.to_string();
                    }
                }
            }
            ResizeField::Height => {
                if let Ok(h) = self.height_buf.parse::<u32>() {
                    if h > 0 {
                        let w = ((h as u64 * self.orig_w as u64 + (self.orig_h as u64 / 2))
                            / self.orig_h.max(1) as u64)
                            .clamp(1, 8192) as u32;
                        self.width_buf = w.to_string();
                    }
                }
            }
        }
    }

    pub(super) fn apply_scale_percent(&mut self, pct: u32) {
        let nw = ((self.orig_w as u64 * pct as u64 + 50) / 100).clamp(1, 8192) as u32;
        let nh = ((self.orig_h as u64 * pct as u64 + 50) / 100).clamp(1, 8192) as u32;
        self.width_buf = nw.to_string();
        self.height_buf = nh.to_string();
    }

    pub(super) fn parsed_dims(&self) -> Option<(u32, u32)> {
        let w = self.width_buf.parse::<u32>().ok()?;
        let h = self.height_buf.parse::<u32>().ok()?;
        if (1..=8192).contains(&w) && (1..=8192).contains(&h) {
            Some((w, h))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TransformOp {
    RotateCw,
    RotateCcw,
    Rotate180,
    FlipH,
    FlipV,
    Resize(u32, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CropDragMode {
    NewSelection { start_x: i32, start_y: i32 },
    Move { last_x: i32, last_y: i32 },
    Resize { handle: ResizeHandle, orig: RECT },
}

#[derive(Debug, Clone)]
pub(super) struct FloatingLayer {
    pub(super) pixels: Arc<Vec<u32>>,
    pub(super) orig_w: i32,
    pub(super) orig_h: i32,
    pub(super) dest_rect: RECT,
}

#[derive(Debug, Clone)]
pub(super) enum DragOp {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum ToolbarHit {
    Tool(Tool),
    CropToggle,
    TransformToggle,
    CropReset,
    CropCancel,
    CropApply,
    RotateCcw,
    RotateCw,
    Rotate180,
    FlipH,
    FlipV,
    ResizeWidthField,
    ResizeHeightField,
    ResizeLockAspect,
    ResizeScale(u32),
    ResizeApply,
    ResizeCancel,
    CutTransparentMode,
    CutColorMode,
    CutLiftSelection,
    FloatingCommit,
    Color(usize),
    Eyedropper,
    Size(usize),
    ShapeFill,
    TextFont,
    TextBg,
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
pub(super) enum DeferredModalAction {
    None,
    OpenFile,
    SaveAs,
    SaveMenu { x: i32, y: i32 },
    Destroy,
}

#[derive(Default)]
pub(super) struct ToolbarLayout {
    pub(super) buttons: Vec<(RECT, ToolbarHit)>,
    pub(super) header_rect: RECT,
    pub(super) status_rect: RECT,
    pub(super) save_split_rect: RECT,
    pub(super) tool_sep1_x: i32,
    pub(super) tool_sep2_x: i32,
    pub(super) crop_sep_x: i32,
    pub(super) file_sep_x: i32,
    pub(super) del_sep_x: i32,
    pub(super) cut_sep_x: i32,
    pub(super) resize_sep_x: i32,
    pub(super) resize_x_rect: RECT,
    pub(super) cut_label_rect: RECT,
    pub(super) crop_info_rect: RECT,
    pub(super) crop_badge_rect: Option<RECT>,
    pub(super) crop_badge_text: String,
    pub(super) zoom_badge_rect: RECT,
    pub(super) welcome_card_rect: Option<RECT>,
}

#[derive(Clone)]
pub(super) struct UndoSnapshot {
    pub(super) img_w: i32,
    pub(super) img_h: i32,
    pub(super) base_pixels: Arc<Vec<u32>>,
    pub(super) annotations: Vec<Annotation>,
    pub(super) floating: Option<FloatingLayer>,
}

pub(super) struct EditorFonts {
    pub(super) ui: HFONT,
    pub(super) ui_bold: HFONT,
    pub(super) small: HFONT,
    /// 1:1 image-space fonts (`[font_idx][size_idx]`, created at 96 DPI so export is DPI-independent).
    pub(super) img_text: [[HFONT; 3]; 4],
    pub(super) img_step: [HFONT; 3],
}

impl EditorFonts {
    pub(super) unsafe fn new(dpi: i32) -> Self {
        let face = ui_font_face();
        let f0 = to_wide(TEXT_FONT_FACES[0]);
        let f1 = to_wide(TEXT_FONT_FACES[1]);
        let f2 = to_wide(TEXT_FONT_FACES[2]);
        let f3 = to_wide(TEXT_FONT_FACES[3]);
        Self {
            ui: create_ui_font(dpi, 9, 400, face),
            ui_bold: create_ui_font(dpi, 9, 600, face),
            small: create_ui_font(dpi, 8, 400, face),
            img_text: [
                [
                    create_ui_font(96, TEXT_PT_SIZES[0], 600, PCWSTR(f0.as_ptr())),
                    create_ui_font(96, TEXT_PT_SIZES[1], 600, PCWSTR(f0.as_ptr())),
                    create_ui_font(96, TEXT_PT_SIZES[2], 600, PCWSTR(f0.as_ptr())),
                ],
                [
                    create_ui_font(96, TEXT_PT_SIZES[0], 600, PCWSTR(f1.as_ptr())),
                    create_ui_font(96, TEXT_PT_SIZES[1], 600, PCWSTR(f1.as_ptr())),
                    create_ui_font(96, TEXT_PT_SIZES[2], 600, PCWSTR(f1.as_ptr())),
                ],
                [
                    create_ui_font(96, TEXT_PT_SIZES[0], 600, PCWSTR(f2.as_ptr())),
                    create_ui_font(96, TEXT_PT_SIZES[1], 600, PCWSTR(f2.as_ptr())),
                    create_ui_font(96, TEXT_PT_SIZES[2], 600, PCWSTR(f2.as_ptr())),
                ],
                [
                    create_ui_font(96, TEXT_PT_SIZES[0], 600, PCWSTR(f3.as_ptr())),
                    create_ui_font(96, TEXT_PT_SIZES[1], 600, PCWSTR(f3.as_ptr())),
                    create_ui_font(96, TEXT_PT_SIZES[2], 600, PCWSTR(f3.as_ptr())),
                ],
            ],
            img_step: [
                create_ui_font(96, 12, 700, face),
                create_ui_font(96, 15, 700, face),
                create_ui_font(96, 19, 700, face),
            ],
        }
    }

    pub(super) unsafe fn destroy(&mut self) {
        let del = |f: &mut HFONT| {
            if !f.0.is_null() {
                let _ = DeleteObject(*f);
                *f = HFONT::default();
            }
        };
        del(&mut self.ui);
        del(&mut self.ui_bold);
        del(&mut self.small);
        for row in &mut self.img_text {
            for f in row {
                del(f);
            }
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

pub(super) struct LivePatch {
    pub(super) rect: RECT,
    pub(super) block_size: i32,
    pub(super) pixels: Vec<u32>,
}

pub(super) struct EditorState {
    pub(super) source_path: Option<PathBuf>,
    pub(super) file_name: String,
    pub(super) cfg: AppConfig,

    pub(super) img_w: i32,
    pub(super) img_h: i32,
    pub(super) base_pixels: Arc<Vec<u32>>,
    pub(super) base_has_alpha: bool,

    /// 1:1 composited image canvas (`base_pixels` + floating layer + annotations + text).
    pub(super) comp_canvas: Canvas,
    pub(super) comp_dirty: bool,
    /// Optional image-space bounding rect of the latest incremental `comp_canvas` update.
    /// `None` means full invalidation of visible GPU tiles when `doc_epoch` changes.
    pub(super) pending_dirty_rect: Option<RECT>,
    /// Saved committed pixels overwritten by a live `Blur` draft on `comp_canvas`.
    pub(super) live_patch: Option<LivePatch>,
    pub(super) comp_has_live_blur: bool,
    /// Monotonic generation bumped whenever `base_pixels` or `comp_canvas` content changes.
    pub(super) doc_epoch: u64,

    /// Screen-space UI canvas & persistent backbuffer DIB (used in GDI fallback / welcome mode).
    pub(super) ui_canvas: Canvas,
    pub(super) bb_dc: HDC,
    pub(super) bb_bmp: HBITMAP,
    pub(super) bb_old: HGDIOBJ,
    pub(super) bb_bits: *mut u32,
    pub(super) bb_w: i32,
    pub(super) bb_h: i32,

    /// Lazy-initialized Direct2D 1.0 hardware renderer (automatic GDI fallback when unavailable or disabled).
    pub(super) d2d: Option<EditorD2dRenderer>,
    pub(super) d2d_disabled: bool,
    pub(super) strip_canvas: Canvas,

    pub(super) dpi: i32,
    pub(super) client_w: i32,
    pub(super) client_h: i32,
    pub(super) viewport_rect: RECT,
    pub(super) fit_rect: RECT,
    pub(super) fit_mode: bool,
    pub(super) zoom: f32,
    pub(super) pan_x: f32,
    pub(super) pan_y: f32,
    pub(super) space_down: bool,

    pub(super) toolbar: ToolbarLayout,
    pub(super) hovered_btn: Option<ToolbarHit>,
    pub(super) mouse_x: i32,
    pub(super) mouse_y: i32,

    pub(super) tool: Tool,
    pub(super) color_idx: usize,
    pub(super) custom_color: Option<COLORREF>,
    pub(super) size_idx: usize,
    pub(super) shape_fill_mode: FillMode,
    pub(super) text_font_idx: usize,
    pub(super) text_bg_mode: TextBgMode,
    pub(super) next_step_num: u32,
    pub(super) cut_transparent: bool,
    pub(super) show_checkerboard: bool,
    pub(super) show_welcome: bool,
    pub(super) started_blank: bool,

    pub(super) annotations: Vec<Annotation>,
    pub(super) selection_rect: Option<RECT>,
    pub(super) floating: Option<FloatingLayer>,
    pub(super) undo_stack: Vec<UndoSnapshot>,
    pub(super) redo_stack: Vec<UndoSnapshot>,
    pub(super) selected_idx: Option<usize>,
    pub(super) active_text: Option<ActiveTextDraft>,
    pub(super) crop: Option<CropSession>,
    pub(super) resize: Option<ResizeSession>,
    pub(super) drag: DragOp,

    pub(super) status_message: Option<(String, bool)>,
    pub(super) dirty_since_save: bool,

    pub(super) fonts: EditorFonts,
    pub(super) owned_big_icon: HICON,
    pub(super) owned_small_icon: HICON,
    pub(super) welcome_icon_rgba: Vec<u8>,
    pub(super) welcome_icon_size: i32,
}

impl EditorState {
    pub(super) fn new(
        path: Option<PathBuf>,
        display_name: String,
        cfg: AppConfig,
        surface: io::PixelSurface,
        dpi: i32,
        show_welcome: bool,
    ) -> Self {
        let (img_w, img_h, base_pixels) = surface_to_argb_vec(surface);
        let base_has_alpha = base_pixels.iter().any(|&px| (px >> 24) != 0xFF);
        ipc::trim_process_working_set();

        let cut_transparent = cfg.image_editor_cut_transparent;
        let show_checkerboard = cfg.image_editor_checkerboard;
        let d2d_disabled = !cfg.image_editor_gpu_accel;
        let initial_tool = if path.is_some() {
            Tool::Arrow
        } else {
            Tool::Cutout
        };
        let fonts = unsafe { EditorFonts::new(dpi) };
        let welcome_icon_size = if show_welcome {
            ((44 * dpi + 48) / 96).max(32)
        } else {
            0
        };
        let welcome_icon_rgba = if show_welcome {
            render_rgba_for(AppIconKind::Editor, welcome_icon_size as u32)
        } else {
            Vec::new()
        };

        Self {
            source_path: path,
            file_name: display_name,
            cfg,
            img_w,
            img_h,
            base_pixels: Arc::new(base_pixels),
            base_has_alpha,
            comp_canvas: Canvas::empty(),
            comp_dirty: true,
            pending_dirty_rect: None,
            live_patch: None,
            comp_has_live_blur: false,
            doc_epoch: 1,
            ui_canvas: Canvas::empty(),
            bb_dc: HDC::default(),
            bb_bmp: HBITMAP::default(),
            bb_old: HGDIOBJ::default(),
            bb_bits: std::ptr::null_mut(),
            bb_w: 0,
            bb_h: 0,
            d2d: None,
            d2d_disabled,
            strip_canvas: Canvas::empty(),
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
            custom_color: None,
            size_idx: 1,
            shape_fill_mode: FillMode::None,
            text_font_idx: 0,
            text_bg_mode: TextBgMode::Dark,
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
            resize: None,
            drag: DragOp::None,
            status_message: None,
            dirty_since_save: false,
            fonts,
            owned_big_icon: HICON::default(),
            owned_small_icon: HICON::default(),
            welcome_icon_rgba,
            welcome_icon_size,
        }
    }

    pub(super) fn dismiss_welcome(&mut self) {
        self.show_welcome = false;
        if !self.welcome_icon_rgba.is_empty() {
            self.welcome_icon_rgba.clear();
            self.welcome_icon_rgba.shrink_to_fit();
            self.welcome_icon_size = 0;
        }
    }

    pub(super) fn refresh_welcome_icon(&mut self) {
        if self.show_welcome {
            let sz = self.s(44).max(32);
            if self.welcome_icon_size != sz || self.welcome_icon_rgba.is_empty() {
                self.welcome_icon_size = sz;
                self.welcome_icon_rgba = render_rgba_for(AppIconKind::Editor, sz as u32);
            }
        } else if !self.welcome_icon_rgba.is_empty() {
            self.welcome_icon_rgba.clear();
            self.welcome_icon_rgba.shrink_to_fit();
            self.welcome_icon_size = 0;
        }
    }

    pub(super) fn set_base_pixels(&mut self, pixels: Arc<Vec<u32>>) {
        self.base_has_alpha = pixels.iter().any(|&px| (px >> 24) != 0xFF);
        self.base_pixels = pixels;
        self.pending_dirty_rect = None;
        self.live_patch = None;
        self.comp_has_live_blur = false;
        self.doc_epoch = self.doc_epoch.wrapping_add(1);
    }

    pub(super) fn record_dirty_rect(&mut self, rect: RECT) {
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        let clamped = RECT {
            left: rect.left.clamp(0, self.img_w.max(0)),
            top: rect.top.clamp(0, self.img_h.max(0)),
            right: rect.right.clamp(0, self.img_w.max(0)),
            bottom: rect.bottom.clamp(0, self.img_h.max(0)),
        };
        if clamped.right <= clamped.left || clamped.bottom <= clamped.top {
            return;
        }
        self.pending_dirty_rect = Some(match self.pending_dirty_rect {
            Some(prev) => RECT {
                left: prev.left.min(clamped.left),
                top: prev.top.min(clamped.top),
                right: prev.right.max(clamped.right),
                bottom: prev.bottom.max(clamped.bottom),
            },
            None => clamped,
        });
    }

    /// Restores saved committed pixels overwritten by a live `Blur` draft on `comp_canvas`.
    /// Returns the restored rect (if any) so callers can include it in the GPU dirty rect.
    pub(super) fn restore_live_patch(&mut self) -> Option<RECT> {
        self.restore_live_patch_reuse().0
    }

    /// Restores the saved live patch and returns `(restored_rect, backing_buffer)` for reuse.
    pub(super) fn restore_live_patch_reuse(&mut self) -> (Option<RECT>, Vec<u32>) {
        let Some(mut patch) = self.live_patch.take() else {
            return (None, Vec::new());
        };
        self.comp_has_live_blur = false;
        let cw = self.comp_canvas.width;
        let ch = self.comp_canvas.height;
        if cw <= 0 || ch <= 0 || self.comp_canvas.pixels.len() < (cw as usize) * (ch as usize) {
            patch.pixels.clear();
            return (None, patch.pixels);
        }
        let x0 = patch.rect.left.clamp(0, cw);
        let y0 = patch.rect.top.clamp(0, ch);
        let x1 = patch.rect.right.clamp(x0, cw);
        let y1 = patch.rect.bottom.clamp(y0, ch);
        let pw = (x1 - x0) as usize;
        let ph = (y1 - y0) as usize;
        if pw == 0 || ph == 0 || patch.pixels.len() < pw * ph {
            patch.pixels.clear();
            return (None, patch.pixels);
        }
        let stride = cw as usize;
        for row in 0..ph {
            let dst_off = ((y0 as usize) + row) * stride + (x0 as usize);
            let src_off = row * pw;
            self.comp_canvas.pixels[dst_off..dst_off + pw]
                .copy_from_slice(&patch.pixels[src_off..src_off + pw]);
        }
        patch.pixels.clear();
        (
            Some(RECT {
                left: x0,
                top: y0,
                right: x1,
                bottom: y1,
            }),
            patch.pixels,
        )
    }

    #[inline]
    pub(super) fn s(&self, dp: i32) -> i32 {
        (dp * self.dpi + 48) / 96
    }

    #[inline]
    pub(super) fn sf(&self, dp: f32) -> f32 {
        dp * (self.dpi as f32 / 96.0)
    }

    pub(super) fn build_window_title_wide(&self) -> Vec<u16> {
        to_wide(&format!("{} — Редактор Easilith", self.file_name))
    }

    #[inline]
    pub(super) fn current_color(&self) -> COLORREF {
        self.custom_color
            .unwrap_or(PALETTE[self.color_idx.min(PALETTE.len() - 1)])
    }

    #[inline]
    pub(super) fn cut_fill_argb(&self) -> u32 {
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

    /// Computes total RAM used by unique `base_pixels` buffers held in `undo_stack` and `redo_stack`
    /// that are not shared with the currently active `self.base_pixels`.
    fn undo_redo_extra_pixel_bytes(&self) -> usize {
        let active_ptr = Arc::as_ptr(&self.base_pixels) as usize;
        let mut seen: Vec<usize> = Vec::new();
        let mut total_bytes: usize = 0;
        for snap in self.undo_stack.iter().chain(self.redo_stack.iter()) {
            let ptr = Arc::as_ptr(&snap.base_pixels) as usize;
            if ptr == active_ptr || seen.contains(&ptr) {
                continue;
            }
            seen.push(ptr);
            total_bytes = total_bytes
                .saturating_add(snap.base_pixels.len().saturating_mul(std::mem::size_of::<u32>()));
        }
        total_bytes
    }

    /// Evicts oldest undo/redo snapshots whenever distinct raster buffers exceed `MAX_UNDO_PIXEL_BYTES`
    /// (preserving vector-only history and at least 1 undo step when possible).
    pub(super) fn enforce_undo_memory_budget(&mut self) {
        while self.undo_stack.len() > MAX_UNDO_DEPTH {
            self.undo_stack.remove(0);
        }
        while self.redo_stack.len() > MAX_UNDO_DEPTH {
            self.redo_stack.remove(0);
        }

        let mut evicted_pixels = false;
        while self.undo_redo_extra_pixel_bytes() > MAX_UNDO_PIXEL_BYTES {
            let active_ptr = Arc::as_ptr(&self.base_pixels) as usize;
            if self.undo_stack.len() > 1 {
                let removed = self.undo_stack.remove(0);
                if Arc::as_ptr(&removed.base_pixels) as usize != active_ptr {
                    evicted_pixels = true;
                }
            } else if !self.redo_stack.is_empty() {
                let removed = self.redo_stack.remove(0);
                if Arc::as_ptr(&removed.base_pixels) as usize != active_ptr {
                    evicted_pixels = true;
                }
            } else {
                break;
            }
        }

        if evicted_pixels {
            ipc::trim_process_working_set();
        }
    }

    pub(super) fn push_undo_snapshot(&mut self) {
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
        self.enforce_undo_memory_budget();
        self.dirty_since_save = true;
        self.dismiss_welcome();
    }

    fn restore_snapshot(&mut self, snap: UndoSnapshot) -> bool {
        let dims_changed = snap.img_w != self.img_w || snap.img_h != self.img_h;
        self.img_w = snap.img_w;
        self.img_h = snap.img_h;
        self.set_base_pixels(snap.base_pixels);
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
            if let Some(ref mut rs) = self.resize {
                rs.sync_to_image(self.img_w.max(1) as u32, self.img_h.max(1) as u32);
            }
            self.drag = DragOp::None;
            self.fit_mode = true;
        } else if let Some(ref mut crop) = self.crop {
            crop.rect = clamp_crop_rect(crop.rect, self.img_w, self.img_h);
        }
        self.recompute_layout();
        self.recompute_next_step_num();
        self.comp_dirty = true;
        self.dirty_since_save = true;
        self.dismiss_welcome();
        self.enforce_undo_memory_budget();
        true
    }

    pub(super) fn undo(&mut self) -> bool {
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

    pub(super) fn redo(&mut self) -> bool {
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

    /// Reverts the most recent undo snapshot without polluting `redo_stack`
    /// (used when aborting an in-progress drag operation).
    pub(super) fn restore_last_undo_discarding(&mut self) -> bool {
        if let Some(prev) = self.undo_stack.pop() {
            return self.restore_snapshot(prev);
        }
        false
    }

    pub(super) fn commit_floating_layer(&mut self) -> bool {
        let Some(layer) = self.floating.take() else {
            return false;
        };
        // Push snapshot with `floating: Some(layer.clone())` so Ctrl+Z un-commits back into editable layer.
        self.floating = Some(layer.clone());
        self.push_undo_snapshot();
        self.floating = None;

        let mut next = (*self.base_pixels).clone();
        composite_floating_layer(&mut next, self.img_w, self.img_h, &layer);
        self.set_base_pixels(Arc::new(next));
        self.enforce_undo_memory_budget();
        self.comp_dirty = true;
        self.recompute_layout();
        true
    }

    pub(super) fn lift_selection_into_floating(&mut self) -> bool {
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
        self.push_undo_snapshot();

        let img_w = self.img_w as usize;
        let mut cut_pixels = Vec::with_capacity((sw as usize).saturating_mul(sh as usize));
        let mut next_base = (*self.base_pixels).clone();
        if let Some(old_layer) = self.floating.take() {
            composite_floating_layer(&mut next_base, self.img_w, self.img_h, &old_layer);
        }
        let hole_argb = self.cut_fill_argb();

        for y in r.top..r.bottom {
            let row_off = (y as usize) * img_w;
            for x in r.left..r.right {
                let idx = row_off + (x as usize);
                cut_pixels.push(next_base[idx]);
                next_base[idx] = hole_argb;
            }
        }

        self.set_base_pixels(Arc::new(next_base));
        self.enforce_undo_memory_budget();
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

    pub(super) fn nudge_floating_layer(&mut self, dx: i32, dy: i32, push_undo: bool) -> bool {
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

    pub(super) fn delete_selection_area(&mut self) -> bool {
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
        self.set_base_pixels(Arc::new(next_base));
        self.enforce_undo_memory_budget();
        self.comp_dirty = true;
        true
    }

    pub(super) fn load_surface_into_document(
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
        self.set_base_pixels(Arc::new(base_pixels));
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
        self.resize = None;
        self.drag = DragOp::None;
        self.next_step_num = 1;
        self.fit_mode = true;
        self.dismiss_welcome();
        self.started_blank = false;
        self.dirty_since_save = dirty;
        self.recompute_layout();
        ipc::trim_process_working_set();
        unsafe {
            let title = self.build_window_title_wide();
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

    pub(super) fn insert_surface_as_floating(&mut self, hwnd: HWND, surface: io::PixelSurface) {
        if self.is_blank_untouched() {
            self.load_surface_into_document(hwnd, None, "Буфер обмена".into(), surface, true);
            self.set_status(hwnd, "Вставлено из буфера обмена", true);
            return;
        }
        self.commit_active_text(false);
        self.exit_crop_mode();
        self.resize = None;
        self.drag = DragOp::None;
        self.selection_rect = None;
        self.selected_idx = None;
        self.push_undo_snapshot();
        if let Some(old_layer) = self.floating.take() {
            let mut next_base = (*self.base_pixels).clone();
            composite_floating_layer(&mut next_base, self.img_w, self.img_h, &old_layer);
            self.set_base_pixels(Arc::new(next_base));
            self.enforce_undo_memory_budget();
        }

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

    pub(super) fn action_paste_from_clipboard(&mut self, hwnd: HWND) {
        let Some(surf) = io::read_surface_from_clipboard() else {
            self.set_status(hwnd, "В буфере обмена нет изображения", false);
            return;
        };
        self.insert_surface_as_floating(hwnd, surf);
    }

    pub(super) fn enter_crop_mode(&mut self) {
        if self.show_welcome {
            return;
        }
        self.commit_active_text(false);
        self.commit_floating_layer();
        self.resize = None;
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

    pub(super) fn exit_crop_mode(&mut self) {
        if self.crop.take().is_some() {
            self.drag = DragOp::None;
            self.recompute_layout();
        }
    }

    pub(super) fn toggle_crop_mode(&mut self) {
        if self.crop.is_some() {
            self.exit_crop_mode();
        } else {
            self.enter_crop_mode();
        }
    }

    pub(super) fn reset_crop_rect(&mut self) {
        if let Some(ref mut crop) = self.crop {
            crop.rect = RECT {
                left: 0,
                top: 0,
                right: self.img_w.max(1),
                bottom: self.img_h.max(1),
            };
        }
    }

    pub(super) fn crop_is_subframe(&self) -> bool {
        let Some(ref crop) = self.crop else {
            return false;
        };
        let r = clamp_crop_rect(crop.rect, self.img_w, self.img_h);
        r.left > 0 || r.top > 0 || r.right < self.img_w || r.bottom < self.img_h
    }

    pub(super) fn apply_crop(&mut self, hwnd: HWND) -> bool {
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
        self.set_base_pixels(Arc::new(next_pixels));
        self.enforce_undo_memory_budget();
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

    pub(super) fn toggle_resize_bar(&mut self) {
        if self.resize.is_some() {
            self.resize = None;
            self.recompute_layout();
            return;
        }
        if self.show_welcome {
            return;
        }
        self.commit_active_text(false);
        self.commit_floating_layer();
        self.exit_crop_mode();
        self.selection_rect = None;
        self.selected_idx = None;
        self.drag = DragOp::None;
        self.resize = Some(ResizeSession::new(
            self.img_w.max(1) as u32,
            self.img_h.max(1) as u32,
        ));
        self.recompute_layout();
    }

    pub(super) fn exit_resize_bar(&mut self) {
        if self.resize.take().is_some() {
            self.recompute_layout();
        }
    }

    pub(super) fn apply_geometric_transform(&mut self, hwnd: HWND, op: TransformOp) -> bool {
        if self.show_welcome {
            return false;
        }
        self.commit_active_text(false);
        self.exit_crop_mode();
        self.selection_rect = None;
        self.drag = DragOp::None;

        if let TransformOp::Resize(nw, nh) = op {
            if nw as i32 == self.img_w && nh as i32 == self.img_h {
                self.set_status(hwnd, "Размер холста не изменился", true);
                return false;
            }
        }

        let flattened = unsafe { self.render_flattened_surface_readonly() };
        let transformed = match op {
            TransformOp::RotateCw => flattened.rotate_90(true),
            TransformOp::RotateCcw => flattened.rotate_90(false),
            TransformOp::Rotate180 => {
                let mut s = flattened;
                s.rotate_180_in_place();
                Some(s)
            }
            TransformOp::FlipH => {
                let mut s = flattened;
                s.flip_horizontal_in_place();
                Some(s)
            }
            TransformOp::FlipV => {
                let mut s = flattened;
                s.flip_vertical_in_place();
                Some(s)
            }
            TransformOp::Resize(nw, nh) => flattened.resize_bilinear(nw, nh),
        };
        let Some(surface) = transformed else {
            self.set_status(hwnd, "Не удалось преобразовать изображение", false);
            return false;
        };

        self.push_undo_snapshot();
        let (new_w, new_h, next_pixels) = surface_to_argb_vec(surface);
        self.img_w = new_w;
        self.img_h = new_h;
        self.set_base_pixels(Arc::new(next_pixels));
        self.enforce_undo_memory_budget();
        self.annotations.clear();
        self.floating = None;
        self.selected_idx = None;
        self.next_step_num = 1;
        self.comp_canvas = Canvas::empty();
        self.comp_dirty = true;
        self.fit_mode = true;
        if let Some(ref mut rs) = self.resize {
            rs.sync_to_image(new_w.max(1) as u32, new_h.max(1) as u32);
        }
        self.recompute_layout();
        ipc::trim_process_working_set();

        let msg = match op {
            TransformOp::RotateCw => format!("Поворот 90° по часовой ({} × {} px)", new_w, new_h),
            TransformOp::RotateCcw => format!("Поворот 90° против часовой ({} × {} px)", new_w, new_h),
            TransformOp::Rotate180 => "Поворот на 180°".to_string(),
            TransformOp::FlipH => "Отражено по горизонтали".to_string(),
            TransformOp::FlipV => "Отражено по вертикали".to_string(),
            TransformOp::Resize(nw, nh) => format!("Размер изменён: {} × {} px", nw, nh),
        };
        self.set_status(hwnd, msg, true);
        true
    }

    pub(super) fn apply_resize_session(&mut self, hwnd: HWND) -> bool {
        let Some(dims) = self.resize.as_ref().and_then(ResizeSession::parsed_dims) else {
            self.set_status(hwnd, "Введите корректный размер (1–8192 px)", false);
            return false;
        };
        let ok = self.apply_geometric_transform(hwnd, TransformOp::Resize(dims.0, dims.1));
        if ok {
            self.exit_resize_bar();
        }
        ok
    }

    pub(super) fn delete_selected(&mut self) -> bool {
        if let Some(draft) = self.active_text.take() {
            if let Some(edit_idx) = draft.editing_index {
                if edit_idx < self.annotations.len() {
                    if let Some(orig) = draft.original_backup {
                        self.annotations[edit_idx] = orig;
                    }
                    self.push_undo_snapshot();
                    self.annotations.remove(edit_idx);
                    self.recompute_next_step_num();
                }
            }
            self.selected_idx = None;
            self.comp_dirty = true;
            self.recompute_layout();
            return true;
        }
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
                self.recompute_layout();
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

    pub(super) fn commit_active_text(&mut self, select_after: bool) {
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
                        font_idx: draft.font_idx,
                        bg_mode: draft.bg_mode,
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
                font_idx: draft.font_idx,
                bg_mode: draft.bg_mode,
                cached_rect: RECT::default(),
            });
            if select_after {
                self.selected_idx = Some(self.annotations.len() - 1);
            }
        }
        self.comp_dirty = true;
        self.recompute_layout();
    }

    pub(super) fn cancel_active_text(&mut self) {
        if let Some(draft) = self.active_text.take() {
            if let (Some(idx), Some(orig)) = (draft.editing_index, draft.original_backup) {
                if idx < self.annotations.len() {
                    self.annotations[idx] = orig;
                }
            }
            self.comp_dirty = true;
            self.recompute_layout();
        }
    }

    pub(super) fn set_status(&mut self, hwnd: HWND, msg: impl Into<String>, is_ok: bool) {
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

    pub(super) fn clamp_pan(&mut self) {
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

    pub(super) fn update_fit_rect(&mut self) {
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

    pub(super) fn zoom_at_point(&mut self, cx: i32, cy: i32, new_zoom: f32) {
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

    pub(super) fn reset_zoom_fit(&mut self) {
        self.fit_mode = true;
        self.recompute_layout();
    }

    pub(super) fn recompute_layout(&mut self) {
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
        self.toolbar.tool_sep1_x = 0;
        self.toolbar.tool_sep2_x = 0;
        for tool in Tool::ALL {
            let r = RECT {
                left: x,
                top: row1_y,
                right: x + btn_w,
                bottom: row1_y + btn_h,
            };
            self.toolbar.buttons.push((r, ToolbarHit::Tool(tool)));
            x += btn_w + gap;
            if tool == Tool::Cutout {
                self.toolbar.tool_sep1_x = x + self.s(2);
                x = self.toolbar.tool_sep1_x + self.s(7);
            } else if tool == Tool::Ellipse {
                self.toolbar.tool_sep2_x = x + self.s(2);
                x = self.toolbar.tool_sep2_x + self.s(7);
            }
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
        let transform_x = crop_x + btn_w + gap;
        self.toolbar.buttons.push((
            RECT {
                left: transform_x,
                top: row1_y,
                right: transform_x + btn_w,
                bottom: row1_y + btn_h,
            },
            ToolbarHit::TransformToggle,
        ));

        // Right-aligned action controls on Row 1 (unified Save split-button + Copy + history/file icons).
        let save_w = self.s(84);
        let save_drop_w = self.s(24);
        let copy_w = self.s(86);
        let icon_w = self.s(28);
        let mut rx = w - pad_x;

        let save_as_rect = RECT {
            left: rx - save_drop_w,
            top: row1_y,
            right: rx,
            bottom: row1_y + btn_h,
        };
        let save_rect = RECT {
            left: save_as_rect.left - save_w,
            top: row1_y,
            right: save_as_rect.left,
            bottom: row1_y + btn_h,
        };
        self.toolbar.save_split_rect = RECT {
            left: save_rect.left,
            top: row1_y,
            right: save_as_rect.right,
            bottom: row1_y + btn_h,
        };
        self.toolbar.buttons.push((save_rect, ToolbarHit::Save));
        self.toolbar.buttons.push((save_as_rect, ToolbarHit::SaveAs));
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
        rx = del_rect.left - self.s(7);
        self.toolbar.del_sep_x = rx;
        rx -= self.s(6);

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
        rx = undo_rect.left - self.s(7);
        self.toolbar.file_sep_x = rx;
        rx -= self.s(6);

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

        // Row 2: Contextual Crop controls OR Transform/Resize controls OR Color swatches + Size presets + Cutout options.
        let row2_top = row1_h;
        let row2_h = self.s(HEADER_ROW2_DP);
        self.toolbar.cut_sep_x = 0;
        self.toolbar.resize_sep_x = 0;
        self.toolbar.resize_x_rect = RECT::default();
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
        } else if self.resize.is_some() {
            self.toolbar.crop_info_rect = RECT::default();
            let act_h = self.s(24);
            let act_y = row2_top + (row2_h - act_h) / 2;
            let mut bx = pad_x;
            let tiny_gap = self.s(4);

            for (w_dp, hit) in [
                (38, ToolbarHit::RotateCcw),
                (38, ToolbarHit::RotateCw),
                (40, ToolbarHit::Rotate180),
                (30, ToolbarHit::FlipH),
                (30, ToolbarHit::FlipV),
            ] {
                let bw = self.s(w_dp);
                self.toolbar.buttons.push((
                    RECT {
                        left: bx,
                        top: act_y,
                        right: bx + bw,
                        bottom: act_y + act_h,
                    },
                    hit,
                ));
                bx += bw + tiny_gap;
            }

            self.toolbar.resize_sep_x = bx + self.s(3);
            bx = self.toolbar.resize_sep_x + self.s(9);

            let field_w = self.s(66);
            self.toolbar.buttons.push((
                RECT {
                    left: bx,
                    top: act_y,
                    right: bx + field_w,
                    bottom: act_y + act_h,
                },
                ToolbarHit::ResizeWidthField,
            ));
            bx += field_w;

            let x_w = self.s(16);
            self.toolbar.resize_x_rect = RECT {
                left: bx,
                top: act_y,
                right: bx + x_w,
                bottom: act_y + act_h,
            };
            bx += x_w;

            self.toolbar.buttons.push((
                RECT {
                    left: bx,
                    top: act_y,
                    right: bx + field_w,
                    bottom: act_y + act_h,
                },
                ToolbarHit::ResizeHeightField,
            ));
            bx += field_w + self.s(6);

            let lock_w = self.s(76);
            self.toolbar.buttons.push((
                RECT {
                    left: bx,
                    top: act_y,
                    right: bx + lock_w,
                    bottom: act_y + act_h,
                },
                ToolbarHit::ResizeLockAspect,
            ));
            bx += lock_w + self.s(8);

            for (pct, w_dp) in [(50u32, 38), (75, 38), (150, 42), (200, 42)] {
                let pw = self.s(w_dp);
                if bx + pw + self.s(168) <= w - pad_x {
                    self.toolbar.buttons.push((
                        RECT {
                            left: bx,
                            top: act_y,
                            right: bx + pw,
                            bottom: act_y + act_h,
                        },
                        ToolbarHit::ResizeScale(pct),
                    ));
                    bx += pw + tiny_gap;
                }
            }

            bx += self.s(4);
            let apply_w = self.s(84);
            self.toolbar.buttons.push((
                RECT {
                    left: bx,
                    top: act_y,
                    right: bx + apply_w,
                    bottom: act_y + act_h,
                },
                ToolbarHit::ResizeApply,
            ));
            bx += apply_w + self.s(5);

            let cancel_w = self.s(68);
            self.toolbar.buttons.push((
                RECT {
                    left: bx,
                    top: act_y,
                    right: bx + cancel_w,
                    bottom: act_y + act_h,
                },
                ToolbarHit::ResizeCancel,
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

            // Compact eyedropper button right beside palette swatches
            let eye_r = RECT {
                left: cx + self.s(2),
                top: swatch_y,
                right: cx + self.s(2) + swatch_sz,
                bottom: swatch_y + swatch_sz,
            };
            self.toolbar.buttons.push((eye_r, ToolbarHit::Eyedropper));
            cx = eye_r.right + self.s(54);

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

            let sel_is_shape = matches!(
                self.selected_idx.and_then(|i| self.annotations.get(i)),
                Some(Annotation::Rect { .. } | Annotation::Ellipse { .. })
            );
            let sel_is_text = matches!(
                self.selected_idx.and_then(|i| self.annotations.get(i)),
                Some(Annotation::Text { .. })
            );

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
            } else if matches!(self.tool, Tool::Rect | Tool::Ellipse) || sel_is_shape {
                let act_h = self.s(22);
                let act_y = row2_top + (row2_h - act_h) / 2;
                let fill_w = self.s(86);
                let fx = cx + self.s(12);
                if fx + fill_w <= w - pad_x {
                    self.toolbar.buttons.push((
                        RECT {
                            left: fx,
                            top: act_y,
                            right: fx + fill_w,
                            bottom: act_y + act_h,
                        },
                        ToolbarHit::ShapeFill,
                    ));
                }
            } else if self.tool == Tool::Text || self.active_text.is_some() || sel_is_text {
                let act_h = self.s(22);
                let act_y = row2_top + (row2_h - act_h) / 2;
                let mut fx = cx + self.s(12);
                let font_w = self.s(82);
                if fx + font_w <= w - pad_x {
                    self.toolbar.buttons.push((
                        RECT {
                            left: fx,
                            top: act_y,
                            right: fx + font_w,
                            bottom: act_y + act_h,
                        },
                        ToolbarHit::TextFont,
                    ));
                    fx += font_w + self.s(5);
                }
                let bg_w = self.s(82);
                if fx + bg_w <= w - pad_x {
                    self.toolbar.buttons.push((
                        RECT {
                            left: fx,
                            top: act_y,
                            right: fx + bg_w,
                            bottom: act_y + act_h,
                        },
                        ToolbarHit::TextBg,
                    ));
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
            let ch = self.s(226).min(vh - self.s(32));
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
    pub(super) fn view_to_img(&self, vx: i32, vy: i32) -> (f32, f32) {
        let ix = ((vx - self.fit_rect.left) as f32 / self.zoom).clamp(0.0, self.img_w as f32);
        let iy = ((vy - self.fit_rect.top) as f32 / self.zoom).clamp(0.0, self.img_h as f32);
        (ix, iy)
    }

    #[inline]
    pub(super) fn view_to_img_unclamped(&self, vx: i32, vy: i32) -> (f32, f32) {
        let ix = (vx - self.fit_rect.left) as f32 / self.zoom.max(0.01);
        let iy = (vy - self.fit_rect.top) as f32 / self.zoom.max(0.01);
        (ix, iy)
    }

    #[inline]
    pub(super) fn img_to_view(&self, ix: f32, iy: f32) -> (f32, f32) {
        (
            self.fit_rect.left as f32 + ix * self.zoom,
            self.fit_rect.top as f32 + iy * self.zoom,
        )
    }

    #[inline]
    pub(super) fn img_rect_to_view(&self, r: RECT) -> RECT {
        let (l, t) = self.img_to_view(r.left as f32, r.top as f32);
        let (ri, b) = self.img_to_view(r.right as f32, r.bottom as f32);
        RECT {
            left: l.round() as i32,
            top: t.round() as i32,
            right: ri.round() as i32,
            bottom: b.round() as i32,
        }
    }

    pub(super) unsafe fn ensure_backbuffer(&mut self, hdc: HDC, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if !self.bb_dc.0.is_null() && self.bb_w == w && self.bb_h == h && !self.bb_bits.is_null()
        {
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

    pub(super) unsafe fn destroy_backbuffer(&mut self) {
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
    pub(super) fn needs_composite(&self, include_live_draft: bool) -> bool {
        self.floating.is_some()
            || !self.annotations.is_empty()
            || (include_live_draft
                && (matches!(self.drag, DragOp::Drawing { .. }) || self.active_text.is_some()))
    }

    pub(super) unsafe fn action_copy_to_clipboard(&mut self, hwnd: HWND) {
        self.commit_active_text(false);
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

    pub(super) unsafe fn action_cut_to_clipboard(&mut self, hwnd: HWND) {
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

    pub(super) unsafe fn action_save_overwrite(&mut self, hwnd: HWND) -> DeferredModalAction {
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

    pub(super) unsafe fn action_save_to_path(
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
        let compression = self.cfg.screenshots_compression;
        let Some(bytes) = io::encode_surface(&mut surface, fmt, quality, compression) else {
            drop(surface);
            ipc::trim_process_working_set();
            self.set_status(hwnd, "Ошибка кодирования изображения", false);
            let _ = InvalidateRect(hwnd, None, false);
            return;
        };

        match io::save_image_atomic(&target, &bytes) {
            Ok(()) => {
                let preencoded_png = if fmt == ScreenshotFormat::Png {
                    Some(bytes.as_slice())
                } else {
                    None
                };
                let _ = io::copy_surface_to_clipboard(&surface, None, preencoded_png);
                self.source_path = Some(target.clone());
                self.file_name = target
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("image.png")
                    .to_string();
                self.dirty_since_save = false;
                let title = self.build_window_title_wide();
                let _ = SetWindowTextW(hwnd, PCWSTR(title.as_ptr()));
                notify_screenshots_history_changed();
                self.set_status(hwnd, "Сохранено и скопировано в буфер", true);
            }
            Err(_) => {
                self.set_status(hwnd, "Не удалось сохранить файл на диск", false);
            }
        }
        drop(surface);
        drop(bytes);
        ipc::trim_process_working_set();
        let _ = InvalidateRect(hwnd, None, false);
    }

    pub(super) fn hit_test_crop_handle(&self, vx: i32, vy: i32) -> Option<ResizeHandle> {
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

    pub(super) fn hit_test_floating_handle(&self, vx: i32, vy: i32) -> Option<ResizeHandle> {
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

    pub(super) fn hit_test_floating_body(&self, vx: i32, vy: i32) -> bool {
        let Some(ref layer) = self.floating else {
            return false;
        };
        let vr = self.img_rect_to_view(layer.dest_rect);
        pt_in_rect(vr, vx, vy)
    }

    pub(super) fn hit_test_selection_body(&self, vx: i32, vy: i32) -> bool {
        let Some(sel) = self.selection_rect else {
            return false;
        };
        let vr = self.img_rect_to_view(sel);
        pt_in_rect(vr, vx, vy)
    }

    pub(super) fn hit_test_toolbar(&self, x: i32, y: i32) -> Option<ToolbarHit> {
        for &(r, hit) in &self.toolbar.buttons {
            if pt_in_rect(r, x, y) {
                return Some(hit);
            }
        }
        None
    }

    pub(super) fn hit_test_selected_endpoint(&self, vx: i32, vy: i32) -> Option<EndpointHandle> {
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

    pub(super) fn hit_test_selected_rect_handle(&self, vx: i32, vy: i32) -> Option<ResizeHandle> {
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

    pub(super) fn hit_test_annotation(&self, ix: f32, iy: f32) -> Option<usize> {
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
}

impl Drop for EditorState {
    fn drop(&mut self) {
        unsafe {
            self.d2d = None;
            self.destroy_backbuffer();
            for hicon in [&mut self.owned_big_icon, &mut self.owned_small_icon] {
                if !hicon.0.is_null() {
                    let _ = DestroyIcon(*hicon);
                    *hicon = HICON::default();
                }
            }
        }
    }
}
