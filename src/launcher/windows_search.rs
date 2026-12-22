use super::index::{fold_lower, fuzzy_score, swap_ru_en_layout, ItemKind, ResultSection, SearchResult};

/// Ephemeral snapshot of a currently open switchable top-level window.
/// Collected strictly on demand when `Win+F` opens and dropped immediately when it hides (0 background RAM).
#[derive(Debug, Clone)]
pub struct OpenWindowEntry {
    pub hwnd_raw: isize,
    pub title: String,
    pub title_fold: String,
    pub exe_name: String,
    pub exe_fold: String,
    pub exe_path: String,
}

/// Searches the ephemeral open-windows snapshot by window title and process executable name
/// (with RU/EN keyboard layout fallback).
pub fn search_open_windows(
    windows: &[OpenWindowEntry],
    raw_query: &str,
    max_results: usize,
    exclusive_mode: bool,
) -> Vec<SearchResult> {
    let max_out = max_results.clamp(1, 12);
    let trimmed = raw_query.trim();

    if trimmed.is_empty() {
        if !exclusive_mode {
            return Vec::new();
        }
        return windows
            .iter()
            .take(max_out)
            .enumerate()
            .map(|(i, w)| make_window_result(w, Vec::new(), 5_000 - (i as i32) * 10))
            .collect();
    }

    let q_fold = fold_lower(trimmed);
    let q_chars: Vec<char> = q_fold.chars().collect();
    if q_chars.is_empty() {
        return Vec::new();
    }
    let q_swapped: Option<Vec<char>> = swap_ru_en_layout(&q_fold).map(|s| s.chars().collect());

    let mut scored: Vec<(i32, usize, Vec<u16>)> = Vec::new();
    let mut name_buf: Vec<char> = Vec::with_capacity(128);
    let mut pos_buf_a: Vec<u16> = Vec::with_capacity(32);
    let mut pos_buf_b: Vec<u16> = Vec::with_capacity(32);

    for (idx, win) in windows.iter().enumerate() {
        let mut best_score: Option<i32> = None;
        let mut best_positions: Vec<u16> = Vec::new();

        // 1. Match against window title (captures character positions for UI highlighting).
        name_buf.clear();
        name_buf.extend(win.title_fold.chars());
        if name_buf.len() >= q_chars.len() {
            pos_buf_a.clear();
            if let Some(sc) = fuzzy_score(&q_chars, &name_buf, &win.title, &mut pos_buf_a) {
                best_score = Some(sc + 180);
                best_positions = pos_buf_a.clone();
            }
            if let Some(ref sw) = q_swapped {
                pos_buf_b.clear();
                if let Some(sc) = fuzzy_score(sw, &name_buf, &win.title, &mut pos_buf_b) {
                    let adj = sc - 15 + 180;
                    if best_score.map(|cur| adj > cur).unwrap_or(true) {
                        best_score = Some(adj);
                        best_positions = pos_buf_b.clone();
                    }
                }
            }
        }

        // 2. Match against process executable name and stem (e.g. `code.exe` / `code`).
        if !win.exe_fold.is_empty() {
            let stem_fold = win.exe_fold.strip_suffix(".exe").unwrap_or(&win.exe_fold);
            let stem_orig = win
                .exe_name
                .strip_suffix(".exe")
                .or_else(|| win.exe_name.strip_suffix(".EXE"))
                .unwrap_or(&win.exe_name);

            for (candidate_fold, candidate_orig) in
                [(stem_fold, stem_orig), (win.exe_fold.as_str(), win.exe_name.as_str())]
            {
                name_buf.clear();
                name_buf.extend(candidate_fold.chars());
                if name_buf.len() < q_chars.len() {
                    continue;
                }
                pos_buf_a.clear();
                if let Some(sc) = fuzzy_score(&q_chars, &name_buf, candidate_orig, &mut pos_buf_a) {
                    let adj = sc + 120;
                    if best_score.map(|cur| adj > cur).unwrap_or(true) {
                        best_score = Some(adj);
                        // Title didn't win, so avoid highlighting mismatched indices in title.
                        best_positions.clear();
                    }
                }
                if let Some(ref sw) = q_swapped {
                    pos_buf_b.clear();
                    if let Some(sc) = fuzzy_score(sw, &name_buf, candidate_orig, &mut pos_buf_b) {
                        let adj = sc - 15 + 120;
                        if best_score.map(|cur| adj > cur).unwrap_or(true) {
                            best_score = Some(adj);
                            best_positions.clear();
                        }
                    }
                }
            }
        }

        if let Some(sc) = best_score {
            // Slight Z-order tie-breaker favoring more recently used windows.
            let z_bonus = (20 - idx.min(20) as i32).max(0);
            scored.push((sc + z_bonus, idx, best_positions));
        }
    }

    scored.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    scored
        .into_iter()
        .take(max_out)
        .map(|(sc, idx, pos)| make_window_result(&windows[idx], pos, sc))
        .collect()
}

fn make_window_result(
    win: &OpenWindowEntry,
    match_positions: Vec<u16>,
    score: i32,
) -> SearchResult {
    let subtitle = if win.exe_name.is_empty() {
        "Открытое окно".into()
    } else {
        format!("Окно  ·  {}", win.exe_name)
    };
    SearchResult {
        path_key: format!("win::{}", win.hwnd_raw),
        path_orig: win.exe_path.clone(),
        name_orig: win.title.clone(),
        subtitle,
        kind: ItemKind::OpenWindow,
        section: ResultSection::None,
        match_positions,
        score,
        color_swatch: None,
        window_hwnd: win.hwnd_raw,
    }
}

// ============================================================================
// Win32 On-Demand Window Enumeration & Activation
// ============================================================================

#[cfg(windows)]
pub fn collect_open_windows(exclude_hwnd: isize) -> Vec<OpenWindowEntry> {
    use std::mem::size_of;
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetAncestor, GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId,
        IsWindowVisible, GA_ROOTOWNER, GWLP_HWNDPARENT, GWL_EXSTYLE, GWL_STYLE, WS_CHILD,
        WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    struct EnumCtx {
        exclude_hwnd: isize,
        out: Vec<OpenWindowEntry>,
    }

    unsafe fn query_exe_path_and_name(hwnd: HWND) -> (String, String) {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return (String::new(), String::new());
        }
        let Ok(hproc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (String::new(), String::new());
        };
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
            return (String::new(), String::new());
        }
        let wide = &buf[..(size as usize).min(buf.len())];
        let full_path = String::from_utf16_lossy(wide);
        let name_start = wide
            .iter()
            .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)
            .map(|idx| idx + 1)
            .unwrap_or(0);
        let exe_name = String::from_utf16_lossy(&wide[name_start..]);
        (full_path, exe_name)
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if lparam.0 == 0 || hwnd.0.is_null() {
            return BOOL::from(true);
        }
        let ctx = &mut *(lparam.0 as *mut EnumCtx);
        let raw = hwnd.0 as isize;
        if raw == ctx.exclude_hwnd {
            return BOOL::from(true);
        }
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL::from(true);
        }

        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        if (style & (WS_CHILD.0 as isize)) != 0 {
            return BOOL::from(true);
        }

        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let has_app_window = (ex_style & (WS_EX_APPWINDOW.0 as isize)) != 0;
        if !has_app_window
            && (ex_style & ((WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize)) != 0
        {
            return BOOL::from(true);
        }

        if !has_app_window {
            let owner_ptr = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT);
            let root_owner = GetAncestor(hwnd, GA_ROOTOWNER);
            if owner_ptr != 0 || (!root_owner.0.is_null() && root_owner != hwnd) {
                return BOOL::from(true);
            }
        }

        if crate::window_filter::hwnd_matches_class_list(
            hwnd,
            crate::window_filter::IGNORED_SWITCHER_CLASSES,
        ) {
            return BOOL::from(true);
        }

        let mut title_buf = [0u16; 256];
        let title_len = GetWindowTextW(hwnd, &mut title_buf) as usize;
        if title_len == 0 {
            return BOOL::from(true);
        }
        let title = String::from_utf16_lossy(&title_buf[..title_len]);
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return BOOL::from(true);
        }

        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return BOOL::from(true);
        }

        let (exe_path, exe_name) = query_exe_path_and_name(hwnd);
        let title_owned = trimmed.to_string();
        let title_fold = fold_lower(&title_owned);
        let exe_fold = fold_lower(&exe_name);

        ctx.out.push(OpenWindowEntry {
            hwnd_raw: raw,
            title: title_owned,
            title_fold,
            exe_name,
            exe_fold,
            exe_path,
        });

        BOOL::from(true)
    }

    let mut ctx = EnumCtx {
        exclude_hwnd,
        out: Vec::with_capacity(24),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM(&mut ctx as *mut EnumCtx as isize),
        );
    }
    ctx.out
}

#[cfg(not(windows))]
pub fn collect_open_windows(_exclude_hwnd: isize) -> Vec<OpenWindowEntry> {
    Vec::new()
}

/// Restores (if minimized) and brings `hwnd_raw` to foreground reliably.
/// Returns `false` if the target window no longer exists.
#[cfg(windows)]
pub fn activate_open_window(hwnd_raw: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId,
        IsIconic, IsWindow, SetForegroundWindow, ShowWindow, ASFW_ANY, SW_RESTORE,
    };

    #[link(name = "user32")]
    extern "system" {
        fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: i32) -> i32;
    }

    if hwnd_raw == 0 {
        return false;
    }
    let hwnd = HWND(hwnd_raw as *mut _);
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let attached =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(fg_tid, cur_tid, 0);
        }
    }
    true
}

#[cfg(not(windows))]
pub fn activate_open_window(hwnd_raw: isize) -> bool {
    hwnd_raw != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_win(hwnd: isize, title: &str, exe: &str) -> OpenWindowEntry {
        OpenWindowEntry {
            hwnd_raw: hwnd,
            title: title.into(),
            title_fold: fold_lower(title),
            exe_name: exe.into(),
            exe_fold: fold_lower(exe),
            exe_path: format!(r"C:\Apps\{}", exe),
        }
    }

    #[test]
    fn searches_open_windows_by_title_and_process() {
        let wins = vec![
            make_win(101, "overlay.rs — Visual Studio Code", "Code.exe"),
            make_win(102, "Easilith PR #42 — Google Chrome", "chrome.exe"),
            make_win(103, "Telegram Desktop", "Telegram.exe"),
        ];

        // Match by window title
        let by_title = search_open_windows(&wins, "overlay", 8, false);
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].window_hwnd, 101);
        assert_eq!(by_title[0].kind, ItemKind::OpenWindow);
        assert!(!by_title[0].match_positions.is_empty());

        // Match by process exe stem
        let by_exe = search_open_windows(&wins, "chrome", 8, false);
        assert_eq!(by_exe.len(), 1);
        assert_eq!(by_exe[0].window_hwnd, 102);

        // Exclusive mode with empty query lists all windows in Z-order
        let all = search_open_windows(&wins, "", 8, true);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].window_hwnd, 101);

        // Russian layout fallback ("еудупкфь" -> "telegram")
        let ru = search_open_windows(&wins, "еудупкфь", 8, false);
        assert_eq!(ru.len(), 1);
        assert_eq!(ru[0].window_hwnd, 103);
    }
}
