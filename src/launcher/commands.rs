use super::index::{fold_lower, fuzzy_score, swap_ru_en_layout, ItemKind, ResultSection, SearchResult};
use crate::config::{LauncherAlias, LauncherAliasKind};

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
    SystemCommandDef {
        id: "mute",
        keyword: "mute",
        title: "Звук: вкл / выкл",
        description: "Переключить системное отключение звука",
        aliases: &["mute", "unmute", "audio", "sound", "звук", "без звука", "выключить звук"],
    },
    SystemCommandDef {
        id: "reload_config",
        keyword: "reload config",
        title: "Перезагрузить config.toml",
        description: "Перечитать конфигурацию без перезапуска демона",
        aliases: &["reload config", "reload", "reconfig", "перезагрузить", "конфиг"],
    },
    SystemCommandDef {
        id: "flush_dns",
        keyword: "flush dns",
        title: "Очистить кэш DNS",
        description: "Выполнить ipconfig /flushdns",
        aliases: &["flush dns", "dns", "ipconfig", "днс", "сброс dns", "кэш dns"],
    },
    SystemCommandDef {
        id: "copy_ip",
        keyword: "copy ip",
        title: "Скопировать локальный IP",
        description: "Скопировать основной IPv4-адрес в буфер обмена",
        aliases: &["copy ip", "ip", "ipv4", "local ip", "айпи", "адрес"],
    },
    SystemCommandDef {
        id: "color_picker",
        keyword: "color picker",
        title: "Пипетка (цвет экрана)",
        description: "Выбрать цвет пикселя и скопировать HEX / RGB",
        aliases: &["color picker", "picker", "color", "eyedropper", "пипетка", "цвет"],
    },
];

const CRITICAL_SYSTEM_PROCESSES: &[&str] = &[
    "system",
    "idle",
    "smss",
    "csrss",
    "wininit",
    "winlogon",
    "services",
    "lsass",
    "lsm",
    "dwm",
    "fontdrvhost",
    "svchost",
    "sihost",
    "audiodg",
    "easilith",
];

/// Returns `true` if `raw` matches any protected critical Windows or Easilith process name.
pub(crate) fn is_critical_process_name(raw: &str) -> bool {
    let trimmed = raw.trim();
    let base = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed);
    let without_ext = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .unwrap_or(base);
    let lower = without_ext.to_ascii_lowercase();
    CRITICAL_SYSTEM_PROCESSES.iter().any(|&p| p == lower)
}

pub(crate) fn validate_kill_target(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Укажите имя процесса");
    }
    let without_ext = trimmed
        .strip_suffix(".exe")
        .or_else(|| trimmed.strip_suffix(".EXE"))
        .unwrap_or(trimmed);
    if without_ext.is_empty() || without_ext.len() > 64 {
        return Err("Недопустимая длина имени процесса");
    }
    if !without_ext
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err("Имя процесса содержит недопустимые символы");
    }
    if is_critical_process_name(without_ext) {
        return Err("Системный процесс защищён от завершения");
    }
    Ok(format!("{}.exe", without_ext))
}

/// Splits a command alias value into `(executable, optional_args)` without invoking `cmd.exe`.
pub(crate) fn split_alias_command(raw: &str) -> (&str, Option<&str>) {
    let trimmed = raw.trim();
    if let Some(after_quote) = trimmed.strip_prefix('"') {
        if let Some(end_quote) = after_quote.find('"') {
            let exe = &after_quote[..end_quote];
            let rest = after_quote[end_quote + 1..].trim();
            return (exe, if rest.is_empty() { None } else { Some(rest) });
        }
        return (after_quote.trim(), None);
    }
    match trimmed.split_once(char::is_whitespace) {
        Some((exe, rest)) => {
            let rest = rest.trim();
            (exe, if rest.is_empty() { None } else { Some(rest) })
        }
        None => (trimmed, None),
    }
}

/// Matches user-configured `[[launcher_aliases]]` (URLs, paths, commands, and text snippets).
/// Exact alias matches receive top priority so short triggers like `gh` or `mail` appear first.
pub fn match_launcher_aliases(
    raw_query: &str,
    aliases: &[LauncherAlias],
    max_results: usize,
) -> Vec<SearchResult> {
    if aliases.is_empty() {
        return Vec::new();
    }
    let trimmed = raw_query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let q_fold = fold_lower(trimmed);
    let q_swapped = swap_ru_en_layout(&q_fold);
    let q_chars: Vec<char> = q_fold.chars().collect();
    let q_swap_chars: Option<Vec<char>> = q_swapped.as_deref().map(|s| s.chars().collect());

    let mut scored: Vec<SearchResult> = Vec::new();
    let mut name_chars: Vec<char> = Vec::with_capacity(32);
    let mut desc_chars: Vec<char> = Vec::with_capacity(64);
    let mut pos_buf: Vec<u16> = Vec::with_capacity(16);

    for alias in aliases {
        let name_fold = fold_lower(&alias.name);
        let desc_fold = fold_lower(&alias.description);
        let mut best_score = i32::MIN;
        let mut best_pos = Vec::new();

        // 1. Exact alias match jumps straight to top.
        if name_fold == q_fold || q_swapped.as_deref() == Some(name_fold.as_str()) {
            best_score = 9_900;
            best_pos = (0..alias.name.chars().count().min(u16::MAX as usize))
                .map(|i| i as u16)
                .collect();
        } else if name_fold.starts_with(&q_fold)
            || q_swapped
                .as_deref()
                .is_some_and(|sw| name_fold.starts_with(sw))
        {
            let q_len = q_chars.len();
            best_score = 9_200 - (name_fold.chars().count().saturating_sub(q_len) as i32) * 10;
            best_pos = (0..q_len.min(u16::MAX as usize)).map(|i| i as u16).collect();
        } else {
            name_chars.clear();
            name_chars.extend(name_fold.chars());
            pos_buf.clear();
            if let Some(s) = fuzzy_score(&q_chars, &name_chars, &alias.name, &mut pos_buf) {
                best_score = s + 600;
                best_pos = pos_buf.clone();
            }
            if let Some(ref sw) = q_swap_chars {
                pos_buf.clear();
                if let Some(s) = fuzzy_score(sw, &name_chars, &alias.name, &mut pos_buf) {
                    if s + 550 > best_score {
                        best_score = s + 550;
                        best_pos = pos_buf.clone();
                    }
                }
            }
            if !desc_fold.is_empty() {
                desc_chars.clear();
                desc_chars.extend(desc_fold.chars());
                pos_buf.clear();
                if let Some(s) = fuzzy_score(&q_chars, &desc_chars, &alias.description, &mut pos_buf)
                {
                    let ds = s + 250;
                    if ds > best_score {
                        best_score = ds;
                        best_pos.clear();
                    }
                }
            }
        }

        if best_score <= i32::MIN + 1 {
            continue;
        }

        let resolved = alias.resolved_kind();
        let (kind, path_orig, subtitle) = match resolved {
            LauncherAliasKind::Url => {
                let Some(safe_url) = normalize_safe_url(&alias.value) else {
                    continue;
                };
                let sub = if alias.description.is_empty() {
                    format!("Алиас · {}", safe_url)
                } else {
                    format!("{} · {}", alias.description, safe_url)
                };
                (ItemKind::Url, safe_url, sub)
            }
            LauncherAliasKind::Path => {
                let sub = if alias.description.is_empty() {
                    format!("Путь · {}", alias.value)
                } else {
                    format!("{} · {}", alias.description, alias.value)
                };
                let k = if alias.value.ends_with('\\') || alias.value.ends_with('/') {
                    ItemKind::Folder
                } else {
                    ItemKind::File
                };
                (k, alias.value.clone(), sub)
            }
            LauncherAliasKind::Command => {
                if let Some(rest) = alias.value.strip_prefix('>') {
                    if rest.trim().is_empty() {
                        continue;
                    }
                    let matched = match_system_commands(&alias.value, 1);
                    if let Some(cmd_res) = matched.and_then(|mut v| if v.is_empty() { None } else { Some(v.remove(0)) }) {
                        let sub = if alias.description.is_empty() {
                            format!("Команда · {}", cmd_res.title_or_desc_fallback())
                        } else {
                            alias.description.clone()
                        };
                        (ItemKind::Command, cmd_res.path_orig, sub)
                    } else {
                        continue;
                    }
                } else {
                    let sub = if alias.description.is_empty() {
                        format!("Команда · {}", alias.value)
                    } else {
                        format!("{} · {}", alias.description, alias.value)
                    };
                    (
                        ItemKind::Command,
                        format!("alias_exec::{}", alias.value),
                        sub,
                    )
                }
            }
            LauncherAliasKind::Snippet | LauncherAliasKind::Auto => {
                let preview: String = alias
                    .value
                    .replace('\r', "")
                    .replace('\n', " ↵ ")
                    .chars()
                    .take(80)
                    .collect();
                let sub = if alias.description.is_empty() {
                    format!("Сниппет · {}", preview)
                } else {
                    format!("{} · {}", alias.description, preview)
                };
                (ItemKind::Snippet, alias.value.clone(), sub)
            }
        };

        scored.push(SearchResult {
            path_key: format!("alias::{}", name_fold),
            path_orig,
            name_orig: alias.name.clone(),
            subtitle,
            kind,
            section: ResultSection::None,
            match_positions: best_pos,
            score: best_score,
            color_swatch: None,
            window_hwnd: 0,
        });
    }

    scored.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name_orig.cmp(&b.name_orig)));
    scored.truncate(max_results.clamp(1, 10));
    scored
}

trait SearchResultDescExt {
    fn title_or_desc_fallback(&self) -> &str;
}
impl SearchResultDescExt for SearchResult {
    fn title_or_desc_fallback(&self) -> &str {
        if !self.name_orig.is_empty() {
            &self.name_orig
        } else {
            &self.subtitle
        }
    }
}

fn parse_kill_command_arg(rest: &str) -> Option<&str> {
    let lower = fold_lower(rest);
    for prefix in ["kill ", "убить ", "завершить "] {
        if lower.starts_with(prefix) {
            // Find exact byte offset in `rest` via char count so UTF-8 slicing is always safe.
            let char_count = prefix.chars().count();
            let byte_idx = rest
                .char_indices()
                .nth(char_count)
                .map(|(i, _)| i)
                .unwrap_or(rest.len());
            let arg = rest[byte_idx..].trim();
            if !arg.is_empty() {
                return Some(arg);
            }
        }
    }
    None
}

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

    if let Some(target_raw) = parse_kill_command_arg(rest) {
        if let Ok(exe_name) = validate_kill_target(target_raw) {
            return Some(vec![SearchResult {
                path_key: format!("cmd::kill::{}", exe_name.to_ascii_lowercase()),
                path_orig: format!("kill::{}", exe_name),
                name_orig: format!("Завершить {}", exe_name),
                subtitle: format!("> kill {}  ·  Принудительно завершить процесс (taskkill /f)", exe_name),
                kind: ItemKind::Command,
                section: ResultSection::None,
                match_positions: Vec::new(),
                score: 10_500,
                color_swatch: None,
                window_hwnd: 0,
            }]);
        }
        return Some(Vec::new());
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
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::Shell::SHEmptyRecycleBinW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, PostMessageW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    #[link(name = "user32")]
    extern "system" {
        fn LockWorkStation() -> i32;
        fn keybd_event(b_vk: u8, b_scan: u8, dw_flags: u32, dw_extra_info: usize);
    }

    #[link(name = "powrprof")]
    extern "system" {
        fn SetSuspendState(hibernate: u8, force_critical: u8, disable_wake_event: u8) -> u8;
    }

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const VK_VOLUME_MUTE: u8 = 0xAD;
    const KEYEVENTF_KEYUP: u32 = 0x0002;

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
                .map(|child| {
                    crate::ipc::allow_foreground_for_pid(child.id());
                })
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
            let taskkill_path = crate::config::system32_directory().join("taskkill.exe");
            let explorer_path = crate::config::windows_directory().join("explorer.exe");
            std::thread::spawn(move || {
                let _ = Command::new(&taskkill_path)
                    .args(["/f", "/im", "explorer.exe"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                std::thread::sleep(std::time::Duration::from_millis(250));
                let _ = Command::new(&explorer_path)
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
        "mute" => {
            unsafe {
                keybd_event(VK_VOLUME_MUTE, 0, 0, 0);
                keybd_event(VK_VOLUME_MUTE, 0, KEYEVENTF_KEYUP, 0);
            }
            Ok(())
        }
        "reload_config" => {
            unsafe {
                if let Ok(daemon_hwnd) = FindWindowW(w!("EasilithDaemonMsgWindow"), PCWSTR::null())
                {
                    if !daemon_hwnd.0.is_null() {
                        let _ = PostMessageW(
                            daemon_hwnd,
                            crate::WM_APP_RELOAD_CONFIG,
                            WPARAM(0),
                            LPARAM(0),
                        );
                        return Ok(());
                    }
                }
            }
            Err("Фоновый демон не найден")
        }
        "flush_dns" => {
            let ipconfig_path = crate::config::system32_directory().join("ipconfig.exe");
            std::thread::spawn(move || {
                let ok = Command::new(&ipconfig_path)
                    .arg("/flushdns")
                    .creation_flags(CREATE_NO_WINDOW)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if ok {
                    crate::ui_common::toast::notify_background_toast(
                        &crate::ui_common::toast::toast_info(
                            "DNS-кэш очищен",
                            "Команда ipconfig /flushdns выполнена успешно.",
                        ),
                    );
                } else {
                    crate::ui_common::toast::notify_background_toast(
                        &crate::ui_common::toast::toast_error(
                            "Ошибка очистки DNS",
                            "Не удалось выполнить ipconfig /flushdns.",
                        ),
                    );
                }
            });
            Ok(())
        }
        "copy_ip" => {
            let ip = resolve_local_ipv4().ok_or("Не удалось определить локальный IPv4")?;
            if crate::screenshots::io::copy_text_to_clipboard(&ip) {
                crate::ui_common::toast::notify_background_toast(
                    &crate::ui_common::toast::toast_info(
                        "Локальный IP скопирован",
                        format!("{} помещён в буфер обмена.", ip),
                    ),
                );
                Ok(())
            } else {
                Err("Не удалось скопировать IP в буфер обмена")
            }
        }
        "color_picker" => {
            let exe = std::env::current_exe().map_err(|_| "Не удалось найти easilith.exe")?;
            let log = crate::diag_log::is_file_logging_enabled();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(120));
                let mut cmd = Command::new(exe);
                cmd.arg("--color-picker");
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
        other if other.starts_with("kill::") => {
            let target_raw = &other["kill::".len()..];
            let exe_name = validate_kill_target(target_raw)?;
            let taskkill_path = crate::config::system32_directory().join("taskkill.exe");
            std::thread::spawn(move || {
                let ok = Command::new(&taskkill_path)
                    .args(["/f", "/im", &exe_name])
                    .creation_flags(CREATE_NO_WINDOW)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if ok {
                    crate::ui_common::toast::notify_background_toast(
                        &crate::ui_common::toast::toast_info(
                            "Процесс завершён",
                            format!("{} остановлен.", exe_name),
                        ),
                    );
                } else {
                    crate::ui_common::toast::notify_background_toast(
                        &crate::ui_common::toast::toast_warning(
                            "Процесс не завершён",
                            format!("Не удалось завершить {} (не найден или нет прав).", exe_name),
                        ),
                    );
                }
            });
            Ok(())
        }
        _ => Err("Неизвестная системная команда"),
    }
}

/// Resolves the primary local IPv4 address using the OS routing table without sending network traffic.
#[cfg(windows)]
fn resolve_local_ipv4() -> Option<String> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("1.1.1.1:80").ok()?;
    let addr = sock.local_addr().ok()?;
    match addr.ip() {
        std::net::IpAddr::V4(v4) if !v4.is_unspecified() => Some(v4.to_string()),
        _ => None,
    }
}

#[cfg(windows)]
pub(crate) fn resolve_window_pid_and_exe(hwnd_raw: isize) -> Option<(u32, String)> {
    use windows::Win32::Foundation::{CloseHandle, HWND};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    use windows::core::PWSTR;

    if hwnd_raw == 0 {
        return None;
    }
    unsafe {
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(HWND(hwnd_raw as *mut _), Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let exe_name = full
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&full)
            .to_string();
        Some((pid, exe_name))
    }
}

/// Safely terminates the process owning `hwnd_raw` after verifying its real image name
/// against `CRITICAL_SYSTEM_PROCESSES`.
#[cfg(windows)]
pub(crate) fn execute_kill_window_process(hwnd_raw: isize) -> Result<String, &'static str> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let (pid, exe_name) =
        resolve_window_pid_and_exe(hwnd_raw).ok_or("Не удалось определить процесс окна")?;
    if pid == std::process::id() || is_critical_process_name(&exe_name) {
        return Err("Системный процесс защищён от завершения");
    }
    let taskkill_path = crate::config::system32_directory().join("taskkill.exe");
    let pid_str = pid.to_string();
    let label = exe_name.clone();
    std::thread::spawn(move || {
        let ok = Command::new(&taskkill_path)
            .args(["/f", "/pid", &pid_str])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            crate::ui_common::toast::notify_background_toast(
                &crate::ui_common::toast::toast_info(
                    "Процесс завершён",
                    format!("{} (PID {}) остановлен.", label, pid_str),
                ),
            );
        } else {
            crate::ui_common::toast::notify_background_toast(
                &crate::ui_common::toast::toast_warning(
                    "Процесс не завершён",
                    format!("Не удалось завершить {} (нет прав или уже закрыт).", label),
                ),
            );
        }
    });
    Ok(exe_name)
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

    #[test]
    fn validates_kill_command_and_blocks_system_processes() {
        assert_eq!(validate_kill_target("notepad").as_deref(), Ok("notepad.exe"));
        assert_eq!(
            validate_kill_target("chrome.exe").as_deref(),
            Ok("chrome.exe")
        );
        assert!(validate_kill_target("lsass").is_err());
        assert!(validate_kill_target("csrss.exe").is_err());
        assert!(validate_kill_target("easilith").is_err());
        assert!(validate_kill_target("foo & calc").is_err());
        assert!(validate_kill_target("../cmd").is_err());

        let matched = match_system_commands("> kill notepad", 10).unwrap();
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].path_orig, "kill::notepad.exe");

        let blocked = match_system_commands("> kill lsass", 10).unwrap();
        assert!(blocked.is_empty());

        let mute = match_system_commands("> mute", 10).unwrap();
        assert_eq!(mute[0].path_orig, "mute");

        let picker = match_system_commands("> пипетка", 10).unwrap();
        assert_eq!(picker[0].path_orig, "color_picker");
    }

    #[test]
    fn matches_custom_aliases_and_snippets() {
        let aliases = vec![
            LauncherAlias {
                name: "gh".into(),
                value: "https://github.com".into(),
                kind: LauncherAliasKind::Auto,
                description: "GitHub".into(),
            },
            LauncherAlias {
                name: "sig".into(),
                value: "С уважением,\nКоманда".into(),
                kind: LauncherAliasKind::Snippet,
                description: "Подпись".into(),
            },
            LauncherAlias {
                name: "dl".into(),
                value: r"C:\Users\Me\Downloads\".into(),
                kind: LauncherAliasKind::Auto,
                description: "Загрузки".into(),
            },
            LauncherAlias {
                name: "bye".into(),
                value: "> lock".into(),
                kind: LauncherAliasKind::Auto,
                description: String::new(),
            },
        ];

        let r_gh = match_launcher_aliases("gh", &aliases, 5);
        assert_eq!(r_gh.len(), 1);
        assert_eq!(r_gh[0].kind, ItemKind::Url);
        assert_eq!(r_gh[0].path_orig, "https://github.com");

        let r_sig = match_launcher_aliases("sig", &aliases, 5);
        assert_eq!(r_sig[0].kind, ItemKind::Snippet);
        assert!(r_sig[0].path_orig.contains('\n'));

        let r_dl = match_launcher_aliases("dl", &aliases, 5);
        assert_eq!(r_dl[0].kind, ItemKind::Folder);

        let r_cmd = match_launcher_aliases("bye", &aliases, 5);
        assert_eq!(r_cmd[0].kind, ItemKind::Command);
        assert_eq!(r_cmd[0].path_orig, "lock");

        assert!(is_critical_process_name(r"C:\Windows\System32\csrss.exe"));
        assert!(!is_critical_process_name(r"C:\Tools\notepad.exe"));
        assert_eq!(
            split_alias_command(r#""C:\My App\app.exe" --flag 1"#),
            (r"C:\My App\app.exe", Some("--flag 1"))
        );
    }
}
