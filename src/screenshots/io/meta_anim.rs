#[cfg(windows)]
use super::decode::CompactPixelSink;
use super::decode::StreamingRowSink;
use super::*;
use std::io::{Read, Seek, SeekFrom};

const MAX_METADATA_READ_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ANIM_FRAMES: usize = 240;
const MAX_ANIM_DIM: u32 = 1920;
const MAX_ANIM_TOTAL_PIXELS: usize = 36_000_000;

/// Lightweight image metadata parsed lazily for the Image Viewer info drawer.
#[derive(Debug, Clone, Default)]
pub(crate) struct ImageMetadata {
    pub format_label: String,
    pub width: u32,
    pub height: u32,
    pub bit_depth: Option<u8>,
    pub has_alpha: Option<bool>,
    pub orientation: u16,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub date_taken: Option<String>,
    pub exposure: Option<String>,
    pub aperture: Option<String>,
    pub iso: Option<u32>,
    pub focal_length: Option<String>,
    pub software: Option<String>,
    pub frame_count: u32,
    pub anim_duration_ms: u64,
}

impl ImageMetadata {
    pub(crate) fn orientation_label(&self) -> &'static str {
        match self.orientation {
            1 => "1 (Нормальная)",
            2 => "2 (Отражено по гор.)",
            3 => "3 (Поворот 180°)",
            4 => "4 (Отражено по верт.)",
            5 => "5 (Транспонировано)",
            6 => "6 (Поворот 90° CW)",
            7 => "7 (Поперечно)",
            8 => "8 (Поворот 270° CW)",
            _ => "1 (Нормальная)",
        }
    }
}

/// Single decoded animation frame stored in compact `PixelSurface`.
pub(crate) struct AnimFrame {
    pub delay_ms: u32,
    pub surface: PixelSurface,
}

/// Bounded in-RAM animation sequence for GIF / WebP playback in Image Viewer.
pub(crate) struct AnimatedImageData {
    pub width: u32,
    pub height: u32,
    #[allow(dead_code)]
    pub loop_count: u32,
    pub frames: Vec<AnimFrame>,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct RawGuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[cfg(windows)]
const FRAME_DIMENSION_TIME: RawGuid = RawGuid {
    data1: 0x6AED_BD6D,
    data2: 0x3FB5,
    data3: 0x418A,
    data4: [0x83, 0xA6, 0x7F, 0x45, 0x22, 0x9D, 0xC8, 0x72],
};

#[cfg(windows)]
const CLSID_WIC_IMAGING_FACTORY: RawGuid = RawGuid {
    data1: 0xCACA_F262,
    data2: 0x9370,
    data3: 0x4615,
    data4: [0xA1, 0x3B, 0x9F, 0x55, 0x39, 0xDA, 0x4C, 0x0A],
};

#[cfg(windows)]
const IID_IWIC_IMAGING_FACTORY: RawGuid = RawGuid {
    data1: 0xEC5E_C8A9,
    data2: 0xC395,
    data3: 0x4314,
    data4: [0x9C, 0x77, 0x54, 0xD7, 0xA9, 0x35, 0xFF, 0x70],
};

#[cfg(windows)]
const GUID_WIC_PIXEL_FORMAT_32BPP_BGRA: RawGuid = RawGuid {
    data1: 0x6FDD_C324,
    data2: 0x4E03,
    data3: 0x4BFE,
    data4: [0xB1, 0x85, 0x3D, 0x77, 0x76, 0x8D, 0xC9, 0x0F],
};

#[cfg(windows)]
const GP_PROPERTY_TAG_FRAME_DELAY: u32 = 0x5100;
#[cfg(windows)]
const GP_PROPERTY_TAG_LOOP_COUNT: u32 = 0x5101;
#[cfg(windows)]
const GP_PROPERTY_TAG_TYPE_LONG: u16 = 4;

#[cfg(windows)]
#[repr(C)]
struct WicRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[cfg(windows)]
#[link(name = "ole32")]
extern "system" {
    fn CoCreateInstance(
        rclsid: *const RawGuid,
        p_unk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const RawGuid,
        ppv: *mut *mut c_void,
    ) -> i32;
}

#[cfg(windows)]
#[link(name = "gdiplus")]
extern "system" {
    fn GdipImageGetFrameDimensionsCount(image: *mut c_void, count: *mut u32) -> i32;
    fn GdipImageGetFrameCount(
        image: *mut c_void,
        dimension_id: *const RawGuid,
        count: *mut u32,
    ) -> i32;
    fn GdipImageSelectActiveFrame(
        image: *mut c_void,
        dimension_id: *const RawGuid,
        frame_index: u32,
    ) -> i32;
}

#[cfg(windows)]
struct ComPtr(*mut c_void);

#[cfg(windows)]
impl ComPtr {
    #[inline]
    unsafe fn vtable_fn(&self, idx: usize) -> *const c_void {
        let vtbl = *(self.0 as *const *const *const c_void);
        *vtbl.add(idx)
    }
}

#[cfg(windows)]
impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let release: extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(self.vtable_fn(2));
                release(self.0);
            }
        }
    }
}

/// Applies EXIF orientation tag (2..=8) directly onto a decoded `PixelSurface`.
pub(super) fn apply_exif_orientation_to_surface(
    mut surface: PixelSurface,
    orientation: u16,
) -> PixelSurface {
    match orientation {
        2 => {
            surface.flip_horizontal_in_place();
            surface
        }
        3 => {
            surface.rotate_180_in_place();
            surface
        }
        4 => {
            surface.flip_vertical_in_place();
            surface
        }
        5 => {
            if let Some(mut r) = surface.rotate_90(true) {
                r.flip_horizontal_in_place();
                r
            } else {
                surface
            }
        }
        6 => surface.rotate_90(true).unwrap_or(surface),
        7 => {
            if let Some(mut r) = surface.rotate_90(false) {
                r.flip_horizontal_in_place();
                r
            } else {
                surface
            }
        }
        8 => surface.rotate_90(false).unwrap_or(surface),
        _ => surface,
    }
}

/// Reads basic format/dimension/EXIF/animation metadata lazily from disk without decoding pixels.
pub(crate) fn read_image_metadata(path: &Path) -> Option<ImageMetadata> {
    if verify_safe_image_file(path).is_err() {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let file_size = meta.len();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let mut out = ImageMetadata {
        format_label: match ext.as_str() {
            "jpg" | "jpeg" | "jfif" => "JPEG".to_string(),
            "png" => "PNG".to_string(),
            "webp" => "WebP".to_string(),
            "gif" => "GIF".to_string(),
            "bmp" | "dib" => "BMP".to_string(),
            "tif" | "tiff" => "TIFF".to_string(),
            "ico" => "ICO".to_string(),
            "avif" => "AVIF".to_string(),
            "jxl" => "JPEG XL".to_string(),
            "heic" | "heif" => "HEIF / HEIC".to_string(),
            _ => ext.to_ascii_uppercase(),
        },
        orientation: 1,
        frame_count: 1,
        ..Default::default()
    };

    if file_size == 0 {
        return Some(out);
    }

    let read_cap = file_size.min(MAX_METADATA_READ_BYTES) as usize;
    let mut file = File::open(path).ok()?;
    match ext.as_str() {
        "png" => {
            parse_png_metadata(&mut file, read_cap, &mut out);
        }
        "jpg" | "jpeg" | "jfif" => {
            let mut buf = Vec::new();
            let _ = Read::by_ref(&mut file)
                .take(read_cap.min(2 * 1024 * 1024) as u64)
                .read_to_end(&mut buf);
            parse_jpeg_exif_metadata(&buf, &mut out);
        }
        "webp" => {
            let mut buf = Vec::new();
            let _ = Read::by_ref(&mut file)
                .take(read_cap as u64)
                .read_to_end(&mut buf);
            parse_webp_metadata(&buf, &mut out);
        }
        "gif" => {
            let mut buf = Vec::new();
            let _ = Read::by_ref(&mut file)
                .take(read_cap as u64)
                .read_to_end(&mut buf);
            parse_gif_metadata(&buf, &mut out);
        }
        "tif" | "tiff" => {
            let mut buf = Vec::new();
            let _ = Read::by_ref(&mut file)
                .take(read_cap.min(2 * 1024 * 1024) as u64)
                .read_to_end(&mut buf);
            parse_tiff_exif(&buf, &mut out);
        }
        _ => {
            // Try scanning ISOBMFF/BMFF Exif box for AVIF/HEIF/HEIC if small enough.
            if matches!(ext.as_str(), "avif" | "heic" | "heif") {
                let mut buf = Vec::new();
                let _ = Read::by_ref(&mut file)
                    .take(read_cap.min(512 * 1024) as u64)
                    .read_to_end(&mut buf);
                if let Some(pos) = find_bytes(&buf, b"Exif\0\0") {
                    if pos + 6 < buf.len() {
                        parse_tiff_exif(&buf[pos + 6..], &mut out);
                    }
                }
            }
        }
    }

    if out.orientation == 0 || out.orientation > 8 {
        out.orientation = 1;
    }
    Some(out)
}

/// Fast EXIF orientation lookup (1..=8) used by `decode_webp_file` and WIC fallback.
pub(super) fn extract_exif_orientation_from_bytes(ext: &str, bytes: &[u8]) -> u16 {
    let mut meta = ImageMetadata {
        orientation: 1,
        ..Default::default()
    };
    match ext {
        "webp" => parse_webp_metadata(bytes, &mut meta),
        "jpg" | "jpeg" | "jfif" => parse_jpeg_exif_metadata(bytes, &mut meta),
        "tif" | "tiff" => parse_tiff_exif(bytes, &mut meta),
        _ => {}
    }
    if (1..=8).contains(&meta.orientation) {
        meta.orientation
    } else {
        1
    }
}

pub(super) fn extract_exif_orientation_from_file(path: &Path) -> u16 {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let Ok(mut f) = File::open(path) else {
        return 1;
    };
    let mut buf = Vec::new();
    let _ = Read::by_ref(&mut f).take(512 * 1024).read_to_end(&mut buf);
    if matches!(ext.as_str(), "avif" | "heic" | "heif") {
        if let Some(pos) = find_bytes(&buf, b"Exif\0\0") {
            let mut m = ImageMetadata {
                orientation: 1,
                ..Default::default()
            };
            if pos + 6 < buf.len() {
                parse_tiff_exif(&buf[pos + 6..], &mut m);
                return m.orientation;
            }
        }
        return 1;
    }
    extract_exif_orientation_from_bytes(&ext, &buf)
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_png_metadata(file: &mut File, max_bytes: usize, out: &mut ImageMetadata) {
    let mut sig = [0u8; 8];
    if file.read_exact(&mut sig).is_err() || &sig != b"\x89PNG\r\n\x1a\n" {
        return;
    }
    let mut consumed = 8usize;
    while consumed + 12 <= max_bytes {
        let mut hdr = [0u8; 8];
        if file.read_exact(&mut hdr).is_err() {
            break;
        }
        let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
        let kind = &hdr[4..8];
        consumed = consumed.saturating_add(8);

        if kind == b"IHDR" && len == 13 {
            let mut ihdr = [0u8; 13];
            if file.read_exact(&mut ihdr).is_err() {
                break;
            }
            out.width = u32::from_be_bytes([ihdr[0], ihdr[1], ihdr[2], ihdr[3]]);
            out.height = u32::from_be_bytes([ihdr[4], ihdr[5], ihdr[6], ihdr[7]]);
            out.bit_depth = Some(ihdr[8]);
            out.has_alpha = Some(matches!(ihdr[9], 4 | 6));
            let _ = file.seek(SeekFrom::Current(4)); // skip CRC
            consumed = consumed.saturating_add(17);
            continue;
        }
        if kind == b"eXIf" && len >= 8 && len <= 256 * 1024 {
            let mut exif = vec![0u8; len];
            if file.read_exact(&mut exif).is_ok() {
                parse_tiff_exif(&exif, out);
            }
            let _ = file.seek(SeekFrom::Current(4));
            consumed = consumed.saturating_add(len + 4);
            continue;
        }
        if kind == b"IEND" {
            break;
        }
        if kind == b"acTL" && len == 8 {
            let mut actl = [0u8; 8];
            if file.read_exact(&mut actl).is_ok() {
                let fc = u32::from_be_bytes([actl[0], actl[1], actl[2], actl[3]]);
                if fc > 1 {
                    out.frame_count = fc;
                }
            }
            let _ = file.seek(SeekFrom::Current(4));
            consumed = consumed.saturating_add(12);
            continue;
        }
        // Skip chunk payload + CRC (stop early on bogus oversized chunks).
        if len > max_bytes {
            break;
        }
        let skip = (len as i64).saturating_add(4);
        if file.seek(SeekFrom::Current(skip)).is_err() {
            break;
        }
        consumed = consumed.saturating_add(len.saturating_add(4));
    }
}

fn parse_jpeg_exif_metadata(bytes: &[u8], out: &mut ImageMetadata) {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return;
    }
    let mut pos = 2usize;
    while pos + 4 <= bytes.len() {
        if bytes[pos] != 0xFF {
            pos += 1;
            continue;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xD9 || marker == 0xDA {
            break; // EOI or SOS
        }
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if pos + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > bytes.len() {
            break;
        }
        let seg = &bytes[pos + 2..pos + seg_len];
        if marker == 0xE1 && seg.len() >= 14 && &seg[..6] == b"Exif\0\0" {
            parse_tiff_exif(&seg[6..], out);
        } else if matches!(marker, 0xC0 | 0xC1 | 0xC2) && seg.len() >= 7 {
            out.bit_depth = Some(seg[0]);
            out.height = u16::from_be_bytes([seg[1], seg[2]]) as u32;
            out.width = u16::from_be_bytes([seg[3], seg[4]]) as u32;
            out.has_alpha = Some(false);
        }
        pos += seg_len;
    }
}

fn parse_webp_metadata(bytes: &[u8], out: &mut ImageMetadata) {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return;
    }
    let mut pos = 12usize;
    let mut frame_count = 0u32;
    let mut total_ms = 0u64;
    let mut has_vp8x_anim = false;
    while pos + 8 <= bytes.len() {
        let fourcc = &bytes[pos..pos + 4];
        let chunk_len =
            u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]])
                as usize;
        let data_start = pos + 8;
        let Some(data_end) = data_start.checked_add(chunk_len) else {
            break;
        };
        if data_end > bytes.len() {
            break;
        }
        let payload = &bytes[data_start..data_end];
        match fourcc {
            b"VP8X" if payload.len() >= 10 => {
                let flags = payload[0];
                out.has_alpha = Some((flags & 0x10) != 0);
                has_vp8x_anim = (flags & 0x02) != 0;
                out.width = 1 + (payload[4] as u32 | ((payload[5] as u32) << 8) | ((payload[6] as u32) << 16));
                out.height = 1 + (payload[7] as u32 | ((payload[8] as u32) << 8) | ((payload[9] as u32) << 16));
            }
            b"ANMF" if payload.len() >= 16 => {
                frame_count = frame_count.saturating_add(1);
                let dur = payload[12] as u32
                    | ((payload[13] as u32) << 8)
                    | ((payload[14] as u32) << 16);
                let clamped = if dur < 20 { 100 } else { dur };
                total_ms = total_ms.saturating_add(clamped as u64);
            }
            b"EXIF" if payload.len() >= 8 => {
                let tiff_slice = if payload.len() >= 14 && &payload[..6] == b"Exif\0\0" {
                    &payload[6..]
                } else {
                    payload
                };
                parse_tiff_exif(tiff_slice, out);
            }
            _ => {}
        }
        pos = data_end.saturating_add(chunk_len & 1);
    }
    if has_vp8x_anim && frame_count > 1 {
        out.frame_count = frame_count;
        out.anim_duration_ms = total_ms;
    }
}

fn parse_gif_metadata(bytes: &[u8], out: &mut ImageMetadata) {
    if bytes.len() < 13 || (&bytes[0..6] != b"GIF87a" && &bytes[0..6] != b"GIF89a") {
        return;
    }
    out.width = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    out.height = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    let packed = bytes[10];
    let gct_flag = (packed & 0x80) != 0;
    let gct_size = if gct_flag {
        3usize * (1usize << ((packed & 0x07) as usize + 1))
    } else {
        0
    };
    let mut pos = 13 + gct_size;
    let mut frames = 0u32;
    let mut total_ms = 0u64;
    let mut pending_delay_ms = 100u64;
    let mut has_transparency = false;

    while pos < bytes.len() {
        let block = bytes[pos];
        pos += 1;
        match block {
            0x3B => break, // Trailer
            0x21 => {
                // Extension
                if pos >= bytes.len() {
                    break;
                }
                let label = bytes[pos];
                pos += 1;
                if label == 0xF9 && pos + 5 < bytes.len() && bytes[pos] == 4 {
                    let gce_packed = bytes[pos + 1];
                    if (gce_packed & 0x01) != 0 {
                        has_transparency = true;
                    }
                    let delay_cs = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]) as u64;
                    let delay_ms = delay_cs * 10;
                    pending_delay_ms = if delay_ms < 20 { 100 } else { delay_ms };
                }
                // Skip sub-blocks
                while pos < bytes.len() {
                    let sz = bytes[pos] as usize;
                    pos += 1;
                    if sz == 0 {
                        break;
                    }
                    pos = pos.saturating_add(sz);
                }
            }
            0x2C => {
                // Image descriptor
                if pos + 9 > bytes.len() {
                    break;
                }
                let l_packed = bytes[pos + 8];
                pos += 9;
                if (l_packed & 0x80) != 0 {
                    let lct = 3usize * (1usize << ((l_packed & 0x07) as usize + 1));
                    pos = pos.saturating_add(lct);
                }
                if pos >= bytes.len() {
                    break;
                }
                pos += 1; // LZW min code size
                while pos < bytes.len() {
                    let sz = bytes[pos] as usize;
                    pos += 1;
                    if sz == 0 {
                        break;
                    }
                    pos = pos.saturating_add(sz);
                }
                frames = frames.saturating_add(1);
                total_ms = total_ms.saturating_add(pending_delay_ms);
                pending_delay_ms = 100;
            }
            _ => break,
        }
    }
    out.has_alpha = Some(has_transparency);
    if frames > 1 {
        out.frame_count = frames;
        out.anim_duration_ms = total_ms;
    }
}

#[inline]
fn read_u16_e(buf: &[u8], off: usize, le: bool) -> Option<u16> {
    let b = buf.get(off..off + 2)?;
    Some(if le {
        u16::from_le_bytes([b[0], b[1]])
    } else {
        u16::from_be_bytes([b[0], b[1]])
    })
}

#[inline]
fn read_u32_e(buf: &[u8], off: usize, le: bool) -> Option<u32> {
    let b = buf.get(off..off + 4)?;
    Some(if le {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    })
}

fn read_exif_ascii(tiff: &[u8], count: usize, value_off: usize, inline_bytes: &[u8]) -> Option<String> {
    let raw = if count <= 4 {
        inline_bytes.get(..count)?
    } else {
        tiff.get(value_off..value_off.checked_add(count)?)?
    };
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let s = String::from_utf8_lossy(&raw[..end]).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn read_exif_rational(tiff: &[u8], off: usize, le: bool) -> Option<(u32, u32)> {
    let num = read_u32_e(tiff, off, le)?;
    let den = read_u32_e(tiff, off + 4, le)?;
    if den == 0 {
        None
    } else {
        Some((num, den))
    }
}

fn parse_tiff_exif(tiff: &[u8], out: &mut ImageMetadata) {
    if tiff.len() < 8 {
        return;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return,
    };
    if read_u16_e(tiff, 2, le) != Some(42) {
        return;
    }
    let Some(ifd0_off) = read_u32_e(tiff, 4, le).map(|v| v as usize) else {
        return;
    };
    let mut exif_ifd_off: Option<usize> = None;
    parse_exif_ifd(tiff, ifd0_off, le, out, &mut exif_ifd_off, 0);
    if let Some(sub_off) = exif_ifd_off {
        let mut ignored = None;
        parse_exif_ifd(tiff, sub_off, le, out, &mut ignored, 1);
    }
}

fn parse_exif_ifd(
    tiff: &[u8],
    ifd_off: usize,
    le: bool,
    out: &mut ImageMetadata,
    exif_ifd_out: &mut Option<usize>,
    depth: u8,
) {
    if depth > 2 {
        return;
    }
    let Some(entry_count) = read_u16_e(tiff, ifd_off, le).map(|v| v as usize) else {
        return;
    };
    let capped = entry_count.min(256);
    for i in 0..capped {
        let Some(base) = ifd_off
            .checked_add(2)
            .and_then(|o| i.checked_mul(12).and_then(|off| o.checked_add(off)))
        else {
            break;
        };
        let Some(end) = base.checked_add(12) else {
            break;
        };
        if end > tiff.len() {
            break;
        }
        let Some(tag) = read_u16_e(tiff, base, le) else {
            break;
        };
        let Some(field_type) = read_u16_e(tiff, base + 2, le) else {
            break;
        };
        let Some(count) = read_u32_e(tiff, base + 4, le).map(|v| v as usize) else {
            break;
        };
        let val_bytes = &tiff[base + 8..base + 12];
        let val_off = read_u32_e(tiff, base + 8, le).unwrap_or(0) as usize;

        match tag {
            0x0112 if field_type == 3 && count >= 1 => {
                if let Some(orient) = read_u16_e(tiff, base + 8, le) {
                    if (1..=8).contains(&orient) {
                        out.orientation = orient;
                    }
                }
            }
            0x0100 if out.width == 0 && (field_type == 3 || field_type == 4) => {
                let w = if field_type == 3 {
                    read_u16_e(tiff, base + 8, le).map(|v| v as u32)
                } else {
                    read_u32_e(tiff, base + 8, le)
                };
                if let Some(w) = w {
                    out.width = w;
                }
            }
            0x0101 if out.height == 0 && (field_type == 3 || field_type == 4) => {
                let h = if field_type == 3 {
                    read_u16_e(tiff, base + 8, le).map(|v| v as u32)
                } else {
                    read_u32_e(tiff, base + 8, le)
                };
                if let Some(h) = h {
                    out.height = h;
                }
            }
            0x010F if field_type == 2 && count <= 128 => {
                out.camera_make = read_exif_ascii(tiff, count, val_off, val_bytes);
            }
            0x0110 if field_type == 2 && count <= 128 => {
                out.camera_model = read_exif_ascii(tiff, count, val_off, val_bytes);
            }
            0x0131 if field_type == 2 && count <= 128 => {
                out.software = read_exif_ascii(tiff, count, val_off, val_bytes);
            }
            0x0132 if out.date_taken.is_none() && field_type == 2 && count <= 64 => {
                out.date_taken = read_exif_ascii(tiff, count, val_off, val_bytes);
            }
            0x9003 if field_type == 2 && count <= 64 => {
                if let Some(dt) = read_exif_ascii(tiff, count, val_off, val_bytes) {
                    out.date_taken = Some(dt);
                }
            }
            0x8769 if depth == 0 && field_type == 4 => {
                *exif_ifd_out = Some(val_off);
            }
            0x829A if field_type == 5 && count >= 1 => {
                if let Some((num, den)) = read_exif_rational(tiff, val_off, le) {
                    if num > 0 {
                        let text = if num < den {
                            let inv = (den as f64 / num as f64).round() as u64;
                            format!("1/{inv} с")
                        } else {
                            let sec = num as f64 / den as f64;
                            if (sec - sec.round()).abs() < 0.05 {
                                format!("{:.0} с", sec)
                            } else {
                                format!("{:.2} с", sec)
                            }
                        };
                        out.exposure = Some(text);
                    }
                }
            }
            0x829D if field_type == 5 && count >= 1 => {
                if let Some((num, den)) = read_exif_rational(tiff, val_off, le) {
                    let f = num as f64 / den as f64;
                    out.aperture = Some(format!("f/{f:.1}"));
                }
            }
            0x8827 if field_type == 3 && count >= 1 => {
                if let Some(iso) = read_u16_e(tiff, base + 8, le) {
                    out.iso = Some(iso as u32);
                }
            }
            0x920A if field_type == 5 && count >= 1 => {
                if let Some((num, den)) = read_exif_rational(tiff, val_off, le) {
                    let mm = num as f64 / den as f64;
                    out.focal_length = Some(if (mm - mm.round()).abs() < 0.05 {
                        format!("{mm:.0} мм")
                    } else {
                        format!("{mm:.1} мм")
                    });
                }
            }
            _ => {}
        }
    }
}

/// Decodes an image via Windows Imaging Component (WIC) with native `IWICBitmapScaler` (Fant)
/// downscaling and automatic embedded ICC -> sRGB `IWICColorTransform`, supporting JPEG, AVIF,
/// HEIC/HEIF, JPEG XL, and system WIC codecs with zero binary bloat.
#[cfg(windows)]
pub(super) fn decode_with_wic_surface(path: &Path, target: DecodeTarget) -> Option<ViewerLoadedImage> {
    const GENERIC_READ: u32 = 0x8000_0000;
    const WIC_DECODE_METADATA_CACHE_ON_DEMAND: u32 = 0;
    const WIC_INTERPOLATION_FANT: u32 = 3;
    const WIC_COLOR_CONTEXT_PROFILE: u32 = 1;
    const BAND_ROWS: u32 = 64;

    let wide = to_wide(&path.to_string_lossy());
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

        let mut factory_raw: *mut c_void = std::ptr::null_mut();
        if CoCreateInstance(
            &CLSID_WIC_IMAGING_FACTORY,
            std::ptr::null_mut(),
            CLSCTX_ALL.0,
            &IID_IWIC_IMAGING_FACTORY,
            &mut factory_raw,
        ) < 0
            || factory_raw.is_null()
        {
            return None;
        }
        let factory = ComPtr(factory_raw);

        // IWICImagingFactory::CreateDecoderFromFilename (slot 3)
        type CreateDecoderFn = extern "system" fn(
            *mut c_void,
            *const u16,
            *const RawGuid,
            u32,
            u32,
            *mut *mut c_void,
        ) -> i32;
        let create_decoder: CreateDecoderFn = std::mem::transmute(factory.vtable_fn(3));
        let mut decoder_raw: *mut c_void = std::ptr::null_mut();
        if create_decoder(
            factory.0,
            wide.as_ptr(),
            std::ptr::null(),
            GENERIC_READ,
            WIC_DECODE_METADATA_CACHE_ON_DEMAND,
            &mut decoder_raw,
        ) < 0
            || decoder_raw.is_null()
        {
            return None;
        }
        let decoder = ComPtr(decoder_raw);

        // IWICBitmapDecoder::GetFrame (slot 13)
        type GetFrameFn = extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
        let get_frame: GetFrameFn = std::mem::transmute(decoder.vtable_fn(13));
        let mut frame_raw: *mut c_void = std::ptr::null_mut();
        if get_frame(decoder.0, 0, &mut frame_raw) < 0 || frame_raw.is_null() {
            return None;
        }
        let frame = ComPtr(frame_raw);

        // IWICBitmapSource::GetSize (slot 3)
        type GetSizeFn = extern "system" fn(*mut c_void, *mut u32, *mut u32) -> i32;
        let get_size: GetSizeFn = std::mem::transmute(frame.vtable_fn(3));
        let mut width = 0u32;
        let mut height = 0u32;
        if get_size(frame.0, &mut width, &mut height) < 0
            || width == 0
            || height == 0
            || width > MAX_DECODE_DIMENSION
            || height > MAX_DECODE_DIMENSION
        {
            return None;
        }
        let px_count = (width as usize).checked_mul(height as usize)?;
        if px_count == 0 || px_count > MAX_DECODE_PIXELS {
            return None;
        }

        let orient = extract_exif_orientation_from_file(path);
        let pre_orient_target = match target {
            DecodeTarget::FitBox {
                max_w,
                max_h,
                preserve_alpha,
            } if matches!(orient, 5..=8) => DecodeTarget::FitBox {
                max_w: max_h,
                max_h: max_w,
                preserve_alpha,
            },
            other => other,
        };
        let (dst_w, dst_h, is_full_res) = pre_orient_target.resolve_dims(width, height);
        let want_scale = dst_w < width || dst_h < height;

        // Optional: check if frame embeds an ICC profile (e.g. Display P3 / AdobeRGB).
        type GetColorContextsFn =
            extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut u32) -> i32;
        type CreateObjFn = extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
        type ColorCtxGetTypeFn = extern "system" fn(*mut c_void, *mut u32) -> i32;
        type ColorCtxInitExifFn = extern "system" fn(*mut c_void, u32) -> i32;
        type ColorXformInitFn = extern "system" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *const RawGuid,
        ) -> i32;
        type ScalerInitFn =
            extern "system" fn(*mut c_void, *mut c_void, u32, u32, u32) -> i32;
        type ConvInitFn = extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const RawGuid,
            u32,
            *mut c_void,
            f64,
            u32,
        ) -> i32;

        let mut src_icc_ctx: Option<ComPtr> = None;
        let get_color_contexts: GetColorContextsFn = std::mem::transmute(frame.vtable_fn(9));
        let mut ctx_count = 0u32;
        if get_color_contexts(frame.0, 0, std::ptr::null_mut(), &mut ctx_count) >= 0
            && ctx_count > 0
            && ctx_count <= 8
        {
            let create_ctx: CreateObjFn = std::mem::transmute(factory.vtable_fn(15));
            let n = ctx_count as usize;
            let mut ctxs: Vec<ComPtr> = Vec::with_capacity(n);
            let mut raw_arr: Vec<*mut c_void> = Vec::with_capacity(n);
            let mut alloc_ok = true;
            for _ in 0..n {
                let mut ctx_raw: *mut c_void = std::ptr::null_mut();
                if create_ctx(factory.0, &mut ctx_raw) >= 0 && !ctx_raw.is_null() {
                    raw_arr.push(ctx_raw);
                    ctxs.push(ComPtr(ctx_raw));
                } else {
                    alloc_ok = false;
                    break;
                }
            }
            if alloc_ok {
                let mut got = 0u32;
                if get_color_contexts(frame.0, n as u32, raw_arr.as_mut_ptr(), &mut got) >= 0 {
                    let count = (got as usize).min(ctxs.len());
                    for ctx in ctxs.into_iter().take(count) {
                        let get_type: ColorCtxGetTypeFn = std::mem::transmute(ctx.vtable_fn(6));
                        let mut ctx_type = 0u32;
                        if get_type(ctx.0, &mut ctx_type) >= 0
                            && ctx_type == WIC_COLOR_CONTEXT_PROFILE
                        {
                            src_icc_ctx = Some(ctx);
                            break;
                        }
                    }
                }
            }
        }

        // 1. Try native WIC Fant downscaling BEFORE color conversion (much faster on 5K/8K).
        let mut pre_scaler: Option<ComPtr> = None;
        let mut wic_scaled = false;
        let mut stage_ptr: *mut c_void = frame.0;
        if want_scale {
            let create_scaler: CreateObjFn = std::mem::transmute(factory.vtable_fn(11));
            let mut scaler_raw: *mut c_void = std::ptr::null_mut();
            if create_scaler(factory.0, &mut scaler_raw) >= 0 && !scaler_raw.is_null() {
                let scaler = ComPtr(scaler_raw);
                let init_scaler: ScalerInitFn = std::mem::transmute(scaler.vtable_fn(8));
                if init_scaler(scaler.0, frame.0, dst_w, dst_h, WIC_INTERPOLATION_FANT) >= 0 {
                    stage_ptr = scaler.0;
                    pre_scaler = Some(scaler);
                    wic_scaled = true;
                }
            }
        }

        // 2. Apply ICC -> sRGB color transform directly to 32bpp BGRA when an ICC profile exists.
        let mut dst_srgb_ctx: Option<ComPtr> = None;
        let mut color_xform: Option<ComPtr> = None;
        let mut format_conv: Option<ComPtr> = None;
        let mut bgra_ptr: *mut c_void = std::ptr::null_mut();

        if let Some(ref src_ctx) = src_icc_ctx {
            let create_ctx: CreateObjFn = std::mem::transmute(factory.vtable_fn(15));
            let create_xform: CreateObjFn = std::mem::transmute(factory.vtable_fn(16));
            let mut dctx_raw: *mut c_void = std::ptr::null_mut();
            if create_ctx(factory.0, &mut dctx_raw) >= 0 && !dctx_raw.is_null() {
                let dctx = ComPtr(dctx_raw);
                let mut xform_raw: *mut c_void = std::ptr::null_mut();
                if create_xform(factory.0, &mut xform_raw) >= 0 && !xform_raw.is_null() {
                    let xform = ComPtr(xform_raw);
                    let init_exif: ColorCtxInitExifFn = std::mem::transmute(dctx.vtable_fn(5));
                    let init_xform: ColorXformInitFn = std::mem::transmute(xform.vtable_fn(8));
                    if init_exif(dctx.0, 1) >= 0
                        && init_xform(
                            xform.0,
                            stage_ptr,
                            src_ctx.0,
                            dctx.0,
                            &GUID_WIC_PIXEL_FORMAT_32BPP_BGRA,
                        ) >= 0
                    {
                        bgra_ptr = xform.0;
                        dst_srgb_ctx = Some(dctx);
                        color_xform = Some(xform);
                    }
                }
            }
        }

        if bgra_ptr.is_null() {
            // IWICImagingFactory::CreateFormatConverter (slot 10)
            let create_conv: CreateObjFn = std::mem::transmute(factory.vtable_fn(10));
            let mut conv_raw: *mut c_void = std::ptr::null_mut();
            if create_conv(factory.0, &mut conv_raw) < 0 || conv_raw.is_null() {
                return None;
            }
            let conv = ComPtr(conv_raw);
            let conv_init: ConvInitFn = std::mem::transmute(conv.vtable_fn(8));
            if conv_init(
                conv.0,
                stage_ptr,
                &GUID_WIC_PIXEL_FORMAT_32BPP_BGRA,
                0,
                std::ptr::null_mut(),
                0.0,
                0,
            ) < 0
            {
                return None;
            }
            bgra_ptr = conv.0;
            format_conv = Some(conv);
        }

        // 3. If pre-scaling failed on an exotic source pixel format, try scaling after BGRA conversion.
        let mut post_scaler: Option<ComPtr> = None;
        let mut final_src_ptr = bgra_ptr;
        if want_scale && !wic_scaled {
            let create_scaler: CreateObjFn = std::mem::transmute(factory.vtable_fn(11));
            let mut scaler_raw: *mut c_void = std::ptr::null_mut();
            if create_scaler(factory.0, &mut scaler_raw) >= 0 && !scaler_raw.is_null() {
                let scaler = ComPtr(scaler_raw);
                let init_scaler: ScalerInitFn = std::mem::transmute(scaler.vtable_fn(8));
                if init_scaler(scaler.0, bgra_ptr, dst_w, dst_h, WIC_INTERPOLATION_FANT) >= 0 {
                    final_src_ptr = scaler.0;
                    post_scaler = Some(scaler);
                    wic_scaled = true;
                }
            }
        }

        // Keep all pipeline COM objects alive until CopyPixels finishes.
        let _keep = (
            &src_icc_ctx,
            &dst_srgb_ctx,
            &pre_scaler,
            &color_xform,
            &format_conv,
            &post_scaler,
        );

        // IWICBitmapSource::CopyPixels (slot 7)
        type CopyPixelsFn =
            extern "system" fn(*mut c_void, *const WicRect, u32, u32, *mut u8) -> i32;
        let final_vtbl = *(final_src_ptr as *const *const *const c_void);
        let copy_pixels: CopyPixelsFn = std::mem::transmute(*final_vtbl.add(7));

        let mut surface = if wic_scaled {
            let mut sink = CompactPixelSink::new(dst_w, dst_h, pre_orient_target.preserve_alpha())?;
            let row_bytes = (dst_w as usize).checked_mul(4)?;
            let max_band_bytes = row_bytes.checked_mul(BAND_ROWS as usize)?;
            let mut band = vec![0u8; max_band_bytes];

            let mut y_start = 0u32;
            while y_start < dst_h {
                let band_h = BAND_ROWS.min(dst_h - y_start);
                let band_bytes = row_bytes.checked_mul(band_h as usize)?;
                let rc = WicRect {
                    x: 0,
                    y: y_start as i32,
                    width: dst_w as i32,
                    height: band_h as i32,
                };
                if copy_pixels(
                    final_src_ptr,
                    &rc,
                    row_bytes as u32,
                    band_bytes as u32,
                    band.as_mut_ptr(),
                ) < 0
                {
                    return None;
                }
                for by in 0..(band_h as usize) {
                    let row = &band[by * row_bytes..(by + 1) * row_bytes];
                    if !sink.push_bgra_row(row) {
                        return None;
                    }
                }
                y_start += band_h;
            }
            sink.finish()?
        } else {
            let (mut sink, _) = StreamingRowSink::new(width, height, pre_orient_target)?;
            let row_bytes = (width as usize).checked_mul(4)?;
            let max_band_bytes = row_bytes.checked_mul(BAND_ROWS as usize)?;
            let mut band = vec![0u8; max_band_bytes];

            let mut y_start = 0u32;
            while y_start < height {
                let band_h = BAND_ROWS.min(height - y_start);
                let band_bytes = row_bytes.checked_mul(band_h as usize)?;
                let rc = WicRect {
                    x: 0,
                    y: y_start as i32,
                    width: width as i32,
                    height: band_h as i32,
                };
                if copy_pixels(
                    final_src_ptr,
                    &rc,
                    row_bytes as u32,
                    band_bytes as u32,
                    band.as_mut_ptr(),
                ) < 0
                {
                    return None;
                }
                for by in 0..(band_h as usize) {
                    let row = &band[by * row_bytes..(by + 1) * row_bytes];
                    if !sink.push_bgra_row(row) {
                        return None;
                    }
                }
                y_start += band_h;
            }
            sink.finish()?
        };

        let (final_w, final_h) = if (2..=8).contains(&orient) {
            surface = apply_exif_orientation_to_surface(surface, orient);
            if matches!(orient, 5..=8) {
                (height, width)
            } else {
                (width, height)
            }
        } else {
            (width, height)
        };

        Some(ViewerLoadedImage {
            orig_width: final_w,
            orig_height: final_h,
            surface,
            is_full_res,
        })
    }
}

#[cfg(not(windows))]
pub(super) fn decode_with_wic_surface(
    _path: &Path,
    _target: DecodeTarget,
) -> Option<ViewerLoadedImage> {
    None
}

/// Fast header-only check that returns `true` only when a `.gif` or `.webp` file actually
/// contains multiple animation frames, avoiding full re-reads of static GIF/WebP files.
pub(crate) fn is_likely_animated_image(path: &Path) -> bool {
    if verify_safe_image_file(path).is_err() {
        return false;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "webp" => {
            let Ok(mut f) = File::open(path) else {
                return false;
            };
            let mut hdr = [0u8; 24];
            if f.read_exact(&mut hdr).is_err() {
                return false;
            }
            &hdr[0..4] == b"RIFF"
                && &hdr[8..12] == b"WEBP"
                && &hdr[12..16] == b"VP8X"
                && (hdr[20] & 0x02) != 0
        }
        "gif" => gif_has_multiple_frames(path),
        _ => false,
    }
}

fn gif_has_multiple_frames(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut hdr = [0u8; 13];
    if f.read_exact(&mut hdr).is_err() {
        return false;
    }
    if &hdr[0..6] != b"GIF87a" && &hdr[0..6] != b"GIF89a" {
        return false;
    }
    let packed = hdr[10];
    if (packed & 0x80) != 0 {
        let gct = 3i64 * (1i64 << ((packed & 0x07) as u32 + 1));
        if f.seek(SeekFrom::Current(gct)).is_err() {
            return false;
        }
    }
    let mut frames = 0u32;
    let mut b = [0u8; 1];
    let mut desc = [0u8; 9];
    // Cap iterations to prevent crafted loops on corrupted files.
    for _ in 0..8192 {
        if f.read_exact(&mut b).is_err() {
            break;
        }
        match b[0] {
            0x3B => break,
            0x21 => {
                // Skip extension label + sub-blocks
                if f.read_exact(&mut b).is_err() {
                    break;
                }
                loop {
                    if f.read_exact(&mut b).is_err() {
                        return frames > 1;
                    }
                    let sz = b[0] as i64;
                    if sz == 0 {
                        break;
                    }
                    if f.seek(SeekFrom::Current(sz)).is_err() {
                        return frames > 1;
                    }
                }
            }
            0x2C => {
                frames += 1;
                if frames > 1 {
                    return true;
                }
                if f.read_exact(&mut desc).is_err() {
                    break;
                }
                let l_packed = desc[8];
                if (l_packed & 0x80) != 0 {
                    let lct = 3i64 * (1i64 << ((l_packed & 0x07) as u32 + 1));
                    if f.seek(SeekFrom::Current(lct)).is_err() {
                        break;
                    }
                }
                // LZW min code size
                if f.read_exact(&mut b).is_err() {
                    break;
                }
                loop {
                    if f.read_exact(&mut b).is_err() {
                        return false;
                    }
                    let sz = b[0] as i64;
                    if sz == 0 {
                        break;
                    }
                    if f.seek(SeekFrom::Current(sz)).is_err() {
                        return false;
                    }
                }
            }
            _ => break,
        }
    }
    frames > 1
}

/// Loads animated GIF or animated WebP frames into a bounded in-RAM sequence.
/// Returns `None` for still images (<= 1 frame) or animations exceeding safety limits.
pub(crate) fn load_animated_image(path: &Path) -> Option<AnimatedImageData> {
    if verify_safe_image_file(path).is_err() {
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
        "gif" => load_animated_gif(path),
        "webp" => load_animated_webp(path),
        _ => None,
    }
}

#[cfg(windows)]
fn load_animated_gif(path: &Path) -> Option<AnimatedImageData> {
    let wide = to_wide(&path.to_string_lossy());
    unsafe {
        let _gp = GdiplusSessionGuard::acquire()?;

        let mut bitmap: *mut c_void = std::ptr::null_mut();
        if GdipCreateBitmapFromFile(wide.as_ptr(), &mut bitmap) != 0 || bitmap.is_null() {
            return None;
        }
        struct BmpGuard(*mut c_void);
        impl Drop for BmpGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        let _ = GdipDisposeImage(self.0);
                    }
                }
            }
        }
        let _bmp = BmpGuard(bitmap);

        let mut dim_count = 0u32;
        if GdipImageGetFrameDimensionsCount(bitmap, &mut dim_count) != 0 || dim_count == 0 {
            return None;
        }

        let mut frame_count = 0u32;
        if GdipImageGetFrameCount(bitmap, &FRAME_DIMENSION_TIME, &mut frame_count) != 0
            || frame_count <= 1
        {
            return None;
        }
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

        let (dst_w, dst_h) = fit_dimensions_aspect(width, height, MAX_ANIM_DIM, MAX_ANIM_DIM);
        let frame_px = (dst_w as usize).checked_mul(dst_h as usize)?;
        if frame_px == 0 || (frame_count as usize) > MAX_ANIM_FRAMES {
            return None;
        }
        if frame_px.saturating_mul(frame_count as usize) > MAX_ANIM_TOTAL_PIXELS {
            return None;
        }

        // Read per-frame delays (centiseconds)
        let mut delays_ms = vec![100u32; frame_count as usize];
        let mut prop_size = 0u32;
        if GdipGetPropertyItemSize(bitmap, GP_PROPERTY_TAG_FRAME_DELAY, &mut prop_size) == 0
            && prop_size as usize >= size_of::<GpPropertyItem>()
            && prop_size <= 64 * 1024
        {
            let words = (prop_size as usize).div_ceil(size_of::<usize>());
            let mut buf = vec![0usize; words];
            if GdipGetPropertyItem(
                bitmap,
                GP_PROPERTY_TAG_FRAME_DELAY,
                prop_size,
                buf.as_mut_ptr().cast::<c_void>(),
            ) == 0
            {
                let item = &*(buf.as_ptr().cast::<GpPropertyItem>());
                let buf_start = buf.as_ptr() as usize;
                let buf_end = buf_start.saturating_add(words * size_of::<usize>());
                let val_addr = item.value as usize;
                if item.id == GP_PROPERTY_TAG_FRAME_DELAY
                    && item.prop_type == GP_PROPERTY_TAG_TYPE_LONG
                    && !item.value.is_null()
                    && val_addr >= buf_start
                {
                    let count = (item.length as usize / 4).min(frame_count as usize);
                    if val_addr.saturating_add(count * 4) <= buf_end {
                        for i in 0..count {
                            let cs = std::ptr::read_unaligned((item.value as *const u32).add(i));
                            let ms = cs.saturating_mul(10);
                            delays_ms[i] = if ms < 20 { 100 } else { ms.min(10_000) };
                        }
                    }
                }
            }
        }

        // Read optional loop count
        let mut loop_count = 0u32;
        let mut loop_size = 0u32;
        if GdipGetPropertyItemSize(bitmap, GP_PROPERTY_TAG_LOOP_COUNT, &mut loop_size) == 0
            && loop_size as usize >= size_of::<GpPropertyItem>()
            && loop_size <= 1024
        {
            let words = (loop_size as usize).div_ceil(size_of::<usize>());
            let mut buf = vec![0usize; words];
            if GdipGetPropertyItem(
                bitmap,
                GP_PROPERTY_TAG_LOOP_COUNT,
                loop_size,
                buf.as_mut_ptr().cast::<c_void>(),
            ) == 0
            {
                let item = &*(buf.as_ptr().cast::<GpPropertyItem>());
                let buf_start = buf.as_ptr() as usize;
                let buf_end = buf_start.saturating_add(words * size_of::<usize>());
                let val_addr = item.value as usize;
                if item.id == GP_PROPERTY_TAG_LOOP_COUNT
                    && item.prop_type == GP_PROPERTY_TAG_TYPE_SHORT
                    && item.length >= 2
                    && !item.value.is_null()
                    && val_addr >= buf_start
                    && val_addr.saturating_add(2) <= buf_end
                {
                    loop_count = std::ptr::read_unaligned(item.value as *const u16) as u32;
                }
            }
        }

        let target = if dst_w == width && dst_h == height {
            DecodeTarget::Full {
                preserve_alpha: true,
            }
        } else {
            DecodeTarget::FitBox {
                max_w: dst_w,
                max_h: dst_h,
                preserve_alpha: true,
            }
        };

        let mut frames = Vec::with_capacity(frame_count as usize);
        let row_bytes = (width as usize).checked_mul(4)?;
        let band_rows = 64u32;

        for idx in 0..frame_count {
            if GdipImageSelectActiveFrame(bitmap, &FRAME_DIMENSION_TIME, idx) != 0 {
                return None;
            }
            let (mut sink, _) = StreamingRowSink::new(width, height, target)?;
            let mut y_start = 0u32;
            while y_start < height {
                let band_h = band_rows.min(height - y_start);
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
                let mut ok = stride.unsigned_abs() as usize >= row_bytes;
                if ok {
                    for by in 0..(band_h as usize) {
                        let row_ptr = if stride >= 0 {
                            base_ptr.add(by * (stride as usize))
                        } else {
                            base_ptr.sub(by * (stride.unsigned_abs() as usize))
                        };
                        let src_row = std::slice::from_raw_parts(row_ptr, row_bytes);
                        if !sink.push_bgra_row(src_row) {
                            ok = false;
                            break;
                        }
                    }
                }
                let _ = GdipBitmapUnlockBits(bitmap, &mut bmp_data);
                if !ok {
                    return None;
                }
                y_start += band_h;
            }
            let surface = sink.finish()?;
            frames.push(AnimFrame {
                delay_ms: delays_ms[idx as usize],
                surface,
            });
        }

        if frames.len() <= 1 {
            return None;
        }
        Some(AnimatedImageData {
            width: dst_w,
            height: dst_h,
            loop_count,
            frames,
        })
    }
}

#[cfg(not(windows))]
fn load_animated_gif(_path: &Path) -> Option<AnimatedImageData> {
    None
}

/// Pure-Rust animated WebP decoder wrapping each `ANMF` payload in a minimal `RIFF....WEBP`
/// container so the existing lightweight `webp` crate decodes every frame without extra deps.
fn load_animated_webp(path: &Path) -> Option<AnimatedImageData> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }

    let mut is_anim = false;
    let mut canvas_w = 0u32;
    let mut canvas_h = 0u32;
    let mut bg_bgra = [0u8; 4];
    let mut loop_count = 0u32;

    struct AnmfChunk<'a> {
        fx: u32,
        fy: u32,
        fw: u32,
        fh: u32,
        delay_ms: u32,
        no_blend: bool,
        dispose_bg: bool,
        payload: &'a [u8],
    }

    let mut chunks = Vec::<AnmfChunk<'_>>::new();
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let fourcc = &bytes[pos..pos + 4];
        let chunk_len =
            u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]])
                as usize;
        let data_start = pos + 8;
        let data_end = data_start.checked_add(chunk_len)?;
        if data_end > bytes.len() {
            break;
        }
        let payload = &bytes[data_start..data_end];
        match fourcc {
            b"VP8X" if payload.len() >= 10 => {
                is_anim = (payload[0] & 0x02) != 0;
                canvas_w =
                    1 + (payload[4] as u32 | ((payload[5] as u32) << 8) | ((payload[6] as u32) << 16));
                canvas_h =
                    1 + (payload[7] as u32 | ((payload[8] as u32) << 8) | ((payload[9] as u32) << 16));
            }
            b"ANIM" if payload.len() >= 6 => {
                bg_bgra = [payload[0], payload[1], payload[2], payload[3]];
                loop_count = u16::from_le_bytes([payload[4], payload[5]]) as u32;
            }
            b"ANMF" if payload.len() >= 16 => {
                if chunks.len() >= MAX_ANIM_FRAMES {
                    return None;
                }
                let fx = (payload[0] as u32
                    | ((payload[1] as u32) << 8)
                    | ((payload[2] as u32) << 16))
                    * 2;
                let fy = (payload[3] as u32
                    | ((payload[4] as u32) << 8)
                    | ((payload[5] as u32) << 16))
                    * 2;
                let fw = 1
                    + (payload[6] as u32
                        | ((payload[7] as u32) << 8)
                        | ((payload[8] as u32) << 16));
                let fh = 1
                    + (payload[9] as u32
                        | ((payload[10] as u32) << 8)
                        | ((payload[11] as u32) << 16));
                let dur = payload[12] as u32
                    | ((payload[13] as u32) << 8)
                    | ((payload[14] as u32) << 16);
                let flags = payload[15];
                let dispose_bg = (flags & 0x01) != 0;
                let no_blend = (flags & 0x02) != 0;
                chunks.push(AnmfChunk {
                    fx,
                    fy,
                    fw,
                    fh,
                    delay_ms: if dur < 20 { 100 } else { dur.min(10_000) },
                    no_blend,
                    dispose_bg,
                    payload: &payload[16..],
                });
            }
            _ => {}
        }
        pos = data_end.saturating_add(chunk_len & 1);
    }

    if !is_anim || chunks.len() <= 1 || canvas_w == 0 || canvas_h == 0 {
        return None;
    }
    if canvas_w > MAX_DECODE_DIMENSION || canvas_h > MAX_DECODE_DIMENSION {
        return None;
    }
    let canvas_px = (canvas_w as usize).checked_mul(canvas_h as usize)?;
    if canvas_px == 0 || canvas_px > MAX_DECODE_PIXELS {
        return None;
    }

    let (out_w, out_h) = fit_dimensions_aspect(canvas_w, canvas_h, MAX_ANIM_DIM, MAX_ANIM_DIM);
    let out_px = (out_w as usize).checked_mul(out_h as usize)?;
    if out_px.saturating_mul(chunks.len()) > MAX_ANIM_TOTAL_PIXELS {
        return None;
    }

    // Working BGRA canvas in native WebP resolution
    let mut canvas = vec![0u8; canvas_px.checked_mul(4)?];
    for p in canvas.chunks_exact_mut(4) {
        p.copy_from_slice(&bg_bgra);
    }

    let mut frame_riff = Vec::<u8>::new();
    let mut frames = Vec::with_capacity(chunks.len());
    let orient = extract_exif_orientation_from_bytes("webp", &bytes);
    let scale_down = out_w != canvas_w || out_h != canvas_h;

    for chunk in &chunks {
        let needs_vp8x = chunk.payload.len() >= 4 && &chunk.payload[..4] == b"ALPH";
        let pad_byte = chunk.payload.len() & 1;
        let vp8x_len = if needs_vp8x { 18usize } else { 0usize };
        let riff_payload_len = 4usize
            .checked_add(vp8x_len)?
            .checked_add(chunk.payload.len())?
            .checked_add(pad_byte)?;
        frame_riff.clear();
        frame_riff.reserve(12 + vp8x_len + chunk.payload.len() + pad_byte);
        frame_riff.extend_from_slice(b"RIFF");
        frame_riff.extend_from_slice(&(riff_payload_len as u32).to_le_bytes());
        frame_riff.extend_from_slice(b"WEBP");
        if needs_vp8x {
            let wm1 = chunk.fw.saturating_sub(1);
            let hm1 = chunk.fh.saturating_sub(1);
            let mut vp8x = [0u8; 18];
            vp8x[0..4].copy_from_slice(b"VP8X");
            vp8x[4..8].copy_from_slice(&10u32.to_le_bytes());
            vp8x[8] = 0x10; // Alpha flag
            vp8x[12] = (wm1 & 0xFF) as u8;
            vp8x[13] = ((wm1 >> 8) & 0xFF) as u8;
            vp8x[14] = ((wm1 >> 16) & 0xFF) as u8;
            vp8x[15] = (hm1 & 0xFF) as u8;
            vp8x[16] = ((hm1 >> 8) & 0xFF) as u8;
            vp8x[17] = ((hm1 >> 16) & 0xFF) as u8;
            frame_riff.extend_from_slice(&vp8x);
        }
        frame_riff.extend_from_slice(chunk.payload);
        if pad_byte != 0 {
            frame_riff.push(0);
        }

        let decoded = webp::Decoder::new(&frame_riff).decode()?;
        let dw = decoded.width();
        let dh = decoded.height();
        let is_alpha = decoded.is_alpha();
        let src_bpp = if is_alpha { 4usize } else { 3usize };
        let src_stride = (dw as usize).checked_mul(src_bpp)?;
        let src = &*decoded;
        if src.len() < src_stride.checked_mul(dh as usize)? {
            return None;
        }

        let copy_w = dw.min(chunk.fw).min(canvas_w.saturating_sub(chunk.fx)) as usize;
        let copy_h = dh.min(chunk.fh).min(canvas_h.saturating_sub(chunk.fy)) as usize;
        for sy in 0..copy_h {
            let cy = chunk.fy as usize + sy;
            let dst_row = cy * (canvas_w as usize) * 4;
            let src_row = sy * src_stride;
            for sx in 0..copy_w {
                let cx = chunk.fx as usize + sx;
                let doff = dst_row + cx * 4;
                let soff = src_row + sx * src_bpp;
                let sr = src[soff];
                let sg = src[soff + 1];
                let sb = src[soff + 2];
                let sa = if is_alpha { src[soff + 3] } else { 255 };

                if chunk.no_blend || sa == 255 {
                    canvas[doff] = sb;
                    canvas[doff + 1] = sg;
                    canvas[doff + 2] = sr;
                    canvas[doff + 3] = sa;
                } else if sa > 0 {
                    let da = canvas[doff + 3] as u32;
                    let a_s = sa as u32;
                    let inv_as = 255 - a_s;
                    let out_a = a_s + (da * inv_as + 127) / 255;
                    if out_a > 0 {
                        let b = (sb as u32 * a_s * 255 + canvas[doff] as u32 * da * inv_as + 127 * out_a)
                            / (out_a * 255);
                        let g = (sg as u32 * a_s * 255 + canvas[doff + 1] as u32 * da * inv_as + 127 * out_a)
                            / (out_a * 255);
                        let r = (sr as u32 * a_s * 255 + canvas[doff + 2] as u32 * da * inv_as + 127 * out_a)
                            / (out_a * 255);
                        canvas[doff] = b.min(255) as u8;
                        canvas[doff + 1] = g.min(255) as u8;
                        canvas[doff + 2] = r.min(255) as u8;
                        canvas[doff + 3] = out_a.min(255) as u8;
                    }
                }
            }
        }

        let mut surface = if scale_down {
            let target = DecodeTarget::FitBox {
                max_w: out_w,
                max_h: out_h,
                preserve_alpha: true,
            };
            let (mut sink, _) = StreamingRowSink::new(canvas_w, canvas_h, target)?;
            let row_bytes = (canvas_w as usize) * 4;
            for y in 0..(canvas_h as usize) {
                if !sink.push_bgra_row(&canvas[y * row_bytes..(y + 1) * row_bytes]) {
                    return None;
                }
            }
            sink.finish()?
        } else {
            PixelSurface {
                width: canvas_w,
                height: canvas_h,
                pixels: PixelBuffer::Bgra32(canvas.clone()),
            }
        };

        if (2..=8).contains(&orient) {
            surface = apply_exif_orientation_to_surface(surface, orient);
        }

        frames.push(AnimFrame {
            delay_ms: chunk.delay_ms,
            surface,
        });

        if chunk.dispose_bg {
            let disp_w = chunk.fw.min(canvas_w.saturating_sub(chunk.fx)) as usize;
            let disp_h = chunk.fh.min(canvas_h.saturating_sub(chunk.fy)) as usize;
            for sy in 0..disp_h {
                let cy = chunk.fy as usize + sy;
                let dst_row = cy * (canvas_w as usize) * 4;
                for sx in 0..disp_w {
                    let cx = chunk.fx as usize + sx;
                    let doff = dst_row + cx * 4;
                    canvas[doff..doff + 4].copy_from_slice(&bg_bgra);
                }
            }
        }
    }

    if frames.len() <= 1 {
        return None;
    }
    let fw = frames[0].surface.width;
    let fh = frames[0].surface.height;
    Some(AnimatedImageData {
        width: fw,
        height: fh,
        loop_count,
        frames,
    })
}
