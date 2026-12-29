use super::compare::{format_badge_label, format_delta_badge, CompareMode, CompareState};
use super::d2d::{
    colorref_to_d2d, D2dColorF, D2dRectF, GdiD2dStrip, ViewerD2dRenderer, D2D1_AA_ALIASED,
    D2D1_AA_PER_PRIMITIVE, D2D1_INTERP_LINEAR, D2D1_INTERP_NEAREST, D2DERR_RECREATE_TARGET,
};
use super::s;
use super::state::{format_file_size, ViewerHit, ViewerMips, ViewerState};
use crate::screenshots::io::{PixelBuffer, PixelSurface};
use crate::ui_common::{
    draw_icon_copy, draw_icon_folder, draw_icon_pencil, draw_text_line, measure_text_width,
    Canvas, COL_ACCENT, COL_ACCENT_HOVER, COL_BG, COL_CANVAS_BG, COL_CARD, COL_CARD_BORDER,
    COL_CHECKER_A, COL_CHECKER_B, COL_DANGER_TINT, COL_DIVIDER, COL_ERROR_TEXT, COL_HOVER_ALPHA,
    COL_IMAGE_BORDER, COL_MENU_BG, COL_MENU_BORDER, COL_OVERLAY_LIGHT, COL_PRESS_ALPHA,
    COL_SUCCESS_TEXT, COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
    COL_WARNING_TEXT,
};
use std::ffi::c_void;
use std::mem::size_of;
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint,
    GdiFlush, SelectObject, SetBkMode, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    HBITMAP, HDC, HGDIOBJ, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};

impl ViewerState {
    pub(super) unsafe fn destroy_backbuffer(&mut self) {
        if !self.backbuf_dc.0.is_null() {
            if !self.backbuf_old.0.is_null() {
                SelectObject(self.backbuf_dc, self.backbuf_old);
                self.backbuf_old = HGDIOBJ::default();
            }
            if !self.backbuf_bmp.0.is_null() {
                let _ = DeleteObject(self.backbuf_bmp);
                self.backbuf_bmp = HBITMAP::default();
            }
            let _ = DeleteDC(self.backbuf_dc);
            self.backbuf_dc = HDC::default();
        }
        self.backbuf_ptr = std::ptr::null_mut();
        self.backbuf_w = 0;
        self.backbuf_h = 0;
        self.viewport_dirty = true;
        self.split_dirty_range = None;
        self.last_drawn_split_x = None;
        self.tooltip_under_rect = None;
        self.tooltip_under_buf.clear();
    }

    unsafe fn ensure_backbuffer(&mut self, screen_dc: HDC, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if !self.backbuf_dc.0.is_null()
            && !self.backbuf_ptr.is_null()
            && self.backbuf_w == w
            && self.backbuf_h == h
        {
            return true;
        }

        self.destroy_backbuffer();

        let dc = CreateCompatibleDC(screen_dc);
        if dc.0.is_null() {
            return false;
        }

        let bmi = BITMAPINFO {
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

        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let Ok(bmp) =
            CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0)
        else {
            let _ = DeleteDC(dc);
            return false;
        };
        if bmp.0.is_null() || bits_ptr.is_null() {
            if !bmp.0.is_null() {
                let _ = DeleteObject(bmp);
            }
            let _ = DeleteDC(dc);
            return false;
        }

        let old = SelectObject(dc, bmp);
        let _ = SetBkMode(dc, TRANSPARENT);
        self.backbuf_dc = dc;
        self.backbuf_bmp = bmp;
        self.backbuf_old = old;
        self.backbuf_ptr = bits_ptr.cast::<u32>();
        self.backbuf_w = w;
        self.backbuf_h = h;
        self.viewport_dirty = true;
        self.split_dirty_range = None;
        self.last_drawn_split_x = None;
        self.tooltip_under_rect = None;
        self.tooltip_under_buf.clear();
        true
    }

    pub(super) unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }

        let w = self.client_w.max(1);
        let h = self.client_h.max(1);

        let img_rect = self.image_draw_rect();
        self.sync_full_res_for_rect(img_rect);

        // Sync lazy full-res for compare image B asynchronously if active.
        let cmp_b_rect = self.compare.as_ref().map(|cmp| {
            let vp_b = match cmp.mode {
                CompareMode::Split => self.viewport_rect,
                CompareMode::SideBySide => {
                    CompareState::side_by_side_viewports(self.viewport_rect).1
                }
            };
            cmp.image_draw_rect_matched(
                vp_b,
                self.orig_width,
                self.orig_height,
                self.zoom,
                self.pan_x,
                self.pan_y,
            )
        });
        if let Some(b_rect) = cmp_b_rect {
            self.sync_compare_full_res(b_rect);
        }

        let mut rendered_d2d = false;
        if !self.d2d_disabled {
            if self.d2d.is_none() {
                if let Some(renderer) = ViewerD2dRenderer::new() {
                    self.d2d = Some(renderer);
                } else {
                    self.d2d_disabled = true;
                }
            }
            if let Some(mut d2d) = self.d2d.take() {
                let outcome = self.paint_d2d_inner(&mut d2d, hwnd, hdc, w, h, img_rect);
                match outcome {
                    D2dPaintOutcome::Rendered => {
                        self.d2d = Some(d2d);
                        rendered_d2d = true;
                        if !self.backbuf_dc.0.is_null() {
                            self.destroy_backbuffer();
                        }
                        self.viewport_dirty = false;
                        self.split_dirty_range = None;
                    }
                    D2dPaintOutcome::FallbackGdi => {
                        self.d2d = Some(d2d);
                    }
                    D2dPaintOutcome::DisableD2dAndFallbackGdi => {
                        d2d.release_device_resources();
                        self.d2d = None;
                        self.d2d_disabled = true;
                    }
                }
            }
        }

        if !rendered_d2d {
            self.paint_gdi(hdc, w, h, img_rect);
        }

        let _ = EndPaint(hwnd, &ps);
    }

    unsafe fn paint_d2d_inner(
        &mut self,
        d2d: &mut ViewerD2dRenderer,
        hwnd: HWND,
        hdc: HDC,
        w: i32,
        h: i32,
        img_rect: RECT,
    ) -> D2dPaintOutcome {
        if !d2d.ensure_target(hwnd, w as u32, h as u32) {
            return if d2d.has_succeeded_once() {
                D2dPaintOutcome::FallbackGdi
            } else {
                D2dPaintOutcome::DisableD2dAndFallbackGdi
            };
        }
        if d2d.is_occluded() {
            return D2dPaintOutcome::Rendered;
        }

        let dpi = self.dpi;
        let scale = (dpi as f32 / 96.0).max(1.0);
        let border_w = scale.round().max(1.0);
        let tile = s(10, dpi).max(6);
        let show_chrome = self.chrome_visible();
        let top_h = (self.toolbar.topbar_rect.bottom - self.toolbar.topbar_rect.top)
            .max(1)
            .min(h);
        let sr = self.toolbar.status_rect;
        let sr_top_clamped = sr.top.max(top_h).min(h);
        let sr_bot_clamped = sr.bottom.max(sr_top_clamped).min(h);
        let sr_h = sr_bot_clamped - sr_top_clamped;
        let clip_rect = self.viewport_rect;
        let overlay_top = if self.is_fullscreen && show_chrome {
            top_h
        } else {
            clip_rect.top
        };
        let overlay_bottom = if self.is_fullscreen && show_chrome {
            sr.top
        } else {
            clip_rect.bottom
        };
        let is_anim_active = self.anim.is_some();
        let max_dim = d2d.max_bitmap_size();
        if w as u32 > max_dim || h as u32 > max_dim {
            return D2dPaintOutcome::FallbackGdi;
        }

        let has_full_a = !is_anim_active && self.full_res.is_some();
        let has_compare = self.compare.is_some();
        let has_full_b = self.compare.as_ref().is_some_and(|c| c.full_res.is_some());
        d2d.drop_unused_caches(
            has_full_a,
            is_anim_active,
            has_compare,
            has_full_b,
            self.show_metadata,
            show_chrome && self.tooltip_hit.is_some(),
        );
        d2d.begin_frame();

        let (clip_a, cmp_panes) = if let Some(ref cmp) = self.compare {
            match cmp.mode {
                CompareMode::Split => {
                    let sx = cmp
                        .split_x_in_rect(clip_rect)
                        .clamp(clip_rect.left, clip_rect.right);
                    (clip_rect, Some((clip_rect, Some(sx), None)))
                }
                CompareMode::SideBySide => {
                    let (lvp, rvp, mx) = CompareState::side_by_side_viewports(clip_rect);
                    (lvp, Some((rvp, None, Some((lvp, rvp, mx)))))
                }
            }
        } else {
            (clip_rect, None)
        };

        let empty_mips = ViewerMips { levels: Vec::new() };
        let pending_rot_a = self.pending_gpu_rotation();
        let active_surface = self.active_display_surface();
        let (surf_a, slot_a, interp_a) = select_d2d_surface(
            active_surface,
            if is_anim_active {
                None
            } else {
                self.full_res.as_ref()
            },
            if is_anim_active {
                &empty_mips
            } else {
                &self.full_mips
            },
            if is_anim_active {
                true
            } else {
                self.proxy_is_native
            },
            if is_anim_active {
                &empty_mips
            } else {
                &self.mips
            },
            img_rect,
            pending_rot_a,
            is_anim_active,
            false,
        );
        let a_valid = surf_a.is_valid();
        if a_valid {
            if let Err(hr) = d2d.sync_surface_slot(
                slot_a,
                self.surface_epoch,
                surf_a,
                img_rect,
                clip_a,
                pending_rot_a,
            ) {
                if hr == D2DERR_RECREATE_TARGET {
                    d2d.release_device_resources();
                } else {
                    d2d.release_slot(slot_a);
                }
                return D2dPaintOutcome::FallbackGdi;
            }
        }

        let meta_drawer_w = if self.show_metadata {
            self.scale_px(268)
                .min((w - self.scale_px(40)).max(self.scale_px(180)))
        } else {
            0
        };

        // Sync compare image B + badge strips before BeginDraw.
        let mut cmp_draw: Option<(
            CompareMode,
            RECT,
            u8,
            u8,
            u32,
            bool,
            Option<i32>,
            Option<(RECT, RECT, i32)>,
            Option<RECT>,
            Option<RECT>,
        )> = None;
        if let Some(ref cmp) = self.compare {
            let (vp_b, split_x_opt, sbs_opt) = cmp_panes.unwrap();
            let b_rect = cmp.image_draw_rect_matched(
                vp_b,
                self.orig_width,
                self.orig_height,
                self.zoom,
                self.pan_x,
                self.pan_y,
            );
            let pending_rot_b = cmp.pending_gpu_rotation();
            let (surf_b, slot_b, interp_b) = select_d2d_surface(
                &cmp.proxy,
                cmp.full_res.as_ref(),
                &cmp.full_mips,
                cmp.proxy_is_native,
                &cmp.mips,
                b_rect,
                pending_rot_b,
                false,
                true,
            );
            let b_valid = surf_b.is_valid();
            if b_valid {
                if let Err(hr) = d2d.sync_surface_slot(
                    slot_b,
                    cmp.surface_epoch,
                    surf_b,
                    b_rect,
                    vp_b,
                    pending_rot_b,
                ) {
                    if hr == D2DERR_RECREATE_TARGET {
                        d2d.release_device_resources();
                    } else {
                        d2d.release_slot(slot_b);
                    }
                    return D2dPaintOutcome::FallbackGdi;
                }
            }

            let delta = format_delta_badge(self.current_file_bytes, cmp.file_bytes);
            let badge_a =
                format_badge_label("A", self.current_path(), self.current_file_bytes, None);
            let badge_b =
                format_badge_label("B", Some(&cmp.path), cmp.file_bytes, delta.as_deref());
            let b_delta_col = match delta.as_deref() {
                Some(d) if d.starts_with('−') => COL_SUCCESS_TEXT,
                Some(d) if d.starts_with('+') => COL_WARNING_TEXT,
                _ => COL_TEXT_PRIMARY,
            };

            let bpad = self.scale_px(10);
            let bh = self.scale_px(22);
            let (ra_opt, rb_opt) = match cmp.mode {
                CompareMode::Split => {
                    let visible_right = (clip_rect.right - meta_drawer_w).max(clip_rect.left);
                    if visible_right - clip_rect.left >= s(140, dpi) {
                        let max_bw = ((visible_right - clip_rect.left) / 2 - bpad * 2).max(48);
                        let aw = (measure_text_width(hdc, self.fonts.small, &badge_a)
                            + self.scale_px(16))
                        .clamp(48, max_bw);
                        let bw = (measure_text_width(hdc, self.fonts.small, &badge_b)
                            + self.scale_px(16))
                        .clamp(48, max_bw);
                        (
                            Some(RECT {
                                left: clip_rect.left + bpad,
                                top: overlay_top + bpad,
                                right: clip_rect.left + bpad + aw,
                                bottom: overlay_top + bpad + bh,
                            }),
                            Some(RECT {
                                left: visible_right - bpad - bw,
                                top: overlay_top + bpad,
                                right: visible_right - bpad,
                                bottom: overlay_top + bpad + bh,
                            }),
                        )
                    } else {
                        (None, None)
                    }
                }
                CompareMode::SideBySide => {
                    let (left_vp, right_vp, _) = sbs_opt.unwrap();
                    let max_aw = (left_vp.right - left_vp.left - bpad * 2).max(48);
                    let right_visible = (right_vp.right - meta_drawer_w).max(right_vp.left);
                    let max_bw = (right_visible - right_vp.left - bpad * 2).max(48);
                    let aw = (measure_text_width(hdc, self.fonts.small, &badge_a)
                        + self.scale_px(16))
                    .clamp(48, max_aw);
                    let bw = (measure_text_width(hdc, self.fonts.small, &badge_b)
                        + self.scale_px(16))
                    .clamp(48, max_bw);
                    let ra = RECT {
                        left: left_vp.left + bpad,
                        top: overlay_top + bpad,
                        right: (left_vp.left + bpad + aw).min(left_vp.right - bpad),
                        bottom: overlay_top + bpad + bh,
                    };
                    let rb = if right_visible - right_vp.left >= bpad * 2 + 48 {
                        Some(RECT {
                            left: right_vp.left + bpad,
                            top: overlay_top + bpad,
                            right: (right_vp.left + bpad + bw).min(right_visible - bpad),
                            bottom: overlay_top + bpad + bh,
                        })
                    } else {
                        None
                    };
                    (Some(ra), rb)
                }
            };

            if let Some(ra) = ra_opt {
                let res = prepare_badge_strip(
                    &mut d2d.badge_a_strip,
                    d2d.target.as_ref(),
                    hdc,
                    self.fonts.small,
                    dpi,
                    ra,
                    &badge_a,
                    COL_TEXT_PRIMARY,
                );
                if let Err(hr) = res {
                    if hr == D2DERR_RECREATE_TARGET {
                        d2d.release_device_resources();
                    }
                    return D2dPaintOutcome::FallbackGdi;
                }
            }
            if let Some(rb) = rb_opt {
                let res = prepare_badge_strip(
                    &mut d2d.badge_b_strip,
                    d2d.target.as_ref(),
                    hdc,
                    self.fonts.small,
                    dpi,
                    rb,
                    &badge_b,
                    b_delta_col,
                );
                if let Err(hr) = res {
                    if hr == D2DERR_RECREATE_TARGET {
                        d2d.release_device_resources();
                    }
                    return D2dPaintOutcome::FallbackGdi;
                }
            }

            cmp_draw = Some((
                cmp.mode,
                b_rect,
                slot_b,
                pending_rot_b,
                interp_b,
                b_valid,
                split_x_opt,
                sbs_opt,
                ra_opt,
                rb_opt,
            ));
        }

        // Prepare metadata drawer strip before BeginDraw.
        let meta_panel_rect = if self.show_metadata {
            let pr = RECT {
                left: (clip_rect.right - meta_drawer_w).max(clip_rect.left),
                top: overlay_top,
                right: clip_rect.right,
                bottom: overlay_bottom,
            };
            let mw = pr.right - pr.left;
            let mh = pr.bottom - pr.top;
            if mw > 0 && mh > 0 {
                let meta_hash = self.metadata_strip_hash(mw, mh);
                if !d2d.meta_strip.matches_cache(mw, mh, meta_hash) {
                    if !d2d.meta_strip.ensure_dib(hdc, mw, mh) {
                        return D2dPaintOutcome::FallbackGdi;
                    }
                    let strip_dc = d2d.meta_strip.dc();
                    {
                        let pixels = d2d.meta_strip.pixels_mut();
                        pixels.fill(pack_colorref(COL_BG));
                    }
                    let _ = GdiFlush();
                    draw_metadata_drawer_text(
                        self,
                        strip_dc,
                        RECT {
                            left: 0,
                            top: 0,
                            right: mw,
                            bottom: mh,
                        },
                    );
                    let upload_res = d2d
                        .target
                        .as_ref()
                        .ok_or(-1)
                        .and_then(|t| d2d.meta_strip.upload(t, meta_hash));
                    if let Err(hr) = upload_res {
                        if hr == D2DERR_RECREATE_TARGET {
                            d2d.release_device_resources();
                        }
                        return D2dPaintOutcome::FallbackGdi;
                    }
                }
                Some(pr)
            } else {
                None
            }
        } else {
            None
        };

        // Prepare topbar, statusbar, and tooltip strips before BeginDraw.
        let mut tooltip_draw: Option<(RECT, RECT, f32)> = None;
        if show_chrome {
            let top_hash = self.topbar_strip_hash(w, top_h);
            if !d2d.topbar_strip.matches_cache(w, top_h, top_hash) {
                if !d2d.topbar_strip.ensure_dib(hdc, w, top_h) {
                    return D2dPaintOutcome::FallbackGdi;
                }
                let strip_dc = d2d.topbar_strip.dc();
                {
                    let strip_pixels = d2d.topbar_strip.pixels_mut();
                    let mut topbar = std::mem::replace(&mut self.topbar_canvas, Canvas::empty());
                    self.render_topbar_into(&mut topbar, strip_pixels, strip_dc, w, top_h);
                    self.topbar_canvas = topbar;
                }
                let upload_res = d2d
                    .target
                    .as_ref()
                    .ok_or(-1)
                    .and_then(|t| d2d.topbar_strip.upload(t, top_hash));
                if let Err(hr) = upload_res {
                    if hr == D2DERR_RECREATE_TARGET {
                        d2d.release_device_resources();
                    }
                    return D2dPaintOutcome::FallbackGdi;
                }
            }

            if sr_h > 0 {
                let st_hash = self.statusbar_strip_hash(w, sr_h);
                if !d2d.status_strip.matches_cache(w, sr_h, st_hash) {
                    if !d2d.status_strip.ensure_dib(hdc, w, sr_h) {
                        return D2dPaintOutcome::FallbackGdi;
                    }
                    let strip_dc = d2d.status_strip.dc();
                    {
                        let strip_pixels = d2d.status_strip.pixels_mut();
                        let local_sr = RECT {
                            left: sr.left,
                            top: 0,
                            right: sr.right,
                            bottom: sr_h,
                        };
                        self.render_statusbar_into(strip_pixels, strip_dc, w, sr_h, local_sr);
                    }
                    let upload_res = d2d
                        .target
                        .as_ref()
                        .ok_or(-1)
                        .and_then(|t| d2d.status_strip.upload(t, st_hash));
                    if let Err(hr) = upload_res {
                        if hr == D2DERR_RECREATE_TARGET {
                            d2d.release_device_resources();
                        }
                        return D2dPaintOutcome::FallbackGdi;
                    }
                }
            }

            if let Some(tip_hit) = self.tooltip_hit {
                let tip_text = self.tooltip_text_for(tip_hit);
                let pad_x = self.scale_px(9);
                let margin = self.scale_px(8);
                let tw = measure_text_width(hdc, self.fonts.small, tip_text);
                let box_w = (tw + pad_x * 2).min((w - margin * 2).max(pad_x * 2));
                let box_h = self.scale_px(24);
                let anchor_cx = (self.tooltip_anchor.left + self.tooltip_anchor.right) / 2;
                let max_left = (w - margin - box_w).max(margin);
                let box_left = (anchor_cx - box_w / 2).clamp(margin, max_left);
                let box_top = (self.tooltip_anchor.bottom + self.scale_px(6))
                    .min((sr.top - box_h - self.scale_px(4)).max(margin));
                let box_rect = RECT {
                    left: box_left,
                    top: box_top,
                    right: box_left + box_w,
                    bottom: box_top + box_h,
                };
                let inset_y = self.scale_px(2).max(1);
                let text_rect = RECT {
                    left: (box_rect.left + pad_x).min(box_rect.right),
                    top: (box_rect.top + inset_y).min(box_rect.bottom),
                    right: (box_rect.right - pad_x).max(box_rect.left),
                    bottom: (box_rect.bottom - inset_y).max(box_rect.top),
                };
                let tip_w = text_rect.right - text_rect.left;
                let tip_h = text_rect.bottom - text_rect.top;
                if tip_w > 0 && tip_h > 0 {
                    let mut hsh = StripHasher::new();
                    hsh.write_i32(tip_w);
                    hsh.write_i32(tip_h);
                    hsh.write_i32(dpi);
                    hsh.write_str(tip_text);
                    let tip_hash = hsh.finish();
                    if !d2d.tooltip_strip.matches_cache(tip_w, tip_h, tip_hash) {
                        if !d2d.tooltip_strip.ensure_dib(hdc, tip_w, tip_h) {
                            return D2dPaintOutcome::FallbackGdi;
                        }
                        let strip_dc = d2d.tooltip_strip.dc();
                        {
                            let pixels = d2d.tooltip_strip.pixels_mut();
                            pixels.fill(pack_colorref(COL_MENU_BG));
                        }
                        let _ = GdiFlush();
                        draw_text_line(
                            strip_dc,
                            self.fonts.small,
                            COL_TEXT_PRIMARY,
                            RECT {
                                left: 0,
                                top: 0,
                                right: tip_w,
                                bottom: tip_h,
                            },
                            tip_text,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );
                        let upload_res = d2d
                            .target
                            .as_ref()
                            .ok_or(-1)
                            .and_then(|t| d2d.tooltip_strip.upload(t, tip_hash));
                        if let Err(hr) = upload_res {
                            if hr == D2DERR_RECREATE_TARGET {
                                d2d.release_device_resources();
                            }
                            return D2dPaintOutcome::FallbackGdi;
                        }
                    }
                    tooltip_draw = Some((box_rect, text_rect, self.scale_px(6) as f32));
                }
            }
        }

        // === GPU Render Pass ===
        let checkerboard = self.cfg.image_viewer_checkerboard;
        let frame_a = RECT {
            left: img_rect.left - 1,
            top: img_rect.top - 1,
            right: img_rect.right + 1,
            bottom: img_rect.bottom + 1,
        };

        d2d.begin_draw(COL_CANVAS_BG);
        d2d.set_aa(D2D1_AA_ALIASED);

        let mut drawn_split_x: Option<i32> = None;
        if let Some((
            mode,
            b_rect,
            slot_b,
            pending_rot_b,
            interp_b,
            b_valid,
            split_x_opt,
            sbs_opt,
            ra_opt,
            rb_opt,
        )) = cmp_draw
        {
            let frame_b = RECT {
                left: b_rect.left - 1,
                top: b_rect.top - 1,
                right: b_rect.right + 1,
                bottom: b_rect.bottom + 1,
            };
            match mode {
                CompareMode::Split => {
                    let split_x = split_x_opt.unwrap_or(clip_rect.left);
                    drawn_split_x = Some(split_x);
                    let left_clip = RECT {
                        left: clip_rect.left,
                        top: clip_rect.top,
                        right: split_x,
                        bottom: clip_rect.bottom,
                    };
                    let right_clip = RECT {
                        left: split_x,
                        top: clip_rect.top,
                        right: clip_rect.right,
                        bottom: clip_rect.bottom,
                    };
                    if left_clip.right > left_clip.left && left_clip.bottom > left_clip.top {
                        d2d.push_clip(left_clip);
                        if a_valid {
                            d2d.draw_rect_1px(frame_a, COL_IMAGE_BORDER, 1.0);
                            d2d.draw_surface_slot(
                                slot_a,
                                img_rect,
                                left_clip,
                                pending_rot_a,
                                interp_a,
                                checkerboard,
                                tile,
                                COL_CHECKER_A,
                                COL_CHECKER_B,
                            );
                        }
                        d2d.pop_clip();
                    }
                    if right_clip.right > right_clip.left && right_clip.bottom > right_clip.top {
                        d2d.push_clip(right_clip);
                        if b_valid {
                            d2d.draw_rect_1px(frame_b, COL_IMAGE_BORDER, 1.0);
                            d2d.draw_surface_slot(
                                slot_b,
                                b_rect,
                                right_clip,
                                pending_rot_b,
                                interp_b,
                                checkerboard,
                                tile,
                                COL_CHECKER_A,
                                COL_CHECKER_B,
                            );
                        }
                        d2d.pop_clip();
                    }
                    d2d.push_clip(clip_rect);
                    draw_split_divider_d2d(d2d, split_x, clip_rect, dpi, self.dragging_split);
                    d2d.pop_clip();
                }
                CompareMode::SideBySide => {
                    let (left_vp, right_vp, mid_x) = sbs_opt.unwrap();
                    if left_vp.right > left_vp.left && left_vp.bottom > left_vp.top {
                        d2d.push_clip(left_vp);
                        if a_valid {
                            d2d.draw_rect_1px(frame_a, COL_IMAGE_BORDER, 1.0);
                            d2d.draw_surface_slot(
                                slot_a,
                                img_rect,
                                left_vp,
                                pending_rot_a,
                                interp_a,
                                checkerboard,
                                tile,
                                COL_CHECKER_A,
                                COL_CHECKER_B,
                            );
                        }
                        d2d.pop_clip();
                    }
                    if right_vp.right > right_vp.left && right_vp.bottom > right_vp.top {
                        d2d.push_clip(right_vp);
                        if b_valid {
                            d2d.draw_rect_1px(frame_b, COL_IMAGE_BORDER, 1.0);
                            d2d.draw_surface_slot(
                                slot_b,
                                b_rect,
                                right_vp,
                                pending_rot_b,
                                interp_b,
                                checkerboard,
                                tile,
                                COL_CHECKER_A,
                                COL_CHECKER_B,
                            );
                        }
                        d2d.pop_clip();
                    }
                    if mid_x >= 0 && mid_x < w {
                        d2d.set_aa(D2D1_AA_ALIASED);
                        d2d.fill_rect(
                            RECT {
                                left: mid_x,
                                top: clip_rect.top.max(0),
                                right: mid_x + 1,
                                bottom: clip_rect.bottom.min(h),
                            },
                            COL_DIVIDER,
                            1.0,
                        );
                    }
                }
            }

            d2d.set_aa(D2D1_AA_ALIASED);
            if let (Some(ra), Some(bmp)) = (ra_opt, d2d.badge_a_strip.gpu_bitmap()) {
                d2d.draw_strip_bitmap(bmp, ra, 0.88);
                d2d.draw_rect_1px(ra, COL_MENU_BORDER, 1.0);
                d2d.fill_rect(
                    RECT {
                        left: ra.left,
                        top: ra.top,
                        right: (ra.left + 2).min(ra.right),
                        bottom: ra.bottom,
                    },
                    COL_ACCENT,
                    1.0,
                );
            }
            if let (Some(rb), Some(bmp)) = (rb_opt, d2d.badge_b_strip.gpu_bitmap()) {
                d2d.draw_strip_bitmap(bmp, rb, 0.88);
                d2d.draw_rect_1px(rb, COL_MENU_BORDER, 1.0);
                d2d.fill_rect(
                    RECT {
                        left: rb.left,
                        top: rb.top,
                        right: (rb.left + 2).min(rb.right),
                        bottom: rb.bottom,
                    },
                    COL_ACCENT,
                    1.0,
                );
            }
        } else if clip_rect.right > clip_rect.left && clip_rect.bottom > clip_rect.top {
            d2d.push_clip(clip_rect);
            if a_valid {
                d2d.draw_rect_1px(frame_a, COL_IMAGE_BORDER, 1.0);
                d2d.draw_surface_slot(
                    slot_a,
                    img_rect,
                    clip_rect,
                    pending_rot_a,
                    interp_a,
                    checkerboard,
                    tile,
                    COL_CHECKER_A,
                    COL_CHECKER_B,
                );
            }
            d2d.pop_clip();
        }

        if let (Some(pr), Some(bmp)) = (meta_panel_rect, d2d.meta_strip.gpu_bitmap()) {
            d2d.set_aa(D2D1_AA_ALIASED);
            d2d.draw_strip_bitmap(bmp, pr, 0.91);
            d2d.fill_rect(
                RECT {
                    left: pr.left,
                    top: pr.top,
                    right: (pr.left + 1).min(pr.right),
                    bottom: pr.bottom,
                },
                COL_DIVIDER,
                1.0,
            );
        }

        if show_chrome {
            d2d.set_aa(D2D1_AA_ALIASED);
            if let Some(bmp) = d2d.topbar_strip.gpu_bitmap() {
                d2d.draw_strip_bitmap(
                    bmp,
                    RECT {
                        left: 0,
                        top: 0,
                        right: w,
                        bottom: top_h,
                    },
                    1.0,
                );
            }
            if sr_h > 0 {
                if let Some(bmp) = d2d.status_strip.gpu_bitmap() {
                    d2d.draw_strip_bitmap(
                        bmp,
                        RECT {
                            left: 0,
                            top: sr_top_clamped,
                            right: w,
                            bottom: sr_bot_clamped,
                        },
                        1.0,
                    );
                }
            }
            if let Some((box_rect, text_rect, radius)) = tooltip_draw {
                d2d.set_aa(D2D1_AA_PER_PRIMITIVE);
                let bf = D2dRectF::from_rect(box_rect);
                for &(expand, alpha) in &[(3.0_f32, 0.08_f32), (2.0, 0.11), (1.0, 0.14)] {
                    d2d.fill_rounded_rect_f(
                        D2dRectF {
                            left: bf.left - expand,
                            top: bf.top - expand + 2.0,
                            right: bf.right + expand,
                            bottom: bf.bottom + expand + 2.0,
                        },
                        radius + expand * 0.5,
                        D2dColorF {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: alpha,
                        },
                    );
                }
                d2d.fill_rounded_rect_f(bf, radius, colorref_to_d2d(COL_MENU_BG, 1.0));
                let half_b = border_w * 0.5;
                d2d.draw_rounded_rect_f(
                    D2dRectF {
                        left: bf.left + half_b,
                        top: bf.top + half_b,
                        right: bf.right - half_b,
                        bottom: bf.bottom - half_b,
                    },
                    (radius - half_b).max(0.0),
                    colorref_to_d2d(COL_MENU_BORDER, 1.0),
                    border_w,
                );
                if let Some(bmp) = d2d.tooltip_strip.gpu_bitmap() {
                    d2d.set_aa(D2D1_AA_ALIASED);
                    d2d.draw_strip_bitmap(bmp, text_rect, 1.0);
                }
            }
        }

        let end_hr = d2d.end_draw();
        if end_hr < 0 {
            d2d.release_device_resources();
            return D2dPaintOutcome::FallbackGdi;
        }

        self.last_drawn_split_x = drawn_split_x;
        D2dPaintOutcome::Rendered
    }

    unsafe fn paint_gdi(&mut self, hdc: HDC, w: i32, h: i32, img_rect: RECT) {
        // Materialize any pending GPU-only rotation before GDI software blitting.
        self.materialize_pending_rotation();

        let dpi = self.dpi;
        let scale = (dpi as f32 / 96.0).max(1.0);
        let border_w = scale.round().max(1.0);

        if !self.ensure_backbuffer(hdc, w, h) {
            return;
        }

        let total_px = (w as usize).saturating_mul(h as usize);
        if self.backbuf_ptr.is_null() || total_px == 0 {
            return;
        }
        let stride = w as usize;
        let show_chrome = self.chrome_visible();
        let top_h = (self.toolbar.topbar_rect.bottom - self.toolbar.topbar_rect.top)
            .max(1)
            .min(h);
        let sr = self.toolbar.status_rect;

        // 0. Restore pixels previously obscured by floating tooltip before partial/chrome-only reuse.
        if self.viewport_dirty {
            self.tooltip_under_rect = None;
        } else if let Some(tr) = self.tooltip_under_rect.take() {
            let backbuf = std::slice::from_raw_parts_mut(self.backbuf_ptr, total_px);
            let rw = (tr.right - tr.left).max(0) as usize;
            let rh = (tr.bottom - tr.top).max(0) as usize;
            if rw > 0 && rh > 0 && self.tooltip_under_buf.len() >= rw * rh {
                for row_i in 0..rh {
                    let py = tr.top as usize + row_i;
                    if py >= h as usize {
                        break;
                    }
                    let dst_off = py * stride + tr.left as usize;
                    let src_off = row_i * rw;
                    if dst_off + rw <= backbuf.len() {
                        backbuf[dst_off..dst_off + rw]
                            .copy_from_slice(&self.tooltip_under_buf[src_off..src_off + rw]);
                    }
                }
            }
        }

        // 1. Render viewport directly into DIB backbuffer ONLY when dirty (full or split strip).
        let clip_rect = self.viewport_rect;
        let overlay_top = if self.is_fullscreen && show_chrome {
            top_h
        } else {
            clip_rect.top
        };
        let overlay_bottom = if self.is_fullscreen && show_chrome {
            sr.top
        } else {
            clip_rect.bottom
        };
        let vp_y0 = clip_rect.top.max(0).min(h) as usize;
        let vp_y1 = clip_rect.bottom.max(vp_y0 as i32).min(h) as usize;
        let vp_bg = pack_colorref(COL_CANVAS_BG);

        let is_anim_active = self.anim.is_some();
        let empty_mips = ViewerMips { levels: Vec::new() };
        let mut compare_badges: Vec<(RECT, String, COLORREF)> = Vec::new();

        let meta_drawer_w = if self.show_metadata {
            self.scale_px(268)
                .min((w - self.scale_px(40)).max(self.scale_px(180)))
        } else {
            0
        };

        let mut split_strip = self.split_dirty_range.take();
        if !self.viewport_dirty && split_strip.is_some() {
            let can_strip = matches!(
                self.compare.as_ref().map(|c| c.mode),
                Some(CompareMode::Split)
            ) && !is_anim_active
                && !self.show_metadata;
            if !can_strip {
                self.viewport_dirty = true;
                split_strip = None;
            }
        }

        if self.viewport_dirty {
            let backbuf = std::slice::from_raw_parts_mut(self.backbuf_ptr, total_px);
            for py in vp_y0..vp_y1 {
                let row = py * stride;
                backbuf[row..row + stride].fill(vp_bg);
            }

            let mut x_lut = std::mem::take(&mut self.x_lut);
            let active_surface = self.active_display_surface();
            let mut drawn_split_x: Option<i32> = None;

            if let Some(ref cmp) = self.compare {
                let delta = format_delta_badge(self.current_file_bytes, cmp.file_bytes);
                let badge_a =
                    format_badge_label("A", self.current_path(), self.current_file_bytes, None);
                let badge_b =
                    format_badge_label("B", Some(&cmp.path), cmp.file_bytes, delta.as_deref());
                let b_delta_col = match delta.as_deref() {
                    Some(d) if d.starts_with('−') => COL_SUCCESS_TEXT,
                    Some(d) if d.starts_with('+') => COL_WARNING_TEXT,
                    _ => COL_TEXT_PRIMARY,
                };

                match cmp.mode {
                    CompareMode::Split => {
                        let split_x = cmp
                            .split_x_in_rect(clip_rect)
                            .clamp(clip_rect.left, clip_rect.right);
                        drawn_split_x = Some(split_x);
                        let left_clip = RECT {
                            left: clip_rect.left,
                            top: clip_rect.top,
                            right: split_x,
                            bottom: clip_rect.bottom,
                        };
                        let right_clip = RECT {
                            left: split_x,
                            top: clip_rect.top,
                            right: clip_rect.right,
                            bottom: clip_rect.bottom,
                        };
                        let b_rect = cmp.image_draw_rect_matched(
                            clip_rect,
                            self.orig_width,
                            self.orig_height,
                            self.zoom,
                            self.pan_x,
                            self.pan_y,
                        );
                        let frame_a = RECT {
                            left: img_rect.left - 1,
                            top: img_rect.top - 1,
                            right: img_rect.right + 1,
                            bottom: img_rect.bottom + 1,
                        };
                        let frame_b = RECT {
                            left: b_rect.left - 1,
                            top: b_rect.top - 1,
                            right: b_rect.right + 1,
                            bottom: b_rect.bottom + 1,
                        };
                        draw_clipped_frame_buf(backbuf, w, h, frame_a, left_clip, COL_IMAGE_BORDER);
                        blit_scaled_viewport(
                            backbuf,
                            w,
                            h,
                            active_surface,
                            if is_anim_active {
                                None
                            } else {
                                self.full_res.as_ref()
                            },
                            if is_anim_active {
                                true
                            } else {
                                self.proxy_is_native
                            },
                            if is_anim_active {
                                &empty_mips
                            } else {
                                &self.mips
                            },
                            &mut x_lut,
                            img_rect,
                            left_clip,
                            self.cfg.image_viewer_checkerboard,
                            dpi,
                        );
                        draw_clipped_frame_buf(
                            backbuf,
                            w,
                            h,
                            frame_b,
                            right_clip,
                            COL_IMAGE_BORDER,
                        );
                        blit_scaled_viewport(
                            backbuf,
                            w,
                            h,
                            &cmp.proxy,
                            cmp.full_res.as_ref(),
                            cmp.proxy_is_native,
                            &cmp.mips,
                            &mut x_lut,
                            b_rect,
                            right_clip,
                            self.cfg.image_viewer_checkerboard,
                            dpi,
                        );
                        draw_split_divider_buf(
                            backbuf,
                            w,
                            h,
                            split_x,
                            clip_rect,
                            dpi,
                            self.dragging_split,
                        );

                        let bpad = self.scale_px(10);
                        let bh = self.scale_px(22);
                        let visible_right = (clip_rect.right - meta_drawer_w).max(clip_rect.left);
                        let max_bw = ((visible_right - clip_rect.left) / 2 - bpad * 2).max(48);
                        let aw = (measure_text_width(self.backbuf_dc, self.fonts.small, &badge_a)
                            + self.scale_px(16))
                        .clamp(48, max_bw);
                        let bw = (measure_text_width(self.backbuf_dc, self.fonts.small, &badge_b)
                            + self.scale_px(16))
                        .clamp(48, max_bw);
                        if visible_right - clip_rect.left >= s(140, dpi) {
                            let ra = RECT {
                                left: clip_rect.left + bpad,
                                top: overlay_top + bpad,
                                right: clip_rect.left + bpad + aw,
                                bottom: overlay_top + bpad + bh,
                            };
                            let rb = RECT {
                                left: visible_right - bpad - bw,
                                top: overlay_top + bpad,
                                right: visible_right - bpad,
                                bottom: overlay_top + bpad + bh,
                            };
                            fill_translucent_badge(backbuf, w, h, ra, COL_ACCENT);
                            fill_translucent_badge(backbuf, w, h, rb, COL_ACCENT);
                            compare_badges.push((ra, badge_a, COL_TEXT_PRIMARY));
                            compare_badges.push((rb, badge_b, b_delta_col));
                        }
                    }
                    CompareMode::SideBySide => {
                        let (left_vp, right_vp, mid_x) =
                            CompareState::side_by_side_viewports(clip_rect);
                        let b_rect = cmp.image_draw_rect_matched(
                            right_vp,
                            self.orig_width,
                            self.orig_height,
                            self.zoom,
                            self.pan_x,
                            self.pan_y,
                        );
                        let frame_a = RECT {
                            left: img_rect.left - 1,
                            top: img_rect.top - 1,
                            right: img_rect.right + 1,
                            bottom: img_rect.bottom + 1,
                        };
                        let frame_b = RECT {
                            left: b_rect.left - 1,
                            top: b_rect.top - 1,
                            right: b_rect.right + 1,
                            bottom: b_rect.bottom + 1,
                        };
                        draw_clipped_frame_buf(backbuf, w, h, frame_a, left_vp, COL_IMAGE_BORDER);
                        blit_scaled_viewport(
                            backbuf,
                            w,
                            h,
                            active_surface,
                            if is_anim_active {
                                None
                            } else {
                                self.full_res.as_ref()
                            },
                            if is_anim_active {
                                true
                            } else {
                                self.proxy_is_native
                            },
                            if is_anim_active {
                                &empty_mips
                            } else {
                                &self.mips
                            },
                            &mut x_lut,
                            img_rect,
                            left_vp,
                            self.cfg.image_viewer_checkerboard,
                            dpi,
                        );
                        draw_clipped_frame_buf(backbuf, w, h, frame_b, right_vp, COL_IMAGE_BORDER);
                        blit_scaled_viewport(
                            backbuf,
                            w,
                            h,
                            &cmp.proxy,
                            cmp.full_res.as_ref(),
                            cmp.proxy_is_native,
                            &cmp.mips,
                            &mut x_lut,
                            b_rect,
                            right_vp,
                            self.cfg.image_viewer_checkerboard,
                            dpi,
                        );
                        if mid_x >= 0 && mid_x < w {
                            let div_col = pack_colorref(COL_DIVIDER);
                            for py in clip_rect.top.max(0)..clip_rect.bottom.min(h) {
                                backbuf[(py as usize) * stride + mid_x as usize] = div_col;
                            }
                        }

                        let bpad = self.scale_px(10);
                        let bh = self.scale_px(22);
                        let max_aw = (left_vp.right - left_vp.left - bpad * 2).max(48);
                        let right_visible = (right_vp.right - meta_drawer_w).max(right_vp.left);
                        let max_bw = (right_visible - right_vp.left - bpad * 2).max(48);
                        let aw = (measure_text_width(self.backbuf_dc, self.fonts.small, &badge_a)
                            + self.scale_px(16))
                        .clamp(48, max_aw);
                        let bw = (measure_text_width(self.backbuf_dc, self.fonts.small, &badge_b)
                            + self.scale_px(16))
                        .clamp(48, max_bw);
                        let ra = RECT {
                            left: left_vp.left + bpad,
                            top: overlay_top + bpad,
                            right: (left_vp.left + bpad + aw).min(left_vp.right - bpad),
                            bottom: overlay_top + bpad + bh,
                        };
                        fill_translucent_badge(backbuf, w, h, ra, COL_ACCENT);
                        compare_badges.push((ra, badge_a, COL_TEXT_PRIMARY));
                        if right_visible - right_vp.left >= bpad * 2 + 48 {
                            let rb = RECT {
                                left: right_vp.left + bpad,
                                top: overlay_top + bpad,
                                right: (right_vp.left + bpad + bw).min(right_visible - bpad),
                                bottom: overlay_top + bpad + bh,
                            };
                            fill_translucent_badge(backbuf, w, h, rb, COL_ACCENT);
                            compare_badges.push((rb, badge_b, b_delta_col));
                        }
                    }
                }
            } else {
                let frame_rect = RECT {
                    left: img_rect.left - 1,
                    top: img_rect.top - 1,
                    right: img_rect.right + 1,
                    bottom: img_rect.bottom + 1,
                };
                draw_clipped_frame_buf(backbuf, w, h, frame_rect, clip_rect, COL_IMAGE_BORDER);

                blit_scaled_viewport(
                    backbuf,
                    w,
                    h,
                    active_surface,
                    if is_anim_active {
                        None
                    } else {
                        self.full_res.as_ref()
                    },
                    if is_anim_active {
                        true
                    } else {
                        self.proxy_is_native
                    },
                    if is_anim_active {
                        &empty_mips
                    } else {
                        &self.mips
                    },
                    &mut x_lut,
                    img_rect,
                    clip_rect,
                    self.cfg.image_viewer_checkerboard,
                    dpi,
                );
            }
            self.x_lut = x_lut;
            self.last_drawn_split_x = drawn_split_x;

            let meta_panel_rect = if self.show_metadata {
                let panel_w = self
                    .scale_px(268)
                    .min((w - self.scale_px(40)).max(self.scale_px(180)));
                let pr = RECT {
                    left: (clip_rect.right - panel_w).max(clip_rect.left),
                    top: overlay_top,
                    right: clip_rect.right,
                    bottom: overlay_bottom,
                };
                let (bg_r, bg_g, bg_b) = colorref_rgb_u32(COL_BG);
                let alpha = 232u32;
                let inv_a = 255u32 - alpha;
                let div_col = pack_colorref(COL_DIVIDER);
                for py in pr.top.max(0)..pr.bottom.min(h) {
                    let row = (py as usize) * stride;
                    for px in pr.left.max(0)..pr.right.min(w) {
                        let off = row + px as usize;
                        let dst = backbuf[off];
                        let dr = (dst >> 16) & 0xFF;
                        let dg = (dst >> 8) & 0xFF;
                        let db = dst & 0xFF;
                        let r = div255_round(bg_r * alpha + dr * inv_a);
                        let g = div255_round(bg_g * alpha + dg * inv_a);
                        let b = div255_round(bg_b * alpha + db * inv_a);
                        backbuf[off] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                    }
                    if pr.left >= 0 && pr.left < w {
                        backbuf[row + pr.left as usize] = div_col;
                    }
                }
                Some(pr)
            } else {
                None
            };

            let _ = GdiFlush();
            for (badge_rect, badge_text, badge_col) in &compare_badges {
                draw_text_line(
                    self.backbuf_dc,
                    self.fonts.small,
                    *badge_col,
                    *badge_rect,
                    badge_text,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
            if let Some(pr) = meta_panel_rect {
                draw_metadata_drawer_text(self, self.backbuf_dc, pr);
            }
            self.viewport_dirty = false;
        } else if let Some((dirty_x0, dirty_x1)) = split_strip {
            // Fast horizontal-strip redraw while dragging the A/B split curtain.
            let backbuf = std::slice::from_raw_parts_mut(self.backbuf_ptr, total_px);
            let mut x_lut = std::mem::take(&mut self.x_lut);
            let active_surface = self.active_display_surface();
            let mut new_drawn_split_x = self.last_drawn_split_x;

            if let Some(ref cmp) = self.compare {
                let split_x = cmp
                    .split_x_in_rect(clip_rect)
                    .clamp(clip_rect.left, clip_rect.right);
                new_drawn_split_x = Some(split_x);
                let prev_x = self.last_drawn_split_x.unwrap_or(split_x);
                let margin = s(13, dpi).max(10) + 4;
                let mut strip_l = (dirty_x0.min(prev_x).min(split_x) - margin)
                    .max(clip_rect.left)
                    .max(0);
                let mut strip_r = (dirty_x1.max(prev_x).max(split_x) + margin + 1)
                    .min(clip_rect.right)
                    .min(w);

                // Compute badge rects and expand strip to cover any touched badge cleanly
                // so translucent badge fills never double-blend.
                let delta = format_delta_badge(self.current_file_bytes, cmp.file_bytes);
                let badge_a =
                    format_badge_label("A", self.current_path(), self.current_file_bytes, None);
                let badge_b =
                    format_badge_label("B", Some(&cmp.path), cmp.file_bytes, delta.as_deref());
                let b_delta_col = match delta.as_deref() {
                    Some(d) if d.starts_with('−') => COL_SUCCESS_TEXT,
                    Some(d) if d.starts_with('+') => COL_WARNING_TEXT,
                    _ => COL_TEXT_PRIMARY,
                };
                let bpad = self.scale_px(10);
                let bh = self.scale_px(22);
                let visible_right = clip_rect.right;
                let max_bw = ((visible_right - clip_rect.left) / 2 - bpad * 2).max(48);
                let (ra_opt, rb_opt) = if visible_right - clip_rect.left >= s(140, dpi) {
                    let aw = (measure_text_width(self.backbuf_dc, self.fonts.small, &badge_a)
                        + self.scale_px(16))
                    .clamp(48, max_bw);
                    let bw = (measure_text_width(self.backbuf_dc, self.fonts.small, &badge_b)
                        + self.scale_px(16))
                    .clamp(48, max_bw);
                    let ra = RECT {
                        left: clip_rect.left + bpad,
                        top: overlay_top + bpad,
                        right: clip_rect.left + bpad + aw,
                        bottom: overlay_top + bpad + bh,
                    };
                    let rb = RECT {
                        left: visible_right - bpad - bw,
                        top: overlay_top + bpad,
                        right: visible_right - bpad,
                        bottom: overlay_top + bpad + bh,
                    };
                    (Some(ra), Some(rb))
                } else {
                    (None, None)
                };

                let touch_a = ra_opt.is_some_and(|ra| strip_l < ra.right && strip_r > ra.left);
                let touch_b = rb_opt.is_some_and(|rb| strip_l < rb.right && strip_r > rb.left);
                if let (true, Some(ra)) = (touch_a, ra_opt) {
                    strip_l = strip_l.min(ra.left.max(0));
                    strip_r = strip_r.max(ra.right.min(w));
                }
                if let (true, Some(rb)) = (touch_b, rb_opt) {
                    strip_l = strip_l.min(rb.left.max(0));
                    strip_r = strip_r.max(rb.right.min(w));
                }

                if strip_l < strip_r {
                    let sl = strip_l as usize;
                    let sr_u = strip_r as usize;
                    for py in vp_y0..vp_y1 {
                        let row = py * stride;
                        backbuf[row + sl..row + sr_u].fill(vp_bg);
                    }

                    let left_clip = RECT {
                        left: strip_l,
                        top: clip_rect.top,
                        right: split_x.clamp(strip_l, strip_r),
                        bottom: clip_rect.bottom,
                    };
                    let right_clip = RECT {
                        left: split_x.clamp(strip_l, strip_r),
                        top: clip_rect.top,
                        right: strip_r,
                        bottom: clip_rect.bottom,
                    };
                    let b_rect = cmp.image_draw_rect_matched(
                        clip_rect,
                        self.orig_width,
                        self.orig_height,
                        self.zoom,
                        self.pan_x,
                        self.pan_y,
                    );
                    let frame_a = RECT {
                        left: img_rect.left - 1,
                        top: img_rect.top - 1,
                        right: img_rect.right + 1,
                        bottom: img_rect.bottom + 1,
                    };
                    let frame_b = RECT {
                        left: b_rect.left - 1,
                        top: b_rect.top - 1,
                        right: b_rect.right + 1,
                        bottom: b_rect.bottom + 1,
                    };
                    if left_clip.left < left_clip.right {
                        draw_clipped_frame_buf(backbuf, w, h, frame_a, left_clip, COL_IMAGE_BORDER);
                        blit_scaled_viewport(
                            backbuf,
                            w,
                            h,
                            active_surface,
                            self.full_res.as_ref(),
                            self.proxy_is_native,
                            &self.mips,
                            &mut x_lut,
                            img_rect,
                            left_clip,
                            self.cfg.image_viewer_checkerboard,
                            dpi,
                        );
                    }
                    if right_clip.left < right_clip.right {
                        draw_clipped_frame_buf(
                            backbuf,
                            w,
                            h,
                            frame_b,
                            right_clip,
                            COL_IMAGE_BORDER,
                        );
                        blit_scaled_viewport(
                            backbuf,
                            w,
                            h,
                            &cmp.proxy,
                            cmp.full_res.as_ref(),
                            cmp.proxy_is_native,
                            &cmp.mips,
                            &mut x_lut,
                            b_rect,
                            right_clip,
                            self.cfg.image_viewer_checkerboard,
                            dpi,
                        );
                    }
                    draw_split_divider_buf(
                        backbuf,
                        w,
                        h,
                        split_x,
                        clip_rect,
                        dpi,
                        self.dragging_split,
                    );
                    if let (true, Some(ra)) = (touch_a, ra_opt) {
                        fill_translucent_badge(backbuf, w, h, ra, COL_ACCENT);
                        compare_badges.push((ra, badge_a, COL_TEXT_PRIMARY));
                    }
                    if let (true, Some(rb)) = (touch_b, rb_opt) {
                        fill_translucent_badge(backbuf, w, h, rb, COL_ACCENT);
                        compare_badges.push((rb, badge_b, b_delta_col));
                    }
                }
            }
            self.x_lut = x_lut;
            self.last_drawn_split_x = new_drawn_split_x;

            if !compare_badges.is_empty() {
                let _ = GdiFlush();
                for (badge_rect, badge_text, badge_col) in &compare_badges {
                    draw_text_line(
                        self.backbuf_dc,
                        self.fonts.small,
                        *badge_col,
                        *badge_rect,
                        badge_text,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
            }
        }

        // 2. Render topbar & statusbar chrome (drawn as overlays in fullscreen when visible).
        let mut topbar = std::mem::replace(&mut self.topbar_canvas, Canvas::empty());
        if show_chrome {
            let backbuf = std::slice::from_raw_parts_mut(self.backbuf_ptr, total_px);
            self.render_topbar_into(&mut topbar, backbuf, self.backbuf_dc, w, top_h);

            let sr_draw = RECT {
                left: sr.left,
                top: sr.top.max(top_h).min(h),
                right: sr.right,
                bottom: sr.bottom.min(h),
            };
            self.render_statusbar_into(backbuf, self.backbuf_dc, w, h, sr_draw);

            // 4. Floating dark rounded tooltip flyout for hovered toolbar button (saves under-patch).
            if let Some(tip_hit) = self.tooltip_hit {
                let tip_text = self.tooltip_text_for(tip_hit);
                let pad_x = self.scale_px(9);
                let margin = self.scale_px(8);
                let tw = measure_text_width(self.backbuf_dc, self.fonts.small, tip_text);
                let box_w = (tw + pad_x * 2).min((w - margin * 2).max(pad_x * 2));
                let box_h = self.scale_px(24);
                let anchor_cx = (self.tooltip_anchor.left + self.tooltip_anchor.right) / 2;
                let max_left = (w - margin - box_w).max(margin);
                let box_left = (anchor_cx - box_w / 2).clamp(margin, max_left);
                let box_top = (self.tooltip_anchor.bottom + self.scale_px(6))
                    .min((sr.top - box_h - self.scale_px(4)).max(margin));
                let box_rect = RECT {
                    left: box_left,
                    top: box_top,
                    right: box_left + box_w,
                    bottom: box_top + box_h,
                };
                let save_rect = RECT {
                    left: (box_rect.left - 4).max(0),
                    top: (box_rect.top - 2).max(0),
                    right: (box_rect.right + 4).min(w),
                    bottom: (box_rect.bottom + 6).min(h),
                };
                let _ = GdiFlush();
                let tip_buf = std::slice::from_raw_parts_mut(self.backbuf_ptr, total_px);
                let sw_u = (save_rect.right - save_rect.left).max(0) as usize;
                let sh_u = (save_rect.bottom - save_rect.top).max(0) as usize;
                if sw_u > 0 && sh_u > 0 {
                    self.tooltip_under_buf.clear();
                    self.tooltip_under_buf.reserve(sw_u * sh_u);
                    for py in save_rect.top..save_rect.bottom {
                        let off = (py as usize) * stride + save_rect.left as usize;
                        self.tooltip_under_buf
                            .extend_from_slice(&tip_buf[off..off + sw_u]);
                    }
                    self.tooltip_under_rect = Some(save_rect);
                }
                draw_tooltip_box_buf(
                    tip_buf,
                    w,
                    h,
                    box_rect,
                    self.scale_px(6) as f32,
                    COL_MENU_BG,
                    COL_MENU_BORDER,
                    border_w,
                );
                draw_text_line(
                    self.backbuf_dc,
                    self.fonts.small,
                    COL_TEXT_PRIMARY,
                    RECT {
                        left: box_rect.left + pad_x,
                        top: box_rect.top,
                        right: box_rect.right - pad_x,
                        bottom: box_rect.bottom,
                    },
                    tip_text,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
        }

        let _ = BitBlt(hdc, 0, 0, w, h, self.backbuf_dc, 0, 0, SRCCOPY);
        self.topbar_canvas = topbar;
    }

    unsafe fn render_topbar_into(
        &self,
        topbar: &mut Canvas,
        dst_pixels: &mut [u32],
        dst_dc: HDC,
        w: i32,
        top_h: i32,
    ) {
        let scale = (self.dpi as f32 / 96.0).max(1.0);
        let border_w = scale.round().max(1.0);

        topbar.reset(w, top_h, COL_BG);
        topbar.draw_hline(0, w, top_h - 1, COL_DIVIDER);

        let sep_col = COL_DIVIDER;
        let sep_y0 = self.scale_px(12);
        let sep_y1 = top_h - self.scale_px(12);
        topbar.draw_vline(self.toolbar.sep1_x, sep_y0, sep_y1, sep_col);
        topbar.draw_vline(self.toolbar.sep2_x, sep_y0, sep_y1, sep_col);
        if let Some(sx) = self.toolbar.sep_r1_x {
            topbar.draw_vline(sx, sep_y0, sep_y1, sep_col);
        }
        if let Some(sx) = self.toolbar.sep_r2_x {
            topbar.draw_vline(sx, sep_y0, sep_y1, sep_col);
        }

        // Unified subtle backing for the compact zoom control [−  100%  +]
        let zg = self.toolbar.zoom_group_rect;
        if zg.right > zg.left && zg.bottom > zg.top {
            topbar.draw_rounded_box(
                zg,
                self.scale_px(6) as f32,
                COL_CARD,
                Some((COL_CARD_BORDER, border_w)),
            );
        }

        let btn_radius = self.scale_px(5) as f32;
        let zoom_inner_radius = self.scale_px(4) as f32;
        let zoom_inset = self.scale_px(2);
        let hover_tint = COL_OVERLAY_LIGHT;
        let danger_tint = COL_DANGER_TINT;
        let icon_stroke = (1.3 * scale).max(1.05);

        let nav_enabled = self.can_navigate();
        let edit_enabled = self.current_is_editable();
        for &(r, hit) in &self.toolbar.buttons {
            let is_hov = self.hovered_btn == Some(hit);
            let is_prs = self.pressed_btn == Some(hit);
            let cx = (r.left + r.right) as f32 * 0.5;
            let cy = (r.top + r.bottom) as f32 * 0.5;

            match hit {
                ViewerHit::Prev | ViewerHit::Next => {
                    let icol = if !nav_enabled {
                        COL_TEXT_DIM
                    } else if is_prs {
                        topbar.draw_rounded_box_alpha(r, btn_radius, hover_tint, COL_PRESS_ALPHA);
                        COL_TEXT_PRIMARY
                    } else if is_hov {
                        topbar.draw_rounded_box_alpha(r, btn_radius, hover_tint, COL_HOVER_ALPHA);
                        COL_TEXT_PRIMARY
                    } else {
                        COL_TEXT_SECONDARY
                    };
                    let dir = if hit == ViewerHit::Prev { -1.0 } else { 1.0 };
                    let dy = 3.9 * scale;
                    let dx = 2.1 * scale;
                    topbar.draw_segment(
                        cx - dir * dx * 0.65,
                        cy - dy,
                        cx + dir * dx * 1.15,
                        cy,
                        icon_stroke,
                        icol,
                    );
                    topbar.draw_segment(
                        cx + dir * dx * 1.15,
                        cy,
                        cx - dir * dx * 0.65,
                        cy + dy,
                        icon_stroke,
                        icol,
                    );
                }
                ViewerHit::ZoomOut | ViewerHit::ZoomIn => {
                    let ir = RECT {
                        left: r.left + zoom_inset,
                        top: r.top + zoom_inset,
                        right: r.right - zoom_inset,
                        bottom: r.bottom - zoom_inset,
                    };
                    let icol = if is_prs {
                        topbar.draw_rounded_box_alpha(
                            ir,
                            zoom_inner_radius,
                            hover_tint,
                            COL_PRESS_ALPHA,
                        );
                        COL_TEXT_PRIMARY
                    } else if is_hov {
                        topbar.draw_rounded_box_alpha(
                            ir,
                            zoom_inner_radius,
                            hover_tint,
                            COL_HOVER_ALPHA,
                        );
                        COL_TEXT_PRIMARY
                    } else {
                        COL_TEXT_SECONDARY
                    };
                    let a = 3.9 * scale;
                    topbar.draw_segment(cx - a, cy, cx + a, cy, icon_stroke, icol);
                    if hit == ViewerHit::ZoomIn {
                        topbar.draw_segment(cx, cy - a, cx, cy + a, icon_stroke, icol);
                    }
                }
                ViewerHit::ZoomFit => {
                    let ir = RECT {
                        left: r.left + zoom_inset,
                        top: r.top + zoom_inset,
                        right: r.right - zoom_inset,
                        bottom: r.bottom - zoom_inset,
                    };
                    if is_prs {
                        topbar.draw_rounded_box_alpha(
                            ir,
                            zoom_inner_radius,
                            hover_tint,
                            COL_PRESS_ALPHA,
                        );
                    } else if is_hov {
                        topbar.draw_rounded_box_alpha(
                            ir,
                            zoom_inner_radius,
                            hover_tint,
                            COL_HOVER_ALPHA,
                        );
                    }
                }
                ViewerHit::RotateCw => {
                    let icol = draw_ghost_bg(
                        topbar,
                        r,
                        btn_radius,
                        false,
                        is_hov,
                        is_prs,
                        hover_tint,
                    );
                    draw_viewer_rotate_icon(topbar, cx, cy, scale, icol);
                }
                ViewerHit::Fullscreen => {
                    let icol = draw_ghost_bg(
                        topbar,
                        r,
                        btn_radius,
                        self.is_fullscreen,
                        is_hov,
                        is_prs,
                        hover_tint,
                    );
                    draw_viewer_fullscreen_icon(topbar, cx, cy, scale, self.is_fullscreen, icol);
                }
                ViewerHit::AnimToggle => {
                    let icol = draw_ghost_bg(
                        topbar,
                        r,
                        btn_radius,
                        self.anim_playing,
                        is_hov,
                        is_prs,
                        hover_tint,
                    );
                    draw_viewer_anim_icon(topbar, cx, cy, scale, self.anim_playing, icol);
                }
                ViewerHit::Edit => {
                    if edit_enabled {
                        let icol = if is_prs {
                            topbar.draw_rounded_box_alpha(
                                r,
                                btn_radius,
                                hover_tint,
                                COL_PRESS_ALPHA,
                            );
                            COL_ACCENT_HOVER
                        } else if is_hov {
                            topbar.draw_rounded_box_alpha(
                                r,
                                btn_radius,
                                hover_tint,
                                COL_HOVER_ALPHA,
                            );
                            COL_ACCENT_HOVER
                        } else {
                            COL_ACCENT
                        };
                        draw_icon_pencil(topbar, cx, cy, scale * 1.12, icol);
                    } else {
                        draw_icon_pencil(topbar, cx, cy, scale * 1.12, COL_TEXT_DIM);
                    }
                }
                ViewerHit::Info => {
                    let icol = draw_ghost_bg(
                        topbar,
                        r,
                        btn_radius,
                        self.show_metadata,
                        is_hov,
                        is_prs,
                        hover_tint,
                    );
                    draw_viewer_info_icon(topbar, cx, cy, scale, icol);
                }
                ViewerHit::Compare => {
                    let icol = draw_ghost_bg(
                        topbar,
                        r,
                        btn_radius,
                        self.compare.is_some(),
                        is_hov,
                        is_prs,
                        hover_tint,
                    );
                    draw_viewer_compare_icon(topbar, cx, cy, scale, icol);
                }
                ViewerHit::Convert => {
                    let icol = draw_ghost_bg(
                        topbar,
                        r,
                        btn_radius,
                        false,
                        is_hov,
                        is_prs,
                        hover_tint,
                    );
                    draw_viewer_convert_icon(topbar, cx, cy, scale, icol);
                }
                ViewerHit::Copy => {
                    let icol = draw_ghost_bg(
                        topbar,
                        r,
                        btn_radius,
                        false,
                        is_hov,
                        is_prs,
                        hover_tint,
                    );
                    draw_icon_copy(topbar, cx, cy, scale * 1.12, icol);
                }
                ViewerHit::Reveal => {
                    let icol = draw_ghost_bg(
                        topbar,
                        r,
                        btn_radius,
                        false,
                        is_hov,
                        is_prs,
                        hover_tint,
                    );
                    draw_icon_folder(topbar, cx, cy, scale * 1.08, icol);
                }
                ViewerHit::Delete => {
                    let icol = if is_prs {
                        topbar.draw_rounded_box_alpha(r, btn_radius, danger_tint, 0.26);
                        COL_TEXT_PRIMARY
                    } else if is_hov {
                        topbar.draw_rounded_box_alpha(r, btn_radius, danger_tint, 0.16);
                        COL_ERROR_TEXT
                    } else {
                        COL_TEXT_SECONDARY
                    };
                    draw_viewer_trash_icon(topbar, cx, cy, scale * 0.94, icol);
                }
            }
        }

        let topbar_px = (w as usize).saturating_mul(top_h as usize);
        if topbar.pixels.len() >= topbar_px && dst_pixels.len() >= topbar_px {
            dst_pixels[..topbar_px].copy_from_slice(&topbar.pixels[..topbar_px]);
        }

        let _ = GdiFlush();

        let counter_text = format!(
            "{} / {}",
            self.current_index.saturating_add(1),
            self.items.len().max(1)
        );
        draw_text_line(
            dst_dc,
            self.fonts.small,
            COL_TEXT_SECONDARY,
            self.toolbar.counter_rect,
            &counter_text,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        let zoom_pct = (self.zoom * 100.0).round() as i32;
        let zoom_label = format!("{}%", zoom_pct);

        for &(r, hit) in &self.toolbar.buttons {
            if hit == ViewerHit::ZoomFit {
                let is_hov = self.hovered_btn == Some(hit) || self.pressed_btn == Some(hit);
                draw_text_line(
                    dst_dc,
                    self.fonts.small,
                    if is_hov {
                        COL_TEXT_PRIMARY
                    } else {
                        COL_TEXT_SECONDARY
                    },
                    r,
                    &zoom_label,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
        }
    }

    unsafe fn render_statusbar_into(
        &self,
        dst_pixels: &mut [u32],
        dst_dc: HDC,
        buf_w: i32,
        buf_h: i32,
        sr: RECT,
    ) {
        if buf_w <= 0 || buf_h <= 0 || sr.bottom <= sr.top {
            return;
        }
        let stride = buf_w as usize;
        let st_y0 = sr.top.max(0).min(buf_h);
        let st_y1 = sr.bottom.max(st_y0).min(buf_h);
        let bar_bg = pack_colorref(COL_BG);
        for py in st_y0..st_y1 {
            let row = (py as usize) * stride;
            if row + stride <= dst_pixels.len() {
                dst_pixels[row..row + stride].fill(bar_bg);
            }
        }
        if sr.top >= 0 && sr.top < buf_h {
            let row = (sr.top as usize) * stride;
            if row + stride <= dst_pixels.len() {
                dst_pixels[row..row + stride].fill(pack_colorref(COL_DIVIDER));
            }
        }

        let _ = GdiFlush();

        let pad = self.scale_px(12);
        let ext_upper = self
            .current_path()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_uppercase())
            .unwrap_or_default();
        let size_str = format_file_size(self.current_file_bytes);
        let left_info = if ext_upper.is_empty() {
            format!("{} × {} · {}", self.orig_width, self.orig_height, size_str)
        } else {
            format!(
                "{} × {} · {} · {}",
                self.orig_width, self.orig_height, size_str, ext_upper
            )
        };
        let status_max_right = sr.right - pad;
        let left_x = sr.left + pad;
        let left_w = measure_text_width(dst_dc, self.fonts.small, &left_info);
        let left_right = (left_x + left_w + self.scale_px(4)).min(status_max_right);
        draw_text_line(
            dst_dc,
            self.fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: left_x,
                top: sr.top,
                right: left_right,
                bottom: sr.bottom,
            },
            &left_info,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let right_left = left_right + self.scale_px(18);
        let avail_right = status_max_right - right_left;
        if avail_right >= self.scale_px(48) {
            let mut right_owned = String::new();
            let (right_text, right_col): (&str, COLORREF) =
                if let Some((msg, is_err)) = &self.status_msg {
                    (
                        msg.as_str(),
                        if *is_err {
                            COL_ERROR_TEXT
                        } else {
                            COL_SUCCESS_TEXT
                        },
                    )
                } else if let Some(hov) = self.hovered_btn {
                    (self.tooltip_text_for(hov), COL_TEXT_SECONDARY)
                } else {
                    let parts: &[&str] = if self.compare.is_some() {
                        &["C шторка/рядом", "X обмен A↔B", "Ctrl+S экспорт", "Esc выход"]
                    } else if self.anim.is_some() {
                        &[
                            "←/→ листать",
                            "P пауза",
                            ",/. кадр",
                            "I инфо",
                            "F11 на весь экран",
                        ]
                    } else {
                        &[
                            "←/→ листать",
                            "1 масштаб 100%",
                            "C сравнить",
                            "Ctrl+S экспорт",
                            "F11 на весь экран",
                        ]
                    };
                    for count in (1..=parts.len()).rev() {
                        right_owned.clear();
                        for (i, part) in parts[..count].iter().enumerate() {
                            if i > 0 {
                                right_owned.push_str(" · ");
                            }
                            right_owned.push_str(part);
                        }
                        if measure_text_width(dst_dc, self.fonts.small, &right_owned) <= avail_right
                        {
                            break;
                        }
                        right_owned.clear();
                    }
                    (right_owned.as_str(), COL_TEXT_DIM)
                };

            if !right_text.is_empty() {
                draw_text_line(
                    dst_dc,
                    self.fonts.small,
                    right_col,
                    RECT {
                        left: right_left,
                        top: sr.top,
                        right: status_max_right,
                        bottom: sr.bottom,
                    },
                    right_text,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
        }
    }

    fn topbar_strip_hash(&self, w: i32, top_h: i32) -> u64 {
        let mut h = StripHasher::new();
        h.write_i32(w);
        h.write_i32(top_h);
        h.write_i32(self.dpi);
        h.write_u64(self.current_index as u64);
        h.write_u64(self.items.len() as u64);
        h.write_i32((self.zoom * 100.0).round() as i32);
        h.write_u64(hit_hash_id(self.hovered_btn));
        h.write_u64(hit_hash_id(self.pressed_btn));
        h.write_bool(self.is_fullscreen);
        h.write_bool(self.show_metadata);
        h.write_bool(self.compare.is_some());
        h.write_bool(self.anim.is_some());
        h.write_bool(self.anim_playing);
        h.write_bool(self.can_navigate());
        h.write_bool(self.current_is_editable());
        h.finish()
    }

    fn statusbar_strip_hash(&self, w: i32, sr_h: i32) -> u64 {
        let mut h = StripHasher::new();
        h.write_i32(w);
        h.write_i32(sr_h);
        h.write_i32(self.dpi);
        h.write_u64(self.orig_width as u64);
        h.write_u64(self.orig_height as u64);
        h.write_u64(self.current_file_bytes);
        if let Some(ext) = self
            .current_path()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
        {
            h.write_str(ext);
        }
        if let Some((ref msg, is_err)) = self.status_msg {
            h.write_bool(true);
            h.write_bool(is_err);
            h.write_str(msg);
        } else {
            h.write_bool(false);
        }
        if let Some(hov) = self.hovered_btn {
            h.write_u64(hit_hash_id(Some(hov)));
            h.write_str(self.tooltip_text_for(hov));
        } else {
            h.write_u64(0);
        }
        h.write_bool(self.compare.is_some());
        h.write_bool(self.anim.is_some());
        h.finish()
    }

    fn metadata_strip_hash(&self, mw: i32, mh: i32) -> u64 {
        let mut h = StripHasher::new();
        h.write_i32(mw);
        h.write_i32(mh);
        h.write_i32(self.dpi);
        h.write_u64(self.orig_width as u64);
        h.write_u64(self.orig_height as u64);
        h.write_u64(self.current_file_bytes);
        if let Some(name) = self
            .current_path()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
        {
            h.write_str(name);
        }
        if let Some(ref anim) = self.anim {
            h.write_bool(true);
            h.write_u64(self.anim_frame_idx as u64);
            h.write_u64(anim.frames.len() as u64);
            h.write_bool(self.anim_playing);
        } else {
            h.write_bool(false);
        }
        if let Some(ref meta) = self.metadata {
            h.write_bool(true);
            h.write_str(&meta.format_label);
            h.write_u64(meta.bit_depth.map_or(0, |b| b as u64 + 1));
            h.write_u64(match meta.has_alpha {
                None => 0,
                Some(false) => 1,
                Some(true) => 2,
            });
            h.write_str(meta.orientation_label());
            h.write_u64(meta.frame_count as u64);
            h.write_u64(meta.anim_duration_ms as u64);
            for opt in [
                &meta.camera_make,
                &meta.camera_model,
                &meta.date_taken,
                &meta.exposure,
                &meta.aperture,
                &meta.focal_length,
                &meta.software,
            ] {
                if let Some(ref v) = opt {
                    h.write_str(v);
                } else {
                    h.write_u64(0);
                }
            }
            h.write_u64(meta.iso.map_or(0, |v| v as u64 + 1));
        } else {
            h.write_bool(false);
        }
        h.finish()
    }
}

enum D2dPaintOutcome {
    Rendered,
    FallbackGdi,
    DisableD2dAndFallbackGdi,
}

struct StripHasher(u64);

impl StripHasher {
    #[inline]
    fn new() -> Self {
        Self(0xCBF2_9CE4_8422_2325)
    }

    #[inline]
    fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01B3);
        }
        self.0 ^= 0xFF;
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01B3);
    }

    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    fn write_i32(&mut self, v: i32) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    fn write_bool(&mut self, v: bool) {
        self.write_bytes(&[v as u8]);
    }

    #[inline]
    fn write_str(&mut self, s: &str) {
        self.write_bytes(s.as_bytes());
    }

    #[inline]
    fn finish(self) -> u64 {
        self.0
    }
}

#[inline]
fn hit_hash_id(hit: Option<ViewerHit>) -> u64 {
    match hit {
        None => 0,
        Some(ViewerHit::Prev) => 1,
        Some(ViewerHit::Next) => 2,
        Some(ViewerHit::ZoomOut) => 3,
        Some(ViewerHit::ZoomFit) => 4,
        Some(ViewerHit::ZoomIn) => 5,
        Some(ViewerHit::RotateCw) => 6,
        Some(ViewerHit::Fullscreen) => 7,
        Some(ViewerHit::AnimToggle) => 8,
        Some(ViewerHit::Edit) => 9,
        Some(ViewerHit::Info) => 10,
        Some(ViewerHit::Compare) => 11,
        Some(ViewerHit::Convert) => 12,
        Some(ViewerHit::Copy) => 13,
        Some(ViewerHit::Reveal) => 14,
        Some(ViewerHit::Delete) => 15,
    }
}

/// Selects the active `PixelSurface`, GPU cache slot (`0..=6`), and Direct2D interpolation mode
/// (`NEAREST` vs `LINEAR`) matching `blit_scaled_viewport`'s mipmap and magnification rules.
fn select_d2d_surface<'a>(
    proxy: &'a PixelSurface,
    full_res: Option<&'a PixelSurface>,
    full_mips: &'a ViewerMips,
    proxy_is_native: bool,
    mips: &'a ViewerMips,
    dst_rect: RECT,
    rot_quarters: u8,
    is_anim: bool,
    is_b: bool,
) -> (&'a PixelSurface, u8, u32) {
    let raw_w = (dst_rect.right - dst_rect.left).max(1);
    let raw_h = (dst_rect.bottom - dst_rect.top).max(1);
    let (dst_w, dst_h) = if (rot_quarters & 1) == 1 {
        (raw_h, raw_w)
    } else {
        (raw_w, raw_h)
    };

    if is_anim {
        let interp = if dst_w < proxy.width as i32 || dst_h < proxy.height as i32 {
            D2D1_INTERP_LINEAR
        } else {
            D2D1_INTERP_NEAREST
        };
        return (proxy, 2, interp);
    }

    let (src, src_is_full, slot_id) = match full_res {
        Some(full)
            if full.is_valid() && (dst_w > proxy.width as i32 || dst_h > proxy.height as i32) =>
        {
            (full, true, if is_b { 4 } else { 1 })
        }
        _ => (proxy, proxy_is_native, if is_b { 3 } else { 0 }),
    };

    if dst_w == src.width as i32 && dst_h == src.height as i32 {
        return (src, slot_id, D2D1_INTERP_NEAREST);
    }

    let downscaling = dst_w < src.width as i32 || dst_h < src.height as i32;
    if downscaling {
        if src_is_full && (dst_w > proxy.width as i32 || dst_h > proxy.height as i32) {
            if let Some(lvl) = full_mips
                .levels
                .iter()
                .rev()
                .find(|lvl| lvl.width as i32 >= dst_w && lvl.height as i32 >= dst_h)
            {
                let interp = if dst_w == lvl.width as i32 && dst_h == lvl.height as i32 {
                    D2D1_INTERP_NEAREST
                } else {
                    D2D1_INTERP_LINEAR
                };
                return (lvl, if is_b { 6 } else { 5 }, interp);
            }
        }
        let chosen_mip =
            if !src_is_full || (dst_w <= proxy.width as i32 && dst_h <= proxy.height as i32) {
                mips.levels
                    .iter()
                    .rev()
                    .find(|lvl| lvl.width as i32 >= dst_w && lvl.height as i32 >= dst_h)
            } else {
                None
            };
        let active = chosen_mip.unwrap_or(src);
        let mip_slot = if chosen_mip.is_some() {
            if is_b { 3 } else { 0 }
        } else {
            slot_id
        };
        let interp = if dst_w == active.width as i32 && dst_h == active.height as i32 {
            D2D1_INTERP_NEAREST
        } else {
            D2D1_INTERP_LINEAR
        };
        (active, mip_slot, interp)
    } else if !src_is_full {
        (src, slot_id, D2D1_INTERP_LINEAR)
    } else {
        (src, slot_id, D2D1_INTERP_NEAREST)
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn prepare_badge_strip(
    strip: &mut GdiD2dStrip,
    target: Option<&super::d2d::D2dHwndTarget>,
    ref_dc: HDC,
    font: windows::Win32::Graphics::Gdi::HFONT,
    dpi: i32,
    rect: RECT,
    text: &str,
    text_col: COLORREF,
) -> Result<(), i32> {
    let bw = rect.right - rect.left;
    let bh = rect.bottom - rect.top;
    if bw <= 0 || bh <= 0 {
        return Ok(());
    }
    let mut h = StripHasher::new();
    h.write_i32(bw);
    h.write_i32(bh);
    h.write_i32(dpi);
    h.write_str(text);
    h.write_u64(text_col.0 as u64);
    let hash = h.finish();
    if strip.matches_cache(bw, bh, hash) {
        return Ok(());
    }
    if !strip.ensure_dib(ref_dc, bw, bh) {
        return Err(-1);
    }
    let strip_dc = strip.dc();
    {
        let pixels = strip.pixels_mut();
        pixels.fill(pack_colorref(COL_BG));
    }
    let _ = GdiFlush();
    draw_text_line(
        strip_dc,
        font,
        text_col,
        RECT {
            left: 0,
            top: 0,
            right: bw,
            bottom: bh,
        },
        text,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let t = target.ok_or(-1)?;
    strip.upload(t, hash)
}

unsafe fn draw_split_divider_d2d(
    d2d: &ViewerD2dRenderer,
    split_x: i32,
    clip: RECT,
    dpi: i32,
    dragging: bool,
) {
    let scale = (dpi as f32 / 96.0).max(1.0);
    let line_col = if dragging {
        COL_ACCENT_HOVER
    } else {
        COL_TEXT_PRIMARY
    };
    d2d.set_aa(D2D1_AA_ALIASED);
    d2d.fill_rect(
        RECT {
            left: split_x - 1,
            top: clip.top,
            right: split_x,
            bottom: clip.bottom,
        },
        COL_CANVAS_BG,
        1.0,
    );
    d2d.fill_rect(
        RECT {
            left: split_x,
            top: clip.top,
            right: split_x + 1,
            bottom: clip.bottom,
        },
        line_col,
        1.0,
    );
    d2d.fill_rect(
        RECT {
            left: split_x + 1,
            top: clip.top,
            right: split_x + 2,
            bottom: clip.bottom,
        },
        COL_CANVAS_BG,
        1.0,
    );

    let cx = split_x as f32 + 0.5;
    let cy = ((clip.top + clip.bottom) / 2) as f32 + 0.5;
    let r_out = s(13, dpi).max(10) as f32;
    let stroke = s(2, dpi).max(2) as f32;
    let r_mid = (r_out - stroke * 0.5).max(1.0);
    let ring_col = if dragging {
        COL_ACCENT
    } else {
        COL_TEXT_SECONDARY
    };

    d2d.set_aa(D2D1_AA_PER_PRIMITIVE);
    d2d.fill_ellipse(cx, cy, r_mid, r_mid, COL_BG);
    d2d.draw_ellipse(cx, cy, r_mid, r_mid, ring_col, stroke);

    let off = s(5, dpi).max(4) as f32;
    let hs = s(3, dpi).max(2) as f32;
    let aw = (1.3 * scale).max(1.1);
    d2d.draw_line_f(cx - off + hs, cy - hs, cx - off, cy, COL_TEXT_PRIMARY, aw);
    d2d.draw_line_f(cx - off, cy, cx - off + hs, cy + hs, COL_TEXT_PRIMARY, aw);
    d2d.draw_line_f(cx + off - hs, cy - hs, cx + off, cy, COL_TEXT_PRIMARY, aw);
    d2d.draw_line_f(cx + off, cy, cx + off - hs, cy + hs, COL_TEXT_PRIMARY, aw);
}

fn draw_ghost_bg(
    canvas: &mut Canvas,
    rect: RECT,
    radius: f32,
    active: bool,
    hovered: bool,
    pressed: bool,
    hover_tint: COLORREF,
) -> COLORREF {
    if active {
        let alpha = if pressed {
            0.28
        } else if hovered {
            0.22
        } else {
            0.16
        };
        canvas.draw_rounded_box_alpha(rect, radius, COL_ACCENT, alpha);
        COL_ACCENT_HOVER
    } else if pressed {
        canvas.draw_rounded_box_alpha(rect, radius, hover_tint, COL_PRESS_ALPHA);
        COL_TEXT_PRIMARY
    } else if hovered {
        canvas.draw_rounded_box_alpha(rect, radius, hover_tint, COL_HOVER_ALPHA);
        COL_TEXT_PRIMARY
    } else {
        COL_TEXT_SECONDARY
    }
}

fn draw_viewer_info_icon(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let t = (1.3 * scale).max(1.05);
    let r = 5.0 * scale;
    canvas.draw_circle_ring(cx, cy, r, t, col);
    canvas.draw_circle(cx, cy - 2.1 * scale, (0.85 * scale).max(0.75), col);
    canvas.draw_segment(cx, cy - 0.35 * scale, cx, cy + 2.6 * scale, t, col);
}

#[allow(clippy::too_many_arguments)]
fn draw_tooltip_box_buf(
    buf: &mut [u32],
    buf_w: i32,
    buf_h: i32,
    rect: RECT,
    radius: f32,
    fill: COLORREF,
    border: COLORREF,
    border_w: f32,
) {
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 || buf_w <= 0 || buf_h <= 0 {
        return;
    }
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let hx = w as f32 * 0.5;
    let hy = h as f32 * 0.5;
    let r = radius.min(hx).min(hy).max(0.0);
    let bw = border_w.max(0.5);
    let ihx = (hx - bw).max(0.0);
    let ihy = (hy - bw).max(0.0);
    let ir = (r - bw).max(0.0);
    let stride = buf_w as usize;

    let fill_rgb = (
        (fill.0 & 0xFF) as f32,
        ((fill.0 >> 8) & 0xFF) as f32,
        ((fill.0 >> 16) & 0xFF) as f32,
    );
    let brd_rgb = (
        (border.0 & 0xFF) as f32,
        ((border.0 >> 8) & 0xFF) as f32,
        ((border.0 >> 16) & 0xFF) as f32,
    );

    let sd_rbox = |px: f32, py: f32, b_hx: f32, b_hy: f32, b_r: f32| -> f32 {
        let qx = px.abs() - b_hx + b_r;
        let qy = py.abs() - b_hy + b_r;
        let ox = qx.max(0.0);
        let oy = qy.max(0.0);
        (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - b_r
    };
    let blend = |dst: u32, sr: f32, sg: f32, sb: f32, a: f32| -> u32 {
        let inv = 1.0 - a;
        let dr = ((dst >> 16) & 0xFF) as f32;
        let dg = ((dst >> 8) & 0xFF) as f32;
        let db = (dst & 0xFF) as f32;
        let rr = (dr * inv + sr * a).round().clamp(0.0, 255.0) as u32;
        let gg = (dg * inv + sg * a).round().clamp(0.0, 255.0) as u32;
        let bb = (db * inv + sb * a).round().clamp(0.0, 255.0) as u32;
        0xFF00_0000 | (rr << 16) | (gg << 8) | bb
    };

    let sh_spread = 3.0_f32;
    let sh_off_y = 2.0_f32;
    let sx0 = (rect.left - 4).max(0);
    let sy0 = (rect.top - 2).max(0);
    let sx1 = (rect.right + 4).min(buf_w);
    let sy1 = (rect.bottom + 6).min(buf_h);
    for y in sy0..sy1 {
        let py = (y as f32 + 0.5) - (cy + sh_off_y);
        let row = (y as usize) * stride;
        for x in sx0..sx1 {
            let px = (x as f32 + 0.5) - cx;
            let d = sd_rbox(px, py, hx, hy, r);
            if d < sh_spread {
                let sa = ((1.0 - (d / sh_spread).max(0.0)) * 0.28).clamp(0.0, 0.28);
                if sa > 0.005 {
                    buf[row + x as usize] = blend(buf[row + x as usize], 0.0, 0.0, 0.0, sa);
                }
            }
        }
    }

    let x0 = (rect.left - 1).max(0);
    let y0 = (rect.top - 1).max(0);
    let x1 = (rect.right + 1).min(buf_w);
    let y1 = (rect.bottom + 1).min(buf_h);
    for y in y0..y1 {
        let py = (y as f32 + 0.5) - cy;
        let row = (y as usize) * stride;
        for x in x0..x1 {
            let px = (x as f32 + 0.5) - cx;
            let outer_cov = (0.5 - sd_rbox(px, py, hx, hy, r)).clamp(0.0, 1.0);
            if outer_cov <= 0.0 {
                continue;
            }
            let inner_cov = (0.5 - sd_rbox(px, py, ihx, ihy, ir)).clamp(0.0, 1.0);
            let idx = row + x as usize;
            let mut dst = blend(buf[idx], brd_rgb.0, brd_rgb.1, brd_rgb.2, outer_cov);
            if inner_cov > 0.0 {
                dst = blend(dst, fill_rgb.0, fill_rgb.1, fill_rgb.2, inner_cov);
            }
            buf[idx] = dst;
        }
    }
}

fn draw_viewer_compare_icon(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let t = (1.3 * scale).max(1.05);
    let hw = 5.0 * scale;
    let hh = 4.2 * scale;
    // Outer frame
    canvas.draw_segment(cx - hw, cy - hh, cx + hw, cy - hh, t, col);
    canvas.draw_segment(cx - hw, cy + hh, cx + hw, cy + hh, t, col);
    canvas.draw_segment(cx - hw, cy - hh, cx - hw, cy + hh, t, col);
    canvas.draw_segment(cx + hw, cy - hh, cx + hw, cy + hh, t, col);
    // Vertical split curtain bar extending slightly above/below
    canvas.draw_segment(cx, cy - hh - 1.3 * scale, cx, cy + hh + 1.3 * scale, t, col);
}

fn draw_viewer_convert_icon(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let t = (1.3 * scale).max(1.05);
    let hw = 4.7 * scale;
    let top_y = cy - 2.3 * scale;
    let bot_y = cy + 2.3 * scale;
    let barb = 2.2 * scale;
    // Top right arrow (→)
    canvas.draw_segment(cx - hw, top_y, cx + hw, top_y, t, col);
    canvas.draw_segment(cx + hw, top_y, cx + hw - barb, top_y - barb, t, col);
    canvas.draw_segment(cx + hw, top_y, cx + hw - barb, top_y + barb, t, col);
    // Bottom left arrow (←)
    canvas.draw_segment(cx - hw, bot_y, cx + hw, bot_y, t, col);
    canvas.draw_segment(cx - hw, bot_y, cx - hw + barb, bot_y - barb, t, col);
    canvas.draw_segment(cx - hw, bot_y, cx - hw + barb, bot_y + barb, t, col);
}

fn fill_translucent_badge(buf: &mut [u32], buf_w: i32, buf_h: i32, rect: RECT, accent: COLORREF) {
    let l = rect.left.max(0);
    let r = rect.right.min(buf_w);
    let t = rect.top.max(0);
    let b = rect.bottom.min(buf_h);
    if l >= r || t >= b {
        return;
    }
    let stride = buf_w as usize;
    let (bg_r, bg_g, bg_b) = colorref_rgb_u32(COL_BG);
    let alpha = 220u32;
    let inv = 255u32 - alpha;
    for py in t..b {
        let row = (py as usize) * stride;
        for px in l..r {
            let off = row + px as usize;
            let dst = buf[off];
            let cr = div255_round(bg_r * alpha + ((dst >> 16) & 0xFF) * inv);
            let cg = div255_round(bg_g * alpha + ((dst >> 8) & 0xFF) * inv);
            let cb = div255_round(bg_b * alpha + (dst & 0xFF) * inv);
            buf[off] = 0xFF00_0000 | (cr << 16) | (cg << 8) | cb;
        }
    }
    let border_col = pack_colorref(COL_MENU_BORDER);
    let lu = l as usize;
    let ru = r as usize;
    buf[(t as usize) * stride + lu..(t as usize) * stride + ru].fill(border_col);
    buf[((b - 1) as usize) * stride + lu..((b - 1) as usize) * stride + ru].fill(border_col);
    let ac = pack_colorref(accent);
    for py in t..b {
        let row = (py as usize) * stride;
        buf[row + lu] = ac;
        if lu + 1 < ru {
            buf[row + lu + 1] = ac;
        }
        buf[row + ru - 1] = border_col;
    }
}

fn draw_split_divider_buf(
    buf: &mut [u32],
    buf_w: i32,
    buf_h: i32,
    split_x: i32,
    clip: RECT,
    dpi: i32,
    dragging: bool,
) {
    let stride = buf_w as usize;
    let line_col = pack_colorref(if dragging {
        COL_ACCENT_HOVER
    } else {
        COL_TEXT_PRIMARY
    });
    let shadow_col = pack_colorref(COL_CANVAS_BG);
    for py in clip.top.max(0)..clip.bottom.min(buf_h) {
        let row = (py as usize) * stride;
        if split_x - 1 >= 0 && split_x - 1 < buf_w {
            buf[row + (split_x - 1) as usize] = shadow_col;
        }
        if split_x >= 0 && split_x < buf_w {
            buf[row + split_x as usize] = line_col;
        }
        if split_x + 1 >= 0 && split_x + 1 < buf_w {
            buf[row + (split_x + 1) as usize] = shadow_col;
        }
    }

    // Center drag handle pill
    let cy = (clip.top + clip.bottom) / 2;
    let r_out = s(13, dpi).max(10);
    let r_in = r_out - s(2, dpi).max(2);
    let fill = pack_colorref(COL_BG);
    let ring = pack_colorref(if dragging {
        COL_ACCENT
    } else {
        COL_TEXT_SECONDARY
    });
    for py in (cy - r_out).max(clip.top).max(0)..=(cy + r_out).min(clip.bottom - 1).min(buf_h - 1) {
        let dy = py - cy;
        let row = (py as usize) * stride;
        for px in (split_x - r_out).max(clip.left).max(0)..=(split_x + r_out).min(clip.right - 1).min(buf_w - 1) {
            let dx = px - split_x;
            let d2 = dx * dx + dy * dy;
            if d2 <= r_in * r_in {
                buf[row + px as usize] = fill;
            } else if d2 <= r_out * r_out {
                buf[row + px as usize] = ring;
            }
        }
    }
    // Small left/right arrows inside handle
    let arrow_col = pack_colorref(COL_TEXT_PRIMARY);
    let off = s(5, dpi).max(4);
    let hs = s(3, dpi).max(2);
    for d in 0..=hs {
        let lx = split_x - off + d;
        let rx = split_x + off - d;
        for &ay in &[cy - d, cy + d] {
            if ay >= 0 && ay < buf_h {
                if lx >= 0 && lx < buf_w {
                    buf[(ay as usize) * stride + lx as usize] = arrow_col;
                }
                if rx >= 0 && rx < buf_w {
                    buf[(ay as usize) * stride + rx as usize] = arrow_col;
                }
            }
        }
    }
}

fn draw_viewer_anim_icon(
    canvas: &mut Canvas,
    cx: f32,
    cy: f32,
    scale: f32,
    playing: bool,
    col: COLORREF,
) {
    if playing {
        // Pause bars
        let off = 2.4 * scale;
        let hh = 4.2 * scale;
        let t = (1.6 * scale).max(1.2);
        canvas.draw_segment(cx - off, cy - hh, cx - off, cy + hh, t, col);
        canvas.draw_segment(cx + off, cy - hh, cx + off, cy + hh, t, col);
    } else {
        // Crisp play triangle outline
        let x0 = cx - 2.9 * scale;
        let x1 = cx + 3.9 * scale;
        let hh = 4.3 * scale;
        let t = (1.3 * scale).max(1.05);
        canvas.draw_segment(x0, cy - hh, x0, cy + hh, t, col);
        canvas.draw_segment(x0, cy - hh, x1, cy, t, col);
        canvas.draw_segment(x0, cy + hh, x1, cy, t, col);
    }
}

unsafe fn draw_metadata_drawer_text(st: &ViewerState, dc: HDC, pr: RECT) {
    let pad = st.scale_px(12);
    let row_h = st.scale_px(20);
    let label_w = st.scale_px(94);
    let mut y = pr.top + st.scale_px(12);
    let right = pr.right - pad;
    let left = pr.left + pad;
    if right <= left + 40 {
        return;
    }

    draw_text_line(
        dc,
        st.fonts.small,
        COL_TEXT_PRIMARY,
        RECT {
            left,
            top: y,
            right,
            bottom: y + row_h,
        },
        "Сведения о файле",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    y += row_h + st.scale_px(6);

    let push_row = |y: &mut i32, label: &str, value: &str| {
        if *y + row_h > pr.bottom - st.scale_px(8) {
            return;
        }
        draw_text_line(
            dc,
            st.fonts.small,
            COL_TEXT_DIM,
            RECT {
                left,
                top: *y,
                right: (left + label_w).min(right),
                bottom: *y + row_h,
            },
            label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        draw_text_line(
            dc,
            st.fonts.small,
            COL_TEXT_PRIMARY,
            RECT {
                left: (left + label_w + st.scale_px(4)).min(right),
                top: *y,
                right,
                bottom: *y + row_h,
            },
            value,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        *y += row_h;
    };

    let file_name = st
        .current_path()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("—");
    push_row(&mut y, "Файл", file_name);

    let dims_str = format!("{} × {} px", st.orig_width, st.orig_height);
    push_row(&mut y, "Размер", &dims_str);
    let mp = (st.orig_width as f64 * st.orig_height as f64) / 1_000_000.0;
    if mp >= 0.01 {
        let mp_str = format!("{mp:.2} МП");
        push_row(&mut y, "Мегапиксели", &mp_str);
    }
    let size_str = format_file_size(st.current_file_bytes);
    push_row(&mut y, "На диске", &size_str);

    if let Some(ref meta) = st.metadata {
        push_row(&mut y, "Формат", &meta.format_label);
        if let Some(bits) = meta.bit_depth {
            let b_str = format!("{bits} бит/канал");
            push_row(&mut y, "Глубина", &b_str);
        }
        if let Some(alpha) = meta.has_alpha {
            push_row(&mut y, "Альфа-канал", if alpha { "Есть" } else { "Нет" });
        }
        push_row(&mut y, "EXIF ориент.", meta.orientation_label());

        if let Some(ref anim) = st.anim {
            let anim_str = format!(
                "{} / {} ({})",
                st.anim_frame_idx + 1,
                anim.frames.len(),
                if st.anim_playing { "идёт" } else { "пауза" }
            );
            push_row(&mut y, "Анимация", &anim_str);
        } else if meta.frame_count > 1 {
            let anim_str = if meta.anim_duration_ms > 0 {
                format!(
                    "{} кадров • {:.1} с",
                    meta.frame_count,
                    meta.anim_duration_ms as f64 / 1000.0
                )
            } else {
                format!("{} кадров", meta.frame_count)
            };
            push_row(&mut y, "Анимация", &anim_str);
        }

        let has_exif = meta.camera_make.is_some()
            || meta.camera_model.is_some()
            || meta.date_taken.is_some()
            || meta.exposure.is_some()
            || meta.aperture.is_some()
            || meta.iso.is_some()
            || meta.focal_length.is_some()
            || meta.software.is_some();
        if has_exif {
            y += st.scale_px(8);
            if y + row_h <= pr.bottom - st.scale_px(8) {
                draw_text_line(
                    dc,
                    st.fonts.small,
                    COL_ACCENT,
                    RECT {
                        left,
                        top: y,
                        right,
                        bottom: y + row_h,
                    },
                    "EXIF / Камера",
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                y += row_h + st.scale_px(2);
            }
            if let Some(ref v) = meta.camera_make {
                push_row(&mut y, "Производ.", v);
            }
            if let Some(ref v) = meta.camera_model {
                push_row(&mut y, "Модель", v);
            }
            if let Some(ref v) = meta.date_taken {
                push_row(&mut y, "Дата съёмки", v);
            }
            if let Some(ref v) = meta.exposure {
                push_row(&mut y, "Выдержка", v);
            }
            if let Some(ref v) = meta.aperture {
                push_row(&mut y, "Диафрагма", v);
            }
            if let Some(v) = meta.iso {
                let iso_s = format!("ISO {v}");
                push_row(&mut y, "ISO", &iso_s);
            }
            if let Some(ref v) = meta.focal_length {
                push_row(&mut y, "Фокусное", v);
            }
            if let Some(ref v) = meta.software {
                push_row(&mut y, "ПО", v);
            }
        }
    }
}

fn draw_viewer_trash_icon(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let t = (1.3 * scale).max(1.05);
    let w = 4.5 * scale;
    let h = 5.0 * scale;
    canvas.draw_segment(
        cx - w - 1.1 * scale,
        cy - h * 0.65,
        cx + w + 1.1 * scale,
        cy - h * 0.65,
        t,
        col,
    );
    canvas.draw_segment(
        cx - w * 0.42,
        cy - h * 1.0,
        cx + w * 0.42,
        cy - h * 1.0,
        t,
        col,
    );
    canvas.draw_segment(
        cx - w * 0.85,
        cy - h * 0.45,
        cx - w * 0.65,
        cy + h,
        t,
        col,
    );
    canvas.draw_segment(
        cx + w * 0.85,
        cy - h * 0.45,
        cx + w * 0.65,
        cy + h,
        t,
        col,
    );
    canvas.draw_segment(cx - w * 0.65, cy + h, cx + w * 0.65, cy + h, t, col);
    canvas.draw_segment(
        cx - w * 0.25,
        cy - h * 0.2,
        cx - w * 0.2,
        cy + h * 0.72,
        (1.05 * scale).max(0.95),
        col,
    );
    canvas.draw_segment(
        cx + w * 0.25,
        cy - h * 0.2,
        cx + w * 0.2,
        cy + h * 0.72,
        (1.05 * scale).max(0.95),
        col,
    );
}

fn draw_viewer_rotate_icon(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let t = (1.3 * scale).max(1.05);
    let r = 4.6 * scale;
    let arc_cy = cy + 0.3 * scale;
    // Exact SDF circular arc from +38° (bottom-right) sweeping 292° clockwise to 330° (top-right).
    let start_rad = 38.0_f32.to_radians();
    let sweep_rad = 292.0_f32.to_radians();
    canvas.draw_arc(cx, arc_cy, r, start_rad, sweep_rad, t, col);

    // Crisp pixel-aligned 90° clockwise arrowhead right at the 330° arc endpoint.
    let end_rad = start_rad + sweep_rad;
    let ax = cx + end_rad.cos() * r;
    let ay = arc_cy + end_rad.sin() * r;
    let barb = 2.75 * scale;
    canvas.draw_segment(ax, ay, ax - barb, ay, t, col);
    canvas.draw_segment(ax, ay, ax, ay - barb, t, col);
}

fn draw_viewer_fullscreen_icon(
    canvas: &mut Canvas,
    cx: f32,
    cy: f32,
    scale: f32,
    active: bool,
    col: COLORREF,
) {
    let t = (1.3 * scale).max(1.05);
    let r = 4.5 * scale;
    let arm = 2.5 * scale;
    if !active {
        // Outward corner brackets
        for &(sx, sy) in &[(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let x = cx + sx * r;
            let y = cy + sy * r;
            canvas.draw_segment(x, y, x - sx * arm, y, t, col);
            canvas.draw_segment(x, y, x, y - sy * arm, t, col);
        }
    } else {
        // Inward exit-fullscreen brackets
        let ir = 2.0 * scale;
        for &(sx, sy) in &[(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let x = cx + sx * ir;
            let y = cy + sy * ir;
            canvas.draw_segment(x, y, x + sx * arm, y, t, col);
            canvas.draw_segment(x, y, x, y + sy * arm, t, col);
        }
    }
}

#[inline(always)]
const fn pack_colorref(c: COLORREF) -> u32 {
    let v = c.0;
    0xFF00_0000 | ((v & 0xFF) << 16) | (v & 0xFF00) | ((v >> 16) & 0xFF)
}

#[inline(always)]
const fn colorref_rgb_u32(c: COLORREF) -> (u32, u32, u32) {
    let v = c.0;
    (v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0xFF)
}

fn draw_clipped_frame_buf(
    buf: &mut [u32],
    buf_w: i32,
    buf_h: i32,
    frame_rect: RECT,
    clip: RECT,
    col: COLORREF,
) {
    let l = frame_rect.left.max(clip.left).max(0);
    let r = frame_rect.right.min(clip.right).min(buf_w);
    let t = frame_rect.top.max(clip.top).max(0);
    let b = frame_rect.bottom.min(clip.bottom).min(buf_h);
    if l >= r || t >= b {
        return;
    }
    let packed = pack_colorref(col);
    let stride = buf_w as usize;
    let lu = l as usize;
    let ru = r as usize;
    if frame_rect.top >= clip.top && frame_rect.top < clip.bottom && frame_rect.top >= 0 && frame_rect.top < buf_h {
        let row = (frame_rect.top as usize) * stride;
        buf[row + lu..row + ru].fill(packed);
    }
    let bot_y = frame_rect.bottom - 1;
    if bot_y >= clip.top && bot_y < clip.bottom && bot_y >= 0 && bot_y < buf_h {
        let row = (bot_y as usize) * stride;
        buf[row + lu..row + ru].fill(packed);
    }
    if frame_rect.left >= clip.left && frame_rect.left < clip.right && frame_rect.left >= 0 && frame_rect.left < buf_w {
        let lx = frame_rect.left as usize;
        for py in t..b {
            buf[(py as usize) * stride + lx] = packed;
        }
    }
    let right_x = frame_rect.right - 1;
    if right_x >= clip.left && right_x < clip.right && right_x >= 0 && right_x < buf_w {
        let rx = right_x as usize;
        for py in t..b {
            buf[(py as usize) * stride + rx] = packed;
        }
    }
}

#[inline(always)]
const fn div255_round(x: u32) -> u32 {
    let t = x + 128;
    (t + (t >> 8)) >> 8
}

#[inline(always)]
fn bg_pixel_rgb_parity(checkerboard: bool, parity_zero: bool) -> (u32, u32, u32) {
    if !checkerboard {
        colorref_rgb_u32(COL_CANVAS_BG)
    } else if parity_zero {
        colorref_rgb_u32(COL_CHECKER_A)
    } else {
        colorref_rgb_u32(COL_CHECKER_B)
    }
}

#[inline(always)]
fn read_bgr24_px(row: &[u8], sx: usize) -> u32 {
    let off = sx * 3;
    0xFF00_0000
        | ((row[off + 2] as u32) << 16)
        | ((row[off + 1] as u32) << 8)
        | (row[off] as u32)
}

#[inline(always)]
fn read_bgra32_px(row: &[u8], sx: usize) -> u32 {
    let off = sx * 4;
    u32::from_le_bytes([row[off], row[off + 1], row[off + 2], row[off + 3]])
}

#[inline(always)]
fn composite_or_opaque_parity(
    r: u32,
    g: u32,
    b: u32,
    a: u32,
    checkerboard: bool,
    parity_zero: bool,
) -> u32 {
    if a >= 255 {
        0xFF00_0000 | (r << 16) | (g << 8) | b
    } else {
        let (bg_r, bg_g, bg_b) = bg_pixel_rgb_parity(checkerboard, parity_zero);
        if a == 0 {
            0xFF00_0000 | (bg_r << 16) | (bg_g << 8) | bg_b
        } else {
            let inv = 255 - a;
            let cr = div255_round(r * a + bg_r * inv);
            let cg = div255_round(g * a + bg_g * inv);
            let cb = div255_round(b * a + bg_b * inv);
            0xFF00_0000 | (cr << 16) | (cg << 8) | cb
        }
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn bilinear_blend_u32(
    p00: u32,
    p10: u32,
    p01: u32,
    p11: u32,
    wx: u32,
    wy: u32,
    has_alpha: bool,
    checkerboard: bool,
    parity_zero: bool,
) -> u32 {
    let inv_wx = 256 - wx;
    let inv_wy = 256 - wy;
    let w00 = inv_wx * inv_wy;
    let w10 = wx * inv_wy;
    let w01 = inv_wx * wy;
    let w11 = wx * wy;

    if has_alpha {
        let a0 = (p00 >> 24) & 0xFF;
        let a1 = (p10 >> 24) & 0xFF;
        let a2 = (p01 >> 24) & 0xFF;
        let a3 = (p11 >> 24) & 0xFF;
        if (a0 & a1 & a2 & a3) != 255 {
            let wa00 = (w00 * (a0 + (a0 >> 7))) >> 8;
            let wa10 = (w10 * (a1 + (a1 >> 7))) >> 8;
            let wa01 = (w01 * (a2 + (a2 >> 7))) >> 8;
            let wa11 = (w11 * (a3 + (a3 >> 7))) >> 8;
            let sum_wa = (wa00 + wa10 + wa01 + wa11).min(65_536);
            let (bg_r, bg_g, bg_b) = bg_pixel_rgb_parity(checkerboard, parity_zero);
            if sum_wa == 0 {
                return 0xFF00_0000 | (bg_r << 16) | (bg_g << 8) | bg_b;
            }
            let inv_wa = 65_536 - sum_wa;
            let cr = ((((p00 >> 16) & 0xFF) * wa00
                + ((p10 >> 16) & 0xFF) * wa10
                + ((p01 >> 16) & 0xFF) * wa01
                + ((p11 >> 16) & 0xFF) * wa11
                + bg_r * inv_wa
                + 32_768)
                >> 16)
                .min(255);
            let cg = ((((p00 >> 8) & 0xFF) * wa00
                + ((p10 >> 8) & 0xFF) * wa10
                + ((p01 >> 8) & 0xFF) * wa01
                + ((p11 >> 8) & 0xFF) * wa11
                + bg_g * inv_wa
                + 32_768)
                >> 16)
                .min(255);
            let cb = (((p00 & 0xFF) * wa00
                + (p10 & 0xFF) * wa10
                + (p01 & 0xFF) * wa01
                + (p11 & 0xFF) * wa11
                + bg_b * inv_wa
                + 32_768)
                >> 16)
                .min(255);
            return 0xFF00_0000 | (cr << 16) | (cg << 8) | cb;
        }
    }

    let r = ((((p00 >> 16) & 0xFF) * w00
        + ((p10 >> 16) & 0xFF) * w10
        + ((p01 >> 16) & 0xFF) * w01
        + ((p11 >> 16) & 0xFF) * w11
        + 32_768)
        >> 16)
        .min(255);
    let g = ((((p00 >> 8) & 0xFF) * w00
        + ((p10 >> 8) & 0xFF) * w10
        + ((p01 >> 8) & 0xFF) * w01
        + ((p11 >> 8) & 0xFF) * w11
        + 32_768)
        >> 16)
        .min(255);
    let b = (((p00 & 0xFF) * w00
        + (p10 & 0xFF) * w10
        + (p01 & 0xFF) * w01
        + (p11 & 0xFF) * w11
        + 32_768)
        >> 16)
        .min(255);

    0xFF00_0000 | (r << 16) | (g << 8) | b
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
#[allow(clippy::too_many_arguments)]
unsafe fn bilinear_bgr24_row_sse2(
    dst_slice: &mut [u32],
    row0: &[u8],
    row1: &[u8],
    x_lut: &[(usize, usize, u32)],
    wy: u32,
) {
    use std::arch::x86_64::{
        __m128i, _mm_add_epi16, _mm_mullo_epi16, _mm_or_si128, _mm_packus_epi16, _mm_set1_epi16,
        _mm_set1_epi32, _mm_set_epi16, _mm_set_epi32, _mm_setzero_si128, _mm_srli_epi16,
        _mm_storel_epi64, _mm_unpacklo_epi8,
    };
    let zero = _mm_setzero_si128();
    let round_h = _mm_set1_epi16(128);
    let wy_v = _mm_set1_epi16(wy as i16);
    let inv_wy_v = _mm_set1_epi16((256 - wy) as i16);
    let alpha_mask = _mm_set1_epi32(0xFF00_0000u32 as i32);
    let len = x_lut.len().min(dst_slice.len());
    let mut i = 0usize;
    while i + 1 < len {
        let (sx0_a, sx1_a, wx_a) = *x_lut.get_unchecked(i);
        let (sx0_b, sx1_b, wx_b) = *x_lut.get_unchecked(i + 1);
        let p00_a = read_bgr24_px(row0, sx0_a) as i32;
        let p10_a = read_bgr24_px(row0, sx1_a) as i32;
        let p01_a = read_bgr24_px(row1, sx0_a) as i32;
        let p11_a = read_bgr24_px(row1, sx1_a) as i32;
        let p00_b = read_bgr24_px(row0, sx0_b) as i32;
        let p10_b = read_bgr24_px(row0, sx1_b) as i32;
        let p01_b = read_bgr24_px(row1, sx0_b) as i32;
        let p11_b = read_bgr24_px(row1, sx1_b) as i32;

        let v00 = _mm_unpacklo_epi8(_mm_set_epi32(0, 0, p00_b, p00_a), zero);
        let v10 = _mm_unpacklo_epi8(_mm_set_epi32(0, 0, p10_b, p10_a), zero);
        let v01 = _mm_unpacklo_epi8(_mm_set_epi32(0, 0, p01_b, p01_a), zero);
        let v11 = _mm_unpacklo_epi8(_mm_set_epi32(0, 0, p11_b, p11_a), zero);

        let wxa = wx_a as i16;
        let wxb = wx_b as i16;
        let iwxa = (256 - wx_a) as i16;
        let iwxb = (256 - wx_b) as i16;
        let wx_v = _mm_set_epi16(wxb, wxb, wxb, wxb, wxa, wxa, wxa, wxa);
        let iwx_v = _mm_set_epi16(iwxb, iwxb, iwxb, iwxb, iwxa, iwxa, iwxa, iwxa);

        let top = _mm_srli_epi16(
            _mm_add_epi16(
                _mm_add_epi16(_mm_mullo_epi16(v00, iwx_v), _mm_mullo_epi16(v10, wx_v)),
                round_h,
            ),
            8,
        );
        let bot = _mm_srli_epi16(
            _mm_add_epi16(
                _mm_add_epi16(_mm_mullo_epi16(v01, iwx_v), _mm_mullo_epi16(v11, wx_v)),
                round_h,
            ),
            8,
        );
        let fin = _mm_srli_epi16(
            _mm_add_epi16(
                _mm_add_epi16(_mm_mullo_epi16(top, inv_wy_v), _mm_mullo_epi16(bot, wy_v)),
                round_h,
            ),
            8,
        );
        let packed = _mm_or_si128(_mm_packus_epi16(fin, zero), alpha_mask);
        _mm_storel_epi64(dst_slice.as_mut_ptr().add(i) as *mut __m128i, packed);
        i += 2;
    }
    if i < len {
        let (sx0, sx1, wx) = x_lut[i];
        dst_slice[i] = bilinear_blend_u32(
            read_bgr24_px(row0, sx0),
            read_bgr24_px(row0, sx1),
            read_bgr24_px(row1, sx0),
            read_bgr24_px(row1, sx1),
            wx,
            wy,
            false,
            false,
            true,
        );
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
#[allow(clippy::too_many_arguments)]
unsafe fn bilinear_bgra32_row_sse2(
    dst_slice: &mut [u32],
    row0: &[u8],
    row1: &[u8],
    x_lut: &[(usize, usize, u32)],
    wy: u32,
    checkerboard: bool,
    start_rel_x: i32,
    row_parity: i32,
    tile: i32,
) {
    use std::arch::x86_64::{
        __m128i, _mm_add_epi16, _mm_mullo_epi16, _mm_or_si128, _mm_packus_epi16, _mm_set1_epi16,
        _mm_set1_epi32, _mm_set_epi16, _mm_set_epi32, _mm_setzero_si128, _mm_srli_epi16,
        _mm_storel_epi64, _mm_unpacklo_epi8,
    };
    let zero = _mm_setzero_si128();
    let round_h = _mm_set1_epi16(128);
    let wy_v = _mm_set1_epi16(wy as i16);
    let inv_wy_v = _mm_set1_epi16((256 - wy) as i16);
    let alpha_mask = _mm_set1_epi32(0xFF00_0000u32 as i32);
    let len = x_lut.len().min(dst_slice.len());

    let mut col_parity = (start_rel_x / tile) & 1;
    let mut tile_rem = tile - (start_rel_x % tile);
    let mut i = 0usize;
    while i + 1 < len {
        let p0_zero = (col_parity ^ row_parity) == 0;
        tile_rem -= 1;
        if tile_rem == 0 {
            tile_rem = tile;
            col_parity ^= 1;
        }
        let p1_zero = (col_parity ^ row_parity) == 0;
        tile_rem -= 1;
        if tile_rem == 0 {
            tile_rem = tile;
            col_parity ^= 1;
        }

        let (sx0_a, sx1_a, wx_a) = *x_lut.get_unchecked(i);
        let (sx0_b, sx1_b, wx_b) = *x_lut.get_unchecked(i + 1);
        let p00_a = read_bgra32_px(row0, sx0_a);
        let p10_a = read_bgra32_px(row0, sx1_a);
        let p01_a = read_bgra32_px(row1, sx0_a);
        let p11_a = read_bgra32_px(row1, sx1_a);
        let p00_b = read_bgra32_px(row0, sx0_b);
        let p10_b = read_bgra32_px(row0, sx1_b);
        let p01_b = read_bgra32_px(row1, sx0_b);
        let p11_b = read_bgra32_px(row1, sx1_b);

        let all_alpha =
            (p00_a & p10_a & p01_a & p11_a & p00_b & p10_b & p01_b & p11_b) >> 24;
        if all_alpha == 255 {
            let v00 = _mm_unpacklo_epi8(_mm_set_epi32(0, 0, p00_b as i32, p00_a as i32), zero);
            let v10 = _mm_unpacklo_epi8(_mm_set_epi32(0, 0, p10_b as i32, p10_a as i32), zero);
            let v01 = _mm_unpacklo_epi8(_mm_set_epi32(0, 0, p01_b as i32, p01_a as i32), zero);
            let v11 = _mm_unpacklo_epi8(_mm_set_epi32(0, 0, p11_b as i32, p11_a as i32), zero);

            let wxa = wx_a as i16;
            let wxb = wx_b as i16;
            let iwxa = (256 - wx_a) as i16;
            let iwxb = (256 - wx_b) as i16;
            let wx_v = _mm_set_epi16(wxb, wxb, wxb, wxb, wxa, wxa, wxa, wxa);
            let iwx_v = _mm_set_epi16(iwxb, iwxb, iwxb, iwxb, iwxa, iwxa, iwxa, iwxa);

            let top = _mm_srli_epi16(
                _mm_add_epi16(
                    _mm_add_epi16(_mm_mullo_epi16(v00, iwx_v), _mm_mullo_epi16(v10, wx_v)),
                    round_h,
                ),
                8,
            );
            let bot = _mm_srli_epi16(
                _mm_add_epi16(
                    _mm_add_epi16(_mm_mullo_epi16(v01, iwx_v), _mm_mullo_epi16(v11, wx_v)),
                    round_h,
                ),
                8,
            );
            let fin = _mm_srli_epi16(
                _mm_add_epi16(
                    _mm_add_epi16(_mm_mullo_epi16(top, inv_wy_v), _mm_mullo_epi16(bot, wy_v)),
                    round_h,
                ),
                8,
            );
            let packed = _mm_or_si128(_mm_packus_epi16(fin, zero), alpha_mask);
            _mm_storel_epi64(dst_slice.as_mut_ptr().add(i) as *mut __m128i, packed);
        } else {
            *dst_slice.get_unchecked_mut(i) = bilinear_blend_u32(
                p00_a,
                p10_a,
                p01_a,
                p11_a,
                wx_a,
                wy,
                true,
                checkerboard,
                p0_zero,
            );
            *dst_slice.get_unchecked_mut(i + 1) = bilinear_blend_u32(
                p00_b,
                p10_b,
                p01_b,
                p11_b,
                wx_b,
                wy,
                true,
                checkerboard,
                p1_zero,
            );
        }
        i += 2;
    }
    if i < len {
        let parity_zero = (col_parity ^ row_parity) == 0;
        let (sx0, sx1, wx) = x_lut[i];
        dst_slice[i] = bilinear_blend_u32(
            read_bgra32_px(row0, sx0),
            read_bgra32_px(row0, sx1),
            read_bgra32_px(row1, sx0),
            read_bgra32_px(row1, sx1),
            wx,
            wy,
            true,
            checkerboard,
            parity_zero,
        );
    }
}

fn fill_bilinear_x_lut(
    x_lut: &mut Vec<(usize, usize, u32)>,
    x0: i32,
    x1: i32,
    dst_left: i32,
    dst_w: i32,
    sw: usize,
) {
    x_lut.clear();
    x_lut.reserve((x1 - x0) as usize);
    let sw_i = sw as i64;
    let dw_i = dst_w as i64;
    let max_u = (sw_i - 1) << 16;
    for px in x0..x1 {
        let dx = (px - dst_left) as i64;
        let u = ((((dx * 2 + 1) * sw_i) << 15) / dw_i - 32_768).clamp(0, max_u);
        let sx0 = (u >> 16) as usize;
        let sx1 = (sx0 + 1).min(sw - 1);
        let wx = (((u & 0xFFFF) + 128) >> 8).min(256) as u32;
        x_lut.push((sx0, sx1, wx));
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_surface_bilinear(
    dst: &mut [u32],
    cw: usize,
    src: &PixelSurface,
    x_lut: &mut Vec<(usize, usize, u32)>,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    dst_rect: RECT,
    dst_w: i32,
    dst_h: i32,
    checkerboard: bool,
    tile: i32,
) {
    let sw = src.width as usize;
    let sh = src.height as usize;
    fill_bilinear_x_lut(x_lut, x0, x1, dst_rect.left, dst_w, sw);
    let sh_i = sh as i64;
    let dh_i = dst_h as i64;
    let max_v = (sh_i - 1) << 16;
    let span = (x1 - x0) as usize;
    let start_rel_x = (x0 - dst_rect.left).max(0);

    match &src.pixels {
        PixelBuffer::Bgr24(data) => {
            let row_bytes = sw * 3;
            for py in y0..y1 {
                let dy = (py - dst_rect.top) as i64;
                let v = ((((dy * 2 + 1) * sh_i) << 15) / dh_i - 32_768).clamp(0, max_v);
                let sy0 = (v >> 16) as usize;
                let sy1 = (sy0 + 1).min(sh - 1);
                let wy = (((v & 0xFFFF) + 128) >> 8).min(256) as u32;
                let row0 = &data[sy0 * row_bytes..(sy0 + 1) * row_bytes];
                let row1 = &data[sy1 * row_bytes..(sy1 + 1) * row_bytes];
                let dst_row = (py as usize) * cw + (x0 as usize);
                let dst_slice = &mut dst[dst_row..dst_row + span];
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    bilinear_bgr24_row_sse2(dst_slice, row0, row1, x_lut, wy);
                }
                #[cfg(not(target_arch = "x86_64"))]
                for (i, &(sx0, sx1, wx)) in x_lut.iter().enumerate() {
                    dst_slice[i] = bilinear_blend_u32(
                        read_bgr24_px(row0, sx0),
                        read_bgr24_px(row0, sx1),
                        read_bgr24_px(row1, sx0),
                        read_bgr24_px(row1, sx1),
                        wx,
                        wy,
                        false,
                        false,
                        true,
                    );
                }
            }
        }
        PixelBuffer::Bgra32(data) => {
            let row_bytes = sw * 4;
            for py in y0..y1 {
                let dy = (py - dst_rect.top) as i64;
                let v = ((((dy * 2 + 1) * sh_i) << 15) / dh_i - 32_768).clamp(0, max_v);
                let sy0 = (v >> 16) as usize;
                let sy1 = (sy0 + 1).min(sh - 1);
                let wy = (((v & 0xFFFF) + 128) >> 8).min(256) as u32;
                let row0 = &data[sy0 * row_bytes..(sy0 + 1) * row_bytes];
                let row1 = &data[sy1 * row_bytes..(sy1 + 1) * row_bytes];
                let dst_row = (py as usize) * cw + (x0 as usize);
                let dst_slice = &mut dst[dst_row..dst_row + span];
                let rel_y = (py - dst_rect.top).max(0);
                let row_parity = (rel_y / tile) & 1;
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    bilinear_bgra32_row_sse2(
                        dst_slice,
                        row0,
                        row1,
                        x_lut,
                        wy,
                        checkerboard,
                        start_rel_x,
                        row_parity,
                        tile,
                    );
                }
                #[cfg(not(target_arch = "x86_64"))]
                {
                    let mut col_parity = (start_rel_x / tile) & 1;
                    let mut tile_rem = tile - (start_rel_x % tile);
                    for (i, &(sx0, sx1, wx)) in x_lut.iter().enumerate() {
                        let parity_zero = (col_parity ^ row_parity) == 0;
                        tile_rem -= 1;
                        if tile_rem == 0 {
                            tile_rem = tile;
                            col_parity ^= 1;
                        }
                        dst_slice[i] = bilinear_blend_u32(
                            read_bgra32_px(row0, sx0),
                            read_bgra32_px(row0, sx1),
                            read_bgra32_px(row1, sx0),
                            read_bgra32_px(row1, sx1),
                            wx,
                            wy,
                            true,
                            checkerboard,
                            parity_zero,
                        );
                    }
                }
            }
        }
    }
}

/// High-speed mipmapped viewport blitter writing directly into the DIB backbuffer clipped to
/// `clip_rect`, selecting between proxy mipmaps, bounded proxy, or lazy full-res `PixelSurface`.
#[allow(clippy::too_many_arguments)]
fn blit_scaled_viewport(
    dst: &mut [u32],
    dst_buf_w: i32,
    dst_buf_h: i32,
    proxy: &PixelSurface,
    full_res: Option<&PixelSurface>,
    proxy_is_native: bool,
    mips: &ViewerMips,
    x_lut: &mut Vec<(usize, usize, u32)>,
    dst_rect: RECT,
    clip_rect: RECT,
    checkerboard: bool,
    dpi: i32,
) {
    if !proxy.is_valid() || dst_buf_w <= 0 || dst_buf_h <= 0 {
        return;
    }
    let dst_w = dst_rect.right - dst_rect.left;
    let dst_h = dst_rect.bottom - dst_rect.top;
    if dst_w <= 0 || dst_h <= 0 {
        return;
    }

    let x0 = dst_rect.left.max(clip_rect.left).max(0);
    let y0 = dst_rect.top.max(clip_rect.top).max(0);
    let x1 = dst_rect.right.min(clip_rect.right).min(dst_buf_w);
    let y1 = dst_rect.bottom.min(clip_rect.bottom).min(dst_buf_h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let (src, src_is_full) = match full_res {
        Some(full)
            if full.is_valid()
                && (dst_w > proxy.width as i32 || dst_h > proxy.height as i32) =>
        {
            (full, true)
        }
        _ => (proxy, proxy_is_native),
    };

    let src_w = src.width as usize;
    let src_h = src.height as usize;
    let cw = dst_buf_w as usize;
    let tile = s(10, dpi).max(6);

    if dst_w == src.width as i32 && dst_h == src.height as i32 {
        let sx_start = (x0 - dst_rect.left) as usize;
        let count = (x1 - x0) as usize;
        let start_rel_x = sx_start as i32;
        match &src.pixels {
            PixelBuffer::Bgr24(data) => {
                let row_bytes = src_w * 3;
                for py in y0..y1 {
                    let sy = (py - dst_rect.top) as usize;
                    let src_row = &data[sy * row_bytes..(sy + 1) * row_bytes];
                    let dst_row_off = (py as usize) * cw + (x0 as usize);
                    for i in 0..count {
                        dst[dst_row_off + i] = read_bgr24_px(src_row, sx_start + i);
                    }
                }
            }
            PixelBuffer::Bgra32(data) => {
                let row_bytes = src_w * 4;
                for py in y0..y1 {
                    let sy = (py - dst_rect.top) as usize;
                    let src_row = &data[sy * row_bytes..(sy + 1) * row_bytes];
                    let dst_row_off = (py as usize) * cw + (x0 as usize);
                    let row_parity = ((py - dst_rect.top).max(0) / tile) & 1;
                    let mut col_parity = (start_rel_x / tile) & 1;
                    let mut tile_rem = tile - (start_rel_x % tile);
                    for i in 0..count {
                        let parity_zero = (col_parity ^ row_parity) == 0;
                        tile_rem -= 1;
                        if tile_rem == 0 {
                            tile_rem = tile;
                            col_parity ^= 1;
                        }
                        let px = read_bgra32_px(src_row, sx_start + i);
                        let a = (px >> 24) & 0xFF;
                        if a == 255 {
                            dst[dst_row_off + i] = px;
                        } else {
                            dst[dst_row_off + i] = composite_or_opaque_parity(
                                (px >> 16) & 0xFF,
                                (px >> 8) & 0xFF,
                                px & 0xFF,
                                a,
                                checkerboard,
                                parity_zero,
                            );
                        }
                    }
                }
            }
        }
        return;
    }

    let downscaling = dst_w < src.width as i32 || dst_h < src.height as i32;
    if downscaling {
        let chosen_mip = if !src_is_full || (dst_w <= proxy.width as i32 && dst_h <= proxy.height as i32)
        {
            mips.levels
                .iter()
                .rev()
                .find(|lvl| lvl.width as i32 >= dst_w && lvl.height as i32 >= dst_h)
        } else {
            None
        };
        let active_src = chosen_mip.unwrap_or(src);
        blit_surface_bilinear(
            dst,
            cw,
            active_src,
            x_lut,
            x0,
            y0,
            x1,
            y1,
            dst_rect,
            dst_w,
            dst_h,
            checkerboard,
            tile,
        );
    } else if !src_is_full {
        // Smooth bilinear upscale while zooming a bounded proxy before full-res loads.
        blit_surface_bilinear(
            dst,
            cw,
            src,
            x_lut,
            x0,
            y0,
            x1,
            y1,
            dst_rect,
            dst_w,
            dst_h,
            checkerboard,
            tile,
        );
    } else {
        // Crisp nearest-neighbor magnification once at full native resolution.
        x_lut.clear();
        x_lut.reserve((x1 - x0) as usize);
        let sw_i = src_w as i64;
        let dw_i = dst_w as i64;
        for px in x0..x1 {
            let dx = (px - dst_rect.left) as i64;
            let sx = ((dx * sw_i) / dw_i).clamp(0, sw_i - 1) as usize;
            x_lut.push((sx, 0, 0));
        }

        let sh_i = src_h as i64;
        let dh_i = dst_h as i64;
        let start_rel_x = (x0 - dst_rect.left).max(0);
        match &src.pixels {
            PixelBuffer::Bgr24(data) => {
                let row_bytes = src_w * 3;
                for py in y0..y1 {
                    let dy = (py - dst_rect.top) as i64;
                    let sy = ((dy * sh_i) / dh_i).clamp(0, sh_i - 1) as usize;
                    let src_row = &data[sy * row_bytes..(sy + 1) * row_bytes];
                    let dst_row = (py as usize) * cw + (x0 as usize);
                    for (i, &(sx, _, _)) in x_lut.iter().enumerate() {
                        dst[dst_row + i] = read_bgr24_px(src_row, sx);
                    }
                }
            }
            PixelBuffer::Bgra32(data) => {
                let row_bytes = src_w * 4;
                for py in y0..y1 {
                    let dy = (py - dst_rect.top) as i64;
                    let sy = ((dy * sh_i) / dh_i).clamp(0, sh_i - 1) as usize;
                    let src_row = &data[sy * row_bytes..(sy + 1) * row_bytes];
                    let dst_row = (py as usize) * cw + (x0 as usize);
                    let row_parity = ((py - dst_rect.top).max(0) / tile) & 1;
                    let mut col_parity = (start_rel_x / tile) & 1;
                    let mut tile_rem = tile - (start_rel_x % tile);
                    for (i, &(sx, _, _)) in x_lut.iter().enumerate() {
                        let parity_zero = (col_parity ^ row_parity) == 0;
                        tile_rem -= 1;
                        if tile_rem == 0 {
                            tile_rem = tile;
                            col_parity ^= 1;
                        }
                        let px_val = read_bgra32_px(src_row, sx);
                        let a = (px_val >> 24) & 0xFF;
                        if a == 255 {
                            dst[dst_row + i] = px_val;
                        } else {
                            dst[dst_row + i] = composite_or_opaque_parity(
                                (px_val >> 16) & 0xFF,
                                (px_val >> 8) & 0xFF,
                                px_val & 0xFF,
                                a,
                                checkerboard,
                                parity_zero,
                            );
                        }
                    }
                }
            }
        }
    }
}
