use super::index::{
    fold_lower, normalize_path_key, DbItemRow, ItemKind, RecentFileRecord, MAX_INDEX_ENTRIES,
};
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use std::sync::{Arc, OnceLock};

pub const MAX_CRAWL_DEPTH: usize = 12;
const MAX_RECENT_FILES: usize = 32;
const MAX_GITIGNORE_BYTES: u64 = 64 * 1024;
const MAX_GITIGNORE_RULES: usize = 256;

/// Balanced ignore list for system, temporary, cache, VCS, build, and runtime/redist directories
/// (case-insensitive). Leading-dot directories (`.git`, `.cache`, `.vscode`, `.venv`, etc.) are
/// also ignored automatically in `is_ignored_dir_name`.
const IGNORED_DIR_NAMES: &[&str] = &[
    // Windows / OS / System
    "$recycle.bin",
    "$windows.~bt",
    "$windows.~ws",
    "$winreagent",
    "$getcurrent",
    "$sysreset",
    "system volume information",
    "recovery",
    "config.msi",
    "perflogs",
    "msocache",
    "windows",
    "winsxs",
    "windowsapps",
    "appdata",
    "programdata",
    "boot",
    "efi",
    "swsetup",
    "driverstore",
    "servicing",
    "installer",
    "assembly",
    "minidump",
    "wer",
    "diagtrack",
    "temp",
    "tmp",
    // Caches / Logs / Dumps / Telemetry
    "cache",
    "caches",
    "code cache",
    "gpucache",
    "dawncache",
    "shadercache",
    "dxcache",
    "glcache",
    "vkcache",
    "blob_storage",
    "cacheddata",
    "cachedextensions",
    "indexeddb",
    "local storage",
    "session storage",
    "service worker",
    "webcache",
    "crashdumps",
    "crashpad",
    "crashreports",
    "crashreporter",
    "logs",
    "diagnostics",
    "telemetry",
    "thumbcache",
    "tempinternetfiles",
    // Build / Dependencies / VCS
    "node_modules",
    "target",
    "build",
    "dist",
    "out",
    "obj",
    "venv",
    "__pycache__",
    "bower_components",
    "packages",
    "vendor",
    "coverage",
    "cmake-build-debug",
    "cmake-build-release",
    "deriveddatacache",
    "intermediate",
    // App / Game redistributables & runtime internals
    "_commonredist",
    "directx",
    "vcredist",
    "redist",
    "redistributables",
    "locales",
    "swiftshader",
    "battleye",
    "easyanticheat",
    "punkbuster",
];

const IGNORED_FILE_NAMES: &[&str] = &[
    "desktop.ini",
    "thumbs.db",
    "ehthumbs.db",
    "ehthumbs_vista.db",
    ".ds_store",
    ".localized",
    ".gitignore",
    ".gitattributes",
    ".gitmodules",
    ".npmignore",
    ".dockerignore",
    "hiberfil.sys",
    "pagefile.sys",
    "swapfile.sys",
    "dumpstack.log",
    "dumpstack.log.tmp",
    "ntuser.dat",
    "usrclass.dat",
    "bootmgr",
    "bootnxt",
    "bootsect.bak",
    "iconcache.db",
];

const IGNORED_FILE_PREFIXES: &[&str] = &[
    "~$",
    "._",
    ".~lock.",
    "iconcache_",
    "thumbcache_",
    "ntuser.dat",
    "usrclass.dat",
];

/// Balanced extension ignore list: system binaries (DLL/SYS/DRV/MUI), temp/lock/backup/log/dump
/// files, caches/SQLite journals, and compiler/build artifacts.
const IGNORED_EXTENSIONS: &[&str] = &[
    // System libraries & runtime binaries
    "dll",
    "sys",
    "drv",
    "ocx",
    "ax",
    "cpl",
    "mun",
    "mui",
    "cat",
    "inf",
    "pnf",
    "winmd",
    "tlb",
    "nls",
    "acm",
    "scr",
    "efi",
    "vxd",
    "bpl",
    "so",
    "dylib",
    // Temp, backup, lock, partial downloads, logs, crash dumps
    "tmp",
    "temp",
    "bak",
    "backup",
    "old",
    "orig",
    "log",
    "logs",
    "lock",
    "lck",
    "pid",
    "swp",
    "swo",
    "swn",
    "crdownload",
    "part",
    "partial",
    "opdownload",
    "dmp",
    "mdmp",
    "hdmp",
    "etl",
    "evtx",
    "wer",
    "crash",
    "stackdump",
    "trace",
    "chk",
    "gid",
    "fts",
    "ftg",
    // Caches, SQLite journals, internal package/registry blobs
    "cache",
    "db-wal",
    "db-shm",
    "db-journal",
    "sqlite-wal",
    "sqlite-shm",
    "sqlite-journal",
    "wal",
    "shm",
    "journal",
    "ldb",
    "sst",
    "regtrans-ms",
    "blf",
    "pf",
    "pak",
    "vpk",
    // Build, compiler & installer artifacts
    "pdb",
    "obj",
    "o",
    "a",
    "d",
    "rmeta",
    "rlib",
    "ilk",
    "exp",
    "lib",
    "tlog",
    "ipch",
    "pch",
    "idb",
    "suo",
    "ncb",
    "sdf",
    "opensdf",
    "res",
    "aps",
    "bsc",
    "sbr",
    "pyc",
    "pyo",
    "pyd",
    "class",
    "dex",
    "map",
    "nupkg",
    "cab",
    "msp",
    "mst",
    "msu",
];

/// Exact lowercase stems of noisy service/helper executables skipped during indexing.
const SERVICE_EXE_EXACT_STEMS: &[&str] = &[
    "uninstall",
    "uninst",
    "uninstaller",
    "updater",
    "update",
    "autoupdate",
    "autoupdater",
    "crashpad_handler",
    "crashreporter",
    "crash_reporter",
    "crashhandler",
    "crashhandler64",
    "crashsender",
    "werfault",
    "werfaultsecure",
    "wermgr",
    "createdump",
    "elevation_service",
    "notification_helper",
    "dxsetup",
    "dxwebsetup",
    "msedgewebview2",
    "qtwebengineprocess",
    "cefsharp.browsersubprocess",
    "browsersubprocess",
    "squirrel",
    "msiexec",
    "conhost",
    "chcp",
    "regsvr32",
    "rundll32",
    "taskkill",
    "beservice",
    "easyanticheat_setup",
    "easyanticheat_eos_setup",
    "dotnetfx",
    "setup_wm",
    "chrome_pwa_launcher",
    "nacl64",
    "wow_helper",
    "helper",
    "subproc",
    "subprocess",
];

const SERVICE_EXE_PREFIXES: &[&str] = &[
    "unins",
    "uninstall_",
    "uninstall-",
    "uninstall ",
    "uninst_",
    "uninst-",
    "vc_redist",
    "vcredist",
    "crashpad",
    "crashreport",
    "crash_report",
    "crashhandler",
    "werfault",
    "autoupdate",
    "updater_",
    "update_helper",
    "удалить ",
    "деинсталл",
];

const SERVICE_EXE_SUFFIXES: &[&str] = &[
    "_uninstaller",
    "-uninstaller",
    "_uninstall",
    "-uninstall",
    "_crashhandler",
    "-crashhandler",
    "_helper",
    "-helper",
    ".browsersubprocess",
];

#[derive(Debug, Clone)]
pub struct IndexRoot {
    pub id: u32,
    pub path: PathBuf,
    pub path_key: String,
    pub is_start_menu: bool,
    pub is_drive_root: bool,
    pub recursive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CompiledUserPattern {
    /// Matches a file's lowercase extension (without leading dot), e.g. `.iso` or `*.iso`.
    Extension(String),
    /// Matches an exact lowercase file or directory name, e.g. `backup` or `notes.txt`.
    ExactName(String),
    /// Matches a lowercase file or directory name via `*` and `?` wildcards, e.g. `temp_*`.
    Glob(String),
}

impl CompiledUserPattern {
    fn compile(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_lowercase();
        if lower.is_empty() {
            return None;
        }
        if let Some(ext) = lower.strip_prefix("*.") {
            if !ext.is_empty() && !ext.contains('*') && !ext.contains('?') && !ext.contains('.') {
                return Some(Self::Extension(ext.to_string()));
            }
        }
        if let Some(ext) = lower.strip_prefix('.') {
            if !ext.is_empty() && !ext.contains('*') && !ext.contains('?') && !ext.contains('.') {
                return Some(Self::Extension(ext.to_string()));
            }
        }
        if lower.contains('*') || lower.contains('?') {
            Some(Self::Glob(lower))
        } else {
            Some(Self::ExactName(lower))
        }
    }

    fn matches(&self, name_lower: &str, is_dir: bool) -> bool {
        match self {
            Self::Extension(ext) => {
                if is_dir {
                    return false;
                }
                Path::new(name_lower)
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|file_ext| file_ext == ext.as_str())
            }
            Self::ExactName(exact) => name_lower == exact.as_str(),
            Self::Glob(pat) => wildcard_match_str(pat, name_lower),
        }
    }
}

/// Unified, immutable ignore engine shared across the BFS crawler, live filesystem watcher,
/// and Windows Recent scanner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherIgnoreFilter {
    excluded_folder_keys: Vec<String>,
    user_patterns: Vec<CompiledUserPattern>,
    respect_gitignore: bool,
}

impl LauncherIgnoreFilter {
    pub fn from_config(
        excluded_folders: &[String],
        excluded_patterns: &[String],
        respect_gitignore: bool,
    ) -> Self {
        let mut excluded_folder_keys = Vec::with_capacity(excluded_folders.len());
        for folder in excluded_folders {
            let key = normalize_path_key(folder);
            if !key.is_empty() && !excluded_folder_keys.contains(&key) {
                excluded_folder_keys.push(key);
            }
        }
        let mut user_patterns = Vec::with_capacity(excluded_patterns.len());
        for pat in excluded_patterns {
            if let Some(compiled) = CompiledUserPattern::compile(pat) {
                if !user_patterns.contains(&compiled) {
                    user_patterns.push(compiled);
                }
            }
        }
        Self {
            excluded_folder_keys,
            user_patterns,
            respect_gitignore,
        }
    }

    #[inline]
    pub fn respect_gitignore(&self) -> bool {
        self.respect_gitignore
    }

    pub fn is_excluded_folder_key(&self, path_key: &str) -> bool {
        if self.excluded_folder_keys.is_empty() {
            return false;
        }
        self.excluded_folder_keys.iter().any(|excl| {
            if path_key == excl {
                return true;
            }
            if excl.ends_with('\\') {
                path_key.starts_with(excl.as_str())
            } else {
                path_key.len() > excl.len()
                    && path_key.starts_with(excl.as_str())
                    && path_key.as_bytes()[excl.len()] == b'\\'
            }
        })
    }

    pub fn is_excluded_folder_path(&self, path: &Path) -> bool {
        if self.excluded_folder_keys.is_empty() {
            return false;
        }
        let key = normalize_path_key(&path.to_string_lossy());
        self.is_excluded_folder_key(&key)
    }

    pub fn matches_user_pattern(&self, name: &str, is_dir: bool) -> bool {
        if self.user_patterns.is_empty() {
            return false;
        }
        let lower = name.to_lowercase();
        self.user_patterns.iter().any(|p| p.matches(&lower, is_dir))
    }

    pub fn is_ignored_dir(&self, path: &Path, name: &str) -> bool {
        is_ignored_dir_name(name)
            || self.matches_user_pattern(name, true)
            || self.is_excluded_folder_path(path)
    }

    pub fn is_ignored_file(&self, path: &Path, name: &str) -> bool {
        is_ignored_file_name(name)
            || self.matches_user_pattern(name, false)
            || self.is_excluded_folder_path(path)
    }

    /// Checks whether any segment of `rel_path` (under `root_path`) falls inside a built-in
    /// ignored directory, dot-dir, user excluded folder, user pattern, or `.gitignore` rule.
    pub fn is_ignored_relative_path(
        &self,
        root_path: &Path,
        rel_path: &str,
        is_start_menu: bool,
        check_gitignore: bool,
    ) -> bool {
        let segments: Vec<&str> = rel_path
            .split(['\\', '/'])
            .filter(|p| !p.is_empty())
            .collect();
        if segments.is_empty() {
            return false;
        }

        // All parent segments are directories.
        for &part in &segments[..segments.len() - 1] {
            if is_ignored_dir_name(part) || self.matches_user_pattern(part, true) {
                return true;
            }
        }

        let full_path = root_path.join(rel_path);
        if self.is_excluded_folder_path(&full_path) {
            return true;
        }

        let leaf = segments[segments.len() - 1];
        let is_dir_on_disk = fs::symlink_metadata(&full_path)
            .map(|m| m.is_dir())
            .unwrap_or(false);

        if is_dir_on_disk {
            if is_ignored_dir_name(leaf) || self.matches_user_pattern(leaf, true) {
                return true;
            }
        } else {
            if is_ignored_file_name(leaf) || self.matches_user_pattern(leaf, false) {
                return true;
            }
            if Path::new(leaf)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                && is_service_executable_name(leaf)
            {
                return true;
            }
        }

        if check_gitignore
            && self.respect_gitignore
            && !is_start_menu
            && is_path_gitignored_under_root(root_path, &full_path, is_dir_on_disk)
        {
            return true;
        }

        false
    }
}

pub fn is_drive_root(path: &Path) -> bool {
    let raw = path.as_os_str().to_string_lossy();
    let bytes = raw.as_bytes();
    match bytes.len() {
        2 => bytes[0].is_ascii_alphabetic() && bytes[1] == b':',
        3 => {
            bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
        }
        _ => false,
    }
}

fn contains_ascii_ci(set: &HashSet<&'static str>, s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 || !s.is_ascii() {
        return false;
    }
    let mut buf = [0u8; 64];
    for (dst, &b) in buf[..bytes.len()].iter_mut().zip(bytes) {
        *dst = b.to_ascii_lowercase();
    }
    std::str::from_utf8(&buf[..bytes.len()]).is_ok_and(|lower| set.contains(lower))
}

fn ignored_dir_set() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| IGNORED_DIR_NAMES.iter().copied().collect())
}

fn ignored_file_set() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| IGNORED_FILE_NAMES.iter().copied().collect())
}

fn ignored_ext_set() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| IGNORED_EXTENSIONS.iter().copied().collect())
}

/// Checks if a directory name belongs to the balanced built-in ignore list or is a hidden dot-dir.
pub fn is_ignored_dir_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') {
        return true;
    }
    contains_ascii_ci(ignored_dir_set(), name)
}

pub fn is_ignored_file_name(name: &str) -> bool {
    if name.is_empty() || name.ends_with('~') {
        return true;
    }
    let name_bytes = name.as_bytes();
    if IGNORED_FILE_PREFIXES.iter().any(|&prefix| {
        let pb = prefix.as_bytes();
        name_bytes.len() >= pb.len() && name_bytes[..pb.len()].eq_ignore_ascii_case(pb)
    }) {
        return true;
    }
    if contains_ascii_ci(ignored_file_set(), name) {
        return true;
    }
    if Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| contains_ascii_ci(ignored_ext_set(), ext))
    {
        return true;
    }
    false
}

/// Returns `true` if an executable filename (e.g. `unins000.exe`, `crashpad_handler.exe`,
/// `vc_redist.x64.exe`, `QtWebEngineProcess.exe`) is a service/utility helper rather than a user app.
pub fn is_service_executable_name(file_name: &str) -> bool {
    let lower = file_name.to_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    if stem.is_empty() {
        return true;
    }
    if SERVICE_EXE_EXACT_STEMS.iter().any(|&exact| exact == stem) {
        return true;
    }
    if SERVICE_EXE_PREFIXES
        .iter()
        .any(|&prefix| stem.starts_with(prefix))
    {
        return true;
    }
    if SERVICE_EXE_SUFFIXES
        .iter()
        .any(|&suffix| stem.ends_with(suffix))
    {
        return true;
    }
    false
}

/// Returns `true` if a Start Menu shortcut looks like an uninstaller/documentation link rather than an app.
fn is_noisy_start_menu_shortcut(display_name: &str) -> bool {
    let lower = display_name.to_lowercase();
    lower.starts_with("uninstall ")
        || lower.ends_with(" uninstall")
        || lower == "uninstall"
        || lower.starts_with("удалить ")
        || lower.starts_with("деинсталл")
        || lower == "readme"
        || lower.starts_with("readme ")
        || lower.starts_with("release notes")
        || lower == "changelog"
}

// ============================================================================
// Iterative Wildcard & Layered `.gitignore` Matcher (Zero External Crates)
// ============================================================================

/// Non-recursive O(N*M) wildcard matcher supporting `*` (0+ chars) and `?` (1 char).
fn wildcard_match_str(pattern: &str, text: &str) -> bool {
    if pattern.is_ascii() && text.is_ascii() {
        return wildcard_match_slice(pattern.as_bytes(), text.as_bytes(), b'*', b'?');
    }
    let pat_chars: Vec<char> = pattern.chars().collect();
    let txt_chars: Vec<char> = text.chars().collect();
    wildcard_match_slice(&pat_chars, &txt_chars, '*', '?')
}

fn wildcard_match_slice<T: PartialEq + Copy>(pat: &[T], txt: &[T], star: T, qmark: T) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx: usize = 0;

    while ti < txt.len() {
        if pi < pat.len() && (pat[pi] == qmark || pat[pi] == txt[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == star {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(s) = star_idx {
            pi = s + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < pat.len() && pat[pi] == star {
        pi += 1;
    }
    pi == pat.len()
}

/// Non-recursive segment matcher supporting `**` (0+ path segments) and per-segment `*`/`?`.
fn match_path_segments(pat_segs: &[String], path_segs: &[String]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx: usize = 0;

    while ti < path_segs.len() {
        if pi < pat_segs.len() && pat_segs[pi] == "**" {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if pi < pat_segs.len() && wildcard_match_str(&pat_segs[pi], &path_segs[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(s) = star_idx {
            pi = s + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < pat_segs.len() && pat_segs[pi] == "**" {
        pi += 1;
    }
    pi == pat_segs.len()
}

#[derive(Debug, Clone)]
struct GitIgnoreRule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    segments: Vec<String>,
}

impl GitIgnoreRule {
    fn parse(raw_line: &str) -> Option<Self> {
        // Strip CR if CRLF.
        let line = raw_line.trim_end_matches('\r');
        // Trim unescaped trailing spaces.
        let bytes = line.as_bytes();
        let mut end = bytes.len();
        while end > 0 && bytes[end - 1] == b' ' {
            if end >= 2 && bytes[end - 2] == b'\\' {
                break;
            }
            end -= 1;
        }
        let trimmed = &line[..end];
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return None;
        }

        let (negated, rest) = if let Some(stripped) = trimmed.strip_prefix('!') {
            (true, stripped)
        } else if trimmed.starts_with(r"\#") || trimmed.starts_with(r"\!") {
            (false, &trimmed[1..])
        } else {
            (false, trimmed)
        };

        // Unescape `\ ` (escaped spaces) without treating `\` as a path separator.
        let normalized = rest.replace("\\ ", " ");
        if normalized.is_empty() {
            return None;
        }

        let dir_only = normalized.ends_with('/');
        let without_trailing = normalized.trim_end_matches('/');
        if without_trailing.is_empty() {
            return None;
        }

        let leading_slash = without_trailing.starts_with('/');
        let clean = without_trailing.trim_start_matches('/');
        if clean.is_empty() {
            return None;
        }

        let anchored = leading_slash || clean.contains('/');
        let segments: Vec<String> = clean
            .split('/')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase())
            .collect();
        if segments.is_empty() {
            return None;
        }

        Some(Self {
            negated,
            dir_only,
            anchored,
            segments,
        })
    }

    fn matches(&self, rel_segs: &[String], is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        if rel_segs.is_empty() {
            return false;
        }
        if self.anchored {
            match_path_segments(&self.segments, rel_segs)
        } else if self.segments.len() == 1 {
            let pat = &self.segments[0];
            if pat == "**" {
                return true;
            }
            rel_segs
                .last()
                .is_some_and(|leaf| wildcard_match_str(pat, leaf))
        } else {
            match_path_segments(&self.segments, rel_segs)
        }
    }
}

#[derive(Debug)]
struct GitIgnoreChain {
    base_dir: PathBuf,
    rules: Vec<GitIgnoreRule>,
    parent: Option<Arc<GitIgnoreChain>>,
}

impl GitIgnoreChain {
    /// Loads `<dir>/.gitignore` if it exists, is a regular non-reparse file <= 64 KiB,
    /// and contains at least one valid rule.
    fn try_extend(dir: &Path, parent: Option<Arc<GitIgnoreChain>>) -> Option<Arc<GitIgnoreChain>> {
        let gi_path = dir.join(".gitignore");
        let Ok(meta) = fs::symlink_metadata(&gi_path) else {
            return parent;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_GITIGNORE_BYTES {
            return parent;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
                return parent;
            }
        }
        let Ok(content) = fs::read_to_string(&gi_path) else {
            return parent;
        };
        let content = content.strip_prefix('\u{FEFF}').unwrap_or(&content);
        let mut rules = Vec::new();
        for line in content.lines() {
            if let Some(rule) = GitIgnoreRule::parse(line) {
                rules.push(rule);
                if rules.len() >= MAX_GITIGNORE_RULES {
                    break;
                }
            }
        }
        if rules.is_empty() {
            return parent;
        }
        Some(Arc::new(Self {
            base_dir: dir.to_path_buf(),
            rules,
            parent,
        }))
    }

    /// Evaluates `.gitignore` layers from outermost (parent) to innermost (deepest).
    fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        let mut layers: Vec<&GitIgnoreChain> = Vec::with_capacity(8);
        let mut cur: Option<&GitIgnoreChain> = Some(self);
        while let Some(layer) = cur {
            layers.push(layer);
            cur = layer.parent.as_deref();
        }

        let mut ignored = false;
        for layer in layers.into_iter().rev() {
            let Ok(rel) = path.strip_prefix(&layer.base_dir) else {
                continue;
            };
            let rel_segs: Vec<String> = rel
                .components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(os) => Some(os.to_string_lossy().to_lowercase()),
                    _ => None,
                })
                .collect();
            if rel_segs.is_empty() {
                continue;
            }
            for rule in &layer.rules {
                if rule.matches(&rel_segs, is_dir) {
                    ignored = !rule.negated;
                }
            }
        }
        ignored
    }
}

/// Builds a `.gitignore` chain covering ancestor directories from `root_dir` down to `target_dir`
/// (inclusive of `target_dir`), bounded by `MAX_CRAWL_DEPTH`.
fn build_gitignore_chain_for_dir(root_dir: &Path, target_dir: &Path) -> Option<Arc<GitIgnoreChain>> {
    let mut chain = GitIgnoreChain::try_extend(root_dir, None);
    let Ok(rel) = target_dir.strip_prefix(root_dir) else {
        return chain;
    };
    let mut cur = root_dir.to_path_buf();
    for comp in rel.components().take(MAX_CRAWL_DEPTH) {
        if let std::path::Component::Normal(part) = comp {
            cur.push(part);
            chain = GitIgnoreChain::try_extend(&cur, chain);
        }
    }
    chain
}

/// Checks whether `full_path` (or any intermediate directory between `root_dir` and `full_path`)
/// is ignored by `.gitignore` files under `root_dir`. Used by the live filesystem watcher.
fn is_path_gitignored_under_root(root_dir: &Path, full_path: &Path, is_dir: bool) -> bool {
    let Ok(rel) = full_path.strip_prefix(root_dir) else {
        return false;
    };
    let parts: Vec<&std::ffi::OsStr> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(os) => Some(os),
            _ => None,
        })
        .take(MAX_CRAWL_DEPTH + 1)
        .collect();
    if parts.is_empty() {
        return false;
    }

    let mut chain = GitIgnoreChain::try_extend(root_dir, None);
    let mut cur = root_dir.to_path_buf();

    for (idx, part) in parts.iter().enumerate() {
        cur.push(part);
        let is_last = idx + 1 == parts.len();
        let cur_is_dir = if is_last { is_dir } else { true };
        if chain
            .as_ref()
            .is_some_and(|active| active.is_ignored(&cur, cur_is_dir))
        {
            return true;
        }
        if !is_last {
            chain = GitIgnoreChain::try_extend(&cur, chain);
        }
    }
    false
}

#[cfg(windows)]
pub fn is_hidden_system_or_reparse(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        GetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_SYSTEM, INVALID_FILE_ATTRIBUTES,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: Querying file attributes for a valid null-terminated UTF-16 path.
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return true;
    }
    let mask = FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0 | FILE_ATTRIBUTE_REPARSE_POINT.0;
    (attrs & mask) != 0
}

#[cfg(not(windows))]
pub fn is_hidden_system_or_reparse(_path: &Path) -> bool {
    false
}

#[cfg(windows)]
pub fn is_hidden_or_system_attr(attrs: u32) -> bool {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
    };
    (attrs & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0 | FILE_ATTRIBUTE_REPARSE_POINT.0))
        != 0
}

pub fn file_mtime_unix(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Builds the deduplicated list of root folders to crawl and watch:
/// - Both Start Menus (user + common)
/// - Desktop (user + public), Documents, Downloads
/// - User-configured custom folders from `AppConfig::launcher_folders`.
pub fn collect_index_roots(custom_folders: &[String]) -> Vec<IndexRoot> {
    let mut raw_roots: Vec<(PathBuf, bool, bool)> = Vec::new();

    #[cfg(windows)]
    {
        use crate::config::query_known_folder_path;
        use windows::Win32::UI::Shell::{
            FOLDERID_CommonPrograms, FOLDERID_CommonStartMenu, FOLDERID_Desktop,
            FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Programs, FOLDERID_PublicDesktop,
            FOLDERID_StartMenu,
        };

        for guid in [
            &FOLDERID_Programs,
            &FOLDERID_CommonPrograms,
            &FOLDERID_StartMenu,
            &FOLDERID_CommonStartMenu,
        ] {
            if let Some(p) = query_known_folder_path(guid) {
                if p.is_dir() {
                    raw_roots.push((p, true, false));
                }
            }
        }

        for guid in [
            &FOLDERID_Desktop,
            &FOLDERID_PublicDesktop,
            &FOLDERID_Documents,
            &FOLDERID_Downloads,
        ] {
            if let Some(p) = query_known_folder_path(guid) {
                if p.is_dir() {
                    raw_roots.push((p, false, false));
                }
            }
        }
    }

    for folder in custom_folders {
        let mut p = PathBuf::from(folder);
        if is_drive_root(&p) && p.as_os_str().len() == 2 {
            p = PathBuf::from(format!("{}\\", p.to_string_lossy()));
        }
        let drive_root = is_drive_root(&p);
        // Drive roots (C:\, D:\) naturally carry HIDDEN|SYSTEM attributes on Windows;
        // allow them here while still filtering hidden/system child directories during crawl.
        if p.is_dir() && (drive_root || !is_hidden_system_or_reparse(&p)) {
            raw_roots.push((p, false, drive_root));
        }
    }

    // Deduplicate exact and overlapping roots (keep parent if both StartMenu and StartMenu\Programs appear).
    // Whole-drive roots do not suppress specific non-drive roots (Desktop, Documents, custom folders)
    // so priority crawling always completes before scanning the rest of the drive.
    let mut keyed: Vec<(String, PathBuf, bool, bool)> = raw_roots
        .into_iter()
        .map(|(p, is_sm, drive_root)| {
            let key = normalize_path_key(&p.to_string_lossy());
            (key, p, is_sm, drive_root)
        })
        .collect();
    keyed.sort_by(|a, b| a.0.len().cmp(&b.0.len()).then_with(|| a.0.cmp(&b.0)));

    let mut out: Vec<IndexRoot> = Vec::new();
    for (key, path, is_sm, drive_root) in keyed {
        if key.is_empty() {
            continue;
        }
        let already_covered = out.iter().any(|existing| {
            if existing.path_key == key {
                return true;
            }
            if existing.is_drive_root {
                return false;
            }
            let prefix = if existing.path_key.ends_with('\\') {
                existing.path_key.clone()
            } else {
                format!("{}\\", existing.path_key)
            };
            key.starts_with(&prefix) && existing.is_start_menu == is_sm
        });
        if !already_covered {
            let id = (out.len() + 1) as u32;
            out.push(IndexRoot {
                id,
                path,
                path_key: key,
                is_start_menu: is_sm,
                is_drive_root: drive_root,
                recursive: true,
            });
        }
    }

    out
}

pub fn resolve_recent_folder() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::FOLDERID_Recent;
        crate::config::query_known_folder_path(&FOLDERID_Recent).filter(|p| p.is_dir())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Constructs a `DbItemRow` from a single filesystem path (used by both crawler and live watcher).
pub fn build_item_from_path(
    path: &Path,
    source_root: u32,
    is_start_menu: bool,
    resolve_lnk_target: bool,
    filter: &LauncherIgnoreFilter,
) -> Option<DbItemRow> {
    let meta = fs::symlink_metadata(path).ok()?;
    build_item_from_path_with_meta(path, &meta, source_root, is_start_menu, resolve_lnk_target, filter)
}

/// Constructs a `DbItemRow` reusing already-fetched `fs::symlink_metadata` to avoid duplicate stat syscalls.
fn build_item_from_path_with_meta(
    path: &Path,
    meta: &fs::Metadata,
    source_root: u32,
    is_start_menu: bool,
    resolve_lnk_target: bool,
    filter: &LauncherIgnoreFilter,
) -> Option<DbItemRow> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if is_hidden_or_system_attr(meta.file_attributes()) {
            return None;
        }
    }

    let file_name = path.file_name()?.to_string_lossy().into_owned();
    if meta.is_dir() {
        if is_start_menu || filter.is_ignored_dir(path, &file_name) {
            // Do not index intermediate Start Menu grouping folders or ignored/excluded dirs.
            return None;
        }
        let path_orig = path.to_string_lossy().into_owned();
        let path_key = normalize_path_key(&path_orig);
        let name_fold = fold_lower(&file_name);
        return Some(DbItemRow {
            id: 0,
            path_key,
            path_orig,
            name_orig: file_name,
            name_fold,
            kind: ItemKind::Folder,
            source_root,
            target_path: None,
            mtime_unix: file_mtime_unix(&meta),
            launch_count: 0,
            frecency_score: 0.0,
            last_launched: 0,
        });
    }

    if !meta.is_file() || filter.is_ignored_file(path, &file_name) {
        return None;
    }

    let ext_lower = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let is_lnk = ext_lower == "lnk";
    let is_app_ext = matches!(ext_lower.as_str(), "lnk" | "exe" | "appref-ms" | "url");

    if is_start_menu && !is_app_ext {
        return None;
    }

    if ext_lower == "exe" && is_service_executable_name(&file_name) {
        return None;
    }

    let display_name = if is_lnk || ext_lower == "appref-ms" || ext_lower == "url" {
        path.file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| file_name.clone())
    } else {
        file_name.clone()
    };

    if is_start_menu && is_noisy_start_menu_shortcut(&display_name) {
        return None;
    }

    let target_path = if is_lnk && resolve_lnk_target {
        read_lnk_target_no_resolve(path)
    } else {
        None
    };

    // Skip links pointing to network UNC shares or service/uninstaller executables.
    if let Some(ref tgt) = target_path {
        if tgt.starts_with(r"\\") {
            return None;
        }
        let tgt_leaf = tgt.rsplit(['\\', '/']).next().unwrap_or("");
        if Path::new(tgt_leaf)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            && is_service_executable_name(tgt_leaf)
        {
            return None;
        }
    }

    let kind = if is_start_menu || is_lnk || ext_lower == "exe" || ext_lower == "appref-ms" {
        ItemKind::DesktopApp
    } else {
        ItemKind::File
    };

    let path_orig = path.to_string_lossy().into_owned();
    let path_key = normalize_path_key(&path_orig);
    let name_fold = fold_lower(&display_name);

    Some(DbItemRow {
        id: 0,
        path_key,
        path_orig,
        name_orig: display_name,
        name_fold,
        kind,
        source_root,
        target_path,
        mtime_unix: file_mtime_unix(&meta),
        launch_count: 0,
        frecency_score: 0.0,
        last_launched: 0,
    })
}

/// Performs a full bounded crawl of all roots + UWP/Store apps (runs on a background STA COM thread).
pub fn crawl_all(
    roots: &[IndexRoot],
    stop: &AtomicBool,
    filter: &LauncherIgnoreFilter,
) -> Vec<DbItemRow> {
    #[cfg(windows)]
    let _com = ComStaGuard::init();

    let mut out: Vec<DbItemRow> = Vec::with_capacity(4096);
    let mut seen_keys: HashSet<String> = HashSet::with_capacity(4096);

    // 1. Enumerate Start Menu roots first so applications always get priority under entry cap.
    for root in roots.iter().filter(|r| r.is_start_menu) {
        if stop.load(Ordering::Relaxed) || out.len() >= MAX_INDEX_ENTRIES {
            break;
        }
        crawl_dir_bfs_capped(
            root,
            &root.path,
            stop,
            filter,
            &mut out,
            &mut seen_keys,
            MAX_INDEX_ENTRIES,
        );
    }

    // 2. Enumerate UWP / Microsoft Store apps via native Shell `FOLDERID_AppsFolder`.
    if !stop.load(Ordering::Relaxed) && out.len() < MAX_INDEX_ENTRIES {
        for uwp in enumerate_uwp_apps() {
            if out.len() >= MAX_INDEX_ENTRIES {
                break;
            }
            if seen_keys.insert(uwp.path_key.clone()) {
                out.push(uwp);
            }
        }
    }

    // 3. Enumerate profile & explicit custom folders before whole drives.
    for root in roots
        .iter()
        .filter(|r| !r.is_start_menu && !r.is_drive_root)
    {
        if stop.load(Ordering::Relaxed) || out.len() >= MAX_INDEX_ENTRIES {
            break;
        }
        crawl_dir_bfs_capped(
            root,
            &root.path,
            stop,
            filter,
            &mut out,
            &mut seen_keys,
            MAX_INDEX_ENTRIES,
        );
    }

    // 4. Enumerate user-selected whole drives (`C:\`, `D:\`, ...) with breadth-first coverage.
    for root in roots.iter().filter(|r| !r.is_start_menu && r.is_drive_root) {
        if stop.load(Ordering::Relaxed) || out.len() >= MAX_INDEX_ENTRIES {
            break;
        }
        crawl_dir_bfs_capped(
            root,
            &root.path,
            stop,
            filter,
            &mut out,
            &mut seen_keys,
            MAX_INDEX_ENTRIES,
        );
    }

    out
}

/// Crawls a single root or newly created subfolder (used after `ReadDirectoryChangesW` overflow or folder creation).
pub fn crawl_subtree(
    root: &IndexRoot,
    dir: &Path,
    stop: &AtomicBool,
    filter: &LauncherIgnoreFilter,
    max_items: usize,
) -> Vec<DbItemRow> {
    #[cfg(windows)]
    let _com = ComStaGuard::init();

    let mut out = Vec::with_capacity(256);
    let mut seen = HashSet::with_capacity(256);
    crawl_dir_bfs_capped(root, dir, stop, filter, &mut out, &mut seen, max_items);
    out
}

fn crawl_dir_bfs_capped(
    root: &IndexRoot,
    start_dir: &Path,
    stop: &AtomicBool,
    filter: &LauncherIgnoreFilter,
    out: &mut Vec<DbItemRow>,
    seen: &mut HashSet<String>,
    cap: usize,
) {
    if !root.is_start_menu && filter.is_excluded_folder_path(start_dir) {
        return;
    }

    let initial_chain = if !root.is_start_menu && filter.respect_gitignore() {
        if start_dir != root.path && is_path_gitignored_under_root(&root.path, start_dir, true) {
            return;
        }
        build_gitignore_chain_for_dir(&root.path, start_dir)
    } else {
        None
    };

    let mut queue: VecDeque<(PathBuf, usize, Option<Arc<GitIgnoreChain>>)> =
        VecDeque::with_capacity(64);
    queue.push_back((start_dir.to_path_buf(), 0, initial_chain));

    while let Some((cur_dir, depth, parent_chain)) = queue.pop_front() {
        if depth > MAX_CRAWL_DEPTH || stop.load(Ordering::Relaxed) || out.len() >= cap {
            break;
        }

        let active_chain = if depth == 0 {
            parent_chain
        } else if !root.is_start_menu && filter.respect_gitignore() {
            GitIgnoreChain::try_extend(&cur_dir, parent_chain)
        } else {
            None
        };

        let Ok(read_dir) = fs::read_dir(&cur_dir) else {
            continue;
        };

        for entry in read_dir.flatten() {
            if stop.load(Ordering::Relaxed) || out.len() >= cap {
                break;
            }
            let path = entry.path();
            // `DirEntry::metadata()` never traverses symlinks and reuses `WIN32_FIND_DATAW`
            // directly on Windows (zero extra stat syscalls per file during 100k-item crawls).
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if is_hidden_or_system_attr(meta.file_attributes()) {
                    continue;
                }
            }

            if meta.is_dir() {
                let dir_name = entry.file_name().to_string_lossy().into_owned();
                if filter.is_ignored_dir(&path, &dir_name) {
                    continue;
                }
                if active_chain
                    .as_ref()
                    .is_some_and(|chain| chain.is_ignored(&path, true))
                {
                    continue;
                }
                if !root.is_start_menu {
                    let path_orig = path.to_string_lossy().into_owned();
                    let path_key = normalize_path_key(&path_orig);
                    if seen.insert(path_key.clone()) {
                        let name_fold = fold_lower(&dir_name);
                        out.push(DbItemRow {
                            id: 0,
                            path_key,
                            path_orig,
                            name_orig: dir_name,
                            name_fold,
                            kind: ItemKind::Folder,
                            source_root: root.id,
                            target_path: None,
                            mtime_unix: file_mtime_unix(&meta),
                            launch_count: 0,
                            frecency_score: 0.0,
                            last_launched: 0,
                        });
                    }
                }
                if root.recursive
                    && depth < MAX_CRAWL_DEPTH
                    && !stop.load(Ordering::Relaxed)
                    && out.len() < cap
                {
                    queue.push_back((path, depth + 1, active_chain.clone()));
                }
            } else if meta.is_file() {
                if active_chain
                    .as_ref()
                    .is_some_and(|chain| chain.is_ignored(&path, false))
                {
                    continue;
                }
                if let Some(row) = build_item_from_path_with_meta(
                    &path,
                    &meta,
                    root.id,
                    root.is_start_menu,
                    true,
                    filter,
                ) {
                    if seen.insert(row.path_key.clone()) {
                        out.push(row);
                    }
                }
            }
        }
    }
}

/// Scans Windows `FOLDERID_Recent`, resolves `.lnk` targets without network probing,
/// filters deleted/ignored/excluded targets, and returns the newest unique files.
pub fn scan_windows_recent_files(filter: &LauncherIgnoreFilter) -> Vec<RecentFileRecord> {
    let Some(recent_dir) = resolve_recent_folder() else {
        return Vec::new();
    };

    #[cfg(windows)]
    let _com = ComStaGuard::init();

    let Ok(read_dir) = fs::read_dir(&recent_dir) else {
        return Vec::new();
    };

    let mut lnk_entries: Vec<(PathBuf, u64)> = Vec::new();
    for entry in read_dir.flatten() {
        let p = entry.path();
        let is_lnk = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("lnk"))
            .unwrap_or(false);
        if !is_lnk {
            continue;
        }
        let mtime = entry
            .metadata()
            .map(|m| file_mtime_unix(&m))
            .unwrap_or(0);
        lnk_entries.push((p, mtime));
    }

    // Sort newest first so we only parse `.lnk` files we might actually display.
    lnk_entries.sort_unstable_by(|a, b| b.1.cmp(&a.1));

    let mut out = Vec::with_capacity(MAX_RECENT_FILES);
    let mut seen = HashSet::with_capacity(MAX_RECENT_FILES * 2);

    for (lnk_path, lnk_mtime) in lnk_entries.into_iter().take(120) {
        if out.len() >= MAX_RECENT_FILES {
            break;
        }
        let Some(target) = read_lnk_target_no_resolve(&lnk_path) else {
            continue;
        };
        if target.is_empty() || target.starts_with(r"\\") {
            continue;
        }
        let target_path = Path::new(&target);
        // Filter out already deleted files, directories, hidden/system files, and ignored/excluded targets.
        let Ok(meta) = fs::symlink_metadata(target_path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if is_hidden_or_system_attr(meta.file_attributes()) {
                continue;
            }
        }
        let Some(name_orig) = target_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
        else {
            continue;
        };
        if filter.is_ignored_file(target_path, &name_orig) {
            continue;
        }
        if target_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            && is_service_executable_name(&name_orig)
        {
            continue;
        }
        // Skip recent entries residing inside system/temp/cache directories (e.g. AppData\Local\Temp).
        if target_path
            .parent()
            .into_iter()
            .flat_map(|p| p.components())
            .any(|c| match c {
                std::path::Component::Normal(os) => {
                    let seg = os.to_string_lossy();
                    is_ignored_dir_name(&seg) || filter.matches_user_pattern(&seg, true)
                }
                _ => false,
            })
        {
            continue;
        }
        let path_key = normalize_path_key(&target);
        if seen.insert(path_key.clone()) {
            out.push(RecentFileRecord {
                path_key,
                path_orig: target,
                name_orig,
                mtime_unix: lnk_mtime,
            });
        }
    }

    out
}

// ============================================================================
// Native Win32 COM: STA Guard, Non-Blocking `.lnk` Parser & UWP `AppsFolder`
// ============================================================================

#[cfg(windows)]
pub(crate) struct ComStaGuard {
    initialized: bool,
}

#[cfg(windows)]
impl ComStaGuard {
    pub(crate) fn init() -> Self {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        // SAFETY: Initializes STA COM on the current worker thread; paired with CoUninitialize on Drop.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self {
            initialized: hr.is_ok(),
        }
    }
}

#[cfg(windows)]
impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: Balances a successful CoInitializeEx on the same thread.
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

/// Reads the target path of a `.lnk` file purely from its persisted header via
/// `IPersistFile::Load(STGM_READ)` + `IShellLinkW::GetPath(SLGP_RAWPATH)`.
/// NEVER calls `IShellLinkW::Resolve`, preventing multi-second hangs on offline/UNC targets.
#[cfg(windows)]
pub fn read_lnk_target_no_resolve(lnk_path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};

    let wide: Vec<u16> = lnk_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        pf.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;

        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
            .ok()?;

        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        if len == 0 {
            return None;
        }
        let target = String::from_utf16_lossy(&buf[..len]);
        let trimmed = target.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

#[cfg(not(windows))]
pub fn read_lnk_target_no_resolve(_lnk_path: &Path) -> Option<String> {
    None
}

/// Enumerates installed UWP / Microsoft Store apps via `FOLDERID_AppsFolder` + `IShellItem2`
/// without UAC or PowerShell.
#[cfg(windows)]
fn enumerate_uwp_apps() -> Vec<DbItemRow> {
    use windows::core::{GUID, Interface};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
    use windows::Win32::UI::Shell::{
        BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2,
        KNOWN_FOLDER_FLAG, SHGetKnownFolderItem, SIGDN_NORMALDISPLAY,
    };

    // Official PKEY_AppUserModel_ID: {9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, pid 5
    const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x9F4C_2855_9F79_4B39_A8D0_E1D4_2DE1_D5F3),
        pid: 5,
    };

    let mut out = Vec::new();
    let mut seen_aumid = HashSet::new();

    unsafe {
        let Ok(apps_folder): windows::core::Result<IShellItem> =
            SHGetKnownFolderItem(&FOLDERID_AppsFolder, KNOWN_FOLDER_FLAG(0), HANDLE::default())
        else {
            return out;
        };
        let Ok(enumerator): windows::core::Result<IEnumShellItems> =
            apps_folder.BindToHandler(None, &BHID_EnumItems)
        else {
            return out;
        };

        let mut batch: [Option<IShellItem>; 16] = Default::default();
        loop {
            let mut fetched = 0u32;
            let hr = enumerator.Next(&mut batch, Some(&mut fetched));
            if fetched == 0 {
                break;
            }
            for item_opt in batch.iter_mut().take(fetched as usize) {
                let Some(item) = item_opt.take() else {
                    continue;
                };
                let Ok(item2): windows::core::Result<IShellItem2> = item.cast() else {
                    continue;
                };
                let Ok(aumid_pwstr) = item2.GetString(&PKEY_APP_USER_MODEL_ID) else {
                    continue;
                };
                let aumid_res = aumid_pwstr.to_string().ok();
                CoTaskMemFree(Some(aumid_pwstr.0.cast()));
                let Some(aumid) = aumid_res.map(|s| s.trim().to_string()) else {
                    continue;
                };
                // Filter strictly to UWP / Store AppUserModelIDs (contains '!' and is not a disk path),
                // avoiding duplicates with Start Menu `.lnk` shortcuts.
                if aumid.is_empty() || !aumid.contains('!') || aumid.contains(":\\") {
                    continue;
                }

                let Ok(name_pwstr) = item.GetDisplayName(SIGDN_NORMALDISPLAY) else {
                    continue;
                };
                let name_res = name_pwstr.to_string().ok();
                CoTaskMemFree(Some(name_pwstr.0.cast()));
                let Some(name_orig) = name_res.map(|s| s.trim().to_string()) else {
                    continue;
                };
                if name_orig.is_empty() {
                    continue;
                }

                let path_key = format!("uwp::{}", aumid.to_lowercase());
                if seen_aumid.insert(path_key.clone()) {
                    let name_fold = fold_lower(&name_orig);
                    out.push(DbItemRow {
                        id: 0,
                        path_key,
                        path_orig: aumid,
                        name_orig,
                        name_fold,
                        kind: ItemKind::UwpApp,
                        source_root: 0,
                        target_path: None,
                        mtime_unix: 0,
                        launch_count: 0,
                        frecency_score: 0.0,
                        last_launched: 0,
                    });
                }
            }
            if hr.is_err() || fetched < batch.len() as u32 {
                break;
            }
        }
    }

    out
}

#[cfg(not(windows))]
fn enumerate_uwp_apps() -> Vec<DbItemRow> {
    Vec::new()
}
