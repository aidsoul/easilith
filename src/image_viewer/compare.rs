use super::state::{format_file_size, ViewerMips};
use crate::ipc;
use crate::screenshots::io::{self, PixelSurface, ViewerLoadedImage};
use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::RECT;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompareMode {
    Split,
    SideBySide,
}

impl CompareMode {
    pub(super) fn toggled(self) -> Self {
        match self {
            CompareMode::Split => CompareMode::SideBySide,
            CompareMode::SideBySide => CompareMode::Split,
        }
    }

    pub(super) fn display_name(self) -> &'static str {
        match self {
            CompareMode::Split => "Шторка",
            CompareMode::SideBySide => "Рядом",
        }
    }
}

pub(super) struct CompareState {
    pub(super) path: PathBuf,
    pub(super) file_bytes: u64,
    pub(super) orig_width: u32,
    pub(super) orig_height: u32,
    pub(super) proxy: PixelSurface,
    pub(super) proxy_is_native: bool,
    pub(super) mips: ViewerMips,
    pub(super) full_res: Option<PixelSurface>,
    pub(super) full_res_failed: bool,
    pub(super) rotation_quarters: u8,
    pub(super) mode: CompareMode,
    /// Normalized split divider position within `viewport_rect` (`0.05..=0.95`).
    pub(super) split_pos: f64,
}

impl CompareState {
    pub(super) fn from_loaded(
        path: PathBuf,
        loaded: ViewerLoadedImage,
        mode: CompareMode,
    ) -> Self {
        let file_bytes = fs::symlink_metadata(&path)
            .ok()
            .map(|m| m.len())
            .unwrap_or(0);
        let mips = ViewerMips::build(&loaded.surface);
        Self {
            path,
            file_bytes,
            orig_width: loaded.orig_width,
            orig_height: loaded.orig_height,
            proxy: loaded.surface,
            proxy_is_native: loaded.is_full_res,
            mips,
            full_res: None,
            full_res_failed: false,
            rotation_quarters: 0,
            mode,
            split_pos: 0.5,
        }
    }

    pub(super) fn from_parts(
        path: PathBuf,
        file_bytes: u64,
        orig_width: u32,
        orig_height: u32,
        proxy: PixelSurface,
        proxy_is_native: bool,
        mips: ViewerMips,
        full_res: Option<PixelSurface>,
        full_res_failed: bool,
        rotation_quarters: u8,
        mode: CompareMode,
        split_pos: f64,
    ) -> Self {
        Self {
            path,
            file_bytes,
            orig_width,
            orig_height,
            proxy,
            proxy_is_native,
            mips,
            full_res,
            full_res_failed,
            rotation_quarters,
            mode,
            split_pos: split_pos.clamp(0.05, 0.95),
        }
    }

    pub(super) fn file_name(&self) -> &str {
        self.path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("B")
    }

    pub(super) fn refresh_file_size(&mut self) {
        self.file_bytes = fs::symlink_metadata(&self.path)
            .ok()
            .map(|m| m.len())
            .unwrap_or(0);
    }

    pub(super) fn release_full_res(&mut self) {
        if self.full_res.take().is_some() {
            ipc::trim_process_working_set();
        }
    }

    pub(super) fn sync_full_res_for_rect(
        &mut self,
        img_rect: RECT,
        fit_mode: bool,
        zoom_anim_active: bool,
    ) {
        if self.proxy_is_native {
            return;
        }
        let dst_w = img_rect.right - img_rect.left;
        let dst_h = img_rect.bottom - img_rect.top;
        let needs_full = !fit_mode
            && (dst_w > self.proxy.width as i32 || dst_h > self.proxy.height as i32);

        if needs_full {
            if !zoom_anim_active && self.full_res.is_none() && !self.full_res_failed {
                let loaded = io::load_viewer_image_full(&self.path)
                    .and_then(|s| s.rotate_quarters(self.rotation_quarters));
                if let Some(surface) = loaded {
                    if surface.is_valid() {
                        self.full_res = Some(surface);
                        ipc::trim_process_working_set();
                        return;
                    }
                }
                self.full_res_failed = true;
            }
        } else if !zoom_anim_active {
            self.release_full_res();
        }
    }

    pub(super) fn apply_rotation_quarters(&mut self, quarters: u8) {
        let q = quarters & 3;
        if q == 0 {
            return;
        }
        self.full_res = None;
        self.full_res_failed = false;
        match q {
            1 => {
                if let Some(rotated) = self.proxy.rotate_90(true) {
                    std::mem::swap(&mut self.orig_width, &mut self.orig_height);
                    self.rotation_quarters = (self.rotation_quarters + 1) & 3;
                    self.mips.levels.clear();
                    self.proxy = rotated;
                    self.mips = ViewerMips::build(&self.proxy);
                }
            }
            2 => {
                self.proxy.flip_horizontal_in_place();
                self.proxy.flip_vertical_in_place();
                self.rotation_quarters = (self.rotation_quarters + 2) & 3;
                self.mips.levels.clear();
                self.mips = ViewerMips::build(&self.proxy);
            }
            3 => {
                if let Some(rotated) = self.proxy.rotate_90(false) {
                    std::mem::swap(&mut self.orig_width, &mut self.orig_height);
                    self.rotation_quarters = (self.rotation_quarters + 3) & 3;
                    self.mips.levels.clear();
                    self.proxy = rotated;
                    self.mips = ViewerMips::build(&self.proxy);
                }
            }
            _ => {}
        }
    }

    pub(super) fn rotate_90(&mut self, clockwise: bool) {
        self.apply_rotation_quarters(if clockwise { 1 } else { 3 });
    }

    pub(super) fn split_x_in_rect(&self, vp: RECT) -> i32 {
        let vw = (vp.right - vp.left).max(1) as f64;
        (vp.left as f64 + vw * self.split_pos.clamp(0.05, 0.95)).round() as i32
    }

    pub(super) fn set_split_from_x(&mut self, mx: i32, vp: RECT) {
        let vw = (vp.right - vp.left).max(1) as f64;
        self.split_pos = ((mx - vp.left) as f64 / vw).clamp(0.05, 0.95);
    }

    pub(super) fn toggle_mode(&mut self) {
        self.mode = self.mode.toggled();
    }

    /// Computes left/right viewport rects for `SideBySide` mode with a crisp 1px gap.
    pub(super) fn side_by_side_viewports(vp: RECT) -> (RECT, RECT, i32) {
        let mid_x = (vp.left + vp.right) / 2;
        let left_vp = RECT {
            left: vp.left,
            top: vp.top,
            right: mid_x.max(vp.left),
            bottom: vp.bottom,
        };
        let right_vp = RECT {
            left: (mid_x + 1).min(vp.right),
            top: vp.top,
            right: vp.right,
            bottom: vp.bottom,
        };
        (left_vp, right_vp, mid_x)
    }

    /// Draws B aligned to A's display box so resized variants (`75%`, `50%`, `≤1280px`) line up
    /// cleanly with the original under the split curtain and side-by-side viewports.
    pub(super) fn image_draw_rect_matched(
        &self,
        vp: RECT,
        a_orig_w: u32,
        a_orig_h: u32,
        zoom: f64,
        pan_x: f64,
        pan_y: f64,
    ) -> RECT {
        let vcx = (vp.left + vp.right) as f64 * 0.5;
        let vcy = (vp.top + vp.bottom) as f64 * 0.5;
        let bw = self.orig_width.max(1) as f64;
        let bh = self.orig_height.max(1) as f64;
        let scale = if self.orig_width == a_orig_w && self.orig_height == a_orig_h {
            zoom
        } else {
            let aw = a_orig_w.max(1) as f64;
            let ah = a_orig_h.max(1) as f64;
            zoom * (aw / bw).min(ah / bh)
        };
        let dw = (bw * scale).round().max(1.0);
        let dh = (bh * scale).round().max(1.0);
        let left = (vcx + pan_x - dw * 0.5).round() as i32;
        let top = (vcy + pan_y - dh * 0.5).round() as i32;
        RECT {
            left,
            top,
            right: left + dw as i32,
            bottom: top + dh as i32,
        }
    }
}

/// Formats relative file size delta (`B` vs `A`), e.g. `−64.2%` or `+12.5%`.
pub(super) fn format_delta_badge(base_bytes: u64, cmp_bytes: u64) -> Option<String> {
    if base_bytes == 0 || cmp_bytes == 0 {
        return None;
    }
    let pct = ((cmp_bytes as f64 - base_bytes as f64) / base_bytes as f64) * 100.0;
    if pct.abs() < 0.05 {
        Some("0%".to_string())
    } else if pct < 0.0 {
        Some(format!("−{:.1}%", pct.abs()))
    } else {
        Some(format!("+{:.1}%", pct))
    }
}

/// Formats a compact overlay badge label for image `A` or `B`.
pub(super) fn format_badge_label(
    prefix: &str,
    path: Option<&Path>,
    bytes: u64,
    delta: Option<&str>,
) -> String {
    let raw_name = path
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("—");
    let size = format_file_size(bytes);
    let short_name = truncate_middle(raw_name, 26);
    if let Some(d) = delta {
        format!("{prefix}: {short_name} ({size} • {d})")
    } else {
        format!("{prefix}: {short_name} ({size})")
    }
}

fn truncate_middle(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars || max_chars < 8 {
        return s.to_string();
    }
    let head_len = (max_chars - 1) / 2;
    let tail_len = max_chars - 1 - head_len;
    let head: String = s.chars().take(head_len).collect();
    let tail: String = s.chars().skip(count - tail_len).collect();
    format!("{head}…{tail}")
}
