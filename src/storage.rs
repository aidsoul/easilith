use crate::config::{reject_symlink_path, resolve_config_path};
use rusqlite::{params, Connection, ErrorCode, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DB_FILE_NAME: &str = "windows.db";
const APPDATA_SUBDIR: &str = "Easilith";

/// Current SQLite schema version:
/// - v1: legacy `windows` table with PII `exe_path` column and default SQLite page cache.
/// - v2: PII-free `windows` table (no `exe_path`), strict CHECK constraints, `PRAGMA user_version = 2`,
///       compact 256 KiB page cache, 512 KiB WAL cap, and `auto_vacuum = INCREMENTAL`.
/// - v3: adds PII-free `app_profiles` table (per-exe rules, cap 500).
const CURRENT_SCHEMA_VERSION: i64 = 3;

pub const MAX_WINDOW_ENTRIES: usize = 1000;
pub const MAX_APP_PROFILES: usize = 500;
pub const MAX_PROFILE_EXE_BYTES: usize = 260;
const WINDOW_RETENTION_SECS: u64 = 180 * 24 * 60 * 60;
const DB_CHANNEL_CAPACITY: usize = 256;
const WRITE_DEBOUNCE_MS: u64 = 1200;
const MAX_KEY_BYTES: usize = 512;
const MAX_COORD_ABS: i32 = 65_536;

// ============================================================================
// Data-Governance Policy (STRICT)
// ============================================================================
// ALLOWED in SQLite:
//   - Window placement snapshots keyed by `(lower(exe_name)::class_name, monitor_topology)`
//   - `app_profiles` (per-exe rules, lowercase basename only, max 500 rows)
//   - TODO(Easilith-Future) `screenshot_index` (relative filename + dimensions metadata, max 2000 rows)
//
// FORBIDDEN in SQLite (NEVER store):
//   - Binary BLOBs (PNG screenshots, thumbnails, HICON bitmaps, font atlases) -> filesystem only
//   - Volatile Win32 handles/state (HWND, PID, HMONITOR, active ClipCursor/Borderless state) -> RAM only
//   - PII & secrets (window titles, clipboard contents, keystroke logs, raw `C:\Users\...` exe paths)
//   - Bootstrap daemon settings & module switches -> atomic `config.toml` only

#[repr(C)]
struct RawGuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// Official Win32 FOLDERID_RoamingAppData: {3EB685DB-65F9-4CF6-A03A-E3EF65729F3D}
#[cfg(windows)]
const FOLDERID_ROAMING_APPDATA: RawGuid = RawGuid {
    data1: 0x3EB6_85DB,
    data2: 0x65F9,
    data3: 0x4CF6,
    data4: [0xA0, 0x3A, 0xE3, 0xEF, 0x65, 0x72, 0x9F, 0x3D],
};

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn SHGetKnownFolderPath(
        rfid: *const RawGuid,
        dw_flags: u32,
        h_token: *mut c_void,
        ppsz_path: *mut *mut u16,
    ) -> i32;
}

#[cfg(windows)]
#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemFree(pv: *mut c_void);
}

#[inline]
pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[inline]
fn u64_to_sqlite_i64(v: u64) -> i64 {
    v.min(i64::MAX as u64) as i64
}

#[derive(Debug, Clone)]
pub struct WindowStorageRecord {
    pub app_key: String,
    pub monitor_topology: String,
    pub monitor_id: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub work_left: i32,
    pub work_top: i32,
    pub work_right: i32,
    pub work_bottom: i32,
    pub saved_dpi: u32,
    pub is_maximized: bool,
    pub is_excluded: bool,
    pub last_used: u64,
}

impl WindowStorageRecord {
    pub fn is_valid(&self) -> bool {
        if self.app_key.is_empty()
            || self.app_key.len() > MAX_KEY_BYTES
            || self.monitor_topology.is_empty()
            || self.monitor_topology.len() > MAX_KEY_BYTES
            || self.monitor_id.is_empty()
            || self.monitor_id.len() > MAX_KEY_BYTES
        {
            return false;
        }
        if self.width <= 0
            || self.height <= 0
            || self.width > MAX_COORD_ABS
            || self.height > MAX_COORD_ABS
        {
            return false;
        }
        let Some(right) = self.x.checked_add(self.width) else {
            return false;
        };
        let Some(bottom) = self.y.checked_add(self.height) else {
            return false;
        };
        self.x.abs() <= MAX_COORD_ABS
            && self.y.abs() <= MAX_COORD_ABS
            && right.abs() <= MAX_COORD_ABS
            && bottom.abs() <= MAX_COORD_ABS
    }
}

/// PII-free per-executable rule record stored in SQLite table `app_profiles` (schema v3+).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppProfileRecord {
    pub exe_name: String,
    #[serde(default)]
    pub force_borderless: bool,
    #[serde(default)]
    pub auto_free_cursor: bool,
    #[serde(default)]
    pub exclude_window_snap: bool,
    #[serde(default)]
    pub exclude_window_memory: bool,
    #[serde(default)]
    pub updated_at: u64,
}

impl AppProfileRecord {
    /// Normalizes a candidate executable name into a lowercase basename with no path separators,
    /// control characters, or overlong values. Returns `None` if invalid.
    pub fn normalize_exe_name(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_PROFILE_EXE_BYTES
            || trimmed.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
            || trimmed.chars().any(|c| c.is_control())
        {
            return None;
        }
        Some(trimmed.to_ascii_lowercase())
    }

    pub fn is_valid(&self) -> bool {
        Self::normalize_exe_name(&self.exe_name).as_deref() == Some(self.exe_name.as_str())
    }

    #[inline]
    pub fn needs_foreground_tracking(&self) -> bool {
        self.force_borderless || self.auto_free_cursor
    }
}

pub enum StorageCommand {
    UpsertWindow(WindowStorageRecord),
    TouchWindowLastUsed {
        app_key: String,
        monitor_topology: String,
        last_used: u64,
    },
    SyncWindowExclusions {
        added_or_current: Vec<String>,
        removed: Vec<String>,
    },
    ClearWindowHistory,
    Shutdown,
}

/// Callback invoked by the background `StorageEngine` thread whenever an initial or
/// post-maintenance snapshot of window records is ready to hydrate the hot in-memory cache.
pub type HydrationCallback = Box<dyn Fn(Vec<WindowStorageRecord>, Option<u64>) + Send + 'static>;

/// Single-threaded, zero-CPU-idle SQLite storage worker with debounced batch commits.
/// Created lazily only when at least one DB-backed module (currently WindowMemory) is enabled.
pub struct StorageWorker {
    tx: SyncSender<StorageCommand>,
    handle: Option<JoinHandle<()>>,
}

impl StorageWorker {
    pub fn start(
        initial_exclusions: Vec<String>,
        on_hydrate: HydrationCallback,
    ) -> Option<Self> {
        let (tx, rx) = mpsc::sync_channel::<StorageCommand>(DB_CHANNEL_CAPACITY);
        let handle = thread::Builder::new()
            .name("easilith-db".into())
            .spawn(move || {
                run_storage_worker(rx, initial_exclusions, on_hydrate);
            })
            .ok()?;

        Some(Self {
            tx,
            handle: Some(handle),
        })
    }

    pub fn try_send(&self, cmd: StorageCommand) {
        let _ = self.tx.try_send(cmd);
    }

    /// Gracefully flushes debounced writes, checkpoints WAL (`TRUNCATE`), and joins the worker thread.
    pub fn shutdown(mut self) {
        let _ = self.tx.send(StorageCommand::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for StorageWorker {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = self.tx.send(StorageCommand::Shutdown);
            let _ = handle.join();
        }
    }
}

/// Clears all non-excluded window history directly on disk when no active `StorageWorker` is running
/// (e.g., module disabled in daemon or `--settings` launched standalone).
/// Opens SQLite briefly for a single transaction, checkpoints WAL, and closes immediately.
pub fn clear_window_history_offline() -> usize {
    let Ok(Some(conn)) = open_existing_portable_or_appdata_db() else {
        return 0;
    };
    let deleted = conn
        .execute("DELETE FROM windows WHERE is_excluded = 0", [])
        .unwrap_or(0);
    if deleted > 0 {
        let _ = conn.execute_batch(
            "PRAGMA incremental_vacuum(64);
             PRAGMA wal_checkpoint(TRUNCATE);",
        );
    }
    deleted
}

/// Opens an existing `windows.db` without creating a new file, mirroring the exact
/// portable-first / AppData-fallback semantics of `open_portable_or_appdata_db()`.
fn open_existing_portable_or_appdata_db() -> rusqlite::Result<Option<Connection>> {
    let portable_path = resolve_config_path(DB_FILE_NAME);
    let mut first_err: Option<rusqlite::Error> = None;
    if portable_path.exists() {
        match open_with_recovery(&portable_path) {
            Ok(conn) => return Ok(Some(conn)),
            Err(err) => {
                first_err = Some(err);
            }
        }
    }

    if let Some(appdata_path) =
        resolve_roaming_appdata_dir().map(|dir| dir.join(APPDATA_SUBDIR).join(DB_FILE_NAME))
    {
        if appdata_path.exists() {
            return open_with_recovery(&appdata_path).map(Some);
        }
    }

    match first_err {
        Some(err) => Err(err),
        None => Ok(None),
    }
}

/// Loads all saved `app_profiles` without creating `windows.db` if it does not exist yet.
pub fn load_app_profiles_offline() -> Vec<AppProfileRecord> {
    let Ok(Some(conn)) = open_existing_portable_or_appdata_db() else {
        return Vec::new();
    };
    db_load_app_profiles(&conn)
}

/// Atomically upserts one `app_profiles` row (enforcing the 500-row cap) and returns the
/// refreshed sorted list. Creates/migrates `windows.db` to v3 if needed.
pub fn upsert_app_profile_offline(profile: &AppProfileRecord) -> Result<Vec<AppProfileRecord>, String> {
    let mut normalized = profile.clone();
    let Some(exe) = AppProfileRecord::normalize_exe_name(&normalized.exe_name) else {
        return Err("Некорректное имя исполняемого файла.".into());
    };
    normalized.exe_name = exe;
    if normalized.updated_at == 0 {
        normalized.updated_at = now_unix_secs();
    }
    let conn = open_portable_or_appdata_db()
        .map_err(|e| format!("Ошибка открытия базы данных: {}", e))?;
    db_upsert_app_profile(&conn, &normalized)
        .map_err(|e| format!("Ошибка сохранения профиля: {}", e))?;
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
    Ok(db_load_app_profiles(&conn))
}

/// Deletes one `app_profiles` row by `exe_name` and returns the refreshed sorted list.
pub fn delete_app_profile_offline(exe_name: &str) -> Result<Vec<AppProfileRecord>, String> {
    let Some(exe) = AppProfileRecord::normalize_exe_name(exe_name) else {
        return Err("Некорректное имя исполняемого файла.".into());
    };
    let conn_opt = open_existing_portable_or_appdata_db()
        .map_err(|e| format!("Ошибка открытия базы данных: {}", e))?;
    let Some(conn) = conn_opt else {
        return Ok(Vec::new());
    };
    db_delete_app_profile(&conn, &exe)
        .map_err(|e| format!("Ошибка удаления профиля: {}", e))?;
    let _ = conn.execute_batch("PRAGMA incremental_vacuum(16); PRAGMA wal_checkpoint(PASSIVE);");
    Ok(db_load_app_profiles(&conn))
}

/// Returns the exact heap memory currently allocated by SQLite's internal allocator
/// (page cache, prepared statements, schemas, and B-tree buffers) across the process.
pub fn sqlite_memory_used_bytes() -> u64 {
    // SAFETY: `sqlite3_memory_used` is thread-safe in SQLite's bundled serialized build.
    let used = unsafe { rusqlite::ffi::sqlite3_memory_used() };
    if used > 0 {
        (used as u64).min(i64::MAX as u64)
    } else {
        0
    }
}

/// Returns the estimated live RAM footprint of an active `StorageWorker`:
/// real SQLite allocator usage + bounded command channel buffer + dedicated worker thread stack.
pub fn storage_worker_overhead_bytes() -> u64 {
    const DB_THREAD_COMMITTED_STACK_BYTES: u64 = 32 * 1024;
    let channel_bytes = (DB_CHANNEL_CAPACITY * std::mem::size_of::<StorageCommand>()) as u64;
    sqlite_memory_used_bytes()
        .saturating_add(channel_bytes)
        .saturating_add(DB_THREAD_COMMITTED_STACK_BYTES)
}

// ============================================================================
// Portable/AppData Path Resolution, Symlink Guards & Corruption Auto-Recovery
// ============================================================================

fn resolve_roaming_appdata_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let mut raw_ptr: *mut u16 = std::ptr::null_mut();
        // SAFETY: Queries FOLDERID_RoamingAppData for the current user and frees Shell32 buffer.
        let hr = unsafe {
            SHGetKnownFolderPath(
                &FOLDERID_ROAMING_APPDATA,
                0,
                std::ptr::null_mut(),
                &mut raw_ptr,
            )
        };
        if hr >= 0 && !raw_ptr.is_null() {
            // SAFETY: `raw_ptr` is a valid null-terminated UTF-16 string allocated by Shell32.
            let path = unsafe {
                let mut len = 0usize;
                while len < 32_768 && *raw_ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(raw_ptr, len);
                let resolved = String::from_utf16_lossy(slice);
                CoTaskMemFree(raw_ptr.cast());
                resolved
            };
            if !path.is_empty() {
                return Some(PathBuf::from(path));
            }
        } else if !raw_ptr.is_null() {
            // SAFETY: Releases non-null COM buffer even on non-zero HRESULT.
            unsafe {
                CoTaskMemFree(raw_ptr.cast());
            }
        }
    }

    std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn reject_db_and_sidecar_symlinks(db_path: &Path) -> std::io::Result<()> {
    reject_symlink_path(db_path, "Refusing to open SQLite DB through a symbolic link")?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = sidecar_path(db_path, suffix);
        reject_symlink_path(
            &sidecar,
            "Refusing to access SQLite sidecar through a symbolic link",
        )?;
    }
    Ok(())
}

fn is_corruption_error(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(f, _)
            if matches!(f.code, ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

/// Safely quarantines a corrupted database file (and removes stale WAL/SHM/journal sidecars)
/// so Easilith can automatically recreate a clean database instead of failing silently forever.
fn quarantine_corrupt_db(db_path: &Path) {
    crate::diag_log::log_warn(
        "storage",
        format!("Quarantining corrupt SQLite DB at {}", db_path.display()),
    );
    if reject_db_and_sidecar_symlinks(db_path).is_err() {
        return;
    }
    let stamp = now_unix_secs();
    if db_path.exists() {
        for attempt in 0..8u32 {
            let suffix = if attempt == 0 {
                format!(".corrupt.{}", stamp)
            } else {
                format!(".corrupt.{}.{}", stamp, attempt)
            };
            let backup = sidecar_path(db_path, &suffix);
            if backup.exists()
                || reject_symlink_path(&backup, "Refusing to quarantine DB onto symlink").is_err()
            {
                continue;
            }
            if fs::rename(db_path, &backup).is_ok() {
                break;
            }
        }
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = sidecar_path(db_path, suffix);
        if sidecar.exists() && reject_symlink_path(&sidecar, "symlink sidecar").is_ok() {
            let _ = fs::remove_file(&sidecar);
        }
    }
}

/// Opens `windows.db` next to the executable for portability, falling back to
/// `%APPDATA%\Easilith\windows.db` if the executable directory is read-only.
/// Automatically quarantines and recreates the database if file corruption is detected.
fn open_portable_or_appdata_db() -> rusqlite::Result<Connection> {
    let portable_path = resolve_config_path(DB_FILE_NAME);
    match open_with_recovery(&portable_path) {
        Ok(conn) => return Ok(conn),
        Err(err) => {
            crate::diag_log::log_warn(
                "storage",
                format!(
                    "Portable SQLite DB open failed ({}), falling back to AppData: {}",
                    portable_path.display(),
                    err
                ),
            );
        }
    }

    let Some(roaming) = resolve_roaming_appdata_dir() else {
        crate::diag_log::log_error("storage", "Failed to resolve Roaming AppData directory for SQLite");
        return Err(rusqlite::Error::InvalidPath(portable_path));
    };
    let app_dir = roaming.join(APPDATA_SUBDIR);
    if reject_symlink_path(&app_dir, "Refusing to create AppData directory through symlink").is_err()
    {
        return Err(rusqlite::Error::InvalidPath(app_dir));
    }
    if fs::create_dir_all(&app_dir).is_err() {
        return Err(rusqlite::Error::InvalidPath(app_dir));
    }
    if reject_symlink_path(&app_dir, "Refusing to use symlinked AppData directory").is_err() {
        return Err(rusqlite::Error::InvalidPath(app_dir));
    }

    let res = open_with_recovery(&app_dir.join(DB_FILE_NAME));
    if let Err(ref err) = res {
        crate::diag_log::log_error("storage", format!("AppData SQLite DB open failed: {}", err));
    }
    res
}

fn open_with_recovery(db_path: &Path) -> rusqlite::Result<Connection> {
    match try_open_and_init_db(db_path) {
        Ok(conn) => Ok(conn),
        Err(err) if is_corruption_error(&err) => {
            quarantine_corrupt_db(db_path);
            try_open_and_init_db(db_path)
        }
        Err(err) => Err(err),
    }
}

fn try_open_and_init_db(db_path: &Path) -> rusqlite::Result<Connection> {
    if reject_db_and_sidecar_symlinks(db_path).is_err() {
        return Err(rusqlite::Error::InvalidPath(db_path.to_path_buf()));
    }

    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut conn = Connection::open_with_flags(db_path, flags)?;

    // Strict RAM, SSD, and security PRAGMA profile tailored for a 3–6 MB daemon:
    // - trusted_schema = OFF: blocks untrusted trigger/view exploitation in tampered DBs.
    // - cache_size = -256: caps SQLite page cache at 256 KiB (down from 2 MiB default).
    // - mmap_size = 0: prevents OS memory-mapping from inflating daemon Working Set.
    // - temp_store = FILE: keeps migration/sort scratch space out of daemon RAM.
    // - journal_size_limit = 524288: caps WAL growth at 512 KiB.
    // - auto_vacuum = INCREMENTAL: takes effect on fresh DBs (and after v1->v2 VACUUM).
    conn.execute_batch(
        "PRAGMA trusted_schema = OFF;
         PRAGMA foreign_keys = ON;
         PRAGMA cell_size_check = ON;
         PRAGMA cache_size = -256;
         PRAGMA mmap_size = 0;
         PRAGMA temp_store = FILE;
         PRAGMA busy_timeout = 2000;
         PRAGMA auto_vacuum = INCREMENTAL;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA journal_size_limit = 524288;",
    )?;

    // Fast header/page sanity check to catch truncated or corrupted files immediately.
    // Propagate real SQLite errors (SQLITE_BUSY, SQLITE_LOCKED, SQLITE_READONLY, etc.)
    // so transient locks or read-only directories are never misclassified as corruption.
    let quick_res: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if !quick_res.eq_ignore_ascii_case("ok") {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(format!("SQLite quick_check failed: {}", quick_res)),
        ));
    }

    migrate_schema(&mut conn)?;
    Ok(conn)
}

/// Applies forward-only transactional migrations:
/// - Fresh DB (user_version == 0, no legacy `windows` table): initializes v3 schema directly.
/// - Legacy v1 DB (`windows` exists with PII `exe_path` column): atomically migrates valid rows
///   into PII-free v2 `windows`, drops `exe_path`, creates v3 `app_profiles`, sets
///   `PRAGMA user_version = 3`, and runs a one-time `VACUUM` to physically scrub legacy path bytes.
/// - Existing v2 DB (`user_version == 2`): creates `app_profiles` and bumps `user_version = 3`.
fn migrate_schema(conn: &mut Connection) -> rusqlite::Result<()> {
    let user_version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if user_version >= CURRENT_SCHEMA_VERSION {
        ensure_v3_tables_exist(conn)?;
        return Ok(());
    }

    if user_version == 2 {
        ensure_v3_tables_exist(conn)?;
        conn.execute(
            "INSERT OR REPLACE INTO db_meta (key, value) VALUES (?1, ?2)",
            params!["schema_version", CURRENT_SCHEMA_VERSION.to_string()],
        )?;
        conn.execute_batch("PRAGMA user_version = 3;")?;
        return Ok(());
    }

    let has_legacy_windows: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'windows'",
            [],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);

    if !has_legacy_windows {
        ensure_v3_tables_exist(conn)?;
        let now_str = now_unix_secs().to_string();
        conn.execute(
            "INSERT OR REPLACE INTO db_meta (key, value) VALUES (?1, ?2)",
            params!["schema_version", CURRENT_SCHEMA_VERSION.to_string()],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO db_meta (key, value) VALUES (?1, ?2)",
            params!["created_at_unix", now_str],
        )?;
        conn.execute_batch("PRAGMA user_version = 3;")?;
        return Ok(());
    }

    // Legacy v1 -> v3 atomic migration (drops PII `exe_path` column + adds `app_profiles`).
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS db_meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );
         DROP TABLE IF EXISTS windows_v2;
         CREATE TABLE windows_v2 (
             app_key TEXT NOT NULL CHECK(length(app_key) > 0 AND length(app_key) <= 512),
             monitor_topology TEXT NOT NULL CHECK(length(monitor_topology) > 0 AND length(monitor_topology) <= 512),
             monitor_id TEXT NOT NULL CHECK(length(monitor_id) > 0 AND length(monitor_id) <= 512),
             x INTEGER NOT NULL CHECK(x >= -65536 AND x <= 65536),
             y INTEGER NOT NULL CHECK(y >= -65536 AND y <= 65536),
             width INTEGER NOT NULL CHECK(width > 0 AND width <= 65536),
             height INTEGER NOT NULL CHECK(height > 0 AND height <= 65536),
             work_left INTEGER NOT NULL DEFAULT 0,
             work_top INTEGER NOT NULL DEFAULT 0,
             work_right INTEGER NOT NULL DEFAULT 0,
             work_bottom INTEGER NOT NULL DEFAULT 0,
             saved_dpi INTEGER NOT NULL DEFAULT 96 CHECK(saved_dpi >= 96 AND saved_dpi <= 480),
             is_maximized INTEGER NOT NULL DEFAULT 0 CHECK(is_maximized IN (0, 1)),
             is_excluded INTEGER NOT NULL DEFAULT 0 CHECK(is_excluded IN (0, 1)),
             last_used INTEGER NOT NULL CHECK(last_used >= 0),
             PRIMARY KEY (app_key, monitor_topology)
         );
         INSERT OR IGNORE INTO windows_v2 (
             app_key, monitor_topology, monitor_id,
             x, y, width, height,
             work_left, work_top, work_right, work_bottom, saved_dpi,
             is_maximized, is_excluded, last_used
         )
         SELECT
             app_key,
             monitor_topology,
             monitor_id,
             x,
             y,
             width,
             height,
             work_left,
             work_top,
             work_right,
             work_bottom,
             MIN(480, MAX(96, saved_dpi)),
             CASE WHEN is_maximized != 0 THEN 1 ELSE 0 END,
             CASE WHEN is_excluded != 0 THEN 1 ELSE 0 END,
             MAX(0, last_used)
         FROM windows
         WHERE length(app_key) > 0 AND length(app_key) <= 512
           AND length(monitor_topology) > 0 AND length(monitor_topology) <= 512
           AND length(monitor_id) > 0 AND length(monitor_id) <= 512
           AND x >= -65536 AND x <= 65536
           AND y >= -65536 AND y <= 65536
           AND width > 0 AND width <= 65536
           AND height > 0 AND height <= 65536;
         DROP TABLE windows;
         ALTER TABLE windows_v2 RENAME TO windows;
         CREATE INDEX IF NOT EXISTS idx_windows_last_used ON windows(last_used);
         CREATE TABLE IF NOT EXISTS app_profiles (
             exe_name TEXT PRIMARY KEY CHECK(length(exe_name) > 0 AND length(exe_name) <= 260),
             force_borderless INTEGER NOT NULL DEFAULT 0 CHECK(force_borderless IN (0, 1)),
             auto_free_cursor INTEGER NOT NULL DEFAULT 0 CHECK(auto_free_cursor IN (0, 1)),
             exclude_window_snap INTEGER NOT NULL DEFAULT 0 CHECK(exclude_window_snap IN (0, 1)),
             exclude_window_memory INTEGER NOT NULL DEFAULT 0 CHECK(exclude_window_memory IN (0, 1)),
             updated_at INTEGER NOT NULL CHECK(updated_at >= 0)
         );
         CREATE INDEX IF NOT EXISTS idx_app_profiles_updated_at ON app_profiles(updated_at);",
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO db_meta (key, value) VALUES (?1, ?2)",
        params!["schema_version", CURRENT_SCHEMA_VERSION.to_string()],
    )?;
    tx.commit()?;

    // Permanently activate incremental auto_vacuum and physically scrub dropped `exe_path` bytes.
    conn.execute_batch(
        "PRAGMA user_version = 3;
         PRAGMA auto_vacuum = INCREMENTAL;
         VACUUM;
         PRAGMA wal_checkpoint(TRUNCATE);",
    )?;

    Ok(())
}

fn ensure_v3_tables_exist(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS db_meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS windows (
             app_key TEXT NOT NULL CHECK(length(app_key) > 0 AND length(app_key) <= 512),
             monitor_topology TEXT NOT NULL CHECK(length(monitor_topology) > 0 AND length(monitor_topology) <= 512),
             monitor_id TEXT NOT NULL CHECK(length(monitor_id) > 0 AND length(monitor_id) <= 512),
             x INTEGER NOT NULL CHECK(x >= -65536 AND x <= 65536),
             y INTEGER NOT NULL CHECK(y >= -65536 AND y <= 65536),
             width INTEGER NOT NULL CHECK(width > 0 AND width <= 65536),
             height INTEGER NOT NULL CHECK(height > 0 AND height <= 65536),
             work_left INTEGER NOT NULL DEFAULT 0,
             work_top INTEGER NOT NULL DEFAULT 0,
             work_right INTEGER NOT NULL DEFAULT 0,
             work_bottom INTEGER NOT NULL DEFAULT 0,
             saved_dpi INTEGER NOT NULL DEFAULT 96 CHECK(saved_dpi >= 96 AND saved_dpi <= 480),
             is_maximized INTEGER NOT NULL DEFAULT 0 CHECK(is_maximized IN (0, 1)),
             is_excluded INTEGER NOT NULL DEFAULT 0 CHECK(is_excluded IN (0, 1)),
             last_used INTEGER NOT NULL CHECK(last_used >= 0),
             PRIMARY KEY (app_key, monitor_topology)
         );
         CREATE INDEX IF NOT EXISTS idx_windows_last_used ON windows(last_used);
         CREATE TABLE IF NOT EXISTS app_profiles (
             exe_name TEXT PRIMARY KEY CHECK(length(exe_name) > 0 AND length(exe_name) <= 260),
             force_borderless INTEGER NOT NULL DEFAULT 0 CHECK(force_borderless IN (0, 1)),
             auto_free_cursor INTEGER NOT NULL DEFAULT 0 CHECK(auto_free_cursor IN (0, 1)),
             exclude_window_snap INTEGER NOT NULL DEFAULT 0 CHECK(exclude_window_snap IN (0, 1)),
             exclude_window_memory INTEGER NOT NULL DEFAULT 0 CHECK(exclude_window_memory IN (0, 1)),
             updated_at INTEGER NOT NULL CHECK(updated_at >= 0)
         );
         CREATE INDEX IF NOT EXISTS idx_app_profiles_updated_at ON app_profiles(updated_at);",
    )
    // TODO(Easilith-Future): Schema v4+ tables to add lazily as future modules are implemented:
    // - `screenshot_index` (id, rel_filename, captured_at, width, height, exe_name, size_bytes; cap 2000; NO BLOBs)
}

fn db_load_app_profiles(conn: &Connection) -> Vec<AppProfileRecord> {
    let mut out = Vec::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT exe_name, force_borderless, auto_free_cursor, exclude_window_snap, exclude_window_memory, updated_at
         FROM app_profiles
         ORDER BY exe_name ASC
         LIMIT ?1",
    ) else {
        return out;
    };
    let Ok(rows) = stmt.query_map(params![MAX_APP_PROFILES as i64], |row| {
        let fb: i64 = row.get(1)?;
        let afc: i64 = row.get(2)?;
        let es: i64 = row.get(3)?;
        let em: i64 = row.get(4)?;
        let upd: i64 = row.get(5)?;
        Ok(AppProfileRecord {
            exe_name: row.get(0)?,
            force_borderless: fb != 0,
            auto_free_cursor: afc != 0,
            exclude_window_snap: es != 0,
            exclude_window_memory: em != 0,
            updated_at: upd.max(0) as u64,
        })
    }) else {
        return out;
    };
    for rec in rows.flatten() {
        if rec.is_valid() {
            out.push(rec);
        }
    }
    out
}

fn db_enforce_app_profiles_cap(conn: &Connection) -> usize {
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM app_profiles", [], |r| r.get(0))
        .unwrap_or(0);
    if count <= MAX_APP_PROFILES as i64 {
        return 0;
    }
    let excess = count - MAX_APP_PROFILES as i64;
    conn.execute(
        "DELETE FROM app_profiles
         WHERE rowid IN (
             SELECT rowid FROM app_profiles
             ORDER BY updated_at ASC, rowid ASC
             LIMIT ?1
         )",
        params![excess],
    )
    .unwrap_or(0)
}

fn db_upsert_app_profile(conn: &Connection, rec: &AppProfileRecord) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO app_profiles (
             exe_name, force_borderless, auto_free_cursor,
             exclude_window_snap, exclude_window_memory, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(exe_name) DO UPDATE SET
             force_borderless = excluded.force_borderless,
             auto_free_cursor = excluded.auto_free_cursor,
             exclude_window_snap = excluded.exclude_window_snap,
             exclude_window_memory = excluded.exclude_window_memory,
             updated_at = excluded.updated_at",
        params![
            rec.exe_name,
            if rec.force_borderless { 1i64 } else { 0i64 },
            if rec.auto_free_cursor { 1i64 } else { 0i64 },
            if rec.exclude_window_snap { 1i64 } else { 0i64 },
            if rec.exclude_window_memory { 1i64 } else { 0i64 },
            u64_to_sqlite_i64(rec.updated_at),
        ],
    )?;
    let _ = db_enforce_app_profiles_cap(conn);
    Ok(())
}

fn db_delete_app_profile(conn: &Connection, exe_name: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM app_profiles WHERE exe_name = ?1",
        params![exe_name],
    )?;
    Ok(())
}

// ============================================================================
// Queries, Debounced Batch Flusher & Incremental Maintenance
// ============================================================================

fn load_all_windows(conn: &Connection) -> Vec<WindowStorageRecord> {
    let mut out = Vec::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT app_key, monitor_topology, monitor_id,
                x, y, width, height,
                work_left, work_top, work_right, work_bottom, saved_dpi,
                is_maximized, is_excluded, last_used
         FROM windows",
    ) else {
        return out;
    };

    let Ok(rows) = stmt.query_map([], |row| {
        let saved_dpi_raw: i64 = row.get(11)?;
        let is_max_raw: i64 = row.get(12)?;
        let is_excl_raw: i64 = row.get(13)?;
        let last_used_raw: i64 = row.get(14)?;
        Ok(WindowStorageRecord {
            app_key: row.get(0)?,
            monitor_topology: row.get(1)?,
            monitor_id: row.get(2)?,
            x: row.get(3)?,
            y: row.get(4)?,
            width: row.get(5)?,
            height: row.get(6)?,
            work_left: row.get(7)?,
            work_top: row.get(8)?,
            work_right: row.get(9)?,
            work_bottom: row.get(10)?,
            saved_dpi: saved_dpi_raw.clamp(96, 480) as u32,
            is_maximized: is_max_raw != 0,
            is_excluded: is_excl_raw != 0,
            last_used: last_used_raw.max(0) as u64,
        })
    }) else {
        return out;
    };

    for record in rows.flatten() {
        if record.is_valid() {
            out.push(record);
        }
    }
    out
}

fn split_app_key(app_key: &str) -> Option<(&str, &str)> {
    let (exe, class) = app_key.split_once("::")?;
    if exe.is_empty() || class.is_empty() {
        return None;
    }
    Some((exe, class))
}

fn matches_exclusion_list(exclusions: &[String], exe_name: &str, class_name: &str) -> bool {
    exclusions.iter().any(|item| {
        item.eq_ignore_ascii_case(exe_name) || item.eq_ignore_ascii_case(class_name)
    })
}

fn db_sync_exclusions(conn: &mut Connection, added_or_current: &[String], removed: &[String]) {
    let _ = removed;
    let Ok(tx) = conn.transaction() else {
        return;
    };
    let updates: Vec<(String, i64)> = {
        let Ok(mut stmt) = tx.prepare("SELECT DISTINCT app_key, is_excluded FROM windows") else {
            return;
        };
        let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        else {
            return;
        };
        rows.flatten()
            .filter_map(|(app_key, cur_flag)| {
                let (exe, class) = split_app_key(&app_key)?;
                // Config exclusion list is authoritative so removing an exclusion offline
                // takes effect immediately on next launch instead of sticking at 1 forever.
                let want = if matches_exclusion_list(added_or_current, exe, class) {
                    1i64
                } else {
                    0i64
                };
                if want != cur_flag {
                    Some((app_key, want))
                } else {
                    None
                }
            })
            .collect()
    };

    for (app_key, flag) in updates {
        let _ = tx.execute(
            "UPDATE windows SET is_excluded = ?1 WHERE app_key = ?2",
            params![flag, app_key],
        );
    }
    let _ = tx.commit();
}

fn db_enforce_window_cap(conn: &Connection) -> usize {
    let active_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM windows WHERE is_excluded = 0",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if active_count <= MAX_WINDOW_ENTRIES as i64 {
        return 0;
    }
    let excess = active_count - MAX_WINDOW_ENTRIES as i64;
    conn.execute(
        "DELETE FROM windows
         WHERE rowid IN (
             SELECT rowid FROM windows
             WHERE is_excluded = 0
             ORDER BY last_used ASC
             LIMIT ?1
         )",
        params![excess],
    )
    .unwrap_or(0)
}

/// Lightweight background startup maintenance:
/// 1. Evicts non-excluded window entries older than 180 days (TTL).
/// 2. Enforces the 1000-entry LRU cap.
/// 3. Runs bounded incremental vacuum (no full-table lock or RAM spike) + `PRAGMA optimize`.
fn run_startup_maintenance(conn: &Connection) -> usize {
    const MAINTENANCE_INTERVAL_SECS: u64 = 24 * 60 * 60;
    let now = now_unix_secs();

    let last_maint: u64 = conn
        .query_row(
            "SELECT value FROM db_meta WHERE key = 'last_maintenance_unix'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    if last_maint > 0
        && now >= last_maint
        && now.saturating_sub(last_maint) < MAINTENANCE_INTERVAL_SECS
    {
        let active_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM windows WHERE is_excluded = 0",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if active_count <= MAX_WINDOW_ENTRIES as i64 {
            return 0;
        }
    }

    let cutoff = now.saturating_sub(WINDOW_RETENTION_SECS);
    let mut deleted_total = conn
        .execute(
            "DELETE FROM windows WHERE is_excluded = 0 AND last_used < ?1",
            params![u64_to_sqlite_i64(cutoff)],
        )
        .unwrap_or(0);

    deleted_total += db_enforce_window_cap(conn);

    let freelist_count: i64 = conn
        .query_row("PRAGMA freelist_count", [], |r| r.get(0))
        .unwrap_or(0);
    if deleted_total > 0 || freelist_count > 0 {
        let _ = conn.execute_batch(
            "PRAGMA incremental_vacuum(64);
             PRAGMA wal_checkpoint(PASSIVE);",
        );
    }
    let _ = conn.execute_batch("PRAGMA optimize;");
    let _ = conn.execute(
        "INSERT OR REPLACE INTO db_meta (key, value) VALUES (?1, ?2)",
        params!["last_maintenance_unix", now.to_string()],
    );

    deleted_total
}

/// Coalesces repeated window moves/resizes within `WRITE_DEBOUNCE_MS` into a single SQLite
/// transaction so dragging windows causes minimal SSD write amplification and zero hook lag.
struct PendingWriteBatch {
    upserts: HashMap<(String, String), WindowStorageRecord>,
    touches: HashMap<(String, String), u64>,
    first_dirty_at: Option<Instant>,
}

impl PendingWriteBatch {
    fn new() -> Self {
        Self {
            upserts: HashMap::new(),
            touches: HashMap::new(),
            first_dirty_at: None,
        }
    }

    fn is_empty(&self) -> bool {
        self.upserts.is_empty() && self.touches.is_empty()
    }

    fn mark_dirty(&mut self) {
        if self.first_dirty_at.is_none() {
            self.first_dirty_at = Some(Instant::now());
        }
    }

    fn push_upsert(&mut self, record: WindowStorageRecord) {
        if !record.is_valid() {
            return;
        }
        let key = (record.app_key.clone(), record.monitor_topology.clone());
        self.touches.remove(&key);
        self.upserts.insert(key, record);
        self.mark_dirty();
    }

    fn push_touch(&mut self, app_key: String, monitor_topology: String, last_used: u64) {
        if app_key.is_empty() || monitor_topology.is_empty() {
            return;
        }
        let key = (app_key, monitor_topology);
        if let Some(rec) = self.upserts.get_mut(&key) {
            rec.last_used = rec.last_used.max(last_used);
        } else {
            self.touches
                .entry(key)
                .and_modify(|prev| *prev = (*prev).max(last_used))
                .or_insert(last_used);
        }
        self.mark_dirty();
    }

    fn time_until_flush(&self) -> Option<Duration> {
        let started = self.first_dirty_at?;
        let window = Duration::from_millis(WRITE_DEBOUNCE_MS);
        Some(window.saturating_sub(started.elapsed()))
    }

    fn flush(&mut self, conn: &mut Connection, writes_since_cap_check: &mut u32) {
        if self.is_empty() {
            self.first_dirty_at = None;
            return;
        }

        let upserts = std::mem::take(&mut self.upserts);
        let touches = std::mem::take(&mut self.touches);
        self.first_dirty_at = None;

        let tx = match conn.transaction() {
            Ok(tx) => tx,
            Err(err) => {
                crate::diag_log::log_error("storage", format!("Failed to begin write transaction: {}", err));
                return;
            }
        };

        if !upserts.is_empty() {
            if let Ok(mut stmt) = tx.prepare_cached(
                "INSERT INTO windows (
                    app_key, monitor_topology, monitor_id,
                    x, y, width, height,
                    work_left, work_top, work_right, work_bottom, saved_dpi,
                    is_maximized, is_excluded, last_used
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT(app_key, monitor_topology) DO UPDATE SET
                    monitor_id = excluded.monitor_id,
                    x = excluded.x,
                    y = excluded.y,
                    width = excluded.width,
                    height = excluded.height,
                    work_left = excluded.work_left,
                    work_top = excluded.work_top,
                    work_right = excluded.work_right,
                    work_bottom = excluded.work_bottom,
                    saved_dpi = excluded.saved_dpi,
                    is_maximized = excluded.is_maximized,
                    is_excluded = excluded.is_excluded,
                    last_used = excluded.last_used",
            ) {
                for rec in upserts.values() {
                    let _ = stmt.execute(params![
                        rec.app_key,
                        rec.monitor_topology,
                        rec.monitor_id,
                        rec.x,
                        rec.y,
                        rec.width,
                        rec.height,
                        rec.work_left,
                        rec.work_top,
                        rec.work_right,
                        rec.work_bottom,
                        rec.saved_dpi.clamp(96, 480) as i64,
                        if rec.is_maximized { 1i64 } else { 0i64 },
                        if rec.is_excluded { 1i64 } else { 0i64 },
                        u64_to_sqlite_i64(rec.last_used),
                    ]);
                }
            }
            *writes_since_cap_check =
                writes_since_cap_check.saturating_add(upserts.len().min(u32::MAX as usize) as u32);
        }

        if !touches.is_empty() {
            if let Ok(mut stmt) = tx.prepare_cached(
                "UPDATE windows SET last_used = ?1 WHERE app_key = ?2 AND monitor_topology = ?3",
            ) {
                for ((app_key, monitor_topology), last_used) in touches {
                    let _ = stmt.execute(params![
                        u64_to_sqlite_i64(last_used),
                        app_key,
                        monitor_topology
                    ]);
                }
            }
        }

        if let Err(err) = tx.commit() {
            crate::diag_log::log_error("storage", format!("Failed to commit write batch: {}", err));
        }

        if *writes_since_cap_check >= 32 {
            *writes_since_cap_check = 0;
            let evicted = db_enforce_window_cap(conn);
            if evicted > 0 {
                let _ = conn.execute_batch("PRAGMA incremental_vacuum(32);");
            }
        }
    }
}

fn run_storage_worker(
    rx: Receiver<StorageCommand>,
    initial_exclusions: Vec<String>,
    on_hydrate: HydrationCallback,
) {
    let Ok(mut conn) = open_portable_or_appdata_db() else {
        on_hydrate(Vec::new(), None);
        while let Ok(cmd) = rx.recv() {
            if matches!(cmd, StorageCommand::Shutdown) {
                break;
            }
        }
        return;
    };

    db_sync_exclusions(&mut conn, &initial_exclusions, &[]);
    let initial_rows = load_all_windows(&conn);
    on_hydrate(initial_rows, None);

    let maintenance_started = now_unix_secs();
    let deleted = run_startup_maintenance(&conn);
    if deleted > 0 {
        let refreshed_rows = load_all_windows(&conn);
        on_hydrate(refreshed_rows, Some(maintenance_started));
    }

    let mut pending = PendingWriteBatch::new();
    let mut writes_since_cap_check: u32 = 0;

    // Strict zero-CPU idle loop:
    // - When no writes are pending, blocks infinitely on `rx.recv()`.
    // - When dirty writes are buffered, waits at most the remaining debounce interval
    //   before committing all coalesced changes in one atomic transaction.
    loop {
        let next_cmd = match pending.time_until_flush() {
            None => match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => break,
            },
            Some(wait_dur) => {
                if wait_dur.is_zero() {
                    pending.flush(&mut conn, &mut writes_since_cap_check);
                    continue;
                }
                match rx.recv_timeout(wait_dur) {
                    Ok(cmd) => Some(cmd),
                    Err(RecvTimeoutError::Timeout) => {
                        pending.flush(&mut conn, &mut writes_since_cap_check);
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        };

        let Some(cmd) = next_cmd else {
            continue;
        };

        match cmd {
            StorageCommand::UpsertWindow(rec) => {
                pending.push_upsert(rec);
                if pending.upserts.len() >= 32 {
                    pending.flush(&mut conn, &mut writes_since_cap_check);
                }
            }
            StorageCommand::TouchWindowLastUsed {
                app_key,
                monitor_topology,
                last_used,
            } => {
                pending.push_touch(app_key, monitor_topology, last_used);
            }
            StorageCommand::SyncWindowExclusions {
                added_or_current,
                removed,
            } => {
                pending.flush(&mut conn, &mut writes_since_cap_check);
                db_sync_exclusions(&mut conn, &added_or_current, &removed);
            }
            StorageCommand::ClearWindowHistory => {
                pending.upserts.clear();
                pending.touches.clear();
                pending.first_dirty_at = None;
                let deleted = conn
                    .execute("DELETE FROM windows WHERE is_excluded = 0", [])
                    .unwrap_or(0);
                if deleted > 0 {
                    let _ = conn.execute_batch(
                        "PRAGMA incremental_vacuum(64);
                         PRAGMA wal_checkpoint(TRUNCATE);
                         PRAGMA shrink_memory;",
                    );
                }
            }
            StorageCommand::Shutdown => {
                pending.flush(&mut conn, &mut writes_since_cap_check);
                break;
            }
        }
    }

    pending.flush(&mut conn, &mut writes_since_cap_check);
    let _ = conn.execute_batch(
        "PRAGMA incremental_vacuum(32);
         PRAGMA optimize;
         PRAGMA wal_checkpoint(TRUNCATE);",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(app_key: &str, last_used: u64) -> WindowStorageRecord {
        WindowStorageRecord {
            app_key: app_key.into(),
            monitor_topology: "mon0:1920x1080".into(),
            monitor_id: "mon0".into(),
            x: 100,
            y: 120,
            width: 800,
            height: 600,
            work_left: 0,
            work_top: 0,
            work_right: 1920,
            work_bottom: 1040,
            saved_dpi: 96,
            is_maximized: false,
            is_excluded: false,
            last_used,
        }
    }

    #[test]
    fn window_storage_record_validation() {
        let ok = sample_record("notepad.exe::Notepad", 1_700_000_000);
        assert!(ok.is_valid());

        let mut empty_key = ok.clone();
        empty_key.app_key.clear();
        assert!(!empty_key.is_valid());

        let mut huge_key = ok.clone();
        huge_key.monitor_id = "x".repeat(MAX_KEY_BYTES + 1);
        assert!(!huge_key.is_valid());

        let mut zero_w = ok.clone();
        zero_w.width = 0;
        assert!(!zero_w.is_valid());

        let mut out_of_bounds = ok.clone();
        out_of_bounds.x = MAX_COORD_ABS - 10;
        out_of_bounds.width = 100;
        assert!(!out_of_bounds.is_valid());

        let mut overflow = ok;
        overflow.x = i32::MAX;
        overflow.width = 10;
        assert!(!overflow.is_valid());
    }

    #[test]
    fn sqlite_migrate_v1_to_v2_drops_pii_and_filters_invalid_rows() {
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch(
            "CREATE TABLE windows (
                app_key TEXT NOT NULL,
                monitor_topology TEXT NOT NULL,
                monitor_id TEXT NOT NULL,
                exe_path TEXT NOT NULL,
                x INTEGER NOT NULL,
                y INTEGER NOT NULL,
                width INTEGER NOT NULL,
                height INTEGER NOT NULL,
                work_left INTEGER NOT NULL,
                work_top INTEGER NOT NULL,
                work_right INTEGER NOT NULL,
                work_bottom INTEGER NOT NULL,
                saved_dpi INTEGER NOT NULL,
                is_maximized INTEGER NOT NULL,
                is_excluded INTEGER NOT NULL,
                last_used INTEGER NOT NULL,
                PRIMARY KEY (app_key, monitor_topology)
            );
            INSERT INTO windows VALUES (
                'notepad.exe::Notepad', 'topo1', 'mon1', 'C:\\Users\\Alice\\notepad.exe',
                50, 60, 800, 600, 0, 0, 1920, 1040, 72, 5, 0, 1000
            );
            INSERT INTO windows VALUES (
                'bad.exe::Bad', 'topo1', 'mon1', 'C:\\bad.exe',
                0, 0, 0, 100, 0, 0, 1920, 1040, 96, 0, 0, 1000
            );
            PRAGMA user_version = 1;",
        )
        .expect("seed v1 schema");

        migrate_schema(&mut conn).expect("migrate v1 -> v2");

        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .expect("query user_version");
        assert_eq!(version, CURRENT_SCHEMA_VERSION);

        // Verify `exe_path` PII column was physically removed.
        let mut stmt = conn
            .prepare("PRAGMA table_info(windows)")
            .expect("table_info");
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .expect("query cols")
            .flatten()
            .collect();
        assert!(!cols.iter().any(|c| c == "exe_path"));

        // Verify valid row survived with sanitized DPI/flags and invalid row was dropped.
        let loaded = load_all_windows(&conn);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].app_key, "notepad.exe::Notepad");
        assert_eq!(loaded[0].saved_dpi, 96);
        assert!(loaded[0].is_maximized);
    }

    #[test]
    fn sqlite_lru_cap_evicts_oldest_non_excluded_rows() {
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        migrate_schema(&mut conn).expect("init v2 schema");

        let tx = conn.transaction().expect("begin tx");
        for i in 1..=(MAX_WINDOW_ENTRIES + 5) {
            let key = format!("app{i}.exe::Class{i}");
            tx.execute(
                "INSERT INTO windows (
                    app_key, monitor_topology, monitor_id,
                    x, y, width, height,
                    work_left, work_top, work_right, work_bottom, saved_dpi,
                    is_maximized, is_excluded, last_used
                 ) VALUES (?1, 't', 'm', 10, 10, 200, 200, 0, 0, 1920, 1080, 96, 0, 0, ?2)",
                params![key, i as i64],
            )
            .expect("insert active row");
        }
        // Excluded rows must never be counted or evicted by the LRU cap.
        tx.execute(
            "INSERT INTO windows (
                app_key, monitor_topology, monitor_id,
                x, y, width, height,
                work_left, work_top, work_right, work_bottom, saved_dpi,
                is_maximized, is_excluded, last_used
             ) VALUES ('excluded.exe::Excl', 't', 'm', 10, 10, 200, 200, 0, 0, 1920, 1080, 96, 0, 1, 0)",
            [],
        )
        .expect("insert excluded row");
        tx.commit().expect("commit tx");

        let evicted = db_enforce_window_cap(&conn);
        assert_eq!(evicted, 5);

        let remaining_active: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM windows WHERE is_excluded = 0",
                [],
                |r| r.get(0),
            )
            .expect("count active");
        assert_eq!(remaining_active as usize, MAX_WINDOW_ENTRIES);

        let min_active_last_used: i64 = conn
            .query_row(
                "SELECT MIN(last_used) FROM windows WHERE is_excluded = 0",
                [],
                |r| r.get(0),
            )
            .expect("min last_used");
        assert_eq!(min_active_last_used, 6);

        let excluded_still_present: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM windows WHERE is_excluded = 1",
                [],
                |r| r.get(0),
            )
            .expect("count excluded");
        assert_eq!(excluded_still_present, 1);
    }

    #[test]
    fn app_profile_exe_name_validation() {
        assert_eq!(
            AppProfileRecord::normalize_exe_name("  Game.EXE "),
            Some("game.exe".into())
        );
        assert!(AppProfileRecord::normalize_exe_name("").is_none());
        assert!(AppProfileRecord::normalize_exe_name(r"C:\Games\game.exe").is_none());
        assert!(AppProfileRecord::normalize_exe_name("foo/bar.exe").is_none());
        assert!(AppProfileRecord::normalize_exe_name("bad\0name.exe").is_none());
        assert!(AppProfileRecord::normalize_exe_name(&"a".repeat(MAX_PROFILE_EXE_BYTES + 1)).is_none());
    }

    #[test]
    fn sqlite_migrate_v2_to_v3_adds_app_profiles_and_enforces_cap() {
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch(
            "CREATE TABLE db_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO db_meta VALUES ('schema_version', '2');
             CREATE TABLE windows (
                 app_key TEXT NOT NULL,
                 monitor_topology TEXT NOT NULL,
                 monitor_id TEXT NOT NULL,
                 x INTEGER NOT NULL,
                 y INTEGER NOT NULL,
                 width INTEGER NOT NULL,
                 height INTEGER NOT NULL,
                 work_left INTEGER NOT NULL DEFAULT 0,
                 work_top INTEGER NOT NULL DEFAULT 0,
                 work_right INTEGER NOT NULL DEFAULT 0,
                 work_bottom INTEGER NOT NULL DEFAULT 0,
                 saved_dpi INTEGER NOT NULL DEFAULT 96,
                 is_maximized INTEGER NOT NULL DEFAULT 0,
                 is_excluded INTEGER NOT NULL DEFAULT 0,
                 last_used INTEGER NOT NULL,
                 PRIMARY KEY (app_key, monitor_topology)
             );
             PRAGMA user_version = 2;",
        )
        .expect("seed v2 schema");

        migrate_schema(&mut conn).expect("migrate v2 -> v3");

        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .expect("query user_version");
        assert_eq!(version, CURRENT_SCHEMA_VERSION);

        for i in 1..=(MAX_APP_PROFILES + 3) {
            db_upsert_app_profile(
                &conn,
                &AppProfileRecord {
                    exe_name: format!("app{i}.exe"),
                    force_borderless: i % 2 == 0,
                    auto_free_cursor: i % 3 == 0,
                    exclude_window_snap: false,
                    exclude_window_memory: false,
                    updated_at: i as u64,
                },
            )
            .expect("upsert profile");
        }

        let loaded = db_load_app_profiles(&conn);
        assert_eq!(loaded.len(), MAX_APP_PROFILES);
        assert!(!loaded.iter().any(|p| p.exe_name == "app1.exe"));
        assert!(!loaded.iter().any(|p| p.exe_name == "app2.exe"));
        assert!(!loaded.iter().any(|p| p.exe_name == "app3.exe"));
        assert!(loaded.iter().any(|p| p.exe_name == "app4.exe"));

        db_delete_app_profile(&conn, "app4.exe").expect("delete profile");
        let after_del = db_load_app_profiles(&conn);
        assert_eq!(after_del.len(), MAX_APP_PROFILES - 1);
    }
}

