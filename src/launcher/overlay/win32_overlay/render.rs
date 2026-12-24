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
    let card_w = state.cur_w.max(1);
    let card_h = state.cur_h.max(1);
    let dpi = state.dpi;
    let (pad_x, pad_top, pad_bottom) = state.shadow_margins();
    let win_w = card_w + pad_x * 2;
    let win_h = card_h + pad_top + pad_bottom;

    // Ensure reusable 32-bit top-down DIB section early so GDI text measurements for
    // keycap capsules match ClearType rendering pixel-for-pixel.
    if !surface.ensure(win_w, win_h) {
        return None;
    }
    let mem_dc = surface.mem_dc;
    let bits_ptr = surface.bits_ptr;

    let w = card_w;
    let h = card_h;

    state.canvas.reset(w, h, COL_BG);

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
        COL_SIDEBAR_BG,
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
            // Windows 11 navigation rail proportion (matches settings sidebar active indicator).
            let bar_h = scale(18, dpi).min((slot.rect.bottom - slot.rect.top).max(accent_bar_w));
            let bar_top = (slot.rect.top + slot.rect.bottom - bar_h) / 2;
            let bar_left = slot.rect.left + scale(4, dpi);
            state.canvas.draw_rounded_box(
                RECT {
                    left: bar_left,
                    top: bar_top,
                    right: bar_left + accent_bar_w,
                    bottom: bar_top + bar_h,
                },
                accent_bar_w as f32 * 0.5,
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

    // Measure and draw subtle rounded keycap for the selected row's "Enter" hotkey.
    let keycap_col_key = COL_TEXT_PRIMARY;
    let enter_keycap: Option<RECT> = state
        .row_slots
        .iter()
        .find(|slot| slot.result_idx == state.selected_idx)
        .map(|slot| {
            let text_w = measure_text_width(mem_dc, state.fonts.footer_key, "Enter");
            let cap_w = text_w + scale(12, dpi);
            let cap_h = scale(20, dpi);
            let right = slot.rect.right - scale(12, dpi);
            let top = (slot.rect.top + slot.rect.bottom - cap_h) / 2;
            let r = RECT {
                left: right - cap_w,
                top,
                right,
                bottom: top + cap_h,
            };
            state.canvas.draw_rounded_box(
                r,
                scalef(4.5, dpi),
                COL_CARD,
                Some((COL_BTN_BORDER_HOVER, scalef(1.0, dpi).max(1.0))),
            );
            r
        });

    // Measure and draw subtle rounded keycap capsules for the context-aware footer hints.
    let sel_can_kill = state.can_kill_selected();
    let footer_hints: &[(&str, &str)] = if state.action_target.is_some() {
        &[
            ("Enter", "Выполнить"),
            ("Alt+1..9", "Быстро"),
            ("Esc", "Назад"),
        ]
    } else if help_active {
        &[
            ("Enter / Tab", "Выбрать"),
            ("Alt+↑↓", "История"),
            ("Esc", "Закрыть"),
        ]
    } else {
        match state.results.get(state.selected_idx).map(|r| r.kind) {
            Some(ItemKind::Calculator | ItemKind::Color | ItemKind::Snippet) => &[
                ("Enter", "Копировать"),
                ("Ctrl+C", "Без закрытия"),
                ("Alt+↑↓", "История"),
                ("Esc", "Закрыть"),
            ],
            Some(ItemKind::Clipboard) => &[
                ("Enter", "Копировать"),
                ("Ctrl+C", "Без закрытия"),
                ("Shift+Del", "Удалить"),
                ("Esc", "Закрыть"),
            ],
            Some(ItemKind::Command) => &[
                ("Enter", "Выполнить"),
                ("Alt+1..9", "Быстро"),
                ("Esc", "Закрыть"),
            ],
            Some(ItemKind::Url | ItemKind::Bookmark) => &[
                ("Enter", "Открыть"),
                ("Ctrl+C", "Ссылка"),
                ("Ctrl+.", "Меню"),
                ("Esc", "Закрыть"),
            ],
            Some(ItemKind::UwpApp) => &[
                ("Enter", "Открыть"),
                ("Shift+Del", "Забыть"),
                ("Ctrl+.", "Меню"),
                ("Esc", "Закрыть"),
            ],
            Some(ItemKind::Folder) => &[
                ("Enter", "Открыть"),
                ("Tab", "Обзор"),
                ("Ctrl+T", "Терминал"),
                ("Ctrl+C", "Путь"),
                ("Ctrl+.", "Меню"),
            ],
            Some(ItemKind::OpenWindow) => {
                if sel_can_kill {
                    &[
                        ("Enter", "Окно"),
                        ("Ctrl+Enter", "Папка"),
                        ("Ctrl+K", "Завершить"),
                        ("Ctrl+.", "Меню"),
                    ]
                } else {
                    &[
                        ("Enter", "Окно"),
                        ("Ctrl+Enter", "Папка"),
                        ("Ctrl+.", "Меню"),
                        ("Esc", "Закрыть"),
                    ]
                }
            }
            Some(ItemKind::DesktopApp) => {
                if sel_can_kill {
                    &[
                        ("Enter", "Запуск"),
                        ("Ctrl+Enter", "Папка"),
                        ("Ctrl+K", "Завершить"),
                        ("Ctrl+.", "Меню"),
                    ]
                } else {
                    &[
                        ("Enter", "Запуск"),
                        ("Ctrl+Enter", "Папка"),
                        ("Ctrl+.", "Меню"),
                        ("Esc", "Закрыть"),
                    ]
                }
            }
            _ => &[
                ("Enter", "Открыть"),
                ("Ctrl+Enter", "Папка"),
                ("Ctrl+T", "Терминал"),
                ("Ctrl+C", "Путь"),
                ("Ctrl+.", "Меню"),
            ],
        }
    };

    let footer_max_x = w - scale(16, dpi);
    let cap_h = scale(18, dpi);
    let cap_top = footer_top + (footer_h - cap_h) / 2;
    let cap_pad_x = scale(5, dpi);
    let key_label_gap = scale(5, dpi);
    let group_gap = scale(14, dpi);
    let mut hint_layout: Vec<(RECT, RECT, &str, &str)> = Vec::with_capacity(footer_hints.len());
    let mut fx = scale(16, dpi);
    for &(key, label) in footer_hints {
        let kw = measure_text_width(mem_dc, state.fonts.footer_key, key);
        let lw = measure_text_width(mem_dc, state.fonts.footer, label);
        let cap_w = kw + cap_pad_x * 2;
        let label_left = fx + cap_w + key_label_gap;
        let label_right = label_left + lw;
        if label_right > footer_max_x && !hint_layout.is_empty() {
            break;
        }
        let cap_rect = RECT {
            left: fx,
            top: cap_top,
            right: fx + cap_w,
            bottom: cap_top + cap_h,
        };
        let label_rect = RECT {
            left: label_left,
            top: footer_top,
            right: label_right.min(footer_max_x),
            bottom: h,
        };
        state.canvas.draw_rounded_box(
            cap_rect,
            scalef(4.0, dpi),
            COL_CARD,
            Some((COL_BTN_BORDER, scalef(1.0, dpi).max(1.0))),
        );
        hint_layout.push((cap_rect, label_rect, key, label));
        fx = label_right + group_gap;
    }

    // Copy card canvas pixels into the centered sub-rect of the larger shadow DIB.
    let win_pixel_count = (win_w as usize) * (win_h as usize);
    let dst_slice = std::slice::from_raw_parts_mut(bits_ptr.cast::<u32>(), win_pixel_count);
    let cw_usize = card_w as usize;
    let ww_usize = win_w as usize;
    for row in 0..(card_h as usize) {
        let src_off = row * cw_usize;
        let dst_off = ((pad_top as usize) + row) * ww_usize + (pad_x as usize);
        dst_slice[dst_off..dst_off + cw_usize]
            .copy_from_slice(&state.canvas.pixels[src_off..src_off + cw_usize]);
    }

    // Shift GDI viewport origin into card-local coordinates for all ClearType text drawing.
    let outer_saved_dc = SaveDC(mem_dc);
    let _ = SetViewportOrgEx(mem_dc, pad_x, pad_top, None);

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
            let (is_running, _) = state
                .row_run_states
                .get(slot.result_idx)
                .copied()
                .unwrap_or((false, false));
            let text_x = slot.rect.left + icon_pad_l + icon_px + scale(12, dpi);
            let badge_w = if is_selected || show_alt_hint {
                scale(58, dpi)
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

            let (sub_text, sub_col) = if item.kind == ItemKind::DesktopApp && is_running {
                ("Запущено", COL_SUCCESS_TEXT)
            } else {
                (item.subtitle.as_str(), COL_TEXT_MUTED)
            };
            draw_text_line(
                mem_dc,
                state.fonts.item_sub,
                sub_col,
                RECT {
                    left: text_x,
                    top: mid_y - scale(1, dpi),
                    right: text_right,
                    bottom: slot.rect.bottom - scale(4, dpi),
                },
                sub_text,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_PATH_ELLIPSIS,
            );

            if is_selected {
                if let Some(cap_r) = enter_keycap {
                    draw_text_line(
                        mem_dc,
                        state.fonts.footer_key,
                        keycap_col_key,
                        cap_r,
                        "Enter",
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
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

    // 4. Context-aware footer keyboard shortcut legend (bright keycaps + muted labels)
    for (cap_rect, label_rect, key, label) in hint_layout {
        draw_text_line(
            mem_dc,
            state.fonts.footer_key,
            keycap_col_key,
            cap_rect,
            key,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        draw_text_line(
            mem_dc,
            state.fonts.footer,
            COL_TEXT_MUTED,
            label_rect,
            label,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }

    if outer_saved_dc != 0 {
        let _ = RestoreDC(mem_dc, outer_saved_dc);
    }

    let _ = GdiFlush();

    // Apply smooth anti-aliased rounded card mask, crisp border, and deep soft drop shadow.
    let dib_pixels = std::slice::from_raw_parts_mut(bits_ptr.cast::<u32>(), win_pixel_count);
    let radius = scalef(WINDOW_RADIUS_DIP, dpi);
    let border_w = scalef(1.15, dpi).max(1.0);
    apply_rounded_window_mask_with_shadow(
        dib_pixels,
        win_w,
        win_h,
        pad_x,
        pad_top,
        card_w,
        card_h,
        radius,
        border_w,
        COL_MENU_BORDER,
        dpi,
    );

    Some((state.anchor_x - pad_x, state.anchor_y - pad_top, win_w, win_h))
}

#[inline]
fn sd_rrect(px: f32, py: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = px.abs() - hx + r;
    let qy = py.abs() - hy + r;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// Applies an anti-aliased rounded-rectangle card mask with a crisp outer border and a soft
/// 2-layer ambient + directional drop shadow composited with premultiplied BGRA alpha.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_rounded_window_mask_with_shadow(
    pixels: &mut [u32],
    win_w: i32,
    win_h: i32,
    card_x: i32,
    card_y: i32,
    card_w: i32,
    card_h: i32,
    radius: f32,
    border_w: f32,
    border_col: COLORREF,
    dpi: i32,
) {
    if win_w <= 0 || win_h <= 0 || card_w <= 0 || card_h <= 0 {
        return;
    }
    let ww = win_w as usize;
    let half_w = card_w as f32 * 0.5;
    let half_h = card_h as f32 * 0.5;
    let card_cx = card_x as f32 + half_w;
    let card_cy = card_y as f32 + half_h;
    let r = radius.min(half_w).min(half_h).max(1.0);
    let inner_solid_thresh = -(border_w + 0.75);

    let br = (border_col.0 & 0xFF) as f32;
    let bg = ((border_col.0 >> 8) & 0xFF) as f32;
    let bb = ((border_col.0 >> 16) & 0xFF) as f32;

    // 2-layer shadow: soft deep directional key shadow + tighter ambient contact rim.
    let key_off_y = scalef(10.0, dpi);
    let key_inset = scalef(1.5, dpi);
    let key_hx = (half_w - key_inset).max(1.0);
    let key_hy = (half_h - key_inset).max(1.0);
    let key_r = (r - key_inset).max(1.0);
    let key_inv_sigma = 1.0 / scalef(11.5, dpi).max(2.0);

    let amb_off_y = scalef(2.0, dpi);
    let amb_inv_sigma = 1.0 / scalef(4.2, dpi).max(1.5);
    let edge_fade_inv = 1.0 / scalef(4.0, dpi).max(2.0);

    let solid_x0 = ((card_x as f32 + border_w + 1.5).ceil() as usize).min(ww);
    let solid_x1 = ((card_x as f32 + card_w as f32 - border_w - 1.5).floor() as usize).clamp(solid_x0, ww);
    let corner_y0 = (card_y as f32 + r + border_w + 1.0).ceil() as i32;
    let corner_y1 = (card_y as f32 + card_h as f32 - r - border_w - 1.0).floor() as i32;

    let shadow_alpha_at = |cx: f32, cy: f32, edge_dist: f32| -> f32 {
        let d_key = sd_rrect(cx, cy - key_off_y, key_hx, key_hy, key_r);
        let t_key = d_key.max(0.0) * key_inv_sigma;
        let a_key = 0.54 * (-t_key * t_key * 1.15).exp();

        let d_amb = sd_rrect(cx, cy - amb_off_y, half_w, half_h, r);
        let t_amb = d_amb.max(0.0) * amb_inv_sigma;
        let a_amb = 0.36 * (-t_amb * t_amb * 1.35).exp();

        let combined = 1.0 - (1.0 - a_key) * (1.0 - a_amb);
        let fade = (edge_dist * edge_fade_inv).clamp(0.0, 1.0);
        (combined * fade).clamp(0.0, 1.0)
    };

    let shade_px = |px_slot: &mut u32, cx: f32, cy: f32, edge_dist: f32| {
        let d = sd_rrect(cx, cy, half_w, half_h, r);
        if d <= inner_solid_thresh {
            *px_slot = (*px_slot & 0x00FF_FFFF) | 0xFF00_0000;
        } else if d >= 0.5 {
            let sh_a = shadow_alpha_at(cx, cy, edge_dist);
            let a_u8 = (sh_a * 255.0 + 0.5) as u32;
            *px_slot = a_u8 << 24;
        } else {
            let cov = (0.5 - d).clamp(0.0, 1.0);
            let border_t = (d + border_w + 0.5).clamp(0.0, 1.0);
            let sh_a = shadow_alpha_at(cx, cy, edge_dist);
            let raw = *px_slot;
            let src_r = ((raw >> 16) & 0xFF) as f32;
            let src_g = ((raw >> 8) & 0xFF) as f32;
            let src_b = (raw & 0xFF) as f32;

            // Porter-Duff SrcOver: premultiplied card edge over pure-black shadow (0, 0, 0, sh_a).
            let inv_bt = 1.0 - border_t;
            let r_out = (src_r * inv_bt + br * border_t) * cov;
            let g_out = (src_g * inv_bt + bg * border_t) * cov;
            let b_out = (src_b * inv_bt + bb * border_t) * cov;
            let a_out = cov + sh_a * (1.0 - cov);
            let a_u8 = (a_out * 255.0 + 0.5).clamp(0.0, 255.0) as u32;
            let r_u8 = (r_out + 0.5).clamp(0.0, 255.0) as u32;
            let g_u8 = (g_out + 0.5).clamp(0.0, 255.0) as u32;
            let b_u8 = (b_out + 0.5).clamp(0.0, 255.0) as u32;

            *px_slot = (a_u8 << 24) | (r_u8 << 16) | (g_u8 << 8) | b_u8;
        }
    };

    for y in 0..win_h {
        let cy = (y as f32 + 0.5) - card_cy;
        let edge_y = y.min(win_h - 1 - y);
        let row = &mut pixels[(y as usize) * ww..((y + 1) as usize) * ww];

        if y >= corner_y0 && y < corner_y1 {
            for (x, px_slot) in row[..solid_x0].iter_mut().enumerate() {
                let cx = (x as f32 + 0.5) - card_cx;
                let edge_dist = (x as i32).min(win_w - 1 - x as i32).min(edge_y) as f32;
                shade_px(px_slot, cx, cy, edge_dist);
            }
            for px_slot in &mut row[solid_x0..solid_x1] {
                *px_slot = (*px_slot & 0x00FF_FFFF) | 0xFF00_0000;
            }
            for (offset, px_slot) in row[solid_x1..].iter_mut().enumerate() {
                let x = solid_x1 + offset;
                let cx = (x as f32 + 0.5) - card_cx;
                let edge_dist = (x as i32).min(win_w - 1 - x as i32).min(edge_y) as f32;
                shade_px(px_slot, cx, cy, edge_dist);
            }
        } else {
            for (x, px_slot) in row.iter_mut().enumerate() {
                let cx = (x as f32 + 0.5) - card_cx;
                let edge_dist = (x as i32).min(win_w - 1 - x as i32).min(edge_y) as f32;
                shade_px(px_slot, cx, cy, edge_dist);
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
        COL_CARD,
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
        COL_CARD,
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
        COL_CARD,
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
        COL_CARD,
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
        COL_CARD,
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
