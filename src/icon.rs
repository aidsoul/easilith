/// Identifies which embedded/procedural application icon to render.
/// Resource IDs match `build.rs` (`1` = Main, `2` = Editor, `3` = Viewer).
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

/// Image Editor icon: photo frame with twin rounded mountains, accent sun, adjustment slider,
/// and diagonal stylus with cutout halo on the shared Easilith dark squircle badge.
fn sample_editor_icon_pixel(u: f32, v: f32) -> [f32; 4] {
    let Some(badge) = sample_badge_base(u, v, 0.50, 0.44) else {
        return [0.0, 0.0, 0.0, 0.0];
    };
    let mut color = badge;

    const FRAME_CX: f32 = 0.490;
    const FRAME_CY: f32 = 0.500;
    const FRAME_HX: f32 = 0.295;
    const FRAME_HY: f32 = 0.290;
    const FRAME_R: f32 = 0.082;
    const BORDER_W: f32 = 0.046;

    const INNER_HX: f32 = FRAME_HX - BORDER_W;
    const INNER_HY: f32 = FRAME_HY - BORDER_W;
    const INNER_R: f32 = 0.040;

    const DIV_TOP: f32 = 0.606;
    const DIV_BOT: f32 = 0.648;

    // Stylus geometry in local tip-origin coordinates rotated -45 deg.
    const TIP_X: f32 = 0.604;
    const TIP_Y: f32 = 0.695;
    const PEN_HW: f32 = 0.034;
    const TIP_LEN: f32 = 0.086;
    const TIP_R: f32 = 0.005;
    const BAND_START: f32 = 0.268;
    const BAND_END: f32 = 0.294;
    const CAP_CENTER: f32 = 0.332;
    const CUTOUT_W: f32 = 0.024;

    let dxp = u - TIP_X;
    let dyp = v - TIP_Y;
    let along = (dxp - dyp) * std::f32::consts::FRAC_1_SQRT_2;
    let across = (dxp + dyp) * std::f32::consts::FRAC_1_SQRT_2;

    // Keep cone shoulders flush with PEN_HW for a seamless join to the shaft.
    let tri_hw = PEN_HW - TIP_R;
    let tip_d = sd_triangle(along, across, 0.008, 0.0, TIP_LEN, -tri_hw, TIP_LEN, tri_hw) - TIP_R;
    let body_center = (TIP_LEN + CAP_CENTER) * 0.5;
    let body_half_len = (CAP_CENTER - TIP_LEN) * 0.5;
    let body_d = sd_rounded_box(along - body_center, across, body_half_len, PEN_HW, 0.0);
    let cap_dx = along - CAP_CENTER;
    let cap_d = (cap_dx * cap_dx + across * across).sqrt() - PEN_HW;
    let pen_d = tip_d.min(body_d).min(cap_d);

    // Soft contact shadow underneath the photo frame.
    let sh_d = sd_rounded_box(u - FRAME_CX, (v - 0.018) - FRAME_CY, FRAME_HX, FRAME_HY, FRAME_R);
    if sh_d < 0.030 {
        let sh_alpha = (1.0 - smoothstep(-0.005, 0.030, sh_d)) * 0.34;
        color = blend_rgb(color, [0.02, 0.02, 0.03], sh_alpha);
    }

    let outer_d = sd_rounded_box(u - FRAME_CX, v - FRAME_CY, FRAME_HX, FRAME_HY, FRAME_R);
    if outer_d <= 0.0 {
        let inner_d = sd_rounded_box(u - FRAME_CX, v - FRAME_CY, INNER_HX, INNER_HY, INNER_R);
        if inner_d > 0.0 || (DIV_TOP..=DIV_BOT).contains(&v) {
            let vt = ((v - (FRAME_CY - FRAME_HY)) / (2.0 * FRAME_HY)).clamp(0.0, 1.0);
            let mut c = [
                lerp(0.965, 0.835, vt),
                lerp(0.969, 0.855, vt),
                lerp(0.976, 0.885, vt),
            ];
            if outer_d > -0.013 {
                let rim_fade = 1.0 - smoothstep(FRAME_CY - 0.14, FRAME_CY + 0.12, v);
                c = blend_rgb(c, [1.0, 1.0, 1.0], 0.32 * rim_fade);
            }
            color = c;
        } else if v < DIV_TOP {
            let top_y = FRAME_CY - INNER_HY;
            let ivt = ((v - top_y) / (DIV_TOP - top_y)).clamp(0.0, 1.0);
            let mut ic = [
                lerp(0.088, 0.060, ivt),
                lerp(0.098, 0.068, ivt),
                lerp(0.120, 0.086, ivt),
            ];

            let sun_dx = u - 0.542;
            let sun_dy = v - 0.365;
            let sun_r = (sun_dx * sun_dx + sun_dy * sun_dy).sqrt();
            let sky_glow = (1.0 - sun_r * 4.0).clamp(0.0, 1.0);
            ic = blend_rgb(ic, [0.16, 0.62, 0.96], sky_glow * sky_glow * 0.16);

            let white_peak_d =
                sd_triangle(u, v, 0.210, DIV_TOP + 0.025, 0.382, 0.422, 0.578, DIV_TOP + 0.025)
                    - 0.020;
            let blue_peak_d =
                sd_triangle(u, v, 0.465, DIV_TOP + 0.025, 0.625, 0.462, 0.775, DIV_TOP + 0.025)
                    - 0.022;
            let sun_d = sun_r - 0.050;

            if white_peak_d <= 0.0 {
                let mt = ((v - 0.405) / (DIV_TOP - 0.405)).clamp(0.0, 1.0);
                ic = [
                    lerp(0.955, 0.790, mt),
                    lerp(0.962, 0.818, mt),
                    lerp(0.976, 0.858, mt),
                ];
            } else if blue_peak_d <= 0.0 {
                let mt = ((v - 0.440) / (DIV_TOP - 0.440)).clamp(0.0, 1.0);
                ic = [
                    lerp(0.298, 0.000, mt),
                    lerp(0.761, 0.471, mt),
                    lerp(1.000, 0.831, mt),
                ];
            } else if sun_d <= 0.0 {
                let st = ((sun_dx + sun_dy) / 0.100 + 0.5).clamp(0.0, 1.0);
                ic = [
                    lerp(0.490, 0.020, st),
                    lerp(0.855, 0.500, st),
                    lerp(1.000, 0.890, st),
                ];
            }
            color = ic;
        } else {
            let bot_y = FRAME_CY + INNER_HY;
            let svt = ((v - DIV_BOT) / (bot_y - DIV_BOT)).clamp(0.0, 1.0);
            let mut ic = [
                lerp(0.075, 0.058, svt),
                lerp(0.082, 0.064, svt),
                lerp(0.098, 0.078, svt),
            ];

            let slider_cy = (DIV_BOT + bot_y) * 0.5;
            const TRACK_HX: f32 = 0.198;
            const TRACK_HY: f32 = 0.018;
            const KNOB_CX: f32 = 0.505;
            const KNOB_HX: f32 = 0.020;
            const KNOB_HY: f32 = 0.034;

            let track_d = sd_rounded_box(u - FRAME_CX, v - slider_cy, TRACK_HX, TRACK_HY, TRACK_HY);
            if track_d <= 0.0 {
                if u <= KNOB_CX {
                    let ut = ((u - (FRAME_CX - TRACK_HX)) / (KNOB_CX - (FRAME_CX - TRACK_HX)))
                        .clamp(0.0, 1.0);
                    ic = [
                        lerp(0.000, 0.300, ut),
                        lerp(0.470, 0.760, ut),
                        lerp(0.850, 1.000, ut),
                    ];
                } else {
                    ic = [0.31, 0.34, 0.39];
                }
            }

            let knob_sh =
                sd_rounded_box(u - KNOB_CX, (v - 0.008) - slider_cy, KNOB_HX, KNOB_HY, KNOB_HX);
            if knob_sh < 0.016 {
                let sa = (1.0 - smoothstep(-0.003, 0.016, knob_sh)) * 0.38;
                ic = blend_rgb(ic, [0.02, 0.02, 0.03], sa);
            }

            let knob_d = sd_rounded_box(u - KNOB_CX, v - slider_cy, KNOB_HX, KNOB_HY, KNOB_HX);
            if knob_d <= 0.0 {
                let vt = ((v - (slider_cy - KNOB_HY)) / (2.0 * KNOB_HY)).clamp(0.0, 1.0);
                ic = [
                    lerp(0.970, 0.840, vt),
                    lerp(0.975, 0.860, vt),
                    lerp(0.985, 0.890, vt),
                ];
            }
            color = ic;
        }
    }

    // Stylus cutout halo and soft shadow cleanly separate the pencil from the frame.
    if pen_d < CUTOUT_W {
        let mut cut_col = badge;
        if pen_d < 0.016 {
            let sa = (1.0 - smoothstep(0.0, 0.016, pen_d)) * 0.28;
            cut_col = blend_rgb(cut_col, [0.01, 0.01, 0.02], sa);
        }
        color = cut_col;
    }

    if pen_d <= 0.0 {
        let shade_t = ((across / PEN_HW).clamp(-1.0, 1.0) + 1.0) * 0.5;
        let c = if (BAND_START..=BAND_END).contains(&along) {
            [
                lerp(0.320, 0.000, shade_t),
                lerp(0.780, 0.470, shade_t),
                lerp(1.000, 0.840, shade_t),
            ]
        } else if along > BAND_END {
            [
                lerp(0.960, 0.820, shade_t),
                lerp(0.970, 0.840, shade_t),
                lerp(0.980, 0.880, shade_t),
            ]
        } else {
            [
                lerp(0.980, 0.820, shade_t),
                lerp(0.985, 0.845, shade_t),
                lerp(0.992, 0.880, shade_t),
            ]
        };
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
