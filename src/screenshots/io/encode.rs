use super::*;

const PALETTE_TABLE_LEN: usize = 512;
const PALETTE_TABLE_MASK: usize = PALETTE_TABLE_LEN - 1;

struct PngPalette {
    /// Packed `0x00RRGGBB` keys, or `u32::MAX` for empty slots (at most 256 occupied of 512).
    keys: [u32; PALETTE_TABLE_LEN],
    /// Palette index (`0..=255`) corresponding to each occupied slot in `keys`.
    vals: [u8; PALETTE_TABLE_LEN],
    /// Flat RGB palette bytes (`len == color_count * 3`).
    rgb: Vec<u8>,
}

impl PngPalette {
    #[inline]
    fn lookup(&self, r: u8, g: u8, b: u8) -> u8 {
        let key = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
        let mut slot = ((key.wrapping_mul(0x9E37_79B1)) >> 23) as usize & PALETTE_TABLE_MASK;
        loop {
            let existing = self.keys[slot];
            if existing == key {
                return self.vals[slot];
            }
            if existing == u32::MAX {
                return 0;
            }
            slot = (slot + 1) & PALETTE_TABLE_MASK;
        }
    }
}

enum OpaquePngPlan {
    Rgb,
    Grayscale,
    Indexed(PngPalette),
}

/// Inspects opaque pixels in a single zero-heap-churn pass to pick the smallest lossless PNG
/// color representation (`Grayscale`, `Indexed` ≤256 colors, or `Rgb`). Bails out immediately on
/// colorful full-screen captures as soon as color #257 is seen.
fn analyze_opaque_png_plan(
    pixels: &[u8],
    pixel_count: usize,
    bpp: usize,
    composite_bg: Option<(u8, u8, u8)>,
    compression: ScreenshotCompression,
) -> OpaquePngPlan {
    if compression == ScreenshotCompression::Fast || pixel_count == 0 {
        return OpaquePngPlan::Rgb;
    }
    let Some(needed) = pixel_count.checked_mul(bpp) else {
        return OpaquePngPlan::Rgb;
    };
    let Some(slice) = pixels.get(..needed) else {
        return OpaquePngPlan::Rgb;
    };

    let mut all_gray = true;
    let mut can_index = pixel_count >= 16;
    let mut keys = [u32::MAX; PALETTE_TABLE_LEN];
    let mut vals = [0u8; PALETTE_TABLE_LEN];
    let mut palette_rgb = [0u8; 256 * 3];
    let mut palette_count: usize = 0;

    for px in slice.chunks_exact(bpp) {
        let (r, g, b) = if bpp == 4 {
            if let Some(bg) = composite_bg {
                let (cb, cg, cr) = composite_px_over_bg(px[0], px[1], px[2], px[3], bg);
                (cr, cg, cb)
            } else {
                (px[2], px[1], px[0])
            }
        } else {
            (px[2], px[1], px[0])
        };

        if all_gray && (r != g || g != b) {
            all_gray = false;
            if !can_index {
                break;
            }
        }

        if can_index {
            let key = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
            let mut slot = ((key.wrapping_mul(0x9E37_79B1)) >> 23) as usize & PALETTE_TABLE_MASK;
            loop {
                let existing = keys[slot];
                if existing == key {
                    break;
                }
                if existing == u32::MAX {
                    if palette_count >= 256 {
                        can_index = false;
                        break;
                    }
                    let idx = palette_count as u8;
                    keys[slot] = key;
                    vals[slot] = idx;
                    let off = palette_count * 3;
                    palette_rgb[off] = r;
                    palette_rgb[off + 1] = g;
                    palette_rgb[off + 2] = b;
                    palette_count += 1;
                    break;
                }
                slot = (slot + 1) & PALETTE_TABLE_MASK;
            }
            if !can_index && !all_gray {
                break;
            }
        }
    }

    if all_gray {
        return OpaquePngPlan::Grayscale;
    }
    if can_index
        && palette_count > 0
        && pixel_count.saturating_mul(2) > palette_count.saturating_mul(3).saturating_add(32)
    {
        return OpaquePngPlan::Indexed(PngPalette {
            keys,
            vals,
            rgb: palette_rgb[..palette_count * 3].to_vec(),
        });
    }
    OpaquePngPlan::Rgb
}

fn apply_png_compression_settings<W: Write>(
    encoder: &mut png::Encoder<'_, W>,
    compression: ScreenshotCompression,
    is_indexed: bool,
) {
    match compression {
        ScreenshotCompression::Fast => {
            encoder.set_compression(png::Compression::Fast);
            encoder.set_filter(png::FilterType::Sub);
            encoder.set_adaptive_filter(png::AdaptiveFilterType::NonAdaptive);
        }
        ScreenshotCompression::Balanced => {
            encoder.set_compression(png::Compression::Default);
            if is_indexed {
                encoder.set_filter(png::FilterType::NoFilter);
                encoder.set_adaptive_filter(png::AdaptiveFilterType::NonAdaptive);
            } else {
                encoder.set_adaptive_filter(png::AdaptiveFilterType::Adaptive);
            }
        }
        ScreenshotCompression::Max => {
            encoder.set_compression(png::Compression::Best);
            if is_indexed {
                encoder.set_filter(png::FilterType::NoFilter);
                encoder.set_adaptive_filter(png::AdaptiveFilterType::NonAdaptive);
            } else {
                encoder.set_adaptive_filter(png::AdaptiveFilterType::Adaptive);
            }
        }
    }
}

fn encode_png_opaque_pixels(
    pixels: &[u8],
    width: u32,
    height: u32,
    bpp: usize,
    composite_bg: Option<(u8, u8, u8)>,
    compression: ScreenshotCompression,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || (bpp != 3 && bpp != 4) {
        return None;
    }
    let w = width as usize;
    let h = height as usize;
    let pixel_count = w.checked_mul(h)?;
    let src_row_bytes = w.checked_mul(bpp)?;
    let needed = src_row_bytes.checked_mul(h)?;
    if pixels.len() < needed {
        return None;
    }

    let mut plan = analyze_opaque_png_plan(pixels, pixel_count, bpp, composite_bg, compression);
    let dst_bpp = match &plan {
        OpaquePngPlan::Rgb => 3,
        OpaquePngPlan::Grayscale | OpaquePngPlan::Indexed(_) => 1,
    };
    let row_out_bytes = w.checked_mul(dst_bpp)?;
    let mut row_out = vec![0u8; row_out_bytes];
    let mut out = Vec::with_capacity((pixel_count / 3).clamp(256, 2 * 1024 * 1024));
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_depth(png::BitDepth::Eight);
        match &mut plan {
            OpaquePngPlan::Rgb => {
                encoder.set_color(png::ColorType::Rgb);
                apply_png_compression_settings(&mut encoder, compression, false);
            }
            OpaquePngPlan::Grayscale => {
                encoder.set_color(png::ColorType::Grayscale);
                apply_png_compression_settings(&mut encoder, compression, false);
            }
            OpaquePngPlan::Indexed(pal) => {
                encoder.set_color(png::ColorType::Indexed);
                encoder.set_palette(std::mem::take(&mut pal.rgb));
                apply_png_compression_settings(&mut encoder, compression, true);
            }
        }
        let mut writer = encoder.write_header().ok()?;
        let mut stream = writer.stream_writer().ok()?;

        for row in 0..h {
            let src_row = &pixels[row * src_row_bytes..(row + 1) * src_row_bytes];
            match &plan {
                OpaquePngPlan::Rgb => {
                    if bpp == 4 {
                        if let Some(bg) = composite_bg {
                            for (px, dst) in src_row.chunks_exact(4).zip(row_out.chunks_exact_mut(3))
                            {
                                let (cb, cg, cr) =
                                    composite_px_over_bg(px[0], px[1], px[2], px[3], bg);
                                dst[0] = cr;
                                dst[1] = cg;
                                dst[2] = cb;
                            }
                        } else {
                            for (px, dst) in src_row.chunks_exact(4).zip(row_out.chunks_exact_mut(3))
                            {
                                dst[0] = px[2]; // R
                                dst[1] = px[1]; // G
                                dst[2] = px[0]; // B
                            }
                        }
                    } else {
                        for (px, dst) in src_row.chunks_exact(3).zip(row_out.chunks_exact_mut(3)) {
                            dst[0] = px[2]; // R
                            dst[1] = px[1]; // G
                            dst[2] = px[0]; // B
                        }
                    }
                }
                OpaquePngPlan::Grayscale => {
                    if bpp == 4 {
                        if let Some(bg) = composite_bg {
                            for (px, dst) in src_row.chunks_exact(4).zip(row_out.iter_mut()) {
                                let (_, _, cr) =
                                    composite_px_over_bg(px[0], px[1], px[2], px[3], bg);
                                *dst = cr;
                            }
                        } else {
                            for (px, dst) in src_row.chunks_exact(4).zip(row_out.iter_mut()) {
                                *dst = px[2];
                            }
                        }
                    } else {
                        for (px, dst) in src_row.chunks_exact(3).zip(row_out.iter_mut()) {
                            *dst = px[2];
                        }
                    }
                }
                OpaquePngPlan::Indexed(pal) => {
                    if bpp == 4 {
                        if let Some(bg) = composite_bg {
                            for (px, dst) in src_row.chunks_exact(4).zip(row_out.iter_mut()) {
                                let (cb, cg, cr) =
                                    composite_px_over_bg(px[0], px[1], px[2], px[3], bg);
                                *dst = pal.lookup(cr, cg, cb);
                            }
                        } else {
                            for (px, dst) in src_row.chunks_exact(4).zip(row_out.iter_mut()) {
                                *dst = pal.lookup(px[2], px[1], px[0]);
                            }
                        }
                    } else {
                        for (px, dst) in src_row.chunks_exact(3).zip(row_out.iter_mut()) {
                            *dst = pal.lookup(px[2], px[1], px[0]);
                        }
                    }
                }
            }
            stream.write_all(&row_out).ok()?;
        }
        stream.finish().ok()?;
    }
    Some(out)
}

fn encode_png_rgba_pixels(
    bgra: &[u8],
    width: u32,
    height: u32,
    compression: ScreenshotCompression,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w.checked_mul(4)?;
    let needed = row_bytes.checked_mul(h)?;
    if bgra.len() < needed {
        return None;
    }
    let mut row_out = vec![0u8; row_bytes];
    let mut out = Vec::with_capacity((w.saturating_mul(h) / 2).clamp(256, 2 * 1024 * 1024));
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        apply_png_compression_settings(&mut encoder, compression, false);
        let mut writer = encoder.write_header().ok()?;
        let mut stream = writer.stream_writer().ok()?;
        for row in 0..h {
            let src_row = &bgra[row * row_bytes..(row + 1) * row_bytes];
            for (px, dst) in src_row.chunks_exact(4).zip(row_out.chunks_exact_mut(4)) {
                dst[0] = px[2]; // R
                dst[1] = px[1]; // G
                dst[2] = px[0]; // B
                dst[3] = px[3]; // A
            }
            stream.write_all(&row_out).ok()?;
        }
        stream.finish().ok()?;
    }
    Some(out)
}

fn encode_webp_with_encoder(
    encoder: webp::Encoder<'_>,
    quality: u8,
    compression: ScreenshotCompression,
) -> Option<Vec<u8>> {
    let lossless = quality >= 100;
    let q = quality.clamp(50, 99) as f32;
    let mem = if let Ok(mut cfg) = webp::WebPConfig::new() {
        if lossless {
            cfg.lossless = 1;
            match compression {
                ScreenshotCompression::Fast => {
                    cfg.method = 2;
                    cfg.quality = 50.0;
                }
                ScreenshotCompression::Balanced => {
                    cfg.method = 4;
                    cfg.quality = 75.0;
                }
                ScreenshotCompression::Max => {
                    cfg.method = 6;
                    cfg.quality = 100.0;
                }
            }
        } else {
            cfg.lossless = 0;
            cfg.quality = q;
            match compression {
                ScreenshotCompression::Fast => {
                    cfg.method = 2;
                    cfg.autofilter = 0;
                    cfg.use_sharp_yuv = 0;
                }
                ScreenshotCompression::Balanced => {
                    cfg.method = 4;
                    cfg.autofilter = 1;
                    cfg.use_sharp_yuv = 1;
                }
                ScreenshotCompression::Max => {
                    cfg.method = 6;
                    cfg.autofilter = 1;
                    cfg.use_sharp_yuv = 1;
                    cfg.pass = 2;
                }
            }
        }
        match encoder.encode_advanced(&cfg) {
            Ok(m) => m,
            Err(_) => {
                if lossless {
                    encoder.encode_lossless()
                } else {
                    encoder.encode(q)
                }
            }
        }
    } else if lossless {
        encoder.encode_lossless()
    } else {
        encoder.encode(q)
    };
    if mem.is_empty() {
        None
    } else {
        Some(mem.to_vec())
    }
}

fn encode_jpeg_rgb(
    rgb: &[u8],
    width: u32,
    height: u32,
    quality: u8,
    compression: ScreenshotCompression,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || width > u16::MAX as u32 || height > u16::MAX as u32 {
        return None;
    }
    let cap = ((width as usize).saturating_mul(height as usize) / 4).clamp(256, 1024 * 1024);
    let mut out = Vec::with_capacity(cap);
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, quality.clamp(50, 100));
    match compression {
        ScreenshotCompression::Fast => {
            encoder.set_optimized_huffman_tables(false);
        }
        ScreenshotCompression::Balanced | ScreenshotCompression::Max => {
            encoder.set_optimized_huffman_tables(true);
        }
    }
    encoder
        .encode(
            rgb,
            width as u16,
            height as u16,
            jpeg_encoder::ColorType::Rgb,
        )
        .ok()?;
    Some(out)
}

/// Encodes `frame` into the user-configured disk format (`Png`, `WebP`, or `Jpeg`) strictly in CPU RAM
/// without creating any COM/GPU objects.
pub(crate) fn encode_frame(
    frame: &CapturedFrame,
    format: ScreenshotFormat,
    quality: u8,
    compression: ScreenshotCompression,
) -> Option<Vec<u8>> {
    if !frame.is_valid() {
        return None;
    }
    match format {
        ScreenshotFormat::WebP => encode_webp(frame, quality, compression),
        ScreenshotFormat::Png => encode_png_with_compression(frame, compression),
        ScreenshotFormat::Jpeg => encode_jpeg(frame, quality, compression),
    }
}

/// Converts top-down BGRA pixels into packed 24-bit RGB bytes.
pub(super) fn bgra_to_rgb(bgra: &[u8]) -> Vec<u8> {
    let pixel_count = bgra.len() / 4;
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    for px in bgra.chunks_exact(4) {
        rgb.push(px[2]); // R
        rgb.push(px[1]); // G
        rgb.push(px[0]); // B
    }
    rgb
}

/// Converts top-down BGRA pixels into packed 24-bit RGB composited over `bg` `(R, G, B)`.
pub(super) fn bgra_to_rgb_over_bg(bgra: &[u8], bg: (u8, u8, u8)) -> Vec<u8> {
    let pixel_count = bgra.len() / 4;
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    for px in bgra.chunks_exact(4) {
        let (cb, cg, cr) = composite_px_over_bg(px[0], px[1], px[2], px[3], bg);
        rgb.push(cr);
        rgb.push(cg);
        rgb.push(cb);
    }
    rgb
}

/// Converts top-down BGRA pixels into packed 32-bit RGBA bytes.
pub(super) fn bgra_to_rgba(bgra: &[u8]) -> Vec<u8> {
    let pixel_count = bgra.len() / 4;
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for px in bgra.chunks_exact(4) {
        rgba.push(px[2]); // R
        rgba.push(px[1]); // G
        rgba.push(px[0]); // B
        rgba.push(px[3]); // A
    }
    rgba
}

/// Fast lossless PNG encoding intended for instant clipboard publishing.
pub(crate) fn encode_png(frame: &CapturedFrame) -> Option<Vec<u8>> {
    encode_png_with_compression(frame, ScreenshotCompression::Fast)
}

/// Lossless PNG encoding honoring the configured `ScreenshotCompression` profile.
pub(crate) fn encode_png_with_compression(
    frame: &CapturedFrame,
    compression: ScreenshotCompression,
) -> Option<Vec<u8>> {
    if !frame.is_valid() {
        return None;
    }
    encode_png_opaque_pixels(
        &frame.bgra,
        frame.width,
        frame.height,
        4,
        None,
        compression,
    )
}

pub(super) fn encode_webp(
    frame: &CapturedFrame,
    quality: u8,
    compression: ScreenshotCompression,
) -> Option<Vec<u8>> {
    if !frame.is_valid() || frame.width > 16_383 || frame.height > 16_383 {
        return None;
    }
    let rgb = bgra_to_rgb(&frame.bgra);
    let encoder = webp::Encoder::from_rgb(&rgb, frame.width, frame.height);
    encode_webp_with_encoder(encoder, quality, compression)
}

pub(super) fn encode_jpeg(
    frame: &CapturedFrame,
    quality: u8,
    compression: ScreenshotCompression,
) -> Option<Vec<u8>> {
    if !frame.is_valid() || frame.width > u16::MAX as u32 || frame.height > u16::MAX as u32 {
        return None;
    }
    let rgb = bgra_to_rgb(&frame.bgra);
    encode_jpeg_rgb(&rgb, frame.width, frame.height, quality, compression)
}

#[inline]
pub(super) fn composite_px_over_bg(b: u8, g: u8, r: u8, a: u8, bg: (u8, u8, u8)) -> (u8, u8, u8) {
    if a == 255 {
        (b, g, r)
    } else if a == 0 {
        (bg.2, bg.1, bg.0)
    } else {
        let a32 = a as u32;
        let inv = 255 - a32;
        let cb = ((b as u32 * a32 + bg.2 as u32 * inv + 127) / 255) as u8;
        let cg = ((g as u32 * a32 + bg.1 as u32 * inv + 127) / 255) as u8;
        let cr = ((r as u32 * a32 + bg.0 as u32 * inv + 127) / 255) as u8;
        (cb, cg, cr)
    }
}

/// Fast lossless PNG encoding for clipboard surface publishing.
pub(super) fn encode_png_surface(
    surface: &PixelSurface,
    composite_bg: Option<(u8, u8, u8)>,
) -> Option<Vec<u8>> {
    encode_png_surface_with_compression(surface, composite_bg, ScreenshotCompression::Fast)
}

fn encode_png_surface_with_compression(
    surface: &PixelSurface,
    composite_bg: Option<(u8, u8, u8)>,
    compression: ScreenshotCompression,
) -> Option<Vec<u8>> {
    if !surface.is_valid() {
        return None;
    }
    let pixel_count = (surface.width as usize).checked_mul(surface.height as usize)?;
    match &surface.pixels {
        PixelBuffer::Bgr24(data) => encode_png_opaque_pixels(
            data,
            surface.width,
            surface.height,
            3,
            None,
            compression,
        ),
        PixelBuffer::Bgra32(data) => {
            let needed = pixel_count.checked_mul(4)?;
            let slice = data.get(..needed)?;
            let has_alpha =
                composite_bg.is_none() && slice.chunks_exact(4).any(|px| px[3] < 255);
            if has_alpha {
                encode_png_rgba_pixels(slice, surface.width, surface.height, compression)
            } else {
                encode_png_opaque_pixels(
                    slice,
                    surface.width,
                    surface.height,
                    4,
                    composite_bg,
                    compression,
                )
            }
        }
    }
}

pub(super) fn encode_rgb_bytes(
    rgb: &[u8],
    width: u32,
    height: u32,
    format: ScreenshotFormat,
    quality: u8,
    compression: ScreenshotCompression,
) -> Option<Vec<u8>> {
    match format {
        ScreenshotFormat::WebP => {
            if width > 16_383 || height > 16_383 {
                return None;
            }
            let encoder = webp::Encoder::from_rgb(rgb, width, height);
            encode_webp_with_encoder(encoder, quality, compression)
        }
        ScreenshotFormat::Jpeg => encode_jpeg_rgb(rgb, width, height, quality, compression),
        ScreenshotFormat::Png => None,
    }
}

/// Encodes a compact `PixelSurface` (`Bgr24` or `Bgra32`) into `Png`, `WebP`, or `Jpeg`.
/// For `Bgr24` surfaces exported as `WebP`/`Jpeg`, temporarily swaps B/R channels in-place
/// and restores them immediately afterwards, avoiding a second 3 B/px full-frame allocation.
pub(crate) fn encode_surface(
    surface: &mut PixelSurface,
    format: ScreenshotFormat,
    quality: u8,
    compression: ScreenshotCompression,
) -> Option<Vec<u8>> {
    if !surface.is_valid() {
        return None;
    }
    if format == ScreenshotFormat::Png {
        return encode_png_surface_with_compression(surface, None, compression);
    }
    let width = surface.width;
    let height = surface.height;
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    match &mut surface.pixels {
        PixelBuffer::Bgr24(data) => {
            let needed = pixel_count.checked_mul(3)?;
            let slice = data.get_mut(..needed)?;
            for px in slice.chunks_exact_mut(3) {
                px.swap(0, 2);
            }
            let encoded = encode_rgb_bytes(slice, width, height, format, quality, compression);
            for px in slice.chunks_exact_mut(3) {
                px.swap(0, 2);
            }
            encoded
        }
        PixelBuffer::Bgra32(data) => {
            let needed = pixel_count.checked_mul(4)?;
            let slice = data.get(..needed)?;
            if format == ScreenshotFormat::WebP && slice.chunks_exact(4).any(|px| px[3] < 255) {
                if width > 16_383 || height > 16_383 {
                    return None;
                }
                let rgba = bgra_to_rgba(slice);
                let encoder = webp::Encoder::from_rgba(&rgba, width, height);
                encode_webp_with_encoder(encoder, quality, compression)
            } else {
                let rgb = if format == ScreenshotFormat::Jpeg {
                    bgra_to_rgb_over_bg(slice, (255, 255, 255))
                } else {
                    bgra_to_rgb(slice)
                };
                encode_rgb_bytes(&rgb, width, height, format, quality, compression)
            }
        }
    }
}
