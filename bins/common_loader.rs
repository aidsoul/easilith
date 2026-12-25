// Shared minimal Win32 loader for `easilith_core.dll` (included by `bins/*/src/main.rs`).
// Zero extra crate dependencies so each thin executable compiles cleanly and stays tiny.

#[cfg(windows)]
mod loader {
    use std::ffi::c_void;

    const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_OK: u32 = 0x0000_0000;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetDefaultDllDirectories(directory_flags: u32) -> i32;
        fn GetModuleFileNameW(hmodule: isize, lp_filename: *mut u16, n_size: u32) -> u32;
        fn GetFileAttributesW(lp_file_name: *const u16) -> u32;
        fn LoadLibraryExW(lp_lib_file_name: *const u16, hfile: isize, dw_flags: u32) -> isize;
        fn GetProcAddress(hmodule: isize, lp_proc_name: *const u8) -> *const c_void;
        fn ExitProcess(u_exit_code: u32) -> !;
    }

    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: isize,
            lp_text: *const u16,
            lp_caption: *const u16,
            u_type: u32,
        ) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn show_error_and_exit(title: &str, message: &str) -> ! {
        let title_w = to_wide(title);
        let msg_w = to_wide(message);
        unsafe {
            let _ = MessageBoxW(0, msg_w.as_ptr(), title_w.as_ptr(), MB_OK | MB_ICONERROR);
            ExitProcess(1);
        }
    }

    fn sibling_dll_path() -> Option<Vec<u16>> {
        let mut buf = vec![0u16; 32_768];
        let len = unsafe { GetModuleFileNameW(0, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if len == 0 || len >= buf.len() {
            return None;
        }
        let exe_path = String::from_utf16_lossy(&buf[..len]);
        let sep_idx = exe_path.rfind(['\\', '/'])?;
        let dir = &exe_path[..=sep_idx];
        Some(to_wide(&format!("{dir}easilith_core.dll")))
    }

    pub fn run_core_export(app_title: &str, export_name_nul: &[u8]) -> ! {
        unsafe {
            let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);

            let Some(dll_w) = sibling_dll_path() else {
                show_error_and_exit(
                    app_title,
                    "Не удалось определить путь к каталогу приложения.",
                );
            };

            let attrs = GetFileAttributesW(dll_w.as_ptr());
            if attrs == INVALID_FILE_ATTRIBUTES {
                show_error_and_exit(
                    app_title,
                    "Не найден файл easilith_core.dll рядом с программой.\nПереустановите Easilith или распакуйте архив целиком.",
                );
            }
            if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                show_error_and_exit(
                    app_title,
                    "Запуск заблокирован: easilith_core.dll является символической ссылкой или точкой повторного разбора.",
                );
            }

            let hmod = LoadLibraryExW(
                dll_w.as_ptr(),
                0,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if hmod == 0 {
                show_error_and_exit(
                    app_title,
                    "Не удалось загрузить easilith_core.dll.\nПроверьте целостность файлов установки Easilith.",
                );
            }

            let proc_addr = GetProcAddress(hmod, export_name_nul.as_ptr());
            if proc_addr.is_null() {
                show_error_and_exit(
                    app_title,
                    "Версия easilith_core.dll несовместима с этим исполняемым файлом.\nОбновите или переустановите Easilith.",
                );
            }

            let entry: extern "C" fn() -> i32 = std::mem::transmute(proc_addr);
            let exit_code = entry();
            ExitProcess(exit_code as u32);
        }
    }
}

#[cfg(not(windows))]
mod loader {
    pub fn run_core_export(_app_title: &str, _export_name_nul: &[u8]) -> ! {
        std::process::exit(0);
    }
}
