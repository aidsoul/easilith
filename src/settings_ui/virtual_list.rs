use super::layout::shift_rect_y;
use crate::ui_common::{
    pt_in_rect, Canvas, COL_BTN_BORDER, COL_BTN_BORDER_HOVER, COL_TEXT_DIM,
};
use std::ops::Range;
use windows::Win32::Foundation::RECT;

/// Identifies each embedded virtualized list inside `InlineModuleView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InnerListId {
    WindowMemoryExclusions,
    AppProfiles,
    LauncherIncludedFolders,
    LauncherExcludedFolders,
    LauncherExcludedPatterns,
    LauncherAliases,
    ProcessKillerProtected,
    RunningWindows,
}

/// Cached geometry and scroll state for a fixed-row-height virtualized list with a slim
/// custom scrollbar rendered directly on the shared `Canvas`.
///
/// Layout metrics (`total_height`, `max_scroll`, `row_right`, `thumb_rect`) are recalculated
/// strictly on item count / filter / tab / DPI changes — never per paint frame.
#[derive(Debug, Clone, Copy)]
pub(super) struct VirtualListState {
    /// Fixed container rect in content-space (`page scroll_y == 0`), height == `visible_count * row_height`.
    pub(super) viewport_rect: RECT,
    /// Fixed row stride in physical pixels (DPI-scaled, includes inter-row gap).
    pub(super) row_height: i32,
    /// Visual row plate height in physical pixels (`<= row_height`).
    pub(super) row_inner_h: i32,
    /// Number of visible rows fitting inside `viewport_rect`.
    pub(super) visible_count: usize,
    /// Current item count (after filtering, if any).
    pub(super) total_count: usize,

    // Cached derived geometry (updated only via `recalculate`, `reconfigure_geometry`, `set_scroll_offset`).
    pub(super) total_height: i32,
    pub(super) max_scroll: i32,
    /// Current scroll position in physical pixels, snapped to `row_height` increments (`0..=max_scroll`).
    pub(super) scroll_offset: i32,
    /// Right edge for row plates (yields space to the slim scrollbar when `max_scroll > 0`).
    pub(super) row_right: i32,
    /// Slim scrollbar track rect (`5px` logical width) along the inner right edge of `viewport_rect`.
    pub(super) scrollbar_track: RECT,
    /// Slightly widened hit-test rect for comfortable mouse grabbing of the slim scrollbar.
    pub(super) scrollbar_hit_rect: RECT,
    /// Cached thumb rect in content-space; `None` when all items fit without overflow.
    pub(super) thumb_rect: Option<RECT>,

    // Cached DPI-scaled metrics.
    sb_width: i32,
    sb_gap: i32,
    min_thumb_h: i32,
    sb_hit_pad: i32,
}

impl VirtualListState {
    pub(super) fn new(
        viewport_rect: RECT,
        row_height: i32,
        row_inner_h: i32,
        visible_count: usize,
        dpi: i32,
    ) -> Self {
        let mut s = Self {
            viewport_rect,
            row_height: row_height.max(1),
            row_inner_h: row_inner_h.max(1),
            visible_count: visible_count.max(1),
            total_count: 0,
            total_height: 0,
            max_scroll: 0,
            scroll_offset: 0,
            row_right: viewport_rect.right,
            scrollbar_track: RECT::default(),
            scrollbar_hit_rect: RECT::default(),
            thumb_rect: None,
            sb_width: 5,
            sb_gap: 4,
            min_thumb_h: 20,
            sb_hit_pad: 4,
        };
        s.apply_dpi_metrics(dpi);
        s.update_track_rects();
        s.recalculate(0);
        s
    }

    #[inline]
    fn apply_dpi_metrics(&mut self, dpi: i32) {
        let dpi = dpi.max(96);
        let sc = |px: i32| (px * dpi) / 96;
        self.sb_width = sc(5).max(4);
        self.sb_gap = sc(4).max(3);
        self.min_thumb_h = sc(20).max(16);
        self.sb_hit_pad = sc(4).max(3);
    }

    #[inline]
    fn update_track_rects(&mut self) {
        self.viewport_rect.bottom =
            self.viewport_rect.top + (self.visible_count as i32).saturating_mul(self.row_height);
        let gap = (self.row_height - self.row_inner_h).max(0);
        let track_left = self.viewport_rect.right - self.sb_width;
        let track_bottom = (self.viewport_rect.bottom - gap).max(self.viewport_rect.top + 1);
        self.scrollbar_track = RECT {
            left: track_left,
            top: self.viewport_rect.top,
            right: self.viewport_rect.right,
            bottom: track_bottom,
        };
        self.scrollbar_hit_rect = RECT {
            left: track_left - self.sb_hit_pad,
            top: self.scrollbar_track.top,
            right: self.viewport_rect.right + self.sb_hit_pad,
            bottom: self.scrollbar_track.bottom,
        };
    }

    /// Recomputes DPI-dependent geometry (e.g. on `WM_DPICHANGED`), preserving the top visible row index.
    pub(super) fn reconfigure_geometry(
        &mut self,
        viewport_rect: RECT,
        row_height: i32,
        row_inner_h: i32,
        visible_count: usize,
        dpi: i32,
    ) {
        let prev_first = self.first_visible();
        self.viewport_rect = viewport_rect;
        self.row_height = row_height.max(1);
        self.row_inner_h = row_inner_h.max(1);
        self.visible_count = visible_count.max(1);
        self.apply_dpi_metrics(dpi);
        self.update_track_rects();
        self.scroll_offset = (prev_first as i32).saturating_mul(self.row_height);
        let total = self.total_count;
        self.recalculate(total);
    }

    /// Recomputes `total_height`, `max_scroll`, `row_right`, and `thumb_rect` after item/filter/tab changes.
    /// Returns `true` if `total_count` or `scroll_offset` changed.
    pub(super) fn recalculate(&mut self, total_count: usize) -> bool {
        let prev_total = self.total_count;
        let prev_scroll = self.scroll_offset;

        self.total_count = total_count;
        self.total_height = (total_count as i32).saturating_mul(self.row_height);
        let vp_h = (self.visible_count as i32).saturating_mul(self.row_height);
        self.max_scroll = (self.total_height - vp_h).max(0);
        self.scroll_offset = self.snap_scroll(self.scroll_offset);
        self.row_right = if self.max_scroll > 0 {
            self.viewport_rect.right - self.sb_width - self.sb_gap
        } else {
            self.viewport_rect.right
        };
        self.update_thumb_rect();

        prev_total != self.total_count || prev_scroll != self.scroll_offset
    }

    #[inline]
    fn snap_scroll(&self, raw: i32) -> i32 {
        if self.row_height <= 0 || self.max_scroll <= 0 {
            return 0;
        }
        let half = self.row_height / 2;
        let snapped = ((raw.max(0) + half) / self.row_height) * self.row_height;
        snapped.clamp(0, self.max_scroll)
    }

    fn update_thumb_rect(&mut self) {
        if self.max_scroll <= 0 || self.total_count <= self.visible_count {
            self.thumb_rect = None;
            return;
        }
        let track = self.scrollbar_track;
        let track_h = (track.bottom - track.top).max(1);
        let min_h = self.min_thumb_h.min(track_h);
        // Thumb height proportional to visible_count / total_count.
        let thumb_h = ((self.visible_count as i64 * track_h as i64) / self.total_count as i64)
            .clamp(min_h as i64, track_h as i64) as i32;
        let travel = (track_h - thumb_h).max(0);
        let thumb_top = track.top
            + ((self.scroll_offset.clamp(0, self.max_scroll) as i64 * travel as i64)
                / self.max_scroll.max(1) as i64) as i32;
        self.thumb_rect = Some(RECT {
            left: track.left,
            top: thumb_top,
            right: track.right,
            bottom: thumb_top + thumb_h,
        });
    }

    /// Sets `scroll_offset` (clamped & snapped) and updates cached `thumb_rect`.
    /// Returns `true` ONLY when `scroll_offset` actually changed.
    pub(super) fn set_scroll_offset(&mut self, next: i32) -> bool {
        let clamped = self.snap_scroll(next);
        if clamped == self.scroll_offset {
            return false;
        }
        self.scroll_offset = clamped;
        self.update_thumb_rect();
        true
    }

    /// Resets scroll back to the top (`0`). Returns `true` if `scroll_offset` changed.
    pub(super) fn reset_scroll(&mut self) -> bool {
        self.set_scroll_offset(0)
    }

    /// Scrolls to the bottom of the list (`max_scroll`). Returns `true` if `scroll_offset` changed.
    pub(super) fn scroll_to_end(&mut self) -> bool {
        self.set_scroll_offset(self.max_scroll)
    }

    /// Handles a mouse wheel tick. Returns `true` if consumed; returns `false` when already at
    /// the top/bottom boundary (or not overflowing) so scroll chaining hands off to the page.
    pub(super) fn scroll_by_wheel(&mut self, delta: i16) -> bool {
        if self.max_scroll <= 0 || delta == 0 {
            return false;
        }
        let step = if delta < 0 {
            self.row_height
        } else {
            -self.row_height
        };
        let next = (self.scroll_offset + step).clamp(0, self.max_scroll);
        self.set_scroll_offset(next)
    }

    /// Begins mouse drag on the slim scrollbar track/thumb (`uy` is in content-space).
    /// Returns `Some((drag_offset, scroll_changed))` if the scrollbar is active.
    pub(super) fn begin_drag(&mut self, uy: i32) -> Option<(i32, bool)> {
        let thumb = self.thumb_rect?;
        let thumb_h = (thumb.bottom - thumb.top).max(1);
        if uy >= thumb.top && uy <= thumb.bottom {
            Some((uy - thumb.top, false))
        } else {
            let drag_offset = thumb_h / 2;
            let changed = self.update_drag(uy, drag_offset);
            Some((drag_offset, changed))
        }
    }

    /// Updates `scroll_offset` while dragging the thumb (`uy` in content-space).
    /// Returns `true` ONLY if `scroll_offset` actually changed.
    pub(super) fn update_drag(&mut self, uy: i32, drag_offset: i32) -> bool {
        if self.max_scroll <= 0 {
            return false;
        }
        let Some(thumb) = self.thumb_rect else {
            return false;
        };
        let track = self.scrollbar_track;
        let thumb_h = (thumb.bottom - thumb.top).max(1);
        let travel = ((track.bottom - track.top) - thumb_h).max(1);
        let desired_top = (uy - drag_offset).clamp(track.top, track.top + travel);
        let raw_scroll =
            (((desired_top - track.top) as i64 * self.max_scroll as i64) / travel as i64) as i32;
        self.set_scroll_offset(raw_scroll)
    }

    #[inline]
    pub(super) fn first_visible(&self) -> usize {
        if self.row_height <= 0 {
            return 0;
        }
        (self.scroll_offset.max(0) / self.row_height) as usize
    }

    /// Exact virtualized visible index range:
    /// `first_visible = scroll_offset / row_height`
    /// `last_visible = min(first_visible + visible_count, total_count)`
    #[inline]
    pub(super) fn visible_range(&self) -> Range<usize> {
        let first = self.first_visible().min(self.total_count);
        let last = (first + self.visible_count).min(self.total_count);
        first..last
    }

    /// Computes the content-space `RECT` for row `abs_idx` within `visible_range()`.
    #[inline]
    pub(super) fn row_rect(&self, abs_idx: usize) -> RECT {
        let top = self.viewport_rect.top + (abs_idx as i32) * self.row_height - self.scroll_offset;
        RECT {
            left: self.viewport_rect.left,
            top,
            right: self.row_right,
            bottom: top + self.row_inner_h,
        }
    }

    /// O(1) hit-test against the visible row range only (content-space coordinates).
    #[inline]
    pub(super) fn hit_test_row(&self, x: i32, y: i32) -> Option<(usize, RECT)> {
        if self.total_count == 0
            || x < self.viewport_rect.left
            || x >= self.row_right
            || y < self.viewport_rect.top
            || y >= self.viewport_rect.bottom
        {
            return None;
        }
        let vis_idx = ((y - self.viewport_rect.top) / self.row_height) as usize;
        if vis_idx >= self.visible_count {
            return None;
        }
        let abs_idx = self.first_visible() + vis_idx;
        if abs_idx >= self.total_count {
            return None;
        }
        let rect = self.row_rect(abs_idx);
        if pt_in_rect(rect, x, y) {
            Some((abs_idx, rect))
        } else {
            None
        }
    }

    /// Hit-tests the slim scrollbar thumb/track (content-space coordinates).
    #[inline]
    pub(super) fn hit_test_scrollbar(&self, x: i32, y: i32) -> bool {
        self.thumb_rect.is_some() && pt_in_rect(self.scrollbar_hit_rect, x, y)
    }

    /// Returns `true` if `(x, y)` (content-space) lies inside this list container or its scrollbar.
    #[inline]
    pub(super) fn contains_point(&self, x: i32, y: i32) -> bool {
        pt_in_rect(self.viewport_rect, x, y) || self.hit_test_scrollbar(x, y)
    }

    /// Renders the slim theme-matched scrollbar thumb on the shared `Canvas` (`dy = -page_scroll_y`).
    pub(super) fn draw_scrollbar(
        &self,
        canvas: &mut Canvas,
        dy: i32,
        dpi: i32,
        hovered: bool,
        dragging: bool,
    ) {
        let Some(thumb) = self.thumb_rect else {
            return;
        };
        let thumb_shifted = shift_rect_y(thumb, dy);
        let radius = ((2.5 * dpi as f32) / 96.0).max(2.0);
        let col = if dragging {
            COL_TEXT_DIM
        } else if hovered {
            COL_BTN_BORDER_HOVER
        } else {
            COL_BTN_BORDER
        };
        canvas.draw_rounded_box(thumb_shifted, radius, col, None);
    }
}

/// Computes the right-aligned delete (`×`) action button rect inside a row plate.
#[inline]
pub(super) fn row_delete_btn_rect(row: RECT, dpi: i32) -> RECT {
    let sc = |px: i32| (px * dpi.max(96)) / 96;
    RECT {
        left: row.right - sc(26),
        top: row.top + sc(2),
        right: row.right - sc(2),
        bottom: row.bottom - sc(2),
    }
}

/// Computes the edit (pencil) action button rect placed immediately to the left of the delete button.
#[inline]
pub(super) fn row_edit_btn_rect(row: RECT, dpi: i32) -> RECT {
    let sc = |px: i32| (px * dpi.max(96)) / 96;
    let rm = row_delete_btn_rect(row, dpi);
    RECT {
        left: rm.left - sc(26),
        top: row.top + sc(2),
        right: rm.left - sc(2),
        bottom: row.bottom - sc(2),
    }
}
