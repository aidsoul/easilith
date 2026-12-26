mod color;
mod dev_utils;
mod expr;
mod timezone;
mod units;

#[cfg(test)]
mod tests;

pub use dev_utils::percent_encode_query;

use color::try_parse_color;
use dev_utils::try_eval_dev_utility;
use expr::try_eval_expression;
use timezone::try_eval_timezone_conversion;
use units::{try_eval_temperature_conversion, try_eval_unit_conversion};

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
