use super::units::split_conversion_separator;
use crate::launcher::index::{ItemKind, ResultSection, SearchResult};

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

pub(super) fn try_eval_timezone_conversion(input: &str) -> Option<Vec<SearchResult>> {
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
