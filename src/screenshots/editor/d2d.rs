use super::ops::smooth_polyline_points;
use super::state::{Annotation, FillMode};
use crate::image_viewer::d2d::{
    colorref_to_d2d, div255_round, pack_colorref_bgra, visible_tile_range, D2dBitmap,
    D2dBitmapBrush, D2dColorF, D2dEllipse, D2dFactory, D2dHwndTarget, D2dMatrix3x2F, D2dPoint2F,
    D2dRectF, D2dRectU, D2dRoundedRect, D2dSolidBrush, GdiD2dStrip, D2D1_AA_ALIASED,
    D2D1_AA_PER_PRIMITIVE, D2D1_INTERP_LINEAR, D2D1_INTERP_NEAREST,
};
use crate::ui_common::{color, COL_ACCENT, COL_CANVAS_BG, COL_OVERLAY_LIGHT};
use std::collections::HashMap;
use std::ffi::c_void;
use windows::Win32::Foundation::{COLORREF, HWND, RECT};

const TILE_SIZE_MAX: u32 = 2048;
/// Soft GPU VRAM budget for cached document tiles (512 MiB). Offscreen tiles are evicted LRU
/// above this threshold and re-uploaded seamlessly from CPU RAM if panned back into view.
const MAX_VRAM_TILE_BYTES: usize = 512 * 1024 * 1024;
/// Retain up to 4 MiB of CPU premultiplication scratch during bursts; shrink larger buffers on commit.
const MAX_IDLE_SCRATCH_ELEMS: usize = 1024 * 1024;

struct DocTile {
    bmp: D2dBitmap,
    synced_epoch: u64,
    last_used_frame: u64,
    has_alpha: bool,
}

#[inline]
fn subrect_has_alpha(
    pixels: &[u32],
    img_w: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> bool {
    for y in y0..y1 {
        let row = &pixels[y * img_w + x0..y * img_w + x1];
        if row.iter().any(|&px| (px >> 24) != 0xFF) {
            return true;
        }
    }
    false
}

fn premultiply_subrect(
    pixels: &[u32],
    img_w: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    scratch: &mut Vec<u32>,
) {
    let sw = x1 - x0;
    let sh = y1 - y0;
    let needed = sw * sh;
    if scratch.len() < needed {
        scratch.resize(needed, 0);
    }
    let mut dst_off = 0usize;
    for y in y0..y1 {
        let src_row = &pixels[y * img_w + x0..y * img_w + x1];
        let dst_row = &mut scratch[dst_off..dst_off + sw];
        for (dst, &px) in dst_row.iter_mut().zip(src_row.iter()) {
            let a = (px >> 24) & 0xFF;
            if a == 255 {
                *dst = px;
            } else if a == 0 {
                *dst = 0;
            } else {
                let r = div255_round(((px >> 16) & 0xFF) * a);
                let g = div255_round(((px >> 8) & 0xFF) * a);
                let b = div255_round((px & 0xFF) * a);
                *dst = (a << 24) | (r << 16) | (g << 8) | b;
            }
        }
        dst_off += sw;
    }
}

/// Hardware-accelerated Direct2D 1.0 tiled viewport & live-draft renderer for the Image Editor.
/// Field declaration order ensures all child COM objects drop before `target`, and `target` before `factory`.
pub(super) struct EditorD2dRenderer {
    solid_brush: Option<D2dSolidBrush>,
    checker_brush: Option<D2dBitmapBrush>,
    checker_bmp: Option<D2dBitmap>,
    checker_tile: i32,
    tiles: HashMap<(u32, u32), DocTile>,
    tile_img_w: u32,
    tile_img_h: u32,
    tile_size: u32,
    tile_src_ptr: usize,
    tile_src_len: usize,
    tile_epoch: u64,
    tile_frame: u64,
    vram_tile_bytes: usize,
    pub(super) header_strip: GdiD2dStrip,
    pub(super) status_strip: GdiD2dStrip,
    pub(super) crop_badge_strip: GdiD2dStrip,
    upload_scratch: Vec<u32>,
    target_w: u32,
    target_h: u32,
    max_bitmap_size: u32,
    has_succeeded_once: bool,
    pub(super) target: Option<D2dHwndTarget>,
    factory: D2dFactory,
}

impl EditorD2dRenderer {
    pub(super) unsafe fn new() -> Option<Self> {
        let factory = D2dFactory::create()?;
        Some(Self {
            solid_brush: None,
            checker_brush: None,
            checker_bmp: None,
            checker_tile: 0,
            tiles: HashMap::new(),
            tile_img_w: 0,
            tile_img_h: 0,
            tile_size: 0,
            tile_src_ptr: 0,
            tile_src_len: 0,
            tile_epoch: 0,
            tile_frame: 0,
            vram_tile_bytes: 0,
            header_strip: GdiD2dStrip::new(),
            status_strip: GdiD2dStrip::new(),
            crop_badge_strip: GdiD2dStrip::new(),
            upload_scratch: Vec::new(),
            target_w: 0,
            target_h: 0,
            max_bitmap_size: 0,
            has_succeeded_once: false,
            target: None,
            factory,
        })
    }

    pub(super) fn release_device_resources(&mut self) {
        self.solid_brush = None;
        self.checker_brush = None;
        self.checker_bmp = None;
        self.checker_tile = 0;
        self.tiles.clear();
        self.tile_img_w = 0;
        self.tile_img_h = 0;
        self.tile_size = 0;
        self.tile_src_ptr = 0;
        self.tile_src_len = 0;
        self.tile_epoch = 0;
        self.tile_frame = 0;
        self.vram_tile_bytes = 0;
        self.header_strip.release_gpu();
        self.status_strip.release_gpu();
        self.crop_badge_strip.release_gpu();
        self.target = None;
        self.target_w = 0;
        self.target_h = 0;
        self.max_bitmap_size = 0;
    }

    pub(super) fn trim_transient_buffers(&mut self, force: bool) {
        if force || self.upload_scratch.capacity() > MAX_IDLE_SCRATCH_ELEMS {
            self.upload_scratch = Vec::new();
        }
    }

    #[inline]
    pub(super) fn has_succeeded_once(&self) -> bool {
        self.has_succeeded_once
    }

    #[inline]
    pub(super) unsafe fn is_occluded(&self) -> bool {
        self.target.as_ref().is_some_and(|t| t.is_occluded())
    }

    pub(super) unsafe fn ensure_target(&mut self, hwnd: HWND, w: u32, h: u32) -> bool {
        let w = w.max(1);
        let h = h.max(1);
        let need_recreate = if let Some(ref target) = self.target {
            if self.target_w != w || self.target_h != h {
                if target.resize(w, h) < 0 {
                    true
                } else {
                    self.target_w = w;
                    self.target_h = h;
                    return true;
                }
            } else {
                return true;
            }
        } else {
            false
        };
        if need_recreate {
            self.release_device_resources();
        }

        let Some(target) = self.factory.create_hwnd_render_target(hwnd, w, h) else {
            return false;
        };
        let Some(solid) = target.create_solid_brush(D2dColorF {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        }) else {
            return false;
        };
        self.max_bitmap_size = target.get_maximum_bitmap_size().max(2048);
        self.solid_brush = Some(solid);
        self.target = Some(target);
        self.target_w = w;
        self.target_h = h;
        self.has_succeeded_once = true;
        true
    }

    pub(super) unsafe fn resize_if_ready(&mut self, w: u32, h: u32) {
        let w = w.max(1);
        let h = h.max(1);
        let failed = if let Some(ref target) = self.target {
            if self.target_w != w || self.target_h != h {
                if target.resize(w, h) < 0 {
                    true
                } else {
                    self.target_w = w;
                    self.target_h = h;
                    false
                }
            } else {
                false
            }
        } else {
            false
        };
        if failed {
            self.release_device_resources();
        }
    }

    /// Synchronizes only the visible tiles (and only dirty subrects inside tiles whose
    /// `synced_epoch` matches the previous frame's epoch) into GPU VRAM.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn sync_visible_tiles(
        &mut self,
        epoch: u64,
        pixels: &[u32],
        img_w: u32,
        img_h: u32,
        dirty_rect: Option<RECT>,
        known_opaque: bool,
        dst_rect: RECT,
        viewport_rect: RECT,
        zoom: f32,
    ) -> Result<bool, i32> {
        let Some(ref target) = self.target else {
            return Err(-1);
        };
        let total = (img_w as usize).checked_mul(img_h as usize).ok_or(-1)?;
        if total == 0 || pixels.len() < total {
            return Err(-1);
        }
        let tile_size = self.max_bitmap_size.clamp(512, TILE_SIZE_MAX);
        let src_ptr = pixels.as_ptr() as usize;
        let src_len = pixels.len();

        let prev_epoch = if self.tile_img_w != img_w
            || self.tile_img_h != img_h
            || self.tile_size != tile_size
        {
            self.tiles.clear();
            self.vram_tile_bytes = 0;
            self.tile_img_w = img_w;
            self.tile_img_h = img_h;
            self.tile_size = tile_size;
            self.tile_src_ptr = src_ptr;
            self.tile_src_len = src_len;
            self.tile_epoch = epoch;
            0
        } else if self.tile_src_ptr != src_ptr || self.tile_src_len != src_len {
            // Backing slice changed (e.g. switched between base_pixels and comp_canvas, or undo):
            // keep allocated GPU bitmaps for reuse but invalidate every tile's epoch.
            for t in self.tiles.values_mut() {
                t.synced_epoch = 0;
            }
            self.tile_src_ptr = src_ptr;
            self.tile_src_len = src_len;
            self.tile_epoch = epoch;
            0
        } else {
            let pe = self.tile_epoch;
            self.tile_epoch = epoch;
            pe
        };

        if zoom <= 0.0 {
            return Ok(false);
        }
        let Some((tx0, ty0, tx1, ty1)) =
            visible_tile_range(img_w, img_h, tile_size, dst_rect, viewport_rect)
        else {
            return Ok(false);
        };
        let iw_usize = img_w as usize;

        self.tile_frame = self.tile_frame.wrapping_add(1);
        let frame_id = self.tile_frame;
        let mut any_visible_alpha = false;
        let full_pitch = (img_w as usize).checked_mul(4).ok_or(-1)? as u32;

        for ty in ty0..=ty1 {
            let py0 = ty * tile_size;
            let th = (img_h - py0).min(tile_size);
            let py1 = py0 + th;
            for tx in tx0..=tx1 {
                let px0 = tx * tile_size;
                let tw = (img_w - px0).min(tile_size);
                let px1 = px0 + tw;
                let key = (tx, ty);

                if let Some(tile) = self.tiles.get_mut(&key) {
                    tile.last_used_frame = frame_id;
                    if tile.synced_epoch == epoch {
                        any_visible_alpha |= tile.has_alpha;
                        continue;
                    }
                    // Fast path: partial dirty-rect upload when tile was synced to the previous epoch.
                    if prev_epoch != 0 && tile.synced_epoch == prev_epoch {
                        if let Some(dr) = dirty_rect {
                            let dx0 = (dr.left.max(px0 as i32) as u32).clamp(px0, px1);
                            let dy0 = (dr.top.max(py0 as i32) as u32).clamp(py0, py1);
                            let dx1 = (dr.right.min(px1 as i32) as u32).clamp(dx0, px1);
                            let dy1 = (dr.bottom.min(py1 as i32) as u32).clamp(dy0, py1);
                            if dx1 <= dx0 || dy1 <= dy0 {
                                tile.synced_epoch = epoch;
                                any_visible_alpha |= tile.has_alpha;
                                continue;
                            }
                            let sub_alpha = if known_opaque {
                                false
                            } else {
                                subrect_has_alpha(
                                    pixels,
                                    iw_usize,
                                    dx0 as usize,
                                    dy0 as usize,
                                    dx1 as usize,
                                    dy1 as usize,
                                )
                            };
                            if tile.has_alpha || !sub_alpha {
                                let dst_u = D2dRectU {
                                    left: dx0 - px0,
                                    top: dy0 - py0,
                                    right: dx1 - px0,
                                    bottom: dy1 - py0,
                                };
                                let hr = if tile.has_alpha {
                                    premultiply_subrect(
                                        pixels,
                                        iw_usize,
                                        dx0 as usize,
                                        dy0 as usize,
                                        dx1 as usize,
                                        dy1 as usize,
                                        &mut self.upload_scratch,
                                    );
                                    let sw_pitch = (dx1 - dx0) * 4;
                                    tile.bmp.copy_subrect_from_memory(
                                        &dst_u,
                                        self.upload_scratch.as_ptr().cast::<c_void>(),
                                        sw_pitch,
                                    )
                                } else {
                                    let ptr = pixels
                                        .as_ptr()
                                        .add((dy0 as usize) * iw_usize + (dx0 as usize))
                                        .cast::<c_void>();
                                    tile.bmp.copy_subrect_from_memory(&dst_u, ptr, full_pitch)
                                };
                                if hr < 0 {
                                    return Err(hr);
                                }
                                tile.synced_epoch = epoch;
                                any_visible_alpha |= tile.has_alpha;
                                continue;
                            }
                            // Opaque tile gained translucent pixels inside dirty_rect: fall through to promote it.
                        }
                    }
                }

                // Full single-tile upload (missing, evicted, stale offscreen tile, or alpha promotion).
                let tile_alpha = if known_opaque {
                    false
                } else {
                    subrect_has_alpha(
                        pixels,
                        iw_usize,
                        px0 as usize,
                        py0 as usize,
                        px1 as usize,
                        py1 as usize,
                    )
                };
                let (upload_ptr, pitch): (*const c_void, u32) = if tile_alpha {
                    premultiply_subrect(
                        pixels,
                        iw_usize,
                        px0 as usize,
                        py0 as usize,
                        px1 as usize,
                        py1 as usize,
                        &mut self.upload_scratch,
                    );
                    (self.upload_scratch.as_ptr().cast::<c_void>(), tw * 4)
                } else {
                    (
                        pixels
                            .as_ptr()
                            .add((py0 as usize) * iw_usize + (px0 as usize))
                            .cast::<c_void>(),
                        full_pitch,
                    )
                };

                let reuse_ok = self.tiles.get(&key).is_some_and(|t| {
                    t.bmp.width == tw && t.bmp.height == th && t.bmp.has_alpha == tile_alpha
                });
                if reuse_ok {
                    if let Some(tile) = self.tiles.get_mut(&key) {
                        let hr = tile.bmp.copy_from_memory(upload_ptr, pitch);
                        if hr < 0 {
                            return Err(hr);
                        }
                        tile.synced_epoch = epoch;
                        tile.last_used_frame = frame_id;
                        tile.has_alpha = tile_alpha;
                        any_visible_alpha |= tile_alpha;
                    }
                } else {
                    if let Some(old) = self.tiles.remove(&key) {
                        let old_bytes = (old.bmp.width as usize) * (old.bmp.height as usize) * 4;
                        self.vram_tile_bytes = self.vram_tile_bytes.saturating_sub(old_bytes);
                    }
                    let bmp = target.create_bitmap(tw, th, upload_ptr, pitch, tile_alpha)?;
                    let new_bytes = (tw as usize) * (th as usize) * 4;
                    self.vram_tile_bytes = self.vram_tile_bytes.saturating_add(new_bytes);
                    self.tiles.insert(
                        key,
                        DocTile {
                            bmp,
                            synced_epoch: epoch,
                            last_used_frame: frame_id,
                            has_alpha: tile_alpha,
                        },
                    );
                    any_visible_alpha |= tile_alpha;
                }
            }
        }

        // Evict least-recently-used offscreen tiles if VRAM exceeds MAX_VRAM_TILE_BYTES.
        while self.vram_tile_bytes > MAX_VRAM_TILE_BYTES {
            let victim = self
                .tiles
                .iter()
                .filter(|(_, t)| t.last_used_frame < frame_id)
                .min_by_key(|(_, t)| t.last_used_frame)
                .map(|(&k, _)| k);
            let Some(vk) = victim else {
                break;
            };
            if let Some(old) = self.tiles.remove(&vk) {
                let bytes = (old.bmp.width as usize) * (old.bmp.height as usize) * 4;
                self.vram_tile_bytes = self.vram_tile_bytes.saturating_sub(bytes);
            }
        }

        Ok(any_visible_alpha)
    }

    unsafe fn ensure_checker_brush(
        &mut self,
        tile: i32,
        col_a: COLORREF,
        col_b: COLORREF,
    ) -> bool {
        let tile = tile.clamp(4, 64);
        if self.checker_brush.is_some() && self.checker_tile == tile {
            return true;
        }
        let Some(ref target) = self.target else {
            return false;
        };
        let dim = (tile as usize) * 2;
        let pa = pack_colorref_bgra(col_a);
        let pb = pack_colorref_bgra(col_b);
        let mut pixels = vec![0u32; dim * dim];
        for y in 0..dim {
            let ry = (y / tile as usize) & 1;
            let row = y * dim;
            for x in 0..dim {
                let rx = (x / tile as usize) & 1;
                pixels[row + x] = if (rx ^ ry) == 0 { pa } else { pb };
            }
        }
        let pitch = (dim * 4) as u32;
        let Ok(bmp) = target.create_bitmap(
            dim as u32,
            dim as u32,
            pixels.as_ptr().cast::<c_void>(),
            pitch,
            false,
        ) else {
            return false;
        };
        let Some(brush) = target.create_bitmap_brush_wrap_nearest(&bmp) else {
            return false;
        };
        self.checker_brush = None;
        self.checker_bmp = Some(bmp);
        self.checker_brush = Some(brush);
        self.checker_tile = tile;
        true
    }

    #[inline]
    pub(super) unsafe fn begin_draw(&self, bg: COLORREF) {
        if let Some(ref target) = self.target {
            target.begin_draw();
            target.clear(colorref_to_d2d(bg, 1.0));
        }
    }

    #[inline]
    pub(super) unsafe fn end_draw(&self) -> i32 {
        self.target.as_ref().map_or(-1, |t| t.end_draw())
    }

    #[inline]
    pub(super) unsafe fn push_clip(&self, rect: RECT) {
        if let Some(ref target) = self.target {
            let rf = D2dRectF::from_rect(rect);
            target.push_axis_aligned_clip(&rf, D2D1_AA_ALIASED);
        }
    }

    #[inline]
    pub(super) unsafe fn pop_clip(&self) {
        if let Some(ref target) = self.target {
            target.pop_axis_aligned_clip();
        }
    }

    #[inline]
    pub(super) unsafe fn set_aa(&self, mode: u32) {
        if let Some(ref target) = self.target {
            target.set_antialias_mode(mode);
        }
    }

    pub(super) unsafe fn draw_doc_and_checker(
        &mut self,
        dst_rect: RECT,
        viewport_rect: RECT,
        zoom: f32,
        has_alpha: bool,
        checkerboard: bool,
        col_checker_a: COLORREF,
        col_checker_b: COLORREF,
    ) {
        let dst_f = D2dRectF::from_rect(dst_rect);
        if has_alpha
            && checkerboard
            && self.ensure_checker_brush(10, col_checker_a, col_checker_b)
        {
            if let (Some(ref target), Some(ref brush)) = (&self.target, &self.checker_brush) {
                let period = (self.checker_tile * 2).max(8);
                let tx = dst_rect.left.rem_euclid(period) as f32;
                let ty = dst_rect.top.rem_euclid(period) as f32;
                let xform = D2dMatrix3x2F::translation(tx, ty);
                brush.set_transform(&xform);
                target.fill_rectangle(&dst_f, brush.as_ptr());
            }
        }
        let Some(ref target) = self.target else {
            return;
        };
        if zoom <= 0.0 {
            return;
        }
        let Some((tx0, ty0, tx1, ty1)) = visible_tile_range(
            self.tile_img_w,
            self.tile_img_h,
            self.tile_size,
            dst_rect,
            viewport_rect,
        ) else {
            return;
        };
        let dst_w_f = (dst_rect.right as i64 - dst_rect.left as i64).max(1) as f32;
        let dst_h_f = (dst_rect.bottom as i64 - dst_rect.top as i64).max(1) as f32;
        let sx_scale = dst_w_f / self.tile_img_w as f32;
        let sy_scale = dst_h_f / self.tile_img_h as f32;
        let snap_edges = zoom < 0.999;
        let interp = if snap_edges {
            D2D1_INTERP_LINEAR
        } else {
            D2D1_INTERP_NEAREST
        };

        for ty in ty0..=ty1 {
            let py0 = ty * self.tile_size;
            let th = (self.tile_img_h - py0).min(self.tile_size);
            let dt = if py0 == 0 {
                dst_rect.top as f32
            } else {
                let raw = dst_rect.top as f32 + py0 as f32 * sy_scale;
                if snap_edges { raw.round() } else { raw }
            };
            let db = if py0 + th == self.tile_img_h {
                dst_rect.bottom as f32
            } else {
                let raw = dst_rect.top as f32 + (py0 + th) as f32 * sy_scale;
                if snap_edges { raw.round() } else { raw }
            };
            for tx in tx0..=tx1 {
                let Some(tile) = self.tiles.get(&(tx, ty)) else {
                    continue;
                };
                let px0 = tx * self.tile_size;
                let tw = (self.tile_img_w - px0).min(self.tile_size);
                let dl = if px0 == 0 {
                    dst_rect.left as f32
                } else {
                    let raw = dst_rect.left as f32 + px0 as f32 * sx_scale;
                    if snap_edges { raw.round() } else { raw }
                };
                let dr = if px0 + tw == self.tile_img_w {
                    dst_rect.right as f32
                } else {
                    let raw = dst_rect.left as f32 + (px0 + tw) as f32 * sx_scale;
                    if snap_edges { raw.round() } else { raw }
                };
                let tile_dst = D2dRectF {
                    left: dl,
                    top: dt,
                    right: dr,
                    bottom: db,
                };
                let tile_src = D2dRectF {
                    left: 0.0,
                    top: 0.0,
                    right: tw as f32,
                    bottom: th as f32,
                };
                target.draw_bitmap_subrect(&tile.bmp, &tile_dst, &tile_src, 1.0, interp);
            }
        }
    }

    #[inline]
    pub(super) unsafe fn draw_strip_bitmap(&self, bmp: &D2dBitmap, dst_rect: RECT, opacity: f32) {
        if let Some(ref target) = self.target {
            let rf = D2dRectF::from_rect(dst_rect);
            target.draw_bitmap(bmp, &rf, opacity, D2D1_INTERP_NEAREST);
        }
    }

    #[inline]
    pub(super) unsafe fn draw_rect_1px(&self, rect: RECT, color_ref: COLORREF, alpha: f32) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color_ref, alpha));
            let rf = D2dRectF {
                left: rect.left as f32 + 0.5,
                top: rect.top as f32 + 0.5,
                right: rect.right as f32 - 0.5,
                bottom: rect.bottom as f32 - 0.5,
            };
            target.draw_rectangle(&rf, brush.as_ptr(), 1.0);
        }
    }

    #[inline]
    pub(super) unsafe fn fill_rect(&self, rect: RECT, color_ref: COLORREF, alpha: f32) {
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color_ref, alpha));
            let rf = D2dRectF::from_rect(rect);
            target.fill_rectangle(&rf, brush.as_ptr());
        }
    }

    #[inline]
    pub(super) unsafe fn fill_rect_f(&self, rect: D2dRectF, color_ref: COLORREF, alpha: f32) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color_ref, alpha));
            target.fill_rectangle(&rect, brush.as_ptr());
        }
    }

    #[inline]
    pub(super) unsafe fn draw_rect_f(
        &self,
        rect: D2dRectF,
        color_ref: COLORREF,
        alpha: f32,
        stroke_w: f32,
    ) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color_ref, alpha));
            target.draw_rectangle(&rect, brush.as_ptr(), stroke_w);
        }
    }

    #[inline]
    pub(super) unsafe fn fill_rounded_rect_f(
        &self,
        rect: D2dRectF,
        radius: f32,
        color_ref: COLORREF,
        alpha: f32,
    ) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color_ref, alpha));
            let rr = D2dRoundedRect {
                rect,
                radius_x: radius,
                radius_y: radius,
            };
            target.fill_rounded_rectangle(&rr, brush.as_ptr());
        }
    }

    #[inline]
    pub(super) unsafe fn draw_rounded_rect_f(
        &self,
        rect: D2dRectF,
        radius: f32,
        color_ref: COLORREF,
        alpha: f32,
        stroke_w: f32,
    ) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color_ref, alpha));
            let rr = D2dRoundedRect {
                rect,
                radius_x: radius,
                radius_y: radius,
            };
            target.draw_rounded_rectangle(&rr, brush.as_ptr(), stroke_w);
        }
    }

    #[inline]
    pub(super) unsafe fn fill_ellipse_f(
        &self,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        color_ref: COLORREF,
        alpha: f32,
    ) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color_ref, alpha));
            let el = D2dEllipse {
                point: D2dPoint2F { x: cx, y: cy },
                radius_x: rx,
                radius_y: ry,
            };
            target.fill_ellipse(&el, brush.as_ptr());
        }
    }

    #[inline]
    pub(super) unsafe fn draw_ellipse_f(
        &self,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        color_ref: COLORREF,
        alpha: f32,
        stroke_w: f32,
    ) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color_ref, alpha));
            let el = D2dEllipse {
                point: D2dPoint2F { x: cx, y: cy },
                radius_x: rx,
                radius_y: ry,
            };
            target.draw_ellipse(&el, brush.as_ptr(), stroke_w);
        }
    }

    #[inline]
    pub(super) unsafe fn draw_line_f(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color_ref: COLORREF,
        alpha: f32,
        stroke_w: f32,
    ) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color_ref, alpha));
            target.draw_line(
                D2dPoint2F { x: x0, y: y0 },
                D2dPoint2F { x: x1, y: y1 },
                brush.as_ptr(),
                stroke_w,
            );
        }
    }

    /// Draws a solid anti-aliased arrowhead using only proven ID2D1RenderTarget COM slots.
    unsafe fn draw_arrowhead(&self, x1: f32, y1: f32, ux: f32, uy: f32, head_len: f32, half_w: f32, col: COLORREF) {
        let Some(ref target) = self.target else {
            return;
        };
        let Some(ref brush) = self.solid_brush else {
            return;
        };
        brush.set_color(colorref_to_d2d(col, 1.0));
        let xform = D2dMatrix3x2F::rotate_translate(ux, uy, x1, y1);
        target.set_transform(&xform);
        // Fill triangle interior in rotated local space: tip at (0,0), base at (-head_len, ±half_w).
        let step_px = if head_len > 24.0 { 1.4_f32 } else { 1.0_f32 };
        let steps = (head_len / step_px).ceil().max(4.0) as i32;
        let dx = head_len / steps as f32;
        for i in 0..steps {
            let t0 = i as f32 / steps as f32;
            let t1 = (i + 1) as f32 / steps as f32;
            let left = (-head_len * t1).max(-head_len);
            let right = (-head_len * t0 + 0.15).min(0.0);
            let hw = half_w * ((t0 + t1) * 0.5).max(t0);
            let r = D2dRectF {
                left,
                top: -hw,
                right: right.max(left + dx * 0.5),
                bottom: hw,
            };
            target.fill_rectangle(&r, brush.as_ptr());
        }
        // Clean anti-aliased outer edges for razor-sharp contour at any angle.
        target.draw_line(
            D2dPoint2F { x: 0.0, y: 0.0 },
            D2dPoint2F {
                x: -head_len,
                y: -half_w,
            },
            brush.as_ptr(),
            1.1,
        );
        target.draw_line(
            D2dPoint2F { x: 0.0, y: 0.0 },
            D2dPoint2F {
                x: -head_len,
                y: half_w,
            },
            brush.as_ptr(),
            1.1,
        );
        let id = D2dMatrix3x2F::identity();
        target.set_transform(&id);
    }

    /// Renders a live annotation draft directly on the GPU without touching `base_pixels` or `comp_canvas`.
    pub(super) unsafe fn draw_live_draft(
        &self,
        ann: &Annotation,
        fit_rect: RECT,
        zoom: f32,
        clip_rect: RECT,
    ) {
        let clip = RECT {
            left: fit_rect.left.max(clip_rect.left),
            top: fit_rect.top.max(clip_rect.top),
            right: fit_rect.right.min(clip_rect.right),
            bottom: fit_rect.bottom.min(clip_rect.bottom),
        };
        if clip.right <= clip.left || clip.bottom <= clip.top {
            return;
        }
        let ox = fit_rect.left as f32;
        let oy = fit_rect.top as f32;
        let to_view = |x: f32, y: f32| (ox + x * zoom, oy + y * zoom);
        self.push_clip(clip);
        self.set_aa(D2D1_AA_PER_PRIMITIVE);

        match ann {
            Annotation::Pen {
                points,
                color: col,
                thickness,
            } => {
                let sw = (*thickness * zoom).max(1.0);
                let r = sw * 0.5;
                if points.len() == 1 {
                    let (vx, vy) = to_view(points[0].0, points[0].1);
                    self.fill_ellipse_f(vx, vy, r, r, *col, 1.0);
                } else if points.len() == 2 {
                    let (x0, y0) = to_view(points[0].0, points[0].1);
                    let (x1, y1) = to_view(points[1].0, points[1].1);
                    self.draw_line_f(x0, y0, x1, y1, *col, 1.0, sw);
                    self.fill_ellipse_f(x0, y0, r, r, *col, 1.0);
                    self.fill_ellipse_f(x1, y1, r, r, *col, 1.0);
                } else if !points.is_empty() {
                    let smooth = smooth_polyline_points(points);
                    for seg in smooth.windows(2) {
                        let (x0, y0) = to_view(seg[0].0, seg[0].1);
                        let (x1, y1) = to_view(seg[1].0, seg[1].1);
                        self.draw_line_f(x0, y0, x1, y1, *col, 1.0, sw);
                        self.fill_ellipse_f(x1, y1, r, r, *col, 1.0);
                    }
                    let (sx, sy) = to_view(smooth[0].0, smooth[0].1);
                    self.fill_ellipse_f(sx, sy, r, r, *col, 1.0);
                }
            }
            Annotation::Highlighter {
                points,
                color: col,
                thickness,
            } => {
                let sw = (*thickness * zoom).max(1.5);
                let r = sw * 0.5;
                let alpha = 0.32;
                if points.len() == 1 {
                    let (vx, vy) = to_view(points[0].0, points[0].1);
                    self.fill_ellipse_f(vx, vy, r, r, *col, alpha);
                } else {
                    for seg in points.windows(2) {
                        let (x0, y0) = to_view(seg[0].0, seg[0].1);
                        let (x1, y1) = to_view(seg[1].0, seg[1].1);
                        self.draw_line_f(x0, y0, x1, y1, *col, alpha, sw);
                    }
                }
            }
            Annotation::Line {
                x0,
                y0,
                x1,
                y1,
                color: col,
                thickness,
            } => {
                let (vx0, vy0) = to_view(*x0, *y0);
                let (vx1, vy1) = to_view(*x1, *y1);
                let sw = (*thickness * zoom).max(1.0);
                let r = sw * 0.5;
                self.draw_line_f(vx0, vy0, vx1, vy1, *col, 1.0, sw);
                self.fill_ellipse_f(vx0, vy0, r, r, *col, 1.0);
                self.fill_ellipse_f(vx1, vy1, r, r, *col, 1.0);
            }
            Annotation::Arrow {
                x0,
                y0,
                x1,
                y1,
                color: col,
                thickness,
            } => {
                let (vx0, vy0) = to_view(*x0, *y0);
                let (vx1, vy1) = to_view(*x1, *y1);
                let dx = vx1 - vx0;
                let dy = vy1 - vy0;
                let len = dx.hypot(dy);
                if len >= 1.0 {
                    let ux = dx / len;
                    let uy = dy / len;
                    let sw = (*thickness * zoom).max(1.0);
                    let head_len = ((*thickness * 4.0).clamp(13.0, 42.0) * zoom).min(len * 0.65);
                    let half_w = head_len * 0.46;
                    let shaft_x = vx1 - ux * (head_len * 0.78);
                    let shaft_y = vy1 - uy * (head_len * 0.78);
                    self.draw_line_f(vx0, vy0, shaft_x, shaft_y, *col, 1.0, sw);
                    self.fill_ellipse_f(vx0, vy0, sw * 0.5, sw * 0.5, *col, 1.0);
                    self.draw_arrowhead(vx1, vy1, ux, uy, head_len, half_w, *col);
                }
            }
            Annotation::Rect {
                rect,
                color: col,
                thickness,
                fill,
            } => {
                let (vx0, vy0) = to_view(rect.left as f32, rect.top as f32);
                let (vx1, vy1) = to_view(rect.right as f32, rect.bottom as f32);
                let rf = D2dRectF {
                    left: vx0.min(vx1),
                    top: vy0.min(vy1),
                    right: vx0.max(vx1),
                    bottom: vy0.max(vy1),
                };
                match fill {
                    FillMode::None => {}
                    FillMode::Translucent => self.fill_rect_f(rf, *col, 0.28),
                    FillMode::Solid => self.fill_rect_f(rf, *col, 1.0),
                }
                self.draw_rect_f(rf, *col, 1.0, (*thickness * zoom).max(1.0));
            }
            Annotation::Ellipse {
                rect,
                color: col,
                thickness,
                fill,
            } => {
                let (vx0, vy0) = to_view(rect.left as f32, rect.top as f32);
                let (vx1, vy1) = to_view(rect.right as f32, rect.bottom as f32);
                let cx = (vx0 + vx1) * 0.5;
                let cy = (vy0 + vy1) * 0.5;
                let rx = (vx1 - vx0).abs() * 0.5;
                let ry = (vy1 - vy0).abs() * 0.5;
                if rx >= 1.0 && ry >= 1.0 {
                    match fill {
                        FillMode::None => {}
                        FillMode::Translucent => self.fill_ellipse_f(cx, cy, rx, ry, *col, 0.28),
                        FillMode::Solid => self.fill_ellipse_f(cx, cy, rx, ry, *col, 1.0),
                    }
                    self.draw_ellipse_f(cx, cy, rx, ry, *col, 1.0, (*thickness * zoom).max(1.0));
                }
            }
            Annotation::Step {
                cx,
                cy,
                color: col,
                radius,
                ..
            } => {
                let (vx, vy) = to_view(*cx as f32, *cy as f32);
                let r = (*radius as f32) * zoom;
                self.fill_ellipse_f(vx, vy, r + 1.5 * zoom, r + 1.5 * zoom, color(255, 255, 255), 1.0);
                self.fill_ellipse_f(vx, vy, r, r, *col, 1.0);
            }
            Annotation::Blur { .. } | Annotation::Text { .. } => {}
        }

        self.pop_clip();
    }

    pub(super) unsafe fn draw_dashed_rect(&self, vr: RECT, clip_rect: RECT, col: COLORREF, stroke_w: f32) {
        if vr.right <= clip_rect.left
            || vr.left >= clip_rect.right
            || vr.bottom <= clip_rect.top
            || vr.top >= clip_rect.bottom
        {
            return;
        }
        self.push_clip(clip_rect);
        self.set_aa(D2D1_AA_ALIASED);
        let stroke_w = stroke_w.round().max(1.0);
        let dash = 5.0_f32;
        let gap = 4.0_f32;
        let step = dash + gap;

        let draw_h = |y: f32, x0: f32, x1: f32| {
            let mut x = x0;
            while x < x1 {
                let xe = (x + dash).min(x1);
                self.draw_line_f(x, y, xe, y, col, 1.0, stroke_w);
                x += step;
            }
        };
        let draw_v = |x: f32, y0: f32, y1: f32| {
            let mut y = y0;
            while y < y1 {
                let ye = (y + dash).min(y1);
                self.draw_line_f(x, y, x, ye, col, 1.0, stroke_w);
                y += step;
            }
        };
        let l = vr.left as f32 + 0.5;
        let t = vr.top as f32 + 0.5;
        let r = vr.right as f32 - 0.5;
        let b = vr.bottom as f32 - 0.5;
        draw_h(t, l, r);
        draw_h(b, l, r);
        draw_v(l, t, b);
        draw_v(r, t, b);
        self.pop_clip();
    }

    pub(super) unsafe fn draw_crop_overlay(&self, clip_fit: RECT, crop_vr: RECT, dpi: i32) {
        let fl = clip_fit.left;
        let ft = clip_fit.top;
        let fr = clip_fit.right;
        let fb = clip_fit.bottom;
        let cl = crop_vr.left.clamp(fl, fr);
        let ct = crop_vr.top.clamp(ft, fb);
        let cr = crop_vr.right.clamp(cl, fr);
        let cb = crop_vr.bottom.clamp(ct, fb);

        let scrim = color(0, 0, 0);
        let scrim_a = 147.0 / 255.0; // matches GDI brightness factor 108/256
        self.set_aa(D2D1_AA_ALIASED);
        // Top, bottom, left, right scrim bands around crop rectangle.
        self.fill_rect(RECT { left: fl, top: ft, right: fr, bottom: ct }, scrim, scrim_a);
        self.fill_rect(RECT { left: fl, top: cb, right: fr, bottom: fb }, scrim, scrim_a);
        self.fill_rect(RECT { left: fl, top: ct, right: cl, bottom: cb }, scrim, scrim_a);
        self.fill_rect(RECT { left: cr, top: ct, right: fr, bottom: cb }, scrim, scrim_a);

        let box_w = cr - cl;
        let box_h = cb - ct;
        if box_w >= 24 && box_h >= 24 {
            let white = color(255, 255, 255);
            for gx in [cl + box_w / 3, cl + (box_w * 2) / 3] {
                self.draw_line_f(gx as f32 + 0.5, ct as f32, gx as f32 + 0.5, cb as f32, white, 0.30, 1.0);
            }
            for gy in [ct + box_h / 3, ct + (box_h * 2) / 3] {
                self.draw_line_f(cl as f32, gy as f32 + 0.5, cr as f32, gy as f32 + 0.5, white, 0.30, 1.0);
            }
        }

        if box_w <= 0 || box_h <= 0 {
            return;
        }
        let scale_f = dpi as f32 / 96.0;
        let flf = cl as f32;
        let ftf = ct as f32;
        let frf = cr as f32;
        let fbf = cb as f32;
        let bw = (1.3 * scale_f).max(1.2);
        self.set_aa(D2D1_AA_PER_PRIMITIVE);
        self.draw_rect_f(
            D2dRectF {
                left: flf,
                top: ftf,
                right: frf,
                bottom: fbf,
            },
            COL_OVERLAY_LIGHT,
            1.0,
            bw,
        );

        let arm = (11.0 * scale_f)
            .min(box_w as f32 * 0.35)
            .min(box_h as f32 * 0.35);
        let h_st = (2.8 * scale_f).max(2.2);
        if arm >= 2.0 {
            // Corner accent brackets
            self.draw_line_f(flf, ftf, flf + arm, ftf, COL_ACCENT, 1.0, h_st);
            self.draw_line_f(flf, ftf, flf, ftf + arm, COL_ACCENT, 1.0, h_st);
            self.draw_line_f(frf - arm, ftf, frf, ftf, COL_ACCENT, 1.0, h_st);
            self.draw_line_f(frf, ftf, frf, ftf + arm, COL_ACCENT, 1.0, h_st);
            self.draw_line_f(frf - arm, fbf, frf, fbf, COL_ACCENT, 1.0, h_st);
            self.draw_line_f(frf, fbf - arm, frf, fbf, COL_ACCENT, 1.0, h_st);
            self.draw_line_f(flf, fbf, flf + arm, fbf, COL_ACCENT, 1.0, h_st);
            self.draw_line_f(flf, fbf - arm, flf, fbf, COL_ACCENT, 1.0, h_st);
        }

        // Side midpoint bars
        let mx = (flf + frf) * 0.5;
        let my = (ftf + fbf) * 0.5;
        let bar = (7.0 * scale_f)
            .min(box_w as f32 * 0.25)
            .min(box_h as f32 * 0.25);
        if bar >= 2.0 {
            self.draw_line_f(mx - bar, ftf, mx + bar, ftf, COL_OVERLAY_LIGHT, 1.0, h_st);
            self.draw_line_f(mx - bar, fbf, mx + bar, fbf, COL_OVERLAY_LIGHT, 1.0, h_st);
            self.draw_line_f(flf, my - bar, flf, my + bar, COL_OVERLAY_LIGHT, 1.0, h_st);
            self.draw_line_f(frf, my - bar, frf, my + bar, COL_OVERLAY_LIGHT, 1.0, h_st);
        }
    }

    pub(super) unsafe fn draw_selection_marquee(&self, vr: RECT, clip_rect: RECT, dpi: i32) {
        if vr.right <= clip_rect.left
            || vr.left >= clip_rect.right
            || vr.bottom <= clip_rect.top
            || vr.top >= clip_rect.bottom
        {
            return;
        }
        let scale_f = dpi as f32 / 96.0;
        let bw = (1.1 * scale_f).max(1.0);
        self.push_clip(clip_rect);
        self.set_aa(D2D1_AA_ALIASED);
        self.draw_rect_f(
            D2dRectF {
                left: vr.left as f32 + 0.5,
                top: vr.top as f32 + 0.5,
                right: vr.right as f32 - 0.5,
                bottom: vr.bottom as f32 - 0.5,
            },
            COL_CANVAS_BG,
            1.0,
            bw,
        );
        self.pop_clip();
        self.draw_dashed_rect(vr, clip_rect, color(255, 255, 255), bw);
    }

    pub(super) unsafe fn draw_floating_gizmo(&self, vr: RECT, clip_rect: RECT, dpi: i32) {
        if vr.right <= clip_rect.left
            || vr.left >= clip_rect.right
            || vr.bottom <= clip_rect.top
            || vr.top >= clip_rect.bottom
        {
            return;
        }
        let scale_f = dpi as f32 / 96.0;
        let sq_half = ((4 * dpi + 48) / 96).max(3) as f32;
        self.draw_dashed_rect(vr, clip_rect, COL_ACCENT, (1.2 * scale_f).max(1.0));

        self.push_clip(clip_rect);
        self.set_aa(D2D1_AA_PER_PRIMITIVE);
        let mx = (vr.left + vr.right) as f32 * 0.5;
        let my = (vr.top + vr.bottom) as f32 * 0.5;
        for (hx, hy) in [
            (vr.left as f32, vr.top as f32),
            (mx, vr.top as f32),
            (vr.right as f32, vr.top as f32),
            (vr.right as f32, my),
            (vr.right as f32, vr.bottom as f32),
            (mx, vr.bottom as f32),
            (vr.left as f32, vr.bottom as f32),
            (vr.left as f32, my),
        ] {
            let hr = D2dRectF {
                left: hx - sq_half,
                top: hy - sq_half,
                right: hx + sq_half + 1.0,
                bottom: hy + sq_half + 1.0,
            };
            self.fill_rounded_rect_f(hr, 1.5, color(255, 255, 255), 1.0);
            self.draw_rounded_rect_f(hr, 1.5, COL_ACCENT, 1.0, (scale_f * 1.4).max(1.0));
        }
        self.pop_clip();
    }

    unsafe fn draw_dashed_segment(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        col: COLORREF,
        stroke_w: f32,
    ) {
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len = dx.hypot(dy);
        if len < 1.0 {
            return;
        }
        let ux = dx / len;
        let uy = dy / len;
        let dash = 5.0_f32;
        let step = 9.0_f32;
        let mut t = 0.0_f32;
        while t < len {
            let te = (t + dash).min(len);
            self.draw_line_f(
                x0 + ux * t,
                y0 + uy * t,
                x0 + ux * te,
                y0 + uy * te,
                col,
                1.0,
                stroke_w,
            );
            t += step;
        }
    }

    pub(super) unsafe fn draw_selection_gizmo(
        &self,
        fit_rect: RECT,
        zoom: f32,
        dpi: i32,
        clip_rect: RECT,
        ann: &Annotation,
    ) {
        let scale_f = dpi as f32 / 96.0;
        let to_view = |ix: f32, iy: f32| {
            (
                fit_rect.left as f32 + ix * zoom,
                fit_rect.top as f32 + iy * zoom,
            )
        };
        let img_rect_to_view = |r: RECT| RECT {
            left: (fit_rect.left as f32 + r.left as f32 * zoom).round() as i32,
            top: (fit_rect.top as f32 + r.top as f32 * zoom).round() as i32,
            right: (fit_rect.left as f32 + r.right as f32 * zoom).round() as i32,
            bottom: (fit_rect.top as f32 + r.bottom as f32 * zoom).round() as i32,
        };
        let handle_r = 5.0 * scale_f;
        let sq_half = ((4 * dpi + 48) / 96).max(3) as f32;

        match ann {
            Annotation::Arrow { x0, y0, x1, y1, .. } | Annotation::Line { x0, y0, x1, y1, .. } => {
                let (sx, sy) = to_view(*x0, *y0);
                let (ex, ey) = to_view(*x1, *y1);
                self.push_clip(clip_rect);
                self.set_aa(D2D1_AA_PER_PRIMITIVE);
                self.draw_dashed_segment(sx, sy, ex, ey, COL_ACCENT, (1.1 * scale_f).max(1.0));
                for (hx, hy) in [(sx, sy), (ex, ey)] {
                    self.fill_ellipse_f(
                        hx,
                        hy,
                        handle_r + 1.2 * scale_f,
                        handle_r + 1.2 * scale_f,
                        COL_ACCENT,
                        1.0,
                    );
                    self.fill_ellipse_f(
                        hx,
                        hy,
                        (handle_r - 0.5 * scale_f).max(1.5),
                        (handle_r - 0.5 * scale_f).max(1.5),
                        color(255, 255, 255),
                        1.0,
                    );
                }
                self.pop_clip();
            }
            Annotation::Rect { rect, .. }
            | Annotation::Ellipse { rect, .. }
            | Annotation::Blur { rect, .. } => {
                let vr = img_rect_to_view(*rect);
                self.draw_dashed_rect(vr, clip_rect, COL_ACCENT, (1.1 * scale_f).max(1.0));
                self.push_clip(clip_rect);
                self.set_aa(D2D1_AA_PER_PRIMITIVE);
                let mx = (vr.left + vr.right) as f32 * 0.5;
                let my = (vr.top + vr.bottom) as f32 * 0.5;
                for (hx, hy) in [
                    (vr.left as f32, vr.top as f32),
                    (mx, vr.top as f32),
                    (vr.right as f32, vr.top as f32),
                    (vr.right as f32, my),
                    (vr.right as f32, vr.bottom as f32),
                    (mx, vr.bottom as f32),
                    (vr.left as f32, vr.bottom as f32),
                    (vr.left as f32, my),
                ] {
                    let hr = D2dRectF {
                        left: hx - sq_half,
                        top: hy - sq_half,
                        right: hx + sq_half + 1.0,
                        bottom: hy + sq_half + 1.0,
                    };
                    self.fill_rounded_rect_f(hr, 1.5, color(255, 255, 255), 1.0);
                    self.draw_rounded_rect_f(hr, 1.5, COL_ACCENT, 1.0, (scale_f * 1.4).max(1.0));
                }
                self.pop_clip();
            }
            _ => {
                let vr = img_rect_to_view(ann.bounding_rect());
                self.draw_dashed_rect(vr, clip_rect, COL_ACCENT, (1.1 * scale_f).max(1.0));
            }
        }
    }
}
