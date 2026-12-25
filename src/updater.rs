use crate::config::reject_symlink_path;
use crate::diag_log;
use crate::ipc::{UpdatePhase, UpdateStatusSnapshot};
use crate::ui_common::{to_wide, toast};
use std::collections::BTreeMap;
use std::ffi::{c_void, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::mem::size_of;
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const GITHUB_RELEASES_URL: &str = "https://github.com/aidsoul/easilith/releases";
pub const GITHUB_LATEST_API_URL: &str =
    "https://api.github.com/repos/aidsoul/easilith/releases/latest";
pub const UPDATE_CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;

/// Posted from background update threads to `daemon_hwnd` whenever `UpdateStatusSnapshot` changes.
pub const WM_APP_UPDATE_STATE: u32 = 0x8018;
/// Posted from the download/verify thread to `daemon_hwnd` when a verified staged binary is ready.
pub const WM_APP_UPDATE_APPLY_NOW: u32 = 0x8019;

const MAX_API_JSON_BYTES: usize = 512 * 1024;
const MAX_SHA256_FILE_BYTES: usize = 64 * 1024;
const MIN_EXE_BYTES: u64 = 256 * 1024;
const MIN_BUNDLE_PE_BYTES: u64 = 16 * 1024;
const MAX_EXE_BYTES: u64 = 128 * 1024 * 1024;
const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;
const PROGRESS_NOTIFY_INTERVAL: Duration = Duration::from_millis(120);
const MAX_REDIRECTS: usize = 6;
const BUNDLE_FILES: &[&str] = &[
    "easilith.exe",
    "easilith-editor.exe",
    "easilith-viewer.exe",
    "easilith_core.dll",
];

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_SHARE_READ_ONLY: u32 = 0x0000_0001;
#[cfg(windows)]
const FILE_SHARE_DELETE: u32 = 0x0000_0004;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    pub published_at: String,
    pub release_url: String,
    pub prerelease: bool,
    pub draft: bool,
    pub exe_name: String,
    pub exe_url: String,
    pub exe_size: u64,
    pub sha256_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyUpdateArgs {
    pub wait_pid: u32,
    /// Present in hardened v2 handoff (`--staged` + `--sha256`).
    /// `None` in legacy v1 handoff from older Easilith releases that launch the staged binary
    /// directly with `--apply-update --wait-pid <pid> --target <target> [--relaunch-settings]`.
    pub staged_exe: Option<PathBuf>,
    pub target_exe: PathBuf,
    pub expected_sha256: Option<String>,
    pub relaunch_settings: bool,
    pub de_elevate_relaunch: bool,
}

/// Parses CLI arguments following `--apply-update`.
/// Supports:
/// - Hardened v2 protocol: `--target` + `--staged` + valid 64-hex `--sha256`.
/// - Legacy v1 protocol (upgrading from older Easilith releases): `--target` only (neither
///   `--staged` nor `--sha256` provided), where the running `easilith_update_*.exe` is the staged file.
/// Rejects partial or malformed v2 arguments (e.g. `--staged` without valid `--sha256`).
pub fn parse_apply_update_cli<I>(iter: I) -> Option<ApplyUpdateArgs>
where
    I: IntoIterator<Item = OsString>,
{
    let mut args = iter.into_iter();
    let mut wait_pid: u32 = 0;
    let mut staged_exe: Option<PathBuf> = None;
    let mut target_exe: Option<PathBuf> = None;
    let mut expected_sha256: Option<String> = None;
    let mut saw_staged = false;
    let mut saw_sha256 = false;
    let mut relaunch_settings = false;
    let mut de_elevate_relaunch = false;

    while let Some(sub) = args.next() {
        let Some(flag) = sub.to_str() else {
            continue;
        };
        if flag.eq_ignore_ascii_case("--wait-pid") {
            wait_pid = args
                .next()
                .and_then(|v| v.to_str()?.parse::<u32>().ok())
                .unwrap_or(0);
        } else if flag.eq_ignore_ascii_case("--staged") {
            saw_staged = true;
            staged_exe = args
                .next()
                .filter(|v| !v.is_empty())
                .map(PathBuf::from);
        } else if flag.eq_ignore_ascii_case("--target") {
            target_exe = args
                .next()
                .filter(|v| !v.is_empty())
                .map(PathBuf::from);
        } else if flag.eq_ignore_ascii_case("--sha256") {
            saw_sha256 = true;
            expected_sha256 = args
                .next()
                .and_then(|v| v.to_str().map(|s| s.trim().to_ascii_lowercase()))
                .filter(|s| is_hex_sha256(s));
        } else if flag.eq_ignore_ascii_case("--relaunch-settings") {
            relaunch_settings = true;
        } else if flag.eq_ignore_ascii_case("--de-elevate") {
            de_elevate_relaunch = true;
        }
    }

    let target_exe = target_exe?;
    if saw_staged || saw_sha256 {
        let staged = staged_exe?;
        let sha256 = expected_sha256?;
        return Some(ApplyUpdateArgs {
            wait_pid,
            staged_exe: Some(staged),
            target_exe,
            expected_sha256: Some(sha256),
            relaunch_settings,
            de_elevate_relaunch,
        });
    }

    Some(ApplyUpdateArgs {
        wait_pid,
        staged_exe: None,
        target_exe,
        expected_sha256: None,
        relaunch_settings,
        de_elevate_relaunch,
    })
}

#[derive(Default)]
struct UpdaterInternal {
    snapshot: UpdateStatusSnapshot,
    release: Option<ReleaseInfo>,
    staged_path: Option<PathBuf>,
    staged_sha256: Option<String>,
    relaunch_settings: bool,
    worker_active: bool,
    apply_in_progress: bool,
    pending_check_ts: Option<u64>,
    last_toast_version: String,
}

pub struct UpdateManager {
    daemon_hwnd_raw: isize,
    inner: Arc<Mutex<UpdaterInternal>>,
}

impl UpdateManager {
    pub fn new(daemon_hwnd: HWND) -> Self {
        Self {
            daemon_hwnd_raw: daemon_hwnd.0 as isize,
            inner: Arc::new(Mutex::new(UpdaterInternal::default())),
        }
    }

    pub fn snapshot(&self) -> UpdateStatusSnapshot {
        self.inner
            .lock()
            .map(|g| g.snapshot.clone())
            .unwrap_or_default()
    }

    pub fn take_pending_check_timestamp(&self) -> Option<u64> {
        self.inner
            .lock()
            .ok()
            .and_then(|mut g| g.pending_check_ts.take())
    }

    pub fn mark_skip_version(&self, version: &str) -> UpdateStatusSnapshot {
        let trimmed = normalize_version_str(version);
        let mut changed = false;
        let snap = if let Ok(mut g) = self.inner.lock() {
            if !trimmed.is_empty() && g.snapshot.available_version.eq_ignore_ascii_case(&trimmed) {
                g.snapshot = UpdateStatusSnapshot {
                    phase: UpdatePhase::UpToDate,
                    checked_at_unix: g.snapshot.checked_at_unix,
                    ..Default::default()
                };
                g.release = None;
                g.staged_path = None;
                g.staged_sha256 = None;
                changed = true;
            }
            g.snapshot.clone()
        } else {
            UpdateStatusSnapshot::default()
        };
        if changed {
            post_daemon_msg(self.daemon_hwnd_raw, WM_APP_UPDATE_STATE);
        }
        snap
    }

    pub fn take_ready_to_apply(&self) -> Option<(PathBuf, String, bool)> {
        let mut g = self.inner.lock().ok()?;
        if g.snapshot.phase != UpdatePhase::ReadyToApply || g.apply_in_progress {
            return None;
        }
        let path = g.staged_path.clone()?;
        let sha256 = g.staged_sha256.clone()?;
        if !is_hex_sha256(&sha256) {
            return None;
        }
        g.apply_in_progress = true;
        Some((path, sha256, g.relaunch_settings))
    }

    pub fn revert_apply_error(&self, err_msg: String) {
        if let Ok(mut g) = self.inner.lock() {
            g.apply_in_progress = false;
            g.snapshot.phase = UpdatePhase::Error;
            g.snapshot.error = err_msg;
        }
        post_daemon_msg(self.daemon_hwnd_raw, WM_APP_UPDATE_STATE);
    }

    pub fn start_check(
        &self,
        current_version: &str,
        skipped_version: &str,
        silent_background: bool,
    ) {
        {
            let Ok(mut g) = self.inner.lock() else {
                return;
            };
            if g.worker_active || g.apply_in_progress {
                return;
            }
            g.worker_active = true;
            if !silent_background || g.snapshot.phase != UpdatePhase::Available {
                g.snapshot.phase = UpdatePhase::Checking;
                g.snapshot.error.clear();
            }
        }
        if !silent_background {
            post_daemon_msg(self.daemon_hwnd_raw, WM_APP_UPDATE_STATE);
        }

        let inner = Arc::clone(&self.inner);
        let hwnd_raw = self.daemon_hwnd_raw;
        let current = current_version.to_string();
        let skipped = skipped_version.to_string();

        let spawn_res = thread::Builder::new()
            .name("easilith-update-check".into())
            .spawn(move || {
                let checked_at = unix_secs_now();
                match fetch_latest_release(&current) {
                    Ok(Some(rel)) => {
                        let skip_match = !skipped.trim().is_empty()
                            && normalize_version_str(&skipped)
                                .eq_ignore_ascii_case(&rel.version);

                        let show_toast = if let Ok(mut g) = inner.lock() {
                            g.worker_active = false;
                            g.pending_check_ts = Some(checked_at);
                            g.staged_path = None;
                            g.staged_sha256 = None;
                            if silent_background && skip_match {
                                g.release = None;
                                g.snapshot = UpdateStatusSnapshot {
                                    phase: UpdatePhase::UpToDate,
                                    checked_at_unix: checked_at,
                                    ..Default::default()
                                };
                                false
                            } else {
                                g.snapshot = UpdateStatusSnapshot {
                                    phase: UpdatePhase::Available,
                                    checked_at_unix: checked_at,
                                    available_version: rel.version.clone(),
                                    published_at: rel.published_at.clone(),
                                    release_url: rel.release_url.clone(),
                                    exe_name: rel.exe_name.clone(),
                                    exe_size: rel.exe_size,
                                    has_sha256: rel.sha256_url.is_some(),
                                    sha256_verified: false,
                                    downloaded_bytes: 0,
                                    total_bytes: rel.exe_size,
                                    error: String::new(),
                                };
                                let should_toast = silent_background
                                    && !skip_match
                                    && !g.last_toast_version.eq_ignore_ascii_case(&rel.version);
                                if should_toast {
                                    g.last_toast_version = rel.version.clone();
                                }
                                g.release = Some(rel.clone());
                                should_toast
                            }
                        } else {
                            false
                        };

                        if show_toast {
                            let details = if rel.sha256_url.is_some() {
                                "Нажмите на уведомление, чтобы открыть «Система» и установить обновление (SHA-256)."
                            } else {
                                "В релизе нет файла SHA-256 — откройте «Система», чтобы перейти на GitHub."
                            };
                            toast::notify_background_toast(
                                &toast::toast_update(&format!("v{}", rel.version), details)
                                    .with_action(toast::ToastAction::OpenUpdates)
                                    .with_duration_ms(10_000),
                            );
                        }
                    }
                    Ok(None) => {
                        if let Ok(mut g) = inner.lock() {
                            g.worker_active = false;
                            g.pending_check_ts = Some(checked_at);
                            g.release = None;
                            g.staged_path = None;
                            g.staged_sha256 = None;
                            g.snapshot = UpdateStatusSnapshot {
                                phase: UpdatePhase::UpToDate,
                                checked_at_unix: checked_at,
                                ..Default::default()
                            };
                        }
                    }
                    Err(err) => {
                        diag_log::log_warn("updater", format!("Update check failed: {}", err));
                        if let Ok(mut g) = inner.lock() {
                            g.worker_active = false;
                            if silent_background {
                                if g.snapshot.phase == UpdatePhase::Checking {
                                    g.snapshot.phase = UpdatePhase::Idle;
                                }
                            } else {
                                g.snapshot.phase = UpdatePhase::Error;
                                g.snapshot.error = err;
                            }
                        }
                    }
                }
                post_daemon_msg(hwnd_raw, WM_APP_UPDATE_STATE);
            });

        if spawn_res.is_err() {
            if let Ok(mut g) = self.inner.lock() {
                g.worker_active = false;
                if !silent_background {
                    g.snapshot.phase = UpdatePhase::Error;
                    g.snapshot.error = "Не удалось запустить поток проверки обновлений.".into();
                }
            }
            post_daemon_msg(self.daemon_hwnd_raw, WM_APP_UPDATE_STATE);
        }
    }

    pub fn start_install(&self, relaunch_settings: bool) {
        let release = {
            let Ok(mut g) = self.inner.lock() else {
                return;
            };
            if g.worker_active || g.apply_in_progress {
                return;
            }
            g.relaunch_settings = relaunch_settings;
            if g.snapshot.phase == UpdatePhase::ReadyToApply {
                if let (Some(path), Some(sha)) = (g.staged_path.as_ref(), g.staged_sha256.as_deref())
                {
                    if path.is_file() && is_hex_sha256(sha) {
                        post_daemon_msg(self.daemon_hwnd_raw, WM_APP_UPDATE_APPLY_NOW);
                        return;
                    }
                }
            }
            let Some(rel) = g.release.clone() else {
                g.snapshot.phase = UpdatePhase::Error;
                g.snapshot.error = "Нет данных о доступном обновлении. Проверьте ещё раз.".into();
                drop(g);
                post_daemon_msg(self.daemon_hwnd_raw, WM_APP_UPDATE_STATE);
                return;
            };
            g.worker_active = true;
            g.staged_path = None;
            g.staged_sha256 = None;
            g.snapshot.phase = UpdatePhase::Downloading;
            g.snapshot.downloaded_bytes = 0;
            g.snapshot.total_bytes = rel.exe_size;
            g.snapshot.sha256_verified = false;
            g.snapshot.error.clear();
            rel
        };

        post_daemon_msg(self.daemon_hwnd_raw, WM_APP_UPDATE_STATE);

        let inner = Arc::clone(&self.inner);
        let hwnd_raw = self.daemon_hwnd_raw;

        let spawn_res = thread::Builder::new()
            .name("easilith-update-dl".into())
            .spawn(move || {
                match download_and_verify_release(&release, &inner, hwnd_raw) {
                    Ok((staged_path, verified_sha256)) => {
                        if let Ok(mut g) = inner.lock() {
                            g.worker_active = false;
                            g.staged_path = Some(staged_path);
                            g.staged_sha256 = Some(verified_sha256);
                            g.snapshot.phase = UpdatePhase::ReadyToApply;
                            g.snapshot.sha256_verified = true;
                            g.snapshot.error.clear();
                        }
                        post_daemon_msg(hwnd_raw, WM_APP_UPDATE_STATE);
                        post_daemon_msg(hwnd_raw, WM_APP_UPDATE_APPLY_NOW);
                    }
                    Err(err) => {
                        diag_log::log_error("updater", format!("Update download/verify failed: {}", err));
                        if let Ok(mut g) = inner.lock() {
                            g.worker_active = false;
                            g.staged_path = None;
                            g.staged_sha256 = None;
                            g.snapshot.phase = UpdatePhase::Error;
                            g.snapshot.error = err;
                        }
                        post_daemon_msg(hwnd_raw, WM_APP_UPDATE_STATE);
                    }
                }
            });

        if spawn_res.is_err() {
            if let Ok(mut g) = self.inner.lock() {
                g.worker_active = false;
                g.snapshot.phase = UpdatePhase::Error;
                g.snapshot.error = "Не удалось запустить поток загрузки обновления.".into();
            }
            post_daemon_msg(self.daemon_hwnd_raw, WM_APP_UPDATE_STATE);
        }
    }
}

#[inline]
fn post_daemon_msg(hwnd_raw: isize, msg: u32) {
    if hwnd_raw == 0 {
        return;
    }
    #[cfg(windows)]
    unsafe {
        let _ = PostMessageW(HWND(hwnd_raw as *mut _), msg, WPARAM(0), LPARAM(0));
    }
}

#[inline]
pub fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[inline]
pub fn should_run_daily_check(auto_check: bool, last_check_unix: u64, now_unix: u64) -> bool {
    if !auto_check || now_unix == 0 {
        return false;
    }
    if last_check_unix == 0 || last_check_unix > now_unix {
        return true;
    }
    now_unix.saturating_sub(last_check_unix) >= UPDATE_CHECK_INTERVAL_SECS
}

/// Cleans up leftover `.old` / staging update artifacts from previous updates on daemon startup.
pub fn cleanup_stale_update_artifacts() {
    if let Ok(exe_path) = crate::ui_common::resolve_app_exe() {
        if let Some(dir) = exe_path.parent() {
            for &name in BUNDLE_FILES {
                let target = dir.join(name);
                let old_path = make_old_backup_path(&target);
                if fs::symlink_metadata(&old_path).is_ok()
                    && reject_symlink_path(&old_path, "Refusing symlink cleanup").is_ok()
                {
                    let _ = fs::remove_file(&old_path);
                }
                let old_prefix = format!("{}.old.", name);
                cleanup_temp_files_in_dir_ci(dir, &old_prefix);
            }
            cleanup_temp_files_in_dir(dir, ".easilith_new_");
            cleanup_temp_files_in_dir(dir, ".easilith_setup_");
        }
    }
    if let Some(stage_dir) = resolve_update_staging_dir() {
        if reject_symlink_path(&stage_dir, "Refusing symlink cleanup").is_ok() {
            cleanup_temp_files_in_dir(&stage_dir, "easilith_update_");
            cleanup_temp_dirs_in_dir(&stage_dir, "easilith_extract_");
        }
    }
}

fn cleanup_temp_dirs_in_dir(dir: &Path, prefix: &str) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with(prefix) {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
}

fn cleanup_temp_files_in_dir(dir: &Path, prefix: &str) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with(prefix) {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.is_file() && !meta.file_type().is_symlink() {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

fn cleanup_temp_files_in_dir_ci(dir: &Path, prefix: &str) {
    let prefix_lower = prefix.to_ascii_lowercase();
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_lower = name.to_string_lossy().to_ascii_lowercase();
        if !name_lower.starts_with(&prefix_lower) {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.is_file() && !meta.file_type().is_symlink() {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

fn make_old_backup_path(target_exe: &Path) -> PathBuf {
    let mut os = target_exe.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

fn make_unique_old_backup_path(target_exe: &Path) -> PathBuf {
    let mut os = target_exe.as_os_str().to_os_string();
    os.push(format!(".old.{}", std::process::id()));
    PathBuf::from(os)
}

fn resolve_update_staging_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::FOLDERID_LocalAppData;
        if let Some(local) = crate::config::query_known_folder_path(&FOLDERID_LocalAppData) {
            return Some(local.join("Easilith").join("updates"));
        }
    }
    crate::config::resolve_appdata_config_path("updates")
}

/// Checks if `<exe_dir>` is writable by the current user token without UAC elevation.
pub fn is_target_dir_writable(target_exe: &Path) -> bool {
    let Some(dir) = target_exe.parent() else {
        return false;
    };
    if reject_symlink_path(dir, "Refusing symlink target dir").is_err() {
        return false;
    }
    let probe = dir.join(format!(".easilith_write_probe_{}.tmp", std::process::id()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(windows)]
    opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    match opts.open(&probe) {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Launches the currently installed trusted executable with `--apply-update`, automatically
/// requesting UAC (`runas`) only when `<target_exe>` resides in a directory that denies write access.
/// Elevating `target_exe` instead of the user-writable `staged_path` closes the pre-UAC TOCTOU swap
/// window; the updater then opens `staged_path` with `FILE_SHARE_READ` only and re-verifies SHA-256
/// and PE64 headers in a single locked streaming pass before replacing `target_exe`.
pub fn spawn_apply_update(
    staged_path: &Path,
    target_exe: &Path,
    expected_sha256: &str,
    daemon_pid: u32,
    relaunch_settings: bool,
) -> Result<(), String> {
    if !is_hex_sha256(expected_sha256) {
        return Err("Отсутствует корректная контрольная сумма SHA-256 для установки обновления.".into());
    }
    reject_symlink_path(staged_path, "Небезопасный путь к загруженному файлу обновления")
        .map_err(|e| e.to_string())?;
    reject_symlink_path(target_exe, "Небезопасный путь к текущему исполняемому файлу")
        .map_err(|e| e.to_string())?;

    let needs_elevation = !is_target_dir_writable(target_exe);
    if !needs_elevation {
        let mut cmd = Command::new(target_exe);
        cmd.arg("--apply-update")
            .arg("--wait-pid")
            .arg(daemon_pid.to_string())
            .arg("--staged")
            .arg(staged_path)
            .arg("--target")
            .arg(target_exe)
            .arg("--sha256")
            .arg(expected_sha256);
        if relaunch_settings {
            cmd.arg("--relaunch-settings");
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map(|_| ())
            .map_err(|e| format!("Не удалось запустить установщик обновления: {}", e))
    } else {
        #[cfg(windows)]
        {
            let de_elevate_relaunch = !crate::ipc::is_process_elevated();
            launch_elevated_apply_update(
                staged_path,
                target_exe,
                expected_sha256,
                daemon_pid,
                relaunch_settings,
                de_elevate_relaunch,
            )
        }
        #[cfg(not(windows))]
        {
            Err("Нет прав записи в каталог программы.".into())
        }
    }
}

#[cfg(windows)]
fn quote_win32_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in s.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

#[cfg(windows)]
fn launch_elevated_apply_update(
    staged_path: &Path,
    target_exe: &Path,
    expected_sha256: &str,
    daemon_pid: u32,
    relaunch_settings: bool,
    de_elevate_relaunch: bool,
) -> Result<(), String> {
    use windows::Win32::Foundation::GetLastError;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    let mut params = format!(
        "--apply-update --wait-pid {} --staged {} --target {} --sha256 {}",
        daemon_pid,
        quote_win32_arg(&staged_path.to_string_lossy()),
        quote_win32_arg(&target_exe.to_string_lossy()),
        expected_sha256,
    );
    if relaunch_settings {
        params.push_str(" --relaunch-settings");
    }
    if de_elevate_relaunch {
        params.push_str(" --de-elevate");
    }

    // Elevate the trusted installed `target_exe` (never the user-writable `staged_path`).
    let verb = to_wide("runas");
    let file = to_wide(&target_exe.to_string_lossy());
    let args = to_wide(&params);

    let res = unsafe {
        ShellExecuteW(
            0,
            verb.as_ptr(),
            file.as_ptr(),
            args.as_ptr(),
            std::ptr::null(),
            0, // SW_HIDE
        )
    };
    if res > 32 {
        Ok(())
    } else {
        let err = unsafe { GetLastError().0 };
        if err == 1223 {
            Err("Обновление отменено в окне контроля учётных записей (UAC).".into())
        } else {
            Err(format!("Не удалось запросить права администратора (код {}).", res))
        }
    }
}

/// Logs and displays a visible error toast when `--apply-update` fails (including CLI errors).
pub fn report_apply_update_error(err: &str) {
    diag_log::log_error("updater", format!("Apply update failed: {}", err));
    toast::run_toast_blocking(
        toast::toast_error("Ошибка установки обновления", err).with_duration_ms(7_000),
    );
}

/// Runs inside the `--apply-update` child process:
/// waits for the old daemon to release handles/SQLite WAL, verifies and atomically swaps
/// `target_exe` from a locked handle to `staged_exe`, and relaunches `target_exe` at the
/// user's original privilege level.
pub fn run_apply_update_process(args: ApplyUpdateArgs) -> windows::core::Result<()> {
    if let Err(err) = apply_update_inner(&args) {
        report_apply_update_error(&err);
    }
    Ok(())
}

fn is_legacy_staged_self(path: &Path) -> bool {
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = file_name.to_ascii_lowercase();
    if !lower.starts_with("easilith_update_") || !lower.ends_with(".exe") {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    let parent_is_updates = parent
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("updates"));
    let grandparent_is_easilith = parent
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("easilith"));
    parent_is_updates && grandparent_is_easilith
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StagedKind {
    RawExe,
    PortableZip,
    InstallerExe,
}

fn classify_staged_path(path: &Path) -> Option<StagedKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if ext == "zip" {
        return Some(StagedKind::PortableZip);
    }
    if ext == "exe" {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if name.starts_with("easilith_update_setup_")
            || name.contains("setup")
            || name.contains("installer")
        {
            return Some(StagedKind::InstallerExe);
        }
        return Some(StagedKind::RawExe);
    }
    None
}

fn is_installed_via_inno(dir: &Path) -> bool {
    let unins_exe = dir.join("unins000.exe");
    let unins_dat = dir.join("unins000.dat");
    let is_regular_non_symlink = |p: &Path| -> bool {
        reject_symlink_path(p, "symlink").is_ok()
            && fs::symlink_metadata(p)
                .map(|m| m.is_file() && !m.file_type().is_symlink())
                .unwrap_or(false)
    };
    is_regular_non_symlink(&unins_exe) && is_regular_non_symlink(&unins_dat)
}

fn is_current_install_inno() -> bool {
    crate::ui_common::resolve_app_exe()
        .ok()
        .and_then(|p| p.parent().map(is_installed_via_inno))
        .unwrap_or(false)
}

fn apply_update_inner(args: &ApplyUpdateArgs) -> Result<(), String> {
    let (staged_exe, expected_sha256, is_self_staged) =
        match (&args.staged_exe, &args.expected_sha256) {
            (Some(staged), Some(sha)) => {
                if !is_hex_sha256(sha) {
                    return Err("Передан некорректный хеш SHA-256 обновления.".into());
                }
                (staged.clone(), Some(sha.as_str()), false)
            }
            (None, None) => {
                // Backward-compatible legacy v1 protocol: older Easilith releases launch the
                // downloaded `easilith_update_*.exe` directly with `--wait-pid` and `--target`.
                let current_exe = std::env::current_exe().map_err(|e| {
                    format!("Не удалось определить путь установщика обновления: {}", e)
                })?;
                if !is_legacy_staged_self(&current_exe) {
                    return Err(
                        "Запуск установки обновления без параметров --staged/--sha256 разрешён только из загруженного файла обновления.".into(),
                    );
                }
                (current_exe, None, true)
            }
            _ => {
                return Err("Переданы неполные параметры проверки обновления (--staged / --sha256).".into());
            }
        };

    let target_exe = &args.target_exe;
    let Some(staged_kind) = classify_staged_path(&staged_exe).filter(|_| staged_exe.is_absolute())
    else {
        return Err("Путь к загруженному файлу обновления должен быть абсолютным путём к .exe или .zip.".into());
    };
    if !target_exe.is_absolute()
        || !target_exe
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err("Целевой путь обновления должен быть абсолютным путём к .exe.".into());
    }
    reject_symlink_path(&staged_exe, "Отклонено чтение staged-файла через символическую ссылку")
        .map_err(|e| e.to_string())?;
    reject_symlink_path(target_exe, "Отклонена замена через символическую ссылку")
        .map_err(|e| e.to_string())?;

    let same_target = staged_exe == *target_exe
        || matches!(
            (fs::canonicalize(&staged_exe), fs::canonicalize(target_exe)),
            (Ok(a), Ok(b)) if a == b
        );
    if same_target {
        return Err("Файл обновления не может совпадать с целевым исполняемым файлом.".into());
    }
    let target_dir = target_exe
        .parent()
        .ok_or_else(|| "Некорректный каталог целевого файла.".to_string())?;

    // Wait for the old daemon process to complete `shutdown_all()` and exit.
    wait_for_pid_exit(args.wait_pid, Duration::from_secs(15));
    wait_for_mutex_release("Local\\EasilithSingleInstanceMutex", Duration::from_secs(3));
    wait_for_mutex_release("Local\\EasilithSettingsInstanceMutex", Duration::from_secs(2));

    let relaunch_arg = if args.relaunch_settings {
        "--post-update-settings"
    } else {
        "--post-update"
    };

    match staged_kind {
        StagedKind::PortableZip => {
            apply_portable_zip_update(
                &staged_exe,
                target_dir,
                target_exe,
                expected_sha256,
                relaunch_arg,
                args.de_elevate_relaunch,
            )?;
        }
        StagedKind::InstallerExe => {
            apply_installer_update(
                &staged_exe,
                target_dir,
                expected_sha256,
                relaunch_arg,
                args.de_elevate_relaunch,
            )?;
        }
        StagedKind::RawExe => {
            apply_raw_exe_update(
                &staged_exe,
                target_dir,
                target_exe,
                expected_sha256,
                is_self_staged,
                relaunch_arg,
                args.de_elevate_relaunch,
            )?;
        }
    }

    Ok(())
}

fn apply_portable_zip_update(
    staged_zip: &Path,
    target_dir: &Path,
    target_exe: &Path,
    expected_sha256: Option<&str>,
    relaunch_arg: &str,
    de_elevate_relaunch: bool,
) -> Result<(), String> {
    let stage_dir = staged_zip
        .parent()
        .ok_or_else(|| "Некорректный каталог staged-архива.".to_string())?;
    let verified_zip = stage_dir.join(format!("easilith_update_verified_{}.zip", std::process::id()));
    let extract_dir = stage_dir.join(format!("easilith_extract_{}", std::process::id()));
    reject_symlink_path(&verified_zip, "Отклонён временный архив через символическую ссылку")
        .map_err(|e| e.to_string())?;
    reject_symlink_path(&extract_dir, "Отклонена папка распаковки через символическую ссылку")
        .map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&verified_zip);
    let _ = fs::remove_dir_all(&extract_dir);

    if let Err(err) = copy_and_verify_staged_file(
        staged_zip,
        &verified_zip,
        expected_sha256,
        false,
        StagedKind::PortableZip,
        MIN_EXE_BYTES,
    ) {
        let _ = fs::remove_file(&verified_zip);
        return Err(err);
    }

    fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Не удалось создать папку распаковки обновления: {}", e))?;
    if let Err(e) = reject_symlink_path(&extract_dir, "Небезопасный путь распаковки") {
        let _ = fs::remove_file(&verified_zip);
        let _ = fs::remove_dir_all(&extract_dir);
        return Err(e.to_string());
    }

    let tar_exe = crate::config::system32_directory().join("tar.exe");
    let mut cmd = Command::new(&tar_exe);
    cmd.arg("-xf")
        .arg(&verified_zip)
        .arg("-C")
        .arg(&extract_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output();
    let _ = fs::remove_file(&verified_zip);
    let output = match out {
        Ok(o) => o,
        Err(e) => {
            let _ = fs::remove_dir_all(&extract_dir);
            return Err(format!("Не удалось распаковать архив обновления (tar.exe): {}", e));
        }
    };
    if !output.status.success() {
        let _ = fs::remove_dir_all(&extract_dir);
        return Err("Архив обновления повреждён или не удалось его распаковать.".into());
    }

    // Copy and PE64-verify every bundle binary into `target_dir/.easilith_new_*` before swapping.
    let mut staged_pairs: Vec<(String, PathBuf, PathBuf)> = Vec::with_capacity(BUNDLE_FILES.len());
    for &name in BUNDLE_FILES {
        let src = extract_dir.join(name);
        let meta = match fs::symlink_metadata(&src) {
            Ok(m) => m,
            Err(_) => {
                cleanup_staged_pairs(&staged_pairs);
                let _ = fs::remove_dir_all(&extract_dir);
                return Err(format!("В архиве обновления отсутствует обязательный файл {}.", name));
            }
        };
        if !meta.is_file() || meta.file_type().is_symlink() {
            cleanup_staged_pairs(&staged_pairs);
            let _ = fs::remove_dir_all(&extract_dir);
            return Err(format!("Небезопасная запись {} в архиве обновления.", name));
        }
        let temp_new = target_dir.join(format!(".easilith_new_{}_{}.tmp", std::process::id(), name));
        if let Err(e) = reject_symlink_path(&temp_new, "Отклонён временный путь через символическую ссылку") {
            cleanup_staged_pairs(&staged_pairs);
            let _ = fs::remove_dir_all(&extract_dir);
            return Err(e.to_string());
        }
        let _ = fs::remove_file(&temp_new);
        if let Err(err) = copy_and_verify_staged_file(
            &src,
            &temp_new,
            None,
            false,
            StagedKind::RawExe,
            MIN_BUNDLE_PE_BYTES,
        ) {
            let _ = fs::remove_file(&temp_new);
            cleanup_staged_pairs(&staged_pairs);
            let _ = fs::remove_dir_all(&extract_dir);
            return Err(format!("Проверка {} не пройдена: {}", name, err));
        }
        staged_pairs.push((name.to_string(), temp_new, target_dir.join(name)));
    }
    let _ = fs::remove_dir_all(&extract_dir);

    // Atomically swap all 4 files with backup & rollback on failure.
    let mut swapped: Vec<(PathBuf, Option<PathBuf>)> = Vec::with_capacity(staged_pairs.len());
    let mut remaining = staged_pairs.into_iter();
    while let Some((name, temp_new, target_path)) = remaining.next() {
        let abort_swap = |temp_new: PathBuf,
                          remaining: std::vec::IntoIter<(String, PathBuf, PathBuf)>,
                          swapped: &[(PathBuf, Option<PathBuf>)]| {
            let _ = fs::remove_file(temp_new);
            for (_, leftover, _) in remaining {
                let _ = fs::remove_file(leftover);
            }
            rollback_swapped_files(swapped);
        };

        if let Err(e) = reject_symlink_path(&target_path, "Отклонена замена через символическую ссылку") {
            abort_swap(temp_new, remaining, &swapped);
            return Err(e.to_string());
        }
        let mut backup_old = make_old_backup_path(&target_path);
        if let Err(e) = reject_symlink_path(&backup_old, "Отклонён резервный путь .old") {
            abort_swap(temp_new, remaining, &swapped);
            return Err(e.to_string());
        }
        if fs::symlink_metadata(&backup_old).is_ok() && fs::remove_file(&backup_old).is_err() {
            backup_old = make_unique_old_backup_path(&target_path);
            if let Err(e) = reject_symlink_path(&backup_old, "Отклонён резервный путь .old") {
                abort_swap(temp_new, remaining, &swapped);
                return Err(e.to_string());
            }
            if fs::symlink_metadata(&backup_old).is_ok() {
                let _ = fs::remove_file(&backup_old);
            }
        }
        let existed = fs::symlink_metadata(&target_path).is_ok();
        if existed {
            if let Err(err) = move_file_replace_with_retry(&target_path, &backup_old) {
                abort_swap(temp_new, remaining, &swapped);
                return Err(format!("Не удалось освободить {}: {}", name, err));
            }
        }
        if let Err(err) = move_file_replace_with_retry(&temp_new, &target_path) {
            if existed && fs::symlink_metadata(&backup_old).is_ok() {
                let _ = move_file_replace_with_retry(&backup_old, &target_path);
            }
            abort_swap(temp_new, remaining, &swapped);
            return Err(format!("Не удалось записать новый {}: {}", name, err));
        }
        swapped.push((target_path, existed.then_some(backup_old)));
    }

    #[cfg(windows)]
    if de_elevate_relaunch && crate::ipc::is_process_elevated() {
        for (_, backup_opt) in &swapped {
            if let Some(backup) = backup_opt {
                schedule_delete_on_reboot(backup);
            }
        }
    }
    if reject_symlink_path(staged_zip, "symlink").is_ok() {
        let _ = fs::remove_file(staged_zip);
    }
    relaunch_updated_exe(target_exe, relaunch_arg, de_elevate_relaunch)
}

fn cleanup_staged_pairs(pairs: &[(String, PathBuf, PathBuf)]) {
    for (_, temp_new, _) in pairs {
        let _ = fs::remove_file(temp_new);
    }
}

fn rollback_swapped_files(swapped: &[(PathBuf, Option<PathBuf>)]) {
    for (target_path, backup_opt) in swapped.iter().rev() {
        if let Some(backup_old) = backup_opt {
            if fs::symlink_metadata(backup_old).is_ok() {
                let _ = move_file_replace_with_retry(backup_old, target_path);
            }
        } else if reject_symlink_path(target_path, "symlink").is_ok() {
            let _ = fs::remove_file(target_path);
        }
    }
}

fn apply_installer_update(
    staged_setup: &Path,
    target_dir: &Path,
    expected_sha256: Option<&str>,
    relaunch_arg: &str,
    de_elevate_relaunch: bool,
) -> Result<(), String> {
    let stage_dir = staged_setup
        .parent()
        .ok_or_else(|| "Некорректный каталог staged-установщика.".to_string())?;
    reject_symlink_path(target_dir, "Отклонён каталог установки через символическую ссылку")
        .map_err(|e| e.to_string())?;

    // When elevated (e.g. Program Files), stage the verified copy inside the admin-protected
    // `target_dir` to close the pre-exec TOCTOU swap window against non-elevated processes.
    #[cfg(windows)]
    let elevated_protected = de_elevate_relaunch && crate::ipc::is_process_elevated();
    #[cfg(not(windows))]
    let elevated_protected = {
        let _ = de_elevate_relaunch;
        false
    };

    let verified_setup = if elevated_protected {
        target_dir.join(format!(".easilith_setup_{}.exe", std::process::id()))
    } else {
        stage_dir.join(format!(
            "easilith_update_verified_setup_{}.exe",
            std::process::id()
        ))
    };
    reject_symlink_path(&verified_setup, "Отклонён временный установщик через ссылку")
        .map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&verified_setup);

    if let Err(err) = copy_and_verify_staged_file(
        staged_setup,
        &verified_setup,
        expected_sha256,
        false,
        StagedKind::InstallerExe,
        MIN_EXE_BYTES,
    ) {
        let _ = fs::remove_file(&verified_setup);
        return Err(err);
    }

    let post_update_param = if relaunch_arg == "--post-update-settings" {
        "/EASILITH_POST_UPDATE=settings"
    } else {
        "/EASILITH_POST_UPDATE=1"
    };

    // Hand off relaunch to Inno Setup (`[Run]` with `runasoriginaluser`) and exit immediately
    // without waiting so this process does not lock `{app}\easilith.exe` or get killed by
    // Restart Manager (`/CLOSEAPPLICATIONS`) before relaunching the updated app.
    let mut cmd = Command::new(&verified_setup);
    cmd.current_dir(stage_dir)
        .arg("/VERYSILENT")
        .arg("/SUPPRESSMSGBOXES")
        .arg("/NORESTART")
        .arg("/CLOSEAPPLICATIONS")
        .arg(post_update_param);
    #[cfg(windows)]
    {
        let dir_str = target_dir.to_string_lossy();
        let dir_trimmed = dir_str.trim_end_matches(['\\', '/']);
        cmd.raw_arg(format!("/DIR=\"{}\"", dir_trimmed));
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    cmd.arg(format!("/DIR={}", target_dir.display()));

    if let Err(e) = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if reject_symlink_path(&verified_setup, "symlink").is_ok() {
            let _ = fs::remove_file(&verified_setup);
        }
        return Err(format!("Не удалось запустить установщик обновления: {}", e));
    }

    #[cfg(windows)]
    if elevated_protected {
        schedule_delete_on_reboot(&verified_setup);
    }
    if reject_symlink_path(staged_setup, "symlink").is_ok() {
        let _ = fs::remove_file(staged_setup);
    }
    Ok(())
}

fn apply_raw_exe_update(
    staged_exe: &Path,
    target_dir: &Path,
    target_exe: &Path,
    expected_sha256: Option<&str>,
    is_self_staged: bool,
    relaunch_arg: &str,
    de_elevate_relaunch: bool,
) -> Result<(), String> {
    // Stream from a deny-write handle into `target_dir/.easilith_new_*.tmp` while computing
    // SHA-256 (when provided in v2) and validating the PE64 header in one pass.
    let temp_new = target_dir.join(format!(".easilith_new_{}.tmp", std::process::id()));
    reject_symlink_path(&temp_new, "Отклонён временный путь через символическую ссылку")
        .map_err(|e| e.to_string())?;
    if fs::symlink_metadata(&temp_new).is_ok() {
        let _ = fs::remove_file(&temp_new);
    }
    if let Err(err) = copy_and_verify_staged_file(
        staged_exe,
        &temp_new,
        expected_sha256,
        is_self_staged,
        StagedKind::RawExe,
        MIN_EXE_BYTES,
    ) {
        let _ = fs::remove_file(&temp_new);
        return Err(err);
    }

    let mut backup_old = make_old_backup_path(target_exe);
    reject_symlink_path(&backup_old, "Отклонён резервный путь .old через символическую ссылку")
        .map_err(|e| e.to_string())?;
    if fs::symlink_metadata(&backup_old).is_ok() && fs::remove_file(&backup_old).is_err() {
        backup_old = make_unique_old_backup_path(target_exe);
        reject_symlink_path(&backup_old, "Отклонён резервный путь .old через символическую ссылку")
            .map_err(|e| e.to_string())?;
        if fs::symlink_metadata(&backup_old).is_ok() {
            let _ = fs::remove_file(&backup_old);
        }
    }

    let target_exists = fs::symlink_metadata(target_exe).is_ok();
    if target_exists {
        if let Err(err) = move_file_replace_with_retry(target_exe, &backup_old) {
            let _ = fs::remove_file(&temp_new);
            return Err(format!("Не удалось освободить текущий easilith.exe: {}", err));
        }
    }

    if let Err(err) = move_file_replace_with_retry(&temp_new, target_exe) {
        let _ = fs::remove_file(&temp_new);
        if target_exists && fs::symlink_metadata(&backup_old).is_ok() {
            let _ = move_file_replace_with_retry(&backup_old, target_exe);
        }
        return Err(format!("Не удалось записать новый easilith.exe: {}", err));
    }

    #[cfg(windows)]
    if target_exists && de_elevate_relaunch && crate::ipc::is_process_elevated() {
        schedule_delete_on_reboot(&backup_old);
    }

    if !is_self_staged && reject_symlink_path(staged_exe, "symlink").is_ok() {
        let _ = fs::remove_file(staged_exe);
    }

    relaunch_updated_exe(target_exe, relaunch_arg, de_elevate_relaunch)
}

#[cfg(windows)]
fn schedule_delete_on_reboot(path: &Path) {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};

    if reject_symlink_path(path, "symlink").is_err() {
        return;
    }
    let wide = to_wide(&path.to_string_lossy());
    // SAFETY: `wide` is NUL-terminated UTF-16; passing NULL destination schedules deletion on reboot.
    unsafe {
        let _ = MoveFileExW(
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            MOVEFILE_DELAY_UNTIL_REBOOT,
        );
    }
}

fn relaunch_updated_exe(
    target_exe: &Path,
    relaunch_arg: &str,
    de_elevate: bool,
) -> Result<(), String> {
    #[cfg(windows)]
    if de_elevate && crate::ipc::is_process_elevated() {
        match spawn_de_elevated_via_shell_token(target_exe, relaunch_arg) {
            Ok(()) => return Ok(()),
            Err(err) => {
                diag_log::log_warn(
                    "updater",
                    format!(
                        "De-elevated relaunch via Explorer token failed ({}); falling back to direct spawn",
                        err
                    ),
                );
            }
        }
    }
    #[cfg(not(windows))]
    let _ = de_elevate;

    let mut cmd = Command::new(target_exe);
    cmd.arg(relaunch_arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("Обновление записано, но не удалось запустить Easilith: {}", e))
}

/// Spawns `exe_path` with the non-elevated desktop shell (`explorer.exe`) primary token so an
/// elevated UAC update in `Program Files` never leaves the background daemon running as Admin.
#[cfg(windows)]
fn spawn_de_elevated_via_shell_token(exe_path: &Path, arg: &str) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};

    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(
            process_handle: isize,
            desired_access: u32,
            token_handle: *mut isize,
        ) -> i32;
        fn DuplicateTokenEx(
            existing_token: *mut c_void,
            desired_access: u32,
            token_attributes: *const c_void,
            impersonation_level: u32,
            token_type: u32,
            new_token: *mut *mut c_void,
        ) -> i32;
        fn CreateProcessWithTokenW(
            token: *mut c_void,
            logon_flags: u32,
            application_name: *const u16,
            command_line: *mut u16,
            creation_flags: u32,
            environment: *const c_void,
            current_directory: *const u16,
            startup_info: *const c_void,
            process_information: *mut c_void,
        ) -> i32;
    }

    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: Handle was returned by a Win32 API and is owned exclusively by this guard.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    const TOKEN_ASSIGN_PRIMARY: u32 = 0x0001;
    const TOKEN_DUPLICATE: u32 = 0x0002;
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_ADJUST_DEFAULT: u32 = 0x0080;
    const TOKEN_ADJUST_SESSIONID: u32 = 0x0100;
    const SECURITY_IMPERSONATION: u32 = 2;
    const TOKEN_PRIMARY: u32 = 1;

    // SAFETY: GetShellWindow and GetWindowThreadProcessId are read-only user32 queries.
    let shell_hwnd = unsafe { GetShellWindow() };
    if shell_hwnd.0.is_null() {
        return Err("Окно рабочего стола Explorer не найдено.".into());
    }
    let mut shell_pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(shell_hwnd, Some(&mut shell_pid));
    }
    if shell_pid == 0 {
        return Err("Не удалось определить PID Explorer.".into());
    }

    // SAFETY: Least-privilege open of the desktop shell process to duplicate its medium token.
    let shell_proc = OwnedHandle(
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, shell_pid) }
            .map_err(|e| format!("OpenProcess(Explorer): {}", e))?,
    );

    let mut raw_shell_token: isize = 0;
    let ok_open = unsafe {
        OpenProcessToken(
            shell_proc.0 .0 as isize,
            TOKEN_DUPLICATE | TOKEN_QUERY,
            &mut raw_shell_token,
        )
    };
    if ok_open == 0 || raw_shell_token == 0 {
        let code = unsafe { GetLastError().0 };
        return Err(format!("OpenProcessToken(Explorer) failed (code {})", code));
    }
    let shell_token = OwnedHandle(HANDLE(raw_shell_token as *mut c_void));

    let dup_access = TOKEN_ASSIGN_PRIMARY
        | TOKEN_DUPLICATE
        | TOKEN_QUERY
        | TOKEN_ADJUST_DEFAULT
        | TOKEN_ADJUST_SESSIONID;
    let mut raw_primary_token: *mut c_void = std::ptr::null_mut();
    let ok_dup = unsafe {
        DuplicateTokenEx(
            shell_token.0 .0,
            dup_access,
            std::ptr::null(),
            SECURITY_IMPERSONATION,
            TOKEN_PRIMARY,
            &mut raw_primary_token,
        )
    };
    if ok_dup == 0 || raw_primary_token.is_null() {
        let code = unsafe { GetLastError().0 };
        return Err(format!("DuplicateTokenEx(Explorer) failed (code {})", code));
    }
    let primary_token = OwnedHandle(HANDLE(raw_primary_token));

    let exe_str = exe_path.to_string_lossy();
    let app_w = to_wide(&exe_str);
    let mut cmd_w = to_wide(&format!("{} {}", quote_win32_arg(&exe_str), arg));
    let cwd_w = exe_path.parent().map(|p| to_wide(&p.to_string_lossy()));
    let cwd_ptr = cwd_w
        .as_ref()
        .map(|v| v.as_ptr())
        .unwrap_or(std::ptr::null());

    let mut si = STARTUPINFOW::default();
    si.cb = size_of::<STARTUPINFOW>() as u32;
    let mut pi = PROCESS_INFORMATION::default();

    // SAFETY: All UTF-16 buffers are null-terminated; `cmd_w` is mutable as required by Win32;
    // `si` and `pi` match exact Win32 ABI layouts from `windows::Win32::System::Threading`.
    let ok_spawn = unsafe {
        CreateProcessWithTokenW(
            primary_token.0 .0,
            0,
            app_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            0,
            std::ptr::null(),
            cwd_ptr,
            (&si as *const STARTUPINFOW).cast::<c_void>(),
            (&mut pi as *mut PROCESS_INFORMATION).cast::<c_void>(),
        )
    };
    if ok_spawn == 0 {
        let code = unsafe { GetLastError().0 };
        return Err(format!("CreateProcessWithTokenW failed (code {})", code));
    }
    let _proc_guard = OwnedHandle(pi.hProcess);
    let _thread_guard = OwnedHandle(pi.hThread);
    Ok(())
}

/// Opens `src` with deny-write sharing (`FILE_SHARE_READ`, plus `FILE_SHARE_DELETE` when reading
/// the currently running image in legacy v1 mode), verifies reparse-point absence, size bounds,
/// PE64 header, and exact SHA-256 (when supplied in v2 mode) while streaming directly into `dst`.
fn copy_and_verify_staged_file(
    src: &Path,
    dst: &Path,
    expected_sha256: Option<&str>,
    allow_delete_share: bool,
    kind: StagedKind,
    min_bytes: u64,
) -> Result<(), String> {
    reject_symlink_path(src, "Небезопасный исходный путь").map_err(|e| e.to_string())?;
    reject_symlink_path(dst, "Небезопасный целевой путь").map_err(|e| e.to_string())?;

    let mut in_opts = OpenOptions::new();
    in_opts.read(true);
    #[cfg(windows)]
    {
        let share = if allow_delete_share {
            FILE_SHARE_READ_ONLY | FILE_SHARE_DELETE
        } else {
            FILE_SHARE_READ_ONLY
        };
        in_opts
            .share_mode(share)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(not(windows))]
    let _ = allow_delete_share;
    let mut in_file = in_opts
        .open(src)
        .map_err(|e| format!("Ошибка чтения staged-файла: {}", e))?;

    let meta = in_file
        .metadata()
        .map_err(|e| format!("Не удалось получить метаданные staged-файла: {}", e))?;
    if !meta.is_file() {
        return Err("Загруженный файл обновления не является обычным файлом.".into());
    }
    #[cfg(windows)]
    if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err("Отклонён staged-файл с атрибутом reparse point / символической ссылки.".into());
    }
    if meta.len() < min_bytes || meta.len() > MAX_EXE_BYTES {
        return Err("Размер staged-файла обновления вне допустимых пределов.".into());
    }

    let mut out_opts = OpenOptions::new();
    out_opts.write(true).create_new(true);
    #[cfg(windows)]
    out_opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let mut out_file = out_opts
        .open(dst)
        .map_err(|e| format!("Ошибка создания временного файла: {}", e))?;

    let mut hasher = if expected_sha256.is_some() {
        Some(Sha256Hasher::new()?)
    } else {
        None
    };
    let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
    let mut header_buf: Vec<u8> = Vec::with_capacity(4096);
    let mut total_bytes: u64 = 0;

    loop {
        let n = in_file
            .read(&mut buf)
            .map_err(|e| format!("Ошибка копирования обновления: {}", e))?;
        if n == 0 {
            break;
        }
        total_bytes = total_bytes.saturating_add(n as u64);
        if total_bytes > MAX_EXE_BYTES {
            return Err("Размер файла обновления превышает лимит 128 МБ.".into());
        }
        let chunk = &buf[..n];
        if header_buf.len() < 4096 {
            let take = (4096 - header_buf.len()).min(chunk.len());
            header_buf.extend_from_slice(&chunk[..take]);
        }
        if let Some(h) = hasher.as_mut() {
            h.update(chunk)?;
        }
        out_file
            .write_all(chunk)
            .map_err(|e| format!("Ошибка записи обновления: {}", e))?;
    }

    if total_bytes < min_bytes {
        return Err("Файл обновления слишком мал и повреждён.".into());
    }
    let header_ok = match kind {
        StagedKind::RawExe => is_valid_pe64_bytes(&header_buf),
        StagedKind::InstallerExe => is_valid_pe_bytes(&header_buf),
        StagedKind::PortableZip => is_valid_zip_bytes(&header_buf),
    };
    if !header_ok {
        return Err(match kind {
            StagedKind::PortableZip => "Файл обновления повреждён (неверный заголовок ZIP).".into(),
            StagedKind::InstallerExe => {
                "Файл установщика обновления повреждён (неверный заголовок PE).".into()
            }
            StagedKind::RawExe => "Файл обновления повреждён (неверный заголовок PE64).".into(),
        });
    }

    if let (Some(expected_hex), Some(h)) = (expected_sha256, hasher) {
        let actual_hex = h.finish_hex()?;
        if !actual_hex.eq_ignore_ascii_case(expected_hex) {
            return Err(format!(
                "Повторная проверка SHA-256 перед установкой не пройдена (ожидалось {:.12}…, получено {:.12}…).",
                expected_hex, actual_hex
            ));
        }
    }

    out_file
        .sync_all()
        .map_err(|e| format!("Ошибка сброса буфера на диск: {}", e))?;
    Ok(())
}

fn move_file_replace_with_retry(from: &Path, to: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{
            GetLastError, ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
        };
        use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING};

        let from_w = to_wide(&from.to_string_lossy());
        let to_w = to_wide(&to.to_string_lossy());

        let mut last_err = 0u32;
        for attempt in 0..20 {
            let res = unsafe {
                MoveFileExW(
                    PCWSTR(from_w.as_ptr()),
                    PCWSTR(to_w.as_ptr()),
                    MOVEFILE_REPLACE_EXISTING,
                )
            };
            if res.is_ok() {
                return Ok(());
            }
            let err = unsafe { GetLastError() };
            last_err = err.0;
            if matches!(
                err,
                ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION
            ) && attempt < 19
            {
                thread::sleep(Duration::from_millis(150));
                continue;
            }
            break;
        }
        Err(format!("Win32 ошибка перемещения ({})", last_err))
    }
    #[cfg(not(windows))]
    {
        fs::rename(from, to).map_err(|e| e.to_string())
    }
}

fn wait_for_pid_exit(pid: u32, timeout: Duration) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> isize;
            fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
            fn CloseHandle(h_object: isize) -> i32;
        }
        const SYNCHRONIZE: u32 = 0x0010_0000;
        let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
        if handle != 0 {
            let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
            unsafe {
                let _ = WaitForSingleObject(handle, ms);
                let _ = CloseHandle(handle);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = timeout;
    }
}

fn wait_for_mutex_release(name: &str, timeout: Duration) {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if !crate::ipc::is_named_mutex_held(name) {
            return;
        }
        thread::sleep(Duration::from_millis(80));
    }
}

/// Queries GitHub Releases `/latest` and returns `Ok(Some(ReleaseInfo))` if a newer
/// stable release with a valid `.exe` asset is found, or `Ok(None)` if up-to-date.
fn fetch_latest_release(current_version: &str) -> Result<Option<ReleaseInfo>, String> {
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

fn download_and_verify_release(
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

// ============================================================================
// Native Windows BCrypt SHA-256 Hasher
// ============================================================================

struct Sha256Hasher {
    #[cfg(windows)]
    alg: *mut c_void,
    #[cfg(windows)]
    hash: *mut c_void,
}

#[cfg(windows)]
mod bcrypt_ffi {
    use std::ffi::c_void;

    #[link(name = "bcrypt")]
    extern "system" {
        pub fn BCryptOpenAlgorithmProvider(
            ph_algorithm: *mut *mut c_void,
            psz_alg_id: *const u16,
            psz_implementation: *const u16,
            dw_flags: u32,
        ) -> i32;
        pub fn BCryptCloseAlgorithmProvider(h_algorithm: *mut c_void, dw_flags: u32) -> i32;
        pub fn BCryptCreateHash(
            h_algorithm: *mut c_void,
            ph_hash: *mut *mut c_void,
            pb_hash_object: *mut u8,
            cb_hash_object: u32,
            pb_secret: *const u8,
            cb_secret: u32,
            dw_flags: u32,
        ) -> i32;
        pub fn BCryptHashData(
            h_hash: *mut c_void,
            pb_input: *const u8,
            cb_input: u32,
            dw_flags: u32,
        ) -> i32;
        pub fn BCryptFinishHash(
            h_hash: *mut c_void,
            pb_output: *mut u8,
            cb_output: u32,
            dw_flags: u32,
        ) -> i32;
        pub fn BCryptDestroyHash(h_hash: *mut c_void) -> i32;
    }
}

impl Sha256Hasher {
    fn new() -> Result<Self, String> {
        #[cfg(windows)]
        {
            let alg_id = to_wide("SHA256");
            let mut alg: *mut c_void = std::ptr::null_mut();
            let status = unsafe {
                bcrypt_ffi::BCryptOpenAlgorithmProvider(
                    &mut alg,
                    alg_id.as_ptr(),
                    std::ptr::null(),
                    0,
                )
            };
            if status < 0 || alg.is_null() {
                return Err("Не удалось инициализировать провайдер SHA-256 (BCrypt).".into());
            }
            let mut hash: *mut c_void = std::ptr::null_mut();
            let h_status = unsafe {
                bcrypt_ffi::BCryptCreateHash(
                    alg,
                    &mut hash,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                    0,
                    0,
                )
            };
            if h_status < 0 || hash.is_null() {
                unsafe {
                    let _ = bcrypt_ffi::BCryptCloseAlgorithmProvider(alg, 0);
                }
                return Err("Не удалось создать контекст SHA-256 (BCrypt).".into());
            }
            Ok(Self { alg, hash })
        }
        #[cfg(not(windows))]
        {
            Ok(Self {})
        }
    }

    fn update(&mut self, data: &[u8]) -> Result<(), String> {
        #[cfg(windows)]
        {
            if data.is_empty() {
                return Ok(());
            }
            let status = unsafe {
                bcrypt_ffi::BCryptHashData(self.hash, data.as_ptr(), data.len() as u32, 0)
            };
            if status < 0 {
                return Err("Ошибка вычисления SHA-256.".into());
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = data;
            Ok(())
        }
    }

    fn finish_hex(self) -> Result<String, String> {
        #[cfg(windows)]
        {
            let mut digest = [0u8; 32];
            let status = unsafe {
                bcrypt_ffi::BCryptFinishHash(
                    self.hash,
                    digest.as_mut_ptr(),
                    digest.len() as u32,
                    0,
                )
            };
            if status < 0 {
                return Err("Не удалось завершить вычисление SHA-256.".into());
            }
            let mut hex = String::with_capacity(64);
            const HEX_CHARS: &[u8; 16] = b"0123456789abcdef";
            for b in digest {
                hex.push(HEX_CHARS[(b >> 4) as usize] as char);
                hex.push(HEX_CHARS[(b & 0x0F) as usize] as char);
            }
            Ok(hex)
        }
        #[cfg(not(windows))]
        {
            Err("BCrypt SHA-256 доступен только в Windows.".into())
        }
    }
}

impl Drop for Sha256Hasher {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if !self.hash.is_null() {
                let _ = bcrypt_ffi::BCryptDestroyHash(self.hash);
                self.hash = std::ptr::null_mut();
            }
            if !self.alg.is_null() {
                let _ = bcrypt_ffi::BCryptCloseAlgorithmProvider(self.alg, 0);
                self.alg = std::ptr::null_mut();
            }
        }
    }
}

// ============================================================================
// PE64 Validation, Semver, Asset Selection, Checksum & Minimal JSON Parser
// ============================================================================

pub(crate) fn is_valid_pe64_bytes(header: &[u8]) -> bool {
    if header.len() < 0x100 || header[0] != b'M' || header[1] != b'Z' {
        return false;
    }
    let lfanew = u32::from_le_bytes([header[0x3C], header[0x3D], header[0x3E], header[0x3F]]) as usize;
    if lfanew < 0x40 || lfanew.saturating_add(6) > header.len() {
        return false;
    }
    if &header[lfanew..lfanew + 4] != b"PE\0\0" {
        return false;
    }
    let machine = u16::from_le_bytes([header[lfanew + 4], header[lfanew + 5]]);
    machine == 0x8664 // IMAGE_FILE_MACHINE_AMD64
}

pub(crate) fn is_valid_pe_bytes(header: &[u8]) -> bool {
    if header.len() < 0x100 || header[0] != b'M' || header[1] != b'Z' {
        return false;
    }
    let lfanew = u32::from_le_bytes([header[0x3C], header[0x3D], header[0x3E], header[0x3F]]) as usize;
    if lfanew < 0x40 || lfanew.saturating_add(6) > header.len() {
        return false;
    }
    if &header[lfanew..lfanew + 4] != b"PE\0\0" {
        return false;
    }
    let machine = u16::from_le_bytes([header[lfanew + 4], header[lfanew + 5]]);
    // Accept AMD64 (0x8664) and x86/I386 (0x014C, used by Inno Setup 6 stubs).
    matches!(machine, 0x8664 | 0x014C)
}

pub(crate) fn is_valid_zip_bytes(header: &[u8]) -> bool {
    header.len() >= 4 && header[..4] == [0x50, 0x4B, 0x03, 0x04]
}

pub(crate) fn is_portable_zip_asset_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("easilith") && lower.contains("portable") && lower.ends_with(".zip")
}

pub(crate) fn is_installer_asset_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("easilith")
        && lower.ends_with(".exe")
        && (lower.contains("setup") || lower.contains("installer"))
}

fn verify_staged_file_header(path: &Path, kind: StagedKind) -> Result<bool, String> {
    let mut file = File::open(path)
        .map_err(|e| format!("Не удалось открыть файл для проверки заголовка: {}", e))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("Не удалось прочитать размер файла: {}", e))?;
    if meta.len() < MIN_EXE_BYTES || meta.len() > MAX_EXE_BYTES {
        return Ok(false);
    }
    let mut header = vec![0u8; 4096];
    let n = file
        .read(&mut header)
        .map_err(|e| format!("Ошибка чтения заголовка файла: {}", e))?;
    header.truncate(n);
    Ok(match kind {
        StagedKind::RawExe => is_valid_pe64_bytes(&header),
        StagedKind::InstallerExe => is_valid_pe_bytes(&header),
        StagedKind::PortableZip => is_valid_zip_bytes(&header),
    })
}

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

pub(crate) fn decode_checksum_text(bytes: &[u8]) -> Result<String, String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(rest)
            .map(|s| s.to_string())
            .map_err(|_| "Файл контрольной суммы .sha256 повреждён.".to_string());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        if rest.len() % 2 != 0 {
            return Err("Файл контрольной суммы .sha256 (UTF-16LE) повреждён.".into());
        }
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16(&units)
            .map_err(|_| "Файл контрольной суммы .sha256 (UTF-16LE) повреждён.".to_string());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        if rest.len() % 2 != 0 {
            return Err("Файл контрольной суммы .sha256 (UTF-16BE) повреждён.".into());
        }
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16(&units)
            .map_err(|_| "Файл контрольной суммы .sha256 (UTF-16BE) повреждён.".to_string());
    }
    std::str::from_utf8(bytes)
        .map(|s| s.to_string())
        .map_err(|_| "Файл контрольной суммы .sha256 повреждён.".to_string())
}

pub(crate) fn parse_sha256_for_asset(content: &str, exe_name: &str) -> Option<String> {
    let target_lower = exe_name.trim().to_ascii_lowercase();
    let mut standalone_hashes: Vec<String> = Vec::new();
    let mut non_empty_lines = 0usize;

    for raw_line in content.lines() {
        let line = raw_line.trim().trim_start_matches('\u{FEFF}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        non_empty_lines += 1;

        // Format 1: `SHA256 (easilith.exe) = <64-hex>`
        if let Some((left, right)) = line.split_once('=') {
            let hex = right.trim();
            if is_hex_sha256(hex) {
                let left_lower = left.to_ascii_lowercase();
                if left_lower.contains(&target_lower) {
                    return Some(hex.to_ascii_lowercase());
                }
            }
        }

        // Format 2: `<64-hex> *easilith.exe` or `<64-hex>  easilith.exe` or `<64-hex>`
        let mut tokens = line.split_whitespace();
        let Some(first) = tokens.next() else {
            continue;
        };
        if is_hex_sha256(first) {
            if let Some(file_tok) = tokens.next() {
                let clean_name = file_tok
                    .trim_start_matches('*')
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if clean_name == target_lower {
                    return Some(first.to_ascii_lowercase());
                }
            } else {
                standalone_hashes.push(first.to_ascii_lowercase());
            }
        }
    }

    if non_empty_lines == 1 && standalone_hashes.len() == 1 {
        return standalone_hashes.into_iter().next();
    }
    None
}

#[inline]
fn is_hex_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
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
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let combined = 0x10000
                                        + (((code as u32 - 0xD800) << 10)
                                            | (low as u32 - 0xDC00));
                                    if let Some(ch) = char::from_u32(combined) {
                                        out.push(ch);
                                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison() {
        assert_eq!(parse_stable_semver("v0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_stable_semver("1.2.3+build9"), Some((1, 2, 3)));
        assert_eq!(parse_stable_semver("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_stable_semver("0.2.0-beta.1"), None);

        assert!(is_newer_version("v0.2.0", "0.1.0"));
        assert!(is_newer_version("0.10.0", "0.2.9"));
        assert!(!is_newer_version("v0.1.0", "0.1.0"));
        assert!(!is_newer_version("0.0.9", "0.1.0"));
        assert!(!is_newer_version("0.2.0-rc.1", "0.1.0"));
    }

    #[test]
    fn url_allowlist_enforces_https_and_github_hosts() {
        assert!(parse_allowed_https_url("https://api.github.com/repos/aidsoul/easilith/releases/latest").is_ok());
        assert!(parse_allowed_https_url("https://objects.githubusercontent.com/github-production-release-asset/123").is_ok());
        assert!(parse_allowed_https_url("https://release-assets.githubusercontent.com/github-production-release-asset/123").is_ok());
        assert!(parse_allowed_https_url("https://github-releases.githubusercontent.com/123").is_ok());
        assert!(parse_allowed_https_url("https://raw.githubusercontent.com/aidsoul/easilith/main/easilith.exe").is_err());
        assert!(parse_allowed_https_url("https://gist.githubusercontent.com/user/file").is_err());
        assert!(parse_allowed_https_url("http://github.com/aidsoul/easilith/releases").is_err());
        assert!(parse_allowed_https_url("https://user@github.com/aidsoul/easilith").is_err());
        assert!(parse_allowed_https_url("https://evil.example.com/easilith.exe").is_err());
        assert!(parse_allowed_https_url("https://github.com:8443/aidsoul/easilith").is_err());
        assert!(parse_allowed_https_url("https://a..b.githubusercontent.com/file").is_err());
        let parsed = parse_allowed_https_url("https://github.com/aidsoul/easilith/releases#latest")
            .expect("fragment should be stripped cleanly");
        assert_eq!(parsed.path_and_query, "/aidsoul/easilith/releases");
    }

    #[test]
    fn apply_update_cli_supports_v2_and_legacy_v1_and_rejects_partial() {
        let valid_sha = "A1b2c3d4e5f60718293a4b5c6d7e8f90112233445566778899aabbccddeeff00";
        let args = [
            "--wait-pid",
            "4242",
            "--staged",
            r"C:\Users\me\AppData\Local\Easilith\updates\easilith_update.exe",
            "--target",
            r"C:\Program Files\Easilith\easilith.exe",
            "--sha256",
            valid_sha,
            "--relaunch-settings",
            "--de-elevate",
        ]
        .into_iter()
        .map(OsString::from);

        let parsed = parse_apply_update_cli(args).expect("valid v2 apply-update CLI must parse");
        assert_eq!(parsed.wait_pid, 4242);
        assert_eq!(
            parsed.staged_exe,
            Some(PathBuf::from(
                r"C:\Users\me\AppData\Local\Easilith\updates\easilith_update.exe"
            ))
        );
        assert_eq!(
            parsed.target_exe,
            PathBuf::from(r"C:\Program Files\Easilith\easilith.exe")
        );
        assert_eq!(
            parsed.expected_sha256,
            Some(valid_sha.to_ascii_lowercase())
        );
        assert!(parsed.relaunch_settings);
        assert!(parsed.de_elevate_relaunch);

        // Legacy v1 handoff from older Easilith releases (no --staged, no --sha256) must parse.
        let legacy_args = [
            "--wait-pid",
            "777",
            "--target",
            r"C:\Program Files\Easilith\easilith.exe",
            "--relaunch-settings",
        ]
        .into_iter()
        .map(OsString::from);
        let legacy =
            parse_apply_update_cli(legacy_args).expect("legacy v1 apply-update CLI must parse");
        assert_eq!(legacy.wait_pid, 777);
        assert_eq!(legacy.staged_exe, None);
        assert_eq!(legacy.expected_sha256, None);
        assert_eq!(
            legacy.target_exe,
            PathBuf::from(r"C:\Program Files\Easilith\easilith.exe")
        );
        assert!(legacy.relaunch_settings);
        assert!(!legacy.de_elevate_relaunch);

        // Partial v2 (--staged without --sha256) must be rejected.
        let missing_sha = [
            "--staged",
            r"C:\Temp\new.exe",
            "--target",
            r"C:\Program Files\Easilith\easilith.exe",
        ]
        .into_iter()
        .map(OsString::from);
        assert!(parse_apply_update_cli(missing_sha).is_none());

        // Malformed --sha256 must be rejected.
        let bad_sha = [
            "--staged",
            r"C:\Temp\new.exe",
            "--target",
            r"C:\Program Files\Easilith\easilith.exe",
            "--sha256",
            "not-a-valid-sha256",
        ]
        .into_iter()
        .map(OsString::from);
        assert!(parse_apply_update_cli(bad_sha).is_none());

        // Partial v2 (--sha256 without --staged) must be rejected.
        let missing_staged = [
            "--target",
            r"C:\Program Files\Easilith\easilith.exe",
            "--sha256",
            valid_sha,
        ]
        .into_iter()
        .map(OsString::from);
        assert!(parse_apply_update_cli(missing_staged).is_none());

        // Missing --target must be rejected.
        let missing_target = ["--wait-pid", "42"].into_iter().map(OsString::from);
        assert!(parse_apply_update_cli(missing_target).is_none());

        // Legacy self-staged path validator.
        assert!(is_legacy_staged_self(Path::new(
            r"C:\Users\Alice\AppData\Local\Easilith\updates\easilith_update_123_1700000000.exe"
        )));
        assert!(!is_legacy_staged_self(Path::new(
            r"C:\Program Files\Easilith\easilith.exe"
        )));
        assert!(!is_legacy_staged_self(Path::new(
            r"C:\Temp\easilith_update_123.exe"
        )));
    }

    #[test]
    fn github_release_json_and_asset_selection() {
        let sample = r#"{
            "tag_name": "v0.2.0",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-12-22T12:00:00Z",
            "html_url": "https://github.com/aidsoul/easilith/releases/tag/v0.2.0",
            "assets": [
                {
                    "name": "source.zip",
                    "size": 500000,
                    "browser_download_url": "https://github.com/aidsoul/easilith/releases/download/v0.2.0/source.zip"
                },
                {
                    "name": "Easilith-0.2.0-x64.exe",
                    "size": 2500000,
                    "browser_download_url": "https://github.com/aidsoul/easilith/releases/download/v0.2.0/Easilith-0.2.0-x64.exe"
                },
                {
                    "name": "easilith.exe",
                    "size": 2400000,
                    "browser_download_url": "https://github.com/aidsoul/easilith/releases/download/v0.2.0/easilith.exe"
                },
                {
                    "name": "easilith.exe.sha256",
                    "size": 90,
                    "browser_download_url": "https://github.com/aidsoul/easilith/releases/download/v0.2.0/easilith.exe.sha256"
                }
            ]
        }"#;
        let rel = parse_github_release_json(sample).expect("release JSON must parse");
        assert_eq!(rel.version, "0.2.0");
        assert_eq!(rel.exe_name, "easilith.exe");
        assert!(rel.sha256_url.is_some());

        let mismatched_assets = vec![
            ReleaseAsset {
                name: "easilith.exe".into(),
                download_url: "https://github.com/aidsoul/easilith/releases/download/v0.2.0/easilith.exe".into(),
                size: 2_400_000,
            },
            ReleaseAsset {
                name: "helper.exe".into(),
                download_url: "https://github.com/aidsoul/easilith/releases/download/v0.2.0/helper.exe".into(),
                size: 600_000,
            },
            ReleaseAsset {
                name: "helper.exe.sha256".into(),
                download_url: "https://github.com/aidsoul/easilith/releases/download/v0.2.0/helper.exe.sha256".into(),
                size: 90,
            },
        ];
        let (picked_exe, picked_sha) =
            select_release_assets(&mismatched_assets).expect("must select easilith.exe");
        assert_eq!(picked_exe.name, "easilith.exe");
        assert!(picked_sha.is_none());
    }

    #[test]
    fn sha256_parser_supports_common_formats_and_bom() {
        let h = "a1b2c3d4e5f60718293a4b5c6d7e8f90112233445566778899aabbccddeeff00";
        assert_eq!(
            parse_sha256_for_asset(&format!("{} *easilith.exe\n", h), "easilith.exe"),
            Some(h.to_string())
        );
        assert_eq!(
            parse_sha256_for_asset(&format!("SHA256 (Easilith-0.2.0.exe) = {}\n", h), "Easilith-0.2.0.exe"),
            Some(h.to_string())
        );
        assert_eq!(
            parse_sha256_for_asset(h, "anything.exe"),
            Some(h.to_string())
        );
        assert_eq!(
            parse_sha256_for_asset(&format!("\u{FEFF}{}  easilith.exe\r\n", h), "easilith.exe"),
            Some(h.to_string())
        );
        assert_eq!(
            parse_sha256_for_asset(&format!("{} *other.exe\n", h), "easilith.exe"),
            None
        );

        let mut utf16le_bom = vec![0xFFu8, 0xFE];
        for unit in format!("{} *easilith.exe\r\n", h).encode_utf16() {
            utf16le_bom.extend_from_slice(&unit.to_le_bytes());
        }
        let decoded = decode_checksum_text(&utf16le_bom).expect("UTF-16LE BOM must decode");
        assert_eq!(
            parse_sha256_for_asset(&decoded, "easilith.exe"),
            Some(h.to_string())
        );
    }

    #[test]
    fn pe64_header_validation() {
        let mut pe = vec![0u8; 512];
        pe[0] = b'M';
        pe[1] = b'Z';
        pe[0x3C] = 0x80;
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x84] = 0x64;
        pe[0x85] = 0x86;
        assert!(is_valid_pe64_bytes(&pe));
        assert!(!is_valid_pe64_bytes(b"<html>404</html>"));
        assert!(is_valid_zip_bytes(b"PK\x03\x04\x14\x00"));
        assert!(!is_valid_zip_bytes(b"MZ\x90\x00"));
    }

    #[test]
    fn select_portable_zip_preferred_over_exe() {
        let assets = vec![
            ReleaseAsset {
                name: "easilith.exe".into(),
                download_url: "https://github.com/aidsoul/easilith/releases/download/v1.3.0/easilith.exe".into(),
                size: 3_000_000,
            },
            ReleaseAsset {
                name: "easilith.exe.sha256".into(),
                download_url: "https://github.com/aidsoul/easilith/releases/download/v1.3.0/easilith.exe.sha256".into(),
                size: 85,
            },
            ReleaseAsset {
                name: "Easilith-Portable-1.3.0.zip".into(),
                download_url: "https://github.com/aidsoul/easilith/releases/download/v1.3.0/Easilith-Portable-1.3.0.zip".into(),
                size: 2_500_000,
            },
            ReleaseAsset {
                name: "Easilith-Portable-1.3.0.zip.sha256".into(),
                download_url: "https://github.com/aidsoul/easilith/releases/download/v1.3.0/Easilith-Portable-1.3.0.zip.sha256".into(),
                size: 98,
            },
        ];

        let (port, port_sha) = select_release_assets(&assets).expect("must pick portable zip");
        assert_eq!(port.name, "Easilith-Portable-1.3.0.zip");
        assert_eq!(
            port_sha.map(|s| s.name.as_str()),
            Some("Easilith-Portable-1.3.0.zip.sha256")
        );
        assert!(is_portable_zip_asset_name("Easilith-Portable-1.3.0.zip"));
        assert!(!is_portable_zip_asset_name("source.zip"));

        let setup_only = vec![ReleaseAsset {
            name: "Easilith-Setup-1.4.0.exe".into(),
            download_url: "https://github.com/aidsoul/easilith/releases/download/v1.4.0/Easilith-Setup-1.4.0.exe".into(),
            size: 3_200_000,
        }];
        assert!(select_release_assets(&setup_only).is_none());
    }

    #[test]
    fn select_installer_when_inno_installed_and_pe32_valid() {
        let mut pe32 = vec![0u8; 0x120];
        pe32[0] = b'M';
        pe32[1] = b'Z';
        pe32[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        pe32[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe32[0x84] = 0x4C;
        pe32[0x85] = 0x01; // I386 (Inno Setup 6 stub)
        assert!(is_valid_pe_bytes(&pe32));
        assert!(!is_valid_pe64_bytes(&pe32));

        let assets = vec![
            ReleaseAsset {
                name: "Easilith-Portable-1.4.1.zip".into(),
                download_url: "https://github.com/aidsoul/easilith/releases/download/v1.4.1/Easilith-Portable-1.4.1.zip".into(),
                size: 2_500_000,
            },
            ReleaseAsset {
                name: "Easilith-Portable-1.4.1.zip.sha256".into(),
                download_url: "https://github.com/aidsoul/easilith/releases/download/v1.4.1/Easilith-Portable-1.4.1.zip.sha256".into(),
                size: 98,
            },
            ReleaseAsset {
                name: "Easilith-Setup-1.4.1.exe".into(),
                download_url: "https://github.com/aidsoul/easilith/releases/download/v1.4.1/Easilith-Setup-1.4.1.exe".into(),
                size: 3_200_000,
            },
            ReleaseAsset {
                name: "Easilith-Setup-1.4.1.exe.sha256".into(),
                download_url: "https://github.com/aidsoul/easilith/releases/download/v1.4.1/Easilith-Setup-1.4.1.exe.sha256".into(),
                size: 95,
            },
        ];

        let (setup, setup_sha) =
            select_release_assets_for(&assets, true).expect("must pick setup exe for inno install");
        assert_eq!(setup.name, "Easilith-Setup-1.4.1.exe");
        assert_eq!(
            setup_sha.map(|s| s.name.as_str()),
            Some("Easilith-Setup-1.4.1.exe.sha256")
        );

        let (port, port_sha) =
            select_release_assets_for(&assets, false).expect("must pick portable zip");
        assert_eq!(port.name, "Easilith-Portable-1.4.1.zip");
        assert_eq!(
            port_sha.map(|s| s.name.as_str()),
            Some("Easilith-Portable-1.4.1.zip.sha256")
        );
    }
}
