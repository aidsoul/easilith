use super::CapturedFrame;
use crate::monitors::{get_monitor_at_point, get_primary_monitor};
use crate::ui_common::{
    create_ui_font, draw_text_line, pt_in_rect, ui_font_face, unpack_lparam_coords, Canvas,
    OwnedFont, COL_ACCENT, COL_BG, COL_BTN_BG, COL_BTN_BORDER, COL_BTN_BORDER_HOVER, COL_BTN_HOVER,
    COL_BTN_PRESS, COL_CARD, COL_PRIMARY_BG, COL_PRIMARY_HOVER, COL_PRIMARY_PRESS,
    COL_SUCCESS_TEXT, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_WARNING_TEXT,
};
use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CombineRgn, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection,
    CreateRectRgn, CreateSolidBrush, DeleteDC, DeleteObject, EndPaint, FillRect, GdiFlush, GetDC,
    InvalidateRect, ReleaseDC, SelectObject, SetBkMode, SetDIBitsToDevice, SetWindowRgn,
    BITMAPINFO, BITMAPINFOHEADER, CAPTUREBLT, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, HBITMAP, HDC, HGDIOBJ, PAINTSTRUCT, RGN_DIFF, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SendInput, SetCapture, TrackMouseEvent, INPUT, INPUT_0,
    INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetAncestor, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId, KillTimer,
    PostQuitMessage, RegisterClassW, SetCursorPos, SetForegroundWindow, SetLayeredWindowAttributes,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, WindowFromPoint,
    CREATESTRUCTW, GA_ROOT, GWLP_USERDATA, HWND_TOPMOST, LWA_ALPHA, MSG, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCCREATE,
    WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

pub(crate) const SCROLL_HUD_WINDOW_CLASS: PCWSTR = w!("EasilithScrollingCaptureHud");
pub(crate) const SCROLL_FRAME_WINDOW_CLASS: PCWSTR = w!("EasilithScrollingCaptureFrame");

const SCROLL_TIMER_ID: usize = 1;
const SCROLL_TICK_MS: u32 = 60;
const MA_NOACTIVATE_VAL: isize = 3;
const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;
const WHEEL_DELTA: i32 = 120;

/// Hard caps matching WebP maximum dimension and keeping peak RAM bounded even on 4K ultrawide.
pub(crate) const MAX_STITCH_HEIGHT: usize = 16_383;
pub(crate) const MAX_STITCH_BYTES: usize = 192 * 1024 * 1024;
const MAX_SCROLL_FRAMES: usize = 80;
const MIN_CAPTURE_W: i32 = 32;
const MIN_CAPTURE_H: i32 = 48;

const AUTO_SETTLE_INITIAL_MS: u64 = 140;
const AUTO_CURSOR_SETTLE_MS: u64 = 80;
const AUTO_WAIT_AFTER_WHEEL_MS: u64 = 340;
const AUTO_STABILIZE_POLL_MS: u64 = 80;
const AUTO_MAX_WAIT_MS: u64 = 900;
const AUTO_UNMATCHED_RETRY_MS: u64 = 220;
const MAX_CONSECUTIVE_NO_CHANGE: u32 = 3;
const USER_MOUSE_PAUSE_DIST_PX: i32 = 40;

static HUD_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
static FRAME_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn SetWindowDisplayAffinity(hwnd: isize, dw_affinity: u32) -> i32;
}

#[inline]
fn s(px: i32, dpi: i32) -> i32 {
    ((px as i64 * dpi.max(96) as i64) + 48) as i32 / 96
}

#[inline]
fn rects_overlap(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

// =============================================================================
// Pure-CPU Vertical Scroll Matching & Stitching Engine
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StitchMatch {
    /// Positive vertical shift in pixels (how far content moved UP between `prev` and `curr`).
    pub(crate) dy: usize,
    /// Detected unchanged sticky header height at the top edge (`0..header_h`).
    pub(crate) header_h: usize,
    /// Detected unchanged sticky footer height at the bottom edge (`h - footer_h..h`).
    pub(crate) footer_h: usize,
    /// Trimmed mean absolute RGB difference per channel across matched overlap rows (lower = better).
    #[allow(dead_code)]
    pub(crate) mad: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum MatchOutcome {
    /// Scrollable content did not move between frames.
    NoChange,
    /// Confirmed downward scroll match with detected sticky chrome bounds.
    Matched(StitchMatch),
    /// Frame changed substantially, but no reliable vertical overlap was found.
    Unmatched,
}

#[derive(Clone, Copy)]
struct RowSig {
    mean_b: u16,
    mean_g: u16,
    mean_r: u16,
    grad: u16,
}

impl RowSig {
    #[inline]
    fn dist(self, other: RowSig) -> u32 {
        self.mean_b.abs_diff(other.mean_b) as u32
            + self.mean_g.abs_diff(other.mean_g) as u32
            + self.mean_r.abs_diff(other.mean_r) as u32
            + (self.grad.abs_diff(other.grad) as u32) * 2
    }
}

/// Computes horizontal bounds excluding left window border and right scrollbar.
#[inline]
fn base_horizontal_bounds(width: usize) -> (usize, usize) {
    let sb_skip = if width > 120 {
        (width / 38).clamp(16, 30)
    } else {
        0
    };
    let left_skip = if width > 80 { 4 } else { 0 };
    let x_start = left_skip.min(width.saturating_sub(1));
    let x_end = width.saturating_sub(sb_skip).max(x_start + 1);
    (x_start, x_end)
}

/// Builds a compact list of sampled X coordinates drawn primarily from vertical strips
/// that actually changed between `prev` and `curr`. This automatically ignores fixed left/right
/// sidebars (e.g. VS Code explorer, Discord channels, Settings nav rail) and fixed scrollbars.
fn build_active_sample_columns(
    prev: &[u8],
    curr: &[u8],
    width: usize,
    height: usize,
) -> (Vec<usize>, bool) {
    let (x_start, x_end) = base_horizontal_bounds(width);
    let span = x_end - x_start;
    let target_cols = 240usize.min(span);
    let full_step = (span / target_cols).max(1);

    let strip_count = (span / 24).clamp(8, 32).min(span);
    let strip_w = (span / strip_count).max(1);
    let y_start = (height / 12).min(height.saturating_sub(1));
    let y_end = height.saturating_sub(height / 12).max(y_start + 1);
    let y_step = ((y_end - y_start) / 48).max(1);
    let stride = width * 4;

    let mut strip_changed = vec![false; strip_count];
    let mut changed_strips = 0usize;

    for (si, flag) in strip_changed.iter_mut().enumerate() {
        let sx0 = x_start + si * strip_w;
        let sx1 = if si + 1 == strip_count {
            x_end
        } else {
            (sx0 + strip_w).min(x_end)
        };
        if sx1 <= sx0 {
            continue;
        }
        let col_step = ((sx1 - sx0) / 8).max(1);
        let mut diff_hits = 0usize;
        let mut probes = 0usize;

        let mut y = y_start;
        while y < y_end {
            let row_off = y * stride;
            let mut x = sx0;
            while x < sx1 {
                let p = row_off + x * 4;
                let d = prev[p].abs_diff(curr[p]) as u16
                    + prev[p + 1].abs_diff(curr[p + 1]) as u16
                    + prev[p + 2].abs_diff(curr[p + 2]) as u16;
                if d > 8 {
                    diff_hits += 1;
                }
                probes += 1;
                x += col_step;
            }
            y += y_step;
        }
        if probes > 0 && diff_hits * 100 >= probes * 3 {
            *flag = true;
            changed_strips += 1;
        }
    }

    if changed_strips == 0 {
        // Double-check across the full height with fine stride in case change happened near top/bottom.
        let mut any_diff = false;
        let mut y = 0;
        let fine_y_step = (height / 64).max(1);
        while y < height && !any_diff {
            let row_off = y * stride;
            let mut x = x_start;
            while x < x_end {
                let p = row_off + x * 4;
                let d = prev[p].abs_diff(curr[p]) as u16
                    + prev[p + 1].abs_diff(curr[p + 1]) as u16
                    + prev[p + 2].abs_diff(curr[p + 2]) as u16;
                if d > 8 {
                    any_diff = true;
                    break;
                }
                x += full_step;
            }
            y += fine_y_step;
        }
        return (Vec::new(), any_diff);
    }

    let mut cols = Vec::with_capacity(target_cols + strip_count);
    let per_strip_target = (target_cols / changed_strips).clamp(6, 36);
    for (si, &is_changed) in strip_changed.iter().enumerate() {
        if !is_changed {
            continue;
        }
        let sx0 = x_start + si * strip_w;
        let sx1 = if si + 1 == strip_count {
            x_end
        } else {
            (sx0 + strip_w).min(x_end)
        };
        let step = ((sx1 - sx0) / per_strip_target).max(1);
        let mut x = sx0;
        while x < sx1 {
            cols.push(x);
            x += step;
        }
    }

    if cols.is_empty() {
        let mut x = x_start;
        while x < x_end {
            cols.push(x);
            x += full_step;
        }
    }
    (cols, true)
}

#[inline]
fn row_diff_mad_cols(a: &[u8], b: &[u8], ya: usize, yb: usize, width: usize, cols: &[usize]) -> f32 {
    let stride = width * 4;
    let off_a = ya * stride;
    let off_b = yb * stride;
    let mut sum = 0u64;
    let mut count = 0u64;
    for &x in cols {
        let pa = off_a + x * 4;
        let pb = off_b + x * 4;
        sum += a[pa].abs_diff(b[pb]) as u64
            + a[pa + 1].abs_diff(b[pb + 1]) as u64
            + a[pa + 2].abs_diff(b[pb + 2]) as u64;
        count += 3;
    }
    if count == 0 {
        0.0
    } else {
        sum as f32 / count as f32
    }
}

/// Fraction of sampled pixels in row `y` that are practically unchanged (`<= 3` avg RGB diff).
#[inline]
fn row_static_inlier_ratio(
    prev: &[u8],
    curr: &[u8],
    y: usize,
    width: usize,
    cols: &[usize],
) -> f32 {
    if cols.is_empty() {
        return 1.0;
    }
    let stride = width * 4;
    let off = y * stride;
    let mut same = 0usize;
    for &x in cols {
        let p = off + x * 4;
        let d = prev[p].abs_diff(curr[p]) as u16
            + prev[p + 1].abs_diff(curr[p + 1]) as u16
            + prev[p + 2].abs_diff(curr[p + 2]) as u16;
        if d <= 9 {
            same += 1;
        }
    }
    same as f32 / cols.len() as f32
}

fn compute_row_sig_cols(buf: &[u8], y: usize, width: usize, cols: &[usize]) -> RowSig {
    let row_off = y * width * 4;
    let mut sum_b = 0u64;
    let mut sum_g = 0u64;
    let mut sum_r = 0u64;
    let mut sum_grad = 0u64;
    let mut count = 0u64;
    let mut prev_luma: i32 = -1;

    for &x in cols {
        let p = row_off + x * 4;
        let b = buf[p] as u64;
        let g = buf[p + 1] as u64;
        let r = buf[p + 2] as u64;
        sum_b += b;
        sum_g += g;
        sum_r += r;
        let luma = ((r * 3 + g * 6 + b) / 10) as i32;
        if prev_luma >= 0 {
            sum_grad += luma.abs_diff(prev_luma) as u64;
        }
        prev_luma = luma;
        count += 1;
    }
    if count == 0 {
        return RowSig {
            mean_b: 0,
            mean_g: 0,
            mean_r: 0,
            grad: 0,
        };
    }
    let grad_count = count.saturating_sub(1).max(1);
    RowSig {
        mean_b: (sum_b / count) as u16,
        mean_g: (sum_g / count) as u16,
        mean_r: (sum_r / count) as u16,
        grad: (sum_grad / grad_count) as u16,
    }
}

/// Checks if two frames are practically identical (fast settle check).
pub(crate) fn frames_are_similar(a: &[u8], b: &[u8], width: u32, height: u32) -> bool {
    let w = width as usize;
    let h = height as usize;
    let expected = w.saturating_mul(h).saturating_mul(4);
    if w == 0 || h == 0 || a.len() != expected || b.len() != expected {
        return false;
    }
    let (x_start, x_end) = base_horizontal_bounds(w);
    let span = x_end - x_start;
    let col_step = (span / 160).max(1);
    let y_step = (h / 48).max(1);
    let stride = w * 4;
    let mut sum = 0u64;
    let mut count = 0u64;
    let mut y = 0;
    while y < h {
        let row_off = y * stride;
        let mut x = x_start;
        while x < x_end {
            let p = row_off + x * 4;
            sum += a[p].abs_diff(b[p]) as u64
                + a[p + 1].abs_diff(b[p + 1]) as u64
                + a[p + 2].abs_diff(b[p + 2]) as u64;
            count += 3;
            x += col_step;
        }
        y += y_step;
    }
    count > 0 && (sum as f32 / count as f32) < 0.85
}

/// Finds the downward vertical scroll offset `dy` between consecutive BGRA frames `prev` and `curr`.
/// Automatically detects the active changing vertical pane (ignoring fixed left/right sidebars and
/// scrollbars), tolerates animated icons/cursors inside sticky headers & footers, and determines
/// exact sticky chrome bounds AFTER `dy` is confirmed.
pub(crate) fn find_vertical_scroll_offset(
    prev: &[u8],
    curr: &[u8],
    width: u32,
    height: u32,
) -> MatchOutcome {
    let w = width as usize;
    let h = height as usize;
    match w.checked_mul(h).and_then(|px| px.checked_mul(4)) {
        Some(n) if n > 0 && prev.len() == n && curr.len() == n => {}
        _ => return MatchOutcome::Unmatched,
    }
    if h < 32 || w < 16 {
        return MatchOutcome::Unmatched;
    }

    let (cols, any_changed) = build_active_sample_columns(prev, curr, w, h);
    if !any_changed {
        return MatchOutcome::NoChange;
    }
    if cols.is_empty() {
        // Tiny change happened only outside central zone (e.g. blinking clock/cursor/hover icon).
        return MatchOutcome::NoChange;
    }

    // Identify coarse vertical extent of changed rows so large top/bottom chrome is ignored
    // during matching, WITHOUT stopping prematurely on a small animated spot (e.g. tab spinner).
    let mut act_top = 0usize;
    let mut act_bot = h;
    let max_trim = h / 3;
    while act_top < max_trim && row_static_inlier_ratio(prev, curr, act_top, w, &cols) >= 0.97 {
        act_top += 1;
    }
    while act_bot > h.saturating_sub(max_trim)
        && row_static_inlier_ratio(prev, curr, act_bot - 1, w, &cols) >= 0.97
    {
        act_bot -= 1;
    }
    if act_bot <= act_top + 24 {
        return MatchOutcome::NoChange;
    }

    let act_h = act_bot - act_top;
    let min_overlap = (act_h / 7).clamp(24, 96).min(act_h.saturating_sub(4));
    if act_h <= min_overlap + 2 {
        return MatchOutcome::NoChange;
    }
    let max_dy = act_h - min_overlap;
    let min_dy = 2usize;

    // Precompute compact 1D row signatures over the active pane columns.
    let mut prev_sigs = Vec::with_capacity(act_h);
    let mut curr_sigs = Vec::with_capacity(act_h);
    for y in act_top..act_bot {
        prev_sigs.push(compute_row_sig_cols(prev, y, w, &cols));
        curr_sigs.push(compute_row_sig_cols(curr, y, w, &cols));
    }

    // Collect informative (high-gradient) rows relative to `act_top`.
    let mut info_rows = Vec::with_capacity(act_h);
    for (idx, sig) in curr_sigs.iter().enumerate() {
        if sig.grad >= 3 {
            info_rows.push(idx);
        }
    }
    let has_strong_texture = info_rows.len() >= 10;

    // Coarse pass: score every candidate `dy` using trimmed signature distance (dropping worst 25%
    // rows) so even an un-trimmed sticky header with a spinner inside `act_top..act_bot` can't hide
    // the true scroll offset.
    const MAX_CANDIDATES: usize = 16;
    let mut top_candidates: Vec<(u64, usize)> = Vec::with_capacity(MAX_CANDIDATES + 1);
    let mut sample_rows = Vec::with_capacity(32);
    let mut row_scores = Vec::with_capacity(32);

    for dy in min_dy..=max_dy {
        let ov = act_h - dy;
        sample_rows.clear();

        if has_strong_texture {
            let last = info_rows.partition_point(|&r| r < ov);
            if last >= 6 {
                // Skip very top/bottom margin inside overlap when plenty of informative rows exist.
                let edge_skip = if last > 24 { (last / 10).min(6) } else { 0 };
                let lo = edge_skip;
                let hi = last - edge_skip;
                let avail = hi.saturating_sub(lo);
                if avail >= 6 {
                    let target = avail.min(28);
                    for i in 0..target {
                        let pos = lo + (i * (avail - 1)) / target.saturating_sub(1).max(1);
                        sample_rows.push(info_rows[pos]);
                    }
                }
            }
        }
        if sample_rows.is_empty() {
            let target = ov.min(28);
            for i in 0..target {
                let r = if target > 1 {
                    (i * (ov - 1)) / (target - 1)
                } else {
                    0
                };
                sample_rows.push(r);
            }
        }

        row_scores.clear();
        for &r in &sample_rows {
            row_scores.push(curr_sigs[r].dist(prev_sigs[r + dy]));
        }
        row_scores.sort_unstable();
        let keep = ((row_scores.len() * 3) / 4).max(1);
        let sum: u64 = row_scores[..keep].iter().map(|&v| v as u64).sum();
        let avg_score = (sum * 16) / (keep as u64);

        if top_candidates.len() < MAX_CANDIDATES {
            top_candidates.push((avg_score, dy));
            top_candidates.sort_unstable();
        } else if avg_score < top_candidates[MAX_CANDIDATES - 1].0 {
            top_candidates[MAX_CANDIDATES - 1] = (avg_score, dy);
            top_candidates.sort_unstable();
        }
    }

    // Fine 2D verification on top candidates and their ±1 pixel neighbors.
    let mut verified_dys: Vec<usize> = Vec::with_capacity(top_candidates.len() * 3);
    for &(_, dy) in &top_candidates {
        for off in -1isize..=1isize {
            let cand = (dy as isize + off) as usize;
            if cand >= min_dy && cand <= max_dy && !verified_dys.contains(&cand) {
                verified_dys.push(cand);
            }
        }
    }

    let mut row_diffs = Vec::with_capacity(48);
    let mut best: Option<(usize, f32)> = None;
    let mut best_rank = f32::MAX;

    for dy in verified_dys {
        let ov = act_h - dy;
        let sample_count = ov.min(48);
        row_diffs.clear();
        let mut informative_matched = 0usize;
        let mut inliers = 0usize;

        for i in 0..sample_count {
            let r = if sample_count > 1 {
                (i * (ov - 1)) / (sample_count - 1)
            } else {
                0
            };
            let abs_curr = act_top + r;
            let abs_prev = act_top + r + dy;
            let d = row_diff_mad_cols(prev, curr, abs_prev, abs_curr, w, &cols);
            if d <= 14.0 {
                inliers += 1;
                if curr_sigs[r].grad >= 3 || prev_sigs[r + dy].grad >= 3 {
                    informative_matched += 1;
                }
            }
            row_diffs.push(d);
        }

        if row_diffs.is_empty() {
            continue;
        }
        if has_strong_texture && informative_matched < 2 {
            continue;
        }
        let inlier_ratio = inliers as f32 / row_diffs.len() as f32;
        if inlier_ratio < 0.65 {
            continue;
        }

        row_diffs.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let keep = ((row_diffs.len() * 7) / 10).max(1);
        let trimmed_mad: f32 = row_diffs[..keep].iter().sum::<f32>() / keep as f32;
        if trimmed_mad > 11.0 {
            continue;
        }

        let rank = trimmed_mad + (dy as f32 / act_h as f32) * 0.25;
        if rank < best_rank {
            best_rank = rank;
            best = Some((dy, trimmed_mad));
        }
    }

    let Some((dy, mad)) = best else {
        return MatchOutcome::Unmatched;
    };

    // Post-match sticky header / footer detection using confirmed `dy`.
    // A row belongs to sticky chrome if most of its pixels stayed unchanged (better explained as
    // static than as scrolled by `dy`).
    let max_header = (h / 2).min(h.saturating_sub(dy + 12));
    let mut header_h = 0usize;
    while header_h < max_header {
        let static_ratio = row_static_inlier_ratio(prev, curr, header_h, w, &cols);
        if static_ratio >= 0.85 {
            let static_mad = row_diff_mad_cols(prev, curr, header_h, header_h, w, &cols);
            let shifted_mad = if header_h + dy < h {
                row_diff_mad_cols(prev, curr, header_h + dy, header_h, w, &cols)
            } else {
                255.0
            };
            if static_mad <= 3.5 && (static_mad <= 1.2 || static_mad + 1.5 < shifted_mad) {
                header_h += 1;
                continue;
            }
        }
        break;
    }

    let max_footer = (h / 2).min(h.saturating_sub(header_h + dy + 12));
    let mut footer_h = 0usize;
    while footer_h < max_footer {
        let y = h - 1 - footer_h;
        let static_ratio = row_static_inlier_ratio(prev, curr, y, w, &cols);
        if static_ratio >= 0.85 {
            let static_mad = row_diff_mad_cols(prev, curr, y, y, w, &cols);
            let shifted_mad = if y >= dy {
                row_diff_mad_cols(prev, curr, y, y - dy, w, &cols)
            } else {
                255.0
            };
            if static_mad <= 3.5 && (static_mad <= 1.2 || static_mad + 1.5 < shifted_mad) {
                footer_h += 1;
                continue;
            }
        }
        break;
    }

    MatchOutcome::Matched(StitchMatch {
        dy,
        header_h,
        footer_h,
        mad,
    })
}

/// Accumulates scrolled viewport captures seamlessly in CPU RAM while holding any detected
/// sticky footer out until `finalize()` so sticky bars appear once instead of repeating.
pub(crate) struct StitchCanvas {
    pub(crate) width: u32,
    pub(crate) viewport_h: u32,
    pub(crate) bounds: RECT,
    pub(crate) dpi: i32,
    body_bgra: Vec<u8>,
    body_h: usize,
    saved_footer_bgra: Vec<u8>,
    saved_footer_h: usize,
    prev_frame: Vec<u8>,
    pub(crate) frames_stitched: usize,
    pub(crate) hit_limit: bool,
}

impl StitchCanvas {
    pub(crate) fn new(first: CapturedFrame) -> Self {
        let width = first.width;
        let viewport_h = first.height;
        let bounds = first.bounds;
        let dpi = first.dpi;
        let body_bgra = first.bgra.clone();
        let prev_frame = first.bgra;
        Self {
            width,
            viewport_h,
            bounds,
            dpi,
            body_bgra,
            body_h: viewport_h as usize,
            saved_footer_bgra: Vec::new(),
            saved_footer_h: 0,
            prev_frame,
            frames_stitched: 1,
            hit_limit: false,
        }
    }

    #[inline]
    pub(crate) fn total_height(&self) -> usize {
        self.body_h + self.saved_footer_h
    }

    #[inline]
    pub(crate) fn prev_frame(&self) -> &[u8] {
        &self.prev_frame
    }

    /// Attempts to match and append `curr` (must have identical `width x viewport_h`).
    pub(crate) fn push_frame(&mut self, curr: Vec<u8>) -> MatchOutcome {
        let w = self.width as usize;
        let h = self.viewport_h as usize;
        if curr.len() != w * h * 4 || w == 0 || h == 0 {
            return MatchOutcome::Unmatched;
        }
        let outcome =
            find_vertical_scroll_offset(&self.prev_frame, &curr, self.width, self.viewport_h);
        match outcome {
            MatchOutcome::Matched(m) => self.apply_match(curr, m),
            other => other,
        }
    }

    /// Appends `curr` using a previously computed `StitchMatch` (avoids re-running matching).
    fn apply_match(&mut self, curr: Vec<u8>, m: StitchMatch) -> MatchOutcome {
        let w = self.width as usize;
        let h = self.viewport_h as usize;
        let stride = w * 4;
        if curr.len() != stride * h || w == 0 || h == 0 {
            return MatchOutcome::Unmatched;
        }
        if self.frames_stitched >= MAX_SCROLL_FRAMES {
            self.hit_limit = true;
            return MatchOutcome::NoChange;
        }

        // First time we confirm a sticky footer on frame 1 (rows identical at the bottom while
        // scrollable content above moved), detach it from `body` so it only appears once at the end.
        if self.frames_stitched == 1 && self.saved_footer_h == 0 && m.footer_h >= 6 {
            let keep_body = self.body_h.saturating_sub(m.footer_h);
            if keep_body > 0 {
                let foot_off = keep_body * stride;
                self.saved_footer_bgra = self.body_bgra.split_off(foot_off);
                self.saved_footer_h = m.footer_h;
                self.body_h = keep_body;
            }
        }

        let prev_body_end = h.saturating_sub(self.saved_footer_h);
        let start_y = prev_body_end.saturating_sub(m.dy).max(m.header_h);
        let new_footer_h = self.saved_footer_h.min(m.footer_h);
        let end_y = h.saturating_sub(new_footer_h);

        if end_y > start_y {
            let mut append_rows = end_y - start_y;
            let max_h_by_bytes = MAX_STITCH_BYTES / stride.max(1);
            let max_h = MAX_STITCH_HEIGHT.min(max_h_by_bytes);
            let avail_rows = max_h.saturating_sub(self.body_h + new_footer_h);
            if avail_rows == 0 {
                self.hit_limit = true;
                return MatchOutcome::NoChange;
            }
            if append_rows > avail_rows {
                append_rows = avail_rows;
                self.hit_limit = true;
            }

            let src_start = start_y * stride;
            let src_end = (start_y + append_rows) * stride;
            self.body_bgra.extend_from_slice(&curr[src_start..src_end]);
            self.body_h += append_rows;

            if new_footer_h > 0 {
                let foot_src = (h - new_footer_h) * stride;
                self.saved_footer_bgra.clear();
                self.saved_footer_bgra.extend_from_slice(&curr[foot_src..]);
                self.saved_footer_h = new_footer_h;
            } else {
                self.saved_footer_bgra.clear();
                self.saved_footer_h = 0;
            }

            self.prev_frame = curr;
            self.frames_stitched += 1;
            MatchOutcome::Matched(m)
        } else {
            MatchOutcome::NoChange
        }
    }

    pub(crate) fn finalize(mut self) -> CapturedFrame {
        if !self.saved_footer_bgra.is_empty() && self.saved_footer_h > 0 {
            let stride = (self.width as usize) * 4;
            let max_h_by_bytes = MAX_STITCH_BYTES / stride.max(1);
            let max_h = MAX_STITCH_HEIGHT.min(max_h_by_bytes);
            let avail_rows = max_h.saturating_sub(self.body_h);
            let copy_rows = self.saved_footer_h.min(avail_rows);
            if copy_rows > 0 {
                self.body_bgra
                    .extend_from_slice(&self.saved_footer_bgra[..copy_rows * stride]);
                self.body_h += copy_rows;
            }
        }
        let final_h = self.body_h as u32;
        CapturedFrame {
            width: self.width,
            height: final_h,
            bgra: self.body_bgra,
            bounds: RECT {
                left: self.bounds.left,
                top: self.bounds.top,
                right: self.bounds.right,
                bottom: self.bounds.top + final_h as i32,
            },
            dpi: self.dpi,
        }
    }
}

// =============================================================================
// Reusable GDI Region Capturer (Zero D3D11/GPU DLLs)
// =============================================================================

struct GdiRectCapturer {
    screen_dc: HDC,
    mem_dc: HDC,
    dib_bmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits_ptr: *mut u8,
    rect: RECT,
    width: u32,
    height: u32,
    byte_len: usize,
}

impl GdiRectCapturer {
    unsafe fn new(rect: RECT) -> Option<Self> {
        let width = (rect.right - rect.left).max(0) as u32;
        let height = (rect.bottom - rect.top).max(0) as u32;
        if width < MIN_CAPTURE_W as u32 || height < MIN_CAPTURE_H as u32 {
            return None;
        }
        let byte_len = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;

        let screen_dc = GetDC(HWND::default());
        if screen_dc.0.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.0.is_null() {
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return None;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0, // BI_RGB
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(dib_bmp) = CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            HANDLE::default(),
            0,
        ) else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return None;
        };
        if dib_bmp.0.is_null() || bits.is_null() {
            if !dib_bmp.0.is_null() {
                let _ = DeleteObject(dib_bmp);
            }
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return None;
        }

        let old_obj = SelectObject(mem_dc, dib_bmp);
        Some(Self {
            screen_dc,
            mem_dc,
            dib_bmp,
            old_obj,
            bits_ptr: bits.cast::<u8>(),
            rect,
            width,
            height,
            byte_len,
        })
    }

    unsafe fn capture_into(&self, dst: &mut Vec<u8>) -> bool {
        let ok = BitBlt(
            self.mem_dc,
            0,
            0,
            self.width as i32,
            self.height as i32,
            self.screen_dc,
            self.rect.left,
            self.rect.top,
            SRCCOPY | CAPTUREBLT,
        )
        .is_ok();
        if !ok {
            return false;
        }
        let _ = GdiFlush();
        let src = std::slice::from_raw_parts(self.bits_ptr, self.byte_len);
        dst.clear();
        dst.extend_from_slice(src);
        for px in dst.chunks_exact_mut(4) {
            px[3] = 255;
        }
        true
    }
}

impl Drop for GdiRectCapturer {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.0.is_null() {
                if !self.old_obj.0.is_null() {
                    SelectObject(self.mem_dc, self.old_obj);
                }
                if !self.dib_bmp.0.is_null() {
                    let _ = DeleteObject(self.dib_bmp);
                }
                let _ = DeleteDC(self.mem_dc);
            }
            if !self.screen_dc.0.is_null() {
                let _ = ReleaseDC(HWND::default(), self.screen_dc);
            }
        }
    }
}

// =============================================================================
// Synthetic Wheel Scrolling & Target Focusing
// =============================================================================

/// Sends `detents` discrete wheel-down (`WHEEL_DELTA` each) events so apps that clamp or animate
/// per-event wheel delta (Chromium, WinUI, Electron, legacy Win32) all scroll reliably.
fn send_wheel_down_detents(detents: i32) {
    let count = detents.clamp(1, 10) as usize;
    let inputs = [INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: (-WHEEL_DELTA) as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }; 10];
    unsafe {
        let _ = SendInput(&inputs[..count], size_of::<INPUT>() as i32);
    }
}

/// Safely brings the top-level window under `pt` to foreground without sending a mouse click
/// so `SendInput(MOUSEEVENTF_WHEEL)` works even when "Scroll inactive windows" is disabled.
unsafe fn focus_window_at_point(pt: POINT) {
    let own_pid = GetCurrentProcessId();
    let raw = WindowFromPoint(pt);
    if raw.0.is_null() {
        return;
    }
    let root = GetAncestor(raw, GA_ROOT);
    let target = if root.0.is_null() { raw } else { root };
    let mut pid = 0u32;
    GetWindowThreadProcessId(target, Some(&mut pid));
    if pid != 0 && pid != own_pid && GetForegroundWindow() != target {
        let _ = SetForegroundWindow(target);
    }
}

#[inline]
fn initial_wheel_detents(region_h: i32) -> i32 {
    if region_h >= 960 {
        5
    } else if region_h >= 620 {
        4
    } else if region_h >= 360 {
        3
    } else {
        2
    }
}

// =============================================================================
// Hollow Capture Border Window (Excluded from capture)
// =============================================================================

struct BorderWindow {
    hwnd: HWND,
}

impl BorderWindow {
    unsafe fn create(capture_rect: RECT, dpi: i32) -> Option<Self> {
        let Ok(hmod) = GetModuleHandleW(None) else {
            return None;
        };
        let hinstance = HINSTANCE(hmod.0);
        if !FRAME_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(frame_wnd_proc),
                hInstance: hinstance,
                lpszClassName: SCROLL_FRAME_WINDOW_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let gap = s(1, dpi).max(1);
        let thick = s(2, dpi).max(2);
        let pad = gap + thick;
        let x = capture_rect.left - pad;
        let y = capture_rect.top - pad;
        let w = (capture_rect.right - capture_rect.left) + pad * 2;
        let h = (capture_rect.bottom - capture_rect.top) + pad * 2;
        if w <= thick * 2 || h <= thick * 2 {
            return None;
        }

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            SCROLL_FRAME_WINDOW_CLASS,
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            HWND::default(),
            None,
            hinstance,
            None,
        )
        .ok()?;

        let outer = CreateRectRgn(0, 0, w, h);
        let inner = CreateRectRgn(thick, thick, w - thick, h - thick);
        let hollow = CreateRectRgn(0, 0, 0, 0);
        if !outer.0.is_null() && !inner.0.is_null() && !hollow.0.is_null() {
            let _ = CombineRgn(hollow, outer, inner, RGN_DIFF);
            if SetWindowRgn(hwnd, hollow, true) == 0 {
                let _ = DeleteObject(hollow);
            }
        } else if !hollow.0.is_null() {
            let _ = DeleteObject(hollow);
        }
        if !outer.0.is_null() {
            let _ = DeleteObject(outer);
        }
        if !inner.0.is_null() {
            let _ = DeleteObject(inner);
        }

        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 235, LWA_ALPHA);
        let _ = SetWindowDisplayAffinity(hwnd.0 as isize, WDA_EXCLUDEFROMCAPTURE);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        Some(Self { hwnd })
    }
}

impl Drop for BorderWindow {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe extern "system" fn frame_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE_VAL),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.0.is_null() {
                let brush = CreateSolidBrush(COL_ACCENT);
                if !brush.0.is_null() {
                    let _ = FillRect(hdc, &ps.rcPaint, brush);
                    let _ = DeleteObject(brush);
                }
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// =============================================================================
// Floating HUD Controller & Message Loop
// =============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum HudBtn {
    Capture,
    ToggleAuto,
    Finish,
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScrollPhase {
    AutoSettlingInitial,
    AutoCursorReady,
    AutoWaitingForFrame,
    AutoStabilizing,
    AutoUnmatchedRetry,
    Manual,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollExit {
    Finished,
    Cancelled,
}

struct ScrollHudState {
    width: i32,
    height: i32,
    dpi: i32,
    rect_capture: RECT,
    rect_toggle: RECT,
    rect_finish: RECT,
    rect_cancel: RECT,
    hovered: Option<HudBtn>,
    pressed: Option<HudBtn>,
    tracking_leave: bool,

    hud_hwnd: HWND,
    hud_rect: RECT,
    hud_excluded: bool,

    capturer: GdiRectCapturer,
    stitcher: StitchCanvas,
    scratch_a: Vec<u8>,
    scratch_b: Vec<u8>,
    capture_rect: RECT,
    wheel_anchor: POINT,
    orig_cursor: POINT,
    last_placed_cursor: POINT,
    cursor_moved: bool,

    auto_enabled: bool,
    phase: ScrollPhase,
    phase_started: Instant,
    last_scroll_sent: Instant,
    last_stabilize_poll: Instant,
    wheel_detents: i32,
    no_change_streak: u32,
    status_note: Option<&'static str>,

    esc_was_down: bool,
    enter_was_down: bool,
    exit_reason: Option<ScrollExit>,
    exit_done: bool,

    font_main: OwnedFont,
    font_btn: OwnedFont,
    canvas: Canvas,
}

impl ScrollHudState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        width: i32,
        height: i32,
        dpi: i32,
        capturer: GdiRectCapturer,
        stitcher: StitchCanvas,
        capture_rect: RECT,
        orig_cursor: POINT,
    ) -> Self {
        let btn_h = s(28, dpi);
        let btn_y = (height - btn_h) / 2;
        let pad_r = s(10, dpi);
        let gap = s(6, dpi);

        let cancel_w = s(68, dpi);
        let finish_w = s(70, dpi);
        let toggle_w = s(64, dpi);
        let capture_w = s(74, dpi);

        let cancel_l = width - pad_r - cancel_w;
        let finish_l = cancel_l - gap - finish_w;
        let toggle_l = finish_l - gap - toggle_w;
        let capture_l = toggle_l - gap - capture_w;

        let region_h = capture_rect.bottom - capture_rect.top;
        // Aim slightly right of center (55%) so narrow left sidebars are usually avoided.
        let wheel_anchor = POINT {
            x: capture_rect.left + ((capture_rect.right - capture_rect.left) * 55) / 100,
            y: (capture_rect.top + capture_rect.bottom) / 2,
        };
        let now = Instant::now();
        let esc_was_down = unsafe { (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0 };
        let enter_was_down = unsafe { (GetAsyncKeyState(VK_RETURN.0 as i32) as u16 & 0x8000) != 0 };

        Self {
            width,
            height,
            dpi,
            rect_capture: RECT {
                left: capture_l,
                top: btn_y,
                right: capture_l + capture_w,
                bottom: btn_y + btn_h,
            },
            rect_toggle: RECT {
                left: toggle_l,
                top: btn_y,
                right: toggle_l + toggle_w,
                bottom: btn_y + btn_h,
            },
            rect_finish: RECT {
                left: finish_l,
                top: btn_y,
                right: finish_l + finish_w,
                bottom: btn_y + btn_h,
            },
            rect_cancel: RECT {
                left: cancel_l,
                top: btn_y,
                right: cancel_l + cancel_w,
                bottom: btn_y + btn_h,
            },
            hovered: None,
            pressed: None,
            tracking_leave: false,
            hud_hwnd: HWND::default(),
            hud_rect: RECT::default(),
            hud_excluded: true,
            capturer,
            stitcher,
            scratch_a: Vec::new(),
            scratch_b: Vec::new(),
            capture_rect,
            wheel_anchor,
            orig_cursor,
            last_placed_cursor: orig_cursor,
            cursor_moved: false,
            auto_enabled: true,
            phase: ScrollPhase::AutoSettlingInitial,
            phase_started: now,
            last_scroll_sent: now,
            last_stabilize_poll: now,
            wheel_detents: initial_wheel_detents(region_h),
            no_change_streak: 0,
            status_note: None,
            esc_was_down,
            enter_was_down,
            exit_reason: None,
            exit_done: false,
            font_main: OwnedFont(unsafe { create_ui_font(dpi, 9, 600, ui_font_face()) }),
            font_btn: OwnedFont(unsafe { create_ui_font(dpi, 9, 500, ui_font_face()) }),
            canvas: Canvas::empty(),
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> Option<HudBtn> {
        if pt_in_rect(self.rect_capture, x, y) {
            Some(HudBtn::Capture)
        } else if pt_in_rect(self.rect_toggle, x, y) {
            Some(HudBtn::ToggleAuto)
        } else if pt_in_rect(self.rect_finish, x, y) {
            Some(HudBtn::Finish)
        } else if pt_in_rect(self.rect_cancel, x, y) {
            Some(HudBtn::Cancel)
        } else {
            None
        }
    }

    fn prepare_exit(&mut self, reason: ScrollExit) -> bool {
        if self.exit_done {
            return false;
        }
        self.exit_done = true;
        self.exit_reason = Some(reason);
        if self.cursor_moved {
            unsafe {
                let _ = SetCursorPos(self.orig_cursor.x, self.orig_cursor.y);
            }
            self.cursor_moved = false;
        }
        true
    }

    /// Captures the target region into `self.scratch_a`. If `WDA_EXCLUDEFROMCAPTURE` is unavailable
    /// (Windows 10 < 2004) and the HUD overlaps `capture_rect`, briefly hides the HUD for the blit.
    fn capture_viewport(&mut self) -> bool {
        let need_hide = !self.hud_excluded
            && !self.hud_hwnd.0.is_null()
            && rects_overlap(self.hud_rect, self.capture_rect);
        unsafe {
            if need_hide {
                let _ = ShowWindow(self.hud_hwnd, SW_HIDE);
                let _ = GdiFlush();
            }
            let ok = self.capturer.capture_into(&mut self.scratch_a);
            if need_hide {
                let _ = ShowWindow(self.hud_hwnd, SW_SHOWNOACTIVATE);
            }
            ok
        }
    }

    fn switch_to_manual(&mut self, note: &'static str, release_cursor: bool) {
        self.auto_enabled = false;
        self.phase = ScrollPhase::Manual;
        self.status_note = Some(note);
        self.scratch_b.clear();
        if release_cursor {
            // Do not snap the cursor back on exit after the user took over mouse control.
            self.cursor_moved = false;
        }
    }

    fn toggle_auto_mode(&mut self) {
        if !self.auto_enabled && !self.stitcher.hit_limit {
            self.auto_enabled = true;
            self.phase = ScrollPhase::AutoSettlingInitial;
            self.phase_started = Instant::now();
            self.no_change_streak = 0;
            self.scratch_b.clear();
            self.status_note = None;
        } else {
            self.switch_to_manual("Вручную · + Кадр", true);
        }
    }

    fn capture_manual_frame(&mut self) {
        if self.auto_enabled {
            self.switch_to_manual("Вручную · + Кадр", true);
        }
        if self.stitcher.hit_limit {
            self.status_note = Some("Лимит высоты");
            return;
        }
        if !self.capture_viewport() {
            self.status_note = Some("Ошибка захвата");
            return;
        }
        if frames_are_similar(
            self.stitcher.prev_frame(),
            &self.scratch_a,
            self.stitcher.width,
            self.stitcher.viewport_h,
        ) {
            self.status_note = Some("Нет сдвига");
            return;
        }
        let frame = std::mem::take(&mut self.scratch_a);
        match self.stitcher.push_frame(frame) {
            MatchOutcome::Matched(_) => {
                self.status_note = if self.stitcher.hit_limit {
                    Some("Лимит высоты")
                } else {
                    Some("Склеено")
                };
            }
            MatchOutcome::NoChange => {
                self.status_note = if self.stitcher.hit_limit {
                    Some("Лимит высоты")
                } else {
                    Some("Нет сдвига")
                };
            }
            MatchOutcome::Unmatched => {
                self.status_note = Some("Нет перекрытия");
            }
        }
    }

    fn position_and_focus_target(&mut self) {
        unsafe {
            let _ = SetCursorPos(self.wheel_anchor.x, self.wheel_anchor.y);
            let mut actual = POINT::default();
            if GetCursorPos(&mut actual).is_ok() {
                self.last_placed_cursor = actual;
            } else {
                self.last_placed_cursor = self.wheel_anchor;
            }
            focus_window_at_point(self.wheel_anchor);
        }
        self.cursor_moved = true;
    }

    fn user_moved_mouse_away(&self) -> bool {
        if !self.cursor_moved {
            return false;
        }
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return false;
        }
        let dx = (pt.x - self.last_placed_cursor.x).abs();
        let dy = (pt.y - self.last_placed_cursor.y).abs();
        dx > USER_MOUSE_PAUSE_DIST_PX || dy > USER_MOUSE_PAUSE_DIST_PX
    }

    fn adapt_wheel_step(&mut self, matched_dy: usize) {
        let region_h = (self.capture_rect.bottom - self.capture_rect.top).max(1) as usize;
        // Target ~40%–65% viewport advance per tick (35%–60% overlap).
        if matched_dy * 100 > region_h * 68 && self.wheel_detents > 1 {
            self.wheel_detents -= 1;
        } else if matched_dy * 100 < region_h * 20 && self.wheel_detents < 8 {
            self.wheel_detents += 1;
        }
    }

    fn handle_button_click(&mut self, btn: HudBtn) -> (bool, bool) {
        match btn {
            HudBtn::Capture => {
                self.capture_manual_frame();
                (true, false)
            }
            HudBtn::ToggleAuto => {
                self.toggle_auto_mode();
                (true, false)
            }
            HudBtn::Finish => (false, self.prepare_exit(ScrollExit::Finished)),
            HudBtn::Cancel => (false, self.prepare_exit(ScrollExit::Cancelled)),
        }
    }

    fn send_next_auto_scroll(&mut self) {
        self.position_and_focus_target();
        send_wheel_down_detents(self.wheel_detents);
        self.last_scroll_sent = Instant::now();
        self.phase = ScrollPhase::AutoWaitingForFrame;
    }

    /// Returns `(needs_repaint, should_destroy)`.
    fn process_auto_captured_frame(&mut self, frame: Vec<u8>) -> (bool, bool) {
        match self.stitcher.push_frame(frame) {
            MatchOutcome::Matched(m) => {
                self.no_change_streak = 0;
                self.status_note = None;
                self.adapt_wheel_step(m.dy);
                if self.stitcher.hit_limit {
                    self.switch_to_manual("Лимит высоты", false);
                } else {
                    self.send_next_auto_scroll();
                }
                (true, false)
            }
            MatchOutcome::NoChange => {
                if self.stitcher.hit_limit {
                    self.switch_to_manual("Лимит высоты", false);
                    return (true, false);
                }
                self.no_change_streak += 1;
                if self.no_change_streak >= MAX_CONSECUTIVE_NO_CHANGE {
                    if self.stitcher.frames_stitched > 1 {
                        return (false, self.prepare_exit(ScrollExit::Finished));
                    }
                    // Never silently exit on frame 1 if target didn't respond to synthetic wheel
                    // (e.g. elevated window, non-scrollable hover spot, or custom scroll container).
                    self.switch_to_manual("Вручную · + Кадр", false);
                    return (true, false);
                }
                // Try one slightly larger scroll pulse before concluding end-of-page.
                self.position_and_focus_target();
                send_wheel_down_detents((self.wheel_detents + 1).clamp(3, 7));
                self.last_scroll_sent = Instant::now();
                self.phase = ScrollPhase::AutoWaitingForFrame;
                (false, false)
            }
            MatchOutcome::Unmatched => {
                if self.phase != ScrollPhase::AutoUnmatchedRetry {
                    // Retry once after a short wait in case smooth-scroll / lazy images were mid-draw.
                    self.phase = ScrollPhase::AutoUnmatchedRetry;
                    self.phase_started = Instant::now();
                    (false, false)
                } else {
                    self.switch_to_manual("Вручную · + Кадр", false);
                    (true, false)
                }
            }
        }
    }

    /// Returns `(needs_repaint, should_destroy)`.
    fn tick(&mut self) -> (bool, bool) {
        if self.exit_done {
            return (false, false);
        }

        // Edge-triggered Escape / Enter polling without stealing window focus.
        let esc_down = unsafe { (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0 };
        let enter_down = unsafe { (GetAsyncKeyState(VK_RETURN.0 as i32) as u16 & 0x8000) != 0 };
        let esc_pressed = esc_down && !self.esc_was_down;
        let enter_pressed = enter_down && !self.enter_was_down;
        self.esc_was_down = esc_down;
        self.enter_was_down = enter_down;

        if esc_pressed {
            return (false, self.prepare_exit(ScrollExit::Cancelled));
        }
        if enter_pressed {
            return (false, self.prepare_exit(ScrollExit::Finished));
        }

        let now = Instant::now();
        let mut dirty = false;
        let mut should_destroy = false;

        match self.phase {
            ScrollPhase::AutoSettlingInitial => {
                if now.duration_since(self.phase_started)
                    >= Duration::from_millis(AUTO_SETTLE_INITIAL_MS)
                {
                    self.position_and_focus_target();
                    self.phase = ScrollPhase::AutoCursorReady;
                    self.phase_started = now;
                }
            }
            ScrollPhase::AutoCursorReady => {
                if self.user_moved_mouse_away() {
                    self.switch_to_manual("Пауза · + Кадр", true);
                    dirty = true;
                } else if now.duration_since(self.phase_started)
                    >= Duration::from_millis(AUTO_CURSOR_SETTLE_MS)
                {
                    self.send_next_auto_scroll();
                }
            }
            ScrollPhase::AutoWaitingForFrame => {
                if self.user_moved_mouse_away() {
                    self.switch_to_manual("Пауза · + Кадр", true);
                    dirty = true;
                } else if now.duration_since(self.last_scroll_sent)
                    >= Duration::from_millis(AUTO_WAIT_AFTER_WHEEL_MS)
                {
                    if !self.capture_viewport() {
                        self.switch_to_manual("Ошибка захвата", false);
                        dirty = true;
                    } else if frames_are_similar(
                        self.stitcher.prev_frame(),
                        &self.scratch_a,
                        self.stitcher.width,
                        self.stitcher.viewport_h,
                    ) {
                        let frame = std::mem::take(&mut self.scratch_a);
                        let (d, destroy) = self.process_auto_captured_frame(frame);
                        dirty = d;
                        should_destroy = destroy;
                    } else {
                        // Frame changed: wait non-blockingly for smooth-scroll animation to settle.
                        std::mem::swap(&mut self.scratch_a, &mut self.scratch_b);
                        self.last_stabilize_poll = now;
                        self.phase = ScrollPhase::AutoStabilizing;
                    }
                }
            }
            ScrollPhase::AutoStabilizing => {
                if self.user_moved_mouse_away() {
                    self.switch_to_manual("Пауза · + Кадр", true);
                    dirty = true;
                } else if now.duration_since(self.last_stabilize_poll)
                    >= Duration::from_millis(AUTO_STABILIZE_POLL_MS)
                {
                    self.last_stabilize_poll = now;
                    if !self.capture_viewport() {
                        let frame = std::mem::take(&mut self.scratch_b);
                        let (d, destroy) = self.process_auto_captured_frame(frame);
                        dirty = d;
                        should_destroy = destroy;
                    } else {
                        let settled = frames_are_similar(
                            &self.scratch_b,
                            &self.scratch_a,
                            self.stitcher.width,
                            self.stitcher.viewport_h,
                        );
                        let timed_out = now.duration_since(self.last_scroll_sent)
                            >= Duration::from_millis(AUTO_MAX_WAIT_MS);
                        if settled || timed_out {
                            let frame = std::mem::take(&mut self.scratch_a);
                            let (d, destroy) = self.process_auto_captured_frame(frame);
                            dirty = d;
                            should_destroy = destroy;
                        } else {
                            std::mem::swap(&mut self.scratch_a, &mut self.scratch_b);
                        }
                    }
                }
            }
            ScrollPhase::AutoUnmatchedRetry => {
                if self.user_moved_mouse_away() {
                    self.switch_to_manual("Пауза · + Кадр", true);
                    dirty = true;
                } else if now.duration_since(self.phase_started)
                    >= Duration::from_millis(AUTO_UNMATCHED_RETRY_MS)
                {
                    if !self.capture_viewport() {
                        self.switch_to_manual("Ошибка захвата", false);
                        dirty = true;
                    } else {
                        let frame = std::mem::take(&mut self.scratch_a);
                        let (d, destroy) = self.process_auto_captured_frame(frame);
                        dirty = d;
                        should_destroy = destroy;
                    }
                }
            }
            ScrollPhase::Manual => {}
        }

        (dirty, should_destroy)
    }

    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }

        let w = self.width.max(1);
        let h = self.height.max(1);
        let dpi = self.dpi.max(96);
        let scale = (dpi as f32 / 96.0).max(1.0);
        let border_w = scale.round().max(1.0);
        let btn_radius = s(5, dpi) as f32;

        self.canvas.reset(w, h, COL_BG);
        self.canvas.draw_rounded_box(
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            s(8, dpi) as f32,
            COL_CARD,
            Some((COL_ACCENT, border_w)),
        );

        let dot_col = if self.stitcher.hit_limit {
            COL_WARNING_TEXT
        } else if self.auto_enabled {
            COL_ACCENT
        } else {
            COL_SUCCESS_TEXT
        };
        let dot_cx = s(18, dpi) as f32;
        let dot_cy = (h as f32) * 0.5;
        self.canvas.draw_circle(dot_cx, dot_cy, s(4, dpi) as f32, dot_col);

        let draw_btn = |canvas: &mut Canvas,
                        r: RECT,
                        btn: HudBtn,
                        primary: bool,
                        accent_outline: bool,
                        hovered: Option<HudBtn>,
                        pressed: Option<HudBtn>| {
            let is_h = hovered == Some(btn);
            let is_p = pressed == Some(btn);
            let (bg, border) = if primary {
                let bg = if is_p {
                    COL_PRIMARY_PRESS
                } else if is_h {
                    COL_PRIMARY_HOVER
                } else {
                    COL_PRIMARY_BG
                };
                (bg, None)
            } else {
                let bg = if is_p {
                    COL_BTN_PRESS
                } else if is_h {
                    COL_BTN_HOVER
                } else {
                    COL_BTN_BG
                };
                let b = if accent_outline && !is_h {
                    COL_ACCENT
                } else if is_h {
                    COL_BTN_BORDER_HOVER
                } else {
                    COL_BTN_BORDER
                };
                (bg, Some((b, border_w)))
            };
            canvas.draw_rounded_box(r, btn_radius, bg, border);
        };
        let manual_active = !self.auto_enabled && !self.stitcher.hit_limit;
        draw_btn(
            &mut self.canvas,
            self.rect_capture,
            HudBtn::Capture,
            false,
            manual_active,
            self.hovered,
            self.pressed,
        );
        draw_btn(
            &mut self.canvas,
            self.rect_toggle,
            HudBtn::ToggleAuto,
            false,
            false,
            self.hovered,
            self.pressed,
        );
        draw_btn(
            &mut self.canvas,
            self.rect_finish,
            HudBtn::Finish,
            true,
            false,
            self.hovered,
            self.pressed,
        );
        draw_btn(
            &mut self.canvas,
            self.rect_cancel,
            HudBtn::Cancel,
            false,
            false,
            self.hovered,
            self.pressed,
        );

        let mem_dc = CreateCompatibleDC(hdc);
        if !mem_dc.0.is_null() {
            let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
            if !mem_bmp.0.is_null() {
                let old_bmp = SelectObject(mem_dc, mem_bmp);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: 0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let _ = SetDIBitsToDevice(
                    mem_dc,
                    0,
                    0,
                    w as u32,
                    h as u32,
                    0,
                    0,
                    0,
                    h as u32,
                    self.canvas.pixels.as_ptr().cast(),
                    &bmi,
                    DIB_RGB_COLORS,
                );

                SetBkMode(mem_dc, TRANSPARENT);
                let status_text = if let Some(note) = self.status_note {
                    format!(
                        "{}×{} · {} к. · {}",
                        self.stitcher.width,
                        self.stitcher.total_height(),
                        self.stitcher.frames_stitched,
                        note
                    )
                } else if self.auto_enabled {
                    format!(
                        "{}×{} · {} к. · Автопрокрутка",
                        self.stitcher.width,
                        self.stitcher.total_height(),
                        self.stitcher.frames_stitched
                    )
                } else {
                    format!(
                        "{}×{} · {} к.",
                        self.stitcher.width,
                        self.stitcher.total_height(),
                        self.stitcher.frames_stitched
                    )
                };

                draw_text_line(
                    mem_dc,
                    self.font_main.0,
                    COL_TEXT_PRIMARY,
                    RECT {
                        left: s(30, dpi),
                        top: 0,
                        right: self.rect_capture.left - s(8, dpi),
                        bottom: h,
                    },
                    &status_text,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                draw_text_line(
                    mem_dc,
                    self.font_btn.0,
                    if self.stitcher.hit_limit {
                        COL_TEXT_MUTED
                    } else {
                        COL_TEXT_PRIMARY
                    },
                    self.rect_capture,
                    "+ Кадр",
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                let toggle_label = if self.auto_enabled { "Пауза" } else { "Авто" };
                draw_text_line(
                    mem_dc,
                    self.font_btn.0,
                    if !self.auto_enabled && self.stitcher.hit_limit {
                        COL_TEXT_MUTED
                    } else {
                        COL_TEXT_PRIMARY
                    },
                    self.rect_toggle,
                    toggle_label,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                draw_text_line(
                    mem_dc,
                    self.font_btn.0,
                    COL_TEXT_PRIMARY,
                    self.rect_finish,
                    "Готово",
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                draw_text_line(
                    mem_dc,
                    self.font_btn.0,
                    COL_TEXT_MUTED,
                    self.rect_cancel,
                    "Отмена",
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(mem_bmp);
            }
            let _ = DeleteDC(mem_dc);
        }

        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<ScrollHudState>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state_cell = &*ptr;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE_VAL),
        WM_PAINT => {
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                state.paint(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (mx, my) = unpack_lparam_coords(lparam);
            let (need_track, need_repaint) = if let Ok(mut state) = state_cell.try_borrow_mut() {
                let track = !state.tracking_leave;
                if track {
                    state.tracking_leave = true;
                }
                let hit = state.hit_test(mx, my);
                let changed = hit != state.hovered;
                if changed {
                    state.hovered = hit;
                }
                (track, changed)
            } else {
                (false, false)
            };
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            if need_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let need_repaint = if let Ok(mut state) = state_cell.try_borrow_mut() {
                state.tracking_leave = false;
                if state.hovered.is_some() {
                    state.hovered = None;
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if need_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (mx, my) = unpack_lparam_coords(lparam);
            let hit = state_cell
                .try_borrow_mut()
                .ok()
                .and_then(|mut state| {
                    let h = state.hit_test(mx, my);
                    state.pressed = h;
                    h
                });
            if hit.is_some() {
                SetCapture(hwnd);
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (mx, my) = unpack_lparam_coords(lparam);
            let (had_press, clicked) = if let Ok(mut state) = state_cell.try_borrow_mut() {
                let pressed = state.pressed.take();
                let had = pressed.is_some();
                let hit = state.hit_test(mx, my);
                let btn = match pressed {
                    Some(b) if hit == Some(b) => Some(b),
                    _ => None,
                };
                (had, btn)
            } else {
                (false, None)
            };
            // Drop RefCell borrow before `ReleaseCapture` synchronously sends `WM_CAPTURECHANGED`.
            if had_press {
                let _ = ReleaseCapture();
            }
            if let Some(btn) = clicked {
                let (dirty, should_destroy) = state_cell
                    .try_borrow_mut()
                    .ok()
                    .map(|mut s| s.handle_button_click(btn))
                    .unwrap_or((false, false));
                if should_destroy {
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                if dirty {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let changed = state_cell
                .try_borrow_mut()
                .ok()
                .map(|mut s| s.pressed.take().is_some())
                .unwrap_or(false);
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == SCROLL_TIMER_ID {
                let (dirty, should_destroy) = state_cell
                    .try_borrow_mut()
                    .ok()
                    .map(|mut s| s.tick())
                    .unwrap_or((false, false));
                if should_destroy {
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                if dirty {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let should_destroy = state_cell
                .try_borrow_mut()
                .ok()
                .map(|mut s| s.prepare_exit(ScrollExit::Cancelled))
                .unwrap_or(true);
            if should_destroy {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, SCROLL_TIMER_ID);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Runs the interactive scrolling capture session strictly inside the ephemeral `--shot-scroll`
/// child process for `initial_frame.bounds`.
/// Returns `Some(stitched_frame)` on completion or `None` if cancelled / region too small.
pub(crate) fn run_scrolling_capture(initial_frame: CapturedFrame) -> Option<CapturedFrame> {
    let capture_rect = initial_frame.bounds;
    let cw = capture_rect.right - capture_rect.left;
    let ch = capture_rect.bottom - capture_rect.top;
    if cw < MIN_CAPTURE_W || ch < MIN_CAPTURE_H {
        return None;
    }

    // Give DWM ~80ms after closing the selection overlay so the underlying app paints cleanly.
    thread::sleep(Duration::from_millis(80));

    let capturer = unsafe { GdiRectCapturer::new(capture_rect) }?;
    let mut fresh_bgra = Vec::new();
    let first_frame = if unsafe { capturer.capture_into(&mut fresh_bgra) } {
        CapturedFrame {
            width: capturer.width,
            height: capturer.height,
            bgra: fresh_bgra,
            bounds: capture_rect,
            dpi: initial_frame.dpi.max(96),
        }
    } else {
        initial_frame
    };

    let center_pt = POINT {
        x: (capture_rect.left + capture_rect.right) / 2,
        y: (capture_rect.top + capture_rect.bottom) / 2,
    };
    let (work_rect, dpi) = get_monitor_at_point(center_pt)
        .or_else(get_primary_monitor)
        .map(|m| (m.rc_work, (m.dpi as i32).max(96)))
        .unwrap_or((capture_rect, first_frame.dpi.max(96)));

    let margin = s(10, dpi);
    let work_w = (work_rect.right - work_rect.left).max(1);
    let max_hud_w = (work_w - margin * 2).max(work_w.min(s(320, dpi)));
    let hud_w = s(580, dpi).min(max_hud_w).max(1);
    let hud_h = s(44, dpi);

    let min_x = work_rect.left + ((work_w - hud_w) / 2).clamp(0, margin);
    let max_x = (work_rect.right - hud_w - ((work_w - hud_w) / 2).clamp(0, margin)).max(min_x);
    let hud_x = (center_pt.x - hud_w / 2).clamp(min_x, max_x);

    let hud_y = if capture_rect.bottom + margin + hud_h <= work_rect.bottom {
        capture_rect.bottom + margin
    } else if capture_rect.top - margin - hud_h >= work_rect.top {
        capture_rect.top - margin - hud_h
    } else {
        (work_rect.bottom - hud_h - margin).max(work_rect.top)
    };

    let mut orig_cursor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut orig_cursor);
    }

    let stitcher = StitchCanvas::new(first_frame);
    let _border_win = unsafe { BorderWindow::create(capture_rect, dpi) };

    let state = unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            return None;
        };
        let hinstance = HINSTANCE(hmod.0);
        if !HUD_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(hud_wnd_proc),
                hInstance: hinstance,
                lpszClassName: SCROLL_HUD_WINDOW_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let state_ptr = Box::into_raw(Box::new(RefCell::new(ScrollHudState::new(
            hud_w,
            hud_h,
            dpi,
            capturer,
            stitcher,
            capture_rect,
            orig_cursor,
        ))));
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            SCROLL_HUD_WINDOW_CLASS,
            PCWSTR::null(),
            WS_POPUP,
            hud_x,
            hud_y,
            hud_w,
            hud_h,
            HWND::default(),
            None,
            hinstance,
            Some(state_ptr.cast()),
        ) else {
            drop(Box::from_raw(state_ptr));
            return None;
        };

        let corner: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const u32).cast(),
            size_of::<u32>() as u32,
        );
        let excluded = SetWindowDisplayAffinity(hwnd.0 as isize, WDA_EXCLUDEFROMCAPTURE) != 0;
        if let Ok(mut st) = (*state_ptr).try_borrow_mut() {
            st.hud_hwnd = hwnd;
            st.hud_rect = RECT {
                left: hud_x,
                top: hud_y,
                right: hud_x + hud_w,
                bottom: hud_y + hud_h,
            };
            st.hud_excluded = excluded;
        }

        let _ = SetTimer(hwnd, SCROLL_TIMER_ID, SCROLL_TICK_MS, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            hud_x,
            hud_y,
            hud_w,
            hud_h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        Box::from_raw(state_ptr).into_inner()
    };

    drop(_border_win);

    if state.cursor_moved {
        unsafe {
            let _ = SetCursorPos(state.orig_cursor.x, state.orig_cursor.y);
        }
    }

    match state.exit_reason {
        Some(ScrollExit::Finished) => Some(state.stitcher.finalize()),
        _ => None,
    }
}

// =============================================================================
// Unit Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_doc_row_color(doc_y: usize, x: usize) -> [u8; 4] {
        let band = doc_y / 14;
        let h1 = ((doc_y as u32).wrapping_mul(2_654_435_761) ^ (band as u32).wrapping_mul(40503)) as usize;
        let b = ((h1 + x * (3 + (band % 7))) & 0xFF) as u8;
        let g = (((h1 >> 8) + x * (5 + (doc_y % 11))) & 0xFF) as u8;
        let r = (((h1 >> 16) + x * (2 + (band % 13)) + doc_y * 7) & 0xFF) as u8;
        [b, g, r, 255]
    }

    fn render_viewport(
        w: usize,
        h: usize,
        scroll_y: usize,
        header_h: usize,
        footer_h: usize,
        with_scrollbar: bool,
    ) -> Vec<u8> {
        let mut buf = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let px = if with_scrollbar && x >= w - 16 {
                    if y >= (scroll_y / 4) && y < (scroll_y / 4) + 60 {
                        [120, 120, 120, 255]
                    } else {
                        [32, 32, 32, 255]
                    }
                } else if y < header_h {
                    [45, 50, 60 + ((x * 3) & 0x3F) as u8, 255]
                } else if y >= h - footer_h {
                    [20, 90, 40 + ((x * 5) & 0x3F) as u8, 255]
                } else {
                    make_doc_row_color(scroll_y + y - header_h, x)
                };
                let off = (y * w + x) * 4;
                buf[off..off + 4].copy_from_slice(&px);
            }
        }
        buf
    }

    fn render_with_sidebar(
        w: usize,
        h: usize,
        scroll_y: usize,
        sidebar_w: usize,
        header_h: usize,
        footer_h: usize,
    ) -> Vec<u8> {
        let mut buf = render_viewport(w, h, scroll_y, header_h, footer_h, true);
        for y in 0..h {
            for x in 0..sidebar_w {
                // Distinct static left sidebar pattern (like VS Code / Discord / Settings).
                let px = [28 + (y % 17) as u8, 30 + (x % 19) as u8, 36 + ((x + y) % 13) as u8, 255];
                let off = (y * w + x) * 4;
                buf[off..off + 4].copy_from_slice(&px);
            }
        }
        buf
    }

    fn frame_from(w: usize, h: usize, bgra: Vec<u8>) -> CapturedFrame {
        CapturedFrame {
            width: w as u32,
            height: h as u32,
            bgra,
            bounds: RECT {
                left: 100,
                top: 100,
                right: 100 + w as i32,
                bottom: 100 + h as i32,
            },
            dpi: 96,
        }
    }

    #[test]
    fn stitch_plain_vertical_scroll_is_pixel_exact() {
        let (w, h) = (320, 240);
        let f0 = render_viewport(w, h, 0, 0, 0, false);
        let f1 = render_viewport(w, h, 110, 0, 0, false);
        let f2 = render_viewport(w, h, 235, 0, 0, false);

        let mut stitch = StitchCanvas::new(frame_from(w, h, f0));
        match stitch.push_frame(f1) {
            MatchOutcome::Matched(m) => assert_eq!(m.dy, 110),
            other => panic!("expected match for f1, got {:?}", other),
        }
        match stitch.push_frame(f2) {
            MatchOutcome::Matched(m) => assert_eq!(m.dy, 125),
            other => panic!("expected match for f2, got {:?}", other),
        }

        let out = stitch.finalize();
        assert_eq!(out.width, w as u32);
        assert_eq!(out.height, (h + 235) as u32);
        let expected = render_viewport(w, h + 235, 0, 0, 0, false);
        assert_eq!(out.bgra, expected);
    }

    #[test]
    fn stitch_ignores_sticky_header_footer_and_scrollbar() {
        let (w, h, hh, fh) = (360, 300, 36, 28);
        let f0 = render_viewport(w, h, 0, hh, fh, true);
        let f1 = render_viewport(w, h, 120, hh, fh, true);
        let f2 = render_viewport(w, h, 250, hh, fh, true);

        let mut stitch = StitchCanvas::new(frame_from(w, h, f0));
        match stitch.push_frame(f1) {
            MatchOutcome::Matched(m) => {
                assert_eq!(m.dy, 120);
                assert_eq!(m.header_h, hh);
                assert_eq!(m.footer_h, fh);
            }
            other => panic!("expected match for f1, got {:?}", other),
        }
        match stitch.push_frame(f2) {
            MatchOutcome::Matched(m) => {
                assert_eq!(m.dy, 130);
                assert_eq!(m.header_h, hh);
                assert_eq!(m.footer_h, fh);
            }
            other => panic!("expected match for f2, got {:?}", other),
        }

        let out = stitch.finalize();
        assert_eq!(out.width, w as u32);
        assert_eq!(out.height, (h + 250) as u32);
        assert_eq!(stitch.frames_stitched, 3);

        let check_y = hh + 280;
        let off = (check_y * w + 40) * 4;
        assert_eq!(&out.bgra[off..off + 4], &make_doc_row_color(280, 40));

        let foot_y = out.height as usize - 5;
        let foff = (foot_y * w + 12) * 4;
        assert_eq!(&out.bgra[foff..foff + 3], &[20, 90, 40 + ((12 * 5) & 0x3F) as u8]);
    }

    #[test]
    fn stitch_with_fixed_left_sidebar_and_sticky_header() {
        let (w, h, sb, hh, fh) = (640, 360, 160, 40, 24);
        let f0 = render_with_sidebar(w, h, 0, sb, hh, fh);
        let f1 = render_with_sidebar(w, h, 140, sb, hh, fh);
        let mut stitch = StitchCanvas::new(frame_from(w, h, f0));
        match stitch.push_frame(f1) {
            MatchOutcome::Matched(m) => {
                assert_eq!(m.dy, 140);
                assert_eq!(m.header_h, hh);
                assert_eq!(m.footer_h, fh);
            }
            other => panic!("expected match with fixed sidebar, got {:?}", other),
        }
    }

    #[test]
    fn stitch_with_animated_icon_in_sticky_header() {
        let (w, h, hh, fh) = (500, 320, 48, 24);
        let f0 = render_viewport(w, h, 0, hh, fh, true);
        let mut f1 = render_viewport(w, h, 110, hh, fh, true);
        // Simulate a spinning favicon / active tab highlight inside the top sticky chrome.
        for y in 6..22 {
            for x in 10..42 {
                let off = (y * w + x) * 4;
                f1[off] = 250;
                f1[off + 1] = 200;
                f1[off + 2] = 50;
            }
        }
        match find_vertical_scroll_offset(&f0, &f1, w as u32, h as u32) {
            MatchOutcome::Matched(m) => assert_eq!(m.dy, 110),
            other => panic!("expected match despite header animation, got {:?}", other),
        }
    }

    #[test]
    fn identical_frame_returns_no_change() {
        let (w, h) = (280, 200);
        let f0 = render_viewport(w, h, 0, 20, 20, true);
        let f1 = f0.clone();
        assert_eq!(
            find_vertical_scroll_offset(&f0, &f1, w as u32, h as u32),
            MatchOutcome::NoChange
        );
    }

    #[test]
    fn tolerates_small_blinking_patch() {
        let (w, h) = (320, 260);
        let f0 = render_viewport(w, h, 0, 0, 0, false);
        let mut f1 = render_viewport(w, h, 90, 0, 0, false);
        for y in 60..72 {
            for x in 100..120 {
                let off = (y * w + x) * 4;
                f1[off] = 255;
                f1[off + 1] = 0;
                f1[off + 2] = 255;
            }
        }
        match find_vertical_scroll_offset(&f0, &f1, w as u32, h as u32) {
            MatchOutcome::Matched(m) => assert_eq!(m.dy, 90),
            other => panic!("expected match despite blinking patch, got {:?}", other),
        }
    }
}
