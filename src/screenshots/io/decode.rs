use super::*;

#[inline]
pub(super) fn fit_dimensions_aspect(orig_w: u32, orig_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let sw = orig_w.max(1) as f64;
    let sh = orig_h.max(1) as f64;
    let scale = (max_w.max(1) as f64 / sw)
        .min(max_h.max(1) as f64 / sh)
        .min(1.0);
    let dst_w = ((sw * scale).round() as u32).clamp(1, max_w.max(1));
    let dst_h = ((sh * scale).round() as u32).clamp(1, max_h.max(1));
    (dst_w, dst_h)
}

pub(super) fn fit_viewer_proxy_dimensions(
    orig_w: u32,
    orig_h: u32,
    max_dim: u32,
    max_pixels: usize,
) -> (u32, u32, bool) {
    let max_dim = max_dim.max(1);
    let max_pixels = max_pixels.max(1);
    let orig_px = (orig_w as usize).saturating_mul(orig_h as usize);
    if orig_w <= max_dim && orig_h <= max_dim && orig_px <= max_pixels {
        return (orig_w, orig_h, true);
    }
    let scale_dim = (max_dim as f64 / orig_w as f64).min(max_dim as f64 / orig_h as f64);
    let scale_px = (max_pixels as f64 / (orig_w as f64 * orig_h as f64)).sqrt();
    let scale = scale_dim.min(scale_px).min(1.0);

    let mut dst_w = ((orig_w as f64 * scale).round() as u32)
        .max(1)
        .min(max_dim)
        .min(orig_w);
    let mut dst_h = ((orig_h as f64 * scale).round() as u32)
        .max(1)
        .min(max_dim)
        .min(orig_h);
    while (dst_w as usize).saturating_mul(dst_h as usize) > max_pixels && (dst_w > 1 || dst_h > 1) {
        if dst_w >= dst_h && dst_w > 1 {
            dst_w -= 1;
        } else if dst_h > 1 {
            dst_h -= 1;
        } else {
            dst_w -= 1;
        }
    }
    let is_full = dst_w == orig_w && dst_h == orig_h;
    (dst_w, dst_h, is_full)
}

pub(super) struct CompactPixelSink {
    width: u32,
    height: u32,
    preserve_alpha: bool,
    is_bgra: bool,
    rows_written: u32,
    data: Vec<u8>,
}

impl CompactPixelSink {
    pub(super) fn new(width: u32, height: u32, preserve_alpha: bool) -> Option<Self> {
        let px_count = (width as usize).checked_mul(height as usize)?;
        let len = px_count.checked_mul(3)?;
        let mut data = Vec::new();
        if data.try_reserve_exact(len).is_err() {
            return None;
        }
        data.resize(len, 0);
        Some(Self {
            width,
            height,
            preserve_alpha,
            is_bgra: false,
            rows_written: 0,
            data,
        })
    }

    fn upgrade_to_bgra(&mut self) -> bool {
        if self.is_bgra {
            return true;
        }
        let Some(total_px) = (self.width as usize).checked_mul(self.height as usize) else {
            return false;
        };
        let Some(new_len) = total_px.checked_mul(4) else {
            return false;
        };
        let extra = new_len.saturating_sub(self.data.len());
        if self.data.try_reserve_exact(extra).is_err() {
            return false;
        }
        self.data.resize(new_len, 255);
        let written_px = (self.rows_written as usize).saturating_mul(self.width as usize);
        for i in (0..written_px).rev() {
            let src = i * 3;
            let dst = i * 4;
            let b = self.data[src];
            let g = self.data[src + 1];
            let r = self.data[src + 2];
            self.data[dst] = b;
            self.data[dst + 1] = g;
            self.data[dst + 2] = r;
            self.data[dst + 3] = 255;
        }
        self.is_bgra = true;
        true
    }

    fn push_rgb_row(&mut self, row: &[u8]) -> bool {
        let w = self.width as usize;
        if self.rows_written >= self.height || row.len() < w * 3 {
            return false;
        }
        let row_idx = self.rows_written as usize;
        if !self.is_bgra {
            let off = row_idx * w * 3;
            let dst_row = &mut self.data[off..off + w * 3];
            for (s, d) in row[..w * 3].chunks_exact(3).zip(dst_row.chunks_exact_mut(3)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
            }
        } else {
            let off = row_idx * w * 4;
            let dst_row = &mut self.data[off..off + w * 4];
            for (s, d) in row[..w * 3].chunks_exact(3).zip(dst_row.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        self.rows_written += 1;
        true
    }

    fn push_rgba_row(&mut self, row: &[u8]) -> bool {
        let w = self.width as usize;
        if self.rows_written >= self.height || row.len() < w * 4 {
            return false;
        }
        let src_slice = &row[..w * 4];
        if !self.is_bgra && self.preserve_alpha && src_slice.chunks_exact(4).any(|px| px[3] < 255) {
            if !self.upgrade_to_bgra() {
                return false;
            }
        }
        let row_idx = self.rows_written as usize;
        if !self.is_bgra {
            let off = row_idx * w * 3;
            let dst_row = &mut self.data[off..off + w * 3];
            for (s, d) in src_slice.chunks_exact(4).zip(dst_row.chunks_exact_mut(3)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
            }
        } else {
            let off = row_idx * w * 4;
            let dst_row = &mut self.data[off..off + w * 4];
            for (s, d) in src_slice.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = if self.preserve_alpha { s[3] } else { 255 };
            }
        }
        self.rows_written += 1;
        true
    }

    pub(super) fn push_bgra_row(&mut self, row: &[u8]) -> bool {
        let w = self.width as usize;
        if self.rows_written >= self.height || row.len() < w * 4 {
            return false;
        }
        let src_slice = &row[..w * 4];
        if !self.is_bgra && self.preserve_alpha && src_slice.chunks_exact(4).any(|px| px[3] < 255) {
            if !self.upgrade_to_bgra() {
                return false;
            }
        }
        let row_idx = self.rows_written as usize;
        if !self.is_bgra {
            let off = row_idx * w * 3;
            let dst_row = &mut self.data[off..off + w * 3];
            for (s, d) in src_slice.chunks_exact(4).zip(dst_row.chunks_exact_mut(3)) {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
            }
        } else {
            let off = row_idx * w * 4;
            let dst_row = &mut self.data[off..off + w * 4];
            dst_row.copy_from_slice(src_slice);
            if !self.preserve_alpha {
                for d in dst_row.chunks_exact_mut(4) {
                    d[3] = 255;
                }
            }
        }
        self.rows_written += 1;
        true
    }

    fn push_gray_row(&mut self, row: &[u8]) -> bool {
        let w = self.width as usize;
        if self.rows_written >= self.height || row.len() < w {
            return false;
        }
        let row_idx = self.rows_written as usize;
        if !self.is_bgra {
            let off = row_idx * w * 3;
            let dst_row = &mut self.data[off..off + w * 3];
            for (&g, d) in row[..w].iter().zip(dst_row.chunks_exact_mut(3)) {
                d[0] = g;
                d[1] = g;
                d[2] = g;
            }
        } else {
            let off = row_idx * w * 4;
            let dst_row = &mut self.data[off..off + w * 4];
            for (&g, d) in row[..w].iter().zip(dst_row.chunks_exact_mut(4)) {
                d[0] = g;
                d[1] = g;
                d[2] = g;
                d[3] = 255;
            }
        }
        self.rows_written += 1;
        true
    }

    fn push_ga_row(&mut self, row: &[u8]) -> bool {
        let w = self.width as usize;
        if self.rows_written >= self.height || row.len() < w * 2 {
            return false;
        }
        let src_slice = &row[..w * 2];
        if !self.is_bgra && self.preserve_alpha && src_slice.chunks_exact(2).any(|px| px[1] < 255) {
            if !self.upgrade_to_bgra() {
                return false;
            }
        }
        let row_idx = self.rows_written as usize;
        if !self.is_bgra {
            let off = row_idx * w * 3;
            let dst_row = &mut self.data[off..off + w * 3];
            for (s, d) in src_slice.chunks_exact(2).zip(dst_row.chunks_exact_mut(3)) {
                d[0] = s[0];
                d[1] = s[0];
                d[2] = s[0];
            }
        } else {
            let off = row_idx * w * 4;
            let dst_row = &mut self.data[off..off + w * 4];
            for (s, d) in src_slice.chunks_exact(2).zip(dst_row.chunks_exact_mut(4)) {
                d[0] = s[0];
                d[1] = s[0];
                d[2] = s[0];
                d[3] = if self.preserve_alpha { s[1] } else { 255 };
            }
        }
        self.rows_written += 1;
        true
    }

    pub(super) fn finish(self) -> Option<PixelSurface> {
        if self.rows_written != self.height {
            return None;
        }
        let pixels = if self.is_bgra {
            PixelBuffer::Bgra32(self.data)
        } else {
            PixelBuffer::Bgr24(self.data)
        };
        Some(PixelSurface {
            width: self.width,
            height: self.height,
            pixels,
        })
    }
}

/// Streaming box/area downscaler using only a single output-width accumulator (~80 KB for 2560px)
/// instead of allocating a 59–133 MB full-resolution staging bitmap.
pub(super) struct StreamingDownscaler {
    orig_w: u32,
    orig_h: u32,
    dst_w: u32,
    dst_h: u32,
    preserve_alpha: bool,
    cur_row: u32,
    x_bucket: Vec<u16>,
    acc_b: Vec<u64>,
    acc_g: Vec<u64>,
    acc_r: Vec<u64>,
    acc_a: Vec<u64>,
    acc_cnt: Vec<u64>,
    row_scratch: Vec<u8>,
    dst: CompactPixelSink,
}

impl StreamingDownscaler {
    fn new(orig_w: u32, orig_h: u32, dst_w: u32, dst_h: u32, preserve_alpha: bool) -> Option<Self> {
        if dst_w == 0 || dst_h == 0 || dst_w > orig_w || dst_h > orig_h {
            return None;
        }
        let dw = dst_w as usize;
        let ow = orig_w as usize;
        let dst = CompactPixelSink::new(dst_w, dst_h, preserve_alpha)?;
        let mut x_bucket = Vec::with_capacity(ow);
        for sx in 0..ow {
            x_bucket.push(((sx * dw) / ow) as u16);
        }
        Some(Self {
            orig_w,
            orig_h,
            dst_w,
            dst_h,
            preserve_alpha,
            cur_row: 0,
            x_bucket,
            acc_b: vec![0; dw],
            acc_g: vec![0; dw],
            acc_r: vec![0; dw],
            acc_a: vec![0; dw],
            acc_cnt: vec![0; dw],
            row_scratch: vec![0; dw * 4],
            dst,
        })
    }

    fn flush_if_row_end(&mut self) -> bool {
        let sy = self.cur_row as usize;
        let dy = (sy * self.dst_h as usize) / self.orig_h as usize;
        self.cur_row += 1;
        let next_dy = if self.cur_row < self.orig_h {
            (self.cur_row as usize * self.dst_h as usize) / self.orig_h as usize
        } else {
            self.dst_h as usize
        };
        if next_dy <= dy {
            return true;
        }

        let dw = self.dst_w as usize;
        for dx in 0..dw {
            let cnt = self.acc_cnt[dx];
            let sum_a = self.acc_a[dx];
            let off = dx * 4;
            if cnt == 0 {
                self.row_scratch[off] = 0;
                self.row_scratch[off + 1] = 0;
                self.row_scratch[off + 2] = 0;
                self.row_scratch[off + 3] = if self.preserve_alpha { 0 } else { 255 };
            } else if !self.preserve_alpha {
                let half = cnt >> 1;
                self.row_scratch[off] = ((self.acc_b[dx] + half) / cnt).min(255) as u8;
                self.row_scratch[off + 1] = ((self.acc_g[dx] + half) / cnt).min(255) as u8;
                self.row_scratch[off + 2] = ((self.acc_r[dx] + half) / cnt).min(255) as u8;
                self.row_scratch[off + 3] = 255;
            } else if sum_a == 0 {
                self.row_scratch[off] = 0;
                self.row_scratch[off + 1] = 0;
                self.row_scratch[off + 2] = 0;
                self.row_scratch[off + 3] = 0;
            } else {
                let half_a = sum_a >> 1;
                self.row_scratch[off] = ((self.acc_b[dx] + half_a) / sum_a).min(255) as u8;
                self.row_scratch[off + 1] = ((self.acc_g[dx] + half_a) / sum_a).min(255) as u8;
                self.row_scratch[off + 2] = ((self.acc_r[dx] + half_a) / sum_a).min(255) as u8;
                self.row_scratch[off + 3] = ((sum_a + (cnt >> 1)) / cnt).min(255) as u8;
            }
        }
        self.acc_b.fill(0);
        self.acc_g.fill(0);
        self.acc_r.fill(0);
        self.acc_a.fill(0);
        self.acc_cnt.fill(0);
        self.dst.push_bgra_row(&self.row_scratch[..dw * 4])
    }

    fn push_rgb_row(&mut self, row: &[u8]) -> bool {
        let ow = self.orig_w as usize;
        if self.cur_row >= self.orig_h || row.len() < ow * 3 {
            return false;
        }
        if !self.preserve_alpha {
            for (&dx_u16, s) in self.x_bucket.iter().zip(row[..ow * 3].chunks_exact(3)) {
                let dx = dx_u16 as usize;
                self.acc_b[dx] += s[2] as u64;
                self.acc_g[dx] += s[1] as u64;
                self.acc_r[dx] += s[0] as u64;
                self.acc_cnt[dx] += 1;
            }
        } else {
            for (&dx_u16, s) in self.x_bucket.iter().zip(row[..ow * 3].chunks_exact(3)) {
                let dx = dx_u16 as usize;
                self.acc_b[dx] += s[2] as u64 * 255;
                self.acc_g[dx] += s[1] as u64 * 255;
                self.acc_r[dx] += s[0] as u64 * 255;
                self.acc_a[dx] += 255;
                self.acc_cnt[dx] += 1;
            }
        }
        self.flush_if_row_end()
    }

    fn push_rgba_row(&mut self, row: &[u8]) -> bool {
        let ow = self.orig_w as usize;
        if self.cur_row >= self.orig_h || row.len() < ow * 4 {
            return false;
        }
        if !self.preserve_alpha {
            for (&dx_u16, s) in self.x_bucket.iter().zip(row[..ow * 4].chunks_exact(4)) {
                let dx = dx_u16 as usize;
                self.acc_b[dx] += s[2] as u64;
                self.acc_g[dx] += s[1] as u64;
                self.acc_r[dx] += s[0] as u64;
                self.acc_cnt[dx] += 1;
            }
        } else {
            for (&dx_u16, s) in self.x_bucket.iter().zip(row[..ow * 4].chunks_exact(4)) {
                let dx = dx_u16 as usize;
                let a = s[3] as u64;
                self.acc_b[dx] += s[2] as u64 * a;
                self.acc_g[dx] += s[1] as u64 * a;
                self.acc_r[dx] += s[0] as u64 * a;
                self.acc_a[dx] += a;
                self.acc_cnt[dx] += 1;
            }
        }
        self.flush_if_row_end()
    }

    fn push_bgra_row(&mut self, row: &[u8]) -> bool {
        let ow = self.orig_w as usize;
        if self.cur_row >= self.orig_h || row.len() < ow * 4 {
            return false;
        }
        if !self.preserve_alpha {
            for (&dx_u16, s) in self.x_bucket.iter().zip(row[..ow * 4].chunks_exact(4)) {
                let dx = dx_u16 as usize;
                self.acc_b[dx] += s[0] as u64;
                self.acc_g[dx] += s[1] as u64;
                self.acc_r[dx] += s[2] as u64;
                self.acc_cnt[dx] += 1;
            }
        } else {
            for (&dx_u16, s) in self.x_bucket.iter().zip(row[..ow * 4].chunks_exact(4)) {
                let dx = dx_u16 as usize;
                let a = s[3] as u64;
                self.acc_b[dx] += s[0] as u64 * a;
                self.acc_g[dx] += s[1] as u64 * a;
                self.acc_r[dx] += s[2] as u64 * a;
                self.acc_a[dx] += a;
                self.acc_cnt[dx] += 1;
            }
        }
        self.flush_if_row_end()
    }

    fn push_gray_row(&mut self, row: &[u8]) -> bool {
        let ow = self.orig_w as usize;
        if self.cur_row >= self.orig_h || row.len() < ow {
            return false;
        }
        if !self.preserve_alpha {
            for (&dx_u16, &g) in self.x_bucket.iter().zip(row[..ow].iter()) {
                let dx = dx_u16 as usize;
                let gv = g as u64;
                self.acc_b[dx] += gv;
                self.acc_g[dx] += gv;
                self.acc_r[dx] += gv;
                self.acc_cnt[dx] += 1;
            }
        } else {
            for (&dx_u16, &g) in self.x_bucket.iter().zip(row[..ow].iter()) {
                let dx = dx_u16 as usize;
                let gv = g as u64 * 255;
                self.acc_b[dx] += gv;
                self.acc_g[dx] += gv;
                self.acc_r[dx] += gv;
                self.acc_a[dx] += 255;
                self.acc_cnt[dx] += 1;
            }
        }
        self.flush_if_row_end()
    }

    fn push_ga_row(&mut self, row: &[u8]) -> bool {
        let ow = self.orig_w as usize;
        if self.cur_row >= self.orig_h || row.len() < ow * 2 {
            return false;
        }
        if !self.preserve_alpha {
            for (&dx_u16, s) in self.x_bucket.iter().zip(row[..ow * 2].chunks_exact(2)) {
                let dx = dx_u16 as usize;
                let gv = s[0] as u64;
                self.acc_b[dx] += gv;
                self.acc_g[dx] += gv;
                self.acc_r[dx] += gv;
                self.acc_cnt[dx] += 1;
            }
        } else {
            for (&dx_u16, s) in self.x_bucket.iter().zip(row[..ow * 2].chunks_exact(2)) {
                let dx = dx_u16 as usize;
                let a = s[1] as u64;
                let gv = s[0] as u64 * a;
                self.acc_b[dx] += gv;
                self.acc_g[dx] += gv;
                self.acc_r[dx] += gv;
                self.acc_a[dx] += a;
                self.acc_cnt[dx] += 1;
            }
        }
        self.flush_if_row_end()
    }

    fn finish(self) -> Option<PixelSurface> {
        if self.cur_row != self.orig_h {
            return None;
        }
        self.dst.finish()
    }
}

pub(super) enum StreamingRowSink {
    Direct(CompactPixelSink),
    Downscale(StreamingDownscaler),
}

impl StreamingRowSink {
    pub(super) fn new(orig_w: u32, orig_h: u32, target: DecodeTarget) -> Option<(Self, bool)> {
        let preserve_alpha = target.preserve_alpha();
        let (dst_w, dst_h, is_full_res) = target.resolve_dims(orig_w, orig_h);
        if dst_w == orig_w && dst_h == orig_h {
            let sink = CompactPixelSink::new(orig_w, orig_h, preserve_alpha)?;
            Some((Self::Direct(sink), true))
        } else {
            let ds = StreamingDownscaler::new(orig_w, orig_h, dst_w, dst_h, preserve_alpha)?;
            Some((Self::Downscale(ds), is_full_res))
        }
    }

    fn push_rgb_row(&mut self, row: &[u8]) -> bool {
        match self {
            Self::Direct(s) => s.push_rgb_row(row),
            Self::Downscale(d) => d.push_rgb_row(row),
        }
    }

    fn push_rgba_row(&mut self, row: &[u8]) -> bool {
        match self {
            Self::Direct(s) => s.push_rgba_row(row),
            Self::Downscale(d) => d.push_rgba_row(row),
        }
    }

    pub(super) fn push_bgra_row(&mut self, row: &[u8]) -> bool {
        match self {
            Self::Direct(s) => s.push_bgra_row(row),
            Self::Downscale(d) => d.push_bgra_row(row),
        }
    }

    fn push_gray_row(&mut self, row: &[u8]) -> bool {
        match self {
            Self::Direct(s) => s.push_gray_row(row),
            Self::Downscale(d) => d.push_gray_row(row),
        }
    }

    fn push_ga_row(&mut self, row: &[u8]) -> bool {
        match self {
            Self::Direct(s) => s.push_ga_row(row),
            Self::Downscale(d) => d.push_ga_row(row),
        }
    }

    pub(super) fn finish(self) -> Option<PixelSurface> {
        match self {
            Self::Direct(s) => s.finish(),
            Self::Downscale(d) => d.finish(),
        }
    }
}

/// Decodes a local screenshot file (`.png`, `.webp`, `.jpg`/`.jpeg`) into a compact `Bgr24` `PixelSurface`.
pub(crate) fn load_screenshot_surface(path: &Path) -> Option<PixelSurface> {
    load_surface_inner(path, false, DecodeTarget::Full { preserve_alpha: false })
        .map(|loaded| loaded.surface)
}

/// Streams a local screenshot file directly into a small packed `0xFFRRGGBB` thumbnail without
/// ever allocating the full-resolution image buffer in memory.
pub(crate) fn load_screenshot_thumbnail(
    path: &Path,
    max_w: u32,
    max_h: u32,
) -> Option<(u32, u32, Vec<u32>)> {
    if max_w == 0 || max_h == 0 {
        return None;
    }
    let loaded = load_surface_inner(
        path,
        false,
        DecodeTarget::FitBox {
            max_w,
            max_h,
            preserve_alpha: false,
        },
    )?;
    let w = loaded.surface.width;
    let h = loaded.surface.height;
    let px_count = (w as usize).checked_mul(h as usize)?;
    let mut out = Vec::with_capacity(px_count);
    match &loaded.surface.pixels {
        PixelBuffer::Bgr24(data) => {
            for px in data.chunks_exact(3) {
                out.push(
                    0xFF00_0000
                        | ((px[2] as u32) << 16)
                        | ((px[1] as u32) << 8)
                        | (px[0] as u32),
                );
            }
        }
        PixelBuffer::Bgra32(data) => {
            for px in data.chunks_exact(4) {
                out.push(
                    0xFF00_0000
                        | ((px[2] as u32) << 16)
                        | ((px[1] as u32) << 8)
                        | (px[0] as u32),
                );
            }
        }
    }
    if out.len() != px_count {
        return None;
    }
    Some((w, h, out))
}

/// Decodes any supported viewer image file directly into a screen-bounded display proxy
/// (`<= max_dim` and `<= max_pixels`), eliminating 5K/8K full-resolution allocations on open.
pub(crate) fn load_viewer_image_proxy(
    path: &Path,
    max_dim: u32,
    max_pixels: usize,
) -> Option<ViewerLoadedImage> {
    load_surface_inner(
        path,
        true,
        DecodeTarget::FitLimits {
            max_dim,
            max_pixels,
            preserve_alpha: true,
        },
    )
}

/// Decodes any supported viewer image file at native 1:1 resolution into compact `PixelSurface`
/// (loaded lazily only when zooming past the proxy or copying full resolution).
pub(crate) fn load_viewer_image_full(path: &Path) -> Option<PixelSurface> {
    load_surface_inner(path, true, DecodeTarget::Full { preserve_alpha: true })
        .map(|loaded| loaded.surface)
}

/// Decodes any supported image file at native 1:1 resolution with full alpha preserved
/// for the standalone Image Editor module.
pub(crate) fn load_editor_surface(path: &Path) -> Option<PixelSurface> {
    load_viewer_image_full(path)
}

pub(super) fn load_surface_inner(
    path: &Path,
    allow_all_viewer_exts: bool,
    target: DecodeTarget,
) -> Option<ViewerLoadedImage> {
    let verify_res = if allow_all_viewer_exts {
        verify_safe_image_file(path)
    } else {
        verify_safe_screenshot_file(path)
    };
    if verify_res.is_err() {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_DECODE_FILE_BYTES {
        return None;
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "png" => decode_png_file(path, target)
            .or_else(|| decode_with_gdiplus_surface(path, target)),
        "webp" => decode_webp_file(path, target),
        "jpg" | "jpeg" | "jfif" => {
            let opaque_target = match target {
                DecodeTarget::Full { .. } => DecodeTarget::Full {
                    preserve_alpha: false,
                },
                DecodeTarget::FitLimits {
                    max_dim,
                    max_pixels,
                    ..
                } => DecodeTarget::FitLimits {
                    max_dim,
                    max_pixels,
                    preserve_alpha: false,
                },
                DecodeTarget::FitBox { max_w, max_h, .. } => DecodeTarget::FitBox {
                    max_w,
                    max_h,
                    preserve_alpha: false,
                },
            };
            decode_with_wic_surface(path, opaque_target)
                .or_else(|| decode_with_gdiplus_surface(path, opaque_target))
        }
        "bmp" | "dib" | "gif" | "tif" | "tiff" | "ico" if allow_all_viewer_exts => {
            decode_with_gdiplus_surface(path, target)
                .or_else(|| decode_with_wic_surface(path, target))
        }
        "avif" | "jxl" | "heic" | "heif" if allow_all_viewer_exts => {
            decode_with_wic_surface(path, target)
        }
        _ => None,
    }
}

pub(super) fn decode_png_file(path: &Path, target: DecodeTarget) -> Option<ViewerLoadedImage> {
    let file = File::open(path).ok()?;
    let reader = BufReader::with_capacity(64 * 1024, file);
    decode_png_reader(reader, target)
}

pub(super) fn decode_png_reader<R: std::io::Read>(read: R, target: DecodeTarget) -> Option<ViewerLoadedImage> {
    let mut decoder = png::Decoder::new(read);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;

    let (orig_width, orig_height, interlaced) = {
        let info = reader.info();
        (info.width, info.height, info.interlaced)
    };
    if orig_width == 0
        || orig_height == 0
        || orig_width > MAX_DECODE_DIMENSION
        || orig_height > MAX_DECODE_DIMENSION
    {
        return None;
    }
    let header_pixels = (orig_width as usize).checked_mul(orig_height as usize)?;
    if header_pixels == 0 || header_pixels > MAX_DECODE_PIXELS {
        return None;
    }

    let (color_type, bit_depth) = reader.output_color_type();
    if bit_depth != png::BitDepth::Eight {
        return None;
    }
    let src_bpp = match color_type {
        png::ColorType::Rgb => 3usize,
        png::ColorType::Rgba => 4usize,
        png::ColorType::Grayscale => 1usize,
        png::ColorType::GrayscaleAlpha => 2usize,
        png::ColorType::Indexed => return None,
    };

    let (mut sink, is_full_res) = StreamingRowSink::new(orig_width, orig_height, target)?;

    if !interlaced {
        let expected_row = (orig_width as usize).checked_mul(src_bpp)?;
        for _ in 0..orig_height {
            let row = reader.next_row().ok()??;
            let data = row.data();
            if data.len() < expected_row {
                return None;
            }
            let ok = match color_type {
                png::ColorType::Rgb => sink.push_rgb_row(data),
                png::ColorType::Rgba => sink.push_rgba_row(data),
                png::ColorType::Grayscale => sink.push_gray_row(data),
                png::ColorType::GrayscaleAlpha => sink.push_ga_row(data),
                png::ColorType::Indexed => false,
            };
            if !ok {
                return None;
            }
        }
    } else {
        let buf_size = reader.output_buffer_size();
        if buf_size == 0 || buf_size > MAX_DECODE_PIXELS.saturating_mul(4) {
            return None;
        }
        let mut raw = vec![0u8; buf_size];
        let frame_info = reader.next_frame(&mut raw).ok()?;
        let w = frame_info.width;
        let h = frame_info.height;
        if w != orig_width || h != orig_height {
            return None;
        }
        let row_bytes = (w as usize).checked_mul(src_bpp)?;
        let needed = row_bytes.checked_mul(h as usize)?;
        if frame_info.buffer_size() < needed || raw.len() < needed {
            return None;
        }
        for y in 0..(h as usize) {
            let row = &raw[y * row_bytes..(y + 1) * row_bytes];
            let ok = match frame_info.color_type {
                png::ColorType::Rgb => sink.push_rgb_row(row),
                png::ColorType::Rgba => sink.push_rgba_row(row),
                png::ColorType::Grayscale => sink.push_gray_row(row),
                png::ColorType::GrayscaleAlpha => sink.push_ga_row(row),
                png::ColorType::Indexed => false,
            };
            if !ok {
                return None;
            }
        }
        drop(raw);
    }

    let surface = sink.finish()?;
    Some(ViewerLoadedImage {
        orig_width,
        orig_height,
        surface,
        is_full_res,
    })
}

/// Parses canvas `(width, height)` from a RIFF/WEBP header (`VP8X`, `VP8 `, `VP8L`)
/// without allocating or decompressing pixel data.
pub(super) fn parse_webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 20 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8X" => {
            if bytes.len() < 30 {
                return None;
            }
            let w = 1u32
                + (bytes[24] as u32
                    | ((bytes[25] as u32) << 8)
                    | ((bytes[26] as u32) << 16));
            let h = 1u32
                + (bytes[27] as u32
                    | ((bytes[28] as u32) << 8)
                    | ((bytes[29] as u32) << 16));
            Some((w, h))
        }
        b"VP8 " => {
            if bytes.len() < 30 || bytes[23] != 0x9D || bytes[24] != 0x01 || bytes[25] != 0x2A {
                return None;
            }
            let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
            let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
            Some((w, h))
        }
        b"VP8L" => {
            if bytes.len() < 25 || bytes[20] != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            Some((w, h))
        }
        _ => None,
    }
}

pub(super) fn decode_webp_file(path: &Path, target: DecodeTarget) -> Option<ViewerLoadedImage> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_DECODE_FILE_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let (hdr_w, hdr_h) = parse_webp_dimensions(&bytes)?;
    if hdr_w == 0
        || hdr_h == 0
        || hdr_w > MAX_DECODE_DIMENSION
        || hdr_h > MAX_DECODE_DIMENSION
    {
        return None;
    }
    let hdr_pixels = (hdr_w as usize).checked_mul(hdr_h as usize)?;
    if hdr_pixels == 0 || hdr_pixels > MAX_DECODE_PIXELS {
        return None;
    }

    let exif_orient = extract_exif_orientation_from_bytes("webp", &bytes);
    let decoded = webp::Decoder::new(&bytes).decode()?;
    drop(bytes);

    let w = decoded.width();
    let h = decoded.height();
    if w == 0 || h == 0 || w > MAX_DECODE_DIMENSION || h > MAX_DECODE_DIMENSION {
        return None;
    }
    let pixel_count = (w as usize).checked_mul(h as usize)?;
    if pixel_count == 0 || pixel_count > MAX_DECODE_PIXELS {
        return None;
    }

    let is_alpha = decoded.is_alpha();
    let src_bpp = if is_alpha { 4usize } else { 3usize };
    let row_bytes = (w as usize).checked_mul(src_bpp)?;
    let needed = row_bytes.checked_mul(h as usize)?;
    let src = &*decoded;
    if src.len() < needed {
        return None;
    }

    let (mut sink, is_full_res) = StreamingRowSink::new(w, h, target)?;
    for y in 0..(h as usize) {
        let row = &src[y * row_bytes..(y + 1) * row_bytes];
        let ok = if is_alpha {
            sink.push_rgba_row(row)
        } else {
            sink.push_rgb_row(row)
        };
        if !ok {
            return None;
        }
    }
    drop(decoded);

    let mut surface = sink.finish()?;
    let (final_w, final_h) = if (2..=8).contains(&exif_orient) {
        surface = apply_exif_orientation_to_surface(surface, exif_orient);
        if matches!(exif_orient, 5..=8) {
            (h, w)
        } else {
            (w, h)
        }
    } else {
        (w, h)
    };
    Some(ViewerLoadedImage {
        orig_width: final_w,
        orig_height: final_h,
        surface,
        is_full_res,
    })
}

/// Applies the EXIF Orientation tag (`0x0112`) if present on a GDI+ image (JPEG/TIFF camera photos).
#[cfg(windows)]
pub(super) unsafe fn apply_gdiplus_exif_orientation(bitmap: *mut c_void) {
    let mut prop_size: u32 = 0;
    if GdipGetPropertyItemSize(bitmap, GP_PROPERTY_TAG_ORIENTATION, &mut prop_size) != 0 {
        return;
    }
    let min_size = size_of::<GpPropertyItem>();
    if (prop_size as usize) < min_size || prop_size > 4096 {
        return;
    }
    let word_count = (prop_size as usize).div_ceil(size_of::<usize>());
    let mut buf = vec![0usize; word_count];
    if GdipGetPropertyItem(
        bitmap,
        GP_PROPERTY_TAG_ORIENTATION,
        prop_size,
        buf.as_mut_ptr().cast::<c_void>(),
    ) != 0
    {
        return;
    }
    let item = &*(buf.as_ptr().cast::<GpPropertyItem>());
    if item.id != GP_PROPERTY_TAG_ORIENTATION
        || item.prop_type != GP_PROPERTY_TAG_TYPE_SHORT
        || item.length < 2
        || item.value.is_null()
    {
        return;
    }
    let buf_start = buf.as_ptr() as usize;
    let buf_end = buf_start.saturating_add(word_count * size_of::<usize>());
    let val_addr = item.value as usize;
    if val_addr < buf_start || val_addr.saturating_add(2) > buf_end {
        return;
    }
    let orientation = std::ptr::read_unaligned(item.value as *const u16);
    // GDI+ RotateFlipType enum values (rotate first, then flip):
    // 1=Rot90, 2=Rot180, 3=Rot270, 4=FlipX, 5=Rot90FlipX, 6=Rot180FlipX, 7=Rot270FlipX
    let rf_type = match orientation {
        2 => 4, // Mirror horizontal
        3 => 2, // Rotate 180°
        4 => 6, // Mirror vertical (Rot180 + FlipX)
        5 => 5, // Transpose (Rot90 + FlipX)
        6 => 1, // Rotate 90° CW
        7 => 7, // Transverse (Rot270 + FlipX)
        8 => 3, // Rotate 270° CW (90° CCW)
        _ => return,
    };
    let _ = GdipImageRotateFlip(bitmap, rf_type);
}

/// Decodes JPEG/BMP/PNG/GIF/TIFF/ICO via native Windows `gdiplus.dll` flat C API in compact
/// 64-row bands (`GdipBitmapLockBits`), avoiding full-frame 59–133 MB GDI+ staging buffers.
#[cfg(windows)]
pub(super) fn decode_with_gdiplus_surface(path: &Path, target: DecodeTarget) -> Option<ViewerLoadedImage> {
    const BAND_ROWS: u32 = 64;
    let wide = to_wide(&path.to_string_lossy());
    unsafe {
        let _gp_guard = GdiplusSessionGuard::acquire()?;

        let mut bitmap: *mut c_void = std::ptr::null_mut();
        if GdipCreateBitmapFromFile(wide.as_ptr(), &mut bitmap) != 0 || bitmap.is_null() {
            return None;
        }

        struct BitmapGuard(*mut c_void);
        impl Drop for BitmapGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        let _ = GdipDisposeImage(self.0);
                    }
                }
            }
        }
        let _bmp_guard = BitmapGuard(bitmap);

        // Validate dimensions BEFORE EXIF rotation (which forces GDI+ to decode the full frame).
        let mut width = 0u32;
        let mut height = 0u32;
        if GdipGetImageWidth(bitmap, &mut width) != 0
            || GdipGetImageHeight(bitmap, &mut height) != 0
            || width == 0
            || height == 0
            || width > MAX_DECODE_DIMENSION
            || height > MAX_DECODE_DIMENSION
        {
            return None;
        }
        let pre_pixels = (width as usize).checked_mul(height as usize)?;
        if pre_pixels == 0 || pre_pixels > MAX_DECODE_PIXELS {
            return None;
        }

        apply_gdiplus_exif_orientation(bitmap);

        if GdipGetImageWidth(bitmap, &mut width) != 0
            || GdipGetImageHeight(bitmap, &mut height) != 0
            || width == 0
            || height == 0
            || width > MAX_DECODE_DIMENSION
            || height > MAX_DECODE_DIMENSION
        {
            return None;
        }
        let pixel_count = (width as usize).checked_mul(height as usize)?;
        if pixel_count == 0 || pixel_count > MAX_DECODE_PIXELS {
            return None;
        }

        let (mut sink, is_full_res) = StreamingRowSink::new(width, height, target)?;
        let row_bytes = (width as usize).checked_mul(4)?;

        let mut y_start = 0u32;
        while y_start < height {
            let band_h = BAND_ROWS.min(height - y_start);
            let lock_rect = GpRect {
                x: 0,
                y: y_start as i32,
                width: width as i32,
                height: band_h as i32,
            };
            let mut bmp_data = GpBitmapData::default();
            if GdipBitmapLockBits(
                bitmap,
                &lock_rect,
                GP_IMAGE_LOCK_MODE_READ,
                GP_PIXEL_FORMAT_32BPP_ARGB,
                &mut bmp_data,
            ) != 0
            {
                return None;
            }
            if bmp_data.scan0.is_null() {
                let _ = GdipBitmapUnlockBits(bitmap, &mut bmp_data);
                return None;
            }

            let stride = bmp_data.stride;
            let base_ptr = bmp_data.scan0 as *const u8;
            let mut band_ok = stride.unsigned_abs() as usize >= row_bytes;
            if band_ok {
                for by in 0..(band_h as usize) {
                    let row_ptr = if stride >= 0 {
                        base_ptr.add(by * (stride as usize))
                    } else {
                        base_ptr.sub(by * (stride.unsigned_abs() as usize))
                    };
                    let src_row = std::slice::from_raw_parts(row_ptr, row_bytes);
                    if !sink.push_bgra_row(src_row) {
                        band_ok = false;
                        break;
                    }
                }
            }
            let _ = GdipBitmapUnlockBits(bitmap, &mut bmp_data);
            if !band_ok {
                return None;
            }
            y_start += band_h;
        }

        let surface = sink.finish()?;
        Some(ViewerLoadedImage {
            orig_width: width,
            orig_height: height,
            surface,
            is_full_res,
        })
    }
}

#[cfg(not(windows))]
pub(super) fn decode_with_gdiplus_surface(_path: &Path, _target: DecodeTarget) -> Option<ViewerLoadedImage> {
    None
}

/// Fast aspect-preserving box/area downscaler converting a top-down BGRA `CapturedFrame`
/// into packed `0xFFRRGGBB` `u32` pixels suitable for `Canvas` previews.
pub(crate) fn downscale_bgra_aspect_fit(
    src: &CapturedFrame,
    max_w: u32,
    max_h: u32,
) -> Option<(u32, u32, Vec<u32>)> {
    if !src.is_valid() || max_w == 0 || max_h == 0 {
        return None;
    }
    let (dst_w, dst_h) = fit_dimensions_aspect(src.width, src.height, max_w, max_h);

    let mut out = vec![0u32; (dst_w as usize).checked_mul(dst_h as usize)?];
    let src_w = src.width as usize;
    let src_h = src.height as usize;

    for dy in 0..(dst_h as usize) {
        let sy0 = (dy * src_h) / (dst_h as usize);
        let sy1 = (((dy + 1) * src_h) / (dst_h as usize)).max(sy0 + 1).min(src_h);
        let y_step = ((sy1 - sy0) / 4).max(1);
        for dx in 0..(dst_w as usize) {
            let sx0 = (dx * src_w) / (dst_w as usize);
            let sx1 = (((dx + 1) * src_w) / (dst_w as usize)).max(sx0 + 1).min(src_w);
            let x_step = ((sx1 - sx0) / 4).max(1);

            let mut sum_b = 0u64;
            let mut sum_g = 0u64;
            let mut sum_r = 0u64;
            let mut count = 0u64;

            let mut sy = sy0;
            while sy < sy1 {
                let row_off = sy * src_w * 4;
                let mut sx = sx0;
                while sx < sx1 {
                    let off = row_off + sx * 4;
                    sum_b += src.bgra[off] as u64;
                    sum_g += src.bgra[off + 1] as u64;
                    sum_r += src.bgra[off + 2] as u64;
                    count += 1;
                    sx += x_step;
                }
                sy += y_step;
            }

            if count > 0 {
                let r = (sum_r / count) as u32;
                let g = (sum_g / count) as u32;
                let b = (sum_b / count) as u32;
                out[dy * (dst_w as usize) + dx] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
        }
    }

    Some((dst_w, dst_h, out))
}

