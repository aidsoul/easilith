/// Identifies which embedded/procedural application icon to render.
/// Resource IDs match `bins/app/build.rs` (`1` = Main, `2` = Editor, `3` = Viewer);
/// dedicated launchers `easilith-editor.exe` and `easilith-viewer.exe` embed their own icon at ID `1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppIconKind {
    Main,
    Editor,
    Viewer,
}

impl AppIconKind {
    #[allow(dead_code)]
    pub const fn resource_id(self) -> u16 {
        match self {
            AppIconKind::Main => 1,
            AppIconKind::Editor => 2,
            AppIconKind::Viewer => 3,
        }
    }
}

/// Renders the requested Easilith icon variant as RGBA8 pixels (`size * size * 4` bytes)
/// using 4x4 supersampled signed-distance geometry for crisp anti-aliasing at all DPI scales.
pub fn render_rgba_for(kind: AppIconKind, size: u32) -> Vec<u8> {
    render_rgba_internal(kind, size, false)
}

/// Renders the primary Easilith icon with an optional green update notification badge
/// in the top-right corner.
#[allow(dead_code)]
pub fn render_rgba_with_badge(size: u32, show_badge: bool) -> Vec<u8> {
    render_rgba_internal(AppIconKind::Main, size, show_badge)
}

fn render_rgba_internal(kind: AppIconKind, size: u32, show_badge: bool) -> Vec<u8> {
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
                    let base = match kind {
                        AppIconKind::Main => sample_main_icon_pixel(u, v),
                        AppIconKind::Editor => sample_editor_icon_pixel(u, v),
                        AppIconKind::Viewer => sample_viewer_icon_pixel(u, v),
                    };
                    let [r, g, b, a] = if show_badge && kind == AppIconKind::Main {
                        composite_update_badge(base, u, v)
                    } else {
                        base
                    };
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

#[inline]
fn composite_update_badge(base: [f32; 4], u: f32, v: f32) -> [f32; 4] {
    let dx = u - 0.785;
    let dy = v - 0.215;
    let dist = (dx * dx + dy * dy).sqrt();
    let outer_a = 1.0 - smoothstep(0.185, 0.215, dist);
    if outer_a <= 1e-4 {
        return base;
    }
    let inner_a = 1.0 - smoothstep(0.125, 0.152, dist);
    // Dark outline ring for contrast against both light and dark Windows taskbars,
    // plus bright emerald green notification center.
    let badge_rgb = blend_rgb([0.075, 0.085, 0.105], [0.24, 0.86, 0.48], inner_a);
    let out_a = outer_a + base[3] * (1.0 - outer_a);
    if out_a <= 1e-4 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let premul_r = badge_rgb[0] * outer_a + base[0] * base[3] * (1.0 - outer_a);
    let premul_g = badge_rgb[1] * outer_a + base[1] * base[3] * (1.0 - outer_a);
    let premul_b = badge_rgb[2] * outer_a + base[2] * base[3] * (1.0 - outer_a);
    [premul_r / out_a, premul_g / out_a, premul_b / out_a, out_a]
}

/// Renders the primary Easilith application icon as RGBA8 pixels (`size * size * 4` bytes).
#[allow(dead_code)]
pub fn render_rgba(size: u32) -> Vec<u8> {
    render_rgba_for(AppIconKind::Main, size)
}

/// Builds a Win32 32-bit BGRA DIB icon payload (`BITMAPINFOHEADER` + bottom-up XOR pixels +
/// 1-bpp AND mask) for the requested icon variant, compatible with `.ico` entries and
/// `CreateIconFromResourceEx`.
pub fn build_dib_icon_payload_for(kind: AppIconKind, size: u32) -> Vec<u8> {
    let s = size.max(1);
    let rgba = render_rgba_for(kind, s);

    let xor_len = (s * s * 4) as usize;
    let and_row_stride = (s.div_ceil(32) * 4) as usize;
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

/// Builds a Win32 32-bit BGRA DIB icon payload for the primary Easilith icon.
#[allow(dead_code)]
pub fn build_dib_icon_payload(size: u32) -> Vec<u8> {
    build_dib_icon_payload_for(AppIconKind::Main, size)
}

/// Shared Win11 dark graphite squircle badge with subtle top-lit rim and localized accent bloom.
fn sample_badge_base(u: f32, v: f32, glow_cx: f32, glow_cy: f32) -> Option<[f32; 3]> {
    let badge_d = sd_rounded_box(u - 0.5, v - 0.5, 0.46, 0.46, 0.21);
    if badge_d > 0.0 {
        return None;
    }

    // Deep graphite vertical gradient (#242424 -> #1A1A1A)
    let mut color = [
        lerp(0.141, 0.102, v),
        lerp(0.141, 0.102, v),
        lerp(0.145, 0.106, v),
    ];

    // Subtle localized accent bloom
    let dx_glow = (u - glow_cx) * 1.15;
    let dy_glow = (v - glow_cy) * 1.55;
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

    Some(color)
}

fn sample_main_icon_pixel(u: f32, v: f32) -> [f32; 4] {
    let Some(mut color) = sample_badge_base(u, v, 0.415, 0.500) else {
        return [0.0, 0.0, 0.0, 0.0];
    };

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

/// Image Editor icon: bold diagonal pencil/stylus silhouette on the shared Easilith dark squircle
/// badge, unmistakably distinct from Main and Viewer even at 16x16 and 32x32.
fn sample_editor_icon_pixel(u: f32, v: f32) -> [f32; 4] {
    let Some(mut color) = sample_badge_base(u, v, 0.46, 0.54) else {
        return [0.0, 0.0, 0.0, 0.0];
    };

    // Rotated pencil coordinates centered on badge:
    // `along` points bottom-left (tip) -> top-right (cap), `across` is perpendicular.
    let du = u - 0.50;
    let dv = v - 0.50;
    let along = (du - dv) * std::f32::consts::FRAC_1_SQRT_2;
    let across = (du + dv) * std::f32::consts::FRAC_1_SQRT_2;

    const HW: f32 = 0.112;
    const TIP_X: f32 = -0.350;
    const NECK_X: f32 = -0.120;
    const TIP_R: f32 = 0.016;
    const SHAFT_END: f32 = 0.145;
    const CAP_START: f32 = 0.195;
    const CAP_END: f32 = 0.330;
    const CAP_R: f32 = 0.052;
    const LEAD_CUT: f32 = -0.268;

    let tri_hw = HW - TIP_R;
    let pencil_sdf = |a: f32, c: f32| -> (f32, f32, f32) {
        let tip = sd_triangle(a, c, TIP_X + TIP_R, 0.0, NECK_X, -tri_hw, NECK_X, tri_hw) - TIP_R;
        let shaft_cx = (NECK_X + SHAFT_END) * 0.5;
        let shaft_hx = (SHAFT_END - NECK_X) * 0.5;
        let shaft = sd_rounded_box(a - shaft_cx, c, shaft_hx, HW, 0.0);
        // Flat front edge facing the shaft, rounded eraser cap at top-right.
        let cap_flat = sd_rounded_box(a - (CAP_START + 0.042), c, 0.042, HW, 0.0);
        let cap_round = sd_rounded_box(a - (CAP_START + CAP_END) * 0.5, c, (CAP_END - CAP_START) * 0.5, HW, CAP_R);
        let cap = cap_flat.min(cap_round);
        (tip, shaft, cap)
    };

    // Soft downward contact shadow for subtle depth against the dark graphite badge.
    let s_du = u - 0.50;
    let s_dv = (v - 0.022) - 0.50;
    let s_along = (s_du - s_dv) * std::f32::consts::FRAC_1_SQRT_2;
    let s_across = (s_du + s_dv) * std::f32::consts::FRAC_1_SQRT_2;
    let (sh_tip, sh_shaft, sh_cap) = pencil_sdf(s_along, s_across);
    let sh_d = sh_tip.min(sh_shaft).min(sh_cap);
    if sh_d < 0.036 {
        let sh_alpha = (1.0 - smoothstep(-0.005, 0.036, sh_d)) * 0.34;
        color = blend_rgb(color, [0.02, 0.02, 0.03], sh_alpha);
    }

    let (tip_d, shaft_d, cap_d) = pencil_sdf(along, across);
    // Normalized shading across pencil width: 0 = top-left lit edge, 1 = bottom-right shaded edge.
    let shade_t = ((across / HW).clamp(-1.0, 1.0) + 1.0) * 0.5;

    // 1. Blue accent shaft (#4CC2FF -> #0078D4) — instant visual tie to Easilith family.
    if shaft_d <= 0.0 {
        let along_t = ((along - NECK_X) / (SHAFT_END - NECK_X)).clamp(0.0, 1.0);
        let grad = (shade_t * 0.72 + (1.0 - along_t) * 0.28).clamp(0.0, 1.0);
        let mut c = [
            lerp(0.320, 0.000, grad),
            lerp(0.780, 0.471, grad),
            lerp(1.000, 0.831, grad),
        ];
        if across < -HW + 0.026 {
            c = blend_rgb(c, [0.80, 0.95, 1.00], 0.28);
        }
        return [c[0], c[1], c[2], 1.0];
    }

    // 2. Tip cone — crisp cool silver-white with cyan-blue graphite nib.
    if tip_d <= 0.0 {
        if along <= LEAD_CUT {
            let mut c = [
                lerp(0.450, 0.040, shade_t),
                lerp(0.840, 0.520, shade_t),
                lerp(1.000, 0.890, shade_t),
            ];
            if across < 0.0 {
                c = blend_rgb(c, [0.85, 0.96, 1.00], 0.22);
            }
            return [c[0], c[1], c[2], 1.0];
        }
        let mut c = [
            lerp(0.970, 0.775, shade_t),
            lerp(0.975, 0.802, shade_t),
            lerp(0.985, 0.845, shade_t),
        ];
        if tip_d > -0.016 && across < 0.0 {
            c = blend_rgb(c, [1.0, 1.0, 1.0], 0.30);
        }
        return [c[0], c[1], c[2], 1.0];
    }

    // 3. Rear eraser/cap — crisp cool white separated from the blue shaft by a clean dark groove.
    if cap_d <= 0.0 {
        let mut c = [
            lerp(0.955, 0.785, shade_t),
            lerp(0.962, 0.810, shade_t),
            lerp(0.975, 0.850, shade_t),
        ];
        if cap_d > -0.016 && across < 0.0 {
            c = blend_rgb(c, [1.0, 1.0, 1.0], 0.32);
        }
        return [c[0], c[1], c[2], 1.0];
    }

    [color[0], color[1], color[2], 1.0]
}

/// Image Viewer icon: crisp minimalist photo frame with accent sun and twin mountain silhouette
/// on the shared Easilith dark squircle badge, cleanly legible at 16x16 and 32x32.
fn sample_viewer_icon_pixel(u: f32, v: f32) -> [f32; 4] {
    let Some(mut color) = sample_badge_base(u, v, 0.37, 0.42) else {
        return [0.0, 0.0, 0.0, 0.0];
    };

    const FRAME_HX: f32 = 0.315;
    const FRAME_HY: f32 = 0.262;
    const FRAME_R: f32 = 0.072;
    const BORDER_W: f32 = 0.058;

    const INNER_HX: f32 = FRAME_HX - BORDER_W;
    const INNER_HY: f32 = FRAME_HY - BORDER_W;
    const INNER_R: f32 = 0.026;

    // Soft contact shadow underneath the photo frame
    let sh_d = sd_rounded_box(u - 0.50, (v - 0.018) - 0.50, FRAME_HX, FRAME_HY, FRAME_R);
    if sh_d < 0.030 {
        let sh_alpha = (1.0 - smoothstep(-0.005, 0.030, sh_d)) * 0.34;
        color = blend_rgb(color, [0.02, 0.02, 0.03], sh_alpha);
    }

    let outer_d = sd_rounded_box(u - 0.50, v - 0.50, FRAME_HX, FRAME_HY, FRAME_R);
    if outer_d > 0.0 {
        return [color[0], color[1], color[2], 1.0];
    }

    let inner_d = sd_rounded_box(u - 0.50, v - 0.50, INNER_HX, INNER_HY, INNER_R);

    // Outer frame stroke — crisp cool white (#F6F7F9 -> #D2D8E0)
    if inner_d > 0.0 {
        let vt = ((v - (0.50 - FRAME_HY)) / (2.0 * FRAME_HY)).clamp(0.0, 1.0);
        let mut c = [
            lerp(0.965, 0.835, vt),
            lerp(0.969, 0.852, vt),
            lerp(0.976, 0.880, vt),
        ];
        if outer_d > -0.014 && v < 0.50 {
            c = blend_rgb(c, [1.0, 1.0, 1.0], 0.32);
        }
        return [c[0], c[1], c[2], 1.0];
    }

    // Inner recessed photo canvas (#161920 -> #101218)
    let ivt = ((v - (0.50 - INNER_HY)) / (2.0 * INNER_HY)).clamp(0.0, 1.0);
    let mut inner_col = [
        lerp(0.090, 0.063, ivt),
        lerp(0.102, 0.071, ivt),
        lerp(0.125, 0.090, ivt),
    ];

    // Accent blue sun dot in upper-left of inner frame
    let sun_dx = u - 0.362;
    let sun_dy = v - 0.398;
    let sun_d = (sun_dx * sun_dx + sun_dy * sun_dy).sqrt() - 0.056;
    if sun_d <= 0.0 {
        let st = ((sun_dx + sun_dy) / 0.112 + 0.5).clamp(0.0, 1.0);
        let c = [
            lerp(0.420, 0.040, st),
            lerp(0.840, 0.520, st),
            lerp(1.000, 0.880, st),
        ];
        return [c[0], c[1], c[2], 1.0];
    }

    // Main foreground mountain peak — crisp cool silver-white (#EFF2F7 -> #C4CCD8)
    let main_peak_d = sd_triangle(u, v, 0.365, 0.720, 0.578, 0.428, 0.785, 0.720);
    if main_peak_d <= 0.0 {
        let mt = ((v - 0.428) / 0.280).clamp(0.0, 1.0);
        let c = [
            lerp(0.945, 0.768, mt),
            lerp(0.953, 0.796, mt),
            lerp(0.968, 0.838, mt),
        ];
        return [c[0], c[1], c[2], 1.0];
    }

    // Secondary left ridge — Win11 accent blue (#4CC2FF -> #0078D4)
    let left_peak_d = sd_triangle(u, v, 0.220, 0.720, 0.392, 0.520, 0.560, 0.720);
    if left_peak_d <= 0.0 {
        let mt = ((v - 0.520) / 0.200).clamp(0.0, 1.0);
        let c = [
            lerp(0.298, 0.000, mt),
            lerp(0.761, 0.471, mt),
            lerp(1.000, 0.831, mt),
        ];
        return [c[0], c[1], c[2], 1.0];
    }

    // Subtle soft glow inside sky near the sun
    let sky_glow = (1.0 - (sun_dx * sun_dx + sun_dy * sun_dy).sqrt() * 4.0).clamp(0.0, 1.0);
    inner_col = blend_rgb(inner_col, [0.16, 0.62, 0.96], sky_glow * sky_glow * 0.16);
    [inner_col[0], inner_col[1], inner_col[2], 1.0]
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
#[allow(clippy::too_many_arguments)]
fn sd_triangle(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> f32 {
    let e0x = bx - ax;
    let e0y = by - ay;
    let e1x = cx - bx;
    let e1y = cy - by;
    let e2x = ax - cx;
    let e2y = ay - cy;

    let v0x = px - ax;
    let v0y = py - ay;
    let v1x = px - bx;
    let v1y = py - by;
    let v2x = px - cx;
    let v2y = py - cy;

    let t0 = ((v0x * e0x + v0y * e0y) / (e0x * e0x + e0y * e0y)).clamp(0.0, 1.0);
    let t1 = ((v1x * e1x + v1y * e1y) / (e1x * e1x + e1y * e1y)).clamp(0.0, 1.0);
    let t2 = ((v2x * e2x + v2y * e2y) / (e2x * e2x + e2y * e2y)).clamp(0.0, 1.0);

    let pq0x = v0x - e0x * t0;
    let pq0y = v0y - e0y * t0;
    let pq1x = v1x - e1x * t1;
    let pq1y = v1y - e1y * t1;
    let pq2x = v2x - e2x * t2;
    let pq2y = v2y - e2y * t2;

    let s = (e0x * e2y - e0y * e2x).signum();
    let d0 = (pq0x * pq0x + pq0y * pq0y, s * (v0x * e0y - v0y * e0x));
    let d1 = (pq1x * pq1x + pq1y * pq1y, s * (v1x * e1y - v1y * e1x));
    let d2 = (pq2x * pq2x + pq2y * pq2y, s * (v2x * e2y - v2y * e2x));

    let min_sq = d0.0.min(d1.0).min(d2.0);
    let min_cross = d0.1.min(d1.1).min(d2.1);
    -min_sq.sqrt() * min_cross.signum()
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
