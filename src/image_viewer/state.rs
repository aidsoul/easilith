use super::assoc::resolve_viewer_input_path;
use super::compare::{CompareMode, CompareState};
use super::d2d::ViewerD2dRenderer;
use super::worker::{
    AnimJob, CompareJob, FullResJob, PrefetchJob, PreloadedProxy, PrimaryJob, ViewerWorker,
    WorkerResult,
};
use super::{
    s, VIEWER_ANIM_TIMER_ID, VIEWER_FS_HIDE_MS, VIEWER_FS_HIDE_TIMER_ID, VIEWER_PROXY_MAX_DIM,
    VIEWER_PROXY_MAX_PIXELS, VIEWER_PROXY_MIN_DIM, VIEWER_STATUS_DP, VIEWER_STATUS_TIMER_ID,
    VIEWER_TOAST_MS, VIEWER_TOOLTIP_TIMER_ID, VIEWER_TOPBAR_DP, VIEWER_TRIM_DELAY_MS,
    VIEWER_TRIM_TIMER_ID, VIEWER_ZOOM_TICK_MS, VIEWER_ZOOM_TIMER_ID,
};
use crate::config::AppConfig;
use crate::ipc;
use crate::monitors::{get_monitor_at_cursor, get_primary_monitor, MonitorDescriptor};
use crate::screenshots::io::{self, PixelBuffer, PixelSurface, ViewerLoadedImage};
use crate::screenshots::{self, history};
use crate::ui_common::{create_ui_font, pt_in_rect, to_wide, ui_font_face, Canvas};
#[cfg(windows)]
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

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn downsample_bgr24_row_sse2(
    src_row0: &[u8],
    src_row1: &[u8],
    dst_row: &mut [u8],
    nw: usize,
) {
    use std::arch::x86_64::{
        __m128i, _mm_add_epi16, _mm_cvtsi128_si32, _mm_loadl_epi64, _mm_packus_epi16,
        _mm_set1_epi16, _mm_setzero_si128, _mm_srli_epi16, _mm_srli_si128, _mm_unpacklo_epi8,
    };
    let zero = _mm_setzero_si128();
    let two = _mm_set1_epi16(2);
    let row_len = src_row0.len().min(src_row1.len());
    let mut dx = 0usize;
    while dx < nw {
        let c0 = dx * 6;
        if c0 + 8 > row_len {
            break;
        }
        let r0 = _mm_loadl_epi64(src_row0.as_ptr().add(c0) as *const __m128i);
        let r1 = _mm_loadl_epi64(src_row1.as_ptr().add(c0) as *const __m128i);
        let vsum = _mm_add_epi16(_mm_unpacklo_epi8(r0, zero), _mm_unpacklo_epi8(r1, zero));
        let shifted = _mm_srli_si128(vsum, 6);
        let sum4 = _mm_add_epi16(_mm_add_epi16(vsum, shifted), two);
        let avg = _mm_srli_epi16(sum4, 2);
        let packed = _mm_packus_epi16(avg, zero);
        let val = _mm_cvtsi128_si32(packed) as u32;
        let d = dx * 3;
        *dst_row.get_unchecked_mut(d) = val as u8;
        *dst_row.get_unchecked_mut(d + 1) = (val >> 8) as u8;
        *dst_row.get_unchecked_mut(d + 2) = (val >> 16) as u8;
        dx += 1;
    }
    while dx < nw {
        let c0 = dx * 6;
        let c1 = c0 + 3;
        let d = dx * 3;
        dst_row[d] = ((src_row0[c0] as u32
            + src_row0[c1] as u32
            + src_row1[c0] as u32
            + src_row1[c1] as u32
            + 2)
            >> 2) as u8;
        dst_row[d + 1] = ((src_row0[c0 + 1] as u32
            + src_row0[c1 + 1] as u32
            + src_row1[c0 + 1] as u32
            + src_row1[c1 + 1] as u32
            + 2)
            >> 2) as u8;
        dst_row[d + 2] = ((src_row0[c0 + 2] as u32
            + src_row0[c1 + 2] as u32
            + src_row1[c0 + 2] as u32
            + src_row1[c1 + 2] as u32
            + 2)
            >> 2) as u8;
        dx += 1;
    }
}

#[inline(always)]
fn downsample_bgra32_px_scalar(
    src_row0: &[u8],
    src_row1: &[u8],
    dst_row: &mut [u8],
    dx: usize,
) {
    let c0 = dx * 8;
    let c1 = c0 + 4;
    let a0 = src_row0[c0 + 3] as u32;
    let a1 = src_row0[c1 + 3] as u32;
    let a2 = src_row1[c0 + 3] as u32;
    let a3 = src_row1[c1 + 3] as u32;
    let d = dx * 4;
    if (a0 & a1 & a2 & a3) == 255 {
        dst_row[d] = ((src_row0[c0] as u32
            + src_row0[c1] as u32
            + src_row1[c0] as u32
            + src_row1[c1] as u32
            + 2)
            >> 2) as u8;
        dst_row[d + 1] = ((src_row0[c0 + 1] as u32
            + src_row0[c1 + 1] as u32
            + src_row1[c0 + 1] as u32
            + src_row1[c1 + 1] as u32
            + 2)
            >> 2) as u8;
        dst_row[d + 2] = ((src_row0[c0 + 2] as u32
            + src_row0[c1 + 2] as u32
            + src_row1[c0 + 2] as u32
            + src_row1[c1 + 2] as u32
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
            dst_row[d] = ((src_row0[c0] as u32 * a0
                + src_row0[c1] as u32 * a1
                + src_row1[c0] as u32 * a2
                + src_row1[c1] as u32 * a3
                + half)
                / sum_a)
                .min(255) as u8;
            dst_row[d + 1] = ((src_row0[c0 + 1] as u32 * a0
                + src_row0[c1 + 1] as u32 * a1
                + src_row1[c0 + 1] as u32 * a2
                + src_row1[c1 + 1] as u32 * a3
                + half)
                / sum_a)
                .min(255) as u8;
            dst_row[d + 2] = ((src_row0[c0 + 2] as u32 * a0
                + src_row0[c1 + 2] as u32 * a1
                + src_row1[c0 + 2] as u32 * a2
                + src_row1[c1 + 2] as u32 * a3
                + half)
                / sum_a)
                .min(255) as u8;
            dst_row[d + 3] = avg_a as u8;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn downsample_bgra32_row_sse2(
    src_row0: &[u8],
    src_row1: &[u8],
    dst_row: &mut [u8],
    nw: usize,
) {
    use std::arch::x86_64::{
        __m128i, _mm_add_epi16, _mm_and_si128, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_movemask_epi8,
        _mm_packus_epi16, _mm_set1_epi16, _mm_set1_epi32, _mm_setzero_si128, _mm_srli_epi16,
        _mm_storel_epi64, _mm_unpackhi_epi64, _mm_unpackhi_epi8, _mm_unpacklo_epi64,
        _mm_unpacklo_epi8,
    };
    let zero = _mm_setzero_si128();
    let two = _mm_set1_epi16(2);
    let ff = _mm_set1_epi32(-1i32);
    let mut dx = 0usize;
    while dx + 1 < nw {
        let c0 = dx * 8;
        let r0 = _mm_loadu_si128(src_row0.as_ptr().add(c0) as *const __m128i);
        let r1 = _mm_loadu_si128(src_row1.as_ptr().add(c0) as *const __m128i);
        let a_and = _mm_and_si128(r0, r1);
        let a_eq = _mm_cmpeq_epi8(a_and, ff);
        if (_mm_movemask_epi8(a_eq) & 0x8888) == 0x8888 {
            let s01 = _mm_add_epi16(_mm_unpacklo_epi8(r0, zero), _mm_unpacklo_epi8(r1, zero));
            let s23 = _mm_add_epi16(_mm_unpackhi_epi8(r0, zero), _mm_unpackhi_epi8(r1, zero));
            let evens = _mm_unpacklo_epi64(s01, s23);
            let odds = _mm_unpackhi_epi64(s01, s23);
            let sum = _mm_add_epi16(_mm_add_epi16(evens, odds), two);
            let avg = _mm_srli_epi16(sum, 2);
            let packed = _mm_packus_epi16(avg, zero);
            _mm_storel_epi64(dst_row.as_mut_ptr().add(dx * 4) as *mut __m128i, packed);
        } else {
            downsample_bgra32_px_scalar(src_row0, src_row1, dst_row, dx);
            downsample_bgra32_px_scalar(src_row0, src_row1, dst_row, dx + 1);
        }
        dx += 2;
    }
    if dx < nw {
        downsample_bgra32_px_scalar(src_row0, src_row1, dst_row, dx);
    }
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
                let src_row0 = &data[r0..r0 + row_bytes];
                let src_row1 = &data[r1..r1 + row_bytes];
                let dst_row = &mut out[dy * nw * 3..(dy + 1) * nw * 3];
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    downsample_bgr24_row_sse2(src_row0, src_row1, dst_row, nw);
                }
                #[cfg(not(target_arch = "x86_64"))]
                for dx in 0..nw {
                    let c0 = dx * 6;
                    let c1 = c0 + 3;
                    let d = dx * 3;
                    dst_row[d] = ((src_row0[c0] as u32
                        + src_row0[c1] as u32
                        + src_row1[c0] as u32
                        + src_row1[c1] as u32
                        + 2)
                        >> 2) as u8;
                    dst_row[d + 1] = ((src_row0[c0 + 1] as u32
                        + src_row0[c1 + 1] as u32
                        + src_row1[c0 + 1] as u32
                        + src_row1[c1 + 1] as u32
                        + 2)
                        >> 2) as u8;
                    dst_row[d + 2] = ((src_row0[c0 + 2] as u32
                        + src_row0[c1 + 2] as u32
                        + src_row1[c0 + 2] as u32
                        + src_row1[c1 + 2] as u32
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
                let src_row0 = &data[r0..r0 + row_bytes];
                let src_row1 = &data[r1..r1 + row_bytes];
                let dst_row = &mut out[dy * nw * 4..(dy + 1) * nw * 4];
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    downsample_bgra32_row_sse2(src_row0, src_row1, dst_row, nw);
                }
                #[cfg(not(target_arch = "x86_64"))]
                for dx in 0..nw {
                    downsample_bgra32_px_scalar(src_row0, src_row1, dst_row, dx);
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

    /// Builds intermediate 2x SSE2 mipmaps strictly larger than `stop_dim` (for huge `full_res`
    /// surfaces such as 12K/24K images). Returns empty for normal 4K/5K images (`0` extra RAM).
    pub(super) fn build_for_full_res(full: &PixelSurface, stop_dim: u32) -> Self {
        let stop = stop_dim.max(1024);
        if full.width <= stop.saturating_mul(2) && full.height <= stop.saturating_mul(2) {
            return Self { levels: Vec::new() };
        }
        let mut levels: Vec<PixelSurface> = Vec::new();
        loop {
            let next = match levels.last() {
                Some(prev) => downsample_surface_2x(prev),
                None => downsample_surface_2x(full),
            };
            let Some(lvl) = next else {
                break;
            };
            if lvl.width <= stop && lvl.height <= stop {
                break;
            }
            levels.push(lvl);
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
    /// Intermediate 2x mipmaps built lazily on the worker thread for huge `full_res` images only.
    pub(super) full_mips: ViewerMips,
    pub(super) full_res_loading: bool,
    pub(super) full_res_failed: bool,
    /// Clockwise 90° rotation count (`0..4`) applied lazily when loading full-res or copying.
    pub(super) rotation_quarters: u8,
    /// Rotation count already physically applied to CPU surfaces (`proxy`/`mips`/`full_res`/`anim`).
    /// Delta `(rotation_quarters - surface_rotation_quarters) & 3` is applied on GPU via `SetTransform`.
    pub(super) surface_rotation_quarters: u8,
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
    pub(super) fs_chrome_visible: bool,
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
    /// Dirty-viewport tracking so toolbar hover/tooltip/status updates reuse the rendered image in `backbuf`.
    pub(super) viewport_dirty: bool,
    pub(super) split_dirty_range: Option<(i32, i32)>,
    pub(super) last_drawn_split_x: Option<i32>,
    pub(super) tooltip_under_rect: Option<RECT>,
    pub(super) tooltip_under_buf: Vec<u32>,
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
    /// Ephemeral background decode/prefetch thread (`0.0%` idle CPU) and 2-slot `±1` proxy cache.
    pub(super) worker: Option<ViewerWorker>,
    pub(super) prefetch_cache: Vec<PreloadedProxy>,
    pub(super) last_nav_dir: isize,
    pub(super) pending_nav_index: Option<usize>,
    /// Lazy-initialized Direct2D 1.0 hardware viewport renderer (with automatic GDI fallback).
    pub(super) d2d: Option<ViewerD2dRenderer>,
    pub(super) d2d_disabled: bool,
    pub(super) surface_epoch: u64,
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

        let d2d_disabled = !cfg.image_viewer_gpu_accel;

        Self {
            items,
            current_index,
            orig_width: loaded.orig_width,
            orig_height: loaded.orig_height,
            proxy: loaded.surface,
            proxy_is_native: loaded.is_full_res,
            mips,
            full_res: None,
            full_mips: ViewerMips { levels: Vec::new() },
            full_res_loading: false,
            full_res_failed: false,
            rotation_quarters: 0,
            surface_rotation_quarters: 0,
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
            fs_chrome_visible: false,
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
            viewport_dirty: true,
            split_dirty_range: None,
            last_drawn_split_x: None,
            tooltip_under_rect: None,
            tooltip_under_buf: Vec::new(),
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
            worker: None,
            prefetch_cache: Vec::with_capacity(2),
            last_nav_dir: 1,
            pending_nav_index: None,
            d2d: None,
            d2d_disabled,
            surface_epoch: 1,
        }
    }

    #[inline]
    pub(super) fn pending_gpu_rotation(&self) -> u8 {
        (self.rotation_quarters + 4 - (self.surface_rotation_quarters & 3)) & 3
    }

    /// Physically rotates CPU buffers (`proxy`, `mips`, `full_res`, `anim`, `compare`) to match
    /// `rotation_quarters` when switching to GDI fallback or encoding/copying pixels.
    pub(super) fn materialize_pending_rotation(&mut self) {
        let mut changed = false;
        let q = self.pending_gpu_rotation();
        if q != 0 {
            let mut proxy_ok = true;
            match q {
                1 => {
                    if let Some(rotated) = self.proxy.rotate_90(true) {
                        self.mips.levels.clear();
                        self.proxy = rotated;
                        self.mips = ViewerMips::build(&self.proxy);
                    } else {
                        proxy_ok = false;
                    }
                }
                2 => {
                    self.proxy.rotate_180_in_place();
                    self.mips.levels.clear();
                    self.mips = ViewerMips::build(&self.proxy);
                }
                3 => {
                    if let Some(rotated) = self.proxy.rotate_90(false) {
                        self.mips.levels.clear();
                        self.proxy = rotated;
                        self.mips = ViewerMips::build(&self.proxy);
                    } else {
                        proxy_ok = false;
                    }
                }
                _ => {}
            }
            if proxy_ok {
                self.full_res = self.full_res.take().and_then(|s| s.rotate_quarters(q));
                let stop_dim = self.proxy.width.max(self.proxy.height);
                self.full_mips = self
                    .full_res
                    .as_ref()
                    .map(|s| ViewerMips::build_for_full_res(s, stop_dim))
                    .unwrap_or_else(|| ViewerMips { levels: Vec::new() });
                self.full_res_loading = false;
                self.full_res_failed = false;
                if let Some(ref mut anim) = self.anim {
                    for frame in &mut anim.frames {
                        match q {
                            1 => {
                                if let Some(rf) = frame.surface.rotate_90(true) {
                                    frame.surface = rf;
                                }
                            }
                            2 => {
                                frame.surface.rotate_180_in_place();
                            }
                            3 => {
                                if let Some(rf) = frame.surface.rotate_90(false) {
                                    frame.surface = rf;
                                }
                            }
                            _ => {}
                        }
                    }
                    if let Some(first) = anim.frames.first() {
                        anim.width = first.surface.width;
                        anim.height = first.surface.height;
                    }
                }
                self.surface_rotation_quarters = self.rotation_quarters;
                changed = true;
            }
        }
        if let Some(ref mut cmp) = self.compare {
            if cmp.materialize_pending_rotation() {
                changed = true;
            }
        }
        if changed {
            if let Some(ref worker) = self.worker {
                let _ = worker.bump_full_gen();
            }
            self.bump_surface_epoch();
            self.mark_viewport_dirty();
        }
    }

    /// Refreshes live viewer settings on single-instance handoff so toggles changed in Settings
    /// (such as GPU acceleration, checkerboard, or wheel mode) take effect without closing the window.
    pub(super) fn sync_live_viewer_prefs(&mut self) {
        let fresh = AppConfig::load_or_default("config.toml");
        self.cfg.image_viewer_wheel_mode = fresh.image_viewer_wheel_mode;
        self.cfg.image_viewer_checkerboard = fresh.image_viewer_checkerboard;
        if self.cfg.image_viewer_gpu_accel != fresh.image_viewer_gpu_accel {
            self.cfg.image_viewer_gpu_accel = fresh.image_viewer_gpu_accel;
            if fresh.image_viewer_gpu_accel {
                self.d2d_disabled = false;
            } else {
                self.materialize_pending_rotation();
                self.d2d = None;
                self.d2d_disabled = true;
                ipc::trim_process_working_set();
            }
            self.mark_viewport_dirty();
        }
    }

    #[inline]
    pub(super) fn bump_surface_epoch(&mut self) {
        self.surface_epoch = self.surface_epoch.wrapping_add(1);
    }

    #[inline]
    pub(super) fn chrome_visible(&self) -> bool {
        !self.is_fullscreen || self.fs_chrome_visible || self.status_msg.is_some()
    }

    #[inline]
    pub(super) fn is_in_overlay_chrome(&self, y: i32) -> bool {
        self.is_fullscreen
            && self.chrome_visible()
            && (y < self.toolbar.topbar_rect.bottom || y >= self.toolbar.status_rect.top)
    }

    #[inline]
    pub(super) fn mark_viewport_dirty(&mut self) {
        self.viewport_dirty = true;
        self.split_dirty_range = None;
    }

    #[inline]
    pub(super) fn mark_split_moved(&mut self, old_x: i32, new_x: i32) {
        if self.viewport_dirty {
            return;
        }
        let lo = old_x.min(new_x);
        let hi = old_x.max(new_x);
        self.split_dirty_range = Some(match self.split_dirty_range {
            Some((a, b)) => (a.min(lo), b.max(hi)),
            None => (lo, hi),
        });
    }

    pub(super) fn reveal_fs_chrome(&mut self, hwnd: HWND, keep_open: bool) {
        if !self.is_fullscreen {
            return;
        }
        if !self.fs_chrome_visible {
            self.fs_chrome_visible = true;
            self.mark_viewport_dirty();
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        unsafe {
            if keep_open {
                let _ = KillTimer(hwnd, VIEWER_FS_HIDE_TIMER_ID);
            } else {
                let _ = SetTimer(hwnd, VIEWER_FS_HIDE_TIMER_ID, VIEWER_FS_HIDE_MS, None);
            }
        }
    }

    pub(super) fn hide_fs_chrome(&mut self, hwnd: HWND) {
        unsafe {
            let _ = KillTimer(hwnd, VIEWER_FS_HIDE_TIMER_ID);
        }
        if self.is_fullscreen && self.fs_chrome_visible {
            self.fs_chrome_visible = false;
            self.hovered_btn = None;
            self.pressed_btn = None;
            let _ = self.clear_tooltip(hwnd);
            self.mark_viewport_dirty();
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
    }

    #[inline]
    pub(super) fn schedule_idle_trim(&self, hwnd: HWND) {
        unsafe {
            let _ = SetTimer(hwnd, VIEWER_TRIM_TIMER_ID, VIEWER_TRIM_DELAY_MS, None);
        }
    }

    pub(super) fn start_worker(&mut self, hwnd: HWND) {
        self.worker = Some(ViewerWorker::spawn(hwnd));
        self.request_current_animation_async(hwnd);
        self.schedule_prefetch(hwnd);
    }

    fn desired_prefetch_paths(&self) -> Vec<PathBuf> {
        let len = self.items.len();
        if len <= 1 {
            return Vec::new();
        }
        let anchor = self.pending_nav_index.unwrap_or(self.current_index);
        let first_step = if self.last_nav_dir >= 0 { 1isize } else { -1isize };
        let second_step = -first_step;
        let idx1 = ((anchor as isize + first_step).rem_euclid(len as isize)) as usize;
        let idx2 = ((anchor as isize + second_step).rem_euclid(len as isize)) as usize;
        let mut out = Vec::with_capacity(2);
        if idx1 != anchor {
            out.push(self.items[idx1].clone());
        }
        if idx2 != anchor && idx2 != idx1 {
            out.push(self.items[idx2].clone());
        }
        out
    }

    pub(super) fn schedule_prefetch(&mut self, hwnd: HWND) {
        let desired = self.desired_prefetch_paths();
        let max_dim = unsafe { window_proxy_max_dim(hwnd) };
        self.prefetch_cache
            .retain(|entry| entry.max_dim == max_dim && desired.iter().any(|p| p == &entry.path));
        let Some(ref worker) = self.worker else {
            return;
        };
        if desired.is_empty() {
            return;
        }
        let gen = worker.current_nav_gen();
        let mut jobs = Vec::with_capacity(desired.len());
        for path in desired {
            if !self.prefetch_cache.iter().any(|e| e.path == path) {
                jobs.push(PrefetchJob { gen, path, max_dim });
            }
        }
        if !jobs.is_empty() {
            worker.request_prefetch(jobs);
        }
    }

    fn take_prefetched(&mut self, path: &Path, max_dim: u32) -> Option<PreloadedProxy> {
        let pos = self
            .prefetch_cache
            .iter()
            .position(|e| e.max_dim == max_dim && e.path == path)?;
        Some(self.prefetch_cache.remove(pos))
    }

    fn apply_preloaded_image(&mut self, hwnd: HWND, idx: usize, preloaded: PreloadedProxy) {
        self.stop_zoom_anim(hwnd);
        self.pending_nav_index = None;
        self.current_index = idx;
        self.full_res = None;
        self.full_mips.levels.clear();
        self.full_res_loading = false;
        self.full_res_failed = false;
        self.rotation_quarters = 0;
        self.surface_rotation_quarters = 0;
        self.orig_width = preloaded.loaded.orig_width;
        self.orig_height = preloaded.loaded.orig_height;
        self.proxy_is_native = preloaded.loaded.is_full_res;
        self.proxy = preloaded.loaded.surface;
        self.mips = preloaded.mips;
        self.current_file_bytes = preloaded.file_bytes;
        self.refresh_metadata_if_open();
        self.request_current_animation_async(hwnd);
        self.relayout();
        self.reset_to_fit();
        self.status_msg = None;
        self.bump_surface_epoch();
        self.mark_viewport_dirty();
        self.schedule_prefetch(hwnd);
        self.schedule_idle_trim(hwnd);
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    fn set_loaded_image(&mut self, loaded: ViewerLoadedImage) {
        self.full_res = None;
        self.full_mips.levels.clear();
        self.full_res_loading = false;
        self.full_res_failed = false;
        self.rotation_quarters = 0;
        self.surface_rotation_quarters = 0;
        self.mips.levels.clear();
        self.orig_width = loaded.orig_width;
        self.orig_height = loaded.orig_height;
        self.proxy_is_native = loaded.is_full_res;
        self.mips = ViewerMips::build(&loaded.surface);
        self.proxy = loaded.surface;
        self.bump_surface_epoch();
        self.mark_viewport_dirty();
    }

    fn release_full_res(&mut self) {
        self.full_res_loading = false;
        self.full_mips.levels.clear();
        if self.full_res.take().is_some() {
            self.bump_surface_epoch();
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
            self.bump_surface_epoch();
            self.mark_viewport_dirty();
            ipc::trim_process_working_set();
        }
    }

    pub(super) fn request_current_animation_async(&mut self, hwnd: HWND) {
        self.clear_animation(hwnd);
        let Some(path) = self.current_path().map(Path::to_path_buf) else {
            return;
        };
        if !io::is_likely_animated_image(&path) {
            return;
        }
        if let Some(ref worker) = self.worker {
            let gen = worker.current_nav_gen();
            worker.request_anim(AnimJob {
                gen,
                path,
                rotation_quarters: self.surface_rotation_quarters,
            });
        } else {
            self.init_current_animation_sync(hwnd, &path);
        }
    }

    fn init_current_animation_sync(&mut self, hwnd: HWND, path: &Path) {
        if let Some(mut anim) = io::load_animated_image(path) {
            if anim.frames.len() > 1 {
                let q = self.surface_rotation_quarters & 3;
                if q != 0 {
                    for frame in &mut anim.frames {
                        match q {
                            1 => {
                                if let Some(rot) = frame.surface.rotate_90(true) {
                                    frame.surface = rot;
                                }
                            }
                            2 => frame.surface.rotate_180_in_place(),
                            3 => {
                                if let Some(rot) = frame.surface.rotate_90(false) {
                                    frame.surface = rot;
                                }
                            }
                            _ => {}
                        }
                    }
                    if let Some(first) = anim.frames.first() {
                        anim.width = first.surface.width;
                        anim.height = first.surface.height;
                    }
                }
                let first_delay = anim.frames[0].delay_ms.max(20);
                self.anim = Some(anim);
                self.anim_frame_idx = 0;
                self.anim_playing = true;
                self.relayout();
                self.bump_surface_epoch();
                self.mark_viewport_dirty();
                unsafe {
                    let _ = SetTimer(hwnd, VIEWER_ANIM_TIMER_ID, first_delay, None);
                }
            }
        }
    }

    pub(super) fn handle_worker_results(&mut self, hwnd: HWND) -> bool {
        let Some(results) = self.worker.as_ref().map(ViewerWorker::drain_results) else {
            return false;
        };
        if results.is_empty() {
            return false;
        }
        let cur_nav_gen = self
            .worker
            .as_ref()
            .map(ViewerWorker::current_nav_gen)
            .unwrap_or(0);
        let cur_full_gen = self
            .worker
            .as_ref()
            .map(ViewerWorker::current_full_gen)
            .unwrap_or(0);
        let cur_full_b_gen = self
            .worker
            .as_ref()
            .map(ViewerWorker::current_full_b_gen)
            .unwrap_or(0);
        let cur_compare_gen = self
            .worker
            .as_ref()
            .map(ViewerWorker::current_compare_gen)
            .unwrap_or(0);
        let mut title_changed = false;

        for res in results {
            match res {
                WorkerResult::PrimaryLoaded {
                    gen,
                    target_index,
                    preloaded,
                } => {
                    if gen != cur_nav_gen || target_index >= self.items.len() {
                        continue;
                    }
                    self.apply_preloaded_image(hwnd, target_index, preloaded);
                    title_changed = true;
                }
                WorkerResult::PrimaryFailed {
                    gen,
                    target_index,
                    delta,
                } => {
                    if gen != cur_nav_gen {
                        continue;
                    }
                    let len = self.items.len();
                    if delta != 0 && len > 2 {
                        let next_idx =
                            ((target_index as isize + delta).rem_euclid(len as isize)) as usize;
                        if next_idx != self.current_index {
                            let max_dim = unsafe { window_proxy_max_dim(hwnd) };
                            let next_path = self.items[next_idx].clone();
                            if let Some(preloaded) = self.take_prefetched(&next_path, max_dim) {
                                self.apply_preloaded_image(hwnd, next_idx, preloaded);
                                title_changed = true;
                                continue;
                            }
                            self.pending_nav_index = Some(next_idx);
                            if let Some(ref worker) = self.worker {
                                worker.request_primary(PrimaryJob {
                                    gen: cur_nav_gen,
                                    target_index: next_idx,
                                    delta,
                                    path: next_path,
                                    max_dim,
                                });
                            }
                            continue;
                        }
                    }
                    self.pending_nav_index = None;
                    self.set_status(hwnd, "Не удалось открыть изображение.", true);
                }
                WorkerResult::PrefetchLoaded { gen, preloaded } => {
                    if gen != cur_nav_gen {
                        continue;
                    }
                    let desired = self.desired_prefetch_paths();
                    if desired.iter().any(|p| p == &preloaded.path)
                        && !self.prefetch_cache.iter().any(|e| e.path == preloaded.path)
                    {
                        if self.prefetch_cache.len() >= 2 {
                            self.prefetch_cache.remove(0);
                        }
                        self.prefetch_cache.push(preloaded);
                    }
                }
                WorkerResult::CompareLoaded {
                    gen,
                    preloaded,
                    mode,
                    inherit_rotation,
                } => {
                    if gen != cur_compare_gen {
                        continue;
                    }
                    self.apply_compare_preloaded(hwnd, preloaded, mode, inherit_rotation);
                }
                WorkerResult::CompareFailed { gen } => {
                    if gen != cur_compare_gen {
                        continue;
                    }
                    self.set_status(hwnd, "Не удалось загрузить файл для сравнения.", true);
                }
                WorkerResult::FullResLoaded {
                    gen,
                    for_compare,
                    path,
                    rotation_quarters,
                    surface,
                    full_mips,
                } => {
                    if !for_compare {
                        if gen != cur_full_gen {
                            continue;
                        }
                        if self.current_path() == Some(path.as_path())
                            && self.surface_rotation_quarters == rotation_quarters
                        {
                            self.full_res_loading = false;
                            if let Some(surf) = surface {
                                self.full_res = Some(surf);
                                self.full_mips = full_mips;
                                self.bump_surface_epoch();
                                self.mark_viewport_dirty();
                                self.schedule_idle_trim(hwnd);
                                unsafe {
                                    let _ = InvalidateRect(hwnd, None, false);
                                }
                            } else {
                                self.full_res_failed = true;
                            }
                        }
                    } else {
                        if gen != cur_full_b_gen {
                            continue;
                        }
                        if let Some(ref mut cmp) = self.compare {
                            if cmp.path == path
                                && cmp.surface_rotation_quarters == rotation_quarters
                            {
                                cmp.full_res_loading = false;
                                if let Some(surf) = surface {
                                    cmp.full_res = Some(surf);
                                    cmp.full_mips = full_mips;
                                    cmp.bump_surface_epoch();
                                    self.mark_viewport_dirty();
                                    self.schedule_idle_trim(hwnd);
                                    unsafe {
                                        let _ = InvalidateRect(hwnd, None, false);
                                    }
                                } else {
                                    cmp.full_res_failed = true;
                                }
                            }
                        }
                    }
                }
                WorkerResult::AnimLoaded {
                    gen,
                    path,
                    rotation_quarters,
                    anim,
                } => {
                    if gen != cur_nav_gen || self.current_path() != Some(path.as_path()) {
                        continue;
                    }
                    if let Some(mut a) = anim {
                        if a.frames.len() > 1 {
                            let extra_rot = (self.surface_rotation_quarters + 4
                                - (rotation_quarters & 3))
                                & 3;
                            if extra_rot != 0 {
                                for frame in &mut a.frames {
                                    match extra_rot {
                                        1 => {
                                            if let Some(rot) = frame.surface.rotate_90(true) {
                                                frame.surface = rot;
                                            }
                                        }
                                        2 => {
                                            frame.surface.rotate_180_in_place();
                                        }
                                        3 => {
                                            if let Some(rot) = frame.surface.rotate_90(false) {
                                                frame.surface = rot;
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                if let Some(first) = a.frames.first() {
                                    a.width = first.surface.width;
                                    a.height = first.surface.height;
                                }
                            }
                            let first_delay = a.frames[0].delay_ms.max(20);
                            self.anim = Some(a);
                            self.anim_frame_idx = 0;
                            self.anim_playing = true;
                            self.relayout();
                            self.bump_surface_epoch();
                            self.mark_viewport_dirty();
                            unsafe {
                                let _ = SetTimer(hwnd, VIEWER_ANIM_TIMER_ID, first_delay, None);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                    }
                }
            }
        }
        title_changed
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
        self.mark_viewport_dirty();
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
        self.mark_viewport_dirty();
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
        self.mark_viewport_dirty();
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    /// Promotes to full native resolution asynchronously on the background worker when zoomed past
    /// proxy dimensions (after zoom animation settles), and immediately releases full-res when
    /// zoomed back within proxy bounds.
    pub(super) fn sync_full_res_for_rect(&mut self, img_rect: RECT) {
        if self.proxy_is_native || self.anim.is_some() {
            return;
        }
        let dst_w = img_rect.right - img_rect.left;
        let dst_h = img_rect.bottom - img_rect.top;
        let (eff_w, eff_h) = if (self.pending_gpu_rotation() & 1) == 1 {
            (dst_h, dst_w)
        } else {
            (dst_w, dst_h)
        };
        let needs_full = !self.fit_mode
            && (eff_w > self.proxy.width as i32 || eff_h > self.proxy.height as i32);

        if needs_full {
            if !self.zoom_anim_active
                && self.full_res.is_none()
                && !self.full_res_loading
                && !self.full_res_failed
            {
                if let Some(path) = self.current_path().map(Path::to_path_buf) {
                    if let Some(ref worker) = self.worker {
                        self.full_res_loading = true;
                        let gen = worker.current_full_gen();
                        worker.request_full_res(FullResJob {
                            gen,
                            for_compare: false,
                            path,
                            rotation_quarters: self.surface_rotation_quarters,
                            proxy_max_dim: self.proxy.width.max(self.proxy.height),
                        });
                    }
                }
            }
        } else if !self.zoom_anim_active {
            self.release_full_res();
        }
    }

    pub(super) fn sync_compare_full_res(&mut self, b_rect: RECT) {
        if self.worker.is_none() {
            return;
        }
        let fit_mode = self.fit_mode;
        let zoom_anim = self.zoom_anim_active;
        let (req, proxy_max_dim) = match self.compare.as_mut() {
            Some(cmp) => {
                let pmax = cmp.proxy.width.max(cmp.proxy.height);
                (
                    cmp.evaluate_full_res_request(b_rect, fit_mode, zoom_anim),
                    pmax,
                )
            }
            None => (None, 0),
        };
        if let Some((path, rotation_quarters)) = req {
            if let Some(ref worker) = self.worker {
                let gen = worker.current_full_b_gen();
                worker.request_full_res(FullResJob {
                    gen,
                    for_compare: true,
                    path,
                    rotation_quarters,
                    proxy_max_dim,
                });
            }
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
        // In fullscreen, keep viewport_rect covering the entire screen so showing/hiding the
        // auto-hide overlay chrome never causes the image to jump or re-fit.
        self.viewport_rect = if self.is_fullscreen {
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            }
        } else {
            RECT {
                left: 0,
                top: top_h,
                right: w,
                bottom: self.toolbar.status_rect.top,
            }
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
        self.mark_viewport_dirty();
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
        self.mark_viewport_dirty();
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
        self.mark_viewport_dirty();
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

    pub(super) fn zoom_to_100_or_fit(&mut self, anchor_client: Option<(i32, i32)>) {
        self.zoom_anim_active = false;
        if (self.zoom - 1.0).abs() < 0.015 {
            self.reset_to_fit();
        } else {
            self.set_zoom_at(1.0, anchor_client);
        }
        self.zoom_target = self.zoom;
    }

    #[inline]
    pub(super) fn can_save_rotation(&self) -> bool {
        self.rotation_quarters != 0
            && self.anim.is_none()
            && self
                .current_path()
                .is_some_and(io::is_allowed_screenshot_extension)
    }

    pub(super) fn save_current_rotation(&mut self, hwnd: HWND) {
        if self.rotation_quarters == 0 {
            self.set_status(hwnd, "Изображение не повёрнуто.", false);
            return;
        }
        if self.anim.is_some() {
            self.set_status(
                hwnd,
                "Сохранение поворота для анимаций не поддерживается.",
                true,
            );
            return;
        }
        let Some(path) = self.current_path().map(Path::to_path_buf) else {
            return;
        };
        if !io::is_allowed_screenshot_extension(&path) {
            self.set_status(
                hwnd,
                "Сохранение поворота поддерживается для PNG, WebP и JPEG (используйте Ctrl+S).",
                true,
            );
            return;
        }
        let fmt = io::format_from_path(&path, self.cfg.screenshots_format);
        let quality = self.cfg.screenshots_quality.clamp(50, 100);
        let compression = self.cfg.screenshots_compression;

        // Ensure CPU surfaces match the rotated orientation before encoding & resetting rotation.
        self.materialize_pending_rotation();

        let encoded = if self.proxy_is_native {
            io::encode_surface(&mut self.proxy, fmt, quality, compression)
        } else if let Some(ref mut full) = self.full_res {
            io::encode_surface(full, fmt, quality, compression)
        } else {
            let mut full_opt = io::load_viewer_image_full(&path)
                .and_then(|s| s.rotate_quarters(self.rotation_quarters));
            let res = full_opt
                .as_mut()
                .and_then(|s| io::encode_surface(s, fmt, quality, compression));
            drop(full_opt);
            res
        };

        let Some(bytes) = encoded else {
            ipc::trim_process_working_set();
            self.set_status(hwnd, "Не удалось закодировать повёрнутое изображение.", true);
            return;
        };
        let write_res = io::save_image_atomic(&path, &bytes);
        drop(bytes);
        ipc::trim_process_working_set();

        match write_res {
            Ok(()) => {
                if let Some(ref worker) = self.worker {
                    let _ = worker.bump_full_gen();
                }
                self.full_res_loading = false;
                self.full_res_failed = false;
                self.rotation_quarters = 0;
                self.surface_rotation_quarters = 0;
                self.prefetch_cache.retain(|e| e.path != path);
                self.refresh_current_file_size();
                self.refresh_metadata_if_open();
                let root_dir = self.cfg.effective_screenshots_dir();
                if history::is_screenshot_within_root(&root_dir, &path) {
                    screenshots::notify_screenshots_history_changed();
                }
                self.bump_surface_epoch();
                self.mark_viewport_dirty();
                self.set_status(hwnd, "Поворот сохранён на диск.", false);
            }
            Err(_) => {
                self.set_status(hwnd, "Не удалось сохранить поворот на диск.", true);
            }
        }
    }

    pub(super) fn rotate_90(&mut self, hwnd: HWND, clockwise: bool) {
        self.stop_zoom_anim(hwnd);

        // GPU fast path: rotate via Direct2D SetTransform in 0 ms with zero CPU buffer rebuild
        // and without discarding loaded full-res or animation frames.
        if !self.d2d_disabled {
            let delta_q = if clockwise { 1 } else { 3 };
            std::mem::swap(&mut self.orig_width, &mut self.orig_height);
            self.rotation_quarters = (self.rotation_quarters + delta_q) & 3;
            if let Some(ref mut cmp) = self.compare {
                cmp.rotate_quarters_gpu(delta_q);
            }
            self.reset_to_fit();
            self.mark_viewport_dirty();
            let msg = if self.can_save_rotation() {
                if clockwise {
                    "Поворот на 90° по часовой (Ctrl+Shift+S — сохранить)."
                } else {
                    "Поворот на 90° против часовой (Ctrl+Shift+S — сохранить)."
                }
            } else if clockwise {
                "Поворот на 90° по часовой."
            } else {
                "Поворот на 90° против часовой."
            };
            self.set_status(hwnd, msg, false);
            return;
        }

        self.materialize_pending_rotation();
        if let Some(ref worker) = self.worker {
            let _ = worker.bump_full_gen();
        }
        self.full_res = None;
        self.full_mips.levels.clear();
        self.full_res_loading = false;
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
            self.surface_rotation_quarters = self.rotation_quarters;
            self.mips.levels.clear();
            self.proxy = rotated;
            self.mips = ViewerMips::build(&self.proxy);
            if let Some(ref mut cmp) = self.compare {
                cmp.rotate_90(clockwise);
            }
            self.reset_to_fit();
            self.bump_surface_epoch();
            self.mark_viewport_dirty();
            self.schedule_idle_trim(hwnd);
            let msg = if self.can_save_rotation() {
                if clockwise {
                    "Поворот на 90° по часовой (Ctrl+Shift+S — сохранить)."
                } else {
                    "Поворот на 90° против часовой (Ctrl+Shift+S — сохранить)."
                }
            } else if clockwise {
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
        if y < self.viewport_rect.top
            || y >= self.viewport_rect.bottom
            || self.is_in_overlay_chrome(y)
        {
            return false;
        }
        let sx = cmp.split_x_in_rect(self.viewport_rect);
        let tol = self.scale_px(7).max(5);
        (x - sx).abs() <= tol
    }

    pub(super) fn load_compare_file(&mut self, hwnd: HWND, path: PathBuf, mode: CompareMode) -> bool {
        self.load_compare_file_with_rot(hwnd, path, mode, true)
    }

    pub(super) fn load_compare_file_async(
        &mut self,
        hwnd: HWND,
        path: PathBuf,
        mode: CompareMode,
    ) {
        let Some(ref worker) = self.worker else {
            self.load_compare_file(hwnd, path, mode);
            return;
        };
        let path = resolve_viewer_input_path(path);
        let max_dim = unsafe { window_proxy_max_dim(hwnd) };
        let gen = worker.bump_compare_gen();
        worker.request_compare(CompareJob {
            gen,
            path,
            mode,
            max_dim,
            inherit_rotation: true,
        });
    }

    fn apply_compare_preloaded(
        &mut self,
        hwnd: HWND,
        preloaded: PreloadedProxy,
        mode: CompareMode,
        inherit_rotation: bool,
    ) {
        let keep_split = self.compare.as_ref().map(|c| c.split_pos).unwrap_or(0.5);
        let next_cmp_epoch = self
            .compare
            .as_ref()
            .map(|c| c.surface_epoch.wrapping_add(1))
            .unwrap_or(1);
        let mut cmp = CompareState::from_parts(
            preloaded.path,
            preloaded.file_bytes,
            preloaded.loaded.orig_width,
            preloaded.loaded.orig_height,
            preloaded.loaded.surface,
            preloaded.loaded.is_full_res,
            preloaded.mips,
            None,
            ViewerMips { levels: Vec::new() },
            false,
            0,
            0,
            next_cmp_epoch,
            mode,
            keep_split,
        );
        if inherit_rotation {
            if !self.d2d_disabled {
                cmp.rotate_quarters_gpu(self.rotation_quarters);
            } else {
                cmp.apply_rotation_quarters(self.rotation_quarters);
            }
        }
        self.compare = Some(cmp);
        self.stop_zoom_anim(hwnd);
        if self.fit_mode {
            self.reset_to_fit();
        } else {
            self.clamp_pan();
        }
        self.mark_viewport_dirty();
        self.schedule_idle_trim(hwnd);
        self.set_status(
            hwnd,
            format!(
                "Сравнение (B): {}",
                self.compare.as_ref().map(|c| c.file_name()).unwrap_or("—")
            ),
            false,
        );
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    pub(super) fn load_compare_file_with_rot(
        &mut self,
        hwnd: HWND,
        path: PathBuf,
        mode: CompareMode,
        inherit_rotation: bool,
    ) -> bool {
        if let Some(ref worker) = self.worker {
            let _ = worker.bump_compare_gen();
        }
        let path = resolve_viewer_input_path(path);
        let max_dim = unsafe { window_proxy_max_dim(hwnd) };
        let Some(loaded) = io::load_viewer_image_proxy(&path, max_dim, VIEWER_PROXY_MAX_PIXELS)
        else {
            self.set_status(hwnd, "Не удалось загрузить файл для сравнения.", true);
            return false;
        };
        let keep_split = self.compare.as_ref().map(|c| c.split_pos).unwrap_or(0.5);
        let next_cmp_epoch = self
            .compare
            .as_ref()
            .map(|c| c.surface_epoch.wrapping_add(1))
            .unwrap_or(1);
        let mut cmp = CompareState::from_loaded(path, loaded, mode);
        cmp.surface_epoch = next_cmp_epoch;
        cmp.split_pos = keep_split;
        if inherit_rotation {
            if !self.d2d_disabled {
                cmp.rotate_quarters_gpu(self.rotation_quarters);
            } else {
                cmp.apply_rotation_quarters(self.rotation_quarters);
            }
        }
        self.compare = Some(cmp);
        self.stop_zoom_anim(hwnd);
        if self.fit_mode {
            self.reset_to_fit();
        } else {
            self.clamp_pan();
        }
        self.mark_viewport_dirty();
        self.schedule_idle_trim(hwnd);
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
        self.mark_viewport_dirty();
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
        if let Some(ref worker) = self.worker {
            let _ = worker.bump_nav_gen();
            let _ = worker.bump_compare_gen();
        }
        self.pending_nav_index = None;
        let cur_proxy = std::mem::replace(&mut self.proxy, cmp.proxy);
        let cur_mips = std::mem::replace(&mut self.mips, cmp.mips);
        let cur_full = std::mem::replace(&mut self.full_res, cmp.full_res);
        let cur_full_mips = std::mem::replace(&mut self.full_mips, cmp.full_mips);
        let cur_bytes = self.current_file_bytes;
        let cur_w = self.orig_width;
        let cur_h = self.orig_height;
        let cur_native = self.proxy_is_native;
        let cur_failed = self.full_res_failed;
        let cur_rot = self.rotation_quarters;
        let cur_surf_rot = self.surface_rotation_quarters;
        let cur_epoch = self.surface_epoch;

        self.orig_width = cmp.orig_width;
        self.orig_height = cmp.orig_height;
        self.current_file_bytes = cmp.file_bytes;
        self.proxy_is_native = cmp.proxy_is_native;
        self.full_res_loading = false;
        self.full_res_failed = cmp.full_res_failed;
        self.rotation_quarters = cmp.rotation_quarters;
        self.surface_rotation_quarters = cmp.surface_rotation_quarters;
        self.surface_epoch = cmp.surface_epoch;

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
            cur_full_mips,
            cur_failed,
            cur_rot,
            cur_surf_rot,
            cur_epoch,
            cmp.mode,
            cmp.split_pos,
        );
        next_cmp.bump_surface_epoch();
        next_cmp.refresh_file_size();
        self.compare = Some(next_cmp);
        self.refresh_current_file_size();
        self.refresh_metadata_if_open();
        self.request_current_animation_async(hwnd);
        if self.fit_mode {
            self.reset_to_fit();
        } else {
            self.clamp_pan();
        }
        self.bump_surface_epoch();
        self.mark_viewport_dirty();
        self.schedule_prefetch(hwnd);
        self.set_status(hwnd, "Изображения A и B поменяны местами.", false);
        true
    }

    pub(super) fn exit_compare(&mut self, hwnd: HWND) {
        self.dragging_split = false;
        if self.compare.take().is_some() {
            if let Some(ref worker) = self.worker {
                let _ = worker.bump_compare_gen();
            }
            self.stop_zoom_anim(hwnd);
            if self.fit_mode {
                self.reset_to_fit();
            } else {
                self.clamp_pan();
            }
            self.mark_viewport_dirty();
            ipc::trim_process_working_set();
            self.set_status(hwnd, "Режим сравнения закрыт.", false);
        }
    }

    pub(super) fn hit_test_toolbar(&self, x: i32, y: i32) -> Option<ViewerHit> {
        if !self.chrome_visible() {
            return None;
        }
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
        let was_visible = self.chrome_visible();
        self.status_msg = Some((msg.into(), is_error));
        if self.is_fullscreen && !was_visible {
            self.mark_viewport_dirty();
        }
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
        if let Some(ref worker) = self.worker {
            let _ = worker.bump_nav_gen();
        }
        self.prefetch_cache.clear();
        self.pending_nav_index = None;
        self.stop_zoom_anim(hwnd);
        let (items, cur_idx) = collect_viewer_items(&path, &self.cfg);
        self.items = items;
        self.current_index = cur_idx;
        self.set_loaded_image(loaded);
        self.refresh_current_file_size();
        self.refresh_metadata_if_open();
        self.request_current_animation_async(hwnd);
        self.relayout();
        self.reset_to_fit();
        self.status_msg = None;
        self.schedule_prefetch(hwnd);
        self.schedule_idle_trim(hwnd);
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
        true
    }

    /// Navigates to `target_idx` and returns `true` if the active file (and window title) changed immediately.
    pub(super) fn navigate_to_index(&mut self, hwnd: HWND, target_idx: usize) -> bool {
        if target_idx >= self.items.len() {
            return false;
        }
        if target_idx == self.current_index {
            if self.pending_nav_index.take().is_some() {
                if let Some(ref worker) = self.worker {
                    let _ = worker.bump_nav_gen();
                }
                self.schedule_prefetch(hwnd);
            }
            return false;
        }
        let max_dim = unsafe { window_proxy_max_dim(hwnd) };
        let target_path = self.items[target_idx].clone();
        if let Some(preloaded) = self.take_prefetched(&target_path, max_dim) {
            if let Some(ref worker) = self.worker {
                let _ = worker.bump_nav_gen();
            }
            self.apply_preloaded_image(hwnd, target_idx, preloaded);
            return true;
        }
        if let Some(ref worker) = self.worker {
            let gen = worker.bump_nav_gen();
            self.pending_nav_index = Some(target_idx);
            worker.request_primary(PrimaryJob {
                gen,
                target_index: target_idx,
                delta: 0,
                path: target_path,
                max_dim,
            });
            return false;
        }
        self.release_full_res();
        if let Some(loaded) =
            io::load_viewer_image_proxy(&target_path, max_dim, VIEWER_PROXY_MAX_PIXELS)
        {
            self.stop_zoom_anim(hwnd);
            self.current_index = target_idx;
            self.set_loaded_image(loaded);
            self.refresh_current_file_size();
            self.refresh_metadata_if_open();
            self.request_current_animation_async(hwnd);
            self.relayout();
            self.reset_to_fit();
            self.status_msg = None;
            self.schedule_idle_trim(hwnd);
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            true
        } else {
            self.set_status(hwnd, "Не удалось открыть изображение.", true);
            false
        }
    }

    /// Navigates relative to the current index and returns `true` if the active file changed immediately.
    pub(super) fn navigate_by(&mut self, hwnd: HWND, delta: isize) -> bool {
        let len = self.items.len();
        if len <= 1 {
            return false;
        }
        let step = if delta >= 0 { 1isize } else { -1isize };
        self.last_nav_dir = step;
        let base_idx = self.pending_nav_index.unwrap_or(self.current_index);
        let target_idx = ((base_idx as isize + step).rem_euclid(len as isize)) as usize;
        if target_idx == self.current_index {
            if self.pending_nav_index.take().is_some() {
                if let Some(ref worker) = self.worker {
                    let _ = worker.bump_nav_gen();
                }
                self.schedule_prefetch(hwnd);
            }
            return false;
        }
        let max_dim = unsafe { window_proxy_max_dim(hwnd) };
        let target_path = self.items[target_idx].clone();

        if let Some(preloaded) = self.take_prefetched(&target_path, max_dim) {
            if let Some(ref worker) = self.worker {
                let _ = worker.bump_nav_gen();
            }
            self.apply_preloaded_image(hwnd, target_idx, preloaded);
            return true;
        }

        if let Some(ref worker) = self.worker {
            let gen = worker.bump_nav_gen();
            self.pending_nav_index = Some(target_idx);
            worker.request_primary(PrimaryJob {
                gen,
                target_index: target_idx,
                delta: step,
                path: target_path,
                max_dim,
            });
            return false;
        }

        self.release_full_res();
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
                self.request_current_animation_async(hwnd);
                self.relayout();
                self.reset_to_fit();
                self.status_msg = None;
                self.schedule_idle_trim(hwnd);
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
            self.materialize_pending_rotation();
            io::copy_surface_to_clipboard(&self.proxy, bg, None)
        } else if self.full_res.is_some() {
            self.materialize_pending_rotation();
            if let Some(ref full) = self.full_res {
                io::copy_surface_to_clipboard(full, bg, None)
            } else {
                io::copy_surface_to_clipboard(&self.proxy, bg, None)
            }
        } else {
            let full_opt = self
                .current_path()
                .and_then(io::load_viewer_image_full)
                .and_then(|s| s.rotate_quarters(self.rotation_quarters));
            let res = if let Some(ref full) = full_opt {
                io::copy_surface_to_clipboard(full, bg, None)
            } else {
                self.materialize_pending_rotation();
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
                if let Some(ref worker) = self.worker {
                    let _ = worker.bump_nav_gen();
                }
                self.prefetch_cache.clear();
                self.pending_nav_index = None;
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
                        self.request_current_animation_async(hwnd);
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
                self.schedule_prefetch(hwnd);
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
        self.worker = None;
        self.prefetch_cache.clear();
        self.d2d = None;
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

fn find_target_position(paths: &[PathBuf], target: &Path, same_parent: bool) -> Option<usize> {
    if let Some(pos) = paths.iter().position(|p| p == target) {
        return Some(pos);
    }
    if same_parent {
        if let Some(target_name) = target.file_name().and_then(|n| n.to_str()) {
            if let Some(pos) = paths.iter().position(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(target_name))
            }) {
                return Some(pos);
            }
        }
    }
    let target_canon = fs::canonicalize(target).ok()?;
    paths
        .iter()
        .position(|p| fs::canonicalize(p).ok().as_deref() == Some(target_canon.as_path()))
}

pub(super) fn collect_viewer_items(target: &Path, cfg: &AppConfig) -> (Vec<PathBuf>, usize) {
    let root_dir = cfg.effective_screenshots_dir();
    if history::is_screenshot_within_root(&root_dir, target) {
        let entries = history::scan_screenshots_history(&root_dir);
        if !entries.is_empty() {
            let paths: Vec<PathBuf> = entries.into_iter().map(|e| e.path).collect();
            if let Some(pos) = find_target_position(&paths, target, false) {
                return (paths, pos);
            }
        }
    }

    // Collect all supported sibling image files in the target's folder, sorted naturally
    // (matching Windows Explorer order: photo2.jpg before photo10.jpg), precomputing wide
    // sort keys once per entry to avoid O(N log N) UTF-16 allocations.
    #[cfg(windows)]
    let mut keyed: Vec<(PathBuf, Vec<u16>)> = Vec::new();
    #[cfg(not(windows))]
    let mut keyed: Vec<(PathBuf, String)> = Vec::new();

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
                            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                            #[cfg(windows)]
                            let key = to_wide(name);
                            #[cfg(not(windows))]
                            let key = name.to_lowercase();
                            keyed.push((p, key));
                        }
                    }
                }
            }
        }
    }

    #[cfg(windows)]
    keyed.sort_by(|a, b| {
        let rc = unsafe { StrCmpLogicalW(a.1.as_ptr(), b.1.as_ptr()) };
        if rc < 0 {
            CmpOrdering::Less
        } else if rc > 0 {
            CmpOrdering::Greater
        } else {
            let na = a.0.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let nb = b.0.file_name().and_then(|s| s.to_str()).unwrap_or("");
            na.cmp(nb)
        }
    });
    #[cfg(not(windows))]
    keyed.sort_by(|a, b| a.1.cmp(&b.1));

    let mut paths: Vec<PathBuf> = keyed.into_iter().map(|(p, _)| p).collect();
    if let Some(pos) = find_target_position(&paths, target, true) {
        (paths, pos)
    } else {
        paths.insert(0, target.to_path_buf());
        (paths, 0)
    }
}
