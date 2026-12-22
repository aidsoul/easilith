use super::*;

/// Encodes `frame` into the user-configured disk format (`Png`, `WebP`, or `Jpeg`) strictly in CPU RAM
/// without creating any COM/GPU objects.
pub(crate) fn encode_frame(
    frame: &CapturedFrame,
    format: ScreenshotFormat,
    quality: u8,
) -> Option<Vec<u8>> {
    if !frame.is_valid() {
        return None;
    }
    match format {
        ScreenshotFormat::WebP => encode_webp(frame, quality),
        ScreenshotFormat::Png => encode_png(frame),
        ScreenshotFormat::Jpeg => encode_jpeg(frame, quality),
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

pub(crate) fn encode_png(frame: &CapturedFrame) -> Option<Vec<u8>> {
    if !frame.is_valid() {
        return None;
    }
    let w = frame.width as usize;
    let h = frame.height as usize;
    let row_bgra_bytes = w.checked_mul(4)?;
    let row_rgb_bytes = w.checked_mul(3)?;
    let mut row_rgb = vec![0u8; row_rgb_bytes];
    let mut out = Vec::with_capacity((w.saturating_mul(h)) / 2);
    {
        let mut encoder = png::Encoder::new(&mut out, frame.width, frame.height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().ok()?;
        let mut stream = writer.stream_writer().ok()?;
        for row in 0..h {
            let src_row = &frame.bgra[row * row_bgra_bytes..(row + 1) * row_bgra_bytes];
            for (px, dst) in src_row.chunks_exact(4).zip(row_rgb.chunks_exact_mut(3)) {
                dst[0] = px[2]; // R
                dst[1] = px[1]; // G
                dst[2] = px[0]; // B
            }
            stream.write_all(&row_rgb).ok()?;
        }
        stream.finish().ok()?;
    }
    Some(out)
}

pub(super) fn encode_webp(frame: &CapturedFrame, quality: u8) -> Option<Vec<u8>> {
    if !frame.is_valid() || frame.width > 16_383 || frame.height > 16_383 {
        return None;
    }
    let rgb = bgra_to_rgb(&frame.bgra);
    let encoder = webp::Encoder::from_rgb(&rgb, frame.width, frame.height);
    let mem = if quality >= 100 {
        encoder.encode_lossless()
    } else {
        encoder.encode(quality.clamp(50, 99) as f32)
    };
    if mem.is_empty() {
        return None;
    }
    Some(mem.to_vec())
}

pub(super) fn encode_jpeg(frame: &CapturedFrame, quality: u8) -> Option<Vec<u8>> {
    if !frame.is_valid() || frame.width > u16::MAX as u32 || frame.height > u16::MAX as u32 {
        return None;
    }
    let rgb = bgra_to_rgb(&frame.bgra);
    let mut out = Vec::with_capacity((frame.width as usize * frame.height as usize) / 4);
    let encoder = jpeg_encoder::Encoder::new(&mut out, quality.clamp(50, 100));
    encoder
        .encode(
            &rgb,
            frame.width as u16,
            frame.height as u16,
            jpeg_encoder::ColorType::Rgb,
        )
        .ok()?;
    Some(out)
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

pub(super) fn encode_png_surface(surface: &PixelSurface, composite_bg: Option<(u8, u8, u8)>) -> Option<Vec<u8>> {
    if !surface.is_valid() {
        return None;
    }
    let w = surface.width as usize;
    let h = surface.height as usize;
    let write_rgba = matches!(surface.pixels, PixelBuffer::Bgra32(_)) && composite_bg.is_none();
    let dst_bpp = if write_rgba { 4 } else { 3 };
    let row_out_bytes = w.checked_mul(dst_bpp)?;
    let mut row_out = vec![0u8; row_out_bytes];
    let mut out = Vec::with_capacity((w.saturating_mul(h)) / 2);
    {
        let mut encoder = png::Encoder::new(&mut out, surface.width, surface.height);
        encoder.set_color(if write_rgba {
            png::ColorType::Rgba
        } else {
            png::ColorType::Rgb
        });
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().ok()?;
        let mut stream = writer.stream_writer().ok()?;
        match &surface.pixels {
            PixelBuffer::Bgr24(data) => {
                let src_row_bytes = w.checked_mul(3)?;
                for row in 0..h {
                    let src_row = &data[row * src_row_bytes..(row + 1) * src_row_bytes];
                    for (px, dst) in src_row.chunks_exact(3).zip(row_out.chunks_exact_mut(3)) {
                        dst[0] = px[2];
                        dst[1] = px[1];
                        dst[2] = px[0];
                    }
                    stream.write_all(&row_out).ok()?;
                }
            }
            PixelBuffer::Bgra32(data) => {
                let src_row_bytes = w.checked_mul(4)?;
                let bg = composite_bg.unwrap_or((0, 0, 0));
                for row in 0..h {
                    let src_row = &data[row * src_row_bytes..(row + 1) * src_row_bytes];
                    if write_rgba {
                        for (px, dst) in src_row.chunks_exact(4).zip(row_out.chunks_exact_mut(4)) {
                            dst[0] = px[2];
                            dst[1] = px[1];
                            dst[2] = px[0];
                            dst[3] = px[3];
                        }
                    } else {
                        for (px, dst) in src_row.chunks_exact(4).zip(row_out.chunks_exact_mut(3)) {
                            let (cb, cg, cr) = composite_px_over_bg(px[0], px[1], px[2], px[3], bg);
                            dst[0] = cr;
                            dst[1] = cg;
                            dst[2] = cb;
                        }
                    }
                    stream.write_all(&row_out).ok()?;
                }
            }
        }
        stream.finish().ok()?;
    }
    Some(out)
}

pub(super) fn encode_rgb_bytes(
    rgb: &[u8],
    width: u32,
    height: u32,
    format: ScreenshotFormat,
    quality: u8,
) -> Option<Vec<u8>> {
    match format {
        ScreenshotFormat::WebP => {
            if width > 16_383 || height > 16_383 {
                return None;
            }
            let encoder = webp::Encoder::from_rgb(rgb, width, height);
            let mem = if quality >= 100 {
                encoder.encode_lossless()
            } else {
                encoder.encode(quality.clamp(50, 99) as f32)
            };
            if mem.is_empty() {
                None
            } else {
                Some(mem.to_vec())
            }
        }
        ScreenshotFormat::Jpeg => {
            if width > u16::MAX as u32 || height > u16::MAX as u32 {
                return None;
            }
            let cap = (width as usize).saturating_mul(height as usize) / 4;
            let mut out = Vec::with_capacity(cap);
            let encoder = jpeg_encoder::Encoder::new(&mut out, quality.clamp(50, 100));
            encoder
                .encode(rgb, width as u16, height as u16, jpeg_encoder::ColorType::Rgb)
                .ok()?;
            Some(out)
        }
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
) -> Option<Vec<u8>> {
    if !surface.is_valid() {
        return None;
    }
    if format == ScreenshotFormat::Png {
        return encode_png_surface(surface, None);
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
            let encoded = encode_rgb_bytes(slice, width, height, format, quality);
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
                let mem = if quality >= 100 {
                    encoder.encode_lossless()
                } else {
                    encoder.encode(quality.clamp(50, 99) as f32)
                };
                if mem.is_empty() {
                    None
                } else {
                    Some(mem.to_vec())
                }
            } else {
                let rgb = if format == ScreenshotFormat::Jpeg {
                    bgra_to_rgb_over_bg(slice, (255, 255, 255))
                } else {
                    bgra_to_rgb(slice)
                };
                encode_rgb_bytes(&rgb, width, height, format, quality)
            }
        }
    }
}

