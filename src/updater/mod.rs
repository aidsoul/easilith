mod apply;
mod network;
mod release;
mod verify;

#[cfg(test)]
mod tests;

pub use apply::{
    cleanup_stale_update_artifacts, report_apply_update_error, run_apply_update_process,
    spawn_apply_update,
};
pub(crate) use network::parse_allowed_https_url;
#[cfg(test)]
pub(crate) use release::{
    is_newer_version, parse_github_release_json, parse_stable_semver, select_release_assets,
    select_release_assets_for,
};
#[cfg(test)]
pub(crate) use verify::{
    decode_checksum_text, is_portable_zip_asset_name, is_valid_pe64_bytes, is_valid_pe_bytes,
    is_valid_zip_bytes, parse_sha256_for_asset,
};

use network::{download_and_verify_release, fetch_latest_release};
use release::normalize_version_str;
use verify::is_hex_sha256;

use crate::diag_log;
use crate::ipc::{UpdatePhase, UpdateStatusSnapshot};
use crate::ui_common::toast;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
#[cfg(windows)]
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::Foundation::HWND;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const GITHUB_RELEASES_URL: &str = "https://github.com/aidsoul/easilith/releases";
pub const GITHUB_LATEST_API_URL: &str =
    "https://api.github.com/repos/aidsoul/easilith/releases/latest";
pub const UPDATE_CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;

/// Posted from background update threads to `daemon_hwnd` whenever `UpdateStatusSnapshot` changes.
pub const WM_APP_UPDATE_STATE: u32 = 0x8018;
/// Posted from the download/verify thread to `daemon_hwnd` when a verified staged binary is ready.
pub const WM_APP_UPDATE_APPLY_NOW: u32 = 0x8019;

pub(super) const MAX_API_JSON_BYTES: usize = 512 * 1024;
pub(super) const MAX_SHA256_FILE_BYTES: usize = 64 * 1024;
pub(super) const MIN_EXE_BYTES: u64 = 256 * 1024;
pub(super) const MIN_BUNDLE_PE_BYTES: u64 = 16 * 1024;
pub(super) const MAX_EXE_BYTES: u64 = 128 * 1024 * 1024;
pub(super) const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;
pub(super) const PROGRESS_NOTIFY_INTERVAL: Duration = Duration::from_millis(120);
pub(super) const MAX_REDIRECTS: usize = 6;
pub(super) const BUNDLE_FILES: &[&str] = &[
    "easilith.exe",
    "easilith-editor.exe",
    "easilith-viewer.exe",
    "easilith_core.dll",
];

#[cfg(windows)]
pub(super) const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
pub(super) const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
#[cfg(windows)]
pub(super) const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
pub(super) const FILE_SHARE_READ_ONLY: u32 = 0x0000_0001;
#[cfg(windows)]
pub(super) const FILE_SHARE_DELETE: u32 = 0x0000_0004;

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
pub(super) struct UpdaterInternal {
    pub(super) snapshot: UpdateStatusSnapshot,
    pub(super) release: Option<ReleaseInfo>,
    pub(super) staged_path: Option<PathBuf>,
    pub(super) staged_sha256: Option<String>,
    pub(super) relaunch_settings: bool,
    pub(super) worker_active: bool,
    pub(super) apply_in_progress: bool,
    pub(super) download_generation: u64,
    pub(super) pending_check_ts: Option<u64>,
    pub(super) last_toast_version: String,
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
        let mut removed_staged: Option<PathBuf> = None;
        let snap = if let Ok(mut g) = self.inner.lock() {
            if !trimmed.is_empty() && g.snapshot.available_version.eq_ignore_ascii_case(&trimmed) {
                g.snapshot = UpdateStatusSnapshot {
                    phase: UpdatePhase::UpToDate,
                    checked_at_unix: g.snapshot.checked_at_unix,
                    ..Default::default()
                };
                g.release = None;
                removed_staged = g.staged_path.take();
                g.staged_sha256 = None;
                g.download_generation = g.download_generation.wrapping_add(1);
                changed = true;
            }
            g.snapshot.clone()
        } else {
            UpdateStatusSnapshot::default()
        };
        if let Some(old_path) = removed_staged {
            let _ = fs::remove_file(old_path);
        }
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

                        let (show_toast, discard_staged) = if let Ok(mut g) = inner.lock() {
                            g.worker_active = false;
                            g.pending_check_ts = Some(checked_at);
                            let old_staged = g.staged_path.take();
                            g.staged_sha256 = None;
                            if silent_background && skip_match {
                                g.release = None;
                                g.snapshot = UpdateStatusSnapshot {
                                    phase: UpdatePhase::UpToDate,
                                    checked_at_unix: checked_at,
                                    ..Default::default()
                                };
                                (false, old_staged)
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
                                (should_toast, old_staged)
                            }
                        } else {
                            (false, None)
                        };
                        if let Some(old_path) = discard_staged {
                            let _ = fs::remove_file(old_path);
                        }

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
                        let discard_staged = if let Ok(mut g) = inner.lock() {
                            g.worker_active = false;
                            g.pending_check_ts = Some(checked_at);
                            g.release = None;
                            let old_staged = g.staged_path.take();
                            g.staged_sha256 = None;
                            g.snapshot = UpdateStatusSnapshot {
                                phase: UpdatePhase::UpToDate,
                                checked_at_unix: checked_at,
                                ..Default::default()
                            };
                            old_staged
                        } else {
                            None
                        };
                        if let Some(old_path) = discard_staged {
                            let _ = fs::remove_file(old_path);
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
        let (release, dl_gen, discard_staged) = {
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
            g.download_generation = g.download_generation.wrapping_add(1);
            let gen = g.download_generation;
            let old_staged = g.staged_path.take();
            g.staged_sha256 = None;
            g.snapshot.phase = UpdatePhase::Downloading;
            g.snapshot.downloaded_bytes = 0;
            g.snapshot.total_bytes = rel.exe_size;
            g.snapshot.sha256_verified = false;
            g.snapshot.error.clear();
            (rel, gen, old_staged)
        };
        if let Some(old_path) = discard_staged {
            let _ = fs::remove_file(old_path);
        }

        post_daemon_msg(self.daemon_hwnd_raw, WM_APP_UPDATE_STATE);

        let inner = Arc::clone(&self.inner);
        let hwnd_raw = self.daemon_hwnd_raw;

        let spawn_res = thread::Builder::new()
            .name("easilith-update-dl".into())
            .spawn(move || {
                match download_and_verify_release(&release, &inner, hwnd_raw) {
                    Ok((staged_path, verified_sha256)) => {
                        let mut discard_staged = None;
                        let mut publish = false;
                        if let Ok(mut g) = inner.lock() {
                            g.worker_active = false;
                            if g.download_generation == dl_gen {
                                g.staged_path = Some(staged_path);
                                g.staged_sha256 = Some(verified_sha256);
                                g.snapshot.phase = UpdatePhase::ReadyToApply;
                                g.snapshot.sha256_verified = true;
                                g.snapshot.error.clear();
                                publish = true;
                            } else {
                                discard_staged = Some(staged_path);
                            }
                        }
                        if let Some(old_path) = discard_staged {
                            let _ = fs::remove_file(old_path);
                        }
                        if publish {
                            post_daemon_msg(hwnd_raw, WM_APP_UPDATE_STATE);
                            post_daemon_msg(hwnd_raw, WM_APP_UPDATE_APPLY_NOW);
                        }
                    }
                    Err(err) => {
                        diag_log::log_error("updater", format!("Update download/verify failed: {}", err));
                        let mut publish = false;
                        if let Ok(mut g) = inner.lock() {
                            g.worker_active = false;
                            if g.download_generation == dl_gen {
                                g.staged_path = None;
                                g.staged_sha256 = None;
                                g.snapshot.phase = UpdatePhase::Error;
                                g.snapshot.error = err;
                                publish = true;
                            }
                        }
                        if publish {
                            post_daemon_msg(hwnd_raw, WM_APP_UPDATE_STATE);
                        }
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
pub(super) fn post_daemon_msg(hwnd_raw: isize, msg: u32) {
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

