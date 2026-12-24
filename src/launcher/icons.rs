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
        ItemKind::DesktopApp => extract_desktop_app_icon(path_orig, target_px),
        ItemKind::File | ItemKind::Folder => extract_shell_file_icon(path_orig, target_px),
        ItemKind::OpenWindow => {
            if path_orig.is_empty() {
                None
            } else {
                extract_desktop_app_icon(path_orig, target_px)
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
fn has_ext_ignore_case(path: &str, ext: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

#[cfg(windows)]
fn expand_env_path(raw: &str) -> String {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;

    #[link(name = "kernel32")]
    extern "system" {
        fn ExpandEnvironmentStringsW(lp_src: PCWSTR, lp_dst: *mut u16, n_size: u32) -> u32;
    }

    let cleaned = raw.trim().trim_matches('"').trim();
    if cleaned.is_empty() || !cleaned.contains('%') {
        return cleaned.to_string();
    }
    let wide: Vec<u16> = std::ffi::OsStr::new(cleaned)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut buf = [0u16; 1024];
    let written = unsafe { ExpandEnvironmentStringsW(PCWSTR(wide.as_ptr()), buf.as_mut_ptr(), buf.len() as u32) };
    if written > 1 && (written as usize) <= buf.len() {
        let len = (written as usize - 1).min(buf.len());
        let trimmed = String::from_utf16_lossy(&buf[..len]);
        trimmed.trim().trim_matches('"').trim().to_string()
    } else {
        cleaned.to_string()
    }
}

/// Extracts a clean icon directly from a `.exe`, `.dll`, or `.ico` file via `PrivateExtractIconsW`.
/// Never composites the Shell shortcut arrow overlay and scales cleanly at high DPI.
#[cfg(windows)]
fn extract_icon_from_module(path: &str, icon_idx: i32, target_px: i32) -> Option<CachedIcon> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::HICON;

    #[link(name = "user32")]
    extern "system" {
        fn PrivateExtractIconsW(
            sz_file_name: PCWSTR,
            n_icon_index: i32,
            cx_icon: i32,
            cy_icon: i32,
            phicon: *mut HICON,
            piconid: *mut u32,
            n_icons: u32,
            flags: u32,
        ) -> u32;
    }

    let expanded = expand_env_path(path);
    if expanded.is_empty() || expanded.starts_with(r"\\") {
        return None;
    }
    let is_icon_container = has_ext_ignore_case(&expanded, "exe")
        || has_ext_ignore_case(&expanded, "dll")
        || has_ext_ignore_case(&expanded, "ico");
    if !is_icon_container || !std::path::Path::new(&expanded).is_file() {
        return None;
    }

    let wide: Vec<u16> = std::ffi::OsStr::new(&expanded)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let req_px = target_px.clamp(16, 64).max(32);

    unsafe {
        let mut hicon = HICON::default();
        let mut icon_id = 0u32;
        let count = PrivateExtractIconsW(
            PCWSTR(wide.as_ptr()),
            icon_idx,
            req_px,
            req_px,
            &mut hicon,
            &mut icon_id,
            1,
            0, // LR_DEFAULTCOLOR
        );
        if count == 0 || count == u32::MAX || hicon.0.is_null() {
            return None;
        }
        hicon_to_rgba(hicon, target_px)
    }
}

/// Reads a `.lnk` file's persisted icon location and target path WITHOUT calling `Resolve`,
/// avoiding hangs on offline/UNC shortcuts and bypassing the Shell link-arrow overlay.
#[cfg(windows)]
fn extract_lnk_icon_no_overlay(lnk_path: &str, target_px: i32) -> Option<CachedIcon> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};

    let wide: Vec<u16> = std::ffi::OsStr::new(lnk_path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let (icon_path, icon_idx, target_path) = unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        pf.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;

        let mut icon_buf = [0u16; 1024];
        let mut icon_idx = 0i32;
        let icon_path = if link.GetIconLocation(&mut icon_buf, &mut icon_idx).is_ok() {
            let len = icon_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(icon_buf.len());
            String::from_utf16_lossy(&icon_buf[..len]).trim().to_string()
        } else {
            String::new()
        };

        let mut path_buf = [0u16; 1024];
        let target_path = if link
            .GetPath(&mut path_buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
            .is_ok()
        {
            let len = path_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(path_buf.len());
            String::from_utf16_lossy(&path_buf[..len]).trim().to_string()
        } else {
            String::new()
        };

        (icon_path, icon_idx, target_path)
    };

    if !icon_path.is_empty() {
        if let Some(icon) = extract_icon_from_module(&icon_path, icon_idx, target_px) {
            return Some(icon);
        }
    }
    if !target_path.is_empty() {
        if let Some(icon) = extract_icon_from_module(&target_path, 0, target_px) {
            return Some(icon);
        }
    }
    None
}

#[cfg(windows)]
fn extract_desktop_app_icon(path_orig: &str, target_px: i32) -> Option<CachedIcon> {
    if has_ext_ignore_case(path_orig, "lnk") {
        if let Some(icon) = extract_lnk_icon_no_overlay(path_orig, target_px) {
            return Some(icon);
        }
    } else if has_ext_ignore_case(path_orig, "exe") {
        if let Some(icon) = extract_icon_from_module(path_orig, 0, target_px) {
            return Some(icon);
        }
    }
    extract_shell_file_icon(path_orig, target_px)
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

/// Converts an owned `HICON` into straight RGBA pixels and destroys the `HICON`
/// plus temporary `ICONINFO` bitmaps immediately.
#[cfg(windows)]
unsafe fn hicon_to_rgba(
    hicon: windows::Win32::UI::WindowsAndMessaging::HICON,
    target_px: i32,
) -> Option<CachedIcon> {
    use windows::Win32::Graphics::Gdi::DeleteObject;
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};

    let mut info = ICONINFO::default();
    let got_info = GetIconInfo(hicon, &mut info).is_ok();
    let _ = DestroyIcon(hicon);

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

/// Extracts the clean base Shell icon via `SHGFI_SYSICONINDEX` + `ImageList_GetIcon(ILD_TRANSPARENT)`,
/// which omits the shortcut-arrow overlay (unlike `SHGFI_ICON` on `.lnk` files).
#[cfg(windows)]
fn extract_shell_file_icon(path_orig: &str, target_px: i32) -> Option<CachedIcon> {
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
    use windows::Win32::UI::Shell::{
        SHGetFileInfoW, SHFILEINFOW, SHGFI_LARGEICON, SHGFI_SYSICONINDEX,
    };
    use windows::Win32::UI::WindowsAndMessaging::HICON;

    const ILD_TRANSPARENT: u32 = 0x0000_0001;

    #[link(name = "comctl32")]
    extern "system" {
        fn ImageList_GetIcon(himl: *mut std::ffi::c_void, i: i32, flags: u32) -> HICON;
    }

    let wide: Vec<u16> = std::ffi::OsStr::new(path_orig)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut sfi = SHFILEINFOW::default();
        let himl_raw = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX | SHGFI_LARGEICON,
        );
        if himl_raw == 0 {
            return None;
        }
        // `himl_raw` is the shared system image list — do NOT destroy it.
        let hicon = ImageList_GetIcon(himl_raw as *mut std::ffi::c_void, sfi.iIcon, ILD_TRANSPARENT);
        if hicon.0.is_null() {
            return None;
        }
        hicon_to_rgba(hicon, target_px)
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
