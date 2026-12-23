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

    // 1. Developer micro-utilities: `uuid`, `ts`, `b64 ...`, `b64d ...`, `urlenc ...`, `sha256 ...`, `crc32 ...`
    if let Some(results) = try_eval_dev_utility(expr_raw) {
        return (explicit, results);
    }

    // 2. Color converter: `#RGB`, `#RRGGBB`, `rgb(...)`, `rgba(...)`, `hsl(...)`, `hsla(...)`
    if let Some(results) = try_parse_color(expr_raw) {
        return (explicit, results);
    }

    // 3. Timezone converter: `14:30 msk to utc`, `now utc в pst`, `msk -> jst`, `18:00 utc+3 in est`
    if let Some(results) = try_eval_timezone_conversion(expr_raw) {
        return (explicit, results);
    }

    // 4. Temperature converter (affine): `25 c to f`, `300 k -> c`, `-40 f в c`
    if let Some(results) = try_eval_temperature_conversion(expr_raw) {
        return (explicit, results);
    }

    // 5. Unit converter: `10 km to mi`, `5 kg в lb`, `100 kmh to mph`, `24 px to rem`, `1024 mib to gib`
    if let Some(results) = try_eval_unit_conversion(expr_raw) {
        return (explicit, results);
    }

    // 6. Base conversion / arithmetic expression evaluation
    if let Some(results) = try_eval_expression(expr_raw, explicit) {
        return (explicit, results);
    }

    (explicit, Vec::new())
}

// ============================================================================
// Unit, Temperature & Timezone Converter
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitCategory {
    Length,
    Weight,
    Volume,
    Data,
    Time,
    Speed,
    Css,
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

    // Match word separators (" to ", " in ", " в ") case-insensitively directly on `trimmed`
    // (zero allocation, immune to multi-char Unicode case-folding offset shifts).
    for sep in [" to ", " in ", " в "] {
        if let Some((lhs_end, rhs_start)) = rfind_word_sep(trimmed, sep) {
            let lhs = trimmed[..lhs_end].trim();
            let rhs = trimmed[rhs_start..].trim();
            if !lhs.is_empty() && !rhs.is_empty() {
                return Some((lhs, rhs));
            }
        }
    }
    None
}

fn rfind_word_sep(s: &str, sep: &str) -> Option<(usize, usize)> {
    let bytes = s.as_bytes();
    let len = sep.len();
    if bytes.len() < len {
        return None;
    }
    for i in (0..=bytes.len() - len).rev() {
        if bytes[i] == b' ' && s.is_char_boundary(i + len) {
            let slice = &s[i..i + len];
            let matched = if sep.is_ascii() {
                slice.eq_ignore_ascii_case(sep)
            } else {
                slice == " в " || slice == " В "
            };
            if matched {
                return Some((i, i + len));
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

        // Speed (base: m/s)
        "m/s" | "mps" | "м/с" => Some(def(UnitCategory::Speed, 1.0, "m/s", None)),
        "km/h" | "kmh" | "kph" | "км/ч" | "кмч" => {
            Some(def(UnitCategory::Speed, 1.0 / 3.6, "km/h", None))
        }
        "mph" | "mi/h" | "миль/ч" => Some(def(UnitCategory::Speed, 0.447_04, "mph", None)),
        "kn" | "kt" | "kts" | "knot" | "knots" | "узел" | "узла" | "узлов" => {
            Some(def(UnitCategory::Speed, 1_852.0 / 3_600.0, "kn", None))
        }

        // CSS / Typography (base: px at 96 DPI, 16px root)
        "px" | "пкс" => Some(def(UnitCategory::Css, 1.0, "px", None)),
        "rem" | "em" => Some(def(UnitCategory::Css, 16.0, "rem", Some("16px base"))),
        "пт" => Some(def(UnitCategory::Css, 4.0 / 3.0, "pt", Some("96 DPI"))),
        _ => None,
    }
}

/// Resolves unit conversion pairs, disambiguating polysemous symbols such as `pt`
/// (US pint in `Volume` vs typography point in `Css`) by matching categories.
fn resolve_unit_pair(from_raw: &str, to_raw: &str) -> Option<(UnitDef, UnitDef)> {
    let candidates = |raw: &str| -> [Option<UnitDef>; 2] {
        if raw.trim().eq_ignore_ascii_case("pt") {
            [
                Some(UnitDef {
                    category: UnitCategory::Css,
                    to_base: 4.0 / 3.0,
                    symbol: "pt",
                    note: Some("96 DPI"),
                }),
                Some(UnitDef {
                    category: UnitCategory::Volume,
                    to_base: 0.473_176_473,
                    symbol: "pt",
                    note: Some("US"),
                }),
            ]
        } else {
            [lookup_unit(raw), None]
        }
    };

    let froms = candidates(from_raw);
    let tos = candidates(to_raw);
    for f in froms.into_iter().flatten() {
        for t in tos.into_iter().flatten() {
            if f.category == t.category {
                return Some((f, t));
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TempUnit {
    Celsius,
    Fahrenheit,
    Kelvin,
}

impl TempUnit {
    fn symbol(self) -> &'static str {
        match self {
            TempUnit::Celsius => "°C",
            TempUnit::Fahrenheit => "°F",
            TempUnit::Kelvin => "K",
        }
    }
}

fn lookup_temp_unit(raw: &str) -> Option<TempUnit> {
    let key = raw.trim().to_lowercase();
    match key.as_str() {
        "c" | "°c" | "degc" | "celsius" | "цельсий" | "цельсия" => Some(TempUnit::Celsius),
        "f" | "°f" | "degf" | "fahrenheit" | "фаренгейт" | "фаренгейта" => {
            Some(TempUnit::Fahrenheit)
        }
        "k" | "°k" | "kelvin" | "кельвин" | "кельвина" | "кельвинов" => Some(TempUnit::Kelvin),
        _ => None,
    }
}

fn try_eval_temperature_conversion(input: &str) -> Option<Vec<SearchResult>> {
    let (lhs, rhs) = split_conversion_separator(input)?;
    let (value, from_raw) = parse_number_and_unit(lhs)?;
    let from = lookup_temp_unit(from_raw)?;
    let to = lookup_temp_unit(rhs)?;

    let celsius = match from {
        TempUnit::Celsius => value,
        TempUnit::Fahrenheit => (value - 32.0) * 5.0 / 9.0,
        TempUnit::Kelvin => value - 273.15,
    };
    let converted = match to {
        TempUnit::Celsius => celsius,
        TempUnit::Fahrenheit => celsius * 9.0 / 5.0 + 32.0,
        TempUnit::Kelvin => celsius + 273.15,
    };
    if !converted.is_finite() {
        return None;
    }

    let out_num = format_unit_number(converted);
    let in_num = format_unit_number(value);
    let display = format!("{} {}", out_num, to.symbol());
    let subtitle = format!(
        "{} {} = {} {}  ·  Enter — копировать",
        in_num,
        from.symbol(),
        out_num,
        to.symbol()
    );

    Some(vec![SearchResult {
        path_key: "calc::temp".into(),
        path_orig: out_num,
        name_orig: display,
        subtitle,
        kind: ItemKind::Calculator,
        section: ResultSection::None,
        match_positions: Vec::new(),
        score: 10_000,
        color_swatch: None,
        window_hwnd: 0,
    }])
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
    let (from, to) = resolve_unit_pair(from_raw, rhs)?;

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

fn try_parse_color(input: &str) -> Option<Vec<SearchResult>> {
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

// ============================================================================
// On-Demand Dev Micro-Utilities (UUID v4, Unix Timestamp, Base64, URL, SHA-256, CRC32)
// ============================================================================

fn try_eval_dev_utility(input: &str) -> Option<Vec<SearchResult>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();

    // 1. UUID v4 generator (`uuid`, `guid`)
    if lower == "uuid" || lower == "guid" {
        let u = generate_uuid_v4();
        let u_upper = u.to_ascii_uppercase();
        return Some(vec![
            SearchResult {
                path_key: "dev::uuid::lower".into(),
                path_orig: u.clone(),
                name_orig: u,
                subtitle: "UUID v4 (случайный, нижний регистр)  ·  Enter — копировать".into(),
                kind: ItemKind::Calculator,
                section: ResultSection::None,
                match_positions: Vec::new(),
                score: 10_000,
                color_swatch: None,
                window_hwnd: 0,
            },
            SearchResult {
                path_key: "dev::uuid::upper".into(),
                path_orig: u_upper.clone(),
                name_orig: u_upper,
                subtitle: "UUID v4 (верхний регистр)  ·  Enter — копировать".into(),
                kind: ItemKind::Calculator,
                section: ResultSection::None,
                match_positions: Vec::new(),
                score: 9_990,
                color_swatch: None,
                window_hwnd: 0,
            },
        ]);
    }

    // 2. Unix timestamp (`ts`, `epoch`, `now ts`, `ts <num>`, `epoch <num>`)
    if matches!(lower.as_str(), "ts" | "epoch" | "now ts" | "unix") {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let iso = format_unix_utc(secs);
        let secs_str = secs.to_string();
        return Some(vec![
            SearchResult {
                path_key: "dev::ts::now".into(),
                path_orig: secs_str.clone(),
                name_orig: secs_str,
                subtitle: format!("Текущий Unix timestamp (сек)  ·  {}  ·  Enter — копировать", iso),
                kind: ItemKind::Calculator,
                section: ResultSection::None,
                match_positions: Vec::new(),
                score: 10_000,
                color_swatch: None,
                window_hwnd: 0,
            },
            SearchResult {
                path_key: "dev::ts::iso".into(),
                path_orig: iso.clone(),
                name_orig: iso,
                subtitle: "UTC ISO-8601  ·  Enter — копировать".into(),
                kind: ItemKind::Calculator,
                section: ResultSection::None,
                match_positions: Vec::new(),
                score: 9_990,
                color_swatch: None,
                window_hwnd: 0,
            },
        ]);
    }

    for prefix in ["ts ", "epoch ", "unix "] {
        if lower.starts_with(prefix) {
            let arg = trimmed[prefix.len()..].trim();
            if let Ok(raw_num) = arg.parse::<i64>() {
                // Auto-detect milliseconds (>= 1e11) vs seconds
                let (secs, ms_part, unit_lbl) = if raw_num.abs() >= 100_000_000_000 {
                    (raw_num.div_euclid(1000), Some(raw_num.rem_euclid(1000)), "мс")
                } else {
                    (raw_num, None, "сек")
                };
                // Clamp to sensible calendar range (1900..=2500)
                if !(-2_208_988_800..=16_725_225_600).contains(&secs) {
                    return None;
                }
                let utc_str = match ms_part {
                    Some(ms) => format!("{}.{:03} UTC", format_unix_utc_no_tz(secs), ms),
                    None => format_unix_utc(secs),
                };
                let mut rows = vec![SearchResult {
                    path_key: "dev::ts::utc".into(),
                    path_orig: utc_str.clone(),
                    name_orig: utc_str,
                    subtitle: format!("Unix ({}) → UTC  ·  Enter — копировать", unit_lbl),
                    kind: ItemKind::Calculator,
                    section: ResultSection::None,
                    match_positions: Vec::new(),
                    score: 10_000,
                    color_swatch: None,
                    window_hwnd: 0,
                }];
                if let Some((local_offset_secs, tz_lbl)) = local_utc_offset_secs() {
                    if local_offset_secs != 0 {
                        let local_str = format!(
                            "{} {}",
                            format_unix_utc_no_tz(secs + local_offset_secs),
                            tz_lbl
                        );
                        rows.push(SearchResult {
                            path_key: "dev::ts::local".into(),
                            path_orig: local_str.clone(),
                            name_orig: local_str,
                            subtitle: "Локальное время  ·  Enter — копировать".into(),
                            kind: ItemKind::Calculator,
                            section: ResultSection::None,
                            match_positions: Vec::new(),
                            score: 9_990,
                            color_swatch: None,
                            window_hwnd: 0,
                        });
                    }
                }
                return Some(rows);
            }
            return None;
        }
    }

    // 3. Base64 encode / decode (`b64 ...`, `base64 ...`, `b64d ...`, `unb64 ...`)
    for prefix in ["b64 ", "base64 "] {
        if lower.starts_with(prefix) {
            let payload = &trimmed[prefix.len()..];
            if payload.is_empty() {
                return None;
            }
            let encoded = base64_encode(payload.as_bytes());
            return Some(vec![SearchResult {
                path_key: "dev::b64::enc".into(),
                path_orig: encoded.clone(),
                name_orig: encoded,
                subtitle: format!("Base64 ({} байт)  ·  Enter — копировать", payload.len()),
                kind: ItemKind::Calculator,
                section: ResultSection::None,
                match_positions: Vec::new(),
                score: 10_000,
                color_swatch: None,
                window_hwnd: 0,
            }]);
        }
    }
    for prefix in ["b64d ", "unb64 "] {
        if lower.starts_with(prefix) {
            let payload = trimmed[prefix.len()..].trim();
            if payload.is_empty() {
                return None;
            }
            let bytes = base64_decode(payload)?;
            let decoded = String::from_utf8(bytes).ok()?;
            return Some(vec![SearchResult {
                path_key: "dev::b64::dec".into(),
                path_orig: decoded.clone(),
                name_orig: decoded,
                subtitle: "Base64 декодировано (UTF-8)  ·  Enter — копировать".into(),
                kind: ItemKind::Calculator,
                section: ResultSection::None,
                match_positions: Vec::new(),
                score: 10_000,
                color_swatch: None,
                window_hwnd: 0,
            }]);
        }
    }

    // 4. URL percent-encode / decode (`urlenc ...`, `urldec ...`)
    if lower.starts_with("urlenc ") {
        let payload = &trimmed["urlenc ".len()..];
        if payload.is_empty() {
            return None;
        }
        let encoded = percent_encode_query(payload);
        return Some(vec![SearchResult {
            path_key: "dev::url::enc".into(),
            path_orig: encoded.clone(),
            name_orig: encoded,
            subtitle: "URL-кодирование (RFC 3986)  ·  Enter — копировать".into(),
            kind: ItemKind::Calculator,
            section: ResultSection::None,
            match_positions: Vec::new(),
            score: 10_000,
            color_swatch: None,
            window_hwnd: 0,
        }]);
    }
    if lower.starts_with("urldec ") {
        let payload = trimmed["urldec ".len()..].trim();
        if payload.is_empty() {
            return None;
        }
        let decoded = percent_decode(payload)?;
        return Some(vec![SearchResult {
            path_key: "dev::url::dec".into(),
            path_orig: decoded.clone(),
            name_orig: decoded,
            subtitle: "URL декодировано  ·  Enter — копировать".into(),
            kind: ItemKind::Calculator,
            section: ResultSection::None,
            match_positions: Vec::new(),
            score: 10_000,
            color_swatch: None,
            window_hwnd: 0,
        }]);
    }

    // 5. SHA-256 & CRC32 (`sha256 ...`, `crc32 ...`)
    if lower.starts_with("sha256 ") {
        let payload = &trimmed["sha256 ".len()..];
        if payload.is_empty() {
            return None;
        }
        let digest = sha256_hex(payload.as_bytes());
        return Some(vec![SearchResult {
            path_key: "dev::sha256".into(),
            path_orig: digest.clone(),
            name_orig: digest,
            subtitle: format!("SHA-256 ({} байт)  ·  Enter — копировать", payload.len()),
            kind: ItemKind::Calculator,
            section: ResultSection::None,
            match_positions: Vec::new(),
            score: 10_000,
            color_swatch: None,
            window_hwnd: 0,
        }]);
    }
    if lower.starts_with("crc32 ") {
        let payload = &trimmed["crc32 ".len()..];
        if payload.is_empty() {
            return None;
        }
        let crc = crc32_ieee(payload.as_bytes());
        let hex = format!("{:08X}", crc);
        return Some(vec![SearchResult {
            path_key: "dev::crc32".into(),
            path_orig: hex.clone(),
            name_orig: hex,
            subtitle: format!("CRC-32 (IEEE 802.3)  ·  DEC {}  ·  Enter — копировать", crc),
            kind: ItemKind::Calculator,
            section: ResultSection::None,
            match_positions: Vec::new(),
            score: 10_000,
            color_swatch: None,
            window_hwnd: 0,
        }]);
    }

    None
}

/// RFC 3986 percent-encoder for query parameters (reused by parametric web aliases & search).
pub fn percent_encode_query(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len() + 16);
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = hex_nibble(bytes[i + 1])?;
                let lo = hex_nibble(bytes[i + 2])?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'%' => return None,
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn generate_uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    fill_random_bytes(&mut bytes);
    // RFC 4122 version 4 & variant 1 (10xx)
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

#[cfg(windows)]
fn fill_random_bytes(buf: &mut [u8]) {
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut std::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        fill_fallback_entropy(buf);
    }
}

#[cfg(not(windows))]
fn fill_random_bytes(buf: &mut [u8]) {
    fill_fallback_entropy(buf);
}

fn fill_fallback_entropy(buf: &mut [u8]) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut s = nanos
        ^ COUNTER.fetch_add(0xBF58_476D_1CE4_E5B9, Ordering::Relaxed)
        ^ ((buf.as_ptr() as usize as u64).rotate_left(17));
    for chunk in buf.chunks_mut(8) {
        // SplitMix64 mixing step
        s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let b = z.to_le_bytes();
        chunk.copy_from_slice(&b[..chunk.len()]);
    }
}

/// Howard Hinnant's civil-from-days algorithm: converts Unix seconds to `(year, month, day, h, m, s)`.
fn civil_from_unix_secs(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let sec_of_day = secs.rem_euclid(86_400) as u32;
    let h = sec_of_day / 3600;
    let m = (sec_of_day % 3600) / 60;
    let s = sec_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let mut y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    if month <= 2 {
        y += 1;
    }
    (y, month, d, h, m, s)
}

fn format_unix_utc_no_tz(secs: i64) -> String {
    let (y, mo, d, h, mi, s) = civil_from_unix_secs(secs);
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", y, mo, d, h, mi, s)
}

fn format_unix_utc(secs: i64) -> String {
    format!("{} UTC", format_unix_utc_no_tz(secs))
}

#[cfg(windows)]
fn local_utc_offset_secs() -> Option<(i64, String)> {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeW {
        w_year: u16,
        w_month: u16,
        w_day_of_week: u16,
        w_day: u16,
        w_hour: u16,
        w_minute: u16,
        w_second: u16,
        w_milliseconds: u16,
    }
    #[repr(C)]
    struct TimeZoneInfoW {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTimeW,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTimeW,
        daylight_bias: i32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTimeZoneInformation(lp_time_zone_information: *mut TimeZoneInfoW) -> u32;
    }
    const TIME_ZONE_ID_STANDARD: u32 = 1;
    const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
    const TIME_ZONE_ID_INVALID: u32 = 0xFFFF_FFFF;

    let mut tzi = TimeZoneInfoW {
        bias: 0,
        standard_name: [0; 32],
        standard_date: SystemTimeW::default(),
        standard_bias: 0,
        daylight_name: [0; 32],
        daylight_date: SystemTimeW::default(),
        daylight_bias: 0,
    };
    let id = unsafe { GetTimeZoneInformation(&mut tzi) };
    if id == TIME_ZONE_ID_INVALID {
        return None;
    }
    // Windows Bias is defined as `UTC = local + Bias`, so `local = UTC - total_bias_mins`.
    let total_bias_mins = tzi.bias
        + match id {
            TIME_ZONE_ID_STANDARD => tzi.standard_bias,
            TIME_ZONE_ID_DAYLIGHT => tzi.daylight_bias,
            _ => 0,
        };
    let offset_mins = -total_bias_mins;
    let sign = if offset_mins >= 0 { '+' } else { '-' };
    let abs_m = offset_mins.unsigned_abs();
    let h = abs_m / 60;
    let m = abs_m % 60;
    let lbl = if m == 0 {
        format!("UTC{}{}", sign, h)
    } else {
        format!("UTC{}{}:{:02}", sign, h, m)
    };
    Some(((offset_mins as i64) * 60, lbl))
}

#[cfg(not(windows))]
fn local_utc_offset_secs() -> Option<(i64, String)> {
    None
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut vals: Vec<u8> = Vec::with_capacity(input.len());
    let mut pad = 0usize;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            pad += 1;
            continue;
        }
        if pad > 0 {
            return None;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    if pad > 2 || vals.is_empty() || (vals.len() + pad) % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity((vals.len() * 3) / 4);
    let mut i = 0usize;
    while i + 4 <= vals.len() {
        let n = ((vals[i] as u32) << 18)
            | ((vals[i + 1] as u32) << 12)
            | ((vals[i + 2] as u32) << 6)
            | (vals[i + 3] as u32);
        out.push(((n >> 16) & 0xFF) as u8);
        out.push(((n >> 8) & 0xFF) as u8);
        out.push((n & 0xFF) as u8);
        i += 4;
    }
    match vals.len() - i {
        0 => {}
        2 => {
            let n = ((vals[i] as u32) << 18) | ((vals[i + 1] as u32) << 12);
            out.push(((n >> 16) & 0xFF) as u8);
        }
        3 => {
            let n = ((vals[i] as u32) << 18)
                | ((vals[i + 1] as u32) << 12)
                | ((vals[i + 2] as u32) << 6);
            out.push(((n >> 16) & 0xFF) as u8);
            out.push(((n >> 8) & 0xFF) as u8);
        }
        _ => return None,
    }
    Some(out)
}

/// Pure NIST FIPS 180-4 SHA-256 hex digest (zero external crates).
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for block in padded.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{:08x}", word);
    }
    out
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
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

    #[test]
    fn evaluates_temperature_speed_css_hsl_and_dev_utilities() {
        // Temperature
        let (_, t1) = evaluate_query("25 c to f");
        assert_eq!(t1[0].name_orig, "77 °F");
        let (_, t2) = evaluate_query("300 k -> c");
        assert_eq!(t2[0].name_orig, "26.85 °C");
        let (_, t3) = evaluate_query("-40 f в c");
        assert_eq!(t3[0].name_orig, "-40 °C");

        // Speed & CSS (including disambiguated `pt` for CSS vs US pint)
        let (_, s1) = evaluate_query("36 kmh to m/s");
        assert_eq!(s1[0].name_orig, "10 m/s");
        let (_, c1) = evaluate_query("24 px to rem");
        assert_eq!(c1[0].name_orig, "1.5 rem");
        let (_, c2) = evaluate_query("12 pt to px");
        assert_eq!(c2[0].name_orig, "16 px");
        let (_, c3) = evaluate_query("16 px to pt");
        assert_eq!(c3[0].name_orig, "12 pt");
        let (_, v_pt) = evaluate_query("2 pt to ml");
        assert!(v_pt[0].name_orig.starts_with("946.35"));

        // HSL color input
        let (_, h1) = evaluate_query("hsl(0, 100%, 50%)");
        assert_eq!(h1.len(), 2);
        assert_eq!(h1[0].kind, ItemKind::Color);
        assert_eq!(h1[0].name_orig, "#FF0000");
        assert_eq!(h1[1].name_orig, "rgb(255, 0, 0)");

        // UUID v4
        let (_, u) = evaluate_query("uuid");
        assert_eq!(u.len(), 2);
        assert_eq!(u[0].name_orig.len(), 36);
        assert_eq!(u[0].name_orig.as_bytes()[14], b'4');

        // Timestamp
        let (_, ts) = evaluate_query("ts 0");
        assert_eq!(ts[0].name_orig, "1970-01-01 00:00:00 UTC");

        // Base64 & URL & Hashes
        let (_, b64) = evaluate_query("b64 hello");
        assert_eq!(b64[0].name_orig, "aGVsbG8=");
        let (_, b64d) = evaluate_query("b64d aGVsbG8=");
        assert_eq!(b64d[0].name_orig, "hello");
        let (_, ue) = evaluate_query("urlenc rust win32");
        assert_eq!(ue[0].name_orig, "rust%20win32");
        let (_, ud) = evaluate_query("urldec rust%20win32");
        assert_eq!(ud[0].name_orig, "rust win32");
        let (_, h256) = evaluate_query("sha256 abc");
        assert_eq!(
            h256[0].name_orig,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let (_, crc) = evaluate_query("crc32 123456789");
        assert_eq!(crc[0].name_orig, "CBF43926");
    }
}
