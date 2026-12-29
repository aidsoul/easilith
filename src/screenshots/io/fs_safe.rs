use super::*;

/// Opens a native Windows Save File dialog (`IFileSaveDialog`) for exporting edited images
/// as PNG, WebP, or JPEG. Callers MUST NOT hold any `RefCell` borrow across this modal call.
pub(crate) fn pick_save_image_dialog(
    owner: HWND,
    default_stem: &str,
    default_format: ScreenshotFormat,
) -> Option<(PathBuf, ScreenshotFormat)> {
    unsafe {
        let hr_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let should_uninit = hr_init.is_ok();

        struct ComUninitGuard(bool);
        impl Drop for ComUninitGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe {
                        CoUninitialize();
                    }
                }
            }
        }
        let _com_guard = ComUninitGuard(should_uninit);

        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM)
            .ok()?;

        let filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("PNG с прозрачностью (*.png)"),
                pszSpec: w!("*.png"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("WebP (*.webp)"),
                pszSpec: w!("*.webp"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("JPEG (*.jpg; *.jpeg)"),
                pszSpec: w!("*.jpg;*.jpeg"),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);

        let (type_idx, default_ext, ext_str) = match default_format {
            ScreenshotFormat::Png => (1u32, w!("png"), "png"),
            ScreenshotFormat::WebP => (2u32, w!("webp"), "webp"),
            ScreenshotFormat::Jpeg => (3u32, w!("jpg"), "jpg"),
        };
        let _ = dialog.SetFileTypeIndex(type_idx);
        let _ = dialog.SetDefaultExtension(default_ext);

        let stem_clean = if default_stem.trim().is_empty() {
            "easilith_edit"
        } else {
            default_stem.trim()
        };
        let fname_wide = to_wide(&format!("{stem_clean}.{ext_str}"));
        let _ = dialog.SetFileName(PCWSTR(fname_wide.as_ptr()));

        if dialog.Show(owner).is_err() {
            return None;
        }

        let chosen_idx = dialog.GetFileTypeIndex().unwrap_or(type_idx);
        let fallback_fmt = match chosen_idx {
            2 => ScreenshotFormat::WebP,
            3 => ScreenshotFormat::Jpeg,
            _ => ScreenshotFormat::Png,
        };

        let item: IShellItem = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));

        let text = path_str?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut path = PathBuf::from(trimmed);
        if path.extension().is_none() {
            let ext = match fallback_fmt {
                ScreenshotFormat::Png => "png",
                ScreenshotFormat::WebP => "webp",
                ScreenshotFormat::Jpeg => "jpg",
            };
            path.set_extension(ext);
        }
        let fmt = format_from_path(&path, fallback_fmt);
        Some((path, fmt))
    }
}

/// Validates target extension/path safety and atomically writes an exported image file.
pub(crate) fn save_image_atomic(target_path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if !is_allowed_screenshot_extension(target_path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Поддерживаются только расширения .png, .webp, .jpg и .jpeg",
        ));
    }
    overwrite_screenshot_atomic(target_path, bytes)
}

/// Atomically writes screenshot bytes into either:
/// - `ByProcessAndMonth`: `<root_dir>\<ИмяПроцесса>\<ГГГГ-ММ>\<ГГГГ-ММ-ДД_ЧЧ-ММ-СС>_<ИмяПроцесса>.<ext>`
/// - `ByMonth`: `<root_dir>\<Месяц.Год>\<ГГГГ-ММ-ДД_ЧЧ-ММ-СС>_<ИмяПроцесса>.<ext>`
/// with full symlink / reparse-point & TOCTOU protection on every directory level.
pub(crate) fn save_screenshot_organized_atomic(
    root_dir: &Path,
    format: ScreenshotFormat,
    folder_mode: ScreenshotFolderMode,
    process_stem: &str,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    validate_or_create_safe_dir(root_dir)?;

    let st = unsafe { GetLocalTime() };
    let clean_proc = sanitize_process_stem(process_stem);
    let month_clamped = st.wMonth.clamp(1, 12);

    let (proc_dir, target_dir) = match folder_mode {
        ScreenshotFolderMode::ByProcessAndMonth => {
            let proc_dir = root_dir.join(&clean_proc);
            validate_or_create_safe_dir(&proc_dir)?;
            let month_folder = format!("{:04}-{:02}", st.wYear, month_clamped);
            let month_dir = proc_dir.join(month_folder);
            validate_or_create_safe_dir(&month_dir)?;
            (Some(proc_dir), month_dir)
        }
        ScreenshotFolderMode::ByMonth => {
            let month_idx = (month_clamped - 1) as usize;
            let month_folder = format!("{}.{:04}", RUSSIAN_MONTHS[month_idx], st.wYear);
            let month_dir = root_dir.join(month_folder);
            validate_or_create_safe_dir(&month_dir)?;
            (None, month_dir)
        }
    };

    let stem = format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}_{}",
        st.wYear, month_clamped, st.wDay, st.wHour, st.wMinute, st.wSecond, clean_proc
    );

    let tmp_path = stage_temp_file(&target_dir, ".easilith_shot_", bytes)?;

    // Re-verify every directory level immediately before atomic rename (TOCTOU mitigation).
    let dir_check = verify_real_non_reparse_dir(root_dir)
        .and_then(|_| {
            if let Some(ref pdir) = proc_dir {
                verify_real_non_reparse_dir(pdir)
            } else {
                Ok(())
            }
        })
        .and_then(|_| verify_real_non_reparse_dir(&target_dir));
    if let Err(err) = dir_check {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    let ext = format.extension();
    let tmp_wide = to_wide(&tmp_path.to_string_lossy());

    for suffix in 0u32..100 {
        let final_name = if suffix == 0 {
            format!("{}.{}", stem, ext)
        } else {
            format!("{}_{:02}.{}", stem, suffix, ext)
        };
        let final_path = target_dir.join(final_name);

        if fs::symlink_metadata(&final_path).is_ok() {
            continue;
        }

        let final_wide = to_wide(&final_path.to_string_lossy());
        let mut collided = false;

        for lock_retry in 0u32..6 {
            let err_code = match unsafe {
                MoveFileW(PCWSTR(tmp_wide.as_ptr()), PCWSTR(final_wide.as_ptr()))
            } {
                Ok(()) => return Ok(final_path),
                Err(err) => {
                    let hr = err.code().0 as u32;
                    if (hr >> 16) == 0x8007 {
                        hr & 0xFFFF
                    } else {
                        hr
                    }
                }
            };

            if err_code == ERROR_ALREADY_EXISTS || err_code == ERROR_FILE_EXISTS {
                collided = true;
                break;
            }
            if matches!(
                err_code,
                ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION | ERROR_ACCESS_DENIED
            ) && lock_retry < 5
            {
                thread::sleep(Duration::from_millis(20));
                continue;
            }

            let _ = fs::remove_file(&tmp_path);
            return Err(std::io::Error::from_raw_os_error(err_code as i32));
        }

        if !collided {
            break;
        }
    }

    let _ = fs::remove_file(&tmp_path);
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Не удалось атомарно сохранить файл скриншота без перезаписи",
    ))
}

/// Atomically overwrites an existing screenshot file in place (used by the Annotation Editor
/// "Сохранить" action so edited screenshots never leave duplicates in History).
pub(crate) fn overwrite_screenshot_atomic(target_path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = target_path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Некорректный путь целевого скриншота",
        )
    })?;
    validate_or_create_safe_dir(parent)?;
    if fs::symlink_metadata(target_path).is_ok() {
        verify_safe_existing_file(target_path)?;
    }

    let tmp_path = stage_temp_file(parent, ".easilith_edit_", bytes)?;

    if let Err(err) = verify_real_non_reparse_dir(parent).and_then(|_| {
        if fs::symlink_metadata(target_path).is_ok() {
            verify_safe_existing_file(target_path)
        } else {
            Ok(())
        }
    }) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    let tmp_wide = to_wide(&tmp_path.to_string_lossy());
    let target_wide = to_wide(&target_path.to_string_lossy());

    for lock_retry in 0u32..8 {
        let err_code = match unsafe {
            MoveFileExW(
                PCWSTR(tmp_wide.as_ptr()),
                PCWSTR(target_wide.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } {
            Ok(()) => return Ok(()),
            Err(err) => {
                let hr = err.code().0 as u32;
                if (hr >> 16) == 0x8007 {
                    hr & 0xFFFF
                } else {
                    hr
                }
            }
        };

        if matches!(
            err_code,
            ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION | ERROR_ACCESS_DENIED
        ) && lock_retry < 7
        {
            thread::sleep(Duration::from_millis(25));
            continue;
        }

        let _ = fs::remove_file(&tmp_path);
        return Err(std::io::Error::from_raw_os_error(err_code as i32));
    }

    let _ = fs::remove_file(&tmp_path);
    Err(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "Не удалось атомарно перезаписать файл скриншота",
    ))
}

pub(super) fn stage_temp_file(dir: &Path, prefix: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    for attempt in 0u32..16 {
        let tmp_candidate = dir.join(format!("{}{}_{:x}_{}.tmp", prefix, pid, nanos, attempt));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(windows)]
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);

        match opts.open(&tmp_candidate) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&tmp_candidate);
                    return Err(err);
                }
                drop(file);
                return Ok(tmp_candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Не удалось создать временный файл скриншота",
    ))
}

pub(crate) fn is_dangerous_reparse_with_meta(path: &Path, meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return match query_reparse_tag(path, meta.is_dir()) {
                Some(tag) => {
                    tag == 0
                        || (tag & REPARSE_TAG_NAME_SURROGATE_BIT) != 0
                        || tag == IO_REPARSE_TAG_SYMLINK
                        || tag == IO_REPARSE_TAG_MOUNT_POINT
                }
                None => true,
            };
        }
    }
    #[cfg(not(windows))]
    let _ = path;
    false
}

pub(crate) fn is_dangerous_reparse_path(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    is_dangerous_reparse_with_meta(path, &meta)
}

pub(crate) fn is_allowed_screenshot_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("png") | Some("webp") | Some("jpg") | Some("jpeg")
    )
}

pub(crate) fn is_supported_image_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("png")
            | Some("webp")
            | Some("jpg")
            | Some("jpeg")
            | Some("jfif")
            | Some("bmp")
            | Some("dib")
            | Some("gif")
            | Some("tif")
            | Some("tiff")
            | Some("ico")
            | Some("avif")
            | Some("jxl")
            | Some("heic")
            | Some("heif")
    )
}

pub(crate) fn verify_safe_screenshot_file(path: &Path) -> std::io::Result<()> {
    if !is_allowed_screenshot_extension(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Неподдерживаемое расширение файла скриншота",
        ));
    }
    verify_safe_ancestors_and_file(path)
}

pub(crate) fn verify_safe_image_file(path: &Path) -> std::io::Result<()> {
    if !is_supported_image_extension(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Неподдерживаемое расширение файла изображения",
        ));
    }
    verify_safe_ancestors_and_file(path)
}

pub(super) fn verify_safe_ancestors_and_file(path: &Path) -> std::io::Result<()> {
    let mut ancestor = path.parent();
    while let Some(cur) = ancestor {
        if cur.as_os_str().is_empty() || cur.parent().is_none() {
            break;
        }
        if let Ok(meta) = fs::symlink_metadata(cur) {
            verify_real_non_reparse_dir_with_meta(cur, &meta)?;
        }
        ancestor = cur.parent();
    }
    verify_safe_existing_file(path)
}

pub(crate) fn verify_safe_existing_file(path: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if is_dangerous_reparse_with_meta(path, &meta) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Файл является символической ссылкой или точкой перенаправления",
        ));
    }
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Указанный путь не является файлом",
        ));
    }
    Ok(())
}

pub(crate) fn validate_or_create_safe_dir(dir: &Path) -> std::io::Result<()> {
    let mut ancestor = dir.parent();
    while let Some(cur) = ancestor {
        if cur.as_os_str().is_empty() || cur.parent().is_none() {
            break;
        }
        if let Ok(meta) = fs::symlink_metadata(cur) {
            verify_real_non_reparse_dir_with_meta(cur, &meta)?;
        }
        ancestor = cur.parent();
    }

    match fs::symlink_metadata(dir) {
        Ok(meta) => verify_real_non_reparse_dir_with_meta(dir, &meta),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir)?;
            verify_real_non_reparse_dir(dir)
        }
        Err(e) => Err(e),
    }
}

fn verify_real_non_reparse_dir_with_meta(dir: &Path, meta: &fs::Metadata) -> std::io::Result<()> {
    if is_dangerous_reparse_with_meta(dir, meta) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Целевая папка является символической ссылкой или точкой соединения (junction)",
        ));
    }
    if !meta.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Указанный путь не является каталогом",
        ));
    }
    Ok(())
}

pub(crate) fn verify_real_non_reparse_dir(dir: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    verify_real_non_reparse_dir_with_meta(dir, &meta)
}

#[cfg(windows)]
pub(super) fn query_reparse_tag(path: &Path, is_dir: bool) -> Option<u32> {
    let wide = to_wide(&path.to_string_lossy());
    let flags = if is_dir {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    } else {
        FILE_FLAG_OPEN_REPARSE_POINT
    };
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            0,
        );
        if handle == INVALID_HANDLE_VAL || handle == 0 {
            return None;
        }
        let mut info = FileAttributeTagInfo {
            file_attributes: 0,
            reparse_tag: 0,
        };
        let ok = GetFileInformationByHandleEx(
            handle,
            FILE_ATTRIBUTE_TAG_INFO_CLASS,
            (&mut info as *mut FileAttributeTagInfo).cast(),
            size_of::<FileAttributeTagInfo>() as u32,
        ) != 0;
        let _ = CloseHandle(handle);
        if ok {
            Some(info.reparse_tag)
        } else {
            None
        }
    }
}

