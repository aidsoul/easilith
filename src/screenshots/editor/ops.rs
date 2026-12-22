use super::state::{
    Annotation, FloatingLayer, ResizeHandle, DEFAULT_BLANK_H, DEFAULT_BLANK_W,
};
use crate::screenshots::io;
use std::path::Path;
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;

pub(super) fn create_blank_surface() -> io::PixelSurface {
    let total = (DEFAULT_BLANK_W as usize)
        .saturating_mul(DEFAULT_BLANK_H as usize)
        .saturating_mul(4);
    io::PixelSurface {
        width: DEFAULT_BLANK_W,
        height: DEFAULT_BLANK_H,
        pixels: io::PixelBuffer::Bgra32(vec![0u8; total]),
    }
}

pub(super) fn filename_or_default(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("image.png")
        .to_string()
}

#[inline]
pub(super) fn clamp_crop_rect(r: RECT, img_w: i32, img_h: i32) -> RECT {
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

pub(super) fn crop_annotations_in_place(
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
pub(super) fn point_to_segment_dist(
    px: f32,
    py: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
) -> f32 {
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
pub(super) fn normalize_rect(x0: i32, y0: i32, x1: i32, y1: i32) -> RECT {
    RECT {
        left: x0.min(x1),
        top: y0.min(y1),
        right: x0.max(x1),
        bottom: y0.max(y1),
    }
}

#[inline]
pub(super) fn offset_rect(r: RECT, dx: i32, dy: i32) -> RECT {
    RECT {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right + dx,
        bottom: r.bottom + dy,
    }
}

pub(super) fn apply_resize_handle(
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

pub(super) fn snap_angle_45(x0: f32, y0: f32, x1: f32, y1: f32) -> (f32, f32) {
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
pub(super) unsafe fn is_vk_down(vk: u16) -> bool {
    (GetKeyState(vk as i32) as u16 & 0x8000) != 0
}

pub(super) fn surface_to_argb_vec(surface: io::PixelSurface) -> (i32, i32, Vec<u32>) {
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

pub(super) fn argb_vec_to_surface(w: i32, h: i32, pixels: &[u32]) -> io::PixelSurface {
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
pub(super) fn sample_argb_bilinear(
    src: &[u32],
    sw: i32,
    sh: i32,
    fx: f32,
    fy: f32,
) -> (u8, u8, u8, u8) {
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
pub(super) fn porter_duff_over(dst: u32, sr: u8, sg: u8, sb: u8, sa: u8) -> u32 {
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

pub(super) fn composite_floating_layer(
    dst: &mut [u32],
    dst_w: i32,
    dst_h: i32,
    layer: &FloatingLayer,
) {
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

pub(super) fn render_floating_surface(layer: &FloatingLayer) -> io::PixelSurface {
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
            let (r, g, b, a) = sample_argb_bilinear(
                &layer.pixels,
                layer.orig_w.max(1),
                layer.orig_h.max(1),
                fx,
                fy,
            );
            out[row + x as usize] =
                ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
        }
    }
    argb_vec_to_surface(w, h, &out)
}

pub(super) fn extract_rect_surface(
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

pub(super) fn apply_floating_resize_handle(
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

/// Applies two bounded Chaikin corner-cutting passes to smooth freehand `Pen` strokes
/// while keeping endpoints pinned and short strokes fast.
pub(super) fn smooth_polyline_points(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let mut cur: Vec<(f32, f32)> = points.to_vec();
    let max_pts = 1500usize;
    for _ in 0..2 {
        if cur.len() < 3 || cur.len() * 2 > max_pts {
            break;
        }
        let mut next = Vec::with_capacity(cur.len() * 2);
        next.push(cur[0]);
        for seg in cur.windows(2) {
            let (x0, y0) = seg[0];
            let (x1, y1) = seg[1];
            next.push((x0 * 0.75 + x1 * 0.25, y0 * 0.75 + y1 * 0.25));
            next.push((x0 * 0.25 + x1 * 0.75, y0 * 0.25 + y1 * 0.75));
        }
        if let Some(&last) = cur.last() {
            next.push(last);
        }
        cur = next;
    }
    cur
}

/// Samples a packed `0xAARRGGBB` pixel buffer at image coordinates `(x, y)` into a Win32 `COLORREF`.
pub(super) fn sample_argb_colorref(
    pixels: &[u32],
    w: i32,
    h: i32,
    x: i32,
    y: i32,
) -> Option<windows::Win32::Foundation::COLORREF> {
    if w <= 0 || h <= 0 || x < 0 || y < 0 || x >= w || y >= h {
        return None;
    }
    let idx = (y as usize).checked_mul(w as usize)?.checked_add(x as usize)?;
    let argb = *pixels.get(idx)?;
    let r = (argb >> 16) & 0xFF;
    let g = (argb >> 8) & 0xFF;
    let b = argb & 0xFF;
    Some(windows::Win32::Foundation::COLORREF(r | (g << 8) | (b << 16)))
}

