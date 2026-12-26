use super::apply::is_current_install_inno;
use super::network::parse_allowed_https_url;
use super::verify::{is_installer_asset_name, is_portable_zip_asset_name};
use super::{
    ReleaseAsset, ReleaseInfo, GITHUB_RELEASES_URL, MAX_EXE_BYTES, MAX_SHA256_FILE_BYTES,
    MIN_EXE_BYTES,
};
use std::collections::BTreeMap;

pub(crate) fn normalize_version_str(raw: &str) -> String {
    raw.trim()
        .trim_start_matches(['v', 'V'])
        .trim()
        .to_string()
}

pub(crate) fn parse_stable_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = normalize_version_str(raw);
    if trimmed.is_empty() {
        return None;
    }
    let no_build = trimmed.split('+').next().unwrap_or(&trimmed);
    // Reject pre-release tags like `0.2.0-beta.1` when checking stable releases.
    if no_build.contains('-') {
        return None;
    }
    let mut parts = no_build.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next().map(|p| p.parse::<u64>().ok()).unwrap_or(Some(0))?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub(crate) fn is_newer_version(remote: &str, current: &str) -> bool {
    let Some(r) = parse_stable_semver(remote) else {
        return false;
    };
    let Some(c) = parse_stable_semver(current) else {
        return false;
    };
    r > c
}

#[cfg(test)]
pub(crate) fn select_release_assets(
    assets: &[ReleaseAsset],
) -> Option<(&ReleaseAsset, Option<&ReleaseAsset>)> {
    select_release_assets_for(assets, false)
}

pub(crate) fn select_release_assets_for(
    assets: &[ReleaseAsset],
    prefer_installer: bool,
) -> Option<(&ReleaseAsset, Option<&ReleaseAsset>)> {
    let pkg_candidates: Vec<&ReleaseAsset> = assets
        .iter()
        .filter(|a| {
            let lower = a.name.to_ascii_lowercase();
            let is_named_installer = is_installer_asset_name(&lower);
            let is_generic_setup_exe =
                lower.ends_with(".exe") && (lower.contains("setup") || lower.contains("installer"));
            let valid_ext = is_portable_zip_asset_name(&lower)
                || (prefer_installer && is_named_installer)
                || (lower.ends_with(".exe") && !is_generic_setup_exe);
            valid_ext && a.size >= MIN_EXE_BYTES && a.size <= MAX_EXE_BYTES
        })
        .collect();

    if pkg_candidates.is_empty() {
        return None;
    }

    let pkg = pkg_candidates
        .iter()
        .copied()
        .max_by_key(|a| {
            let lower = a.name.to_ascii_lowercase();
            let mut score = 0i32;
            if prefer_installer && is_installer_asset_name(&lower) {
                score += 400;
            } else if is_portable_zip_asset_name(&lower) {
                score += 300;
            } else if lower == "easilith.exe" {
                score += 100;
            } else if lower.starts_with("easilith") {
                score += 50;
            }
            if lower.contains("x64") || lower.contains("x86_64") || lower.contains("amd64") {
                score += 20;
            }
            if lower.contains("arm64") || lower.contains("x86") && !lower.contains("x86_64") {
                score -= 30;
            }
            score
        })?;

    let pkg_lower = pkg.name.to_ascii_lowercase();
    let pkg_stem = pkg_lower
        .strip_suffix(".exe")
        .or_else(|| pkg_lower.strip_suffix(".zip"))
        .unwrap_or(&pkg_lower);
    let exact_sha = format!("{}.sha256", pkg_lower);
    let exact_sha_txt = format!("{}.sha256.txt", pkg_lower);
    let stem_sha = format!("{}.sha256", pkg_stem);
    let stem_sha_txt = format!("{}.sha256.txt", pkg_stem);
    let single_pkg_in_release = pkg_candidates.len() == 1;
    let is_manifest_name = |lower: &str| {
        matches!(
            lower,
            "sha256sums.txt" | "sha256sums" | "checksums.txt" | "checksums.sha256" | "sha256.txt"
        )
    };

    let all_sha_candidates: Vec<&ReleaseAsset> = assets
        .iter()
        .filter(|a| {
            let lower = a.name.to_ascii_lowercase();
            a.size > 0
                && a.size <= MAX_SHA256_FILE_BYTES as u64
                && (lower.ends_with(".sha256")
                    || lower.ends_with(".sha256.txt")
                    || is_manifest_name(&lower))
        })
        .collect();

    let sha_asset = all_sha_candidates
        .iter()
        .copied()
        .filter(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower == exact_sha
                || lower == exact_sha_txt
                || lower == stem_sha
                || lower == stem_sha_txt
                || is_manifest_name(&lower)
                || (single_pkg_in_release && all_sha_candidates.len() == 1)
        })
        .max_by_key(|a| {
            let lower = a.name.to_ascii_lowercase();
            if lower == exact_sha || lower == exact_sha_txt {
                100
            } else if lower == stem_sha || lower == stem_sha_txt {
                80
            } else if is_manifest_name(&lower) {
                60
            } else {
                30
            }
        });

    Some((pkg, sha_asset))
}


pub(crate) fn parse_github_release_json(json_str: &str) -> Result<ReleaseInfo, String> {
    let val = JsonParser::parse(json_str)?;
    let obj = val
        .as_object()
        .ok_or_else(|| "Неожиданный формат ответа GitHub API.".to_string())?;

    let tag_name = obj
        .get("tag_name")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "В релизе отсутствует tag_name.".to_string())?
        .to_string();
    let version = normalize_version_str(&tag_name);
    let published_at = obj
        .get("published_at")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let release_url = obj
        .get("html_url")
        .and_then(JsonValue::as_str)
        .filter(|u| parse_allowed_https_url(u).is_ok())
        .unwrap_or(GITHUB_RELEASES_URL)
        .to_string();
    let prerelease = obj
        .get("prerelease")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let draft = obj
        .get("draft")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);

    let mut assets = Vec::new();
    if let Some(arr) = obj.get("assets").and_then(JsonValue::as_array) {
        for item in arr {
            let Some(a_obj) = item.as_object() else {
                continue;
            };
            let Some(name) = a_obj.get("name").and_then(JsonValue::as_str) else {
                continue;
            };
            let Some(url) = a_obj
                .get("browser_download_url")
                .and_then(JsonValue::as_str)
            else {
                continue;
            };
            if parse_allowed_https_url(url).is_err() {
                continue;
            }
            let size = a_obj
                .get("size")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0);
            assets.push(ReleaseAsset {
                name: name.to_string(),
                download_url: url.to_string(),
                size,
            });
        }
    }

    let (exe, sha) =
        select_release_assets_for(&assets, is_current_install_inno()).ok_or_else(|| {
            "В последнем релизе GitHub не найден подходящий файл обновления (.zip / .exe)."
                .to_string()
        })?;

    Ok(ReleaseInfo {
        tag_name,
        version,
        published_at,
        release_url,
        prerelease,
        draft,
        exe_name: exe.name.clone(),
        exe_url: exe.download_url.clone(),
        exe_size: exe.size,
        sha256_url: sha.map(|s| s.download_url.clone()),
    })
}

// ============================================================================
// Lightweight Self-Contained JSON Parser (zero external dependencies)
// ============================================================================

#[derive(Debug, Clone)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(u64),
    Float,
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }
    fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(arr) => Some(arr),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }
    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(n) => Some(*n),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn parse(input: &'a str) -> Result<JsonValue, String> {
        let mut p = Self {
            bytes: input.as_bytes(),
            pos: 0,
        };
        let val = p.parse_value(0)?;
        p.skip_ws();
        if p.pos != p.bytes.len() {
            return Err("Лишние данные в JSON ответа GitHub.".into());
        }
        Ok(val)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            if matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > 24 {
            return Err("Слишком глубокая вложенность JSON.".into());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'"') => self.parse_string().map(JsonValue::String),
            Some(b't') => self.expect_lit(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.expect_lit(b"false", JsonValue::Bool(false)),
            Some(b'n') => self.expect_lit(b"null", JsonValue::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            _ => Err("Неожиданный токен при разборе JSON.".into()),
        }
    }

    fn expect_lit(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err("Некорректный литерал JSON.".into())
        }
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        let negative = if self.peek() == Some(b'-') {
            self.pos += 1;
            true
        } else {
            false
        };
        let digits_start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err("Некорректное число в JSON.".into());
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if negative || is_float {
            return Ok(JsonValue::Float);
        }
        let num_str = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "Некорректная цифра в JSON.".to_string())?;
        Ok(num_str
            .parse::<u64>()
            .map(JsonValue::Number)
            .unwrap_or(JsonValue::Float))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("Ожидалась строка JSON.".into());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let Some(esc) = self.peek() else {
                    return Err("Незавершённая escape-последовательность JSON.".into());
                };
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bytes[self.pos..].starts_with(b"\\u") {
                                let saved_pos = self.pos;
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let combined = 0x10000
                                        + (((code as u32 - 0xD800) << 10)
                                            | (low as u32 - 0xDC00));
                                    if let Some(ch) = char::from_u32(combined) {
                                        out.push(ch);
                                    }
                                } else {
                                    self.pos = saved_pos;
                                }
                            }
                        } else if let Some(ch) = char::from_u32(code as u32) {
                            out.push(ch);
                        }
                    }
                    _ => return Err("Неизвестная escape-последовательность JSON.".into()),
                }
                continue;
            }
            if b < 0x80 {
                out.push(b as char);
                self.pos += 1;
            } else {
                let rest = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "Некорректный UTF-8 в строке JSON.".to_string())?;
                let ch = rest
                    .chars()
                    .next()
                    .ok_or_else(|| "Пустой UTF-8 символ.".to_string())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("Незакрытая строка JSON.".into())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("Неполный \\uXXXX в JSON.".into());
        }
        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| "Некорректный \\uXXXX.".to_string())?;
        self.pos += 4;
        u16::from_str_radix(hex, 16).map_err(|_| "Некорректный hex в \\uXXXX.".into())
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err("Ожидалась ',' или ']' в массиве JSON.".into()),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1; // '{'
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("Ожидалось ':' в объекте JSON.".into());
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(map));
                }
                _ => return Err("Ожидалась ',' или '}' в объекте JSON.".into()),
            }
        }
    }
}

