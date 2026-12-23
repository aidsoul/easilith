use super::*;

/// Renders the overlay into a reusable 32-bit top-down DIB with an anti-aliased 18 DIP rounded
/// contour and commits position, size, and premultiplied alpha pixels atomically via
/// `UpdateLayeredWindow`. Surface ownership is moved onto the stack across `UpdateLayeredWindow`
/// so nested window messages can never invalidate the DC/DIB mid-call.
pub(super) unsafe fn present_layered(hwnd: HWND, cell: &RefCell<OverlayState>) {
    let (surface, anchor_x, anchor_y, w, h) = {
        let Ok(mut state) = cell.try_borrow_mut() else {
            return;
        };
        let mut surface = state.layered_surface.take().unwrap_or_default();
        let Some((anchor_x, anchor_y, w, h)) = render_to_layered_dib(&mut surface, &mut state)
        else {
            return;
        };
        (surface, anchor_x, anchor_y, w, h)
    };

    let pt_dst = POINT {
        x: anchor_x,
        y: anchor_y,
    };
    let pt_src = POINT { x: 0, y: 0 };
    let wnd_size = SIZE { cx: w, cy: h };
    let blend = BLENDFUNCTION {
        BlendOp: 0, // AC_SRC_OVER
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: 1, // AC_SRC_ALPHA
    };

    let _ = UpdateLayeredWindow(
        hwnd,
        HDC::default(),
        Some(&pt_dst as *const _),
        Some(&wnd_size as *const _),
        surface.mem_dc,
        Some(&pt_src as *const _),
        COLORREF(0),
        Some(&blend as *const _),
        ULW_ALPHA,
    );

    if let Ok(mut state) = cell.try_borrow_mut() {
        if state.visible {
            state.layered_surface = Some(surface);
        }
    }
}

pub(super) unsafe fn render_to_layered_dib(
    surface: &mut OverlayLayeredSurface,
    state: &mut OverlayState,
) -> Option<(i32, i32, i32, i32)> {
    let w = state.cur_w.max(1);
    let h = state.cur_h.max(1);
    let dpi = state.dpi;

    state.canvas.reset(w, h, COL_MENU_BG);

    let search_h = scale(SEARCH_BAR_H_DIP, dpi);
    let footer_h = scale(FOOTER_H_DIP, dpi);
    let footer_top = h - footer_h;

    // Subtle footer surface strip (clipped to the outer 18 DIP rounded corners in the alpha pass)
    state.canvas.fill_rect(
        RECT {
            left: 0,
            top: footer_top,
            right: w,
            bottom: h,
        },
        COL_BG,
    );

    // Search icon in top-left
    let icon_cx = scale(28, dpi) as f32;
    let icon_cy = (search_h as f32) * 0.5;
    draw_icon_search(
        &mut state.canvas,
        icon_cx,
        icon_cy,
        scalef(1.05, dpi),
        COL_ACCENT,
    );

    // Help '?' button in top-right (mirrors left search-icon margin)
    let help_btn = state.help_button_rect();
    let help_active = state.is_help_active();
    if help_active {
        state.canvas.draw_rounded_box(
            help_btn,
            scalef(7.0, dpi),
            COL_ROW_HOVER,
            Some((COL_ACCENT, scalef(1.15, dpi).max(1.0))),
        );
    } else if state.help_btn_hovered {
        state
            .canvas
            .draw_rounded_box(help_btn, scalef(7.0, dpi), COL_CARD_ROW_HOVER, None);
    }

    // Hairline dividers
    state.canvas.draw_hline(0, w, search_h, COL_DIVIDER);
    state.canvas.draw_hline(0, w, footer_top - 1, COL_DIVIDER);

    // Draw result rows (shapes + lazily extracted icons)
    let icon_px = scale(24, dpi);
    let icon_pad_l = scale(14, dpi);
    let row_radius = scalef(10.0, dpi);
    let accent_bar_w = scale(3, dpi).max(2);

    for slot in &state.row_slots {
        let idx = slot.result_idx;
        let is_selected = idx == state.selected_idx;
        let is_hovered = state.hovered_idx == Some(idx);

        if is_selected {
            state
                .canvas
                .draw_rounded_box(slot.rect, row_radius, COL_ROW_HOVER, None);
            let pill_pad_y = scale(10, dpi);
            state.canvas.draw_rounded_box(
                RECT {
                    left: slot.rect.left + scale(2, dpi),
                    top: slot.rect.top + pill_pad_y,
                    right: slot.rect.left + scale(2, dpi) + accent_bar_w,
                    bottom: slot.rect.bottom - pill_pad_y,
                },
                scalef(1.5, dpi),
                COL_ACCENT,
                None,
            );
        } else if is_hovered {
            state
                .canvas
                .draw_rounded_box(slot.rect, row_radius, COL_CARD_ROW_HOVER, None);
        }

        if let Some(item) = state.results.get(idx) {
            let ix = slot.rect.left + icon_pad_l;
            let iy = slot.rect.top + (slot.rect.bottom - slot.rect.top - icon_px) / 2;
            let cx = (ix + icon_px / 2) as f32;
            let cy = (iy + icon_px / 2) as f32;
            match item.kind {
                ItemKind::Color => {
                    let c = item.color_swatch.unwrap_or(0x808080);
                    let swatch_col = COLORREF(rgb(
                        ((c >> 16) & 0xFF) as u8,
                        ((c >> 8) & 0xFF) as u8,
                        (c & 0xFF) as u8,
                    ));
                    state.canvas.draw_rounded_box(
                        RECT {
                            left: ix + scale(2, dpi),
                            top: iy + scale(2, dpi),
                            right: ix + icon_px - scale(2, dpi),
                            bottom: iy + icon_px - scale(2, dpi),
                        },
                        scalef(5.0, dpi),
                        swatch_col,
                        Some((COL_MENU_BORDER, scalef(1.1, dpi).max(1.0))),
                    );
                }
                ItemKind::Calculator => {
                    draw_icon_calc(&mut state.canvas, ix, iy, icon_px, dpi);
                }
                ItemKind::Command | ItemKind::Action => {
                    draw_icon_command(&mut state.canvas, ix, iy, icon_px, dpi);
                }
                ItemKind::Url => {
                    draw_icon_globe(&mut state.canvas, cx, cy, scalef(1.05, dpi), COL_ACCENT);
                }
                ItemKind::Bookmark => {
                    draw_icon_bookmark(&mut state.canvas, ix, iy, icon_px, dpi);
                }
                ItemKind::Snippet | ItemKind::Clipboard => {
                    draw_icon_file(&mut state.canvas, ix, iy, icon_px, dpi);
                }
                ItemKind::HelpPrefix => match item.path_orig.as_str() {
                    "= " => draw_icon_calc(&mut state.canvas, ix, iy, icon_px, dpi),
                    "> " => draw_icon_command(&mut state.canvas, ix, iy, icon_px, dpi),
                    "app:" => draw_icon_apps(&mut state.canvas, ix, iy, icon_px, dpi),
                    "file:" | "cb:" => draw_icon_file(&mut state.canvas, ix, iy, icon_px, dpi),
                    "bm:" => draw_icon_bookmark(&mut state.canvas, ix, iy, icon_px, dpi),
                    "dir:" | r"~\" => draw_icon_folder(
                        &mut state.canvas,
                        cx,
                        cy,
                        scalef(1.15, dpi),
                        COL_ACCENT,
                    ),
                    "win:" => draw_icon_windows(
                        &mut state.canvas,
                        cx,
                        cy,
                        scalef(1.15, dpi),
                        COL_ACCENT,
                    ),
                    _ => draw_icon_search(
                        &mut state.canvas,
                        cx,
                        cy,
                        scalef(1.0, dpi),
                        COL_ACCENT,
                    ),
                },
                _ => {
                    if let Some(icon) =
                        state.icon_cache.get_or_load(&item.path_orig, item.kind)
                    {
                        state
                            .canvas
                            .draw_rgba(ix, iy, icon.width, icon.height, &icon.rgba);
                    } else {
                        // Fallback vector glyph when Shell icon is unavailable.
                        match item.kind {
                            ItemKind::Folder => {
                                draw_icon_folder(
                                    &mut state.canvas,
                                    cx,
                                    cy,
                                    scalef(1.15, dpi),
                                    COL_ACCENT,
                                );
                            }
                            ItemKind::OpenWindow => {
                                draw_icon_windows(
                                    &mut state.canvas,
                                    cx,
                                    cy,
                                    scalef(1.15, dpi),
                                    COL_ACCENT,
                                );
                            }
                            _ => {
                                state.canvas.draw_rounded_box(
                                    RECT {
                                        left: ix + scale(2, dpi),
                                        top: iy + scale(2, dpi),
                                        right: ix + icon_px - scale(2, dpi),
                                        bottom: iy + icon_px - scale(2, dpi),
                                    },
                                    scalef(4.0, dpi),
                                    COL_MENU_BORDER,
                                    None,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // Ensure reusable 32-bit top-down DIB section for GDI ClearType text + per-pixel alpha rounding
    if !surface.ensure(w, h) {
        return None;
    }
    let mem_dc = surface.mem_dc;
    let bits_ptr = surface.bits_ptr;

    let pixel_count = (w as usize) * (h as usize);
    std::ptr::copy_nonoverlapping(
        state.canvas.pixels.as_ptr(),
        bits_ptr.cast::<u32>(),
        pixel_count.min(state.canvas.pixels.len()),
    );

    // 1. Search query text, selection highlight & static caret (zero timer -> 0.0% idle CPU)
    state.clamp_cursor();
    let query_rect = state.query_rect();
    let text_left = query_rect.left;

    if state.query.is_empty() {
        state.query_scroll_x = 0;
        draw_text_line(
            mem_dc,
            state.fonts.search,
            COL_TEXT_DIM,
            query_rect,
            "Поиск приложений и файлов...",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        // Caret at start of placeholder
        let caret_y0 = scale(14, dpi);
        let caret_y1 = search_h - scale(14, dpi);
        fill_rect_brush(
            mem_dc,
            surface.caret_brush,
            text_left,
            caret_y0,
            scale(2, dpi).max(2),
            caret_y1 - caret_y0,
        );
    } else {
        let total_w = measure_text_width(mem_dc, state.fonts.search, &state.query);
        let caret_byte = char_to_byte_idx(&state.query, state.caret_char);
        let caret_w = measure_text_width(mem_dc, state.fonts.search, &state.query[..caret_byte]);
        let avail_w = (query_rect.right - query_rect.left).max(16);
        let caret_margin = scale(4, dpi).max(4);
        let max_vis = (avail_w - caret_margin).max(8);

        if total_w <= max_vis {
            state.query_scroll_x = 0;
        } else {
            if caret_w - state.query_scroll_x > max_vis {
                state.query_scroll_x = caret_w - max_vis;
            } else if caret_w - state.query_scroll_x < 0 {
                state.query_scroll_x = caret_w;
            }
            let max_scroll = (total_w - max_vis).max(0);
            state.query_scroll_x = state.query_scroll_x.clamp(0, max_scroll);
        }
        let scroll_x = state.query_scroll_x;

        let saved_dc = SaveDC(mem_dc);
        let _ = IntersectClipRect(
            mem_dc,
            query_rect.left,
            query_rect.top,
            query_rect.right,
            query_rect.bottom,
        );

        if let Some((sel_s, sel_e)) = state.selection_range() {
            let b0 = char_to_byte_idx(&state.query, sel_s);
            let b1 = char_to_byte_idx(&state.query, sel_e);
            let w0 = measure_text_width(mem_dc, state.fonts.search, &state.query[..b0]);
            let w1 = measure_text_width(mem_dc, state.fonts.search, &state.query[..b1]);
            let sx0 = (query_rect.left - scroll_x + w0).max(query_rect.left);
            let sx1 = (query_rect.left - scroll_x + w1).min(query_rect.right);
            if sx1 > sx0 {
                fill_rect_brush(
                    mem_dc,
                    surface.sel_brush,
                    sx0,
                    scale(12, dpi),
                    sx1 - sx0,
                    search_h - scale(24, dpi),
                );
            }
        }

        let draw_rect = RECT {
            left: query_rect.left - scroll_x,
            top: query_rect.top,
            right: query_rect.left - scroll_x + total_w + scale(12, dpi),
            bottom: query_rect.bottom,
        };
        draw_text_line(
            mem_dc,
            state.fonts.search,
            COL_TEXT_PRIMARY,
            draw_rect,
            &state.query,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        if state.selection_range().is_none() {
            let caret_x = (query_rect.left - scroll_x + caret_w)
                .clamp(query_rect.left, query_rect.right - scale(2, dpi).max(2));
            let caret_y0 = scale(14, dpi);
            let caret_y1 = search_h - scale(14, dpi);
            fill_rect_brush(
                mem_dc,
                surface.caret_brush,
                caret_x,
                caret_y0,
                scale(2, dpi).max(2),
                caret_y1 - caret_y0,
            );
        }

        if saved_dc != 0 {
            let _ = RestoreDC(mem_dc, saved_dc);
        }
    }

    if state.indexing_flag.load(Ordering::Relaxed) {
        draw_text_line(
            mem_dc,
            state.fonts.footer,
            COL_TEXT_MUTED,
            RECT {
                left: help_btn.left - scale(96, dpi),
                top: 0,
                right: help_btn.left - scale(8, dpi),
                bottom: search_h,
            },
            "Индексация...",
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // '?' glyph inside the help button
    draw_text_line(
        mem_dc,
        state.fonts.item_name_bold,
        if help_active {
            COL_ACCENT
        } else if state.help_btn_hovered {
            COL_TEXT_PRIMARY
        } else {
            COL_TEXT_MUTED
        },
        help_btn,
        "?",
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // 2. Results list or empty hint
    if state.results.is_empty() {
        let trimmed_q = state.query.trim();
        let empty_msg = if trimmed_q.is_empty() {
            if state.indexing_flag.load(Ordering::Relaxed) {
                "Индексация приложений и файлов..."
            } else {
                "Начните вводить название или нажмите ? для списка префиксов"
            }
        } else if path_browser::is_path_query(trimmed_q) {
            "Папка не найдена или нет доступа"
        } else if trimmed_q.starts_with('>') {
            "Команда не найдена (lock, sleep, kill, history, ocr, play, reboot, shutdown)"
        } else if trimmed_q == "=" {
            "Введите выражение, единицы (25 c to f) или dev-утилиту (uuid, ts, b64, sha256)"
        } else if trimmed_q.starts_with('=') {
            "Не удалось вычислить выражение"
        } else if parse_search_filter(trimmed_q).0 == SearchFilter::Windows {
            "Открытые окна не найдены"
        } else if parse_search_filter(trimmed_q).0 == SearchFilter::Bookmarks {
            "Закладки браузеров не найдены"
        } else if parse_search_filter(trimmed_q).0 == SearchFilter::Clipboard {
            let enabled = state
                .clipboard_store
                .read()
                .ok()
                .is_some_and(|g| g.is_some());
            if enabled {
                "История буфера обмена пуста"
            } else {
                "Модуль «История буфера обмена» выключен в настройках"
            }
        } else {
            "Ничего не найдено"
        };
        draw_text_line(
            mem_dc,
            state.fonts.item_name,
            COL_TEXT_MUTED,
            RECT {
                left: scale(20, dpi),
                top: search_h + 1,
                right: w - scale(20, dpi),
                bottom: search_h + 1 + scale(EMPTY_HINT_H_DIP, dpi),
            },
            empty_msg,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    } else {
        let mut prev_section: Option<ResultSection> = None;
        for slot in &state.row_slots {
            let Some(item) = state.results.get(slot.result_idx) else {
                continue;
            };
            if item.section != ResultSection::None && prev_section != Some(item.section) {
                let custom_action_hdr: Option<String> =
                    if item.section == ResultSection::Actions {
                        state
                            .action_target
                            .as_ref()
                            .map(|t| format!("ДЕЙСТВИЯ · {}", t.name_orig))
                    } else {
                        None
                    };
                let hdr_label = match item.section {
                    ResultSection::FrequentApps => "ЧАСТЫЕ ПРИЛОЖЕНИЯ",
                    ResultSection::RecentFiles => "НЕДАВНИЕ ФАЙЛЫ",
                    ResultSection::HelpPrefixes => "РЕЖИМЫ И ПРЕФИКСЫ",
                    ResultSection::PathBrowse => "ОБЗОР ПУТИ",
                    ResultSection::Bookmarks => "ЗАКЛАДКИ",
                    ResultSection::Actions => custom_action_hdr.as_deref().unwrap_or("ДЕЙСТВИЯ"),
                    ResultSection::None => "",
                };
                let hdr_h = scale(SECTION_HDR_H_DIP, dpi);
                draw_text_line(
                    mem_dc,
                    state.fonts.section,
                    COL_TEXT_MUTED,
                    RECT {
                        left: scale(18, dpi),
                        top: slot.rect.top - hdr_h,
                        right: w - scale(18, dpi),
                        bottom: slot.rect.top,
                    },
                    hdr_label,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
                prev_section = Some(item.section);
            }

            let is_selected = slot.result_idx == state.selected_idx;
            let show_alt_hint = !is_selected && slot.result_idx < 9;
            let text_x = slot.rect.left + icon_pad_l + icon_px + scale(12, dpi);
            let badge_w = if is_selected {
                scale(112, dpi)
            } else if show_alt_hint {
                scale(50, dpi)
            } else {
                scale(12, dpi)
            };
            let text_right = slot.rect.right - badge_w;
            let mid_y = slot.rect.top + scale(24, dpi);

            let name_rect = RECT {
                left: text_x,
                top: slot.rect.top + scale(4, dpi),
                right: text_right,
                bottom: mid_y,
            };
            draw_highlighted_name(
                mem_dc,
                state.fonts.item_name,
                state.fonts.item_name_bold,
                name_rect,
                &item.name_orig,
                &item.match_positions,
                if is_selected {
                    COL_TEXT_PRIMARY
                } else {
                    COL_TEXT_SECONDARY
                },
                COL_ACCENT,
            );

            draw_text_line(
                mem_dc,
                state.fonts.item_sub,
                COL_TEXT_MUTED,
                RECT {
                    left: text_x,
                    top: mid_y - scale(1, dpi),
                    right: text_right,
                    bottom: slot.rect.bottom - scale(4, dpi),
                },
                &item.subtitle,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_PATH_ELLIPSIS,
            );

            if is_selected {
                let kind_label = if matches!(item.kind, ItemKind::HelpPrefix | ItemKind::Action)
                    && !item.path_key.is_empty()
                {
                    item.path_key.as_str()
                } else {
                    item.kind.display_label()
                };
                draw_text_line(
                    mem_dc,
                    state.fonts.footer,
                    COL_TEXT_DIM,
                    RECT {
                        left: text_right + scale(4, dpi),
                        top: slot.rect.top,
                        right: slot.rect.right - scale(12, dpi),
                        bottom: slot.rect.bottom,
                    },
                    kind_label,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            } else if show_alt_hint {
                const ALT_HINTS: [&str; 9] = [
                    "Alt+1", "Alt+2", "Alt+3", "Alt+4", "Alt+5", "Alt+6", "Alt+7", "Alt+8", "Alt+9",
                ];
                draw_text_line(
                    mem_dc,
                    state.fonts.footer,
                    COL_TEXT_DIM,
                    RECT {
                        left: text_right + scale(2, dpi),
                        top: slot.rect.top,
                        right: slot.rect.right - scale(12, dpi),
                        bottom: slot.rect.bottom,
                    },
                    ALT_HINTS[slot.result_idx],
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
        }
    }

    // 3. Optional inline status notice (e.g., lazy deletion of stale file)
    if let Some(ref notice) = state.status_notice {
        let notice_h = scale(NOTICE_H_DIP, dpi);
        draw_text_line(
            mem_dc,
            state.fonts.item_sub,
            COL_WARNING_TEXT,
            RECT {
                left: scale(18, dpi),
                top: footer_top - 1 - notice_h,
                right: w - scale(18, dpi),
                bottom: footer_top - 1,
            },
            notice,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }

    // 4. Context-aware footer keyboard shortcut legend
    let footer_hint = if state.action_target.is_some() {
        "Enter  Выполнить   ·   Alt+1..9  Быстро   ·   Esc / Backspace  Назад"
    } else if help_active {
        "Enter / Tab  Выбрать префикс   ·   Alt+↑↓  История   ·   Esc  Закрыть"
    } else {
        match state.results.get(state.selected_idx).map(|r| r.kind) {
            Some(ItemKind::Calculator | ItemKind::Color | ItemKind::Snippet) => {
                "Enter  Копировать   ·   Ctrl+C  Без закрытия   ·   Alt+↑↓  История   ·   Esc  Закрыть"
            }
            Some(ItemKind::Clipboard) => {
                "Enter  Копировать   ·   Ctrl+C  Без закрытия   ·   Shift+Del  Удалить   ·   Esc  Закрыть"
            }
            Some(ItemKind::Command) => "Enter  Выполнить   ·   Alt+1..9  Быстро   ·   Esc  Закрыть",
            Some(ItemKind::Url | ItemKind::Bookmark) => {
                "Enter  Открыть   ·   Ctrl+C  Ссылка   ·   Ctrl+. / ПКМ  Меню   ·   Esc  Закрыть"
            }
            Some(ItemKind::UwpApp) => {
                "Enter  Открыть   ·   Shift+Del  Забыть   ·   Ctrl+. / ПКМ  Меню   ·   Esc  Закрыть"
            }
            Some(ItemKind::Folder) => {
                "Enter  Открыть   ·   Tab  Обзор   ·   Ctrl+T  Терминал   ·   Ctrl+C  Путь   ·   Ctrl+.  Меню"
            }
            Some(ItemKind::OpenWindow) => {
                "Enter  Окно   ·   Ctrl+Enter  Папка   ·   Ctrl+K  Завершить   ·   Ctrl+. / ПКМ  Меню"
            }
            Some(ItemKind::DesktopApp) => {
                "Enter  Запуск   ·   Ctrl+Enter  Папка   ·   Ctrl+K  Завершить   ·   Ctrl+. / ПКМ  Меню"
            }
            _ => "Enter  Открыть   ·   Ctrl+Enter  Папка   ·   Ctrl+T  Терминал   ·   Ctrl+C  Путь   ·   Ctrl+.  Меню",
        }
    };
    draw_text_line(
        mem_dc,
        state.fonts.footer,
        COL_TEXT_MUTED,
        RECT {
            left: scale(18, dpi),
            top: footer_top,
            right: w - scale(18, dpi),
            bottom: h,
        },
        footer_hint,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    let _ = GdiFlush();

    // Apply smooth anti-aliased rounded window mask + crisp rounded border and premultiply alpha.
    let dib_pixels = std::slice::from_raw_parts_mut(bits_ptr.cast::<u32>(), pixel_count);
    let radius = scalef(WINDOW_RADIUS_DIP, dpi);
    let border_w = scalef(1.15, dpi).max(1.0);
    apply_rounded_window_mask(dib_pixels, w, h, radius, border_w, COL_MENU_BORDER);

    Some((state.anchor_x, state.anchor_y, w, h))
}

/// Applies an anti-aliased rounded-rectangle SDF mask with a crisp outer border and
/// premultiplied BGRA alpha directly onto the 32-bit top-down DIB pixels.
pub(super) fn apply_rounded_window_mask(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    radius: f32,
    border_w: f32,
    border_col: COLORREF,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    let w_usize = w as usize;
    let half_w = w as f32 * 0.5;
    let half_h = h as f32 * 0.5;
    let r = radius.min(half_w).min(half_h).max(1.0);
    let inner_x = (half_w - r).max(0.0);
    let inner_y = (half_h - r).max(0.0);
    let inner_solid_thresh = -(border_w + 0.75);

    let br = (border_col.0 & 0xFF) as f32;
    let bg = ((border_col.0 >> 8) & 0xFF) as f32;
    let bb = ((border_col.0 >> 16) & 0xFF) as f32;

    let blend_edge_px = |px_slot: &mut u32, d: f32| {
        if d <= inner_solid_thresh {
            *px_slot = (*px_slot & 0x00FF_FFFF) | 0xFF00_0000;
        } else if d >= 0.5 {
            *px_slot = 0;
        } else {
            let cov = (0.5 - d).clamp(0.0, 1.0);
            let border_t = (d + border_w + 0.5).clamp(0.0, 1.0);
            let raw = *px_slot;
            let src_r = ((raw >> 16) & 0xFF) as f32;
            let src_g = ((raw >> 8) & 0xFF) as f32;
            let src_b = (raw & 0xFF) as f32;

            let inv_bt = 1.0 - border_t;
            let r_out = (src_r * inv_bt + br * border_t) * cov;
            let g_out = (src_g * inv_bt + bg * border_t) * cov;
            let b_out = (src_b * inv_bt + bb * border_t) * cov;
            let a_u8 = (cov * 255.0 + 0.5) as u32;
            let r_u8 = (r_out + 0.5).clamp(0.0, 255.0) as u32;
            let g_u8 = (g_out + 0.5).clamp(0.0, 255.0) as u32;
            let b_u8 = (b_out + 0.5).clamp(0.0, 255.0) as u32;

            *px_slot = (a_u8 << 24) | (r_u8 << 16) | (g_u8 << 8) | b_u8;
        }
    };

    let solid_edge_x = ((border_w + 1.0).ceil() as usize).min(w_usize / 2);
    let corner_span_x = ((r + border_w + 1.0).ceil() as usize).min(w_usize / 2);

    for y in 0..h {
        let py = (y as f32 + 0.5 - half_h).abs() - inner_y;
        let row = &mut pixels[(y as usize) * w_usize..((y + 1) as usize) * w_usize];

        if py <= 0.0 {
            // Straight vertical sides: py <= 0, so d = px - r (zero hypotf calls).
            let mid_start = solid_edge_x;
            let mid_end = w_usize.saturating_sub(solid_edge_x).max(mid_start);

            for (x, px_slot) in row[..mid_start].iter_mut().enumerate() {
                let px = (x as f32 + 0.5 - half_w).abs() - inner_x;
                let d = px.max(py) - r;
                blend_edge_px(px_slot, d);
            }
            if py - r <= inner_solid_thresh {
                for px_slot in &mut row[mid_start..mid_end] {
                    *px_slot = (*px_slot & 0x00FF_FFFF) | 0xFF00_0000;
                }
            } else {
                let d = py - r;
                for px_slot in &mut row[mid_start..mid_end] {
                    blend_edge_px(px_slot, d);
                }
            }
            for (offset, px_slot) in row[mid_end..].iter_mut().enumerate() {
                let x = mid_end + offset;
                let px = (x as f32 + 0.5 - half_w).abs() - inner_x;
                let d = px.max(py) - r;
                blend_edge_px(px_slot, d);
            }
        } else {
            // Top / bottom corner bands: only the left/right corner squares need hypotf.
            let mid_start = corner_span_x;
            let mid_end = w_usize.saturating_sub(corner_span_x).max(mid_start);

            for (x, px_slot) in row[..mid_start].iter_mut().enumerate() {
                let px = (x as f32 + 0.5 - half_w).abs() - inner_x;
                let d = (px.max(0.0).hypot(py) + px.max(py).min(0.0)) - r;
                blend_edge_px(px_slot, d);
            }
            let mid_d = py - r;
            if mid_d <= inner_solid_thresh {
                for px_slot in &mut row[mid_start..mid_end] {
                    *px_slot = (*px_slot & 0x00FF_FFFF) | 0xFF00_0000;
                }
            } else {
                for px_slot in &mut row[mid_start..mid_end] {
                    blend_edge_px(px_slot, mid_d);
                }
            }
            for (offset, px_slot) in row[mid_end..].iter_mut().enumerate() {
                let x = mid_end + offset;
                let px = (x as f32 + 0.5 - half_w).abs() - inner_x;
                let d = (px.max(0.0).hypot(py) + px.max(py).min(0.0)) - r;
                blend_edge_px(px_slot, d);
            }
        }
    }
}

unsafe fn fill_rect_brush(hdc: HDC, brush: HBRUSH, x: i32, y: i32, w: i32, h: i32) {
    if !brush.0.is_null() {
        let r = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        let _ = FillRect(hdc, &r, brush);
    }
}

pub(super) fn draw_icon_calc(canvas: &mut Canvas, ix: i32, iy: i32, icon_px: i32, dpi: i32) {
    let pad = scale(1, dpi);
    canvas.draw_rounded_box(
        RECT {
            left: ix + pad,
            top: iy + pad,
            right: ix + icon_px - pad,
            bottom: iy + icon_px - pad,
        },
        scalef(5.0, dpi),
        COL_BG,
        Some((COL_MENU_BORDER, scalef(1.0, dpi).max(1.0))),
    );
    let cx = (ix + icon_px / 2) as f32;
    let cy = (iy + icon_px / 2) as f32;
    let half_w = scalef(4.5, dpi);
    let off_y = scalef(2.4, dpi);
    let stroke = scalef(1.6, dpi).max(1.2);
    canvas.draw_segment(cx - half_w, cy - off_y, cx + half_w, cy - off_y, stroke, COL_ACCENT);
    canvas.draw_segment(cx - half_w, cy + off_y, cx + half_w, cy + off_y, stroke, COL_ACCENT);
}

pub(super) fn draw_icon_command(canvas: &mut Canvas, ix: i32, iy: i32, icon_px: i32, dpi: i32) {
    let pad = scale(1, dpi);
    canvas.draw_rounded_box(
        RECT {
            left: ix + pad,
            top: iy + pad,
            right: ix + icon_px - pad,
            bottom: iy + icon_px - pad,
        },
        scalef(5.0, dpi),
        COL_BG,
        Some((COL_MENU_BORDER, scalef(1.0, dpi).max(1.0))),
    );
    let cx = (ix + icon_px / 2) as f32;
    let cy = (iy + icon_px / 2) as f32;
    let sc = scalef(1.0, dpi);
    let stroke = (1.5 * sc).max(1.2);
    // `>` prompt glyph
    canvas.draw_segment(cx - 4.4 * sc, cy - 3.2 * sc, cx - 0.8 * sc, cy, stroke, COL_ACCENT);
    canvas.draw_segment(cx - 0.8 * sc, cy, cx - 4.4 * sc, cy + 3.2 * sc, stroke, COL_ACCENT);
    // `_` cursor glyph
    canvas.draw_segment(cx + 0.8 * sc, cy + 3.2 * sc, cx + 4.8 * sc, cy + 3.2 * sc, stroke, COL_ACCENT);
}

pub(super) fn draw_icon_globe(canvas: &mut Canvas, cx: f32, cy: f32, sc: f32, col: COLORREF) {
    let r = 7.4 * sc;
    let stroke = (1.25 * sc).max(1.05);
    canvas.draw_circle_ring(cx, cy, r, stroke, col);
    // Equator + vertical meridian + latitude lines
    canvas.draw_segment(cx - r + 0.8 * sc, cy, cx + r - 0.8 * sc, cy, stroke * 0.9, col);
    canvas.draw_segment(cx, cy - r + 0.8 * sc, cx, cy + r - 0.8 * sc, stroke * 0.9, col);
    canvas.draw_segment(
        cx - r * 0.72,
        cy - r * 0.45,
        cx + r * 0.72,
        cy - r * 0.45,
        stroke * 0.8,
        col,
    );
    canvas.draw_segment(
        cx - r * 0.72,
        cy + r * 0.45,
        cx + r * 0.72,
        cy + r * 0.45,
        stroke * 0.8,
        col,
    );
}

pub(super) fn draw_icon_apps(canvas: &mut Canvas, ix: i32, iy: i32, icon_px: i32, dpi: i32) {
    let pad = scale(1, dpi);
    canvas.draw_rounded_box(
        RECT {
            left: ix + pad,
            top: iy + pad,
            right: ix + icon_px - pad,
            bottom: iy + icon_px - pad,
        },
        scalef(5.0, dpi),
        COL_BG,
        Some((COL_MENU_BORDER, scalef(1.0, dpi).max(1.0))),
    );
    let cell = scale(5, dpi).max(4);
    let gap = scale(2, dpi).max(2);
    let grid_w = cell * 2 + gap;
    let ox = ix + (icon_px - grid_w) / 2;
    let oy = iy + (icon_px - grid_w) / 2;
    let rad = scalef(1.4, dpi);
    for row in 0..2 {
        for col in 0..2 {
            let x0 = ox + col * (cell + gap);
            let y0 = oy + row * (cell + gap);
            canvas.draw_rounded_box(
                RECT {
                    left: x0,
                    top: y0,
                    right: x0 + cell,
                    bottom: y0 + cell,
                },
                rad,
                COL_ACCENT,
                None,
            );
        }
    }
}

pub(super) fn draw_icon_file(canvas: &mut Canvas, ix: i32, iy: i32, icon_px: i32, dpi: i32) {
    let pad = scale(1, dpi);
    canvas.draw_rounded_box(
        RECT {
            left: ix + pad,
            top: iy + pad,
            right: ix + icon_px - pad,
            bottom: iy + icon_px - pad,
        },
        scalef(5.0, dpi),
        COL_BG,
        Some((COL_MENU_BORDER, scalef(1.0, dpi).max(1.0))),
    );
    let cx = (ix + icon_px / 2) as f32;
    let cy = (iy + icon_px / 2) as f32;
    let sc = scalef(1.0, dpi);
    let stroke = (1.4 * sc).max(1.1);
    canvas.draw_segment(cx - 4.2 * sc, cy - 3.2 * sc, cx + 4.2 * sc, cy - 3.2 * sc, stroke, COL_ACCENT);
    canvas.draw_segment(cx - 4.2 * sc, cy, cx + 4.2 * sc, cy, stroke, COL_ACCENT);
    canvas.draw_segment(cx - 4.2 * sc, cy + 3.2 * sc, cx + 1.6 * sc, cy + 3.2 * sc, stroke, COL_ACCENT);
}

pub(super) fn draw_icon_bookmark(canvas: &mut Canvas, ix: i32, iy: i32, icon_px: i32, dpi: i32) {
    let pad = scale(1, dpi);
    canvas.draw_rounded_box(
        RECT {
            left: ix + pad,
            top: iy + pad,
            right: ix + icon_px - pad,
            bottom: iy + icon_px - pad,
        },
        scalef(5.0, dpi),
        COL_BG,
        Some((COL_MENU_BORDER, scalef(1.0, dpi).max(1.0))),
    );
    let cx = (ix + icon_px / 2) as f32;
    let cy = (iy + icon_px / 2) as f32;
    let sc = scalef(1.0, dpi);
    let stroke = (1.45 * sc).max(1.15);
    let half_w = 3.6 * sc;
    let top_y = cy - 4.8 * sc;
    let bot_y = cy + 4.8 * sc;
    let notch_y = cy + 2.0 * sc;
    canvas.draw_segment(cx - half_w, top_y, cx + half_w, top_y, stroke, COL_ACCENT);
    canvas.draw_segment(cx - half_w, top_y, cx - half_w, bot_y, stroke, COL_ACCENT);
    canvas.draw_segment(cx + half_w, top_y, cx + half_w, bot_y, stroke, COL_ACCENT);
    canvas.draw_segment(cx - half_w, bot_y, cx, notch_y, stroke, COL_ACCENT);
    canvas.draw_segment(cx, notch_y, cx + half_w, bot_y, stroke, COL_ACCENT);
}

/// Renders `name` with fuzzy-matched character indices highlighted in `accent_col`.
pub(super) unsafe fn draw_highlighted_name(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    normal_font: HFONT,
    bold_font: HFONT,
    rect: RECT,
    name: &str,
    match_positions: &[u16],
    normal_col: COLORREF,
    accent_col: COLORREF,
) {
    if match_positions.is_empty() {
        draw_text_line(
            hdc,
            normal_font,
            normal_col,
            rect,
            name,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        return;
    }

    // Partition `name` into contiguous runs of matched vs unmatched characters.
    let mut cursor_x = rect.left;
    let mut chars = name.char_indices().enumerate().peekable();
    let mut pos_idx = 0usize;

    while let Some((char_i, (byte_start, _))) = chars.next() {
        while pos_idx < match_positions.len() && (match_positions[pos_idx] as usize) < char_i {
            pos_idx += 1;
        }
        let is_hit = pos_idx < match_positions.len()
            && (match_positions[pos_idx] as usize) == char_i;
        if is_hit {
            pos_idx += 1;
        }

        let mut byte_end = name.len();
        while let Some(&(next_char_i, (next_byte, _))) = chars.peek() {
            let next_hit = pos_idx < match_positions.len()
                && (match_positions[pos_idx] as usize) == next_char_i;
            if next_hit != is_hit {
                byte_end = next_byte;
                break;
            }
            if next_hit {
                pos_idx += 1;
            }
            chars.next();
        }

        if cursor_x >= rect.right {
            break;
        }
        let seg = &name[byte_start..byte_end];
        let font = if is_hit { bold_font } else { normal_font };
        let col = if is_hit { accent_col } else { normal_col };
        let seg_w = measure_text_width(hdc, font, seg);
        let seg_rect = RECT {
            left: cursor_x,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        draw_text_line(
            hdc,
            font,
            col,
            seg_rect,
            seg,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        cursor_x += seg_w;
    }
}
