use super::CapturedFrame;
use crate::config::{ScreenshotFolderMode, ScreenshotFormat};
use crate::ui_common::to_wide;
use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Write};
use std::mem::size_of;
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{
    GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, MoveFileW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileSaveDialog, IFileSaveDialog, IShellItem, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT,
    FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
};

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GlobalFree(hmem: *mut c_void) -> *mut c_void;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *const crate::ipc::SecurityAttributes,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: isize,
    ) -> isize;
    fn GetFileInformationByHandleEx(
        h_file: isize,
        file_information_class: i32,
        lp_file_information: *mut c_void,
        dw_buffer_size: u32,
    ) -> i32;
    fn CloseHandle(h_object: isize) -> i32;
    fn GetLastError() -> u32;
}

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn DragQueryFileW(hdrop: usize, i_file: u32, lpsz_file: *mut u16, cch: u32) -> u32;
}

#[cfg(windows)]
#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(
        token: *mut usize,
        input: *const GdiplusStartupInput,
        output: *mut c_void,
    ) -> i32;
    fn GdiplusShutdown(token: usize);
    fn GdipCreateBitmapFromFile(filename: *const u16, bitmap: *mut *mut c_void) -> i32;
    fn GdipGetPropertyItemSize(image: *mut c_void, prop_id: u32, size: *mut u32) -> i32;
    fn GdipGetPropertyItem(
        image: *mut c_void,
        prop_id: u32,
        prop_size: u32,
        buffer: *mut c_void,
    ) -> i32;
    fn GdipImageRotateFlip(image: *mut c_void, rf_type: i32) -> i32;
    fn GdipGetImageWidth(image: *mut c_void, width: *mut u32) -> i32;
    fn GdipGetImageHeight(image: *mut c_void, height: *mut u32) -> i32;
    fn GdipBitmapLockBits(
        bitmap: *mut c_void,
        rect: *const GpRect,
        flags: u32,
        format: i32,
        locked_bitmap_data: *mut GpBitmapData,
    ) -> i32;
    fn GdipBitmapUnlockBits(
        bitmap: *mut c_void,
        locked_bitmap_data: *mut GpBitmapData,
    ) -> i32;
    fn GdipDisposeImage(image: *mut c_void) -> i32;
}

#[cfg(windows)]
#[repr(C)]
struct GpPropertyItem {
    id: u32,
    length: u32,
    prop_type: u16,
    value: *mut c_void,
}

#[cfg(windows)]
const GP_PROPERTY_TAG_ORIENTATION: u32 = 0x0112;
#[cfg(windows)]
const GP_PROPERTY_TAG_TYPE_SHORT: u16 = 3;

#[cfg(windows)]
#[repr(C)]
struct GdiplusStartupInput {
    gdiplus_version: u32,
    debug_event_callback: usize,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[cfg(windows)]
#[repr(C)]
struct GpRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct GpBitmapData {
    width: u32,
    height: u32,
    stride: i32,
    pixel_format: i32,
    scan0: *mut c_void,
    reserved: usize,
}

#[cfg(windows)]
#[repr(C)]
struct FileAttributeTagInfo {
    file_attributes: u32,
    reparse_tag: u32,
}

#[inline]
unsafe fn free_hglobal(h: HGLOBAL) {
    if !h.0.is_null() {
        #[cfg(windows)]
        {
            let _ = GlobalFree(h.0);
        }
    }
}


const RUSSIAN_MONTHS: [&str; 12] = [
    "Январь",
    "Февраль",
    "Март",
    "Апрель",
    "Май",
    "Июнь",
    "Июль",
    "Август",
    "Сентябрь",
    "Октябрь",
    "Ноябрь",
    "Декабрь",
];

const CF_BITMAP_FORMAT: u32 = 2;
const CF_DIB_FORMAT: u32 = 8;
const CF_UNICODETEXT_FORMAT: u32 = 13;
const CF_HDROP_FORMAT: u32 = 15;
const CF_DIBV5_FORMAT: u32 = 17;
const CLIPBOARD_OPEN_RETRIES: u32 = 10;
const CLIPBOARD_RETRY_DELAY_MS: u64 = 12;
const MAX_DECODE_FILE_BYTES: u64 = 64 * 1024 * 1024; // 64 MiB safety cap
const MAX_DECODE_DIMENSION: u32 = 16_384;
/// 64 MP safety cap (~256 MiB BGRA) prevents crafted PNG/WebP/JPEG headers from triggering OOM.
const MAX_DECODE_PIXELS: usize = 64_000_000;
const GP_IMAGE_LOCK_MODE_READ: u32 = 1;
const GP_PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;

const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;
const FILE_SHARE_ALL: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0004;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_TAG_INFO_CLASS: i32 = 9;
const INVALID_HANDLE_VAL: isize = -1;
/// Bit 29 (`IsReparseTagNameSurrogate`) marks symlinks, junctions, and mount points.
const REPARSE_TAG_NAME_SURROGATE_BIT: u32 = 0x2000_0000;
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_SHARING_VIOLATION: u32 = 32;
const ERROR_LOCK_VIOLATION: u32 = 33;
const ERROR_FILE_EXISTS: u32 = 80;
const ERROR_ALREADY_EXISTS: u32 = 183;

/// Sanitizes an executable file name into a safe NTFS filename stem without `.exe` (fallback `"unknown"`).
pub(crate) fn sanitize_process_stem(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "unknown".into();
    }
    // Strip any path prefix if present, then strip `.exe` case-insensitively.
    let base = trimmed
        .rsplit(|c| c == '\\' || c == '/')
        .next()
        .unwrap_or(trimmed);
    let bytes = base.as_bytes();
    let stem = if bytes.len() > 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".exe") {
        &base[..bytes.len() - 4]
    } else {
        base
    };

    let mut clean = String::with_capacity(stem.len().min(48));
    let mut prev_underscore = false;
    for ch in stem.chars() {
        if clean.chars().count() >= 48 {
            break;
        }
        if ch.is_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            clean.push(ch);
            prev_underscore = ch == '_';
        } else if !prev_underscore && !clean.is_empty() {
            clean.push('_');
            prev_underscore = true;
        }
    }

    let final_stem = clean.trim_matches(|c| c == '.' || c == '_' || c == '-');
    if final_stem.is_empty() || is_windows_reserved_name(final_stem) {
        "unknown".into()
    } else {
        final_stem.to_string()
    }
}

fn is_windows_reserved_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

#[inline]
pub(crate) fn format_from_path(path: &Path, fallback: ScreenshotFormat) -> ScreenshotFormat {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => ScreenshotFormat::Png,
        Some("webp") => ScreenshotFormat::WebP,
        Some("jpg") | Some("jpeg") => ScreenshotFormat::Jpeg,
        _ => fallback,
    }
}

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
fn bgra_to_rgb(bgra: &[u8]) -> Vec<u8> {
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
fn bgra_to_rgb_over_bg(bgra: &[u8], bg: (u8, u8, u8)) -> Vec<u8> {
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
fn bgra_to_rgba(bgra: &[u8]) -> Vec<u8> {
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

fn encode_webp(frame: &CapturedFrame, quality: u8) -> Option<Vec<u8>> {
    if !frame.is_valid() {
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

fn encode_jpeg(frame: &CapturedFrame, quality: u8) -> Option<Vec<u8>> {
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

/// Compact CPU pixel storage keeping opaque images at 3 bytes/px (`Bgr24`, 25% smaller than BGRA)
/// and upgrading to 4 bytes/px (`Bgra32`) only when semi-transparent pixels are actually present.
pub(crate) enum PixelBuffer {
    Bgr24(Vec<u8>),
    Bgra32(Vec<u8>),
}

/// Top-down image surface stored in compact BGR24 or BGRA32 layout.
pub(crate) struct PixelSurface {
    pub width: u32,
    pub height: u32,
    pub pixels: PixelBuffer,
}

impl PixelSurface {
    #[inline]
    pub(crate) fn is_valid(&self) -> bool {
        if self.width == 0 || self.height == 0 {
            return false;
        }
        let Some(px_count) = (self.width as usize).checked_mul(self.height as usize) else {
            return false;
        };
        let bpp = self.bytes_per_pixel();
        px_count
            .checked_mul(bpp)
            .is_some_and(|needed| self.as_bytes().len() >= needed)
    }

    #[inline]
    pub(crate) fn bytes_per_pixel(&self) -> usize {
        match self.pixels {
            PixelBuffer::Bgr24(_) => 3,
            PixelBuffer::Bgra32(_) => 4,
        }
    }

    #[inline]
    pub(crate) fn as_bytes(&self) -> &[u8] {
        match &self.pixels {
            PixelBuffer::Bgr24(v) | PixelBuffer::Bgra32(v) => v,
        }
    }

    pub(crate) fn rotate_90(&self, clockwise: bool) -> Option<Self> {
        if !self.is_valid() {
            return None;
        }
        let old_w = self.width as usize;
        let old_h = self.height as usize;
        let new_w = old_h;
        let new_h = old_w;
        let bpp = self.bytes_per_pixel();
        let total = new_w.checked_mul(new_h)?.checked_mul(bpp)?;
        let mut out = vec![0u8; total];
        let src = self.as_bytes();
        let old_row = old_w * bpp;
        let new_row = new_w * bpp;

        if clockwise {
            for y in 0..old_h {
                let nx_off = (old_h - 1 - y) * bpp;
                let src_row = y * old_row;
                for x in 0..old_w {
                    let src_off = src_row + x * bpp;
                    let dst_off = x * new_row + nx_off;
                    out[dst_off..dst_off + bpp].copy_from_slice(&src[src_off..src_off + bpp]);
                }
            }
        } else {
            for y in 0..old_h {
                let nx_off = y * bpp;
                let src_row = y * old_row;
                for x in 0..old_w {
                    let src_off = src_row + x * bpp;
                    let dst_off = (old_w - 1 - x) * new_row + nx_off;
                    out[dst_off..dst_off + bpp].copy_from_slice(&src[src_off..src_off + bpp]);
                }
            }
        }

        let pixels = match self.pixels {
            PixelBuffer::Bgr24(_) => PixelBuffer::Bgr24(out),
            PixelBuffer::Bgra32(_) => PixelBuffer::Bgra32(out),
        };
        Some(Self {
            width: new_w as u32,
            height: new_h as u32,
            pixels,
        })
    }

    pub(crate) fn rotate_180_in_place(&mut self) {
        if !self.is_valid() {
            return;
        }
        let bpp = match self.pixels {
            PixelBuffer::Bgr24(_) => 3,
            PixelBuffer::Bgra32(_) => 4,
        };
        let px_count = (self.width as usize).saturating_mul(self.height as usize);
        let data = match &mut self.pixels {
            PixelBuffer::Bgr24(v) | PixelBuffer::Bgra32(v) => v,
        };
        if data.len() < px_count * bpp {
            return;
        }
        let mut lo = 0usize;
        let mut hi = px_count.saturating_sub(1);
        while lo < hi {
            let a = lo * bpp;
            let b = hi * bpp;
            for c in 0..bpp {
                data.swap(a + c, b + c);
            }
            lo += 1;
            hi -= 1;
        }
    }

    pub(crate) fn rotate_quarters(mut self, quarters: u8) -> Option<Self> {
        match quarters & 3 {
            0 => Some(self),
            1 => self.rotate_90(true),
            2 => {
                self.rotate_180_in_place();
                Some(self)
            }
            3 => self.rotate_90(false),
            _ => Some(self),
        }
    }

    pub(crate) fn flip_horizontal_in_place(&mut self) {
        if !self.is_valid() || self.width < 2 {
            return;
        }
        let w = self.width as usize;
        let h = self.height as usize;
        let bpp = match self.pixels {
            PixelBuffer::Bgr24(_) => 3,
            PixelBuffer::Bgra32(_) => 4,
        };
        let row_bytes = w * bpp;
        let data = match &mut self.pixels {
            PixelBuffer::Bgr24(v) | PixelBuffer::Bgra32(v) => v,
        };
        if data.len() < row_bytes * h {
            return;
        }
        for y in 0..h {
            let row = &mut data[y * row_bytes..(y + 1) * row_bytes];
            let mut lo = 0usize;
            let mut hi = w - 1;
            while lo < hi {
                let a = lo * bpp;
                let b = hi * bpp;
                for c in 0..bpp {
                    row.swap(a + c, b + c);
                }
                lo += 1;
                hi -= 1;
            }
        }
    }

    pub(crate) fn flip_vertical_in_place(&mut self) {
        if !self.is_valid() || self.height < 2 {
            return;
        }
        let w = self.width as usize;
        let h = self.height as usize;
        let bpp = match self.pixels {
            PixelBuffer::Bgr24(_) => 3,
            PixelBuffer::Bgra32(_) => 4,
        };
        let row_bytes = w * bpp;
        let data = match &mut self.pixels {
            PixelBuffer::Bgr24(v) | PixelBuffer::Bgra32(v) => v,
        };
        if data.len() < row_bytes * h {
            return;
        }
        let half = h / 2;
        for y in 0..half {
            let top_start = y * row_bytes;
            let bot_start = (h - 1 - y) * row_bytes;
            let (first, second) = data.split_at_mut(bot_start);
            first[top_start..top_start + row_bytes].swap_with_slice(&mut second[..row_bytes]);
        }
    }

    /// Resizes the surface to `(new_w, new_h)` using bilinear interpolation.
    pub(crate) fn resize_bilinear(&self, new_w: u32, new_h: u32) -> Option<Self> {
        if !self.is_valid()
            || new_w == 0
            || new_h == 0
            || new_w > MAX_DECODE_DIMENSION
            || new_h > MAX_DECODE_DIMENSION
        {
            return None;
        }
        let px_count = (new_w as usize).checked_mul(new_h as usize)?;
        if px_count > MAX_DECODE_PIXELS {
            return None;
        }
        let bpp = self.bytes_per_pixel();
        let total_bytes = px_count.checked_mul(bpp)?;
        let src_w = self.width as usize;
        let src_h = self.height as usize;
        let dst_w = new_w as usize;
        let dst_h = new_h as usize;

        if src_w == dst_w && src_h == dst_h {
            let cloned = self.as_bytes()[..total_bytes].to_vec();
            let pixels = match self.pixels {
                PixelBuffer::Bgr24(_) => PixelBuffer::Bgr24(cloned),
                PixelBuffer::Bgra32(_) => PixelBuffer::Bgra32(cloned),
            };
            return Some(Self {
                width: new_w,
                height: new_h,
                pixels,
            });
        }

        let src = self.as_bytes();
        let mut out = vec![0u8; total_bytes];
        let src_stride = src_w * bpp;
        let dst_stride = dst_w * bpp;
        let scale_x = src_w as f32 / dst_w as f32;
        let scale_y = src_h as f32 / dst_h as f32;
        let max_sx = (src_w - 1) as f32;
        let max_sy = (src_h - 1) as f32;

        // Precompute horizontal sampling taps once per output column.
        let mut x0s = Vec::with_capacity(dst_w);
        let mut x1s = Vec::with_capacity(dst_w);
        let mut fx_w = Vec::with_capacity(dst_w);
        for dx in 0..dst_w {
            let sx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_sx);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(src_w - 1);
            x0s.push(x0 * bpp);
            x1s.push(x1 * bpp);
            fx_w.push(sx - x0 as f32);
        }

        for dy in 0..dst_h {
            let sy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_sy);
            let y0 = sy.floor() as usize;
            let y1 = (y0 + 1).min(src_h - 1);
            let fy = sy - y0 as f32;
            let inv_fy = 1.0 - fy;
            let row0 = y0 * src_stride;
            let row1 = y1 * src_stride;
            let dst_row = dy * dst_stride;

            for dx in 0..dst_w {
                let fx = fx_w[dx];
                let inv_fx = 1.0 - fx;
                let w00 = inv_fx * inv_fy;
                let w10 = fx * inv_fy;
                let w01 = inv_fx * fy;
                let w11 = fx * fy;

                let o00 = row0 + x0s[dx];
                let o10 = row0 + x1s[dx];
                let o01 = row1 + x0s[dx];
                let o11 = row1 + x1s[dx];
                let d = dst_row + dx * bpp;

                for c in 0..bpp {
                    let v = src[o00 + c] as f32 * w00
                        + src[o10 + c] as f32 * w10
                        + src[o01 + c] as f32 * w01
                        + src[o11 + c] as f32 * w11;
                    out[d + c] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }

        let pixels = match self.pixels {
            PixelBuffer::Bgr24(_) => PixelBuffer::Bgr24(out),
            PixelBuffer::Bgra32(_) => PixelBuffer::Bgra32(out),
        };
        Some(Self {
            width: new_w,
            height: new_h,
            pixels,
        })
    }
}

/// Image loaded for interactive display in Image Viewer: carries true source dimensions
/// alongside a screen-bounded display proxy (or full native surface for smaller files).
pub(crate) struct ViewerLoadedImage {
    pub orig_width: u32,
    pub orig_height: u32,
    pub surface: PixelSurface,
    pub is_full_res: bool,
}

#[derive(Clone, Copy)]
enum DecodeTarget {
    Full { preserve_alpha: bool },
    FitLimits { max_dim: u32, max_pixels: usize, preserve_alpha: bool },
    FitBox { max_w: u32, max_h: u32, preserve_alpha: bool },
}

impl DecodeTarget {
    #[inline]
    fn preserve_alpha(self) -> bool {
        match self {
            Self::Full { preserve_alpha }
            | Self::FitLimits { preserve_alpha, .. }
            | Self::FitBox { preserve_alpha, .. } => preserve_alpha,
        }
    }

    fn resolve_dims(self, orig_w: u32, orig_h: u32) -> (u32, u32, bool) {
        match self {
            Self::Full { .. } => (orig_w, orig_h, true),
            Self::FitLimits {
                max_dim,
                max_pixels,
                ..
            } => fit_viewer_proxy_dimensions(orig_w, orig_h, max_dim, max_pixels),
            Self::FitBox { max_w, max_h, .. } => {
                let (dw, dh) = fit_dimensions_aspect(orig_w, orig_h, max_w, max_h);
                let is_full = dw == orig_w && dh == orig_h;
                (dw, dh, is_full)
            }
        }
    }
}

#[inline]
fn fit_dimensions_aspect(orig_w: u32, orig_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let sw = orig_w.max(1) as f64;
    let sh = orig_h.max(1) as f64;
    let scale = (max_w.max(1) as f64 / sw)
        .min(max_h.max(1) as f64 / sh)
        .min(1.0);
    let dst_w = ((sw * scale).round() as u32).clamp(1, max_w.max(1));
    let dst_h = ((sh * scale).round() as u32).clamp(1, max_h.max(1));
    (dst_w, dst_h)
}

fn fit_viewer_proxy_dimensions(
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

struct CompactPixelSink {
    width: u32,
    height: u32,
    preserve_alpha: bool,
    is_bgra: bool,
    rows_written: u32,
    data: Vec<u8>,
}

impl CompactPixelSink {
    fn new(width: u32, height: u32, preserve_alpha: bool) -> Option<Self> {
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

    fn push_bgra_row(&mut self, row: &[u8]) -> bool {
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

    fn finish(self) -> Option<PixelSurface> {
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
struct StreamingDownscaler {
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

enum StreamingRowSink {
    Direct(CompactPixelSink),
    Downscale(StreamingDownscaler),
}

impl StreamingRowSink {
    fn new(orig_w: u32, orig_h: u32, target: DecodeTarget) -> Option<(Self, bool)> {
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

    fn push_bgra_row(&mut self, row: &[u8]) -> bool {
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

    fn finish(self) -> Option<PixelSurface> {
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

fn load_surface_inner(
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
            decode_with_gdiplus_surface(path, opaque_target)
        }
        "bmp" | "dib" | "gif" | "tif" | "tiff" | "ico" if allow_all_viewer_exts => {
            decode_with_gdiplus_surface(path, target)
        }
        _ => None,
    }
}

fn decode_png_file(path: &Path, target: DecodeTarget) -> Option<ViewerLoadedImage> {
    let file = File::open(path).ok()?;
    let reader = BufReader::with_capacity(64 * 1024, file);
    decode_png_reader(reader, target)
}

fn decode_png_reader<R: std::io::Read>(read: R, target: DecodeTarget) -> Option<ViewerLoadedImage> {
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

fn decode_webp_file(path: &Path, target: DecodeTarget) -> Option<ViewerLoadedImage> {
    let bytes = fs::read(path).ok()?;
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

    let surface = sink.finish()?;
    Some(ViewerLoadedImage {
        orig_width: w,
        orig_height: h,
        surface,
        is_full_res,
    })
}

/// Applies the EXIF Orientation tag (`0x0112`) if present on a GDI+ image (JPEG/TIFF camera photos).
#[cfg(windows)]
unsafe fn apply_gdiplus_exif_orientation(bitmap: *mut c_void) {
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
fn decode_with_gdiplus_surface(path: &Path, target: DecodeTarget) -> Option<ViewerLoadedImage> {
    const BAND_ROWS: u32 = 64;
    let wide = to_wide(&path.to_string_lossy());
    unsafe {
        let mut token: usize = 0;
        let input = GdiplusStartupInput {
            gdiplus_version: 1,
            debug_event_callback: 0,
            suppress_background_thread: 0,
            suppress_external_codecs: 0,
        };
        if GdiplusStartup(&mut token, &input, std::ptr::null_mut()) != 0 {
            return None;
        }

        struct GdiplusGuard(usize);
        impl Drop for GdiplusGuard {
            fn drop(&mut self) {
                unsafe {
                    GdiplusShutdown(self.0);
                }
            }
        }
        let _gp_guard = GdiplusGuard(token);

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

        apply_gdiplus_exif_orientation(bitmap);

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
                || bmp_data.scan0.is_null()
            {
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
fn decode_with_gdiplus_surface(_path: &Path, _target: DecodeTarget) -> Option<ViewerLoadedImage> {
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

#[inline]
fn composite_px_over_bg(b: u8, g: u8, r: u8, a: u8, bg: (u8, u8, u8)) -> (u8, u8, u8) {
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

fn encode_png_surface(surface: &PixelSurface, composite_bg: Option<(u8, u8, u8)>) -> Option<Vec<u8>> {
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

fn encode_rgb_bytes(
    rgb: &[u8],
    width: u32,
    height: u32,
    format: ScreenshotFormat,
    quality: u8,
) -> Option<Vec<u8>> {
    match format {
        ScreenshotFormat::WebP => {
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

/// Allocates a bottom-up 32-bit `CF_DIB` `HGLOBAL` (`BITMAPINFOHEADER` + BGRA rows) directly
/// into movable clipboard memory without an intermediate heap `Vec<u8>`.
unsafe fn alloc_cf_dib_hglobal_surface(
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

unsafe fn alloc_cf_dib_hglobal(frame: &CapturedFrame) -> Option<HGLOBAL> {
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

unsafe fn clipboard_commit_hglobals(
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

unsafe fn read_clipboard_handle_bytes(format_id: u32, max_bytes: usize) -> Option<Vec<u8>> {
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
unsafe fn read_clipboard_first_hdrop_image_path() -> Option<PathBuf> {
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
unsafe fn read_clipboard_first_hdrop_image_path() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
unsafe fn read_clipboard_cf_bitmap() -> Option<PixelSurface> {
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
    let h = bmp.bmHeight.abs();
    if w <= 0 || h <= 0 {
        return None;
    }
    let width = w as u32;
    let height = h as u32;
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
            biHeight: -h,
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
unsafe fn read_clipboard_cf_bitmap() -> Option<PixelSurface> {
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
fn extract_masked_channel(pixel: u32, mask: u32) -> u8 {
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

fn decode_cf_dib_bytes(dib: &[u8]) -> Option<PixelSurface> {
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

/// Opens a native Windows Save File dialog (`IFileSaveDialog`) for exporting edited images
/// as PNG, WebP, or JPEG. Callers MUST NOT hold any `RefCell` borrow across this modal call.
pub(crate) fn pick_save_image_dialog(
    owner: HWND,
    default_stem: &str,
    default_format: ScreenshotFormat,
) -> Option<(PathBuf, ScreenshotFormat)> {
    unsafe {
        let hr_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let should_uninit = hr_init.is_ok();

        struct ComUninitGuard(bool);
        impl Drop for ComUninitGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe {
                        CoUninitialize();
                    }
                }
            }
        }
        let _com_guard = ComUninitGuard(should_uninit);

        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM)
            .ok()?;

        let filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("PNG с прозрачностью (*.png)"),
                pszSpec: w!("*.png"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("WebP (*.webp)"),
                pszSpec: w!("*.webp"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("JPEG (*.jpg; *.jpeg)"),
                pszSpec: w!("*.jpg;*.jpeg"),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);

        let (type_idx, default_ext, ext_str) = match default_format {
            ScreenshotFormat::Png => (1u32, w!("png"), "png"),
            ScreenshotFormat::WebP => (2u32, w!("webp"), "webp"),
            ScreenshotFormat::Jpeg => (3u32, w!("jpg"), "jpg"),
        };
        let _ = dialog.SetFileTypeIndex(type_idx);
        let _ = dialog.SetDefaultExtension(default_ext);

        let stem_clean = if default_stem.trim().is_empty() {
            "easilith_edit"
        } else {
            default_stem.trim()
        };
        let fname_wide = to_wide(&format!("{stem_clean}.{ext_str}"));
        let _ = dialog.SetFileName(PCWSTR(fname_wide.as_ptr()));

        if dialog.Show(owner).is_err() {
            return None;
        }

        let chosen_idx = dialog.GetFileTypeIndex().unwrap_or(type_idx);
        let fallback_fmt = match chosen_idx {
            2 => ScreenshotFormat::WebP,
            3 => ScreenshotFormat::Jpeg,
            _ => ScreenshotFormat::Png,
        };

        let item: IShellItem = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));

        let text = path_str?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut path = PathBuf::from(trimmed);
        if path.extension().is_none() {
            let ext = match fallback_fmt {
                ScreenshotFormat::Png => "png",
                ScreenshotFormat::WebP => "webp",
                ScreenshotFormat::Jpeg => "jpg",
            };
            path.set_extension(ext);
        }
        let fmt = format_from_path(&path, fallback_fmt);
        Some((path, fmt))
    }
}

/// Validates target extension/path safety and atomically writes an exported image file.
pub(crate) fn save_image_atomic(target_path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if !is_allowed_screenshot_extension(target_path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Поддерживаются только расширения .png, .webp, .jpg и .jpeg",
        ));
    }
    overwrite_screenshot_atomic(target_path, bytes)
}

unsafe fn alloc_hglobal_copy(bytes: &[u8]) -> Option<HGLOBAL> {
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

/// Atomically writes screenshot bytes into either:
/// - `ByProcessAndMonth`: `<root_dir>\<ИмяПроцесса>\<ГГГГ-ММ>\<ГГГГ-ММ-ДД_ЧЧ-ММ-СС>_<ИмяПроцесса>.<ext>`
/// - `ByMonth`: `<root_dir>\<Месяц.Год>\<ГГГГ-ММ-ДД_ЧЧ-ММ-СС>_<ИмяПроцесса>.<ext>`
/// with full symlink / reparse-point & TOCTOU protection on every directory level.
pub(crate) fn save_screenshot_organized_atomic(
    root_dir: &Path,
    format: ScreenshotFormat,
    folder_mode: ScreenshotFolderMode,
    process_stem: &str,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    validate_or_create_safe_dir(root_dir)?;

    let st = unsafe { GetLocalTime() };
    let clean_proc = sanitize_process_stem(process_stem);
    let month_clamped = st.wMonth.clamp(1, 12);

    let (proc_dir, target_dir) = match folder_mode {
        ScreenshotFolderMode::ByProcessAndMonth => {
            let proc_dir = root_dir.join(&clean_proc);
            validate_or_create_safe_dir(&proc_dir)?;
            let month_folder = format!("{:04}-{:02}", st.wYear, month_clamped);
            let month_dir = proc_dir.join(month_folder);
            validate_or_create_safe_dir(&month_dir)?;
            (Some(proc_dir), month_dir)
        }
        ScreenshotFolderMode::ByMonth => {
            let month_idx = (month_clamped - 1) as usize;
            let month_folder = format!("{}.{:04}", RUSSIAN_MONTHS[month_idx], st.wYear);
            let month_dir = root_dir.join(month_folder);
            validate_or_create_safe_dir(&month_dir)?;
            (None, month_dir)
        }
    };

    let stem = format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}_{}",
        st.wYear, month_clamped, st.wDay, st.wHour, st.wMinute, st.wSecond, clean_proc
    );

    let tmp_path = stage_temp_file(&target_dir, ".easilith_shot_", bytes)?;

    // Re-verify every directory level immediately before atomic rename (TOCTOU mitigation).
    let dir_check = verify_real_non_reparse_dir(root_dir)
        .and_then(|_| {
            if let Some(ref pdir) = proc_dir {
                verify_real_non_reparse_dir(pdir)
            } else {
                Ok(())
            }
        })
        .and_then(|_| verify_real_non_reparse_dir(&target_dir));
    if let Err(err) = dir_check {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    let ext = format.extension();
    let tmp_wide = to_wide(&tmp_path.to_string_lossy());

    for suffix in 0u32..100 {
        let final_name = if suffix == 0 {
            format!("{}.{}", stem, ext)
        } else {
            format!("{}_{:02}.{}", stem, suffix, ext)
        };
        let final_path = target_dir.join(final_name);

        if fs::symlink_metadata(&final_path).is_ok() {
            continue;
        }

        let final_wide = to_wide(&final_path.to_string_lossy());
        let mut collided = false;

        for lock_retry in 0u32..6 {
            let rename_res =
                unsafe { MoveFileW(PCWSTR(tmp_wide.as_ptr()), PCWSTR(final_wide.as_ptr())) };
            if rename_res.is_ok() {
                return Ok(final_path);
            }

            #[cfg(windows)]
            let err_code = unsafe { GetLastError() };
            #[cfg(not(windows))]
            let err_code = ERROR_ALREADY_EXISTS;

            if err_code == ERROR_ALREADY_EXISTS || err_code == ERROR_FILE_EXISTS {
                collided = true;
                break;
            }
            if matches!(
                err_code,
                ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION | ERROR_ACCESS_DENIED
            ) && lock_retry < 5
            {
                thread::sleep(Duration::from_millis(20));
                continue;
            }

            let _ = fs::remove_file(&tmp_path);
            return Err(std::io::Error::from_raw_os_error(err_code as i32));
        }

        if !collided {
            break;
        }
    }

    let _ = fs::remove_file(&tmp_path);
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Не удалось атомарно сохранить файл скриншота без перезаписи",
    ))
}

/// Atomically overwrites an existing screenshot file in place (used by the Annotation Editor
/// "Сохранить" action so edited screenshots never leave duplicates in History).
pub(crate) fn overwrite_screenshot_atomic(target_path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = target_path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Некорректный путь целевого скриншота",
        )
    })?;
    validate_or_create_safe_dir(parent)?;
    if fs::symlink_metadata(target_path).is_ok() {
        verify_safe_existing_file(target_path)?;
    }

    let tmp_path = stage_temp_file(parent, ".easilith_edit_", bytes)?;

    if let Err(err) = verify_real_non_reparse_dir(parent).and_then(|_| {
        if fs::symlink_metadata(target_path).is_ok() {
            verify_safe_existing_file(target_path)
        } else {
            Ok(())
        }
    }) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    let tmp_wide = to_wide(&tmp_path.to_string_lossy());
    let target_wide = to_wide(&target_path.to_string_lossy());

    for lock_retry in 0u32..8 {
        let res = unsafe {
            MoveFileExW(
                PCWSTR(tmp_wide.as_ptr()),
                PCWSTR(target_wide.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if res.is_ok() {
            return Ok(());
        }

        #[cfg(windows)]
        let err_code = unsafe { GetLastError() };
        #[cfg(not(windows))]
        let err_code = ERROR_ACCESS_DENIED;

        if matches!(
            err_code,
            ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION | ERROR_ACCESS_DENIED
        ) && lock_retry < 7
        {
            thread::sleep(Duration::from_millis(25));
            continue;
        }

        let _ = fs::remove_file(&tmp_path);
        return Err(std::io::Error::from_raw_os_error(err_code as i32));
    }

    let _ = fs::remove_file(&tmp_path);
    Err(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "Не удалось атомарно перезаписать файл скриншота",
    ))
}

fn stage_temp_file(dir: &Path, prefix: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    for attempt in 0u32..16 {
        let tmp_candidate = dir.join(format!("{}{}_{:x}_{}.tmp", prefix, pid, nanos, attempt));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(windows)]
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);

        match opts.open(&tmp_candidate) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&tmp_candidate);
                    return Err(err);
                }
                drop(file);
                return Ok(tmp_candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Не удалось создать временный файл скриншота",
    ))
}

pub(crate) fn is_dangerous_reparse_path(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return match query_reparse_tag(path, meta.is_dir()) {
                Some(tag) => {
                    tag == 0
                        || (tag & REPARSE_TAG_NAME_SURROGATE_BIT) != 0
                        || tag == IO_REPARSE_TAG_SYMLINK
                        || tag == IO_REPARSE_TAG_MOUNT_POINT
                }
                None => true,
            };
        }
    }
    false
}

pub(crate) fn is_allowed_screenshot_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("png") | Some("webp") | Some("jpg") | Some("jpeg")
    )
}

pub(crate) fn is_supported_image_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("png")
            | Some("webp")
            | Some("jpg")
            | Some("jpeg")
            | Some("jfif")
            | Some("bmp")
            | Some("dib")
            | Some("gif")
            | Some("tif")
            | Some("tiff")
            | Some("ico")
    )
}

pub(crate) fn verify_safe_screenshot_file(path: &Path) -> std::io::Result<()> {
    if !is_allowed_screenshot_extension(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Неподдерживаемое расширение файла скриншота",
        ));
    }
    verify_safe_ancestors_and_file(path)
}

pub(crate) fn verify_safe_image_file(path: &Path) -> std::io::Result<()> {
    if !is_supported_image_extension(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Неподдерживаемое расширение файла изображения",
        ));
    }
    verify_safe_ancestors_and_file(path)
}

fn verify_safe_ancestors_and_file(path: &Path) -> std::io::Result<()> {
    let mut ancestor = path.parent();
    while let Some(cur) = ancestor {
        if cur.as_os_str().is_empty() || cur.parent().is_none() {
            break;
        }
        if fs::symlink_metadata(cur).is_ok() {
            verify_real_non_reparse_dir(cur)?;
        }
        ancestor = cur.parent();
    }
    verify_safe_existing_file(path)
}

pub(crate) fn verify_safe_existing_file(path: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || is_dangerous_reparse_path(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Файл является символической ссылкой или точкой перенаправления",
        ));
    }
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Указанный путь не является файлом",
        ));
    }
    Ok(())
}

pub(crate) fn validate_or_create_safe_dir(dir: &Path) -> std::io::Result<()> {
    let mut ancestor = dir.parent();
    while let Some(cur) = ancestor {
        if cur.as_os_str().is_empty() || cur.parent().is_none() {
            break;
        }
        if fs::symlink_metadata(cur).is_ok() {
            verify_real_non_reparse_dir(cur)?;
        }
        ancestor = cur.parent();
    }

    match fs::symlink_metadata(dir) {
        Ok(_) => verify_real_non_reparse_dir(dir),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir)?;
            verify_real_non_reparse_dir(dir)
        }
        Err(e) => Err(e),
    }
}

pub(crate) fn verify_real_non_reparse_dir(dir: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() || is_dangerous_reparse_path(dir) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Целевая папка является символической ссылкой или точкой соединения (junction)",
        ));
    }
    if !meta.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Указанный путь не является каталогом",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn query_reparse_tag(path: &Path, is_dir: bool) -> Option<u32> {
    let wide = to_wide(&path.to_string_lossy());
    let flags = if is_dir {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    } else {
        FILE_FLAG_OPEN_REPARSE_POINT
    };
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            0,
        );
        if handle == INVALID_HANDLE_VAL || handle == 0 {
            return None;
        }
        let mut info = FileAttributeTagInfo {
            file_attributes: 0,
            reparse_tag: 0,
        };
        let ok = GetFileInformationByHandleEx(
            handle,
            FILE_ATTRIBUTE_TAG_INFO_CLASS,
            (&mut info as *mut FileAttributeTagInfo).cast(),
            size_of::<FileAttributeTagInfo>() as u32,
        ) != 0;
        let _ = CloseHandle(handle);
        if ok {
            Some(info.reparse_tag)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bgr24_2x3() -> PixelSurface {
        // 2x3 pixels, each pixel tagged as [x, y, 99]
        let mut data = Vec::new();
        for y in 0u8..3 {
            for x in 0u8..2 {
                data.extend_from_slice(&[x, y, 99]);
            }
        }
        PixelSurface {
            width: 2,
            height: 3,
            pixels: PixelBuffer::Bgr24(data),
        }
    }

    fn px_at(surf: &PixelSurface, x: u32, y: u32) -> &[u8] {
        let bpp = surf.bytes_per_pixel();
        let off = (y as usize * surf.width as usize + x as usize) * bpp;
        &surf.as_bytes()[off..off + bpp]
    }

    #[test]
    fn pixel_surface_rotate_90_cw_and_ccw_and_180() {
        let surf = sample_bgr24_2x3();

        // 90 deg clockwise: 2x3 -> 3x2, (x, y) -> (h - 1 - y, x)
        let cw = surf.rotate_90(true).expect("rotate 90 cw");
        assert_eq!(cw.width, 3);
        assert_eq!(cw.height, 2);
        assert_eq!(px_at(&cw, 2, 0), &[0, 0, 99]); // (0,0) -> (2,0)
        assert_eq!(px_at(&cw, 0, 0), &[0, 2, 99]); // (0,2) -> (0,0)
        assert_eq!(px_at(&cw, 0, 1), &[1, 2, 99]); // (1,2) -> (0,1)

        // 90 deg counter-clockwise: 2x3 -> 3x2, (x, y) -> (y, w - 1 - x)
        let ccw = surf.rotate_90(false).expect("rotate 90 ccw");
        assert_eq!(ccw.width, 3);
        assert_eq!(ccw.height, 2);
        assert_eq!(px_at(&ccw, 0, 1), &[0, 0, 99]); // (0,0) -> (0,1)
        assert_eq!(px_at(&ccw, 2, 0), &[1, 2, 99]); // (1,2) -> (2,0)

        // 180 deg in-place on Bgra32 surface
        let mut bgra_data = Vec::new();
        for i in 0u8..6 {
            bgra_data.extend_from_slice(&[i, i * 10, 200, 128]);
        }
        let mut s180 = PixelSurface {
            width: 3,
            height: 2,
            pixels: PixelBuffer::Bgra32(bgra_data),
        };
        s180.rotate_180_in_place();
        assert_eq!(px_at(&s180, 0, 0), &[5, 50, 200, 128]);
        assert_eq!(px_at(&s180, 2, 1), &[0, 0, 200, 128]);

        // 4 clockwise quarter turns equals identity
        let mut round = sample_bgr24_2x3();
        for _ in 0..4 {
            round = round.rotate_90(true).unwrap();
        }
        assert_eq!(round.width, 2);
        assert_eq!(round.height, 3);
        assert_eq!(round.as_bytes(), surf.as_bytes());

        // rotate_quarters(2) matches rotate_180_in_place
        let q2 = sample_bgr24_2x3().rotate_quarters(2).unwrap();
        let mut direct_180 = sample_bgr24_2x3();
        direct_180.rotate_180_in_place();
        assert_eq!(q2.as_bytes(), direct_180.as_bytes());
    }

    #[test]
    fn pixel_surface_flip_h_v_and_resize_bilinear() {
        let mut h = sample_bgr24_2x3();
        h.flip_horizontal_in_place();
        assert_eq!(px_at(&h, 0, 0), &[1, 0, 99]);
        assert_eq!(px_at(&h, 1, 0), &[0, 0, 99]);
        assert_eq!(px_at(&h, 0, 2), &[1, 2, 99]);
        h.flip_horizontal_in_place();
        assert_eq!(h.as_bytes(), sample_bgr24_2x3().as_bytes());

        let mut v = sample_bgr24_2x3();
        v.flip_vertical_in_place();
        assert_eq!(px_at(&v, 0, 0), &[0, 2, 99]);
        assert_eq!(px_at(&v, 1, 2), &[1, 0, 99]);
        v.flip_vertical_in_place();
        assert_eq!(v.as_bytes(), sample_bgr24_2x3().as_bytes());

        // Uniform color surface resizes identically
        let solid = PixelSurface {
            width: 4,
            height: 2,
            pixels: PixelBuffer::Bgra32(vec![10, 80, 200, 255].repeat(8)),
        };
        let resized = solid.resize_bilinear(8, 5).expect("resize bilinear");
        assert_eq!(resized.width, 8);
        assert_eq!(resized.height, 5);
        assert_eq!(px_at(&resized, 0, 0), &[10, 80, 200, 255]);
        assert_eq!(px_at(&resized, 7, 4), &[10, 80, 200, 255]);
        assert!(solid.resize_bilinear(0, 5).is_none());
    }
}

