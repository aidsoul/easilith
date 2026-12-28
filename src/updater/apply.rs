use super::verify::{
    is_hex_sha256, is_valid_pe64_bytes, is_valid_pe_bytes, is_valid_zip_bytes, Sha256Hasher,
};
use super::{
    ApplyUpdateArgs, BUNDLE_FILES, DOWNLOAD_CHUNK_BYTES, MAX_EXE_BYTES, MIN_BUNDLE_PE_BYTES,
    MIN_EXE_BYTES,
};
#[cfg(windows)]
use super::{
    CREATE_NO_WINDOW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_DELETE, FILE_SHARE_READ_ONLY,
};
use crate::config::reject_symlink_path;
use crate::diag_log;
use crate::ui_common::{to_wide, toast};
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::mem::size_of;
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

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
            cleanup_temp_files_in_dir(dir, ".easilith_verified_");
            cleanup_temp_dirs_in_dir(dir, ".easilith_extract_");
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

pub(super) fn resolve_update_staging_dir() -> Option<PathBuf> {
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

pub(super) fn is_legacy_staged_self(path: &Path) -> bool {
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
pub(super) enum StagedKind {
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

pub(super) fn is_current_install_inno() -> bool {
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
    reject_symlink_path(target_dir, "Отклонён каталог установки через символическую ссылку")
        .map_err(|e| e.to_string())?;

    // When elevated (e.g. Program Files), keep both the verified ZIP copy and the extraction
    // directory inside admin-protected `target_dir` to close the TOCTOU swap window against
    // non-elevated processes writing into `%LOCALAPPDATA%\Easilith\updates`.
    #[cfg(windows)]
    let elevated_protected = de_elevate_relaunch && crate::ipc::is_process_elevated();
    #[cfg(not(windows))]
    let elevated_protected = {
        let _ = de_elevate_relaunch;
        false
    };

    let (verified_zip, extract_dir) = if elevated_protected {
        (
            target_dir.join(format!(".easilith_verified_{}.zip", std::process::id())),
            target_dir.join(format!(".easilith_extract_{}", std::process::id())),
        )
    } else {
        (
            stage_dir.join(format!("easilith_update_verified_{}.zip", std::process::id())),
            stage_dir.join(format!("easilith_extract_{}", std::process::id())),
        )
    };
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
    cmd.current_dir(if elevated_protected {
        target_dir
    } else {
        stage_dir
    })
        .arg("/VERYSILENT")
        .arg("/SUPPRESSMSGBOXES")
        .arg("/NORESTART")
        .arg("/CLOSEAPPLICATIONS")
        .arg(post_update_param);
    #[cfg(windows)]
    {
        let dir_str = target_dir.to_string_lossy();
        let dir_trimmed = dir_str.trim_end_matches(['\\', '/']);
        if dir_trimmed.len() == 2 && dir_trimmed.as_bytes()[1] == b':' {
            cmd.raw_arg(format!("/DIR=\"{}\\\\\"", dir_trimmed));
        } else {
            cmd.raw_arg(format!("/DIR=\"{}\"", dir_trimmed));
        }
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
            ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION, WIN32_ERROR,
        };
        use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING};

        let from_w = to_wide(&from.to_string_lossy());
        let to_w = to_wide(&to.to_string_lossy());

        let mut last_err = 0u32;
        for attempt in 0..20 {
            let err = match unsafe {
                MoveFileExW(
                    PCWSTR(from_w.as_ptr()),
                    PCWSTR(to_w.as_ptr()),
                    MOVEFILE_REPLACE_EXISTING,
                )
            } {
                Ok(()) => return Ok(()),
                Err(e) => {
                    let hr = e.code().0 as u32;
                    let code = if (hr >> 16) == 0x8007 {
                        hr & 0xFFFF
                    } else {
                        hr
                    };
                    WIN32_ERROR(code)
                }
            };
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

