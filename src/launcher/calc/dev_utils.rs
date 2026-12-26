use crate::launcher::index::{ItemKind, ResultSection, SearchResult};

// ============================================================================
// On-Demand Dev Micro-Utilities (UUID v4, Unix Timestamp, Base64, URL, SHA-256, CRC32)
// ============================================================================

pub(super) fn try_eval_dev_utility(input: &str) -> Option<Vec<SearchResult>> {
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
