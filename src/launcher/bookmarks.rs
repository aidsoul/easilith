use super::index::{
    fold_lower, fuzzy_score, swap_ru_en_layout, transliterate_query_variants, ItemKind,
    ResultSection, SearchResult,
};
use crate::config::reject_symlink_path;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const MAX_BOOKMARKS_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TOTAL_BOOKMARKS: usize = 8_000;
const MAX_JSON_DEPTH: usize = 32;

#[derive(Debug, Clone)]
pub struct BookmarkEntry {
    pub title: String,
    pub title_fold: String,
    pub url: String,
    pub url_fold: String,
    pub folder: String,
    pub folder_fold: String,
    pub browser: &'static str,
}

/// Ephemeral session cache for browser bookmarks.
/// Loaded lazily ONLY when the user searches with `bm:` and dropped immediately in `hide_and_drop`
/// (zero background RAM, zero filesystem watchers, zero disk writes).
#[derive(Default)]
pub struct BookmarkSessionCache {
    loaded: bool,
    source_stamps: Vec<(PathBuf, u64)>,
    entries: Vec<BookmarkEntry>,
}

impl BookmarkSessionCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear_and_shrink(&mut self) {
        self.loaded = false;
        self.source_stamps.clear();
        self.source_stamps.shrink_to_fit();
        self.entries.clear();
        self.entries.shrink_to_fit();
    }

    /// Ensures bookmarks are loaded and fresh by comparing `(path, mtime)` of browser files.
    pub fn ensure_loaded(&mut self) {
        let candidates = discover_chromium_bookmark_files();
        let mut cur_stamps: Vec<(PathBuf, u64)> = Vec::with_capacity(candidates.len());
        for (_, path) in &candidates {
            if let Some(mt) = safe_file_mtime(path) {
                cur_stamps.push((path.clone(), mt));
            }
        }
        if self.loaded && cur_stamps == self.source_stamps {
            return;
        }

        self.entries.clear();
        let mut seen_urls: HashSet<String> = HashSet::with_capacity(512);
        for (browser, path) in &candidates {
            if self.entries.len() >= MAX_TOTAL_BOOKMARKS {
                break;
            }
            let Some(raw) = read_bookmark_file_bounded(path) else {
                continue;
            };
            parse_chromium_bookmarks_json(
                &raw,
                browser,
                &mut self.entries,
                &mut seen_urls,
                MAX_TOTAL_BOOKMARKS,
            );
        }
        self.source_stamps = cur_stamps;
        self.loaded = true;
    }

    pub fn search(&mut self, raw_query: &str, max_results: usize) -> Vec<SearchResult> {
        self.ensure_loaded();
        search_bookmark_slice(&self.entries, raw_query, max_results)
    }
}

pub fn search_bookmark_slice(
    entries: &[BookmarkEntry],
    raw_query: &str,
    max_results: usize,
) -> Vec<SearchResult> {
    let max_out = max_results.clamp(1, 12);
    let trimmed = raw_query.trim();

    if trimmed.is_empty() {
        return entries
            .iter()
            .take(max_out)
            .enumerate()
            .map(|(i, bm)| make_bookmark_result(bm, Vec::new(), 5_000 - (i as i32)))
            .collect();
    }

    let q_fold = fold_lower(trimmed);
    let q_chars: Vec<char> = q_fold.chars().collect();
    if q_chars.is_empty() {
        return Vec::new();
    }
    let q_swapped_str = swap_ru_en_layout(&q_fold);
    let q_swapped: Option<Vec<char>> = q_swapped_str.as_deref().map(|s| s.chars().collect());
    let q_translit: Vec<Vec<char>> = transliterate_query_variants(&q_fold)
        .into_iter()
        .map(|s| s.chars().collect())
        .collect();

    let mut scored: Vec<(i32, usize, Vec<u16>)> = Vec::new();
    let mut name_buf: Vec<char> = Vec::with_capacity(128);
    let mut pos_best: Vec<u16> = Vec::with_capacity(32);
    let mut pos_tmp: Vec<u16> = Vec::with_capacity(32);

    for (idx, bm) in entries.iter().enumerate() {
        let mut best_score: Option<i32> = None;
        let mut best_positions: Vec<u16> = Vec::new();

        // 1. Score title (produces highlight positions)
        name_buf.clear();
        name_buf.extend(bm.title_fold.chars());
        if name_buf.len() >= q_chars.len() {
            pos_best.clear();
            if let Some(sc) = fuzzy_score(&q_chars, &name_buf, &bm.title, &mut pos_best) {
                best_score = Some(sc + 180);
                best_positions = pos_best.clone();
            }
        }
        if let Some(ref sw) = q_swapped {
            if name_buf.len() >= sw.len() {
                pos_tmp.clear();
                if let Some(sc) = fuzzy_score(sw, &name_buf, &bm.title, &mut pos_tmp) {
                    let adj = sc + 165;
                    if best_score.map(|cur| adj > cur).unwrap_or(true) {
                        best_score = Some(adj);
                        best_positions = pos_tmp.clone();
                    }
                }
            }
        }
        for tr in &q_translit {
            if name_buf.len() >= tr.len() {
                pos_tmp.clear();
                if let Some(sc) = fuzzy_score(tr, &name_buf, &bm.title, &mut pos_tmp) {
                    let adj = sc + 150;
                    if best_score.map(|cur| adj > cur).unwrap_or(true) {
                        best_score = Some(adj);
                        best_positions = pos_tmp.clone();
                    }
                }
            }
        }

        // 2. Score URL host/path (fast substring match with RU/EN layout fallback)
        let url_hit = bm.url_fold.contains(&q_fold)
            || q_swapped_str
                .as_deref()
                .is_some_and(|sw| bm.url_fold.contains(sw));
        if url_hit {
            let adj = 700;
            if best_score.map(|cur| adj > cur).unwrap_or(true) {
                best_score = Some(adj);
                best_positions.clear();
            }
        }

        // 3. Score folder name (with RU/EN layout fallback)
        let folder_hit = !bm.folder_fold.is_empty()
            && (bm.folder_fold.contains(&q_fold)
                || q_swapped_str
                    .as_deref()
                    .is_some_and(|sw| bm.folder_fold.contains(sw)));
        if folder_hit {
            let adj = 520;
            if best_score.map(|cur| adj > cur).unwrap_or(true) {
                best_score = Some(adj);
                best_positions.clear();
            }
        }

        if let Some(sc) = best_score {
            scored.push((sc, idx, best_positions));
        }
    }

    scored.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(max_out)
        .map(|(sc, idx, pos)| make_bookmark_result(&entries[idx], pos, sc))
        .collect()
}

fn make_bookmark_result(
    bm: &BookmarkEntry,
    match_positions: Vec<u16>,
    score: i32,
) -> SearchResult {
    let subtitle = if bm.folder.is_empty() {
        format!("{} · {}", bm.browser, bm.url)
    } else {
        format!("{} · {} · {}", bm.browser, bm.folder, bm.url)
    };
    SearchResult {
        path_key: format!("bm::{}", bm.url_fold),
        path_orig: bm.url.clone(),
        name_orig: bm.title.clone(),
        subtitle,
        kind: ItemKind::Bookmark,
        section: ResultSection::Bookmarks,
        match_positions,
        score,
        color_swatch: None,
        window_hwnd: 0,
    }
}

fn discover_chromium_bookmark_files() -> Vec<(&'static str, PathBuf)> {
    let mut out = Vec::with_capacity(8);
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let base = PathBuf::from(local);
        let local_browsers: &[(&str, &str)] = &[
            ("Chrome", r"Google\Chrome\User Data\Default\Bookmarks"),
            ("Edge", r"Microsoft\Edge\User Data\Default\Bookmarks"),
            ("Brave", r"BraveSoftware\Brave-Browser\User Data\Default\Bookmarks"),
            ("Vivaldi", r"Vivaldi\User Data\Default\Bookmarks"),
            ("Yandex", r"Yandex\YandexBrowser\User Data\Default\Bookmarks"),
        ];
        for &(name, rel) in local_browsers {
            let p = base.join(rel);
            if p.exists() {
                out.push((name, p));
            }
        }
    }
    if let Ok(roaming) = std::env::var("APPDATA") {
        let base = PathBuf::from(roaming);
        let roaming_browsers: &[(&str, &str)] = &[
            ("Opera", r"Opera Software\Opera Stable\Bookmarks"),
            ("Opera GX", r"Opera Software\Opera GX Stable\Bookmarks"),
        ];
        for &(name, rel) in roaming_browsers {
            let p = base.join(rel);
            if p.exists() {
                out.push((name, p));
            }
        }
    }
    out
}

fn safe_file_mtime(path: &Path) -> Option<u64> {
    if reject_symlink_path(path, "Refusing to read bookmark symlink").is_err() {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_BOOKMARKS_FILE_BYTES {
        return None;
    }
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

fn read_bookmark_file_bounded(path: &Path) -> Option<String> {
    if reject_symlink_path(path, "Refusing to read bookmark symlink").is_err() {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_BOOKMARKS_FILE_BYTES {
        return None;
    }
    fs::read_to_string(path).ok()
}

// ============================================================================
// Zero-Dependency Bounded Chromium Bookmarks JSON Parser
// ============================================================================

struct JsonScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonScanner<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn expect(&mut self, ch: u8) -> bool {
        if self.peek() == Some(ch) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        if !self.expect(b'"') {
            return None;
        }
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Some(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return None;
                    }
                    let esc = self.bytes[self.pos];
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
                                // Surrogate pair
                                if self.pos + 6 <= self.bytes.len()
                                    && self.bytes[self.pos] == b'\\'
                                    && self.bytes[self.pos + 1] == b'u'
                                {
                                    let saved_pos = self.pos;
                                    self.pos += 2;
                                    let low = self.parse_hex4()?;
                                    if (0xDC00..=0xDFFF).contains(&low) {
                                        let cp = 0x10000
                                            + (((code as u32 - 0xD800) << 10)
                                                | (low as u32 - 0xDC00));
                                        if let Some(ch) = char::from_u32(cp) {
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
                        _ => return None,
                    }
                }
                _ if b < 0x80 => out.push(b as char),
                _ => {
                    // Valid UTF-8 multi-byte sequence copied straight from the `&str` slice.
                    let start = self.pos - 1;
                    let mut end = self.pos;
                    while end < self.bytes.len() && (self.bytes[end] & 0xC0) == 0x80 {
                        end += 1;
                    }
                    if let Ok(s) = std::str::from_utf8(&self.bytes[start..end]) {
                        out.push_str(s);
                    }
                    self.pos = end;
                }
            }
        }
        None
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        if self.pos + 4 > self.bytes.len() {
            return None;
        }
        let s = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).ok()?;
        let val = u16::from_str_radix(s, 16).ok()?;
        self.pos += 4;
        Some(val)
    }

    fn skip_value(&mut self, depth: usize) -> bool {
        if depth > MAX_JSON_DEPTH {
            return false;
        }
        let Some(b) = self.peek() else {
            return false;
        };
        match b {
            b'"' => self.parse_string().is_some(),
            b'{' => {
                self.pos += 1;
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return true;
                }
                loop {
                    if self.parse_string().is_none() || !self.expect(b':') {
                        return false;
                    }
                    if !self.skip_value(depth + 1) {
                        return false;
                    }
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return true;
                        }
                        _ => return false,
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return true;
                }
                loop {
                    if !self.skip_value(depth + 1) {
                        return false;
                    }
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return true;
                        }
                        _ => return false,
                    }
                }
            }
            b't' => self.consume_literal(b"true"),
            b'f' => self.consume_literal(b"false"),
            b'n' => self.consume_literal(b"null"),
            b'-' | b'0'..=b'9' => {
                while self.pos < self.bytes.len()
                    && matches!(
                        self.bytes[self.pos],
                        b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
                    )
                {
                    self.pos += 1;
                }
                true
            }
            _ => false,
        }
    }

    fn consume_literal(&mut self, lit: &[u8]) -> bool {
        if self.pos + lit.len() <= self.bytes.len()
            && &self.bytes[self.pos..self.pos + lit.len()] == lit
        {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }
}

pub fn parse_chromium_bookmarks_json(
    src: &str,
    browser: &'static str,
    out: &mut Vec<BookmarkEntry>,
    seen_urls: &mut HashSet<String>,
    limit: usize,
) {
    let mut sc = JsonScanner::new(src);
    if !sc.expect(b'{') {
        return;
    }
    if sc.peek() == Some(b'}') {
        return;
    }
    loop {
        let Some(key) = sc.parse_string() else {
            return;
        };
        if !sc.expect(b':') {
            return;
        }
        if key == "roots" {
            parse_roots_object(&mut sc, browser, out, seen_urls, limit);
        } else if !sc.skip_value(1) {
            return;
        }
        match sc.peek() {
            Some(b',') => sc.pos += 1,
            Some(b'}') => break,
            _ => break,
        }
    }
}

fn parse_roots_object(
    sc: &mut JsonScanner<'_>,
    browser: &'static str,
    out: &mut Vec<BookmarkEntry>,
    seen_urls: &mut HashSet<String>,
    limit: usize,
) {
    if !sc.expect(b'{') {
        return;
    }
    if sc.peek() == Some(b'}') {
        sc.pos += 1;
        return;
    }
    loop {
        if sc.parse_string().is_none() || !sc.expect(b':') {
            return;
        }
        if sc.peek() == Some(b'{') {
            parse_node_object(sc, browser, "", 1, out, seen_urls, limit);
        } else if !sc.skip_value(2) {
            return;
        }
        match sc.peek() {
            Some(b',') => sc.pos += 1,
            Some(b'}') => {
                sc.pos += 1;
                return;
            }
            _ => return,
        }
    }
}

fn parse_node_object(
    sc: &mut JsonScanner<'_>,
    browser: &'static str,
    parent_folder: &str,
    depth: usize,
    out: &mut Vec<BookmarkEntry>,
    seen_urls: &mut HashSet<String>,
    limit: usize,
) {
    if depth > MAX_JSON_DEPTH || !sc.expect(b'{') {
        return;
    }
    if sc.peek() == Some(b'}') {
        sc.pos += 1;
        return;
    }

    let mut node_type: Option<String> = None;
    let mut name: Option<String> = None;
    let mut url: Option<String> = None;
    // Children array may appear before `name` in JSON; record its start offset so we can parse
    // children once the folder's own `name` is known!
    let mut children_pos: Option<usize> = None;

    loop {
        let Some(key) = sc.parse_string() else {
            return;
        };
        if !sc.expect(b':') {
            return;
        }
        match key.as_str() {
            "type" => {
                if sc.peek() == Some(b'"') {
                    node_type = sc.parse_string();
                } else if !sc.skip_value(depth + 1) {
                    return;
                }
            }
            "name" => {
                if sc.peek() == Some(b'"') {
                    name = sc.parse_string();
                } else if !sc.skip_value(depth + 1) {
                    return;
                }
            }
            "url" => {
                if sc.peek() == Some(b'"') {
                    url = sc.parse_string();
                } else if !sc.skip_value(depth + 1) {
                    return;
                }
            }
            "children" => {
                if sc.peek() == Some(b'[') {
                    children_pos = Some(sc.pos);
                }
                if !sc.skip_value(depth + 1) {
                    return;
                }
            }
            _ => {
                if !sc.skip_value(depth + 1) {
                    return;
                }
            }
        }
        match sc.peek() {
            Some(b',') => sc.pos += 1,
            Some(b'}') => {
                sc.pos += 1;
                break;
            }
            _ => return,
        }
    }

    if out.len() >= limit {
        return;
    }

    if node_type.as_deref() == Some("url") {
        if let Some(raw_url) = url {
            let trimmed_url = raw_url.trim();
            let url_lower = trimmed_url.to_ascii_lowercase();
            // Strict http/https allowlist (never javascript:, file:, data:, chrome://).
            if (url_lower.starts_with("http://") || url_lower.starts_with("https://"))
                && trimmed_url.len() <= 1024
                && !trimmed_url.chars().any(char::is_control)
                && seen_urls.insert(url_lower.clone())
            {
                let title = name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(trimmed_url)
                    .to_string();
                let title_fold = fold_lower(&title);
                let folder_str = parent_folder.to_string();
                let folder_fold = fold_lower(&folder_str);
                out.push(BookmarkEntry {
                    title,
                    title_fold,
                    url: trimmed_url.to_string(),
                    url_fold: url_lower,
                    folder: folder_str,
                    folder_fold,
                    browser,
                });
            }
        }
    } else if let Some(arr_pos) = children_pos {
        let saved_pos = sc.pos;
        sc.pos = arr_pos;
        let cur_folder = match name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(n) if depth > 1 => {
                if parent_folder.is_empty() {
                    n.to_string()
                } else {
                    format!("{} / {}", parent_folder, n)
                }
            }
            _ => parent_folder.to_string(),
        };
        if sc.expect(b'[') && sc.peek() != Some(b']') {
            loop {
                if out.len() >= limit {
                    break;
                }
                if sc.peek() == Some(b'{') {
                    parse_node_object(sc, browser, &cur_folder, depth + 1, out, seen_urls, limit);
                } else if !sc.skip_value(depth + 2) {
                    break;
                }
                match sc.peek() {
                    Some(b',') => sc.pos += 1,
                    Some(b']') => break,
                    _ => break,
                }
            }
        }
        sc.pos = saved_pos;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chromium_bookmarks_and_filters_unsafe_urls() {
        let sample = r#"{
            "checksum": "abc",
            "roots": {
                "bookmark_bar": {
                    "children": [
                        {
                            "name": "Rust Docs",
                            "type": "url",
                            "url": "https://doc.rust-lang.org/std/"
                        },
                        {
                            "children": [
                                {
                                    "name": "GitHub",
                                    "type": "url",
                                    "url": "https://github.com"
                                },
                                {
                                    "name": "Evil",
                                    "type": "url",
                                    "url": "javascript:alert(1)"
                                }
                            ],
                            "name": "Работа",
                            "type": "folder"
                        }
                    ],
                    "name": "Bookmarks bar",
                    "type": "folder"
                }
            }
        }"#;

        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        parse_chromium_bookmarks_json(sample, "Chrome", &mut entries, &mut seen, 100);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "Rust Docs");
        assert_eq!(entries[1].title, "GitHub");
        assert_eq!(entries[1].folder, "Работа");

        let hits = search_bookmark_slice(&entries, "гитхаб", 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path_orig, "https://github.com");
        assert_eq!(hits[0].kind, ItemKind::Bookmark);
    }
}
