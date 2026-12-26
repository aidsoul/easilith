use super::io::{self, PixelBuffer, PixelSurface};
use super::CapturedFrame;
use rqrr::PreparedImage;

const MAX_QR_WORK_DIM: usize = 2048;
const AUTO_QR_MAX_DIM: usize = 1280;
const AUTO_QR_MIN_DIM: u32 = 32;
const MAX_AUTO_QR_SRC_DIM: u32 = 6000;
const MAX_AUTO_QR_ASPECT: u64 = 5;
const UPSCALE_MAX_SRC_DIM: usize = 420;
const PREVIEW_MAX_CHARS: usize = 140;

pub(crate) struct QrDecodeOutcome {
    pub(crate) payloads: Vec<String>,
}

impl QrDecodeOutcome {
    #[inline]
    pub(crate) fn count(&self) -> usize {
        self.payloads.len()
    }

    pub(crate) fn joined_text(&self) -> String {
        if self.payloads.len() == 1 {
            self.payloads[0].clone()
        } else {
            self.payloads.join("\r\n")
        }
    }

    /// Returns a validated `http://` or `https://` URL when exactly one URL payload was decoded.
    pub(crate) fn primary_url(&self) -> Option<&str> {
        if self.payloads.len() != 1 {
            return None;
        }
        let trimmed = self.payloads[0].trim();
        if crate::ui_common::toast::is_safe_http_url(trimmed) {
            Some(trimmed)
        } else {
            None
        }
    }

    /// Formats a compact single-line preview suitable for native notification toasts.
    pub(crate) fn preview_text(&self) -> String {
        self.preview_text_with_limit(PREVIEW_MAX_CHARS)
    }

    /// Formats a compact single-line preview capped at `max_chars` characters.
    pub(crate) fn preview_text_with_limit(&self, max_chars: usize) -> String {
        let Some(first) = self.payloads.first() else {
            return String::new();
        };
        let sanitized = flatten_preview_text(first, max_chars.max(16));
        if self.payloads.len() > 1 {
            format!("{} (+ ещё {})", sanitized, self.payloads.len() - 1)
        } else {
            sanitized
        }
    }
}

fn flatten_preview_text(input: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(input.len().min(max_chars + 4));
    let mut count = 0usize;
    let mut prev_space = false;
    let mut truncated = false;

    for ch in input.trim().chars() {
        let normalized = if ch.is_control() || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if normalized == ' ' && prev_space {
            continue;
        }
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(normalized);
        prev_space = normalized == ' ';
        count += 1;
    }

    if truncated {
        let trimmed = out.trim_end();
        let mut s = trimmed.to_string();
        s.push('…');
        s
    } else {
        out
    }
}

/// Decodes one or more QR codes from a top-down BGRA32 buffer purely in CPU RAM.
/// Drops all temporary luma/grid buffers immediately before returning.
pub(crate) fn decode_bgra_qr(width: u32, height: u32, bgra: &[u8]) -> Result<Vec<String>, String> {
    if width == 0 || height == 0 {
        return Err("Пустая область для распознавания QR-кода.".into());
    }
    let w = width as usize;
    let h = height as usize;
    let expected = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "Слишком большой размер изображения для QR.".to_string())?;
    if bgra.len() < expected {
        return Err("Некорректный буфер изображения для QR.".into());
    }

    let slice = &bgra[..expected];
    // Treat all-zero-alpha buffers (legacy 32bpp DIB / XBGR) and all-255 buffers as opaque.
    if !has_real_alpha(slice) {
        let luma = bgra_opaque_to_luma(w, h, slice);
        return Ok(decode_luma_multi_pass(w, h, luma));
    }

    let luma_white = bgra_to_luma(w, h, slice, 255);
    let found = decode_luma_multi_pass(w, h, luma_white);
    if !found.is_empty() {
        return Ok(found);
    }

    // Transparent PNG with white modules on transparent background: composite over black and invert.
    let luma_black = bgra_to_luma(w, h, slice, 0);
    Ok(decode_luma_inverted_only(w, h, luma_black))
}

/// Decodes one or more QR codes from a `PixelSurface` (`Bgr24` or `Bgra32`) purely in CPU RAM.
pub(crate) fn decode_surface_qr(surface: &PixelSurface) -> Result<Vec<String>, String> {
    if !surface.is_valid() {
        return Err("Некорректное изображение для распознавания QR-кода.".into());
    }
    match &surface.pixels {
        PixelBuffer::Bgra32(v) => decode_bgra_qr(surface.width, surface.height, v),
        PixelBuffer::Bgr24(v) => {
            let w = surface.width as usize;
            let h = surface.height as usize;
            let expected = w
                .checked_mul(h)
                .and_then(|px| px.checked_mul(3))
                .ok_or_else(|| "Слишком большой размер изображения для QR.".to_string())?;
            if v.len() < expected {
                return Err("Некорректный буфер изображения для QR.".into());
            }
            let luma = bgr24_to_luma(w, h, &v[..expected]);
            Ok(decode_luma_multi_pass(w, h, luma))
        }
    }
}

/// Decodes QR code(s) from `frame` and copies them into the Windows clipboard.
/// Returns `Ok(None)` when no QR code was detected in the frame.
pub(crate) fn recognize_frame_to_clipboard(
    frame: &CapturedFrame,
) -> Result<Option<QrDecodeOutcome>, String> {
    let payloads = decode_bgra_qr(frame.width, frame.height, &frame.bgra)?;
    commit_payloads_to_clipboard(payloads)
}

/// Decodes QR code(s) from an in-RAM `PixelSurface` (e.g. a pinned screenshot) and copies
/// them into the Windows clipboard. Returns `Ok(None)` when no QR code was detected.
pub(crate) fn recognize_surface_to_clipboard(
    surface: &PixelSurface,
) -> Result<Option<QrDecodeOutcome>, String> {
    let payloads = decode_surface_qr(surface)?;
    commit_payloads_to_clipboard(payloads)
}

pub(crate) struct QrGrayInput {
    width: usize,
    height: usize,
    luma_white: Vec<u8>,
    luma_black_fallback: Option<Vec<u8>>,
}

/// Builds a compact grayscale input capped at `AUTO_QR_MAX_DIM` without keeping the full BGRA
/// buffer or allocating a full-resolution intermediate luma plane. Intended to run right before
/// dropping a captured frame, then hand `QrGrayInput` off to an ephemeral preview worker thread.
pub(crate) fn prepare_bgra_qr_input(width: u32, height: u32, bgra: &[u8]) -> Option<QrGrayInput> {
    if width < AUTO_QR_MIN_DIM
        || height < AUTO_QR_MIN_DIM
        || width > MAX_AUTO_QR_SRC_DIM
        || height > MAX_AUTO_QR_SRC_DIM
    {
        return None;
    }
    // Skip very tall/wide strips (e.g. scrolling captures) where downscaling to AUTO_QR_MAX_DIM
    // would crush any embedded QR code below readable module resolution.
    let long_side = (width.max(height)) as u64;
    let short_side = (width.min(height)) as u64;
    if long_side > short_side.saturating_mul(MAX_AUTO_QR_ASPECT) {
        return None;
    }
    let w = width as usize;
    let h = height as usize;
    let expected = w.checked_mul(h)?.checked_mul(4)?;
    if bgra.len() < expected {
        return None;
    }
    let slice = &bgra[..expected];
    let real_alpha = has_real_alpha(slice);

    let (work_w, work_h, luma_white) = bgra_to_luma_capped(w, h, slice, AUTO_QR_MAX_DIM, real_alpha, 255);
    let luma_black_fallback = if real_alpha {
        let (_, _, lb) = bgra_to_luma_capped(w, h, slice, AUTO_QR_MAX_DIM, true, 0);
        Some(lb)
    } else {
        None
    };

    Some(QrGrayInput {
        width: work_w,
        height: work_h,
        luma_white,
        luma_black_fallback,
    })
}

/// Decodes QR code(s) from a pre-extracted `QrGrayInput` without touching the clipboard.
/// Drops all temporary luma buffers before returning.
pub(crate) fn decode_qr_input(input: QrGrayInput) -> Option<QrDecodeOutcome> {
    let QrGrayInput {
        width,
        height,
        luma_white,
        luma_black_fallback,
    } = input;
    let found = decode_luma_multi_pass(width, height, luma_white);
    if !found.is_empty() {
        return Some(QrDecodeOutcome { payloads: found });
    }
    if let Some(luma_black) = luma_black_fallback {
        let inv = decode_luma_inverted_only(width, height, luma_black);
        if !inv.is_empty() {
            return Some(QrDecodeOutcome { payloads: inv });
        }
    }
    None
}

fn has_real_alpha(slice: &[u8]) -> bool {
    let mut any_nonzero_alpha = false;
    let mut any_partial_alpha = false;
    for px in slice.chunks_exact(4) {
        let a = px[3];
        if a != 0 {
            any_nonzero_alpha = true;
        }
        if a < 255 {
            any_partial_alpha = true;
        }
        if any_nonzero_alpha && any_partial_alpha {
            return true;
        }
    }
    false
}

fn commit_payloads_to_clipboard(payloads: Vec<String>) -> Result<Option<QrDecodeOutcome>, String> {
    if payloads.is_empty() {
        return Ok(None);
    }
    let outcome = QrDecodeOutcome { payloads };
    let joined = outcome.joined_text();
    if !io::copy_text_to_clipboard(&joined) {
        return Err("QR-код распознан, но не удалось записать результат в буфер обмена.".into());
    }
    Ok(Some(outcome))
}

fn bgra_to_luma_capped(
    w: usize,
    h: usize,
    bgra: &[u8],
    max_dim: usize,
    use_alpha: bool,
    matte: u8,
) -> (usize, usize, Vec<u8>) {
    if w <= max_dim && h <= max_dim {
        let luma = if use_alpha {
            bgra_to_luma(w, h, bgra, matte)
        } else {
            bgra_opaque_to_luma(w, h, bgra)
        };
        return (w, h, luma);
    }
    let scale = (max_dim as f64 / w.max(1) as f64).min(max_dim as f64 / h.max(1) as f64);
    let nw = ((w as f64 * scale).floor() as usize).clamp(1, max_dim);
    let nh = ((h as f64 * scale).floor() as usize).clamp(1, max_dim);
    let mut out = vec![255u8; nw * nh];
    let matte_u32 = matte as u32;

    for dy in 0..nh {
        let sy0 = (dy * h) / nh;
        let sy1 = (((dy + 1) * h) / nh).max(sy0 + 1).min(h);
        for dx in 0..nw {
            let sx0 = (dx * w) / nw;
            let sx1 = (((dx + 1) * w) / nw).max(sx0 + 1).min(w);
            let mut sum = 0u32;
            let mut cnt = 0u32;
            for sy in sy0..sy1 {
                let row_off = sy * w;
                for sx in sx0..sx1 {
                    let off = (row_off + sx) * 4;
                    let (b, g, r) = if use_alpha && bgra[off + 3] < 255 {
                        let a = bgra[off + 3] as u32;
                        let inv = 255 - a;
                        (
                            (bgra[off] as u32 * a + matte_u32 * inv + 127) / 255,
                            (bgra[off + 1] as u32 * a + matte_u32 * inv + 127) / 255,
                            (bgra[off + 2] as u32 * a + matte_u32 * inv + 127) / 255,
                        )
                    } else {
                        (
                            bgra[off] as u32,
                            bgra[off + 1] as u32,
                            bgra[off + 2] as u32,
                        )
                    };
                    sum += (19 * b + 183 * g + 54 * r + 128) >> 8;
                    cnt += 1;
                }
            }
            out[dy * nw + dx] = if cnt > 0 {
                ((sum + cnt / 2) / cnt) as u8
            } else {
                255
            };
        }
    }
    (nw, nh, out)
}

fn bgra_opaque_to_luma(w: usize, h: usize, bgra: &[u8]) -> Vec<u8> {
    let px_count = w.saturating_mul(h);
    let mut out = Vec::with_capacity(px_count);
    for px in bgra.chunks_exact(4).take(px_count) {
        let b = px[0] as u32;
        let g = px[1] as u32;
        let r = px[2] as u32;
        out.push(((19 * b + 183 * g + 54 * r + 128) >> 8) as u8);
    }
    out
}

fn bgra_to_luma(w: usize, h: usize, bgra: &[u8], matte: u8) -> Vec<u8> {
    let px_count = w.saturating_mul(h);
    let mut out = Vec::with_capacity(px_count);
    let matte_u32 = matte as u32;

    for px in bgra.chunks_exact(4).take(px_count) {
        let a = px[3] as u32;
        let (b, g, r) = if a == 255 {
            (px[0] as u32, px[1] as u32, px[2] as u32)
        } else {
            let inv = 255 - a;
            (
                (px[0] as u32 * a + matte_u32 * inv + 127) / 255,
                (px[1] as u32 * a + matte_u32 * inv + 127) / 255,
                (px[2] as u32 * a + matte_u32 * inv + 127) / 255,
            )
        };
        let luma = ((19 * b + 183 * g + 54 * r + 128) >> 8) as u8;
        out.push(luma);
    }
    out
}

fn bgr24_to_luma(w: usize, h: usize, bgr: &[u8]) -> Vec<u8> {
    let px_count = w.saturating_mul(h);
    let mut out = Vec::with_capacity(px_count);
    for px in bgr.chunks_exact(3).take(px_count) {
        let b = px[0] as u32;
        let g = px[1] as u32;
        let r = px[2] as u32;
        out.push(((19 * b + 183 * g + 54 * r + 128) >> 8) as u8);
    }
    out
}

fn decode_luma_multi_pass(w: usize, h: usize, luma: Vec<u8>) -> Vec<String> {
    let (work_w, work_h, work_luma) = if w > MAX_QR_WORK_DIM || h > MAX_QR_WORK_DIM {
        let scaled = downscale_luma_box(w, h, &luma, MAX_QR_WORK_DIM);
        drop(luma);
        scaled
    } else {
        (w, h, luma)
    };
    if work_w < 16 || work_h < 16 {
        return Vec::new();
    }

    let pad = (work_w.min(work_h) / 14).clamp(12, 40);
    let found = decode_luma_pass(work_w, work_h, &work_luma, false, pad);
    if !found.is_empty() {
        return found;
    }

    // Retry inverted luminance for white-on-dark QR codes (dark-mode UIs).
    let found_inv = decode_luma_pass(work_w, work_h, &work_luma, true, pad);
    if !found_inv.is_empty() {
        return found_inv;
    }

    // Retry 2x nearest-neighbor upscale when the selected QR region is small (1–2 px/module).
    if work_w.max(work_h) <= UPSCALE_MAX_SRC_DIM {
        if let Some((up_w, up_h, up_luma)) = upscale_luma_2x(work_w, work_h, &work_luma) {
            drop(work_luma);
            let pad2 = (up_w.min(up_h) / 14).clamp(16, 48);
            let found_up = decode_luma_pass(up_w, up_h, &up_luma, false, pad2);
            if !found_up.is_empty() {
                return found_up;
            }
            return decode_luma_pass(up_w, up_h, &up_luma, true, pad2);
        }
    }

    Vec::new()
}

fn decode_luma_inverted_only(w: usize, h: usize, luma: Vec<u8>) -> Vec<String> {
    let (work_w, work_h, work_luma) = if w > MAX_QR_WORK_DIM || h > MAX_QR_WORK_DIM {
        let scaled = downscale_luma_box(w, h, &luma, MAX_QR_WORK_DIM);
        drop(luma);
        scaled
    } else {
        (w, h, luma)
    };
    if work_w < 16 || work_h < 16 {
        return Vec::new();
    }
    let pad = (work_w.min(work_h) / 14).clamp(12, 40);
    let found = decode_luma_pass(work_w, work_h, &work_luma, true, pad);
    if !found.is_empty() {
        return found;
    }
    if work_w.max(work_h) <= UPSCALE_MAX_SRC_DIM {
        if let Some((up_w, up_h, up_luma)) = upscale_luma_2x(work_w, work_h, &work_luma) {
            drop(work_luma);
            let pad2 = (up_w.min(up_h) / 14).clamp(16, 48);
            return decode_luma_pass(up_w, up_h, &up_luma, true, pad2);
        }
    }
    Vec::new()
}

fn decode_luma_pass(
    w: usize,
    h: usize,
    luma: &[u8],
    invert: bool,
    pad: usize,
) -> Vec<String> {
    let Some(pw) = w.checked_add(pad.saturating_mul(2)) else {
        return Vec::new();
    };
    let Some(ph) = h.checked_add(pad.saturating_mul(2)) else {
        return Vec::new();
    };
    if pw.checked_mul(ph).is_none() {
        return Vec::new();
    }

    // Pad with white (255) quiet zone on the fly so tightly-cropped screen selections decode reliably.
    let mut prepared = PreparedImage::prepare_from_greyscale(pw, ph, |x, y| {
        if x < pad || y < pad || x >= pad + w || y >= pad + h {
            255
        } else {
            let v = luma[(y - pad) * w + (x - pad)];
            if invert {
                255u8.wrapping_sub(v)
            } else {
                v
            }
        }
    });

    let grids = prepared.detect_grids();
    let mut out: Vec<String> = Vec::new();
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            let cleaned = if content.contains('\0') {
                content.replace('\0', "")
            } else {
                content
            };
            if !cleaned.trim().is_empty() && !out.iter().any(|existing| existing == &cleaned) {
                out.push(cleaned);
            }
        }
    }
    out
}

fn downscale_luma_box(w: usize, h: usize, luma: &[u8], max_dim: usize) -> (usize, usize, Vec<u8>) {
    let scale = (max_dim as f64 / w.max(1) as f64).min(max_dim as f64 / h.max(1) as f64);
    let nw = ((w as f64 * scale).floor() as usize).clamp(1, max_dim);
    let nh = ((h as f64 * scale).floor() as usize).clamp(1, max_dim);
    let mut out = vec![255u8; nw * nh];

    for dy in 0..nh {
        let sy0 = (dy * h) / nh;
        let sy1 = (((dy + 1) * h) / nh).max(sy0 + 1).min(h);
        for dx in 0..nw {
            let sx0 = (dx * w) / nw;
            let sx1 = (((dx + 1) * w) / nw).max(sx0 + 1).min(w);
            let mut sum = 0u32;
            let mut cnt = 0u32;
            for sy in sy0..sy1 {
                let row = sy * w;
                for sx in sx0..sx1 {
                    sum += luma[row + sx] as u32;
                    cnt += 1;
                }
            }
            out[dy * nw + dx] = if cnt > 0 {
                ((sum + cnt / 2) / cnt) as u8
            } else {
                255
            };
        }
    }
    (nw, nh, out)
}

fn upscale_luma_2x(w: usize, h: usize, luma: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let nw = w.checked_mul(2)?;
    let nh = h.checked_mul(2)?;
    let total = nw.checked_mul(nh)?;
    let mut out = vec![255u8; total];
    for y in 0..h {
        let src_row = y * w;
        let dst_row0 = (y * 2) * nw;
        let dst_row1 = dst_row0 + nw;
        for x in 0..w {
            let v = luma[src_row + x];
            let dx = x * 2;
            out[dst_row0 + dx] = v;
            out[dst_row0 + dx + 1] = v;
            out[dst_row1 + dx] = v;
            out[dst_row1 + dx + 1] = v;
        }
    }
    Some((nw, nh, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatten_preview_sanitizes_and_truncates() {
        assert_eq!(flatten_preview_text("  hello\r\n\tworld  ", 40), "hello world");
        assert_eq!(flatten_preview_text("abcdef", 4), "abcd…");
    }

    #[test]
    fn qr_outcome_primary_url_detects_single_http_link() {
        let single_url = QrDecodeOutcome {
            payloads: vec!["https://example.com/path?a=1".into()],
        };
        assert_eq!(
            single_url.primary_url(),
            Some("https://example.com/path?a=1")
        );

        let multi = QrDecodeOutcome {
            payloads: vec![
                "https://example.com".into(),
                "https://example.org".into(),
            ],
        };
        assert_eq!(multi.primary_url(), None);
        assert!(multi.preview_text().contains("(+ ещё 1)"));

        let unsafe_scheme = QrDecodeOutcome {
            payloads: vec!["javascript:alert(1)".into()],
        };
        assert_eq!(unsafe_scheme.primary_url(), None);
    }

    #[test]
    fn decode_bgra_rejects_empty_and_blank_returns_none() {
        assert!(decode_bgra_qr(0, 10, &[]).is_err());
        assert!(decode_bgra_qr(10, 10, &[255; 10]).is_err());

        let blank = vec![255u8; 64 * 64 * 4];
        let res = decode_bgra_qr(64, 64, &blank).expect("valid blank image");
        assert!(res.is_empty());
    }

    #[test]
    fn bgra_to_luma_composites_transparent_pixels() {
        // 1 transparent pixel + 1 opaque black pixel
        let bgra = [0u8, 0, 0, 0, 0, 0, 0, 255];
        let luma_white = bgra_to_luma(2, 1, &bgra, 255);
        assert_eq!(luma_white, vec![255, 0]);
        let luma_opaque = bgra_opaque_to_luma(2, 1, &bgra);
        assert_eq!(luma_opaque, vec![0, 0]);
    }

    #[test]
    fn joined_text_formats_single_and_multiple_payloads() {
        let single = QrDecodeOutcome {
            payloads: vec!["one".into()],
        };
        assert_eq!(single.joined_text(), "one");

        let multi = QrDecodeOutcome {
            payloads: vec!["one".into(), "two".into()],
        };
        assert_eq!(multi.joined_text(), "one\r\ntwo");
    }

    #[test]
    fn prepare_bgra_qr_input_guards_size_aspect_and_alpha() {
        assert!(prepare_bgra_qr_input(16, 16, &vec![255u8; 16 * 16 * 4]).is_none());
        assert!(prepare_bgra_qr_input(40, 400, &vec![255u8; 40 * 400 * 4]).is_none());
        assert!(prepare_bgra_qr_input(40, 40, &[255u8; 16]).is_none());

        // Legacy all-zero-alpha buffer must be treated as opaque (no white matte fallback).
        let legacy = vec![0u8; 40 * 40 * 4];
        let input = prepare_bgra_qr_input(40, 40, &legacy).expect("valid opaque legacy frame");
        assert_eq!((input.width, input.height), (40, 40));
        assert!(input.luma_black_fallback.is_none());
        assert_eq!(input.luma_white[0], 0);

        // Real alpha produces black-matte fallback and decodes cleanly to None on blank data.
        let mut mixed = vec![0u8; 40 * 40 * 4];
        mixed[3] = 255;
        let alpha_input = prepare_bgra_qr_input(40, 40, &mixed).expect("valid alpha frame");
        assert!(alpha_input.luma_black_fallback.is_some());
        assert!(decode_qr_input(alpha_input).is_none());
    }
}
