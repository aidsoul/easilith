use windows::Win32::Foundation::{COLORREF, RECT};

/// Off-screen 32-bit BGRA software canvas for sub-pixel anti-aliased SDF geometry.
pub struct Canvas {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

impl Canvas {
    pub fn empty() -> Self {
        Self {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        }
    }

    pub fn reset(&mut self, width: i32, height: i32, bg: COLORREF) {
        let w = width.max(1);
        let h = height.max(1);
        let len = (w as usize).saturating_mul(h as usize);
        let packed = colorref_to_bgra(bg);
        self.width = w;
        self.height = h;
        if self.pixels.len() == len {
            self.pixels.fill(packed);
        } else {
            self.pixels.clear();
            self.pixels.resize(len, packed);
        }
    }

    pub fn draw_rounded_box(
        &mut self,
        rect: RECT,
        radius: f32,
        fill: COLORREF,
        border: Option<(COLORREF, f32)>,
    ) {
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w <= 0 || h <= 0 {
            return;
        }

        let cx = (rect.left + rect.right) as f32 * 0.5;
        let cy = (rect.top + rect.bottom) as f32 * 0.5;
        let hx = w as f32 * 0.5;
        let hy = h as f32 * 0.5;
        let r = radius.min(hx).min(hy).max(0.0);

        let x0 = (rect.left - 1).max(0);
        let y0 = (rect.top - 1).max(0);
        let x1 = (rect.right + 1).min(self.width);
        let y1 = (rect.bottom + 1).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let fill_rgb = colorref_to_rgb(fill);
        let fill_packed = pack_bgra(fill_rgb.0, fill_rgb.1, fill_rgb.2);
        let stride = self.width as usize;

        if let Some((border_col, border_w)) = border {
            let bw = border_w.max(0.5);
            let border_rgb = colorref_to_rgb(border_col);
            let border_packed = pack_bgra(border_rgb.0, border_rgb.1, border_rgb.2);
            let ihx = (hx - bw).max(0.0);
            let ihy = (hy - bw).max(0.0);
            let ir = (r - bw).max(0.0);

            let corner_inset = r.max(bw + 1.0);
            let edge_inset = bw + 1.0;
            let corner_x0 = (rect.left as f32 + corner_inset).ceil() as i32;
            let corner_x1 = (rect.right as f32 - corner_inset).floor() as i32;
            let mid_x0 = (rect.left as f32 + edge_inset).ceil() as i32;
            let mid_x1 = (rect.right as f32 - edge_inset).floor() as i32;
            let fast_y0 = (rect.top as f32 + edge_inset).ceil() as i32;
            let fast_y1 = (rect.bottom as f32 - edge_inset).floor() as i32;
            let corner_y0 = (rect.top as f32 + corner_inset).ceil() as i32;
            let corner_y1 = (rect.bottom as f32 - corner_inset).floor() as i32;

            for y in y0..y1 {
                let py = (y as f32 + 0.5) - cy;
                let row_off = (y as usize) * stride;
                let (raw_fx0, raw_fx1) = if y >= corner_y0 && y < corner_y1 {
                    (mid_x0, mid_x1)
                } else if y >= fast_y0 && y < fast_y1 {
                    (corner_x0, corner_x1)
                } else {
                    (x1, x1)
                };
                let (fx0, fx1) = if raw_fx0 < raw_fx1 {
                    let a = raw_fx0.clamp(x0, x1);
                    let b = raw_fx1.clamp(a, x1);
                    (a, b)
                } else {
                    (x1, x1)
                };

                let shade_px = |pixels: &mut [u32], x: i32| {
                    let px = (x as f32 + 0.5) - cx;
                    let d_out = sd_rounded_box(px, py, hx, hy, r);
                    let outer_cov = (0.5 - d_out).clamp(0.0, 1.0);
                    if outer_cov <= 0.0 {
                        return;
                    }
                    let d_in = sd_rounded_box(px, py, ihx, ihy, ir);
                    let inner_cov = (0.5 - d_in).clamp(0.0, 1.0);

                    let idx = row_off + x as usize;
                    if inner_cov >= 1.0 {
                        pixels[idx] = fill_packed;
                    } else if outer_cov >= 1.0 && inner_cov <= 0.0 {
                        pixels[idx] = border_packed;
                    } else {
                        let mut dst = if outer_cov >= 1.0 {
                            border_packed
                        } else {
                            blend_bgra(pixels[idx], border_rgb, outer_cov)
                        };
                        if inner_cov > 0.0 {
                            dst = blend_bgra(dst, fill_rgb, inner_cov);
                        }
                        pixels[idx] = dst;
                    }
                };

                for x in x0..fx0 {
                    shade_px(&mut self.pixels, x);
                }
                if fx0 < fx1 {
                    self.pixels[row_off + fx0 as usize..row_off + fx1 as usize].fill(fill_packed);
                }
                for x in fx1..x1 {
                    shade_px(&mut self.pixels, x);
                }
            }
        } else {
            let corner_inset = r.max(1.0);
            let corner_x0 = (rect.left as f32 + corner_inset).ceil() as i32;
            let corner_x1 = (rect.right as f32 - corner_inset).floor() as i32;
            let mid_x0 = (rect.left as f32 + 1.0).ceil() as i32;
            let mid_x1 = (rect.right as f32 - 1.0).floor() as i32;
            let fast_y0 = (rect.top as f32 + 1.0).ceil() as i32;
            let fast_y1 = (rect.bottom as f32 - 1.0).floor() as i32;
            let corner_y0 = (rect.top as f32 + corner_inset).ceil() as i32;
            let corner_y1 = (rect.bottom as f32 - corner_inset).floor() as i32;

            for y in y0..y1 {
                let py = (y as f32 + 0.5) - cy;
                let row_off = (y as usize) * stride;
                let (raw_fx0, raw_fx1) = if y >= corner_y0 && y < corner_y1 {
                    (mid_x0, mid_x1)
                } else if y >= fast_y0 && y < fast_y1 {
                    (corner_x0, corner_x1)
                } else {
                    (x1, x1)
                };
                let (fx0, fx1) = if raw_fx0 < raw_fx1 {
                    let a = raw_fx0.clamp(x0, x1);
                    let b = raw_fx1.clamp(a, x1);
                    (a, b)
                } else {
                    (x1, x1)
                };

                let shade_px = |pixels: &mut [u32], x: i32| {
                    let px = (x as f32 + 0.5) - cx;
                    let d_out = sd_rounded_box(px, py, hx, hy, r);
                    let cov = (0.5 - d_out).clamp(0.0, 1.0);
                    if cov <= 0.0 {
                        return;
                    }
                    let idx = row_off + x as usize;
                    pixels[idx] = if cov >= 1.0 {
                        fill_packed
                    } else {
                        blend_bgra(pixels[idx], fill_rgb, cov)
                    };
                };

                for x in x0..fx0 {
                    shade_px(&mut self.pixels, x);
                }
                if fx0 < fx1 {
                    self.pixels[row_off + fx0 as usize..row_off + fx1 as usize].fill(fill_packed);
                }
                for x in fx1..x1 {
                    shade_px(&mut self.pixels, x);
                }
            }
        }
    }

    pub fn draw_rounded_box_alpha(
        &mut self,
        rect: RECT,
        radius: f32,
        fill: COLORREF,
        alpha: f32,
    ) {
        let alpha = alpha.clamp(0.0, 1.0);
        if alpha <= 0.0 {
            return;
        }
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w <= 0 || h <= 0 {
            return;
        }
        let cx = (rect.left + rect.right) as f32 * 0.5;
        let cy = (rect.top + rect.bottom) as f32 * 0.5;
        let hx = w as f32 * 0.5;
        let hy = h as f32 * 0.5;
        let r = radius.min(hx).min(hy).max(0.0);

        let x0 = (rect.left - 1).max(0);
        let y0 = (rect.top - 1).max(0);
        let x1 = (rect.right + 1).min(self.width);
        let y1 = (rect.bottom + 1).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let fill_rgb = colorref_to_rgb(fill);
        let stride = self.width as usize;
        for y in y0..y1 {
            let py = (y as f32 + 0.5) - cy;
            let row_off = (y as usize) * stride;
            for x in x0..x1 {
                let px = (x as f32 + 0.5) - cx;
                let cov = (0.5 - sd_rounded_box(px, py, hx, hy, r)).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let idx = row_off + x as usize;
                self.pixels[idx] = blend_bgra(self.pixels[idx], fill_rgb, cov * alpha);
            }
        }
    }

    pub fn draw_circle(&mut self, cx: f32, cy: f32, radius: f32, fill: COLORREF) {
        if radius <= 0.0 {
            return;
        }
        let x0 = ((cx - radius - 1.0).floor() as i32).max(0);
        let y0 = ((cy - radius - 1.0).floor() as i32).max(0);
        let x1 = ((cx + radius + 1.0).ceil() as i32).min(self.width);
        let y1 = ((cy + radius + 1.0).ceil() as i32).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let fill_rgb = colorref_to_rgb(fill);
        let fill_packed = pack_bgra(fill_rgb.0, fill_rgb.1, fill_rgb.2);
        let stride = self.width as usize;

        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - cy;
            let dy2 = dy * dy;
            let row_off = (y as usize) * stride;
            for x in x0..x1 {
                let dx = (x as f32 + 0.5) - cx;
                let dist = (dx * dx + dy2).sqrt() - radius;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let idx = row_off + x as usize;
                self.pixels[idx] = if cov >= 1.0 {
                    fill_packed
                } else {
                    blend_bgra(self.pixels[idx], fill_rgb, cov)
                };
            }
        }
    }

    pub fn draw_circle_ring(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        thickness: f32,
        col: COLORREF,
    ) {
        if radius <= 0.0 || thickness <= 0.0 {
            return;
        }
        let half_w = (thickness * 0.5).max(0.45);
        let outer = radius + half_w;
        let x0 = ((cx - outer - 1.0).floor() as i32).max(0);
        let y0 = ((cy - outer - 1.0).floor() as i32).max(0);
        let x1 = ((cx + outer + 1.0).ceil() as i32).min(self.width);
        let y1 = ((cy + outer + 1.0).ceil() as i32).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let rgb = colorref_to_rgb(col);
        let packed = pack_bgra(rgb.0, rgb.1, rgb.2);
        let stride = self.width as usize;

        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - cy;
            let dy2 = dy * dy;
            let row_off = (y as usize) * stride;
            for x in x0..x1 {
                let dx = (x as f32 + 0.5) - cx;
                let dist = ((dx * dx + dy2).sqrt() - radius).abs() - half_w;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let idx = row_off + x as usize;
                self.pixels[idx] = if cov >= 1.0 {
                    packed
                } else {
                    blend_bgra(self.pixels[idx], rgb, cov)
                };
            }
        }
    }

    pub fn draw_arc(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        start_rad: f32,
        sweep_rad: f32,
        thickness: f32,
        col: COLORREF,
    ) {
        if radius <= 0.0 || thickness <= 0.0 || sweep_rad <= 0.0 {
            return;
        }
        let tau = std::f32::consts::TAU;
        if sweep_rad >= tau {
            self.draw_circle_ring(cx, cy, radius, thickness, col);
            return;
        }
        let half_w = (thickness * 0.5).max(0.45);
        let outer = radius + half_w;
        let x0 = ((cx - outer - 1.0).floor() as i32).max(0);
        let y0 = ((cy - outer - 1.0).floor() as i32).max(0);
        let x1 = ((cx + outer + 1.0).ceil() as i32).min(self.width);
        let y1 = ((cy + outer + 1.0).ceil() as i32).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let end_rad = start_rad + sweep_rad;
        let sx = start_rad.cos() * radius;
        let sy = start_rad.sin() * radius;
        let ex = end_rad.cos() * radius;
        let ey = end_rad.sin() * radius;

        let rgb = colorref_to_rgb(col);
        let packed = pack_bgra(rgb.0, rgb.1, rgb.2);
        let stride = self.width as usize;

        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - cy;
            let dy2 = dy * dy;
            let row_off = (y as usize) * stride;
            for x in x0..x1 {
                let dx = (x as f32 + 0.5) - cx;
                let rel = (dy.atan2(dx) - start_rad).rem_euclid(tau);
                let dist = if rel <= sweep_rad {
                    ((dx * dx + dy2).sqrt() - radius).abs() - half_w
                } else {
                    let ds2 = (dx - sx) * (dx - sx) + (dy - sy) * (dy - sy);
                    let de2 = (dx - ex) * (dx - ex) + (dy - ey) * (dy - ey);
                    ds2.min(de2).sqrt() - half_w
                };
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let idx = row_off + x as usize;
                self.pixels[idx] = if cov >= 1.0 {
                    packed
                } else {
                    blend_bgra(self.pixels[idx], rgb, cov)
                };
            }
        }
    }

    pub fn draw_segment(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        thickness: f32,
        col: COLORREF,
    ) {
        let half_w = (thickness * 0.5).max(0.5);
        let pad = half_w + 1.5;
        let bx0 = ((x0.min(x1) - pad).floor() as i32).max(0);
        let by0 = ((y0.min(y1) - pad).floor() as i32).max(0);
        let bx1 = ((x0.max(x1) + pad).ceil() as i32).min(self.width);
        let by1 = ((y0.max(y1) + pad).ceil() as i32).min(self.height);
        if bx0 >= bx1 || by0 >= by1 {
            return;
        }

        let dx = x1 - x0;
        let dy = y1 - y0;
        let len_sq = dx * dx + dy * dy;
        let rgb = colorref_to_rgb(col);
        let packed = pack_bgra(rgb.0, rgb.1, rgb.2);
        let stride = self.width as usize;

        for y in by0..by1 {
            let py = y as f32 + 0.5;
            let row_off = (y as usize) * stride;
            for x in bx0..bx1 {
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
                let idx = row_off + x as usize;
                self.pixels[idx] = if cov >= 1.0 {
                    packed
                } else {
                    blend_bgra(self.pixels[idx], rgb, cov)
                };
            }
        }
    }

    pub fn draw_hline(&mut self, x1: i32, x2: i32, y: i32, col: COLORREF) {
        if y < 0 || y >= self.height {
            return;
        }
        let start = x1.max(0);
        let end = x2.min(self.width);
        if start >= end {
            return;
        }
        let packed = colorref_to_bgra(col);
        let row_off = (y as usize) * (self.width as usize);
        self.pixels[row_off + start as usize..row_off + end as usize].fill(packed);
    }

    pub fn draw_vline(&mut self, x: i32, y1: i32, y2: i32, col: COLORREF) {
        if x < 0 || x >= self.width {
            return;
        }
        let start = y1.max(0);
        let end = y2.min(self.height);
        if start >= end {
            return;
        }
        let packed = colorref_to_bgra(col);
        let stride = self.width as usize;
        let col_x = x as usize;
        for y in start..end {
            self.pixels[(y as usize) * stride + col_x] = packed;
        }
    }

    pub fn fill_rect(&mut self, rect: RECT, col: COLORREF) {
        let x0 = rect.left.max(0);
        let y0 = rect.top.max(0);
        let x1 = rect.right.min(self.width);
        let y1 = rect.bottom.min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let packed = colorref_to_bgra(col);
        let stride = self.width as usize;
        let xs = x0 as usize;
        let xe = x1 as usize;
        for y in y0..y1 {
            let row = (y as usize) * stride;
            self.pixels[row + xs..row + xe].fill(packed);
        }
    }

    pub fn draw_rgba(&mut self, dst_x: i32, dst_y: i32, w: i32, h: i32, rgba: &[u8]) {
        self.draw_rgba_alpha(dst_x, dst_y, w, h, rgba, 1.0);
    }

    pub fn draw_rgba_alpha(
        &mut self,
        dst_x: i32,
        dst_y: i32,
        w: i32,
        h: i32,
        rgba: &[u8],
        opacity: f32,
    ) {
        let opacity = opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 || w <= 0 || h <= 0 || rgba.len() < (w as usize) * (h as usize) * 4 {
            return;
        }
        let sy0 = (-dst_y).max(0).min(h);
        let sy1 = (self.height - dst_y).max(sy0).min(h);
        let sx0 = (-dst_x).max(0).min(w);
        let sx1 = (self.width - dst_x).max(sx0).min(w);
        if sy0 >= sy1 || sx0 >= sx1 {
            return;
        }
        let full_opacity = opacity >= 0.999;
        let stride = self.width as usize;
        let src_w = w as usize;
        for sy in sy0..sy1 {
            let dy = (dst_y + sy) as usize;
            let dst_row = dy * stride;
            let src_row = (sy as usize) * src_w * 4;
            for sx in sx0..sx1 {
                let dx = (dst_x + sx) as usize;
                let si = src_row + (sx as usize) * 4;
                let a = rgba[si + 3];
                if a == 0 {
                    continue;
                }
                let rgb = (rgba[si], rgba[si + 1], rgba[si + 2]);
                let di = dst_row + dx;
                if full_opacity && a == 255 {
                    self.pixels[di] = pack_bgra(rgb.0, rgb.1, rgb.2);
                } else {
                    let alpha = (a as f32 / 255.0) * opacity;
                    self.pixels[di] = blend_bgra(self.pixels[di], rgb, alpha);
                }
            }
        }
    }

    /// Soft diffused outer drop shadow around a rounded rectangle for floating dropdown flyouts.
    pub fn draw_rounded_shadow(
        &mut self,
        rect: RECT,
        radius: f32,
        blur: f32,
        offset_y: f32,
        max_alpha: f32,
    ) {
        let blur = blur.max(1.0);
        let max_alpha = max_alpha.clamp(0.0, 1.0);
        if max_alpha <= 0.0 {
            return;
        }
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w <= 0 || h <= 0 {
            return;
        }
        let cx = (rect.left + rect.right) as f32 * 0.5;
        let cy = (rect.top + rect.bottom) as f32 * 0.5 + offset_y;
        let hx = w as f32 * 0.5;
        let hy = h as f32 * 0.5;
        let r = radius.min(hx).min(hy).max(0.0);

        let x0 = ((rect.left as f32 - blur).floor() as i32).max(0);
        let y0 = ((rect.top as f32 + offset_y - blur).floor() as i32).max(0);
        let x1 = ((rect.right as f32 + blur).ceil() as i32).min(self.width);
        let y1 = ((rect.bottom as f32 + offset_y + blur).ceil() as i32).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let inv_blur = 1.0 / blur;
        let black = (0u8, 0u8, 0u8);
        let stride = self.width as usize;
        for y in y0..y1 {
            let py = (y as f32 + 0.5) - cy;
            let row_off = (y as usize) * stride;
            for x in x0..x1 {
                let px = (x as f32 + 0.5) - cx;
                let d = sd_rounded_box(px, py, hx, hy, r);
                if d >= blur {
                    continue;
                }
                let a = if d <= 0.0 {
                    max_alpha
                } else {
                    let t = (1.0 - d * inv_blur).clamp(0.0, 1.0);
                    t * t * max_alpha
                };
                if a > 0.002 {
                    let idx = row_off + x as usize;
                    self.pixels[idx] = blend_bgra(self.pixels[idx], black, a);
                }
            }
        }
    }

    /// Blends a clipped rectangular region toward `bg` by `alpha` (e.g. dimming disabled module sections).
    pub fn dim_rect(&mut self, rect: RECT, bg: COLORREF, alpha: f32) {
        let alpha = alpha.clamp(0.0, 1.0);
        if alpha <= 0.0 {
            return;
        }
        let x0 = rect.left.max(0);
        let y0 = rect.top.max(0);
        let x1 = rect.right.min(self.width);
        let y1 = rect.bottom.min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let bg_rgb = colorref_to_rgb(bg);
        let stride = self.width as usize;
        for y in y0..y1 {
            let row_off = (y as usize) * stride;
            for x in x0..x1 {
                let idx = row_off + x as usize;
                self.pixels[idx] = blend_bgra(self.pixels[idx], bg_rgb, alpha);
            }
        }
    }

    #[allow(dead_code)]
    pub fn dim_all(&mut self, alpha: f32) {
        let backdrop = (16u8, 16u8, 16u8);
        for px in &mut self.pixels {
            *px = blend_bgra(*px, backdrop, alpha);
        }
    }
}

#[inline]
fn sd_rounded_box(px: f32, py: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = px.abs() - hx + r;
    let qy = py.abs() - hy + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

#[inline]
const fn colorref_to_rgb(c: COLORREF) -> (u8, u8, u8) {
    (
        (c.0 & 0xFF) as u8,
        ((c.0 >> 8) & 0xFF) as u8,
        ((c.0 >> 16) & 0xFF) as u8,
    )
}

#[inline]
const fn pack_bgra(r: u8, g: u8, b: u8) -> u32 {
    (b as u32) | ((g as u32) << 8) | ((r as u32) << 16) | 0xFF00_0000
}

#[inline]
const fn colorref_to_bgra(c: COLORREF) -> u32 {
    let (r, g, b) = colorref_to_rgb(c);
    pack_bgra(r, g, b)
}

/// Gamma-2.0 alpha blend keeps perceived stroke weight uniform across curved edges on opaque
/// surfaces, and falls back to Porter-Duff source-over when compositing onto translucent/transparent pixels.
#[inline]
fn blend_bgra(dst: u32, src_rgb: (u8, u8, u8), alpha: f32) -> u32 {
    if alpha <= 0.0 {
        return dst;
    }
    if alpha >= 1.0 {
        return pack_bgra(src_rgb.0, src_rgb.1, src_rgb.2);
    }
    let da = (dst >> 24) & 0xFF;
    let sr = src_rgb.0 as f32;
    let sg = src_rgb.1 as f32;
    let sb = src_rgb.2 as f32;
    if da == 255 {
        let inv = 1.0 - alpha;
        let db = (dst & 0xFF) as f32;
        let dg = ((dst >> 8) & 0xFF) as f32;
        let dr = ((dst >> 16) & 0xFF) as f32;

        let r = (dr * dr * inv + sr * sr * alpha)
            .sqrt()
            .round()
            .clamp(0.0, 255.0) as u8;
        let g = (dg * dg * inv + sg * sg * alpha)
            .sqrt()
            .round()
            .clamp(0.0, 255.0) as u8;
        let b = (db * db * inv + sb * sb * alpha)
            .sqrt()
            .round()
            .clamp(0.0, 255.0) as u8;
        return pack_bgra(r, g, b);
    }
    if da == 0 {
        let a = (alpha * 255.0).round().clamp(0.0, 255.0) as u32;
        return (a << 24)
            | ((src_rgb.0 as u32) << 16)
            | ((src_rgb.1 as u32) << 8)
            | (src_rgb.2 as u32);
    }
    let da_f = da as f32 / 255.0;
    let inv = 1.0 - alpha;
    let out_a = alpha + da_f * inv;
    if out_a <= 1e-6 {
        return 0;
    }
    let db = (dst & 0xFF) as f32;
    let dg = ((dst >> 8) & 0xFF) as f32;
    let dr = ((dst >> 16) & 0xFF) as f32;
    let r = ((sr * alpha + dr * da_f * inv) / out_a)
        .round()
        .clamp(0.0, 255.0) as u32;
    let g = ((sg * alpha + dg * da_f * inv) / out_a)
        .round()
        .clamp(0.0, 255.0) as u32;
    let b = ((sb * alpha + db * da_f * inv) / out_a)
        .round()
        .clamp(0.0, 255.0) as u32;
    let a = (out_a * 255.0).round().clamp(0.0, 255.0) as u32;
    (a << 24) | (r << 16) | (g << 8) | b
}
