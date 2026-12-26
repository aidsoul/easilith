use super::*;

/// Zero-allocation exact comparison between a UTF-16 slice and an ASCII string literal.
#[inline]
pub fn utf16_eq_ascii(wide: &[u16], ascii: &str) -> bool {
    let bytes = ascii.as_bytes();
    if wide.len() != bytes.len() {
        return false;
    }
    wide.iter()
        .zip(bytes.iter())
        .all(|(&w, &b)| w == b as u16)
}

/// Zero-allocation ASCII case-insensitive comparison between a UTF-16 slice and a `&str`.
/// Falls back to exact UTF-16 code-unit matching for any non-ASCII codepoints.
#[inline]
pub fn utf16_eq_ascii_ignore_case(wide: &[u16], other: &str) -> bool {
    if other.is_ascii() {
        let bytes = other.as_bytes();
        if wide.len() != bytes.len() {
            return false;
        }
        return wide.iter().zip(bytes.iter()).all(|(&w, &b)| {
            w <= 0x7F && (w as u8).eq_ignore_ascii_case(&b)
        });
    }
    let mut it = other.encode_utf16();
    for &w in wide {
        let Some(o) = it.next() else {
            return false;
        };
        if w <= 0x7F && o <= 0x7F {
            if !(w as u8).eq_ignore_ascii_case(&(o as u8)) {
                return false;
            }
        } else if w != o {
            return false;
        }
    }
    it.next().is_none()
}

pub(super) fn sanitize_string_list(list: &mut Vec<String>) {
    let mut clean: Vec<String> = Vec::with_capacity(list.len().min(MAX_EXCLUSION_ITEMS));
    for entry in list.drain(..) {
        let trimmed = entry.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_IDENTIFIER_LEN
            || trimmed
                .chars()
                .any(|c| c.is_control() || c == '\\' || c == '/')
        {
            continue;
        }
        if clean.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
            continue;
        }
        clean.push(trimmed.to_string());
        if clean.len() >= MAX_EXCLUSION_ITEMS {
            break;
        }
    }
    *list = clean;
}

pub(crate) const MAX_LAUNCHER_FOLDERS: usize = 32;
pub(super) const MAX_LAUNCHER_FOLDER_LEN: usize = 512;
pub(crate) const MAX_LAUNCHER_EXCLUDED_PATTERNS: usize = 64;
pub(crate) const MAX_LAUNCHER_PATTERN_LEN: usize = 64;

pub(super) fn sanitize_folder_list(list: &mut Vec<String>) {
    let mut clean: Vec<String> = Vec::with_capacity(list.len().min(MAX_LAUNCHER_FOLDERS));
    for entry in list.drain(..) {
        let trimmed = entry.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_LAUNCHER_FOLDER_LEN
            || trimmed.chars().any(|c| c.is_control())
        {
            continue;
        }
        // Normalize separators before UNC check so `//server/share` and `/\server/share` cannot bypass it.
        let mut normalized = trimmed.replace('/', "\\");
        if normalized.starts_with(r"\\") {
            continue;
        }
        // Normalize trailing backslashes except for drive roots like `C:\`.
        while normalized.len() > 3 && normalized.ends_with('\\') {
            normalized.pop();
        }
        if normalized.len() == 2 && normalized.as_bytes()[1] == b':' {
            normalized.push('\\');
        }
        if normalized.is_empty() {
            continue;
        }
        let norm_lower = normalized.to_lowercase();
        if clean
            .iter()
            .any(|existing| existing.to_lowercase() == norm_lower)
        {
            continue;
        }
        clean.push(normalized);
        if clean.len() >= MAX_LAUNCHER_FOLDERS {
            break;
        }
    }
    *list = clean;
}

/// Validates and normalizes a single user-supplied launcher exclusion pattern
/// (e.g. `*.iso`, `.psd`, `temp_*`, `backup`). Rejects overly broad catch-alls like `*` or `*.*`.
pub(crate) fn sanitize_single_launcher_pattern(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_LAUNCHER_PATTERN_LEN {
        return None;
    }
    if trimmed.chars().any(|c| {
        c.is_control() || matches!(c, '\\' | '/' | ':' | '"' | '<' | '>' | '|')
    }) {
        return None;
    }
    // Reject catch-all wildcards that would wipe out the entire index.
    let has_literal = trimmed.chars().any(|c| !matches!(c, '*' | '?' | '.'));
    if !has_literal {
        return None;
    }
    Some(trimmed.to_string())
}

pub(super) fn sanitize_pattern_list(list: &mut Vec<String>) {
    let mut clean: Vec<String> =
        Vec::with_capacity(list.len().min(MAX_LAUNCHER_EXCLUDED_PATTERNS));
    for entry in list.drain(..) {
        let Some(norm) = sanitize_single_launcher_pattern(&entry) else {
            continue;
        };
        let norm_lower = norm.to_lowercase();
        if clean
            .iter()
            .any(|existing| existing.to_lowercase() == norm_lower)
        {
            continue;
        }
        clean.push(norm);
        if clean.len() >= MAX_LAUNCHER_EXCLUDED_PATTERNS {
            break;
        }
    }
    *list = clean;
}

pub(crate) fn reject_symlink_path(path: &Path, err_msg: &str) -> std::io::Result<()> {
    let mut cur: Option<&Path> = Some(path);
    while let Some(p) = cur {
        if p.as_os_str().is_empty() {
            break;
        }
        if is_dangerous_reparse_point(p) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                err_msg,
            ));
        }
        if p.parent().is_none() {
            break;
        }
        cur = p.parent();
    }
    Ok(())
}

pub(super) enum SaveAttemptError {
    Symlink(std::io::Error),
    Io(std::io::Error),
}

pub(super) fn is_readonly_or_access_denied(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        return true;
    }
    // Windows ERROR_ACCESS_DENIED (5) or ERROR_WRITE_PROTECT (19).
    matches!(err.raw_os_error(), Some(5) | Some(19))
}

pub(super) fn is_transient_sharing_lock(err: &std::io::Error) -> bool {
    // Windows ERROR_SHARING_VIOLATION (32) or ERROR_LOCK_VIOLATION (33).
    matches!(err.raw_os_error(), Some(32) | Some(33))
}

pub(super) fn is_existing_file_writable(path: &Path) -> bool {
    if reject_symlink_path(path, "Refusing symlink config").is_err() {
        return false;
    }
    for attempt in 0..3 {
        let mut opts = OpenOptions::new();
        opts.write(true);
        #[cfg(windows)]
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        match opts.open(path) {
            Ok(_) => return true,
            Err(err) if is_transient_sharing_lock(&err) && attempt < 2 => {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            Err(err) if is_transient_sharing_lock(&err) => {
                // Transient AV/backup lock does not mean the portable location is read-only.
                return true;
            }
            Err(_) => return false,
        }
    }
    false
}

pub(super) fn format_toml_parse_error(err: &toml::de::Error) -> String {
    let raw = err.to_string();
    let first_line = raw
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("синтаксическая ошибка")
        .trim();
    first_line.chars().take(140).collect()
}

/// Scans the raw `[hotkeys]` table for unparseable key combinations or unknown action names
/// that `AppConfig::sanitize()` silently drops on load.
pub(super) fn audit_raw_hotkeys_toml(content: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    let Ok(table) = content.parse::<toml::Table>() else {
        return warnings;
    };
    let Some(hotkeys_val) = table.get("hotkeys").and_then(|v| v.as_table()) else {
        return warnings;
    };
    for (raw_key, val) in hotkeys_val {
        let Some(action_str) = val.as_str() else {
            warnings.push(format!("Хоткей «{}»: ожидалось строковое имя действия", raw_key));
            continue;
        };
        if HotkeyBinding::parse(raw_key).is_none() {
            warnings.push(format!(
                "Некорректная комбинация «{}» (действие «{}»)",
                raw_key, action_str
            ));
            continue;
        }
        let valid_action = serde::de::value::StrDeserializer::<toml::de::Error>::new(action_str);
        if CommandAction::deserialize(valid_action).is_err() {
            warnings.push(format!(
                "Неизвестное действие «{}» для клавиши «{}»",
                action_str, raw_key
            ));
        }
    }
    warnings
}

pub(super) fn try_save_config_bytes(target_path: &Path, bytes: &[u8]) -> Result<(), SaveAttemptError> {
    reject_symlink_path(target_path, "Refusing to write config through a symbolic link")
        .map_err(SaveAttemptError::Symlink)?;

    let tmp_path = write_atomic_temp_config(target_path, bytes).map_err(SaveAttemptError::Io)?;
    // Re-check target immediately before rename to narrow TOCTOU window.
    if let Err(err) =
        reject_symlink_path(target_path, "Refusing to overwrite symbolic link config")
    {
        let _ = fs::remove_file(&tmp_path);
        return Err(SaveAttemptError::Symlink(err));
    }
    if let Err(err) = fs::rename(&tmp_path, target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(SaveAttemptError::Io(err));
    }
    Ok(())
}

pub(crate) fn resolve_config_path(file_name: &str) -> PathBuf {
    let clean_name = Path::new(file_name)
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("config.toml"));

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            return parent.join(clean_name);
        }
    }
    PathBuf::from(clean_name)
}

pub(crate) fn resolve_roaming_appdata_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(path) = query_known_folder_path(&FOLDERID_RoamingAppData) {
            return Some(path);
        }
    }
    std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn resolve_appdata_config_path(file_name: &str) -> Option<PathBuf> {
    let clean_name = Path::new(file_name)
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("config.toml"));
    resolve_roaming_appdata_dir().map(|dir| dir.join(APPDATA_SUBDIR).join(clean_name))
}

/// Resolves the default screenshots root folder next to the executable (`<exe_dir>\Screenshots`).
/// Process and monthly `<ИмяПроцесса>\<ГГГГ-ММ>` subfolders are created automatically on capture.
pub fn default_screenshots_dir() -> PathBuf {
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            return parent.join("Screenshots");
        }
    }
    PathBuf::from("Screenshots")
}

/// Fallback writable screenshots folder used only if saving into `<exe_dir>\Screenshots` fails
/// (for example, when the binary is placed in a read-only directory such as `Program Files`).
pub fn fallback_screenshots_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(path) = query_known_folder_path(&FOLDERID_Pictures) {
            return Some(path.join("Screenshots"));
        }
        if let Some(path) = query_known_folder_path(&FOLDERID_Documents) {
            return Some(path.join("Screenshots"));
        }
    }
    None
}

#[cfg(windows)]
pub(crate) fn query_known_folder_path(folder_id: &windows::core::GUID) -> Option<PathBuf> {
    // SAFETY: SHGetKnownFolderPath allocates a null-terminated UTF-16 string via CoTaskMemAlloc
    // which is always freed via CoTaskMemFree before returning.
    unsafe {
        let pwstr =
            SHGetKnownFolderPath(folder_id, KNOWN_FOLDER_FLAG(0), HANDLE::default()).ok()?;
        let result = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        let text = result?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    }
}

pub(crate) fn write_atomic_temp_config(target_path: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    reject_symlink_path(target_path, "Refusing to stage temp file in symlinked path")?;
    let parent = target_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    for attempt in 0u32..8 {
        let candidate = parent.join(format!("{}.{}_{:x}_{}.tmp", stem, pid, nanos, attempt));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(windows)]
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);

        match opts.open(&candidate) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&candidate);
                    return Err(err);
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Не удалось создать временный файл конфигурации",
    ))
}

/// Resolves only the executable file name (e.g. `"code.exe"`) for `pid` using least-privilege
/// `PROCESS_QUERY_LIMITED_INFORMATION`, extracting the final path segment directly from a stack
/// UTF-16 buffer without retaining full paths.
pub fn query_pid_exe_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    // SAFETY: Uses least-privilege PROCESS_QUERY_LIMITED_INFORMATION and closes handle via CloseHandle.
    unsafe {
        let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;

        let ok = QueryFullProcessImageNameW(
            hproc,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(hproc);

        if !ok || size == 0 {
            return None;
        }

        let wide = &buf[..(size as usize).min(buf.len())];
        let name_start = wide
            .iter()
            .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)
            .map(|idx| idx + 1)
            .unwrap_or(0);
        let name_wide = &wide[name_start..];
        if name_wide.is_empty() {
            return None;
        }
        let exe_name = String::from_utf16_lossy(name_wide);
        if exe_name.is_empty() {
            return None;
        }
        Some(exe_name)
    }
}

/// Resolves only the executable file name (e.g. `"code.exe"`) for `hwnd` in a single Win32 syscall,
/// extracting the final path segment directly from the stack UTF-16 buffer without retaining full paths.
pub fn query_window_exe_name(hwnd: HWND) -> Option<String> {
    let mut pid = 0u32;
    // SAFETY: GetWindowThreadProcessId accepts any HWND and writes into stack `pid`.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    query_pid_exe_name(pid)
}

