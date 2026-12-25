use super::*;

pub(super) fn autostart_sync_mutex() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Fast synchronous pre-check for autostart location validity (used before offloading
/// elevated `schtasks.exe` execution off UI threads).
pub fn validate_autostart_location() -> std::io::Result<()> {
    let exe_path = crate::ui_common::resolve_app_exe()?;
    verify_autostart_binary_location(&exe_path)
}

pub(super) static AUTOSTART_SYNC_GEN: AtomicU64 = AtomicU64::new(0);

/// Non-blocking autostart synchronization for UI threads:
/// - Under standard user (`asInvoker`), updates `HKCU\...\Run` inline (~0.05 ms, zero subprocess).
/// - Under elevated Admin, validates location synchronously and executes `schtasks.exe` on a
///   short-lived background thread so neither the daemon nor Settings UI thread stalls.
pub fn sync_autostart_nonblocking(enabled: bool) -> std::io::Result<()> {
    sync_autostart_nonblocking_inner(enabled, false)
}

/// Same as `sync_autostart_nonblocking`, additionally surfacing a background warning toast
/// if elevated `schtasks.exe` execution fails after returning to the caller.
pub fn sync_autostart_nonblocking_notify(enabled: bool) -> std::io::Result<()> {
    sync_autostart_nonblocking_inner(enabled, true)
}

pub(super) fn sync_autostart_nonblocking_inner(enabled: bool, notify_on_error: bool) -> std::io::Result<()> {
    if enabled {
        validate_autostart_location()?;
    }
    let sync_gen = AUTOSTART_SYNC_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    if !crate::ipc::is_process_elevated() {
        return sync_autostart(enabled);
    }
    let _ = std::thread::Builder::new()
        .name("easilith-autostart".into())
        .spawn(move || {
            if AUTOSTART_SYNC_GEN.load(Ordering::SeqCst) != sync_gen {
                return;
            }
            if let Err(err) = sync_autostart(enabled) {
                if notify_on_error && AUTOSTART_SYNC_GEN.load(Ordering::SeqCst) == sync_gen {
                    crate::ui_common::toast::notify_background_toast(
                        &crate::ui_common::toast::toast_warning(
                            "Ошибка автозагрузки",
                            format!("{}", err),
                        ),
                    );
                }
            }
        });
    Ok(())
}

/// Synchronizes Windows autostart:
/// - Elevated process: Task Scheduler (`HighestAvailable` logon trigger) + removes any stale `HKCU\...\Run`.
/// - Standard user (`asInvoker`): native `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` registry key
///   (avoids `Access Denied` from Task Scheduler `<LogonTrigger>` under standard privileges).
pub fn sync_autostart(enabled: bool) -> std::io::Result<()> {
    let _guard = autostart_sync_mutex().lock();
    let elevated = crate::ipc::is_process_elevated();
    let schtasks = schtasks_path();

    if !enabled {
        // Always clean up the per-user HKCU Run key first (instant, works for both standard & admin).
        let _ = remove_hkcu_run_autostart();

        // Only query/delete Task Scheduler entry when elevated (standard users cannot delete
        // elevated logon tasks and running schtasks.exe needlessly would fail with Access Denied).
        if !elevated {
            return Ok(());
        }

        // Idempotent check: skip `/Delete` if the task does not exist.
        let mut query_cmd = Command::new(&schtasks);
        query_cmd
            .args(["/Query", "/TN", AUTOSTART_TASK_NAME])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        query_cmd.creation_flags(CREATE_NO_WINDOW);

        if let Ok(status) = query_cmd.status() {
            if !status.success() {
                return Ok(());
            }
        }

        let mut delete_cmd = Command::new(&schtasks);
        delete_cmd
            .args(["/Delete", "/TN", AUTOSTART_TASK_NAME, "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        delete_cmd.creation_flags(CREATE_NO_WINDOW);

        let output = delete_cmd.output()?;
        if output.status.success() {
            return Ok(());
        }
        let detail = format_schtasks_error_detail(&output);
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("Не удалось удалить задачу автозагрузки ({})", detail),
        ));
    }

    let exe_path = crate::ui_common::resolve_app_exe()?;
    verify_autostart_binary_location(&exe_path)?;
    let exe_str = normalize_autostart_exe_str(&exe_path);

    if !elevated {
        return set_hkcu_run_autostart(&exe_str);
    }

    // Elevated mode uses Task Scheduler; remove any legacy HKCU\...\Run entry to avoid double launch.
    let _ = remove_hkcu_run_autostart();

    let work_dir = Path::new(&exe_str)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    // Idempotent check: if the task already exists with matching RunLevel and exact executable path,
    // skip writing a temporary XML file and avoid spawning `schtasks.exe /Create /F`.
    if is_autostart_task_up_to_date(&schtasks, &exe_str, elevated) {
        return Ok(());
    }

    // Prefer the canonical kernel token SID (`S-1-5-21-...`) so Task Scheduler never fails LSA
    // name translation on Microsoft Accounts, Entra ID / Azure AD, or localized usernames.
    let user_id = crate::ipc::current_user_sid_string().or_else(current_windows_user_id);

    let xml = build_autostart_task_xml(&exe_str, &work_dir, user_id.as_deref(), elevated);
    let utf16_bom = encode_utf16le_with_bom(&xml);

    // Write XML exclusively, then re-open strictly read-only (`FILE_SHARE_READ`) so `schtasks.exe`
    // can open it with deny-write sharing (no `ERROR_SHARING_VIOLATION`) while preventing tampering.
    let (xml_path, xml_file) = create_locked_temp_xml(&utf16_bom)?;

    let mut create_cmd = Command::new(&schtasks);
    create_cmd
        .args(["/Create", "/TN", AUTOSTART_TASK_NAME, "/XML"])
        .arg(&xml_path)
        .arg("/F")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    create_cmd.creation_flags(CREATE_NO_WINDOW);

    let run_result = create_cmd.output();
    drop(xml_file);
    let _ = fs::remove_file(&xml_path);

    let output = run_result?;
    if output.status.success() {
        Ok(())
    } else {
        let detail = format_schtasks_error_detail(&output);
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "Не удалось создать задачу автозагрузки в планировщике Windows ({})",
                detail
            ),
        ))
    }
}

pub(super) fn normalize_autostart_exe_str(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        if !stripped.starts_with("UNC\\") {
            return stripped.to_owned();
        }
    }
    raw.into_owned()
}

#[cfg(windows)]
pub(super) fn clear_hkcu_startup_approved() {
    let subkey: Vec<u16> = HKCU_STARTUP_APPROVED_RUN_SUBKEY
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let val_name: Vec<u16> = AUTOSTART_TASK_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: Best-effort removal of any stale Task Manager "Disabled" override under
    // `HKCU\...\Explorer\StartupApproved\Run` so Windows actually launches Easilith at logon.
    unsafe {
        let mut hkey: isize = 0;
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if rc == 0 && hkey != 0 {
            let _ = RegDeleteValueW(hkey, val_name.as_ptr());
            let _ = RegCloseKey(hkey);
        }
    }
}

#[cfg(windows)]
pub(super) fn set_hkcu_run_autostart(exe_str: &str) -> std::io::Result<()> {
    let subkey: Vec<u16> = HKCU_RUN_SUBKEY
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let val_name: Vec<u16> = AUTOSTART_TASK_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let quoted = format!("\"{}\" {}", exe_str, AUTOSTART_ARG);
    let val_data: Vec<u16> = quoted.encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let mut hkey: isize = 0;
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            std::ptr::null_mut(),
            0, // REG_OPTION_NON_VOLATILE
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        );
        if rc != 0 || hkey == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "Не удалось открыть раздел автозагрузки HKCU\\...\\Run (код {})",
                    rc
                ),
            ));
        }
        let set_rc = RegSetValueExW(
            hkey,
            val_name.as_ptr(),
            0,
            REG_SZ,
            val_data.as_ptr().cast(),
            (val_data.len() * std::mem::size_of::<u16>()) as u32,
        );
        let _ = RegCloseKey(hkey);
        if set_rc == 0 {
            clear_hkcu_startup_approved();
            Ok(())
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "Не удалось записать параметр автозагрузки в реестр (код {})",
                    set_rc
                ),
            ))
        }
    }
}

#[cfg(not(windows))]
pub(super) fn set_hkcu_run_autostart(_exe_str: &str) -> std::io::Result<()> {
    Ok(())
}

#[cfg(windows)]
pub(super) fn remove_hkcu_run_autostart() -> std::io::Result<()> {
    let subkey: Vec<u16> = HKCU_RUN_SUBKEY
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let val_name: Vec<u16> = AUTOSTART_TASK_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut hkey: isize = 0;
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if rc == 0 && hkey != 0 {
            let _ = RegDeleteValueW(hkey, val_name.as_ptr());
            let _ = RegCloseKey(hkey);
        }
    }
    clear_hkcu_startup_approved();
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn remove_hkcu_run_autostart() -> std::io::Result<()> {
    Ok(())
}

#[cfg(windows)]
pub(super) fn is_dangerous_reparse_point(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;

    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) == 0 {
        return false;
    }

    // Allow non-surrogate reparse points such as Windows 10/11 OneDrive Cloud Files
    // (`IO_REPARSE_TAG_CLOUD*`), WOF compression, or NTFS dedup, while strictly rejecting
    // name-surrogate redirections (symlinks, junctions, mount points).
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: Opens metadata-only handle (`FILE_READ_ATTRIBUTES`) without traversing reparse
    // points, queries `FileAttributeTagInfo`, and unconditionally closes the handle.
    let reparse_tag = unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            0,
        );
        if handle == INVALID_HANDLE_VAL || handle == 0 {
            None
        } else {
            let mut info = FileAttributeTagInfo {
                file_attributes: 0,
                reparse_tag: 0,
            };
            let ok = GetFileInformationByHandleEx(
                handle,
                FILE_ATTRIBUTE_TAG_INFO_CLASS,
                (&mut info as *mut FileAttributeTagInfo).cast(),
                std::mem::size_of::<FileAttributeTagInfo>() as u32,
            ) != 0;
            let _ = CloseHandle(HANDLE(handle as *mut std::ffi::c_void));
            if ok {
                Some(info.reparse_tag)
            } else {
                None
            }
        }
    };

    match reparse_tag {
        Some(tag) => {
            tag == 0
                || (tag & REPARSE_TAG_NAME_SURROGATE_BIT) != 0
                || tag == IO_REPARSE_TAG_SYMLINK
                || tag == IO_REPARSE_TAG_MOUNT_POINT
        }
        None => true,
    }
}

#[cfg(not(windows))]
pub(super) fn is_dangerous_reparse_point(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

/// Validates that the binary is not running from a temporary, world-writable, or symlink/junction
/// directory before registering autostart.
pub(super) fn verify_autostart_binary_location(exe_path: &Path) -> std::io::Result<()> {
    let parent = exe_path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Некорректный путь к исполняемому файлу для автозагрузки",
        )
    })?;

    let normalized_exe = normalize_autostart_exe_str(exe_path)
        .replace('/', "\\")
        .to_ascii_lowercase();
    let normalized_temp = {
        let mut t = normalize_autostart_exe_str(&std::env::temp_dir())
            .replace('/', "\\")
            .to_ascii_lowercase();
        if !t.ends_with('\\') {
            t.push('\\');
        }
        t
    };

    // 1. Reject execution from the user/system temporary directory (case-insensitive on Windows).
    if normalized_exe.starts_with(&normalized_temp) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Автозапуск запрещён из временной папки Temp. Переместите Easilith.exe в постоянную папку (например, Program Files).",
        ));
    }

    let normalized = normalize_autostart_exe_str(parent)
        .replace('/', "\\")
        .to_ascii_lowercase();
    let with_trailing = if normalized.ends_with('\\') {
        normalized.clone()
    } else {
        format!("{}\\", normalized)
    };

    // 2. Reject untrusted/transient locations (Temp, Downloads, Public writable folders).
    if with_trailing.contains("\\appdata\\local\\temp\\")
        || with_trailing.contains("\\windows\\temp\\")
        || with_trailing.contains("\\downloads\\")
        || with_trailing.contains("\\users\\public\\")
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Автозапуск запрещён из папки загрузок или общедоступного каталога. Переместите Easilith.exe в защищённый каталог.",
        ));
    }

    // 3. Reject if the binary or any ancestor directory is a symlink/junction (name-surrogate reparse point).
    #[cfg(windows)]
    {
        if is_dangerous_reparse_point(exe_path) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Автозапуск запрещён: исполняемый файл является символической ссылкой или точкой соединения (reparse point).",
            ));
        }
        let mut cur = Some(parent);
        while let Some(dir) = cur {
            if is_dangerous_reparse_point(dir) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Автозапуск запрещён: каталог приложения содержит точку перенаправления (junction / reparse point).",
                ));
            }
            cur = dir.parent();
        }
    }

    Ok(())
}

/// Queries Task Scheduler (`schtasks /Query /TN Easilith /XML`) to verify whether the existing
/// logon task already points to `exe_str` with the expected RunLevel.
pub(super) fn is_autostart_task_up_to_date(schtasks: &Path, exe_str: &str, elevated: bool) -> bool {
    let mut query_cmd = Command::new(schtasks);
    query_cmd
        .args(["/Query", "/TN", AUTOSTART_TASK_NAME, "/XML"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    query_cmd.creation_flags(CREATE_NO_WINDOW);

    let Ok(output) = query_cmd.output() else {
        return false;
    };
    if !output.status.success() || output.stdout.is_empty() {
        return false;
    }

    let xml_text = decode_schtasks_output(&output.stdout, CP_ACP);
    let escaped_exe = escape_xml(exe_str);
    let expected_quoted_escaped = format!("<Command>&quot;{}&quot;</Command>", escaped_exe);
    let expected_quoted_raw = format!("<Command>\"{}\"</Command>", escaped_exe);
    let expected_unquoted = format!("<Command>{}</Command>", escaped_exe);

    let has_matching_cmd = xml_text.contains(&expected_quoted_escaped)
        || xml_text.contains(&expected_quoted_raw)
        || xml_text.contains(&expected_unquoted);
    let expected_args = format!("<Arguments>{}</Arguments>", AUTOSTART_ARG);
    let has_matching_args = xml_text.contains(&expected_args);
    let expected_delay = format!("<Delay>{}</Delay>", AUTOSTART_TASK_DELAY);
    let has_expected_delay = xml_text.contains(&expected_delay);
    let expected_runlevel = if elevated {
        "<RunLevel>HighestAvailable</RunLevel>"
    } else {
        "<RunLevel>LeastPrivilege</RunLevel>"
    };
    let has_expected_runlevel = xml_text.contains(expected_runlevel);
    // Both <LogonTrigger> and <Settings> carry <Enabled>; reject if either is disabled.
    let is_enabled =
        xml_text.contains("<Enabled>true</Enabled>") && !xml_text.contains("<Enabled>false</Enabled>");

    has_matching_cmd
        && has_matching_args
        && has_expected_delay
        && has_expected_runlevel
        && is_enabled
}

pub(super) fn format_schtasks_error_detail(output: &std::process::Output) -> String {
    let stderr = decode_schtasks_output(&output.stderr, CP_OEMCP);
    let stdout = decode_schtasks_output(&output.stdout, CP_OEMCP);
    let raw = if !stderr.trim().is_empty() {
        stderr
    } else {
        stdout
    };
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if !cleaned.is_empty() {
        return cleaned.chars().take(120).collect();
    }
    match output.status.code() {
        Some(code) => format!("код {}", code),
        None => "неизвестная ошибка".to_string(),
    }
}

pub(super) fn decode_schtasks_output(bytes: &[u8], code_page: u32) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_owned();
    }
    // Fallback for localized Windows builds where schtasks emits local ANSI/OEM codepages (e.g. CP1251/CP866).
    #[cfg(windows)]
    if !bytes.is_empty() && bytes.len() <= i32::MAX as usize {
        unsafe {
            let needed = MultiByteToWideChar(
                code_page,
                0,
                bytes.as_ptr(),
                bytes.len() as i32,
                std::ptr::null_mut(),
                0,
            );
            if needed > 0 {
                let mut wide = vec![0u16; needed as usize];
                let written = MultiByteToWideChar(
                    code_page,
                    0,
                    bytes.as_ptr(),
                    bytes.len() as i32,
                    wide.as_mut_ptr(),
                    needed,
                );
                if written > 0 {
                    return String::from_utf16_lossy(&wide[..written as usize]);
                }
            }
        }
    }
    #[cfg(not(windows))]
    let _ = code_page;
    String::from_utf8_lossy(bytes).into_owned()
}

pub(super) fn create_locked_temp_xml(bytes: &[u8]) -> std::io::Result<(PathBuf, fs::File)> {
    let temp_dir = std::env::temp_dir();
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    for attempt in 0u32..8 {
        let candidate = temp_dir.join(format!(
            "easilith_task_{}_{:x}_{}.xml",
            pid, nanos, attempt
        ));
        let mut write_opts = OpenOptions::new();
        write_opts.write(true).create_new(true);
        #[cfg(windows)]
        write_opts
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_ATTRIBUTE_TEMPORARY);

        match write_opts.open(&candidate) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|_| file.flush()) {
                    drop(file);
                    let _ = fs::remove_file(&candidate);
                    return Err(err);
                }
                // Release the exclusive write handle before spawning `schtasks.exe`: MSXML opens
                // the XML file with `FILE_SHARE_READ` (deny-write), which fails with
                // `ERROR_SHARING_VIOLATION` (32) if a write handle is still open.
                drop(file);

                // Re-open strictly read-only with `FILE_SHARE_READ` (blocking external writes and
                // deletion while `schtasks.exe` reads the file) and verify exact contents.
                let mut read_opts = OpenOptions::new();
                read_opts.read(true);
                #[cfg(windows)]
                read_opts
                    .share_mode(FILE_SHARE_READ)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);

                let mut read_file = match read_opts.open(&candidate) {
                    Ok(f) => f,
                    Err(err) => {
                        let _ = fs::remove_file(&candidate);
                        return Err(err);
                    }
                };

                let mut verify_buf = Vec::with_capacity(bytes.len());
                if let Err(err) = read_file.read_to_end(&mut verify_buf) {
                    drop(read_file);
                    let _ = fs::remove_file(&candidate);
                    return Err(err);
                }
                if verify_buf != bytes {
                    drop(read_file);
                    let _ = fs::remove_file(&candidate);
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "Временный XML-файл задачи автозагрузки был изменён извне",
                    ));
                }

                return Ok((candidate, read_file));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Не удалось создать временный XML-файл задачи автозагрузки",
    ))
}

pub(super) fn is_valid_account_component(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '\'' | '&' | '/' | '\\'))
}

#[cfg(windows)]
#[link(name = "secur32")]
extern "system" {
    // EXTENDED_NAME_FORMAT::NameSamCompatible = 2 ("DOMAIN\\User"); returns Win32 BOOLEAN (u8).
    fn GetUserNameExW(name_format: i32, lp_name_buffer: *mut u16, n_size: *mut u32) -> u8;
}

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    fn GetUserNameW(lp_buffer: *mut u16, pcb_buffer: *mut u32) -> i32;
}

pub(super) fn current_windows_user_id() -> Option<String> {
    #[cfg(windows)]
    {
        const NAME_SAM_COMPATIBLE: i32 = 2;

        // 1. Prefer kernel-backed DOMAIN\User via GetUserNameExW (never trusts mutable env vars).
        let mut sam_buf = [0u16; 514];
        let mut sam_len = sam_buf.len() as u32;
        // SAFETY: Valid stack UTF-16 buffer with matching length passed to GetUserNameExW.
        let sam_ok = unsafe { GetUserNameExW(NAME_SAM_COMPATIBLE, sam_buf.as_mut_ptr(), &mut sam_len) };
        if sam_ok != 0 && sam_len > 0 && (sam_len as usize) <= sam_buf.len() {
            let raw = String::from_utf16_lossy(&sam_buf[..(sam_len as usize)]);
            let trimmed = raw.trim_end_matches('\0').trim();
            if let Some((domain, user)) = trimmed.split_once('\\') {
                if is_valid_account_component(domain) && is_valid_account_component(user) {
                    return Some(format!("{}\\{}", domain, user));
                }
            } else if is_valid_account_component(trimmed) {
                return Some(trimmed.to_string());
            }
        }

        // 2. Fallback to kernel-backed GetUserNameW (account name only, still zero env-var trust).
        let mut buf = [0u16; 257];
        let mut len = buf.len() as u32;
        // SAFETY: Valid stack UTF-16 buffer with matching length passed to GetUserNameW.
        let ok = unsafe { GetUserNameW(buf.as_mut_ptr(), &mut len) };
        if ok != 0 && len > 1 && (len as usize) <= buf.len() {
            let raw = String::from_utf16_lossy(&buf[..(len as usize - 1)]);
            let trimmed = raw.trim_end_matches('\0').trim();
            if is_valid_account_component(trimmed) {
                return Some(trimmed.to_string());
            }
        }
    }

    None
}

/// Returns the kernel-verified Windows directory via `GetSystemWindowsDirectoryW`,
/// never trusting the caller-controllable `SystemRoot` environment variable.
pub(crate) fn windows_directory() -> PathBuf {
    let mut buf = [0u16; 260];
    // SAFETY: GetSystemWindowsDirectoryW writes at most `buf.len()` UTF-16 units.
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
    if len > 0 && len < buf.len() {
        return PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    }
    PathBuf::from(r"C:\Windows")
}

/// Returns the kernel-verified System32 directory via `GetSystemDirectoryW`,
/// never trusting the caller-controllable `SystemRoot` or `PATH` environment variables.
pub(crate) fn system32_directory() -> PathBuf {
    let mut buf = [0u16; 260];
    // SAFETY: GetSystemDirectoryW writes at most `buf.len()` UTF-16 units.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if len > 0 && len < buf.len() {
        return PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    }
    PathBuf::from(r"C:\Windows\System32")
}

/// Resolves `schtasks.exe` strictly inside the kernel-verified System32 directory
/// via `GetSystemDirectoryW` to prevent elevated `SystemRoot` environment hijacking.
pub(super) fn schtasks_path() -> PathBuf {
    system32_directory().join("schtasks.exe")
}

pub(super) fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(super) fn build_autostart_task_xml(
    exe_path: &str,
    work_dir: &str,
    user_id: Option<&str>,
    elevated: bool,
) -> String {
    let escaped_exe = escape_xml(exe_path);
    let working_dir_tag = if work_dir.is_empty() {
        String::new()
    } else {
        format!(
            "\n      <WorkingDirectory>{}</WorkingDirectory>",
            escape_xml(work_dir)
        )
    };
    let (trigger_user_tag, principal_user_tag) = match user_id {
        Some(uid) => {
            let escaped_uid = escape_xml(uid);
            (
                format!("\n      <UserId>{}</UserId>", escaped_uid),
                format!("\n      <UserId>{}</UserId>", escaped_uid),
            )
        }
        None => (String::new(), String::new()),
    };
    let run_level = if elevated {
        "HighestAvailable"
    } else {
        "LeastPrivilege"
    };

    let autostart_delay = AUTOSTART_TASK_DELAY;
    let autostart_arg = AUTOSTART_ARG;

    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Easilith autostart</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>{trigger_user_tag}
      <Delay>{autostart_delay}</Delay>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">{principal_user_tag}
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>{run_level}</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>&quot;{escaped_exe}&quot;</Command>
      <Arguments>{autostart_arg}</Arguments>{working_dir_tag}
    </Exec>
  </Actions>
</Task>
"#
    )
}

pub(super) fn encode_utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.push(0xFF);
    bytes.push(0xFE);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

