use super::canvas::Canvas;
use windows::Win32::Foundation::{COLORREF, RECT};

pub fn draw_chevron_down(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.3 * scale).max(1.1);
    let dx = 3.8 * scale;
    let dy = 2.0 * scale;
    canvas.draw_segment(cx - dx, cy - dy * 0.5, cx, cy + dy, stroke, col);
    canvas.draw_segment(cx, cy + dy, cx + dx, cy - dy * 0.5, stroke, col);
}

pub fn draw_chevron_left(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.4 * scale).max(1.15);
    let dx = 2.4 * scale;
    let dy = 4.2 * scale;
    canvas.draw_segment(cx + dx * 0.5, cy - dy, cx - dx, cy, stroke, col);
    canvas.draw_segment(cx - dx, cy, cx + dx * 0.5, cy + dy, stroke, col);
}

pub fn draw_chevron_right(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.4 * scale).max(1.15);
    let dx = 2.4 * scale;
    let dy = 4.2 * scale;
    canvas.draw_segment(cx - dx * 0.5, cy - dy, cx + dx, cy, stroke, col);
    canvas.draw_segment(cx + dx, cy, cx - dx * 0.5, cy + dy, stroke, col);
}

pub fn draw_close_x(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.35 * scale).max(1.1);
    let d = 3.8 * scale;
    canvas.draw_segment(cx - d, cy - d, cx + d, cy + d, stroke, col);
    canvas.draw_segment(cx + d, cy - d, cx - d, cy + d, stroke, col);
}

pub fn draw_icon_plus(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.35 * scale).max(1.1);
    let d = 3.8 * scale;
    canvas.draw_segment(cx - d, cy, cx + d, cy, stroke, col);
    canvas.draw_segment(cx, cy - d, cx, cy + d, stroke, col);
}

pub fn draw_icon_search(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.25 * scale).max(1.1);
    let r = 3.4 * scale;
    let ocx = cx - 1.1 * scale;
    let ocy = cy - 1.1 * scale;
    canvas.draw_circle_ring(ocx, ocy, r, stroke, col);
    let diag = r * 0.707;
    canvas.draw_segment(
        ocx + diag,
        ocy + diag,
        cx + 4.3 * scale,
        cy + 4.3 * scale,
        (1.35 * scale).max(1.15),
        col,
    );
}

pub fn draw_icon_pencil(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    let tip_x = cx - 4.1 * scale;
    let tip_y = cy + 4.1 * scale;
    let sh_lx = cx - 3.0 * scale;
    let sh_ly = cy + 1.4 * scale;
    let sh_rx = cx - 1.4 * scale;
    let sh_ry = cy + 3.0 * scale;
    let top_lx = cx + 1.9 * scale;
    let top_ly = cy - 3.5 * scale;
    let top_rx = cx + 3.5 * scale;
    let top_ry = cy - 1.9 * scale;

    canvas.draw_segment(sh_lx, sh_ly, top_lx, top_ly, stroke, col);
    canvas.draw_segment(sh_rx, sh_ry, top_rx, top_ry, stroke, col);
    canvas.draw_segment(top_lx, top_ly, top_rx, top_ry, stroke, col);
    canvas.draw_segment(sh_lx, sh_ly, tip_x, tip_y, stroke, col);
    canvas.draw_segment(sh_rx, sh_ry, tip_x, tip_y, stroke, col);
    canvas.draw_segment(
        cx + 0.6 * scale,
        cy - 2.2 * scale,
        cx + 2.2 * scale,
        cy - 0.6 * scale,
        stroke,
        col,
    );
}

pub fn draw_icon_copy(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    // Front sheet
    let fx0 = cx - 3.9 * scale;
    let fy0 = cy - 1.5 * scale;
    let fx1 = cx + 1.5 * scale;
    let fy1 = cy + 4.1 * scale;
    canvas.draw_segment(fx0, fy0, fx1, fy0, stroke, col);
    canvas.draw_segment(fx1, fy0, fx1, fy1, stroke, col);
    canvas.draw_segment(fx1, fy1, fx0, fy1, stroke, col);
    canvas.draw_segment(fx0, fy1, fx0, fy0, stroke, col);

    // Back sheet (offset top-right)
    let bx0 = cx - 1.5 * scale;
    let by0 = cy - 4.1 * scale;
    let bx1 = cx + 3.9 * scale;
    let by1 = cy + 1.5 * scale;
    canvas.draw_segment(bx0, by0, bx1, by0, stroke, col);
    canvas.draw_segment(bx1, by0, bx1, by1, stroke, col);
    canvas.draw_segment(bx0, by0, bx0, fy0 - 0.6 * scale, stroke, col);
    canvas.draw_segment(bx1, by1, fx1 + 0.6 * scale, by1, stroke, col);
}

pub fn draw_icon_folder(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    let x0 = cx - 4.6 * scale;
    let x1 = cx + 4.6 * scale;
    let y_top = cy - 3.6 * scale;
    let y_mid = cy - 2.2 * scale;
    let y_bot = cy + 3.6 * scale;
    let tab_x1 = cx - 1.2 * scale;
    let notch_x = cx - 0.2 * scale;

    canvas.draw_segment(x0, y_top, tab_x1, y_top, stroke, col);
    canvas.draw_segment(tab_x1, y_top, notch_x, y_mid, stroke, col);
    canvas.draw_segment(notch_x, y_mid, x1, y_mid, stroke, col);
    canvas.draw_segment(x1, y_mid, x1, y_bot, stroke, col);
    canvas.draw_segment(x1, y_bot, x0, y_bot, stroke, col);
    canvas.draw_segment(x0, y_bot, x0, y_top, stroke, col);
}

pub fn draw_icon_history(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    let x0 = cx - 4.8 * scale;
    let x1 = cx + 4.8 * scale;
    let y0 = cy - 3.8 * scale;
    let y1 = cy + 3.8 * scale;

    // Outer photo frame
    canvas.draw_segment(x0, y0, x1, y0, stroke, col);
    canvas.draw_segment(x1, y0, x1, y1, stroke, col);
    canvas.draw_segment(x1, y1, x0, y1, stroke, col);
    canvas.draw_segment(x0, y1, x0, y0, stroke, col);

    // Mountain silhouette inside frame
    canvas.draw_segment(
        x0 + 1.0 * scale,
        y1 - 1.0 * scale,
        cx - 1.2 * scale,
        cy + 0.2 * scale,
        stroke,
        col,
    );
    canvas.draw_segment(
        cx - 1.2 * scale,
        cy + 0.2 * scale,
        cx + 0.6 * scale,
        cy + 1.8 * scale,
        stroke,
        col,
    );
    canvas.draw_segment(
        cx + 0.6 * scale,
        cy + 1.8 * scale,
        cx + 2.1 * scale,
        cy + 0.3 * scale,
        stroke,
        col,
    );
    canvas.draw_segment(
        cx + 2.1 * scale,
        cy + 0.3 * scale,
        x1 - 0.9 * scale,
        y1 - 1.0 * scale,
        stroke,
        col,
    );

    // Sun dot in top-right quadrant
    canvas.draw_circle(
        cx + 2.0 * scale,
        cy - 1.6 * scale,
        (1.05 * scale).max(0.9),
        col,
    );
}

/// 2x2 grid icon representing "All Modules" in the settings sidebar.
pub fn draw_icon_grid(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    let gap = 1.2 * scale;
    let size = 3.4 * scale;
    let offsets = [
        (-gap - size, -gap - size),
        (gap, -gap - size),
        (-gap - size, gap),
        (gap, gap),
    ];
    for (ox, oy) in offsets {
        let x0 = cx + ox;
        let y0 = cy + oy;
        let x1 = x0 + size;
        let y1 = y0 + size;
        canvas.draw_segment(x0, y0, x1, y0, stroke, col);
        canvas.draw_segment(x1, y0, x1, y1, stroke, col);
        canvas.draw_segment(x1, y1, x0, y1, stroke, col);
        canvas.draw_segment(x0, y1, x0, y0, stroke, col);
    }
}

/// Monitor / window frame icon representing "Windows & Screen" in the settings sidebar.
pub fn draw_icon_windows(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    let x0 = cx - 4.8 * scale;
    let x1 = cx + 4.8 * scale;
    let y0 = cy - 4.0 * scale;
    let y1 = cy + 2.4 * scale;
    // Screen rectangle
    canvas.draw_segment(x0, y0, x1, y0, stroke, col);
    canvas.draw_segment(x1, y0, x1, y1, stroke, col);
    canvas.draw_segment(x1, y1, x0, y1, stroke, col);
    canvas.draw_segment(x0, y1, x0, y0, stroke, col);
    // Stand stem & base
    canvas.draw_segment(cx, y1, cx, cy + 4.4 * scale, stroke, col);
    canvas.draw_segment(
        cx - 2.6 * scale,
        cy + 4.4 * scale,
        cx + 2.6 * scale,
        cy + 4.4 * scale,
        stroke,
        col,
    );
}

/// Minimal sliders/gear icon representing "System" in the settings sidebar.
pub fn draw_icon_gear(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.2 * scale).max(1.05);
    let r_inner = 2.1 * scale;
    let r_outer = 4.2 * scale;
    canvas.draw_circle_ring(cx, cy, r_inner, stroke, col);
    canvas.draw_circle_ring(cx, cy, r_outer, stroke, col);
    let tooth_in = 4.2 * scale;
    let tooth_out = 5.5 * scale;
    for i in 0..4 {
        let ang = (i as f32) * std::f32::consts::FRAC_PI_2;
        let dx = ang.cos();
        let dy = ang.sin();
        canvas.draw_segment(
            cx + dx * tooth_in,
            cy + dy * tooth_in,
            cx + dx * tooth_out,
            cy + dy * tooth_out,
            stroke * 1.15,
            col,
        );
    }
}

pub fn draw_icon_info(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let r = 8.5 * scale;
    let stroke = (1.45 * scale).max(1.2);
    canvas.draw_circle_ring(cx, cy, r, stroke, col);
    canvas.draw_circle(cx, cy - 3.6 * scale, (1.15 * scale).max(1.0), col);
    canvas.draw_segment(cx, cy - 0.8 * scale, cx, cy + 4.4 * scale, stroke, col);
}

pub fn draw_icon_warning(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.45 * scale).max(1.2);
    let top_y = cy - 7.6 * scale;
    let bot_y = cy + 6.8 * scale;
    let half_w = 8.4 * scale;
    canvas.draw_segment(cx, top_y, cx + half_w, bot_y, stroke, col);
    canvas.draw_segment(cx + half_w, bot_y, cx - half_w, bot_y, stroke, col);
    canvas.draw_segment(cx - half_w, bot_y, cx, top_y, stroke, col);
    canvas.draw_segment(cx, cy - 3.0 * scale, cx, cy + 1.8 * scale, stroke, col);
    canvas.draw_circle(cx, cy + 4.3 * scale, (1.05 * scale).max(0.95), col);
}

pub fn draw_icon_error(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let r = 8.5 * scale;
    let stroke = (1.45 * scale).max(1.2);
    canvas.draw_circle_ring(cx, cy, r, stroke, col);
    let d = 3.6 * scale;
    canvas.draw_segment(cx - d, cy - d, cx + d, cy + d, stroke, col);
    canvas.draw_segment(cx + d, cy - d, cx - d, cy + d, stroke, col);
}

pub fn draw_icon_success(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let r = 8.5 * scale;
    let stroke = (1.45 * scale).max(1.2);
    canvas.draw_circle_ring(cx, cy, r, stroke, col);
    let x0 = cx - 3.6 * scale;
    let y0 = cy + 0.1 * scale;
    let x1 = cx - 1.0 * scale;
    let y1 = cy + 2.8 * scale;
    let x2 = cx + 4.0 * scale;
    let y2 = cy - 2.6 * scale;
    canvas.draw_segment(x0, y0, x1, y1, stroke, col);
    canvas.draw_segment(x1, y1, x2, y2, stroke, col);
}

/// Compact pushpin glyph used for Pin to Screen actions.
pub fn draw_icon_pin(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    // Top cap
    canvas.draw_segment(
        cx - 3.0 * scale,
        cy - 4.4 * scale,
        cx + 3.0 * scale,
        cy - 4.4 * scale,
        stroke,
        col,
    );
    // Body flanks flaring slightly to the collar
    canvas.draw_segment(
        cx - 2.2 * scale,
        cy - 4.4 * scale,
        cx - 3.4 * scale,
        cy + 0.6 * scale,
        stroke,
        col,
    );
    canvas.draw_segment(
        cx + 2.2 * scale,
        cy - 4.4 * scale,
        cx + 3.4 * scale,
        cy + 0.6 * scale,
        stroke,
        col,
    );
    // Collar bar
    canvas.draw_segment(
        cx - 4.2 * scale,
        cy + 0.6 * scale,
        cx + 4.2 * scale,
        cy + 0.6 * scale,
        stroke,
        col,
    );
    // Needle tip
    canvas.draw_segment(cx, cy + 0.6 * scale, cx, cy + 5.2 * scale, stroke, col);
}

/// Compact text-scan frame glyph used for OCR actions.
pub fn draw_icon_ocr(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.15 * scale).max(1.05);
    let r = 4.8 * scale;
    let arm = 2.4 * scale;
    // Four scan corner brackets
    canvas.draw_segment(cx - r, cy - r, cx - r + arm, cy - r, stroke, col);
    canvas.draw_segment(cx - r, cy - r, cx - r, cy - r + arm, stroke, col);
    canvas.draw_segment(cx + r, cy - r, cx + r - arm, cy - r, stroke, col);
    canvas.draw_segment(cx + r, cy - r, cx + r, cy - r + arm, stroke, col);
    canvas.draw_segment(cx - r, cy + r, cx - r + arm, cy + r, stroke, col);
    canvas.draw_segment(cx - r, cy + r, cx - r, cy + r - arm, stroke, col);
    canvas.draw_segment(cx + r, cy + r, cx + r - arm, cy + r, stroke, col);
    canvas.draw_segment(cx + r, cy + r, cx + r, cy + r - arm, stroke, col);
    // Inner text lines ("T")
    canvas.draw_segment(
        cx - 2.5 * scale,
        cy - 1.7 * scale,
        cx + 2.5 * scale,
        cy - 1.7 * scale,
        stroke,
        col,
    );
    canvas.draw_segment(cx, cy - 1.7 * scale, cx, cy + 2.4 * scale, stroke, col);
}

/// Compact 3-finder QR glyph used for QR detection pills and actions.
pub fn draw_icon_qr(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let s = |v: f32| v * scale;
    let stroke = (1.15 * scale).max(1.0);
    let draw_box = |c: &mut Canvas, x0: f32, y0: f32, size: f32| {
        c.draw_segment(x0, y0, x0 + size, y0, stroke, col);
        c.draw_segment(x0 + size, y0, x0 + size, y0 + size, stroke, col);
        c.draw_segment(x0 + size, y0 + size, x0, y0 + size, stroke, col);
        c.draw_segment(x0, y0 + size, x0, y0, stroke, col);
    };
    let box_sz = s(3.6);
    // Top-left, top-right, bottom-left finder squares
    draw_box(canvas, cx - s(4.8), cy - s(4.8), box_sz);
    draw_box(canvas, cx + s(1.2), cy - s(4.8), box_sz);
    draw_box(canvas, cx - s(4.8), cy + s(1.2), box_sz);
    // Bottom-right data dots
    let dot = |c: &mut Canvas, dx: f32, dy: f32| {
        let half = s(0.95).max(0.8);
        c.fill_rect(
            RECT {
                left: (cx + s(dx) - half).round() as i32,
                top: (cy + s(dy) - half).round() as i32,
                right: (cx + s(dx) + half).round() as i32,
                bottom: (cy + s(dy) + half).round() as i32,
            },
            col,
        );
    };
    dot(canvas, 1.9, 1.9);
    dot(canvas, 4.1, 1.9);
    dot(canvas, 1.9, 4.1);
    dot(canvas, 4.1, 4.1);
}

/// Upward download/update arrow over tray baseline used for app update notifications.
pub fn draw_icon_update(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.35 * scale).max(1.1);
    let top_y = cy - 4.3 * scale;
    let shaft_bot_y = cy + 2.1 * scale;
    let head_y = cy - 1.1 * scale;
    let head_dx = 3.1 * scale;
    // Vertical arrow shaft
    canvas.draw_segment(cx, shaft_bot_y, cx, top_y, stroke, col);
    // Arrowhead
    canvas.draw_segment(cx, top_y, cx - head_dx, head_y, stroke, col);
    canvas.draw_segment(cx, top_y, cx + head_dx, head_y, stroke, col);
    // Bottom tray bar with small side ticks
    let base_y = cy + 4.2 * scale;
    let half_w = 4.5 * scale;
    let tick_y = cy + 2.5 * scale;
    canvas.draw_segment(cx - half_w, tick_y, cx - half_w, base_y, stroke, col);
    canvas.draw_segment(cx - half_w, base_y, cx + half_w, base_y, stroke, col);
    canvas.draw_segment(cx + half_w, base_y, cx + half_w, tick_y, stroke, col);
}

/// Compact circular refresh arrow glyph for reload buttons.
pub fn draw_icon_refresh(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, col: COLORREF) {
    let stroke = (1.25 * scale).max(1.1);
    let r = 4.2 * scale;
    // Circular arc from +35° (bottom-right) sweeping 290° clockwise to 325° (top-right).
    let start_rad = 35.0_f32.to_radians();
    let sweep_rad = 290.0_f32.to_radians();
    canvas.draw_arc(cx, cy, r, start_rad, sweep_rad, stroke, col);

    let end_rad = start_rad + sweep_rad;
    let ax = cx + end_rad.cos() * r;
    let ay = cy + end_rad.sin() * r;
    let barb = 2.6 * scale;
    canvas.draw_segment(ax, ay, ax - barb, ay, stroke, col);
    canvas.draw_segment(ax, ay, ax, ay - barb, stroke, col);
}
