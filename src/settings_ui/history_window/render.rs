use super::*;

pub(super) fn ensure_visible_history_thumbs(state: &mut HistoryWindowState) {
    state.ensure_grid_cache();
    let hist = &mut state.history;
    let lay = &state.layout;
    let vp = lay.viewport;
    let vp_h = (vp.bottom - vp.top).max(1);
    let cards = &state.grid_cache.cards;
    let total_h = state.grid_cache.total_h;
    let max_scroll = (total_h - vp_h).max(0);
    let clamped_scroll = hist.scroll_y.clamp(0, max_scroll);
    if clamped_scroll != hist.scroll_y {
        hist.scroll_y = clamped_scroll;
        hist.bump_scroll_epoch();
    }

    if hist.synced_epoch == hist.scroll_epoch {
        return;
    }

    let prefetch = lay.scale(200);
    let dy = vp.top - hist.scroll_y;
    let mut requests = Vec::new();
    for card in cards {
        let card_top = card.card.top + dy;
        let card_bot = card.card.bottom + dy;
        if card_bot < vp.top - prefetch || card_top > vp.bottom + prefetch {
            continue;
        }
        let thumb_w = ((card.thumb_well.right - card.thumb_well.left) - lay.scale(4))
            .clamp(32, 320) as u32;
        let thumb_h = ((card.thumb_well.bottom - card.thumb_well.top) - lay.scale(4))
            .clamp(32, 320) as u32;
        if let Some(entry) = hist.all_entries.get(card.entry_idx) {
            if let Some(cached) = hist.cache.get_mut(&entry.path) {
                hist.use_clock = hist.use_clock.wrapping_add(1);
                cached.last_used = hist.use_clock;
            } else {
                requests.push(ThumbRequest {
                    path: entry.path.clone(),
                    max_w: thumb_w,
                    max_h: thumb_h,
                    generation: hist.generation,
                    scroll_epoch: hist.scroll_epoch,
                });
            }
        }
    }

    if let Some(loader) = hist.loader.as_ref() {
        if requests.is_empty() {
            loader.cancel_pending(hist.scroll_epoch);
        } else {
            loader.sync_desired(requests, hist.scroll_epoch);
        }
    }
    hist.synced_epoch = hist.scroll_epoch;
}

pub(super) fn clear_canvas_outside_viewport(
    canvas: &mut Canvas,
    vp: RECT,
    bg: windows::Win32::Foundation::COLORREF,
) {
    let r = (bg.0 & 0xFF) as u32;
    let g = ((bg.0 >> 8) & 0xFF) as u32;
    let b = ((bg.0 >> 16) & 0xFF) as u32;
    let packed = 0xFF00_0000 | (r << 16) | (g << 8) | b;
    let w = canvas.width.max(0) as usize;
    let h = canvas.height.max(0) as usize;
    let top_end = vp.top.clamp(0, canvas.height) as usize;
    let bot_start = vp.bottom.clamp(0, canvas.height) as usize;

    if top_end > 0 {
        let end_idx = (top_end * w).min(canvas.pixels.len());
        canvas.pixels[..end_idx].fill(packed);
    }
    if bot_start < h {
        let start_idx = (bot_start * w).min(canvas.pixels.len());
        canvas.pixels[start_idx..].fill(packed);
    }
}

pub(super) fn blit_thumb_centered(canvas: &mut Canvas, well: RECT, thumb: &CachedThumb) {
    let tw = thumb.width as i32;
    let th = thumb.height as i32;
    if tw <= 0 || th <= 0 || thumb.pixels.len() < (tw as usize).saturating_mul(th as usize) {
        return;
    }
    let well_w = well.right - well.left;
    let well_h = well.bottom - well.top;
    if well_w <= 2 || well_h <= 2 {
        return;
    }

    let dst_x = well.left + (well_w - tw) / 2;
    let dst_y = well.top + (well_h - th) / 2;
    let clip_l = well.left.max(0);
    let clip_t = well.top.max(0);
    let clip_r = well.right.min(canvas.width);
    let clip_b = well.bottom.min(canvas.height);
    if clip_l >= clip_r || clip_t >= clip_b {
        return;
    }

    let stride = canvas.width as usize;
    let src_stride = tw as usize;
    for sy in 0..th {
        let dy = dst_y + sy;
        if dy < clip_t || dy >= clip_b {
            continue;
        }
        let sx_start = (clip_l - dst_x).max(0);
        let sx_end = (clip_r - dst_x).min(tw);
        if sx_start >= sx_end {
            continue;
        }
        let src_off = (sy as usize) * src_stride + (sx_start as usize);
        let dst_off = (dy as usize) * stride + ((dst_x + sx_start) as usize);
        let count = (sx_end - sx_start) as usize;
        canvas.pixels[dst_off..dst_off + count]
            .copy_from_slice(&thumb.pixels[src_off..src_off + count]);
    }
}

pub(super) unsafe fn paint_history_window(hwnd: HWND, screen_dc: HDC, state: &mut HistoryWindowState) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let width = (client.right - client.left).max(1);
    let height = (client.bottom - client.top).max(1);

    ensure_visible_history_thumbs(state);

    let lay = &state.layout;
    let dpi = lay.dpi;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);
    let border_w = sf(1.0).round().max(1.0);

    // Pass 1: Render scrolled grid first, mask outside viewport, then draw header & toolbar on top.
    let mut canvas = std::mem::replace(&mut state.canvas, Canvas::empty());
    canvas.reset(width, height, COL_BG);

    draw_history_grid_shapes(&mut canvas, state, border_w);
    clear_canvas_outside_viewport(&mut canvas, lay.viewport, COL_BG);

    // Header app icon + divider
    canvas.draw_rgba(
        s(20),
        s(14),
        state.header_icon_size,
        state.header_icon_size,
        &state.header_icon_rgba,
    );
    canvas.draw_hline(s(20), s(540), s(52), COL_DIVIDER);
    canvas.draw_hline(s(20), s(540), s(547), COL_DIVIDER);

    // Optional bulk-delete button in header right when items are selected
    if !state.selected_paths.is_empty() {
        let del_hov = state.hovered == Some(HistoryHitTarget::BulkDelete);
        let del_prs = state.pressed == Some(HistoryHitTarget::BulkDelete);
        let (fill, border) = if del_prs {
            (color(88, 34, 34), COL_ERROR_TEXT)
        } else if del_hov {
            (color(74, 34, 34), COL_ERROR_TEXT)
        } else {
            (color(52, 26, 26), color(148, 62, 62))
        };
        canvas.draw_rounded_box(lay.btn_bulk_delete, sf(4.0), fill, Some((border, border_w)));
    }

    // Toolbar: search input + refresh + open folder
    let search_focused = state.history.search_focused;
    let search_hovered = state.hovered == Some(HistoryHitTarget::SearchBox)
        || state.hovered == Some(HistoryHitTarget::SearchClear);
    let has_query = !state.history.search_query.is_empty();
    let search_border = if search_focused {
        COL_ACCENT
    } else if search_hovered {
        COL_BTN_BORDER_HOVER
    } else {
        COL_CARD_BORDER
    };
    canvas.draw_rounded_box(
        lay.search_box,
        sf(5.0),
        COL_SEGMENT_WELL,
        Some((search_border, border_w)),
    );
    draw_icon_search(
        &mut canvas,
        (lay.search_box.left + s(13)) as f32,
        (lay.search_box.top + lay.search_box.bottom) as f32 * 0.5,
        sf(0.92),
        if search_focused {
            COL_ACCENT
        } else {
            COL_TEXT_MUTED
        },
    );
    if has_query {
        let clr = lay.btn_search_clear;
        let clr_hov = state.hovered == Some(HistoryHitTarget::SearchClear);
        let clr_prs = state.pressed == Some(HistoryHitTarget::SearchClear);
        if clr_prs {
            canvas.draw_rounded_box(clr, sf(3.0), COL_BTN_PRESS, None);
        } else if clr_hov {
            canvas.draw_rounded_box(clr, sf(3.0), COL_ROW_HOVER, None);
        }
        draw_close_x(
            &mut canvas,
            (clr.left + clr.right) as f32 * 0.5,
            (clr.top + clr.bottom) as f32 * 0.5,
            sf(0.78),
            if clr_hov || clr_prs {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_MUTED
            },
        );
    }

    let ref_hov = state.hovered == Some(HistoryHitTarget::Refresh);
    let ref_prs = state.pressed == Some(HistoryHitTarget::Refresh);
    draw_subtle_button_shape(&mut canvas, lay.btn_refresh, sf(4.0), border_w, ref_hov, ref_prs);
    draw_icon_refresh(
        &mut canvas,
        (lay.btn_refresh.left + lay.btn_refresh.right) as f32 * 0.5,
        (lay.btn_refresh.top + lay.btn_refresh.bottom) as f32 * 0.5,
        sf(1.0),
        if ref_hov || ref_prs {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
    );
    draw_subtle_button_shape(
        &mut canvas,
        lay.btn_open_dir,
        sf(4.0),
        border_w,
        state.hovered == Some(HistoryHitTarget::OpenFolder),
        state.pressed == Some(HistoryHitTarget::OpenFolder),
    );

    // Pass 2: Upload BGRA buffer and draw ClearType text.
    let mem_dc = CreateCompatibleDC(screen_dc);
    if mem_dc.0.is_null() {
        state.canvas = canvas;
        return;
    }
    let mem_bmp = CreateCompatibleBitmap(screen_dc, width, height);
    if mem_bmp.0.is_null() {
        let _ = DeleteDC(mem_dc);
        state.canvas = canvas;
        return;
    }
    let old_bmp = SelectObject(mem_dc, mem_bmp);
    let _ = SetBkMode(mem_dc, TRANSPARENT);

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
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
        width as u32,
        height as u32,
        0,
        0,
        0,
        height as u32,
        canvas.pixels.as_ptr().cast(),
        &bmi,
        DIB_RGB_COLORS,
    );

    let has_sel = !state.selected_paths.is_empty();
    let hdr_text_right = if has_sel { s(324) } else { s(390) };
    // Header text
    draw_text_line(
        mem_dc,
        state.fonts.title,
        COL_TEXT_PRIMARY,
        RECT {
            left: s(54),
            top: s(10),
            right: hdr_text_right,
            bottom: s(30),
        },
        "История скриншотов",
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let dir_display = state
        .cfg
        .effective_screenshots_dir()
        .to_string_lossy()
        .into_owned();
    draw_text_line(
        mem_dc,
        state.fonts.small,
        COL_TEXT_MUTED,
        RECT {
            left: s(54),
            top: s(29),
            right: hdr_text_right,
            bottom: s(45),
        },
        &dir_display,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS | DT_NOPREFIX,
    );

    if has_sel {
        let sel_count = state.selected_paths.len();
        let sel_label = format!("Выбрано: {}", sel_count);
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_ACCENT,
            RECT {
                left: s(328),
                top: s(14),
                right: s(414),
                bottom: s(38),
            },
            &sel_label,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        let btn_label = format!("В корзину ({})", sel_count);
        draw_text_line(
            mem_dc,
            state.fonts.small,
            color(255, 212, 212),
            lay.btn_bulk_delete,
            &btn_label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    } else {
        let count_label = if state.history.all_entries.is_empty() {
            "Нет снимков".to_string()
        } else if state.history.search_query.trim().is_empty() {
            format!("Снимков: {}", state.history.all_entries.len())
        } else {
            format!(
                "Найдено: {} из {}",
                state.history.filtered_indices.len(),
                state.history.all_entries.len()
            )
        };
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_SECONDARY,
            RECT {
                left: s(394),
                top: s(14),
                right: s(540),
                bottom: s(38),
            },
            &count_label,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    // Toolbar + grid text
    draw_history_body_text(mem_dc, state);

    // Status bar text
    if state.status_kind != StatusKind::Idle && !state.status_text.is_empty() {
        let status_col = match state.status_kind {
            StatusKind::Idle => COL_TEXT_MUTED,
            StatusKind::Capturing => COL_ACCENT,
            StatusKind::Notice => COL_TEXT_SECONDARY,
            StatusKind::Error => COL_ERROR_TEXT,
        };
        draw_text_line(
            mem_dc,
            state.fonts.small,
            status_col,
            lay.status_rect,
            &state.status_text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_DIM,
            lay.status_rect,
            "Перетаскивание в другие окна · Ctrl/Shift — выбор · Del — в корзину · Ctrl+F — поиск",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    // Pass 3: Contextual hover tooltip flyout
    if let Some(tip) = state.tooltip_text {
        draw_tooltip_overlay(
            mem_dc,
            &mut canvas,
            &bmi,
            old_bmp,
            mem_bmp,
            width,
            height,
            state.fonts.small,
            dpi,
            state.tooltip_anchor,
            tip,
        );
    }

    let _ = BitBlt(screen_dc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(mem_bmp);
    let _ = DeleteDC(mem_dc);
    state.canvas = canvas;
}

pub(super) fn draw_history_grid_shapes(canvas: &mut Canvas, state: &HistoryWindowState, border_w: f32) {
    let hist = &state.history;
    let lay = &state.layout;
    let vp = lay.viewport;
    let s = |px: i32| lay.scale(px);
    let sf = |px: f32| lay.scale_f32(px);

    if hist.filtered_indices.is_empty() {
        canvas.draw_rounded_box(
            RECT {
                left: vp.left,
                top: vp.top,
                right: vp.right - s(14),
                bottom: vp.top + s(84),
            },
            sf(8.0),
            COL_CARD,
            Some((COL_CARD_BORDER, border_w)),
        );
        return;
    }

    let cards = &state.grid_cache.cards;
    let total_h = state.grid_cache.total_h;
    let dy = vp.top - hist.scroll_y;

    for c in cards {
        let card = shift_rect_y(c.card, dy);
        if card.bottom <= vp.top || card.top >= vp.bottom {
            continue;
        }
        let thumb_well = shift_rect_y(c.thumb_well, dy);
        let btn_edit = shift_rect_y(c.btn_edit, dy);
        let btn_copy = shift_rect_y(c.btn_copy, dy);
        let btn_folder = shift_rect_y(c.btn_folder, dy);
        let btn_delete = shift_rect_y(c.btn_delete, dy);

        let card_hovered = matches!(
            state.hovered,
            Some(
                HistoryHitTarget::CardOpen(i)
                    | HistoryHitTarget::CardEdit(i)
                    | HistoryHitTarget::CardCopy(i)
                    | HistoryHitTarget::CardReveal(i)
                    | HistoryHitTarget::CardDelete(i)
            ) if i == c.entry_idx
        );

        let is_selected = hist
            .all_entries
            .get(c.entry_idx)
            .map(|e| state.selected_paths.contains(&e.path))
            .unwrap_or(false);

        canvas.draw_rounded_box(
            card,
            sf(7.0),
            if is_selected {
                COL_CAPTURE_BG
            } else {
                COL_CARD
            },
            Some((
                if is_selected {
                    COL_ACCENT
                } else if card_hovered {
                    COL_BTN_BORDER_HOVER
                } else {
                    COL_CARD_BORDER
                },
                if is_selected { border_w * 1.5 } else { border_w },
            )),
        );

        canvas.draw_rounded_box(thumb_well, sf(5.0), COL_SEGMENT_WELL, None);

        if let Some(entry) = hist.all_entries.get(c.entry_idx) {
            if let Some(thumb) = hist.cache.get(&entry.path) {
                let inner_well = RECT {
                    left: thumb_well.left + s(2),
                    top: thumb_well.top + s(2),
                    right: thumb_well.right - s(2),
                    bottom: thumb_well.bottom - s(2),
                };
                blit_thumb_centered(canvas, inner_well, thumb);
            }
        }

        if is_selected {
            let badge = RECT {
                left: thumb_well.left + s(6),
                top: thumb_well.top + s(6),
                right: thumb_well.left + s(24),
                bottom: thumb_well.top + s(24),
            };
            canvas.draw_rounded_box(badge, sf(4.0), COL_ACCENT, None);
        }

        if state.cfg.enable_image_editor_module && btn_edit.right > btn_edit.left {
            let edit_hov = state.hovered == Some(HistoryHitTarget::CardEdit(c.entry_idx));
            let edit_prs = state.pressed == Some(HistoryHitTarget::CardEdit(c.entry_idx));
            if edit_prs {
                canvas.draw_rounded_box_alpha(btn_edit, sf(4.0), COL_OVERLAY_LIGHT, 0.015);
            } else if edit_hov {
                canvas.draw_rounded_box_alpha(btn_edit, sf(4.0), COL_OVERLAY_LIGHT, 0.03);
            }
            draw_icon_pencil(
                canvas,
                (btn_edit.left + btn_edit.right) as f32 * 0.5,
                (btn_edit.top + btn_edit.bottom) as f32 * 0.5,
                sf(0.92),
                if edit_hov || edit_prs {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_SECONDARY
                },
            );
        }

        let copy_hov = state.hovered == Some(HistoryHitTarget::CardCopy(c.entry_idx));
        let copy_prs = state.pressed == Some(HistoryHitTarget::CardCopy(c.entry_idx));
        if copy_prs {
            canvas.draw_rounded_box_alpha(btn_copy, sf(4.0), COL_OVERLAY_LIGHT, 0.015);
        } else if copy_hov {
            canvas.draw_rounded_box_alpha(btn_copy, sf(4.0), COL_OVERLAY_LIGHT, 0.03);
        }
        draw_icon_copy(
            canvas,
            (btn_copy.left + btn_copy.right) as f32 * 0.5,
            (btn_copy.top + btn_copy.bottom) as f32 * 0.5,
            sf(0.92),
            if copy_hov || copy_prs {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            },
        );

        let fold_hov = state.hovered == Some(HistoryHitTarget::CardReveal(c.entry_idx));
        let fold_prs = state.pressed == Some(HistoryHitTarget::CardReveal(c.entry_idx));
        if fold_prs {
            canvas.draw_rounded_box_alpha(btn_folder, sf(4.0), COL_OVERLAY_LIGHT, 0.015);
        } else if fold_hov {
            canvas.draw_rounded_box_alpha(btn_folder, sf(4.0), COL_OVERLAY_LIGHT, 0.03);
        }
        draw_icon_folder(
            canvas,
            (btn_folder.left + btn_folder.right) as f32 * 0.5,
            (btn_folder.top + btn_folder.bottom) as f32 * 0.5,
            sf(0.92),
            if fold_hov || fold_prs {
                COL_TEXT_PRIMARY
            } else {
                COL_TEXT_SECONDARY
            },
        );

        let del_hov = state.hovered == Some(HistoryHitTarget::CardDelete(c.entry_idx));
        let del_prs = state.pressed == Some(HistoryHitTarget::CardDelete(c.entry_idx));
        if del_prs {
            canvas.draw_rounded_box_alpha(btn_delete, sf(4.0), COL_DANGER_TINT, 0.16);
        } else if del_hov {
            canvas.draw_rounded_box_alpha(btn_delete, sf(4.0), COL_DANGER_TINT, 0.09);
        }
        draw_close_x(
            canvas,
            (btn_delete.left + btn_delete.right) as f32 * 0.5,
            (btn_delete.top + btn_delete.bottom) as f32 * 0.5,
            sf(0.85),
            if del_hov || del_prs {
                COL_ERROR_TEXT
            } else {
                COL_TEXT_MUTED
            },
        );
    }

    // Interactive vertical scrollbar when content exceeds viewport height
    if let Some(sb) = state.scrollbar_metrics_for_height(total_h) {
        let sb_active = state.dragging_scrollbar
            || state.hovered == Some(HistoryHitTarget::Scrollbar);
        if sb_active {
            let track_vis = RECT {
                left: sb.thumb_draw.left,
                top: vp.top,
                right: sb.thumb_draw.right,
                bottom: vp.bottom,
            };
            canvas.draw_rounded_box(track_vis, sf(3.0), COL_SEGMENT_WELL, None);
        }
        let thumb_col = if state.dragging_scrollbar {
            COL_TEXT_SECONDARY
        } else if state.hovered == Some(HistoryHitTarget::Scrollbar) {
            COL_TEXT_MUTED
        } else {
            COL_TEXT_DIM
        };
        canvas.draw_rounded_box(sb.thumb_draw, sf(3.0), thumb_col, None);
    }
}

pub(super) unsafe fn draw_history_body_text(mem_dc: HDC, state: &HistoryWindowState) {
    let lay = &state.layout;
    let s = |px: i32| lay.scale(px);
    let vp = lay.viewport;
    let hist = &state.history;
    let query = hist.search_query.as_str();

    let search_text_rect = RECT {
        left: lay.search_box.left + s(24),
        top: lay.search_box.top,
        right: if query.is_empty() {
            lay.search_box.right - s(8)
        } else {
            lay.btn_search_clear.left - s(4)
        },
        bottom: lay.search_box.bottom,
    };
    if query.is_empty() {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            if hist.search_focused {
                COL_TEXT_MUTED
            } else {
                COL_TEXT_DIM
            },
            search_text_rect,
            "Поиск по файлу, дате или процессу...",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_PRIMARY,
            search_text_rect,
            query,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    draw_text_line(
        mem_dc,
        state.fonts.small,
        if state.hovered == Some(HistoryHitTarget::OpenFolder) {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_SECONDARY
        },
        lay.btn_open_dir,
        "Открыть папку",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    if hist.all_entries.is_empty() {
        draw_text_line(
            mem_dc,
            state.fonts.body,
            COL_TEXT_MUTED,
            RECT {
                left: vp.left + s(16),
                top: vp.top + s(18),
                right: vp.right - s(16),
                bottom: vp.top + s(44),
            },
            "Скриншоты пока не найдены",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_DIM,
            RECT {
                left: vp.left + s(16),
                top: vp.top + s(44),
                right: vp.right - s(16),
                bottom: vp.top + s(66),
            },
            "Нажмите PrintScreen, чтобы сделать снимок и увидеть его здесь.",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        return;
    }

    if hist.filtered_indices.is_empty() {
        draw_text_line(
            mem_dc,
            state.fonts.body,
            COL_TEXT_MUTED,
            RECT {
                left: vp.left + s(16),
                top: vp.top + s(18),
                right: vp.right - s(16),
                bottom: vp.top + s(44),
            },
            "Ничего не найдено",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_DIM,
            RECT {
                left: vp.left + s(16),
                top: vp.top + s(44),
                right: vp.right - s(16),
                bottom: vp.top + s(66),
            },
            "Измените запрос или нажмите Esc для сброса поиска.",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        return;
    }

    let headers = &state.grid_cache.headers;
    let cards = &state.grid_cache.cards;
    let dy = vp.top - hist.scroll_y;

    let saved = SaveDC(mem_dc);
    let _ = IntersectClipRect(mem_dc, vp.left, vp.top, vp.right, vp.bottom);

    for hdr in headers {
        let r = RECT {
            left: vp.left + s(2),
            top: hdr.y + dy,
            right: vp.right - s(14),
            bottom: hdr.y + hdr.h + dy,
        };
        if r.bottom <= vp.top || r.top >= vp.bottom {
            continue;
        }
        draw_text_line(
            mem_dc,
            state.fonts.section,
            COL_TEXT_SECONDARY,
            r,
            &hdr.label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    for c in cards {
        let card = shift_rect_y(c.card, dy);
        if card.bottom <= vp.top || card.top >= vp.bottom {
            continue;
        }
        let Some(entry) = hist.all_entries.get(c.entry_idx) else {
            continue;
        };

        let title = shift_rect_y(c.title, dy);
        let thumb_well = shift_rect_y(c.thumb_well, dy);

        let proc_display = if entry.process_label.is_empty() {
            entry.file_name.as_str()
        } else if entry.process_label.eq_ignore_ascii_case("unknown") {
            "Рабочий стол"
        } else {
            entry.process_label.as_str()
        };
        let time_short = if entry.time_label.len() >= 5
            && entry.time_label.is_char_boundary(5)
            && entry.time_label.as_bytes()[2] == b':'
        {
            &entry.time_label[..5]
        } else {
            entry.time_label.as_str()
        };

        let inset = s(2);
        let time_w = measure_text_width(mem_dc, state.fonts.small, time_short);
        let time_rect = RECT {
            left: (title.right - inset - time_w - s(2)).max(title.left + inset),
            top: title.top,
            right: title.right - inset,
            bottom: title.bottom,
        };
        let proc_rect = RECT {
            left: title.left + inset,
            top: title.top,
            right: (time_rect.left - s(8)).max(title.left + inset),
            bottom: title.bottom,
        };
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_PRIMARY,
            proc_rect,
            proc_display,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            state.fonts.small,
            COL_TEXT_MUTED,
            time_rect,
            time_short,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        if !hist.cache.contains_key(&entry.path) {
            draw_text_line(
                mem_dc,
                state.fonts.small,
                COL_TEXT_DIM,
                thumb_well,
                "Загрузка…",
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        if state.selected_paths.contains(&entry.path) {
            let badge = RECT {
                left: thumb_well.left + s(6),
                top: thumb_well.top + s(6),
                right: thumb_well.left + s(24),
                bottom: thumb_well.top + s(24),
            };
            draw_text_line(
                mem_dc,
                state.fonts.small,
                color(255, 255, 255),
                badge,
                "✓",
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }

    let _ = RestoreDC(mem_dc, saved);
}
