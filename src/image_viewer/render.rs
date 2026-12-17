use super::s;
use super::state::{format_file_size, ViewerHit, ViewerMips, ViewerState};
use crate::screenshots::io::{PixelBuffer, PixelSurface};
use crate::ui_common::{
    color, draw_icon_copy, draw_icon_folder, draw_icon_pencil, draw_text_line, Canvas, COL_ACCENT,
    COL_BTN_BG, COL_BTN_BORDER, COL_BTN_BORDER_HOVER, COL_BTN_HOVER, COL_CARD, COL_CARD_BORDER,
    COL_DIVIDER, COL_PRIMARY_BG, COL_PRIMARY_HOVER, COL_PRIMARY_PRESS, COL_SUCCESS_TEXT,
    COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY,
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

        let frame_rect = RECT {
            left: img_rect.left - 1,
            top: img_rect.top - 1,
            right: img_rect.right + 1,
            bottom: img_rect.bottom + 1,
        };
        draw_clipped_frame_buf(backbuf, w, h, frame_rect, clip_rect, color(48, 54, 66));

        let mut x_lut = std::mem::take(&mut self.x_lut);
        blit_scaled_viewport(
            backbuf,
            w,
            h,
            &self.proxy,
            self.full_res.as_ref(),
            self.proxy_is_native,
            &self.mips,
            &mut x_lut,
            img_rect,
            clip_rect,
            self.cfg.image_viewer_checkerboard,
            dpi,
        );
        self.x_lut = x_lut;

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
        } else {
            (
                "←/→ листать  •  R поворот  •  F11 экран  •  Ctrl+O открыть  •  Esc выход",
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

        let _ = BitBlt(hdc, 0, 0, w, h, self.backbuf_dc, 0, 0, SRCCOPY);
        self.topbar_canvas = topbar;
        let _ = EndPaint(hwnd, &ps);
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
