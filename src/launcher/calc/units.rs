use super::expr::format_number;
use crate::launcher::index::{ItemKind, ResultSection, SearchResult};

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

pub(super) fn split_conversion_separator(input: &str) -> Option<(&str, &str)> {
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

pub(super) fn try_eval_temperature_conversion(input: &str) -> Option<Vec<SearchResult>> {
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

pub(super) fn try_eval_unit_conversion(input: &str) -> Option<Vec<SearchResult>> {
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
