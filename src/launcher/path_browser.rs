use super::index::{
    fold_lower, fuzzy_score, normalize_path_key, swap_ru_en_layout, ItemKind, ResultSection,
    SearchResult,
};
use std::fs;
use std::path::Path;

/// Upper bound on directory entries inspected in a single interactive path-browse step
/// so massive folders (`System32`, `node_modules`) never stall the UI thread.
const MAX_BROWSE_SCAN_ENTRIES: usize = 400;

/// Returns `true` if `raw_query` looks like a direct filesystem path (`C:\...`, `~\...`,
/// `%APPDATA%\...`, or `\\server\...`) suitable for live interactive directory browsing.
pub fn is_path_query(raw_query: &str) -> bool {
    let trimmed = raw_query.trim();
    if trimmed.is_empty() || trimmed.len() > 260 {
        return false;
    }
    let bytes = trimmed.as_bytes();
    // Drive letter path: `C:\...` or `C:/...`
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    // Home shorthand: `~`, `~\...`, `~/...`
    if trimmed == "~" || trimmed.starts_with("~\\") || trimmed.starts_with("~/") {
        return true;
    }
    // Environment variable prefix: `%APPDATA%`, `%TEMP%\...`, etc.
    if let Some(rest) = trimmed.strip_prefix('%') {
        if let Some(end_pct) = rest.find('%') {
            let var = &rest[..end_pct];
            let after = &rest[end_pct + 1..];
            if !var.is_empty()
                && var.len() <= 40
                && var
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'(' || b == b')')
                && (after.is_empty() || after.starts_with('\\') || after.starts_with('/'))
            {
                return true;
            }
        }
    }
    // UNC path: `\\server\share` (require at least 3 chars so `\\` alone doesn't stall network)
    if trimmed.starts_with("\\\\") && trimmed.len() >= 4 {
        return true;
    }
    false
}

/// Expands leading `~` or `%VAR%` and normalizes `/` to `\` without touching the filesystem.
pub fn expand_path_query(raw_query: &str) -> Option<String> {
    let trimmed = raw_query.trim();
    if !is_path_query(trimmed) {
        return None;
    }

    let expanded = if trimmed == "~" || trimmed.starts_with("~\\") || trimmed.starts_with("~/") {
        let home = std::env::var("USERPROFILE")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var("HOME").ok().filter(|v| !v.is_empty()))?;
        let home_clean = home.trim_end_matches(['\\', '/']);
        if trimmed == "~" {
            format!("{}\\", home_clean)
        } else {
            let tail = &trimmed[1..];
            format!("{}{}", home_clean, tail)
        }
    } else if let Some(rest) = trimmed.strip_prefix('%') {
        let end_pct = rest.find('%')?;
        let var_name = &rest[..end_pct];
        let after = &rest[end_pct + 1..];
        let val = resolve_env_var(var_name)?;
        let val_clean = val.trim_end_matches(['\\', '/']);
        if after.is_empty() {
            format!("{}\\", val_clean)
        } else {
            format!("{}{}", val_clean, after)
        }
    } else {
        trimmed.to_string()
    };

    Some(expanded.replace('/', "\\"))
}

fn resolve_env_var(name: &str) -> Option<String> {
    if let Ok(val) = std::env::var(name) {
        if !val.is_empty() {
            return Some(val);
        }
    }
    // Convenience pseudo-vars (`%DESKTOP%`, `%DOWNLOADS%`, `%DOCUMENTS%`).
    let upper = name.to_ascii_uppercase();
    let home = std::env::var("USERPROFILE")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var("HOME").ok().filter(|v| !v.is_empty()))?;
    let home_clean = home.trim_end_matches(['\\', '/']);
    match upper.as_str() {
        "DESKTOP" => Some(format!("{}\\Desktop", home_clean)),
        "DOWNLOADS" => Some(format!("{}\\Downloads", home_clean)),
        "DOCUMENTS" => Some(format!("{}\\Documents", home_clean)),
        _ => None,
    }
}

/// Computes the parent directory query when the user presses `Backspace` at the end of a path
/// ending with `\` or `/` (e.g. `C:\Users\Max\Downloads\` -> `C:\Users\Max\`).
/// Returns `None` if already at a root (e.g. `C:\` or `~\`) so normal character deletion occurs.
pub fn parent_path_for_backspace(raw_query: &str) -> Option<String> {
    if !is_path_query(raw_query) {
        return None;
    }
    let trimmed = raw_query.trim_end();
    if !(trimmed.ends_with('\\') || trimmed.ends_with('/')) {
        return None;
    }
    let without_trailing = &trimmed[..trimmed.len() - 1];
    // At root (`C:` or `~` or `%VAR%`): let normal Backspace edit characters.
    if without_trailing.len() <= 2
        || without_trailing == "~"
        || (without_trailing.starts_with('%') && without_trailing.ends_with('%'))
    {
        return None;
    }
    let sep_pos = without_trailing.rfind(['\\', '/'])?;
    let parent = &without_trailing[..=sep_pos];
    if parent == trimmed {
        return None;
    }
    Some(parent.to_string())
}

/// Formats a folder path for `Tab` completion into path-browsing mode (`path\`).
pub fn folder_to_browse_query(folder_path: &str) -> String {
    let clean = folder_path.trim().replace('/', "\\");
    if clean.ends_with('\\') {
        clean
    } else {
        format!("{}\\", clean)
    }
}

/// On-demand, read-only directory listing for interactive path navigation.
/// Performs zero SQLite writes, zero RAM index mutations, and caps scanned entries at 400.
pub fn browse_path(raw_query: &str, max_results: usize) -> Option<Vec<SearchResult>> {
    let expanded = expand_path_query(raw_query)?;
    let max_out = max_results.clamp(1, 12);

    let (dir_str, leaf_filter) = if expanded.ends_with('\\') {
        (expanded.as_str(), "")
    } else if let Some(sep_idx) = expanded.rfind('\\') {
        (&expanded[..=sep_idx], expanded[sep_idx + 1..].trim())
    } else {
        return None;
    };

    let dir_path = Path::new(dir_str);
    let read_dir = match fs::read_dir(dir_path) {
        Ok(rd) => rd,
        Err(_) => return Some(Vec::new()),
    };

    struct RawEntry {
        path_orig: String,
        name_orig: String,
        name_fold: String,
        is_dir: bool,
        size_bytes: Option<u64>,
    }

    let mut entries: Vec<RawEntry> = Vec::with_capacity(64);
    for entry_res in read_dir.take(MAX_BROWSE_SCAN_ENTRIES) {
        let Ok(entry) = entry_res else {
            continue;
        };
        let os_name = entry.file_name();
        let name_orig = os_name.to_string_lossy().to_string();
        if name_orig.is_empty() || name_orig == "." || name_orig == ".." {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let is_dir = ft.is_dir();
        let size_bytes = if !is_dir {
            entry.metadata().ok().map(|m| m.len())
        } else {
            None
        };
        let full_path = if dir_str.ends_with('\\') {
            format!("{}{}", dir_str, name_orig)
        } else {
            format!("{}\\{}", dir_str, name_orig)
        };
        let name_fold = fold_lower(&name_orig);
        entries.push(RawEntry {
            path_orig: full_path,
            name_orig,
            name_fold,
            is_dir,
            size_bytes,
        });
    }

    let mut results: Vec<SearchResult> = Vec::with_capacity(max_out);

    if leaf_filter.is_empty() {
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name_fold.cmp(&b.name_fold))
        });

        for (i, e) in entries.into_iter().take(max_out).enumerate() {
            let kind = if e.is_dir {
                ItemKind::Folder
            } else {
                ItemKind::File
            };
            let subtitle = if e.is_dir {
                "Папка · Tab — открыть внутри · Enter — в Проводнике".to_string()
            } else if let Some(sz) = e.size_bytes {
                format!("Файл · {}", format_file_size(sz))
            } else {
                "Файл".to_string()
            };
            results.push(SearchResult {
                path_key: normalize_path_key(&e.path_orig),
                path_orig: e.path_orig,
                name_orig: e.name_orig,
                subtitle,
                kind,
                section: ResultSection::PathBrowse,
                match_positions: Vec::new(),
                score: 5_000 - (i as i32),
                color_swatch: None,
                window_hwnd: 0,
            });
        }

        // Empty folder: offer direct "Open this directory" action so Enter still works cleanly.
        if results.is_empty() {
            let clean_dir = dir_str.trim_end_matches('\\');
            let display_dir = if clean_dir.len() == 2 && clean_dir.ends_with(':') {
                dir_str
            } else {
                clean_dir
            };
            results.push(SearchResult {
                path_key: normalize_path_key(display_dir),
                path_orig: display_dir.to_string(),
                name_orig: format!("Открыть {}", display_dir),
                subtitle: "Пустая папка · Enter — открыть в Проводнике".to_string(),
                kind: ItemKind::Folder,
                section: ResultSection::PathBrowse,
                match_positions: Vec::new(),
                score: 5_000,
                color_swatch: None,
                window_hwnd: 0,
            });
        }

        return Some(results);
    }

    // Filtered path browsing with fuzzy + RU/EN layout fallback.
    let q_fold = fold_lower(leaf_filter);
    let q_chars: Vec<char> = q_fold.chars().collect();
    let q_swapped: Option<Vec<char>> = swap_ru_en_layout(&q_fold).map(|s| s.chars().collect());

    let mut name_buf: Vec<char> = Vec::with_capacity(64);
    let mut pos_a: Vec<u16> = Vec::with_capacity(32);
    let mut pos_b: Vec<u16> = Vec::with_capacity(32);
    let mut scored: Vec<(i32, RawEntry, Vec<u16>)> = Vec::new();

    for e in entries {
        name_buf.clear();
        name_buf.extend(e.name_fold.chars());
        let mut best: Option<(i32, bool)> = None;
        if name_buf.len() >= q_chars.len() {
            pos_a.clear();
            if let Some(sc) = fuzzy_score(&q_chars, &name_buf, &e.name_orig, &mut pos_a) {
                best = Some((sc, false));
            }
        }
        if let Some(ref sw) = q_swapped {
            if name_buf.len() >= sw.len() {
                pos_b.clear();
                if let Some(sc) = fuzzy_score(sw, &name_buf, &e.name_orig, &mut pos_b) {
                    let adj = sc - 15;
                    if best.map(|(cur, _)| adj > cur).unwrap_or(true) {
                        best = Some((adj, true));
                    }
                }
            }
        }
        if let Some((sc, used_sw)) = best {
            let dir_bonus = if e.is_dir { 60 } else { 0 };
            let pos = if used_sw { pos_b.clone() } else { pos_a.clone() };
            scored.push((sc + dir_bonus, e, pos));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name_fold.cmp(&b.1.name_fold)));
    for (score, e, match_positions) in scored.into_iter().take(max_out) {
        let kind = if e.is_dir {
            ItemKind::Folder
        } else {
            ItemKind::File
        };
        let subtitle = if e.is_dir {
            "Папка · Tab — открыть внутри · Enter — в Проводнике".to_string()
        } else if let Some(sz) = e.size_bytes {
            format!("Файл · {}", format_file_size(sz))
        } else {
            "Файл".to_string()
        };
        results.push(SearchResult {
            path_key: normalize_path_key(&e.path_orig),
            path_orig: e.path_orig,
            name_orig: e.name_orig,
            subtitle,
            kind,
            section: ResultSection::PathBrowse,
            match_positions,
            score,
            color_swatch: None,
            window_hwnd: 0,
        });
    }

    Some(results)
}

fn format_file_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    if bytes >= GB {
        format!("{:.1} ГБ", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} МБ", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} КБ", bytes as f64 / KB as f64)
    } else {
        format!("{} Б", bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_path_queries_and_parent_navigation() {
        assert!(is_path_query(r"C:\Users"));
        assert!(is_path_query("D:/Games"));
        assert!(is_path_query("~"));
        assert!(is_path_query(r"~\Downloads"));
        assert!(is_path_query("%APPDATA%"));
        assert!(is_path_query(r"%TEMP%\logs"));
        assert!(!is_path_query("config.toml"));
        assert!(!is_path_query("app:chrome"));
        assert!(!is_path_query("https://example.com"));

        assert_eq!(
            parent_path_for_backspace(r"C:\Users\Max\Downloads\").as_deref(),
            Some(r"C:\Users\Max\")
        );
        assert_eq!(
            parent_path_for_backspace(r"C:\Users\").as_deref(),
            Some(r"C:\")
        );
        assert_eq!(parent_path_for_backspace(r"C:\"), None);
        assert_eq!(parent_path_for_backspace(r"~\"), None);
        assert_eq!(
            parent_path_for_backspace(r"~\Downloads\").as_deref(),
            Some(r"~\")
        );
    }
}
