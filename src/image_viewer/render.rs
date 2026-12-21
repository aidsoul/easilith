use super::compare::{format_badge_label, format_delta_badge, CompareMode, CompareState};
use super::s;
use super::state::{format_file_size, ViewerHit, ViewerMips, ViewerState};
use crate::screenshots::io::{PixelBuffer, PixelSurface};
use crate::ui_common::{
    color, draw_icon_copy, draw_icon_folder, draw_icon_info, draw_icon_pencil, draw_text_line,
    measure_text_width, Canvas, COL_ACCENT, COL_BTN_BG, COL_BTN_BORDER, COL_BTN_BORDER_HOVER,
    COL_BTN_HOVER, COL_CARD, COL_CARD_BORDER, COL_DIVIDER, COL_PRIMARY_BG, COL_PRIMARY_HOVER,
    COL_PRIMARY_PRESS, COL_SUCCESS_TEXT, COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY,
    COL_TEXT_SECONDARY,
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
        let dpi = self.dpi;
        let scale = (dpi as f32 / 96.0).max(1.0);
        let border_w = scale.round().max(1.0);

        if !self.ensure_backbuffer(hdc, w, h) {
            let _ = EndPaint(hwnd, &ps);
            return;
        }

        let img_rect = self.image_draw_rect();
        self.sync_full_res_for_rect(img_rect);

        // Sync lazy full-res for compare image B if active.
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
            let fit_mode = self.fit_mode;
            let zoom_anim = self.zoom_anim_active;
            if let Some(ref mut cmp) = self.compare {
                cmp.sync_full_res_for_rect(b_rect, fit_mode, zoom_anim);
            }
        }

        let total_px = (w as usize).saturating_mul(h as usize);
        if self.backbuf_ptr.is_null() || total_px == 0 {
            let _ = EndPaint(hwnd, &ps);
            return;
        }
        let backbuf = std::slice::from_raw_parts_mut(self.backbuf_ptr, total_px);

        // 1. Render topbar chrome into compact topbar-only canvas (~0.3 MB) and upload its rows.
        let top_h = (self.toolbar.topbar_rect.bottom - self.toolbar.topbar_rect.top)
            .max(1)
            .min(h);
        let mut topbar = std::mem::replace(&mut self.topbar_canvas, Canvas::empty());
        topbar.reset(w, top_h, COL_CARD);
        topbar.draw_hline(0, w, top_h - 1, COL_DIVIDER);

        let sep_y0 = self.scale_px(10);
        let sep_y1 = top_h - self.scale_px(10);
        topbar.draw_vline(self.toolbar.sep1_x, sep_y0, sep_y1, COL_DIVIDER);
        topbar.draw_vline(self.toolbar.sep2_x, sep_y0, sep_y1, COL_DIVIDER);

        let nav_enabled = self.can_navigate();
        let edit_enabled = self.current_is_editable();
        for &(r, hit) in &self.toolbar.buttons {
            let is_hov = self.hovered_btn == Some(hit);
            let is_prs = self.pressed_btn == Some(hit);
            let cx = (r.left + r.right) as f32 * 0.5;
            let cy = (r.top + r.bottom) as f32 * 0.5;

            match hit {
                ViewerHit::Prev | ViewerHit::Next => {
                    let (bg, bcol, icol) = if !nav_enabled {
                        (COL_CARD, COL_CARD_BORDER, COL_TEXT_DIM)
                    } else if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    let dir = if hit == ViewerHit::Prev { -1.0 } else { 1.0 };
                    let a = 3.5 * scale;
                    topbar.draw_segment(
                        cx - dir * a * 0.4,
                        cy - a,
                        cx + dir * a * 0.55,
                        cy,
                        1.5 * scale,
                        icol,
                    );
                    topbar.draw_segment(
                        cx + dir * a * 0.55,
                        cy,
                        cx - dir * a * 0.4,
                        cy + a,
                        1.5 * scale,
                        icol,
                    );
                }
                ViewerHit::ZoomOut | ViewerHit::ZoomIn => {
                    let (bg, bcol, icol) = if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    let a = 4.2 * scale;
                    topbar.draw_segment(cx - a, cy, cx + a, cy, 1.5 * scale, icol);
                    if hit == ViewerHit::ZoomIn {
                        topbar.draw_segment(cx, cy - a, cx, cy + a, 1.5 * scale, icol);
                    }
                }
                ViewerHit::ZoomFit => {
                    let (bg, bcol) = if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                }
                ViewerHit::RotateCw => {
                    let (bg, bcol, icol) = if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_viewer_rotate_icon(&mut topbar, cx, cy, scale, icol);
                }
                ViewerHit::Fullscreen => {
                    let (bg, bcol, icol) = if self.is_fullscreen {
                        (color(36, 62, 86), COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_viewer_fullscreen_icon(&mut topbar, cx, cy, scale, self.is_fullscreen, icol);
                }
                ViewerHit::AnimToggle => {
                    let (bg, bcol, icol) = if self.anim_playing {
                        (color(36, 62, 86), COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_viewer_anim_icon(&mut topbar, cx, cy, scale, self.anim_playing, icol);
                }
                ViewerHit::Info => {
                    let (bg, bcol, icol) = if self.show_metadata {
                        (color(36, 62, 86), COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_icon_info(&mut topbar, cx, cy, scale * 0.9, icol);
                }
                ViewerHit::Compare => {
                    let (bg, bcol, icol) = if self.compare.is_some() {
                        (color(36, 62, 86), COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_viewer_compare_icon(&mut topbar, cx, cy, scale, icol);
                }
                ViewerHit::Convert => {
                    let (bg, bcol, icol) = if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_viewer_convert_icon(&mut topbar, cx, cy, scale, icol);
                }
                ViewerHit::Edit => {
                    if edit_enabled {
                        let bg = if is_prs {
                            COL_PRIMARY_PRESS
                        } else if is_hov {
                            COL_PRIMARY_HOVER
                        } else {
                            COL_PRIMARY_BG
                        };
                        topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, None);
                        draw_icon_pencil(&mut topbar, cx, cy, scale, COL_TEXT_PRIMARY);
                    } else {
                        topbar.draw_rounded_box(
                            r,
                            self.scale_px(5) as f32,
                            COL_CARD,
                            Some((COL_CARD_BORDER, border_w)),
                        );
                        draw_icon_pencil(&mut topbar, cx, cy, scale, COL_TEXT_DIM);
                    }
                }
                ViewerHit::Copy => {
                    let (bg, bcol, icol) = if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_icon_copy(&mut topbar, cx, cy, scale, icol);
                }
                ViewerHit::Reveal => {
                    let (bg, bcol, icol) = if is_prs {
                        (COL_BTN_BORDER, COL_ACCENT, COL_TEXT_PRIMARY)
                    } else if is_hov {
                        (COL_BTN_HOVER, COL_BTN_BORDER_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_icon_folder(&mut topbar, cx, cy, scale, icol);
                }
                ViewerHit::Delete => {
                    let (bg, bcol, icol) = if is_prs {
                        (color(92, 34, 38), color(220, 86, 86), color(255, 224, 224))
                    } else if is_hov {
                        (color(74, 34, 38), color(200, 82, 82), color(255, 196, 196))
                    } else {
                        (COL_BTN_BG, COL_BTN_BORDER, COL_TEXT_SECONDARY)
                    };
                    topbar.draw_rounded_box(r, self.scale_px(5) as f32, bg, Some((bcol, border_w)));
                    draw_viewer_trash_icon(&mut topbar, cx, cy, scale * 0.95, icol);
                }
            }
        }

        let topbar_px = (w as usize).saturating_mul(top_h as usize);
        if topbar.pixels.len() >= topbar_px && backbuf.len() >= topbar_px {
            backbuf[..topbar_px].copy_from_slice(&topbar.pixels[..topbar_px]);
        }

        // 2. Render viewport & statusbar directly into the DIB backbuffer (zero full-window Canvas)
        let clip_rect = self.viewport_rect;
        let vp_y0 = clip_rect.top.max(top_h).min(h) as usize;
        let vp_y1 = clip_rect.bottom.max(vp_y0 as i32).min(h) as usize;
        let vp_bg = pack_colorref(color(20, 23, 29));
        let stride = w as usize;
        for py in vp_y0..vp_y1 {
            let row = py * stride;
            backbuf[row..row + stride].fill(vp_bg);
        }

        let mut x_lut = std::mem::take(&mut self.x_lut);
        let active_surface = self.active_display_surface();
        let is_anim_active = self.anim.is_some();
        let empty_mips = ViewerMips { levels: Vec::new() };
        let mut compare_badges: Vec<(RECT, String, COLORREF)> = Vec::new();

        let meta_drawer_w = if self.show_metadata {
            self.scale_px(268)
                .min((w - self.scale_px(40)).max(self.scale_px(180)))
        } else {
            0
        };

        if let Some(ref cmp) = self.compare {
            let delta = format_delta_badge(self.current_file_bytes, cmp.file_bytes);
            let badge_a = format_badge_label("A", self.current_path(), self.current_file_bytes, None);
            let badge_b = format_badge_label("B", Some(&cmp.path), cmp.file_bytes, delta.as_deref());
            let b_delta_col = match delta.as_deref() {
                Some(d) if d.starts_with('−') => COL_SUCCESS_TEXT,
                Some(d) if d.starts_with('+') => color(251, 191, 36),
                _ => COL_TEXT_PRIMARY,
            };

            match cmp.mode {
                CompareMode::Split => {
                    let split_x = cmp
                        .split_x_in_rect(clip_rect)
                        .clamp(clip_rect.left, clip_rect.right);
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
                    draw_clipped_frame_buf(backbuf, w, h, frame_a, left_clip, color(48, 54, 66));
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
                    draw_clipped_frame_buf(backbuf, w, h, frame_b, right_clip, color(48, 54, 66));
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
                            top: clip_rect.top + bpad,
                            right: clip_rect.left + bpad + aw,
                            bottom: clip_rect.top + bpad + bh,
                        };
                        let rb = RECT {
                            left: visible_right - bpad - bw,
                            top: clip_rect.top + bpad,
                            right: visible_right - bpad,
                            bottom: clip_rect.top + bpad + bh,
                        };
                        fill_translucent_badge(backbuf, w, h, ra, color(56, 189, 248));
                        fill_translucent_badge(backbuf, w, h, rb, COL_ACCENT);
                        compare_badges.push((ra, badge_a, COL_TEXT_PRIMARY));
                        compare_badges.push((rb, badge_b, b_delta_col));
                    }
                }
                CompareMode::SideBySide => {
                    let (left_vp, right_vp, mid_x) = CompareState::side_by_side_viewports(clip_rect);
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
                    draw_clipped_frame_buf(backbuf, w, h, frame_a, left_vp, color(48, 54, 66));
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
                    draw_clipped_frame_buf(backbuf, w, h, frame_b, right_vp, color(48, 54, 66));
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
                        top: left_vp.top + bpad,
                        right: (left_vp.left + bpad + aw).min(left_vp.right - bpad),
                        bottom: left_vp.top + bpad + bh,
                    };
                    fill_translucent_badge(backbuf, w, h, ra, color(56, 189, 248));
                    compare_badges.push((ra, badge_a, COL_TEXT_PRIMARY));
                    if right_visible - right_vp.left >= bpad * 2 + 48 {
                        let rb = RECT {
                            left: right_vp.left + bpad,
                            top: right_vp.top + bpad,
                            right: (right_vp.left + bpad + bw).min(right_visible - bpad),
                            bottom: right_vp.top + bpad + bh,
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
            draw_clipped_frame_buf(backbuf, w, h, frame_rect, clip_rect, color(48, 54, 66));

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

        let meta_panel_rect = if self.show_metadata {
            let panel_w = self.scale_px(268).min((w - self.scale_px(40)).max(self.scale_px(180)));
            let pr = RECT {
                left: (clip_rect.right - panel_w).max(clip_rect.left),
                top: clip_rect.top,
                right: clip_rect.right,
                bottom: clip_rect.bottom,
            };
            let bg_r = 22u32;
            let bg_g = 26u32;
            let bg_b = 33u32;
            let alpha = 228u32;
            let inv_a = 255u32 - alpha;
            for py in pr.top.max(0)..pr.bottom.min(h) {
                let row = (py as usize) * stride;
                for px in pr.left.max(0)..pr.right.min(w) {
                    let off = row + px as usize;
                    let dst = backbuf[off];
                    let dr = (dst >> 16) & 0xFF;
                    let dg = (dst >> 8) & 0xFF;
                    let db = dst & 0xFF;
                    let r = (bg_r * alpha + dr * inv_a) / 255;
                    let g = (bg_g * alpha + dg * inv_a) / 255;
                    let b = (bg_b * alpha + db * inv_a) / 255;
                    backbuf[off] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                }
                if pr.left >= 0 && pr.left < w {
                    backbuf[row + pr.left as usize] = pack_colorref(COL_DIVIDER);
                }
            }
            Some(pr)
        } else {
            None
        };

        let sr = self.toolbar.status_rect;
        let st_y0 = sr.top.max(top_h).min(h);
        let st_y1 = sr.bottom.max(st_y0).min(h);
        let card_bg = pack_colorref(COL_CARD);
        for py in st_y0..st_y1 {
            let row = (py as usize) * stride;
            backbuf[row..row + stride].fill(card_bg);
        }
        if sr.top >= 0 && sr.top < h {
            let row = (sr.top as usize) * stride;
            backbuf[row..row + stride].fill(pack_colorref(COL_DIVIDER));
        }

        let _ = GdiFlush();

        // 3. Draw crisp ClearType toolbar & status text on top
        let counter_text = format!(
            "{} / {}",
            self.current_index.saturating_add(1),
            self.items.len().max(1)
        );
        draw_text_line(
            self.backbuf_dc,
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
                let is_hov = self.hovered_btn == Some(hit);
                draw_text_line(
                    self.backbuf_dc,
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

        // Status bar text: left = image dimensions + size + format + filename; right = status toast or shortcuts
        let pad = self.scale_px(12);
        let file_name = self
            .current_path()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Изображение");
        let ext_upper = self
            .current_path()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_uppercase())
            .unwrap_or_default();
        let size_str = format_file_size(self.current_file_bytes);
        let left_info = if ext_upper.is_empty() {
            format!(
                "{} × {}  •  {}  •  {}  •  {}%",
                self.orig_width, self.orig_height, size_str, file_name, zoom_pct
            )
        } else {
            format!(
                "{} × {}  •  {}  •  {}  •  {}",
                self.orig_width, self.orig_height, size_str, ext_upper, file_name
            )
        };
        let split_x = (w * 54) / 100;
        draw_text_line(
            self.backbuf_dc,
            self.fonts.small,
            COL_TEXT_MUTED,
            RECT {
                left: sr.left + pad,
                top: sr.top,
                right: split_x,
                bottom: sr.bottom,
            },
            &left_info,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let (right_text, right_col) = if let Some((msg, is_err)) = &self.status_msg {
            (
                msg.as_str(),
                if *is_err {
                    color(248, 113, 113)
                } else {
                    COL_SUCCESS_TEXT
                },
            )
        } else if let Some(hov) = self.hovered_btn {
            let hint = match hov {
                ViewerHit::Prev => "Предыдущее изображение (←)",
                ViewerHit::Next => "Следующее изображение (→)",
                ViewerHit::ZoomOut => "Уменьшить (-)",
                ViewerHit::ZoomFit => "Вписать в окно / 100% (0)",
                ViewerHit::ZoomIn => "Увеличить (+)",
                ViewerHit::RotateCw => "Повернуть на 90° по часовой (R)",
                ViewerHit::Fullscreen => {
                    if self.is_fullscreen {
                        "Выйти из полноэкранного режима (F11)"
                    } else {
                        "Во весь экран (F11)"
                    }
                }
                ViewerHit::AnimToggle => {
                    if self.anim_playing {
                        "Пауза анимации (P)"
                    } else {
                        "Воспроизвести анимацию (P)"
                    }
                }
                ViewerHit::Info => "Сведения о файле и EXIF (I)",
                ViewerHit::Compare => {
                    if self.compare.is_some() {
                        "Меню сравнения A/B (C — режим, X — обмен)"
                    } else {
                        "Сравнить с другим изображением (C)"
                    }
                }
                ViewerHit::Convert => "Быстрая конвертация PNG / WebP / JPEG (Ctrl+S)",
                ViewerHit::Edit => {
                    if !self.cfg.enable_image_editor_module {
                        "Модуль «Редактор изображений» отключён в настройках"
                    } else if edit_enabled {
                        "Открыть в редакторе изображений (E)"
                    } else {
                        "Неподдерживаемый формат файла для редактора"
                    }
                }
                ViewerHit::Copy => "Копировать в буфер обмена (Ctrl+C)",
                ViewerHit::Reveal => "Показать файл в Проводнике",
                ViewerHit::Delete => "Удалить в Корзину (Delete)",
            };
            (hint, COL_TEXT_SECONDARY)
        } else if self.compare.is_some() {
            (
                "C шторка/рядом  •  X обмен A↔B  •  Ctrl+S конверт  •  Esc выход",
                COL_TEXT_DIM,
            )
        } else if self.anim.is_some() {
            (
                "←/→ листать  •  P пауза  •  ,/. кадр  •  I инфо  •  F11 экран",
                COL_TEXT_DIM,
            )
        } else {
            (
                "←/→ листать  •  C сравнить  •  Ctrl+S конверт  •  I инфо  •  F11",
                COL_TEXT_DIM,
            )
        };
        draw_text_line(
            self.backbuf_dc,
            self.fonts.small,
            right_col,
            RECT {
                left: split_x + self.scale_px(8),
                top: sr.top,
                right: sr.right - pad,
                bottom: sr.bottom,
            },
            right_text,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        for (badge_rect, badge_text, badge_col) in compare_badges {
            draw_text_line(
                self.backbuf_dc,
                self.fonts.small,
                badge_col,
                badge_rect,
                &badge_text,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }

        if let Some(pr) = meta_panel_rect {
            draw_metadata_drawer_text(self, pr);
        }

        let _ = BitBlt(hdc, 0, 0, w, h, self.backbuf_dc, 0, 0, SRCCOPY);
        self.topbar_canvas = topbar;
        let _ = EndPaint(hwnd, &ps);
    }
}

fn draw_viewer_compare_icon(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let t = (1.35 * scale).max(1.0);
    let hw = 5.4 * scale;
    let hh = 4.6 * scale;
    // Outer frame
    canvas.draw_segment(cx - hw, cy - hh, cx + hw, cy - hh, t, col);
    canvas.draw_segment(cx - hw, cy + hh, cx + hw, cy + hh, t, col);
    canvas.draw_segment(cx - hw, cy - hh, cx - hw, cy + hh, t, col);
    canvas.draw_segment(cx + hw, cy - hh, cx + hw, cy + hh, t, col);
    // Vertical split curtain bar extending slightly above/below
    canvas.draw_segment(cx, cy - hh - 1.4 * scale, cx, cy + hh + 1.4 * scale, t, col);
}

fn draw_viewer_convert_icon(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let t = (1.35 * scale).max(1.0);
    let hw = 4.8 * scale;
    let top_y = cy - 2.3 * scale;
    let bot_y = cy + 2.3 * scale;
    let barb = 2.4 * scale;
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
    let bg_r = 18u32;
    let bg_g = 22u32;
    let bg_b = 29u32;
    let alpha = 216u32;
    let inv = 255u32 - alpha;
    for py in t..b {
        let row = (py as usize) * stride;
        for px in l..r {
            let off = row + px as usize;
            let dst = buf[off];
            let cr = (bg_r * alpha + ((dst >> 16) & 0xFF) * inv) / 255;
            let cg = (bg_g * alpha + ((dst >> 8) & 0xFF) * inv) / 255;
            let cb = (bg_b * alpha + (dst & 0xFF) * inv) / 255;
            buf[off] = 0xFF00_0000 | (cr << 16) | (cg << 8) | cb;
        }
    }
    let border_col = pack_colorref(color(66, 74, 88));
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
        color(125, 211, 252)
    } else {
        color(235, 240, 248)
    });
    let shadow_col = pack_colorref(color(15, 18, 24));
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
    let fill = pack_colorref(color(24, 29, 38));
    let ring = pack_colorref(if dragging { COL_ACCENT } else { color(210, 218, 232) });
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
    let arrow_col = pack_colorref(color(230, 236, 244));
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
        let off = 2.6 * scale;
        let hh = 4.6 * scale;
        let t = (2.1 * scale).max(1.5);
        canvas.draw_segment(cx - off, cy - hh, cx - off, cy + hh, t, col);
        canvas.draw_segment(cx + off, cy - hh, cx + off, cy + hh, t, col);
    } else {
        // Play triangle outline filled with 3 strokes
        let x0 = cx - 3.2 * scale;
        let x1 = cx + 4.2 * scale;
        let hh = 4.6 * scale;
        let t = (1.5 * scale).max(1.1);
        canvas.draw_segment(x0, cy - hh, x0, cy + hh, t, col);
        canvas.draw_segment(x0, cy - hh, x1, cy, t, col);
        canvas.draw_segment(x0, cy + hh, x1, cy, t, col);
        canvas.draw_segment(x0 + 1.4 * scale, cy - hh * 0.55, x1 - 1.2 * scale, cy, t, col);
        canvas.draw_segment(x0 + 1.4 * scale, cy + hh * 0.55, x1 - 1.2 * scale, cy, t, col);
    }
}

unsafe fn draw_metadata_drawer_text(st: &ViewerState, pr: RECT) {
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
        st.backbuf_dc,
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
            st.backbuf_dc,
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
            st.backbuf_dc,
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
                    st.backbuf_dc,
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
    let t = (1.35 * scale).max(1.0);
    let w = 4.6 * scale;
    let h = 5.2 * scale;
    canvas.draw_segment(
        cx - w - 1.2 * scale,
        cy - h * 0.65,
        cx + w + 1.2 * scale,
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
        (1.1 * scale).max(1.0),
        col,
    );
    canvas.draw_segment(
        cx + w * 0.25,
        cy - h * 0.2,
        cx + w * 0.2,
        cy + h * 0.72,
        (1.1 * scale).max(1.0),
        col,
    );
}

fn draw_viewer_rotate_icon(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let t = (1.35 * scale).max(1.15);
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
    let barb = 2.85 * scale;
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
    let t = (1.4 * scale).max(1.0);
    let r = 4.6 * scale;
    let arm = 2.6 * scale;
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

#[inline]
fn bg_pixel_rgb(checkerboard: bool, rel_x: i32, rel_y: i32, tile: i32) -> (u32, u32, u32) {
    if !checkerboard {
        (20, 23, 29)
    } else if (((rel_x / tile) + (rel_y / tile)) & 1) == 0 {
        (32, 37, 45)
    } else {
        (44, 51, 62)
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
fn composite_or_opaque(
    r: u32,
    g: u32,
    b: u32,
    a: u32,
    checkerboard: bool,
    rel_x: i32,
    rel_y: i32,
    tile: i32,
) -> u32 {
    if a >= 255 {
        0xFF00_0000 | (r << 16) | (g << 8) | b
    } else {
        let (bg_r, bg_g, bg_b) = bg_pixel_rgb(checkerboard, rel_x, rel_y, tile);
        if a == 0 {
            0xFF00_0000 | (bg_r << 16) | (bg_g << 8) | bg_b
        } else {
            let inv = 255 - a;
            let cr = (r * a + bg_r * inv + 127) / 255;
            let cg = (g * a + bg_g * inv + 127) / 255;
            let cb = (b * a + bg_b * inv + 127) / 255;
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
    rel_x: i32,
    rel_y: i32,
    tile: i32,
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
            let wa00 = (w00 * a0) as u64;
            let wa10 = (w10 * a1) as u64;
            let wa01 = (w01 * a2) as u64;
            let wa11 = (w11 * a3) as u64;
            let sum_wa = wa00 + wa10 + wa01 + wa11;
            let (bg_r, bg_g, bg_b) = bg_pixel_rgb(checkerboard, rel_x, rel_y, tile);
            if sum_wa == 0 {
                return 0xFF00_0000 | (bg_r << 16) | (bg_g << 8) | bg_b;
            }
            const DENOM: u64 = 255 * 65_536;
            const HALF: u64 = DENOM / 2;
            let inv_wa = DENOM - sum_wa;
            let cr = ((((p00 >> 16) & 0xFF) as u64 * wa00
                + ((p10 >> 16) & 0xFF) as u64 * wa10
                + ((p01 >> 16) & 0xFF) as u64 * wa01
                + ((p11 >> 16) & 0xFF) as u64 * wa11
                + bg_r as u64 * inv_wa
                + HALF)
                / DENOM) as u32;
            let cg = ((((p00 >> 8) & 0xFF) as u64 * wa00
                + ((p10 >> 8) & 0xFF) as u64 * wa10
                + ((p01 >> 8) & 0xFF) as u64 * wa01
                + ((p11 >> 8) & 0xFF) as u64 * wa11
                + bg_g as u64 * inv_wa
                + HALF)
                / DENOM) as u32;
            let cb = (((p00 & 0xFF) as u64 * wa00
                + (p10 & 0xFF) as u64 * wa10
                + (p01 & 0xFF) as u64 * wa01
                + (p11 & 0xFF) as u64 * wa11
                + bg_b as u64 * inv_wa
                + HALF)
                / DENOM) as u32;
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
                for (i, &(sx0, sx1, wx)) in x_lut.iter().enumerate() {
                    dst[dst_row + i] = bilinear_blend_u32(
                        read_bgr24_px(row0, sx0),
                        read_bgr24_px(row0, sx1),
                        read_bgr24_px(row1, sx0),
                        read_bgr24_px(row1, sx1),
                        wx,
                        wy,
                        false,
                        false,
                        0,
                        0,
                        tile,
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
                let rel_y = py - dst_rect.top;
                for (i, &(sx0, sx1, wx)) in x_lut.iter().enumerate() {
                    let rel_x = (x0 + i as i32) - dst_rect.left;
                    dst[dst_row + i] = bilinear_blend_u32(
                        read_bgra32_px(row0, sx0),
                        read_bgra32_px(row0, sx1),
                        read_bgra32_px(row1, sx0),
                        read_bgra32_px(row1, sx1),
                        wx,
                        wy,
                        true,
                        checkerboard,
                        rel_x,
                        rel_y,
                        tile,
                    );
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
                    let rel_y = py - dst_rect.top;
                    for i in 0..count {
                        let px = read_bgra32_px(src_row, sx_start + i);
                        let a = (px >> 24) & 0xFF;
                        if a == 255 {
                            dst[dst_row_off + i] = px;
                        } else {
                            dst[dst_row_off + i] = composite_or_opaque(
                                (px >> 16) & 0xFF,
                                (px >> 8) & 0xFF,
                                px & 0xFF,
                                a,
                                checkerboard,
                                (sx_start + i) as i32,
                                rel_y,
                                tile,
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
                    let rel_y = py - dst_rect.top;
                    for (i, &(sx, _, _)) in x_lut.iter().enumerate() {
                        let px_val = read_bgra32_px(src_row, sx);
                        let a = (px_val >> 24) & 0xFF;
                        if a == 255 {
                            dst[dst_row + i] = px_val;
                        } else {
                            dst[dst_row + i] = composite_or_opaque(
                                (px_val >> 16) & 0xFF,
                                (px_val >> 8) & 0xFF,
                                px_val & 0xFF,
                                a,
                                checkerboard,
                                (x0 + i as i32) - dst_rect.left,
                                rel_y,
                                tile,
                            );
                        }
                    }
                }
            }
        }
    }
}
