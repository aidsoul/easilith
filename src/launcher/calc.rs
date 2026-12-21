use super::index::{ItemKind, ResultSection, SearchResult};

/// Evaluates on-the-fly calculator expressions, base conversions (`0xFF`, `0b1010`, `255 to hex`),
/// percentages (`200 + 15%`, `15% of 200`), and color conversions (`#1e1e1e`, `rgb(30, 30, 30)`).
///
/// Pure in-memory evaluation with zero disk I/O, zero DB writes, and zero background state.
/// - When `raw_query` starts with `=`, returns `(true, results)` meaning exclusive calculator mode.
/// - Otherwise returns `(false, results)` so unambiguous expressions/colors prepend above search hits.
pub fn evaluate_query(raw_query: &str) -> (bool, Vec<SearchResult>) {
    let trimmed = raw_query.trim();
    if trimmed.is_empty() {
        return (false, Vec::new());
    }

    let (explicit, expr_raw) = if let Some(rest) = trimmed.strip_prefix('=') {
        (true, rest.trim())
    } else {
        (false, trimmed)
    };

    if expr_raw.is_empty() {
        if explicit {
            return (
                true,
                vec![SearchResult {
                    path_key: "calc::hint".into(),
                    path_orig: String::new(),
                    name_orig: "Введите выражение, число или цвет".into(),
                    subtitle: "Например: = 1920*9/16, 0xFF, 200 + 15%, #1e1e1e, rgb(30, 30, 30)"
                        .into(),
                    kind: ItemKind::Calculator,
                    section: ResultSection::None,
                    match_positions: Vec::new(),
                    score: 10_000,
                    color_swatch: None,
                    window_hwnd: 0,
                }],
            );
        }
        return (false, Vec::new());
    }

    // 1. Color converter: `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb(r, g, b)`, `rgba(r, g, b, a)`
    if let Some(results) = try_parse_color(expr_raw) {
        return (explicit, results);
    }

    // 2. Timezone converter: `14:30 msk to utc`, `now utc в pst`, `msk -> jst`, `18:00 utc+3 in est`
    if let Some(results) = try_eval_timezone_conversion(expr_raw) {
        return (explicit, results);
    }

    // 3. Unit converter: `10 km to mi`, `5 kg в lb`, `1024 mib to gib`, `2.5 h -> min`, `3 l in gal`
    if let Some(results) = try_eval_unit_conversion(expr_raw) {
        return (explicit, results);
    }

    // 4. Base conversion / arithmetic expression evaluation
    if let Some(results) = try_eval_expression(expr_raw, explicit) {
        return (explicit, results);
    }

    (explicit, Vec::new())
}

// ============================================================================
// Unit & Timezone Converter
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitCategory {
    Length,
    Weight,
    Volume,
    Data,
    Time,
}

#[derive(Debug, Clone, Copy)]
struct UnitDef {
    category: UnitCategory,
    /// Conversion factor to the category's base unit (m, g, l, byte, s).
    to_base: f64,
    symbol: &'static str,
    note: Option<&'static str>,
}

fn split_conversion_separator(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.trim();
    if let Some((lhs, rhs)) = trimmed.split_once("->") {
        let lhs = lhs.trim();
        let rhs = rhs.trim();
        if !lhs.is_empty() && !rhs.is_empty() {
            return Some((lhs, rhs));
        }
    }

    // Match word separators (" to ", " in ", " в ") case-insensitively with UTF-8 safe indices.
    let lower = trimmed.to_lowercase();
    for sep in [" to ", " in ", " в "] {
        if let Some(pos) = lower.rfind(sep) {
            // Map byte offset from `lower` back to `trimmed` safely via char count.
            let char_idx = lower[..pos].chars().count();
            let sep_chars = sep.chars().count();
            let mut chars = trimmed.char_indices();
            let lhs_end = chars.nth(char_idx).map(|(i, _)| i)?;
            let rhs_start = trimmed[lhs_end..]
                .char_indices()
                .nth(sep_chars)
                .map(|(i, _)| lhs_end + i)?;
            let lhs = trimmed[..lhs_end].trim();
            let rhs = trimmed[rhs_start..].trim();
            if !lhs.is_empty() && !rhs.is_empty() {
                return Some((lhs, rhs));
            }
        }
    }
    None
}

fn lookup_unit(raw: &str) -> Option<UnitDef> {
    let key = raw.trim().to_lowercase();
    let def = |category, to_base, symbol, note| UnitDef {
        category,
        to_base,
        symbol,
        note,
    };

    match key.as_str() {
        // Length (base: meter)
        "mm" | "мм" => Some(def(UnitCategory::Length, 0.001, "mm", None)),
        "cm" | "см" => Some(def(UnitCategory::Length, 0.01, "cm", None)),
        "dm" | "дм" => Some(def(UnitCategory::Length, 0.1, "dm", None)),
        "m" | "м" => Some(def(UnitCategory::Length, 1.0, "m", None)),
        "km" | "км" => Some(def(UnitCategory::Length, 1_000.0, "km", None)),
        "in" | "inch" | "inches" | "дюйм" | "дюйма" | "дюймов" => {
            Some(def(UnitCategory::Length, 0.0254, "in", None))
        }
        "ft" | "foot" | "feet" | "фут" | "фута" | "футов" => {
            Some(def(UnitCategory::Length, 0.3048, "ft", None))
        }
        "yd" | "yard" | "yards" | "ярд" | "ярда" | "ярдов" => {
            Some(def(UnitCategory::Length, 0.9144, "yd", None))
        }
        "mi" | "mile" | "miles" | "миля" | "мили" | "миль" => {
            Some(def(UnitCategory::Length, 1_609.344, "mi", None))
        }

        // Weight / Mass (base: gram)
        "mg" | "мг" => Some(def(UnitCategory::Weight, 0.001, "mg", None)),
        "g" | "г" | "гр" => Some(def(UnitCategory::Weight, 1.0, "g", None)),
        "kg" | "кг" => Some(def(UnitCategory::Weight, 1_000.0, "kg", None)),
        "t" | "т" | "ton" | "tonne" | "тонна" | "тонны" | "тонн" => {
            Some(def(UnitCategory::Weight, 1_000_000.0, "t", None))
        }
        "oz" | "ounce" | "ounces" | "унция" | "унции" | "унций" => {
            Some(def(UnitCategory::Weight, 28.349_523_125, "oz", None))
        }
        "lb" | "lbs" | "pound" | "pounds" | "фунт" | "фунта" | "фунтов" => {
            Some(def(UnitCategory::Weight, 453.592_37, "lb", None))
        }

        // Volume (base: liter)
        "ml" | "мл" => Some(def(UnitCategory::Volume, 0.001, "ml", None)),
        "cl" | "сл" => Some(def(UnitCategory::Volume, 0.01, "cl", None)),
        "dl" | "дл" => Some(def(UnitCategory::Volume, 0.1, "dl", None)),
        "l" | "л" | "liter" | "liters" | "литр" | "литра" | "литров" => {
            Some(def(UnitCategory::Volume, 1.0, "l", None))
        }
        "m3" | "m^3" | "м3" | "м^3" => Some(def(UnitCategory::Volume, 1_000.0, "m³", None)),
        "tsp" | "чл" => Some(def(UnitCategory::Volume, 0.004_928_921_593_75, "tsp", Some("US"))),
        "tbsp" | "стл" => Some(def(UnitCategory::Volume, 0.014_786_764_781_25, "tbsp", Some("US"))),
        "floz" | "fl.oz" => {
            Some(def(UnitCategory::Volume, 0.029_573_529_562_5, "fl oz", Some("US")))
        }
        "cup" | "cups" | "стакан" | "стакана" | "стаканов" => {
            Some(def(UnitCategory::Volume, 0.236_588_236_5, "cup", Some("US")))
        }
        "pt" | "pint" | "pints" | "пинта" | "пинты" | "пинт" => {
            Some(def(UnitCategory::Volume, 0.473_176_473, "pt", Some("US")))
        }
        "qt" | "quart" | "quarts" | "кварта" | "кварты" | "кварт" => {
            Some(def(UnitCategory::Volume, 0.946_352_946, "qt", Some("US")))
        }
        "gal" | "gallon" | "gallons" | "галлон" | "галлона" | "галлонов" => {
            Some(def(UnitCategory::Volume, 3.785_411_784, "gal", Some("US")))
        }

        // Bytes / Data (base: byte; SI 1000 and IEC 1024)
        "bit" | "bits" | "бит" | "бита" | "битов" => {
            Some(def(UnitCategory::Data, 0.125, "bit", None))
        }
        "b" | "byte" | "bytes" | "б" | "байт" | "байта" | "байтов" => {
            Some(def(UnitCategory::Data, 1.0, "B", None))
        }
        "kb" | "кб" => Some(def(UnitCategory::Data, 1_000.0, "KB", Some("SI 1000"))),
        "mb" | "мб" => Some(def(UnitCategory::Data, 1_000_000.0, "MB", Some("SI 1000"))),
        "gb" | "гб" => Some(def(UnitCategory::Data, 1_000_000_000.0, "GB", Some("SI 1000"))),
        "tb" | "тб" => Some(def(UnitCategory::Data, 1_000_000_000_000.0, "TB", Some("SI 1000"))),
        "pb" | "пб" => {
            Some(def(UnitCategory::Data, 1_000_000_000_000_000.0, "PB", Some("SI 1000")))
        }
        "kib" | "киб" => Some(def(UnitCategory::Data, 1_024.0, "KiB", Some("IEC 1024"))),
        "mib" | "миб" => Some(def(UnitCategory::Data, 1_048_576.0, "MiB", Some("IEC 1024"))),
        "gib" | "гиб" => {
            Some(def(UnitCategory::Data, 1_073_741_824.0, "GiB", Some("IEC 1024")))
        }
        "tib" | "тиб" => {
            Some(def(UnitCategory::Data, 1_099_511_627_776.0, "TiB", Some("IEC 1024")))
        }
        "pib" | "пиб" => {
            Some(def(UnitCategory::Data, 1_125_899_906_842_624.0, "PiB", Some("IEC 1024")))
        }

        // Time (base: second)
        "ns" | "нс" => Some(def(UnitCategory::Time, 1e-9, "ns", None)),
        "us" | "µs" | "μs" | "мкс" => Some(def(UnitCategory::Time, 1e-6, "µs", None)),
        "ms" | "мс" => Some(def(UnitCategory::Time, 0.001, "ms", None)),
        "s" | "sec" | "secs" | "second" | "seconds" | "с" | "сек" => {
            Some(def(UnitCategory::Time, 1.0, "s", None))
        }
        "min" | "mins" | "minute" | "minutes" | "мин" => {
            Some(def(UnitCategory::Time, 60.0, "min", None))
        }
        "h" | "hr" | "hrs" | "hour" | "hours" | "ч" | "час" | "часа" | "часов" => {
            Some(def(UnitCategory::Time, 3_600.0, "h", None))
        }
        "d" | "day" | "days" | "д" | "дн" | "день" | "дня" | "дней" => {
            Some(def(UnitCategory::Time, 86_400.0, "d", None))
        }
        "w" | "wk" | "week" | "weeks" | "нед" | "неделя" | "недели" | "недель" => {
            Some(def(UnitCategory::Time, 604_800.0, "w", None))
        }
        _ => None,
    }
}

fn parse_number_and_unit(lhs: &str) -> Option<(f64, &str)> {
    let trimmed = lhs.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut split_idx = 0usize;
    let mut seen_digit = false;
    let mut seen_dot = false;
    for (idx, ch) in trimmed.char_indices() {
        if idx == 0 && (ch == '-' || ch == '+') {
            split_idx = idx + ch.len_utf8();
        } else if ch.is_ascii_digit() {
            seen_digit = true;
            split_idx = idx + ch.len_utf8();
        } else if (ch == '.' || ch == ',') && !seen_dot && seen_digit {
            seen_dot = true;
            split_idx = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if !seen_digit {
        return None;
    }
    let num_str = trimmed[..split_idx].trim().replace(',', ".");
    let unit_str = trimmed[split_idx..].trim();
    if unit_str.is_empty() {
        return None;
    }
    let val: f64 = num_str.parse().ok()?;
    if !val.is_finite() {
        return None;
    }
    Some((val, unit_str))
}

fn try_eval_unit_conversion(input: &str) -> Option<Vec<SearchResult>> {
    let (lhs, rhs) = split_conversion_separator(input)?;
    let (value, from_raw) = parse_number_and_unit(lhs)?;
    let from = lookup_unit(from_raw)?;
    let to = lookup_unit(rhs)?;
    if from.category != to.category {
        return None;
    }

    let converted = value * from.to_base / to.to_base;
    if !converted.is_finite() {
        return None;
    }

    let out_num = format_unit_number(converted);
    let in_num = format_unit_number(value);
    let value_str = format!("{} {}", out_num, to.symbol);
    let mut subtitle = format!("{} {} = {} {}", in_num, from.symbol, out_num, to.symbol);
    if let (Some(fn_), Some(tn)) = (from.note, to.note) {
        if fn_ == tn {
            subtitle.push_str(&format!("  ({})", tn));
        } else {
            subtitle.push_str(&format!("  ({} → {})", fn_, tn));
        }
    } else if let Some(n) = from.note.or(to.note) {
        subtitle.push_str(&format!("  ({})", n));
    }
    subtitle.push_str("  ·  Enter — копировать");

    Some(vec![SearchResult {
        path_key: "calc::unit".into(),
        path_orig: out_num,
        name_orig: value_str,
        subtitle,
        kind: ItemKind::Calculator,
        section: ResultSection::None,
        match_positions: Vec::new(),
        score: 10_000,
        color_swatch: None,
        window_hwnd: 0,
    }])
}

fn format_unit_number(val: f64) -> String {
    if val == 0.0 {
        return "0".into();
    }
    let abs = val.abs();
    if (1e-6..1e12).contains(&abs) {
        // Round to 6 significant fractional digits and strip trailing zeroes.
        let formatted = format!("{:.6}", val);
        let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
        if trimmed == "-0" {
            "0".into()
        } else {
            trimmed.into()
        }
    } else {
        format_number(val)
    }
}

#[derive(Debug, Clone, Copy)]
struct TzSpec {
    offset_mins: i32,
    label: &'static str,
}

fn parse_timezone(raw: &str) -> Option<(i32, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let upper = trimmed.to_uppercase();

    // Parse dynamic UTC±H[:MM] / GMT±H[:MM] offsets.
    for prefix in ["UTC", "GMT"] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            if rest.is_empty() {
                return Some((0, "UTC".into()));
            }
            let (sign, digits) = if let Some(r) = rest.strip_prefix('+') {
                (1, r)
            } else if let Some(r) = rest.strip_prefix('-') {
                (-1, r)
            } else {
                continue;
            };
            let (h_str, m_str) = if let Some((h, m)) = digits.split_once(':') {
                (h, m)
            } else {
                (digits, "0")
            };
            if h_str.is_empty() || !h_str.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            if !m_str.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let hours: i32 = h_str.parse().ok()?;
            let mins: i32 = m_str.parse().ok()?;
            if hours > 14 || mins >= 60 {
                return None;
            }
            let total = sign * (hours * 60 + mins);
            if !(-720..=840).contains(&total) {
                return None;
            }
            let label = if mins == 0 {
                format!("UTC{}{}", if sign >= 0 { "+" } else { "-" }, hours)
            } else {
                format!("UTC{}{}:{:02}", if sign >= 0 { "+" } else { "-" }, hours, mins)
            };
            return Some((total, label));
        }
    }

    let spec = match upper.as_str() {
        "UTC" | "GMT" | "Z" => TzSpec { offset_mins: 0, label: "UTC" },
        "CET" => TzSpec { offset_mins: 60, label: "CET" },
        "BST" | "WEST" => TzSpec { offset_mins: 60, label: "BST" },
        "CEST" | "EET" | "SAST" | "CAT" => TzSpec { offset_mins: 120, label: "EET" },
        "EEST" | "MSK" | "МСК" | "TRT" | "EAT" => TzSpec { offset_mins: 180, label: "MSK" },
        "SAMT" | "GST" | "AZT" => TzSpec { offset_mins: 240, label: "UTC+4" },
        "YEKT" | "ЕКБ" | "PKT" | "UZT" => TzSpec { offset_mins: 300, label: "YEKT" },
        "IST" => TzSpec { offset_mins: 330, label: "IST" },
        "OMST" | "ОМСК" | "KGT" => TzSpec { offset_mins: 360, label: "OMST" },
        "KRAT" | "ICT" | "WIB" => TzSpec { offset_mins: 420, label: "KRAT" },
        "IRKT" | "SGT" | "BJT" | "HKT" | "AWST" | "CST_CN" => {
            TzSpec { offset_mins: 480, label: "UTC+8" }
        }
        "YAKT" | "JST" | "KST" => TzSpec { offset_mins: 540, label: "JST" },
        "VLAT" | "AEST" => TzSpec { offset_mins: 600, label: "AEST" },
        "NZST" => TzSpec { offset_mins: 720, label: "NZST" },
        "EST" => TzSpec { offset_mins: -300, label: "EST" },
        "EDT" => TzSpec { offset_mins: -240, label: "EDT" },
        "CST" => TzSpec { offset_mins: -360, label: "CST" },
        "CDT" => TzSpec { offset_mins: -300, label: "CDT" },
        "MST" => TzSpec { offset_mins: -420, label: "MST" },
        "MDT" => TzSpec { offset_mins: -360, label: "MDT" },
        "PST" => TzSpec { offset_mins: -480, label: "PST" },
        "PDT" => TzSpec { offset_mins: -420, label: "PDT" },
        "AKST" => TzSpec { offset_mins: -540, label: "AKST" },
        "HST" => TzSpec { offset_mins: -600, label: "HST" },
        "BRT" | "ART" => TzSpec { offset_mins: -180, label: "UTC-3" },
        _ => return None,
    };
    Some((spec.offset_mins, spec.label.to_string()))
}

fn parse_hh_mm(raw: &str) -> Option<(i32, i32)> {
    let (h_str, m_str) = raw.split_once(':')?;
    if h_str.is_empty() || h_str.len() > 2 || m_str.len() != 2 {
        return None;
    }
    if !h_str.bytes().all(|b| b.is_ascii_digit()) || !m_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i32 = h_str.parse().ok()?;
    let m: i32 = m_str.parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some((h, m))
}

fn current_utc_mins_of_day() -> i32 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    ((secs % 86_400) / 60) as i32
}

fn try_eval_timezone_conversion(input: &str) -> Option<Vec<SearchResult>> {
    let (lhs, rhs) = split_conversion_separator(input)?;
    let (to_offset, to_label) = parse_timezone(rhs)?;

    let parts: Vec<&str> = lhs.split_whitespace().collect();
    let (src_mins, from_offset, from_label, is_now) = match parts.as_slice() {
        // `msk to utc` (current time)
        [tz_raw] => {
            let (off, lbl) = parse_timezone(tz_raw)?;
            let utc_now = current_utc_mins_of_day();
            ((utc_now + off).rem_euclid(1440), off, lbl, true)
        }
        // `14:30 msk to utc` or `now msk to utc`
        [time_raw, tz_raw] => {
            let (off, lbl) = parse_timezone(tz_raw)?;
            let tl = time_raw.to_lowercase();
            if tl == "now" || tl == "сейчас" {
                let utc_now = current_utc_mins_of_day();
                ((utc_now + off).rem_euclid(1440), off, lbl, true)
            } else {
                let (h, m) = parse_hh_mm(time_raw)?;
                (h * 60 + m, off, lbl, false)
            }
        }
        _ => return None,
    };

    let utc_mins = src_mins - from_offset;
    let dst_total = utc_mins + to_offset;
    let day_shift = dst_total.div_euclid(1440);
    let dst_mins = dst_total.rem_euclid(1440);

    let src_h = src_mins / 60;
    let src_m = src_mins % 60;
    let dst_h = dst_mins / 60;
    let dst_m = dst_mins % 60;

    let day_suffix = match day_shift {
        0 => "",
        1 => " (+1 д)",
        -1 => " (-1 д)",
        _ if day_shift > 1 => " (+д)",
        _ => " (-д)",
    };

    let formatted_dst = format!("{:02}:{:02}{}", dst_h, dst_m, day_suffix);
    let now_tag = if is_now { "сейчас · " } else { "" };
    let subtitle = format!(
        "{}{:02}:{:02} {} → {:02}:{:02} {}{}  ·  Enter — копировать",
        now_tag, src_h, src_m, from_label, dst_h, dst_m, to_label, day_suffix
    );

    Some(vec![SearchResult {
        path_key: "calc::tz".into(),
        path_orig: format!("{:02}:{:02}", dst_h, dst_m),
        name_orig: formatted_dst,
        subtitle,
        kind: ItemKind::Calculator,
        section: ResultSection::None,
        match_positions: Vec::new(),
        score: 10_000,
        color_swatch: None,
        window_hwnd: 0,
    }])
}

// ============================================================================
// Color Parser & Converter (`#1e1e1e`, `#fff`, `rgb(30, 30, 30)`, `rgba(...)`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParsedColor {
    r: u8,
    g: u8,
    b: u8,
    a: Option<u8>,
    from_hex: bool,
}

fn try_parse_color(input: &str) -> Option<Vec<SearchResult>> {
    let parsed = parse_hex_color(input).or_else(|| parse_rgb_color(input))?;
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

    let (primary_val, alt_val) = if parsed.from_hex {
        (rgb_str.clone(), hex_str.clone())
    } else {
        (hex_str.clone(), rgb_str.clone())
    };

    let primary_sub = format!("{}  ·  {}", alt_val, hsl_str);

    Some(vec![
        SearchResult {
            path_key: "color::0".into(),
            path_orig: primary_val.clone(),
            name_orig: primary_val,
            subtitle: primary_sub,
            kind: ItemKind::Color,
            section: ResultSection::None,
            match_positions: Vec::new(),
            score: 10_000,
            color_swatch: Some(swatch),
            window_hwnd: 0,
        },
        SearchResult {
            path_key: "color::1".into(),
            path_orig: hsl_str.clone(),
            name_orig: hsl_str,
            subtitle: format!("{}  ·  {}", hex_str, rgb_str),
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
                from_hex: true,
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
                from_hex: true,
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
                from_hex: true,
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
                from_hex: true,
            })
        }
        _ => None,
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
        let a_str = parts[3];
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
                return None;
            }
        }
    } else {
        None
    };

    Some(ParsedColor {
        r,
        g,
        b,
        a,
        from_hex: false,
    })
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

// ============================================================================
// Arithmetic, Percentage & Base Conversion Evaluator
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Auto,
    Hex,
    Bin,
    Oct,
    Dec,
}

fn split_output_format(input: &str) -> (&str, OutputFormat) {
    let lower = input.to_ascii_lowercase();
    for (suffix, fmt) in [
        (" to hex", OutputFormat::Hex),
        (" in hex", OutputFormat::Hex),
        (" в hex", OutputFormat::Hex),
        (" В hex", OutputFormat::Hex),
        (" to bin", OutputFormat::Bin),
        (" in bin", OutputFormat::Bin),
        (" в bin", OutputFormat::Bin),
        (" В bin", OutputFormat::Bin),
        (" to oct", OutputFormat::Oct),
        (" in oct", OutputFormat::Oct),
        (" в oct", OutputFormat::Oct),
        (" В oct", OutputFormat::Oct),
        (" to dec", OutputFormat::Dec),
        (" in dec", OutputFormat::Dec),
        (" в dec", OutputFormat::Dec),
        (" В dec", OutputFormat::Dec),
    ] {
        if lower.ends_with(suffix) {
            let cut = input.len() - suffix.len();
            return (input[..cut].trim(), fmt);
        }
    }
    (input, OutputFormat::Auto)
}

fn try_eval_expression(input: &str, explicit: bool) -> Option<Vec<SearchResult>> {
    let (expr_str, out_fmt) = split_output_format(input);
    if expr_str.is_empty() {
        return None;
    }

    // Handle natural phrasing: `15% of 200` / `15% от 200`
    let normalized = rewrite_percent_of(expr_str);
    let tokens = tokenize(&normalized)?;
    if tokens.is_empty() {
        return None;
    }

    // Guard against false positives in implicit (non-`=`) mode:
    // Require either an explicit base conversion, a hex/bin/oct literal, an operator,
    // a percent sign, or a function call (so plain numbers like `2024` or filenames don't trigger).
    let has_radix_literal = tokens.iter().any(|t| matches!(t, Token::RadixInt(_)));
    let has_operator_or_fn = tokens.iter().any(|t| {
        matches!(
            t,
            Token::Plus
                | Token::Minus
                | Token::Star
                | Token::Slash
                | Token::Caret
                | Token::Percent
                | Token::Ident(_)
        )
    });

    if !explicit && out_fmt == OutputFormat::Auto && !has_radix_literal && !has_operator_or_fn {
        return None;
    }
    // Single bare identifier (like "pi" or "e") shouldn't hijack normal search without `=`.
    if !explicit && tokens.len() == 1 && matches!(tokens[0], Token::Ident(_)) {
        return None;
    }

    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        depth: 0,
    };
    let val = parser.parse_expr()?;
    if parser.pos != tokens.len() || !val.is_finite() {
        return None;
    }

    let int_val = to_exact_u64(val);
    let dec_str = format_number(val);

    let primary = match out_fmt {
        OutputFormat::Hex => int_val.map(|n| format!("0x{:X}", n)).unwrap_or_else(|| dec_str.clone()),
        OutputFormat::Bin => int_val.map(|n| format!("0b{:b}", n)).unwrap_or_else(|| dec_str.clone()),
        OutputFormat::Oct => int_val.map(|n| format!("0o{:o}", n)).unwrap_or_else(|| dec_str.clone()),
        OutputFormat::Dec | OutputFormat::Auto => dec_str.clone(),
    };

    let subtitle = if let Some(n) = int_val {
        let show_bases = has_radix_literal || out_fmt != OutputFormat::Auto || explicit;
        if show_bases && n <= 0xFFFF_FFFF_FFFF {
            let hex_repr = format!("0x{:X}", n);
            let bin_part = if n <= 0xFFFF {
                format!("  ·  0b{:b}", n)
            } else {
                String::new()
            };
            if out_fmt == OutputFormat::Hex {
                format!("{}  ·  DEC {}{}", expr_str, n, bin_part)
            } else if out_fmt == OutputFormat::Bin {
                format!("{}  ·  DEC {}  ·  {}", expr_str, n, hex_repr)
            } else if expr_str.eq_ignore_ascii_case(&hex_repr) {
                format!("HEX {}{}", hex_repr, bin_part)
            } else if expr_str.starts_with("0b") || expr_str.starts_with("0B") {
                format!("BIN {}  ·  {}", expr_str, hex_repr)
            } else {
                format!("{}  ·  {}{}", expr_str, hex_repr, bin_part)
            }
        } else {
            format!("{}  =  {}", expr_str, primary)
        }
    } else {
        format!("{}  =  {}", expr_str, primary)
    };

    Some(vec![SearchResult {
        path_key: "calc::0".into(),
        path_orig: primary.clone(),
        name_orig: primary,
        subtitle,
        kind: ItemKind::Calculator,
        section: ResultSection::None,
        match_positions: Vec::new(),
        score: 10_000,
        color_swatch: None,
        window_hwnd: 0,
    }])
}

fn rewrite_percent_of(input: &str) -> String {
    let lower = input.to_lowercase();
    for sep in ["% of ", "% от "] {
        if let Some(idx) = lower.find(sep) {
            let left = lower[..idx].trim();
            let right = lower[idx + sep.len()..].trim();
            if !left.is_empty() && !right.is_empty() {
                return format!("(({}) / 100) * ({})", left, right);
            }
        }
    }
    input.to_string()
}

fn to_exact_u64(val: f64) -> Option<u64> {
    if val >= 0.0 && val <= (1u64 << 53) as f64 && (val - val.round()).abs() < 1e-9 {
        Some(val.round() as u64)
    } else {
        None
    }
}

pub fn format_number(val: f64) -> String {
    if val.abs() < 1e-12 {
        return "0".into();
    }
    if val.abs() < 1e15 && (val - val.round()).abs() < 1e-9 {
        return format!("{}", val.round() as i64);
    }
    // Round to 10 decimal places and trim trailing zeros to eliminate IEEE-754 noise (e.g. 0.1+0.2).
    let s = format!("{:.10}", val);
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".into()
    } else {
        trimmed.to_string()
    }
}

// ============================================================================
// Tokenizer & Recursive-Descent Parser
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    RadixInt(u64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    Percent,
    LParen,
    RParen,
    Comma,
}

fn tokenize(input: &str) -> Option<Vec<Token>> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = Vec::with_capacity(16);

    while i < len {
        let ch = bytes[i];
        if ch.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match ch {
            b'+' => {
                out.push(Token::Plus);
                i += 1;
            }
            b'-' => {
                out.push(Token::Minus);
                i += 1;
            }
            b'*' => {
                if i + 1 < len && bytes[i + 1] == b'*' {
                    out.push(Token::Caret);
                    i += 2;
                } else {
                    out.push(Token::Star);
                    i += 1;
                }
            }
            b'/' => {
                out.push(Token::Slash);
                i += 1;
            }
            b'^' => {
                out.push(Token::Caret);
                i += 1;
            }
            b'%' => {
                out.push(Token::Percent);
                i += 1;
            }
            b'(' => {
                out.push(Token::LParen);
                i += 1;
            }
            b')' => {
                out.push(Token::RParen);
                i += 1;
            }
            b',' => {
                out.push(Token::Comma);
                i += 1;
            }
            b'0'..=b'9' | b'.' => {
                // Check radix prefix: 0x / 0b / 0o
                if ch == b'0' && i + 2 <= len {
                    if let Some(&prefix) = bytes.get(i + 1) {
                        let radix = match prefix {
                            b'x' | b'X' => Some(16),
                            b'b' | b'B' => Some(2),
                            b'o' | b'O' => Some(8),
                            _ => None,
                        };
                        if let Some(r) = radix {
                            let start = i + 2;
                            let mut end = start;
                            while end < len
                                && (bytes[end] == b'_'
                                    || (bytes[end] as char).is_digit(r))
                            {
                                end += 1;
                            }
                            if end == start {
                                return None;
                            }
                            let cleaned: String = input[start..end]
                                .chars()
                                .filter(|&c| c != '_')
                                .collect();
                            let val = u64::from_str_radix(&cleaned, r).ok()?;
                            out.push(Token::RadixInt(val));
                            i = end;
                            continue;
                        }
                    }
                }

                let start = i;
                let mut seen_dot = ch == b'.';
                i += 1;
                while i < len {
                    let c = bytes[i];
                    if c.is_ascii_digit() || c == b'_' {
                        i += 1;
                    } else if c == b'.' && !seen_dot {
                        seen_dot = true;
                        i += 1;
                    } else {
                        break;
                    }
                }
                let raw = &input[start..i];
                if raw == "." {
                    return None;
                }
                let cleaned: String = raw.chars().filter(|&c| c != '_').collect();
                let val: f64 = cleaned.parse().ok()?;
                out.push(Token::Number(val));
            }
            b'a'..=b'z' | b'A'..=b'Z' => {
                let start = i;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let ident = input[start..i].to_ascii_lowercase();
                // Allow Unicode/ASCII `x` as multiplication only if surrounded by numbers? Keep strict to avoid false positives.
                out.push(Token::Ident(ident));
            }
            _ => {
                // Support Unicode math symbols: × (U+00D7), ÷ (U+00F7), − (U+2212)
                let rest = &input[i..];
                let first = rest.chars().next()?;
                match first {
                    '×' => out.push(Token::Star),
                    '÷' => out.push(Token::Slash),
                    '−' => out.push(Token::Minus),
                    _ => return None,
                }
                i += first.len_utf8();
            }
        }
    }

    Some(out)
}

const MAX_CALC_DEPTH: usize = 32;

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    // expr := term ( ('+' | '-') term_with_pct )*
    fn parse_expr(&mut self) -> Option<f64> {
        let mut lhs = self.parse_term()?;
        while let Some(op) = self.peek().cloned() {
            match op {
                Token::Plus | Token::Minus => {
                    self.next();
                    let (rhs, is_pct) = self.parse_term_maybe_pct()?;
                    let delta = if is_pct { lhs * (rhs / 100.0) } else { rhs };
                    lhs = if matches!(op, Token::Plus) {
                        lhs + delta
                    } else {
                        lhs - delta
                    };
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    // Parses a term and reports whether it was a bare percentage (`15%`) for `A + B%` / `A - B%`.
    fn parse_term_maybe_pct(&mut self) -> Option<(f64, bool)> {
        let mut lhs = self.parse_power()?;
        if matches!(self.peek(), Some(Token::Percent)) {
            // Look ahead: if followed by `*` or `/`, treat `%` as `/100` factor inside term.
            let next_after = self.tokens.get(self.pos + 1);
            if !matches!(next_after, Some(Token::Star | Token::Slash)) {
                self.next();
                return Some((lhs, true));
            }
            self.next();
            lhs /= 100.0;
        }
        while let Some(op) = self.peek().cloned() {
            match op {
                Token::Star => {
                    self.next();
                    let rhs = self.parse_factor_with_pct()?;
                    lhs *= rhs;
                }
                Token::Slash => {
                    self.next();
                    let rhs = self.parse_factor_with_pct()?;
                    if rhs.abs() < 1e-15 {
                        return None;
                    }
                    lhs /= rhs;
                }
                _ => break,
            }
        }
        Some((lhs, false))
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut lhs = self.parse_factor_with_pct()?;
        while let Some(op) = self.peek().cloned() {
            match op {
                Token::Star => {
                    self.next();
                    let rhs = self.parse_factor_with_pct()?;
                    lhs *= rhs;
                }
                Token::Slash => {
                    self.next();
                    let rhs = self.parse_factor_with_pct()?;
                    if rhs.abs() < 1e-15 {
                        return None;
                    }
                    lhs /= rhs;
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_factor_with_pct(&mut self) -> Option<f64> {
        let mut val = self.parse_power()?;
        while matches!(self.peek(), Some(Token::Percent)) {
            self.next();
            val /= 100.0;
        }
        Some(val)
    }

    // Right-associative power: unary ('^' power)?
    fn parse_power(&mut self) -> Option<f64> {
        if self.depth >= MAX_CALC_DEPTH {
            return None;
        }
        self.depth += 1;
        let res = (|| {
            let base = self.parse_unary()?;
            if matches!(self.peek(), Some(Token::Caret)) {
                self.next();
                let exp = self.parse_power()?;
                let r = base.powf(exp);
                if !r.is_finite() {
                    return None;
                }
                return Some(r);
            }
            Some(base)
        })();
        self.depth -= 1;
        res
    }

    fn parse_unary(&mut self) -> Option<f64> {
        if self.depth >= MAX_CALC_DEPTH {
            return None;
        }
        self.depth += 1;
        let res = (|| match self.peek() {
            Some(Token::Plus) => {
                self.next();
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.next();
                Some(-self.parse_unary()?)
            }
            _ => self.parse_primary(),
        })();
        self.depth -= 1;
        res
    }

    fn parse_primary(&mut self) -> Option<f64> {
        if self.depth >= MAX_CALC_DEPTH {
            return None;
        }
        self.depth += 1;
        let res = (|| match self.next()?.clone() {
            Token::Number(n) => Some(n),
            Token::RadixInt(n) => Some(n as f64),
            Token::LParen => {
                let v = self.parse_expr()?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    None
                } else {
                    Some(v)
                }
            }
            Token::Ident(name) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.next(); // consume '('
                    let mut args = Vec::with_capacity(2);
                    if !matches!(self.peek(), Some(Token::RParen)) {
                        args.push(self.parse_expr()?);
                        while matches!(self.peek(), Some(Token::Comma)) {
                            self.next();
                            args.push(self.parse_expr()?);
                        }
                    }
                    if !matches!(self.next(), Some(Token::RParen)) {
                        None
                    } else {
                        eval_function(&name, &args)
                    }
                } else {
                    match name.as_str() {
                        "pi" => Some(std::f64::consts::PI),
                        "e" => Some(std::f64::consts::E),
                        _ => None,
                    }
                }
            }
            _ => None,
        })();
        self.depth -= 1;
        res
    }
}

fn eval_function(name: &str, args: &[f64]) -> Option<f64> {
    match (name, args.len()) {
        ("sqrt", 1) if args[0] >= 0.0 => Some(args[0].sqrt()),
        ("abs", 1) => Some(args[0].abs()),
        ("floor", 1) => Some(args[0].floor()),
        ("ceil", 1) => Some(args[0].ceil()),
        ("round", 1) => Some(args[0].round()),
        ("sin", 1) => Some(args[0].sin()),
        ("cos", 1) => Some(args[0].cos()),
        ("tan", 1) => Some(args[0].tan()),
        ("ln", 1) if args[0] > 0.0 => Some(args[0].ln()),
        ("log", 1) | ("log10", 1) if args[0] > 0.0 => Some(args[0].log10()),
        ("log2", 1) if args[0] > 0.0 => Some(args[0].log2()),
        ("min", 2) => Some(args[0].min(args[1])),
        ("max", 2) => Some(args[0].max(args[1])),
        ("pow", 2) => Some(args[0].powf(args[1])),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_basic_and_explicit_arithmetic() {
        let (excl, res) = evaluate_query("= 1920*9/16");
        assert!(excl);
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].name_orig, "1080");
        assert_eq!(res[0].kind, ItemKind::Calculator);

        let (excl2, res2) = evaluate_query("(2 + 3) * 4 - 1.5");
        assert!(!excl2);
        assert_eq!(res2[0].name_orig, "18.5");

        let (_, res3) = evaluate_query("0.1 + 0.2");
        assert_eq!(res3[0].name_orig, "0.3");
    }

    #[test]
    fn evaluates_hex_binary_and_base_conversions() {
        let (excl, res) = evaluate_query("0xFF");
        assert!(!excl);
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].name_orig, "255");
        assert!(res[0].subtitle.contains("0xFF"));

        let (_, res_bin) = evaluate_query("0b101010");
        assert_eq!(res_bin[0].name_orig, "42");

        let (_, res_hex) = evaluate_query("255 to hex");
        assert_eq!(res_hex[0].name_orig, "0xFF");
    }

    #[test]
    fn evaluates_percentages() {
        let (_, r1) = evaluate_query("200 + 15%");
        assert_eq!(r1[0].name_orig, "230");

        let (_, r2) = evaluate_query("200 - 15%");
        assert_eq!(r2[0].name_orig, "170");

        let (_, r3) = evaluate_query("15% of 200");
        assert_eq!(r3[0].name_orig, "30");

        let (_, r4) = evaluate_query("25% от 400");
        assert_eq!(r4[0].name_orig, "100");
    }

    #[test]
    fn evaluates_hex_and_rgb_colors() {
        let (excl, res) = evaluate_query("#1e1e1e");
        assert!(!excl);
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].kind, ItemKind::Color);
        assert_eq!(res[0].name_orig, "rgb(30, 30, 30)");
        assert_eq!(res[0].color_swatch, Some(0x1E1E1E));
        assert!(res[0].subtitle.contains("#1E1E1E"));

        let (_, res_rgb) = evaluate_query("rgb(255, 0, 128)");
        assert_eq!(res_rgb[0].name_orig, "#FF0080");
        assert_eq!(res_rgb[0].color_swatch, Some(0xFF0080));
    }

    #[test]
    fn evaluates_unit_conversions() {
        let (_, r1) = evaluate_query("10 km to mi");
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].name_orig, "6.213712 mi");

        let (_, r2) = evaluate_query("5 кг в lb");
        assert_eq!(r2.len(), 1);
        assert!(r2[0].name_orig.starts_with("11.0231"));

        let (_, r3) = evaluate_query("2 l -> ml");
        assert_eq!(r3[0].name_orig, "2000 ml");

        let (_, r4) = evaluate_query("1 GiB to MiB");
        assert_eq!(r4[0].name_orig, "1024 MiB");

        let (_, r5) = evaluate_query("2.5 h in min");
        assert_eq!(r5[0].name_orig, "150 min");

        // Cross-category conversion must be ignored.
        assert!(evaluate_query("10 km to kg").1.is_empty());
    }

    #[test]
    fn evaluates_timezone_conversions() {
        let (_, r1) = evaluate_query("14:30 msk to utc");
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].name_orig, "11:30");

        let (_, r2) = evaluate_query("23:00 utc в msk");
        assert_eq!(r2.len(), 1);
        assert_eq!(r2[0].name_orig, "02:00 (+1 д)");

        let (_, r3) = evaluate_query("12:00 utc+3 to utc-5");
        assert_eq!(r3.len(), 1);
        assert_eq!(r3[0].name_orig, "04:00");
    }

    #[test]
    fn ignores_non_math_queries_without_equals() {
        assert!(evaluate_query("notepad").1.is_empty());
        assert!(evaluate_query("2026").1.is_empty());
        assert!(evaluate_query("7-zip").1.is_empty());
        assert!(evaluate_query("pi").1.is_empty());
    }
}
