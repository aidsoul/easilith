use super::index::{fold_lower, fuzzy_score, swap_ru_en_layout, ItemKind, ResultSection, SearchResult};

pub struct SystemCommandDef {
    pub id: &'static str,
    pub keyword: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub aliases: &'static [&'static str],
}

pub const SYSTEM_COMMANDS: &[SystemCommandDef] = &[
    SystemCommandDef {
        id: "lock",
        keyword: "lock",
        title: "Заблокировать экран",
        description: "Заблокировать текущий сеанс Windows",
        aliases: &["lock", "блокировка", "заблокировать", "экран"],
    },
    SystemCommandDef {
        id: "sleep",
        keyword: "sleep",
        title: "Спящий режим",
        description: "Перевести компьютер в режим сна",
        aliases: &["sleep", "suspend", "сон", "спящий"],
    },
    SystemCommandDef {
        id: "settings",
        keyword: "settings",
        title: "Настройки Easilith",
        description: "Открыть окно параметров Easilith",
        aliases: &["settings", "config", "настройки", "параметры", "easilith"],
    },
    SystemCommandDef {
        id: "shot",
        keyword: "shot",
        title: "Скриншот области",
        description: "Выделить область экрана для снимка",
        aliases: &["shot", "screenshot", "region", "скрин", "скриншот", "снимок"],
    },
    SystemCommandDef {
        id: "shot_screen",
        keyword: "shot screen",
        title: "Скриншот экрана",
        description: "Сделать снимок всего текущего экрана",
        aliases: &["shot screen", "fullscreen", "весь экран", "скрин экрана"],
    },
    SystemCommandDef {
        id: "restart_explorer",
        keyword: "restart explorer",
        title: "Перезапустить Проводник",
        description: "Перезапустить explorer.exe и панель задач",
        aliases: &["restart explorer", "explorer", "проводник", "рестарт"],
    },
    SystemCommandDef {
        id: "empty_bin",
        keyword: "empty bin",
        title: "Очистить корзину",
        description: "Очистить корзину Windows (с подтверждением)",
        aliases: &["empty bin", "recycle", "bin", "trash", "корзина", "очистить корзину"],
    },
];

/// Matches `>` prefixed system commands (with fuzzy + RU/EN layout fallback).
/// Returns `Some(results)` whenever `raw_query` starts with `>`, or `None` otherwise.
pub fn match_system_commands(raw_query: &str, max_results: usize) -> Option<Vec<SearchResult>> {
    let trimmed = raw_query.trim();
    let rest = trimmed.strip_prefix('>')?.trim();
    let max_out = max_results.clamp(1, 12);

    if rest.is_empty() {
        return Some(
            SYSTEM_COMMANDS
                .iter()
                .take(max_out)
                .enumerate()
                .map(|(i, cmd)| SearchResult {
                    path_key: format!("cmd::{}", cmd.id),
                    path_orig: cmd.id.to_string(),
                    name_orig: cmd.title.to_string(),
                    subtitle: format!("> {}  ·  {}", cmd.keyword, cmd.description),
                    kind: ItemKind::Command,
                    section: ResultSection::None,
                    match_positions: Vec::new(),
                    score: 10_000 - (i as i32) * 10,
                    color_swatch: None,
                    window_hwnd: 0,
                })
                .collect(),
        );
    }

    let q_fold = fold_lower(rest);
    let q_chars: Vec<char> = q_fold.chars().collect();
    let q_swapped: Option<Vec<char>> = swap_ru_en_layout(&q_fold).map(|s| s.chars().collect());

    let mut scored: Vec<(i32, Vec<u16>, &SystemCommandDef)> = Vec::new();
    let mut name_buf: Vec<char> = Vec::with_capacity(64);
    let mut pos_buf: Vec<u16> = Vec::with_capacity(32);

    for cmd in SYSTEM_COMMANDS {
        let mut best_score: Option<i32> = None;
        let mut best_title_pos: Vec<u16> = Vec::new();

        // 1. Score against visible title (captures highlight positions for UI).
        let title_fold = fold_lower(cmd.title);
        name_buf.clear();
        name_buf.extend(title_fold.chars());
        pos_buf.clear();
        if let Some(sc) = fuzzy_score(&q_chars, &name_buf, cmd.title, &mut pos_buf) {
            best_score = Some(sc);
            best_title_pos = pos_buf.clone();
        }
        if let Some(ref sw) = q_swapped {
            pos_buf.clear();
            if let Some(sc) = fuzzy_score(sw, &name_buf, cmd.title, &mut pos_buf) {
                let adj = sc - 15;
                if best_score.map(|cur| adj > cur).unwrap_or(true) {
                    best_score = Some(adj);
                    best_title_pos = pos_buf.clone();
                }
            }
        }

        // 2. Score against command keyword and aliases (boosted slightly so `> lock` ranks first).
        for alias in cmd.aliases {
            let alias_fold = fold_lower(alias);
            name_buf.clear();
            name_buf.extend(alias_fold.chars());
            pos_buf.clear();
            if let Some(sc) = fuzzy_score(&q_chars, &name_buf, alias, &mut pos_buf) {
                let boosted = sc + 80;
                if best_score.map(|cur| boosted > cur).unwrap_or(true) {
                    best_score = Some(boosted);
                }
            }
            if let Some(ref sw) = q_swapped {
                pos_buf.clear();
                if let Some(sc) = fuzzy_score(sw, &name_buf, alias, &mut pos_buf) {
                    let boosted = sc + 65;
                    if best_score.map(|cur| boosted > cur).unwrap_or(true) {
                        best_score = Some(boosted);
                    }
                }
            }
        }

        if let Some(sc) = best_score {
            scored.push((sc, best_title_pos, cmd));
        }
    }

    scored.sort_unstable_by(|a, b| b.0.cmp(&a.0));

    Some(
        scored
            .into_iter()
            .take(max_out)
            .map(|(sc, pos, cmd)| SearchResult {
                path_key: format!("cmd::{}", cmd.id),
                path_orig: cmd.id.to_string(),
                name_orig: cmd.title.to_string(),
                subtitle: format!("> {}  ·  {}", cmd.keyword, cmd.description),
                kind: ItemKind::Command,
                section: ResultSection::None,
                match_positions: pos,
                score: 9_000 + sc,
                color_swatch: None,
                window_hwnd: 0,
            })
            .collect(),
    )
}

/// Detects safe `http://` / `https://` URLs or unambiguous bare domains (`github.com`, `localhost:3000`)
/// without hijacking local file names like `main.rs`, `config.toml`, or `notes.txt`.
pub fn detect_url_result(raw_query: &str) -> Option<SearchResult> {
    let url = normalize_safe_url(raw_query)?;
    Some(SearchResult {
        path_key: format!("url::{}", url.to_ascii_lowercase()),
        path_orig: url.clone(),
        name_orig: url,
        subtitle: "Открыть ссылку в браузере по умолчанию".into(),
        kind: ItemKind::Url,
        section: ResultSection::None,
        match_positions: Vec::new(),
        score: 9_800,
        color_swatch: None,
        window_hwnd: 0,
    })
}

pub fn normalize_safe_url(raw_query: &str) -> Option<String> {
    let trimmed = raw_query.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        || trimmed.contains('\\')
    {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();

    // 1. Explicit http:// or https:// scheme (strict allowlist; never allow file://, javascript:, etc.).
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let scheme_len = if lower.starts_with("https://") { 8 } else { 7 };
        let after = &trimmed[scheme_len..];
        let host_port = after.split(['/', '?', '#']).next().unwrap_or("");
        if is_valid_host_port(host_port, true) {
            return Some(trimmed.to_string());
        }
        return None;
    }

    // Reject any other explicit URI scheme or drive path (e.g. `c:`, `app:`, `mailto:`, `file:`).
    if let Some(colon_idx) = trimmed.find(':') {
        let before_colon = &trimmed[..colon_idx];
        let after_colon = &trimmed[colon_idx + 1..];
        // Allow `localhost:3000` or `example.com:8080/...` only if after `:` starts with a valid port.
        let port_str = after_colon.split(['/', '?', '#']).next().unwrap_or("");
        let is_port = !port_str.is_empty()
            && port_str.len() <= 5
            && port_str.bytes().all(|b| b.is_ascii_digit())
            && port_str.parse::<u16>().is_ok();
        if !is_port || before_colon.is_empty() {
            return None;
        }
    }

    // 2. Localhost (`localhost:3000`, `localhost/api`).
    if lower == "localhost"
        || lower.starts_with("localhost:")
        || lower.starts_with("localhost/")
    {
        return Some(format!("http://{}", trimmed));
    }

    // 3. Explicit `www.` domain (`www.example.com`).
    if lower.starts_with("www.") {
        let host_port = trimmed.split(['/', '?', '#']).next().unwrap_or("");
        if is_valid_host_port(host_port, false) {
            return Some(format!("https://{}", trimmed));
        }
        return None;
    }

    // 4. Bare domain with a recognized web TLD (`github.com`, `ya.ru`, `docs.python.org/3/`).
    let host_port = trimmed.split(['/', '?', '#']).next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("");
    if !is_valid_host_port(host_port, false) {
        return None;
    }
    let tld = host.rsplit('.').next()?.to_ascii_lowercase();
    if is_known_web_tld(&tld) {
        return Some(format!("https://{}", trimmed));
    }

    None
}

fn is_valid_host_port(host_port: &str, allow_single_label: bool) -> bool {
    if host_port.is_empty() {
        return false;
    }
    let (host, port_opt) = match host_port.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host_port, None),
    };
    if let Some(port) = port_opt {
        if port.is_empty() || port.len() > 5 || port.parse::<u16>().is_err() {
            return false;
        }
    }
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if !allow_single_label && labels.len() < 2 {
        return false;
    }
    labels.iter().all(|lbl| {
        !lbl.is_empty()
            && !lbl.starts_with('-')
            && !lbl.ends_with('-')
            && lbl
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn is_known_web_tld(tld: &str) -> bool {
    matches!(
        tld,
        "com"
            | "org"
            | "net"
            | "io"
            | "dev"
            | "app"
            | "ai"
            | "gg"
            | "ru"
            | "su"
            | "uk"
            | "de"
            | "fr"
            | "jp"
            | "cn"
            | "eu"
            | "ua"
            | "by"
            | "kz"
            | "me"
            | "co"
            | "tv"
            | "cc"
            | "info"
            | "biz"
            | "edu"
            | "gov"
            | "xyz"
            | "site"
            | "online"
            | "store"
            | "tech"
            | "cloud"
            | "pro"
            | "page"
            | "news"
            | "wiki"
    )
}

// ============================================================================
// Win32 System Command Execution (Zero Background Overhead)
// ============================================================================

#[cfg(windows)]
pub fn execute_system_command(cmd_id: &str) -> Result<(), &'static str> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::SHEmptyRecycleBinW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    #[link(name = "user32")]
    extern "system" {
        fn LockWorkStation() -> i32;
    }

    #[link(name = "powrprof")]
    extern "system" {
        fn SetSuspendState(hibernate: u8, force_critical: u8, disable_wake_event: u8) -> u8;
    }

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    match cmd_id {
        "lock" => {
            let ok = unsafe { LockWorkStation() != 0 };
            if ok {
                Ok(())
            } else {
                Err("Не удалось заблокировать сеанс")
            }
        }
        "sleep" => {
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(80));
                unsafe {
                    let _ = SetSuspendState(0, 0, 0);
                }
            });
            Ok(())
        }
        "settings" => {
            unsafe {
                if let Ok(existing) = FindWindowW(w!("EasilithSettingsWindow"), PCWSTR::null()) {
                    if !existing.0.is_null() {
                        if IsIconic(existing).as_bool() {
                            let _ = ShowWindow(existing, SW_RESTORE);
                        }
                        let _ = SetForegroundWindow(existing);
                        return Ok(());
                    }
                }
            }
            let exe = std::env::current_exe().map_err(|_| "Не удалось найти easilith.exe")?;
            let mut cmd = Command::new(exe);
            cmd.arg("--settings");
            if crate::diag_log::is_file_logging_enabled() {
                cmd.arg("--log");
            }
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            cmd.spawn()
                .map(|_| ())
                .map_err(|_| "Не удалось открыть настройки")
        }
        "shot" | "shot_screen" => {
            let arg = if cmd_id == "shot_screen" {
                "--shot-screen"
            } else {
                "--shot-region"
            };
            let exe = std::env::current_exe().map_err(|_| "Не удалось найти easilith.exe")?;
            let log = crate::diag_log::is_file_logging_enabled();
            // Short delay ensures DWM hides the launcher overlay before DXGI/WGC captures the desktop.
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(120));
                let mut cmd = Command::new(exe);
                cmd.arg(arg);
                if log {
                    cmd.arg("--log");
                }
                cmd.stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let _ = cmd.spawn();
            });
            Ok(())
        }
        "restart_explorer" => {
            std::thread::spawn(|| {
                let _ = Command::new("taskkill.exe")
                    .args(["/f", "/im", "explorer.exe"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                std::thread::sleep(std::time::Duration::from_millis(250));
                let _ = Command::new("explorer.exe")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            });
            Ok(())
        }
        "empty_bin" => {
            // Run on an ephemeral STA thread with flags=0 so Windows displays its native confirmation dialog.
            std::thread::spawn(|| {
                let _com = super::crawler::ComStaGuard::init();
                unsafe {
                    let _ = SHEmptyRecycleBinW(HWND::default(), PCWSTR::null(), 0);
                }
            });
            Ok(())
        }
        _ => Err("Неизвестная системная команда"),
    }
}

#[cfg(not(windows))]
pub fn execute_system_command(_cmd_id: &str) -> Result<(), &'static str> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_system_commands_and_ru_en_layout() {
        let all = match_system_commands(">", 10).unwrap();
        assert_eq!(all.len(), SYSTEM_COMMANDS.len());

        let lock = match_system_commands("> lock", 10).unwrap();
        assert_eq!(lock[0].path_orig, "lock");

        // Russian layout typed instead of "lock" -> "дщсл"
        let lock_ru = match_system_commands("> дщсл", 10).unwrap();
        assert_eq!(lock_ru[0].path_orig, "lock");

        let bin = match_system_commands("> корзина", 10).unwrap();
        assert_eq!(bin[0].path_orig, "empty_bin");

        assert!(match_system_commands("lock", 10).is_none());
    }

    #[test]
    fn detects_safe_urls_and_rejects_local_files_or_unsafe_schemes() {
        assert_eq!(
            normalize_safe_url("https://github.com/rust-lang").as_deref(),
            Some("https://github.com/rust-lang")
        );
        assert_eq!(
            normalize_safe_url("github.com").as_deref(),
            Some("https://github.com")
        );
        assert_eq!(
            normalize_safe_url("localhost:3000/test").as_deref(),
            Some("http://localhost:3000/test")
        );
        assert_eq!(
            normalize_safe_url("www.example.org").as_deref(),
            Some("https://www.example.org")
        );

        // Must NOT trigger on local files, filters, or dangerous schemes
        assert_eq!(normalize_safe_url("main.rs"), None);
        assert_eq!(normalize_safe_url("config.toml"), None);
        assert_eq!(normalize_safe_url("notes.txt"), None);
        assert_eq!(normalize_safe_url("app:chrome"), None);
        assert_eq!(normalize_safe_url("file:///C:/Windows"), None);
        assert_eq!(normalize_safe_url("javascript:alert(1)"), None);
        assert_eq!(normalize_safe_url(r"C:\Windows\notepad.exe"), None);
    }
}
