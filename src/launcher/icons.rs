use super::index::ItemKind;
use std::collections::HashMap;

const MAX_SESSION_ICONS: usize = 32;

/// Extracted 32-bit straight RGBA icon pixels ready for `Canvas::draw_rgba`.
/// Holds zero Win32 GDI/USER handles (`HICON`/`HBITMAP` are released immediately during extraction).
pub struct CachedIcon {
    pub width: i32,
    pub height: i32,
    pub rgba: Vec<u8>,
}

/// Ephemeral session icon cache strictly for the 7–8 currently visible launcher rows.
/// Cleared and shrunk immediately when the overlay hides (On-Demand Drop).
pub struct IconCache {
    target_px: i32,
    entries: HashMap<String, Option<CachedIcon>>,
}

impl IconCache {
    pub fn new(target_px: i32) -> Self {
        Self {
            target_px: target_px.clamp(16, 64),
            entries: HashMap::new(),
        }
    }

    pub fn set_target_px(&mut self, target_px: i32) {
        let px = target_px.clamp(16, 64);
        if self.target_px != px {
            self.target_px = px;
            self.entries.clear();
        }
    }

    pub fn clear_and_shrink(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
    }

    /// Lazily resolves and caches an icon for a visible row.
    /// Must be called from an STA COM thread (such as `easilith-launcher-ui`).
    pub fn get_or_load(&mut self, path_orig: &str, kind: ItemKind) -> Option<&CachedIcon> {
        if !self.entries.contains_key(path_orig) {
            if self.entries.len() >= MAX_SESSION_ICONS {
                self.entries.clear();
            }
            let icon = extract_icon_rgba(path_orig, kind, self.target_px);
            self.entries.insert(path_orig.to_string(), icon);
        }
        self.entries.get(path_orig).and_then(|opt| opt.as_ref())
    }
}

#[cfg(windows)]
fn extract_icon_rgba(path_orig: &str, kind: ItemKind, target_px: i32) -> Option<CachedIcon> {
    match kind {
        ItemKind::UwpApp => extract_uwp_icon(path_orig, target_px),
        ItemKind::File | ItemKind::Folder | ItemKind::DesktopApp => {
            extract_shell_file_icon(path_orig, target_px)
        }
        ItemKind::OpenWindow => {
            if path_orig.is_empty() {
                None
            } else {
                extract_shell_file_icon(path_orig, target_px)
            }
        }
        ItemKind::Calculator
        | ItemKind::Color
        | ItemKind::Command
        | ItemKind::Url
        | ItemKind::HelpPrefix
        | ItemKind::Snippet
        | ItemKind::Clipboard
        | ItemKind::Bookmark
        | ItemKind::Action => None,
    }
}

#[cfg(not(windows))]
fn extract_icon_rgba(_path_orig: &str, _kind: ItemKind, _target_px: i32) -> Option<CachedIcon> {
    None
}

#[cfg(windows)]
fn extract_uwp_icon(aumid: &str, target_px: i32) -> Option<CachedIcon> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::DeleteObject;
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
    };

    let shell_path = format!("shell:AppsFolder\\{}", aumid);
    let wide: Vec<u16> = std::ffi::OsStr::new(&shell_path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let req_px = target_px.max(32);
        let hbmp = factory
            .GetImage(
                SIZE {
                    cx: req_px,
                    cy: req_px,
                },
                SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
            )
            .ok()?;

        let res = hbitmap_to_rgba(hbmp, None, true).map(|icon| resize_rgba(icon, target_px));
        let _ = DeleteObject(hbmp);
        res
    }
}

#[cfg(windows)]
fn extract_shell_file_icon(path_orig: &str, target_px: i32) -> Option<CachedIcon> {
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::DeleteObject;
    use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
    use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};

    let wide: Vec<u16> = std::ffi::OsStr::new(path_orig)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut sfi = SHFILEINFOW::default();
        let ok = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if ok == 0 || sfi.hIcon.0.is_null() {
            return None;
        }

        let mut info = ICONINFO::default();
        let got_info = GetIconInfo(sfi.hIcon, &mut info).is_ok();
        // Destroy HICON immediately once ICONINFO bitmaps are cloned.
        let _ = DestroyIcon(sfi.hIcon);

        if !got_info {
            return None;
        }

        let mask_opt = if !info.hbmMask.0.is_null() {
            Some(info.hbmMask)
        } else {
            None
        };
        let extracted = if !info.hbmColor.0.is_null() {
            hbitmap_to_rgba(info.hbmColor, mask_opt, false)
        } else {
            None
        };

        if !info.hbmColor.0.is_null() {
            let _ = DeleteObject(info.hbmColor);
        }
        if !info.hbmMask.0.is_null() {
            let _ = DeleteObject(info.hbmMask);
        }

        extracted.map(|icon| resize_rgba(icon, target_px))
    }
}

/// Converts a Win32 `HBITMAP` into straight RGBA bytes.
/// If all alpha bytes are zero (legacy 24-bpp icons), falls back to the AND mask bitmap.
/// If `unpremultiply` is true (UWP `IShellItemImageFactory`), converts premultiplied alpha to straight RGBA.
#[cfg(windows)]
unsafe fn hbitmap_to_rgba(
    hbm_color: windows::Win32::Graphics::Gdi::HBITMAP,
    hbm_mask: Option<windows::Win32::Graphics::Gdi::HBITMAP>,
    unpremultiply: bool,
) -> Option<CachedIcon> {
    use std::mem::size_of;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS, HDC, HGDIOBJ,
    };

    let mut bm = BITMAP::default();
    if GetObjectW(
        HGDIOBJ(hbm_color.0),
        size_of::<BITMAP>() as i32,
        Some((&mut bm as *mut BITMAP).cast()),
    ) == 0
    {
        return None;
    }

    let w = bm.bmWidth;
    let h_u = bm.bmHeight.unsigned_abs();
    if w <= 0 || h_u == 0 || w > 256 || h_u > 256 {
        return None;
    }
    let h = h_u as i32;

    let hdc = CreateCompatibleDC(HDC::default());
    if hdc.0.is_null() {
        return None;
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let pixel_count = (w as usize) * (h as usize);
    let mut bgra = vec![0u8; pixel_count * 4];
    let lines = GetDIBits(
        hdc,
        hbm_color,
        0,
        h as u32,
        Some(bgra.as_mut_ptr().cast()),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    if lines == 0 {
        let _ = DeleteDC(hdc);
        return None;
    }

    let has_alpha = bgra.chunks_exact(4).any(|px| px[3] != 0);
    if !has_alpha {
        if let Some(mask_bmp) = hbm_mask {
            let mut mask_bgra = vec![0u8; pixel_count * 4];
            let mut mask_bmi = bmi;
            let mask_lines = GetDIBits(
                hdc,
                mask_bmp,
                0,
                h as u32,
                Some(mask_bgra.as_mut_ptr().cast()),
                &mut mask_bmi,
                DIB_RGB_COLORS,
            );
            if mask_lines > 0 {
                for i in 0..pixel_count {
                    // In Win32 icon AND masks, black (0) = opaque pixel, white (255) = transparent.
                    bgra[i * 4 + 3] = if mask_bgra[i * 4] == 0 { 255 } else { 0 };
                }
            } else {
                for px in bgra.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
        } else {
            for px in bgra.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
    }

    let _ = DeleteDC(hdc);

    // Convert BGRA -> straight RGBA for `Canvas::draw_rgba`.
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2); // B <-> R
        if unpremultiply {
            let a = px[3];
            if a > 0 && a < 255 {
                let af = a as u32;
                px[0] = (((px[0] as u32) * 255 + (af / 2)) / af).min(255) as u8;
                px[1] = (((px[1] as u32) * 255 + (af / 2)) / af).min(255) as u8;
                px[2] = (((px[2] as u32) * 255 + (af / 2)) / af).min(255) as u8;
            }
        }
    }

    Some(CachedIcon {
        width: w,
        height: h,
        rgba: bgra,
    })
}

/// Bilinear resizer so 32px/48px Shell icons render crisply at any Per-Monitor DPI scaling.
fn resize_rgba(src: CachedIcon, target_px: i32) -> CachedIcon {
    if src.width == target_px && src.height == target_px {
        return src;
    }
    let dw = target_px.max(1);
    let dh = target_px.max(1);
    let sw = src.width.max(1) as f32;
    let sh = src.height.max(1) as f32;
    let mut dst = vec![0u8; (dw as usize) * (dh as usize) * 4];

    for dy in 0..dh {
        let sy = ((dy as f32 + 0.5) * sh / (dh as f32) - 0.5).clamp(0.0, sh - 1.0);
        let y0 = sy.floor() as i32;
        let y1 = (y0 + 1).min(src.height - 1);
        let fy = sy - y0 as f32;

        for dx in 0..dw {
            let sx = ((dx as f32 + 0.5) * sw / (dw as f32) - 0.5).clamp(0.0, sw - 1.0);
            let x0 = sx.floor() as i32;
            let x1 = (x0 + 1).min(src.width - 1);
            let fx = sx - x0 as f32;

            let i00 = ((y0 * src.width + x0) as usize) * 4;
            let i10 = ((y0 * src.width + x1) as usize) * 4;
            let i01 = ((y1 * src.width + x0) as usize) * 4;
            let i11 = ((y1 * src.width + x1) as usize) * 4;

            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;

            // Premultiply during interpolation to prevent dark haloing along transparent edges.
            let a00 = src.rgba[i00 + 3] as f32 / 255.0;
            let a10 = src.rgba[i10 + 3] as f32 / 255.0;
            let a01 = src.rgba[i01 + 3] as f32 / 255.0;
            let a11 = src.rgba[i11 + 3] as f32 / 255.0;

            let out_a = (w00 * a00 + w10 * a10 + w01 * a01 + w11 * a11).clamp(0.0, 1.0);
            let di = ((dy * dw + dx) as usize) * 4;
            if out_a <= 1e-4 {
                dst[di] = 0;
                dst[di + 1] = 0;
                dst[di + 2] = 0;
                dst[di + 3] = 0;
                continue;
            }

            for c in 0..3 {
                let premul = w00 * (src.rgba[i00 + c] as f32 * a00)
                    + w10 * (src.rgba[i10 + c] as f32 * a10)
                    + w01 * (src.rgba[i01 + c] as f32 * a01)
                    + w11 * (src.rgba[i11 + c] as f32 * a11);
                dst[di + c] = (premul / out_a).round().clamp(0.0, 255.0) as u8;
            }
            dst[di + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    CachedIcon {
        width: dw,
        height: dh,
        rgba: dst,
    }
}
