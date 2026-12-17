/// Renders the Easilith application icon as RGBA8 pixels (`size * size * 4` bytes)
/// using 4x4 supersampled signed-distance geometry for crisp anti-aliasing at all DPI scales.
///
/// Visual design: a Win11 dark graphite squircle badge with a subtle top-lit rim housing
/// a minimalist "E" monogram built from three horizontal pill capsules — crisp white top,
/// Win11 accent blue (#4CC2FF -> #0078D4) shorter middle bar, and cool silver bottom.
pub fn render_rgba(size: u32) -> Vec<u8> {
    let w = size.max(1) as usize;
    let mut rgba = vec![0u8; w * w * 4];
    let inv_size = 1.0 / (w as f32);

    // 4x4 grid supersampling for crisp edges at 16x16..256x256
    const SAMPLES: [f32; 4] = [0.125, 0.375, 0.625, 0.875];
    const INV_SAMPLE_COUNT: f32 = 1.0 / 16.0;

    for py in 0..w {
        for px in 0..w {
            let mut acc_r = 0.0f32;
            let mut acc_g = 0.0f32;
            let mut acc_b = 0.0f32;
            let mut acc_a = 0.0f32;

            for &sy in &SAMPLES {
                let v = (py as f32 + sy) * inv_size;
                for &sx in &SAMPLES {
                    let u = (px as f32 + sx) * inv_size;
                    let [r, g, b, a] = sample_icon_pixel(u, v);
                    // Accumulate premultiplied color for accurate edge anti-aliasing
                    acc_r += r * a;
                    acc_g += g * a;
                    acc_b += b * a;
                    acc_a += a;
                }
            }

            let out_a = acc_a * INV_SAMPLE_COUNT;
            let idx = (py * w + px) * 4;
            if out_a > 1e-4 {
                let inv_a = 1.0 / acc_a;
                rgba[idx] = to_u8(acc_r * inv_a);
                rgba[idx + 1] = to_u8(acc_g * inv_a);
                rgba[idx + 2] = to_u8(acc_b * inv_a);
                rgba[idx + 3] = to_u8(out_a);
            }
        }
    }

    rgba
}

/// Builds a Win32 32-bit BGRA DIB icon payload (`BITMAPINFOHEADER` + bottom-up XOR pixels + 1-bpp AND mask)
/// compatible with both `.ico` file entries and `CreateIconFromResourceEx`.
pub fn build_dib_icon_payload(size: u32) -> Vec<u8> {
    let s = size.max(1);
    let rgba = render_rgba(s);

    let xor_len = (s * s * 4) as usize;
    let and_row_stride = (((s + 31) / 32) * 4) as usize;
    let and_len = and_row_stride * (s as usize);

    let mut out = Vec::with_capacity(40 + xor_len + and_len);

    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(s as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&((s * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
    out.extend_from_slice(&((xor_len + and_len) as u32).to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // Bottom-up BGRA XOR bitmap
    let w = s as usize;
    for y in (0..w).rev() {
        for x in 0..w {
            let idx = (y * w + x) * 4;
            out.push(rgba[idx + 2]); // B
            out.push(rgba[idx + 1]); // G
            out.push(rgba[idx]); // R
            out.push(rgba[idx + 3]); // A
        }
    }

    // Bottom-up 1-bpp AND transparency mask (1 = transparent, 0 = opaque)
    for y in (0..w).rev() {
        let mut row = vec![0u8; and_row_stride];
        for x in 0..w {
            let alpha = rgba[(y * w + x) * 4 + 3];
            if alpha == 0 {
                row[x / 8] |= 1 << (7 - (x % 8));
            }
        }
        out.extend_from_slice(&row);
    }

    out
}

fn sample_icon_pixel(u: f32, v: f32) -> [f32; 4] {
    // Outer Win11 dark graphite squircle badge
    let badge_d = sd_rounded_box(u - 0.5, v - 0.5, 0.46, 0.46, 0.21);
    if badge_d > 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }

    // Deep graphite vertical gradient (#242424 -> #1A1A1A)
    let mut color = [
        lerp(0.141, 0.102, v),
        lerp(0.141, 0.102, v),
        lerp(0.145, 0.106, v),
    ];

    // Subtle localized accent bloom behind the middle blue capsule
    let dx_glow = (u - 0.415) * 1.15;
    let dy_glow = (v - 0.500) * 1.55;
    let glow = (1.0 - (dx_glow * dx_glow + dy_glow * dy_glow).sqrt() * 2.15).clamp(0.0, 1.0);
    color = blend_rgb(color, [0.16, 0.62, 0.96], glow * glow * 0.18);

    // Subtle top-lit metallic hairline rim for crisp separation on dark and light taskbars
    const RIM_W: f32 = 0.022;
    if badge_d > -RIM_W {
        let rim_t = smoothstep(-RIM_W, -RIM_W + 0.008, badge_d);
        let rim_col = [
            lerp(0.42, 0.24, v),
            lerp(0.42, 0.24, v),
            lerp(0.44, 0.25, v),
        ];
        color = blend_rgb(color, rim_col, rim_t * lerp(0.88, 0.62, v));
    }

    // Three horizontal pill capsules forming the "E" monogram
    // Proportions keep >= 1.25 px inter-bar gap even at 16x16 tray icon size.
    const LEFT_X: f32 = 0.220;
    const CAP_HY: f32 = 0.068;
    const CAP_R: f32 = 0.068;

    // Top & bottom span [0.220, 0.780]; middle accent spans [0.220, 0.630].
    const TOP_CX: f32 = 0.500;
    const TOP_HX: f32 = 0.280;
    const TOP_CY: f32 = 0.285;

    const MID_CX: f32 = 0.425;
    const MID_HX: f32 = 0.205;
    const MID_CY: f32 = 0.500;

    const BOT_CX: f32 = 0.500;
    const BOT_HX: f32 = 0.280;
    const BOT_CY: f32 = 0.715;

    // Soft contact shadows beneath the three capsules
    let sh_y = v - 0.015;
    let sh_top = sd_rounded_box(u - TOP_CX, sh_y - TOP_CY, TOP_HX, CAP_HY, CAP_R);
    let sh_mid = sd_rounded_box(u - MID_CX, sh_y - MID_CY, MID_HX, CAP_HY, CAP_R);
    let sh_bot = sd_rounded_box(u - BOT_CX, sh_y - BOT_CY, BOT_HX, CAP_HY, CAP_R);
    let sh_d = sh_top.min(sh_mid).min(sh_bot);
    if sh_d < 0.028 {
        let sh_alpha = (1.0 - smoothstep(-0.005, 0.028, sh_d)) * 0.32;
        color = blend_rgb(color, [0.02, 0.02, 0.03], sh_alpha);
    }

    // 1. Top capsule — crisp cool white (#F6F7F9 -> #E6E9EE)
    let top_d = sd_rounded_box(u - TOP_CX, v - TOP_CY, TOP_HX, CAP_HY, CAP_R);
    if top_d <= 0.0 {
        let vt = ((v - (TOP_CY - CAP_HY)) / (2.0 * CAP_HY)).clamp(0.0, 1.0);
        let mut c = [
            lerp(0.965, 0.902, vt),
            lerp(0.969, 0.914, vt),
            lerp(0.976, 0.933, vt),
        ];
        if top_d > -0.014 && v < TOP_CY {
            c = blend_rgb(c, [1.0, 1.0, 1.0], 0.35);
        }
        return [c[0], c[1], c[2], 1.0];
    }

    // 2. Middle capsule — Win11 accent blue diagonal gradient (#4CC2FF -> #0078D4)
    let mid_d = sd_rounded_box(u - MID_CX, v - MID_CY, MID_HX, CAP_HY, CAP_R);
    if mid_d <= 0.0 {
        let ut = ((u - LEFT_X) / (2.0 * MID_HX)).clamp(0.0, 1.0);
        let vt = ((v - (MID_CY - CAP_HY)) / (2.0 * CAP_HY)).clamp(0.0, 1.0);
        let grad = (ut * 0.68 + vt * 0.32).clamp(0.0, 1.0);
        let mut c = [
            lerp(0.298, 0.000, grad), // #4CC2FF -> #0078D4
            lerp(0.761, 0.471, grad),
            lerp(1.000, 0.831, grad),
        ];
        if mid_d > -0.015 && v < MID_CY {
            c = blend_rgb(c, [0.76, 0.94, 1.0], 0.32);
        }
        return [c[0], c[1], c[2], 1.0];
    }

    // 3. Bottom capsule — soft cool silver (#D6DBE2 -> #C0C7D1)
    let bot_d = sd_rounded_box(u - BOT_CX, v - BOT_CY, BOT_HX, CAP_HY, CAP_R);
    if bot_d <= 0.0 {
        let vt = ((v - (BOT_CY - CAP_HY)) / (2.0 * CAP_HY)).clamp(0.0, 1.0);
        let mut c = [
            lerp(0.839, 0.753, vt),
            lerp(0.859, 0.780, vt),
            lerp(0.886, 0.820, vt),
        ];
        if bot_d > -0.014 && v < BOT_CY {
            c = blend_rgb(c, [0.95, 0.97, 1.0], 0.28);
        }
        return [c[0], c[1], c[2], 1.0];
    }

    [color[0], color[1], color[2], 1.0]
}

#[inline]
fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let out_x = qx.max(0.0);
    let out_y = qy.max(0.0);
    (out_x * out_x + out_y * out_y).sqrt() + qx.max(qy).min(0.0) - r
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

#[inline]
fn blend_rgb(dst: [f32; 3], src: [f32; 3], alpha: f32) -> [f32; 3] {
    let a = alpha.clamp(0.0, 1.0);
    [
        dst[0] * (1.0 - a) + src[0] * a,
        dst[1] * (1.0 - a) + src[1] * a,
        dst[2] * (1.0 - a) + src[2] * a,
    ]
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}
