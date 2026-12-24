use super::ops::{
    clamp_crop_rect, composite_floating_layer, sample_argb_colorref, smooth_polyline_points,
};
use super::state::{
    Annotation, DragOp, EditorState, FillMode, ResizeField, TextBgMode, Tool, ToolbarHit,
    HEADER_ROW1_DP, PALETTE, STEP_RADII, TEXT_FONT_LABELS,
};
use crate::ipc;
use crate::screenshots::io;
use crate::ui_common::{
    color, draw_icon_folder, draw_text_line, measure_text_width, pt_in_rect, Canvas, COL_ACCENT,
    COL_ACCENT_HOVER, COL_BG, COL_BTN_BG, COL_BTN_BORDER, COL_BTN_BORDER_HOVER, COL_BTN_HOVER,
    COL_CANVAS_BG, COL_CAPTURE_BG, COL_CARD, COL_CARD_BORDER, COL_CHECKER_A, COL_CHECKER_B,
    COL_DANGER_TINT, COL_DIVIDER, COL_ERROR_TEXT, COL_HOVER_ALPHA, COL_IMAGE_BORDER, COL_MENU_BG,
    COL_MENU_BORDER, COL_OVERLAY_LIGHT, COL_PRIMARY_BG, COL_PRIMARY_HOVER, COL_SEGMENT_WELL,
    COL_SUCCESS_TEXT, COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
};
use std::ffi::c_void;
use std::mem::size_of;
use windows::Win32::Foundation::{COLORREF, HANDLE, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, DrawTextW, GdiFlush,
    SelectObject, SetBkMode, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CALCRECT,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
    HFONT, SRCCOPY, TRANSPARENT,
};

impl EditorState {
    /// Rebuilds the 1:1 image-space composited buffer (`comp_canvas`) with floating layer +
    /// all committed annotations + optional live drawing draft / text caret.
    pub(super) unsafe fn rebuild_composite(&mut self, include_live_draft: bool) {
        if !self.needs_composite(include_live_draft) {
            let had_pixels = !self.comp_canvas.pixels.is_empty();
            self.comp_canvas = Canvas::empty();
            self.comp_dirty = false;
            if had_pixels {
                ipc::trim_process_working_set();
            }
            return;
        }
        let total = (self.img_w as usize).saturating_mul(self.img_h as usize);
        if self.comp_canvas.width != self.img_w
            || self.comp_canvas.height != self.img_h
            || self.comp_canvas.pixels.len() != total
        {
            self.comp_canvas.width = self.img_w;
            self.comp_canvas.height = self.img_h;
            self.comp_canvas.pixels = (*self.base_pixels).clone();
        } else {
            self.comp_canvas.pixels.copy_from_slice(&self.base_pixels);
        }

        // Composite floating layer above base pixels (before annotations).
        if let Some(ref layer) = self.floating {
            composite_floating_layer(&mut self.comp_canvas.pixels, self.img_w, self.img_h, layer);
        }

        // Pass 1: Vector shapes & mosaic blur.
        let editing_idx = if include_live_draft {
            self.active_text.as_ref().and_then(|d| d.editing_index)
        } else {
            None
        };
        for (idx, ann) in self.annotations.iter().enumerate() {
            if editing_idx == Some(idx) {
                continue;
            }
            rasterize_annotation_shapes(&mut self.comp_canvas, ann);
        }
        if include_live_draft {
            if let DragOp::Drawing { ref draft, .. } = self.drag {
                rasterize_annotation_shapes(&mut self.comp_canvas, draft);
            }
        }

        // Check if we need GDI ClearType text pass (for Text or Step annotations).
        let has_gdi_items = self
            .annotations
            .iter()
            .any(|a| matches!(a, Annotation::Text { .. } | Annotation::Step { .. }))
            || (include_live_draft && self.active_text.is_some());

        if !has_gdi_items {
            self.comp_dirty = false;
            return;
        }

        // Pass 2: Tight per-item DIBSection patches for crisp ClearType Text & Step labels
        // (avoids allocating and scanning a full 33 MB 4K DIBSection on every annotation edit).
        let mem_dc = CreateCompatibleDC(HDC::default());
        if mem_dc.0.is_null() {
            self.comp_dirty = false;
            return;
        }

        let mut text_draws: Vec<(RECT, String, COLORREF, HFONT, TextBgMode)> = Vec::new();
        for (idx, ann) in self.annotations.iter_mut().enumerate() {
            if editing_idx == Some(idx) {
                continue;
            }
            if let Annotation::Text {
                x,
                y,
                text,
                color: col,
                size_idx,
                font_idx,
                bg_mode,
                cached_rect,
            } = ann
            {
                let font = self.fonts.img_text[(*font_idx).min(3)][(*size_idx).min(2)];
                let rect = measure_text_pill_rect_1x(mem_dc, font, *x, *y, text);
                *cached_rect = rect;
                match bg_mode {
                    TextBgMode::Dark => {
                        self.comp_canvas.draw_rounded_box(
                            rect,
                            5.0,
                            color(18, 18, 22),
                            Some((color(68, 68, 76), 1.0)),
                        );
                    }
                    TextBgMode::Light => {
                        self.comp_canvas.draw_rounded_box(
                            rect,
                            5.0,
                            color(246, 246, 248),
                            Some((color(180, 180, 190), 1.0)),
                        );
                    }
                    TextBgMode::Accent => {
                        self.comp_canvas.draw_rounded_box(
                            rect,
                            5.0,
                            COL_PRIMARY_BG,
                            Some((COL_ACCENT, 1.0)),
                        );
                    }
                    TextBgMode::None => {}
                }
                text_draws.push((rect, text.clone(), *col, font, *bg_mode));
            }
        }
        if include_live_draft {
            if let Some(ref draft) = self.active_text {
                let font = self.fonts.img_text[draft.font_idx.min(3)][draft.size_idx.min(2)];
                let display = format!("{}|", draft.text);
                let rect = measure_text_pill_rect_1x(mem_dc, font, draft.x, draft.y, &display);
                let bg_fill = match draft.bg_mode {
                    TextBgMode::Dark => Some(color(18, 18, 22)),
                    TextBgMode::Light => Some(color(246, 246, 248)),
                    TextBgMode::Accent => Some(COL_PRIMARY_BG),
                    TextBgMode::None => None,
                };
                if let Some(fill) = bg_fill {
                    self.comp_canvas.draw_rounded_box(
                        rect,
                        5.0,
                        fill,
                        Some((COL_ACCENT, 1.5)),
                    );
                } else {
                    draw_stroke_rect(&mut self.comp_canvas, rect, 1.0, COL_ACCENT);
                }
                text_draws.push((rect, display, draft.color, font, draft.bg_mode));
            }
        }

        for (rect, text, col, font, bg_mode) in text_draws {
            let patch = RECT {
                left: rect.left - 2,
                top: rect.top - 2,
                right: rect.right + 4,
                bottom: rect.bottom + 4,
            };
            rasterize_gdi_patch(mem_dc, &mut self.comp_canvas, patch, |dc, ox, oy| {
                let text_r = RECT {
                    left: rect.left + 8 - ox,
                    top: rect.top - oy,
                    right: rect.right - 8 - ox,
                    bottom: rect.bottom - oy,
                };
                if bg_mode == TextBgMode::None {
                    draw_text_line(
                        dc,
                        font,
                        color(10, 10, 14),
                        RECT {
                            left: text_r.left + 1,
                            top: text_r.top + 1,
                            right: text_r.right + 1,
                            bottom: text_r.bottom + 1,
                        },
                        &text,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
                draw_text_line(
                    dc,
                    font,
                    col,
                    text_r,
                    &text,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            });
        }

        for ann in &self.annotations {
            if let Annotation::Step {
                cx,
                cy,
                number,
                radius,
                ..
            } = ann
            {
                let font_idx = if *radius <= STEP_RADII[0] {
                    0
                } else if *radius <= STEP_RADII[1] {
                    1
                } else {
                    2
                };
                let r = *radius;
                let num_str = number.to_string();
                let font = self.fonts.img_step[font_idx];
                let patch = RECT {
                    left: cx - r - 2,
                    top: cy - r - 2,
                    right: cx + r + 2,
                    bottom: cy + r + 2,
                };
                rasterize_gdi_patch(mem_dc, &mut self.comp_canvas, patch, |dc, ox, oy| {
                    draw_text_line(
                        dc,
                        font,
                        color(255, 255, 255),
                        RECT {
                            left: cx - r - ox,
                            top: cy - r - oy,
                            right: cx + r - ox,
                            bottom: cy + r - oy,
                        },
                        &num_str,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                });
            }
        }

        let _ = DeleteDC(mem_dc);
        self.comp_dirty = false;
    }

    /// Produces a flattened `PixelSurface`, preserving alpha (`Bgra32`) whenever any pixel
    /// is translucent/transparent, or compact `Bgr24` when fully opaque.
    pub(super) unsafe fn render_flattened_surface(&mut self) -> io::PixelSurface {
        self.commit_active_text(false);
        self.commit_floating_layer();
        self.rebuild_composite(false);
        let src_pixels: &[u32] =
            if self.needs_composite(false) && !self.comp_canvas.pixels.is_empty() {
                &self.comp_canvas.pixels
            } else {
                &self.base_pixels
            };
        let has_alpha = src_pixels.iter().any(|&px| (px >> 24) < 255);
        if has_alpha {
            let mut bgra = Vec::with_capacity(src_pixels.len() * 4);
            for &px in src_pixels {
                bgra.push((px & 0xFF) as u8);
                bgra.push(((px >> 8) & 0xFF) as u8);
                bgra.push(((px >> 16) & 0xFF) as u8);
                bgra.push(((px >> 24) & 0xFF) as u8);
            }
            io::PixelSurface {
                width: self.img_w as u32,
                height: self.img_h as u32,
                pixels: io::PixelBuffer::Bgra32(bgra),
            }
        } else {
            let mut bgr = Vec::with_capacity(src_pixels.len() * 3);
            for &px in src_pixels {
                bgr.push((px & 0xFF) as u8);
                bgr.push(((px >> 8) & 0xFF) as u8);
                bgr.push(((px >> 16) & 0xFF) as u8);
            }
            io::PixelSurface {
                width: self.img_w as u32,
                height: self.img_h as u32,
                pixels: io::PixelBuffer::Bgr24(bgr),
            }
        }
    }

    pub(super) fn paint(&mut self, screen_dc: HDC) {
        let w = self.client_w;
        let h = self.client_h;
        if w <= 0 || h <= 0 {
            return;
        }
        unsafe {
            if !self.ensure_backbuffer(screen_dc, w, h) {
                return;
            }
            if self.comp_dirty || matches!(self.drag, DragOp::Drawing { .. }) {
                self.rebuild_composite(true);
            }
        }

        self.ui_canvas.reset(w, h, COL_CANVAS_BG);

        let header_h = self.toolbar.header_rect.bottom;
        let row1_h = self.s(HEADER_ROW1_DP);
        let scale_f = self.dpi as f32 / 96.0;

        // 1. Viewport pass FIRST so zoomed canvas & gizmos are cleanly occluded by header/status chrome.
        let inner_rect = RECT {
            left: self.fit_rect.left.max(self.viewport_rect.left),
            top: self.fit_rect.top.max(self.viewport_rect.top),
            right: self.fit_rect.right.min(self.viewport_rect.right),
            bottom: self.fit_rect.bottom.min(self.viewport_rect.bottom),
        };
        if inner_rect.right > inner_rect.left && inner_rect.bottom > inner_rect.top {
            self.ui_canvas.fill_rect(inner_rect, COL_CANVAS_BG);
        }
        let frame_rect = RECT {
            left: self.fit_rect.left - 1,
            top: self.fit_rect.top - 1,
            right: self.fit_rect.right + 1,
            bottom: self.fit_rect.bottom + 1,
        };
        draw_clipped_frame(
            &mut self.ui_canvas,
            frame_rect,
            self.viewport_rect,
            COL_IMAGE_BORDER,
        );

        let display_pixels: &[u32] =
            if self.needs_composite(true) && !self.comp_canvas.pixels.is_empty() {
                &self.comp_canvas.pixels
            } else {
                &self.base_pixels
            };
        blit_scaled_image(
            &mut self.ui_canvas,
            display_pixels,
            self.img_w,
            self.img_h,
            self.fit_rect,
            self.viewport_rect,
            self.show_checkerboard,
        );

        // Crop overlay OR cutout marquee / floating layer gizmo / selected annotation gizmo
        self.toolbar.crop_badge_rect = None;
        self.toolbar.crop_badge_text.clear();
        if let Some(ref crop) = self.crop {
            let cr_img = clamp_crop_rect(crop.rect, self.img_w, self.img_h);
            let crop_vr = RECT {
                left: self.img_to_view(cr_img.left as f32, cr_img.top as f32).0.round() as i32,
                top: self.img_to_view(cr_img.left as f32, cr_img.top as f32).1.round() as i32,
                right: self.img_to_view(cr_img.right as f32, cr_img.bottom as f32).0.round() as i32,
                bottom: self.img_to_view(cr_img.right as f32, cr_img.bottom as f32).1.round() as i32,
            };
            let clip_fit = RECT {
                left: self.fit_rect.left.max(self.viewport_rect.left),
                top: self.fit_rect.top.max(self.viewport_rect.top),
                right: self.fit_rect.right.min(self.viewport_rect.right),
                bottom: self.fit_rect.bottom.min(self.viewport_rect.bottom),
            };
            draw_crop_overlay(&mut self.ui_canvas, clip_fit, crop_vr, self.dpi);

            let cw = (cr_img.right - cr_img.left).max(1);
            let ch = (cr_img.bottom - cr_img.top).max(1);
            let badge_txt = format!("{} × {}", cw, ch);
            let badge_w = self.s(100);
            let badge_h = self.s(22);
            let gap_y = self.s(6);
            let bx = ((crop_vr.left + crop_vr.right) / 2 - badge_w / 2).clamp(
                self.viewport_rect.left + 4,
                (self.viewport_rect.right - badge_w - 4).max(self.viewport_rect.left + 4),
            );
            let by = if crop_vr.top - gap_y - badge_h >= self.viewport_rect.top + 4 {
                crop_vr.top - gap_y - badge_h
            } else {
                (crop_vr.top + self.s(8))
                    .min(self.viewport_rect.bottom - badge_h - 4)
                    .max(self.viewport_rect.top + 4)
            };
            let badge_r = RECT {
                left: bx,
                top: by,
                right: bx + badge_w,
                bottom: by + badge_h,
            };
            self.ui_canvas.draw_rounded_box(
                badge_r,
                self.sf(5.0),
                COL_MENU_BG,
                Some((COL_MENU_BORDER, self.sf(1.0).max(1.0))),
            );
            self.toolbar.crop_badge_rect = Some(badge_r);
            self.toolbar.crop_badge_text = badge_txt;
        } else {
            if let Some(sel) = self.selection_rect {
                let svr = self.img_rect_to_view(sel);
                draw_selection_marquee(&mut self.ui_canvas, svr, self.viewport_rect, self.dpi);
            }
            if let Some(ref layer) = self.floating {
                let lvr = self.img_rect_to_view(layer.dest_rect);
                draw_floating_gizmo(&mut self.ui_canvas, lvr, self.viewport_rect, self.dpi);
            }
            if let Some(sel_idx) = self.selected_idx {
                if let Some(ann) = self.annotations.get(sel_idx) {
                    draw_selection_gizmo(
                        &mut self.ui_canvas,
                        self.fit_rect,
                        self.zoom,
                        self.dpi,
                        ann,
                    );
                }
            }
        }

        // Welcome card overlay when launched onto a blank canvas
        if let Some(card) = self.toolbar.welcome_card_rect {
            self.ui_canvas.draw_rounded_box(
                card,
                self.sf(10.0),
                COL_CARD,
                Some((COL_CARD_BORDER, self.sf(1.0).max(1.0))),
            );
            if !self.welcome_icon_rgba.is_empty() && self.welcome_icon_size > 0 {
                let icon_x = (card.left + card.right - self.welcome_icon_size) / 2;
                let icon_y = card.top + self.s(18);
                self.ui_canvas.draw_rgba(
                    icon_x,
                    icon_y,
                    self.welcome_icon_size,
                    self.welcome_icon_size,
                    &self.welcome_icon_rgba,
                );
            }
        }

        // 2. Chrome pass (Header + Status bar backgrounds & dividers cover anything outside viewport)
        self.ui_canvas
            .draw_rounded_box(self.toolbar.header_rect, 0.0, COL_BG, None);
        self.ui_canvas.draw_hline(0, w, row1_h, COL_DIVIDER);
        self.ui_canvas.draw_hline(0, w, header_h - 1, COL_DIVIDER);

        self.ui_canvas
            .draw_rounded_box(self.toolbar.status_rect, 0.0, COL_BG, None);
        self.ui_canvas
            .draw_hline(0, w, self.toolbar.status_rect.top, COL_DIVIDER);

        for sep_x in [
            self.toolbar.tool_sep1_x,
            self.toolbar.tool_sep2_x,
            self.toolbar.crop_sep_x,
            self.toolbar.file_sep_x,
            self.toolbar.del_sep_x,
        ] {
            if sep_x > 0 {
                let sep_r = RECT {
                    left: sep_x,
                    top: self.s(8),
                    right: sep_x + 1,
                    bottom: row1_h - self.s(8),
                };
                self.ui_canvas
                    .draw_rounded_box(sep_r, 0.0, COL_DIVIDER, None);
            }
        }
        for sep_x in [self.toolbar.cut_sep_x, self.toolbar.resize_sep_x] {
            if sep_x > 0 {
                let sep_r = RECT {
                    left: sep_x,
                    top: row1_h + self.s(6),
                    right: sep_x + 1,
                    bottom: header_h - self.s(6),
                };
                self.ui_canvas
                    .draw_rounded_box(sep_r, 0.0, COL_DIVIDER, None);
            }
        }

        // Toolbar buttons (vectors & backgrounds)
        let radius = self.sf(5.0);
        let bw = self.sf(1.0).max(1.0);
        let can_undo = !self.undo_stack.is_empty();
        let can_redo = !self.redo_stack.is_empty();
        let can_del = (self.selected_idx.is_some()
            || self.floating.is_some()
            || self.selection_rect.is_some())
            && self.crop.is_none();
        let crop_active = self.crop.is_some();
        let resize_active = self.resize.is_some();

        for &(rect, hit) in &self.toolbar.buttons {
            let hovered = self.hovered_btn == Some(hit);
            match hit {
                ToolbarHit::Tool(tool) => {
                    let active = !crop_active && self.tool == tool;
                    if active {
                        self.ui_canvas.draw_rounded_box(
                            rect,
                            radius,
                            COL_PRIMARY_BG,
                            Some((COL_ACCENT, bw)),
                        );
                    } else if hovered {
                        self.ui_canvas.draw_rounded_box_alpha(
                            rect,
                            radius,
                            COL_OVERLAY_LIGHT,
                            COL_HOVER_ALPHA,
                        );
                    }
                    let icon_col = if active {
                        color(255, 255, 255)
                    } else if crop_active {
                        COL_TEXT_MUTED
                    } else {
                        COL_TEXT_PRIMARY
                    };
                    draw_tool_glyph(&mut self.ui_canvas, rect, tool, scale_f, icon_col);
                }
                ToolbarHit::CropToggle => {
                    if crop_active {
                        self.ui_canvas.draw_rounded_box(
                            rect,
                            radius,
                            COL_PRIMARY_BG,
                            Some((COL_ACCENT, bw)),
                        );
                    } else if hovered {
                        self.ui_canvas.draw_rounded_box_alpha(
                            rect,
                            radius,
                            COL_OVERLAY_LIGHT,
                            COL_HOVER_ALPHA,
                        );
                    }
                    let icon_cx = (rect.left + rect.right) as f32 * 0.5;
                    let icon_cy = (rect.top + rect.bottom) as f32 * 0.5;
                    let icon_col = if crop_active || hovered {
                        color(255, 255, 255)
                    } else {
                        COL_TEXT_PRIMARY
                    };
                    draw_crop_glyph(&mut self.ui_canvas, icon_cx, icon_cy, scale_f, icon_col);
                }
                ToolbarHit::TransformToggle => {
                    if resize_active {
                        self.ui_canvas.draw_rounded_box(
                            rect,
                            radius,
                            COL_PRIMARY_BG,
                            Some((COL_ACCENT, bw)),
                        );
                    } else if hovered {
                        self.ui_canvas.draw_rounded_box_alpha(
                            rect,
                            radius,
                            COL_OVERLAY_LIGHT,
                            COL_HOVER_ALPHA,
                        );
                    }
                    let icon_cx = (rect.left + rect.right) as f32 * 0.5;
                    let icon_cy = (rect.top + rect.bottom) as f32 * 0.5;
                    let icon_col = if resize_active || hovered {
                        color(255, 255, 255)
                    } else {
                        COL_TEXT_PRIMARY
                    };
                    draw_transform_glyph(&mut self.ui_canvas, icon_cx, icon_cy, scale_f, icon_col);
                }
                ToolbarHit::CropApply
                | ToolbarHit::ResizeApply
                | ToolbarHit::CutLiftSelection
                | ToolbarHit::FloatingCommit
                | ToolbarHit::WelcomePaste => {
                    let fill = if hovered {
                        COL_PRIMARY_HOVER
                    } else {
                        COL_PRIMARY_BG
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((COL_ACCENT, bw)));
                }
                ToolbarHit::ResizeWidthField | ToolbarHit::ResizeHeightField => {
                    let is_active = self.resize.as_ref().is_some_and(|rs| {
                        (hit == ToolbarHit::ResizeWidthField
                            && rs.active_field == ResizeField::Width)
                            || (hit == ToolbarHit::ResizeHeightField
                                && rs.active_field == ResizeField::Height)
                    });
                    let fill = if is_active {
                        COL_SEGMENT_WELL
                    } else {
                        COL_CARD
                    };
                    let border = if is_active {
                        COL_ACCENT
                    } else if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, self.sf(4.0), fill, Some((border, bw)));
                }
                ToolbarHit::ResizeLockAspect => {
                    let active = self.resize.as_ref().is_some_and(|rs| rs.lock_aspect);
                    let fill = if active {
                        COL_PRIMARY_BG
                    } else if hovered {
                        COL_BTN_HOVER
                    } else {
                        COL_CARD
                    };
                    let border = if active {
                        COL_ACCENT
                    } else if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((border, bw)));
                }
                ToolbarHit::CutTransparentMode => {
                    let active = self.cut_transparent;
                    let fill = if active {
                        COL_PRIMARY_BG
                    } else if hovered {
                        COL_BTN_HOVER
                    } else {
                        COL_CARD
                    };
                    let border = if active {
                        COL_ACCENT
                    } else if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((border, bw)));
                }
                ToolbarHit::CutColorMode => {
                    let active = !self.cut_transparent;
                    let fill = if active {
                        COL_PRIMARY_BG
                    } else if hovered {
                        COL_BTN_HOVER
                    } else {
                        COL_CARD
                    };
                    let border = if active {
                        COL_ACCENT
                    } else if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((border, bw)));
                }
                ToolbarHit::CropReset
                | ToolbarHit::CropCancel
                | ToolbarHit::RotateCcw
                | ToolbarHit::RotateCw
                | ToolbarHit::Rotate180
                | ToolbarHit::FlipH
                | ToolbarHit::FlipV
                | ToolbarHit::ResizeScale(_)
                | ToolbarHit::ResizeCancel
                | ToolbarHit::WelcomeOpen
                | ToolbarHit::WelcomeBlank => {
                    let fill = if hovered { COL_BTN_HOVER } else { COL_BTN_BG };
                    let border = if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_BTN_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, radius, fill, Some((border, bw)));
                }
                ToolbarHit::Copy => {
                    if hovered {
                        self.ui_canvas.draw_rounded_box_alpha(
                            rect,
                            radius,
                            COL_OVERLAY_LIGHT,
                            COL_HOVER_ALPHA,
                        );
                    }
                }
                ToolbarHit::OpenFile => {
                    if hovered {
                        self.ui_canvas.draw_rounded_box_alpha(
                            rect,
                            radius,
                            COL_OVERLAY_LIGHT,
                            COL_HOVER_ALPHA,
                        );
                    }
                    let cx = (rect.left + rect.right) as f32 * 0.5;
                    let cy = (rect.top + rect.bottom) as f32 * 0.5;
                    draw_icon_folder(&mut self.ui_canvas, cx, cy, scale_f * 0.9, COL_TEXT_PRIMARY);
                }
                ToolbarHit::PasteClipboard => {
                    if hovered {
                        self.ui_canvas.draw_rounded_box_alpha(
                            rect,
                            radius,
                            COL_OVERLAY_LIGHT,
                            COL_HOVER_ALPHA,
                        );
                    }
                    draw_paste_glyph(&mut self.ui_canvas, rect, scale_f, COL_TEXT_PRIMARY);
                }
                ToolbarHit::Color(idx) => {
                    let col = PALETTE[idx];
                    let active = self.custom_color.is_none() && self.color_idx == idx;
                    let cx = (rect.left + rect.right) as f32 * 0.5;
                    let cy = (rect.top + rect.bottom) as f32 * 0.5;
                    let r_outer = self.sf(9.0);
                    let r_inner = self.sf(6.5);
                    if active {
                        self.ui_canvas
                            .draw_circle(cx, cy, r_outer + self.sf(1.4), color(255, 255, 255));
                        self.ui_canvas.draw_circle(cx, cy, r_outer - 0.3, COL_BG);
                    } else if hovered {
                        self.ui_canvas
                            .draw_circle(cx, cy, r_outer, COL_BTN_BORDER_HOVER);
                    }
                    let ring_col = if is_dark_colorref(col) {
                        COL_TEXT_MUTED
                    } else {
                        COL_BTN_BORDER_HOVER
                    };
                    let ring_r = if is_dark_colorref(col) {
                        r_inner + self.sf(1.0).max(0.9)
                    } else {
                        r_inner + 0.6
                    };
                    self.ui_canvas.draw_circle(cx, cy, ring_r, ring_col);
                    self.ui_canvas.draw_circle(cx, cy, r_inner, col);
                }
                ToolbarHit::Eyedropper => {
                    if self.tool == Tool::Eyedropper {
                        self.ui_canvas.draw_rounded_box(
                            rect,
                            self.sf(4.0),
                            COL_PRIMARY_BG,
                            Some((COL_ACCENT, bw)),
                        );
                    } else if hovered {
                        self.ui_canvas.draw_rounded_box_alpha(
                            rect,
                            self.sf(4.0),
                            COL_OVERLAY_LIGHT,
                            COL_HOVER_ALPHA,
                        );
                    }
                    if let Some(cc) = self.custom_color {
                        let cx = (rect.left + rect.right) as f32 * 0.5;
                        let cy = (rect.top + rect.bottom) as f32 * 0.5;
                        let ring_col = if is_dark_colorref(cc) {
                            COL_TEXT_MUTED
                        } else {
                            COL_BTN_BORDER_HOVER
                        };
                        self.ui_canvas.draw_circle(cx, cy, self.sf(6.3), ring_col);
                        self.ui_canvas.draw_circle(cx, cy, self.sf(5.2), cc);
                    } else {
                        draw_tool_glyph(
                            &mut self.ui_canvas,
                            rect,
                            Tool::Eyedropper,
                            scale_f * 0.88,
                            if self.tool == Tool::Eyedropper {
                                color(255, 255, 255)
                            } else {
                                COL_TEXT_PRIMARY
                            },
                        );
                    }
                }
                ToolbarHit::ShapeFill | ToolbarHit::TextFont | ToolbarHit::TextBg => {
                    let active = match hit {
                        ToolbarHit::ShapeFill => self.shape_fill_mode != FillMode::None,
                        ToolbarHit::TextBg => self.text_bg_mode != TextBgMode::None,
                        _ => false,
                    };
                    let fill = if active {
                        COL_CAPTURE_BG
                    } else if hovered {
                        COL_BTN_HOVER
                    } else {
                        COL_CARD
                    };
                    let border = if active {
                        COL_ACCENT
                    } else if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, self.sf(4.0), fill, Some((border, bw)));
                }
                ToolbarHit::Size(idx) => {
                    let active = self.size_idx == idx;
                    let fill = if active {
                        COL_PRIMARY_BG
                    } else if hovered {
                        COL_BTN_HOVER
                    } else {
                        COL_CARD
                    };
                    let border = if active {
                        COL_ACCENT
                    } else if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, self.sf(4.0), fill, Some((border, bw)));
                    let cx = (rect.left + rect.right) as f32 * 0.5;
                    let cy = (rect.top + rect.bottom) as f32 * 0.5;
                    let dot_r = self.sf(match idx {
                        0 => 2.2,
                        1 => 3.8,
                        _ => 5.6,
                    });
                    self.ui_canvas.draw_circle(
                        cx,
                        cy,
                        dot_r,
                        if active {
                            color(255, 255, 255)
                        } else {
                            COL_TEXT_PRIMARY
                        },
                    );
                }
                ToolbarHit::Undo => {
                    if hovered && can_undo {
                        self.ui_canvas.draw_rounded_box_alpha(
                            rect,
                            radius,
                            COL_OVERLAY_LIGHT,
                            COL_HOVER_ALPHA,
                        );
                    }
                    draw_history_glyph(
                        &mut self.ui_canvas,
                        rect,
                        true,
                        scale_f,
                        if can_undo {
                            COL_TEXT_PRIMARY
                        } else {
                            COL_TEXT_DIM
                        },
                    );
                }
                ToolbarHit::Redo => {
                    if hovered && can_redo {
                        self.ui_canvas.draw_rounded_box_alpha(
                            rect,
                            radius,
                            COL_OVERLAY_LIGHT,
                            COL_HOVER_ALPHA,
                        );
                    }
                    draw_history_glyph(
                        &mut self.ui_canvas,
                        rect,
                        false,
                        scale_f,
                        if can_redo {
                            COL_TEXT_PRIMARY
                        } else {
                            COL_TEXT_DIM
                        },
                    );
                }
                ToolbarHit::Delete => {
                    if hovered && can_del {
                        self.ui_canvas.draw_rounded_box_alpha(
                            rect,
                            radius,
                            COL_DANGER_TINT,
                            0.24,
                        );
                    }
                    draw_delete_glyph(
                        &mut self.ui_canvas,
                        rect,
                        scale_f,
                        if can_del {
                            if hovered {
                                COL_TEXT_PRIMARY
                            } else {
                                COL_ERROR_TEXT
                            }
                        } else {
                            COL_TEXT_DIM
                        },
                    );
                }
                ToolbarHit::Save => {
                    // Unified split-button outer shell (covers both `Save` and `SaveAs` chevron).
                    self.ui_canvas.draw_rounded_box(
                        self.toolbar.save_split_rect,
                        radius,
                        COL_PRIMARY_BG,
                        Some((COL_ACCENT, bw)),
                    );
                    if hovered {
                        let pad_b = bw.ceil() as i32;
                        let r_in = (radius - bw).max(1.0);
                        let inner = RECT {
                            left: rect.left + pad_b,
                            top: rect.top + pad_b,
                            right: rect.right,
                            bottom: rect.bottom - pad_b,
                        };
                        self.ui_canvas
                            .draw_rounded_box(inner, r_in, COL_PRIMARY_HOVER, None);
                        self.ui_canvas.fill_rect(
                            RECT {
                                left: (inner.right - r_in.ceil() as i32).max(inner.left),
                                top: inner.top,
                                right: inner.right,
                                bottom: inner.bottom,
                            },
                            COL_PRIMARY_HOVER,
                        );
                    }
                }
                ToolbarHit::SaveAs => {
                    if hovered {
                        let pad_b = bw.ceil() as i32;
                        let r_in = (radius - bw).max(1.0);
                        let inner = RECT {
                            left: rect.left + 1,
                            top: rect.top + pad_b,
                            right: rect.right - pad_b,
                            bottom: rect.bottom - pad_b,
                        };
                        self.ui_canvas
                            .draw_rounded_box(inner, r_in, COL_PRIMARY_HOVER, None);
                        self.ui_canvas.fill_rect(
                            RECT {
                                left: inner.left,
                                top: inner.top,
                                right: (inner.left + r_in.ceil() as i32).min(inner.right),
                                bottom: inner.bottom,
                            },
                            COL_PRIMARY_HOVER,
                        );
                    }
                    // Subtle inner split divider + crisp vector dropdown chevron ▾
                    let sep_pad = self.s(5);
                    self.ui_canvas.draw_vline(
                        rect.left,
                        rect.top + sep_pad,
                        rect.bottom - sep_pad,
                        COL_ACCENT_HOVER,
                    );
                    let cx = (rect.left + rect.right) as f32 * 0.5;
                    let cy = (rect.top + rect.bottom) as f32 * 0.5;
                    let cw = 3.2 * scale_f;
                    let ch = 1.8 * scale_f;
                    let st = (1.45 * scale_f).max(1.2);
                    let col = color(255, 255, 255);
                    self.ui_canvas
                        .draw_segment(cx - cw, cy - ch, cx, cy + ch, st, col);
                    self.ui_canvas
                        .draw_segment(cx, cy + ch, cx + cw, cy - ch, st, col);
                }
                ToolbarHit::ZoomReset => {
                    let fill = if hovered { COL_BTN_HOVER } else { COL_CARD };
                    let border = if hovered {
                        COL_BTN_BORDER_HOVER
                    } else {
                        COL_CARD_BORDER
                    };
                    self.ui_canvas
                        .draw_rounded_box(rect, self.sf(4.0), fill, Some((border, bw)));
                }
            }
        }

        // Copy `ui_canvas` into DIB backbuffer and render ClearType labels.
        unsafe {
            let total = (w as usize).saturating_mul(h as usize);
            if total == self.ui_canvas.pixels.len() && !self.bb_bits.is_null() {
                std::ptr::copy_nonoverlapping(self.ui_canvas.pixels.as_ptr(), self.bb_bits, total);
            }

            let mem_dc = self.bb_dc;
            let pad_x = self.s(12);

            if let Some(badge_r) = self.toolbar.crop_badge_rect {
                draw_text_line(
                    mem_dc,
                    self.fonts.small,
                    color(255, 255, 255),
                    badge_r,
                    &self.toolbar.crop_badge_text,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }

            if let Some(card) = self.toolbar.welcome_card_rect {
                draw_text_line(
                    mem_dc,
                    self.fonts.ui_bold,
                    COL_TEXT_PRIMARY,
                    RECT {
                        left: card.left + self.s(16),
                        top: card.top + self.s(70),
                        right: card.right - self.s(16),
                        bottom: card.top + self.s(96),
                    },
                    "Редактор изображений Easilith",
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                draw_text_line(
                    mem_dc,
                    self.fonts.small,
                    COL_TEXT_SECONDARY,
                    RECT {
                        left: card.left + self.s(16),
                        top: card.top + self.s(98),
                        right: card.right - self.s(16),
                        bottom: card.top + self.s(144),
                    },
                    "Перетащите файл сюда, нажмите Ctrl+V или начните рисовать на холсте",
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }

            if let Some(ref crop) = self.crop {
                let cr = clamp_crop_rect(crop.rect, self.img_w, self.img_h);
                let info_txt = format!(
                    "Область: {} × {} px",
                    (cr.right - cr.left).max(1),
                    (cr.bottom - cr.top).max(1)
                );
                draw_text_line(
                    mem_dc,
                    self.fonts.small,
                    COL_TEXT_PRIMARY,
                    self.toolbar.crop_info_rect,
                    &info_txt,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                let crop_controls_right = self
                    .toolbar
                    .buttons
                    .iter()
                    .filter(|(_, hit)| {
                        matches!(
                            hit,
                            ToolbarHit::CropApply | ToolbarHit::CropReset | ToolbarHit::CropCancel
                        )
                    })
                    .map(|(r, _)| r.right)
                    .max()
                    .unwrap_or(self.toolbar.crop_info_rect.right);
                let hint_left = crop_controls_right + self.s(12);
                if hint_left < w - pad_x {
                    draw_text_line(
                        mem_dc,
                        self.fonts.small,
                        COL_TEXT_SECONDARY,
                        RECT {
                            left: hint_left,
                            top: row1_h,
                            right: w - pad_x,
                            bottom: header_h,
                        },
                        "Shift — квадрат 1:1 · Enter — применить · Esc — отмена",
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
            } else if self.resize.is_some() {
                if self.toolbar.resize_x_rect.right > self.toolbar.resize_x_rect.left {
                    draw_text_line(
                        mem_dc,
                        self.fonts.small,
                        COL_TEXT_MUTED,
                        self.toolbar.resize_x_rect,
                        "×",
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
            } else {
                let row2_rect = RECT {
                    left: pad_x,
                    top: row1_h,
                    right: pad_x + self.s(44),
                    bottom: header_h,
                };
                draw_text_line(
                    mem_dc,
                    self.fonts.small,
                    COL_TEXT_MUTED,
                    row2_rect,
                    "Цвет",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                let size_label_x = pad_x
                    + self.s(46)
                    + (self.s(22) + self.s(5)) * (PALETTE.len() as i32)
                    + self.s(34);
                draw_text_line(
                    mem_dc,
                    self.fonts.small,
                    COL_TEXT_MUTED,
                    RECT {
                        left: size_label_x,
                        top: row1_h,
                        right: size_label_x + self.s(54),
                        bottom: header_h,
                    },
                    "Размер",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                if self.toolbar.cut_label_rect.right > self.toolbar.cut_label_rect.left {
                    draw_text_line(
                        mem_dc,
                        self.fonts.small,
                        COL_TEXT_MUTED,
                        self.toolbar.cut_label_rect,
                        "Фон выреза:",
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }

                // Contextual hint on the right side of Row 2 computed directly from rightmost Row 2 control
                let row2_controls_right = self
                    .toolbar
                    .buttons
                    .iter()
                    .filter(|(_, hit)| {
                        matches!(
                            hit,
                            ToolbarHit::Color(_)
                                | ToolbarHit::Eyedropper
                                | ToolbarHit::Size(_)
                                | ToolbarHit::ShapeFill
                                | ToolbarHit::TextFont
                                | ToolbarHit::TextBg
                                | ToolbarHit::CutTransparentMode
                                | ToolbarHit::CutColorMode
                                | ToolbarHit::CutLiftSelection
                                | ToolbarHit::FloatingCommit
                        )
                    })
                    .map(|(r, _)| r.right)
                    .max()
                    .unwrap_or(size_label_x + self.s(56));
                let min_hint_x = row2_controls_right + self.s(14);
                let avail_hint_w = (w - pad_x) - min_hint_x;
                if avail_hint_w >= self.s(110) {
                    let ctx_text = if self.active_text.is_some() {
                        "Ввод текста · Enter — применить · Esc — отмена".to_string()
                    } else if let Some(ref layer) = self.floating {
                        let lw = (layer.dest_rect.right - layer.dest_rect.left).abs();
                        let lh = (layer.dest_rect.bottom - layer.dest_rect.top).abs();
                        format!("Слой {}×{} · Shift — пропорции · Enter — применить", lw, lh)
                    } else if let Some(sel) = self.selection_rect {
                        let sw = (sel.right - sel.left).abs();
                        let sh = (sel.bottom - sel.top).abs();
                        format!("Фрагмент {}×{} · тяните или Ctrl+X/C · Del — очистить", sw, sh)
                    } else if let Some(idx) = self.selected_idx {
                        let kind = self
                            .annotations
                            .get(idx)
                            .map(|a| a.type_label())
                            .unwrap_or("Элемент");
                        if matches!(self.annotations.get(idx), Some(Annotation::Text { .. })) {
                            format!("Выбран: {} · 2×клик — правка · Del — удалить", kind)
                        } else {
                            format!("Выбран: {} · тяните за маркеры · Del — удалить", kind)
                        }
                    } else {
                        self.tool.display_name().to_string()
                    };
                    draw_text_line(
                        mem_dc,
                        self.fonts.small,
                        COL_TEXT_SECONDARY,
                        RECT {
                            left: min_hint_x,
                            top: row1_h,
                            right: w - pad_x,
                            bottom: header_h,
                        },
                        &ctx_text,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
            }

            // Text labels for buttons
            for &(rect, hit) in &self.toolbar.buttons {
                match hit {
                    ToolbarHit::Tool(Tool::Text) => {
                        let col = if !crop_active && self.tool == Tool::Text {
                            color(255, 255, 255)
                        } else if crop_active {
                            COL_TEXT_MUTED
                        } else {
                            COL_TEXT_PRIMARY
                        };
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui_bold,
                            col,
                            rect,
                            "T",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::Tool(Tool::Step) => {
                        let col = if !crop_active && self.tool == Tool::Step {
                            color(255, 255, 255)
                        } else if crop_active {
                            COL_TEXT_MUTED
                        } else {
                            COL_TEXT_PRIMARY
                        };
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui_bold,
                            col,
                            rect,
                            "1",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::CropApply => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui_bold,
                            color(255, 255, 255),
                            rect,
                            "Применить",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::CropReset => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            "Весь кадр",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::CropCancel => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            "Отмена",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::RotateCcw => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            "↺90°",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::RotateCw => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            "↻90°",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::Rotate180 => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            "180°",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::FlipH => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui_bold,
                            COL_TEXT_PRIMARY,
                            rect,
                            "⇄",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::FlipV => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui_bold,
                            COL_TEXT_PRIMARY,
                            rect,
                            "⇅",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::ResizeWidthField => {
                        if let Some(ref rs) = self.resize {
                            let caret = if rs.active_field == ResizeField::Width { "|" } else { "" };
                            let txt = format!("W: {}{}", rs.width_buf, caret);
                            draw_text_line(
                                mem_dc,
                                self.fonts.small,
                                COL_TEXT_PRIMARY,
                                rect,
                                &txt,
                                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                            );
                        }
                    }
                    ToolbarHit::ResizeHeightField => {
                        if let Some(ref rs) = self.resize {
                            let caret = if rs.active_field == ResizeField::Height { "|" } else { "" };
                            let txt = format!("H: {}{}", rs.height_buf, caret);
                            draw_text_line(
                                mem_dc,
                                self.fonts.small,
                                COL_TEXT_PRIMARY,
                                rect,
                                &txt,
                                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                            );
                        }
                    }
                    ToolbarHit::ResizeLockAspect => {
                        let locked = self.resize.as_ref().is_some_and(|rs| rs.lock_aspect);
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            if locked { color(255, 255, 255) } else { COL_TEXT_PRIMARY },
                            rect,
                            "Пропорц.",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::ResizeScale(pct) => {
                        let txt = format!("{}%", pct);
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            &txt,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::ResizeApply => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui_bold,
                            color(255, 255, 255),
                            rect,
                            "Применить",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::ResizeCancel => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            "Закрыть",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::CutTransparentMode => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            if self.cut_transparent {
                                color(255, 255, 255)
                            } else {
                                COL_TEXT_PRIMARY
                            },
                            rect,
                            "Прозрачный",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::CutColorMode => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            if !self.cut_transparent {
                                color(255, 255, 255)
                            } else {
                                COL_TEXT_PRIMARY
                            },
                            rect,
                            "Цвет",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::CutLiftSelection => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            color(255, 255, 255),
                            rect,
                            "Вырезать слой",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::ShapeFill => {
                        let lbl = self
                            .selected_idx
                            .and_then(|i| self.annotations.get(i))
                            .and_then(|a| match a {
                                Annotation::Rect { fill, .. }
                                | Annotation::Ellipse { fill, .. } => Some(*fill),
                                _ => None,
                            })
                            .unwrap_or(self.shape_fill_mode)
                            .label();
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            lbl,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::TextFont => {
                        let fidx = self
                            .active_text
                            .as_ref()
                            .map(|d| d.font_idx)
                            .or_else(|| {
                                self.selected_idx.and_then(|i| match self.annotations.get(i) {
                                    Some(Annotation::Text { font_idx, .. }) => Some(*font_idx),
                                    _ => None,
                                })
                            })
                            .unwrap_or(self.text_font_idx);
                        let lbl = format!("Шрифт: {}", TEXT_FONT_LABELS[fidx.min(3)]);
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            &lbl,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::TextBg => {
                        let bg = self
                            .active_text
                            .as_ref()
                            .map(|d| d.bg_mode)
                            .or_else(|| {
                                self.selected_idx.and_then(|i| match self.annotations.get(i) {
                                    Some(Annotation::Text { bg_mode, .. }) => Some(*bg_mode),
                                    _ => None,
                                })
                            })
                            .unwrap_or(self.text_bg_mode);
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            bg.label(),
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::FloatingCommit => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            color(255, 255, 255),
                            rect,
                            "Применить",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::Copy => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui,
                            COL_TEXT_PRIMARY,
                            rect,
                            "Копировать",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::Save => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.ui_bold,
                            color(255, 255, 255),
                            rect,
                            "Сохранить",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::SaveAs => {}
                    ToolbarHit::ZoomReset => {
                        let pct = (self.zoom * 100.0).round() as i32;
                        let z_label = if self.fit_mode {
                            format!("Впис. {}%", pct)
                        } else {
                            format!("{}%", pct)
                        };
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            &z_label,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::WelcomeOpen => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            "Открыть файл…",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::WelcomePaste => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            color(255, 255, 255),
                            rect,
                            "Из буфера (Ctrl+V)",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ToolbarHit::WelcomeBlank => {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            rect,
                            "Чистый холст",
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    _ => {}
                }
            }

            // Status bar text
            let st_rect = self.toolbar.status_rect;
            let left_info = if self.tool == Tool::Eyedropper
                && pt_in_rect(self.fit_rect, self.mouse_x, self.mouse_y)
            {
                let (ix, iy) = self.view_to_img(self.mouse_x, self.mouse_y);
                let px = ix.floor() as i32;
                let py = iy.floor() as i32;
                let sampled = if !self.comp_dirty && !self.comp_canvas.pixels.is_empty() {
                    sample_argb_colorref(&self.comp_canvas.pixels, self.img_w, self.img_h, px, py)
                } else {
                    sample_argb_colorref(&self.base_pixels, self.img_w, self.img_h, px, py)
                };
                if let Some(c) = sampled {
                    let r = c.0 & 0xFF;
                    let g = (c.0 >> 8) & 0xFF;
                    let b = (c.0 >> 16) & 0xFF;
                    format!("Пипетка · #{r:02X}{g:02X}{b:02X}  ({px}, {py})")
                } else {
                    format!("{} × {} px", self.img_w, self.img_h)
                }
            } else {
                format!("{} × {} px", self.img_w, self.img_h)
            };
            draw_text_line(
                mem_dc,
                self.fonts.small,
                COL_TEXT_MUTED,
                RECT {
                    left: pad_x,
                    top: st_rect.top,
                    right: (self.toolbar.zoom_badge_rect.left - self.s(8)).max(pad_x),
                    bottom: st_rect.bottom,
                },
                &left_info,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            let right_msg_left = self.toolbar.zoom_badge_rect.right + self.s(10);
            if right_msg_left < w - pad_x {
                if let Some((ref msg, is_ok)) = self.status_message {
                    draw_text_line(
                        mem_dc,
                        self.fonts.small,
                        if is_ok {
                            COL_SUCCESS_TEXT
                        } else {
                            COL_ERROR_TEXT
                        },
                        RECT {
                            left: right_msg_left,
                            top: st_rect.top,
                            right: w - pad_x,
                            bottom: st_rect.bottom,
                        },
                        msg,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                } else {
                    const HINT_FULL: &str = "Колесо — масштаб · Пробел — рука · C — обрезка";
                    const HINT_MED: &str = "Колесо — масштаб · Пробел — рука";
                    const HINT_SHORT: &str = "Колесо — масштаб";
                    let avail_right = (w - pad_x) - right_msg_left;
                    let hint_text =
                        if measure_text_width(mem_dc, self.fonts.small, HINT_FULL) <= avail_right {
                            HINT_FULL
                        } else if measure_text_width(mem_dc, self.fonts.small, HINT_MED)
                            <= avail_right
                        {
                            HINT_MED
                        } else if measure_text_width(mem_dc, self.fonts.small, HINT_SHORT)
                            <= avail_right
                        {
                            HINT_SHORT
                        } else {
                            ""
                        };
                    if !hint_text.is_empty() {
                        draw_text_line(
                            mem_dc,
                            self.fonts.small,
                            COL_TEXT_DIM,
                            RECT {
                                left: right_msg_left,
                                top: st_rect.top,
                                right: w - pad_x,
                                bottom: st_rect.bottom,
                            },
                            hint_text,
                            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                }
            }

            let _ = GdiFlush();
            let _ = BitBlt(screen_dc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        }
    }
}

fn draw_selection_gizmo(
    canvas: &mut Canvas,
    fit_rect: RECT,
    zoom: f32,
    dpi: i32,
    ann: &Annotation,
) {
    let scale_i = |dp: i32| (dp * dpi + 48) / 96;
    let scale_f = |dp: f32| dp * (dpi as f32) / 96.0;
    let img_to_view = |ix: f32, iy: f32| -> (f32, f32) {
        (
            fit_rect.left as f32 + ix * zoom,
            fit_rect.top as f32 + iy * zoom,
        )
    };
    let img_rect_to_view = |r: RECT| -> RECT {
        RECT {
            left: (fit_rect.left as f32 + r.left as f32 * zoom).round() as i32,
            top: (fit_rect.top as f32 + r.top as f32 * zoom).round() as i32,
            right: (fit_rect.left as f32 + r.right as f32 * zoom).round() as i32,
            bottom: (fit_rect.top as f32 + r.bottom as f32 * zoom).round() as i32,
        }
    };

    let handle_r = scale_f(5.0);
    let sq_half = scale_i(4);
    match ann {
        Annotation::Arrow { x0, y0, x1, y1, .. } | Annotation::Line { x0, y0, x1, y1, .. } => {
            let (sx, sy) = img_to_view(*x0, *y0);
            let (ex, ey) = img_to_view(*x1, *y1);
            draw_dashed_segment(canvas, sx, sy, ex, ey, COL_ACCENT);
            for (hx, hy) in [(sx, sy), (ex, ey)] {
                canvas.draw_circle(hx, hy, handle_r + scale_f(1.2), COL_ACCENT);
                canvas.draw_circle(hx, hy, handle_r - scale_f(0.5), color(255, 255, 255));
            }
        }
        Annotation::Rect { rect, .. }
        | Annotation::Ellipse { rect, .. }
        | Annotation::Blur { rect, .. } => {
            let vr = img_rect_to_view(*rect);
            draw_dashed_rect(canvas, vr, COL_ACCENT);
            let mx = (vr.left + vr.right) / 2;
            let my = (vr.top + vr.bottom) / 2;
            for (hx, hy) in [
                (vr.left, vr.top),
                (mx, vr.top),
                (vr.right, vr.top),
                (vr.right, my),
                (vr.right, vr.bottom),
                (mx, vr.bottom),
                (vr.left, vr.bottom),
                (vr.left, my),
            ] {
                let hr = RECT {
                    left: hx - sq_half,
                    top: hy - sq_half,
                    right: hx + sq_half + 1,
                    bottom: hy + sq_half + 1,
                };
                canvas.draw_rounded_box(
                    hr,
                    1.5,
                    color(255, 255, 255),
                    Some((COL_ACCENT, scale_f(1.4))),
                );
            }
        }
        _ => {
            let vr = img_rect_to_view(ann.bounding_rect());
            draw_dashed_rect(canvas, vr, COL_ACCENT);
        }
    }
}

/// Rasterizes a small GDI ClearType text patch onto `canvas` inside `patch_rect` without
/// allocating a full-image DIBSection.
unsafe fn rasterize_gdi_patch(
    mem_dc: HDC,
    canvas: &mut Canvas,
    patch_rect: RECT,
    draw_fn: impl FnOnce(HDC, i32, i32),
) {
    let x0 = patch_rect.left.clamp(0, canvas.width);
    let y0 = patch_rect.top.clamp(0, canvas.height);
    let x1 = patch_rect.right.clamp(x0, canvas.width);
    let y1 = patch_rect.bottom.clamp(y0, canvas.height);
    let pw = x1 - x0;
    let ph = y1 - y0;
    if pw <= 0 || ph <= 0 {
        return;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: pw,
            biHeight: -ph,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(
        mem_dc,
        &bmi,
        DIB_RGB_COLORS,
        &mut bits_ptr,
        HANDLE::default(),
        0,
    ) else {
        return;
    };
    if dib.0.is_null() || bits_ptr.is_null() {
        if !dib.0.is_null() {
            let _ = DeleteObject(dib);
        }
        return;
    }
    let old_obj = SelectObject(mem_dc, dib);
    let _ = SetBkMode(mem_dc, TRANSPARENT);

    let bits_u32 = bits_ptr.cast::<u32>();
    let cw = canvas.width as usize;
    let pw_u = pw as usize;
    let ph_u = ph as usize;
    let x0_u = x0 as usize;
    let y0_u = y0 as usize;
    for row in 0..ph_u {
        let src_off = (y0_u + row) * cw + x0_u;
        std::ptr::copy_nonoverlapping(
            canvas.pixels.as_ptr().add(src_off),
            bits_u32.add(row * pw_u),
            pw_u,
        );
    }

    draw_fn(mem_dc, x0, y0);
    let _ = GdiFlush();

    let gdi_slice = std::slice::from_raw_parts(bits_u32, pw_u * ph_u);
    for row in 0..ph_u {
        let dst_off = (y0_u + row) * cw + x0_u;
        let dst_row = &mut canvas.pixels[dst_off..dst_off + pw_u];
        let gdi_row = &gdi_slice[row * pw_u..(row + 1) * pw_u];
        for (dst, &gdi_px) in dst_row.iter_mut().zip(gdi_row.iter()) {
            if (gdi_px & 0x00FF_FFFF) != (*dst & 0x00FF_FFFF) {
                *dst = gdi_px | 0xFF00_0000;
            }
        }
    }

    SelectObject(mem_dc, old_obj);
    let _ = DeleteObject(dib);
}

/// Blits `src_pixels` (`src_w × src_h`) into `dst_canvas` inside `dst_rect`, strictly clipped to
/// `clip_rect`, compositing alpha over either a dark transparency checkerboard or solid dark surface.
fn blit_scaled_image(
    dst_canvas: &mut Canvas,
    src_pixels: &[u32],
    src_w: i32,
    src_h: i32,
    dst_rect: RECT,
    clip_rect: RECT,
    show_checkerboard: bool,
) {
    if src_w <= 0 || src_h <= 0 {
        return;
    }
    let Some(needed_px) = (src_w as usize).checked_mul(src_h as usize) else {
        return;
    };
    if src_pixels.len() < needed_px {
        return;
    }
    let dw = dst_rect.right - dst_rect.left;
    let dh = dst_rect.bottom - dst_rect.top;
    if dw <= 0 || dh <= 0 {
        return;
    }

    let cw = dst_canvas.width;
    let ch = dst_canvas.height;
    let x0 = dst_rect.left.max(clip_rect.left).max(0);
    let y0 = dst_rect.top.max(clip_rect.top).max(0);
    let x1 = dst_rect.right.min(clip_rect.right).min(cw);
    let y1 = dst_rect.bottom.min(clip_rect.bottom).min(ch);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw_u = dw as usize;
    let dh_u = dh as usize;
    let cw_u = cw as usize;
    let vis_w = (x1 - x0) as usize;
    let downscale = dw < src_w || dh < src_h;

    if downscale {
        let mut x_spans: Vec<(usize, usize, usize)> = Vec::with_capacity(vis_w);
        for dx in x0..x1 {
            let lx = (dx - dst_rect.left) as usize;
            let sx0 = (lx * sw) / dw_u;
            let sx1 = (((lx + 1) * sw) / dw_u).max(sx0 + 1).min(sw);
            let x_step = ((sx1 - sx0) / 3).max(1);
            x_spans.push((sx0, sx1, x_step));
        }

        for dy in y0..y1 {
            let ly = (dy - dst_rect.top) as usize;
            let dst_row = (dy as usize) * cw_u;
            let tile_y = (dy / 10) & 1;
            let sy0 = (ly * sh) / dh_u;
            let sy1 = (((ly + 1) * sh) / dh_u).max(sy0 + 1).min(sh);
            let y_step = ((sy1 - sy0) / 3).max(1);
            for (i, &(sx0, sx1, x_step)) in x_spans.iter().enumerate() {
                let dx = x0 + i as i32;
                let mut sb = 0u32;
                let mut sg = 0u32;
                let mut sr = 0u32;
                let mut sa = 0u32;
                let mut cnt = 0u32;
                let mut sy = sy0;
                while sy < sy1 {
                    let srow = sy * sw;
                    let mut sx = sx0;
                    while sx < sx1 {
                        let px = src_pixels[srow + sx];
                        let a = (px >> 24) & 0xFF;
                        sa += a;
                        sb += (px & 0xFF) * a;
                        sg += ((px >> 8) & 0xFF) * a;
                        sr += ((px >> 16) & 0xFF) * a;
                        cnt += 1;
                        sx += x_step;
                    }
                    sy += y_step;
                }
                if cnt > 0 {
                    let avg_a = sa / cnt;
                    let (fg_r, fg_g, fg_b) = if sa > 0 {
                        (sr / sa, sg / sa, sb / sa)
                    } else {
                        (0, 0, 0)
                    };
                    dst_canvas.pixels[dst_row + dx as usize] =
                        blend_over_backdrop(fg_r, fg_g, fg_b, avg_a, dx, tile_y, show_checkerboard);
                }
            }
        }
    } else {
        let mut x_src: Vec<usize> = Vec::with_capacity(vis_w);
        for dx in x0..x1 {
            let lx = (dx - dst_rect.left) as usize;
            x_src.push(((lx * sw) / dw_u).min(sw - 1));
        }

        for dy in y0..y1 {
            let ly = (dy - dst_rect.top) as usize;
            let dst_row = (dy as usize) * cw_u;
            let tile_y = (dy / 10) & 1;
            let sy = ((ly * sh) / dh_u).min(sh - 1);
            let srow = sy * sw;
            for (i, &sx) in x_src.iter().enumerate() {
                let dx = x0 + i as i32;
                let px = src_pixels[srow + sx];
                let a = (px >> 24) & 0xFF;
                if a == 255 {
                    dst_canvas.pixels[dst_row + dx as usize] = px | 0xFF00_0000;
                } else {
                    let fg_b = px & 0xFF;
                    let fg_g = (px >> 8) & 0xFF;
                    let fg_r = (px >> 16) & 0xFF;
                    dst_canvas.pixels[dst_row + dx as usize] =
                        blend_over_backdrop(fg_r, fg_g, fg_b, a, dx, tile_y, show_checkerboard);
                }
            }
        }
    }
}

#[inline(always)]
fn div255(v: u32) -> u32 {
    let t = v + 128;
    (t + (t >> 8)) >> 8
}

#[inline]
fn blend_over_backdrop(
    fg_r: u32,
    fg_g: u32,
    fg_b: u32,
    alpha: u32,
    dx: i32,
    tile_y: i32,
    show_checkerboard: bool,
) -> u32 {
    if alpha >= 255 {
        return 0xFF00_0000 | (fg_r << 16) | (fg_g << 8) | fg_b;
    }
    let (bg_r, bg_g, bg_b) = if show_checkerboard {
        if ((dx / 10) & 1) == tile_y {
            let v = COL_CHECKER_A.0;
            (v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0xFF)
        } else {
            let v = COL_CHECKER_B.0;
            (v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0xFF)
        }
    } else {
        let v = COL_CANVAS_BG.0;
        (v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0xFF)
    };
    if alpha == 0 {
        return 0xFF00_0000 | (bg_r << 16) | (bg_g << 8) | bg_b;
    }
    let inv = 255 - alpha;
    let r = div255(fg_r * alpha + bg_r * inv);
    let g = div255(fg_g * alpha + bg_g * inv);
    let b = div255(fg_b * alpha + bg_b * inv);
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

unsafe fn measure_text_size(hdc: HDC, font: HFONT, text: &str) -> (i32, i32) {
    let old = SelectObject(hdc, font);
    let mut calc = RECT::default();
    let sample = if text.is_empty() { " " } else { text };
    let mut wide: Vec<u16> = sample.encode_utf16().collect();
    let _ = DrawTextW(
        hdc,
        &mut wide,
        &mut calc,
        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
    );
    SelectObject(hdc, old);
    ((calc.right - calc.left).max(0), (calc.bottom - calc.top).max(0))
}

unsafe fn measure_text_pill_rect_1x(hdc: HDC, font: HFONT, x: i32, y: i32, text: &str) -> RECT {
    let (raw_w, raw_h) = measure_text_size(hdc, font, text);
    let pad_x = 8;
    let pad_y = 4;
    let tw = raw_w.max(16);
    let th = raw_h.max(20);
    RECT {
        left: x,
        top: y - th / 2 - pad_y,
        right: x + tw + pad_x * 2,
        bottom: y + th / 2 + pad_y,
    }
}

fn rasterize_annotation_shapes(canvas: &mut Canvas, ann: &Annotation) {
    match ann {
        Annotation::Pen {
            points,
            color: col,
            thickness,
        } => {
            if points.len() == 1 {
                canvas.draw_circle(points[0].0, points[0].1, *thickness * 0.5, *col);
            } else if points.len() == 2 {
                canvas.draw_segment(points[0].0, points[0].1, points[1].0, points[1].1, *thickness, *col);
            } else {
                let smooth = smooth_polyline_points(points);
                for seg in smooth.windows(2) {
                    canvas.draw_segment(seg[0].0, seg[0].1, seg[1].0, seg[1].1, *thickness, *col);
                }
            }
        }
        Annotation::Highlighter {
            points,
            color: col,
            thickness,
        } => {
            draw_translucent_polyline(canvas, points, *thickness, *col, 0.36);
        }
        Annotation::Line {
            x0,
            y0,
            x1,
            y1,
            color: col,
            thickness,
        } => {
            canvas.draw_segment(*x0, *y0, *x1, *y1, *thickness, *col);
        }
        Annotation::Arrow {
            x0,
            y0,
            x1,
            y1,
            color: col,
            thickness,
        } => {
            draw_arrow(canvas, *x0, *y0, *x1, *y1, *thickness, *col);
        }
        Annotation::Rect {
            rect,
            color: col,
            thickness,
            fill,
        } => {
            match fill {
                FillMode::None => {}
                FillMode::Translucent => draw_filled_rect_blend(canvas, *rect, *col, 0.28),
                FillMode::Solid => draw_filled_rect_blend(canvas, *rect, *col, 1.0),
            }
            draw_stroke_rect(canvas, *rect, *thickness, *col);
        }
        Annotation::Ellipse {
            rect,
            color: col,
            thickness,
            fill,
        } => {
            match fill {
                FillMode::None => {}
                FillMode::Translucent => draw_filled_ellipse_blend(canvas, *rect, *col, 0.28),
                FillMode::Solid => draw_filled_ellipse_blend(canvas, *rect, *col, 1.0),
            }
            draw_stroke_ellipse(canvas, *rect, *thickness, *col);
        }
        Annotation::Blur { rect, block_size } => {
            draw_mosaic_rect(canvas, *rect, *block_size);
        }
        Annotation::Step {
            cx,
            cy,
            color: col,
            radius,
            ..
        } => {
            canvas.draw_circle(
                *cx as f32,
                *cy as f32,
                (*radius as f32) + 1.5,
                color(255, 255, 255),
            );
            canvas.draw_circle(*cx as f32, *cy as f32, *radius as f32, *col);
        }
        Annotation::Text { .. } => {}
    }
}

fn draw_filled_triangle_aa(
    canvas: &mut Canvas,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    cx: f32,
    cy: f32,
    col: COLORREF,
) {
    let min_x = ax.min(bx).min(cx).floor().max(0.0) as i32;
    let min_y = ay.min(by).min(cy).floor().max(0.0) as i32;
    let max_x = ax.max(bx).max(cx).ceil().min((canvas.width - 1).max(0) as f32) as i32;
    let max_y = ay.max(by).max(cy).ceil().min((canvas.height - 1).max(0) as f32) as i32;
    let area = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
    if area.abs() < 0.01 {
        return;
    }
    let sign = if area > 0.0 { 1.0 } else { -1.0 };
    let e0_len = (bx - ax).hypot(by - ay).max(1.0);
    let e1_len = (cx - bx).hypot(cy - by).max(1.0);
    let e2_len = (ax - cx).hypot(ay - cy).max(1.0);
    let sr = (col.0 & 0xFF) as f32;
    let sg = ((col.0 >> 8) & 0xFF) as f32;
    let sb = ((col.0 >> 16) & 0xFF) as f32;
    let w = canvas.width as usize;

    for y in min_y..=max_y {
        let py = y as f32 + 0.5;
        let row = y as usize * w;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let d0 = sign * ((bx - ax) * (py - ay) - (by - ay) * (px - ax)) / e0_len;
            let d1 = sign * ((cx - bx) * (py - by) - (cy - by) * (px - bx)) / e1_len;
            let d2 = sign * ((ax - cx) * (py - cy) - (ay - cy) * (px - cx)) / e2_len;
            let d = d0.min(d1).min(d2);
            if d > -0.8 {
                let cov = (d + 0.6).clamp(0.0, 1.0);
                let idx = row + x as usize;
                let dst = canvas.pixels[idx];
                let dr = ((dst >> 16) & 0xFF) as f32;
                let dg = ((dst >> 8) & 0xFF) as f32;
                let db = (dst & 0xFF) as f32;
                let r = (dr + (sr - dr) * cov).round() as u32;
                let g = (dg + (sg - dg) * cov).round() as u32;
                let b = (db + (sb - db) * cov).round() as u32;
                canvas.pixels[idx] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
        }
    }
}

fn draw_filled_rect_blend(canvas: &mut Canvas, rect: RECT, col: COLORREF, alpha: f32) {
    let x0 = rect.left.min(rect.right).max(0);
    let y0 = rect.top.min(rect.bottom).max(0);
    let x1 = rect.left.max(rect.right).min(canvas.width);
    let y1 = rect.top.max(rect.bottom).min(canvas.height);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    let sr = (col.0 & 0xFF) as f32;
    let sg = ((col.0 >> 8) & 0xFF) as f32;
    let sb = ((col.0 >> 16) & 0xFF) as f32;
    let solid = 0xFF00_0000 | ((col.0 & 0xFF) << 16) | (col.0 & 0xFF00) | ((col.0 >> 16) & 0xFF);
    let w = canvas.width as usize;
    for y in y0..y1 {
        let row = y as usize * w;
        if a >= 0.999 {
            canvas.pixels[row + x0 as usize..row + x1 as usize].fill(solid);
        } else {
            for x in x0..x1 {
                let idx = row + x as usize;
                let dst = canvas.pixels[idx];
                let dr = ((dst >> 16) & 0xFF) as f32;
                let dg = ((dst >> 8) & 0xFF) as f32;
                let db = (dst & 0xFF) as f32;
                let r = (dr + (sr - dr) * a).round() as u32;
                let g = (dg + (sg - dg) * a).round() as u32;
                let b = (db + (sb - db) * a).round() as u32;
                canvas.pixels[idx] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
        }
    }
}

fn draw_filled_ellipse_blend(canvas: &mut Canvas, rect: RECT, col: COLORREF, alpha: f32) {
    let rx = (rect.right - rect.left).abs() as f32 * 0.5;
    let ry = (rect.bottom - rect.top).abs() as f32 * 0.5;
    if rx < 1.0 || ry < 1.0 {
        return;
    }
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let x0 = rect.left.min(rect.right).max(0);
    let y0 = rect.top.min(rect.bottom).max(0);
    let x1 = rect.left.max(rect.right).saturating_add(1).min(canvas.width);
    let y1 = rect.top.max(rect.bottom).saturating_add(1).min(canvas.height);
    let sr = (col.0 & 0xFF) as f32;
    let sg = ((col.0 >> 8) & 0xFF) as f32;
    let sb = ((col.0 >> 16) & 0xFF) as f32;
    let inv_rx = 1.0 / rx;
    let inv_ry = 1.0 / ry;
    let w = canvas.width as usize;
    let base_a = alpha.clamp(0.0, 1.0);

    for y in y0..y1 {
        let ny = (y as f32 + 0.5 - cy) * inv_ry;
        let ny2 = ny * ny;
        if ny2 > 1.08 {
            continue;
        }
        let row = y as usize * w;
        for x in x0..x1 {
            let nx = (x as f32 + 0.5 - cx) * inv_rx;
            let dist = (nx * nx + ny2).sqrt();
            if dist < 1.0 + 1.2 / rx.min(ry) {
                let edge = ((1.0 - dist) * rx.min(ry) + 0.6).clamp(0.0, 1.0);
                let cov = base_a * edge;
                if cov > 0.004 {
                    let idx = row + x as usize;
                    let dst = canvas.pixels[idx];
                    let dr = ((dst >> 16) & 0xFF) as f32;
                    let dg = ((dst >> 8) & 0xFF) as f32;
                    let db = (dst & 0xFF) as f32;
                    let r = (dr + (sr - dr) * cov).round() as u32;
                    let g = (dg + (sg - dg) * cov).round() as u32;
                    let b = (db + (sb - db) * cov).round() as u32;
                    canvas.pixels[idx] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                }
            }
        }
    }
}

fn draw_arrow(
    canvas: &mut Canvas,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    thickness: f32,
    col: COLORREF,
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let head_len = (thickness * 4.0).clamp(13.0, 42.0).min(len * 0.65);
    let head_half_w = head_len * 0.46;

    // Stop shaft slightly inside the filled arrowhead so the seam is seamless
    let shaft_end_x = x1 - ux * (head_len * 0.78);
    let shaft_end_y = y1 - uy * (head_len * 0.78);
    canvas.draw_segment(x0, y0, shaft_end_x, shaft_end_y, thickness, col);

    let base_x = x1 - ux * head_len;
    let base_y = y1 - uy * head_len;
    let px = -uy;
    let py = ux;
    let lx = base_x + px * head_half_w;
    let ly = base_y + py * head_half_w;
    let rx = base_x - px * head_half_w;
    let ry = base_y - py * head_half_w;

    draw_filled_triangle_aa(canvas, x1, y1, lx, ly, rx, ry, col);
}

fn draw_stroke_rect(canvas: &mut Canvas, rect: RECT, thickness: f32, col: COLORREF) {
    let l = rect.left as f32;
    let t = rect.top as f32;
    let r = rect.right as f32;
    let b = rect.bottom as f32;
    canvas.draw_segment(l, t, r, t, thickness, col);
    canvas.draw_segment(r, t, r, b, thickness, col);
    canvas.draw_segment(r, b, l, b, thickness, col);
    canvas.draw_segment(l, b, l, t, thickness, col);
}

fn draw_stroke_ellipse(canvas: &mut Canvas, rect: RECT, thickness: f32, col: COLORREF) {
    let rx = (rect.right - rect.left) as f32 * 0.5;
    let ry = (rect.bottom - rect.top) as f32 * 0.5;
    if rx < 1.5 || ry < 1.5 {
        return;
    }
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let steps = ((rx + ry) * 0.55).clamp(28.0, 140.0) as usize;
    let tau = std::f32::consts::TAU;
    for i in 0..steps {
        let a0 = (i as f32 / steps as f32) * tau;
        let a1 = ((i + 1) as f32 / steps as f32) * tau;
        canvas.draw_segment(
            cx + rx * a0.cos(),
            cy + ry * a0.sin(),
            cx + rx * a1.cos(),
            cy + ry * a1.sin(),
            thickness,
            col,
        );
    }
}

fn draw_translucent_polyline(
    canvas: &mut Canvas,
    points: &[(f32, f32)],
    thickness: f32,
    col: COLORREF,
    opacity: f32,
) {
    if points.is_empty() {
        return;
    }
    let half_w = (thickness * 0.5).max(1.0);
    let pad = half_w + 1.5;

    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(x, y) in points {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }

    let bx0 = ((min_x - pad).floor() as i32).max(0);
    let by0 = ((min_y - pad).floor() as i32).max(0);
    let bx1 = ((max_x + pad).ceil() as i32).min(canvas.width);
    let by1 = ((max_y + pad).ceil() as i32).min(canvas.height);
    if bx0 >= bx1 || by0 >= by1 {
        return;
    }

    let bw = (bx1 - bx0) as usize;
    let bh = (by1 - by0) as usize;
    let mut cov_buf = vec![0u8; bw.saturating_mul(bh)];

    let mut raster_seg = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let sx0 = ((x0.min(x1) - pad).floor() as i32).max(bx0);
        let sy0 = ((y0.min(y1) - pad).floor() as i32).max(by0);
        let sx1 = ((x0.max(x1) + pad).ceil() as i32).min(bx1);
        let sy1 = ((y0.max(y1) + pad).ceil() as i32).min(by1);
        if sx0 >= sx1 || sy0 >= sy1 {
            return;
        }
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len_sq = dx * dx + dy * dy;
        for y in sy0..sy1 {
            let py = y as f32 + 0.5;
            let local_row = ((y - by0) as usize) * bw;
            for x in sx0..sx1 {
                let px = x as f32 + 0.5;
                let wx = px - x0;
                let wy = py - y0;
                let t = if len_sq > 1e-6 {
                    ((wx * dx + wy * dy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cx = wx - dx * t;
                let cy = wy - dy * t;
                let dist = (cx * cx + cy * cy).sqrt() - half_w;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let cov_u8 = (cov * 255.0).round() as u8;
                let idx = local_row + (x - bx0) as usize;
                if cov_u8 > cov_buf[idx] {
                    cov_buf[idx] = cov_u8;
                }
            }
        }
    };

    if points.len() == 1 {
        raster_seg(points[0].0, points[0].1, points[0].0, points[0].1);
    } else {
        for seg in points.windows(2) {
            raster_seg(seg[0].0, seg[0].1, seg[1].0, seg[1].1);
        }
    }

    let sr = (col.0 & 0xFF) as f32;
    let sg = ((col.0 >> 8) & 0xFF) as f32;
    let sb = ((col.0 >> 16) & 0xFF) as f32;
    let stride = canvas.width as usize;

    for ly in 0..bh {
        let row_local = ly * bw;
        let row_canvas = ((by0 as usize) + ly) * stride + (bx0 as usize);
        for lx in 0..bw {
            let c = cov_buf[row_local + lx];
            if c == 0 {
                continue;
            }
            let cov = (c as f32 / 255.0) * opacity;
            let idx = row_canvas + lx;
            let dst = canvas.pixels[idx];
            let db = (dst & 0xFF) as f32;
            let dg = ((dst >> 8) & 0xFF) as f32;
            let dr = ((dst >> 16) & 0xFF) as f32;
            let inv = 1.0 - cov;
            let r = (dr * inv + sr * cov).round().clamp(0.0, 255.0) as u32;
            let g = (dg * inv + sg * cov).round().clamp(0.0, 255.0) as u32;
            let b = (db * inv + sb * cov).round().clamp(0.0, 255.0) as u32;
            canvas.pixels[idx] = b | (g << 8) | (r << 16) | 0xFF00_0000;
        }
    }
}

fn draw_mosaic_rect(canvas: &mut Canvas, rect: RECT, block_size: i32) {
    let x0 = rect.left.clamp(0, canvas.width);
    let y0 = rect.top.clamp(0, canvas.height);
    let x1 = rect.right.clamp(0, canvas.width);
    let y1 = rect.bottom.clamp(0, canvas.height);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let bs = block_size.max(4);
    let stride = canvas.width as usize;

    let mut by = y0;
    while by < y1 {
        let block_y1 = (by + bs).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let block_x1 = (bx + bs).min(x1);
            let mut sum_r: u64 = 0;
            let mut sum_g: u64 = 0;
            let mut sum_b: u64 = 0;
            let mut count: u64 = 0;

            for y in by..block_y1 {
                let row_off = (y as usize) * stride;
                for x in bx..block_x1 {
                    let px = canvas.pixels[row_off + x as usize];
                    sum_b += (px & 0xFF) as u64;
                    sum_g += ((px >> 8) & 0xFF) as u64;
                    sum_r += ((px >> 16) & 0xFF) as u64;
                    count += 1;
                }
            }

            if count > 0 {
                let avg = ((sum_b / count) as u32)
                    | (((sum_g / count) as u32) << 8)
                    | (((sum_r / count) as u32) << 16)
                    | 0xFF00_0000;
                for y in by..block_y1 {
                    let row_off = (y as usize) * stride;
                    canvas.pixels[row_off + bx as usize..row_off + block_x1 as usize].fill(avg);
                }
            }
            bx = block_x1;
        }
        by = block_y1;
    }
}

fn draw_dashed_rect(canvas: &mut Canvas, rect: RECT, col: COLORREF) {
    let l = rect.left as f32;
    let t = rect.top as f32;
    let r = rect.right as f32;
    let b = rect.bottom as f32;
    draw_dashed_segment(canvas, l, t, r, t, col);
    draw_dashed_segment(canvas, r, t, r, b, col);
    draw_dashed_segment(canvas, r, b, l, b, col);
    draw_dashed_segment(canvas, l, b, l, t, col);
}

fn draw_dashed_segment(canvas: &mut Canvas, x0: f32, y0: f32, x1: f32, y1: f32, col: COLORREF) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let dash = 5.0;
    let gap = 4.0;
    let mut t = 0.0;
    while t < len {
        let t1 = (t + dash).min(len);
        canvas.draw_segment(x0 + ux * t, y0 + uy * t, x0 + ux * t1, y0 + uy * t1, 1.3, col);
        t += dash + gap;
    }
}

fn draw_tool_glyph(canvas: &mut Canvas, rect: RECT, tool: Tool, scale: f32, col: COLORREF) {
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let st = (1.5 * scale).max(1.2);
    let d = 5.5 * scale;
    match tool {
        Tool::Select => {
            // Classic pointer cursor triangle + tail
            let x0 = cx - d * 0.55;
            let y0 = cy - d * 0.85;
            let x1 = cx - d * 0.55;
            let y1 = cy + d * 0.75;
            let x2 = cx + d * 0.65;
            let y2 = cy + d * 0.15;
            canvas.draw_segment(x0, y0, x1, y1, st, col);
            canvas.draw_segment(x0, y0, x2, y2, st, col);
            canvas.draw_segment(x1, y1, cx - d * 0.05, cy + d * 0.35, st, col);
            canvas.draw_segment(cx - d * 0.05, cy + d * 0.35, x2, y2, st, col);
            canvas.draw_segment(
                cx + d * 0.05,
                cy + d * 0.42,
                cx + d * 0.48,
                cy + d * 0.95,
                st,
                col,
            );
        }
        Tool::Cutout => {
            // Distinct "cutout & move fragment" silhouette: dotted marquee frame on top-left
            // paired with a solid lifted fragment tile offset to the bottom-right.
            let l = cx - d * 0.95;
            let t = cy - d * 0.88;
            let r = cx + d * 0.35;
            let b = cy + d * 0.35;
            let dot_r = (0.85 * scale).max(0.75);
            for i in 0..=3 {
                let f = i as f32 / 3.0;
                canvas.draw_circle(l + (r - l) * f, t, dot_r, col);
                canvas.draw_circle(l, t + (b - t) * f, dot_r, col);
            }
            for i in 1..=2 {
                let f = i as f32 / 3.0;
                canvas.draw_circle(r, t + (b - t) * f, dot_r, col);
                canvas.draw_circle(l + (r - l) * f, b, dot_r, col);
            }
            let tile = RECT {
                left: (cx + d * 0.02).round() as i32,
                top: (cy + d * 0.02).round() as i32,
                right: (cx + d * 0.98).round() as i32,
                bottom: (cy + d * 0.92).round() as i32,
            };
            canvas.draw_rounded_box(tile, (1.4 * scale).max(1.0), col, None);
        }
        Tool::Pen => {
            canvas.draw_segment(cx - d, cy + d * 0.7, cx - d * 0.2, cy - d * 0.4, st, col);
            canvas.draw_segment(cx - d * 0.2, cy - d * 0.4, cx + d * 0.3, cy + d * 0.4, st, col);
            canvas.draw_segment(cx + d * 0.3, cy + d * 0.4, cx + d, cy - d * 0.7, st, col);
        }
        Tool::Highlighter => {
            canvas.draw_segment(cx - d, cy + d * 0.5, cx + d, cy - d * 0.5, st * 2.2, col);
        }
        Tool::Arrow => {
            draw_arrow(canvas, cx - d, cy + d, cx + d, cy - d, st, col);
        }
        Tool::Line => {
            canvas.draw_segment(cx - d, cy + d, cx + d, cy - d, st, col);
        }
        Tool::Rect => {
            let r = RECT {
                left: (cx - d) as i32,
                top: (cy - d * 0.78) as i32,
                right: (cx + d) as i32,
                bottom: (cy + d * 0.78) as i32,
            };
            draw_stroke_rect(canvas, r, st, col);
        }
        Tool::Ellipse => {
            let r = RECT {
                left: (cx - d) as i32,
                top: (cy - d * 0.8) as i32,
                right: (cx + d) as i32,
                bottom: (cy + d * 0.8) as i32,
            };
            draw_stroke_ellipse(canvas, r, st, col);
        }
        Tool::Blur => {
            let cell = (3.4 * scale).max(2.0);
            for (gx, gy) in [(-1.0, -1.0), (0.1, 0.1), (-1.0, 0.1), (0.1, -1.0)] {
                let c = if (gx < 0.0) == (gy < 0.0) {
                    col
                } else {
                    COL_TEXT_MUTED
                };
                let r = RECT {
                    left: (cx + gx * cell) as i32,
                    top: (cy + gy * cell) as i32,
                    right: (cx + (gx + 0.9) * cell) as i32,
                    bottom: (cy + (gy + 0.9) * cell) as i32,
                };
                canvas.draw_rounded_box(r, 0.5, c, None);
            }
        }
        Tool::Step => {
            let r = RECT {
                left: (cx - d * 1.15) as i32,
                top: (cy - d * 1.15) as i32,
                right: (cx + d * 1.15) as i32,
                bottom: (cy + d * 1.15) as i32,
            };
            draw_stroke_ellipse(canvas, r, st * 0.9, col);
        }
        Tool::Eyedropper => {
            // Unmistakable hollow glass pipette/eyedropper rotated 45 deg:
            // narrow tapered nozzle (bottom-left), double-walled barrel, wide collar, bold bulb (top-right).
            let k = std::f32::consts::FRAC_1_SQRT_2 * scale;
            let pt = |along: f32, across: f32| -> (f32, f32) {
                (cx + (along - across) * k, cy + (-along - across) * k)
            };
            let wall_st = (1.25 * scale).max(1.0);
            // Hollow glass barrel parallel walls
            let (l0x, l0y) = pt(-3.0, -2.0);
            let (l1x, l1y) = pt(1.5, -2.0);
            let (r0x, r0y) = pt(-3.0, 2.0);
            let (r1x, r1y) = pt(1.5, 2.0);
            canvas.draw_segment(l0x, l0y, l1x, l1y, wall_st, col);
            canvas.draw_segment(r0x, r0y, r1x, r1y, wall_st, col);
            // Tapered glass nozzle down to dropper tip
            let (tlx, tly) = pt(-5.6, -0.55);
            let (trx, try_) = pt(-5.6, 0.55);
            canvas.draw_segment(l0x, l0y, tlx, tly, wall_st, col);
            canvas.draw_segment(r0x, r0y, trx, try_, wall_st, col);
            canvas.draw_segment(tlx, tly, trx, try_, wall_st, col);
            // Fine nozzle tip
            let (n0x, n0y) = pt(-5.5, 0.0);
            let (n1x, n1y) = pt(-6.5, 0.0);
            canvas.draw_segment(n0x, n0y, n1x, n1y, (1.15 * scale).max(0.95), col);
            // Wide perpendicular flange/collar
            let (c0x, c0y) = pt(1.5, -3.6);
            let (c1x, c1y) = pt(1.5, 3.6);
            canvas.draw_segment(c0x, c0y, c1x, c1y, (1.55 * scale).max(1.2), col);
            // Solid rounded rubber bulb at top-right
            let (b0x, b0y) = pt(3.2, 0.0);
            let (b1x, b1y) = pt(4.6, 0.0);
            canvas.draw_segment(b0x, b0y, b1x, b1y, (4.2 * scale).max(3.2), col);
        }
        Tool::Text => {}
    }
}

#[inline]
fn is_dark_colorref(col: COLORREF) -> bool {
    let r = (col.0 & 0xFF) as f32;
    let g = ((col.0 >> 8) & 0xFF) as f32;
    let b = ((col.0 >> 16) & 0xFF) as f32;
    0.299 * r + 0.587 * g + 0.114 * b < 60.0
}

fn draw_history_glyph(canvas: &mut Canvas, rect: RECT, is_undo: bool, scale: f32, col: COLORREF) {
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let st = (1.5 * scale).max(1.2);
    let dir = if is_undo { -1.0 } else { 1.0 };
    let w = 4.6 * scale;
    let h = 2.6 * scale;
    canvas.draw_segment(cx - dir * w, cy - h * 0.5, cx + dir * w, cy - h * 0.5, st, col);
    canvas.draw_segment(
        cx + dir * w,
        cy - h * 0.5,
        cx + dir * w * 0.35,
        cy - h * 1.6,
        st,
        col,
    );
    canvas.draw_segment(
        cx + dir * w,
        cy - h * 0.5,
        cx + dir * w * 0.35,
        cy + h * 0.6,
        st,
        col,
    );
    canvas.draw_segment(cx - dir * w, cy - h * 0.5, cx - dir * w, cy + h * 1.2, st, col);
    canvas.draw_segment(cx - dir * w, cy + h * 1.2, cx, cy + h * 1.2, st, col);
}

fn draw_delete_glyph(canvas: &mut Canvas, rect: RECT, scale: f32, col: COLORREF) {
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let st = (1.45 * scale).max(1.2);
    let d = 4.4 * scale;
    canvas.draw_segment(cx - d, cy - d, cx + d, cy + d, st, col);
    canvas.draw_segment(cx + d, cy - d, cx - d, cy + d, st, col);
}

fn draw_crop_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let st = (1.45 * scale).max(1.2);
    let r = 3.9 * scale;
    let tail = 2.8 * scale;
    // Top-left L corner + horizontal/vertical overshoot tails
    canvas.draw_segment(cx - r - tail, cy - r, cx + r, cy - r, st, col);
    canvas.draw_segment(cx - r, cy - r - tail, cx - r, cy + r, st, col);
    // Bottom-right L corner + horizontal/vertical overshoot tails
    canvas.draw_segment(cx - r, cy + r, cx + r + tail, cy + r, st, col);
    canvas.draw_segment(cx + r, cy - r, cx + r, cy + r + tail, st, col);
    // Classic crop inner diagonal slash for immediate visual contrast against Cutout
    let inset = 1.2 * scale;
    canvas.draw_segment(
        cx - r + inset,
        cy + r - inset,
        cx + r - inset,
        cy - r + inset,
        (1.15 * scale).max(1.0),
        col,
    );
}

fn draw_transform_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let st = (1.4 * scale).max(1.15);
    let r = 5.0 * scale;
    // Diagonal resize / transform box with double arrow
    canvas.draw_segment(cx - r, cy - r, cx + r * 0.2, cy - r, st, col);
    canvas.draw_segment(cx - r, cy - r, cx - r, cy + r * 0.2, st, col);
    canvas.draw_segment(cx + r, cy + r, cx - r * 0.2, cy + r, st, col);
    canvas.draw_segment(cx + r, cy + r, cx + r, cy - r * 0.2, st, col);
    canvas.draw_segment(cx - r * 0.8, cy + r * 0.8, cx + r * 0.8, cy - r * 0.8, st, col);
    canvas.draw_segment(cx + r * 0.8, cy - r * 0.8, cx + r * 0.15, cy - r * 0.8, st, col);
    canvas.draw_segment(cx + r * 0.8, cy - r * 0.8, cx + r * 0.8, cy - r * 0.15, st, col);
}

fn draw_crop_overlay(canvas: &mut Canvas, fit_rect: RECT, crop_vr: RECT, dpi: i32) {
    let cw = canvas.width;
    let ch = canvas.height;
    let fl = fit_rect.left.clamp(0, cw);
    let ft = fit_rect.top.clamp(0, ch);
    let fr = fit_rect.right.clamp(fl, cw);
    let fb = fit_rect.bottom.clamp(ft, ch);
    let cl = crop_vr.left.clamp(fl, fr);
    let ct = crop_vr.top.clamp(ft, fb);
    let cr = crop_vr.right.clamp(cl, fr);
    let cb = crop_vr.bottom.clamp(ct, fb);

    // 55% dark scrim on the regions of `fit_rect` outside `crop_vr`
    #[inline(always)]
    fn dim_crop_span(pixels: &mut [u32]) {
        for p in pixels {
            let v = *p;
            let b = ((v & 0xFF) * 108) >> 8;
            let g = (((v >> 8) & 0xFF) * 108) >> 8;
            let r = (((v >> 16) & 0xFF) * 108) >> 8;
            *p = 0xFF00_0000 | (r << 16) | (g << 8) | b;
        }
    }
    let fl_u = fl as usize;
    let fr_u = fr as usize;
    let cl_u = cl as usize;
    let cr_u = cr as usize;
    for py in ft..fb {
        let row = (py as usize) * (cw as usize);
        if py >= ct && py < cb {
            dim_crop_span(&mut canvas.pixels[row + fl_u..row + cl_u]);
            dim_crop_span(&mut canvas.pixels[row + cr_u..row + fr_u]);
        } else {
            dim_crop_span(&mut canvas.pixels[row + fl_u..row + fr_u]);
        }
    }

    let box_w = cr - cl;
    let box_h = cb - ct;
    // Rule-of-thirds grid lines blended subtly over crop interior
    if box_w >= 24 && box_h >= 24 {
        let x1 = cl + box_w / 3;
        let x2 = cl + (box_w * 2) / 3;
        let y1 = ct + box_h / 3;
        let y2 = ct + (box_h * 2) / 3;
        let blend_grid = |canvas: &mut Canvas, px: i32, py: i32| {
            if px < 0 || px >= canvas.width || py < 0 || py >= canvas.height {
                return;
            }
            let idx = (py as usize) * (canvas.width as usize) + (px as usize);
            let p = canvas.pixels[idx];
            let b = (((p & 0xFF) * 70 + 255 * 30) / 100).min(255);
            let g = ((((p >> 8) & 0xFF) * 70 + 255 * 30) / 100).min(255);
            let r = ((((p >> 16) & 0xFF) * 70 + 255 * 30) / 100).min(255);
            canvas.pixels[idx] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
        };
        for gx in [x1, x2] {
            for py in ct..cb {
                blend_grid(canvas, gx, py);
            }
        }
        for gy in [y1, y2] {
            for px in cl..cr {
                blend_grid(canvas, px, gy);
            }
        }
    }

    let scale_f = dpi as f32 / 96.0;
    let border_col = COL_OVERLAY_LIGHT;
    let accent_col = COL_ACCENT;
    let flf = cl as f32;
    let ftf = ct as f32;
    let frf = cr as f32;
    let fbf = cb as f32;
    let bw = (1.3 * scale_f).max(1.2);
    canvas.draw_segment(flf, ftf, frf, ftf, bw, border_col);
    canvas.draw_segment(frf, ftf, frf, fbf, bw, border_col);
    canvas.draw_segment(frf, fbf, flf, fbf, bw, border_col);
    canvas.draw_segment(flf, fbf, flf, ftf, bw, border_col);

    // 8 crisp corner brackets & side handles
    let arm = (11.0 * scale_f)
        .min(box_w as f32 * 0.35)
        .min(box_h as f32 * 0.35)
        .max(4.0);
    let h_st = (2.8 * scale_f).max(2.2);
    // NW
    canvas.draw_segment(flf, ftf, flf + arm, ftf, h_st, accent_col);
    canvas.draw_segment(flf, ftf, flf, ftf + arm, h_st, accent_col);
    // NE
    canvas.draw_segment(frf - arm, ftf, frf, ftf, h_st, accent_col);
    canvas.draw_segment(frf, ftf, frf, ftf + arm, h_st, accent_col);
    // SE
    canvas.draw_segment(frf - arm, fbf, frf, fbf, h_st, accent_col);
    canvas.draw_segment(frf, fbf - arm, frf, fbf, h_st, accent_col);
    // SW
    canvas.draw_segment(flf, fbf, flf + arm, fbf, h_st, accent_col);
    canvas.draw_segment(flf, fbf - arm, flf, fbf, h_st, accent_col);

    // Side midpoint bars
    let mx = (flf + frf) * 0.5;
    let my = (ftf + fbf) * 0.5;
    let bar = (7.0 * scale_f)
        .min(box_w as f32 * 0.25)
        .min(box_h as f32 * 0.25)
        .max(3.0);
    canvas.draw_segment(mx - bar, ftf, mx + bar, ftf, h_st, border_col);
    canvas.draw_segment(mx - bar, fbf, mx + bar, fbf, h_st, border_col);
    canvas.draw_segment(flf, my - bar, flf, my + bar, h_st, border_col);
    canvas.draw_segment(frf, my - bar, frf, my + bar, h_st, border_col);
}

fn draw_clipped_dashed_segment(
    canvas: &mut Canvas,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    clip_rect: RECT,
    col: COLORREF,
) {
    if x0 == x1 {
        if x0 < clip_rect.left || x0 > clip_rect.right {
            return;
        }
        let ya = y0.min(y1).max(clip_rect.top);
        let yb = y0.max(y1).min(clip_rect.bottom);
        if ya < yb {
            draw_dashed_segment(canvas, x0 as f32, ya as f32, x0 as f32, yb as f32, col);
        }
    } else if y0 == y1 {
        if y0 < clip_rect.top || y0 > clip_rect.bottom {
            return;
        }
        let xa = x0.min(x1).max(clip_rect.left);
        let xb = x0.max(x1).min(clip_rect.right);
        if xa < xb {
            draw_dashed_segment(canvas, xa as f32, y0 as f32, xb as f32, y0 as f32, col);
        }
    }
}

fn draw_selection_marquee(canvas: &mut Canvas, vr: RECT, clip_rect: RECT, dpi: i32) {
    if vr.right <= clip_rect.left
        || vr.left >= clip_rect.right
        || vr.bottom <= clip_rect.top
        || vr.top >= clip_rect.bottom
    {
        return;
    }
    let scale_f = dpi as f32 / 96.0;
    let l = vr.left.clamp(clip_rect.left, clip_rect.right) as f32;
    let t = vr.top.clamp(clip_rect.top, clip_rect.bottom) as f32;
    let r = vr.right.clamp(clip_rect.left, clip_rect.right) as f32;
    let b = vr.bottom.clamp(clip_rect.top, clip_rect.bottom) as f32;
    let bg_col = COL_CANVAS_BG;
    let bw = (1.1 * scale_f).max(1.0);
    if vr.top >= clip_rect.top && vr.top <= clip_rect.bottom {
        canvas.draw_segment(l, t, r, t, bw, bg_col);
    }
    if vr.bottom >= clip_rect.top && vr.bottom <= clip_rect.bottom {
        canvas.draw_segment(l, b, r, b, bw, bg_col);
    }
    if vr.left >= clip_rect.left && vr.left <= clip_rect.right {
        canvas.draw_segment(l, t, l, b, bw, bg_col);
    }
    if vr.right >= clip_rect.left && vr.right <= clip_rect.right {
        canvas.draw_segment(r, t, r, b, bw, bg_col);
    }

    let fg_col = color(255, 255, 255);
    draw_clipped_dashed_segment(canvas, vr.left, vr.top, vr.right, vr.top, clip_rect, fg_col);
    draw_clipped_dashed_segment(
        canvas,
        vr.right,
        vr.top,
        vr.right,
        vr.bottom,
        clip_rect,
        fg_col,
    );
    draw_clipped_dashed_segment(
        canvas,
        vr.right,
        vr.bottom,
        vr.left,
        vr.bottom,
        clip_rect,
        fg_col,
    );
    draw_clipped_dashed_segment(canvas, vr.left, vr.bottom, vr.left, vr.top, clip_rect, fg_col);
}

fn draw_floating_gizmo(canvas: &mut Canvas, vr: RECT, clip_rect: RECT, dpi: i32) {
    if vr.right <= clip_rect.left
        || vr.left >= clip_rect.right
        || vr.bottom <= clip_rect.top
        || vr.top >= clip_rect.bottom
    {
        return;
    }
    let scale_f = dpi as f32 / 96.0;
    let sq_half = ((4 * dpi + 48) / 96).max(3);
    draw_clipped_dashed_segment(
        canvas, vr.left, vr.top, vr.right, vr.top, clip_rect, COL_ACCENT,
    );
    draw_clipped_dashed_segment(
        canvas,
        vr.right,
        vr.top,
        vr.right,
        vr.bottom,
        clip_rect,
        COL_ACCENT,
    );
    draw_clipped_dashed_segment(
        canvas,
        vr.right,
        vr.bottom,
        vr.left,
        vr.bottom,
        clip_rect,
        COL_ACCENT,
    );
    draw_clipped_dashed_segment(
        canvas, vr.left, vr.bottom, vr.left, vr.top, clip_rect, COL_ACCENT,
    );

    let mx = (vr.left + vr.right) / 2;
    let my = (vr.top + vr.bottom) / 2;
    for (hx, hy) in [
        (vr.left, vr.top),
        (mx, vr.top),
        (vr.right, vr.top),
        (vr.right, my),
        (vr.right, vr.bottom),
        (mx, vr.bottom),
        (vr.left, vr.bottom),
        (vr.left, my),
    ] {
        if hx < clip_rect.left
            || hx > clip_rect.right
            || hy < clip_rect.top
            || hy > clip_rect.bottom
        {
            continue;
        }
        let hr = RECT {
            left: (hx - sq_half).max(clip_rect.left),
            top: (hy - sq_half).max(clip_rect.top),
            right: (hx + sq_half + 1).min(clip_rect.right),
            bottom: (hy + sq_half + 1).min(clip_rect.bottom),
        };
        if hr.right > hr.left && hr.bottom > hr.top {
            canvas.draw_rounded_box(
                hr,
                1.5,
                color(255, 255, 255),
                Some((COL_ACCENT, scale_f * 1.4)),
            );
        }
    }
}

fn draw_paste_glyph(canvas: &mut Canvas, rect: RECT, scale: f32, col: COLORREF) {
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let st = (1.35 * scale).max(1.15);
    let w = 4.8 * scale;
    let h = 5.5 * scale;
    let board = RECT {
        left: (cx - w) as i32,
        top: (cy - h * 0.68) as i32,
        right: (cx + w) as i32,
        bottom: (cy + h) as i32,
    };
    draw_stroke_rect(canvas, board, st, col);
    let clip = RECT {
        left: (cx - w * 0.44) as i32,
        top: (cy - h * 1.0) as i32,
        right: (cx + w * 0.44) as i32,
        bottom: (cy - h * 0.48) as i32,
    };
    draw_stroke_rect(canvas, clip, st, col);
    // Downward arrow inside the clipboard so "Paste from clipboard" is unmistakable vs Copy.
    let ay0 = cy - h * 0.14;
    let ay1 = cy + h * 0.62;
    let aw = 2.2 * scale;
    canvas.draw_segment(cx, ay0, cx, ay1, st, col);
    canvas.draw_segment(cx - aw, ay1 - aw, cx, ay1, st, col);
    canvas.draw_segment(cx + aw, ay1 - aw, cx, ay1, st, col);
}

fn draw_clipped_frame(canvas: &mut Canvas, frame_rect: RECT, clip: RECT, col: COLORREF) {
    let l = frame_rect.left.max(clip.left).max(0);
    let r = frame_rect.right.min(clip.right).min(canvas.width);
    let t = frame_rect.top.max(clip.top).max(0);
    let b = frame_rect.bottom.min(clip.bottom).min(canvas.height);
    if l >= r || t >= b {
        return;
    }
    let packed =
        0xFF00_0000 | ((col.0 & 0xFF) << 16) | (col.0 & 0xFF00) | ((col.0 >> 16) & 0xFF);
    let stride = canvas.width as usize;
    let lu = l as usize;
    let ru = r as usize;
    if frame_rect.top >= clip.top
        && frame_rect.top < clip.bottom
        && frame_rect.top >= 0
        && frame_rect.top < canvas.height
    {
        let row = (frame_rect.top as usize) * stride;
        canvas.pixels[row + lu..row + ru].fill(packed);
    }
    let bot_y = frame_rect.bottom - 1;
    if bot_y >= clip.top && bot_y < clip.bottom && bot_y >= 0 && bot_y < canvas.height {
        let row = (bot_y as usize) * stride;
        canvas.pixels[row + lu..row + ru].fill(packed);
    }
    if frame_rect.left >= clip.left
        && frame_rect.left < clip.right
        && frame_rect.left >= 0
        && frame_rect.left < canvas.width
    {
        let lx = frame_rect.left as usize;
        for py in t..b {
            canvas.pixels[(py as usize) * stride + lx] = packed;
        }
    }
    let right_x = frame_rect.right - 1;
    if right_x >= clip.left && right_x < clip.right && right_x >= 0 && right_x < canvas.width {
        let rx = right_x as usize;
        for py in t..b {
            canvas.pixels[(py as usize) * stride + rx] = packed;
        }
    }
}
