use std::collections::{HashMap, HashSet};
use std::mem::size_of;

pub const MAX_INDEX_ENTRIES: usize = 100_000;
const FRECENCY_HALF_LIFE_SECS: f64 = 14.0 * 86_400.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ItemKind {
    File = 0,
    Folder = 1,
    DesktopApp = 2,
    UwpApp = 3,
    Calculator = 4,
    Color = 5,
    Command = 6,
    Url = 7,
    OpenWindow = 8,
    HelpPrefix = 9,
    Snippet = 10,
    Clipboard = 11,
    Bookmark = 12,
    Action = 13,
}

impl ItemKind {
    #[inline]
    pub fn from_i64(v: i64) -> Self {
        match v {
            1 => ItemKind::Folder,
            2 => ItemKind::DesktopApp,
            3 => ItemKind::UwpApp,
            _ => ItemKind::File,
        }
    }

    #[inline]
    pub const fn as_i64(self) -> i64 {
        self as u8 as i64
    }

    #[inline]
    pub const fn is_app(self) -> bool {
        matches!(self, ItemKind::DesktopApp | ItemKind::UwpApp)
    }

    #[inline]
    pub const fn display_label(self) -> &'static str {
        match self {
            ItemKind::File => "Файл",
            ItemKind::Folder => "Папка",
            ItemKind::DesktopApp | ItemKind::UwpApp => "Приложение",
            ItemKind::Calculator => "Калькулятор",
            ItemKind::Color => "Цвет",
            ItemKind::Command => "Команда",
            ItemKind::Url => "Ссылка",
            ItemKind::OpenWindow => "Окно",
            ItemKind::HelpPrefix => "Префикс",
            ItemKind::Snippet => "Сниппет",
            ItemKind::Clipboard => "Буфер обмена",
            ItemKind::Bookmark => "Закладка",
            ItemKind::Action => "Действие",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFilter {
    All,
    Apps,
    Files,
    Dirs,
    Windows,
    Clipboard,
    Bookmarks,
}

impl SearchFilter {
    #[inline]
    pub fn matches_index_kind(self, kind: ItemKind) -> bool {
        match self {
            SearchFilter::All => true,
            SearchFilter::Apps => kind.is_app(),
            SearchFilter::Files => kind == ItemKind::File,
            SearchFilter::Dirs => kind == ItemKind::Folder,
            SearchFilter::Windows | SearchFilter::Clipboard | SearchFilter::Bookmarks => false,
        }
    }
}

/// Parses optional leading filter prefixes (`app:`, `file:`, `dir:`, `win:`, `cb:`, `bm:`) case-insensitively.
pub fn parse_search_filter(raw_query: &str) -> (SearchFilter, &str) {
    let trimmed = raw_query.trim();
    let Some(colon_idx) = trimmed.find(':') else {
        return (SearchFilter::All, trimmed);
    };
    let prefix = &trimmed[..colon_idx];
    let rest = trimmed[colon_idx + 1..].trim();
    if prefix.eq_ignore_ascii_case("app") || prefix.eq_ignore_ascii_case("apps") {
        (SearchFilter::Apps, rest)
    } else if prefix.eq_ignore_ascii_case("file") || prefix.eq_ignore_ascii_case("files") {
        (SearchFilter::Files, rest)
    } else if prefix.eq_ignore_ascii_case("dir")
        || prefix.eq_ignore_ascii_case("dirs")
        || prefix.eq_ignore_ascii_case("folder")
    {
        (SearchFilter::Dirs, rest)
    } else if prefix.eq_ignore_ascii_case("win") || prefix.eq_ignore_ascii_case("window") {
        (SearchFilter::Windows, rest)
    } else if prefix.eq_ignore_ascii_case("cb")
        || prefix.eq_ignore_ascii_case("clip")
        || prefix.eq_ignore_ascii_case("clipboard")
    {
        (SearchFilter::Clipboard, rest)
    } else if prefix.eq_ignore_ascii_case("bm")
        || prefix.eq_ignore_ascii_case("bookmark")
        || prefix.eq_ignore_ascii_case("bookmarks")
    {
        (SearchFilter::Bookmarks, rest)
    } else {
        (SearchFilter::All, trimmed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultSection {
    None,
    FrequentApps,
    RecentFiles,
    HelpPrefixes,
    PathBrowse,
    Bookmarks,
    Actions,
}

#[derive(Debug, Clone)]
pub struct DbItemRow {
    pub id: i64,
    pub path_key: String,
    pub path_orig: String,
    pub name_orig: String,
    pub name_fold: String,
    pub kind: ItemKind,
    pub source_root: u32,
    pub target_path: Option<String>,
    pub mtime_unix: u64,
    pub launch_count: u32,
    pub frecency_score: f64,
    pub last_launched: u64,
}

#[derive(Debug, Clone)]
pub struct QueryAliasRow {
    pub query_norm: String,
    pub item_id: i64,
    pub select_count: u32,
}

#[derive(Debug, Clone)]
pub struct RecentFileRecord {
    pub path_key: String,
    pub path_orig: String,
    pub name_orig: String,
    pub mtime_unix: u64,
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub path_key: String,
    pub path_orig: String,
    pub name_orig: String,
    pub subtitle: String,
    pub kind: ItemKind,
    pub section: ResultSection,
    pub match_positions: Vec<u16>,
    pub score: i32,
    pub color_swatch: Option<u32>,
    pub window_hwnd: isize,
}

/// Canonical lowercase key for path deduplication and SQLite indexing.
pub fn normalize_path_key(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("uwp::").or_else(|| path.strip_prefix("UWP::")) {
        return format!("uwp::{}", rest.trim().to_lowercase());
    }
    let mut s = path.trim().replace('/', "\\");
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    if s.len() == 2 && s.as_bytes()[1] == b':' {
        s.push('\\');
    }
    s.to_lowercase()
}

#[inline]
pub fn fold_lower(s: &str) -> String {
    s.to_lowercase()
}

/// Safely strips a case-folded prefix from an original-case string without ever slicing
/// inside a multi-byte UTF-8 character (handles Unicode case mappings that change byte length).
pub(crate) fn strip_folded_prefix_tail<'a>(orig: &'a str, fold_prefix: &str) -> Option<&'a str> {
    let mut rem_prefix = fold_prefix;
    let mut scratch = String::with_capacity(8);
    for (byte_idx, ch) in orig.char_indices() {
        if rem_prefix.is_empty() {
            return Some(&orig[byte_idx..]);
        }
        scratch.clear();
        for lc in ch.to_lowercase() {
            scratch.push(lc);
        }
        if let Some(next_rem) = rem_prefix.strip_prefix(scratch.as_str()) {
            rem_prefix = next_rem;
        } else {
            return None;
        }
    }
    if rem_prefix.is_empty() {
        Some("")
    } else {
        None
    }
}

#[inline]
pub fn compute_live_frecency(score: f64, last_launched: u64, now_secs: u64) -> f64 {
    if score <= 0.0 || last_launched == 0 {
        return 0.0;
    }
    let elapsed = now_secs.saturating_sub(last_launched) as f64;
    score * 0.5_f64.powf(elapsed / FRECENCY_HALF_LIFE_SECS)
}

#[inline]
pub fn record_frecency_hit(old_score: f64, last_launched: u64, now_secs: u64) -> f64 {
    compute_live_frecency(old_score, last_launched, now_secs) + 10.0
}

#[inline]
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Translates a lowercased query between US QWERTY and Russian ЙЦУКЕН keyboard layouts.
/// Returns `Some(mapped)` only if at least one character changed.
pub fn swap_ru_en_layout(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len() * 2);
    let mut changed = false;
    for ch in input.chars() {
        let mapped = match ch {
            // EN -> RU
            'q' => 'й',
            'w' => 'ц',
            'e' => 'у',
            'r' => 'к',
            't' => 'е',
            'y' => 'н',
            'u' => 'г',
            'i' => 'ш',
            'o' => 'щ',
            'p' => 'з',
            '[' => 'х',
            ']' => 'ъ',
            'a' => 'ф',
            's' => 'ы',
            'd' => 'в',
            'f' => 'а',
            'g' => 'п',
            'h' => 'р',
            'j' => 'о',
            'k' => 'л',
            'l' => 'д',
            ';' => 'ж',
            '\'' => 'э',
            'z' => 'я',
            'x' => 'ч',
            'c' => 'с',
            'v' => 'м',
            'b' => 'и',
            'n' => 'т',
            'm' => 'ь',
            ',' => 'б',
            '.' => 'ю',
            '`' => 'ё',
            // RU -> EN
            'й' => 'q',
            'ц' => 'w',
            'у' => 'e',
            'к' => 'r',
            'е' => 't',
            'н' => 'y',
            'г' => 'u',
            'ш' => 'i',
            'щ' => 'o',
            'з' => 'p',
            'х' => '[',
            'ъ' => ']',
            'ф' => 'a',
            'ы' => 's',
            'в' => 'd',
            'а' => 'f',
            'п' => 'g',
            'р' => 'h',
            'о' => 'j',
            'л' => 'k',
            'д' => 'l',
            'ж' => ';',
            'э' => '\'',
            'я' => 'z',
            'ч' => 'x',
            'с' => 'c',
            'м' => 'v',
            'и' => 'b',
            'т' => 'n',
            'ь' => 'm',
            'б' => ',',
            'ю' => '.',
            'ё' => '`',
            other => other,
        };
        if mapped != ch {
            changed = true;
        }
        out.push(mapped);
    }
    if changed {
        Some(out)
    } else {
        None
    }
}

/// Generates up to 2 phonetic transliteration variants for a lowercased query (RU -> EN or EN -> RU)
/// so queries like `телеграм` -> `telegram`, `дискорд` -> `discord`, `хром` -> `hrom` (matches `chrome`),
/// `ворд` -> `word`, `фотошоп` -> `photoshop`, or `bloknot` -> `блокнот` find targets naturally.
/// Computed once per query before scanning the RAM index (zero per-entry heap allocations).
pub fn transliterate_query_variants(input_lower: &str) -> Vec<String> {
    let mut has_cyrillic = false;
    let mut has_latin = false;
    for ch in input_lower.chars() {
        if ('а'..='я').contains(&ch) || ch == 'ё' {
            has_cyrillic = true;
        } else if ch.is_ascii_alphabetic() {
            has_latin = true;
        }
    }

    let mut out = Vec::with_capacity(3);
    if has_cyrillic && !has_latin {
        let mut primary = String::with_capacity(input_lower.len());
        let mut loanword = String::with_capacity(input_lower.len());
        let mut u_variant = String::with_capacity(input_lower.len());
        let mut has_loan_diff = false;
        let mut has_u_diff = false;
        for ch in input_lower.chars() {
            let p = match ch {
                'а' => "a",
                'б' => "b",
                'в' => "v",
                'г' => "g",
                'д' => "d",
                'е' | 'ё' | 'э' => "e",
                'ж' => "zh",
                'з' => "z",
                'и' => "i",
                'й' => "y",
                'к' => "k",
                'л' => "l",
                'м' => "m",
                'н' => "n",
                'о' => "o",
                'п' => "p",
                'р' => "r",
                'с' => "s",
                'т' => "t",
                'у' => "u",
                'ф' => "f",
                'х' => "h",
                'ц' => "c",
                'ч' => "ch",
                'ш' | 'щ' => "sh",
                'ъ' | 'ь' => "",
                'ы' => "y",
                'ю' => "yu",
                'я' => "ya",
                other => {
                    primary.push(other);
                    loanword.push(other);
                    u_variant.push(other);
                    continue;
                }
            };
            let l = match ch {
                'к' => {
                    has_loan_diff = true;
                    "c"
                }
                'в' => {
                    has_loan_diff = true;
                    "w"
                }
                'ф' => {
                    has_loan_diff = true;
                    "ph"
                }
                _ => p,
            };
            // English short 'u' is commonly transcribed as Russian 'а' (e.g. гитхаб -> github, раст -> rust).
            let u = if ch == 'а' {
                has_u_diff = true;
                "u"
            } else {
                l
            };
            primary.push_str(p);
            loanword.push_str(l);
            u_variant.push_str(u);
        }
        if !primary.is_empty() && primary != input_lower {
            out.push(primary);
        }
        if has_loan_diff && !loanword.is_empty() && !out.iter().any(|s| s == &loanword) {
            out.push(loanword);
        }
        if has_u_diff && !u_variant.is_empty() && !out.iter().any(|s| s == &u_variant) {
            out.push(u_variant);
        }
    } else if has_latin && !has_cyrillic {
        let bytes = input_lower.as_bytes();
        let mut ru = String::with_capacity(input_lower.len() * 2);
        let mut i = 0usize;
        while i < bytes.len() {
            let rest = &input_lower[i..];
            if rest.starts_with("shch") {
                ru.push('щ');
                i += 4;
            } else if rest.starts_with("zh") {
                ru.push('ж');
                i += 2;
            } else if rest.starts_with("ch") {
                ru.push('ч');
                i += 2;
            } else if rest.starts_with("sh") {
                ru.push('ш');
                i += 2;
            } else if rest.starts_with("kh") {
                ru.push('х');
                i += 2;
            } else if rest.starts_with("ts") {
                ru.push('ц');
                i += 2;
            } else if rest.starts_with("yu") {
                ru.push('ю');
                i += 2;
            } else if rest.starts_with("ya") {
                ru.push('я');
                i += 2;
            } else if rest.starts_with("yo") {
                ru.push('ё');
                i += 2;
            } else if let Some(ch) = rest.chars().next() {
                let mapped = match ch {
                    'a' => 'а',
                    'b' => 'б',
                    'v' | 'w' => 'в',
                    'g' => 'г',
                    'd' => 'д',
                    'e' => 'е',
                    'z' => 'з',
                    'i' => 'и',
                    'y' => 'й',
                    'k' | 'c' => 'к',
                    'l' => 'л',
                    'm' => 'м',
                    'n' => 'н',
                    'o' => 'о',
                    'p' => 'п',
                    'r' => 'р',
                    's' => 'с',
                    't' => 'т',
                    'u' => 'у',
                    'f' => 'ф',
                    'h' => 'х',
                    other => other,
                };
                ru.push(mapped);
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        if !ru.is_empty() && ru != input_lower {
            out.push(ru);
        }
    }
    out
}

/// Precomputed query variants (original + optional RU/EN layout swap + phonetic transliteration)
/// for zero-allocation-per-entry fuzzy matching.
struct QueryTokenMatcher {
    raw_fold: String,
    raw_chars: Vec<char>,
    raw_is_ascii: bool,
    swap_fold: Option<String>,
    swap_chars: Option<Vec<char>>,
    swap_is_ascii: bool,
    translit: Vec<(String, Vec<char>, bool)>,
}

impl QueryTokenMatcher {
    fn new(token_fold: String) -> Self {
        let raw_is_ascii = token_fold.is_ascii();
        let raw_chars: Vec<char> = token_fold.chars().collect();
        let swap_fold = swap_ru_en_layout(&token_fold);
        let swap_is_ascii = swap_fold.as_deref().is_some_and(str::is_ascii);
        let swap_chars = swap_fold.as_deref().map(|s| s.chars().collect());
        let translit = transliterate_query_variants(&token_fold)
            .into_iter()
            .filter(|v| Some(v.as_str()) != swap_fold.as_deref())
            .map(|v| {
                let is_ascii = v.is_ascii();
                let chars: Vec<char> = v.chars().collect();
                (v, chars, is_ascii)
            })
            .collect();
        Self {
            raw_fold: token_fold,
            raw_chars,
            raw_is_ascii,
            swap_fold,
            swap_chars,
            swap_is_ascii,
            translit,
        }
    }

    #[inline]
    fn fast_precheck(&self, hay_fold: &str) -> (bool, bool, bool) {
        let hay_bytes = hay_fold.as_bytes();
        let mut hay_ascii: Option<bool> = None;

        let direct = if self.raw_is_ascii {
            contains_ascii_bytes_in_order(hay_bytes, self.raw_fold.as_bytes())
        } else if *hay_ascii.get_or_insert_with(|| hay_fold.is_ascii()) {
            false
        } else {
            contains_chars_in_order(hay_fold, &self.raw_chars)
        };

        let swap = match self.swap_fold.as_deref() {
            Some(sw) if self.swap_is_ascii => {
                contains_ascii_bytes_in_order(hay_bytes, sw.as_bytes())
            }
            Some(_) if *hay_ascii.get_or_insert_with(|| hay_fold.is_ascii()) => false,
            Some(_) => self
                .swap_chars
                .as_deref()
                .is_some_and(|chars| contains_chars_in_order(hay_fold, chars)),
            None => false,
        };

        let mut tr_hit = false;
        for (tv, tchars, t_ascii) in &self.translit {
            let hit = if *t_ascii {
                contains_ascii_bytes_in_order(hay_bytes, tv.as_bytes())
            } else if *hay_ascii.get_or_insert_with(|| hay_fold.is_ascii()) {
                false
            } else {
                contains_chars_in_order(hay_fold, tchars)
            };
            if hit {
                tr_hit = true;
                break;
            }
        }
        (direct, swap, tr_hit)
    }

    fn score_against(
        &self,
        hay_fold: &str,
        hay_orig: &str,
        chars_buf: &mut Vec<char>,
        pos_best: &mut Vec<u16>,
        pos_tmp: &mut Vec<u16>,
    ) -> Option<i32> {
        let (direct_hit, swap_hit, tr_hit) = self.fast_precheck(hay_fold);
        if !direct_hit && !swap_hit && !tr_hit {
            return None;
        }
        chars_buf.clear();
        chars_buf.extend(hay_fold.chars());

        let mut best: Option<i32> = None;
        pos_best.clear();

        if direct_hit && chars_buf.len() >= self.raw_chars.len() {
            pos_tmp.clear();
            if let Some(sc) = fuzzy_score(&self.raw_chars, chars_buf, hay_orig, pos_tmp) {
                best = Some(sc);
                std::mem::swap(pos_best, pos_tmp);
            }
        }
        if swap_hit {
            if let Some(ref sw) = self.swap_chars {
                if chars_buf.len() >= sw.len() {
                    pos_tmp.clear();
                    if let Some(sc) = fuzzy_score(sw, chars_buf, hay_orig, pos_tmp) {
                        let adj = sc - 15;
                        if best.map(|cur| adj > cur).unwrap_or(true) {
                            best = Some(adj);
                            std::mem::swap(pos_best, pos_tmp);
                        }
                    }
                }
            }
        }
        if tr_hit {
            for (_, tchars, _) in &self.translit {
                if chars_buf.len() >= tchars.len() {
                    pos_tmp.clear();
                    if let Some(sc) = fuzzy_score(tchars, chars_buf, hay_orig, pos_tmp) {
                        let adj = sc - 30;
                        if best.map(|cur| adj > cur).unwrap_or(true) {
                            best = Some(adj);
                            std::mem::swap(pos_best, pos_tmp);
                        }
                    }
                }
            }
        }
        best
    }
}

/// Parses optional `ext:<ext>` or `*.<ext>` extension constraints and splits remaining
/// whitespace/slash-separated query tokens.
fn parse_query_tokens_and_ext(raw_fold: &str) -> (Option<String>, Vec<String>, bool) {
    let mut ext_filter: Option<String> = None;
    let mut tokens: Vec<String> = Vec::with_capacity(4);
    let mut has_path_sep = false;

    for part in raw_fold.split_whitespace() {
        if let Some(rest) = part.strip_prefix("ext:") {
            let cleaned = rest.trim_start_matches('.').trim();
            if !cleaned.is_empty()
                && cleaned.len() <= 16
                && cleaned.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                ext_filter = Some(format!(".{}", cleaned));
                continue;
            }
        }
        if let Some(rest) = part.strip_prefix("*.") {
            let cleaned = rest.trim();
            if !cleaned.is_empty()
                && cleaned.len() <= 16
                && cleaned.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                ext_filter = Some(format!(".{}", cleaned));
                continue;
            }
        }
        if part.contains('/') || part.contains('\\') {
            has_path_sep = true;
            for seg in part.split(['/', '\\']) {
                if !seg.is_empty() {
                    tokens.push(seg.to_string());
                }
            }
        } else if !part.is_empty() {
            tokens.push(part.to_string());
        }
    }

    (ext_filter, tokens, has_path_sep)
}

/// Compact directory node interned inside `RamIndex` so 50k+ files never duplicate parent paths.
struct DirNode {
    orig: Box<str>,
    fold: Box<str>,
}

struct IndexEntry {
    id: i64,
    parent_id: u32,
    kind: ItemKind,
    source_root: u32,
    name_orig: Box<str>,
    name_fold: Box<str>,
    /// Stored only when the filesystem leaf differs from `name_orig` (e.g. `.lnk` or UWP AUMID).
    raw_leaf: Option<Box<str>>,
    mtime_unix: u64,
    launch_count: u32,
    frecency_score: f64,
    last_launched: u64,
    path_hash: u64,
}

impl IndexEntry {
    fn reconstruct_orig_path(&self, dirs: &[DirNode]) -> String {
        let leaf: &str = self.raw_leaf.as_deref().unwrap_or(&self.name_orig);
        if self.kind == ItemKind::UwpApp {
            return leaf.to_string();
        }
        let dir = dirs
            .get(self.parent_id as usize)
            .map(|d| d.orig.as_ref())
            .unwrap_or("");
        if dir.is_empty() {
            leaf.to_string()
        } else if dir.ends_with('\\') {
            format!("{}{}", dir, leaf)
        } else {
            format!("{}\\{}", dir, leaf)
        }
    }

    fn reconstruct_path_key(&self, dirs: &[DirNode]) -> String {
        if self.kind == ItemKind::UwpApp {
            let aumid = self.raw_leaf.as_deref().unwrap_or(&self.name_orig);
            return format!("uwp::{}", aumid.to_lowercase());
        }
        let leaf: &str = self.raw_leaf.as_deref().unwrap_or(&self.name_orig);
        let dir = dirs
            .get(self.parent_id as usize)
            .map(|d| d.fold.as_ref())
            .unwrap_or("");
        if dir.is_empty() {
            leaf.to_lowercase()
        } else if dir.ends_with('\\') {
            format!("{}{}", dir, leaf.to_lowercase())
        } else {
            format!("{}\\{}", dir, leaf.to_lowercase())
        }
    }

    fn display_subtitle(&self, dirs: &[DirNode]) -> String {
        match self.kind {
            ItemKind::UwpApp => "Приложение Microsoft Store".into(),
            ItemKind::DesktopApp => {
                let dir = dirs
                    .get(self.parent_id as usize)
                    .map(|d| d.orig.as_ref())
                    .unwrap_or("");
                if dir.is_empty() {
                    "Приложение".into()
                } else {
                    shorten_display_dir(dir)
                }
            }
            ItemKind::Folder | ItemKind::File => {
                let dir = dirs
                    .get(self.parent_id as usize)
                    .map(|d| d.orig.as_ref())
                    .unwrap_or("");
                if dir.is_empty() {
                    self.kind.display_label().into()
                } else {
                    shorten_display_dir(dir)
                }
            }
            _ => self.kind.display_label().into(),
        }
    }
}

fn shorten_display_dir(dir: &str) -> String {
    // Strip `C:\Users\<Name>\` prefix visually for cleaner Spotlight-like subtitles.
    const PREFIX: &str = "c:\\users\\";
    if dir
        .get(..PREFIX.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(PREFIX))
    {
        let after_users = &dir[PREFIX.len()..];
        if let Some(slash_idx) = after_users.find('\\') {
            let tail = &after_users[slash_idx + 1..];
            if !tail.is_empty() {
                return format!("~\\{}", tail);
            }
            return "~".into();
        }
    }
    dir.to_string()
}

fn split_parent_and_leaf(path: &str) -> (&str, &str) {
    let trimmed = if path.len() > 3 && path.ends_with('\\') {
        &path[..path.len() - 1]
    } else {
        path
    };
    if let Some(idx) = trimmed.rfind('\\') {
        let parent = if idx == 2 && trimmed.as_bytes().get(1) == Some(&b':') {
            &trimmed[..=idx]
        } else {
            &trimmed[..idx]
        };
        let leaf = &trimmed[idx + 1..];
        (parent, leaf)
    } else {
        ("", trimmed)
    }
}

/// Compact in-memory search slice hydrated from `launcher.db` and kept live by `ReadDirectoryChangesW`.
/// All queries run strictly in RAM with zero disk I/O.
pub struct RamIndex {
    dirs: Vec<DirNode>,
    dir_lookup: HashMap<Box<str>, u32>,
    entries: Vec<IndexEntry>,
    /// Maps FNV-1a 64-bit hash of `path_key` -> entry index (with tiny collision overflow vec).
    hash_to_idx: HashMap<u64, u32>,
    hash_overflow: Vec<(u64, u32)>,
    id_to_idx: HashMap<i64, u32>,
    /// Short-query aliases: `query_norm` -> list of `(item_id, select_count)`.
    aliases: HashMap<Box<str>, Vec<(i64, u32)>>,
    /// Merged & deduplicated Windows `FOLDERID_Recent` files.
    recent_files: Vec<RecentFileRecord>,
    /// Next synthetic negative ID assigned before DB assigns an autoincrement ID.
    next_temp_id: i64,
}

impl RamIndex {
    pub fn new() -> Self {
        let mut dirs = Vec::with_capacity(256);
        dirs.push(DirNode {
            orig: "".into(),
            fold: "".into(),
        });
        let mut dir_lookup = HashMap::with_capacity(256);
        dir_lookup.insert("".into(), 0);
        Self {
            dirs,
            dir_lookup,
            entries: Vec::with_capacity(1024),
            hash_to_idx: HashMap::with_capacity(1024),
            hash_overflow: Vec::new(),
            id_to_idx: HashMap::with_capacity(1024),
            aliases: HashMap::with_capacity(64),
            recent_files: Vec::with_capacity(32),
            next_temp_id: -1,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    fn intern_dir(&mut self, dir_orig: &str) -> u32 {
        if dir_orig.is_empty() {
            return 0;
        }
        let fold = dir_orig.to_lowercase();
        if let Some(&id) = self.dir_lookup.get(fold.as_str()) {
            return id;
        }
        let id = self.dirs.len() as u32;
        let fold_box: Box<str> = fold.into_boxed_str();
        self.dirs.push(DirNode {
            orig: dir_orig.into(),
            fold: fold_box.clone(),
        });
        self.dir_lookup.insert(fold_box, id);
        id
    }

    fn insert_hash_mapping(&mut self, hash: u64, idx: u32) {
        if let std::collections::hash_map::Entry::Vacant(e) = self.hash_to_idx.entry(hash) {
            e.insert(idx);
        } else {
            self.hash_overflow.push((hash, idx));
        }
    }

    fn remove_hash_mapping(&mut self, hash: u64, idx: u32) {
        if self.hash_to_idx.get(&hash).copied() == Some(idx) {
            if let Some(pos) = self.hash_overflow.iter().position(|&(h, _)| h == hash) {
                let (_, promoted) = self.hash_overflow.swap_remove(pos);
                self.hash_to_idx.insert(hash, promoted);
            } else {
                self.hash_to_idx.remove(&hash);
            }
        } else if let Some(pos) = self
            .hash_overflow
            .iter()
            .position(|&(h, i)| h == hash && i == idx)
        {
            self.hash_overflow.swap_remove(pos);
        }
    }

    fn update_hash_mapping(&mut self, hash: u64, old_idx: u32, new_idx: u32) {
        if self.hash_to_idx.get(&hash).copied() == Some(old_idx) {
            self.hash_to_idx.insert(hash, new_idx);
        } else if let Some(slot) = self
            .hash_overflow
            .iter_mut()
            .find(|&&mut (h, i)| h == hash && i == old_idx)
        {
            slot.1 = new_idx;
        }
    }

    fn rebuild_lookups(&mut self) {
        self.hash_to_idx.clear();
        self.hash_overflow.clear();
        self.id_to_idx.clear();
        self.hash_to_idx.reserve(self.entries.len());
        self.id_to_idx.reserve(self.entries.len());
        for i in 0..self.entries.len() {
            let idx = i as u32;
            let (hash, id) = {
                let entry = &self.entries[i];
                (entry.path_hash, entry.id)
            };
            self.insert_hash_mapping(hash, idx);
            if id != 0 {
                self.id_to_idx.insert(id, idx);
            }
        }
    }

    fn find_idx_by_path_key(&self, path_key: &str) -> Option<usize> {
        let hash = fnv1a_64(path_key.as_bytes());
        if let Some(&idx) = self.hash_to_idx.get(&hash) {
            let i = idx as usize;
            if let Some(entry) = self.entries.get(i) {
                if entry.reconstruct_path_key(&self.dirs) == path_key {
                    return Some(i);
                }
            }
        }
        for &(h, idx) in &self.hash_overflow {
            if h == hash {
                let i = idx as usize;
                if let Some(entry) = self.entries.get(i) {
                    if entry.reconstruct_path_key(&self.dirs) == path_key {
                        return Some(i);
                    }
                }
            }
        }
        None
    }

    /// Replaces the entire RAM snapshot from SQLite hydration.
    pub fn hydrate(&mut self, rows: Vec<DbItemRow>, aliases: Vec<QueryAliasRow>) {
        self.dirs.clear();
        self.dir_lookup.clear();
        self.dirs.push(DirNode {
            orig: "".into(),
            fold: "".into(),
        });
        self.dir_lookup.insert("".into(), 0);

        self.entries.clear();
        self.entries.reserve(rows.len().min(MAX_INDEX_ENTRIES));
        self.hash_to_idx.clear();
        self.hash_overflow.clear();
        self.id_to_idx.clear();

        for row in rows.into_iter().take(MAX_INDEX_ENTRIES) {
            self.upsert_row_internal(row, false);
        }
        self.rebuild_lookups();

        self.aliases.clear();
        for al in aliases {
            self.aliases
                .entry(al.query_norm.into_boxed_str())
                .or_default()
                .push((al.item_id, al.select_count));
        }

        self.entries.shrink_to_fit();
        self.dirs.shrink_to_fit();
    }

    fn upsert_row_internal(&mut self, row: DbItemRow, check_existing: bool) {
        let path_key = if row.path_key.is_empty() {
            normalize_path_key(&row.path_orig)
        } else {
            row.path_key
        };

        if check_existing {
            if let Some(idx) = self.find_idx_by_path_key(&path_key) {
                let (parent_id, raw_leaf) = if row.kind == ItemKind::UwpApp {
                    (0u32, Some(row.path_orig.into_boxed_str()))
                } else {
                    let (parent, leaf) = split_parent_and_leaf(&row.path_orig);
                    let pid = self.intern_dir(parent);
                    let raw_leaf = if leaf == row.name_orig {
                        None
                    } else {
                        Some(leaf.into())
                    };
                    (pid, raw_leaf)
                };

                let old_id = self.entries[idx].id;
                let new_id = {
                    let entry = &mut self.entries[idx];
                    if row.id > 0 {
                        entry.id = row.id;
                    }
                    entry.parent_id = parent_id;
                    entry.name_orig = row.name_orig.into_boxed_str();
                    entry.name_fold = row.name_fold.into_boxed_str();
                    entry.raw_leaf = raw_leaf;
                    entry.kind = row.kind;
                    entry.source_root = row.source_root;
                    entry.mtime_unix = row.mtime_unix;
                    if row.launch_count > entry.launch_count {
                        entry.launch_count = row.launch_count;
                    }
                    if row.frecency_score > entry.frecency_score {
                        entry.frecency_score = row.frecency_score;
                    }
                    if row.last_launched > entry.last_launched {
                        entry.last_launched = row.last_launched;
                    }
                    entry.id
                };
                if old_id != 0 && old_id != new_id {
                    self.id_to_idx.remove(&old_id);
                }
                if new_id != 0 {
                    self.id_to_idx.insert(new_id, idx as u32);
                }
                return;
            }
        }

        if self.entries.len() >= MAX_INDEX_ENTRIES {
            return;
        }

        let (parent_id, raw_leaf) = if row.kind == ItemKind::UwpApp {
            (0u32, Some(row.path_orig.into_boxed_str()))
        } else {
            let (parent, leaf) = split_parent_and_leaf(&row.path_orig);
            let pid = self.intern_dir(parent);
            let raw_leaf = if leaf == row.name_orig {
                None
            } else {
                Some(leaf.into())
            };
            (pid, raw_leaf)
        };

        let id = if row.id != 0 {
            row.id
        } else {
            let tid = self.next_temp_id;
            self.next_temp_id -= 1;
            tid
        };

        let path_hash = fnv1a_64(path_key.as_bytes());
        let idx = self.entries.len() as u32;
        self.entries.push(IndexEntry {
            id,
            parent_id,
            kind: row.kind,
            source_root: row.source_root,
            name_orig: row.name_orig.into_boxed_str(),
            name_fold: row.name_fold.into_boxed_str(),
            raw_leaf,
            mtime_unix: row.mtime_unix,
            launch_count: row.launch_count,
            frecency_score: row.frecency_score,
            last_launched: row.last_launched,
            path_hash,
        });
        if check_existing {
            self.insert_hash_mapping(path_hash, idx);
            if id != 0 {
                self.id_to_idx.insert(id, idx);
            }
        }
    }

    pub fn upsert_live(&mut self, row: DbItemRow) {
        self.upsert_row_internal(row, true);
    }

    /// Updates an entry's modification timestamp in RAM. Returns `true` if the entry
    /// existed and its timestamp actually changed (avoiding redundant SQLite writes).
    pub fn update_mtime(&mut self, path_key: &str, mtime_unix: u64) -> bool {
        if let Some(idx) = self.find_idx_by_path_key(path_key) {
            let entry = &mut self.entries[idx];
            if entry.mtime_unix != mtime_unix {
                entry.mtime_unix = mtime_unix;
                return true;
            }
            return false;
        }
        false
    }

    /// Removes an exact path AND any descendants if the path was a directory.
    pub fn remove_path_or_subtree(&mut self, path_key: &str) -> usize {
        let prefix = if path_key.ends_with('\\') {
            path_key.to_string()
        } else {
            format!("{}\\", path_key)
        };

        let mut dead_dirs: Vec<bool> = Vec::new();
        for (i, dir) in self.dirs.iter().enumerate().skip(1) {
            if dir.fold.as_ref() == path_key || dir.fold.starts_with(&prefix) {
                if dead_dirs.is_empty() {
                    dead_dirs.resize(self.dirs.len(), false);
                }
                dead_dirs[i] = true;
            }
        }
        let any_dead_dir = !dead_dirs.is_empty();

        let before = self.entries.len();
        if any_dead_dir {
            let dirs_ref = &self.dirs;
            self.entries.retain(|entry| {
                if dead_dirs.get(entry.parent_id as usize).copied().unwrap_or(false) {
                    return false;
                }
                entry.reconstruct_path_key(dirs_ref) != path_key
            });
            if self.entries.len() < before {
                self.rebuild_lookups();
            }
        } else if let Some(idx) = self.find_idx_by_path_key(path_key) {
            let removed_entry = self.entries.swap_remove(idx);
            let idx_u32 = idx as u32;
            self.remove_hash_mapping(removed_entry.path_hash, idx_u32);
            if removed_entry.id != 0
                && self.id_to_idx.get(&removed_entry.id).copied() == Some(idx_u32)
            {
                self.id_to_idx.remove(&removed_entry.id);
            }
            if idx < self.entries.len() {
                let old_last_idx = self.entries.len() as u32;
                let swapped_hash = self.entries[idx].path_hash;
                let swapped_id = self.entries[idx].id;
                self.update_hash_mapping(swapped_hash, old_last_idx, idx_u32);
                if swapped_id != 0 {
                    self.id_to_idx.insert(swapped_id, idx_u32);
                }
            }
        }

        let removed = before - self.entries.len();
        // Also evict from recent_files cache if present.
        self.recent_files
            .retain(|r| r.path_key != path_key && !r.path_key.starts_with(&prefix));
        removed
    }

    /// Renames a file or directory in-place while preserving `id`, `launch_count`,
    /// `frecency_score`, `last_launched`, and all linked `query_aliases`.
    pub fn rename_path(
        &mut self,
        old_path_key: &str,
        new_path_orig: &str,
        new_name_orig: &str,
    ) -> bool {
        let new_path_key = normalize_path_key(new_path_orig);
        let old_prefix = if old_path_key.ends_with('\\') {
            old_path_key.to_string()
        } else {
            format!("{}\\", old_path_key)
        };
        let new_orig_trimmed = if new_path_orig.len() > 3 && new_path_orig.ends_with('\\') {
            &new_path_orig[..new_path_orig.len() - 1]
        } else {
            new_path_orig
        };

        let mut dir_updated = false;

        // 1. Update matching directory nodes in O(num_dirs) — cascades to all children automatically.
        let mut touched_dirs: Vec<bool> = Vec::new();
        let dirs_len = self.dirs.len();
        for (i, dir) in self.dirs.iter_mut().enumerate().skip(1) {
            if dir.fold.as_ref() == old_path_key {
                dir.orig = new_orig_trimmed.into();
                dir.fold = new_path_key.clone().into_boxed_str();
                if touched_dirs.is_empty() {
                    touched_dirs.resize(dirs_len, false);
                }
                touched_dirs[i] = true;
                dir_updated = true;
            } else if dir.fold.starts_with(&old_prefix) {
                let tail_orig = strip_folded_prefix_tail(&dir.orig, old_path_key)
                    .unwrap_or(&dir.fold[old_path_key.len()..]);
                let new_d_orig = format!("{}{}", new_orig_trimmed, tail_orig);
                let new_d_fold = new_d_orig.to_lowercase();
                dir.orig = new_d_orig.into_boxed_str();
                dir.fold = new_d_fold.into_boxed_str();
                if touched_dirs.is_empty() {
                    touched_dirs.resize(dirs_len, false);
                }
                touched_dirs[i] = true;
                dir_updated = true;
            }
        }
        if dir_updated {
            self.dir_lookup.clear();
            for (i, dir) in self.dirs.iter().enumerate() {
                self.dir_lookup.insert(dir.fold.clone(), i as u32);
            }
            let dirs_ref = &self.dirs;
            for entry in &mut self.entries {
                if touched_dirs.get(entry.parent_id as usize).copied().unwrap_or(false) {
                    let pk = entry.reconstruct_path_key(dirs_ref);
                    entry.path_hash = fnv1a_64(pk.as_bytes());
                }
            }
        }

        // 2. Update the renamed file or folder entry itself.
        let mut entry_updated = false;
        if let Some(idx) = self.find_idx_by_path_key(old_path_key) {
            let (new_parent, new_leaf) = split_parent_and_leaf(new_orig_trimmed);
            let new_parent_id = self.intern_dir(new_parent);
            let raw_leaf = if new_leaf == new_name_orig {
                None
            } else {
                Some(new_leaf.into())
            };
            let old_hash = self.entries[idx].path_hash;
            let new_hash = fnv1a_64(new_path_key.as_bytes());
            {
                let entry = &mut self.entries[idx];
                entry.parent_id = new_parent_id;
                entry.name_orig = new_name_orig.into();
                entry.name_fold = fold_lower(new_name_orig).into_boxed_str();
                entry.raw_leaf = raw_leaf;
                entry.path_hash = new_hash;
            }
            // Single-file rename: update hash_to_idx in O(1) without rebuilding all 100k lookups.
            if !dir_updated && old_hash != new_hash {
                let idx_u32 = idx as u32;
                self.remove_hash_mapping(old_hash, idx_u32);
                self.insert_hash_mapping(new_hash, idx_u32);
            }
            entry_updated = true;
        }

        if dir_updated {
            self.rebuild_lookups();
        }
        dir_updated || entry_updated
    }

    pub fn set_recent_files(&mut self, recents: Vec<RecentFileRecord>) {
        self.recent_files = recents;
    }

    /// Records a launch in RAM immediately so the next `Win+F` reflects updated Frecency & alias.
    pub fn record_launch_in_ram(
        &mut self,
        path_key: &str,
        query_norm: Option<&str>,
        now_secs: u64,
    ) -> Option<(i64, f64, u32)> {
        let idx = self.find_idx_by_path_key(path_key)?;
        let entry = &mut self.entries[idx];
        let new_score = record_frecency_hit(entry.frecency_score, entry.last_launched, now_secs);
        entry.frecency_score = new_score;
        entry.last_launched = now_secs;
        entry.launch_count = entry.launch_count.saturating_add(1);
        let item_id = entry.id;
        let launch_count = entry.launch_count;

        if let Some(q) = query_norm {
            let trimmed = q.trim();
            if !trimmed.is_empty() && trimmed.chars().count() <= 32 {
                let list = self.aliases.entry(trimmed.into()).or_default();
                if let Some(slot) = list.iter_mut().find(|(id, _)| *id == item_id) {
                    slot.1 = slot.1.saturating_add(1);
                } else {
                    list.push((item_id, 1));
                }
            }
        }

        Some((item_id, new_score, launch_count))
    }

    /// Resets learned frecency, launch count, and query aliases for `path_key` in RAM.
    pub fn reset_frecency_in_ram(&mut self, path_key: &str) -> bool {
        let Some(idx) = self.find_idx_by_path_key(path_key) else {
            return false;
        };
        let item_id = {
            let entry = &mut self.entries[idx];
            entry.frecency_score = 0.0;
            entry.launch_count = 0;
            entry.last_launched = 0;
            entry.id
        };
        if item_id != 0 {
            self.aliases.retain(|_, list| {
                list.retain(|&(id, _)| id != item_id);
                !list.is_empty()
            });
        }
        true
    }

    /// Returns the empty-query zero-state list: top `max_apps` (3–4) frequent apps + `max_recent` (4–5) recent files.
    pub fn query_zero_state(
        &self,
        max_results: usize,
        include_recent: bool,
        now_secs: u64,
    ) -> Vec<SearchResult> {
        let max_total = max_results.clamp(5, 10);
        let max_apps = if include_recent {
            (max_total / 2).clamp(3, 4)
        } else {
            max_total
        };
        let max_recent = if include_recent {
            max_total.saturating_sub(max_apps).min(5)
        } else {
            0
        };

        // 1. Top frequent apps via bounded top-K selection (zero full-index alloc or sort).
        let cmp_app = |a: (usize, f64), b: (usize, f64)| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    self.entries[b.0]
                        .launch_count
                        .cmp(&self.entries[a.0].launch_count)
                })
                .then_with(|| self.entries[a.0].name_fold.cmp(&self.entries[b.0].name_fold))
        };
        let mut app_candidates: Vec<(usize, f64)> = Vec::with_capacity(max_apps + 1);
        for (i, e) in self.entries.iter().enumerate() {
            if !e.kind.is_app() {
                continue;
            }
            let cand = (
                i,
                compute_live_frecency(e.frecency_score, e.last_launched, now_secs),
            );
            if app_candidates.len() == max_apps
                && cmp_app(cand, app_candidates[max_apps - 1]) != std::cmp::Ordering::Less
            {
                continue;
            }
            let pos = app_candidates
                .iter()
                .position(|&existing| cmp_app(cand, existing) == std::cmp::Ordering::Less)
                .unwrap_or(app_candidates.len());
            if pos < max_apps {
                app_candidates.insert(pos, cand);
                if app_candidates.len() > max_apps {
                    app_candidates.pop();
                }
            }
        }

        let mut results = Vec::with_capacity(max_total);
        let mut seen_keys: HashSet<String> = HashSet::with_capacity(max_total * 2);

        for (idx, score) in app_candidates {
            let e = &self.entries[idx];
            let pk = e.reconstruct_path_key(&self.dirs);
            seen_keys.insert(pk.clone());
            results.push(SearchResult {
                path_key: pk,
                path_orig: e.reconstruct_orig_path(&self.dirs),
                name_orig: e.name_orig.to_string(),
                subtitle: e.display_subtitle(&self.dirs),
                kind: e.kind,
                section: ResultSection::FrequentApps,
                match_positions: Vec::new(),
                score: (score * 10.0) as i32,
                color_swatch: None,
                window_hwnd: 0,
            });
        }

        if max_recent == 0 {
            return results;
        }

        // 2. Merge Easilith's own recently launched files + Windows FOLDERID_Recent files.
        #[derive(Clone)]
        struct MergedRecent {
            path_key: String,
            path_orig: String,
            name_orig: String,
            subtitle: String,
            kind: ItemKind,
            ts: u64,
        }

        let mut merged: Vec<MergedRecent> = Vec::with_capacity(32);

        for e in &self.entries {
            if !e.kind.is_app() && e.last_launched > 0 {
                let pk = e.reconstruct_path_key(&self.dirs);
                if !seen_keys.contains(&pk) {
                    merged.push(MergedRecent {
                        path_key: pk,
                        path_orig: e.reconstruct_orig_path(&self.dirs),
                        name_orig: e.name_orig.to_string(),
                        subtitle: e.display_subtitle(&self.dirs),
                        kind: e.kind,
                        ts: e.last_launched,
                    });
                }
            }
        }

        for r in &self.recent_files {
            if seen_keys.contains(&r.path_key) {
                continue;
            }
            if let Some(existing) = merged.iter_mut().find(|m| m.path_key == r.path_key) {
                existing.ts = existing.ts.max(r.mtime_unix);
            } else {
                let (parent, _) = split_parent_and_leaf(&r.path_orig);
                let subtitle = if parent.is_empty() {
                    "Недавний файл".into()
                } else {
                    shorten_display_dir(parent)
                };
                merged.push(MergedRecent {
                    path_key: r.path_key.clone(),
                    path_orig: r.path_orig.clone(),
                    name_orig: r.name_orig.clone(),
                    subtitle,
                    kind: ItemKind::File,
                    ts: r.mtime_unix,
                });
            }
        }

        merged.sort_unstable_by(|a, b| b.ts.cmp(&a.ts));

        for rec in merged.into_iter().take(max_recent) {
            if seen_keys.insert(rec.path_key.clone()) {
                results.push(SearchResult {
                    path_key: rec.path_key,
                    path_orig: rec.path_orig,
                    name_orig: rec.name_orig,
                    subtitle: rec.subtitle,
                    kind: rec.kind,
                    section: ResultSection::RecentFiles,
                    match_positions: Vec::new(),
                    score: 0,
                    color_swatch: None,
                    window_hwnd: 0,
                });
            }
        }

        results
    }

    /// Ultra-fast in-memory fuzzy search (target 2–4 ms on 50k entries) with:
    /// - optional filter prefixes (`app:`, `file:`, `dir:`)
    /// - short-query alias boost (`query_aliases`)
    /// - automatic QWERTY <-> ЙЦУКЕН keyboard layout fallback
    /// - prefix / word-boundary / camelCase / contiguous subsequence scoring
    /// - app-over-file priority + exponential-decay Frecency boost.
    #[cfg(test)]
    pub fn search(&self, raw_query: &str, max_results: usize, now_secs: u64) -> Vec<SearchResult> {
        let (filter, clean_query) = parse_search_filter(raw_query);
        self.search_filtered(clean_query, filter, max_results, now_secs)
    }

    /// Runs fuzzy search restricted to `filter` (`All`, `Apps`, `Files`, `Dirs`).
    /// Supports:
    /// - extension filters (`ext:pdf`, `*.rs`)
    /// - multi-token & parent-folder disambiguation (`easilith config`, `src/main`)
    /// - automatic RU/EN QWERTY↔ЙЦУКЕН layout swap + phonetic transliteration (`телеграм` -> `telegram`)
    pub fn search_filtered(
        &self,
        raw_query: &str,
        filter: SearchFilter,
        max_results: usize,
        now_secs: u64,
    ) -> Vec<SearchResult> {
        if matches!(
            filter,
            SearchFilter::Windows | SearchFilter::Clipboard | SearchFilter::Bookmarks
        ) {
            return Vec::new();
        }
        let trimmed = raw_query.trim();
        let max_out = max_results.clamp(1, 12);

        if trimmed.is_empty() {
            return match filter {
                SearchFilter::All => self.query_zero_state(max_out, true, now_secs),
                SearchFilter::Apps => self.query_zero_state(max_out, false, now_secs),
                SearchFilter::Files | SearchFilter::Dirs => {
                    self.query_top_by_filter(filter, max_out, now_secs)
                }
                SearchFilter::Windows | SearchFilter::Clipboard | SearchFilter::Bookmarks => {
                    Vec::new()
                }
            };
        }

        let q_fold = fold_lower(trimmed);
        let (ext_filter, raw_tokens, has_path_sep) = parse_query_tokens_and_ext(&q_fold);

        // Extension-only query (e.g. `*.pdf` or `ext:rs`): list top matching files by frecency/mtime.
        if raw_tokens.is_empty() {
            if let Some(ref ext) = ext_filter {
                if filter.matches_index_kind(ItemKind::File) {
                    return self.query_top_by_ext(ext, max_out, now_secs);
                }
            }
            return Vec::new();
        }

        let matchers: Vec<QueryTokenMatcher> = raw_tokens
            .into_iter()
            .take(5)
            .map(QueryTokenMatcher::new)
            .collect();
        let single_token = matchers.len() == 1;

        // Pre-lookup learned query aliases for single-token or full query string.
        let direct_aliases = self.aliases.get(q_fold.as_str());
        let swapped_q_str = swap_ru_en_layout(&q_fold);
        let swapped_aliases = swapped_q_str
            .as_deref()
            .and_then(|s| self.aliases.get(s));

        let mut top: Vec<(usize, i32, Vec<u16>)> = Vec::with_capacity(max_out + 1);
        let mut min_score_in_top = i32::MIN;

        let mut chars_buf: Vec<char> = Vec::with_capacity(64);
        let mut pos_best: Vec<u16> = Vec::with_capacity(32);
        let mut pos_tmp: Vec<u16> = Vec::with_capacity(32);
        let mut pos_dir_best: Vec<u16> = Vec::with_capacity(16);
        let mut pos_dir_tmp: Vec<u16> = Vec::with_capacity(16);
        let mut combined_pos: Vec<u16> = Vec::with_capacity(32);

        for (idx, entry) in self.entries.iter().enumerate() {
            if !filter.matches_index_kind(entry.kind) {
                continue;
            }
            if let Some(ref ext) = ext_filter {
                if entry.kind != ItemKind::File || !entry.name_fold.ends_with(ext.as_str()) {
                    continue;
                }
            }

            let base_score_opt: Option<i32> = if single_token {
                combined_pos.clear();
                let sc = matchers[0].score_against(
                    &entry.name_fold,
                    &entry.name_orig,
                    &mut chars_buf,
                    &mut combined_pos,
                    &mut pos_tmp,
                );
                if sc.is_some() || ext_filter.is_none() {
                    sc
                } else {
                    // When an `ext:` / `*.ext` filter already matched the filename, allow the
                    // single remaining token to match the parent directory (e.g. `ext:toml easilith`).
                    let dir_node = self.dirs.get(entry.parent_id as usize);
                    let dir_fold = dir_node.map(|d| d.fold.as_ref()).unwrap_or("");
                    let dir_orig = dir_node.map(|d| d.orig.as_ref()).unwrap_or("");
                    if !dir_fold.is_empty() {
                        matchers[0]
                            .score_against(
                                dir_fold,
                                dir_orig,
                                &mut chars_buf,
                                &mut pos_dir_best,
                                &mut pos_dir_tmp,
                            )
                            .map(|ds| (ds / 2).max(80) + 140)
                    } else {
                        None
                    }
                }
            } else {
                // Multi-token / parent-directory matching:
                // Every token must match either `name_fold` or `parent_dir.fold`,
                // and at least one token must match `name_fold` (when `has_path_sep`, the last token strongly favors `name_fold`).
                let dir_node = self.dirs.get(entry.parent_id as usize);
                let dir_fold = dir_node.map(|d| d.fold.as_ref()).unwrap_or("");
                let dir_orig = dir_node.map(|d| d.orig.as_ref()).unwrap_or("");

                let mut total = 0i32;
                let mut name_hits = 0usize;
                let mut all_ok = true;
                combined_pos.clear();
                let last_tok_idx = matchers.len() - 1;

                for (ti, m) in matchers.iter().enumerate() {
                    let name_sc = m.score_against(
                        &entry.name_fold,
                        &entry.name_orig,
                        &mut chars_buf,
                        &mut pos_best,
                        &mut pos_tmp,
                    );
                    let dir_sc = if !dir_fold.is_empty() {
                        let (d1, d2, d3) = m.fast_precheck(dir_fold);
                        if d1 || d2 || d3 {
                            m.score_against(
                                dir_fold,
                                dir_orig,
                                &mut chars_buf,
                                &mut pos_dir_best,
                                &mut pos_dir_tmp,
                            )
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    if has_path_sep && ti == last_tok_idx {
                        // Last segment of `dir/file` must match the file/folder name.
                        if let Some(ns) = name_sc {
                            total += ns + 120;
                            name_hits += 1;
                            combined_pos.extend_from_slice(&pos_best);
                        } else {
                            all_ok = false;
                            break;
                        }
                    } else if has_path_sep {
                        // Earlier segments of `dir/file` match parent directory (or name if dir empty).
                        if let Some(ds) = dir_sc {
                            total += (ds / 2).max(80) + 140;
                        } else if let Some(ns) = name_sc {
                            total += ns;
                            name_hits += 1;
                            combined_pos.extend_from_slice(&pos_best);
                        } else {
                            all_ok = false;
                            break;
                        }
                    } else {
                        match (name_sc, dir_sc) {
                            (Some(ns), Some(ds)) => {
                                if ns >= ds - 80 {
                                    total += ns;
                                    name_hits += 1;
                                    combined_pos.extend_from_slice(&pos_best);
                                } else {
                                    total += (ds / 2).max(80) + 140;
                                }
                            }
                            (Some(ns), None) => {
                                total += ns;
                                name_hits += 1;
                                combined_pos.extend_from_slice(&pos_best);
                            }
                            (None, Some(ds)) => {
                                total += (ds / 2).max(80) + 140;
                            }
                            (None, None) => {
                                all_ok = false;
                                break;
                            }
                        }
                    }
                }

                if all_ok && (name_hits > 0 || ext_filter.is_some()) {
                    combined_pos.sort_unstable();
                    combined_pos.dedup();
                    Some(total / (matchers.len() as i32) + (name_hits as i32) * 40)
                } else {
                    None
                }
            };

            let Some(base_score) = base_score_opt else {
                continue;
            };

            let kind_bonus = match entry.kind {
                ItemKind::DesktopApp | ItemKind::UwpApp => 260,
                ItemKind::Folder => 80,
                _ => 0,
            };

            let frecency = compute_live_frecency(entry.frecency_score, entry.last_launched, now_secs);
            let frecency_bonus = (frecency * 6.0).min(420.0) as i32;

            let mut alias_bonus = 0i32;
            if let Some(list) = direct_aliases {
                if let Some(&(_, cnt)) = list.iter().find(|&&(id, _)| id == entry.id) {
                    alias_bonus = 1800 + (cnt.min(20) as i32) * 80;
                }
            }
            if alias_bonus == 0 {
                if let Some(list) = swapped_aliases {
                    if let Some(&(_, cnt)) = list.iter().find(|&&(id, _)| id == entry.id) {
                        alias_bonus = 1700 + (cnt.min(20) as i32) * 70;
                    }
                }
            }

            let total_score = base_score + kind_bonus + frecency_bonus + alias_bonus;

            if top.len() >= max_out && total_score <= min_score_in_top {
                continue;
            }

            let positions = combined_pos.clone();

            // Insert sorted into tiny top-K buffer (K <= 10).
            let insert_pos = top
                .iter()
                .position(|&(_, s, _)| total_score > s)
                .unwrap_or(top.len());
            if insert_pos < max_out {
                top.insert(insert_pos, (idx, total_score, positions));
                if top.len() > max_out {
                    top.pop();
                }
                if top.len() == max_out {
                    min_score_in_top = top[max_out - 1].1;
                }
            }
        }

        // Also match recent files that might not be in the primary index folders.
        let mut results: Vec<SearchResult> = Vec::with_capacity(max_out);
        let mut seen: HashSet<String> = HashSet::with_capacity(max_out * 2);

        for (idx, score, positions) in top {
            let e = &self.entries[idx];
            let pk = e.reconstruct_path_key(&self.dirs);
            if seen.insert(pk.clone()) {
                results.push(SearchResult {
                    path_key: pk,
                    path_orig: e.reconstruct_orig_path(&self.dirs),
                    name_orig: e.name_orig.to_string(),
                    subtitle: e.display_subtitle(&self.dirs),
                    kind: e.kind,
                    section: ResultSection::None,
                    match_positions: positions,
                    score,
                    color_swatch: None,
                    window_hwnd: 0,
                });
            }
        }

        if matches!(filter, SearchFilter::All | SearchFilter::Files) {
            for rec in &self.recent_files {
                if seen.contains(&rec.path_key) {
                    continue;
                }
                let rec_fold = fold_lower(&rec.name_orig);
                if let Some(ref ext) = ext_filter {
                    if !rec_fold.ends_with(ext.as_str()) {
                        continue;
                    }
                }
                let (parent_orig, _) = split_parent_and_leaf(&rec.path_orig);
                let parent_fold = if !single_token || ext_filter.is_some() {
                    fold_lower(parent_orig)
                } else {
                    String::new()
                };

                combined_pos.clear();
                let base_score_opt = if single_token {
                    let sc = matchers[0].score_against(
                        &rec_fold,
                        &rec.name_orig,
                        &mut chars_buf,
                        &mut combined_pos,
                        &mut pos_tmp,
                    );
                    if sc.is_some() || ext_filter.is_none() || parent_fold.is_empty() {
                        sc
                    } else {
                        matchers[0]
                            .score_against(
                                &parent_fold,
                                parent_orig,
                                &mut chars_buf,
                                &mut pos_dir_best,
                                &mut pos_dir_tmp,
                            )
                            .map(|ds| (ds / 2).max(80) + 140)
                    }
                } else {
                    let mut total = 0i32;
                    let mut name_hits = 0usize;
                    let mut all_ok = true;
                    for m in &matchers {
                        let ns = m.score_against(
                            &rec_fold,
                            &rec.name_orig,
                            &mut chars_buf,
                            &mut pos_best,
                            &mut pos_tmp,
                        );
                        if let Some(s) = ns {
                            total += s;
                            name_hits += 1;
                            combined_pos.extend_from_slice(&pos_best);
                        } else if !parent_fold.is_empty() {
                            if let Some(ds) = m.score_against(
                                &parent_fold,
                                parent_orig,
                                &mut chars_buf,
                                &mut pos_best,
                                &mut pos_tmp,
                            ) {
                                total += (ds / 2).max(80) + 140;
                            } else {
                                all_ok = false;
                                break;
                            }
                        } else {
                            all_ok = false;
                            break;
                        }
                    }
                    if all_ok && (name_hits > 0 || ext_filter.is_some()) {
                        combined_pos.sort_unstable();
                        combined_pos.dedup();
                        Some(total / (matchers.len() as i32) + (name_hits as i32) * 40)
                    } else {
                        None
                    }
                };

                let Some(base_score) = base_score_opt else {
                    continue;
                };
                // Mild recency boost so Windows Recent files outside indexed roots rank sensibly.
                let total_score = base_score + 60;
                if results.len() >= max_out
                    && results
                        .last()
                        .map(|last| total_score <= last.score)
                        .unwrap_or(false)
                {
                    continue;
                }

                if seen.insert(rec.path_key.clone()) {
                    let subtitle = if parent_orig.is_empty() {
                        "Недавний файл".into()
                    } else {
                        shorten_display_dir(parent_orig)
                    };
                    let positions = combined_pos.clone();
                    let insert_pos = results
                        .iter()
                        .position(|r| total_score > r.score)
                        .unwrap_or(results.len());
                    if insert_pos < max_out {
                        results.insert(
                            insert_pos,
                            SearchResult {
                                path_key: rec.path_key.clone(),
                                path_orig: rec.path_orig.clone(),
                                name_orig: rec.name_orig.clone(),
                                subtitle,
                                kind: ItemKind::File,
                                section: ResultSection::None,
                                match_positions: positions,
                                score: total_score,
                                color_swatch: None,
                                window_hwnd: 0,
                            },
                        );
                        if results.len() > max_out {
                            results.pop();
                        }
                    }
                }
            }
        }

        results
    }

    fn query_top_by_ext(&self, ext: &str, max_out: usize, now_secs: u64) -> Vec<SearchResult> {
        let cmp_cand = |a: (usize, f64, u64), b: (usize, f64, u64)| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| self.entries[a.0].name_fold.cmp(&self.entries[b.0].name_fold))
        };
        let mut candidates: Vec<(usize, f64, u64)> = Vec::with_capacity(max_out + 1);
        for (i, e) in self.entries.iter().enumerate() {
            if e.kind != ItemKind::File || !e.name_fold.ends_with(ext) {
                continue;
            }
            let cand = (
                i,
                compute_live_frecency(e.frecency_score, e.last_launched, now_secs),
                e.mtime_unix,
            );
            if candidates.len() == max_out
                && cmp_cand(cand, candidates[max_out - 1]) != std::cmp::Ordering::Less
            {
                continue;
            }
            let pos = candidates
                .iter()
                .position(|&existing| cmp_cand(cand, existing) == std::cmp::Ordering::Less)
                .unwrap_or(candidates.len());
            if pos < max_out {
                candidates.insert(pos, cand);
                if candidates.len() > max_out {
                    candidates.pop();
                }
            }
        }
        let mut results = Vec::with_capacity(max_out);
        let mut seen: HashSet<String> = HashSet::with_capacity(max_out * 2);
        for (idx, score, _) in candidates {
            let e = &self.entries[idx];
            let pk = e.reconstruct_path_key(&self.dirs);
            if seen.insert(pk.clone()) {
                results.push(SearchResult {
                    path_key: pk,
                    path_orig: e.reconstruct_orig_path(&self.dirs),
                    name_orig: e.name_orig.to_string(),
                    subtitle: e.display_subtitle(&self.dirs),
                    kind: e.kind,
                    section: ResultSection::None,
                    match_positions: Vec::new(),
                    score: (score * 10.0) as i32,
                    color_swatch: None,
                    window_hwnd: 0,
                });
            }
        }
        if results.len() < max_out {
            for rec in &self.recent_files {
                if results.len() >= max_out {
                    break;
                }
                if !fold_lower(&rec.name_orig).ends_with(ext) {
                    continue;
                }
                if seen.insert(rec.path_key.clone()) {
                    let (parent, _) = split_parent_and_leaf(&rec.path_orig);
                    let subtitle = if parent.is_empty() {
                        "Недавний файл".into()
                    } else {
                        shorten_display_dir(parent)
                    };
                    results.push(SearchResult {
                        path_key: rec.path_key.clone(),
                        path_orig: rec.path_orig.clone(),
                        name_orig: rec.name_orig.clone(),
                        subtitle,
                        kind: ItemKind::File,
                        section: ResultSection::None,
                        match_positions: Vec::new(),
                        score: 0,
                        color_swatch: None,
                        window_hwnd: 0,
                    });
                }
            }
        }
        results
    }

    fn query_top_by_filter(
        &self,
        filter: SearchFilter,
        max_out: usize,
        now_secs: u64,
    ) -> Vec<SearchResult> {
        let cmp_cand = |a: (usize, f64, u64), b: (usize, f64, u64)| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| self.entries[a.0].name_fold.cmp(&self.entries[b.0].name_fold))
        };
        let mut candidates: Vec<(usize, f64, u64)> = Vec::with_capacity(max_out + 1);
        for (i, e) in self.entries.iter().enumerate() {
            if !filter.matches_index_kind(e.kind) {
                continue;
            }
            let cand = (
                i,
                compute_live_frecency(e.frecency_score, e.last_launched, now_secs),
                e.mtime_unix,
            );
            if candidates.len() == max_out
                && cmp_cand(cand, candidates[max_out - 1]) != std::cmp::Ordering::Less
            {
                continue;
            }
            let pos = candidates
                .iter()
                .position(|&existing| cmp_cand(cand, existing) == std::cmp::Ordering::Less)
                .unwrap_or(candidates.len());
            if pos < max_out {
                candidates.insert(pos, cand);
                if candidates.len() > max_out {
                    candidates.pop();
                }
            }
        }

        let mut results = Vec::with_capacity(max_out);
        let mut seen: HashSet<String> = HashSet::with_capacity(max_out * 2);

        for (idx, score, _) in candidates {
            let e = &self.entries[idx];
            let pk = e.reconstruct_path_key(&self.dirs);
            if seen.insert(pk.clone()) {
                results.push(SearchResult {
                    path_key: pk,
                    path_orig: e.reconstruct_orig_path(&self.dirs),
                    name_orig: e.name_orig.to_string(),
                    subtitle: e.display_subtitle(&self.dirs),
                    kind: e.kind,
                    section: ResultSection::None,
                    match_positions: Vec::new(),
                    score: (score * 10.0) as i32,
                    color_swatch: None,
                    window_hwnd: 0,
                });
            }
        }

        if filter == SearchFilter::Files && results.len() < max_out {
            for rec in &self.recent_files {
                if results.len() >= max_out {
                    break;
                }
                if seen.insert(rec.path_key.clone()) {
                    let (parent, _) = split_parent_and_leaf(&rec.path_orig);
                    let subtitle = if parent.is_empty() {
                        "Недавний файл".into()
                    } else {
                        shorten_display_dir(parent)
                    };
                    results.push(SearchResult {
                        path_key: rec.path_key.clone(),
                        path_orig: rec.path_orig.clone(),
                        name_orig: rec.name_orig.clone(),
                        subtitle,
                        kind: ItemKind::File,
                        section: ResultSection::None,
                        match_positions: Vec::new(),
                        score: 0,
                        color_swatch: None,
                        window_hwnd: 0,
                    });
                }
            }
        }

        results
    }

    pub fn estimated_heap_bytes(&self) -> u64 {
        let dir_bytes: usize = self.dirs.capacity() * size_of::<DirNode>()
            + self
                .dirs
                .iter()
                .map(|d| d.orig.len() + d.fold.len())
                .sum::<usize>();
        let entry_bytes: usize = self.entries.capacity() * size_of::<IndexEntry>()
            + self
                .entries
                .iter()
                .map(|e| {
                    e.name_orig.len()
                        + e.name_fold.len()
                        + e.raw_leaf.as_ref().map(|s| s.len()).unwrap_or(0)
                })
                .sum::<usize>();
        let map_bytes: usize = self.hash_to_idx.capacity() * (size_of::<u64>() + size_of::<u32>() + 1)
            + self.id_to_idx.capacity() * (size_of::<i64>() + size_of::<u32>() + 1)
            + self.hash_overflow.capacity() * size_of::<(u64, u32)>();
        let recent_bytes: usize = self.recent_files.capacity() * size_of::<RecentFileRecord>()
            + self
                .recent_files
                .iter()
                .map(|r| r.path_key.len() + r.path_orig.len() + r.name_orig.len())
                .sum::<usize>();
        (dir_bytes + entry_bytes + map_bytes + recent_bytes) as u64
    }
}

#[inline]
fn contains_ascii_bytes_in_order(mut haystack: &[u8], needle: &[u8]) -> bool {
    for &b in needle {
        if let Some(pos) = haystack.iter().position(|&h| h == b) {
            haystack = &haystack[pos + 1..];
        } else {
            return false;
        }
    }
    true
}

#[inline]
fn contains_chars_in_order(mut haystack: &str, needle: &[char]) -> bool {
    for &ch in needle {
        if let Some(pos) = haystack.find(ch) {
            haystack = &haystack[pos + ch.len_utf8()..];
        } else {
            return false;
        }
    }
    true
}

/// Zero-allocation fuzzy subsequence scorer prioritizing:
/// 1. Exact full-name match (+1200)
/// 2. Prefix match (+900)
/// 3. Substring match (+620)
/// 4. Word-boundary & CamelCase initials (+120 per boundary hit)
/// 5. Contiguous character runs (+45 per consecutive char)
pub(crate) fn fuzzy_score(
    query: &[char],
    name_fold: &[char],
    name_orig: &str,
    out_positions: &mut Vec<u16>,
) -> Option<i32> {
    let q_len = query.len();
    let n_len = name_fold.len();
    if q_len == 0 || q_len > n_len {
        return None;
    }

    // Fast path 1: exact match
    if q_len == n_len && query == name_fold {
        for i in 0..q_len {
            out_positions.push(i as u16);
        }
        return Some(1200);
    }

    // Fast path 2: prefix match
    if name_fold.starts_with(query) {
        for i in 0..q_len {
            out_positions.push(i as u16);
        }
        let len_penalty = ((n_len - q_len).min(40) as i32) * 3;
        return Some(900 - len_penalty);
    }

    // Fast path 3: contiguous substring match (prefer earliest word-boundary occurrence)
    if let Some(sub_pos) = find_best_substring(query, name_fold) {
        for i in 0..q_len {
            out_positions.push((sub_pos + i) as u16);
        }
        let boundary_bonus = if sub_pos == 0 || is_word_sep(name_fold[sub_pos - 1]) {
            160
        } else {
            0
        };
        let pos_penalty = (sub_pos.min(32) as i32) * 4;
        let len_penalty = ((n_len - q_len).min(40) as i32) * 2;
        return Some(620 + boundary_bonus - pos_penalty - len_penalty);
    }

    // General fuzzy subsequence match with word-boundary & CamelCase awareness.
    let mut qi = 0usize;
    let mut score = 200i32;
    let mut prev_match: Option<usize> = None;
    let mut consecutive = 0i32;

    // Pre-pass greedy match preferring word boundaries when a character occurs multiple times.
    let mut orig_iter = name_orig.chars();
    let mut orig_prev_lower = false;

    for (ni, &nc) in name_fold.iter().enumerate() {
        let orig_ch = orig_iter.next().unwrap_or(nc);
        let is_camel = orig_prev_lower && orig_ch.is_uppercase();
        orig_prev_lower = orig_ch.is_lowercase();

        if qi < q_len && nc == query[qi] {
            let is_boundary = ni == 0 || is_word_sep(name_fold[ni - 1]) || is_camel;
            if is_boundary {
                score += 80;
            }
            if let Some(pm) = prev_match {
                if ni == pm + 1 {
                    consecutive += 1;
                    score += 35 + consecutive * 10;
                } else {
                    consecutive = 0;
                    let gap = (ni - pm - 1).min(20) as i32;
                    score -= gap * 5;
                }
            } else {
                // Slight penalty for late first character match
                score -= (ni.min(20) as i32) * 4;
            }
            out_positions.push(ni as u16);
            prev_match = Some(ni);
            qi += 1;
            if qi == q_len {
                break;
            }
        }
    }

    if qi != q_len {
        out_positions.clear();
        return None;
    }

    let len_penalty = ((n_len - q_len).min(50) as i32) * 2;
    Some(score - len_penalty)
}

fn find_best_substring(query: &[char], haystack: &[char]) -> Option<usize> {
    let q_len = query.len();
    let h_len = haystack.len();
    if q_len > h_len {
        return None;
    }
    let first = query[0];
    let mut first_hit: Option<usize> = None;
    let limit = h_len - q_len;
    for i in 0..=limit {
        if haystack[i] == first && &haystack[i..i + q_len] == query {
            if i == 0 || is_word_sep(haystack[i - 1]) {
                return Some(i);
            }
            if first_hit.is_none() {
                first_hit = Some(i);
            }
        }
    }
    first_hit
}

#[inline]
fn is_word_sep(c: char) -> bool {
    matches!(c, ' ' | '-' | '_' | '.' | '(' | ')' | '[' | ']' | '\\' | '/')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_row(id: i64, path: &str, name: &str, kind: ItemKind, frecency: f64, last: u64) -> DbItemRow {
        DbItemRow {
            id,
            path_key: normalize_path_key(path),
            path_orig: path.into(),
            name_orig: name.into(),
            name_fold: fold_lower(name),
            kind,
            source_root: 0,
            target_path: None,
            mtime_unix: 1000,
            launch_count: if frecency > 0.0 { 1 } else { 0 },
            frecency_score: frecency,
            last_launched: last,
        }
    }

    #[test]
    fn swap_ru_en_layout_bidirectional() {
        assert_eq!(swap_ru_en_layout("ghbdtn").as_deref(), Some("привет"));
        assert_eq!(swap_ru_en_layout("тщеузфв").as_deref(), Some("notepad"));
        assert_eq!(swap_ru_en_layout("12345"), None);
    }

    #[test]
    fn fuzzy_score_ranking_hierarchy() {
        let mut pos = Vec::new();
        let q: Vec<char> = "note".chars().collect();

        let exact: Vec<char> = "note".chars().collect();
        let prefix: Vec<char> = "notepad".chars().collect();
        let boundary_sub: Vec<char> = "my note app".chars().collect();
        let inner_sub: Vec<char> = "keynoter".chars().collect();
        let subseq: Vec<char> = "n_o_t_e".chars().collect();
        let miss: Vec<char> = "calc".chars().collect();

        let s_exact = fuzzy_score(&q, &exact, "Note", &mut pos).unwrap();
        pos.clear();
        let s_prefix = fuzzy_score(&q, &prefix, "Notepad", &mut pos).unwrap();
        pos.clear();
        let s_boundary = fuzzy_score(&q, &boundary_sub, "My Note App", &mut pos).unwrap();
        pos.clear();
        let s_inner = fuzzy_score(&q, &inner_sub, "keynoter", &mut pos).unwrap();
        pos.clear();
        let s_subseq = fuzzy_score(&q, &subseq, "n_o_t_e", &mut pos).unwrap();
        pos.clear();
        assert_eq!(fuzzy_score(&q, &miss, "Calc", &mut pos), None);

        assert!(s_exact > s_prefix);
        assert!(s_prefix > s_boundary);
        assert!(s_boundary > s_inner);
        assert!(s_inner > s_subseq);
    }

    #[test]
    fn ram_index_deduplication_rename_and_ranking() {
        let now = 1_700_000_000u64;
        let mut idx = RamIndex::new();
        idx.hydrate(
            vec![
                make_row(1, r"C:\Apps\Note.txt", "Note.txt", ItemKind::File, 0.0, 0),
                make_row(2, r"C:\Windows\Notepad.exe", "Notepad", ItemKind::DesktopApp, 0.0, 0),
                make_row(3, r"C:\Apps\Code.exe", "Visual Studio Code", ItemKind::DesktopApp, 20.0, now),
            ],
            vec![QueryAliasRow {
                query_norm: "vsc".into(),
                item_id: 3,
                select_count: 3,
            }],
        );
        assert_eq!(idx.len(), 3);

        // Upserting the same path with different casing/slashes must deduplicate in-place.
        idx.upsert_live(make_row(
            2,
            "c:/windows/notepad.exe",
            "Notepad",
            ItemKind::DesktopApp,
            15.0,
            now,
        ));
        assert_eq!(idx.len(), 3);

        // App beats File for the same query, and RU layout fallback finds Notepad.
        let res = idx.search("тщеу", 8, now);
        assert!(!res.is_empty());
        assert_eq!(res[0].name_orig, "Notepad");

        // Alias boost surfaces Visual Studio Code on top for "vsc".
        let alias_res = idx.search("vsc", 8, now);
        assert_eq!(alias_res[0].name_orig, "Visual Studio Code");

        // Rename preserves entry count and updates search name.
        assert!(idx.rename_path(r"c:\apps\note.txt", r"C:\Apps\Journal.txt", "Journal.txt"));
        assert_eq!(idx.len(), 3);
        assert!(idx.search("journal", 5, now).iter().any(|r| r.name_orig == "Journal.txt"));

        // Removing a directory removes its descendants.
        let removed = idx.remove_path_or_subtree(r"c:\apps");
        assert_eq!(removed, 2);
        assert_eq!(idx.len(), 1);
    }

    #[test]
    fn filter_prefixes_narrow_search_results() {
        assert_eq!(parse_search_filter("app: note"), (SearchFilter::Apps, "note"));
        assert_eq!(parse_search_filter("FILE:report"), (SearchFilter::Files, "report"));
        assert_eq!(parse_search_filter("dir:projects"), (SearchFilter::Dirs, "projects"));
        assert_eq!(parse_search_filter("win:code"), (SearchFilter::Windows, "code"));
        assert_eq!(parse_search_filter("C:\\Windows"), (SearchFilter::All, "C:\\Windows"));

        let now = 1_700_000_000u64;
        let mut idx = RamIndex::new();
        idx.hydrate(
            vec![
                make_row(1, r"C:\Work\Notes.txt", "Notes.txt", ItemKind::File, 0.0, 0),
                make_row(2, r"C:\Work\Notes", "Notes", ItemKind::Folder, 0.0, 0),
                make_row(3, r"C:\Apps\Notepad.exe", "Notepad", ItemKind::DesktopApp, 0.0, 0),
            ],
            Vec::new(),
        );

        let apps = idx.search("app:note", 8, now);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].kind, ItemKind::DesktopApp);

        let files = idx.search("file:note", 8, now);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].kind, ItemKind::File);

        let dirs = idx.search("dir:note", 8, now);
        assert_eq!(dirs.len(), 1);
        assert_eq!(dirs[0].kind, ItemKind::Folder);

        // Empty query after dir: lists indexed folders
        let all_dirs = idx.search("dir:", 8, now);
        assert_eq!(all_dirs.len(), 1);
        assert_eq!(all_dirs[0].kind, ItemKind::Folder);

        assert_eq!(parse_search_filter("bm: rust"), (SearchFilter::Bookmarks, "rust"));
    }

    #[test]
    fn transliteration_parent_folder_ext_filter_and_frecency_reset() {
        let now = 1_700_000_000u64;
        let mut idx = RamIndex::new();
        idx.hydrate(
            vec![
                make_row(1, r"C:\Apps\Telegram.exe", "Telegram", ItemKind::DesktopApp, 0.0, 0),
                make_row(2, r"C:\Apps\Discord.exe", "Discord", ItemKind::DesktopApp, 0.0, 0),
                make_row(3, r"C:\Apps\Chrome.exe", "Google Chrome", ItemKind::DesktopApp, 0.0, 0),
                make_row(4, r"C:\Projects\Easilith\config.toml", "config.toml", ItemKind::File, 0.0, 0),
                make_row(5, r"C:\Projects\OtherApp\config.toml", "config.toml", ItemKind::File, 50.0, now),
                make_row(6, r"C:\Docs\report.pdf", "report.pdf", ItemKind::File, 0.0, 0),
            ],
            Vec::new(),
        );

        // Phonetic RU -> EN transliteration
        let tg = idx.search("телеграм", 5, now);
        assert_eq!(tg.first().map(|r| r.name_orig.as_str()), Some("Telegram"));

        let dc = idx.search("дискорд", 5, now);
        assert_eq!(dc.first().map(|r| r.name_orig.as_str()), Some("Discord"));

        let ch = idx.search("хром", 5, now);
        assert_eq!(ch.first().map(|r| r.name_orig.as_str()), Some("Google Chrome"));

        // Multi-token parent directory disambiguation
        let cfg = idx.search("easilith config", 5, now);
        assert_eq!(cfg.len(), 1);
        assert!(cfg[0].path_orig.contains("Easilith"));

        let slash_cfg = idx.search("easilith/config", 5, now);
        assert_eq!(slash_cfg.len(), 1);
        assert!(slash_cfg[0].path_orig.contains("Easilith"));

        // Extension filter (*.pdf / ext:toml)
        let pdfs = idx.search("*.pdf", 5, now);
        assert_eq!(pdfs.len(), 1);
        assert_eq!(pdfs[0].name_orig, "report.pdf");

        let tomls = idx.search("ext:toml easilith", 5, now);
        assert_eq!(tomls.len(), 1);
        assert!(tomls[0].path_orig.contains("Easilith"));

        // Frecency reset
        assert!(idx.reset_frecency_in_ram(r"c:\projects\otherapp\config.toml"));
        assert!(!idx.reset_frecency_in_ram(r"c:\nonexistent.txt"));
    }
}

