use super::apply::{resolve_update_staging_dir, StagedKind};
use super::release::{is_newer_version, parse_github_release_json};
use super::verify::{
    decode_checksum_text, is_installer_asset_name, is_portable_zip_asset_name,
    parse_sha256_for_asset, verify_staged_file_header, Sha256Hasher,
};
use super::{
    post_daemon_msg, unix_secs_now, ReleaseInfo, UpdaterInternal, DOWNLOAD_CHUNK_BYTES,
    GITHUB_LATEST_API_URL, MAX_API_JSON_BYTES, MAX_EXE_BYTES, MAX_REDIRECTS,
    MAX_SHA256_FILE_BYTES, MIN_EXE_BYTES, PROGRESS_NOTIFY_INTERVAL, WM_APP_UPDATE_STATE,
};
#[cfg(windows)]
use super::FILE_FLAG_OPEN_REPARSE_POINT;
use crate::config::reject_symlink_path;
use crate::ipc::UpdatePhase;
use crate::ui_common::to_wide;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::mem::size_of;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Queries GitHub Releases `/latest` and returns `Ok(Some(ReleaseInfo))` if a newer
/// stable release with a valid `.exe` asset is found, or `Ok(None)` if up-to-date.
pub(super) fn fetch_latest_release(current_version: &str) -> Result<Option<ReleaseInfo>, String> {
    let body = winhttp_get_bytes(GITHUB_LATEST_API_URL, MAX_API_JSON_BYTES, true)?;
    let text = std::str::from_utf8(&body)
        .map_err(|_| "Ответ GitHub API не является корректным UTF-8.".to_string())?;
    let rel = parse_github_release_json(text)?;
    if rel.draft || rel.prerelease {
        return Ok(None);
    }
    if is_newer_version(&rel.version, current_version) {
        Ok(Some(rel))
    } else {
        Ok(None)
    }
}

pub(super) fn download_and_verify_release(
    rel: &ReleaseInfo,
    inner: &Arc<Mutex<UpdaterInternal>>,
    hwnd_raw: isize,
) -> Result<(PathBuf, String), String> {
    // Require a published SHA-256 checksum asset for every auto-update release.
    let sha_url = rel.sha256_url.as_deref().ok_or_else(|| {
        "В релизе отсутствует файл контрольной суммы SHA-256 (.sha256). Автообновление отклонено из соображений безопасности.".to_string()
    })?;

    let stage_dir = resolve_update_staging_dir()
        .ok_or_else(|| "Не удалось определить каталог временных файлов обновления.".to_string())?;
    reject_symlink_path(&stage_dir, "Небезопасный путь к каталогу обновлений")
        .map_err(|e| e.to_string())?;
    fs::create_dir_all(&stage_dir)
        .map_err(|e| format!("Не удалось создать каталог обновлений: {}", e))?;
    reject_symlink_path(&stage_dir, "Каталог обновлений содержит ссылку")
        .map_err(|e| e.to_string())?;

    let sha_bytes = winhttp_get_bytes(sha_url, MAX_SHA256_FILE_BYTES, false)?;
    let sha_text = decode_checksum_text(&sha_bytes)?;
    let expected_sha256 = parse_sha256_for_asset(&sha_text, &rel.exe_name)
        .ok_or_else(|| "Не удалось найти хеш SHA-256 для скачиваемого файла обновления.".to_string())?;

    let asset_lower = rel.exe_name.to_ascii_lowercase();
    let staged_kind = if is_portable_zip_asset_name(&asset_lower) {
        StagedKind::PortableZip
    } else if is_installer_asset_name(&asset_lower) {
        StagedKind::InstallerExe
    } else {
        StagedKind::RawExe
    };
    let staged_name = match staged_kind {
        StagedKind::PortableZip => format!(
            "easilith_update_portable_{}_{}.zip",
            std::process::id(),
            unix_secs_now()
        ),
        StagedKind::InstallerExe => format!(
            "easilith_update_setup_{}_{}.exe",
            std::process::id(),
            unix_secs_now()
        ),
        StagedKind::RawExe => format!(
            "easilith_update_{}_{}.exe",
            std::process::id(),
            unix_secs_now()
        ),
    };
    let staged_path = stage_dir.join(staged_name);
    let _ = fs::remove_file(&staged_path);

    let mut hasher = Sha256Hasher::new()?;
    let download_res = winhttp_download_to_file(
        &rel.exe_url,
        &staged_path,
        &mut hasher,
        rel.exe_size,
        inner,
        hwnd_raw,
    );
    if let Err(err) = download_res {
        let _ = fs::remove_file(&staged_path);
        return Err(err);
    }

    if let Ok(mut g) = inner.lock() {
        g.snapshot.phase = UpdatePhase::Verifying;
    }
    post_daemon_msg(hwnd_raw, WM_APP_UPDATE_STATE);

    let actual_hex = match hasher.finish_hex() {
        Ok(hex) => hex,
        Err(err) => {
            let _ = fs::remove_file(&staged_path);
            return Err(err);
        }
    };
    if !actual_hex.eq_ignore_ascii_case(&expected_sha256) {
        let _ = fs::remove_file(&staged_path);
        return Err(format!(
            "Контрольная сумма SHA-256 не совпала (ожидалось {:.12}…, получено {:.12}…).",
            expected_sha256, actual_hex
        ));
    }

    let header_ok = match verify_staged_file_header(&staged_path, staged_kind) {
        Ok(ok) => ok,
        Err(err) => {
            let _ = fs::remove_file(&staged_path);
            return Err(err);
        }
    };
    if !header_ok {
        let _ = fs::remove_file(&staged_path);
        return Err(match staged_kind {
            StagedKind::PortableZip => "Скачанный файл не является корректным ZIP-архивом.".into(),
            StagedKind::InstallerExe => {
                "Скачанный файл не является корректным установщиком Windows.".into()
            }
            StagedKind::RawExe => "Скачанный файл не является корректным 64-битным приложением Windows.".into(),
        });
    }

    Ok((staged_path, expected_sha256))
}

// ============================================================================
// URL Validation & Native WinHTTP Client (HTTPS-only + strict host allowlist)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedHttpsUrl {
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

pub(crate) fn is_allowed_github_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "api.github.com"
            | "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

pub(crate) fn parse_allowed_https_url(raw: &str) -> Result<ParsedHttpsUrl, String> {
    let trimmed = raw.trim();
    if trimmed.len() > 4096 || trimmed.chars().any(|c| c.is_control()) {
        return Err("Некорректный URL обновления.".into());
    }
    let Some(rest) = (if trimmed.len() >= 8
        && trimmed.as_bytes()[..8].eq_ignore_ascii_case(b"https://")
    {
        Some(&trimmed[8..])
    } else {
        None
    }) else {
        return Err("Разрешены только защищённые HTTPS-адреса GitHub.".into());
    };

    let split_idx = rest
        .find(['/', '?', '#'])
        .unwrap_or(rest.len());
    let authority = &rest[..split_idx];
    let tail_with_frag = &rest[split_idx..];
    let tail = tail_with_frag
        .split_once('#')
        .map(|(before, _)| before)
        .unwrap_or(tail_with_frag);

    if authority.is_empty() || authority.contains('@') {
        return Err("Недопустимый заголовок хоста в URL обновления.".into());
    }

    let (host, port) = if let Some((h, p)) = authority.split_once(':') {
        let parsed_port = p
            .parse::<u16>()
            .map_err(|_| "Некорректный порт в URL обновления.".to_string())?;
        if parsed_port != 443 {
            return Err("Разрешён только стандартный порт HTTPS (443).".into());
        }
        (h, parsed_port)
    } else {
        (authority, 443u16)
    };

    if !is_allowed_github_host(host) {
        return Err(format!("Хост «{}» не входит в доверенный список GitHub.", host));
    }

    let path_and_query = if tail.is_empty() {
        "/".to_string()
    } else if tail.starts_with('/') {
        tail.to_string()
    } else {
        format!("/{}", tail)
    };

    Ok(ParsedHttpsUrl {
        host: host.to_string(),
        port,
        path_and_query,
    })
}

fn resolve_redirect_url(current: &ParsedHttpsUrl, location: &str) -> Result<ParsedHttpsUrl, String> {
    let loc = location.trim();
    if loc.len() >= 8 && loc.as_bytes()[..8].eq_ignore_ascii_case(b"https://") {
        return parse_allowed_https_url(loc);
    }
    if loc.len() >= 7 && loc.as_bytes()[..7].eq_ignore_ascii_case(b"http://") {
        return Err("Отклонён небезопасный редирект на HTTP.".into());
    }
    if loc.starts_with("//") {
        let combined = format!("https:{}", loc);
        return parse_allowed_https_url(&combined);
    }
    if loc.starts_with('/') {
        let combined = format!("https://{}{}", current.host, loc);
        return parse_allowed_https_url(&combined);
    }
    Err("Неподдерживаемый относительный редирект.".into())
}

#[cfg(windows)]
mod winhttp_ffi {
    use std::ffi::c_void;

    pub const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
    pub const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
    pub const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
    pub const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
    pub const WINHTTP_OPTION_REDIRECT_POLICY_NEVER: u32 = 0;
    pub const WINHTTP_QUERY_CONTENT_LENGTH: u32 = 5;
    pub const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    pub const WINHTTP_QUERY_LOCATION: u32 = 33;
    pub const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

    #[link(name = "winhttp")]
    extern "system" {
        pub fn WinHttpOpen(
            psz_agent_w: *const u16,
            dw_access_type: u32,
            psz_proxy_w: *const u16,
            psz_proxy_bypass_w: *const u16,
            dw_flags: u32,
        ) -> *mut c_void;
        pub fn WinHttpSetTimeouts(
            h_internet: *mut c_void,
            n_resolve_timeout: i32,
            n_connect_timeout: i32,
            n_send_timeout: i32,
            n_receive_timeout: i32,
        ) -> i32;
        pub fn WinHttpConnect(
            h_session: *mut c_void,
            pswz_server_name: *const u16,
            n_server_port: u16,
            dw_reserved: u32,
        ) -> *mut c_void;
        pub fn WinHttpOpenRequest(
            h_connect: *mut c_void,
            pwsz_verb: *const u16,
            pwsz_object_name: *const u16,
            pwsz_version: *const u16,
            pwsz_referrer: *const u16,
            ppwsz_accept_types: *const *const u16,
            dw_flags: u32,
        ) -> *mut c_void;
        pub fn WinHttpSetOption(
            h_internet: *mut c_void,
            dw_option: u32,
            lp_buffer: *const c_void,
            dw_buffer_length: u32,
        ) -> i32;
        pub fn WinHttpSendRequest(
            h_request: *mut c_void,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            lp_optional: *const c_void,
            dw_optional_length: u32,
            dw_total_length: u32,
            dw_context: usize,
        ) -> i32;
        pub fn WinHttpReceiveResponse(h_request: *mut c_void, lp_reserved: *mut c_void) -> i32;
        pub fn WinHttpQueryHeaders(
            h_request: *mut c_void,
            dw_info_level: u32,
            pwsz_name: *const u16,
            lp_buffer: *mut c_void,
            lpdw_buffer_length: *mut u32,
            lpdw_index: *mut u32,
        ) -> i32;
        pub fn WinHttpReadData(
            h_request: *mut c_void,
            lp_buffer: *mut c_void,
            dw_number_of_bytes_to_read: u32,
            lpdw_number_of_bytes_read: *mut u32,
        ) -> i32;
        pub fn WinHttpCloseHandle(h_internet: *mut c_void) -> i32;
    }

    pub struct Handle(*mut c_void);

    impl Handle {
        pub fn new(raw: *mut c_void) -> Option<Self> {
            if raw.is_null() {
                None
            } else {
                Some(Self(raw))
            }
        }
        #[inline]
        pub fn raw(&self) -> *mut c_void {
            self.0
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
                self.0 = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(windows)]
fn winhttp_open_session() -> Result<winhttp_ffi::Handle, String> {
    use winhttp_ffi::*;
    let agent = to_wide(&format!("Easilith/{}", env!("CARGO_PKG_VERSION")));
    let raw = unsafe {
        let h = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if h.is_null() {
            WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        } else {
            h
        }
    };
    let handle = Handle::new(raw)
        .ok_or_else(|| "Не удалось инициализировать сетевую сессию WinHTTP.".to_string())?;
    unsafe {
        let _ = WinHttpSetTimeouts(handle.raw(), 10_000, 10_000, 15_000, 30_000);
    }
    Ok(handle)
}

#[cfg(windows)]
fn winhttp_open_following_redirects(
    session: &winhttp_ffi::Handle,
    initial_url: &str,
    api_headers: bool,
) -> Result<(winhttp_ffi::Handle, winhttp_ffi::Handle, u64), String> {
    use winhttp_ffi::*;

    let mut current = parse_allowed_https_url(initial_url)?;
    let verb_get = to_wide("GET");
    let headers_w = if api_headers {
        Some(to_wide(
            "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n",
        ))
    } else {
        None
    };

    for _hop in 0..=MAX_REDIRECTS {
        let host_w = to_wide(&current.host);
        let path_w = to_wide(&current.path_and_query);
        let conn = Handle::new(unsafe {
            WinHttpConnect(session.raw(), host_w.as_ptr(), current.port, 0)
        })
        .ok_or_else(|| format!("Не удалось подключиться к {}.", current.host))?;

        let req = Handle::new(unsafe {
            WinHttpOpenRequest(
                conn.raw(),
                verb_get.as_ptr(),
                path_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        })
        .ok_or_else(|| "Не удалось создать HTTPS-запрос.".to_string())?;

        // Disable automatic redirects so every hop is validated against the HTTPS allowlist.
        let never_redirect = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        unsafe {
            let _ = WinHttpSetOption(
                req.raw(),
                WINHTTP_OPTION_REDIRECT_POLICY,
                (&never_redirect as *const u32).cast(),
                size_of::<u32>() as u32,
            );
        }

        let (hdr_ptr, hdr_len) = match headers_w.as_ref() {
            Some(h) => (h.as_ptr(), (h.len().saturating_sub(1)) as u32),
            None => (std::ptr::null(), 0u32),
        };

        let sent = unsafe {
            WinHttpSendRequest(req.raw(), hdr_ptr, hdr_len, std::ptr::null(), 0, 0, 0)
        };
        if sent == 0 {
            return Err("Не удалось отправить запрос на GitHub (проверьте интернет-соединение).".into());
        }
        if unsafe { WinHttpReceiveResponse(req.raw(), std::ptr::null_mut()) } == 0 {
            return Err("Сервер GitHub не ответил вовремя.".into());
        }

        let mut status_code: u32 = 0;
        let mut status_len: u32 = size_of::<u32>() as u32;
        let ok_status = unsafe {
            WinHttpQueryHeaders(
                req.raw(),
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                (&mut status_code as *mut u32).cast(),
                &mut status_len,
                std::ptr::null_mut(),
            )
        };
        if ok_status == 0 {
            return Err("Не удалось прочитать HTTP-статус ответа.".into());
        }

        if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            let mut loc_buf = vec![0u16; 4096];
            let mut loc_bytes = (loc_buf.len() * size_of::<u16>()) as u32;
            let ok_loc = unsafe {
                WinHttpQueryHeaders(
                    req.raw(),
                    WINHTTP_QUERY_LOCATION,
                    std::ptr::null(),
                    loc_buf.as_mut_ptr().cast(),
                    &mut loc_bytes,
                    std::ptr::null_mut(),
                )
            };
            if ok_loc == 0 {
                return Err("Сервер вернул перенаправление без корректного заголовка Location.".into());
            }
            let wchar_count = (loc_bytes as usize) / size_of::<u16>();
            let loc_raw = String::from_utf16_lossy(&loc_buf[..wchar_count.min(loc_buf.len())]);
            let loc = loc_raw.trim_matches('\0').trim();
            current = resolve_redirect_url(&current, loc)?;
            continue;
        }

        if status_code == 403 || status_code == 429 {
            return Err("Превышен лимит запросов GitHub API. Повторите позже.".into());
        }
        if status_code == 404 {
            return Err(if api_headers {
                "Опубликованных релизов пока не найдено.".into()
            } else {
                "Файл обновления не найден на сервере (HTTP 404).".into()
            });
        }
        if status_code != 200 {
            return Err(format!("GitHub вернул ошибку HTTP {}.", status_code));
        }

        let mut content_len_buf = [0u16; 32];
        let mut content_len_bytes = (content_len_buf.len() * size_of::<u16>()) as u32;
        let content_len = if unsafe {
            WinHttpQueryHeaders(
                req.raw(),
                WINHTTP_QUERY_CONTENT_LENGTH,
                std::ptr::null(),
                content_len_buf.as_mut_ptr().cast(),
                &mut content_len_bytes,
                std::ptr::null_mut(),
            )
        } != 0
        {
            let count = (content_len_bytes as usize) / size_of::<u16>();
            String::from_utf16_lossy(&content_len_buf[..count.min(content_len_buf.len())])
                .trim_matches('\0')
                .trim()
                .parse::<u64>()
                .unwrap_or(0)
        } else {
            0
        };

        return Ok((conn, req, content_len));
    }

    Err("Слишком много перенаправлений при обращении к GitHub.".into())
}

fn winhttp_get_bytes(url: &str, max_bytes: usize, api_headers: bool) -> Result<Vec<u8>, String> {
    #[cfg(windows)]
    {
        use winhttp_ffi::*;
        let session = winhttp_open_session()?;
        let (_conn, req, _content_len) =
            winhttp_open_following_redirects(&session, url, api_headers)?;

        let mut out = Vec::new();
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let mut read: u32 = 0;
            let ok = unsafe {
                WinHttpReadData(
                    req.raw(),
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                return Err("Ошибка чтения сетевого ответа от GitHub.".into());
            }
            if read == 0 {
                break;
            }
            let n = read as usize;
            if out.len().saturating_add(n) > max_bytes {
                return Err("Ответ сервера превышает допустимый размер.".into());
            }
            out.extend_from_slice(&buf[..n]);
        }
        Ok(out)
    }
    #[cfg(not(windows))]
    {
        let _ = (url, max_bytes, api_headers);
        Err("WinHTTP доступен только в Windows.".into())
    }
}

fn winhttp_download_to_file(
    url: &str,
    dst_path: &Path,
    hasher: &mut Sha256Hasher,
    expected_size: u64,
    inner: &Arc<Mutex<UpdaterInternal>>,
    hwnd_raw: isize,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        use winhttp_ffi::*;
        let session = winhttp_open_session()?;
        let (_conn, req, header_len) = winhttp_open_following_redirects(&session, url, false)?;
        let total_bytes = if header_len > 0 { header_len } else { expected_size };
        if total_bytes > MAX_EXE_BYTES {
            return Err("Размер файла обновления превышает лимит 128 МБ.".into());
        }

        if let Ok(mut g) = inner.lock() {
            g.snapshot.total_bytes = total_bytes;
        }
        post_daemon_msg(hwnd_raw, WM_APP_UPDATE_STATE);

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        let mut file = opts
            .open(dst_path)
            .map_err(|e| format!("Не удалось создать временный файл обновления: {}", e))?;

        let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
        let mut received: u64 = 0;
        let mut last_notify = Instant::now();

        loop {
            let mut read: u32 = 0;
            let ok = unsafe {
                WinHttpReadData(
                    req.raw(),
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                return Err("Соединение прервалось во время загрузки обновления.".into());
            }
            if read == 0 {
                break;
            }
            let n = read as usize;
            received = received.saturating_add(n as u64);
            if received > MAX_EXE_BYTES {
                return Err("Загруженный файл превышает лимит 128 МБ.".into());
            }
            let slice = &buf[..n];
            hasher.update(slice)?;
            file.write_all(slice)
                .map_err(|e| format!("Ошибка записи файла обновления на диск: {}", e))?;

            if last_notify.elapsed() >= PROGRESS_NOTIFY_INTERVAL {
                last_notify = Instant::now();
                if let Ok(mut g) = inner.lock() {
                    g.snapshot.downloaded_bytes = received;
                    g.snapshot.total_bytes = total_bytes.max(received);
                }
                post_daemon_msg(hwnd_raw, WM_APP_UPDATE_STATE);
            }
        }

        if received < MIN_EXE_BYTES {
            return Err("Скачанный файл слишком мал и не может быть обновлением Easilith.".into());
        }
        file.sync_all()
            .map_err(|e| format!("Ошибка сохранения файла обновления: {}", e))?;

        if let Ok(mut g) = inner.lock() {
            g.snapshot.downloaded_bytes = received;
            g.snapshot.total_bytes = total_bytes.max(received);
        }
        post_daemon_msg(hwnd_raw, WM_APP_UPDATE_STATE);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (url, dst_path, hasher, expected_size, inner, hwnd_raw);
        Err("WinHTTP доступен только в Windows.".into())
    }
}

