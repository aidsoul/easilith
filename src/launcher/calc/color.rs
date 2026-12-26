use super::expr::format_number;
use crate::launcher::index::{ItemKind, ResultSection, SearchResult};

// ============================================================================
// Color Parser & Converter (`#1e1e1e`, `#fff`, `rgb(...)`, `hsl(...)`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorInputFormat {
    Hex,
    Rgb,
    Hsl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParsedColor {
    r: u8,
    g: u8,
    b: u8,
    a: Option<u8>,
    input_fmt: ColorInputFormat,
}

pub(super) fn try_parse_color(input: &str) -> Option<Vec<SearchResult>> {
    let parsed = parse_hex_color(input)
        .or_else(|| parse_rgb_color(input))
        .or_else(|| parse_hsl_color(input))?;
    let swatch = ((parsed.r as u32) << 16) | ((parsed.g as u32) << 8) | (parsed.b as u32);
    let hex_str = match parsed.a {
        Some(a) => format!("#{:02X}{:02X}{:02X}{:02X}", parsed.r, parsed.g, parsed.b, a),
        None => format!("#{:02X}{:02X}{:02X}", parsed.r, parsed.g, parsed.b),
    };
    let rgb_str = match parsed.a {
        Some(a) => {
            let af = (a as f64 / 255.0 * 100.0).round() / 100.0;
            format!("rgba({}, {}, {}, {})", parsed.r, parsed.g, parsed.b, format_number(af))
        }
        None => format!("rgb({}, {}, {})", parsed.r, parsed.g, parsed.b),
    };
    let (h, s, l) = rgb_to_hsl(parsed.r, parsed.g, parsed.b);
    let hsl_str = match parsed.a {
        Some(a) => {
            let pct = ((a as f64 / 255.0) * 100.0).round() as u32;
            format!("hsla({}°, {}%, {}%, {}%)", h, s, l, pct)
        }
        None => format!("hsl({}°, {}%, {}%)", h, s, l),
    };

    let (row0, row0_sub, row1, row1_sub) = match parsed.input_fmt {
        ColorInputFormat::Hex => (
            rgb_str.clone(),
            format!("{}  ·  {}", hex_str, hsl_str),
            hsl_str.clone(),
            format!("{}  ·  {}", hex_str, rgb_str),
        ),
        ColorInputFormat::Rgb => (
            hex_str.clone(),
            format!("{}  ·  {}", rgb_str, hsl_str),
            hsl_str.clone(),
            format!("{}  ·  {}", hex_str, rgb_str),
        ),
        ColorInputFormat::Hsl => (
            hex_str.clone(),
            format!("{}  ·  {}", rgb_str, hsl_str),
            rgb_str.clone(),
            format!("{}  ·  {}", hex_str, hsl_str),
        ),
    };

    Some(vec![
        SearchResult {
            path_key: "color::0".into(),
            path_orig: row0.clone(),
            name_orig: row0,
            subtitle: row0_sub,
            kind: ItemKind::Color,
            section: ResultSection::None,
            match_positions: Vec::new(),
            score: 10_000,
            color_swatch: Some(swatch),
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "color::1".into(),
            path_orig: row1.clone(),
            name_orig: row1,
            subtitle: row1_sub,
            kind: ItemKind::Color,
            section: ResultSection::None,
            match_positions: Vec::new(),
            score: 9_990,
            color_swatch: Some(swatch),
            window_hwnd: 0,
        },
    ])
}

fn parse_hex_color(input: &str) -> Option<ParsedColor> {
    let hex = input.strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(ParsedColor {
                r,
                g,
                b,
                a: None,
                input_fmt: ColorInputFormat::Hex,
            })
        }
        4 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
            Some(ParsedColor {
                r,
                g,
                b,
                a: Some(a),
                input_fmt: ColorInputFormat::Hex,
            })
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(ParsedColor {
                r,
                g,
                b,
                a: None,
                input_fmt: ColorInputFormat::Hex,
            })
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some(ParsedColor {
                r,
                g,
                b,
                a: Some(a),
                input_fmt: ColorInputFormat::Hex,
            })
        }
        _ => None,
    }
}

fn parse_alpha_component(a_str: &str) -> Option<u8> {
    if let Some(pct) = a_str.strip_suffix('%') {
        let v: f64 = pct.trim().parse().ok()?;
        if !(0.0..=100.0).contains(&v) {
            return None;
        }
        Some((v / 100.0 * 255.0).round() as u8)
    } else {
        let v: f64 = a_str.parse().ok()?;
        if (0.0..=1.0).contains(&v) {
            Some((v * 255.0).round() as u8)
        } else if (0.0..=255.0).contains(&v) && v.fract() == 0.0 {
            Some(v as u8)
        } else {
            None
        }
    }
}

fn parse_rgb_color(input: &str) -> Option<ParsedColor> {
    let lower = input.to_ascii_lowercase();
    let (is_rgba, inner) = if let Some(rest) = lower.strip_prefix("rgba(") {
        (true, rest.strip_suffix(')')?)
    } else if let Some(rest) = lower.strip_prefix("rgb(") {
        (false, rest.strip_suffix(')')?)
    } else {
        return None;
    };

    let parts: Vec<&str> = inner.split(',').map(|p| p.trim()).collect();
    if (!is_rgba && parts.len() != 3) || (is_rgba && parts.len() != 4) {
        return None;
    }

    let r: u8 = parts[0].parse().ok()?;
    let g: u8 = parts[1].parse().ok()?;
    let b: u8 = parts[2].parse().ok()?;
    let a = if is_rgba {
        Some(parse_alpha_component(parts[3])?)
    } else {
        None
    };

    Some(ParsedColor {
        r,
        g,
        b,
        a,
        input_fmt: ColorInputFormat::Rgb,
    })
}

fn parse_hsl_color(input: &str) -> Option<ParsedColor> {
    let lower = input.to_ascii_lowercase();
    let (is_hsla, inner) = if let Some(rest) = lower.strip_prefix("hsla(") {
        (true, rest.strip_suffix(')')?)
    } else if let Some(rest) = lower.strip_prefix("hsl(") {
        (false, rest.strip_suffix(')')?)
    } else {
        return None;
    };

    let parts: Vec<&str> = inner.split(',').map(|p| p.trim()).collect();
    if (!is_hsla && parts.len() != 3) || (is_hsla && parts.len() != 4) {
        return None;
    }

    let h_raw = parts[0]
        .strip_suffix("deg")
        .or_else(|| parts[0].strip_suffix('°'))
        .unwrap_or(parts[0])
        .trim();
    let h_deg: f64 = h_raw.parse().ok()?;
    let s_pct: f64 = parts[1].strip_suffix('%').unwrap_or(parts[1]).trim().parse().ok()?;
    let l_pct: f64 = parts[2].strip_suffix('%').unwrap_or(parts[2]).trim().parse().ok()?;
    if !h_deg.is_finite() || !(0.0..=100.0).contains(&s_pct) || !(0.0..=100.0).contains(&l_pct) {
        return None;
    }
    let a = if is_hsla {
        Some(parse_alpha_component(parts[3])?)
    } else {
        None
    };

    let (r, g, b) = hsl_to_rgb(h_deg, s_pct / 100.0, l_pct / 100.0);
    Some(ParsedColor {
        r,
        g,
        b,
        a,
        input_fmt: ColorInputFormat::Hsl,
    })
}

fn hsl_to_rgb(h_deg: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let h = h_deg.rem_euclid(360.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c * 0.5;
    let (rf, gf, bf) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    (
        ((rf + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((gf + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((bf + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (u16, u8, u8) {
    let rf = r as f64 / 255.0;
    let gf = g as f64 / 255.0;
    let bf = b as f64 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;

    if d.abs() < 1e-9 {
        return (0, 0, (l * 100.0).round() as u8);
    }

    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };

    let mut h = if (max - rf).abs() < 1e-9 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-9 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h *= 60.0;

    (
        (h.round() as i32).rem_euclid(360) as u16,
        (s * 100.0).round().clamp(0.0, 100.0) as u8,
        (l * 100.0).round().clamp(0.0, 100.0) as u8,
    )
}
