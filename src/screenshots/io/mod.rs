mod clipboard;
mod decode;
mod encode;
mod fs_safe;
mod meta_anim;

pub(crate) use meta_anim::{
    is_likely_animated_image, load_animated_image, read_image_metadata, AnimatedImageData,
    ImageMetadata,
};
use meta_anim::{
    apply_exif_orientation_to_surface, decode_with_wic_surface, extract_exif_orientation_from_bytes,
};
pub(crate) use encode::encode_frame;
pub(crate) use encode::encode_png;
pub(crate) use encode::encode_png_with_compression;
use encode::composite_px_over_bg;
use encode::encode_png_surface;
pub(crate) use encode::encode_surface;
use decode::fit_dimensions_aspect;
use decode::fit_viewer_proxy_dimensions;
pub(crate) use decode::load_screenshot_surface;
pub(crate) use decode::load_screenshot_thumbnail;
pub(crate) use decode::load_viewer_image_proxy;
pub(crate) use decode::load_viewer_image_full;
pub(crate) use decode::load_editor_surface;
use decode::decode_png_reader;
pub(crate) use decode::downscale_bgra_aspect_fit;
pub(crate) use clipboard::copy_surface_to_clipboard;
pub(crate) use clipboard::copy_frame_to_clipboard;
pub(crate) use clipboard::copy_text_to_clipboard;
pub(crate) use clipboard::read_surface_from_clipboard;
pub(crate) use fs_safe::pick_save_image_dialog;
pub(crate) use fs_safe::save_image_atomic;
pub(crate) use fs_safe::save_screenshot_organized_atomic;
pub(crate) use fs_safe::is_dangerous_reparse_path;
pub(crate) use fs_safe::is_dangerous_reparse_with_meta;
pub(crate) use fs_safe::is_allowed_screenshot_extension;
pub(crate) use fs_safe::is_supported_image_extension;
pub(crate) use fs_safe::verify_safe_screenshot_file;
pub(crate) use fs_safe::verify_safe_image_file;
pub(crate) use fs_safe::verify_safe_existing_file;
pub(crate) use fs_safe::validate_or_create_safe_dir;
pub(crate) use fs_safe::verify_real_non_reparse_dir;

use super::CapturedFrame;
use crate::config::{ScreenshotCompression, ScreenshotFolderMode, ScreenshotFormat};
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
struct GdiplusSessionState {
    ref_count: usize,
    token: usize,
}

#[cfg(windows)]
static GDIPLUS_SESSION: std::sync::Mutex<GdiplusSessionState> =
    std::sync::Mutex::new(GdiplusSessionState {
        ref_count: 0,
        token: 0,
    });

/// Process-wide reference-counted GDI+ session guard.
/// Serializes `GdiplusStartup`/`GdiplusShutdown` across concurrent decoder threads while
/// still shutting GDI+ down immediately once the last active decoder drops (On-Demand Drop).
#[cfg(windows)]
pub(super) struct GdiplusSessionGuard;

#[cfg(windows)]
impl GdiplusSessionGuard {
    pub(super) fn acquire() -> Option<Self> {
        let mut guard = GDIPLUS_SESSION
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.ref_count == 0 {
            let mut token: usize = 0;
            let input = GdiplusStartupInput {
                gdiplus_version: 1,
                debug_event_callback: 0,
                suppress_background_thread: 0,
                suppress_external_codecs: 0,
            };
            // SAFETY: Serialized by `GDIPLUS_SESSION`; initializes GDI+ once for active users.
            if unsafe { GdiplusStartup(&mut token, &input, std::ptr::null_mut()) } != 0 {
                return None;
            }
            guard.token = token;
        }
        guard.ref_count = guard.ref_count.saturating_add(1);
        Some(Self)
    }
}

#[cfg(windows)]
impl Drop for GdiplusSessionGuard {
    fn drop(&mut self) {
        let mut guard = GDIPLUS_SESSION
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.ref_count == 0 {
            return;
        }
        guard.ref_count -= 1;
        if guard.ref_count == 0 {
            let token = guard.token;
            guard.token = 0;
            if token != 0 {
                // SAFETY: Last active GDI+ user has already disposed its GDI+ handles and
                // `GDIPLUS_SESSION` serializes shutdown against concurrent startup attempts.
                unsafe {
                    GdiplusShutdown(token);
                }
            }
        }
    }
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
const MAX_DECODE_FILE_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB safety cap
const MAX_DECODE_DIMENSION: u32 = 32_768;
/// 100 MP safety cap (~381 MiB BGRA) allows large photos and tall scrolling captures while guarding against OOM.
const MAX_DECODE_PIXELS: usize = 100_000_000;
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

    #[test]
    fn png_compression_profiles_are_strictly_lossless_and_compact() {
        // 64x64 UI-like image with 4 distinct colors -> triggers Indexed PLTE on Balanced/Max.
        let w = 64u32;
        let h = 64u32;
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        let palette: [[u8; 4]; 4] = [
            [30, 30, 34, 255],
            [240, 240, 245, 255],
            [255, 130, 50, 255],
            [70, 180, 90, 255],
        ];
        for y in 0..h {
            for x in 0..w {
                let idx = (((x / 8) + (y / 8)) % 4) as usize;
                bgra.extend_from_slice(&palette[idx]);
            }
        }
        let frame = CapturedFrame {
            width: w,
            height: h,
            bgra: bgra.clone(),
            bounds: windows::Win32::Foundation::RECT::default(),
            dpi: 96,
        };

        let png_fast =
            encode_frame(&frame, ScreenshotFormat::Png, 90, ScreenshotCompression::Fast)
                .expect("fast png");
        let png_bal = encode_frame(
            &frame,
            ScreenshotFormat::Png,
            90,
            ScreenshotCompression::Balanced,
        )
        .expect("balanced png");
        let png_max =
            encode_frame(&frame, ScreenshotFormat::Png, 90, ScreenshotCompression::Max)
                .expect("max png");

        assert!(png_max.len() <= png_fast.len());
        assert!(png_bal.len() <= png_fast.len());

        for encoded in [&png_fast, &png_bal, &png_max] {
            let decoded = decode_png_reader(
                std::io::Cursor::new(encoded),
                DecodeTarget::Full {
                    preserve_alpha: false,
                },
            )
            .expect("decode lossless png");
            assert_eq!(decoded.orig_width, w);
            assert_eq!(decoded.orig_height, h);
            let mut expected_bgr = Vec::with_capacity((w * h * 3) as usize);
            for px in bgra.chunks_exact(4) {
                expected_bgr.extend_from_slice(&px[..3]);
            }
            assert_eq!(decoded.surface.as_bytes(), expected_bgr.as_slice());
        }

        // Pure grayscale frame -> triggers Grayscale PNG on Balanced/Max with bit-exact output.
        let mut gray_bgra = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let v = ((x * 3 + y * 2) & 0xFF) as u8;
                gray_bgra.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let gray_frame = CapturedFrame {
            width: w,
            height: h,
            bgra: gray_bgra.clone(),
            bounds: windows::Win32::Foundation::RECT::default(),
            dpi: 96,
        };
        let gray_png = encode_frame(
            &gray_frame,
            ScreenshotFormat::Png,
            90,
            ScreenshotCompression::Max,
        )
        .expect("grayscale png");
        let decoded_gray = decode_png_reader(
            std::io::Cursor::new(&gray_png),
            DecodeTarget::Full {
                preserve_alpha: false,
            },
        )
        .expect("decode grayscale png");
        let mut expected_gray_bgr = Vec::with_capacity((w * h * 3) as usize);
        for px in gray_bgra.chunks_exact(4) {
            expected_gray_bgr.extend_from_slice(&px[..3]);
        }
        assert_eq!(decoded_gray.surface.as_bytes(), expected_gray_bgr.as_slice());

        // Colorful frame (>256 unique colors) -> triggers RGB bail-out path with bit-exact output.
        let mut rich_bgra = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                rich_bgra.extend_from_slice(&[
                    (x * 4) as u8,
                    (y * 4) as u8,
                    ((x + y) * 2) as u8,
                    255,
                ]);
            }
        }
        let rich_frame = CapturedFrame {
            width: w,
            height: h,
            bgra: rich_bgra.clone(),
            bounds: windows::Win32::Foundation::RECT::default(),
            dpi: 96,
        };
        let mut expected_rich_bgr = Vec::with_capacity((w * h * 3) as usize);
        for px in rich_bgra.chunks_exact(4) {
            expected_rich_bgr.extend_from_slice(&px[..3]);
        }
        for comp in ScreenshotCompression::ALL {
            let encoded =
                encode_frame(&rich_frame, ScreenshotFormat::Png, 90, comp).expect("rich png");
            let decoded = decode_png_reader(
                std::io::Cursor::new(&encoded),
                DecodeTarget::Full {
                    preserve_alpha: false,
                },
            )
            .expect("decode rich png");
            assert_eq!(decoded.surface.as_bytes(), expected_rich_bgr.as_slice());
        }

        // Small 12x12 (<256 px) 4-color UI icon -> exercises small indexed PNG path.
        let sw = 12u32;
        let sh = 12u32;
        let mut small_bgr = Vec::with_capacity((sw * sh * 3) as usize);
        for y in 0..sh {
            for x in 0..sw {
                let p = palette[(((x / 3) + (y / 3)) % 4) as usize];
                small_bgr.extend_from_slice(&p[..3]);
            }
        }
        let mut bgr_surface = PixelSurface {
            width: sw,
            height: sh,
            pixels: PixelBuffer::Bgr24(small_bgr.clone()),
        };
        let small_png = encode_surface(
            &mut bgr_surface,
            ScreenshotFormat::Png,
            90,
            ScreenshotCompression::Max,
        )
        .expect("small bgr24 png");
        let decoded_small = decode_png_reader(
            std::io::Cursor::new(&small_png),
            DecodeTarget::Full {
                preserve_alpha: false,
            },
        )
        .expect("decode small bgr24 png");
        assert_eq!(decoded_small.surface.as_bytes(), small_bgr.as_slice());

        // Semi-transparent Bgra32 surface -> preserves alpha channel bit-exact on PNG Max.
        let mut alpha_bgra = vec![20u8, 120, 220, 255, 40, 80, 160, 128, 10, 30, 50, 0, 90, 90, 90, 255];
        let mut alpha_surface = PixelSurface {
            width: 2,
            height: 2,
            pixels: PixelBuffer::Bgra32(alpha_bgra.clone()),
        };
        let alpha_png = encode_surface(
            &mut alpha_surface,
            ScreenshotFormat::Png,
            90,
            ScreenshotCompression::Max,
        )
        .expect("rgba png");
        let decoded_alpha = decode_png_reader(
            std::io::Cursor::new(&alpha_png),
            DecodeTarget::Full {
                preserve_alpha: true,
            },
        )
        .expect("decode rgba png");
        assert_eq!(decoded_alpha.surface.as_bytes(), alpha_bgra.as_slice());
        // Opaque Bgra32 surface -> strips alpha losslessly and decodes bit-exact.
        for px in alpha_bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let mut opaque_surface = PixelSurface {
            width: 2,
            height: 2,
            pixels: PixelBuffer::Bgra32(alpha_bgra.clone()),
        };
        let opaque_png = encode_surface(
            &mut opaque_surface,
            ScreenshotFormat::Png,
            90,
            ScreenshotCompression::Max,
        )
        .expect("opaque bgra32 png");
        let decoded_opaque = decode_png_reader(
            std::io::Cursor::new(&opaque_png),
            DecodeTarget::Full {
                preserve_alpha: false,
            },
        )
        .expect("decode opaque bgra32 png");
        let expected_opaque_bgr: Vec<u8> = alpha_bgra
            .chunks_exact(4)
            .flat_map(|px| [px[0], px[1], px[2]])
            .collect();
        assert_eq!(decoded_opaque.surface.as_bytes(), expected_opaque_bgr.as_slice());

        // WebP (lossless bit-exact & lossy) and JPEG must succeed for every compression level.
        let expected_rgb: Vec<u8> = bgra
            .chunks_exact(4)
            .flat_map(|px| [px[2], px[1], px[0]])
            .collect();
        for comp in ScreenshotCompression::ALL {
            let webp_ll = encode_frame(&frame, ScreenshotFormat::WebP, 100, comp)
                .expect("webp lossless");
            let dec = webp::Decoder::new(&webp_ll)
                .decode()
                .expect("decode webp lossless");
            assert_eq!(dec.width(), w);
            assert_eq!(dec.height(), h);
            let bpp = if dec.is_alpha() { 4 } else { 3 };
            let decoded_rgb: Vec<u8> = dec
                .chunks_exact(bpp)
                .flat_map(|px| [px[0], px[1], px[2]])
                .collect();
            assert_eq!(decoded_rgb, expected_rgb);

            assert!(encode_frame(&frame, ScreenshotFormat::WebP, 85, comp).is_some());
            assert!(encode_frame(&frame, ScreenshotFormat::Jpeg, 90, comp).is_some());
        }
    }
}

