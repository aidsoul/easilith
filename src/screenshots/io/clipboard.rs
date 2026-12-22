use super::*;

/// Allocates a bottom-up 32-bit `CF_DIB` `HGLOBAL` (`BITMAPINFOHEADER` + BGRA rows) directly
/// into movable clipboard memory without an intermediate heap `Vec<u8>`.
pub(super) unsafe fn alloc_cf_dib_hglobal_surface(
    surface: &PixelSurface,
    composite_bg: Option<(u8, u8, u8)>,
) -> Option<HGLOBAL> {
    if !surface.is_valid() {
        return None;
    }
    let w = surface.width as usize;
    let h = surface.height as usize;
    let dst_row_bytes = w.checked_mul(4)?;
    let pixel_bytes = dst_row_bytes.checked_mul(h)?;
    let header_size = size_of::<BITMAPINFOHEADER>();
    let total_size = header_size.checked_add(pixel_bytes)?;

    let hglobal = GlobalAlloc(GMEM_MOVEABLE, total_size).ok()?;
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        free_hglobal(hglobal);
        return None;
    }

    let header = BITMAPINFOHEADER {
        biSize: header_size as u32,
        biWidth: surface.width as i32,
        biHeight: surface.height as i32, // positive = bottom-up DIB (universal Win32 compat)
        biPlanes: 1,
        biBitCount: 32,
        biCompression: 0, // BI_RGB
        biSizeImage: pixel_bytes as u32,
        ..Default::default()
    };

    let dst = ptr.cast::<u8>();
    std::ptr::copy_nonoverlapping(
        (&header as *const BITMAPINFOHEADER).cast::<u8>(),
        dst,
        header_size,
    );

    let mut write_off = header_size;
    match &surface.pixels {
        PixelBuffer::Bgr24(data) => {
            let src_row_bytes = w * 3;
            for row in (0..h).rev() {
                let src_row = &data[row * src_row_bytes..(row + 1) * src_row_bytes];
                let out_row = std::slice::from_raw_parts_mut(dst.add(write_off), dst_row_bytes);
                for (s, d) in src_row.chunks_exact(3).zip(out_row.chunks_exact_mut(4)) {
                    d[0] = s[0];
                    d[1] = s[1];
                    d[2] = s[2];
                    d[3] = 255;
                }
                write_off += dst_row_bytes;
            }
        }
        PixelBuffer::Bgra32(data) => {
            let bg = composite_bg.unwrap_or((0, 0, 0));
            for row in (0..h).rev() {
                let start = row * dst_row_bytes;
                if composite_bg.is_none() {
                    std::ptr::copy_nonoverlapping(
                        data.as_ptr().add(start),
                        dst.add(write_off),
                        dst_row_bytes,
                    );
                } else {
                    let src_row = &data[start..start + dst_row_bytes];
                    let out_row =
                        std::slice::from_raw_parts_mut(dst.add(write_off), dst_row_bytes);
                    for (s, d) in src_row.chunks_exact(4).zip(out_row.chunks_exact_mut(4)) {
                        let (cb, cg, cr) = composite_px_over_bg(s[0], s[1], s[2], s[3], bg);
                        d[0] = cb;
                        d[1] = cg;
                        d[2] = cr;
                        d[3] = 255;
                    }
                }
                write_off += dst_row_bytes;
            }
        }
    }

    let _ = GlobalUnlock(hglobal);
    Some(hglobal)
}

pub(super) unsafe fn alloc_cf_dib_hglobal(frame: &CapturedFrame) -> Option<HGLOBAL> {
    if !frame.is_valid() {
        return None;
    }
    let w = frame.width as usize;
    let h = frame.height as usize;
    let row_bytes = w.checked_mul(4)?;
    let pixel_bytes = row_bytes.checked_mul(h)?;
    let header_size = size_of::<BITMAPINFOHEADER>();
    let total_size = header_size.checked_add(pixel_bytes)?;

    let hglobal = GlobalAlloc(GMEM_MOVEABLE, total_size).ok()?;
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        free_hglobal(hglobal);
        return None;
    }

    let header = BITMAPINFOHEADER {
        biSize: header_size as u32,
        biWidth: frame.width as i32,
        biHeight: frame.height as i32,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: 0,
        biSizeImage: pixel_bytes as u32,
        ..Default::default()
    };

    let dst = ptr.cast::<u8>();
    std::ptr::copy_nonoverlapping(
        (&header as *const BITMAPINFOHEADER).cast::<u8>(),
        dst,
        header_size,
    );

    let mut write_off = header_size;
    for row in (0..h).rev() {
        let start = row * row_bytes;
        std::ptr::copy_nonoverlapping(
            frame.bgra.as_ptr().add(start),
            dst.add(write_off),
            row_bytes,
        );
        write_off += row_bytes;
    }

    let _ = GlobalUnlock(hglobal);
    Some(hglobal)
}

pub(super) unsafe fn clipboard_commit_hglobals(
    mut hglobal_png: Option<HGLOBAL>,
    mut hglobal_dib: Option<HGLOBAL>,
    png_format_id: u32,
) -> bool {
    if hglobal_png.is_none() && hglobal_dib.is_none() {
        return false;
    }

    // Per Win32 specification, `EmptyClipboard()` requires a non-NULL owner HWND on
    // `OpenClipboard()` so `SetClipboardData()` succeeds reliably across clipboard managers.
    let clip_owner = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("STATIC"),
        PCWSTR::null(),
        WINDOW_STYLE(0),
        0,
        0,
        0,
        0,
        HWND_MESSAGE,
        None,
        None,
        None,
    )
    .unwrap_or_default();

    let mut opened = false;
    for _ in 0..CLIPBOARD_OPEN_RETRIES {
        if OpenClipboard(clip_owner).is_ok() {
            opened = true;
            break;
        }
        thread::sleep(Duration::from_millis(CLIPBOARD_RETRY_DELAY_MS));
    }

    if !opened {
        if !clip_owner.0.is_null() {
            let _ = DestroyWindow(clip_owner);
        }
        if let Some(h) = hglobal_png.take() {
            free_hglobal(h);
        }
        if let Some(h) = hglobal_dib.take() {
            free_hglobal(h);
        }
        return false;
    }

    let mut placed_any = false;
    if EmptyClipboard().is_ok() {
        if let Some(h) = hglobal_png.take() {
            if SetClipboardData(png_format_id, HANDLE(h.0)).is_ok() {
                placed_any = true;
            } else {
                free_hglobal(h);
            }
        }
        if let Some(h) = hglobal_dib.take() {
            if SetClipboardData(CF_DIB_FORMAT, HANDLE(h.0)).is_ok() {
                placed_any = true;
            } else {
                free_hglobal(h);
            }
        }
    } else {
        if let Some(h) = hglobal_png.take() {
            free_hglobal(h);
        }
        if let Some(h) = hglobal_dib.take() {
            free_hglobal(h);
        }
    }

    let _ = CloseClipboard();
    if !clip_owner.0.is_null() {
        let _ = DestroyWindow(clip_owner);
    }
    placed_any
}

/// Copies a compact `PixelSurface` directly to the Windows clipboard (`PNG` + `CF_DIB`),
/// compositing transparent pixels against `composite_bg` on the fly without full-frame clones.
pub(crate) fn copy_surface_to_clipboard(
    surface: &PixelSurface,
    composite_bg: Option<(u8, u8, u8)>,
    preencoded_png: Option<&[u8]>,
) -> bool {
    if !surface.is_valid() {
        return false;
    }
    unsafe {
        let png_format_id = RegisterClipboardFormatW(w!("PNG"));
        let hglobal_png = if png_format_id != 0 {
            if let Some(bytes) = preencoded_png {
                alloc_hglobal_copy(bytes)
            } else if let Some(owned_png) = encode_png_surface(surface, composite_bg) {
                let h = alloc_hglobal_copy(&owned_png);
                drop(owned_png);
                h
            } else {
                None
            }
        } else {
            None
        };
        let hglobal_dib = alloc_cf_dib_hglobal_surface(surface, composite_bg);
        clipboard_commit_hglobals(hglobal_png, hglobal_dib, png_format_id)
    }
}

/// Copies `frame` to the Windows clipboard in a single atomic open/clear/set sequence,
/// writing both raw `"PNG"` (modern browsers/messengers) and `CF_DIB` (legacy Win32 apps).
pub(crate) fn copy_frame_to_clipboard(
    frame: &CapturedFrame,
    preencoded_png: Option<&[u8]>,
) -> bool {
    if !frame.is_valid() {
        return false;
    }

    unsafe {
        let png_format_id = RegisterClipboardFormatW(w!("PNG"));
        let hglobal_png = if png_format_id != 0 {
            if let Some(bytes) = preencoded_png {
                alloc_hglobal_copy(bytes)
            } else if let Some(owned_png) = encode_png(frame) {
                let h = alloc_hglobal_copy(&owned_png);
                drop(owned_png);
                h
            } else {
                None
            }
        } else {
            None
        };
        let hglobal_dib = alloc_cf_dib_hglobal(frame);
        clipboard_commit_hglobals(hglobal_png, hglobal_dib, png_format_id)
    }
}

/// Copies UTF-8 `text` as `CF_UNICODETEXT` to the Windows clipboard with retry handling.
pub(crate) fn copy_text_to_clipboard(text: &str) -> bool {
    let wide = to_wide(text);
    let byte_len = wide.len().saturating_mul(size_of::<u16>());
    if byte_len == 0 {
        return false;
    }

    unsafe {
        let Ok(hglobal) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
            return false;
        };
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            free_hglobal(hglobal);
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
        let _ = GlobalUnlock(hglobal);

        let clip_owner = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            None,
            None,
        )
        .unwrap_or_default();

        let mut opened = false;
        for _ in 0..CLIPBOARD_OPEN_RETRIES {
            if OpenClipboard(clip_owner).is_ok() {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(CLIPBOARD_RETRY_DELAY_MS));
        }
        if !opened {
            if !clip_owner.0.is_null() {
                let _ = DestroyWindow(clip_owner);
            }
            free_hglobal(hglobal);
            return false;
        }

        let mut ok = false;
        if EmptyClipboard().is_ok() {
            if SetClipboardData(CF_UNICODETEXT_FORMAT, HANDLE(hglobal.0)).is_ok() {
                ok = true;
            } else {
                free_hglobal(hglobal);
            }
        } else {
            free_hglobal(hglobal);
        }

        let _ = CloseClipboard();
        if !clip_owner.0.is_null() {
            let _ = DestroyWindow(clip_owner);
        }
        ok
    }
}

pub(super) unsafe fn read_clipboard_handle_bytes(format_id: u32, max_bytes: usize) -> Option<Vec<u8>> {
    if IsClipboardFormatAvailable(format_id).is_err() {
        return None;
    }
    let handle = GetClipboardData(format_id).ok()?;
    let hmem = HGLOBAL(handle.0);
    let sz = GlobalSize(hmem);
    if sz == 0 || sz > max_bytes {
        return None;
    }
    let ptr = GlobalLock(hmem);
    if ptr.is_null() {
        return None;
    }
    let slice = std::slice::from_raw_parts(ptr.cast::<u8>(), sz);
    let bytes = slice.to_vec();
    let _ = GlobalUnlock(hmem);
    Some(bytes)
}

#[cfg(windows)]
pub(super) unsafe fn read_clipboard_first_hdrop_image_path() -> Option<PathBuf> {
    if IsClipboardFormatAvailable(CF_HDROP_FORMAT).is_err() {
        return None;
    }
    let handle = GetClipboardData(CF_HDROP_FORMAT).ok()?;
    let hdrop = handle.0 as usize;
    if hdrop == 0 {
        return None;
    }
    let count = DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0);
    if count == 0 {
        return None;
    }
    let len = DragQueryFileW(hdrop, 0, std::ptr::null_mut(), 0);
    if len == 0 || len > 32_768 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let written = DragQueryFileW(hdrop, 0, buf.as_mut_ptr(), buf.len() as u32);
    if written == 0 {
        return None;
    }
    let path_str = String::from_utf16_lossy(&buf[..written as usize]);
    let path = PathBuf::from(path_str);
    if is_supported_image_extension(&path) {
        Some(path)
    } else {
        None
    }
}

#[cfg(not(windows))]
pub(super) unsafe fn read_clipboard_first_hdrop_image_path() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
pub(super) unsafe fn read_clipboard_cf_bitmap() -> Option<PixelSurface> {
    if IsClipboardFormatAvailable(CF_BITMAP_FORMAT).is_err() {
        return None;
    }
    let handle = GetClipboardData(CF_BITMAP_FORMAT).ok()?;
    let hbmp = HBITMAP(handle.0);
    if hbmp.0.is_null() {
        return None;
    }
    let mut bmp = BITMAP::default();
    if GetObjectW(
        hbmp,
        size_of::<BITMAP>() as i32,
        Some((&mut bmp as *mut BITMAP).cast()),
    ) == 0
    {
        return None;
    }
    let w = bmp.bmWidth;
    let height = bmp.bmHeight.unsigned_abs();
    if w <= 0 || height == 0 {
        return None;
    }
    let width = w as u32;
    if width > MAX_DECODE_DIMENSION || height > MAX_DECODE_DIMENSION {
        return None;
    }
    let px_count = (width as usize).checked_mul(height as usize)?;
    if px_count == 0 || px_count > MAX_DECODE_PIXELS {
        return None;
    }
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; px_count.checked_mul(4)?];
    let hdc = GetDC(HWND::default());
    if hdc.0.is_null() {
        return None;
    }
    let scanlines = GetDIBits(
        hdc,
        hbmp,
        0,
        height,
        Some(bgra.as_mut_ptr().cast()),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    let _ = ReleaseDC(HWND::default(), hdc);
    if scanlines <= 0 {
        return None;
    }
    let mut any_nonzero_alpha = false;
    let mut any_partial_alpha = false;
    for px in bgra.chunks_exact(4) {
        if px[3] != 0 {
            any_nonzero_alpha = true;
        }
        if px[3] < 255 {
            any_partial_alpha = true;
        }
    }
    if !any_nonzero_alpha || !any_partial_alpha {
        let mut bgr = Vec::with_capacity(px_count.checked_mul(3)?);
        for px in bgra.chunks_exact(4) {
            bgr.push(px[0]);
            bgr.push(px[1]);
            bgr.push(px[2]);
        }
        Some(PixelSurface {
            width,
            height,
            pixels: PixelBuffer::Bgr24(bgr),
        })
    } else {
        Some(PixelSurface {
            width,
            height,
            pixels: PixelBuffer::Bgra32(bgra),
        })
    }
}

#[cfg(not(windows))]
pub(super) unsafe fn read_clipboard_cf_bitmap() -> Option<PixelSurface> {
    None
}

/// Reads an image from the Windows clipboard (`"PNG"` format first for alpha preservation,
/// falling back to `CF_DIBV5` / `CF_DIB`, `CF_HDROP` image files, and `CF_BITMAP`).
pub(crate) fn read_surface_from_clipboard() -> Option<PixelSurface> {
    unsafe {
        let png_format_id = RegisterClipboardFormatW(w!("PNG"));
        let mut opened = false;
        for _ in 0..CLIPBOARD_OPEN_RETRIES {
            if OpenClipboard(HWND::default()).is_ok() {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(CLIPBOARD_RETRY_DELAY_MS));
        }
        if !opened {
            return None;
        }

        let png_bytes = if png_format_id != 0 {
            read_clipboard_handle_bytes(png_format_id, MAX_DECODE_FILE_BYTES as usize)
        } else {
            None
        };
        let mut dib_bytes = if png_bytes.is_none() {
            read_clipboard_handle_bytes(CF_DIBV5_FORMAT, (MAX_DECODE_FILE_BYTES as usize) * 4)
                .or_else(|| {
                    read_clipboard_handle_bytes(CF_DIB_FORMAT, (MAX_DECODE_FILE_BYTES as usize) * 4)
                })
                .filter(|b| b.len() >= size_of::<BITMAPINFOHEADER>())
        } else {
            None
        };
        let hdrop_path = if png_bytes.is_none() && dib_bytes.is_none() {
            read_clipboard_first_hdrop_image_path()
        } else {
            None
        };
        let bitmap_surface = if png_bytes.is_none() && dib_bytes.is_none() && hdrop_path.is_none() {
            read_clipboard_cf_bitmap()
        } else {
            None
        };

        let _ = CloseClipboard();

        if let Some(bytes) = png_bytes {
            if let Some(loaded) = decode_png_reader(
                std::io::Cursor::new(&bytes),
                DecodeTarget::Full {
                    preserve_alpha: true,
                },
            ) {
                return Some(loaded.surface);
            }
            drop(bytes);
            if dib_bytes.is_none() && OpenClipboard(HWND::default()).is_ok() {
                dib_bytes = read_clipboard_handle_bytes(
                    CF_DIBV5_FORMAT,
                    (MAX_DECODE_FILE_BYTES as usize) * 4,
                )
                .or_else(|| {
                    read_clipboard_handle_bytes(CF_DIB_FORMAT, (MAX_DECODE_FILE_BYTES as usize) * 4)
                })
                .filter(|b| b.len() >= size_of::<BITMAPINFOHEADER>());
                let _ = CloseClipboard();
            }
        }

        if let Some(dib) = dib_bytes {
            if let Some(surf) = decode_cf_dib_bytes(&dib) {
                return Some(surf);
            }
        }

        if let Some(path) = hdrop_path {
            if let Some(surf) = load_editor_surface(&path) {
                return Some(surf);
            }
        }

        bitmap_surface
    }
}

#[inline]
pub(super) fn extract_masked_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let shifted = (pixel & mask) >> shift;
    let max_val = mask >> shift;
    if max_val == 255 {
        shifted as u8
    } else if max_val == 0 {
        0
    } else {
        ((shifted as u64 * 255 + (max_val as u64 / 2)) / (max_val as u64)) as u8
    }
}

pub(super) fn decode_cf_dib_bytes(dib: &[u8]) -> Option<PixelSurface> {
    if dib.len() < size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    let header = unsafe { std::ptr::read_unaligned(dib.as_ptr().cast::<BITMAPINFOHEADER>()) };
    let hdr_size = header.biSize as usize;
    if hdr_size < size_of::<BITMAPINFOHEADER>() || hdr_size > dib.len() {
        return None;
    }
    let width_i = header.biWidth;
    let height_i = header.biHeight;
    if width_i <= 0 || height_i == 0 {
        return None;
    }
    let width = width_i as u32;
    let abs_height_u32 = height_i.unsigned_abs();
    if width > MAX_DECODE_DIMENSION || abs_height_u32 > MAX_DECODE_DIMENSION {
        return None;
    }
    let px_count = (width as usize).checked_mul(abs_height_u32 as usize)?;
    if px_count == 0 || px_count > MAX_DECODE_PIXELS {
        return None;
    }
    let top_down = height_i < 0;
    let bit_count = header.biBitCount;
    let compression = header.biCompression;
    if compression != 0 && compression != 3 {
        return None;
    }
    // `BI_BITFIELDS` (3) with `biSize == 40` puts 3 DWORD channel masks immediately after header;
    // V2/V3/V4/V5 headers (`biSize >= 52`) embed the channel masks at bytes `40..56`.
    let hdr_v1_size = size_of::<BITMAPINFOHEADER>();
    let mask_bytes = if compression == 3 && hdr_size == hdr_v1_size {
        12usize
    } else {
        0usize
    };
    let palette_bytes = if bit_count > 8 && header.biClrUsed > 0 && header.biClrUsed <= 256 {
        (header.biClrUsed as usize).saturating_mul(4)
    } else {
        0usize
    };
    let pixel_offset = hdr_size.checked_add(mask_bytes)?.checked_add(palette_bytes)?;
    if pixel_offset >= dib.len() {
        return None;
    }
    let pixel_data = &dib[pixel_offset..];
    let w = width as usize;
    let h = abs_height_u32 as usize;

    match bit_count {
        32 => {
            let (r_mask, g_mask, b_mask, a_mask) = if compression == 3 {
                if hdr_size != hdr_v1_size && hdr_size < hdr_v1_size + 12 {
                    return None;
                }
                let r = u32::from_le_bytes(dib[hdr_v1_size..hdr_v1_size + 4].try_into().ok()?);
                let g = u32::from_le_bytes(dib[hdr_v1_size + 4..hdr_v1_size + 8].try_into().ok()?);
                let b = u32::from_le_bytes(dib[hdr_v1_size + 8..hdr_v1_size + 12].try_into().ok()?);
                let a = if hdr_size >= hdr_v1_size + 16 {
                    u32::from_le_bytes(dib[hdr_v1_size + 12..hdr_v1_size + 16].try_into().ok()?)
                } else {
                    0
                };
                if r == 0 || g == 0 || b == 0 {
                    return None;
                }
                (r, g, b, a)
            } else {
                (0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000)
            };

            let row_bytes = w.checked_mul(4)?;
            let needed = row_bytes.checked_mul(h)?;
            if pixel_data.len() < needed {
                return None;
            }
            let out_len = px_count.checked_mul(4)?;
            let mut bgra = vec![0u8; out_len];
            let mut any_nonzero_alpha = false;
            let mut any_partial_alpha = false;
            let standard_bgra = (r_mask, g_mask, b_mask) == (0x00FF_0000, 0x0000_FF00, 0x0000_00FF)
                && (a_mask == 0 || a_mask == 0xFF00_0000);

            for dst_y in 0..h {
                let src_y = if top_down { dst_y } else { h - 1 - dst_y };
                let src_row = &pixel_data[src_y * row_bytes..(src_y + 1) * row_bytes];
                let dst_row = &mut bgra[dst_y * row_bytes..(dst_y + 1) * row_bytes];
                if standard_bgra {
                    dst_row.copy_from_slice(src_row);
                    for px in dst_row.chunks_exact_mut(4) {
                        if a_mask == 0 {
                            px[3] = 255;
                        }
                        if px[3] != 0 {
                            any_nonzero_alpha = true;
                        }
                        if px[3] < 255 {
                            any_partial_alpha = true;
                        }
                    }
                } else {
                    for (src_px, dst_px) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                        let val = u32::from_le_bytes([src_px[0], src_px[1], src_px[2], src_px[3]]);
                        dst_px[0] = extract_masked_channel(val, b_mask);
                        dst_px[1] = extract_masked_channel(val, g_mask);
                        dst_px[2] = extract_masked_channel(val, r_mask);
                        let a = if a_mask != 0 {
                            extract_masked_channel(val, a_mask)
                        } else {
                            255
                        };
                        dst_px[3] = a;
                        if a != 0 {
                            any_nonzero_alpha = true;
                        }
                        if a < 255 {
                            any_partial_alpha = true;
                        }
                    }
                }
            }
            if !any_nonzero_alpha || !any_partial_alpha {
                // Legacy 32-bit BI_RGB bitmaps commonly leave the 4th byte zeroed or all-255.
                let mut bgr = Vec::with_capacity(px_count.checked_mul(3)?);
                for px in bgra.chunks_exact(4) {
                    bgr.push(px[0]);
                    bgr.push(px[1]);
                    bgr.push(px[2]);
                }
                Some(PixelSurface {
                    width,
                    height: abs_height_u32,
                    pixels: PixelBuffer::Bgr24(bgr),
                })
            } else {
                Some(PixelSurface {
                    width,
                    height: abs_height_u32,
                    pixels: PixelBuffer::Bgra32(bgra),
                })
            }
        }
        24 => {
            let src_stride = w.checked_mul(3)?.checked_add(3)? & !3;
            let needed = src_stride.checked_mul(h)?;
            if pixel_data.len() < needed {
                return None;
            }
            let mut bgr = Vec::with_capacity(px_count.checked_mul(3)?);
            for dst_y in 0..h {
                let src_y = if top_down { dst_y } else { h - 1 - dst_y };
                let src_row = &pixel_data[src_y * src_stride..src_y * src_stride + w * 3];
                bgr.extend_from_slice(src_row);
            }
            Some(PixelSurface {
                width,
                height: abs_height_u32,
                pixels: PixelBuffer::Bgr24(bgr),
            })
        }
        _ => None,
    }
}



pub(super) unsafe fn alloc_hglobal_copy(bytes: &[u8]) -> Option<HGLOBAL> {
    if bytes.is_empty() {
        return None;
    }
    let hglobal = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?;
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        free_hglobal(hglobal);
        return None;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
    let _ = GlobalUnlock(hglobal);
    Some(hglobal)
}
