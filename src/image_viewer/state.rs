use super::assoc::resolve_viewer_input_path;
use super::compare::{CompareMode, CompareState};
use super::{
    s, VIEWER_ANIM_TIMER_ID, VIEWER_PROXY_MAX_DIM, VIEWER_PROXY_MAX_PIXELS, VIEWER_PROXY_MIN_DIM,
    VIEWER_STATUS_DP, VIEWER_STATUS_TIMER_ID, VIEWER_TOOLTIP_TIMER_ID, VIEWER_TOAST_MS,
    VIEWER_TOPBAR_DP, VIEWER_ZOOM_TICK_MS, VIEWER_ZOOM_TIMER_ID,
};
use crate::config::AppConfig;
use crate::ipc;
use crate::monitors::{get_monitor_at_cursor, get_primary_monitor, MonitorDescriptor};
use crate::screenshots::io::{self, PixelBuffer, PixelSurface, ViewerLoadedImage};
use crate::screenshots::{self, history};
use crate::ui_common::{create_ui_font, pt_in_rect, to_wide, ui_font_face, Canvas};
use std::cmp::Ordering as CmpOrdering;
use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::time::Instant;
use windows::Win32::Foundation::{HINSTANCE, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, HBITMAP, HDC, HFONT,
    HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, KillTimer, LoadCursorW, SetTimer, HCURSOR, HICON, IDC_ARROW, IDC_HAND,
    IDC_SIZEALL, IDC_SIZEWE,
};

#[cfg(windows)]
#[link(name = "shlwapi")]
extern "system" {
    fn StrCmpLogicalW(psz1: *const u16, psz2: *const u16) -> i32;
}

pub(super) fn monitor_proxy_max_dim(mon: Option<MonitorDescriptor>) -> u32 {
    mon.map(|m| {
        let w = (m.rc_monitor.right - m.rc_monitor.left).max(0) as u32;
        let h = (m.rc_monitor.bottom - m.rc_monitor.top).max(0) as u32;
        w.max(h).clamp(VIEWER_PROXY_MIN_DIM, VIEWER_PROXY_MAX_DIM)
    })
    .unwrap_or(VIEWER_PROXY_MIN_DIM)
}

pub(super) fn default_proxy_max_dim() -> u32 {
    monitor_proxy_max_dim(get_monitor_at_cursor().or_else(get_primary_monitor))
}

pub(super) unsafe fn window_proxy_max_dim(hwnd: HWND) -> u32 {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ViewerHit {
    Prev,
    Next,
    ZoomOut,
    ZoomFit,
    ZoomIn,
    RotateCw,
    Fullscreen,
    AnimToggle,
    Info,
    Compare,
    Convert,
    Edit,
    Copy,
    Reveal,
    Delete,
}

#[derive(Default)]
pub(super) struct ViewerToolbar {
    pub(super) buttons: Vec<(RECT, ViewerHit)>,
    pub(super) topbar_rect: RECT,
    pub(super) status_rect: RECT,
    pub(super) counter_rect: RECT,
    pub(super) zoom_group_rect: RECT,
    pub(super) sep1_x: i32,
    pub(super) sep2_x: i32,
    pub(super) sep_r1_x: Option<i32>,
    pub(super) sep_r2_x: Option<i32>,
}

pub(super) struct ViewerFonts {
    pub(super) small: HFONT,
}

impl ViewerFonts {
    pub(super) unsafe fn new(dpi: i32) -> Self {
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

pub(super) struct ViewerMips {
    pub(super) levels: Vec<PixelSurface>,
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
    pub(super) fn build(proxy: &PixelSurface) -> Self {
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

pub(super) struct ViewerState {
    pub(super) items: Vec<PathBuf>,
    pub(super) current_index: usize,
    /// True source dimensions (reflecting current `rotation_quarters`), used for status bar & zoom %.
    pub(super) orig_width: u32,
    pub(super) orig_height: u32,
    /// Screen-bounded display proxy (`<= 2560px` / `<= 4 MP`) or full native surface for smaller files.
    pub(super) proxy: PixelSurface,
    /// `true` when `proxy` already holds the native full-resolution image (no lazy full-res needed).
    pub(super) proxy_is_native: bool,
    /// Compact mipmap pyramid built ONLY from `proxy` (~2–3.6 MB instead of 20–44 MB on 5K/8K).
    pub(super) mips: ViewerMips,
    /// Full native surface loaded lazily only when zoomed beyond proxy dimensions, and released on fit/zoom-out.
    pub(super) full_res: Option<PixelSurface>,
    pub(super) full_res_failed: bool,
    /// Clockwise 90° rotation count (`0..4`) applied lazily when loading full-res or copying.
    pub(super) rotation_quarters: u8,
    pub(super) current_file_bytes: u64,
    pub(super) show_metadata: bool,
    pub(super) metadata: Option<io::ImageMetadata>,
    pub(super) anim: Option<io::AnimatedImageData>,
    pub(super) anim_frame_idx: usize,
    pub(super) anim_playing: bool,
    pub(super) cfg: AppConfig,
    pub(super) dpi: i32,
    pub(super) client_w: i32,
    pub(super) client_h: i32,
    pub(super) viewport_rect: RECT,
    /// `true` keeps the image auto-fitted to the viewport when resizing or switching photos.
    pub(super) fit_mode: bool,
    /// Current scale factor (`1.0` = 100% native pixels).
    pub(super) zoom: f64,
    pub(super) zoom_anim_active: bool,
    pub(super) zoom_target: f64,
    pub(super) zoom_anchor: Option<(i32, i32)>,
    pub(super) zoom_last_tick: Instant,
    /// Center of the image relative to the center of `viewport_rect` in client pixels.
    pub(super) pan_x: f64,
    pub(super) pan_y: f64,
    pub(super) panning: bool,
    pub(super) pan_last_x: i32,
    pub(super) pan_last_y: i32,
    pub(super) is_fullscreen: bool,
    pub(super) saved_window_style: isize,
    pub(super) saved_window_rect: RECT,
    pub(super) saved_was_maximized: bool,
    pub(super) toolbar: ViewerToolbar,
    pub(super) hovered_btn: Option<ViewerHit>,
    pub(super) pressed_btn: Option<ViewerHit>,
    pub(super) pending_tooltip: Option<(ViewerHit, RECT)>,
    pub(super) tooltip_hit: Option<ViewerHit>,
    pub(super) tooltip_anchor: RECT,
    pub(super) tracking_mouse: bool,
    pub(super) status_msg: Option<(String, bool)>,
    pub(super) edit_handoff: Option<(PathBuf, AppConfig)>,
    /// Cached reusable DIB backbuffer so panning/zooming never reallocates per frame.
    pub(super) backbuf_w: i32,
    pub(super) backbuf_h: i32,
    pub(super) backbuf_dc: HDC,
    pub(super) backbuf_bmp: HBITMAP,
    pub(super) backbuf_old: HGDIOBJ,
    pub(super) backbuf_ptr: *mut u32,
    /// Small topbar-only SDF canvas (~0.3 MB) — viewport and statusbar render straight into `backbuf_ptr`.
    pub(super) topbar_canvas: Canvas,
    pub(super) x_lut: Vec<(usize, usize, u32)>,
    pub(super) cursor_arrow: HCURSOR,
    pub(super) cursor_hand: HCURSOR,
    pub(super) cursor_move: HCURSOR,
    pub(super) cursor_sizewe: HCURSOR,
    pub(super) fonts: ViewerFonts,
    pub(super) owned_icons: Vec<HICON>,
    pub(super) compare: Option<CompareState>,
    pub(super) dragging_split: bool,
}

impl ViewerState {
    pub(super) fn new(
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
        let cursor_sizewe =
            unsafe { LoadCursorW(HINSTANCE::default(), IDC_SIZEWE).unwrap_or_default() };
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
            show_metadata: false,
            metadata: None,
            anim: None,
            anim_frame_idx: 0,
            anim_playing: false,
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
            pending_tooltip: None,
            tooltip_hit: None,
            tooltip_anchor: RECT::default(),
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
            cursor_sizewe,
            fonts,
            owned_icons: Vec::new(),
            compare: None,
            dragging_split: false,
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

    pub(super) fn clear_animation(&mut self, hwnd: HWND) {
        unsafe {
            let _ = KillTimer(hwnd, VIEWER_ANIM_TIMER_ID);
        }
        self.anim_playing = false;
        self.anim_frame_idx = 0;
        if self.anim.take().is_some() {
            ipc::trim_process_working_set();
        }
    }

    pub(super) fn init_current_animation(&mut self, hwnd: HWND) {
        self.clear_animation(hwnd);
        let Some(path) = self.current_path().map(Path::to_path_buf) else {
            return;
        };
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if ext != "gif" && ext != "webp" {
            return;
        }
        if let Some(anim) = io::load_animated_image(&path) {
            if anim.frames.len() > 1 {
                let first_delay = anim.frames[0].delay_ms.max(20);
                self.anim = Some(anim);
                self.anim_frame_idx = 0;
                self.anim_playing = true;
                self.relayout();
                unsafe {
                    let _ = SetTimer(hwnd, VIEWER_ANIM_TIMER_ID, first_delay, None);
                }
            }
        }
    }

    pub(super) fn toggle_anim_playback(&mut self, hwnd: HWND) {
        let Some(ref anim) = self.anim else {
            return;
        };
        if anim.frames.len() <= 1 {
            return;
        }
        self.anim_playing = !self.anim_playing;
        unsafe {
            if self.anim_playing {
                let delay = anim.frames[self.anim_frame_idx.min(anim.frames.len() - 1)]
                    .delay_ms
                    .max(20);
                let _ = SetTimer(hwnd, VIEWER_ANIM_TIMER_ID, delay, None);
            } else {
                let _ = KillTimer(hwnd, VIEWER_ANIM_TIMER_ID);
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    pub(super) fn step_anim_frame(&mut self, hwnd: HWND) {
        let Some(ref anim) = self.anim else {
            unsafe {
                let _ = KillTimer(hwnd, VIEWER_ANIM_TIMER_ID);
            }
            return;
        };
        if !self.anim_playing || anim.frames.len() <= 1 {
            unsafe {
                let _ = KillTimer(hwnd, VIEWER_ANIM_TIMER_ID);
            }
            return;
        }
        self.anim_frame_idx = (self.anim_frame_idx + 1) % anim.frames.len();
        let next_delay = anim.frames[self.anim_frame_idx].delay_ms.max(20);
        unsafe {
            let _ = SetTimer(hwnd, VIEWER_ANIM_TIMER_ID, next_delay, None);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    pub(super) fn step_anim_by(&mut self, hwnd: HWND, delta: isize) {
        let Some(ref anim) = self.anim else {
            return;
        };
        if anim.frames.len() <= 1 {
            return;
        }
        self.anim_playing = false;
        let len = anim.frames.len() as isize;
        self.anim_frame_idx = ((self.anim_frame_idx as isize + delta).rem_euclid(len)) as usize;
        unsafe {
            let _ = KillTimer(hwnd, VIEWER_ANIM_TIMER_ID);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    pub(super) fn active_display_surface(&self) -> &PixelSurface {
        if let Some(ref anim) = self.anim {
            if let Some(frame) = anim.frames.get(self.anim_frame_idx) {
                return &frame.surface;
            }
        }
        &self.proxy
    }

    pub(super) fn refresh_metadata_if_open(&mut self) {
        self.metadata = None;
        if self.show_metadata {
            if let Some(path) = self.current_path() {
                self.metadata = io::read_image_metadata(path);
            }
        }
    }

    pub(super) fn toggle_metadata_panel(&mut self, hwnd: HWND) {
        self.show_metadata = !self.show_metadata;
        if self.show_metadata && self.metadata.is_none() {
            if let Some(path) = self.current_path() {
                self.metadata = io::read_image_metadata(path);
            }
        }
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    /// Promotes to full native resolution lazily when zoomed past proxy dimensions (after zoom
    /// animation settles), and immediately releases full-res when zoomed back within proxy bounds.
    pub(super) fn sync_full_res_for_rect(&mut self, img_rect: RECT) {
        if self.proxy_is_native || self.anim.is_some() {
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
    pub(super) fn current_path(&self) -> Option<&Path> {
        self.items.get(self.current_index).map(PathBuf::as_path)
    }

    #[inline]
    pub(super) fn current_is_editable(&self) -> bool {
        self.cfg.enable_image_editor_module
            && self
                .current_path()
                .is_some_and(io::is_supported_image_extension)
    }

    #[inline]
    pub(super) fn scale_px(&self, dp: i32) -> i32 {
        s(dp, self.dpi)
    }

    #[inline]
    pub(super) fn can_navigate(&self) -> bool {
        self.items.len() > 1
    }

    fn refresh_current_file_size(&mut self) {
        self.current_file_bytes = self
            .current_path()
            .and_then(|p| fs::symlink_metadata(p).ok())
            .map(|m| m.len())
            .unwrap_or(0);
    }

    pub(super) fn compare_viewport_a(&self) -> RECT {
        if let Some(ref cmp) = self.compare {
            if cmp.mode == CompareMode::SideBySide {
                return CompareState::side_by_side_viewports(self.viewport_rect).0;
            }
        }
        self.viewport_rect
    }

    fn compute_fit_zoom(&self) -> f64 {
        let vp = self.compare_viewport_a();
        let pad = if self.is_fullscreen { 8 } else { 24 };
        let vw = (vp.right - vp.left - self.scale_px(pad)).max(16);
        let vh = (vp.bottom - vp.top - self.scale_px(pad)).max(16);
        let iw = self.orig_width.max(1) as f64;
        let ih = self.orig_height.max(1) as f64;
        (vw as f64 / iw).min(vh as f64 / ih).min(1.0).max(0.05)
    }

    pub(super) fn relayout(&mut self) {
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
        let btn_gap = self.scale_px(2);
        let sep_gap = self.scale_px(8);
        let btn_h = self.scale_px(28);
        let btn_y = (top_h - btn_h) / 2;

        // Left cluster: [Prev] [1 / N] [Next] | ([-] [100%] [+]) | [↻] [⛶] [▶]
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
        x += nav_w + btn_gap;

        let counter_w = self.scale_px(52);
        self.toolbar.counter_rect = RECT {
            left: x,
            top: btn_y,
            right: x + counter_w,
            bottom: btn_y + btn_h,
        };
        x += counter_w + btn_gap;

        self.toolbar.buttons.push((
            RECT {
                left: x,
                top: btn_y,
                right: x + nav_w,
                bottom: btn_y + btn_h,
            },
            ViewerHit::Next,
        ));
        x += nav_w + sep_gap;

        self.toolbar.sep1_x = x;
        x += 1 + sep_gap;

        // Unified compact zoom control: [−  100%  +]
        let zoom_left = x;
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
        x += zbtn_w;

        let fit_w = self.scale_px(50);
        self.toolbar.buttons.push((
            RECT {
                left: x,
                top: btn_y,
                right: x + fit_w,
                bottom: btn_y + btn_h,
            },
            ViewerHit::ZoomFit,
        ));
        x += fit_w;

        self.toolbar.buttons.push((
            RECT {
                left: x,
                top: btn_y,
                right: x + zbtn_w,
                bottom: btn_y + btn_h,
            },
            ViewerHit::ZoomIn,
        ));
        x += zbtn_w;
        self.toolbar.zoom_group_rect = RECT {
            left: zoom_left,
            top: btn_y,
            right: x,
            bottom: btn_y + btn_h,
        };
        x += sep_gap;

        self.toolbar.sep2_x = x;
        x += 1 + sep_gap;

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

        if self.anim.is_some() {
            x += self.scale_px(4);
            self.toolbar.buttons.push((
                RECT {
                    left: x,
                    top: btn_y,
                    right: x + zbtn_w,
                    bottom: btn_y + btn_h,
                },
                ViewerHit::AnimToggle,
            ));
            x += zbtn_w;
        }

        // Right cluster (right-to-left, logically grouped with muted vertical dividers):
        // [Редактировать  Инфо  Сравнить] | [Экспорт  Копировать  Папка] | [Удалить]
        self.toolbar.sep_r1_x = None;
        self.toolbar.sep_r2_x = None;
        let min_rx = x + self.scale_px(12);
        let mut rx = w - pad;
        let icon_w = self.scale_px(30);

        let mut push_right_group = |hits: &[ViewerHit], add_leading_sep: bool| -> Option<i32> {
            let group_count = hits.len() as i32;
            let group_w = group_count * icon_w + (group_count - 1).max(0) * btn_gap;
            if rx - group_w < min_rx {
                return None;
            }
            for (i, &hit) in hits.iter().enumerate() {
                self.toolbar.buttons.push((
                    RECT {
                        left: rx - icon_w,
                        top: btn_y,
                        right: rx,
                        bottom: btn_y + btn_h,
                    },
                    hit,
                ));
                rx -= icon_w;
                if i + 1 < hits.len() {
                    rx -= btn_gap;
                }
            }
            if add_leading_sep && rx - (sep_gap * 2 + 1) >= min_rx {
                rx -= sep_gap;
                let sep_x = rx - 1;
                rx = sep_x - sep_gap;
                Some(sep_x)
            } else {
                None
            }
        };

        self.toolbar.sep_r2_x = push_right_group(&[ViewerHit::Delete], true);
        if self.toolbar.sep_r2_x.is_some() {
            self.toolbar.sep_r1_x =
                push_right_group(&[ViewerHit::Reveal, ViewerHit::Copy, ViewerHit::Convert], true);
            if self.toolbar.sep_r1_x.is_some() {
                let _ =
                    push_right_group(&[ViewerHit::Compare, ViewerHit::Info, ViewerHit::Edit], false);
            }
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

    pub(super) fn clamp_pan(&mut self) {
        let vp = self.compare_viewport_a();
        let vw = (vp.right - vp.left).max(1) as f64;
        let vh = (vp.bottom - vp.top).max(1) as f64;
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

    pub(super) fn image_draw_rect(&self) -> RECT {
        let vp = self.compare_viewport_a();
        let vcx = (vp.left + vp.right) as f64 * 0.5;
        let vcy = (vp.top + vp.bottom) as f64 * 0.5;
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

    pub(super) fn can_pan(&self) -> bool {
        let vp = self.compare_viewport_a();
        let vw = (vp.right - vp.left).max(1) as f64;
        let vh = (vp.bottom - vp.top).max(1) as f64;
        (self.orig_width as f64 * self.zoom) > vw + 1.0
            || (self.orig_height as f64 * self.zoom) > vh + 1.0
    }

    pub(super) fn reset_to_fit(&mut self) {
        self.zoom_anim_active = false;
        self.fit_mode = true;
        self.zoom = self.compute_fit_zoom();
        self.zoom_target = self.zoom;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.release_full_res();
    }

    pub(super) fn stop_zoom_anim(&mut self, hwnd: HWND) {
        if self.zoom_anim_active {
            self.zoom_anim_active = false;
            unsafe {
                let _ = KillTimer(hwnd, VIEWER_ZOOM_TIMER_ID);
            }
        }
    }

    pub(super) fn animate_zoom_by(
        &mut self,
        hwnd: HWND,
        factor: f64,
        anchor_client: Option<(i32, i32)>,
    ) {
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

    pub(super) fn step_zoom_anim(&mut self, hwnd: HWND, force_alpha: Option<f64>) {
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

        let vp = self.compare_viewport_a();
        let vcx = (vp.left + vp.right) as f64 * 0.5;
        let vcy = (vp.top + vp.bottom) as f64 * 0.5;
        let (ax, ay) = anchor_client
            .map(|(x, y)| {
                if let Some(ref cmp) = self.compare {
                    if cmp.mode == CompareMode::SideBySide {
                        let (l_vp, r_vp, _) =
                            CompareState::side_by_side_viewports(self.viewport_rect);
                        if x >= r_vp.left {
                            let rcx = (r_vp.left + r_vp.right) as f64 * 0.5;
                            let lcx = (l_vp.left + l_vp.right) as f64 * 0.5;
                            return (lcx + (x as f64 - rcx), y as f64);
                        }
                    }
                }
                (x as f64, y as f64)
            })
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

    pub(super) fn toggle_fit_or_100(&mut self, anchor_client: Option<(i32, i32)>) {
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

    pub(super) fn rotate_90(&mut self, hwnd: HWND, clockwise: bool) {
        self.stop_zoom_anim(hwnd);
        self.full_res = None;
        self.full_res_failed = false;
        if let Some(rotated) = self.proxy.rotate_90(clockwise) {
            if let Some(ref mut anim) = self.anim {
                for frame in &mut anim.frames {
                    if let Some(rf) = frame.surface.rotate_90(clockwise) {
                        frame.surface = rf;
                    }
                }
                if let Some(first) = anim.frames.first() {
                    anim.width = first.surface.width;
                    anim.height = first.surface.height;
                }
            }
            std::mem::swap(&mut self.orig_width, &mut self.orig_height);
            self.rotation_quarters = (self.rotation_quarters + if clockwise { 1 } else { 3 }) & 3;
            self.mips.levels.clear();
            self.proxy = rotated;
            self.mips = ViewerMips::build(&self.proxy);
            if let Some(ref mut cmp) = self.compare {
                cmp.rotate_90(clockwise);
            }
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

    pub(super) fn hit_test_split_divider(&self, x: i32, y: i32) -> bool {
        let Some(ref cmp) = self.compare else {
            return false;
        };
        if cmp.mode != CompareMode::Split {
            return false;
        }
        if y < self.viewport_rect.top || y >= self.viewport_rect.bottom {
            return false;
        }
        let sx = cmp.split_x_in_rect(self.viewport_rect);
        let tol = self.scale_px(7).max(5);
        (x - sx).abs() <= tol
    }

    pub(super) fn load_compare_file(&mut self, hwnd: HWND, path: PathBuf, mode: CompareMode) -> bool {
        let path = resolve_viewer_input_path(path);
        let max_dim = unsafe { window_proxy_max_dim(hwnd) };
        let Some(loaded) = io::load_viewer_image_proxy(&path, max_dim, VIEWER_PROXY_MAX_PIXELS)
        else {
            self.set_status(hwnd, "Не удалось загрузить файл для сравнения.", true);
            return false;
        };
        let keep_split = self.compare.as_ref().map(|c| c.split_pos).unwrap_or(0.5);
        let mut cmp = CompareState::from_loaded(path, loaded, mode);
        cmp.split_pos = keep_split;
        cmp.apply_rotation_quarters(self.rotation_quarters);
        self.compare = Some(cmp);
        self.stop_zoom_anim(hwnd);
        if self.fit_mode {
            self.reset_to_fit();
        } else {
            self.clamp_pan();
        }
        ipc::trim_process_working_set();
        self.set_status(
            hwnd,
            format!("Сравнение (B): {}", self.compare.as_ref().map(|c| c.file_name()).unwrap_or("—")),
            false,
        );
        true
    }

    pub(super) fn compare_sibling(&mut self, hwnd: HWND, delta: isize) -> bool {
        let len = self.items.len();
        if len <= 1 {
            self.set_status(hwnd, "В папке нет других изображений для сравнения.", true);
            return false;
        }
        let base_idx = self
            .compare
            .as_ref()
            .and_then(|c| self.items.iter().position(|p| canonical_eq(p, &c.path)))
            .unwrap_or(self.current_index);
        let mode = self
            .compare
            .as_ref()
            .map(|c| c.mode)
            .unwrap_or(CompareMode::Split);
        let step = if delta >= 0 { 1isize } else { -1isize };
        let mut idx = base_idx;
        for _ in 0..(len - 1) {
            idx = ((idx as isize + step).rem_euclid(len as isize)) as usize;
            if idx == self.current_index && len > 2 {
                continue;
            }
            let candidate = self.items[idx].clone();
            if self.load_compare_file(hwnd, candidate, mode) {
                return true;
            }
        }
        self.set_status(hwnd, "Не удалось подобрать файл для сравнения.", true);
        false
    }

    pub(super) fn toggle_compare_mode(&mut self, hwnd: HWND) {
        let Some(ref mut cmp) = self.compare else {
            return;
        };
        cmp.toggle_mode();
        let mode_label = cmp.mode.display_name();
        self.stop_zoom_anim(hwnd);
        if self.fit_mode {
            self.reset_to_fit();
        } else {
            self.clamp_pan();
        }
        self.set_status(hwnd, format!("Режим сравнения: {mode_label}"), false);
    }

    pub(super) fn swap_compare_ab(&mut self, hwnd: HWND) -> bool {
        let Some(cmp) = self.compare.take() else {
            return false;
        };
        let Some(cur_path) = self.current_path().map(Path::to_path_buf) else {
            self.compare = Some(cmp);
            return false;
        };
        let cur_proxy = std::mem::replace(&mut self.proxy, cmp.proxy);
        let cur_mips = std::mem::replace(&mut self.mips, cmp.mips);
        let cur_full = std::mem::replace(&mut self.full_res, cmp.full_res);
        let cur_bytes = self.current_file_bytes;
        let cur_w = self.orig_width;
        let cur_h = self.orig_height;
        let cur_native = self.proxy_is_native;
        let cur_failed = self.full_res_failed;
        let cur_rot = self.rotation_quarters;

        self.orig_width = cmp.orig_width;
        self.orig_height = cmp.orig_height;
        self.current_file_bytes = cmp.file_bytes;
        self.proxy_is_native = cmp.proxy_is_native;
        self.full_res_failed = cmp.full_res_failed;
        self.rotation_quarters = cmp.rotation_quarters;

        if let Some(pos) = self.items.iter().position(|p| canonical_eq(p, &cmp.path)) {
            self.current_index = pos;
        } else {
            self.items.insert(0, cmp.path.clone());
            self.current_index = 0;
        }

        let mut next_cmp = CompareState::from_parts(
            cur_path,
            cur_bytes,
            cur_w,
            cur_h,
            cur_proxy,
            cur_native,
            cur_mips,
            cur_full,
            cur_failed,
            cur_rot,
            cmp.mode,
            cmp.split_pos,
        );
        next_cmp.refresh_file_size();
        self.compare = Some(next_cmp);
        self.refresh_current_file_size();
        self.refresh_metadata_if_open();
        self.clear_animation(hwnd);
        if self.fit_mode {
            self.reset_to_fit();
        } else {
            self.clamp_pan();
        }
        self.set_status(hwnd, "Изображения A и B поменяны местами.", false);
        true
    }

    pub(super) fn exit_compare(&mut self, hwnd: HWND) {
        self.dragging_split = false;
        if self.compare.take().is_some() {
            self.stop_zoom_anim(hwnd);
            if self.fit_mode {
                self.reset_to_fit();
            } else {
                self.clamp_pan();
            }
            ipc::trim_process_working_set();
            self.set_status(hwnd, "Режим сравнения закрыт.", false);
        }
    }

    pub(super) fn hit_test_toolbar(&self, x: i32, y: i32) -> Option<ViewerHit> {
        for &(r, hit) in &self.toolbar.buttons {
            if pt_in_rect(r, x, y) {
                return Some(hit);
            }
        }
        None
    }

    pub(super) fn toolbar_button_rect(&self, target: ViewerHit) -> Option<RECT> {
        self.toolbar
            .buttons
            .iter()
            .find(|(_, hit)| *hit == target)
            .map(|(r, _)| *r)
    }

    pub(super) fn tooltip_text_for(&self, hit: ViewerHit) -> &'static str {
        match hit {
            ViewerHit::Prev => "Предыдущее изображение (←)",
            ViewerHit::Next => "Следующее изображение (→)",
            ViewerHit::ZoomOut => "Уменьшить (−)",
            ViewerHit::ZoomFit => "По размеру окна / 100% (0)",
            ViewerHit::ZoomIn => "Увеличить (+)",
            ViewerHit::RotateCw => "Повернуть на 90° (R)",
            ViewerHit::Fullscreen => {
                if self.is_fullscreen {
                    "Выйти из полноэкранного режима (F11)"
                } else {
                    "На весь экран (F11)"
                }
            }
            ViewerHit::AnimToggle => {
                if self.anim_playing {
                    "Пауза анимации (P)"
                } else {
                    "Воспроизвести анимацию (P)"
                }
            }
            ViewerHit::Edit => {
                if !self.cfg.enable_image_editor_module {
                    "Редактор отключён в настройках"
                } else if self.current_is_editable() {
                    "Редактировать (E)"
                } else {
                    "Формат не поддерживается редактором"
                }
            }
            ViewerHit::Info => "Информация о файле (I)",
            ViewerHit::Compare => {
                if self.compare.is_some() {
                    "Сравнить изображения (C — режим, X — обмен)"
                } else {
                    "Сравнить изображения (C)"
                }
            }
            ViewerHit::Convert => "Экспорт / Конвертировать (Ctrl+S)",
            ViewerHit::Copy => "Копировать изображение (Ctrl+C)",
            ViewerHit::Reveal => "Открыть в папке",
            ViewerHit::Delete => "Удалить в корзину (Del)",
        }
    }

    pub(super) fn clear_tooltip(&mut self, hwnd: HWND) -> bool {
        unsafe {
            let _ = KillTimer(hwnd, VIEWER_TOOLTIP_TIMER_ID);
        }
        self.pending_tooltip = None;
        self.tooltip_hit.take().is_some()
    }

    pub(super) fn set_status(&mut self, hwnd: HWND, msg: impl Into<String>, is_error: bool) {
        self.status_msg = Some((msg.into(), is_error));
        unsafe {
            let _ = SetTimer(hwnd, VIEWER_STATUS_TIMER_ID, VIEWER_TOAST_MS, None);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    pub(super) fn build_window_title_wide(&self) -> Vec<u16> {
        let name = self
            .current_path()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Просмотр изображений");
        to_wide(&format!("{} — Easilith", name))
    }

    /// Loads `path` into the viewer and returns `true` if the active file (and window title) changed.
    pub(super) fn open_new_file(&mut self, hwnd: HWND, path: PathBuf) -> bool {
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
        self.refresh_metadata_if_open();
        self.init_current_animation(hwnd);
        self.relayout();
        self.reset_to_fit();
        self.status_msg = None;
        ipc::trim_process_working_set();
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
        true
    }

    /// Navigates to `target_idx` and returns `true` if the active file (and window title) changed.
    pub(super) fn navigate_to_index(&mut self, hwnd: HWND, target_idx: usize) -> bool {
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
            self.refresh_metadata_if_open();
            self.init_current_animation(hwnd);
            self.relayout();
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
    pub(super) fn navigate_by(&mut self, hwnd: HWND, delta: isize) -> bool {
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
                self.refresh_metadata_if_open();
                self.init_current_animation(hwnd);
                self.relayout();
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

    pub(super) fn action_copy_current(&mut self, hwnd: HWND) {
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

    pub(super) fn action_request_edit(&mut self, hwnd: HWND) -> bool {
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
    pub(super) fn apply_delete_outcome(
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
                        self.refresh_metadata_if_open();
                        self.init_current_animation(hwnd);
                        self.relayout();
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

pub(super) fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} Б", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} КБ", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} МБ", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub(super) fn canonical_eq(a: &Path, b: &Path) -> bool {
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

pub(super) fn collect_viewer_items(target: &Path, cfg: &AppConfig) -> (Vec<PathBuf>, usize) {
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
                    if let Ok(meta) = ent.metadata() {
                        if meta.is_file() && !io::is_dangerous_reparse_with_meta(&p, &meta) {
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
